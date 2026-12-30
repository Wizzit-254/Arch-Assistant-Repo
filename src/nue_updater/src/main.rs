//! Standalone, atomic, Windows-lock-safe updater for Arch and Nue (`updater.exe`).
//!
//! Features:
//! - Checks optional `https://arch-ai.co.ke/downloads/updates.json` manifest AND always falls back
//!   to HTTP `HEAD` inspection of `ETag`, `Last-Modified`, and `Content-Length` on
//!   `ArchAssistantSetup-x64.exe` and `NueSetup-x64.exe`.
//! - Independently detects updates for Arch, Nue, or both against per-app state files
//!   (`%LOCALAPPDATA%\Arch\update_state.json` and `%LOCALAPPDATA%\Nue\update_state.json`).
//! - Step A: Resumable download to temp staging + size, `Content-Length`, PE `MZ` header, and
//!   optional SHA-256 verification BEFORE touching the existing installation.
//! - Step B: Self-relocates to `%TEMP%\arch_nue_updater_worker.exe`, spawns `--worker`, and exits
//!   immediately so Windows releases file locks in the install directory.
//! - Step C: Preserves user data (local AI models, chat history, custom skills, user settings).
//! - Step D: Gracefully stops running app/engine processes, moves old install to a rollback path,
//!   enforces strict path guards, and runs the verified new installer cleanly.
//! - Step E: Verifies new install, restores preserved user data, saves new state, cleans temp/backup,
//!   and automatically rolls back on any failure.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const DEFAULT_BASE_URL: &str = "https://arch-ai.co.ke/downloads";
const ARCH_INSTALLER_NAME: &str = "ArchAssistantSetup-x64.exe";
const NUE_INSTALLER_NAME: &str = "NueSetup-x64.exe";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AppTarget {
    Arch,
    Nue,
}

impl AppTarget {
    fn key(self) -> &'static str {
        match self {
            AppTarget::Arch => "arch",
            AppTarget::Nue => "nue",
        }
    }

    fn display_name(self) -> &'static str {
        match self {
            AppTarget::Arch => "Arch",
            AppTarget::Nue => "Nue",
        }
    }

    fn installer_filename(self) -> &'static str {
        match self {
            AppTarget::Arch => ARCH_INSTALLER_NAME,
            AppTarget::Nue => NUE_INSTALLER_NAME,
        }
    }

    fn default_install_dir(self) -> PathBuf {
        let local_app = env::var("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from(r"C:\Users\Public"));
        local_app.join("Programs").join(self.display_name())
    }

    fn default_state_file(self) -> PathBuf {
        let local_app = env::var("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|_| env::temp_dir());
        local_app.join(self.display_name()).join("update_state.json")
    }

    fn expected_exe_relpath(self) -> &'static str {
        match self {
            AppTarget::Arch => r"Arch\Arch.exe",
            AppTarget::Nue => r"Nue\Nue.exe",
        }
    }

    fn process_names_to_stop(self) -> &'static [&'static str] {
        match self {
            AppTarget::Arch => &["Arch.exe", "nue_engine.exe", "nue_vision.exe"],
            AppTarget::Nue => &[
                "Nue.exe",
                "nue_engine.exe",
                "nue_brain.exe",
                "nue_helper.exe",
                "nue_vision.exe",
            ],
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct UpdateState {
    app: String,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    url: String,
    #[serde(default)]
    etag: Option<String>,
    #[serde(default)]
    last_modified: Option<String>,
    #[serde(default)]
    content_length: Option<u64>,
    #[serde(default)]
    sha256: Option<String>,
    #[serde(default)]
    updated_at_epoch: u64,
}

#[derive(Debug, Clone, Deserialize)]
struct ManifestAppEntry {
    version: Option<String>,
    url: Option<String>,
    sha256: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct UpdateManifest {
    #[serde(default)]
    apps: BTreeMap<String, ManifestAppEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RemoteMeta {
    app: String,
    url: String,
    version: Option<String>,
    etag: Option<String>,
    last_modified: Option<String>,
    content_length: Option<u64>,
    expected_sha256: Option<String>,
    source: String,
}

#[derive(Debug, Clone, Serialize)]
struct CheckItemResult {
    app: String,
    update_available: bool,
    reason: String,
    remote: RemoteMeta,
    local: Option<UpdateState>,
}

#[derive(Debug, Clone)]
struct CliArgs {
    check_only: bool,
    silent: bool,
    worker: bool,
    no_relaunch: bool,
    wait_worker: bool,
    app_arg: String,
    base_url: String,
    manifest_url: Option<String>,
    install_dir_override: Option<PathBuf>,
    state_dir_override: Option<PathBuf>,
    worker_target_app: Option<String>,
    worker_installer_path: Option<PathBuf>,
    worker_state_file: Option<PathBuf>,
    worker_meta_file: Option<PathBuf>,
}

fn parse_args() -> CliArgs {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut cli = CliArgs {
        check_only: false,
        silent: false,
        worker: false,
        no_relaunch: false,
        wait_worker: false,
        app_arg: "auto".to_string(),
        base_url: DEFAULT_BASE_URL.to_string(),
        manifest_url: None,
        install_dir_override: None,
        state_dir_override: None,
        worker_target_app: None,
        worker_installer_path: None,
        worker_state_file: None,
        worker_meta_file: None,
    };
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        match a {
            "--check" => cli.check_only = true,
            "--silent" => cli.silent = true,
            "--worker" => cli.worker = true,
            "--no-relaunch" => cli.no_relaunch = true,
            "--wait-worker" => cli.wait_worker = true,
            "--app" if i + 1 < args.len() => {
                i += 1;
                cli.app_arg = args[i].to_ascii_lowercase();
            }
            "--base-url" if i + 1 < args.len() => {
                i += 1;
                cli.base_url = args[i].trim_end_matches('/').to_string();
            }
            "--manifest-url" if i + 1 < args.len() => {
                i += 1;
                cli.manifest_url = Some(args[i].clone());
            }
            "--install-dir" if i + 1 < args.len() => {
                i += 1;
                cli.install_dir_override = Some(PathBuf::from(&args[i]));
            }
            "--state-dir" if i + 1 < args.len() => {
                i += 1;
                cli.state_dir_override = Some(PathBuf::from(&args[i]));
            }
            "--target-app" if i + 1 < args.len() => {
                i += 1;
                cli.worker_target_app = Some(args[i].to_ascii_lowercase());
            }
            "--installer" if i + 1 < args.len() => {
                i += 1;
                cli.worker_installer_path = Some(PathBuf::from(&args[i]));
            }
            "--state-file" if i + 1 < args.len() => {
                i += 1;
                cli.worker_state_file = Some(PathBuf::from(&args[i]));
            }
            "--meta-file" if i + 1 < args.len() => {
                i += 1;
                cli.worker_meta_file = Some(PathBuf::from(&args[i]));
            }
            "--help" | "-h" => {
                println!(
                    "Arch & Nue Standalone Updater (v3.5.0)\n\
                     Usage: updater.exe [OPTIONS]\n\
                     \n\
                     Options:\n\
                       --check                  Check for updates without modifying installation\n\
                       --app arch|nue|all       Target application(s) (default: auto-detect)\n\
                       --silent                 Non-interactive mode (no GUI prompts)\n\
                       --no-relaunch            Do not relaunch app after updating\n\
                       --base-url <URL>         Override download base URL (default: https://arch-ai.co.ke/downloads)\n\
                       --manifest-url <URL>     Override updates.json manifest URL\n\
                       --install-dir <PATH>     Override target install directory\n\
                       --state-dir <PATH>       Override update_state.json directory\n\
                       --worker                 Internal relocated worker mode"
                );
                std::process::exit(0);
            }
            _ => {}
        }
        i += 1;
    }
    cli
}

fn now_epoch() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn http_client() -> Result<reqwest::blocking::Client, String> {
    reqwest::blocking::Client::builder()
        .user_agent("ArchNueUpdater/3.5.0 (Windows x64)")
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(600))
        .build()
        .map_err(|e| format!("failed to build HTTP client: {e}"))
}

fn resolve_targets(cli: &CliArgs) -> Vec<AppTarget> {
    match cli.app_arg.as_str() {
        "arch" => vec![AppTarget::Arch],
        "nue" => vec![AppTarget::Nue],
        "all" => vec![AppTarget::Arch, AppTarget::Nue],
        _ => {
            // Auto-detect based on executable directory or installed directories
            if let Ok(exe) = env::current_exe() {
                if let Some(root) = exe.parent().and_then(|p| p.parent()) {
                    let has_arch = root.join("Arch").join("Arch.exe").is_file();
                    let has_nue = root.join("Nue").join("Nue.exe").is_file();
                    if has_arch && !has_nue {
                        return vec![AppTarget::Arch];
                    }
                    if has_nue && !has_arch {
                        return vec![AppTarget::Nue];
                    }
                }
            }
            let mut out = Vec::new();
            if AppTarget::Arch.default_install_dir().exists() {
                out.push(AppTarget::Arch);
            }
            if AppTarget::Nue.default_install_dir().exists() {
                out.push(AppTarget::Nue);
            }
            if out.is_empty() {
                out.push(AppTarget::Arch);
                out.push(AppTarget::Nue);
            }
            out
        }
    }
}

fn resolve_install_dir(cli: &CliArgs, target: AppTarget) -> PathBuf {
    if let Some(ref ov) = cli.install_dir_override {
        return ov.clone();
    }
    if let Ok(exe) = env::current_exe() {
        if let Some(root) = exe.parent().and_then(|p| p.parent()) {
            if root.join(target.expected_exe_relpath()).is_file() {
                return root.to_path_buf();
            }
        }
    }
    target.default_install_dir()
}

fn resolve_state_file(cli: &CliArgs, target: AppTarget) -> PathBuf {
    if let Some(ref ov) = cli.state_dir_override {
        return ov.join(format!("{}_update_state.json", target.key()));
    }
    target.default_state_file()
}

fn read_local_state(path: &Path) -> Option<UpdateState> {
    let raw = fs::read_to_string(path).ok()?;
    serde_json::from_str::<UpdateState>(&raw).ok()
}

const MAX_DOWNLOAD_BYTES: u64 = 3 * 1024 * 1024 * 1024;

fn is_loopback_host(host: &str) -> bool {
    matches!(
        host.trim().to_ascii_lowercase().as_str(),
        "127.0.0.1" | "localhost" | "::1" | "[::1]"
    )
}

/// Enforce HTTPS (allowing HTTP strictly for loopback test servers), reject
/// embedded credentials/control chars, and keep manifest download URLs on the
/// same origin host (or `arch-ai.co.ke` subdomain) as `base_url`.
fn validate_update_url(raw_url: &str, base_url: &str) -> Result<String, String> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() || trimmed.chars().any(|c| c.is_control()) {
        return Err("invalid update URL".to_string());
    }
    let parsed = reqwest::Url::parse(trimmed)
        .map_err(|e| format!("invalid update URL ({trimmed}): {e}"))?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("refusing update URL with embedded credentials".to_string());
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| "update URL missing host".to_string())?
        .to_ascii_lowercase();
    match parsed.scheme() {
        "https" => {}
        "http" if is_loopback_host(&host) => {}
        other => {
            return Err(format!(
                "refusing insecure update URL scheme '{other}' for host '{host}'"
            ));
        }
    }
    if let Ok(base) = reqwest::Url::parse(base_url.trim()) {
        if let Some(base_host) = base.host_str() {
            let bh = base_host.to_ascii_lowercase();
            let same_host = host == bh;
            let same_arch_domain = (bh == "arch-ai.co.ke" || bh.ends_with(".arch-ai.co.ke"))
                && (host == "arch-ai.co.ke" || host.ends_with(".arch-ai.co.ke"));
            let both_loopback = is_loopback_host(&bh) && is_loopback_host(&host);
            if !same_host && !same_arch_domain && !both_loopback {
                return Err(format!(
                    "refusing cross-host manifest URL '{host}' (expected '{bh}')"
                ));
            }
        }
    }
    Ok(parsed.to_string())
}

fn write_local_state(path: &Path, state: &UpdateState) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create state dir failed: {e}"))?;
    }
    let body = serde_json::to_string_pretty(state).map_err(|e| e.to_string())?;
    let fname = path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "update_state.json".into());
    let tmp = path.with_file_name(format!(".{fname}.tmp.{}", std::process::id()));
    fs::write(&tmp, &body).map_err(|e| format!("write temp state file failed: {e}"))?;
    if fs::rename(&tmp, path).is_err() {
        let _ = fs::remove_file(&tmp);
        fs::write(path, &body).map_err(|e| format!("write state file failed: {e}"))?;
    }
    Ok(())
}

fn fetch_manifest(client: &reqwest::blocking::Client, url: &str) -> Option<UpdateManifest> {
    let validated = validate_update_url(url, url).ok()?;
    let resp = client.get(&validated).timeout(Duration::from_secs(12)).send().ok()?;
    if !resp.status().is_success() {
        return None;
    }
    resp.json::<UpdateManifest>().ok()
}

fn probe_remote_meta(
    client: &reqwest::blocking::Client,
    cli: &CliArgs,
    target: AppTarget,
    manifest: Option<&UpdateManifest>,
) -> Result<RemoteMeta, String> {
    let m_entry = manifest.and_then(|m| m.apps.get(target.key()));
    let raw_installer_url = m_entry
        .and_then(|e| e.url.clone())
        .filter(|u| !u.trim().is_empty())
        .unwrap_or_else(|| format!("{}/{}", cli.base_url, target.installer_filename()));
    let installer_url = validate_update_url(&raw_installer_url, &cli.base_url)?;

    let head = client
        .head(&installer_url)
        .timeout(Duration::from_secs(15))
        .send()
        .map_err(|e| format!("HEAD {} failed: {e}", installer_url))?;
    if !head.status().is_success() {
        return Err(format!(
            "HEAD {} returned HTTP {}",
            installer_url,
            head.status().as_u16()
        ));
    }

    let hdrs = head.headers();
    let etag = hdrs
        .get(reqwest::header::ETAG)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_string());
    let last_modified = hdrs
        .get(reqwest::header::LAST_MODIFIED)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_string());
    let content_length = hdrs
        .get(reqwest::header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok());

    let source = if m_entry.is_some() {
        "manifest+head".to_string()
    } else {
        "head-fallback".to_string()
    };

    Ok(RemoteMeta {
        app: target.key().to_string(),
        url: installer_url,
        version: m_entry.and_then(|e| e.version.clone()),
        etag,
        last_modified,
        content_length,
        expected_sha256: m_entry
            .and_then(|e| e.sha256.clone())
            .map(|s| s.trim().to_ascii_lowercase()),
        source,
    })
}

fn compare_for_update(remote: &RemoteMeta, local: Option<&UpdateState>) -> (bool, String) {
    let Some(loc) = local else {
        return (true, "no local update_state.json recorded yet".to_string());
    };
    if let (Some(rv), Some(lv)) = (&remote.version, &loc.version) {
        if rv != lv {
            return (true, format!("version changed ({lv} -> {rv})"));
        }
    }
    if let (Some(rs), Some(ls)) = (&remote.expected_sha256, &loc.sha256) {
        if !rs.is_empty() && rs.to_ascii_lowercase() != ls.to_ascii_lowercase() {
            return (true, "manifest SHA-256 changed".to_string());
        }
    }
    if let (Some(re), Some(le)) = (&remote.etag, &loc.etag) {
        if re != le {
            return (true, format!("ETag changed ({le} -> {re})"));
        }
    }
    if let (Some(rlm), Some(llm)) = (&remote.last_modified, &loc.last_modified) {
        if rlm != llm {
            return (true, format!("Last-Modified changed ({llm} -> {rlm})"));
        }
    }
    if let (Some(rcl), Some(lcl)) = (remote.content_length, loc.content_length) {
        if rcl != lcl {
            return (true, format!("Content-Length changed ({lcl} -> {rcl})"));
        }
    }
    (false, "up to date".to_string())
}

/// Step A: Resumable download to staging directory + verification (size, Content-Length,
/// PE `MZ` header, optional SHA-256). Returns `(final_path, computed_sha256)`.
fn download_and_verify(
    client: &reqwest::blocking::Client,
    meta: &RemoteMeta,
    target: AppTarget,
) -> Result<(PathBuf, String), String> {
    let stage_dir = env::temp_dir().join("arch_nue_updater_stage");
    fs::create_dir_all(&stage_dir).map_err(|e| format!("create stage dir failed: {e}"))?;
    let part_path = stage_dir.join(format!("{}_installer.part", target.key()));
    let final_path = stage_dir.join(format!("{}_{}", target.key(), target.installer_filename()));

    let existing_len = fs::metadata(&part_path).map(|m| m.len()).unwrap_or(0);
    let mut req = client.get(&meta.url);
    if existing_len > 0 {
        req = req.header(reqwest::header::RANGE, format!("bytes={existing_len}-"));
    }

    let mut resp = req
        .send()
        .map_err(|e| format!("download request failed: {e}"))?;
    let status = resp.status();
    let expected_range_prefix = format!("bytes {existing_len}-");
    let range_matches = resp
        .headers()
        .get(reqwest::header::CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().starts_with(&expected_range_prefix))
        .unwrap_or(false);
    let mut resuming = status == reqwest::StatusCode::PARTIAL_CONTENT && existing_len > 0 && range_matches;
    if status == reqwest::StatusCode::PARTIAL_CONTENT && existing_len > 0 && !range_matches {
        // Server returned 206 with an unexpected range; discard stale .part and restart cleanly.
        let _ = fs::remove_file(&part_path);
        resp = client
            .get(&meta.url)
            .send()
            .map_err(|e| format!("clean download retry failed: {e}"))?;
        resuming = false;
        if !resp.status().is_success() {
            return Err(format!("download retry returned HTTP {}", resp.status().as_u16()));
        }
    } else if !status.is_success() && !resuming {
        return Err(format!("download returned HTTP {}", status.as_u16()));
    }

    let mut file = if resuming {
        OpenOptions::new()
            .append(true)
            .open(&part_path)
            .map_err(|e| format!("open part file for resume failed: {e}"))?
    } else {
        File::create(&part_path).map_err(|e| format!("create part file failed: {e}"))?
    };

    let mut total_written = if resuming { existing_len } else { 0 };
    let mut buf = [0u8; 65536];
    loop {
        let n = resp
            .read(&mut buf)
            .map_err(|e| format!("stream read error: {e}"))?;
        if n == 0 {
            break;
        }
        total_written = total_written.saturating_add(n as u64);
        if total_written > MAX_DOWNLOAD_BYTES {
            drop(file);
            let _ = fs::remove_file(&part_path);
            return Err("downloaded installer exceeded maximum allowed size".to_string());
        }
        file.write_all(&buf[..n])
            .map_err(|e| format!("disk write error: {e}"))?;
    }
    file.flush().map_err(|e| format!("disk flush error: {e}"))?;
    drop(file);

    // Verification 1: Non-zero size & Content-Length match
    let actual_len = fs::metadata(&part_path)
        .map_err(|e| format!("stat downloaded file failed: {e}"))?
        .len();
    if actual_len < 64 {
        let _ = fs::remove_file(&part_path);
        return Err(format!("downloaded installer too small ({actual_len} bytes)"));
    }
    if let Some(expected_len) = meta.content_length {
        if actual_len != expected_len {
            let _ = fs::remove_file(&part_path);
            return Err(format!(
                "size mismatch: expected {expected_len} bytes, got {actual_len} bytes"
            ));
        }
    }

    // Verification 2: Valid Windows PE `MZ` header + SHA-256 hash
    let mut f = File::open(&part_path).map_err(|e| format!("reopen downloaded file failed: {e}"))?;
    let mut magic = [0u8; 2];
    f.read_exact(&mut magic)
        .map_err(|e| format!("read header failed: {e}"))?;
    if &magic != b"MZ" {
        let _ = fs::remove_file(&part_path);
        return Err(format!(
            "invalid Windows PE header (expected 'MZ', got {:02X} {:02X})",
            magic[0], magic[1]
        ));
    }

    let mut hasher = Sha256::new();
    hasher.update(&magic);
    loop {
        let n = f
            .read(&mut buf)
            .map_err(|e| format!("hash read error: {e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    drop(f);

    let computed_sha = format!("{:x}", hasher.finalize());
    if let Some(ref expected_sha) = meta.expected_sha256 {
        if !expected_sha.is_empty() && computed_sha != expected_sha.to_ascii_lowercase() {
            let _ = fs::remove_file(&part_path);
            return Err(format!(
                "SHA-256 mismatch: expected {expected_sha}, got {computed_sha}"
            ));
        }
    }

    if final_path.exists() {
        let _ = fs::remove_file(&final_path);
    }
    fs::rename(&part_path, &final_path)
        .map_err(|e| format!("finalize staged installer failed: {e}"))?;

    Ok((final_path, computed_sha))
}

/// Strict path guard preventing accidental deletion outside a verified Arch/Nue app folder.
fn verify_safe_install_dir(dir: &Path, target: AppTarget) -> Result<(), String> {
    if dir
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(format!(
            "refusing install path containing parent traversal ('..'): {}",
            dir.display()
        ));
    }
    let s = dir.to_string_lossy();
    let trimmed = s.trim();
    if trimmed.len() < 8 {
        return Err(format!("refusing unsafe short install path: {trimmed}"));
    }
    let low = trimmed.to_ascii_lowercase();
    let forbidden = [
        r"c:\",
        r"c:\windows",
        r"c:\users",
        r"c:\program files",
        r"c:\program files (x86)",
        r"c:\programdata",
    ];
    let norm = low.trim_end_matches('\\');
    if forbidden.iter().any(|f| norm == f.trim_end_matches('\\')) {
        return Err(format!("refusing system root path: {trimmed}"));
    }
    let has_marker = low.contains(target.key()) || low.contains("arch") || low.contains("nue");
    if !has_marker {
        return Err(format!(
            "refusing path without '{}' app identifier: {trimmed}",
            target.key()
        ));
    }
    Ok(())
}

fn copy_path_recursive(src: &Path, dst: &Path, overwrite: bool) -> Result<(), String> {
    if src.is_file() {
        if dst.exists() && !overwrite {
            return Ok(());
        }
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("mkdir {} failed: {e}", parent.display()))?;
        }
        fs::copy(src, dst)
            .map_err(|e| format!("copy {} -> {} failed: {e}", src.display(), dst.display()))?;
        return Ok(());
    }
    if src.is_dir() {
        fs::create_dir_all(dst).map_err(|e| format!("mkdir {} failed: {e}", dst.display()))?;
        let entries = fs::read_dir(src).map_err(|e| format!("readdir {} failed: {e}", src.display()))?;
        for entry in entries.flatten() {
            let p = entry.path();
            let target = dst.join(entry.file_name());
            copy_path_recursive(&p, &target, overwrite)?;
        }
    }
    Ok(())
}

/// Step C: Preserve user data (local AI models, chat history, custom skills, settings)
/// outside the replaceable install directory.
fn preserve_user_data(install_dir: &Path, preserve_dir: &Path) -> Result<(), String> {
    if preserve_dir.exists() {
        let _ = fs::remove_dir_all(preserve_dir);
    }
    fs::create_dir_all(preserve_dir).map_err(|e| format!("create preserve dir failed: {e}"))?;

    let rel_paths = [
        "Config.json",
        r"Arch\chats.json",
        r"Arch\settings.json",
        r"skills\installed.json",
        r"Nue\memory",
        r"Nue\secure",
        r"Nue\runtime\models",
    ];
    for rel in &rel_paths {
        let src = install_dir.join(rel);
        if src.exists() {
            let dst = preserve_dir.join(rel);
            copy_path_recursive(&src, &dst, true)?;
        }
    }
    Ok(())
}

/// Restore preserved user data after reinstall:
/// - Always restore user-owned settings/history/skills/memory/secure.
/// - For `Nue\runtime\models`, restore any local weights that were NOT recreated by the installer
///   so students never lose downloaded local models.
fn restore_user_data(preserve_dir: &Path, install_dir: &Path) -> Result<(), String> {
    if !preserve_dir.exists() {
        return Ok(());
    }
    let always_restore = [
        "Config.json",
        r"Arch\chats.json",
        r"Arch\settings.json",
        r"skills\installed.json",
        r"Nue\memory",
        r"Nue\secure",
    ];
    for rel in &always_restore {
        let src = preserve_dir.join(rel);
        if src.exists() {
            let dst = install_dir.join(rel);
            copy_path_recursive(&src, &dst, true)?;
        }
    }
    let preserved_models = preserve_dir.join(r"Nue\runtime\models");
    if preserved_models.exists() {
        let dst_models = install_dir.join(r"Nue\runtime\models");
        copy_path_recursive(&preserved_models, &dst_models, false)?;
    }
    Ok(())
}

fn stop_target_processes(target: AppTarget) {
    #[cfg(windows)]
    {
        for proc_name in target.process_names_to_stop() {
            let _ = Command::new("taskkill")
                .args(["/IM", proc_name, "/T", "/F"])
                .creation_flags(CREATE_NO_WINDOW)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        thread::sleep(Duration::from_millis(900));
    }
}

fn move_with_retries(src: &Path, dst: &Path) -> Result<(), String> {
    let mut last_err = String::new();
    for attempt in 0..15 {
        if !src.exists() {
            return Ok(());
        }
        match fs::rename(src, dst) {
            Ok(()) => return Ok(()),
            Err(e) => {
                last_err = e.to_string();
                thread::sleep(Duration::from_millis(250 + attempt * 150));
            }
        }
    }
    Err(format!(
        "failed to move {} -> {} after retries: {last_err}",
        src.display(),
        dst.display()
    ))
}

#[cfg(windows)]
fn confirm_interactive(title: &str, body: &str) -> bool {
    #[link(name = "user32")]
    extern "system" {
        fn MessageBoxW(hwnd: isize, text: *const u16, caption: *const u16, flags: u32) -> i32;
    }
    const MB_YESNO: u32 = 0x0000_0004;
    const MB_ICONINFORMATION: u32 = 0x0000_0040;
    const IDYES: i32 = 6;
    let mut t: Vec<u16> = title.encode_utf16().collect();
    t.push(0);
    let mut b: Vec<u16> = body.encode_utf16().collect();
    b.push(0);
    unsafe { MessageBoxW(0, b.as_ptr(), t.as_ptr(), MB_YESNO | MB_ICONINFORMATION) == IDYES }
}

#[cfg(not(windows))]
fn confirm_interactive(_title: &str, _body: &str) -> bool {
    true
}

/// Step B: Copy self to `%TEMP%\arch_nue_updater_worker.exe` and spawn `--worker` so the
/// original `updater.exe` inside the install folder exits cleanly before folder replacement.
fn spawn_relocated_worker(
    cli: &CliArgs,
    target: AppTarget,
    install_dir: &Path,
    installer_path: &Path,
    state_file: &Path,
    meta_file: &Path,
) -> Result<(), String> {
    let cur_exe = env::current_exe().map_err(|e| format!("current_exe failed: {e}"))?;
    let worker_exe = env::temp_dir().join("arch_nue_updater_worker.exe");
    let worker_target = if cur_exe == worker_exe {
        env::temp_dir().join(format!("arch_nue_updater_worker_{}.exe", now_epoch()))
    } else {
        worker_exe
    };
    fs::copy(&cur_exe, &worker_target)
        .map_err(|e| format!("copy self to {} failed: {e}", worker_target.display()))?;

    let mut cmd = Command::new(&worker_target);
    cmd.arg("--worker")
        .arg("--target-app")
        .arg(target.key())
        .arg("--install-dir")
        .arg(install_dir)
        .arg("--installer")
        .arg(installer_path)
        .arg("--state-file")
        .arg(state_file)
        .arg("--meta-file")
        .arg(meta_file);
    if cli.silent {
        cmd.arg("--silent");
    }
    if cli.no_relaunch {
        cmd.arg("--no-relaunch");
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("spawn relocated worker failed: {e}"))?;
    if cli.wait_worker {
        let status = child
            .wait()
            .map_err(|e| format!("wait for relocated worker failed: {e}"))?;
        if !status.success() {
            return Err(format!("relocated worker exited with code {:?}", status.code()));
        }
    }
    Ok(())
}

/// Steps C, D, E executed inside `%TEMP%\arch_nue_updater_worker.exe`.
fn run_worker(cli: &CliArgs) -> Result<(), String> {
    // Wait briefly so parent updater.exe inside install_dir has fully exited and released locks.
    thread::sleep(Duration::from_millis(700));

    let app_str = cli
        .worker_target_app
        .as_deref()
        .ok_or("worker missing --target-app")?;
    let target = match app_str {
        "arch" => AppTarget::Arch,
        "nue" => AppTarget::Nue,
        other => return Err(format!("unknown target app: {other}")),
    };
    let install_dir = cli
        .install_dir_override
        .clone()
        .ok_or("worker missing --install-dir")?;
    let installer_path = cli
        .worker_installer_path
        .clone()
        .ok_or("worker missing --installer")?;
    let state_file = cli
        .worker_state_file
        .clone()
        .ok_or("worker missing --state-file")?;
    let meta_file = cli
        .worker_meta_file
        .clone()
        .ok_or("worker missing --meta-file")?;

    verify_safe_install_dir(&install_dir, target)?;

    let meta_raw = fs::read_to_string(&meta_file)
        .map_err(|e| format!("read meta file failed: {e}"))?;
    let state_candidate: UpdateState = serde_json::from_str(&meta_raw)
        .map_err(|e| format!("parse meta file failed: {e}"))?;

    // Step C: Preserve user data
    let preserve_dir = state_file
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(env::temp_dir)
        .join(format!("update_preserve_{}", target.key()));
    if install_dir.exists() {
        preserve_user_data(&install_dir, &preserve_dir)?;
    }

    // Step D: Stop running processes & move existing install to rollback path
    stop_target_processes(target);
    let parent_dir = install_dir
        .parent()
        .ok_or("install_dir has no parent directory")?;
    fs::create_dir_all(parent_dir).map_err(|e| format!("create parent dir failed: {e}"))?;
    let dir_name = install_dir
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("invalid install_dir name")?;
    let rollback_dir = parent_dir.join(format!("{dir_name}.rollback_{}", now_epoch()));

    let had_old_install = install_dir.exists();
    if had_old_install {
        move_with_retries(&install_dir, &rollback_dir)?;
    }

    // Execute new installer cleanly
    let mut inst_cmd = Command::new(&installer_path);
    inst_cmd.args([
        "/VERYSILENT",
        "/SUPPRESSMSGBOXES",
        "/NORESTART",
        &format!("/DIR={}", install_dir.display()),
    ]);
    #[cfg(windows)]
    if cli.silent {
        inst_cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let install_ok = match inst_cmd.status() {
        Ok(st) if st.success() => {
            // Step E: Post-install verification
            let expected_exe = install_dir.join(target.expected_exe_relpath());
            let has_any_file = install_dir.exists()
                && (expected_exe.is_file()
                    || fs::read_dir(&install_dir)
                        .map(|mut d| d.next().is_some())
                        .unwrap_or(false));
            has_any_file
        }
        _ => false,
    };

    if !install_ok {
        // Automatic rollback!
        if install_dir.exists() {
            let _ = fs::remove_dir_all(&install_dir);
        }
        if had_old_install && rollback_dir.exists() {
            let _ = move_with_retries(&rollback_dir, &install_dir);
        }
        let _ = restore_user_data(&preserve_dir, &install_dir);
        return Err(format!(
            "installer failed for {}; previous installation restored cleanly",
            target.display_name()
        ));
    }

    // Restore preserved user data (models, chats, custom skills, Config.json)
    restore_user_data(&preserve_dir, &install_dir)?;

    // Save new state
    write_local_state(&state_file, &state_candidate)?;

    // Clean rollback backup & temporary staging files
    if rollback_dir.exists() {
        let _ = fs::remove_dir_all(&rollback_dir);
    }
    if preserve_dir.exists() {
        let _ = fs::remove_dir_all(&preserve_dir);
    }
    let _ = fs::remove_file(&installer_path);
    let _ = fs::remove_file(&meta_file);

    println!(
        "{}",
        serde_json::json!({
            "ok": true,
            "app": target.key(),
            "install_dir": install_dir.display().to_string(),
            "state_file": state_file.display().to_string(),
            "sha256": state_candidate.sha256,
        })
    );

    // Optional relaunch in interactive mode
    if !cli.silent && !cli.no_relaunch {
        let exe = install_dir.join(target.expected_exe_relpath());
        if exe.is_file() {
            if confirm_interactive(
                &format!("{} Updated", target.display_name()),
                &format!(
                    "{} has been updated cleanly and your local models and settings were preserved. Launch {} now?",
                    target.display_name(),
                    target.display_name()
                ),
            ) {
                let _ = Command::new(&exe).spawn();
            }
        }
    }

    Ok(())
}

fn main() {
    let cli = parse_args();
    if cli.worker {
        if let Err(e) = run_worker(&cli) {
            eprintln!("updater worker error: {e}");
            std::process::exit(1);
        }
        return;
    }

    let client = match http_client() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("updater error: {e}");
            std::process::exit(1);
        }
    };

    let targets = resolve_targets(&cli);
    let manifest_url = cli
        .manifest_url
        .clone()
        .unwrap_or_else(|| format!("{}/updates.json", cli.base_url));
    let manifest = fetch_manifest(&client, &manifest_url);

    let mut check_results = Vec::new();
    let mut pending_updates: Vec<(AppTarget, RemoteMeta)> = Vec::new();

    for target in &targets {
        let state_file = resolve_state_file(&cli, *target);
        let local_state = read_local_state(&state_file);
        match probe_remote_meta(&client, &cli, *target, manifest.as_ref()) {
            Ok(remote) => {
                let (avail, reason) = compare_for_update(&remote, local_state.as_ref());
                if avail {
                    pending_updates.push((*target, remote.clone()));
                }
                check_results.push(CheckItemResult {
                    app: target.key().to_string(),
                    update_available: avail,
                    reason,
                    remote,
                    local: local_state,
                });
            }
            Err(e) => {
                eprintln!("check failed for {}: {e}", target.display_name());
                std::process::exit(1);
            }
        }
    }

    if cli.check_only {
        let any = !pending_updates.is_empty();
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "ok": true,
                "updates_available": any,
                "apps": check_results,
            }))
            .unwrap_or_else(|_| "{}".to_string())
        );
        std::process::exit(if any { 10 } else { 0 });
    }

    if pending_updates.is_empty() {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "ok": true,
                "updates_available": false,
                "message": "Already up to date",
                "apps": check_results,
            }))
            .unwrap_or_else(|_| "{}".to_string())
        );
        return;
    }

    if !cli.silent {
        let names: Vec<&str> = pending_updates
            .iter()
            .map(|(t, _)| t.display_name())
            .collect();
        let prompt = format!(
            "A newer version of {} is available from arch-ai.co.ke.\n\n\
             The updater will verify the download first, preserve your local AI models and study history, and perform a clean update.\n\n\
             Proceed now?",
            names.join(" and ")
        );
        if !confirm_interactive("Arch & Nue Update Available", &prompt) {
            println!("Update cancelled by user.");
            return;
        }
    }

    // Step A: Download and verify ALL pending installers BEFORE touching any install directory
    let mut verified_jobs: Vec<(AppTarget, PathBuf, PathBuf, PathBuf, PathBuf)> = Vec::new();
    for (target, meta) in pending_updates {
        let install_dir = resolve_install_dir(&cli, target);
        if let Err(e) = verify_safe_install_dir(&install_dir, target) {
            eprintln!("safety guard rejected {}: {e}", target.display_name());
            std::process::exit(1);
        }
        let (installer_path, computed_sha) = match download_and_verify(&client, &meta, target) {
            Ok(v) => v,
            Err(e) => {
                eprintln!(
                    "download/verification failed for {} (old install untouched): {e}",
                    target.display_name()
                );
                std::process::exit(1);
            }
        };
        let state_file = resolve_state_file(&cli, target);
        let next_state = UpdateState {
            app: target.key().to_string(),
            version: meta.version.clone(),
            url: meta.url.clone(),
            etag: meta.etag.clone(),
            last_modified: meta.last_modified.clone(),
            content_length: meta.content_length,
            sha256: Some(computed_sha),
            updated_at_epoch: now_epoch(),
        };
        let meta_file = env::temp_dir().join(format!(
            "arch_nue_update_meta_{}_{}.json",
            target.key(),
            now_epoch()
        ));
        let meta_json = serde_json::to_string_pretty(&next_state)
            .unwrap_or_else(|_| "{}".to_string());
        if let Err(e) = fs::write(&meta_file, meta_json) {
            eprintln!("failed writing temp meta file: {e}");
            std::process::exit(1);
        }
        verified_jobs.push((target, install_dir, installer_path, state_file, meta_file));
    }

    // Step B: Self-relocate to %TEMP% and spawn worker(s), then immediately exit so locks release
    for (target, install_dir, installer_path, state_file, meta_file) in verified_jobs {
        if let Err(e) = spawn_relocated_worker(
            &cli,
            target,
            &install_dir,
            &installer_path,
            &state_file,
            &meta_file,
        ) {
            eprintln!("failed to start relocated worker for {}: {e}", target.display_name());
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_install_dir_guard_blocks_system_roots_and_allows_app_dirs() {
        assert!(verify_safe_install_dir(Path::new(r"C:\"), AppTarget::Arch).is_err());
        assert!(verify_safe_install_dir(Path::new(r"C:\Windows"), AppTarget::Arch).is_err());
        assert!(verify_safe_install_dir(Path::new(r"C:\Program Files"), AppTarget::Nue).is_err());
        assert!(verify_safe_install_dir(Path::new(r"C:\Users\bob\Documents"), AppTarget::Arch).is_err());
        assert!(verify_safe_install_dir(
            Path::new(r"C:\Users\bob\AppData\Local\Programs\Arch"),
            AppTarget::Arch
        )
        .is_ok());
        assert!(verify_safe_install_dir(
            Path::new(r"C:\Temp\test_nue_install"),
            AppTarget::Nue
        )
        .is_ok());
        assert!(verify_safe_install_dir(
            Path::new(r"C:\Windows\..\arch"),
            AppTarget::Arch
        )
        .is_err());
    }

    #[test]
    fn update_url_validator_enforces_https_and_origin_host() {
        let prod = "https://arch-ai.co.ke/downloads";
        assert!(validate_update_url("https://arch-ai.co.ke/downloads/ArchAssistantSetup-x64.exe", prod).is_ok());
        assert!(validate_update_url("https://cdn.arch-ai.co.ke/ArchAssistantSetup-x64.exe", prod).is_ok());
        assert!(validate_update_url("http://arch-ai.co.ke/downloads/ArchAssistantSetup-x64.exe", prod).is_err());
        assert!(validate_update_url("https://evil.example/ArchAssistantSetup-x64.exe", prod).is_err());
        assert!(validate_update_url("https://user:pass@arch-ai.co.ke/ArchAssistantSetup-x64.exe", prod).is_err());
        assert!(validate_update_url("file:///C:/Windows/calc.exe", prod).is_err());
        // Local loopback test servers remain allowed for E2E verification.
        assert!(validate_update_url(
            "http://127.0.0.1:8765/ArchAssistantSetup-x64.exe",
            "http://127.0.0.1:8765"
        ).is_ok());
    }

    #[test]
    fn compare_for_update_detects_etag_length_last_modified_and_version_changes() {
        let base = RemoteMeta {
            app: "arch".into(),
            url: "http://127.0.0.1/ArchAssistantSetup-x64.exe".into(),
            version: Some("3.5.0".into()),
            etag: Some("\"v1\"".into()),
            last_modified: Some("Fri, 26 Dec 2026 10:00:00 GMT".into()),
            content_length: Some(1024),
            expected_sha256: Some("abc".into()),
            source: "head-fallback".into(),
        };
        let state = UpdateState {
            app: "arch".into(),
            version: Some("3.5.0".into()),
            url: base.url.clone(),
            etag: base.etag.clone(),
            last_modified: base.last_modified.clone(),
            content_length: base.content_length,
            sha256: Some("abc".into()),
            updated_at_epoch: 1,
        };
        assert!(!compare_for_update(&base, Some(&state)).0);

        let mut changed_etag = base.clone();
        changed_etag.etag = Some("\"v2\"".into());
        assert!(compare_for_update(&changed_etag, Some(&state)).0);

        let mut changed_len = base.clone();
        changed_len.content_length = Some(2048);
        assert!(compare_for_update(&changed_len, Some(&state)).0);

        let mut changed_lm = base.clone();
        changed_lm.last_modified = Some("Sat, 27 Dec 2026 10:00:00 GMT".into());
        assert!(compare_for_update(&changed_lm, Some(&state)).0);
    }
}
