//! Built-in OpenAI/Ollama HTTP bridge for `Nue.exe`'s `NEXUS_LLAMA_SERVER` hook.
//!
//! Previously this ran as a separate `nue_brain.exe` process that then spawned
//! `nue_engine.exe` + `pythonw.exe`. Merging it directly into `nue_engine`
//! eliminates `nue_brain.exe` completely so `Nue.exe` only ever launches ONE
//! ultra-lean unified backend process (with in-process Kokoro TTS and on-demand
//! in-process local GGUF inference).

use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

const MAX_BODY: usize = 25 * 1024 * 1024;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone)]
pub struct BridgeCli {
    pub host: String,
    pub port: u16,
    pub alias: String,
}

/// Detect whether `nue_engine.exe` was spawned by `Nue.exe` via `NEXUS_LLAMA_SERVER`
/// (which passes `--port <P>` / `-m <gguf>` / `-a <alias>` / `--host 127.0.0.1`).
pub fn parse_bridge_cli(args: &[String]) -> Option<BridgeCli> {
    let mut has_bridge_flag = false;
    let mut host = "127.0.0.1".to_string();
    let mut port: u16 = 0;
    let mut alias = "luna:latest".to_string();

    let mut i = 1;
    while i < args.len() {
        let arg = args[i].as_str();
        let (flag, inline) = match arg.split_once('=') {
            Some((f, v)) if f.starts_with('-') => (f, Some(v)),
            _ => (arg, None),
        };
        let mut take = || -> Option<String> {
            if let Some(v) = inline {
                i += 1;
                Some(v.to_string())
            } else if let Some(next) = args.get(i + 1) {
                i += 2;
                Some(next.clone())
            } else {
                i += 1;
                None
            }
        };
        match flag {
            "--port" => {
                has_bridge_flag = true;
                if let Some(v) = take() {
                    if let Ok(p) = v.trim().parse::<u16>() {
                        port = p;
                    }
                }
            }
            "--host" => {
                if let Some(v) = take() {
                    let clean = v.trim().to_ascii_lowercase();
                    if matches!(clean.as_str(), "127.0.0.1" | "localhost" | "::1") {
                        host = clean;
                    }
                }
            }
            "-a" | "--alias" => {
                if let Some(v) = take() {
                    if !v.trim().is_empty() {
                        alias = v.trim().to_string();
                    }
                }
            }
            "-m" | "--model" | "--mmproj" => {
                has_bridge_flag = true;
                let _ = take();
            }
            _ => {
                i += 1;
            }
        }
    }

    if has_bridge_flag && port > 0 {
        Some(BridgeCli { host, port, alias })
    } else {
        None
    }
}

fn unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn send_json(stream: &mut TcpStream, status: u16, reason: &str, body: &Value) {
    let bytes = serde_json::to_vec(body).unwrap_or_else(|_| b"{}".to_vec());
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        bytes.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&bytes);
    let _ = stream.flush();
}

fn send_sse_openai(stream: &mut TcpStream, model: &str, content: &str) {
    let created = unix_secs();
    let id = format!("chatcmpl-nue-{created}");
    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n";
    let _ = stream.write_all(head.as_bytes());
    let chunk = json!({
        "id": id,
        "object": "chat.completion.chunk",
        "created": created,
        "model": model,
        "choices": [{
            "index": 0,
            "delta": {"role": "assistant", "content": content},
            "finish_reason": null
        }]
    });
    let done = json!({
        "id": id,
        "object": "chat.completion.chunk",
        "created": created,
        "model": model,
        "choices": [{
            "index": 0,
            "delta": {},
            "finish_reason": "stop"
        }]
    });
    let _ = write!(stream, "data: {chunk}\n\ndata: {done}\n\ndata: [DONE]\n\n");
    let _ = stream.flush();
}

fn send_ndjson_ollama(stream: &mut TcpStream, model: &str, content: &str) {
    let head = "HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n";
    let _ = stream.write_all(head.as_bytes());
    let line = json!({
        "model": model,
        "created_at": crate::optimize::chrono_now(),
        "message": {"role": "assistant", "content": content},
        "response": content,
        "done": true,
        "done_reason": "stop",
    });
    let _ = write!(stream, "{line}\n");
    let _ = stream.flush();
}

fn extract_latest_user_text(messages: &Value) -> String {
    let Some(arr) = messages.as_array() else {
        return String::new();
    };
    for m in arr.iter().rev() {
        if m.get("role").and_then(|v| v.as_str()) == Some("user") {
            match m.get("content") {
                Some(Value::String(s)) => return s.trim().to_string(),
                Some(Value::Array(parts)) => {
                    let joined: String = parts
                        .iter()
                        .filter_map(|p| {
                            if p.get("type").and_then(|t| t.as_str()) == Some("text") {
                                p.get("text").and_then(|t| t.as_str())
                            } else {
                                None
                            }
                        })
                        .collect::<Vec<_>>()
                        .join(" ");
                    return joined.trim().to_string();
                }
                _ => {}
            }
        }
    }
    String::new()
}

fn looks_like_computer_use_task(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.len() < 7 || trimmed.len() > 600 {
        return false;
    }
    let low = trimmed.to_ascii_lowercase();
    // Never hijack link/website/identity questions (e.g. "where can I download Arch AI?", "who are you?")
    if crate::asks_for_arch_or_nue_link(&low) {
        return false;
    }
    let identity_cues = [
        "who are you", "who made you", "who built you", "who created you",
        "are you nue", "are you arch", "ur nue", "ur arch",
    ];
    if identity_cues.iter().any(|c| low.contains(c)) {
        return false;
    }
    // Never hijack pure informational questions or math/coding Q&A
    let pure_question_prefixes = [
        "what is ", "what's ", "who is ", "why is ", "why does ",
        "how does ", "explain ", "define ", "tell me about ", "solve ",
        "calculate ", "write a poem", "tell me a joke",
    ];
    if pure_question_prefixes.iter().any(|p| low.starts_with(p)) {
        return false;
    }
    // Strong explicit GUI / desktop computer-use verbs
    let strong_verbs = [
        "click ", "click on ", "right click", "right-click", "double click", "double-click",
        "triple click", "hover over", "drag ", "drop ", "scroll ",
        "start recording", "stop recording", "start streaming", "stop streaming",
        "switch scene", "add a source", "add source", "add a scene", "add scene",
        "mute mic", "unmute mic", "move file", "rename file", "delete file",
        "organize my files", "create a folder", "create folder",
        "go to ", "navigate to ", "fill out", "fill in ", "reply to ",
        "post to ", "post on ", "send a message", "dm ", "take care of this",
        "agent mode", "press ", "hit enter", "close tab", "new tab",
        "change setting", "change the setting", "turn on ", "turn off ",
        "enable ", "disable ", "toggle ", "type ", "enter ",
        "install ", "uninstall ", "winget ", "download ",
    ];
    if strong_verbs.iter().any(|v| low.contains(v)) {
        return true;
    }
    // Desktop / social / creative app names combined with an action verb
    let apps = [
        "obs", "discord", "spotify", "chrome", "edge", "firefox", "browser",
        "youtube", "instagram", "tiktok", "whatsapp", "twitter", "x.com",
        "facebook", "reddit", "linkedin", "gmail", "outlook", "slack", "teams",
        "zoom", "photoshop", "premiere", "blender", "vs code", "vscode",
        "notepad", "excel", "microsoft word", "ms word", "powerpoint", "explorer", "settings",
        "window", "screen", "tab", "desktop", "folder", "file", "vlc", "7-zip", "steam", "classroom",
    ];
    let actions = [
        "open ", "launch ", "start ", "stop ", "switch ", "focus ", "edit ",
        "set ", "change ", "configure ", "setup ", "set up ", "add ", "remove ",
        "delete ", "create ", "make ", "move ", "adjust ", "fix ", "close ",
        "minimize", "maximize", "search ", "play ", "pause ", "record",
        "stream", "post ", "send ", "reply ", "share ", "save ", "export ",
    ];
    let has_app = apps.iter().any(|a| low.contains(a));
    let has_act = actions.iter().any(|a| low.contains(a));
    has_app && has_act
}

fn find_python_for_agent() -> Option<String> {
    let root = crate::app_root();
    let candidates = [
        root.join("Nue").join("runtime").join("python").join("python.exe"),
        root.join("runtime").join("python").join("python.exe"),
    ];
    for c in candidates {
        if c.is_file() {
            return Some(c.to_string_lossy().to_string());
        }
    }
    // Check PATH `python.exe`
    let mut probe = Command::new("python.exe");
    probe.arg("--version");
    #[cfg(windows)]
    probe.creation_flags(CREATE_NO_WINDOW);
    if probe.output().map(|o| o.status.success()).unwrap_or(false) {
        return Some("python.exe".to_string());
    }
    None
}

fn try_run_desktop_agent(goal: &str, offline_only: bool) -> Option<String> {
    let root = crate::app_root();
    let agent_cli = root.join("src").join("nue_agent").join("cli_bridge.py");
    if !agent_cli.is_file() {
        return None;
    }
    let py = find_python_for_agent()?;
    let src_dir = root.join("src");

    let mut cmd = Command::new(&py);
    cmd.arg("-m")
        .arg("nue_agent.cli_bridge")
        .arg("--goal")
        .arg(goal)
        .env("PYTHONPATH", &src_dir)
        .current_dir(&root);
    if offline_only {
        cmd.arg("--offline");
    }
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    crate::log_debug(&format!(
        "brain_bridge: routing to nue_agent (offline={offline_only}): {}",
        goal.chars().take(80).collect::<String>()
    ));

    let Ok(output) = cmd.output() else {
        return None;
    };
    let stdout = String::from_utf8_lossy(&output.stdout);
    // Parse last JSON line from cli_bridge
    for line in stdout.lines().rev() {
        let trimmed = line.trim();
        if trimmed.starts_with('{') && trimmed.ends_with('}') {
            if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
                if let Some(summary) = v.get("summary").and_then(|s| s.as_str()) {
                    let clean = summary.trim();
                    if !clean.is_empty() {
                        return Some(crate::sanitize_for_nue_bar(clean));
                    }
                }
            }
        }
    }
    None
}

fn looks_like_classifier(messages: &Value) -> bool {
    let Some(arr) = messages.as_array() else {
        return false;
    };
    let mut sys_text = String::new();
    let mut user_text = String::new();
    for m in arr {
        let role = m.get("role").and_then(|v| v.as_str()).unwrap_or("");
        let txt = m.get("content").and_then(|v| v.as_str()).unwrap_or("");
        if role == "system" {
            sys_text.push_str(&txt.to_ascii_lowercase());
            sys_text.push('\n');
        } else if role == "user" {
            user_text = txt.to_string();
        }
    }
    let sys_trim = sys_text.trim();
    if user_text.trim().is_empty() {
        return sys_trim.contains("reply with json")
            || sys_trim.contains("respond with json")
            || sys_trim.contains("valid json");
    }
    if sys_trim.len() > 450 {
        return false;
    }
    [
        "answer with one word",
        "reply yes or no",
        "binary classifier",
        "is the user asking",
        "classify the intent",
    ]
    .iter()
    .any(|m| sys_trim.contains(m))
}

fn handle_bridge_client(mut stream: TcpStream, alias: String) {
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(15)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(300)));

    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let mut header_end = None;
    loop {
        match stream.read(&mut tmp) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&tmp[..n]);
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    header_end = Some(pos + 4);
                    break;
                }
                if buf.len() > 64 * 1024 {
                    return;
                }
            }
            Err(_) => break,
        }
    }
    let Some(hend) = header_end else { return };
    let head = String::from_utf8_lossy(&buf[..hend]);
    let mut lines = head.lines();
    let Some(req_line) = lines.next() else { return };
    let parts: Vec<&str> = req_line.split_whitespace().collect();
    if parts.len() < 2 {
        return;
    }
    let method = parts[0];
    let path = parts[1].split('?').next().unwrap_or(parts[1]).to_ascii_lowercase();

    let mut content_length = 0usize;
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-length") {
                content_length = v.trim().parse().unwrap_or(0);
            }
        }
    }
    if content_length > MAX_BODY {
        send_json(&mut stream, 413, "Payload Too Large", &json!({"error": "too large"}));
        return;
    }

    let mut body = Vec::with_capacity(content_length.min(64 * 1024));
    let initial = &buf[hend..];
    if content_length > 0 {
        let take = initial.len().min(content_length);
        body.extend_from_slice(&initial[..take]);
        let mut chunk = [0u8; 8192];
        while body.len() < content_length {
            let want = (content_length - body.len()).min(chunk.len());
            match stream.read(&mut chunk[..want]) {
                Ok(0) => break,
                Ok(n) => body.extend_from_slice(&chunk[..n]),
                Err(_) => break,
            }
        }
    }

    match (method, path.as_str()) {
        ("GET", "/health") | ("GET", "/v1/health") | ("GET", "/") => {
            send_json(&mut stream, 200, "OK", &json!({"status": "ok", "model": alias}));
        }
        ("GET", "/v1/models") => {
            send_json(
                &mut stream,
                200,
                "OK",
                &json!({
                    "object": "list",
                    "data": [{
                        "id": alias,
                        "object": "model",
                        "created": unix_secs(),
                        "owned_by": "nue"
                    }]
                }),
            );
        }
        ("GET", "/api/tags") => {
            send_json(
                &mut stream,
                200,
                "OK",
                &json!({
                    "models": [{
                        "name": alias,
                        "model": alias,
                        "size": 0,
                        "details": {"family": "nue"}
                    }]
                }),
            );
        }
        ("POST", "/v1/chat/completions") | ("POST", "/chat/completions") | ("POST", "/api/chat") => {
            let mut payload: Value = serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));
            let is_openai = path.ends_with("/chat/completions");
            let wants_stream = payload.get("stream").and_then(|v| v.as_bool()).unwrap_or(false);
            let model = payload
                .get("model")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(&alias)
                .to_string();

            // Passthrough for structured JSON / tools / vision image_url
            let msgs = payload.get("messages").cloned().unwrap_or_else(|| json!([]));
            let is_cls = looks_like_classifier(&msgs);
            if is_openai && is_cls {
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("force_local".into(), json!(true));
                }
            }

            // Desktop computer-use bridge: route visual/multi-step app manipulation requests
            // from the Nue pill directly into our universal clicking nue_agent.
            let user_text = extract_latest_user_text(&msgs);
            let req_offline = payload.get("offline_only").and_then(|v| v.as_bool()).unwrap_or(false)
                || crate::net::is_offline_only(false);
            let agent_reply = if !is_cls && looks_like_computer_use_task(&user_text) {
                try_run_desktop_agent(&user_text, req_offline)
            } else {
                None
            };

            let (reply_obj, content) = if let Some(agent_txt) = agent_reply {
                crate::narrate_full_reply_async(&agent_txt);
                let obj = json!({
                    "model": model,
                    "created_at": crate::optimize::chrono_now(),
                    "message": {"role": "assistant", "content": agent_txt},
                    "done": true,
                    "done_reason": "stop",
                });
                (obj, agent_txt)
            } else {
                // Call our own in-process `ollama_facade_chat` directly (zero extra HTTP hop!)
                let obj = crate::ollama_facade_chat(&payload);
                let txt = obj
                    .pointer("/message/content")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                (obj, txt)
            };

            if is_openai {
                if wants_stream {
                    send_sse_openai(&mut stream, &model, &content);
                } else {
                    let created = unix_secs();
                    send_json(
                        &mut stream,
                        200,
                        "OK",
                        &json!({
                            "id": format!("chatcmpl-nue-{created}"),
                            "object": "chat.completion",
                            "created": created,
                            "model": model,
                            "choices": [{
                                "index": 0,
                                "message": {"role": "assistant", "content": content},
                                "finish_reason": "stop"
                            }],
                            "usage": {"prompt_tokens": 0, "completion_tokens": 0, "total_tokens": 0}
                        }),
                    );
                }
            } else if wants_stream {
                send_ndjson_ollama(&mut stream, &model, &content);
            } else {
                send_json(&mut stream, 200, "OK", &reply_obj);
            }
        }
        _ => {
            send_json(&mut stream, 404, "Not Found", &json!({"error": "not found"}));
        }
    }
}

/// Spawn the `Nue.exe` bridge HTTP server on `127.0.0.1:<port>` inside this process.
pub fn spawn_bridge_listener(cli: BridgeCli) {
    let bind_addr = format!("{}:{}", cli.host, cli.port);
    let _ = std::fs::write(
        crate::app_root().join("backend").join("nue_brain.port"),
        format!("{}", cli.port),
    );
    thread::Builder::new()
        .name("nue-brain-bridge".into())
        .spawn(move || {
            let Ok(listener) = TcpListener::bind(&bind_addr) else {
                crate::log_debug(&format!("brain_bridge: failed to bind {bind_addr}"));
                return;
            };
            crate::log_debug(&format!(
                "brain_bridge: listening on http://{bind_addr} (alias={})",
                cli.alias
            ));
            for stream in listener.incoming().flatten() {
                let al = cli.alias.clone();
                thread::spawn(move || handle_bridge_client(stream, al));
            }
        })
        .ok();
}
