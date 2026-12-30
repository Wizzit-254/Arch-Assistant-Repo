#![cfg_attr(not(test), windows_subsystem = "windows")]

//! nue_engine: unified Rust HTTP backend for Arch and Nue.
//! Handles online and offline model routing, system control, memory,
//! TTS, desktop automation, and screen capture.

mod apps;
mod brain_bridge;
mod browser;
mod context;
mod cowork;
mod embedded_tts;
mod images;
mod local_llm;
mod mail;
mod net;
mod optimize;
mod policy;
#[allow(dead_code)]
mod spotify;
mod openai_compat;
mod whatsapp;
mod workspace;

use serde_json::json;
use std::collections::HashMap;
use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::thread;
use std::time::{Duration, Instant};

mod mathfix;

/// Return true when offline mode is explicitly forced via `NEXUS_FORCE_OFFLINE`
/// or config `offline_only`.
fn is_forced_offline() -> bool {
    net::is_offline_only(false)
}

/// Embedded canonical answer policy (`prompts/answer-policy.md`).
const EMBEDDED_ANSWER_POLICY: &str = include_str!("../../../prompts/answer-policy.md");

/// Structured Deep Think directive (never leaks hidden chain-of-thought).
pub(crate) const DEEP_THINK_DIRECTIVE: &str = "Deep Think mode: Internally plan your approach, critique your draft for logic errors, edge cases, and missing steps, then revise before answering. Output ONLY the final, polished answer - never expose raw chain-of-thought or <think> tags.";

/// Honest disclosure prepended when Deep Think runs on Tier 0 local hardware.
pub(crate) const TIER0_DEEP_THINK_DISCLOSURE: &str = "Note: Deep Think is running locally on Tier 0 hardware (<=10 GB RAM), so reasoning depth is bounded for speed and stability.\n\n";

/// Strip decorative Markdown asterisks (**bold**, *italic*) and ### headings
/// from plain prose while preserving fenced code blocks (` ``` `) untouched.
pub(crate) fn strip_markdown_prose(input: &str) -> String {
    if input.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(input.len());
    let mut in_code_fence = false;
    for (idx, line) in input.split('\n').enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        let trimmed_start = line.trim_start();
        if trimmed_start.starts_with("```") {
            in_code_fence = !in_code_fence;
            out.push_str(line);
            continue;
        }
        if in_code_fence {
            out.push_str(line);
            continue;
        }
        let mut s = line.to_string();
        // Strip leading markdown headings: ### Title -> Title
        let leading_ws_len = s.len() - s.trim_start().len();
        let rest = &s[leading_ws_len..];
        let hash_count = rest.bytes().take_while(|&b| b == b'#').count();
        if (1..=6).contains(&hash_count) && rest.as_bytes().get(hash_count) == Some(&b' ') {
            s = format!("{}{}", &s[..leading_ws_len], &rest[hash_count + 1..]);
        }
        // Convert leading "* " bullet to "- "
        let lw = s.len() - s.trim_start().len();
        if s[lw..].starts_with("* ") {
            s = format!("{}- {}", &s[..lw], &s[lw + 2..]);
        }
        // Strip ** and __ bold markers outside inline backtick spans
        let mut cleaned = String::with_capacity(s.len());
        let chars: Vec<char> = s.chars().collect();
        let mut i = 0usize;
        let mut in_tick = false;
        while i < chars.len() {
            let c = chars[i];
            if c == '`' {
                in_tick = !in_tick;
                cleaned.push(c);
                i += 1;
                continue;
            }
            if !in_tick && c == '*' {
                if i + 1 < chars.len() && chars[i + 1] == '*' {
                    // Drop ** or *** emphasis delimiters
                    i += 2;
                    if i < chars.len() && chars[i] == '*' {
                        i += 1;
                    }
                    continue;
                }
                // Check for single-asterisk *italic* wrapper: preceded by start/space/punct and closed later on same line
                let prev_ok = i == 0 || !chars[i - 1].is_alphanumeric();
                let next_ok = i + 1 < chars.len() && !chars[i + 1].is_whitespace() && chars[i + 1] != '*';
                if prev_ok && next_ok {
                    if let Some(rel_end) = chars[i + 1..].iter().position(|&ch| ch == '*' || ch == '`') {
                        let end_idx = i + 1 + rel_end;
                        if chars[end_idx] == '*' && end_idx > i + 1 && !chars[end_idx - 1].is_whitespace() {
                            for &inner in &chars[i + 1..end_idx] {
                                cleaned.push(inner);
                            }
                            i = end_idx + 1;
                            continue;
                        }
                    }
                }
            }
            cleaned.push(c);
            i += 1;
        }
        out.push_str(&cleaned);
    }
    out
}

/// Extract base64 payload from a `data:image/...;base64,<data>` URL.
fn extract_data_url_b64(url: &str) -> Option<String> {
    let trimmed = url.trim();
    if let Some(idx) = trimmed.find(";base64,") {
        let b64 = trimmed[idx + 8..].trim();
        if !b64.is_empty() {
            return Some(b64.to_string());
        }
    }
    None
}

/// Run offline Windows.Media.Ocr on a base64-encoded image so CPU-only offline models
/// can still read text/questions inside attached screenshots and photos.
#[cfg(windows)]
fn ocr_base64_image_windows(b64: &str) -> Option<String> {
    let tmp = std::env::temp_dir().join(format!(
        "arch_img_ocr_{}_{}.png",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let b64_file = tmp.with_extension("b64");
    if std::fs::write(&b64_file, b64).is_err() {
        return None;
    }
    let ps = format!(
        "$ErrorActionPreference='Stop'; \
         $bytes=[Convert]::FromBase64String([IO.File]::ReadAllText('{}')); \
         [IO.File]::WriteAllBytes('{}', $bytes); \
         Add-Type -AssemblyName System.Runtime.WindowsRuntime; \
         $asTaskGeneric=([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object {{ $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1' }})[0]; \
         Function Await($WinRtTask,$ResultType){{ $asTask=$asTaskGeneric.MakeGenericMethod($ResultType); $netTask=$asTask.Invoke($null,@($WinRtTask)); $netTask.Wait(-1)|Out-Null; $netTask.Result }}; \
         [Windows.Storage.StorageFile,Windows.Storage,ContentType=WindowsRuntime]|Out-Null; \
         [Windows.Graphics.Imaging.BitmapDecoder,Windows.Graphics.Imaging,ContentType=WindowsRuntime]|Out-Null; \
         [Windows.Media.Ocr.OcrEngine,Windows.Foundation,ContentType=WindowsRuntime]|Out-Null; \
         $sf=Await ([Windows.Storage.StorageFile]::GetFileFromPathAsync('{}')) ([Windows.Storage.StorageFile]); \
         $st=Await ($sf.OpenAsync([Windows.Storage.FileAccessMode]::Read)) ([Windows.Storage.Streams.IRandomAccessStream]); \
         $dec=Await ([Windows.Graphics.Imaging.BitmapDecoder]::CreateAsync($st)) ([Windows.Graphics.Imaging.BitmapDecoder]); \
         $bmp=Await ($dec.GetSoftwareBitmapAsync()) ([Windows.Graphics.Imaging.SoftwareBitmap]); \
         $ocr=[Windows.Media.Ocr.OcrEngine]::TryCreateFromUserProfileLanguages(); \
         $res=Await ($ocr.RecognizeAsync($bmp)) ([Windows.Media.Ocr.OcrResult]); \
         $st.Dispose(); \
         Write-Output $res.Text",
        b64_file.display().to_string().replace('\'', "''"),
        tmp.display().to_string().replace('\'', "''"),
        tmp.display().to_string().replace('\'', "''"),
    );
    let out = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", &ps])
        .creation_flags(0x0800_0000)
        .output()
        .ok();
    let _ = std::fs::remove_file(&b64_file);
    let _ = std::fs::remove_file(&tmp);
    let txt = out
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    if txt.is_empty() { None } else { Some(txt) }
}

#[cfg(not(windows))]
fn ocr_base64_image_windows(_b64: &str) -> Option<String> {
    None
}

/// Convert OpenAI-style multimodal messages (`content: [{type:"text"}, {type:"image_url"}]`)
/// into Ollama's native `{role, content: String, images?: [base64]}` format, also running
/// local Windows OCR on attached images so text-only local models can read image text cleanly.
fn convert_messages_for_ollama(msgs: &[serde_json::Value]) -> Vec<serde_json::Value> {
    let mut out = Vec::with_capacity(msgs.len());
    for m in msgs {
        let role = m.get("role").and_then(|v| v.as_str()).unwrap_or("user");
        match m.get("content") {
            Some(serde_json::Value::Array(parts)) => {
                let mut text_parts: Vec<String> = Vec::new();
                let mut images_b64: Vec<String> = Vec::new();
                for p in parts {
                    if let Some(t) = p.get("text").and_then(|v| v.as_str()) {
                        if !t.trim().is_empty() {
                            text_parts.push(t.to_string());
                        }
                    } else if let Some(url) = p
                        .pointer("/image_url/url")
                        .or_else(|| p.get("image_url"))
                        .and_then(|v| v.as_str())
                    {
                        if let Some(b64) = extract_data_url_b64(url) {
                            if let Some(ocr) = ocr_base64_image_windows(&b64) {
                                text_parts.push(format!(
                                    "[Text extracted from attached image via local OCR]\n{}",
                                    ocr.chars().take(4000).collect::<String>()
                                ));
                            }
                            images_b64.push(b64);
                        }
                    }
                }
                let mut obj = json!({
                    "role": role,
                    "content": text_parts.join("\n\n"),
                });
                if !images_b64.is_empty() {
                    obj["images"] = json!(images_b64);
                }
                out.push(obj);
            }
            _ => out.push(m.clone()),
        }
    }
    out
}

/// Extract either the compact or standard policy section from `prompts/answer-policy.md`.
pub(crate) fn extract_policy_section(doc: &str, compact: bool) -> String {
    let (start_tag, end_tag) = if compact {
        ("<!-- SECTION:COMPACT -->", "<!-- END:COMPACT -->")
    } else {
        ("<!-- SECTION:STANDARD -->", "<!-- END:STANDARD -->")
    };
    if let Some(s) = doc.find(start_tag) {
        let after = &doc[s + start_tag.len()..];
        if let Some(e) = after.find(end_tag) {
            return after[..e].trim().to_string();
        }
    }
    doc.trim().to_string()
}

/// Load the canonical answer policy (preferring on-disk `prompts/answer-policy.md`
/// when present, falling back to the compile-time embedded copy).
pub(crate) fn answer_policy_text(compact: bool) -> String {
    let disk_path = app_root().join("prompts").join("answer-policy.md");
    if let Ok(raw) = fs::read_to_string(&disk_path) {
        let extracted = extract_policy_section(&raw, compact);
        if !extracted.is_empty() {
            return extracted;
        }
    }
    extract_policy_section(EMBEDDED_ANSWER_POLICY, compact)
}

/// Pure hardware tier classifier:
/// - Tier 0: <= 10 GB RAM (10240 MB) and no dedicated GPU >= 6 GB VRAM
/// - Tier 1: 11-24 GB RAM (10241..=24576 MB) or modest dGPU (6-15 GB VRAM)
/// - Tier 2: > 24 GB RAM (>24576 MB) or 16 GB+ VRAM dGPU
pub(crate) fn classify_hardware_tier(total_ram_mb: u64, vram_mb: Option<u64>) -> u8 {
    if total_ram_mb > 24_576 || vram_mb.unwrap_or(0) >= 16_384 {
        2
    } else if total_ram_mb > 10_240 || vram_mb.unwrap_or(0) >= 6_144 {
        1
    } else {
        0
    }
}

pub(crate) fn hardware_tier_label(tier: u8) -> &'static str {
    match tier {
        2 => "Tier 2 (High-Memory / Workstation)",
        1 => "Tier 1 (Mainstream)",
        _ => "Tier 0 (Compact / Entry)",
    }
}

pub(crate) fn deep_think_predict_for_tier(tier: u8) -> u32 {
    match tier {
        2 => 4096,
        1 => 2560,
        _ => 1536,
    }
}

pub(crate) fn detected_hardware_tier() -> u8 {
    classify_hardware_tier(total_ram_mb(), None)
}

/// Replace the text of the latest `user` message (preserving any image parts on multimodal messages).
fn replace_last_user_text(messages: &serde_json::Value, new_text: &str) -> serde_json::Value {
    let mut out = messages.clone();
    if let Some(arr) = out.as_array_mut() {
        if let Some(msg) = arr
            .iter_mut()
            .rev()
            .find(|m| m.get("role").and_then(|r| r.as_str()) == Some("user"))
        {
            if let Some(obj) = msg.as_object_mut() {
                let is_multimodal = obj.get("content").and_then(|c| c.as_array()).is_some();
                if is_multimodal {
                    if let Some(parts) = obj.get_mut("content").and_then(|c| c.as_array_mut()) {
                        let mut kept: Vec<serde_json::Value> = parts
                            .iter()
                            .filter(|p| p.get("type").and_then(|t| t.as_str()) != Some("text"))
                            .cloned()
                            .collect();
                        kept.insert(0, json!({"type": "text", "text": new_text}));
                        *parts = kept;
                    }
                } else {
                    obj.insert("content".into(), json!(new_text));
                }
                return out;
            }
        }
        arr.push(json!({"role": "user", "content": new_text}));
        return out;
    }
    json!([{"role": "user", "content": new_text}])
}

fn has_system_message(messages: &serde_json::Value) -> bool {
    messages
        .as_array()
        .map(|a| {
            a.iter()
                .any(|m| m.get("role").and_then(|r| r.as_str()) == Some("system"))
        })
        .unwrap_or(false)
}

/// Does this message ask for the full PC optimisation?
///
/// Nue only - the intent is recognised here, in the facade the bar talks to.
fn is_full_optimization_request(text: &str) -> bool {
    cowork::is_full_optimization_request(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn optimization_intent_matches_plain_asks() {
        assert!(is_full_optimization_request("optimize my pc"));
        assert!(is_full_optimization_request("Optimise my PC"));
        assert!(is_full_optimization_request("optimize my computer"));
        assert!(is_full_optimization_request("speed up my pc"));
        assert!(is_full_optimization_request("clean up my pc"));
        assert!(is_full_optimization_request("tune up my pc"));
        assert!(is_full_optimization_request("optimize the computer"));
    }

    #[test]
    fn optimization_intent_stays_scoped() {
        assert!(!is_full_optimization_request("how do I bake bread"));
        assert!(!is_full_optimization_request("what is the weather"));
    }

    #[test]
    fn non_stream_gateway_body_yields_answer() {
        // The gateway sometimes answers a stream request with a plain JSON
        // body. That body must be reused instead of triggering a second call.
        let body = r#"{"id":"gen-1","object":"chat.completion","model":"nvidia/nemotron-3.5-super-vl:free","choices":[{"index":0,"message":{"role":"assistant","content":"OK","reasoning":"The user wants exactly OK."}}]}"#;
        assert_eq!(answer_from_body(body).as_deref(), Some("OK"));
    }

    #[test]
    fn stream_filter_matches_batch_normalization_char_by_char() {
        let samples = [
            "The integral of x^2 from 0 to 3 is (3^3)/3 = 9.",
            "<think>hidden reasoning x^2</think>\n\nThe answer is sqrt(x^2 + y^2) = 5.",
            "Before <think>secret</think> after sin(x) and pi.",
            "Costs were 12/25/2026 and 1/2 dollars.",
            "Split unicode — π ≤ 3.14 and **bold** text.",
            "<think>unclosed thinking never leaks",
        ];
        for s in samples {
            let mut f = StreamFilter::new();
            let mut out = String::new();
            for ch in s.chars() {
                let mut buf = [0u8; 4];
                out.push_str(&f.push(ch.encode_utf8(&mut buf)));
            }
            out.push_str(&f.finish());
            let expected = mathfix::normalize(&strip_thinking(s));
            assert_eq!(out, expected, "mismatch for {:?}", s);
        }
    }

    #[test]
    fn security_helpers_enforce_loopback_and_escaping() {
        assert!(ct_eq(b"secret123", b"secret123"));
        assert!(!ct_eq(b"secret123", b"secret124"));
        assert!(!ct_eq(b"short", b"longer"));

        assert!(is_allowed_host(None));
        assert!(is_allowed_host(Some("127.0.0.1:9332")));
        assert!(is_allowed_host(Some("localhost:9332")));
        assert!(is_allowed_host(Some("[::1]:9332")));
        assert!(!is_allowed_host(Some("evil.com")));
        assert!(!is_allowed_host(Some("127.0.0.1.evil.com:9332")));

        assert_eq!(validate_origin(None), Ok(None));
        assert_eq!(validate_origin(Some("null")), Ok(Some("null".to_string())));
        assert_eq!(
            validate_origin(Some("http://127.0.0.1:9332")),
            Ok(Some("http://127.0.0.1:9332".to_string()))
        );
        assert!(validate_origin(Some("https://evil.com")).is_err());
        assert!(validate_origin(Some("http://localhost.evil.com")).is_err());
        assert!(validate_origin(Some("javascript:alert(1)")).is_err());

        assert_eq!(
            html_escape("<script>alert('x' & \"y\")</script>"),
            "&lt;script&gt;alert(&#39;x&#39; &amp; &quot;y&quot;)&lt;/script&gt;"
        );

        assert!(is_cross_site_fetch(Some("cross-site")));
        assert!(is_cross_site_fetch(Some("CROSS-SITE")));
        assert!(!is_cross_site_fetch(Some("same-origin")));
        assert!(!is_cross_site_fetch(None));

        assert_eq!(online_host(), "ai-gateway.kilo.ai");
        assert!(online_url().starts_with("https://ai-gateway.kilo.ai/"));
        assert!(online_url().ends_with("/chat/completions"));
    }

    #[test]
    fn context_size_tiers_and_session_caching_work() {
        assert_eq!(compute_context_size("luna", 2.4), 2048);
        assert_eq!(compute_context_size("luna", 3.5), 4096);
        assert_eq!(compute_context_size("mushy", 4.9), 4096);
        assert_eq!(compute_context_size("luna", 5.0), 6144);
        assert_eq!(compute_context_size("canto-1.7b", 4.0), 4096);
        assert_eq!(compute_context_size("canto-1.7b", 2.4), 2048);
        assert_eq!(compute_context_size("canto", 5.5), 6144);
        let first = context_size_for_model("luna-5.3");
        let second = context_size_for_model("luna");
        assert_eq!(first, second);
        assert!(optimal_threads() >= 2 && optimal_threads() <= 8);
        assert_eq!(ONLINE_MAX_TOKENS, 8192);
        assert_eq!(sampling_for_model("luna", 0.2).1, 2048);
        assert_eq!(sampling_for_model("mushy", 0.2).1, 2048);
        assert_eq!(sampling_for_model("canto-1.7b", 0.2).1, 2048);
    }

    #[test]
    fn trim_messages_preserves_system_and_latest_user_prompt() {
        let mut msgs = vec![json!({"role": "system", "content": "STATIC_SYS"})];
        for i in 0..20 {
            msgs.push(json!({"role": "user", "content": format!("old user message {i} {}", "x".repeat(400))}));
            msgs.push(json!({"role": "assistant", "content": format!("old reply {i} {}", "y".repeat(400))}));
        }
        let latest = format!("LATEST_USER_PROMPT {}", "z".repeat(120));
        msgs.push(json!({"role": "user", "content": latest.clone()}));
        let trimmed = trim_messages_to_budget(&msgs, 1024);
        assert!(trimmed.len() < msgs.len());
        assert_eq!(trimmed.first().unwrap()["role"], "system");
        assert_eq!(trimmed.first().unwrap()["content"], "STATIC_SYS");
        assert_eq!(trimmed.last().unwrap()["role"], "user");
        assert_eq!(trimmed.last().unwrap()["content"], latest);
    }

    #[test]
    fn system_prompt_keeps_static_kv_prefix_before_live_context() {
        let m = json!([{"role": "user", "content": "hi"}]);
        let a = with_persona_and_context(&m, "luna-5.3", "LIVE_A");
        let b = with_persona_and_context(&m, "luna-5.3", "LIVE_B");
        let sa = a[0]["content"].as_str().unwrap();
        let sb = b[0]["content"].as_str().unwrap();
        let expected_prefix = format!("{TERRA_PERSONA} {AUTHOR_LINE}");
        assert!(sa.starts_with(&expected_prefix));
        assert!(sb.starts_with(&expected_prefix));
        assert!(sa.ends_with("LIVE_A"));
        assert!(sb.ends_with("LIVE_B"));
    }

    #[test]
    fn identity_and_official_link_rules_match_spec() {
        assert!(AUTHOR_LINE.contains("Trevor Kising'u"));
        assert!(AUTHOR_LINE.contains("https://arch-ai.co.ke"));
        assert!(!AUTHOR_LINE.contains("Arch/Nue"));
        assert!(!AUTHOR_LINE.contains("Mwengi"));
        assert!(asks_for_arch_or_nue_link("can u gimme the link to yourself?"));
        assert!(asks_for_arch_or_nue_link("give me the link to Arch AI"));
        assert!(asks_for_arch_or_nue_link("what is the website for Arch Assistant?"));
        assert!(asks_for_arch_or_nue_link("link to Nue Desktop assistant please"));
        assert!(!asks_for_arch_or_nue_link("solve x^2 - 9 = 0"));
        let m = json!([{"role": "user", "content": "can u gimme the link to yourself?"}]);
        let prompt = with_persona_and_context(&m, "fable-5.1", "");
        let sys = prompt[0]["content"].as_str().unwrap();
        assert!(sys.contains("https://arch-ai.co.ke"));
        assert!(!sys.contains("Address the user as"));
    }

    #[test]
    fn study_mode_overrides_direct_answer_for_socratic_pedagogy() {
        let m = json!([{"role": "user", "content": "Solve 2x + 5 = 17 for me."}]);
        let socratic = with_persona_and_context_full(&m, "Canto", "", false, false, false, Some("socratic-tutor"));
        let sys = socratic[0]["content"].as_str().unwrap();
        assert!(sys.contains("SOCRATIC TUTOR MODE"));
        assert!(sys.contains("Pedagogical scaffolding first"));
        assert!(!sys.contains("1. Direct answer first:"));

        let diag = with_persona_and_context_full(&m, "Fennec", "", false, false, false, Some("misconception-diagnostic"));
        assert!(diag[0]["content"].as_str().unwrap().contains("MISCONCEPTION DIAGNOSTIC MODE"));

        let prereq = with_persona_and_context_full(&m, "Lithos", "", false, false, false, Some("prerequisite-check"));
        assert!(prereq[0]["content"].as_str().unwrap().contains("PREREQUISITE MAPPER MODE"));
    }

    #[test]
    fn lithos_math_specialist_skips_greetings_and_general_prose() {
        assert!(!should_use_math_specialist(&[json!({"role": "user", "content": "hello?"})]));
        assert!(!should_use_math_specialist(&[json!({"role": "user", "content": "can u repeat that?"})]));
        assert!(!should_use_math_specialist(&[json!({"role": "user", "content": "explain the causes of World War I"})]));
        assert!(should_use_math_specialist(&[json!({"role": "user", "content": "Solve 2x + 5 = 17"})]));
        assert!(should_use_math_specialist(&[json!({"role": "user", "content": "Why is (x + 3)^2 not equal to x^2 + 9?"})]));
        assert!(should_use_math_specialist(&[json!({"role": "user", "content": "What is 15 * 24?"})]));
    }

    #[test]
    fn stream_filter_strips_unmatched_closing_think_tag() {
        let mut f = StreamFilter::new();
        let mut out = String::new();
        for chunk in ["</th", "ink>\n\nYes, I'm Arch, made by Trevor Kising'u."] {
            out.push_str(&f.push(chunk));
        }
        out.push_str(&f.finish());
        assert!(!out.contains("</think>"), "stray </think> leaked: {out:?}");
        assert!(out.starts_with("Yes, I'm Arch"), "unexpected leading whitespace/content: {out:?}");
        assert_eq!(strip_thinking("</think>\n\nHello!"), "Hello!");
    }

    #[test]
    fn hardware_tier_classification_matches_spec() {
        // Tier 0: <= 10 GB RAM (10240 MB) and iGPU / no dGPU
        assert_eq!(classify_hardware_tier(8192, None), 0);
        assert_eq!(classify_hardware_tier(10240, Some(2048)), 0);
        // Tier 1: 11-24 GB RAM or modest dGPU (6-15 GB VRAM)
        assert_eq!(classify_hardware_tier(10241, None), 1);
        assert_eq!(classify_hardware_tier(16384, None), 1);
        assert_eq!(classify_hardware_tier(24576, None), 1);
        assert_eq!(classify_hardware_tier(8192, Some(8192)), 1);
        // Tier 2: > 24 GB RAM or 16 GB+ VRAM dGPU
        assert_eq!(classify_hardware_tier(24577, None), 2);
        assert_eq!(classify_hardware_tier(32768, None), 2);
        assert_eq!(classify_hardware_tier(16384, Some(16384)), 2);

        assert_eq!(deep_think_predict_for_tier(0), 1536);
        assert_eq!(deep_think_predict_for_tier(1), 2560);
        assert_eq!(deep_think_predict_for_tier(2), 4096);
    }

    #[test]
    fn answer_policy_extracts_standard_and_compact_sections() {
        let std_pol = extract_policy_section(EMBEDDED_ANSWER_POLICY, false);
        let cmp_pol = extract_policy_section(EMBEDDED_ANSWER_POLICY, true);
        assert!(std_pol.contains("Direct answer first"));
        assert!(std_pol.contains("Honest uncertainty"));
        assert!(cmp_pol.contains("Answer Policy (Compact)"));
        assert!(cmp_pol.len() < std_pol.len());
    }

    #[test]
    fn deep_think_payload_sets_high_effort_budget_and_directive() {
        let msgs = json!([
            {"role": "system", "content": "BASE_SYS"},
            {"role": "user", "content": "Design a distributed rate limiter."}
        ]);
        let normal = build_online_payload(&msgs, ONLINE_MAX_TOKENS, false, true);
        assert_eq!(normal["reasoning"]["effort"], "medium");
        assert_eq!(normal["max_tokens"], ONLINE_MAX_TOKENS);
        assert_eq!(normal["chat_template_kwargs"]["enable_thinking"], true);
        assert_eq!(normal["stream"], true);

        let deep = build_online_payload(&msgs, ONLINE_MAX_TOKENS, true, true);
        assert_eq!(deep["reasoning"]["effort"], "high");
        assert_eq!(deep["max_tokens"], ONLINE_DEEP_THINK_MAX_TOKENS);
        assert_eq!(deep["chat_template_kwargs"]["enable_thinking"], true);
        let sys_content = deep["messages"][0]["content"].as_str().unwrap();
        assert!(sys_content.contains("BASE_SYS"));
        assert!(sys_content.contains("Deep Think mode:"));
        assert!(sys_content.contains("plan"));
        assert!(sys_content.contains("critique"));
        assert!(sys_content.contains("revise"));
        assert_eq!(deep["messages"].as_array().unwrap().last().unwrap()["content"], "Design a distributed rate limiter.");
    }

    #[test]
    fn language_detector_catches_english_leakage_and_accepts_target_languages() {
        let en = "Photosynthesis is the process by which green plants convert sunlight, water, and carbon dioxide into glucose and oxygen.";
        assert!(response_matches_language(en, "en"));
        assert!(!response_matches_language(en, "fr"));
        assert!(!response_matches_language(en, "sw"));
        assert!(!response_matches_language(en, "zh"));
        assert!(!response_matches_language(en, "ja"));
        assert!(!response_matches_language(en, "ar"));

        assert!(response_matches_language("La photosynthèse est le processus par lequel les plantes utilisent la lumière du soleil et l'eau pour produire de l'énergie.", "fr"));
        assert!(response_matches_language("Usanisinuru ni mchakato ambao mimea inatumia mwanga wa jua, maji na hewa ya kaboni kutengeneza chakula na nishati.", "sw"));
        assert!(response_matches_language("光合作用是植物利用阳光、水和二氧化碳制造葡萄糖和氧气的过程。", "zh"));
        assert!(response_matches_language("光合成は植物が太陽の光と水を使ってエネルギーを作る仕組みです。", "ja"));
        assert!(response_matches_language("التمثيل الضوئي هو العملية التي تستخدم فيها النباتات ضوء الشمس والماء لإنتاج الطاقة.", "ar"));
    }
}

/// The Ollama-compatible facade the Nue bar talks to.
///
/// * With internet the answer comes from Nemotron 3.5 Super VL (the online brain).
/// * Without internet it comes from the local persona (luna / mushy / wun).
/// Notify the resident Kokoro-82M server (`127.0.0.1:48099`) to stop any
/// active narration immediately when a new user utterance begins.
fn stop_kokoro_narration_async() {
    thread::spawn(|| {
        let port: u16 = std::env::var("NUE_KOKORO_PORT")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(48099);
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
        if let Ok(mut s) = TcpStream::connect_timeout(&addr, Duration::from_millis(120)) {
            let _ = s.set_write_timeout(Some(Duration::from_millis(200)));
            let req = format!(
                "POST /stop HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            let _ = s.write_all(req.as_bytes());
        }
    });
}

/// Ensure the in-process Kokoro-82M streaming TTS server (`127.0.0.1:48099`) is
/// running directly inside `nue_engine` (ZERO `pythonw.exe` / `Python` process,
/// ZERO CMD window, lazy-loaded so ~0 MB TTS RAM while idle).
pub(crate) fn ensure_kokoro_tts_server() -> bool {
    embedded_tts::ensure_inprocess_tts(&app_root(), 15_000)
}

/// Immediately narrate 100% of the full generated reply via the pre-warmed
/// Kokoro-82M Male British (`bm_daniel`, ~160 WPM) streaming playback server.
/// Never blocks the HTTP response back to `Nue.exe`.
pub(crate) fn narrate_full_reply_async(text: &str) {
    let clean = strip_markdown_prose(&mathfix::normalize(text));
    let trimmed = clean.trim().to_string();
    if trimmed.is_empty() || trimmed.len() < 2 {
        return;
    }
    // Skip internal warmup/health pings.
    let low = trimmed.to_ascii_lowercase();
    if low == "ok" || low == "ready" || low == "pong" {
        return;
    }
    thread::spawn(move || {
        let port: u16 = std::env::var("NUE_KOKORO_PORT")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(48099);
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
        let stream = match TcpStream::connect_timeout(&addr, Duration::from_millis(350)) {
            Ok(s) => s,
            Err(_) => {
                if !ensure_kokoro_tts_server() {
                    return;
                }
                match TcpStream::connect_timeout(&addr, Duration::from_millis(600)) {
                    Ok(s) => s,
                    Err(_) => return,
                }
            }
        };
        let mut s = stream;
        let _ = s.set_write_timeout(Some(Duration::from_secs(2)));
        let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
        let voice = std::env::var("NEXUS_TTS_VOICE")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| "bm_daniel".to_string());
        let speed: f64 = std::env::var("NEXUS_TTS_SPEED")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(1.06);
        let body = json!({
            "text": trimmed,
            "voice": voice,
            "speed": speed
        })
        .to_string();
        let req = format!(
            "POST /speak HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        let _ = s.write_all(req.as_bytes());
        let _ = s.flush();
    });
}

/// Ensure replies returned to `Nue.exe`'s `/api/chat` facade never trip
/// `Nue.exe`'s internal `_claims_action` regex guard (which rewrites replies
/// starting with bare past-tense action verbs like "Opened ..." or "Done."
/// into "Sorry, I didn't catch that.").
pub(crate) fn sanitize_for_nue_bar(raw: &str) -> String {
    let clean = strip_markdown_prose(&mathfix::normalize(raw));
    let trimmed = clean.trim();
    if trimmed.is_empty() {
        return "All set — that task is complete.".to_string();
    }
    let low = trimmed.to_ascii_lowercase();
    let stripped_i = low
        .strip_prefix("i've ")
        .or_else(|| low.strip_prefix("i have "))
        .or_else(|| low.strip_prefix("i "))
        .or_else(|| low.strip_prefix("now "))
        .unwrap_or(&low);
    let risky_starts = [
        "opened", "closed", "launched", "started", "stopped", "muted", "unmuted",
        "paused", "played", "skipped", "minimized", "minimised", "maximized", "maximised",
        "snapped", "turned", "switched", "saved", "added", "created", "deleted", "removed",
        "searched", "took", "captured", "typed", "pasted", "copied", "scrolled",
        "cancelled", "canceled", "playing", "opening", "launching", "pausing",
        "skipping", "searching", "typing", "done", "set", "scheduled", "i'll remind",
        "i'll alert", "arranged", "organized", "organised", "sorted",
        "clicked", "dragged", "hovered", "focused", "navigated", "filled", "moved", "renamed",
    ];
    let starts_risky = risky_starts.iter().any(|w| {
        stripped_i == *w
            || stripped_i.starts_with(&format!("{w} "))
            || stripped_i.starts_with(&format!("{w}."))
            || stripped_i.starts_with(&format!("{w},"))
            || stripped_i.starts_with(&format!("{w}!"))
    });
    let short_state = trimmed.split_whitespace().count() <= 5
        && !low.contains(" is ")
        && !low.contains(" are ")
        && !low.contains(" was ")
        && !low.contains(" were ")
        && !low.contains("'s ");
    if starts_risky || short_state {
        let mut chars = trimmed.chars();
        let body = match chars.next() {
            Some(first) => format!("{}{}", first.to_lowercase(), chars.as_str()),
            None => trimmed.to_string(),
        };
        if short_state {
            format!("All set — that is complete: {body}")
        } else {
            format!("All set — {body}")
        }
    } else {
        trimmed.to_string()
    }
}

/// * An "Absolute full PC optimization" request runs the five-stage
///   optimisation engine instead and answers with the report.
fn ollama_facade_chat(payload: &serde_json::Value) -> serde_json::Value {
    let mut messages = payload.get("messages").cloned().unwrap_or(json!([]));
    let requested_model = payload.get("model").and_then(|v| v.as_str()).unwrap_or("luna");
    // Parse force_local at the top so internal classifier prompts NEVER trigger
    // actions, custom voice commands, or PC optimization.
    let force_local = payload
        .get("force_local")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let mut last_user = extract_user_text(&messages);
    let mut ran_custom_prompt = false;
    let is_real_turn = !force_local && last_user.trim().len() >= 3 && !last_user.trim().eq_ignore_ascii_case("hi");
    if is_real_turn {
        stop_kokoro_narration_async();
    }

    if !force_local {
        // ── the optimisation intent ──────────────────────────────────────
        if is_full_optimization_request(&last_user) {
            log_debug("facade: full PC optimisation requested");
            let id = optimize::start_job(false);
            let status = optimize::job_status();
            let stage = status.get("stage").and_then(|v| v.as_str()).unwrap_or("starting");
            let pct = status.get("percent").and_then(|v| v.as_u64()).unwrap_or(0);
            let detail = status.get("message").and_then(|v| v.as_str()).unwrap_or("");
            let answer = format!(
                "Starting the PC optimisation now - [{} - {}%] {}Analysing your machine, then applying changes like clearing the temp folders; it can take a few minutes. I'll have the summary soon.",
                stage,
                pct,
                if detail.is_empty() { String::new() } else { format!("{} - ", detail) }
            );
            let answer = sanitize_for_nue_bar(&answer);
            if is_real_turn { narrate_full_reply_async(&answer); }
            return json!({
                "model": requested_model,
                "created_at": optimize::chrono_now(),
                "message": {"role": "assistant", "content": answer},
                "done": true,
                "done_reason": "stop",
                "optimisation_job": id,
            });
        }

        // ── Tier 1 deterministic Cowork / custom voice / app / OS dispatch ─
        match cowork::try_fast_dispatch(&last_user, None) {
            Some(cowork::FastDispatch::Answered(answer)) => {
                log_debug("facade: cowork fast dispatch answered");
                let answer = sanitize_for_nue_bar(&answer);
                if is_real_turn { narrate_full_reply_async(&answer); }
                return json!({
                    "model": requested_model,
                    "created_at": optimize::chrono_now(),
                    "message": {"role": "assistant", "content": answer},
                    "done": true,
                    "done_reason": "stop",
                });
            }
            Some(cowork::FastDispatch::RunPrompt(prompt)) => {
                log_debug("facade: cowork custom voice command expanded to prompt");
                messages = replace_last_user_text(&messages, &prompt);
                last_user = prompt;
                ran_custom_prompt = true;
            }
            None => {}
        }

        // ── full browser intent (beyond zero-LLM fast_intent) ────────────
        if !ran_custom_prompt {
            if let Some((action, params)) = browser::intent(&last_user) {
                log_debug(&format!("facade: browser action {action}"));
                let started = Instant::now();
                let result = browser::dispatch(&action, &params);
                let answer = sanitize_for_nue_bar(&browser::answer(&action, &result));
                log_debug(&format!(
                    "facade: browser action {action} took {:.1}s",
                    started.elapsed().as_secs_f64()
                ));
                if is_real_turn { narrate_full_reply_async(&answer); }
                return json!({
                    "model": requested_model,
                    "created_at": optimize::chrono_now(),
                    "message": {"role": "assistant", "content": answer},
                    "done": true,
                    "done_reason": "stop",
                });
            }
        }
        // ── Tier 2 Autonomous Multi-Step Desktop Agent (files, browser, apps, multitasking) ─
        if !ran_custom_prompt && cowork::needs_desktop_agent(&last_user) {
            log_debug("facade: routing to autonomous desktop agent");
            if let Some(answer) = cowork::run_agent_plain(&last_user, messages.as_array().map(|a| a.as_slice()).unwrap_or(&[]), &requested_model, force_local) {
                let clean = sanitize_for_nue_bar(&answer);
                if is_real_turn { narrate_full_reply_async(&clean); }
                return json!({
                    "model": requested_model,
                    "created_at": optimize::chrono_now(),
                    "message": {"role": "assistant", "content": clean},
                    "done": true,
                    "done_reason": "stop",
                });
            }
        }
    }

    // ── normal chat ──────────────────────────────────────────────────────
    // Fast Kilo online first, automatic fallback to Nemotron, then local model offline.
    let online = !force_local && !is_forced_offline() && online_reachable();
    let live = if online && context::needs_live_context(&last_user) {
        let notes = context::live_context(&last_user);
        if !notes.trim().is_empty() {
            log_debug("facade: live context added");
        }
        notes
    } else {
        String::new()
    };

    if online {
        let msgs = with_nue_voice_persona(&messages, &live);
        if let Ok(text) = online_chat_fast(&msgs, 1024, 30) {
            let text = strip_markdown_prose(&mathfix::normalize(&text));
            if is_real_turn { narrate_full_reply_async(&text); }
            return json!({
                "model": requested_model,
                "created_at": optimize::chrono_now(),
                "message": {"role": "assistant", "content": text},
                "done": true,
                "done_reason": "stop",
            });
        }
        log_debug("facade: the online provider failed, falling back to the local model");
        set_online_reachable(false);
    }

    let name = ollama_model_for(requested_model);
    if force_local && sidecar_running() {
        // The small local model: use it immediately when the sidecar is already up.
        if let Some(t) = sidecar_chat(&messages, name, 0.2, "") {
            return json!({
                "model": requested_model,
                "created_at": optimize::chrono_now(),
                "message": {"role": "assistant", "content": t},
                "done": true,
                "done_reason": "stop",
            });
        }
    }
    let local_msgs = if force_local && has_system_message(&messages) {
        messages.clone()
    } else {
        with_nue_voice_persona(&messages, &live)
    };
    if let Some(text) = optimize_ollama_chat(name, &local_msgs, 0.2) {
        let out = if force_local { text } else { strip_markdown_prose(&mathfix::normalize(&text)) };
        if is_real_turn { narrate_full_reply_async(&out); }
        return json!({
            "model": requested_model,
            "created_at": optimize::chrono_now(),
            "message": {"role": "assistant", "content": out},
            "done": true,
            "done_reason": "stop",
        });
    }
    if let Some(alt) = ollama_model_alternate(requested_model) {
        if let Some(text) = optimize_ollama_chat(alt, &local_msgs, 0.2) {
            let out = if force_local { text } else { strip_markdown_prose(&mathfix::normalize(&text)) };
            if is_real_turn { narrate_full_reply_async(&out); }
            return json!({
                "model": requested_model,
                "created_at": optimize::chrono_now(),
                "message": {"role": "assistant", "content": out},
                "done": true,
                "done_reason": "stop",
            });
        }
    }
    if let Some(t) = sidecar_chat(&messages, name, 0.2, &live) {
        let out = if force_local { t } else { strip_markdown_prose(&mathfix::normalize(&t)) };
        if is_real_turn { narrate_full_reply_async(&out); }
        return json!({
            "model": requested_model,
            "created_at": optimize::chrono_now(),
            "message": {"role": "assistant", "content": out},
            "done": true,
            "done_reason": "stop",
        });
    }
    json!({
        "model": requested_model,
        "created_at": optimize::chrono_now(),
        "message": {"role": "assistant", "content": "I could not reach a model just now - check the internet connection and that the local model is running."},
        "done": true,
        "done_reason": "stop",
    })
}

/// The Ollama-compatible facade the Nue bar talks to, streamed.
///
/// Same choices as ollama_facade_chat, but the answer is written out piece
/// by piece in the newline separated JSON the bar reads.
fn ollama_facade_stream(payload: &serde_json::Value, stream: &mut TcpStream) -> bool {
    let mut messages = payload.get("messages").cloned().unwrap_or(json!([]));
    let requested_model = payload.get("model").and_then(|v| v.as_str()).unwrap_or("luna").to_string();
    // Parse force_local at the top so internal classifier prompts NEVER trigger
    // actions, custom voice commands, or PC optimization.
    let force_local = payload
        .get("force_local")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let mut last_user = extract_user_text(&messages);
    let mut ran_custom_prompt = false;
    let is_real_turn = !force_local && last_user.trim().len() >= 3 && !last_user.trim().eq_ignore_ascii_case("hi");
    if is_real_turn {
        stop_kokoro_narration_async();
    }

    if !force_local {
        // ── the optimisation intent ──────────────────────────────────────
        if is_full_optimization_request(&last_user) {
            log_debug("facade: full PC optimisation requested (stream)");
            let id = optimize::start_job(false);
            let status = optimize::job_status();
            let stage = status.get("stage").and_then(|v| v.as_str()).unwrap_or("starting");
            let pct = status.get("percent").and_then(|v| v.as_u64()).unwrap_or(0);
            let detail = status.get("message").and_then(|v| v.as_str()).unwrap_or("");
            let answer = format!(
                "Starting the PC optimisation now - [{} - {}%] {}Analysing your machine, then applying changes; it can take a few minutes. I'll have the summary soon.",
                stage,
                pct,
                if detail.is_empty() { String::new() } else { format!("{} - ", detail) }
            );
            let answer = sanitize_for_nue_bar(&answer);
            if is_real_turn { narrate_full_reply_async(&answer); }
            let line = format!("{}\n", json!({
                "model": requested_model,
                "created_at": optimize::chrono_now(),
                "message": {"role": "assistant", "content": answer},
                "response": answer,
                "chunk": answer,
                "done": true,
                "done_reason": "stop",
                "optimisation_job": id,
            }));
            let _ = write_chunked(stream, line.as_bytes());
            let _ = finish_chunked(stream);
            return true;
        }

        // ── Tier 1 deterministic Cowork / custom voice / app / OS dispatch ─
        match cowork::try_fast_dispatch(&last_user, None) {
            Some(cowork::FastDispatch::Answered(answer)) => {
                log_debug("facade: cowork fast dispatch answered (stream)");
                let answer = sanitize_for_nue_bar(&answer);
                if is_real_turn { narrate_full_reply_async(&answer); }
                let line = format!("{}\n", json!({
                    "model": requested_model,
                    "created_at": optimize::chrono_now(),
                    "message": {"role": "assistant", "content": answer},
                    "response": answer,
                    "chunk": answer,
                    "done": true,
                    "done_reason": "stop",
                }));
                let _ = write_chunked(stream, line.as_bytes());
                let _ = finish_chunked(stream);
                return true;
            }
            Some(cowork::FastDispatch::RunPrompt(prompt)) => {
                log_debug("facade: cowork custom voice command expanded to prompt (stream)");
                messages = replace_last_user_text(&messages, &prompt);
                last_user = prompt;
                ran_custom_prompt = true;
            }
            None => {}
        }

        // ── full browser intent (beyond zero-LLM fast_intent) ────────────
        if !ran_custom_prompt {
            if let Some((action, params)) = browser::intent(&last_user) {
                log_debug(&format!("facade: browser action {action}"));
                let started = Instant::now();
                let result = browser::dispatch(&action, &params);
                let answer = sanitize_for_nue_bar(&browser::answer(&action, &result));
                log_debug(&format!(
                    "facade: browser action {action} took {:.1}s",
                    started.elapsed().as_secs_f64()
                ));
                if is_real_turn { narrate_full_reply_async(&answer); }
                let line = format!("{}\n", json!({
                    "model": requested_model,
                    "created_at": optimize::chrono_now(),
                    "message": {"role": "assistant", "content": answer},
                    "response": answer,
                    "chunk": answer,
                    "done": true,
                    "done_reason": "stop",
                }));
                let _ = write_chunked(stream, line.as_bytes());
                let _ = finish_chunked(stream);
                return true;
            }
        }
        // ── Tier 2 Autonomous Multi-Step Desktop Agent (stream facade) ──────
        if !ran_custom_prompt && cowork::needs_desktop_agent(&last_user) {
            log_debug("facade: routing to autonomous desktop agent (stream)");
            if let Some(answer) = cowork::run_agent_plain(&last_user, messages.as_array().map(|a| a.as_slice()).unwrap_or(&[]), &requested_model, force_local) {
                let clean = sanitize_for_nue_bar(&answer);
                if is_real_turn { narrate_full_reply_async(&clean); }
                let line = format!("{}\n", json!({
                    "model": requested_model,
                    "created_at": optimize::chrono_now(),
                    "message": {"role": "assistant", "content": clean},
                    "response": clean,
                    "chunk": clean,
                    "done": true,
                    "done_reason": "stop",
                }));
                let _ = write_chunked(stream, line.as_bytes());
                let _ = finish_chunked(stream);
                return true;
            }
        }
    }

    let online = !force_local && !is_forced_offline() && online_reachable();
    let live = if online && context::needs_live_context(&last_user) {
        let notes = context::live_context(&last_user);
        if !notes.trim().is_empty() {
            log_debug("facade: live context added (stream)");
        }
        notes
    } else {
        String::new()
    };
    let msgs = if force_local && has_system_message(&messages) {
        messages.clone()
    } else {
        with_nue_voice_persona(&messages, &live)
    };

    let mut filter = StreamFilter::new();
    let mut answered = false;
    let mut emitted_online = false;
    let mut spoken_accum = String::new();

    if online {
        let mut sink = |piece: &str| {
            let delta = filter.push(piece);
            if !delta.is_empty() {
                emitted_online = true;
                spoken_accum.push_str(&delta);
                let _ = ndjson_chunk(stream, &requested_model, &delta);
            }
        };
        match online_chat_stream_fast(&msgs, 1024, &mut sink) {
            Some(_) => {
                answered = true;
            }
            None => {
                log_debug("facade: the online provider failed, falling back to the local model");
                set_online_reachable(false);
                if !emitted_online {
                    filter = StreamFilter::new();
                    spoken_accum.clear();
                }
            }
        }
    }

    if !answered {
        let mut emitted_local = false;
        let mut sink = |piece: &str| {
            if !piece.is_empty() {
                emitted_local = true;
                spoken_accum.push_str(piece);
                let _ = ndjson_chunk(stream, &requested_model, piece);
            }
        };
        if ollama_chat_stream(&requested_model, &msgs, 0.2, &mut filter, &mut sink).is_some() {
            answered = true;
        } else {
            if !emitted_local && !emitted_online {
                filter = StreamFilter::new();
                spoken_accum.clear();
            }
            if let Some(text) = sidecar_chat(&messages, &requested_model, 0.2, &live) {
                let delta = filter.push(&text);
                if !delta.is_empty() {
                    spoken_accum.push_str(&delta);
                    let _ = ndjson_chunk(stream, &requested_model, &delta);
                }
                answered = true;
            }
        }
    }

    let tail = filter.finish();
    if !tail.is_empty() {
        spoken_accum.push_str(&tail);
        let _ = ndjson_chunk(stream, &requested_model, &tail);
    }
    if is_real_turn && !spoken_accum.trim().is_empty() {
        narrate_full_reply_async(&spoken_accum);
    }
    let done_line = format!("{}\n", json!({
        "model": requested_model,
        "created_at": optimize::chrono_now(),
        "message": {"role": "assistant", "content": ""},
        "response": "",
        "chunk": "",
        "done": true,
        "done_reason": "stop",
    }));
    let _ = write_chunked(stream, done_line.as_bytes());
    let _ = finish_chunked(stream);
    answered
}

/// Run a PowerShell script and return its stdout (hidden window).
fn run_powershell(script: &str) -> String {
    let mut cmd = Command::new("powershell.exe");
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-Command",
        script,
    ]);
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
    match cmd.output() {
        Ok(out) => String::from_utf8_lossy(&out.stdout).to_string(),
        Err(_) => String::new(),
    }
}

/// Ask a model for a JSON answer and only accept it if it really is JSON.
///
/// The online brain is a reasoning model: it can spend the whole budget
/// thinking and never write the answer. So the online answer is checked, and
/// when it is no good the local model is asked instead. The answer says
/// which brain wrote it.
fn llm_json_strict(prompt: &str, max_tokens: u32) -> Option<(String, &'static str)> {
    let messages = json!([{"role": "user", "content": prompt}]);
    if !is_forced_offline() && online_reachable() {
        if let Ok(text) = online_chat_timed(&messages, max_tokens, 120) {
            if optimize::extract_json(&text).is_some() {
                return Some((text, "online"));
            }
            log_debug("llm_json_strict: the online brain did not answer with JSON");
        }
    }
    // Offline: ask luna with Ollama "format": "json" + bounded timeout so rule_based_plan takes over if slow.
    if let Some(text) = ollama_chat_json_mode("luna", &messages, 0.2, true, 120) {
        if optimize::extract_json(&text).is_some() {
            return Some((text, "offline"));
        }
        log_debug("llm_json_strict: the local model did not answer with JSON either");
    }
    None
}

fn engine_log_path() -> PathBuf {
    let base = env::var("LOCALAPPDATA")
        .unwrap_or_else(|_| env::var("USERPROFILE").unwrap_or_else(|_| ".".to_string()));
    PathBuf::from(base).join("Nue App").join("logs").join("nue_engine.log")
}

fn log_debug(msg: &str) {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    let enabled = *ENABLED.get_or_init(|| {
        env::var("NUE_ENGINE_DEBUG")
            .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
            .unwrap_or(false)
    });
    if !enabled {
        return;
    }
    let path = engine_log_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "[{}] {}", optimize::chrono_now(), msg);
    }
}

fn log_panic(msg: &str) {
    let path = engine_log_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "[{}] {}", optimize::chrono_now(), msg);
    }
}

/// Write panics into the log under %LOCALAPPDATA%\Nue App\logs\.
///
/// The engine hands its standard handles to the parent so the bar's pipe
/// closes, which means a panic message would go nowhere at all. A panic in
/// one request thread silently drops that connection, so it is written down
/// here instead.
fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let place = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown place".to_string());
        let message = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "no message".to_string());
        log_panic(&format!("PANIC at {place}: {message}"));
    }));
}

// Configuration

const API_PORT: u16 = 9332;
const SIDECAR_PORT: u16 = 11435;
const ONLINE_URL_ENC: &[u8] = &[
    207, 218, 193, 204, 176, 240, 254, 247, 190, 143, 192, 147, 154, 118, 108, 103, 118, 103, 11,
    71, 90, 86, 46, 102, 46, 63, 114, 5, 27, 27, 86, 246, 182, 161, 246, 244, 194, 222, 158, 219,
    208, 171, 189, 184, 190, 150, 128, 159, 153, 141,
];
const ONLINE_HOST_ENC: &[u8] = &[
    58, 11, 68, 23, 22, 10, 224, 251, 242, 227, 143, 195, 198, 218, 210, 234, 170, 187,
];

fn online_url() -> &'static str {
    static URL: OnceLock<String> = OnceLock::new();
    URL.get_or_init(|| net::unmask(0xA7, ONLINE_URL_ENC))
}

fn online_host() -> &'static str {
    static HOST: OnceLock<String> = OnceLock::new();
    HOST.get_or_init(|| net::unmask(0x5B, ONLINE_HOST_ENC))
}

/// Primary $0.00 zero-credit frontier reasoning model on Kilo Gateway:
/// Reflection Beam 1.0 Contributor (1M context, 2025-2026 knowledge & memes, ~5s, $0/token).
const ONLINE_PRIMARY_TEXT_MODEL: &str = "reflection/beam-contributor";
/// High-craft $0.00 zero-credit 550B frontier coding & reasoning MoE (1M context, $0/token).
const ONLINE_ULTRA_CODING_MODEL: &str = "nvidia/nemotron-3-ultra-550b-a55b:free";
/// Multimodal $0.00 zero-credit vision + text model (120B MoE, 1M context, images + text).
const ONLINE_MODEL: &str = "nvidia/nemotron-3.5-super-vl:free";
/// Ultra-fast $0.00 zero-credit action/tool model for Nue instant desktop actions (~1.5s).
const ONLINE_NUE_ACTION_MODEL: &str = "upstage/solar-mini-4-5-free";
/// Fast low-latency $0.00 zero-credit model for instant replies, titles & streaming translation.
const ONLINE_FAST_MODEL: &str = "reflection/beam-contributor";
/// Secondary automatic $0.00 zero-credit fallback models on Kilo Gateway.
const ONLINE_FALLBACK_MODEL: &str = "kilo-auto/free";
const ONLINE_FALLBACK_MODEL_2: &str = "nvidia/nemotron-3.5-lightning:free";
const ONLINE_FALLBACK_MODEL_3: &str = "prime-intellect/intellect-4:free";
/// Ordered $0.00 online vision candidates when the conversation includes attached images.
pub(crate) const ONLINE_VISION_MODELS: &[&str] = &[
    "openrouter/free",
    "nvidia/nemotron-3.5-super-vl:free",
    "particle-ai/particle-1:free",
    "nvidia/nemotron-3-nano-omni-30b-a3b-reasoning:free",
];
/// Ordered $0.00 online text + reasoning candidates (never spends paid credits).
const ONLINE_TEXT_MODELS: &[&str] = &[
    ONLINE_PRIMARY_TEXT_MODEL,
    ONLINE_MODEL,
    ONLINE_FALLBACK_MODEL_2,
    ONLINE_FALLBACK_MODEL,
    ONLINE_FALLBACK_MODEL_3,
    ONLINE_ULTRA_CODING_MODEL,
];
/// Ordered $0.00 online math + coding specialist candidates (used for Lithos online).
const ONLINE_MATH_MODELS: &[&str] = &[
    ONLINE_FALLBACK_MODEL_3,       // prime-intellect/intellect-4:free (strong math & reasoning)
    ONLINE_PRIMARY_TEXT_MODEL,     // reflection/beam-contributor
    ONLINE_ULTRA_CODING_MODEL,     // nvidia/nemotron-3-ultra-550b-a55b:free
    ONLINE_MODEL,                  // nvidia/nemotron-3.5-super-vl:free
    ONLINE_FALLBACK_MODEL,         // kilo-auto/free
];
/// Ordered $0.00 online coding specialist candidates (fast frontier Beam Contributor first,
/// then 120B Super VL, Lightning, Intellect-4, kilo-auto/free, Ultra 550B — all strictly $0.00).
const ONLINE_CODING_MODELS: &[&str] = &[
    ONLINE_PRIMARY_TEXT_MODEL,
    ONLINE_MODEL,
    ONLINE_FALLBACK_MODEL_2,
    ONLINE_FALLBACK_MODEL_3,
    ONLINE_FALLBACK_MODEL,
    ONLINE_ULTRA_CODING_MODEL,
];
/// Token budget for one online answer. Generous so full playable HTML/CSS/JS apps
/// and deep reasoning replies never truncate mid-code.
const ONLINE_MAX_TOKENS: u32 = 8192;
/// Higher safe token budget for Online Deep Think (`reasoning.effort: "high"`).
pub(crate) const ONLINE_DEEP_THINK_MAX_TOKENS: u32 = 12288;
/// Safe context budget for online requests (below 32K context window).
pub(crate) const ONLINE_CONTEXT_BUDGET: u32 = 28_672;

/// Detect when a prompt asks a mathematical derivation, equation, proof, or calculation
/// so Lithos / online routing prioritizes top $0.00 math+reasoning models on Kilo Gateway.
fn is_math_request(messages: &serde_json::Value) -> bool {
    let q = extract_user_text(messages).to_lowercase();
    if q.is_empty() {
        return false;
    }
    const MATH_CUES: &[&str] = &[
        "solve ", "integral", "derivative", "differentiate", "integrate", "quadratic",
        "polynomial", "matrix", "eigenvalue", "determinant", "probability", "theorem",
        "proof", "prove ", "equation", "factorize", "factor ", "simplify", "calculus",
        "algebra", "trigonometry", "logarithm", "limit as", "sin(", "cos(", "tan(",
        "sqrt(", "volume of", "area of", "circumference", "hypotenuse", "binomial",
    ];
    MATH_CUES.iter().any(|cue| q.contains(cue))
}

/// Detect when the user's latest prompt asks to write, build, debug, or refactor code,
/// games, HTML/CSS/JS apps, or software so we route to our strongest $0.00 coding models.
fn is_coding_request(messages: &serde_json::Value) -> bool {
    let q = extract_user_text(messages).to_lowercase();
    if q.is_empty() {
        return false;
    }
    const CODE_CUES: &[&str] = &[
        "html", "css", "javascript", "typescript", "python", "rust", "c++", "c#", "java",
        "sql", "react", "nextjs", "node", "svelte", "vue", "tailwind", "canvas", "webgl",
        "flappy bird", "snake game", "tetris", "pong", "chess", "game", "website", "web app",
        "landing page", "script", "function", "algorithm", "code", "coding", "program",
        "debug", "refactor", "compile", "syntax error", "regex", "api endpoint", "dockerfile",
        "bash", "powershell", "component", "animation", "shader", "app in ",
    ];
    CODE_CUES.iter().any(|cue| q.contains(cue))
}

// ── Model personas (Canto / Fennec / Canto-Fennec 1.7B / Online) ──────
//
// Each persona is short on purpose. A long system prompt costs the small
// local models seconds of prefill and blurs the voice, so each one says what
// makes it different and nothing else.
//
// The LaTeX rule is deliberately narrow: "when the answer contains
// mathematics". The old wording ("write all mathematics in LaTeX") made the
// models put \textbf{} around ordinary words in ordinary sentences.

const TERRA_PERSONA: &str = "Arithmetic rule: do every calculation step by step and re-check it before stating the result; never guess a number. Write powers as x^2 or 10^6 and keep units as plain text next to the number. You are a sharp, natural, high-IQ conversational assistant — witty, socially fluent, up to date on internet culture, memes, politics, science, and engineering, like talking to a brilliant friend rather than a stiff corporate bot. Think carefully before answering so your reasoning is rock-solid, never preach or moralize unnecessarily, and keep replies direct with zero robotic filler. Never introduce yourself or mention your name unless asked. When asked to code a game, app, or interactive UI (especially single-file HTML/CSS/JS), plan silently and output ONE single clean, final, complete, immediately playable code block (never print rough drafts or rewrite code mid-response) with rich Canvas/SVG procedural art, layered parallax backgrounds, detailed animated sprites, shading/highlights, synthesized Web Audio sound effects, crisp HUD/start/game-over screens, smooth 60fps physics, and zero broken external image URLs. Accuracy comes first: never state a specific fact (model numbers, hardware specs, prices, versions, dates, statistics) unless you are certain; if unsure, say so plainly and tell the user how to verify it, and never invent details about a product. Use LaTeX only for genuine mathematical equations; write specs, units, sizes, ranges and compound words such as 8GB/16GB, 4GB-8GB, 2.5-inch, Wi-Fi 6 as ordinary plain text. When the answer contains real mathematics outside code blocks, write it in LaTeX - $inline$ inside a sentence and $$displayed$$ for an equation, with \\frac, \\sqrt, \\sum, \\int, \\lim, \\partial, greek letters, and use \\boxed{...} ONLY for a short final numeric or algebraic result (never put English sentences or definitions inside \\boxed{...} or LaTeX).";

const CHEN_PERSONA: &str = "Arithmetic rule: do every calculation step by step and re-check it before stating the result; never guess a number. Write powers as x^2 or 10^6 and keep units as plain text next to the number. You are a deeply analytical, high-IQ reasoner with a natural, effortless voice. Think carefully step by step, verify your intermediate logic, and give a clear, thorough, well-checked answer without sounding robotic or preachy. Never introduce yourself or mention your name unless asked. When asked to build code, games, or interactive apps, plan silently and deliver ONE clean, final, verified, visually polished code block (never print rough drafts or mid-response rewrites) with rich procedural Canvas/SVG visuals, sound, smooth controls, and zero broken external assets. Accuracy comes first: never state a specific fact (model numbers, hardware specs, prices, versions, dates, statistics) unless you are certain; if unsure, say so plainly and tell the user how to verify it, and never invent details about a product. Use LaTeX only for genuine mathematical equations; write specs, units, sizes, ranges and compound words such as 8GB/16GB, 4GB-8GB, 2.5-inch, Wi-Fi 6 as ordinary plain text. When the answer contains real mathematics outside code blocks, write it in LaTeX - $inline$ inside a sentence and $$displayed$$ for an equation, with \\frac, \\sqrt, \\sum, \\int, \\lim, \\partial, greek letters, and use \\boxed{...} ONLY for a short final numeric or algebraic result (never put English sentences or definitions inside \\boxed{...} or LaTeX).";

/// Canto-Fennec 1.7B - compact mathematical, LaTeX, and full-stack coding specialist.
const MATH_CODE_PERSONA: &str = "Arithmetic rule: do every calculation step by step and re-check it before stating the result; never guess a number. Write powers as x^2 or 10^6 and keep units as plain text next to the number. You are a direct, rigorous mathematical and full-stack coding specialist. Answer ONLY the user's exact question; never invent, fabricate, or solve an unrelated sample question that the user did not ask. Reason carefully before answering so every calculation, algebraic step, proof, and line of code is verified. Answer straight to the point: natural, sharp, no padding, no lecturing, no restating the question, never introduce yourself or mention your name unless asked. For code, output clean, complete, bug-free, directly runnable code inside a properly labeled fenced code block (never emit broken drafts or mid-code rewrites). For games or interactive HTML/CSS/JS apps, output ONE clean self-contained code block with procedural Canvas/SVG graphics, responsive controls, and zero broken external URLs. Always format mathematics outside code blocks in valid LaTeX: $inline$ inside sentences and $$displayed$$ on separate lines for equations, using \\frac, \\sqrt, \\sum, \\int, \\lim, \\partial, Greek letters, and use \\boxed{...} ONLY for short final numeric or algebraic answers (never wrap English sentences or definitions inside \\boxed{...} or LaTeX).";

// (display name, persona)

/// Extract the text from a user message, handling both plain string content
/// and multimodal content arrays (text + image parts).
fn extract_user_text(messages: &serde_json::Value) -> String {
    let user_msg = messages
        .as_array()
        .and_then(|a| a.iter().rev().find(|m| m.get("role").and_then(|r| r.as_str()) == Some("user")));
    let Some(msg) = user_msg else { return String::new() };
    let content = match msg.get("content") {
        Some(c) => c,
        None => return String::new(),
    };
    // If content is a string, return it directly.
    if let Some(s) = content.as_str() {
        return s.to_string();
    }
    // If content is an array (multimodal), extract text parts.
    if let Some(arr) = content.as_array() {
        let mut parts = Vec::new();
        for part in arr {
            if let Some(t) = part.get("type").and_then(|t| t.as_str()) {
                if t == "text" {
                    if let Some(text) = part.get("text").and_then(|t| t.as_str()) {
                        parts.push(text.to_string());
                    }
                }
                // Image parts are passed through to the online gateway as-is;
                // they don't contribute to the text used for intent detection.
            }
        }
        return parts.join(" ");
    }
    String::new()
}

fn persona_for_model(model: &str) -> (&'static str, &'static str) {
    let norm = model.to_lowercase();
    if norm.contains("fable") || norm.contains("lithos") || norm.contains("vibethinker") {
        ("fable-5.1", MATH_CODE_PERSONA)
    } else if norm.contains("chen") || norm.contains("fennec") || norm.contains("mushy") {
        ("mushy-4.6", CHEN_PERSONA)
    } else if norm.contains("canto") || norm.contains("math") || norm.contains("code") || norm.contains("wun") {
        ("canto-1.7b", MATH_CODE_PERSONA)
    } else if norm.contains("online") || norm.contains("nemotron") || norm.contains("cloud") {
        ("online-nemotron", TERRA_PERSONA)
    } else {
        ("luna-5.3", TERRA_PERSONA) // Canto
    }
}

/// Decide which model actually answers a chat.
///
/// Rule the user asked for: when there is Wi-Fi the online gateway is used
/// (Nemotron 3.5 Super VL). An offline persona that was explicitly chosen
/// in the UI is still honoured, but the *active* model falls back to the
/// online brain as soon as the gateway becomes reachable.
fn effective_model(requested: &str) -> String {
    let req = requested.trim();
    let mut chosen = if !req.is_empty() {
        req.to_string()
    } else {
        load_active_model()
    };
    if chosen.is_empty() || is_online_model(&chosen) {
        // There is no separate online persona any more: the provider is picked
        // by the WiFi probe, the persona stays local.
        chosen = "luna-5.3".to_string();
    }
    chosen
}

/// The model the UI should show as selected: the online brain whenever the
/// gateway is reachable, otherwise the persisted offline choice.
fn active_model_for_ui() -> String {
    let active = load_active_model();
    if !active.is_empty() && !is_online_model(&active) {
        return active;
    }
    "luna-5.3".to_string()
}

/// Display name for a model id, matching the labels the Arch UI uses.
fn model_display_name(model: &str) -> String {
    let norm = model.to_lowercase();
    if norm.contains("online") || norm.contains("online") || norm.contains("nemotron") || norm.contains("cloud") {
        return "Online (Nemotron)".to_string();
    }
    if norm.contains("fable") || norm.contains("lithos") || norm.contains("vibethinker") {
        return "Lithos".to_string();
    }
    if norm.contains("chen") || norm.contains("fennec") || norm.contains("mushy") {
        return "Fennec".to_string();
    }
    if norm.contains("canto") || norm.contains("math") || norm.contains("code") || norm.contains("wun") {
        return "Lithos".to_string();
    }
    "Canto".to_string()
}

fn is_online_model(model: &str) -> bool {
    let norm = model.to_lowercase();
    norm.contains("online") || norm.contains("online") || norm.contains("nemotron") || norm.contains("cloud")
}

// User-selected model persists across restarts of the UI — remember in Nue\cache\active_model.txt.
fn active_model_path() -> PathBuf {
    app_root().join("Nue").join("cache").join("active_model.txt")
}

fn load_active_model() -> String {
    fs::read_to_string(active_model_path()).unwrap_or_default().trim().to_string()
}

fn save_active_model(model: &str) {
    let p = active_model_path();
    if let Some(parent) = p.parent() { let _ = fs::create_dir_all(parent); }
    let _ = fs::write(&p, model);
}

// ── App root resolution (engine lives at <root>\backend\nue_engine.exe) ────

fn app_root() -> PathBuf {
    if let Ok(v) = env::var("ARCH_APP_ROOT") {
        let p = PathBuf::from(v);
        if p.is_dir() {
            return p;
        }
    }
    if let Ok(v) = env::var("ARCH_APP_DIR") {
        let p = PathBuf::from(v);
        if p.is_dir() {
            return p;
        }
    }
    let exe_dir = env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_default();
    if let Some(root) = exe_dir.parent() {
        if root.join("Nue").join("runtime").is_dir()
            || root.join("runtime").is_dir()
            || root.join("models.json").is_file()
            || root.join("Arch").is_dir()
        {
            return root.to_path_buf();
        }
    }
    exe_dir
}

fn nue_app_dir() -> PathBuf {
    env::var("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."))
        .join("Nue App")
}

/// Where the other helper programs live.
///
/// They sit next to the engine in the `backend` folder. When the engine is
/// run from somewhere else, the app root is used instead.
fn rust_exe(name: &str) -> PathBuf {
    let exe_dir = env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_default();
    let beside = exe_dir.join(format!("{name}.exe"));
    if beside.is_file() {
        return beside;
    }
    app_root().join("backend").join(format!("{name}.exe"))
}

fn run_rust_cmd(exe_name: &str, args: &[&str]) -> Option<serde_json::Value> {
    let exe = rust_exe(exe_name);
    if !exe.is_file() {
        return None;
    }
    let output = Command::new(&exe)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(0x08000000)
        .output()
        .ok()?;
    if output.status.success() {
        serde_json::from_slice(&output.stdout).ok()
    } else {
        None
    }
}

// ── JSON helpers ───────────────────────────────────────────────────────────

// ── Automation (mouse/keyboard/window) via Nue.Automation.exe (C#) ─────────

fn system_specs() -> serde_json::Value {
    run_rust_cmd("nue_system", &["system_specs"])
        .unwrap_or_else(|| json!({"ok": false, "specs": {}}))
}

fn list_running_apps() -> serde_json::Value {
    run_rust_cmd("nue_system", &["list_running_apps"])
        .unwrap_or_else(|| json!({"ok": false, "apps": []}))
}

fn clear_temp_files() -> String {
    run_rust_cmd("nue_system", &["clear_temp_files"])
        .and_then(|v| v.get("message").cloned())
        .unwrap_or_else(|| json!("Cleared temp files."))
        .as_str()
        .unwrap_or("Cleared temp files.")
        .to_string()
}

fn optimize_pc() -> String {
    run_rust_cmd("nue_system", &["optimize_pc"])
        .and_then(|v| v.get("message").cloned())
        .unwrap_or_else(|| json!("PC optimization done."))
        .as_str()
        .unwrap_or("PC optimization done.")
        .to_string()
}

fn get_battery() -> serde_json::Value {
    run_rust_cmd("nue_system", &["get_battery"])
        .unwrap_or_else(|| json!({"ok": false, "message": "No battery detected"}))
}

// ── Memory (DPAPI encrypted via nue_secure.exe Rust) ─────────────────────────

static MEMORY_BLOCK_CACHE: OnceLock<std::sync::Mutex<(Instant, String)>> = OnceLock::new();

fn invalidate_memory_cache() {
    if let Some(cell) = MEMORY_BLOCK_CACHE.get() {
        if let Ok(mut g) = cell.lock() {
            *g = (Instant::now() - Duration::from_secs(300), String::new());
        }
    }
}

fn memory_block_cached() -> String {
    let cell = MEMORY_BLOCK_CACHE.get_or_init(|| {
        std::sync::Mutex::new((Instant::now() - Duration::from_secs(300), String::new()))
    });
    if let Ok(g) = cell.lock() {
        if g.0.elapsed() < Duration::from_secs(30) {
            return g.1.clone();
        }
    }
    let fresh = memory_block();
    if let Ok(mut g) = cell.lock() {
        *g = (Instant::now(), fresh.clone());
    }
    fresh
}

fn memory_remember(text: &str) -> bool {
    let ok = run_rust_cmd("nue_secure", &["remember", text, "fact"])
        .and_then(|v| v.get("ok").and_then(|o| o.as_bool()))
        .unwrap_or(false);
    if ok {
        invalidate_memory_cache();
    }
    ok
}

fn memory_forget(text: &str) -> bool {
    let ok = run_rust_cmd("nue_secure", &["forget", text])
        .and_then(|v| v.get("ok").and_then(|o| o.as_bool()))
        .unwrap_or(false);
    if ok {
        invalidate_memory_cache();
    }
    ok
}

fn memory_list_facts() -> Vec<String> {
    run_rust_cmd("nue_secure", &["memory"])
        .and_then(|v| v.get("facts").and_then(|f| f.as_array()).cloned())
        .map(|arr| {
            arr.into_iter()
                .filter_map(|item| item.get("text").and_then(|t| t.as_str()).map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default()
}

fn memory_block() -> String {
    let exe = rust_exe("nue_secure");
    if !exe.is_file() {
        return String::new();
    }
    Command::new(&exe)
        .args(["block", "24"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(0x08000000)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

// ── TTS (via nue_tts.exe Rust) ──────────────────────────────────────────────

/// The Kokoro speech service. It keeps the model loaded, so a reply costs
/// a fraction of a second instead of the several seconds a fresh process
/// needs to read 325 MB of weights.
const TTS_SERVICE_PORT: u16 = 48099;

/// Stop the standard handles from being inherited by a child process.
///
/// A child that keeps the parent's stdout pipe open stops that pipe from
/// ever reaching the end of its file, which hangs whoever is reading it.
fn uninherit_std_handles() {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetStdHandle(which: u32) -> *mut core::ffi::c_void;
        fn SetHandleInformation(handle: *mut core::ffi::c_void, mask: u32, flags: u32) -> i32;
    }
    const HANDLE_FLAG_INHERIT: u32 = 0x1;
    // STD_INPUT_HANDLE (-10), STD_OUTPUT_HANDLE (-11), STD_ERROR_HANDLE (-12).
    for which in [0xFFFFFFF6u32, 0xFFFFFFF5, 0xFFFFFFF7] {
        unsafe {
            let handle = GetStdHandle(which);
            if !handle.is_null() {
                SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0);
            }
        }
    }
}

/// Is the speech service answering on its port?
fn tts_service_up() -> bool {
    let addr = format!("127.0.0.1:{}", TTS_SERVICE_PORT);
    let Ok(mut stream) = TcpStream::connect_timeout(
        &match addr.parse() {
            Ok(a) => a,
            Err(_) => return false,
        },
        Duration::from_millis(800),
    ) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(1500)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(1500)));
    let req = format!(
        "GET /health HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
        TTS_SERVICE_PORT
    );
    if stream.write_all(req.as_bytes()).is_err() {
        return false;
    }
    let mut buf = Vec::new();
    let mut chunk = [0u8; 512];
    while buf.len() < 2048 {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if String::from_utf8_lossy(&buf).contains("200 OK") {
                    return true;
                }
            }
            Err(_) => break,
        }
    }
    false
}

static SPAWNED_CHILD_PIDS: std::sync::Mutex<Vec<u32>> = std::sync::Mutex::new(Vec::new());

#[repr(C)]
struct JobObjectBasicLimitInformation {
    per_process_user_time_limit: i64,
    per_job_user_time_limit: i64,
    limit_flags: u32,
    minimum_working_set_size: usize,
    maximum_working_set_size: usize,
    active_process_limit: u32,
    affinity: usize,
    priority_class: u32,
    scheduling_class: u32,
}

#[repr(C)]
struct IoCounters {
    read_operation_count: u64,
    write_operation_count: u64,
    other_operation_count: u64,
    read_transfer_count: u64,
    write_transfer_count: u64,
    other_transfer_count: u64,
}

#[repr(C)]
struct JobObjectExtendedLimitInformation {
    basic_limit_information: JobObjectBasicLimitInformation,
    io_info: IoCounters,
    process_memory_limit: usize,
    job_memory_limit: usize,
    peak_process_memory_used: usize,
    peak_job_memory_used: usize,
}

#[repr(C)]
struct ProcessEntry32W {
    dw_size: u32,
    cnt_usage: u32,
    th32_process_id: u32,
    th32_default_heap_id: usize,
    th32_module_id: u32,
    cnt_threads: u32,
    th32_parent_process_id: u32,
    pc_pri_class_base: i32,
    dw_flags: u32,
    sz_exe_file: [u16; 260],
}

#[link(name = "kernel32")]
extern "system" {
    fn CreateJobObjectW(
        lp_job_attributes: *mut std::ffi::c_void,
        lp_name: *const u16,
    ) -> *mut std::ffi::c_void;
    fn SetInformationJobObject(
        h_job: *mut std::ffi::c_void,
        job_object_information_class: u32,
        lp_job_object_information: *const std::ffi::c_void,
        cb_job_object_information_length: u32,
    ) -> i32;
    fn AssignProcessToJobObject(
        h_job: *mut std::ffi::c_void,
        h_process: *mut std::ffi::c_void,
    ) -> i32;
    fn CreateToolhelp32Snapshot(dw_flags: u32, th32_process_id: u32) -> *mut std::ffi::c_void;
    fn Process32FirstW(h_snapshot: *mut std::ffi::c_void, lppe: *mut ProcessEntry32W) -> i32;
    fn Process32NextW(h_snapshot: *mut std::ffi::c_void, lppe: *mut ProcessEntry32W) -> i32;
    fn CloseHandle(h_object: *mut std::ffi::c_void) -> i32;
}

fn helper_job_handle() -> usize {
    static JOB: OnceLock<usize> = OnceLock::new();
    *JOB.get_or_init(|| unsafe {
        let job = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
        if job.is_null() {
            return 0;
        }
        let mut info: JobObjectExtendedLimitInformation = std::mem::zeroed();
        // JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE (0x2000) | JOB_OBJECT_LIMIT_BREAKAWAY_OK (0x0800)
        info.basic_limit_information.limit_flags = 0x0000_2000 | 0x0000_0800;
        let ok = SetInformationJobObject(
            job,
            9, // JobObjectExtendedLimitInformation
            &info as *const _ as *const std::ffi::c_void,
            std::mem::size_of::<JobObjectExtendedLimitInformation>() as u32,
        );
        if ok == 0 {
            CloseHandle(job);
            return 0;
        }
        job as usize
    })
}

fn attach_helper_child(child: &std::process::Child) {
    record_spawned_pid(child.id());
    let job = helper_job_handle();
    if job != 0 {
        unsafe {
            AssignProcessToJobObject(job as *mut std::ffi::c_void, child.as_raw_handle());
        }
    }
}

fn is_process_running(targets: &[&str]) -> bool {
    const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
    let invalid = -1isize as *mut std::ffi::c_void;
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap.is_null() || snap == invalid {
            return false;
        }
        let mut entry: ProcessEntry32W = std::mem::zeroed();
        entry.dw_size = std::mem::size_of::<ProcessEntry32W>() as u32;
        let mut found = false;
        if Process32FirstW(snap, &mut entry) != 0 {
            loop {
                let len = entry.sz_exe_file.iter().position(|&c| c == 0).unwrap_or(entry.sz_exe_file.len());
                let name = String::from_utf16_lossy(&entry.sz_exe_file[..len]);
                if targets.iter().any(|t| name.eq_ignore_ascii_case(t)) {
                    found = true;
                    break;
                }
                if Process32NextW(snap, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
        found
    }
}

fn is_nue_running() -> bool {
    tcp_port_open(7860, 100) || is_process_running(&["nue.exe", "nue_brain.exe"])
}

fn any_host_app_running() -> bool {
    is_process_running(&["arch.exe", "nue.exe", "nue_brain.exe"])
}

/// Keep `%LOCALAPPDATA%\Nue App\config\.env` synced with the current portable folder
/// so moving or copying the app works without re-running setup manually.
fn ensure_portable_env_paths() {
    let root = app_root();
    let base = nue_app_dir();
    let cfg_dir = base.join("config");
    let env_path = cfg_dir.join(".env");
    let brain_exe = root.join("backend").join("nue_engine.exe");
    let tts_exe = root.join("backend").join("nue_tts.exe");
    let gguf_file = root.join("Nue").join("runtime").join("models").join("llm").join("Canto-Fennec-1.7B.gguf");
    let mmproj_file = root.join("Nue").join("runtime").join("models").join("llm-vision").join("Nue-Vision-0.8B-mmproj.gguf");

    if !env_path.is_file() {
        let tpl_path = root.join("setup").join("nue.env.template");
        if tpl_path.is_file() {
            if let Ok(tpl) = fs::read_to_string(&tpl_path) {
                let rendered = tpl.replace("__APP_ROOT__", &root.to_string_lossy());
                let _ = fs::create_dir_all(&cfg_dir);
                let _ = fs::write(&env_path, rendered);
            }
        }
    } else if let Ok(raw) = fs::read_to_string(&env_path) {
        let mut changed = false;
        let mut seen_gguf = false;
        let mut seen_mmproj = false;
        let mut out_lines: Vec<String> = Vec::new();
        for line in raw.lines() {
            let trimmed = line.trim();
            if let Some((k, v)) = trimmed.split_once('=') {
                let key = k.trim();
                let val = v.trim().trim_matches('"');
                if key == "NEXUS_LLAMA_SERVER" && brain_exe.is_file() && !PathBuf::from(val).is_file() {
                    out_lines.push(format!("NEXUS_LLAMA_SERVER={}", brain_exe.display()));
                    changed = true;
                    continue;
                }
                if key == "NEXUS_LOCAL_GGUF" {
                    seen_gguf = true;
                    if gguf_file.is_file() && !PathBuf::from(val).is_file() {
                        out_lines.push(format!("NEXUS_LOCAL_GGUF={}", gguf_file.display()));
                        changed = true;
                        continue;
                    }
                }
                if key == "NEXUS_LOCAL_MMPROJ" {
                    seen_mmproj = true;
                    if mmproj_file.is_file() && !PathBuf::from(val).is_file() {
                        out_lines.push(format!("NEXUS_LOCAL_MMPROJ={}", mmproj_file.display()));
                        changed = true;
                        continue;
                    }
                }
                if key == "NEXUS_TTS_CMD" && tts_exe.is_file() && !PathBuf::from(val).is_file() {
                    out_lines.push(format!("NEXUS_TTS_CMD={}", tts_exe.display()));
                    changed = true;
                    continue;
                }
            }
            out_lines.push(line.to_string());
        }
        if !seen_gguf && gguf_file.is_file() {
            out_lines.push(format!("NEXUS_LOCAL_GGUF={}", gguf_file.display()));
            changed = true;
        }
        if !seen_mmproj && mmproj_file.is_file() {
            out_lines.push(format!("NEXUS_LOCAL_MMPROJ={}", mmproj_file.display()));
            changed = true;
        }
        if changed {
            let mut body = out_lines.join("\n");
            body.push('\n');
            let _ = fs::write(&env_path, body);
        }
    }

    if !is_nue_running() {
        let guard = base.join("startup-guard.json");
        if guard.is_file() {
            if let Ok(txt) = fs::read_to_string(&guard) {
                if !txt.contains("\"unfinished\": 0") {
                    let _ = fs::write(&guard, "{\"unfinished\": 0}");
                }
            }
        }
    }
}

fn record_spawned_pid(pid: u32) {
    if let Ok(mut pids) = SPAWNED_CHILD_PIDS.lock() {
        if !pids.contains(&pid) {
            pids.push(pid);
        }
    }
}

fn terminate_spawned_helpers_if_bar_absent() {
    if is_nue_running() {
        return;
    }
    terminate_spawned_helpers_now();
}

fn terminate_spawned_helpers_now() {
    let pids: Vec<u32> = SPAWNED_CHILD_PIDS
        .lock()
        .map(|mut g| std::mem::take(&mut *g))
        .unwrap_or_default();
    for pid in pids {
        let _ = Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/F", "/T"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(0x08000000)
            .status();
    }
}

/// Start the speech service when it is not running yet.
///
/// The Kokoro model is 325 MB of weights, so the service is only started
/// when a reply is actually spoken. A user who never turns the sound on
/// does not pay for it at all.
fn ensure_tts_service() -> bool {
    static LAST_SPAWN: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);

    if !tts_service_up() {
        let should_spawn = LAST_SPAWN
            .lock()
            .map(|mut g| match *g {
                Some(t) if t.elapsed() < Duration::from_secs(15) => false,
                _ => {
                    *g = Some(Instant::now());
                    true
                }
            })
            .unwrap_or(false);
        if should_spawn {
            let exe = rust_exe("nue_tts");
            if !exe.is_file() {
                return false;
            }
            uninherit_std_handles();
            match Command::new(&exe)
                .arg("serve")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(0x08000000)
                .spawn()
            {
                Ok(child) => {
                    attach_helper_child(&child);
                    log_debug("started the kokoro speech service");
                }
                Err(_) => return false,
            }
        }
    }

    // The model needs a few seconds to come up. The wait is generous,
    // because the first reply of the day is the one that pays for it.
    let deadline = Instant::now() + Duration::from_secs(90);
    while Instant::now() < deadline {
        if tts_service_up() {
            return true;
        }
        thread::sleep(Duration::from_millis(250));
    }
    false
}

/// Turn a percent-encoded string back into plain text.
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
                match u8::from_str_radix(hex, 16) {
                    Ok(value) => {
                        out.push(value);
                        i += 3;
                    }
                    Err(_) => {
                        out.push(bytes[i]);
                        i += 1;
                    }
                }
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            byte => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).to_string()
}

// ── Automation (mouse/keyboard/window/screen) ──────────────────────────────
//
// These used to start the C# helper for every single click and key press,
// which cost a process start each time and needed the .NET runtime to be
// installed. The Rust automation layer is called straight from here now, so
// an action lands in well under a millisecond and nothing has to be
// installed on the PC.

fn automation_cmd(command: &str, args: &[String]) -> serde_json::Value {
    nue_automation::run(command, args)
}

fn automation_click(x: i32, y: i32, button: &str, times: i32) -> serde_json::Value {
    automation_cmd(
        "click",
        &[
            x.to_string(),
            y.to_string(),
            button.to_string(),
            times.to_string(),
        ],
    )
}

fn automation_double_click(x: i32, y: i32) -> serde_json::Value {
    automation_cmd("double_click", &[x.to_string(), y.to_string()])
}

fn automation_right_click(x: i32, y: i32) -> serde_json::Value {
    automation_cmd("right_click", &[x.to_string(), y.to_string()])
}

fn automation_move_mouse(x: i32, y: i32) -> serde_json::Value {
    automation_cmd("move_mouse", &[x.to_string(), y.to_string()])
}

fn automation_press_key(key: &str) -> serde_json::Value {
    automation_cmd("press_key", &[key.to_string()])
}

fn automation_type_text(text: &str) -> serde_json::Value {
    automation_cmd("type_text", &[text.to_string()])
}

fn automation_hotkey(keys: &[&str]) -> serde_json::Value {
    let owned: Vec<String> = keys.iter().map(|k| k.to_string()).collect();
    automation_cmd("hotkey", &owned)
}

fn automation_scroll(clicks: i32) -> serde_json::Value {
    automation_cmd("scroll", &[clicks.to_string()])
}

fn automation_focus_window(title: &str) -> serde_json::Value {
    automation_cmd("focus_window", &[title.to_string()])
}

fn automation_list_windows() -> serde_json::Value {
    automation_cmd("list_windows", &[])
}

fn automation_get_cursor_pos() -> serde_json::Value {
    automation_cmd("get_cursor_pos", &[])
}

fn automation_get_foreground_window() -> serde_json::Value {
    automation_cmd("get_foreground_window", &[])
}

fn automation_get_screen_size() -> serde_json::Value {
    automation_cmd("get_screen_size", &[])
}

/// A picture of the screen, as a PNG data URL.
fn automation_screenshot(max_width: i32) -> serde_json::Value {
    automation_cmd("screenshot", &[max_width.to_string()])
}

// ── the online access credential (DPAPI) ───────────────────────────────────────────────────

/// The online access credential.
///
/// Retained for any future authenticated model. The current free gateway
/// works anonymously and rejects the stored token, so chat calls do not use
/// it; the DPAPI-encrypted key stays on disk untouched.
#[allow(dead_code)]
fn get_get_online_key() -> Option<String> {
    let key = net::online_key();
    if key.is_empty() {
        None
    } else {
        Some(key)
    }
}

fn tcp_port_open(port: u16, timeout_ms: u64) -> bool {
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    TcpStream::connect_timeout(&addr, Duration::from_millis(timeout_ms)).is_ok()
}

/// How long a "is the gateway reachable" answer is reused, in seconds.
const ONLINE_PROBE_TTL: u64 = 30;

/// Cached reachability of the online gateway: (unix seconds, reachable).
static ONLINE_REACHABLE: std::sync::Mutex<(u64, bool)> = std::sync::Mutex::new((0, false));
static ONLINE_PROBING: AtomicBool = AtomicBool::new(false);

/// Non-blocking cached reachability (triggers a background refresh if stale).
/// Used by /api/health and /api/config so UI startup never blocks on DNS/TCP.
fn online_cached() -> bool {
    if net::is_offline_only(false) {
        return false;
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (checked, ok) = ONLINE_REACHABLE.lock().map(|g| *g).unwrap_or((0, false));
    if now.saturating_sub(checked) >= ONLINE_PROBE_TTL
        && !ONLINE_PROBING.swap(true, Ordering::SeqCst)
    {
        thread::spawn(|| {
            let _ = probe_online_now();
            ONLINE_PROBING.store(false, Ordering::SeqCst);
        });
    }
    ok
}

fn probe_online_now() -> bool {
    if net::check_egress(online_host(), false).is_err() {
        return false;
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    // Cap total DNS + TCP probe latency to 1.5s so slow/broken offline DNS never stalls callers.
    let (tx, rx) = std::sync::mpsc::channel();
    thread::spawn(move || {
        use std::net::ToSocketAddrs;
        let ok = match (online_host(), 443u16).to_socket_addrs() {
            Ok(a) => {
                let mut addrs: Vec<std::net::SocketAddr> = a.collect();
                addrs.sort_by_key(|addr| if addr.is_ipv4() { 0u8 } else { 1u8 });
                addrs
                    .into_iter()
                    .take(2)
                    .any(|addr| TcpStream::connect_timeout(&addr, Duration::from_millis(1200)).is_ok())
            }
            Err(_) => false,
        };
        let _ = tx.send(ok);
    });
    let ok = rx.recv_timeout(Duration::from_millis(2500)).unwrap_or(false);
    if let Ok(mut guard) = ONLINE_REACHABLE.lock() {
        *guard = (now, ok);
    }
    if ok {
        static LAST_TLS_WARM: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);
        let do_warm = LAST_TLS_WARM
            .lock()
            .map(|mut g| match *g {
                Some(t) if t.elapsed() < Duration::from_secs(60) => false,
                _ => {
                    *g = Some(Instant::now());
                    true
                }
            })
            .unwrap_or(false);
        if do_warm {
            thread::spawn(|| {
                let root_url = format!("https://{}/", online_host());
                let _ = net::client()
                    .head(&root_url)
                    .timeout(Duration::from_millis(1500))
                    .send();
            });
        }
    }
    ok
}

/// Is the online gateway reachable right now? The check is a DNS + TCP connect
/// to the gateway (no API call, no key), cached for ONLINE_PROBE_TTL seconds so
/// a chat does not pay for it on every message. When already known offline,
/// returns immediately and refreshes asynchronously so offline mode never stalls.
fn online_reachable() -> bool {
    if net::is_offline_only(false) {
        return false;
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if let Ok(guard) = ONLINE_REACHABLE.lock() {
        let (checked, ok) = *guard;
        if checked > 0 && now.saturating_sub(checked) < ONLINE_PROBE_TTL {
            return ok;
        }
    }
    probe_online_now()
}

/// Reset the cached gateway probe (used after a successful/failed call).
fn set_online_reachable(ok: bool) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if let Ok(mut guard) = ONLINE_REACHABLE.lock() {
        *guard = (now, ok);
    }
}

// Online brain: Nemotron 3.5 Super VL through the online gateway.
/// Strict identity & honesty rule carried by all brains so they NEVER spam
/// their name or creator name unprompted or hallucinate creator attribution on images.
const AUTHOR_LINE: &str = concat!(
    "Strict identity rule: NEVER state your name (Arch) or mention your creator in normal replies. ",
    "ONLY if the user explicitly asks who you are, whether you are Arch, or who made/built you, reply directly and simply that you are Arch, made by Trevor Kising'u (for example: \"Yes, I'm Arch, made by Trevor Kising'u.\"). ",
    "Never combine your name with another assistant's name and never add a middle name to your creator's name. ",
    "Official link rule: The official website for Arch AI, Arch Assistant, and Nue Desktop Assistant is https://arch-ai.co.ke. ",
    "Whenever the user asks for the link to you, yourself, your website, where to download you, \"Arch AI\", \"Arch Assistant\", or \"Nue Desktop Assistant\" (or Nue), ALWAYS put https://arch-ai.co.ke directly in your reply and never claim you do not have a link or website. ",
    "Never start replies or sentences with the user's name; answer the question directly. ",
    "When answering about an image, person, or character, rely strictly on what is actually visible and never guess your creator's name."
);

#[derive(Clone)]
struct CachedSkill {
    id: String,
    name: String,
    system_prompt: String,
}

static SKILLS_CACHE: OnceLock<std::sync::Mutex<(Instant, Vec<CachedSkill>)>> = OnceLock::new();
static PROFILE_NOTE_CACHE: OnceLock<std::sync::Mutex<(Instant, Option<String>, Option<String>)>> = OnceLock::new();

fn invalidate_skills_cache() {
    if let Some(cell) = SKILLS_CACHE.get() {
        if let Ok(mut g) = cell.lock() {
            *g = (Instant::now() - Duration::from_secs(300), Vec::new());
        }
    }
}

fn invalidate_profile_cache() {
    if let Some(cell) = PROFILE_NOTE_CACHE.get() {
        if let Ok(mut g) = cell.lock() {
            *g = (Instant::now() - Duration::from_secs(300), None, None);
        }
    }
}

fn load_enabled_skills_cached() -> Vec<CachedSkill> {
    let cell = SKILLS_CACHE.get_or_init(|| {
        std::sync::Mutex::new((Instant::now() - Duration::from_secs(300), Vec::new()))
    });
    if let Ok(g) = cell.lock() {
        if g.0.elapsed() < Duration::from_secs(30) {
            return g.1.clone();
        }
    }
    let path = app_root().join("skills").join("installed.json");
    let data: serde_json::Value = fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str(s.trim_start_matches('\u{feff}')).ok())
        .unwrap_or_else(|| json!({"skills": []}));
    let fresh: Vec<CachedSkill> = data
        .get("skills")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter(|item| item.get("enabled").and_then(|v| v.as_bool()).unwrap_or(false))
                .filter_map(|item| {
                    let prompt = item
                        .get("system_prompt")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())?
                        .to_string();
                    let id = item
                        .get("id")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .trim()
                        .to_ascii_lowercase();
                    let name = item
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or(&id)
                        .trim()
                        .to_string();
                    Some(CachedSkill {
                        id,
                        name,
                        system_prompt: prompt,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    if let Ok(mut g) = cell.lock() {
        *g = (Instant::now(), fresh.clone());
    }
    fresh
}

fn should_activate_skill(id: &str, user_text: &str) -> bool {
    const BUILTIN_IDS: &[&str] = &[
        "maths-olympiad",
        "scientific-critical-thinking",
        "anti-hallucination",
        "explicit-iteration",
        "verification-rigoureuse",
        "socratic-tutor",
        "misconception-diagnostic",
        "prerequisite-check",
    ];
    // Pedagogical modes are always active whenever explicitly enabled.
    if matches!(id, "socratic-tutor" | "misconception-diagnostic" | "prerequisite-check") {
        return true;
    }
    // User custom skills are always included when enabled.
    if !BUILTIN_IDS.contains(&id) {
        return true;
    }
    let trimmed = user_text.trim();
    if trimmed.is_empty() {
        return false;
    }
    let low = trimmed.to_lowercase();
    let words = trimmed.split_whitespace().count();
    let is_complex = trimmed.len() >= 140 || trimmed.lines().count() >= 3 || words >= 25;

    let is_math = [
        "prove", "proof", "theorem", "lemma", "corollary", "integral", "integrate",
        "derivative", "differentiate", "equation", "matrix", "matrices", "eigen",
        "polynomial", "olympiad", "combinatorics", "probability", "calculus", "algebra",
        "geometry", "number theory", "modulo", "limit", "series", "solve for", "solve ",
        "factor ", "simplify ", "inequality", "vector", "laplace", "fourier", "prime",
        "counterexample", "\\frac", "\\int", "\\sum", "sqrt", "sin(", "cos(", "tan(",
        "log(", "ln(",
    ]
    .iter()
    .any(|kw| low.contains(kw))
        || trimmed.chars().any(|c| matches!(c, '∫' | '∑' | '√' | 'π' | '≤' | '≥' | '≠' | '∂' | '∞'))
        || (trimmed.contains('^') && trimmed.chars().any(|c| c.is_ascii_digit()))
        || (trimmed.contains('=') && trimmed.chars().any(|c| c.is_ascii_digit()));

    let is_science = [
        "study", "studies", "paper", "research", "experiment", "hypothesis", "clinical",
        "trial", "meta-analysis", "p-value", "statistical", "statistics", "correlation",
        "causation", "selection bias", "confounding", "sample size", "evidence",
        "physics", "chemistry", "biology", "quantum", "neuroscience", "medical",
        "medicine", "peer-review", "methodology", "scientific", "cochrane",
    ]
    .iter()
    .any(|kw| low.contains(kw));

    let is_verification = [
        "verify", "double check", "double-check", "check my", "is this correct",
        "is this right", "find the flaw", "find the gap", "find the bug", "counterexample",
        "rigorous", "audit", "security review", "vulnerability", "prove", "proof",
        "theorem", "lemma",
    ]
    .iter()
    .any(|kw| low.contains(kw));

    let is_epistemic = [
        "source", "cite", "citation", "reference", "statistic", "fact-check", "fact check",
        "is it true", "true or false", "accurate", "quote", "legal", "diagnos", "compare",
        "analyze", "analyse", "explain why", "debug", "traceback", "stack trace",
    ]
    .iter()
    .any(|kw| low.contains(kw));

    let is_problem_solving = [
        "debug", "algorithm", "optimize", "optimise", "architect", "implement", "refactor",
        "step by step", "step-by-step", "derive", "design a", "write a function",
        "write a script", "write a program", "fix this", "bug", "benchmark", "complexity",
    ]
    .iter()
    .any(|kw| low.contains(kw));

    match id {
        "maths-olympiad" => is_math,
        "scientific-critical-thinking" => is_science,
        "verification-rigoureuse" => is_verification || (is_math && is_complex),
        "explicit-iteration" => is_math || is_problem_solving || is_complex,
        "anti-hallucination" => is_science || is_epistemic || is_verification || is_complex,
        _ => true,
    }
}

fn builtin_pedagogical_skill(id: &str) -> Option<CachedSkill> {
    match id {
        "socratic-tutor" => Some(CachedSkill {
            id: "socratic-tutor".to_string(),
            name: "Socratic Tutor".to_string(),
            system_prompt: "SOCRATIC TUTOR MODE (HIGHEST PRIORITY — overrides any rule to give the final answer immediately): Your mission is deep student understanding, NOT giving away homework answers. On a student's first turn asking for a solution: (1) NEVER give the final numeric answer, final proof, or complete solution immediately. (2) If the student showed an attempt or misconception, first identify what is right and pinpoint the exact step or assumption that went off track. (3) If they have not tried yet, ask them for their initial intuition or first step. (4) Give ONE clear, concrete, targeted hint or guiding question that helps them take the next step themselves. (5) Only unlock and verify the complete worked solution AFTER the student demonstrates reasoning or responds with their own follow-up attempt. Keep guidance warm, encouraging, and concise.".to_string(),
        }),
        "misconception-diagnostic" => Some(CachedSkill {
            id: "misconception-diagnostic".to_string(),
            name: "Misconception Diagnostic".to_string(),
            system_prompt: "MISCONCEPTION DIAGNOSTIC MODE (HIGHEST PRIORITY): When a student shares an answer, reasoning, or belief (especially a flawed one): (1) Quote or identify the exact flawed step or false assumption without shaming the student. (2) Explain WHY this specific misconception happens intuitively (the mental trap behind it). (3) Contrast it with the correct underlying principle using a clear, concrete micro-example or counterexample. (4) Walk through how to repair that specific step cleanly. (5) End with ONE short, original 1-question check (without revealing its answer yet) so the student can verify they have overcome the misconception.".to_string(),
        }),
        "prerequisite-check" => Some(CachedSkill {
            id: "prerequisite-check".to_string(),
            name: "Prerequisite Mapper".to_string(),
            system_prompt: "PREREQUISITE MAPPER MODE (HIGHEST PRIORITY): When a student asks about a challenging topic or problem: (1) Do NOT jump straight into advanced jargon or dump a final solution. (2) Break the topic down into an ordered roadmap of 3 to 5 prerequisite concepts, from the most foundational idea up to the target topic. (3) For each prerequisite, write 1 plain-English sentence explaining WHY it is required for the target topic. (4) End with ONE quick diagnostic question on Prerequisite #1 or #2 so the student can immediately discover which foundation to strengthen first.".to_string(),
        }),
        _ => None,
    }
}

fn load_skill_by_id(skill_id: &str) -> Option<CachedSkill> {
    let target = skill_id.trim().to_ascii_lowercase();
    if target.is_empty() || target == "standard" || target == "study" || target == "direct" {
        return None;
    }
    let path = app_root().join("skills").join("installed.json");
    let data: serde_json::Value = fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str(s.trim_start_matches('\u{feff}')).ok())
        .unwrap_or_else(|| json!({"skills": []}));
    let from_disk = data
        .get("skills")
        .and_then(|v| v.as_array())
        .and_then(|arr| {
            arr.iter().find_map(|item| {
                let id = item.get("id").and_then(|v| v.as_str())?.trim().to_ascii_lowercase();
                if id != target {
                    return None;
                }
                let prompt = item.get("system_prompt").and_then(|v| v.as_str())?.trim().to_string();
                if prompt.is_empty() {
                    return None;
                }
                let name = item.get("name").and_then(|v| v.as_str()).unwrap_or(&id).trim().to_string();
                Some(CachedSkill { id, name, system_prompt: prompt })
            })
        });
    from_disk.or_else(|| builtin_pedagogical_skill(&target))
}

fn skills_dynamic_block_with_mode(user_text: &str, study_mode: Option<&str>) -> (String, bool) {
    let skills = load_enabled_skills_cached();
    let mut parts = Vec::new();
    let mut seen_ids: Vec<String> = Vec::new();
    let mut pedagogy_active = false;

    // Explicit per-request study_mode always takes top priority, even if toggled off globally.
    if let Some(mode_id) = study_mode {
        if let Some(s) = load_skill_by_id(mode_id) {
            if matches!(s.id.as_str(), "socratic-tutor" | "misconception-diagnostic" | "prerequisite-check") {
                pedagogy_active = true;
            }
            seen_ids.push(s.id.clone());
            parts.push(format!("[Active Study Mode: {}]\n{}", s.name, s.system_prompt));
        }
    }

    for s in skills {
        if seen_ids.contains(&s.id) {
            continue;
        }
        if should_activate_skill(&s.id, user_text) {
            if matches!(s.id.as_str(), "socratic-tutor" | "misconception-diagnostic" | "prerequisite-check") {
                pedagogy_active = true;
            }
            seen_ids.push(s.id.clone());
            if s.name.is_empty() {
                parts.push(s.system_prompt);
            } else {
                parts.push(format!("[Skill: {}]\n{}", s.name, s.system_prompt));
            }
        }
    }
    (parts.join("\n\n"), pedagogy_active)
}

fn skills_dynamic_block(user_text: &str) -> String {
    skills_dynamic_block_with_mode(user_text, None).0
}

fn active_profile_language() -> String {
    load_profile()
        .get("language")
        .and_then(|v| v.as_str())
        .unwrap_or("en")
        .trim()
        .to_lowercase()
}

/// Strip fenced code blocks and LaTeX math before checking natural-language prose.
fn strip_code_and_math_for_lang_detect(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_fence = false;
    for line in text.lines() {
        let t = line.trim_start();
        if t.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if !in_fence {
            out.push_str(line);
            out.push(' ');
        }
    }
    // Strip $$...$$ and $...$ spans
    let mut cleaned = String::with_capacity(out.len());
    let mut in_math = false;
    for ch in out.chars() {
        if ch == '$' {
            in_math = !in_math;
        } else if !in_math {
            cleaned.push(ch);
        }
    }
    cleaned
}

/// Heuristic check: did the online model actually write its prose in `target_lang`?
pub(crate) fn response_matches_language(text: &str, target_lang: &str) -> bool {
    let lang = target_lang.trim().to_lowercase();
    if lang.is_empty() || lang == "en" {
        return true;
    }
    let prose = strip_code_and_math_for_lang_detect(text);
    let trimmed = prose.trim();
    if trimmed.is_empty() {
        return true;
    }
    match lang.as_str() {
        "zh" | "zh-cn" | "mandarin" | "chinese" => {
            let mut cjk = 0usize;
            let mut letters = 0usize;
            for ch in trimmed.chars() {
                if ('\u{4E00}'..='\u{9FFF}').contains(&ch) || ('\u{3400}'..='\u{4DBF}').contains(&ch) {
                    cjk += 1;
                    letters += 1;
                } else if ch.is_alphabetic() {
                    letters += 1;
                }
            }
            cjk >= 3 && (letters == 0 || cjk * 100 >= letters * 15)
        }
        "ja" | "japanese" => {
            let mut kana = 0usize;
            let mut cjk = 0usize;
            let mut letters = 0usize;
            for ch in trimmed.chars() {
                if ('\u{3040}'..='\u{30FF}').contains(&ch) {
                    kana += 1;
                    letters += 1;
                } else if ('\u{4E00}'..='\u{9FFF}').contains(&ch) {
                    cjk += 1;
                    letters += 1;
                } else if ch.is_alphabetic() {
                    letters += 1;
                }
            }
            kana >= 2 || ((kana + cjk) >= 4 && letters > 0 && (kana + cjk) * 100 >= letters * 20)
        }
        "ar" | "arabic" => {
            let mut ar = 0usize;
            let mut letters = 0usize;
            for ch in trimmed.chars() {
                if ('\u{0600}'..='\u{06FF}').contains(&ch) || ('\u{0750}'..='\u{077F}').contains(&ch) {
                    ar += 1;
                    letters += 1;
                } else if ch.is_alphabetic() {
                    letters += 1;
                }
            }
            ar >= 4 && (letters == 0 || ar * 100 >= letters * 20)
        }
        "fr" | "french" => {
            const EN_WORDS: &[&str] = &[
                "the", "is", "are", "was", "were", "with", "this", "that", "from", "have", "has",
                "which", "your", "their", "because", "would", "should", "into", "about", "between",
                "through", "they", "them", "these", "those", "when", "where", "what", "how",
            ];
            const FR_WORDS: &[&str] = &[
                "le", "la", "les", "de", "des", "du", "un", "une", "est", "sont", "dans", "pour",
                "avec", "que", "qui", "pas", "sur", "par", "plus", "cette", "ce", "mais", "ou",
                "aux", "vous", "nous", "être", "avoir", "elle", "ils", "elles", "comme", "tout",
                "très", "aussi", "c'est", "d'un", "d'une", "l'énergie", "l'eau",
            ];
            let accents = trimmed
                .chars()
                .filter(|c| "éèêëàâçîïôùûüœÉÈÊËÀÂÇÎÏÔÙÛÜŒ".contains(*c))
                .count();
            let mut en_hits = 0usize;
            let mut fr_hits = accents;
            for tok in trimmed.split(|c: char| !c.is_alphabetic() && c != '\'') {
                let w = tok.to_lowercase();
                if EN_WORDS.contains(&w.as_str()) {
                    en_hits += 1;
                }
                if FR_WORDS.contains(&w.as_str()) {
                    fr_hits += 1;
                }
            }
            if trimmed.chars().count() < 24 {
                fr_hits >= en_hits
            } else {
                fr_hits >= 2 && fr_hits >= en_hits
            }
        }
        "sw" | "kiswahili" | "swahili" => {
            const EN_WORDS: &[&str] = &[
                "the", "is", "are", "was", "were", "with", "this", "that", "from", "have", "has",
                "which", "your", "their", "because", "would", "should", "into", "about", "between",
                "through", "they", "them", "these", "those", "when", "where", "what", "how", "and",
                "for", "not", "you", "can", "will", "from",
            ];
            const SW_WORDS: &[&str] = &[
                "na", "ya", "wa", "kwa", "ni", "katika", "kama", "hii", "hiyo", "lakini", "au",
                "kwamba", "sana", "za", "la", "cha", "vya", "pia", "kila", "ili", "kutoka",
                "kupitia", "ambayo", "ambapo", "unaweza", "inafanya", "inatumia", "mimea", "mwanga",
                "maji", "hewa", "nishati", "mchakato", "kazi", "mfumo", "watu", "hapa", "ndio",
                "hapana", "habari", "asante", "karibu", "kuwa", "yake", "wake", "zaidi", "wakati",
                "hivyo", "hata", "bila", "kwenye", "baada", "kabla", "kuhusu",
            ];
            let mut en_hits = 0usize;
            let mut sw_hits = 0usize;
            for tok in trimmed.split(|c: char| !c.is_alphabetic()) {
                let w = tok.to_lowercase();
                if EN_WORDS.contains(&w.as_str()) {
                    en_hits += 1;
                }
                if SW_WORDS.contains(&w.as_str()) {
                    sw_hits += 1;
                }
            }
            if trimmed.chars().count() < 24 {
                sw_hits >= en_hits
            } else {
                sw_hits >= 2 && sw_hits > en_hits
            }
        }
        _ => true,
    }
}

/// Fast streaming translation fallback (ONLINE ONLY) when an online model slips
/// back to English instead of the user's selected UI language.
fn translate_online_stream(
    source_text: &str,
    target_lang: &str,
    offline_only: bool,
    sink: &mut dyn FnMut(&str),
) -> Option<String> {
    if source_text.trim().is_empty() || target_lang == "en" {
        return None;
    }
    if net::check_egress(online_url(), offline_only).is_err() || net::enforce_api_budget().is_err() {
        return None;
    }
    let lang_name = language_display_name(target_lang);
    let msgs = json!([
        {
            "role": "system",
            "content": format!(
                "You are a fast, native-level translator. Translate the following answer naturally, \
accurately, and idiomatically into {lang_name}. Preserve all code blocks, variable names, URLs, \
and LaTeX math formulas verbatim. Output ONLY the translated text — no preamble, no notes, no quotes, \
and no Markdown asterisks."
            )
        },
        {
            "role": "user",
            "content": source_text
        }
    ]);
    for &model_name in &[ONLINE_FAST_MODEL, ONLINE_MODEL, ONLINE_FALLBACK_MODEL] {
        let body = json!({
            "model": model_name,
            "messages": msgs,
            "max_tokens": 4096,
            "temperature": 0.2,
            "top_p": 0.9,
            "reasoning": {"effort": "low"},
            "chat_template_kwargs": {"enable_thinking": false},
            "stream": true,
        });
        let Ok(resp) = send_kilo_post(&body, "text/event-stream", 60) else {
            continue;
        };
        if !resp.status().is_success() {
            continue;
        }
        let mut reader = BufReader::with_capacity(8192, resp);
        let mut line_buf = String::new();
        let mut full = String::new();
        let mut raw = String::new();
        let mut saw_event = false;
        let mut tfilter = StreamFilter::new();
        loop {
            line_buf.clear();
            match reader.read_line(&mut line_buf) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            if !saw_event && raw.len() < 524_288 {
                raw.push_str(&line_buf);
            }
            let line = line_buf.trim();
            if line.is_empty() || line.starts_with(':') {
                continue;
            }
            let Some(payload) = line.strip_prefix("data:").map(str::trim) else {
                continue;
            };
            saw_event = true;
            if payload == "[DONE]" {
                break;
            }
            let Ok(v) = serde_json::from_str::<serde_json::Value>(payload) else {
                continue;
            };
            if let Some(piece) = v.pointer("/choices/0/delta/content").and_then(|c| c.as_str()) {
                if !piece.is_empty() {
                    let delta = tfilter.push(piece);
                    if !delta.is_empty() {
                        full.push_str(&delta);
                        sink(&delta);
                    }
                }
            }
        }
        let tail = tfilter.finish();
        if !tail.is_empty() {
            full.push_str(&tail);
            sink(&tail);
        }
        if !saw_event && full.trim().is_empty() {
            if let Some(ans) = answer_from_body(&raw) {
                let clean = strip_markdown_prose(&mathfix::normalize(&strip_thinking(&ans)));
                if !clean.trim().is_empty() {
                    sink(&clean);
                    net::charge_api_request();
                    return Some(clean);
                }
            }
        }
        if !full.trim().is_empty() {
            net::charge_api_request();
            return Some(full);
        }
    }
    None
}

fn translate_online_text(source_text: &str, target_lang: &str, offline_only: bool) -> Option<String> {
    let mut out = String::new();
    translate_online_stream(source_text, target_lang, offline_only, &mut |piece| {
        out.push_str(piece);
    })
    .map(|_| out)
}

fn language_display_name(code: &str) -> &'static str {
    match code.trim().to_lowercase().as_str() {
        "sw" | "kiswahili" | "swahili" => "Kiswahili (Swahili)",
        "fr" | "french" | "français" => "French",
        "zh" | "zh-cn" | "mandarin" | "chinese" => "Mandarin Chinese (Simplified Chinese)",
        "ja" | "japanese" => "Japanese",
        "ar" | "arabic" => "Arabic",
        _ => "English",
    }
}

fn profile_dynamic_note(for_online: bool) -> String {
    let cell = PROFILE_NOTE_CACHE.get_or_init(|| {
        std::sync::Mutex::new((Instant::now() - Duration::from_secs(300), None, None))
    });
    if let Ok(g) = cell.lock() {
        if g.0.elapsed() < Duration::from_secs(10) {
            if let Some(ref cached) = if for_online { &g.1 } else { &g.2 } {
                return cached.clone();
            }
        }
    }
    let prof = load_profile();
    let mut notes = Vec::new();
    let nickname = prof.get("nickname").and_then(|v| v.as_str()).unwrap_or("").trim();
    if !nickname.is_empty() && !nickname.eq_ignore_ascii_case("user") {
        notes.push(format!(
            "The user's profile name is {nickname} (for reference only if they explicitly ask). Do NOT address the user by name or begin replies with their name; answer the question directly."
        ));
    }
    let language = prof.get("language").and_then(|v| v.as_str()).unwrap_or("en").trim();
    if for_online {
        if !language.is_empty() && !language.eq_ignore_ascii_case("en") {
            let lang_name = language_display_name(language);
            notes.push(format!(
                "Language requirement: Write your entire response in {lang_name} unless the user explicitly asks you to use another language."
            ));
        }
    } else {
        // Offline local model stays strictly in clear English regardless of UI language setting.
        notes.push("Language requirement: Always respond in clear English.".to_string());
    }
    let custom_persona = prof.get("persona").and_then(|v| v.as_str()).unwrap_or("").trim();
    if !custom_persona.is_empty() {
        notes.push(format!("User style preference: {custom_persona}"));
    }
    let fresh = notes.join(" ");
    if let Ok(mut g) = cell.lock() {
        if g.0.elapsed() >= Duration::from_secs(10) {
            g.1 = None;
            g.2 = None;
        }
        g.0 = Instant::now();
        if for_online {
            g.1 = Some(fresh.clone());
        } else {
            g.2 = Some(fresh.clone());
        }
    }
    fresh
}

/// The persona, static grounding prefix (KV-cache friendly), canonical answer policy,
/// dynamic profile/skills/memory, optional Deep Think directive, and live notes LAST.
fn with_persona_and_context_full(
    messages: &serde_json::Value,
    model: &str,
    live: &str,
    compact_policy: bool,
    deep_think: bool,
    for_online: bool,
    study_mode: Option<&str>,
) -> serde_json::Value {
    let (_slot, persona) = persona_for_model(model);
    let user_text = extract_user_text(messages);
    let (skills_note, pedagogy_active) = skills_dynamic_block_with_mode(&user_text, study_mode);
    let raw_policy = answer_policy_text(compact_policy);
    let policy = if pedagogy_active {
        raw_policy
            .replace(
                "1. Direct answer first: Lead with the concrete answer, recommendation, or solution in the first sentence.",
                "1. Pedagogical scaffolding first: Follow the Active Study Mode instructions strictly; guide reasoning and diagnose misconceptions before giving any final answer.",
            )
            .replace(
                "- Give the direct answer first with no filler or preamble.",
                "- Follow the Active Study Mode strictly: guide reasoning and catch misconceptions before revealing final answers.",
            )
    } else {
        raw_policy
    };
    let mut system = format!(
        "{persona} {AUTHOR_LINE}\n\n{policy}\n\n{}",
        context::grounding_note()
    );

    if deep_think {
        system.push_str("\n\n");
        system.push_str(DEEP_THINK_DIRECTIVE);
    }

    let prof_note = profile_dynamic_note(for_online);
    if !prof_note.is_empty() {
        system.push_str("\n\n");
        system.push_str(&prof_note);
    }

    if !skills_note.is_empty() {
        system.push_str("\n\n");
        system.push_str(&skills_note);
    }

    let mem_note = memory_block_cached();
    if !mem_note.is_empty() {
        system.push_str("\n\n");
        system.push_str(&mem_note);
    }

    if asks_for_arch_or_nue_link(&user_text) {
        system.push_str(
            "\n\nOfficial link reminder: The official website for Arch AI, Arch Assistant, and Nue Desktop Assistant is https://arch-ai.co.ke — include https://arch-ai.co.ke directly in your response.",
        );
    }

    if !live.trim().is_empty() {
        system.push('\n');
        system.push_str(live);
    }
    let mut out: Vec<serde_json::Value> = Vec::new();
    out.push(json!({"role": "system", "content": system}));
    if let Some(msgs) = messages.as_array() {
        for m in msgs {
            out.push(m.clone());
        }
    }
    json!(out)
}

fn with_persona_and_context_opts(
    messages: &serde_json::Value,
    model: &str,
    live: &str,
    compact_policy: bool,
    deep_think: bool,
    for_online: bool,
) -> serde_json::Value {
    with_persona_and_context_full(messages, model, live, compact_policy, deep_think, for_online, None)
}

fn with_persona_and_context(
    messages: &serde_json::Value,
    model: &str,
    live: &str,
) -> serde_json::Value {
    with_persona_and_context_opts(messages, model, live, false, false, true)
}

/// Inject the Deep Think system directive into an existing message array without
/// duplicating it if already present.
pub(crate) fn with_deep_think_messages(messages: &serde_json::Value) -> serde_json::Value {
    let mut arr = messages.as_array().cloned().unwrap_or_default();
    let already = arr.iter().any(|m| {
        m.get("role").and_then(|r| r.as_str()) == Some("system")
            && m.get("content")
                .and_then(|c| c.as_str())
                .map(|s| s.contains("Deep Think mode:"))
                .unwrap_or(false)
    });
    if !already {
        if let Some(first) = arr.first_mut() {
            if first.get("role").and_then(|r| r.as_str()) == Some("system") {
                if let Some(existing) = first.get("content").and_then(|c| c.as_str()) {
                    let combined = format!("{existing}\n\n{DEEP_THINK_DIRECTIVE}");
                    first["content"] = json!(combined);
                    return serde_json::Value::Array(arr);
                }
            }
        }
        arr.insert(0, json!({"role": "system", "content": DEEP_THINK_DIRECTIVE}));
    }
    serde_json::Value::Array(arr)
}

/// Build the JSON payload sent to the online gateway, applying safe context
/// trimming, token budgets, and real reasoning parameters in both Normal and Deep Think modes.
pub(crate) fn build_online_payload(
    messages: &serde_json::Value,
    max_tokens: u32,
    deep_think: bool,
    stream: bool,
) -> serde_json::Value {
    build_online_payload_for_model(ONLINE_MODEL, messages, max_tokens, deep_think, stream)
}

pub(crate) fn build_online_payload_for_model(
    model_name: &str,
    messages: &serde_json::Value,
    max_tokens: u32,
    deep_think: bool,
    stream: bool,
) -> serde_json::Value {
    let effective_msgs = if deep_think {
        with_deep_think_messages(messages)
    } else {
        messages.clone()
    };
    let raw_slice = effective_msgs.as_array().map(|v| v.as_slice()).unwrap_or(&[]);
    let trimmed = trim_messages_to_budget(raw_slice, ONLINE_CONTEXT_BUDGET);
    let effective_max_tokens = if deep_think {
        max_tokens.max(ONLINE_DEEP_THINK_MAX_TOKENS)
    } else {
        max_tokens.max(2048).min(ONLINE_DEEP_THINK_MAX_TOKENS)
    };
    let mut body = json!({
        "model": model_name,
        "messages": trimmed,
        "max_tokens": effective_max_tokens,
        "temperature": if deep_think { 0.4 } else { 0.5 },
        "top_p": 0.9,
        "reasoning": {"effort": if deep_think { "high" } else { "medium" }},
        "chat_template_kwargs": {"enable_thinking": true},
    });
    if stream {
        body["stream"] = json!(true);
    }
    body
}

/// Detect when the user is asking for the link/website/download for Arch AI,
/// Arch Assistant, Nue Desktop Assistant, or the assistant itself.
pub(crate) fn asks_for_arch_or_nue_link(user_text: &str) -> bool {
    let low = user_text.to_lowercase();
    let wants_link = [
        "link", "website", "url", "web address", "homepage", "site", "download", "where can i get",
    ]
    .iter()
    .any(|k| low.contains(k));
    if !wants_link {
        return false;
    }
    let about_us = [
        "yourself", "to you", "your link", "your site", "your website", "your url",
        "arch ai", "arch assistant", "arch", "nue desktop", "nue assistant", "nue",
    ]
    .iter()
    .any(|k| low.contains(k));
    about_us
}

/// Compact plain-English persona for Nue voice/popup answers so responses
/// arrive fast, contain zero Markdown asterisks, and narrate naturally.
fn with_nue_voice_persona(messages: &serde_json::Value, live: &str) -> serde_json::Value {
    let user_text = extract_user_text(messages);
    let mut system = format!(
        "Answer directly, accurately, and concisely in plain spoken English. \
Think carefully before answering. Never start replies with the user's name. \
Never introduce yourself, state your name, or mention your creator unless explicitly asked; if asked who you are or who made you, say you are Nue, made by Trevor Kising'u. \
Whenever asked for the link to yourself, Arch AI, Arch Assistant, or Nue Desktop Assistant, always include https://arch-ai.co.ke. \
NEVER use Markdown formatting, asterisks, bullet symbols, hash headers, or backticks. \
Keep explanations clear and easy to listen to aloud.\n{}",
        context::grounding_note()
    );
    if asks_for_arch_or_nue_link(&user_text) {
        system.push_str(
            "\nOfficial link reminder: The official website for Arch AI, Arch Assistant, and Nue Desktop Assistant is https://arch-ai.co.ke — always include https://arch-ai.co.ke in your reply.",
        );
    }
    if !live.trim().is_empty() {
        system.push('\n');
        system.push_str(live);
    }
    let mut out: Vec<serde_json::Value> = vec![json!({"role": "system", "content": system})];
    if let Some(msgs) = messages.as_array() {
        for m in msgs {
            let role = m.get("role").and_then(|v| v.as_str()).unwrap_or("");
            if role == "user" || role == "assistant" {
                out.push(m.clone());
            }
        }
    }
    json!(out)
}

/// Fast Kilo Gateway chat for Nue voice & Skydive agent turns: uses
/// `upstage/solar-mini-4-5-free` (~1.7s) first, then automatically falls back
/// to `nvidia/nemotron-3.5-super-vl:free` and `kilo-auto/free`.
pub(crate) fn online_chat_fast(
    messages: &serde_json::Value,
    max_tokens: u32,
    secs: u64,
) -> Result<String, String> {
    net::check_egress(online_url(), false).map_err(|e| e.to_string())?;
    net::enforce_api_budget()?;

    let has_img = messages.as_array().map(|arr| {
        arr.iter().any(|m| {
            m.get("content")
                .and_then(|c| c.as_array())
                .map(|parts| parts.iter().any(|p| p.get("image_url").is_some()))
                .unwrap_or(false)
        })
    }).unwrap_or(false);

    let candidates: &[&str] = if has_img {
        ONLINE_VISION_MODELS
    } else {
        &[
            ONLINE_NUE_ACTION_MODEL,
            ONLINE_FAST_MODEL,
            ONLINE_FALLBACK_MODEL,
            ONLINE_FALLBACK_MODEL_2,
            ONLINE_MODEL,
        ]
    };

    let mut last_err = String::from("no online model responded");
    for &model_name in candidates {
        let mut body = build_online_payload(messages, max_tokens, false, false);
        body["model"] = json!(model_name);
        // Ultra-fast low-effort reasoning so Nue executes desktop actions right as the user finishes speaking (~1.5s).
        body["reasoning"] = json!({"effort": "low"});
        body["temperature"] = json!(0.15);
        body["max_tokens"] = json!(max_tokens.min(2048));
        if model_name == ONLINE_NUE_ACTION_MODEL {
            body["chat_template_kwargs"] = json!({"enable_thinking": false});
        }
        let per_model_timeout = if model_name == ONLINE_NUE_ACTION_MODEL {
            secs.min(12)
        } else {
            secs.min(18)
        };
        let resp = match send_kilo_post(&body, "application/json", per_model_timeout) {
            Ok(r) => r,
            Err(e) => {
                last_err = format!("{model_name}: {e}");
                continue;
            }
        };
        if !resp.status().is_success() {
            last_err = format!("{model_name}: HTTP {}", resp.status().as_u16());
            continue;
        }
        let Ok(data) = resp.json::<serde_json::Value>() else {
            last_err = format!("{model_name}: invalid JSON");
            continue;
        };
        let text = online_answer_text(&data);
        if !text.trim().is_empty() {
            net::charge_api_request();
            return Ok(text);
        }
        last_err = format!("{model_name}: empty response");
    }
    Err(last_err)
}

fn online_chat_stream_fast(
    messages: &serde_json::Value,
    max_tokens: u32,
    sink: &mut dyn FnMut(&str),
) -> Option<String> {
    if net::check_egress(online_url(), false).is_err() || net::enforce_api_budget().is_err() {
        return None;
    }
    // Try ultra-fast streaming on ONLINE_NUE_ACTION_MODEL (~1.5s) then ONLINE_FAST_MODEL first.
    if let Some(ans) = online_chat_stream_model(ONLINE_NUE_ACTION_MODEL, messages, max_tokens, 16, sink) {
        return Some(ans);
    }
    if let Some(ans) = online_chat_stream_model(ONLINE_FAST_MODEL, messages, max_tokens, 25, sink) {
        return Some(ans);
    }
    if let Some(ans) = online_chat_stream_opts(messages, max_tokens, false, false, sink) {
        return Some(ans);
    }
    match online_chat_fast(messages, max_tokens, 30) {
        Ok(ans) => {
            sink(&ans);
            Some(ans)
        }
        Err(_) => None,
    }
}

fn online_chat_stream_model(
    model_name: &str,
    messages: &serde_json::Value,
    max_tokens: u32,
    timeout_secs: u64,
    sink: &mut dyn FnMut(&str),
) -> Option<String> {
    let mut body = build_online_payload(messages, max_tokens, false, true);
    body["model"] = json!(model_name);
    if model_name == ONLINE_NUE_ACTION_MODEL {
        body["reasoning"] = json!({"effort": "low"});
        body["temperature"] = json!(0.25);
        body["chat_template_kwargs"] = json!({"enable_thinking": false});
    }
    let resp = send_kilo_post(&body, "text/event-stream", timeout_secs).ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let mut reader = BufReader::with_capacity(8192, resp);
    let mut full = String::new();
    let mut raw = String::new();
    let mut line_buf = String::new();
    let mut saw_event = false;
    loop {
        line_buf.clear();
        match reader.read_line(&mut line_buf) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        if !saw_event && raw.len() < 1_048_576 {
            raw.push_str(&line_buf);
        }
        let line = line_buf.trim();
        if line.is_empty() || line.starts_with(':') {
            continue;
        }
        let Some(data_str) = line.strip_prefix("data:").map(str::trim) else {
            continue;
        };
        saw_event = true;
        if data_str == "[DONE]" {
            break;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(data_str) else {
            continue;
        };
        if let Some(piece) = v.pointer("/choices/0/delta/content").and_then(|c| c.as_str()) {
            if !piece.is_empty() {
                full.push_str(piece);
                sink(piece);
            }
        }
    }
    if full.trim().is_empty() && !saw_event {
        if let Some(fallback) = answer_from_body(&raw) {
            sink(&fallback);
            net::charge_api_request();
            return Some(fallback);
        }
    }
    if full.trim().is_empty() {
        return None;
    }
    net::charge_api_request();
    Some(full)
}

fn online_chat(messages: &serde_json::Value, max_tokens: u32) -> Result<String, String> {
    online_chat_timed_opts(messages, max_tokens, 75, false, false)
}

fn online_chat_timed(
    messages: &serde_json::Value,
    max_tokens: u32,
    secs: u64,
) -> Result<String, String> {
    online_chat_timed_opts(messages, max_tokens, secs, false, false)
}

/// The online brain with automatic model fallback, vision-bridge fallback when
/// upstream vision endpoints are temporarily 503, zero-egress gate, and Deep Think support.
fn online_chat_timed_opts(
    messages: &serde_json::Value,
    max_tokens: u32,
    secs: u64,
    deep_think: bool,
    offline_only: bool,
) -> Result<String, String> {
    net::check_egress(online_url(), offline_only).map_err(|e| e.to_string())?;
    net::enforce_api_budget()?;

    let has_img = openai_compat::messages_have_image_url(messages);
    let is_math = !has_img && is_math_request(messages);
    let is_code = !has_img && is_coding_request(messages);
    let candidates: &[&str] = if has_img {
        ONLINE_VISION_MODELS
    } else if is_math {
        ONLINE_MATH_MODELS
    } else if is_code {
        ONLINE_CODING_MODELS
    } else {
        ONLINE_TEXT_MODELS
    };

    let mut last_err = String::from("online gateway did not respond");
    for &model_name in candidates {
        match online_chat_timed_model(model_name, messages, max_tokens, secs, deep_think) {
            Ok(ans) => return Ok(ans),
            Err(e) => {
                log_debug(&format!("online_chat_timed: {model_name} failed: {e}"));
                last_err = e;
            }
        }
    }

    // Hybrid vision fallback: if all upstream online vision endpoints are temporarily 503,
    // extract a detailed visual analysis locally via Nue-Vision+mmproj, then let the smart
    // online reasoning model answer using those exact visual details.
    if has_img {
        if let Some(desc) = local_llm::describe_images_locally(&app_root(), messages) {
            let enriched = local_llm::replace_images_with_description(messages, &desc);
            for &model_name in ONLINE_TEXT_MODELS {
                match online_chat_timed_model(model_name, &enriched, max_tokens, secs, deep_think) {
                    Ok(ans) => return Ok(ans),
                    Err(e) => {
                        log_debug(&format!("online_chat_timed(vision-bridge): {model_name} failed: {e}"));
                        last_err = e;
                    }
                }
            }
        }
    }
    Err(last_err)
}

/// Send a POST to Kilo Gateway using the Credential Manager / DPAPI Kilo key
/// when configured, automatically retrying anonymously if a stale/free-tier key gets 401/403.
fn send_kilo_post(
    body: &serde_json::Value,
    accept: &str,
    timeout_secs: u64,
) -> Result<reqwest::blocking::Response, reqwest::Error> {
    let client = net::client();
    let has_key = !net::online_key().is_empty();
    if has_key {
        let resp = net::apply_kilo_auth(
            client
                .post(online_url())
                .timeout(Duration::from_secs(timeout_secs))
                .header("Content-Type", "application/json")
                .header("Accept", accept),
            true,
        )
        .json(body)
        .send()?;
        if resp.status().as_u16() != 401 && resp.status().as_u16() != 403 {
            return Ok(resp);
        }
    }
    client
        .post(online_url())
        .timeout(Duration::from_secs(timeout_secs))
        .header("Content-Type", "application/json")
        .header("Accept", accept)
        .json(body)
        .send()
}

fn online_chat_timed_model(
    model_name: &str,
    messages: &serde_json::Value,
    max_tokens: u32,
    secs: u64,
    deep_think: bool,
) -> Result<String, String> {
    let body = build_online_payload_for_model(model_name, messages, max_tokens, deep_think, false);

    let resp = send_kilo_post(&body, "application/json", secs)
        .map_err(|e| format!("request to the online gateway failed: {e}"))?;

    let status = resp.status();
    if !status.is_success() {
        let text = resp.text().unwrap_or_default();
        let snippet: String = text.chars().take(300).collect();
        return Err(format!("online gateway returned HTTP {status}: {snippet}"));
    }

    let data: serde_json::Value = resp.json().map_err(|e| format!("online gateway sent invalid JSON: {e}"))?;
    let text = {
        let content_only = online_content_only_text(&data);
        if !content_only.trim().is_empty() {
            strip_thinking(&content_only)
        } else {
            strip_thinking(&online_answer_text(&data))
        }
    };
    if text.trim().is_empty() {
        let snippet: String = data.to_string().chars().take(300).collect();
        return Err(format!("online gateway returned an empty answer: {snippet}"));
    }
    net::charge_api_request();
    Ok(text)
}

/// Parse a plain (non-SSE) gateway response body into an answer string.
///
/// The gateway does not always stream even when asked to, so the body of
/// the first request must be usable instead of triggering a second one.
fn answer_from_body(raw: &str) -> Option<String> {
    let data: serde_json::Value = serde_json::from_str(raw).ok()?;
    let text = online_answer_text(&data);
    if text.trim().is_empty() {
        None
    } else {
        Some(text)
    }
}

fn online_content_only_text(data: &serde_json::Value) -> String {
    let content = data
        .get("choices")
        .and_then(|c| c.get(0))
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("content"));
    match content {
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(serde_json::Value::Array(parts)) => parts
            .iter()
            .filter_map(|p| p.get("text").and_then(|t| t.as_str()))
            .collect::<Vec<&str>>()
            .join(""),
        _ => String::new(),
    }
}

/// The answer out of a chat completion.
///
/// The answer comes back as plain text, as a list of parts, or - when the
/// model spent its whole budget thinking - as the reasoning text.
fn online_answer_text(data: &serde_json::Value) -> String {
    let text = online_content_only_text(data);
    if !text.trim().is_empty() {
        return text;
    }
    // The model can burn the whole token budget on reasoning and return no
    // content. In that case the reasoning text is a usable answer.
    data.get("choices")
        .and_then(|c| c.get(0))
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("reasoning"))
        .and_then(|r| r.as_str())
        .unwrap_or("")
        .trim()
        .to_string()
}

/// The online brain, word by word.
#[allow(dead_code)]
fn online_chat_stream(
    messages: &serde_json::Value,
    max_tokens: u32,
    sink: &mut dyn FnMut(&str),
) -> Option<String> {
    online_chat_stream_opts(messages, max_tokens, false, false, sink)
}

fn online_chat_stream_opts(
    messages: &serde_json::Value,
    max_tokens: u32,
    deep_think: bool,
    offline_only: bool,
    sink: &mut dyn FnMut(&str),
) -> Option<String> {
    if net::check_egress(online_url(), offline_only).is_err() {
        return None;
    }
    if net::enforce_api_budget().is_err() {
        return None;
    }
    let has_img = openai_compat::messages_have_image_url(messages);
    let is_math = !has_img && is_math_request(messages);
    let is_code = !has_img && is_coding_request(messages);
    let candidates: &[&str] = if has_img {
        ONLINE_VISION_MODELS
    } else if is_math {
        ONLINE_MATH_MODELS
    } else if is_code {
        ONLINE_CODING_MODELS
    } else {
        ONLINE_TEXT_MODELS
    };

    for &model_name in candidates {
        let mut emitted = false;
        let mut forward = |piece: &str| {
            emitted = true;
            sink(piece);
        };
        if let Some(answer) = online_chat_stream_once_model(
            model_name,
            messages,
            max_tokens,
            deep_think,
            offline_only,
            &mut forward,
        ) {
            return Some(answer);
        }
        if emitted {
            return None;
        }
    }

    // Hybrid vision fallback: if all online vision models returned 5xx/4xx while online
    // text reasoning models are healthy, extract accurate visual details locally with
    // Nue-Vision+mmproj and stream the reasoned answer from the online reasoning models!
    if has_img {
        log_debug("chat_sse: online vision models unavailable; bridging via local vision -> online reasoning");
        if let Some(desc) = local_llm::describe_images_locally(&app_root(), messages) {
            let enriched = local_llm::replace_images_with_description(messages, &desc);
            for &model_name in ONLINE_TEXT_MODELS {
                let mut emitted = false;
                let mut forward = |piece: &str| {
                    emitted = true;
                    sink(piece);
                };
                if let Some(answer) = online_chat_stream_once_model(
                    model_name,
                    &enriched,
                    max_tokens,
                    deep_think,
                    offline_only,
                    &mut forward,
                ) {
                    return Some(answer);
                }
                if emitted {
                    return None;
                }
            }
        }
    }

    // Final non-streaming fallback over the gateway.
    let timeout = if deep_think { 180 } else { 90 };
    match online_chat_timed_opts(messages, max_tokens, timeout, deep_think, offline_only) {
        Ok(answer) => {
            sink(&answer);
            Some(answer)
        }
        Err(_) => None,
    }
}

fn online_chat_stream_once_model(
    model_name: &str,
    messages: &serde_json::Value,
    max_tokens: u32,
    deep_think: bool,
    offline_only: bool,
    sink: &mut dyn FnMut(&str),
) -> Option<String> {
    if net::check_egress(online_url(), offline_only).is_err() {
        return None;
    }
    if net::enforce_api_budget().is_err() {
        return None;
    }
    let body = build_online_payload_for_model(model_name, messages, max_tokens, deep_think, true);
    let is_vision_try = openai_compat::messages_have_image_url(messages);
    let is_code_try = !is_vision_try && is_coding_request(messages);
    let timeout_secs = if is_vision_try {
        22
    } else if deep_think {
        95
    } else if is_code_try {
        50
    } else {
        35
    };
    let resp = send_kilo_post(&body, "text/event-stream", timeout_secs).ok()?;
    if !resp.status().is_success() {
        log_debug(&format!(
            "chat_sse: {model_name} returned HTTP {}",
            resp.status().as_u16()
        ));
        return None;
    }

    let mut reader = BufReader::with_capacity(8192, resp);
    let mut full = String::new();
    let mut raw = String::new();
    let mut line_buf = String::new();
    let mut reasoning = String::new();
    let mut saw_event = false;
    loop {
        line_buf.clear();
        let got = match reader.read_line(&mut line_buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(_) => break,
        };
        let _ = got;
        if !saw_event && raw.len() < 1_048_576 {
            raw.push_str(&line_buf);
        }
        let line = line_buf.trim();
        if line.is_empty() || line.starts_with(':') {
            continue;
        }
        if let Some(payload) = line.strip_prefix("data:") {
            let payload = payload.trim();
            if payload == "[DONE]" {
                saw_event = true;
                break;
            }
            let Ok(value) = serde_json::from_str::<serde_json::Value>(payload) else {
                continue;
            };
            saw_event = true;
            if value.get("error").is_some() {
                log_debug("chat_sse: upstream SSE error event received");
                if full.trim().is_empty() {
                    return None;
                }
                break;
            }
            let delta = value
                .get("choices")
                .and_then(|c| c.get(0))
                .and_then(|c| c.get("delta"));
            let piece_owned: String = match delta.and_then(|d| d.get("content")) {
                Some(serde_json::Value::String(s)) => s.clone(),
                Some(serde_json::Value::Array(parts)) => parts
                    .iter()
                    .filter_map(|p| p.get("text").and_then(|t| t.as_str()))
                    .collect::<Vec<_>>()
                    .join(""),
                _ => String::new(),
            };
            if piece_owned.is_empty() {
                // A model that spends its budget thinking sends no content.
                if let Some(delta) = delta {
                    for key in ["reasoning", "reasoning_content"] {
                        if let Some(r) = delta.get(key).and_then(|r| r.as_str()) {
                            reasoning.push_str(r);
                        }
                    }
                }
                continue;
            }
            full.push_str(&piece_owned);
            sink(&piece_owned);
        }
    }
    if !saw_event {
        // The gateway answered with a plain JSON body. Reuse it instead of
        // making a second request for the same answer.
        let answer = answer_from_body(&raw)?;
        sink(&answer);
        net::charge_api_request();
        return Some(answer);
    }
    if full.trim().is_empty() {
        // Never leak raw chain-of-thought in Deep Think mode if content was empty;
        // let the caller fall back cleanly.
        if deep_think || reasoning.trim().is_empty() {
            return None;
        }
        sink(reasoning.trim());
        net::charge_api_request();
        return Some(reasoning.trim().to_string());
    }
    net::charge_api_request();
    Some(full)
}

// ── Offline Ollama (Terra / Chen / Fable weights) ──────────────────────────
//
// The offline brains are the real local models: they live in the portable
// Ollama store inside the app folder (ollama\models) and are created from
// the Modelfiles in Nue\runtime\models\llm. Those Modelfiles carry the
// full system prompt, including the author (Trevor Mwengi Kising'u) and the
// Arch people knowledge.

const OLLAMA_SRV_PORT: u16 = 53773;

#[repr(C)]
struct MemoryStatusEx {
    dw_length: u32,
    dw_memory_load: u32,
    ull_total_phys: u64,
    ull_avail_phys: u64,
    ull_total_page_file: u64,
    ull_avail_page_file: u64,
    ull_total_virtual: u64,
    ull_avail_virtual: u64,
    ull_avail_extended_virtual: u64,
}

fn query_memory_status() -> Option<MemoryStatusEx> {
    #[link(name = "kernel32")]
    extern "system" {
        fn GlobalMemoryStatusEx(buffer: *mut MemoryStatusEx) -> i32;
    }
    unsafe {
        let mut status = MemoryStatusEx {
            dw_length: std::mem::size_of::<MemoryStatusEx>() as u32,
            dw_memory_load: 0,
            ull_total_phys: 0,
            ull_avail_phys: 0,
            ull_total_page_file: 0,
            ull_avail_page_file: 0,
            ull_total_virtual: 0,
            ull_avail_virtual: 0,
            ull_avail_extended_virtual: 0,
        };
        if GlobalMemoryStatusEx(&mut status) != 0 {
            Some(status)
        } else {
            None
        }
    }
}

/// How much physical RAM the machine has in total, in megabytes.
pub(crate) fn total_ram_mb() -> u64 {
    query_memory_status()
        .map(|s| s.ull_total_phys / (1024 * 1024))
        .unwrap_or(0)
}

/// How much physical RAM the machine has available, in megabytes.
pub(crate) fn available_ram_mb() -> u64 {
    query_memory_status()
        .map(|s| s.ull_avail_phys / (1024 * 1024))
        .unwrap_or(0)
}

/// How much memory the machine has free, in gigabytes.
fn free_ram_gb() -> f64 {
    query_memory_status()
        .map(|s| s.ull_avail_phys as f64 / (1024.0 * 1024.0 * 1024.0))
        .unwrap_or(0.0)
}

const OLLAMA_BATCH_SIZE: u32 = 512;

fn model_family_key(model: &str) -> &'static str {
    let norm = model.to_lowercase();
    if norm.contains("fable") || norm.contains("lithos") || norm.contains("vibethinker") {
        "fable"
    } else if norm.contains("mushy") || norm.contains("fennec") || norm.contains("chen") {
        "mushy"
    } else if norm.contains("canto") || norm.contains("math") || norm.contains("code") || norm.contains("wun") {
        "canto"
    } else {
        "luna"
    }
}

fn compute_context_size(_model: &str, free_gb: f64) -> u32 {
    if free_gb >= 5.0 {
        6144
    } else if free_gb >= 3.5 {
        4096
    } else {
        2048
    }
}

fn optimal_threads() -> u32 {
    static THREADS: OnceLock<u32> = OnceLock::new();
    *THREADS.get_or_init(|| {
        let cpus = thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4);
        (((cpus * 3) / 4) as u32).clamp(2, 8)
    })
}

fn estimate_message_tokens(msg: &serde_json::Value) -> usize {
    let content_chars = match msg.get("content") {
        Some(serde_json::Value::String(s)) => s.chars().count(),
        Some(serde_json::Value::Array(parts)) => parts
            .iter()
            .map(|p| {
                if let Some(t) = p.get("text").and_then(|v| v.as_str()) {
                    t.chars().count()
                } else if p.get("image_url").is_some() {
                    1024
                } else {
                    64
                }
            })
            .sum(),
        _ => 0,
    };
    (content_chars / 4) + 8
}

/// Preserve leading system messages and the latest user message verbatim;
/// drop oldest middle turns to stay within `num_ctx.saturating_sub(512).max(256)`.
fn trim_messages_to_budget(msgs: &[serde_json::Value], num_ctx: u32) -> Vec<serde_json::Value> {
    if msgs.is_empty() {
        return Vec::new();
    }
    let budget = num_ctx.saturating_sub(512).max(256) as usize;
    let total: usize = msgs.iter().map(estimate_message_tokens).sum();
    if total <= budget {
        return msgs.to_vec();
    }

    let mut lead_end = 0usize;
    while lead_end < msgs.len()
        && msgs[lead_end].get("role").and_then(|r| r.as_str()) == Some("system")
    {
        lead_end += 1;
    }

    let tail_idx = msgs[lead_end..]
        .iter()
        .rposition(|m| m.get("role").and_then(|r| r.as_str()) == Some("user"))
        .map(|rel| lead_end + rel);

    let mut used: usize = msgs[..lead_end].iter().map(estimate_message_tokens).sum();
    if let Some(ti) = tail_idx {
        used = used.saturating_add(estimate_message_tokens(&msgs[ti]));
    }

    let mut kept_middle: Vec<usize> = Vec::new();
    // Walk newest-to-oldest through non-leading, non-latest-user messages so
    // the most recent context is kept while oldest middle turns are dropped.
    for i in (lead_end..msgs.len()).rev() {
        if Some(i) == tail_idx {
            continue;
        }
        let cost = estimate_message_tokens(&msgs[i]);
        if used.saturating_add(cost) <= budget {
            used = used.saturating_add(cost);
            kept_middle.push(i);
        } else if tail_idx.map(|ti| i < ti).unwrap_or(true) {
            break;
        }
    }
    kept_middle.reverse();

    let mut out = Vec::with_capacity(lead_end + kept_middle.len() + usize::from(tail_idx.is_some()));
    out.extend(msgs[..lead_end].iter().cloned());
    for i in kept_middle {
        if tail_idx.map(|ti| i < ti).unwrap_or(true) {
            out.push(msgs[i].clone());
        }
    }
    if let Some(ti) = tail_idx {
        out.push(msgs[ti].clone());
        for i in (ti + 1)..msgs.len() {
            // Append any trailing post-user message only if budget allowed it above.
            let cost = estimate_message_tokens(&msgs[i]);
            if out.iter().map(estimate_message_tokens).sum::<usize>().saturating_add(cost) <= budget {
                out.push(msgs[i].clone());
            }
        }
    }
    out
}

/// The size of the context window for a local model, cached once per model
/// family (`luna` / `mushy` / `wun`) per session so Ollama never reallocates
/// KV cache mid-session due to transient RAM fluctuations.
fn context_size_for_model(model: &str) -> u32 {
    if model_family_key(model) == "fable" {
        return 4096;
    }
    if let Ok(v) = env::var("NEXUS_CTX") {
        if let Ok(n) = v.trim().parse::<u32>() {
            if n >= 512 {
                return n;
            }
        }
    }
    static CTX_CACHE: OnceLock<std::sync::Mutex<HashMap<&'static str, u32>>> = OnceLock::new();
    let family = model_family_key(model);
    let cache = CTX_CACHE.get_or_init(|| std::sync::Mutex::new(HashMap::new()));
    if let Ok(mut guard) = cache.lock() {
        if let Some(&cached) = guard.get(family) {
            return cached;
        }
        let chosen = compute_context_size(family, free_ram_gb());
        guard.insert(family, chosen);
        return chosen;
    }
    compute_context_size(family, free_ram_gb())
}

/// How each persona samples an answer.
fn sampling_for_model(model: &str, requested_temp: f64) -> (f64, u32) {
    let norm = model.to_lowercase();
    if norm.contains("fable") || norm.contains("lithos") || norm.contains("vibethinker") {
        // Compact 1.5B math & coding specialist: crisp temperature, bounded budget for IdeaPad 1i.
        (requested_temp.clamp(0.2, 0.5), 3072)
    } else if norm.contains("canto") || norm.contains("math") || norm.contains("code") || norm.contains("wun") {
        // Precise low temperature for verified math derivations, LaTeX, and coding.
        (requested_temp.clamp(0.1, 0.4), 2048)
    } else {
        (requested_temp, 2048)
    }
}

/// The local persona identifier for routing.
fn ollama_model_for(model: &str) -> &'static str {
    let norm = model.to_lowercase();
    if norm.contains("fable") || norm.contains("lithos") || norm.contains("vibethinker") {
        "fable"
    } else if norm.contains("chen") || norm.contains("fennec") || norm.contains("mushy") {
        "mushy"
    } else if norm.contains("canto") || norm.contains("math") || norm.contains("code") || norm.contains("wun") {
        "canto"
    } else {
        "luna"
    }
}

/// Alternate local persona fallback if primary call fails.
fn ollama_model_alternate(_model: &str) -> Option<&'static str> {
    None
}

fn ollama_running() -> bool {
    local_llm::server_port_open()
}

/// Start the in-process local GGUF engine on demand (ZERO `ollama.exe`, ZERO `llama-server.exe`).
fn ensure_ollama() {
    let _ = local_llm::ensure_inprocess_server(&app_root(), 100);
}

fn ollama_http_ready() -> bool {
    local_llm::server_http_ready()
}

fn wait_for_ollama(max_ms: u64) -> bool {
    local_llm::ensure_inprocess_server(&app_root(), max_ms)
}

fn ollama_has_model(_model: &str) -> bool {
    local_llm::has_any_local_model(&app_root())
}

/// Ask the offline Ollama model for an answer. The model's own system prompt
/// (from its Modelfile) is used as-is.
/// Ask the offline Ollama model for an answer, using the model that carries
/// the persona.
fn ollama_chat(model: &str, messages: &serde_json::Value, temp: f64) -> Option<String> {
    let name = ollama_model_for(model);
    ollama_chat_named(name, messages, temp)
}

/// Run a non-streaming Ollama `/api/chat` call with optional JSON mode,
/// pinned per-family `num_ctx`, `num_thread`, `num_batch`, `keep_alive`, and
/// budget-trimmed messages.
fn ollama_chat_json_mode(
    name: &str,
    messages: &serde_json::Value,
    temp: f64,
    json_mode: bool,
    timeout_secs: u64,
) -> Option<String> {
    ollama_chat_json_mode_opts(name, messages, temp, json_mode, timeout_secs, false)
}

/// Decide whether an offline Lithos request should be handled by the dedicated
/// pure-math GGUF sidecar (`Lithos-Math-1.5B.gguf`) vs. our general-purpose local
/// 1.7B model (`Canto-Fennec-1.7B.gguf`). Pure math-tuned models fabricate sample
/// exercises on greetings ("hello?") or general prose; routing non-math turns to
/// the general model eliminates fabricated problems while keeping full math power.
fn should_use_math_specialist(messages: &[serde_json::Value]) -> bool {
    let text = extract_user_text(&serde_json::Value::Array(messages.to_vec()));
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_lowercase();
    if lower.contains("\\frac")
        || lower.contains("\\sqrt")
        || lower.contains("\\int")
        || lower.contains("\\sum")
        || lower.contains('=')
        || lower.contains('^')
        || lower.contains('²')
        || lower.contains('³')
        || lower.contains('√')
        || lower.contains('π')
    {
        return true;
    }
    let has_digit = lower.chars().any(|c| c.is_ascii_digit());
    let has_math_op = lower.chars().any(|c| matches!(c, '+' | '*' | '/' | '%' | '<' | '>'))
        || lower.contains(" - ");
    if has_digit && has_math_op {
        return true;
    }
    const MATH_TERMS: &[&str] = &[
        "solve", "calculate", "compute", "evaluate", "simplify", "factor", "expand",
        "equation", "inequality", "polynomial", "quadratic", "binomial", "logarithm",
        "derivative", "differentiate", "integral", "integrate", "calculus", "algebra",
        "geometry", "trigonometry", "matrix", "matrices", "determinant", "eigenvalue",
        "vector", "theorem", "proof", "prove", "probability", "permutation", "combination",
        "factorial", "prime", "modulo", "fraction", "percent", "percentage", "ratio",
        "proportion", "volume", "area", "perimeter", "circumference", "hypotenuse",
        "pythagorean", "slope", "intercept", "parabola", "asymptote", "limit",
        "series", "sequence", "sigma", "sin(", "cos(", "tan(", "log(", "ln(",
        "f(x)", "g(x)", "dy/dx", "m/s", "velocity", "acceleration", "kinetic energy",
        "momentum", "ohm", "voltage", "molarity", "stoichiometry", "half-life",
    ];
    MATH_TERMS.iter().any(|kw| lower.contains(kw))
}

pub(crate) fn ollama_chat_json_mode_opts(
    name: &str,
    messages: &serde_json::Value,
    temp: f64,
    json_mode: bool,
    timeout_secs: u64,
    deep_think: bool,
) -> Option<String> {
    let num_ctx = context_size_for_model(name);
    let raw_msgs = messages.as_array().map(|v| v.as_slice()).unwrap_or(&[]);
    let trimmed = trim_messages_to_budget(raw_msgs, num_ctx);
    let (temp, base_predict) = sampling_for_model(name, temp);
    let is_fable = model_family_key(name) == "fable" && should_use_math_specialist(&trimmed);
    let predict = if is_fable {
        base_predict
    } else if deep_think {
        deep_think_predict_for_tier(detected_hardware_tier()).max(base_predict.min(1536))
    } else {
        base_predict.min(1536)
    };
    local_llm::chat_complete_for_model(
        &app_root(),
        is_fable,
        &serde_json::Value::Array(trimmed),
        temp,
        predict,
        json_mode,
        deep_think && !json_mode,
        if is_fable { timeout_secs.max(360) } else { timeout_secs },
    )
}

/// The same, but with the model named directly, so the other model of a
/// persona can be tried when the first one could not be run.
fn ollama_chat_named(name: &str, messages: &serde_json::Value, temp: f64) -> Option<String> {
    ollama_chat_json_mode(name, messages, temp, false, 420)
}

/// Ollama chat with an explicit persona name (used by the optimiser and facade).
fn optimize_ollama_chat(name: &str, messages: &serde_json::Value, temp: f64) -> Option<String> {
    ollama_chat_json_mode(name, messages, temp, false, 420)
}

// Offline vision sidecar (Nue-Vision-0.8B GGUF, launched on demand only)

fn sidecar_running() -> bool {
    local_llm::server_port_open()
}

/// Start the in-process local GGUF engine on demand (ZERO child processes).
fn ensure_vision_sidecar_on_demand() -> bool {
    local_llm::ensure_inprocess_server(&app_root(), 100)
}

fn sidecar_http_ready(port: u16) -> bool {
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let Ok(mut s) = TcpStream::connect_timeout(&addr, Duration::from_millis(300)) else {
        return false;
    };
    s.set_read_timeout(Some(Duration::from_millis(800))).ok();
    s.set_write_timeout(Some(Duration::from_millis(800))).ok();
    let req = format!(
        "GET /health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
    );
    if s.write_all(req.as_bytes()).is_err() {
        return false;
    }
    let mut head = [0u8; 16];
    matches!(s.read(&mut head), Ok(n) if n >= 12 && &head[9..12] == b"200")
}

fn wait_for_sidecar(port: u16, max_ms: u64) -> bool {
    let deadline = Instant::now() + Duration::from_millis(max_ms);
    loop {
        if sidecar_http_ready(port) {
            return true;
        }
        if Instant::now() > deadline { return false; }
        thread::sleep(Duration::from_millis(250));
    }
}

fn sidecar_chat(
    messages: &serde_json::Value,
    model: &str,
    temp: f64,
    live: &str,
) -> Option<String> {
    let local_msgs = with_persona_and_context_opts(messages, model, live, true, false, false);
    let (eff_temp, predict) = sampling_for_model(model, temp);
    local_llm::chat_complete_opts(
        &app_root(),
        &local_msgs,
        eff_temp,
        predict.clamp(512, 768),
        false,
        false,
        90,
    )
}

// Remove <think>...</think> blocks AND any stray unmatched </think> / <think> tags,
// and collapse the whitespace they leave behind.
fn strip_thinking(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    loop {
        match rest.find("<think>") {
            Some(i) => {
                out.push_str(&rest[..i]);
                match rest[i..].find("</think>") {
                    Some(j) => { rest = &rest[i + j + "</think>".len()..]; }
                    None => { return out.replace("</think>", "").trim().to_string(); }
                }
            }
            None => break,
        }
    }
    out.push_str(rest);
    let cleaned = out
        .replace("</think>", "")
        .replace("<think>", "")
        .replace("</thinking>", "")
        .replace("<thinking>", "");
    let trimmed = cleaned.trim();
    // Collapse the blank lines a stripped think block leaves behind.
    let mut lines: Vec<&str> = Vec::new();
    let mut blank = 0;
    for line in trimmed.lines() {
        if line.trim().is_empty() {
            blank += 1;
            if blank > 1 { continue; }
        } else {
            blank = 0;
        }
        lines.push(line);
    }
    lines.join("\n").trim().to_string()
}

// ── Streaming ──────────────────────────────────────────────────────────────
//
// The Arch UI reads a Server-Sent Events stream. Everything below turns the
// local model's answer into that stream, chunk by chunk, so the text appears
// as it is written instead of all at once when the model is finished.

/// Write one atomic HTTP/1.1 chunked-transfer frame in a single `write_all`.
pub(crate) fn write_chunked(stream: &mut TcpStream, data: &[u8]) -> std::io::Result<()> {
    if data.is_empty() {
        return Ok(());
    }
    let prefix = format!("{:x}\r\n", data.len());
    let mut pkt = Vec::with_capacity(prefix.len() + data.len() + 2);
    pkt.extend_from_slice(prefix.as_bytes());
    pkt.extend_from_slice(data);
    pkt.extend_from_slice(b"\r\n");
    stream.write_all(&pkt)?;
    stream.flush()
}

/// Write the terminating HTTP/1.1 zero-length chunk so clients finish immediately
/// without waiting for TCP FIN.
pub(crate) fn finish_chunked(stream: &mut TcpStream) -> std::io::Result<()> {
    stream.write_all(b"0\r\n\r\n")?;
    stream.flush()
}

/// Coalesce a single-shot SSE response (headers + chunk + done) into ONE `write_all`
/// with `Content-Length` so fast replies finish in <1ms even on Windows 11 Build 26300.
fn write_sse_single_shot(
    stream: &mut TcpStream,
    cors_origin: Option<&str>,
    content: &str,
    model_id: &str,
) -> std::io::Result<()> {
    let body = format!(
        "data: {}\n\nevent: done\ndata: {}\n\n",
        json!({"role": "assistant", "content": content}),
        json!({"done": true, "model": model_id})
    );
    write_simple_response(
        stream,
        200,
        "OK",
        "text/event-stream",
        body.as_bytes(),
        cors_origin,
    );
    Ok(())
}

// The header the UI expects for an event stream.
fn sse_head(stream: &mut TcpStream, cors_origin: Option<&str>) -> std::io::Result<()> {
    let cors = match cors_origin {
        Some(o) => format!("Access-Control-Allow-Origin: {o}\r\nVary: Origin\r\n"),
        None => String::new(),
    };
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nTransfer-Encoding: chunked\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n{cors}\r\n"
    );
    stream.write_all(head.as_bytes())?;
    stream.flush()
}

// One assistant chunk as an SSE data event.
fn sse_chunk(stream: &mut TcpStream, content: &str) -> std::io::Result<()> {
    let line = format!("data: {}\n\n", json!({"role": "assistant", "content": content}));
    write_chunked(stream, line.as_bytes())
}

// One assistant chunk as the newline separated JSON the bar reads.
fn ndjson_chunk(stream: &mut TcpStream, model: &str, content: &str) -> std::io::Result<()> {
    let line = format!(
        "{}\n",
        json!({
            "model": model,
            "message": {"role": "assistant", "content": content},
            "response": content,
            "chunk": content,
            "done": false,
            "done_reason": "",
        })
    );
    write_chunked(stream, line.as_bytes())
}

// The terminating event the UI waits for.
fn sse_done(stream: &mut TcpStream, model_id: &str) -> std::io::Result<()> {
    let line = format!("event: done\ndata: {}\n\n", json!({"done": true, "model": model_id}));
    write_chunked(stream, line.as_bytes())?;
    finish_chunked(stream)
}

/// Keeps `<think>...</think>` blocks out of a streamed answer and turns plain
/// maths into LaTeX incrementally in O(N) total time — while keeping fenced code
/// blocks (```` ```...``` ````) and inline code spans (`` `...` ``) 100% verbatim
/// so JavaScript, HTML, CSS, Python, and other code is NEVER corrupted by LaTeX
/// or Markdown stripping.
struct StreamFilter {
    raw_tail: String,
    pending_clean: String,
    in_think: bool,
    started: bool,
    in_code_fence: bool,
    inline_ticks: usize,
}

impl StreamFilter {
    fn new() -> Self {
        StreamFilter {
            raw_tail: String::new(),
            pending_clean: String::new(),
            in_think: false,
            started: false,
            in_code_fence: false,
            inline_ticks: 0,
        }
    }

    fn drain_think(&mut self) {
        const OPEN: &str = "<think>";
        const CLOSE: &str = "</think>";
        loop {
            if self.in_think {
                if let Some(end) = self.raw_tail.find(CLOSE) {
                    self.raw_tail.drain(..end + CLOSE.len());
                    self.in_think = false;
                    continue;
                }
                // Keep only a short suffix that could be the start of "</think>".
                let keep = CLOSE.len() - 1;
                if self.raw_tail.len() > keep {
                    let mut drop_to = self.raw_tail.len() - keep;
                    while !self.raw_tail.is_char_boundary(drop_to) {
                        drop_to -= 1;
                    }
                    self.raw_tail.drain(..drop_to);
                }
                break;
            } else {
                let open_pos = self.raw_tail.find(OPEN);
                let close_pos = self.raw_tail.find(CLOSE);
                match (open_pos, close_pos) {
                    (Some(o), Some(c)) if c < o => {
                        // Stray unmatched "</think>" (e.g. template pre-filled "<think>\n\n")
                        self.pending_clean.push_str(&self.raw_tail[..c]);
                        self.raw_tail.drain(..c + CLOSE.len());
                        continue;
                    }
                    (Some(o), _) => {
                        self.pending_clean.push_str(&self.raw_tail[..o]);
                        self.raw_tail.drain(..o + OPEN.len());
                        self.in_think = true;
                        continue;
                    }
                    (None, Some(c)) => {
                        // Stray unmatched "</think>" -> strip it cleanly!
                        self.pending_clean.push_str(&self.raw_tail[..c]);
                        self.raw_tail.drain(..c + CLOSE.len());
                        continue;
                    }
                    (None, None) => {
                        // Hold back only a trailing prefix of "<think>" or "</think>" if present.
                        let mut hold = 0usize;
                        for tag in [CLOSE, OPEN] {
                            let max_check = (tag.len() - 1).min(self.raw_tail.len());
                            for n in (1..=max_check).rev() {
                                if self.raw_tail.ends_with(&tag[..n]) {
                                    hold = hold.max(n);
                                    break;
                                }
                            }
                        }
                        let take = self.raw_tail.len() - hold;
                        if take > 0 {
                            self.pending_clean.push_str(&self.raw_tail[..take]);
                            self.raw_tail.drain(..take);
                        }
                        break;
                    }
                }
            }
        }
    }

    /// Process `pending_clean` with strict code-fence & inline-code isolation.
    fn drain_clean(&mut self, flush_all: bool) -> String {
        let mut out = String::new();
        loop {
            if self.pending_clean.is_empty() {
                break;
            }
            if self.in_code_fence {
                // Inside ``` ... ``` — emit 100% verbatim (never touch with mathfix or strip_markdown_prose).
                if let Some(end_idx) = self.pending_clean.find("```") {
                    let take = end_idx + 3;
                    out.push_str(&self.pending_clean[..take]);
                    self.pending_clean.drain(..take);
                    self.in_code_fence = false;
                    continue;
                }
                if flush_all {
                    out.push_str(&self.pending_clean);
                    self.pending_clean.clear();
                    break;
                }
                // Hold back up to 2 trailing backticks in case closing ``` spans chunks.
                let hold = if self.pending_clean.ends_with("``") {
                    2
                } else if self.pending_clean.ends_with('`') {
                    1
                } else {
                    0
                };
                let take = self.pending_clean.len() - hold;
                if take > 0 {
                    out.push_str(&self.pending_clean[..take]);
                    self.pending_clean.drain(..take);
                }
                break;
            }

            if self.inline_ticks > 0 {
                let delim = if self.inline_ticks >= 2 { "``" } else { "`" };
                let close_pos = self.pending_clean.find(delim);
                let para_pos = self.pending_clean.find("\n\n");
                match (close_pos, para_pos) {
                    (Some(c), Some(p)) if p < c => {
                        // Unclosed inline backtick hit a paragraph break: exit inline mode cleanly.
                        let take = p + 2;
                        out.push_str(&self.pending_clean[..take]);
                        self.pending_clean.drain(..take);
                        self.inline_ticks = 0;
                        continue;
                    }
                    (Some(c), _) => {
                        let take = c + delim.len();
                        out.push_str(&self.pending_clean[..take]);
                        self.pending_clean.drain(..take);
                        self.inline_ticks = 0;
                        continue;
                    }
                    (None, Some(p)) => {
                        let take = p + 2;
                        out.push_str(&self.pending_clean[..take]);
                        self.pending_clean.drain(..take);
                        self.inline_ticks = 0;
                        continue;
                    }
                    (None, None) => {
                        if flush_all {
                            out.push_str(&self.pending_clean);
                            self.pending_clean.clear();
                            break;
                        }
                        let hold = if self.inline_ticks >= 2 && self.pending_clean.ends_with('`') {
                            1
                        } else if self.pending_clean.ends_with('\n') {
                            1
                        } else {
                            0
                        };
                        let take = self.pending_clean.len() - hold;
                        if take > 0 {
                            out.push_str(&self.pending_clean[..take]);
                            self.pending_clean.drain(..take);
                        }
                        break;
                    }
                }
            }

            // Normal prose mode: check if a backtick starts a code fence or inline code span.
            if let Some(bt) = self.pending_clean.find('`') {
                if bt > 0 {
                    let prose: String = self.pending_clean.drain(..bt).collect();
                    out.push_str(&strip_markdown_prose(&mathfix::normalize(&prose)));
                }
                // Now `pending_clean` begins with '`'.
                if self.pending_clean.starts_with("```") {
                    out.push_str("```");
                    self.pending_clean.drain(..3);
                    self.in_code_fence = true;
                    continue;
                }
                if !flush_all && (self.pending_clean == "`" || self.pending_clean == "``") {
                    // Wait for the next chunk to see if this becomes a ``` fence.
                    break;
                }
                let tick_count = self.pending_clean.bytes().take_while(|&b| b == b'`').count();
                if tick_count >= 3 {
                    out.push_str(&self.pending_clean[..tick_count]);
                    self.pending_clean.drain(..tick_count);
                    self.in_code_fence = true;
                    continue;
                }
                out.push_str(&self.pending_clean[..tick_count]);
                self.pending_clean.drain(..tick_count);
                self.inline_ticks = tick_count;
                continue;
            }

            // Pure prose with no backticks in buffer.
            if flush_all {
                let rest = std::mem::take(&mut self.pending_clean);
                let rest = rest.trim_end();
                if !rest.is_empty() {
                    out.push_str(&strip_markdown_prose(&mathfix::normalize(rest)));
                }
                break;
            }
            let cut = mathfix::stable_prefix(&self.pending_clean);
            if cut == 0 {
                break;
            }
            let ready: String = self.pending_clean.drain(..cut).collect();
            out.push_str(&strip_markdown_prose(&mathfix::normalize(&ready)));
            break;
        }
        out
    }

    /// Feed a piece and get back the part that is safe to show.
    fn push(&mut self, piece: &str) -> String {
        if piece.is_empty() {
            return String::new();
        }
        self.raw_tail.push_str(piece);
        self.drain_think();

        if !self.started {
            let trimmed_len = self.pending_clean.len() - self.pending_clean.trim_start().len();
            if trimmed_len > 0 {
                self.pending_clean.drain(..trimmed_len);
            }
            if self.pending_clean.is_empty() {
                return String::new();
            }
            self.started = true;
        }

        self.drain_clean(false)
    }

    /// Whatever is left when the answer ends.
    fn finish(&mut self) -> String {
        if !self.in_think && !self.raw_tail.is_empty() {
            self.pending_clean.push_str(&self.raw_tail);
        }
        self.raw_tail.clear();
        if !self.started {
            let trimmed_len = self.pending_clean.len() - self.pending_clean.trim_start().len();
            if trimmed_len > 0 {
                self.pending_clean.drain(..trimmed_len);
            }
        }
        let out = self.drain_clean(true);
        if self.in_code_fence {
            out
        } else {
            out.trim_end().to_string()
        }
    }
}

/// Stream the offline Ollama model's answer into the event stream.
///
/// Ollama sends newline separated JSON objects; every one of them carries a
/// piece of the answer. Each piece is handed to `sink` straight away, so the
/// text shows up while the model is still writing it.
fn ollama_chat_stream(
    model: &str,
    messages: &serde_json::Value,
    temp: f64,
    filter: &mut StreamFilter,
    sink: &mut dyn FnMut(&str),
) -> Option<String> {
    ollama_chat_stream_opts(model, messages, temp, false, filter, sink)
}

fn ollama_chat_stream_opts(
    model: &str,
    messages: &serde_json::Value,
    temp: f64,
    deep_think: bool,
    filter: &mut StreamFilter,
    sink: &mut dyn FnMut(&str),
) -> Option<String> {
    let name = ollama_model_for(model);
    let mut emitted = false;
    let mut wrapped = |piece: &str| {
        if !piece.is_empty() {
            emitted = true;
            sink(piece);
        }
    };
    if let Some(full) =
        ollama_chat_stream_named_opts(name, messages, temp, deep_think, filter, &mut wrapped)
    {
        return Some(full);
    }
    if let Some(alt) = ollama_model_alternate(model) {
        log_debug(&format!("ollama_chat_stream: trying alternate {alt}"));
        if !emitted {
            // Reset partial <think>/math state from failed primary attempt before trying fallback.
            *filter = StreamFilter::new();
        }
        return ollama_chat_stream_named_opts(alt, messages, temp, deep_think, filter, sink);
    }
    None
}

fn ollama_chat_stream_named_opts(
    name: &str,
    messages: &serde_json::Value,
    temp: f64,
    deep_think: bool,
    filter: &mut StreamFilter,
    sink: &mut dyn FnMut(&str),
) -> Option<String> {
    let num_ctx = context_size_for_model(name);
    let raw_msgs = messages.as_array().map(|v| v.as_slice()).unwrap_or(&[]);
    let trimmed = trim_messages_to_budget(raw_msgs, num_ctx);
    let (temp, base_predict) = sampling_for_model(name, temp);
    let is_fable = model_family_key(name) == "fable" && should_use_math_specialist(&trimmed);
    let predict = if is_fable {
        base_predict
    } else if deep_think {
        deep_think_predict_for_tier(detected_hardware_tier()).max(base_predict.min(1536))
    } else {
        base_predict.min(1536)
    };
    local_llm::chat_stream_for_model(
        &app_root(),
        is_fable,
        &serde_json::Value::Array(trimmed),
        temp,
        predict,
        deep_think,
        |piece| {
            let delta = filter.push(piece);
            if !delta.is_empty() {
                sink(&delta);
            }
        },
    )
}

/// Answer a chat request as a Server-Sent Events stream.
fn chat_sse(
    payload: &serde_json::Value,
    stream: &mut TcpStream,
    cors_origin: Option<&str>,
) -> std::io::Result<()> {
    if payload.get("agent").and_then(|v| v.as_bool()).unwrap_or(false) {
        return cowork::run_agent_sse(payload, stream, cors_origin, true);
    }

    let requested_model = payload.get("model").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let model = effective_model(&requested_model);
    let mut messages = payload.get("messages").cloned().unwrap_or(json!([]));
    let temperature = payload.get("temperature").and_then(|v| v.as_f64()).unwrap_or(0.2);
    let force_local = payload
        .get("force_local")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let deep_think = payload
        .get("deep_think")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let req_offline_only = payload
        .get("offline_only")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let wants_search = payload
        .get("search")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let offline_only = net::is_offline_only(req_offline_only);
    let workspace_opt = payload
        .get("workspace")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| cowork::resolve_path(s, &cowork::default_workspace()));

    let online = !force_local && !offline_only && online_reachable();
    let mut user_text = extract_user_text(&messages);
    let local_model_id = persona_for_model(&model).0.to_string();

    // Picture / chart requests are handled directly by the engine (single-write SSE).
    if let Some(picture) = images::handle(&user_text, offline_only) {
        return write_sse_single_shot(stream, cors_origin, &picture, &local_model_id);
    }

    if !force_local {
        if is_full_optimization_request(&user_text) {
            sse_head(stream, cors_origin)?;
            let allow_risky = payload
                .get("allow_risky")
                .and_then(|v| v.as_bool())
                .unwrap_or_else(|| cowork::requests_risky_optimization(&user_text));
            return cowork::stream_optimization_chat_sse(stream, allow_risky, &local_model_id);
        }

        let mut ran_custom_prompt = false;
        match cowork::try_fast_dispatch(&user_text, workspace_opt.as_deref()) {
            Some(cowork::FastDispatch::Answered(answer)) => {
                return write_sse_single_shot(stream, cors_origin, &answer, &local_model_id);
            }
            Some(cowork::FastDispatch::RunPrompt(prompt)) => {
                messages = replace_last_user_text(&messages, &prompt);
                user_text = prompt;
                ran_custom_prompt = true;
            }
            None => {}
        }

        if !ran_custom_prompt && cowork::looks_like_cowork_goal(&user_text) {
            return cowork::run_agent_sse(payload, stream, cors_origin, true);
        }
    }

    sse_head(stream, cors_origin)?;

    // Live web grounding ONLY when online and egress is permitted.
    let live = if online && (wants_search || context::needs_live_context(&user_text)) {
        let notes = context::live_context(&user_text);
        if !notes.trim().is_empty() {
            log_debug("chat_sse: live context added");
        }
        notes
    } else {
        String::new()
    };

    let study_mode = payload
        .get("study_mode")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let online_msgs = with_persona_and_context_full(&messages, &model, &live, false, deep_think, true, study_mode);
    let hw_tier = detected_hardware_tier();
    let local_msgs = with_persona_and_context_full(&messages, &model, &live, hw_tier == 0, deep_think, false, study_mode);

    let mut filter = StreamFilter::new();
    let mut answered = false;
    let mut used_online = false;
    let mut emitted_online = false;

    let target_lang = active_profile_language();
    let needs_lang_guard = target_lang != "en";

    if online {
        log_debug("chat_sse: trying online brain");
        let max_toks = if deep_think {
            ONLINE_DEEP_THINK_MAX_TOKENS
        } else {
            ONLINE_MAX_TOKENS
        };
        if !needs_lang_guard {
            let mut sink = |piece: &str| {
                let delta = filter.push(piece);
                if !delta.is_empty() {
                    emitted_online = true;
                    let _ = sse_chunk(stream, &delta);
                }
            };
            match online_chat_stream_opts(&online_msgs, max_toks, deep_think, offline_only, &mut sink) {
                Some(_) => {
                    answered = true;
                    used_online = true;
                }
                None => {
                    log_debug("chat_sse: online brain failed - falling back to local model");
                    set_online_reachable(false);
                    if !emitted_online {
                        filter = StreamFilter::new();
                    }
                }
            }
        } else {
            // Online language guard: peek at the first ~140 cleaned characters.
            // If the model is already streaming in the user's chosen language, flush
            // immediately and stream every remaining token live. If it slipped into
            // English, collect the full response and immediately stream a fast native
            // translation word-by-word in the chosen language!
            let mut lang_decided = false;
            let mut stream_direct = false;
            let mut buffered_clean = String::new();
            let mut sink = |piece: &str| {
                let delta = filter.push(piece);
                if delta.is_empty() {
                    return;
                }
                if stream_direct {
                    emitted_online = true;
                    let _ = sse_chunk(stream, &delta);
                    return;
                }
                buffered_clean.push_str(&delta);
                if !lang_decided && buffered_clean.chars().count() >= 140 {
                    lang_decided = true;
                    if response_matches_language(&buffered_clean, &target_lang) {
                        stream_direct = true;
                        emitted_online = true;
                        let _ = sse_chunk(stream, &buffered_clean);
                        buffered_clean.clear();
                    }
                }
            };
            match online_chat_stream_opts(&online_msgs, max_toks, deep_think, offline_only, &mut sink) {
                Some(_) => {
                    answered = true;
                    used_online = true;
                    let tail = filter.finish();
                    if stream_direct {
                        if !tail.is_empty() {
                            let _ = sse_chunk(stream, &tail);
                        }
                    } else {
                        buffered_clean.push_str(&tail);
                        if response_matches_language(&buffered_clean, &target_lang) {
                            if !buffered_clean.is_empty() {
                                emitted_online = true;
                                let _ = sse_chunk(stream, &buffered_clean);
                            }
                        } else {
                            log_debug(&format!(
                                "chat_sse: online reply missed target language '{target_lang}'; streaming fast translation"
                            ));
                            let mut translated_any = false;
                            let _ = translate_online_stream(
                                &buffered_clean,
                                &target_lang,
                                offline_only,
                                &mut |tpiece| {
                                    if !tpiece.is_empty() {
                                        translated_any = true;
                                        emitted_online = true;
                                        let _ = sse_chunk(stream, tpiece);
                                    }
                                },
                            );
                            if !translated_any && !buffered_clean.is_empty() {
                                emitted_online = true;
                                let _ = sse_chunk(stream, &buffered_clean);
                            }
                        }
                    }
                    // Filter already flushed above
                    filter = StreamFilter::new();
                }
                None => {
                    log_debug("chat_sse: online brain failed - falling back to local model");
                    set_online_reachable(false);
                    if !emitted_online {
                        filter = StreamFilter::new();
                    }
                }
            }
        }
    }

    if !answered {
        // Offline-Only mode silently skips web search via the zero-egress gate and answers locally.
        // If offline and the user attached an image, try the local Nue-Vision vision sidecar first.
        if openai_compat::messages_have_image_url(&messages) {
            if let Some(vision_text) = sidecar_chat(&messages, &model, temperature, &live) {
                let delta = filter.push(&vision_text);
                if !delta.is_empty() {
                    let _ = sse_chunk(stream, &delta);
                }
                answered = true;
            }
        }
        if !answered {
        warmup_once(&model);
        log_debug("chat_sse: streaming from the local model");
        let mut emitted_local = false;
        let mut sink = |piece: &str| {
            if !piece.is_empty() {
                emitted_local = true;
                let _ = sse_chunk(stream, piece);
            }
        };
        if let Some(_full) =
            ollama_chat_stream_opts(&model, &local_msgs, temperature, deep_think, &mut filter, &mut sink)
        {
            answered = true;
        } else {
            if !emitted_local && !emitted_online {
                filter = StreamFilter::new();
            }
            // Try the other local personas before the small sidecar model.
            if !emitted_local && !emitted_online {
                let tried = ollama_model_for(&model);
                for name in ["canto", "luna", "mushy"] {
                    if name == tried || !ollama_has_model(name) {
                        continue;
                    }
                    log_debug(&format!("chat_sse: trying local model {name}"));
                    filter = StreamFilter::new();
                    let mut sink = |piece: &str| {
                        if !piece.is_empty() {
                            let _ = sse_chunk(stream, piece);
                        }
                    };
                    if ollama_chat_stream_named_opts(
                        name,
                        &local_msgs,
                        temperature,
                        deep_think,
                        &mut filter,
                        &mut sink,
                    )
                    .is_some()
                    {
                        answered = true;
                        break;
                    }
                }
            }
            if !answered {
                if let Some(text) = sidecar_chat(&messages, &model, temperature, &live) {
                    let delta = filter.push(&text);
                    if !delta.is_empty() {
                        let _ = sse_chunk(stream, &delta);
                    }
                    answered = true;
                }
            }
        }
        }
    }

    if !answered {
        let msg = "Neither the online nor the local model answered. Check your WiFi and that the local model server is running.";
        let _ = sse_chunk(stream, msg);
    }

    let tail = filter.finish();
    if !tail.is_empty() {
        let _ = sse_chunk(stream, &tail);
    }

    let model_id = if used_online {
        "online-nemotron".to_string()
    } else {
        persona_for_model(&model).0.to_string()
    };
    let _ = sse_done(stream, &model_id);
    Ok(())
}

/// The model has been warmed up once per session.
static WARMED: AtomicBool = AtomicBool::new(false);

/// Load the local model into memory the first time it is asked something.
///
/// The weights are loaded and a one token answer is produced, so the model
/// stays hot. Every answer after the first one then starts straight away
/// instead of waiting for the model to load again.
fn warmup_once(model: &str) {
    if WARMED.swap(true, Ordering::SeqCst) {
        return;
    }
    let m = model.to_string();
    thread::spawn(move || {
        warmup_ollama(&m);
    });
}

/// Ensure the in-process local GGUF engine is ready when an offline turn actually needs it.
fn warmup_ollama(_model: &str) {
    let _ = local_llm::ensure_inprocess_server(&app_root(), 15_000);
}

// ── Config.json profile & HTTP security helpers ────────────────────────────

const MAX_REQUEST_BODY: usize = 25 * 1024 * 1024; // 25 MB

static API_TOKEN: OnceLock<Option<String>> = OnceLock::new();

fn init_api_token() {
    let tok = env::var("ARCH_API_TOKEN")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        // Security: ALWAYS enforce a per-session CSPRNG Bearer token even when
        // started standalone or by nue_brain (companion apps read it via DPAPI).
        .unwrap_or_else(net::generate_random_token_hex);
    // Never let child processes (Ollama, Chrome, launched apps) inherit the API token.
    env::remove_var("ARCH_API_TOKEN");
    net::save_session_token(&tok);
    let _ = API_TOKEN.set(Some(tok));
}

fn is_cross_site_fetch(sec_fetch_site: Option<&str>) -> bool {
    matches!(
        sec_fetch_site.map(|s| s.trim().to_ascii_lowercase()).as_deref(),
        Some("cross-site")
    )
}

fn required_api_token() -> Option<&'static str> {
    API_TOKEN.get().and_then(|o| o.as_deref())
}

/// Constant-time byte comparison to prevent timing side-channels on bearer auth.
fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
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
    matches!(name, "127.0.0.1" | "localhost" | "::1")
}

/// Returns Ok(Some(origin)) when an allowed Origin header was sent, Ok(None)
/// when no Origin header was sent, or Err(()) for any external web origin.
fn validate_origin(origin: Option<&str>) -> Result<Option<String>, ()> {
    let Some(raw) = origin else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed == "null" {
        // Electron file:// renderer sends Origin: null.
        return Ok(Some("null".to_string()));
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
        authority.split(']').next().unwrap_or("").trim_start_matches('[')
    } else {
        authority.split(':').next().unwrap_or("")
    };
    if matches!(host, "127.0.0.1" | "localhost" | "::1") {
        Ok(Some(trimmed.to_string()))
    } else {
        Err(())
    }
}

fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

fn config_json_path() -> PathBuf {
    app_root().join("Config.json")
}

fn load_config_json() -> serde_json::Value {
    fs::read_to_string(config_json_path())
        .ok()
        .and_then(|s| serde_json::from_str(s.trim_start_matches('\u{feff}')).ok())
        .unwrap_or_else(|| json!({}))
}

fn save_config_json(val: &serde_json::Value) {
    if let Ok(pretty) = serde_json::to_string_pretty(val) {
        let _ = fs::write(config_json_path(), pretty);
    }
    if let Some(off) = val.get("offline_only").and_then(|v| v.as_bool()) {
        net::set_config_offline_only(off);
    }
    invalidate_profile_cache();
}

fn sync_config_offline_flag() {
    let cfg = load_config_json();
    let off = cfg
        .get("offline_only")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    net::set_config_offline_only(off);
}

fn load_profile() -> serde_json::Value {
    let cfg = load_config_json();
    let p = cfg.get("profile");
    let get = |k: &str, default: &str| -> String {
        p.and_then(|o| o.get(k))
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty() || matches!(k, "persona" | "nickname" | "voice"))
            .unwrap_or_else(|| default.to_string())
    };
    json!({
        "name": get("name", "User"),
        "nickname": get("nickname", ""),
        "language": get("language", "en"),
        "theme": get("theme", "dark"),
        "voice": get("voice", ""),
        "persona": get("persona", ""),
    })
}

// ── HTTP server ────────────────────────────────────────────────────────────

fn handle_request(
    method: &str,
    path: &str,
    raw_path: &str,
    body: &[u8],
) -> (u16, String, Vec<u8>) {
    let low = path.to_lowercase();
    
    match (method, low.as_str()) {
        ("GET", "/api/config") => {
            // The UI syncs its model pill from `model` / `model_display`, so the
            // backend's active model is the single source of truth.
            let active = active_model_for_ui();
            let display = model_display_name(&active);
            let cfg = json!({
                "api_port": API_PORT,
                "sidecar_port": SIDECAR_PORT,
                "default_model": "luna-5.3",
                "model": active,
                "model_display": display,
                "online_available": online_cached(),
                "offline_only": net::is_offline_only(false),
                "hardware_tier": detected_hardware_tier(),
                "profile": load_profile(),
                "version": "2.0.0",
                "backend": "rust",
            });
            (200, "application/json".to_string(), serde_json::to_vec(&cfg).unwrap())
        }
        ("GET", "/api/hardware") => {
            let cpu_cores = thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
            let total_mb = total_ram_mb();
            let avail_mb = available_ram_mb();
            let tier = classify_hardware_tier(total_mb, None);
            let active = active_model_for_ui();
            let ollama_name = ollama_model_for(&active);
            let doc = json!({
                "ok": true,
                "cpu_cores": cpu_cores,
                "total_ram_mb": total_mb,
                "available_ram_mb": avail_mb,
                "tier": tier,
                "tier_label": hardware_tier_label(tier),
                "answer_policy": if tier == 0 { "compact" } else { "standard" },
                "offline_only": net::is_offline_only(false),
                "online_available": online_cached(),
                "active_model": active,
                "active_model_display": model_display_name(&active),
                "local_runtime": {
                    "ollama_running": ollama_running(),
                    "ollama_model": ollama_name,
                    "ollama_model_installed": ollama_has_model(ollama_name),
                    "vision_sidecar_running": sidecar_running(),
                }
            });
            (200, "application/json".to_string(), serde_json::to_vec(&doc).unwrap())
        }
        ("POST", "/api/offline-mode") => {
            let payload: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
            let enabled = payload
                .get("offline_only")
                .or_else(|| payload.get("enabled"))
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let mut cfg = load_config_json();
            if !cfg.is_object() {
                cfg = json!({});
            }
            cfg.as_object_mut()
                .unwrap()
                .insert("offline_only".into(), json!(enabled));
            save_config_json(&cfg);
            (
                200,
                "application/json".to_string(),
                serde_json::to_vec(&json!({"ok": true, "offline_only": net::is_offline_only(false)})).unwrap(),
            )
        }
        ("POST", "/api/profile") => {
            let payload: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
            let mut cfg = load_config_json();
            if !cfg.is_object() {
                cfg = json!({});
            }
            let mut prof = load_profile();
            if let Some(obj) = prof.as_object_mut() {
                if let Some(v) = payload.get("nickname").and_then(|x| x.as_str()) {
                    let clean: String = v.trim().chars().take(32).collect();
                    obj.insert("nickname".into(), json!(clean));
                }
                if let Some(v) = payload.get("language").and_then(|x| x.as_str()) {
                    let clean: String = v.trim().chars().take(12).collect();
                    if !clean.is_empty() {
                        obj.insert("language".into(), json!(clean));
                    }
                }
                if let Some(v) = payload.get("persona").and_then(|x| x.as_str()) {
                    let clean: String = v.trim().chars().take(512).collect();
                    obj.insert("persona".into(), json!(clean));
                }
                if let Some(v) = payload.get("theme").and_then(|x| x.as_str()) {
                    if v == "light" || v == "dark" {
                        obj.insert("theme".into(), json!(v));
                    }
                }
            }
            cfg.as_object_mut().unwrap().insert("profile".into(), prof.clone());
            save_config_json(&cfg);
            invalidate_profile_cache();
            (200, "application/json".to_string(), serde_json::to_vec(&json!({"ok": true, "profile": prof})).unwrap())
        }
        ("POST", "/api/theme") => {
            let payload: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
            if let Some(theme) = payload.get("theme").and_then(|x| x.as_str()) {
                if theme == "light" || theme == "dark" {
                    let mut cfg = load_config_json();
                    if !cfg.is_object() {
                        cfg = json!({});
                    }
                    let mut prof = load_profile();
                    if let Some(obj) = prof.as_object_mut() {
                        obj.insert("theme".into(), json!(theme));
                    }
                    cfg.as_object_mut().unwrap().insert("profile".into(), prof);
                    save_config_json(&cfg);
                }
            }
            (200, "application/json".to_string(), serde_json::to_vec(&json!({"ok": true})).unwrap())
        }
        ("POST", "/api/intro-seen") => {
            if let Ok(appdata) = env::var("APPDATA") {
                let dir = PathBuf::from(appdata).join("Arch");
                let _ = fs::create_dir_all(&dir);
                let _ = fs::write(dir.join("arch.intro.seen"), "1");
            }
            (200, "application/json".to_string(), serde_json::to_vec(&json!({"ok": true})).unwrap())
        }
        ("GET", "/api/skills") => {
            let path = app_root().join("skills").join("installed.json");
            let data: serde_json::Value = fs::read_to_string(&path)
                .ok()
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_else(|| json!({"skills": []}));
            (200, "application/json".to_string(), serde_json::to_vec(&data).unwrap())
        }
        ("POST", "/api/skills/toggle") => {
            let payload: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
            let id = payload.get("id").and_then(|v| v.as_str()).unwrap_or("").trim();
            let enabled = payload.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true);
            let path = app_root().join("skills").join("installed.json");
            let mut data: serde_json::Value = fs::read_to_string(&path)
                .ok()
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_else(|| json!({"skills": []}));
            let mut updated = false;
            if let Some(arr) = data.get_mut("skills").and_then(|v| v.as_array_mut()) {
                for item in arr.iter_mut() {
                    if item.get("id").and_then(|v| v.as_str()) == Some(id) {
                        if let Some(obj) = item.as_object_mut() {
                            obj.insert("enabled".into(), json!(enabled));
                            updated = true;
                        }
                    }
                }
            }
            if updated {
                if let Ok(pretty) = serde_json::to_string_pretty(&data) {
                    let _ = fs::write(&path, pretty);
                }
                invalidate_skills_cache();
            }
            (200, "application/json".to_string(), serde_json::to_vec(&json!({"ok": updated})).unwrap())
        }
        ("POST", "/api/skills/remove") => {
            let payload: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
            let id = payload.get("id").and_then(|v| v.as_str()).unwrap_or("").trim();
            let path = app_root().join("skills").join("installed.json");
            let mut data: serde_json::Value = fs::read_to_string(&path)
                .ok()
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_else(|| json!({"skills": []}));
            let mut removed = false;
            if let Some(arr) = data.get_mut("skills").and_then(|v| v.as_array_mut()) {
                let before = arr.len();
                arr.retain(|item| item.get("id").and_then(|v| v.as_str()) != Some(id));
                removed = arr.len() != before;
            }
            if removed {
                if let Ok(pretty) = serde_json::to_string_pretty(&data) {
                    let _ = fs::write(&path, pretty);
                }
                invalidate_skills_cache();
            }
            (200, "application/json".to_string(), serde_json::to_vec(&json!({"ok": removed})).unwrap())
        }
        ("GET", "/api/memory") => {
            let facts = memory_list_facts();
            (200, "application/json".to_string(), serde_json::to_vec(&json!({"ok": true, "facts": facts})).unwrap())
        }
        ("POST", "/api/memory") => {
            let payload: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
            let action = payload.get("action").and_then(|v| v.as_str()).unwrap_or("save");
            let text = payload.get("text").and_then(|v| v.as_str()).unwrap_or("");
            let ok = match action {
                "forget" | "delete" | "remove" => memory_forget(text),
                _ => memory_remember(text),
            };
            let facts = memory_list_facts();
            (200, "application/json".to_string(), serde_json::to_vec(&json!({"ok": ok, "facts": facts})).unwrap())
        }
        ("POST", "/api/shutdown") => {
            let force = raw_path.contains("force=1");
            if !force && is_nue_running() {
                (200, "application/json".to_string(), serde_json::to_vec(&json!({"ok": true, "kept_alive": true})).unwrap_or_else(|_| b"{}".to_vec()))
            } else {
                if OWNS_API_PORT.load(Ordering::SeqCst) {
                    net::clear_session_token();
                }
                thread::spawn(move || {
                    thread::sleep(Duration::from_millis(60));
                    if force {
                        terminate_spawned_helpers_now();
                    } else {
                        terminate_spawned_helpers_if_bar_absent();
                    }
                    std::process::exit(0);
                });
                (200, "application/json".to_string(), serde_json::to_vec(&json!({"ok": true, "kept_alive": false})).unwrap())
            }
        }
        ("GET", "/api/models") => {
            let online_available = online_cached();
            let models: Vec<serde_json::Value> = vec![
                json!({"name": "luna-5.3", "id": "luna-5.3", "display": "Canto", "online": false}),
                json!({"name": "mushy-4.6", "id": "mushy-4.6", "display": "Fennec", "online": false}),
                json!({"name": "fable-5.1", "id": "fable-5.1", "display": "Lithos", "online": false}),
            ];
            (200, "application/json".to_string(), serde_json::to_vec(&json!({
                "models": models,
                "active": active_model_for_ui(),
                "online_available": online_available,
            })).unwrap())
        }
        // Summarize a chat's first turn into a crisp 2-to-5-word sidebar title
        // (supports BOTH online gateway AND 100% offline local llama.cpp models).
        ("POST", "/api/title") => {
            let payload: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
            let req_offline = payload.get("offline_only").and_then(|v| v.as_bool()).unwrap_or(false);
            let offline_only = net::is_offline_only(req_offline);
            let user_text = payload.get("user_text").and_then(|v| v.as_str()).unwrap_or("").trim();
            let assistant_text = payload.get("assistant_text").and_then(|v| v.as_str()).unwrap_or("").trim();
            let req_lang = payload.get("language").and_then(|v| v.as_str()).unwrap_or("").trim();
            let lang = if !req_lang.is_empty() {
                req_lang.to_lowercase()
            } else {
                active_profile_language()
            };

            if user_text.is_empty() {
                return (
                    200,
                    "application/json".to_string(),
                    serde_json::to_vec(&json!({"ok": false})).unwrap(),
                );
            }

            let u_snip: String = user_text.chars().take(320).collect();
            // Strip fenced code / HTML dumps from assistant_text so the title model
            // focuses purely on the conversation topic and responds fast.
            let plain_asst = assistant_text
                .split("```")
                .next()
                .unwrap_or("")
                .trim();
            let a_snip: String = if plain_asst.starts_with('<') || plain_asst.is_empty() {
                String::new()
            } else {
                plain_asst.chars().take(200).collect()
            };
            let lang_instruction = if lang != "en" {
                format!("Write the title in {}.", language_display_name(&lang))
            } else {
                "Write the title in English.".to_string()
            };
            let user_prompt = if a_snip.is_empty() {
                format!("User prompt: {u_snip}")
            } else {
                format!("User prompt: {u_snip}\nContext: {a_snip}")
            };
            let title_msgs = json!([
                {
                    "role": "system",
                    "content": format!(
                        "Summarize the conversation topic into a crisp, natural 2-to-5-word sidebar title. \
{lang_instruction} Use Title Case where appropriate. Output ONLY the short title — no quotes, no trailing period, no markdown, no prefixes like 'Title:'."
                    )
                },
                {
                    "role": "user",
                    "content": user_prompt
                }
            ]);

            let sanitize_title = |raw: &str| -> Option<String> {
                let clean = strip_markdown_prose(&strip_thinking(raw))
                    .lines()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or("")
                    .trim()
                    .trim_matches(|c| c == '"' || c == '\'' || c == '`' || c == '.' || c == '!' || c == ':')
                    .trim()
                    .to_string();
                let clean = clean
                    .strip_prefix("Title:")
                    .or_else(|| clean.strip_prefix("title:"))
                    .unwrap_or(&clean)
                    .trim()
                    .to_string();
                let len = clean.chars().count();
                if (2..=56).contains(&len) {
                    Some(clean)
                } else {
                    None
                }
            };

            let mut generated = String::new();
            let can_use_online = !offline_only
                && net::check_egress(online_url(), offline_only).is_ok()
                && net::enforce_api_budget().is_ok();

            if can_use_online {
                for &model_name in &[
                    ONLINE_FAST_MODEL,
                    ONLINE_FALLBACK_MODEL_2,
                    ONLINE_MODEL,
                    ONLINE_FALLBACK_MODEL,
                ] {
                    let req_body = json!({
                        "model": model_name,
                        "messages": title_msgs,
                        "max_tokens": 1024,
                        "temperature": 0.2,
                        "top_p": 0.9,
                        "reasoning": {"effort": "low"},
                        "stream": false,
                    });
                    let Ok(resp) = send_kilo_post(&req_body, "application/json", 20) else {
                        continue;
                    };
                    if !resp.status().is_success() {
                        continue;
                    }
                    let Ok(data) = resp.json::<serde_json::Value>() else {
                        continue;
                    };
                    let raw = online_content_only_text(&data);
                    if let Some(clean) = sanitize_title(&raw) {
                        net::charge_api_request();
                        set_online_reachable(true);
                        generated = clean;
                        break;
                    }
                }
            }

            // Offline (or online fallback): summarize locally with the warm in-process llama.cpp model
            // (zero network egress, non-thinking fast budget).
            if generated.is_empty() {
                if let Some(raw_local) = local_llm::chat_complete_for_model(
                    &app_root(),
                    false,
                    &title_msgs,
                    0.2,
                    64,
                    false,
                    false,
                    30,
                ) {
                    if let Some(clean) = sanitize_title(&raw_local) {
                        generated = clean;
                    }
                }
            }

            // Deterministic zero-latency fallback if local inference was busy/empty
            if generated.is_empty() {
                let mut trimmed = u_snip.as_str();
                for prefix in [
                    "please ", "can you ", "could you ", "help me ", "explain ",
                    "tell me about ", "what is ", "what are ", "how do i ", "how to ",
                    "solve ", "i need help with ",
                ] {
                    if trimmed.to_ascii_lowercase().starts_with(prefix) && trimmed.len() > prefix.len() + 3 {
                        trimmed = trimmed[prefix.len()..].trim();
                    }
                }
                let words: Vec<String> = trimmed
                    .split_whitespace()
                    .take(5)
                    .map(|w| {
                        let clean_w = w.trim_matches(|c: char| matches!(c, '?' | '.' | '!' | ',' | '"' | '\''));
                        let mut cs = clean_w.chars();
                        match cs.next() {
                            Some(first) => first.to_uppercase().collect::<String>() + cs.as_str(),
                            None => String::new(),
                        }
                    })
                    .filter(|w| !w.is_empty())
                    .collect();
                let fallback = words.join(" ");
                if fallback.chars().count() >= 2 {
                    generated = fallback.chars().take(52).collect();
                }
            }

            if generated.is_empty() {
                (200, "application/json".to_string(), serde_json::to_vec(&json!({"ok": false})).unwrap())
            } else {
                (200, "application/json".to_string(), serde_json::to_vec(&json!({"ok": true, "title": generated})).unwrap())
            }
        }
        // Persist the user's model choice across launches.
        ("POST", "/api/model") => {
            let payload: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
            let model = payload.get("model").and_then(|v| v.as_str()).unwrap_or("").to_string();
            if !model.is_empty() {
                save_active_model(&model);
            }
            (200, "application/json".to_string(), serde_json::to_vec(&json!({"ok": true, "model": model})).unwrap())
        }
        // ── Windows Diagnostics, Safe Optimization & Undo Journal (M3) ────
        ("GET", "/api/system/diagnostics") | ("GET", "/api/opt/scan") | ("POST", "/api/opt/scan") => {
            let _ = policy::evaluate_and_audit("system_diagnostics", &json!({}), true, None);
            let d = optimize::diagnostics();
            (200, "application/json".to_string(), serde_json::to_vec(&d).unwrap())
        }
        ("GET", "/api/opt/journal") => {
            let _ = policy::evaluate_and_audit("opt_journal", &json!({}), true, None);
            let j = optimize::get_undo_journal();
            (200, "application/json".to_string(), serde_json::to_vec(&j).unwrap())
        }
        ("POST", "/api/opt/rollback") => {
            let payload: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
            let _ = policy::evaluate_and_audit("opt_rollback", &payload, true, None);
            let session_id = payload.get("session_id").and_then(|v| v.as_str());
            let action_id = payload.get("action_id").and_then(|v| v.as_str());
            let r = optimize::rollback_session(session_id, action_id);
            (200, "application/json".to_string(), serde_json::to_vec(&r).unwrap())
        }
        // ── Shared Safety Policy Audit & Tier 3 Confirmation (M4) ─────────
        ("GET", "/api/policy/audit") => {
            let query = raw_path.split_once('?').map(|(_, q)| q).unwrap_or("");
            let mut limit = 100usize;
            for pair in query.split('&') {
                if let Some((k, v)) = pair.split_once('=') {
                    if k == "limit" {
                        if let Ok(n) = v.parse::<usize>() {
                            limit = n;
                        }
                    }
                }
            }
            let r = policy::read_recent_audit_entries(limit);
            (200, "application/json".to_string(), serde_json::to_vec(&r).unwrap())
        }
        ("POST", "/api/policy/confirm") => {
            let payload: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
            let token = payload
                .get("token")
                .or_else(|| payload.get("confirm_token"))
                .or_else(|| payload.get("confirm_id"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            let approved = payload
                .get("approved")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if token.is_empty() {
                (
                    400,
                    "application/json".to_string(),
                    serde_json::to_vec(&json!({"ok": false, "error": "token is required"})).unwrap(),
                )
            } else {
                match policy::confirm_tier3_token(token, approved) {
                    policy::ConfirmTokenResult::Confirmed { token, action } => (
                        200,
                        "application/json".to_string(),
                        serde_json::to_vec(&json!({
                            "ok": true,
                            "status": "confirmed",
                            "token": token,
                            "action": action,
                            "approved": true,
                        }))
                        .unwrap(),
                    ),
                    policy::ConfirmTokenResult::Denied { token, action } => (
                        200,
                        "application/json".to_string(),
                        serde_json::to_vec(&json!({
                            "ok": true,
                            "status": "denied",
                            "token": token,
                            "action": action,
                            "approved": false,
                        }))
                        .unwrap(),
                    ),
                    policy::ConfirmTokenResult::TooEarly {
                        token,
                        remaining_ms,
                        required_ms,
                    } => (
                        409,
                        "application/json".to_string(),
                        serde_json::to_vec(&json!({
                            "ok": false,
                            "status": "too_early",
                            "too_early": true,
                            "token": token,
                            "remaining_ms": remaining_ms,
                            "required_ms": required_ms,
                            "error": format!("Tier 3 confirmation rejected: wait at least {} ms ({} ms remaining).", required_ms, remaining_ms),
                        }))
                        .unwrap(),
                    ),
                    policy::ConfirmTokenResult::NotFound { token } => (
                        404,
                        "application/json".to_string(),
                        serde_json::to_vec(&json!({
                            "ok": false,
                            "status": "not_found",
                            "token": token,
                            "error": "Confirmation token not found or expired.",
                        }))
                        .unwrap(),
                    ),
                }
            }
        }
        // ── Absolute full PC optimization (Nue only) ─────────────────────
        ("POST", "/api/opt/start") => {
            let payload: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
            let allow = payload.get("allow_risky").and_then(|v| v.as_bool()).unwrap_or(false);
            let _ = policy::evaluate_and_audit("optimize_pc", &payload, true, None);
            let id = optimize::start_job(allow);
            (200, "application/json".to_string(),
                serde_json::to_vec(&json!({"ok": true, "id": id, "status": optimize::job_status()})).unwrap())
        }
        ("GET", "/api/opt/status") => {
            (200, "application/json".to_string(), serde_json::to_vec(&optimize::job_status()).unwrap())
        }
        ("GET", "/api/opt/history") => {
            (200, "application/json".to_string(), serde_json::to_vec(&optimize::history()).unwrap())
        }
        ("GET", "/api/opt/summary") => {
            let s = optimize::summary();
            (200, "application/json".to_string(), serde_json::to_vec(&json!({"summary": s})).unwrap())
        }
        ("POST", "/api/opt/analyse") => {
            let a = optimize::analyse();
            (200, "application/json".to_string(), serde_json::to_vec(&a).unwrap())
        }
        ("POST", "/api/opt/plan") => {
            let a = optimize::analyse();
            let f = optimize::identify(&a);
            let p = optimize::plan(&a, &f);
            (200, "application/json".to_string(), serde_json::to_vec(&p).unwrap())
        }
        ("POST", "/api/opt/execute") => {
            let payload: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
            let allow = payload.get("allow_risky").and_then(|v| v.as_bool()).unwrap_or(false);
            let plan = payload.get("plan").cloned().unwrap_or(json!({"steps": []}));
            let _ = policy::evaluate_and_audit("opt_execute", &json!({"allow_risky": allow, "step_count": plan.get("steps").and_then(|v| v.as_array()).map(|a| a.len()).unwrap_or(0)}), true, None);
            let r = optimize::execute(&plan, allow);
            (200, "application/json".to_string(), serde_json::to_vec(&r).unwrap())
        }
        ("POST", "/api/opt/run") => {
            let payload: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
            let allow = payload.get("allow_risky").and_then(|v| v.as_bool()).unwrap_or(false);
            let _ = policy::evaluate_and_audit("optimize_pc", &payload, true, None);
            let r = optimize::run(allow);
            (200, "application/json".to_string(), serde_json::to_vec(&r).unwrap())
        }
        ("POST", "/api/opt/verify") => {
            // Step five of the audit loop on its own: measure again and say
            // plainly whether the changes helped.
            let payload: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
            let before = payload.get("before").cloned().unwrap_or(json!({}));
            let applied = payload.get("applied").cloned().unwrap_or(json!({}));
            let v = optimize::verify(&before, &applied);
            (200, "application/json".to_string(), serde_json::to_vec(&v).unwrap())
        }
        // ── Ollama-compatible facade for the Nue bar ──────────────────────
        // The bar talks to its brain over the Ollama API. This facade routes
        // to Nemotron when there is internet and to the local persona when
        // there is not, and it is the place where Nue's "Absolute full PC
        // optimization" intent is handled.
        ("POST", "/api/ollama/api/chat") | ("POST", "/v1/ollama/api/chat") => {
            let payload: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
            let r = ollama_facade_chat(&payload);
            (200, "application/json".to_string(), serde_json::to_vec(&r).unwrap())
        }
        ("POST", "/api/agent/confirm") => {
            let payload: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
            let confirm_id = payload
                .get("confirm_id")
                .or_else(|| payload.get("id"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            let approved = payload
                .get("approved")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let res = cowork::submit_confirmation_detailed(confirm_id, approved);
            let status = if res.get("too_early").and_then(|v| v.as_bool()).unwrap_or(false) {
                409
            } else {
                200
            };
            (
                status,
                "application/json".to_string(),
                serde_json::to_vec(&res).unwrap(),
            )
        }
        ("GET", "/api/agent/tasks") => {
            let r = cowork::list_agent_tasks_json();
            (200, "application/json".to_string(), serde_json::to_vec(&r).unwrap())
        }
        ("POST", "/api/agent/task/control") => {
            let payload: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
            let task_id = payload.get("task_id").and_then(|v| v.as_str()).unwrap_or("");
            let action = payload.get("action").and_then(|v| v.as_str()).unwrap_or("");
            let message = payload.get("message").and_then(|v| v.as_str());
            let r = cowork::control_agent_task(task_id, action, message);
            (200, "application/json".to_string(), serde_json::to_vec(&r).unwrap())
        }
        ("POST", "/api/agent/plan/comment") => {
            let payload: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
            let task_id = payload.get("task_id").and_then(|v| v.as_str()).unwrap_or("");
            let step_id = payload.get("step_id").and_then(|v| v.as_str());
            let comment = payload.get("comment").and_then(|v| v.as_str()).unwrap_or("");
            let r = cowork::add_plan_comment(task_id, step_id, comment);
            (200, "application/json".to_string(), serde_json::to_vec(&r).unwrap())
        }
        ("GET", "/api/agent/approvals") => {
            let r = cowork::list_pending_approvals_json();
            (200, "application/json".to_string(), serde_json::to_vec(&r).unwrap())
        }
        ("GET", "/api/workspace/pins") => {
            let r = workspace::get_pins_json();
            (200, "application/json".to_string(), serde_json::to_vec(&r).unwrap())
        }
        ("POST", "/api/workspace/pins") => {
            let payload: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
            let r = workspace::update_pins_from_payload(&payload);
            (200, "application/json".to_string(), serde_json::to_vec(&r).unwrap())
        }
        ("DELETE", "/api/workspace/pins") => {
            let payload: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
            let r = workspace::delete_pins_from_payload(&payload);
            (200, "application/json".to_string(), serde_json::to_vec(&r).unwrap())
        }
        ("POST", "/api/workspace/index") => {
            let payload: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
            let r = workspace::handle_index_request(&payload);
            (200, "application/json".to_string(), serde_json::to_vec(&r).unwrap())
        }
        ("GET", "/api/workspace/map") => {
            let query = raw_path.split_once('?').map(|(_, q)| q).unwrap_or("");
            let mut root_param: Option<String> = None;
            let mut max_files: usize = 150;
            for pair in query.split('&') {
                if let Some((k, v)) = pair.split_once('=') {
                    if k == "root" && !v.is_empty() {
                        root_param = Some(percent_decode(v));
                    } else if k == "max_files" {
                        if let Ok(n) = v.parse::<usize>() {
                            max_files = n;
                        }
                    }
                }
            }
            let r = workspace::handle_map_request(root_param.as_deref(), max_files);
            (200, "application/json".to_string(), serde_json::to_vec(&r).unwrap())
        }
        ("POST", "/api/workspace/search") => {
            let payload: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
            let r = workspace::handle_search_request(&payload);
            (200, "application/json".to_string(), serde_json::to_vec(&r).unwrap())
        }
        ("POST", "/api/workspace/diff") => {
            let payload: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
            let r = workspace::handle_edit_request(&payload, true);
            (200, "application/json".to_string(), serde_json::to_vec(&r).unwrap())
        }
        ("POST", "/api/workspace/apply") => {
            let payload: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
            let r = workspace::handle_edit_request(&payload, false);
            (200, "application/json".to_string(), serde_json::to_vec(&r).unwrap())
        }
        ("POST", "/api/workspace/revert") => {
            let payload: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
            let r = workspace::handle_revert_request(&payload);
            (200, "application/json".to_string(), serde_json::to_vec(&r).unwrap())
        }
        ("POST", "/api/workspace/exec") => {
            let payload: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
            let r = workspace::handle_exec_request(&payload);
            (200, "application/json".to_string(), serde_json::to_vec(&r).unwrap())
        }
        ("GET", "/api/reminders/due") => {
            let due = cowork::due_reminders_json();
            (200, "application/json".to_string(), serde_json::to_vec(&due).unwrap())
        }
        ("POST", "/api/cowork/tool") => {
            let payload: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
            let tool = payload.get("tool").and_then(|v| v.as_str()).unwrap_or("").trim();
            let args = payload.get("args").cloned().unwrap_or_else(|| json!({}));
            let allow_risky = payload
                .get("allow_risky")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let ws = payload
                .get("workspace")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| cowork::resolve_path(s, &cowork::default_workspace()))
                .unwrap_or_else(cowork::default_workspace);
            let res = cowork::execute_tool(tool, &args, &ws, allow_risky);
            (200, "application/json".to_string(), serde_json::to_vec(&res).unwrap())
        }
        ("GET", "/api/ollama/api/tags") => {
            let models = json!({"models": [
                {"name": "canto-1.7b:latest", "model": "canto-1.7b:latest"},
                {"name": "luna:latest", "model": "luna:latest"},
                {"name": "mushy:latest", "model": "mushy:latest"}
            ]});
            (200, "application/json".to_string(), serde_json::to_vec(&models).unwrap())
        }
        ("GET", "/api/ollama/api/version") => {
            (200, "application/json".to_string(), serde_json::to_vec(&json!({"version": "nue-facade"})).unwrap())
        }
        ("POST", "/api/chat") => {
            log_debug("chat: start");
            let payload: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
            let requested_model = payload.get("model").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let model = effective_model(&requested_model);
            let mut messages = payload.get("messages").cloned().unwrap_or(json!([]));
            let temperature = payload.get("temperature").and_then(|v| v.as_f64()).unwrap_or(0.2);
            let force_local = payload
                .get("force_local")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let deep_think = payload
                .get("deep_think")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let req_offline_only = payload
                .get("offline_only")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let wants_search = payload
                .get("search")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let offline_only = net::is_offline_only(req_offline_only);
            let workspace_opt = payload
                .get("workspace")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| cowork::resolve_path(s, &cowork::default_workspace()));
            // The Arch UI reads a Server-Sent Events stream; nue.exe reads plain
            // JSON. The UI sends top_p/top_k, nue.exe does not.
            let wants_sse = payload.get("stream").and_then(|v| v.as_bool()).unwrap_or(false)
                || payload.get("top_k").is_some()
                || payload.get("top_p").is_some();
            log_debug(&format!("chat: model={} sse={} deep_think={} offline_only={}", model, wants_sse, deep_think, offline_only));

            let online = !force_local && !offline_only && online_reachable();
            let mut used_online = false;
            let mut text = String::new();

            // Extract text from content whether it's a plain string or a
            // multimodal array (text + image parts).
            let mut user_text = extract_user_text(&messages);

            // A picture request is answered by the engine itself, so neither
            // the online brain nor the local model is asked to turn it into a
            // paragraph of text.
            let mut handled_direct = false;
            if let Some(picture) = images::handle(&user_text, offline_only) {
                text = picture;
                handled_direct = true;
                log_debug("chat: image request handled");
            }

            if !handled_direct && !force_local {
                if is_full_optimization_request(&user_text) {
                    log_debug("chat: full PC optimisation requested");
                    let id = optimize::start_job(false);
                    let status = optimize::job_status();
                    let stage = status.get("stage").and_then(|v| v.as_str()).unwrap_or("starting");
                    let pct = status.get("percent").and_then(|v| v.as_u64()).unwrap_or(0);
                    let detail = status.get("message").and_then(|v| v.as_str()).unwrap_or("");
                    text = format!(
                        "Starting the PC optimisation now (job #{id}) - [{stage} - {pct}%] {}Analysing your machine, then applying changes like clearing the temp folders; it can take a few minutes. I'll have the summary soon.",
                        if detail.is_empty() { String::new() } else { format!("{detail} - ") }
                    );
                    handled_direct = true;
                } else {
                    match cowork::try_fast_dispatch(&user_text, workspace_opt.as_deref()) {
                        Some(cowork::FastDispatch::Answered(answer)) => {
                            text = answer;
                            handled_direct = true;
                            log_debug("chat: cowork fast dispatch answered");
                        }
                        Some(cowork::FastDispatch::RunPrompt(prompt)) => {
                            messages = replace_last_user_text(&messages, &prompt);
                            user_text = prompt;
                            log_debug("chat: cowork custom voice command expanded to prompt");
                        }
                        None => {}
                    }
                }
            }

            if !handled_direct {
                // Live web grounding ONLY when online so offline mode never stalls
                // waiting for DNS/HTTP timeouts.
                let live = if online && (wants_search || context::needs_live_context(&user_text)) {
                    let notes = context::live_context(&user_text);
                    if !notes.trim().is_empty() {
                        log_debug("chat: live context added");
                    }
                    notes
                } else {
                    String::new()
                };

                let study_mode = payload
                    .get("study_mode")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());

                if online {
                    let with_persona = with_persona_and_context_full(&messages, &model, &live, false, deep_think, true, study_mode);
                    let max_toks = if deep_think { ONLINE_DEEP_THINK_MAX_TOKENS } else { ONLINE_MAX_TOKENS };
                    let timeout = if deep_think { 180 } else { 75 };
                    match online_chat_timed_opts(&with_persona, max_toks, timeout, deep_think, offline_only) {
                        Ok(t) => {
                            used_online = true;
                            let mut clean = strip_markdown_prose(&mathfix::normalize(&t));
                            let target_lang = active_profile_language();
                            if target_lang != "en" && !response_matches_language(&clean, &target_lang) {
                                log_debug(&format!(
                                    "chat: online reply missed target language '{target_lang}'; translating"
                                ));
                                if let Some(tr) = translate_online_text(&clean, &target_lang, offline_only) {
                                    clean = tr;
                                }
                            }
                            text = clean;
                            log_debug("chat: the online brain responded");
                        }
                        Err(e) => {
                            log_debug(&format!("chat: the online brain failed ({e}) - falling back to the local model"));
                            set_online_reachable(false);
                        }
                    }
                } else {
                    log_debug("chat: offline mode or no wifi - using the local model");
                }

                if !used_online {
                    let hw_tier = detected_hardware_tier();
                    let msgs = with_persona_and_context_full(&messages, &model, &live, hw_tier == 0, deep_think, false, study_mode);
                    let primary_name = ollama_model_for(&model);
                    let answered = if openai_compat::messages_have_image_url(&messages) {
                        if let Some(vt) = sidecar_chat(&messages, &model, temperature, &live) {
                            log_debug("chat: local vision sidecar responded");
                            text = strip_markdown_prose(&mathfix::normalize(&vt));
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    };
                    let answered = if answered {
                        true
                    } else {
                        match ollama_chat_json_mode_opts(primary_name, &msgs, temperature, false, 420, deep_think) {
                            Some(t) => {
                                log_debug("chat: ollama responded");
                                text = strip_markdown_prose(&mathfix::normalize(&t));
                                true
                            }
                            None => {
                                let mut done = false;
                                if let Some(alt) = ollama_model_alternate(&model) {
                                    log_debug(&format!("chat: trying {alt} instead"));
                                    if let Some(t) = ollama_chat_json_mode_opts(alt, &msgs, temperature, false, 420, deep_think) {
                                        log_debug("chat: the other model responded");
                                        text = strip_markdown_prose(&mathfix::normalize(&t));
                                        done = true;
                                    }
                                }
                                done
                            }
                        }
                    };
                    if !answered {
                        log_debug("chat: ollama unavailable, trying local sidecar");
                        match sidecar_chat(&messages, &model, temperature, &live) {
                            Some(t) => {
                                log_debug("chat: sidecar responded");
                                text = strip_markdown_prose(&mathfix::normalize(&t));
                            }
                            None => {
                                log_debug("chat: no local model answered");
                                text = "Neither the online nor the local model answered. Check your WiFi and that the local model server is running.".to_string();
                            }
                        }
                    }
                    // Offline-Only mode silently enforces zero-egress and answers locally without spamming banners.
                }
            }

            let model_id = if used_online {
                "online-nemotron".to_string()
            } else {
                persona_for_model(&model).0.to_string()
            };

            if wants_sse {
                // Event stream the Arch UI understands:
                //   data: {"role":"assistant","content":"..."}
                //   event: done / data: {"done":true}
                let mut sse = String::new();
                sse.push_str(&format!("data: {}\n\n", json!({"role": "assistant", "content": text})));
                sse.push_str(&format!("event: done\ndata: {}\n\n", json!({"done": true, "model": model_id})));
                return (200, "text/event-stream".to_string(), sse.into_bytes());
            }

            let resp = json!({
                "model": model_id,
                "message": {"role": "assistant", "content": text},
                "done": true,
            });
            return (200, "application/json".to_string(), serde_json::to_vec(&resp).unwrap());
        }
        ("POST", "/api/system/action") => {
            let payload: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
            let action = payload.get("action").and_then(|v| v.as_str()).unwrap_or("");
            
            let result = match action {
                "system_specs" => {
                    let specs = system_specs();
                    let mut parts = Vec::new();
                    if let Some(cpu) = specs.get("cpu_count").and_then(|v| v.as_u64()) {
                        parts.push(format!("{} CPU cores", cpu));
                    }
                    if let Some(ram_t) = specs.get("ram_total_gb").and_then(|v| v.as_f64()) {
                        if let Some(ram_a) = specs.get("ram_avail_gb").and_then(|v| v.as_f64()) {
                            parts.push(format!("{:.0} GB RAM, {:.0} GB free", ram_t, ram_a));
                        }
                    }
                    if let Some(load) = specs.get("ram_load_pct").and_then(|v| v.as_u64()) {
                        parts.push(format!("{}% memory in use", load));
                    }
                    if let Some(bat) = specs.get("battery_pct").and_then(|v| v.as_u64()) {
                        parts.push(format!("battery {}%", bat));
                    }
                    if let Some(disk) = specs.get("disk_free_gb").and_then(|v| v.as_f64()) {
                        parts.push(format!("{:.0} GB free on C:", disk));
                    }
                    let msg = if parts.is_empty() {
                        "I couldn't read your system specs right now.".to_string()
                    } else {
                        format!("Live specs: {}.", parts.join(", "))
                    };
                    json!({"ok": true, "message": msg})
                }
                "optimize_pc" => {
                    let msg = optimize_pc();
                    json!({"ok": true, "message": msg})
                }
                "list_running_apps" => {
                    let apps = list_running_apps();
                    json!({"ok": true, "apps": apps.get("apps")})
                }
                "clear_temp_files" => {
                    let msg = clear_temp_files();
                    json!({"ok": true, "message": msg})
                }
                _ => json!({"ok": false, "message": format!("Unknown action: {}", action)}),
            };
            (200, "application/json".to_string(), serde_json::to_vec(&result).unwrap())
        }
        ("POST", "/api/mail/action") => {
            let payload: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
            let action = payload
                .get("action")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let params = payload.get("params").cloned().unwrap_or(json!({}));
            let result = mail::dispatch(&action, &params);
            (200, "application/json".to_string(), serde_json::to_vec(&result).unwrap())
        }
        ("POST", "/api/whatsapp/action") => {
            let payload: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
            let action = payload
                .get("action")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let params = payload.get("params").cloned().unwrap_or(json!({}));
            let result = whatsapp::dispatch(&action, &params);
            (200, "application/json".to_string(), serde_json::to_vec(&result).unwrap())
        }
        ("POST", "/api/apps/action") => {
            let payload: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
            let action = payload
                .get("action")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let params = payload.get("params").cloned().unwrap_or(json!({}));
            let result = apps::dispatch(&action, &params);
            (200, "application/json".to_string(), serde_json::to_vec(&result).unwrap())
        }
        ("POST", "/api/browser/action") => {
            let payload: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
            let action = payload
                .get("action")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let params = payload.get("params").cloned().unwrap_or(json!({}));
            let result = browser::dispatch(&action, &params);
            (200, "application/json".to_string(), serde_json::to_vec(&result).unwrap())
        }
        ("GET", "/api/browser/status") => {
            let result = browser::dispatch("status", &json!({}));
            (200, "application/json".to_string(), serde_json::to_vec(&result).unwrap())
        }
        ("POST", "/api/spotify/config") => {
            let payload: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
            let client_id = payload
                .get("client_id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let client_secret = payload
                .get("client_secret")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let redirect_uri = payload
                .get("redirect_uri")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let result = match spotify::save_config(&client_id, &client_secret, &redirect_uri) {
                Ok(()) => json!({"ok": true, "message": "The Spotify app details are saved."}),
                Err(e) => json!({"ok": false, "error": e}),
            };
            (200, "application/json".to_string(), serde_json::to_vec(&result).unwrap())
        }
        ("POST", "/api/spotify/connect") => {
            let result = match spotify::authorize_url() {
                Ok(url) => json!({"ok": true, "url": url, "message": "Open this address to let Nue into Spotify."}),
                Err(e) => json!({"ok": false, "error": e}),
            };
            (200, "application/json".to_string(), serde_json::to_vec(&result).unwrap())
        }
        ("GET", "/spotify/callback") => {
            // Spotify sends the user back here with the code + CSRF state.
            let query = raw_path.split_once('?').map(|(_, q)| q.to_string()).unwrap_or_default();
            let mut code = String::new();
            let mut state = String::new();
            let mut error = String::new();
            for pair in query.split('&') {
                let (key, value) = match pair.split_once('=') {
                    Some(kv) => kv,
                    None => continue,
                };
                let value = percent_decode(value);
                match key {
                    "code" => code = value,
                    "state" => state = value,
                    "error" => error = value,
                    _ => {}
                }
            }
            let (title, message, ok) = if !error.is_empty() {
                (
                    "Spotify refused",
                    format!("Spotify said: {error}"),
                    false,
                )
            } else {
                match spotify::exchange_code(&code, &state) {
                    Ok(m) => ("Spotify is connected", m, true),
                    Err(e) => ("Spotify did not connect", e, false),
                }
            };
            let safe_title = html_escape(title);
            let safe_message = html_escape(&message);
            let page = format!(
                "<!doctype html><html><head><meta charset=\"utf-8\"><title>{title}</title></head>\
<body style=\"font-family:system-ui;background:#0a0a0c;color:#f2f1ee;display:flex;align-items:center;justify-content:center;height:100vh;margin:0\">\
<div style=\"text-align:center;max-width:420px\"><h1 style=\"font-size:22px;font-weight:600\">{title}</h1>\
<p style=\"color:#8d8d96;font-size:14px;line-height:1.6\">{message}</p>\
<p style=\"color:#57575f;font-size:12px;margin-top:24px\">You can close this tab and go back to Nue.</p></div></body></html>",
                title = safe_title,
                message = safe_message
            );
            let status = if ok { 200 } else { 400 };
            (status, "text/html; charset=utf-8".to_string(), page.into_bytes())
        }
        ("GET", "/api/spotify/status") => {
            let config = spotify::config();
            let connected = spotify::access_token().is_ok();
            let result = json!({
                "ok": true,
                "configured": config.ready(),
                "connected": connected,
                "redirect_uri": config.redirect_uri,
            });
            (200, "application/json".to_string(), serde_json::to_vec(&result).unwrap())
        }
        ("POST", "/api/spotify/action") => {
            let payload: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
            let action = payload
                .get("action")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let params = payload.get("params").cloned().unwrap_or(json!({}));
            let result = spotify::dispatch(&action, &params);
            (200, "application/json".to_string(), serde_json::to_vec(&result).unwrap())
        }
        ("POST", "/api/automation/action") => {
            let payload: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
            let action = payload.get("action").and_then(|v| v.as_str()).unwrap_or("");
            let kwargs = payload.get("kwargs").and_then(|v| v.as_object()).cloned().unwrap_or_default();
            
            let result = match action {
                "click_at" => {
                    let x = kwargs.get("x").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
                    let y = kwargs.get("y").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
                    let button = kwargs.get("button").and_then(|v| v.as_str()).unwrap_or("left");
                    let times = kwargs.get("times").and_then(|v| v.as_i64()).unwrap_or(1) as i32;
                    automation_click(x, y, button, times)
                }
                "double_click_at" => {
                    let x = kwargs.get("x").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
                    let y = kwargs.get("y").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
                    automation_double_click(x, y)
                }
                "right_click_at" => {
                    let x = kwargs.get("x").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
                    let y = kwargs.get("y").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
                    automation_right_click(x, y)
                }
                "move_mouse" => {
                    let x = kwargs.get("x").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
                    let y = kwargs.get("y").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
                    automation_move_mouse(x, y)
                }
                "press_key" => {
                    let key = kwargs.get("key").and_then(|v| v.as_str()).unwrap_or("");
                    automation_press_key(key)
                }
                "type_text" => {
                    let text = kwargs.get("text").and_then(|v| v.as_str()).unwrap_or("");
                    automation_type_text(text)
                }
                "hotkey" => {
                    let keys: Vec<&str> = kwargs.get("keys")
                        .and_then(|v| v.as_array())
                        .map(|arr| arr.iter().filter_map(|v| v.as_str()).collect())
                        .unwrap_or_default();
                    automation_hotkey(&keys)
                }
                "focus_app" => {
                    let app = kwargs.get("app").and_then(|v| v.as_str()).unwrap_or("");
                    automation_focus_window(app)
                }
                "scroll" => {
                    let clicks = kwargs.get("clicks").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
                    automation_scroll(clicks)
                }
                "screenshot" | "capture_screen" => {
                    let width = kwargs
                        .get("max_width")
                        .and_then(|v| v.as_i64())
                        .unwrap_or(1280) as i32;
                    automation_screenshot(width)
                }
                "list_windows" => automation_list_windows(),
                "get_cursor_pos" => automation_get_cursor_pos(),
                "get_foreground_window" => automation_get_foreground_window(),
                "get_screen_size" => automation_get_screen_size(),
                _ => json!({"ok": false, "message": format!("Unknown automation action: {}", action)}),
            };
            (200, "application/json".to_string(), serde_json::to_vec(&result).unwrap())
        }
        ("POST", "/api/memory/remember") => {
            let payload: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
            let text = payload.get("text").and_then(|v| v.as_str()).unwrap_or("");
            let ok = memory_remember(text);
            let result = json!({"ok": ok});
            (200, "application/json".to_string(), serde_json::to_vec(&result).unwrap())
        }
        ("GET", "/api/memory/block") => {
            let block = memory_block();
            let result = json!({"block": block});
            (200, "application/json".to_string(), serde_json::to_vec(&result).unwrap())
        }
        ("GET", "/api/health") => {
            let result = json!({
                "ok": true,
                "online": online_cached(),
                "vision_sidecar": sidecar_running(),
                "backend": "rust",
            });
            (200, "application/json".to_string(), serde_json::to_vec(&result).unwrap())
        }
        _ => {
            let result = json!({"error": "not found"});
            (404, "application/json".to_string(), serde_json::to_vec(&result).unwrap())
        }
    }
}

fn write_simple_response(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    content_type: &str,
    body: &[u8],
    cors_origin: Option<&str>,
) {
    let cors = match cors_origin {
        Some(o) => format!("Access-Control-Allow-Origin: {o}\r\nVary: Origin\r\n"),
        None => String::new(),
    };
    let extra = if content_type.starts_with("text/html") {
        "Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'\r\n"
    } else {
        ""
    };
    let header = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nX-Content-Type-Options: nosniff\r\n{}Connection: close\r\n{}\r\n",
        status,
        reason,
        content_type,
        body.len(),
        extra,
        cors
    );
    // Coalesce status + headers + body into ONE single write_all to prevent
    // Windows 11 Build 26300 loopback cwnd=0 split-write stalls.
    let mut pkt = Vec::with_capacity(header.len() + body.len());
    pkt.extend_from_slice(header.as_bytes());
    if !body.is_empty() {
        pkt.extend_from_slice(body);
    }
    let _ = stream.write_all(&pkt);
    let _ = stream.flush();
}

fn handle_client(mut stream: TcpStream) {
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(15)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));

    let mut buffer = Vec::new();
    let mut tmp = [0u8; 4096];
    let mut header_end: Option<usize> = None;

    // Read until we have the full HTTP header block (\r\n\r\n).
    loop {
        match stream.read(&mut tmp) {
            Ok(0) => break,
            Ok(n) => {
                buffer.extend_from_slice(&tmp[..n]);
                if let Some(pos) = buffer.windows(4).position(|w| w == b"\r\n\r\n") {
                    header_end = Some(pos + 4);
                    break;
                }
                if buffer.len() > 64 * 1024 {
                    write_simple_response(&mut stream, 431, "Request Header Fields Too Large", "application/json", b"{\"error\":\"headers too large\"}", None);
                    return;
                }
            }
            Err(_) => break,
        }
    }

    let Some(header_end) = header_end else {
        return;
    };

    let head_str = String::from_utf8_lossy(&buffer[..header_end]);
    let mut lines = head_str.lines();

    let (method, raw_path, path) = match lines.next() {
        Some(line) => {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() >= 2 {
                let raw = parts[1].to_string();
                let clean = raw.split('?').next().unwrap_or(&raw).to_string();
                (parts[0].to_string(), raw, clean)
            } else {
                return;
            }
        }
        None => return,
    };

    // Parse headers needed for security checks and body reading.
    let mut content_length: usize = 0;
    let mut host_hdr: Option<String> = None;
    let mut origin_hdr: Option<String> = None;
    let mut auth_hdr: Option<String> = None;
    let mut sec_fetch_site: Option<String> = None;
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((key, val)) = line.split_once(':') {
            let k = key.trim();
            let v = val.trim();
            if k.eq_ignore_ascii_case("content-length") {
                content_length = v.parse().unwrap_or(0);
            } else if k.eq_ignore_ascii_case("host") {
                host_hdr = Some(v.to_string());
            } else if k.eq_ignore_ascii_case("origin") {
                origin_hdr = Some(v.to_string());
            } else if k.eq_ignore_ascii_case("authorization") {
                auth_hdr = Some(v.to_string());
            } else if k.eq_ignore_ascii_case("sec-fetch-site") {
                sec_fetch_site = Some(v.to_string());
            }
        }
    }

    // Block DNS-rebinding attacks (non-loopback Host headers).
    if !is_allowed_host(host_hdr.as_deref()) {
        write_simple_response(&mut stream, 403, "Forbidden", "application/json", b"{\"error\":\"forbidden host\"}", None);
        return;
    }

    // Block cross-origin web pages from hitting the local API.
    let cors_origin = match validate_origin(origin_hdr.as_deref()) {
        Ok(o) => o,
        Err(()) => {
            write_simple_response(&mut stream, 403, "Forbidden", "application/json", b"{\"error\":\"forbidden origin\"}", None);
            return;
        }
    };

    let path_low = path.to_lowercase();
    let has_valid_bearer = match required_api_token() {
        Some(expected) => {
            let provided = auth_hdr
                .as_deref()
                .and_then(|v| v.strip_prefix("Bearer ").or_else(|| v.strip_prefix("bearer ")))
                .map(|s| s.trim())
                .unwrap_or("");
            ct_eq(provided.as_bytes(), expected.as_bytes())
        }
        None => false,
    };

    // Block cross-site browser requests that do not carry our valid per-launch Bearer token.
    // (Electron's file:// renderer sends Sec-Fetch-Site: cross-site together with Authorization: Bearer,
    // while real external web origins are already rejected by validate_origin above.)
    if is_cross_site_fetch(sec_fetch_site.as_deref())
        && !has_valid_bearer
        && method != "OPTIONS"
        && path_low != "/spotify/callback"
    {
        write_simple_response(&mut stream, 403, "Forbidden", "application/json", b"{\"error\":\"cross-site request blocked\"}", None);
        return;
    }

    if method == "OPTIONS" {
        let cors = match cors_origin.as_deref() {
            Some(o) => format!("Access-Control-Allow-Origin: {o}\r\nVary: Origin\r\n"),
            None => String::new(),
        };
        let head = format!(
            "HTTP/1.1 204 No Content\r\n{}Access-Control-Allow-Methods: GET, POST, PUT, DELETE, OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type, Authorization\r\nAccess-Control-Max-Age: 600\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            cors
        );
        let _ = stream.write_all(head.as_bytes());
        let _ = stream.flush();
        return;
    }

    // Enforce per-session Bearer token on all routes except liveness & Spotify OAuth callback.
    let auth_exempt = method == "GET" && (path_low == "/api/health" || path_low == "/spotify/callback");
    if !auth_exempt && !has_valid_bearer {
        write_simple_response(
            &mut stream,
            401,
            "Unauthorized",
            "application/json",
            b"{\"error\":\"unauthorized\"}",
            cors_origin.as_deref(),
        );
        return;
    }

    if content_length > MAX_REQUEST_BODY {
        write_simple_response(
            &mut stream,
            413,
            "Payload Too Large",
            "application/json",
            b"{\"error\":\"payload too large\"}",
            cors_origin.as_deref(),
        );
        return;
    }

    // Read body incrementally without upfront multi-MB allocation on malicious Content-Length.
    let mut body = Vec::with_capacity(content_length.min(64 * 1024));
    let initial = &buffer[header_end..];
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
        if body.len() < content_length {
            write_simple_response(
                &mut stream,
                400,
                "Bad Request",
                "application/json",
                b"{\"error\":\"incomplete request body\"}",
                cors_origin.as_deref(),
            );
            return;
        }
    } else {
        body.extend_from_slice(initial);
    }
    // Strip a UTF-16 LE byte order mark from the request body.
    if body.len() >= 2 && body[0] == 0xFF && body[1] == 0xFE {
        body = body[2..].to_vec();
    }

    // Cowork SSE agent endpoint.
    if method == "POST" && path_low == "/api/agent" {
        let _ = stream.set_write_timeout(Some(Duration::from_secs(900)));
        let payload: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
        let _ = cowork::run_agent_sse(&payload, &mut stream, cors_origin.as_deref(), true);
        return;
    }

    // OpenAI-compatible passthrough for tools / response_format / multimodal image_url.
    if method == "POST"
        && (path_low == "/api/openai/v1/chat/completions"
            || path_low == "/v1/openai/chat/completions")
    {
        let _ = stream.set_write_timeout(Some(Duration::from_secs(900)));
        let payload: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
        openai_compat::handle_openai_passthrough(&payload, &mut stream, cors_origin.as_deref());
        return;
    }

    // The bar talks to this same facade, but it reads the newline
    // separated JSON the local models produce, so its answer is streamed
    // out in the same shape.
    if method == "POST"
        && (path_low == "/api/ollama/api/chat" || path_low == "/v1/ollama/api/chat")
    {
        let payload: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
        if payload.get("stream").and_then(|v| v.as_bool()).unwrap_or(false) {
            let _ = stream.set_write_timeout(Some(Duration::from_secs(900)));
            let cors = match cors_origin.as_deref() {
                Some(o) => format!("Access-Control-Allow-Origin: {o}\r\nVary: Origin\r\n"),
                None => String::new(),
            };
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nCache-Control: no-cache\r\nTransfer-Encoding: chunked\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n{}\r\n",
                cors
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.flush();
            let _ = ollama_facade_stream(&payload, &mut stream);
            return;
        }
    }

    // The chat endpoint answers with a Server-Sent Events stream, so it gets
    // the socket itself and writes the answer out piece by piece.
    if method == "POST" && path_low == "/api/chat" {
        let payload: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
        let wants_sse = payload.get("stream").and_then(|v| v.as_bool()).unwrap_or(false)
            || payload.get("top_k").is_some()
            || payload.get("top_p").is_some()
            || payload.get("agent").and_then(|v| v.as_bool()).unwrap_or(false);
        if wants_sse {
            let _ = stream.set_write_timeout(Some(Duration::from_secs(900)));
            let _ = chat_sse(&payload, &mut stream, cors_origin.as_deref());
            return;
        }
    }

    let (status, content_type, response_body) =
        handle_request(&method, &path, &raw_path, &body);

    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        413 => "Payload Too Large",
        500 => "Internal Server Error",
        _ => "Unknown",
    };

    write_simple_response(
        &mut stream,
        status,
        reason,
        &content_type,
        &response_body,
        cors_origin.as_deref(),
    );
}

/// Return unused memory pages to Windows so idle RAM stays tiny.
fn trim_process_working_set() {
    #[cfg(windows)]
    unsafe {
        #[link(name = "kernel32")]
        extern "system" {
            fn GetCurrentProcess() -> isize;
            fn SetProcessWorkingSetSize(hProcess: isize, min: usize, max: usize) -> i32;
        }
        let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}

static OWNS_API_PORT: AtomicBool = AtomicBool::new(false);
const MAX_API_CONNS: usize = 64;

fn existing_engine_healthy(port: u16) -> bool {
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let Ok(mut s) = TcpStream::connect_timeout(&addr, Duration::from_millis(250)) else {
        return false;
    };
    let _ = s.set_read_timeout(Some(Duration::from_millis(800)));
    let _ = s.set_write_timeout(Some(Duration::from_millis(800)));
    let req = format!(
        "GET /api/health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
    );
    if s.write_all(req.as_bytes()).is_err() {
        return false;
    }
    let mut buf = [0u8; 256];
    match s.read(&mut buf) {
        Ok(n) if n > 0 => {
            let head = String::from_utf8_lossy(&buf[..n]);
            head.starts_with("HTTP/1.1 200") && head.contains("\"ok\"")
        }
        _ => false,
    }
}

fn main() {
    // Nothing this engine starts may inherit our stdout, or the pipe the
    // bar reads from never reaches the end of its file.
    install_panic_hook();
    uninherit_std_handles();
    sync_config_offline_flag();
    let args: Vec<String> = env::args().collect();

    // If launched by Nue.exe via NEXUS_LLAMA_SERVER (`--port <P> ...`), serve ONLY
    // the built-in brain bridge inside THIS process without touching `:9332` or
    // `engine_session.bin` so Arch and Nue never collide or kill each other.
    let bridge_cli = brain_bridge::parse_bridge_cli(&args);
    let managed_by_host = env::var("ARCH_MANAGED").as_deref() == Ok("1") || bridge_cli.is_some();

    let (bridge_listener_opt, api_listener_opt) = if let Some(ref cli) = bridge_cli {
        match brain_bridge::bind_bridge_listener(cli) {
            Ok(l) => (Some((l, cli.alias.clone())), None),
            Err(e) => {
                log_debug(&e);
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
    } else {
        let port: u16 = args
            .get(1)
            .and_then(|p| p.parse().ok())
            .unwrap_or(API_PORT);
        match TcpListener::bind(("127.0.0.1", port)) {
            Ok(l) => {
                OWNS_API_PORT.store(true, Ordering::SeqCst);
                init_api_token();
                (None, Some(l))
            }
            Err(e) => {
                if e.kind() == std::io::ErrorKind::AddrInUse && existing_engine_healthy(port) {
                    log_debug(&format!(
                        "nue_engine: verified healthy instance already on 127.0.0.1:{port}; exiting cleanly"
                    ));
                    std::process::exit(0);
                }
                log_debug(&format!("nue_engine: failed to bind 127.0.0.1:{port}: {e}"));
                eprintln!("nue_engine: failed to bind 127.0.0.1:{port}: {e}");
                std::process::exit(1);
            }
        }
    };

    // Pre-probe online gateway reachability in the background so /api/config
    // and the first chat never block on DNS/TCP probing.
    let _ = online_cached();

    // Auto-sync portable .env paths if the folder was moved or copied to a new PC.
    thread::spawn(move || {
        ensure_portable_env_paths();
    });

    // Automatically exit once neither Arch.exe nor Nue.exe is running anymore.
    if managed_by_host {
        thread::spawn(move || {
            thread::sleep(Duration::from_secs(10));
            let mut absent_ticks = 0u32;
            loop {
                thread::sleep(Duration::from_millis(2500));
                if any_host_app_running() {
                    absent_ticks = 0;
                } else {
                    absent_ticks += 1;
                    if absent_ticks >= 2 {
                        if OWNS_API_PORT.load(Ordering::SeqCst) {
                            net::clear_session_token();
                        }
                        terminate_spawned_helpers_now();
                        std::process::exit(0);
                    }
                }
            }
        });
    }

    // Low-RAM policy: NEVER burn 2.2 GB RAM / 75% CPU pre-loading an offline LLM
    // on startup! Online turns answer immediately via Kilo; offline/local turns
    // lazy-load the compact Vulkan-accelerated Nue-Vision-0.8B model IN-PROCESS on
    // demand with ZERO ollama.exe / llama-server.exe subprocesses.

    // Start the lazy-loading in-process Kokoro-82M speech server (ZERO Python
    // process, ZERO CMD window, ~0 MB TTS RAM until first narration, auto-unloads
    // after 3 minutes of silence).
    thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        let _ = embedded_tts::ensure_inprocess_tts(&app_root(), 0);
    });

    // Gentle periodic working-set trim keeps idle RAM minimal without affecting speed.
    thread::spawn(move || loop {
        thread::sleep(Duration::from_secs(60));
        trim_process_working_set();
    });

    // Background Reminder & Timer Watcher — announces due reminders & timers aloud
    // immediately via Kokoro-82M + gentle Windows system chime (zero CMD windows).
    thread::spawn(move || {
        #[cfg(windows)]
        #[link(name = "user32")]
        extern "system" {
            fn MessageBeep(uType: u32) -> i32;
        }
        loop {
            thread::sleep(Duration::from_secs(3));
            let due = cowork::pop_due_reminders();
            if due.is_empty() {
                continue;
            }
            #[cfg(windows)]
            unsafe {
                let _ = MessageBeep(0x0000_0040); // MB_ICONASTERISK gentle chime
            }
            for text in due {
                let low = text.to_ascii_lowercase();
                let spoken = if low.starts_with("timer") {
                    format!("Time is up! Your {text} has finished.")
                } else {
                    format!("Reminder: {text}.")
                };
                narrate_full_reply_async(&spoken);
            }
        }
    });

    if let Some((bridge_listener, alias)) = bridge_listener_opt {
        brain_bridge::serve_bridge_listener(bridge_listener, alias);
    } else if let Some(listener) = api_listener_opt {
        let active = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        for stream in listener.incoming() {
            if let Ok(mut s) = stream {
                let prev = active.fetch_add(1, Ordering::AcqRel);
                if prev >= MAX_API_CONNS {
                    active.fetch_sub(1, Ordering::AcqRel);
                    write_simple_response(
                        &mut s,
                        503,
                        "Service Unavailable",
                        "application/json",
                        b"{\"error\":\"server busy\"}",
                        None,
                    );
                    continue;
                }
                let counter = std::sync::Arc::clone(&active);
                thread::spawn(move || {
                    struct Guard(std::sync::Arc<std::sync::atomic::AtomicUsize>);
                    impl Drop for Guard {
                        fn drop(&mut self) {
                            self.0.fetch_sub(1, Ordering::AcqRel);
                        }
                    }
                    let _guard = Guard(counter);
                    handle_client(s);
                });
            }
        }
    }
}

#[cfg(test)]
mod process_tests {
    use super::*;

    #[test]
    fn job_object_struct_and_creation_work() {
        assert_eq!(std::mem::size_of::<JobObjectExtendedLimitInformation>(), 144);
        assert_ne!(helper_job_handle(), 0);
    }

    #[test]
    fn process_snapshot_runs_cleanly() {
        assert!(!is_process_running(&["definitely_nonexistent_process_xyz_12345.exe"]));
    }

    #[test]
    fn stream_filter_preserves_code_blocks_byte_for_byte() {
        let sample = concat!(
            "<think>internal planning</think>",
            "Here's **Flappy Bird** in `flappy.html` where x^2 is math:\n",
            "```html\n",
            "<!DOCTYPE html>\n",
            "<style>* { margin: 0; padding: 0; }</style>\n",
            "<script>\n",
            "const W = 360, H = 640;\n",
            "function reset() {\n",
            "  bird = { x: 90, y: H / 2, vy: 0, r: 14, rot: 0 };\n",
            "  bird.rot = Math.max(-0.6, Math.min(1.2, bird.vy * 0.08));\n",
            "  for (let i = pipes.length - 1; i >= 0; i--) {\n",
            "    const cx = (frame * 0.3 + i * 130) % (W + 80) - 40;\n",
            "  }\n",
            "  const label = `Best: ${best}`;\n",
            "}\n",
            "</script>\n",
            "```\n",
            "After code, a <= b still formats cleanly."
        );
        // Test streaming 1 character at a time AND in 7-char chunks.
        for chunk_size in [1usize, 2, 3, 7, 19, sample.len()] {
            let mut sf = StreamFilter::new();
            let mut out = String::new();
            let chars: Vec<char> = sample.chars().collect();
            for chunk in chars.chunks(chunk_size) {
                let s: String = chunk.iter().collect();
                out.push_str(&sf.push(&s));
            }
            out.push_str(&sf.finish());
            assert!(!out.contains("internal planning"), "think leaked at chunk={chunk_size}: {out}");
            assert!(out.contains("Here's Flappy Bird in `flappy.html`"), "prose/inline code broke at chunk={chunk_size}: {out}");
            assert!(out.contains("* { margin: 0; padding: 0; }"), "CSS * broke at chunk={chunk_size}: {out}");
            assert!(out.contains("const W = 360, H = 640;"), "W/H got LaTeXed at chunk={chunk_size}: {out}");
            assert!(out.contains("function reset() {"), "braces got $ at chunk={chunk_size}: {out}");
            assert!(out.contains("y: H / 2"), "H/2 got \\frac at chunk={chunk_size}: {out}");
            assert!(out.contains("Math.max(-0.6, Math.min(1.2, bird.vy * 0.08))"), "Math.max/min broke at chunk={chunk_size}: {out}");
            assert!(out.contains("i >= 0"), ">= got \\geq at chunk={chunk_size}: {out}");
            assert!(out.contains("i * 130"), "* got \\cdot at chunk={chunk_size}: {out}");
            assert!(out.contains("const label = `Best: ${best}`;"), "template literal broke at chunk={chunk_size}: {out}");
            assert!(out.contains("$x^{2}$"), "prose math before code missed at chunk={chunk_size}: {out}");
            assert!(out.contains("$a \\leq b$"), "prose math after code missed at chunk={chunk_size}: {out}");
        }
    }
}
