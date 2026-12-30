//! Browser control for Nue: drives the user's Chrome or Edge over the
//! Chrome DevTools Protocol, so Nue can do anything in the browser - read a
//! page, click a button, fill a form, run a script, take a screenshot.
//!
//! Everything here is standard library only: the CDP WebSocket client, the
//! HTTP calls and the SHA-1/base64 handshake are all written out, so the
//! app keeps working on a machine with nothing installed.

use serde_json::{json, Value};
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The port the browser is opened with when nothing else is running.
pub const DEFAULT_CDP_PORT: u16 = 9333;

/// Ports that may already carry a browser someone else started.
///
/// The bar opens the browser too, so the first port that answers wins and
/// only one browser window is ever used.
const CANDIDATE_PORTS: &[u16] = &[9333, 9222, 9223, 9334, 9229, 9335, 9336];

// ─────────────────────────────────────────────────────────────────────────
// Small helpers
// ─────────────────────────────────────────────────────────────────────────

/// The directory the browser profile lives in.
///
/// It matches the profile the bar uses, so the user is signed in to the
/// same places whichever way the browser was opened.
pub fn profile_dir() -> PathBuf {
    if let Some(dir) = env_path("NEXUS_BROWSER_PROFILE") {
        return dir;
    }
    let local = std::env::var("LOCALAPPDATA").unwrap_or_default();
    PathBuf::from(local).join("Nue").join("browser-profile")
}

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var(name)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// The base64 of some bytes.
fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(T[((n >> 18) & 63) as usize] as char);
        out.push(T[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            T[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            T[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

/// SHA-1, needed for the WebSocket handshake.
fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let bits = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bits.to_be_bytes());
    for chunk in msg.chunks(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h[0], h[1], h[2], h[3], h[4]);
        for i in 0..80 {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A827999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let t = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(w[i]);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = t;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    let mut out = [0u8; 20];
    for i in 0..5 {
        out[i * 4..i * 4 + 4].copy_from_slice(&h[i].to_be_bytes());
    }
    out
}

/// Some bytes that are different every time.
const MAX_CDP_HTTP_BYTES: usize = 16 * 1024 * 1024;
const MAX_WS_FRAME_BYTES: usize = 32 * 1024 * 1024;

fn nonce(len: usize) -> Vec<u8> {
    let mut out = vec![0u8; len];
    if getrandom::getrandom(&mut out).is_ok() {
        return out;
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let mut state = now ^ (std::process::id() as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    for b in out.iter_mut() {
        // xorshift64 fallback
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        *b = (state & 0xff) as u8;
    }
    out
}

/// A short HTTP request against the browser's own debug port.
///
/// The body is read by its length: the debug server keeps the connection
/// open, so waiting for the end of the file would cost the whole timeout
/// every time.
fn http_request(port: u16, method: &str, path: &str, timeout: Duration) -> Option<String> {
    let addr = format!("127.0.0.1:{}", port);
    let mut stream = TcpStream::connect_timeout(&addr.parse().ok()?, timeout).ok()?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    let req = format!(
        "{} {} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAccept: */*\r\nConnection: close\r\n\r\n",
        method, path, port
    );
    stream.write_all(req.as_bytes()).ok()?;
    let _ = stream.flush().ok()?;

    let mut raw = Vec::new();
    let mut buf = [0u8; 8192];
    let head_end = loop {
        if let Some(at) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break Some(at + 4);
        }
        match stream.read(&mut buf) {
            Ok(0) => break None,
            Ok(n) => raw.extend_from_slice(&buf[..n]),
            Err(_) => break None,
        }
    };
    let head_end = head_end?;
    let head = String::from_utf8_lossy(&raw[..head_end]).to_string();
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .unwrap_or(0);
    if status != 200 {
        return None;
    }
    let mut length: Option<usize> = None;
    let mut chunked = false;
    for line in head.lines() {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-length") {
                length = v.trim().parse().ok();
            }
            if k.trim().eq_ignore_ascii_case("transfer-encoding")
                && v.to_lowercase().contains("chunked")
            {
                chunked = true;
            }
        }
    }
    let mut body = raw[head_end..].to_vec();
    match length {
        Some(n) => {
            if n > MAX_CDP_HTTP_BYTES {
                return None;
            }
            while body.len() < n {
                match stream.read(&mut buf) {
                    Ok(0) => break,
                    Ok(got) => {
                        body.extend_from_slice(&buf[..got]);
                        if body.len() > MAX_CDP_HTTP_BYTES {
                            return None;
                        }
                    }
                    Err(_) => break,
                }
            }
            body.truncate(n);
        }
        None => {
            if chunked {
                body = decode_chunked(&body);
            } else {
                loop {
                    match stream.read(&mut buf) {
                        Ok(0) => break,
                        Ok(got) => {
                            body.extend_from_slice(&buf[..got]);
                            if body.len() > MAX_CDP_HTTP_BYTES {
                                return None;
                            }
                        }
                        Err(_) => break,
                    }
                }
            }
        }
    }
    Some(String::from_utf8_lossy(&body).to_string())
}

/// A short HTTP GET against the browser's own debug port.
pub(crate) fn http_get(port: u16, path: &str, timeout: Duration) -> Option<String> {
    http_request(port, "GET", path, timeout)
}

/// Undo chunked transfer encoding.
fn decode_chunked(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < data.len() {
        let Some(eol) = data[pos..].windows(2).position(|w| w == b"\r\n") else {
            break;
        };
        let size_text = String::from_utf8_lossy(&data[pos..pos + eol]).to_string();
        let size = usize::from_str_radix(size_text.trim().split(';').next().unwrap_or("0"), 16).unwrap_or(0);
        pos += eol + 2;
        if size == 0 {
            break;
        }
        let end = (pos + size).min(data.len());
        out.extend_from_slice(&data[pos..end]);
        pos = end + 2;
    }
    out
}

// ─────────────────────────────────────────────────────────────────────────
// WebSocket
// ─────────────────────────────────────────────────────────────────────────

/// A minimal WebSocket client: text frames, and the client masks as the
/// protocol asks.
pub(crate) struct Ws {
    stream: TcpStream,
}

impl Ws {
    /// Open a connection to a loopback `ws://` CDP URL only.
    pub(crate) fn connect(url: &str, timeout: Duration) -> Option<Ws> {
        let rest = url.strip_prefix("ws://")?;
        let (host_port, path) = match rest.find('/') {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, "/"),
        };
        let (host, port) = match host_port.rsplit_once(':') {
            Some((h, p)) => (h.to_string(), p.parse::<u16>().ok()?),
            None => (host_port.to_string(), 80),
        };
        // Security: restrict CDP WebSocket connections strictly to loopback hosts.
        let bare_host = host
            .trim()
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_ascii_lowercase();
        let bind_ip = match bare_host.as_str() {
            "127.0.0.1" | "localhost" => "127.0.0.1",
            "::1" => "[::1]",
            _ => return None,
        };
        let mut stream = TcpStream::connect_timeout(
            &format!("{}:{}", bind_ip, port).parse().ok()?,
            timeout,
        )
        .ok()?;
        let _ = stream.set_read_timeout(Some(timeout));
        let _ = stream.set_write_timeout(Some(timeout));

        let key = base64(&nonce(16));
        let req = format!(
            "GET {} HTTP/1.1\r\nHost: {}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {}\r\nSec-WebSocket-Version: 13\r\n\r\n",
            path, host_port, key
        );
        stream.write_all(req.as_bytes()).ok()?;

        // Read the handshake response.
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        while head.len() < 8192 {
            match stream.read(&mut byte) {
                Ok(0) => break,
                Ok(_) => {
                    head.push(byte[0]);
                    if head.len() >= 4 && &head[head.len() - 4..] == b"\r\n\r\n" {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        let head_text = String::from_utf8_lossy(&head).to_string();
        if !head_text.contains(" 101") {
            return None;
        }
        let expect = base64(&sha1(
            format!("{}258EAFA5-E914-47DA-95CA-C5AB0DC85B11", key).as_bytes(),
        ));
        if !head_text.contains(&expect) {
            return None;
        }
        Some(Ws { stream })
    }

    fn read_exact(&mut self, buf: &mut [u8]) -> Option<()> {
        let mut read = 0usize;
        while read < buf.len() {
            match self.stream.read(&mut buf[read..]) {
                Ok(0) => return None,
                Ok(n) => read += n,
                Err(_) => return None,
            }
        }
        Some(())
    }

    /// Send a text frame.
    fn send_text(&mut self, text: &str) -> bool {
        let payload = text.as_bytes();
        let mask = nonce(4);
        let mut frame = Vec::with_capacity(payload.len() + 14);
        frame.push(0x81); // FIN + text
        let len = payload.len();
        if len < 126 {
            frame.push(0x80 | len as u8);
        } else if len <= u16::MAX as usize {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(len as u16).to_be_bytes());
        } else {
            frame.push(0x80 | 127);
            frame.extend_from_slice(&(len as u64).to_be_bytes());
        }
        frame.extend_from_slice(&mask);
        for (i, b) in payload.iter().enumerate() {
            frame.push(b ^ mask[i % 4]);
        }
        self.stream.write_all(&frame).is_ok()
    }

    /// Read one message, joining the parts of a split message.
    fn read_message(&mut self) -> Option<String> {
        let mut parts: Vec<u8> = Vec::new();
        loop {
            let mut head = [0u8; 2];
            self.read_exact(&mut head)?;
            let opcode = head[0] & 0x0f;
            let masked = head[1] & 0x80 != 0;
            let mut len = (head[1] & 0x7f) as usize;
            if len == 126 {
                let mut b = [0u8; 2];
                self.read_exact(&mut b)?;
                len = u16::from_be_bytes(b) as usize;
            } else if len == 127 {
                let mut b = [0u8; 8];
                self.read_exact(&mut b)?;
                let raw_len = u64::from_be_bytes(b);
                if raw_len > MAX_WS_FRAME_BYTES as u64 {
                    return None;
                }
                len = raw_len as usize;
            }
            if len > MAX_WS_FRAME_BYTES || parts.len().saturating_add(len) > MAX_WS_FRAME_BYTES {
                return None;
            }
            let mut mask = [0u8; 4];
            if masked {
                self.read_exact(&mut mask)?;
            }
            let mut payload = vec![0u8; len];
            if len > 0 {
                self.read_exact(&mut payload)?;
            }
            if masked {
                for (i, b) in payload.iter_mut().enumerate() {
                    *b ^= mask[i % 4];
                }
            }
            match opcode {
                0x8 => return None, // closed
                0x9 => {
                    // ping -> pong
                    let mut pong = vec![0x8a, payload.len() as u8];
                    pong.extend_from_slice(&payload);
                    let _ = self.stream.write_all(&pong);
                    continue;
                }
                0xa => continue, // pong
                0x0 => {
                    parts.extend_from_slice(&payload);
                }
                _ => {
                    parts.extend_from_slice(&payload);
                }
            }
            return Some(String::from_utf8_lossy(&parts).to_string());
        }
    }
}

// ─────────────────────────────────────────────────────────────────────────
// The DevTools Protocol
// ─────────────────────────────────────────────────────────────────────────

/// A connection to one browser tab.
pub(crate) struct Cdp {
    ws: Ws,
    next_id: u64,
}

impl Cdp {
    pub(crate) fn connect(target_url: &str) -> Option<Cdp> {
        let ws = Ws::connect(target_url, Duration::from_secs(30))?;
        Some(Cdp { ws, next_id: 0 })
    }

    /// Call a CDP method and return its result.
    pub(crate) fn call(&mut self, method: &str, params: Value) -> Option<Value> {
        self.next_id += 1;
        let id = self.next_id;
        let message = json!({"id": id, "method": method, "params": params});
        if !self.ws.send_text(&message.to_string()) {
            return None;
        }
        for _ in 0..500 {
            let text = self.ws.read_message()?;
            let value: Value = serde_json::from_str(&text).ok()?;
            if value.get("id").and_then(|v| v.as_u64()) != Some(id) {
                continue;
            }
            if let Some(err) = value.get("error") {
                let msg = err
                    .get("message")
                    .and_then(|m| m.as_str())
                    .unwrap_or("the browser refused the command");
                return Some(json!({"__error": msg}));
            }
            return value.get("result").cloned();
        }
        None
    }

    /// Run a piece of JavaScript in the page and bring the value back.
    pub(crate) fn evaluate(&mut self, script: &str) -> Option<Value> {
        let result = self.call(
            "Runtime.evaluate",
            json!({
                "expression": script,
                "returnByValue": true,
                "awaitPromise": true,
                "userGesture": true,
            }),
        )?;
        if let Some(err) = result.get("__error") {
            return Some(json!({"ok": false, "error": err.as_str().unwrap_or("error")}));
        }
        let value = result.get("result").and_then(|r| r.get("value"));
        Some(value.cloned().unwrap_or(Value::Null))
    }
}

// ─────────────────────────────────────────────────────────────────────────
// The browser itself
// ─────────────────────────────────────────────────────────────────────────

/// The port the browser was last seen on.
///
/// Looking for the browser means trying a handful of ports, and every try
/// that misses costs a moment. The port is therefore remembered for a
/// little while, so the second command does not pay for the search again.
static LIVE_PORT: std::sync::Mutex<(u64, Option<u16>)> = std::sync::Mutex::new((0, None));

/// How long a found port is trusted, in seconds.
const PORT_TTL: u64 = 300;

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Where the browser is listening, if it is listening at all.
pub fn live_port() -> Option<u16> {
    let now = now_secs();
    if let Ok(guard) = LIVE_PORT.lock() {
        let (checked, port) = *guard;
        if now.saturating_sub(checked) < PORT_TTL {
            return port;
        }
    }
    let found = probe_port();
    if let Ok(mut guard) = LIVE_PORT.lock() {
        *guard = (now, found);
    }
    found
}

/// Look for the browser on the ports it usually uses.
///
/// Each probe is short so a full scan never blocks the answer for more than
/// a couple of seconds. The remembered port is tried first.
fn probe_port() -> Option<u16> {
    if let Ok(p) = std::env::var("NEXUS_BROWSER_CDP_PORT") {
        if let Ok(port) = p.trim().parse::<u16>() {
            if http_get(port, "/json/version", Duration::from_millis(300)).is_some() {
                return Some(port);
            }
        }
    }
    for port in CANDIDATE_PORTS {
        if http_get(*port, "/json/version", Duration::from_millis(300)).is_some() {
            return Some(*port);
        }
    }
    None
}

/// Chrome or Edge, whichever is installed.
fn browser_exe() -> Option<PathBuf> {
    if let Some(path) = env_path("NEXUS_CHROME_PATH") {
        if path.is_file() {
            return Some(path);
        }
    }
    let program_files = std::env::var("ProgramFiles").unwrap_or_else(|_| "C:\\Program Files".into());
    let program_files_x86 =
        std::env::var("ProgramFiles(x86)").unwrap_or_else(|_| "C:\\Program Files (x86)".into());
    let local = std::env::var("LOCALAPPDATA").unwrap_or_default();
    let mut candidates: Vec<PathBuf> = Vec::new();
    for base in [&program_files, &program_files_x86] {
        candidates.push(PathBuf::from(base).join("Google\\Chrome\\Application\\chrome.exe"));
        candidates.push(PathBuf::from(base).join("Microsoft\\Edge\\Application\\msedge.exe"));
        candidates.push(PathBuf::from(base).join("BraveSoftware\\Brave-Browser\\Application\\brave.exe"));
    }
    if !local.is_empty() {
        candidates.push(PathBuf::from(&local).join("Google\\Chrome\\Application\\chrome.exe"));
        candidates.push(PathBuf::from(&local).join("Microsoft\\Edge\\Application\\msedge.exe"));
    }
    // Chrome first, then Edge, then Brave.
    let order = ["chrome.exe", "msedge.exe", "brave.exe"];
    for name in order {
        if let Some(found) = candidates.iter().find(|p| {
            p.file_name()
                .and_then(|f| f.to_str())
                .map(|f| f.eq_ignore_ascii_case(name))
                .unwrap_or(false)
                && p.is_file()
        }) {
            return Some(found.clone());
        }
    }
    None
}

/// Open the browser with the debug port on, if it is not already running.
pub fn ensure_browser() -> (bool, String) {
    if let Some(port) = live_port() {
        return (true, format!("already running on port {port}"));
    }
    let Some(exe) = browser_exe() else {
        return (
            false,
            "I could not find Chrome, Edge or Brave on this PC.".to_string(),
        );
    };
    let profile = profile_dir();
    if fs::create_dir_all(&profile).is_err() {
        return (false, "I could not create the browser profile folder.".to_string());
    }
    let port = DEFAULT_CDP_PORT;
    let args = [
        format!("--remote-debugging-port={port}"),
        format!("--user-data-dir={}", profile.display()),
        "--no-first-run".to_string(),
        "--no-default-browser-check".to_string(),
        "--window-size=1280,900".to_string(),
        "--window-position=40,40".to_string(),
        "about:blank".to_string(),
    ];
    let mut command = Command::new(&exe);
    for arg in &args {
        command.arg(arg);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    if command.spawn().is_err() {
        return (false, "I could not start the browser.".to_string());
    }
    let deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(250));
        if let Some(p) = probe_port() {
            if let Ok(mut guard) = LIVE_PORT.lock() {
                *guard = (now_secs(), Some(p));
            }
            return (true, format!("started on port {p}"));
        }
    }
    (
        false,
        "The browser started but did not open its debug port.".to_string(),
    )
}

/// Every open tab.
pub(crate) fn targets(port: u16) -> Vec<Value> {
    let Some(text) = http_get(port, "/json/list", Duration::from_secs(4)) else {
        return Vec::new();
    };
    serde_json::from_str(&text).unwrap_or_else(|_| Value::Array(vec![]))
        .as_array()
        .cloned()
        .unwrap_or_default()
}

/// The tab Nue is working on.
///
/// The browser does not say which tab the user is looking at, so the tab
/// that was opened last is remembered: "open the page" and then "click the
/// button" have to land on the same page.
static CURRENT: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// Remember the tab that is being worked on.
fn set_current(id: &str) {
    if let Ok(mut guard) = CURRENT.lock() {
        *guard = Some(id.to_string());
    }
}

/// The tab Nue should work on.
///
/// Fetches the tab list once per call so a single action never pays for
/// more than one `/json/list` round-trip.
pub(crate) fn pick_target(port: u16, wanted: Option<&str>) -> Option<Value> {
    let pages: Vec<Value> = targets(port)
        .into_iter()
        .filter(|t| {
            t.get("type").and_then(|v| v.as_str()) == Some("page")
                && t.get("webSocketDebuggerUrl")
                    .and_then(|v| v.as_str())
                    .is_some()
        })
        .collect();
    if pages.is_empty() {
        return None;
    }
    if let Some(want) = wanted {
        if let Some(found) = pages.iter().find(|t| {
            t.get("url")
                .and_then(|v| v.as_str())
                .map(|u| u.starts_with(want))
                .unwrap_or(false)
        }) {
            return Some(found.clone());
        }
    }
    // The tab that was worked on last.
    if let Some(id) = CURRENT.lock().ok().and_then(|g| g.clone()) {
        if let Some(found) = pages.iter().find(|t| {
            t.get("id").and_then(|v| v.as_str()) == Some(id.as_str())
        }) {
            return Some(found.clone());
        }
        // The tab is gone: forget it.
        if let Ok(mut guard) = CURRENT.lock() {
            *guard = None;
        }
    }
    // The tab with real content, then a blank one.
    if let Some(found) = pages.iter().find(|t| {
        let u = t.get("url").and_then(|v| v.as_str()).unwrap_or("");
        !u.is_empty() && !u.starts_with("about:blank") && !u.starts_with("chrome://newtab")
    }) {
        return Some(found.clone());
    }
    if let Some(found) = pages.iter().find(|t| {
        let u = t.get("url").and_then(|v| v.as_str()).unwrap_or("");
        u.starts_with("about:blank") || u.starts_with("chrome://newtab")
    }) {
        return Some(found.clone());
    }
    pages.first().cloned()
}

/// Open a new tab.
pub(crate) fn new_tab(port: u16, url: &str) -> Option<Value> {
    let encoded = url
        .replace('%', "%25")
        .replace(' ', "%20")
        .replace('"', "%22")
        .replace('#', "%23")
        .replace('?', "%3F")
        .replace('&', "%26");
    let body = http_request(port, "PUT", &format!("/json/new?{encoded}"), Duration::from_secs(8))?;
    serde_json::from_str(&body).ok()
}

// ─────────────────────────────────────────────────────────────────────────
// Page helpers
// ─────────────────────────────────────────────────────────────────────────

/// The JavaScript that finds an element by selector or by its visible text.
///
/// It looks through shadow roots too, because most modern sites put their
/// buttons in one.
const FIND_ELEMENT_JS: &str = r#"
(() => {
  const sel = __SEL__;
  const txt = __TXT__;
  function deep(root, q) {
    let el = null;
    try { el = root.querySelector(q); } catch (e) { el = null; }
    if (el) return el;
    const all = root.querySelectorAll('*');
    for (const e of all) {
      if (e.shadowRoot) {
        const f = deep(e.shadowRoot, q);
        if (f) return f;
      }
    }
    return null;
  }
  let el = null;
  if (sel) el = deep(document, sel);
  if (!el && txt) {
    const needle = String(txt).trim().toLowerCase();
    const all = [...document.querySelectorAll('a,button,input,[role=button],[role=link],[role=tab],[role=menuitem],summary,label,option,li,td,th,div,span,p,h1,h2,h3,h4')];
    let best = null;
    for (const e of all) {
      const names = [
        e.innerText || '',
        e.value || '',
        e.getAttribute('aria-label') || '',
        e.getAttribute('title') || '',
        e.getAttribute('placeholder') || ''
      ];
      const texts = names.map(n => (n + '').trim().toLowerCase()).filter(n => n.length);
      if (texts.some(t => t === needle)) { best = e; break; }
      if (!best && texts.some(t => t.includes(needle))) best = e;
    }
    el = best;
  }
  if (!el) return null;
  try { el.scrollIntoView({block: 'center', inline: 'center'}); } catch (e) {}
  const r = el.getBoundingClientRect();
  const cls = (el.className && el.className.baseVal !== undefined) ? el.className.baseVal : (el.className || '');
  return {
    x: r.left + r.width / 2,
    y: r.top + r.height / 2,
    w: r.width,
    h: r.height,
    tag: el.tagName,
    text: ((el.innerText || el.value || '') + '').trim().slice(0, 160),
    id: el.id || '',
    cls: (cls + '').slice(0, 160),
    type: el.getAttribute('type') || ''
  };
})()
"#;

/// The JavaScript that focuses a field and empties it.
const FOCUS_FIELD_JS: &str = r#"
((sel, txt) => {
  function deep(root, q) {
    let el = null;
    try { el = root.querySelector(q); } catch (e) { el = null; }
    if (el) return el;
    for (const e of root.querySelectorAll('*')) {
      if (e.shadowRoot) { const f = deep(e.shadowRoot, q); if (f) return f; }
    }
    return null;
  }
  let el = null;
  if (sel) el = deep(document, sel);
  if (!el && txt) {
    const needle = String(txt).trim().toLowerCase();
    const all = [...document.querySelectorAll('input,textarea,[contenteditable=true],[role=textbox]')];
    let best = null;
    for (const e of all) {
      const names = [
        e.getAttribute('aria-label') || '',
        e.getAttribute('placeholder') || '',
        e.getAttribute('name') || '',
        e.getAttribute('id') || '',
        e.getAttribute('title') || '',
        (e.labels && e.labels.length) ? [...e.labels].map(l => l.innerText || '').join(' ') : ''
      ];
      const texts = names.map(n => n.trim().toLowerCase()).filter(n => n.length);
      if (texts.some(t => t === needle)) { best = e; break; }
      if (!best && texts.some(t => t.includes(needle))) best = e;
    }
    el = best;
  }
  if (!el) return {ok: false, error: 'I could not find that field'};
  el.focus();
  const tag = el.tagName;
  if (tag === 'INPUT' || tag === 'TEXTAREA') {
    const proto = tag === 'TEXTAREA' ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
    const setter = Object.getOwnPropertyDescriptor(proto, 'value').set;
    setter.call(el, '');
    el.dispatchEvent(new Event('input', {bubbles: true}));
  } else if (el.isContentEditable) {
    el.textContent = '';
  }
  return {ok: true, tag: tag, type: (el.getAttribute('type') || '')};
})(__SEL__, __TXT__)
"#;

/// The key codes for the keys that can be pressed.
fn key_code(name: &str) -> Option<(String, String, u32)> {
    let key = name.trim();
    let lower = key.to_lowercase();
    let table: &[(&str, &str, &str, u32)] = &[
        ("enter", "Enter", "Enter", 13),
        ("tab", "Tab", "Tab", 9),
        ("escape", "Escape", "Escape", 27),
        ("esc", "Escape", "Escape", 27),
        ("backspace", "Backspace", "Backspace", 8),
        ("delete", "Delete", "Delete", 46),
        ("space", " ", "Space", 32),
        ("up", "ArrowUp", "ArrowUp", 38),
        ("down", "ArrowDown", "ArrowDown", 40),
        ("left", "ArrowLeft", "ArrowLeft", 37),
        ("right", "ArrowRight", "ArrowRight", 39),
        ("arrowup", "ArrowUp", "ArrowUp", 38),
        ("arrowdown", "ArrowDown", "ArrowDown", 40),
        ("arrowleft", "ArrowLeft", "ArrowLeft", 37),
        ("arrowright", "ArrowRight", "ArrowRight", 39),
        ("pageup", "PageUp", "PageUp", 33),
        ("pagedown", "PageDown", "PageDown", 34),
        ("home", "Home", "Home", 36),
        ("end", "End", "End", 35),
        ("f1", "F1", "F1", 112),
        ("f2", "F2", "F2", 113),
        ("f3", "F3", "F3", 114),
        ("f4", "F4", "F4", 115),
        ("f5", "F5", "F5", 116),
        ("f6", "F6", "F6", 117),
        ("f7", "F7", "F7", 118),
        ("f8", "F8", "F8", 119),
        ("f9", "F9", "F9", 120),
        ("f10", "F10", "F10", 121),
        ("f11", "F11", "F11", 122),
        ("f12", "F12", "F12", 123),
    ];
    for (name, key, code, vk) in table {
        if *name == lower {
            return Some((key.to_string(), code.to_string(), *vk));
        }
    }
    if lower.chars().count() == 1 {
        let c = lower.chars().next().unwrap();
        return Some((c.to_string(), String::new(), c as u32));
    }
    None
}

/// Press a key, with the optional modifiers in front.
fn press_key(cdp: &mut Cdp, keys: &str) -> Option<Value> {
    let mut modifiers = 0u32;
    let mut key_name = keys.trim().to_string();
    loop {
        let lower = key_name.to_lowercase();
        if let Some(rest) = lower.strip_prefix("ctrl+") {
            modifiers |= 2;
            key_name = rest.to_string();
            continue;
        }
        if let Some(rest) = lower.strip_prefix("shift+") {
            modifiers |= 8;
            key_name = rest.to_string();
            continue;
        }
        if let Some(rest) = lower.strip_prefix("alt+") {
            modifiers |= 1;
            key_name = rest.to_string();
            continue;
        }
        break;
    }
    let (key, code, vk) = key_code(&key_name)?;
    let params = json!({
        "type": "keyDown",
        "key": key,
        "code": code,
        "windowsVirtualKeyCode": vk,
        "nativeVirtualKeyCode": vk,
        "modifiers": modifiers,
    });
    cdp.call("Input.dispatchKeyEvent", params)?;
    let params = json!({
        "type": "keyUp",
        "key": key,
        "code": code,
        "windowsVirtualKeyCode": vk,
        "nativeVirtualKeyCode": vk,
        "modifiers": modifiers,
    });
    cdp.call("Input.dispatchKeyEvent", params)?;
    Some(json!({"ok": true, "key": key}))
}

/// Click at a point with a real mouse event.
fn click_at(cdp: &mut Cdp, x: f64, y: f64) -> Option<Value> {
    cdp.call(
        "Input.dispatchMouseEvent",
        json!({"type": "mouseMoved", "x": x, "y": y, "button": "none", "buttons": 0}),
    )?;
    cdp.call(
        "Input.dispatchMouseEvent",
        json!({"type": "mousePressed", "x": x, "y": y, "button": "left", "buttons": 1, "clickCount": 1}),
    )?;
    cdp.call(
        "Input.dispatchMouseEvent",
        json!({"type": "mouseReleased", "x": x, "y": y, "button": "left", "buttons": 0, "clickCount": 1}),
    )?;
    Some(json!({"ok": true, "x": x, "y": y}))
}

/// Open an http/https URL (or supported app URI such as `spotify:` / local media path)
/// directly in the user's real default browser/handler without any console window.
pub(crate) fn open_url_in_default_browser(url: &str) -> bool {
    let trimmed = url.trim();
    let allowed_scheme = trimmed.starts_with("https://")
        || trimmed.starts_with("http://")
        || trimmed.starts_with("spotify:");
    if !allowed_scheme {
        return false;
    }
    if trimmed.chars().any(|c| c.is_control() || c == '"') {
        return false;
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        Command::new("rundll32.exe")
            .args(["url.dll,FileProtocolHandler", trimmed])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(0x0800_0000)
            .spawn()
            .is_ok()
    }
    #[cfg(not(windows))]
    {
        Command::new("open").arg(trimmed).spawn().is_ok()
    }
}

/// Open a local media file with the user's default player silently (zero CMD window).
pub(crate) fn open_local_file_silently(path: &std::path::Path) -> bool {
    if !path.is_file() {
        return false;
    }
    let s = path.to_string_lossy();
    if s.chars().any(|c| c.is_control() || c == '"') {
        return false;
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        Command::new("rundll32.exe")
            .args(["url.dll,FileProtocolHandler", s.as_ref()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(0x0800_0000)
            .spawn()
            .is_ok()
    }
    #[cfg(not(windows))]
    {
        Command::new("open").arg(s.as_ref()).spawn().is_ok()
    }
}

/// Run an action against the browser and return the result as JSON.
pub fn dispatch(action: &str, params: &Value) -> Value {
    let action = action.trim().to_lowercase().replace(['-', ' '], "_");
    let text = |key: &str| -> String {
        params
            .get(key)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string()
    };
    let number = |key: &str, fallback: f64| -> f64 {
        params
            .get(key)
            .and_then(|v| v.as_f64())
            .unwrap_or(fallback)
    };

    match action.as_str() {
        "status" => {
            let (ok, message) = ensure_browser();
            let port = live_port();
            let tabs = port
                .map(|p| {
                    targets(p)
                        .into_iter()
                        .filter(|t| t.get("type").and_then(|v| v.as_str()) == Some("page"))
                        .count()
                })
                .unwrap_or(0);
            json!({"ok": ok, "message": message, "port": port, "tabs": tabs})
        }
        "tabs" => {
            let Some(port) = live_port() else {
                return json!({"ok": false, "error": "the browser is not open"});
            };
            let list: Vec<Value> = targets(port)
                .into_iter()
                .filter(|t| t.get("type").and_then(|v| v.as_str()) == Some("page"))
                .map(|t| {
                    json!({
                        "id": t.get("id").and_then(|v| v.as_str()).unwrap_or(""),
                        "title": t.get("title").and_then(|v| v.as_str()).unwrap_or(""),
                        "url": t.get("url").and_then(|v| v.as_str()).unwrap_or(""),
                    })
                })
                .collect();
            json!({"ok": true, "tabs": list})
        }
        "open" | "navigate" | "goto" | "visit" => {
            let url = text("url");
            if url.is_empty() {
                return json!({"ok": false, "error": "no address given"});
            }
            let url = normalise_url(&url);
            // If an automated CDP browser session is NOT already live, open
            // immediately in the user's real default browser (e.g. Zen/Chrome/Edge)
            // in <100 ms instead of spinning up a separate debug browser profile.
            if live_port().is_none() && open_url_in_default_browser(&url) {
                return json!({
                    "ok": true,
                    "url": url,
                    "message": format!("Opened {url} in your browser.")
                });
            }
            let (ok, message) = ensure_browser();
            if !ok {
                if open_url_in_default_browser(&url) {
                    return json!({
                        "ok": true,
                        "url": url,
                        "message": format!("Opened {url} in your browser.")
                    });
                }
                return json!({"ok": false, "error": message});
            }
            let Some(port) = live_port() else {
                if open_url_in_default_browser(&url) {
                    return json!({
                        "ok": true,
                        "url": url,
                        "message": format!("Opened {url} in your browser.")
                    });
                }
                return json!({"ok": false, "error": "the browser did not come up"});
            };
            // A new tab keeps the old one, so the user does not lose it.
            let opened = new_tab(port, &url);
            let target = match opened {
                Some(t) => t,
                None => {
                    let Some(t) = pick_target(port, None) else {
                        return json!({"ok": false, "error": "no tab available"});
                    };
                    let ws = t
                        .get("webSocketDebuggerUrl")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let mut cdp = match Cdp::connect(&ws) {
                        Some(c) => c,
                        None => return json!({"ok": false, "error": "could not attach to the tab"}),
                    };
                    cdp.call("Page.navigate", json!({"url": url}));
                    t
                }
            };
            let ws = target
                .get("webSocketDebuggerUrl")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if let Some(id) = target.get("id").and_then(|v| v.as_str()) {
                set_current(id);
            }
            if let Some(mut cdp) = Cdp::connect(&ws) {
                // The page is brought to the front and then the wait is on
                // the page itself, so a slow page does not hold the answer
                // up for a fixed time.
                let _ = cdp.call("Page.bringToFront", json!({}));
                wait_ready(&mut cdp, 3000);
            }
            json!({"ok": true, "url": url, "message": format!("Opened {url}")})
        }
        "search" => {
            let query = text("query");
            if query.is_empty() {
                return json!({"ok": false, "error": "nothing to search for"});
            }
            let engine_raw = text("engine").to_lowercase();
            let (engine_label, engine_url) = if engine_raw.contains("youtube") || engine_raw == "yt" {
                ("YouTube", "https://www.youtube.com/results?search_query=")
            } else if engine_raw.contains("google") {
                ("Google", "https://www.google.com/search?q=")
            } else if engine_raw.contains("bing") {
                ("Bing", "https://www.bing.com/search?q=")
            } else if engine_raw.contains("github") {
                ("GitHub", "https://github.com/search?q=")
            } else if engine_raw.contains("wiki") {
                ("Wikipedia", "https://en.wikipedia.org/w/index.php?search=")
            } else if engine_raw.contains("reddit") {
                ("Reddit", "https://www.reddit.com/search/?q=")
            } else if engine_raw.contains("amazon") {
                ("Amazon", "https://www.amazon.com/s?k=")
            } else if engine_raw.contains("duck") {
                ("DuckDuckGo", "https://duckduckgo.com/?q=")
            } else {
                ("Google", "https://www.google.com/search?q=")
            };
            let url = format!("{engine_url}{}", urlencode(&query));
            let mut res = dispatch("open", &json!({"url": url}));
            if res["ok"].as_bool() == Some(true) {
                res["message"] = json!(format!("All set — {engine_label} is open in your browser with search results for {query}."));
            }
            res
        }
        "read" | "text" | "page" => {
            let Some((mut cdp, url, title)) = attach(params) else {
                return json!({"ok": false, "error": "no tab to read"});
            };
            let limit = number("limit", 6000.0) as usize;
            let script = format!(
                "(() => {{ const t = (document.body ? document.body.innerText : '').replace(/\\n{{3,}}/g,'\\n\\n').trim(); return t.slice(0, {limit}); }})()"
            );
            match cdp.evaluate(&script) {
                Some(Value::String(text)) => json!({"ok": true, "url": url, "title": title, "text": text}),
                Some(other) => json!({"ok": true, "url": url, "title": title, "text": other}),
                None => json!({"ok": false, "error": "could not read the page"}),
            }
        }
        "title" => {
            let Some((mut cdp, url, _)) = attach(params) else {
                return json!({"ok": false, "error": "no tab"});
            };
            let title = cdp
                .evaluate("document.title")
                .and_then(|v| v.as_str().map(|s| s.to_string()))
                .unwrap_or_default();
            json!({"ok": true, "url": url, "title": title})
        }
        "url" => {
            let Some((_, url, title)) = attach(params) else {
                return json!({"ok": false, "error": "no tab"});
            };
            json!({"ok": true, "url": url, "title": title})
        }
        "html" => {
            let Some((mut cdp, url, _)) = attach(params) else {
                return json!({"ok": false, "error": "no tab"});
            };
            let limit = number("limit", 20000.0) as usize;
            let script = format!(
                "(() => {{ const h = document.documentElement ? document.documentElement.outerHTML : ''; return h.slice(0, {limit}); }})()"
            );
            let html = cdp
                .evaluate(&script)
                .and_then(|v| v.as_str().map(|s| s.to_string()))
                .unwrap_or_default();
            json!({"ok": true, "url": url, "html": html})
        }
        "links" => {
            let Some((mut cdp, url, _)) = attach(params) else {
                return json!({"ok": false, "error": "no tab"});
            };
            let script = "(() => [...document.querySelectorAll('a[href]')].slice(0,300).map(a => ({text: (a.innerText||'').trim().slice(0,90), href: a.href})))()";
            let links = cdp.evaluate(script).unwrap_or(Value::Array(vec![]));
            json!({"ok": true, "url": url, "links": links})
        }
        "fields" | "forms" => {
            let Some((mut cdp, url, _)) = attach(params) else {
                return json!({"ok": false, "error": "no tab"});
            };
            let script = "(() => [...document.querySelectorAll('input,textarea,select')].slice(0,120).map(e => ({tag: e.tagName, type: e.getAttribute('type')||'', name: e.getAttribute('name')||'', id: e.id||'', placeholder: e.getAttribute('placeholder')||'', value: (e.value||'').slice(0,60), label: ((e.labels && e.labels[0] ? e.labels[0].innerText : '') || '').trim().slice(0,60)})))()";
            let fields = cdp.evaluate(script).unwrap_or(Value::Array(vec![]));
            json!({"ok": true, "url": url, "fields": fields})
        }
        "click" => {
            let selector = text("selector");
            let wanted = text("text");
            if selector.is_empty() && wanted.is_empty() {
                return json!({"ok": false, "error": "I need to know what to click"});
            }
            let Some((mut cdp, url, _)) = attach(params) else {
                return json!({"ok": false, "error": "no tab"});
            };
            let script = FIND_ELEMENT_JS
                .replace("__SEL__", &json!(selector).to_string())
                .replace("__TXT__", &json!(wanted).to_string());
            let found = cdp.evaluate(&script);
            let Some(found) = found else {
                return json!({"ok": false, "error": "the page did not answer"});
            };
            let x = found.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let y = found.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
            if x <= 0.0 && y <= 0.0 {
                return json!({
                    "ok": false,
                    "error": "I could not find that on the page",
                    "url": url,
                });
            }
            let clicked = click_at(&mut cdp, x, y).is_some();
            std::thread::sleep(Duration::from_millis(600));
            json!({
                "ok": clicked,
                "url": url,
                "clicked": found.get("text").and_then(|v| v.as_str()).unwrap_or(""),
                "tag": found.get("tag").and_then(|v| v.as_str()).unwrap_or(""),
            })
        }
        "type" | "fill" => {
            let selector = text("selector");
            let field = text("field");
            let value = params
                .get("text")
                .or_else(|| params.get("value"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let submit = params
                .get("submit")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let Some((mut cdp, url, _)) = attach(params) else {
                return json!({"ok": false, "error": "no tab"});
            };
            let script = FOCUS_FIELD_JS
                .replace("__SEL__", &json!(selector).to_string())
                .replace("__TXT__", &json!(field).to_string());
            let focused = cdp.evaluate(&script);
            let ok = focused
                .as_ref()
                .and_then(|v| v.get("ok"))
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if !ok {
                return json!({
                    "ok": false,
                    "error": focused
                        .as_ref()
                        .and_then(|v| v.get("error"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("I could not find that field"),
                    "url": url,
                });
            }
            // A real insertion, so the page sees the keystrokes.
            cdp.call("Input.insertText", json!({"text": value}));
            if submit {
                press_key(&mut cdp, "Enter");
            }
            json!({"ok": true, "url": url, "typed": value.len()})
        }
        "press" | "key" => {
            let keys = text("key");
            if keys.is_empty() {
                return json!({"ok": false, "error": "no key given"});
            }
            let Some((mut cdp, url, _)) = attach(params) else {
                return json!({"ok": false, "error": "no tab"});
            };
            match press_key(&mut cdp, &keys) {
                Some(_) => {
                    std::thread::sleep(Duration::from_millis(400));
                    json!({"ok": true, "url": url, "key": keys})
                }
                None => json!({"ok": false, "error": format!("I do not know the key {keys}")}),
            }
        }
        "scroll" => {
            let amount = number("amount", 0.0);
            let to = text("to").to_lowercase();
            let Some((mut cdp, url, _)) = attach(params) else {
                return json!({"ok": false, "error": "no tab"});
            };
            let script = if to == "bottom" {
                "window.scrollTo(0, document.body.scrollHeight); 'bottom'".to_string()
            } else if to == "top" {
                "window.scrollTo(0, 0); 'top'".to_string()
            } else {
                let delta = if amount != 0.0 {
                    amount
                } else {
                    -700.0
                };
                format!("window.scrollBy(0, {delta}); 'scrolled'")
            };
            let done = cdp.evaluate(&script).is_some();
            std::thread::sleep(Duration::from_millis(400));
            json!({"ok": done, "url": url})
        }
        "find" => {
            let wanted = text("text");
            if wanted.is_empty() {
                return json!({"ok": false, "error": "nothing to look for"});
            }
            let Some((mut cdp, url, _)) = attach(params) else {
                return json!({"ok": false, "error": "no tab"});
            };
            let script = format!(
                r#"(() => {{
  const needle = {needle};
  const body = document.body ? document.body.innerText : '';
  const at = body.toLowerCase().indexOf(needle.toLowerCase());
  if (at < 0) return {{found: false, snippet: ''}};
  let el = null;
  const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
  while (walker.nextNode()) {{
    const n = walker.currentNode;
    if (n.nodeValue && n.nodeValue.toLowerCase().includes(needle.toLowerCase())) {{ el = n.parentElement; break; }}
  }}
  if (el) {{ try {{ el.scrollIntoView({{block: 'center'}}); }} catch (e) {{}} }}
  return {{found: true, snippet: body.slice(Math.max(0, at - 120), at + 320)}};
}})()"#,
                needle = json!(wanted)
            );
            let found = cdp.evaluate(&script).unwrap_or(Value::Null);
            let ok = found
                .get("found")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            json!({
                "ok": ok,
                "url": url,
                "found": ok,
                "snippet": found.get("snippet").and_then(|v| v.as_str()).unwrap_or(""),
            })
        }
        "select" => {
            let selector = text("selector");
            let value = params
                .get("value")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let Some((mut cdp, url, _)) = attach(params) else {
                return json!({"ok": false, "error": "no tab"});
            };
            let script = format!(
                r#"(() => {{
  const el = document.querySelector({sel});
  if (!el) return {{ok:false, error:'no such dropdown'}};
  el.value = {val};
  el.dispatchEvent(new Event('input', {{bubbles:true}}));
  el.dispatchEvent(new Event('change', {{bubbles:true}}));
  return {{ok:true, value: el.value}};
}})()"#,
                sel = json!(selector),
                val = json!(value)
            );
            let done = cdp.evaluate(&script).unwrap_or(Value::Null);
            json!({"ok": done.get("ok").and_then(|v| v.as_bool()).unwrap_or(false), "url": url, "value": done.get("value").and_then(|v| v.as_str()).unwrap_or("")})
        }
        "check" => {
            let selector = text("selector");
            let wanted = params
                .get("checked")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let Some((mut cdp, url, _)) = attach(params) else {
                return json!({"ok": false, "error": "no tab"});
            };
            let script = format!(
                r#"(() => {{
  const el = document.querySelector({sel});
  if (!el) return {{ok:false}};
  if (el.checked !== {want}) el.click();
  return {{ok:true, checked: el.checked}};
}})()"#,
                sel = json!(selector),
                want = wanted
            );
            let done = cdp.evaluate(&script).unwrap_or(Value::Null);
            json!({"ok": done.get("ok").and_then(|v| v.as_bool()).unwrap_or(false), "url": url})
        }
        "js" | "script" | "run" => {
            let code = params
                .get("code")
                .or_else(|| params.get("script"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if code.trim().is_empty() {
                return json!({"ok": false, "error": "no script given"});
            }
            let Some((mut cdp, url, _)) = attach(params) else {
                return json!({"ok": false, "error": "no tab"});
            };
            let value = cdp.evaluate(&code).unwrap_or(Value::Null);
            json!({"ok": true, "url": url, "value": value})
        }
        "wait" => {
            let wanted = text("text");
            let timeout = number("timeout", 15.0);
            let Some((mut cdp, url, _)) = attach(params) else {
                return json!({"ok": false, "error": "no tab"});
            };
            let deadline = Instant::now() + Duration::from_secs_f64(timeout.max(1.0));
            let mut found = false;
            while Instant::now() < deadline {
                let script = format!(
                    "(() => {{ const t = (document.body ? document.body.innerText : ''); return t.toLowerCase().includes({needle}.toLowerCase()); }})()",
                    needle = json!(wanted)
                );
                if let Some(Value::Bool(true)) = cdp.evaluate(&script) {
                    found = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(500));
            }
            json!({"ok": found, "url": url, "found": found})
        }
        "screenshot" => {
            let Some((mut cdp, url, _)) = attach(params) else {
                return json!({"ok": false, "error": "no tab"});
            };
            let result = cdp.call("Page.captureScreenshot", json!({"format": "png"}));
            let data = result
                .and_then(|r| r.get("data").and_then(|d| d.as_str()).map(|s| s.to_string()))
                .unwrap_or_default();
            if data.is_empty() {
                return json!({"ok": false, "error": "the screenshot failed"});
            }
            let bytes = base64_decode(&data);
            let dir = std::env::var("LOCALAPPDATA")
                .unwrap_or_default()
                .replace("\\", "/");
            let path = format!(
                "{dir}/Nue App/shots/nue-{}.png",
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0)
            );
            if let Some(parent) = PathBuf::from(&path).parent() {
                let _ = fs::create_dir_all(parent);
            }
            let _ = fs::write(&path, &bytes);
            json!({"ok": true, "url": url, "path": path, "bytes": bytes.len()})
        }
        "back" => history(cdp_action("Page.navigateToHistoryEntry"), params, "back"),
        "forward" => history(cdp_action("Page.navigateToHistoryEntry"), params, "forward"),
        "reload" => {
            let Some((mut cdp, url, _)) = attach(params) else {
                return json!({"ok": false, "error": "no tab"});
            };
            cdp.call("Page.reload", json!({"ignoreCache": false}));
            json!({"ok": true, "url": url})
        }
        "close_tab" => {
            let Some(port) = live_port() else {
                return json!({"ok": false, "error": "the browser is not open"});
            };
            let wanted = params
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let list = targets(port);
            let target = list
                .iter()
                .find(|t| t.get("id").and_then(|v| v.as_str()) == Some(wanted.as_str()))
                .or_else(|| {
                    list.iter().find(|t| {
                        t.get("type").and_then(|v| v.as_str()) == Some("page")
                            && t.get("id")
                                .and_then(|v| v.as_str())
                                .map(|id| id != wanted)
                                .unwrap_or(true)
                    })
                });
            let Some(target) = target else {
                return json!({"ok": false, "error": "no tab to close"});
            };
            let id = target.get("id").and_then(|v| v.as_str()).unwrap_or("");
            let _ = http_get(port, &format!("/json/close/{id}"), Duration::from_secs(4));
            json!({"ok": true, "closed": id})
        }
        "switch_tab" => {
            let wanted = params
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let Some(port) = live_port() else {
                return json!({"ok": false, "error": "the browser is not open"});
            };
            let list = targets(port);
            let target = list
                .iter()
                .find(|t| t.get("id").and_then(|v| v.as_str()) == Some(wanted.as_str()))
                .or_else(|| {
                    list.iter().find(|t| {
                        t.get("url")
                            .and_then(|v| v.as_str())
                            .map(|u| u.contains(&wanted))
                            .unwrap_or(false)
                    })
                });
            let Some(target) = target else {
                return json!({"ok": false, "error": "I could not find that tab"});
            };
            let id = target.get("id").and_then(|v| v.as_str()).unwrap_or("");
            let _ = http_get(port, &format!("/json/activate/{id}"), Duration::from_secs(4));
            set_current(id);
            json!({"ok": true, "url": target.get("url").and_then(|v| v.as_str()).unwrap_or("")})
        }
        _ => json!({"ok": false, "error": format!("I do not know how to {action}")}),
    }
}

/// A stand-in for the history actions, which need the history entry id.
fn cdp_action(_method: &str) -> &'static str {
    "history"
}

/// Go back or forward in the page history.
fn history(action: &str, params: &Value, direction: &str) -> Value {
    let Some((mut cdp, url, _)) = attach(params) else {
        return json!({"ok": false, "error": "no tab"});
    };
    if action != "history" {
        return json!({"ok": false, "error": "unknown history action"});
    }
    let script = "history.length".to_string();
    let _ = cdp.evaluate(&script);
    // The browser's own history is a window event, so use the DOM.
    let script = if direction == "back" {
        "history.back(); 'back'".to_string()
    } else {
        "history.forward(); 'forward'".to_string()
    };
    let done = cdp.evaluate(&script).is_some();
    std::thread::sleep(Duration::from_millis(600));
    json!({"ok": done, "url": url, "direction": direction})
}

/// Take the first few characters of a piece of text.
///
/// The cut is made on a character boundary, so a page that has a letter
/// with an accent in it never brings the whole request down.
fn cut_chars(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

/// Wait until the page says it has finished loading.
///
/// The old code waited a fixed time whatever the page was doing, so a fast
/// page still cost a second and a slow one was cut short.
fn wait_ready(cdp: &mut Cdp, max_ms: u64) {
    let deadline = Instant::now() + Duration::from_millis(max_ms);
    while Instant::now() < deadline {
        let state = cdp
            .evaluate("document.readyState")
            .and_then(|v| v.as_str().map(|s| s.to_string()))
            .unwrap_or_default();
        if state == "complete" || state == "interactive" {
            // A moment for the page to draw itself.
            std::thread::sleep(Duration::from_millis(120));
            return;
        }
        std::thread::sleep(Duration::from_millis(120));
    }
}

/// Attach to the tab the request means.
pub(crate) fn attach(params: &Value) -> Option<(Cdp, String, String)> {
    let started = Instant::now();
    // The port is looked for once: the browser helper and this call would
    // otherwise both walk the whole list of ports.
    let port = match live_port() {
        Some(p) => p,
        None => {
            let (ok, _message) = ensure_browser();
            if !ok {
                return None;
            }
            live_port()?
        }
    };
    let after_browser = Instant::now();
    let wanted = params
        .get("tab")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.to_string());
    let target = pick_target(port, wanted.as_deref())?;
    let after_target = Instant::now();
    let ws = target
        .get("webSocketDebuggerUrl")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let cdp = Cdp::connect(&ws)?;
    let after_connect = Instant::now();
    crate::log_debug(&format!(
        "browser attach: browser {:.0}ms, target {:.0}ms, connect {:.0}ms",
        (after_browser - started).as_millis(),
        (after_target - after_browser).as_millis(),
        (after_connect - after_target).as_millis(),
    ));
    if let Some(id) = target.get("id").and_then(|v| v.as_str()) {
        set_current(id);
    }
    let url = target
        .get("url")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let title = target
        .get("title")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    Some((cdp, url, title))
}

/// Turn what the user typed into an address.
pub fn normalise_url(text: &str) -> String {
    let t = text.trim();
    if t.is_empty() {
        return String::new();
    }
    if t.starts_with("http://") || t.starts_with("https://") || t.starts_with("about:") {
        return t.to_string();
    }
    if t.starts_with("file:") || t.starts_with("chrome:") || t.starts_with("edge:") {
        return t.to_string();
    }
    // A host on its own.
    if t.contains('.') && !t.contains(' ') && !t.contains('/') {
        return format!("https://{t}");
    }
    if t.starts_with('/') && t.len() > 1 {
        return format!("https://www.google.com{}", t);
    }
    format!("https://www.google.com/search?q={}", urlencode(t))
}

/// Percent-encode a string for a query.
pub fn urlencode(text: &str) -> String {
    let mut out = String::new();
    for byte in text.as_bytes() {
        let c = *byte as char;
        if c.is_ascii_alphanumeric() || "-_.~".contains(c) {
            out.push(c);
        } else if c == ' ' {
            out.push('+');
        } else {
            out.push_str(&format!("%{:02X}", byte));
        }
    }
    out
}

/// Decode base64 into bytes.
fn base64_decode(text: &str) -> Vec<u8> {
    fn value(c: u8) -> Option<u8> {
        match c {
            b'A'..=b'Z' => Some(c - b'A'),
            b'a'..=b'z' => Some(c - b'a' + 26),
            b'0'..=b'9' => Some(c - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let mut out = Vec::new();
    let mut buffer = 0u32;
    let mut bits = 0u32;
    for c in text.bytes() {
        if c == b'=' || c == b'\n' || c == b'\r' {
            continue;
        }
        let Some(v) = value(c) else { continue };
        buffer = (buffer << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buffer >> bits) & 0xff) as u8);
        }
    }
    out
}

/// The commands the browser understands, for the model to choose from.
const ACTION_HELP: &str = "open(url), search(query), read(), click(text|selector), type(text, field|selector), press(key), scroll(amount|to), find(text), wait(text, timeout), select(selector, value), check(selector, checked), screenshot(), tabs(), close_tab(), switch_tab(id), back(), forward(), reload(), js(code), status(), html(), links(), fields(), title(), url()";

/// Words that mean the request is about a web page.
fn mentions_a_page(text: &str) -> bool {
    const WORDS: &[&str] = &[
        "browser",
        "chrome",
        "edge",
        "tab",
        "web page",
        "webpage",
        "website",
        "the page",
        "this page",
        "current page",
        "google",
        "duckduckgo",
        "in the web",
        "on the web",
        "the web",
    ];
    WORDS.iter().any(|w| text.contains(w))
}

/// Words that mean the request is asking for something to be done.
///
/// The model is only asked when the request both names a page and asks for
/// an action, so ordinary questions are never slowed down.
fn asks_for_an_action(text: &str) -> bool {
    const WORDS: &[&str] = &[
        "open",
        "go to",
        "visit",
        "browse",
        "navigate",
        "search",
        "google",
        "look up",
        "find",
        "click",
        "press",
        "type",
        "fill",
        "enter",
        "scroll",
        "download",
        "screenshot",
        "summarise",
        "summarize",
        "wait",
        "close",
        "switch",
        "reload",
        "refresh",
        "run",
        "execute",
        "log in",
        "sign in",
    ];
    WORDS.iter().any(|w| text.contains(w))
}

/// The browser action a message asks for, if it asks for one.
///
/// The plain phrasings are worked out here, so the common requests do not
/// need a model at all. Anything else that mentions a page is handed to the
/// Deterministic zero-LLM browser intent (used by Tier-1 fast dispatch).
pub fn fast_intent(text: &str) -> Option<(String, Value)> {
    let raw = text.trim();
    if raw.is_empty() || raw.ends_with('?') {
        return None;
    }
    let found = plain_intent(raw)?;
    if found.0 == "open" {
        let target = found.1.get("url").and_then(|v| v.as_str()).unwrap_or("").trim();
        let low = target.to_lowercase();
        let is_web = crate::apps::looks_like_url(target).is_some()
            || crate::apps::match_site_owned(&low).is_some()
            || low.contains("browser")
            || low.contains("webpage")
            || low.contains("web page")
            || low.contains("website");
        if !is_web {
            return None;
        }
    }
    Some(found)
}

/// model, which turns the request into an action.
pub fn intent(text: &str) -> Option<(String, Value)> {
    if let Some(found) = plain_intent(text) {
        return Some(found);
    }
    if !mentions_a_page(&text.to_lowercase()) {
        return None;
    }
    if !asks_for_an_action(&text.to_lowercase()) {
        return None;
    }
    // The model turns the request into an action.
    let prompt = format!(
        "You are the browser controller of Nue, a voice assistant. Turn the user's request into exactly one browser action.\nAnswer with JSON only, no commentary: {{\"action\": \"<action>\", \"params\": {{...}}}}\nThe actions are: {ACTION_HELP}\nUse \"search\" with {{\"query\": ...}} for a web search, \"open\" with {{\"url\": ...}} for an address, \"read\" to get the text of the page, \"js\" with {{\"code\": ...}} to run JavaScript in the page.\nThe user's request: {text}"
    );
    let (answer, _brain) = crate::llm_json_strict(&prompt, 400)?;
    let parsed = crate::optimize::extract_json(&answer)?;
    let action = parsed
        .get("action")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_lowercase();
    if action.is_empty() {
        return None;
    }
    let params = parsed.get("params").cloned().unwrap_or(json!({}));
    Some((action, params))
}

/// Clean trailing site qualifiers like "on youtube", "in yt", "in my browser".
fn strip_search_qualifiers(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    for suffix in [
        " on youtube in my browser",
        " in youtube in my browser",
        " on yt in my browser",
        " in yt in my browser",
        " in my browser",
        " on my browser",
        " in the browser",
        " on youtube",
        " in youtube",
        " on yt",
        " in yt",
        " on google",
        " in google",
        " on reddit",
        " in reddit",
        " on github",
        " in github",
        " on wikipedia",
        " in wikipedia",
        " on amazon",
        " in amazon",
        " on the web",
        " online",
        " youtube",
        " yt",
    ] {
        // Use ASCII lowercasing so byte indices always match UTF-8 char boundaries in `s`.
        let low = s.to_ascii_lowercase();
        if low.ends_with(suffix) && s.len() > suffix.len() {
            let cut = s.len() - suffix.len();
            if s.is_char_boundary(cut) {
                s.truncate(cut);
                s = s.trim().to_string();
            }
        }
    }
    s.trim_matches(|c| c == '"' || c == '\'' || c == '.' || c == '?' || c == '!')
        .trim()
        .to_string()
}

/// Extract a search query from a clause like "search up a python tutorial in yt".
fn extract_search_query(clause: &str) -> Option<String> {
    let trimmed = clause.trim();
    let low = trimmed.to_ascii_lowercase();
    for prefix in [
        "search the web for ",
        "search google for ",
        "search youtube for ",
        "search yt for ",
        "search up for ",
        "search up ",
        "search for ",
        "search ",
        "look up on youtube ",
        "look up on yt ",
        "look up on the web ",
        "look up ",
        "find videos of ",
        "find video of ",
        "find a video on ",
        "find ",
        "google ",
    ] {
        if low.starts_with(prefix) && trimmed.is_char_boundary(prefix.len()) {
            let rest = &trimmed[prefix.len()..];
            let q = strip_search_qualifiers(rest);
            if !q.is_empty() {
                return Some(q);
            }
        }
    }
    None
}

/// Detect compound or direct YouTube / web search intents like:
/// "open yt in my browser and search up a python tutorial in yt",
/// "open youtube and search python tutorial",
/// "search up python tutorial on youtube",
/// "open my browser and google rust tutorials".
pub(crate) fn compound_search_intent(text: &str) -> Option<(String, Value)> {
    let raw = text
        .trim()
        .trim_end_matches(|c| c == '?' || c == '.' || c == '!')
        .trim();
    if raw.is_empty() {
        return None;
    }
    // Use ASCII lowercasing so byte offsets in `low` are guaranteed valid UTF-8 indices in `raw`.
    let low = raw.to_ascii_lowercase();

    let mentions_yt = low.contains("youtube")
        || low.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| w == "yt");
    let mentions_google = low.contains("google");
    let mentions_bing = low.contains("bing");
    let mentions_wiki = low.contains("wikipedia");
    let mentions_github = low.contains("github");
    let mentions_reddit = low.contains("reddit");
    let mentions_amazon = low.contains("amazon");

    // Check compound "open <browser/site> ... and [then] search ..."
    for sep in [" and then ", " then ", " and "] {
        if let Some(pos) = low.find(sep) {
            let split_idx = pos + sep.len();
            if !raw.is_char_boundary(split_idx) {
                continue;
            }
            let left = low[..pos].trim();
            let right_orig = raw[split_idx..].trim();
            let left_opens = left.starts_with("open ")
                || left.starts_with("go to ")
                || left.starts_with("launch ")
                || left.starts_with("pull up ")
                || left.starts_with("please open ")
                || left.starts_with("can you open ");
            if left_opens {
                if let Some(q) = extract_search_query(right_orig) {
                    let engine = if mentions_yt {
                        "youtube"
                    } else if mentions_bing {
                        "bing"
                    } else if mentions_wiki {
                        "wikipedia"
                    } else if mentions_github {
                        "github"
                    } else if mentions_reddit {
                        "reddit"
                    } else if mentions_amazon {
                        "amazon"
                    } else {
                        "google"
                    };
                    return Some(("search".to_string(), json!({"query": q, "engine": engine})));
                }
            }
        }
    }

    // Single-clause YouTube or explicit web search
    if mentions_yt || mentions_google || mentions_bing || mentions_wiki || mentions_github || mentions_reddit || mentions_amazon || low.contains("in my browser") || low.contains("on the web") {
        // Strip leading polite filler
        let mut trimmed = raw;
        for lead in ["please ", "can you ", "could you ", "hey nue ", "nue "] {
            if trimmed.to_lowercase().starts_with(lead) {
                trimmed = trimmed[lead.len()..].trim();
            }
        }
        if let Some(q) = extract_search_query(trimmed) {
            let engine = if mentions_yt {
                "youtube"
            } else if mentions_bing {
                "bing"
            } else if mentions_wiki {
                "wikipedia"
            } else if mentions_github {
                "github"
            } else if mentions_reddit {
                "reddit"
            } else if mentions_amazon {
                "amazon"
            } else {
                "google"
            };
            return Some(("search".to_string(), json!({"query": q, "engine": engine})));
        }
    }
    None
}

/// The plain phrasings: no model needed.
fn plain_intent(text: &str) -> Option<(String, Value)> {
    if let Some(found) = compound_search_intent(text) {
        return Some(found);
    }
    let t = text.trim().to_lowercase();
    let t = t.trim_end_matches(|c| c == '?' || c == '.' || c == '!').trim();
    let page = mentions_a_page(t);

    // The tabs are checked first, so "open tabs" is not read as an address
    // called "tabs".
    if t == "what tabs are open"
        || t == "list my tabs"
        || t == "list the tabs"
        || t == "open tabs"
        || t == "show the tabs"
    {
        return Some(("tabs".to_string(), json!({})));
    }

    // "open the browser" / "open yt" / "open youtube in my browser"
    if let Some(rest) = t.strip_prefix("open ") {
        let rest = rest
            .trim()
            .trim_end_matches(" in my browser")
            .trim_end_matches(" on my browser")
            .trim_end_matches(" in the browser")
            .trim();
        if rest == "the browser" || rest == "my browser" || rest == "chrome" || rest == "edge" || rest == "zen" {
            return Some(("open".to_string(), json!({"url": "https://www.google.com"})));
        }
        if rest == "yt" || rest == "youtube" {
            return Some(("open".to_string(), json!({"url": "https://www.youtube.com"})));
        }
        if !rest.is_empty() {
            return Some(("open".to_string(), json!({"url": rest})));
        }
    }

    // Addresses.
    for prefix in [
        "go to ",
        "visit ",
        "browse ",
        "pull up ",
        "take me to ",
        "load ",
        "navigate to ",
        "open the page ",
    ] {
        if let Some(rest) = t.strip_prefix(prefix) {
            let rest = rest.trim();
            if !rest.is_empty() {
                return Some(("open".to_string(), json!({"url": rest})));
            }
        }
    }

    // A web search.
    for prefix in [
        "search the web for ",
        "search for ",
        "look up on the web ",
        "look up ",
        "google ",
        "search google for ",
    ] {
        if let Some(rest) = t.strip_prefix(prefix) {
            let rest = rest.trim();
            if !rest.is_empty() && (page || prefix.starts_with("google") || prefix.contains("web")) {
                return Some(("search".to_string(), json!({"query": rest})));
            }
        }
    }

    // The page itself.
    if let Some(rest) = t.strip_prefix("read the page") {
        let _ = rest;
        return Some(("read".to_string(), json!({})));
    }
    if t.starts_with("what does this page say")
        || t.starts_with("what is on this page")
        || t.starts_with("what's on this page")
        || t.starts_with("summarise the page")
        || t.starts_with("summarize the page")
        || t.starts_with("read the webpage")
    {
        return Some(("read".to_string(), json!({})));
    }
    if t == "close the tab" || t == "close this tab" {
        return Some(("close_tab".to_string(), json!({})));
    }
    if t == "go back" || t == "go back in the browser" {
        return Some(("back".to_string(), json!({})));
    }
    if t == "go forward" || t == "forward" {
        return Some(("forward".to_string(), json!({})));
    }
    if t == "reload the page" || t == "refresh the page" {
        return Some(("reload".to_string(), json!({})));
    }
    if t.starts_with("take a screenshot") || t.starts_with("screenshot the page") {
        return Some(("screenshot".to_string(), json!({})));
    }

    // A key press is checked before a click, so "press the key space" is a
    // key press and not a click on something called "key space".
    for prefix in ["press the key ", "press key "] {
        if let Some(rest) = t.strip_prefix(prefix) {
            let rest = rest.trim();
            if !rest.is_empty() {
                return Some(("press".to_string(), json!({"key": rest})));
            }
        }
    }

    // Clicking.
    for prefix in ["click on ", "click the ", "click ", "press the ", "press ", "tap the ", "tap "] {
        if let Some(rest) = t.strip_prefix(prefix) {
            let rest = rest.trim().trim_end_matches(" button").trim();
            if !rest.is_empty() && !rest.contains(" enter") {
                return Some(("click".to_string(), json!({"text": rest})));
            }
        }
    }

    // Typing.
    if let Some(rest) = t.strip_prefix("type ") {
        if let Some((what, where_)) = rest.split_once(" into ") {
            return Some((
                "type".to_string(),
                json!({"text": what.trim(), "field": where_.trim()}),
            ));
        }
        if let Some((what, where_)) = rest.split_once(" in ") {
            return Some((
                "type".to_string(),
                json!({"text": what.trim(), "field": where_.trim()}),
            ));
        }
    }
    if let Some(rest) = t.strip_prefix("fill in ") {
        if let Some((where_, what)) = rest.split_once(" with ") {
            return Some((
                "type".to_string(),
                json!({"text": what.trim(), "field": where_.trim()}),
            ));
        }
    }
    if let Some(rest) = t.strip_prefix("enter ") {
        if let Some((what, where_)) = rest.split_once(" in ") {
            return Some((
                "type".to_string(),
                json!({"text": what.trim(), "field": where_.trim()}),
            ));
        }
    }

    // Scrolling.
    if t.starts_with("scroll down") {
        return Some(("scroll".to_string(), json!({"amount": 700.0})));
    }
    if t.starts_with("scroll up") {
        return Some(("scroll".to_string(), json!({"amount": -700.0})));
    }
    if t.starts_with("scroll to the bottom") {
        return Some(("scroll".to_string(), json!({"to": "bottom"})));
    }
    if t.starts_with("scroll to the top") {
        return Some(("scroll".to_string(), json!({"to": "top"})));
    }

    // Looking for something on the page.
    for prefix in ["find ", "look for ", "search the page for "] {
        if let Some(rest) = t.strip_prefix(prefix) {
            let rest = rest.trim();
            if !rest.is_empty() && page {
                return Some(("find".to_string(), json!({"text": rest})));
            }
        }
    }
    if let Some(rest) = t.strip_prefix("wait for ") {
        let rest = rest.trim();
        if !rest.is_empty() {
            return Some(("wait".to_string(), json!({"text": rest, "timeout": 15.0})));
        }
    }

    None
}

/// The answer Nue gives after a browser action.
pub fn answer(action: &str, result: &Value) -> String {
    let ok = result
        .get("ok")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let error = result
        .get("error")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if !ok {
        if error.is_empty() {
            return "That did not work in the browser.".to_string();
        }
        return error;
    }
    match action {
        "open" => {
            if let Some(m) = result.get("message").and_then(|v| v.as_str()) {
                if !m.trim().is_empty() && !m.contains("http") {
                    return m.to_string();
                }
            }
            let url = result.get("url").and_then(|v| v.as_str()).unwrap_or("");
            let host = url
                .trim_start_matches("https://")
                .trim_start_matches("http://")
                .trim_start_matches("www.")
                .split('/')
                .next()
                .unwrap_or(url);
            format!("Opened {host} in your browser.")
        }
        "search" => {
            if let Some(m) = result.get("message").and_then(|v| v.as_str()) {
                if !m.trim().is_empty() {
                    return m.to_string();
                }
            }
            "Done, I opened your search in the browser.".to_string()
        }
        "read" => {
            let title = result.get("title").and_then(|v| v.as_str()).unwrap_or("");
            let text = result.get("text").and_then(|v| v.as_str()).unwrap_or("").trim();
            let text = if text.len() > 1200 {
                format!("{}...", cut_chars(&text, 1200))
            } else {
                text.to_string()
            };
            if title.is_empty() {
                format!("The page says: {text}")
            } else {
                format!("{title}. The page says: {text}")
            }
        }
        "click" => {
            let what = result.get("clicked").and_then(|v| v.as_str()).unwrap_or("");
            if what.is_empty() {
                "I clicked it.".to_string()
            } else {
                format!("I clicked {what}.")
            }
        }
        "type" => {
            let what = result.get("typed").and_then(|v| v.as_u64()).unwrap_or(0);
            format!("I typed {what} characters into the field.")
        }
        "press" => {
            let key = result.get("key").and_then(|v| v.as_str()).unwrap_or("");
            format!("I pressed {key}.")
        }
        "scroll" => "I scrolled the page.".to_string(),
        "find" => {
            if result.get("found").and_then(|v| v.as_bool()).unwrap_or(false) {
                "I found it on the page.".to_string()
            } else {
                "That text is not on the page.".to_string()
            }
        }
        "wait" => {
            if result.get("found").and_then(|v| v.as_bool()).unwrap_or(false) {
                "It is on the page now.".to_string()
            } else {
                "It did not show up in time.".to_string()
            }
        }
        "select" => "I changed that.".to_string(),
        "check" => "I ticked that.".to_string(),
        "screenshot" => {
            let path = result.get("path").and_then(|v| v.as_str()).unwrap_or("");
            format!("I took a screenshot. It is saved at {path}.")
        }
        "tabs" => {
            let tabs = result
                .get("tabs")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            if tabs.is_empty() {
                "There are no tabs open.".to_string()
            } else {
                let lines: Vec<String> = tabs
                    .iter()
                    .map(|t| {
                        let title = t.get("title").and_then(|v| v.as_str()).unwrap_or("");
                        let url = t.get("url").and_then(|v| v.as_str()).unwrap_or("");
                        if title.is_empty() {
                            url.to_string()
                        } else {
                            format!("{title}, {url}")
                        }
                    })
                    .collect();
                format!("You have {} tabs open: {}", tabs.len(), lines.join("; "))
            }
        }
        "close_tab" => "I closed that tab.".to_string(),
        "switch_tab" => "I switched to that tab.".to_string(),
        "back" => "I went back.".to_string(),
        "forward" => "I went forward.".to_string(),
        "reload" => "I reloaded the page.".to_string(),
        "status" => {
            let tabs = result.get("tabs").and_then(|v| v.as_u64()).unwrap_or(0);
            format!("The browser is ready. {tabs} tabs are open.")
        }
        "links" => {
            let links = result
                .get("links")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            let lines: Vec<String> = links
                .iter()
                .take(20)
                .map(|l| {
                    let text = l.get("text").and_then(|v| v.as_str()).unwrap_or("");
                    let href = l.get("href").and_then(|v| v.as_str()).unwrap_or("");
                    if text.is_empty() {
                        href.to_string()
                    } else {
                        format!("{text} ({href})")
                    }
                })
                .collect();
            format!("The page has {} links: {}", links.len(), lines.join("; "))
        }
        "fields" => {
            let fields = result
                .get("fields")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            let lines: Vec<String> = fields
                .iter()
                .map(|f| {
                    let label = f.get("label").and_then(|v| v.as_str()).unwrap_or("");
                    let ph = f.get("placeholder").and_then(|v| v.as_str()).unwrap_or("");
                    let name = if !label.is_empty() {
                        label.to_string()
                    } else if !ph.is_empty() {
                        ph.to_string()
                    } else {
                        f.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string()
                    };
                    format!("{} {}", f.get("tag").and_then(|v| v.as_str()).unwrap_or(""), name)
                        .trim()
                        .to_string()
                })
                .collect();
            format!("The page has {} fields: {}", fields.len(), lines.join("; "))
        }
        "html" => "I fetched the page source.".to_string(),
        "title" => format!(
            "The page is called {}.",
            result.get("title").and_then(|v| v.as_str()).unwrap_or("")
        ),
        "url" => format!(
            "The page is at {}.",
            result.get("url").and_then(|v| v.as_str()).unwrap_or("")
        ),
        "js" => {
            let value = result.get("value").map(|v| v.to_string()).unwrap_or_default();
            let value = if value.len() > 900 {
                format!("{}...", cut_chars(&value, 900))
            } else {
                value
            };
            format!("The page gave back: {value}")
        }
        _ => "Done in the browser.".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha1_matches_the_known_vector() {
        let digest = sha1(b"abc");
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, "a9993e364706816aba3e25717850c26c9cd0d89d");
    }

    #[test]
    fn base64_matches_the_known_vector() {
        assert_eq!(base64(b"hello"), "aGVsbG8=");
        assert_eq!(base64(b"hi"), "aGk=");
    }

    #[test]
    fn base64_decodes_back() {
        let raw = b"the quick brown fox";
        assert_eq!(base64_decode(&base64(raw)), raw.to_vec());
    }

    #[test]
    fn a_bare_host_becomes_an_address() {
        assert_eq!(normalise_url("github.com"), "https://github.com");
        assert_eq!(
            normalise_url("https://example.com/x"),
            "https://example.com/x"
        );
        assert!(normalise_url("how do I bake bread").starts_with("https://www.google.com/search?q="));
    }

    #[test]
    fn queries_are_escaped() {
        assert_eq!(urlencode("a b&c"), "a+b%26c");
    }

    #[test]
    fn the_key_codes_are_known() {
        assert!(key_code("enter").is_some());
        assert!(key_code("Escape").is_some());
        assert!(key_code("f12").is_some());
        assert!(key_code("a").is_some());
        assert!(key_code("not-a-key").is_none());
    }

    #[test]
    fn chunked_bodies_are_joined() {
        let body = b"4\r\nWiki\r\n5\r\npedia\r\n0\r\n\r\n";
        assert_eq!(decode_chunked(body), b"Wikipedia".to_vec());
    }

    #[test]
    fn plain_requests_are_worked_out_without_a_model() {
        let action = |text: &str| plain_intent(text).map(|(a, _)| a);

        assert_eq!(action("open github.com"), Some("open".to_string()));
        assert_eq!(action("go to youtube.com"), Some("open".to_string()));
        assert_eq!(action("visit example.com"), Some("open".to_string()));
        assert_eq!(action("search the web for rust language"), Some("search".to_string()));
        assert_eq!(action("search for cats on the web"), Some("search".to_string()));
        assert_eq!(action("read the page"), Some("read".to_string()));
        assert_eq!(action("what does this page say"), Some("read".to_string()));
        assert_eq!(action("click the Sign in button"), Some("click".to_string()));
        assert_eq!(action("take a screenshot"), Some("screenshot".to_string()));
        assert_eq!(action("scroll down"), Some("scroll".to_string()));
        assert_eq!(action("scroll to the bottom"), Some("scroll".to_string()));
        assert_eq!(action("go back"), Some("back".to_string()));
        assert_eq!(action("reload the page"), Some("reload".to_string()));
        assert_eq!(action("what tabs are open"), Some("tabs".to_string()));
        assert_eq!(action("wait for the results"), Some("wait".to_string()));
        assert_eq!(action("press the key Enter"), Some("press".to_string()));
    }

    #[test]
    fn typing_keeps_the_text_and_the_field() {
        let (_, params) = plain_intent("type hello world into the search box").unwrap();
        assert_eq!(params.get("text").and_then(|v| v.as_str()), Some("hello world"));
        assert_eq!(
            params.get("field").and_then(|v| v.as_str()),
            Some("the search box")
        );
        let (_, params) = plain_intent("fill in the email field with me@example.com").unwrap();
        assert_eq!(
            params.get("text").and_then(|v| v.as_str()),
            Some("me@example.com")
        );
    }

    #[test]
    fn ordinary_questions_are_not_browser_requests() {
        assert!(plain_intent("what is the weather today").is_none());
        assert!(plain_intent("write me a poem about rain").is_none());
        assert!(plain_intent("what is 2 plus 2").is_none());
    }

    #[test]
    fn the_model_is_only_asked_for_an_action_on_a_page() {
        // A question about a page is left to the normal chat.
        assert!(!asks_for_an_action("i read a page about physics yesterday"));
        assert!(asks_for_an_action("click the download button on the page"));
        assert!(mentions_a_page("open the tab with my email"));
        assert!(!mentions_a_page("hello there"));
    }

    #[test]
    fn the_answer_says_what_happened() {
        let result = json!({"ok": true, "url": "https://example.com"});
        assert_eq!(answer("open", &result), "Opened example.com in your browser.");
        let result = json!({"ok": false, "error": "I could not find that on the page"});
        assert_eq!(
            answer("click", &result),
            "I could not find that on the page"
        );
    }
}
