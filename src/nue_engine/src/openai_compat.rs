//! OpenAI compatible chat passthrough: vision routing, tool calls and streaming.

use serde_json::{json, Value};
use std::io::Read;
use std::net::TcpStream;
use std::time::Duration;

pub fn messages_have_image_url(messages: &Value) -> bool {
    let Some(arr) = messages.as_array() else {
        return false;
    };
    for m in arr {
        if let Some(parts) = m.get("content").and_then(|c| c.as_array()) {
            for p in parts {
                if p.get("type").and_then(|t| t.as_str()) == Some("image_url")
                    || p.get("image_url").is_some()
                {
                    return true;
                }
            }
        }
    }
    false
}

fn flatten_messages_text_only(messages: &Value) -> Vec<Value> {
    let Some(arr) = messages.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(arr.len());
    for m in arr {
        let role = m.get("role").and_then(|v| v.as_str()).unwrap_or("user");
        let content = match m.get("content") {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Array(parts)) => parts
                .iter()
                .filter_map(|p| {
                    if p.get("type").and_then(|t| t.as_str()) == Some("text") {
                        p.get("text").and_then(|t| t.as_str())
                    } else {
                        None
                    }
                })
                .collect::<Vec<_>>()
                .join("\n"),
            _ => String::new(),
        };
        if role == "tool" {
            let name = m.get("name").and_then(|v| v.as_str()).unwrap_or("tool");
            out.push(json!({"role": "user", "content": format!("Tool `{name}` returned: {content}")}));
        } else {
            out.push(json!({"role": role, "content": content}));
        }
    }
    out
}

fn openai_sse_single_shot(
    stream: &mut TcpStream,
    cors_origin: Option<&str>,
    model: &str,
    content: &str,
    tool_calls: Option<&Value>,
) {
    let mut delta = json!({"role": "assistant"});
    if !content.is_empty() {
        delta["content"] = json!(content);
    }
    if let Some(tc) = tool_calls {
        delta["tool_calls"] = tc.clone();
    }
    let finish_reason = if tool_calls.is_some() { "tool_calls" } else { "stop" };
    let first = json!({
        "id": "chatcmpl-nue",
        "object": "chat.completion.chunk",
        "model": model,
        "choices": [{"index": 0, "delta": delta, "finish_reason": Value::Null}]
    });
    let end = json!({
        "id": "chatcmpl-nue",
        "object": "chat.completion.chunk",
        "model": model,
        "choices": [{"index": 0, "delta": {}, "finish_reason": finish_reason}]
    });
    let body = format!("data: {first}\n\ndata: {end}\n\ndata: [DONE]\n\n");
    crate::write_simple_response(
        stream,
        200,
        "OK",
        "text/event-stream",
        body.as_bytes(),
        cors_origin,
    );
}

fn openai_json_body(model: &str, content: &str, tool_calls: Option<Value>) -> Vec<u8> {
    let mut msg = json!({"role": "assistant", "content": content});
    let finish = if let Some(tc) = tool_calls {
        msg["tool_calls"] = tc;
        "tool_calls"
    } else {
        "stop"
    };
    let doc = json!({
        "id": "chatcmpl-nue",
        "object": "chat.completion",
        "model": model,
        "choices": [{
            "index": 0,
            "message": msg,
            "finish_reason": finish
        }],
        "usage": {"prompt_tokens": 0, "completion_tokens": 0, "total_tokens": 0}
    });
    serde_json::to_vec(&doc).unwrap_or_default()
}

fn try_extract_openai_tool_calls(raw: &str, tools: &[Value]) -> Option<Value> {
    let valid_names: Vec<String> = tools
        .iter()
        .filter_map(|t| {
            t.pointer("/function/name")
                .or_else(|| t.get("name"))
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
        })
        .collect();
    if valid_names.is_empty() {
        return None;
    }
    match crate::cowork::parse_agent_turn(raw) {
        crate::cowork::AgentTurn::ToolCall { tool, args, .. }
            if valid_names.iter().any(|n| n.eq_ignore_ascii_case(&tool)) =>
        {
            let args_str = serde_json::to_string(&args).unwrap_or_else(|_| "{}".into());
            Some(json!([{
                "id": "call_1",
                "type": "function",
                "function": {
                    "name": tool,
                    "arguments": args_str
                }
            }]))
        }
        _ => None,
    }
}

fn forward_vision_sidecar(payload: &Value, stream: &mut TcpStream, cors_origin: Option<&str>, want_stream: bool) -> bool {
    let Some(port) = crate::local_llm::ensure_vision_server(&crate::app_root(), 30_000) else {
        return false;
    };
    let url = format!("http://127.0.0.1:{port}/v1/chat/completions");
    let mut fwd = payload.clone();
    if let Some(obj) = fwd.as_object_mut() {
        obj.insert("model".into(), json!("nue-local1"));
    }
    let Ok(mut resp) = crate::net::client()
        .post(&url)
        .timeout(Duration::from_secs(180))
        .json(&fwd)
        .send()
    else {
        return false;
    };
    if !resp.status().is_success() {
        return false;
    }
    if want_stream {
        let _ = crate::sse_head(stream, cors_origin);
        let mut buf = [0u8; 4096];
        loop {
            match resp.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if crate::write_chunked(stream, &buf[..n]).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        let _ = crate::finish_chunked(stream);
        return true;
    }
    if let Ok(bytes) = resp.bytes() {
        crate::write_simple_response(stream, 200, "OK", "application/json", &bytes, cors_origin);
        return true;
    }
    false
}

/// Handle `POST /api/openai/v1/chat/completions` directly on the socket (SSE or JSON).
pub fn handle_openai_passthrough(
    payload: &Value,
    stream: &mut TcpStream,
    cors_origin: Option<&str>,
) {
    let want_stream = payload.get("stream").and_then(|v| v.as_bool()).unwrap_or(false);
    let requested_model = payload
        .get("model")
        .and_then(|v| v.as_str())
        .unwrap_or("nue-local1")
        .to_string();
    let messages = payload.get("messages").cloned().unwrap_or_else(|| json!([]));
    let force_local = payload.get("force_local").and_then(|v| v.as_bool()).unwrap_or(false);
    let deep_think = payload.get("deep_think").and_then(|v| v.as_bool()).unwrap_or(false);
    let req_offline_only = payload.get("offline_only").and_then(|v| v.as_bool()).unwrap_or(false);
    let offline_only = crate::net::is_offline_only(req_offline_only);

    // If caller explicitly targeted an online-only model while the Offline Zero-Egress Gate
    // is active, return a clear typed offline-mode error instead of silently calling online.
    if offline_only && crate::is_online_model(&requested_model) {
        let err_msg = crate::net::check_egress(crate::online_url(), req_offline_only)
            .err()
            .map(|e| e.to_string())
            .unwrap_or_else(|| "Offline mode is active (zero-egress gate): online model requests are blocked.".to_string());
        if want_stream {
            openai_sse_single_shot(stream, cors_origin, &requested_model, &err_msg, None);
        } else {
            let err_doc = json!({
                "error": {
                    "type": "offline_mode_blocked",
                    "code": "egress_blocked",
                    "message": err_msg
                }
            });
            let body = serde_json::to_vec(&err_doc).unwrap_or_default();
            crate::write_simple_response(stream, 503, "Service Unavailable", "application/json", &body, cors_origin);
        }
        return;
    }

    // 1. Online path -> Kilo Code Gateway with multi-model fallback and Credential Manager auth.
    if !force_local
        && !offline_only
        && crate::net::check_egress(crate::online_url(), req_offline_only).is_ok()
        && crate::online_reachable()
        && crate::net::enforce_api_budget().is_ok()
    {
        let requested_max = payload
            .get("max_tokens")
            .and_then(|v| v.as_u64())
            .map(|v| v as u32)
            .unwrap_or(if deep_think {
                crate::ONLINE_DEEP_THINK_MAX_TOKENS
            } else {
                crate::ONLINE_MAX_TOKENS
            });
        let has_img = messages_have_image_url(&messages);
        let candidates: &[&str] = if has_img {
            crate::ONLINE_VISION_MODELS
        } else {
            &[
                crate::ONLINE_MODEL,
                "particle-ai/particle-1:free",
                "reflection/beam-contributor",
                "kilo-auto/free",
            ]
        };
        let timeout_secs = if deep_think { 180 } else { 90 };
        let has_key = !crate::net::online_key().is_empty();
        for &cand in candidates {
            let mut fwd = crate::build_online_payload_for_model(cand, &messages, requested_max, deep_think, want_stream);
            if let Some(obj) = fwd.as_object_mut() {
                if let Some(temp) = payload.get("temperature").and_then(|v| v.as_f64()) {
                    obj.insert("temperature".into(), json!(temp));
                }
                for k in ["tools", "tool_choice", "response_format", "top_p", "stop"] {
                    if let Some(v) = payload.get(k) {
                        if !v.is_null() {
                            obj.insert(k.to_string(), v.clone());
                        }
                    }
                }
            }
            for use_auth in if has_key { [true, false].as_slice() } else { [false].as_slice() } {
                let req = crate::net::apply_kilo_auth(
                    crate::net::client()
                        .post(crate::online_url())
                        .timeout(Duration::from_secs(timeout_secs))
                        .header("Content-Type", "application/json")
                        .header("Accept", if want_stream { "text/event-stream" } else { "application/json" }),
                    *use_auth,
                );
                let Ok(mut resp) = req.json(&fwd).send() else { break };
                let status = resp.status();
                if *use_auth && (status.as_u16() == 401 || status.as_u16() == 403) {
                    continue;
                }
                if !status.is_success() {
                    break;
                }
                let ctype = resp
                    .headers()
                    .get("content-type")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if want_stream && ctype.contains("text/event-stream") {
                    let _ = crate::sse_head(stream, cors_origin);
                    let mut buf = [0u8; 4096];
                    let mut wrote = false;
                    loop {
                        match resp.read(&mut buf) {
                            Ok(0) => break,
                            Ok(n) => {
                                wrote = true;
                                if crate::write_chunked(stream, &buf[..n]).is_err() {
                                    break;
                                }
                            }
                            Err(_) => break,
                        }
                    }
                    let _ = crate::finish_chunked(stream);
                    if wrote {
                        crate::net::charge_api_request();
                        return;
                    }
                } else if let Ok(bytes) = resp.bytes() {
                    if !bytes.is_empty() {
                        crate::net::charge_api_request();
                        if want_stream {
                            if let Ok(v) = serde_json::from_slice::<Value>(&bytes) {
                                let content = crate::online_answer_text(&v);
                                let tc = v.pointer("/choices/0/message/tool_calls");
                                openai_sse_single_shot(stream, cors_origin, &requested_model, &content, tc);
                            } else {
                                openai_sse_single_shot(stream, cors_origin, &requested_model, "", None);
                            }
                        } else {
                            crate::write_simple_response(
                                stream,
                                200,
                                "OK",
                                "application/json",
                                &bytes,
                                cors_origin,
                            );
                        }
                        return;
                    }
                }
                break;
            }
        }
        crate::set_online_reachable(false);
    }

    // 2. Offline multimodal image_url -> lazy local vision sidecar (Nue-Vision-0.8B + mmproj).
    if messages_have_image_url(&messages) {
        if forward_vision_sidecar(payload, stream, cors_origin, want_stream) {
            return;
        }
    }

    // 3. Offline tools / response_format -> local GGUF (`canto`/`luna`/`mushy`) adapted back to OpenAI format.
    let tools_arr = payload
        .get("tools")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let wants_json = payload
        .get("response_format")
        .and_then(|rf| rf.get("type"))
        .and_then(|t| t.as_str())
        .map(|t| t == "json_object" || t == "json_schema")
        .unwrap_or(false);
    let mut flat = flatten_messages_text_only(&messages);

    if deep_think {
        flat.insert(0, json!({"role": "system", "content": crate::DEEP_THINK_DIRECTIVE}));
    }

    if !tools_arr.is_empty() {
        let brief_tools: Vec<String> = tools_arr
            .iter()
            .filter_map(|t| {
                let f = t.get("function").unwrap_or(t);
                let name = f.get("name").and_then(|v| v.as_str())?;
                let desc = f.get("description").and_then(|v| v.as_str()).unwrap_or("");
                let params = f.get("parameters").map(|p| p.to_string()).unwrap_or_else(|| "{}".into());
                let p_short: String = params.chars().take(240).collect();
                Some(format!("- {name}: {desc} params={p_short}"))
            })
            .collect();
        let sys_note = format!(
            "You may call one tool if needed by responding ONLY with JSON: {{\"tool\":\"<name>\",\"args\":{{...}}}}. Otherwise reply normally.\nTools:\n{}",
            brief_tools.join("\n")
        );
        flat.insert(0, json!({"role": "system", "content": sys_note}));
    }

    let persona_name = match requested_model.to_ascii_lowercase().as_str() {
        m if m.contains("fable") || m.contains("lithos") => "fable",
        m if m.contains("mushy") || m.contains("chen") || m.contains("fennec") => "mushy",
        m if m.contains("canto") || m.contains("math") || m.contains("code") || m.contains("wun") => "canto",
        _ => "luna",
    };
    let temp = payload.get("temperature").and_then(|v| v.as_f64()).unwrap_or(0.2);
    let reply = crate::ollama_chat_json_mode_opts(
        persona_name,
        &Value::Array(flat.clone()),
        temp,
        wants_json,
        180,
        deep_think,
    )
    .or_else(|| crate::sidecar_chat(&Value::Array(flat), persona_name, temp, ""))
    .unwrap_or_else(|| {
        if wants_json {
            "{}".to_string()
        } else {
            "I could not reach a local or online model right now.".to_string()
        }
    });

    let mut clean = crate::strip_thinking(&reply);
    if !wants_json {
        clean = crate::strip_markdown_prose(&clean);
    }
    if deep_think && !wants_json && crate::detected_hardware_tier() == 0 {
        clean = format!("{}{clean}", crate::TIER0_DEEP_THINK_DISCLOSURE);
    }
    let extracted_tc = if !tools_arr.is_empty() {
        try_extract_openai_tool_calls(&clean, &tools_arr)
    } else {
        None
    };
    let final_text = if extracted_tc.is_some() { "" } else { clean.as_str() };

    if want_stream {
        openai_sse_single_shot(stream, cors_origin, &requested_model, final_text, extracted_tc.as_ref());
    } else {
        let body = openai_json_body(&requested_model, final_text, extracted_tc);
        crate::write_simple_response(stream, 200, "OK", "application/json", &body, cors_origin);
    }
}

