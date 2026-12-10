use crate::utils::dirs;
use anyhow::{Context as _, Result, anyhow, ensure};
use clash_verge_logging::{Type, logging};
use std::ffi::OsString;
use std::fs;
use std::io::ErrorKind;
use std::os::windows::ffi::OsStrExt as _;
use std::os::windows::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use windows_sys::Win32::Globalization::{GetACP, GetOEMCP, MultiByteToWideChar};
use winreg::{
    RegKey,
    enums::{HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE},
};

const CREATE_NO_WINDOW: u32 = 0x08000000;
const TASK_NAME_USER: &str = "Clod Clash";
const TASK_NAME_ADMIN: &str = "Clod Clash (Admin)";
/// Прежние имена задач — те же, что у Clash Verge Rev: убираем только задачу,
/// которая запускает именно наш exe.
const LEGACY_ADMIN_TASK_NAME: &str = "Clash Verge (Admin)";
const LEGACY_TASK_NAMES: [&str; 2] = ["Clash Verge", LEGACY_ADMIN_TASK_NAME];
const TASK_XML_DIR: &str = "tasks";
const TASK_XML_USER: &str = "clash-verge-task-user.xml";
const TASK_XML_ADMIN: &str = "clash-verge-task-admin.xml";
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = crate::constants::branding::APP_NAME;
/// Здесь Диспетчер задач помечает запись `Run` отключённой; нет значения — включена.
const STARTUP_APPROVED_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";

#[derive(Clone, Copy)]
enum TaskMode {
    User,
    Admin,
}

impl TaskMode {
    const fn name(self) -> &'static str {
        match self {
            Self::User => TASK_NAME_USER,
            Self::Admin => TASK_NAME_ADMIN,
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Admin => "admin",
        }
    }

    const fn xml_run_level(self) -> &'static str {
        match self {
            Self::User => "LeastPrivilege",
            Self::Admin => "HighestAvailable",
        }
    }

    const fn xml_file_name(self) -> &'static str {
        match self {
            Self::User => TASK_XML_USER,
            Self::Admin => TASK_XML_ADMIN,
        }
    }
}

fn get_exe_path() -> Result<PathBuf> {
    let exe_path = std::env::current_exe().map_err(|e| anyhow!("failed to get exe path: {}", e))?;
    Ok(exe_path)
}

fn get_task_user_id() -> Result<String> {
    let username = std::env::var_os("USERNAME")
        .or_else(|| std::env::var_os("USER"))
        .ok_or_else(|| anyhow!("failed to get current user name"))?;
    let username = username.to_string_lossy();
    let username = username.trim();
    if username.is_empty() {
        return Err(anyhow!("current user name is empty"));
    }

    let domain = std::env::var_os("USERDOMAIN")
        .or_else(|| std::env::var_os("COMPUTERNAME"))
        .map(|value| value.to_string_lossy().to_string());

    if let Some(domain) = domain {
        let domain = domain.trim();
        if !domain.is_empty() {
            return Ok(format!("{domain}\\{username}"));
        }
    }

    Ok(username.to_string())
}

/// Команда задачи из её XML (`schtasks /Query /XML`).
fn task_command(xml: &str) -> Option<String> {
    let (_, rest) = xml.split_once("<Command>")?;
    let (command, _) = rest.split_once("</Command>")?;
    let command = command
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&");
    Some(command.trim().trim_matches('"').to_owned())
}

fn launches(command: &str, exe: &Path) -> bool {
    command.to_lowercase() == exe.to_string_lossy().to_lowercase()
}

/// Задачи под прежними именами, которые запускают наш exe, — снять: теперь
/// автозапуск под своими именами, а чужую задачу с тем же именем не трогаем.
///
/// Задачу администратора снять может только процесс с правами, а обновление
/// перезапускает приложение без них. Ответ — осталась ли наша прежняя задача
/// администратора: для автозапуска без прав она та же задача администратора,
/// что и под новым именем.
fn drop_our_legacy_tasks() -> bool {
    let Ok(exe) = get_exe_path() else {
        return false;
    };
    let mut admin_task_left = false;
    for name in LEGACY_TASK_NAMES {
        let Ok(output) = schtasks_output({
            let mut cmd = Command::new("schtasks");
            cmd.args(["/Query", "/TN", name, "/XML"]);
            cmd
        }) else {
            continue;
        };
        if !output.status.success()
            || !task_command(&decode_console_output(&output.stdout).replace('\0', ""))
                .is_some_and(|command| launches(&command, &exe))
        {
            continue;
        }
        match schtasks_output({
            let mut cmd = Command::new("schtasks");
            cmd.args(["/Delete", "/TN", name, "/F"]);
            cmd
        }) {
            Ok(deleted) if deleted.status.success() => {
                logging!(info, Type::Setup, "Removed the legacy auto-launch task {name}");
            }
            Ok(deleted) => {
                admin_task_left |= name == LEGACY_ADMIN_TASK_NAME;
                logging!(
                    warn,
                    Type::Setup,
                    "The legacy auto-launch task {name} was not removed: {}",
                    output_message(&deleted)
                );
            }
            Err(err) => {
                admin_task_left |= name == LEGACY_ADMIN_TASK_NAME;
                logging!(
                    warn,
                    Type::Setup,
                    "The legacy auto-launch task {name} was not removed: {err}"
                );
            }
        }
    }
    admin_task_left
}

fn task_xml_path(mode: TaskMode) -> Result<PathBuf> {
    let dir = dirs::app_home_dir()?.join(TASK_XML_DIR);
    fs::create_dir_all(&dir).map_err(|e| anyhow!("failed to create task xml dir: {}", e))?;
    Ok(dir.join(mode.xml_file_name()))
}

fn xml_escape(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&apos;"),
            _ => escaped.push(ch),
        }
    }
    escaped
}

fn build_task_xml(mode: TaskMode) -> Result<String> {
    let exe_path = get_exe_path()?.to_string_lossy().to_string();
    let exe_path = xml_escape(&exe_path);
    let user_id = xml_escape(&get_task_user_id()?);
    Ok(format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <Triggers>
    <LogonTrigger>
      <Enabled>true</Enabled>
      <UserId>{}</UserId>
    </LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <UserId>{}</UserId>
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>{}</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>Parallel</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>false</AllowHardTerminate>
    <StartWhenAvailable>false</StartWhenAvailable>
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>
    <IdleSettings>
      <StopOnIdleEnd>false</StopOnIdleEnd>
      <RestartOnIdle>false</RestartOnIdle>
    </IdleSettings>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <Hidden>false</Hidden>
    <RunOnlyIfIdle>false</RunOnlyIfIdle>
    <WakeToRun>false</WakeToRun>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>3</Priority>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{}</Command>
    </Exec>
  </Actions>
</Task>
"#,
        user_id,
        user_id,
        mode.xml_run_level(),
        exe_path
    ))
}

fn encode_utf16le_with_bom(content: &str) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(2 + content.len() * 2);
    bytes.extend_from_slice(&[0xFF, 0xFE]);
    for unit in content.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes
}

fn write_task_xml(mode: TaskMode) -> Result<PathBuf> {
    let task_xml = build_task_xml(mode)?;
    let task_xml_path = task_xml_path(mode)?;
    let encoded = encode_utf16le_with_bom(&task_xml);
    fs::write(&task_xml_path, encoded).map_err(|e| anyhow!("failed to write task xml: {}", e))?;
    Ok(task_xml_path)
}

fn decode_with_code_page(bytes: &[u8], code_page: u32) -> Option<String> {
    if bytes.is_empty() {
        return Some(String::new());
    }

    let len = i32::try_from(bytes.len()).ok()?;
    let required = unsafe { MultiByteToWideChar(code_page, 0, bytes.as_ptr(), len, std::ptr::null_mut(), 0) };

    if required <= 0 {
        return None;
    }

    let mut wide = vec![0u16; required as usize];
    let written = unsafe { MultiByteToWideChar(code_page, 0, bytes.as_ptr(), len, wide.as_mut_ptr(), required) };

    if written <= 0 {
        return None;
    }

    wide.truncate(written as usize);
    Some(String::from_utf16_lossy(&wide))
}

fn decode_console_output(bytes: &[u8]) -> String {
    if let Ok(text) = std::str::from_utf8(bytes) {
        return text.to_string();
    }

    let oem = unsafe { GetOEMCP() };
    if let Some(text) = decode_with_code_page(bytes, oem) {
        return text;
    }

    let acp = unsafe { GetACP() };
    if let Some(text) = decode_with_code_page(bytes, acp) {
        return text;
    }

    String::from_utf8_lossy(bytes).to_string()
}

fn output_message(output: &Output) -> String {
    let stdout = decode_console_output(&output.stdout);
    let stderr = decode_console_output(&output.stderr);
    let stdout = stdout.trim();
    let stderr = stderr.trim();

    match (stdout.is_empty(), stderr.is_empty()) {
        (true, true) => "unknown error".to_string(),
        (false, true) => stdout.to_string(),
        (true, false) => stderr.to_string(),
        (false, false) => format!("{stdout} | {stderr}"),
    }
}

fn schtasks_output(mut cmd: Command) -> Result<Output> {
    cmd.creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| anyhow!("failed to execute schtasks: {}", e))
}

fn is_task_enabled(mode: TaskMode) -> Result<bool> {
    let output = schtasks_output({
        let mut cmd = Command::new("schtasks");
        cmd.args(["/Query", "/TN", mode.name()]);
        cmd
    })?;

    Ok(output.status.success())
}

fn create_task(mode: TaskMode) -> Result<()> {
    let task_xml_path = write_task_xml(mode)?;
    let output = schtasks_output({
        let mut cmd = Command::new("schtasks");
        cmd.args(["/Create", "/TN", mode.name(), "/XML"]);
        cmd.arg(&task_xml_path);
        cmd.arg("/F");
        cmd
    })?;

    if !output.status.success() {
        return Err(anyhow!(
            "failed to create {} task: {}",
            mode.label(),
            output_message(&output)
        ));
    }
    let _ = fs::remove_file(&task_xml_path);

    logging!(info, Type::Setup, "Created {} auto-launch task", mode.label());
    Ok(())
}

fn remove_task(mode: TaskMode) -> Result<()> {
    let output = schtasks_output({
        let mut cmd = Command::new("schtasks");
        cmd.args(["/Delete", "/TN", mode.name(), "/F"]);
        cmd
    })?;

    if output.status.success() {
        logging!(info, Type::Setup, "Removed {} auto-launch task", mode.label());
        return Ok(());
    }

    if !is_task_enabled(mode)? {
        logging!(
            info,
            Type::Setup,
            "{} auto-launch task not found, skipping removal",
            mode.label()
        );
        return Ok(());
    }

    Err(anyhow!(
        "failed to remove {} task: {}",
        mode.label(),
        output_message(&output)
    ))
}

fn write_startup_entry(switched_on_by_hand: bool) -> Result<()> {
    let mut command = OsString::from("\"");
    command.push(dunce::simplified(&get_exe_path()?));
    command.push("\"");
    ensure!(
        command.encode_wide().count() <= 260,
        "the startup command exceeds the Windows Run entry limit"
    );

    // Отключение в Диспетчере задач — тоже выбор человека: сверка на старте его
    // не перебивает, а включение в приложении снимает.
    if switched_on_by_hand {
        forget_the_startup_switch_off()?;
    }
    let (key, _) = RegKey::predef(HKEY_CURRENT_USER)
        .create_subkey_with_flags(RUN_KEY, KEY_SET_VALUE)
        .context("failed to open the current user's Run key for writing")?;
    key.set_value(RUN_VALUE, &command)
        .context("failed to write the per-user startup entry")
}

fn forget_the_startup_switch_off() -> Result<()> {
    let user = RegKey::predef(HKEY_CURRENT_USER);
    match user
        .open_subkey_with_flags(STARTUP_APPROVED_KEY, KEY_QUERY_VALUE)
        .and_then(|key| key.get_raw_value(RUN_VALUE))
    {
        Ok(_) => {}
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error).context("failed to read the startup approval mark"),
    }
    let key = user
        .open_subkey_with_flags(STARTUP_APPROVED_KEY, KEY_SET_VALUE)
        .context("failed to open the startup approval key")?;
    match key.delete_value(RUN_VALUE) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error).context("failed to clear the startup approval mark"),
    }
}

fn remove_startup_entry() -> Result<()> {
    let user = RegKey::predef(HKEY_CURRENT_USER);
    match user
        .open_subkey_with_flags(RUN_KEY, KEY_QUERY_VALUE)
        .and_then(|key| key.get_raw_value(RUN_VALUE))
    {
        Ok(_) => {}
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error).context("failed to read the current user's Run key"),
    }
    let key = user
        .open_subkey_with_flags(RUN_KEY, KEY_SET_VALUE)
        .context("failed to open the current user's Run key for cleanup")?;
    match key.delete_value(RUN_VALUE) {
        Ok(()) => logging!(info, Type::Setup, "Removed the per-user startup entry"),
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error).context("failed to remove the per-user startup entry"),
    }
    if let Err(error) = forget_the_startup_switch_off() {
        logging!(warn, Type::Setup, "{error:#}");
    }
    Ok(())
}

/// Задачу пользователя создать не дали, и её нет — автозапуск через `Run`.
/// Задача с этим именем видна планировщику — отказ как был.
fn create_user_task_or_startup_entry(switched_on_by_hand: bool) -> Result<()> {
    let denied = match create_task(TaskMode::User) {
        Ok(()) => {
            if let Err(err) = remove_startup_entry() {
                let _ = remove_task(TaskMode::User);
                return Err(err);
            }
            return Ok(());
        }
        Err(err) => err,
    };
    if is_task_enabled(TaskMode::User).unwrap_or(true) {
        return Err(denied);
    }

    write_startup_entry(switched_on_by_hand).with_context(|| format!("{denied:#}"))?;
    logging!(info, Type::Setup, "Using the per-user startup entry: {denied:#}");
    Ok(())
}

pub async fn set_auto_launch(is_enable: bool, is_admin: bool, switched_on_by_hand: bool) -> Result<()> {
    // `schtasks` ждёт планировщик, а при входе в систему тот занят запуском
    // задач — вызовы тянутся секундами. Они идут в отдельном потоке и не
    // занимают рабочие, которые отвечают окну.
    tokio::task::spawn_blocking(move || {
        let legacy_admin_task_left = drop_our_legacy_tasks();
        apply_auto_launch(is_enable, is_admin, legacy_admin_task_left, switched_on_by_hand)
    })
    .await?
}

fn apply_auto_launch(
    is_enable: bool,
    is_admin: bool,
    legacy_admin_task_left: bool,
    switched_on_by_hand: bool,
) -> Result<()> {
    let target = if is_admin { TaskMode::Admin } else { TaskMode::User };
    let other = if is_admin { TaskMode::User } else { TaskMode::Admin };

    if is_enable {
        if is_admin {
            create_task(target)?;
            if let Err(err) = remove_task(other).and_then(|()| remove_startup_entry()) {
                let _ = remove_task(target);
                return Err(err);
            }
        } else {
            if legacy_admin_task_left || is_task_enabled(other)? {
                return Err(anyhow!(
                    "clod-autostart-admin-task: an administrator auto-launch task exists; run the app as administrator to remove it"
                ));
            }
            create_user_task_or_startup_entry(switched_on_by_hand)?;
        }
        return Ok(());
    }

    if is_admin {
        let mut errors = Vec::new();
        if let Err(err) = remove_task(TaskMode::User) {
            errors.push(err);
        }
        if let Err(err) = remove_task(TaskMode::Admin) {
            errors.push(err);
        }
        if let Err(err) = remove_startup_entry() {
            errors.push(err);
        }

        if let Some(err) = errors.into_iter().next() {
            return Err(err);
        }

        return Ok(());
    }

    let removed = remove_task(TaskMode::User);
    remove_startup_entry()?;
    removed?;
    if legacy_admin_task_left || is_task_enabled(TaskMode::Admin)? {
        return Err(anyhow!(
            "clod-autostart-admin-task: an administrator auto-launch task exists; run the app as administrator to remove it"
        ));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{launches, task_command};
    use std::path::Path;

    #[test]
    fn a_legacy_task_counts_as_ours_only_when_it_launches_our_exe() {
        let xml = "<Task><Actions><Exec><Command>C:\\Program Files\\Clod Clash\\clod-clash.exe</Command></Exec></Actions></Task>";
        let command = task_command(xml).unwrap_or_default();
        assert!(launches(
            &command,
            Path::new("c:\\program files\\clod clash\\Clod-Clash.exe")
        ));
        assert!(!launches(
            &command,
            Path::new("C:\\Program Files\\Clash Verge\\clash-verge.exe")
        ));
        assert_eq!(
            task_command("<Command>&quot;C:\\A &amp; B\\app.exe&quot;</Command>").as_deref(),
            Some("C:\\A & B\\app.exe")
        );
        assert_eq!(task_command("<Task></Task>"), None);
    }
}
