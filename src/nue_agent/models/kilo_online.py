"""Online Kilo Code Gateway backend (`https://ai-gateway.kilo.ai/api/v1/chat/completions`).

Verified against live `GET https://ai-gateway.kilo.ai/api/v1/models`:
- Vision + Tool-Calling models:
    - `nvidia/nemotron-3.5-super-vl:free` (1M ctx, text+image+video, tools=True)
    - `particle-ai/particle-1:free` (1M ctx, text+image, tools=True)
    - `nvidia/nemotron-3-nano-omni-30b-a3b-reasoning:free` (256K ctx, tools=True)
    - `openrouter/free` (200K ctx, text+image, tools=True)
- Fast Text + Tool-Calling models:
    - `upstage/solar-mini-4-5-free` (524K ctx, tools=True)
    - `reflection/beam-contributor` (1M ctx, tools=True)
    - `kilo-auto/free` (256K ctx, tools=True)

Reads the API key strictly from Windows Credential Manager (`credentials.read_kilo_key()`),
streams SSE responses, retries with exponential backoff, and reports token usage.
"""

from __future__ import annotations

import json
import time
from typing import Any, Dict, Iterator, List, Optional

import httpx

from nue_agent.models.base import ModelBackend, StreamEvent, TokenUsage, ToolCall
from nue_agent.models.credentials import read_kilo_key

KILO_GATEWAY_URL = "https://ai-gateway.kilo.ai/api/v1/chat/completions"

VISION_TOOL_MODELS = (
    "openrouter/free",
    "nvidia/nemotron-3.5-super-vl:free",
    "particle-ai/particle-1:free",
    "nvidia/nemotron-3-nano-omni-30b-a3b-reasoning:free",
)

FAST_TOOL_MODELS = (
    "upstage/solar-mini-4-5-free",
    "nvidia/nemotron-3.5-super-vl:free",
    "reflection/beam-contributor",
    "kilo-auto/free",
)


def _attach_images_to_messages(messages: List[Dict[str, Any]], images: Optional[List[str]]) -> List[Dict[str, Any]]:
    if not images:
        return [dict(m) for m in messages]
    out = [dict(m) for m in messages]
    # Attach images to the last user message as OpenAI `image_url` parts
    for idx in range(len(out) - 1, -1, -1):
        if out[idx].get("role") == "user":
            content = out[idx].get("content")
            parts: List[Dict[str, Any]] = []
            if isinstance(content, str):
                parts.append({"type": "text", "text": content})
            elif isinstance(content, list):
                parts.extend(content)
            for img in images:
                url = img if img.startswith(("data:", "http://", "https://")) else f"data:image/jpeg;base64,{img}"
                parts.append({"type": "image_url", "image_url": {"url": url}})
            out[idx]["content"] = parts
            break
    return out


class KiloOnlineModel(ModelBackend):
    name = "kilo_online"
    supports_vision = True
    supports_tools = True

    def __init__(
        self,
        *,
        endpoint: str = KILO_GATEWAY_URL,
        vision_models: tuple[str, ...] = VISION_TOOL_MODELS,
        fast_models: tuple[str, ...] = FAST_TOOL_MODELS,
        timeout_s: float = 35.0,
        max_retries: int = 2,
    ) -> None:
        self.endpoint = endpoint
        self.vision_models = vision_models
        self.fast_models = fast_models
        self.timeout_s = timeout_s
        self.max_retries = max_retries
        self._client = httpx.Client(timeout=httpx.Timeout(timeout_s, connect=8.0))
        self._cooldown_until: Dict[str, float] = {}

    def close(self) -> None:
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
        temperature: float = 0.2,
        max_tokens: int = 1024,
    ) -> Iterator[StreamEvent]:
        t0 = time.monotonic()
        prepared_vision = _attach_images_to_messages(messages, images)
        prepared_text = [dict(m) for m in messages]
        api_key = read_kilo_key() or ""
        last_error = "No Kilo gateway model responded"

        # Build candidate plan: vision models first when images supplied, then automatic fast text+tool
        # fallback (still grounded with full UIA e1..eN + OCR o1..oN bounding boxes!) if free vision is 429/503.
        now = time.monotonic()
        plan: List[tuple[str, List[Dict[str, Any]], float]] = []
        if images:
            for m in self.vision_models:
                if self._cooldown_until.get(m, 0.0) <= now:
                    plan.append((m, prepared_vision, min(self.timeout_s, 12.0)))
            for m in self.fast_models:
                if m not in self.vision_models and self._cooldown_until.get(m, 0.0) <= now:
                    plan.append((m, prepared_text, self.timeout_s))
        else:
            for m in self.fast_models:
                if self._cooldown_until.get(m, 0.0) <= now:
                    plan.append((m, prepared_text, self.timeout_s))
        # If every model is on cooldown, try fast_models anyway
        if not plan:
            for m in self.fast_models:
                plan.append((m, prepared_text, self.timeout_s))

        for model_id, req_messages, req_timeout in plan:
            # Try with Credential Manager key first; ONLY retry anonymously if the server returns 401/403!
            auth_modes = [True, False] if api_key else [False]
            for use_auth in auth_modes:
                switch_to_anon = False
                for attempt in range(self.max_retries + 1):
                    headers = {
                        "Content-Type": "application/json",
                        "Accept": "text/event-stream",
                    }
                    if use_auth and api_key:
                        headers["Authorization"] = f"Bearer {api_key}"

                    payload: Dict[str, Any] = {
                        "model": model_id,
                        "messages": req_messages,
                        "temperature": temperature,
                        "max_tokens": max_tokens,
                        "stream": True,
                        "stream_options": {"include_usage": True},
                    }
                    if tools:
                        payload["tools"] = tools
                        payload["tool_choice"] = "auto"
                    if model_id == "upstage/solar-mini-4-5-free":
                        payload["chat_template_kwargs"] = {"enable_thinking": False}
                        payload["reasoning"] = {"effort": "low"}

                    try:
                        with self._client.stream(
                            "POST",
                            self.endpoint,
                            headers=headers,
                            json=payload,
                            timeout=httpx.Timeout(req_timeout, connect=5.0),
                        ) as resp:
                            if use_auth and resp.status_code in (401, 403):
                                last_error = f"{model_id} auth HTTP {resp.status_code}"
                                switch_to_anon = True
                                break  # switch to anonymous free-tier attempt
                            if resp.status_code in (429, 503):
                                # Rate-limited / overloaded upstream: cool down 90s and move straight to next model!
                                last_error = f"{model_id} HTTP {resp.status_code}"
                                self._cooldown_until[model_id] = time.monotonic() + 90.0
                                break
                            if resp.status_code in (500, 502, 504):
                                last_error = f"{model_id} HTTP {resp.status_code}"
                                if attempt < self.max_retries:
                                    time.sleep(0.35 * (2 ** attempt))
                                    continue
                                self._cooldown_until[model_id] = time.monotonic() + 60.0
                                break
                            if resp.status_code >= 400:
                                last_error = f"{model_id} HTTP {resp.status_code}"
                                break

                            first_ms: Optional[float] = None
                            tc_acc: Dict[int, Dict[str, str]] = {}
                            usage_obj: Optional[TokenUsage] = None
                            got_any = False
                            call_t0 = time.monotonic()

                            for raw_line in resp.iter_lines():
                                if not got_any and (time.monotonic() - call_t0) > req_timeout:
                                    last_error = f"{model_id} timed out waiting for first token ({req_timeout:.0f}s)"
                                    self._cooldown_until[model_id] = time.monotonic() + 90.0
                                    break
                                line = (raw_line or "").strip()
                                if not line or line.startswith(":"):
                                    continue
                                if not line.startswith("data:"):
                                    continue
                                data_str = line[5:].strip()
                                if data_str == "[DONE]":
                                    break
                                try:
                                    chunk = json.loads(data_str)
                                except Exception:
                                    continue
                                if isinstance(chunk.get("usage"), dict):
                                    u = chunk["usage"]
                                    usage_obj = TokenUsage(
                                        prompt_tokens=int(u.get("prompt_tokens") or 0),
                                        completion_tokens=int(u.get("completion_tokens") or 0),
                                        total_tokens=int(u.get("total_tokens") or 0),
                                    )
                                choices = chunk.get("choices") or []
                                if not choices:
                                    continue
                                delta = choices[0].get("delta") or {}
                                piece = delta.get("content")
                                if isinstance(piece, str) and piece:
                                    got_any = True
                                    if first_ms is None:
                                        first_ms = round((time.monotonic() - t0) * 1000.0, 1)
                                    yield StreamEvent(
                                        kind="text_delta",
                                        text=piece,
                                        model=model_id,
                                        first_token_ms=first_ms,
                                    )
                                for tc in delta.get("tool_calls") or []:
                                    got_any = True
                                    if first_ms is None:
                                        first_ms = round((time.monotonic() - t0) * 1000.0, 1)
                                    idx = int(tc.get("index", 0))
                                    slot = tc_acc.setdefault(idx, {"id": tc.get("id") or f"call_{idx}", "name": "", "args": ""})
                                    if tc.get("id"):
                                        slot["id"] = str(tc["id"])
                                    fn = tc.get("function") or {}
                                    if fn.get("name"):
                                        slot["name"] += str(fn["name"])
                                    if fn.get("arguments"):
                                        slot["args"] += str(fn["arguments"])

                            for idx in sorted(tc_acc.keys()):
                                slot = tc_acc[idx]
                                try:
                                    parsed_args = json.loads(slot["args"]) if slot["args"].strip() else {}
                                except Exception:
                                    parsed_args = {}
                                if slot["name"]:
                                    yield StreamEvent(
                                        kind="tool_call",
                                        tool_call=ToolCall(id=slot["id"], name=slot["name"], arguments=parsed_args),
                                        model=model_id,
                                        first_token_ms=first_ms,
                                    )
                            if usage_obj is not None:
                                yield StreamEvent(kind="usage", usage=usage_obj, model=model_id)
                            if got_any:
                                yield StreamEvent(kind="done", model=model_id, first_token_ms=first_ms)
                                return
                            last_error = f"{model_id} returned empty stream"
                            break
                    except Exception as exc:
                        last_error = f"{model_id}: {exc}"
                        self._cooldown_until[model_id] = time.monotonic() + 60.0
                        break
                if not switch_to_anon:
                    break

        yield StreamEvent(kind="error", error=last_error)
