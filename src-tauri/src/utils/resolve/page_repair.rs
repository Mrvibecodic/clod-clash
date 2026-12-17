//! Что делать с окном, страница которого не ожила, зависла или погибла.

use std::time::{Duration, Instant};

/// Починки старше этого срока — уже другая история.
const REPAIRS_ADD_UP_FOR: Duration = Duration::from_secs(10 * 60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trouble {
    /// Интерфейс не появился в срок.
    NeverCameUp,
    /// Страница не отвечает на действия человека.
    Hung,
    /// Процесс страницы погиб.
    PageGone,
    /// Погиб весь движок: окно без него уже не оживить.
    EngineGone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sight {
    /// Человек работает в окне — или только что открыл его и ждёт.
    InUse,
    /// Окно на экране или свёрнуто, а человек занят другим.
    Aside,
    /// Окно в трее.
    Hidden,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Reload,
    Reopen,
    /// Убрать окно: построится заново, когда его откроют.
    Close,
    CloseAndAsk,
    /// Новое окно и вопрос выскочили бы поверх чужой работы: они ждут, пока
    /// человек вернётся к окну сам.
    Wait,
}

const fn next_step(trouble: Trouble, sight: Sight, recent_repairs: usize) -> Step {
    match (sight, recent_repairs, trouble) {
        (Sight::Hidden, _, _) => Step::Close,
        (_, 0, Trouble::NeverCameUp | Trouble::Hung | Trouble::PageGone) => Step::Reload,
        (Sight::Aside, _, _) => Step::Wait,
        (Sight::InUse, 0 | 1, _) => Step::Reopen,
        (Sight::InUse, _, _) => Step::CloseAndAsk,
    }
}

fn forget_the_old(repairs: &mut Vec<Instant>, now: Instant) -> usize {
    repairs.retain(|at| now.saturating_duration_since(*at) < REPAIRS_ADD_UP_FOR);
    repairs.len()
}

/// Движок сообщает о зависшей странице, пока она не ответит, раз в несколько
/// секунд. Отсюда берётся, сколько она уже молчит.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Hang {
    since: Instant,
    last: Instant,
}

impl Hang {
    /// Промежуток больше этого значит, что страница между сообщениями ожила
    /// (или компьютер спал), и отсчёт начинается снова.
    const REPORTS_COME_WITHIN: Duration = Duration::from_secs(40);
    const PATIENCE: Duration = Duration::from_secs(60);

    fn reported(previous: Option<Self>, now: Instant) -> Self {
        match previous {
            Some(hang) if now.saturating_duration_since(hang.last) <= Self::REPORTS_COME_WITHIN => Self {
                since: hang.since,
                last: now,
            },
            _ => Self { since: now, last: now },
        }
    }

    fn is_for_good(self) -> bool {
        self.last.saturating_duration_since(self.since) >= Self::PATIENCE
    }
}

#[cfg(target_os = "windows")]
pub use at_work::{a_new_page_begins, a_window_is_being_built, listen_to_the_engine, see_to};

#[cfg(target_os = "windows")]
mod at_work {
    use std::{
        sync::{
            Arc,
            atomic::{AtomicBool, AtomicU64, Ordering},
        },
        time::{Duration, Instant},
    };

    use clash_verge_logging::{Type, logging, logging_error};
    use parking_lot::Mutex;
    use tauri::WebviewWindow;
    use tauri_plugin_dialog::MessageDialogKind;
    use webview2_com::{
        Microsoft::Web::WebView2::Win32::{
            COREWEBVIEW2_PROCESS_FAILED_KIND, COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED,
            COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED,
            COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE, COREWEBVIEW2_PROCESS_FAILED_REASON,
            ICoreWebView2ProcessFailedEventArgs, ICoreWebView2ProcessFailedEventArgs2,
        },
        ProcessFailedEventHandler,
    };
    use windows_core::Interface as _;
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetSystemMetrics, SM_SHUTTINGDOWN};

    use super::{Hang, Sight, Step, Trouble, forget_the_old, next_step};
    use crate::{
        core::handle,
        module::lightweight,
        process::AsyncHandler,
        utils::{
            ask::ask,
            resolve::page_watch,
            window_manager::{WindowManager, WindowState},
        },
    };

    /// Пауза между гибелью процесса и починкой: завершая сеанс, Windows гасит
    /// процессы по одному, и движок окна может уйти раньше приложения.
    const LET_IT_SETTLE: Duration = Duration::from_secs(2);
    /// Как часто смотреть, не вернулся ли человек к сломанному окну. Событие
    /// фокуса для этого не годится: его присылает движок, а он погиб.
    const LOOK_AGAIN_AFTER: Duration = Duration::from_secs(1);

    /// Номер построенного окна: известие о сбое прежнего окна новое не трогает.
    static WINDOW_NUMBER: AtomicU64 = AtomicU64::new(0);
    /// Показывали ли построенное окно: ещё не показанное человек ждёт.
    static SHOWN: Mutex<Option<Arc<AtomicBool>>> = Mutex::new(None);
    static HANG: Mutex<Option<Hang>> = Mutex::new(None);
    static RECENT_REPAIRS: Mutex<Vec<Instant>> = Mutex::new(Vec::new());
    static ONE_REPAIR: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    pub fn a_window_is_being_built(shown: &Arc<AtomicBool>) {
        WINDOW_NUMBER.fetch_add(1, Ordering::AcqRel);
        *SHOWN.lock() = Some(Arc::clone(shown));
    }

    /// Возвращает номер окна, в котором страница начинается.
    pub fn a_new_page_begins() -> u64 {
        *HANG.lock() = None;
        WINDOW_NUMBER.load(Ordering::Acquire)
    }

    /// Фокус ввода обычно у движка, а не у самого окна, поэтому «человек в
    /// окне» решает не он, а то, чьё окно у Windows впереди.
    fn is_in_front(window: &WebviewWindow) -> bool {
        window
            .hwnd()
            .is_ok_and(|hwnd| std::ptr::eq(hwnd.0, unsafe { GetForegroundWindow() }))
    }

    fn sight_of(window: &WebviewWindow, state: WindowState) -> Option<Sight> {
        match state {
            WindowState::VisibleFocused | WindowState::VisibleUnfocused => Some(if is_in_front(window) {
                Sight::InUse
            } else {
                Sight::Aside
            }),
            WindowState::Minimized => Some(Sight::Aside),
            WindowState::Hidden => {
                let was_shown = SHOWN.lock().as_ref().is_some_and(|shown| shown.load(Ordering::Acquire));
                Some(if was_shown { Sight::Hidden } else { Sight::InUse })
            }
            WindowState::NotExist => None,
        }
    }

    /// Окно сейчас не трогают: приложение выходит или Windows завершает сеанс,
    /// и главный поток нужен, чтобы снять системный прокси. И то и другое могут
    /// отменить.
    fn everything_is_closing() -> bool {
        handle::Handle::global().is_exiting() || unsafe { GetSystemMetrics(SM_SHUTTINGDOWN) != 0 }
    }

    /// Довести сломанное окно до исправного — или до трея. Зависшая страница
    /// может ожить сама, поэтому с ней дело решается сразу: не время — движок
    /// сообщит о ней снова, если она так и висит.
    pub async fn see_to(trouble: Trouble, window_number: u64) {
        let may_recover = trouble == Trouble::Hung;
        let mut last_step = None;
        loop {
            if !everything_is_closing() {
                let one_repair = ONE_REPAIR.lock().await;
                if WINDOW_NUMBER.load(Ordering::Acquire) != window_number || (!may_recover && page_watch::is_up()) {
                    return;
                }
                let (Some(window), state) = WindowManager::get_main_window_with_state() else {
                    return;
                };
                let Some(sight) = sight_of(&window, state) else { return };
                let recent_repairs = forget_the_old(&mut RECENT_REPAIRS.lock(), Instant::now());
                let step = next_step(trouble, sight, recent_repairs);
                if last_step != Some(step) {
                    logging!(
                        warn,
                        Type::Window,
                        "Страница окна не работает ({:?}, {:?}): {:?}",
                        trouble,
                        sight,
                        step
                    );
                    last_step = Some(step);
                }
                match step {
                    Step::Wait => {}
                    Step::Reload => {
                        RECENT_REPAIRS.lock().push(Instant::now());
                        // Погибшая страница закрыть свои потоки уже не может.
                        logging_error!(Type::Window, WindowManager::close_the_page_streams());
                        page_watch::expect_a_page();
                        logging_error!(Type::Window, window.reload());
                        return;
                    }
                    Step::Reopen => {
                        if lightweight::put_the_window_away().await {
                            RECENT_REPAIRS.lock().push(Instant::now());
                            WindowManager::wait_until_the_window_is_gone().await;
                            lightweight::exit_lightweight_mode().await;
                            return;
                        }
                    }
                    Step::Close => {
                        if lightweight::put_the_window_away().await {
                            return;
                        }
                    }
                    Step::CloseAndAsk => {
                        if lightweight::put_the_window_away().await {
                            drop(one_repair);
                            offer_to_open_again().await;
                            return;
                        }
                    }
                }
            }
            if may_recover {
                return;
            }
            tokio::time::sleep(LOOK_AGAIN_AFTER).await;
        }
    }

    async fn offer_to_open_again() {
        static ASKING: AtomicBool = AtomicBool::new(false);
        if ASKING.swap(true, Ordering::AcqRel) {
            return;
        }
        let open = ask(
            crate::constants::branding::APP_NAME,
            clash_verge_i18n::t!("windowTrouble.closed.body").into_owned(),
            clash_verge_i18n::t!("windowTrouble.closed.agree").into_owned(),
            MessageDialogKind::Warning,
        )
        .await;
        ASKING.store(false, Ordering::Release);
        if open && !everything_is_closing() {
            RECENT_REPAIRS.lock().clear();
            lightweight::wake_or_show().await;
        }
    }

    /// Остальные процессы (графика, звук, сеть) движок поднимает сам.
    fn trouble_of(kind: COREWEBVIEW2_PROCESS_FAILED_KIND) -> Option<Trouble> {
        if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED {
            Some(Trouble::EngineGone)
        } else if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED {
            Some(Trouble::PageGone)
        } else if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE {
            Some(Trouble::Hung)
        } else {
            None
        }
    }

    /// Слушать сбои процессов движка этого окна.
    pub fn listen_to_the_engine(window: &WebviewWindow) {
        let window_number = WINDOW_NUMBER.load(Ordering::Acquire);
        let asked = window.with_webview(move |webview| {
            let handler = ProcessFailedEventHandler::create(Box::new(move |_, args| {
                if let Some(args) = args {
                    a_process_failed(&args, window_number);
                }
                Ok(())
            }));
            let mut token = 0;
            let listening = unsafe {
                webview
                    .controller()
                    .CoreWebView2()
                    .and_then(|core| core.add_ProcessFailed(&handler, &raw mut token))
            };
            if let Err(e) = listening {
                logging!(warn, Type::Window, "Сбои движка окна останутся незамеченными: {}", e);
            }
        });
        logging_error!(Type::Window, asked);
    }

    /// Зовёт сам движок в главном потоке: окно отсюда не трогают, починка идёт
    /// своей задачей.
    fn a_process_failed(args: &ICoreWebView2ProcessFailedEventArgs, window_number: u64) {
        let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
        if let Err(e) = unsafe { args.ProcessFailedKind(&raw mut kind) } {
            logging!(warn, Type::Window, "Сбой движка окна без описания: {}", e);
            return;
        }
        let (reason, exit_code) = why_it_failed(args);
        logging!(
            error,
            Type::Window,
            "Сбой процесса движка окна: вид {}, причина {:?}, код выхода {:x?}",
            kind.0,
            reason,
            exit_code
        );

        let Some(trouble) = trouble_of(kind) else { return };
        if WINDOW_NUMBER.load(Ordering::Acquire) != window_number {
            return;
        }
        if trouble == Trouble::Hung {
            if it_hangs_for_good() {
                AsyncHandler::spawn(move || see_to(trouble, window_number));
            }
            return;
        }
        page_watch::the_page_is_lost();
        AsyncHandler::spawn(move || async move {
            tokio::time::sleep(LET_IT_SETTLE).await;
            see_to(trouble, window_number).await;
        });
    }

    /// Учесть очередное сообщение о зависшей странице.
    fn it_hangs_for_good() -> bool {
        let mut hang = HANG.lock();
        let reported = Hang::reported(*hang, Instant::now());
        let for_good = reported.is_for_good();
        *hang = (!for_good).then_some(reported);
        for_good
    }

    /// Причина и код выхода; старый WebView2 их не сообщает.
    fn why_it_failed(args: &ICoreWebView2ProcessFailedEventArgs) -> (Option<i32>, Option<i32>) {
        let Ok(details) = args.cast::<ICoreWebView2ProcessFailedEventArgs2>() else {
            return (None, None);
        };
        let mut reason = COREWEBVIEW2_PROCESS_FAILED_REASON::default();
        let mut exit_code = 0;
        let reason = unsafe { details.Reason(&raw mut reason) }.ok().map(|()| reason.0);
        let exit_code = unsafe { details.ExitCode(&raw mut exit_code) }.ok().map(|()| exit_code);
        (reason, exit_code)
    }
}

#[cfg(test)]
mod tests {
    use super::{Hang, REPAIRS_ADD_UP_FOR, Sight, Step, Trouble, forget_the_old, next_step};
    use std::time::{Duration, Instant};

    const EVERY_TROUBLE: [Trouble; 4] = [
        Trouble::NeverCameUp,
        Trouble::Hung,
        Trouble::PageGone,
        Trouble::EngineGone,
    ];

    /// Ни новое окно, ни вопрос не появляются сами: ни из трея, ни поверх
    /// чужой работы.
    #[test]
    fn nothing_jumps_at_a_person_who_is_busy_elsewhere() {
        for trouble in EVERY_TROUBLE {
            for recent in 0..4 {
                assert_eq!(next_step(trouble, Sight::Hidden, recent), Step::Close);
                let aside = next_step(trouble, Sight::Aside, recent);
                assert!(
                    matches!(aside, Step::Wait | Step::Reload),
                    "{trouble:?} {recent}: {aside:?}"
                );
            }
        }
    }

    #[test]
    fn repairs_go_from_the_mildest_and_stop() {
        for sight in [Sight::InUse, Sight::Aside] {
            for trouble in [Trouble::NeverCameUp, Trouble::Hung, Trouble::PageGone] {
                assert_eq!(next_step(trouble, sight, 0), Step::Reload);
            }
        }
        assert_eq!(
            next_step(Trouble::EngineGone, Sight::InUse, 0),
            Step::Reopen,
            "погибший движок перезагрузкой страницы не вернуть"
        );
        for trouble in EVERY_TROUBLE {
            assert_eq!(next_step(trouble, Sight::InUse, 1), Step::Reopen);
            for recent in 2..5 {
                assert_eq!(next_step(trouble, Sight::InUse, recent), Step::CloseAndAsk);
            }
        }
    }

    #[test]
    fn only_recent_repairs_add_up() {
        let start = Instant::now();
        let mut repairs = vec![start, start + REPAIRS_ADD_UP_FOR / 2];
        assert_eq!(forget_the_old(&mut repairs, start + REPAIRS_ADD_UP_FOR / 2), 2);
        assert_eq!(forget_the_old(&mut repairs, start + REPAIRS_ADD_UP_FOR), 1);
        assert_eq!(forget_the_old(&mut repairs, start + REPAIRS_ADD_UP_FOR * 2), 0);
    }

    #[test]
    fn a_page_is_hung_only_after_a_minute_of_unbroken_reports() {
        let start = Instant::now();
        let mut hang = None;
        for second in [0, 15, 30, 45] {
            let reported = Hang::reported(hang, start + Duration::from_secs(second));
            assert!(!reported.is_for_good(), "{second}");
            hang = Some(reported);
        }
        assert!(Hang::reported(hang, start + Duration::from_secs(60)).is_for_good());

        let after_a_sleep = Hang::reported(hang, start + Duration::from_secs(3600));
        assert!(!after_a_sleep.is_for_good(), "перерыв начинает отсчёт заново");
    }
}
