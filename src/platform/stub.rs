//! Non-Windows stand-in: logs input instead of injecting it.

use super::{Screens, UiHandlers, VolumeState};
use crate::protocol::Button;
use std::sync::Mutex;

static VOLUME: Mutex<VolumeState> = Mutex::new(VolumeState {
    available: true,
    level: 50,
    muted: false,
});

pub fn init() -> bool {
    eprintln!("[NexiClick] Input injection is Windows-only; logging input instead.");
    false
}
pub fn move_abs(x: f64, y: f64) {
    eprintln!("[input] move_abs {x:.3} {y:.3}");
}
pub fn screens() -> Option<Screens> {
    None
}
pub fn move_delta(dx: f64, dy: f64) {
    eprintln!("[input] move_delta {dx:.3} {dy:.3}");
}
pub fn button(b: Button, down: bool) {
    eprintln!("[input] button {b:?} {}", if down { "down" } else { "up" });
}
pub fn scroll(d: f64) {
    eprintln!("[input] scroll {d}");
}
pub fn key_press(key: &str, shift: bool) {
    eprintln!("[input] key {key:?} shift={shift}");
}
pub fn type_text(t: &str) {
    eprintln!("[input] text {t:?}");
}
pub fn volume() -> VolumeState {
    *VOLUME.lock().unwrap()
}
fn set(f: impl FnOnce(&mut VolumeState)) {
    let mut v = VOLUME.lock().unwrap();
    f(&mut v);
    eprintln!("[input] volume {} muted={}", v.level, v.muted);
}
pub fn volume_set(p: f64) {
    set(|v| v.level = p.round().clamp(0.0, 100.0) as u8)
}
pub fn volume_adjust(d: f64) {
    set(|v| v.level = (v.level as f64 + d).round().clamp(0.0, 100.0) as u8)
}
pub fn volume_toggle_mute() {
    set(|v| v.muted = !v.muted)
}
pub fn sleep() {
    eprintln!("[input] sleep");
}
pub fn shutdown() {
    eprintln!("[input] shutdown");
}
pub fn open_url(url: &str) {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let _ = std::process::Command::new(opener).arg(url).spawn();
}
pub fn run_ui(_h: UiHandlers) {
    loop {
        std::thread::park();
    }
}
pub fn remove_tray() {}
