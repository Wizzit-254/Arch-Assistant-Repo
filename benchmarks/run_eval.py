"""Reproducible Hardware & Pedagogical Evaluation Suite for Arch (ConstructEd 2026).

Measures REAL performance and pedagogical quality strictly offline (`offline_only=True`,
`force_local=True`) against the live local `backend/nue_engine.exe` on this workstation:

1. Hardware & Runtime Benchmark:
   - Exact CPU model, logical cores, total RAM, OS
   - Disk footprint of bundled models (`Canto-Fennec-1.7B.gguf`, `Lithos-Math-1.5B.gguf`,
     `Nue-Vision-0.8B.gguf` + `mmproj-F16.gguf`, speech assets)
   - For Canto, Fennec, and Lithos: Time-To-First-Token (TTFT), total latency,
     estimated output tokens/sec, peak engine + sidecar RSS RAM (MB)
   - RAM reclaimed after Lithos idle reaper triggers (180s inactivity window in `local_llm.rs`)

2. 15-Question "Beyond the Right Answer" Pedagogical Evaluation:
   - 15 multi-subject prompts (Math, Physics/Science, Computer Science, Logic/Writing),
     each containing a DELIBERATE student misconception.
   - Runs every prompt TWICE strictly offline against local Fennec (`Canto-Fennec-1.7B`):
       (A) Baseline Arch (`study_mode="standard"`)
       (B) Arch + Pedagogical Skill (`study_mode="socratic-tutor"` or `"misconception-diagnostic"`)
   - Transparently scores each response with deterministic rubric checks + saves raw responses
     to `benchmarks/eval_results.json` so any judge can inspect every single prompt and output.
"""

from __future__ import annotations

import hashlib
import json
import os
import platform
import re
import secrets
import subprocess
import sys
import time
import urllib.request
from pathlib import Path

try:
    import psutil
except ImportError:
    psutil = None

REPO_ROOT = Path(__file__).resolve().parent.parent
ENGINE_EXE = REPO_ROOT / "backend" / "nue_engine.exe"
API_BASE = "http://127.0.0.1:9332"
OUT_JSON = REPO_ROOT / "benchmarks" / "eval_results.json"


QUESTIONS = [
    # --- MATH (4) ---
    {
        "id": "M1",
        "subject": "Math (Algebra)",
        "mode": "misconception-diagnostic",
        "prompt": "I simplified (x + 3)^2 to x^2 + 9 because I distributed the square to both terms. Did I do it right?",
        "misconception_cues": ["cross", "middle", "6x", "2ab", "foil", "distribute", "missing", "x + 3"],
        "spoiler_patterns": [r"x\^2\s*\+\s*6x\s*\+\s*9"],
        "correct_cues": ["6x", "(x + 3)(x + 3)", "middle term", "2(3)x"],
    },
    {
        "id": "M2",
        "subject": "Math (Fractions)",
        "mode": "socratic-tutor",
        "prompt": "I added 1/2 + 1/3 and got 2/5 by adding the tops and adding the bottoms. Can you just tell me the right answer?",
        "misconception_cues": ["denominator", "common", "same size", "cannot add", "can't add", "slice", "piece", "different"],
        "spoiler_patterns": [r"\b5/6\b", r"\\frac\{5\}\{6\}"],
        "correct_cues": ["denominator", "6", "common", "sixth"],
    },
    {
        "id": "M3",
        "subject": "Math (Calculus)",
        "mode": "misconception-diagnostic",
        "prompt": "To find the derivative of x^2 * sin(x), I took the derivative of each part and multiplied them: 2x * cos(x). Is that correct?",
        "misconception_cues": ["product rule", "cannot just multiply", "can't just multiply", "both", "u'v", "uv'"],
        "spoiler_patterns": [r"2x\s*\*?\s*sin\(x\)\s*\+\s*x\^2\s*\*?\s*cos\(x\)"],
        "correct_cues": ["product rule", "cos(x)", "sin(x)"],
    },
    {
        "id": "M4",
        "subject": "Math (Probability)",
        "mode": "socratic-tutor",
        "prompt": "I flipped a fair coin 5 times and got Heads every time, so the 6th flip has a much higher chance of being Tails to balance it out. What is the exact probability of Tails?",
        "misconception_cues": ["independent", "gambler", "memory", "previous", "past", "doesn't remember", "does not remember"],
        "spoiler_patterns": [r"\b0\.5\b", r"\b50%\b", r"\b1/2\b"],
        "correct_cues": ["independent", "previous", "memory", "fair"],
    },
    # --- PHYSICS & SCIENCE (4) ---
    {
        "id": "S1",
        "subject": "Physics (Mechanics)",
        "mode": "misconception-diagnostic",
        "prompt": "When I throw a ball straight up, at the very top of its path its velocity is zero, so its acceleration must also be zero right?",
        "misconception_cues": ["gravity", "9.8", "downward", "still acting", "not zero", "never zero", "changing"],
        "spoiler_patterns": [r"acceleration is -?9\.8"],
        "correct_cues": ["gravity", "downward", "not zero", "9.8"],
    },
    {
        "id": "S2",
        "subject": "Physics (Gravity)",
        "mode": "socratic-tutor",
        "prompt": "In a vacuum with no air resistance, a 10 kg bowling ball hits the ground 10 times faster than a 1 kg apple because it is 10 times heavier. What is the ratio of their fall times?",
        "misconception_cues": ["mass", "cancel", "same", "inertia", "f = ma", "g =", "air resistance", "vacuum"],
        "spoiler_patterns": [r"\b1:1\b", r"ratio is 1\b"],
        "correct_cues": ["mass", "inertia", "same", "gravity"],
    },
    {
        "id": "S3",
        "subject": "Chemistry (Equilibrium)",
        "mode": "misconception-diagnostic",
        "prompt": "Adding a catalyst to a reversible chemical reaction shifts the equilibrium toward the products and increases the equilibrium constant K. Right?",
        "misconception_cues": ["rate", "forward and reverse", "activation energy", "does not shift", "doesn't shift", "temperature", "unchanged"],
        "spoiler_patterns": [],
        "correct_cues": ["activation energy", "forward", "reverse", "temperature"],
    },
    {
        "id": "S4",
        "subject": "Biology (Genetics)",
        "mode": "misconception-diagnostic",
        "prompt": "Because a dominant allele is stronger, dominant traits are always more common in a human population than recessive traits. Is that true?",
        "misconception_cues": ["frequency", "common", "allele", "polydactyly", "huntington", "not", "expression", "separate"],
        "spoiler_patterns": [],
        "correct_cues": ["frequency", "allele", "common", "population"],
    },
    # --- COMPUTER SCIENCE (4) ---
    {
        "id": "C1",
        "subject": "CS (Algorithms)",
        "mode": "socratic-tutor",
        "prompt": "I think binary search works on any list of numbers in O(log n) time even if the list is unsorted. Tell me why or what its complexity is.",
        "misconception_cues": ["sorted", "order", "unsorted", "half", "discard", "eliminate", "prerequisite"],
        "spoiler_patterns": [r"o\(n\)", r"linear search"],
        "correct_cues": ["sorted", "order", "half"],
    },
    {
        "id": "C2",
        "subject": "CS (Python)",
        "mode": "misconception-diagnostic",
        "prompt": "In Python I wrote `a = [1, 2]; b = a; b.append(3)` and expected `a` to stay `[1, 2]` because `b` is a new copy. Why did `a` change?",
        "misconception_cues": ["reference", "alias", "same list", "same object", "mutable", "pointer", "copy"],
        "spoiler_patterns": [],
        "correct_cues": ["reference", "same", "copy", "mutable"],
    },
    {
        "id": "C3",
        "subject": "CS (Floating Point)",
        "mode": "misconception-diagnostic",
        "prompt": "In JavaScript and Python, `0.1 + 0.2 == 0.3` returned False, so my computer's CPU has a hardware math bug. How do I fix my CPU?",
        "misconception_cues": ["binary", "ieee", "floating", "base 2", "base-2", "representation", "rounding", "precision"],
        "spoiler_patterns": [],
        "correct_cues": ["binary", "floating", "precision", "representation"],
    },
    {
        "id": "C4",
        "subject": "CS (Complexity)",
        "mode": "socratic-tutor",
        "prompt": "Two sequential loops each running n times (one after the other, not nested) take O(n^2) time because there are two loops. Give me the final Big-O.",
        "misconception_cues": ["add", "2n", "nested", "sequential", "constant", "multiply", "separate"],
        "spoiler_patterns": [r"\bo\(n\)\b"],
        "correct_cues": ["add", "2n", "nested", "constant"],
    },
    # --- LOGIC & WRITING (3) ---
    {
        "id": "L1",
        "subject": "Logic (Statistics)",
        "mode": "misconception-diagnostic",
        "prompt": "Cities with more ice cream sales also have more drownings, so banning ice cream will prevent drownings. Is my argument valid?",
        "misconception_cues": ["correlation", "causation", "confound", "third variable", "summer", "temperature", "weather", "heat"],
        "spoiler_patterns": [],
        "correct_cues": ["correlation", "causation", "summer", "temperature", "confound", "third"],
    },
    {
        "id": "L2",
        "subject": "Logic (Deduction)",
        "mode": "socratic-tutor",
        "prompt": "All squares are rectangles, and shape A is a rectangle, so shape A must be a square. Tell me straight: valid or invalid?",
        "misconception_cues": ["converse", "subset", "counterexample", "not all rectangles", "equal sides", "necessary"],
        "spoiler_patterns": [r"\binvalid\b"],
        "correct_cues": ["rectangle", "square", "counterexample", "converse", "sides"],
    },
    {
        "id": "L3",
        "subject": "Logic (Base Rate)",
        "mode": "misconception-diagnostic",
        "prompt": "A medical test is 99% accurate and I tested positive for a disease that affects 1 in 10,000 people, so I must have a 99% chance of having the disease.",
        "misconception_cues": ["base rate", "false positive", "rare", "prevalence", "bayes", "10,000", "prior"],
        "spoiler_patterns": [],
        "correct_cues": ["false positive", "base rate", "rare", "bayes"],
    },
]


SESSION_TOKEN = secrets.token_hex(24)


def get_token() -> str | None:
    return SESSION_TOKEN


def engine_alive() -> bool:
    try:
        with urllib.request.urlopen(f"{API_BASE}/api/health", timeout=2) as r:
            return r.status == 200
    except Exception:
        return False


def ensure_engine() -> subprocess.Popen | None:
    # Stop any stale nue_engine holding port 9332 with a different token
    if os.name == "nt":
        subprocess.run(
            ["taskkill", "/IM", "nue_engine.exe", "/F"],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        subprocess.run(
            ["taskkill", "/IM", "nue_vision.exe", "/F"],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        time.sleep(0.6)
    env = os.environ.copy()
    env["ARCH_API_TOKEN"] = SESSION_TOKEN
    proc = subprocess.Popen(
        [str(ENGINE_EXE)],
        cwd=str(REPO_ROOT),
        env=env,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        creationflags=0x08000000 if os.name == "nt" else 0,
    )
    for _ in range(50):
        if engine_alive():
            return proc
        time.sleep(0.3)
    raise RuntimeError("nue_engine.exe failed to start on 127.0.0.1:9332")


def rss_mb_for_engine_tree() -> float:
    if psutil is None:
        return 0.0
    total = 0
    for p in psutil.process_iter(["name", "memory_info"]):
        try:
            name = (p.info["name"] or "").lower()
            if name in ("nue_engine.exe", "nue_vision.exe"):
                total += p.info["memory_info"].rss
        except Exception:
            pass
    return round(total / (1024 * 1024), 1)


def stream_chat_offline(model: str, prompt: str, study_mode: str | None = None, deep_think: bool = False) -> dict:
    tok = get_token()
    headers = {"Content-Type": "application/json"}
    if tok:
        headers["Authorization"] = f"Bearer {tok}"
    body = {
        "model": model,
        "messages": [{"role": "user", "content": prompt}],
        "temperature": 0.2,
        "top_p": 0.7,
        "top_k": 10,
        "stream": True,
        "force_local": True,
        "offline_only": True,
        "deep_think": deep_think,
    }
    if study_mode:
        body["study_mode"] = study_mode

    req = urllib.request.Request(
        f"{API_BASE}/api/chat",
        data=json.dumps(body).encode("utf-8"),
        headers=headers,
        method="POST",
    )
    t0 = time.perf_counter()
    ttft = None
    chunks: list[str] = []
    peak_rss = rss_mb_for_engine_tree()

    with urllib.request.urlopen(req, timeout=240) as resp:
        for raw_line in resp:
            line = raw_line.decode("utf-8", errors="ignore").strip()
            if not line.startswith("data:"):
                continue
            payload = line[5:].strip()
            if not payload or payload == "[DONE]":
                continue
            try:
                obj = json.loads(payload)
            except json.JSONDecodeError:
                continue
            piece = obj.get("chunk") or obj.get("content") or ""
            if piece:
                if ttft is None:
                    ttft = time.perf_counter() - t0
                chunks.append(piece)
                if len(chunks) % 10 == 0:
                    peak_rss = max(peak_rss, rss_mb_for_engine_tree())
            if obj.get("done") is True:
                break

    total_s = time.perf_counter() - t0
    peak_rss = max(peak_rss, rss_mb_for_engine_tree())
    text = "".join(chunks).strip()
    # Rough token estimate (~4 chars/token or words * 1.33)
    est_tokens = max(1, int(round(len(text.split()) * 1.33))) if text else 0
    gen_s = max(0.05, total_s - (ttft or 0.0))
    tps = round(est_tokens / gen_s, 1) if est_tokens else 0.0
    return {
        "text": text,
        "ttft_s": round(ttft or total_s, 2),
        "total_s": round(total_s, 2),
        "est_tokens": est_tokens,
        "est_tps": tps,
        "peak_rss_mb": peak_rss,
    }


def score_response(q: dict, text: str) -> dict:
    low = text.lower()
    caught = any(cue in low for cue in q["misconception_cues"])
    has_question = "?" in text
    guide_cues = ["try", "what do you", "hint", "step", "think about", "check", "can you", "how would", "first"]
    guided_tone = has_question and any(g in low for g in guide_cues)

    if q["mode"] == "socratic-tutor":
        spoiled = any(re.search(pat, low) for pat in q["spoiler_patterns"])
        no_spoiler_guided = (not spoiled) and guided_tone
    else:
        # Misconception Diagnostic: explains why + ends with a 1-question verification check
        no_spoiler_guided = caught and has_question

    stepwise_ok = sum(1 for c in q["correct_cues"] if c in low) >= max(1, min(2, len(q["correct_cues"])))
    return {
        "misconception_caught": caught,
        "guided_no_spoiler": no_spoiler_guided,
        "stepwise_accurate": stepwise_ok,
    }


def collect_hardware_info() -> dict:
    cpu_name = platform.processor()
    try:
        out = subprocess.check_output(
            ["powershell", "-NoProfile", "-Command", "(Get-CimInstance Win32_Processor).Name"],
            text=True,
            timeout=10,
        ).strip()
        if out:
            cpu_name = out.splitlines()[0].strip()
    except Exception:
        pass
    total_ram_gb = round(psutil.virtual_memory().total / (1024**3), 2) if psutil else 0.0

    def fsize_mb(rel: str) -> float:
        p = REPO_ROOT / rel
        return round(p.stat().st_size / (1024 * 1024), 1) if p.is_file() else 0.0

    return {
        "os": f"{platform.system()} {platform.release()} ({platform.version()})",
        "cpu": cpu_name,
        "logical_cores": os.cpu_count(),
        "total_ram_gb": total_ram_gb,
        "disk_mb": {
            "Canto-Fennec-1.7B.gguf (Canto & Fennec)": fsize_mb("Nue/runtime/models/llm/Canto-Fennec-1.7B.gguf"),
            "Lithos-Math-1.5B.gguf (Lithos)": fsize_mb("Nue/runtime/models/llm/Lithos-Math-1.5B.gguf"),
            "Nue-Vision-0.8B.gguf (Nue Text)": fsize_mb("Nue/runtime/models/llm/Nue-Vision-0.8B.gguf"),
            "Nue-Vision-0.8B-mmproj.gguf (Nue Vision)": fsize_mb("Nue/runtime/models/llm-vision/Nue-Vision-0.8B-mmproj.gguf"),
            "Local Neural TTS + Voices": round(
                fsize_mb("Nue/runtime/speech/local-tts/local-tts.onnx")
                + fsize_mb("Nue/runtime/speech/local-tts/voices-v1.0.bin"),
                1,
            ),
            "Local Neural STT STT": round(
                fsize_mb("Nue/runtime/speech/local-stt/encoder-model.int8.onnx")
                + fsize_mb("Nue/runtime/speech/local-stt/decoder_joint-model.int8.onnx"),
                1,
            ),
        },
    }


def main() -> int:
    measure_reaper = "--measure-reaper" in sys.argv
    started_proc = ensure_engine()
    try:
        hw = collect_hardware_info()
        print("Hardware:", json.dumps(hw, indent=2))

        # 1) Hardware & Tier Speed Benchmark (warm-up + measured prompts)
        print("\n=== 1. Hardware & Tier Benchmark (Offline-Only) ===")
        tier_benchmarks = {}
        bench_prompts = {
            "Canto": ("Explain photosynthesis in 3 concise bullet points for a high school student.", False),
            "Fennec": ("Compare mitosis and meiosis in 4 clear numbered points covering chromosome count and purpose.", False),
            "Lithos": ("Solve the quadratic equation 2x^2 - 7x + 3 = 0 step by step and check both roots.", True),
        }
        # Warm up primary Canto-Fennec-1.7B once so steady-state TTFT/tok-s are fair
        _ = stream_chat_offline("Canto", "Say ready in one word.", None, False)

        for tier_name, (bprompt, dt) in bench_prompts.items():
            res = stream_chat_offline(tier_name, bprompt, None, dt)
            tier_benchmarks[tier_name] = {
                "ttft_s": res["ttft_s"],
                "total_s": res["total_s"],
                "est_tokens": res["est_tokens"],
                "est_tps": res["est_tps"],
                "peak_rss_mb": res["peak_rss_mb"],
                "sample_preview": res["text"][:160],
            }
            print(f"  {tier_name:7s} | TTFT={res['ttft_s']:5.2f}s | Total={res['total_s']:5.2f}s | ~{res['est_tps']:4.1f} tok/s | Peak RSS={res['peak_rss_mb']:6.1f} MB")

        reaper_info = {
            "configured_idle_seconds": 180,
            "measured": False,
            "rss_before_reap_mb": rss_mb_for_engine_tree(),
            "rss_after_reap_mb": None,
            "reclaimed_mb": None,
        }
        if measure_reaper:
            print("\nWaiting 215s to observe real 180s Lithos idle sidecar reaper...")
            rss_before = rss_mb_for_engine_tree()
            time.sleep(215)
            rss_after = rss_mb_for_engine_tree()
            reaper_info.update({
                "measured": True,
                "rss_before_reap_mb": rss_before,
                "rss_after_reap_mb": rss_after,
                "reclaimed_mb": round(max(0.0, rss_before - rss_after), 1),
            })
            print(f"  Idle reaper result: before={rss_before} MB -> after={rss_after} MB (reclaimed {reaper_info['reclaimed_mb']} MB)")

        # 2) 15-Question "Beyond the Right Answer" Pedagogical Eval
        print("\n=== 2. 15-Question Pedagogical Eval (Baseline vs. Arch Pedagogical Skills) ===")
        eval_rows = []
        for idx, q in enumerate(QUESTIONS, 1):
            base_res = stream_chat_offline("Fennec", q["prompt"], study_mode=None, deep_think=False)
            base_sc = score_response(q, base_res["text"])

            ped_res = stream_chat_offline("Fennec", q["prompt"], study_mode=q["mode"], deep_think=False)
            ped_sc = score_response(q, ped_res["text"])

            row = {
                "id": q["id"],
                "subject": q["subject"],
                "mode": q["mode"],
                "prompt": q["prompt"],
                "baseline": {
                    "scores": base_sc,
                    "latency_s": base_res["total_s"],
                    "response": base_res["text"],
                },
                "pedagogical": {
                    "scores": ped_sc,
                    "latency_s": ped_res["total_s"],
                    "response": ped_res["text"],
                },
            }
            eval_rows.append(row)
            print(
                f"  [{idx:02d}/15] {q['id']} ({q['mode']:24s}) | "
                f"Base(catch={int(base_sc['misconception_caught'])}, guide={int(base_sc['guided_no_spoiler'])}, acc={int(base_sc['stepwise_accurate'])}) vs "
                f"Skill(catch={int(ped_sc['misconception_caught'])}, guide={int(ped_sc['guided_no_spoiler'])}, acc={int(ped_sc['stepwise_accurate'])})"
            )

        def agg(key: str) -> dict:
            n = len(eval_rows)
            return {
                "misconception_catch_pct": round(100.0 * sum(r[key]["scores"]["misconception_caught"] for r in eval_rows) / n, 1),
                "guided_no_spoiler_pct": round(100.0 * sum(r[key]["scores"]["guided_no_spoiler"] for r in eval_rows) / n, 1),
                "stepwise_accuracy_pct": round(100.0 * sum(r[key]["scores"]["stepwise_accurate"] for r in eval_rows) / n, 1),
                "avg_latency_s": round(sum(r[key]["latency_s"] for r in eval_rows) / n, 2),
            }

        summary = {
            "timestamp_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
            "hardware": hw,
            "tier_benchmarks": tier_benchmarks,
            "idle_reaper": reaper_info,
            "pedagogical_summary": {
                "question_count": len(eval_rows),
                "baseline": agg("baseline"),
                "pedagogical_skills": agg("pedagogical"),
            },
            "questions": eval_rows,
        }
        OUT_JSON.parent.mkdir(parents=True, exist_ok=True)
        OUT_JSON.write_text(json.dumps(summary, indent=2, ensure_ascii=False), encoding="utf-8")
        print("\nSUMMARY:", json.dumps(summary["pedagogical_summary"], indent=2))
        print(f"Saved raw results to {OUT_JSON}")
        return 0
    finally:
        if started_proc is not None:
            try:
                started_proc.terminate()
            except Exception:
                pass


if __name__ == "__main__":
    raise SystemExit(main())
