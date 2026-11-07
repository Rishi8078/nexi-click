//! macOS: mouse and keys as CoreGraphics events (the way WatchPointer's Mac receiver does it),
//! volume through `osascript`, sleep through `pmset`.
//! Needs Accessibility access for whatever starts Nexi Click (your terminal app, when you run it
//! from one): System Settings › Privacy & Security › Accessibility. Without it macOS drops the input.

use super::{Screens, VolumeState};
use crate::protocol::Button;
use std::{
    ffi::{c_char, c_void},
    process::Command,
    ptr::null_mut,
    sync::Mutex,
    time::{Duration, Instant},
};

pub use super::stub::{open_url, remove_tray, run_ui};

/// Full-width swipe = this many widths of the main display, as on Windows and Linux.
const DELTA_SENSITIVITY: f64 = 1.8;
/// Pixels per wheel notch. A tuning knob: raise it if scrolling feels slow.
const SCROLL_PX_PER_NOTCH: f64 = 40.0;
/// macOS's default double-click time. Presses closer than this count as a double (or triple) click.
const DOUBLE_CLICK: Duration = Duration::from_millis(500);

// CoreGraphics constants.
const HID_TAP: u32 = 0;
const MOUSE_MOVED: u32 = 5;
const SCROLL_PIXELS: u32 = 0;
const FIELD_CLICK_STATE: u32 = 1;
const FIELD_DELTA_X: u32 = 4;
const FIELD_DELTA_Y: u32 = 5;
const FLAG_SHIFT: u64 = 0x2_0000;
const FLAG_COMMAND: u64 = 0x10_0000;
const KEY_RETURN: u16 = 0x24;
const KEY_TAB: u16 = 0x30;
/// NX_KEYTYPE_PLAY, the play/pause key on a Mac keyboard.
const MEDIA_PLAY: i64 = 16;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct Point {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct Size {
    w: f64,
    h: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct Rect {
    at: Point,
    size: Size,
}

type Ref = *mut c_void;

#[cfg_attr(
    target_os = "macos",
    link(name = "ApplicationServices", kind = "framework"),
    link(name = "CoreFoundation", kind = "framework")
)]
extern "C" {
    fn CGEventCreate(source: Ref) -> Ref;
    fn CGEventGetLocation(event: Ref) -> Point;
    fn CGEventCreateMouseEvent(source: Ref, kind: u32, at: Point, button: u32) -> Ref;
    fn CGEventCreateScrollWheelEvent2(source: Ref, units: u32, wheels: u32, w1: i32, w2: i32, w3: i32) -> Ref;
    fn CGEventCreateKeyboardEvent(source: Ref, key: u16, down: bool) -> Ref;
    fn CGEventKeyboardSetUnicodeString(event: Ref, len: usize, text: *const u16);
    fn CGEventSetFlags(event: Ref, flags: u64);
    fn CGEventSetIntegerValueField(event: Ref, field: u32, value: i64);
    fn CGEventPost(tap: u32, event: Ref);
    fn CGMainDisplayID() -> u32;
    fn CGDisplayBounds(display: u32) -> Rect;
    fn CGGetActiveDisplayList(max: u32, displays: *mut u32, count: *mut u32) -> i32;
    fn CFRelease(obj: Ref);
    fn CFDictionaryCreate(alloc: Ref, keys: *const Ref, values: *const Ref, n: isize, kcb: *const c_void, vcb: *const c_void) -> Ref;
    fn AXIsProcessTrustedWithOptions(options: Ref) -> bool;
    static kAXTrustedCheckOptionPrompt: Ref;
    static kCFBooleanTrue: Ref;
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;
}

// The media key is an AppKit event; plain CoreGraphics can't build one.
#[cfg_attr(target_os = "macos", link(name = "AppKit", kind = "framework"), link(name = "objc"))]
extern "C" {
    fn objc_getClass(name: *const c_char) -> Ref;
    fn sel_registerName(name: *const c_char) -> Ref;
    fn objc_msgSend();
    fn objc_autoreleasePoolPush() -> Ref;
    fn objc_autoreleasePoolPop(pool: Ref);
}

struct Mouse {
    /// Left, right, middle. While one is down, moves are sent as drags.
    held: [bool; 3],
    /// The last press (when, where, which button) and its click count, for double clicks.
    last_press: Option<(Instant, Point, usize)>,
    clicks: i64,
    wheel_rem: f64,
}

static MOUSE: Mutex<Mouse> = Mutex::new(Mouse {
    held: [false; 3],
    last_press: None,
    clicks: 0,
    wheel_rem: 0.0,
});

fn mouse() -> std::sync::MutexGuard<'static, Mouse> {
    MOUSE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Posts and frees an event (a null one, from a failed create, is skipped).
fn post(e: Ref) {
    if !e.is_null() {
        unsafe {
            CGEventPost(HID_TAP, e);
            CFRelease(e);
        }
    }
}

fn cursor() -> Point {
    unsafe {
        let e = CGEventCreate(null_mut());
        if e.is_null() {
            return Point { x: 0.0, y: 0.0 };
        }
        let p = CGEventGetLocation(e);
        CFRelease(e);
        p
    }
}

/// Every active display, in global points (laid out as in System Settings › Displays,
/// with the main display's top-left at 0, 0).
fn displays() -> Vec<Rect> {
    let mut ids = [0u32; 16];
    let mut n = 0;
    unsafe {
        if CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut n) != 0 || n == 0 {
            return vec![CGDisplayBounds(CGMainDisplayID())];
        }
        ids[..n as usize].iter().map(|&d| CGDisplayBounds(d)).collect()
    }
}

/// `p` if it's on a display, else the nearest point on the nearest display, so the cursor
/// never lands in the gap between screens of different sizes.
fn clamp_to(displays: &[Rect], p: Point) -> Point {
    let inside = |r: &Rect| Point {
        x: p.x.clamp(r.at.x, r.at.x + r.size.w - 1.0),
        y: p.y.clamp(r.at.y, r.at.y + r.size.h - 1.0),
    };
    let gap = |r: &Rect| {
        let q = inside(r);
        (q.x - p.x).hypot(q.y - p.y)
    };
    displays
        .iter()
        .min_by(|a, b| gap(a).total_cmp(&gap(b)))
        .map_or(p, inside)
}

/// The box around every display, and the layout the phone's laser mode aims across.
fn layout(displays: &[Rect], main: Rect) -> (Rect, Screens) {
    let min_x = displays.iter().map(|r| r.at.x).fold(main.at.x, f64::min);
    let min_y = displays.iter().map(|r| r.at.y).fold(main.at.y, f64::min);
    let max_x = displays.iter().map(|r| r.at.x + r.size.w).fold(main.at.x + main.size.w, f64::max);
    let max_y = displays.iter().map(|r| r.at.y + r.size.h).fold(main.at.y + main.size.h, f64::max);
    let all = Rect {
        at: Point { x: min_x, y: min_y },
        size: Size { w: max_x - min_x, h: max_y - min_y },
    };
    let screens = Screens {
        desktop: (all.size.w, all.size.h),
        main: (main.at.x - min_x, main.at.y - min_y, main.size.w, main.size.h),
    };
    (all, screens)
}

fn main_display() -> Rect {
    unsafe { CGDisplayBounds(CGMainDisplayID()) }
}

/// Moves the pointer. With a button held this is a drag, which apps only see as one if the
/// event says so: a plain move would just hover.
fn move_to(m: &Mouse, to: Point) {
    let from = cursor();
    let to = clamp_to(&displays(), to);
    let (kind, button) = match m.held {
        [true, _, _] => (6, 0),  // left dragged
        [_, true, _] => (7, 1),  // right dragged
        [_, _, true] => (27, 2), // other dragged
        _ => (MOUSE_MOVED, 0),
    };
    unsafe {
        let e = CGEventCreateMouseEvent(null_mut(), kind, to, button);
        if !e.is_null() {
            // Games and pointer-locked pages read the distance, not the position.
            CGEventSetIntegerValueField(e, FIELD_DELTA_X, (to.x - from.x).round() as i64);
            CGEventSetIntegerValueField(e, FIELD_DELTA_Y, (to.y - from.y).round() as i64);
        }
        post(e);
    }
}

pub fn init() -> bool {
    let trusted = unsafe {
        let keys = [kAXTrustedCheckOptionPrompt];
        let values = [kCFBooleanTrue];
        let options = CFDictionaryCreate(
            null_mut(),
            keys.as_ptr(),
            values.as_ptr(),
            1,
            &kCFTypeDictionaryKeyCallBacks,
            &kCFTypeDictionaryValueCallBacks,
        );
        // Asks macOS to show its "allow Accessibility" prompt when access is missing.
        let trusted = AXIsProcessTrustedWithOptions(options);
        if !options.is_null() {
            CFRelease(options);
        }
        trusted
    };
    if !trusted {
        eprintln!("[NexiClick] macOS is blocking mouse and keyboard input from Nexi Click.");
        eprintln!("[NexiClick] Fix: System Settings › Privacy & Security › Accessibility, turn on the app");
        eprintln!("[NexiClick] that started Nexi Click (your terminal app, if you ran it from one), then restart it.");
    }
    true
}

pub fn screens() -> Option<Screens> {
    Some(layout(&displays(), main_display()).1)
}

/// `x`, `y` from 0 to 1 across the box around every display (the air mouse's laser mode).
pub fn move_abs(x: f64, y: f64) {
    let (all, _) = layout(&displays(), main_display());
    let to = Point {
        x: all.at.x + x.clamp(0.0, 1.0) * all.size.w,
        y: all.at.y + y.clamp(0.0, 1.0) * all.size.h,
    };
    move_to(&mouse(), to)
}

pub fn move_delta(dx: f64, dy: f64) {
    let main = main_display();
    let p = cursor();
    let to = Point {
        x: p.x + dx * main.size.w * DELTA_SENSITIVITY,
        y: p.y + dy * main.size.h * DELTA_SENSITIVITY,
    };
    move_to(&mouse(), to)
}

pub fn button(b: Button, down: bool) {
    let (i, press, release) = match b {
        Button::Left => (0, 1, 2),
        Button::Right => (1, 3, 4),
        Button::Middle => (2, 25, 26),
    };
    let at = cursor();
    let mut m = mouse();
    m.held[i] = down;
    if down {
        let now = Instant::now();
        // macOS apps tell a double click by the count on the event, not by timing two clicks.
        m.clicks = match m.last_press {
            Some((t, p, last)) if last == i && now - t < DOUBLE_CLICK && (p.x - at.x).hypot(p.y - at.y) < 5.0 => m.clicks + 1,
            _ => 1,
        };
        m.last_press = Some((now, at, i));
    }
    unsafe {
        let e = CGEventCreateMouseEvent(null_mut(), if down { press } else { release }, at, i as u32);
        if !e.is_null() {
            CGEventSetIntegerValueField(e, FIELD_CLICK_STATE, m.clicks.max(1));
        }
        post(e);
    }
}

/// `delta_y` is in wheel notches, positive = up (same as Windows WHEEL_DELTA units / 120).
pub fn scroll(delta_y: f64) {
    let mut m = mouse();
    let px = delta_y * SCROLL_PX_PER_NOTCH + m.wheel_rem;
    let whole = px.trunc().clamp(-10_000.0, 10_000.0);
    m.wheel_rem = px - px.trunc();
    if whole != 0.0 {
        post(unsafe { CGEventCreateScrollWheelEvent2(null_mut(), SCROLL_PIXELS, 1, whole as i32, 0, 0) });
    }
}

/// Press and release a key, with modifier `flags` held.
fn tap(code: u16, flags: u64) {
    for down in [true, false] {
        unsafe {
            let e = CGEventCreateKeyboardEvent(null_mut(), code, down);
            if !e.is_null() {
                CGEventSetFlags(e, flags);
            }
            post(e);
        }
    }
}

/// Types one character as itself, whatever the keyboard layout.
fn type_char(c: char) {
    match c {
        '\n' => return tap(KEY_RETURN, 0),
        '\t' => return tap(KEY_TAB, 0),
        _ => {}
    }
    let mut buf = [0u16; 2];
    let units = c.encode_utf16(&mut buf);
    for down in [true, false] {
        unsafe {
            let e = CGEventCreateKeyboardEvent(null_mut(), 0, down);
            if !e.is_null() {
                CGEventSetFlags(e, 0);
                CGEventKeyboardSetUnicodeString(e, units.len(), units.as_ptr());
            }
            post(e);
        }
    }
}

/// Mac key code and modifiers for each key name the phone sends.
/// Keys a Mac keyboard lacks map to what macOS uses for them on a PC keyboard
/// (Print Screen = F13, Insert = Help), and browser keys to their shortcuts.
fn named_key(name: &str) -> Option<(u16, u64)> {
    Some(match name {
        "Backspace" => (0x33, 0),
        "Tab" => (KEY_TAB, 0),
        "Enter" => (KEY_RETURN, 0),
        "Shift" => (0x38, 0),
        "Control" => (0x3b, 0),
        "Alt" => (0x3a, 0),
        "Meta" => (0x37, 0),
        "CapsLock" => (0x39, 0),
        "Escape" => (0x35, 0),
        "Space" => (0x31, 0),
        "PageUp" => (0x74, 0),
        "PageDown" => (0x79, 0),
        "End" => (0x77, 0),
        "Home" => (0x73, 0),
        "ArrowLeft" => (0x7b, 0),
        "ArrowRight" => (0x7c, 0),
        "ArrowDown" => (0x7d, 0),
        "ArrowUp" => (0x7e, 0),
        "Delete" => (0x75, 0),
        "Insert" => (0x72, 0),
        "PrintScreen" => (0x69, 0),
        "ScrollLock" => (0x6b, 0),
        "Pause" => (0x71, 0),
        "NumLock" => (0x47, 0),
        "KeyC" => (0x08, 0),
        "KeyF" => (0x03, 0),
        "KeyJ" => (0x26, 0),
        "KeyL" => (0x25, 0),
        "KeyM" => (0x2e, 0),
        "Comma" => (0x2b, 0),
        "Period" => (0x2f, 0),
        "F1" => (0x7a, 0),
        "F2" => (0x78, 0),
        "F3" => (0x63, 0),
        "F4" => (0x76, 0),
        "F5" => (0x60, 0),
        "F6" => (0x61, 0),
        "F7" => (0x62, 0),
        "F8" => (0x64, 0),
        "F9" => (0x65, 0),
        "F10" => (0x6d, 0),
        "F11" => (0x67, 0),
        "F12" => (0x6f, 0),
        "BrowserBack" => (0x21, FLAG_COMMAND),                 // ⌘[
        "BrowserForward" => (0x1e, FLAG_COMMAND),              // ⌘]
        "BrowserRefresh" => (0x0f, FLAG_COMMAND),              // ⌘R
        "BrowserHome" => (0x04, FLAG_COMMAND | FLAG_SHIFT),    // ⇧⌘H
        _ => return None,
    })
}

/// Play/pause for whatever is playing, like the key on a Mac keyboard: a "system defined"
/// NSEvent, sent down and then up.
fn media_key(key: i64) {
    type MakeEvent = unsafe extern "C" fn(Ref, Ref, u64, Point, u64, f64, i64, Ref, i16, i64, i64) -> Ref;
    type GetCg = unsafe extern "C" fn(Ref, Ref) -> Ref;
    unsafe {
        let pool = objc_autoreleasePoolPush();
        let make: MakeEvent = std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
        let get_cg: GetCg = std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
        let class = objc_getClass(c"NSEvent".as_ptr());
        let new = sel_registerName(
            c"otherEventWithType:location:modifierFlags:timestamp:windowNumber:context:subtype:data1:data2:".as_ptr(),
        );
        let cg = sel_registerName(c"CGEvent".as_ptr());
        if !class.is_null() {
            for state in [0xa, 0xb] {
                // Type 14 = system defined, subtype 8 = a media key; data1 = key and down/up.
                let ev = make(class, new, 14, Point { x: 0.0, y: 0.0 }, state << 8, 0.0, 0, null_mut(), 8, key << 16 | (state << 8) as i64, -1);
                if !ev.is_null() {
                    let e = get_cg(ev, cg); // owned by the NSEvent, so not released here
                    if !e.is_null() {
                        CGEventPost(HID_TAP, e);
                    }
                }
            }
        }
        objc_autoreleasePoolPop(pool);
    }
}

pub fn key_press(key: &str, shift: bool) {
    let mut chars = key.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        return match shift {
            true => c.to_uppercase().for_each(type_char),
            false => type_char(c),
        };
    }
    match (key, named_key(key)) {
        ("MediaPlayPause", _) => media_key(MEDIA_PLAY),
        (_, Some((code, flags))) => tap(code, flags | if shift { FLAG_SHIFT } else { 0 }),
        _ => eprintln!("[input] no Mac key for {key:?}"),
    }
}

pub fn type_text(text: &str) {
    text.chars().filter(|&c| c != '\r').for_each(type_char)
}

// ── Volume ──

fn osascript(script: &str) -> Option<String> {
    let out = Command::new("osascript").args(["-e", script]).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Parses "output volume:45, input volume:75, alert volume:100, output muted:false".
/// Outputs macOS can't set the volume of (some HDMI and USB ones) say "missing value".
fn parse_volume(s: &str) -> Option<VolumeState> {
    let field = |name: &str| s.split(", ").find_map(|f| f.trim().strip_prefix(name));
    let level: f64 = field("output volume:")?.parse().ok()?;
    Some(VolumeState {
        available: true,
        level: level.round().clamp(0.0, 100.0) as u8,
        muted: field("output muted:") == Some("true"),
    })
}

pub fn volume() -> VolumeState {
    osascript("get volume settings")
        .and_then(|s| parse_volume(&s))
        .unwrap_or(VolumeState {
            available: false,
            level: 0,
            muted: false,
        })
}

pub fn volume_set(p: f64) {
    osascript(&format!("set volume output volume {}", p.clamp(0.0, 100.0).round()));
}

pub fn volume_adjust(d: f64) {
    volume_set(volume().level as f64 + d)
}

pub fn volume_toggle_mute() {
    osascript("set volume output muted not (output muted of (get volume settings))");
}

// ── Power ──

pub fn sleep() {
    let _ = Command::new("pmset").arg("sleepnow").status();
}

/// The same as Apple menu › Shut Down. macOS asks once to let Nexi Click control System Events.
pub fn shutdown() {
    osascript("tell application \"System Events\" to shut down");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f64, y: f64, w: f64, h: f64) -> Rect {
        Rect {
            at: Point { x, y },
            size: Size { w, h },
        }
    }

    #[test]
    fn displays_and_volume() {
        // A 1440p main display with a 1080p one to its left, bottoms lined up.
        let main = rect(0.0, 0.0, 2560.0, 1440.0);
        let side = rect(-1920.0, 360.0, 1920.0, 1080.0);
        let (all, screens) = layout(&[main, side], main);
        assert_eq!(all, rect(-1920.0, 0.0, 4480.0, 1440.0));
        assert_eq!(
            screens,
            Screens {
                desktop: (4480.0, 1440.0),
                main: (1920.0, 0.0, 2560.0, 1440.0)
            }
        );
        // On a display: unchanged. Above the short one: dropped onto it. Past every edge: pinned.
        let p = |x, y| Point { x, y };
        assert_eq!(clamp_to(&[main, side], p(-100.0, 500.0)), p(-100.0, 500.0));
        assert_eq!(clamp_to(&[main, side], p(-1000.0, 100.0)), p(-1000.0, 360.0));
        assert_eq!(clamp_to(&[main, side], p(9000.0, -50.0)), p(2559.0, 0.0));

        assert_eq!(
            parse_volume("output volume:45, input volume:75, alert volume:100, output muted:false\n"),
            Some(VolumeState {
                available: true,
                level: 45,
                muted: false
            })
        );
        assert_eq!(
            parse_volume("output volume:100, input volume:50, alert volume:100, output muted:true").map(|v| v.muted),
            Some(true)
        );
        assert_eq!(
            parse_volume("output volume:missing value, input volume:missing value, alert volume:100, output muted:missing value"),
            None
        );
        assert_eq!(named_key("BrowserBack"), Some((0x21, FLAG_COMMAND)));
        assert_eq!(named_key("Nope"), None);
    }
}
