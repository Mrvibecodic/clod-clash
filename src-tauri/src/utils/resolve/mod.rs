use std::sync::atomic::{AtomicBool, Ordering};

use crate::{
    config::Config,
    core::{
        CoreManager, Timer,
        handle::Handle,
        hotkey::Hotkey,
        logger::Logger,
        manager::RunningMode,
        service::{SERVICE_MANAGER, ServiceManager, is_service_ipc_path_exists},
        sysopt,
        tray::Tray,
    },
    feat,
    module::{auto_backup::AutoBackupManager, lightweight::auto_lightweight_boot},
    process::AsyncHandler,
    utils::{init, server, window_manager::WindowManager},
};
use clash_verge_logging::{Type, logging, logging_error};
use clash_verge_signal;

pub mod dns;
pub mod manual_resize;
#[cfg(any(target_os = "windows", test))]
pub mod page_repair;
pub mod page_watch;
pub mod scheme;
pub use scheme::resolve_scheme;
#[cfg(target_os = "windows")]
pub mod webview_runtime;
pub mod window;
pub mod window_script;

static RESOLVE_DONE: AtomicBool = AtomicBool::new(false);

pub fn init_work_dir_and_logger() -> anyhow::Result<()> {
    AsyncHandler::block_on(async {
        init_work_config().await;
        logging!(info, Type::Setup, "Initializing logger");
        Logger::global().init().await.inspect_err(|_| {
            clash_verge_logging::startup::stop_holding();
        })
    })
}

pub fn resolve_setup_sync() {
    AsyncHandler::spawn(|| async {
        #[cfg(not(target_os = "macos"))]
        AsyncHandler::spawn_blocking(init_scheme);
        init_embed_server();
    });
}

pub fn resolve_setup_async() {
    AsyncHandler::spawn(|| async {
        logging!(info, Type::ClashVergeRev, "Version: {}", env!("CARGO_PKG_VERSION"));

        #[cfg(target_os = "macos")]
        {
            resolve_dock_show().await;
            dns::restore_public_dns_if_pending().await;
        }
        init_startup_script().await;
        let config_initialized = init_verge_config_before_window().await;
        init_launch_connect_state().await;
        let window = AsyncHandler::spawn(|| async { init_window().await });
        init_resources().await;
        if let Err(e) = init::init_dns_config().await {
            logging!(warn, Type::Setup, "DNS config initialization failed: {}", e);
        }
        if !config_initialized {
            logging!(
                warn,
                Type::Setup,
                "первичная инициализация конфига не удалась — рантайм всё равно собираем и проверяем"
            );
        }
        // До сборки конфига: без службы и без прав TUN не поднять, и конфиг
        // собирается сразу без него, а не после полуминуты ожидания службы.
        crate::feat::tun::hold_down_without_a_service().await;
        init_verge_config().await;
        Config::verify_config_initialization().await;

        let core_init = AsyncHandler::spawn(|| async {
            crate::core::orphan::sweep_orphan_cores().await;
            init_service_manager().await;
            init_core_manager().await;
            let core_is_up = !matches!(*CoreManager::global().get_running_mode(), RunningMode::NotRunning);
            let wants_proxy = Config::verge().await.latest_arc().enable_system_proxy.unwrap_or(false)
                || adopt_our_proxy_left_for_the_service_core().await;
            if !wants_proxy {
                logging!(
                    info,
                    Type::Setup,
                    "системный прокси выключен — настройки прокси в системе не трогаем"
                );
                init_connect_targets().await;
            } else if core_is_up {
                init_system_proxy().await;
            } else {
                logging!(
                    error,
                    Type::Setup,
                    "ядро не запустилось — системный прокси на мёртвый порт не ставим и снимаем прежний"
                );
                logging_error!(Type::Setup, sysopt::Sysopt::global().reset_sysproxy_if_ours().await);
                Handle::notice_message("sysproxy::core_not_running", "");
                init_system_proxy().await;
            }
            init_system_proxy_guard().await;
            init_tun_ready().await;
            crate::feat::environment::ensure_environment_watchdog();
            #[cfg(target_os = "macos")]
            crate::feat::environment::watch_the_primary_network_service();
            crate::core::sysopt::spawn_proxy_observer();
        });

        init_background_modules();
        AsyncHandler::spawn(|| async { init_auto_launch_resync().await });

        let _ = futures::join!(
            core_init,
            init_tray(),
            init_timer(),
            init_hotkey(),
            // Лёгкому режиму нужно готовое окно.
            async {
                logging_error!(Type::Setup, window.await);
                init_auto_lightweight_boot().await;
            },
            init_auto_backup(),
        );

        crate::core::traffic_estimate::init().await;
        crate::core::connections_poll::spawn();
        AsyncHandler::spawn(crate::module::logo_cache::sweep_orphans);

        crate::feat::release_stale_panel_locks().await;

        // clod:Э10-02 — файл настроек, который не прочитался, мы намеренно не
        // перезаписываем при выходе. Молчать об этом нельзя: человек увидел бы
        // пустой список подписок и решил, что потерял их.
        let unread = crate::config::load_failures::names();
        if !unread.is_empty() {
            Handle::notice_message("clod_config::load_failed", unread.join(", "));
        }

        CoreManager::global().the_boot_is_over();
        Handle::refresh_clash();
        resolve_done();
        // Тихий старт окна не строит — сторож главного потока начинает здесь.
        #[cfg(target_os = "windows")]
        logging_error!(
            Type::Window,
            Handle::app_handle().run_on_main_thread(crate::utils::ui_watchdog::start)
        );
        refresh_tray_menu().await;
        Handle::refresh_verge();
    });
}

#[cfg(not(target_os = "macos"))]
fn init_scheme() {
    logging_error!(Type::Setup, init::init_scheme());
}

fn init_embed_server() {
    server::embed_server();
}

async fn init_resources() {
    logging_error!(Type::Setup, init::init_resources().await);
}

async fn init_startup_script() {
    logging_error!(Type::Setup, init::startup_script().await);
}

async fn init_timer() {
    logging_error!(Type::Setup, Timer::global().init().await);
}

async fn init_hotkey() {
    let skip_register_hotkeys = !Config::verge().await.latest_arc().enable_global_hotkey.unwrap_or(true);
    logging_error!(Type::Setup, Hotkey::global().init(skip_register_hotkeys).await);
}

async fn init_auto_lightweight_boot() {
    logging_error!(Type::Setup, auto_lightweight_boot().await);
}

async fn init_auto_backup() {
    logging_error!(Type::Setup, AutoBackupManager::global().refresh_settings().await);
}

async fn init_auto_launch_resync() {
    let enabled = Config::verge().await.latest_arc().enable_auto_launch.unwrap_or(false);
    if enabled {
        logging_error!(Type::Setup, crate::core::autostart::update_launch(false).await);
    }
}

fn init_background_modules() {
    use crate::core::SilentUpdater;
    use crate::core::handle::Handle;

    logging!(info, Type::Setup, "Initializing silent updater...");

    crate::core::core_updater::remove_leftover_managed_cores();

    crate::module::sub_watcher::spawn();
    crate::module::freeze_check::spawn();
    crate::module::client_report::spawn();
    crate::module::core_log_archive::spawn();

    // Вопрос об установке ждёт человека сколько угодно, а в цепочке запуска он
    // держал бы весь старт: расписание подписок ждёт его конца, модули выше не
    // запускались. Поэтому вопрос, установка и следом фоновая проверка — своей
    // задачей, по очереди: проверка не тронет кэш, пока его ставят. Модули
    // пишут на диск атомарно, так что перезапуск на установку их не портит —
    // прерванное повторится.
    let app_handle = Handle::app_handle().clone();
    tokio::spawn(async move {
        if SilentUpdater::global().try_install_on_startup(&app_handle).await {
            logging!(info, Type::Setup, "Update installed at startup, restarting...");
            // Штатный перезапуск: выход здесь не отменяется облегчённым режимом, а
            // уборка и встроенный сервер гасятся до того, как встанет новая копия.
            crate::feat::restart_app().await;
            return;
        }
        SilentUpdater::global().start_background_check(app_handle).await;
    });

    logging!(info, Type::Setup, "Silent updater initialized");
}

pub fn init_signal() {
    logging!(info, Type::Setup, "Initializing signal handlers...");
    AsyncHandler::spawn(|| clash_verge_signal::listen(feat::quit_by_signal));
}

pub async fn init_work_config() {
    logging_error!(Type::Setup, init::init_config().await);
}

async fn init_tray() {
    logging_error!(Type::Setup, Tray::global().init().await);
}

async fn init_verge_config() {
    logging_error!(Type::Setup, Config::init_runtime_config().await);
}

async fn init_verge_config_before_window() -> bool {
    let result = Config::init_config_before_window().await;
    let success = result.is_ok();
    logging_error!(Type::Setup, result);
    success
}

async fn init_service_manager() {
    clod_service::set_config(Some(ServiceManager::config())).await;
    if is_service_ipc_path_exists() {
        logging_error!(Type::Setup, SERVICE_MANAGER.refresh().await);
    }
}

async fn init_core_manager() {
    logging_error!(Type::Setup, CoreManager::global().init().await);
}

/// Что поднято в этом сеансе. Решается до первого читателя — окна, трея,
/// проверки службы и сборки конфига ядра.
async fn init_launch_connect_state() {
    let (sys, tun) = crate::feat::launch_connect_state().await;

    let current = {
        let verge = Config::verge().await.latest_arc();
        (
            verge.enable_system_proxy.unwrap_or(false),
            verge.enable_tun_mode.unwrap_or(false),
        )
    };
    if current == (sys, tun) {
        return;
    }

    logging!(
        info,
        Type::Setup,
        "состояние подключения при запуске: системный прокси {sys}, TUN {tun}"
    );
    let patch = crate::config::IVerge {
        enable_system_proxy: Some(sys),
        enable_tun_mode: Some(tun),
        ..Default::default()
    };
    logging_error!(
        Type::Setup,
        crate::feat::commit_verge_edit(|verge| verge.patch_config(&patch)).await
    );
}

/// Прокси прошлого сеанса, оставленный ради ядра под службой (установщик
/// обновления, аварийный перезапуск): если в системе ровно наш адрес или наш
/// PAC, а ядро под службой живо и на этом порту, подключение продолжается —
/// со снятием на выходе и охраной, как у включённого. Чужой прокси и прокси
/// без живого ядра не трогаем.
async fn adopt_our_proxy_left_for_the_service_core() -> bool {
    if !matches!(*CoreManager::global().get_running_mode(), RunningMode::Service)
        || !sysopt::Sysopt::global().our_proxy_is_on().await
    {
        return false;
    }
    logging!(
        info,
        Type::Setup,
        "в системе наш прокси, а ядро под службой работает — подключение продолжается"
    );
    let patch = crate::config::IVerge {
        enable_system_proxy: Some(true),
        ..Default::default()
    };
    crate::feat::commit_verge_edit(|verge| verge.patch_config(&patch))
        .await
        .is_ok()
}

async fn init_system_proxy() {
    CoreManager::global().point_system_proxy_at_the_confirmed_port().await;
    init_connect_targets().await;
}

async fn init_connect_targets() {
    let verge = Config::verge().await.latest_arc();
    let active = verge.enable_system_proxy.unwrap_or(false) || verge.enable_tun_mode.unwrap_or(false);
    crate::feat::record_connect_targets(active);
}

async fn init_tun_ready() {
    crate::feat::tun::init_startup_setup().await;
}

async fn init_system_proxy_guard() {
    sysopt::Sysopt::global().refresh_guard().await;
}

async fn refresh_tray_menu() {
    logging_error!(Type::Setup, Tray::global().update_part().await);
}

async fn init_window() {
    let is_silent_start = Config::verge().await.data_arc().enable_silent_start.unwrap_or(false);
    if !is_silent_start {
        WindowManager::create_window().await;
    }
}

#[cfg(target_os = "macos")]
async fn resolve_dock_show() {
    let is_silent_start = Config::verge().await.data_arc().enable_silent_start.unwrap_or(false);
    if is_silent_start {
        Handle::global().set_activation_policy_accessory();
    }
}

pub fn resolve_done() {
    RESOLVE_DONE.store(true, Ordering::Release);
}

pub fn is_resolve_done() -> bool {
    RESOLVE_DONE.load(Ordering::Acquire)
}
