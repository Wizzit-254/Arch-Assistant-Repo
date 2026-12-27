"""Offline Parakeet TDT 0.6B v3 (int8 ONNX) speech-to-text engine for Nue.

Restores the user's preferred backup STT model (`istupakov/parakeet-tdt-0.6b-v3-onnx`
via `onnx_asr`) completely offline from `Nue\\runtime\\speech\\parakeet\\` with zero
network access, session generation guards, live partial status feedback, and the same
stutter/pause filtering & conservative vocab biasing pipeline.
"""

from __future__ import annotations

import os
import threading
import time
from pathlib import Path
from typing import Callable, Iterable, Optional

import numpy as np

from .audio_pipeline import TARGET_SAMPLE_RATE, resample_to_16k, to_mono_float32
from .config import RuntimePaths, resolve_runtime_paths
from .stt_moonshine import apply_vocab_hints, clean_stutters_and_punctuate


class ParakeetSTTEngine:
    """Thread-safe offline Parakeet TDT 0.6B v3 (int8) STT engine via `onnx_asr`."""

    MODEL_ID = "nemo-parakeet-tdt-0.6b-v3"

    def __init__(
        self,
        paths: Optional[RuntimePaths] = None,
        custom_vocab: Optional[Iterable[str]] = None,
    ) -> None:
        self.paths = paths or resolve_runtime_paths()
        self.model_dir = self._resolve_model_dir()
        self._custom_vocab: list[str] = list(custom_vocab or [])
        self._lock = threading.RLock()
        self._model = None
        self._closed = False

        # Session state guarded by monotonic generation counter
        self._session_gen: int = 0
        self._cancelled_gen: int = -1
        self._audio_chunks: list[np.ndarray] = []
        self._on_partial: Optional[Callable[[str], None]] = None
        self._on_final: Optional[Callable[[str], None]] = None
        self._last_partial_emit: float = 0.0

    def _resolve_model_dir(self) -> Path:
        candidates: list[Path] = [
            self.paths.speech_dir / "parakeet",
            self.paths.nue_dir / "runtime" / "speech" / "parakeet",
        ]
        # Fallback to existing local HuggingFace cache snapshot if present
        hf_base = Path.home() / ".cache" / "huggingface" / "hub" / "models--istupakov--parakeet-tdt-0.6b-v3-onnx" / "snapshots"
        if hf_base.is_dir():
            for snap in sorted(hf_base.iterdir(), reverse=True):
                if (snap / "encoder-model.int8.onnx").is_file() and (snap / "decoder_joint-model.int8.onnx").is_file():
                    candidates.append(snap)
        for cand in candidates:
            if (cand / "encoder-model.int8.onnx").is_file() and (cand / "decoder_joint-model.int8.onnx").is_file():
                return cand
        return candidates[0]

    def set_custom_vocab(self, vocab: Optional[Iterable[str]]) -> None:
        with self._lock:
            self._custom_vocab = [str(v).strip() for v in (vocab or []) if str(v).strip()]

    def _ensure_loaded(self):
        with self._lock:
            if self._closed:
                raise RuntimeError("ParakeetSTTEngine has been closed.")
            if self._model is not None:
                return self._model
            if not (self.model_dir / "encoder-model.int8.onnx").is_file():
                raise FileNotFoundError(
                    f"Parakeet TDT 0.6B v3 ONNX model not found at {self.model_dir}"
                )
            # Enforce offline-only execution
            os.environ.setdefault("HF_HUB_OFFLINE", "1")
            os.environ.setdefault("TRANSFORMERS_OFFLINE", "1")
            import onnx_asr

            self._model = onnx_asr.load_model(
                self.MODEL_ID,
                path=str(self.model_dir),
                quantization="int8",
                providers=["CPUExecutionProvider"],
            )
            return self._model

    def warm_up_async(self) -> None:
        """Load Parakeet ONNX weights on a background thread so first utterance is fast."""
        def _load() -> None:
            try:
                self._ensure_loaded()
            except Exception:
                pass
        threading.Thread(target=_load, name="nue-parakeet-warmup", daemon=True).start()

    def transcribe_array(self, audio: np.ndarray, sample_rate: int = TARGET_SAMPLE_RATE) -> str:
        """Run a blocking offline Parakeet TDT 0.6B v3 transcription on a numpy waveform."""
        mono = to_mono_float32(audio)
        if mono.size == 0:
            return ""
        if sample_rate != TARGET_SAMPLE_RATE:
            mono = resample_to_16k(mono, sample_rate)
        if mono.size < int(TARGET_SAMPLE_RATE * 0.12):
            return ""

        model = self._ensure_loaded()
        with self._lock:
            raw = model.recognize(mono, sample_rate=TARGET_SAMPLE_RATE)
        text = str(raw or "").strip()
        if not text:
            return ""
        with self._lock:
            vocab = list(self._custom_vocab)
        return clean_stutters_and_punctuate(apply_vocab_hints(text, vocab), is_final=True)

    # ── Streaming-compatible session API (matches MoonshineSTTEngine) ──

    def start_session(
        self,
        on_partial: Optional[Callable[[str], None]] = None,
        on_final: Optional[Callable[[str], None]] = None,
    ) -> int:
        with self._lock:
            self._session_gen += 1
            gen = self._session_gen
            self._audio_chunks = []
            self._on_partial = on_partial
            self._on_final = on_final
            self._last_partial_emit = 0.0
            return gen

    def feed_audio(self, pcm: np.ndarray, session_gen: int) -> None:
        mono = to_mono_float32(pcm)
        if mono.size == 0:
            return
        cb = None
        total_sec = 0.0
        with self._lock:
            if self._closed or session_gen != self._session_gen or session_gen == self._cancelled_gen:
                return
            self._audio_chunks.append(mono.copy())
            now = time.monotonic()
            if self._on_partial and (now - self._last_partial_emit) >= 0.45:
                self._last_partial_emit = now
                cb = self._on_partial
                total_sec = sum(c.size for c in self._audio_chunks) / float(TARGET_SAMPLE_RATE)
        if cb is not None and total_sec >= 0.2:
            try:
                cb(f"Listening ({total_sec:.1f}s)...")
            except Exception:
                pass

    def finish_session(self, session_gen: int) -> None:
        with self._lock:
            if self._closed or session_gen != self._session_gen or session_gen == self._cancelled_gen:
                return
            chunks = list(self._audio_chunks)
            self._audio_chunks = []
            cb_final = self._on_final
            vocab = list(self._custom_vocab)

        if not chunks:
            return
        audio = np.concatenate(chunks)
        if audio.size < int(TARGET_SAMPLE_RATE * 0.15):
            return

        def _decode_worker() -> None:
            try:
                model = self._ensure_loaded()
                with self._lock:
                    if self._closed or session_gen == self._cancelled_gen or session_gen != self._session_gen:
                        return
                    raw = model.recognize(audio, sample_rate=TARGET_SAMPLE_RATE)
                text = str(raw or "").strip()
                if not text:
                    return
                cleaned = clean_stutters_and_punctuate(apply_vocab_hints(text, vocab), is_final=True)
                with self._lock:
                    if self._closed or session_gen == self._cancelled_gen:
                        return
                if cleaned and cb_final:
                    cb_final(cleaned)
            except Exception:
                pass

        threading.Thread(target=_decode_worker, name="nue-parakeet-decode", daemon=True).start()

    def cancel_session(self) -> None:
        with self._lock:
            self._cancelled_gen = self._session_gen
            self._audio_chunks = []
            self._on_partial = None
            self._on_final = None

    def close(self) -> None:
        with self._lock:
            self._closed = True
            self._cancelled_gen = self._session_gen
            self._audio_chunks = []
            self._on_partial = None
            self._on_final = None
            self._model = None
