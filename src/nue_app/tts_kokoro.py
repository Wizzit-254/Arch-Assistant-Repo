"""Offline Kokoro-82M 10-voice neural TTS engine for Nue Desktop Assistant.

Always runs locally on `CPUExecutionProvider` (preventing Intel DirectML
ConvTranspose error `80070057`) using weights in `Nue\\runtime\\speech\\kokoro\\`
with strictly zero network access.
"""

from __future__ import annotations

import os
import re
import threading
from dataclasses import dataclass
from pathlib import Path
from typing import Callable, Optional

import numpy as np

# Force CPUExecutionProvider before importing onnxruntime / kokoro_onnx so
# DirectML is never auto-selected for Kokoro's ConvTranspose layers.
os.environ.setdefault("ONNX_PROVIDER", "CPUExecutionProvider")

from .audio_pipeline import BargeInGuard
from .config import RuntimePaths, resolve_runtime_paths

KOKORO_SAMPLE_RATE = 24000


@dataclass(frozen=True)
class KokoroVoiceSpec:
    """User-facing metadata for an official Kokoro-82M English voice."""

    voice_id: str  # Stored internally; never shown raw in the UI
    label: str
    gender: str  # "Female" or "Male"
    accent: str  # "American English" or "British English"
    lang: str  # "en-us" or "en-gb"


# Exact 10 required official English voices (5 Female, 5 Male)
KOKORO_VOICES: tuple[KokoroVoiceSpec, ...] = (
    # Female (5)
    KokoroVoiceSpec("af_heart", "Heart", "Female", "American English", "en-us"),
    KokoroVoiceSpec("af_bella", "Bella", "Female", "American English", "en-us"),
    KokoroVoiceSpec("af_nicole", "Nicole", "Female", "American English", "en-us"),
    KokoroVoiceSpec("bf_emma", "Emma", "Female", "British English", "en-gb"),
    KokoroVoiceSpec("af_sarah", "Sarah", "Female", "American English", "en-us"),
    # Male (5)
    KokoroVoiceSpec("am_michael", "Michael", "Male", "American English", "en-us"),
    KokoroVoiceSpec("am_fenrir", "Fenrir", "Male", "American English", "en-us"),
    KokoroVoiceSpec("am_puck", "Puck", "Male", "American English", "en-us"),
    KokoroVoiceSpec("bm_george", "George", "Male", "British English", "en-gb"),
    KokoroVoiceSpec("bm_fable", "Fable", "Male", "British English", "en-gb"),
)

KOKORO_VOICE_MAP: dict[str, KokoroVoiceSpec] = {v.voice_id: v for v in KOKORO_VOICES}


def get_voice_spec(voice_id: str) -> KokoroVoiceSpec:
    """Return the validated KokoroVoiceSpec, falling back cleanly to `af_heart`."""
    return KOKORO_VOICE_MAP.get(str(voice_id).strip(), KOKORO_VOICE_MAP["af_heart"])


def voices_by_gender() -> dict[str, list[KokoroVoiceSpec]]:
    """Return voices grouped into Female (5) and Male (5) in display order."""
    return {
        "Female": [v for v in KOKORO_VOICES if v.gender == "Female"],
        "Male": [v for v in KOKORO_VOICES if v.gender == "Male"],
    }


def clean_text_for_speech(text: str) -> str:
    """Conservatively strip Markdown and non-spoken markup while keeping natural prose."""
    if not text:
        return ""
    s = str(text)
    # Remove fenced code blocks cleanly
    s = re.sub(r"```[\s\S]*?```", " ", s)
    # Replace markdown links [label](url) -> label
    s = re.sub(r"\[([^\]]+)\]\((?:https?://|file://|mailto:)[^)]+\)", r"\1", s)
    # Remove bare URLs
    s = re.sub(r"https?://\S+", "", s)
    # Strip inline code backticks, keeping contents
    s = re.sub(r"`([^`]+)`", r"\1", s)
    # Strip markdown heading markers & blockquote prefixes
    s = re.sub(r"(?m)^\s{0,3}#{1,6}\s+", "", s)
    s = re.sub(r"(?m)^\s*>\s?", "", s)
    # Strip list bullet prefixes
    s = re.sub(r"(?m)^\s*[-*•]\s+", "", s)
    # Strip bold / italic / strikethrough formatting symbols
    s = re.sub(r"\*\*([^*]+)\*\*", r"\1", s)
    s = re.sub(r"__([^_]+)__", r"\1", s)
    s = re.sub(r"(?<!\w)\*([^*]+)\*(?!\w)", r"\1", s)
    s = re.sub(r"(?<!\w)_([^_]+)_(?!\w)", r"\1", s)
    s = re.sub(r"~~([^~]+)~~", r"\1", s)
    # Normalize whitespace and newlines into natural pauses
    s = re.sub(r"\r\n|\r", "\n", s)
    s = re.sub(r"\n{2,}", ". ", s)
    s = re.sub(r"\n", " ", s)
    s = re.sub(r"\s+", " ", s).strip()
    return s


def split_sentences(text: str, max_chars: int = 240) -> list[str]:
    """Split cleaned text into responsive chunks for low-latency sentence playback."""
    cleaned = clean_text_for_speech(text)
    if not cleaned:
        return []

    raw_sentences = re.split(r"(?<=[.!?])\s+", cleaned)
    chunks: list[str] = []
    for sent in raw_sentences:
        sent = sent.strip()
        if not sent:
            continue
        if len(sent) <= max_chars:
            chunks.append(sent)
            continue
        # Sub-split overly long sentences on commas/semicolons/spaces
        parts = re.split(r"(?<=[,;:])\s+", sent)
        buf = ""
        for part in parts:
            if not buf:
                buf = part
            elif len(buf) + 1 + len(part) <= max_chars:
                buf = f"{buf} {part}"
            else:
                chunks.append(buf)
                buf = part
        if buf:
            # Hard wrap if still exceeding max_chars without punctuation
            while len(buf) > max_chars:
                cut = buf.rfind(" ", 0, max_chars)
                if cut <= 0:
                    cut = max_chars
                chunks.append(buf[:cut].strip())
                buf = buf[cut:].strip()
            if buf:
                chunks.append(buf)
    return chunks


def normalize_audio(samples: np.ndarray, target_peak: float = 0.85) -> np.ndarray:
    """Safely peak-normalize float32 audio without modifying OS master volume."""
    arr = np.asarray(samples, dtype=np.float32).reshape(-1)
    if arr.size == 0:
        return arr
    if not np.all(np.isfinite(arr)):
        arr = np.nan_to_num(arr, nan=0.0, posinf=0.0, neginf=0.0)
    peak = float(np.max(np.abs(arr)))
    if peak < 1e-6:
        return arr
    gain = min(target_peak / peak, 3.0)
    return np.ascontiguousarray(np.clip(arr * gain, -0.99, 0.99), dtype=np.float32)


def resolve_kokoro_files(paths: Optional[RuntimePaths] = None) -> tuple[Path, Path]:
    """Locate local Kokoro ONNX weights and voices binary strictly offline."""
    rt = paths or resolve_runtime_paths()
    model_path = rt.kokoro_dir / "kokoro-v1.0.int8.onnx"
    if not model_path.is_file():
        alt = rt.kokoro_dir / "kokoro-v1.0.onnx"
        if alt.is_file():
            model_path = alt
    voices_path = rt.kokoro_dir / "voices-v1.0.bin"

    if not model_path.is_file() or not voices_path.is_file():
        raise FileNotFoundError(
            f"Local Kokoro-82M assets missing in '{rt.kokoro_dir}'. "
            "Expected kokoro-v1.0.int8.onnx and voices-v1.0.bin."
        )
    return model_path, voices_path


class KokoroTTSEngine:
    """Offline Kokoro-82M neural TTS engine with chunked 24 kHz playback and instant stop."""

    def __init__(
        self,
        paths: Optional[RuntimePaths] = None,
        barge_in_guard: Optional[BargeInGuard] = None,
    ) -> None:
        self.paths = paths or resolve_runtime_paths()
        self.barge_in_guard = barge_in_guard

        self._model_lock = threading.RLock()
        self._play_lock = threading.RLock()
        self._kokoro = None

        self._cancel_event = threading.Event()
        self._play_thread: Optional[threading.Thread] = None
        self._play_gen: int = 0

    def warm_up_async(self) -> None:
        """Pre-load Kokoro-82M on CPUExecutionProvider in the background at startup
        so the very first AI response speaks immediately with zero cold-load delay."""
        def _warm() -> None:
            try:
                self.ensure_loaded()
            except Exception:
                pass
        threading.Thread(target=_warm, name="nue-kokoro-warmup", daemon=True).start()

    def ensure_loaded(self) -> None:
        """Lazy-load Kokoro-82M strictly on CPUExecutionProvider."""
        with self._model_lock:
            if self._kokoro is not None:
                return
            import onnxruntime as ort
            from kokoro_onnx import Kokoro

            model_path, voices_path = resolve_kokoro_files(self.paths)
            sess_opts = ort.SessionOptions()
            sess_opts.intra_op_num_threads = max(1, min(4, os.cpu_count() or 2))
            sess = ort.InferenceSession(
                str(model_path),
                sess_options=sess_opts,
                providers=["CPUExecutionProvider"],
            )
            self._kokoro = Kokoro.from_session(sess, str(voices_path))

    def available_voice_ids(self) -> list[str]:
        """Verify and return all configured Nue voices present in local voices-v1.0.bin."""
        self.ensure_loaded()
        with self._model_lock:
            loaded = set(self._kokoro.voices.keys())
        return [v.voice_id for v in KOKORO_VOICES if v.voice_id in loaded]

    def synthesize_to_array(
        self,
        text: str,
        voice_id: str = "af_heart",
        speed: float = 1.0,
    ) -> tuple[np.ndarray, int]:
        """Synthesize text offline to a normalized 24 kHz float32 waveform."""
        self.ensure_loaded()
        spec = get_voice_spec(voice_id)
        clamped_speed = max(0.5, min(2.0, float(speed)))
        chunks = split_sentences(text)
        if not chunks:
            return np.zeros(0, dtype=np.float32), KOKORO_SAMPLE_RATE

        parts: list[np.ndarray] = []
        sr_out = KOKORO_SAMPLE_RATE
        pause = np.zeros(int(KOKORO_SAMPLE_RATE * 0.12), dtype=np.float32)

        for idx, chunk in enumerate(chunks):
            with self._model_lock:
                samples, sr = self._kokoro.create(
                    chunk,
                    voice=spec.voice_id,
                    speed=clamped_speed,
                    lang=spec.lang,
                )
            sr_out = int(sr)
            parts.append(np.asarray(samples, dtype=np.float32).reshape(-1))
            if idx + 1 < len(chunks):
                parts.append(pause)

        combined = np.concatenate(parts) if parts else np.zeros(0, dtype=np.float32)
        return normalize_audio(combined), sr_out

    def speak(
        self,
        text: str,
        voice_id: str = "af_heart",
        speed: float = 1.0,
        on_start: Optional[Callable[[], None]] = None,
        on_finish: Optional[Callable[[bool], None]] = None,
    ) -> None:
        """Speak text asynchronously sentence-by-sentence with instant stop/barge-in."""
        chunks = split_sentences(text)
        if not chunks:
            if on_finish:
                on_finish(False)
            return

        self.stop()
        with self._play_lock:
            self._cancel_event.clear()
            self._play_gen += 1
            gen = self._play_gen
            worker = threading.Thread(
                target=self._speak_worker,
                args=(gen, chunks, voice_id, speed, on_start, on_finish),
                name="nue-kokoro-tts",
                daemon=True,
            )
            self._play_thread = worker
            worker.start()

    def preview_voice(
        self,
        voice_id: str,
        speed: float = 1.0,
        on_start: Optional[Callable[[], None]] = None,
        on_finish: Optional[Callable[[bool], None]] = None,
    ) -> None:
        """Synthesize and play a short neutral offline preview for the chosen voice."""
        spec = get_voice_spec(voice_id)
        sample_line = f"Hi, I'm {spec.label}, your offline Nue voice."
        self.speak(sample_line, voice_id=spec.voice_id, speed=speed, on_start=on_start, on_finish=on_finish)

    def stop(self) -> None:
        """Immediately halt active speech playback (barge-in or Stop button)."""
        with self._play_lock:
            self._cancel_event.set()
            self._play_gen += 1
            thread = self._play_thread
        if self.barge_in_guard is not None:
            self.barge_in_guard.set_tts_active(False, 0.0)
        if thread is not None and thread.is_alive() and thread is not threading.current_thread():
            thread.join(timeout=0.35)

    def _speak_worker(
        self,
        gen: int,
        chunks: list[str],
        voice_id: str,
        speed: float,
        on_start: Optional[Callable[[], None]],
        on_finish: Optional[Callable[[bool], None]],
    ) -> None:
        cancelled = False
        started = False
        try:
            import sounddevice as sd

            self.ensure_loaded()
            spec = get_voice_spec(voice_id)
            clamped_speed = max(0.5, min(2.0, float(speed)))

            import queue

            audio_q: "queue.Queue[Optional[np.ndarray]]" = queue.Queue(maxsize=3)

            def _producer() -> None:
                try:
                    for chunk in chunks:
                        if self._is_cancelled(gen):
                            break
                        with self._model_lock:
                            raw, _ = self._kokoro.create(
                                chunk,
                                voice=spec.voice_id,
                                speed=clamped_speed,
                                lang=spec.lang,
                            )
                        audio = normalize_audio(raw)
                        if audio.size == 0:
                            continue
                        while not self._is_cancelled(gen):
                            try:
                                audio_q.put(audio, timeout=0.05)
                                break
                            except queue.Full:
                                continue
                except Exception:
                    pass
                finally:
                    try:
                        audio_q.put(None, timeout=0.2)
                    except Exception:
                        pass

            prod_thread = threading.Thread(target=_producer, name="nue-kokoro-synth", daemon=True)
            prod_thread.start()

            with sd.OutputStream(
                samplerate=KOKORO_SAMPLE_RATE,
                channels=1,
                dtype="float32",
                blocksize=480,  # 20 ms chunks at 24 kHz for <40 ms stop latency
            ) as stream:
                while True:
                    if self._is_cancelled(gen):
                        cancelled = True
                        break
                    try:
                        audio = audio_q.get(timeout=0.05)
                    except queue.Empty:
                        continue
                    if audio is None:
                        break

                    if not started:
                        started = True
                        if on_start:
                            try:
                                on_start()
                            except Exception:
                                pass

                    # Stream in 20 ms blocks so stop() / barge-in interrupts within <40 ms
                    block = 480
                    for i in range(0, audio.size, block):
                        if self._is_cancelled(gen):
                            cancelled = True
                            break
                        seg = audio[i : i + block]
                        rms = float(np.sqrt(np.mean(np.square(seg, dtype=np.float64))))
                        if self.barge_in_guard is not None:
                            self.barge_in_guard.set_tts_active(True, reference_rms=rms)
                        stream.write(seg.reshape(-1, 1))
                    if cancelled:
                        break
        except Exception:
            cancelled = True
        finally:
            if self.barge_in_guard is not None:
                self.barge_in_guard.set_tts_active(False, 0.0)
            if on_finish:
                try:
                    on_finish(cancelled)
                except Exception:
                    pass

    def _is_cancelled(self, gen: int) -> bool:
        return self._cancel_event.is_set() or gen != self._play_gen
