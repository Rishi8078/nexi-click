//! Minimal HTTP/1.1 server (embedded files + a few local APIs) and the WebSocket control channel.
//! One thread per connection: a handful of phones never needs an async runtime.

use crate::{
    app::{lock, App, Out},
    host_page,
    pairing::AuthResult,
    platform,
    protocol::{parse_binary, parse_json, parse_value, Msg},
};
use serde_json::{json, Value};
use std::{
    io::{self, Read, Write},
    net::{IpAddr, SocketAddr, TcpListener, TcpStream},
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc::channel,
        Arc,
    },
    time::{Duration, Instant},
};
use tungstenite::{
    protocol::{frame::coding::CloseCode, CloseFrame, WebSocketConfig},
    Error as WsError, Message, WebSocket,
};

mod web {
    include!(concat!(env!("OUT_DIR"), "/web_files.rs"));
}

const MAX_CONNECTIONS: usize = 64;
const MAX_HEAD: usize = 16 * 1024;
const MAX_BODY: usize = 4 * 1024;
const AUTH_TIMEOUT: Duration = Duration::from_secs(60);
const HEARTBEAT: Duration = Duration::from_secs(15);
const SESSION_IDLE: Duration = Duration::from_secs(30 * 60);
const RATE_PER_SEC: f64 = 500.0;
const POLL: Duration = Duration::from_millis(50);

static CONNECTIONS: AtomicUsize = AtomicUsize::new(0);

pub fn serve(app: Arc<App>, listener: TcpListener) {
    for stream in listener.incoming().flatten() {
        if CONNECTIONS.load(Ordering::Relaxed) >= MAX_CONNECTIONS {
            continue; // dropped
        }
        CONNECTIONS.fetch_add(1, Ordering::Relaxed);
        let app = app.clone();
        std::thread::spawn(move || {
            let _ = handle_connection(&app, stream);
            CONNECTIONS.fetch_sub(1, Ordering::Relaxed);
        });
    }
}

// ---------------------------------------------------------------- HTTP

struct Request {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    raw_head: Vec<u8>,
}

impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
    fn header_has(&self, name: &str, token: &str) -> bool {
        self.header(name)
            .is_some_and(|v| v.split(',').any(|t| t.trim().eq_ignore_ascii_case(token)))
    }
}

fn find(buf: &[u8], pat: &[u8]) -> Option<usize> {
    buf.windows(pat.len()).position(|w| w == pat)
}

/// Reads one request. `buf` keeps any bytes past it (pipelining / keep-alive).
fn read_request(stream: &mut impl Read, buf: &mut Vec<u8>) -> io::Result<Option<Request>> {
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        if let Some(i) = find(buf, b"\r\n\r\n") {
            break i + 4;
        }
        if buf.len() > MAX_HEAD {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "header too large",
            ));
        }
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            return Ok(None);
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or("").split(' ');
    let method = first.next().unwrap_or("").to_owned();
    let target = first.next().unwrap_or("/");
    let path = target.split('?').next().unwrap_or("/").to_owned();
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))
        .collect();
    let len: usize = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.parse().ok())
        .unwrap_or(0);
    if len > MAX_BODY {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "body too large"));
    }
    let chunked = headers.iter().any(|(k, v)| {
        k.eq_ignore_ascii_case("transfer-encoding") && v.to_ascii_lowercase().contains("chunked")
    });
    if chunked {
        let raw_head = buf[..head_end].to_vec();
        buf.drain(..head_end);
        let body = read_chunked(stream, buf)?;
        return Ok(Some(Request {
            method,
            path,
            headers,
            body,
            raw_head,
        }));
    }
    while buf.len() < head_end + len {
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            return Ok(None);
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let raw_head = buf[..head_end].to_vec();
    let body = buf[head_end..head_end + len].to_vec();
    buf.drain(..head_end + len);
    Ok(Some(Request {
        method,
        path,
        headers,
        body,
        raw_head,
    }))
}

/// Decodes a chunked body from the front of `buf` (reading more as needed); leaves the rest in `buf`.
fn read_chunked<S: Read>(stream: &mut S, buf: &mut Vec<u8>) -> io::Result<Vec<u8>> {
    let bad = || io::Error::new(io::ErrorKind::InvalidData, "bad chunked body");
    let mut body = Vec::new();
    let mut chunk = [0u8; 4096];
    let mut fill = |buf: &mut Vec<u8>, stream: &mut S| -> io::Result<()> {
        if buf.len() > MAX_BODY + MAX_HEAD {
            return Err(bad());
        }
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        buf.extend_from_slice(&chunk[..n]);
        Ok(())
    };
    loop {
        let line_end = loop {
            match find(buf, b"\r\n") {
                Some(i) => break i,
                None => fill(buf, stream)?,
            }
        };
        let size_str = String::from_utf8_lossy(&buf[..line_end]);
        let size = usize::from_str_radix(size_str.split(';').next().unwrap_or("").trim(), 16)
            .map_err(|_| bad())?;
        if body.len() + size > MAX_BODY {
            return Err(bad());
        }
        if size == 0 {
            // Skip optional trailers up to the blank line.
            loop {
                if let Some(i) = find(buf, b"\r\n\r\n") {
                    buf.drain(..i + 4);
                    return Ok(body);
                }
                fill(buf, stream)?;
            }
        }
        while buf.len() < line_end + 2 + size + 2 {
            fill(buf, stream)?;
        }
        body.extend_from_slice(&buf[line_end + 2..line_end + 2 + size]);
        buf.drain(..line_end + 2 + size + 2);
    }
}

fn respond(
    s: &mut impl Write,
    status: &str,
    ctype: &str,
    cache: &str,
    extra: &str,
    body: &[u8],
    head_only: bool,
) -> io::Result<()> {
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: {cache}\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\n{extra}Connection: keep-alive\r\n\r\n",
        body.len()
    );
    s.write_all(head.as_bytes())?;
    if !head_only {
        s.write_all(body)?;
    }
    s.flush()
}

fn json_resp(s: &mut impl Write, status: &str, v: &Value) -> io::Result<()> {
    respond(
        s,
        status,
        "application/json",
        "no-store",
        "",
        v.to_string().as_bytes(),
        false,
    )
}

fn content_type(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" => "application/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/manifest+json",
        "png" => "image/png",
        "svg" => "image/svg+xml",
        "ico" => "image/x-icon",
        "crt" => "application/x-x509-ca-cert",
        _ => "application/octet-stream",
    }
}

/// Only IP literals and `localhost` may appear in Host. This blocks DNS-rebinding:
/// a web page on evil.example rebinding to 127.0.0.1 would send `Host: evil.example`.
fn host_ok(host: &str) -> bool {
    let name = if let Some(rest) = host.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        host.rsplit_once(':').map_or(host, |(h, p)| {
            if p.bytes().all(|b| b.is_ascii_digit()) {
                h
            } else {
                host
            }
        })
    };
    name.eq_ignore_ascii_case("localhost") || name.parse::<IpAddr>().is_ok()
}

/// Browsers always send Origin on WebSocket and POST; it must be this very server.
fn origin_ok(req: &Request) -> bool {
    match (req.header("origin"), req.header("host")) {
        (None, _) => true, // non-browser client
        // Both schemes reach this same port (TLS is detected per connection).
        (Some(o), Some(h)) => {
            o.eq_ignore_ascii_case(&format!("http://{h}"))
                || o.eq_ignore_ascii_case(&format!("https://{h}"))
        }
        _ => false,
    }
}

fn is_loopback(ip: IpAddr) -> bool {
    ip.to_canonical().is_loopback()
}

fn handle_connection(app: &Arc<App>, stream: TcpStream) -> io::Result<()> {
    let peer = stream.peer_addr()?;
    stream.set_nodelay(true)?; // tiny input packets: latency over throughput
    stream.set_read_timeout(Some(Duration::from_secs(15)))?;
    // HTTP and HTTPS share the port: a TLS ClientHello always starts with 0x16.
    let mut first = [0u8; 1];
    let is_tls = stream.peek(&mut first)? == 1 && first[0] == 0x16;
    let raw = stream.try_clone()?;
    match crate::tls::get() {
        Some(tls) if is_tls => {
            let conn =
                rustls::ServerConnection::new(tls.config.clone()).map_err(io::Error::other)?;
            let r = serve_stream(app, rustls::StreamOwned::new(conn, stream), raw, peer);
            // A phone that doesn't trust the CA aborts the handshake with an alert; say so.
            if let Err(e) = &r {
                if e.get_ref().is_some_and(|i| i.is::<rustls::Error>()) {
                    eprintln!("[NexiClick] HTTPS handshake with {} failed: {e}", peer.ip());
                }
            }
            r
        }
        _ => serve_stream(app, stream, raw, peer),
    }
}

/// `raw` is the underlying socket, for timeouts and shutdown under a TLS wrapper.
fn serve_stream<S: Read + Write>(
    app: &Arc<App>,
    mut stream: S,
    raw: TcpStream,
    peer: SocketAddr,
) -> io::Result<()> {
    let mut buf = Vec::new();
    while let Some(req) = read_request(&mut stream, &mut buf)? {
        if !req.header("host").is_some_and(host_ok) {
            respond(
                &mut stream,
                "421 Misdirected Request",
                "text/plain",
                "no-store",
                "",
                b"Bad host",
                false,
            )?;
            return Ok(());
        }
        if req.path == "/ws" && req.header_has("upgrade", "websocket") {
            if !origin_ok(&req) {
                respond(
                    &mut stream,
                    "403 Forbidden",
                    "text/plain",
                    "no-store",
                    "",
                    b"Bad origin",
                    false,
                )?;
                return Ok(());
            }
            let mut pre = req.raw_head;
            pre.extend_from_slice(&buf);
            return websocket(app, stream, raw, pre, peer);
        }
        handle_http(app, &mut stream, &req, peer)?;
    }
    Ok(())
}

fn handle_http(
    app: &Arc<App>,
    s: &mut impl Write,
    req: &Request,
    peer: SocketAddr,
) -> io::Result<()> {
    let head = req.method == "HEAD";
    let local = is_loopback(peer.ip());
    let path = req.path.as_str();
    match (req.method.as_str(), path) {
        ("GET" | "HEAD", "/health") => json_resp(
            s,
            "200 OK",
            &json!({ "https": crate::tls::get().is_some(), "ok": true }),
        ),
        ("GET" | "HEAD", "/ca.crt" | "/nexi-click.mobileconfig") => match crate::tls::get() {
            Some(t) if path.ends_with(".mobileconfig") => respond(
                s,
                "200 OK",
                "application/x-apple-aspen-config",
                "no-store",
                "",
                crate::tls::mobileconfig(&t.ca_pem).as_bytes(),
                head,
            ),
            Some(t) => respond(
                s,
                "200 OK",
                content_type("ca.crt"),
                "no-store",
                "Content-Disposition: attachment; filename=\"Nexi-Click-CA.crt\"\r\n",
                t.ca_pem.as_bytes(),
                head,
            ),
            None => respond(
                s,
                "404 Not Found",
                "text/plain",
                "no-store",
                "",
                b"HTTPS is disabled",
                head,
            ),
        },
        ("POST", "/api/switch-mode") => json_resp(s, "200 OK", &json!({ "ok": true })), // no TV mode in the daemon
        ("GET" | "HEAD", "/host") if local => {
            let lan = lock(&app.lan).clone();
            let code = lock(&app.pairing).code().to_owned();
            let html = host_page::render(&code, &app.controller_url(), &app.pairing_url(), &lan);
            respond(
                s,
                "200 OK",
                "text/html; charset=utf-8",
                "no-store",
                "X-Frame-Options: DENY\r\n",
                html.as_bytes(),
                head,
            )
        }
        ("GET", "/api/state") if local => json_resp(s, "200 OK", &app.state_json()),
        ("POST", "/api/network" | "/api/quit" | "/api/reset-pairing") if local => {
            if !origin_ok(req) {
                return json_resp(s, "403 Forbidden", &json!({ "error": "Bad origin" }));
            }
            match path {
                "/api/quit" => {
                    json_resp(s, "200 OK", &json!({ "ok": true }))?;
                    std::thread::spawn(|| {
                        std::thread::sleep(Duration::from_millis(50));
                        crate::quit();
                    });
                    Ok(())
                }
                "/api/reset-pairing" => {
                    app.reset_pairing();
                    json_resp(s, "200 OK", &json!({ "ok": true }))
                }
                _ => {
                    let body: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
                    let result = match (
                        body.get("mode").and_then(Value::as_str),
                        body.get("address").and_then(Value::as_str),
                    ) {
                        (Some("automatic"), _) => app.set_network(None),
                        (Some("manual"), Some(a)) => app.set_network(Some(a)),
                        _ => Err("Invalid network selection."),
                    };
                    match result {
                        Ok(()) => json_resp(s, "200 OK", &json!({ "ok": true })),
                        Err(e) => json_resp(s, "400 Bad Request", &json!({ "error": e })),
                    }
                }
            }
        }
        // For apps that can't keep a WebSocket open: an Apple Watch app (watchOS only lets
        // ordinary apps make plain HTTP requests) or a Shortcut. The same pairing code and the
        // same JSON messages as the WebSocket, one request at a time. See docs/apps.md.
        ("POST", "/api/pair" | "/api/input") if !origin_ok(req) => {
            json_resp(s, "403 Forbidden", &json!({ "error": "Bad origin" }))
        }
        ("POST", "/api/pair") => {
            let body: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
            let ip = peer.ip().to_canonical();
            let result = lock(&app.pairing).try_pair(ip, body.get("pairCode").and_then(Value::as_str));
            match result {
                AuthResult::Ok { token } => {
                    eprintln!("[NexiClick] App paired ({ip})");
                    json_resp(s, "200 OK", &json!({ "sessionToken": token }))
                }
                AuthResult::Rejected => json_resp(
                    s,
                    "401 Unauthorized",
                    &json!({ "error": "Pairing code rejected." }),
                ),
                AuthResult::LockedOut => json_resp(
                    s,
                    "429 Too Many Requests",
                    &json!({ "error": "Too many attempts. Try again in a few minutes." }),
                ),
            }
        }
        ("POST", "/api/input") => {
            let token = req.header("authorization").and_then(|h| h.strip_prefix("Bearer "));
            if !token.is_some_and(|t| lock(&app.pairing).resume(t.trim())) {
                return json_resp(
                    s,
                    "401 Unauthorized",
                    &json!({ "error": "Not paired. Pair again with the code on the PC." }),
                );
            }
            // One message or a list of them; nothing runs unless every one is valid.
            let items = match serde_json::from_slice(&req.body) {
                Ok(Value::Array(list)) => list,
                Ok(one) => vec![one],
                Err(_) => vec![Value::Null],
            };
            let msgs: Option<Vec<Msg>> = items
                .iter()
                .map(|v| parse_value(v).filter(|m| !matches!(m, Msg::Auth { .. })))
                .collect();
            let Some(msgs) = msgs else {
                return json_resp(s, "400 Bad Request", &json!({ "error": "Invalid message." }));
            };
            msgs.iter().for_each(|m| app.route(m));
            let mut out = json!({ "ok": true });
            if msgs.iter().any(Msg::touches_volume) {
                let v = platform::volume();
                out["volume"] = json!({ "available": v.available, "level": v.level, "muted": v.muted });
            }
            json_resp(s, "200 OK", &out)
        }
        ("GET" | "HEAD", _) if path.starts_with("/host") || path.starts_with("/api/") => respond(
            s,
            "403 Forbidden",
            "text/plain",
            "no-store",
            "",
            b"Forbidden",
            head,
        ),
        ("GET" | "HEAD", _) => {
            let rel = if path == "/" {
                "index.html"
            } else {
                path.trim_start_matches('/')
            };
            match web::FILES.iter().find(|(p, _)| *p == rel) {
                Some((p, data)) => {
                    let (cache, extra) = match *p {
                        "sw.js" => ("no-cache", "Service-Worker-Allowed: /\r\n"),
                        p if p.ends_with(".png") || p.ends_with(".ico") => ("public, max-age=3600", ""),
                        _ => ("no-cache", ""),
                    };
                    respond(s, "200 OK", content_type(p), cache, extra, data, head)
                }
                None => respond(
                    s,
                    "404 Not Found",
                    "text/plain",
                    "no-store",
                    "",
                    b"Not found",
                    head,
                ),
            }
        }
        _ => respond(
            s,
            "405 Method Not Allowed",
            "text/plain",
            "no-store",
            "",
            b"Method not allowed",
            head,
        ),
    }
}

// ---------------------------------------------------------------- WebSocket

/// Replays the already-read HTTP head to the WebSocket handshake, then reads from the socket.
struct Replay<S> {
    pre: Vec<u8>,
    pos: usize,
    inner: S,
}

impl<S: Read> Read for Replay<S> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.pos < self.pre.len() {
            let n = out.len().min(self.pre.len() - self.pos);
            out[..n].copy_from_slice(&self.pre[self.pos..self.pos + n]);
            self.pos += n;
            if self.pos == self.pre.len() {
                self.pre = Vec::new();
                self.pos = 0;
            }
            return Ok(n);
        }
        self.inner.read(out)
    }
}

impl<S: Write> Write for Replay<S> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.inner.write(b)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

fn is_timeout(e: &WsError) -> bool {
    matches!(e, WsError::Io(io) if matches!(io.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut))
}

struct Session<'a, S> {
    app: &'a App,
    ws: WebSocket<Replay<S>>,
    ip: IpAddr,
    authed: bool,
    tokens: f64,
    refill: Instant,
    last_activity: Instant,
}

impl<S: Read + Write> Session<'_, S> {
    fn text(&mut self, v: &Value) -> Result<(), WsError> {
        self.ws.send(Message::text(v.to_string()))
    }

    fn close(&mut self, code: u16, reason: &'static str) {
        let _ = self.ws.close(Some(CloseFrame {
            code: CloseCode::from(code),
            reason: reason.into(),
        }));
    }

    fn rate_ok(&mut self) -> bool {
        let now = Instant::now();
        self.tokens = (self.tokens + now.duration_since(self.refill).as_secs_f64() * RATE_PER_SEC)
            .min(RATE_PER_SEC);
        self.refill = now;
        if self.tokens < 1.0 {
            return false;
        }
        self.tokens -= 1.0;
        true
    }

    fn auth_ok(&mut self, token: Option<String>) -> Result<(), WsError> {
        let mut v = json!({
            "appMode": "remote_control",
            "inputMode": "system",
            "remoteCursorVisible": self.app.cursor_visible.load(Ordering::Relaxed),
            "systemModeAvailable": self.app.system_available,
            "type": "auth_ok",
        });
        if let Some(t) = token {
            v["sessionToken"] = Value::from(t);
        }
        if let Some(s) = platform::screens() {
            let (x, y, w, h) = s.main;
            v["screens"] = json!({ "desktop": [s.desktop.0, s.desktop.1], "main": [x, y, w, h] });
        }
        self.text(&v)
    }

    /// Returns Ok(false) when the connection should be closed.
    fn on_message(&mut self, msg: Option<Msg>) -> Result<bool, WsError> {
        let Some(msg) = msg else {
            self.text(&json!({ "message": "Invalid message.", "type": "error" }))?;
            return Ok(true);
        };
        if !self.authed {
            let Msg::Auth {
                pair_code,
                session_token,
            } = msg
            else {
                self.text(&json!({ "message": "Not authenticated.", "type": "error" }))?;
                return Ok(true);
            };
            let mut pairing = lock(&self.app.pairing);
            if session_token.as_deref().is_some_and(|t| pairing.resume(t)) {
                drop(pairing);
                self.authed = true;
                eprintln!("[NexiClick] Phone reconnected ({})", self.ip);
                return self.after_auth(session_token);
            }
            if pair_code.is_none() {
                drop(pairing);
                // Stale saved session (e.g. after "New code"): ask for the code, don't count it as a guess.
                self.text(&json!({ "message": "Pairing code rejected.", "type": "auth_error" }))?;
                return Ok(true);
            }
            let result = pairing.try_pair(self.ip, pair_code.as_deref());
            drop(pairing);
            return match result {
                AuthResult::Ok { token } => {
                    self.authed = true;
                    eprintln!("[NexiClick] Phone paired ({})", self.ip);
                    self.after_auth(Some(token))
                }
                AuthResult::Rejected => {
                    self.text(
                        &json!({ "message": "Pairing code rejected.", "type": "auth_error" }),
                    )?;
                    Ok(true)
                }
                AuthResult::LockedOut => {
                    eprintln!("[NexiClick] Pairing locked out for {}", self.ip);
                    self.text(&json!({ "message": "Too many attempts. Try again in a few minutes.", "type": "auth_error" }))?;
                    self.close(4003, "Too many pairing attempts");
                    Ok(false)
                }
            };
        }
        if let Msg::Auth { .. } = msg {
            self.auth_ok(None)?;
            return Ok(true);
        }
        if !self.rate_ok() {
            return Ok(true);
        }
        self.last_activity = Instant::now();
        self.app.route(&msg);
        if msg.touches_volume() {
            self.ws.send(Message::text(self.app.volume_json()))?;
        }
        Ok(true)
    }

    fn after_auth(&mut self, token: Option<String>) -> Result<bool, WsError> {
        self.last_activity = Instant::now();
        self.auth_ok(token)?;
        self.ws.send(Message::text(self.app.volume_json()))?;
        Ok(true)
    }
}

fn websocket<S: Read + Write>(
    app: &Arc<App>,
    stream: S,
    control: TcpStream,
    pre: Vec<u8>,
    peer: SocketAddr,
) -> io::Result<()> {
    let config = WebSocketConfig::default()
        .max_message_size(Some(64 << 10))
        .max_frame_size(Some(64 << 10));
    let ws = match tungstenite::accept_with_config(
        Replay {
            pre,
            pos: 0,
            inner: stream,
        },
        Some(config),
    ) {
        Ok(ws) => ws,
        Err(_) => return Ok(()),
    };
    control.set_read_timeout(Some(POLL))?;

    let (tx, rx) = channel();
    let client = app.register(tx);
    let has_sessions = lock(&app.pairing).has_sessions();
    let now = Instant::now();
    let mut s = Session {
        app,
        ws,
        ip: peer.ip().to_canonical(),
        authed: false,
        tokens: RATE_PER_SEC,
        refill: now,
        last_activity: now,
    };
    let connected = Instant::now();
    let mut last_ping = Instant::now();
    let mut alive = true;
    let mut closing: Option<Instant> = None;

    let _ = s.text(&json!({
        "appMode": "remote_control",
        "hasTrustedSession": has_sessions,
        "pairCodeRequired": !has_sessions,
        "type": "hello",
    }));

    loop {
        while let Ok(out) = rx.try_recv() {
            match out {
                Out::Text(t) => {
                    let _ = s.ws.send(Message::text(t));
                }
                Out::Close(code, reason) => {
                    s.close(code, reason);
                    closing.get_or_insert_with(Instant::now);
                }
            }
        }
        if let Some(t) = closing {
            if t.elapsed() > Duration::from_secs(2) {
                break;
            }
        } else if !s.authed && connected.elapsed() > AUTH_TIMEOUT {
            s.close(4001, "Authentication timeout");
            closing = Some(Instant::now());
        } else if s.authed && s.last_activity.elapsed() > SESSION_IDLE {
            s.close(4008, "Session expired due to inactivity");
            closing = Some(Instant::now());
        } else if s.authed && last_ping.elapsed() > HEARTBEAT {
            if !alive {
                break; // phone vanished without closing (Wi-Fi drop, screen lock)
            }
            alive = false;
            last_ping = Instant::now();
            let _ = s.ws.send(Message::Ping(Default::default()));
        }

        match s.ws.read() {
            Ok(Message::Binary(data)) if closing.is_none() => {
                if !s.authed {
                    let _ = s.text(&json!({ "message": "Not authenticated.", "type": "error" }));
                } else if s.rate_ok() {
                    s.last_activity = Instant::now();
                    if let Some(m) = parse_binary(&data) {
                        app.route(&m);
                    }
                }
            }
            Ok(Message::Text(t)) if closing.is_none() => {
                let was_authed = s.authed;
                match s.on_message(parse_json(t.as_str())) {
                    Ok(true) => {}
                    Ok(false) => {
                        closing.get_or_insert_with(Instant::now);
                    }
                    Err(_) => break,
                }
                if s.authed && !was_authed {
                    client.authed.store(true, Ordering::Relaxed);
                }
            }
            Ok(Message::Pong(_)) => alive = true,
            Ok(_) => {}
            Err(e) if is_timeout(&e) => {}
            Err(_) => break,
        }
    }
    app.unregister(client.id);
    if s.authed {
        eprintln!("[NexiClick] Phone disconnected ({})", s.ip);
    }
    let _ = control.shutdown(std::net::Shutdown::Both);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_header_check() {
        for ok in [
            "127.0.0.1:6776",
            "192.168.1.20:6776",
            "localhost:6776",
            "[::1]:6776",
            "10.0.0.5",
        ] {
            assert!(host_ok(ok), "{ok}");
        }
        for bad in [
            "evil.example:6776",
            "evil.example",
            "127.0.0.1.nip.io:6776",
            "",
        ] {
            assert!(!host_ok(bad), "{bad}");
        }
    }

    /// The watch / Shortcuts API: pair with the code, then send messages with the token.
    #[test]
    fn http_app_api() {
        let path = std::env::temp_dir().join(format!("nexi-api-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let lan = crate::lan::LanInfo {
            address: "127.0.0.1".into(),
            addresses: Vec::new(),
            manual: false,
        };
        let app = Arc::new(App::new(6776, true, crate::pairing::Pairing::load(Some(path.clone())), lan));
        let code = lock(&app.pairing).code().to_owned();
        let peer: SocketAddr = "192.168.1.30:50000".parse().unwrap();
        let call = |path: &str, headers: &[(&str, &str)], body: &str| -> (String, Value) {
            let mut h: Vec<(String, String)> = vec![("Host".into(), "192.168.1.10:6776".into())];
            h.extend(headers.iter().map(|(k, v)| (k.to_string(), v.to_string())));
            let req = Request {
                method: "POST".into(),
                path: path.into(),
                headers: h,
                body: body.as_bytes().to_vec(),
                raw_head: Vec::new(),
            };
            let mut out = Vec::new();
            handle_http(&app, &mut out, &req, peer).unwrap();
            let text = String::from_utf8(out).unwrap();
            let (head, body) = text.split_once("\r\n\r\n").unwrap();
            let status = head.lines().next().unwrap().split(' ').nth(1).unwrap().to_owned();
            (status, serde_json::from_str(body).unwrap())
        };

        assert_eq!(call("/api/pair", &[], r#"{"pairCode":"000000"}"#).0, "401");
        let (status, body) = call("/api/pair", &[], &format!(r#"{{"pairCode":"{code}"}}"#));
        assert_eq!(status, "200");
        let token = body["sessionToken"].as_str().unwrap().to_owned();
        let bearer = format!("Bearer {token}");
        let auth = [("Authorization", bearer.as_str())];

        // No token, a wrong one, and a web page on another site are all turned away.
        let hide = r#"{"type":"cursor_visibility","visible":false}"#;
        assert_eq!(call("/api/input", &[], hide).0, "401");
        assert_eq!(call("/api/input", &[("Authorization", "Bearer nope")], hide).0, "401");
        let evil = [auth[0], ("Origin", "https://evil.example")];
        assert_eq!(call("/api/input", &evil, hide).0, "403");
        assert!(app.cursor_visible.load(Ordering::Relaxed));

        // One bad message in a list: nothing runs.
        let mixed = format!(r#"[{hide}, {{"type":"nope"}}]"#);
        assert_eq!(call("/api/input", &auth, &mixed).0, "400");
        assert!(app.cursor_visible.load(Ordering::Relaxed));

        assert_eq!(call("/api/input", &auth, hide), ("200".into(), json!({ "ok": true })));
        assert!(!app.cursor_visible.load(Ordering::Relaxed));
        assert_eq!(call("/api/input", &auth, "[]").0, "200"); // "still paired?"
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn embedded_ui_present() {
        for f in [
            "index.html",
            "controller.js",
            "controller.css",
            "sw.js",
            "manifest.json",
            "help.js",
        ] {
            assert!(web::FILES.iter().any(|(p, _)| *p == f), "{f} missing");
        }
    }
}
