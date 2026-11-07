//! Power actions, opening URLs, and start-on-login (HKCU Run key).

use std::ptr::{null, null_mut};
use windows_sys::Win32::{
    System::{Power::SetSuspendState, Registry::*},
    UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
};

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn sleep() {
    unsafe { SetSuspendState(false, false, false) };
}

pub fn shutdown() {
    let mut cmd = std::process::Command::new("shutdown.exe");
    cmd.args(["/s", "/t", "0"]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let _ = cmd.spawn();
}

pub fn open_url(url: &str) {
    let (op, file) = (wide("open"), wide(url));
    unsafe {
        ShellExecuteW(
            null_mut(),
            op.as_ptr(),
            file.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    };
}

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const VALUE: &str = "NexiClick"; // same value name the installer writes
pub const STARTUP_ARG: &str = "--startup-launch";

fn with_run_key<T>(access: REG_SAM_FLAGS, f: impl FnOnce(HKEY) -> T) -> Option<T> {
    let mut key: HKEY = null_mut();
    let path = wide(RUN_KEY);
    if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, path.as_ptr(), 0, access, &mut key) } != 0 {
        return None;
    }
    let r = f(key);
    unsafe { RegCloseKey(key) };
    Some(r)
}

pub fn startup_enabled() -> bool {
    let name = wide(VALUE);
    with_run_key(KEY_QUERY_VALUE, |k| unsafe {
        RegQueryValueExW(k, name.as_ptr(), null(), null_mut(), null_mut(), null_mut()) == 0
    })
    .unwrap_or(false)
}

pub fn set_startup(enabled: bool) -> bool {
    let name = wide(VALUE);
    with_run_key(KEY_SET_VALUE, |k| unsafe {
        if enabled {
            let exe = std::env::current_exe()
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            let data = wide(&format!("\"{exe}\" {STARTUP_ARG}"));
            RegSetValueExW(
                k,
                name.as_ptr(),
                0,
                REG_SZ,
                data.as_ptr().cast(),
                (data.len() * 2) as u32,
            ) == 0
        } else {
            RegDeleteValueW(k, name.as_ptr()) == 0
        }
    })
    .unwrap_or(false)
}
