#![cfg_attr(not(test), windows_subsystem = "windows")]

//! nue_brain: local HTTP brain server for Nue.
//!
//! Routes every turn through the online model when connected and falls back
//! to the local persona (luna / mushy / wun) offline, handles live PC
//! optimization streaming, and watches `%LOCALAPPDATA%\Nue App\config\.env`
//! for voice setting updates.

use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const ENGINE_PORT: u16 = 9332;
const BAR_PORT: u16 = 7860;
const DEFAULT_PORT: u16 = 11434;
const DEFAULT_ALIAS: &str = "luna:latest";
const MAX_REQUEST_BODY: usize = 25 * 1024 * 1024;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
const ENV_POLL_INTERVAL_MS: u64 = 1200;
const ENV_DEBOUNCE_MS: u64 = 2000;
const MAX_SPOKEN_OPT_STAGES: usize = 6;

const WATCHED_ENV_KEYS: &[&str] = &[
    "NEXUS_WAKE_PHRASE",
    "NEXUS_WAKE_WORD",
    "NEXUS_WAKE_SIMILARITY",
    "NEXUS_WAKE_THRESHOLD",
    "NEXUS_WAKE_QUIET_S",
    "NEXUS_FOLLOWUP_S",
    "NEXUS_VAD_RMS_THRESHOLD",
    "NEXUS_PTT_KEY",
    "NEXUS_PTT_MODE",
    "NEXUS_DICTATION_KEY",
    "NEXUS_DICTATION_MODE",
    "NEXUS_SILENCE_TIMEOUT_S",
    "NEXUS_AUDIO_DEVICE",
    "NEXUS_STT_BACKEND",
    "NEXUS_SPEAK",
    "NEXUS_TTS_VOICE",
    "NEXUS_TTS_CMD",
    "NEXUS_VOICE_CUES",
    "NEXUS_ADDRESS_TITLE",
    "NEXUS_PERSONA",
    "NEXUS_PANEL_KEY",
    "NEXUS_CMD_TOGGLE_KEY",
    "NEXUS_WRITE_KEY",
];

#[link(name = "crypt32")]
extern "system" {
    fn CryptUnprotectData(
        pDataIn: *const CryptIntegerBlob,
        ppszDataDescr: *mut *mut u16,
        pEntropy: *const CryptIntegerBlob,
        pvReserved: *mut c_void,
        pPromptStruct: *mut c_void,
        dwFlags: u32,
        pDataOut: *mut CryptIntegerBlob,
    ) -> i32;
}

#[link(name = "kernel32")]
extern "system" {
    fn LocalFree(hMem: *mut c_void) -> *mut c_void;
}

#[repr(C)]
struct CryptIntegerBlob {
    cb_data: u32,
    pb_data: *mut u8,
}

fn dpapi_unprotect(ciphertext: &[u8]) -> Vec<u8> {
    unsafe {
        let in_blob = CryptIntegerBlob {
            cb_data: ciphertext.len() as u32,
            pb_data: ciphertext.as_ptr() as *mut u8,
        };
        let mut out_blob = CryptIntegerBlob {
            cb_data: 0,
            pb_data: ptr::null_mut(),
        };
        let mut desc: *mut u16 = ptr::null_mut();
        let ok = CryptUnprotectData(
            &in_blob,
            &mut desc,
            ptr::null(),
            ptr::null_mut(),
            ptr::null_mut(),
            0x1, // CRYPTPROTECT_UI_FORBIDDEN
            &mut out_blob,
        );
        if ok == 0 {
            return Vec::new();
        }
        let slice = std::slice::from_raw_parts_mut(out_blob.pb_data, out_blob.cb_data as usize);
        let plain = slice.to_vec();
        for b in slice.iter_mut() {
            ptr::write_volatile(b, 0);
        }
        LocalFree(out_blob.pb_data as *mut c_void);
        LocalFree(desc as *mut c_void);
        plain
    }
}

fn local_nue_app_dir() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA")
        .unwrap_or_else(|_| std::env::var("USERPROFILE").unwrap_or_default());
    PathBuf::from(base).join("Nue App")
}

fn load_engine_token(force_refresh: bool) -> Option<String> {
    static TOK_CACHE: OnceLock<Mutex<(Instant, Option<String>)>> = OnceLock::new();
    let cell =
        TOK_CACHE.get_or_init(|| Mutex::new((Instant::now() - Duration::from_secs(60), None)));
    let mut guard = match cell.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    if !force_refresh && guard.0.elapsed() < Duration::from_secs(10) {
        return guard.1.clone();
    }
    let path = local_nue_app_dir().join("secure").join("engine_session.bin");
    let tok = std::fs::read(&path).ok().and_then(|blob| {
        let mut plain = dpapi_unprotect(&blob);
        let s = String::from_utf8_lossy(&plain).trim().to_string();
        for b in plain.iter_mut() {
            unsafe { ptr::write_volatile(b, 0) };
        }
        if s.is_empty() {
            None
        } else {
            Some(s)
        }
    });
    guard.0 = Instant::now();
    guard.1 = tok.clone();
    tok
}

fn shared_client() -> &'static reqwest::blocking::Client {
    static CLIENT: OnceLock<reqwest::blocking::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::blocking::Client::builder()
            .connect_timeout(Duration::from_secs(8))
            .pool_max_idle_per_host(6)
            .pool_idle_timeout(Duration::from_secs(90))
            .tcp_keepalive(Duration::from_secs(30))
            .tcp_nodelay(true)
            .build()
            .unwrap_or_else(|_| reqwest::blocking::Client::new())
    })
}

fn is_engine_url(url: &str) -> bool {
    url.starts_with(&format!("http://127.0.0.1:{ENGINE_PORT}"))
}

fn app_root() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .and_then(|d| d.parent().map(|p| p.to_path_buf()))
        .unwrap_or_default()
}

fn backend_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_default()
}

fn atomic_write(path: &Path, content: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let file_name = path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "file".into());
    let tmp = path.with_file_name(format!(".{file_name}.tmp.{}", std::process::id()));
    std::fs::write(&tmp, content.as_bytes())?;
    if std::fs::rename(&tmp, path).is_err() {
        let _ = std::fs::remove_file(&tmp);
        std::fs::write(path, content.as_bytes())?;
    }
    Ok(())
}

// CLI flags

#[derive(Debug, Clone, PartialEq, Eq)]
struct CliConfig {
    host: String,
    port: u16,
    alias: String,
    spawned_by_bar: bool,
    spawned_with_model_flag: bool,
}

fn clamp_loopback_host(raw: &str) -> String {
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed);
    let clean = stripped.to_ascii_lowercase();
    match clean.as_str() {
        "::1" => "::1".to_string(),
        // Normalize "localhost" to IPv4 loopback so Windows never binds [::1] only
        // while callers connect to 127.0.0.1.
        "127.0.0.1" | "localhost" => "127.0.0.1".to_string(),
        _ => "127.0.0.1".to_string(),
    }
}

fn parse_cli_args<S: AsRef<str>>(args: &[S]) -> CliConfig {
    let mut cfg = CliConfig {
        host: "127.0.0.1".to_string(),
        port: DEFAULT_PORT,
        alias: DEFAULT_ALIAS.to_string(),
        spawned_by_bar: false,
        spawned_with_model_flag: false,
    };

    let mut i = 1;
    while i < args.len() {
        let arg = args[i].as_ref();
        let (flag, inline_val) = match arg.split_once('=') {
            Some((f, v)) if f.starts_with('-') => (f, Some(v)),
            _ => (arg, None),
        };

        let take_val = |idx: &mut usize| -> Option<String> {
            if let Some(v) = inline_val {
                *idx += 1;
                Some(v.to_string())
            } else if let Some(next) = args.get(*idx + 1) {
                *idx += 2;
                Some(next.as_ref().to_string())
            } else {
                *idx += 1;
                None
            }
        };

        match flag {
            "--port" => {
                cfg.spawned_by_bar = true;
                if let Some(v) = take_val(&mut i) {
                    if let Ok(p) = v.trim().parse::<u16>() {
                        cfg.port = p;
                    }
                }
            }
            "--host" => {
                if let Some(v) = take_val(&mut i) {
                    // Security: always restrict binding to loopback addresses only.
                    cfg.host = clamp_loopback_host(&v);
                }
            }
            "-a" | "--alias" => {
                if let Some(v) = take_val(&mut i) {
                    let clean = v.trim();
                    if !clean.is_empty() {
                        cfg.alias = clean.to_string();
                    }
                }
            }
            "-m" | "--model" | "--mmproj" => {
                cfg.spawned_by_bar = true;
                cfg.spawned_with_model_flag = true;
                let _ = take_val(&mut i);
            }
            "-c" | "--ctx-size" | "-np" | "--parallel" | "-ngl" | "--n-gpu-layers" | "-t"
            | "--threads" | "-b" | "--batch-size" | "-ub" | "--ubatch-size" | "--cache-type-k"
            | "--cache-type-v" | "--chat-template" | "--chat-template-file"
            | "--chat-template-kwargs" | "--reasoning-format" | "--api-key" | "--log-file"
            | "--timeout" | "--lora" | "--seed" | "--temp" | "--top-p" | "--top-k"
            | "--predict" | "-n" => {
                let _ = take_val(&mut i);
            }
            "--jinja" | "--no-webui" | "--flash-attn" | "-fa" | "--mlock" | "--no-mmap"
            | "--cont-batching" | "--embedding" | "--embeddings" | "--verbose" | "-v"
            | "--no-warmup" => {
                i += 1;
            }
            _ => {
                // Ignore unknown flags and positional arguments gracefully without exiting.
                i += 1;
            }
        }
    }

    cfg
}

// ── Protocol helpers (OpenAI + Ollama) ────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StreamProtocol {
    OllamaNdjson,
    OpenAiSse,
}

fn is_openai_chat_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with("/v1/chat/completions") || lower.ends_with("/chat/completions")
}

fn extract_message_text(msg: &Value) -> String {
    match msg.get("content") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|p| {
                let kind = p.get("type").and_then(|t| t.as_str());
                if matches!(kind, Some("text" | "input_text") | None) {
                    p.get("text").and_then(|t| t.as_str())
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn extract_last_user_text(messages: &Value) -> String {
    messages
        .as_array()
        .and_then(|a| {
            a.iter()
                .rev()
                .find(|m| m.get("role").and_then(|r| r.as_str()) == Some("user"))
        })
        .map(extract_message_text)
        .unwrap_or_default()
}

fn has_image_url(messages: &Value) -> bool {
    let Some(arr) = messages.as_array() else {
        return false;
    };
    for m in arr {
        if let Some(parts) = m.get("content").and_then(|c| c.as_array()) {
            for p in parts {
                let is_img_type = matches!(
                    p.get("type").and_then(|t| t.as_str()),
                    Some("image_url" | "input_image")
                );
                let has_img_field = p.get("image_url").is_some_and(|v| !v.is_null());
                if is_img_type || has_img_field {
                    return true;
                }
            }
        }
    }
    false
}

fn wants_structured_json(body: &Value) -> bool {
    body.get("response_format")
        .and_then(|rf| rf.get("type"))
        .and_then(|t| t.as_str())
        .is_some_and(|t| t == "json_object" || t == "json_schema")
}

fn needs_openai_passthrough(body: &Value, messages: &Value) -> bool {
    let has_tools = body
        .get("tools")
        .and_then(|v| v.as_array())
        .is_some_and(|a| !a.is_empty());
    let has_response_format = body.get("response_format").is_some_and(|rf| {
        if rf.is_null() {
            return false;
        }
        !matches!(rf.get("type").and_then(|t| t.as_str()), Some("text"))
    });
    has_tools || has_response_format || has_image_url(messages)
}

fn normalize_messages_for_ollama(messages: &Value) -> Value {
    let Some(arr) = messages.as_array() else {
        return json!([]);
    };
    let mut out = Vec::with_capacity(arr.len());
    for m in arr {
        if let Some(obj) = m.as_object() {
            let mut cloned = obj.clone();
            match obj.get("content") {
                Some(Value::String(_)) => {}
                Some(Value::Array(_)) => {
                    cloned.insert("content".into(), Value::String(extract_message_text(m)));
                }
                _ => {
                    cloned.insert("content".into(), Value::String(String::new()));
                }
            }
            out.push(Value::Object(cloned));
        }
    }
    Value::Array(out)
}

fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn openai_completion_json(model: &str, content: &str, created: u64) -> Value {
    json!({
        "id": "chatcmpl-nue",
        "object": "chat.completion",
        "created": created,
        "model": model,
        "choices": [{
            "index": 0,
            "message": {"role": "assistant", "content": content},
            "finish_reason": "stop"
        }],
        "usage": {"prompt_tokens": 0, "completion_tokens": 0, "total_tokens": 0}
    })
}

fn format_openai_sse_chunk(
    model: &str,
    content: &str,
    created: u64,
    include_role: bool,
) -> String {
    let delta = if include_role {
        json!({"role": "assistant", "content": content})
    } else {
        json!({"content": content})
    };
    let payload = json!({
        "id": "chatcmpl-nue",
        "object": "chat.completion.chunk",
        "created": created,
        "model": model,
        "choices": [{
            "index": 0,
            "delta": delta,
            "finish_reason": Value::Null
        }]
    });
    format!("data: {payload}\n\n")
}

fn format_openai_sse_done(model: &str, created: u64) -> String {
    let payload = json!({
        "id": "chatcmpl-nue",
        "object": "chat.completion.chunk",
        "created": created,
        "model": model,
        "choices": [{
            "index": 0,
            "delta": {},
            "finish_reason": "stop"
        }]
    });
    format!("data: {payload}\n\ndata: [DONE]\n\n")
}

fn write_chunked(stream: &mut TcpStream, data: &[u8]) -> bool {
    if data.is_empty() {
        return true;
    }
    let prefix = format!("{:x}\r\n", data.len());
    let mut pkt = Vec::with_capacity(prefix.len() + data.len() + 2);
    pkt.extend_from_slice(prefix.as_bytes());
    pkt.extend_from_slice(data);
    pkt.extend_from_slice(b"\r\n");
    if stream.write_all(&pkt).is_err() {
        return false;
    }
    let _ = stream.flush();
    true
}

fn finish_chunked(stream: &mut TcpStream) {
    let _ = stream.write_all(b"0\r\n\r\n");
    let _ = stream.flush();
}

fn write_sse_head(stream: &mut TcpStream, cors_origin: Option<&str>) {
    let cors = match cors_origin {
        Some(o) => format!("Access-Control-Allow-Origin: {o}\r\nVary: Origin\r\n"),
        None => String::new(),
    };
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nTransfer-Encoding: chunked\r\nX-Content-Type-Options: nosniff\r\n{cors}Connection: close\r\n\r\n"
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.flush();
}

fn write_ndjson_head(stream: &mut TcpStream, cors_origin: Option<&str>) {
    let cors = match cors_origin {
        Some(o) => format!("Access-Control-Allow-Origin: {o}\r\nVary: Origin\r\n"),
        None => String::new(),
    };
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nCache-Control: no-cache\r\nTransfer-Encoding: chunked\r\nX-Content-Type-Options: nosniff\r\n{cors}Connection: close\r\n\r\n"
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.flush();
}

fn emit_openai_sse_chunk(
    out: &mut TcpStream,
    model: &str,
    content: &str,
    created: u64,
    first: &mut bool,
) -> bool {
    let chunk = format_openai_sse_chunk(model, content, created, *first);
    *first = false;
    write_chunked(out, chunk.as_bytes())
}

fn emit_openai_sse_done(out: &mut TcpStream, model: &str, created: u64) {
    let done = format_openai_sse_done(model, created);
    let _ = write_chunked(out, done.as_bytes());
    finish_chunked(out);
}

// ── HTTP helpers ──────────────────────────────────────────────────────────

fn http_json(method: &str, url: &str, body: Option<&Value>, timeout: u64) -> Option<Value> {
    let client = shared_client();
    let meth = reqwest::Method::from_bytes(method.as_bytes()).ok()?;
    for attempt in 0..2 {
        let mut req = client
            .request(meth.clone(), url)
            .timeout(Duration::from_secs(timeout));
        if is_engine_url(url) {
            if let Some(tok) = load_engine_token(attempt > 0) {
                req = req.header("Authorization", format!("Bearer {tok}"));
            }
        }
        if let Some(b) = body {
            req = req.json(b);
        }
        let resp = req.send().ok()?;
        if resp.status().as_u16() == 401 && attempt == 0 && is_engine_url(url) {
            continue;
        }
        if !resp.status().is_success() {
            return None;
        }
        return resp.json::<Value>().ok();
    }
    None
}

/// Forward OpenAI requests requiring `tools`, `response_format`, or multimodal
/// `image_url` straight to `nue_engine`'s `/api/openai/v1/chat/completions`.
fn proxy_openai_passthrough(
    url: &str,
    body: &Value,
    requested: &str,
    streaming: bool,
    out: &mut TcpStream,
    cors_origin: Option<&str>,
) {
    let client = shared_client();
    let mut resp_opt = None;
    for attempt in 0..2 {
        let mut req = client
            .post(url)
            .timeout(Duration::from_secs(300))
            .header(
                "Accept",
                if streaming {
                    "text/event-stream"
                } else {
                    "application/json"
                },
            )
            .json(body);
        if is_engine_url(url) {
            if let Some(tok) = load_engine_token(attempt > 0) {
                req = req.header("Authorization", format!("Bearer {tok}"));
            }
        }
        match req.send() {
            Ok(r) if r.status().as_u16() == 401 && attempt == 0 && is_engine_url(url) => continue,
            Ok(r) if r.status().is_success() => {
                resp_opt = Some(r);
                break;
            }
            _ => break,
        }
    }

    let fallback_text = if wants_structured_json(body) {
        "{}"
    } else {
        "I could not reach a model just now."
    };

    if let Some(mut resp) = resp_opt {
        if streaming {
            let ctype = resp
                .headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_ascii_lowercase();
            write_sse_head(out, cors_origin);
            if ctype.contains("text/event-stream") {
                let mut buf = [0u8; 4096];
                let mut wrote = false;
                loop {
                    match resp.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            wrote = true;
                            if !write_chunked(out, &buf[..n]) {
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                }
                if !wrote {
                    let created = unix_now_secs();
                    let mut first = true;
                    let _ = emit_openai_sse_chunk(out, requested, fallback_text, created, &mut first);
                    emit_openai_sse_done(out, requested, created);
                } else {
                    finish_chunked(out);
                }
                return;
            }
            // Engine returned JSON despite stream=true; wrap cleanly into OpenAI SSE.
            let created = unix_now_secs();
            let text = resp
                .json::<Value>()
                .ok()
                .and_then(|v| {
                    v.pointer("/choices/0/message/content")
                        .and_then(|c| c.as_str())
                        .map(|s| s.to_string())
                })
                .unwrap_or_else(|| fallback_text.to_string());
            let mut first = true;
            let _ = emit_openai_sse_chunk(out, requested, &text, created, &mut first);
            emit_openai_sse_done(out, requested, created);
            return;
        }

        if let Ok(bytes) = resp.bytes() {
            if !bytes.is_empty() {
                respond(out, 200, "application/json", &bytes, cors_origin);
                return;
            }
        }
    }

    let created = unix_now_secs();
    if streaming {
        write_sse_head(out, cors_origin);
        let mut first = true;
        let _ = emit_openai_sse_chunk(out, requested, fallback_text, created, &mut first);
        emit_openai_sse_done(out, requested, created);
    } else {
        let doc = openai_completion_json(requested, fallback_text, created);
        respond(
            out,
            200,
            "application/json",
            &serde_json::to_vec(&doc).unwrap_or_default(),
            cors_origin,
        );
    }
}

/// Ask the engine for the answer and pass every piece on as it arrives.
///
/// The engine answers with newline separated JSON, one object per piece.
/// Each piece is translated immediately to Ollama NDJSON or OpenAI SSE with
/// zero buffering delay. Returns false when the engine will not stream.
fn engine_stream(
    url: &str,
    messages: &Value,
    model: &str,
    force_local: bool,
    protocol: StreamProtocol,
    out: &mut TcpStream,
) -> bool {
    let client = shared_client();
    let body = json!({
        "model": model,
        "messages": messages,
        "stream": true,
        "force_local": force_local,
    });
    let mut resp_opt = None;
    for attempt in 0..2 {
        let mut req = client
            .post(url)
            .timeout(Duration::from_secs(300))
            .json(&body);
        if is_engine_url(url) {
            if let Some(tok) = load_engine_token(attempt > 0) {
                req = req.header("Authorization", format!("Bearer {tok}"));
            }
        }
        match req.send() {
            Ok(r) if r.status().as_u16() == 401 && attempt == 0 && is_engine_url(url) => continue,
            Ok(r) if r.status().is_success() => {
                resp_opt = Some(r);
                break;
            }
            _ => return false,
        }
    }
    let Some(resp) = resp_opt else {
        return false;
    };

    let created = unix_now_secs();
    let mut first = true;
    let mut reader = BufReader::with_capacity(4096, resp);
    let mut line_buf = String::new();
    let mut got_any = false;
    loop {
        line_buf.clear();
        match reader.read_line(&mut line_buf) {
            Ok(0) => break,
            Ok(_) => {
                let line = line_buf.trim();
                if line.is_empty() {
                    continue;
                }
                let obj: Value = match serde_json::from_str(line) {
                    Ok(o) => o,
                    Err(_) => continue,
                };
                let content = obj
                    .get("message")
                    .and_then(|m| m.get("content"))
                    .and_then(|c| c.as_str())
                    .unwrap_or("");
                if content.is_empty() {
                    if obj.get("done").and_then(|d| d.as_bool()).unwrap_or(false) {
                        break;
                    }
                    continue;
                }
                got_any = true;
                let ok = match protocol {
                    StreamProtocol::OllamaNdjson => emit_chunk(out, model, content, false),
                    StreamProtocol::OpenAiSse => {
                        emit_openai_sse_chunk(out, model, content, created, &mut first)
                    }
                };
                if !ok {
                    return true;
                }
            }
            Err(_) => break,
        }
    }
    if !got_any {
        return false;
    }
    match protocol {
        StreamProtocol::OllamaNdjson => {
            let _ = emit_chunk(out, model, "", true);
        }
        StreamProtocol::OpenAiSse => emit_openai_sse_done(out, model, created),
    }
    true
}

// ── the intent ────────────────────────────────────────────────────────────

/// Does this request look like a tiny internal yes/no or single-word classifier
/// call rather than a real user question or command?
///
/// IMPORTANT: `Nue.exe`'s normal chat system prompt mentions tools and JSON
/// schemas, so we must NEVER flag a real user turn with a full assistant prompt
/// as a local-only classifier (which would bypass online Kilo Code and Cowork!).
fn looks_like_classifier(messages: &Value) -> bool {
    let Some(arr) = messages.as_array() else {
        return false;
    };
    let mut sys_text = String::new();
    let mut user_text = String::new();
    for m in arr {
        let role = m.get("role").and_then(|r| r.as_str()).unwrap_or("");
        let c = extract_message_text(m);
        if c.is_empty() {
            continue;
        }
        if role == "system" {
            sys_text.push_str(&c.to_lowercase());
            sys_text.push('\n');
        } else if role == "user" {
            user_text = c;
        }
    }
    let sys_trim = sys_text.trim();
    // If there is no user message, allow short JSON-only probes (unit tests / health).
    if user_text.trim().is_empty() {
        return sys_trim.contains("reply with json")
            || sys_trim.contains("respond with json")
            || sys_trim.contains("valid json");
    }
    // Never misclassify full assistant prompts (e.g. Nue's main chat prompt).
    if sys_trim.len() > 450 {
        return false;
    }
    let strict_markers = [
        "answer with one word",
        "reply yes or no",
        "binary classifier",
        "is the user asking",
        "classify the intent",
    ];
    strict_markers.iter().any(|m| sys_trim.contains(m))
}

fn contains_word(haystack: &str, needle: &str) -> bool {
    if needle.contains(' ') || !needle.chars().all(|c| c.is_ascii_alphanumeric()) {
        return haystack.contains(needle);
    }
    let bytes = haystack.as_bytes();
    let nlen = needle.len();
    let mut start = 0;
    while let Some(pos) = haystack[start..].find(needle) {
        let abs = start + pos;
        let before_ok = abs == 0 || !bytes[abs - 1].is_ascii_alphanumeric();
        let after_ok = abs + nlen >= bytes.len() || !bytes[abs + nlen].is_ascii_alphanumeric();
        if before_ok && after_ok {
            return true;
        }
        start = abs + 1;
    }
    false
}

/// Does this message ask for a PC optimization or one of its targeted areas?
/// Unified with `nue_engine::cowork::is_full_optimization_request` plus natural
/// slow-PC triggers while rejecting code/math/general knowledge questions.
fn is_full_optimization_request(text: &str) -> bool {
    let raw = text.trim();
    if raw.is_empty() || raw.len() > 260 {
        return false;
    }
    let t = raw.to_ascii_lowercase();

    // Respect explicit read-only / negation instructions.
    let exclusions = [
        "without making changes",
        "do not optimize",
        "don't optimize",
        "do not optimise",
        "don't optimise",
    ];
    if exclusions.iter().any(|e| t.contains(e)) {
        return false;
    }

    // Never false-positive on code / algorithm / math / general prose queries.
    let non_pc_topics = [
        "python",
        "python3",
        "javascript",
        "typescript",
        "rust",
        "c++",
        "java",
        "sql",
        "mysql",
        "postgresql",
        "query",
        "queries",
        "database",
        "algorithm",
        "gradient",
        "convex",
        "linear programming",
        "hyperparameter",
        "neural",
        "loss function",
        "regex",
        "seo",
        "website",
        "webpage",
        "image",
        "css",
        "html",
        "react",
        "webpack",
        "bundle",
        "compiler",
        "loop",
        "function",
        "code",
        "resume",
        "cv",
        "workout",
        "diet",
        "sleep",
        "schedule",
        "budget",
        "tax",
        "bake",
        "recipe",
        "weather",
    ];
    if non_pc_topics.iter().any(|w| contains_word(&t, w)) {
        return false;
    }

    let question_leads = [
        "how do i ",
        "how to ",
        "how can i ",
        "what is ",
        "what are ",
        "why does ",
        "why is ",
        "explain ",
        "define ",
        "tell me about ",
        "can you explain ",
        "difference between ",
    ];
    if question_leads.iter().any(|q| t.starts_with(q)) {
        return false;
    }

    let phrases = [
        "absolute full pc optimization",
        "absolute full pc optimisation",
        "absolute full system optimization",
        "absolute full system optimisation",
        "full pc optimization",
        "full pc optimisation",
        "absolute optimization",
        "absolute optimisation",
        "complete pc optimization",
        "complete pc optimisation",
        "thorough pc optimization",
        "thorough pc optimisation",
        "full system optimization",
        "full system optimisation",
        "full pc cleanup",
        "optimize my pc",
        "optimise my pc",
        "optimize my laptop",
        "optimise my laptop",
        "optimize my computer",
        "optimise my computer",
        "optimize my machine",
        "optimise my machine",
        "optimize my system",
        "optimise my system",
        "optimize this pc",
        "optimise this pc",
        "optimize this laptop",
        "optimise this laptop",
        "optimize this computer",
        "optimise this computer",
        "optimize the pc",
        "optimise the pc",
        "optimize the laptop",
        "optimise the laptop",
        "optimize the computer",
        "optimise the computer",
        "optimize pc",
        "optimise pc",
        "optimize windows",
        "optimise windows",
        "speed up my pc",
        "speed up my laptop",
        "speed up my computer",
        "speed up my machine",
        "speed up windows",
        "boost my pc",
        "boost my laptop",
        "boost my computer",
        "boost pc performance",
        "clean up my pc",
        "clean up my laptop",
        "clean up my computer",
        "clean my pc",
        "clean my laptop",
        "cleanup my pc",
        "tune up my pc",
        "tune up my laptop",
        "tune up my computer",
        "tune my pc",
        "my pc is slow",
        "my laptop is slow",
        "my computer is slow",
        "optimize everything",
        "optimise everything",
        // Targeted optimization areas
        "clean up my disk",
        "clean my disk",
        "free up disk space",
        "free up space on my pc",
        "clear disk space",
        "clean up the drive",
        "clear temp files",
        "clean temp files",
        "empty the recycle bin",
        "empty recycle bin",
        "free up ram",
        "free up memory",
        "flush dns",
        "flush the dns",
        "clear dns",
        "clear the dns",
        "change my dns",
        "switch to public dns",
        "use cloudflare dns",
        "disable startup apps",
        "reduce startup apps",
        "startup apps off",
        "clear startup",
        "best performance mode",
        "set best performance",
        "power plan to best",
        "hardware accelerated gpu",
        "turn off animations",
        "system integrity check",
        "check for windows updates",
        "install windows updates",
        "update my windows",
        "update the store apps",
        "run the system file checker",
        "run sfc",
        "run dism",
    ];
    if phrases.iter().any(|p| t.contains(p)) {
        return true;
    }

    let verb = [
        "optimiz", "optimis", "tune up", "speed up", "boost", "clean up", "cleanup",
    ];
    let target = [
        "my pc",
        "my laptop",
        "my computer",
        "my machine",
        "my system",
        "this pc",
        "this laptop",
        "this computer",
        "the pc",
        "the laptop",
        "the computer",
        "the machine",
        "windows",
    ];
    verb.iter().any(|v| t.contains(v)) && target.iter().any(|k| t.contains(k))
}

// ── the live optimisation ─────────────────────────────────────────────────

/// The marker the brain uses to push a line straight into the bar's mouth.
const SAY_MARKER: &str = "[nue-say]";

/// Speak a short line through the bar so the person hears the progress.
///
/// The bar's client speaks whatever the assistant says, so the line is pushed
/// through the bar's own chat route with a marker this server recognises and
/// answers verbatim.
fn speak(line: &str) {
    let url = format!("http://127.0.0.1:{BAR_PORT}/v1/chat");
    let body = json!({"messages": [{"role": "user", "content": format!("{SAY_MARKER} {line}")}]});
    let _ = http_json("POST", &url, Some(&body), 60);
}

/// Spawn a sequential TTS worker so stage narration never blocks SSE/NDJSON
/// streaming and never speaks two stages on top of each other.
fn spawn_speech_queue() -> mpsc::Sender<String> {
    let (tx, rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        while let Ok(line) = rx.recv() {
            speak(&line);
        }
    });
    tx
}

/// Run the optimisation in the engine and stream the progress back.
fn stream_optimization(model: &str, protocol: StreamProtocol, out: &mut TcpStream) {
    let engine = format!("http://127.0.0.1:{ENGINE_PORT}");
    // Make sure the engine is up - the bar may be used without Arch.
    ensure_engine();

    let _ = http_json("POST", &format!("{engine}/api/opt/start"), Some(&json!({})), 30);

    let created = unix_now_secs();
    let mut first = true;
    let mut last = String::new();
    let mut spoken = 0usize;
    let mut emitted_stage = false;
    let speech_tx = spawn_speech_queue();
    let deadline = Instant::now() + Duration::from_secs(900);

    loop {
        if Instant::now() > deadline {
            let timeout_msg = "PC optimization is still running in the background; check the optimization history shortly.";
            match protocol {
                StreamProtocol::OllamaNdjson => {
                    let _ = emit_chunk(out, model, timeout_msg, true);
                }
                StreamProtocol::OpenAiSse => {
                    let prefix = if emitted_stage { "\n" } else { "" };
                    let _ = emit_openai_sse_chunk(
                        out,
                        model,
                        &format!("{prefix}{timeout_msg}"),
                        created,
                        &mut first,
                    );
                    emit_openai_sse_done(out, model, created);
                }
            }
            break;
        }
        let status = match http_json("GET", &format!("{engine}/api/opt/status"), None, 30) {
            Some(s) => s,
            None => {
                std::thread::sleep(Duration::from_millis(1500));
                continue;
            }
        };
        let done = status.get("done").and_then(|v| v.as_bool()).unwrap_or(false);
        let stage = status
            .get("stage")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let message = status
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        if !message.is_empty() && message != last {
            last = message.clone();
            emitted_stage = true;
            let ok = match protocol {
                StreamProtocol::OllamaNdjson => {
                    let line = format!("{stage}: {message}");
                    emit_chunk(out, model, &line, false)
                }
                StreamProtocol::OpenAiSse => {
                    let line = format!("{stage}: {message}\n");
                    emit_openai_sse_chunk(out, model, &line, created, &mut first)
                }
            };
            // Speak up to 6 stages so the person hears it working without talking over itself.
            if spoken < MAX_SPOKEN_OPT_STAGES {
                let _ = speech_tx.send(format!("{stage} {message}"));
                spoken += 1;
            }
            if !ok {
                break;
            }
        }

        if done {
            let report = status.get("report").cloned().unwrap_or(Value::Null);
            let text = build_report(&report);
            match protocol {
                StreamProtocol::OllamaNdjson => {
                    let _ = emit_chunk(out, model, &text, true);
                }
                StreamProtocol::OpenAiSse => {
                    let full = if emitted_stage {
                        format!("\n{text}")
                    } else {
                        text
                    };
                    let _ = emit_openai_sse_chunk(out, model, &full, created, &mut first);
                    emit_openai_sse_done(out, model, created);
                }
            }
            break;
        }
        std::thread::sleep(Duration::from_millis(1200));
    }
}

fn start_background_optimization() -> &'static str {
    ensure_engine();
    let engine = format!("http://127.0.0.1:{ENGINE_PORT}");
    let _ = http_json("POST", &format!("{engine}/api/opt/start"), Some(&json!({})), 30);

    std::thread::spawn(move || {
        let mut last = String::new();
        let mut spoken = 0usize;
        for _ in 0..900 {
            std::thread::sleep(Duration::from_millis(1500));
            let status = match http_json("GET", &format!("{engine}/api/opt/status"), None, 30) {
                Some(s) => s,
                None => continue,
            };
            let done = status.get("done").and_then(|v| v.as_bool()).unwrap_or(false);
            let stage = status
                .get("stage")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let message = status
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if !message.is_empty() && message != last {
                last = message.clone();
                if spoken < MAX_SPOKEN_OPT_STAGES {
                    speak(&format!("{stage} {message}"));
                    spoken += 1;
                }
            }
            if done {
                let report = status.get("report").cloned().unwrap_or(Value::Null);
                speak(&build_report(&report));
                break;
            }
        }
    });

    "I have started the full PC optimization. I am analysing your system now - I will tell you what I find and what I change as I go, and every change will have a rollback command."
}

/// Turn the engine's report into the text the person reads and hears.
fn build_report(report: &Value) -> String {
    let mut out = String::new();
    out.push_str("Absolute full PC optimization - complete.\n\n");

    let findings = report.pointer("/findings").and_then(|v| v.as_array());
    if let Some(f) = findings {
        let high = f
            .iter()
            .filter(|x| x.get("severity").and_then(|v| v.as_str()) == Some("high"))
            .count();
        let med = f
            .iter()
            .filter(|x| x.get("severity").and_then(|v| v.as_str()) == Some("medium"))
            .count();
        out.push_str(&format!(
            "ANALYSE and IDENTIFY: {high} high priority and {med} medium findings.\n"
        ));
        for x in f.iter().take(8) {
            out.push_str(&format!(
                "  - [{}] {}\n",
                x.get("module").and_then(|v| v.as_str()).unwrap_or("system"),
                x.get("finding").and_then(|v| v.as_str()).unwrap_or("")
            ));
        }
    }

    let applied = report
        .pointer("/execution/applied")
        .and_then(|v| v.as_array());
    if let Some(a) = applied {
        let real: Vec<&Value> = a
            .iter()
            .filter(|x| x.get("action").and_then(|v| v.as_str()) != Some("create_restore_point"))
            .collect();
        out.push_str(&format!("\nEXECUTE: {} change(s) applied.\n", real.len()));
        for x in real {
            let freed = x
                .pointer("/result/freed")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let why = x.get("why").and_then(|v| v.as_str()).unwrap_or("");
            out.push_str(&format!(
                "  - {}{}: {}\n",
                x.get("title").and_then(|v| v.as_str()).unwrap_or("change"),
                if freed.is_empty() {
                    String::new()
                } else {
                    format!(" ({freed})")
                },
                why
            ));
        }
        let skipped = report
            .pointer("/execution/skipped")
            .and_then(|v| v.as_array());
        if let Some(sk) = skipped {
            if !sk.is_empty() {
                out.push_str(&format!(
                    "  {} change(s) were skipped on purpose - they need your permission or are never allowed.\n",
                    sk.len()
                ));
            }
        }
    }

    let ram = report
        .pointer("/verification/ram_free_delta_gb")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    let concl = report
        .pointer("/verification/conclusion")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    out.push_str(&format!(
        "\nVERIFY: {concl} Free RAM moved by {:+.2} GB.\n",
        ram
    ));
    out.push_str("Every change is recorded with its rollback command in the optimisation history, and a system restore point was taken before anything was touched.");
    out
}

fn emit_chunk(out: &mut TcpStream, model: &str, content: &str, done: bool) -> bool {
    let payload = json!({
        "model": model,
        "created_at": chrono_now_cached(),
        "message": {"role": "assistant", "content": content},
        "response": content,
        "chunk": content,
        "done": done,
        "done_reason": if done { "stop" } else { "" },
    });
    let line = format!("{payload}\n");
    let ok = write_chunked(out, line.as_bytes());
    if done {
        finish_chunked(out);
    }
    ok
}

/// Fast zero-subprocess UTC ISO-8601 timestamp (replaces the old PowerShell call).
fn chrono_now_cached() -> String {
    chrono_now()
}

fn format_utc_secs(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let h = rem / 3600;
    let m = (rem % 3600) / 60;
    let s = rem % 60;
    // Howard Hinnant civil-from-days algorithm.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let yr = if mo <= 2 { y + 1 } else { y };
    format!("{yr:04}-{mo:02}-{d:02}T{h:02}:{m:02}:{s:02}Z")
}

fn chrono_now() -> String {
    format_utc_secs(unix_now_secs())
}

// ── Live .env settings watcher & graceful auto-reload ─────────────────────

fn unquote_env(v: &str) -> String {
    let t = v.trim();
    if t.starts_with('"') && t.ends_with('"') && t.len() >= 2 {
        t[1..t.len() - 1]
            .replace("\\\"", "\"")
            .replace("\\\\", "\\")
    } else if t.starts_with('\'') && t.ends_with('\'') && t.len() >= 2 {
        t[1..t.len() - 1].to_string()
    } else {
        t.to_string()
    }
}

fn parse_env_text(raw: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let cleaned = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    for line in cleaned.lines() {
        let mut t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        if let Some(rest) = t.strip_prefix("export ") {
            t = rest.trim_start();
        }
        if let Some((k, v)) = t.split_once('=') {
            let key = k.trim();
            if !key.is_empty() {
                map.insert(key.to_string(), unquote_env(v));
            }
        }
    }
    map
}

fn watched_env_snapshot(env_map: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut snap = BTreeMap::new();
    for &key in WATCHED_ENV_KEYS {
        if let Some(val) = env_map.get(key) {
            snap.insert(key.to_string(), val.clone());
        }
    }
    snap
}

fn watched_env_changed(
    prev: &BTreeMap<String, String>,
    next: &BTreeMap<String, String>,
) -> Vec<String> {
    let mut diff = Vec::new();
    for &key in WATCHED_ENV_KEYS {
        if prev.get(key) != next.get(key) {
            diff.push(key.to_string());
        }
    }
    diff
}

fn sync_nue_settings_json(path: &Path, env_map: &BTreeMap<String, String>) {
    let existing_raw = std::fs::read_to_string(path).unwrap_or_default();
    let mut doc: Value = serde_json::from_str(&existing_raw).unwrap_or_else(|_| json!({}));
    if !doc.is_object() {
        doc = json!({});
    }
    let before = doc.clone();
    if let Some(obj) = doc.as_object_mut() {
        if let Some(wake) = env_map
            .get("NEXUS_WAKE_PHRASE")
            .or_else(|| env_map.get("NEXUS_WAKE_WORD"))
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
        {
            obj.insert("wake_phrase".into(), json!(wake));
        }
        if let Some(dict) = env_map
            .get("NEXUS_DICTATION_KEY")
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
        {
            obj.insert("dictation_key".into(), json!(dict));
        }
        if let Some(voice) = env_map
            .get("NEXUS_TTS_VOICE")
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
        {
            let clean = voice.strip_prefix("kokoro:").unwrap_or(voice);
            if !clean.is_empty() {
                obj.insert("narration_voice".into(), json!(format!("kokoro:{clean}")));
            }
        }
    }
    if doc != before || !path.is_file() {
        if let Ok(pretty) = serde_json::to_string_pretty(&doc) {
            let _ = atomic_write(path, &pretty);
        }
    }
}

fn reset_startup_guard_at(path: &Path) {
    let _ = atomic_write(path, "{\"unfinished\": 0}");
}

fn spawn_bar_restart(exe_path: &Path, work_dir: &Path, guard_path: &Path) -> bool {
    if !exe_path.is_file() {
        return false;
    }
    let script = concat!(
        "Start-Sleep -Milliseconds 250; ",
        "Stop-Process -Name 'Nue' -Force -ErrorAction SilentlyContinue; ",
        "Start-Sleep -Milliseconds 900; ",
        "if ($env:NUE_RELOAD_GUARD) { ",
        "[System.IO.File]::WriteAllText($env:NUE_RELOAD_GUARD, '{\"unfinished\": 0}', [System.Text.UTF8Encoding]::new($false)) ",
        "}; ",
        "if ($env:NUE_RELOAD_EXE -and (Test-Path -LiteralPath $env:NUE_RELOAD_EXE)) { ",
        "Start-Process -FilePath $env:NUE_RELOAD_EXE -WorkingDirectory $env:NUE_RELOAD_DIR ",
        "}"
    );
    Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-WindowStyle",
            "Hidden",
            "-Command",
            script,
        ])
        .env("NUE_RELOAD_EXE", exe_path)
        .env("NUE_RELOAD_DIR", work_dir)
        .env("NUE_RELOAD_GUARD", guard_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP)
        .spawn()
        .is_ok()
}

fn spawn_env_watcher(exit_after_restart: bool) {
    std::thread::spawn(move || {
        let base = local_nue_app_dir();
        let env_path = base.join("config").join(".env");
        let settings_path = base.join("config").join("nue_settings.json");
        let guard_path = base.join("startup-guard.json");

        let mut baseline: Option<BTreeMap<String, String>> = std::fs::read_to_string(&env_path)
            .ok()
            .map(|raw| watched_env_snapshot(&parse_env_text(&raw)));

        loop {
            std::thread::sleep(Duration::from_millis(ENV_POLL_INTERVAL_MS));
            let Ok(mut raw) = std::fs::read_to_string(&env_path) else {
                continue;
            };
            let snap = watched_env_snapshot(&parse_env_text(&raw));
            let Some(prev) = baseline.as_ref() else {
                baseline = Some(snap);
                continue;
            };
            if watched_env_changed(prev, &snap).is_empty() {
                continue;
            }

            // Debounce 2000 ms until `.env` content is unchanged across two checks.
            for _ in 0..15 {
                std::thread::sleep(Duration::from_millis(ENV_DEBOUNCE_MS));
                match std::fs::read_to_string(&env_path) {
                    Ok(next_raw) if next_raw == raw => break,
                    Ok(next_raw) => raw = next_raw,
                    Err(_) => continue,
                }
            }

            let settled_map = parse_env_text(&raw);
            let settled_snap = watched_env_snapshot(&settled_map);
            let changed = watched_env_changed(prev, &settled_snap);
            baseline = Some(settled_snap);
            if changed.is_empty() {
                continue;
            }

            eprintln!("nue_brain: detected .env voice change ({})", changed.join(", "));
            sync_nue_settings_json(&settings_path, &settled_map);
            if engine_port_open() {
                let _ = http_json(
                    "POST",
                    &format!("http://127.0.0.1:{ENGINE_PORT}/api/voice-settings/reload"),
                    Some(&json!({})),
                    10,
                );
            }
            reset_startup_guard_at(&guard_path);

            if std::env::var("NUE_DISABLE_BAR_RESTART").unwrap_or_default() == "1" {
                continue;
            }

            let nue_dir = app_root().join("Nue");
            let exe_path = nue_dir.join("Nue.exe");
            if spawn_bar_restart(&exe_path, &nue_dir, &guard_path) && exit_after_restart {
                std::thread::sleep(Duration::from_millis(1500));
                std::process::exit(0);
            }
        }
    });
}

// ── the engine ────────────────────────────────────────────────────────────

fn engine_port_open() -> bool {
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], ENGINE_PORT));
    TcpStream::connect_timeout(&addr, Duration::from_millis(120)).is_ok()
}

/// Make sure the engine is running (the bar can be used on its own).
fn ensure_engine() {
    if engine_port_open() {
        return;
    }
    let exe = backend_dir().join("nue_engine.exe");
    if !exe.is_file() {
        return;
    }
    let _ = Command::new(exe)
        .current_dir(app_root())
        .env("ARCH_MANAGED", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
    for _ in 0..40 {
        std::thread::sleep(Duration::from_millis(200));
        if engine_port_open() {
            return;
        }
    }
}

// ── the server ────────────────────────────────────────────────────────────

fn is_loopback_name(name: &str) -> bool {
    matches!(name, "127.0.0.1" | "localhost" | "::1")
}

fn is_allowed_host(host: Option<&str>) -> bool {
    let Some(raw) = host else {
        return true;
    };
    let h = raw.trim().to_ascii_lowercase();
    if h.is_empty() {
        return true;
    }
    let name = if h.starts_with('[') {
        h.split(']').next().unwrap_or("").trim_start_matches('[')
    } else {
        h.split(':').next().unwrap_or("")
    };
    is_loopback_name(name)
}

fn validate_origin(origin: Option<&str>) -> Result<Option<String>, ()> {
    let Some(raw) = origin else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed == "null" {
        // Reject opaque/sandboxed iframe origins (nue_brain is only called by local processes).
        return Err(());
    }
    let lower = trimmed.to_ascii_lowercase();
    let rest = if let Some(r) = lower.strip_prefix("http://") {
        r
    } else if let Some(r) = lower.strip_prefix("https://") {
        r
    } else {
        return Err(());
    };
    let authority = rest.split('/').next().unwrap_or("");
    let host = if authority.starts_with('[') {
        authority
            .split(']')
            .next()
            .unwrap_or("")
            .trim_start_matches('[')
    } else {
        authority.split(':').next().unwrap_or("")
    };
    if is_loopback_name(host) {
        Ok(Some(trimmed.to_string()))
    } else {
        Err(())
    }
}

fn is_cross_site_fetch(sec_fetch_site: Option<&str>) -> bool {
    matches!(
        sec_fetch_site
            .map(|s| s.trim().to_ascii_lowercase())
            .as_deref(),
        Some("cross-site")
    )
}

fn handle_client(mut stream: TcpStream, alias: &str) {
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(60)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(120)));
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let mut content_length = 0usize;
    let mut header_end = 0usize;
    let mut host_hdr: Option<String> = None;
    let mut origin_hdr: Option<String> = None;
    let mut sec_fetch_site: Option<String> = None;
    let mut expect_continue = false;

    loop {
        match stream.read(&mut tmp) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&tmp[..n]);
                if header_end == 0 {
                    if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        header_end = p + 4;
                        let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
                        for line in head.lines().skip(1) {
                            if let Some((k, v)) = line.split_once(':') {
                                let key = k.trim();
                                let val = v.trim();
                                if key.eq_ignore_ascii_case("content-length") {
                                    content_length = val.parse().unwrap_or(0);
                                } else if key.eq_ignore_ascii_case("host") {
                                    host_hdr = Some(val.to_string());
                                } else if key.eq_ignore_ascii_case("origin") {
                                    origin_hdr = Some(val.to_string());
                                } else if key.eq_ignore_ascii_case("sec-fetch-site") {
                                    sec_fetch_site = Some(val.to_string());
                                } else if key.eq_ignore_ascii_case("expect")
                                    && val.eq_ignore_ascii_case("100-continue")
                                {
                                    expect_continue = true;
                                }
                            }
                        }
                        // Security: block DNS rebinding & cross-origin CSRF before reading body.
                        if !is_allowed_host(host_hdr.as_deref()) {
                            respond(
                                &mut stream,
                                403,
                                "application/json",
                                b"{\"error\":\"forbidden host\"}",
                                None,
                            );
                            return;
                        }
                        if validate_origin(origin_hdr.as_deref()).is_err() {
                            respond(
                                &mut stream,
                                403,
                                "application/json",
                                b"{\"error\":\"forbidden origin\"}",
                                None,
                            );
                            return;
                        }
                        if is_cross_site_fetch(sec_fetch_site.as_deref()) {
                            respond(
                                &mut stream,
                                403,
                                "application/json",
                                b"{\"error\":\"cross-site request blocked\"}",
                                None,
                            );
                            return;
                        }
                        if content_length > MAX_REQUEST_BODY {
                            respond(
                                &mut stream,
                                413,
                                "application/json",
                                b"{\"error\":\"payload too large\"}",
                                None,
                            );
                            return;
                        }
                        if expect_continue && buf.len() < header_end + content_length {
                            let _ = stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n");
                            let _ = stream.flush();
                        }
                    } else if buf.len() > 64 * 1024 {
                        return;
                    }
                }
                if header_end > 0 && buf.len() >= header_end + content_length {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    if header_end == 0 || buf.len() < header_end + content_length {
        return;
    }
    let cors_origin = validate_origin(origin_hdr.as_deref()).ok().flatten();
    let head_text = String::from_utf8_lossy(&buf[..header_end]);
    let first_line = head_text.lines().next().unwrap_or("");
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or("GET").to_string();
    let path = parts
        .next()
        .unwrap_or("/")
        .split('?')
        .next()
        .unwrap_or("/")
        .to_string();

    if method.eq_ignore_ascii_case("OPTIONS") {
        let cors = match cors_origin.as_deref() {
            Some(o) => format!("Access-Control-Allow-Origin: {o}\r\nVary: Origin\r\n"),
            None => String::new(),
        };
        let head = format!(
            "HTTP/1.1 204 No Content\r\n{}Access-Control-Allow-Methods: GET, POST, OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type, Authorization\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            cors
        );
        let _ = stream.write_all(head.as_bytes());
        let _ = stream.flush();
        return;
    }

    let body: Value = serde_json::from_slice(&buf[header_end..header_end + content_length])
        .unwrap_or(Value::Null);

    // Health and metadata endpoints
    if path.ends_with("/health") || path.ends_with("/api/health") || path.ends_with("/v1/health") {
        let doc = json!({"status": "ok", "model": alias});
        respond(
            &mut stream,
            200,
            "application/json",
            &serde_json::to_vec(&doc).unwrap_or_default(),
            cors_origin.as_deref(),
        );
        return;
    }
    if path.ends_with("/v1/models") {
        let doc = json!({
            "object": "list",
            "data": [{
                "id": alias,
                "object": "model",
                "owned_by": "nue"
            }]
        });
        respond(
            &mut stream,
            200,
            "application/json",
            &serde_json::to_vec(&doc).unwrap_or_default(),
            cors_origin.as_deref(),
        );
        return;
    }
    if path.ends_with("/props") {
        let doc = json!({
            "default_generation_settings": {"n_ctx": 4096},
            "total_slots": 1
        });
        respond(
            &mut stream,
            200,
            "application/json",
            &serde_json::to_vec(&doc).unwrap_or_default(),
            cors_origin.as_deref(),
        );
        return;
    }
    if path.ends_with("/api/models") || path.ends_with("/api/tags") {
        let doc = json!({"models": [
            {"name": "luna:latest", "model": "luna:latest"},
            {"name": "mushy:latest", "model": "mushy:latest"},
            {"name": "wun:latest", "model": "wun:latest"}
        ]});
        respond(
            &mut stream,
            200,
            "application/json",
            &serde_json::to_vec(&doc).unwrap_or_default(),
            cors_origin.as_deref(),
        );
        return;
    }
    if path.ends_with("/api/version") {
        let doc = json!({"version": "nue-brain"});
        respond(
            &mut stream,
            200,
            "application/json",
            &serde_json::to_vec(&doc).unwrap_or_default(),
            cors_origin.as_deref(),
        );
        return;
    }
    if path.ends_with("/api/show") {
        let doc = json!({"license": "MIT", "details": {"family": "nue"}});
        respond(
            &mut stream,
            200,
            "application/json",
            &serde_json::to_vec(&doc).unwrap_or_default(),
            cors_origin.as_deref(),
        );
        return;
    }

    let is_openai = is_openai_chat_path(&path);
    if !is_openai && !path.ends_with("/api/chat") && !path.ends_with("/api/generate") {
        // Be forgiving about the exact path the client uses.
        let lower = path.to_ascii_lowercase();
        if !(lower.contains("chat") || lower.contains("generate")) {
            eprintln!("nue_brain: unknown path {path}");
            respond(
                &mut stream,
                404,
                "application/json",
                b"{\"error\":\"not found\"}",
                cors_origin.as_deref(),
            );
            return;
        }
    }
    let is_generate = !is_openai && path.to_ascii_lowercase().contains("generate");
    let protocol = if is_openai {
        StreamProtocol::OpenAiSse
    } else {
        StreamProtocol::OllamaNdjson
    };

    let messages = if is_generate {
        // Ollama's classic endpoint: {"prompt": "...", "system": "..."}
        let prompt = body
            .get("prompt")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let mut msgs: Vec<Value> = Vec::new();
        if let Some(sys) = body.get("system").and_then(|v| v.as_str()) {
            if !sys.is_empty() {
                msgs.push(json!({"role": "system", "content": sys}));
            }
        }
        msgs.push(json!({"role": "user", "content": prompt}));
        json!(msgs)
    } else {
        body.get("messages").cloned().unwrap_or_else(|| json!([]))
    };
    let requested = body
        .get("model")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(alias);
    let streaming = body
        .get("stream")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let last_user = extract_last_user_text(&messages);

    // ── a line the bar wants spoken verbatim ───────────────────────────
    if let Some(rest) = last_user.trim_start().strip_prefix(SAY_MARKER) {
        let text = rest.trim().to_string();
        if is_openai {
            let created = unix_now_secs();
            if streaming {
                let mut body_str = format_openai_sse_chunk(requested, &text, created, true);
                body_str.push_str(&format_openai_sse_done(requested, created));
                respond(
                    &mut stream,
                    200,
                    "text/event-stream",
                    body_str.as_bytes(),
                    cors_origin.as_deref(),
                );
            } else {
                let out = openai_completion_json(requested, &text, created);
                respond(
                    &mut stream,
                    200,
                    "application/json",
                    &serde_json::to_vec(&out).unwrap_or_default(),
                    cors_origin.as_deref(),
                );
            }
        } else if streaming {
            let payload = json!({
                "model": requested,
                "created_at": chrono_now_cached(),
                "message": {"role": "assistant", "content": text},
                "response": text,
                "chunk": text,
                "done": true,
                "done_reason": "stop",
            });
            let line = format!("{payload}\n");
            respond(
                &mut stream,
                200,
                "application/x-ndjson",
                line.as_bytes(),
                cors_origin.as_deref(),
            );
        } else {
            let out = json!({
                "model": requested,
                "created_at": chrono_now(),
                "message": {"role": "assistant", "content": text},
                "response": text,
                "chunk": text,
                "done": true,
                "done_reason": "stop",
            });
            respond(
                &mut stream,
                200,
                "application/json",
                &serde_json::to_vec(&out).unwrap_or_default(),
                cors_origin.as_deref(),
            );
        }
        return;
    }

    // ── OpenAI passthrough for tools, response_format, or image_url ────
    let passthrough = needs_openai_passthrough(&body, &messages);
    if is_openai && passthrough {
        ensure_engine();
        let url = format!("http://127.0.0.1:{ENGINE_PORT}/api/openai/v1/chat/completions");
        proxy_openai_passthrough(
            &url,
            &body,
            requested,
            streaming,
            &mut stream,
            cors_origin.as_deref(),
        );
        return;
    }

    let classifier = looks_like_classifier(&messages);

    // ── full PC optimisation (only when no tools/response_format/image_url/classifier)
    if !passthrough && !classifier && is_full_optimization_request(&last_user) {
        if streaming {
            match protocol {
                StreamProtocol::OpenAiSse => write_sse_head(&mut stream, cors_origin.as_deref()),
                StreamProtocol::OllamaNdjson => {
                    write_ndjson_head(&mut stream, cors_origin.as_deref())
                }
            }
            stream_optimization(requested, protocol, &mut stream);
        } else {
            let text = start_background_optimization();
            if is_openai {
                let out = openai_completion_json(requested, text, unix_now_secs());
                respond(
                    &mut stream,
                    200,
                    "application/json",
                    &serde_json::to_vec(&out).unwrap_or_default(),
                    cors_origin.as_deref(),
                );
            } else {
                let out = json!({
                    "model": requested,
                    "created_at": chrono_now(),
                    "message": {"role": "assistant", "content": text},
                    "response": text,
                    "chunk": text,
                    "done": true,
                    "done_reason": "stop",
                });
                respond(
                    &mut stream,
                    200,
                    "application/json",
                    &serde_json::to_vec(&out).unwrap_or_default(),
                    cors_origin.as_deref(),
                );
            }
        }
        return;
    }

    // ── normal chat / voice commands: hand it to the engine ────────────
    ensure_engine();
    let engine = format!("http://127.0.0.1:{ENGINE_PORT}");
    let ollama_messages = normalize_messages_for_ollama(&messages);

    if streaming {
        match protocol {
            StreamProtocol::OpenAiSse => write_sse_head(&mut stream, cors_origin.as_deref()),
            StreamProtocol::OllamaNdjson => write_ndjson_head(&mut stream, cors_origin.as_deref()),
        }

        if engine_stream(
            &format!("{engine}/api/ollama/api/chat"),
            &ollama_messages,
            requested,
            classifier,
            protocol,
            &mut stream,
        ) {
            return;
        }
        // The engine would not stream, so fall back to the plain answer.
        let reply = http_json(
            "POST",
            &format!("{engine}/api/ollama/api/chat"),
            Some(&json!({
                "model": requested,
                "messages": ollama_messages,
                "stream": false,
                "force_local": classifier,
            })),
            300,
        );
        let content = reply
            .as_ref()
            .and_then(|v| v.pointer("/message/content"))
            .and_then(|v| v.as_str())
            .unwrap_or("I could not reach a model just now.")
            .to_string();
        match protocol {
            StreamProtocol::OllamaNdjson => {
                let _ = emit_chunk(&mut stream, requested, &content, true);
            }
            StreamProtocol::OpenAiSse => {
                let created = unix_now_secs();
                let mut first = true;
                let _ =
                    emit_openai_sse_chunk(&mut stream, requested, &content, created, &mut first);
                emit_openai_sse_done(&mut stream, requested, created);
            }
        }
        return;
    }

    let reply = http_json(
        "POST",
        &format!("{engine}/api/ollama/api/chat"),
        Some(&json!({
            "model": requested,
            "messages": ollama_messages,
            "stream": false,
            "force_local": classifier,
        })),
        300,
    );
    let content = reply
        .as_ref()
        .and_then(|v| v.pointer("/message/content"))
        .and_then(|v| v.as_str())
        .unwrap_or("I could not reach a model just now.")
        .to_string();

    if is_openai {
        let out = openai_completion_json(requested, &content, unix_now_secs());
        respond(
            &mut stream,
            200,
            "application/json",
            &serde_json::to_vec(&out).unwrap_or_default(),
            cors_origin.as_deref(),
        );
    } else {
        let out = json!({
            "model": requested,
            "created_at": chrono_now(),
            "message": {"role": "assistant", "content": content},
            "response": content,
            "chunk": content,
            "done": true,
            "done_reason": "stop",
        });
        respond(
            &mut stream,
            200,
            "application/json",
            &serde_json::to_vec(&out).unwrap_or_default(),
            cors_origin.as_deref(),
        );
    }
}

fn respond(
    stream: &mut TcpStream,
    status: u16,
    ctype: &str,
    body: &[u8],
    cors_origin: Option<&str>,
) {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        413 => "Payload Too Large",
        500 => "Internal Server Error",
        _ => "Error",
    };
    let cors = match cors_origin {
        Some(o) => format!("Access-Control-Allow-Origin: {o}\r\nVary: Origin\r\n"),
        None => String::new(),
    };
    let head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nX-Content-Type-Options: nosniff\r\n{}Connection: close\r\n\r\n",
        status,
        reason,
        ctype,
        body.len(),
        cors
    );
    let mut pkt = Vec::with_capacity(head.len() + body.len());
    pkt.extend_from_slice(head.as_bytes());
    pkt.extend_from_slice(body);
    let _ = stream.write_all(&pkt);
    let _ = stream.flush();
}

const MAX_CONCURRENT_CONNECTIONS: usize = 64;

fn existing_brain_healthy(port: u16) -> bool {
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let Ok(mut s) = TcpStream::connect_timeout(&addr, Duration::from_millis(250)) else {
        return false;
    };
    let _ = s.set_read_timeout(Some(Duration::from_millis(800)));
    let _ = s.set_write_timeout(Some(Duration::from_millis(800)));
    let req = format!(
        "GET /health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
    );
    if s.write_all(req.as_bytes()).is_err() {
        return false;
    }
    let mut buf = [0u8; 512];
    match s.read(&mut buf) {
        Ok(n) if n > 0 => {
            let head = String::from_utf8_lossy(&buf[..n]);
            head.starts_with("HTTP/1.1 200") && head.contains("\"status\":\"ok\"")
        }
        _ => false,
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let cfg = parse_cli_args(&args);

    // Defense in depth: guarantee loopback binding even if CliConfig were constructed elsewhere.
    let bind_host = clamp_loopback_host(&cfg.host);
    let listener = match TcpListener::bind((bind_host.as_str(), cfg.port)) {
        Ok(l) => l,
        Err(e) => {
            if !cfg.spawned_by_bar
                && e.kind() == std::io::ErrorKind::AddrInUse
                && existing_brain_healthy(cfg.port)
            {
                eprintln!(
                    "nue_brain: verified healthy instance already listening on {bind_host}:{}; exiting cleanly",
                    cfg.port
                );
                std::process::exit(0);
            }
            eprintln!("nue_brain: cannot bind {bind_host}:{} - {e}", cfg.port);
            std::process::exit(1);
        }
    };
    let bound_port = listener.local_addr().map(|a| a.port()).unwrap_or(cfg.port);
    eprintln!(
        "nue_brain: listening on http://{bind_host}:{bound_port} (alias={})",
        cfg.alias
    );
    let _ = atomic_write(
        &app_root().join("backend").join("nue_brain.port"),
        &format!("{bound_port}"),
    );

    // Start the engine straight away so the bar's readiness probe and the
    // first real question never have to wait for it.
    {
        let engine = backend_dir().join("nue_engine.exe");
        if engine.is_file() && !engine_port_open() {
            let _ = Command::new(engine)
                .current_dir(app_root())
                .env("ARCH_MANAGED", "1")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(CREATE_NO_WINDOW)
                .spawn();
        }
    }

    // Pre-warm the local Kokoro-82M TTS server in the background so narration
    // starts immediately as soon as the first answer completes.
    {
        let tts_port: u16 = std::env::var("NUE_KOKORO_PORT")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(48099);
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], tts_port));
        if TcpStream::connect_timeout(&addr, Duration::from_millis(80)).is_err() {
            let script = backend_dir().join("kokoro_tts_server.py");
            if script.is_file() {
                let mut py = "pythonw.exe".to_string();
                if let Ok(local) = std::env::var("LOCALAPPDATA") {
                    for ver in ["Python312", "Python313", "Python311", "Python314"] {
                        let cand = PathBuf::from(&local)
                            .join("Programs")
                            .join("Python")
                            .join(ver)
                            .join("pythonw.exe");
                        if cand.is_file() {
                            py = cand.to_string_lossy().to_string();
                            break;
                        }
                    }
                }
                let _ = Command::new(&py)
                    .arg(&script)
                    .env("NUE_KOKORO_PORT", tts_port.to_string())
                    .env("ONNX_PROVIDER", "CPUExecutionProvider")
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP)
                    .spawn();
            }
        }
    }

    // Watch `%LOCALAPPDATA%\Nue App\config\.env` for live voice/wake/hotkey edits
    // when spawned by `Nue.exe`.
    if cfg.spawned_by_bar
        && std::env::var("NUE_AUTO_RELOAD_ENV").unwrap_or_default() != "0"
    {
        spawn_env_watcher(cfg.spawned_with_model_flag);
    }

    let alias = Arc::new(cfg.alias);
    let active_conns = Arc::new(AtomicUsize::new(0));
    for stream in listener.incoming() {
        let Ok(mut s) = stream else { continue };
        let prev = active_conns.fetch_add(1, Ordering::AcqRel);
        if prev >= MAX_CONCURRENT_CONNECTIONS {
            active_conns.fetch_sub(1, Ordering::AcqRel);
            respond(
                &mut s,
                503,
                "application/json",
                b"{\"error\":\"server busy\"}",
                None,
            );
            continue;
        }
        let alias_cl = Arc::clone(&alias);
        let counter = Arc::clone(&active_conns);
        std::thread::spawn(move || {
            struct Guard(Arc<AtomicUsize>);
            impl Drop for Guard {
                fn drop(&mut self) {
                    self.0.fetch_sub(1, Ordering::AcqRel);
                }
            }
            let _guard = Guard(counter);
            let _ = s.set_nodelay(true);
            handle_client(s, &alias_cl);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn send_raw_http(alias: &str, request: &str) -> String {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind ephemeral port");
        let addr = listener.local_addr().expect("local_addr");
        let alias_owned = alias.to_string();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            handle_client(stream, &alias_owned);
        });

        let mut client = TcpStream::connect(addr).expect("connect");
        let _ = client.set_read_timeout(Some(Duration::from_secs(5)));
        let _ = client.set_write_timeout(Some(Duration::from_secs(5)));
        client
            .write_all(request.as_bytes())
            .expect("write request");
        client.flush().expect("flush");

        // Read until Content-Length or chunked terminator (0\r\n\r\n) so tests
        // never hang on Windows loopback stacks that delay TCP FIN delivery.
        let mut resp = Vec::new();
        let mut tmp = [0u8; 4096];
        let mut head_end: Option<usize> = None;
        let mut content_len: Option<usize> = None;
        let mut chunked = false;
        loop {
            match client.read(&mut tmp) {
                Ok(0) => break,
                Ok(n) => {
                    resp.extend_from_slice(&tmp[..n]);
                    if head_end.is_none() {
                        if let Some(pos) = resp.windows(4).position(|w| w == b"\r\n\r\n") {
                            let end = pos + 4;
                            head_end = Some(end);
                            let h = String::from_utf8_lossy(&resp[..end]);
                            for line in h.lines().skip(1) {
                                if let Some((k, v)) = line.split_once(':') {
                                    if k.trim().eq_ignore_ascii_case("content-length") {
                                        content_len = v.trim().parse::<usize>().ok();
                                    } else if k.trim().eq_ignore_ascii_case("transfer-encoding")
                                        && v.to_ascii_lowercase().contains("chunked")
                                    {
                                        chunked = true;
                                    }
                                }
                            }
                        }
                    }
                    if let Some(end) = head_end {
                        if let Some(cl) = content_len {
                            if resp.len() >= end + cl {
                                resp.truncate(end + cl);
                                break;
                            }
                        } else if chunked && resp[end..].windows(5).any(|w| w == b"0\r\n\r\n") {
                            break;
                        }
                    }
                }
                Err(_) => break,
            }
        }
        drop(client);
        server.join().expect("server thread");
        String::from_utf8_lossy(&resp).to_string()
    }

    #[test]
    fn utc_timestamp_formatting_matches_known_epochs() {
        assert_eq!(format_utc_secs(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_utc_secs(1_704_067_200), "2024-01-01T00:00:00Z");
        assert_eq!(format_utc_secs(1_796_534_405), "2026-12-06T05:20:05Z");
    }

    #[test]
    fn security_guards_reject_external_hosts_and_origins() {
        assert!(is_allowed_host(None));
        assert!(is_allowed_host(Some("127.0.0.1:11434")));
        assert!(is_allowed_host(Some("localhost:11434")));
        assert!(is_allowed_host(Some("[::1]:11434")));
        assert!(!is_allowed_host(Some("evil.example")));
        assert!(!is_allowed_host(Some("127.0.0.1.evil.example")));

        assert_eq!(validate_origin(None), Ok(None));
        assert_eq!(
            validate_origin(Some("http://127.0.0.1:7860")),
            Ok(Some("http://127.0.0.1:7860".into()))
        );
        assert!(validate_origin(Some("https://evil.example")).is_err());
        assert!(validate_origin(Some("null")).is_err());
        assert!(is_cross_site_fetch(Some("cross-site")));
        assert!(!is_cross_site_fetch(Some("same-origin")));
    }

    #[test]
    fn cli_defaults_and_full_bar_invocation() {
        let def = parse_cli_args(&["nue_brain.exe"]);
        assert_eq!(def.host, "127.0.0.1");
        assert_eq!(def.port, 11434);
        assert_eq!(def.alias, "luna:latest");
        assert!(!def.spawned_by_bar);
        assert!(!def.spawned_with_model_flag);

        let full = parse_cli_args(&[
            "nue_brain.exe",
            "-m",
            "model.gguf",
            "--host",
            "127.0.0.1",
            "--port",
            "54321",
            "-a",
            "nue-local1",
            "-c",
            "16384",
            "-np",
            "2",
            "-ngl",
            "99",
            "--jinja",
            "--no-webui",
            "--mmproj",
            "mmproj.gguf",
            "--threads",
            "6",
            "-t",
            "4",
            "--batch-size",
            "512",
            "-b",
            "256",
            "--unknown-flag",
            "ignored-value",
        ]);
        assert_eq!(full.host, "127.0.0.1");
        assert_eq!(full.port, 54321);
        assert_eq!(full.alias, "nue-local1");
        assert!(full.spawned_by_bar);
        assert!(full.spawned_with_model_flag);
    }

    #[test]
    fn cli_clamps_non_loopback_hosts_and_supports_equals_syntax() {
        let external = parse_cli_args(&[
            "nue_brain.exe",
            "--host",
            "0.0.0.0",
            "--port=18080",
            "--alias=custom-brain",
        ]);
        assert_eq!(external.host, "127.0.0.1");
        assert_eq!(external.port, 18080);
        assert_eq!(external.alias, "custom-brain");
        assert!(external.spawned_by_bar);
        assert!(!external.spawned_with_model_flag);

        let lan = parse_cli_args(&["nue_brain.exe", "--host", "localhost", "--host", "192.168.1.9"]);
        assert_eq!(lan.host, "127.0.0.1");

        let lh = parse_cli_args(&["nue_brain.exe", "--host", "localhost"]);
        assert_eq!(lh.host, "127.0.0.1");

        let v6 = parse_cli_args(&["nue_brain.exe", "--host=[::1]"]);
        assert_eq!(v6.host, "::1");
    }

    #[test]
    fn openai_json_and_sse_formatting_matches_spec() {
        let doc = openai_completion_json("nue-local1", "Hello world", 1_796_534_405);
        assert_eq!(doc["id"], "chatcmpl-nue");
        assert_eq!(doc["object"], "chat.completion");
        assert_eq!(doc["created"], 1_796_534_405);
        assert_eq!(doc["model"], "nue-local1");
        assert_eq!(doc["choices"][0]["index"], 0);
        assert_eq!(doc["choices"][0]["message"]["role"], "assistant");
        assert_eq!(doc["choices"][0]["message"]["content"], "Hello world");
        assert_eq!(doc["choices"][0]["finish_reason"], "stop");
        assert_eq!(doc["usage"]["total_tokens"], 0);

        let first = format_openai_sse_chunk("nue-local1", "Hi ", 100, true);
        assert!(first.starts_with("data: "));
        assert!(first.ends_with("\n\n"));
        let first_val: Value =
            serde_json::from_str(first.trim_start_matches("data: ").trim()).unwrap();
        assert_eq!(first_val["object"], "chat.completion.chunk");
        assert_eq!(first_val["choices"][0]["delta"]["role"], "assistant");
        assert_eq!(first_val["choices"][0]["delta"]["content"], "Hi ");
        assert!(first_val["choices"][0]["finish_reason"].is_null());

        let second = format_openai_sse_chunk("nue-local1", "there", 100, false);
        let second_val: Value =
            serde_json::from_str(second.trim_start_matches("data: ").trim()).unwrap();
        assert!(second_val["choices"][0]["delta"].get("role").is_none());
        assert_eq!(second_val["choices"][0]["delta"]["content"], "there");

        let done = format_openai_sse_done("nue-local1", 100);
        assert!(done.ends_with("data: [DONE]\n\n"));
        let parts: Vec<&str> = done.split("\n\n").filter(|s| !s.is_empty()).collect();
        assert_eq!(parts.len(), 2);
        let stop_val: Value =
            serde_json::from_str(parts[0].trim_start_matches("data: ").trim()).unwrap();
        assert_eq!(stop_val["choices"][0]["delta"], json!({}));
        assert_eq!(stop_val["choices"][0]["finish_reason"], "stop");
        assert_eq!(parts[1], "data: [DONE]");
    }

    #[test]
    fn multimodal_text_extraction_and_image_url_detection() {
        let plain = json!([
            {"role": "system", "content": "Be brief"},
            {"role": "user", "content": "First"},
            {"role": "assistant", "content": "Ack"},
            {"role": "user", "content": "Optimize my PC"}
        ]);
        assert_eq!(extract_last_user_text(&plain), "Optimize my PC");
        assert!(!has_image_url(&plain));

        let mm_text_only = json!([
            {
                "role": "user",
                "content": [
                    {"type": "text", "text": "Line one"},
                    {"type": "text", "text": "Line two"}
                ]
            }
        ]);
        assert_eq!(extract_last_user_text(&mm_text_only), "Line one\nLine two");
        assert!(!has_image_url(&mm_text_only));
        let norm = normalize_messages_for_ollama(&mm_text_only);
        assert_eq!(norm[0]["content"], "Line one\nLine two");

        let mm_img = json!([
            {
                "role": "user",
                "content": [
                    {"type": "text", "text": "What is on my screen?"},
                    {"type": "image_url", "image_url": {"url": "data:image/png;base64,AAAA"}}
                ]
            }
        ]);
        assert_eq!(extract_last_user_text(&mm_img), "What is on my screen?");
        assert!(has_image_url(&mm_img));

        assert!(needs_openai_passthrough(&json!({"messages": mm_img}), &mm_img));
        assert!(needs_openai_passthrough(
            &json!({"tools": [{"type": "function", "function": {"name": "open_app"}}]}),
            &plain
        ));
        assert!(!needs_openai_passthrough(&json!({"tools": []}), &plain));
        assert!(needs_openai_passthrough(
            &json!({"response_format": {"type": "json_object"}}),
            &plain
        ));
        assert!(needs_openai_passthrough(
            &json!({"response_format": {"type": "json_schema", "json_schema": {}}}),
            &plain
        ));
        assert!(!needs_openai_passthrough(&json!({"response_format": null}), &plain));
        assert!(!needs_openai_passthrough(
            &json!({"response_format": {"type": "text"}}),
            &plain
        ));

        let mm_classifier = json!([
            {"role": "system", "content": [{"type": "text", "text": "Reply with JSON only."}]}
        ]);
        assert!(looks_like_classifier(&mm_classifier));
    }

    #[test]
    fn optimization_intent_positives_and_negatives() {
        let positives = [
            "optimize my pc",
            "Optimise my PC",
            "optimize my laptop",
            "optimise my laptop",
            "optimize my computer",
            "optimise my computer",
            "optimize my machine",
            "optimize this pc",
            "optimize pc",
            "optimize the pc",
            "optimize the computer",
            "optimize windows",
            "optimize my system",
            "speed up my pc",
            "speed up my laptop",
            "speed up my computer",
            "boost my pc",
            "boost my laptop",
            "boost my computer",
            "clean up my pc",
            "clean up my laptop",
            "clean up my computer",
            "cleanup my pc",
            "tune up my pc",
            "tune up my laptop",
            "tune up my computer",
            "my pc is slow",
            "my laptop is slow",
            "full pc optimization",
            "absolute full pc optimization",
            "optimize everything",
            "clean up my disk",
            "free up disk space",
            "clear temp files",
            "empty the recycle bin",
            "free up ram",
            "flush dns",
            "flush the dns",
            "disable startup apps",
            "best performance mode",
            "system integrity check",
            "run sfc",
            "run dism",
            "Hey Nue, please optimize my pc now!",
        ];
        for p in positives {
            assert!(
                is_full_optimization_request(p),
                "expected positive match for: {p}"
            );
        }

        let negatives = [
            "",
            "how do I optimize python code?",
            "what is gradient optimization?",
            "optimize this sql query",
            "convex optimization",
            "how do I bake bread?",
            "what is the weather?",
            "how to speed up a website",
            "speed up my website",
            "optimize my c++ compiler loop",
            "optimize my resume",
            "why is my pc slow?",
            "how do i flush dns on windows?",
            "Scan and audit my PC health without making changes",
            "hello there",
        ];
        for n in negatives {
            assert!(
                !is_full_optimization_request(n),
                "expected negative match for: {n}"
            );
        }
    }

    #[test]
    fn env_parsing_and_watched_vs_ignored_diffing() {
        let base_raw = "\u{feff}# comment\n\
            NEXUS_WAKE_PHRASE=\"Hey Nue\"\n\
            NEXUS_WAKE_SIMILARITY=0.68\n\
            NEXUS_TTS_VOICE='bm_daniel'\n\
            NEXUS_HUD_COLOR=\"#112233\"\n\
            NEXUS_HUD_POSITION=top\n\
            NEXUS_HUD_OPACITY=0.9\n\
            NEXUS_HUD_EYES=blue\n\
            NEXUS_HUD_CHARACTER=luna\n\
            NEXUS_HUD_OUTFIT=default\n";
        let base_map = parse_env_text(base_raw);
        assert_eq!(base_map.get("NEXUS_WAKE_PHRASE").map(String::as_str), Some("Hey Nue"));
        assert_eq!(base_map.get("NEXUS_WAKE_SIMILARITY").map(String::as_str), Some("0.68"));
        assert_eq!(base_map.get("NEXUS_TTS_VOICE").map(String::as_str), Some("bm_daniel"));
        assert_eq!(base_map.get("NEXUS_HUD_COLOR").map(String::as_str), Some("#112233"));

        let base_snap = watched_env_snapshot(&base_map);
        assert!(!base_snap.contains_key("NEXUS_HUD_COLOR"));
        assert!(!base_snap.contains_key("NEXUS_HUD_POSITION"));
        assert!(!base_snap.contains_key("NEXUS_HUD_OPACITY"));
        assert!(!base_snap.contains_key("NEXUS_HUD_EYES"));
        assert!(!base_snap.contains_key("NEXUS_HUD_CHARACTER"));
        assert!(!base_snap.contains_key("NEXUS_HUD_OUTFIT"));

        // Visual-only HUD edits must produce NO diff.
        let hud_only_raw = base_raw
            .replace("#112233", "#ff00aa")
            .replace("top", "bottom")
            .replace("default", "cyber");
        let hud_snap = watched_env_snapshot(&parse_env_text(&hud_only_raw));
        assert!(watched_env_changed(&base_snap, &hud_snap).is_empty());

        // Watched voice/hotkey edits must trigger diff.
        let voice_raw = format!(
            "{}\nNEXUS_DICTATION_KEY=\"right alt\"\n",
            base_raw.replace("Hey Nue", "Hey Nova")
        );
        let voice_snap = watched_env_snapshot(&parse_env_text(&voice_raw));
        let diff = watched_env_changed(&base_snap, &voice_snap);
        assert_eq!(
            diff,
            vec![
                "NEXUS_WAKE_PHRASE".to_string(),
                "NEXUS_DICTATION_KEY".to_string()
            ]
        );
    }

    #[test]
    fn sync_nue_settings_preserves_unknown_keys_and_prefixes_kokoro() {
        let dir = std::env::temp_dir().join(format!("nue_brain_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let settings_path = dir.join("nue_settings.json");
        let guard_path = dir.join("startup-guard.json");

        std::fs::write(
            &settings_path,
            r#"{"hud_theme":"dark","wake_phrase":"Old","keep_me":42}"#,
        )
        .unwrap();

        let env_map = parse_env_text(
            "NEXUS_WAKE_PHRASE=\"Hey Nue\"\nNEXUS_DICTATION_KEY=\"right alt\"\nNEXUS_TTS_VOICE=bm_daniel\n",
        );
        sync_nue_settings_json(&settings_path, &env_map);

        let updated: Value =
            serde_json::from_str(&std::fs::read_to_string(&settings_path).unwrap()).unwrap();
        assert_eq!(updated["hud_theme"], "dark");
        assert_eq!(updated["keep_me"], 42);
        assert_eq!(updated["wake_phrase"], "Hey Nue");
        assert_eq!(updated["dictation_key"], "right alt");
        assert_eq!(updated["narration_voice"], "kokoro:bm_daniel");

        // Ensure already-prefixed voice is not double-prefixed.
        let env_prefixed = parse_env_text("NEXUS_TTS_VOICE=kokoro:af_bella\n");
        sync_nue_settings_json(&settings_path, &env_prefixed);
        let updated2: Value =
            serde_json::from_str(&std::fs::read_to_string(&settings_path).unwrap()).unwrap();
        assert_eq!(updated2["narration_voice"], "kokoro:af_bella");

        reset_startup_guard_at(&guard_path);
        let guard: Value =
            serde_json::from_str(&std::fs::read_to_string(&guard_path).unwrap()).unwrap();
        assert_eq!(guard, json!({"unfinished": 0}));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn http_metadata_endpoints_and_say_fastpath_work_for_openai_and_ollama() {
        let health = send_raw_http(
            "nue-local1",
            "GET /health HTTP/1.1\r\nHost: 127.0.0.1:54321\r\n\r\n",
        );
        assert!(health.starts_with("HTTP/1.1 200 OK\r\n"));
        let (_, hbody) = health.split_once("\r\n\r\n").unwrap();
        let hjson: Value = serde_json::from_str(hbody).unwrap();
        assert_eq!(hjson, json!({"status": "ok", "model": "nue-local1"}));

        let models = send_raw_http(
            "nue-local1",
            "GET /v1/models HTTP/1.1\r\nHost: 127.0.0.1:54321\r\n\r\n",
        );
        let (_, mbody) = models.split_once("\r\n\r\n").unwrap();
        let mjson: Value = serde_json::from_str(mbody).unwrap();
        assert_eq!(
            mjson,
            json!({"object": "list", "data": [{"id": "nue-local1", "object": "model", "owned_by": "nue"}]})
        );

        let props = send_raw_http(
            "nue-local1",
            "GET /props HTTP/1.1\r\nHost: 127.0.0.1:54321\r\n\r\n",
        );
        let (_, pbody) = props.split_once("\r\n\r\n").unwrap();
        let pjson: Value = serde_json::from_str(pbody).unwrap();
        assert_eq!(
            pjson,
            json!({"default_generation_settings": {"n_ctx": 4096}, "total_slots": 1})
        );

        // OpenAI non-stream [nue-say]
        let payload = json!({
            "model": "nue-local1",
            "stream": false,
            "messages": [{"role": "user", "content": "[nue-say] Scanning disk now"}]
        })
        .to_string();
        let req = format!(
            "POST /v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1:54321\r\nContent-Length: {}\r\n\r\n{}",
            payload.len(),
            payload
        );
        let resp = send_raw_http("nue-local1", &req);
        let (_, rbody) = resp.split_once("\r\n\r\n").unwrap();
        let rjson: Value = serde_json::from_str(rbody).unwrap();
        assert_eq!(rjson["object"], "chat.completion");
        assert_eq!(rjson["choices"][0]["message"]["content"], "Scanning disk now");

        // OpenAI stream [nue-say] with CORS header & /chat/completions alias
        let spayload = json!({
            "stream": true,
            "messages": [{"role": "user", "content": [{"type": "text", "text": "[nue-say] Hello stream"}]}]
        })
        .to_string();
        let sreq = format!(
            "POST /chat/completions HTTP/1.1\r\nHost: 127.0.0.1:54321\r\nOrigin: http://127.0.0.1:7860\r\nContent-Length: {}\r\n\r\n{}",
            spayload.len(),
            spayload
        );
        let sresp = send_raw_http("nue-local1", &sreq);
        let (shead, sbody) = sresp.split_once("\r\n\r\n").unwrap();
        assert!(shead.contains("Content-Type: text/event-stream\r\n"));
        assert!(shead.contains("X-Content-Type-Options: nosniff\r\n"));
        assert!(shead.contains("Access-Control-Allow-Origin: http://127.0.0.1:7860\r\n"));
        assert!(sbody.contains("\"content\":\"Hello stream\""));
        assert!(sbody.contains("\"finish_reason\":\"stop\""));
        assert!(sbody.ends_with("data: [DONE]\n\n"));

        // Ollama stream [nue-say]
        let opayload = json!({
            "model": "luna:latest",
            "stream": true,
            "messages": [{"role": "user", "content": "[nue-say] Ollama hi"}]
        })
        .to_string();
        let oreq = format!(
            "POST /api/chat HTTP/1.1\r\nHost: 127.0.0.1:11434\r\nContent-Length: {}\r\n\r\n{}",
            opayload.len(),
            opayload
        );
        let oresp = send_raw_http("luna:latest", &oreq);
        let (ohead, obody) = oresp.split_once("\r\n\r\n").unwrap();
        assert!(ohead.contains("Content-Type: application/x-ndjson\r\n"));
        let ojson: Value = serde_json::from_str(obody.trim()).unwrap();
        assert_eq!(ojson["message"]["content"], "Ollama hi");
        assert_eq!(ojson["done"], true);

        // Security guard: cross-site & external host still return 403.
        let bad_host = send_raw_http(
            "nue-local1",
            "GET /health HTTP/1.1\r\nHost: evil.example\r\n\r\n",
        );
        assert!(bad_host.starts_with("HTTP/1.1 403 Forbidden\r\n"));

        let bad_origin = send_raw_http(
            "nue-local1",
            "GET /v1/models HTTP/1.1\r\nHost: 127.0.0.1:54321\r\nOrigin: https://evil.example\r\n\r\n",
        );
        assert!(bad_origin.starts_with("HTTP/1.1 403 Forbidden\r\n"));

        let bad_sfs = send_raw_http(
            "nue-local1",
            "GET /props HTTP/1.1\r\nHost: 127.0.0.1:54321\r\nSec-Fetch-Site: cross-site\r\n\r\n",
        );
        assert!(bad_sfs.starts_with("HTTP/1.1 403 Forbidden\r\n"));
    }
}
