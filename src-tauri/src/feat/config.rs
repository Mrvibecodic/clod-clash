use crate::enhance::Sources;
use crate::{
    config::{Config, IVerge},
    core::{
        CoreManager, autostart, handle, hotkey,
        logger::Logger,
        manager::{Delivery, IfUnchanged},
        sysopt, tray,
    },
    module::{auto_backup::AutoBackupManager, lightweight},
};
use anyhow::Result;
use bitflags::bitflags;
use clash_verge_draft::SharedDraft;
use clash_verge_logging::{Type, logging, logging_error};
use serde_yaml_ng::Mapping;

/// Правки конфига Clash идут по одной: каждая собирает кандидата от принятого
/// состояния, и параллельная правка затёрла бы предыдущую при записи.
static PATCH_CLASH_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub(crate) const fn patch_clash_lock() -> &'static tokio::sync::Mutex<()> {
    &PATCH_CLASH_LOCK
}

/// Кандидат — локальная копия принятого с правкой; в общий слот он попадает
/// только после того, как ядро приняло собранный из него конфиг. До этого
/// ни одна чужая сборка его не увидит.
pub async fn patch_clash(patch: &Mapping) -> Result<()> {
    super::refuse_while_exiting()?;
    let _serialized = PATCH_CLASH_LOCK.lock().await;
    let mut candidate = (**Config::clash().await.data_arc()).clone();
    candidate.patch_config(patch);
    let candidate = SharedDraft::new(Box::new(candidate));

    let clash = Config::clash().await;
    let verge = Config::verge().await;
    let mut sources = Sources::default().with_clash(std::sync::Arc::clone(&candidate));
    // clod:lan-share — правка пришла от человека, а не из подписки: его слово о
    // раздаче едет в сборку вместе с правкой и остаётся, только если ядро её
    // приняло, — чтобы подписка его не перебивала.
    let word_on_sharing = patch
        .get("allow-lan")
        .map(|sharing| !sharing.as_bool().unwrap_or(false));
    let _verge_serialized = match word_on_sharing {
        Some(declined) => {
            let serialized = PATCH_VERGE_LOCK.lock().await;
            verge.edit_draft(|draft| draft.lan_sharing_declined = Some(declined));
            sources = sources.with_verge(verge.latest_arc());
            Some(serialized)
        }
        None => None,
    };
    // Перезапуск ради адреса, секрета или CORS контроллера решает доставка —
    // по собранному конфигу, в своей очереди.
    let delivered = CoreManager::global()
        .update_config_committing(sources, IfUnchanged::Skip, Delivery::Reload, async || {
            clash.replace_shared(std::sync::Arc::clone(&candidate));
            if word_on_sharing.is_some() {
                verge.apply();
            }
            Ok(())
        })
        .await;
    if let Err(error) = delivered {
        if word_on_sharing.is_some() {
            verge.discard();
        }
        return Err(error);
    }
    if word_on_sharing.is_some()
        && let Err(error) = verge.data_arc().save_file().await
    {
        logging!(
            warn,
            Type::Config,
            "слово человека о раздаче в локальную сеть не записано: {error:#}"
        );
    }
    handle::Handle::refresh_clash();

    candidate.save_config().await?;
    Ok(())
}

bitflags! {
     #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
     struct UpdateFlags: u16 {
        const RESTART_CORE = 1 << 0;
        const CLASH_CONFIG = 1 << 1;
        const VERGE_CONFIG = 1 << 2;
        const LAUNCH = 1 << 3;
        const SYS_PROXY = 1 << 4;
        const SYSTRAY_ICON = 1 << 5;
        const HOTKEY = 1 << 6;
        const SYSTRAY_MENU = 1 << 7;
        const SYSTRAY_TOOLTIP = 1 << 8;
        const SYSTRAY_CLICK_BEHAVIOR = 1 << 9;
        const LIGHT_WEIGHT = 1 << 10;
        const LANGUAGE = 1 << 11;
        const LOG_LEVEL = 1 << 12;
        const LOG_FILE = 1 << 13;

        const GROUP_SYS_TRAY = Self::SYSTRAY_MENU.bits()
                             | Self::SYSTRAY_TOOLTIP.bits()
                             | Self::SYSTRAY_ICON.bits();

        /// clod:e3-04 — шаги, отказ которых не оставляет систему в опасном
        /// состоянии: они либо ничего не меняют за пределами приложения, либо
        /// чинятся сами при следующем обновлении. Только для такого набора
        /// настройки разрешено сохранять после уже случившегося перезапуска
        /// ядра. Системный прокси и автозапуск сюда не входят: сохранённое
        /// «включено» при неприменённом шаге врало бы о трафике.
        const SALVAGEABLE_AFTER_RESTART = Self::RESTART_CORE.bits()
                                        | Self::CLASH_CONFIG.bits()
                                        | Self::VERGE_CONFIG.bits()
                                        | Self::GROUP_SYS_TRAY.bits()
                                        | Self::SYSTRAY_CLICK_BEHAVIOR.bits()
                                        | Self::LANGUAGE.bits()
                                        | Self::LOG_LEVEL.bits()
                                        | Self::LOG_FILE.bits();
     }
}

fn determine_update_flags(patch: &IVerge) -> UpdateFlags {
    let tun_mode = patch.enable_tun_mode;
    let auto_launch = patch.enable_auto_launch;
    let system_proxy = patch.enable_system_proxy;
    let pac = patch.proxy_auto_config;
    let pac_content = &patch.pac_file_content;
    let proxy_bypass = &patch.system_proxy_bypass;
    let language = &patch.language;
    #[cfg(target_os = "macos")]
    let tray_icon = &patch.tray_icon;
    #[cfg(not(target_os = "macos"))]
    let tray_icon: Option<String> = None;
    let common_tray_icon = patch.common_tray_icon;
    let sysproxy_tray_icon = patch.sysproxy_tray_icon;
    let tun_tray_icon = patch.tun_tray_icon;
    let listener_toggled = patch.verge_socks_enabled.is_some() || patch.verge_http_enabled.is_some();
    #[cfg(not(target_os = "windows"))]
    let listener_toggled = listener_toggled || patch.verge_redir_enabled.is_some();
    #[cfg(target_os = "linux")]
    let listener_toggled = listener_toggled || patch.verge_tproxy_enabled.is_some();
    #[cfg(target_os = "macos")]
    let enable_tray_speed = patch.enable_tray_speed;
    #[cfg(not(target_os = "macos"))]
    let enable_tray_speed: Option<bool> = None;
    let enable_global_hotkey = patch.enable_global_hotkey;
    let tray_event = &patch.tray_event;
    let enable_auto_light_weight = patch.enable_auto_light_weight_mode;
    let enable_external_controller = patch.enable_external_controller;
    let tray_proxy_groups_display_mode = &patch.tray_proxy_groups_display_mode;
    let tray_inline_outbound_modes = patch.tray_inline_outbound_modes;
    let enable_proxy_guard = patch.enable_proxy_guard;
    let proxy_guard_duration = patch.proxy_guard_duration;
    let log_level = &patch.app_log_level;
    let log_max_size = patch.app_log_max_size;
    let log_max_count = patch.app_log_max_count;

    let restart_core_needed = enable_external_controller.is_some();
    #[cfg(target_os = "linux")]
    let restart_core_needed = restart_core_needed || tun_mode == Some(true);

    let mut update_flags = UpdateFlags::empty();
    if restart_core_needed {
        update_flags.insert(UpdateFlags::RESTART_CORE);
    }
    if listener_toggled {
        update_flags.insert(UpdateFlags::CLASH_CONFIG);
    }
    if tun_mode.is_some() {
        update_flags.insert(UpdateFlags::CLASH_CONFIG | UpdateFlags::GROUP_SYS_TRAY);
    }
    #[cfg(target_os = "macos")]
    if patch.enable_dns_override == Some(true) {
        update_flags.insert(UpdateFlags::CLASH_CONFIG);
    }
    if enable_global_hotkey.is_some() {
        update_flags.insert(UpdateFlags::VERGE_CONFIG);
    }
    if auto_launch.is_some() {
        update_flags.insert(UpdateFlags::LAUNCH);
    }
    if system_proxy.is_some() {
        update_flags.insert(UpdateFlags::SYS_PROXY | UpdateFlags::GROUP_SYS_TRAY);
    }
    if proxy_bypass.is_some()
        || pac_content.is_some()
        || pac.is_some()
        || enable_proxy_guard.is_some()
        || proxy_guard_duration.is_some()
        || patch.proxy_host.is_some()
        || patch.use_default_bypass.is_some()
    {
        update_flags.insert(UpdateFlags::SYS_PROXY);
    }
    if language.is_some() {
        update_flags.insert(UpdateFlags::LANGUAGE | UpdateFlags::SYSTRAY_MENU | UpdateFlags::SYSTRAY_TOOLTIP);
    }
    if common_tray_icon.is_some()
        || sysproxy_tray_icon.is_some()
        || tun_tray_icon.is_some()
        || tray_icon.is_some()
        || enable_tray_speed.is_some()
        || patch.enable_new_year_decor.is_some()
    {
        update_flags.insert(UpdateFlags::SYSTRAY_ICON);
    }
    if patch.hotkeys.is_some() {
        update_flags.insert(UpdateFlags::HOTKEY | UpdateFlags::SYSTRAY_MENU);
    }
    if tray_event.is_some() {
        update_flags.insert(UpdateFlags::SYSTRAY_CLICK_BEHAVIOR);
    }
    if enable_auto_light_weight.is_some() {
        update_flags.insert(UpdateFlags::LIGHT_WEIGHT);
    }
    if tray_proxy_groups_display_mode.is_some() {
        update_flags.insert(UpdateFlags::SYSTRAY_MENU);
    }
    if log_level.is_some() {
        update_flags.insert(UpdateFlags::LOG_LEVEL);
    }
    if log_max_size.is_some() || log_max_count.is_some() {
        update_flags.insert(UpdateFlags::LOG_FILE);
    }
    if patch.enable_verbose_diagnostics.is_some() {
        sysopt::spawn_proxy_observer();
    }
    if tray_inline_outbound_modes.is_some() {
        update_flags.insert(UpdateFlags::SYSTRAY_MENU);
    }

    update_flags
}

/// Отдать ядру настройки из черновика verge и — под признаком применения —
/// зафиксировать черновик.
///
/// clod:e3-04 — отделено от остальных шагов: после приёма ядро уже обслуживает
/// трафик по новым настройкам, и откатывать их из-за отказа любого следующего
/// шага нельзя. Черновик verge — свой, его держит эта же правка (`patch_verge`),
/// остальные источники — принятое.
async fn hand_the_settings_to_the_core(delivery: Delivery) -> Result<()> {
    let verge = Config::verge().await;
    let sources = Sources::default().with_verge(verge.latest_arc());
    CoreManager::global()
        .update_config_committing(sources, IfUnchanged::Deliver, delivery, async || {
            verge.apply();
            Ok(())
        })
        .await
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SysProxyStep {
    Write,
    RefuseAndTurnTheSettingOff,
    RefuseQuietly,
}

const fn how_to_serve_the_sys_proxy_flag(
    wants_the_proxy: bool,
    core_is_running: bool,
    the_patch_asked_to_enable: Option<bool>,
) -> SysProxyStep {
    if !wants_the_proxy || core_is_running {
        return SysProxyStep::Write;
    }
    if matches!(the_patch_asked_to_enable, Some(true)) {
        SysProxyStep::RefuseAndTurnTheSettingOff
    } else {
        SysProxyStep::RefuseQuietly
    }
}

const fn the_way_to_connect_after_a_refusal(
    the_press_chose: Option<bool>,
    before_the_press: Option<bool>,
    in_the_draft: Option<bool>,
) -> Option<bool> {
    if the_press_chose.is_some() {
        before_the_press
    } else {
        in_the_draft
    }
}

#[allow(clippy::cognitive_complexity)]
async fn process_terminated_flags(
    update_flags: UpdateFlags,
    patch: &IVerge,
    autostart_switched_on: bool,
) -> Result<()> {
    #[cfg(target_os = "macos")]
    if patch.enable_dns_override == Some(false) {
        // clod:dns-applied — выключение тумблера пересборки конфига не вызывает,
        // так что заявку надо снять руками: иначе ближайший перезапуск ядра
        // поставил бы подмену обратно при выключенной настройке. Снимается и в
        // принятом слоте: возврат к прежней сборке после сорвавшегося перезапуска
        // читает заявку оттуда.
        // В очереди применения: идущая доставка собрана из принятого verge, где
        // подмена ещё включена, и вернула бы заявку; в своей очереди принятое
        // verge уже с выключенной подменой, и следующие сборки её не попросят.
        // Принимается только это поле — остальной черновик ждёт своих шагов.
        {
            let _turn = CoreManager::global().queue_for_config_update().await;
            Config::verge()
                .await
                .modify_committed(|verge| verge.enable_dns_override = Some(false));
            crate::utils::resolve::dns::remember_desire(false, false);
            let runtime = Config::runtime().await;
            let mut accepted = (**runtime.data_arc()).clone();
            if let Some(desire) = accepted.dns_desire.as_mut() {
                desire.want_base = false;
                runtime.replace(accepted);
            }
        }
        crate::process::AsyncHandler::spawn(|| async {
            if !crate::utils::resolve::dns::restore_public_dns().await {
                logging!(
                    warn,
                    Type::Setup,
                    "подмена системного DNS выключена, но прежний DNS вернуть не удалось"
                );
            }
        });
    }
    if update_flags.contains(UpdateFlags::VERGE_CONFIG) {
        handle::Handle::refresh_verge();
    }
    if update_flags.contains(UpdateFlags::LAUNCH) {
        autostart::update_launch(autostart_switched_on).await?;
    }
    if update_flags.contains(UpdateFlags::LANGUAGE)
        && let Some(language) = &patch.language
    {
        clash_verge_i18n::set_locale(language.as_str());
    }
    if update_flags.contains(UpdateFlags::SYS_PROXY) {
        let wants_the_proxy = Config::verge().await.latest_arc().enable_system_proxy.unwrap_or(false);
        let core_is_running = !matches!(
            *CoreManager::global().get_running_mode(),
            crate::core::manager::RunningMode::NotRunning
        );
        let step = how_to_serve_the_sys_proxy_flag(wants_the_proxy, core_is_running, patch.enable_system_proxy);
        match step {
            SysProxyStep::Write => {
                if wants_the_proxy {
                    CoreManager::global().the_core_must_serve_its_mixed_port().await?;
                }
                let written = sysopt::Sysopt::global().update_sysproxy().await;
                sysopt::Sysopt::global().refresh_guard().await;
                written?;
            }
            SysProxyStep::RefuseAndTurnTheSettingOff => {
                logging!(
                    warn,
                    Type::Setup,
                    "ядро не запущено — системный прокси не включаем, нажатие возвращаем как было"
                );
                // Отказанное нажатие откатывается целиком: оно ставило и
                // «подключаться системным прокси», и эта половина уехала бы на
                // диск и включила бы прокси обратно при следующем запуске.
                let connect_before_the_press = Config::verge().await.data_arc().connect_system_proxy;
                Config::verge().await.edit_draft(|draft| {
                    draft.patch_config(&IVerge {
                        enable_system_proxy: Some(false),
                        ..IVerge::default()
                    });
                    draft.connect_system_proxy = the_way_to_connect_after_a_refusal(
                        patch.connect_system_proxy,
                        connect_before_the_press,
                        draft.connect_system_proxy,
                    );
                });
                crate::core::notification::tell_the_outcome(
                    "sysproxy::core_not_running",
                    std::string::String::new(),
                    crate::utils::notification::NotificationEvent::SystemProxyCoreNotRunning,
                );
                sysopt::Sysopt::global().refresh_guard().await;
            }
            SysProxyStep::RefuseQuietly => {
                logging!(
                    info,
                    Type::Setup,
                    "ядро не запущено — в систему не пишем, применяем только настройки сторожа"
                );
                sysopt::Sysopt::global().refresh_guard().await;
            }
        }
    }
    if update_flags.contains(UpdateFlags::HOTKEY)
        && let Some(hotkeys) = &patch.hotkeys
    {
        hotkey::Hotkey::global().update(hotkeys.to_owned())?;
    }
    if update_flags.contains(UpdateFlags::SYSTRAY_MENU) {
        tray::Tray::global().update_menu().await?;
    }
    if update_flags.contains(UpdateFlags::SYSTRAY_ICON) {
        tray::Tray::global()
            .update_icon(&Config::verge().await.latest_arc())
            .await?;
        #[cfg(target_os = "macos")]
        if patch.enable_tray_speed.is_some() {
            tray::Tray::global().update_speed_task(patch.enable_tray_speed.unwrap_or(false));
        }
    }
    if update_flags.contains(UpdateFlags::SYSTRAY_TOOLTIP) {
        tray::Tray::global().update_tooltip().await?;
    }
    if update_flags.contains(UpdateFlags::SYSTRAY_CLICK_BEHAVIOR) {
        tray::Tray::global().update_click_behavior().await?;
    }
    if update_flags.contains(UpdateFlags::LIGHT_WEIGHT) {
        if patch.enable_auto_light_weight_mode.unwrap_or(false) {
            lightweight::enable_auto_light_weight_mode();
        } else {
            lightweight::disable_auto_light_weight_mode();
        }
    }
    if update_flags.contains(UpdateFlags::LOG_LEVEL) {
        Logger::global().update_log_level(patch.get_log_level())?;
    }
    if update_flags.contains(UpdateFlags::LOG_FILE) {
        let log_max_size = patch.app_log_max_size.unwrap_or(IVerge::DEFAULT_APP_LOG_MAX_SIZE);
        Logger::global().update_log_config(log_max_size)?;
    }
    Ok(())
}

static PATCH_VERGE_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub(crate) const fn patch_verge_lock() -> &'static tokio::sync::Mutex<()> {
    &PATCH_VERGE_LOCK
}

/// Записать в настройки одно поле мимо `patch_verge` — но не мимо его замка.
///
/// clod:Э3-06 — `apply()` фиксирует ВЕСЬ черновик, в том числе чужую правку,
/// которая в `patch_verge` ещё ждёт проверки или перезапуска ядра. Провалив
/// проверку, та правка откатывалась бы уже из пустого черновика — «настройка
/// сама включилась» и уехала на диск. Под общим замком черновик к этому
/// моменту всегда пуст, и на диск ложится ровно своя правка поверх принятых.
pub async fn commit_verge_edit(edit: impl FnOnce(&mut IVerge)) -> Result<()> {
    let _serialized = PATCH_VERGE_LOCK.lock().await;
    let verge = Config::verge().await;
    verge.edit_draft(edit);
    verge.apply();
    verge.data_arc().save_file().await
}

pub async fn patch_verge(patch: &IVerge, not_save_file: bool) -> Result<()> {
    super::refuse_while_exiting()?;
    let _serialized = PATCH_VERGE_LOCK.lock().await;
    patch_verge_locked(patch, not_save_file).await
}

/// Включение — переход из выключенного: возврат копии и повтор того же значения
/// включением не считаются.
const fn switches_autostart_on(before: Option<bool>, patched: Option<bool>) -> bool {
    matches!(patched, Some(true)) && !matches!(before, Some(true))
}

/// Тело `patch_verge` для того, кто уже держит его замок.
pub(crate) async fn patch_verge_locked(patch: &IVerge, not_save_file: bool) -> Result<()> {
    let verge = Config::verge().await;
    let before = verge.data_arc();
    verge.edit_draft(|d| d.patch_config(patch));

    let (tun_log_anchor, tun_delivery) = if patch.enable_tun_mode == Some(true) {
        crate::feat::tun::clear_suppression_by_hand();
        let delivery = CoreManager::global().delivery_for_turning_tun_on().await;
        (crate::feat::tun::log_anchor().await, delivery)
    } else {
        (None, Delivery::Reload)
    };

    let update_flags = determine_update_flags(patch);
    logging!(debug, Type::Setup, "Determined update flags: {:?}", update_flags);

    // clod:e3-04 — шаг ядра отделён от остальных: после приёма ядро уже
    // обслуживает трафик по новым настройкам, и черновик фиксируется в момент
    // приёма (ещё под признаком применения, см. `hand_the_settings_to_the_core`).
    // Откатывать его из-за отказа любого следующего шага нельзя — разошлись бы
    // сохранённое и работающее.
    let core_accepted = if update_flags.contains(UpdateFlags::RESTART_CORE) {
        if let Err(err) = hand_the_settings_to_the_core(Delivery::Restart).await {
            verge.discard();
            return Err(err);
        }
        if verge.data_arc().enable_system_proxy.unwrap_or(false) {
            CoreManager::global().point_system_proxy_at_the_confirmed_port().await;
        }
        handle::Handle::refresh_clash();
        true
    } else if update_flags.contains(UpdateFlags::CLASH_CONFIG) {
        if let Err(err) = hand_the_settings_to_the_core(tun_delivery).await {
            verge.discard();
            return Err(err);
        }
        handle::Handle::refresh_clash();
        true
    } else {
        false
    };

    let autostart_switched_on = switches_autostart_on(before.enable_auto_launch, patch.enable_auto_launch);
    let flags_result = process_terminated_flags(update_flags, patch, autostart_switched_on).await;
    if let Err(err) = flags_result {
        if !core_accepted {
            verge.discard();
            return Err(err);
        }
        if UpdateFlags::SALVAGEABLE_AFTER_RESTART.contains(update_flags) {
            logging!(
                warn,
                Type::Setup,
                "шаг после приёма ядром не прошёл, настройки всё равно сохраняем: {err:#}"
            );
        } else {
            // Ядро свою часть приняло — она остаётся; шаг системного прокси,
            // автозапуска или горячих клавиш не прошёл — его поля возвращаются
            // к прежним: сохранённое «включено» при неприменённом шаге врало бы
            // о трафике.
            logging!(
                warn,
                Type::Setup,
                "шаг после приёма ядром не прошёл: настройки ядра сохраняем, остальные возвращаем: {err:#}"
            );
            let mut kept = (**before).clone();
            kept.patch_config(&patch.core_facing());
            verge.replace(kept);
        }
        // Хвост общий: настройки оставлены жить, значит и обвязка вокруг них
        // (цели кнопки Connect, проверка TUN, автобэкап, запись на диск)
        // должна отработать — иначе сохранённое разошлось бы с приложением.
        let finished = finish_patch_verge(patch, tun_log_anchor, not_save_file).await;
        // Фронтенд обязан увидеть то, что реально сохранено и работает:
        // вызывающий получит ошибку и сам по себе тумблер не обновит.
        handle::Handle::refresh_verge();
        return match finished {
            Ok(()) => Err(err),
            // Обещание «настройки всё равно сохраняем» не выполнено — это
            // должно быть видно вызывающему, а не только в логе.
            Err(save_error) => Err(err.context(clash_verge_i18n::t!(
                "errors.settingsNotSaved",
                reason = format!("{save_error:#}")
            ))),
        };
    }
    verge.apply();

    finish_patch_verge(patch, tun_log_anchor, not_save_file).await
}

/// Обвязка вокруг уже зафиксированных настроек и запись их на диск.
async fn finish_patch_verge(patch: &IVerge, tun_log_anchor: Option<String>, not_save_file: bool) -> Result<()> {
    if patch.enable_system_proxy.is_some() || patch.enable_tun_mode.is_some() {
        let latest = Config::verge().await.latest_arc();
        let active = latest.enable_system_proxy.unwrap_or(false) || latest.enable_tun_mode.unwrap_or(false);
        crate::feat::record_connect_targets(active);
    }

    if patch.enable_tun_mode == Some(true) {
        crate::feat::tun::spawn_start_verification(tun_log_anchor, crate::feat::tun::Occasion::Scheduled);
    }

    logging_error!(Type::Backup, AutoBackupManager::global().refresh_settings().await);

    if not_save_file {
        return Ok(());
    }
    let verge_data = Config::verge().await.data_arc();
    logging!(debug, Type::Setup, "Saving Verge configuration to file...");
    verge_data.save_file().await
}

pub async fn fetch_verge_config() -> Result<SharedDraft<IVerge>> {
    let draft = Config::verge().await;
    let data = draft.data_arc();
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::{SysProxyStep, how_to_serve_the_sys_proxy_flag, the_way_to_connect_after_a_refusal};

    /// Возврат резервной копии и повтор включённого автозапуска не снимают его
    /// отключение в Диспетчере задач — это делает только включение человеком.
    #[test]
    fn only_turning_autostart_on_counts_as_switching_it_on() {
        use super::switches_autostart_on;
        assert!(switches_autostart_on(Some(false), Some(true)));
        assert!(switches_autostart_on(None, Some(true)));
        for (before, patched) in [
            (Some(true), Some(true)),
            (Some(true), Some(false)),
            (Some(false), Some(false)),
            (None, None),
            (Some(false), None),
            (Some(true), None),
        ] {
            assert!(!switches_autostart_on(before, patched), "{before:?} -> {patched:?}");
        }
    }

    #[test]
    fn without_a_core_nothing_puts_the_proxy_into_the_system() {
        for asked in [None, Some(false), Some(true)] {
            assert_ne!(
                how_to_serve_the_sys_proxy_flag(true, false, asked),
                SysProxyStep::Write,
                "{asked:?}"
            );
        }
    }

    #[test]
    fn only_an_explicit_switch_on_turns_the_setting_back_off() {
        assert_eq!(
            how_to_serve_the_sys_proxy_flag(true, false, Some(true)),
            SysProxyStep::RefuseAndTurnTheSettingOff
        );
        assert_eq!(
            how_to_serve_the_sys_proxy_flag(true, false, None),
            SysProxyStep::RefuseQuietly
        );
    }

    #[test]
    fn a_refused_press_takes_back_the_way_to_connect_that_it_chose() {
        assert_eq!(
            the_way_to_connect_after_a_refusal(Some(true), Some(false), Some(true)),
            Some(false)
        );
        assert_eq!(the_way_to_connect_after_a_refusal(Some(true), None, Some(true)), None);
    }

    #[test]
    fn an_edit_that_never_asked_about_the_way_to_connect_keeps_the_draft_as_it_is() {
        assert_eq!(
            the_way_to_connect_after_a_refusal(None, Some(false), Some(true)),
            Some(true)
        );
        assert_eq!(the_way_to_connect_after_a_refusal(None, Some(true), None), None);
    }

    #[test]
    fn a_proxy_that_is_being_switched_off_is_written_with_or_without_a_core() {
        assert_eq!(
            how_to_serve_the_sys_proxy_flag(false, false, Some(false)),
            SysProxyStep::Write
        );
        assert_eq!(how_to_serve_the_sys_proxy_flag(false, false, None), SysProxyStep::Write);
        assert_eq!(
            how_to_serve_the_sys_proxy_flag(true, true, Some(true)),
            SysProxyStep::Write
        );
    }

    #[test]
    fn the_word_on_sharing_stays_only_with_the_edit_the_core_accepted() {
        let source = crate::utils::source_scan::production_code(include_str!("config.rs"));
        let body = crate::utils::source_scan::fn_body(source, "pub async fn patch_clash(").unwrap_or_default();
        assert!(!body.is_empty(), "тело patch_clash не найдено — тест ослеп");
        assert!(
            !body.contains("commit_verge_edit("),
            "слово записано до приговора ядра: {body}"
        );
        assert!(
            body.contains("with_verge(verge.latest_arc())"),
            "сборка не видит слова: {body}"
        );
        let after_the_core = body.split("update_config_committing").nth(1).unwrap_or_default();
        assert!(after_the_core.contains("verge.apply()"), "{body}");
        assert!(after_the_core.contains("verge.discard()"), "{body}");
    }

    #[test]
    fn turning_the_tun_on_leaves_the_choice_of_the_backend_to_the_start() {
        let source = crate::utils::source_scan::production_code(include_str!("config.rs"));
        let body = crate::utils::source_scan::fn_body(source, "async fn patch_verge_locked(").unwrap_or_default();
        assert!(!body.is_empty(), "тело patch_verge не найдено — тест ослеп");
        assert!(!body.contains("handoff_to_service_if_needed"), "{body}");
        assert!(body.contains("delivery_for_turning_tun_on()"), "{body}");
        assert!(body.contains("hand_the_settings_to_the_core(tun_delivery)"), "{body}");
    }

    /// Трей не пересобирает меню после состоявшегося переключения из него:
    /// перерисовку делает сама правка системного прокси или TUN.
    #[test]
    fn switching_the_system_proxy_or_tun_redraws_the_whole_tray() {
        use crate::config::IVerge;
        for patch in [
            IVerge {
                enable_system_proxy: Some(true),
                connect_system_proxy: Some(true),
                ..IVerge::default()
            },
            IVerge {
                enable_tun_mode: Some(false),
                connect_tun_mode: Some(false),
                ..IVerge::default()
            },
        ] {
            assert!(
                super::determine_update_flags(&patch).contains(super::UpdateFlags::GROUP_SYS_TRAY),
                "{patch:?}"
            );
        }
    }

    #[test]
    fn the_new_year_switch_redraws_the_tray_icon() {
        use crate::config::IVerge;
        for enabled in [true, false] {
            let patch = IVerge {
                enable_new_year_decor: Some(enabled),
                ..IVerge::default()
            };
            assert!(
                super::determine_update_flags(&patch).contains(super::UpdateFlags::SYSTRAY_ICON),
                "{patch:?}"
            );
        }
    }
}
