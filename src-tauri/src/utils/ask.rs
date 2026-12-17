use tauri_plugin_dialog::{DialogExt as _, MessageDialogButtons, MessageDialogKind};

/// Спросить человека системным окном — оно не зависит от окна приложения.
/// `true` — согласился; «Позже», закрытый и несостоявшийся вопрос — `false`.
pub async fn ask(title: impl Into<String>, body: String, agree: String, kind: MessageDialogKind) -> bool {
    let later = clash_verge_i18n::t!("notifications.updateReady.later").into_owned();
    let (tx, rx) = tokio::sync::oneshot::channel();

    crate::core::handle::Handle::app_handle()
        .dialog()
        .message(body)
        .title(title)
        .buttons(MessageDialogButtons::OkCancelCustom(agree, later))
        .kind(kind)
        .show(move |agreed| {
            let _ = tx.send(agreed);
        });

    rx.await.unwrap_or(false)
}
