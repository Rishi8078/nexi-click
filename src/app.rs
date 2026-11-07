//! Shared application state and input routing.

use crate::{
    lan::{self, LanInfo},
    pairing::Pairing,
    platform,
    protocol::Msg,
};
use serde_json::{json, Value};
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    mpsc::Sender,
    Arc, Mutex, MutexGuard,
};

pub enum Out {
    Text(String),
    Close(u16, &'static str),
}

pub struct Client {
    pub id: u64,
    pub authed: AtomicBool,
    pub outbox: Mutex<Sender<Out>>,
}

impl Client {
    pub fn send(&self, out: Out) {
        if let Ok(tx) = self.outbox.lock() {
            let _ = tx.send(out);
        }
    }
}

pub struct App {
    pub port: u16,
    pub system_available: bool,
    pub pairing: Mutex<Pairing>,
    pub lan: Mutex<LanInfo>,
    pub clients: Mutex<Vec<Arc<Client>>>,
    pub cursor_visible: AtomicBool,
    next_id: AtomicU64,
}

/// Lock, recovering from poisoning (one panicked connection must not take the app down).
pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// `{"available":true,"level":45,"muted":false}`
pub fn volume_value() -> Value {
    let v = platform::volume();
    json!({ "available": v.available, "level": v.level, "muted": v.muted })
}

/// The display layout the air mouse's laser mode aims across:
/// `{"desktop":[w,h],"main":[x,y,w,h]}`, or None when the OS can't say.
pub fn screens_value() -> Option<Value> {
    let s = platform::screens()?;
    let (x, y, w, h) = s.main;
    Some(json!({ "desktop": [s.desktop.0, s.desktop.1], "main": [x, y, w, h] }))
}

impl App {
    pub fn new(port: u16, system_available: bool, pairing: Pairing, lan: LanInfo) -> Self {
        App {
            port,
            system_available,
            pairing: Mutex::new(pairing),
            lan: Mutex::new(lan),
            clients: Mutex::new(Vec::new()),
            cursor_visible: AtomicBool::new(true),
            next_id: AtomicU64::new(1),
        }
    }

    /// Plain http on purpose: it opens without a certificate warning, and the page
    /// switches itself to https once the phone trusts this PC's CA.
    pub fn controller_url(&self) -> String {
        format!("http://{}:{}", lock(&self.lan).address, self.port)
    }

    pub fn pairing_url(&self) -> String {
        format!(
            "{}/?pairCode={}",
            self.controller_url(),
            lock(&self.pairing).code()
        )
    }

    pub fn host_url(&self) -> String {
        format!("http://127.0.0.1:{}/host", self.port)
    }

    pub fn register(&self, outbox: Sender<Out>) -> Arc<Client> {
        let c = Arc::new(Client {
            id: self.next_id.fetch_add(1, Ordering::Relaxed),
            authed: AtomicBool::new(false),
            outbox: Mutex::new(outbox),
        });
        lock(&self.clients).push(c.clone());
        c
    }

    pub fn unregister(&self, id: u64) {
        lock(&self.clients).retain(|c| c.id != id);
    }

    pub fn authed_count(&self) -> usize {
        lock(&self.clients)
            .iter()
            .filter(|c| c.authed.load(Ordering::Relaxed))
            .count()
    }

    pub fn broadcast(&self, text: &str) {
        for c in lock(&self.clients)
            .iter()
            .filter(|c| c.authed.load(Ordering::Relaxed))
        {
            c.send(Out::Text(text.to_owned()));
        }
    }

    /// New pairing code; every phone is disconnected and must pair again.
    pub fn reset_pairing(&self) {
        lock(&self.pairing).reset();
        for c in lock(&self.clients).iter() {
            c.send(Out::Close(4009, "Pairing reset"));
        }
        eprintln!(
            "[NexiClick] Pairing reset. New code: {}",
            lock(&self.pairing).code()
        );
    }

    pub fn state_json(&self) -> Value {
        let pairing = lock(&self.pairing);
        json!({
            "appMode": "remote_control",
            "clientCount": self.authed_count(),
            "controllerUrl": self.controller_url(),
            "hasTrustedSession": pairing.has_sessions(),
            "inputMode": "system",
            "pairingUrl": format!("{}/?pairCode={}", self.controller_url(), pairing.code()),
            "pairCode": pairing.code(),
            "systemModeAvailable": self.system_available,
        })
    }

    pub fn volume_json(&self) -> String {
        json!({ "type": "volume_state", "state": volume_value() }).to_string()
    }

    pub fn set_network(&self, manual: Option<&str>) -> Result<(), &'static str> {
        let next = lan::resolve(manual);
        if manual.is_some() && !next.manual {
            return Err("That network adapter is no longer available.");
        }
        *lock(&self.lan) = next;
        Ok(())
    }

    /// Re-check adapters periodically (Wi-Fi switch, DHCP renew, VPN up/down).
    pub fn refresh_network(&self) {
        let current = lock(&self.lan).clone();
        let mut next = lan::resolve(current.manual.then_some(current.address.as_str()));
        if current.manual && !next.manual {
            next = lan::resolve(None);
        }
        if next != current {
            eprintln!(
                "[NexiClick] Network changed: controller now at http://{}:{}",
                next.address, self.port
            );
            *lock(&self.lan) = next;
        }
    }

    pub fn route(&self, msg: &Msg) {
        match *msg {
            Msg::MouseMove { .. }
            | Msg::MouseMoveDelta { .. }
            | Msg::MouseDown(_)
            | Msg::MouseUp(_)
            | Msg::Click(_)
            | Msg::Scroll(_) => pacer::push(msg.clone()),
            Msg::Key(ref k) => platform::key_press(k, false),
            Msg::Text(ref t) => platform::type_text(t),
            Msg::Shortcut(s) => {
                let (key, shift) = s.key();
                platform::key_press(key, shift);
            }
            Msg::VolumeSet(p) => platform::volume_set(p),
            Msg::VolumeAdjust(d) => platform::volume_adjust(d),
            Msg::VolumeMuteToggle => platform::volume_toggle_mute(),
            Msg::SystemSleep => platform::sleep(),
            Msg::SystemShutdown => platform::shutdown(),
            Msg::CursorVisibility(v) => self.cursor_visible.store(v, Ordering::Relaxed),
            Msg::InputMode => self.broadcast(r#"{"mode":"system","type":"input_mode_changed"}"#),
            Msg::Auth { .. } | Msg::Navigate | Msg::ElevationRequest => {}
        }
    }
}

/// Pointer input, replayed at the phone's frame rate.
///
/// Phones on Wi-Fi doze between access-point beacons (~102 ms), so about 100 ms of moves
/// can arrive in one burst. Applying a burst at once is a visible jump; spacing its moves
/// one frame apart turns it back into motion. Moves that arrive evenly find the queue empty
/// and pass straight through, so a good link gets no added delay. Buttons and scrolls share
/// the queue so a click never lands before the moves sent ahead of it.
mod pacer {
    use super::lock;
    use crate::{platform, protocol::Msg};
    use std::{
        collections::VecDeque,
        sync::{Condvar, Mutex, Once},
        time::{Duration, Instant},
    };

    // ponytail: fixed 60 Hz; phones sending faster just hit the catch-up rule below.
    const FRAME: Duration = Duration::from_millis(16);
    /// Past this backlog, replay at double speed so lag can't build up.
    const MAX_BACKLOG: usize = 8;

    static QUEUE: Mutex<VecDeque<Msg>> = Mutex::new(VecDeque::new());
    static WAKE: Condvar = Condvar::new();
    static START: Once = Once::new();

    pub fn push(m: Msg) {
        START.call_once(|| {
            std::thread::spawn(run);
        });
        lock(&QUEUE).push_back(m);
        WAKE.notify_one();
    }

    fn run() {
        let mut last_move: Option<Instant> = None;
        loop {
            let (msg, backlog) = {
                let mut q = lock(&QUEUE);
                loop {
                    if let Some(m) = q.pop_front() {
                        break (m, q.len());
                    }
                    q = WAKE.wait(q).unwrap_or_else(|e| e.into_inner());
                }
            };
            if let Msg::MouseMoveDelta { .. } | Msg::MouseMove { .. } = msg {
                let gap = if backlog > MAX_BACKLOG { FRAME / 2 } else { FRAME };
                if let Some(t) = last_move {
                    std::thread::sleep(gap.saturating_sub(t.elapsed()));
                }
                last_move = Some(Instant::now());
            }
            match msg {
                Msg::MouseMoveDelta { dx, dy } => platform::move_delta(dx, dy),
                Msg::MouseMove { x, y } => platform::move_abs(x, y),
                Msg::MouseDown(b) => platform::button(b, true),
                Msg::MouseUp(b) => platform::button(b, false),
                Msg::Click(b) => {
                    platform::button(b, true);
                    platform::button(b, false);
                }
                Msg::Scroll(d) => platform::scroll(d),
                _ => {}
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn burst_is_spread_out() {
            let start = Instant::now();
            for _ in 0..6 {
                push(Msg::MouseMoveDelta { dx: 0.0, dy: 0.0 });
            }
            while !lock(&QUEUE).is_empty() {
                std::thread::sleep(Duration::from_millis(1));
            }
            // 6 moves at once: the first goes now, the other 5 one frame apart.
            assert!(start.elapsed() >= FRAME * 4, "{:?}", start.elapsed());
        }
    }
}
