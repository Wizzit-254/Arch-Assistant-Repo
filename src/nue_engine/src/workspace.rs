//! Project workspace management, canonical security boundaries, incremental
//! indexing, compact symbol maps, BM25-style retrieval, hash-checked atomic
//! multi-file editing with checkpoint rollback, and restricted workspace
//! command execution.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::io::Read;
use std::os::windows::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const MAX_INDEX_FILE_BYTES: u64 = 1_048_576; // 1 MB
const MAX_EXEC_OUTPUT_BYTES: usize = 32 * 1024;
const DEFAULT_EXEC_TIMEOUT_SECS: u64 = 30;
const MAX_EXEC_TIMEOUT_SECS: u64 = 120;

const DEFAULT_EXCLUDE_DIRS: &[&str] = &[
    "node_modules",
    "target",
    "dist",
    "build",
    ".git",
    ".hg",
    ".svn",
    ".next",
    ".nuxt",
    ".venv",
    "venv",
    "__pycache__",
    ".pytest_cache",
    ".mypy_cache",
    ".turbo",
    ".cache",
    "coverage",
    "out",
];

const BINARY_EXTENSIONS: &[&str] = &[
    "exe", "dll", "so", "dylib", "bin", "pdb", "obj", "lib", "o", "a", "class", "pyc", "pyo",
    "wasm", "png", "jpg", "jpeg", "gif", "webp", "bmp", "ico", "svgz", "tif", "tiff", "pdf",
    "zip", "tar", "gz", "tgz", "bz2", "xz", "7z", "rar", "mp3", "mp4", "mkv", "avi", "mov",
    "wav", "flac", "ogg", "webm", "woff", "woff2", "ttf", "otf", "eot", "sqlite", "sqlite3",
    "db", "dat", "iso", "dmg", "msi", "apk", "jar", "war",
];

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn next_checkpoint_id() -> String {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    format!("chk_{}_{n}", now_unix())
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn strip_extended_prefix(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        p.to_path_buf()
    }
}

fn norm_win_key(p: &Path) -> String {
    strip_extended_prefix(p)
        .to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase()
}

fn rel_slash(path: &Path, root: &Path) -> String {
    let p_clean = strip_extended_prefix(path);
    let r_clean = strip_extended_prefix(root);
    if let Ok(rel) = p_clean.strip_prefix(&r_clean) {
        return rel.to_string_lossy().replace('\\', "/");
    }
    let pk = norm_win_key(&p_clean);
    let rk = norm_win_key(&r_clean);
    if let Some(rest) = pk.strip_prefix(&rk) {
        return rest.trim_start_matches('\\').replace('\\', "/");
    }
    p_clean.to_string_lossy().replace('\\', "/")
}

// ── Pinned Projects & Files Persistence ─────────────────────────────────────

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkspacePins {
    #[serde(default)]
    pub active_project: Option<String>,
    #[serde(default)]
    pub pinned_projects: Vec<String>,
    #[serde(default)]
    pub recent_projects: Vec<String>,
    #[serde(default)]
    pub pinned_files: Vec<String>,
}

pub fn pins_file_path() -> PathBuf {
    crate::cowork::local_nue_app_dir().join("workspace_pins.json")
}

pub fn load_pins_from(path: &Path) -> WorkspacePins {
    let Ok(raw) = fs::read_to_string(path) else {
        return WorkspacePins::default();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

pub fn save_pins_to(path: &Path, pins: &WorkspacePins) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Failed to create pins directory: {e}"))?;
    }
    let data = serde_json::to_string_pretty(pins)
        .map_err(|e| format!("Failed to serialize pins: {e}"))?;
    fs::write(path, data).map_err(|e| format!("Failed to write pins file: {e}"))
}

pub fn load_pins() -> WorkspacePins {
    load_pins_from(&pins_file_path())
}

pub fn save_pins(pins: &WorkspacePins) -> Result<(), String> {
    save_pins_to(&pins_file_path(), pins)
}

fn push_unique_path(list: &mut Vec<String>, item: String, max_len: usize) {
    let key = norm_win_key(Path::new(&item));
    list.retain(|x| norm_win_key(Path::new(x)) != key);
    list.insert(0, item);
    if list.len() > max_len {
        list.truncate(max_len);
    }
}

fn remove_path_item(list: &mut Vec<String>, target: &str) -> bool {
    let key = norm_win_key(Path::new(target));
    let before = list.len();
    list.retain(|x| norm_win_key(Path::new(x)) != key);
    list.len() != before
}

pub fn get_pins_json() -> Value {
    let pins = load_pins();
    json!({
        "ok": true,
        "active_project": pins.active_project,
        "pinned_projects": pins.pinned_projects,
        "recent_projects": pins.recent_projects,
        "pinned_files": pins.pinned_files,
    })
}

pub fn update_pins_from_payload(payload: &Value) -> Value {
    let mut pins = load_pins();

    if let Some(arr) = payload.get("pinned_projects").and_then(|v| v.as_array()) {
        pins.pinned_projects = arr
            .iter()
            .filter_map(|v| v.as_str().map(str::trim).filter(|s| !s.is_empty()))
            .map(String::from)
            .collect();
    }
    if let Some(arr) = payload.get("pinned_files").and_then(|v| v.as_array()) {
        pins.pinned_files = arr
            .iter()
            .filter_map(|v| v.as_str().map(str::trim).filter(|s| !s.is_empty()))
            .map(String::from)
            .collect();
    }
    if let Some(arr) = payload.get("recent_projects").and_then(|v| v.as_array()) {
        pins.recent_projects = arr
            .iter()
            .filter_map(|v| v.as_str().map(str::trim).filter(|s| !s.is_empty()))
            .map(String::from)
            .collect();
    }

    if let Some(proj) = payload
        .get("pin_project")
        .or_else(|| payload.get("add_project"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let p = Path::new(proj);
        if is_sensitive_path(p) {
            return json!({"ok": false, "error": "Cannot pin sensitive system or secret directory."});
        }
        let canonical = fs::canonicalize(p)
            .map(|c| strip_extended_prefix(&c))
            .unwrap_or_else(|_| PathBuf::from(proj));
        let clean = canonical.to_string_lossy().to_string();
        push_unique_path(&mut pins.pinned_projects, clean.clone(), 20);
        push_unique_path(&mut pins.recent_projects, clean.clone(), 20);
        let set_active = payload
            .get("set_active")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        if set_active || pins.active_project.is_none() {
            pins.active_project = Some(clean);
        }
    }

    if let Some(active) = payload
        .get("active_project")
        .or_else(|| payload.get("set_active_project"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let p = Path::new(active);
        if is_sensitive_path(p) {
            return json!({"ok": false, "error": "Cannot activate sensitive system or secret directory."});
        }
        let canonical = fs::canonicalize(p)
            .map(|c| strip_extended_prefix(&c))
            .unwrap_or_else(|_| PathBuf::from(active));
        let clean = canonical.to_string_lossy().to_string();
        push_unique_path(&mut pins.pinned_projects, clean.clone(), 20);
        push_unique_path(&mut pins.recent_projects, clean.clone(), 20);
        pins.active_project = Some(clean);
    }

    if let Some(file) = payload
        .get("pin_file")
        .or_else(|| payload.get("add_file"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let p = Path::new(file);
        if is_sensitive_path(p) {
            return json!({"ok": false, "error": "Cannot pin sensitive or secret file."});
        }
        let canonical = fs::canonicalize(p)
            .map(|c| strip_extended_prefix(&c))
            .unwrap_or_else(|_| PathBuf::from(file));
        push_unique_path(&mut pins.pinned_files, canonical.to_string_lossy().to_string(), 40);
    }

    if let Some(unpin_p) = payload
        .get("unpin_project")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        remove_path_item(&mut pins.pinned_projects, unpin_p);
        if pins
            .active_project
            .as_deref()
            .map(|a| norm_win_key(Path::new(a)) == norm_win_key(Path::new(unpin_p)))
            .unwrap_or(false)
        {
            pins.active_project = pins.pinned_projects.first().cloned();
        }
    }

    if let Some(unpin_f) = payload
        .get("unpin_file")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        remove_path_item(&mut pins.pinned_files, unpin_f);
    }

    if let Err(e) = save_pins(&pins) {
        return json!({"ok": false, "error": e});
    }

    json!({
        "ok": true,
        "active_project": pins.active_project,
        "pinned_projects": pins.pinned_projects,
        "recent_projects": pins.recent_projects,
        "pinned_files": pins.pinned_files,
    })
}

pub fn delete_pins_from_payload(payload: &Value) -> Value {
    let mut pins = load_pins();
    let clear_all = payload.get("all").and_then(|v| v.as_bool()).unwrap_or(false);
    if clear_all {
        pins.active_project = None;
        pins.pinned_projects.clear();
        pins.pinned_files.clear();
    } else {
        if let Some(proj) = payload
            .get("project")
            .or_else(|| payload.get("path"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            remove_path_item(&mut pins.pinned_projects, proj);
            if pins
                .active_project
                .as_deref()
                .map(|a| norm_win_key(Path::new(a)) == norm_win_key(Path::new(proj)))
                .unwrap_or(false)
            {
                pins.active_project = pins.pinned_projects.first().cloned();
            }
        }
        if let Some(file) = payload
            .get("file")
            .or_else(|| payload.get("path"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            remove_path_item(&mut pins.pinned_files, file);
        }
    }

    if let Err(e) = save_pins(&pins) {
        return json!({"ok": false, "error": e});
    }

    json!({
        "ok": true,
        "active_project": pins.active_project,
        "pinned_projects": pins.pinned_projects,
        "recent_projects": pins.recent_projects,
        "pinned_files": pins.pinned_files,
    })
}

pub fn approved_roots_from_pins(extra_root: Option<&str>) -> Vec<PathBuf> {
    let pins = load_pins();
    let mut roots: Vec<PathBuf> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    let mut add = |s: &str| {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            return;
        }
        let p = PathBuf::from(trimmed);
        let key = norm_win_key(&p);
        if seen.insert(key) {
            roots.push(p);
        }
    };

    if let Some(r) = extra_root {
        add(r);
    }
    if let Some(ref active) = pins.active_project {
        add(active);
    }
    for p in &pins.pinned_projects {
        add(p);
    }
    roots
}

// ── Canonical Path & Security Boundary ──────────────────────────────────────

/// Returns true if the path points to a sensitive OS directory, browser profile,
/// or credential/secret file that must never be indexed, read, or edited.
pub fn is_sensitive_path(path: &Path) -> bool {
    let norm = strip_extended_prefix(path)
        .to_string_lossy()
        .replace('/', "\\")
        .to_ascii_lowercase();

    // Check path segments for sensitive directories
    let segments: Vec<&str> = norm
        .split('\\')
        .filter(|s| !s.is_empty())
        .collect();

    for seg in &segments {
        if matches!(
            *seg,
            ".ssh" | ".aws" | ".gnupg" | ".gpg" | ".kube" | ".azure" | ".docker"
        ) {
            return true;
        }
    }

    // Check OS system paths and browser profile directories
    let blocked_substrings = [
        "\\windows\\system32",
        "\\windows\\syswow64",
        "\\windows\\systemapps",
        "\\programdata\\microsoft\\crypto",
        "\\google\\chrome\\user data",
        "\\microsoft\\edge\\user data",
        "\\mozilla\\firefox\\profiles",
        "\\bravesoftware\\brave-browser\\user data",
        "\\opera software\\opera",
        "\\appdata\\roaming\\microsoft\\credentials",
        "\\appdata\\local\\microsoft\\credentials",
        "\\appdata\\roaming\\microsoft\\protect",
    ];
    for pat in &blocked_substrings {
        if norm.contains(pat) {
            return true;
        }
    }

    // Check filename for secrets (.env, *.pem, *.key, ssh private keys, netrc, etc.)
    if let Some(name) = segments.last() {
        if *name == ".env" || name.starts_with(".env.") {
            return true;
        }
        if name.ends_with(".pem")
            || name.ends_with(".key")
            || name.ends_with(".p12")
            || name.ends_with(".pfx")
            || name.ends_with(".jks")
            || name.ends_with(".kdbx")
        {
            return true;
        }
        if matches!(
            *name,
            "id_rsa"
                | "id_ed25519"
                | "id_ecdsa"
                | "id_dsa"
                | "authorized_keys"
                | ".npmrc"
                | ".pypirc"
                | ".netrc"
                | "_netrc"
                | "credentials.json"
                | "service-account.json"
                | "secrets.json"
        ) {
            return true;
        }
    }

    false
}

fn path_is_within_root(candidate: &Path, canonical_root: &Path) -> bool {
    let ck = norm_win_key(candidate);
    let rk = norm_win_key(canonical_root);
    if ck == rk {
        return true;
    }
    let prefix = format!("{rk}\\");
    ck.starts_with(&prefix)
}

/// Canonicalizes `path` and verifies it resides strictly inside one of
/// `approved_roots`, rejecting `..` traversal, symlink/junction escapes outside
/// approved roots, and sensitive OS/secret paths.
pub fn canonicalize_within_roots(path: &Path, approved_roots: &[PathBuf]) -> Result<PathBuf, String> {
    if approved_roots.is_empty() {
        return Err("No approved workspace roots configured.".into());
    }

    // Reject explicit parent-dir traversal segments in raw input immediately.
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(format!(
            "Path traversal ('..') is not allowed: {}",
            path.display()
        ));
    }

    if is_sensitive_path(path) {
        return Err(format!(
            "Access denied to sensitive/secret path: {}",
            path.display()
        ));
    }

    // Canonicalize approved roots
    let mut canon_roots: Vec<PathBuf> = Vec::new();
    for r in approved_roots {
        if is_sensitive_path(r) {
            continue;
        }
        if let Ok(cr) = fs::canonicalize(r) {
            let clean = strip_extended_prefix(&cr);
            if !is_sensitive_path(&clean) {
                canon_roots.push(clean);
            }
        }
    }
    if canon_roots.is_empty() {
        return Err("No valid existing approved workspace roots found.".into());
    }

    // Resolve target path: if relative, resolve against the first approved root.
    let candidate_abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        canon_roots[0].join(path)
    };

    // Canonicalize target if it exists; otherwise canonicalize nearest existing ancestor
    // and append the non-existent relative suffix (verifying no `..` in suffix).
    let canonical_target = if candidate_abs.exists() {
        let c = fs::canonicalize(&candidate_abs)
            .map_err(|e| format!("Failed to canonicalize '{}': {e}", candidate_abs.display()))?;
        strip_extended_prefix(&c)
    } else {
        let mut cur = candidate_abs.as_path();
        let mut tail: Vec<std::ffi::OsString> = Vec::new();
        while !cur.exists() {
            let name = cur.file_name().ok_or_else(|| {
                format!(
                    "Cannot resolve non-existent path without existing ancestor: {}",
                    candidate_abs.display()
                )
            })?;
            tail.push(name.to_os_string());
            cur = cur.parent().ok_or_else(|| {
                format!(
                    "Cannot resolve parent for path: {}",
                    candidate_abs.display()
                )
            })?;
        }
        let canon_ancestor = fs::canonicalize(cur)
            .map_err(|e| format!("Failed to canonicalize ancestor '{}': {e}", cur.display()))?;
        let mut rebuilt = strip_extended_prefix(&canon_ancestor);
        for seg in tail.into_iter().rev() {
            rebuilt.push(seg);
        }
        rebuilt
    };

    if is_sensitive_path(&canonical_target) {
        return Err(format!(
            "Access denied to sensitive/secret path after canonicalization: {}",
            canonical_target.display()
        ));
    }

    for root in &canon_roots {
        if path_is_within_root(&canonical_target, root) {
            return Ok(canonical_target);
        }
    }

    Err(format!(
        "Path '{}' escapes approved workspace roots.",
        canonical_target.display()
    ))
}

// ── Incremental Project Indexing, Symbol Map & BM25 Retrieval ───────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SymbolEntry {
    pub kind: String,
    pub name: String,
    pub line: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexedFile {
    pub rel_path: String,
    pub mtime_secs: u64,
    pub size_bytes: u64,
    pub sha256: String,
    pub line_count: usize,
    pub symbols: Vec<SymbolEntry>,
    pub term_freqs: HashMap<String, u32>,
    pub total_terms: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceIndex {
    pub root: String,
    pub indexed_at: u64,
    pub files: HashMap<String, IndexedFile>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexSummary {
    pub root: String,
    pub total_files: usize,
    pub indexed_updated: usize,
    pub skipped_unchanged: usize,
    pub removed: usize,
    pub total_symbols: usize,
    pub indexed_at: u64,
}

static WORKSPACE_INDEXES: OnceLock<Mutex<HashMap<String, WorkspaceIndex>>> = OnceLock::new();

fn index_cache_path(root: &Path) -> PathBuf {
    let key = norm_win_key(root);
    let h = &sha256_hex(key.as_bytes())[..16];
    crate::cowork::local_nue_app_dir()
        .join("cache")
        .join(format!("workspace_index_{h}.json"))
}

#[derive(Debug, Clone)]
struct GitIgnoreRule {
    pattern: String,
    dir_only: bool,
    anchored: bool,
    negated: bool,
}

fn parse_gitignore_file(path: &Path) -> Vec<GitIgnoreRule> {
    let Ok(raw) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut rules = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut pat = trimmed.to_string();
        let negated = if let Some(rest) = pat.strip_prefix('!') {
            pat = rest.to_string();
            true
        } else {
            false
        };
        let dir_only = if let Some(rest) = pat.strip_suffix('/') {
            pat = rest.to_string();
            true
        } else {
            false
        };
        let anchored = if let Some(rest) = pat.strip_prefix('/') {
            pat = rest.to_string();
            true
        } else {
            pat.contains('/')
        };
        if !pat.is_empty() {
            rules.push(GitIgnoreRule {
                pattern: pat,
                dir_only,
                anchored,
                negated,
            });
        }
    }
    rules
}

fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star_p, mut star_t) = (None, 0usize);

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi].eq_ignore_ascii_case(&t[ti])) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_p = Some(pi);
            star_t = ti;
            pi += 1;
        } else if let Some(sp) = star_p {
            pi = sp + 1;
            star_t += 1;
            ti = star_t;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn is_gitignored(rel_path: &str, is_dir: bool, rules: &[GitIgnoreRule]) -> bool {
    let rel_norm = rel_path.replace('\\', "/");
    let file_name = rel_norm.rsplit('/').next().unwrap_or(&rel_norm);
    let mut ignored = false;
    for r in rules {
        if r.dir_only && !is_dir {
            // Also ignore files inside an ignored directory
            let prefix = format!("{}/", r.pattern.trim_end_matches('/'));
            if rel_norm.starts_with(&prefix) || rel_norm.contains(&format!("/{prefix}")) {
                ignored = !r.negated;
            }
            continue;
        }
        let matched = if r.anchored {
            glob_match(&r.pattern, &rel_norm)
                || (is_dir && glob_match(&r.pattern, rel_norm.trim_end_matches('/')))
        } else {
            glob_match(&r.pattern, file_name) || glob_match(&r.pattern, &rel_norm)
        };
        if matched {
            ignored = !r.negated;
        }
    }
    ignored
}

fn is_default_excluded_dir(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    DEFAULT_EXCLUDE_DIRS.iter().any(|d| *d == low)
}

fn is_binary_extension(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    let low = ext.to_ascii_lowercase();
    BINARY_EXTENSIONS.iter().any(|b| *b == low)
}

fn tokenize_text(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            cur.push(ch.to_ascii_lowercase());
        } else if !cur.is_empty() {
            if cur.len() >= 2 && cur.len() <= 64 {
                tokens.push(std::mem::take(&mut cur));
            } else {
                cur.clear();
            }
        }
    }
    if cur.len() >= 2 && cur.len() <= 64 {
        tokens.push(cur);
    }
    tokens
}

fn extract_ident(s: &str) -> Option<String> {
    let trimmed = s.trim_start();
    let mut name = String::new();
    for ch in trimmed.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            name.push(ch);
        } else {
            break;
        }
    }
    if name.is_empty() {
        None
    } else {
        Some(name)
    }
}

/// Extract compact language symbols (Rust, JS/TS, Python).
pub fn extract_symbols(path: &Path, content: &str) -> Vec<SymbolEntry> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let mut out = Vec::new();

    for (idx, line) in content.lines().enumerate() {
        let line_no = idx + 1;
        let t = line.trim();
        if t.is_empty() || t.starts_with("//") || t.starts_with('#') || t.starts_with("/*") {
            continue;
        }

        match ext.as_str() {
            "rs" => {
                // Strip visibility & modifiers
                let mut rest = t;
                if let Some(after) = rest.strip_prefix("pub(crate) ") {
                    rest = after.trim_start();
                } else if let Some(after) = rest.strip_prefix("pub(super) ") {
                    rest = after.trim_start();
                } else if let Some(after) = rest.strip_prefix("pub ") {
                    rest = after.trim_start();
                }
                for kw in ["async ", "unsafe ", "const ", "extern \"C\" "] {
                    if let Some(after) = rest.strip_prefix(kw) {
                        rest = after.trim_start();
                    }
                }
                for (prefix, kind) in [
                    ("fn ", "fn"),
                    ("struct ", "struct"),
                    ("enum ", "enum"),
                    ("trait ", "trait"),
                    ("impl ", "impl"),
                    ("impl<", "impl"),
                ] {
                    if let Some(after) = rest.strip_prefix(prefix) {
                        let target = if prefix == "impl<" {
                            after.split('>').nth(1).unwrap_or(after).trim_start()
                        } else {
                            after
                        };
                        if let Some(name) = extract_ident(target) {
                            out.push(SymbolEntry {
                                kind: kind.into(),
                                name,
                                line: line_no,
                            });
                        }
                        break;
                    }
                }
            }
            "js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" => {
                let mut rest = t;
                let exported = if let Some(after) = rest.strip_prefix("export default ") {
                    rest = after.trim_start();
                    true
                } else if let Some(after) = rest.strip_prefix("export ") {
                    rest = after.trim_start();
                    true
                } else {
                    false
                };
                if let Some(after) = rest.strip_prefix("async ") {
                    rest = after.trim_start();
                }
                if let Some(after) = rest.strip_prefix("function ") {
                    if let Some(name) = extract_ident(after) {
                        out.push(SymbolEntry {
                            kind: if exported { "export function" } else { "function" }.into(),
                            name,
                            line: line_no,
                        });
                    }
                } else if let Some(after) = rest.strip_prefix("class ") {
                    if let Some(name) = extract_ident(after) {
                        out.push(SymbolEntry {
                            kind: if exported { "export class" } else { "class" }.into(),
                            name,
                            line: line_no,
                        });
                    }
                } else if exported {
                    for (prefix, kind) in [
                        ("const ", "export"),
                        ("let ", "export"),
                        ("var ", "export"),
                        ("interface ", "export"),
                        ("type ", "export"),
                        ("enum ", "export"),
                    ] {
                        if let Some(after) = rest.strip_prefix(prefix) {
                            if let Some(name) = extract_ident(after) {
                                out.push(SymbolEntry {
                                    kind: kind.into(),
                                    name,
                                    line: line_no,
                                });
                            }
                            break;
                        }
                    }
                }
            }
            "py" => {
                let mut rest = t;
                if let Some(after) = rest.strip_prefix("async ") {
                    rest = after.trim_start();
                }
                if let Some(after) = rest.strip_prefix("def ") {
                    if let Some(name) = extract_ident(after) {
                        out.push(SymbolEntry {
                            kind: "def".into(),
                            name,
                            line: line_no,
                        });
                    }
                } else if let Some(after) = rest.strip_prefix("class ") {
                    if let Some(name) = extract_ident(after) {
                        out.push(SymbolEntry {
                            kind: "class".into(),
                            name,
                            line: line_no,
                        });
                    }
                }
            }
            _ => {}
        }
    }

    out
}

fn walk_project_files(
    dir: &Path,
    root: &Path,
    rules: &[GitIgnoreRule],
    out: &mut Vec<PathBuf>,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut local_rules = rules.to_vec();
    let gi = dir.join(".gitignore");
    if gi.is_file() {
        local_rules.extend(parse_gitignore_file(&gi));
    }

    for entry in entries.flatten() {
        let p = entry.path();
        let Ok(meta) = fs::symlink_metadata(&p) else {
            continue;
        };
        // Skip symlinks/reparse points to prevent directory loops or outside-root escapes
        if meta.file_type().is_symlink() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        let rel = rel_slash(&p, root);
        if is_sensitive_path(&p) {
            continue;
        }
        if meta.is_dir() {
            if is_default_excluded_dir(&name) {
                continue;
            }
            if is_gitignored(&rel, true, &local_rules) {
                continue;
            }
            walk_project_files(&p, root, &local_rules, out);
        } else if meta.is_file() {
            if meta.len() > MAX_INDEX_FILE_BYTES {
                continue;
            }
            if is_binary_extension(&p) {
                continue;
            }
            if is_gitignored(&rel, false, &local_rules) {
                continue;
            }
            out.push(p);
        }
    }
}

/// Incrementally index `root` into `existing` (or a fresh `WorkspaceIndex`),
/// skipping unchanged files by `(mtime, sha256)`.
pub fn index_project_incremental(
    root: &Path,
    existing: Option<WorkspaceIndex>,
    force: bool,
) -> Result<(WorkspaceIndex, IndexSummary), String> {
    if is_sensitive_path(root) {
        return Err("Cannot index a sensitive system or secret directory.".into());
    }
    let canon_root = strip_extended_prefix(
        &fs::canonicalize(root)
            .map_err(|e| format!("Cannot canonicalize project root '{}': {e}", root.display()))?,
    );
    if !canon_root.is_dir() {
        return Err(format!("Project root is not a directory: {}", canon_root.display()));
    }

    let prev_files = if force {
        HashMap::new()
    } else {
        existing.map(|i| i.files).unwrap_or_default()
    };

    let mut discovered = Vec::new();
    walk_project_files(&canon_root, &canon_root, &[], &mut discovered);

    let mut next_files: HashMap<String, IndexedFile> = HashMap::new();
    let mut indexed_updated = 0usize;
    let mut skipped_unchanged = 0usize;

    for file_path in discovered {
        let rel = rel_slash(&file_path, &canon_root);
        let Ok(meta) = fs::metadata(&file_path) else {
            continue;
        };
        let size_bytes = meta.len();
        if size_bytes > MAX_INDEX_FILE_BYTES {
            continue;
        }
        let mtime_secs = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);

        if let Some(prev) = prev_files.get(&rel) {
            if prev.mtime_secs == mtime_secs && prev.size_bytes == size_bytes {
                next_files.insert(rel, prev.clone());
                skipped_unchanged += 1;
                continue;
            }
        }

        let Ok(bytes) = fs::read(&file_path) else {
            continue;
        };
        // Skip files containing NUL bytes (binary content)
        if bytes.iter().take(4096).any(|&b| b == 0) {
            continue;
        }
        let hash = sha256_hex(&bytes);

        if let Some(prev) = prev_files.get(&rel) {
            if prev.sha256 == hash {
                let mut updated = prev.clone();
                updated.mtime_secs = mtime_secs;
                updated.size_bytes = size_bytes;
                next_files.insert(rel, updated);
                skipped_unchanged += 1;
                continue;
            }
        }

        let content = String::from_utf8_lossy(&bytes);
        let line_count = content.lines().count();
        let symbols = extract_symbols(&file_path, &content);
        let tokens = tokenize_text(&content);
        let total_terms = tokens.len() as u32;
        let mut term_freqs: HashMap<String, u32> = HashMap::new();
        for tok in tokens {
            *term_freqs.entry(tok).or_insert(0) += 1;
        }

        next_files.insert(
            rel.clone(),
            IndexedFile {
                rel_path: rel,
                mtime_secs,
                size_bytes,
                sha256: hash,
                line_count,
                symbols,
                term_freqs,
                total_terms,
            },
        );
        indexed_updated += 1;
    }

    let removed = prev_files
        .keys()
        .filter(|k| !next_files.contains_key(*k))
        .count();

    let total_symbols: usize = next_files.values().map(|f| f.symbols.len()).sum();
    let indexed_at = now_unix();
    let root_str = canon_root.to_string_lossy().to_string();

    let summary = IndexSummary {
        root: root_str.clone(),
        total_files: next_files.len(),
        indexed_updated,
        skipped_unchanged,
        removed,
        total_symbols,
        indexed_at,
    };

    let idx = WorkspaceIndex {
        root: root_str,
        indexed_at,
        files: next_files,
    };

    Ok((idx, summary))
}

pub fn get_or_build_index(root: &Path, force: bool) -> Result<(WorkspaceIndex, IndexSummary), String> {
    let canon_root = strip_extended_prefix(
        &fs::canonicalize(root)
            .map_err(|e| format!("Cannot canonicalize project root '{}': {e}", root.display()))?,
    );
    let key = norm_win_key(&canon_root);
    let store = WORKSPACE_INDEXES.get_or_init(|| Mutex::new(HashMap::new()));

    let existing = {
        let mem = store.lock().ok().and_then(|g| g.get(&key).cloned());
        if mem.is_some() {
            mem
        } else {
            let cache_file = index_cache_path(&canon_root);
            fs::read_to_string(&cache_file)
                .ok()
                .and_then(|s| serde_json::from_str::<WorkspaceIndex>(&s).ok())
        }
    };

    let (idx, summary) = index_project_incremental(&canon_root, existing, force)?;

    if let Ok(mut g) = store.lock() {
        g.insert(key, idx.clone());
    }
    let cache_file = index_cache_path(&canon_root);
    if let Some(parent) = cache_file.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(raw) = serde_json::to_string(&idx) {
        let _ = fs::write(&cache_file, raw);
    }

    Ok((idx, summary))
}

pub fn build_repo_map(index: &WorkspaceIndex, max_files: usize) -> Value {
    let mut files: Vec<&IndexedFile> = index.files.values().collect();
    files.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    let cap = max_files.clamp(1, 500);
    let entries: Vec<Value> = files
        .into_iter()
        .take(cap)
        .map(|f| {
            let syms: Vec<String> = f
                .symbols
                .iter()
                .take(24)
                .map(|s| format!("{} {} (L{})", s.kind, s.name, s.line))
                .collect();
            json!({
                "path": f.rel_path,
                "lines": f.line_count,
                "sha256": f.sha256,
                "symbols": syms,
            })
        })
        .collect();

    json!({
        "ok": true,
        "root": index.root,
        "indexed_at": index.indexed_at,
        "total_files": index.files.len(),
        "files": entries,
    })
}

/// BM25-style ranked search over an indexed workspace.
pub fn search_index(index: &WorkspaceIndex, query: &str, top_k: usize) -> Vec<Value> {
    let q_terms = tokenize_text(query);
    if q_terms.is_empty() || index.files.is_empty() {
        return Vec::new();
    }

    let n_docs = index.files.len() as f64;
    let avg_dl = (index
        .files
        .values()
        .map(|f| f.total_terms as f64)
        .sum::<f64>()
        / n_docs)
        .max(1.0);

    // Document frequency per query term
    let mut df: HashMap<String, usize> = HashMap::new();
    for term in &q_terms {
        if df.contains_key(term) {
            continue;
        }
        let count = index
            .files
            .values()
            .filter(|f| {
                f.term_freqs.contains_key(term)
                    || f.rel_path.to_ascii_lowercase().contains(term.as_str())
                    || f.symbols
                        .iter()
                        .any(|s| s.name.to_ascii_lowercase().contains(term.as_str()))
            })
            .count();
        df.insert(term.clone(), count);
    }

    let k1 = 1.5f64;
    let b = 0.75f64;
    let mut scored: Vec<(f64, &IndexedFile)> = Vec::new();

    for file in index.files.values() {
        let dl = file.total_terms as f64;
        let path_low = file.rel_path.to_ascii_lowercase();
        let mut score = 0.0f64;

        for term in &q_terms {
            let doc_freq = *df.get(term).unwrap_or(&0) as f64;
            let idf = ((n_docs - doc_freq + 0.5) / (doc_freq + 0.5) + 1.0).ln();

            let tf = *file.term_freqs.get(term).unwrap_or(&0) as f64;
            if tf > 0.0 {
                score += idf * ((tf * (k1 + 1.0)) / (tf + k1 * (1.0 - b + b * (dl / avg_dl))));
            }
            if path_low.contains(term.as_str()) {
                score += idf * 2.5;
            }
            if file
                .symbols
                .iter()
                .any(|s| s.name.to_ascii_lowercase().contains(term.as_str()))
            {
                score += idf * 3.0;
            }
        }

        if score > 0.0 {
            scored.push((score, file));
        }
    }

    scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    let root_path = Path::new(&index.root);

    scored
        .into_iter()
        .take(top_k.clamp(1, 50))
        .map(|(score, f)| {
            let mut matched_lines: Vec<String> = Vec::new();
            if let Ok(content) = fs::read_to_string(root_path.join(&f.rel_path)) {
                for (i, line) in content.lines().enumerate() {
                    let low = line.to_ascii_lowercase();
                    if q_terms.iter().any(|t| low.contains(t.as_str())) {
                        matched_lines.push(format!("L{}: {}", i + 1, line.trim().chars().take(180).collect::<String>()));
                        if matched_lines.len() >= 5 {
                            break;
                        }
                    }
                }
            }
            json!({
                "path": f.rel_path,
                "score": (score * 1000.0).round() / 1000.0,
                "sha256": f.sha256,
                "symbols": f.symbols.iter().take(12).map(|s| format!("{} {} (L{})", s.kind, s.name, s.line)).collect::<Vec<_>>(),
                "matched_lines": matched_lines,
            })
        })
        .collect()
}

// ── Hash-Checked Atomic Multi-File Editing & Checkpoint Rollback ────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EditSpec {
    pub path: String,
    #[serde(default)]
    pub expected_sha256: Option<String>,
    pub new_content: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckpointEntry {
    pub path: String,
    pub existed: bool,
    pub original_content: Option<String>,
    pub original_sha256: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckpointRecord {
    pub checkpoint_id: String,
    pub created_at: u64,
    pub reverted: bool,
    pub entries: Vec<CheckpointEntry>,
}

static CHECKPOINTS: OnceLock<Mutex<HashMap<String, CheckpointRecord>>> = OnceLock::new();

fn checkpoint_file_path(checkpoint_id: &str) -> PathBuf {
    let safe_id: String = checkpoint_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect();
    crate::cowork::local_nue_app_dir()
        .join("cache")
        .join("checkpoints")
        .join(format!("{safe_id}.json"))
}

fn store_checkpoint(rec: &CheckpointRecord) {
    let map = CHECKPOINTS.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(mut g) = map.lock() {
        g.insert(rec.checkpoint_id.clone(), rec.clone());
    }
    let path = checkpoint_file_path(&rec.checkpoint_id);
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(raw) = serde_json::to_string_pretty(rec) {
        let _ = fs::write(&path, raw);
    }
}

fn load_checkpoint(checkpoint_id: &str) -> Option<CheckpointRecord> {
    let map = CHECKPOINTS.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(g) = map.lock() {
        if let Some(rec) = g.get(checkpoint_id) {
            return Some(rec.clone());
        }
    }
    let path = checkpoint_file_path(checkpoint_id);
    let raw = fs::read_to_string(&path).ok()?;
    serde_json::from_str(&raw).ok()
}

/// Produce a readable unified diff between `old_text` and `new_text`.
pub fn generate_unified_diff(display_path: &str, old_text: &str, new_text: &str) -> String {
    if old_text == new_text {
        return String::new();
    }
    let old_lines: Vec<&str> = old_text.lines().collect();
    let new_lines: Vec<&str> = new_text.lines().collect();

    // Find common prefix and common suffix
    let mut prefix = 0usize;
    while prefix < old_lines.len()
        && prefix < new_lines.len()
        && old_lines[prefix] == new_lines[prefix]
    {
        prefix += 1;
    }
    let mut suffix = 0usize;
    while suffix < (old_lines.len() - prefix)
        && suffix < (new_lines.len() - prefix)
        && old_lines[old_lines.len() - 1 - suffix] == new_lines[new_lines.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let ctx = 3usize;
    let start_old = prefix.saturating_sub(ctx);
    let end_old = (old_lines.len() - suffix + ctx).min(old_lines.len());
    let start_new = prefix.saturating_sub(ctx);
    let end_new = (new_lines.len() - suffix + ctx).min(new_lines.len());

    let old_count = end_old.saturating_sub(start_old);
    let new_count = end_new.saturating_sub(start_new);

    let mut out = format!(
        "--- a/{display_path}\n+++ b/{display_path}\n@@ -{},{} +{},{} @@\n",
        start_old + 1,
        old_count,
        start_new + 1,
        new_count
    );

    for line in &old_lines[start_old..prefix] {
        out.push(' ');
        out.push_str(line);
        out.push('\n');
    }
    for line in &old_lines[prefix..(old_lines.len() - suffix)] {
        out.push('-');
        out.push_str(line);
        out.push('\n');
    }
    for line in &new_lines[prefix..(new_lines.len() - suffix)] {
        out.push('+');
        out.push_str(line);
        out.push('\n');
    }
    let tail_start = old_lines.len() - suffix;
    for line in &old_lines[tail_start..end_old] {
        out.push(' ');
        out.push_str(line);
        out.push('\n');
    }

    out
}

fn rollback_entries(entries: &[CheckpointEntry]) {
    for entry in entries.iter().rev() {
        let p = Path::new(&entry.path);
        if entry.existed {
            if let Some(ref content) = entry.original_content {
                if let Some(parent) = p.parent() {
                    let _ = fs::create_dir_all(parent);
                }
                let _ = fs::write(p, content.as_bytes());
            }
        } else {
            let _ = fs::remove_file(p);
        }
    }
}

/// Hash-checked atomic multi-file editor with checkpoint creation and automatic
/// rollback on any write failure. When `dry_run` is true, validates hashes and
/// returns unified diffs without modifying disk.
pub fn apply_checked_edits(
    edits: &[EditSpec],
    approved_roots: &[PathBuf],
    dry_run: bool,
) -> Result<Value, String> {
    if edits.is_empty() {
        return Err("No edits provided.".into());
    }

    struct PreparedEdit {
        canonical_path: PathBuf,
        display_path: String,
        existed: bool,
        old_content: String,
        old_sha256: Option<String>,
        new_content: String,
        new_sha256: String,
        diff: String,
    }

    let mut prepared: Vec<PreparedEdit> = Vec::with_capacity(edits.len());
    let mut seen_targets: HashSet<String> = HashSet::new();

    for spec in edits {
        let canon = canonicalize_within_roots(Path::new(&spec.path), approved_roots)?;
        let key = norm_win_key(&canon);
        if !seen_targets.insert(key) {
            return Err(format!(
                "Duplicate target file in edit batch: {}",
                canon.display()
            ));
        }

        let existed = canon.exists();
        let (old_content, old_sha256) = if existed {
            let bytes = fs::read(&canon)
                .map_err(|e| format!("Failed to read '{}': {e}", canon.display()))?;
            let current_hash = sha256_hex(&bytes);
            let expected = spec
                .expected_sha256
                .as_deref()
                .map(str::trim)
                .unwrap_or("");
            if expected.is_empty() {
                return Err(format!(
                    "Stale-edit guard: expected_sha256 is required for existing file '{}'.",
                    canon.display()
                ));
            }
            if !expected.eq_ignore_ascii_case(&current_hash) {
                return Err(format!(
                    "Stale edit rejected for '{}': expected sha256 {}, actual {}.",
                    canon.display(),
                    expected,
                    current_hash
                ));
            }
            (String::from_utf8_lossy(&bytes).to_string(), Some(current_hash))
        } else {
            let expected = spec
                .expected_sha256
                .as_deref()
                .map(str::trim)
                .unwrap_or("");
            if !expected.is_empty() && !expected.eq_ignore_ascii_case("NEW") {
                return Err(format!(
                    "Stale edit rejected: file '{}' does not exist, but expected_sha256 '{}' was supplied.",
                    canon.display(),
                    expected
                ));
            }
            (String::new(), None)
        };

        let display_path = approved_roots
            .iter()
            .filter_map(|r| fs::canonicalize(r).ok())
            .map(|r| rel_slash(&canon, &r))
            .min_by_key(|s| s.len())
            .unwrap_or_else(|| canon.to_string_lossy().to_string());

        let diff = generate_unified_diff(&display_path, &old_content, &spec.new_content);
        let new_sha256 = sha256_hex(spec.new_content.as_bytes());

        prepared.push(PreparedEdit {
            canonical_path: canon,
            display_path,
            existed,
            old_content,
            old_sha256,
            new_content: spec.new_content.clone(),
            new_sha256,
            diff,
        });
    }

    let diffs_json: Vec<Value> = prepared
        .iter()
        .map(|p| {
            json!({
                "path": p.display_path,
                "full_path": p.canonical_path.to_string_lossy(),
                "existed": p.existed,
                "old_sha256": p.old_sha256,
                "new_sha256": p.new_sha256,
                "diff": p.diff,
            })
        })
        .collect();

    if dry_run {
        return Ok(json!({
            "ok": true,
            "dry_run": true,
            "files_count": prepared.len(),
            "diffs": diffs_json,
        }));
    }

    let checkpoint_id = next_checkpoint_id();
    let entries: Vec<CheckpointEntry> = prepared
        .iter()
        .map(|p| CheckpointEntry {
            path: p.canonical_path.to_string_lossy().to_string(),
            existed: p.existed,
            original_content: if p.existed {
                Some(p.old_content.clone())
            } else {
                None
            },
            original_sha256: p.old_sha256.clone(),
        })
        .collect();

    let mut applied_entries: Vec<CheckpointEntry> = Vec::new();
    for (idx, p) in prepared.iter().enumerate() {
        if let Some(parent) = p.canonical_path.parent() {
            if let Err(e) = fs::create_dir_all(parent) {
                rollback_entries(&applied_entries);
                return Err(format!(
                    "Failed to create parent directory for '{}' (rolled back): {e}",
                    p.canonical_path.display()
                ));
            }
        }
        if let Err(e) = fs::write(&p.canonical_path, p.new_content.as_bytes()) {
            rollback_entries(&applied_entries);
            return Err(format!(
                "Failed to write '{}' (rolled back {} file(s)): {e}",
                p.canonical_path.display(),
                applied_entries.len()
            ));
        }
        applied_entries.push(entries[idx].clone());
    }

    let record = CheckpointRecord {
        checkpoint_id: checkpoint_id.clone(),
        created_at: now_unix(),
        reverted: false,
        entries,
    };
    store_checkpoint(&record);

    let new_hashes: HashMap<String, String> = prepared
        .iter()
        .map(|p| (p.display_path.clone(), p.new_sha256.clone()))
        .collect();

    Ok(json!({
        "ok": true,
        "checkpoint_id": checkpoint_id,
        "files_changed": prepared.iter().map(|p| p.display_path.clone()).collect::<Vec<_>>(),
        "diffs": diffs_json,
        "new_hashes": new_hashes,
    }))
}

pub fn revert_checkpoint(
    checkpoint_id: &str,
    approved_roots: &[PathBuf],
) -> Result<Value, String> {
    let cid = checkpoint_id.trim();
    if cid.is_empty() {
        return Err("checkpoint_id is required.".into());
    }
    let mut rec = load_checkpoint(cid)
        .ok_or_else(|| format!("Checkpoint '{cid}' not found."))?;
    if rec.reverted {
        return Err(format!("Checkpoint '{cid}' was already reverted."));
    }

    // Verify all paths are still inside approved roots before restoring
    for entry in &rec.entries {
        let _ = canonicalize_within_roots(Path::new(&entry.path), approved_roots)?;
    }

    rollback_entries(&rec.entries);
    rec.reverted = true;
    store_checkpoint(&rec);

    Ok(json!({
        "ok": true,
        "checkpoint_id": cid,
        "reverted_files": rec.entries.iter().map(|e| e.path.clone()).collect::<Vec<_>>(),
    }))
}

// ── Secret Scrubbing & Restricted Workspace Command Runner ──────────────────

/// Redacts common API keys, bearer tokens, private keys, and inline secret
/// assignments from text before returning to the UI or LLM.
pub fn scrub_secrets(input: &str) -> String {
    let mut out = input.to_string();

    // Redact PEM private key blocks
    while let Some(start) = out.find("-----BEGIN ") {
        if let Some(end_rel) = out[start..].find("-----END ") {
            let end_line = out[start + end_rel..]
                .find('\n')
                .map(|i| start + end_rel + i)
                .unwrap_or(out.len());
            out.replace_range(start..end_line, "[REDACTED_PRIVATE_KEY]");
        } else {
            break;
        }
    }

    // Redact well-known token prefixes
    let prefixes = [
        "sk-proj-",
        "sk-ant-",
        "sk-",
        "nvapi-",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "github_pat_",
        "AIza",
        "AKIA",
        "ASIA",
        "xoxb-",
        "xoxp-",
    ];
    for pref in &prefixes {
        let mut search_from = 0usize;
        while let Some(rel) = out[search_from..].find(pref) {
            let start = search_from + rel;
            let mut end = start + pref.len();
            let bytes = out.as_bytes();
            while end < bytes.len() {
                let c = bytes[end] as char;
                if c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.' {
                    end += 1;
                } else {
                    break;
                }
            }
            if end - start >= pref.len() + 8 {
                out.replace_range(start..end, "[REDACTED_SECRET]");
                search_from = start + "[REDACTED_SECRET]".len();
            } else {
                search_from = end;
            }
        }
    }

    // Redact key=value / Bearer token patterns line by line
    let mut cleaned_lines: Vec<String> = Vec::new();
    for line in out.lines() {
        let mut l = line.to_string();
        let low = l.to_ascii_lowercase();
        if let Some(pos) = low.find("bearer ") {
            let start = pos + 7;
            let bytes = l.as_bytes();
            let mut end = start;
            while end < bytes.len() && !bytes[end].is_ascii_whitespace() {
                end += 1;
            }
            if end > start + 6 {
                l.replace_range(start..end, "[REDACTED_TOKEN]");
            }
        }
        for kw in [
            "api_key=",
            "apikey=",
            "secret=",
            "password=",
            "passwd=",
            "token=",
            "access_token=",
            "auth_token=",
            "api_key:",
            "password:",
            "secret:",
        ] {
            let low_now = l.to_ascii_lowercase();
            if let Some(pos) = low_now.find(kw) {
                let val_start = pos + kw.len();
                let tail = l[val_start..].trim_start();
                if !tail.is_empty() && !tail.starts_with("[REDACTED") {
                    let prefix_keep = &l[..val_start];
                    l = format!("{prefix_keep}[REDACTED]");
                }
            }
        }
        cleaned_lines.push(l);
    }

    if out.ends_with('\n') {
        format!("{}\n", cleaned_lines.join("\n"))
    } else {
        cleaned_lines.join("\n")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspaceExecPolicy {
    Allowed,
    NeedsApproval(String),
    Blocked(String),
}

pub fn check_workspace_command(cmd: &str) -> WorkspaceExecPolicy {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return WorkspaceExecPolicy::Blocked("Empty command.".into());
    }
    let low = trimmed.to_ascii_lowercase();

    // Hard-blocked destructive / traversal / sensitive-path patterns
    let blocked = [
        ("..\\..", "Outside-root path traversal is blocked."),
        ("../..", "Outside-root path traversal is blocked."),
        ("windows\\system32", "Access to Windows\\System32 is blocked."),
        ("windows/system32", "Access to Windows/System32 is blocked."),
        (".ssh", "Access to .ssh credentials is blocked."),
        (".aws", "Access to .aws credentials is blocked."),
        (".gnupg", "Access to .gnupg keys is blocked."),
        ("format ", "Disk formatting commands are blocked."),
        ("diskpart", "Diskpart is blocked."),
        ("bcdedit", "Boot configuration edits are blocked."),
        ("reg delete", "Registry deletion is blocked."),
        ("shutdown", "System shutdown/restart is blocked."),
        ("rm -rf /", "Destructive root deletion is blocked."),
        ("del /s /q c:\\", "Destructive drive deletion is blocked."),
        ("remove-item -recurse -force c:\\", "Destructive drive deletion is blocked."),
        ("cipher /w", "Disk wipe commands are blocked."),
    ];
    for (pat, reason) in &blocked {
        if low.contains(pat) {
            return WorkspaceExecPolicy::Blocked((*reason).into());
        }
    }

    // Approval-required commands: installs, network access, destructive workspace ops
    let needs_approval = [
        ("npm install", "Package installation requires approval."),
        ("npm i ", "Package installation requires approval."),
        ("yarn add", "Package installation requires approval."),
        ("pnpm add", "Package installation requires approval."),
        ("pip install", "Python package installation requires approval."),
        ("cargo install", "Cargo binary installation requires approval."),
        ("winget ", "System package manager requires approval."),
        ("choco ", "System package manager requires approval."),
        ("curl ", "Network command requires approval."),
        ("wget ", "Network command requires approval."),
        ("invoke-webrequest", "Network command requires approval."),
        ("invoke-restmethod", "Network command requires approval."),
        ("git push", "Git push requires approval."),
        ("git reset --hard", "Destructive git reset requires approval."),
        ("git clean -f", "Destructive git clean requires approval."),
        ("remove-item", "File deletion requires approval."),
        ("rm -rf", "Recursive deletion requires approval."),
        ("del /", "File deletion requires approval."),
    ];
    for (pat, reason) in &needs_approval {
        if low.contains(pat) {
            return WorkspaceExecPolicy::NeedsApproval((*reason).into());
        }
    }

    WorkspaceExecPolicy::Allowed
}

pub(crate) fn is_sensitive_env_key(k: &str) -> bool {
    let up = k.to_ascii_uppercase();
    up.contains("KEY")
        || up.contains("TOKEN")
        || up.contains("SECRET")
        || up.contains("PASSWORD")
        || up.contains("PASSWD")
        || up.contains("CREDENTIAL")
        || up.starts_with("AWS_")
        || up.starts_with("OPENAI_")
        || up.starts_with("ANTHROPIC_")
        || up.starts_with("NVIDIA_")
        || up.starts_with("FISH_")
        || up.starts_with("GEMINI_")
        || up.starts_with("GITHUB_")
        || up == "ARCH_API_TOKEN"
}

fn read_capped<R: Read>(mut reader: R, cap: usize) -> (String, bool) {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let mut truncated = false;
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                if buf.len() + n > cap {
                    let take = cap.saturating_sub(buf.len());
                    buf.extend_from_slice(&chunk[..take]);
                    truncated = true;
                    break;
                }
                buf.extend_from_slice(&chunk[..n]);
            }
            Err(_) => break,
        }
    }
    (String::from_utf8_lossy(&buf).to_string(), truncated)
}

pub fn exec_workspace_command(
    cmd: &str,
    cwd: &Path,
    approved_roots: &[PathBuf],
    timeout_secs: u64,
    approved: bool,
) -> Value {
    let canon_cwd = match canonicalize_within_roots(cwd, approved_roots) {
        Ok(c) if c.is_dir() => c,
        Ok(c) => {
            return json!({
                "ok": false,
                "error": format!("Working directory is not a directory: {}", c.display()),
            });
        }
        Err(e) => {
            return json!({
                "ok": false,
                "error": e,
            });
        }
    };

    match check_workspace_command(cmd) {
        WorkspaceExecPolicy::Blocked(reason) => {
            return json!({
                "ok": false,
                "blocked": true,
                "error": reason,
            });
        }
        WorkspaceExecPolicy::NeedsApproval(reason) if !approved => {
            return json!({
                "ok": false,
                "needs_approval": true,
                "reason": reason,
                "command": cmd,
                "cwd": canon_cwd.to_string_lossy(),
            });
        }
        _ => {}
    }

    let timeout = timeout_secs.clamp(1, MAX_EXEC_TIMEOUT_SECS);
    let mut command = Command::new("powershell");
    command
        .args(["-NoProfile", "-NonInteractive", "-Command", cmd])
        .current_dir(&canon_cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW);

    // Scrub sensitive environment variables before spawning
    command.env_clear();
    for (k, v) in env::vars() {
        if !is_sensitive_env_key(&k) {
            command.env(&k, &v);
        }
    }

    let mut child = match command.spawn() {
        Ok(c) => c,
        Err(e) => {
            return json!({
                "ok": false,
                "error": format!("Failed to spawn command: {e}"),
            });
        }
    };

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let h_out = thread::spawn(move || {
        stdout_pipe
            .map(|r| read_capped(r, MAX_EXEC_OUTPUT_BYTES))
            .unwrap_or_default()
    });
    let h_err = thread::spawn(move || {
        stderr_pipe
            .map(|r| read_capped(r, MAX_EXEC_OUTPUT_BYTES))
            .unwrap_or_default()
    });

    let start = Instant::now();
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {
                if start.elapsed() >= Duration::from_secs(timeout) {
                    timed_out = true;
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                thread::sleep(Duration::from_millis(40));
            }
            Err(_) => break None,
        }
    };

    let (raw_out, out_trunc) = h_out.join().unwrap_or_default();
    let (raw_err, err_trunc) = h_err.join().unwrap_or_default();

    let clean_out = scrub_secrets(raw_out.trim_end());
    let clean_err = scrub_secrets(raw_err.trim_end());
    let exit_code = status.and_then(|s| s.code()).unwrap_or(-1);

    json!({
        "ok": !timed_out && status.map(|s| s.success()).unwrap_or(false),
        "cwd": canon_cwd.to_string_lossy(),
        "exit_code": exit_code,
        "timed_out": timed_out,
        "stdout": clean_out,
        "stderr": clean_err,
        "truncated": out_trunc || err_trunc,
    })
}

// ── HTTP Handler Helpers (called from main.rs) ──────────────────────────────

fn resolve_target_root(payload_or_query_root: Option<&str>) -> Result<PathBuf, String> {
    let pins = load_pins();
    if let Some(r) = payload_or_query_root.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(PathBuf::from(r));
    }
    if let Some(active) = pins.active_project {
        return Ok(PathBuf::from(active));
    }
    if let Some(first) = pins.pinned_projects.first() {
        return Ok(PathBuf::from(first.clone()));
    }
    Err("No active or pinned project configured. Pin a project folder first.".into())
}

pub fn handle_index_request(payload: &Value) -> Value {
    let root_opt = payload.get("root").and_then(|v| v.as_str());
    let force = payload.get("force").and_then(|v| v.as_bool()).unwrap_or(false);
    let root = match resolve_target_root(root_opt) {
        Ok(r) => r,
        Err(e) => return json!({"ok": false, "error": e}),
    };
    match get_or_build_index(&root, force) {
        Ok((_, summary)) => json!({
            "ok": true,
            "root": summary.root,
            "total_files": summary.total_files,
            "indexed_updated": summary.indexed_updated,
            "skipped_unchanged": summary.skipped_unchanged,
            "removed": summary.removed,
            "total_symbols": summary.total_symbols,
            "indexed_at": summary.indexed_at,
        }),
        Err(e) => json!({"ok": false, "error": e}),
    }
}

pub fn handle_map_request(root_opt: Option<&str>, max_files: usize) -> Value {
    let root = match resolve_target_root(root_opt) {
        Ok(r) => r,
        Err(e) => return json!({"ok": false, "error": e}),
    };
    match get_or_build_index(&root, false) {
        Ok((idx, _)) => build_repo_map(&idx, max_files),
        Err(e) => json!({"ok": false, "error": e}),
    }
}

pub fn handle_search_request(payload: &Value) -> Value {
    let root_opt = payload.get("root").and_then(|v| v.as_str());
    let query = payload.get("query").and_then(|v| v.as_str()).unwrap_or("").trim();
    let top_k = payload
        .get("top_k")
        .and_then(|v| v.as_u64())
        .unwrap_or(10) as usize;
    if query.is_empty() {
        return json!({"ok": false, "error": "query is required."});
    }
    let root = match resolve_target_root(root_opt) {
        Ok(r) => r,
        Err(e) => return json!({"ok": false, "error": e}),
    };
    match get_or_build_index(&root, false) {
        Ok((idx, _)) => {
            let results = search_index(&idx, query, top_k);
            json!({
                "ok": true,
                "root": idx.root,
                "query": query,
                "count": results.len(),
                "results": results,
            })
        }
        Err(e) => json!({"ok": false, "error": e}),
    }
}

pub fn handle_edit_request(payload: &Value, dry_run: bool) -> Value {
    let extra_root = payload.get("root").and_then(|v| v.as_str());
    let roots = approved_roots_from_pins(extra_root);
    let edits: Vec<EditSpec> = match payload.get("edits") {
        Some(v) => match serde_json::from_value(v.clone()) {
            Ok(list) => list,
            Err(e) => return json!({"ok": false, "error": format!("Invalid edits array: {e}")}),
        },
        None => return json!({"ok": false, "error": "edits array is required."}),
    };
    match apply_checked_edits(&edits, &roots, dry_run) {
        Ok(v) => v,
        Err(e) => json!({"ok": false, "error": e}),
    }
}

pub fn handle_revert_request(payload: &Value) -> Value {
    let extra_root = payload.get("root").and_then(|v| v.as_str());
    let roots = approved_roots_from_pins(extra_root);
    let cid = payload
        .get("checkpoint_id")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    match revert_checkpoint(cid, &roots) {
        Ok(v) => v,
        Err(e) => json!({"ok": false, "error": e}),
    }
}

pub fn handle_exec_request(payload: &Value) -> Value {
    let cmd = payload
        .get("command")
        .or_else(|| payload.get("cmd"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let cwd_opt = payload
        .get("cwd")
        .or_else(|| payload.get("root"))
        .and_then(|v| v.as_str());
    let timeout = payload
        .get("timeout_secs")
        .and_then(|v| v.as_u64())
        .unwrap_or(DEFAULT_EXEC_TIMEOUT_SECS);
    let approved = payload
        .get("approved")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let cwd = match resolve_target_root(cwd_opt) {
        Ok(r) => r,
        Err(e) => return json!({"ok": false, "error": e}),
    };
    let roots = approved_roots_from_pins(cwd_opt);
    exec_workspace_command(cmd, &cwd, &roots, timeout, approved)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_temp_dir(label: &str) -> PathBuf {
        let base = env::temp_dir().join(format!(
            "arch_ws_test_{}_{}_{}",
            label,
            std::process::id(),
            next_checkpoint_id()
        ));
        fs::create_dir_all(&base).expect("create temp test dir");
        base
    }

    #[test]
    fn test_canonicalize_rejects_traversal_escape_and_sensitive() {
        let root = make_temp_dir("canon");
        let outside = make_temp_dir("outside");
        let inside_file = root.join("src").join("lib.rs");
        fs::create_dir_all(inside_file.parent().unwrap()).unwrap();
        fs::write(&inside_file, "pub fn ok() {}").unwrap();
        let outside_file = outside.join("secret.txt");
        fs::write(&outside_file, "nope").unwrap();

        let roots = vec![root.clone()];

        // Valid inside file
        assert!(canonicalize_within_roots(&inside_file, &roots).is_ok());
        // Valid new file inside root
        assert!(canonicalize_within_roots(&root.join("src").join("new_file.rs"), &roots).is_ok());

        // Reject `..` traversal
        let traversal = root.join("src").join("..").join("..").join("outside.txt");
        assert!(canonicalize_within_roots(&traversal, &roots).is_err());

        // Reject outside root
        assert!(canonicalize_within_roots(&outside_file, &roots).is_err());

        // Reject sensitive files even inside root
        assert!(canonicalize_within_roots(&root.join(".env"), &roots).is_err());
        assert!(canonicalize_within_roots(&root.join(".env.local"), &roots).is_err());
        assert!(canonicalize_within_roots(&root.join("tls.pem"), &roots).is_err());
        assert!(canonicalize_within_roots(&root.join("private.key"), &roots).is_err());
        assert!(canonicalize_within_roots(&root.join(".ssh").join("id_rsa"), &roots).is_err());
        assert!(is_sensitive_path(Path::new(r"C:\Windows\System32\cmd.exe")));
        assert!(is_sensitive_path(Path::new(
            r"C:\Users\alice\AppData\Local\Google\Chrome\User Data\Default\Login Data"
        )));

        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&outside);
    }

    #[test]
    fn test_incremental_index_respects_gitignore_secrets_and_skips_unchanged() {
        let root = make_temp_dir("index");
        fs::write(root.join(".gitignore"), "ignored_dir/\n*.log\n").unwrap();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir_all(root.join("ignored_dir")).unwrap();
        fs::create_dir_all(root.join("node_modules").join("pkg")).unwrap();

        fs::write(
            root.join("src").join("math.rs"),
            "pub fn add_numbers(a: i32, b: i32) -> i32 { a + b }\npub struct Calc;\n",
        )
        .unwrap();
        fs::write(
            root.join("src").join("app.ts"),
            "export function greetUser(name: string) { return 'hi ' + name; }\nexport class AppService {}\n",
        )
        .unwrap();
        fs::write(
            root.join("src").join("helper.py"),
            "def compute_total(items):\n    return sum(items)\nclass Runner:\n    pass\n",
        )
        .unwrap();
        // Should be excluded
        fs::write(root.join("ignored_dir").join("skip.rs"), "fn nope() {}").unwrap();
        fs::write(root.join("debug.log"), "some log line").unwrap();
        fs::write(root.join(".env"), "OPENAI_API_KEY=sk-1234567890abcdef").unwrap();
        fs::write(root.join("cert.pem"), "-----BEGIN PRIVATE KEY-----").unwrap();
        fs::write(root.join("node_modules").join("pkg").join("index.js"), "function x(){}").unwrap();

        // First index
        let (idx1, sum1) = index_project_incremental(&root, None, false).unwrap();
        assert!(idx1.files.contains_key("src/math.rs"));
        assert!(idx1.files.contains_key("src/app.ts"));
        assert!(idx1.files.contains_key("src/helper.py"));
        assert!(!idx1.files.contains_key("ignored_dir/skip.rs"));
        assert!(!idx1.files.contains_key("debug.log"));
        assert!(!idx1.files.contains_key(".env"));
        assert!(!idx1.files.contains_key("cert.pem"));
        assert!(!idx1.files.contains_key("node_modules/pkg/index.js"));
        assert_eq!(sum1.skipped_unchanged, 0);
        assert!(sum1.total_symbols >= 6);

        // Incremental re-index with no modifications -> all files skipped
        let (idx2, sum2) = index_project_incremental(&root, Some(idx1), false).unwrap();
        assert_eq!(sum2.indexed_updated, 0);
        assert_eq!(sum2.skipped_unchanged, sum2.total_files);

        // Search BM25 should rank src/math.rs first for "add_numbers"
        let hits = search_index(&idx2, "add_numbers", 5);
        assert!(!hits.is_empty());
        assert_eq!(hits[0]["path"].as_str().unwrap(), "src/math.rs");

        // Modify one file -> only 1 updated, rest skipped
        fs::write(
            root.join("src").join("math.rs"),
            "pub fn add_numbers(a: i32, b: i32) -> i32 { a + b + 1 }\n",
        )
        .unwrap();
        let (_idx3, sum3) = index_project_incremental(&root, Some(idx2), false).unwrap();
        assert_eq!(sum3.indexed_updated, 1);
        assert_eq!(sum3.skipped_unchanged, sum3.total_files - 1);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_hash_checked_edits_stale_rejection_and_atomic_revert() {
        let root = make_temp_dir("edits");
        let f1 = root.join("a.txt");
        let f2 = root.join("b.txt");
        fs::write(&f1, "line1\nline2\n").unwrap();
        let h1 = sha256_hex(b"line1\nline2\n");
        let roots = vec![root.clone()];

        // Stale hash must be rejected without modifying disk
        let stale = apply_checked_edits(
            &[EditSpec {
                path: f1.to_string_lossy().to_string(),
                expected_sha256: Some("0000deadbeef".into()),
                new_content: "changed\n".into(),
            }],
            &roots,
            false,
        );
        assert!(stale.is_err());
        assert_eq!(fs::read_to_string(&f1).unwrap(), "line1\nline2\n");

        // Dry-run diff succeeds without writing
        let dry = apply_checked_edits(
            &[
                EditSpec {
                    path: f1.to_string_lossy().to_string(),
                    expected_sha256: Some(h1.clone()),
                    new_content: "line1\nline2_updated\n".into(),
                },
                EditSpec {
                    path: f2.to_string_lossy().to_string(),
                    expected_sha256: None,
                    new_content: "brand new\n".into(),
                },
            ],
            &roots,
            true,
        )
        .unwrap();
        assert_eq!(dry["dry_run"], true);
        assert!(dry["diffs"][0]["diff"].as_str().unwrap().contains("+line2_updated"));
        assert!(!f2.exists());

        // Atomic apply creates checkpoint and writes both files
        let applied = apply_checked_edits(
            &[
                EditSpec {
                    path: f1.to_string_lossy().to_string(),
                    expected_sha256: Some(h1),
                    new_content: "line1\nline2_updated\n".into(),
                },
                EditSpec {
                    path: f2.to_string_lossy().to_string(),
                    expected_sha256: None,
                    new_content: "brand new\n".into(),
                },
            ],
            &roots,
            false,
        )
        .unwrap();
        let cid = applied["checkpoint_id"].as_str().unwrap().to_string();
        assert_eq!(fs::read_to_string(&f1).unwrap(), "line1\nline2_updated\n");
        assert_eq!(fs::read_to_string(&f2).unwrap(), "brand new\n");

        // Revert restores f1 and deletes newly created f2
        let reverted = revert_checkpoint(&cid, &roots).unwrap();
        assert_eq!(reverted["ok"], true);
        assert_eq!(fs::read_to_string(&f1).unwrap(), "line1\nline2\n");
        assert!(!f2.exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_secret_scrubbing_and_command_policy() {
        let raw = "Authorization: Bearer supersecrettoken12345\nOPENAI_API_KEY=sk-proj-abc1234567890xyz\npassword=my_secret_pw\n-----BEGIN RSA PRIVATE KEY-----\nabc\n-----END RSA PRIVATE KEY-----\n";
        let scrubbed = scrub_secrets(raw);
        assert!(!scrubbed.contains("supersecrettoken12345"));
        assert!(!scrubbed.contains("sk-proj-abc1234567890xyz"));
        assert!(!scrubbed.contains("my_secret_pw"));
        assert!(!scrubbed.contains("BEGIN RSA PRIVATE KEY"));

        assert!(matches!(
            check_workspace_command("dir"),
            WorkspaceExecPolicy::Allowed
        ));
        assert!(matches!(
            check_workspace_command("npm install lodash"),
            WorkspaceExecPolicy::NeedsApproval(_)
        ));
        assert!(matches!(
            check_workspace_command("type ..\\..\\Windows\\System32\\drivers\\etc\\hosts"),
            WorkspaceExecPolicy::Blocked(_)
        ));
    }
}
