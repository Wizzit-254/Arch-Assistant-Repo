//! The Windows API calls the automation layer needs.
//!
//! Everything is declared by hand so the crate has no build-time dependency
//! on the `windows` crate and keeps building offline.

#![allow(non_snake_case)]
#![allow(non_camel_case_types)]

use std::ffi::c_void;

pub type BOOL = i32;
pub type DWORD = u32;
pub type WORD = u16;
pub type HANDLE = *mut c_void;
pub type HWND = *mut c_void;
pub type HDC = *mut c_void;
pub type HBITMAP = *mut c_void;
pub type HGDIOBJ = *mut c_void;
pub type LPCWSTR = *const u16;
pub type LPVOID = *mut c_void;
pub type ULONG_PTR = usize;

pub const TRUE: BOOL = 1;
pub const FALSE: BOOL = 0;

pub const SW_MAXIMIZE: i32 = 3;
pub const SW_SHOW: i32 = 5;
pub const SW_MINIMIZE: i32 = 6;
pub const SW_RESTORE: i32 = 9;

pub const WM_CLOSE: u32 = 0x0010;

pub const VK_VOLUME_MUTE: WORD = 0xAD;
pub const VK_VOLUME_DOWN: WORD = 0xAE;
pub const VK_VOLUME_UP: WORD = 0xAF;
pub const VK_MEDIA_NEXT_TRACK: WORD = 0xB0;
pub const VK_MEDIA_PREV_TRACK: WORD = 0xB1;
pub const VK_MEDIA_STOP: WORD = 0xB2;
pub const VK_MEDIA_PLAY_PAUSE: WORD = 0xB3;

pub const SM_CXSCREEN: i32 = 0;
pub const SM_CYSCREEN: i32 = 1;

pub const SRCCOPY: u32 = 0x00CC0020;
pub const CAPTUREBLT: u32 = 0x40000000;
pub const DIB_RGB_COLORS: u32 = 0;
pub const BI_RGB: u32 = 0;

pub const INPUT_MOUSE: DWORD = 0;
pub const INPUT_KEYBOARD: DWORD = 1;

pub const KEYEVENTF_EXTENDEDKEY: DWORD = 0x0001;
pub const KEYEVENTF_KEYUP: DWORD = 0x0002;
pub const KEYEVENTF_UNICODE: DWORD = 0x0004;

pub const MOUSEEVENTF_MOVE: DWORD = 0x0001;
pub const MOUSEEVENTF_LEFTDOWN: DWORD = 0x0002;
pub const MOUSEEVENTF_LEFTUP: DWORD = 0x0004;
pub const MOUSEEVENTF_RIGHTDOWN: DWORD = 0x0008;
pub const MOUSEEVENTF_RIGHTUP: DWORD = 0x0010;
pub const MOUSEEVENTF_MIDDLEDOWN: DWORD = 0x0020;
pub const MOUSEEVENTF_MIDDLEUP: DWORD = 0x0040;
pub const MOUSEEVENTF_WHEEL: DWORD = 0x0800;

pub const PROCESS_QUERY_LIMITED_INFORMATION: DWORD = 0x1000;

pub const DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2: isize = -4;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct POINT {
    pub x: i32,
    pub y: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct RECT {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct MOUSEINPUT {
    pub dx: i32,
    pub dy: i32,
    pub mouseData: DWORD,
    pub dwFlags: DWORD,
    pub time: DWORD,
    pub dwExtraInfo: ULONG_PTR,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct KEYBDINPUT {
    pub wVk: WORD,
    pub wScan: WORD,
    pub dwFlags: DWORD,
    pub time: DWORD,
    pub dwExtraInfo: ULONG_PTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub union INPUTUNION {
    pub mi: MOUSEINPUT,
    pub ki: KEYBDINPUT,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct INPUT {
    pub r#type: DWORD,
    pub u: INPUTUNION,
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(std::mem::size_of::<INPUT>() == 40);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct BITMAPINFOHEADER {
    pub biSize: DWORD,
    pub biWidth: i32,
    pub biHeight: i32,
    pub biPlanes: WORD,
    pub biBitCount: WORD,
    pub biCompression: DWORD,
    pub biSizeImage: DWORD,
    pub biXPelsPerMeter: i32,
    pub biYPelsPerMeter: i32,
    pub biClrUsed: DWORD,
    pub biClrImportant: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct BITMAPINFO {
    pub bmiHeader: BITMAPINFOHEADER,
}

#[link(name = "user32")]
extern "system" {
    pub fn SetCursorPos(x: i32, y: i32) -> BOOL;
    pub fn GetCursorPos(lpPoint: *mut POINT) -> BOOL;
    pub fn GetForegroundWindow() -> HWND;
    pub fn GetWindowTextW(hWnd: HWND, lpString: *mut u16, nMaxCount: i32) -> i32;
    pub fn GetWindowTextLengthW(hWnd: HWND) -> i32;
    pub fn SetWindowTextW(hWnd: HWND, lpString: LPCWSTR) -> BOOL;
    pub fn ShowWindow(hWnd: HWND, nCmdShow: i32) -> BOOL;
    pub fn SetForegroundWindow(hWnd: HWND) -> BOOL;
    pub fn IsIconic(hWnd: HWND) -> BOOL;
    pub fn IsWindowVisible(hWnd: HWND) -> BOOL;
    pub fn EnumWindows(lpEnumFunc: extern "system" fn(HWND, LPARAM) -> BOOL, lParam: LPARAM) -> BOOL;    pub fn GetWindowThreadProcessId(hWnd: HWND, lpdwProcessId: *mut DWORD) -> DWORD;
    pub fn GetSystemMetrics(nIndex: i32) -> i32;
    pub fn SendInput(cInputs: DWORD, pInputs: *const INPUT, cbSize: i32) -> DWORD;
    pub fn SetProcessDpiAwarenessContext(value: isize) -> BOOL;
    pub fn GetDC(hWnd: HWND) -> HDC;
    pub fn ReleaseDC(hWnd: HWND, hDC: HDC) -> i32;
    pub fn GetWindowRect(hWnd: HWND, lpRect: *mut RECT) -> BOOL;
    pub fn IsZoomed(hWnd: HWND) -> BOOL;
    pub fn GetWindowLongW(hWnd: HWND, nIndex: i32) -> i32;
    pub fn GetClassNameW(hWnd: HWND, lpClassName: *mut u16, nMaxCount: i32) -> i32;
    pub fn BringWindowToTop(hWnd: HWND) -> BOOL;
    pub fn SwitchToThisWindow(hWnd: HWND, fAltTab: BOOL);
    pub fn PostMessageW(hWnd: HWND, Msg: u32, wParam: usize, lParam: LPARAM) -> BOOL;
    pub fn LockWorkStation() -> BOOL;
}

#[link(name = "gdi32")]
extern "system" {
    pub fn CreateCompatibleDC(hDC: HDC) -> HDC;
    pub fn CreateCompatibleBitmap(hDC: HDC, nWidth: i32, nHeight: i32) -> HBITMAP;
    pub fn SelectObject(hDC: HDC, hObject: HGDIOBJ) -> HGDIOBJ;
    pub fn StretchBlt(
        hdcDest: HDC,
        nXOriginDest: i32,
        nYOriginDest: i32,
        nWidthDest: i32,
        nHeightDest: i32,
        hdcSrc: HDC,
        nXOriginSrc: i32,
        nYOriginSrc: i32,
        nWidthSrc: i32,
        nHeightSrc: i32,
        dwRop: DWORD,
    ) -> BOOL;
    pub fn GetDIBits(
        hdc: HDC,
        hbm: HBITMAP,
        uStartScan: DWORD,
        cScanLines: DWORD,
        lpvBits: *mut u8,
        lpbi: *mut BITMAPINFO,
        uUsage: DWORD,
    ) -> BOOL;
    pub fn DeleteObject(hObject: HGDIOBJ) -> BOOL;
    pub fn DeleteDC(hDC: HDC) -> BOOL;
}

#[link(name = "kernel32")]
extern "system" {
    pub fn OpenProcess(dwDesiredAccess: DWORD, bInheritHandle: BOOL, dwProcessId: DWORD) -> HANDLE;
    pub fn CloseHandle(hObject: HANDLE) -> BOOL;
    pub fn QueryFullProcessImageNameW(
        hProcess: HANDLE,
        dwFlags: DWORD,
        lpExeName: *mut u16,
        lpdwSize: *mut DWORD,
    ) -> BOOL;
}

#[link(name = "shell32")]
extern "system" {
    pub fn ShellExecuteW(
        hwnd: HWND,
        lpOperation: LPCWSTR,
        lpFile: LPCWSTR,
        lpParameters: LPCWSTR,
        lpDirectory: LPCWSTR,
        nShowCmd: i32) -> HANDLE;
}

#[link(name = "user32")]
extern "system" {
    pub fn GetAncestor(hwnd: HWND, gaFlags: u32) -> HWND;
}

pub const GA_ROOT: u32 = 2;

#[cfg(windows)]
pub type LPARAM = isize;

#[cfg(not(windows))]
pub type LPARAM = isize;

/// Read the window title. Returns an empty string when there is none.
pub fn window_title(hwnd: HWND) -> String {
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; (len + 1) as usize];
        let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        if n <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..n as usize])
    }
}

/// The full path of the process that owns the window.
pub fn process_path(pid: DWORD) -> String {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid);
        if h.is_null() {
            return String::new();
        }
        let mut buf = vec![0u16; 1024];
        let mut size: DWORD = buf.len() as DWORD;
        let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut size);
        CloseHandle(h);
        if ok == 0 {
            return String::new();
        }
        let s = String::from_utf16_lossy(&buf[..size as usize]);
        s.rsplit(['\\', '/']).next().unwrap_or("").to_string()
    }
}
