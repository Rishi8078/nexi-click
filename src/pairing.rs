//! Pairing code and trusted phone sessions.
//!
//! Hardened compared with the original daemon:
//! - the pairing code is random (not derived from hostname + username) and can be reset,
//! - session tokens are 256-bit random values (not timestamp + 6 digits),
//! - failed pairing attempts are limited per IP *across reconnects*, plus a global cap,
//! - trusted sessions persist across restarts, so paired phones reconnect silently.

use serde_json::{json, Value};
use std::{
    collections::HashMap,
    fs,
    net::IpAddr,
    path::PathBuf,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const MAX_FAILS_PER_IP: u32 = 5;
const IP_LOCKOUT: Duration = Duration::from_secs(5 * 60);
const GLOBAL_WINDOW: Duration = Duration::from_secs(10 * 60);
const GLOBAL_MAX_FAILS: usize = 30;
const SESSION_MAX_IDLE_SECS: u64 = 30 * 24 * 3600;

pub enum AuthResult {
    Ok { token: String },
    Rejected,
    LockedOut,
}

struct IpFails {
    count: u32,
    until: Option<Instant>,
}

pub struct Pairing {
    code: String,
    sessions: HashMap<String, u64>, // token -> last seen (unix secs)
    ip_fails: HashMap<IpAddr, IpFails>,
    global_fails: Vec<Instant>,
    path: Option<PathBuf>,
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn random_bytes<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    getrandom::fill(&mut b).expect("OS random number generator unavailable");
    b
}

fn new_code() -> String {
    // Rejection sampling for an unbiased 6-digit code.
    loop {
        let n = u32::from_le_bytes(random_bytes::<4>());
        if n < u32::MAX - (u32::MAX % 900_000) {
            return (100_000 + n % 900_000).to_string();
        }
    }
}

fn new_token() -> String {
    random_bytes::<32>()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn ct_eq(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

pub fn state_path() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("NEXI_CLICK_STATE") {
        return Some(PathBuf::from(p));
    }
    let base = if cfg!(windows) {
        std::env::var_os("APPDATA").map(|d| PathBuf::from(d).join("Nexi Click"))
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
            .map(|d| d.join("nexi-click"))
    };
    base.map(|d| d.join("state.json"))
}

impl Pairing {
    pub fn load(path: Option<PathBuf>) -> Self {
        let saved: Value = path
            .as_ref()
            .and_then(|p| fs::read_to_string(p).ok())
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or(Value::Null);
        let code = saved
            .get("pairCode")
            .and_then(Value::as_str)
            .filter(|c| c.len() == 6 && c.bytes().all(|b| b.is_ascii_digit()))
            .map(str::to_owned);
        let cutoff = now_secs().saturating_sub(SESSION_MAX_IDLE_SECS);
        let sessions = saved
            .get("sessions")
            .and_then(Value::as_object)
            .map(|m| {
                m.iter()
                    .filter_map(|(t, seen)| Some((t.clone(), seen.as_u64()?)))
                    .filter(|(t, seen)| t.len() == 64 && *seen >= cutoff)
                    .collect()
            })
            .unwrap_or_default();
        let fresh = code.is_none();
        let p = Pairing {
            code: code.unwrap_or_else(new_code),
            sessions,
            ip_fails: HashMap::new(),
            global_fails: Vec::new(),
            path,
        };
        if fresh {
            p.save();
        }
        p
    }

    pub fn code(&self) -> &str {
        &self.code
    }

    pub fn has_sessions(&self) -> bool {
        !self.sessions.is_empty()
    }

    /// New code and forget every paired phone.
    pub fn reset(&mut self) {
        self.code = new_code();
        self.sessions.clear();
        self.save();
    }

    pub fn resume(&mut self, token: &str) -> bool {
        let found = self.sessions.keys().find(|t| ct_eq(t, token)).cloned();
        match found {
            Some(t) => {
                // Last use, for expiry. Saved at most once a minute: an app sending one request
                // per button press (the watch) shouldn't rewrite the file every time.
                let now = now_secs();
                if self.sessions.insert(t, now).is_none_or(|last| now.saturating_sub(last) >= 60) {
                    self.save();
                }
                true
            }
            None => false,
        }
    }

    /// `resume` for Bluetooth: the watch proves it holds a token by answering a fresh challenge
    /// with HMAC-SHA256(token, challenge), so the token itself never goes over the air.
    pub fn resume_proof(&mut self, challenge: &[u8], proof: &[u8]) -> bool {
        use ring::hmac;
        let answers = |t: &&String| {
            let key = hmac::Key::new(hmac::HMAC_SHA256, t.as_bytes());
            hmac::verify(&key, challenge, proof).is_ok()
        };
        let found = self.sessions.keys().find(answers).cloned();
        found.is_some_and(|t| self.resume(&t))
    }

    pub fn is_locked(&mut self, ip: IpAddr) -> bool {
        let now = Instant::now();
        self.global_fails
            .retain(|t| now.duration_since(*t) < GLOBAL_WINDOW);
        if self.global_fails.len() >= GLOBAL_MAX_FAILS {
            return true;
        }
        match self.ip_fails.get_mut(&ip) {
            Some(f) => match f.until {
                Some(until) if now < until => true,
                Some(_) => {
                    self.ip_fails.remove(&ip);
                    false
                }
                None => false,
            },
            None => false,
        }
    }

    pub fn try_pair(&mut self, ip: IpAddr, code: Option<&str>) -> AuthResult {
        if self.is_locked(ip) {
            return AuthResult::LockedOut;
        }
        if code.is_some_and(|c| ct_eq(c.trim(), &self.code)) {
            self.ip_fails.remove(&ip);
            let token = new_token();
            self.sessions.insert(token.clone(), now_secs());
            self.save();
            return AuthResult::Ok { token };
        }
        let now = Instant::now();
        self.global_fails.push(now);
        let f = self.ip_fails.entry(ip).or_insert(IpFails {
            count: 0,
            until: None,
        });
        f.count += 1;
        if f.count >= MAX_FAILS_PER_IP {
            f.until = Some(now + IP_LOCKOUT);
            return AuthResult::LockedOut;
        }
        AuthResult::Rejected
    }

    fn save(&self) {
        let Some(path) = &self.path else { return };
        let sessions: serde_json::Map<String, Value> = self
            .sessions
            .iter()
            .map(|(t, s)| (t.clone(), json!(s)))
            .collect();
        let body = json!({ "pairCode": self.code, "sessions": sessions }).to_string();
        if let Some(dir) = path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        let tmp = path.with_extension("tmp");
        if fs::write(&tmp, body).is_ok() {
            let _ = fs::rename(&tmp, path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(n: u8) -> IpAddr {
        IpAddr::from([192, 168, 1, n])
    }

    #[test]
    fn code_shape_and_randomness() {
        let a = new_code();
        assert_eq!(a.len(), 6);
        assert!(a.bytes().all(|b| b.is_ascii_digit()));
        assert_eq!(new_token().len(), 64);
        assert_ne!(new_token(), new_token());
    }

    #[test]
    fn pair_resume_lockout_persist() {
        let path = std::env::temp_dir().join(format!("nexi-test-{}.json", std::process::id()));
        let _ = fs::remove_file(&path);
        let mut p = Pairing::load(Some(path.clone()));
        let code = p.code().to_owned();

        assert!(matches!(
            p.try_pair(ip(1), Some("000000")),
            AuthResult::Rejected
        ));
        let token = match p.try_pair(ip(1), Some(&code)) {
            AuthResult::Ok { token } => token,
            _ => panic!("pairing failed"),
        };
        assert!(p.resume(&token));
        assert!(!p.resume("bogus"));
        let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, token.as_bytes());
        let proof = ring::hmac::sign(&key, b"challenge");
        assert!(p.resume_proof(b"challenge", proof.as_ref()));
        assert!(!p.resume_proof(b"another one", proof.as_ref()));

        // Lockout survives reconnects (state is per IP, not per socket) and blocks the right code too.
        for _ in 0..4 {
            assert!(matches!(p.try_pair(ip(2), Some("1")), AuthResult::Rejected));
        }
        assert!(matches!(
            p.try_pair(ip(2), Some("1")),
            AuthResult::LockedOut
        ));
        assert!(matches!(
            p.try_pair(ip(2), Some(&code)),
            AuthResult::LockedOut
        ));
        assert!(matches!(
            p.try_pair(ip(3), Some(&code)),
            AuthResult::Ok { .. }
        ));

        // Restart: same code, session still trusted.
        let mut p2 = Pairing::load(Some(path.clone()));
        assert_eq!(p2.code(), code);
        assert!(p2.resume(&token));

        p2.reset();
        assert_ne!(p2.code(), code);
        assert!(!p2.resume(&token));
        let _ = fs::remove_file(&path);
    }
}
