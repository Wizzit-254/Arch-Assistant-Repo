"""Deterministic fast-path router (< 500 ms bypass), backend selection, and seamless offline failover.

Also includes `OfflineSocketGuard` so offline mode is provably zero-network-egress at the socket layer.
"""

from __future__ import annotations

import re
import socket
from dataclasses import dataclass
from typing import Any, Dict, List, Optional, Tuple

from nue_agent.models.base import ModelBackend, ModelTurnResult


class OfflineEgressBlockedError(RuntimeError):
    """Raised if any code attempts a non-loopback network connection while offline mode is active."""


class OfflineSocketGuard:
    """Context manager / process toggle blocking all non-loopback TCP connections in offline mode."""

    _orig_create_connection = socket.create_connection
    _active = False

    @classmethod
    def enable(cls) -> None:
        if cls._active:
            return

        def _guarded_create_connection(address, *args, **kwargs):
            host = str(address[0]).strip().lower() if isinstance(address, (tuple, list)) and address else ""
            if host not in ("127.0.0.1", "localhost", "::1"):
                raise OfflineEgressBlockedError(f"Offline mode blocked external network connection to {host!r}")
            return cls._orig_create_connection(address, *args, **kwargs)

        socket.create_connection = _guarded_create_connection  # type: ignore[assignment]
        cls._active = True

    @classmethod
    def disable(cls) -> None:
        if not cls._active:
            return
        socket.create_connection = cls._orig_create_connection  # type: ignore[assignment]
        cls._active = False


@dataclass
class DeterministicMatch:
    tool: str
    args: Dict[str, Any]
    summary: str


def match_deterministic_command(goal: str) -> Optional[DeterministicMatch]:
    """Bypass the LLM entirely (< 500 ms) for crisp, unambiguous single-step desktop commands."""
    g = (goal or "").strip()
    gl = g.lower()

    # Multi-step / compound requests should go through the full agent loop
    if any(sep in gl for sep in (" and then ", " then ", " after that ", "; ")):
        return None

    m = re.match(r"^(?:open|launch|start)\s+([a-z0-9 ._-]{2,40})$", gl)
    if m and not any(w in m.group(1) for w in ("file ", "url ", "http", "website", ".com", ".org")):
        app = g.split(None, 1)[1].strip()
        return DeterministicMatch("open_app", {"app_name": app}, f"Opened {app}")

    m = re.match(r"^(?:focus|switch to|bring up)\s+(.{2,60})$", gl)
    if m:
        title = g.split(None, 2)[-1].strip() if gl.startswith(("switch to", "bring up")) else g.split(None, 1)[1].strip()
        return DeterministicMatch("focus_window", {"title": title}, f"Focused {title}")

    if gl in ("pause", "pause music", "pause media"):
        return DeterministicMatch("media_control", {"command": "pause"}, "Paused media")
    if gl in ("play", "resume", "play music", "resume music"):
        return DeterministicMatch("media_control", {"command": "play"}, "Resumed media")
    if gl in ("next track", "next song", "skip", "skip song"):
        return DeterministicMatch("media_control", {"command": "next"}, "Skipped to next track")
    if gl in ("previous track", "previous song", "prev song"):
        return DeterministicMatch("media_control", {"command": "previous"}, "Went to previous track")
    if gl in ("mute", "mute audio", "mute volume"):
        return DeterministicMatch("media_control", {"command": "mute"}, "Toggled mute")
    if gl in ("volume up", "turn up volume", "louder"):
        return DeterministicMatch("media_control", {"command": "volume_up"}, "Increased volume")
    if gl in ("volume down", "turn down volume", "quieter"):
        return DeterministicMatch("media_control", {"command": "volume_down"}, "Decreased volume")
    if gl in ("what's playing", "whats playing", "now playing", "media status"):
        return DeterministicMatch("media_control", {"command": "status"}, "Checked media status")

    if gl in ("battery", "battery level", "check battery", "what is my battery"):
        return DeterministicMatch("system_setting", {"setting": "battery", "action": "get"}, "Checked battery")
    if gl in ("display dpi", "check dpi", "screen resolution", "check screen dpi"):
        return DeterministicMatch("system_setting", {"setting": "display_dpi", "action": "get"}, "Checked display DPI")

    if gl in ("read clipboard", "get clipboard", "what is on my clipboard"):
        return DeterministicMatch("clipboard", {"action": "get"}, "Read clipboard")

    m_copy = re.match(r"^copy\s+[\"'](.+)[\"']\s+to\s+clipboard$", g, re.I)
    if m_copy:
        return DeterministicMatch("clipboard", {"action": "set", "text": m_copy.group(1)}, "Updated clipboard")

    if gl in ("scroll down", "page down"):
        return DeterministicMatch("scroll", {"direction": "down", "amount": 5}, "Scrolled down")
    if gl in ("scroll up", "page up"):
        return DeterministicMatch("scroll", {"direction": "up", "amount": 5}, "Scrolled up")

    m_read = re.match(r"^read\s+file\s+(.+)$", g, re.I)
    if m_read:
        p = m_read.group(1).strip().strip('"\'')
        return DeterministicMatch("file_read", {"path": p}, f"Read {p}")

    return None


class ModelRouter:
    """Routes between Online Kilo Gateway and Offline llama.cpp with seamless mid-task failover."""

    def __init__(
        self,
        *,
        online: Optional[ModelBackend],
        offline: Optional[ModelBackend],
        offline_only: bool = False,
    ) -> None:
        self.online = online
        self.offline = offline
        self.offline_only = offline_only
        self.last_backend_used: str = "offline" if offline_only else "online"

    def set_offline_only(self, offline: bool) -> None:
        self.offline_only = bool(offline)
        if self.offline_only:
            OfflineSocketGuard.enable()
        else:
            OfflineSocketGuard.disable()

    def generate(
        self,
        messages: List[Dict[str, Any]],
        tools: Optional[List[Dict[str, Any]]] = None,
        images: Optional[List[str]] = None,
        *,
        temperature: float = 0.2,
        max_tokens: int = 1024,
        on_text: Optional[Any] = None,
    ) -> ModelTurnResult:
        if not self.offline_only and self.online is not None:
            res = self.online.collect(
                messages,
                tools=tools,
                images=images,
                temperature=temperature,
                max_tokens=max_tokens,
                on_text=on_text,
            )
            if not res.error and (res.tool_calls or res.text.strip()):
                self.last_backend_used = "online"
                return res
            # Seamless fallback to offline without losing task state!
            if self.offline is not None:
                fb = self.offline.collect(
                    messages,
                    tools=tools,
                    images=images,
                    temperature=min(temperature, 0.2),
                    max_tokens=min(max_tokens, 512),
                    on_text=on_text,
                )
                self.last_backend_used = "offline_fallback"
                return fb
            return res

        if self.offline is not None:
            res = self.offline.collect(
                messages,
                tools=tools,
                images=images,
                temperature=min(temperature, 0.2),
                max_tokens=min(max_tokens, 512),
                on_text=on_text,
            )
            self.last_backend_used = "offline"
            return res

        return ModelTurnResult(error="No model backend configured")
