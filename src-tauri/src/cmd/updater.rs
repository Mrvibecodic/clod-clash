use super::CmdResult;
use crate::core::{SilentUpdater, updater};
use tauri::{
    AppHandle, Manager as _, Webview,
    ipc::Channel,
    window::{ProgressBarState, ProgressBarStatus},
};

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppUpdateMetadata {
    rid: tauri::ResourceId,
    current_version: String,
    version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    body: Option<String>,
    raw_json: serde_json::Value,
}

#[tauri::command]
pub async fn check_app_update(webview: Webview) -> CmdResult<Option<AppUpdateMetadata>> {
    let Some(update) = updater::check_update_with_fallback(webview.app_handle())
        .await
        .map_err(|err| super::public_error_text(&format!("{err:#}")))?
    else {
        return Ok(None);
    };
    let current_version = update.current_version.clone();
    let version = update.version.clone();
    let body = update.body.clone();
    let raw_json = update.raw_json.clone();
    let rid = webview.resources_table().add(update);
    Ok(Some(AppUpdateMetadata {
        rid,
        current_version,
        version,
        body,
        raw_json,
    }))
}

/// Поставить обновление, найденное `check_app_update`, и перезапуститься.
/// `false` — не поставлено: отменили или установка сорвалась (о срыве уже
/// сказано — окну или уведомлением). Перезапуск здесь, а не в окне:
/// окно могло закрыться посреди загрузки (облегчённый режим), а поставленное
/// без перезапуска оставило бы приложение на старой копии. На Windows
/// установщик завершает процесс сам.
#[tauri::command]
pub async fn install_app_update(
    webview: Webview,
    rid: tauri::ResourceId,
    on_event: Channel<updater::DownloadEvent>,
) -> CmdResult<bool> {
    let update = webview
        .resources_table()
        .get::<tauri_plugin_updater::Update>(rid)
        .map_err(|err| super::public_error_text(&format!("{err:#}")))?;
    let taskbar = parking_lot::Mutex::new(TaskbarProgress::new(webview.app_handle().clone()));
    let installed = SilentUpdater::global()
        .install_manually(webview.app_handle(), (*update).clone(), |event| {
            taskbar.lock().follow(&event);
            let _ = on_event.send(event);
        })
        .await
        .map_err(|err| super::public_error_text(&format!("{err:#}")))?;
    if installed {
        crate::feat::restart_app().await;
    }
    Ok(installed)
}

/// Портативную копию окно обновления не ставит, а отправляет на страницу релиза.
#[tauri::command]
pub fn get_portable_flag() -> bool {
    updater::this_copy_is_portable()
}

#[tauri::command]
pub fn cancel_app_update() {
    SilentUpdater::global().cancel_manual_install();
}

/// Ход загрузки обновления на кнопке окна в панели задач Windows. Снимается
/// по концу загрузки, отмене и сбою — вместе с самим собой. На macOS и Linux
/// полоса общая для приложения и пережила бы закрытое посреди загрузки окно.
struct TaskbarProgress {
    app: AppHandle,
    total: Option<u64>,
    done: u64,
    shown: Option<Option<u64>>,
}

impl TaskbarProgress {
    const fn new(app: AppHandle) -> Self {
        Self {
            app,
            total: None,
            done: 0,
            shown: None,
        }
    }

    fn follow(&mut self, event: &updater::DownloadEvent) {
        match event {
            updater::DownloadEvent::Started { content_length } => {
                self.total = *content_length;
                self.show(percent(0, self.total));
            }
            updater::DownloadEvent::Progress { chunk_length } => {
                self.done = self.done.saturating_add(*chunk_length as u64);
                self.show(percent(self.done, self.total));
            }
            updater::DownloadEvent::Finished => self.clear(),
        }
    }

    /// `None` — размер неизвестен: полоса бежит без числа.
    fn show(&mut self, progress: Option<u64>) {
        if self.shown == Some(progress) {
            return;
        }
        self.shown = Some(progress);
        self.set(ProgressBarState {
            status: Some(if progress.is_some() {
                ProgressBarStatus::Normal
            } else {
                ProgressBarStatus::Indeterminate
            }),
            progress,
        });
    }

    fn clear(&mut self) {
        if self.shown.take().is_some() {
            self.set(ProgressBarState {
                status: Some(ProgressBarStatus::None),
                progress: None,
            });
        }
    }

    // Окно могло закрыться посреди загрузки — тогда показывать негде.
    fn set(&self, state: ProgressBarState) {
        if cfg!(windows)
            && let Some(window) = self.app.get_webview_window("main")
        {
            let _ = window.set_progress_bar(state);
        }
    }
}

impl Drop for TaskbarProgress {
    fn drop(&mut self) {
        self.clear();
    }
}

/// Проценты загруженного; `None`, когда размер неизвестен.
fn percent(done: u64, total: Option<u64>) -> Option<u64> {
    let total = total.filter(|total| *total > 0)?;
    Some(done.saturating_mul(100).checked_div(total).unwrap_or(0).min(100))
}

#[cfg(test)]
mod tests {
    use super::percent;

    #[test]
    fn the_taskbar_shows_whole_percents_and_nothing_for_an_unknown_size() {
        assert_eq!(percent(0, Some(200)), Some(0));
        assert_eq!(percent(1, Some(200)), Some(0));
        assert_eq!(percent(100, Some(200)), Some(50));
        assert_eq!(percent(200, Some(200)), Some(100));
        assert_eq!(percent(300, Some(200)), Some(100));
        assert_eq!(percent(10, None), None);
        assert_eq!(percent(10, Some(0)), None);
    }
}
