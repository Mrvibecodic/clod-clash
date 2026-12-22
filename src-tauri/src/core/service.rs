#[cfg(any(windows, target_os = "macos"))]
use crate::utils::dirs;
use crate::{
    config::Config,
    constants::timing,
    core::{handle::Handle, owner_identity::current_owner_credentials, runtime_bundle::collect_runtime_bundle},
};
use anyhow::{Context as _, Result, bail};
use backon::{ConstantBuilder, Retryable as _};
use clash_verge_logging::{Type, logging};
use clod_service::{
    IPC_AUTH_EXPECT, IpcCommand, MIN_REQUIRED_SERVICE_REVISION, OwnerSessionProof, ProtocolInfo, ProtocolVersion,
    ServiceErrorCode, ServiceStatusSnapshot, StageRuntimeOutcome, StartClashRequest,
};
use compact_str::CompactString;
use parking_lot::Mutex;
use scopeguard::defer;
use std::{
    borrow::Cow,
    env::current_exe,
    future::Future,
    path::{Path, PathBuf},
    process::Command as StdCommand,
    sync::{
        LazyLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::Notify;

static ACTIVE_SERVICE_SESSION: LazyLock<Mutex<Option<ActiveServiceSession>>> = LazyLock::new(|| Mutex::new(None));

#[derive(Clone)]
struct ActiveServiceSession {
    proof: OwnerSessionProof,
    supports_runtime_staging: bool,
}

fn generate_service_session_token() -> Result<String> {
    let mut bytes = [0_u8; 32];
    getrandom::fill(&mut bytes).context("failed to generate service owner session")?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn active_service_session() -> Result<OwnerSessionProof> {
    ACTIVE_SERVICE_SESSION
        .lock()
        .as_ref()
        .map(|session| session.proof.clone())
        .context("service owner session is not active")
}

pub(crate) fn active_service_supports_runtime_staging() -> bool {
    ACTIVE_SERVICE_SESSION
        .lock()
        .as_ref()
        .is_some_and(|session| session.supports_runtime_staging)
}

pub(crate) fn clear_active_service_session() {
    ACTIVE_SERVICE_SESSION.lock().take();
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServiceBusy;

impl std::fmt::Display for ServiceBusy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("service operation already running")
    }
}

impl std::error::Error for ServiceBusy {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ElevationPending;

impl std::fmt::Display for ElevationPending {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the system authorisation dialog has not been answered yet")
    }
}

impl std::error::Error for ElevationPending {}

/// Человек не дал прав администратора на удаление службы.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UninstallDeclined;

impl std::fmt::Display for UninstallDeclined {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&clash_verge_i18n::t!("service.uninstallDeclined"))
    }
}

impl std::error::Error for UninstallDeclined {}

static ELEVATION_IN_FLIGHT: AtomicBool = AtomicBool::new(false);
static BUNDLE_REJECTION: LazyLock<Mutex<Option<crate::core::runtime_bundle::UnusableBundle>>> =
    LazyLock::new(|| Mutex::new(None));

pub(crate) fn bundle_rejection() -> Option<String> {
    BUNDLE_REJECTION
        .lock()
        .as_ref()
        .map(|rejection| rejection.message.clone())
}

pub(crate) fn bundle_rejection_for(config: &serde_yaml_ng::Mapping) -> Option<String> {
    let remembered = BUNDLE_REJECTION.lock().clone()?;
    let providers = crate::core::runtime_bundle::provider_fingerprint(config);
    (providers == remembered.providers).then_some(remembered.message)
}

pub(crate) async fn bundle_rejection_for_the_running_config() -> Option<String> {
    BUNDLE_REJECTION.lock().as_ref()?;
    let runtime = Config::runtime().await;
    let running = runtime.data_arc();
    bundle_rejection_for(running.config.as_ref()?)
}

fn forget_bundle_rejection() {
    BUNDLE_REJECTION.lock().take();
}

fn remember_bundle_rejection(rejection: &crate::core::runtime_bundle::UnusableBundle) {
    *BUNDLE_REJECTION.lock() = Some(rejection.clone());
}

pub fn elevation_in_flight() -> bool {
    ELEVATION_IN_FLIGHT.load(Ordering::Acquire)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServiceStatus {
    Ready,
    NeedsReinstall,
    InstallRequired,
    UninstallRequired,
    ReinstallRequired,
    ForceReinstallRequired,
    Unavailable(String),
}

pub struct ServiceManager {
    status: Mutex<ServiceStatus>,
    operation_running: AtomicBool,
    operation_started: Mutex<Option<Instant>>,
    operation_done: Notify,
}

#[cfg(not(target_os = "macos"))]
fn service_core_path(clash_core: &str, bin_ext: &str) -> Result<PathBuf> {
    Ok(current_exe()?.with_file_name(format!("{clash_core}{bin_ext}")))
}

/// Установщик кладёт службе копии ядер. Пути и отпечатки передаются явно:
/// копию получает и ядро из папки, куда пишет пользователь (портативная
/// сборка, ~/Applications), — подлинность подтверждает отпечаток.
fn core_install_arguments() -> Vec<String> {
    let bin_ext = if cfg!(windows) { ".exe" } else { "" };
    core_install_arguments_for(
        crate::config::IVerge::VALID_CLASH_CORES
            .iter()
            .filter_map(|core| service_core_path(core, bin_ext).ok()),
    )
}

fn core_install_arguments_for(cores: impl IntoIterator<Item = PathBuf>) -> Vec<String> {
    use sha2::{Digest as _, Sha256};
    let mut arguments = vec!["--install-service".to_owned()];
    for path in cores {
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        arguments.push("--install-core".to_owned());
        arguments.push(path.to_string_lossy().into_owned());
        arguments.push("--sha256".to_owned());
        arguments.push(format!("{:x}", Sha256::digest(&bytes)));
    }
    arguments
}

pub async fn bundled_core_path() -> Result<PathBuf> {
    let verge_config = Config::verge().await;
    let clash_core = verge_config.latest_arc().get_valid_clash_core();
    drop(verge_config);
    let bin_ext = if cfg!(windows) { ".exe" } else { "" };
    service_core_path(&clash_core, bin_ext)
}

#[cfg(target_os = "macos")]
fn service_core_path(clash_core: &str, bin_ext: &str) -> Result<PathBuf> {
    let binary_name = format!("{clash_core}{bin_ext}");
    let exe_path = current_exe()?;
    let candidate = exe_path.with_file_name(&binary_name);

    if !is_macos_app_translocated(&exe_path) {
        return Ok(candidate);
    }

    if let Some(stable_path) = stable_macos_core_path_for_translocated_app(&exe_path, &binary_name) {
        logging!(
            warn,
            Type::Service,
            "macOS App Translocation detected for core path {:?}; using stable installed path {:?}",
            candidate,
            stable_path
        );
        return Ok(stable_path);
    }

    notify_translocated_core_path();
    bail!(
        "macOS App Translocation detected; refusing to start service with temporary core path {:?}",
        candidate
    )
}

#[cfg(target_os = "macos")]
fn notify_translocated_core_path() {
    crate::process::AsyncHandler::spawn(|| async {
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        crate::core::handle::Handle::notice_message(
            "set_config::error",
            clash_verge_i18n::t!("service.translocatedCorePath").to_string(),
        );
    });
}

#[cfg(target_os = "macos")]
fn is_macos_app_translocated(path: &Path) -> bool {
    path.components()
        .any(|component| component.as_os_str() == "AppTranslocation")
}

#[cfg(target_os = "macos")]
fn stable_macos_core_path_for_translocated_app(exe_path: &Path, binary_name: &str) -> Option<PathBuf> {
    let bundle_name = macos_app_bundle_name(exe_path)?;
    macos_core_path_in_install_roots(
        &bundle_name,
        binary_name,
        [Path::new("/Applications"), Path::new("/Applications/Utilities")],
    )
}

#[cfg(target_os = "macos")]
fn macos_app_bundle_name(path: &Path) -> Option<std::ffi::OsString> {
    path.ancestors().find_map(|ancestor| {
        let is_app_bundle = ancestor
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| extension.eq_ignore_ascii_case("app"));

        if is_app_bundle {
            ancestor.file_name().map(std::ffi::OsString::from)
        } else {
            None
        }
    })
}

#[cfg(target_os = "macos")]
fn macos_core_path_in_install_roots<'a>(
    bundle_name: &std::ffi::OsStr,
    binary_name: &str,
    install_roots: impl IntoIterator<Item = &'a Path>,
) -> Option<PathBuf> {
    install_roots.into_iter().find_map(|root| {
        let core_path = root
            .join(Path::new(bundle_name))
            .join("Contents")
            .join("MacOS")
            .join(binary_name);

        core_path.is_file().then_some(core_path)
    })
}

/// Установщик службы и её файлы запускаются из папки программы: метку
/// карантина с них снимаем до запуска установщика. Копии ядер служба пишет в
/// новые файлы, метка на них не переходит.
#[cfg(target_os = "macos")]
fn macos_unquarantine_shell(install_path: &Path) -> String {
    let quoted: String = install_path
        .parent()
        .map(|dir| format!(" {}", shell_single_quote(&dir.to_string_lossy())))
        .unwrap_or_default();
    format!("/usr/bin/xattr -dr com.apple.quarantine{quoted} 2>/dev/null || true")
}

/// `pkill -f` сравнивает по расширенному регулярному выражению: путь с
/// `(`, `+`, `[` (`Clod Clash (1).app`) иначе не совпал бы сам с собой.
#[cfg(any(target_os = "macos", test))]
fn ere_literal(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for ch in text.chars() {
        if matches!(
            ch,
            '.' | '[' | ']' | '(' | ')' | '{' | '}' | '*' | '+' | '?' | '^' | '$' | '|' | '\\'
        ) {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    escaped
}

/// Служба прежних версий общая с Clash Verge Rev: без него снимается целиком,
/// при нём из её записей о запуске уходит наше ядро, иначе после перезагрузки
/// она подняла бы его вторым рядом с нашей службой.
#[cfg(target_os = "macos")]
const fn macos_retire_legacy_service_shell() -> &'static str {
    "legacy=io.github.clash-verge-rev.clash-verge-rev.service; \
plist=\"/Library/LaunchDaemons/$legacy.plist\"; \
ours='/Clod Clash.app/Contents/MacOS/verge-mihomo'; \
cvr=0; for d in '/Applications/Clash Verge.app' /Users/*/'Applications/Clash Verge.app'; do if [ -d \"$d\" ]; then cvr=1; fi; done; \
if [ \"$cvr\" = 1 ]; then \
held=0; if /usr/bin/pgrep -U root -f \"$ours\" >/dev/null 2>&1; then held=1; /bin/launchctl bootout system \"$plist\" 2>/dev/null || true; fi; \
/usr/bin/find '/Library/Application Support/clash-verge-service' '/var/root/.local/state/clash-verge-service' -name desired-state.json -type f -exec /usr/bin/grep -l -e 'Clod Clash.app' -e 'io.clodclash.app' {} + 2>/dev/null \
| while IFS= read -r f; do /bin/mv -f \"$f\" \"$f.clodclash.bak\"; done; \
/usr/bin/pkill -U root -f \"$ours\" 2>/dev/null || true; \
if [ \"$held\" = 1 ] && [ -f \"$plist\" ]; then for _ in 1 2 3 4 5; do /bin/launchctl bootstrap system \"$plist\" 2>/dev/null && break; /bin/sleep 1; done; fi; \
else \
/bin/launchctl bootout system \"$plist\" 2>/dev/null || true; \
/usr/bin/pkill -U root -f \"$ours\" 2>/dev/null || true; \
/bin/rm -f \"$plist\"; \
/bin/rm -rf \"/Library/PrivilegedHelperTools/$legacy.bundle\" '/Library/Application Support/clash-verge-service' '/var/root/.local/state/clash-verge-service' '/var/run/clash-verge-service'; \
fi"
}

#[cfg(target_os = "macos")]
fn macos_force_stop_core_shell() -> String {
    // Только наши ядра, по пути: ядра Clash Verge Rev от root называются так же.
    let mut ours = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        ours.push(exe.with_file_name("verge-mihomo"));
    }
    if let Ok(paths) = clod_service::service_paths() {
        ours.push(paths.core_dir().join("verge-mihomo"));
    }
    let mut parts: Vec<String> = ours
        .iter()
        .map(|path| {
            format!(
                "/usr/bin/pkill -U root -f {} 2>/dev/null || true",
                shell_single_quote(&ere_literal(&path.to_string_lossy()))
            )
        })
        .collect();

    if let Ok(ipc) = dirs::sidecar_ipc_path()
        && let Ok(ipc_str) = dirs::path_to_str(&ipc)
    {
        let escaped = ipc_str.replace('\'', r"'\''");
        parts.push(format!("/bin/rm -f '{escaped}' 2>/dev/null || true"));
    }

    parts.join("; ")
}

#[cfg(target_os = "macos")]
fn escape_osascript_double_quoted_string(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn shell_single_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', r"'\''"))
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn quoted_core_install_arguments() -> String {
    core_install_arguments()
        .iter()
        .map(|argument| format!(" {}", shell_single_quote(argument)))
        .collect()
}

#[cfg(target_os = "windows")]
fn uninstall_service() -> Result<()> {
    logging!(info, Type::Service, "uninstall service");

    use deelevate::{PrivilegeLevel, Token};
    use runas::Command as RunasCommand;
    use std::os::windows::process::CommandExt as _;

    let binary_path = dirs::service_path()?;
    let uninstall_path = binary_path.with_file_name("clod-clash-service-uninstall.exe");

    if !uninstall_path.exists() {
        bail!(format!("uninstaller not found: {uninstall_path:?}"));
    }

    let token = Token::with_current_process()?;
    let level = token.privilege_level()?;
    let status = match level {
        PrivilegeLevel::NotPrivileged => RunasCommand::new(uninstall_path).show(false).status()?,
        _ => StdCommand::new(uninstall_path)
            .creation_flags(CREATE_NO_WINDOW)
            .status()?,
    };

    // Запрос прав, на который ответили «Нет», runas отдаёт кодом -1.
    if level == PrivilegeLevel::NotPrivileged && status.code() == Some(-1) {
        return Err(UninstallDeclined.into());
    }
    if !status.success() {
        bail!(
            "failed to uninstall service with status {}",
            status.code().unwrap_or(-1)
        );
    }

    Ok(())
}

#[cfg(target_os = "windows")]
fn install_service() -> Result<()> {
    use std::process::Output;
    logging!(info, Type::Service, "install service");

    use deelevate::{PrivilegeLevel, Token};
    use runas::Command as RunasCommand;
    use std::os::windows::process::CommandExt as _;

    let binary_path = dirs::service_path()?;
    let install_path = binary_path.with_file_name("clod-clash-service-install.exe");

    if !install_path.exists() {
        bail!(format!("installer not found: {install_path:?}"));
    }

    let token = Token::with_current_process()?;
    let level = token.privilege_level()?;
    let output = match level {
        PrivilegeLevel::NotPrivileged => {
            let status = RunasCommand::new(&install_path)
                .args(&core_install_arguments())
                .show(false)
                .status()?;
            Output {
                status,
                stdout: Vec::new(),
                stderr: Vec::new(),
            }
        }
        _ => StdCommand::new(&install_path)
            .args(core_install_arguments())
            .creation_flags(CREATE_NO_WINDOW)
            .output()?,
    };

    if let Some((code, err)) = check_output_error(&output) {
        logging!(
            error,
            Type::Service,
            "failed to install service code: {}, details: {}",
            code,
            err
        );
        bail!("failed to install service code: {}, details: {}", code, err);
    }

    Ok(())
}

#[cfg(target_os = "linux")]
const LINUX_SERVICE_BINARY: &str = "/var/lib/clod-clash-service/bin/clod-clash-service";

#[cfg(target_os = "linux")]
const LINUX_SERVICE_BIN_DIR: &str = "/var/lib/clod-clash-service/bin";

/// Копии ядер, которые запускает служба, — исполняемые так же, как она сама.
#[cfg(target_os = "linux")]
const LINUX_SERVICE_CORE_DIR: &str = "/var/lib/clod-clash-service/cores";

#[cfg(target_os = "linux")]
const LINUX_SERVICE_FCONTEXT: &str = "/var/lib/clod-clash-service/(bin|cores)(/.*)?";

#[cfg(target_os = "linux")]
fn selinux_is_enforcing() -> bool {
    std::fs::read_to_string("/sys/fs/selinux/enforce").is_ok_and(|value| value.trim() == "1")
}

#[cfg(target_os = "linux")]
fn selinux_install_prefix() -> String {
    selinux_install_prefix_for(selinux_is_enforcing())
}

#[cfg(target_os = "linux")]
fn selinux_install_prefix_for(enforcing: bool) -> String {
    if !enforcing {
        return String::new();
    }
    let dir = shell_single_quote(LINUX_SERVICE_BIN_DIR);
    let cores = shell_single_quote(LINUX_SERVICE_CORE_DIR);
    let fcontext = shell_single_quote(LINUX_SERVICE_FCONTEXT);
    format!(
        "mkdir -p {dir} {cores} >/dev/null 2>&1 || true; \
if command -v semanage >/dev/null 2>&1; then \
semanage fcontext -a -t bin_t {fcontext} >/dev/null 2>&1 || true; fi; \
if command -v chcon >/dev/null 2>&1; then chcon -R -t bin_t {dir} {cores} >/dev/null 2>&1 || true; fi; \
systemctl reset-failed clod-clash-service.service >/dev/null 2>&1 || true; "
    )
}

#[cfg(target_os = "linux")]
fn selinux_recovery_tail() -> String {
    selinux_recovery_tail_for(selinux_is_enforcing())
}

#[cfg(target_os = "linux")]
fn selinux_recovery_tail_for(enforcing: bool) -> String {
    if !enforcing {
        return String::new();
    }
    let binary = shell_single_quote(LINUX_SERVICE_BINARY);
    let fcontext = shell_single_quote(LINUX_SERVICE_FCONTEXT);
    format!(
        "; rc=$?; if [ \"$rc\" -ne 0 ] && [ -f {binary} ] && command -v chcon >/dev/null 2>&1; then \
chcon -t bin_t {binary} >/dev/null 2>&1 || true; \
if command -v semanage >/dev/null 2>&1; then \
semanage fcontext -a -t bin_t {fcontext} >/dev/null 2>&1 || true; fi; \
systemctl reset-failed clod-clash-service.service >/dev/null 2>&1 || true; \
systemctl start clod-clash-service.service >/dev/null 2>&1 || true; \
if systemctl is-active --quiet clod-clash-service.service; then rc=0; fi; fi; exit $rc"
    )
}

#[cfg(target_os = "linux")]
fn selinux_hint() -> String {
    if selinux_is_enforcing() {
        format!(" {}", clash_verge_i18n::t!("service.selinuxBlocked"))
    } else {
        String::new()
    }
}

#[cfg(target_os = "linux")]
const PKEXEC_NOT_AUTHORIZED: i32 = 126;

#[cfg(target_os = "linux")]
const fn pkexec_itself_failed(code: Option<i32>) -> bool {
    matches!(code, Some(PKEXEC_NOT_AUTHORIZED | 127))
}

#[cfg(target_os = "linux")]
fn pkexec_failure_hint(code: Option<i32>) -> String {
    match code {
        Some(PKEXEC_NOT_AUTHORIZED) => {
            "administrator rights were not granted: the polkit prompt was cancelled or declined".to_owned()
        }
        Some(127) => {
            "pkexec could not run the service installer: polkit is missing an agent for this session".to_owned()
        }
        other => format!("pkexec failed with status {}", exit_status_text(other)),
    }
}

#[cfg(target_os = "linux")]
fn exit_status_text(code: Option<i32>) -> String {
    code.map_or_else(
        || "unknown (terminated by a signal)".to_owned(),
        |code| code.to_string(),
    )
}

#[cfg(target_os = "linux")]
fn uninstall_service() -> Result<()> {
    logging!(info, Type::Service, "uninstall service");

    let uninstall_path = tauri::utils::platform::current_exe()?.with_file_name("clod-clash-service-uninstall");

    if !uninstall_path.exists() {
        bail!(format!("uninstaller not found: {uninstall_path:?}"));
    }

    let status = if linux_running_as_root() {
        StdCommand::new(&uninstall_path).status()?
    } else {
        let elevator = crate::utils::help::linux_elevator()?;
        let status = StdCommand::new(&elevator)
            .arg("--disable-internal-agent")
            .arg(&uninstall_path)
            .status()?;
        if status.code() == Some(PKEXEC_NOT_AUTHORIZED) {
            return Err(UninstallDeclined.into());
        }
        if pkexec_itself_failed(status.code()) {
            bail!("{}", pkexec_failure_hint(status.code()));
        }
        status
    };
    logging!(
        info,
        Type::Service,
        "uninstall status code:{}",
        exit_status_text(status.code())
    );

    if !status.success() {
        bail!(
            "failed to uninstall service with status {}",
            exit_status_text(status.code())
        );
    }

    Ok(())
}

#[cfg(target_os = "linux")]
fn install_service() -> Result<()> {
    logging!(info, Type::Service, "install service");

    let install_path = tauri::utils::platform::current_exe()?.with_file_name("clod-clash-service-install");

    if !install_path.exists() {
        bail!(format!("installer not found: {install_path:?}"));
    }

    let script = format!(
        "{}{}{}{}",
        selinux_install_prefix(),
        shell_single_quote(&install_path.to_string_lossy()),
        quoted_core_install_arguments(),
        selinux_recovery_tail()
    );

    let output = if linux_running_as_root() {
        StdCommand::new("sh").args(["-c", &script]).output()?
    } else {
        let elevator = crate::utils::help::linux_elevator()?;
        let output = StdCommand::new(&elevator)
            .args(["--disable-internal-agent", "sh", "-c", &script])
            .output()?;
        if pkexec_itself_failed(output.status.code()) {
            bail!("{}", pkexec_failure_hint(output.status.code()));
        }
        output
    };

    if let Some((code, err)) = check_output_error(&output) {
        logging!(
            error,
            Type::Service,
            "failed to install service code: {}, details: {}",
            code,
            err
        );
        bail!(
            "failed to install service code: {}, details: {}{}",
            code,
            err,
            selinux_hint()
        );
    }

    Ok(())
}

#[cfg(target_os = "linux")]
fn linux_running_as_root() -> bool {
    use crate::core::handle;
    use tauri_plugin_clash_verge_sysinfo::is_current_app_handle_admin;
    let app_handle = handle::Handle::app_handle();
    is_current_app_handle_admin(app_handle)
}

#[cfg(target_os = "macos")]
fn uninstall_service() -> Result<()> {
    logging!(info, Type::Service, "uninstall service");

    let binary_path = dirs::service_path()?;
    let uninstall_path = binary_path.with_file_name("clod-clash-service-uninstall");

    if !uninstall_path.exists() {
        bail!(format!("uninstaller not found: {uninstall_path:?}"));
    }

    let uninstall_shell: String = uninstall_path.to_string_lossy().into_owned();

    let prompt = clash_verge_i18n::t!("service.adminUninstallPrompt");
    let uninstall_quoted = shell_single_quote(&uninstall_shell);
    let shell = format!("{}; sudo {uninstall_quoted}", macos_force_stop_core_shell());
    let shell = escape_osascript_double_quoted_string(&shell);
    let command = format!(r#"do shell script "{shell}" with administrator privileges with prompt "{prompt}""#);

    let output = StdCommand::new("osascript").args(vec!["-e", &command]).output()?;

    if output.status.success() {
        return Ok(());
    }
    // «Отменить» в окне пароля osascript сообщает ошибкой -128.
    if String::from_utf8_lossy(&output.stderr).contains("(-128)") {
        return Err(UninstallDeclined.into());
    }
    bail!(
        "failed to uninstall service with status {}: {}",
        output.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&output.stderr).trim()
    );
}

#[cfg(target_os = "macos")]
fn install_service() -> Result<()> {
    logging!(info, Type::Service, "install service");

    let binary_path = dirs::service_path()?;
    let install_path = binary_path.with_file_name("clod-clash-service-install");

    if !install_path.exists() {
        bail!(format!("installer not found: {install_path:?}"));
    }

    let install_shell: String = install_path.to_string_lossy().into_owned();

    let gid = tauri_plugin_clash_verge_sysinfo::current_gid();
    let prompt = clash_verge_i18n::t!("service.adminInstallPrompt");
    let install_quoted = shell_single_quote(&install_shell);
    let shell = format!(
        "{}; {}; sudo CLOD_CLASH_SERVICE_GID={gid} {install_quoted}{}",
        macos_retire_legacy_service_shell(),
        macos_unquarantine_shell(&install_path),
        quoted_core_install_arguments()
    );
    let shell = escape_osascript_double_quoted_string(&shell);
    let command = format!(r#"do shell script "{shell}" with administrator privileges with prompt "{prompt}""#);

    let output = StdCommand::new("osascript").args(vec!["-e", &command]).output()?;
    if let Some((code, err)) = check_output_error(&output) {
        logging!(
            error,
            Type::Service,
            "failed to install service code: {}, details: {}",
            code,
            err
        );
        bail!("failed to install service code: {}, details: {}", code, err);
    }

    Ok(())
}

fn check_output_error(output: &std::process::Output) -> Option<(i32, Cow<'_, str>)> {
    if output.status.success() {
        return None;
    }
    let code = output.status.code().unwrap_or(-1);
    Some((code, describe_failure(code, &output.stdout, &output.stderr)))
}

fn describe_failure<'a>(code: i32, stdout: &'a [u8], stderr: &'a [u8]) -> Cow<'a, str> {
    let stderr = String::from_utf8_lossy(stderr);
    if !stderr.trim().is_empty() {
        return stderr;
    }
    let stdout = String::from_utf8_lossy(stdout);
    if !stdout.trim().is_empty() {
        return stdout;
    }
    match code {
        1223 => Cow::Borrowed("the elevation prompt was dismissed"),
        740 => Cow::Borrowed("the installer needs administrator rights"),
        1060 => Cow::Borrowed("the service is not registered"),
        1056 => Cow::Borrowed("the service is already running"),
        5 => Cow::Borrowed("access denied"),
        _ => Cow::Owned(format!(
            "the installer exited with code {code} and printed nothing (it runs elevated, so its output is not ours to read)"
        )),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceRegistration {
    Missing,
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    Stopped,
    Running,
    Unknown,
}

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Ответ `sc.exe <команда>` о нашей службе: код выхода и вывод.
#[cfg(target_os = "windows")]
fn sc(command: &str) -> Option<(Option<i32>, std::string::String)> {
    use std::os::windows::process::CommandExt as _;

    let output = StdCommand::new("sc.exe")
        .args([command, "clod_clash_service"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    Some((
        output.status.code(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
    ))
}

#[cfg(target_os = "windows")]
fn read_service_registration() -> ServiceRegistration {
    const SERVICE_DOES_NOT_EXIST: i32 = 1060;

    let Some((code, stdout)) = sc("query") else {
        return ServiceRegistration::Unknown;
    };

    match code {
        Some(0) => {
            let state = stdout.to_ascii_uppercase();
            if state.contains("RUNNING") || state.contains("START_PENDING") {
                ServiceRegistration::Running
            } else {
                ServiceRegistration::Stopped
            }
        }
        Some(SERVICE_DOES_NOT_EXIST) => ServiceRegistration::Missing,
        _ => ServiceRegistration::Unknown,
    }
}

#[cfg(target_os = "windows")]
fn run_start_registered_service() -> bool {
    use std::os::windows::process::CommandExt as _;

    const SERVICE_ALREADY_RUNNING: i32 = 1056;

    let Ok(output) = StdCommand::new("sc.exe")
        .args(["start", "clod_clash_service"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    else {
        return false;
    };

    let code = output.status.code().unwrap_or(-1);
    if matches!(code, 0 | SERVICE_ALREADY_RUNNING) {
        return true;
    }

    logging!(
        info,
        Type::Service,
        "the registered service did not start without rights: {}",
        describe_failure(code, &output.stdout, &output.stderr)
    );
    false
}

#[cfg(not(target_os = "windows"))]
#[allow(clippy::unused_async)]
pub async fn start_registered_service() -> bool {
    false
}

/// Запустить зарегистрированную службу без запроса прав. `sc.exe` ждёт
/// диспетчер служб, а на старте системы тот занят секундами, — поэтому вызов
/// идёт в отдельном потоке и не занимает рабочие, которые отвечают окну.
#[cfg(target_os = "windows")]
pub async fn start_registered_service() -> bool {
    tokio::task::spawn_blocking(run_start_registered_service)
        .await
        .unwrap_or(false)
}

/// Значение поля из вывода `sc.exe` («STATE : 1  STOPPED» → «1  STOPPED»).
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn sc_value(sc_output: &str, key: &str) -> Option<std::string::String> {
    sc_output.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        (name.trim() == key).then(|| value.trim().to_owned())
    })
}

/// По `sc query` (и, если нужно, `sc qc`) служба остановлена насовсем.
///
/// Остановленная служба с кодом выхода 1077 (`ERROR_SERVICE_NEVER_STARTED`) —
/// служба, которую система в эту загрузку ещё не запускала: поднимет её
/// автозапуск, если он у неё есть. Тип запуска «вручную» или «отключена»
/// (`sc qc`, START_TYPE 3 или 4) — поднимать её некому, это тоже «насовсем».
/// Любой другой код выхода — служба встала насовсем. Чего-то в ответе нет —
/// не знаем, и тогда это не «насовсем».
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn stopped_for_good_by(sc_query: &str, sc_qc: impl FnOnce() -> Option<std::string::String>) -> bool {
    const ERROR_SERVICE_NEVER_STARTED: u32 = 1077;
    const SERVICE_DEMAND_START: u32 = 3;
    const SERVICE_DISABLED: u32 = 4;

    let first_number = |value: std::string::String| value.split_whitespace().next()?.parse::<u32>().ok();
    let stopped =
        sc_value(sc_query, "STATE").is_some_and(|state| state.split_whitespace().any(|word| word == "STOPPED"));
    match sc_value(sc_query, "WIN32_EXIT_CODE").and_then(first_number) {
        _ if !stopped => false,
        None => false,
        Some(ERROR_SERVICE_NEVER_STARTED) => sc_qc()
            .and_then(|qc| sc_value(&qc, "START_TYPE"))
            .and_then(first_number)
            .is_some_and(|start| matches!(start, SERVICE_DEMAND_START | SERVICE_DISABLED)),
        Some(_) => true,
    }
}

#[cfg(target_os = "windows")]
fn read_stopped_for_good() -> bool {
    sc("query").is_some_and(|(code, stdout)| {
        code == Some(0)
            && stopped_for_good_by(&stdout, || {
                sc("qc").and_then(|(code, stdout)| (code == Some(0)).then_some(stdout))
            })
    })
}

/// Служба Windows остановлена насовсем: сама, автозапуском, она уже не
/// поднимется. Опрос — `sc.exe`, поэтому в отдельном потоке, как и
/// `service_registration`.
#[cfg(target_os = "windows")]
pub async fn stopped_for_good() -> bool {
    tokio::task::spawn_blocking(read_stopped_for_good)
        .await
        .unwrap_or(false)
}

#[cfg(not(target_os = "windows"))]
#[allow(clippy::unused_async)]
pub async fn stopped_for_good() -> bool {
    false
}

/// Как служба зарегистрирована в системе. Опрос — внешняя программа
/// (`sc.exe`, `systemctl`, `launchctl`), на старте системы она тянется
/// секундами, — поэтому он идёт в отдельном потоке и не занимает рабочие,
/// которые отвечают окну.
pub async fn service_registration() -> ServiceRegistration {
    tokio::task::spawn_blocking(read_service_registration)
        .await
        .unwrap_or(ServiceRegistration::Unknown)
}

#[cfg(target_os = "linux")]
fn read_service_registration() -> ServiceRegistration {
    if !Path::new("/etc/systemd/system/clod-clash-service.service").exists() {
        return ServiceRegistration::Missing;
    }
    let Ok(output) = StdCommand::new("systemctl")
        .args(["is-active", "clod-clash-service.service"])
        .output()
    else {
        return ServiceRegistration::Unknown;
    };
    match String::from_utf8_lossy(&output.stdout).trim() {
        "active" | "activating" | "reloading" | "deactivating" => ServiceRegistration::Running,
        "inactive" | "failed" => ServiceRegistration::Stopped,
        _ => ServiceRegistration::Unknown,
    }
}

#[cfg(target_os = "macos")]
fn read_service_registration() -> ServiceRegistration {
    const LABEL: &str = "io.clodclash.app.service";

    if !Path::new("/Library/LaunchDaemons/io.clodclash.app.service.plist").exists() {
        return ServiceRegistration::Missing;
    }
    match StdCommand::new("/bin/launchctl")
        .args(["print", &format!("system/{LABEL}")])
        .output()
    {
        Ok(output) if output.status.success() => ServiceRegistration::Running,
        _ => ServiceRegistration::Unknown,
    }
}

#[cfg(target_os = "windows")]
fn reinstall_service() -> Result<()> {
    logging!(info, Type::Service, "reinstall service");

    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use deelevate::{PrivilegeLevel, Token};
    use runas::Command as RunasCommand;
    use std::os::windows::process::CommandExt as _;

    let binary_path = dirs::service_path()?;
    let uninstall_path = binary_path.with_file_name("clod-clash-service-uninstall.exe");
    let install_path = binary_path.with_file_name("clod-clash-service-install.exe");

    if !install_path.exists() {
        bail!(format!("installer not found: {install_path:?}"));
    }

    let ps_quote = |text: &str| format!("'{}'", text.replace('\'', "''"));
    let mut script = String::new();
    if uninstall_path.exists() {
        script.push_str(&format!("& {}; ", ps_quote(&uninstall_path.display().to_string())));
    }
    script.push_str(&format!("& {}", ps_quote(&install_path.display().to_string())));
    for argument in core_install_arguments() {
        script.push(' ');
        script.push_str(&ps_quote(&argument));
    }
    script.push_str("; exit $LASTEXITCODE");
    let encoded: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let encoded = STANDARD.encode(encoded);

    let args = ["-NoProfile", "-NonInteractive", "-EncodedCommand", &encoded];
    let token = Token::with_current_process()?;
    let status = match token.privilege_level()? {
        PrivilegeLevel::NotPrivileged => RunasCommand::new("powershell.exe").args(&args).show(false).status()?,
        _ => StdCommand::new("powershell.exe")
            .args(args)
            .creation_flags(CREATE_NO_WINDOW)
            .status()?,
    };

    if !status.success() {
        bail!(
            "failed to reinstall service with status {}",
            status.code().unwrap_or(-1)
        );
    }

    Ok(())
}

#[cfg(target_os = "linux")]
fn reinstall_service() -> Result<()> {
    logging!(info, Type::Service, "reinstall service");

    let exe = tauri::utils::platform::current_exe()?;
    let uninstall_path = exe.with_file_name("clod-clash-service-uninstall");
    let install_path = exe.with_file_name("clod-clash-service-install");

    if !install_path.exists() {
        bail!(format!("installer not found: {install_path:?}"));
    }

    let mut script = String::new();
    if uninstall_path.exists() {
        script.push_str(&shell_single_quote(&uninstall_path.to_string_lossy()));
        script.push_str("; ");
    }
    script.push_str(&selinux_install_prefix());
    script.push_str(&shell_single_quote(&install_path.to_string_lossy()));
    script.push_str(&quoted_core_install_arguments());
    script.push_str(&selinux_recovery_tail());

    let status = if linux_running_as_root() {
        StdCommand::new("sh").args(["-c", &script]).status()?
    } else {
        let elevator = crate::utils::help::linux_elevator()?;
        let status = StdCommand::new(&elevator)
            .args(["--disable-internal-agent", "sh", "-c", &script])
            .status()?;
        if pkexec_itself_failed(status.code()) {
            bail!("{}", pkexec_failure_hint(status.code()));
        }
        status
    };

    if !status.success() {
        bail!(
            "failed to reinstall service with status {}{}",
            exit_status_text(status.code()),
            selinux_hint()
        );
    }

    Ok(())
}

#[cfg(target_os = "macos")]
fn reinstall_service() -> Result<()> {
    logging!(info, Type::Service, "reinstall service");

    let binary_path = dirs::service_path()?;
    let uninstall_path = binary_path.with_file_name("clod-clash-service-uninstall");
    let install_path = binary_path.with_file_name("clod-clash-service-install");

    if !install_path.exists() {
        bail!(format!("installer not found: {install_path:?}"));
    }

    let gid = tauri_plugin_clash_verge_sysinfo::current_gid();
    let prompt = clash_verge_i18n::t!("service.adminInstallPrompt");

    let mut shell = macos_force_stop_core_shell();
    if uninstall_path.exists() {
        shell.push_str("; sudo ");
        shell.push_str(&shell_single_quote(&uninstall_path.to_string_lossy()));
    }
    shell.push_str("; ");
    shell.push_str(macos_retire_legacy_service_shell());
    shell.push_str("; ");
    shell.push_str(&macos_unquarantine_shell(&install_path));
    shell.push_str("; sudo CLOD_CLASH_SERVICE_GID=");
    shell.push_str(&gid.to_string());
    shell.push(' ');
    shell.push_str(&shell_single_quote(&install_path.to_string_lossy()));
    shell.push_str(&quoted_core_install_arguments());

    let shell = escape_osascript_double_quoted_string(&shell);
    let command = format!(r#"do shell script "{shell}" with administrator privileges with prompt "{prompt}""#);

    let output = StdCommand::new("osascript").args(vec!["-e", &command]).output()?;
    if let Some((code, err)) = check_output_error(&output) {
        logging!(
            error,
            Type::Service,
            "failed to reinstall service code: {}, details: {}",
            code,
            err
        );
        bail!("failed to reinstall service code: {}, details: {}", code, err);
    }

    Ok(())
}

fn force_reinstall_service() -> Result<()> {
    logging!(
        info,
        Type::Service,
        "Пользователь запросил принудительную переустановку службы"
    );
    reinstall_service().map_err(|err| {
        logging!(
            error,
            Type::Service,
            "Принудительная переустановка службы не удалась: {}",
            err
        );
        err
    })
}

async fn collect_service_runtime_bundle(config: &serde_yaml_ng::Mapping) -> Result<clod_service::RuntimeBundle> {
    let verge_config = Config::verge().await;
    let clash_core = verge_config.latest_arc().get_valid_clash_core();
    drop(verge_config);

    let bin_ext = if cfg!(windows) { ".exe" } else { "" };
    let bin_path = service_core_path(&clash_core, bin_ext)?;
    match collect_runtime_bundle(config, &crate::utils::dirs::app_home_dir()?, &bin_path) {
        Ok(bundle) => {
            forget_bundle_rejection();
            Ok(bundle)
        }
        Err(error) => {
            if let Some(unusable) = error.downcast_ref::<crate::core::runtime_bundle::UnusableBundle>() {
                logging!(
                    warn,
                    Type::Service,
                    "this configuration cannot be handed to the service: {unusable}"
                );
                remember_bundle_rejection(unusable);
            }
            Err(error)
        }
    }
}

pub(crate) enum StageRequest {
    Refused { code: u16, message: CompactString },
    Unbuildable(String),
    Answered(StageRuntimeOutcome),
}

impl StageRequest {
    pub(crate) const fn is_about_the_bundle(code: u16) -> bool {
        code == ServiceErrorCode::InvalidRuntimeAsset as u16 || code == ServiceErrorCode::InvalidInstallLocation as u16
    }
}

/// Вызов к службе без канала клиент IPC повторяет минутами; канала нет —
/// служба не ответит, и ждать её незачем.
fn the_service_channel_is_there() -> Result<()> {
    if is_service_ipc_path_exists() {
        Ok(())
    } else {
        bail!("{}", clash_verge_i18n::t!("service.noChannel"))
    }
}

pub(crate) async fn stage_runtime_by_service(config: &serde_yaml_ng::Mapping) -> Result<StageRequest> {
    the_service_channel_is_there()?;
    let session = active_service_session()?;
    let credentials = current_owner_credentials()?;
    let runtime = match collect_service_runtime_bundle(config).await {
        Ok(runtime) => runtime,
        Err(error) => {
            return match error.downcast_ref::<crate::core::runtime_bundle::UnusableBundle>() {
                Some(unusable) => Ok(StageRequest::Unbuildable(unusable.message.clone())),
                None => Err(error),
            };
        }
    };

    let response = clod_service::stage_runtime(&credentials, &session, &runtime)
        .await
        .context(clash_verge_i18n::t!("service.connectFailed"))?;
    if response.code > 0 {
        return Ok(StageRequest::Refused {
            code: response.code,
            message: response.message.into(),
        });
    }
    response
        .data
        .map(StageRequest::Answered)
        .context(clash_verge_i18n::t!("service.noStagingAnswer"))
}

pub(super) async fn start_with_existing_service(config: &serde_yaml_ng::Mapping, ready: ServiceReady) -> Result<()> {
    logging!(info, Type::Service, "Попытка запуска ядра через существующую службу");
    clear_active_service_session();

    let credentials = current_owner_credentials()?;
    let runtime = collect_service_runtime_bundle(config).await?;
    logging!(debug, Type::Service, "the runtime bundle for the service is ready");
    // Новое ядро служба начнёт писать в новый файл — журнал прошлого запуска
    // сохраняется до этого.
    crate::module::core_log_archive::before_new_run().await;
    let proposed_session_token = generate_service_session_token()?;
    let request = StartClashRequest {
        runtime,
        proposed_session_token: proposed_session_token.clone(),
        macos_proxy: None,
    };

    let response = match clod_service::start_clash(&credentials, &request).await {
        Ok(response) => response,
        Err(error) => {
            let token = request.proposed_session_token.clone();
            crate::process::AsyncHandler::spawn(move || async move { stop_an_unanswered_start(&token).await });
            return Err(error.context(clash_verge_i18n::t!("service.connectFailed")));
        }
    };

    if response.code > 0 {
        let err_msg = response.message;
        logging!(error, Type::Service, "Не удалось запустить ядро: {}", err_msg);
        bail!(err_msg);
    }

    let result = response.data.context(clash_verge_i18n::t!("service.noSessionAnswer"))?;
    *ACTIVE_SERVICE_SESSION.lock() = Some(ActiveServiceSession {
        proof: OwnerSessionProof {
            generation: result.session.generation,
            token: proposed_session_token,
        },
        supports_runtime_staging: ready.staging,
    });

    logging!(
        info,
        Type::Service,
        "Служба успешно запустила ядро (staging: {})",
        ready.staging
    );
    Ok(())
}

pub(super) async fn run_core_by_service(config: &serde_yaml_ng::Mapping) -> Result<()> {
    logging!(info, Type::Service, "Попытка запуска ядра через службу");

    let ready = SERVICE_MANAGER.refresh().await?;

    logging!(
        info,
        Type::Service,
        "Служба уже запущена и версия совпадает, используем напрямую"
    );
    start_with_existing_service(config, ready).await
}

pub(super) async fn get_clash_logs_by_service() -> Result<Vec<CompactString>> {
    logging!(debug, Type::Service, "Получение логов Clash в режиме службы");

    let credentials = current_owner_credentials()?;
    let response = clod_service::get_clash_logs(&credentials)
        .await
        .context(clash_verge_i18n::t!("service.connectFailed"))?;

    if response.code > 0 {
        let err_msg = response.message;
        logging!(
            error,
            Type::Service,
            "Не удалось получить логи Clash в режиме службы: {}",
            err_msg
        );
        bail!(err_msg);
    }

    logging!(debug, Type::Service, "Логи Clash в режиме службы успешно получены");
    Ok(response
        .data
        .unwrap_or_default()
        .into_iter()
        .map(CompactString::from)
        .collect())
}

pub(super) async fn get_clash_log_snapshot_by_service() -> Result<String> {
    let credentials = current_owner_credentials()?;
    let response = clod_service::get_clash_log_snapshot(&credentials)
        .await
        .context(clash_verge_i18n::t!("service.connectFailed"))?;

    if response.code > 0 {
        bail!(response.message);
    }

    Ok(text_of_snapshot(response.data.unwrap_or_default()))
}

/// Служба отдаёт файл журнала шестнадцатеричной строкой; строка журнала
/// начинается с `[`, так что текст за неё не примется.
fn text_of_snapshot(data: String) -> String {
    match hex::decode(&data) {
        Ok(bytes) => {
            String::from_utf8(bytes).unwrap_or_else(|err| String::from_utf8_lossy(err.as_bytes()).into_owned())
        }
        Err(_) => data,
    }
}

pub(super) async fn service_status() -> Result<ServiceStatusSnapshot> {
    let credentials = current_owner_credentials()?;
    let response = clod_service::get_status(&credentials)
        .await
        .context(clash_verge_i18n::t!("service.connectFailed"))?;
    if response.code > 0 {
        bail!(response.message);
    }
    response.data.context(clash_verge_i18n::t!("service.noStatusAnswer"))
}

/// Запуск мог дойти до службы, а ответ — потеряться: ядро, поднятое с нашим
/// ключом сеанса, останавливается, иначе оно осталось бы лишним, пока
/// приложение считает запуск неудавшимся.
async fn stop_an_unanswered_start(token: &str) {
    if ipc_path_present().await.is_err() {
        return;
    }
    let Ok(status) = service_status().await else {
        return;
    };
    let Some(generation) = running_generation(&status) else {
        return;
    };
    let proof = OwnerSessionProof {
        generation,
        token: token.to_owned(),
    };
    let Ok(credentials) = current_owner_credentials() else {
        return;
    };
    match clod_service::stop_clash(&credentials, &proof).await {
        Ok(response) if response.code == 0 => {
            logging!(warn, Type::Service, "stopped the core of a start that got no answer");
        }
        Ok(_) => {}
        Err(error) => logging!(
            warn,
            Type::Service,
            "could not stop the core of an unanswered start: {error:#}"
        ),
    }
}

fn running_generation(status: &ServiceStatusSnapshot) -> Option<u64> {
    status.is_active.then_some(status.active_generation).flatten()
}

fn session_is_gone(status: &ServiceStatusSnapshot, generation: u64) -> bool {
    running_generation(status) != Some(generation)
}

pub(super) async fn stop_core_by_service() -> Result<()> {
    logging!(info, Type::Service, "Остановка ядра через службу (IPC)");

    the_service_channel_is_there()?;
    let credentials = current_owner_credentials()?;
    let session = active_service_session()?;
    let response = match clod_service::stop_clash(&credentials, &session).await {
        Ok(response) => response,
        Err(error) => {
            if service_status()
                .await
                .is_ok_and(|status| session_is_gone(&status, session.generation))
            {
                logging!(
                    warn,
                    Type::Service,
                    "the stop request got no answer, but the core is already down: {error:#}"
                );
                clear_active_service_session();
                return Ok(());
            }
            return Err(error.context(clash_verge_i18n::t!("service.connectFailed")));
        }
    };

    if response.code > 0 {
        if response.code == ServiceErrorCode::NotActive as u16
            || response.code == ServiceErrorCode::StaleOwnerSession as u16
        {
            logging!(
                warn,
                Type::Service,
                "the running core is no longer ours ({}); nothing left to stop",
                response.message
            );
            clear_active_service_session();
            return Ok(());
        }
        let err_msg = response.message;
        logging!(error, Type::Service, "Не удалось остановить ядро: {}", err_msg);
        bail!(err_msg);
    }

    clear_active_service_session();
    logging!(info, Type::Service, "Служба успешно остановила ядро");
    Ok(())
}

const WINDOWS_PIPE_BUSY: i32 = 231;

fn ipc_path_busy(error: &std::io::Error) -> bool {
    cfg!(windows) && error.raw_os_error() == Some(WINDOWS_PIPE_BUSY)
}

async fn ipc_path_present() -> std::io::Result<()> {
    match Path::metadata(clod_service::IPC_PATH.as_ref()) {
        Ok(_) => Ok(()),
        Err(e) if ipc_path_busy(&e) => Ok(()),
        Err(e) => {
            let verge = Config::verge().await;
            let verge_last = verge.latest_arc();
            let is_enable = verge_last.enable_tun_mode.unwrap_or(false);
            if is_enable {
                logging!(warn, Type::Service, "Some issue with service IPC Path: {}", e);
            }
            Err(e)
        }
    }
}

pub async fn is_service_available() -> Result<()> {
    ipc_path_present().await?;
    clod_service::connect().await?;
    Ok(())
}

/// Служба годится; `staging` — умеет подменять рантайм без перезапуска ядра.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ServiceReady {
    pub staging: bool,
}

/// Ответ службы на один вопрос «кто ты»: рукопожатие и GetVersion одним клиентом.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ServiceProbe {
    /// Канала нет или рукопожатие не прошло.
    Silent(String),
    /// Рукопожатие прошло, а версия не прочлась или не годится.
    Outdated,
    Ready(ServiceReady),
}

#[derive(Debug, serde::Deserialize)]
struct VersionReply {
    code: u16,
    message: String,
    data: Option<ProtocolInfo>,
}

// Проводной контракт службы: сервер пускает к GetVersion только с этим
// заголовком. В крейте ключ приватный — при смене службы сверить.
const IPC_MAGIC_HEADER: &str = "X-IPC-Magic";

/// Что значит ответ на GetVersion; `None` — ответ не прочёлся (так отвечают
/// старые службы, у которых версия не `ProtocolInfo`).
const fn verdict(reply: Option<&VersionReply>) -> ServiceProbe {
    match reply {
        Some(VersionReply {
            code: 0,
            data: Some(info),
            ..
        }) if info.supports_client(ProtocolVersion::current(), MIN_REQUIRED_SERVICE_REVISION) => {
            ServiceProbe::Ready(ServiceReady {
                staging: info.supports_runtime_staging(),
            })
        }
        _ => ServiceProbe::Outdated,
    }
}

/// Один опрос службы: годится ли она нам и умеет ли staging. Кэша нет —
/// каждая точка решения спрашивает свежо, но один раз.
pub(crate) async fn probe_service() -> ServiceProbe {
    if let Err(e) = ipc_path_present().await {
        return ServiceProbe::Silent(e.to_string());
    }
    let client = match clod_service::connect().await {
        Ok(client) => client,
        Err(e) => return ServiceProbe::Silent(format!("{e:#}")),
    };
    let reply = match client
        .get(IpcCommand::GetVersion.as_ref())
        .header(IPC_MAGIC_HEADER, IPC_AUTH_EXPECT)
        .send()
        .await
    {
        Ok(response) => response.json::<VersionReply>().map_err(|e| e.to_string()),
        Err(e) => Err(e.to_string()),
    };
    let probe = verdict(reply.as_ref().ok());
    let probe = match probe {
        ServiceProbe::Ready(_) if !service_has_the_bundled_core().await => {
            logging!(info, Type::Service, "the service needs a reinstall to run the core");
            ServiceProbe::Outdated
        }
        other => other,
    };
    if probe == ServiceProbe::Outdated {
        match &reply {
            Ok(reply) => logging!(
                debug,
                Type::Service,
                "service version does not fit this client: code {} ({}), {:?}",
                reply.code,
                reply.message,
                reply.data
            ),
            Err(e) => logging!(debug, Type::Service, "service version reply could not be read: {e}"),
        }
    }
    probe
}

/// Служба запускает свою копию ядра, а не файл программы. Без копии запуск под
/// службой не пройдёт; на macOS копию ещё и сверяют по отпечатку: обновление
/// программы её не перекладывает, и под службой работало бы прежнее ядро.
/// Не удалось узнать — переустановку не требуем.
async fn service_has_the_bundled_core() -> bool {
    let Ok(path) = bundled_core_path().await else {
        return true;
    };
    let Some(name) = path.file_name().map(|name| name.to_string_lossy().into_owned()) else {
        return true;
    };
    #[cfg(target_os = "macos")]
    let Some(sha256) = core_file_sha256(&path).await.map(Some) else {
        return true;
    };
    #[cfg(not(target_os = "macos"))]
    let sha256: Option<String> = None;
    let key = format!("{name}:{}", sha256.as_deref().unwrap_or_default());
    if let Some(known) = CORE_COPY_CHECK.lock().as_ref()
        && known.0 == key
        && (known.1 || known.2.elapsed() < CORE_COPY_RECHECK_AFTER)
    {
        return known.1;
    }
    let requirements = [clod_service::CoreRequirement { name, sha256 }];
    let Ok(status) = clod_service::inspect_installation(&requirements).await else {
        return true;
    };
    let copy = status.cores.iter().find(|core| core.name == requirements[0].name);
    let has = copy.is_some_and(|core| core.availability == clod_service::CoreAvailability::Ready);
    if !has {
        logging!(
            info,
            Type::Service,
            "the service copy of {} is not usable: {:?}",
            requirements[0].name,
            copy.map(|core| &core.availability)
        );
    }
    *CORE_COPY_CHECK.lock() = Some((key, has, Instant::now()));
    has
}

/// Итог последней сверки копии ядра у службы: подтверждённую пару не спрашиваем
/// снова, отказ — не чаще раза в минуту (служба при каждой сверке читает копию).
static CORE_COPY_CHECK: Mutex<Option<(String, bool, Instant)>> = parking_lot::const_mutex(None);
const CORE_COPY_RECHECK_AFTER: Duration = Duration::from_secs(60);

/// После установки, переустановки или удаления службы копию сверяем заново.
fn forget_core_copy_check() {
    *CORE_COPY_CHECK.lock() = None;
}

/// Отпечаток пересчитывается только при смене файла (размер, время изменения).
#[cfg(any(target_os = "macos", test))]
async fn core_file_sha256(path: &Path) -> Option<String> {
    use sha2::{Digest as _, Sha256};
    type Known = (PathBuf, u64, std::time::SystemTime, String);
    static KNOWN: Mutex<Option<Known>> = parking_lot::const_mutex(None);

    let metadata = tokio::fs::metadata(path).await.ok()?;
    let modified = metadata.modified().ok()?;
    if let Some((known_path, len, time, sha256)) = KNOWN.lock().as_ref()
        && known_path == path
        && *len == metadata.len()
        && *time == modified
    {
        return Some(sha256.clone());
    }
    let bytes = tokio::fs::read(path).await.ok()?;
    let sha256 = format!("{:x}", Sha256::digest(&bytes));
    *KNOWN.lock() = Some((path.to_path_buf(), metadata.len(), modified, sha256.clone()));
    Some(sha256)
}

async fn wait_for_service_ipc(manager: &ServiceManager) -> Result<ServiceProbe> {
    let config = ServiceManager::config();

    let backoff = ConstantBuilder::default()
        .with_delay(config.retry_delay)
        .with_max_times(config.max_retries);

    let result = (|| async {
        if !is_service_ipc_path_exists() {
            bail!("IPC path not ready");
        }
        match probe_service().await {
            ServiceProbe::Silent(reason) => bail!(reason),
            answered => Ok(answered),
        }
    })
    .retry(backoff)
    .await;

    manager.set_status(match &result {
        Ok(ServiceProbe::Ready(_)) => ServiceStatus::Ready,
        Ok(_) => ServiceStatus::NeedsReinstall,
        Err(_) => ServiceStatus::Unavailable("Waiting for service to be available".into()),
    });

    result
}

pub fn is_service_ipc_path_exists() -> bool {
    match Path::metadata(clod_service::IPC_PATH.as_ref()) {
        Ok(_) => true,
        Err(e) => ipc_path_busy(&e),
    }
}

impl ServiceManager {
    pub const fn config() -> clod_service::IpcConfig {
        clod_service::IpcConfig {
            default_timeout: Duration::from_millis(1000),
            retry_delay: Duration::from_millis(500),
            max_retries: 20,
        }
    }

    pub async fn current(&self) -> ServiceStatus {
        loop {
            let notified = self.operation_done.notified();
            if !self.operation_running.load(Ordering::Acquire) {
                let status = self.status.lock().clone();
                if !self.operation_running.load(Ordering::Acquire) {
                    return status;
                }
            }
            let started = *self.operation_started.lock();
            let waited = started.map_or(Duration::ZERO, |start| start.elapsed());
            let left = timing::SERVICE_STATUS_WAIT.saturating_sub(waited);
            if tokio::time::timeout(left, notified).await.is_err() {
                if !left.is_zero() {
                    logging!(
                        warn,
                        Type::Service,
                        "a service operation is still running after {:?}; reporting the last known status",
                        timing::SERVICE_STATUS_WAIT
                    );
                }
                return self.status.lock().clone();
            }
        }
    }

    fn set_status(&self, status: ServiceStatus) {
        let changed = {
            let mut current = self.status.lock();
            let changed = *current != status;
            *current = status;
            changed
        };
        if changed {
            crate::feat::tun::forget_capability();
        }
    }

    async fn run_operation<T>(&self, operation: impl Future<Output = Result<T>>) -> Result<T> {
        let value = {
            if self.operation_running.swap(true, Ordering::AcqRel) {
                return Err(ServiceBusy.into());
            }
            *self.operation_started.lock() = Some(Instant::now());
            defer! {
                *self.operation_started.lock() = None;
                self.operation_running.store(false, Ordering::Release);
                self.operation_done.notify_waiters();
            }

            operation.await?
        };
        Ok(value)
    }

    pub async fn refresh(&self) -> Result<ServiceReady> {
        self.run_operation(async {
            match probe_service().await {
                ServiceProbe::Ready(ready) => {
                    self.set_status(ServiceStatus::Ready);
                    Ok(ready)
                }
                ServiceProbe::Outdated => {
                    self.set_status(ServiceStatus::NeedsReinstall);
                    if crate::feat::tun::desired().await && !REINSTALL_NOTICED.swap(true, Ordering::AcqRel) {
                        logging!(
                            warn,
                            Type::Service,
                            "service version mismatch; repair is up to the user"
                        );
                        Handle::notice_message("service::needs_repair", "");
                    }
                    bail!("service version mismatch");
                }
                ServiceProbe::Silent(e) => {
                    let reason = format!("service IPC is not answering: {e}");
                    self.set_status(ServiceStatus::Unavailable(reason.clone()));
                    bail!(reason);
                }
            }
        })
        .await
    }

    pub async fn handle_service_status(&self, status: ServiceStatus) -> Result<()> {
        self.run_operation(self.apply_service_status(status)).await
    }

    async fn install_service_once(&self) -> Result<()> {
        if crate::feat::tun::service_needs_repair().await {
            logging!(
                info,
                Type::Service,
                "Зарегистрирована служба чужой версии, ставим переустановкой — один запрос прав"
            );
            self.set_status(ServiceStatus::NeedsReinstall);
            run_service_command(reinstall_service, "reinstall service").await?;
            return wait_for_service_ipc(self).await.map(drop);
        }

        logging!(
            info,
            Type::Service,
            "Требуется установка службы, запуск процесса установки"
        );
        run_service_command(install_service, "install service").await?;

        if wait_for_service_ipc(self).await? == ServiceProbe::Outdated {
            logging!(
                warn,
                Type::Service,
                "Служба встала, но версия не совпала; ремонт — за пользователем"
            );
            if !REINSTALL_NOTICED.swap(true, Ordering::AcqRel) {
                Handle::notice_message("service::needs_repair", "");
            }
            bail!("service version mismatch after install");
        }

        Ok(())
    }

    async fn apply_service_status(&self, status: ServiceStatus) -> Result<()> {
        let before = self.status.lock().clone();
        self.set_status(status.clone());
        match status {
            ServiceStatus::Ready => logging!(info, Type::Service, "Служба готова, запуск напрямую"),
            ServiceStatus::NeedsReinstall | ServiceStatus::ReinstallRequired => {
                REINSTALL_NOTICED.store(false, Ordering::Release);
                logging!(
                    info,
                    Type::Service,
                    "Требуется переустановка службы, запуск процесса переустановки"
                );
                run_service_command(reinstall_service, "reinstall service").await?;
                wait_for_service_ipc(self).await?;
                UNINSTALLED_THIS_SESSION.store(false, Ordering::Release);
            }
            ServiceStatus::ForceReinstallRequired => {
                logging!(
                    info,
                    Type::Service,
                    "Требуется принудительная переустановка службы, запуск процесса"
                );
                run_service_command(force_reinstall_service, "force reinstall service").await?;
                wait_for_service_ipc(self).await?;
                UNINSTALLED_THIS_SESSION.store(false, Ordering::Release);
            }
            ServiceStatus::InstallRequired => {
                REINSTALL_NOTICED.store(false, Ordering::Release);
                self.install_service_once().await?;
                UNINSTALLED_THIS_SESSION.store(false, Ordering::Release);
            }
            ServiceStatus::UninstallRequired => {
                logging!(
                    info,
                    Type::Service,
                    "Требуется удаление службы, запуск процесса удаления"
                );
                if let Err(error) = run_service_command(uninstall_service, "uninstall service").await {
                    self.set_status(before);
                    return Err(error);
                }
                self.set_status(ServiceStatus::Unavailable("Service Uninstalled".into()));
                UNINSTALLED_THIS_SESSION.store(true, Ordering::Release);
            }
            ServiceStatus::Unavailable(reason) => {
                logging!(
                    info,
                    Type::Service,
                    "Служба недоступна: {}, будет использован режим Sidecar",
                    reason
                );
                bail!("{}", clash_verge_i18n::t!("service.unavailable", reason = reason));
            }
        }

        Ok(())
    }
}

async fn run_service_command(
    operation: impl FnOnce() -> Result<()> + Send + 'static,
    label: &'static str,
) -> Result<()> {
    if ELEVATION_IN_FLIGHT.swap(true, Ordering::AcqRel) {
        logging!(
            info,
            Type::Service,
            "{} skipped: an authorisation dialog is already open",
            label
        );
        return Err(ElevationPending.into());
    }
    let task = tokio::task::spawn_blocking(move || {
        defer! {
            ELEVATION_IN_FLIGHT.store(false, Ordering::Release);
        }
        operation()
    });

    defer! {
        forget_core_copy_check();
    }
    match tokio::time::timeout(timing::SERVICE_ELEVATION_WAIT, task).await {
        Ok(Ok(result)) => result.with_context(|| format!("{label} failed")),
        Ok(Err(join_error)) => Err(anyhow::Error::new(join_error).context(format!("{label} failed"))),
        Err(_) => {
            logging!(
                warn,
                Type::Service,
                "{} is still waiting for the authorisation dialog after {:?}; releasing the service manager",
                label,
                timing::SERVICE_ELEVATION_WAIT
            );
            Err(ElevationPending.into())
        }
    }
}

static REINSTALL_NOTICED: AtomicBool = AtomicBool::new(false);
static UNINSTALLED_THIS_SESSION: AtomicBool = AtomicBool::new(false);

pub fn was_uninstalled_this_session() -> bool {
    UNINSTALLED_THIS_SESSION.load(Ordering::Acquire)
}

pub static SERVICE_MANAGER: LazyLock<ServiceManager> = LazyLock::new(|| ServiceManager {
    status: Mutex::new(ServiceStatus::Unavailable("Need Checks".into())),
    operation_running: AtomicBool::new(false),
    operation_started: Mutex::new(None),
    operation_done: Notify::new(),
});

#[cfg(test)]
mod ipc_probe_tests {
    use super::{WINDOWS_PIPE_BUSY, ipc_path_busy};

    #[test]
    fn a_busy_pipe_means_the_service_is_alive() {
        let busy = std::io::Error::from_raw_os_error(WINDOWS_PIPE_BUSY);
        assert_eq!(ipc_path_busy(&busy), cfg!(windows));
    }

    #[test]
    fn a_missing_path_is_never_read_as_busy() {
        let missing = std::io::Error::from(std::io::ErrorKind::NotFound);
        assert!(!ipc_path_busy(&missing));

        let denied = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        assert!(!ipc_path_busy(&denied));
    }
}

#[cfg(test)]
mod probe_service_tests {
    use super::{
        ServiceProbe, ServiceReady, VersionReply, core_file_sha256, core_install_arguments_for, ere_literal,
        running_generation, session_is_gone, verdict,
    };
    use crate::utils::source_scan::fn_body;
    use clod_service::{
        MIN_REQUIRED_SERVICE_REVISION, PROTOCOL_EPOCH, PROTOCOL_REVISION, ProtocolInfo, ProtocolVersion,
    };
    use std::path::{Path, PathBuf};

    fn reply(code: u16, epoch: u16, revision: u16, min_client_revision: u16) -> VersionReply {
        VersionReply {
            code,
            message: String::new(),
            data: Some(ProtocolInfo {
                build_version: "0.0.0-example".into(),
                protocol: ProtocolVersion { epoch, revision },
                min_client_revision,
            }),
        }
    }

    #[test]
    fn a_core_path_is_matched_by_pkill_literally() {
        assert_eq!(
            ere_literal("/Applications/Clod Clash (1).app/Contents/MacOS/verge-mihomo"),
            r"/Applications/Clod Clash \(1\)\.app/Contents/MacOS/verge-mihomo"
        );
        assert_eq!(ere_literal(r"a+b[c]$^|?*{}\"), r"a\+b\[c\]\$\^\|\?\*\{\}\\");
    }

    #[tokio::test]
    async fn the_core_digest_follows_the_file() -> anyhow::Result<()> {
        let path = std::env::temp_dir().join(format!("clod-core-digest-{}", std::process::id()));
        std::fs::write(&path, b"first")?;
        let first = core_file_sha256(&path).await;
        std::fs::write(&path, b"second core")?;
        let second = core_file_sha256(&path).await;
        std::fs::remove_file(&path)?;
        assert_eq!(
            first.as_deref(),
            Some("a7937b64b8caa58f03721bb6bacf5c78cb235febe0e70b1b84cd99541461a08e")
        );
        assert_eq!(
            second.as_deref(),
            Some("8219c1b08f91e00f4a6bcc36f53315d12bf65be4af0e4f6bbee4fc94475018aa")
        );
        assert_eq!(core_file_sha256(&path).await, None);
        Ok(())
    }

    fn status(is_active: bool, active_generation: Option<u64>) -> clod_service::ServiceStatusSnapshot {
        clod_service::ServiceStatusSnapshot {
            is_active,
            active_generation,
            service_state: clod_service::ServiceLifecycleState::Running,
            core_pid: None,
            core_started_at: None,
            last_core_exit_reason: None,
            restart_count: 0,
            last_recovery_at: None,
            desired_core_should_be_running: is_active,
            desired_generation: 0,
            desired_updated_at: 0,
        }
    }

    #[test]
    fn only_a_running_session_is_stopped_after_an_unanswered_start() {
        assert_eq!(running_generation(&status(true, Some(7))), Some(7));
        assert_eq!(running_generation(&status(false, Some(7))), None);
        assert_eq!(running_generation(&status(true, None)), None);
    }

    #[test]
    fn an_unanswered_stop_counts_as_done_only_when_our_session_is_gone() {
        assert!(!session_is_gone(&status(true, Some(7)), 7));
        assert!(session_is_gone(&status(true, Some(8)), 7));
        assert!(session_is_gone(&status(false, Some(7)), 7));
        assert!(session_is_gone(&status(true, None), 7));
    }

    #[test]
    fn the_installer_gets_each_present_core_with_its_digest() -> anyhow::Result<()> {
        let dir = std::env::temp_dir().join(format!("clod-core-install-args-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        let present = dir.join("verge-mihomo");
        std::fs::write(&present, b"first")?;
        let missing = dir.join("verge-mihomo-alpha");
        let arguments = core_install_arguments_for([present.clone(), missing]);
        std::fs::remove_dir_all(&dir)?;
        assert_eq!(
            arguments,
            [
                "--install-service".to_owned(),
                "--install-core".to_owned(),
                present.to_string_lossy().into_owned(),
                "--sha256".to_owned(),
                "a7937b64b8caa58f03721bb6bacf5c78cb235febe0e70b1b84cd99541461a08e".to_owned(),
            ]
        );
        assert_eq!(core_install_arguments_for([]), ["--install-service".to_owned()]);
        Ok(())
    }

    #[test]
    fn one_version_reply_answers_fitness_and_staging() {
        assert_eq!(
            verdict(Some(&reply(0, PROTOCOL_EPOCH, MIN_REQUIRED_SERVICE_REVISION, 1))),
            ServiceProbe::Ready(ServiceReady { staging: true })
        );
        assert_eq!(
            verdict(Some(&reply(0, PROTOCOL_EPOCH, MIN_REQUIRED_SERVICE_REVISION - 1, 1))),
            ServiceProbe::Outdated
        );
    }

    #[test]
    fn a_service_that_does_not_fit_is_outdated() {
        assert_eq!(
            verdict(Some(&reply(0, PROTOCOL_EPOCH + 1, MIN_REQUIRED_SERVICE_REVISION, 1))),
            ServiceProbe::Outdated
        );
        assert_eq!(
            verdict(Some(&reply(
                0,
                PROTOCOL_EPOCH,
                MIN_REQUIRED_SERVICE_REVISION,
                PROTOCOL_REVISION + 1
            ))),
            ServiceProbe::Outdated,
            "служба требует клиента новее нашего"
        );
        assert_eq!(
            verdict(Some(&reply(1, PROTOCOL_EPOCH, MIN_REQUIRED_SERVICE_REVISION, 1))),
            ServiceProbe::Outdated
        );
        let empty = VersionReply {
            code: 0,
            message: String::new(),
            data: None,
        };
        assert_eq!(verdict(Some(&empty)), ServiceProbe::Outdated);
        assert_eq!(verdict(None), ServiceProbe::Outdated);
    }

    #[test]
    fn an_old_service_reply_is_not_read_and_asks_for_repair() {
        let old = serde_json::from_str::<VersionReply>(r#"{"code":0,"message":"ok","data":"2.0.1"}"#);
        assert!(old.is_err(), "ответ старой службы не похож на ProtocolInfo");
        assert_eq!(verdict(old.as_ref().ok()), ServiceProbe::Outdated);
    }

    use crate::utils::source_scan::without_test_modules as without_tests;

    fn rust_sources(dir: &Path, found: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                rust_sources(&path, found);
            } else if path.extension().and_then(std::ffi::OsStr::to_str) == Some("rs") {
                found.push(path);
            }
        }
    }

    #[test]
    fn nobody_asks_the_service_in_pieces() {
        let mut files = Vec::new();
        rust_sources(Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src")), &mut files);
        assert!(!files.is_empty(), "исходники не найдены");
        for path in &files {
            let source = std::fs::read_to_string(path).unwrap_or_default();
            let code = without_tests(&source);
            for piece in [
                "is_reinstall_service_needed",
                concat!("service_ipc", "::get_version"),
                "SERVICE_MANAGER.init",
                "probe_runtime_staging_support",
            ] {
                assert!(!code.contains(piece), "{}: {piece}", path.display());
            }
        }
        let service = without_tests(include_str!("service.rs"));
        assert!(!service.contains("pub async fn init(&self)"));
    }

    fn body_of(source: &'static str, signature: &str) -> &'static str {
        let body = fn_body(without_tests(source), signature).unwrap_or_default();
        assert!(!body.is_empty(), "тело {signature} не найдено — тест ослеп");
        body
    }

    #[test]
    fn each_decision_point_asks_once() {
        let service = include_str!("service.rs");
        let tun = include_str!("../feat/tun.rs");
        for body in [
            body_of(service, "pub async fn refresh"),
            body_of(tun, "async fn wait_until_capable"),
            body_of(tun, "async fn capability_and_repair_now"),
        ] {
            assert_eq!(body.matches("probe_service()").count(), 1, "{body}");
            assert!(!body.contains("is_service_available"), "{body}");
        }
    }

    /// Меню трея о службе не знает: опрос службы его не перерисовывает. Начнёт
    /// читать — понадобится своя перерисовка по смене статуса.
    #[test]
    fn asking_the_service_does_not_redraw_the_tray_menu() {
        let run = body_of(include_str!("service.rs"), "async fn run_operation");
        assert!(!run.contains("Tray") && !run.contains("update_menu"), "{run}");
        for signature in ["async fn update_menu_internal(", "async fn create_tray_menu_model("] {
            let body = body_of(include_str!("tray/mod.rs"), signature);
            for read in ["SERVICE_MANAGER", "service::", "capability"] {
                assert!(!body.contains(read), "{signature}: {read}");
            }
        }
    }

    #[test]
    fn the_core_starts_with_the_staging_answer_it_already_has() {
        let service = include_str!("service.rs");
        let start = body_of(service, "async fn start_with_existing_service");
        assert!(!start.contains("get_version") && !start.contains("probe_"), "{start}");
        assert!(start.contains("supports_runtime_staging: ready.staging"), "{start}");
        let run = body_of(service, "pub(super) async fn run_core_by_service");
        assert!(run.contains("let ready = SERVICE_MANAGER.refresh().await?;"), "{run}");
        assert!(run.contains("start_with_existing_service(config, ready)"), "{run}");
    }

    #[test]
    fn the_wait_for_the_service_is_bounded_by_its_deadline() {
        let body = body_of(include_str!("../feat/tun.rs"), "async fn wait_until_capable");
        assert!(
            body.contains("tokio::time::timeout(left(), probe_service())"),
            "опрос подвисшей службы не переживает срок ожидания: {body}"
        );
        assert!(
            body.contains("tokio::time::timeout(left(), service_registration())"),
            "запрос регистрации у занятого диспетчера служб не переживает срок ожидания: {body}"
        );
    }

    #[test]
    fn an_outdated_service_is_not_waited_for_at_startup() {
        let body = body_of(
            include_str!("manager/lifecycle.rs"),
            "async fn wait_for_service_if_needed",
        );
        let arm = body.find("ServiceStatus::NeedsReinstall =>").unwrap_or(usize::MAX);
        assert!(arm != usize::MAX, "ответ «устарела» не прекращает ожидание: {body}");
        let rest = &body[arm.min(body.len())..];
        let ok = rest.find("Ok(())").unwrap_or(usize::MAX);
        let next_arm = rest.find("_ =>").unwrap_or(usize::MAX);
        assert!(ok < next_arm, "ветка «устарела» заканчивает ожидание: {rest}");
    }
}

#[cfg(test)]
mod failure_tests {
    use super::describe_failure;

    #[test]
    fn a_silent_installer_failure_is_explained_by_its_exit_code() {
        assert_eq!(describe_failure(1223, b"", b""), "the elevation prompt was dismissed");
        assert_eq!(
            describe_failure(740, b"", b""),
            "the installer needs administrator rights"
        );
        assert_eq!(describe_failure(1060, b"", b""), "the service is not registered");

        let unknown = describe_failure(42, b"", b"");
        assert!(unknown.contains("42"), "{unknown}");
        assert!(unknown.contains("elevated"), "{unknown}");

        assert_eq!(describe_failure(1223, b"", b"real stderr"), "real stderr");
        assert_eq!(describe_failure(1223, b"real stdout", b"   "), "real stdout");
    }

    /// Отказ удаления службы возвращает её прежний статус: иначе ближайший
    /// перезапуск счёл бы живую службу удалённой и поднял ядро своим процессом.
    #[test]
    fn a_refused_uninstall_gives_the_status_back() {
        let source = crate::utils::source_scan::without_test_modules(include_str!("service.rs"));
        let apply = crate::utils::source_scan::fn_body(source, "async fn apply_service_status").unwrap_or_default();
        let arm = apply
            .split("ServiceStatus::UninstallRequired =>")
            .nth(1)
            .unwrap_or_default();
        let given_back = arm.find("self.set_status(before)").unwrap_or(usize::MAX);
        assert!(
            given_back < arm.find("Service Uninstalled").unwrap_or_default(),
            "{arm}"
        );
        assert!(
            apply.find("let before = ").unwrap_or(usize::MAX)
                < apply.find("self.set_status(status").unwrap_or_default()
        );
    }

    #[test]
    fn a_declined_uninstall_speaks_the_language_of_the_window() {
        let declined = super::UninstallDeclined.to_string();
        assert!(
            !declined.trim().is_empty() && !declined.contains("service."),
            "{declined}"
        );
    }
}

#[cfg(test)]
mod stopped_service_tests {
    use super::stopped_for_good_by;

    fn sc_query(state: &str, exit_code: &str) -> String {
        format!(
            "\r\nSERVICE_NAME: clod_clash_service\r\n        TYPE               : 10  WIN32_OWN_PROCESS\r\n        STATE              : {state}\r\n                                (STOPPABLE, NOT_PAUSABLE, ACCEPTS_SHUTDOWN)\r\n        WIN32_EXIT_CODE    : {exit_code}\r\n        SERVICE_EXIT_CODE  : 0  (0x0)\r\n        CHECKPOINT         : 0x0\r\n        WAIT_HINT          : 0x0\r\n"
        )
    }

    #[test]
    fn only_a_service_that_stopped_after_running_is_stopped_for_good() {
        let cases = [
            (sc_query("1  STOPPED", "0  (0x0)"), true),
            (sc_query("1  STOPPED", "1067  (0x42b)"), true),
            (sc_query("1  STOPPED", "1077  (0x435)"), false),
            (sc_query("4  RUNNING", "0  (0x0)"), false),
            (sc_query("2  START_PENDING", "0  (0x0)"), false),
            (sc_query("1  STOPPED", ""), false),
            (sc_query("1  STOPPED", "unreadable"), false),
            (String::new(), false),
        ];
        for (output, expected) in cases {
            let auto_start = || Some(sc_qc("2   AUTO_START"));
            assert_eq!(stopped_for_good_by(&output, auto_start), expected, "{output}");
        }
    }

    fn sc_qc(start_type: &str) -> String {
        format!(
            "[SC] QueryServiceConfig SUCCESS\r\n\r\nSERVICE_NAME: clod_clash_service\r\n        TYPE               : 10  WIN32_OWN_PROCESS\r\n        START_TYPE         : {start_type}\r\n        ERROR_CONTROL      : 1   NORMAL\r\n        BINARY_PATH_NAME   : \"C:\\Program Files\\Clod Clash\\clod-clash-service.exe\"\r\n"
        )
    }

    #[test]
    fn a_service_not_yet_started_is_stopped_for_good_only_when_nothing_will_start_it() {
        let never_started = sc_query("1  STOPPED", "1077  (0x435)");
        let cases = [
            (Some(sc_qc("2   AUTO_START")), false),
            (Some(sc_qc("2   AUTO_START  (DELAYED)")), false),
            (Some(sc_qc("3   DEMAND_START")), true),
            (Some(sc_qc("4   DISABLED")), true),
            (Some(sc_qc("")), false),
            (None, false),
        ];
        for (qc, expected) in cases {
            assert_eq!(stopped_for_good_by(&never_started, || qc.clone()), expected, "{qc:?}");
        }
    }

    #[test]
    fn the_start_type_is_asked_only_for_a_service_not_yet_started() {
        for output in [
            sc_query("1  STOPPED", "1067  (0x42b)"),
            sc_query("4  RUNNING", "0  (0x0)"),
            sc_query("1  STOPPED", ""),
        ] {
            let mut asked = false;
            let _ = stopped_for_good_by(&output, || {
                asked = true;
                None
            });
            assert!(!asked, "{output}");
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod selinux_tests {
    use super::{
        LINUX_SERVICE_BIN_DIR, LINUX_SERVICE_BINARY, LINUX_SERVICE_CORE_DIR, pkexec_itself_failed,
        selinux_install_prefix_for, selinux_recovery_tail_for,
    };

    #[test]
    fn without_selinux_the_script_gets_nothing() {
        assert_eq!(selinux_recovery_tail_for(false), "");
        assert_eq!(selinux_install_prefix_for(false), "");
    }

    #[test]
    fn the_label_is_set_before_the_installer_runs() {
        let prefix = selinux_install_prefix_for(true);

        assert!(
            prefix.contains("chcon -R -t bin_t"),
            "каталог размечается заранее, вместе с уже лежащим файлом: {prefix}"
        );
        assert!(
            prefix.contains(LINUX_SERVICE_BIN_DIR),
            "правится каталог службы, а не что-то ещё: {prefix}"
        );
        assert!(
            prefix.contains(LINUX_SERVICE_CORE_DIR),
            "копии ядер служба тоже запускает — их каталог размечается вместе с ней: {prefix}"
        );
        assert!(
            prefix.contains("systemctl reset-failed"),
            "лимит частоты запусков снимается до установки: {prefix}"
        );
        assert!(
            !prefix.contains("exit"),
            "голова не имеет права оборвать установку: {prefix}"
        );
        assert!(
            prefix.trim_end().ends_with(';'),
            "за головой сразу идёт установщик: {prefix}"
        );
    }

    #[test]
    fn nothing_in_the_prefix_may_fail_the_installation() {
        let prefix = selinux_install_prefix_for(true);

        for command in prefix.split(';').map(str::trim).filter(|part| !part.is_empty()) {
            assert!(
                command.ends_with("|| true") || command.starts_with("if ") || command == "fi",
                "команда головы обязана прощать себе неудачу: {command}"
            );
        }
    }

    #[test]
    fn the_recovery_runs_only_after_a_failed_installer() {
        let tail = selinux_recovery_tail_for(true);

        assert!(tail.contains("rc=$?"), "код установщика запоминается: {tail}");
        assert!(
            tail.contains("[ \"$rc\" -ne 0 ]"),
            "починка не трогает удачную установку: {tail}"
        );
        assert!(tail.contains("chcon -t bin_t"), "метка меняется на исполняемую: {tail}");
        assert!(
            tail.contains(LINUX_SERVICE_BINARY),
            "правится именно бинарь службы: {tail}"
        );
        assert!(
            tail.contains("systemctl is-active --quiet clod-clash-service.service"),
            "успех подтверждается фактом, а не молчанием chcon: {tail}"
        );
        assert!(
            tail.trim_end().ends_with("exit $rc"),
            "наружу уходит код установщика, а не последней команды: {tail}"
        );
    }

    #[test]
    fn only_pkexec_own_failures_are_reported_as_such() {
        assert!(pkexec_itself_failed(Some(126)));
        assert!(pkexec_itself_failed(Some(127)));
        assert!(!pkexec_itself_failed(None));
        assert!(!pkexec_itself_failed(Some(1)));
        assert!(!pkexec_itself_failed(Some(2)));
        assert!(!pkexec_itself_failed(Some(0)));
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use std::fs;

    fn test_dir(name: &str) -> std::io::Result<PathBuf> {
        let path = std::env::temp_dir().join(format!("clod-clash-service-path-test-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path)?;
        Ok(path)
    }

    #[test]
    fn detects_app_translocation_paths() {
        let path = Path::new(
            "/private/var/folders/example/T/AppTranslocation/123/d/Clash Verge.app/Contents/MacOS/Clash Verge",
        );

        assert!(is_macos_app_translocated(path));
    }

    #[test]
    fn extracts_app_bundle_name_from_executable_path() {
        let path = Path::new("/Applications/Clash Verge.app/Contents/MacOS/Clash Verge");

        assert_eq!(
            macos_app_bundle_name(path).as_deref(),
            Some(std::ffi::OsStr::new("Clash Verge.app"))
        );
    }

    #[test]
    fn resolves_existing_core_path_from_install_roots() -> std::io::Result<()> {
        let root = test_dir("resolve-existing-core-path")?;
        let core_dir = root.join("Clash Verge.app").join("Contents").join("MacOS");
        let core_path = core_dir.join("verge-mihomo");

        fs::create_dir_all(&core_dir)?;
        fs::write(&core_path, b"")?;

        let resolved = macos_core_path_in_install_roots(
            std::ffi::OsStr::new("Clash Verge.app"),
            "verge-mihomo",
            [root.as_path()],
        );

        assert_eq!(resolved, Some(core_path));

        fs::remove_dir_all(root)?;
        Ok(())
    }
}

#[cfg(test)]
mod snapshot_tests {
    use super::text_of_snapshot;

    #[test]
    fn the_core_log_snapshot_comes_as_hex_and_plain_text_stays() {
        let line = "[2026-10-09 17:29:15.415] level=info msg=\"Start\"\n";
        assert_eq!(text_of_snapshot(hex::encode(line)), line);
        assert_eq!(text_of_snapshot(line.to_owned()), line);
        assert_eq!(text_of_snapshot(String::new()), "");
    }
}
