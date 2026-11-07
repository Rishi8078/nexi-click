//! OS integration: Windows, Linux and macOS are real targets; other OSes get a stub
//! that logs input, so the server can be developed anywhere.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VolumeState {
    pub available: bool,
    pub level: u8,
    pub muted: bool,
}

/// The whole desktop and the main screen, in the units absolute moves are spread over.
/// The phone's laser mode centers on the main screen and carries on across the others.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Screens {
    pub desktop: (f64, f64),
    /// x, y, width, height within the desktop.
    pub main: (f64, f64, f64, f64),
}

/// Callbacks from the tray menu.
#[cfg_attr(not(windows), allow(dead_code))]
pub struct UiHandlers {
    pub show: Box<dyn Fn() + Send + Sync>,
    pub reset: Box<dyn Fn() + Send + Sync>,
    pub quit: Box<dyn Fn() + Send + Sync>,
}

// `--cfg win_check` type-checks the Windows code on any OS (it is not linked or used there).
#[cfg(any(windows, win_check))]
#[cfg_attr(not(windows), allow(dead_code, unused_imports))]
mod windows;
#[cfg(windows)]
pub use self::windows::*;

#[cfg(not(windows))]
#[cfg_attr(any(target_os = "linux", target_os = "macos"), allow(dead_code))]
mod stub;
#[cfg(all(not(windows), not(target_os = "linux"), not(target_os = "macos")))]
pub use self::stub::*;

#[cfg(target_os = "linux")]
#[cfg_attr(mac_check, allow(dead_code, unused_imports))]
mod linux;
#[cfg(all(target_os = "linux", not(mac_check)))]
pub use self::linux::*;

// `--cfg mac_check` builds the app against the macOS code on any OS (it can't run there):
// RUSTFLAGS="--cfg mac_check" cargo check --target-dir target/mac_check
#[cfg(any(target_os = "macos", mac_check))]
mod macos;
#[cfg(any(target_os = "macos", mac_check))]
pub use self::macos::*;
