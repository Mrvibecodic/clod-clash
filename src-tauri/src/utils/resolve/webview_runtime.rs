//! Окно рисует Microsoft Edge WebView2 — компонент системы, которого может не
//! быть или который может не работать. Приложение в это время живёт в трее, и
//! ни запуск, ни ядро ждать здесь никого не должны.

use std::{
    path::{Path, PathBuf},
    sync::{
        OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use anyhow::{Context as _, Result};
use clash_verge_logging::{Type, logging, logging_error};
use tauri::Manager as _;
use tauri_plugin_dialog::MessageDialogKind;

use crate::{
    core::handle,
    module::lightweight,
    process::AsyncHandler,
    utils::{ask::ask, dirs, window_manager::WindowManager},
};

const INSTALLER: &str = "MicrosoftEdgeWebview2Setup.exe";
const DOWNLOAD_PAGE: &str = "https://developer.microsoft.com/microsoft-edge/webview2/consumer/";
const SPARE_DATA_FOLDER: &str = "webview-spare";
/// Лежит, пока окно открывается только с запасными данными.
const SPARE_DATA_MARK: &str = "webview-spare-in-use";

/// Отказ бывает временным: прежний движок ещё не закрылся после перезапуска.
const TRY_AGAIN_AFTER: [Duration; 2] = [Duration::from_secs(3), Duration::from_secs(10)];

/// Был ли WebView2 при запуске. Ответ на весь запуск один: Tauri спрашивает
/// систему раз и потом без перезапуска окон не строит.
static PRESENT_AT_START: OnceLock<bool> = OnceLock::new();

/// Испорченные данные WebView2 не дают окну открыться. Чьи они на самом деле,
/// снаружи не узнать, поэтому обычные данные остаются как есть, а окно до конца
/// запуска работает с запасными.
static USE_SPARE_DATA: AtomicBool = AtomicBool::new(false);

#[derive(Debug)]
pub enum NoWindow {
    Missing,
    /// WebView2 поставили, пока приложение работало.
    InstalledSinceStart,
    Refused(String),
}

fn is_present() -> bool {
    tauri::webview_version().is_ok()
}

/// Звать до строительства приложения.
pub fn look_at_start() {
    PRESENT_AT_START.get_or_init(is_present);
}

pub fn why_there_can_be_no_window() -> Option<NoWindow> {
    if !is_present() {
        Some(NoWindow::Missing)
    } else if PRESENT_AT_START.get() == Some(&false) {
        Some(NoWindow::InstalledSinceStart)
    } else {
        None
    }
}

/// Где окну держать данные вместо обычного места.
pub fn spare_data_folder() -> Option<PathBuf> {
    if !USE_SPARE_DATA.load(Ordering::Acquire) {
        return None;
    }
    beside_the_usual_data(SPARE_DATA_FOLDER)
}

fn beside_the_usual_data(name: &str) -> Option<PathBuf> {
    let place = handle::Handle::app_handle().path().app_local_data_dir().ok()?;
    Some(place.join(name))
}

/// Окно построено — с запасными данными или с обычными.
pub fn remember_which_data_opened(spare: bool) {
    if let Some(mark) = beside_the_usual_data(SPARE_DATA_MARK) {
        logging_error!(Type::Window, keep_the_mark(&mark, spare));
    }
}

fn keep_the_mark(mark: &Path, spare: bool) -> std::io::Result<()> {
    match (spare, mark.exists()) {
        (true, false) => std::fs::write(mark, ""),
        (false, true) => std::fs::remove_file(mark),
        _ => Ok(()),
    }
}

fn only_the_spare_opened_last_time() -> bool {
    beside_the_usual_data(SPARE_DATA_MARK).is_some_and(|mark| mark.exists())
}

/// Не ждать: конец запуска ждёт первое окно.
pub fn help_with_the_window(why: NoWindow) {
    static HELPING: AtomicBool = AtomicBool::new(false);
    if HELPING.swap(true, Ordering::AcqRel) {
        return;
    }
    AsyncHandler::spawn(move || async move {
        match why {
            NoWindow::Missing => offer_to_install().await,
            NoWindow::InstalledSinceStart => offer_to_restart().await,
            NoWindow::Refused(reason) => mend(reason).await,
        }
        HELPING.store(false, Ordering::Release);
    });
}

async fn offer_to_install() {
    if agrees(
        clash_verge_i18n::t!("windowTrouble.missing.body").into_owned(),
        "windowTrouble.missing.agree",
    )
    .await
    {
        logging_error!(Type::Window, run_the_installer().await);
        if is_present() {
            crate::feat::restart_app().await;
        } else {
            offer_the_download_page().await;
        }
    }
}

async fn offer_to_restart() {
    if agrees(
        clash_verge_i18n::t!("windowTrouble.installed.body").into_owned(),
        "windowTrouble.installed.agree",
    )
    .await
    {
        crate::feat::restart_app().await;
    }
}

async fn mend(reason: String) {
    if only_the_spare_opened_last_time() && is_the_window_missed() && opens_with_the_spare_data().await {
        return;
    }
    for pause in TRY_AGAIN_AFTER {
        tokio::time::sleep(pause).await;
        if !is_the_window_missed() || opens().await {
            return;
        }
    }
    if opens_with_the_spare_data().await {
        return;
    }

    let body = clash_verge_i18n::t!(
        "windowTrouble.refused.body",
        reason = crate::cmd::public_error_text(&reason)
    );
    if !is_the_window_missed() || !agrees(body.into_owned(), "windowTrouble.refused.agree").await {
        return;
    }
    logging_error!(Type::Window, run_the_installer().await);
    if is_the_window_missed() && !opens().await {
        offer_the_download_page().await;
    }
}

async fn opens_with_the_spare_data() -> bool {
    logging!(warn, Type::Window, "Пробую открыть окно с запасными данными WebView2");
    USE_SPARE_DATA.store(true, Ordering::Release);
    let opened = opens().await;
    if !opened {
        USE_SPARE_DATA.store(false, Ordering::Release);
    }
    opened
}

/// Окна нет, а человек его открывал и с тех пор не передумал.
fn is_the_window_missed() -> bool {
    !handle::Handle::global().is_exiting()
        && !lightweight::is_in_lightweight_mode()
        && WindowManager::get_main_window().is_none()
}

async fn offer_the_download_page() {
    if agrees(
        clash_verge_i18n::t!("windowTrouble.byHand.body").into_owned(),
        "windowTrouble.byHand.agree",
    )
    .await
    {
        logging_error!(Type::Window, open::that_detached(DOWNLOAD_PAGE));
    }
}

/// Согласие человека. Во время выхода не спрашивают, и согласие, данное до
/// него, уже ничего не запускает.
async fn agrees(body: String, agree: &str) -> bool {
    if handle::Handle::global().is_exiting() {
        return false;
    }
    let agreed = ask(
        crate::constants::branding::APP_NAME,
        body,
        clash_verge_i18n::t!(agree).into_owned(),
        MessageDialogKind::Warning,
    )
    .await;
    agreed && !handle::Handle::global().is_exiting()
}

/// Окно есть — построено сейчас или кем-то другим.
async fn opens() -> bool {
    match WindowManager::build_the_window().await {
        Ok(()) => {
            lightweight::listen_to_the_new_window().await;
            true
        }
        Err(e) => {
            logging!(error, Type::Window, "Окно снова не создалось: {}", e);
            false
        }
    }
}

/// Установщик Microsoft сам показывает ход загрузки. Прав администратора не
/// просит: без них WebView2 ставится для одного пользователя.
async fn run_the_installer() -> Result<()> {
    let installer = dirs::app_resources_dir()?.join(INSTALLER);
    logging!(info, Type::Window, "Запускаю установщик WebView2");
    let status = AsyncHandler::spawn_blocking(move || std::process::Command::new(installer).arg("/install").status())
        .await?
        .context("the WebView2 installer did not start")?;
    logging!(info, Type::Window, "Установщик WebView2 завершился: {}", status);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::keep_the_mark;

    #[test]
    fn the_mark_lies_only_while_the_spare_data_is_needed() {
        let mark = std::env::temp_dir().join(format!("spare-mark-{}", std::process::id()));
        for (spare, lies) in [(false, false), (true, true), (true, true), (false, false)] {
            assert!(keep_the_mark(&mark, spare).is_ok());
            assert_eq!(mark.exists(), lies);
        }
    }
}
