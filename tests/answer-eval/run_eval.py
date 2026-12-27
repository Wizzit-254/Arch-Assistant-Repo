#!/usr/bin/env python3
"""Arch Answer Quality, Latency & Offline Zero-Egress Eval Harness.

Supports:
  --mode online-normal | online-deep | offline-normal | offline-deep
  --dry-run            Validate suite, rubric engine, and request builders offline.
  --base-url URL       Target nue_engine base URL (default: http://127.0.0.1:9332).
  --token TOKEN        Bearer token (or set ARCH_API_TOKEN env var).
  --limit N            Run only the first N prompts.
  --out PATH           Write JSON report to PATH.
  --verify-egress      Run live offline zero-egress & /api/hardware verification.
"""

from __future__ import annotations

import argparse
import json
import math
import os
import re
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path
from typing import Any

PROMPTS_PATH = Path(__file__).resolve().parent / "prompts.json"

FILLER_PREFIX_RE = re.compile(
    r"^\s*(great question|sure[,!.]|certainly[,!.]|of course[,!.]|happy to help|i['’]d be happy to|absolutely[,!.])",
    re.IGNORECASE,
)
CODE_FENCE_RE = re.compile(r"```[\s\S]*?```|`[^`\n]+`")
STEPS_RE = re.compile(r"(?m)^\s*(?:\d+[.)]|[-*•])\s+")
THINK_LEAK_RE = re.compile(r"</?think>", re.IGNORECASE)

VALID_MODES = ("online-normal", "online-deep", "offline-normal", "offline-deep")


def percentile(values: list[float], pct: float) -> float:
    if not values:
        return 0.0
    ordered = sorted(values)
    if len(ordered) == 1:
        return ordered[0]
    k = (len(ordered) - 1) * (pct / 100.0)
    f = math.floor(k)
    c = math.ceil(k)
    if f == c:
        return ordered[int(k)]
    return ordered[f] + (ordered[c] - ordered[f]) * (k - f)


def mode_flags(mode: str) -> dict[str, Any]:
    return {
        "deep_think": mode.endswith("-deep"),
        "offline_only": mode.startswith("offline-"),
    }


def build_chat_payload(prompt_text: str, mode: str, model: str = "luna-5.3") -> dict[str, Any]:
    flags = mode_flags(mode)
    payload: dict[str, Any] = {
        "model": model,
        "messages": [{"role": "user", "content": prompt_text}],
        "stream": True,
        "temperature": 0.2,
        "deep_think": flags["deep_think"],
    }
    if flags["offline_only"]:
        payload["offline_only"] = True
        payload["force_local"] = True
    return payload


def evaluate_answer(item: dict[str, Any], answer: str) -> dict[str, Any]:
    text = (answer or "").strip()
    words = text.split()
    word_count = len(words)
    checks: dict[str, bool] = {}

    checks["non_empty"] = word_count > 0
    checks["no_think_leak"] = not bool(THINK_LEAK_RE.search(text))
    checks["no_filler_opener"] = not (item.get("forbid_filler", True) and bool(FILLER_PREFIX_RE.search(text)))

    min_w = int(item.get("min_words", 1))
    max_w = int(item.get("max_words", 1000))
    checks["within_word_bounds"] = min_w <= word_count <= max_w

    if item.get("requires_code", False):
        checks["has_code"] = bool(CODE_FENCE_RE.search(text))
    if item.get("requires_steps", False):
        checks["has_structure"] = bool(STEPS_RE.search(text))

    passed = all(checks.values())
    return {
        "passed": passed,
        "word_count": word_count,
        "char_count": len(text),
        "checks": checks,
    }


def stream_chat_request(
    base_url: str,
    token: str,
    payload: dict[str, Any],
    timeout_s: float = 180.0,
) -> tuple[str, float, float, str | None]:
    url = f"{base_url.rstrip('/')}/api/chat"
    headers = {"Content-Type": "application/json", "Accept": "text/event-stream"}
    if token:
        headers["Authorization"] = f"Bearer {token}"
    req = urllib.request.Request(
        url,
        data=json.dumps(payload).encode("utf-8"),
        headers=headers,
        method="POST",
    )
    t0 = time.perf_counter()
    ttft_ms: float | None = None
    chunks: list[str] = []
    err: str | None = None
    try:
        with urllib.request.urlopen(req, timeout=timeout_s) as resp:
            for raw_line in resp:
                line = raw_line.decode("utf-8", errors="replace").strip()
                if not line.startswith("data:"):
                    continue
                data_str = line[5:].strip()
                if not data_str or data_str == "[DONE]":
                    continue
                try:
                    obj = json.loads(data_str)
                except json.JSONDecodeError:
                    continue
                if obj.get("done") is True:
                    break
                piece = obj.get("content") or obj.get("chunk") or ""
                if piece:
                    if ttft_ms is None:
                        ttft_ms = (time.perf_counter() - t0) * 1000.0
                    chunks.append(piece)
    except Exception as exc:
        err = str(exc)
    total_ms = (time.perf_counter() - t0) * 1000.0
    if ttft_ms is None:
        ttft_ms = total_ms
    return "".join(chunks), ttft_ms, total_ms, err


def verify_offline_zero_egress(base_url: str, token: str) -> dict[str, Any]:
    """Verify the Offline Zero-Egress Gate and /api/hardware on a live engine."""
    headers = {"Content-Type": "application/json"}
    if token:
        headers["Authorization"] = f"Bearer {token}"

    results: dict[str, Any] = {"hardware_ok": False, "egress_gate_ok": False}

    # 1. Verify GET /api/hardware
    hw_req = urllib.request.Request(
        f"{base_url.rstrip('/')}/api/hardware",
        headers=headers,
        method="GET",
    )
    try:
        with urllib.request.urlopen(hw_req, timeout=10) as resp:
            hw = json.loads(resp.read().decode("utf-8"))
            results["hardware"] = hw
            results["hardware_ok"] = (
                hw.get("ok") is True
                and hw.get("tier") in (0, 1, 2)
                and isinstance(hw.get("cpu_cores"), int)
                and isinstance(hw.get("total_ram_mb"), int)
            )
    except Exception as exc:
        results["hardware_error"] = str(exc)

    # 2. Verify POST /api/openai/v1/chat/completions blocks online-nemotron when offline_only=true
    gate_payload = {
        "model": "online-nemotron",
        "offline_only": True,
        "stream": False,
        "messages": [{"role": "user", "content": "ping"}],
    }
    gate_req = urllib.request.Request(
        f"{base_url.rstrip('/')}/api/openai/v1/chat/completions",
        data=json.dumps(gate_payload).encode("utf-8"),
        headers=headers,
        method="POST",
    )
    try:
        with urllib.request.urlopen(gate_req, timeout=10) as resp:
            results["egress_status"] = resp.status
            results["egress_gate_ok"] = False
    except urllib.error.HTTPError as http_err:
        body = http_err.read().decode("utf-8", errors="replace")
        results["egress_status"] = http_err.code
        try:
            doc = json.loads(body)
        except json.JSONDecodeError:
            doc = {"raw": body}
        results["egress_body"] = doc
        results["egress_gate_ok"] = (
            http_err.code == 503
            and isinstance(doc.get("error"), dict)
            and doc["error"].get("code") == "egress_blocked"
        )
    except Exception as exc:
        results["egress_error"] = str(exc)

    return results


def load_prompts(path: Path) -> list[dict[str, Any]]:
    data = json.loads(path.read_text(encoding="utf-8"))
    prompts = data.get("prompts")
    if not isinstance(prompts, list) or len(prompts) != 50:
        raise ValueError(f"Expected 50 prompts in {path}, found {len(prompts) if isinstance(prompts, list) else 'none'}")
    seen_ids: set[str] = set()
    for p in prompts:
        pid = p.get("id")
        if not pid or pid in seen_ids:
            raise ValueError(f"Duplicate or missing prompt id: {pid!r}")
        seen_ids.add(pid)
        if not p.get("prompt") or not p.get("category"):
            raise ValueError(f"Prompt {pid} missing prompt text or category")
    return prompts


def run_dry_run(prompts: list[dict[str, Any]], mode: str) -> dict[str, Any]:
    categories: dict[str, int] = {}
    sample_evals = []
    for item in prompts:
        cat = item["category"]
        categories[cat] = categories.get(cat, 0) + 1
        payload = build_chat_payload(item["prompt"], mode)
        assert "messages" in payload and len(payload["messages"]) == 1
        assert payload["deep_think"] == mode.endswith("-deep")
        if mode.startswith("offline-"):
            assert payload.get("offline_only") is True

    # Self-test rubric evaluator on synthetic good & bad responses
    good_short = evaluate_answer(prompts[-1], "8 bits.")
    bad_filler = evaluate_answer(prompts[0], "Great question! <think>secret</think> TLS 1.3 is faster.")
    assert good_short["passed"], f"Expected good_short to pass: {good_short}"
    assert not bad_filler["checks"]["no_filler_opener"]
    assert not bad_filler["checks"]["no_think_leak"]
    sample_evals.append({"id": prompts[-1]["id"], "synthetic_good_passed": good_short["passed"]})
    sample_evals.append({"id": prompts[0]["id"], "synthetic_bad_caught": not bad_filler["passed"]})

    return {
        "dry_run": True,
        "mode": mode,
        "total_prompts": len(prompts),
        "substantive_prompts": sum(v for k, v in categories.items() if k != "verbosity-regression"),
        "verbosity_regression_prompts": categories.get("verbosity-regression", 0),
        "categories": categories,
        "rubric_self_test": sample_evals,
        "offline_egress_payload_check": mode_flags("offline-normal")["offline_only"] is True,
    }


def main() -> int:
    parser = argparse.ArgumentParser(description="Arch Answer Quality & Zero-Egress Eval Harness")
    parser.add_argument("--mode", choices=VALID_MODES, default="online-normal")
    parser.add_argument("--dry-run", action="store_true", help="Validate suite and rubric without calling live backend")
    parser.add_argument("--base-url", default="http://127.0.0.1:9332")
    parser.add_argument("--token", default=os.environ.get("ARCH_API_TOKEN", ""))
    parser.add_argument("--model", default="luna-5.3")
    parser.add_argument("--limit", type=int, default=0, help="Limit number of prompts to run (0 = all)")
    parser.add_argument("--out", default="", help="Optional JSON output path")
    parser.add_argument("--verify-egress", action="store_true", help="Run live offline zero-egress & /api/hardware check")
    args = parser.parse_args()

    prompts = load_prompts(PROMPTS_PATH)
    if args.dry_run:
        report = run_dry_run(prompts, args.mode)
        print(json.dumps(report, indent=2))
        if args.out:
            Path(args.out).write_text(json.dumps(report, indent=2), encoding="utf-8")
        return 0

    selected = prompts[: args.limit] if args.limit > 0 else prompts
    ttfts: list[float] = []
    totals: list[float] = []
    lengths: list[int] = []
    rows: list[dict[str, Any]] = []
    passed_count = 0

    for item in selected:
        payload = build_chat_payload(item["prompt"], args.mode, model=args.model)
        answer, ttft_ms, total_ms, err = stream_chat_request(args.base_url, args.token, payload)
        ev = evaluate_answer(item, answer)
        if err:
            ev["passed"] = False
            ev["error"] = err
        if ev["passed"]:
            passed_count += 1
        ttfts.append(ttft_ms)
        totals.append(total_ms)
        lengths.append(ev["word_count"])
        rows.append({
            "id": item["id"],
            "category": item["category"],
            "ttft_ms": round(ttft_ms, 1),
            "total_ms": round(total_ms, 1),
            **ev,
        })

    egress_report = None
    if args.verify_egress or args.mode.startswith("offline-"):
        egress_report = verify_offline_zero_egress(args.base_url, args.token)

    summary = {
        "mode": args.mode,
        "count": len(rows),
        "passed": passed_count,
        "pass_rate": round((passed_count / len(rows)) * 100.0, 2) if rows else 0.0,
        "ttft_p50_ms": round(percentile(ttfts, 50), 1),
        "ttft_p95_ms": round(percentile(ttfts, 95), 1),
        "latency_p50_ms": round(percentile(totals, 50), 1),
        "latency_p95_ms": round(percentile(totals, 95), 1),
        "avg_words": round(sum(lengths) / len(lengths), 1) if lengths else 0.0,
        "offline_zero_egress": egress_report,
        "results": rows,
    }
    print(json.dumps(summary, indent=2))
    if args.out:
        Path(args.out).write_text(json.dumps(summary, indent=2), encoding="utf-8")
    return 0


if __name__ == "__main__":
    sys.exit(main())
