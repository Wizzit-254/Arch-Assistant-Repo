//! Pictures for the Arch/Nue assistant.
//!
//! Three jobs live here:
//!
//!   * **fetch** - a picture that already lives somewhere on the web is
//!     downloaded and shown, with the address it came from written next to it,
//!   * **generate** - a picture is made from a written description (the online
//!     image model does the drawing; offline the engine draws its own),
//!   * **chart** - a bar / line / pie chart is drawn from numbers, either the
//!     ones in the request or the ones the online brain works out.
//!
//! Everything comes back as a markdown picture so the chat bubble can show it
//! and the voice layer still has something short to read out.

use base64::Engine as _;
use serde_json::json;
use std::time::Duration;

const PALETTE: [&str; 8] = [
    "#3b82f6", "#10b981", "#f59e0b", "#ef4444", "#8b5cf6", "#ec4899", "#14b8a6", "#f97316",
];

// ─────────────────────────────────────────────────────────────────────────────
// small helpers
// ─────────────────────────────────────────────────────────────────────────────

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// Escape a string so it is safe to drop into SVG/XML.
fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(c),
        }
    }
    out
}

/// Percent-encode a prompt for use inside a URL path.
fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for b in s.as_bytes() {
        let c = *b as char;
        if c.is_ascii_alphanumeric() || "-_.~".contains(c) {
            out.push(c);
        } else if c == ' ' {
            out.push_str("%20");
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

/// A small, stable hash - used to seed the image model and to pick the
/// colours of an offline drawing, so the same prompt always looks the same.
fn seed_of(text: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in text.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// Pull the first http(s) address out of a sentence.
fn first_url(text: &str) -> Option<String> {
    for word in text.split(|c: char| c.is_whitespace() || c == '"' || c == '\'' || c == '<' || c == '>') {
        let w = word.trim_matches(|c: char| c == ',' || c == '.' || c == ')' || c == '(');
        if w.starts_with("http://") || w.starts_with("https://") {
            return Some(w.to_string());
        }
    }
    None
}

/// Does the address look like it points straight at a picture?
fn looks_like_image_url(url: &str) -> bool {
    let path = url.split('?').next().unwrap_or("").to_lowercase();
    [".png", ".jpg", ".jpeg", ".gif", ".webp", ".bmp", ".svg", ".avif"]
        .iter()
        .any(|e| path.ends_with(e))
}

// ─────────────────────────────────────────────────────────────────────────────
// what the user is asking for
// ─────────────────────────────────────────────────────────────────────────────

const CHART_WORDS: [&str; 8] = [
    "chart", "graph", "plot", "histogram", "diagram", "visualiz", "pie chart", "bar graph",
];
const ACTION_WORDS: [&str; 10] = [
    "create", "make", "draw", "show", "generate", "render", "give me", "plot", "build", "chart",
];
const PICTURE_WORDS: [&str; 11] = [
    "image",
    "picture",
    "photo",
    "illustration",
    "artwork",
    "drawing",
    "poster",
    "logo",
    "wallpaper",
    "meme",
    "painting",
];

fn wants_chart(lower: &str) -> bool {
    // A maths question is never a request for a picture, even when it says
    // "plot the graph".
    const MATHS: [&str; 14] = [
        "derivative", "integral", "equation", "function", "matrix", "eigen", "theorem", "proof",
        "simplify", "solve", "factorise", "factorize", "polynomial", "differentiate",
    ];
    if MATHS.iter().any(|w| lower.contains(w)) {
        return false;
    }
    let word = CHART_WORDS.iter().any(|w| lower.contains(w));
    let action = ACTION_WORDS.iter().any(|w| lower.contains(w));
    // "graph theory" is a maths question, not a request for a picture.
    word && action && !lower.contains("graph theory")
}

fn wants_picture(lower: &str) -> bool {
    let action = [
        "generate", "create", "draw", "paint", "make me", "design", "render", "illustrate", "imagine",
    ]
    .iter()
    .any(|w| lower.contains(w));
    let noun = PICTURE_WORDS.iter().any(|w| lower.contains(w));
    let starts_with_noun = PICTURE_WORDS
        .iter()
        .any(|w| lower.starts_with(w) && lower.len() > w.len() && lower.as_bytes()[w.len()] == b' ');
    action && noun || starts_with_noun
}

/// Pull the description out of "please generate an image of a red fox in snow".
fn picture_prompt(text: &str) -> String {
    let mut p = text.trim().to_lowercase();
    // Longest phrases first, so "generate an image of" is removed as one piece
    // instead of leaving "an of" behind.
    const PHRASES: [&str; 30] = [
        "could you please generate an image of",
        "could you please create an image of",
        "could you please draw an image of",
        "can you please generate an image of",
        "can you please create an image of",
        "can you generate an image of",
        "can you create an image of",
        "can you draw an image of",
        "please generate an image of",
        "please create an image of",
        "please draw an image of",
        "please make an image of",
        "i would like an image of",
        "i want an image of",
        "i need an image of",
        "generate an image of",
        "generate a picture of",
        "generate an illustration of",
        "generate a photo of",
        "create an image of",
        "create a picture of",
        "create an illustration of",
        "make me an image of",
        "make me a picture of",
        "make an image of",
        "draw an image of",
        "draw a picture of",
        "paint an image of",
        "design an image of",
        "image of",
    ];
    for phrase in PHRASES {
        p = p.replace(phrase, " ");
    }
    // Then drop the leftover command words - as whole words only, so "nature"
    // never loses its middle letter.
    const STOP: [&str; 24] = [
        "please", "could", "you", "can", "would", "i", "want", "need", "generate", "create",
        "make", "me", "draw", "paint", "design", "render", "illustrate", "imagine", "an", "a",
        "image", "picture", "photo", "illustration",
    ];
    let mut words: Vec<String> = Vec::new();
    for token in p.split_whitespace() {
        let t = token.trim_matches(|c: char| !c.is_alphanumeric() && c != '%');
        if t.is_empty() || STOP.contains(&t) {
            continue;
        }
        words.push(t.to_string());
    }
    // A leading "the" is noise, but one in the middle belongs to the subject.
    if words.first().map(|w| w == "the").unwrap_or(false) {
        words.remove(0);
    }
    words.join(" ")
}

// ─────────────────────────────────────────────────────────────────────────────
// entry point
// ─────────────────────────────────────────────────────────────────────────────

/// Try to answer the request with a picture.
///
/// Returns `None` when the request is not about a picture at all, so the
/// caller can pass it on to the brain.
pub fn handle(text: &str, offline_only: bool) -> Option<String> {
    let t = text.trim();
    if t.is_empty() || t.len() > 2000 {
        return None;
    }
    let lower = t.to_lowercase();

    // 1. A picture that already exists somewhere on the web.
    if let Some(url) = first_url(t) {
        let asked_for_picture = lower.contains("image")
            || lower.contains("picture")
            || lower.contains("photo")
            || lower.contains("fetch")
            || lower.contains("download")
            || lower.contains("show me")
            || looks_like_image_url(&url);
        if asked_for_picture {
            return Some(match fetch(&url, offline_only) {
                Ok((data_url, source)) => format!(
                    "![Picture fetched from the web]({})\n\n**Source:** {}\n\nI pulled that picture down from {} and put it right here.",
                    data_url, source, source
                ),
                Err(e) => format!("I could not fetch that picture: {}.", e),
            });
        }
    }

    // 2. A chart.
    if wants_chart(&lower) {
        return Some(match chart(t) {
            Ok(data_url) => format!(
                "![{}]({})\n\nHere is the chart you asked for.",
                xml_escape(&chart_title(t)),
                data_url
            ),
            Err(e) => format!("I could not draw that chart: {}.", e),
        });
    }

    // 3. A picture made up from nothing.
    if wants_picture(&lower) {
        let prompt = picture_prompt(t);
        if prompt.is_empty() {
            return Some("Tell me what the picture should show and I will draw it.".to_string());
        }
        return Some(match generate(&prompt, offline_only) {
            Ok((data_url, offline)) => {
                if offline {
                    format!(
                        "![{}]({})\n\nI drew this for you: {}. The online image model was not reachable, so this is my own offline rendering.",
                        xml_escape(&prompt), data_url, prompt
                    )
                } else {
                    format!(
                        "![{}]({})\n\nHere is your picture: {}.",
                        xml_escape(&prompt), data_url, prompt
                    )
                }
            }
            Err(e) => format!("I could not draw that picture: {}.", e),
        });
    }

    None
}

// ─────────────────────────────────────────────────────────────────────────────
// fetching
// ─────────────────────────────────────────────────────────────────────────────

const MAX_IMAGE_BYTES: usize = 12 * 1024 * 1024;

fn is_forbidden_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            let oct = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                || v4.is_documentation()
                || (oct[0] == 100 && (oct[1] & 0b1100_0000) == 64)
                || oct[0] == 0
                || oct[0] >= 240
        }
        std::net::IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_forbidden_ip(std::net::IpAddr::V4(v4));
            }
            let seg0 = v6.segments()[0];
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (seg0 & 0xfe00) == 0xfc00
                || (seg0 & 0xffc0) == 0xfe80
        }
    }
}

/// Validate a remote image URL against SSRF (blocks non-HTTP(S), credentials,
/// localhost/internal hostnames, and loopback/private/link-local/metadata IPs).
fn validate_public_image_url(raw: &str, resolve_dns: bool) -> Result<reqwest::Url, String> {
    let parsed = reqwest::Url::parse(raw.trim()).map_err(|_| "that web address is not valid".to_string())?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("only http and https picture links are supported".to_string());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("links with embedded credentials are not allowed".to_string());
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| "that link does not name a host".to_string())?
        .to_ascii_lowercase();
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    if bare == "localhost"
        || bare.ends_with(".localhost")
        || bare.ends_with(".local")
        || bare.ends_with(".internal")
    {
        return Err("private or local network links cannot be fetched".to_string());
    }
    if let Ok(ip) = bare.parse::<std::net::IpAddr>() {
        if is_forbidden_ip(ip) {
            return Err("private or local network links cannot be fetched".to_string());
        }
    } else if resolve_dns {
        use std::net::ToSocketAddrs;
        let port = parsed.port_or_known_default().unwrap_or(443);
        let addrs = (bare, port)
            .to_socket_addrs()
            .map_err(|_| "the picture host could not be resolved".to_string())?;
        let mut saw_any = false;
        for addr in addrs {
            saw_any = true;
            if is_forbidden_ip(addr.ip()) {
                return Err("private or local network links cannot be fetched".to_string());
            }
        }
        if !saw_any {
            return Err("the picture host could not be resolved".to_string());
        }
    }
    Ok(parsed)
}

fn ssrf_safe_image_client() -> &'static reqwest::blocking::Client {
    static CLIENT: std::sync::OnceLock<reqwest::blocking::Client> = std::sync::OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::blocking::Client::builder()
            .connect_timeout(Duration::from_secs(8))
            .timeout(Duration::from_secs(20))
            .redirect(reqwest::redirect::Policy::custom(|attempt| {
                if attempt.previous().len() >= 4 {
                    return attempt.error("too many redirects");
                }
                match validate_public_image_url(attempt.url().as_str(), true) {
                    Ok(_) => attempt.follow(),
                    Err(e) => attempt.error(e),
                }
            }))
            .build()
            .unwrap_or_else(|_| reqwest::blocking::Client::new())
    })
}

/// Download a picture and return it as a data URL plus the address it came from.
fn fetch(url: &str, offline_only: bool) -> Result<(String, String), String> {
    if let Err(e) = crate::net::check_egress(url, offline_only) {
        return Err(e.to_string());
    }
    let validated = validate_public_image_url(url, true)?;
    let resp = ssrf_safe_image_client()
        .get(validated.as_str())
        .timeout(Duration::from_secs(20))
        .header("User-Agent", "Arch-Nue-Assistant/2.0")
        .send()
        .map_err(|e| {
            if e.is_timeout() {
                "the server took too long to answer".to_string()
            } else {
                format!("the server could not be reached ({})", e)
            }
        })?;

    if !resp.status().is_success() {
        return Err(format!("the server answered with HTTP {}", resp.status()));
    }
    let content_type = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_lowercase();
    if !content_type.starts_with("image/") {
        if content_type.contains("html") || content_type.is_empty() {
            return Err("that link is a web page, not a picture".to_string());
        }
        return Err(format!("that link is a {} file, not a picture", content_type));
    }
    if let Some(cl) = resp.content_length() {
        if cl > MAX_IMAGE_BYTES as u64 {
            return Err("that picture is too large to load".to_string());
        }
    }

    use std::io::Read;
    let mut bytes = Vec::new();
    resp.take((MAX_IMAGE_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("the picture could not be read ({})", e))?;
    if bytes.is_empty() {
        return Err("the server sent an empty file".to_string());
    }
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err("that picture is too large to load".to_string());
    }

    Ok((format!("data:{};base64,{}", content_type, b64(&bytes)), validated.to_string()))
}

// ─────────────────────────────────────────────────────────────────────────────
// generating
// ─────────────────────────────────────────────────────────────────────────────

/// Draw a picture from a description.
///
/// The online image model does the work when there is a connection. Without
/// one the engine draws its own abstract poster instead of failing.
fn generate(prompt: &str, offline_only: bool) -> Result<(String, bool), String> {
    let prompt = prompt.trim();
    if prompt.is_empty() {
        return Err("tell me what the picture should show".to_string());
    }
    let seed = seed_of(prompt);
    let url = format!(
        "https://image.pollinations.ai/prompt/{}?width=768&height=768&nologo=true&seed={}&model=flux",
        url_encode(prompt),
        seed % 100_000_000
    );

    if crate::net::check_egress(&url, offline_only).is_err() {
        return Ok((offline_poster(prompt, seed), true));
    }

    match crate::net::client()
        .get(&url)
        .timeout(Duration::from_secs(8))
        .send()
    {
        Ok(resp) if resp.status().is_success() => {
            let content_type = resp
                .headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("image/jpeg")
                .split(';')
                .next()
                .unwrap_or("image/jpeg")
                .trim()
                .to_string();
            if !content_type.starts_with("image/") {
                // Not an image response (e.g. 402 payment required page),
                // fall back to offline rendering.
                return Ok((offline_poster(prompt, seed), true));
            }
            let bytes = resp
                .bytes()
                .map_err(|e| format!("the picture could not be read ({})", e))?;
            if bytes.len() < 256 {
                return Ok((offline_poster(prompt, seed), true));
            }
            Ok((format!("data:{};base64,{}", content_type, b64(&bytes)), false))
        }
        // Non-200 (e.g. 402 payment required) or any error: fall back to offline.
        Ok(_) | Err(_) => Ok((offline_poster(prompt, seed), true)),
    }
}

/// The offline drawing: an abstract poster built from the prompt.
///
/// It is not a photograph of anything - it is a deterministic picture of the
/// words, so the answer still looks like a picture when the machine is alone.
fn offline_poster(prompt: &str, seed: u64) -> String {
    let w = 768i64;
    let h = 768i64;
    let c1 = PALETTE[(seed % 8) as usize];
    let c2 = PALETTE[((seed / 8) % 8) as usize];
    let mut shapes = String::new();
    let mut rng = seed;
    for _ in 0..18 {
        rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let x = (rng >> 33) % (w as u64);
        rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let y = (rng >> 33) % (h as u64);
        rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let r = 20 + (rng >> 33) % 120;
        let col = PALETTE[(rng % 8) as usize];
        shapes.push_str(&format!(
            "<circle cx=\"{}\" cy=\"{}\" r=\"{}\" fill=\"{}\" opacity=\"0.16\"/>",
            x, y, r, col
        ));
    }
    let words: Vec<&str> = prompt.split_whitespace().collect();
    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();
    for word in words {
        if current.len() + word.len() + 1 > 26 {
            lines.push(std::mem::take(&mut current));
        }
        if !current.is_empty() {
            current.push(' ');
        }
        current.push_str(word);
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines.truncate(5);
    let mut title = String::new();
    for (i, line) in lines.iter().enumerate() {
        let y = 560 + (i as i64) * 46;
        title.push_str(&format!(
            "<text x=\"384\" y=\"{}\" font-family=\"Segoe UI,Arial,sans-serif\" font-size=\"34\" fill=\"#f2f2f2\" text-anchor=\"middle\">{}</text>",
            y,
            xml_escape(line)
        ));
    }
    let svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\" viewBox=\"0 0 {w} {h}\">\
<defs><linearGradient id=\"g\" x1=\"0\" y1=\"0\" x2=\"1\" y2=\"1\">\
<stop offset=\"0%\" stop-color=\"{c1}\"/><stop offset=\"100%\" stop-color=\"{c2}\"/>\
</linearGradient></defs>\
<rect width=\"{w}\" height=\"{h}\" fill=\"url(#g)\"/>{shapes}\
<rect x=\"48\" y=\"500\" width=\"672\" height=\"200\" rx=\"18\" fill=\"#000000\" opacity=\"0.35\"/>\
{title}\
<text x=\"384\" y=\"452\" font-family=\"Segoe UI,Arial,sans-serif\" font-size=\"20\" fill=\"#ffffff\" opacity=\"0.75\" text-anchor=\"middle\">Offline drawing</text>\
</svg>",
        w = w,
        h = h,
        c1 = c1,
        c2 = c2,
        shapes = shapes,
        title = title
    );
    format!("data:image/svg+xml;base64,{}", b64(svg.as_bytes()))
}

// ─────────────────────────────────────────────────────────────────────────────
// charts
// ─────────────────────────────────────────────────────────────────────────────

/// The heading printed above a chart.
fn chart_title(desc: &str) -> String {
    const STOP: [&str; 26] = [
        "please", "could", "you", "can", "would", "create", "make", "draw", "generate", "render",
        "plot", "build", "give", "show", "me", "a", "an", "the", "of", "for", "in", "chart",
        "graph", "histogram", "diagram", "bar",
    ];
    let mut words: Vec<String> = Vec::new();
    for token in desc.split_whitespace() {
        let t = token.trim_matches(|c: char| !c.is_alphanumeric() && c != '%');
        if t.is_empty() || STOP.contains(&t) {
            continue;
        }
        words.push(t.to_string());
    }
    let title = words.join(" ");
    if title.is_empty() {
        return "Chart".to_string();
    }
    let mut c = title.chars();
    let first = c.next().unwrap_or('C').to_uppercase().to_string();
    format!("{}{}", first, c.as_str())
}

/// Read the numbers out of the request.
///
/// "sales: 12, 20, 15" and "Jan 5, Feb 8" both work; a request with no
/// numbers at all returns nothing, and the online brain is asked instead.
fn parse_series(desc: &str) -> Vec<(String, f64)> {
    let mut out: Vec<(String, f64)> = Vec::new();
    let mut series_label = String::new();
    let mut bare = 0usize;

    for chunk in split_chunks(desc) {
        let (label, value) = match split_label_value(&chunk) {
            Some(v) => v,
            None => continue,
        };
        let label = clean_label(&label);
        if label.is_empty() {
            // A bare number: name it after the series it belongs to.
            bare += 1;
            let name = if series_label.is_empty() {
                format!("Item {}", bare)
            } else {
                format!("{} {}", series_label, bare)
            };
            out.push((name, value));
        } else {
            if series_label.is_empty() {
                series_label = label.clone();
            }
            bare = 0;
            out.push((label, value));
        }
    }
    out
}

/// Break a request into the pieces that each hold one number.
fn split_chunks(desc: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for part in desc.split(|c: char| c == ',' || c == ';' || c == '\n') {
        for piece in split_on_and(part.trim()) {
            if !piece.trim().is_empty() {
                out.push(piece.trim().to_string());
            }
        }
    }
    out
}

/// Split "red 12 and 20" into "red 12" and "20", but leave "black and white"
/// alone - the split only happens where a number follows the "and".
fn split_on_and(chunk: &str) -> Vec<String> {
    let words: Vec<&str> = chunk.split_whitespace().collect();
    let mut out: Vec<String> = Vec::new();
    let mut current = String::new();
    for (i, word) in words.iter().enumerate() {
        let is_and = word.eq_ignore_ascii_case("and");
        let tail_has_number = words[i + 1..].iter().any(|w| w.chars().any(|c| c.is_ascii_digit()));
        let head_has_number = current.chars().any(|c| c.is_ascii_digit());
        if is_and && i + 1 < words.len() && tail_has_number && !head_has_number {
            out.push(current.trim().to_string());
            current = String::new();
            continue;
        }
        current.push_str(word);
        current.push(' ');
    }
    if !current.trim().is_empty() {
        out.push(current.trim().to_string());
    }
    out
}

/// Split "Q1 2024: 42" into ("Q1 2024", 42.0).
fn split_label_value(chunk: &str) -> Option<(String, f64)> {
    let bytes = chunk.as_bytes();
    let mut i = bytes.len();
    // Walk back over the number.
    while i > 0 {
        let c = bytes[i - 1];
        if c.is_ascii_digit() || c == b'.' {
            i -= 1;
        } else {
            break;
        }
    }
    if i == bytes.len() {
        return None; // no digits at the end
    }
    let num_text = chunk[i..].trim_end_matches('%');
    let value: f64 = num_text.parse().ok()?;
    // Keep the sign if the number was negative.
    let mut label = chunk[..i].trim().to_string();
    if label.ends_with('-') {
        label.pop();
        return Some((label, -value));
    }
    Some((label, value))
}

/// Take the noise off a label.
fn clean_label(label: &str) -> String {
    const STOP: [&str; 24] = [
        "please", "could", "you", "can", "would", "show", "give", "create", "make", "draw",
        "generate", "render", "plot", "build", "with", "and", "a", "an", "the", "of", "for", "in",
        "chart", "graph",
    ];
    let mut words: Vec<String> = Vec::new();
    for token in label.split_whitespace() {
        let t = token.trim_matches(|c: char| !c.is_alphanumeric() && c != '%');
        if t.is_empty() || STOP.contains(&t) {
            continue;
        }
        words.push(t.to_string());
    }
    words.join(" ")
}

/// Ask the online brain for the numbers when the request has none.
fn ask_brain_for_data(desc: &str) -> Option<Vec<(String, f64)>> {
    let messages = json!([
        {
            "role": "system",
            "content": "You turn a chart request into chart data. Reply with ONLY a JSON array of objects like [{\"label\":\"Jan\",\"value\":12}]. Use 4 to 8 items with sensible values. No prose, no explanation, no markdown fences."
        },
        { "role": "user", "content": desc }
    ]);
    let reply = crate::online_chat(&messages, 900).ok()?;
    let start = reply.find('[')?;
    let end = reply.rfind(']')?;
    let arr: serde_json::Value = serde_json::from_str(&reply[start..=end]).ok()?;
    let mut out = Vec::new();
    for item in arr.as_array()? {
        let label = item
            .get("label")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let value = item.get("value").and_then(|v| v.as_f64()).unwrap_or(0.0);
        if label.is_empty() {
            continue;
        }
        out.push((label, value));
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// Draw the chart.
fn chart(desc: &str) -> Result<String, String> {
    let lower = desc.to_lowercase();
    let kind = if lower.contains("pie") {
        "pie"
    } else if lower.contains("line") || lower.contains("trend") {
        "line"
    } else {
        "bar"
    };
    let title = chart_title(desc);

    let mut data = parse_series(desc);
    if data.is_empty() {
        data = ask_brain_for_data(desc).unwrap_or_default();
    }
    if data.is_empty() {
        return Err("tell me the numbers to put on it".to_string());
    }
    data.truncate(12);

    let svg = match kind {
        "pie" => pie_svg(&title, &data),
        "line" => line_svg(&title, &data),
        _ => bar_svg(&title, &data),
    };
    Ok(format!("data:image/svg+xml;base64,{}", b64(svg.as_bytes())))
}

/// Round the top of the scale up to something tidy.
fn nice_max(v: f64) -> f64 {
    if v <= 0.0 {
        return 1.0;
    }
    let exp = v.log10().floor();
    let base = 10f64.powf(exp);
    let n = v / base;
    let step = if n <= 1.0 {
        1.0
    } else if n <= 2.0 {
        2.0
    } else if n <= 5.0 {
        5.0
    } else {
        10.0
    };
    step * base
}

/// Trim a number for the label under a bar.
fn fmt(v: f64) -> String {
    if v.fract().abs() < 0.0001 {
        format!("{}", v.round() as i64)
    } else {
        format!("{:.2}", v)
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// the three chart drawings
// ─────────────────────────────────────────────────────────────────────────────

const W: f64 = 760.0;
const H: f64 = 460.0;

fn frame(title: &str) -> String {
    let cx = W / 2.0;
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{W}\" height=\"{H}\" viewBox=\"0 0 {W} {H}\">\
<rect width=\"{W}\" height=\"{H}\" fill=\"#14161a\"/>\
<text x=\"{cx}\" y=\"36\" font-family=\"Segoe UI,Arial,sans-serif\" font-size=\"21\" font-weight=\"600\" fill=\"#e8eaed\" text-anchor=\"middle\">{}</text>",
        xml_escape(title)
    )
}

fn bar_svg(title: &str, data: &[(String, f64)]) -> String {
    let left = 74.0;
    let right = 30.0;
    let top = 66.0;
    let bottom = 92.0;
    let plot_w = W - left - right;
    let plot_h = H - top - bottom;

    let max_v = data.iter().map(|(_, v)| *v).fold(f64::MIN, f64::max);
    let min_v = data.iter().map(|(_, v)| *v).fold(f64::MAX, f64::min);
    let has_negative = min_v < 0.0;
    let top_v = nice_max(if has_negative { max_v } else { max_v });
    let bottom_v = if has_negative { -nice_max(-min_v) } else { 0.0 };
    let span = (top_v - bottom_v).max(0.0001);

    let y_of = |v: f64| top + plot_h * (1.0 - (v - bottom_v) / span);
    let zero_y = y_of(0.0);

    let mut svg = frame(title);
    // Gridlines and the value scale.
    for i in 0..=4 {
        let v = bottom_v + span * (i as f64) / 4.0;
        let y = y_of(v);
        svg.push_str(&format!(
            "<line x1=\"{}\" y1=\"{:.1}\" x2=\"{}\" y2=\"{:.1}\" stroke=\"#2a2e35\" stroke-width=\"1\"/>",
            left, y, left + plot_w, y
        ));
        svg.push_str(&format!(
            "<text x=\"{}\" y=\"{:.1}\" font-family=\"Segoe UI,Arial,sans-serif\" font-size=\"12\" fill=\"#9aa0a6\" text-anchor=\"end\">{}</text>",
            left - 10.0, y + 4.0, fmt(v)
        ));
    }
    // Axis.
    svg.push_str(&format!(
        "<line x1=\"{}\" y1=\"{:.1}\" x2=\"{}\" y2=\"{:.1}\" stroke=\"#5f6368\" stroke-width=\"1.5\"/>",
        left, zero_y, left + plot_w, zero_y
    ));

    let n = data.len().max(1);
    let slot = plot_w / n as f64;
    let bar_w = (slot * 0.56).min(70.0);

    for (i, (label, value)) in data.iter().enumerate() {
        let cx = left + slot * (i as f64 + 0.5);
        let y = y_of(*value);
        let h = (zero_y - y).abs();
        let y = if *value >= 0.0 { y } else { zero_y };
        let colour = PALETTE[i % PALETTE.len()];
        svg.push_str(&format!(
            "<rect x=\"{:.1}\" y=\"{:.1}\" width=\"{:.1}\" height=\"{:.1}\" rx=\"5\" fill=\"{}\" opacity=\"0.92\"/>",
            cx - bar_w / 2.0, y, bar_w, h.max(2.0), colour
        ));
        svg.push_str(&format!(
            "<text x=\"{:.1}\" y=\"{:.1}\" font-family=\"Segoe UI,Arial,sans-serif\" font-size=\"12\" fill=\"#e8eaed\" text-anchor=\"middle\">{}</text>",
            cx,
            if *value >= 0.0 { y - 8.0 } else { y + h + 18.0 },
            fmt(*value)
        ));
        let short: String = label.chars().take(12).collect();
        svg.push_str(&format!(
            "<text x=\"{:.1}\" y=\"{}\" font-family=\"Segoe UI,Arial,sans-serif\" font-size=\"12\" fill=\"#bdc1c6\" text-anchor=\"middle\">{}</text>",
            cx,
            H - bottom + 26.0,
            xml_escape(&short)
        ));
    }
    svg.push_str("</svg>");
    svg
}

fn line_svg(title: &str, data: &[(String, f64)]) -> String {
    let left = 74.0;
    let right = 30.0;
    let top = 66.0;
    let bottom = 92.0;
    let plot_w = W - left - right;
    let plot_h = H - top - bottom;

    let max_v = data.iter().map(|(_, v)| *v).fold(f64::MIN, f64::max);
    let min_v = data.iter().map(|(_, v)| *v).fold(f64::MAX, f64::min);
    let bottom_v = if min_v < 0.0 { -nice_max(-min_v) } else { 0.0 };
    let top_v = nice_max(max_v);
    let span = (top_v - bottom_v).max(0.0001);
    let y_of = |v: f64| top + plot_h * (1.0 - (v - bottom_v) / span);

    let mut svg = frame(title);
    for i in 0..=4 {
        let v = bottom_v + span * (i as f64) / 4.0;
        let y = y_of(v);
        svg.push_str(&format!(
            "<line x1=\"{}\" y1=\"{:.1}\" x2=\"{}\" y2=\"{:.1}\" stroke=\"#2a2e35\" stroke-width=\"1\"/>",
            left, y, left + plot_w, y
        ));
        svg.push_str(&format!(
            "<text x=\"{}\" y=\"{:.1}\" font-family=\"Segoe UI,Arial,sans-serif\" font-size=\"12\" fill=\"#9aa0a6\" text-anchor=\"end\">{}</text>",
            left - 10.0, y + 4.0, fmt(v)
        ));
    }
    svg.push_str(&format!(
        "<line x1=\"{}\" y1=\"{}\" x2=\"{}\" y2=\"{}\" stroke=\"#5f6368\" stroke-width=\"1.5\"/>",
        left, top + plot_h, left + plot_w, top + plot_h
    ));

    let n = data.len().max(1);
    let step = if n > 1 { plot_w / (n - 1) as f64 } else { 0.0 };
    let points: Vec<(f64, f64)> = data
        .iter()
        .enumerate()
        .map(|(i, (_, v))| (left + step * i as f64, y_of(*v)))
        .collect();
    let poly: Vec<String> = points
        .iter()
        .map(|(x, y)| format!("{:.1},{:.1}", x, y))
        .collect();
    svg.push_str(&format!(
        "<polyline points=\"{}\" fill=\"none\" stroke=\"#3b82f6\" stroke-width=\"3\" stroke-linejoin=\"round\" stroke-linecap=\"round\"/>",
        poly.join(" ")
    ));
    for (i, (x, y)) in points.iter().enumerate() {
        svg.push_str(&format!(
            "<circle cx=\"{:.1}\" cy=\"{:.1}\" r=\"5\" fill=\"#14161a\" stroke=\"#3b82f6\" stroke-width=\"3\"/>",
            x, y
        ));
        let short: String = data[i].0.chars().take(12).collect();
        svg.push_str(&format!(
            "<text x=\"{:.1}\" y=\"{}\" font-family=\"Segoe UI,Arial,sans-serif\" font-size=\"12\" fill=\"#bdc1c6\" text-anchor=\"middle\">{}</text>",
            x,
            H - bottom + 26.0,
            xml_escape(&short)
        ));
        svg.push_str(&format!(
            "<text x=\"{:.1}\" y=\"{:.1}\" font-family=\"Segoe UI,Arial,sans-serif\" font-size=\"12\" fill=\"#e8eaed\" text-anchor=\"middle\">{}</text>",
            x,
            y - 12.0,
            fmt(data[i].1)
        ));
    }
    svg.push_str("</svg>");
    svg
}

fn pie_svg(title: &str, data: &[(String, f64)]) -> String {
    let cx = 250.0;
    let cy = 245.0;
    let r = 150.0;
    let total: f64 = data.iter().map(|(_, v)| v.abs()).sum();
    if total <= 0.0 {
        return bar_svg(title, data);
    }

    let mut svg = frame(title);
    let mut angle = -90.0f64;
    for (i, (_, value)) in data.iter().enumerate() {
        let sweep = value.abs() / total * 360.0;
        let end = angle + sweep;
        let (x1, y1) = polar(cx, cy, r, angle);
        let (x2, y2) = polar(cx, cy, r, end);
        let large = if sweep > 180.0 { 1 } else { 0 };
        svg.push_str(&format!(
            "<path d=\"M {cx} {cy} L {x1:.1} {y1:.1} A {r} {r} 0 {large} 1 {x2:.1} {y2:.1} Z\" fill=\"{}\" stroke=\"#14161a\" stroke-width=\"2\"/>",
            PALETTE[i % PALETTE.len()],
            cx = cx,
            cy = cy,
            x1 = x1,
            y1 = y1,
            r = r,
            large = large,
            x2 = x2,
            y2 = y2
        ));
        angle = end;
    }
    // Legend.
    for (i, (label, value)) in data.iter().enumerate() {
        let y = 130.0 + i as f64 * 32.0;
        svg.push_str(&format!(
            "<rect x=\"450\" y=\"{:.1}\" width=\"16\" height=\"16\" rx=\"3\" fill=\"{}\"/>",
            y - 12.0,
            PALETTE[i % PALETTE.len()]
        ));
        svg.push_str(&format!(
            "<text x=\"478\" y=\"{:.1}\" font-family=\"Segoe UI,Arial,sans-serif\" font-size=\"14\" fill=\"#e8eaed\">{} - {} ({:.0}%)</text>",
            y,
            xml_escape(&label.chars().take(18).collect::<String>()),
            fmt(*value),
            value.abs() / total * 100.0
        ));
    }
    svg.push_str("</svg>");
    svg
}

fn polar(cx: f64, cy: f64, r: f64, angle_deg: f64) -> (f64, f64) {
    let a = angle_deg.to_radians();
    (cx + r * a.cos(), cy + r * a.sin())
}

// ─────────────────────────────────────────────────────────────────────────────
// tests
// ─────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_a_url() {
        assert_eq!(
            first_url("fetch image from https://example.com/a.png please"),
            Some("https://example.com/a.png".to_string())
        );
        assert_eq!(first_url("no address here"), None);
    }

    #[test]
    fn reads_numbers_out_of_a_request() {
        let series = parse_series("sales: 12, 20, 15");
        assert_eq!(series.len(), 3);
        assert_eq!(series[0], ("sales".to_string(), 12.0));
        assert_eq!(series[1], ("sales 1".to_string(), 20.0));
        assert_eq!(series[2].1, 15.0);
    }

    #[test]
    fn bare_numbers_get_names() {
        let series = parse_series("chart of 5, 10, 15");
        assert_eq!(series.len(), 3);
        assert_eq!(series[0].0, "Item 1");
        assert_eq!(series[2].0, "Item 3");
    }

    #[test]
    fn reads_paired_numbers() {
        let series = parse_series("Jan 5, Feb 8, Mar 12");
        assert_eq!(series.len(), 3);
        assert_eq!(series[0], ("Jan".to_string(), 5.0));
        assert_eq!(series[2], ("Mar".to_string(), 12.0));
    }

    #[test]
    fn a_graph_theory_question_is_not_a_chart_request() {
        assert!(!wants_chart("explain graph theory to me"));
        assert!(wants_chart("make me a bar chart of the results"));
    }

    #[test]
    fn a_picture_request_is_spotted() {
        assert!(wants_picture("generate an image of a red fox"));
        assert!(wants_picture("image of a red fox"));
        assert!(!wants_picture("what is an image file"));
    }

    #[test]
    fn the_prompt_is_cleaned_up() {
        assert_eq!(
            picture_prompt("please generate an image of a red fox in the snow"),
            "red fox in the snow"
        );
    }

    #[test]
    fn a_chart_is_drawn() {
        let svg = chart("bar chart of scores: 4, 8, 15").expect("chart");
        assert!(svg.starts_with("data:image/svg+xml;base64,"));
        let head = frame("Scores");
        assert!(head.contains("x=\"380\""), "expected numeric SVG x coordinate, got: {head}");
        assert!(!head.contains("{W}/2") && !head.contains("760/2"));
    }

    #[test]
    fn ssrf_guard_blocks_private_loopback_and_metadata_urls() {
        for bad in [
            "http://127.0.0.1:9332/api/config",
            "http://localhost/image.png",
            "http://[::1]:9332/api/config",
            "http://169.254.169.254/latest/meta-data/",
            "http://10.0.0.1/secret.png",
            "http://192.168.1.5/cam.jpg",
            "http://172.16.0.1/int.png",
            "http://100.64.0.1/cgnat.png",
            "https://user:pass@example.com/a.png",
            "file:///C:/Windows/win.ini",
        ] {
            assert!(
                validate_public_image_url(bad, false).is_err(),
                "SSRF guard should reject {bad}"
            );
        }
        assert!(validate_public_image_url("https://example.com/pic.png", false).is_ok());
    }

    #[test]
    fn offline_mode_blocks_remote_fetch_and_renders_offline_poster() {
        let fetched = fetch("https://example.com/pic.png", true);
        assert!(fetched.is_err());
        let (data_url, used_offline) = generate("sunset mountain", true).expect("offline poster");
        assert!(used_offline);
        assert!(data_url.starts_with("data:image/svg+xml;base64,"));
    }
}
