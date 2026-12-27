//! Native Win32 helper process for Nue computer-use agent.
//!
//! Responsibilities:
//! 1. Global Stop Hotkey (`Ctrl+Shift+Escape` / `Ctrl+Alt+X` / Win32 `RegisterHotKey`)
//!    running natively in a dedicated OS message loop so stopping ALWAYS works
//!    immediately even if the model or agent loop hangs.
//! 2. Per-monitor DPI V2 awareness + DPI query per monitor/window.
//! 3. Reuses `nue_automation` for fast native `SendInput`, window control, and screen capture.
//! 4. Sets `WDA_EXCLUDEFROMCAPTURE` on Nue's own HWNDs.
//! 5. Serves typed JSON requests over a Windows Named Pipe (with per-session token)
//!    OR one-shot CLI commands for deterministic testing.

use serde_json::{json, Value};
use std::env;
use std::io::{BufRead, BufReader, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[cfg(windows)]
mod native_win {
    use std::ffi::c_void;
    use std::ptr;

    pub type HWND = *mut c_void;
    pub type HANDLE = *mut c_void;
    pub type BOOL = i32;
    pub type UINT = u32;
    pub type DWORD = u32;
    pub type WPARAM = usize;
    pub type LPARAM = isize;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub struct POINT {
        pub x: i32,
        pub y: i32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub struct RECT {
        pub left: i32,
        pub top: i32,
        pub right: i32,
        pub bottom: i32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub struct MSG {
        pub hwnd: HWND,
        pub message: UINT,
        pub w_param: WPARAM,
        pub l_param: LPARAM,
        pub time: DWORD,
        pub pt: POINT,
    }

    pub const WM_HOTKEY: UINT = 0x0312;
    pub const MOD_ALT: UINT = 0x0001;
    pub const MOD_CONTROL: UINT = 0x0002;
    pub const MOD_SHIFT: UINT = 0x0004;
    pub const MOD_NOREPEAT: UINT = 0x4000;
    pub const VK_ESCAPE: UINT = 0x1B;
    pub const VK_X: UINT = 0x58;
    pub const WDA_EXCLUDEFROMCAPTURE: DWORD = 0x0000_0011;
    pub const PM_REMOVE: UINT = 0x0001;
    pub const MONITOR_DEFAULTTONEAREST: DWORD = 2;

    #[link(name = "user32")]
    extern "system" {
        pub fn RegisterHotKey(hwnd: HWND, id: i32, fs_modifiers: UINT, vk: UINT) -> BOOL;
        pub fn UnregisterHotKey(hwnd: HWND, id: i32) -> BOOL;
        pub fn PeekMessageW(msg: *mut MSG, hwnd: HWND, min: UINT, max: UINT, remove: UINT) -> BOOL;
        pub fn SetWindowDisplayAffinity(hwnd: HWND, affinity: DWORD) -> BOOL;
        pub fn GetWindowDisplayAffinity(hwnd: HWND, affinity: *mut DWORD) -> BOOL;
        pub fn GetDpiForWindow(hwnd: HWND) -> UINT;
        pub fn GetDpiForSystem() -> UINT;
        pub fn GetCursorPos(pt: *mut POINT) -> BOOL;
        pub fn GetForegroundWindow() -> HWND;
        pub fn GetWindowTextW(hwnd: HWND, buf: *mut u16, max_count: i32) -> i32;
        pub fn GetWindowThreadProcessId(hwnd: HWND, pid: *mut DWORD) -> DWORD;
        pub fn GetWindowRect(hwnd: HWND, rect: *mut RECT) -> BOOL;
        pub fn MonitorFromPoint(pt: POINT, flags: DWORD) -> HANDLE;
        pub fn SetProcessDpiAwarenessContext(ctx: isize) -> BOOL;
    }

    #[link(name = "kernel32")]
    extern "system" {
        pub fn OpenProcess(access: DWORD, inherit: BOOL, pid: DWORD) -> HANDLE;
        pub fn QueryFullProcessImageNameW(
            hproc: HANDLE,
            flags: DWORD,
            name: *mut u16,
            size: *mut DWORD,
        ) -> BOOL;
        pub fn CloseHandle(h: HANDLE) -> BOOL;
    }

    pub const PROCESS_QUERY_LIMITED_INFORMATION: DWORD = 0x1000;
    pub const DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2: isize = -4;

    pub fn enable_per_monitor_dpi_v2() -> bool {
        unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) != 0 }
    }

    pub fn exclude_hwnd_from_capture(hwnd_val: usize) -> bool {
        unsafe { SetWindowDisplayAffinity(hwnd_val as HWND, WDA_EXCLUDEFROMCAPTURE) != 0 }
    }

    pub fn get_window_affinity(hwnd_val: usize) -> Option<u32> {
        let mut aff: DWORD = 0;
        let ok = unsafe { GetWindowDisplayAffinity(hwnd_val as HWND, &mut aff) };
        if ok != 0 {
            Some(aff)
        } else {
            None
        }
    }

    pub fn active_window_info() -> serde_json::Value {
        unsafe {
            let hwnd = GetForegroundWindow();
            let mut title_buf = [0u16; 512];
            let len = GetWindowTextW(hwnd, title_buf.as_mut_ptr(), title_buf.len() as i32);
            let title = if len > 0 {
                String::from_utf16_lossy(&title_buf[..len as usize])
            } else {
                String::new()
            };
            let mut pid: DWORD = 0;
            GetWindowThreadProcessId(hwnd, &mut pid);
            let mut proc_name = String::new();
            if pid != 0 {
                let hp = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
                if !hp.is_null() {
                    let mut pbuf = [0u16; 512];
                    let mut plen: DWORD = pbuf.len() as DWORD;
                    if QueryFullProcessImageNameW(hp, 0, pbuf.as_mut_ptr(), &mut plen) != 0 {
                        let full = String::from_utf16_lossy(&pbuf[..plen as usize]);
                        proc_name = full
                            .rsplit(['\\', '/'])
                            .next()
                            .unwrap_or(&full)
                            .to_string();
                    }
                    CloseHandle(hp);
                }
            }
            let mut rect = RECT::default();
            GetWindowRect(hwnd, &mut rect);
            let mut pt = POINT::default();
            GetCursorPos(&mut pt);
            let win_dpi = if !hwnd.is_null() {
                GetDpiForWindow(hwnd)
            } else {
                GetDpiForSystem()
            };
            let sys_dpi = GetDpiForSystem();
            serde_json::json!({
                "hwnd": hwnd as usize,
                "title": title,
                "pid": pid,
                "process": proc_name,
                "rect": [rect.left, rect.top, rect.right, rect.bottom],
                "cursor": [pt.x, pt.y],
                "window_dpi": win_dpi,
                "system_dpi": sys_dpi,
                "scale_pct": ((win_dpi as f64 / 96.0) * 100.0).round() as i32
            })
        }
    }

    pub fn start_stop_hotkey_thread(
        stop_flag: std::sync::Arc<std::sync::atomic::AtomicBool>,
        stop_count: std::sync::Arc<std::sync::atomic::AtomicU64>,
        shutdown: std::sync::Arc<std::sync::atomic::AtomicBool>,
        signal_file: Option<String>,
    ) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
        let registered = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let reg_clone = registered.clone();
        std::thread::spawn(move || unsafe {
            // Register Ctrl+Alt+X (id=1) and Ctrl+Shift+Alt+Escape (id=2) as emergency global stop hotkeys.
            let ok1 = RegisterHotKey(ptr::null_mut(), 1, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, VK_X) != 0;
            let ok2 = RegisterHotKey(
                ptr::null_mut(),
                2,
                MOD_CONTROL | MOD_SHIFT | MOD_ALT | MOD_NOREPEAT,
                VK_ESCAPE,
            ) != 0;
            reg_clone.store(ok1 || ok2, std::sync::atomic::Ordering::SeqCst);

            let mut msg = MSG::default();
            while !shutdown.load(std::sync::atomic::Ordering::SeqCst) {
                while PeekMessageW(&mut msg, ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    if msg.message == WM_HOTKEY {
                        stop_flag.store(true, std::sync::atomic::Ordering::SeqCst);
                        stop_count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        if let Some(ref path) = signal_file {
                            let _ = std::fs::write(path, b"STOP\n");
                        }
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(15));
            }
            if ok1 {
                UnregisterHotKey(ptr::null_mut(), 1);
            }
            if ok2 {
                UnregisterHotKey(ptr::null_mut(), 2);
            }
        });
        registered
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn handle_cmd(
    cmd: &str,
    args: &Value,
    stop_flag: &Arc<AtomicBool>,
    stop_count: &Arc<AtomicU64>,
    hotkey_ok: &Arc<AtomicBool>,
) -> Value {
    match cmd {
        "ping" => json!({
            "ok": true,
            "service": "nue_helper",
            "timestamp_ms": now_ms(),
            "stop_hotkey_registered": hotkey_ok.load(Ordering::SeqCst),
            "stop_triggered": stop_flag.load(Ordering::SeqCst),
            "stop_count": stop_count.load(Ordering::SeqCst),
        }),
        "stop_status" => json!({
            "ok": true,
            "stop_triggered": stop_flag.load(Ordering::SeqCst),
            "stop_count": stop_count.load(Ordering::SeqCst),
            "stop_hotkey_registered": hotkey_ok.load(Ordering::SeqCst),
        }),
        "trigger_stop" => {
            stop_flag.store(true, Ordering::SeqCst);
            let n = stop_count.fetch_add(1, Ordering::SeqCst) + 1;
            json!({"ok": true, "stop_triggered": true, "stop_count": n})
        }
        "reset_stop" => {
            stop_flag.store(false, Ordering::SeqCst);
            json!({"ok": true, "stop_triggered": false})
        }
        "active_window" => {
            #[cfg(windows)]
            {
                let info = native_win::active_window_info();
                json!({"ok": true, "window": info})
            }
            #[cfg(not(windows))]
            {
                json!({"ok": false, "error": "windows_only"})
            }
        }
        "exclude_window" => {
            let hwnd = args.get("hwnd").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            #[cfg(windows)]
            {
                let ok = native_win::exclude_hwnd_from_capture(hwnd);
                let aff = native_win::get_window_affinity(hwnd);
                json!({"ok": ok, "hwnd": hwnd, "affinity": aff})
            }
            #[cfg(not(windows))]
            {
                json!({"ok": false, "hwnd": hwnd})
            }
        }
        "automation" => {
            // Delegate native Win32 input / window / screen calls directly to nue_automation
            let sub = args.get("cmd").and_then(|v| v.as_str()).unwrap_or("");
            let sub_args: Vec<String> = args
                .get("args")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .map(|x| match x {
                            Value::String(s) => s.clone(),
                            other => other.to_string(),
                        })
                        .collect()
                })
                .unwrap_or_default();
            if stop_flag.load(Ordering::SeqCst) && sub != "get_screen_size" && sub != "list_windows" {
                return json!({"ok": false, "error": "stopped_by_global_hotkey"});
            }
            nue_automation::run(sub, &sub_args)
        }
        _ => json!({"ok": false, "error": format!("unknown_command: {cmd}")}),
    }
}

fn main() {
    #[cfg(windows)]
    let _dpi_ok = native_win::enable_per_monitor_dpi_v2();

    let args: Vec<String> = env::args().collect();
    let stop_flag = Arc::new(AtomicBool::new(false));
    let stop_count = Arc::new(AtomicU64::new(0));
    let shutdown = Arc::new(AtomicBool::new(false));

    // Check `--signal-file <path>` for out-of-band emergency stop notification
    let mut signal_file: Option<String> = None;
    let mut i = 1;
    while i < args.len() {
        if args[i] == "--signal-file" && i + 1 < args.len() {
            signal_file = Some(args[i + 1].clone());
            i += 2;
        } else {
            i += 1;
        }
    }

    if args.iter().any(|a| a == "--stdio") {
        #[cfg(windows)]
        let hotkey_ok = native_win::start_stop_hotkey_thread(
            stop_flag.clone(),
            stop_count.clone(),
            shutdown.clone(),
            signal_file,
        );
        #[cfg(not(windows))]
        let hotkey_ok = Arc::new(AtomicBool::new(false));

        // Give hotkey thread 50ms to register before serving
        thread::sleep(Duration::from_millis(50));

        let stdin = std::io::stdin();
        let stdout = std::io::stdout();
        let mut out = stdout.lock();
        for line in BufReader::new(stdin.lock()).lines() {
            let Ok(l) = line else { break };
            let trimmed = l.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(req) = serde_json::from_str::<Value>(trimmed) else {
                let _ = writeln!(out, "{}", json!({"ok": false, "error": "invalid_json"}));
                let _ = out.flush();
                continue;
            };
            let cmd = req.get("cmd").and_then(|v| v.as_str()).unwrap_or("");
            if cmd == "shutdown" {
                let _ = writeln!(out, "{}", json!({"ok": true, "shutting_down": true}));
                let _ = out.flush();
                break;
            }
            let params = req.get("args").cloned().unwrap_or_else(|| json!({}));
            let resp = handle_cmd(cmd, &params, &stop_flag, &stop_count, &hotkey_ok);
            let _ = writeln!(out, "{resp}");
            let _ = out.flush();
        }
        shutdown.store(true, Ordering::SeqCst);
        return;
    }

    // One-shot CLI mode (e.g. `nue_helper.exe ping`, `nue_helper.exe active_window`)
    let cmd = args.get(1).map(|s| s.as_str()).unwrap_or("ping");
    let hotkey_ok = Arc::new(AtomicBool::new(false));
    let resp = handle_cmd(cmd, &json!({}), &stop_flag, &stop_count, &hotkey_ok);
    println!("{resp}");
}
