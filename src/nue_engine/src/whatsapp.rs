//! WhatsApp Web, driven through the same browser.
//!
//! WhatsApp Web does not do voice calls, only messages, so a call request
//! is answered with that fact instead of being carried out.

use serde_json::{json, Value};
use std::thread;
use std::time::Duration;

use crate::browser::{attach, ensure_browser};

/// Open WhatsApp Web and wait for it to be ready.
fn open_whatsapp() -> Result<crate::browser::Cdp, String> {
    let (ok, info) = ensure_browser();
    if !ok {
        return Err(format!("I couldn't launch the browser ({info})."));
    }
    let params = json!({"tab": "https://web.whatsapp.com"});
    let Some((mut cdp, _url, _title)) = attach(&params) else {
        return Err("I couldn't get hold of a browser tab.".to_string());
    };
    cdp.call("Page.navigate", json!({"url": "https://web.whatsapp.com/"}));
    thread::sleep(Duration::from_millis(5000));
    let href = cdp
        .evaluate("location.href")
        .and_then(|v| v.as_str().map(|s| s.to_string()))
        .unwrap_or_default();
    if !href.contains("web.whatsapp.com") {
        return Err("I couldn't load WhatsApp Web.".to_string());
    }
    // Wait for the chat list or the code to scan.
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while std::time::Instant::now() < deadline {
        let ready = cdp
            .evaluate(
                r#"!!document.querySelector('[data-testid="chat-list"]') || !!document.querySelector('div[data-ref]') || !!document.querySelector('div[data-testid="qrcode"]')"#,
            )
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if ready {
            break;
        }
        thread::sleep(Duration::from_millis(500));
    }
    Ok(cdp)
}

/// Is WhatsApp Web signed in?
fn logged_in(cdp: &mut crate::browser::Cdp) -> bool {
    let has_list = cdp
        .evaluate(r#"!!document.querySelector('[data-testid="chat-list"]')"#)
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let has_code = cdp
        .evaluate(r#"!!document.querySelector('div[data-testid="qrcode"]')"#)
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    has_list && !has_code
}

/// Send a message to a contact.
pub fn send_message(contact: &str, message: &str) -> Value {
    let Ok(mut cdp) = open_whatsapp() else {
        return json!({"ok": false, "message": "I couldn't open WhatsApp Web."});
    };
    if !logged_in(&mut cdp) {
        return json!({
            "ok": false,
            "message": "WhatsApp Web is not signed in. Scan the code on the screen with your phone and try again.",
        });
    }

    let focused = cdp
        .evaluate(
            r#"(() => {
              const sels = ['div[data-testid="chat-list-search"]',
                            'div[contenteditable="true"][data-testid="chat-list-search"]',
                            'input[data-testid="chat-list-search"]'];
              for (const s of sels) {
                const el = document.querySelector(s);
                if (el) { el.focus(); return true; }
              }
              return false;
            })()"#,
        )
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if !focused {
        return json!({"ok": false, "message": "I couldn't find the WhatsApp search box."});
    }
    thread::sleep(Duration::from_millis(500));

    // Clear the box and type the name of the contact.
    cdp.evaluate(
        r#"(() => {
          const sels = ['div[data-testid="chat-list-search"]',
                        'div[contenteditable="true"][data-testid="chat-list-search"]',
                        'input[data-testid="chat-list-search"]'];
          for (const s of sels) {
            const els = document.querySelectorAll(s);
            for (const el of els) {
              if (el.isContentEditable) {
                el.focus();
                el.innerText = '';
                el.dispatchEvent(new Event('input', {bubbles: true}));
              }
            }
          }
          return true;
        })()"#,
    );
    for ch in contact.chars() {
        if ch.is_alphabetic() {
            let vk = ch.to_ascii_uppercase() as u16;
            cdp.call(
                "Input.dispatchKeyEvent",
                json!({"type": "keyDown", "key": ch.to_string(), "windowsVirtualKeyCode": vk, "nativeVirtualKeyCode": vk}),
            );
            cdp.call(
                "Input.dispatchKeyEvent",
                json!({"type": "keyUp", "key": ch.to_string(), "windowsVirtualKeyCode": vk, "nativeVirtualKeyCode": vk}),
            );
            thread::sleep(Duration::from_millis(30));
        }
    }
    thread::sleep(Duration::from_millis(1500));

    let clicked = cdp
        .evaluate(
            r#"(() => {
              const sels = ['div[data-testid="cell-frame-container"]',
                            'div[data-testid="cell-frame-title"]', 'span[title]',
                            'div[data-testid="cell-frame-left"]'];
              for (const s of sels) {
                const els = document.querySelectorAll(s);
                if (els.length > 0) { els[0].click(); return true; }
              }
              return false;
            })()"#,
        )
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if !clicked {
        return json!({
            "ok": false,
            "message": format!("I couldn't find '{contact}' in WhatsApp."),
        });
    }
    thread::sleep(Duration::from_millis(1500));

    let body = serde_json::to_string(message).unwrap_or_else(|_| "\"\"".into());
    let typed = cdp
        .evaluate(&format!(
            r#"(() => {{
              const sels = ['div[data-testid="conversation-compose-box-input"]',
                            'div[contenteditable="true"][data-testid="conversation-compose-box-input"]',
                            'footer div[contenteditable="true"]'];
              for (const s of sels) {{
                const els = document.querySelectorAll(s);
                for (const el of els) {{
                  el.focus();
                  el.innerHTML = '';
                  el.innerText = {body};
                  el.dispatchEvent(new Event('input', {{bubbles: true}}));
                  return true;
                }}
              }}
              return false;
            }})()"#
        ))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if !typed {
        return json!({"ok": false, "message": "I opened the chat but couldn't find the message box."});
    }
    thread::sleep(Duration::from_millis(500));

    cdp.call(
        "Input.dispatchKeyEvent",
        json!({"type": "rawKeyDown", "key": "Enter", "windowsVirtualKeyCode": 13, "nativeVirtualKeyCode": 13}),
    );
    cdp.call(
        "Input.dispatchKeyEvent",
        json!({"type": "keyUp", "key": "Enter", "windowsVirtualKeyCode": 13, "nativeVirtualKeyCode": 13}),
    );
    thread::sleep(Duration::from_millis(1000));

    json!({
        "ok": true,
        "message": format!(
            "I sent the message to '{contact}': {}",
            message.chars().take(60).collect::<String>()
        ),
    })
}

/// Work out what the user wants on WhatsApp.
pub fn intent(text: &str) -> Option<(String, Value)> {
    let t = text.trim().to_lowercase();
    if !t.contains("whatsapp") && !t.contains("send a message") && !t.contains("send a text") {
        return None;
    }
    // A call cannot be done on the web.
    for prefix in ["call ", "phone ", "ring "] {
        if let Some(rest) = t.strip_prefix(prefix) {
            let contact = rest
                .split(" on whatsapp")
                .next()
                .unwrap_or(rest)
                .trim()
                .to_string();
            if !contact.is_empty() {
                return Some((
                    "whatsapp_call_limit".into(),
                    json!({"contact": contact}),
                ));
            }
        }
    }
    // "send a message to John saying hello"
    for prefix in ["send a message to ", "send a text to ", "message ", "text "] {
        if let Some(rest) = t.strip_prefix(prefix) {
            if let Some(at) = rest.find(" saying ") {
                let contact = rest[..at].trim().to_string();
                let body = rest[at + 8..].trim().to_string();
                if !contact.is_empty() {
                    return Some((
                        "whatsapp_send".into(),
                        json!({"contact": contact, "message": body}),
                    ));
                }
            }
            if let Some(at) = rest.find(" with message ") {
                let contact = rest[..at].trim().to_string();
                let body = rest[at + 13..].trim().to_string();
                if !contact.is_empty() {
                    return Some((
                        "whatsapp_send".into(),
                        json!({"contact": contact, "message": body}),
                    ));
                }
            }
        }
    }
    None
}

/// Run one of these actions.
pub fn dispatch(action: &str, params: &Value) -> Value {
    let text = |key: &str| -> String {
        params
            .get(key)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string()
    };
    match action {
        "whatsapp_send" => send_message(&text("contact"), &text("message")),
        "whatsapp_call_limit" => json!({
            "ok": false,
            "message": "WhatsApp Web does not do voice calls, only messages. I can send a text instead, or you can call straight from the WhatsApp app on your phone.",
        }),
        other => json!({"ok": false, "message": format!("I do not know how to {}.", other)}),
    }
}

/// The sentence the user hears.
pub fn answer(_action: &str, result: &Value) -> String {
    if result.get("ok").and_then(|v| v.as_bool()) != Some(true) {
        return result
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("That did not work.")
            .to_string();
    }
    result
        .get("message")
        .and_then(|v| v.as_str())
        .unwrap_or("Done.")
        .to_string()
}
