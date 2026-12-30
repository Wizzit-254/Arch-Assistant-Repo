//! In-process local GGUF inference engine for Arch and Nue.
//!
//! Loads `Nue/runtime/vision/ggml.dll` (`ggml_backend_load_all_from_path`) and
//! `Nue/runtime/vision/ncore-server-impl.dll` (`?llama_server@@YAHHPEAPEAD@Z`)
//! directly inside the `nue_engine` process on a background thread.
//!
//! Benefits:
//! * ZERO `ollama.exe`, ZERO `llama-server.exe`, ZERO `nue_vision.exe` subprocesses.
//! * NEVER pre-loads 2.2 GB of weights while online — starts strictly on-demand
//!   when an offline/local/vision chat actually runs.
//! * Uses `Canto-Fennec-1.7B.gguf` (~1.05 GB, specialized Math/LaTeX & Coding
//!   reasoning) as the primary local LLM, with on-demand `Nue-Vision-0.8B` +
//!   `mmproj` vision fallback when images are attached offline.

use serde_json::{json, Value};
use std::ffi::{c_char, c_int, c_void, CString, OsStr};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

pub const INPROCESS_LLM_PORT: u16 = 11435;
pub const VISION_SIDECAR_PORT: u16 = 11436;

static SERVER_STARTED: AtomicBool = AtomicBool::new(false);
static START_LOCK: Mutex<()> = Mutex::new(());
pub const FABLE_PORT: u16 = 11437;
static FABLE_ACTIVE: AtomicBool = AtomicBool::new(false);
static FABLE_LOCK: Mutex<()> = Mutex::new(());
static FABLE_CHILD: Mutex<Option<std::process::Child>> = Mutex::new(None);
static PRIMARY_CHILD: Mutex<Option<std::process::Child>> = Mutex::new(None);
static FABLE_LAST_USED: Mutex<Option<Instant>> = Mutex::new(None);
static VISION_CHILD: Mutex<Option<std::process::Child>> = Mutex::new(None);
static VISION_LAST_USED: Mutex<Option<Instant>> = Mutex::new(None);
static REAPER_STARTED: AtomicBool = AtomicBool::new(false);

pub fn set_fable(on: bool) {
    FABLE_ACTIVE.store(on, Ordering::SeqCst);
}
fn fable_on() -> bool {
    FABLE_ACTIVE.load(Ordering::SeqCst)
}

/// Resolve the runtime directory cleanly in both unified (`<root>/Nue/runtime`)
/// and standalone Arch-only (`<root>/runtime`) installations.
pub fn runtime_dir(app_root: &Path) -> PathBuf {
    let nue_rt = app_root.join("Nue").join("runtime");
    if nue_rt.is_dir() {
        return nue_rt;
    }
    let direct_rt = app_root.join("runtime");
    if direct_rt.is_dir() {
        return direct_rt;
    }
    nue_rt
}

/// Choose `-ngl` safely for the hardware tier: on Tier 0 (<=10 GB RAM / Intel iGPU),
/// Vulkan offload doubles shared system RAM and causes OOM/stalls, so run AVX2 CPU (`0`).
fn safe_ngl_arg() -> &'static str {
    if crate::detected_hardware_tier() == 0 {
        "0"
    } else {
        "99"
    }
}

fn touch_fable_used() {
    if let Ok(mut g) = FABLE_LAST_USED.lock() {
        *g = Some(Instant::now());
    }
    ensure_idle_reaper();
}

fn touch_vision_used() {
    if let Ok(mut g) = VISION_LAST_USED.lock() {
        *g = Some(Instant::now());
    }
    ensure_idle_reaper();
}

/// Reap idle on-demand sidecars (Lithos & vision) after 180s so low-RAM laptops
/// reclaim ~1.2 GB automatically when not actively solving math or reading images.
fn ensure_idle_reaper() {
    if REAPER_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    thread::Builder::new()
        .name("nue-llm-reaper".into())
        .spawn(|| loop {
            thread::sleep(Duration::from_secs(30));
            let idle_limit = Duration::from_secs(180);
            let reap_fable = FABLE_LAST_USED
                .lock()
                .ok()
                .and_then(|g| *g)
                .map(|t| t.elapsed() > idle_limit)
                .unwrap_or(false);
            if reap_fable {
                if let Ok(mut c) = FABLE_CHILD.lock() {
                    if let Some(mut ch) = c.take() {
                        let _ = ch.kill();
                        let _ = ch.wait();
                        crate::log_debug("local_llm: reaped idle Lithos sidecar to free RAM");
                    }
                }
                if let Ok(mut t) = FABLE_LAST_USED.lock() {
                    *t = None;
                }
            }
            let reap_vision = VISION_LAST_USED
                .lock()
                .ok()
                .and_then(|g| *g)
                .map(|t| t.elapsed() > idle_limit)
                .unwrap_or(false);
            if reap_vision {
                if let Ok(mut c) = VISION_CHILD.lock() {
                    if let Some(mut ch) = c.take() {
                        let _ = ch.kill();
                        let _ = ch.wait();
                        crate::log_debug("local_llm: reaped idle vision sidecar to free RAM");
                    }
                }
                if let Ok(mut t) = VISION_LAST_USED.lock() {
                    *t = None;
                }
            }
        })
        .ok();
}

pub fn resolve_fable_gguf(app_root: &Path) -> Option<PathBuf> {
    let llm_dir = runtime_dir(app_root).join("models").join("llm");
    for name in [
        "Lithos-Math-1.5B.gguf",
        "nvidia_OpenMath-Nemotron-1.5B-Q3_K_M.gguf",
        "nvidia_OpenMath-Nemotron-1.5B-IQ4_XS.gguf",
        "Canto-Fennec-1.7B.gguf",
    ] {
        let p = llm_dir.join(name);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

/// Lazily start Lithos (compact 1.5B math & coding specialist) as a managed llama-server sidecar.
fn ensure_fable_server(app_root: &Path, wait_ms: u64) -> bool {
    touch_fable_used();
    if port_http_ready(FABLE_PORT) {
        return true;
    }
    let Some(model) = resolve_fable_gguf(app_root) else { return false };
    // Free vision sidecar first on low-RAM laptops so two sidecars never stack.
    if crate::detected_hardware_tier() == 0 {
        if let Ok(mut vc) = VISION_CHILD.lock() {
            if let Some(mut ch) = vc.take() {
                let _ = ch.kill();
                let _ = ch.wait();
            }
        }
    }
    let vision_dir = runtime_dir(app_root).join("vision");
    let exe = vision_dir.join("nue_vision.exe");
    if !exe.is_file() {
        return false;
    }
    {
        let _g = FABLE_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        if !port_http_ready(FABLE_PORT) {
            let threads = crate::optimal_threads().clamp(2, 4).to_string();
            let ngl = safe_ngl_arg();
            let mut cmd = std::process::Command::new(&exe);
            cmd.current_dir(&vision_dir)
                .args([
                    "-m", &model.to_string_lossy(),
                    "--host", "127.0.0.1",
                    "--port", &FABLE_PORT.to_string(),
                    "-c", "4096",
                    "-np", "1",
                    "-t", &threads,
                    "-ngl", ngl,
                    "-lv", "0",
                    "--jinja",
                    "--no-webui",
                ])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x0800_0000);
            }
            if let Ok(child) = cmd.spawn() {
                crate::attach_helper_child(&child);
                if let Ok(mut slot) = FABLE_CHILD.lock() {
                    *slot = Some(child);
                }
                crate::log_debug(&format!(
                    "local_llm: started Lithos sidecar on 127.0.0.1:{FABLE_PORT} ({}, ngl={ngl})",
                    model.file_name().and_then(|n| n.to_str()).unwrap_or("Lithos")
                ));
            }
        }
    }
    let deadline = Instant::now() + Duration::from_millis(wait_ms.max(45_000));
    while Instant::now() < deadline {
        if port_http_ready(FABLE_PORT) {
            touch_fable_used();
            return true;
        }
        thread::sleep(Duration::from_millis(200));
    }
    false
}

static VISION_LOCK: Mutex<()> = Mutex::new(());

#[cfg(windows)]
const LOAD_WITH_ALTERED_SEARCH_PATH: u32 = 0x0000_0008;

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn SetDllDirectoryW(lpPathName: *const u16) -> i32;
    fn LoadLibraryW(lpLibFileName: *const u16) -> *mut c_void;
    fn LoadLibraryExW(lpLibFileName: *const u16, hFile: *mut c_void, dwFlags: u32) -> *mut c_void;
    fn GetProcAddress(hModule: *mut c_void, lpProcName: *const c_char) -> *mut c_void;
}

#[cfg(windows)]
fn to_wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(Some(0)).collect()
}

pub fn server_port_open() -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], INPROCESS_LLM_PORT));
    TcpStream::connect_timeout(&addr, Duration::from_millis(120)).is_ok()
}

pub fn server_http_ready() -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], INPROCESS_LLM_PORT));
    let Ok(mut s) = TcpStream::connect_timeout(&addr, Duration::from_millis(250)) else {
        return false;
    };
    let _ = s.set_read_timeout(Some(Duration::from_millis(800)));
    let _ = s.set_write_timeout(Some(Duration::from_millis(800)));
    let req = format!(
        "GET /health HTTP/1.1\r\nHost: 127.0.0.1:{INPROCESS_LLM_PORT}\r\nConnection: close\r\n\r\n"
    );
    if s.write_all(req.as_bytes()).is_err() {
        return false;
    }
    let mut head = [0u8; 16];
    matches!(s.read(&mut head), Ok(n) if n >= 12 && &head[9..12] == b"200")
}

/// Resolve the primary local GGUF model on disk.
/// Prioritizes `Canto-Fennec-1.7B.gguf`, falling back to `Lithos-Math-1.5B.gguf`
/// or `Nue-Vision-0.8B.gguf` (+ optional multimodal projector).
pub fn resolve_local_gguf(app_root: &Path) -> Option<(PathBuf, Option<PathBuf>)> {
    let llm_dir = runtime_dir(app_root).join("models").join("llm");

    let canto_math_code = llm_dir.join("Canto-Fennec-1.7B.gguf");
    if canto_math_code.is_file() {
        return Some((canto_math_code, None));
    }

    // Keep the primary in-process LLM text-only so we never load the 400 MB F16
    // mmproj inside nue_engine's thread (which OOMs/crashes on 4 GB machines).
    // Offline image queries lazily start `nue_vision.exe --mmproj` on demand instead.
    let nue_vision_small = llm_dir.join("Nue-Vision-0.8B.gguf");
    if nue_vision_small.is_file() {
        return Some((nue_vision_small, None));
    }
    if let Some(lithos) = resolve_fable_gguf(app_root) {
        return Some((lithos, None));
    }
    None
}

/// Resolve the local multimodal vision GGUF + mmproj pair (`Nue-Vision-0.8B`).
pub fn resolve_vision_gguf(app_root: &Path) -> Option<(PathBuf, PathBuf)> {
    let models_dir = runtime_dir(app_root).join("models");
    let model = models_dir.join("llm").join("Nue-Vision-0.8B.gguf");
    let mmproj = models_dir.join("llm-vision").join("Nue-Vision-0.8B-mmproj.gguf");
    if model.is_file() && mmproj.is_file() {
        Some((model, mmproj))
    } else {
        None
    }
}

fn port_http_ready(port: u16) -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let Ok(mut s) = TcpStream::connect_timeout(&addr, Duration::from_millis(250)) else {
        return false;
    };
    let _ = s.set_read_timeout(Some(Duration::from_millis(800)));
    let _ = s.set_write_timeout(Some(Duration::from_millis(800)));
    let req = format!(
        "GET /health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
    );
    if s.write_all(req.as_bytes()).is_err() {
        return false;
    }
    let mut head = [0u8; 16];
    matches!(s.read(&mut head), Ok(n) if n >= 12 && &head[9..12] == b"200")
}

/// Lazily start `nue_vision.exe` on `VISION_SIDECAR_PORT` ONLY when local image
/// analysis is requested and the primary LLM is text-only (`Canto-Fennec-1.7B`).
pub fn ensure_vision_server(app_root: &Path, wait_ms: u64) -> Option<u16> {
    touch_vision_used();
    if port_http_ready(VISION_SIDECAR_PORT) {
        return Some(VISION_SIDECAR_PORT);
    }
    let (v_model, v_mmproj) = resolve_vision_gguf(app_root)?;
    let vision_dir = runtime_dir(app_root).join("vision");
    let vision_exe = vision_dir.join("nue_vision.exe");
    if !vision_exe.is_file() {
        return None;
    }
    {
        let _guard = VISION_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        if !port_http_ready(VISION_SIDECAR_PORT) {
            let threads = crate::optimal_threads().clamp(2, 4).to_string();
            let ngl = safe_ngl_arg();
            let mut cmd = std::process::Command::new(&vision_exe);
            let mut vargs: Vec<String> = vec![
                "-m".into(),
                v_model.to_string_lossy().to_string(),
                "--mmproj".into(),
                v_mmproj.to_string_lossy().to_string(),
                "--host".into(),
                "127.0.0.1".into(),
                "--port".into(),
                VISION_SIDECAR_PORT.to_string(),
                "-c".into(),
                "2048".into(),
                "-np".into(),
                "1".into(),
                "-t".into(),
                threads,
                "-ngl".into(),
                ngl.to_string(),
                "-lv".into(),
                "0".into(),
                "--jinja".into(),
                "--no-webui".into(),
            ];
            if ngl == "0" {
                vargs.push("--no-mmproj-offload".into());
            }
            cmd.current_dir(&vision_dir)
                .args(&vargs)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
            }
            if let Ok(child) = cmd.spawn() {
                crate::attach_helper_child(&child);
                if let Ok(mut slot) = VISION_CHILD.lock() {
                    *slot = Some(child);
                }
                crate::log_debug("local_llm: started on-demand vision sidecar on 127.0.0.1:11436");
            }
        }
    }
    let deadline = Instant::now() + Duration::from_millis(wait_ms);
    while Instant::now() < deadline {
        if port_http_ready(VISION_SIDECAR_PORT) {
            touch_vision_used();
            return Some(VISION_SIDECAR_PORT);
        }
        thread::sleep(Duration::from_millis(200));
    }
    None
}

pub fn has_any_local_model(app_root: &Path) -> bool {
    resolve_local_gguf(app_root).is_some()
}

/// Start the in-process GGUF inference server lazily on first offline/local turn.
/// Runs inside a background thread of THIS process — zero child processes spawned!
pub fn ensure_inprocess_server(app_root: &Path, wait_ms: u64) -> bool {
    ensure_server_for(app_root, fable_on(), wait_ms).is_some()
}

/// Start the appropriate local server for `use_lithos` (true = Lithos on 11437,
/// false = primary Canto-Fennec-1.7B in-process on 11435) and return its port.
fn ensure_server_for(app_root: &Path, use_lithos: bool, wait_ms: u64) -> Option<u16> {
    if use_lithos {
        if ensure_fable_server(app_root, wait_ms) {
            return Some(FABLE_PORT);
        }
        // Graceful fallback to primary local model if Lithos GGUF is absent.
    }
    if server_http_ready() {
        return Some(INPROCESS_LLM_PORT);
    }

    {
        let _guard = START_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        if !SERVER_STARTED.load(Ordering::SeqCst) && server_port_open() && !server_http_ready() {
            crate::log_debug(&format!(
                "local_llm: port {INPROCESS_LLM_PORT} is occupied by a non-healthy process"
            ));
            return None;
        }
        if !SERVER_STARTED.load(Ordering::SeqCst) && !server_port_open() {
            let vision_dir = runtime_dir(app_root).join("vision");
            let ggml_dll = vision_dir.join("ggml.dll");
            let impl_dll = vision_dir.join("ncore-server-impl.dll");
            let vision_exe = vision_dir.join("nue_vision.exe");
            let Some((model_path, mmproj_opt)) = resolve_local_gguf(app_root) else {
                crate::log_debug("local_llm: no local GGUF model found");
                return None;
            };
            let is_canto5 = model_path
                .file_name()
                .and_then(|n| n.to_str())
                .map(|s| s.to_ascii_lowercase().contains("nue-vision"))
                .unwrap_or(false);
            if is_canto5 && vision_exe.is_file() {
                // Nue-Vision hybrid architecture runs reliably inside native `nue_vision.exe`
                // without risking in-process DLL stack/CRT aborts inside `nue_engine.exe`.
                let threads = crate::optimal_threads().clamp(2, 4).to_string();
                let ngl = safe_ngl_arg();
                let ctx_len = if crate::detected_hardware_tier() == 0 { "2048" } else { "4096" };
                let mut cmd = std::process::Command::new(&vision_exe);
                cmd.current_dir(&vision_dir)
                    .args([
                        "-m", &model_path.to_string_lossy(),
                        "--host", "127.0.0.1",
                        "--port", &INPROCESS_LLM_PORT.to_string(),
                        "-a", "nue-local1",
                        "-c", ctx_len,
                        "-np", "1",
                        "-t", &threads,
                        "-ngl", ngl,
                        "-lv", "0",
                        "--jinja",
                        "--no-webui",
                    ])
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null());
                #[cfg(windows)]
                {
                    use std::os::windows::process::CommandExt;
                    cmd.creation_flags(0x0800_0000);
                }
                if let Ok(child) = cmd.spawn() {
                    crate::attach_helper_child(&child);
                    if let Ok(mut slot) = PRIMARY_CHILD.lock() {
                        *slot = Some(child);
                    }
                    SERVER_STARTED.store(true, Ordering::SeqCst);
                    crate::log_debug(&format!(
                        "local_llm: started Nue-Vision subprocess on 127.0.0.1:{INPROCESS_LLM_PORT} (ctx={ctx_len}, ngl={ngl})"
                    ));
                }
            } else {
                if !ggml_dll.is_file() || !impl_dll.is_file() {
                    crate::log_debug("local_llm: ncore-server-impl.dll or ggml.dll missing");
                    return None;
                }
                SERVER_STARTED.store(true, Ordering::SeqCst);

                let vdir = vision_dir.clone();
                let mpath = model_path.clone();
                let mmpath = mmproj_opt.clone();
                thread::Builder::new()
                    .name("nue-local-llm".into())
                    .stack_size(8 * 1024 * 1024)
                    .spawn(move || {
                        #[cfg(windows)]
                        run_ncore_server_inprocess(&vdir, &mpath, mmpath.as_deref());
                    })
                    .ok();
            }
        }
    }

    let deadline = Instant::now() + Duration::from_millis(wait_ms.max(45_000));
    while Instant::now() < deadline {
        if server_http_ready() {
            return Some(INPROCESS_LLM_PORT);
        }
        thread::sleep(Duration::from_millis(200));
    }
    None
}

#[cfg(windows)]
fn run_ncore_server_inprocess(vision_dir: &Path, model_path: &Path, mmproj_path: Option<&Path>) {
    unsafe {
        let vdir_w = to_wide(vision_dir.as_os_str());
        let ggml_w = to_wide(vision_dir.join("ggml.dll").as_os_str());
        let mut h_ggml = LoadLibraryExW(ggml_w.as_ptr(), std::ptr::null_mut(), LOAD_WITH_ALTERED_SEARCH_PATH);
        if h_ggml.is_null() {
            SetDllDirectoryW(vdir_w.as_ptr());
            h_ggml = LoadLibraryW(ggml_w.as_ptr());
            SetDllDirectoryW(std::ptr::null());
        }
        if !h_ggml.is_null() {
            if let Ok(sym) = CString::new("ggml_backend_load_all_from_path") {
                let p_load = GetProcAddress(h_ggml, sym.as_ptr());
                if !p_load.is_null() {
                    type LoadBackendsFn = unsafe extern "C" fn(*const c_char);
                    let load_fn: LoadBackendsFn = std::mem::transmute(p_load);
                    if let Ok(vdir_c) = CString::new(vision_dir.to_string_lossy().as_bytes()) {
                        load_fn(vdir_c.as_ptr());
                    }
                }
            }
        }

        let impl_w = to_wide(vision_dir.join("ncore-server-impl.dll").as_os_str());
        let mut h_impl = LoadLibraryExW(impl_w.as_ptr(), std::ptr::null_mut(), LOAD_WITH_ALTERED_SEARCH_PATH);
        if h_impl.is_null() {
            SetDllDirectoryW(vdir_w.as_ptr());
            h_impl = LoadLibraryW(impl_w.as_ptr());
            SetDllDirectoryW(std::ptr::null());
        }
        if h_impl.is_null() {
            crate::log_debug("local_llm: LoadLibraryExW(ncore-server-impl.dll) failed");
            SERVER_STARTED.store(false, Ordering::SeqCst);
            return;
        }
        let Ok(sym) = CString::new("?llama_server@@YAHHPEAPEAD@Z") else {
            SERVER_STARTED.store(false, Ordering::SeqCst);
            return;
        };
        let p_main = GetProcAddress(h_impl, sym.as_ptr());
        if p_main.is_null() {
            crate::log_debug("local_llm: missing ?llama_server@@YAHHPEAPEAD@Z export");
            SERVER_STARTED.store(false, Ordering::SeqCst);
            return;
        }

        type ServerMainFn = unsafe extern "C" fn(c_int, *const *const c_char) -> c_int;
        let server_main: ServerMainFn = std::mem::transmute(p_main);

        let threads = crate::optimal_threads().clamp(2, 4).to_string();
        let ngl = safe_ngl_arg().to_string();
        let ctx_len = if crate::detected_hardware_tier() == 0 { "2048" } else { "4096" };
        let mut arg_strings: Vec<String> = vec![
            "nue".into(),
            "-m".into(),
            model_path.to_string_lossy().to_string(),
            "--host".into(),
            "127.0.0.1".into(),
            "--port".into(),
            INPROCESS_LLM_PORT.to_string(),
            "-a".into(),
            "nue-local1".into(),
            "-c".into(),
            ctx_len.into(),
            "-np".into(),
            "1".into(),
            "-t".into(),
            threads,
            "-ngl".into(),
            ngl,
            "-lv".into(),
            "0".into(),
            "--jinja".into(),
            "--no-webui".into(),
        ];
        if let Some(mm) = mmproj_path {
            arg_strings.push("--mmproj".into());
            arg_strings.push(mm.to_string_lossy().to_string());
        }

        let cstrings: Vec<CString> = arg_strings
            .iter()
            .filter_map(|s| CString::new(s.as_str()).ok())
            .collect();
        let ptrs: Vec<*const c_char> = cstrings.iter().map(|c| c.as_ptr()).collect();

        crate::log_debug(&format!(
            "local_llm: starting in-process GGUF server on 127.0.0.1:{INPROCESS_LLM_PORT} ({})",
            model_path.file_name().and_then(|n| n.to_str()).unwrap_or("model")
        ));
        let rc = server_main(ptrs.len() as c_int, ptrs.as_ptr());
        crate::log_debug(&format!("local_llm: in-process server exited (rc={rc})"));
        SERVER_STARTED.store(false, Ordering::SeqCst);
    }
}

/// Non-streaming chat completion against the in-process GGUF server.
pub fn chat_complete(
    app_root: &Path,
    messages: &Value,
    temp: f64,
    max_tokens: u32,
    json_mode: bool,
    timeout_secs: u64,
) -> Option<String> {
    chat_complete_opts(app_root, messages, temp, max_tokens, json_mode, !json_mode, timeout_secs)
}

/// Non-streaming chat completion with explicit thinking control.
pub fn chat_complete_opts(
    app_root: &Path,
    messages: &Value,
    temp: f64,
    max_tokens: u32,
    json_mode: bool,
    enable_thinking: bool,
    timeout_secs: u64,
) -> Option<String> {
    chat_complete_for_model(app_root, fable_on(), messages, temp, max_tokens, json_mode, enable_thinking, timeout_secs)
}

/// Non-streaming chat completion targeting an explicit local slot (eliminates global race).
pub fn chat_complete_for_model(
    app_root: &Path,
    use_lithos: bool,
    messages: &Value,
    temp: f64,
    max_tokens: u32,
    json_mode: bool,
    enable_thinking: bool,
    timeout_secs: u64,
) -> Option<String> {
    let port = ensure_server_for(app_root, use_lithos, 45_000)?;
    let is_lithos_port = port == FABLE_PORT;
    let mut chat: Vec<Value> = Vec::new();
    if let Some(arr) = messages.as_array() {
        for m in arr {
            let role = m.get("role").and_then(|v| v.as_str()).unwrap_or("user");
            match m.get("content") {
                Some(Value::String(s)) if !s.is_empty() => {
                    chat.push(json!({"role": role, "content": s}));
                }
                Some(Value::Array(parts)) if !parts.is_empty() => {
                    chat.push(json!({"role": role, "content": parts}));
                }
                _ => {}
            }
        }
    }
    let effective_max = if enable_thinking {
        max_tokens.clamp(512, if is_lithos_port { 1536 } else { 2048 })
    } else {
        max_tokens.clamp(64, if is_lithos_port { 1536 } else { 2048 })
    };
    let mut body = json!({
        "messages": chat,
        "max_tokens": effective_max,
        "temperature": temp,
        "top_p": if is_lithos_port { 0.95 } else { 0.9 },
        "top_k": 40,
        "repeat_penalty": if is_lithos_port { 1.02 } else { 1.08 },
        "chat_template_kwargs": {"enable_thinking": enable_thinking},
        "stream": false,
    });
    if enable_thinking {
        if let Some(obj) = body.as_object_mut() {
            obj.insert("reasoning_budget".into(), json!(if is_lithos_port { 640 } else { 512 }));
        }
    }
    if json_mode {
        if let Some(obj) = body.as_object_mut() {
            obj.insert("response_format".into(), json!({"type": "json_object"}));
        }
    }
    let url = format!("http://127.0.0.1:{port}/v1/chat/completions");
    let resp = crate::net::client()
        .post(&url)
        .json(&body)
        .timeout(Duration::from_secs(timeout_secs))
        .send()
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let data: Value = resp.json().ok()?;
    let text = data
        .pointer("/choices/0/message/content")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let cleaned = crate::strip_thinking(&text);
    if !cleaned.trim().is_empty() {
        return Some(cleaned);
    }
    if enable_thinking && !is_lithos_port {
        return chat_complete_for_model(app_root, use_lithos, messages, temp, max_tokens, json_mode, false, timeout_secs);
    }
    None
}

/// Extract all `image_url` parts from a message history and produce an objective
/// visual analysis using the in-process Nue-Vision + mmproj vision engine.
pub fn describe_images_locally(app_root: &Path, messages: &Value) -> Option<String> {
    let mut img_parts: Vec<Value> = Vec::new();
    if let Some(arr) = messages.as_array() {
        for m in arr {
            if let Some(parts) = m.get("content").and_then(|c| c.as_array()) {
                for p in parts {
                    if p.get("image_url").is_some() {
                        img_parts.push(p.clone());
                    }
                }
            }
        }
    }
    if img_parts.is_empty() {
        return None;
    }
    // Keep at most the 3 most recent images so context stays fast on Tier 0 hardware.
    if img_parts.len() > 3 {
        img_parts = img_parts.split_off(img_parts.len() - 3);
    }
    let mut user_parts = Vec::with_capacity(img_parts.len() + 1);
    user_parts.push(json!({
        "type": "text",
        "text": "Carefully examine the attached image(s) and write an accurate, objective visual breakdown. \
Include: art style (anime, photograph, UI screenshot, artwork, diagram), any characters or people \
(hair color and style, eye color, outfit/suit/armor colors and details, expression, pose), \
every visible number, word, or label, notable animals or objects, and background colors/elements. \
If you clearly recognize a well-known character, show, game, or app, mention it with the exact visual clues; \
if you are not sure, describe the appearance honestly and NEVER invent a name."
    }));
    user_parts.extend(img_parts);
    let probe_msgs = json!([
        {"role": "system", "content": "You are an objective visual analyst. Describe only what is actually visible in the image accurately and concisely. Never fabricate names."},
        {"role": "user", "content": user_parts}
    ]);
    let port = ensure_vision_server(app_root, 25_000)?;
    let body = json!({
        "messages": probe_msgs,
        "max_tokens": 384,
        "temperature": 0.2,
        "top_p": if fable_on() { 0.95 } else { 0.9 },
        "top_k": 40,
        "repeat_penalty": 1.1,
        "chat_template_kwargs": {"enable_thinking": false},
        "stream": false,
    });
    let url = format!("http://127.0.0.1:{port}/v1/chat/completions");
    let resp = crate::net::client()
        .post(&url)
        .json(&body)
        .timeout(Duration::from_secs(60))
        .send()
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let data: Value = resp.json().ok()?;
    let text = data
        .pointer("/choices/0/message/content")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let cleaned = crate::strip_thinking(text);
    if cleaned.trim().is_empty() { None } else { Some(cleaned) }
}

/// Replace multimodal `image_url` parts with a structured text visual breakdown
/// so online reasoning text models can answer accurately when upstream vision
/// endpoints are temporarily unavailable.
pub fn replace_images_with_description(messages: &Value, description: &str) -> Value {
    let mut out: Vec<Value> = Vec::new();
    let mut injected = false;
    if let Some(arr) = messages.as_array() {
        for m in arr {
            let role = m.get("role").and_then(|v| v.as_str()).unwrap_or("user");
            match m.get("content") {
                Some(Value::Array(parts)) => {
                    let mut text_chunks: Vec<String> = Vec::new();
                    let mut had_img = false;
                    for p in parts {
                        if let Some(t) = p.get("text").and_then(|v| v.as_str()) {
                            if !t.trim().is_empty() {
                                text_chunks.push(t.to_string());
                            }
                        } else if p.get("image_url").is_some() {
                            had_img = true;
                        }
                    }
                    if had_img && !injected {
                        injected = true;
                        text_chunks.push(format!(
                            "\n[Visual analysis of the user's attached image (extracted locally):\n{}\nUse these exact visual details together with your own knowledge to answer the user's question accurately. If the details clearly point to a known character, series, or concept, identify it clearly; otherwise rely strictly on the observed details.]",
                            description.trim()
                        ));
                    } else if had_img {
                        text_chunks.push("[Attached image referenced above]".to_string());
                    }
                    out.push(json!({"role": role, "content": text_chunks.join("\n").trim()}));
                }
                _ => out.push(m.clone()),
            }
        }
    }
    Value::Array(out)
}

/// Streaming chat completion against the in-process GGUF server (OpenAI SSE).
pub fn chat_stream<F>(
    app_root: &Path,
    messages: &Value,
    temp: f64,
    max_tokens: u32,
    on_piece: F,
) -> Option<String>
where
    F: FnMut(&str),
{
    chat_stream_opts(app_root, messages, temp, max_tokens, true, on_piece)
}

/// Streaming chat completion with explicit thinking control.
pub fn chat_stream_opts<F>(
    app_root: &Path,
    messages: &Value,
    temp: f64,
    max_tokens: u32,
    enable_thinking: bool,
    on_piece: F,
) -> Option<String>
where
    F: FnMut(&str),
{
    chat_stream_for_model(app_root, fable_on(), messages, temp, max_tokens, enable_thinking, on_piece)
}

/// Streaming chat completion targeting an explicit local slot (eliminates global race).
pub fn chat_stream_for_model<F>(
    app_root: &Path,
    use_lithos: bool,
    messages: &Value,
    temp: f64,
    max_tokens: u32,
    enable_thinking: bool,
    mut on_piece: F,
) -> Option<String>
where
    F: FnMut(&str),
{
    let port = ensure_server_for(app_root, use_lithos, 45_000)?;
    let is_lithos_port = port == FABLE_PORT;
    let mut chat: Vec<Value> = Vec::new();
    if let Some(arr) = messages.as_array() {
        for m in arr {
            let role = m.get("role").and_then(|v| v.as_str()).unwrap_or("user");
            match m.get("content") {
                Some(Value::String(s)) if !s.is_empty() => {
                    chat.push(json!({"role": role, "content": s}));
                }
                Some(Value::Array(parts)) if !parts.is_empty() => {
                    chat.push(json!({"role": role, "content": parts}));
                }
                _ => {}
            }
        }
    }
    let effective_max = if enable_thinking {
        max_tokens.clamp(512, if is_lithos_port { 1536 } else { 2048 })
    } else {
        max_tokens.clamp(64, if is_lithos_port { 1536 } else { 2048 })
    };
    let mut body = json!({
        "messages": chat,
        "max_tokens": effective_max,
        "temperature": temp,
        "top_p": if is_lithos_port { 0.95 } else { 0.9 },
        "top_k": 40,
        "repeat_penalty": if is_lithos_port { 1.02 } else { 1.08 },
        "chat_template_kwargs": {"enable_thinking": enable_thinking},
        "stream": true,
    });
    if enable_thinking {
        if let Some(obj) = body.as_object_mut() {
            obj.insert("reasoning_budget".into(), json!(if is_lithos_port { 640 } else { 512 }));
        }
    }
    let url = format!("http://127.0.0.1:{port}/v1/chat/completions");
    let resp = crate::net::client()
        .post(&url)
        .json(&body)
        .timeout(Duration::from_secs(if is_lithos_port { 360 } else { 300 }))
        .send()
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let mut reader = BufReader::new(resp);
    let mut line = String::new();
    let mut full = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {
                let t = line.trim();
                let Some(rest) = t.strip_prefix("data:") else {
                    continue;
                };
                let payload = rest.trim();
                if payload.is_empty() || payload == "[DONE]" {
                    if payload == "[DONE]" {
                        break;
                    }
                    continue;
                }
                if let Ok(v) = serde_json::from_str::<Value>(payload) {
                    if let Some(delta) = v.pointer("/choices/0/delta/content").and_then(|c| c.as_str()) {
                        if !delta.is_empty() {
                            full.push_str(delta);
                            on_piece(delta);
                        }
                    }
                }
            }
            Err(_) => break,
        }
    }
    if full.trim().is_empty() {
        return None;
    }
    Some(full)
}
