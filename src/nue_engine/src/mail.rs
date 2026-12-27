//! Gmail, the Google sign in and the YouTube Studio numbers.
//!
//! These used to live in the Python helper that the Rust engine replaced.
//! They are back here, in Rust, so the whole browser work runs in the one
//! engine and nothing has to start another program for it.
//!
//! The sign in is the important part: the browser uses its own profile
//! folder, so the account the user signs into once stays signed in and
//! Gmail and YouTube Studio work from then on.

use serde_json::{json, Value};
use std::thread;
use std::time::{Duration, Instant};

use crate::browser::{attach, ensure_browser, Cdp};

/// How long Gmail is given to come up.
const GMAIL_LOAD_WAIT: u64 = 30;

/// Wait for the page to show something, up to the time given.
fn wait_for(cdp: &mut Cdp, script: &str, timeout_s: u64) -> Option<Value> {
    let deadline = Instant::now() + Duration::from_secs(timeout_s);
    while Instant::now() < deadline {
        if let Some(value) = cdp.evaluate(script) {
            let truthy = match &value {
                Value::Bool(b) => *b,
                Value::String(s) => !s.is_empty(),
                Value::Null => false,
                Value::Number(n) => n.as_f64().unwrap_or(0.0) != 0.0,
                Value::Array(a) => !a.is_empty(),
                Value::Object(o) => !o.is_empty(),
            };
            if truthy {
                return Some(value);
            }
        }
        thread::sleep(Duration::from_millis(400));
    }
    None
}

/// Open a page in the browser and wait for it.
fn open_page(url: &str, settle_ms: u64) -> Result<(Cdp, String, String), String> {
    let (ok, info) = ensure_browser();
    if !ok {
        return Err(format!("I couldn't launch the browser ({info})."));
    }
    let params = json!({});
    let Some((mut cdp, current, title)) = attach(&params) else {
        return Err("I couldn't get hold of a browser tab.".to_string());
    };
    let already = current.starts_with(url.split('?').next().unwrap_or(url));
    if !already {
        cdp.call("Page.navigate", json!({"url": url}));
    }
    thread::sleep(Duration::from_millis(settle_ms));
    let url_now = cdp
        .evaluate("location.href")
        .and_then(|v| v.as_str().map(|s| s.to_string()))
        .unwrap_or_default();
    let title_now = cdp
        .evaluate("document.title")
        .and_then(|v| v.as_str().map(|s| s.to_string()))
        .unwrap_or(title);
    Ok((cdp, url_now, title_now))
}

/// The JavaScript that reads the inbox rows.
///
/// Gmail changes its class names now and then, so several selectors are
/// tried and the results are put together.
const GMAIL_ROWS_JS: &str = r#"
(() => {
  const sels = ['tr.zA', 'tr.zE', "[role='row']", '.zA', '.zE',
                "div[role='row']", "div[jsname]", 'table.za tbody tr'];
  let els = [];
  for (const s of sels) {
    try { els = els.concat([...document.querySelectorAll(s)]); } catch(e) {}
  }
  const seen = new Set();
  els = els.filter(e => { if (seen.has(e)) return false; seen.add(e); return true; });
  const out = [];
  for (const el of els) {
    const t = (el.innerText || '').trim();
    if (!t) continue;
    const lines = t.split('\n').map(l => l.trim()).filter(l => l);
    if (lines.length < 2) continue;
    const cls = el.className || '';
    const unread = cls.includes('zE') || !!el.querySelector('.zE')
                   || !!el.querySelector("[aria-label*='Unread']")
                   || (el.getAttribute('aria-label') || '').includes('Unread');
    out.push({
      sender: lines[0] || '',
      subject: lines[1] || '',
      date: lines[lines.length - 2] || '',
      snippet: lines.slice(2, -1).join(' ').slice(0, 200),
      unread: !!unread
    });
    if (out.length >= LIMIT) break;
  }
  return out;
})()
"#;

/// Read the inbox.
pub fn gmail_inbox(limit: usize) -> Value {
    let (mut cdp, _url, _title) = match open_page("https://mail.google.com/", 2500) {
        Ok(page) => page,
        Err(e) => return json!({"ok": false, "message": e}),
    };
    let href = cdp
        .evaluate("location.href")
        .and_then(|v| v.as_str().map(|s| s.to_string()))
        .unwrap_or_default();
    if href.contains("accounts.google.com") || href.contains("ServiceLogin") {
        return json!({
            "ok": false,
            "need_signin": true,
            "message": "Gmail needs a sign in first - say \"sign into Google\" with your account details. You only have to do this once.",
        });
    }
    wait_for(
        &mut cdp,
        "!!document.querySelector('[role=main]') || !!document.querySelector('.zA') || !!document.querySelector('[role=row]')",
        GMAIL_LOAD_WAIT,
    );
    let script = GMAIL_ROWS_JS.replace("LIMIT", &limit.max(1).to_string());
    let rows = cdp
        .evaluate(&script)
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default();
    let unread = rows
        .iter()
        .filter(|r| r.get("unread").and_then(|u| u.as_bool()).unwrap_or(false))
        .count();
    if rows.is_empty() {
        return json!({
            "ok": true,
            "message": "Your Gmail inbox is empty.",
            "data": {"emails": [], "unread": 0},
        });
    }
    let mut spoken = vec![format!(
        "Your Gmail inbox has {} messages, {} unread.",
        rows.len(),
        unread
    )];
    for (i, r) in rows.iter().take(10).enumerate() {
        spoken.push(format!(
            "{}. From {}: {} - {}",
            i + 1,
            r.get("sender").and_then(|v| v.as_str()).unwrap_or(""),
            r.get("subject").and_then(|v| v.as_str()).unwrap_or(""),
            r.get("date").and_then(|v| v.as_str()).unwrap_or(""),
        ));
        let snippet = r.get("snippet").and_then(|v| v.as_str()).unwrap_or("");
        if !snippet.is_empty() {
            spoken.push(format!("   {}", snippet.chars().take(120).collect::<String>()));
        }
    }
    json!({
        "ok": true,
        "message": spoken.join(". "),
        "data": {"emails": rows, "unread": unread},
    })
}

/// Look through the inbox for something.
pub fn gmail_search(query: &str, limit: usize) -> Value {
    let (mut cdp, _url, _title) = match open_page("https://mail.google.com/", 2500) {
        Ok(page) => page,
        Err(e) => return json!({"ok": false, "message": e}),
    };
    let needle = serde_json::to_string(query).unwrap_or_else(|_| "\"\"".into());
    let found = cdp
        .evaluate(&format!(
            r#"(() => {{
              const sels = ['input[name="q"]', '.gb_Sa', 'input[aria-label="Search mail"]'];
              for (const s of sels) {{
                const el = document.querySelector(s);
                if (el) {{
                  el.focus();
                  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;
                  setter.call(el, {needle});
                  el.dispatchEvent(new Event('input', {{bubbles: true}}));
                  return true;
                }}
              }}
              return false;
            }})()"#
        ))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if !found {
        return json!({"ok": false, "message": "I couldn't find the Gmail search box."});
    }
    cdp.call(
        "Input.dispatchKeyEvent",
        json!({"type": "rawKeyDown", "key": "Enter", "windowsVirtualKeyCode": 13}),
    );
    cdp.call(
        "Input.dispatchKeyEvent",
        json!({"type": "keyUp", "key": "Enter", "windowsVirtualKeyCode": 13}),
    );
    thread::sleep(Duration::from_millis(2000));
    let script = GMAIL_ROWS_JS.replace("LIMIT", &limit.max(1).to_string());
    let rows = cdp
        .evaluate(&script)
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default();
    let unread = rows
        .iter()
        .filter(|r| r.get("unread").and_then(|u| u.as_bool()).unwrap_or(false))
        .count();
    let mut spoken = vec![format!(
        "Gmail search for '{}' found {} messages, {} unread.",
        query,
        rows.len(),
        unread
    )];
    for (i, r) in rows.iter().take(10).enumerate() {
        spoken.push(format!(
            "{}. From {}: {} - {}",
            i + 1,
            r.get("sender").and_then(|v| v.as_str()).unwrap_or(""),
            r.get("subject").and_then(|v| v.as_str()).unwrap_or(""),
            r.get("date").and_then(|v| v.as_str()).unwrap_or(""),
        ));
    }
    json!({
        "ok": true,
        "message": spoken.join(". "),
        "data": {"emails": rows, "unread": unread, "query": query},
    })
}

/// Open the thread whose text matches.
pub fn gmail_open_thread(subject: &str) -> Value {
    let (mut cdp, _url, _title) = match open_page("https://mail.google.com/", 2500) {
        Ok(page) => page,
        Err(e) => return json!({"ok": false, "message": e}),
    };
    let needle = serde_json::to_string(&subject.to_lowercase()).unwrap_or_else(|_| "\"\"".into());
    let clicked = cdp
        .evaluate(&format!(
            r#"(() => {{
              const want = {needle};
              const sels = ['tr.zA', 'tr.zE', "[role='row']", '.zA', '.zE',
                            "div[role='row']", 'table.za tbody tr'];
              let els = [];
              for (const s of sels) {{
                try {{ els = els.concat([...document.querySelectorAll(s)]); }} catch(e) {{}}
              }}
              const seen = new Set();
              els = els.filter(e => {{ if (seen.has(e)) return false; seen.add(e); return true; }});
              for (const el of els) {{
                const t = (el.innerText || '').toLowerCase();
                if (t.includes(want)) {{ el.click(); return true; }}
              }}
              return false;
            }})()"#
        ))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if !clicked {
        return json!({
            "ok": false,
            "message": format!("I couldn't find an email matching '{}' in your inbox.", subject),
        });
    }
    wait_for(
        &mut cdp,
        "!!document.querySelector('[role=main]') || document.body.innerText.includes('From')",
        10,
    );
    thread::sleep(Duration::from_millis(800));
    json!({"ok": true, "message": format!("Opened the email thread: {subject}")})
}

/// Write a new email.
pub fn gmail_compose(to: &str, subject: &str, body: &str) -> Value {
    let (mut cdp, _url, _title) = match open_page("https://mail.google.com/", 2500) {
        Ok(page) => page,
        Err(e) => return json!({"ok": false, "message": e}),
    };
    let composed = cdp
        .evaluate(
            r#"(() => {
              const sels = ['.gh-TI', '.z0', '[gh="cm"]',
                            'div[role="button"][aria-label*="Compose"]',
                            'div[role="button"][aria-label*="compose"]'];
              for (const s of sels) {
                const el = document.querySelector(s);
                if (el) { el.click(); return true; }
              }
              return false;
            })()"#,
        )
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if !composed {
        return json!({"ok": false, "message": "I couldn't click the Compose button."});
    }
    thread::sleep(Duration::from_millis(1800));

    let set_field = |cdp: &mut Cdp, sels: &str, value: &str, native: bool| -> bool {
        let needle = serde_json::to_string(value).unwrap_or_else(|_| "\"\"".into());
        let setter = if native {
            "const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set; setter.call(el, "
                .to_string()
                + &needle
                + ");"
        } else {
            format!("el.value = {needle};")
        };
        let script = format!(
            r#"(() => {{
              const sels = [{sels}];
              for (const s of sels) {{
                const el = document.querySelector(s);
                if (el) {{
                  el.focus();
                  {setter}
                  el.dispatchEvent(new Event('input', {{bubbles: true}}));
                  return true;
                }}
              }}
              return false;
            }})()"#,
            sels = sels,
            setter = setter,
        );
        cdp.evaluate(&script)
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    };

    if !set_field(
        &mut cdp,
        r#"'input[name="to"]', 'textarea[name="to"]', 'div[role="textbox"][aria-label*="To"]', 'input[aria-label*="Recipients"]'"#,
        to,
        true,
    ) {
        return json!({"ok": false, "message": "The compose window opened but I couldn't find the To field."});
    }
    thread::sleep(Duration::from_millis(400));

    if !set_field(
        &mut cdp,
        r#"'input[name="subjectbox"]', 'input[aria-label*="Subject"]', 'div[role="textbox"][aria-label*="Subject"]'"#,
        subject,
        true,
    ) {
        return json!({"ok": false, "message": "The compose window opened but I couldn't find the Subject field."});
    }
    thread::sleep(Duration::from_millis(400));

    let body_needle = serde_json::to_string(body).unwrap_or_else(|_| "\"\"".into());
    let body_ok = cdp
        .evaluate(&format!(
            r#"(() => {{
              const sels = ['div[role="textbox"][aria-label*="Message Body"]',
                            'div[contenteditable="true"]', 'textarea[name="body"]'];
              for (const s of sels) {{
                const els = document.querySelectorAll(s);
                for (const el of els) {{
                  if ((el.innerText || '').trim().length < 5) {{
                    el.focus();
                    el.innerText = {body};
                    el.dispatchEvent(new Event('input', {{bubbles: true}}));
                    return true;
                  }}
                }}
              }}
              return false;
            }})()"#,
            body = body_needle
        ))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if !body_ok {
        return json!({"ok": false, "message": "The compose window opened but I couldn't find the message field."});
    }
    thread::sleep(Duration::from_millis(400));

    let sent = cdp
        .evaluate(
            r#"(() => {
              const sels = ['[role="button"][aria-label*="Send"]',
                            '[role="button"][aria-label*="send"]', '.zA .zO', '.zA .z6'];
              for (const s of sels) {
                const els = document.querySelectorAll(s);
                for (const b of els) {
                  const lab = (b.getAttribute('aria-label') || '').toLowerCase();
                  const txt = (b.innerText || '').toLowerCase();
                  if (lab.includes('send') || txt === 'send') { b.click(); return true; }
                }
              }
              return false;
            })()"#,
        )
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if sent {
        thread::sleep(Duration::from_millis(1200));
        return json!({
            "ok": true,
            "message": format!("I sent the email to {to} with the subject {subject}."),
        });
    }
    json!({
        "ok": true,
        "message": format!("The email to {to} with the subject {subject} is written and ready - press Send to send it."),
    })
}

/// Sign into Google.
///
/// The account is typed in and the password is handed over to the user when
/// Google insists on it. The browser keeps the session, so this only has to
/// happen once.
pub fn google_signin(email: &str, password: &str, wait_user: u64) -> Value {
    let (ok, info) = ensure_browser();
    if !ok {
        return json!({
            "ok": false,
            "stage": "no_browser",
            "message": format!("I couldn't launch the browser ({info})."),
        });
    }
    let params = json!({"tab": "https://accounts.google.com"});
    let Some((mut cdp, _url, _title)) = attach(&params) else {
        return json!({"ok": false, "stage": "no_browser", "message": "I couldn't get hold of a browser tab."});
    };
    cdp.call(
        "Page.navigate",
        json!({"url": "https://accounts.google.com/ServiceLogin?continue=https%3A%2F%2Fwww.google.com%2F"}),
    );
    thread::sleep(Duration::from_millis(2500));

    // The list of accounts the browser already knows.
    let want = serde_json::to_string(&email.to_lowercase()).unwrap_or_else(|_| "\"\"".into());
    let picked = cdp
        .evaluate(&format!(
            r#"(() => {{
              const els = [...document.querySelectorAll('div[role=link][data-identifier]')];
              const want = {want};
              const hit = want ? els.find(e => (e.getAttribute('data-identifier') || '').toLowerCase().includes(want)) : els[0];
              if (hit) {{ hit.click(); return 'clicked'; }}
              return 'none';
            }})()"#
        ))
        .and_then(|v| v.as_str().map(|s| s.to_string()))
        .unwrap_or_default();
    if picked == "clicked" {
        thread::sleep(Duration::from_millis(2500));
    }

    let needs_email = cdp
        .evaluate("!!(document.querySelector('#identifierId') || document.querySelector('input[type=email]'))")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if needs_email {
        if !fill_field(&mut cdp, "identifierId", email) {
            return json!({
                "ok": false,
                "stage": "email",
                "message": "I couldn't reach the email field - finish the sign in in the browser window and I will keep you signed in.",
            });
        }
        thread::sleep(Duration::from_millis(500));
        press_enter(&mut cdp);
        thread::sleep(Duration::from_millis(1800));
    }

    let has_password = wait_for(
        &mut cdp,
        "!!document.querySelector('input[name=Passwd]')",
        20,
    )
    .is_some();
    if has_password {
        if !password.is_empty() {
            fill_field(&mut cdp, "input[name=Passwd]", password);
            thread::sleep(Duration::from_millis(500));
            press_enter(&mut cdp);
            thread::sleep(Duration::from_millis(2500));
            if signed_in(&mut cdp, if wait_user == 0 { 6 } else { 25 }) {
                return json!({
                    "ok": true,
                    "stage": "done",
                    "message": format!("Signed into Google as {email}."),
                });
            }
        }
        if wait_user > 0 && signed_in(&mut cdp, wait_user) {
            return json!({
                "ok": true,
                "stage": "done",
                "message": format!("Signed into Google as {email}."),
            });
        }
        let who = email.split('@').next().unwrap_or("your account");
        return json!({
            "ok": false,
            "stage": "manual",
            "message": format!(
                "I filled the sign in for {who}. Finish the password in the browser window - once it is done the session sticks and Gmail plus YouTube run automatically."
            ),
        });
    }

    if wait_user > 0 && signed_in(&mut cdp, wait_user) {
        return json!({
            "ok": true,
            "stage": "done",
            "message": format!("Signed into Google as {email}."),
        });
    }
    let who = email.split('@').next().unwrap_or("your account");
    json!({
        "ok": false,
        "stage": "manual",
        "message": format!(
            "I opened the sign in for {who} and filled the email - finish it in the browser window. After that say \"check my YouTube analytics\" and it runs automatically."
        ),
    })
}

/// Has the sign in gone through?
fn signed_in(cdp: &mut Cdp, timeout_s: u64) -> bool {
    let deadline = Instant::now() + Duration::from_secs(timeout_s);
    while Instant::now() < deadline {
        thread::sleep(Duration::from_millis(1500));
        let href = cdp
            .evaluate("location.href")
            .and_then(|v| v.as_str().map(|s| s.to_string()))
            .unwrap_or_default();
        if !href.contains("accounts.google.com") {
            return true;
        }
        if href.contains("/success") || href.contains("myaccount.google.com") {
            return true;
        }
    }
    false
}

/// Put a piece of text into a field, the way a person would.
fn fill_field(cdp: &mut Cdp, selector: &str, text: &str) -> bool {
    let needle = serde_json::to_string(text).unwrap_or_else(|_| "\"\"".into());
    let sel = serde_json::to_string(selector).unwrap_or_else(|_| "\"\"".into());
    let typed = cdp
        .evaluate(&format!(
            r#"(() => {{
              const el = document.querySelector({sel});
              if (!el) return false;
              el.focus();
              const proto = el.tagName === 'TEXTAREA' ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
              const setter = Object.getOwnPropertyDescriptor(proto, 'value').set;
              setter.call(el, '');
              el.dispatchEvent(new Event('input', {{bubbles: true}}));
              for (const ch of String({needle})) {{
                setter.call(el, el.value + ch);
                el.dispatchEvent(new Event('input', {{bubbles: true}}));
              }}
              el.dispatchEvent(new Event('change', {{bubbles: true}}));
              return true;
            }})()"#
        ))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if !typed {
        return false;
    }
    thread::sleep(Duration::from_millis(250));
    true
}

/// Press the enter key.
fn press_enter(cdp: &mut Cdp) {
    cdp.call(
        "Input.dispatchKeyEvent",
        json!({
            "type": "rawKeyDown",
            "key": "Enter",
            "code": "Enter",
            "windowsVirtualKeyCode": 13,
            "nativeVirtualKeyCode": 13,
            "text": "\r",
        }),
    );
    cdp.call(
        "Input.dispatchKeyEvent",
        json!({
            "type": "keyUp",
            "key": "Enter",
            "code": "Enter",
            "windowsVirtualKeyCode": 13,
            "nativeVirtualKeyCode": 13,
        }),
    );
}

/// The numbers of the latest video from YouTube Studio.
pub fn youtube_analytics() -> Value {
    let (ok, info) = ensure_browser();
    if !ok {
        return json!({
            "ok": false,
            "message": format!("I couldn't launch the browser ({info})."),
        });
    }
    let params = json!({"tab": "https://studio.youtube.com"});
    let Some((mut cdp, _url, _title)) = attach(&params) else {
        return json!({"ok": false, "message": "I couldn't get hold of a browser tab."});
    };
    cdp.call("Page.navigate", json!({"url": "https://studio.youtube.com/"}));
    thread::sleep(Duration::from_millis(4000));

    let href = cdp
        .evaluate("location.href")
        .and_then(|v| v.as_str().map(|s| s.to_string()))
        .unwrap_or_default();
    if href.contains("accounts.google.com") || href.contains("ServiceLogin") {
        let picked = cdp
            .evaluate(
                r#"(() => {
                  const els = [...document.querySelectorAll('div[role=link][data-identifier]')];
                  if (els.length) { els[0].click(); return 'clicked'; }
                  return 'none';
                })()"#,
            )
            .and_then(|v| v.as_str().map(|s| s.to_string()))
            .unwrap_or_default();
        if picked != "clicked" {
            return json!({
                "ok": false,
                "need_signin": true,
                "message": "YouTube Studio needs a sign in first - say \"sign into Google\" with your account details and then ask for the numbers again.",
            });
        }
    }
    wait_for(
        &mut cdp,
        "document.body && document.body.innerText.includes('Dashboard') || !!document.querySelector('ytcp-video-row, ytcp-analytics-header, ytcp-dashboard')",
        30,
    );
    thread::sleep(Duration::from_millis(1800));

    let data = cdp
        .evaluate(
            r#"(() => {
              function deepText(node, out) {
                if (node.shadowRoot) deepText(node.shadowRoot, out);
                for (const c of (node.children || [])) deepText(c, out);
                if ((!node.children || !node.children.length) && node.textContent) out.push(node.textContent);
                return out;
              }
              const rows = [...document.querySelectorAll('ytcp-video-row')].slice(0, 3)
                .map(r => deepText(r, []).join(' ').replace(/\s+/g, ' ').trim());
              const cards = [...document.querySelectorAll('ytcp-latest-video-card, ytceg-latest-activity-card')].slice(0, 2)
                .map(c => deepText(c, []).join(' ').replace(/\s+/g, ' ').trim());
              const body = deepText(document.body, []).join(' ').replace(/\s+/g, ' ').trim().slice(0, 1500);
              return {rows, cards, body};
            })()"#,
        )
        .unwrap_or(json!({}));
    let rows = data
        .get("rows")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let cards = data
        .get("cards")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let body = data.get("body").and_then(|v| v.as_str()).unwrap_or("");

    let mut bits: Vec<String> = Vec::new();
    if let Some(first) = cards.first().and_then(|v| v.as_str()) {
        bits.push(format!(
            "Latest video card: {}",
            first.chars().take(300).collect::<String>()
        ));
    } else if let Some(first) = rows.first().and_then(|v| v.as_str()) {
        bits.push(format!(
            "Most recent video row: {}",
            first.chars().take(300).collect::<String>()
        ));
    }
    if rows.len() > 1 {
        let extra: Vec<String> = rows[1..3.min(rows.len())]
            .iter()
            .filter_map(|v| v.as_str())
            .map(|s| s.chars().take(200).collect::<String>())
            .collect();
        bits.push(format!("Other recent rows: {}", extra.join(" | ")));
    }
    if bits.is_empty() {
        return json!({
            "ok": true,
            "message": "I opened YouTube Studio, but it finished loading after I read it - have a look at the window, I could not scrape the numbers off this page.",
            "data": body.chars().take(500).collect::<String>(),
        });
    }
    json!({
        "ok": true,
        "message": format!("Here is your YouTube Studio snapshot - {}", bits.join(" ")),
        "data": {"rows": rows, "cards": cards},
    })
}

// ─────────────────────────────────────────────────────────────────────────
// What the user meant
// ─────────────────────────────────────────────────────────────────────────

/// Work out what the user wants in Gmail or YouTube Studio.
pub fn intent(text: &str) -> Option<(String, Value)> {
    let t = text.trim().to_lowercase();

    // ── Gmail ──────────────────────────────────────────────────────────
    if t.contains("gmail") || t.contains("inbox") || t.contains("email") {
        // "send an email to X saying Y"
        if let Some(rest) = t.strip_prefix("send an email to ") {
            if let Some(at) = rest.find(" saying ") {
                let to = rest[..at].trim().to_string();
                let body = rest[at + 8..].trim().to_string();
                return Some((
                    "gmail_compose".into(),
                    json!({"to": to, "subject": "", "body": body}),
                ));
            }
        }
        if let Some(rest) = t.strip_prefix("send an email to ") {
            if let Some(at) = rest.find(" with subject ") {
                let to = rest[..at].trim().to_string();
                let after = rest[at + 14..].trim();
                let (subject, body) = match after.find(" saying ") {
                    Some(at2) => (after[..at2].trim().to_string(), after[at2 + 8..].trim().to_string()),
                    None => (after.to_string(), String::new()),
                };
                return Some((
                    "gmail_compose".into(),
                    json!({"to": to, "subject": subject, "body": body}),
                ));
            }
        }
        if t.contains("check my inbox")
            || t.contains("read my inbox")
            || t.contains("show my inbox")
            || t.contains("any new emails")
            || t.contains("check my email")
            || t.contains("read my email")
        {
            return Some(("gmail_inbox".into(), json!({"limit": 20})));
        }
        if t.contains("search my inbox") || t.contains("search gmail") {
            let query = t
                .split(" for ")
                .nth(1)
                .or_else(|| t.split("in gmail for ").nth(1))
                .unwrap_or("")
                .trim()
                .to_string();
            if !query.is_empty() {
                return Some(("gmail_search".into(), json!({"query": query, "limit": 20})));
            }
        }
        if t.contains("open the email") || t.contains("open the thread") {
            let subject = t
                .split(" about ")
                .nth(1)
                .or_else(|| t.split(" with the subject ").nth(1))
                .unwrap_or("")
                .trim()
                .trim_matches('"')
                .to_string();
            if !subject.is_empty() {
                return Some(("gmail_open_thread".into(), json!({"subject": subject})));
            }
        }
    }

    // ── the sign in ────────────────────────────────────────────────────
    if t.contains("sign into google") || t.contains("sign in to google") || t.contains("log into google") {
        let email = extract_email(&t).unwrap_or_default();
        let password = t
            .split("with password")
            .nth(1)
            .map(|p| p.trim().trim_matches('"').to_string())
            .unwrap_or_default();
        return Some((
            "google_signin".into(),
            json!({"email": email, "password": password}),
        ));
    }

    // ── YouTube Studio ─────────────────────────────────────────────────
    if t.contains("youtube studio")
        || (t.contains("youtube") && (t.contains("analytics") || t.contains("numbers") || t.contains("stats")))
    {
        return Some(("youtube_analytics".into(), json!({})));
    }

    None
}

/// Pull an email address out of a sentence.
fn extract_email(text: &str) -> Option<String> {
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '@' {
            let mut address = String::from("@");
            for c in chars.by_ref() {
                if c.is_whitespace() {
                    break;
                }
                address.push(c);
            }
            if address.len() > 3 {
                return Some(address);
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
    let number = |key: &str, fallback: usize| -> usize {
        params
            .get(key)
            .and_then(|v| v.as_u64())
            .map(|v| v as usize)
            .unwrap_or(fallback)
    };
    match action {
        "gmail_inbox" => gmail_inbox(number("limit", 20)),
        "gmail_search" => gmail_search(&text("query"), number("limit", 20)),
        "gmail_open_thread" => gmail_open_thread(&text("subject")),
        "gmail_compose" => gmail_compose(&text("to"), &text("subject"), &text("body")),
        "google_signin" => google_signin(&text("email"), &text("password"), 150),
        "youtube_analytics" => youtube_analytics(),
        other => json!({"ok": false, "error": format!("I do not know how to {}.", other)}),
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
