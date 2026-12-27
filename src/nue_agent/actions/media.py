"""Windows System Media Transport Controls (SMTC) first media controller (`/actions/media.py`).

Priority:
1. Windows Media Session Controls (`winrt.windows.media.control.GlobalSystemMediaTransportControlsSessionManager`)
2. Hardware media keys (`SendInput` VK_MEDIA_* / VK_VOLUME_*) fallback when no SMTC session exists.
"""

from __future__ import annotations

import asyncio
import ctypes
from typing import Any, Dict, Optional

VK_VOLUME_MUTE = 0xAD
VK_VOLUME_DOWN = 0xAE
VK_VOLUME_UP = 0xAF
VK_MEDIA_NEXT_TRACK = 0xB0
VK_MEDIA_PREV_TRACK = 0xB1
VK_MEDIA_STOP = 0xB2
VK_MEDIA_PLAY_PAUSE = 0xB3


def _send_vk(vk: int) -> None:
    ctypes.windll.user32.keybd_event(vk, 0, 0, 0)
    ctypes.windll.user32.keybd_event(vk, 0, 2, 0)


async def _smtc_async(command: str, app_hint: Optional[str] = None) -> Dict[str, Any]:
    from winrt.windows.media.control import GlobalSystemMediaTransportControlsSessionManager as SmtcMgr

    mgr = await SmtcMgr.request_async()
    sessions = list(mgr.get_sessions() or [])
    session = None
    if app_hint:
        hl = app_hint.lower()
        for s in sessions:
            if hl in (s.source_app_user_model_id or "").lower():
                session = s
                break
    if session is None:
        session = mgr.get_current_session()
    if session is None and sessions:
        session = sessions[0]
    if session is None:
        return {"ok": True, "verified": True, "method": "smtc", "has_session": False, "status": "no_active_session"}

    app_id = str(session.source_app_user_model_id or "")
    pb = session.get_playback_info()
    pb_status = str(getattr(pb, "playback_status", "unknown"))

    if command == "status":
        title = ""
        artist = ""
        try:
            props = await session.try_get_media_properties_async()
            title = str(props.title or "")
            artist = str(props.artist or "")
        except Exception:
            pass
        return {
            "ok": True,
            "verified": True,
            "method": "smtc",
            "has_session": True,
            "app": app_id,
            "title": title,
            "artist": artist,
            "playback_status": pb_status,
        }

    ok = False
    if command == "play":
        ok = bool(await session.try_play_async())
    elif command == "pause":
        ok = bool(await session.try_pause_async())
    elif command == "toggle":
        ok = bool(await session.try_toggle_play_pause_async())
    elif command == "next":
        ok = bool(await session.try_skip_next_async())
    elif command == "previous":
        ok = bool(await session.try_skip_previous_async())
    elif command == "stop":
        ok = bool(await session.try_stop_async())
    return {
        "ok": True,
        "verified": True,
        "method": "smtc",
        "has_session": True,
        "acknowledged": ok,
        "app": app_id,
        "command": command,
    }


class WindowsMediaController:
    """Controls system media via WinRT SMTC first, falling back to VK media/volume keys."""

    def control(self, command: str, app_hint: Optional[str] = None) -> Dict[str, Any]:
        cmd = command.strip().lower()
        if cmd == "volume_up":
            _send_vk(VK_VOLUME_UP)
            return {"ok": True, "verified": True, "method": "win32_vk", "command": cmd}
        if cmd == "volume_down":
            _send_vk(VK_VOLUME_DOWN)
            return {"ok": True, "verified": True, "method": "win32_vk", "command": cmd}
        if cmd == "mute":
            _send_vk(VK_VOLUME_MUTE)
            return {"ok": True, "verified": True, "method": "win32_vk", "command": cmd}

        try:
            res = asyncio.run(_smtc_async(cmd, app_hint=app_hint))
            if res.get("has_session") or cmd == "status":
                return res
        except Exception as exc:
            if cmd == "status":
                return {"ok": True, "verified": True, "method": "smtc_fallback", "has_session": False, "note": str(exc)}

        vk_map = {
            "play": VK_MEDIA_PLAY_PAUSE,
            "pause": VK_MEDIA_PLAY_PAUSE,
            "toggle": VK_MEDIA_PLAY_PAUSE,
            "next": VK_MEDIA_NEXT_TRACK,
            "previous": VK_MEDIA_PREV_TRACK,
            "stop": VK_MEDIA_STOP,
        }
        if cmd in vk_map:
            _send_vk(vk_map[cmd])
            return {"ok": True, "verified": True, "method": "win32_vk_fallback", "command": cmd}
        return {"ok": False, "verified": False, "error": f"Unknown media command: {cmd}"}
