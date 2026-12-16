use crate::{
    config::{Config, IClashTemp, IProfiles, IVerge},
    constants,
    core::handle,
    logging,
    process::AsyncHandler,
    utils::{
        dirs::{self, PathBufExec as _},
        help,
    },
};
use anyhow::Result;
#[cfg(target_os = "macos")]
use chrono::Local;
use clash_verge_logging::Type;
use std::{
    path::{Path, PathBuf},
    time::SystemTime,
};
use tauri_plugin_shell::ShellExt as _;
use tokio::fs;
use tokio::fs::DirEntry;

#[cfg(target_os = "windows")]
async fn delete_snapshot_logs(log_dir: &Path) -> Result<()> {
    let temp_dirs = [
        log_dir.join("temp"),
        log_dir.join("service").join("temp"),
        log_dir.join("sidecar").join("temp"),
    ];

    for temp_dir in temp_dirs.iter().filter(|d| d.exists()) {
        let mut entries = fs::read_dir(temp_dir).await?;
        while let Some(entry) = entries.next_entry().await? {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) == Some("log") {
                let _ = path.remove_if_exists().await;
                logging!(info, Type::Setup, "delete snapshot log file: {}", path.display());
            }
        }
    }

    Ok(())
}

const SECONDS_IN_A_DAY: u64 = 24 * 60 * 60;

fn older_than_days(modified: SystemTime, now: SystemTime, days: u64) -> bool {
    now.duration_since(modified)
        .is_ok_and(|age| age.as_secs() > days.saturating_mul(SECONDS_IN_A_DAY))
}

fn is_cleaned_by_age(file_name: &str) -> bool {
    file_name.ends_with(".log") && file_name != "latest.log"
}

/// Сверх `keep` самых новых — прошлые файлы журнала: текущий файл и всё, что
/// записано за этот сеанс, не трогаем, сколько бы их ни набралось.
fn old_log_files_over(mut files: Vec<(String, SystemTime)>, keep: usize, session_started: SystemTime) -> Vec<String> {
    files.retain(|(name, modified)| name.ends_with(".log") && !name.contains("latest") && *modified < session_started);
    files.sort_by_key(|(_, modified)| std::cmp::Reverse(*modified));
    files.into_iter().skip(keep).map(|(name, _)| name).collect()
}

async fn delete_old_log_files() -> Result<()> {
    let keep = Config::verge()
        .await
        .data_arc()
        .app_log_max_count
        .unwrap_or(IVerge::DEFAULT_APP_LOG_MAX_COUNT);
    let session_started = crate::core::logger::session_started();
    for dir in [dirs::app_logs_dir()?, dirs::sidecar_log_dir()?] {
        let Ok(mut entries) = fs::read_dir(&dir).await else {
            continue;
        };
        let mut files = Vec::new();
        while let Some(entry) = entries.next_entry().await? {
            let Ok(meta) = entry.metadata().await else {
                continue;
            };
            if meta.is_file()
                && let (Some(name), Ok(modified)) = (entry.file_name().to_str(), meta.modified())
            {
                files.push((name.to_owned(), modified));
            }
        }
        for name in old_log_files_over(files, keep, session_started) {
            let _ = dir.join(&name).remove_if_exists().await;
        }
    }
    Ok(())
}

pub async fn delete_log() -> Result<()> {
    let log_dir = dirs::app_logs_dir()?;
    let service_log_dir = dirs::service_log_dir()?;

    if !log_dir.exists() && !service_log_dir.exists() {
        return Ok(());
    }

    #[cfg(target_os = "windows")]
    if log_dir.exists() {
        delete_snapshot_logs(&log_dir).await?;
    }

    let auto_log_clean = {
        let verge = Config::verge().await;
        let verge = verge.data_arc();
        verge.auto_log_clean.unwrap_or(0)
    };

    let day = match auto_log_clean {
        1 => 1,
        2 => 7,
        3 => 30,
        4 => 90,
        _ => return Ok(()),
    };

    logging!(info, Type::Setup, "try to delete log files, day: {}", day);

    let process_file = async move |file: DirEntry| -> Result<()> {
        let file_name = file.file_name();
        let file_name = file_name.to_str().unwrap_or_default();

        if !is_cleaned_by_age(file_name) {
            return Ok(());
        }
        // Возраст берётся из метаданных: имя ротированного файла собирает
        // flexi_logger по своему формату, и разбор имени ломается от любой
        // смены этого формата — молча, потому что ошибку разбора здесь глотают.
        let modified = file.metadata().await?.modified()?;
        if older_than_days(modified, SystemTime::now(), day) {
            let _ = file.path().remove_if_exists().await;
            logging!(info, Type::Setup, "delete log file: {}", file_name);
        }
        Ok(())
    };

    for dir in [&log_dir, &service_log_dir] {
        if !dir.exists() {
            continue;
        }
        let mut entries = fs::read_dir(dir).await?;
        while let Some(entry) = entries.next_entry().await? {
            std::mem::drop(process_file(entry).await);
        }
    }

    Ok(())
}

#[cfg(target_os = "macos")]
async fn is_logs_dir_writable(log_dir: &Path) -> bool {
    if !log_dir.is_dir() {
        logging!(warn, Type::Setup, "macOS logs path is not a directory: {:?}", log_dir);
        return false;
    }

    let probe_path = log_dir.join(format!(
        ".clash-verge-write-test-{}-{}",
        std::process::id(),
        Local::now().timestamp_nanos_opt().unwrap_or_default()
    ));

    match fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&probe_path)
        .await
    {
        Ok(_) => {
            if let Err(e) = fs::remove_file(&probe_path).await {
                logging!(
                    warn,
                    Type::Setup,
                    "failed to remove macOS logs write probe {:?}: {}",
                    probe_path,
                    e
                );
            }
            true
        }
        Err(e) => {
            logging!(
                warn,
                Type::Setup,
                "macOS logs directory is not writable {:?}: {}",
                log_dir,
                e
            );
            false
        }
    }
}

#[cfg(target_os = "macos")]
fn available_legacy_path(parent: &Path, prefix: &str) -> Result<PathBuf> {
    let timestamp = Local::now().format("%Y%m%d%H%M%S");
    let base_name = format!("{prefix}-{timestamp}");
    let candidate = parent.join(&base_name);

    if !candidate.exists() {
        return Ok(candidate);
    }

    for index in 1..100 {
        let candidate = parent.join(format!("{base_name}-{index}"));
        if !candidate.exists() {
            return Ok(candidate);
        }
    }

    Err(anyhow::anyhow!(
        "failed to allocate legacy path under {:?} with prefix {}",
        parent,
        prefix
    ))
}

#[cfg(target_os = "macos")]
async fn set_aside_unwritable_macos_logs() -> Result<()> {
    let log_dir = dirs::app_logs_dir()?;

    if !log_dir.exists() || is_logs_dir_writable(&log_dir).await {
        return Ok(());
    }

    let app_home = dirs::app_home_dir()?;
    let archived_log_dir = available_legacy_path(&app_home, "logs.legacy-root")?;
    fs::rename(&log_dir, &archived_log_dir).await.map_err(|e| {
        anyhow::anyhow!(
            "Failed to archive unwritable macOS logs directory {:?} to {:?}: {}",
            log_dir,
            archived_log_dir,
            e
        )
    })?;

    logging!(
        warn,
        Type::Setup,
        "Archived unwritable macOS logs directory: {:?} -> {:?}",
        log_dir,
        archived_log_dir
    );

    fs::create_dir_all(&log_dir)
        .await
        .map_err(|e| anyhow::anyhow!("Failed to recreate macOS logs directory {:?}: {}", log_dir, e))?;
    logging!(info, Type::Setup, "Recreated macOS logs directory: {:?}", log_dir);

    Ok(())
}

const DNS_CONFIG_HEADER: &str = crate::enhance::dns_page::LEGACY_HEADER;

/// Файл страницы годится, если это YAML-отображение, а `dns` в нём — либо
/// отображение (пустое — тоже: страница без отличий), либо отсутствует.
fn dns_config_problem(raw: &str) -> Option<std::string::String> {
    let parsed = match serde_yaml_ng::from_str::<serde_yaml_ng::Value>(raw) {
        Ok(parsed) => parsed,
        Err(err) => return Some(format!("the YAML in it does not parse: {err}")),
    };

    let Some(mapping) = parsed.as_mapping() else {
        return Some("the YAML in it is not a mapping".into());
    };

    match mapping.get("dns") {
        Some(dns) if !dns.is_mapping() => Some("the YAML `dns` block in it is not a mapping".into()),
        _ => None,
    }
}

pub(crate) async fn ensure_dns_config_file() -> Result<()> {
    let Some(dns_path) = Config::current_dns_page_path().await else {
        return Err(anyhow::anyhow!(
            "{}",
            clash_verge_i18n::t!("errors.noSubscriptionSelected")
        ));
    };

    if fs::try_exists(&dns_path).await? {
        let raw = fs::read_to_string(&dns_path).await?;
        return match dns_config_problem(&raw) {
            Some(problem) => Err(anyhow::anyhow!(
                "{}",
                clash_verge_i18n::t!(
                    "errors.dnsPageUnusable",
                    path = format!("{dns_path:?}"),
                    reason = problem
                )
            )),
            None => Ok(()),
        };
    }

    seed_dns_page(&dns_path).await
}

/// Завести пустую страницу DNS: без отличий от подписки. Заполняется она
/// только руками человека в редакторе.
pub(crate) async fn seed_dns_page(dns_path: &Path) -> Result<()> {
    logging!(info, Type::Setup, "Creating an empty DNS page {:?}", dns_path);
    crate::enhance::dns_page::Page::default().save(dns_path).await
}

fn legacy_fallback_filter() -> serde_yaml_ng::Mapping {
    use serde_yaml_ng::Value;

    serde_yaml_ng::Mapping::from_iter([
        ("geoip".into(), Value::Bool(true)),
        ("geoip-code".into(), Value::String("CN".into())),
        (
            "ipcidr".into(),
            Value::Sequence(vec![
                Value::String("240.0.0.0/4".into()),
                Value::String("0.0.0.0/32".into()),
            ]),
        ),
        (
            "domain".into(),
            Value::Sequence(vec![
                Value::String("+.google.com".into()),
                Value::String("+.facebook.com".into()),
                Value::String("+.youtube.com".into()),
            ]),
        ),
    ])
}

fn has_untouched_legacy_fallback(dns: &serde_yaml_ng::Mapping) -> bool {
    let fallback_untouched = dns
        .get("fallback")
        .and_then(serde_yaml_ng::Value::as_sequence)
        .is_some_and(|fallback| fallback.is_empty());

    let filter_untouched = dns
        .get("fallback-filter")
        .and_then(serde_yaml_ng::Value::as_mapping)
        .is_some_and(|filter| *filter == legacy_fallback_filter());

    fallback_untouched && filter_untouched
}

fn drop_legacy_fallback(file_config: &mut serde_yaml_ng::Mapping) -> bool {
    let Some(dns) = file_config
        .get_mut("dns")
        .and_then(serde_yaml_ng::Value::as_mapping_mut)
        .filter(|dns| has_untouched_legacy_fallback(dns))
    else {
        return false;
    };

    dns.remove("fallback");
    dns.remove("fallback-filter");
    true
}

fn drop_empty_hosts(file_config: &mut serde_yaml_ng::Mapping) -> bool {
    if !file_config
        .get("hosts")
        .and_then(serde_yaml_ng::Value::as_mapping)
        .is_some_and(serde_yaml_ng::Mapping::is_empty)
    {
        return false;
    }

    file_config.remove("hosts");
    true
}

fn has_user_comments(raw: &str) -> bool {
    raw.lines()
        .map(str::trim)
        .filter(|line| line.starts_with('#'))
        .any(|line| line != DNS_CONFIG_HEADER && line != crate::enhance::dns_page::PAGE_HEADER)
}

/// Заводской `listen: ":53"` прежних сборок.
///
/// Поднимал DNS-резолвер на всех интерфейсах, а под службой — от системной
/// учётной записи. Новый заводской блок ключа не содержит, но у существующих
/// установок он лежал в файле как лежал. Снимается только ТОЧНОЕ заводское
/// значение: страница прежних сборок писала его в файл при любом сохранении,
/// так что по значению «наш» от «его» не отличить, а любой другой адрес
/// человек набирал сам.
const LEGACY_DNS_LISTEN: &str = ":53";

fn drop_legacy_listen(dns: &mut serde_yaml_ng::Mapping) -> bool {
    if dns.get("listen").and_then(serde_yaml_ng::Value::as_str) != Some(LEGACY_DNS_LISTEN) {
        return false;
    }
    dns.remove("listen");
    true
}

fn drop_legacy_dns_keys(file_config: &mut serde_yaml_ng::Mapping) -> bool {
    let dropped_fallback = drop_legacy_fallback(file_config);
    let dropped_hosts = drop_empty_hosts(file_config);
    // Сборки весны 2025 писали файл плоским — сам блок `dns` без обёртки, и
    // именно они ставили `listen: ":53"` безусловно. Такой файл страница
    // читает до сих пор, а чистка его не видела.
    let dropped_listen = match file_config
        .get_mut("dns")
        .and_then(serde_yaml_ng::Value::as_mapping_mut)
    {
        Some(dns) => drop_legacy_listen(dns),
        None => drop_legacy_listen(file_config),
    };

    dropped_fallback || dropped_hosts || dropped_listen
}

/// clod:dns-per-profile — общий файл страницы DNS достаётся той подписке,
/// что выбрана сейчас: он и был снимком с неё. Остальные подписки заведут свои,
/// каждая со своего блока, и чужие адреса к ним уже не попадут.
async fn hand_the_shared_dns_page_to_its_subscription() -> Result<()> {
    let shared = dirs::app_home_dir()?.join(constants::files::DNS_CONFIG);
    if !fs::try_exists(&shared).await? {
        return Ok(());
    }

    let Some(mine) = Config::current_dns_page_path().await else {
        return Ok(());
    };
    if fs::try_exists(&mine).await? {
        fs::remove_file(&shared).await?;
        logging!(info, Type::Setup, "Removed the shared DNS page file: {:?}", shared);
        return Ok(());
    }

    if let Some(parent) = mine.parent() {
        fs::create_dir_all(parent).await?;
    }
    fs::rename(&shared, &mine).await?;
    logging!(info, Type::Setup, "The shared DNS page file became {:?}", mine);
    Ok(())
}

async fn drop_legacy_dns_fallback() -> Result<()> {
    let Some(dns_path) = Config::current_dns_page_path().await else {
        return Ok(());
    };

    if !fs::try_exists(&dns_path).await? {
        return Ok(());
    }

    let raw = fs::read_to_string(&dns_path).await?;
    let Ok(mut file_config) = serde_yaml_ng::from_str::<serde_yaml_ng::Mapping>(&raw) else {
        return Ok(());
    };

    if !drop_legacy_dns_keys(&mut file_config) {
        return Ok(());
    }

    if has_user_comments(&raw) {
        logging!(
            info,
            Type::Setup,
            "Kept the legacy DNS keys in {:?}: the file carries comments of its own",
            dns_path
        );
        return Ok(());
    }

    let yaml_str = crate::utils::yaml_emitter::to_mihomo_config_string(&file_config)?;
    // Шапка остаётся той, что была: новую страницу нельзя переписать старой
    // шапкой — при следующей сборке её сочли бы копией и свели бы ещё раз.
    let header = if crate::enhance::dns_page::is_a_diff_page(&raw) {
        crate::enhance::dns_page::PAGE_HEADER
    } else {
        DNS_CONFIG_HEADER
    };
    let yaml_str = format!("{header}\n\n{yaml_str}");
    help::write_atomic(&dns_path, yaml_str.as_bytes()).await?;
    logging!(info, Type::Setup, "Removed the legacy DNS keys from {:?}", dns_path);

    Ok(())
}

async fn drop_leftover_dns_check_file() -> Result<()> {
    let leftover = dirs::app_home_dir()?.join(constants::files::DNS_CHECK_CONFIG);

    if fs::try_exists(&leftover).await? {
        fs::remove_file(&leftover).await?;
        logging!(info, Type::Setup, "Removed leftover DNS check file: {:?}", leftover);
    }

    Ok(())
}

pub(super) async fn init_dns_config() -> Result<()> {
    let leftover = drop_leftover_dns_check_file().await;
    if let Err(err) = &leftover {
        logging!(warn, Type::Setup, "Failed to remove the DNS check file: {}", err);
    }

    let handover = hand_the_shared_dns_page_to_its_subscription().await;
    if let Err(err) = &handover {
        logging!(warn, Type::Setup, "Failed to hand the shared DNS page over: {}", err);
    }

    let migration = drop_legacy_dns_fallback().await;
    if let Err(err) = &migration {
        logging!(warn, Type::Setup, "Failed to migrate the DNS config file: {}", err);
    }

    leftover.and(handover).and(migration)
}

async fn ensure_directories() -> Result<()> {
    let directories = [
        ("app_home", dirs::app_home_dir()?),
        ("app_profiles", dirs::app_profiles_dir()?),
        ("app_logs", dirs::app_logs_dir()?),
        ("service_logs", dirs::service_log_dir()?),
    ];

    for (name, dir) in directories {
        if !dir.exists() {
            fs::create_dir_all(&dir)
                .await
                .map_err(|e| anyhow::anyhow!("Failed to create {} directory {:?}: {}", name, dir, e))?;
            logging!(info, Type::Setup, "Created {} directory: {:?}", name, dir);
        }
    }

    Ok(())
}

async fn initialize_config_files() -> Result<()> {
    if let Ok(path) = dirs::clash_path()
        && !path.exists()
    {
        let template = IClashTemp::template().0;
        help::save_yaml(&path, &template, Some("# Clash Verge"))
            .await
            .map_err(|e| anyhow::anyhow!("Failed to create clash config: {}", e))?;
        logging!(info, Type::Setup, "Created clash config at {:?}", path);
    }

    if let Ok(path) = dirs::verge_path()
        && !path.exists()
    {
        let template = IVerge::template();
        help::save_yaml(&path, &template, Some("# Clash Verge"))
            .await
            .map_err(|e| anyhow::anyhow!("Failed to create verge config: {}", e))?;
        logging!(info, Type::Setup, "Created verge config at {:?}", path);
    }

    if let Ok(path) = dirs::profiles_path()
        && !path.exists()
    {
        let template = IProfiles::default();
        help::save_yaml(&path, &template, Some("# Clash Verge"))
            .await
            .map_err(|e| anyhow::anyhow!("Failed to create profiles config: {}", e))?;
        logging!(info, Type::Setup, "Created profiles config at {:?}", path);
    }

    if let Err(e) = move_to_the_default_core_once().await {
        logging!(warn, Type::Setup, "Failed to move to the default core: {}", e);
    }

    if let Err(e) = drop_the_webdav_settings().await {
        logging!(warn, Type::Setup, "Failed to remove the WebDAV settings: {}", e);
    }

    IVerge::validate_and_fix_config()
        .await
        .map_err(|e| anyhow::anyhow!("Failed to validate verge config: {}", e))?;

    for (flag, unpin, what) in [
        (
            "core_log_keys_unpinned",
            IClashTemp::unpin_legacy_defaults as fn(&mut _) -> bool,
            "log-level and unified-delay",
        ),
        (
            "tun_window_defaults_unpinned",
            IClashTemp::unpin_tun_window_defaults,
            "tun.mtu, tun.route-exclude-address and tun.auto-redirect",
        ),
        ("tun_stack_unpinned", IClashTemp::unpin_tun_stack, "tun.stack"),
    ] {
        if let Err(e) = unpin_once(flag, unpin, what).await {
            logging!(warn, Type::Setup, "Failed to unpin {}: {}", what, e);
        }
    }

    Ok(())
}

/// Прошлые версии записывали стоковый Mihomo как умолчание, и от выбора
/// человека его не отличить: переводим один раз, флаг бережёт выбор после этого.
async fn move_to_the_default_core_once() -> Result<()> {
    let verge_path = dirs::verge_path()?;
    let mut verge = help::read_mapping(&verge_path).await?;
    let Some(moved) = move_to_the_default_core(&mut verge) else {
        return Ok(());
    };
    help::save_yaml(&verge_path, &verge, Some(help::VERGE_CONFIG_HEADER)).await?;
    if moved {
        logging!(info, Type::Setup, "core switched to {}", IVerge::DEFAULT_CLASH_CORE);
    }
    Ok(())
}

fn move_to_the_default_core(verge: &mut serde_yaml_ng::Mapping) -> Option<bool> {
    use serde_yaml_ng::Value;

    let flag = Value::from("core_default_moved");
    if verge.get(&flag).and_then(Value::as_bool) == Some(true) {
        return None;
    }
    verge.insert(flag, Value::from(true));
    let core = Value::from("clash_core");
    let moved = verge.get(&core).and_then(Value::as_str) == Some("verge-mihomo");
    if moved {
        verge.insert(core, Value::from(IVerge::DEFAULT_CLASH_CORE));
    }
    Some(moved)
}

/// Резервных копий в WebDAV больше нет: адрес, логин и пароль сервера, которые
/// записали прошлые версии, снимаются с диска вместе с файлом ключа, которым
/// шифровался пароль.
async fn drop_the_webdav_settings() -> Result<()> {
    dirs::app_home_dir()?.join(".encryption_key").remove_if_exists().await?;
    let verge_path = dirs::verge_path()?;
    let mut verge = help::read_mapping(&verge_path).await?;
    if drop_webdav_keys(&mut verge) {
        help::save_yaml(&verge_path, &verge, Some(help::VERGE_CONFIG_HEADER)).await?;
        logging!(
            info,
            Type::Setup,
            "the WebDAV settings of an earlier version were removed"
        );
    }
    Ok(())
}

fn drop_webdav_keys(verge: &mut serde_yaml_ng::Mapping) -> bool {
    let before = verge.len();
    verge.retain(|key, _| !key.as_str().is_some_and(|key| key.starts_with("webdav_")));
    verge.len() != before
}

/// Разово снять из clash.yaml значения, записанные прошлыми версиями за
/// человека; флаг в verge.yaml не даёт повторить это поверх его выбора.
async fn unpin_once(flag: &str, unpin: fn(&mut serde_yaml_ng::Mapping) -> bool, what: &str) -> Result<()> {
    use serde_yaml_ng::Value;

    let verge_path = dirs::verge_path()?;
    let mut verge = help::read_mapping(&verge_path).await?;
    let unpinned_key = Value::from(flag);
    if verge.get(&unpinned_key).and_then(Value::as_bool) == Some(true) {
        return Ok(());
    }
    let clash_path = dirs::clash_path()?;
    let mut clash = help::read_mapping(&clash_path).await?;
    if unpin(&mut clash) {
        help::save_yaml(&clash_path, &clash, Some(help::CLASH_CONFIG_HEADER)).await?;
        logging!(
            info,
            Type::Setup,
            "{} now follow the subscription; the stock values were dropped from {:?}",
            what,
            clash_path
        );
    }
    verge.insert(unpinned_key, Value::from(true));
    help::save_yaml(&verge_path, &verge, Some(help::VERGE_CONFIG_HEADER)).await?;
    Ok(())
}

pub async fn init_config() -> Result<()> {
    #[cfg(target_os = "macos")]
    if let Err(e) = set_aside_unwritable_macos_logs().await {
        logging!(
            warn,
            Type::Setup,
            "Failed to set aside the unwritable macOS logs directory: {}",
            e
        );
    }

    ensure_directories().await?;

    initialize_config_files().await?;

    AsyncHandler::spawn(|| async {
        if let Ok(dir) = dirs::app_profiles_dir() {
            let removed = crate::utils::help::sweep_unpromoted_candidates(&dir).await;
            if removed > 0 {
                logging!(
                    info,
                    Type::Setup,
                    "removed {} unpromoted subscription candidates",
                    removed
                );
            }
        }
        for dir in [
            dirs::app_home_dir(),
            dirs::app_profiles_dir(),
            crate::utils::server::handover_dir(),
        ]
        .into_iter()
        .flatten()
        {
            let removed = crate::utils::help::sweep_staging_leftovers(&dir).await;
            if removed > 0 {
                logging!(
                    info,
                    Type::Setup,
                    "removed {} stale config drafts from {:?}",
                    removed,
                    dir
                );
            }
        }
        // Значки групп раньше лежали здесь общими для всех подписок.
        if let Ok(dir) = dirs::app_icons_dir() {
            let _ = tokio::fs::remove_dir_all(dir.join("cache")).await;
        }
        if let Err(e) = delete_log().await {
            logging!(warn, Type::Setup, "Failed to clean old logs: {}", e);
        }
        if let Err(e) = delete_old_log_files().await {
            logging!(warn, Type::Setup, "Failed to clean old logs: {}", e);
        }
        logging!(info, Type::Setup, "Фоновая задача очистки логов завершена");
    });

    Ok(())
}

const GEO_ASSET_MARKER: &str = ".geo-assets.json";

type AssetStamp = (u64, u64);

async fn asset_stamp(path: &PathBuf) -> Option<AssetStamp> {
    let meta = fs::metadata(path).await.ok()?;
    let modified = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs();
    Some((meta.len(), modified))
}

#[derive(Debug, PartialEq, Eq)]
enum BundledAssetAction {
    Copy,
    Adopt(AssetStamp),
    Keep,
}

fn bundled_asset_action(
    src: Option<AssetStamp>,
    dest: Option<AssetStamp>,
    delivered: Option<AssetStamp>,
) -> BundledAssetAction {
    let Some(src) = src else {
        return BundledAssetAction::Keep;
    };
    let Some(dest) = dest else {
        return BundledAssetAction::Copy;
    };
    let Some(delivered) = delivered else {
        return BundledAssetAction::Adopt(dest);
    };
    if delivered != dest {
        return BundledAssetAction::Keep;
    }
    if src.1 > dest.1 {
        BundledAssetAction::Copy
    } else {
        BundledAssetAction::Keep
    }
}

async fn read_delivered_assets(marker: &PathBuf) -> std::collections::HashMap<String, AssetStamp> {
    let raw = match fs::read_to_string(marker).await {
        Ok(raw) => raw,
        Err(_) => return std::collections::HashMap::new(),
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

async fn write_delivered_assets(marker: &Path, delivered: &std::collections::HashMap<String, AssetStamp>) {
    match serde_json::to_string(delivered) {
        Ok(raw) => {
            if let Err(err) = help::write_atomic(marker, raw.as_bytes()).await {
                logging!(warn, Type::Setup, "failed to record delivered geo assets: {}", err);
            }
        }
        Err(err) => {
            logging!(warn, Type::Setup, "failed to encode delivered geo assets: {}", err);
        }
    }
}

pub async fn init_resources() -> Result<()> {
    let app_dir = dirs::app_home_dir()?;
    let res_dir = dirs::app_resources_dir()?;

    if !app_dir.exists() {
        std::mem::drop(fs::create_dir_all(&app_dir).await);
    }
    if !res_dir.exists() {
        std::mem::drop(fs::create_dir_all(&res_dir).await);
    }

    let marker = app_dir.join(GEO_ASSET_MARKER);
    let mut delivered = read_delivered_assets(&marker).await;
    let mut delivered_changed = false;

    for &(file, _) in crate::module::geo_assets::GEO_ASSETS {
        let src_path = res_dir.join(file);
        let dest_path = app_dir.join(file);

        let src = asset_stamp(&src_path).await;
        let dest = asset_stamp(&dest_path).await;

        match bundled_asset_action(src, dest, delivered.get(file).copied()) {
            BundledAssetAction::Copy => {
                handle_copy(&src_path, &dest_path, file).await;
                if let Some(stamp) = asset_stamp(&dest_path).await {
                    delivered.insert(file.to_string(), stamp);
                    delivered_changed = true;
                }
            }
            BundledAssetAction::Adopt(stamp) => {
                delivered.insert(file.to_string(), stamp);
                delivered_changed = true;
            }
            BundledAssetAction::Keep => {}
        }
    }

    if delivered_changed {
        write_delivered_assets(&marker, &delivered).await;
    }

    Ok(())
}

#[cfg(target_os = "windows")]
pub fn init_scheme() -> Result<()> {
    use tauri::utils::platform::current_exe;
    use winreg::{RegKey, enums::HKEY_CURRENT_USER};

    let app_exe = current_exe()?;
    let app_exe = dunce::canonicalize(app_exe)?;
    let app_exe = app_exe.to_string_lossy().into_owned();

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    for scheme in DEEP_LINK_SCHEMES {
        let class = format!("Software\\Classes\\{scheme}");
        let (root, _) = hkcu.create_subkey(&class)?;
        root.set_value("", &crate::constants::branding::APP_NAME)?;
        root.set_value(
            "URL Protocol",
            &format!("{} URL Scheme Protocol", crate::constants::branding::APP_NAME),
        )?;
        let (default_icon, _) = hkcu.create_subkey(format!("{class}\\DefaultIcon"))?;
        default_icon.set_value("", &app_exe)?;
        let (command, _) = hkcu.create_subkey(format!("{class}\\Shell\\Open\\Command"))?;
        command.set_value("", &scheme_open_command(&app_exe))?;
    }

    Ok(())
}

/// Путь в кавычках: без них система подбирает программу по частям пути с
/// пробелами (`C:\Program.exe`, `D:\Clod.exe` на флешке).
#[cfg(any(target_os = "windows", test))]
fn scheme_open_command(app_exe: &str) -> String {
    format!("\"{app_exe}\" \"%1\"")
}

#[cfg(target_os = "linux")]
pub fn init_scheme() -> Result<()> {
    let desktop_file = format!("{}.desktop", crate::constants::branding::APP_SLUG);
    let desktop_file = desktop_file.as_str();

    for scheme in DEEP_LINK_SCHEMES {
        let handler = format!("x-scheme-handler/{scheme}");
        let output = std::process::Command::new("xdg-mime")
            .arg("default")
            .arg(desktop_file)
            .arg(&handler)
            .output()?;
        if !output.status.success() {
            return Err(anyhow::anyhow!(
                "failed to set {handler}, {}",
                String::from_utf8_lossy(&output.stderr)
            ));
        }
    }

    crate::utils::linux::mime::ensure_mimeapps_entries(desktop_file, DEEP_LINK_SCHEMES)?;
    Ok(())
}

#[cfg(any(target_os = "windows", target_os = "linux"))]
use crate::constants::branding::DEEP_LINK_SCHEMES;

pub async fn startup_script() -> Result<()> {
    let app_handle = handle::Handle::app_handle();
    let script_path = {
        let verge = Config::verge().await;
        let verge = verge.data_arc();
        verge.startup_script.clone().unwrap_or_else(|| "".into())
    };

    if script_path.is_empty() {
        return Ok(());
    }

    let (shell_type, args): (&str, Vec<std::string::String>) = if script_path.ends_with(".sh") {
        ("bash", vec![script_path.to_string()])
    } else if script_path.ends_with(".ps1") {
        (
            "powershell",
            vec![
                "-NoProfile".to_string(),
                "-ExecutionPolicy".to_string(),
                "Bypass".to_string(),
                "-File".to_string(),
                script_path.to_string(),
            ],
        )
    } else if script_path.ends_with(".bat") {
        ("cmd", vec!["/C".to_string(), script_path.to_string()])
    } else {
        return Err(anyhow::anyhow!("unsupported script extension: {}", script_path));
    };

    let script_dir = PathBuf::from(script_path.as_str());
    if !script_dir.exists() {
        return Err(anyhow::anyhow!("script not found: {}", script_path));
    }

    let parent_dir = script_dir.parent();
    let working_dir = parent_dir.unwrap_or_else(|| script_dir.as_ref());

    let output = app_handle
        .shell()
        .command(shell_type)
        .current_dir(working_dir)
        .args(args)
        .output()
        .await?;

    if !output.status.success() {
        logging!(
            warn,
            Type::Setup,
            "startup script exited with {:?}: {}",
            output.status.code(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }

    Ok(())
}

async fn handle_copy(src: &PathBuf, dest: &PathBuf, file: &str) {
    match fs::copy(src, dest).await {
        Ok(_) => {
            logging!(debug, Type::Setup, "resources copied '{}'", file);
        }
        Err(err) => {
            logging!(
                error,
                Type::Setup,
                "failed to copy resources '{}' to '{:?}', {}",
                file,
                dest,
                err
            );
        }
    };
}

#[cfg(test)]
mod tests {
    use super::{
        BundledAssetAction, DNS_CONFIG_HEADER, SECONDS_IN_A_DAY, bundled_asset_action, dns_config_problem,
        drop_legacy_dns_keys, drop_webdav_keys, has_untouched_legacy_fallback, has_user_comments, is_cleaned_by_age,
        legacy_fallback_filter, move_to_the_default_core, old_log_files_over, older_than_days,
    };
    use serde_yaml_ng::{Mapping, Value};
    use std::time::{Duration, SystemTime};

    #[test]
    fn the_start_up_file_fixes_do_not_load_the_settings_into_memory() {
        use crate::utils::source_scan::{fn_body, without_test_modules};
        let init = without_test_modules(include_str!("init.rs"));
        let files = fn_body(init, "async fn initialize_config_files()").unwrap_or_default();
        assert!(
            !files.is_empty(),
            "тело initialize_config_files не найдено — тест ослеп"
        );
        assert!(!files.contains("Config::"), "{files}");
        let verge = without_test_modules(include_str!("../config/verge.rs"));
        let fix = fn_body(verge, "pub async fn validate_and_fix_config()").unwrap_or_default();
        assert!(!fix.is_empty(), "тело validate_and_fix_config не найдено — тест ослеп");
        assert!(
            !fix.contains("Config::") && !fix.contains("reload_config_after_fix"),
            "{fix}"
        );
    }

    #[test]
    fn every_unpinning_runs_at_start_up_under_a_flag_the_settings_keep() {
        use crate::utils::source_scan::{fn_body, without_test_modules};
        let init = without_test_modules(include_str!("init.rs"));
        let files = fn_body(init, "async fn initialize_config_files()").unwrap_or_default();
        for (flag, unpin) in [
            ("core_log_keys_unpinned", "IClashTemp::unpin_legacy_defaults"),
            ("tun_window_defaults_unpinned", "IClashTemp::unpin_tun_window_defaults"),
            ("tun_stack_unpinned", "IClashTemp::unpin_tun_stack"),
        ] {
            assert!(files.contains(&format!("\"{flag}\"")), "{flag}");
            assert!(files.contains(unpin), "{unpin}");
            let mut verge = Mapping::new();
            verge.insert(flag.into(), true.into());
            let read = serde_yaml_ng::from_value::<crate::config::IVerge>(Value::Mapping(verge)).unwrap_or_default();
            let kept = serde_yaml_ng::to_value(&read).unwrap_or_default();
            assert_eq!(
                kept.get(flag),
                Some(&Value::Bool(true)),
                "{flag} is lost when the settings are saved"
            );
        }
    }

    fn settings(core: Option<&str>, moved: Option<bool>) -> Mapping {
        let mut verge = Mapping::new();
        if let Some(core) = core {
            verge.insert("clash_core".into(), core.into());
        }
        if let Some(moved) = moved {
            verge.insert("core_default_moved".into(), moved.into());
        }
        verge
    }

    #[test]
    fn the_stock_core_moves_to_clod_core_once_and_the_choice_after_that_stays() {
        let mut verge = settings(Some("verge-mihomo"), None);
        assert_eq!(move_to_the_default_core(&mut verge), Some(true));
        assert_eq!(verge, settings(Some("verge-mihomo-alpha"), Some(true)));
        let read_back = serde_yaml_ng::from_value::<crate::config::IVerge>(Value::Mapping(verge));
        assert!(read_back.is_ok(), "{read_back:?}");
        let read_back = read_back.unwrap_or_default();
        assert_eq!(read_back.core_default_moved, Some(true));
        assert_eq!(read_back.get_valid_clash_core(), "verge-mihomo-alpha");

        let mut chosen_again = settings(Some("verge-mihomo"), Some(true));
        assert_eq!(move_to_the_default_core(&mut chosen_again), None);
        assert_eq!(chosen_again, settings(Some("verge-mihomo"), Some(true)));
    }

    #[test]
    fn the_webdav_settings_of_an_earlier_version_are_removed_and_nothing_else() {
        let parsed: Result<Mapping, _> = serde_yaml_ng::from_str(
            "language: ru\nwebdav_url: c2VhbGVk\nwebdav_username: bWU=\nwebdav_password: c2VjcmV0\n\
             webdav_trust_self_signed: true\nwebdav_trust_settled: true\nhwid: this-machine\n",
        );
        assert!(parsed.is_ok(), "{parsed:?}");
        let mut verge = parsed.unwrap_or_default();

        assert!(drop_webdav_keys(&mut verge));
        let keys: Vec<_> = verge.keys().filter_map(Value::as_str).collect();
        assert_eq!(keys, ["language", "hwid"]);
        assert!(!drop_webdav_keys(&mut verge), "второй раз записывать нечего");
    }

    #[test]
    fn other_settings_only_get_the_flag() {
        for core in [Some("verge-mihomo-alpha"), Some("clash"), None] {
            let mut verge = settings(core, None);
            assert_eq!(move_to_the_default_core(&mut verge), Some(false), "{core:?}");
            assert_eq!(verge, settings(core, Some(true)), "{core:?}");
        }
        let mut unset_flag = settings(Some("verge-mihomo"), Some(false));
        assert_eq!(move_to_the_default_core(&mut unset_flag), Some(true));
    }

    #[test]
    fn a_log_file_is_judged_by_its_age_whatever_its_name_looks_like() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(SECONDS_IN_A_DAY * 1000);
        let aged = |days: u64| now - Duration::from_secs(SECONDS_IN_A_DAY * days);

        assert!(older_than_days(aged(8), now, 7), "восьмидневный файл старше семи дней");
        assert!(!older_than_days(aged(7), now, 7), "ровно семь дней — ещё не старше");
        assert!(!older_than_days(aged(1), now, 7));
        assert!(
            !older_than_days(now, now, 0),
            "свежий файл не удаляется и при нуле дней"
        );
    }

    #[test]
    fn the_files_being_written_are_left_to_the_rotation() {
        assert!(!is_cleaned_by_age("latest.log"));
        for name in [
            "2026-09-01_10-00-00.log",
            "2026-09-01_10-00-00.restart-0001.log",
            "service_latest.log",
            "service_2026-09-01_10-00-00.log",
        ] {
            assert!(is_cleaned_by_age(name), "{name}");
        }
        assert!(!is_cleaned_by_age("latest.log.bak"));
    }

    #[test]
    fn a_file_dated_in_the_future_is_kept() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(SECONDS_IN_A_DAY * 1000);
        assert!(!older_than_days(now + Duration::from_secs(SECONDS_IN_A_DAY), now, 1));
    }

    #[test]
    fn the_running_session_keeps_every_log_file() {
        let started = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1000);
        let at = |secs| std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs);
        let files = vec![
            ("latest.log".to_owned(), at(1500)),
            ("2026-11-08_10-00-00.log".to_owned(), at(1200)),
            ("2026-11-08_09-00-00.log".to_owned(), at(1100)),
            ("2026-11-07_09-00-00.log".to_owned(), at(900)),
            ("2026-11-06_09-00-00.log".to_owned(), at(800)),
            ("2026-11-05_09-00-00.log".to_owned(), at(700)),
            ("sidecar_latest.log".to_owned(), at(10)),
            ("notes.txt".to_owned(), at(10)),
        ];
        assert_eq!(
            old_log_files_over(files, 1, started),
            vec![
                "2026-11-06_09-00-00.log".to_owned(),
                "2026-11-05_09-00-00.log".to_owned()
            ]
        );
    }

    #[test]
    fn a_missing_geo_asset_is_delivered() {
        assert_eq!(
            bundled_asset_action(Some((10, 100)), None, None),
            BundledAssetAction::Copy
        );
    }

    #[test]
    fn a_newer_bundled_geo_asset_replaces_the_one_we_delivered() {
        assert_eq!(
            bundled_asset_action(Some((10, 200)), Some((10, 100)), Some((10, 100))),
            BundledAssetAction::Copy
        );
        assert_eq!(
            bundled_asset_action(Some((10, 50)), Some((10, 100)), Some((10, 100))),
            BundledAssetAction::Keep
        );
    }

    #[test]
    fn a_geo_asset_updated_by_the_core_is_left_alone() {
        assert_eq!(
            bundled_asset_action(Some((10, 200)), Some((12, 150)), Some((10, 100))),
            BundledAssetAction::Keep
        );
    }

    #[test]
    fn without_a_marker_an_existing_geo_asset_is_adopted() {
        assert_eq!(
            bundled_asset_action(Some((10, 200)), Some((12, 150)), None),
            BundledAssetAction::Adopt((12, 150))
        );
        assert_eq!(
            bundled_asset_action(Some((10, 200)), Some((10, 100)), None),
            BundledAssetAction::Adopt((10, 100))
        );
    }

    #[test]
    fn an_asset_missing_from_the_bundle_is_not_recorded() {
        assert_eq!(
            bundled_asset_action(None, Some((12, 150)), None),
            BundledAssetAction::Keep
        );
        assert_eq!(bundled_asset_action(None, None, None), BundledAssetAction::Keep);
    }

    fn dns_with_legacy_fallback() -> Mapping {
        Mapping::from_iter([
            ("fallback".into(), Value::Sequence(vec![])),
            ("fallback-filter".into(), Value::Mapping(legacy_fallback_filter())),
        ])
    }

    #[test]
    fn factory_fallback_pair_is_recognized() {
        assert!(has_untouched_legacy_fallback(&dns_with_legacy_fallback()));
    }

    #[test]
    fn edited_fallback_filter_is_kept() {
        let mut dns = dns_with_legacy_fallback();
        let mut filter = legacy_fallback_filter();
        filter.insert("geoip-code".into(), Value::String("RU".into()));
        dns.insert("fallback-filter".into(), Value::Mapping(filter));

        assert!(!has_untouched_legacy_fallback(&dns));
    }

    #[test]
    fn non_empty_fallback_is_kept() {
        let mut dns = dns_with_legacy_fallback();
        dns.insert(
            "fallback".into(),
            Value::Sequence(vec![Value::String("1.0.0.1".into())]),
        );

        assert!(!has_untouched_legacy_fallback(&dns));
    }

    #[test]
    fn missing_keys_are_kept() {
        let mut dns = dns_with_legacy_fallback();
        dns.remove("fallback");
        assert!(!has_untouched_legacy_fallback(&dns));

        let mut dns = dns_with_legacy_fallback();
        dns.remove("fallback-filter");
        assert!(!has_untouched_legacy_fallback(&dns));
    }

    #[test]
    fn a_healthy_file_has_no_problem() {
        assert_eq!(dns_config_problem("dns:\n  ipv6: true\n"), None);
        assert_eq!(dns_config_problem("ipv6: true\n"), None, "the legacy flat layout");
    }

    #[test]
    fn an_empty_file_is_a_problem_but_an_empty_page_is_not() {
        for raw in ["", "\n", "# Clash Verge DNS Config\n"] {
            assert!(dns_config_problem(raw).is_some(), "empty source {raw:?}");
        }
        assert_eq!(dns_config_problem("{}\n"), None);
        assert_eq!(dns_config_problem("dns: {}\nhosts: {}\n"), None, "страница без отличий");
    }

    #[test]
    fn a_broken_file_is_a_problem() {
        for raw in [
            "dns:\n  ipv6: true\n ipv6: false\n",
            "- one\n- two\n",
            "just a string\n",
        ] {
            assert!(dns_config_problem(raw).is_some(), "broken source {raw:?}");
        }
    }

    #[test]
    fn a_dns_block_that_is_not_a_mapping_is_a_problem() {
        assert!(dns_config_problem("dns: nonsense\n").is_some());
        assert!(dns_config_problem("dns: [1, 2]\n").is_some());
    }

    #[test]
    fn every_problem_names_yaml_so_the_frontend_can_explain_it() {
        for raw in ["", "- one\n", "dns: nonsense\n", "dns:\n  a: 1\n b: 2\n"] {
            let problem = dns_config_problem(raw).unwrap_or_default();
            assert!(
                problem.to_lowercase().contains("yaml"),
                "problem for {raw:?}: {problem}"
            );
        }
    }

    #[test]
    fn our_own_factory_file_carries_no_user_comments() {
        assert!(!has_user_comments(""));
        assert!(!has_user_comments("dns:\n  ipv6: true\n"));
        assert!(!has_user_comments(&format!(
            "{DNS_CONFIG_HEADER}\n\ndns:\n  ipv6: true\n"
        )));
    }

    #[test]
    fn a_comment_the_user_added_is_seen() {
        for raw in [
            "# my own note\ndns:\n  ipv6: true\n",
            "dns:\n  # keep this one\n  ipv6: true\n",
            "dns:\n  ipv6: true\n# trailing note\n",
        ] {
            assert!(has_user_comments(raw), "user comment in {raw:?}");
            assert!(
                has_user_comments(&format!("{DNS_CONFIG_HEADER}\n\n{raw}")),
                "user comment next to the factory header in {raw:?}"
            );
        }
    }

    #[test]
    fn a_hash_inside_a_value_is_not_a_comment_line() {
        assert!(!has_user_comments(
            "dns:\n  nameserver:\n    - https://dns.example/dns-query#frag\n"
        ));
    }

    #[test]
    fn the_migration_drops_our_own_empty_hosts_map() {
        let mut file_config = Mapping::from_iter([
            ("dns".into(), Value::Mapping(Mapping::new())),
            ("hosts".into(), Value::Mapping(Mapping::new())),
        ]);

        assert!(drop_legacy_dns_keys(&mut file_config));
        assert!(!file_config.contains_key("hosts"));
    }

    #[test]
    fn the_migration_keeps_a_hosts_map_with_entries() {
        let hosts = Mapping::from_iter([("a.test".into(), Value::String("1.2.3.4".into()))]);
        let mut file_config = Mapping::from_iter([
            ("dns".into(), Value::Mapping(dns_with_legacy_fallback())),
            ("hosts".into(), Value::Mapping(hosts.clone())),
        ]);

        assert!(drop_legacy_dns_keys(&mut file_config));
        assert_eq!(file_config.get("hosts"), Some(&Value::Mapping(hosts)));
    }

    #[test]
    fn the_migration_reports_nothing_to_do_for_a_current_file() {
        let mut file_config = Mapping::from_iter([(
            "dns".into(),
            Value::Mapping(Mapping::from_iter([("ipv6".into(), Value::Bool(true))])),
        )]);

        assert!(!drop_legacy_dns_keys(&mut file_config));
    }

    #[test]
    fn the_migration_drops_the_fallback_pair_and_the_empty_hosts_together() {
        let mut file_config = Mapping::from_iter([
            ("dns".into(), Value::Mapping(dns_with_legacy_fallback())),
            ("hosts".into(), Value::Mapping(Mapping::new())),
        ]);

        assert!(drop_legacy_dns_keys(&mut file_config));
        assert!(!file_config.contains_key("hosts"));
        let dns = file_config.get("dns").and_then(Value::as_mapping);
        assert_eq!(dns.map(|dns| dns.contains_key("fallback")), Some(false));
        assert_eq!(dns.map(|dns| dns.contains_key("fallback-filter")), Some(false));
    }

    fn dns_file(dns: Mapping) -> Mapping {
        Mapping::from_iter([("dns".into(), Value::Mapping(dns))])
    }

    #[test]
    fn the_migration_drops_only_the_factory_listen_address() {
        let mut ours = dns_file(Mapping::from_iter([("listen".into(), Value::String(":53".into()))]));
        assert!(drop_legacy_dns_keys(&mut ours));
        assert_eq!(
            ours.get("dns")
                .and_then(Value::as_mapping)
                .map(|dns| dns.contains_key("listen")),
            Some(false)
        );

        for theirs in [":5353", "0.0.0.0:53", "127.0.0.1:53", "[::]:53"] {
            let mut file = dns_file(Mapping::from_iter([("listen".into(), Value::String(theirs.into()))]));
            assert!(!drop_legacy_dns_keys(&mut file), "{theirs} набирал человек");
            assert_eq!(
                file.get("dns")
                    .and_then(Value::as_mapping)
                    .and_then(|dns| dns.get("listen")),
                Some(&Value::String(theirs.into()))
            );
        }
    }

    #[test]
    fn the_migration_reaches_the_flat_file_of_the_spring_builds() {
        let mut flat = Mapping::from_iter([
            ("listen".into(), Value::String(":53".into())),
            ("enable".into(), Value::Bool(true)),
        ]);
        assert!(drop_legacy_dns_keys(&mut flat));
        assert!(!flat.contains_key("listen"));
        assert_eq!(flat.get("enable"), Some(&Value::Bool(true)));
    }

    #[test]
    fn the_migration_leaves_the_hosts_switches_alone() {
        let mut chosen = dns_file(Mapping::from_iter([
            ("use-hosts".into(), Value::Bool(false)),
            ("use-system-hosts".into(), Value::Bool(false)),
        ]));
        assert!(
            !drop_legacy_dns_keys(&mut chosen),
            "ту же пару сегодня ставит человек со страницы"
        );
    }

    #[test]
    fn the_link_handler_takes_the_whole_path_with_spaces() {
        assert_eq!(
            super::scheme_open_command(r"C:\Program Files\Clod Clash\clod-clash.exe"),
            r#""C:\Program Files\Clod Clash\clod-clash.exe" "%1""#
        );
    }
}
