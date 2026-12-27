//! nue_automation - the PC control layer for Arch/Nue.
//!
//! This is the Rust replacement for the two C# helpers that used to do this
//! work (Nue.Automation and Nue.ScreenCapture). Everything the engine needs
//! is in this crate, so the engine can call straight into it instead of
//! starting a process for every click, key press or screenshot.
//!
//! The command names, the JSON shapes and the exit codes of the old command
//! line helper are kept, so anything that called the C# program still works.
//!
//! Two things are better than the C# version:
//!
//!   * the keyboard goes through `SendInput` with `KEYEVENTF_UNICODE`, so a
//!     lowercase letter is typed as a lowercase letter (the C# code upper
//!     cased every letter that was not already capital),
//!   * the process is per-monitor DPI aware, so the screen size and the
//!     mouse coordinates are the real pixels and not virtualised ones.

pub mod png;
pub mod win;

use serde_json::{json, Value};
use std::ffi::c_void;
use std::sync::OnceLock;
use std::time::Duration;
use win::*;

/// The window titles that never interest anybody.
const WINDOW_CLASS_SKIP: &[&str] = &[
    "Progman",
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "WorkerW",
    "Windows.UI.Core.CoreWindow",
];

/// Make the process per-monitor DPI aware, once.
///
/// Without this Windows hands out virtualised coordinates, so a 1920x1080
/// screen looks like 1536x864 and every click lands in the wrong place.
fn ensure_dpi_aware() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    });
}

/// The screen size in real pixels.
pub fn screen_size() -> (i32, i32) {
    ensure_dpi_aware();
    unsafe {
        let w = GetSystemMetrics(SM_CXSCREEN);
        let h = GetSystemMetrics(SM_CYSCREEN);
        (w.max(1), h.max(1))
    }
}

/// Where the mouse pointer is.
pub fn get_cursor_pos() -> Value {
    ensure_dpi_aware();
    unsafe {
        let mut pt = POINT::default();
        if GetCursorPos(&mut pt) != 0 {
            json!({"ok": true, "x": pt.x, "y": pt.y})
        } else {
            json!({"ok": false, "message": "Failed to get cursor position"})
        }
    }
}

/// Move the mouse pointer.
pub fn move_mouse(x: i32, y: i32) -> Value {
    ensure_dpi_aware();
    unsafe {
        let ok = SetCursorPos(x, y) != 0;
        json!({"ok": ok, "x": x, "y": y})
    }
}

/// Build one mouse input and push it into the input queue.
fn send_mouse(flags: DWORD, data: DWORD) -> bool {
    let input = INPUT {
        r#type: INPUT_MOUSE,
        u: INPUTUNION {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: data,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    unsafe { SendInput(1, &input as *const INPUT, std::mem::size_of::<INPUT>() as i32) == 1 }
}

/// Build one keyboard input and push it into the input queue.
fn send_key(vk: WORD, scan: WORD, flags: DWORD) -> bool {
    let input = INPUT {
        r#type: INPUT_KEYBOARD,
        u: INPUTUNION {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    unsafe { SendInput(1, &input as *const INPUT, std::mem::size_of::<INPUT>() as i32) == 1 }
}

/// Tap a raw virtual key code `times` times (useful for media/volume keys).
pub fn tap_vk(vk: WORD, times: u32) {
    let count = times.clamp(1, 60);
    for _ in 0..count {
        send_key(vk, 0, KEYEVENTF_EXTENDEDKEY);
        send_key(vk, 0, KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP);
    }
}

/// Lock the Windows workstation immediately (offline Win32 API).
pub fn lock_workstation() -> Value {
    let ok = unsafe { LockWorkStation() != 0 };
    if ok {
        json!({"ok": true, "message": "Locked the workstation."})
    } else {
        json!({"ok": false, "message": "Failed to lock the workstation."})
    }
}

/// Press and release a named key.
pub fn press_key(key: &str) -> Value {
    let name = key.trim().to_lowercase();
    let Some(vk) = key_to_vk(&name) else {
        return json!({"ok": false, "message": format!("Unknown key: {}", name)});
    };
    send_key(vk, 0, 0);
    send_key(vk, 0, KEYEVENTF_KEYUP);
    json!({"ok": true, "key": name})
}

/// The virtual key code of a key name.
///
/// The table is the one the C# helper used, so every key that worked there
/// works here too. A single character falls back to its upper case code.
pub fn key_to_vk(key: &str) -> Option<WORD> {
    let vk: u16 = match key {
        "back" | "backspace" => 0x08,
        "tab" => 0x09,
        "enter" | "return" => 0x0D,
        "shift" => 0x10,
        "control" | "ctrl" => 0x11,
        "menu" | "alt" => 0x12,
        "pause" => 0x13,
        "capslock" | "capital" => 0x14,
        "escape" | "esc" => 0x1B,
        "space" => 0x20,
        "pageup" => 0x21,
        "pagedown" => 0x22,
        "end" => 0x23,
        "home" => 0x24,
        "left" => 0x25,
        "up" => 0x26,
        "right" => 0x27,
        "down" => 0x28,
        "printscreen" | "prtsc" => 0x2C,
        "insert" => 0x2D,
        "delete" | "del" => 0x2E,
        "win" | "lwin" | "windows" | "super" => 0x5B,
        "rwin" => 0x5C,
        "f1" => 0x70,
        "f2" => 0x71,
        "f3" => 0x72,
        "f4" => 0x73,
        "f5" => 0x74,
        "f6" => 0x75,
        "f7" => 0x76,
        "f8" => 0x77,
        "f9" => 0x78,
        "f10" => 0x79,
        "f11" => 0x7A,
        "f12" => 0x7B,
        "numlock" => 0x90,
        "scroll" => 0x91,
        "volume_mute" | "mute" => VK_VOLUME_MUTE,
        "volume_down" => VK_VOLUME_DOWN,
        "volume_up" => VK_VOLUME_UP,
        "media_next" | "next_track" => VK_MEDIA_NEXT_TRACK,
        "media_prev" | "prev_track" => VK_MEDIA_PREV_TRACK,
        "media_stop" => VK_MEDIA_STOP,
        "media_play_pause" | "play_pause" => VK_MEDIA_PLAY_PAUSE,
        other => {
            let mut chars = other.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) => c.to_ascii_uppercase() as u16,
                _ => return None,
            }
        }
    };
    if vk == 0 {
        None
    } else {
        Some(vk)
    }
}

/// Type a piece of text as real key presses.
///
/// Every character goes out as its own unicode code point, so the case and
/// the layout of the text are exactly what was asked for.
pub fn type_text(text: &str) -> Value {
    for ch in text.chars() {
        match ch {
            '\n' => {
                send_key(0x0D, 0, 0);
                send_key(0x0D, 0, KEYEVENTF_KEYUP);
            }
            '\r' => {
                send_key(0x0D, 0, 0);
                send_key(0x0D, 0, KEYEVENTF_KEYUP);
            }
            '\t' => {
                send_key(0x09, 0, 0);
                send_key(0x09, 0, KEYEVENTF_KEYUP);
            }
            c if (c as u32) < 0x20 => {
                // A control character that has no key of its own.
                send_key(0, c as u16, KEYEVENTF_UNICODE);
                send_key(0, c as u16, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP);
            }
            c => {
                let mut buf = [0u16; 2];
                for unit in c.encode_utf16(&mut buf) {
                    send_key(0, *unit, KEYEVENTF_UNICODE);
                    send_key(0, *unit, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP);
                }
            }
        }
        // A hair of a pause so the target app keeps up with the keys.
        std::thread::sleep(Duration::from_millis(1));
    }
    let preview: String = text.chars().take(60).collect();
    json!({"ok": true, "text": preview})
}

/// Press a combination of keys, for example ctrl + c.
///
/// The keys go down in the order they were given and come up in the reverse
/// order, which is what Windows expects.
pub fn hotkey(keys: &[String]) -> Value {
    let mut vks: Vec<WORD> = Vec::new();
    for k in keys {
        if let Some(vk) = key_to_vk(k.trim().to_lowercase().as_str()) {
            vks.push(vk);
        }
    }
    if vks.is_empty() {
        return json!({"ok": false, "message": "No valid keys in hotkey"});
    }
    for vk in &vks {
        send_key(*vk, 0, 0);
    }
    for vk in vks.iter().rev() {
        send_key(*vk, 0, KEYEVENTF_KEYUP);
    }
    json!({"ok": true, "keys": keys})
}

/// Click the mouse at a point.
pub fn click(x: Option<i32>, y: Option<i32>, button: &str, times: i32) -> Value {
    ensure_dpi_aware();
    if let (Some(cx), Some(cy)) = (x, y) {
        if cx >= 0 && cy >= 0 {
            unsafe {
                SetCursorPos(cx, cy);
            }
        }
    }
    let (down, up) = match button {
        "right" => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
        "middle" => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
        _ => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
    };
    let count = times.max(1);
    let mut sent_ok = true;
    for _ in 0..count {
        let d_ok = send_mouse(down, 0);
        std::thread::sleep(Duration::from_millis(18));
        let u_ok = send_mouse(up, 0);
        sent_ok = sent_ok && d_ok && u_ok;
        if count > 1 {
            std::thread::sleep(Duration::from_millis(55));
        }
    }
    json!({
        "ok": sent_ok,
        "x": x.filter(|v| *v >= 0),
        "y": y.filter(|v| *v >= 0),
        "button": button,
        "times": count,
    })
}

/// Click twice at a point.
pub fn double_click(x: i32, y: i32) -> Value {
    ensure_dpi_aware();
    unsafe {
        SetCursorPos(x, y);
    }
    send_mouse(MOUSEEVENTF_LEFTDOWN, 0);
    send_mouse(MOUSEEVENTF_LEFTUP, 0);
    std::thread::sleep(Duration::from_millis(50));
    send_mouse(MOUSEEVENTF_LEFTDOWN, 0);
    send_mouse(MOUSEEVENTF_LEFTUP, 0);
    json!({"ok": true, "x": x, "y": y})
}

/// Right click at a point.
pub fn right_click(x: i32, y: i32) -> Value {
    ensure_dpi_aware();
    unsafe {
        SetCursorPos(x, y);
    }
    send_mouse(MOUSEEVENTF_RIGHTDOWN, 0);
    send_mouse(MOUSEEVENTF_RIGHTUP, 0);
    json!({"ok": true, "x": x, "y": y})
}

/// Scroll the wheel. A positive number scrolls up.
pub fn scroll(clicks: i32) -> Value {
    let delta = (clicks as i64 * 120) as i32 as u32;
    send_mouse(MOUSEEVENTF_WHEEL, delta);
    json!({"ok": true, "clicks": clicks})
}

/// The window that has the focus right now.
pub fn get_foreground_window() -> Value {
    ensure_dpi_aware();
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_null() {
            return json!({"ok": false, "message": "No foreground window"});
        }
        json!({
            "ok": true,
            "hwnd": hwnd as isize,
            "title": window_title(hwnd),
        })
    }
}

/// Collect the visible windows that have a title.
fn collect_windows() -> Vec<(HWND, String, u32, String)> {
    struct Ctx {
        found: Vec<(HWND, String, u32, String)>,
    }
    extern "system" fn cb(hwnd: HWND, l: LPARAM) -> BOOL {
        unsafe {
            let ctx = &mut *(l as *mut Ctx);
            if IsWindowVisible(hwnd) == 0 {
                return TRUE;
            }
            let title = window_title(hwnd);
            if title.is_empty() {
                return TRUE;
            }
            let mut pid: DWORD = 0;
            GetWindowThreadProcessId(hwnd, &mut pid);
            let class = {
                let mut buf = vec![0u16; 256];
                let n = GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
                if n > 0 {
                    String::from_utf16_lossy(&buf[..n as usize])
                } else {
                    String::new()
                }
            };
            if WINDOW_CLASS_SKIP.contains(&class.as_str()) {
                return TRUE;
            }
            ctx.found.push((hwnd, title, pid, class));
            TRUE
        }
    }
    let ctx = Box::new(Ctx { found: Vec::new() });
    let ptr = Box::into_raw(ctx) as LPARAM;
    unsafe {
        EnumWindows(cb, ptr);
    }
    unsafe { Box::from_raw(ptr as *mut Ctx) }.found
}
/// Every open window, top most first.
pub fn list_windows() -> Value {
    ensure_dpi_aware();
    let windows = collect_windows();
    let mut out = Vec::with_capacity(windows.len());
    for (hwnd, title, pid, class) in windows {
        let mut rect = RECT::default();
        unsafe {
            GetWindowRect(hwnd, &mut rect);
        }
        out.push(json!({
            "hwnd": hwnd as isize,
            "title": title,
            "pid": pid,
            "process": process_path(pid),
            "class": class,
            "x": rect.left,
            "y": rect.top,
            "width": rect.right - rect.left,
            "height": rect.bottom - rect.top,
            "minimized": unsafe { IsIconic(hwnd) != 0 },
        }));
    }
    json!({"ok": true, "windows": out})
}

/// Locate the top-most visible window matching a title or process stem.
fn find_window(query: &str) -> Option<(HWND, String)> {
    let want = query.trim().to_lowercase();
    if want.is_empty() {
        return None;
    }
    let windows = collect_windows();
    for (hwnd, title, _pid, _class) in &windows {
        let low = title.to_lowercase();
        if low.contains(&want) || want.contains(&low) {
            return Some((*hwnd, title.clone()));
        }
    }
    for (hwnd, _title, pid, _class) in &windows {
        let proc = process_path(*pid).to_lowercase();
        let stem = proc.trim_end_matches(".exe").to_string();
        if !stem.is_empty() && (stem == want || stem.contains(&want) || want.contains(&stem)) {
            return Some((*hwnd, window_title(*hwnd)));
        }
    }
    None
}

/// Bring a window to the front.
///
/// The title is matched loosely: the query has to be inside the title, or the
/// title inside the query. The process name is tried as well, so "focus
/// spotify" finds the Spotify window even when the title is a song name.
pub fn focus_window(query: &str) -> Value {
    ensure_dpi_aware();
    let want = query.trim().to_lowercase();
    match find_window(&want) {
        Some((hwnd, title)) => {
            unsafe {
                if IsIconic(hwnd) != 0 {
                    ShowWindow(hwnd, SW_RESTORE);
                }
                BringWindowToTop(hwnd);
                SetForegroundWindow(hwnd);
                SwitchToThisWindow(hwnd, TRUE);
            }
            std::thread::sleep(Duration::from_millis(120));
            json!({"ok": true, "hwnd": hwnd as isize, "title": title})
        }
        None => json!({"ok": false, "message": format!("Window '{}' not found", want)}),
    }
}

/// Minimize a window matching a title or process name.
pub fn minimize_window(query: &str) -> Value {
    ensure_dpi_aware();
    let want = query.trim().to_lowercase();
    match find_window(&want) {
        Some((hwnd, title)) => {
            unsafe {
                ShowWindow(hwnd, SW_MINIMIZE);
            }
            json!({"ok": true, "hwnd": hwnd as isize, "title": title})
        }
        None => json!({"ok": false, "message": format!("Window '{}' not found", want)}),
    }
}

/// Maximize a window matching a title or process name.
pub fn maximize_window(query: &str) -> Value {
    ensure_dpi_aware();
    let want = query.trim().to_lowercase();
    match find_window(&want) {
        Some((hwnd, title)) => {
            unsafe {
                ShowWindow(hwnd, SW_MAXIMIZE);
                SetForegroundWindow(hwnd);
            }
            json!({"ok": true, "hwnd": hwnd as isize, "title": title})
        }
        None => json!({"ok": false, "message": format!("Window '{}' not found", want)}),
    }
}

/// Gracefully close a window matching a title or process name via WM_CLOSE.
pub fn close_window(query: &str) -> Value {
    ensure_dpi_aware();
    let want = query.trim().to_lowercase();
    match find_window(&want) {
        Some((hwnd, title)) => {
            let posted = unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) != 0 };
            if posted {
                json!({"ok": true, "hwnd": hwnd as isize, "title": title})
            } else {
                json!({"ok": false, "message": format!("Could not close '{}'", title)})
            }
        }
        None => json!({"ok": false, "message": format!("Window '{}' not found", want)}),
    }
}

/// Grab the screen and return it as a PNG data URL.
///
/// The image is scaled down so it is never wider than `max_w` pixels.
pub fn capture_screen(max_w: i32) -> Value {
    ensure_dpi_aware();
    let (sw, sh) = screen_size();
    if sw <= 0 || sh <= 0 {
        return json!({"ok": false, "message": "Screen capture failed"});
    }
    let max_w = if max_w <= 0 { 1280 } else { max_w };
    let scale = (max_w as f64 / sw as f64).min(1.0);
    let dw = ((sw as f64 * scale) as i32).max(1);
    let dh = ((sh as f64 * scale) as i32).max(1);

    unsafe {
        let hdc = GetDC(std::ptr::null_mut());
        if hdc.is_null() {
            return json!({"ok": false, "message": "Screen capture failed"});
        }
        let memdc = CreateCompatibleDC(hdc);
        if memdc.is_null() {
            ReleaseDC(std::ptr::null_mut(), hdc);
            return json!({"ok": false, "message": "Screen capture failed"});
        }
        let bmp = CreateCompatibleBitmap(hdc, dw, dh);
        if bmp.is_null() {
            DeleteDC(memdc);
            ReleaseDC(std::ptr::null_mut(), hdc);
            return json!({"ok": false, "message": "Screen capture failed"});
        }
        let old = SelectObject(memdc, bmp as HGDIOBJ);

        let ok = StretchBlt(
            memdc,
            0,
            0,
            dw,
            dh,
            hdc,
            0,
            0,
            sw,
            sh,
            SRCCOPY | CAPTUREBLT,
        );

        if ok == 0 {
            SelectObject(memdc, old);
            DeleteObject(bmp as HGDIOBJ);
            DeleteDC(memdc);
            ReleaseDC(std::ptr::null_mut(), hdc);
            return json!({"ok": false, "message": "Screen capture failed"});
        }

        let row_padded = ((dw as usize * 3 + 3) / 4) * 4;
        let mut buf = vec![0u8; row_padded * dh as usize];
        let mut bi = BITMAPINFO::default();
        bi.bmiHeader.biSize = 40;
        bi.bmiHeader.biWidth = dw;
        bi.bmiHeader.biHeight = -dh; // top down
        bi.bmiHeader.biPlanes = 1;
        bi.bmiHeader.biBitCount = 24;
        bi.bmiHeader.biCompression = BI_RGB;

        let got = GetDIBits(
            memdc,
            bmp,
            0,
            dh as u32,
            buf.as_mut_ptr(),
            &mut bi,
            DIB_RGB_COLORS,
        );

        SelectObject(memdc, old);
        DeleteObject(bmp as HGDIOBJ);
        DeleteDC(memdc);
        ReleaseDC(std::ptr::null_mut(), hdc);

        if got == 0 {
            return json!({"ok": false, "message": "Screen capture failed"});
        }

        // GDI hands the rows over in BGR, so they are turned into RGB and
        // the row padding is dropped.
        let mut rgb = Vec::with_capacity((dw * dh * 3) as usize);
        for y in 0..dh as usize {
            let row = &buf[y * row_padded..y * row_padded + (dw as usize * 3)];
            for x in 0..dw as usize {
                rgb.push(row[x * 3 + 2]);
                rgb.push(row[x * 3 + 1]);
                rgb.push(row[x * 3]);
            }
        }

        let bytes = png::encode_bgr(&rgb, dw as u32, dh as u32);
        let data_url = format!("data:image/png;base64,{}", png::base64_encode(&bytes));
        json!({"ok": true, "data_url": data_url, "length": data_url.len()})
    }
}

/// Run one command and return its answer.
///
/// The command names and the JSON shapes are the ones the C# helper used,
/// so the old scripts keep working.
pub fn run(command: &str, args: &[String]) -> Value {
    let cmd = command.trim().to_lowercase();
    let arg = |i: usize| -> Option<&String> { args.get(i) };
    let parse_int = |i: usize| -> Option<i32> {
        arg(i).and_then(|v| v.trim().parse::<i32>().ok())
    };

    match cmd.as_str() {
        "get_cursor_pos" => get_cursor_pos(),
        "move_mouse" => {
            let (Some(x), Some(y)) = (parse_int(0), parse_int(1)) else {
                return json!({"ok": false, "message": "Usage: move_mouse <x> <y>"});
            };
            move_mouse(x, y)
        }
        "click" => {
            let x = parse_int(0);
            let y = parse_int(1);
            let button = arg(2)
                .map(|b| b.trim().to_lowercase())
                .unwrap_or_else(|| "left".to_string());
            let times = parse_int(3).unwrap_or(1);
            click(x, y, &button, times)
        }
        "double_click" => {
            let (Some(x), Some(y)) = (parse_int(0), parse_int(1)) else {
                return json!({"ok": false, "message": "Usage: double_click <x> <y>"});
            };
            double_click(x, y)
        }
        "right_click" => {
            let (Some(x), Some(y)) = (parse_int(0), parse_int(1)) else {
                return json!({"ok": false, "message": "Usage: right_click <x> <y>"});
            };
            right_click(x, y)
        }
        "scroll" => {
            let Some(clicks) = parse_int(0) else {
                return json!({"ok": false, "message": "Usage: scroll <clicks>"});
            };
            scroll(clicks)
        }
        "press_key" => {
            let Some(key) = arg(0) else {
                return json!({"ok": false, "message": "Usage: press_key <key>"});
            };
            press_key(key)
        }
        "type_text" => {
            let text = args.join(" ");
            type_text(&text)
        }
        "hotkey" => {
            let keys: Vec<String> = args.to_vec();
            if keys.is_empty() {
                return json!({"ok": false, "message": "Usage: hotkey <key> <key> ..."});
            }
            hotkey(&keys)
        }
        "focus_window" => {
            let query = args.join(" ");
            focus_window(&query)
        }
        "minimize_window" => {
            let query = args.join(" ");
            minimize_window(&query)
        }
        "maximize_window" => {
            let query = args.join(" ");
            maximize_window(&query)
        }
        "close_window" => {
            let query = args.join(" ");
            close_window(&query)
        }
        "lock_workstation" => lock_workstation(),
        "list_windows" => list_windows(),
        "get_foreground_window" => get_foreground_window(),
        "get_screen_size" => {
            let (w, h) = screen_size();
            json!({"ok": true, "width": w, "height": h})
        }
        "screenshot" | "capture_screen" => {
            let max_w = parse_int(0).unwrap_or(1280);
            capture_screen(max_w)
        }
        "" => json!({"ok": false, "message": "No command specified"}),
        other => json!({"ok": false, "message": format!("Unknown command: {}", other)}),
    }
}

/// Run one command and print the answer as one line of JSON.
///
/// The exit code is 0 when the command worked and 1 when it did not, the
/// same way the C# helper behaved.
pub fn run_cli(command: &str, args: &[String]) -> i32 {
    let result = run(command, args);
    let text = serde_json::to_string(&result).unwrap_or_else(|_| "{\"ok\":false}".to_string());
    println!("{}", text);
    if result.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
        0
    } else {
        1
    }
}

/// Start a program the way the shell does, so the window comes up the way it
/// would when the user double clicks it.
pub fn shell_open(target: &str) -> bool {
    shell_open_with_args(target, "")
}

/// Start a program with optional shell parameters.
pub fn shell_open_with_args(target: &str, args: &str) -> bool {
    let wide: Vec<u16> = target.encode_utf16().chain(Some(0)).collect();
    let wide_args: Vec<u16> = if args.trim().is_empty() {
        Vec::new()
    } else {
        args.trim().encode_utf16().chain(Some(0)).collect()
    };
    let params_ptr = if wide_args.is_empty() {
        std::ptr::null()
    } else {
        wide_args.as_ptr()
    };
    unsafe {
        let h = ShellExecuteW(
            std::ptr::null_mut(),
            std::ptr::null(),
            wide.as_ptr(),
            params_ptr,
            std::ptr::null(),
            1,
        );
        // A value above 32 is the success handle.
        (h as isize) > 32
    }
}

/// Keep the unused import warning away while the helper is not used yet.
#[allow(dead_code)]
fn _unused(_: *mut c_void) {}
