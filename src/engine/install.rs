//! Installing Driver Buddy itself: a per-user install (no admin rights) into
//! %LOCALAPPDATA%\Programs\Driver Buddy, a Start menu entry (and optionally a desktop shortcut),
//! and an entry in Windows' "Installed apps" list so it can be removed like any other app.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use winreg::RegKey;
use winreg::enums::HKEY_CURRENT_USER;

use super::system;

const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\DriverBuddy";
pub const REPO_URL: &str = "https://github.com/Appixo/driver-buddy";

pub fn installed_exe() -> PathBuf {
    system::install_dir().join("DriverBuddy.exe")
}

/// True when this copy runs from the install folder.
pub fn is_installed_copy() -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let here = exe.parent().and_then(|p| p.canonicalize().ok());
    let target = system::install_dir().canonicalize().ok();
    here.is_some() && here == target
}

/// The version of the installed copy, as recorded in Installed apps. None when it isn't installed.
pub fn installed_version() -> Option<String> {
    if !installed_exe().exists() {
        return None;
    }
    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(UNINSTALL_KEY)
        .ok()?
        .get_value("DisplayVersion")
        .ok()
}

/// This exe's path when it runs from the user's Downloads folder (a fresh download), else None.
pub fn downloaded_copy() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    let downloads = system::downloads_dir()?.canonicalize().ok()?;
    exe.starts_with(&downloads).then_some(exe)
}

/// Copies this exe into the install folder and adds the Start menu entry, the Installed apps entry
/// and, if asked, a desktop shortcut. Returns the installed exe's path.
pub fn install_self(desktop_shortcut: bool) -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let dest = installed_exe();
    fs::create_dir_all(system::install_dir()).map_err(|e| e.to_string())?;
    fs::copy(&exe, &dest)
        .map_err(|e| format!("Couldn't copy Driver Buddy to {}: {e}", dest.display()))?;
    register(&dest)?;
    if desktop_shortcut {
        system::create_desktop_shortcut(&dest)?;
    }
    Ok(dest)
}

/// Writes the Start menu shortcut and the Installed apps entry for `exe`.
fn register(exe: &Path) -> Result<(), String> {
    system::create_start_menu_shortcut(exe)?;
    let (key, _) = RegKey::predef(HKEY_CURRENT_USER)
        .create_subkey(UNINSTALL_KEY)
        .map_err(|e| e.to_string())?;
    let dir = exe.parent().unwrap_or(exe).display().to_string();
    let size_kb = fs::metadata(exe)
        .map(|m| (m.len() / 1024) as u32)
        .unwrap_or(0);
    let set = |name: &str, value: &str| {
        key.set_value(name, &value.to_string())
            .map_err(|e| e.to_string())
    };
    set("DisplayName", "Driver Buddy")?;
    set("DisplayVersion", env!("CARGO_PKG_VERSION"))?;
    set("Publisher", "Appixo")?;
    set("DisplayIcon", &format!("{},0", exe.display()))?;
    set("InstallLocation", &dir)?;
    set(
        "UninstallString",
        &format!("\"{}\" --uninstall", exe.display()),
    )?;
    set("URLInfoAbout", REPO_URL)?;
    key.set_value("NoModify", &1u32)
        .map_err(|e| e.to_string())?;
    key.set_value("NoRepair", &1u32)
        .map_err(|e| e.to_string())?;
    key.set_value("EstimatedSize", &size_kb)
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// At startup of the installed copy: keep the Start menu entry and the version in Installed apps current
/// (an in-app update replaces the exe but not these).
pub fn refresh_registration() {
    if !is_installed_copy() {
        return;
    }
    if let Err(e) = register(&installed_exe()) {
        system::log_line(&format!(
            "Couldn't refresh the Start menu / Installed apps entry: {e}"
        ));
    }
}

static DELETE_FOLDER_ON_EXIT: AtomicBool = AtomicBool::new(false);
static DELETE_FILE_ON_EXIT: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Removes the downloaded copy (this exe) once the app exits.
pub fn delete_on_exit(path: PathBuf) {
    *DELETE_FILE_ON_EXIT.lock().unwrap() = Some(path);
}

/// Removes the Start menu entry, the desktop shortcut, the Installed apps entry and Driver Buddy's
/// logs and settings. The program folder itself goes when the app exits (see `run_exit_tasks`),
/// since a running exe can't delete itself.
pub fn uninstall() -> Result<(), String> {
    for lnk in [
        system::start_menu_shortcut_path(),
        system::desktop_shortcut_path(),
    ]
    .into_iter()
    .flatten()
    {
        if lnk.exists() {
            fs::remove_file(&lnk).map_err(|e| format!("Couldn't remove {}: {e}", lnk.display()))?;
        }
    }
    let uninstall_key = RegKey::predef(HKEY_CURRENT_USER).open_subkey(UNINSTALL_KEY);
    if uninstall_key.is_ok() {
        RegKey::predef(HKEY_CURRENT_USER)
            .delete_subkey_all(UNINSTALL_KEY)
            .map_err(|e| format!("Couldn't remove the Installed apps entry: {e}"))?;
    }
    let _ = fs::remove_dir_all(system::data_dir());
    if is_installed_copy() {
        DELETE_FOLDER_ON_EXIT.store(true, Ordering::SeqCst);
    }
    Ok(())
}

/// Called right before the process exits: removes the program folder after an uninstall, or the
/// downloaded copy after installing. cmd does it a moment later, once this exe has stopped running.
pub fn run_exit_tasks() {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    if DELETE_FOLDER_ON_EXIT.load(Ordering::SeqCst) {
        let _ = Command::new("cmd")
            .args([
                "/c",
                "ping",
                "127.0.0.1",
                "-n",
                "3",
                ">nul",
                "&",
                "rmdir",
                "/s",
                "/q",
            ])
            .arg(system::install_dir())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }
    if let Some(file) = DELETE_FILE_ON_EXIT.lock().unwrap().take() {
        let _ = Command::new("cmd")
            .args([
                "/c",
                "ping",
                "127.0.0.1",
                "-n",
                "3",
                ">nul",
                "&",
                "del",
                "/f",
                "/q",
            ])
            .arg(file)
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }
}
