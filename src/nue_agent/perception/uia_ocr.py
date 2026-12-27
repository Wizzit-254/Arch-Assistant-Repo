"""In-process Windows UI Automation (COM UIAutomationCore) and Windows.Media.Ocr.

- Zero PowerShell subprocesses for UIA tree walking (uses COM `UIAutomationCore.dll` directly via comtypes).
- Extracts ONLY visible, interactive controls and assigns short deterministic IDs (`e1`, `e2`, ...).
- Uses Windows.Media.Ocr (WinRT) via native WinRT projection when available, with a
  persistent lightweight WinRT OCR bridge fallback.
"""

from __future__ import annotations

import ctypes
import io
import json
import os
import subprocess
import tempfile
import threading
from ctypes import wintypes
from dataclasses import dataclass
from typing import Any, Dict, List, Optional, Tuple

from PIL import Image

from nue_agent.perception.coords import enable_per_monitor_dpi_v2

# Interactive UIA ControlType IDs (MSDN UIA_ControlTypeIds)
INTERACTIVE_CONTROL_TYPES: Dict[int, str] = {
    50000: "Button",
    50002: "CheckBox",
    50003: "ComboBox",
    50004: "Edit",
    50005: "Hyperlink",
    50007: "ListItem",
    50008: "List",
    50009: "Menu",
    50010: "MenuBar",
    50011: "MenuItem",
    50013: "RadioButton",
    50015: "Slider",
    50016: "Spinner",
    50018: "Tab",
    50019: "TabItem",
    50021: "ToolBar",
    50023: "Tree",
    50024: "TreeItem",
    50030: "Document",
    50031: "SplitButton",
    50032: "Window",
}

UIA_INVOKE_PATTERN_ID = 10000
UIA_VALUE_PATTERN_ID = 10002
UIA_TEXT_PATTERN_ID = 10014
UIA_TOGGLE_PATTERN_ID = 10015
UIA_SELECTION_ITEM_PATTERN_ID = 10010


@dataclass
class UiElement:
    id: str
    name: str
    role: str
    control_type_id: int
    automation_id: str
    rect: Tuple[int, int, int, int]  # physical (left, top, right, bottom)
    enabled: bool = True
    focused: bool = False
    value: str = ""

    @property
    def center(self) -> Tuple[int, int]:
        l, t, r, b = self.rect
        return (int((l + r) // 2), int((t + b) // 2))

    def to_dict(self) -> Dict[str, Any]:
        d: Dict[str, Any] = {
            "id": self.id,
            "role": self.role,
            "name": self.name[:120],
            "rect": list(self.rect),
        }
        if self.automation_id:
            d["automation_id"] = self.automation_id[:80]
        if self.focused:
            d["focused"] = True
        if self.value:
            d["value"] = self.value[:120]
        return d


@dataclass
class OcrTarget:
    id: str
    text: str
    rect: Tuple[int, int, int, int]  # physical (left, top, right, bottom)
    role: str = "OcrText"
    automation_id: str = ""
    enabled: bool = True
    focused: bool = False
    value: str = ""

    @property
    def name(self) -> str:
        return self.text

    @property
    def center(self) -> Tuple[int, int]:
        l, t, r, b = self.rect
        return (int((l + r) // 2), int((t + b) // 2))

    def to_dict(self) -> Dict[str, Any]:
        return {
            "id": self.id,
            "role": "OcrText",
            "text": self.text[:100],
            "rect": list(self.rect),
        }


def get_active_window_and_cursor() -> Dict[str, Any]:
    """Fast Win32 query for active window title, HWND, PID, process name, rect, and cursor pos."""
    enable_per_monitor_dpi_v2()
    user32 = ctypes.windll.user32
    kernel32 = ctypes.windll.kernel32

    hwnd = user32.GetForegroundWindow()
    buf = ctypes.create_unicode_buffer(512)
    user32.GetWindowTextW(hwnd, buf, 512)
    title = buf.value

    pid = wintypes.DWORD(0)
    user32.GetWindowThreadProcessId(hwnd, ctypes.byref(pid))
    proc_name = ""
    if pid.value:
        hproc = kernel32.OpenProcess(0x1000, False, pid.value)  # PROCESS_QUERY_LIMITED_INFORMATION
        if hproc:
            try:
                pbuf = ctypes.create_unicode_buffer(512)
                plen = wintypes.DWORD(512)
                if kernel32.QueryFullProcessImageNameW(hproc, 0, pbuf, ctypes.byref(plen)):
                    proc_name = os.path.basename(pbuf.value)
            finally:
                kernel32.CloseHandle(hproc)

    rect = wintypes.RECT()
    user32.GetWindowRect(hwnd, ctypes.byref(rect))
    pt = wintypes.POINT()
    user32.GetCursorPos(ctypes.byref(pt))

    return {
        "hwnd": int(hwnd) if hwnd else 0,
        "title": title,
        "pid": int(pid.value),
        "process": proc_name,
        "rect": [int(rect.left), int(rect.top), int(rect.right), int(rect.bottom)],
        "cursor": [int(pt.x), int(pt.y)],
    }


_UIA_LOCK = threading.Lock()
_UIA_MOD = None


def _get_uia_client():
    """Initialize COM UIAutomationCore CUIAutomation in-process."""
    import comtypes
    import comtypes.client

    global _UIA_MOD
    comtypes.CoInitialize()
    if _UIA_MOD is None:
        _UIA_MOD = comtypes.client.GetModule("UIAutomationCore.dll")
    from comtypes.gen import UIAutomationClient as uia_gen  # type: ignore

    client = comtypes.client.CreateObject(
        "{ff48dba4-60ef-4201-aa87-54103eef594e}",  # CLSID_CUIAutomation
        interface=uia_gen.IUIAutomation,
    )
    return client, uia_gen


def inspect_uia_tree(
    hwnd: Optional[int] = None,
    max_elements: int = 80,
    max_depth: int = 7,
) -> Dict[str, Any]:
    """Walk the foreground (or specified) window's visible interactive UIA controls in-process."""
    enable_per_monitor_dpi_v2()
    win_info = get_active_window_and_cursor()
    target_hwnd = hwnd or win_info["hwnd"]
    elements: List[UiElement] = []
    focused_info: Dict[str, Any] = {}
    selected_text = ""

    with _UIA_LOCK:
        try:
            client, uia_gen = _get_uia_client()
            # Focused element + selected text
            try:
                f_el = client.GetFocusedElement()
                if f_el:
                    f_name = str(f_el.CurrentName or "")
                    f_ct = int(f_el.CurrentControlType or 0)
                    f_role = INTERACTIVE_CONTROL_TYPES.get(f_ct, str(f_ct))
                    f_aid = str(f_el.CurrentAutomationId or "")
                    focused_info = {"name": f_name[:120], "role": f_role, "automation_id": f_aid[:80]}
                    try:
                        tp_unk = f_el.GetCurrentPattern(UIA_TEXT_PATTERN_ID)
                        if tp_unk:
                            tp = tp_unk.QueryInterface(uia_gen.IUIAutomationTextPattern)
                            sel_ranges = tp.GetSelection()
                            if sel_ranges and sel_ranges.Length > 0:
                                txt = sel_ranges.GetElement(0).GetText(2000)
                                if txt:
                                    selected_text = str(txt)
                    except Exception:
                        pass
            except Exception:
                pass

            if target_hwnd:
                root = client.ElementFromHandle(target_hwnd)
            else:
                root = client.GetRootElement()

            walker = client.ControlViewWalker
            queue: List[Tuple[Any, int]] = [(root, 0)]
            visited = 0
            idx = 0

            while queue and len(elements) < max_elements and visited < 500:
                node, depth = queue.pop(0)
                visited += 1
                try:
                    if not node:
                        continue
                    ct = int(node.CurrentControlType or 0)
                    offscreen = bool(node.CurrentIsOffscreen)
                    enabled = bool(node.CurrentIsEnabled)
                    r = node.CurrentBoundingRectangle
                    w = int(r.right - r.left)
                    h = int(r.bottom - r.top)

                    if (
                        depth > 0
                        and not offscreen
                        and enabled
                        and w >= 4
                        and h >= 4
                        and ct in INTERACTIVE_CONTROL_TYPES
                        and ct != 50032  # skip nested Window containers
                    ):
                        name = str(node.CurrentName or "").strip()
                        aid = str(node.CurrentAutomationId or "").strip()
                        val = ""
                        if ct in (50004, 50003, 50030):  # Edit, ComboBox, Document
                            try:
                                vp_unk = node.GetCurrentPattern(UIA_VALUE_PATTERN_ID)
                                if vp_unk:
                                    vp = vp_unk.QueryInterface(uia_gen.IUIAutomationValuePattern)
                                    val = str(vp.CurrentValue or "")[:120]
                            except Exception:
                                pass
                        if name or aid or ct in (50004, 50030):
                            idx += 1
                            elements.append(
                                UiElement(
                                    id=f"e{idx}",
                                    name=name or aid or INTERACTIVE_CONTROL_TYPES[ct],
                                    role=INTERACTIVE_CONTROL_TYPES[ct],
                                    control_type_id=ct,
                                    automation_id=aid,
                                    rect=(int(r.left), int(r.top), int(r.right), int(r.bottom)),
                                    enabled=enabled,
                                    focused=bool(node.CurrentHasKeyboardFocus),
                                    value=val,
                                )
                            )

                    if depth < max_depth:
                        child = walker.GetFirstChildElement(node)
                        sib_count = 0
                        while child and sib_count < 80:
                            queue.append((child, depth + 1))
                            child = walker.GetNextSiblingElement(child)
                            sib_count += 1
                except Exception:
                    continue
        except Exception as exc:
            return {
                "ok": False,
                "error": str(exc),
                "window": win_info,
                "focused_control": focused_info,
                "selected_text": selected_text,
                "elements": elements,
            }

    return {
        "ok": True,
        "window": win_info,
        "focused_control": focused_info,
        "selected_text": selected_text,
        "elements": elements,
    }


def invoke_uia_element_by_match(
    hwnd: int,
    name: str,
    role: str,
    automation_id: str = "",
    rect_hint: Optional[Tuple[int, int, int, int]] = None,
) -> Tuple[bool, str]:
    """Attempt native UIA InvokePattern / TogglePattern / SelectionItemPattern before falling back to SendInput."""
    with _UIA_LOCK:
        try:
            client, uia_gen = _get_uia_client()
            root = client.ElementFromHandle(hwnd) if hwnd else client.GetRootElement()
            walker = client.ControlViewWalker
            queue = [(root, 0)]
            visited = 0
            best_node = None
            best_score = -1

            while queue and visited < 500:
                node, depth = queue.pop(0)
                visited += 1
                try:
                    ct = int(node.CurrentControlType or 0)
                    r_name = INTERACTIVE_CONTROL_TYPES.get(ct, "")
                    n_name = str(node.CurrentName or "").strip()
                    n_aid = str(node.CurrentAutomationId or "").strip()
                    score = 0
                    if automation_id and n_aid == automation_id:
                        score += 5
                    if name and n_name.lower() == name.lower():
                        score += 4
                    elif name and name.lower() in n_name.lower():
                        score += 2
                    if role and r_name.lower() == role.lower():
                        score += 2
                    if rect_hint is not None:
                        rr = node.CurrentBoundingRectangle
                        if abs(int(rr.left) - rect_hint[0]) <= 8 and abs(int(rr.top) - rect_hint[1]) <= 8:
                            score += 3
                    if score > best_score and score >= 4:
                        best_score = score
                        best_node = node
                    if depth < 7:
                        ch = walker.GetFirstChildElement(node)
                        sibs = 0
                        while ch and sibs < 80:
                            queue.append((ch, depth + 1))
                            ch = walker.GetNextSiblingElement(ch)
                            sibs += 1
                except Exception:
                    continue

            if best_node is None:
                return False, "uia_element_not_found"

            # Try InvokePattern, then TogglePattern, then SelectionItemPattern
            for pat_id, iface_name, method in (
                (UIA_INVOKE_PATTERN_ID, "IUIAutomationInvokePattern", "Invoke"),
                (UIA_TOGGLE_PATTERN_ID, "IUIAutomationTogglePattern", "Toggle"),
                (UIA_SELECTION_ITEM_PATTERN_ID, "IUIAutomationSelectionItemPattern", "Select"),
            ):
                try:
                    unk = best_node.GetCurrentPattern(pat_id)
                    if unk:
                        pat = unk.QueryInterface(getattr(uia_gen, iface_name))
                        getattr(pat, method)()
                        return True, f"uia_{method.lower()}_ok"
                except Exception:
                    continue
            return False, "uia_no_invoke_pattern"
        except Exception as exc:
            return False, f"uia_error: {exc}"


def set_uia_value_by_match(
    hwnd: int,
    text: str,
    name: str = "",
    automation_id: str = "",
) -> Tuple[bool, str]:
    """Use native UIA ValuePattern to set text into an Edit/Document control."""
    with _UIA_LOCK:
        try:
            client, uia_gen = _get_uia_client()
            target = None
            if not name and not automation_id:
                target = client.GetFocusedElement()
            else:
                root = client.ElementFromHandle(hwnd) if hwnd else client.GetRootElement()
                walker = client.ControlViewWalker
                queue = [(root, 0)]
                visited = 0
                while queue and visited < 400:
                    node, depth = queue.pop(0)
                    visited += 1
                    try:
                        n_name = str(node.CurrentName or "").strip()
                        n_aid = str(node.CurrentAutomationId or "").strip()
                        if (automation_id and n_aid == automation_id) or (name and n_name.lower() == name.lower()):
                            target = node
                            break
                        if depth < 7:
                            ch = walker.GetFirstChildElement(node)
                            sibs = 0
                            while ch and sibs < 80:
                                queue.append((ch, depth + 1))
                                ch = walker.GetNextSiblingElement(ch)
                                sibs += 1
                    except Exception:
                        continue
            if target is None:
                return False, "uia_target_not_found"
            unk = target.GetCurrentPattern(UIA_VALUE_PATTERN_ID)
            if not unk:
                return False, "uia_no_value_pattern"
            vp = unk.QueryInterface(uia_gen.IUIAutomationValuePattern)
            if vp.CurrentIsReadOnly:
                return False, "uia_readonly"
            vp.SetValue(text)
            return True, "uia_value_set_ok"
        except Exception as exc:
            return False, f"uia_value_error: {exc}"


# ── Persistent Windows.Media.Ocr Worker (zero per-call PowerShell startup!) ─

_OCR_WORKER_PS = r"""
$ErrorActionPreference = 'Stop'
[Console]::InputEncoding = [System.Text.Encoding]::UTF8
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
Add-Type -AssemblyName System.Runtime.WindowsRuntime
$asTaskGeneric = ([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object {
    $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1'
})[0]
Function Await-WinRT($WinRtTask, $ResultType) {
    $asTask = $asTaskGeneric.MakeGenericMethod($ResultType)
    $netTask = $asTask.Invoke($null, @($WinRtTask))
    $netTask.Wait(-1) | Out-Null
    return $netTask.Result
}
[void][Windows.Storage.StorageFile,Windows.Storage,ContentType=WindowsRuntime]
[void][Windows.Graphics.Imaging.BitmapDecoder,Windows.Graphics.Imaging,ContentType=WindowsRuntime]
[void][Windows.Graphics.Imaging.SoftwareBitmap,Windows.Graphics.Imaging,ContentType=WindowsRuntime]
[void][Windows.Media.Ocr.OcrEngine,Windows.Media.Ocr,ContentType=WindowsRuntime]
[void][Windows.Media.Ocr.OcrResult,Windows.Media.Ocr,ContentType=WindowsRuntime]
$ocr = [Windows.Media.Ocr.OcrEngine]::TryCreateFromUserProfileLanguages()
Write-Output '{"ready":true}'
[Console]::Out.Flush()
while ($true) {
    $line = [Console]::In.ReadLine()
    if ($null -eq $line) { break }
    $path = $line.Trim()
    if ($path -eq '__QUIT__') { break }
    try {
        $sf = Await-WinRT ([Windows.Storage.StorageFile]::GetFileFromPathAsync($path)) ([Windows.Storage.StorageFile])
        $stream = Await-WinRT ($sf.OpenAsync([Windows.Storage.FileAccessMode]::Read)) ([Windows.Storage.Streams.IRandomAccessStream])
        $dec = Await-WinRT ([Windows.Graphics.Imaging.BitmapDecoder]::CreateAsync($stream)) ([Windows.Graphics.Imaging.BitmapDecoder])
        $bmp = Await-WinRT ($dec.GetSoftwareBitmapAsync()) ([Windows.Graphics.Imaging.SoftwareBitmap])
        $res = Await-WinRT ($ocr.RecognizeAsync($bmp)) ([Windows.Media.Ocr.OcrResult])
        $lines = @()
        $boxes = @()
        foreach ($ln in $res.Lines) {
            $lines += $ln.Text
            $minX = 999999; $minY = 999999; $maxX = 0; $maxY = 0
            $hasW = $false
            foreach ($wd in $ln.Words) {
                $r = $wd.BoundingRect
                $x1 = [int][Math]::Floor($r.X)
                $y1 = [int][Math]::Floor($r.Y)
                $x2 = [int][Math]::Ceiling($r.X + $r.Width)
                $y2 = [int][Math]::Ceiling($r.Y + $r.Height)
                if ($x1 -lt $minX) { $minX = $x1 }
                if ($y1 -lt $minY) { $minY = $y1 }
                if ($x2 -gt $maxX) { $maxX = $x2 }
                if ($y2 -gt $maxY) { $maxY = $y2 }
                $hasW = $true
            }
            if ($hasW -and ($maxX -gt $minX) -and ($maxY -gt $minY)) {
                $boxes += @{ text = $ln.Text; rect = @($minX, $minY, $maxX, $maxY) }
            }
        }
        $out = @{ ok = $true; text = ($lines -join "`n"); line_count = $lines.Count; boxes = $boxes } | ConvertTo-Json -Depth 4 -Compress
        Write-Output $out
    } catch {
        $err = @{ ok = $false; text = ""; error = $_.Exception.Message } | ConvertTo-Json -Compress
        Write-Output $err
    }
    [Console]::Out.Flush()
}
"""


class WindowsMediaOcr:
    """Persistent Windows.Media.Ocr runner (pays startup once, ~80-150ms per frame thereafter)."""

    def __init__(self) -> None:
        self._lock = threading.Lock()
        self._proc: Optional[subprocess.Popen] = None

    def _ensure_started(self) -> None:
        if self._proc is not None and self._proc.poll() is None:
            return
        flags = getattr(subprocess, "CREATE_NO_WINDOW", 0)
        self._proc = subprocess.Popen(
            ["powershell.exe", "-NoProfile", "-NonInteractive", "-Command", _OCR_WORKER_PS],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            text=True,
            encoding="utf-8",
            errors="replace",
            creationflags=flags,
        )
        assert self._proc.stdout is not None
        ready = self._proc.stdout.readline()
        if '"ready":true' not in ready:
            raise RuntimeError(f"Windows.Media.Ocr worker failed to initialize: {ready!r}")

    def recognize_image_with_boxes(
        self,
        img: Image.Image,
        *,
        origin_x: int = 0,
        origin_y: int = 0,
        max_boxes: int = 120,
    ) -> Tuple[str, List[OcrTarget]]:
        tmp_fd, tmp_path = tempfile.mkstemp(prefix="nue_ocr_", suffix=".png")
        os.close(tmp_fd)
        try:
            img.save(tmp_path, format="PNG")
            with self._lock:
                self._ensure_started()
                assert self._proc is not None and self._proc.stdin is not None and self._proc.stdout is not None
                self._proc.stdin.write(tmp_path + "\n")
                self._proc.stdin.flush()
                line = self._proc.stdout.readline()
                if not line:
                    return "", []
                data = json.loads(line)
                full_text = str(data.get("text", ""))
                raw_boxes = data.get("boxes") or []
                if isinstance(raw_boxes, dict):
                    raw_boxes = [raw_boxes]
                targets: List[OcrTarget] = []
                idx = 0
                for b in raw_boxes:
                    if not isinstance(b, dict):
                        continue
                    txt = str(b.get("text") or "").strip()
                    rc = b.get("rect") or []
                    if not txt or len(rc) != 4:
                        continue
                    l, t, r, bot = int(rc[0]) + origin_x, int(rc[1]) + origin_y, int(rc[2]) + origin_x, int(rc[3]) + origin_y
                    if r <= l or bot <= t:
                        continue
                    idx += 1
                    targets.append(OcrTarget(id=f"o{idx}", text=txt, rect=(l, t, r, bot)))
                    if len(targets) >= max_boxes:
                        break
                return full_text, targets
        except Exception:
            return "", []
        finally:
            # Always delete transient OCR image immediately (no saved screen recordings)
            try:
                os.unlink(tmp_path)
            except Exception:
                pass

    def recognize_image(self, img: Image.Image) -> str:
        text, _ = self.recognize_image_with_boxes(img)
        return text

    def close(self) -> None:
        with self._lock:
            if self._proc is not None:
                if self._proc.poll() is None:
                    try:
                        assert self._proc.stdin is not None
                        self._proc.stdin.write("__QUIT__\n")
                        self._proc.stdin.flush()
                        self._proc.wait(timeout=2.0)
                    except Exception:
                        try:
                            self._proc.terminate()
                        except Exception:
                            pass
                for stream in (self._proc.stdin, self._proc.stdout):
                    if stream is not None:
                        try:
                            stream.close()
                        except Exception:
                            pass
            self._proc = None
