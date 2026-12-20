"""Configuration, isolated storage (SQLite + JSON), runtime path resolution,
and strict zero-egress enforcement for Nue Desktop Assistant.
"""

from __future__ import annotations

import json
import os
import sqlite3
import sys
import threading
import time
import uuid
from dataclasses import asdict, dataclass, field
from pathlib import Path
from typing import Any, Optional
from urllib.parse import urlparse

from . import DEFAULT_CUSTOM_VOCAB, DEFAULT_VOICE_ID


class OfflineEgressError(RuntimeError):
    """Raised when a non-loopback network request is attempted in offline-only mode."""


_LOOPBACK_HOSTS = frozenset({"127.0.0.1", "localhost", "::1"})


def is_loopback_host(host: Optional[str]) -> bool:
    """Return True strictly for loopback hostnames/addresses."""
    if not host:
        return False
    normalized = host.strip().lower()
    if normalized.startswith("[") and normalized.endswith("]"):
        normalized = normalized[1:-1]
    return normalized in _LOOPBACK_HOSTS


def assert_egress_allowed(url: str, offline_only: bool) -> str:
    """Validate that `url` is allowed under the current `offline_only` policy.

    When `offline_only=True`, ONLY `http`/`https`/`ws`/`wss` loopback URLs
    targeting `127.0.0.1`, `localhost`, or `[::1]` are permitted.
    """
    if not isinstance(url, str) or not url.strip():
        raise OfflineEgressError("Empty URL is not permitted.")

    parsed = urlparse(url.strip())
    scheme = (parsed.scheme or "").lower()
    if scheme not in {"http", "https", "ws", "wss"}:
        if offline_only:
            raise OfflineEgressError(
                f"Blocked non-loopback or unsupported scheme '{scheme}' in offline-only mode."
            )
        return url

    if offline_only and not is_loopback_host(parsed.hostname):
        raise OfflineEgressError(
            f"Offline-only mode blocked external network egress to host '{parsed.hostname}'."
        )
    return url


@dataclass(frozen=True)
class RuntimePaths:
    """Resolved locations of Nue runtime assets, local speech models, and backend executables."""

    root_dir: Path
    nue_dir: Path
    assets_dir: Path
    face_pack_dir: Path
    brand_dir: Path
    speech_dir: Path
    moonshine_dir: Path
    kokoro_dir: Path
    speech_manifest: Path
    backend_dir: Path
    nue_engine_exe: Path
    nue_automation_exe: Path


def _candidate_roots() -> list[Path]:
    """Return ordered candidate directories for resolving Nue runtime assets."""
    candidates: list[Path] = []

    env_root = os.environ.get("NUE_RUNTIME_ROOT")
    if env_root:
        candidates.append(Path(env_root).expanduser().resolve())

    if getattr(sys, "frozen", False):
        exe_dir = Path(sys.executable).resolve().parent
        candidates.append(exe_dir)
        candidates.append(exe_dir.parent)
        meipass = getattr(sys, "_MEIPASS", None)
        if meipass:
            candidates.append(Path(meipass).resolve())
    else:
        # src/nue_app/config.py -> repo root is parents[2]
        pkg_file = Path(__file__).resolve()
        candidates.append(pkg_file.parents[2])
        candidates.append(Path.cwd().resolve())

    # Deduplicate while preserving order
    seen: set[Path] = set()
    unique: list[Path] = []
    for c in candidates:
        if c not in seen:
            seen.add(c)
            unique.append(c)
    return unique


def resolve_runtime_paths() -> RuntimePaths:
    """Locate Nue assets, local Moonshine/Kokoro speech models, and backend binaries.

    Works seamlessly both from source (`python -m nue_app`) and when frozen via PyInstaller
    (`Nue\\Nue.exe` / `sys._MEIPASS`).
    """
    candidates = _candidate_roots()

    root_dir = candidates[0]
    nue_dir = root_dir / "Nue" if (root_dir / "Nue").is_dir() else root_dir

    # Prefer the first candidate that actually hosts runtime/speech or assets
    for cand in candidates:
        if (cand / "Nue" / "runtime" / "speech").is_dir() or (cand / "Nue" / "assets").is_dir():
            root_dir = cand
            nue_dir = cand / "Nue"
            break
        if (cand / "runtime" / "speech").is_dir() or (cand / "assets").is_dir():
            nue_dir = cand
            root_dir = cand.parent if (cand.parent / "backend").is_dir() else cand
            break

    assets_dir = nue_dir / "assets"
    face_pack_dir = assets_dir / "face" / "pack"
    brand_dir = assets_dir / "brand"
    speech_dir = nue_dir / "runtime" / "speech"
    moonshine_dir = speech_dir / "moonshine"
    kokoro_dir = speech_dir / "kokoro"
    speech_manifest = speech_dir / "speech_manifest.json"

    # Backend binaries may live in <root>/backend or alongside Nue/backend
    backend_dir = root_dir / "backend"
    if not backend_dir.is_dir():
        for cand in (nue_dir / "backend", nue_dir.parent / "backend", root_dir / "src" / "target" / "release"):
            if cand.is_dir():
                backend_dir = cand
                break

    exe_suffix = ".exe" if sys.platform == "win32" else ""
    return RuntimePaths(
        root_dir=root_dir,
        nue_dir=nue_dir,
        assets_dir=assets_dir,
        face_pack_dir=face_pack_dir,
        brand_dir=brand_dir,
        speech_dir=speech_dir,
        moonshine_dir=moonshine_dir,
        kokoro_dir=kokoro_dir,
        speech_manifest=speech_manifest,
        backend_dir=backend_dir,
        nue_engine_exe=backend_dir / f"nue_engine{exe_suffix}",
        nue_automation_exe=backend_dir / f"nue_automation{exe_suffix}",
    )


def get_data_dir(override: Optional[str | Path] = None) -> Path:
    """Return Nue's isolated per-user application data directory (separate from Arch)."""
    if override:
        base = Path(override).expanduser().resolve()
    elif os.environ.get("NUE_DATA_DIR"):
        base = Path(os.environ["NUE_DATA_DIR"]).expanduser().resolve()
    elif sys.platform == "win32":
        local_app_data = os.environ.get("LOCALAPPDATA")
        if local_app_data:
            base = Path(local_app_data) / "Nue App"
        else:
            base = Path.home() / "AppData" / "Local" / "Nue App"
    elif sys.platform == "darwin":
        base = Path.home() / "Library" / "Application Support" / "Nue App"
    else:
        xdg = os.environ.get("XDG_DATA_HOME")
        base = (Path(xdg) if xdg else Path.home() / ".local" / "share") / "nue-app"

    base.mkdir(parents=True, exist_ok=True)
    return base


@dataclass
class NueSettings:
    """Persisted user settings for Nue Desktop Assistant."""

    offline_only: bool = False
    kokoro_voice: str = DEFAULT_VOICE_ID
    speech_speed: float = 1.0
    speak_replies: bool = True
    mic_device: Optional[int] = None
    wake_word_enabled: bool = False
    custom_vocab: list[str] = field(default_factory=lambda: list(DEFAULT_CUSTOM_VOCAB))
    opacity: float = 0.96
    pause_tolerance_ms: int = 1250
    pill_x: Optional[int] = None
    pill_y: Optional[int] = None
    schema_version: int = 2

    @classmethod
    def from_dict(cls, raw: dict[str, Any]) -> "NueSettings":
        defaults = cls()
        voice = str(raw.get("kokoro_voice", defaults.kokoro_voice)).strip() or defaults.kokoro_voice
        try:
            speed = float(raw.get("speech_speed", defaults.speech_speed))
        except (TypeError, ValueError):
            speed = defaults.speech_speed
        speed = max(0.5, min(2.0, speed))

        try:
            opacity = float(raw.get("opacity", defaults.opacity))
        except (TypeError, ValueError):
            opacity = defaults.opacity
        opacity = max(0.45, min(1.0, opacity))

        mic_raw = raw.get("mic_device", None)
        mic_device: Optional[int]
        if mic_raw is None or mic_raw == "":
            mic_device = None
        else:
            try:
                mic_device = int(mic_raw)
            except (TypeError, ValueError):
                mic_device = None

        vocab_raw = raw.get("custom_vocab", defaults.custom_vocab)
        if isinstance(vocab_raw, list):
            custom_vocab = [str(v).strip() for v in vocab_raw if str(v).strip()]
        else:
            custom_vocab = list(defaults.custom_vocab)
        if not custom_vocab:
            custom_vocab = list(DEFAULT_CUSTOM_VOCAB)

        try:
            pause_ms = int(raw.get("pause_tolerance_ms", defaults.pause_tolerance_ms))
        except (TypeError, ValueError):
            pause_ms = defaults.pause_tolerance_ms
        pause_ms = max(500, min(2500, pause_ms))

        def _opt_int(val: Any) -> Optional[int]:
            if val is None or val == "":
                return None
            try:
                return int(val)
            except (TypeError, ValueError):
                return None

        raw_schema = _opt_int(raw.get("schema_version")) or 1
        # Migrate legacy v1 settings where offline_only defaulted to True unintentionally
        offline_val = bool(raw.get("offline_only", defaults.offline_only))
        if raw_schema < 2:
            offline_val = False
            pause_ms = max(pause_ms, 1250)

        return cls(
            offline_only=offline_val,
            kokoro_voice=voice,
            speech_speed=speed,
            speak_replies=bool(raw.get("speak_replies", defaults.speak_replies)),
            mic_device=mic_device,
            wake_word_enabled=bool(raw.get("wake_word_enabled", False)),
            custom_vocab=custom_vocab,
            opacity=opacity,
            pause_tolerance_ms=pause_ms,
            pill_x=_opt_int(raw.get("pill_x")),
            pill_y=_opt_int(raw.get("pill_y")),
            schema_version=2,
        )

    def to_dict(self) -> dict[str, Any]:
        return asdict(self)


class SettingsStore:
    """Thread-safe atomic persistence for `nue_settings.json`."""

    def __init__(self, data_dir: Optional[Path] = None) -> None:
        self.data_dir = data_dir or get_data_dir()
        self.path = self.data_dir / "nue_settings.json"
        self._lock = threading.RLock()
        self._settings = self.load()

    @property
    def settings(self) -> NueSettings:
        with self._lock:
            return self._settings

    def load(self) -> NueSettings:
        with self._lock:
            if not self.path.exists():
                settings = NueSettings()
                self._write_locked(settings)
                self._settings = settings
                return settings
            try:
                raw = json.loads(self.path.read_text(encoding="utf-8"))
                if not isinstance(raw, dict):
                    raw = {}
                needs_migrate = int(raw.get("schema_version", 1) or 1) < 2
                self._settings = NueSettings.from_dict(raw)
                if needs_migrate:
                    self._write_locked(self._settings)
            except Exception:
                self._settings = NueSettings()
            return self._settings

    def save(self, settings: Optional[NueSettings] = None) -> NueSettings:
        with self._lock:
            if settings is not None:
                self._settings = settings
            self._write_locked(self._settings)
            return self._settings

    def update(self, **kwargs: Any) -> NueSettings:
        with self._lock:
            data = self._settings.to_dict()
            data.update(kwargs)
            self._settings = NueSettings.from_dict(data)
            self._write_locked(self._settings)
            return self._settings

    def _write_locked(self, settings: NueSettings) -> None:
        self.data_dir.mkdir(parents=True, exist_ok=True)
        tmp = self.path.with_suffix(".json.tmp")
        tmp.write_text(json.dumps(settings.to_dict(), indent=2), encoding="utf-8")
        os.replace(tmp, self.path)


class NueDatabase:
    """Isolated SQLite store (`nue.db`) with `sessions` and `messages` tables."""

    def __init__(self, data_dir: Optional[Path] = None) -> None:
        self.data_dir = data_dir or get_data_dir()
        self.db_path = self.data_dir / "nue.db"
        self._lock = threading.RLock()
        self._conn = sqlite3.connect(str(self.db_path), check_same_thread=False)
        self._conn.row_factory = sqlite3.Row
        self._init_schema()

    def _init_schema(self) -> None:
        with self._lock:
            self._conn.execute("PRAGMA foreign_keys = ON;")
            self._conn.execute("PRAGMA journal_mode = WAL;")
            self._conn.executescript(
                """
                CREATE TABLE IF NOT EXISTS sessions (
                    id TEXT PRIMARY KEY,
                    title TEXT NOT NULL,
                    created_at REAL NOT NULL,
                    updated_at REAL NOT NULL
                );

                CREATE TABLE IF NOT EXISTS messages (
                    id TEXT PRIMARY KEY,
                    session_id TEXT NOT NULL,
                    role TEXT NOT NULL,
                    content TEXT NOT NULL,
                    created_at REAL NOT NULL,
                    metadata_json TEXT NOT NULL DEFAULT '{}',
                    FOREIGN KEY (session_id) REFERENCES sessions(id) ON DELETE CASCADE
                );

                CREATE INDEX IF NOT EXISTS idx_messages_session_created
                    ON messages (session_id, created_at);
                """
            )
            self._conn.commit()

    def create_session(self, title: str = "New Session") -> str:
        now = time.time()
        session_id = str(uuid.uuid4())
        with self._lock:
            self._conn.execute(
                "INSERT INTO sessions (id, title, created_at, updated_at) VALUES (?, ?, ?, ?)",
                (session_id, title.strip() or "New Session", now, now),
            )
            self._conn.commit()
        return session_id

    def list_sessions(self, limit: int = 50) -> list[dict[str, Any]]:
        with self._lock:
            rows = self._conn.execute(
                "SELECT id, title, created_at, updated_at FROM sessions ORDER BY updated_at DESC LIMIT ?",
                (limit,),
            ).fetchall()
        return [dict(r) for r in rows]

    def get_or_create_active_session(self) -> str:
        sessions = self.list_sessions(limit=1)
        if sessions:
            return str(sessions[0]["id"])
        return self.create_session("Nue Session")

    def add_message(
        self,
        session_id: str,
        role: str,
        content: str,
        metadata: Optional[dict[str, Any]] = None,
    ) -> str:
        now = time.time()
        msg_id = str(uuid.uuid4())
        meta_json = json.dumps(metadata or {}, ensure_ascii=False)
        with self._lock:
            self._conn.execute(
                """
                INSERT INTO messages (id, session_id, role, content, created_at, metadata_json)
                VALUES (?, ?, ?, ?, ?, ?)
                """,
                (msg_id, session_id, role, content, now, meta_json),
            )
            self._conn.execute(
                "UPDATE sessions SET updated_at = ? WHERE id = ?",
                (now, session_id),
            )
            self._conn.commit()
        return msg_id

    def get_messages(self, session_id: str, limit: int = 200) -> list[dict[str, Any]]:
        with self._lock:
            rows = self._conn.execute(
                """
                SELECT id, session_id, role, content, created_at, metadata_json
                FROM messages
                WHERE session_id = ?
                ORDER BY created_at ASC
                LIMIT ?
                """,
                (session_id, limit),
            ).fetchall()
        out: list[dict[str, Any]] = []
        for row in rows:
            item = dict(row)
            try:
                item["metadata"] = json.loads(item.pop("metadata_json") or "{}")
            except Exception:
                item["metadata"] = {}
            out.append(item)
        return out

    def clear_all_history(self) -> None:
        with self._lock:
            self._conn.execute("DELETE FROM messages")
            self._conn.execute("DELETE FROM sessions")
            self._conn.commit()

    def close(self) -> None:
        with self._lock:
            self._conn.close()
