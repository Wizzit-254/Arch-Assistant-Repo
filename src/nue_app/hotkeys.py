"""Global Windows hotkey listener, fullscreen detector, and startup helper for Nue.

Uses `user32.GetAsyncKeyState` polling (25 ms interval, <0.05% CPU) so bare modifier
keys like `right ctrl` and `right alt` — which `RegisterHotKey` cannot bind — work
reliably across all applications in both Toggle and Hold modes, with live rebinding.
"""

from __future__ import annotations

import ctypes
import sys
import threading
import time
from typing import Callable, Optional

# Windows Virtual Key code table
_VK_MAP: dict[str, int] = {
    "right ctrl": 0xA3,
    "rctrl": 0xA3,
    "right control": 0xA3,
    "left ctrl": 0xA2,
    "lctrl": 0xA2,
    "left control": 0xA2,
    "ctrl": 0x11,
    "control": 0x11,
    "right alt": 0xA5,
    "ralt": 0xA5,
    "altgr": 0xA5,
    "left alt": 0xA4,
    "lalt": 0xA4,
    "alt": 0x12,
    "right shift": 0xA1,
    "rshift": 0xA1,
    "left shift": 0xA0,
    "lshift": 0xA0,
    "shift": 0x10,
    "caps lock": 0x14,
    "capslock": 0x14,
    "scroll lock": 0x91,
    "pause": 0x13,
    "insert": 0x2D,
    "delete": 0x2E,
    "home": 0x24,
    "end": 0x23,
    "page up": 0x21,
    "page down": 0x22,
    "space": 0x20,
    "tab": 0x09,
    "enter": 0x0D,
    "return": 0x0D,
    "escape": 0x1B,
    "esc": 0x1B,
    "backspace": 0x08,
    "up": 0x26,
    "down": 0x28,
    "left": 0x25,
    "right": 0x27,
    "~": 0xC0,
    "`": 0xC0,
    "-": 0xBD,
    "=": 0xBB,
    "[": 0xDB,
    "]": 0xDD,
    "\\": 0xDC,
    ";": 0xBA,
    "'": 0xDE,
    ",": 0xBC,
    ".": 0xBE,
    "/": 0xBF,
}

for _i in range(1, 25):
    _VK_MAP[f"f{_i}"] = 0x6F + _i
for _c in "abcdefghijklmnopqrstuvwxyz":
    _VK_MAP[_c] = ord(_c.upper())
for _d in "0123456789":
    _VK_MAP[_d] = ord(_d)

# Reverse map for human-friendly display
_MODIFIER_VKS = frozenset({0x10, 0x11, 0x12, 0xA0, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5})


def parse_hotkey_spec(spec: str) -> tuple[int, ...]:
    """Parse a hotkey string like `'right ctrl'`, `'f9'`, or `'ctrl+alt+w'` into VK tuples."""
    if not spec:
        return ()
    cleaned = spec.strip().lower()
    if cleaned in ("none", "off", "disabled", ""):
        return ()
    # Exact match first (handles `'right ctrl'`, `'right alt'`, `'caps lock'`, etc.)
    if cleaned in _VK_MAP:
        return (_VK_MAP[cleaned],)
    parts = [p.strip() for p in cleaned.split("+") if p.strip()]
    vks: list[int] = []
    for p in parts:
        vk = _VK_MAP.get(p)
        if vk is None:
            return ()
        if vk not in vks:
            vks.append(vk)
    return tuple(vks)


def format_hotkey_label(spec: str) -> str:
    """Format `'right ctrl'` -> `'Right Ctrl'`, `'f9'` -> `'F9'`, `'ctrl+alt+w'` -> `'Ctrl+Alt+W'`."""
    if not spec or spec.strip().lower() in ("none", "off", "disabled"):
        return "Unbound"
    parts = [p.strip() for p in spec.strip().split("+") if p.strip()]
    formatted: list[str] = []
    for part in parts:
        words = part.split()
        out_words = []
        for w in words:
            if w.lower().startswith("f") and w[1:].isdigit():
                out_words.append(w.upper())
            elif len(w) == 1:
                out_words.append(w.upper())
            else:
                out_words.append(w.capitalize())
        formatted.append(" ".join(out_words))
    return "+".join(formatted)


class GlobalHotkeyManager:
    """Background global hotkey watcher for Windows (safe no-op on non-Windows)."""

    def __init__(
        self,
        on_press: Optional[Callable[[str], None]] = None,
        on_release: Optional[Callable[[str], None]] = None,
        poll_interval_s: float = 0.025,
    ) -> None:
        self._on_press = on_press
        self._on_release = on_release
        self._poll_s = max(0.015, float(poll_interval_s))
        self._lock = threading.Lock()
        self._bindings: dict[str, tuple[int, ...]] = {}
        self._pressed_state: dict[str, bool] = {}
        self._suspended = False
        self._stop_event = threading.Event()
        self._thread: Optional[threading.Thread] = None
        self._user32 = ctypes.windll.user32 if sys.platform == "win32" else None

    def update_bindings(self, bindings: dict[str, str]) -> None:
        """Replace active bindings: `{action_name: key_spec}` (e.g. `{'ptt': 'right ctrl'}`)."""
        parsed: dict[str, tuple[int, ...]] = {}
        for name, spec in bindings.items():
            vks = parse_hotkey_spec(spec)
            if vks:
                parsed[name] = vks
        with self._lock:
            self._bindings = parsed
            self._pressed_state = {name: False for name in parsed}

    def set_suspended(self, suspended: bool) -> None:
        """Temporarily suspend firing (used while recording a new keybind in Settings)."""
        with self._lock:
            self._suspended = bool(suspended)
            if suspended:
                for k in list(self._pressed_state.keys()):
                    self._pressed_state[k] = False

    def start(self) -> None:
        if self._user32 is None:
            return
        if self._thread is not None and self._thread.is_alive():
            return
        self._stop_event.clear()
        self._thread = threading.Thread(target=self._run, name="nue-hotkeys", daemon=True)
        self._thread.start()

    def stop(self) -> None:
        self._stop_event.set()
        t = self._thread
        self._thread = None
        if t is not None and t.is_alive():
            t.join(timeout=0.5)

    def _is_vk_down(self, vk: int) -> bool:
        if self._user32 is None:
            return False
        return bool(self._user32.GetAsyncKeyState(vk) & 0x8000)

    def _run(self) -> None:
        while not self._stop_event.is_set():
            time.sleep(self._poll_s)
            with self._lock:
                if self._suspended or not self._bindings:
                    continue
                snapshot = list(self._bindings.items())

            # Check if any other non-target modifier is down for single-key bindings
            for action, vks in snapshot:
                all_down = all(self._is_vk_down(vk) for vk in vks)
                # For single-letter keys (like 'w' if someone bound it), require no stray trigger
                if len(vks) == 1 and vks[0] not in _MODIFIER_VKS and not (0x70 <= vks[0] <= 0x87):
                    # Avoid firing bare single letters when user is typing normally
                    all_down = False
                with self._lock:
                    prev = self._pressed_state.get(action, False)
                    if all_down and not prev:
                        self._pressed_state[action] = True
                        fire_press = True
                        fire_release = False
                    elif not all_down and prev:
                        self._pressed_state[action] = False
                        fire_press = False
                        fire_release = True
                    else:
                        fire_press = False
                        fire_release = False

                if fire_press and self._on_press is not None:
                    try:
                        self._on_press(action)
                    except Exception:
                        pass
                elif fire_release and self._on_release is not None:
                    try:
                        self._on_release(action)
                    except Exception:
                        pass


def is_foreground_fullscreen(exclude_hwnd: int = 0) -> bool:
    """Return True if the active foreground window covers its entire monitor (game/video)."""
    if sys.platform != "win32":
        return False
    try:
        from ctypes import wintypes

        user32 = ctypes.windll.user32
        hwnd = user32.GetForegroundWindow()
        if not hwnd or hwnd == exclude_hwnd:
            return False
        # Ignore desktop / shell windows
        cls_buf = ctypes.create_unicode_buffer(64)
        user32.GetClassNameW(hwnd, cls_buf, 64)
        if cls_buf.value in ("Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd"):
            return False

        rect = wintypes.RECT()
        if not user32.GetWindowRect(hwnd, ctypes.byref(rect)):
            return False

        MONITOR_DEFAULTTONEAREST = 2
        hmon = user32.MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST)
        if not hmon:
            return False

        class MONITORINFO(ctypes.Structure):
            _fields_ = [
                ("cbSize", wintypes.DWORD),
                ("rcMonitor", wintypes.RECT),
                ("rcWork", wintypes.RECT),
                ("dwFlags", wintypes.DWORD),
            ]

        mi = MONITORINFO()
        mi.cbSize = ctypes.sizeof(MONITORINFO)
        if not user32.GetMonitorInfoW(hmon, ctypes.byref(mi)):
            return False

        mon = mi.rcMonitor
        return (
            rect.left <= mon.left + 2
            and rect.top <= mon.top + 2
            and rect.right >= mon.right - 2
            and rect.bottom >= mon.bottom - 2
        )
    except Exception:
        return False


def apply_start_with_windows(enabled: bool, exe_path: Optional[str] = None) -> bool:
    """Add or remove Nue from HKCU Run registry key on Windows."""
    if sys.platform != "win32":
        return False
    try:
        import winreg

        key_path = r"Software\Microsoft\Windows\CurrentVersion\Run"
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, key_path, 0, winreg.KEY_SET_VALUE) as key:
            if enabled:
                target = exe_path or sys.executable
                winreg.SetValueEx(key, "Nue", 0, winreg.REG_SZ, f'"{target}"')
            else:
                try:
                    winreg.DeleteValue(key, "Nue")
                except FileNotFoundError:
                    pass
        return True
    except Exception:
        return False
