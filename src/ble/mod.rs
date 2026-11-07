//! Bluetooth LE, for pointing with an Apple Watch. watchOS lets apps use Bluetooth but not
//! WebSockets, and Wi-Fi requests are too slow for pointing, so the computer runs a small GATT
//! service the watch connects to (the way WatchPointer does). The watch writes the same frames
//! and messages as the WebSocket. Protocol: docs/apps.md.
//!
//! A watch signs in by answering a challenge with its session token (see `Pairing::resume_proof`),
//! so the token never goes over the air.

use crate::{
    app::{lock, screens_value, volume_value, App},
    protocol::{parse_binary, parse_value, Button, Msg},
};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as backend;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as backend;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use self::windows as backend;

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod backend {
    pub fn run(_: std::sync::Arc<super::Ble>) -> Result<(), String> {
        Err("not supported on this OS yet".into())
    }
}

/// The service and its characteristics. Must match the watch app.
pub const SERVICE: u128 = 0x88c2_0001_313a_4a28_a75b_456a_09ed_e48e;
/// Read: a fresh random challenge (16 bytes) for this watch.
pub const CHALLENGE: u128 = 0x88c2_0002_313a_4a28_a75b_456a_09ed_e48e;
/// Write (with or without response): one frame per write, a binary frame or a JSON message.
pub const INPUT: u128 = 0x88c2_0003_313a_4a28_a75b_456a_09ed_e48e;
/// Read and notify: `{"screens":…,"volume":…}`, once signed in.
pub const STATE: u128 = 0x88c2_0004_313a_4a28_a75b_456a_09ed_e48e;

/// Why a read or write was turned down; each backend maps it to its Bluetooth error.
#[derive(Debug, PartialEq)]
pub enum Refused {
    NotAuthorized,
    Invalid,
}

type Notify = Box<dyn Fn(Vec<u8>) + Send>;

#[derive(Default)]
struct Peer {
    /// The challenge from the last read; the next sign-in must answer it.
    challenge: Option<[u8; 16]>,
    authed: bool,
    /// Buttons this watch holds down, released if it goes away mid-drag.
    held: Vec<Button>,
}

pub struct Ble {
    app: Arc<App>,
    /// By Bluetooth peer: an address, or an identifier where the OS hides addresses.
    peers: Mutex<HashMap<String, Peer>>,
    /// Sends the state to subscribed watches. Set by the backend.
    notify: Mutex<Option<Notify>>,
}

pub fn start(app: Arc<App>) {
    if std::env::var_os("NEXI_CLICK_BLUETOOTH").is_some_and(|v| v == "0") {
        return;
    }
    let ble = Arc::new(Ble {
        app,
        peers: Mutex::default(),
        notify: Mutex::default(),
    });
    std::thread::spawn(move || {
        if let Err(e) = backend::run(ble) {
            eprintln!("[NexiClick] Bluetooth is off ({e}), so an Apple Watch can't point.");
        }
    });
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    let b = s.as_bytes();
    if !b.len().is_multiple_of(2) {
        return None;
    }
    b.chunks(2)
        .map(|p| u8::from_str_radix(std::str::from_utf8(p).ok()?, 16).ok())
        .collect()
}

impl Ble {
    /// A fresh challenge for this peer. It answers one sign-in, so a recorded answer can't be replayed.
    pub fn challenge(&self, peer: &str) -> Vec<u8> {
        let mut c = [0u8; 16];
        getrandom::fill(&mut c).expect("system random number generator");
        lock(&self.peers).entry(peer.to_owned()).or_default().challenge = Some(c);
        c.to_vec()
    }

    pub fn is_authed(&self, peer: &str) -> bool {
        lock(&self.peers).get(peer).is_some_and(|p| p.authed)
    }

    /// One write to the input characteristic: a sign-in, a JSON message or a binary frame.
    pub fn write(&self, peer: &str, data: &[u8]) -> Result<(), Refused> {
        let msg = if data.first() == Some(&b'{') {
            let v: Value = serde_json::from_slice(data).map_err(|_| Refused::Invalid)?;
            if v.get("type").and_then(Value::as_str) == Some("auth") {
                return self.sign_in(peer, v.get("proof").and_then(Value::as_str));
            }
            parse_value(&v).filter(|m| !matches!(m, Msg::Auth { .. }))
        } else {
            parse_binary(data)
        };
        let mut peers = lock(&self.peers);
        let p = peers
            .get_mut(peer)
            .filter(|p| p.authed)
            .ok_or(Refused::NotAuthorized)?;
        let msg = msg.ok_or(Refused::Invalid)?;
        match msg {
            Msg::MouseDown(b) if !p.held.contains(&b) => p.held.push(b),
            Msg::MouseUp(b) => p.held.retain(|&h| h != b),
            _ => {}
        }
        drop(peers);
        self.app.route(&msg);
        if msg.touches_volume() {
            if let Some(notify) = lock(&self.notify).as_ref() {
                notify(self.state_json());
            }
        }
        Ok(())
    }

    fn sign_in(&self, peer: &str, proof: Option<&str>) -> Result<(), Refused> {
        let mut peers = lock(&self.peers);
        let p = peers.entry(peer.to_owned()).or_default();
        let challenge = p.challenge.take().ok_or(Refused::NotAuthorized)?;
        let proof = proof.and_then(unhex).ok_or(Refused::Invalid)?;
        if !lock(&self.app.pairing).resume_proof(&challenge, &proof) {
            return Err(Refused::NotAuthorized);
        }
        if !p.authed {
            eprintln!("[NexiClick] Watch connected over Bluetooth ({peer})");
        }
        p.authed = true;
        Ok(())
    }

    /// The state characteristic: display layout and volume.
    pub fn state(&self, peer: &str) -> Result<Vec<u8>, Refused> {
        if !self.is_authed(peer) {
            return Err(Refused::NotAuthorized);
        }
        Ok(self.state_json())
    }

    fn state_json(&self) -> Vec<u8> {
        let mut v = json!({ "volume": volume_value() });
        if let Some(s) = screens_value() {
            v["screens"] = s;
        }
        v.to_string().into_bytes()
    }

    /// The peer's Bluetooth link closed. It must sign in again next time.
    pub fn disconnected(&self, peer: &str) {
        let Some(p) = lock(&self.peers).remove(peer) else {
            return;
        };
        for b in p.held {
            self.app.route(&Msg::MouseUp(b));
        }
        if p.authed {
            eprintln!("[NexiClick] Watch disconnected ({peer})");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{lan::LanInfo, pairing::Pairing};
    use std::sync::atomic::Ordering;

    #[test]
    fn sign_in_and_input() {
        let path = std::env::temp_dir().join(format!("nexi-ble-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let lan = LanInfo {
            address: "127.0.0.1".into(),
            addresses: Vec::new(),
            manual: false,
        };
        let app = Arc::new(App::new(6776, true, Pairing::load(Some(path.clone())), lan));
        let code = lock(&app.pairing).code().to_owned();
        let token = match lock(&app.pairing).try_pair("10.0.0.2".parse().unwrap(), Some(&code)) {
            crate::pairing::AuthResult::Ok { token } => token,
            _ => panic!("pairing failed"),
        };
        let ble = Ble {
            app: app.clone(),
            peers: Mutex::default(),
            notify: Mutex::default(),
        };
        let answer = |challenge: &[u8], token: &str| {
            let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, token.as_bytes());
            let hex: String = ring::hmac::sign(&key, challenge)
                .as_ref()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            format!(r#"{{"type":"auth","proof":"{hex}"}}"#).into_bytes()
        };
        let hide = br#"{"type":"cursor_visibility","visible":false}"#;
        let w = "watch";

        // Nothing works before signing in.
        assert_eq!(ble.write(w, hide), Err(Refused::NotAuthorized));
        assert_eq!(ble.state(w), Err(Refused::NotAuthorized));
        // A wrong token, then no challenge at all, then a replayed answer: all refused.
        let c = ble.challenge(w);
        assert_eq!(ble.write(w, &answer(&c, "not the token")), Err(Refused::NotAuthorized));
        assert_eq!(ble.write(w, &answer(&c, &token)), Err(Refused::NotAuthorized));
        let c = ble.challenge(w);
        let good = answer(&c, &token);
        assert_eq!(ble.write(w, &good), Ok(()));
        assert!(ble.is_authed(w));

        assert_eq!(ble.write(w, br#"{"type":"nope"}"#), Err(Refused::Invalid));
        assert_eq!(ble.write(w, hide), Ok(()));
        assert!(!app.cursor_visible.load(Ordering::Relaxed));
        assert!(serde_json::from_slice::<Value>(&ble.state(w).unwrap()).unwrap()["volume"].is_object());

        // A drag left hanging is released, and the next connection has to sign in again.
        let down = [0x03, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(ble.write(w, &down), Ok(()));
        assert_eq!(lock(&ble.peers)[w].held, vec![Button::Left]);
        ble.disconnected(w);
        assert!(!ble.is_authed(w));
        assert_eq!(ble.write(w, &good), Err(Refused::NotAuthorized));
        let _ = std::fs::remove_file(&path);
    }
}
