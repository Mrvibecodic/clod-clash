#[cfg(target_os = "windows")]
use crate::utils::schtasks;
use crate::{config::Config, core::handle::Handle};
use anyhow::Result;
use clash_verge_logging::{Type, logging};
#[cfg(not(target_os = "windows"))]
use tauri_plugin_autostart::ManagerExt as _;
#[cfg(target_os = "windows")]
use tauri_plugin_clash_verge_sysinfo::is_current_app_handle_admin;

/// `switched_on_by_hand` — человек только что включил автозапуск в настройках,
/// а не сверка на старте и не возврат резервной копии.
pub async fn update_launch(switched_on_by_hand: bool) -> Result<()> {
    let enable_auto_launch = { Config::verge().await.latest_arc().enable_auto_launch };
    let is_enable = enable_auto_launch.unwrap_or(false);
    logging!(info, Type::System, "Setting auto-launch enabled state to: {is_enable}");

    #[cfg(target_os = "windows")]
    {
        let is_admin = is_current_app_handle_admin(Handle::app_handle());
        schtasks::set_auto_launch(is_enable, is_admin, switched_on_by_hand)
            .await
            .map_err(|e| {
                anyhow::anyhow!(
                    "{}",
                    clash_verge_i18n::t!("errors.autostartNotChanged", reason = format!("{e:#}"))
                )
            })?;
    }

    #[cfg(not(target_os = "windows"))]
    {
        let _ = switched_on_by_hand;
        let app_handle = Handle::app_handle();
        let autostart_manager = app_handle.autolaunch();
        let outcome = if is_enable {
            autostart_manager.enable()
        } else {
            autostart_manager.disable()
        };
        if let Err(e) = outcome {
            logging!(error, Type::System, "auto-launch change failed: {e}");
            // clod:autostart — отказ больше не выдаётся за успех: иначе тумблер
            // оставался включённым, а при следующем входе приложение не стартовало.
            return Err(anyhow::anyhow!(
                "{}",
                clash_verge_i18n::t!("errors.autostartNotChanged", reason = e.to_string())
            ));
        }
    }

    Ok(())
}
