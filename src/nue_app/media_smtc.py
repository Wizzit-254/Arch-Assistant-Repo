"""Zero-lag native Windows SMTC (System Media Transport Controls) observer for Nue.

Runs entirely on a dedicated background daemon thread using native WinRT bindings
(`winrt.windows.media.control`) so it NEVER spawns PowerShell processes and NEVER
blocks the Qt GUI event loop. Provides track title, artist, playback status,
progress ratio, album thumbnail bytes, and instant prev/play-pause/next controls.
"""

from __future__ import annotations

import asyncio
import sys
import threading
import time
from dataclasses import dataclass
from typing import Callable, Optional


@dataclass(frozen=True)
class NowPlayingInfo:
    active: bool = False
    playing: bool = False
    title: str = ""
    artist: str = ""
    album: str = ""
    source_app: str = ""
    position_s: float = 0.0
    duration_s: float = 0.0
    thumbnail_bytes: bytes = b""

    @property
    def track_key(self) -> str:
        return f"{self.title}::{self.artist}".strip()

    @property
    def progress(self) -> float:
        if self.duration_s <= 0.1:
            return 0.0
        return max(0.0, min(1.0, self.position_s / self.duration_s))


class MediaSMTCObserver:
    """Background WinRT SMTC media monitor with throttled change callbacks."""

    def __init__(
        self,
        on_update: Optional[Callable[[NowPlayingInfo, bool], None]] = None,
        poll_interval_s: float = 1.5,
    ) -> None:
        self._on_update = on_update
        self._poll_interval = max(0.8, float(poll_interval_s))
        self._stop_event = threading.Event()
        self._lock = threading.RLock()
        self._current = NowPlayingInfo()
        self._last_track_key = ""
        self._cached_thumb_key = ""
        self._cached_thumb_bytes = b""
        self._thread: Optional[threading.Thread] = None
        self._cmd_queue: list[str] = []

    @property
    def current(self) -> NowPlayingInfo:
        with self._lock:
            return self._current

    def start(self) -> None:
        if sys.platform != "win32":
            return
        if self._thread is not None and self._thread.is_alive():
            return
        self._stop_event.clear()
        self._thread = threading.Thread(target=self._thread_entry, name="nue-smtc-observer", daemon=True)
        self._thread.start()

    def stop(self) -> None:
        self._stop_event.set()

    def send_command(self, action: str) -> None:
        """Queue a non-blocking SMTC playback command ('toggle', 'next', 'previous')."""
        with self._lock:
            self._cmd_queue.append((action or "").strip().lower())

    def _thread_entry(self) -> None:
        try:
            asyncio.run(self._async_loop())
        except Exception:
            pass

    async def _async_loop(self) -> None:
        try:
            from winrt.windows.media.control import (
                GlobalSystemMediaTransportControlsSessionManager as SessionManager,
                GlobalSystemMediaTransportControlsSessionPlaybackStatus as PlaybackStatus,
            )
            from winrt.windows.storage.streams import DataReader
        except Exception:
            return

        manager = None
        while not self._stop_event.is_set():
            try:
                if manager is None:
                    manager = await SessionManager.request_async()

                # Execute any queued playback commands promptly
                pending_cmds: list[str] = []
                with self._lock:
                    if self._cmd_queue:
                        pending_cmds = list(self._cmd_queue)
                        self._cmd_queue.clear()

                session = manager.get_current_session()
                if session is not None and pending_cmds:
                    for cmd in pending_cmds:
                        try:
                            if cmd in ("toggle", "play", "pause"):
                                await session.try_toggle_play_pause_async()
                            elif cmd == "next":
                                await session.try_skip_next_async()
                            elif cmd in ("previous", "prev"):
                                await session.try_skip_previous_async()
                        except Exception:
                            pass

                info = NowPlayingInfo()
                if session is not None:
                    pb = session.get_playback_info()
                    status = pb.playback_status if pb is not None else None
                    is_playing = status == PlaybackStatus.PLAYING
                    is_paused = status == PlaybackStatus.PAUSED
                    if is_playing or is_paused:
                        props = await session.try_get_media_properties_async()
                        title = str(getattr(props, "title", "") or "").strip()
                        artist = str(getattr(props, "artist", "") or "").strip()
                        album = str(getattr(props, "album_title", "") or "").strip()
                        source_app = str(getattr(session, "source_app_user_model_id", "") or "").strip()

                        pos_s = 0.0
                        dur_s = 0.0
                        try:
                            tl = session.get_timeline_properties()
                            if tl is not None:
                                pos_td = getattr(tl, "position", None)
                                end_td = getattr(tl, "end_time", None)
                                if pos_td is not None:
                                    pos_s = max(0.0, float(pos_td.total_seconds()))
                                if end_td is not None:
                                    dur_s = max(0.0, float(end_td.total_seconds()))
                        except Exception:
                            pass

                        track_key = f"{title}::{artist}".strip()
                        thumb_bytes = b""
                        if track_key and track_key == self._cached_thumb_key:
                            thumb_bytes = self._cached_thumb_bytes
                        elif title and getattr(props, "thumbnail", None) is not None:
                            try:
                                stream = await props.thumbnail.open_read_async()
                                size = int(stream.size)
                                if 0 < size <= 2_500_000:
                                    reader = DataReader(stream)
                                    await reader.load_async(size)
                                    buf = bytearray(size)
                                    reader.read_bytes(buf)
                                    thumb_bytes = bytes(buf)
                                    self._cached_thumb_key = track_key
                                    self._cached_thumb_bytes = thumb_bytes
                            except Exception:
                                thumb_bytes = b""

                        if title:
                            info = NowPlayingInfo(
                                active=True,
                                playing=is_playing,
                                title=title,
                                artist=artist,
                                album=album,
                                source_app=source_app,
                                position_s=pos_s,
                                duration_s=dur_s,
                                thumbnail_bytes=thumb_bytes,
                            )

                track_changed = (
                    info.active
                    and bool(info.track_key)
                    and info.track_key != self._last_track_key
                )
                changed = False
                with self._lock:
                    if (
                        info.active != self._current.active
                        or info.playing != self._current.playing
                        or info.track_key != self._current.track_key
                        or abs(info.progress - self._current.progress) >= 0.02
                    ):
                        changed = True
                    self._current = info
                    if info.active and info.track_key:
                        self._last_track_key = info.track_key
                    elif not info.active:
                        self._last_track_key = ""

                if changed and self._on_update:
                    try:
                        self._on_update(info, track_changed)
                    except Exception:
                        pass
            except Exception:
                manager = None

            # Wait in short increments so queued playback commands execute with <150 ms latency
            slept = 0.0
            while slept < self._poll_interval and not self._stop_event.is_set():
                with self._lock:
                    if self._cmd_queue:
                        break
                await asyncio.sleep(0.15)
                slept += 0.15
