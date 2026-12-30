//! The network layer of the engine.
//!
//! Two things live here:
//!
//!   * one HTTP client that every outbound call shares, so the TLS session
//!     and the connection pool are reused instead of being built again for
//!     every message,
//!   * the online access credential, read straight from a DPAPI-protected file
//!     so a chat turn does not have to start a program to get the key.
//!
//! Both matter for the speed of the online brain: a fresh TLS handshake per
//! message costs a few hundred milliseconds, and starting a process per
//! message costs more than that.
//!
//! Security:
//!   * The online gateway API key is never stored in plaintext on disk. It
//!     lives in a DPAPI-sealed blob under %LOCALAPPDATA%\Nue App\secure\.
//!   * Online AI requests are rate limited to API_DAILY_LIMIT per calendar day
//!     per machine so one user (or a compromised instance) cannot burn the
//!     shared gateway quota.
//!   * The TLS client verifies the server certificate (default reqwest
//!     behaviour). The gateway hostname is hardcoded - no user input reaches
//!     the connect target.

use serde_json::json;
use std::ffi::c_void;
use std::fmt;
use std::fs;
use std::path::PathBuf;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use chrono;

/// Global config-driven offline-only flag (synced from Config.json or UI toggle).
static CONFIG_OFFLINE_ONLY: AtomicBool = AtomicBool::new(false);

/// Typed error returned when the central Offline Zero-Egress Gate blocks an
/// outbound network call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EgressError {
    pub target: String,
    pub reason: &'static str,
}

impl fmt::Display for EgressError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Offline mode active (zero-egress gate): blocked outbound request to '{}' ({}).",
            self.target, self.reason
        )
    }
}

impl std::error::Error for EgressError {}

/// Return true when `NEXUS_FORCE_OFFLINE` is set to a truthy value.
pub fn is_force_offline_env() -> bool {
    std::env::var("NEXUS_FORCE_OFFLINE")
        .map(|v| {
            let t = v.trim();
            t == "1" || t.eq_ignore_ascii_case("true") || t.eq_ignore_ascii_case("on")
        })
        .unwrap_or(false)
}

/// Update the process-wide config `offline_only` flag.
pub fn set_config_offline_only(enabled: bool) {
    CONFIG_OFFLINE_ONLY.store(enabled, Ordering::SeqCst);
}

/// Read the process-wide config `offline_only` flag.
pub fn is_config_offline_only() -> bool {
    CONFIG_OFFLINE_ONLY.load(Ordering::SeqCst)
}

/// Return true if any offline-only gate (env var, config, or per-request flag) is active.
pub fn is_offline_only(request_offline_only: bool) -> bool {
    request_offline_only || is_force_offline_env() || is_config_offline_only()
}

/// Return true if `url_or_host` targets a local loopback address (allowed in offline mode).
pub fn is_loopback_target(url_or_host: &str) -> bool {
    let trimmed = url_or_host.trim().to_ascii_lowercase();
    let without_scheme = trimmed
        .strip_prefix("http://")
        .or_else(|| trimmed.strip_prefix("https://"))
        .unwrap_or(&trimmed);
    let authority = without_scheme.split('/').next().unwrap_or("");
    let host = if authority.starts_with('[') {
        authority
            .split(']')
            .next()
            .unwrap_or("")
            .trim_start_matches('[')
    } else {
        authority.split(':').next().unwrap_or("")
    };
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

/// Central Offline Zero-Egress Gate.
///
/// Every outbound HTTP call (online LLM, web search, live news/DDG, gateway probes)
/// must pass through this check. Loopback targets (`127.0.0.1`, `localhost`, `::1`)
/// are always permitted so local Ollama / sidecar / TTS runtimes continue to work.
pub fn check_egress(target: &str, request_offline_only: bool) -> Result<(), EgressError> {
    if is_loopback_target(target) {
        return Ok(());
    }
    if is_force_offline_env() {
        return Err(EgressError {
            target: target.to_string(),
            reason: "NEXUS_FORCE_OFFLINE=1",
        });
    }
    if is_config_offline_only() {
        return Err(EgressError {
            target: target.to_string(),
            reason: "config offline_only=true",
        });
    }
    if request_offline_only {
        return Err(EgressError {
            target: target.to_string(),
            reason: "request offline_only=true",
        });
    }
    Ok(())
}

type BOOL = i32;
type DWORD = u32;
type HLOCAL = *mut c_void;

#[link(name = "crypt32")]
unsafe extern "system" {
    fn CryptProtectData(
        pDataIn: *const CRYPT_INTEGER_BLOB,
        pszDataDescr: *const u16,
        pEntropy: *const CRYPT_INTEGER_BLOB,
        pvReserved: *mut c_void,
        pPromptStruct: *mut c_void,
        dwFlags: DWORD,
        pDataOut: *mut CRYPT_INTEGER_BLOB,
    ) -> BOOL;
    fn CryptUnprotectData(
        pDataIn: *const CRYPT_INTEGER_BLOB,
        ppszDataDescr: *mut *mut u16,
        pEntropy: *const CRYPT_INTEGER_BLOB,
        pvReserved: *mut c_void,
        pPromptStruct: *mut c_void,
        dwFlags: DWORD,
        pDataOut: *mut CRYPT_INTEGER_BLOB,
    ) -> BOOL;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn LocalFree(hMem: HLOCAL) -> HLOCAL;
}

#[link(name = "bcrypt")]
unsafe extern "system" {
    fn BCryptGenRandom(
        hAlgorithm: *mut c_void,
        pbBuffer: *mut u8,
        cbBuffer: DWORD,
        dwFlags: DWORD,
    ) -> i32;
}

/// Generate a cryptographically random 32-byte (64 hex char) session token using
/// Windows CSPRNG (`BCryptGenRandom` / `getrandom`), never falling back to a weak PRNG
/// unless both OS CSPRNG paths fail.
pub fn generate_random_token_hex() -> String {
    let mut bytes = [0u8; 32];
    const BCRYPT_USE_SYSTEM_PREFERRED_RNG: DWORD = 0x0000_0002;
    let status = unsafe {
        BCryptGenRandom(
            ptr::null_mut(),
            bytes.as_mut_ptr(),
            bytes.len() as DWORD,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    if status != 0 && getrandom::getrandom(&mut bytes).is_err() {
        let mut seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9E37_79B9_7F4A_7C15)
            ^ ((std::process::id() as u64) << 32);
        for b in &mut bytes {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            *b = (seed & 0xFF) as u8;
        }
    }
    let mut hex = String::with_capacity(64);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{:02x}", b);
    }
    volatile_zero(&mut bytes);
    hex
}

#[repr(C)]
#[allow(non_snake_case)]
struct CRYPT_INTEGER_BLOB {
    cbData: DWORD,
    pbData: *mut u8,
}

fn volatile_zero(buf: &mut [u8]) {
    for b in buf.iter_mut() {
        unsafe { ptr::write_volatile(b, 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

fn dpapi_protect(plaintext: &[u8]) -> Vec<u8> {
    unsafe {
        let in_blob = CRYPT_INTEGER_BLOB {
            cbData: plaintext.len() as DWORD,
            pbData: plaintext.as_ptr() as *mut u8,
        };
        let mut out_blob = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: ptr::null_mut(),
        };
        let ok = CryptProtectData(
            &in_blob,
            ptr::null(),
            ptr::null(),
            ptr::null_mut(),
            ptr::null_mut(),
            0x1, // CRYPTPROTECT_UI_FORBIDDEN
            &mut out_blob,
        );
        if ok == 0 {
            return Vec::new();
        }
        let cipher =
            std::slice::from_raw_parts(out_blob.pbData as *const u8, out_blob.cbData as usize)
                .to_vec();
        LocalFree(out_blob.pbData as HLOCAL);
        cipher
    }
}

/// Unwrap a blob that the Windows data protection API has sealed.
fn dpapi_unprotect(ciphertext: &[u8]) -> Vec<u8> {
    unsafe {
        let in_blob = CRYPT_INTEGER_BLOB {
            cbData: ciphertext.len() as DWORD,
            pbData: ciphertext.as_ptr() as *mut u8,
        };
        let mut out_blob = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: ptr::null_mut(),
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
        let out_slice =
            std::slice::from_raw_parts_mut(out_blob.pbData, out_blob.cbData as usize);
        let plain = out_slice.to_vec();
        volatile_zero(out_slice);
        LocalFree(out_blob.pbData as HLOCAL);
        LocalFree(desc as HLOCAL);
        plain
    }
}

fn session_token_path() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA")
        .unwrap_or_else(|_| std::env::var("USERPROFILE").unwrap_or_default());
    PathBuf::from(base)
        .join("Nue App")
        .join("secure")
        .join("engine_session.bin")
}

/// Seal the current engine session token with Windows DPAPI so companion
/// services running under the same Windows user (e.g. nue_brain) can authenticate.
pub fn save_session_token(token: &str) {
    let path = session_token_path();
    if token.trim().is_empty() {
        let _ = fs::remove_file(&path);
        return;
    }
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let cipher = dpapi_protect(token.trim().as_bytes());
    if !cipher.is_empty() {
        let _ = fs::write(&path, &cipher);
    }
}

/// Remove the sealed session token file when shutting down or running standalone.
pub fn clear_session_token() {
    let _ = fs::remove_file(session_token_path());
}

/// Decode an XOR-masked UTF-8 constant at runtime so internal endpoints do not
/// appear verbatim in casual binary string dumps.
pub fn unmask(mask: u8, bytes: &[u8]) -> String {
    let m = std::hint::black_box(mask);
    let decoded: Vec<u8> = bytes
        .iter()
        .enumerate()
        .map(|(i, &b)| std::hint::black_box(b) ^ m.wrapping_add((i as u8).wrapping_mul(7)))
        .collect();
    String::from_utf8(decoded).unwrap_or_default()
}

/// Where the protected files may live.
///
/// The bar writes "online.bin" and the older helper wrote "the online
/// provider.bin". Both are looked at, so the key is found whichever one is
/// there.
fn online_blob_paths() -> Vec<PathBuf> {
    let base = std::env::var("LOCALAPPDATA")
        .unwrap_or_else(|_| std::env::var("USERPROFILE").unwrap_or_default());
    let dir = PathBuf::from(base).join("Nue App").join("secure");
    vec![dir.join("online.bin"), dir.join("the online provider.bin")]
}

/// Where the per-day API usage counter lives.
///
/// Kept in `Nue App\secure\api_usage.json`. One counter per calendar day so
/// the daily limit resets automatically at midnight local time.
fn usage_path() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA")
        .unwrap_or_else(|_| std::env::var("USERPROFILE").unwrap_or_default());
    PathBuf::from(base).join("Nue App").join("secure").join("api_usage.json")
}

/// Maximum online-AI requests per calendar day per machine.
///
/// A fair cap so a single user (or a compromised instance) cannot burn the
/// shared gateway quota.
const API_DAILY_LIMIT: u64 = 1000;

/// The online access credential, kept in memory for a while.
///
/// The key only changes when the user sets a new one, so it is read once and
/// then reused. The file is checked again every few minutes, so a key that
/// is replaced is picked up without a restart.
static ONLINE_KEY: OnceLock<Mutex<(Option<String>, u64)>> = OnceLock::new();

/// How long a cached key is trusted, in seconds.
const KEY_TTL: u64 = 300;

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Read a Generic Credential secret from Windows Credential Manager (`advapi32.dll`).
#[cfg(windows)]
fn read_windows_credential(target: &str) -> Option<String> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    #[repr(C)]
    struct CredentialW {
        flags: u32,
        cred_type: u32,
        target_name: *mut u16,
        comment: *mut u16,
        last_written: u64,
        credential_blob_size: u32,
        credential_blob: *mut u8,
        persist: u32,
        attribute_count: u32,
        attributes: *mut std::ffi::c_void,
        target_alias: *mut u16,
        user_name: *mut u16,
    }
    #[link(name = "advapi32")]
    extern "system" {
        fn CredReadW(target_name: *const u16, cred_type: u32, flags: u32, cred: *mut *mut CredentialW) -> i32;
        fn CredFree(buffer: *mut std::ffi::c_void);
    }
    const CRED_TYPE_GENERIC: u32 = 1;
    let wide: Vec<u16> = OsStr::new(target).encode_wide().chain(Some(0)).collect();
    let mut ptr: *mut CredentialW = std::ptr::null_mut();
    unsafe {
        if CredReadW(wide.as_ptr(), CRED_TYPE_GENERIC, 0, &mut ptr) == 0 || ptr.is_null() {
            return None;
        }
        let cred = &*ptr;
        let out = if !cred.credential_blob.is_null() && cred.credential_blob_size > 0 {
            let bytes = std::slice::from_raw_parts(cred.credential_blob, cred.credential_blob_size as usize);
            // Windows Credential Manager stores either UTF-16LE (from win32cred/cmdkey) or UTF-8 bytes.
            let mut decoded = if bytes.len() % 2 == 0 && bytes.len() >= 2 && bytes[1] == 0 {
                let mut u16s: Vec<u16> = bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
                let s = String::from_utf16_lossy(&u16s);
                for w in u16s.iter_mut() {
                    ptr::write_volatile(w, 0);
                }
                std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
                s
            } else {
                String::from_utf8_lossy(bytes).into_owned()
            };
            let trimmed = decoded.trim().trim_end_matches('\0').to_string();
            volatile_zero(decoded.as_bytes_mut());
            if trimmed.is_empty() { None } else { Some(trimmed) }
        } else {
            None
        };
        CredFree(ptr as *mut std::ffi::c_void);
        out
    }
}

#[cfg(not(windows))]
fn read_windows_credential(_target: &str) -> Option<String> {
    None
}

/// The online access credential, or an empty string when there is none.
/// Checks Windows Credential Manager first (`ArchNue:KiloCodeApiKey`), then
/// falls back to the legacy DPAPI-protected vault files.
pub fn online_key() -> String {
    let cell = ONLINE_KEY.get_or_init(|| Mutex::new((None, 0)));
    let mut guard = match cell.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    let (cached, checked) = guard.clone();
    let now = now_secs();
    if now.saturating_sub(checked) < KEY_TTL {
        if let Some(key) = cached {
            return key;
        }
    }
    let mut found = None;
    for target in ["ArchNue:KiloCodeApiKey", "NueApp:KiloCodeApiKey", "KiloCodeApiKey"] {
        if let Some(k) = read_windows_credential(target) {
            found = Some(k);
            break;
        }
    }
    if found.is_none() {
        for path in online_blob_paths() {
            let Ok(blob) = fs::read(&path) else { continue };
            let mut plain = dpapi_unprotect(&blob);
            let key = String::from_utf8_lossy(&plain).trim().to_string();
            volatile_zero(&mut plain);
            if !key.is_empty() {
                found = Some(key);
                break;
            }
        }
    }
    *guard = (found.clone(), now);
    found.unwrap_or_default()
}

/// Attach `Authorization: Bearer <KiloCodeApiKey>` when a key is configured
/// (unless the caller explicitly requests anonymous free-tier fallback).
pub fn apply_kilo_auth(
    req: reqwest::blocking::RequestBuilder,
    use_auth: bool,
) -> reqwest::blocking::RequestBuilder {
    if !use_auth {
        return req;
    }
    let key = online_key();
    if key.is_empty() {
        req
    } else {
        req.header("Authorization", format!("Bearer {key}"))
    }
}

static USAGE_LOCK: Mutex<()> = Mutex::new(());

/// Read today's remaining request budget from the usage file.
fn remaining_api_budget() -> u64 {
    let _lock = match USAGE_LOCK.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    let Ok(text) = fs::read_to_string(&usage_path()) else { return API_DAILY_LIMIT };
    let data: serde_json::Value = match serde_json::from_str(&text) {
        Ok(d) => d,
        Err(_) => return API_DAILY_LIMIT,
    };
    let today = chrono::Local::now().date_naive().to_string();
    let entry = data.get("days").and_then(|d| d.get(&today));
    let used = entry.and_then(|e| e.as_u64()).unwrap_or(0);
    API_DAILY_LIMIT.saturating_sub(used)
}

/// Record one API request against today's budget.
fn record_api_request() {
    let _lock = match USAGE_LOCK.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    let path = usage_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let today = chrono::Local::now().date_naive().to_string();
    let mut data: serde_json::Value = match fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text).unwrap_or_else(|_| json!({})),
        Err(_) => json!({}),
    };
    if !data.is_object() {
        data = json!({});
    }
    let today_used = data
        .get("days")
        .and_then(|d| d.get(&today))
        .and_then(|e| e.as_u64())
        .unwrap_or(0);
    // Keep only recent days (max 30 entries) so the file stays small.
    let mut days_map = data
        .get("days")
        .and_then(|d| d.as_object())
        .cloned()
        .unwrap_or_default();
    days_map.insert(today, json!(today_used + 1));
    if days_map.len() > 30 {
        let mut keys: Vec<String> = days_map.keys().cloned().collect();
        keys.sort();
        for old_k in keys.into_iter().take(days_map.len() - 30) {
            days_map.remove(&old_k);
        }
    }
    if let Some(obj) = data.as_object_mut() {
        obj.insert("days".to_string(), serde_json::Value::Object(days_map));
    }
    if let Ok(pretty) = serde_json::to_string_pretty(&data) {
        let tmp = path.with_file_name(format!(".usage.json.tmp.{}", std::process::id()));
        if fs::write(&tmp, &pretty).is_ok() {
            if fs::rename(&tmp, &path).is_err() {
                let _ = fs::remove_file(&tmp);
                let _ = fs::write(&path, &pretty);
            }
        }
    }
}

/// Deny an outbound online-AI request when the daily budget is exhausted.
pub fn enforce_api_budget() -> Result<(), String> {
    if remaining_api_budget() == 0 {
        return Err(format!(
            "Online AI daily limit reached ({API_DAILY_LIMIT} requests per day). \
             Try again tomorrow or use the offline model."
        ));
    }
    Ok(())
}

/// Increment the usage counter for a completed online-AI request.
pub fn charge_api_request() {
    record_api_request();
}

/// The HTTP client every outbound call shares.
///
/// One client means one connection pool and one TLS session, so the second
/// message to the online gateway does not pay for a handshake again.
pub fn client() -> &'static reqwest::blocking::Client {
    static CLIENT: OnceLock<reqwest::blocking::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(120))
            .connect_timeout(Duration::from_secs(4))
            .pool_max_idle_per_host(6)
            .pool_idle_timeout(Duration::from_secs(90))
            .tcp_keepalive(Duration::from_secs(30))
            .tcp_nodelay(true)
            .build()
            .unwrap_or_else(|_| {
                reqwest::blocking::Client::builder()
                    .build()
                    .expect("the http client could not be built")
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    // The usage file lives under LOCALAPPDATA (a process-wide env var), so
    // serialise tests that change it.
    static ENV_LOCK: Mutex<()> = Mutex::new(());

    /// Run a test with an isolated LOCALAPPDATA containing (or not) an
    /// api_usage.json document. Restores the environment on drop.
    fn with_usage_file<F: FnOnce()>(json_text: Option<String>, f: F) {
        let _guard = match ENV_LOCK.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        let dir = std::env::temp_dir().join(format!("nue_budget_test_{}", std::process::id()));
        let secure = dir.join("Nue App").join("secure");
        fs::create_dir_all(&secure).unwrap();
        let usage = secure.join("api_usage.json");
        match json_text {
            Some(text) => fs::write(&usage, text).unwrap(),
            None => { let _ = fs::remove_file(&usage); }
        }
        let previous = std::env::var("LOCALAPPDATA").ok();
        std::env::set_var("LOCALAPPDATA", &dir);

        struct Restore(Option<String>, std::path::PathBuf);
        impl Drop for Restore {
            fn drop(&mut self) {
                match &self.0 {
                    Some(v) => std::env::set_var("LOCALAPPDATA", v),
                    None => std::env::remove_var("LOCALAPPDATA"),
                }
                let _ = fs::remove_dir_all(&self.1);
            }
        }
        let _restore = Restore(previous, dir.clone());

        f();
    }

    fn today_key() -> String {
        chrono::Local::now().date_naive().to_string()
    }

    #[test]
    fn fresh_install_has_full_daily_budget() {
        with_usage_file(None, || {
            assert_eq!(remaining_api_budget(), API_DAILY_LIMIT);
            assert!(enforce_api_budget().is_ok());
        });
    }

    #[test]
    fn one_used_request_still_allows_another() {
        let doc = format!(r#"{{"days":{{"{}":1}}}}"#, today_key());
        with_usage_file(Some(doc), || {
            assert!(enforce_api_budget().is_ok());
        });
    }

    #[test]
    fn budget_is_exhausted_at_the_daily_limit() {
        let doc = format!(r#"{{"days":{{"{}":{}}}}}"#, today_key(), API_DAILY_LIMIT);
        with_usage_file(Some(doc), || {
            assert!(enforce_api_budget().is_err());
        });
    }

    #[test]
    fn previous_days_do_not_consume_the_budget() {
        let yesterday = (chrono::Local::now().date_naive() - chrono::Duration::days(1)).to_string();
        let doc = format!(r#"{{"days":{{"{}":100}}}}"#, yesterday);
        with_usage_file(Some(doc), || {
            assert!(enforce_api_budget().is_ok());
        });
    }

    #[test]
    fn charge_records_against_todays_local_key() {
        with_usage_file(None, || {
            charge_api_request();
            let text = fs::read_to_string(usage_path()).unwrap();
            let data: serde_json::Value = serde_json::from_str(&text).unwrap();
            assert_eq!(data["days"][today_key()].as_u64(), Some(1));
        });
    }

    #[test]
    fn session_token_dpapi_roundtrip_and_unmask() {
        with_usage_file(None, || {
            save_session_token("abc123sessiontoken");
            let blob = fs::read(session_token_path()).unwrap();
            assert!(!blob.is_empty());
            assert_ne!(blob, b"abc123sessiontoken");
            let plain = dpapi_unprotect(&blob);
            assert_eq!(plain, b"abc123sessiontoken");
            clear_session_token();
            assert!(!session_token_path().exists());
        });
        let raw = b"https://example.test/v1";
        let mask = 0x5Au8;
        let enc: Vec<u8> = raw
            .iter()
            .enumerate()
            .map(|(i, &b)| b ^ mask.wrapping_add((i as u8).wrapping_mul(7)))
            .collect();
        assert_eq!(unmask(mask, &enc), "https://example.test/v1");

        let t1 = generate_random_token_hex();
        let t2 = generate_random_token_hex();
        assert_eq!(t1.len(), 64);
        assert!(t1.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(t1, t2);
    }

    #[test]
    fn egress_gate_blocks_external_and_allows_loopback() {
        let _guard = match ENV_LOCK.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        let prev_env = std::env::var("NEXUS_FORCE_OFFLINE").ok();
        let prev_cfg = is_config_offline_only();

        struct RestoreEgress(Option<String>, bool);
        impl Drop for RestoreEgress {
            fn drop(&mut self) {
                match &self.0 {
                    Some(v) => std::env::set_var("NEXUS_FORCE_OFFLINE", v),
                    None => std::env::remove_var("NEXUS_FORCE_OFFLINE"),
                }
                set_config_offline_only(self.1);
            }
        }
        let _restore = RestoreEgress(prev_env, prev_cfg);

        std::env::remove_var("NEXUS_FORCE_OFFLINE");
        set_config_offline_only(false);

        // Allowed when online
        assert!(check_egress("https://ai-gateway.kilo.ai/v1/chat/completions", false).is_ok());
        assert!(check_egress("https://news.google.com/rss/search?q=test", false).is_ok());

        // Request-level offline_only blocks external hosts, allows loopback
        let err = check_egress("https://ai-gateway.kilo.ai/v1/chat/completions", true).unwrap_err();
        assert_eq!(err.reason, "request offline_only=true");
        assert!(err.to_string().contains("zero-egress gate"));
        assert!(check_egress("http://127.0.0.1:53773/api/chat", true).is_ok());
        assert!(check_egress("http://localhost:11435/v1/chat/completions", true).is_ok());
        assert!(check_egress("http://[::1]:9332/api/health", true).is_ok());

        // Config-level offline_only blocks external hosts
        set_config_offline_only(true);
        let err_cfg = check_egress("https://api.duckduckgo.com/?q=test", false).unwrap_err();
        assert_eq!(err_cfg.reason, "config offline_only=true");
        assert!(check_egress("http://127.0.0.1:53773/api/chat", false).is_ok());
        set_config_offline_only(false);

        // Env-level NEXUS_FORCE_OFFLINE=1 blocks external hosts
        std::env::set_var("NEXUS_FORCE_OFFLINE", "1");
        let err_env = check_egress("https://ai-gateway.kilo.ai/v1/chat/completions", false).unwrap_err();
        assert_eq!(err_env.reason, "NEXUS_FORCE_OFFLINE=1");
        assert!(check_egress("http://127.0.0.1:53773/api/chat", false).is_ok());
    }
}
