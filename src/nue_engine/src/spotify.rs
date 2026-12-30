//! Spotify control for Nue: plays music, manages playlists and queues, and
//! answers "what is playing" without the user touching the desktop app.
//!
//! The account is the user's own: a Spotify developer app (client id and
//! secret) is put in the config file once, Nue asks Spotify for permission
//! in the browser, and the token is kept encrypted with Windows DPAPI.
//!
//! Everything here talks to the Spotify web API. The actions cover the
//! three things the user asks for most:
//!
//!   * playing something specific  - "play Blinding Lights", "play my Road
//!     Trip playlist", "put on the album Rumours",
//!   * the playback switches       - shuffle, repeat, volume, skip, seek,
//!   * the playlists               - list, create, rename, follow, add a
//!     song, remove a song, reorder, and the songs inside them.

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The Spotify developer application.
#[derive(Clone, Debug, Default)]
pub struct Config {
    pub client_id: String,
    pub client_secret: String,
    pub redirect_uri: String,
}

impl Config {
    pub fn ready(&self) -> bool {
        !self.client_id.trim().is_empty()
    }
}

/// The permission Nue asks Spotify for.
const SCOPES: &str = "user-read-playback-state user-modify-playback-state \
user-read-currently-playing playlist-read-private playlist-modify-private \
playlist-modify-public user-library-read user-library-modify user-read-email \
user-read-recently-played user-top-read app-remote-control streaming";

/// Where the developer app is written down.
fn config_path() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA").unwrap_or_default();
    PathBuf::from(base)
        .join("Nue App")
        .join("config")
        .join("spotify.json")
}

/// Where the token is kept, encrypted.
fn token_path() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA").unwrap_or_default();
    PathBuf::from(base)
        .join("Nue App")
        .join("secure")
        .join("spotify.bin")
}

// ─────────────────────────────────────────────────────────────────────────
// The settings and the token, kept in memory so every call is cheap
// ─────────────────────────────────────────────────────────────────────────

/// The settings, cached for a short while.
static CONFIG_CACHE: OnceLock<Mutex<(Option<Config>, u64)>> = OnceLock::new();

/// How long the settings are read from disk.
const CONFIG_TTL: u64 = 30;

/// Read the developer app details.
pub fn config() -> Config {
    let cell = CONFIG_CACHE.get_or_init(|| Mutex::new((None, 0)));
    let now = now_secs();
    {
        let guard = match cell.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        if let (Some(cfg), checked) = (&guard.0, guard.1) {
            if now.saturating_sub(checked) < CONFIG_TTL {
                return cfg.clone();
            }
        }
    }
    let fresh = read_config();
    if let Ok(mut guard) = cell.lock() {
        *guard = (Some(fresh.clone()), now);
    }
    fresh
}

fn read_config() -> Config {
    let Ok(text) = fs::read_to_string(config_path()) else {
        return Config::default();
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return Config::default();
    };
    Config {
        client_id: value
            .get("client_id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string(),
        client_secret: value
            .get("client_secret")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string(),
        redirect_uri: {
            let given = value
                .get("redirect_uri")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if given.is_empty() {
                "http://127.0.0.1:9332/spotify/callback".to_string()
            } else {
                given
            }
        },
    }
}

/// Write the developer app details.
pub fn save_config(client_id: &str, client_secret: &str, redirect_uri: &str) -> Result<(), String> {
    let path = config_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("could not make the folder: {e}"))?;
    }
    let value = json!({
        "client_id": client_id.trim(),
        "client_secret": client_secret.trim(),
        "redirect_uri": redirect_uri.trim(),
    });
    fs::write(&path, serde_json::to_string_pretty(&value).unwrap_or_default())
        .map_err(|e| format!("could not write the settings: {e}"))?;
    // The settings changed, so the cached copy is dropped.
    let cell = CONFIG_CACHE.get_or_init(|| Mutex::new((None, 0)));
    if let Ok(mut guard) = cell.lock() {
        *guard = (None, 0);
    }
    Ok(())
}

/// The token Spotify gave us.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Token {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_at: u64,
}

impl Token {
    fn expired(&self) -> bool {
        self.access_token.is_empty()
            || SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs() + 60 > self.expires_at)
                .unwrap_or(true)
    }
}

// ─────────────────────────────────────────────────────────────────────────
// Windows DPAPI: the token is only readable by this user on this machine
// ─────────────────────────────────────────────────────────────────────────

#[cfg(windows)]
mod dpapi {
    use std::ffi::c_void;

    #[link(name = "crypt32")]
    extern "system" {
        fn CryptProtectData(
            input: *const DataBlob,
            description: *const u16,
            entropy: *const DataBlob,
            reserved: *mut c_void,
            prompt: *mut c_void,
            flags: u32,
            output: *mut DataBlob,
        ) -> i32;
        fn CryptUnprotectData(
            input: *const DataBlob,
            description: *mut *mut u16,
            entropy: *const DataBlob,
            reserved: *mut c_void,
            prompt: *mut c_void,
            flags: u32,
            output: *mut DataBlob,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn LocalFree(h_mem: *mut c_void) -> *mut c_void;
    }

    fn volatile_zero(buf: &mut [u8]) {
        for b in buf.iter_mut() {
            unsafe { std::ptr::write_volatile(b, 0) };
        }
        std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
    }

    #[repr(C)]
    pub struct DataBlob {
        pub cb_data: u32,
        pub pb_data: *mut u8,
    }

    /// Encrypt with the user's own key.
    pub fn protect(data: &[u8]) -> Option<Vec<u8>> {
        unsafe {
            let input = DataBlob {
                cb_data: data.len() as u32,
                pb_data: data.as_ptr() as *mut u8,
            };
            let mut output = DataBlob {
                cb_data: 0,
                pb_data: std::ptr::null_mut(),
            };
            let ok = CryptProtectData(
                &input,
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0x01,
                &mut output,
            );
            if ok == 0 || output.pb_data.is_null() {
                return None;
            }
            let out = std::slice::from_raw_parts(output.pb_data, output.cb_data as usize).to_vec();
            LocalFree(output.pb_data as *mut c_void);
            Some(out)
        }
    }

    /// Decrypt with the user's own key.
    pub fn unprotect(data: &[u8]) -> Option<Vec<u8>> {
        unsafe {
            let input = DataBlob {
                cb_data: data.len() as u32,
                pb_data: data.as_ptr() as *mut u8,
            };
            let mut output = DataBlob {
                cb_data: 0,
                pb_data: std::ptr::null_mut(),
            };
            let mut desc: *mut u16 = std::ptr::null_mut();
            let ok = CryptUnprotectData(
                &input,
                &mut desc,
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0x01,
                &mut output,
            );
            if ok == 0 || output.pb_data.is_null() {
                if !desc.is_null() {
                    LocalFree(desc as *mut c_void);
                }
                return None;
            }
            let slice = std::slice::from_raw_parts_mut(output.pb_data, output.cb_data as usize);
            let out = slice.to_vec();
            volatile_zero(slice);
            LocalFree(output.pb_data as *mut c_void);
            if !desc.is_null() {
                LocalFree(desc as *mut c_void);
            }
            Some(out)
        }
    }
}

/// Keep the token on disk, encrypted.
fn save_token(token: &Token) -> Result<(), String> {
    let path = token_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("could not make the folder: {e}"))?;
    }
    let text = serde_json::to_string(token).unwrap_or_default();
    let bytes = text.as_bytes();
    #[cfg(windows)]
    let bytes = dpapi::protect(bytes).ok_or("Windows would not encrypt the token")?;
    fs::write(&path, bytes).map_err(|e| format!("could not write the token: {e}"))
}

/// Read the token back.
fn load_token() -> Token {
    let Ok(bytes) = fs::read(token_path()) else {
        return Token::default();
    };
    #[cfg(windows)]
    let bytes = match dpapi::unprotect(&bytes) {
        Some(plain) => plain,
        None => return Token::default(),
    };
    let Ok(text) = String::from_utf8(bytes) else {
        return Token::default();
    };
    serde_json::from_str(&text).unwrap_or_default()
}

/// The token, cached in memory.
static TOKEN_CACHE: OnceLock<Mutex<Option<Token>>> = OnceLock::new();

/// Forget the token (the user signed out).
pub fn forget_token() {
    let _ = fs::remove_file(token_path());
    let cell = TOKEN_CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = cell.lock() {
        *guard = None;
    }
}

fn cached_token() -> Token {
    let cell = TOKEN_CACHE.get_or_init(|| Mutex::new(None));
    let guard = match cell.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    guard.clone().unwrap_or_default()
}

fn remember_token(token: &Token) {
    let cell = TOKEN_CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = cell.lock() {
        *guard = Some(token.clone());
    }
}

// ─────────────────────────────────────────────────────────────────────────
// The Spotify web API
// ─────────────────────────────────────────────────────────────────────────

/// The HTTP client every Spotify call shares.
///
/// One client means one connection pool, so the second call does not pay
/// for a TLS handshake again.
fn api_client() -> &'static reqwest::blocking::Client {
    static CLIENT: OnceLock<reqwest::blocking::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(20))
            .connect_timeout(Duration::from_secs(8))
            .pool_max_idle_per_host(4)
            .build()
            .unwrap_or_default()
    })
}

/// A small client for the Spotify web API.
struct Api {
    client: &'static reqwest::blocking::Client,
    base: String,
}

impl Api {
    fn new() -> Api {
        Api {
            client: api_client(),
            base: "https://api.spotify.com/v1".to_string(),
        }
    }

    /// The full address of a call.
    fn url(&self, path: &str, query: &[(&str, String)]) -> String {
        let mut url = format!("{}{}", self.base, path);
        if !query.is_empty() {
            let parts: Vec<String> = query
                .iter()
                .map(|(k, v)| format!("{k}={}", crate::browser::urlencode(v)))
                .collect();
            url.push('?');
            url.push_str(&parts.join("&"));
        }
        url
    }

    /// A GET with the token.
    fn get(&self, token: &str, path: &str, query: &[(&str, String)]) -> Result<Value, String> {
        let url = self.url(path, query);
        crate::net::check_egress(&url, false).map_err(|e| e.to_string())?;
        let response = self
            .client
            .get(&url)
            .bearer_auth(token)
            .send()
            .map_err(|e| format!("Spotify did not answer: {e}"))?;
        let status = response.status();
        let text = response.text().unwrap_or_default();
        if !status.is_success() {
            return Err(spify_error(&text, status.as_u16()));
        }
        Ok(serde_json::from_str(&text).unwrap_or(json!({})))
    }

    /// A call with a body.
    fn send(
        &self,
        method: reqwest::Method,
        token: &str,
        path: &str,
        query: &[(&str, String)],
        body: Option<Value>,
    ) -> Result<Value, String> {
        let url = self.url(path, query);
        crate::net::check_egress(&url, false).map_err(|e| e.to_string())?;
        let mut request = self.client.request(method, &url).bearer_auth(token);
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request
            .send()
            .map_err(|e| format!("Spotify did not answer: {e}"))?;
        let status = response.status();
        let text = response.text().unwrap_or_default();
        if !status.is_success() {
            return Err(spify_error(&text, status.as_u16()));
        }
        if text.trim().is_empty() {
            return Ok(json!({"ok": true}));
        }
        Ok(serde_json::from_str(&text).unwrap_or(json!({"ok": true})))
    }
}

/// The message Spotify sends when it says no.
fn spify_error(text: &str, status: u16) -> String {
    if let Ok(value) = serde_json::from_str::<Value>(text) {
        if let Some(message) = value
            .get("error")
            .and_then(|e| e.get("message"))
            .and_then(|m| m.as_str())
        {
            return format!("Spotify said: {message}");
        }
    }
    format!("Spotify refused that (error {status}).")
}

/// The token, refreshed when it is old.
pub fn access_token() -> Result<String, String> {
    let config = config();
    if !config.ready() {
        return Err(
            "Spotify is not set up yet. Put your Spotify client id and secret in the settings first."
                .to_string(),
        );
    }
    let mut token = cached_token();
    if token.access_token.is_empty() {
        token = load_token();
    }
    if !token.expired() {
        return Ok(token.access_token);
    }
    if token.refresh_token.is_empty() {
        return Err("Spotify is not connected yet. Ask Nue to connect Spotify.".to_string());
    }
    let fresh = refresh(&config, &token.refresh_token)?;
    save_token(&fresh).ok();
    remember_token(&fresh);
    Ok(fresh.access_token)
}

/// Ask Spotify for a new token with the refresh token.
fn refresh(config: &Config, refresh_token: &str) -> Result<Token, String> {
    let token_url = "https://accounts.spotify.com/api/token";
    crate::net::check_egress(token_url, false).map_err(|e| e.to_string())?;
    let basic = base64_encode(format!("{}:{}", config.client_id, config.client_secret).as_bytes());
    let response = api_client()
        .post(token_url)
        .header("Authorization", format!("Basic {basic}"))
        .form(&[("grant_type", "refresh_token"), ("refresh_token", refresh_token)])
        .send()
        .map_err(|e| format!("Spotify did not answer: {e}"))?;
    let status = response.status();
    let value: Value = response.json().unwrap_or(json!({}));
    if !status.is_success() {
        return Err(spify_error(&value.to_string(), status.as_u16()));
    }
    Ok(Token {
        access_token: value
            .get("access_token")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        refresh_token: value
            .get("refresh_token")
            .and_then(|v| v.as_str())
            .unwrap_or(refresh_token)
            .to_string(),
        expires_at: now_secs() + value.get("expires_in").and_then(|v| v.as_u64()).unwrap_or(3600),
    })
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// base64 for the HTTP basic header.
fn base64_encode(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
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

// ─────────────────────────────────────────────────────────────────────────
// Signing in
// ─────────────────────────────────────────────────────────────────────────

fn constant_time_eq_str(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() || ab.is_empty() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// The address the user has to open to give Nue permission.
pub fn authorize_url() -> Result<String, String> {
    let config = config();
    if !config.ready() {
        return Err(
            "Spotify is not set up yet. Put your Spotify client id and secret in the settings first."
                .to_string(),
        );
    }
    // PKCE + random OAuth CSRF state bound together until callback completes.
    let verifier = random_text(64);
    let state = random_text(32);
    let challenge = base64_url(&Sha256::digest(verifier.as_bytes()));
    let scope = SCOPES.replace(' ', "+");
    let url = format!(
        "https://accounts.spotify.com/authorize?response_type=code&client_id={}&scope={}&redirect_uri={}&code_challenge={}&code_challenge_method=S256&state={}",
        crate::browser::urlencode(&config.client_id),
        scope,
        crate::browser::urlencode(&config.redirect_uri),
        challenge,
        crate::browser::urlencode(&state)
    );
    // Keep verifier + CSRF state until callback returns.
    let path = config_path().with_extension("pkce");
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let blob = json!({"verifier": verifier, "state": state}).to_string();
    let _ = fs::write(path, blob);
    Ok(url)
}

/// Trade the code Spotify sent back for a token after verifying OAuth CSRF state.
pub fn exchange_code(code: &str, returned_state: &str) -> Result<String, String> {
    let token_url = "https://accounts.spotify.com/api/token";
    crate::net::check_egress(token_url, false).map_err(|e| e.to_string())?;
    let config = config();
    if !config.ready() {
        return Err("Spotify is not set up yet.".to_string());
    }
    let pkce_raw = fs::read_to_string(config_path().with_extension("pkce")).unwrap_or_default();
    let (verifier, expected_state) = if let Ok(v) = serde_json::from_str::<Value>(&pkce_raw) {
        (
            v.get("verifier").and_then(|s| s.as_str()).unwrap_or("").to_string(),
            v.get("state").and_then(|s| s.as_str()).unwrap_or("").to_string(),
        )
    } else {
        (pkce_raw.trim().to_string(), String::new())
    };
    if expected_state.is_empty() || !constant_time_eq_str(&expected_state, returned_state.trim()) {
        let _ = fs::remove_file(config_path().with_extension("pkce"));
        return Err("Spotify sign-in state check failed. Please start Spotify sign-in again.".to_string());
    }
    let basic = base64_encode(format!("{}:{}", config.client_id, config.client_secret).as_bytes());
    let mut form = vec![
        ("grant_type", "authorization_code".to_string()),
        ("code", code.to_string()),
        ("redirect_uri", config.redirect_uri.clone()),
    ];
    if !verifier.trim().is_empty() {
        form.push(("code_verifier", verifier.trim().to_string()));
    }
    let response = api_client()
        .post(token_url)
        .header("Authorization", format!("Basic {basic}"))
        .form(&form)
        .send()
        .map_err(|e| format!("Spotify did not answer: {e}"))?;
    let status = response.status();
    let value: Value = response.json().unwrap_or(json!({}));
    if !status.is_success() {
        return Err(spify_error(&value.to_string(), status.as_u16()));
    }
    let token = Token {
        access_token: value
            .get("access_token")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        refresh_token: value
            .get("refresh_token")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        expires_at: now_secs() + value.get("expires_in").and_then(|v| v.as_u64()).unwrap_or(3600),
    };
    if token.access_token.is_empty() {
        return Err("Spotify did not give a token.".to_string());
    }
    save_token(&token)?;
    remember_token(&token);
    let _ = fs::remove_file(config_path().with_extension("pkce"));
    Ok("Spotify is connected.".to_string())
}

/// Some random text for the PKCE secret.
///
/// The bytes come from the operating system's random source, so the secret
/// cannot be guessed from the moment it was made.
fn random_text(len: usize) -> String {
    const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-._~";
    let mut bytes = vec![0u8; len];
    if getrandom::getrandom(&mut bytes).is_err() {
        // The system source is not available, so fall back to the clock.
        let mut state = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(1)
            ^ (std::process::id() as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        for b in bytes.iter_mut() {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            *b = (state & 0xff) as u8;
        }
    }
    bytes
        .into_iter()
        .map(|b| T[(b as usize) % T.len()] as char)
        .collect()
}

/// base64 without the padding, for the PKCE challenge.
fn base64_url(data: &[u8]) -> String {
    base64_encode(data)
        .replace('+', "-")
        .replace('/', "_")
        .trim_end_matches('=')
        .to_string()
}

// ─────────────────────────────────────────────────────────────────────────
// Looking things up
// ─────────────────────────────────────────────────────────────────────────

/// The song that is playing right now.
pub fn now_playing(token: &str) -> Result<Value, String> {
    Api::new().get(token, "/me/player", &[])
}

/// The playlists of the user.
pub fn playlists(token: &str, limit: usize) -> Result<Value, String> {
    Api::new().get(token, "/me/playlists", &[("limit", limit.to_string())])
}

/// The playlists of a user by their id.
pub fn user_playlists(token: &str, user_id: &str, limit: usize) -> Result<Value, String> {
    Api::new().get(
        token,
        &format!("/users/{}/playlists", crate::browser::urlencode(user_id)),
        &[("limit", limit.to_string())],
    )
}

/// The devices that can play.
pub fn devices(token: &str) -> Result<Value, String> {
    Api::new().get(token, "/me/player/devices", &[])
}

/// Find a song, an album, an artist or a playlist.
pub fn search(token: &str, query: &str, kind: &str, limit: usize) -> Result<Value, String> {
    Api::new().get(
        token,
        "/search",
        &[
            ("q", query.to_string()),
            ("type", kind.to_string()),
            ("limit", limit.to_string()),
        ],
    )
}

/// The songs the user saved.
pub fn saved_tracks(token: &str, limit: usize) -> Result<Value, String> {
    Api::new().get(token, "/me/tracks", &[("limit", limit.to_string())])
}

/// The first track that matches a name.
fn first_track_uri(token: &str, query: &str) -> Result<(String, String), String> {
    let found = search(token, query, "track", 1)?;
    let item = found
        .get("tracks")
        .and_then(|t| t.get("items"))
        .and_then(|v| v.as_array())
        .and_then(|a| a.first())
        .cloned()
        .unwrap_or(Value::Null);
    let uri = item
        .get("uri")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if uri.is_empty() {
        return Err(format!("I could not find \"{}\" on Spotify.", query));
    }
    let name = item
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or(query)
        .to_string();
    Ok((uri, name))
}

/// Find a playlist of the user by its name.
fn find_playlist(token: &str, wanted: &str) -> Result<(String, String), String> {
    let want = wanted.trim().to_lowercase();
    // The names are checked without the "playlist" word at the end, because
    // people say "my Road Trip playlist".
    let bare = want.trim_end_matches(" playlist").trim().to_string();
    let lists = playlists(token, 50)?;
    let items = lists
        .get("items")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let mut fallback: Option<(String, String)> = None;
    for p in &items {
        let name = p.get("name").and_then(|v| v.as_str()).unwrap_or("");
        let id = p.get("id").and_then(|v| v.as_str()).unwrap_or("");
        if id.is_empty() {
            continue;
        }
        let low = name.to_lowercase();
        if low == want || low == bare {
            return Ok((id.to_string(), name.to_string()));
        }
        if low.contains(&bare) || bare.contains(&low) {
            fallback = Some((id.to_string(), name.to_string()));
        }
    }
    fallback.ok_or_else(|| format!("I could not find a playlist called \"{}\".", wanted))
}

/// The name of the artist of a track.
fn artist_name(track: &Value) -> String {
    track
        .get("artists")
        .and_then(|v| v.as_array())
        .and_then(|a| a.first())
        .and_then(|a| a.get("name"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string()
}

/// The track that is playing right now, with its id and uri.
fn current_track(token: &str) -> Result<Value, String> {
    let player = Api::new().get(token, "/me/player", &[])?;
    let item = player
        .get("item")
        .cloned()
        .unwrap_or(Value::Null);
    if item.is_null() {
        return Err("Nothing is playing right now.".to_string());
    }
    Ok(item)
}

/// The ids of the user's saved (liked) tracks, up to a limit.
fn saved_track_uris(token: &str, limit: usize) -> Result<Vec<String>, String> {
    let list = saved_tracks(token, limit)?;
    let mut uris = Vec::new();
    if let Some(items) = list.get("items").and_then(|i| i.as_array()) {
        for t in items {
            if let Some(track) = t.get("track") {
                if let Some(uri) = track.get("uri").and_then(|v| v.as_str()) {
                    uris.push(uri.to_string());
                }
            }
        }
    }
    if uris.is_empty() {
        return Err("You do not have any saved songs yet.".to_string());
    }
    Ok(uris)
}

// ─────────────────────────────────────────────────────────────────────────
// The actions
// ─────────────────────────────────────────────────────────────────────────

/// Run a Spotify action.
///
/// Every action hands back a sentence the user can hear, plus the raw
/// Spotify answer when there is one worth showing.
pub fn dispatch(action: &str, params: &Value) -> Value {
    let action = action.trim().to_lowercase().replace(['-', ' '], "_");

    // Signing out does not need a token, so it is handled first.
    if action == "disconnect" || action == "sign_out" {
        forget_token();
        return json!({
            "ok": true,
            "message": "Spotify is disconnected.",
        });
    }

    let token = match access_token() {
        Ok(t) => t,
        Err(e) => return json!({"ok": false, "error": e}),
    };
    let api = Api::new();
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

    let result: Result<Value, String> = match action.as_str() {
        // ── what is playing ────────────────────────────────────────────
        "now_playing" | "status" => now_playing(&token).map(|v| {
            let name = v
                .get("item")
                .and_then(|i| i.get("name"))
                .and_then(|n| n.as_str())
                .unwrap_or("");
            let artist = v
                .get("item")
                .and_then(|i| i.get("artists"))
                .and_then(|a| a.as_array())
                .and_then(|a| a.first())
                .and_then(|a| a.get("name"))
                .and_then(|n| n.as_str())
                .unwrap_or("");
            let playing = v.get("is_playing").and_then(|b| b.as_bool()).unwrap_or(false);
            let message = if name.is_empty() {
                "Nothing is playing.".to_string()
            } else if playing {
                format!("Now playing {name} by {artist}.")
            } else {
                format!("Paused on {name} by {artist}.")
            };
            json!({"ok": true, "message": message, "result": v})
        }),

        // ── the playback switches ──────────────────────────────────────
        "pause" => api
            .send(
                reqwest::Method::PUT,
                &token,
                "/me/player/pause",
                &[],
                Some(json!({})),
            )
            .map(|_| json!({"ok": true, "message": "Paused."})),
        "resume" | "unpause" => api
            .send(
                reqwest::Method::PUT,
                &token,
                "/me/player/play",
                &[],
                Some(json!({})),
            )
            .map(|_| json!({"ok": true, "message": "Playing again."})),
        "next" | "skip" => api
            .send(reqwest::Method::POST, &token, "/me/player/next", &[], None)
            .map(|_| json!({"ok": true, "message": "Skipped to the next song."})),
        "previous" | "back" => api
            .send(reqwest::Method::POST, &token, "/me/player/previous", &[], None)
            .map(|_| json!({"ok": true, "message": "Going back a song."})),
        "seek" => {
            let ms = number("position_ms", 0.0).max(0.0) as i64;
            api.send(
                reqwest::Method::PUT,
                &token,
                "/me/player/seek",
                &[("position_ms", ms.to_string())],
                None,
            )
            .map(|_| {
                json!({
                    "ok": true,
                    "message": format!("Jumped to {}.", clock_text(ms)),
                })
            })
        }
        "volume" => {
            let volume = number("volume", 50.0).clamp(0.0, 100.0);
            api.send(
                reqwest::Method::PUT,
                &token,
                "/me/player/volume",
                &[("volume_percent", volume.to_string())],
                None,
            )
            .map(|_| {
                json!({
                    "ok": true,
                    "message": format!("The volume is {} percent.", volume.round() as i64),
                    "volume": volume.round() as i64,
                })
            })
        }
        "shuffle" => {
            let state = match text("state").to_lowercase().as_str() {
                "false" | "off" | "no" | "0" => "false",
                _ => "true",
            };
            api.send(
                reqwest::Method::PUT,
                &token,
                "/me/player/shuffle",
                &[("state", state.to_string())],
                None,
            )
            .map(|_| {
                json!({
                    "ok": true,
                    "message": if state == "true" {
                        "Shuffle is on."
                    } else {
                        "Shuffle is off."
                    },
                    "state": state,
                })
            })
        }
        "repeat" => {
            let state = match text("state").to_lowercase().as_str() {
                "track" | "song" | "one" => "track",
                "context" | "playlist" | "all" => "context",
                _ => "off",
            };
            api.send(
                reqwest::Method::PUT,
                &token,
                "/me/player/repeat",
                &[("state", state.to_string())],
                None,
            )
            .map(|_| {
                let message = match state {
                    "track" => "This song will repeat.",
                    "context" => "The whole playlist will repeat.",
                    _ => "Repeat is off.",
                };
                json!({"ok": true, "message": message, "state": state})
            })
        }
        "queue" => {
            let uri = text("uri");
            api.send(
                reqwest::Method::POST,
                &token,
                "/me/player/queue",
                &[("uri", uri.clone())],
                None,
            )
            .map(|_| json!({"ok": true, "message": "It is in the queue."}))
        }
        "queue_query" => (|| -> Result<Value, String> {
            let query = text("query");
            let (uri, name) = first_track_uri(&token, &query)?;
            api.send(
                reqwest::Method::POST,
                &token,
                "/me/player/queue",
                &[("uri", uri)],
                None,
            )
            .map(|_| json!({"ok": true, "message": format!("{name} is in the queue.")}))
        })(),

        // ── playing something specific ─────────────────────────────────
        "play_liked" | "play_saved" => (|| -> Result<Value, String> {
            let uris = saved_track_uris(&token, 100)?;
            let name = uris.len();
            api.send(
                reqwest::Method::PUT,
                &token,
                "/me/player/play",
                &[],
                Some(json!({"uris": uris})),
            )
            .map(|_| json!({"ok": true, "message": format!("Playing your {name} liked songs.")}))
        })(),
        "like" | "like_current" => (|| -> Result<Value, String> {
            let track = current_track(&token)?;
            let id = track
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if id.is_empty() {
                return Err("Spotify did not tell me what song this is.".to_string());
            }
            let name = track
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("this song")
                .to_string();
            api.send(
                reqwest::Method::PUT,
                &token,
                "/me/tracks",
                &[("ids", id.clone())],
                None,
            )
            .map(|_| json!({"ok": true, "message": format!("I liked {name}.")}))
        })(),
        "unlike" | "unlike_current" => (|| -> Result<Value, String> {
            let track = current_track(&token)?;
            let id = track
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if id.is_empty() {
                return Err("Spotify did not tell me what song this is.".to_string());
            }
            let name = track
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("this song")
                .to_string();
            api.send(
                reqwest::Method::DELETE,
                &token,
                "/me/tracks",
                &[("ids", id.clone())],
                None,
            )
            .map(|_| json!({"ok": true, "message": format!("I unliked {name}.")}))
        })(),
        "add_current_to_playlist" => (|| -> Result<Value, String> {
            let track = current_track(&token)?;
            let uri = track
                .get("uri")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if uri.is_empty() {
                return Err("Spotify did not tell me what song this is.".to_string());
            }
            let (id, label) = find_playlist(&token, &text("playlist"))?;
            api.send(
                reqwest::Method::POST,
                &token,
                &format!("/playlists/{}/tracks", crate::browser::urlencode(&id)),
                &[],
                Some(json!({"uris": [uri]})),
            )
            .map(|_| {
                let name = track
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("this song")
                    .to_string();
                json!({"ok": true, "message": format!("I added {name} to {label}.")})
            })
        })(),
        "shuffle_toggle" => (|| -> Result<Value, String> {
            let player = Api::new().get(&token, "/me/player", &[])?;
            let on = player.get("shuffle_state").and_then(|v| v.as_bool()).unwrap_or(false);
            let state = if on { "false" } else { "true" };
            api.send(
                reqwest::Method::PUT,
                &token,
                "/me/player/shuffle",
                &[("state", state.to_string())],
                None,
            )
            .map(|_| {
                json!({
                    "ok": true,
                    "message": if state == "true" { "Shuffle is on." } else { "Shuffle is off." },
                    "state": state,
                })
            })
        })(),
        "repeat_toggle" => (|| -> Result<Value, String> {
            let player = Api::new().get(&token, "/me/player", &[])?;
            let state = player.get("repeat_state").and_then(|v| v.as_str()).unwrap_or("off");
            let next = match state {
                "off" => "context",
                "context" => "track",
                _ => "off",
            };
            api.send(
                reqwest::Method::PUT,
                &token,
                "/me/player/repeat",
                &[("state", next.to_string())],
                None,
            )
            .map(|_| {
                let message = match next {
                    "track" => "This song will repeat.",
                    "context" => "The whole playlist will repeat.",
                    _ => "Repeat is off.",
                };
                json!({"ok": true, "message": message, "state": next})
            })
        })(),
        "playback_position" | "position" => now_playing(&token).map(|v| {
            let ms = v.get("progress_ms").and_then(|v| v.as_i64()).unwrap_or(0);
            let name = v
                .get("item")
                .and_then(|i| i.get("name"))
                .and_then(|n| n.as_str())
                .unwrap_or("");
            let artist = v
                .get("item")
                .and_then(|i| i.get("artists"))
                .and_then(|a| a.as_array())
                .and_then(|a| a.first())
                .and_then(|a| a.get("name"))
                .and_then(|n| n.as_str())
                .unwrap_or("");
            let playing = v.get("is_playing").and_then(|b| b.as_bool()).unwrap_or(false);
            let message = if name.is_empty() {
                "Nothing is playing.".to_string()
            } else if playing {
                format!("{name} by {artist} - {}.", clock_text(ms))
            } else {
                format!("Paused on {name} by {artist} - {}.", clock_text(ms))
            };
            json!({"ok": true, "message": message, "position_ms": ms})
        }),
        "play_uri" => (|| -> Result<Value, String> {
            let uri = text("uri");
            if uri.is_empty() {
                return Err("I need the track, album or playlist to play.".to_string());
            }
            api.send(
                reqwest::Method::PUT,
                &token,
                "/me/player/play",
                &[],
                Some(json!({"uris": [uri]})),
            )
            .map(|_| json!({"ok": true, "message": format!("Playing {uri} now.")}))
        })(),

        "play" => {
            // Play a context (a playlist or an album) or a list of songs.
            let mut body = json!({});
            if let Some(context) = params.get("context_uri").and_then(|v| v.as_str()) {
                body["context_uri"] = json!(context);
            }
            if let Some(uris) = params.get("uris").and_then(|v| v.as_array()) {
                body["uris"] = json!(uris);
            }
            if let Some(offset) = params.get("offset") {
                body["offset"] = offset.clone();
            }
            if let Some(position) = params.get("position_ms").and_then(|v| v.as_f64()) {
                body["position_ms"] = json!(position as i64);
            }
            let label = text("label");
            api.send(
                reqwest::Method::PUT,
                &token,
                "/me/player/play",
                &[],
                Some(body),
            )
            .map(|_| {
                json!({
                    "ok": true,
                    "message": if label.is_empty() {
                        "Playing that now.".to_string()
                    } else {
                        format!("Playing {label} now.")
                    },
                })
            })
        }
        "play_query" => (|| -> Result<Value, String> {
            let query = text("query");
            let (uri, name) = first_track_uri(&token, &query)?;
            api.send(
                reqwest::Method::PUT,
                &token,
                "/me/player/play",
                &[],
                Some(json!({"uris": [uri]})),
            )
            .map(|_| json!({"ok": true, "message": format!("Playing {name} now.")}))
        })(),
        "play_playlist" => (|| -> Result<Value, String> {
            let name = text("name");
            let (id, label) = find_playlist(&token, &name)?;
            api.send(
                reqwest::Method::PUT,
                &token,
                "/me/player/play",
                &[],
                Some(json!({"context_uri": format!("spotify:playlist:{id}")})),
            )
            .map(|_| json!({"ok": true, "message": format!("Playing the {label} playlist.")}))
        })(),
        "play_album" => (|| -> Result<Value, String> {
            let name = text("name");
            let found = search(&token, &name, "album", 1)?;
            let album = found
                .get("albums")
                .and_then(|v| v.get("items"))
                .and_then(|v| v.as_array())
                .and_then(|a| a.first())
                .cloned()
                .unwrap_or(Value::Null);
            let uri = album
                .get("uri")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if uri.is_empty() {
                return Err(format!("I could not find the album \"{}\".", name));
            }
            let label = album
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or(&name)
                .to_string();
            api.send(
                reqwest::Method::PUT,
                &token,
                "/me/player/play",
                &[],
                Some(json!({"context_uri": uri})),
            )
            .map(|_| json!({"ok": true, "message": format!("Playing the album {label}.")}))
        })(),
        "play_artist" => (|| -> Result<Value, String> {
            let name = text("name");
            let found = search(&token, &name, "artist", 1)?;
            let artist = found
                .get("artists")
                .and_then(|v| v.get("items"))
                .and_then(|v| v.as_array())
                .and_then(|a| a.first())
                .cloned()
                .unwrap_or(Value::Null);
            let id = artist
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if id.is_empty() {
                return Err(format!("I could not find the artist \"{}\".", name));
            }
            let label = artist
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or(&name)
                .to_string();
            api.send(
                reqwest::Method::PUT,
                &token,
                "/me/player/play",
                &[],
                Some(json!({"context_uri": format!("spotify:artist:{id}")})),
            )
            .map(|_| json!({"ok": true, "message": format!("Playing {label}.")}))
        })(),
        "transfer" => (|| -> Result<Value, String> {
            // Move the sound to another device.
            let wanted = text("device").to_lowercase();
            let list = devices(&token)?;
            let items = list
                .get("devices")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            let hit = items.iter().find(|d| {
                let name = d.get("name").and_then(|v| v.as_str()).unwrap_or("").to_lowercase();
                let kind = d.get("type").and_then(|v| v.as_str()).unwrap_or("").to_lowercase();
                !wanted.is_empty()
                    && (name.contains(&wanted)
                        || kind.contains(&wanted)
                        || wanted.contains(&name))
            });
            let Some(hit) = hit else {
                return Err(format!("I could not find a device called \"{}\".", text("device")));
            };
            let device_id = hit.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let label = hit.get("name").and_then(|v| v.as_str()).unwrap_or("the device");
            api.send(
                reqwest::Method::PUT,
                &token,
                "/me/player",
                &[("device_id", device_id)],
                Some(json!({"play": true})),
            )
            .map(|_| json!({"ok": true, "message": format!("Now playing on {label}.")}))
        })(),

        // ── the library ─────────────────────────────────────────────────
        "saved" | "liked" => saved_tracks(&token, 50).map(|v| {
            let count = v
                .get("total")
                .and_then(|t| t.as_u64())
                .unwrap_or_else(|| {
                    v.get("items")
                        .and_then(|i| i.as_array())
                        .map(|a| a.len() as u64)
                        .unwrap_or(0)
                });
            json!({
                "ok": true,
                "message": format!("You have {count} songs saved."),
                "result": v,
            })
        }),
        "save" => {
            // Spotify wants the ids in the query, not in the body.
            let ids = params
                .get("ids")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str())
                        .map(|s| s.to_string())
                        .collect::<Vec<String>>()
                })
                .unwrap_or_default();
            if ids.is_empty() {
                return json!({"ok": false, "error": "I need the songs to save."});
            }
            let joined = ids.join(",");
            api.send(
                reqwest::Method::PUT,
                &token,
                "/me/tracks",
                &[("ids", joined)],
                None,
            )
            .map(|_| json!({"ok": true, "message": "Saved to your liked songs."}))
        }
        "remove_saved" => {
            let ids = params
                .get("ids")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str())
                        .map(|s| s.to_string())
                        .collect::<Vec<String>>()
                })
                .unwrap_or_default();
            if ids.is_empty() {
                return json!({"ok": false, "error": "I need the songs to remove."});
            }
            let joined = ids.join(",");
            api.send(
                reqwest::Method::DELETE,
                &token,
                "/me/tracks",
                &[("ids", joined)],
                None,
            )
            .map(|_| json!({"ok": true, "message": "Removed from your liked songs."}))
        }
        "save_query" => (|| -> Result<Value, String> {
            let query = text("query");
            let (uri, name) = first_track_uri(&token, &query)?;
            let id = uri.rsplit(':').next().unwrap_or("").to_string();
            api.send(
                reqwest::Method::PUT,
                &token,
                "/me/tracks",
                &[("ids", id)],
                None,
            )
            .map(|_| json!({"ok": true, "message": format!("{name} is in your liked songs.")}))
        })(),
        "top_tracks" => {
            let range = match text("range").to_lowercase().as_str() {
                "long" | "all time" | "all_time" => "long_term",
                "medium" | "6 months" | "6_months" | "six months" => "medium_term",
                _ => "short_term",
            };
            api.get(
                &token,
                "/me/top/tracks",
                &[("time_range", range.to_string()), ("limit", "20".to_string())],
            )
            .map(|v| json!({"ok": true, "message": "Here are the songs you listen to most.", "result": v}))
        }
        "recently_played" => api
            .get(
                &token,
                "/me/player/recently-played",
                &[("limit", "20".to_string())],
            )
            .map(|v| json!({"ok": true, "message": "Here is what you played last.", "result": v})),

        // ── the playlists ───────────────────────────────────────────────
        "playlists" => playlists(&token, 50).map(|v| {
            let items = v
                .get("items")
                .and_then(|i| i.as_array())
                .cloned()
                .unwrap_or_default();
            let names: Vec<String> = items
                .iter()
                .filter_map(|p| p.get("name").and_then(|v| v.as_str()))
                .map(|s| s.to_string())
                .collect();
            let count = v
                .get("total")
                .and_then(|t| t.as_u64())
                .unwrap_or(items.len() as u64);
            json!({
                "ok": true,
                "message": if names.is_empty() {
                    "You do not have any playlists yet.".to_string()
                } else {
                    format!("Your {} playlists: {}.", count, names.join(", "))
                },
                "result": v,
            })
        }),
        "playlist_tracks" => (|| -> Result<Value, String> {
            let name = text("name");
            let (id, label) = find_playlist(&token, &name)?;
            let list = api.get(
                &token,
                &format!("/playlists/{}/tracks", crate::browser::urlencode(&id)),
                &[("limit", "50".to_string())],
            )?;
            let items = list
                .get("items")
                .and_then(|i| i.as_array())
                .cloned()
                .unwrap_or_default();
            let names: Vec<String> = items
                .iter()
                .filter_map(|t| {
                    t.get("track")
                        .and_then(|tr| tr.get("name"))
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                })
                .collect();
            Ok(json!({
                "ok": true,
                "message": if names.is_empty() {
                    format!("The {label} playlist is empty.")
                } else {
                    format!("The {label} playlist: {}.", names.join(", "))
                },
                "result": list,
            }))
        })(),
        "playlist_create" => (|| -> Result<Value, String> {
            let name = text("name");
            if name.is_empty() {
                return Err("I need a name for the playlist.".to_string());
            }
            let me = api.get(&token, "/me", &[])?;
            let user_id = me.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
            if user_id.is_empty() {
                return Err("Spotify did not tell me who you are.".to_string());
            }
            api.send(
                reqwest::Method::POST,
                &token,
                &format!("/users/{}/playlists", crate::browser::urlencode(&user_id)),
                &[],
                Some(json!({
                    "name": name,
                    "public": params.get("public").and_then(|v| v.as_bool()).unwrap_or(false),
                    "description": text("description"),
                })),
            )
            .map(|v| {
                let id = v.get("id").and_then(|x| x.as_str()).unwrap_or("").to_string();
                json!({
                    "ok": true,
                    "message": format!("I made the playlist {name}."),
                    "playlist_id": id,
                    "result": v,
                })
            })
        })(),
        "playlist_add" => {
            let id = text("playlist");
            let uris = params
                .get("uris")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str())
                        .map(|s| s.to_string())
                        .collect::<Vec<String>>()
                })
                .unwrap_or_default();
            if id.is_empty() || uris.is_empty() {
                return json!({"ok": false, "error": "I need the playlist and the song."});
            }
            api.send(
                reqwest::Method::POST,
                &token,
                &format!("/playlists/{}/tracks", crate::browser::urlencode(&id)),
                &[],
                Some(json!({"uris": uris})),
            )
            .map(|_| json!({"ok": true, "message": "Added to the playlist."}))
        }
        "playlist_add_query" => (|| -> Result<Value, String> {
            let query = text("query");
            let (uri, song) = first_track_uri(&token, &query)?;
            let (id, label) = find_playlist(&token, &text("playlist"))?;
            api.send(
                reqwest::Method::POST,
                &token,
                &format!("/playlists/{}/tracks", crate::browser::urlencode(&id)),
                &[],
                Some(json!({"uris": [uri]})),
            )
            .map(|_| json!({"ok": true, "message": format!("I added {song} to {label}.")}))
        })(),
        "playlist_remove" => {
            let id = text("playlist");
            let tracks = params
                .get("tracks")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str())
                        .map(|s| s.to_string())
                        .collect::<Vec<String>>()
                })
                .unwrap_or_default();
            if id.is_empty() || tracks.is_empty() {
                return json!({"ok": false, "error": "I need the playlist and the song."});
            }
            let entries: Vec<Value> = tracks.iter().map(|t| json!({"uri": t})).collect();
            api.send(
                reqwest::Method::DELETE,
                &token,
                &format!("/playlists/{}/tracks", crate::browser::urlencode(&id)),
                &[],
                Some(json!({"tracks": entries})),
            )
            .map(|_| json!({"ok": true, "message": "Removed from the playlist."}))
        }
        "playlist_remove_query" => (|| -> Result<Value, String> {
            let query = text("query");
            let (uri, song) = first_track_uri(&token, &query)?;
            let (id, label) = find_playlist(&token, &text("playlist"))?;
            api.send(
                reqwest::Method::DELETE,
                &token,
                &format!("/playlists/{}/tracks", crate::browser::urlencode(&id)),
                &[],
                Some(json!({"tracks": [{"uri": uri}]})),
            )
            .map(|_| json!({"ok": true, "message": format!("I removed {song} from {label}.")}))
        })(),
        "playlist_rename" => (|| -> Result<Value, String> {
            let name = text("name");
            let new_name = text("new_name");
            if name.is_empty() || new_name.is_empty() {
                return Err("I need the playlist and its new name.".to_string());
            }
            let (id, _) = find_playlist(&token, &name)?;
            api.send(
                reqwest::Method::PUT,
                &token,
                &format!("/playlists/{}", crate::browser::urlencode(&id)),
                &[],
                Some(json!({"name": new_name})),
            )
            .map(|_| json!({"ok": true, "message": format!("The playlist is called {new_name} now.")}))
        })(),
        "playlist_follow" => (|| -> Result<Value, String> {
            let id = text("playlist");
            if id.is_empty() {
                return Err("I need the playlist.".to_string());
            }
            api.send(
                reqwest::Method::PUT,
                &token,
                &format!("/playlists/{}/followers", crate::browser::urlencode(&id)),
                &[],
                Some(json!({"public": false})),
            )
            .map(|_| json!({"ok": true, "message": "I follow that playlist now."}))
        })(),
        "playlist_unfollow" => (|| -> Result<Value, String> {
            let id = text("playlist");
            if id.is_empty() {
                return Err("I need the playlist.".to_string());
            }
            api.send(
                reqwest::Method::DELETE,
                &token,
                &format!("/playlists/{}/followers", crate::browser::urlencode(&id)),
                &[],
                None,
            )
            .map(|_| json!({"ok": true, "message": "I stopped following that playlist."}))
        })(),
        "playlist_reorder" => (|| -> Result<Value, String> {
            let id = text("playlist");
            let from = number("from", 0.0) as usize;
            let to = number("to", 0.0) as usize;
            if id.is_empty() {
                return Err("I need the playlist.".to_string());
            }
            api.send(
                reqwest::Method::PUT,
                &token,
                &format!("/playlists/{}/tracks", crate::browser::urlencode(&id)),
                &[],
                Some(json!({
                    "range_start": from,
                    "range_length": 1,
                    "insert_before": to,
                })),
            )
            .map(|_| json!({"ok": true, "message": "I moved that song."}))
        })(),

        // ── looking things up ───────────────────────────────────────────
        "devices" => devices(&token).map(|v| {
            let names: Vec<String> = v
                .get("devices")
                .and_then(|d| d.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|d| {
                            let n = d.get("name").and_then(|x| x.as_str()).unwrap_or("");
                            let k = d.get("type").and_then(|x| x.as_str()).unwrap_or("");
                            if n.is_empty() {
                                None
                            } else {
                                Some(format!("{n} ({k})"))
                            }
                        })
                        .collect()
                })
                .unwrap_or_default();
            json!({
                "ok": true,
                "message": if names.is_empty() {
                    "I cannot see any device that can play.".to_string()
                } else {
                    format!("The devices that can play: {}.", names.join(", "))
                },
                "result": v,
            })
        }),
        "search" => {
            let kind = if text("type").is_empty() {
                "track"
            } else {
                &text("type")
            };
            search(&token, &text("query"), kind, 10).map(|v| {
                let mut lines: Vec<String> = Vec::new();
                if let Some(items) = v.get("tracks").and_then(|t| t.get("items")).and_then(|i| i.as_array()) {
                    for t in items.iter().take(8) {
                        let name = t.get("name").and_then(|n| n.as_str()).unwrap_or("");
                        let artist = artist_name(t);
                        lines.push(format!("{name} by {artist}"));
                    }
                } else if let Some(items) = v.get("artists").and_then(|t| t.get("items")).and_then(|i| i.as_array()) {
                    for a in items.iter().take(8) {
                        lines.push(a.get("name").and_then(|n| n.as_str()).unwrap_or("").to_string());
                    }
                } else if let Some(items) = v.get("albums").and_then(|t| t.get("items")).and_then(|i| i.as_array()) {
                    for a in items.iter().take(8) {
                        lines.push(a.get("name").and_then(|n| n.as_str()).unwrap_or("").to_string());
                    }
                } else if let Some(items) = v.get("playlists").and_then(|t| t.get("items")).and_then(|i| i.as_array()) {
                    for a in items.iter().take(8) {
                        lines.push(a.get("name").and_then(|n| n.as_str()).unwrap_or("").to_string());
                    }
                }
                json!({
                    "ok": true,
                    "message": if lines.is_empty() {
                        "I did not find anything for that.".to_string()
                    } else {
                        format!("I found: {}.", lines.join(", "))
                    },
                    "result": v,
                })
            })
        }

        other => Err(format!("I do not know how to {} on Spotify.", other)),
    };

    match result {
        Ok(value) => value,
        Err(e) => json!({"ok": false, "error": e}),
    }
}

/// "1:30" out of a number of milliseconds.
fn clock_text(ms: i64) -> String {
    let total = ms / 1000;
    let minutes = total / 60;
    let seconds = total % 60;
    format!("{minutes}:{:02}", seconds)
}

// ─────────────────────────────────────────────────────────────────────────
// What the user meant
// ─────────────────────────────────────────────────────────────────────────

/// The commands the model may use.
const ACTION_HELP: &str = "play(query), play_uri(uri), play_liked, play_playlist(name), play_album(name), play_artist(name), \
pause, resume, next, previous, seek(position_ms), volume(volume 0-100), shuffle(state true/false), shuffle_toggle, \
repeat(state off/track/context), repeat_toggle, queue_query(query), transfer(device), now_playing, playback_position, \
playlists, playlist_tracks(name), playlist_create(name), playlist_add_query(query, playlist), \
playlist_remove_query(query, playlist), playlist_rename(name, new_name), playlist_follow(playlist), \
playlist_unfollow(playlist), playlist_reorder(playlist, from, to), saved, save_query(query), \
remove_saved, top_tracks, recently_played, devices, search(query, type), like, unlike, add_current_to_playlist(playlist)";

/// Turn "1:30" or "90 seconds" into milliseconds.
fn parse_position(text: &str) -> Option<i64> {
    let t = text.trim().to_lowercase();
    if let Some((m, s)) = t.split_once(':') {
        let minutes: f64 = m.trim().parse().ok()?;
        let seconds: f64 = s.trim().parse().ok()?;
        return Some(((minutes * 60.0 + seconds) * 1000.0) as i64);
    }
    let mut parts = t.split_whitespace();
    let first = parts.next()?;
    let number: f64 = first.parse().ok()?;
    let unit = parts.next().unwrap_or("");
    let multiplier = match unit {
        "hour" | "hours" | "h" => 3600.0,
        "minute" | "minutes" | "min" | "m" => 60.0,
        _ => 1.0,
    };
    Some((number * multiplier * 1000.0) as i64)
}

/// The plain patterns, worked out without asking the model.
fn plain_intent(text: &str) -> Option<(String, Value)> {
    let t = text.trim().trim_end_matches(['?', '.', '!']).to_lowercase();

    // ── what is playing ───────────────────────────────────────────────
    if t.contains("what is playing")
        || t.contains("what's playing")
        || t.contains("now playing")
        || t.contains("what song is this")
    {
        return Some(("now_playing".into(), json!({})));
    }

    // ── the switches ──────────────────────────────────────────────────
    if t == "pause" || t == "pause the music" || t == "pause spotify" || t == "pause the song" {
        return Some(("pause".into(), json!({})));
    }
    if t == "resume" || t == "unpause" || t == "play" || t == "keep playing" || t == "play again" {
        return Some(("resume".into(), json!({})));
    }
    if t == "next song" || t == "next track" || t == "skip" || t == "skip this song"
        || t == "skip this track" || t == "next" {
        return Some(("next".into(), json!({})));
    }
    if t == "previous song" || t == "last song" || t == "go back a song"
        || t == "previous track" || t == "previous" {
        return Some(("previous".into(), json!({})));
    }
    if let Some(rest) = t.strip_prefix("volume ") {
        let digits: String = rest
            .trim_start_matches(|c: char| !c.is_ascii_digit())
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        if !digits.is_empty() {
            let value: i64 = digits.parse().unwrap_or(50);
            return Some(("volume".into(), json!({"volume": value.clamp(0, 100)})));
        }
    }
    if t.contains("turn the volume up")
        || t.contains("louder")
        || t.contains("volume up")
        || t.contains("raise the volume")
    {
        return Some(("volume".into(), json!({"volume": 80})));
    }
    if t.contains("turn the volume down")
        || t.contains("quieter")
        || t.contains("volume down")
        || t.contains("lower the volume")
    {
        return Some(("volume".into(), json!({"volume": 30})));
    }
    if t.contains("mute") || t.contains("silence the music") || t.contains("turn the sound off") {
        return Some(("volume".into(), json!({"volume": 0})));
    }
    if t.contains("turn on shuffle")
        || t.contains("shuffle on")
        || t.contains("shuffle the")
        || t.contains("shuffle my")
        || t.contains("shuffle it")
        || t.contains("shuffle this")
    {
        return Some(("shuffle".into(), json!({"state": "true"})));
    }
    if t.contains("turn off shuffle")
        || t.contains("shuffle off")
        || t.contains("stop shuffling")
        || t.contains("no shuffle")
    {
        return Some(("shuffle".into(), json!({"state": "false"})));
    }
    if t.contains("repeat this song")
        || t.contains("repeat the song")
        || t.contains("loop this song")
        || t.contains("repeat this track")
        || t.contains("keep repeating this")
    {
        return Some(("repeat".into(), json!({"state": "track"})));
    }
    if t.contains("repeat this playlist")
        || t.contains("repeat the playlist")
        || t.contains("loop the playlist")
        || t.contains("repeat the album")
    {
        return Some(("repeat".into(), json!({"state": "context"})));
    }
    if t.contains("stop repeating")
        || t.contains("no repeat")
        || t.contains("turn off repeat")
        || t.contains("repeat off")
    {
        return Some(("repeat".into(), json!({"state": "off"})));
    }

    // ── jumping to a place in the song ────────────────────────────────
    for prefix in ["jump to ", "skip to ", "go to ", "fast forward to "] {
        if let Some(rest) = t.strip_prefix(prefix) {
            if let Some(ms) = parse_position(rest) {
                return Some(("seek".into(), json!({"position_ms": ms})));
            }
        }
    }

    // ── the playlists ──────────────────────────────────────────────────
    if t.contains("my playlists")
        || t.contains("list my playlists")
        || t.contains("show my playlists")
        || t.contains("what playlists")
        || t == "playlists"
    {
        return Some(("playlists".into(), json!({})));
    }
    if t.contains("saved songs")
        || t.contains("liked songs")
        || t.contains("my saved songs")
        || t.contains("songs i saved")
    {
        return Some(("saved".into(), json!({})));
    }
    if t.contains("my top tracks") || t.contains("my top songs") || t.contains("favourite songs of mine") {
        return Some(("top_tracks".into(), json!({})));
    }
    if t.contains("recently played") || t.contains("what did i play") || t.contains("what i played last") {
        return Some(("recently_played".into(), json!({})));
    }
    if t.contains("disconnect spotify") || t.contains("sign out of spotify") {
        return Some(("disconnect".into(), json!({})));
    }
    if t.contains("devices") && t.contains("spotify") {
        return Some(("devices".into(), json!({})));
    }

    // ── making a playlist ─────────────────────────────────────────────
    for prefix in [
        "create a playlist called ",
        "create a playlist named ",
        "make a playlist called ",
        "make a playlist named ",
        "new playlist called ",
    ] {
        if let Some(rest) = t.strip_prefix(prefix) {
            let name = rest.trim().trim_matches('"').to_string();
            if !name.is_empty() {
                return Some(("playlist_create".into(), json!({"name": name})));
            }
        }
    }

    // ── playing a playlist by name ────────────────────────────────────
    for prefix in ["play my ", "play the ", "start my ", "start the "] {
        if let Some(rest) = t.strip_prefix(prefix) {
            let name = rest
                .trim()
                .trim_end_matches(" playlist")
                .trim()
                .trim_matches('"')
                .to_string();
            if !name.is_empty() && !name.contains("song") {
                return Some(("play_playlist".into(), json!({"name": name})));
            }
        }
    }

    // ── removing a song from a playlist ───────────────────────────────
    if let Some(at) = t.find(" remove ") {
        let rest = &t[at + 8..];
        if let Some(split) = rest.find(" from ") {
            let song = rest[..split].trim().trim_matches('"').to_string();
            let list = rest[split + 6..]
                .trim()
                .trim_end_matches(" playlist")
                .trim()
                .trim_matches('"')
                .to_string();
            if !song.is_empty() && !list.is_empty() {
                return Some((
                    "playlist_remove_query".into(),
                    json!({"query": song, "playlist": list}),
                ));
            }
        }
    }

    // ── adding a song to a playlist ───────────────────────────────────
    if let Some(at) = t.find(" add ") {
        let rest = &t[at + 5..];
        if let Some(split) = rest.find(" to ") {
            let song = rest[..split].trim().trim_matches('"').to_string();
            let list = rest[split + 4..]
                .trim()
                .trim_end_matches(" playlist")
                .trim()
                .trim_matches('"')
                .to_string();
            if !song.is_empty() && !list.is_empty() && list != "the queue" {
                return Some((
                    "playlist_add_query".into(),
                    json!({"query": song, "playlist": list}),
                ));
            }
        }
    }

    // ── renaming a playlist ───────────────────────────────────────────
    if let Some(at) = t.find("rename ") {
        let rest = &t[at + 7..];
        if let Some(split) = rest.find(" to ") {
            let name = rest[..split].trim().trim_end_matches(" playlist").trim().to_string();
            let new_name = rest[split + 4..].trim().trim_matches('"').to_string();
            if !name.is_empty() && !new_name.is_empty() {
                return Some((
                    "playlist_rename".into(),
                    json!({"name": name, "new_name": new_name}),
                ));
            }
        }
    }

    // ── saving a song ─────────────────────────────────────────────────
    if let Some(rest) = t.strip_prefix("save ") {
        let song = rest
            .trim()
            .trim_end_matches(" to my liked songs")
            .trim()
            .trim_end_matches(" to liked songs")
            .trim()
            .trim_matches('"')
            .to_string();
        if !song.is_empty() {
            return Some(("save_query".into(), json!({"query": song})));
        }
    }
    if let Some(rest) = t.strip_prefix("like ") {
        let song = rest
            .trim()
            .trim_end_matches(" to my liked songs")
            .trim()
            .trim_end_matches(" song")
            .trim()
            .trim_matches('"')
            .to_string();
        if !song.is_empty() {
            return Some(("save_query".into(), json!({"query": song})));
        }
    }

    // ── the queue ─────────────────────────────────────────────────────
    if let Some(rest) = t.strip_prefix("add ") {
        let song = rest
            .trim()
            .strip_suffix("to the queue")
            .or_else(|| rest.trim().strip_suffix("to queue"))
            .unwrap_or("")
            .trim()
            .trim_matches('"')
            .to_string();
        if !song.is_empty() {
            return Some(("queue_query".into(), json!({"query": song})));
        }
    }

    // ── playing a specific song ───────────────────────────────────────
    // Play the user's liked / saved songs.
    if t.contains("play my liked")
        || t.contains("play my saved")
        || t.contains("play liked songs")
        || t.contains("play saved songs")
    {
        return Some(("play_liked".into(), json!({})));
    }
    // Like / unlike the current song.
    if t.contains("like this song")
        || t.contains("like the song")
        || t.contains("like this track")
        || t.contains("like it")
    {
        return Some(("like".into(), json!({})));
    }
    if t.contains("unlike this song")
        || t.contains("unlike the song")
        || t.contains("unlike this track")
        || t.contains("unlike it")
    {
        return Some(("unlike".into(), json!({})));
    }
    // Toggle shuffle / repeat.
    if t.contains("toggle shuffle") || t.contains("shuffle toggle") {
        return Some(("shuffle_toggle".into(), json!({})));
    }
    if t.contains("toggle repeat") || t.contains("repeat toggle") {
        return Some(("repeat_toggle".into(), json!({})));
    }

    // ── playing a specific song ───────────────────────────────────────
    for prefix in ["play ", "put on ", "listen to ", "play me "] {
        if let Some(rest) = t.strip_prefix(prefix) {
            let song = rest
                .trim()
                .trim_end_matches(" please")
                .trim()
                .trim_matches('"')
                .to_string();
            if song.is_empty() {
                continue;
            }
            // "play the album X" and "play artist X" go their own way.
            if let Some(album) = song.strip_prefix("the album ") {
                return Some(("play_album".into(), json!({"name": album.trim().to_string()})));
            }
            if let Some(artist) = song.strip_prefix("artist ") {
                return Some(("play_artist".into(), json!({"name": artist.trim().to_string()})));
            }
            return Some(("play_query".into(), json!({"query": song})));
        }
    }

    // ── playing an album ──────────────────────────────────────────────
    for prefix in ["play the album ", "play album ", "listen to the album "] {
        if let Some(rest) = t.strip_prefix(prefix) {
            let album = rest.trim().trim_matches('"').to_string();
            if !album.is_empty() {
                return Some(("play_album".into(), json!({"name": album})));
            }
        }
    }

    // ── playing an artist ─────────────────────────────────────────────
    for prefix in ["play artist ", "play the artist ", "listen to "] {
        if let Some(rest) = t.strip_prefix(prefix) {
            let artist = rest.trim().trim_matches('"').to_string();
            if !artist.is_empty() {
                return Some(("play_artist".into(), json!({"name": artist})));
            }
        }
    }

    // ── moving the sound to another device ────────────────────────────
    for prefix in ["play on my ", "play on ", "switch to my "] {
        if let Some(rest) = t.strip_prefix(prefix) {
            let device = rest
                .trim()
                .trim_end_matches(" device")
                .trim()
                .trim_matches('"')
                .to_string();
            if !device.is_empty() {
                return Some(("transfer".into(), json!({"device": device})));
            }
        }
    }

    // ── the songs inside a playlist ───────────────────────────────────
    for prefix in ["songs in ", "songs from ", "what is in ", "what's in ", "list the songs in "] {
        if let Some(rest) = t.strip_prefix(prefix) {
            let name = rest
                .trim()
                .trim_end_matches(" playlist")
                .trim()
                .trim_matches('"')
                .to_string();
            if !name.is_empty() {
                return Some(("playlist_tracks".into(), json!({"name": name})));
            }
        }
    }

    None
}

/// Work out what the user wants on Spotify.
pub fn intent(text: &str) -> Option<(String, Value)> {
    if let Some(hit) = plain_intent(text) {
        return Some(hit);
    }
    let low = text.to_lowercase();
    let about_music = low.contains("spotify")
        || low.contains("playlist")
        || low.contains("song")
        || low.contains("track")
        || low.contains("music")
        || low.contains("album")
        || low.contains("shuffle")
        || low.contains("repeat")
        || low.contains("volume");
    if !about_music {
        return None;
    }
    let prompt = format!(
        "The user is talking to the music app. Work out which action to take and answer with only JSON.\n\
         The user said: {}\n\
         The actions are: {}.\n\
         Answer with {{\"action\": \"...\", \"params\": {{...}}}} and nothing else.",
        text.trim(),
        ACTION_HELP
    );
    let (answer, _brain) = crate::llm_json_strict(&prompt, 400)?;
    let value = crate::optimize::extract_json(&answer)?;
    let action = value.get("action").and_then(|v| v.as_str())?.trim().to_lowercase();
    if action.is_empty() {
        return None;
    }
    let params = value.get("params").cloned().unwrap_or(json!({}));
    Some((action, params))
}

/// The sentence the user hears.
pub fn answer(action: &str, result: &Value) -> String {
    if result.get("ok").and_then(|v| v.as_bool()) != Some(true) {
        return result
            .get("error")
            .and_then(|v| v.as_str())
            .or_else(|| result.get("message").and_then(|v| v.as_str()))
            .unwrap_or("Spotify did not take that.")
            .to_string();
    }
    // Every action brings its own sentence, so nothing has to be guessed here.
    if let Some(message) = result.get("message").and_then(|v| v.as_str()) {
        if !message.is_empty() {
            return message.to_string();
        }
    }
    match action {
        "now_playing" => "Nothing is playing.".to_string(),
        _ => "Done on Spotify.".to_string(),
    }
}
