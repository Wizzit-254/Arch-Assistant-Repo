"""Windows App Discovery (Start Menu shortcuts + Get-StartApps) with fuzzy matching,
plus `open_app` and `focus_window` actions with real verification.
"""

from __future__ import annotations

import ctypes
import difflib
import json
import os
import shutil
import subprocess
import time
from ctypes import wintypes
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Dict, List, Optional, Tuple

import win32con
import win32gui
import win32process

from nue_agent.perception.uia_ocr import get_active_window_and_cursor


@dataclass
class AppEntry:
    name: str
    launch_target: str
    kind: str  # "lnk", "uwp", "exe"
    aliases: Tuple[str, ...] = ()


_BUILTIN_EXES: List[AppEntry] = [
    AppEntry("Notepad", "notepad.exe", "exe", ("notepad", "text editor")),
    AppEntry("Calculator", "calc.exe", "exe", ("calc", "calculator")),
    AppEntry("Paint", "mspaint.exe", "exe", ("paint", "mspaint")),
    AppEntry("File Explorer", "explorer.exe", "exe", ("explorer", "files", "file manager")),
    AppEntry("Command Prompt", "cmd.exe", "exe", ("cmd", "terminal")),
    AppEntry("PowerShell", "powershell.exe", "exe", ("powershell", "ps")),
    AppEntry("Task Manager", "taskmgr.exe", "exe", ("taskmgr", "task manager")),
    AppEntry("Settings", "ms-settings:", "exe", ("windows settings", "settings")),
]


class AppCatalog:
    """Indexes Start menu `.lnk` shortcuts and `Get-StartApps` entries with fuzzy search."""

    def __init__(self) -> None:
        self._entries: List[AppEntry] = []
        self._indexed_at: float = 0.0

    def index(self, force: bool = False) -> List[AppEntry]:
        if self._entries and not force and (time.monotonic() - self._indexed_at < 300.0):
            return self._entries
        found: Dict[str, AppEntry] = {}
        for b in _BUILTIN_EXES:
            found[b.name.lower()] = b

        # 1. Start Menu .lnk shortcuts
        start_dirs = [
            Path(os.environ.get("ProgramData", r"C:\ProgramData")) / "Microsoft" / "Windows" / "Start Menu" / "Programs",
            Path(os.environ.get("APPDATA", "")) / "Microsoft" / "Windows" / "Start Menu" / "Programs",
        ]
        for root in start_dirs:
            try:
                if not root.is_dir():
                    continue
                lnks = list(root.rglob("*.lnk"))
            except OSError:
                continue
            for p in lnks:
                stem = p.stem.strip()
                if not stem or stem.lower().startswith("uninstall"):
                    continue
                found.setdefault(stem.lower(), AppEntry(name=stem, launch_target=str(p), kind="lnk"))

        # 2. Get-StartApps (UWP / MSIX / Desktop AppIDs)
        try:
            flags = getattr(subprocess, "CREATE_NO_WINDOW", 0)
            proc = subprocess.run(
                [
                    "powershell.exe",
                    "-NoProfile",
                    "-NonInteractive",
                    "-Command",
                    "Get-StartApps | Select-Object Name, AppID | ConvertTo-Json -Compress",
                ],
                capture_output=True,
                text=True,
                encoding="utf-8",
                timeout=8.0,
                creationflags=flags,
            )
            if proc.returncode == 0 and proc.stdout.strip():
                raw = json.loads(proc.stdout)
                items = raw if isinstance(raw, list) else [raw]
                for item in items:
                    if not isinstance(item, dict):
                        continue
                    name = str(item.get("Name") or "").strip()
                    appid = str(item.get("AppID") or "").strip()
                    if name and appid and name.lower() not in found:
                        found[name.lower()] = AppEntry(
                            name=name,
                            launch_target=f"shell:AppsFolder\\{appid}",
                            kind="uwp",
                        )
        except Exception:
            pass

        self._entries = list(found.values())
        self._indexed_at = time.monotonic()
        return self._entries

    def find_best(self, query: str) -> Optional[Tuple[AppEntry, float]]:
        q = query.strip().lower()
        if not q:
            return None
        entries = self.index()
        best: Optional[AppEntry] = None
        best_score = 0.0
        for e in entries:
            names = [e.name.lower(), *e.aliases]
            for n in names:
                if n == q:
                    return e, 1.0
                if n.startswith(q) or q.startswith(n):
                    sc = 0.90 + (0.05 if n.startswith(q) else 0.0)
                elif q in n:
                    sc = 0.82
                else:
                    sc = difflib.SequenceMatcher(None, q, n).ratio()
                if sc > best_score:
                    best_score = sc
                    best = e
        if best is not None and best_score >= 0.55:
            return best, best_score
        return None


def list_visible_windows() -> List[Dict[str, Any]]:
    out: List[Dict[str, Any]] = []

    def _cb(hwnd: int, _extra: Any) -> bool:
        if not win32gui.IsWindowVisible(hwnd):
            return True
        title = win32gui.GetWindowText(hwnd).strip()
        if not title:
            return True
        try:
            _, pid = win32process.GetWindowThreadProcessId(hwnd)
            proc = ""
            hproc = ctypes.windll.kernel32.OpenProcess(0x1000, False, pid)
            if hproc:
                try:
                    pbuf = ctypes.create_unicode_buffer(512)
                    plen = wintypes.DWORD(512)
                    if ctypes.windll.kernel32.QueryFullProcessImageNameW(hproc, 0, pbuf, ctypes.byref(plen)):
                        proc = os.path.basename(pbuf.value)
                finally:
                    ctypes.windll.kernel32.CloseHandle(hproc)
            rect = win32gui.GetWindowRect(hwnd)
            out.append({"hwnd": int(hwnd), "title": title, "pid": int(pid), "process": proc, "rect": list(rect)})
        except Exception:
            pass
        return True

    win32gui.EnumWindows(_cb, None)
    return out


def focus_window_action(
    title: Optional[str] = None,
    process: Optional[str] = None,
    hwnd: Optional[int] = None,
) -> Dict[str, Any]:
    target_hwnd = int(hwnd) if hwnd else 0
    matched_win: Optional[Dict[str, Any]] = None
    if not target_hwnd:
        t_low = (title or "").strip().lower()
        p_low = (process or "").strip().lower()
        for w in list_visible_windows():
            wt = w["title"].lower()
            wp = w["process"].lower()
            if (t_low and t_low in wt) or (p_low and (p_low == wp or p_low in wp)):
                target_hwnd = w["hwnd"]
                matched_win = w
                break
    if not target_hwnd or not win32gui.IsWindow(target_hwnd):
        return {"ok": False, "verified": False, "error": "window_not_found"}

    try:
        if win32gui.IsIconic(target_hwnd):
            win32gui.ShowWindow(target_hwnd, win32con.SW_RESTORE)
        else:
            win32gui.ShowWindow(target_hwnd, win32con.SW_SHOW)
        # AttachThreadInput trick for reliable Windows foreground focus
        fg = win32gui.GetForegroundWindow()
        cur_tid = ctypes.windll.kernel32.GetCurrentThreadId()
        fg_tid = win32process.GetWindowThreadProcessId(fg)[0] if fg else 0
        tgt_tid = win32process.GetWindowThreadProcessId(target_hwnd)[0]
        if fg_tid and fg_tid != cur_tid:
            ctypes.windll.user32.AttachThreadInput(fg_tid, cur_tid, True)
        if tgt_tid and tgt_tid != cur_tid:
            ctypes.windll.user32.AttachThreadInput(tgt_tid, cur_tid, True)
        try:
            win32gui.BringWindowToTop(target_hwnd)
            win32gui.SetForegroundWindow(target_hwnd)
        finally:
            if fg_tid and fg_tid != cur_tid:
                ctypes.windll.user32.AttachThreadInput(fg_tid, cur_tid, False)
            if tgt_tid and tgt_tid != cur_tid:
                ctypes.windll.user32.AttachThreadInput(tgt_tid, cur_tid, False)
    except Exception as exc:
        return {"ok": False, "verified": False, "error": str(exc)}

    # Condition wait (max 1.5s) to verify foreground changed
    deadline = time.monotonic() + 1.5
    verified = False
    active = get_active_window_and_cursor()
    while time.monotonic() < deadline:
        active = get_active_window_and_cursor()
        if active["hwnd"] == target_hwnd:
            verified = True
            break
        if title and title.lower() in active["title"].lower():
            verified = True
            break
        if process and process.lower() in active["process"].lower():
            verified = True
            break
        time.sleep(0.05)

    return {
        "ok": True,
        "verified": verified,
        "hwnd": target_hwnd,
        "active_window": active["title"],
        "process": active["process"],
        "matched": matched_win,
    }


_BLOCKED_DIRECT_EXTS = frozenset({
    ".bat", ".cmd", ".ps1", ".psm1", ".psd1", ".vbs", ".vbe", ".js", ".jse",
    ".wsf", ".wsh", ".hta", ".msi", ".msp", ".scr", ".pif", ".reg", ".com", ".cpl",
})


def _resolve_safe_direct_exe(query: str) -> Optional[str]:
    """Resolve an uncatalogued app_name strictly to a safe local .exe (blocks UNC/scripts/arbitrary URIs)."""
    raw = (query or "").strip().strip('"').strip("'")
    if not raw or raw.startswith("\\\\") or raw.startswith("//") or ".." in raw:
        return None
    if any(ch in raw for ch in ("\r", "\n", "\x00")):
        return None
    low = raw.lower()
    if low == "ms-settings:":
        return raw
    # Reject arbitrary URI schemes (e.g. file:, javascript:, http:, ms-msdt:)
    if ":" in raw and not (len(raw) >= 3 and raw[1] == ":" and raw[2] in ("\\", "/")):
        return None
    ext = Path(raw).suffix.lower()
    if ext in _BLOCKED_DIRECT_EXTS:
        return None
    if os.path.isabs(raw):
        p = Path(raw)
        if ext == ".exe" and p.is_file():
            return str(p)
        return None
    # Bare executable name: only allow resolving a real .exe on PATH
    if "\\" in raw or "/" in raw:
        return None
    cand = raw if ext == ".exe" else (f"{raw}.exe" if not ext else "")
    if not cand:
        return None
    resolved = shutil.which(cand)
    if resolved and Path(resolved).suffix.lower() == ".exe":
        return resolved
    return None


def open_app_action(catalog: AppCatalog, app_name: str, args: Optional[List[str]] = None) -> Dict[str, Any]:
    # 1. If already open, check fuzzy match on existing windows only when no explicit args
    q = app_name.strip()
    match = catalog.find_best(q)
    if match is not None:
        target = match[0].launch_target
        matched_name = match[0].name
        kind = match[0].kind
        score = match[1]
    else:
        safe_exe = _resolve_safe_direct_exe(q)
        if not safe_exe:
            return {
                "ok": False,
                "verified": False,
                "error": f"app_not_found_or_blocked: '{q}' is not an indexed app or allowlisted executable",
                "matched_app": q,
            }
        target = safe_exe
        matched_name = Path(safe_exe).stem if safe_exe != "ms-settings:" else "Settings"
        kind = "exe"
        score = 0.0

    before_hwnds = {w["hwnd"] for w in list_visible_windows()}

    try:
        if target.startswith("shell:") or target.endswith(":") or kind == "lnk":
            os.startfile(target)  # type: ignore[attr-defined]
        elif args:
            subprocess.Popen([target, *args])
        elif kind == "exe":
            subprocess.Popen([target])
        else:
            os.startfile(target)  # type: ignore[attr-defined]
    except Exception as exc:
        return {"ok": False, "verified": False, "error": f"launch_failed: {exc}", "matched_app": matched_name}

    # Condition-based wait (up to 6s) for a new window or matching title/process
    deadline = time.monotonic() + 6.0
    q_low = q.lower()
    m_low = matched_name.lower()
    appeared: Optional[Dict[str, Any]] = None
    while time.monotonic() < deadline:
        wins = list_visible_windows()
        for w in wins:
            if w["hwnd"] not in before_hwnds:
                appeared = w
                break
        if appeared:
            break
        for w in wins:
            wt = w["title"].lower()
            wp = w["process"].lower()
            if q_low in wt or m_low in wt or q_low in wp or m_low in wp:
                appeared = w
                break
        if appeared:
            break
        time.sleep(0.1)

    return {
        "ok": True,
        "verified": appeared is not None,
        "matched_app": matched_name,
        "match_score": round(score, 3),
        "launch_target": target,
        "window": appeared,
    }
