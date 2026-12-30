"""Resident pre-warmed Kokoro-82M studio-quality offline TTS server for Nue.

Listens strictly on 127.0.0.1:48099 (loopback-only), prefers full FP32
`kokoro-v1.0.onnx` (crisp, artifact-free Male British `bm_daniel`) with
automatic fallback to `kokoro-v1.0.int8.onnx`, and provides:

1. `POST /speak` — Immediately narrates 100% of a FULL response out loud via
   pipelined sentence-by-sentence synthesis + `sounddevice` playback at a
   natural ~160 WPM reading flow (`speed=1.06`), starting Sentence 1 in ~1s
   while preparing subsequent sentences in parallel. Instant barge-in cancel
   whenever a new `/speak` or `/stop` arrives.
2. `POST /stop` — Immediately halts any active playback.
3. `POST /synthesize` — Returns full RIFF WAV bytes (used by `nue_tts.exe` /
   `/v1/tts` previews).
4. `GET /health` — Health & active voice/model metadata.
"""

from __future__ import annotations

import ctypes
import io
import json
import logging
from logging.handlers import RotatingFileHandler
import os
import queue
import re
import sys
import threading
import time
import urllib.request
import wave
from collections import OrderedDict
from http import HTTPStatus
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import urlparse

# Force CPUExecutionProvider before importing onnxruntime / kokoro_onnx to avoid
# Intel DirectML ConvTranspose failure (80070057).
os.environ["ONNX_PROVIDER"] = "CPUExecutionProvider"

import numpy as np
import onnxruntime as ort
import sounddevice as sd
from kokoro_onnx import Kokoro

HOST = "127.0.0.1"
PORT = int(os.environ.get("NUE_KOKORO_PORT", "48099"))
SAMPLE_RATE = 24000
# `bm_fable` is Kokoro-82M's unmistakable warm, expressive Male British narrator
# (distinctly neural/cinematic — sounds nothing like Microsoft SAPI voices).
DEFAULT_VOICE = "bm_fable"
# Calibrated from live multi-sentence WPM logs to deliver crisp 150-160 WPM on bm_fable.
DEFAULT_SPEED = float(os.environ.get("NUE_TTS_SPEED", "1.18"))
MAX_CACHE_ITEMS = 64
ENV_FILE = Path(os.environ.get("LOCALAPPDATA", str(Path.home()))) / "Nue App" / "config" / ".env"
CLIENT_LOG_FILE = Path(os.environ.get("LOCALAPPDATA", str(Path.home()))) / "Nue App" / "logs" / "client.log"


def read_configured_voice_and_speed() -> tuple[str, float]:
    """Read live voice/speed overrides from `%LOCALAPPDATA%\\Nue App\\config\\.env`
    so voice/speed changes take effect immediately without recompiling Rust."""
    voice = os.environ.get("NEXUS_TTS_VOICE", "").strip() or DEFAULT_VOICE
    speed = DEFAULT_SPEED
    try:
        if ENV_FILE.is_file():
            for raw in ENV_FILE.read_text(encoding="utf-8", errors="ignore").splitlines():
                line = raw.strip()
                if not line or line.startswith("#") or "=" not in line:
                    continue
                k, v = line.split("=", 1)
                k = k.strip()
                v = v.strip().strip('"').strip("'")
                if k == "NEXUS_TTS_VOICE" and v:
                    voice = v
                elif k == "NEXUS_TTS_SPEED" and v:
                    try:
                        speed = float(v)
                    except ValueError:
                        pass
    except Exception:
        pass
    return voice, speed

LOG_DIR = Path(os.environ.get("LOCALAPPDATA", str(Path.home()))) / "Nue App" / "logs"
LOG_FILE = LOG_DIR / "tts_server.log"

_log_handlers: list[logging.Handler] = [logging.StreamHandler(sys.stderr)]
try:
    LOG_DIR.mkdir(parents=True, exist_ok=True)
    _log_handlers.insert(
        0,
        RotatingFileHandler(LOG_FILE, maxBytes=1_000_000, backupCount=2, encoding="utf-8"),
    )
except OSError:
    pass

logging.basicConfig(
    level=logging.INFO,
    format="%(asctime)s [kokoro_tts] %(message)s",
    datefmt="%Y-%m-%d %H:%M:%S",
    handlers=_log_handlers,
)
log = logging.getLogger("kokoro_tts")

BRITISH_VOICES = {
    "bm_daniel", "bm_george", "bm_fable", "bm_lewis",
    "bf_emma", "bf_isabella", "bf_alice", "bf_lily",
}


def resolve_kokoro_paths() -> tuple[Path, Path, str]:
    here = Path(__file__).resolve().parent
    app_root = here.parent
    candidates = [
        app_root / "Nue" / "runtime" / "speech" / "kokoro",
        here / "kokoro",
        Path(os.environ.get("LOCALAPPDATA", "")) / "Nue App" / "kokoro",
    ]
    # Strongly prefer full FP32 kokoro-v1.0.onnx for studio clarity (zero int8 hiss).
    for d in candidates:
        v = d / "voices-v1.0.bin"
        fp32 = d / "kokoro-v1.0.onnx"
        if fp32.is_file() and fp32.stat().st_size > 250_000_000 and v.is_file():
            return fp32, v, "fp32"
    for d in candidates:
        v = d / "voices-v1.0.bin"
        int8 = d / "kokoro-v1.0.int8.onnx"
        if int8.is_file() and v.is_file():
            return int8, v, "int8"
    raise FileNotFoundError(
        "Kokoro-82M weights not found (expected Nue/runtime/speech/kokoro/kokoro-v1.0.onnx or kokoro-v1.0.int8.onnx and voices-v1.0.bin)"
    )


def clean_text_for_speech(text: str) -> str:
    if not text:
        return ""
    s = str(text)
    s = re.sub(r"```[\s\S]*?```", " ", s)
    s = re.sub(r"\[([^\]]+)\]\((?:https?://|file://|mailto:)[^)]+\)", r"\1", s)
    s = re.sub(r"https?://(?:www\.)?([A-Za-z0-9.-]+)(?:/\S*)?", r"\1", s)
    s = re.sub(r"`([^`]+)`", r"\1", s)
    s = re.sub(r"(?m)^\s{0,3}#{1,6}\s+", "", s)
    s = re.sub(r"(?m)^\s*>\s?", "", s)
    s = re.sub(r"(?m)^\s*[-*•]\s+", "", s)
    s = re.sub(r"\*\*([^*]+)\*\*", r"\1", s)
    s = re.sub(r"__([^_]+)__", r"\1", s)
    s = re.sub(r"(?<!\w)\*([^*]+)\*(?!\w)", r"\1", s)
    s = re.sub(r"(?<!\w)_([^_]+)_(?!\w)", r"\1", s)
    s = re.sub(r"~~([^~]+)~~", r"\1", s)
    # Turn em-dashes and slashes into natural spoken pauses
    s = s.replace("—", ", ").replace("–", ", ")
    s = re.sub(r"\r\n|\r", "\n", s)
    s = re.sub(r"\n{2,}", ". ", s)
    s = re.sub(r"\n", ". ", s)
    s = re.sub(r"\s+", " ", s).strip()
    return s


def split_streaming_chunks(text: str, first_max: int = 55, next_max: int = 220) -> list[str]:
    """Split text into natural sentence chunks: short first chunk (~2s latency)
    for instant start, smooth medium chunks thereafter for gap-free pipelined cadence."""
    cleaned = clean_text_for_speech(text)
    if not cleaned:
        return []
    raw_sents = re.split(r"(?<=[.!?])\s+", cleaned)
    chunks: list[str] = []

    def push_bounded(sent: str, limit: int) -> None:
        sent = sent.strip()
        if not sent:
            return
        if len(sent) <= limit:
            chunks.append(sent)
            return
        parts = re.split(r"(?<=[,;:])\s+", sent)
        buf = ""
        for p in parts:
            if not buf:
                buf = p
            elif len(buf) + 1 + len(p) <= limit:
                buf = f"{buf} {p}"
            else:
                chunks.append(buf)
                buf = p
        while len(buf) > limit:
            cut = buf.rfind(" ", 0, limit)
            if cut <= 0:
                cut = limit
            chunks.append(buf[:cut].strip())
            buf = buf[cut:].strip()
        if buf:
            chunks.append(buf)

    for sent in raw_sents:
        limit = first_max if not chunks else next_max
        push_bounded(sent, limit)

    # Merge very tiny trailing fragments (< 25 chars) into the preceding chunk for smoother prosody.
    merged: list[str] = []
    for c in chunks:
        if merged and len(c) < 25 and len(merged[-1]) + 1 + len(c) <= next_max + 40:
            merged[-1] = f"{merged[-1]} {c}"
        else:
            merged.append(c)
    return merged


def polish_audio_chunk(samples: np.ndarray, sample_rate: int = SAMPLE_RATE, target_rms: float = 0.14) -> np.ndarray:
    """Gentle studio loudness leveling + 12ms cosine edge fade (zero pops/clipping)."""
    arr = np.asarray(samples, dtype=np.float32).reshape(-1)
    if arr.size == 0:
        return arr
    if not np.all(np.isfinite(arr)):
        arr = np.nan_to_num(arr, nan=0.0, posinf=0.0, neginf=0.0)
    # Trim leading/trailing dead silence above -52 dB for natural inter-sentence flow
    nz = np.where(np.abs(arr) > 0.0025)[0]
    if nz.size > 0:
        pad = int(sample_rate * 0.025)
        start = max(0, int(nz[0]) - pad)
        end = min(arr.size, int(nz[-1]) + pad)
        arr = arr[start:end]
    rms = float(np.sqrt(np.mean(arr * arr))) if arr.size else 0.0
    peak = float(np.max(np.abs(arr))) if arr.size else 0.0
    if rms > 1e-5 and peak > 1e-5:
        gain = min(target_rms / rms, 0.88 / peak, 2.2)
        arr = arr * gain
    # Smooth soft limiter (tanh) prevents any harsh digital clipping
    arr = np.tanh(arr * 1.05) / np.tanh(1.05)
    fade = min(int(sample_rate * 0.012), arr.size // 4)
    if fade > 4:
        ramp = 0.5 * (1.0 - np.cos(np.linspace(0.0, np.pi, fade, dtype=np.float32)))
        arr = arr.copy()
        arr[:fade] *= ramp
        arr[-fade:] *= ramp[::-1]
    return np.ascontiguousarray(arr, dtype=np.float32)


def encode_wav(samples: np.ndarray, sample_rate: int = SAMPLE_RATE) -> bytes:
    pcm = (np.clip(samples, -0.99, 0.99) * 32767.0).astype("<i2").tobytes()
    buf = io.BytesIO()
    with wave.open(buf, "wb") as wf:
        wf.setnchannels(1)
        wf.setsampwidth(2)
        wf.setframerate(sample_rate)
        wf.writeframes(pcm)
    return buf.getvalue()


class KokoroService:
    """Low-RAM, studio-quality Kokoro-82M FP32 service.

    * Lazy-loads ONNX weights on first `/speak` or `/synthesize` so opening the
      app consumes ~0 MB TTS RAM while idle.
    * Disables ONNX Runtime's CPU memory arena & mem pattern so peak RAM stays
      compact without slowing down synthesis (`RTF ~0.72x` on 12th-gen i3).
    * Automatically unloads the ONNX session after 180s (3 min) of silence and
      trims the Windows working set so memory is immediately returned to the OS.
    """

    IDLE_UNLOAD_SECONDS = 900.0

    def __init__(self) -> None:
        self._synth_lock = threading.Lock()
        self._play_lock = threading.Lock()
        self._model_lock = threading.Lock()
        self._cache_lock = threading.Lock()
        self._generation = 0
        self._cancel_event = threading.Event()
        self._cache: OrderedDict[tuple[str, str, float], bytes] = OrderedDict()
        self._kokoro: Kokoro | None = None
        self._vad_sess: ort.InferenceSession | None = None
        self._available_voices: set[str] = set()
        self._last_used = 0.0

        self._model_path, self._voices_path, self.precision = resolve_kokoro_paths()
        self._load_silero_vad()
        log.info(
            "Kokoro-82M (%s) ready (default=%s, speed=%.2f, idle_unload=%ds) — pre-warming in background",
            self.precision,
            DEFAULT_VOICE,
            DEFAULT_SPEED,
            int(self.IDLE_UNLOAD_SECONDS),
        )
        threading.Thread(target=self._prewarm_async, daemon=True).start()
        threading.Thread(target=self._idle_reaper_loop, daemon=True).start()

    def _load_silero_vad(self) -> None:
        try:
            vad_path = Path(__file__).resolve().parent.parent / "Nue" / "runtime" / "models" / "silero_vad.onnx"
            if vad_path.is_file():
                so = ort.SessionOptions()
                so.intra_op_num_threads = 1
                so.inter_op_num_threads = 1
                self._vad_sess = ort.InferenceSession(str(vad_path), sess_options=so, providers=["CPUExecutionProvider"])
                log.info("Silero VAD barge-in guard loaded (%s)", vad_path.name)
        except Exception as exc:
            log.warning("Silero VAD barge-in unavailable: %s", exc)
            self._vad_sess = None

    def _run_barge_in_guard(self, gen: int, cancel_ev: threading.Event) -> None:
        """Instantly cut off Kokoro playback (<50 ms) the moment the user presses PTT,
        triggers wake/recording in Nue, or starts speaking out loud into the microphone."""
        user32 = ctypes.windll.user32 if sys.platform == "win32" else None
        log_pos = 0
        try:
            if CLIENT_LOG_FILE.is_file():
                log_pos = CLIENT_LOG_FILE.stat().st_size
        except Exception:
            log_pos = 0

        # Shared WASAPI mic stream + Silero VAD for hands-free voice barge-in
        mic_q: queue.Queue[np.ndarray] = queue.Queue(maxsize=16)
        mic_stream = None
        if self._vad_sess is not None:
            def _mic_cb(indata, frames, time_info, status):
                if cancel_ev.is_set():
                    return
                try:
                    mic_q.put_nowait(indata[:, 0].copy())
                except queue.Full:
                    pass
            try:
                mic_stream = sd.InputStream(
                    samplerate=16000,
                    channels=1,
                    dtype="float32",
                    blocksize=512,
                    callback=_mic_cb,
                )
                mic_stream.start()
            except Exception:
                mic_stream = None

        vad_state = np.zeros((2, 1, 128), dtype=np.float32)
        vad_sr = np.array(16000, dtype=np.int64)
        speech_streak = 0
        started_at = time.monotonic()

        try:
            while not cancel_ev.is_set() and self._generation == gen:
                # 1. Instant Right-Ctrl (0xA3) / Right-Alt (0xA5) PTT/Dictate key check
                if user32 is not None:
                    if (user32.GetAsyncKeyState(0xA3) & 0x8000) or (user32.GetAsyncKeyState(0xA5) & 0x8000):
                        log.info("barge-in: PTT/Dictate key pressed -> cutting off Kokoro immediately")
                        self.stop_speaking()
                        return

                # 2. Instant Nue client.log check (wake hit / recording started / ptt press)
                try:
                    if CLIENT_LOG_FILE.is_file():
                        sz = CLIENT_LOG_FILE.stat().st_size
                        if sz > log_pos:
                            with CLIENT_LOG_FILE.open("r", encoding="utf-8", errors="ignore") as fh:
                                fh.seek(log_pos)
                                delta = fh.read(sz - log_pos)
                            log_pos = sz
                            low = delta.lower()
                            if any(tok in low for tok in ("recording started", "ptt press", "capture.start", "timing wake status=hit")):
                                log.info("barge-in: Nue started listening -> cutting off Kokoro immediately")
                                self.stop_speaking()
                                return
                        elif sz < log_pos:
                            log_pos = sz
                except Exception:
                    pass

                # 3. Live near-field voice speech barge-in via Silero VAD (after 350ms playback settle)
                if mic_stream is not None and self._vad_sess is not None:
                    while True:
                        try:
                            frame = mic_q.get_nowait()
                        except queue.Empty:
                            break
                        if (time.monotonic() - started_at) < 0.35:
                            continue
                        rms = float(np.sqrt(np.mean(frame * frame)))
                        if rms < 0.024:
                            speech_streak = 0
                            continue
                        try:
                            out = self._vad_sess.run(
                                None,
                                {
                                    "input": frame.reshape(1, -1).astype(np.float32),
                                    "state": vad_state,
                                    "sr": vad_sr,
                                },
                            )
                            prob = float(np.asarray(out[0]).reshape(-1)[0])
                            vad_state = out[1]
                            if prob >= 0.78:
                                speech_streak += 1
                                if speech_streak >= 3:
                                    log.info("barge-in: user voice detected (rms=%.3f vad=%.2f) -> cutting off Kokoro immediately", rms, prob)
                                    self.stop_speaking()
                                    return
                            else:
                                speech_streak = 0
                        except Exception:
                            speech_streak = 0

                time.sleep(0.020)
        finally:
            if mic_stream is not None:
                try:
                    mic_stream.stop()
                    mic_stream.close()
                except Exception:
                    pass

    def _prewarm_async(self) -> None:
        try:
            t0 = time.perf_counter()
            self._synth_one("Ready.", DEFAULT_VOICE, DEFAULT_SPEED, self._lang_for(DEFAULT_VOICE))
            log.info("Kokoro-82M (%s) background pre-warm complete in %.2fs", self.precision, time.perf_counter() - t0)
        except Exception as exc:
            log.warning("Kokoro pre-warm skipped: %s", exc)

    def _trim_os_memory(self) -> None:
        try:
            import gc
            gc.collect()
            if sys.platform == "win32":
                h = ctypes.windll.kernel32.GetCurrentProcess()
                ctypes.windll.psapi.EmptyWorkingSet(h)
        except Exception:
            pass

    def _ensure_loaded(self) -> Kokoro:
        with self._model_lock:
            self._last_used = time.monotonic()
            if self._kokoro is not None:
                return self._kokoro
            t0 = time.perf_counter()
            sess_opts = ort.SessionOptions()
            cpu_count = os.cpu_count() or 4
            sess_opts.intra_op_num_threads = max(2, min(4, cpu_count))
            sess_opts.inter_op_num_threads = 1
            sess_opts.execution_mode = ort.ExecutionMode.ORT_SEQUENTIAL
            sess_opts.graph_optimization_level = ort.GraphOptimizationLevel.ORT_ENABLE_ALL
            # High-speed AVX2 CPU tuning: keep CPU memory arena + mem pattern + spinning ON
            # (disabling them slows CPU synthesis 3-5x on Intel 12th-gen!).
            sess_opts.enable_cpu_mem_arena = True
            sess_opts.enable_mem_pattern = True
            try:
                sess_opts.add_session_config_entry("session.intra_op.allow_spinning", "1")
            except Exception:
                pass

            session = ort.InferenceSession(
                str(self._model_path),
                sess_options=sess_opts,
                providers=["CPUExecutionProvider"],
            )
            self._kokoro = Kokoro.from_session(session, str(self._voices_path))
            self._available_voices = set(self._kokoro.get_voices())
            self._last_used = time.monotonic()
            log.info(
                "Kokoro-82M (%s) loaded on-demand in %.2fs (threads=%d, voices=%d, default=%s)",
                self.precision,
                time.perf_counter() - t0,
                sess_opts.intra_op_num_threads,
                len(self._available_voices),
                DEFAULT_VOICE,
            )
            return self._kokoro

    def _idle_reaper_loop(self) -> None:
        while True:
            time.sleep(20.0)
            with self._model_lock:
                if self._kokoro is not None and (time.monotonic() - self._last_used) >= self.IDLE_UNLOAD_SECONDS:
                    if not self._synth_lock.locked():
                        self._kokoro = None
                        with self._cache_lock:
                            self._cache.clear()
                        log.info("Kokoro-82M unloaded after idle timeout to free RAM")
                        self._trim_os_memory()

    def _resolve_voice(self, requested: str) -> str:
        v = (requested or "").strip().lower()
        if v.startswith("kokoro:"):
            v = v[len("kokoro:"):]
        if not self._available_voices:
            return v or DEFAULT_VOICE
        if v in self._available_voices:
            return v
        for fallback in ("bm_fable", "bm_lewis", "bm_daniel", "bm_george"):
            if fallback in self._available_voices:
                return fallback
        return next(iter(self._available_voices))

    def _lang_for(self, voice: str) -> str:
        if voice in BRITISH_VOICES or voice.startswith(("bm_", "bf_")):
            return "en-gb"
        return "en-us"

    def _synth_one(self, chunk: str, voice: str, speed: float, lang: str) -> tuple[np.ndarray, int]:
        with self._synth_lock:
            kokoro = self._ensure_loaded()
            resolved = self._resolve_voice(voice)
            samples, sr = kokoro.create(chunk, voice=resolved, speed=speed, lang=lang)
            self._last_used = time.monotonic()
        if samples is None or len(samples) == 0:
            return np.zeros(0, dtype=np.float32), SAMPLE_RATE
        return polish_audio_chunk(samples, sr), sr

    def stop_speaking(self) -> None:
        with self._play_lock:
            self._generation += 1
            self._cancel_event.set()
        try:
            sd.stop()
        except Exception:
            pass

    def speak_async(self, text: str, voice: str = DEFAULT_VOICE, speed: float = DEFAULT_SPEED) -> dict:
        chunks = split_streaming_chunks(text)
        if not chunks:
            return {"ok": True, "chunks": 0}
        resolved_voice = self._resolve_voice(voice)
        try:
            spd = max(0.80, min(1.35, float(speed)))
        except Exception:
            spd = DEFAULT_SPEED
        lang = self._lang_for(resolved_voice)

        with self._play_lock:
            self._generation += 1
            gen = self._generation
            self._cancel_event.set()
            cancel_ev = threading.Event()
            self._cancel_event = cancel_ev
        try:
            sd.stop()
        except Exception:
            pass

        log.info(
            "speak queued: %d chars in %d chunk(s) (voice=%s, speed=%.2f, %s)",
            sum(len(c) for c in chunks),
            len(chunks),
            resolved_voice,
            spd,
            self.precision,
        )
        threading.Thread(
            target=self._run_streaming_playback,
            args=(gen, cancel_ev, chunks, resolved_voice, spd, lang),
            daemon=True,
        ).start()
        return {
            "ok": True,
            "chunks": len(chunks),
            "voice": resolved_voice,
            "speed": spd,
            "precision": self.precision,
        }

    def _run_streaming_playback(
        self,
        gen: int,
        cancel_ev: threading.Event,
        chunks: list[str],
        voice: str,
        speed: float,
        lang: str,
    ) -> None:
        audio_q: queue.Queue[tuple[np.ndarray, int] | None] = queue.Queue(maxsize=3)
        t_start = time.perf_counter()
        total_words = sum(len(c.split()) for c in chunks)
        total_audio_secs = 0.0

        def producer() -> None:
            try:
                for idx, chunk in enumerate(chunks):
                    if cancel_ev.is_set() or self._generation != gen:
                        break
                    t0 = time.perf_counter()
                    arr, sr = self._synth_one(chunk, voice, speed, lang)
                    if cancel_ev.is_set() or self._generation != gen:
                        break
                    if arr.size > 0:
                        if idx == 0:
                            log.info(
                                "speak first chunk ready in %.2fs (%d chars, voice=%s, speed=%.2f, %s)",
                                time.perf_counter() - t0,
                                len(chunk),
                                voice,
                                speed,
                                self.precision,
                            )
                        while not cancel_ev.is_set() and self._generation == gen:
                            try:
                                audio_q.put((arr, sr), timeout=0.1)
                                break
                            except queue.Full:
                                continue
            except Exception as exc:
                log.error("speak producer error: %s", exc)
            finally:
                try:
                    audio_q.put_nowait(None)
                except queue.Full:
                    pass

        prod_thread = threading.Thread(target=producer, daemon=True)
        prod_thread.start()
        guard_thread = threading.Thread(target=self._run_barge_in_guard, args=(gen, cancel_ev), daemon=True)
        guard_thread.start()

        stream: sd.OutputStream | None = None
        current_sr = SAMPLE_RATE
        try:
            pause_samples = np.zeros(int(SAMPLE_RATE * 0.040), dtype=np.float32)
            played_any = False
            while not cancel_ev.is_set() and self._generation == gen:
                try:
                    item = audio_q.get(timeout=0.05)
                except queue.Empty:
                    if not prod_thread.is_alive():
                        break
                    continue
                if item is None:
                    break
                arr, sr = item
                if cancel_ev.is_set() or self._generation != gen:
                    break
                if stream is None or sr != current_sr:
                    if stream is not None:
                        stream.stop()
                        stream.close()
                    current_sr = sr
                    pause_samples = np.zeros(int(sr * 0.040), dtype=np.float32)
                    stream = sd.OutputStream(
                        samplerate=sr,
                        channels=1,
                        dtype="float32",
                        blocksize=512,
                    )
                    stream.start()
                if played_any:
                    stream.write(pause_samples.reshape(-1, 1))
                # Write in ~25ms slices so barge-in cuts off audio immediately (<30ms!).
                step = max(256, int(sr * 0.025))
                for off in range(0, arr.size, step):
                    if cancel_ev.is_set() or self._generation != gen:
                        break
                    chunk_slice = arr[off:off + step]
                    stream.write(chunk_slice.reshape(-1, 1))
                total_audio_secs += arr.size / float(sr)
                played_any = True
        except Exception as exc:
            log.error("speak playback error: %s", exc)
        finally:
            if stream is not None:
                try:
                    if cancel_ev.is_set() or self._generation != gen:
                        stream.abort()
                    else:
                        stream.stop()
                    stream.close()
                except Exception:
                    pass
            if total_audio_secs > 0.2 and not cancel_ev.is_set():
                wpm = (total_words / total_audio_secs) * 60.0
                log.info(
                    "speak finished %d words in %.2fs audio (~%.0f WPM, wall=%.2fs, voice=%s)",
                    total_words,
                    total_audio_secs,
                    wpm,
                    time.perf_counter() - t_start,
                    voice,
                )

    def synthesize(self, text: str, voice: str = DEFAULT_VOICE, speed: float = DEFAULT_SPEED) -> bytes:
        resolved_voice = self._resolve_voice(voice)
        try:
            spd = max(0.80, min(1.35, float(speed)))
        except Exception:
            spd = DEFAULT_SPEED

        chunks = split_streaming_chunks(text)
        if not chunks:
            return encode_wav(np.zeros(2400, dtype=np.float32))

        cache_key = (" ".join(chunks), resolved_voice, round(spd, 2))
        with self._cache_lock:
            cached = self._cache.get(cache_key)
            if cached is not None:
                self._cache.move_to_end(cache_key)
        if cached is not None:
            log.info("cache hit (%d chars, %d bytes)", len(cache_key[0]), len(cached))
            return cached

        t0 = time.perf_counter()
        lang = self._lang_for(resolved_voice)
        gap = np.zeros(int(SAMPLE_RATE * 0.08), dtype=np.float32)
        parts: list[np.ndarray] = []
        sr = SAMPLE_RATE
        for chunk in chunks:
            arr, sr = self._synth_one(chunk, resolved_voice, spd, lang)
            if arr.size > 0:
                parts.append(arr)
                parts.append(gap)
        if not parts:
            wav = encode_wav(np.zeros(2400, dtype=np.float32), sr)
        else:
            merged = np.concatenate(parts[:-1]) if len(parts) > 1 else parts[0]
            wav = encode_wav(merged, sr)
        dt = time.perf_counter() - t0
        log.info(
            "synthesized %d chars in %.2fs (%d bytes, voice=%s, speed=%.2f, %s)",
            len(cache_key[0]),
            dt,
            len(wav),
            resolved_voice,
            spd,
            self.precision,
        )
        with self._cache_lock:
            self._cache[cache_key] = wav
            while len(self._cache) > MAX_CACHE_ITEMS:
                self._cache.popitem(last=False)
        return wav


SERVICE: KokoroService | None = None

_LOOPBACK_HOSTS = frozenset({"127.0.0.1", "localhost", "::1"})


def _is_loopback_host(host_header: str) -> bool:
    if not host_header:
        return True
    raw = host_header.strip()
    try:
        parsed = urlparse(f"http://{raw}")
        hostname = (parsed.hostname or "").lower()
        return hostname in _LOOPBACK_HOSTS
    except Exception:
        return False


def _is_allowed_origin(origin_header: str) -> bool:
    if not origin_header:
        return True
    raw = origin_header.strip()
    if raw.lower() == "null":
        return False
    try:
        parsed = urlparse(raw)
        if parsed.scheme not in ("http", "https"):
            return False
        hostname = (parsed.hostname or "").lower()
        return hostname in _LOOPBACK_HOSTS
    except Exception:
        return False


def _probe_existing_health(host: str, port: int, timeout: float = 0.6) -> bool:
    """Probe loopback /health directly (bypassing HTTP_PROXY) to detect an already-running instance."""
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    try:
        with opener.open(f"http://{host}:{port}/health", timeout=timeout) as resp:
            if resp.status != 200:
                return False
            data = json.loads(resp.read(4096).decode("utf-8", errors="replace"))
            return isinstance(data, dict) and data.get("status") == "ok"
    except Exception:
        return False


class _ReuseThreadingHTTPServer(ThreadingHTTPServer):
    allow_reuse_address = True
    daemon_threads = True


class Handler(BaseHTTPRequestHandler):
    def log_message(self, fmt: str, *args) -> None:
        return

    def _validate_loopback_headers(self) -> bool:
        host = self.headers.get("Host", "")
        origin = self.headers.get("Origin", "")
        if not _is_loopback_host(host) or not _is_allowed_origin(origin):
            self._send(403, "application/json", b'{"error":"forbidden origin or host"}')
            return False
        return True

    def _send(self, status: int, ctype: str, body: bytes) -> None:
        # Coalesce status line, headers, and body into a SINGLE sendall() write.
        # On Windows 11 Build 26100/26200/26300 with BBR2 + loopbacklargemtu, a 2-write
        # (headers then body) passive loopback send collapses cwnd to 0 and stalls forever.
        try:
            try:
                phrase = HTTPStatus(status).phrase
            except ValueError:
                phrase = "OK"
            head = (
                f"HTTP/1.1 {status} {phrase}\r\n"
                f"Content-Type: {ctype}\r\n"
                f"Content-Length: {len(body)}\r\n"
                f"Connection: close\r\n"
                f"\r\n"
            ).encode("ascii")
            self.connection.sendall(head + body)
        except (ConnectionAbortedError, BrokenPipeError, ConnectionResetError, OSError):
            pass

    def do_GET(self) -> None:
        if not self._validate_loopback_headers():
            return
        if self.path.startswith("/health"):
            payload = json.dumps({
                "status": "ok",
                "engine": "kokoro-82m",
                "precision": SERVICE.precision if SERVICE else "loading",
                "default_voice": DEFAULT_VOICE,
                "default_speed": DEFAULT_SPEED,
            }).encode()
            self._send(200, "application/json", payload)
            return
        self._send(404, "application/json", b'{"error":"not found"}')

    def do_POST(self) -> None:
        if not self._validate_loopback_headers():
            return
        assert SERVICE is not None
        if self.path.startswith("/stop"):
            SERVICE.stop_speaking()
            self._send(200, "application/json", b'{"ok":true}')
            return

        if not (self.path.startswith("/synthesize") or self.path.startswith("/speak")):
            self._send(404, "application/json", b'{"error":"not found"}')
            return

        try:
            length = int(self.headers.get("Content-Length", "0"))
        except ValueError:
            length = 0
        if length <= 0 or length > 512 * 1024:
            self._send(400, "application/json", b'{"error":"invalid body length"}')
            return
        raw = self.rfile.read(length)
        ctype = (self.headers.get("Content-Type") or "").lower()
        cfg_voice, cfg_speed = read_configured_voice_and_speed()
        voice = cfg_voice
        speed = cfg_speed
        if "json" in ctype:
            try:
                data = json.loads(raw.decode("utf-8", errors="replace"))
                text = str(data.get("text") or "")
                # Honour explicit non-default voice overrides only when caller passes
                # `force_voice: true`; otherwise always use the live configured voice/speed
                # from config/.env (bm_fable @ ~160 WPM).
                if data.get("force_voice"):
                    if data.get("voice"):
                        voice = str(data["voice"])
                    if data.get("speed") is not None:
                        speed = float(data["speed"])
            except Exception:
                self._send(400, "application/json", b'{"error":"bad json"}')
                return
        else:
            text = raw.decode("utf-8", errors="replace")

        try:
            if self.path.startswith("/speak"):
                info = SERVICE.speak_async(text, voice=voice, speed=speed)
                self._send(200, "application/json", json.dumps(info).encode())
            else:
                wav = SERVICE.synthesize(text, voice=voice, speed=speed)
                self._send(200, "audio/wav", wav)
        except Exception as exc:
            log.error("tts error: %s", exc)
            self._send(500, "application/json", b'{"error":"tts synthesis failed"}')


def main() -> None:
    global SERVICE
    if _probe_existing_health(HOST, PORT):
        log.info("TTS server already healthy on http://%s:%d — reusing existing instance", HOST, PORT)
        return
    try:
        server = _ReuseThreadingHTTPServer((HOST, PORT), Handler)
    except OSError as exc:
        if _probe_existing_health(HOST, PORT):
            log.info("TTS server already healthy on http://%s:%d — reusing existing instance", HOST, PORT)
            return
        log.error("Failed to bind TTS server on http://%s:%d: %s", HOST, PORT, exc)
        raise SystemExit(1) from exc
    log.info("starting kokoro_tts_server on http://%s:%d", HOST, PORT)
    SERVICE = KokoroService()
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        server.server_close()


if __name__ == "__main__":
    main()
