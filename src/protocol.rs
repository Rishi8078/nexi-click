//! Wire protocol between the phone UI (`web/controller.js`) and the PC.
//! Byte-for-byte compatible with the original TypeScript daemon.

use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Left,
    Middle,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shortcut {
    PlayPause,
    SeekBack,
    SeekForward,
    Fullscreen,
    Mute,
    Captions,
    SpeedUp,
    SpeedDown,
    GoHome,
    GoBack,
    GoForward,
    Reload,
}

impl Shortcut {
    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "play_pause" => Self::PlayPause,
            "seek_back" => Self::SeekBack,
            "seek_forward" => Self::SeekForward,
            "fullscreen" => Self::Fullscreen,
            "mute" => Self::Mute,
            "captions" => Self::Captions,
            "speed_up" => Self::SpeedUp,
            "speed_down" => Self::SpeedDown,
            "go_home" => Self::GoHome,
            "go_back" => Self::GoBack,
            "go_forward" => Self::GoForward,
            "reload" => Self::Reload,
            _ => return None,
        })
    }

    /// (key name, with shift) — same mapping as the original shortcut registry.
    pub fn key(self) -> (&'static str, bool) {
        match self {
            Self::PlayPause => ("MediaPlayPause", false),
            Self::SeekBack => ("KeyJ", false),
            Self::SeekForward => ("KeyL", false),
            Self::Fullscreen => ("KeyF", false),
            Self::Mute => ("KeyM", false),
            Self::Captions => ("KeyC", false),
            Self::SpeedUp => ("Period", true),
            Self::SpeedDown => ("Comma", true),
            Self::GoHome => ("BrowserHome", false),
            Self::GoBack => ("BrowserBack", false),
            Self::GoForward => ("BrowserForward", false),
            Self::Reload => ("BrowserRefresh", false),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Msg {
    Auth {
        pair_code: Option<String>,
        session_token: Option<String>,
    },
    MouseMove {
        x: f64,
        y: f64,
    },
    MouseMoveDelta {
        dx: f64,
        dy: f64,
    },
    MouseDown(Button),
    MouseUp(Button),
    Click(Button),
    Scroll(f64),
    Key(String),
    Text(String),
    Navigate,
    Shortcut(Shortcut),
    VolumeSet(f64),
    VolumeAdjust(f64),
    VolumeMuteToggle,
    SystemSleep,
    SystemShutdown,
    CursorVisibility(bool),
    InputMode,
    ElevationRequest,
}

impl Msg {
    pub fn touches_volume(&self) -> bool {
        matches!(
            self,
            Msg::VolumeSet(_) | Msg::VolumeAdjust(_) | Msg::VolumeMuteToggle
        )
    }
}

fn num(v: &Value, k: &str) -> Option<f64> {
    v.get(k)?.as_f64().filter(|n| n.is_finite())
}
fn norm(v: &Value, k: &str) -> Option<f64> {
    num(v, k).filter(|n| (0.0..=1.0).contains(n))
}
fn delta(v: &Value, k: &str) -> Option<f64> {
    num(v, k).filter(|n| (-2.0..=2.0).contains(n))
}
fn button(v: &Value) -> Option<Button> {
    match v.get("button") {
        None => Some(Button::Left),
        Some(b) => match b.as_str()? {
            "left" => Some(Button::Left),
            "middle" => Some(Button::Middle),
            "right" => Some(Button::Right),
            _ => None,
        },
    }
}
fn nonempty_str(v: &Value, k: &str) -> Option<String> {
    v.get(k)?
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// Parse a JSON text frame. Returns `None` for anything malformed.
pub fn parse_json(raw: &str) -> Option<Msg> {
    parse_value(&serde_json::from_str(raw).ok()?)
}

/// One message, already parsed as JSON (an item of an `/api/input` request).
pub fn parse_value(v: &Value) -> Option<Msg> {
    let ty = v.get("type")?.as_str()?;
    let pointer = |v: &Value| -> Option<Button> {
        norm(v, "x")?;
        norm(v, "y")?;
        button(v)
    };
    Some(match ty {
        "auth" => {
            let pair_code = v
                .get("pairCode")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let session_token = v
                .get("sessionToken")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            if pair_code.is_none() && session_token.is_none() {
                return None;
            }
            Msg::Auth {
                pair_code,
                session_token,
            }
        }
        "mouse_move" => Msg::MouseMove {
            x: norm(v, "x")?,
            y: norm(v, "y")?,
        },
        "mouse_move_delta" => Msg::MouseMoveDelta {
            dx: delta(v, "dx")?,
            dy: delta(v, "dy")?,
        },
        "mouse_down" => Msg::MouseDown(pointer(v)?),
        "mouse_up" => Msg::MouseUp(pointer(v)?),
        "click" => Msg::Click(pointer(v)?),
        "scroll" => Msg::Scroll(num(v, "deltaY")?),
        "key" => Msg::Key(nonempty_str(v, "key").filter(|k| !k.trim().is_empty())?),
        "text" => Msg::Text(nonempty_str(v, "text")?),
        "navigate" => {
            nonempty_str(v, "url").filter(|u| !u.trim().is_empty())?;
            Msg::Navigate
        }
        "shortcut" => Msg::Shortcut(Shortcut::parse(v.get("action")?.as_str()?)?),
        "volume_set" => Msg::VolumeSet(num(v, "percent")?.clamp(0.0, 100.0)),
        "volume_adjust" => Msg::VolumeAdjust(num(v, "delta")?.clamp(-100.0, 100.0)),
        "volume_mute_toggle" => Msg::VolumeMuteToggle,
        "system_sleep" => Msg::SystemSleep,
        "system_shutdown" => Msg::SystemShutdown,
        "cursor_visibility" => Msg::CursorVisibility(v.get("visible")?.as_bool()?),
        "input_mode" => match v.get("mode")?.as_str()? {
            "app" | "system" => Msg::InputMode,
            _ => return None,
        },
        "elevation_request" => Msg::ElevationRequest,
        _ => return None,
    })
}

fn f32_at(d: &[u8], i: usize) -> Option<f64> {
    let b: [u8; 4] = d.get(i..i + 4)?.try_into().ok()?;
    Some(f32::from_le_bytes(b) as f64).filter(|n| n.is_finite())
}

/// Parse a binary frame: 1 tag byte, then little-endian f32s (pointer events carry a button byte first).
pub fn parse_binary(d: &[u8]) -> Option<Msg> {
    let btn = |i: usize| match d.get(i)? {
        0 => Some(Button::Left),
        1 => Some(Button::Middle),
        2 => Some(Button::Right),
        _ => None,
    };
    let pointer = || -> Option<Button> {
        let b = btn(1)?;
        f32_at(d, 2)?;
        f32_at(d, 6)?;
        Some(b)
    };
    Some(match *d.first()? {
        0x01 => Msg::MouseMoveDelta {
            dx: f32_at(d, 1)?,
            dy: f32_at(d, 5)?,
        },
        0x02 => Msg::MouseMove {
            x: f32_at(d, 1)?,
            y: f32_at(d, 5)?,
        },
        0x03 => Msg::MouseDown(pointer()?),
        0x04 => Msg::MouseUp(pointer()?),
        0x05 => Msg::Scroll(f32_at(d, 1)?),
        0x06 => Msg::Click(pointer()?),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_messages() {
        assert_eq!(
            parse_json(r#"{"type":"mouse_move","x":0.5,"y":1}"#),
            Some(Msg::MouseMove { x: 0.5, y: 1.0 })
        );
        assert_eq!(parse_json(r#"{"type":"mouse_move","x":1.5,"y":1}"#), None);
        assert_eq!(
            parse_json(r#"{"type":"click","x":0,"y":0,"button":"right"}"#),
            Some(Msg::Click(Button::Right))
        );
        assert_eq!(
            parse_json(r#"{"type":"click","x":0,"y":0,"button":"thumb"}"#),
            None
        );
        assert_eq!(
            parse_json(r#"{"type":"mouse_move_delta","dx":3,"dy":0}"#),
            None
        );
        assert_eq!(parse_json(r#"{"type":"key","key":"   "}"#), None);
        assert_eq!(
            parse_json(r#"{"type":"text","text":"hé😀"}"#),
            Some(Msg::Text("hé😀".into()))
        );
        assert_eq!(
            parse_json(r#"{"type":"volume_set","percent":140}"#),
            Some(Msg::VolumeSet(100.0))
        );
        assert_eq!(
            parse_json(r#"{"type":"shortcut","action":"speed_up"}"#),
            Some(Msg::Shortcut(Shortcut::SpeedUp))
        );
        assert_eq!(parse_json(r#"{"type":"shortcut","action":"rm -rf"}"#), None);
        assert_eq!(parse_json(r#"{"type":"auth"}"#), None);
        assert_eq!(
            parse_json(r#"{"type":"auth","pairCode":"123456"}"#),
            Some(Msg::Auth {
                pair_code: Some("123456".into()),
                session_token: None
            })
        );
        assert_eq!(parse_json("not json"), None);
        assert_eq!(parse_json(r#"{"type":"nope"}"#), None);
    }

    #[test]
    fn binary_messages() {
        let mut d = vec![0x01];
        d.extend(0.25f32.to_le_bytes());
        d.extend((-0.5f32).to_le_bytes());
        assert_eq!(
            parse_binary(&d),
            Some(Msg::MouseMoveDelta { dx: 0.25, dy: -0.5 })
        );
        let mut c = vec![0x06, 2];
        c.extend(0.1f32.to_le_bytes());
        c.extend(0.2f32.to_le_bytes());
        assert_eq!(parse_binary(&c), Some(Msg::Click(Button::Right)));
        assert_eq!(parse_binary(&c[..9]), None);
        let mut nan = vec![0x05];
        nan.extend(f32::NAN.to_le_bytes());
        assert_eq!(parse_binary(&nan), None);
        assert_eq!(parse_binary(&[0x09, 0, 0, 0, 0]), None);
        assert_eq!(parse_binary(&[]), None);
    }
}
