#[cfg(target_os = "windows")]
use crate::utils::resolve::webview_runtime;
use crate::{
    core::{handle, notification::NotificationSystem},
    process::AsyncHandler,
    utils::resolve::{page_watch, window::build_new_window},
};
use clash_verge_limiter::Limiter;
use clash_verge_logging::{Type, logging};
use std::pin::Pin;
use std::sync::LazyLock;
use std::time::Duration;
use tauri::{Manager as _, WebviewWindow, Wry};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WindowOperationResult {
    Shown,
    Hidden,
    Created,
    Destroyed,
    Failed,
    NoAction,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WindowState {
    VisibleFocused,
    VisibleUnfocused,
    Minimized,
    Hidden,
    NotExist,
}

const WINDOW_OPERATION_DEBOUNCE_MS: u64 = 625;
static WINDOW_OPERATION_LIMITER: LazyLock<Limiter> = LazyLock::new(|| {
    Limiter::new(
        Duration::from_millis(WINDOW_OPERATION_DEBOUNCE_MS),
        clash_verge_limiter::SystemClock,
    )
});

const ACTIVATE_TIMEOUT: Duration = Duration::from_secs(5);

fn should_handle_window_operation() -> bool {
    let allow = WINDOW_OPERATION_LIMITER.check();
    if !allow {
        logging!(debug, Type::Window, "window operation rate limited");
    }
    allow
}

pub struct WindowManager;

impl WindowManager {
    #[cfg(target_os = "macos")]
    fn set_macos_activation_policy_regular() {
        logging!(info, Type::Window, "Применяю специфичную для macOS политику активации");
        handle::Handle::global().set_activation_policy_regular();
    }

    pub fn get_main_window_with_state() -> (Option<WebviewWindow<Wry>>, WindowState) {
        let Some(window) = Self::get_main_window() else {
            return (None, WindowState::NotExist);
        };

        let is_minimized = window.is_minimized().unwrap_or(false);
        let is_visible = window.is_visible().unwrap_or(false);
        let is_focused = window.is_focused().unwrap_or(false);

        let state = if is_minimized {
            WindowState::Minimized
        } else if !is_visible {
            WindowState::Hidden
        } else if is_focused {
            WindowState::VisibleFocused
        } else {
            WindowState::VisibleUnfocused
        };

        (Some(window), state)
    }

    pub fn get_main_window() -> Option<WebviewWindow<Wry>> {
        let app_handle = handle::Handle::app_handle();
        app_handle.get_webview_window("main")
    }

    pub async fn show_main_window() -> WindowOperationResult {
        if !should_handle_window_operation() {
            return WindowOperationResult::NoAction;
        }

        logging!(info, Type::Window, "Начинаю умный показ главного окна");
        logging!(debug, Type::Window, "{}", Self::get_window_status_info());

        #[cfg(target_os = "windows")]
        if crate::core::sysopt::verbose_diagnostics().await && !crate::utils::ui_watchdog::responds() {
            logging!(
                error,
                Type::Window,
                "Главный поток не отвечает ещё до показа — окно, скорее всего, уже зависло"
            );
        }

        let (window, state) = Self::get_main_window_with_state();

        match (state, window) {
            (WindowState::NotExist, _) => {
                let created = Self::create_missing_window().await;
                if matches!(created, WindowOperationResult::Created) {
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                }
                created
            }
            (WindowState::VisibleFocused, _) => {
                logging!(info, Type::Window, "Окно уже видимо и в фокусе, действие не требуется");
                WindowOperationResult::NoAction
            }
            (_, Some(window)) => Self::activate_window_guarded(window).await,
            (_, None) => WindowOperationResult::Failed,
        }
    }

    async fn activate_window_guarded(window: WebviewWindow<Wry>) -> WindowOperationResult {
        let task = AsyncHandler::spawn_blocking(move || Self::activate_window(&window));
        match tokio::time::timeout(ACTIVATE_TIMEOUT, task).await {
            Ok(Ok(result)) => result,
            Ok(Err(e)) => {
                logging!(warn, Type::Window, "Активация окна прервана: {}", e);
                WindowOperationResult::Failed
            }
            Err(_) => {
                logging!(
                    error,
                    Type::Window,
                    "Активация окна не ответила за {} с: главный поток не разбирает оконные вызовы",
                    ACTIVATE_TIMEOUT.as_secs()
                );
                WindowOperationResult::Failed
            }
        }
    }

    pub async fn toggle_main_window() -> WindowOperationResult {
        if !should_handle_window_operation() {
            return WindowOperationResult::NoAction;
        }

        let (window, state) = Self::get_main_window_with_state();

        logging!(debug, Type::Window, "Текущее состояние: {:?}", state);

        match state {
            WindowState::NotExist => Self::create_missing_window().await,
            WindowState::VisibleFocused | WindowState::VisibleUnfocused => Self::hide_main_window(window.as_ref()),
            WindowState::Minimized | WindowState::Hidden => Self::activate_existing_main_window(window.as_ref()),
        }
    }

    async fn create_missing_window() -> WindowOperationResult {
        logging!(info, Type::Window, "Окно не существует, создаю новое окно");
        if Self::create_window().await {
            logging!(info, Type::Window, "Окно создано успешно");
            WindowOperationResult::Created
        } else {
            logging!(warn, Type::Window, "Не удалось создать окно");
            WindowOperationResult::Failed
        }
    }

    fn hide_main_window(window: Option<&WebviewWindow<Wry>>) -> WindowOperationResult {
        logging!(info, Type::Window, "Окно видимо, скрываю окно");
        if let Some(window) = window {
            match window.close() {
                Ok(_) => {
                    logging!(info, Type::Window, "Окно успешно скрыто");
                    WindowOperationResult::Hidden
                }
                Err(e) => {
                    logging!(warn, Type::Window, "Не удалось скрыть окно: {}", e);
                    WindowOperationResult::Failed
                }
            }
        } else {
            logging!(warn, Type::Window, "Не удалось получить экземпляр окна");
            WindowOperationResult::Failed
        }
    }

    fn activate_existing_main_window(window: Option<&WebviewWindow<Wry>>) -> WindowOperationResult {
        logging!(
            info,
            Type::Window,
            "Окно существует, но скрыто или свёрнуто, активирую окно"
        );
        if let Some(window) = window {
            Self::activate_window(window)
        } else {
            logging!(warn, Type::Window, "Не удалось получить экземпляр окна");
            WindowOperationResult::Failed
        }
    }

    fn activate_window(window: &WebviewWindow<Wry>) -> WindowOperationResult {
        logging!(info, Type::Window, "Начинаю активацию окна");
        #[cfg(target_os = "macos")]
        Self::set_macos_activation_policy_regular();

        #[allow(unused_mut)]
        let mut defer_show_to_page_load = false;
        #[cfg(target_os = "macos")]
        if crate::utils::resolve::window::take_webview_needs_reload() {
            logging!(
                info,
                Type::Window,
                "Процесс рендеринга был завершён системой, перезагружаю страницу перед активацией окна"
            );
            match window.reload() {
                Ok(()) => defer_show_to_page_load = true,
                Err(e) => logging!(
                    warn,
                    Type::Window,
                    "Не удалось перезагрузить страницу, показываю окно напрямую: {}",
                    e
                ),
            }
        }

        let mut operations_successful = true;

        if window.is_minimized().unwrap_or(false) {
            logging!(info, Type::Window, "Окно свёрнуто, отменяю сворачивание");
            if let Err(e) = window.unminimize() {
                logging!(warn, Type::Window, "Не удалось отменить сворачивание: {}", e);
                operations_successful = false;
            }
            logging!(info, Type::Window, "Сворачивание отменено");
        }

        if !defer_show_to_page_load {
            logging!(info, Type::Window, "Показываю окно");
            if let Err(e) = window.show() {
                logging!(warn, Type::Window, "Не удалось показать окно: {}", e);
                operations_successful = false;
            }
            logging!(info, Type::Window, "Ставлю фокус");
            if let Err(e) = window.set_focus() {
                logging!(warn, Type::Window, "Не удалось установить фокус окна: {}", e);
                operations_successful = false;
            }
        }

        logging!(info, Type::Window, "Сообщаю странице о показе");
        NotificationSystem::send_event(
            window.app_handle().clone(),
            crate::core::notification::FrontendEvent::WindowShown,
        );

        if operations_successful {
            logging!(info, Type::Window, "Окно успешно активировано");
            WindowOperationResult::Shown
        } else {
            logging!(warn, Type::Window, "Активация окна частично не удалась");
            WindowOperationResult::Failed
        }
    }

    pub fn is_main_window_visible(window: Option<&WebviewWindow<Wry>>) -> bool {
        window.map(|w| w.is_visible().unwrap_or(false)).unwrap_or(false)
    }

    pub fn is_main_window_focused(window: Option<&WebviewWindow<Wry>>) -> bool {
        window.map(|w| w.is_focused().unwrap_or(false)).unwrap_or(false)
    }

    fn is_main_window_minimized(window: Option<&WebviewWindow<Wry>>) -> bool {
        window.map(|w| w.is_minimized().unwrap_or(false)).unwrap_or(false)
    }

    pub fn create_window() -> Pin<Box<dyn Future<Output = bool> + Send>> {
        Box::pin(async move {
            #[cfg(target_os = "windows")]
            if let Some(why) = webview_runtime::why_there_can_be_no_window() {
                logging!(error, Type::Window, "Окно не открыть: {:?}", why);
                webview_runtime::help_with_the_window(why);
                return false;
            }

            match Self::build_the_window().await {
                Ok(()) => true,
                Err(e) => {
                    logging!(error, Type::Window, "Не удалось создать новое окно: {}", e);
                    #[cfg(target_os = "windows")]
                    webview_runtime::help_with_the_window(webview_runtime::NoWindow::Refused(e));
                    false
                }
            }
        })
    }

    pub fn build_the_window() -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>> {
        Box::pin(async move {
            logging!(info, Type::Window, "Начинаю создание главного окна");

            // Окно строит один строитель за раз: проверка метки и вставка окна
            // у Tauri разнесены, и два одновременных строителя дают два окна,
            // одно из которых остаётся неадресуемым.
            static ONE_BUILDER: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
            let _one_builder = ONE_BUILDER.lock().await;
            if Self::get_main_window().is_some() {
                logging!(info, Type::Window, "Главное окно уже создано другим запросом");
                return Ok(());
            }

            #[cfg(target_os = "macos")]
            Self::set_macos_activation_policy_regular();

            build_new_window().await?;
            logging!(
                info,
                Type::Window,
                "Новое окно успешно создано, ожидаю отрисовки фронтенда для показа"
            );
            Ok(())
        })
    }

    /// Закрыть потоки окна. Плагин держит их в одном наборе с потоками
    /// бэкенда и закрывает только всем набором: бэкенду об этом говорится.
    pub fn close_the_page_streams() -> Result<(), tauri_plugin_mihomo::Error> {
        #[cfg(target_os = "macos")]
        crate::utils::connections_stream::the_page_streams_are_closing();
        handle::Handle::mihomo().clear_all_ws_connections()
    }

    pub fn destroy_main_window() -> WindowOperationResult {
        if let Some(window) = Self::get_main_window() {
            crate::core::notification::frontend_stopped_listening();
            page_watch::the_page_is_lost();
            let _ = window.destroy();
            logging!(info, Type::Window, "Окно уничтожено");
            // Потоки страницы (трафик, соединения, журнал) у плагина живут
            // отдельно от окна: без окна их данные разбирались бы впустую.
            if let Err(err) = Self::close_the_page_streams() {
                logging!(warn, Type::Window, "потоки окна не закрыты: {err}");
            }
            #[cfg(target_os = "macos")]
            {
                logging!(info, Type::Window, "Применяю специфичную для macOS политику активации");
                handle::Handle::global().set_activation_policy_accessory();
            }
            return WindowOperationResult::Destroyed;
        }
        WindowOperationResult::Failed
    }

    /// Дождаться, пока убранное окно исчезнет совсем — вместе с вопросом о
    /// выходе, который приложение получает после последнего окна.
    #[cfg(target_os = "windows")]
    pub async fn wait_until_the_window_is_gone() {
        // Новое окно показывает `show_main_window`, а он частые показы отклоняет.
        tokio::time::sleep(Duration::from_millis(WINDOW_OPERATION_DEBOUNCE_MS)).await;
        for _ in 0..100 {
            if Self::get_main_window().is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let (passed, main_thread_has_passed) = tokio::sync::oneshot::channel();
        let asked = handle::Handle::app_handle().run_on_main_thread(move || {
            let _ = passed.send(());
        });
        if asked.is_err()
            || tokio::time::timeout(ACTIVATE_TIMEOUT, main_thread_has_passed)
                .await
                .is_err()
        {
            logging!(warn, Type::Window, "Прежнее окно не подтвердило закрытие");
        }
    }

    fn get_window_status_info() -> String {
        let (window, state) = Self::get_main_window_with_state();
        let is_visible = Self::is_main_window_visible(window.as_ref());
        let is_focused = Self::is_main_window_focused(window.as_ref());
        let is_minimized = Self::is_main_window_minimized(window.as_ref());

        format!("Состояние окна: {state:?} | Видимо: {is_visible} | В фокусе: {is_focused} | Свёрнуто: {is_minimized}")
    }
}
