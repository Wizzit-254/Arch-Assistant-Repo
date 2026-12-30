"""UI Input, UIA-first Interaction, Condition Waits, Read Text, and Clipboard Actions.

Priority enforced:
  UIA patterns (Invoke/Value/Toggle/SelectionItem by short element ID) > DPI-mapped Win32 SendInput.
"""

from __future__ import annotations

import ctypes
import math
import os
import random
import time
from typing import Any, Dict, List, Optional, Tuple

import win32clipboard
import win32con

from nue_agent.helper_client import NativeHelperClient
from nue_agent.perception.coords import enable_per_monitor_dpi_v2, model_to_physical
from nue_agent.perception.observer import DesktopObserver, Observation
from nue_agent.perception.uia_ocr import (
    OcrTarget,
    UiElement,
    get_active_window_and_cursor,
    invoke_uia_element_by_match,
    set_uia_value_by_match,
)
from nue_agent.safety.gate import wrap_untrusted_data

_MODIFIER_VK: Dict[str, int] = {
    "ctrl": 0x11,
    "control": 0x11,
    "shift": 0x10,
    "alt": 0x12,
    "win": 0x5B,
}


def _smooth_move_cursor(px: int, py: int, steps: Optional[int] = None, duration_s: Optional[float] = None) -> None:
    """Move the real cursor along a natural curved Bezier trajectory with minimum-jerk human pacing
    so the user can watch every movement in motion and apps/web pages see organic human motion."""
    enable_per_monitor_dpi_v2()
    user32 = ctypes.windll.user32
    sx, sy = px, py
    try:
        from ctypes import wintypes

        cur = wintypes.POINT()
        if user32.GetCursorPos(ctypes.byref(cur)):
            sx, sy = int(cur.x), int(cur.y)
    except Exception:
        sx, sy = px, py

    dx = float(px - sx)
    dy = float(py - sy)
    dist = math.hypot(dx, dy)
    if dist < 4.0:
        user32.SetCursorPos(int(px), int(py))
        return

    # Distance-scaled natural duration: 130 ms for short moves up to 340 ms across screen
    dur = float(duration_s) if duration_s is not None else max(0.13, min(0.34, 0.11 + dist / 4200.0))
    n_steps = int(steps) if steps is not None else max(14, min(32, int(round(dur / 0.011))))

    # Subtle natural Bezier arc perpendicular to the straight line (feels genuinely human)
    nx, ny = -dy / dist, dx / dist
    arc = min(48.0, dist * 0.10) * random.choice((-1.0, 1.0)) * random.uniform(0.35, 1.0)
    cx = (sx + px) * 0.5 + nx * arc
    cy = (sy + py) * 0.5 + ny * arc

    step_delay = max(0.005, dur / float(n_steps))
    for i in range(1, n_steps + 1):
        u = i / float(n_steps)
        # Minimum-jerk S-curve (10u^3 - 15u^4 + 6u^5): gentle start, smooth glide, soft landing
        t = u * u * u * (10.0 + u * (-15.0 + 6.0 * u))
        omt = 1.0 - t
        bx = omt * omt * sx + 2.0 * omt * t * cx + t * t * px
        by = omt * omt * sy + 2.0 * omt * t * cy + t * t * py
        # Tiny organic hand tremor mid-flight, settling cleanly to exact pixel on arrival
        if 0.15 < u < 0.85:
            bx += random.uniform(-0.8, 0.8)
            by += random.uniform(-0.8, 0.8)
        user32.SetCursorPos(int(round(bx)), int(round(by)))
        time.sleep(step_delay)
    user32.SetCursorPos(int(px), int(py))


def _hold_modifiers(modifiers: Optional[List[str]]) -> List[int]:
    held: List[int] = []
    if not modifiers:
        return held
    user32 = ctypes.windll.user32
    for m in modifiers:
        vk = _MODIFIER_VK.get(str(m or "").strip().lower())
        if vk and vk not in held:
            user32.keybd_event(vk, 0, 0, 0)
            held.append(vk)
    if held:
        time.sleep(0.015)
    return held


def _release_modifiers(held: List[int]) -> None:
    if not held:
        return
    user32 = ctypes.windll.user32
    for vk in reversed(held):
        user32.keybd_event(vk, 0, 0x0002, 0)  # KEYEVENTF_KEYUP


def _resolve_target_point(
    observer: DesktopObserver,
    obs: Optional[Observation],
    element_id: Optional[str],
    x: Optional[float],
    y: Optional[float],
    target_text: Optional[str] = None,
) -> Tuple[Optional[Tuple[int, int]], Optional[Any], str]:
    if element_id and obs is not None:
        el = obs.get_element(element_id)
        if el is not None:
            mode = "ocr_target" if isinstance(el, OcrTarget) else "uia_element"
            return el.center, el, mode
        return None, None, f"element_id '{element_id}' not in latest observation"

    if target_text:
        cur_obs = obs
        if cur_obs is None:
            cur_obs = observer.observe(include_screenshot=False, include_ocr=True, force_frame=True)
        hit = cur_obs.find_by_text(target_text)
        if hit is None and not cur_obs.ocr_targets:
            cur_obs = observer.observe(include_screenshot=False, include_ocr=True, force_frame=True)
            hit = cur_obs.find_by_text(target_text)
        if hit is not None:
            mode = "ocr_text_match" if isinstance(hit, OcrTarget) else "uia_text_match"
            return hit.center, hit, mode
        return None, None, f"target_text '{target_text}' not found on screen"

    if x is not None and y is not None and obs is not None:
        px, py = model_to_physical(
            float(x),
            float(y),
            obs.model_image_width,
            obs.model_image_height,
            obs.geometry,
        )
        return (px, py), None, "pixel_fallback"
    return None, None, "must provide element_id, target_text, or (x, y)"


def click_action(
    helper: NativeHelperClient,
    observer: DesktopObserver,
    *,
    element_id: Optional[str] = None,
    target_text: Optional[str] = None,
    x: Optional[float] = None,
    y: Optional[float] = None,
    button: str = "left",
    double_click: bool = False,
    triple_click: bool = False,
    hover_only: bool = False,
    modifiers: Optional[List[str]] = None,
    physical_click: bool = False,
) -> Dict[str, Any]:
    obs = observer.last_observation or observer.observe(include_screenshot=False, include_ocr=bool(target_text))
    pt, el, mode = _resolve_target_point(observer, obs, element_id, x, y, target_text=target_text)
    if pt is None:
        return {"ok": False, "verified": False, "error": mode}

    # Priority 1: Native UIA InvokePattern ONLY for standard native UIA single left-click
    # (Skip for OCR targets, hover, right/middle/double/triple click, modifiers, or forced physical click)
    if (
        isinstance(el, UiElement)
        and not physical_click
        and not hover_only
        and not modifiers
        and button == "left"
        and not double_click
        and not triple_click
    ):
        uia_ok, uia_msg = invoke_uia_element_by_match(
            obs.hwnd, el.name, el.role, el.automation_id, rect_hint=el.rect
        )
        if uia_ok:
            return {
                "ok": True,
                "verified": True,
                "method": "uia_pattern",
                "detail": uia_msg,
                "element_id": el.id,
                "element_name": el.name,
            }

    # Priority 2: Smooth human-like physical cursor glide + DPI-aware Win32 SendInput
    # Works universally on ALL apps: OBS (Qt), Discord/Spotify (Electron), browsers, games, canvases, Win32, UWP!
    px, py = pt
    _smooth_move_cursor(px, py)
    if hover_only:
        time.sleep(0.06)
        return {
            "ok": True,
            "verified": True,
            "method": "human_hover",
            "physical_xy": [px, py],
            "element_id": el.id if el else None,
            "target_mode": mode,
        }

    clicks = 3 if triple_click else (2 if double_click else 1)
    held = _hold_modifiers(modifiers)
    try:
        res = helper.call("automation", {"cmd": "click", "args": [str(px), str(py), button, str(clicks)]})
    finally:
        _release_modifiers(held)
    ok = bool(res.get("ok"))
    return {
        "ok": ok,
        "verified": ok,
        "method": f"sendinput_{mode}",
        "physical_xy": [px, py],
        "button": button,
        "clicks": clicks,
        "element_id": el.id if el else None,
        "detail": res,
    }


def type_text_action(
    helper: NativeHelperClient,
    observer: DesktopObserver,
    *,
    text: str,
    element_id: Optional[str] = None,
    target_text: Optional[str] = None,
    x: Optional[float] = None,
    y: Optional[float] = None,
    press_enter: bool = False,
    clear_first: bool = False,
) -> Dict[str, Any]:
    obs = observer.last_observation or observer.observe(include_screenshot=False, include_ocr=bool(target_text))
    el = None
    pt: Optional[Tuple[int, int]] = None
    if element_id or target_text or (x is not None and y is not None):
        pt, el, mode = _resolve_target_point(observer, obs, element_id, x, y, target_text=target_text)
        if pt is None:
            return {"ok": False, "verified": False, "error": mode}

    # Priority 1: UIA ValuePattern when setting single-line text into a native UIA Edit/ComboBox
    if (
        isinstance(el, UiElement)
        and not press_enter
        and "\n" not in text
        and (clear_first or el.role in ("Edit", "ComboBox"))
    ):
        uia_ok, uia_msg = set_uia_value_by_match(obs.hwnd, text, name=el.name, automation_id=el.automation_id)
        if uia_ok:
            return {"ok": True, "verified": True, "method": "uia_value_pattern", "detail": uia_msg}

    # Focus target coordinate or element like a human (smooth glide + click)
    if pt is not None:
        _smooth_move_cursor(pt[0], pt[1])
        helper.call("automation", {"cmd": "click", "args": [str(pt[0]), str(pt[1]), "left", "1"]})
        time.sleep(0.08)

    if clear_first:
        helper.call("automation", {"cmd": "hotkey", "args": ["ctrl", "a"]})
        time.sleep(0.03)
        helper.call("automation", {"cmd": "press_key", "args": ["backspace"]})
        time.sleep(0.03)

    # For multi-line blocks or astral Unicode (emoji), use clipboard paste (restoring prior clipboard)
    has_non_bmp = any(ord(ch) > 0xFFFF for ch in text)
    if "\n" in text or has_non_bmp or len(text) > 180:
        prev_clip = None
        try:
            prev_clip = clipboard_action(action="get").get("raw_text")
        except Exception:
            prev_clip = None
        try:
            clipboard_action(action="set", text=text)
            time.sleep(0.03)
            res = helper.call("automation", {"cmd": "hotkey", "args": ["ctrl", "v"]})
            time.sleep(0.05)
            ok = bool(res.get("ok"))
            method = "clipboard_paste"
        finally:
            if prev_clip is not None:
                try:
                    clipboard_action(action="set", text=str(prev_clip))
                except Exception:
                    pass
    else:
        # Organic human typing cadence for short/medium interactive text (<= 140 chars, visible in motion)
        if len(text) <= 140:
            ok = True
            res = {"ok": True}
            for ch in text:
                if helper.is_stopped():
                    return {"ok": False, "verified": False, "cancelled": True, "error": "stopped_by_global_hotkey"}
                r = helper.call("automation", {"cmd": "type_text", "args": [ch]})
                if not r.get("ok"):
                    ok = False
                    res = r
                    break
                time.sleep(random.uniform(0.012, 0.032))
            method = "sendinput_human_cadence"
        else:
            res = helper.call("automation", {"cmd": "type_text", "args": [text]})
            ok = bool(res.get("ok"))
            method = "sendinput_unicode"

    if ok and press_enter:
        time.sleep(0.03)
        helper.call("automation", {"cmd": "press_key", "args": ["enter"]})
    return {"ok": ok, "verified": ok, "method": method, "chars": len(text), "detail": res}


def press_keys_action(
    helper: NativeHelperClient,
    *,
    keys: List[str],
    repeat: int = 1,
) -> Dict[str, Any]:
    norm = [k.strip().lower() for k in keys if k and k.strip()]
    if not norm:
        return {"ok": False, "verified": False, "error": "empty_keys"}
    last: Dict[str, Any] = {}
    for _ in range(max(1, min(20, int(repeat)))):
        if len(norm) == 1:
            last = helper.call("automation", {"cmd": "press_key", "args": [norm[0]]})
        else:
            last = helper.call("automation", {"cmd": "hotkey", "args": norm})
        if not last.get("ok"):
            return {"ok": False, "verified": False, "error": last.get("error") or last.get("message"), "keys": norm}
    return {"ok": True, "verified": True, "keys": norm, "repeat": repeat}


def scroll_action(
    helper: NativeHelperClient,
    observer: DesktopObserver,
    *,
    direction: str,
    amount: int = 3,
    element_id: Optional[str] = None,
    x: Optional[float] = None,
    y: Optional[float] = None,
) -> Dict[str, Any]:
    obs = observer.last_observation or observer.observe(include_screenshot=False, include_ocr=False)
    if element_id or (x is not None and y is not None):
        pt, _, _ = _resolve_target_point(observer, obs, element_id, x, y)
        if pt is not None:
            _smooth_move_cursor(pt[0], pt[1])
    delta = int(amount) * 120
    if direction == "down":
        delta = -abs(delta)
    elif direction == "up":
        delta = abs(delta)
    elif direction in ("left", "right"):
        # Horizontal wheel via Win32 mouse_event MOUSEEVENTF_HWHEEL (0x01000)
        hdelta = -abs(delta) if direction == "left" else abs(delta)
        ctypes.windll.user32.mouse_event(0x01000, 0, 0, hdelta, 0)
        return {"ok": True, "verified": True, "direction": direction, "amount": amount}

    res = helper.call("automation", {"cmd": "scroll", "args": [str(delta)]})
    ok = bool(res.get("ok"))
    return {"ok": ok, "verified": ok, "direction": direction, "amount": amount, "detail": res}


def drag_action(
    observer: DesktopObserver,
    *,
    from_element_id: Optional[str] = None,
    to_element_id: Optional[str] = None,
    from_x: Optional[float] = None,
    from_y: Optional[float] = None,
    to_x: Optional[float] = None,
    to_y: Optional[float] = None,
    button: str = "left",
) -> Dict[str, Any]:
    enable_per_monitor_dpi_v2()
    obs = observer.last_observation or observer.observe(include_screenshot=False, include_ocr=False)
    p1, _, e1 = _resolve_target_point(observer, obs, from_element_id, from_x, from_y)
    p2, _, e2 = _resolve_target_point(observer, obs, to_element_id, to_x, to_y)
    if p1 is None or p2 is None:
        return {"ok": False, "verified": False, "error": f"drag target error: {e1} / {e2}"}

    user32 = ctypes.windll.user32
    down_flag = 0x0002 if button == "left" else 0x0008
    up_flag = 0x0004 if button == "left" else 0x0010
    _smooth_move_cursor(p1[0], p1[1], steps=6, duration_s=0.04)
    time.sleep(0.03)
    user32.mouse_event(down_flag, 0, 0, 0, 0)
    time.sleep(0.045)
    steps = 16
    for i in range(1, steps + 1):
        t = i / float(steps)
        # Smooth ease-in-out cubic curve so OBS sources, sliders, and windows drag reliably
        ease = 3 * t * t - 2 * t * t * t
        ix = int(round(p1[0] + (p2[0] - p1[0]) * ease))
        iy = int(round(p1[1] + (p2[1] - p1[1]) * ease))
        user32.SetCursorPos(ix, iy)
        time.sleep(0.014)
    time.sleep(0.03)
    user32.mouse_event(up_flag, 0, 0, 0, 0)
    return {"ok": True, "verified": True, "from_xy": list(p1), "to_xy": list(p2), "button": button}


def wait_for_action(
    observer: DesktopObserver,
    *,
    condition: str,
    value: str = "",
    timeout_s: float = 10.0,
) -> Dict[str, Any]:
    """Condition-based wait (never a blind sleep)."""
    t0 = time.monotonic()
    deadline = t0 + max(0.2, min(30.0, float(timeout_s)))
    val_low = (value or "").lower()
    baseline_frame = observer.ring.capture_now() if condition == "screen_change" else None

    while time.monotonic() < deadline:
        if condition == "file_exists":
            if value and os.path.exists(value):
                return {"ok": True, "verified": True, "condition": condition, "elapsed_ms": round((time.monotonic() - t0) * 1000, 1)}
        elif condition == "window_title":
            win = get_active_window_and_cursor()
            if val_low in win["title"].lower() or val_low in win["process"].lower():
                return {"ok": True, "verified": True, "condition": condition, "active_window": win["title"], "elapsed_ms": round((time.monotonic() - t0) * 1000, 1)}
        elif condition == "element_text":
            obs = observer.observe(include_screenshot=False, include_ocr=False)
            for el in obs.elements:
                if val_low in el.name.lower() or val_low in el.value.lower():
                    return {"ok": True, "verified": True, "condition": condition, "element_id": el.id, "elapsed_ms": round((time.monotonic() - t0) * 1000, 1)}
        elif condition == "ocr_text":
            obs = observer.observe(include_screenshot=False, include_ocr=True)
            if val_low in obs.ocr_text.lower():
                return {"ok": True, "verified": True, "condition": condition, "elapsed_ms": round((time.monotonic() - t0) * 1000, 1)}
        elif condition == "screen_change":
            curr = observer.ring.capture_now()
            from nue_agent.perception.capture import frame_diff_score

            score = frame_diff_score(baseline_frame.thumb_gray if baseline_frame else None, curr.thumb_gray)
            if score >= observer.ring.change_threshold:
                return {"ok": True, "verified": True, "condition": condition, "diff_score": round(score, 4), "elapsed_ms": round((time.monotonic() - t0) * 1000, 1)}
        time.sleep(0.12)

    return {"ok": False, "verified": False, "condition": condition, "error": "timeout"}


def read_text_action(
    observer: DesktopObserver,
    *,
    element_id: Optional[str] = None,
    source: str = "auto",
) -> Dict[str, Any]:
    obs = observer.observe(include_screenshot=False, include_ocr=(source == "ocr"))
    raw = ""
    used = source
    if element_id:
        el = obs.get_element(element_id)
        if el is None:
            return {"ok": False, "verified": False, "error": f"element_id '{element_id}' not found"}
        raw = el.value or el.name
        used = "uia_element"
    elif source == "selection":
        raw = obs.selected_text
    elif source == "ocr":
        raw = obs.ocr_text
    elif source == "uia":
        raw = "\n".join(f"[{e.id}:{e.role}] {e.name}" + (f" = {e.value}" if e.value else "") for e in obs.elements)
    else:
        if obs.selected_text:
            raw = obs.selected_text
            used = "selection"
        elif obs.elements:
            raw = "\n".join(f"[{e.id}:{e.role}] {e.name}" + (f" = {e.value}" if e.value else "") for e in obs.elements[:40])
            used = "uia"
        else:
            obs2 = observer.observe(include_screenshot=False, include_ocr=True)
            raw = obs2.ocr_text
            used = "ocr"

    return {
        "ok": True,
        "verified": True,
        "source": used,
        "text": wrap_untrusted_data(f"screen:{used}", raw),
        "raw_length": len(raw),
    }


def _open_clipboard_retry(retries: int = 4, delay_s: float = 0.025) -> None:
    last_exc: Optional[Exception] = None
    for attempt in range(retries):
        try:
            win32clipboard.OpenClipboard()
            return
        except Exception as exc:
            last_exc = exc
            if attempt + 1 < retries:
                time.sleep(delay_s)
    assert last_exc is not None
    raise last_exc


def clipboard_action(*, action: str, text: Optional[str] = None) -> Dict[str, Any]:
    if action == "get":
        _open_clipboard_retry()
        try:
            if win32clipboard.IsClipboardFormatAvailable(win32con.CF_UNICODETEXT):
                data = str(win32clipboard.GetClipboardData(win32con.CF_UNICODETEXT))
            else:
                data = ""
        finally:
            win32clipboard.CloseClipboard()
        return {
            "ok": True,
            "verified": True,
            "action": "get",
            "text": wrap_untrusted_data("clipboard", data),
            "raw_text": data,
        }

    if action == "set":
        val = str(text or "")
        _open_clipboard_retry()
        try:
            win32clipboard.EmptyClipboard()
            win32clipboard.SetClipboardData(win32con.CF_UNICODETEXT, val)
        finally:
            win32clipboard.CloseClipboard()
        # Verify by read-back
        _open_clipboard_retry()
        try:
            readback = str(win32clipboard.GetClipboardData(win32con.CF_UNICODETEXT))
        finally:
            win32clipboard.CloseClipboard()
        return {"ok": True, "verified": readback == val, "action": "set", "chars": len(val)}

    return {"ok": False, "verified": False, "error": f"Unknown clipboard action: {action}"}
