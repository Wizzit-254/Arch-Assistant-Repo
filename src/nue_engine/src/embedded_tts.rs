//! In-process CPython 3.12 runner for Kokoro-82M TTS (`backend/kokoro_tts_server.py`).
//!
//! Dynamically loads `python312.dll` inside the `nue_engine` process on a background
//! thread so **ZERO `pythonw.exe` / `Python` child processes** ever appear in
//! Windows Task Manager or flash a CMD window.

use std::ffi::{c_char, c_int, c_void, CString, OsStr};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

static EMBEDDED_PY_STARTED: AtomicBool = AtomicBool::new(false);
static PY_INITIALIZED: AtomicBool = AtomicBool::new(false);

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

pub fn tts_port() -> u16 {
    std::env::var("NUE_KOKORO_PORT")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(48099)
}

pub fn port_open(port: u16) -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    TcpStream::connect_timeout(&addr, Duration::from_millis(120)).is_ok()
}

/// Verify an HTTP 200 `/health` reply on `port` without blocking for TCP EOF.
pub fn http_health_ok(port: u16) -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let Ok(mut s) = TcpStream::connect_timeout(&addr, Duration::from_millis(250)) else {
        return false;
    };
    let _ = s.set_nodelay(true);
    let _ = s.set_read_timeout(Some(Duration::from_millis(800)));
    let _ = s.set_write_timeout(Some(Duration::from_millis(800)));
    let req = format!(
        "GET /health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
    );
    if s.write_all(req.as_bytes()).is_err() {
        return false;
    }
    let mut head = [0u8; 32];
    match s.read(&mut head) {
        Ok(n) if n >= 12 => &head[..12] == b"HTTP/1.1 200" || &head[..12] == b"HTTP/1.0 200",
        _ => false,
    }
}

/// Locate Python 3.12 home containing `python312.dll` and `Lib/site-packages`.
/// Always checks the bundled portable runtime (`<app_root>/Nue/runtime/python`) FIRST
/// so fresh installs work identically on PCs with zero system Python installed.
fn find_python312_home(app_root: &Path) -> Option<PathBuf> {
    for bundled in [
        app_root.join("Nue").join("runtime").join("python"),
        app_root.join("runtime").join("python"),
    ] {
        if bundled.join("python312.dll").is_file() {
            return Some(bundled);
        }
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        for ver in ["Python312", "Python313", "Python311", "Python314"] {
            let home = PathBuf::from(&local)
                .join("Programs")
                .join("Python")
                .join(ver);
            let dll = home.join(format!("python{}.dll", &ver[6..]));
            if dll.is_file() {
                return Some(home);
            }
        }
    }
    None
}

/// Build the Python bootstrap script with exact indentation (never using Rust
/// `\` line-continuations, which strip leading whitespace!).
fn build_python_boot_script(py_home: &Path, backend_dir: &Path) -> String {
    let py_home_lit = serde_json::to_string(&py_home.to_string_lossy().to_string())
        .unwrap_or_else(|_| "\"\"".into());
    let backend_lit = serde_json::to_string(&backend_dir.to_string_lossy().to_string())
        .unwrap_or_else(|_| "\"\"".into());
    [
        "import os, sys, traceback".to_string(),
        "if sys.stdout is None: sys.stdout = open(os.devnull, 'w')".to_string(),
        "if sys.stderr is None: sys.stderr = open(os.devnull, 'w')".to_string(),
        format!("_py_home = {py_home_lit}"),
        format!("_backend = {backend_lit}"),
        "for _d in (_py_home, os.path.join(_py_home, 'DLLs'), os.path.join(_py_home, 'Lib', 'site-packages')):".to_string(),
        "    if os.path.isdir(_d):".to_string(),
        "        try:".to_string(),
        "            os.add_dll_directory(_d)".to_string(),
        "        except Exception:".to_string(),
        "            pass".to_string(),
        "if _backend not in sys.path:".to_string(),
        "    sys.path.insert(0, _backend)".to_string(),
        "try:".to_string(),
        "    import kokoro_tts_server".to_string(),
        "    kokoro_tts_server.main()".to_string(),
        "except Exception:".to_string(),
        "    try:".to_string(),
        "        _lp = os.path.join(os.environ.get('LOCALAPPDATA', ''), 'Nue App', 'logs', 'tts_server.log')".to_string(),
        "        with open(_lp, 'a', encoding='utf-8') as _f:".to_string(),
        "            _f.write('EMBEDDED_TTS_ERROR:\\n' + traceback.format_exc() + '\\n')".to_string(),
        "    except Exception:".to_string(),
        "        pass".to_string(),
    ]
    .join("\n")
}

/// Start `backend/kokoro_tts_server.py` IN-PROCESS inside `nue_engine` (zero `Python`
/// process in Task Manager!). Returns true if port 48099 is up or starts within `wait_ms`.
pub fn ensure_inprocess_tts(app_root: &Path, wait_ms: u64) -> bool {
    let port = tts_port();
    if http_health_ok(port) {
        return true;
    }
    if port_open(port) {
        crate::log_debug(&format!(
            "embedded_tts: port {port} is open but /health did not return 200"
        ));
        return false;
    }

    if !EMBEDDED_PY_STARTED.swap(true, Ordering::SeqCst) {
        let script = app_root.join("backend").join("kokoro_tts_server.py");
        if !script.is_file() {
            EMBEDDED_PY_STARTED.store(false, Ordering::SeqCst);
            return false;
        }
        let Some(py_home) = find_python312_home(app_root) else {
            crate::log_debug("embedded_tts: Python 3.x DLL home not found");
            EMBEDDED_PY_STARTED.store(false, Ordering::SeqCst);
            return false;
        };
        let backend_dir = app_root.join("backend");
        thread::Builder::new()
            .name("nue-kokoro-tts".into())
            .stack_size(4 * 1024 * 1024)
            .spawn(move || {
                #[cfg(windows)]
                run_python_tts_inprocess(&py_home, &backend_dir, port);
            })
            .ok();
    }

    if wait_ms == 0 {
        return http_health_ok(port);
    }
    let deadline = Instant::now() + Duration::from_millis(wait_ms);
    while Instant::now() < deadline {
        if http_health_ok(port) {
            return true;
        }
        thread::sleep(Duration::from_millis(150));
    }
    false
}

#[cfg(windows)]
fn run_python_tts_inprocess(py_home: &Path, backend_dir: &Path, port: u16) {
    let dll_path = ["python312.dll", "python313.dll", "python311.dll", "python314.dll"]
        .iter()
        .map(|n| py_home.join(n))
        .find(|p| p.is_file());
    let Some(dll_path) = dll_path else {
        return;
    };

    // Never call Py_InitializeEx twice in the same process.
    if PY_INITIALIZED.swap(true, Ordering::SeqCst) {
        return;
    }

    std::env::set_var("PYTHONHOME", py_home);
    std::env::remove_var("PYTHONPATH");
    std::env::set_var("ONNX_PROVIDER", "CPUExecutionProvider");
    std::env::set_var("NUE_KOKORO_PORT", port.to_string());
    std::env::set_var("NUE_EMBEDDED_TTS", "1");

    unsafe {
        let home_w = to_wide(py_home.as_os_str());
        let dll_w = to_wide(dll_path.as_os_str());
        // Prefer LOAD_WITH_ALTERED_SEARCH_PATH so we don't mutate process-wide DLL search order
        // (which could collide with local_llm loading ggml/ncore DLLs concurrently).
        let mut h_py = LoadLibraryExW(dll_w.as_ptr(), std::ptr::null_mut(), LOAD_WITH_ALTERED_SEARCH_PATH);
        if h_py.is_null() {
            SetDllDirectoryW(home_w.as_ptr());
            h_py = LoadLibraryW(dll_w.as_ptr());
            SetDllDirectoryW(std::ptr::null());
        }
        if h_py.is_null() {
            crate::log_debug("embedded_tts: LoadLibraryExW(python3xx.dll) failed");
            return;
        }

        let p_set_home = GetProcAddress(h_py, CString::new("Py_SetPythonHome").unwrap().as_ptr());
        let p_init = GetProcAddress(h_py, CString::new("Py_InitializeEx").unwrap().as_ptr());
        let p_run = GetProcAddress(h_py, CString::new("PyRun_SimpleString").unwrap().as_ptr());
        if p_init.is_null() || p_run.is_null() {
            crate::log_debug("embedded_tts: missing Py_InitializeEx or PyRun_SimpleString");
            return;
        }

        if !p_set_home.is_null() {
            type PySetHomeFn = unsafe extern "C" fn(*const u16);
            let set_home: PySetHomeFn = std::mem::transmute(p_set_home);
            set_home(home_w.as_ptr());
        }

        type PyInitExFn = unsafe extern "C" fn(c_int);
        type PyRunSimpleStrFn = unsafe extern "C" fn(*const c_char) -> c_int;
        let py_init: PyInitExFn = std::mem::transmute(p_init);
        let py_run: PyRunSimpleStrFn = std::mem::transmute(p_run);

        py_init(0);

        let boot = build_python_boot_script(py_home, backend_dir);
        if let Ok(c_boot) = CString::new(boot) {
            crate::log_debug(&format!(
                "embedded_tts: running kokoro_tts_server in-process on 127.0.0.1:{port}"
            ));
            let _ = py_run(c_boot.as_ptr());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boot_script_preserves_python_indentation() {
        let s = build_python_boot_script(
            Path::new(r"C:\Python312"),
            Path::new(r"C:\App\backend"),
        );
        assert!(s.contains("\n    if os.path.isdir(_d):\n"));
        assert!(s.contains("\n    import kokoro_tts_server\n    kokoro_tts_server.main()\n"));
    }
}
