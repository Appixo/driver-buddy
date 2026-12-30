//! Windows plumbing: COM, admin check, restore points, signatures, restart check, logs, Start menu.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use chrono::{Local, NaiveDateTime, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{CloseHandle, ERROR_CANCELLED, HANDLE, HWND, WAIT_OBJECT_0};
use windows::Win32::Security::Cryptography::{CERT_NAME_SIMPLE_DISPLAY_TYPE, CertGetNameStringW};
use windows::Win32::Security::WinTrust::{
    WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_DATA_0, WINTRUST_FILE_INFO,
    WTD_CHOICE_FILE, WTD_REVOKE_NONE, WTD_STATEACTION_CLOSE, WTD_STATEACTION_VERIFY, WTD_UI_NONE,
    WTHelperGetProvSignerFromChain, WTHelperProvDataFromStateData, WinVerifyTrust,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    IPersistFile,
};
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_Downloads, FOLDERID_Programs, IShellLinkW, IsUserAnAdmin,
    KF_FLAG_DEFAULT, SHGetKnownFolderPath, ShellLink,
};
use windows::Win32::UI::Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
use windows::core::PCWSTR;
use windows::core::{HSTRING, Interface};
use wmi::WMIConnection;

pub fn init_com() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
}

pub fn is_admin() -> bool {
    unsafe { IsUserAnAdmin().as_bool() }
}

/// %LOCALAPPDATA%\Driver Buddy: logs and downloaded packages.
pub fn data_dir() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into());
    PathBuf::from(base).join("Driver Buddy")
}

pub fn logs_dir() -> PathBuf {
    data_dir().join("logs")
}

/// Keeps the newest `keep` log files and deletes older ones.
pub fn prune_logs(keep: usize) {
    let Ok(entries) = fs::read_dir(logs_dir()) else {
        return;
    };
    let mut logs: Vec<_> = entries
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".log"))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    logs.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, path) in logs.into_iter().skip(keep) {
        let _ = fs::remove_file(path);
    }
}

static LOG_FILE: OnceLock<PathBuf> = OnceLock::new();

pub fn log_line(text: &str) {
    let path = LOG_FILE.get_or_init(|| {
        let dir = logs_dir();
        let _ = fs::create_dir_all(&dir);
        dir.join(format!("run-{}.log", Local::now().format("%Y%m%d-%H%M%S")))
    });
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "[{}] {}", Local::now().format("%H:%M:%S"), text);
    }
}

// ------------------------------------------------------------------ restore point

#[allow(non_snake_case)]
#[derive(Deserialize, Debug)]
struct SystemRestore {
    SequenceNumber: u32,
    CreationTime: String,
    Description: String,
}

#[allow(non_snake_case)]
#[derive(Serialize)]
struct CreateRestorePointIn {
    Description: String,
    RestorePointType: u32,
    EventType: u32,
}

#[allow(non_snake_case)]
#[derive(Deserialize)]
struct ReturnValueOut {
    ReturnValue: u32,
}

/// WMI datetime, e.g. 20261126131008.123456-000 (UTC with an offset in minutes).
fn parse_wmi_time(s: &str) -> Option<chrono::DateTime<Local>> {
    let naive = NaiveDateTime::parse_from_str(s.get(0..14)?, "%Y%m%d%H%M%S").ok()?;
    let offset_min: i64 = s.get(21..25).and_then(|o| o.parse().ok()).unwrap_or(0);
    let utc = Utc.from_utc_datetime(&(naive - chrono::Duration::minutes(offset_min)));
    Some(utc.with_timezone(&Local))
}

/// Creates a System Restore point. Ok holds a message for the log; Err says why it failed.
pub fn create_restore_point() -> Result<String, String> {
    if !is_admin() {
        return Err("Making a restore point needs administrator rights.".into());
    }
    let wmi = WMIConnection::with_namespace_path("ROOT\\default").map_err(|e| e.to_string())?;
    let list = |wmi: &WMIConnection| wmi.query::<SystemRestore>().unwrap_or_default();
    let before_list = list(&wmi);
    let before = before_list.len();
    // Windows makes at most one restore point per 24 hours. With a recent one, the new one is
    // likely skipped, so don't wait long for it.
    let recent_exists = before_list
        .iter()
        .filter_map(|r| parse_wmi_time(&r.CreationTime))
        .any(|when| Local::now() - when < chrono::Duration::hours(24));

    let out: ReturnValueOut = wmi
        .exec_class_method::<SystemRestore, _>(
            "CreateRestorePoint",
            CreateRestorePointIn {
                Description: "Driver Buddy: before driver updates".into(),
                RestorePointType: 10, // DEVICE_DRIVER_INSTALL
                EventType: 100,       // BEGIN_SYSTEM_CHANGE
            },
        )
        .map_err(|e| format!("System Restore failed: {e}. Is System Protection on for C:?"))?;
    if out.ReturnValue != 0 {
        return Err(format!(
            "System Restore returned {}. Is System Protection on for C:?",
            out.ReturnValue
        ));
    }

    // The new point can show up in the list a few seconds after the call returns: give it time
    // before concluding it wasn't made (checking right away once stopped an update for nothing).
    let wait = if recent_exists {
        Duration::from_secs(3)
    } else {
        Duration::from_secs(30)
    };
    let deadline = std::time::Instant::now() + wait;
    let after = loop {
        let after = list(&wmi);
        if after.len() > before {
            return Ok("Restore point created.".into());
        }
        if std::time::Instant::now() >= deadline {
            break after;
        }
        std::thread::sleep(Duration::from_secs(1));
    };
    // Windows makes at most one restore point per 24 hours and silently skips the rest.
    if let Some(latest) = after.iter().max_by_key(|r| r.SequenceNumber) {
        if let Some(when) = parse_wmi_time(&latest.CreationTime) {
            if Local::now() - when < chrono::Duration::hours(24) {
                return Ok(format!(
                    "Using today's restore point from {} ('{}'); Windows makes one per 24 hours.",
                    when.format("%H:%M"),
                    latest.Description
                ));
            }
        }
    }
    Err("No restore point was created.".into())
}

// ------------------------------------------------------------------ restart check

pub fn reboot_pending() -> bool {
    use winreg::RegKey;
    use winreg::enums::HKEY_LOCAL_MACHINE;
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let keys = [
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Component Based Servicing\RebootPending",
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\WindowsUpdate\Auto Update\RebootRequired",
    ];
    if keys.iter().any(|k| hklm.open_subkey(k).is_ok()) {
        return true;
    }
    hklm.open_subkey(r"SYSTEM\CurrentControlSet\Control\Session Manager")
        .and_then(|k| k.get_raw_value("PendingFileRenameOperations"))
        .is_ok()
}

// ------------------------------------------------------------------ signatures

/// Checks the file's Authenticode signature and returns the signer's name, e.g. "NVIDIA Corporation".
pub fn verified_signer(path: &Path) -> Result<String, String> {
    let wide = HSTRING::from(path.as_os_str());
    let mut file = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: windows::core::PCWSTR(wide.as_ptr()),
        ..Default::default()
    };
    let mut data = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_NONE,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 { pFile: &mut file },
        dwStateAction: WTD_STATEACTION_VERIFY,
        ..Default::default()
    };
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    unsafe {
        let status = WinVerifyTrust(HWND::default(), &mut action, &mut data as *mut _ as *mut _);
        let signer = if status == 0 {
            signer_name(data.hWVTStateData)
        } else {
            None
        };
        data.dwStateAction = WTD_STATEACTION_CLOSE;
        WinVerifyTrust(HWND::default(), &mut action, &mut data as *mut _ as *mut _);
        if status != 0 {
            return Err(format!(
                "Signature check failed for {} (0x{:08X}). Not running it.",
                path.file_name().unwrap_or_default().to_string_lossy(),
                status as u32
            ));
        }
        signer.ok_or_else(|| "Couldn't read who signed the file.".into())
    }
}

unsafe fn signer_name(state: HANDLE) -> Option<String> {
    unsafe {
        let prov = WTHelperProvDataFromStateData(state);
        if prov.is_null() {
            return None;
        }
        let sgnr = WTHelperGetProvSignerFromChain(prov, 0, false, 0);
        if sgnr.is_null() || (*sgnr).csCertChain == 0 {
            return None;
        }
        let cert = (*(*sgnr).pasCertChain).pCert;
        let mut buf = [0u16; 256];
        let n = CertGetNameStringW(cert, CERT_NAME_SIMPLE_DISPLAY_TYPE, 0, None, Some(&mut buf));
        if n <= 1 {
            return None;
        }
        Some(String::from_utf16_lossy(&buf[..(n - 1) as usize]))
    }
}

// ------------------------------------------------------------------ elevation

pub enum LaunchError {
    /// The user said no to the admin prompt.
    Cancelled,
    Other(String),
}

/// A process started with admin rights; closed when dropped.
pub struct ElevatedProcess(HANDLE);

impl ElevatedProcess {
    /// Waits up to `timeout`; true once the process has exited.
    pub fn wait(&self, timeout: Duration) -> bool {
        unsafe { WaitForSingleObject(self.0, timeout.as_millis() as u32) == WAIT_OBJECT_0 }
    }

    pub fn exit_code(&self) -> u32 {
        let mut code = 0u32;
        unsafe {
            let _ = GetExitCodeProcess(self.0, &mut code);
        }
        code
    }
}

impl Drop for ElevatedProcess {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Starts `exe` with admin rights (Windows shows its admin prompt), without a window.
pub fn launch_elevated(exe: &Path, params: &str) -> Result<ElevatedProcess, LaunchError> {
    let verb = HSTRING::from("runas");
    let file = HSTRING::from(exe.as_os_str());
    let params = HSTRING::from(params);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(params.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    match unsafe { ShellExecuteExW(&mut info) } {
        Ok(()) if !info.hProcess.is_invalid() => Ok(ElevatedProcess(info.hProcess)),
        Ok(()) => Err(LaunchError::Other(
            "Windows didn't return the installer process.".into(),
        )),
        Err(e) if e.code() == ERROR_CANCELLED.to_hresult() => Err(LaunchError::Cancelled),
        Err(e) => Err(LaunchError::Other(e.message().to_string())),
    }
}

/// %ProgramData%\Driver Buddy, locked down to Administrators and SYSTEM. The elevated helper
/// downloads, unpacks and runs NVIDIA's installer here, where normal programs can't change files.
pub fn admin_work_dir() -> Result<PathBuf, String> {
    let base = std::env::var("ProgramData").unwrap_or_else(|_| r"C:\ProgramData".into());
    let dir = PathBuf::from(base).join("Driver Buddy");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    // Drop inherited permissions (which let any user add files) and grant only Administrators and SYSTEM.
    let status = std::process::Command::new("icacls")
        .arg(&dir)
        .args([
            "/inheritance:r",
            "/grant:r",
            "*S-1-5-32-544:(OI)(CI)F",
            "/grant:r",
            "*S-1-5-18:(OI)(CI)F",
            "/q",
        ])
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .status()
        .map_err(|e| e.to_string())?;
    if !status.success() {
        return Err(format!(
            "Couldn't lock down {} (icacls exit {}).",
            dir.display(),
            status.code().unwrap_or(-1)
        ));
    }
    Ok(dir)
}

// ------------------------------------------------------------------ Start menu

/// Where the app is installed: %LOCALAPPDATA%\Programs\Driver Buddy.
pub fn install_dir() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into());
    PathBuf::from(base).join("Programs").join("Driver Buddy")
}

fn known_folder(id: &windows::core::GUID) -> Result<PathBuf, String> {
    unsafe {
        let folder =
            SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).map_err(|e| e.message().to_string())?;
        let path = PathBuf::from(folder.to_string().unwrap_or_default());
        CoTaskMemFree(Some(folder.0 as *const _));
        Ok(path)
    }
}

/// The user's Downloads folder.
pub fn downloads_dir() -> Option<PathBuf> {
    known_folder(&FOLDERID_Downloads).ok()
}

/// Windows' own System32 folder, asked from Windows itself: the elevated helper starts tools from it.
pub fn system32() -> PathBuf {
    let mut buf = [0u16; 260];
    let n = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
    if n == 0 || n > buf.len() {
        return PathBuf::from(r"C:\Windows\System32");
    }
    PathBuf::from(String::from_utf16_lossy(&buf[..n]))
}

/// The Windows build number, e.g. 26200 for Windows 11 25H2; 0 when unknown.
pub fn windows_build() -> u32 {
    winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
        .open_subkey(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion")
        .and_then(|k| k.get_value::<String, _>("CurrentBuild"))
        .ok()
        .and_then(|b| b.parse().ok())
        .unwrap_or(0)
}

/// The "Driver Buddy" entry in the user's Start menu.
pub fn start_menu_shortcut_path() -> Result<PathBuf, String> {
    Ok(known_folder(&FOLDERID_Programs)?.join("Driver Buddy.lnk"))
}

/// The "Driver Buddy" shortcut on the user's desktop.
pub fn desktop_shortcut_path() -> Result<PathBuf, String> {
    Ok(known_folder(&FOLDERID_Desktop)?.join("Driver Buddy.lnk"))
}

/// (Re)creates the Start menu entry pointing at `exe`.
pub fn create_start_menu_shortcut(exe: &Path) -> Result<(), String> {
    let lnk_path = start_menu_shortcut_path()?;
    unsafe { write_shortcut(exe, &lnk_path) }.map_err(|e| e.message().to_string())
}

/// (Re)creates the desktop shortcut pointing at `exe`.
pub fn create_desktop_shortcut(exe: &Path) -> Result<(), String> {
    let lnk_path = desktop_shortcut_path()?;
    unsafe { write_shortcut(exe, &lnk_path) }.map_err(|e| e.message().to_string())
}

unsafe fn write_shortcut(exe: &Path, lnk_path: &Path) -> windows::core::Result<()> {
    unsafe {
        // Start fresh so no settings from older versions of the shortcut linger.
        let _ = fs::remove_file(lnk_path);

        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(&HSTRING::from(exe.as_os_str()))?;
        link.SetWorkingDirectory(&HSTRING::from(exe.parent().unwrap_or(exe).as_os_str()))?;
        link.SetDescription(&HSTRING::from(
            "Driver Buddy: scan for outdated drivers and update them all",
        ))?;
        link.SetIconLocation(&HSTRING::from(exe.as_os_str()), 0)?;
        link.cast::<IPersistFile>()?
            .Save(&HSTRING::from(lnk_path.as_os_str()), true)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_wmi_time() {
        let t = parse_wmi_time("20261126131008.000000-000").unwrap();
        assert_eq!(
            t.with_timezone(&Utc)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string(),
            "2026-11-26 13:10:08"
        );
    }
}
