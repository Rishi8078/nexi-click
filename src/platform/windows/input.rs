//! Mouse and keyboard injection via `SendInput`, ported from the original koffi injector.

use crate::{platform::Screens, protocol::Button};
use std::{
    mem::size_of,
    sync::Mutex,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::POINT,
    System::Power::{SetThreadExecutionState, ES_SYSTEM_REQUIRED},
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

/// Same feel as the original: a full-width swipe moves 1.8 screen widths.
const DELTA_SENSITIVITY: f64 = 1.8;

#[derive(Clone, Copy)]
struct Bounds {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

static METRICS: Mutex<Option<(Bounds, Instant)>> = Mutex::new(None);
static LAST_IDLE_RESET: Mutex<Option<Instant>> = Mutex::new(None);

fn bounds() -> Bounds {
    let mut m = METRICS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((b, at)) = *m {
        if at.elapsed() < Duration::from_secs(1) && b.w > 0 {
            return b;
        }
    }
    let b = unsafe {
        Bounds {
            x: GetSystemMetrics(SM_XVIRTUALSCREEN),
            y: GetSystemMetrics(SM_YVIRTUALSCREEN),
            w: GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1),
            h: GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1),
        }
    };
    *m = Some((b, Instant::now()));
    b
}

/// Keep the PC from going idle-to-sleep while someone is using the remote.
fn keep_awake() {
    let mut last = LAST_IDLE_RESET.lock().unwrap_or_else(|e| e.into_inner());
    if last.is_none_or(|t| t.elapsed() > Duration::from_secs(30)) {
        *last = Some(Instant::now());
        unsafe { SetThreadExecutionState(ES_SYSTEM_REQUIRED) };
    }
}

fn send(inputs: &[INPUT]) {
    for chunk in inputs.chunks(256) {
        unsafe {
            SendInput(
                chunk.len() as u32,
                chunk.as_ptr(),
                size_of::<INPUT>() as i32,
            )
        };
    }
}

fn mouse(flags: MOUSE_EVENT_FLAGS, dx: i32, dy: i32, data: i32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: data as u32,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn kbd(vk: u16, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn cursor() -> (i32, i32) {
    let mut p = POINT { x: 0, y: 0 };
    unsafe { GetCursorPos(&mut p) };
    (p.x, p.y)
}

fn set_cursor(x: i32, y: i32) {
    if unsafe { SetCursorPos(x, y) } == 0 {
        // Fallback (e.g. some secure desktops): absolute move across the virtual desktop.
        let b = bounds();
        let ax = ((x - b.x) as f64 * 65535.0 / (b.w - 1).max(1) as f64).round() as i32;
        let ay = ((y - b.y) as f64 * 65535.0 / (b.h - 1).max(1) as f64).round() as i32;
        send(&[mouse(
            MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
            ax,
            ay,
            0,
        )]);
    }
}

pub fn init() -> bool {
    bounds();
    true
}

pub fn move_abs(x: f64, y: f64) {
    keep_awake();
    let b = bounds();
    set_cursor(
        (b.x as f64 + b.w as f64 * x).round() as i32,
        (b.y as f64 + b.h as f64 * y).round() as i32,
    );
}

pub fn screens() -> Option<Screens> {
    let b = bounds();
    let (w, h) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    // The main screen's top-left corner is (0, 0) in virtual-screen coordinates.
    Some(Screens {
        desktop: (b.w as f64, b.h as f64),
        main: (-b.x as f64, -b.y as f64, w.max(1) as f64, h.max(1) as f64),
    })
}

pub fn move_delta(dx: f64, dy: f64) {
    keep_awake();
    let b = bounds();
    let (cx, cy) = cursor();
    let nx = (cx as f64 + dx * b.w as f64 * DELTA_SENSITIVITY).round() as i32;
    let ny = (cy as f64 + dy * b.h as f64 * DELTA_SENSITIVITY).round() as i32;
    set_cursor(nx.clamp(b.x, b.x + b.w - 1), ny.clamp(b.y, b.y + b.h - 1));
}

pub fn button(button: Button, down: bool) {
    keep_awake();
    // SendInput reports physical buttons, so honour "swap primary and secondary buttons".
    let swapped = unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0;
    let b = match (button, swapped) {
        (Button::Left, true) => Button::Right,
        (Button::Right, true) => Button::Left,
        (b, _) => b,
    };
    let flags = match (b, down) {
        (Button::Left, true) => MOUSEEVENTF_LEFTDOWN,
        (Button::Left, false) => MOUSEEVENTF_LEFTUP,
        (Button::Right, true) => MOUSEEVENTF_RIGHTDOWN,
        (Button::Right, false) => MOUSEEVENTF_RIGHTUP,
        (Button::Middle, true) => MOUSEEVENTF_MIDDLEDOWN,
        (Button::Middle, false) => MOUSEEVENTF_MIDDLEUP,
    };
    send(&[mouse(flags, 0, 0, 0)]);
}

pub fn scroll(delta_y: f64) {
    keep_awake();
    let data = (delta_y * WHEEL_DELTA as f64)
        .round()
        .clamp(-30_000.0, 30_000.0) as i32;
    send(&[mouse(MOUSEEVENTF_WHEEL, 0, 0, data)]);
}

fn vk(name: &str) -> Option<u16> {
    Some(match name {
        "Backspace" => 0x08,
        "Tab" => 0x09,
        "Enter" => 0x0d,
        "Shift" => 0xa0,
        "Control" => 0xa2,
        "Alt" => 0xa4,
        "Meta" => 0x5b,
        "Pause" => 0x13,
        "CapsLock" => 0x14,
        "Escape" => 0x1b,
        "Space" => 0x20,
        "PageUp" => 0x21,
        "PageDown" => 0x22,
        "End" => 0x23,
        "Home" => 0x24,
        "ArrowLeft" => 0x25,
        "ArrowUp" => 0x26,
        "ArrowRight" => 0x27,
        "ArrowDown" => 0x28,
        "PrintScreen" => 0x2c,
        "Insert" => 0x2d,
        "Delete" => 0x2e,
        "KeyC" => 0x43,
        "KeyF" => 0x46,
        "KeyJ" => 0x4a,
        "KeyL" => 0x4c,
        "KeyM" => 0x4d,
        "F1" => 0x70,
        "F2" => 0x71,
        "F3" => 0x72,
        "F4" => 0x73,
        "F5" => 0x74,
        "F6" => 0x75,
        "F7" => 0x76,
        "F8" => 0x77,
        "F9" => 0x78,
        "F10" => 0x79,
        "F11" => 0x7a,
        "F12" => 0x7b,
        "BrowserBack" => 0xa6,
        "BrowserForward" => 0xa7,
        "BrowserRefresh" => 0xa8,
        "BrowserHome" => 0xac,
        "MediaPlayPause" => 0xb3,
        "Comma" => 0xbc,
        "Period" => 0xbe,
        "NumLock" => 0x90,
        "ScrollLock" => 0x91,
        _ => return None,
    })
}

fn is_extended(vk: u16) -> bool {
    matches!(
        vk,
        0x21..=0x28
            | 0x2d
            | 0x2e
            | 0x5b
            | 0x5c
            | 0x5d
            | 0xa3
            | 0xa5
            | 0xa6
            | 0xa7
            | 0xa8
            | 0xac
            | 0xb3
    )
}

fn vk_event(vk: u16, up: bool) -> INPUT {
    let scan = (unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) } & 0xff) as u16;
    let mut flags = if up { KEYEVENTF_KEYUP } else { 0 };
    if is_extended(vk) {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    kbd(vk, scan, flags)
}

/// Unicode keystrokes for one character (two UTF-16 units for emoji etc.).
fn push_char(out: &mut Vec<INPUT>, c: char) {
    let mut buf = [0u16; 2];
    let units = c.encode_utf16(&mut buf);
    for &u in units.iter() {
        out.push(kbd(0, u, KEYEVENTF_UNICODE));
    }
    for &u in units.iter() {
        out.push(kbd(0, u, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
    }
}

pub fn key_press(key: &str, shift: bool) {
    keep_awake();
    let mut chars = key.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        if c != ' ' {
            let mut v = Vec::with_capacity(4);
            push_char(&mut v, c);
            send(&v);
            return;
        }
    }
    let Some(code) = vk(if key == " " { "Space" } else { key }) else {
        return;
    };
    let mut v = Vec::with_capacity(4);
    if shift {
        v.push(vk_event(0xa0, false));
    }
    v.push(vk_event(code, false));
    v.push(vk_event(code, true));
    if shift {
        v.push(vk_event(0xa0, true));
    }
    send(&v);
}

pub fn type_text(text: &str) {
    keep_awake();
    let mut v = Vec::with_capacity(text.len() * 2);
    for c in text.chars() {
        match c {
            '\r' => {}
            '\n' => {
                v.push(vk_event(0x0d, false));
                v.push(vk_event(0x0d, true));
            }
            c => push_char(&mut v, c),
        }
    }
    send(&v);
}
