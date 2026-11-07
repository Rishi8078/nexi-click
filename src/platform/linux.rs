//! Linux: a virtual uinput mouse+keyboard (works on X11 and Wayland),
//! PipeWire volume via `wpctl`, power via `systemctl`.
//! Needs write access to /dev/uinput (e.g. be in the `input` group).

use super::{Screens, VolumeState};
use crate::protocol::Button;
use std::{fs::File, io::Write, os::fd::AsRawFd, process::Command, sync::Mutex, time::Duration};

pub use super::stub::{open_url, remove_tray, run_ui};

/// Full-width swipe = this many screen widths (before the compositor's pointer acceleration).
/// Override with NEXI_CLICK_MOUSE_SPEED.
const DELTA_SENSITIVITY: f64 = 1.8;

const EV_SYN: u16 = 0;
const EV_KEY: u16 = 1;
const EV_REL: u16 = 2;
const EV_ABS: u16 = 3;
const REL_X: u16 = 0;
const REL_Y: u16 = 1;
const REL_WHEEL: u16 = 8;
const REL_WHEEL_HI_RES: u16 = 11;
const ABS_X: u16 = 0;
const ABS_Y: u16 = 1;
/// Absolute axis range, as on a VM's USB tablet; the compositor scales it to the screen.
const ABS_MAX: i32 = 32767;
const BTN_LEFT: u16 = 0x110;
const BTN_RIGHT: u16 = 0x111;
const BTN_MIDDLE: u16 = 0x112;
const KEY_LEFTSHIFT: u16 = 42;
const KEY_ENTER: u16 = 28;

// <linux/uinput.h> ioctls (asm-generic encoding: x86, arm, riscv).
const UI_DEV_CREATE: u64 = 0x5501;
const UI_DEV_SETUP: u64 = 0x405c_5503;
const UI_SET_EVBIT: u64 = 0x4004_5564;
const UI_SET_KEYBIT: u64 = 0x4004_5565;
const UI_SET_RELBIT: u64 = 0x4004_5566;
const UI_SET_ABSBIT: u64 = 0x4004_5567;
const UI_ABS_SETUP: u64 = 0x401c_5504;

#[repr(C)]
struct UinputSetup {
    bustype: u16,
    vendor: u16,
    product: u16,
    version: u16,
    name: [u8; 80],
    ff_effects_max: u32,
}

#[repr(C)]
struct UinputAbsSetup {
    code: u16,
    /// struct input_absinfo: value, minimum, maximum, fuzz, flat, resolution.
    absinfo: [i32; 6],
}

#[repr(C)]
struct InputEvent {
    time: libc::timeval,
    kind: u16,
    code: u16,
    value: i32,
}

struct Dev {
    file: File,
    /// The laser pointer: absolute axes, which the relative mouse above can't also have.
    abs: Option<File>,
    screen: (f64, f64),
    speed: f64,
    /// Sub-pixel / sub-notch remainders so slow swipes still move.
    rem: (f64, f64),
    wheel_rem: i32,
}

static DEV: Mutex<Option<Dev>> = Mutex::new(None);

impl Dev {
    fn open() -> std::io::Result<Dev> {
        let file = create(b"Nexi Click", |io| {
            for ev in [EV_KEY, EV_REL, EV_SYN] {
                io(UI_SET_EVBIT, ev as _)?;
            }
            for k in (1..256).chain([BTN_LEFT, BTN_RIGHT, BTN_MIDDLE]) {
                io(UI_SET_KEYBIT, k as _)?;
            }
            for r in [REL_X, REL_Y, REL_WHEEL, REL_WHEEL_HI_RES] {
                io(UI_SET_RELBIT, r as _)?;
            }
            Ok(())
        })?;
        // Absolute axes plus mouse buttons, so udev and libinput take it for an absolute mouse
        // (like a VM's USB tablet). Clicks still come from the main device.
        let abs = create(b"Nexi Click Pointer", |io| {
            for ev in [EV_KEY, EV_ABS, EV_SYN] {
                io(UI_SET_EVBIT, ev as _)?;
            }
            for k in [BTN_LEFT, BTN_RIGHT, BTN_MIDDLE] {
                io(UI_SET_KEYBIT, k as _)?;
            }
            for code in [ABS_X, ABS_Y] {
                io(UI_SET_ABSBIT, code as _)?;
                let setup = UinputAbsSetup {
                    code,
                    absinfo: [0, 0, ABS_MAX, 0, 0, 0],
                };
                io(UI_ABS_SETUP, &setup as *const _ as _)?;
            }
            Ok(())
        })
        .map_err(|e| eprintln!("[NexiClick] No laser pointer device ({e}); laser mode can't move the cursor."))
        .ok();
        // Give the compositor a moment to pick up the new devices, or the first events are lost.
        std::thread::sleep(Duration::from_millis(300));
        let speed = std::env::var("NEXI_CLICK_MOUSE_SPEED")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(DELTA_SENSITIVITY);
        Ok(Dev {
            file,
            abs,
            screen: screen_size(),
            speed,
            rem: (0.0, 0.0),
            wheel_rem: 0,
        })
    }

    fn emit(&mut self, events: &[(u16, u16, i32)]) {
        write_events(&mut self.file, events)
    }

    /// Press and release, each in its own report so apps see two separate events.
    fn tap(&mut self, code: u16, shift: bool) {
        if shift {
            self.emit(&[(EV_KEY, KEY_LEFTSHIFT, 1)]);
        }
        self.emit(&[(EV_KEY, code, 1)]);
        self.emit(&[(EV_KEY, code, 0)]);
        if shift {
            self.emit(&[(EV_KEY, KEY_LEFTSHIFT, 0)]);
        }
    }
}

type Ioctl<'a> = &'a dyn Fn(u64, libc::c_ulong) -> std::io::Result<()>;

/// A new uinput device; `caps` declares what it can send, through the ioctl helper it's given.
fn create(name: &[u8], caps: impl FnOnce(Ioctl) -> std::io::Result<()>) -> std::io::Result<File> {
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open("/dev/uinput")?;
    let fd = file.as_raw_fd();
    let io = |req: u64, arg: libc::c_ulong| {
        if unsafe { libc::ioctl(fd, req as _, arg) } < 0 {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(())
        }
    };
    caps(&io)?;
    let mut setup = UinputSetup {
        bustype: 0x06,
        vendor: 0x4c54,
        product: 0x5256,
        version: 1,
        name: [0; 80],
        ff_effects_max: 0,
    };
    setup.name[..name.len()].copy_from_slice(name);
    io(UI_DEV_SETUP, &setup as *const _ as _)?;
    io(UI_DEV_CREATE, 0)?;
    Ok(file)
}

/// One report: the events, then a sync.
fn write_events(file: &mut File, events: &[(u16, u16, i32)]) {
    let mut buf = Vec::with_capacity((events.len() + 1) * size_of::<InputEvent>());
    for &(kind, code, value) in events.iter().chain([&(EV_SYN, 0, 0)]) {
        let ev = InputEvent {
            time: libc::timeval {
                tv_sec: 0,
                tv_usec: 0,
            },
            kind,
            code,
            value,
        };
        let bytes = unsafe {
            std::slice::from_raw_parts(&ev as *const _ as *const u8, size_of::<InputEvent>())
        };
        buf.extend_from_slice(bytes);
    }
    if let Err(e) = file.write_all(&buf) {
        eprintln!("[input] uinput write failed: {e}");
    }
}

fn with_dev(f: impl FnOnce(&mut Dev)) {
    if let Some(d) = DEV.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        f(d)
    }
}

/// First connected display's preferred mode; DRM sysfs needs no X/Wayland connection.
// ponytail: first monitor only; multi-monitor setups get slightly slower swipes.
fn screen_size() -> (f64, f64) {
    let modes = std::fs::read_dir("/sys/class/drm")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let first = std::fs::read_to_string(e.path().join("modes"))
                .ok()?
                .lines()
                .next()?
                .to_owned();
            let (w, h) = first.split_once('x')?;
            Some((
                w.parse().ok()?,
                h.trim_end_matches(|c: char| !c.is_ascii_digit())
                    .parse()
                    .ok()?,
            ))
        });
    modes.into_iter().next().unwrap_or((1920.0, 1080.0))
}

pub fn init() -> bool {
    match Dev::open() {
        Ok(d) => {
            *DEV.lock().unwrap_or_else(|e| e.into_inner()) = Some(d);
            true
        }
        Err(e) => {
            eprintln!("[NexiClick] Cannot create virtual input device (/dev/uinput: {e}).");
            eprintln!("[NexiClick] Fix: sudo usermod -aG input $USER, then log out and back in.");
            false
        }
    }
}

/// The layout in logical pixels, which is what the compositor spreads absolute moves over.
/// `xrandr` reports it on X11 and, through XWayland, on Wayland desktops too.
// ponytail: read on each phone connect; without xrandr the laser assumes one 16:9 screen.
pub fn screens() -> Option<Screens> {
    let out = Command::new("xrandr").arg("--current").output().ok()?;
    parse_xrandr(&String::from_utf8_lossy(&out.stdout))
}

/// "Screen 0: minimum 16 x 16, current 5120 x 1440, ..." for the desktop, then the primary
/// monitor's "2560x1440+2560+0" (or the first connected monitor's, when none is primary).
fn parse_xrandr(out: &str) -> Option<Screens> {
    let current = out.lines().next()?.split(", current ").nth(1)?.split(',').next()?;
    let (w, h) = current.split_once(" x ")?;
    let desktop = (w.trim().parse().ok()?, h.trim().parse().ok()?);
    let geometry = |line: &str| -> Option<(f64, f64, f64, f64)> {
        let g = line.split_whitespace().find(|w| w.contains('x') && w.contains('+'))?;
        let (size, at) = g.split_once('+')?;
        let (w, h) = size.split_once('x')?;
        let (x, y) = at.split_once('+')?;
        Some((x.parse().ok()?, y.parse().ok()?, w.parse().ok()?, h.parse().ok()?))
    };
    let connected = || out.lines().filter(|l| l.contains(" connected "));
    let main = connected()
        .find(|l| l.contains(" connected primary "))
        .and_then(geometry)
        .or_else(|| connected().find_map(geometry))?;
    Some(Screens { desktop, main })
}

/// `x`, `y` from 0 to 1 across the whole desktop (the air mouse's laser mode).
pub fn move_abs(x: f64, y: f64) {
    let at = |v: f64| (v.clamp(0.0, 1.0) * ABS_MAX as f64).round() as i32;
    with_dev(|d| {
        if let Some(f) = d.abs.as_mut() {
            write_events(f, &[(EV_ABS, ABS_X, at(x)), (EV_ABS, ABS_Y, at(y))]);
        }
    })
}

pub fn move_delta(dx: f64, dy: f64) {
    with_dev(|d| {
        let fx = dx * d.screen.0 * d.speed + d.rem.0;
        let fy = dy * d.screen.1 * d.speed + d.rem.1;
        let (px, py) = (fx.trunc(), fy.trunc());
        d.rem = (fx - px, fy - py);
        if px != 0.0 || py != 0.0 {
            d.emit(&[(EV_REL, REL_X, px as i32), (EV_REL, REL_Y, py as i32)]);
        }
    })
}

pub fn button(b: Button, down: bool) {
    let code = match b {
        Button::Left => BTN_LEFT,
        Button::Right => BTN_RIGHT,
        Button::Middle => BTN_MIDDLE,
    };
    with_dev(|d| d.emit(&[(EV_KEY, code, down as i32)]))
}

/// `delta_y` is in wheel notches, positive = up (same as Windows WHEEL_DELTA units / 120).
pub fn scroll(delta_y: f64) {
    with_dev(|d| {
        let hi = (delta_y * 120.0).round().clamp(-30_000.0, 30_000.0) as i32;
        d.wheel_rem += hi;
        let notches = d.wheel_rem / 120;
        d.wheel_rem -= notches * 120;
        let mut ev = vec![(EV_REL, REL_WHEEL_HI_RES, hi)];
        if notches != 0 {
            ev.push((EV_REL, REL_WHEEL, notches));
        }
        d.emit(&ev);
    })
}

fn named_key(name: &str) -> Option<u16> {
    Some(match name {
        "Backspace" => 14,
        "Tab" => 15,
        "Enter" => 28,
        "Shift" => 42,
        "Control" => 29,
        "Alt" => 56,
        "Meta" => 125,
        "Pause" => 119,
        "CapsLock" => 58,
        "Escape" => 1,
        "Space" => 57,
        "PageUp" => 104,
        "PageDown" => 109,
        "End" => 107,
        "Home" => 102,
        "ArrowLeft" => 105,
        "ArrowUp" => 103,
        "ArrowRight" => 106,
        "ArrowDown" => 108,
        "PrintScreen" => 99,
        "Insert" => 110,
        "Delete" => 111,
        "KeyC" => 46,
        "KeyF" => 33,
        "KeyJ" => 36,
        "KeyL" => 38,
        "KeyM" => 50,
        "F1" => 59,
        "F2" => 60,
        "F3" => 61,
        "F4" => 62,
        "F5" => 63,
        "F6" => 64,
        "F7" => 65,
        "F8" => 66,
        "F9" => 67,
        "F10" => 68,
        "F11" => 87,
        "F12" => 88,
        "BrowserBack" => 158,
        "BrowserForward" => 159,
        "BrowserRefresh" => 173,
        "BrowserHome" => 172,
        "MediaPlayPause" => 164,
        "Comma" => 51,
        "Period" => 52,
        "NumLock" => 69,
        "ScrollLock" => 70,
        _ => return None,
    })
}

/// (keycode, shift) for a character on a US layout.
// ponytail: US layout only and ASCII only; other layouts type the wrong symbols.
// Upgrade path: query the compositor keymap (xkbcommon) or paste via wl-copy/xdotool.
fn char_key(c: char) -> Option<(u16, bool)> {
    const LETTERS: [u16; 26] = [
        30, 48, 46, 32, 18, 33, 34, 35, 23, 36, 37, 38, 50, 49, 24, 25, 16, 19, 31, 20, 22, 47, 17,
        45, 21, 44,
    ];
    const DIGITS: [u16; 10] = [11, 2, 3, 4, 5, 6, 7, 8, 9, 10];
    Some(match c {
        'a'..='z' => (LETTERS[c as usize - 'a' as usize], false),
        'A'..='Z' => (LETTERS[c as usize - 'A' as usize], true),
        '0'..='9' => (DIGITS[c as usize - '0' as usize], false),
        ' ' => (57, false),
        '\t' => (15, false),
        '\n' => (KEY_ENTER, false),
        _ => {
            const SYMS: &[(char, char, u16)] = &[
                ('`', '~', 41),
                ('-', '_', 12),
                ('=', '+', 13),
                ('[', '{', 26),
                (']', '}', 27),
                ('\\', '|', 43),
                (';', ':', 39),
                ('\'', '"', 40),
                (',', '<', 51),
                ('.', '>', 52),
                ('/', '?', 53),
                ('1', '!', 2),
                ('2', '@', 3),
                ('3', '#', 4),
                ('4', '$', 5),
                ('5', '%', 6),
                ('6', '^', 7),
                ('7', '&', 8),
                ('8', '*', 9),
                ('9', '(', 10),
                ('0', ')', 11),
            ];
            let &(plain, _, code) = SYMS.iter().find(|s| s.0 == c || s.1 == c)?;
            (code, plain != c)
        }
    })
}

pub fn key_press(key: &str, shift: bool) {
    let mut chars = key.chars();
    let k = match (chars.next(), chars.next()) {
        (Some(c), None) => char_key(c).map(|(k, s)| (k, s || shift)),
        _ => named_key(key).map(|k| (k, shift)),
    };
    match k {
        Some((code, shift)) => with_dev(|d| d.tap(code, shift)),
        None => eprintln!("[input] no Linux key for {key:?}"),
    }
}

pub fn type_text(text: &str) {
    with_dev(|d| {
        for c in text.chars().filter(|&c| c != '\r') {
            match char_key(c) {
                Some((code, shift)) => d.tap(code, shift),
                None => eprintln!("[input] can't type {c:?} (US-ASCII only)"),
            }
        }
    })
}

// ── Volume (PipeWire / WirePlumber) ──

const SINK: &str = "@DEFAULT_AUDIO_SINK@";

fn wpctl(args: &[&str]) -> Option<String> {
    let out = Command::new("wpctl").args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Parses `Volume: 0.45 [MUTED]`.
fn parse_volume(s: &str) -> Option<VolumeState> {
    let level: f64 = s
        .strip_prefix("Volume:")?
        .split_whitespace()
        .next()?
        .parse()
        .ok()?;
    Some(VolumeState {
        available: true,
        level: (level * 100.0).round().clamp(0.0, 100.0) as u8,
        muted: s.contains("[MUTED]"),
    })
}

pub fn volume() -> VolumeState {
    wpctl(&["get-volume", SINK])
        .and_then(|s| parse_volume(s.trim()))
        .unwrap_or(VolumeState {
            available: false,
            level: 0,
            muted: false,
        })
}

pub fn volume_set(p: f64) {
    let v = format!("{:.2}", p.clamp(0.0, 100.0) / 100.0);
    wpctl(&["set-volume", SINK, &v]);
}

pub fn volume_adjust(d: f64) {
    volume_set(volume().level as f64 + d)
}

pub fn volume_toggle_mute() {
    wpctl(&["set-mute", SINK, "toggle"]);
}

// ── Power ──

pub fn sleep() {
    let _ = Command::new("systemctl").arg("suspend").status();
}

pub fn shutdown() {
    let _ = Command::new("systemctl").arg("poweroff").status();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_and_volume() {
        assert_eq!(char_key('a'), Some((30, false)));
        assert_eq!(char_key('Z'), Some((44, true)));
        assert_eq!(char_key('0'), Some((11, false)));
        assert_eq!(char_key(')'), Some((11, true)));
        assert_eq!(char_key('?'), Some((53, true)));
        assert_eq!(char_key('/'), Some((53, false)));
        assert_eq!(char_key('é'), None);
        assert_eq!(
            parse_volume("Volume: 0.45 [MUTED]"),
            Some(VolumeState {
                available: true,
                level: 45,
                muted: true
            })
        );
        assert_eq!(
            parse_volume("Volume: 1.00"),
            Some(VolumeState {
                available: true,
                level: 100,
                muted: false
            })
        );
        assert_eq!(
            size_of::<InputEvent>(),
            if cfg!(target_pointer_width = "64") {
                24
            } else {
                16
            }
        );
        assert_eq!(size_of::<UinputSetup>(), 92);
        // _IOW puts the argument's size in bits 16..30; a struct of another size breaks the ioctl.
        let size = |req: u64| (req >> 16 & 0x3fff) as usize;
        assert_eq!(size(UI_DEV_SETUP), size_of::<UinputSetup>());
        assert_eq!(size(UI_ABS_SETUP), size_of::<UinputAbsSetup>());
    }

    #[test]
    fn xrandr_layout() {
        let two = "Screen 0: minimum 16 x 16, current 5120 x 1440, maximum 32767 x 32767\n\
            DP-1 connected 2560x1440+0+0 (normal left inverted right x axis y axis) 600mm x 340mm\n\
            HDMI-1 connected primary 2560x1440+2560+0 (normal left inverted right x axis y axis) 600mm x 340mm\n\
            DP-2 disconnected (normal left inverted right x axis y axis)\n";
        assert_eq!(
            parse_xrandr(two),
            Some(Screens {
                desktop: (5120.0, 1440.0),
                main: (2560.0, 0.0, 2560.0, 1440.0)
            })
        );
        let no_primary = "Screen 0: minimum 8 x 8, current 1920 x 1080, maximum 16384 x 16384\n\
            eDP-1 connected 1920x1080+0+0 (normal) 344mm x 194mm\n";
        assert_eq!(parse_xrandr(no_primary).map(|s| s.main), Some((0.0, 0.0, 1920.0, 1080.0)));
        assert_eq!(parse_xrandr("Can't open display"), None);
    }
}
