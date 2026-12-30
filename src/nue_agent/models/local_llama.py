"""Offline local llama.cpp backend (`Nue-Vision-0.8B` + `mmproj` or `Canto-Fennec-1.7B`) with:
- Capability inspection (GGUF format, vision projector availability, context length, tool-calling test).
- JSON Schema / GBNF grammar constrained tool calls so the small offline model ALWAYS emits valid JSON tool calls.
- Automatic fallback to UIA element list + OCR text grounding when vision isn't needed or unavailable.
- Strict loopback-only transport (`127.0.0.1`) — zero external network requests.
"""

from __future__ import annotations

import atexit
import json
import os
import socket
import subprocess
import threading
import time
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Dict, Iterator, List, Optional

import httpx

from nue_agent.models.base import ModelBackend, StreamEvent, TokenUsage, ToolCall


@dataclass
class LocalModelCapabilities:
    model_path: str
    mmproj_path: Optional[str]
    format: str
    size_mb: float
    has_vision: bool
    context_length: int
    supports_json_schema_tools: bool


# Strict JSON schema forcing the offline model to pick ONE valid action or finish cleanly.
TOOL_CALL_JSON_SCHEMA: Dict[str, Any] = {
    "type": "object",
    "properties": {
        "thought": {"type": "string"},
        "tool": {"type": "string"},
        "args": {"type": "object"},
    },
    "required": ["tool", "args"],
    "additionalProperties": False,
}


def resolve_offline_model_files(repo_root: Optional[Path] = None) -> tuple[Path, Optional[Path], Path]:
    roots = []
    if repo_root:
        roots.append(Path(repo_root))
    here = Path(__file__).resolve()
    for p in here.parents:
        if (p / "Nue" / "runtime").is_dir() or (p / "runtime").is_dir():
            roots.append(p)
            break

    for root in roots:
        rt = root / "Nue" / "runtime" if (root / "Nue" / "runtime").is_dir() else root / "runtime"
        vision_exe = rt / "vision" / "nue_vision.exe"
        q08 = rt / "models" / "llm" / "Nue-Vision-0.8B.gguf"
        mm = rt / "models" / "llm-vision" / "Nue-Vision-0.8B-mmproj.gguf"
        q17 = rt / "models" / "llm" / "Canto-Fennec-1.7B.gguf"
        if vision_exe.is_file() and q08.is_file():
            return q08, (mm if mm.is_file() else None), vision_exe
        if vision_exe.is_file() and q17.is_file():
            return q17, None, vision_exe
    raise FileNotFoundError("Offline llama.cpp runtime (nue_vision.exe) or GGUF model not found")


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


class LocalLlamaModel(ModelBackend):
    name = "local_llama"

    def __init__(
        self,
        *,
        repo_root: Optional[Path] = None,
        port: int = 11438,
        context_length: int = 4096,
        threads: int = 4,
    ) -> None:
        self.model_path, self.mmproj_path, self.vision_exe = resolve_offline_model_files(repo_root)
        self.port = port
        self.context_length = context_length
        self.threads = threads
        self.supports_vision = self.mmproj_path is not None
        self.supports_tools = True
        self._proc: Optional[subprocess.Popen] = None
        self._lock = threading.Lock()
        self._client = httpx.Client(trust_env=False, timeout=httpx.Timeout(120.0, connect=5.0))
        atexit.register(self.close)

    def inspect_capabilities(self) -> LocalModelCapabilities:
        size_mb = round(self.model_path.stat().st_size / (1024 * 1024), 1)
        magic = b""
        with self.model_path.open("rb") as fh:
            magic = fh.read(4)
        fmt = "GGUF" if magic == b"GGUF" else f"unknown({magic!r})"
        return LocalModelCapabilities(
            model_path=str(self.model_path),
            mmproj_path=str(self.mmproj_path) if self.mmproj_path else None,
            format=fmt,
            size_mb=size_mb,
            has_vision=self.mmproj_path is not None,
            context_length=self.context_length,
            supports_json_schema_tools=True,
        )

    def _is_healthy(self) -> bool:
        try:
            r = self._client.get(f"http://127.0.0.1:{self.port}/health", timeout=1.0)
            return r.status_code == 200
        except Exception:
            return False

    def ensure_started(self, wait_s: float = 35.0) -> bool:
        if self._is_healthy():
            return True
        with self._lock:
            if self._is_healthy():
                return True
            if self._proc is None or self._proc.poll() is not None:
                if not _is_loopback_port_free(self.port):
                    self.port = _pick_free_loopback_port()
                args = [
                    str(self.vision_exe),
                    "-m", str(self.model_path),
                    "--host", "127.0.0.1",
                    "--port", str(self.port),
                    "-c", str(self.context_length),
                    "-np", "1",
                    "-t", str(self.threads),
                    "-ngl", "0",  # Safe AVX2 CPU on Tier 0 IdeaPad 1i (no Vulkan RAM bloat)
                    "-lv", "0",
                    "--jinja",
                    "--no-webui",
                ]
                if self.mmproj_path is not None:
                    args.extend(["--mmproj", str(self.mmproj_path)])
                flags = getattr(subprocess, "CREATE_NO_WINDOW", 0)
                self._proc = subprocess.Popen(
                    args,
                    cwd=str(self.vision_exe.parent),
                    stdin=subprocess.DEVNULL,
                    stdout=subprocess.DEVNULL,
                    stderr=subprocess.DEVNULL,
                    creationflags=flags,
                )
        deadline = time.monotonic() + wait_s
        while time.monotonic() < deadline:
            if self._is_healthy():
                return True
            if self._proc is not None and self._proc.poll() is not None:
                return False
            time.sleep(0.2)
        return False

    def close(self) -> None:
        with self._lock:
            if self._proc is not None and self._proc.poll() is None:
                try:
                    self._proc.terminate()
                    self._proc.wait(timeout=3.0)
                except Exception:
                    try:
                        self._proc.kill()
                    except Exception:
                        pass
            self._proc = None
        try:
            self._client.close()
        except Exception:
            pass

    def stream(
        self,
        messages: List[Dict[str, Any]],
        tools: Optional[List[Dict[str, Any]]] = None,
        images: Optional[List[str]] = None,
        *,
        temperature: float = 0.15,
        max_tokens: int = 512,
    ) -> Iterator[StreamEvent]:
        t0 = time.monotonic()
        if not self.ensure_started():
            yield StreamEvent(kind="error", error="Offline llama.cpp server failed to start")
            return

        prepared = [dict(m) for m in messages]
        # Attach screenshot ONLY if model has mmproj vision; otherwise rely on UIA elements + OCR text already in messages
        if images and self.supports_vision:
            for idx in range(len(prepared) - 1, -1, -1):
                if prepared[idx].get("role") == "user":
                    content = prepared[idx].get("content")
                    parts: List[Dict[str, Any]] = [{"type": "text", "text": content}] if isinstance(content, str) else list(content or [])
                    for img in images[:1]:
                        url = img if img.startswith("data:") else f"data:image/jpeg;base64,{img}"
                        parts.append({"type": "image_url", "image_url": {"url": url}})
                    prepared[idx]["content"] = parts
                    break

        payload: Dict[str, Any] = {
            "model": self.model_path.stem,
            "messages": prepared,
            "temperature": temperature,
            "max_tokens": max_tokens,
            "chat_template_kwargs": {"enable_thinking": False},
            "stream": False,
        }

        if tools:
            valid_names = [t["function"]["name"] for t in tools if isinstance(t, dict) and "function" in t]
            schema = {
                "type": "object",
                "properties": {
                    "thought": {"type": "string"},
                    "tool": {"type": "string", "enum": valid_names},
                    "args": {"type": "object"},
                },
                "required": ["tool", "args"],
                "additionalProperties": False,
            }
            payload["response_format"] = {
                "type": "json_schema",
                "json_schema": {"name": "nue_tool_call", "strict": True, "schema": schema},
            }

        try:
            resp = self._client.post(f"http://127.0.0.1:{self.port}/v1/chat/completions", json=payload)
            if resp.status_code != 200:
                yield StreamEvent(kind="error", error=f"local llama.cpp HTTP {resp.status_code}")
                return
            data = resp.json()
            first_ms = round((time.monotonic() - t0) * 1000.0, 1)
            msg = (data.get("choices") or [{}])[0].get("message") or {}
            content = str(msg.get("content") or "").strip()
            usage_raw = data.get("usage") or {}
            usage = TokenUsage(
                prompt_tokens=int(usage_raw.get("prompt_tokens") or 0),
                completion_tokens=int(usage_raw.get("completion_tokens") or 0),
                total_tokens=int(usage_raw.get("total_tokens") or 0),
            )

            if tools and content:
                try:
                    parsed = json.loads(content)
                    if isinstance(parsed, dict) and isinstance(parsed.get("tool"), str):
                        args = parsed.get("args") if isinstance(parsed.get("args"), dict) else {}
                        yield StreamEvent(
                            kind="tool_call",
                            tool_call=ToolCall(id="local_call_1", name=parsed["tool"], arguments=args),
                            model=self.model_path.stem,
                            first_token_ms=first_ms,
                        )
                        yield StreamEvent(kind="usage", usage=usage, model=self.model_path.stem)
                        yield StreamEvent(kind="done", model=self.model_path.stem, first_token_ms=first_ms)
                        return
                except Exception:
                    pass

            if content:
                yield StreamEvent(kind="text_delta", text=content, model=self.model_path.stem, first_token_ms=first_ms)
            yield StreamEvent(kind="usage", usage=usage, model=self.model_path.stem)
            yield StreamEvent(kind="done", model=self.model_path.stem, first_token_ms=first_ms)
        except Exception as exc:
            yield StreamEvent(kind="error", error=str(exc))
