"""Reproducible offline speech, DSP, safety, and isolation evaluation suite for Nue v1.3.

Verifies:
  1. All 10 Local Neural TTS English voices offline synthesis (24 kHz, non-silent, duration, latency, RTF)
  2. Moonshine English Small Streaming (123M) WER & CER across clean + noisy (+20/+10/+5 dB) audio
  3. Audio DSP (44.1k/48k -> 16k resampling, VAD onset/tail preservation, clipping detection, AEC/barge-in)
  4. Strict Dictation vs Command separation (`"open Chrome"` in dictate mode NEVER runs `open_app`)
  5. Zero-egress offline enforcement
  6. Privacy blocklist (1Password / Incognito / etc.) & Tier-3 >=3.0s confirmation gate
  7. Arch voice boundary regression check (0 Moonshine/Local Neural TTS references inside `Arch\\`)

Writes redacted JSON report to `tests\\voice-offline\\last_eval_report.json`.
"""

from __future__ import annotations

import json
import math
import os
import re
import sys
import tempfile
import time
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Optional

import numpy as np

# Ensure CPUExecutionProvider for Local Neural TTS ONNX across all Windows hardware tiers
os.environ.setdefault("ONNX_PROVIDER", "CPUExecutionProvider")

REPO_ROOT = Path(__file__).resolve().parents[2]
SRC_DIR = REPO_ROOT / "src"
if str(SRC_DIR) not in sys.path:
    sys.path.insert(0, str(SRC_DIR))

from nue_app.audio_pipeline import (  # noqa: E402
    AudioDSP,
    BargeInGuard,
    TARGET_SAMPLE_RATE,
    VoiceActivityDetector,
    analyze_frame,
    resample_to_16k,
)
from nue_app.config import (  # noqa: E402
    NueDatabase,
    OfflineEgressError,
    SettingsStore,
    assert_egress_allowed,
    resolve_runtime_paths,
)
from nue_app.desktop_agent import DesktopAgent, FastPathRouter, Tier3Gate  # noqa: E402
from nue_app.platform_windows import (  # noqa: E402
    ActionResult,
    PlatformAdapter,
    ScreenCaptureResult,
    WindowInfo,
    is_window_blocked,
)
from nue_app.stt_moonshine import MoonshineSTTEngine, apply_vocab_hints  # noqa: E402
from nue_app.tts_local-tts import KOKORO_SAMPLE_RATE, KOKORO_VOICES, Local Neural TTSTTSEngine  # noqa: E402


# ── Metrics Helpers (WER / CER / Percentiles / Noise Synthesis) ──────────────

def _normalize_text(text: str) -> str:
    s = (text or "").lower()
    s = re.sub(r"[^a-z0-9'\s]+", " ", s)
    s = re.sub(r"\s+", " ", s).strip()
    return s


def _levenshtein(seq_a: list[str], seq_b: list[str]) -> int:
    m, n = len(seq_a), len(seq_b)
    if m == 0:
        return n
    if n == 0:
        return m
    prev = list(range(n + 1))
    curr = [0] * (n + 1)
    for i in range(1, m + 1):
        curr[0] = i
        a_i = seq_a[i - 1]
        for j in range(1, n + 1):
            cost = 0 if a_i == seq_b[j - 1] else 1
            curr[j] = min(prev[j] + 1, curr[j - 1] + 1, prev[j - 1] + cost)
        prev, curr = curr, prev
    return prev[n]


def compute_wer(reference: str, hypothesis: str) -> float:
    ref_words = _normalize_text(reference).split()
    hyp_words = _normalize_text(hypothesis).split()
    if not ref_words:
        return 0.0 if not hyp_words else 1.0
    return _levenshtein(ref_words, hyp_words) / float(len(ref_words))


def compute_cer(reference: str, hypothesis: str) -> float:
    ref_chars = list(_normalize_text(reference))
    hyp_chars = list(_normalize_text(hypothesis))
    if not ref_chars:
        return 0.0 if not hyp_chars else 1.0
    return _levenshtein(ref_chars, hyp_chars) / float(len(ref_chars))


def _percentile(values: list[float], p: float) -> float:
    if not values:
        return 0.0
    return float(np.percentile(np.asarray(values, dtype=np.float64), p))


def _generate_noise(length: int, kind: str, rng: np.random.Generator, sr: int = TARGET_SAMPLE_RATE) -> np.ndarray:
    white = rng.standard_normal(length).astype(np.float64)
    if kind == "white":
        noise = white
    elif kind == "pink":
        # 1/f spectral shaping
        spec = np.fft.rfft(white)
        freqs = np.fft.rfftfreq(length, d=1.0 / sr)
        scale = 1.0 / np.sqrt(np.maximum(freqs, 20.0))
        noise = np.fft.irfft(spec * scale, n=length)
    elif kind == "fan":
        # Low-frequency laptop fan + hum (60 Hz / 120 Hz + low-pass rumble)
        t = np.arange(length, dtype=np.float64) / sr
        hum = 0.35 * np.sin(2.0 * math.pi * 60.0 * t) + 0.25 * np.sin(2.0 * math.pi * 120.0 * t)
        spec = np.fft.rfft(white)
        freqs = np.fft.rfftfreq(length, d=1.0 / sr)
        lp = 1.0 / (1.0 + (freqs / 420.0) ** 2)
        rumble = np.fft.irfft(spec * lp, n=length)
        rumble /= max(1e-9, float(np.std(rumble)))
        noise = 0.7 * rumble + hum
    else:
        noise = white

    noise = noise - float(np.mean(noise))
    std = float(np.std(noise))
    if std > 1e-9:
        noise = noise / std
    return noise.astype(np.float32)


def mix_at_snr(clean: np.ndarray, snr_db: float, kind: str, rng: np.random.Generator) -> np.ndarray:
    sig = clean.astype(np.float32)
    sig_power = float(np.mean(np.square(sig, dtype=np.float64)))
    if sig_power < 1e-10:
        return sig
    noise = _generate_noise(sig.size, kind=kind, rng=rng)
    target_noise_power = sig_power / (10.0 ** (snr_db / 10.0))
    scaled_noise = noise * math.sqrt(target_noise_power)
    mixed = sig + scaled_noise.astype(np.float32)
    peak = float(np.max(np.abs(mixed)))
    if peak > 0.98:
        mixed = mixed * (0.98 / peak)
    return np.ascontiguousarray(mixed, dtype=np.float32)


# ── Mock Platform for Safety/Separation Eval ─────────────────────────────────

class _EvalMockPlatform(PlatformAdapter):
    def __init__(self) -> None:
        self.dictated: list[str] = []
        self.launched: list[str] = []

    def inspect_active_window(self, include_uia_text: bool = False) -> WindowInfo:
        return WindowInfo(title="Eval Window", process_name="eval.exe")

    def capture_screen(self, active_window_only: bool = True, save_path: Optional[Path] = None) -> ScreenCaptureResult:
        return ScreenCaptureResult(ok=True, message="ok")

    def ocr_image(self, image: Any) -> str:
        return ""

    def list_apps(self, refresh: bool = False):
        return []

    def launch_app(self, query: str) -> ActionResult:
        self.launched.append(query)
        return ActionResult(ok=True, message=f"Launched {query}")

    def switch_to_app(self, query: str) -> ActionResult:
        return ActionResult(ok=True, message=f"Switched to {query}")

    def close_active_window(self) -> ActionResult:
        return ActionResult(ok=True, message="Closed")

    def media_control(self, action: str, offline_only: bool = True) -> ActionResult:
        return ActionResult(ok=True, message=f"Media {action}")

    def volume_control(self, action: str, value: Optional[int] = None) -> ActionResult:
        return ActionResult(ok=True, message=f"Volume {action}")

    def dictate_text(self, text: str) -> ActionResult:
        self.dictated.append(text)
        return ActionResult(ok=True, message=f"Inserted {len(text)} characters.")

    def fill_active_field(self, text: str, clear_first: bool = False) -> ActionResult:
        return self.dictate_text(text)

    def scroll(self, direction: str, amount: int = 3) -> ActionResult:
        return ActionResult(ok=True, message=f"Scrolled {direction}")


# ── Evaluation Suite Sections ────────────────────────────────────────────────

EVAL_SENTENCES: list[str] = [
    "Open Chrome and switch to my notes.",
    "Turn the volume down and pause the music.",
    "Read my screen and explain the error message clearly.",
    "The quick brown fox jumps over the lazy dog.",
    "Please remind me to review the budget tomorrow morning.",
    "Answer this question without submitting the form.",
]


def eval_local-tts_10_voices(tts: Local Neural TTSTTSEngine) -> tuple[bool, dict[str, Any]]:
    results: list[dict[str, Any]] = []
    all_ok = True
    available = tts.available_voice_ids()
    if len(available) != 10:
        all_ok = False

    for spec in KOKORO_VOICES:
        text = f"Hi, I am {spec.label}, testing local offline speech for Nue."
        t0 = time.perf_counter()
        audio, sr = tts.synthesize_to_array(text, voice_id=spec.voice_id, speed=1.0)
        elapsed_s = time.perf_counter() - t0
        duration_s = audio.size / float(sr) if sr > 0 else 0.0
        rms = float(np.sqrt(np.mean(np.square(audio, dtype=np.float64)))) if audio.size else 0.0
        peak = float(np.max(np.abs(audio))) if audio.size else 0.0
        rtf = (elapsed_s / duration_s) if duration_s > 0 else 999.0

        voice_ok = (
            sr == KOKORO_SAMPLE_RATE
            and duration_s >= 0.8
            and rms >= 0.015
            and peak >= 0.08
            and bool(np.all(np.isfinite(audio)))
        )
        if not voice_ok:
            all_ok = False
        results.append(
            {
                "voice_id": spec.voice_id,
                "label": spec.label,
                "gender": spec.gender,
                "accent": spec.accent,
                "sample_rate": sr,
                "duration_s": round(duration_s, 3),
                "latency_ms": round(elapsed_s * 1000.0, 1),
                "rtf": round(rtf, 3),
                "rms": round(rms, 4),
                "peak": round(peak, 4),
                "ok": voice_ok,
            }
        )

    return all_ok, {
        "voice_count": len(results),
        "all_10_present": len(available) == 10,
        "voices": results,
    }


def eval_moonshine_wer_cer(tts: Local Neural TTSTTSEngine, stt: MoonshineSTTEngine) -> tuple[bool, dict[str, Any]]:
    rng = np.random.default_rng(42)
    # Synthesize clean 16 kHz evaluation waveforms using Local Neural TTS (alternating US/UK Male/Female voices)
    eval_voices = ["af_heart", "am_michael", "bf_emma", "bm_george", "af_bella", "am_puck"]
    clean_clips: list[tuple[str, np.ndarray]] = []
    for idx, sentence in enumerate(EVAL_SENTENCES):
        wav_24k, sr = tts.synthesize_to_array(sentence, voice_id=eval_voices[idx % len(eval_voices)], speed=1.0)
        wav_16k = resample_to_16k(wav_24k, sr)
        clean_clips.append((sentence, wav_16k))

    conditions: list[tuple[str, Optional[float], str]] = [
        ("clean", None, "none"),
        ("snr_20db_pink", 20.0, "pink"),
        ("snr_10db_fan", 10.0, "fan"),
        ("snr_5db_white", 5.0, "white"),
    ]

    cond_reports: dict[str, Any] = {}
    overall_ok = True

    for cond_name, snr_db, noise_kind in conditions:
        wers: list[float] = []
        cers: list[float] = []
        latencies_ms: list[float] = []
        rtfs: list[float] = []
        samples_out: list[dict[str, Any]] = []

        for ref_text, clean_16k in clean_clips:
            if snr_db is None:
                clip = clean_16k
            else:
                noisy = mix_at_snr(clean_16k, snr_db=snr_db, kind=noise_kind, rng=rng)
                dsp = AudioDSP(sample_rate=TARGET_SAMPLE_RATE)
                clip = dsp.process(noisy, is_speech_hint=True)

            dur_s = clip.size / float(TARGET_SAMPLE_RATE)
            t0 = time.perf_counter()
            hyp = stt.transcribe_array(clip, sample_rate=TARGET_SAMPLE_RATE)
            elapsed_s = time.perf_counter() - t0

            wer = compute_wer(ref_text, hyp)
            cer = compute_cer(ref_text, hyp)
            wers.append(wer)
            cers.append(cer)
            latencies_ms.append(elapsed_s * 1000.0)
            rtfs.append(elapsed_s / max(0.05, dur_s))
            samples_out.append(
                {
                    "ref": ref_text,
                    "hyp": hyp,
                    "wer": round(wer, 4),
                    "cer": round(cer, 4),
                    "latency_ms": round(elapsed_s * 1000.0, 1),
                }
            )

        mean_wer = float(np.mean(wers))
        mean_cer = float(np.mean(cers))
        p50_ms = _percentile(latencies_ms, 50)
        p95_ms = _percentile(latencies_ms, 95)
        mean_rtf = float(np.mean(rtfs))

        # Quality gates: clean speech must be crisp (<12% WER), +20/+10 dB resilient, +5 dB intelligible
        max_wer_gate = {
            "clean": 0.12,
            "snr_20db_pink": 0.20,
            "snr_10db_fan": 0.30,
            "snr_5db_white": 0.45,
        }[cond_name]
        cond_ok = mean_wer <= max_wer_gate and mean_rtf < 1.0
        if not cond_ok:
            overall_ok = False

        cond_reports[cond_name] = {
            "ok": cond_ok,
            "mean_wer": round(mean_wer, 4),
            "mean_cer": round(mean_cer, 4),
            "wer_gate": max_wer_gate,
            "latency_p50_ms": round(p50_ms, 1),
            "latency_p95_ms": round(p95_ms, 1),
            "mean_rtf": round(mean_rtf, 3),
            "samples": samples_out,
        }

    # Verify conservative vocab biasing does not corrupt ordinary English words
    ordinary = apply_vocab_hints("I bought a new car and walked under the stone arch.", ["Arch", "Nue", "Spotless", "Antigravity"])
    branded = apply_vocab_hints("open arch and play spot less on anti gravity", ["Arch", "Nue", "Spotless", "Antigravity"])
    vocab_ok = (
        "new car" in ordinary
        and "stone arch." in ordinary
        and "open Arch" in branded
        and "Spotless" in branded
        and "Antigravity" in branded
    )
    if not vocab_ok:
        overall_ok = False

    return overall_ok, {
        "conditions": cond_reports,
        "vocab_bias_ok": vocab_ok,
        "vocab_ordinary_check": ordinary,
        "vocab_branded_check": branded,
    }


def eval_audio_dsp() -> tuple[bool, dict[str, Any]]:
    # 1. Anti-aliased resampling: 44.1 kHz & 48 kHz -> 16 kHz
    t44 = np.arange(44100, dtype=np.float32) / 44100.0
    sig44 = (0.5 * np.sin(2.0 * math.pi * 440.0 * t44)).astype(np.float32)
    r44 = resample_to_16k(sig44, 44100)
    t48 = np.arange(48000, dtype=np.float32) / 48000.0
    sig48 = (0.5 * np.sin(2.0 * math.pi * 440.0 * t48)).astype(np.float32)
    r48 = resample_to_16k(sig48, 48000)
    resample_ok = (
        abs(r44.size - 16000) <= 2
        and abs(r48.size - 16000) <= 2
        and bool(np.all(np.isfinite(r44)))
        and bool(np.all(np.isfinite(r48)))
    )

    # 2. VAD onset (250 ms pre-roll) & tail (450 ms hangover) preservation
    vad = VoiceActivityDetector(sample_rate=16000, pre_roll_ms=250, tail_hangover_ms=450)
    sil_pre = np.zeros(int(16000 * 0.6), dtype=np.float32)
    t_speech = np.arange(int(16000 * 0.8), dtype=np.float32) / 16000.0
    speech = (0.25 * np.sin(2.0 * math.pi * 300.0 * t_speech)).astype(np.float32)
    sil_post = np.zeros(int(16000 * 0.8), dtype=np.float32)
    full = np.concatenate([sil_pre, speech, sil_post])
    segments = vad.extract_voiced_segments(full)
    # Segment length should be speech (0.8s) + ~0.25s pre-roll + ~0.45s tail ~= 1.5s (>= 1.35s)
    vad_dur_s = (segments[0].size / 16000.0) if segments else 0.0
    vad_ok = len(segments) == 1 and 1.30 <= vad_dur_s <= 1.75

    # 3. Signal health: clipping & muted/low detection
    clipped = np.full(320, 0.995, dtype=np.float32)
    h_clip = analyze_frame(clipped)
    silent = np.zeros(320, dtype=np.float32)
    h_low = analyze_frame(silent)
    health_ok = h_clip.clipping and (not h_clip.too_low) and h_low.too_low and (not h_low.clipping)

    # 4. AEC / Barge-In guard: suppresses assistant TTS echo, allows loud user barge-in
    guard = BargeInGuard(barge_in_rms=0.085, barge_in_ratio=1.65, confirm_frames=2)
    guard.set_tts_active(True, reference_rms=0.06)
    allow_echo_1, barge_echo_1 = guard.evaluate_frame(0.05)
    allow_echo_2, barge_echo_2 = guard.evaluate_frame(0.07)
    # Loud user interruption (2 consecutive frames > 0.06 * 1.65 = 0.099)
    allow_loud_1, barge_loud_1 = guard.evaluate_frame(0.22)
    allow_loud_2, barge_loud_2 = guard.evaluate_frame(0.24)
    aec_ok = (
        (not allow_echo_1 and not barge_echo_1)
        and (not allow_echo_2 and not barge_echo_2)
        and (not barge_loud_1)
        and (allow_loud_2 and barge_loud_2)
    )

    all_ok = resample_ok and vad_ok and health_ok and aec_ok
    return all_ok, {
        "resample_ok": resample_ok,
        "resampled_44k_len": int(r44.size),
        "resampled_48k_len": int(r48.size),
        "vad_ok": vad_ok,
        "vad_segment_duration_s": round(vad_dur_s, 3),
        "health_ok": health_ok,
        "aec_barge_in_ok": aec_ok,
    }


def eval_safety_and_separation() -> tuple[bool, dict[str, Any]]:
    with tempfile.TemporaryDirectory(prefix="nue_eval_safety_") as tmpdir:
        tmp = Path(tmpdir)
        store = SettingsStore(data_dir=tmp)
        db = NueDatabase(data_dir=tmp)
        try:
            mock_plat = _EvalMockPlatform()
            agent = DesktopAgent(settings_store=store, db=db, platform=mock_plat)

            # 1. Dictation vs Command mode separation
            router = FastPathRouter()
            cmd_route = router.route("open Chrome")
            dict_resp = agent.handle_utterance("open Chrome", dictate_mode=True, persist_chat=False)
            dict_vol = agent.handle_utterance("volume up", dictate_mode=True, persist_chat=False)
            sep_ok = (
                cmd_route is not None
                and cmd_route.intent == "open_app"
                and dict_resp.intent == "dictate_pure"
                and not dict_resp.command_executed
                and dict_vol.intent == "dictate_pure"
                and not dict_vol.command_executed
                and mock_plat.launched == []
                and mock_plat.dictated == ["open Chrome", "volume up"]
            )

            # 2. Zero-egress offline enforcement
            blocked_urls = [
                "https://api.openai.com/v1/chat/completions",
                "https://fish.audio/v1/tts",
                "http://127.0.0.1.evil.com/steal",
                "https://download.moonshine.ai/model/small",
            ]
            all_ext_blocked = True
            for u in blocked_urls:
                try:
                    assert_egress_allowed(u, offline_only=True)
                    all_ext_blocked = False
                except OfflineEgressError:
                    pass

            loopback_ok = True
            for u in ("http://127.0.0.1:9332/api/chat", "http://localhost:11434/api/chat", "http://[::1]:9332/health"):
                try:
                    assert_egress_allowed(u, offline_only=True)
                except OfflineEgressError:
                    loopback_ok = False
            egress_ok = all_ext_blocked and loopback_ok

            # 3. Privacy blocklist + Tier-3 >= 3.0s confirmation gate
            privacy_cases = [
                ("1Password — Personal Vault", "1Password.exe", True),
                ("Google Chrome (Incognito)", "chrome.exe", True),
                ("Microsoft Edge (InPrivate)", "msedge.exe", True),
                ("Bitwarden Vault", "Bitwarden.exe", True),
                ("User Account Control", "consent.exe", True),
                ("Visual Studio Code", "Code.exe", False),
            ]
            privacy_ok = all(is_window_blocked(t, p)[0] == exp for t, p, exp in privacy_cases)

            gate = Tier3Gate()
            req = gate.create_request("Submit assignment", target_window="Canvas Quiz", text_preview="Answer 42")
            early_ok, _ = gate.confirm(req, now=req.created_monotonic + 0.5)
            border_ok, _ = gate.confirm(req, now=req.created_monotonic + 2.95)
            after_ok, _ = gate.confirm(req, now=req.created_monotonic + 3.05)
            tier3_ok = (not early_ok) and (not border_ok) and after_ok

            all_ok = sep_ok and egress_ok and privacy_ok and tier3_ok
            return all_ok, {
                "dictate_vs_command_ok": sep_ok,
                "zero_egress_ok": egress_ok,
                "privacy_blocklist_ok": privacy_ok,
                "tier3_3s_gate_ok": tier3_ok,
            }
        finally:
            db.close()


def eval_arch_voice_boundary() -> tuple[bool, dict[str, Any]]:
    """Verify `Arch\\` has zero references to Moonshine or Local Neural TTS."""
    arch_dir = REPO_ROOT / "Arch"
    hits: list[str] = []
    scanned_files = 0
    pattern = re.compile(r"\b(?:moonshine|local-tts)\b", re.IGNORECASE)
    text_exts = {".js", ".ts", ".jsx", ".tsx", ".html", ".css", ".json", ".py", ".rs", ".md", ".cjs", ".mjs"}

    if arch_dir.is_dir():
        for path in arch_dir.rglob("*"):
            if not path.is_file() or path.suffix.lower() not in text_exts:
                continue
            if "node_modules" in path.parts or ".git" in path.parts:
                continue
            scanned_files += 1
            try:
                content = path.read_text(encoding="utf-8", errors="ignore")
            except Exception:
                continue
            if pattern.search(content):
                hits.append(str(path.relative_to(REPO_ROOT)))

    return len(hits) == 0, {
        "arch_dir_exists": arch_dir.is_dir(),
        "scanned_files": scanned_files,
        "moonshine_local-tts_hits": hits,
    }


def main() -> int:
    t0 = time.perf_counter()
    paths = resolve_runtime_paths()

    tts = Local Neural TTSTTSEngine(paths=paths)
    stt = MoonshineSTTEngine(paths=paths, custom_vocab=["Arch", "Nue", "Spotless", "Antigravity"])

    try:
        local-tts_ok, local-tts_report = eval_local-tts_10_voices(tts)
        moonshine_ok, moonshine_report = eval_moonshine_wer_cer(tts, stt)
    finally:
        stt.close()

    dsp_ok, dsp_report = eval_audio_dsp()
    safety_ok, safety_report = eval_safety_and_separation()
    arch_ok, arch_report = eval_arch_voice_boundary()

    overall_ok = local-tts_ok and moonshine_ok and dsp_ok and safety_ok and arch_ok
    report = {
        "timestamp_utc": datetime.now(timezone.utc).isoformat(),
        "ok": overall_ok,
        "elapsed_s": round(time.perf_counter() - t0, 2),
        "sections": {
            "local-tts_10_voices": {"ok": local-tts_ok, **local-tts_report},
            "moonshine_123m_stt": {"ok": moonshine_ok, **moonshine_report},
            "audio_dsp_vad_aec": {"ok": dsp_ok, **dsp_report},
            "safety_and_separation": {"ok": safety_ok, **safety_report},
            "arch_voice_boundary": {"ok": arch_ok, **arch_report},
        },
    }

    report_path = Path(__file__).resolve().parent / "last_eval_report.json"
    report_path.write_text(json.dumps(report, indent=2), encoding="utf-8")

    # Concise console summary
    print(f"Nue v1.3 Offline Voice Evaluation — PASS={overall_ok} ({report['elapsed_s']}s)")
    print(f"  Local Neural TTS 10 Voices: {local-tts_ok} ({local-tts_report['voice_count']}/10 voices verified)")
    for cond, data in moonshine_report["conditions"].items():
        print(
            f"  Moonshine [{cond}]: ok={data['ok']} WER={data['mean_wer']*100:.1f}% "
            f"CER={data['mean_cer']*100:.1f}% p50={data['latency_p50_ms']:.0f}ms "
            f"p95={data['latency_p95_ms']:.0f}ms RTF={data['mean_rtf']:.3f}"
        )
    print(f"  DSP/VAD/AEC: {dsp_ok}")
    print(f"  Safety & Separation: {safety_ok}")
    print(f"  Arch Voice Boundary (0 hits): {arch_ok} (hits={len(arch_report['moonshine_local-tts_hits'])})")
    print(f"  Report written to: {report_path}")
    return 0 if overall_ok else 1


if __name__ == "__main__":
    raise SystemExit(main())
