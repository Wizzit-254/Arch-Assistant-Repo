"""Authenticated Windows Named Pipe IPC for Nue UI <-> Agent Service <-> Native Helper.

Strictly uses Windows Named Pipes (\\\\.\\pipe\\...) with a per-session CSPRNG token.
Never opens a TCP or UDP network port.
Every message is typed JSON carrying `task_id`, `step_id`, and `timestamp`.
"""

from __future__ import annotations

import json
import secrets
import threading
import time
from dataclasses import dataclass, field
from datetime import datetime, timezone
from typing import Any, Callable, Dict, Optional

import pywintypes
import win32file
import win32pipe
import winerror

PIPE_PREFIX = r"\\.\pipe\nue-agent-"
MAX_MESSAGE_BYTES = 16 * 1024 * 1024  # 16 MiB framed message cap


def utc_now_iso() -> str:
    return datetime.now(timezone.utc).isoformat(timespec="milliseconds").replace("+00:00", "Z")


def new_session_token() -> str:
    return secrets.token_hex(32)


def make_pipe_name(session_id: Optional[str] = None) -> str:
    sid = session_id or secrets.token_hex(8)
    return f"{PIPE_PREFIX}{sid}"


@dataclass
class IpcMessage:
    msg_type: str
    payload: Dict[str, Any] = field(default_factory=dict)
    task_id: str = "system"
    step_id: int = 0
    timestamp: str = field(default_factory=utc_now_iso)
    token: str = ""

    def to_bytes(self) -> bytes:
        doc = {
            "type": self.msg_type,
            "task_id": self.task_id,
            "step_id": int(self.step_id),
            "timestamp": self.timestamp or utc_now_iso(),
            "token": self.token,
            "payload": self.payload,
        }
        return (json.dumps(doc, ensure_ascii=False, separators=(",", ":")) + "\n").encode("utf-8")

    @classmethod
    def from_bytes(cls, raw: bytes) -> "IpcMessage":
        doc = json.loads(raw.decode("utf-8"))
        if not isinstance(doc, dict):
            raise ValueError("IPC message must be a JSON object")
        for req in ("type", "task_id", "step_id", "timestamp"):
            if req not in doc:
                raise ValueError(f"IPC message missing required field: {req}")
        return cls(
            msg_type=str(doc["type"]),
            payload=doc.get("payload") if isinstance(doc.get("payload"), dict) else {},
            task_id=str(doc["task_id"]),
            step_id=int(doc["step_id"]),
            timestamp=str(doc["timestamp"]),
            token=str(doc.get("token", "")),
        )


def _read_framed_line(handle: int) -> Optional[bytes]:
    chunks = bytearray()
    while True:
        try:
            hr, data = win32file.ReadFile(handle, 65536)
        except pywintypes.error as exc:
            if exc.winerror in (winerror.ERROR_BROKEN_PIPE, winerror.ERROR_PIPE_NOT_CONNECTED, winerror.ERROR_NO_DATA):
                return bytes(chunks) if chunks else None
            raise
        if not data:
            return bytes(chunks) if chunks else None
        chunks.extend(data)
        if len(chunks) > MAX_MESSAGE_BYTES:
            raise ValueError("IPC message exceeds maximum size")
        nl = chunks.find(b"\n")
        if nl != -1:
            return bytes(chunks[:nl])


class NamedPipeServer:
    """Multi-client local Named Pipe server requiring per-session token authentication."""

    def __init__(
        self,
        pipe_name: str,
        session_token: str,
        handler: Callable[[IpcMessage], IpcMessage],
    ) -> None:
        if not pipe_name.startswith(r"\\.\pipe\\") and not pipe_name.startswith(r"\\.\pipe" + "\\"):
            raise ValueError("pipe_name must be a local Windows named pipe (\\\\.\\pipe\\...)")
        if not session_token or len(session_token) < 16:
            raise ValueError("session_token must be at least 16 characters")
        self.pipe_name = pipe_name
        self.session_token = session_token
        self._handler = handler
        self._stop = threading.Event()
        self._thread: Optional[threading.Thread] = None

    def start(self) -> None:
        if self._thread and self._thread.is_alive():
            return
        self._stop.clear()
        self._thread = threading.Thread(target=self._serve_loop, name="nue-ipc-server", daemon=True)
        self._thread.start()

    def stop(self) -> None:
        self._stop.set()
        # Wake blocked ConnectNamedPipe cleanly.
        try:
            h = win32file.CreateFile(
                self.pipe_name,
                win32file.GENERIC_READ | win32file.GENERIC_WRITE,
                0,
                None,
                win32file.OPEN_EXISTING,
                0,
                None,
            )
            win32file.CloseHandle(h)
        except Exception:
            pass
        if self._thread:
            self._thread.join(timeout=2.0)

    def _serve_loop(self) -> None:
        while not self._stop.is_set():
            try:
                pipe = win32pipe.CreateNamedPipe(
                    self.pipe_name,
                    win32pipe.PIPE_ACCESS_DUPLEX,
                    win32pipe.PIPE_TYPE_BYTE | win32pipe.PIPE_READMODE_BYTE | win32pipe.PIPE_WAIT | win32pipe.PIPE_REJECT_REMOTE_CLIENTS,
                    win32pipe.PIPE_UNLIMITED_INSTANCES,
                    65536,
                    65536,
                    0,
                    None,
                )
            except Exception:
                time.sleep(0.05)
                continue
            try:
                win32pipe.ConnectNamedPipe(pipe, None)
            except pywintypes.error as exc:
                if exc.winerror != winerror.ERROR_PIPE_CONNECTED:
                    try:
                        win32file.CloseHandle(pipe)
                    except Exception:
                        pass
                    continue
            if self._stop.is_set():
                try:
                    win32pipe.DisconnectNamedPipe(pipe)
                    win32file.CloseHandle(pipe)
                except Exception:
                    pass
                break
            t = threading.Thread(target=self._handle_client, args=(pipe,), daemon=True)
            t.start()

    def _handle_client(self, pipe: int) -> None:
        try:
            raw = _read_framed_line(pipe)
            if not raw:
                return
            try:
                req = IpcMessage.from_bytes(raw)
            except Exception as exc:
                resp = IpcMessage(
                    msg_type="error",
                    payload={"ok": False, "error": f"malformed_message: {exc}"},
                )
                win32file.WriteFile(pipe, resp.to_bytes())
                win32file.FlushFileBuffers(pipe)
                return

            if not secrets.compare_digest(req.token, self.session_token):
                resp = IpcMessage(
                    msg_type="error",
                    task_id=req.task_id,
                    step_id=req.step_id,
                    payload={"ok": False, "error": "unauthorized_token"},
                )
                win32file.WriteFile(pipe, resp.to_bytes())
                win32file.FlushFileBuffers(pipe)
                return

            resp = self._handler(req)
            resp.token = ""  # Never echo secrets unnecessarily
            win32file.WriteFile(pipe, resp.to_bytes())
            win32file.FlushFileBuffers(pipe)
        except Exception:
            pass
        finally:
            try:
                win32pipe.DisconnectNamedPipe(pipe)
            except Exception:
                pass
            try:
                win32file.CloseHandle(pipe)
            except Exception:
                pass


class NamedPipeClient:
    """Synchronous client for local Named Pipe IPC."""

    def __init__(self, pipe_name: str, session_token: str, timeout_ms: int = 5000) -> None:
        self.pipe_name = pipe_name
        self.session_token = session_token
        self.timeout_ms = timeout_ms

    def request(
        self,
        msg_type: str,
        payload: Optional[Dict[str, Any]] = None,
        task_id: str = "system",
        step_id: int = 0,
    ) -> IpcMessage:
        deadline = time.monotonic() + (self.timeout_ms / 1000.0)
        handle = None
        last_err: Optional[Exception] = None
        while time.monotonic() < deadline:
            try:
                handle = win32file.CreateFile(
                    self.pipe_name,
                    win32file.GENERIC_READ | win32file.GENERIC_WRITE,
                    0,
                    None,
                    win32file.OPEN_EXISTING,
                    0,
                    None,
                )
                break
            except pywintypes.error as exc:
                last_err = exc
                if exc.winerror == winerror.ERROR_PIPE_BUSY:
                    try:
                        win32pipe.WaitNamedPipe(self.pipe_name, 250)
                    except Exception:
                        time.sleep(0.02)
                else:
                    time.sleep(0.02)
        if handle is None:
            raise ConnectionError(f"Could not connect to named pipe {self.pipe_name}: {last_err}")
        try:
            msg = IpcMessage(
                msg_type=msg_type,
                payload=payload or {},
                task_id=task_id,
                step_id=step_id,
                token=self.session_token,
            )
            win32file.WriteFile(handle, msg.to_bytes())
            win32file.FlushFileBuffers(handle)
            raw = _read_framed_line(handle)
            if not raw:
                raise ConnectionError("Named pipe closed without response")
            return IpcMessage.from_bytes(raw)
        finally:
            try:
                win32file.CloseHandle(handle)
            except Exception:
                pass
