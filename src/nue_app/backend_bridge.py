"""Authenticated local bridge to `nue_engine` (Online Kilo Code) + managed pre-installed
local `Nue-Vision-0.8B` text/vision server (`nue_vision.exe` on 127.0.0.1:9338) + fallback Ollama.

Security:
  - Strictly loopback-only (`127.0.0.1`).
  - Reads the DPAPI-sealed engine session token from
    `%LOCALAPPDATA%\\Nue App\\secure\\engine_session.bin` (or uses the per-launch
    CSPRNG token generated when Nue spawns `nue_engine.exe`).
  - Enforces `assert_egress_allowed` before every HTTP request.
  - Never prints or logs Bearer tokens or API keys.
  - Pre-installed `Nue-Vision-0.8B.gguf` is the sole local built-in model (zero extra model options).
"""

from __future__ import annotations

import atexit
import base64
import ctypes
import ctypes.wintypes
import json
import os
import secrets
import socket
import subprocess
import sys
import threading
import time
from pathlib import Path
from typing import Any, Callable, Optional

from . import DEFAULT_BRAIN_URL, DEFAULT_ENGINE_URL
from .config import RuntimePaths, assert_egress_allowed, resolve_runtime_paths

ARCH_OLLAMA_URL = "http://127.0.0.1:11435"
LOCAL_VISION_PORT = 9338
LOCAL_VISION_URL = f"http://127.0.0.1:{LOCAL_VISION_PORT}"


def _make_loopback_session():
    """Return a requests.Session that never routes 127.0.0.1 through HTTP_PROXY."""
    import requests

    sess = requests.Session()
    sess.trust_env = False
    return sess


def _is_loopback_port_free(port: int) -> bool:
    try:
        with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
            s.bind(("127.0.0.1", int(port)))
            return True
    except OSError:
        return False


def _pick_free_loopback_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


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


class LocalVisionSupervisor:
    """Silently manages the pre-installed `Nue-Vision-0.8B` local server (`nue_vision.exe`).

    Runs strictly on loopback `127.0.0.1` (default port 9338 with automatic free-port
    fallback on conflict) with bounded CPU threads so an 8 GB / i3 laptop stays lag-free,
    and automatically terminates cleanly when Nue exits.
    """

    def __init__(self, paths: RuntimePaths, port: int = LOCAL_VISION_PORT) -> None:
        self.paths = paths
        self.port = int(port)
        self.base_url = f"http://127.0.0.1:{self.port}"
        self._lock = threading.RLock()
        self._proc: Optional[subprocess.Popen] = None
        self._last_error: str = ""
        self._vision_enabled: bool = False
        self._session = None
        atexit.register(self.shutdown)

    def _http(self):
        if self._session is None:
            self._session = _make_loopback_session()
        return self._session

    @property
    def model_available(self) -> bool:
        return self.paths.vision_model_path.is_file() and self.paths.nue_vision_exe.is_file()

    @property
    def vision_available(self) -> bool:
        return self.model_available and self.paths.vision_mmproj_path.is_file()

    @property
    def last_error(self) -> str:
        return self._last_error

    def is_healthy(self, timeout: float = 0.5) -> bool:
        url = f"{self.base_url}/health"
        try:
            assert_egress_allowed(url, offline_only=True)
            resp = self._http().get(url, timeout=timeout)
            return resp.status_code == 200
        except Exception:
            return False

    def ensure_running(self, wait_seconds: float = 12.0) -> bool:
        if self.is_healthy(timeout=0.4):
            return True
        if not self.model_available:
            self._last_error = "Pre-installed Nue-Vision-0.8B model or vision runtime not found."
            return False

        with self._lock:
            if self.is_healthy(timeout=0.4):
                return True

            if self._proc is None or self._proc.poll() is not None:
                if not _is_loopback_port_free(self.port):
                    self.port = _pick_free_loopback_port()
                    self.base_url = f"http://127.0.0.1:{self.port}"
                exe = self.paths.nue_vision_exe
                model = self.paths.vision_model_path
                mmproj = self.paths.vision_mmproj_path

                # Keep threads conservative so GUI + audio stay 100% smooth on low-core CPUs
                cores = os.cpu_count() or 4
                threads = max(2, min(6, cores // 2 or 2))

                cmd = [
                    str(exe),
                    "--host",
                    "127.0.0.1",
                    "--port",
                    str(self.port),
                    "-m",
                    str(model),
                    "-c",
                    "4096",
                    "-t",
                    str(threads),
                    "--parallel",
                    "1",
                    "--no-webui",
                ]
                if mmproj.is_file():
                    cmd.extend(["--mmproj", str(mmproj)])
                    self._vision_enabled = True
                else:
                    self._vision_enabled = False

                creationflags = getattr(subprocess, "CREATE_NO_WINDOW", 0)
                if sys.platform == "win32":
                    # BELOW_NORMAL_PRIORITY_CLASS keeps desktop UI + audio capture silky smooth
                    creationflags |= 0x00004000
                try:
                    self._proc = subprocess.Popen(
                        cmd,
                        cwd=str(exe.parent),
                        stdout=subprocess.DEVNULL,
                        stderr=subprocess.DEVNULL,
                        creationflags=creationflags,
                    )
                    self._last_error = ""
                except Exception as exc:
                    self._last_error = f"Failed to launch Nue-Vision-0.8B server: {exc}"
                    return False

        deadline = time.monotonic() + max(2.0, wait_seconds)
        while time.monotonic() < deadline:
            if self.is_healthy(timeout=0.5):
                return True
            if self._proc is not None and self._proc.poll() is not None:
                self._last_error = f"Nue-Vision-0.8B server exited with code {self._proc.returncode}"
                return False
            time.sleep(0.25)
        self._last_error = "Timed out waiting for Nue-Vision-0.8B local server to become ready."
        return False

    def shutdown(self) -> None:
        with self._lock:
            proc = self._proc
            self._proc = None
        if proc is not None and proc.poll() is None:
            try:
                proc.terminate()
                proc.wait(timeout=2.0)
            except Exception:
                try:
                    proc.kill()
                except Exception:
                    pass


class EngineBridge:
    """Manages connectivity to `nue_engine` (Online Kilo Code), pre-installed local
    `Nue-Vision-0.8B` (`nue_vision.exe` on 9338), and optional Ollama fallback."""

    def __init__(
        self,
        paths: Optional[RuntimePaths] = None,
        engine_url: str = DEFAULT_ENGINE_URL,
        brain_url: str = DEFAULT_BRAIN_URL,
    ) -> None:
        self.paths = paths or resolve_runtime_paths()
        self.engine_url = engine_url.rstrip("/")
        self.brain_url = brain_url.rstrip("/")
        self.local_vision = LocalVisionSupervisor(self.paths)
        self._lock = threading.RLock()
        self._spawned_proc: Optional[subprocess.Popen] = None
        self._spawned_token: Optional[str] = None
        self._last_mode_label: str = "Connecting..."
        self._last_online_reachable: Optional[bool] = None
        self._session = None
        atexit.register(self.shutdown)

    def _http(self):
        if self._session is None:
            self._session = _make_loopback_session()
        return self._session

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
        url = f"{self.engine_url}/api/health"
        try:
            assert_egress_allowed(url, offline_only=True)
            resp = self._http().get(url, timeout=timeout)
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
            if self._spawned_proc is not None and self._spawned_proc.poll() is not None:
                return False
            time.sleep(0.2)
        return False

    def ensure_local_vision_running(self, wait_seconds: float = 12.0) -> bool:
        return self.local_vision.ensure_running(wait_seconds=wait_seconds)

    def refresh_status(self, offline_only: bool) -> str:
        """Determine live Online (Kilo) vs Pre-installed Local (Nue-Vision-0.8B) status."""
        if offline_only:
            self._last_online_reachable = False
            q_ready = self.local_vision.is_healthy(timeout=0.35) or self.local_vision.model_available
            self._last_mode_label = "Offline · Nue-Vision-0.8B" if q_ready else "Offline · Local"
            return self._last_mode_label

        if self.is_engine_healthy(timeout=0.5):
            try:
                url = f"{self.engine_url}/api/config"
                assert_egress_allowed(url, offline_only=offline_only)
                resp = self._http().get(url, headers=self._auth_headers(), timeout=1.0)
                if resp.status_code == 200:
                    cfg = resp.json()
                    online = bool(cfg.get("online"))
                    self._last_online_reachable = online
                    if online:
                        self._last_mode_label = "Online · Kilo"
                        return self._last_mode_label
            except Exception:
                pass

        if self.local_vision.model_available:
            self._last_mode_label = "Offline · Nue-Vision-0.8B"
            return self._last_mode_label

        self._last_mode_label = "Local Ready"
        return self._last_mode_label

    def shutdown(self) -> None:
        """Terminate child servers cleanly."""
        self.local_vision.shutdown()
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

    def _call_local_vision(
        self,
        messages: list[dict[str, Any]],
        temperature: float = 0.25,
        max_tokens: int = 420,
        cancel_event: Optional[threading.Event] = None,
        on_text_chunk: Optional[Callable[[str], None]] = None,
    ) -> Optional[dict[str, Any]]:
        if not self.local_vision.ensure_running(wait_seconds=12.0):
            return None
        if cancel_event is not None and cancel_event.is_set():
            return {"ok": False, "content": "", "tool_calls": [], "source": "cancelled", "error": "Cancelled"}

        url = f"{self.local_vision.base_url}/v1/chat/completions"
        assert_egress_allowed(url, offline_only=True)

        # Normalize messages (strip tool_calls history if incompatible)
        clean_msgs: list[dict[str, Any]] = []
        for m in messages:
            role = m.get("role", "user")
            if role not in ("system", "user", "assistant"):
                continue
            content = m.get("content")
            if content:
                clean_msgs.append({"role": role, "content": content})

        try:
            resp = self._http().post(
                url,
                json={
                    "model": "nue-vision-0.8b",
                    "messages": clean_msgs,
                    "temperature": temperature,
                    "max_tokens": max_tokens,
                    "stream": False,
                },
                timeout=(2.0, 60.0),
            )
            if resp.status_code == 200:
                data = resp.json()
                choice = (data.get("choices") or [{}])[0]
                msg = choice.get("message") or {}
                content = str(msg.get("content") or "").strip()
                # Strip any <think>...</think> blocks emitted by Nue-Vision reasoning tags
                if "</think>" in content:
                    content = content.split("</think>", 1)[-1].strip()
                if content:
                    self._last_mode_label = "Offline · Nue-Vision-0.8B"
                    if on_text_chunk:
                        on_text_chunk(content)
                    return {
                        "ok": True,
                        "content": content,
                        "tool_calls": [],
                        "source": "local:nue-vision-0.8b",
                        "error": "",
                    }
        except Exception:
            pass
        return None

    def vision_completion(
        self,
        image_png_bytes: bytes,
        prompt: str,
        system_prompt: str = "",
        offline_only: bool = False,
        cancel_event: Optional[threading.Event] = None,
    ) -> dict[str, Any]:
        """Run multimodal screen understanding via Online Kilo (when online) or pre-installed
        local Nue-Vision-0.8B vision (`mmproj`) offline."""
        mime = "image/png" if image_png_bytes.startswith(b"\x89PNG\r\n\x1a\n") else "image/jpeg"
        b64 = base64.b64encode(image_png_bytes).decode("ascii")
        user_content: list[dict[str, Any]] = [
            {"type": "text", "text": prompt},
            {"type": "image_url", "image_url": {"url": f"data:{mime};base64,{b64}"}},
        ]
        msgs: list[dict[str, Any]] = []
        if system_prompt:
            msgs.append({"role": "system", "content": system_prompt})
        msgs.append({"role": "user", "content": user_content})

        if offline_only:
            q_res = self._call_local_vision(msgs, temperature=0.2, max_tokens=360, cancel_event=cancel_event)
            if q_res is not None:
                return q_res
            return {"ok": False, "content": "", "tool_calls": [], "source": "none", "error": self.local_vision.last_error}

        # Try Online Kilo first, then local Nue-Vision-0.8B vision
        online_res = self.chat_completion(
            messages=msgs,
            offline_only=False,
            tools=None,
            temperature=0.2,
            cancel_event=cancel_event,
        )
        if online_res.get("ok"):
            return online_res

        q_res = self._call_local_vision(msgs, temperature=0.2, max_tokens=360, cancel_event=cancel_event)
        if q_res is not None:
            return q_res
        return online_res

    def chat_completion(
        self,
        messages: list[dict[str, Any]],
        offline_only: bool = False,
        tools: Optional[list[dict[str, Any]]] = None,
        temperature: float = 0.25,
        cancel_event: Optional[threading.Event] = None,
        on_text_chunk: Optional[Callable[[str], None]] = None,
    ) -> dict[str, Any]:
        """Run a chat completion via Online Kilo (`nue_engine`) when online, or directly via
        the pre-installed local `Nue-Vision-0.8B` model (`127.0.0.1:9338`) when offline.
        """
        # 0. Strict Offline-Only mode -> prefer pre-installed local Nue-Vision-0.8B immediately!
        if offline_only and self.local_vision.model_available:
            q_res = self._call_local_vision(
                messages=messages,
                temperature=temperature,
                cancel_event=cancel_event,
                on_text_chunk=on_text_chunk,
            )
            if q_res is not None:
                return q_res

        # 1. Primary online path: `nue_engine` OpenAI-compatible endpoint (Kilo Code + tool calling)
        if not offline_only and self.ensure_engine_running(wait_seconds=4.5):
            openai_url = f"{self.engine_url}/api/openai/v1/chat/completions"
            assert_egress_allowed(openai_url, offline_only=offline_only)
            headers = self._auth_headers()

            payload: dict[str, Any] = {
                "model": "online-nemotron",
                "messages": messages,
                "temperature": temperature,
                "offline_only": False,
                "force_local": False,
                "stream": False,
            }
            if tools:
                payload["tools"] = tools
                payload["tool_choice"] = "auto"

            try:
                resp = self._http().post(
                    openai_url,
                    headers=headers,
                    json=payload,
                    timeout=(2.0, 60.0),
                )
                if resp.status_code == 200:
                    data = resp.json()
                    choice = (data.get("choices") or [{}])[0]
                    msg = choice.get("message") or {}
                    content = str(msg.get("content") or "").strip()
                    tool_calls = msg.get("tool_calls") or []
                    model_used = str(data.get("model") or "online")
                    self._last_mode_label = (
                        "Online · Kilo"
                        if ("nemotron" in model_used.lower() or "online" in model_used.lower())
                        else "Offline · Nue-Vision-0.8B"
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

            # 2. Secondary online path: `nue_engine /api/chat`
            engine_chat_url = f"{self.engine_url}/api/chat"
            assert_egress_allowed(engine_chat_url, offline_only=offline_only)
            try:
                resp = self._http().post(
                    engine_chat_url,
                    headers=self._auth_headers(),
                    json={
                        "messages": messages,
                        "offline_only": False,
                        "force_local": False,
                        "temperature": temperature,
                        "stream": False,
                    },
                    timeout=(2.0, 60.0),
                )
                if resp.status_code == 200:
                    data = resp.json()
                    msg = data.get("message") or {}
                    content = str(msg.get("content") or data.get("content") or "").strip()
                    model_used = str(data.get("model") or "nue_engine")
                    if content:
                        self._last_mode_label = "Online · Kilo" if "online" in model_used.lower() else "Offline · Local"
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

        # 3. Seamless offline fallback: Pre-installed local Nue-Vision-0.8B (`127.0.0.1:9338`)
        if self.local_vision.model_available:
            q_res = self._call_local_vision(
                messages=messages,
                temperature=temperature,
                cancel_event=cancel_event,
                on_text_chunk=on_text_chunk,
            )
            if q_res is not None:
                return q_res

        # 4. Last-resort local Ollama fallback (11435 / 11434)
        for base_url in (ARCH_OLLAMA_URL, self.brain_url):
            model_name = self._pick_ollama_model(base_url, offline_only=offline_only)
            if not model_name:
                continue
            chat_url = f"{base_url}/api/chat"
            assert_egress_allowed(chat_url, offline_only=offline_only)
            try:
                resp = self._http().post(
                    chat_url,
                    json={
                        "model": model_name,
                        "messages": messages,
                        "stream": False,
                        "options": {"temperature": temperature, "num_predict": 420},
                    },
                    timeout=(1.5, 60.0),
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
            "error": "No online or local Nue-Vision-0.8B model server responded.",
        }

    def _pick_ollama_model(self, base_url: str, offline_only: bool) -> Optional[str]:
        tags_url = f"{base_url}/api/tags"
        try:
            assert_egress_allowed(tags_url, offline_only=offline_only)
            resp = self._http().get(tags_url, timeout=0.6)
            if resp.status_code != 200:
                return None
            models = resp.json().get("models") or []
            names = [str(m.get("name") or "").strip() for m in models if m.get("name")]
            if not names:
                return None
            for preferred in ("nue-vision", "luna", "wun-lite", "mushy", "canto"):
                for n in names:
                    if preferred in n.lower():
                        return n
            return names[0]
        except Exception:
            return None
