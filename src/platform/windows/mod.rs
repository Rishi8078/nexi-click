mod audio;
mod input;
mod system;
mod tray;

pub use audio::{volume, volume_adjust, volume_set, volume_toggle_mute};
pub use input::{button, key_press, move_abs, move_delta, screens, scroll, type_text};
pub use system::{open_url, shutdown, sleep};
pub use tray::{remove_tray, run_ui};

pub fn init() -> bool {
    audio::start();
    input::init()
}
