#![cfg_attr(not(test), windows_subsystem = "windows")]
//! nue_tts: ultra-fast Piper-compatible CLI shim for Nue.exe's NEXUS_TTS_CMD hook.
//!
//! Reads UTF-8 text from STDIN (or `--text` / positional args), sends it to the
//! pre-warmed loopback Kokoro-82M server on `127.0.0.1:48099` (auto-starting
//! `backend/kokoro_tts_server.py` hidden if not already listening), and writes
//! the resulting RIFF WAV audio bytes directly to STDOUT.

use serde_json::json;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const DEFAULT_PORT: u16 = 48099;
const DEFAULT_VOICE: &str = "bm_daniel";
const DEFAULT_SPEED: f64 = 1.06;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const DETACHED_PROCESS: u32 = 0x0000_0008;

fn tts_port() -> u16 {
    std::env::var("NUE_KOKORO_PORT")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(DEFAULT_PORT)
}

fn backend_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_default()
}

fn port_open(port: u16) -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    TcpStream::connect_timeout(&addr, Duration::from_millis(120)).is_ok()
}

fn http_get_health(port: u16) -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let Ok(mut s) = TcpStream::connect_timeout(&addr, Duration::from_millis(300)) else {
        return false;
    };
    let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = s.set_write_timeout(Some(Duration::from_secs(2)));
    let req = format!("GET /health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    if s.write_all(req.as_bytes()).is_err() {
        return false;
    }
    let mut resp = Vec::new();
    let _ = s.read_to_end(&mut resp);
    resp.starts_with(b"HTTP/1.1 200") || resp.starts_with(b"HTTP/1.0 200")
}

fn find_python() -> String {
    if let Ok(p) = std::env::var("NUE_PYTHON") {
        let t = p.trim();
        if !t.is_empty() && PathBuf::from(t).is_file() {
            return t.to_string();
        }
    }
    if let Some(app_root) = backend_dir().parent() {
        for rel in [
            app_root.join("Nue").join("runtime").join("python").join("pythonw.exe"),
            app_root.join("Nue").join("runtime").join("python").join("python.exe"),
            app_root.join("runtime").join("python").join("pythonw.exe"),
            app_root.join("runtime").join("python").join("python.exe"),
        ] {
            if rel.is_file() {
                return rel.to_string_lossy().to_string();
            }
        }
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        for ver in ["Python312", "Python313", "Python311", "Python314"] {
            let pyw = PathBuf::from(&local)
                .join("Programs")
                .join("Python")
                .join(ver)
                .join("pythonw.exe");
            if pyw.is_file() {
                return pyw.to_string_lossy().to_string();
            }
            let py = PathBuf::from(&local)
                .join("Programs")
                .join("Python")
                .join(ver)
                .join("python.exe");
            if py.is_file() {
                return py.to_string_lossy().to_string();
            }
        }
    }
    "pythonw.exe".to_string()
}

fn ensure_server(port: u16) -> bool {
    if http_get_health(port) {
        return true;
    }
    let script = backend_dir().join("kokoro_tts_server.py");
    if !script.is_file() {
        eprintln!("nue_tts: missing {}", script.display());
        return false;
    }
    let py = find_python();
    let _ = Command::new(&py)
        .arg(&script)
        .env("NUE_KOKORO_PORT", port.to_string())
        .env("ONNX_PROVIDER", "CPUExecutionProvider")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS)
        .spawn();

    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(200));
        if port_open(port) && http_get_health(port) {
            return true;
        }
    }
    false
}

fn synthesize_wav(port: u16, text: &str, voice: &str, speed: f64) -> Option<Vec<u8>> {
    let payload = json!({
        "text": text,
        "voice": voice,
        "speed": speed,
    })
    .to_string();
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(3)).ok()?;
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(60)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));

    let req = format!(
        "POST /synthesize HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        payload.len(),
        payload
    );
    stream.write_all(req.as_bytes()).ok()?;
    stream.flush().ok()?;

    let mut raw = Vec::with_capacity(131072);
    stream.read_to_end(&mut raw).ok()?;
    let sep = raw.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(&raw[..sep]);
    if !head.starts_with("HTTP/1.1 200") && !head.starts_with("HTTP/1.0 200") {
        eprintln!("nue_tts: server error: {}", head.lines().next().unwrap_or(""));
        return None;
    }
    let body = raw[sep + 4..].to_vec();
    if body.len() < 44 || !body.starts_with(b"RIFF") {
        eprintln!("nue_tts: invalid WAV response ({} bytes)", body.len());
        return None;
    }
    Some(body)
}

fn main() {
    let mut voice = std::env::var("NEXUS_TTS_VOICE")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_VOICE.to_string());
    let mut speed: f64 = std::env::var("NEXUS_TTS_SPEED")
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(DEFAULT_SPEED);
    let mut output_file: Option<PathBuf> = None;
    let mut cli_text: Option<String> = None;

    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(|s| s.as_str()) == Some("serve") {
        let port = tts_port();
        if ensure_server(port) {
            std::process::exit(0);
        }
        std::process::exit(1);
    }
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--voice" | "-v" => {
                if let Some(v) = args.get(i + 1) {
                    voice = v.clone();
                    i += 2;
                } else {
                    i += 1;
                }
            }
            "--speed" => {
                if let Some(v) = args.get(i + 1) {
                    if let Ok(s) = v.parse() {
                        speed = s;
                    }
                    i += 2;
                } else {
                    i += 1;
                }
            }
            "--output_file" | "-f" | "-o" => {
                if let Some(v) = args.get(i + 1) {
                    if v != "-" {
                        output_file = Some(PathBuf::from(v));
                    }
                    i += 2;
                } else {
                    i += 1;
                }
            }
            "--text" | "-t" => {
                if let Some(v) = args.get(i + 1) {
                    cli_text = Some(v.clone());
                    i += 2;
                } else {
                    i += 1;
                }
            }
            "--model" | "-m" | "--speaker" | "-s" | "--length_scale" | "--noise_scale"
            | "--noise_w" | "--sentence_silence" => {
                // Ignore Piper-specific flags gracefully.
                i += 2;
            }
            "--output-raw" | "--output_raw" => {
                i += 1;
            }
            _ => {
                i += 1;
            }
        }
    }

    let text = match cli_text {
        Some(t) => t,
        None => {
            let mut buf = String::new();
            let _ = std::io::stdin().read_to_string(&mut buf);
            buf
        }
    };
    let clean = text.trim();
    if clean.is_empty() {
        std::process::exit(0);
    }

    let port = tts_port();
    if !ensure_server(port) {
        eprintln!("nue_tts: kokoro_tts_server did not become ready on port {port}");
        std::process::exit(1);
    }

    let Some(wav) = synthesize_wav(port, clean, &voice, speed) else {
        std::process::exit(1);
    };

    if let Some(path) = output_file {
        if let Err(e) = std::fs::write(&path, &wav) {
            eprintln!("nue_tts: failed writing {}: {e}", path.display());
            std::process::exit(1);
        }
    } else {
        let mut stdout = std::io::stdout().lock();
        if stdout.write_all(&wav).is_err() || stdout.flush().is_err() {
            std::process::exit(1);
        }
    }
}
