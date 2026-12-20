//! Opening, focusing, minimizing, maximizing, and closing programs on the PC.
//!
//! An installed program always wins over the web page of the same name, so
//! "open spotify" starts the real Spotify instead of the browser. Programs are
//! indexed from Start Menu shortcuts, Desktop, Program Files / LocalAppData
//! (depth <= 2), Windows Registry App Paths (HKLM & HKCU), and
//! `%LOCALAPPDATA%\Nue App\config\app_aliases.json`, cached in memory and on disk.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::env;
use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

// ── Win32 Registry FFI for App Paths (zero subprocesses) ───────────────────

type HKEY = *mut c_void;
const HKEY_CURRENT_USER: HKEY = 0x8000_0001usize as HKEY;
const HKEY_LOCAL_MACHINE: HKEY = 0x8000_0002usize as HKEY;
const KEY_READ: u32 = 0x20019;
const ERROR_SUCCESS: i32 = 0;
const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;

#[link(name = "advapi32")]
extern "system" {
    fn RegOpenKeyExW(
        hKey: HKEY,
        lpSubKey: *const u16,
        ulOptions: u32,
        samDesired: u32,
        phkResult: *mut HKEY,
    ) -> i32;
    fn RegEnumKeyExW(
        hKey: HKEY,
        dwIndex: u32,
        lpName: *mut u16,
        lpcchName: *mut u32,
        lpReserved: *mut u32,
        lpClass: *mut u16,
        lpcchClass: *mut u32,
        lpftLastWriteTime: *mut c_void,
    ) -> i32;
    fn RegQueryValueExW(
        hKey: HKEY,
        lpValueName: *const u16,
        lpReserved: *mut u32,
        lpType: *mut u32,
        lpData: *mut u8,
        lpcbData: *mut u32,
    ) -> i32;
    fn RegCloseKey(hKey: HKEY) -> i32;
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn local_nue_app_dir() -> PathBuf {
    let base = env::var("LOCALAPPDATA")
        .unwrap_or_else(|_| env::var("USERPROFILE").unwrap_or_else(|_| ".".into()));
    PathBuf::from(base).join("Nue App")
}

/// Normalize any hardcoded `C:\Users\<whoever>\...` path to the active `%USERPROFILE%\...`
/// so shared `app_aliases.json` entries stay portable across Windows accounts.
pub fn normalize_user_profile_path_with(raw: &str, current_profile: &str) -> String {
    let trimmed = raw.trim().trim_matches('"');
    if trimmed.is_empty() || current_profile.trim().is_empty() {
        return trimmed.to_string();
    }
    let normalized = trimmed.replace('/', "\\");
    let lower = normalized.to_ascii_lowercase();
    // Match `<drive>:\users\<name>\...` or `<drive>:\users\<name>`
    let bytes = lower.as_bytes();
    if bytes.len() >= 10
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && &lower[2..9] == "\\users\\"
    {
        let after_users = &normalized[9..];
        let mut parts = after_users.splitn(2, '\\');
        let user_seg = parts.next().unwrap_or("");
        let skip = matches!(
            user_seg.to_ascii_lowercase().as_str(),
            "" | "public" | "default" | "default user" | "all users"
        );
        if !skip {
            let prof = current_profile.trim().trim_end_matches(['\\', '/']);
            return match parts.next() {
                Some(rest) if !rest.is_empty() => format!("{prof}\\{rest}"),
                _ => prof.to_string(),
            };
        }
    }
    trimmed.to_string()
}

/// Expand basic `%ENV%` references in registry `REG_EXPAND_SZ` values.
fn expand_env_vars(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        if let Some(end) = after.find('%') {
            let var = &after[..end];
            if !var.is_empty() {
                if let Ok(val) = env::var(var) {
                    out.push_str(&val);
                } else {
                    out.push('%');
                    out.push_str(var);
                    out.push('%');
                }
            }
            rest = &after[end + 1..];
        } else {
            out.push('%');
            rest = after;
            break;
        }
    }
    out.push_str(rest);
    out
}

/// The places a shortcut may live.
fn index_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let program_data = env::var("ProgramData").unwrap_or_else(|_| r"C:\ProgramData".into());
    let app_data = env::var("APPDATA").unwrap_or_default();
    let user = env::var("USERPROFILE").unwrap_or_else(|_| ".".into());

    for base in [
        PathBuf::from(&program_data).join("Microsoft\\Windows\\Start Menu\\Programs"),
        PathBuf::from(&app_data).join("Microsoft\\Windows\\Start Menu\\Programs"),
    ] {
        if base.is_dir() {
            dirs.push(base);
        }
    }
    for base in [
        PathBuf::from(&user).join("Desktop"),
        PathBuf::from(&program_data).join("Desktop"),
    ] {
        if base.is_dir() {
            dirs.push(base);
        }
    }
    dirs
}

/// Directories to scan up to depth 2 for installed `.exe` files without shortcuts.
fn program_exe_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for var in ["ProgramFiles", "ProgramFiles(x86)"] {
        if let Ok(v) = env::var(var) {
            let p = PathBuf::from(v);
            if p.is_dir() {
                dirs.push(p);
            }
        }
    }
    if let Ok(local) = env::var("LOCALAPPDATA") {
        let p = PathBuf::from(local).join("Programs");
        if p.is_dir() {
            dirs.push(p);
        }
    }
    dirs
}

/// Walk a folder and pick up every shortcut.
fn walk_shortcuts(dir: &Path, out: &mut Vec<(String, PathBuf)>, depth: usize) {
    if depth > 4 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk_shortcuts(&path, out, depth + 1);
            continue;
        }
        let Some(name) = path.file_stem().map(|s| s.to_string_lossy().to_string()) else {
            continue;
        };
        let lower = path.to_string_lossy().to_lowercase();
        if lower.ends_with(".lnk") || lower.ends_with(".url") {
            out.push((name.trim().to_string(), path));
        }
    }
}

fn should_skip_exe_stem(stem_low: &str) -> bool {
    if stem_low.is_empty() || stem_low.len() < 2 {
        return true;
    }
    let bad_prefixes = [
        "unins", "uninstall", "setup", "update", "updater", "crash", "vcredist", "redist",
        "elevate", "squirrel", "createdump", "notification_helper", "chcp", "install",
    ];
    let bad_contains = [
        "uninstall", "crashpad", "crashreport", "reporter", "helper", "service", "daemon",
        "broker", "webview", "cleanup",
    ];
    bad_prefixes.iter().any(|p| stem_low.starts_with(p))
        || bad_contains.iter().any(|c| stem_low.contains(c))
}

/// Walk Program Files / LocalAppData\Programs up to depth <= 2 for `.exe` files.
fn walk_exes(dir: &Path, out: &mut Vec<(String, PathBuf)>, depth: usize) {
    if depth > 2 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            let dname = path
                .file_name()
                .map(|s| s.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            if matches!(
                dname.as_str(),
                "windowsapps" | "common files" | "reference assemblies" | "windows defender"
                    | "windows nt" | "internet explorer" | "windows mail" | "windows media player"
            ) {
                continue;
            }
            if depth < 2 {
                walk_exes(&path, out, depth + 1);
            }
            continue;
        }
        let ext_is_exe = path
            .extension()
            .map(|e| e.to_string_lossy().eq_ignore_ascii_case("exe"))
            .unwrap_or(false);
        if !ext_is_exe {
            continue;
        }
        let Some(stem) = path.file_stem().map(|s| s.to_string_lossy().trim().to_string()) else {
            continue;
        };
        let stem_low = stem.to_lowercase();
        if should_skip_exe_stem(&stem_low) {
            continue;
        }
        out.push((stem, path));
    }
}

/// Read Windows `App Paths` registry keys from HKLM and HKCU.
fn scan_registry_app_paths(out: &mut Vec<(String, PathBuf)>) {
    let subkey = to_wide(r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths");
    for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        let mut hroot: HKEY = std::ptr::null_mut();
        let rc = unsafe { RegOpenKeyExW(root, subkey.as_ptr(), 0, KEY_READ, &mut hroot) };
        if rc != ERROR_SUCCESS || hroot.is_null() {
            continue;
        }
        let mut idx: u32 = 0;
        loop {
            let mut name_buf = [0u16; 260];
            let mut name_len = name_buf.len() as u32;
            let erc = unsafe {
                RegEnumKeyExW(
                    hroot,
                    idx,
                    name_buf.as_mut_ptr(),
                    &mut name_len,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            };
            if erc != ERROR_SUCCESS {
                break;
            }
            idx += 1;
            let sub_name = String::from_utf16_lossy(&name_buf[..name_len as usize]);
            let sub_w = to_wide(&sub_name);
            let mut happ: HKEY = std::ptr::null_mut();
            if unsafe { RegOpenKeyExW(hroot, sub_w.as_ptr(), 0, KEY_READ, &mut happ) }
                != ERROR_SUCCESS
                || happ.is_null()
            {
                continue;
            }
            let mut val_type: u32 = 0;
            let mut data_buf = [0u8; 2048];
            let mut data_len = data_buf.len() as u32;
            let qrc = unsafe {
                RegQueryValueExW(
                    happ,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    &mut val_type,
                    data_buf.as_mut_ptr(),
                    &mut data_len,
                )
            };
            unsafe {
                RegCloseKey(happ);
            }
            if qrc != ERROR_SUCCESS || (val_type != REG_SZ && val_type != REG_EXPAND_SZ) {
                continue;
            }
            let u16_len = (data_len as usize) / 2;
            let words: Vec<u16> = data_buf[..u16_len * 2]
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .take_while(|&w| w != 0)
                .collect();
            let raw = String::from_utf16_lossy(&words);
            let expanded = expand_env_vars(raw.trim().trim_matches('"'));
            let p = PathBuf::from(&expanded);
            if p.is_file() {
                let key = sub_name
                    .trim()
                    .trim_end_matches(".exe")
                    .trim_end_matches(".EXE")
                    .to_string();
                if !key.is_empty() && !should_skip_exe_stem(&key.to_lowercase()) {
                    out.push((key, p));
                }
            }
        }
        unsafe {
            RegCloseKey(hroot);
        }
    }
}

/// Every shortcut / installed executable on the PC, by lowercase name.
fn build_index() -> HashMap<String, PathBuf> {
    let mut index: HashMap<String, PathBuf> = HashMap::new();
    // 1. Start Menu & Desktop shortcuts take highest priority (clean display names).
    let mut shortcuts: Vec<(String, PathBuf)> = Vec::new();
    for dir in index_dirs() {
        walk_shortcuts(&dir, &mut shortcuts, 0);
    }
    for (name, path) in shortcuts {
        let key = name.to_lowercase();
        if !key.is_empty() {
            index.entry(key).or_insert(path);
        }
    }
    // 2. Registry App Paths (fast, exact installed executables).
    let mut reg_apps: Vec<(String, PathBuf)> = Vec::new();
    scan_registry_app_paths(&mut reg_apps);
    for (name, path) in reg_apps {
        let key = name.to_lowercase();
        if !key.is_empty() {
            index.entry(key).or_insert(path);
        }
    }
    // 3. Program Files / Program Files (x86) / LocalAppData\Programs (depth <= 2).
    let mut exes: Vec<(String, PathBuf)> = Vec::new();
    for dir in program_exe_dirs() {
        walk_exes(&dir, &mut exes, 0);
    }
    for (name, path) in exes {
        let key = name.to_lowercase();
        if !key.is_empty() {
            index.entry(key).or_insert(path);
        }
    }
    index
}

/// Where the index is kept between runs.
fn cache_path() -> PathBuf {
    local_nue_app_dir().join("cache").join("apps_index.json")
}

/// How long the cached index is used.
const CACHE_MAX_AGE: u64 = 7 * 24 * 3600;

static INDEX_CACHE: OnceLock<Mutex<Option<(u64, HashMap<String, PathBuf>)>>> = OnceLock::new();

fn save_index_cache(index: &HashMap<String, PathBuf>, saved_at: u64) {
    let path = cache_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let mut plain: Vec<Value> = Vec::with_capacity(index.len());
    for (name, file) in index {
        plain.push(json!({"name": name, "path": file.to_string_lossy()}));
    }
    let payload = json!({"t": saved_at, "v": 2, "apps": plain});
    if let Ok(text) = serde_json::to_string(&payload) {
        let _ = fs::write(&path, text);
    }
}

/// Rebuild the installed apps index immediately (Start Menu, Registry, Program Files)
/// and refresh alias/site caches.
pub fn refresh_index() -> HashMap<String, PathBuf> {
    let index = build_index();
    let now = now_secs();
    let cell = INDEX_CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = cell.lock() {
        *guard = Some((now, index.clone()));
    }
    save_index_cache(&index, now);
    if let Ok(mut a) = ALIAS_CACHE.get_or_init(|| Mutex::new(None)).lock() {
        *a = None;
    }
    if let Ok(mut s) = SITES_CACHE.get_or_init(|| Mutex::new(None)).lock() {
        *s = None;
    }
    index
}

/// The index, read from the cache when it is still fresh.
fn load_index() -> HashMap<String, PathBuf> {
    let cell = INDEX_CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = cell.lock() {
        if let Some((t, index)) = guard.as_ref() {
            let age = now_secs().saturating_sub(*t);
            if age < CACHE_MAX_AGE && !index.is_empty() {
                return index.clone();
            }
        }
    }
    // Check on-disk cache (v2 includes App Paths & Program Files scan).
    let path = cache_path();
    if let Ok(raw) = fs::read_to_string(&path) {
        if let Ok(v) = serde_json::from_str::<Value>(&raw) {
            let saved_at = v.get("t").and_then(|x| x.as_u64()).unwrap_or(0);
            let version = v.get("v").and_then(|x| x.as_u64()).unwrap_or(1);
            if version >= 2 && now_secs().saturating_sub(saved_at) < CACHE_MAX_AGE {
                if let Some(arr) = v.get("apps").and_then(|x| x.as_array()) {
                    let mut cached = HashMap::with_capacity(arr.len());
                    for item in arr {
                        if let (Some(n), Some(p)) = (
                            item.get("name").and_then(|x| x.as_str()),
                            item.get("path").and_then(|x| x.as_str()),
                        ) {
                            if !n.is_empty() && !p.is_empty() {
                                cached.insert(n.to_string(), PathBuf::from(p));
                            }
                        }
                    }
                    if !cached.is_empty() {
                        if let Ok(mut guard) = cell.lock() {
                            *guard = Some((saved_at, cached.clone()));
                        }
                        return cached;
                    }
                }
            }
        }
    }
    let index = build_index();
    let now = now_secs();
    if let Ok(mut guard) = cell.lock() {
        *guard = Some((now, index.clone()));
    }
    save_index_cache(&index, now);
    index
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

// ── External app_aliases.json & filtered sites.json ────────────────────────

#[derive(Clone, Debug)]
struct AliasEntry {
    app_name: String,
    launcher: String,
    args: String,
    path_fallbacks: Vec<String>,
}

static ALIAS_CACHE: OnceLock<Mutex<Option<HashMap<String, AliasEntry>>>> = OnceLock::new();
static SITES_CACHE: OnceLock<Mutex<Option<HashMap<String, String>>>> = OnceLock::new();

fn parse_app_aliases_json(raw: &str, user_profile: &str) -> HashMap<String, AliasEntry> {
    let mut out = HashMap::new();
    let Ok(val) = serde_json::from_str::<Value>(raw) else {
        return out;
    };
    let handlers = val.get("app_handlers").and_then(|v| v.as_object());
    let Some(aliases) = val.get("aliases").and_then(|v| v.as_object()) else {
        return out;
    };
    for (key, entry) in aliases {
        let k = key.trim().to_lowercase();
        if k.is_empty() {
            continue;
        }
        let launcher_raw = entry
            .get("launcher")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        if launcher_raw.is_empty() {
            continue;
        }
        let launcher = normalize_user_profile_path_with(launcher_raw, user_profile);
        let app_name = entry
            .get("app_name")
            .and_then(|v| v.as_str())
            .unwrap_or(&k)
            .trim()
            .to_string();
        let args = entry
            .get("args")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let mut path_fallbacks = Vec::new();
        if let Some(hmap) = handlers {
            let handler = hmap.get(launcher_raw).or_else(|| {
                let low = launcher_raw.to_lowercase();
                hmap.iter()
                    .find(|(hk, _)| hk.to_lowercase() == low)
                    .map(|(_, hv)| hv)
            });
            if let Some(hval) = handler {
                if let Some(arr) = hval.get("path_fallbacks").and_then(|v| v.as_array()) {
                    for p in arr {
                        if let Some(ps) = p.as_str() {
                            let norm = normalize_user_profile_path_with(ps, user_profile);
                            if !norm.is_empty() {
                                path_fallbacks.push(norm);
                            }
                        }
                    }
                }
            }
        }
        out.insert(
            k,
            AliasEntry {
                app_name,
                launcher,
                args,
                path_fallbacks,
            },
        );
    }
    out
}

fn load_aliases() -> HashMap<String, AliasEntry> {
    let cell = ALIAS_CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = cell.lock() {
        if let Some(ref map) = *guard {
            return map.clone();
        }
    }
    let path = local_nue_app_dir().join("config").join("app_aliases.json");
    let user = env::var("USERPROFILE").unwrap_or_default();
    let parsed = fs::read_to_string(&path)
        .map(|raw| parse_app_aliases_json(&raw, &user))
        .unwrap_or_default();
    if let Ok(mut guard) = cell.lock() {
        *guard = Some(parsed.clone());
    }
    parsed
}

/// Generic English words that must NOT be imported from `sites.json` as site shortcuts.
const GENERIC_SITE_WORDS: &[&str] = &[
    "work", "works", "help", "data", "info", "cloud", "clouds", "web", "guide", "tips",
    "support", "care", "shop", "store", "buy", "deal", "deals", "sale", "market", "mart",
    "hub", "zone", "net", "lab", "labs", "studio", "studios", "soft", "tech", "technology",
    "digital", "online", "cyber", "global", "world", "worlds", "universe", "galaxy",
    "star", "stars", "moon", "sun", "sky", "ask", "max", "target", "gap", "line", "wish",
    "signal", "sync", "mega", "box", "mail", "docs", "drive", "code", "file", "files",
];

/// Returns true when a `sites.json` entry should be kept (rejects `.shop` filler domains
/// and generic English words).
pub fn filter_site_entry(name: &str, url: &str) -> bool {
    let key = name.trim().to_lowercase();
    let u = url.trim().to_lowercase();
    if key.len() < 2 || (!u.starts_with("http://") && !u.starts_with("https://")) {
        return false;
    }
    if GENERIC_SITE_WORDS.contains(&key.as_str()) {
        return false;
    }
    let host = u
        .strip_prefix("https://")
        .or_else(|| u.strip_prefix("http://"))
        .unwrap_or("")
        .split('/')
        .next()
        .unwrap_or("")
        .split(':')
        .next()
        .unwrap_or("");
    if host.is_empty() || host.ends_with(".shop") {
        return false;
    }
    true
}

fn load_extra_sites() -> HashMap<String, String> {
    let cell = SITES_CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = cell.lock() {
        if let Some(ref map) = *guard {
            return map.clone();
        }
    }
    let path = local_nue_app_dir().join("config").join("sites.json");
    let mut map = HashMap::new();
    if let Ok(raw) = fs::read_to_string(&path) {
        if let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(&raw) {
            for (k, v) in obj {
                if let Some(u) = v.as_str() {
                    if filter_site_entry(&k, u) {
                        map.insert(k.trim().to_lowercase(), u.trim().to_string());
                    }
                }
            }
        }
    }
    if let Ok(mut guard) = cell.lock() {
        *guard = Some(map.clone());
    }
    map
}

/// The programs that are always there, without looking at the disk.
const APP_FALLBACKS: &[(&str, &str)] = &[
    ("notepad", "notepad.exe"),
    ("calculator", "calc.exe"),
    ("calc", "calc.exe"),
    ("paint", "mspaint.exe"),
    ("explorer", "explorer.exe"),
    ("files", "explorer.exe"),
    ("file explorer", "explorer.exe"),
    ("cmd", "cmd.exe"),
    ("command prompt", "cmd.exe"),
    ("terminal", "wt.exe"),
    ("windows terminal", "wt.exe"),
    ("powershell", "powershell.exe"),
    ("task manager", "taskmgr.exe"),
    ("control panel", "control.exe"),
    ("snipping tool", "snippingtool.exe"),
    ("volume mixer", "sndvol.exe"),
    ("device manager", "devmgmt.msc"),
    ("services", "services.msc"),
    ("event viewer", "eventvwr.msc"),
    ("disk cleanup", "cleanmgr.exe"),
    ("task scheduler", "taskschd.msc"),
    ("msconfig", "msconfig.exe"),
    ("character map", "charmap.exe"),
    ("wordpad", "wordpad.exe"),
    ("regedit", "regedit.exe"),
    ("registry editor", "regedit.exe"),
    ("settings", "ms-settings:"),
    ("windows settings", "ms-settings:"),
];

fn is_windows_builtin_target(target: &str) -> bool {
    let low = target.trim().to_lowercase();
    low.starts_with("ms-settings:")
        || low.ends_with(".msc")
        || matches!(
            low.as_str(),
            "explorer.exe" | "notepad.exe" | "calc.exe" | "mspaint.exe" | "cmd.exe"
                | "powershell.exe" | "taskmgr.exe" | "control.exe" | "regedit.exe"
                | "msconfig.exe" | "cleanmgr.exe" | "sndvol.exe" | "snippingtool.exe"
                | "wordpad.exe" | "charmap.exe" | "wt.exe"
        )
}

/// The sites that are only ever on the web.
const WEB_SITES: &[(&str, &str)] = &[
    ("gmail", "https://mail.google.com"),
    ("google", "https://www.google.com"),
    ("youtube", "https://www.youtube.com"),
    ("facebook", "https://www.facebook.com"),
    ("instagram", "https://www.instagram.com"),
    ("whatsapp", "https://web.whatsapp.com"),
    ("twitter", "https://x.com"),
    ("x", "https://x.com"),
    ("spotify", "https://open.spotify.com"),
    ("netflix", "https://www.netflix.com"),
    ("twitch", "https://www.twitch.tv"),
    ("reddit", "https://www.reddit.com"),
    ("linkedin", "https://www.linkedin.com"),
    ("drive", "https://drive.google.com"),
    ("docs", "https://docs.google.com"),
    ("maps", "https://maps.google.com"),
    ("studio", "https://studio.youtube.com"),
    ("yt studio", "https://studio.youtube.com"),
    ("discord", "https://discord.com/app/login"),
    ("discord web", "https://discord.com/app/login"),
    ("chatgpt", "https://chatgpt.com"),
    ("gpt", "https://chatgpt.com"),
    ("openai", "https://chatgpt.com"),
    ("claude", "https://claude.ai"),
    ("notion", "https://www.notion.so"),
    ("canva", "https://www.canva.com"),
    ("slack", "https://app.slack.com"),
    ("trello", "https://trello.com"),
    ("outlook", "https://outlook.com"),
    ("onedrive", "https://onedrive.live.com"),
    ("steam", "https://store.steampowered.com"),
    ("epic games", "https://www.epicgames.com"),
    ("tiktok", "https://www.tiktok.com"),
    ("pinterest", "https://www.pinterest.com"),
    ("telegram", "https://web.telegram.org"),
    ("snapchat", "https://web.snapchat.com"),
    ("tumblr", "https://www.tumblr.com"),
    ("quora", "https://www.quora.com"),
    ("medium", "https://medium.com"),
    ("github", "https://github.com"),
    ("gitlab", "https://gitlab.com"),
    ("stackoverflow", "https://stackoverflow.com"),
    ("stack overflow", "https://stackoverflow.com"),
    ("zoom", "https://zoom.us/join"),
    ("microsoft teams", "https://teams.microsoft.com"),
    ("teams", "https://teams.microsoft.com"),
    ("skype", "https://web.skype.com"),
    ("coursera", "https://www.coursera.org"),
    ("udemy", "https://www.udemy.com"),
    ("khan academy", "https://www.khanacademy.org"),
];

/// Split a name into the words it is made of.
fn norm_tokens(s: &str) -> Vec<String> {
    s.to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .map(|s| s.to_string())
        .collect()
}

fn resolve_alias_with_args(query: &str, index: &HashMap<String, PathBuf>) -> Option<(PathBuf, String)> {
    let aliases = load_aliases();
    let entry = aliases.get(query)?;
    // Avoid `calculator.exe` shadowing built-in `calc.exe`.
    if entry.launcher.eq_ignore_ascii_case("calculator.exe") {
        return Some((PathBuf::from("calc.exe"), String::new()));
    }
    let lp = PathBuf::from(&entry.launcher);
    if lp.is_absolute() && lp.exists() {
        return Some((lp, entry.args.clone()));
    }
    for fb in &entry.path_fallbacks {
        let p = PathBuf::from(fb);
        if p.exists() {
            return Some((p, entry.args.clone()));
        }
    }
    if is_windows_builtin_target(&entry.launcher) {
        return Some((PathBuf::from(&entry.launcher), entry.args.clone()));
    }
    // Try resolving launcher stem or app_name inside the installed app index.
    let stem = Path::new(&entry.launcher)
        .file_stem()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if let Some(p) = index.get(&stem) {
        return Some((p.clone(), entry.args.clone()));
    }
    let aname = entry.app_name.to_lowercase();
    if let Some(p) = index.get(&aname) {
        return Some((p.clone(), entry.args.clone()));
    }
    None
}

fn match_in_index(q: &str, index: &HashMap<String, PathBuf>) -> Option<PathBuf> {
    let qt = norm_tokens(q);
    let mut best: Option<PathBuf> = None;
    let mut best_score = 0u32;
    let mut best_len = usize::MAX;
    for (name, path) in index {
        let nt = norm_tokens(name);
        if nt.is_empty() {
            continue;
        }
        let score = if name == q {
            100
        } else if nt == qt {
            95
        } else if name.starts_with(q) || (name.len() >= 3 && q.starts_with(name.as_str())) {
            80
        } else if !qt.is_empty() && qt.iter().all(|t| nt.contains(t)) {
            60
        } else if qt.len() == 1 && nt.len() == 1 && nt[0] == qt[0] {
            55
        } else {
            0
        };
        if score > best_score || (score == best_score && score > 0 && name.len() < best_len) {
            best = Some(path.clone());
            best_score = score;
            best_len = name.len();
        }
    }
    if best_score >= 55 {
        best
    } else {
        None
    }
}

/// Find the program the user meant.
///
/// An installed program wins over the web, so "open spotify" starts the real
/// Spotify and not the browser.
pub fn match_app(query: &str) -> Option<PathBuf> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return None;
    }
    for (name, target) in APP_FALLBACKS {
        if q == *name {
            return Some(PathBuf::from(target));
        }
    }
    let index = load_index();
    if let Some((path, _args)) = resolve_alias_with_args(&q, &index) {
        return Some(path);
    }
    match_in_index(&q, &index)
}

/// The web address of a built-in site the user named.
pub fn match_site(query: &str) -> Option<&'static str> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return None;
    }
    for (name, url) in WEB_SITES {
        if *name == q {
            return Some(url);
        }
    }
    let qflat = q.replace(' ', "");
    if !qflat.is_empty() {
        for (name, url) in WEB_SITES {
            if *name == qflat {
                return Some(url);
            }
        }
    }
    let qt = norm_tokens(&q);
    if qt.is_empty() {
        return None;
    }
    for (name, url) in WEB_SITES {
        let nt = norm_tokens(name);
        if !nt.is_empty() && nt.iter().all(|t| qt.contains(t)) {
            return Some(url);
        }
    }
    None
}

/// The web address of a site, checking built-in `WEB_SITES` first and then
/// filtered `%LOCALAPPDATA%\Nue App\config\sites.json` entries.
pub fn match_site_owned(query: &str) -> Option<String> {
    if let Some(u) = match_site(query) {
        return Some(u.to_string());
    }
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return None;
    }
    let extra = load_extra_sites();
    if let Some(u) = extra.get(&q) {
        return Some(u.clone());
    }
    let qflat = q.replace(' ', "");
    if let Some(u) = extra.get(&qflat) {
        return Some(u.clone());
    }
    None
}

/// Is this a web address?
pub fn looks_like_url(text: &str) -> Option<String> {
    let t = text.trim();
    if t.starts_with("http://") || t.starts_with("https://") {
        return Some(t.to_string());
    }
    let lower = t.to_lowercase();
    for ending in [
        ".com", ".org", ".net", ".io", ".co", ".dev", ".app", ".ai", ".uk", ".ke", ".tz", ".edu",
        ".gov",
    ] {
        if lower.contains(ending) {
            let candidate = t.split_whitespace().next().unwrap_or(t);
            if candidate.contains('.') && !candidate.contains(' ') && candidate.ends_with(ending)
                || candidate.contains(&format!("{ending}/"))
            {
                return Some(format!("https://{}", candidate.trim_end_matches('/')));
            }
        }
    }
    None
}

/// Start a program, a file, or a web address.
fn launch(target: &str, args: &str) -> bool {
    if args.trim().is_empty() {
        nue_automation::shell_open(target)
    } else {
        nue_automation::shell_open_with_args(target, args)
    }
}

const FORTNITE_EXE_PATHS: &[&str] = &[
    r"C:\Program Files\Epic Games\Fortnite\Game\Binaries\Win64\FortniteClient-Win64-Shipping.exe",
    r"C:\Program Files (x86)\Epic Games\Fortnite\Game\Binaries\Win64\FortniteClient-Win64-Shipping.exe",
    r"D:\Program Files\Epic Games\Fortnite\Game\Binaries\Win64\FortniteClient-Win64-Shipping.exe",
];

const EPIC_LAUNCHER_PATHS: &[&str] = &[
    r"C:\Program Files\Epic Games\Launcher\Portal\Binaries\Win64\EpicGamesLauncher.exe",
    r"C:\Program Files (x86)\Epic Games\Launcher\Portal\Binaries\Win64\EpicGamesLauncher.exe",
    r"D:\Program Files\Epic Games\Launcher\Portal\Binaries\Win64\EpicGamesLauncher.exe",
];

fn launch_fortnite() -> bool {
    if let Some(path) = match_app("fortnite") {
        if launch(&path.to_string_lossy(), "") {
            return true;
        }
    }
    for path in FORTNITE_EXE_PATHS {
        if Path::new(path).exists() && nue_automation::shell_open(path) {
            return true;
        }
    }
    for path in EPIC_LAUNCHER_PATHS {
        if Path::new(path).exists() && nue_automation::shell_open(path) {
            thread::sleep(Duration::from_secs(2));
            let _ = nue_automation::focus_window("epic games launcher");
            thread::sleep(Duration::from_secs(1));
            let (w, h) = nue_automation::screen_size();
            let x = (w as f64 * 0.40) as i32;
            let y = (h as f64 * 0.55) as i32;
            let _ = nue_automation::click(Some(x), Some(y), "left", 1);
            return true;
        }
    }
    false
}

/// Split "spotify and chrome and notepad" into the separate things (UTF-8 safe).
fn split_targets(text: &str) -> Vec<String> {
    let lower = text.to_lowercase();
    let mut parts: Vec<String> = Vec::new();
    let mut rest = lower.as_str();
    let seps = [" and then ", " and ", " then ", " + ", ","];
    while !rest.is_empty() {
        let cut = seps
            .iter()
            .filter_map(|sep| rest.find(sep).map(|at| (at, sep.len())))
            .min_by_key(|(at, len)| (*at, std::cmp::Reverse(*len)));
        match cut {
            Some((at, len)) => {
                let seg = rest[..at].trim();
                if !seg.is_empty() {
                    parts.push(seg.to_string());
                }
                rest = &rest[at + len..];
            }
            None => {
                let seg = rest.trim();
                if !seg.is_empty() {
                    parts.push(seg.to_string());
                }
                break;
            }
        }
    }
    parts
        .into_iter()
        .map(|p| {
            let trimmed = p
                .trim()
                .trim_matches(|c: char| matches!(c, '.' | '!' | '?' | ',' | '"' | '\''));
            let stripped = trimmed
                .strip_prefix("the ")
                .or_else(|| trimmed.strip_prefix("my "))
                .unwrap_or(trimmed);
            stripped.trim().to_string()
        })
        .filter(|p| !p.is_empty())
        .take(6)
        .collect()
}

/// Open a list of programs and say what happened.
pub fn open_apps(targets: &[String]) -> Value {
    let mut opened: Vec<String> = Vec::new();
    let mut failed: Vec<String> = Vec::new();
    let mut browser_opened: Vec<String> = Vec::new();
    let index = load_index();

    for target in targets {
        let low = target.trim().to_lowercase();
        if low.is_empty() {
            continue;
        }
        if low == "fortnite" || low == "fort nite" || low == "fn" {
            if launch_fortnite() {
                opened.push(target.clone());
            } else {
                failed.push(target.clone());
            }
            continue;
        }
        // Known built-in Windows tools first.
        if let Some((_, builtin)) = APP_FALLBACKS.iter().find(|(n, _)| *n == low) {
            if launch(builtin, "") {
                opened.push(target.clone());
            } else {
                failed.push(target.clone());
            }
            continue;
        }
        // Aliases (supporting custom args such as `shell:Downloads`).
        if let Some((path, args)) = resolve_alias_with_args(&low, &index) {
            if launch(&path.to_string_lossy(), &args) {
                opened.push(target.clone());
            } else {
                failed.push(target.clone());
            }
            continue;
        }
        // Installed shortcuts / Registry App Paths / Program Files exes.
        if let Some(path) = match_in_index(&low, &index) {
            if launch(&path.to_string_lossy(), "") {
                opened.push(target.clone());
            } else {
                failed.push(target.clone());
            }
            continue;
        }
        // Known sites (built-in + filtered sites.json).
        if let Some(site) = match_site_owned(&low) {
            if launch(&site, "") {
                opened.push(target.clone());
            } else {
                failed.push(target.clone());
            }
            continue;
        }
        if let Some(url) = looks_like_url(&low) {
            if launch(&url, "") {
                opened.push(target.clone());
            } else {
                failed.push(target.clone());
            }
            continue;
        }
        // Fallback: open a browser search if online (or report not found offline).
        let url = format!("https://www.google.com/search?q={}", url_encode(&low));
        if nue_automation::shell_open(&url) {
            browser_opened.push(target.clone());
        } else {
            failed.push(target.clone());
        }
    }

    if !opened.is_empty() && failed.is_empty() && browser_opened.is_empty() {
        json!({"ok": true, "message": format!("Opened {}.", opened.join(" and "))})
    } else if !opened.is_empty() || !browser_opened.is_empty() {
        let mut message = String::new();
        if !opened.is_empty() {
            message.push_str(&format!("Opened {}.", opened.join(" and ")));
        }
        if !browser_opened.is_empty() {
            if !message.is_empty() {
                message.push(' ');
            }
            message.push_str(&format!(
                "Opened {} in the browser.",
                browser_opened.join(" and ")
            ));
        }
        if !failed.is_empty() {
            message.push_str(&format!(
                " Couldn't find {} on this PC.",
                failed.join(" or ")
            ));
        }
        json!({"ok": true, "message": message})
    } else if failed.is_empty() {
        json!({"ok": false, "message": "I didn't catch what to open."})
    } else {
        json!({"ok": false, "message": format!("I couldn't find {} on this PC.", failed.join(" or "))})
    }
}

fn url_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else if b == b' ' {
            out.push('+');
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

const OPEN_WORDS: &[&str] = &[
    "open ",
    "launch ",
    "start ",
    "run ",
    "go to ",
    "visit ",
    "browse ",
    "pull up ",
    "bring up ",
    "fire up ",
];

const NON_APP_TARGETS: &[&str] = &[
    "a file", "file", "files in", "the file", "interval", "an open interval", "source",
    "open source", "question", "a book", "a socket", "a port", "a thread", "a discussion",
    "a conversation", "into", "out", "away", "a script", "script", "command", "powershell",
    "this", "that", "it", "them", "up", "down", "here", "there",
];

fn strip_polite_lead(s: &str) -> &str {
    let mut cur = s.trim();
    for lead in [
        "hey nue, ", "hey nue ", "nue, ", "nue ", "please ", "kindly ",
        "can you please ", "could you please ", "would you please ",
        "can you ", "could you ", "would you ", "go ahead and ",
    ] {
        if let Some(after) = cur.strip_prefix(lead) {
            cur = after.trim();
        }
    }
    cur
}

fn looks_like_question_prose(raw: &str, low: &str) -> bool {
    if raw.trim().ends_with('?') {
        // Only allow short polite imperatives like "can you open notepad?"
        let stripped = strip_polite_lead(low.trim_end_matches('?'));
        let is_polite_open = (low.starts_with("can you ")
            || low.starts_with("could you ")
            || low.starts_with("would you "))
            && OPEN_WORDS.iter().any(|w| stripped.starts_with(w))
            && stripped.split_whitespace().count() <= 4;
        if !is_polite_open {
            return true;
        }
    }
    let q_prefixes = [
        "how ", "what ", "why ", "when ", "where ", "who ", "which ", "explain ", "describe ",
        "define ", "tell me ", "difference between ", "is it ", "is there ", "are there ",
        "do i ", "does ", "did ", "should i ", "write ", "show me how ", "teach me ",
        "help me understand ", "can python ", "can rust ", "can javascript ",
    ];
    if q_prefixes.iter().any(|p| low.starts_with(p)) {
        return true;
    }
    if low.contains(" in python")
        || low.contains(" in rust")
        || low.contains(" in javascript")
        || low.contains(" in c++")
        || low.contains(" in java")
        || low.contains(" how to ")
        || low.contains("open interval")
        || low.contains("open source")
        || low.contains("open-source")
    {
        return true;
    }
    false
}

/// Is this a request to open, close, focus, minimize, maximize, or refresh programs?
pub fn intent(text: &str) -> Option<(String, Value)> {
    let raw = text.trim();
    if raw.is_empty() || raw.len() > 220 {
        return None;
    }
    let low_full = raw.to_lowercase();
    if looks_like_question_prose(raw, &low_full) {
        return None;
    }
    let t = strip_polite_lead(low_full.trim_end_matches(['?', '.', '!'])).trim();
    if t.is_empty() {
        return None;
    }

    // Refresh app index intent.
    if matches!(
        t,
        "refresh app index" | "refresh apps" | "rescan apps" | "rebuild app index" | "update app list"
    ) {
        return Some(("refresh_index".to_string(), json!({})));
    }

    // Window lifecycle commands (close / focus / minimize / maximize).
    for prefix in ["close ", "quit ", "exit "] {
        if let Some(after) = t.strip_prefix(prefix) {
            let app = after.trim().trim_start_matches("the ").trim_end_matches(" window").trim();
            if !app.is_empty()
                && app.len() <= 40
                && !app.contains(" and ")
                && !app.contains(" then ")
                && !matches!(app, "tab" | "this tab" | "current tab" | "to" | "up" | "enough")
            {
                return Some(("close_app".to_string(), json!({"app": app})));
            }
        }
    }
    for prefix in ["focus ", "switch to ", "activate "] {
        if let Some(after) = t.strip_prefix(prefix) {
            let app = after.trim().trim_start_matches("the ").trim_end_matches(" window").trim();
            if !app.is_empty() && app.len() <= 40 && !app.contains(" and ") && !app.contains(" then ") {
                return Some(("focus_app".to_string(), json!({"app": app})));
            }
        }
    }
    for prefix in ["minimize ", "minimise "] {
        if let Some(after) = t.strip_prefix(prefix) {
            let app = after.trim().trim_start_matches("the ").trim_end_matches(" window").trim();
            if !app.is_empty() && app.len() <= 40 && !app.contains(" and ") && !app.contains(" then ") {
                return Some(("minimize_app".to_string(), json!({"app": app})));
            }
        }
    }
    for prefix in ["maximize ", "maximise "] {
        if let Some(after) = t.strip_prefix(prefix) {
            let app = after.trim().trim_start_matches("the ").trim_end_matches(" window").trim();
            if !app.is_empty() && app.len() <= 40 && !app.contains(" and ") && !app.contains(" then ") {
                return Some(("maximize_app".to_string(), json!({"app": app})));
            }
        }
    }

    // Browser/web navigation queries belong to the browser module.
    if t.contains("browser")
        || t.contains("chrome")
        || t.contains("edge")
        || t.contains("tab")
        || t.contains("webpage")
        || t.contains("web page")
        || t.contains("website")
    {
        // Exception: explicit "open chrome" / "open edge" / "open zen browser" when just launching.
        if !matches!(
            t,
            "open zen" | "open zen browser" | "launch zen" | "launch zen browser"
        ) {
            return None;
        }
    }
    if t.contains("search")
        || t.contains("google")
        || t.contains("look up")
        || t.contains("find ")
        || t.contains("download")
        || t.contains("screenshot")
        || t.contains("powershell ")
        || t.contains("command ")
    {
        return None;
    }

    // Only match command verb at the start of the (polite-stripped) clause!
    let mut rest: Option<String> = None;
    for word in OPEN_WORDS {
        if let Some(after) = t.strip_prefix(word) {
            let after = after.trim();
            if !after.is_empty() {
                // Guard `"run <shell command>"` / `"start a timer"` from being treated as app names.
                if *word == "run " && (after.contains(" -") || after.contains('|') || after.contains('\\') || after.contains('/')) {
                    return None;
                }
                if after.starts_with("a ") || after.starts_with("an ") {
                    return None;
                }
                rest = Some(after.to_string());
                break;
            }
        }
    }
    let rest = rest?;
    let targets = split_targets(&rest);
    if targets.is_empty() {
        return None;
    }
    if targets.iter().any(|x| NON_APP_TARGETS.contains(&x.as_str())) {
        return None;
    }

    // Check whether targets are known apps, sites, or URLs.
    let known_count = targets
        .iter()
        .filter(|x| {
            match_app(x).is_some()
                || match_site_owned(x).is_some()
                || looks_like_url(x).is_some()
                || matches!(x.as_str(), "fortnite" | "fort nite" | "fn")
        })
        .count();

    if known_count == 0 {
        // Plausible single short app/site token (e.g. "open figma" or "open discord").
        let plausible = targets.len() <= 2
            && targets.iter().all(|x| {
                x.len() <= 22
                    && x.split_whitespace().count() <= 2
                    && x.chars().any(|c| c.is_ascii_alphabetic())
                    && !x.contains('?')
                    && !x.contains(':')
            });
        if !plausible {
            return None;
        }
    }
    Some(("open_apps".to_string(), json!({"targets": targets})))
}

/// Run an action of this module.
pub fn dispatch(action: &str, params: &Value) -> Value {
    match action {
        "open_apps" | "open" | "launch" => {
            let mut targets: Vec<String> = params
                .get("targets")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str())
                        .map(|s| s.to_string())
                        .collect()
                })
                .unwrap_or_default();
            if targets.is_empty() {
                if let Some(single) = params
                    .get("app")
                    .or_else(|| params.get("target"))
                    .or_else(|| params.get("name"))
                    .and_then(|v| v.as_str())
                {
                    if !single.trim().is_empty() {
                        targets.push(single.trim().to_string());
                    }
                }
            }
            if targets.is_empty() {
                return json!({"ok": false, "message": "I didn't catch what to open."});
            }
            open_apps(&targets)
        }
        "close_app" | "close" => {
            let app = params
                .get("app")
                .or_else(|| params.get("title"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            if app.is_empty() {
                return json!({"ok": false, "message": "I didn't catch which app to close."});
            }
            let r = nue_automation::close_window(app);
            if r.get("ok").and_then(|v| v.as_bool()) == Some(true) {
                let title = r.get("title").and_then(|v| v.as_str()).unwrap_or(app);
                json!({"ok": true, "title": title, "message": format!("Closed {title}.")})
            } else {
                r
            }
        }
        "focus_app" | "focus" => {
            let app = params
                .get("app")
                .or_else(|| params.get("title"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            if app.is_empty() {
                return json!({"ok": false, "message": "I didn't catch which app to focus."});
            }
            let r = nue_automation::focus_window(app);
            if r.get("ok").and_then(|v| v.as_bool()) == Some(true) {
                let title = r.get("title").and_then(|v| v.as_str()).unwrap_or(app);
                json!({"ok": true, "title": title, "message": format!("Focused {title}.")})
            } else {
                r
            }
        }
        "minimize_app" | "minimize" => {
            let app = params
                .get("app")
                .or_else(|| params.get("title"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            if app.is_empty() {
                return json!({"ok": false, "message": "I didn't catch which app to minimize."});
            }
            let r = nue_automation::minimize_window(app);
            if r.get("ok").and_then(|v| v.as_bool()) == Some(true) {
                let title = r.get("title").and_then(|v| v.as_str()).unwrap_or(app);
                json!({"ok": true, "title": title, "message": format!("Minimized {title}.")})
            } else {
                r
            }
        }
        "maximize_app" | "maximize" => {
            let app = params
                .get("app")
                .or_else(|| params.get("title"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            if app.is_empty() {
                return json!({"ok": false, "message": "I didn't catch which app to maximize."});
            }
            let r = nue_automation::maximize_window(app);
            if r.get("ok").and_then(|v| v.as_bool()) == Some(true) {
                let title = r.get("title").and_then(|v| v.as_str()).unwrap_or(app);
                json!({"ok": true, "title": title, "message": format!("Maximized {title}.")})
            } else {
                r
            }
        }
        "refresh_index" => {
            let idx = refresh_index();
            json!({
                "ok": true,
                "count": idx.len(),
                "message": format!("Refreshed app index ({} programs indexed).", idx.len())
            })
        }
        "list_apps" | "apps" => {
            let index = load_index();
            let mut names: Vec<&String> = index.keys().collect();
            names.sort();
            let names: Vec<String> = names.into_iter().take(400).cloned().collect();
            json!({"ok": true, "apps": names, "count": index.len()})
        }
        "search_apps" => {
            let query = params
                .get("query")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_lowercase();
            let index = load_index();
            let mut hits: Vec<String> = index
                .iter()
                .filter(|(name, _)| name.contains(&query))
                .map(|(name, _)| name.clone())
                .take(30)
                .collect();
            hits.sort();
            json!({"ok": true, "apps": hits})
        }
        other => json!({"ok": false, "message": format!("I do not know how to {} an app.", other)}),
    }
}

/// The sentence the user hears.
pub fn answer(action: &str, result: &Value) -> String {
    if result.get("ok").and_then(|v| v.as_bool()) != Some(true) {
        return result
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("I could not do that.")
            .to_string();
    }
    match action {
        "list_apps" => {
            let apps = result
                .get("apps")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str())
                        .take(25)
                        .collect::<Vec<&str>>()
                        .join(", ")
                })
                .unwrap_or_default();
            format!("The programs on this PC: {}.", apps)
        }
        "search_apps" => {
            let apps = result
                .get("apps")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str())
                        .take(25)
                        .collect::<Vec<&str>>()
                        .join(", ")
                })
                .unwrap_or_default();
            if apps.is_empty() {
                "I did not find a program with that name.".to_string()
            } else {
                format!("Here is what I found: {}.", apps)
            }
        }
        _ => result
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("Done.")
            .to_string(),
    }
}

/// The time the index was built, for the health check.
#[allow(dead_code)]
pub fn index_age() -> Duration {
    if let Some(cell) = INDEX_CACHE.get() {
        if let Ok(guard) = cell.lock() {
            if let Some((t, _)) = guard.as_ref() {
                return Duration::from_secs(now_secs().saturating_sub(*t));
            }
        }
    }
    Duration::from_secs(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn match_site_finds_web_apps() {
        assert_eq!(
            match_site("discord"),
            Some("https://discord.com/app/login")
        );
        assert_eq!(match_site("chatgpt"), Some("https://chatgpt.com"));
        assert_eq!(
            match_site("instagram"),
            Some("https://www.instagram.com")
        );
    }

    #[test]
    fn match_site_is_fuzzy() {
        assert_eq!(match_site("discord web app"), match_site("discord"));
        assert!(match_site("open discord app").is_some());
    }

    #[test]
    fn intent_accepts_web_apps_without_a_desktop_install() {
        assert!(intent("open discord").is_some());
        assert!(intent("open chatgpt").is_some());
    }

    #[test]
    fn split_targets_preserves_every_item() {
        assert_eq!(
            split_targets("spotify and notepad and calculator"),
            vec!["spotify", "notepad", "calculator"]
        );
        assert_eq!(
            split_targets("vscode, paint then calc"),
            vec!["vscode", "paint", "calc"]
        );
    }

    #[test]
    fn site_filter_rejects_shop_filler_and_generic_words() {
        assert!(!filter_site_entry("work", "https://work.shop"));
        assert!(!filter_site_entry("help", "https://help.shop"));
        assert!(!filter_site_entry("data", "https://data.shop"));
        assert!(!filter_site_entry("info", "https://info.shop"));
        assert!(!filter_site_entry("cloud", "https://cloud.shop"));
        assert!(!filter_site_entry("web", "https://web.shop"));
        assert!(!filter_site_entry("guide", "https://guide.shop"));
        assert!(!filter_site_entry("tips", "https://tips.shop"));
        assert!(!filter_site_entry("support", "https://support.shop"));
        assert!(!filter_site_entry("care", "https://care.net"));
        assert!(!filter_site_entry("customwidget", "https://customwidget.shop"));
        assert!(filter_site_entry("wikipedia", "https://wikipedia.org"));
        assert!(filter_site_entry("crunchyroll", "https://crunchyroll.com"));
    }

    #[test]
    fn normalize_user_profile_rewrites_other_user_paths() {
        let out = normalize_user_profile_path_with(
            r"C:\Users\alice\AppData\Local\Programs\Ollama\Ollama app.exe",
            r"C:\Users\bob",
        );
        assert_eq!(
            out,
            r"C:\Users\bob\AppData\Local\Programs\Ollama\Ollama app.exe"
        );
        // Public/Program Files paths remain untouched.
        assert_eq!(
            normalize_user_profile_path_with(r"C:\Users\Public\Desktop\foo.lnk", r"C:\Users\bob"),
            r"C:\Users\Public\Desktop\foo.lnk"
        );
        assert_eq!(
            normalize_user_profile_path_with(r"C:\Program Files\Git\git-bash.exe", r"C:\Users\bob"),
            r"C:\Program Files\Git\git-bash.exe"
        );
    }

    #[test]
    fn intent_rejects_prose_questions_and_supports_window_verbs() {
        assert!(intent("how do I open a file in python?").is_none());
        assert!(intent("how does python open a file?").is_none());
        assert!(intent("what is an open interval?").is_none());
        assert!(intent("can you explain open source licensing?").is_none());
        assert!(intent("please open notepad").is_some());
        assert_eq!(intent("close notepad").map(|x| x.0), Some("close_app".into()));
        assert_eq!(intent("focus spotify").map(|x| x.0), Some("focus_app".into()));
        assert_eq!(intent("minimize paint").map(|x| x.0), Some("minimize_app".into()));
        assert_eq!(intent("maximize notepad").map(|x| x.0), Some("maximize_app".into()));
        assert_eq!(intent("refresh app index").map(|x| x.0), Some("refresh_index".into()));
    }
}
