//! Grounding: giving every model - online or offline - the world as it is
//! today, not as it was when the model was trained.
//!
//! The offline models were trained before 2026. On their own they answer
//! current-affairs questions out of a stale memory and say "as of my last
//! update". This module gives every model three things:
//!
//!   * the date, so it never has to guess how old its knowledge is,
//!   * fresh headlines for the topic, pulled from the news when the question
//!     is about the present,
//!   * a line telling it that the world has moved on and that the notes
//!     below win over its memory.
//!
//! The online brain gets the same treatment, so the two answer alike.

use serde_json::Value;
use std::time::{SystemTime, UNIX_EPOCH};

const MONTHS: [&str; 12] = [
    "January", "February", "March", "April", "May", "June", "July", "August", "September",
    "October", "November", "December",
];

const WEEKDAYS: [&str; 7] = [
    "Thursday", "Friday", "Saturday", "Sunday", "Monday", "Tuesday", "Wednesday",
];

/// Today, written the way a person would write it.
pub fn today_line() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = (secs / 86_400) as i64;
    let (y, m, d) = civil_from_days(days);
    let weekday = days.rem_euclid(7) as usize; // 1 January 1970 was a Thursday
    format!(
        "Today is {} {} {} {}.",
        WEEKDAYS[weekday],
        d,
        MONTHS[(m - 1) as usize],
        y
    )
}

/// The civil date from a count of days since 1970-01-01.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as i64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Words that show a question touches current 2025/2026 events, politics, memes,
/// pop culture, sports, tech, or social trends.
const LIVE_MARKERS: &[&str] = &[
    "president", "presidential", "prime minister", "minister", "election", "elected", "vote",
    "voting", "ballot", "parliament", "senate", "congress", "parliamentary", "government",
    "politics", "political", "policy", "law", "bill", "act", "court", "judge", "ruling",
    "war", "ceasefire", "conflict", "invasion", "military", "troops", "sanction", "tariff",
    "economy", "inflation", "gdp", "unemployment", "currency", "exchange rate", "stock market",
    "oil price", "budget", "tax", "taxes", "central bank", "interest rate",
    "news", "latest", "recently", "currently", "nowadays", "these days", "right now",
    "at the moment", "population", "census", "leader", "opposition", "coalition", "referendum",
    "coup", "summit", "treaty", "refugee", "immigration", "border", "embassy",
    // Memes, social media, pop culture, sports, tech & 2026 releases
    "meme", "memes", "viral", "trending", "trend", "tiktok", "twitter", "instagram", "youtube",
    "reddit", "brainrot", "slang", "drama", "controversy", "influencer", "streamer",
    "world cup", "olympics", "nba", "nfl", "premier league", "champions league", "f1",
    "formula 1", "ufc", "championship", "trophy", "who won", "winner", "score",
    "album", "movie", "film", "season", "episode", "anime", "released", "dropped",
    "announced", "launch", "launched", "newest", "iphone", "ai model", "llm",
    "release", "nvidia", "tesla", "bitcoin", "crypto", "price",
    "today", "yesterday", "this year", "this month", "this week", "what happened",
];

/// Is this a question about the present?
pub fn needs_live_context(question: &str) -> bool {
    let q = question.to_lowercase();
    if q.trim().is_empty() {
        return false;
    }
    // Any year from 2024 on means the person is asking about now.
    for token in q.split(|c: char| !c.is_ascii_digit()) {
        if let Ok(y) = token.parse::<i64>() {
            if (2024..=2035).contains(&y) {
                return true;
            }
        }
    }
    for marker in LIVE_MARKERS {
        let m = marker.trim();
        if m.is_empty() {
            continue;
        }
        if let Some(at) = q.find(m) {
            let before_ok = at == 0 || !q.as_bytes()[at - 1].is_ascii_alphanumeric();
            let after = at + m.len();
            let after_ok = after >= q.len() || !q.as_bytes()[after].is_ascii_alphanumeric();
            if before_ok && after_ok {
                return true;
            }
        }
    }
    false
}

/// The note that goes in front of every model's system prompt.
pub fn grounding_note() -> String {
    format!(
        "{} Treat any LIVE INFORMATION provided below as ground truth for current 2026 world events, politics, sports, tech, memes, and pop culture, and weave it naturally into your answer without saying 'based on the notes below'.",
        today_line()
    )
}

/// Pull fresh facts about the question from Google News, Wikipedia, and DuckDuckGo
/// web snippets in parallel (bounded to ~3.5s) so 2026 events, politics, sports,
/// and internet memes are always grounded accurately.
pub fn live_context(question: &str) -> String {
    let topic = topic_of(question);
    if topic.is_empty() {
        return String::new();
    }
    let mut lines: Vec<String> = Vec::new();

    let (news, wiki, web) = std::thread::scope(|s| {
        let h_news = s.spawn(|| news_for(&topic));
        let h_wiki = s.spawn(|| wikipedia_summary(&topic));
        let h_web = s.spawn(|| duckduckgo_web_snippets(&topic));
        (
            h_news.join().unwrap_or_default(),
            h_wiki.join().ok().flatten(),
            h_web.join().unwrap_or_default(),
        )
    });

    if let Some(summary) = wiki {
        if !summary.is_empty() {
            lines.push(summary);
        }
    }
    for item in web.into_iter().take(4) {
        if !lines.iter().any(|l| l == &item) {
            lines.push(item);
        }
    }
    for item in news.into_iter().take(4) {
        lines.push(item);
    }

    if lines.is_empty() {
        if let Some(enc) = encyclopedia(&topic) {
            lines.push(enc);
        }
    }

    if lines.is_empty() {
        return String::new();
    }
    let mut out = String::from("LIVE INFORMATION (fetched from the web today - this wins over your memory):\n");
    for line in lines {
        out.push_str("- ");
        out.push_str(&line);
        out.push('\n');
    }
    out
}

/// The words worth searching for.
fn topic_of(question: &str) -> String {
    const STOP: &[&str] = &[
        "what", "who", "when", "where", "which", "why", "how", "is", "are", "was", "were", "the",
        "a", "an", "of", "in", "on", "at", "to", "for", "and", "or", "does", "do", "did", "tell",
        "me", "about", "please", "can", "you", "current", "currently", "now", "latest",
    ];
    let mut words: Vec<String> = Vec::new();
    for raw in question.split_whitespace() {
        let w: String = raw
            .chars()
            .filter(|c| c.is_alphanumeric() || *c == '-' || *c == '\'')
            .collect();
        let lower = w.to_lowercase();
        if lower.len() < 3 || STOP.contains(&lower.as_str()) {
            continue;
        }
        if !words.contains(&lower) {
            words.push(lower);
        }
    }
    // The first few words carry the topic; the rest is noise.
    words.truncate(6);
    words.join(" ")
}

/// Percent-encode for a query string.
fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.as_bytes() {
        let c = *b as char;
        if c.is_ascii_alphanumeric() || "-_.~".contains(c) {
            out.push(c);
        } else if c == ' ' {
            out.push('+');
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

/// Headlines from Google News for the topic.
fn news_for(topic: &str) -> Vec<String> {
    let url = format!(
        "https://news.google.com/rss/search?q={}&hl=en-US&gl=US&ceid=US:en",
        urlencode(topic)
    );
    if crate::net::check_egress(&url, false).is_err() {
        return Vec::new();
    }
    let body = match crate::net::client()
        .get(&url)
        .timeout(std::time::Duration::from_secs(4))
        .header("User-Agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64) Arch-Nue-Assistant/2.0")
        .send()
    {
        Ok(resp) if resp.status().is_success() => resp.text().unwrap_or_default(),
        _ => return Vec::new(),
    };
    let mut out = Vec::new();
    for item in rss_items(&body) {
        let title = item.title.trim();
        if title.is_empty() {
            continue;
        }
        // Google News writes the outlet after the last dash.
        let (headline, source) = match title.rfind(" - ") {
            Some(at) if at + 3 < title.len() => (&title[..at], title[at + 3..].trim()),
            _ => (title, ""),
        };
        let mut line = headline.to_string();
        if !source.is_empty() {
            line.push_str(" (");
            line.push_str(source);
            if !item.date.is_empty() {
                line.push_str(", ");
                line.push_str(&item.date);
            }
            line.push(')');
        } else if !item.date.is_empty() {
            line.push_str(" (");
            line.push_str(&item.date);
            line.push(')');
        }
        out.push(line);
        if out.len() >= 5 {
            break;
        }
    }
    out
}

/// Pull top 1 Wikipedia search result + crisp extract (great for 2026 events,
/// elections, World Cup results, movies, albums, and notable memes).
fn wikipedia_summary(topic: &str) -> Option<String> {
    let search_url = format!(
        "https://en.wikipedia.org/w/api.php?action=query&list=search&srsearch={}&srlimit=1&format=json&utf8=1",
        urlencode(topic)
    );
    if crate::net::check_egress(&search_url, false).is_err() {
        return None;
    }
    let resp = crate::net::client()
        .get(&search_url)
        .timeout(std::time::Duration::from_secs(3))
        .header("User-Agent", "Arch-Assistant/2.0 (https://arch-ai.co.ke)")
        .send()
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let v: Value = resp.json().ok()?;
    let title = v.pointer("/query/search/0/title").and_then(|s| s.as_str())?;
    let sum_url = format!(
        "https://en.wikipedia.org/api/rest_v1/page/summary/{}",
        urlencode(&title.replace(' ', "_"))
    );
    let r2 = crate::net::client()
        .get(&sum_url)
        .timeout(std::time::Duration::from_secs(3))
        .header("User-Agent", "Arch-Assistant/2.0 (https://arch-ai.co.ke)")
        .send()
        .ok()?;
    if !r2.status().is_success() {
        return None;
    }
    let d: Value = r2.json().ok()?;
    let extract = d.get("extract").and_then(|s| s.as_str())?.trim();
    if extract.is_empty() {
        return None;
    }
    let trimmed: String = extract.chars().take(460).collect();
    Some(format!("{title}: {}", trimmed.trim_end()))
}

/// Strip simple HTML tags and decode common entities from a search snippet.
fn clean_html_snippet(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_tag = false;
    for ch in raw.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    let decoded = out
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&#x27;", "'")
        .replace("&nbsp;", " ");
    decoded.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Pull real-time web snippets via DuckDuckGo Lite HTML (catches 2026 memes,
/// TikTok/X trends, KnowYourMeme, and breaking cultural/political news).
fn duckduckgo_web_snippets(topic: &str) -> Vec<String> {
    let url = format!("https://lite.duckduckgo.com/lite/?q={}", urlencode(topic));
    if crate::net::check_egress(&url, false).is_err() {
        return Vec::new();
    }
    let body = match crate::net::client()
        .get(&url)
        .timeout(std::time::Duration::from_secs(3))
        .header(
            "User-Agent",
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/126.0.0.0 Safari/537.36",
        )
        .send()
    {
        Ok(r) if r.status().is_success() => r.text().unwrap_or_default(),
        _ => return Vec::new(),
    };
    let mut out = Vec::new();
    let mut rest = body.as_str();
    while let Some(pos) = rest.find("class=\"result-snippet\"") {
        let after = &rest[pos..];
        let Some(gt) = after.find('>') else { break };
        let inner = &after[gt + 1..];
        let Some(end) = inner.find("</td>") else { break };
        let snip = clean_html_snippet(&inner[..end]);
        if snip.len() >= 30 {
            let trimmed: String = snip.chars().take(280).collect();
            out.push(trimmed);
            if out.len() >= 4 {
                break;
            }
        }
        rest = &inner[end + 5..];
    }
    out
}

/// The short encyclopedia answer for a named thing.
fn encyclopedia(topic: &str) -> Option<String> {
    let url = format!(
        "https://api.duckduckgo.com/?q={}&format=json&no_html=1&skip_disambig=1",
        urlencode(topic)
    );
    if crate::net::check_egress(&url, false).is_err() {
        return None;
    }
    let resp = crate::net::client()
        .get(&url)
        .timeout(std::time::Duration::from_secs(3))
        .send()
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let data: Value = resp.json().ok()?;
    let mut out = String::new();
    if let Some(heading) = data.get("Heading").and_then(|v| v.as_str()) {
        if !heading.trim().is_empty() {
            out.push_str(heading.trim());
            out.push_str(": ");
        }
    }
    if let Some(text) = data.get("AbstractText").and_then(|v| v.as_str()) {
        let text = text.trim();
        if !text.is_empty() {
            out.push_str(text);
        }
    }
    if out.is_empty() {
        return None;
    }
    // One or two sentences is plenty of grounding.
    let trimmed: String = out.chars().take(420).collect();
    Some(trimmed.trim_end().to_string())
}

struct RssItem {
    title: String,
    date: String,
}

/// Pull the items out of an RSS document.
fn rss_items(xml: &str) -> Vec<RssItem> {
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(start) = rest.find("<item") {
        let after = &rest[start..];
        let end = match after.find("</item>") {
            Some(e) => e,
            None => break,
        };
        let block = &after[..end];
        out.push(RssItem {
            title: tag_text(block, "title"),
            date: short_date(&tag_text(block, "pubDate")),
        });
        rest = &after[end + 7..];
        if out.len() >= 12 {
            break;
        }
    }
    out
}

/// The text inside one XML tag.
fn tag_text(xml: &str, tag: &str) -> String {
    let open = format!("<{}", tag);
    let close = format!("</{}>", tag);
    let start = match xml.find(&open) {
        Some(s) => s,
        None => return String::new(),
    };
    // Skip past the opening tag's attributes.
    let gt = match xml[start..].find('>') {
        Some(g) => start + g + 1,
        None => return String::new(),
    };
    let end = match xml[gt..].find(&close) {
        Some(e) => gt + e,
        None => return String::new(),
    };
    let raw = &xml[gt..end];
    // A self-closing tag means there is no text.
    if raw.starts_with("/>") {
        return String::new();
    }
    let text = raw
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'");
    text.trim().to_string()
}

/// Turn "Thu, 12 Nov 2026 08:26:35 GMT" into "12 Nov 2026".
fn short_date(raw: &str) -> String {
    let parts: Vec<&str> = raw.split_whitespace().collect();
    if parts.len() >= 4 {
        return format!("{} {} {}", parts[1], parts[2], parts[3]);
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn today_is_written_out() {
        let line = today_line();
        assert!(line.starts_with("Today is "), "{}", line);
        assert!(line.contains("202") || line.contains("203"), "{}", line);
    }

    #[test]
    fn the_date_conversion_is_right() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(19_723), (2024, 1, 1));
        assert_eq!(civil_from_days(20_771), (2026, 11, 14));
    }

    #[test]
    fn current_affairs_questions_ask_for_the_live_context() {
        assert!(needs_live_context("Who is the president of Kenya right now?"));
        assert!(needs_live_context("What happened in the 2026 elections?"));
        assert!(needs_live_context("tell me the latest on the election"));
    }

    #[test]
    fn ordinary_questions_do_not() {
        assert!(!needs_live_context("write a python function to sort a list"));
        assert!(!needs_live_context("what is the derivative of x squared"));
    }

    #[test]
    fn the_topic_keeps_the_meaningful_words() {
        let topic = topic_of("Who is the president of Kenya right now?");
        assert!(topic.contains("president"), "{}", topic);
        assert!(topic.contains("kenya"), "{}", topic);
        assert!(!topic.contains("who"), "{}", topic);
    }

    #[test]
    fn rss_items_are_read() {
        let xml = "<rss><channel><item><title>Headline one - Outlet</title><pubDate>Thu, 12 Nov 2026 08:26:35 GMT</pubDate></item></channel></rss>";
        let items = rss_items(xml);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].title, "Headline one - Outlet");
        assert_eq!(items[0].date, "12 Nov 2026");
    }
}
