"""Cross-platform adapter interface & Windows desktop automation implementation for Nue.

Includes strict privacy blocklist enforcement (password managers, private browsing,
secure desktop), offline Windows.Media.Ocr OCR, UI Automation inspection, allowlisted
Start Menu / Registry app launching, media/SMTC & volume control, and clipboard-safe
Unicode dictation insertion.
"""

from __future__ import annotations

import abc
import base64
import ctypes
import difflib
import io
import os
import subprocess
import sys
import tempfile
import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Optional

from .config import assert_egress_allowed


PRIVACY_BLOCKED_TOKENS: tuple[str, ...] = (
    "1password",
    "bitwarden",
    "keepass",
    "keepassxc",
    "lastpass",
    "dashlane",
    "keeper",
    "enpass",
    "nordpass",
    "protonpass",
    "incognito",
    "inprivate",
    "private browsing",
    "consent.exe",
    "logonui.exe",
    "credentialuibroker.exe",
    "lockapp.exe",
)


def is_window_blocked(title: str, process_name: str = "") -> tuple[bool, Optional[str]]:
    """Return `(True, matched_token)` if the window/process is on the privacy blocklist."""
    combined = f"{title or ''} {process_name or ''}".lower()
    for token in PRIVACY_BLOCKED_TOKENS:
        if token in combined:
            return True, token
    return False, None


@dataclass
class WindowInfo:
    title: str
    process_name: str
    pid: int = 0
    rect: Optional[tuple[int, int, int, int]] = None
    uia_text: str = ""
    blocked: bool = False
    blocked_reason: Optional[str] = None


@dataclass
class ScreenCaptureResult:
    ok: bool
    image: Any = None  # PIL.Image.Image when ok=True
    png_bytes: bytes = b""
    window: Optional[WindowInfo] = None
    blocked: bool = False
    code: str = "OK"
    message: str = ""
    saved_path: Optional[str] = None


@dataclass(frozen=True)
class AppEntry:
    name: str
    launch_target: str
    source: str  # "start_menu" | "app_paths" | "inbox" | "applications"
    aliases: tuple[str, ...] = ()


@dataclass
class ActionResult:
    ok: bool
    code: str = "OK"
    message: str = ""
    data: dict[str, Any] = field(default_factory=dict)


class PlatformAdapter(abc.ABC):
    """Shared desktop automation interface across Windows and macOS."""

    @abc.abstractmethod
    def inspect_active_window(self, include_uia_text: bool = False) -> WindowInfo:
        raise NotImplementedError

    @abc.abstractmethod
    def capture_screen(
        self,
        active_window_only: bool = True,
        save_path: Optional[Path] = None,
    ) -> ScreenCaptureResult:
        raise NotImplementedError

    @abc.abstractmethod
    def ocr_image(self, image: Any) -> str:
        raise NotImplementedError

    @abc.abstractmethod
    def list_apps(self, refresh: bool = False) -> list[AppEntry]:
        raise NotImplementedError

    @abc.abstractmethod
    def launch_app(self, query: str) -> ActionResult:
        raise NotImplementedError

    @abc.abstractmethod
    def switch_to_app(self, query: str) -> ActionResult:
        raise NotImplementedError

    @abc.abstractmethod
    def close_active_window(self) -> ActionResult:
        raise NotImplementedError

    @abc.abstractmethod
    def media_control(self, action: str, offline_only: bool = True) -> ActionResult:
        raise NotImplementedError

    @abc.abstractmethod
    def volume_control(self, action: str, value: Optional[int] = None) -> ActionResult:
        raise NotImplementedError

    @abc.abstractmethod
    def dictate_text(self, text: str) -> ActionResult:
        raise NotImplementedError

    @abc.abstractmethod
    def fill_active_field(self, text: str, clear_first: bool = False) -> ActionResult:
        raise NotImplementedError

    @abc.abstractmethod
    def scroll(self, direction: str, amount: int = 3) -> ActionResult:
        raise NotImplementedError

    def open_url(self, url: str, offline_only: bool = False) -> ActionResult:
        """Open a validated http/https URL in the user's default browser."""
        return ActionResult(ok=False, code="NOT_SUPPORTED", message="URL opening is not supported on this adapter.")

    def press_keys(self, combo: str) -> ActionResult:
        """Send a safe keyboard shortcut or key press (e.g. 'enter', 'ctrl+c', 'ctrl+s')."""
        return ActionResult(ok=False, code="NOT_SUPPORTED", message="Key press is not supported on this adapter.")

    def system_summary(self) -> ActionResult:
        """Return a concise local hardware/battery summary (CPU, RAM, disk, battery)."""
        return ActionResult(ok=False, code="NOT_SUPPORTED", message="System summary is not supported on this adapter.")

    def find_ui_control(self, query: str) -> ActionResult:
        """Locate a matching UI control in the foreground window and return its bounding box."""
        return ActionResult(ok=False, code="NOT_SUPPORTED", message="UI element inspection is not supported on this adapter.")

    def click_ui_control(self, query: str) -> ActionResult:
        """Click a safe UI control in the foreground window by name (blocks destructive/payment buttons)."""
        return ActionResult(ok=False, code="NOT_SUPPORTED", message="UI element clicking is not supported on this adapter.")

    def fill_ui_field(self, field_query: str, value: str) -> ActionResult:
        """Focus a matching UI input field in the foreground window and enter text."""
        return ActionResult(ok=False, code="NOT_SUPPORTED", message="UI field filling is not supported on this adapter.")

    def read_selected_text(self) -> ActionResult:
        """Read currently highlighted text in the active window while preserving clipboard contents."""
        return ActionResult(ok=False, code="NOT_SUPPORTED", message="Reading selected text is not supported on this adapter.")

    def read_clipboard_text(self) -> str:
        """Return current plain-text clipboard contents (used for Teleprompter script loading)."""
        return ""

    def set_window_exclude_from_capture(self, hwnd: int, exclude: bool) -> bool:
        """Exclude or include a top-level window handle from desktop screen capture."""
        return False


def _trigrams(s: str) -> set[str]:
    clean = f"  {s.lower().strip()}  "
    if len(clean) < 3:
        return {clean}
    return {clean[i : i + 3] for i in range(len(clean) - 2)}


def match_app_entry(query: str, apps: list[AppEntry], min_score: float = 0.55) -> Optional[AppEntry]:
    """Fuzzy-match an application name against allowlisted discovered apps."""
    q = (query or "").strip().lower()
    if not q or not apps:
        return None

    q_tri = _trigrams(q)
    best: Optional[AppEntry] = None
    best_score = 0.0

    for entry in apps:
        candidates = (entry.name,) + entry.aliases
        for cand in candidates:
            c = cand.strip().lower()
            if not c:
                continue
            if q == c:
                return entry
            if c.startswith(q) or q.startswith(c):
                score = 0.92 - min(0.15, abs(len(c) - len(q)) * 0.01)
            elif q in c:
                score = 0.84 - min(0.15, (len(c) - len(q)) * 0.008)
            else:
                c_tri = _trigrams(c)
                union = len(q_tri | c_tri) or 1
                jacc = len(q_tri & c_tri) / union
                ratio = difflib.SequenceMatcher(None, q, c).ratio()
                score = 0.55 * ratio + 0.45 * jacc

            if score > best_score:
                best_score = score
                best = entry

    return best if best_score >= min_score else None


# ── Windows-only helpers ─────────────────────────────────────────────────────

def _run_powershell_encoded(script: str, timeout: float = 8.0) -> tuple[int, str, str]:
    """Execute a fixed read-only PowerShell script using UTF-16LE -EncodedCommand."""
    encoded = base64.b64encode(script.encode("utf-16-le")).decode("ascii")
    creationflags = getattr(subprocess, "CREATE_NO_WINDOW", 0)
    try:
        proc = subprocess.run(
            [
                "powershell.exe",
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-EncodedCommand",
                encoded,
            ],
            capture_output=True,
            text=True,
            timeout=timeout,
            creationflags=creationflags,
        )
        return proc.returncode, (proc.stdout or "").strip(), (proc.stderr or "").strip()
    except Exception as exc:
        return 1, "", str(exc)


_WIN_UIA_SCRIPT = r"""
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
$el = [System.Windows.Automation.AutomationElement]::FocusedElement
if ($null -eq $el) { exit 0 }
$root = $el
$walker = [System.Windows.Automation.TreeWalker]::ControlViewWalker
for ($i = 0; $i -lt 6; $i++) {
    $parent = $walker.GetParent($root)
    if ($null -eq $parent -or $parent -eq [System.Windows.Automation.AutomationElement]::RootElement) { break }
    $root = $parent
}
$cond = [System.Windows.Automation.Condition]::TrueCondition
$nodes = $root.FindAll([System.Windows.Automation.TreeScope]::Descendants, $cond)
$out = New-Object System.Collections.Generic.List[string]
$limit = [Math]::Min($nodes.Count, 120)
for ($i = 0; $i -lt $limit; $i++) {
    $n = $nodes.Item($i)
    $name = $n.Current.Name
    if (-not [string]::IsNullOrWhiteSpace($name)) {
        $out.Add($name.Trim())
    }
    try {
        $vp = $null
        if ($n.TryGetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern, [ref]$vp)) {
            $val = $vp.Current.Value
            if (-not [string]::IsNullOrWhiteSpace($val) -and $val.Length -lt 500) {
                $out.Add($val.Trim())
            }
        }
    } catch {}
}
($out | Select-Object -Unique) -join "`n"
"""

_WIN_SMTC_SCRIPT = r"""
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Runtime.WindowsRuntime
$null = [Windows.Media.Control.GlobalSystemMediaTransportControlsSessionManager, Windows.Media.Control, ContentType=WindowsRuntime]
$asTaskGeneric = ([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object {
    $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1'
})[0]
function Await-WinRT($op, $resultType) {
    $m = $asTaskGeneric.MakeGenericMethod($resultType)
    $t = $m.Invoke($null, @($op))
    $t.Wait(3000) | Out-Null
    return $t.Result
}
$mgr = Await-WinRT ([Windows.Media.Control.GlobalSystemMediaTransportControlsSessionManager]::RequestAsync()) ([Windows.Media.Control.GlobalSystemMediaTransportControlsSessionManager])
$sess = $mgr.GetCurrentSession()
if ($null -eq $sess) { Write-Output 'NONE'; exit 0 }
$props = Await-WinRT ($sess.TryGetMediaPropertiesAsync()) ([Windows.Media.Control.GlobalSystemMediaTransportControlsSessionMediaProperties])
$info = $sess.GetPlaybackInfo()
$status = $info.PlaybackStatus.ToString()
Write-Output ("{0} | {1} | {2}" -f $props.Title, $props.Artist, $status)
"""


def _build_win_ocr_script(image_path: str) -> str:
    # Escape single quotes for PowerShell single-quoted literal
    safe_path = image_path.replace("'", "''")
    return rf"""
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Runtime.WindowsRuntime
$null = [Windows.Storage.StorageFile, Windows.Storage, ContentType=WindowsRuntime]
$null = [Windows.Graphics.Imaging.BitmapDecoder, Windows.Graphics.Imaging, ContentType=WindowsRuntime]
$null = [Windows.Media.Ocr.OcrEngine, Windows.Media.Ocr, ContentType=WindowsRuntime]
$asTaskGeneric = ([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object {{
    $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1'
}})[0]
function Await-WinRT($op, $resultType) {{
    $m = $asTaskGeneric.MakeGenericMethod($resultType)
    $t = $m.Invoke($null, @($op))
    $t.Wait(8000) | Out-Null
    return $t.Result
}}
$file = Await-WinRT ([Windows.Storage.StorageFile]::GetFileFromPathAsync('{safe_path}')) ([Windows.Storage.StorageFile])
$stream = Await-WinRT ($file.OpenAsync([Windows.Storage.FileAccessMode]::Read)) ([Windows.Storage.Streams.IRandomAccessStream])
$decoder = Await-WinRT ([Windows.Graphics.Imaging.BitmapDecoder]::CreateAsync($stream)) ([Windows.Graphics.Imaging.BitmapDecoder])
$bitmap = Await-WinRT ($decoder.GetSoftwareBitmapAsync()) ([Windows.Graphics.Imaging.SoftwareBitmap])
$engine = [Windows.Media.Ocr.OcrEngine]::TryCreateFromUserProfileLanguages()
if ($null -eq $engine) {{ exit 0 }}
$result = Await-WinRT ($engine.RecognizeAsync($bitmap)) ([Windows.Media.Ocr.OcrResult])
Write-Output $result.Text
"""


# Win32 SendInput structs for clipboard-safe Unicode typing & wheel scrolling
if sys.platform == "win32":
    _ULONG_PTR = ctypes.c_uint64 if ctypes.sizeof(ctypes.c_void_p) == 8 else ctypes.c_uint32

    class _MOUSEINPUT(ctypes.Structure):
        _fields_ = [
            ("dx", ctypes.c_long),
            ("dy", ctypes.c_long),
            ("mouseData", ctypes.c_uint32),
            ("dwFlags", ctypes.c_uint32),
            ("time", ctypes.c_uint32),
            ("dwExtraInfo", _ULONG_PTR),
        ]

    class _KEYBDINPUT(ctypes.Structure):
        _fields_ = [
            ("wVk", ctypes.c_uint16),
            ("wScan", ctypes.c_uint16),
            ("dwFlags", ctypes.c_uint32),
            ("time", ctypes.c_uint32),
            ("dwExtraInfo", _ULONG_PTR),
        ]

    class _HARDWAREINPUT(ctypes.Structure):
        _fields_ = [
            ("uMsg", ctypes.c_uint32),
            ("wParamL", ctypes.c_uint16),
            ("wParamH", ctypes.c_uint16),
        ]

    class _INPUT_UNION(ctypes.Union):
        _fields_ = [("mi", _MOUSEINPUT), ("ki", _KEYBDINPUT), ("hi", _HARDWAREINPUT)]

    class _INPUT(ctypes.Structure):
        _fields_ = [("type", ctypes.c_uint32), ("union", _INPUT_UNION)]

    _INPUT_MOUSE = 0
    _INPUT_KEYBOARD = 1
    _KEYEVENTF_KEYUP = 0x0002
    _KEYEVENTF_UNICODE = 0x0004
    _MOUSEEVENTF_WHEEL = 0x0800
    _WHEEL_DELTA = 120

    _VK_VOLUME_MUTE = 0xAD
    _VK_VOLUME_DOWN = 0xAE
    _VK_VOLUME_UP = 0xAF
    _VK_MEDIA_NEXT_TRACK = 0xB0
    _VK_MEDIA_PREV_TRACK = 0xB1
    _VK_MEDIA_STOP = 0xB2
    _VK_MEDIA_PLAY_PAUSE = 0xB3
    _VK_CONTROL = 0x11
    _VK_A = 0x41
    _VK_BACK = 0x08


def _win_send_vk(vk: int, count: int = 1) -> None:
    if sys.platform != "win32":
        return
    user32 = ctypes.windll.user32
    for _ in range(max(1, count)):
        down = _INPUT(type=_INPUT_KEYBOARD, union=_INPUT_UNION(ki=_KEYBDINPUT(wVk=vk, wScan=0, dwFlags=0)))
        up = _INPUT(
            type=_INPUT_KEYBOARD,
            union=_INPUT_UNION(ki=_KEYBDINPUT(wVk=vk, wScan=0, dwFlags=_KEYEVENTF_KEYUP)),
        )
        arr = (_INPUT * 2)(down, up)
        user32.SendInput(2, ctypes.byref(arr), ctypes.sizeof(_INPUT))
        time.sleep(0.015)


def _win_send_unicode_text(text: str) -> int:
    """Type Unicode text directly into the focused control without touching the clipboard."""
    if sys.platform != "win32" or not text:
        return 0
    user32 = ctypes.windll.user32
    events: list[_INPUT] = []
    # Encode as UTF-16LE code units so surrogate pairs work safely
    utf16 = text.encode("utf-16-le")
    for idx in range(0, len(utf16), 2):
        code_unit = int.from_bytes(utf16[idx : idx + 2], "little")
        if code_unit == 0x000A:  # newline -> Enter
            events.append(_INPUT(type=_INPUT_KEYBOARD, union=_INPUT_UNION(ki=_KEYBDINPUT(wVk=0x0D, wScan=0, dwFlags=0))))
            events.append(
                _INPUT(
                    type=_INPUT_KEYBOARD,
                    union=_INPUT_UNION(ki=_KEYBDINPUT(wVk=0x0D, wScan=0, dwFlags=_KEYEVENTF_KEYUP)),
                )
            )
            continue
        if code_unit == 0x000D:
            continue
        events.append(
            _INPUT(
                type=_INPUT_KEYBOARD,
                union=_INPUT_UNION(ki=_KEYBDINPUT(wVk=0, wScan=code_unit, dwFlags=_KEYEVENTF_UNICODE)),
            )
        )
        events.append(
            _INPUT(
                type=_INPUT_KEYBOARD,
                union=_INPUT_UNION(
                    ki=_KEYBDINPUT(wVk=0, wScan=code_unit, dwFlags=_KEYEVENTF_UNICODE | _KEYEVENTF_KEYUP)
                ),
            )
        )

    if not events:
        return 0
    # Send in moderate batches to avoid overflowing the input queue
    sent_total = 0
    batch_size = 64
    for i in range(0, len(events), batch_size):
        batch = events[i : i + batch_size]
        arr = (_INPUT * len(batch))(*batch)
        sent = int(user32.SendInput(len(batch), ctypes.byref(arr), ctypes.sizeof(_INPUT)))
        sent_total += sent
        time.sleep(0.005)
    return sent_total


def _win_send_wheel(delta: int) -> None:
    if sys.platform != "win32":
        return
    user32 = ctypes.windll.user32
    inp = _INPUT(
        type=_INPUT_MOUSE,
        union=_INPUT_UNION(
            mi=_MOUSEINPUT(dx=0, dy=0, mouseData=ctypes.c_uint32(delta).value, dwFlags=_MOUSEEVENTF_WHEEL)
        ),
    )
    user32.SendInput(1, ctypes.byref(inp), ctypes.sizeof(_INPUT))


def _win_select_all_and_delete() -> None:
    if sys.platform != "win32":
        return
    user32 = ctypes.windll.user32
    seq = [
        _INPUT(type=_INPUT_KEYBOARD, union=_INPUT_UNION(ki=_KEYBDINPUT(wVk=_VK_CONTROL, dwFlags=0))),
        _INPUT(type=_INPUT_KEYBOARD, union=_INPUT_UNION(ki=_KEYBDINPUT(wVk=_VK_A, dwFlags=0))),
        _INPUT(type=_INPUT_KEYBOARD, union=_INPUT_UNION(ki=_KEYBDINPUT(wVk=_VK_A, dwFlags=_KEYEVENTF_KEYUP))),
        _INPUT(type=_INPUT_KEYBOARD, union=_INPUT_UNION(ki=_KEYBDINPUT(wVk=_VK_CONTROL, dwFlags=_KEYEVENTF_KEYUP))),
        _INPUT(type=_INPUT_KEYBOARD, union=_INPUT_UNION(ki=_KEYBDINPUT(wVk=_VK_BACK, dwFlags=0))),
        _INPUT(type=_INPUT_KEYBOARD, union=_INPUT_UNION(ki=_KEYBDINPUT(wVk=_VK_BACK, dwFlags=_KEYEVENTF_KEYUP))),
    ]
    arr = (_INPUT * len(seq))(*seq)
    user32.SendInput(len(seq), ctypes.byref(arr), ctypes.sizeof(_INPUT))
    time.sleep(0.02)


class WindowsPlatformAdapter(PlatformAdapter):
    """First-party Windows desktop adapter for Nue."""

    def __init__(self, spotless_base_url: str = "http://127.0.0.1:9332") -> None:
        self.spotless_base_url = spotless_base_url.rstrip("/")
        self._app_cache: list[AppEntry] = []
        self._app_cache_ts: float = 0.0

    def inspect_active_window(self, include_uia_text: bool = False) -> WindowInfo:
        if sys.platform != "win32":
            return WindowInfo(title="", process_name="", blocked=False)

        import psutil
        import win32gui
        import win32process

        hwnd = win32gui.GetForegroundWindow()
        title = win32gui.GetWindowText(hwnd) if hwnd else ""
        pid = 0
        proc_name = ""
        rect: Optional[tuple[int, int, int, int]] = None

        if hwnd:
            try:
                _, pid = win32process.GetWindowThreadProcessId(hwnd)
            except Exception:
                pid = 0
            try:
                if pid > 0:
                    proc_name = psutil.Process(pid).name()
            except Exception:
                proc_name = ""
            try:
                r = win32gui.GetWindowRect(hwnd)
                if r and (r[2] - r[0]) > 20 and (r[3] - r[1]) > 20:
                    rect = (int(r[0]), int(r[1]), int(r[2]), int(r[3]))
            except Exception:
                rect = None

        blocked, reason = is_window_blocked(title, proc_name)
        uia_text = ""
        if include_uia_text and not blocked:
            rc, out, _ = _run_powershell_encoded(_WIN_UIA_SCRIPT, timeout=4.0)
            if rc == 0 and out:
                uia_text = out[:6000]

        return WindowInfo(
            title=title,
            process_name=proc_name,
            pid=int(pid),
            rect=rect,
            uia_text=uia_text,
            blocked=blocked,
            blocked_reason=reason,
        )

    def capture_screen(
        self,
        active_window_only: bool = True,
        save_path: Optional[Path] = None,
    ) -> ScreenCaptureResult:
        if sys.platform != "win32":
            return ScreenCaptureResult(ok=False, code="NOT_SUPPORTED", message="Windows capture requires Windows.")

        win = self.inspect_active_window(include_uia_text=False)
        if win.blocked:
            return ScreenCaptureResult(
                ok=False,
                window=win,
                blocked=True,
                code="PRIVACY_BLOCKED",
                message=f"Screen capture blocked for privacy ({win.blocked_reason}).",
            )

        from PIL import ImageGrab

        bbox = win.rect if (active_window_only and win.rect) else None
        try:
            img = ImageGrab.grab(bbox=bbox, all_screens=True)
        except Exception:
            img = ImageGrab.grab()

        buf = io.BytesIO()
        img.save(buf, format="PNG")
        png_bytes = buf.getvalue()

        saved_str: Optional[str] = None
        if save_path is not None:
            save_path.parent.mkdir(parents=True, exist_ok=True)
            save_path.write_bytes(png_bytes)
            saved_str = str(save_path)

        return ScreenCaptureResult(
            ok=True,
            image=img,
            png_bytes=png_bytes,
            window=win,
            blocked=False,
            code="OK",
            message="Screen captured.",
            saved_path=saved_str,
        )

    def ocr_image(self, image: Any) -> str:
        """Run 100% offline Windows.Media.Ocr on a PIL Image (temp file deleted immediately)."""
        if sys.platform != "win32" or image is None:
            return ""
        with tempfile.TemporaryDirectory(prefix="nue_ocr_") as tmpdir:
            img_path = Path(tmpdir) / "frame.png"
            image.save(img_path, format="PNG")
            script = _build_win_ocr_script(str(img_path))
            rc, out, _ = _run_powershell_encoded(script, timeout=10.0)
            return out.strip() if rc == 0 else ""

    def list_apps(self, refresh: bool = False) -> list[AppEntry]:
        now = time.monotonic()
        if not refresh and self._app_cache and (now - self._app_cache_ts) < 60.0:
            return list(self._app_cache)

        apps: dict[str, AppEntry] = {}

        def _register(entry: AppEntry) -> None:
            key = entry.name.lower().strip()
            if key and key not in apps:
                apps[key] = entry

        # 1. Start Menu shortcuts (User + Common)
        start_dirs = [
            Path(os.environ.get("APPDATA", "")) / "Microsoft" / "Windows" / "Start Menu" / "Programs",
            Path(os.environ.get("PROGRAMDATA", r"C:\ProgramData"))
            / "Microsoft"
            / "Windows"
            / "Start Menu"
            / "Programs",
        ]
        for sdir in start_dirs:
            try:
                if not sdir.is_dir():
                    continue
                lnks = list(sdir.rglob("*.lnk"))
            except OSError:
                continue
            for lnk in lnks:
                name = lnk.stem.strip()
                low = name.lower()
                if not name or any(skip in low for skip in ("uninstall", "readme", "help", "manual")):
                    continue
                _register(AppEntry(name=name, launch_target=str(lnk), source="start_menu"))

        # 2. Windows App Paths Registry (HKCU & HKLM)
        if sys.platform == "win32":
            import winreg

            subkey = r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths"
            for hive in (winreg.HKEY_CURRENT_USER, winreg.HKEY_LOCAL_MACHINE):
                try:
                    with winreg.OpenKey(hive, subkey) as root:
                        count = winreg.QueryInfoKey(root)[0]
                        for idx in range(count):
                            exe_key = winreg.EnumKey(root, idx)
                            try:
                                with winreg.OpenKey(root, exe_key) as app_k:
                                    val, _ = winreg.QueryValueEx(app_k, "")
                                    exe_path = str(val).strip().strip('"')
                                    if exe_path and Path(exe_path).is_file():
                                        stem = Path(exe_key).stem
                                        _register(
                                            AppEntry(
                                                name=stem,
                                                launch_target=exe_path,
                                                source="app_paths",
                                                aliases=(exe_key.lower(),),
                                            )
                                        )
                            except OSError:
                                continue
                except OSError:
                    continue

        # 3. Allowlisted inbox Windows apps
        inbox_specs = [
            ("Notepad", "notepad.exe", ("text editor",)),
            ("Calculator", "calc.exe", ("calc",)),
            ("Paint", "mspaint.exe", ("ms paint",)),
            ("File Explorer", "explorer.exe", ("explorer", "files")),
            ("Command Prompt", "cmd.exe", ("cmd", "terminal")),
            ("Task Manager", "taskmgr.exe", ("taskmgr",)),
            ("Settings", "ms-settings:", ("windows settings", "system settings")),
            ("Windows Terminal", "wt.exe", ("terminal",)),
        ]
        for name, target, aliases in inbox_specs:
            _register(AppEntry(name=name, launch_target=target, source="inbox", aliases=aliases))

        # Common friendly aliases for major installed apps (only attached to discovered entries)
        friendly_aliases = {
            "google chrome": ("chrome", "browser"),
            "microsoft edge": ("edge",),
            "mozilla firefox": ("firefox",),
            "visual studio code": ("vs code", "vscode", "code"),
            "spotify": ("spotless", "music"),
        }
        enriched: list[AppEntry] = []
        for entry in apps.values():
            low = entry.name.lower()
            extra = friendly_aliases.get(low, ())
            if extra:
                enriched.append(
                    AppEntry(
                        name=entry.name,
                        launch_target=entry.launch_target,
                        source=entry.source,
                        aliases=tuple(dict.fromkeys(entry.aliases + extra)),
                    )
                )
            else:
                enriched.append(entry)

        self._app_cache = sorted(enriched, key=lambda e: e.name.lower())
        self._app_cache_ts = now
        return list(self._app_cache)

    def launch_app(self, query: str) -> ActionResult:
        if sys.platform != "win32":
            return ActionResult(ok=False, code="NOT_SUPPORTED", message="Windows app launch requires Windows.")

        apps = self.list_apps()
        match = match_app_entry(query, apps)
        if match is None:
            return ActionResult(
                ok=False,
                code="APP_NOT_FOUND",
                message=f"Could not find an installed allowlisted app matching '{query}'.",
            )

        import psutil

        before_pids = set(psutil.pids())
        before_hwnd = 0
        try:
            import win32gui

            before_hwnd = win32gui.GetForegroundWindow()
        except Exception:
            pass

        try:
            os.startfile(match.launch_target)
        except Exception as exc:
            return ActionResult(ok=False, code="LAUNCH_FAILED", message=f"Failed to launch {match.name}: {exc}")

        # Verify process or foreground window change up to 2.0s
        verified = False
        deadline = time.monotonic() + 2.0
        while time.monotonic() < deadline:
            time.sleep(0.15)
            after_pids = set(psutil.pids())
            if after_pids - before_pids:
                verified = True
                break
            try:
                import win32gui

                if win32gui.GetForegroundWindow() != before_hwnd:
                    verified = True
                    break
            except Exception:
                pass

        return ActionResult(
            ok=True,
            code="OK",
            message=f"Opened {match.name}." if verified else f"Launched {match.name}.",
            data={"app_name": match.name, "source": match.source, "verified": verified},
        )

    def switch_to_app(self, query: str) -> ActionResult:
        if sys.platform != "win32":
            return ActionResult(ok=False, code="NOT_SUPPORTED", message="Requires Windows.")

        import psutil
        import win32con
        import win32gui
        import win32process

        q = (query or "").strip().lower()
        if not q:
            return ActionResult(ok=False, code="INVALID_QUERY", message="Specify an app to switch to.")

        matches: list[tuple[int, str]] = []

        def _enum_cb(hwnd: int, _extra) -> bool:
            if not win32gui.IsWindowVisible(hwnd):
                return True
            title = (win32gui.GetWindowText(hwnd) or "").strip()
            if not title:
                return True
            proc_name = ""
            try:
                _, pid = win32process.GetWindowThreadProcessId(hwnd)
                proc_name = psutil.Process(pid).name().lower()
            except Exception:
                pass
            if q in title.lower() or q in proc_name:
                matches.append((hwnd, title))
            return True

        win32gui.EnumWindows(_enum_cb, None)
        if not matches:
            return ActionResult(ok=False, code="WINDOW_NOT_FOUND", message=f"No open window matched '{query}'.")

        hwnd, title = matches[0]
        try:
            if win32gui.IsIconic(hwnd):
                win32gui.ShowWindow(hwnd, win32con.SW_RESTORE)
            win32gui.SetForegroundWindow(hwnd)
            return ActionResult(ok=True, code="OK", message=f"Switched to {title}.", data={"title": title})
        except Exception as exc:
            return ActionResult(ok=False, code="SWITCH_FAILED", message=f"Could not focus '{title}': {exc}")

    def close_active_window(self) -> ActionResult:
        if sys.platform != "win32":
            return ActionResult(ok=False, code="NOT_SUPPORTED", message="Requires Windows.")

        import win32con
        import win32gui

        win = self.inspect_active_window()
        if not win.title or win.process_name.lower() in {"explorer.exe", "shellexperiencehost.exe"}:
            return ActionResult(ok=False, code="PROTECTED_WINDOW", message="Refused to close system shell window.")
        hwnd = win32gui.GetForegroundWindow()
        if not hwnd:
            return ActionResult(ok=False, code="NO_WINDOW", message="No active window to close.")
        win32gui.PostMessage(hwnd, win32con.WM_CLOSE, 0, 0)
        return ActionResult(ok=True, code="OK", message=f"Closed '{win.title}'.", data={"title": win.title})

    def media_control(self, action: str, offline_only: bool = True) -> ActionResult:
        act = (action or "").strip().lower()
        if act in {"now_playing", "what_is_playing", "status"}:
            # 1. Check thin localhost Spotless bridge if local engine is reachable (loopback-only!)
            spotless_info = self._probe_local_spotless(offline_only=offline_only)
            if spotless_info:
                return ActionResult(ok=True, code="OK", message=spotless_info, data={"source": "spotless_bridge"})
            # 2. Query Windows SMTC offline
            if sys.platform == "win32":
                rc, out, _ = _run_powershell_encoded(_WIN_SMTC_SCRIPT, timeout=4.0)
                if rc == 0 and out and out != "NONE":
                    parts = [p.strip() for p in out.split("|")]
                    title = parts[0] if len(parts) > 0 else ""
                    artist = parts[1] if len(parts) > 1 else ""
                    status = parts[2] if len(parts) > 2 else ""
                    desc = f"{title} by {artist} ({status})".strip() if artist else f"{title} ({status})".strip()
                    return ActionResult(ok=True, code="OK", message=f"Now playing: {desc}", data={"source": "smtc"})
            return ActionResult(ok=True, code="NO_MEDIA", message="Nothing is currently playing.")

        if sys.platform != "win32":
            return ActionResult(ok=False, code="NOT_SUPPORTED", message="Media key dispatch requires Windows.")

        vk_map = {
            "play": _VK_MEDIA_PLAY_PAUSE,
            "pause": _VK_MEDIA_PLAY_PAUSE,
            "toggle": _VK_MEDIA_PLAY_PAUSE,
            "resume": _VK_MEDIA_PLAY_PAUSE,
            "next": _VK_MEDIA_NEXT_TRACK,
            "previous": _VK_MEDIA_PREV_TRACK,
            "prev": _VK_MEDIA_PREV_TRACK,
            "stop": _VK_MEDIA_STOP,
        }
        vk = vk_map.get(act)
        if vk is None:
            return ActionResult(ok=False, code="UNKNOWN_MEDIA_ACTION", message=f"Unsupported media action '{action}'.")

        _win_send_vk(vk, count=1)
        labels = {
            "play": "Toggled playback.",
            "pause": "Paused playback.",
            "toggle": "Toggled playback.",
            "resume": "Resumed playback.",
            "next": "Skipped to next track.",
            "previous": "Went to previous track.",
            "prev": "Went to previous track.",
            "stop": "Stopped media playback.",
        }
        return ActionResult(ok=True, code="OK", message=labels.get(act, "Updated media playback."))

    def _probe_local_spotless(self, offline_only: bool) -> Optional[str]:
        """Thin loopback-only check against local `nue_engine` Spotless state (never touches spotify.rs)."""
        url = f"{self.spotless_base_url}/api/spotify/state"
        try:
            assert_egress_allowed(url, offline_only=offline_only)
            import requests

            with requests.Session() as sess:
                sess.trust_env = False
                resp = sess.get(url, timeout=0.35)
            if resp.status_code == 200:
                data = resp.json()
                track = data.get("track") or data.get("title") or ""
                artist = data.get("artist") or ""
                if track:
                    return f"Now playing on Spotless: {track}" + (f" by {artist}" if artist else "")
        except Exception:
            pass
        return None

    def volume_control(self, action: str, value: Optional[int] = None) -> ActionResult:
        if sys.platform != "win32":
            return ActionResult(ok=False, code="NOT_SUPPORTED", message="Volume control requires Windows.")

        act = (action or "").strip().lower()
        if act == "up":
            _win_send_vk(_VK_VOLUME_UP, count=5)
            return ActionResult(ok=True, code="OK", message="Turned volume up.")
        if act == "down":
            _win_send_vk(_VK_VOLUME_DOWN, count=5)
            return ActionResult(ok=True, code="OK", message="Turned volume down.")
        if act in {"mute", "unmute", "toggle_mute"}:
            _win_send_vk(_VK_VOLUME_MUTE, count=1)
            return ActionResult(ok=True, code="OK", message="Toggled mute.")
        if act == "set" and value is not None:
            level = max(0, min(100, int(value)))
            # Reset to 0 then step up in 2% hardware increments (reliable without extra COM dependencies)
            _win_send_vk(_VK_VOLUME_DOWN, count=50)
            steps = int(round(level / 2.0))
            if steps > 0:
                _win_send_vk(_VK_VOLUME_UP, count=steps)
            return ActionResult(ok=True, code="OK", message=f"Set volume to about {level}%.", data={"level": level})

        return ActionResult(ok=False, code="UNKNOWN_VOLUME_ACTION", message=f"Unsupported volume action '{action}'.")

    def dictate_text(self, text: str) -> ActionResult:
        """Insert text into the active focused input WITHOUT overwriting existing contents or clipboard."""
        payload = str(text or "")
        if not payload:
            return ActionResult(ok=True, code="EMPTY", message="Nothing to dictate.")
        if sys.platform != "win32":
            return ActionResult(ok=False, code="NOT_SUPPORTED", message="Windows dictation requires Windows.")

        sent = _win_send_unicode_text(payload)
        if sent > 0:
            return ActionResult(
                ok=True,
                code="OK",
                message=f"Inserted {len(payload)} characters.",
                data={"method": "sendinput_unicode", "chars": len(payload)},
            )

        # Fallback: clipboard-preserving Ctrl+V
        return self._clipboard_preserving_paste(payload)

    def _clipboard_preserving_paste(self, text: str) -> ActionResult:
        try:
            import win32clipboard
            import win32con

            previous_text: Optional[str] = None
            win32clipboard.OpenClipboard()
            try:
                if win32clipboard.IsClipboardFormatAvailable(win32con.CF_UNICODETEXT):
                    previous_text = win32clipboard.GetClipboardData(win32con.CF_UNICODETEXT)
                win32clipboard.EmptyClipboard()
                win32clipboard.SetClipboardData(win32con.CF_UNICODETEXT, text)
            finally:
                win32clipboard.CloseClipboard()

            user32 = ctypes.windll.user32
            seq = [
                _INPUT(type=_INPUT_KEYBOARD, union=_INPUT_UNION(ki=_KEYBDINPUT(wVk=_VK_CONTROL, dwFlags=0))),
                _INPUT(type=_INPUT_KEYBOARD, union=_INPUT_UNION(ki=_KEYBDINPUT(wVk=0x56, dwFlags=0))),
                _INPUT(type=_INPUT_KEYBOARD, union=_INPUT_UNION(ki=_KEYBDINPUT(wVk=0x56, dwFlags=_KEYEVENTF_KEYUP))),
                _INPUT(
                    type=_INPUT_KEYBOARD,
                    union=_INPUT_UNION(ki=_KEYBDINPUT(wVk=_VK_CONTROL, dwFlags=_KEYEVENTF_KEYUP)),
                ),
            ]
            arr = (_INPUT * len(seq))(*seq)
            user32.SendInput(len(seq), ctypes.byref(arr), ctypes.sizeof(_INPUT))
            time.sleep(0.08)

            # Restore prior clipboard contents cleanly
            if previous_text is not None:
                win32clipboard.OpenClipboard()
                try:
                    win32clipboard.EmptyClipboard()
                    win32clipboard.SetClipboardData(win32con.CF_UNICODETEXT, previous_text)
                finally:
                    win32clipboard.CloseClipboard()

            return ActionResult(
                ok=True,
                code="OK",
                message=f"Inserted {len(text)} characters.",
                data={"method": "clipboard_preserved", "chars": len(text)},
            )
        except Exception as exc:
            return ActionResult(ok=False, code="DICTATE_FAILED", message=f"Failed to insert text: {exc}")

    def fill_active_field(self, text: str, clear_first: bool = False) -> ActionResult:
        if clear_first:
            _win_select_all_and_delete()
        return self.dictate_text(text)

    def scroll(self, direction: str, amount: int = 3) -> ActionResult:
        if sys.platform != "win32":
            return ActionResult(ok=False, code="NOT_SUPPORTED", message="Scroll requires Windows.")
        d = (direction or "down").strip().lower()
        steps = max(1, min(15, int(amount)))
        delta = _WHEEL_DELTA * steps if d == "up" else -_WHEEL_DELTA * steps
        _win_send_wheel(delta)
        return ActionResult(ok=True, code="OK", message=f"Scrolled {d}.")

    def open_url(self, url: str, offline_only: bool = False) -> ActionResult:
        clean = (url or "").strip()
        if not clean:
            return ActionResult(ok=False, code="INVALID_URL", message="No URL specified.")
        if not clean.lower().startswith(("http://", "https://")):
            clean = "https://" + clean
        try:
            assert_egress_allowed(clean, offline_only=offline_only)
        except Exception as exc:
            return ActionResult(ok=False, code="OFFLINE_BLOCKED", message=str(exc))
        try:
            import webbrowser

            webbrowser.open(clean, new=2)
            return ActionResult(ok=True, code="OK", message=f"Opened {clean}.", data={"url": clean})
        except Exception as exc:
            return ActionResult(ok=False, code="OPEN_URL_FAILED", message=f"Could not open URL: {exc}")

    def press_keys(self, combo: str) -> ActionResult:
        if sys.platform != "win32":
            return ActionResult(ok=False, code="NOT_SUPPORTED", message="Key shortcuts require Windows.")
        key_map = {
            "enter": [0x0D],
            "return": [0x0D],
            "tab": [0x09],
            "escape": [0x1B],
            "esc": [0x1B],
            "space": [0x20],
            "backspace": [0x08],
            "up": [0x26],
            "down": [0x28],
            "left": [0x25],
            "right": [0x27],
            "copy": [_VK_CONTROL, 0x43],
            "ctrl+c": [_VK_CONTROL, 0x43],
            "paste": [_VK_CONTROL, 0x56],
            "ctrl+v": [_VK_CONTROL, 0x56],
            "cut": [_VK_CONTROL, 0x58],
            "ctrl+x": [_VK_CONTROL, 0x58],
            "undo": [_VK_CONTROL, 0x5A],
            "ctrl+z": [_VK_CONTROL, 0x5A],
            "redo": [_VK_CONTROL, 0x59],
            "ctrl+y": [_VK_CONTROL, 0x59],
            "save": [_VK_CONTROL, 0x53],
            "ctrl+s": [_VK_CONTROL, 0x53],
            "select_all": [_VK_CONTROL, 0x41],
            "ctrl+a": [_VK_CONTROL, 0x41],
            "new_tab": [_VK_CONTROL, 0x54],
            "ctrl+t": [_VK_CONTROL, 0x54],
            "close_tab": [_VK_CONTROL, 0x57],
            "ctrl+w": [_VK_CONTROL, 0x57],
            "refresh": [0x74],  # F5
            "f5": [0x74],
            "minimize": [0x5B, 0x28],  # Win+Down
            "maximize": [0x5B, 0x26],  # Win+Up
            "desktop": [0x5B, 0x44],   # Win+D
        }
        norm = (combo or "").strip().lower().replace(" ", "_")
        vks = key_map.get(norm)
        if not vks:
            return ActionResult(ok=False, code="UNKNOWN_KEY", message=f"Unsupported key shortcut '{combo}'.")
        user32 = ctypes.windll.user32
        seq = [_INPUT(type=_INPUT_KEYBOARD, union=_INPUT_UNION(ki=_KEYBDINPUT(wVk=vk, dwFlags=0))) for vk in vks]
        seq += [
            _INPUT(type=_INPUT_KEYBOARD, union=_INPUT_UNION(ki=_KEYBDINPUT(wVk=vk, dwFlags=_KEYEVENTF_KEYUP)))
            for vk in reversed(vks)
        ]
        arr = (_INPUT * len(seq))(*seq)
        user32.SendInput(len(seq), ctypes.byref(arr), ctypes.sizeof(_INPUT))
        return ActionResult(ok=True, code="OK", message=f"Pressed {combo}.")

    def system_summary(self) -> ActionResult:
        try:
            import psutil

            cpu = psutil.cpu_percent(interval=0.15)
            vm = psutil.virtual_memory()
            disk = psutil.disk_usage(os.environ.get("SystemDrive", "C:") + "\\")
            parts = [
                f"CPU is at {cpu:.0f} percent",
                f"memory is {vm.percent:.0f} percent used ({vm.available / (1024**3):.1f} GB free of {vm.total / (1024**3):.1f} GB)",
                f"drive C has {disk.free / (1024**3):.0f} GB free",
            ]
            bat = psutil.sensors_battery()
            if bat is not None:
                plug = "plugged in" if bat.power_plugged else "on battery"
                parts.append(f"battery is at {bat.percent:.0f} percent ({plug})")
            msg = "Here is your system status: " + ", ".join(parts) + "."
            return ActionResult(ok=True, code="OK", message=msg)
        except Exception as exc:
            return ActionResult(ok=False, code="SYS_ERR", message=f"Could not read system status: {exc}")

    # ── Enhanced UI Automation, Show-Me-Where-to-Click, Write Mode & Capture Exclusion ──

    _UNSAFE_CLICK_WORDS: tuple[str, ...] = (
        "buy",
        "pay",
        "place order",
        "checkout",
        "purchase",
        "send",
        "submit",
        "turn in",
        "delete",
        "remove permanently",
        "publish",
        "post now",
        "confirm payment",
    )

    def _is_unsafe_control_label(self, label: str) -> bool:
        low = (label or "").strip().lower()
        return any(w in low for w in self._UNSAFE_CLICK_WORDS)

    def find_ui_control(self, query: str) -> ActionResult:
        """Locate a UI Automation control matching `query` in the foreground window."""
        if sys.platform != "win32":
            return ActionResult(ok=False, code="NOT_SUPPORTED", message="Windows UI Automation requires Windows.")
        needle = (query or "").strip()
        if not needle:
            return ActionResult(ok=False, code="EMPTY", message="Tell me which button or control to find.")

        win = self.inspect_active_window(include_uia_text=False)
        if win.blocked:
            return ActionResult(ok=False, code="PRIVACY_BLOCKED", message=f"Blocked for privacy ({win.blocked_reason}).")

        safe_q = needle.replace("'", "''")
        script = rf"""
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public class WinFg {{
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
}}
"@
$hwnd = [WinFg]::GetForegroundWindow()
if ($hwnd -eq [IntPtr]::Zero) {{ exit 0 }}
$root = [System.Windows.Automation.AutomationElement]::FromHandle($hwnd)
if ($null -eq $root) {{ exit 0 }}
$needle = '{safe_q}'.ToLowerInvariant()
$cond = [System.Windows.Automation.Condition]::TrueCondition
$nodes = $root.FindAll([System.Windows.Automation.TreeScope]::Descendants, $cond)
$best = $null
$bestScore = 0
$limit = [Math]::Min($nodes.Count, 350)
for ($i = 0; $i -lt $limit; $i++) {{
    $n = $nodes.Item($i)
    $name = $n.Current.Name
    if ([string]::IsNullOrWhiteSpace($name)) {{ continue }}
    $low = $name.Trim().ToLowerInvariant()
    $score = 0
    if ($low -eq $needle) {{ $score = 100 }}
    elseif ($low.StartsWith($needle)) {{ $score = 85 }}
    elseif ($low.Contains($needle)) {{ $score = 70 }}
    elseif ($needle.Contains($low) -and $low.Length -ge 3) {{ $score = 55 }}
    if ($score -gt $bestScore) {{
        $rect = $n.Current.BoundingRectangle
        if (-not $rect.IsEmpty -and $rect.Width -gt 2 -and $rect.Height -gt 2) {{
            $bestScore = $score
            $best = $n
            if ($score -eq 100) {{ break }}
        }}
    }}
}}
if ($null -ne $best) {{
    $r = $best.Current.BoundingRectangle
    $ct = $best.Current.ControlType.ProgrammaticName
    Write-Output ("{{0}}|{{1}}|{{2}}|{{3}}|{{4}}|{{5}}" -f [int]$r.X, [int]$r.Y, [int]$r.Width, [int]$r.Height, $best.Current.Name.Replace('|',' '), $ct)
}}
"""
        rc, out, _ = _run_powershell_encoded(script, timeout=5.5)
        if rc != 0 or not out:
            return ActionResult(ok=False, code="NOT_FOUND", message=f"Could not find '{needle}' in {win.title or 'the active window'}.")
        first_line = out.splitlines()[0].strip()
        parts = first_line.split("|")
        if len(parts) < 5:
            return ActionResult(ok=False, code="NOT_FOUND", message=f"Could not locate coordinates for '{needle}'.")
        try:
            x, y, w, h = int(parts[0]), int(parts[1]), int(parts[2]), int(parts[3])
            name = parts[4].strip()
            ctype = parts[5].strip() if len(parts) > 5 else ""
        except Exception:
            return ActionResult(ok=False, code="PARSE_ERR", message=f"Could not parse position for '{needle}'.")
        return ActionResult(
            ok=True,
            code="OK",
            message=f"Found '{name}' in {win.title or 'active window'}.",
            data={"x": x, "y": y, "w": w, "h": h, "name": name, "control_type": ctype, "window": win.title},
        )

    def _click_screen_point(self, cx: int, cy: int) -> None:
        user32 = ctypes.windll.user32
        user32.SetCursorPos(int(cx), int(cy))
        time.sleep(0.03)
        seq = [
            _INPUT(type=_INPUT_MOUSE, union=_INPUT_UNION(mi=_MOUSEINPUT(dwFlags=0x0002))),  # LEFTDOWN
            _INPUT(type=_INPUT_MOUSE, union=_INPUT_UNION(mi=_MOUSEINPUT(dwFlags=0x0004))),  # LEFTUP
        ]
        arr = (_INPUT * len(seq))(*seq)
        user32.SendInput(len(seq), ctypes.byref(arr), ctypes.sizeof(_INPUT))

    def click_ui_control(self, query: str) -> ActionResult:
        if self._is_unsafe_control_label(query):
            return ActionResult(
                ok=False,
                code="TIER3_BLOCKED",
                message=f"Safety lock: I never auto-click '{query}' because it can submit, buy, pay, send, or delete. Please review and click it yourself.",
            )
        found = self.find_ui_control(query)
        if not found.ok:
            return found
        name = str(found.data.get("name") or query)
        if self._is_unsafe_control_label(name):
            return ActionResult(
                ok=False,
                code="TIER3_BLOCKED",
                message=f"Safety lock: I found '{name}', but will not auto-click payment, send, submit, or delete controls.",
                data=found.data,
            )
        cx = int(found.data["x"]) + max(1, int(found.data["w"]) // 2)
        cy = int(found.data["y"]) + max(1, int(found.data["h"]) // 2)
        self._click_screen_point(cx, cy)
        return ActionResult(ok=True, code="OK", message=f"Clicked '{name}'.", data=found.data)

    def fill_ui_field(self, field_query: str, value: str) -> ActionResult:
        found = self.find_ui_control(field_query)
        if not found.ok:
            return found
        cx = int(found.data["x"]) + max(1, int(found.data["w"]) // 2)
        cy = int(found.data["y"]) + max(1, int(found.data["h"]) // 2)
        self._click_screen_point(cx, cy)
        time.sleep(0.08)
        ins = self.dictate_text(value)
        if ins.ok:
            return ActionResult(ok=True, code="OK", message=f"Filled '{found.data.get('name', field_query)}'.", data=found.data)
        return ins

    def read_clipboard_text(self) -> str:
        if sys.platform != "win32":
            return ""
        try:
            import win32clipboard
            import win32con

            win32clipboard.OpenClipboard()
            try:
                if win32clipboard.IsClipboardFormatAvailable(win32con.CF_UNICODETEXT):
                    return str(win32clipboard.GetClipboardData(win32con.CF_UNICODETEXT) or "")
            finally:
                win32clipboard.CloseClipboard()
        except Exception:
            pass
        return ""

    def read_selected_text(self) -> ActionResult:
        if sys.platform != "win32":
            return ActionResult(ok=False, code="NOT_SUPPORTED", message="Selection reading requires Windows.")
        try:
            import win32clipboard
            import win32con

            previous_text: Optional[str] = None
            sentinel = "__NUE_SEL_SENTINEL__"
            win32clipboard.OpenClipboard()
            try:
                if win32clipboard.IsClipboardFormatAvailable(win32con.CF_UNICODETEXT):
                    previous_text = win32clipboard.GetClipboardData(win32con.CF_UNICODETEXT)
                win32clipboard.EmptyClipboard()
                win32clipboard.SetClipboardData(win32con.CF_UNICODETEXT, sentinel)
            finally:
                win32clipboard.CloseClipboard()

            self.press_keys("ctrl+c")
            time.sleep(0.14)

            selected = ""
            win32clipboard.OpenClipboard()
            try:
                if win32clipboard.IsClipboardFormatAvailable(win32con.CF_UNICODETEXT):
                    val = str(win32clipboard.GetClipboardData(win32con.CF_UNICODETEXT) or "")
                    if val != sentinel:
                        selected = val
                win32clipboard.EmptyClipboard()
                if previous_text is not None:
                    win32clipboard.SetClipboardData(win32con.CF_UNICODETEXT, previous_text)
            finally:
                win32clipboard.CloseClipboard()

            return ActionResult(ok=True, code="OK", message=selected, data={"selected": selected})
        except Exception as exc:
            return ActionResult(ok=False, code="SELECTION_ERR", message=f"Could not read selected text: {exc}")

    def set_window_exclude_from_capture(self, hwnd: int, exclude: bool) -> bool:
        if sys.platform != "win32" or not hwnd:
            return False
        try:
            # WDA_EXCLUDEFROMCAPTURE = 0x00000011 (Windows 10 2004+)
            affinity = 0x11 if exclude else 0x00
            return bool(ctypes.windll.user32.SetWindowDisplayAffinity(ctypes.c_void_p(int(hwnd)), ctypes.c_uint(affinity)))
        except Exception:
            return False


def get_platform_adapter(spotless_base_url: str = "http://127.0.0.1:9332") -> PlatformAdapter:
    """Return the native PlatformAdapter for the active OS."""
    if sys.platform == "darwin":
        from .platform_macos import MacOSPlatformAdapter

        return MacOSPlatformAdapter()
    return WindowsPlatformAdapter(spotless_base_url=spotless_base_url)
