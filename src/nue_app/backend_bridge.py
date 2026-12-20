"""Authenticated local bridge to `nue_engine` (online Kilo Code + offline Ollama)
and automatic background engine lifecycle management for Nue Desktop Assistant.

Security:
  - Loopback-only (`127.0.0.1`).
  - Reads the DPAPI-sealed engine session token from
    `%LOCALAPPDATA%\\Nue App\\secure\\engine_session.bin` (or uses the per-launch
    CSPRNG token generated when Nue spawns `nue_engine.exe`).
  - Strictly enforces `assert_egress_allowed` before every HTTP request.
  - Never prints or logs Bearer tokens or API keys.
"""

from __future__ import annotations

import ctypes
import ctypes.wintypes
import json
import os
import secrets
import subprocess
import sys
import threading
import time
from pathlib import Path
from typing import Any, Callable, Optional

from . import DEFAULT_BRAIN_URL, DEFAULT_ENGINE_URL
from .config import RuntimePaths, assert_egress_allowed, resolve_runtime_paths

ARCH_OLLAMA_URL = "http://127.0.0.1:11435"


class _DATA_BLOB(ctypes.Structure):
    _fields_ = [
        ("cbData", ctypes.wintypes.DWORD),
        ("pbData", ctypes.POINTER(ctypes.c_char)),
    ]


def _dpapi_unprotect(cipher: bytes) -> Optional[bytes]:
    """Unprotect a Windows DPAPI CurrentUser blob without external dependencies."""
    if sys.platform != "win32" or not cipher:
        return None
    try:
        crypt32 = ctypes.windll.crypt32
        kernel32 = ctypes.windll.kernel32
        buf = ctypes.create_string_buffer(cipher, len(cipher))
        in_blob = _DATA_BLOB(len(cipher), buf)
        out_blob = _DATA_BLOB()
        ok = crypt32.CryptUnprotectData(
            ctypes.byref(in_blob),
            None,
            None,
            None,
            None,
            0x01,  # CRYPTPROTECT_UI_FORBIDDEN
            ctypes.byref(out_blob),
        )
        if not ok or not out_blob.pbData or out_blob.cbData == 0:
            return None
        try:
            return ctypes.string_at(out_blob.pbData, out_blob.cbData)
        finally:
            kernel32.LocalFree(out_blob.pbData)
    except Exception:
        return None


def read_dpapi_session_token() -> Optional[str]:
    """Read the active `nue_engine` Bearer token sealed with Windows DPAPI."""
    if sys.platform != "win32":
        return os.environ.get("ARCH_API_TOKEN") or None
    base = os.environ.get("LOCALAPPDATA") or os.environ.get("USERPROFILE") or ""
    if not base:
        return None
    tok_path = Path(base) / "Nue App" / "secure" / "engine_session.bin"
    if not tok_path.is_file():
        return None
    try:
        raw = tok_path.read_bytes()
        plain = _dpapi_unprotect(raw)
        if not plain:
            return None
        tok = plain.decode("utf-8", errors="ignore").strip()
        return tok or None
    except Exception:
        return None


class EngineBridge:
    """Manages connectivity to `nue_engine` (9332) and local Ollama (11435 / 11434)."""

    def __init__(
        self,
        paths: Optional[RuntimePaths] = None,
        engine_url: str = DEFAULT_ENGINE_URL,
        brain_url: str = DEFAULT_BRAIN_URL,
    ) -> None:
        self.paths = paths or resolve_runtime_paths()
        self.engine_url = engine_url.rstrip("/")
        self.brain_url = brain_url.rstrip("/")
        self._lock = threading.RLock()
        self._spawned_proc: Optional[subprocess.Popen] = None
        self._spawned_token: Optional[str] = None
        self._last_mode_label: str = "Connecting..."
        self._last_online_reachable: Optional[bool] = None

    @property
    def mode_label(self) -> str:
        return self._last_mode_label

    @property
    def online_reachable(self) -> Optional[bool]:
        return self._last_online_reachable

    def _get_token(self) -> Optional[str]:
        tok = read_dpapi_session_token()
        if tok:
            return tok
        return self._spawned_token

    def _auth_headers(self) -> dict[str, str]:
        headers = {"Content-Type": "application/json"}
        tok = self._get_token()
        if tok:
            headers["Authorization"] = f"Bearer {tok}"
        return headers

    def is_engine_healthy(self, timeout: float = 0.6) -> bool:
        import requests

        url = f"{self.engine_url}/api/health"
        try:
            assert_egress_allowed(url, offline_only=True)
            resp = requests.get(url, timeout=timeout)
            return resp.status_code == 200
        except Exception:
            return False

    def ensure_engine_running(self, wait_seconds: float = 6.0) -> bool:
        """Ensure `backend/nue_engine.exe` is running on loopback port 9332."""
        if self.is_engine_healthy(timeout=0.5):
            return True

        with self._lock:
            if self.is_engine_healthy(timeout=0.5):
                return True

            exe = self.paths.nue_engine_exe
            if not exe.is_file():
                # Fallback search alongside root or src/target/release
                for cand in (
                    self.paths.root_dir / "backend" / exe.name,
                    self.paths.nue_dir.parent / "backend" / exe.name,
                    self.paths.root_dir / "src" / "target" / "release" / exe.name,
                ):
                    if cand.is_file():
                        exe = cand
                        break
            if not exe.is_file():
                return False

            # Avoid spawning duplicates if a prior child is still booting
            if self._spawned_proc is None or self._spawned_proc.poll() is not None:
                token = secrets.token_hex(32)
                self._spawned_token = token
                env = os.environ.copy()
                env["ARCH_API_TOKEN"] = token
                if getattr(sys, "frozen", False):
                    env["ARCH_MANAGED"] = "1"
                else:
                    env.pop("ARCH_MANAGED", None)
                creationflags = getattr(subprocess, "CREATE_NO_WINDOW", 0)
                try:
                    self._spawned_proc = subprocess.Popen(
                        [str(exe)],
                        cwd=str(self.paths.root_dir),
                        env=env,
                        stdout=subprocess.DEVNULL,
                        stderr=subprocess.DEVNULL,
                        creationflags=creationflags,
                    )
                except Exception:
                    return False

        deadline = time.monotonic() + max(1.0, wait_seconds)
        while time.monotonic() < deadline:
            if self.is_engine_healthy(timeout=0.5):
                return True
            time.sleep(0.2)
        return False

    def refresh_status(self, offline_only: bool) -> str:
        """Query `nue_engine /api/config` to determine live Online vs Offline status."""
        import requests

        if offline_only:
            self._last_online_reachable = False
            self._last_mode_label = "Offline · Local"
            return self._last_mode_label

        if not self.is_engine_healthy(timeout=0.5):
            self._last_mode_label = "Offline · Local"
            return self._last_mode_label

        try:
            url = f"{self.engine_url}/api/config"
            assert_egress_allowed(url, offline_only=offline_only)
            resp = requests.get(url, headers=self._auth_headers(), timeout=1.0)
            if resp.status_code == 200:
                cfg = resp.json()
                online = bool(cfg.get("online"))
                self._last_online_reachable = online
                self._last_mode_label = "Online · Kilo" if online else "Offline · Local"
                return self._last_mode_label
        except Exception:
            pass

        self._last_mode_label = "Local Ready"
        return self._last_mode_label

    def shutdown(self) -> None:
        """Terminate `nue_engine` only if Nue spawned it."""
        with self._lock:
            proc = self._spawned_proc
            self._spawned_proc = None
        if proc is not None and proc.poll() is None:
            try:
                proc.terminate()
                proc.wait(timeout=2.0)
            except Exception:
                try:
                    proc.kill()
                except Exception:
                    pass

    def chat_completion(
        self,
        messages: list[dict[str, Any]],
        offline_only: bool = False,
        tools: Optional[list[dict[str, Any]]] = None,
        temperature: float = 0.25,
        cancel_event: Optional[threading.Event] = None,
        on_text_chunk: Optional[Callable[[str], None]] = None,
    ) -> dict[str, Any]:
        """Run a chat completion (with optional OpenAI tool calling) via `nue_engine`
        (Online Kilo Code when Wi-Fi is available, automatic local Ollama fallback
        when offline, or strict local-only when `offline_only=True`).

        Returns:
            `{"ok": bool, "content": str, "tool_calls": list[dict], "source": str, "error": str}`
        """
        import requests

        self.ensure_engine_running(wait_seconds=5.0)

        # 1. Primary path: `nue_engine` OpenAI-compatible endpoint (supports online Kilo Code,
        #    tools, multimodal vision, AND automatic offline Ollama fallback)
        openai_url = f"{self.engine_url}/api/openai/v1/chat/completions"
        assert_egress_allowed(openai_url, offline_only=offline_only)
        headers = self._auth_headers()

        payload: dict[str, Any] = {
            "model": "luna" if offline_only else "online-nemotron",
            "messages": messages,
            "temperature": temperature,
            "offline_only": offline_only,
            "force_local": offline_only,
            "stream": False,
        }
        if tools:
            payload["tools"] = tools
            payload["tool_choice"] = "auto"

        try:
            resp = requests.post(
                openai_url,
                headers=headers,
                json=payload,
                timeout=(2.0, 90.0),
            )
            if resp.status_code == 200:
                data = resp.json()
                choice = (data.get("choices") or [{}])[0]
                msg = choice.get("message") or {}
                content = str(msg.get("content") or "").strip()
                tool_calls = msg.get("tool_calls") or []
                model_used = str(data.get("model") or ("local" if offline_only else "online"))
                self._last_mode_label = "Offline · Local" if offline_only else (
                    "Online · Kilo" if ("nemotron" in model_used.lower() or "online" in model_used.lower()) else "Offline · Local"
                )
                if content or tool_calls:
                    if content and on_text_chunk:
                        on_text_chunk(content)
                    return {
                        "ok": True,
                        "content": content,
                        "tool_calls": tool_calls if isinstance(tool_calls, list) else [],
                        "source": model_used,
                        "error": "",
                    }
        except Exception:
            pass

        if cancel_event is not None and cancel_event.is_set():
            return {"ok": False, "content": "", "tool_calls": [], "source": "cancelled", "error": "Cancelled"}

        # 2. Secondary path: `nue_engine /api/chat` (plain JSON mode)
        engine_chat_url = f"{self.engine_url}/api/chat"
        assert_egress_allowed(engine_chat_url, offline_only=offline_only)
        try:
            resp = requests.post(
                engine_chat_url,
                headers=self._auth_headers(),
                json={
                    "messages": messages,
                    "offline_only": offline_only,
                    "force_local": offline_only,
                    "temperature": temperature,
                    "stream": False,
                },
                timeout=(2.0, 90.0),
            )
            if resp.status_code == 200:
                data = resp.json()
                msg = data.get("message") or {}
                content = str(msg.get("content") or data.get("content") or "").strip()
                model_used = str(data.get("model") or "nue_engine")
                if content:
                    self._last_mode_label = (
                        "Online · Kilo" if "online" in model_used.lower() else "Offline · Local"
                    )
                    if on_text_chunk:
                        on_text_chunk(content)
                    return {
                        "ok": True,
                        "content": content,
                        "tool_calls": [],
                        "source": model_used,
                        "error": "",
                    }
        except Exception:
            pass

        if cancel_event is not None and cancel_event.is_set():
            return {"ok": False, "content": "", "tool_calls": [], "source": "cancelled", "error": "Cancelled"}

        # 3. Direct local Ollama fallback on 127.0.0.1:11435 (Arch Ollama) or 127.0.0.1:11434
        for base_url in (ARCH_OLLAMA_URL, self.brain_url):
            model_name = self._pick_ollama_model(base_url, offline_only=offline_only)
            if not model_name:
                continue
            chat_url = f"{base_url}/api/chat"
            assert_egress_allowed(chat_url, offline_only=offline_only)
            try:
                resp = requests.post(
                    chat_url,
                    json={
                        "model": model_name,
                        "messages": messages,
                        "stream": False,
                        "options": {"temperature": temperature, "num_predict": 512},
                    },
                    timeout=(1.5, 90.0),
                )
                if resp.status_code == 200:
                    data = resp.json()
                    msg = data.get("message") or {}
                    content = str(msg.get("content") or data.get("response") or "").strip()
                    if content:
                        self._last_mode_label = "Offline · Local"
                        if on_text_chunk:
                            on_text_chunk(content)
                        return {
                            "ok": True,
                            "content": content,
                            "tool_calls": [],
                            "source": f"ollama:{model_name}",
                            "error": "",
                        }
            except Exception:
                continue

        return {
            "ok": False,
            "content": "",
            "tool_calls": [],
            "source": "none",
            "error": "No online or local model server responded.",
        }

    def _pick_ollama_model(self, base_url: str, offline_only: bool) -> Optional[str]:
        import requests

        tags_url = f"{base_url}/api/tags"
        try:
            assert_egress_allowed(tags_url, offline_only=offline_only)
            resp = requests.get(tags_url, timeout=0.8)
            if resp.status_code != 200:
                return None
            models = resp.json().get("models") or []
            names = [str(m.get("name") or "").strip() for m in models if m.get("name")]
            if not names:
                return None
            for preferred in ("luna", "wun-lite", "mushy", "qwen2.5:3b", "qwen"):
                for n in names:
                    if preferred in n.lower():
                        return n
            return names[0]
        except Exception:
            return None
