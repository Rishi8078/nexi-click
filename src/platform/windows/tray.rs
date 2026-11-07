//! Notification-area icon with a small menu, using plain Win32 (no tray helper process).

use super::system::{set_startup, startup_enabled, wide};
use crate::platform::UiHandlers;
use std::{
    ffi::c_void,
    mem::{size_of, zeroed},
    ptr::{null, null_mut},
    sync::{
        atomic::{AtomicPtr, AtomicU32, Ordering},
        OnceLock,
    },
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
    System::LibraryLoader::GetModuleHandleW,
    UI::{Shell::*, WindowsAndMessaging::*},
};

const WM_TRAY: u32 = WM_APP + 1;
const ID_SHOW: usize = 1;
const ID_STARTUP: usize = 2;
const ID_RESET: usize = 3;
const ID_QUIT: usize = 4;

static HANDLERS: OnceLock<UiHandlers> = OnceLock::new();
static HWND_TRAY: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

fn icon_data(hwnd: HWND) -> NOTIFYICONDATAW {
    let mut nid: NOTIFYICONDATAW = unsafe { zeroed() };
    nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    nid
}

fn add_icon(hwnd: HWND) {
    let mut nid = icon_data(hwnd);
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    nid.uCallbackMessage = WM_TRAY;
    unsafe {
        let hinst = GetModuleHandleW(null());
        nid.hIcon = LoadIconW(hinst, 1 as _); // resource id 1, embedded by build.rs
        if nid.hIcon.is_null() {
            nid.hIcon = LoadIconW(null_mut(), IDI_APPLICATION);
        }
    }
    for (dst, src) in nid.szTip.iter_mut().zip("Nexi Click".encode_utf16()) {
        *dst = src;
    }
    unsafe { Shell_NotifyIconW(NIM_ADD, &nid) };
}

/// Remove the icon so Explorer doesn't keep a ghost after we exit.
pub fn remove_tray() {
    let hwnd = HWND_TRAY.load(Ordering::SeqCst);
    if !hwnd.is_null() {
        let nid = icon_data(hwnd);
        unsafe { Shell_NotifyIconW(NIM_DELETE, &nid) };
    }
}

unsafe fn show_menu(hwnd: HWND) {
    let menu = CreatePopupMenu();
    let item = |flags: MENU_ITEM_FLAGS, id: usize, text: &str| {
        let t = wide(text);
        AppendMenuW(menu, flags, id, t.as_ptr());
    };
    item(MF_STRING, ID_SHOW, "Show pairing code");
    item(
        MF_STRING
            | if startup_enabled() {
                MF_CHECKED
            } else {
                MF_UNCHECKED
            },
        ID_STARTUP,
        "Start with Windows",
    );
    item(MF_STRING, ID_RESET, "New pairing code (unpair phones)");
    AppendMenuW(menu, MF_SEPARATOR, 0, null());
    item(MF_STRING, ID_QUIT, "Quit");

    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    SetForegroundWindow(hwnd); // required so the menu closes when clicking elsewhere
    let cmd = TrackPopupMenu(
        menu,
        TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY,
        pt.x,
        pt.y,
        0,
        hwnd,
        null(),
    );
    PostMessageW(hwnd, WM_NULL, 0, 0);
    DestroyMenu(menu);

    let Some(h) = HANDLERS.get() else { return };
    match cmd as usize {
        ID_SHOW => (h.show)(),
        ID_STARTUP => {
            set_startup(!startup_enabled());
        }
        ID_RESET => (h.reset)(),
        ID_QUIT => {
            remove_tray();
            (h.quit)();
        }
        _ => {}
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_TRAY {
        match lp as u32 {
            WM_LBUTTONUP => {
                if let Some(h) = HANDLERS.get() {
                    (h.show)();
                }
            }
            WM_RBUTTONUP | WM_CONTEXTMENU => show_menu(hwnd),
            _ => {}
        }
        return 0;
    }
    if msg != 0 && msg == TASKBAR_CREATED.load(Ordering::Relaxed) {
        add_icon(hwnd); // Explorer restarted
        return 0;
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

/// Runs the tray message loop on the calling thread. Never returns normally.
pub fn run_ui(handlers: UiHandlers) {
    let _ = HANDLERS.set(handlers);
    unsafe {
        let class = wide("NexiClickTray");
        let mut wc: WNDCLASSW = zeroed();
        wc.lpfnWndProc = Some(wnd_proc);
        wc.hInstance = GetModuleHandleW(null());
        wc.lpszClassName = class.as_ptr();
        RegisterClassW(&wc);
        let title = wide("Nexi Click");
        let hwnd = CreateWindowExW(
            0,
            class.as_ptr(),
            title.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            wc.hInstance,
            null(),
        );
        if hwnd.is_null() {
            eprintln!("[NexiClick] Could not create tray window; running without a tray icon.");
            loop {
                std::thread::park();
            }
        }
        HWND_TRAY.store(hwnd, Ordering::SeqCst);
        let tc = wide("TaskbarCreated");
        TASKBAR_CREATED.store(RegisterWindowMessageW(tc.as_ptr()), Ordering::Relaxed);
        add_icon(hwnd);

        let mut msg: MSG = zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
