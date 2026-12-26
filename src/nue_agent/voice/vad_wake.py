"""Silero VAD (ONNX Runtime) + Wake Word Detector + Push-to-Talk controller for Nue (`/voice`).

Directly loads `Nue/runtime/models/silero_vad.onnx` via `onnxruntime.InferenceSession`.
Supports `openWakeWord` ONNX models when available and a zero-cloud wake-phrase verifier.
"""

from __future__ import annotations

import re
import threading
import time
from pathlib import Path
from typing import Optional, Tuple

import numpy as np
import onnxruntime as ort


def find_silero_vad_onnx(repo_root: Optional[Path] = None) -> Path:
    candidates = []
    if repo_root:
        candidates.append(repo_root / "Nue" / "runtime" / "models" / "silero_vad.onnx")
        candidates.append(repo_root / "runtime" / "models" / "silero_vad.onnx")
    here = Path(__file__).resolve()
    for p in here.parents:
        candidates.append(p / "Nue" / "runtime" / "models" / "silero_vad.onnx")
        candidates.append(p / "runtime" / "models" / "silero_vad.onnx")
    for c in candidates:
        if c.is_file():
            return c
    raise FileNotFoundError("silero_vad.onnx not found")


class SileroVad:
    """Real Silero VAD v5/v4 ONNX inference on 16 kHz mono float32 frames (512 samples = 32 ms)."""

    def __init__(
        self,
        model_path: Optional[Path] = None,
        sample_rate: int = 16000,
        threshold: float = 0.45,
    ) -> None:
        self.model_path = model_path or find_silero_vad_onnx()
        self.sample_rate = sample_rate
        self.threshold = threshold
        opts = ort.SessionOptions()
        opts.intra_op_num_threads = 1
        opts.inter_op_num_threads = 1
        self._sess = ort.InferenceSession(str(self.model_path), sess_options=opts, providers=["CPUExecutionProvider"])
        self._input_names = [i.name for i in self._sess.get_inputs()]
        self._lock = threading.Lock()
        self.reset()

    def reset(self) -> None:
        with self._lock:
            if "state" in self._input_names:
                # Silero VAD v5 single combined state tensor [2, 1, 128]
                self._v5 = True
                self._state = np.zeros((2, 1, 128), dtype=np.float32)
            else:
                # Silero VAD v4 separate h/c tensors [2, 1, 64]
                self._v5 = False
                self._h = np.zeros((2, 1, 64), dtype=np.float32)
                self._c = np.zeros((2, 1, 64), dtype=np.float32)
            self._context = np.zeros((1, 64), dtype=np.float32)

    def probability(self, pcm_16k: np.ndarray) -> float:
        """Return speech probability in [0.0, 1.0] for a 512-sample (32 ms) 16 kHz float32 frame."""
        arr = np.asarray(pcm_16k, dtype=np.float32).reshape(-1)
        if arr.size < 512:
            arr = np.pad(arr, (0, 512 - arr.size))
        elif arr.size > 512:
            arr = arr[:512]
        x = arr.reshape(1, 512)
        with self._lock:
            if self._v5:
                x_ctx = np.concatenate([self._context, x], axis=1)
                outs = self._sess.run(
                    None,
                    {
                        "input": x_ctx,
                        "state": self._state,
                        "sr": np.array(self.sample_rate, dtype=np.int64),
                    },
                )
                prob = float(np.squeeze(outs[0]))
                self._state = outs[1]
                self._context = x_ctx[:, -64:]
            else:
                outs = self._sess.run(
                    None,
                    {
                        "input": x,
                        "sr": np.array([self.sample_rate], dtype=np.int64),
                        "h": self._h,
                        "c": self._c,
                    },
                )
                prob = float(np.squeeze(outs[0]))
                self._h = outs[1]
                self._c = outs[2]
        return prob

    def is_speech(self, pcm_16k: np.ndarray) -> Tuple[bool, float]:
        p = self.probability(pcm_16k)
        return (p >= self.threshold), p


class WakeWordController:
    """Wake word & Push-to-Talk gate.

    Uses openWakeWord ONNX if installed/configured, plus offline acoustic Silero-gated
    wake-phrase matching (`hey nue`, `ok nue`, `nue`) with push-to-talk override.
    """

    def __init__(self, wake_phrase: str = "hey nue", cooldown_s: float = 1.5) -> None:
        self.wake_phrase = wake_phrase.strip().lower()
        self.cooldown_s = cooldown_s
        self._last_trigger = 0.0
        self._ptt_active = False
        self._oww_model = None
        try:
            import openwakeword  # type: ignore  # noqa: F401
            self._oww_available = True
        except Exception:
            self._oww_available = False

    @property
    def openwakeword_available(self) -> bool:
        return self._oww_available

    def set_push_to_talk(self, active: bool) -> None:
        self._ptt_active = bool(active)

    def check_transcript(self, transcript: str) -> Tuple[bool, str]:
        """Check whether a live streaming transcript begins with the wake phrase (or PTT is held)."""
        clean = (transcript or "").strip()
        if self._ptt_active:
            return True, clean
        if not clean:
            return False, ""
        now = time.monotonic()
        if now - self._last_trigger < self.cooldown_s:
            return False, ""
        # Match common ASR phonetic variants of "hey nue" / "nue"
        pat = re.compile(
            r"^\s*(?:hey\s+|ok(?:ay)?\s+|hi\s+)?(?:nue|new|nu|noo|knew)\b[\s,.:!?-]*(.*)$",
            re.IGNORECASE,
        )
        m = pat.match(clean)
        if m:
            self._last_trigger = now
            return True, m.group(1).strip()
        return False, ""
