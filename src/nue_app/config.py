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
    parakeet_dir: Path
    kokoro_dir: Path
    speech_manifest: Path
    backend_dir: Path
    nue_engine_exe: Path
    nue_automation_exe: Path
    vision_model_path: Path
    vision_mmproj_path: Path
    nue_vision_exe: Path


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
    parakeet_dir = speech_dir / "parakeet"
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
    models_dir = nue_dir / "runtime" / "models"
    vision_dir = nue_dir / "runtime" / "vision"
    return RuntimePaths(
        root_dir=root_dir,
        nue_dir=nue_dir,
        assets_dir=assets_dir,
        face_pack_dir=face_pack_dir,
        brand_dir=brand_dir,
        speech_dir=speech_dir,
        moonshine_dir=moonshine_dir,
        parakeet_dir=parakeet_dir,
        kokoro_dir=kokoro_dir,
        speech_manifest=speech_manifest,
        backend_dir=backend_dir,
        nue_engine_exe=backend_dir / f"nue_engine{exe_suffix}",
        nue_automation_exe=backend_dir / f"nue_automation{exe_suffix}",
        vision_model_path=models_dir / "llm" / "Nue-Vision-0.8B.gguf",
        vision_mmproj_path=models_dir / "llm-vision" / "Nue-Vision-0.8B-mmproj.gguf",
        nue_vision_exe=vision_dir / f"nue_vision{exe_suffix}",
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
    """Persisted user settings for Nue Desktop Assistant (Dynamic Island pill, hotkeys, locked speech & AI)."""

    offline_only: bool = False
    kokoro_voice: str = DEFAULT_VOICE_ID
    speech_speed: float = 1.0
    speak_replies: bool = True
    mic_device: Optional[int] = None
    wake_word_enabled: bool = False
    wake_phrase: str = "Hey Nue"
    custom_vocab: list[str] = field(default_factory=lambda: list(DEFAULT_CUSTOM_VOCAB))
    opacity: float = 1.0
    pause_tolerance_ms: int = 1250
    pill_x: Optional[int] = None
    pill_y: Optional[int] = None

    # Trigger & Hotkey settings
    ptt_key: str = "right ctrl"
    ptt_mode: str = "toggle"  # "toggle" | "hold"
    dictation_key: str = "right alt"
    dictation_mode: str = "clean"  # "exact" | "clean" | "polished"
    command_toggle_key: str = "f1"
    panel_key: str = "f9"
    write_key: str = "ctrl+alt+w"

    # Dynamic Island Pill Appearance & Behavior settings
    hud_rest: bool = True
    hud_character: str = "glow"  # "glow" | "bloub" | "minimal"
    hud_outfit: str = "none"  # "none" | "headphones" | "shades" | "glasses" | "bow"
    hud_seasonal: bool = True
    hud_color: str = "#000000"
    hud_eyes: str = "#FFFFFF"
    hud_mascot: bool = True
    hud_hide_fullscreen: bool = True
    hud_music: bool = True
    now_playing_peek: bool = True
    teleprompter_wpm: int = 155
    start_with_windows: bool = True
    address_title: str = "sir"  # "sir" | "ma'am" | "none"
    default_browser: str = "zen"
    history_days: int = 30

    schema_version: int = 4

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
        if opacity > 1.0:
            opacity = opacity / 100.0
        opacity = max(0.30, min(1.0, opacity))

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

        def _clean_hex(val: Any, fallback: str) -> str:
            s = str(val or "").strip()
            if len(s) == 7 and s.startswith("#"):
                try:
                    int(s[1:], 16)
                    return s.upper()
                except ValueError:
                    pass
            return fallback

        def _clean_key(val: Any, fallback: str) -> str:
            s = str(val or "").strip().lower()
            return s if s else fallback

        raw_schema = _opt_int(raw.get("schema_version")) or 1
        offline_val = bool(raw.get("offline_only", defaults.offline_only))
        if raw_schema < 2:
            offline_val = False
            pause_ms = max(pause_ms, 1250)

        ptt_mode = str(raw.get("ptt_mode", defaults.ptt_mode)).strip().lower()
        if ptt_mode not in ("toggle", "hold"):
            ptt_mode = defaults.ptt_mode

        dict_mode = str(raw.get("dictation_mode", defaults.dictation_mode)).strip().lower()
        if dict_mode not in ("exact", "clean", "polished"):
            dict_mode = defaults.dictation_mode

        hud_char = str(raw.get("hud_character", defaults.hud_character)).strip().lower()
        if hud_char not in ("glow", "bloub", "minimal"):
            hud_char = defaults.hud_character

        hud_outfit = str(raw.get("hud_outfit", defaults.hud_outfit)).strip().lower()
        if hud_outfit not in ("none", "headphones", "shades", "glasses", "bow"):
            hud_outfit = defaults.hud_outfit

        try:
            teleprompter_wpm = max(80, min(320, int(raw.get("teleprompter_wpm", defaults.teleprompter_wpm))))
        except (TypeError, ValueError):
            teleprompter_wpm = defaults.teleprompter_wpm

        addr = str(raw.get("address_title", defaults.address_title)).strip().lower()
        if addr not in ("sir", "ma'am", "none"):
            addr = defaults.address_title

        try:
            history_days = max(1, min(365, int(raw.get("history_days", defaults.history_days))))
        except (TypeError, ValueError):
            history_days = defaults.history_days

        return cls(
            offline_only=offline_val,
            kokoro_voice=voice,
            speech_speed=speed,
            speak_replies=bool(raw.get("speak_replies", defaults.speak_replies)),
            mic_device=mic_device,
            wake_word_enabled=bool(raw.get("wake_word_enabled", False)),
            wake_phrase=str(raw.get("wake_phrase", defaults.wake_phrase)).strip() or defaults.wake_phrase,
            custom_vocab=custom_vocab,
            opacity=opacity,
            pause_tolerance_ms=pause_ms,
            pill_x=_opt_int(raw.get("pill_x")),
            pill_y=_opt_int(raw.get("pill_y")),
            ptt_key=_clean_key(raw.get("ptt_key"), defaults.ptt_key),
            ptt_mode=ptt_mode,
            dictation_key=_clean_key(raw.get("dictation_key"), defaults.dictation_key),
            dictation_mode=dict_mode,
            command_toggle_key=_clean_key(raw.get("command_toggle_key"), defaults.command_toggle_key),
            panel_key=_clean_key(raw.get("panel_key"), defaults.panel_key),
            write_key=_clean_key(raw.get("write_key"), defaults.write_key),
            hud_rest=bool(raw.get("hud_rest", defaults.hud_rest)),
            hud_character=hud_char,
            hud_outfit=hud_outfit,
            hud_seasonal=bool(raw.get("hud_seasonal", defaults.hud_seasonal)),
            hud_color=_clean_hex(raw.get("hud_color"), defaults.hud_color),
            hud_eyes=_clean_hex(raw.get("hud_eyes"), defaults.hud_eyes),
            hud_mascot=bool(raw.get("hud_mascot", defaults.hud_mascot)),
            hud_hide_fullscreen=bool(raw.get("hud_hide_fullscreen", defaults.hud_hide_fullscreen)),
            hud_music=bool(raw.get("hud_music", defaults.hud_music)),
            now_playing_peek=bool(raw.get("now_playing_peek", defaults.now_playing_peek)),
            teleprompter_wpm=teleprompter_wpm,
            start_with_windows=bool(raw.get("start_with_windows", defaults.start_with_windows)),
            address_title=addr,
            default_browser=str(raw.get("default_browser", defaults.default_browser)).strip().lower() or defaults.default_browser,
            history_days=history_days,
            schema_version=4,
        )

    def to_dict(self) -> dict[str, Any]:
        return asdict(self)


def _read_legacy_og_settings(data_dir: Path) -> dict[str, Any]:
    """Import earlier Nue user settings from `<data_dir>/config/nue_settings.json` and `config/.env`."""
    merged: dict[str, Any] = {}
    cfg_dir = data_dir / "config"

    env_path = cfg_dir / ".env"
    if env_path.is_file():
        try:
            for line in env_path.read_text(encoding="utf-8", errors="ignore").splitlines():
                line = line.strip()
                if not line or line.startswith("#") or "=" not in line:
                    continue
                k, v = line.split("=", 1)
                k = k.strip()
                v = v.strip().strip('"').strip("'")
                if k == "NEXUS_PTT_KEY" and v:
                    merged["ptt_key"] = v.lower()
                elif k == "NEXUS_PTT_MODE" and v:
                    merged["ptt_mode"] = v.lower()
                elif k == "NEXUS_DICTATION_KEY" and v:
                    merged["dictation_key"] = v.lower()
                elif k == "NEXUS_DICTATION_MODE" and v:
                    merged["dictation_mode"] = v.lower()
                elif k == "NEXUS_CMD_TOGGLE_KEY" and v:
                    merged["command_toggle_key"] = v.lower()
                elif k == "NEXUS_WAKE_PHRASE" and v:
                    merged["wake_phrase"] = v
                elif k == "NEXUS_HUD_REST":
                    merged["hud_rest"] = v in ("1", "true", "yes")
                elif k == "NEXUS_HUD_CHARACTER" and v:
                    merged["hud_character"] = v.lower()
                elif k == "NEXUS_HUD_COLOR" and v:
                    merged["hud_color"] = v
                elif k == "NEXUS_HUD_EYES" and v:
                    merged["hud_eyes"] = v
                elif k == "NEXUS_HUD_MASCOT":
                    merged["hud_mascot"] = v in ("1", "true", "yes")
                elif k == "NEXUS_HUD_HIDE_FULLSCREEN":
                    merged["hud_hide_fullscreen"] = v in ("1", "true", "yes")
                elif k == "NEXUS_HUD_MUSIC":
                    merged["hud_music"] = v in ("1", "true", "yes")
                elif k == "NEXUS_START_WITH_WINDOWS":
                    merged["start_with_windows"] = v in ("1", "true", "yes")
                elif k == "NEXUS_ADDRESS_TITLE" and v:
                    merged["address_title"] = v.lower()
                elif k == "NEXUS_HUD_OPACITY" and v:
                    try:
                        merged["opacity"] = max(0.30, min(1.0, float(v) / 100.0))
                    except ValueError:
                        pass
                elif k == "NEXUS_HISTORY_DAYS" and v:
                    try:
                        merged["history_days"] = int(v)
                    except ValueError:
                        pass
        except Exception:
            pass

    legacy_json = cfg_dir / "nue_settings.json"
    if legacy_json.is_file():
        try:
            j = json.loads(legacy_json.read_text(encoding="utf-8"))
            if isinstance(j, dict):
                for key in (
                    "address_title",
                    "command_toggle_key",
                    "default_browser",
                    "dictation_key",
                    "hud_character",
                    "hud_color",
                    "hud_eyes",
                    "start_with_windows",
                    "wake_phrase",
                ):
                    if key in j and j[key] not in (None, ""):
                        merged[key] = j[key]
                if "hud_opacity" in j:
                    try:
                        merged["opacity"] = max(0.30, min(1.0, float(j["hud_opacity"]) / 100.0))
                    except (TypeError, ValueError):
                        pass
        except Exception:
            pass

    return merged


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
            legacy = _read_legacy_og_settings(self.data_dir)
            if not self.path.exists():
                settings = NueSettings.from_dict(legacy)
                self._write_locked(settings)
                self._settings = settings
                return settings
            try:
                raw = json.loads(self.path.read_text(encoding="utf-8"))
                if not isinstance(raw, dict):
                    raw = {}
                raw_ver = int(raw.get("schema_version", 1) or 1)
                needs_migrate = raw_ver < 4
                if raw_ver < 3 and legacy:
                    # Fill in earlier Nue pill settings that weren't present in v1/v2
                    combined = dict(legacy)
                    combined.update(raw)
                    # Force opacity from OG if v2 had default 0.96
                    if "hud_color" not in raw and "hud_color" in legacy:
                        combined["hud_color"] = legacy["hud_color"]
                    if "opacity" in legacy and raw_ver < 3:
                        combined["opacity"] = legacy["opacity"]
                    raw = combined
                self._settings = NueSettings.from_dict(raw)
                if needs_migrate:
                    self._write_locked(self._settings)
            except Exception:
                self._settings = NueSettings.from_dict(legacy)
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

                CREATE TABLE IF NOT EXISTS tasks (
                    id TEXT PRIMARY KEY,
                    title TEXT NOT NULL,
                    done INTEGER NOT NULL DEFAULT 0,
                    due_ts REAL,
                    created_at REAL NOT NULL
                );

                CREATE TABLE IF NOT EXISTS notes (
                    id TEXT PRIMARY KEY,
                    content TEXT NOT NULL,
                    tags TEXT NOT NULL DEFAULT '',
                    created_at REAL NOT NULL
                );

                CREATE TABLE IF NOT EXISTS habits (
                    id TEXT PRIMARY KEY,
                    name TEXT NOT NULL UNIQUE,
                    streak INTEGER NOT NULL DEFAULT 0,
                    last_done_date TEXT NOT NULL DEFAULT '',
                    created_at REAL NOT NULL
                );

                CREATE TABLE IF NOT EXISTS reminders (
                    id TEXT PRIMARY KEY,
                    text TEXT NOT NULL,
                    trigger_at REAL NOT NULL,
                    fired INTEGER NOT NULL DEFAULT 0,
                    created_at REAL NOT NULL
                );
                CREATE INDEX IF NOT EXISTS idx_reminders_due
                    ON reminders (fired, trigger_at);

                CREATE TABLE IF NOT EXISTS memories (
                    id TEXT PRIMARY KEY,
                    fact TEXT NOT NULL,
                    created_at REAL NOT NULL
                );

                CREATE TABLE IF NOT EXISTS routines (
                    id TEXT PRIMARY KEY,
                    name TEXT NOT NULL UNIQUE,
                    steps_json TEXT NOT NULL,
                    created_at REAL NOT NULL
                );

                CREATE TABLE IF NOT EXISTS dictionary (
                    wrong_phrase TEXT PRIMARY KEY,
                    replacement TEXT NOT NULL
                );

                CREATE TABLE IF NOT EXISTS snippets (
                    trigger_key TEXT PRIMARY KEY,
                    expansion TEXT NOT NULL
                );

                CREATE TABLE IF NOT EXISTS app_styles (
                    process_name TEXT PRIMARY KEY,
                    style TEXT NOT NULL
                );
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

    # ── Tasks, Notes, Habits, Reminders, Memories, Routines, Personalization ──

    def add_task(self, title: str, due_ts: Optional[float] = None) -> dict[str, Any]:
        tid = str(uuid.uuid4())[:8]
        now = time.time()
        clean = title.strip()
        with self._lock:
            self._conn.execute(
                "INSERT INTO tasks (id, title, done, due_ts, created_at) VALUES (?, ?, 0, ?, ?)",
                (tid, clean, due_ts, now),
            )
            self._conn.commit()
        return {"id": tid, "title": clean, "done": False, "due_ts": due_ts, "created_at": now}

    def list_tasks(self, include_done: bool = False) -> list[dict[str, Any]]:
        q = "SELECT id, title, done, due_ts, created_at FROM tasks"
        if not include_done:
            q += " WHERE done = 0"
        q += " ORDER BY done ASC, created_at DESC LIMIT 100"
        with self._lock:
            rows = self._conn.execute(q).fetchall()
        return [
            {"id": r["id"], "title": r["title"], "done": bool(r["done"]), "due_ts": r["due_ts"], "created_at": r["created_at"]}
            for r in rows
        ]

    def complete_task(self, query: str) -> Optional[dict[str, Any]]:
        needle = (query or "").strip().lower()
        tasks = self.list_tasks(include_done=False)
        match = None
        for t in tasks:
            if t["id"].lower() == needle or needle in t["title"].lower():
                match = t
                break
        if match is None and needle.isdigit():
            idx = int(needle) - 1
            if 0 <= idx < len(tasks):
                match = tasks[idx]
        if match is None:
            return None
        with self._lock:
            self._conn.execute("UPDATE tasks SET done = 1 WHERE id = ?", (match["id"],))
            self._conn.commit()
        match["done"] = True
        return match

    def delete_task(self, task_id: str) -> bool:
        with self._lock:
            cur = self._conn.execute("DELETE FROM tasks WHERE id = ?", (task_id,))
            self._conn.commit()
            return cur.rowcount > 0

    def add_note(self, content: str, tags: str = "") -> dict[str, Any]:
        nid = str(uuid.uuid4())[:8]
        now = time.time()
        clean = content.strip()
        with self._lock:
            self._conn.execute(
                "INSERT INTO notes (id, content, tags, created_at) VALUES (?, ?, ?, ?)",
                (nid, clean, tags.strip(), now),
            )
            self._conn.commit()
        return {"id": nid, "content": clean, "tags": tags.strip(), "created_at": now}

    def search_notes(self, query: str = "", limit: int = 50) -> list[dict[str, Any]]:
        needle = (query or "").strip()
        with self._lock:
            if needle:
                like = f"%{needle}%"
                rows = self._conn.execute(
                    "SELECT id, content, tags, created_at FROM notes WHERE content LIKE ? OR tags LIKE ? ORDER BY created_at DESC LIMIT ?",
                    (like, like, limit),
                ).fetchall()
            else:
                rows = self._conn.execute(
                    "SELECT id, content, tags, created_at FROM notes ORDER BY created_at DESC LIMIT ?",
                    (limit,),
                ).fetchall()
        return [dict(r) for r in rows]

    def track_habit(self, name: str, today_iso: str) -> dict[str, Any]:
        clean = name.strip()
        now = time.time()
        with self._lock:
            row = self._conn.execute(
                "SELECT id, name, streak, last_done_date FROM habits WHERE LOWER(name) = LOWER(?)",
                (clean,),
            ).fetchone()
            if row is None:
                hid = str(uuid.uuid4())[:8]
                self._conn.execute(
                    "INSERT INTO habits (id, name, streak, last_done_date, created_at) VALUES (?, ?, 1, ?, ?)",
                    (hid, clean, today_iso, now),
                )
                self._conn.commit()
                return {"id": hid, "name": clean, "streak": 1, "last_done_date": today_iso, "already_logged": False}
            if row["last_done_date"] == today_iso:
                return {"id": row["id"], "name": row["name"], "streak": int(row["streak"]), "last_done_date": today_iso, "already_logged": True}
            new_streak = int(row["streak"]) + 1
            self._conn.execute(
                "UPDATE habits SET streak = ?, last_done_date = ? WHERE id = ?",
                (new_streak, today_iso, row["id"]),
            )
            self._conn.commit()
            return {"id": row["id"], "name": row["name"], "streak": new_streak, "last_done_date": today_iso, "already_logged": False}

    def list_habits(self) -> list[dict[str, Any]]:
        with self._lock:
            rows = self._conn.execute(
                "SELECT id, name, streak, last_done_date, created_at FROM habits ORDER BY streak DESC, name ASC"
            ).fetchall()
        return [dict(r) for r in rows]

    def add_reminder(self, text: str, trigger_at: float) -> dict[str, Any]:
        rid = str(uuid.uuid4())[:8]
        now = time.time()
        clean = text.strip()
        with self._lock:
            self._conn.execute(
                "INSERT INTO reminders (id, text, trigger_at, fired, created_at) VALUES (?, ?, ?, 0, ?)",
                (rid, clean, float(trigger_at), now),
            )
            self._conn.commit()
        return {"id": rid, "text": clean, "trigger_at": float(trigger_at), "fired": False, "created_at": now}

    def list_reminders(self, pending_only: bool = True) -> list[dict[str, Any]]:
        q = "SELECT id, text, trigger_at, fired, created_at FROM reminders"
        if pending_only:
            q += " WHERE fired = 0"
        q += " ORDER BY trigger_at ASC LIMIT 100"
        with self._lock:
            rows = self._conn.execute(q).fetchall()
        return [
            {"id": r["id"], "text": r["text"], "trigger_at": float(r["trigger_at"]), "fired": bool(r["fired"]), "created_at": r["created_at"]}
            for r in rows
        ]

    def pop_due_reminders(self, now_ts: Optional[float] = None) -> list[dict[str, Any]]:
        ts = time.time() if now_ts is None else float(now_ts)
        with self._lock:
            rows = self._conn.execute(
                "SELECT id, text, trigger_at FROM reminders WHERE fired = 0 AND trigger_at <= ? ORDER BY trigger_at ASC",
                (ts,),
            ).fetchall()
            due = [dict(r) for r in rows]
            if due:
                self._conn.executemany(
                    "UPDATE reminders SET fired = 1 WHERE id = ?",
                    [(r["id"],) for r in due],
                )
                self._conn.commit()
        return due

    def add_memory(self, fact: str) -> dict[str, Any]:
        mid = str(uuid.uuid4())[:8]
        now = time.time()
        clean = fact.strip()
        with self._lock:
            self._conn.execute(
                "INSERT INTO memories (id, fact, created_at) VALUES (?, ?, ?)",
                (mid, clean, now),
            )
            self._conn.commit()
        return {"id": mid, "fact": clean, "created_at": now}

    def list_memories(self, limit: int = 100) -> list[dict[str, Any]]:
        with self._lock:
            rows = self._conn.execute(
                "SELECT id, fact, created_at FROM memories ORDER BY created_at DESC LIMIT ?",
                (limit,),
            ).fetchall()
        return [dict(r) for r in rows]

    def forget_memory(self, query: str) -> int:
        needle = (query or "").strip()
        if not needle:
            return 0
        with self._lock:
            cur = self._conn.execute("DELETE FROM memories WHERE LOWER(fact) LIKE LOWER(?)", (f"%{needle}%",))
            self._conn.commit()
            return int(cur.rowcount)

    def save_routine(self, name: str, steps: list[str]) -> dict[str, Any]:
        rid = str(uuid.uuid4())[:8]
        now = time.time()
        clean = name.strip().lower()
        steps_clean = [s.strip() for s in steps if s.strip()]
        with self._lock:
            self._conn.execute(
                "INSERT OR REPLACE INTO routines (id, name, steps_json, created_at) VALUES (?, ?, ?, ?)",
                (rid, clean, json.dumps(steps_clean, ensure_ascii=False), now),
            )
            self._conn.commit()
        return {"id": rid, "name": clean, "steps": steps_clean, "created_at": now}

    def get_routine(self, name: str) -> Optional[dict[str, Any]]:
        clean = (name or "").strip().lower()
        with self._lock:
            row = self._conn.execute(
                "SELECT id, name, steps_json, created_at FROM routines WHERE LOWER(name) = ?",
                (clean,),
            ).fetchone()
        if row is None:
            return None
        try:
            steps = json.loads(row["steps_json"])
        except Exception:
            steps = []
        return {"id": row["id"], "name": row["name"], "steps": steps, "created_at": row["created_at"]}

    def list_routines(self) -> list[dict[str, Any]]:
        with self._lock:
            rows = self._conn.execute("SELECT id, name, steps_json, created_at FROM routines ORDER BY name ASC").fetchall()
        out = []
        for r in rows:
            try:
                steps = json.loads(r["steps_json"])
            except Exception:
                steps = []
            out.append({"id": r["id"], "name": r["name"], "steps": steps, "created_at": r["created_at"]})
        return out

    def set_dictionary_entry(self, wrong_phrase: str, replacement: str) -> None:
        w = (wrong_phrase or "").strip()
        r = (replacement or "").strip()
        if not w or not r:
            return
        with self._lock:
            self._conn.execute(
                "INSERT OR REPLACE INTO dictionary (wrong_phrase, replacement) VALUES (?, ?)",
                (w, r),
            )
            self._conn.commit()

    def delete_dictionary_entry(self, wrong_phrase: str) -> None:
        with self._lock:
            self._conn.execute("DELETE FROM dictionary WHERE wrong_phrase = ?", (wrong_phrase,))
            self._conn.commit()

    def list_dictionary(self) -> dict[str, str]:
        with self._lock:
            rows = self._conn.execute("SELECT wrong_phrase, replacement FROM dictionary ORDER BY wrong_phrase ASC").fetchall()
        return {str(r["wrong_phrase"]): str(r["replacement"]) for r in rows}

    def set_snippet(self, trigger_key: str, expansion: str) -> None:
        k = (trigger_key or "").strip().lower()
        v = (expansion or "").strip()
        if not k or not v:
            return
        with self._lock:
            self._conn.execute(
                "INSERT OR REPLACE INTO snippets (trigger_key, expansion) VALUES (?, ?)",
                (k, v),
            )
            self._conn.commit()

    def delete_snippet(self, trigger_key: str) -> None:
        with self._lock:
            self._conn.execute("DELETE FROM snippets WHERE trigger_key = ?", (trigger_key.strip().lower(),))
            self._conn.commit()

    def list_snippets(self) -> dict[str, str]:
        with self._lock:
            rows = self._conn.execute("SELECT trigger_key, expansion FROM snippets ORDER BY trigger_key ASC").fetchall()
        return {str(r["trigger_key"]): str(r["expansion"]) for r in rows}

    def set_app_style(self, process_name: str, style: str) -> None:
        p = (process_name or "").strip().lower()
        st = (style or "casual").strip().lower()
        if st not in ("casual", "formal", "code") or not p:
            return
        with self._lock:
            self._conn.execute("INSERT OR REPLACE INTO app_styles (process_name, style) VALUES (?, ?)", (p, st))
            self._conn.commit()

    def get_app_style(self, process_name: str) -> str:
        p = (process_name or "").strip().lower()
        with self._lock:
            row = self._conn.execute("SELECT style FROM app_styles WHERE process_name = ?", (p,)).fetchone()
        if row:
            return str(row["style"])
        if any(k in p for k in ("code", "cursor", "windsurf", "pycharm", "idea", "terminal", "powershell", "cmd", "wt.exe")):
            return "code"
        if any(k in p for k in ("outlook", "thunderbird", "winword", "word")):
            return "formal"
        return "casual"

    def export_all_data(self) -> dict[str, Any]:
        sessions = self.list_sessions(limit=200)
        convos = []
        for s in sessions:
            convos.append({**s, "messages": self.get_messages(s["id"], limit=500)})
        return {
            "exported_at": time.time(),
            "sessions": convos,
            "tasks": self.list_tasks(include_done=True),
            "notes": self.search_notes("", limit=500),
            "habits": self.list_habits(),
            "reminders": self.list_reminders(pending_only=False),
            "memories": self.list_memories(limit=500),
            "routines": self.list_routines(),
            "dictionary": self.list_dictionary(),
            "snippets": self.list_snippets(),
        }

    def clear_all_data(self) -> None:
        with self._lock:
            for tbl in ("messages", "sessions", "tasks", "notes", "habits", "reminders", "memories", "routines", "dictionary", "snippets", "app_styles"):
                self._conn.execute(f"DELETE FROM {tbl}")
            self._conn.commit()

    def close(self) -> None:
        with self._lock:
            self._conn.close()
