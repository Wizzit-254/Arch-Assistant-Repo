"""Unified model interface: `stream(messages, tools, images) -> Iterator[StreamEvent]`."""

from __future__ import annotations

from abc import ABC, abstractmethod
from dataclasses import dataclass, field
from typing import Any, Dict, Iterator, List, Optional


@dataclass
class ToolCall:
    id: str
    name: str
    arguments: Dict[str, Any]


@dataclass
class TokenUsage:
    prompt_tokens: int = 0
    completion_tokens: int = 0
    total_tokens: int = 0


@dataclass
class StreamEvent:
    kind: str  # "text_delta", "tool_call", "usage", "done", "error"
    text: str = ""
    tool_call: Optional[ToolCall] = None
    usage: Optional[TokenUsage] = None
    model: str = ""
    error: str = ""
    first_token_ms: Optional[float] = None


@dataclass
class ModelTurnResult:
    text: str = ""
    tool_calls: List[ToolCall] = field(default_factory=list)
    usage: TokenUsage = field(default_factory=TokenUsage)
    model: str = ""
    backend: str = ""
    first_token_ms: float = 0.0
    total_ms: float = 0.0
    error: str = ""


class ModelBackend(ABC):
    """Single streaming interface shared by Online Kilo Gateway and Offline llama.cpp."""

    name: str = "base"
    supports_vision: bool = False
    supports_tools: bool = True

    @abstractmethod
    def stream(
        self,
        messages: List[Dict[str, Any]],
        tools: Optional[List[Dict[str, Any]]] = None,
        images: Optional[List[str]] = None,
        *,
        temperature: float = 0.2,
        max_tokens: int = 1024,
    ) -> Iterator[StreamEvent]:
        """Yield StreamEvent items (text_delta, tool_call, usage, done/error)."""
        raise NotImplementedError

    def collect(
        self,
        messages: List[Dict[str, Any]],
        tools: Optional[List[Dict[str, Any]]] = None,
        images: Optional[List[str]] = None,
        *,
        temperature: float = 0.2,
        max_tokens: int = 1024,
        on_text: Optional[Any] = None,
    ) -> ModelTurnResult:
        import time

        t0 = time.monotonic()
        res = ModelTurnResult(backend=self.name)
        text_parts: List[str] = []
        for ev in self.stream(messages, tools=tools, images=images, temperature=temperature, max_tokens=max_tokens):
            if ev.model and not res.model:
                res.model = ev.model
            if ev.first_token_ms is not None and res.first_token_ms == 0.0:
                res.first_token_ms = ev.first_token_ms
            if ev.kind == "text_delta" and ev.text:
                if res.first_token_ms == 0.0:
                    res.first_token_ms = round((time.monotonic() - t0) * 1000.0, 1)
                text_parts.append(ev.text)
                if on_text:
                    on_text(ev.text)
            elif ev.kind == "tool_call" and ev.tool_call is not None:
                if res.first_token_ms == 0.0:
                    res.first_token_ms = round((time.monotonic() - t0) * 1000.0, 1)
                res.tool_calls.append(ev.tool_call)
            elif ev.kind == "usage" and ev.usage is not None:
                res.usage = ev.usage
            elif ev.kind == "error":
                res.error = ev.error
        res.text = "".join(text_parts)
        res.total_ms = round((time.monotonic() - t0) * 1000.0, 1)
        return res
