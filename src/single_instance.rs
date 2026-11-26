//! Only one Driver Buddy window at a time, so two copies never install drivers at once.

use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, SW_RESTORE, SetForegroundWindow, ShowWindow,
};
use windows::core::{PCWSTR, w};

const MUTEX_NAME: PCWSTR = w!("Local\\DriverBuddy.SingleInstance");
const WINDOW_TITLE: PCWSTR = w!("Driver Buddy");

/// Claims the single-instance lock for the rest of this process. Waits up to `wait` for another
/// copy to exit (used right after an update or install, while the old copy is still closing).
/// False when another Driver Buddy keeps running.
pub fn claim(wait: Duration) -> bool {
    let deadline = Instant::now() + wait;
    loop {
        match unsafe { CreateMutexW(None, false, MUTEX_NAME) } {
            // The handle stays open until the process exits; that's what holds the lock.
            Ok(handle) if unsafe { GetLastError() } != ERROR_ALREADY_EXISTS => {
                let _ = handle;
                return true;
            }
            Ok(handle) => unsafe {
                let _ = CloseHandle(handle);
            },
            // Can't tell: better to run than to refuse to start.
            Err(_) => return true,
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// True when a Driver Buddy window is running (checked without claiming the lock).
pub fn other_is_running() -> bool {
    match unsafe { CreateMutexW(None, false, MUTEX_NAME) } {
        Ok(handle) => {
            let exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
            unsafe {
                let _ = CloseHandle(handle);
            }
            exists
        }
        Err(_) => false,
    }
}

/// Brings the running Driver Buddy window to the front.
pub fn focus_existing() {
    unsafe {
        if let Ok(hwnd) = FindWindowW(PCWSTR::null(), WINDOW_TITLE) {
            let _ = ShowWindow(hwnd, SW_RESTORE);
            let _ = SetForegroundWindow(hwnd);
        }
    }
}
