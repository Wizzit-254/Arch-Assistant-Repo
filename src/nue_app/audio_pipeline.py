"""Real-time audio capture, anti-aliased resampling, DSP, VAD, and AEC/Barge-In guard.

Raw microphone audio is kept strictly in bounded in-memory ring buffers and is
never persisted to disk.
"""

from __future__ import annotations

import collections
import math
import threading
import time
from dataclasses import dataclass
from typing import Callable, Deque, Optional

import numpy as np
from scipy.signal import butter, resample_poly, sosfilt, sosfilt_zi

TARGET_SAMPLE_RATE = 16000
FRAME_MS = 20
FRAME_SAMPLES = TARGET_SAMPLE_RATE * FRAME_MS // 1000  # 320 samples @ 16 kHz


@dataclass(frozen=True)
class AudioDevice:
    """Description of an available microphone input device."""

    index: int
    name: str
    channels: int
    default_samplerate: int
    hostapi: str
    is_default: bool = False


@dataclass(frozen=True)
class FrameHealth:
    """Signal quality diagnostics for a captured audio frame."""

    rms: float
    peak: float
    clipping: bool
    too_low: bool
    speech_likely: bool
    warning: Optional[str] = None


def list_input_devices() -> list[AudioDevice]:
    """Enumerate available microphone input devices via sounddevice / WASAPI."""
    try:
        import sounddevice as sd
    except Exception:
        return []

    try:
        devices = sd.query_devices()
        hostapis = sd.query_hostapis()
        default_in = sd.default.device[0] if isinstance(sd.default.device, (tuple, list)) else sd.default.device
    except Exception:
        return []

    wasapi_indices = {
        idx
        for idx, api in enumerate(hostapis)
        if "wasapi" in str(api.get("name", "")).lower()
    }

    all_inputs: list[AudioDevice] = []
    wasapi_inputs: list[AudioDevice] = []
    for idx, dev in enumerate(devices):
        max_in = int(dev.get("max_input_channels", 0) or 0)
        if max_in <= 0:
            continue
        api_idx = int(dev.get("hostapi", 0) or 0)
        api_name = str(hostapis[api_idx].get("name", "Unknown")) if 0 <= api_idx < len(hostapis) else "Unknown"
        item = AudioDevice(
            index=idx,
            name=str(dev.get("name", f"Microphone {idx}")).strip(),
            channels=max_in,
            default_samplerate=int(round(float(dev.get("default_samplerate", 48000) or 48000))),
            hostapi=api_name,
            is_default=(idx == default_in),
        )
        all_inputs.append(item)
        if api_idx in wasapi_indices:
            wasapi_inputs.append(item)

    # On Windows, prefer WASAPI endpoints when present (cleaner, lower-latency, deduplicated)
    return wasapi_inputs if wasapi_inputs else all_inputs


def to_mono_float32(audio: np.ndarray) -> np.ndarray:
    """Convert arbitrary PCM array to contiguous 1-D float32 in [-1, 1]."""
    arr = np.asarray(audio)
    if arr.size == 0:
        return np.zeros(0, dtype=np.float32)

    if arr.ndim > 1:
        arr = np.mean(arr, axis=-1)

    if np.issubdtype(arr.dtype, np.integer):
        info = np.iinfo(arr.dtype)
        scale = float(max(abs(info.min), abs(info.max)))
        out = arr.astype(np.float32) / scale
    else:
        out = arr.astype(np.float32, copy=False)

    if not np.all(np.isfinite(out)):
        out = np.nan_to_num(out, nan=0.0, posinf=1.0, neginf=-1.0)
    return np.ascontiguousarray(out, dtype=np.float32)


def resample_to_16k(audio: np.ndarray, orig_sr: int) -> np.ndarray:
    """Anti-aliased polyphase resampling from any input rate (e.g. 44.1k/48k) to 16 kHz mono float32."""
    mono = to_mono_float32(audio)
    if mono.size == 0 or orig_sr <= 0 or orig_sr == TARGET_SAMPLE_RATE:
        return mono

    g = math.gcd(TARGET_SAMPLE_RATE, int(orig_sr))
    up = TARGET_SAMPLE_RATE // g
    down = int(orig_sr) // g
    resampled = resample_poly(mono, up, down)
    return np.ascontiguousarray(resampled, dtype=np.float32)


def analyze_frame(
    frame: np.ndarray,
    clip_threshold: float = 0.985,
    low_threshold: float = 0.0018,
    speech_threshold: float = 0.012,
) -> FrameHealth:
    """Evaluate RMS level, clipping, and muted/low-input conditions on a PCM frame."""
    mono = to_mono_float32(frame)
    if mono.size == 0:
        return FrameHealth(
            rms=0.0,
            peak=0.0,
            clipping=False,
            too_low=True,
            speech_likely=False,
            warning="No microphone signal detected.",
        )

    peak = float(np.max(np.abs(mono)))
    rms = float(np.sqrt(np.mean(np.square(mono, dtype=np.float64))))
    clipping = peak >= clip_threshold
    too_low = rms < low_threshold
    speech_likely = rms >= speech_threshold

    warning: Optional[str] = None
    if clipping:
        warning = "Microphone audio is clipping; lower input gain."
    elif too_low:
        warning = "Microphone level is very low or muted."

    return FrameHealth(
        rms=rms,
        peak=peak,
        clipping=clipping,
        too_low=too_low,
        speech_likely=speech_likely,
        warning=warning,
    )


class AudioDSP:
    """Real-time speech-preserving DSP front-end at 16 kHz.

    Stages:
      1. DC offset removal
      2. Gentle 80 Hz 2nd-order Butterworth high-pass filter
      3. Moderate adaptive spectral-floor Wiener noise suppressor with automatic
         energy-collapse bypass so consonants and quiet word endings stay intact.
    """

    def __init__(
        self,
        sample_rate: int = TARGET_SAMPLE_RATE,
        highpass_hz: float = 80.0,
        enable_noise_suppression: bool = True,
        gain_floor: float = 0.25,
    ) -> None:
        self.sample_rate = sample_rate
        self.enable_noise_suppression = enable_noise_suppression
        self.gain_floor = max(0.10, min(0.85, gain_floor))
        self._sos = butter(2, highpass_hz / (sample_rate * 0.5), btype="highpass", output="sos")
        self._zi = sosfilt_zi(self._sos) * 0.0
        self._dc_ema = 0.0
        self._noise_psd: Optional[np.ndarray] = None
        self._noise_rms = 0.004

    def reset(self) -> None:
        self._zi = sosfilt_zi(self._sos) * 0.0
        self._dc_ema = 0.0
        self._noise_psd = None
        self._noise_rms = 0.004

    def process(self, frame: np.ndarray, is_speech_hint: Optional[bool] = None) -> np.ndarray:
        """Process a 16 kHz float32 audio block through DC, HPF, and adaptive NS."""
        x = to_mono_float32(frame)
        if x.size == 0:
            return x

        # 1. DC offset removal (gentle running estimate + frame mean clamp)
        frame_mean = float(np.mean(x))
        self._dc_ema = 0.92 * self._dc_ema + 0.08 * frame_mean
        x = x - np.float32(self._dc_ema)

        # 2. Gentle 80 Hz high-pass filter (stateful across frames)
        hp, self._zi = sosfilt(self._sos, x, zi=self._zi)
        hp = np.asarray(hp, dtype=np.float32)

        if not self.enable_noise_suppression or hp.size < 64:
            return np.ascontiguousarray(hp, dtype=np.float32)

        # 3. Moderate Wiener / spectral-floor noise suppression
        cleaned = self._wiener_suppress(hp, is_speech_hint=is_speech_hint)

        # Automatic safety bypass if energy collapses or numerical instability occurs
        in_rms = float(np.sqrt(np.mean(np.square(hp, dtype=np.float64))))
        out_rms = float(np.sqrt(np.mean(np.square(cleaned, dtype=np.float64))))
        if not np.all(np.isfinite(cleaned)) or (in_rms > 0.015 and out_rms < 0.25 * in_rms):
            return np.ascontiguousarray(hp, dtype=np.float32)

        return np.ascontiguousarray(np.clip(cleaned, -1.0, 1.0), dtype=np.float32)

    def _wiener_suppress(self, x: np.ndarray, is_speech_hint: Optional[bool]) -> np.ndarray:
        n = x.size
        n_fft = 1 << int(math.ceil(math.log2(max(256, n))))
        spec = np.fft.rfft(x, n=n_fft)
        power = (spec.real * spec.real + spec.imag * spec.imag).astype(np.float64)

        rms = float(np.sqrt(np.mean(np.square(x, dtype=np.float64))))
        likely_noise = (not is_speech_hint) if is_speech_hint is not None else (rms < self._noise_rms * 2.1)

        if self._noise_psd is None or self._noise_psd.shape != power.shape:
            self._noise_psd = power * (0.6 if rms > 0.02 else 1.0)
            self._noise_rms = max(0.001, min(rms, 0.02))
        elif likely_noise:
            self._noise_psd = 0.90 * self._noise_psd + 0.10 * power
            self._noise_rms = 0.94 * self._noise_rms + 0.06 * max(0.001, rms)
        else:
            # Very slow downward tracking during speech to prevent noise-floor lockup
            self._noise_psd = np.minimum(self._noise_psd, 0.98 * self._noise_psd + 0.02 * power)

        # Preserve high-frequency consonant bands (>2.5 kHz) with a gentler subtraction factor
        freqs = np.fft.rfftfreq(n_fft, d=1.0 / self.sample_rate)
        alpha = np.where(freqs >= 2500.0, 0.55, 0.85)

        eps = 1e-10
        post_snr = power / (self._noise_psd + eps)
        prior_snr = np.maximum(post_snr - alpha, 0.0)
        gain = prior_snr / (prior_snr + 1.0 + eps)
        gain = np.maximum(gain, self.gain_floor)

        # Gentle spectral smoothing across neighboring bins to prevent musical noise
        if gain.size >= 3:
            smoothed = gain.copy()
            smoothed[1:-1] = 0.25 * gain[:-2] + 0.50 * gain[1:-1] + 0.25 * gain[2:]
            gain = smoothed

        enhanced = np.fft.irfft(spec * gain, n=n_fft)[:n]
        return enhanced.astype(np.float32)


class VoiceActivityDetector:
    """Energy + Zero-Crossing Rate (ZCR) hybrid VAD with pre-roll & stutter-tolerant hangover.

    Preserves speech onset (250 ms pre-roll) and tolerates natural mid-sentence pauses
    and stutters (default 1250 ms hangover) so utterances are never prematurely chopped.
    """

    def __init__(
        self,
        sample_rate: int = TARGET_SAMPLE_RATE,
        frame_ms: int = FRAME_MS,
        pre_roll_ms: int = 250,
        tail_hangover_ms: int = 1250,
        min_energy_threshold: float = 0.0085,
        energy_ratio: float = 2.6,
    ) -> None:
        self.sample_rate = sample_rate
        self.frame_ms = frame_ms
        self.frame_samples = sample_rate * frame_ms // 1000
        self.pre_roll_frames = max(1, int(math.ceil(pre_roll_ms / frame_ms)))
        self.tail_hangover_frames = max(1, int(math.ceil(tail_hangover_ms / frame_ms)))
        self.min_energy_threshold = min_energy_threshold
        self.energy_ratio = energy_ratio

        self._pre_roll: Deque[np.ndarray] = collections.deque(maxlen=self.pre_roll_frames)
        self._in_speech = False
        self._hangover_remaining = 0
        self._noise_floor = 0.003

    def set_tail_hangover_ms(self, tail_hangover_ms: int) -> None:
        clamped = max(450, min(2500, int(tail_hangover_ms)))
        self.tail_hangover_frames = max(1, int(math.ceil(clamped / self.frame_ms)))

    @property
    def in_speech(self) -> bool:
        return self._in_speech

    def reset(self) -> None:
        self._pre_roll.clear()
        self._in_speech = False
        self._hangover_remaining = 0
        self._noise_floor = 0.003

    def is_frame_voiced(self, frame: np.ndarray) -> bool:
        """Classify a single 16 kHz frame as speech or silence using RMS + ZCR."""
        x = to_mono_float32(frame)
        if x.size == 0:
            return False

        rms = float(np.sqrt(np.mean(np.square(x, dtype=np.float64))))
        # Zero-crossing rate helps catch unvoiced consonants (/s/, /f/, /t/) even at lower energy
        signs = np.signbit(x)
        zcr = float(np.mean(signs[1:] != signs[:-1])) if x.size > 1 else 0.0

        energy_thresh = max(self.min_energy_threshold, self._noise_floor * self.energy_ratio)
        voiced_by_energy = rms >= energy_thresh
        # Unvoiced consonant continuation when already in speech (higher ZCR + moderate energy)
        voiced_by_consonant = (
            self._in_speech
            and rms >= energy_thresh * 0.55
            and 0.12 <= zcr <= 0.65
        )
        # Normal speech typically has ZCR < 0.68 (pure ultra-high-frequency hiss is >0.75)
        is_voiced = (voiced_by_energy and zcr <= 0.72) or voiced_by_consonant

        if not is_voiced:
            self._noise_floor = 0.95 * self._noise_floor + 0.05 * max(0.0008, min(rms, 0.035))
        return is_voiced

    def process_frame(self, frame: np.ndarray) -> tuple[str, Optional[np.ndarray]]:
        """Process a 20 ms frame.

        Returns `(event, audio)`:
          - `("none", None)` while idle
          - `("speech_start", pre_roll_plus_frame)` when speech begins (includes 250 ms pre-roll)
          - `("speech", frame)` during active speech or 450 ms hangover tail
          - `("speech_end", frame)` when hangover finishes
        """
        x = to_mono_float32(frame)
        voiced = self.is_frame_voiced(x)

        if not self._in_speech:
            if voiced:
                self._in_speech = True
                self._hangover_remaining = self.tail_hangover_frames
                chunks = list(self._pre_roll) + [x]
                self._pre_roll.clear()
                return "speech_start", np.concatenate(chunks)
            self._pre_roll.append(x)
            return "none", None

        # Already inside an active utterance
        if voiced:
            self._hangover_remaining = self.tail_hangover_frames
            return "speech", x

        self._hangover_remaining -= 1
        if self._hangover_remaining > 0:
            return "speech", x

        self._in_speech = False
        return "speech_end", x

    def extract_voiced_segments(self, audio_16k: np.ndarray) -> list[np.ndarray]:
        """Run VAD across a full 16 kHz buffer and return preserved speech segments."""
        self.reset()
        mono = to_mono_float32(audio_16k)
        segments: list[np.ndarray] = []
        current: list[np.ndarray] = []

        n = mono.size
        step = self.frame_samples
        for start in range(0, n, step):
            chunk = mono[start : start + step]
            if chunk.size < step:
                chunk = np.pad(chunk, (0, step - chunk.size), mode="constant")
            event, emitted = self.process_frame(chunk)
            if event == "speech_start" and emitted is not None:
                current = [emitted]
            elif event == "speech" and emitted is not None:
                current.append(emitted)
            elif event == "speech_end" and emitted is not None:
                current.append(emitted)
                segments.append(np.concatenate(current))
                current = []

        if current:
            segments.append(np.concatenate(current))
        return segments


class BargeInGuard:
    """AEC / Echo Suppression & User Barge-In Guard.

    Tracks active Kokoro TTS playback state & output reference RMS so assistant
    speech never self-triggers voice commands, while loud user speech immediately
    triggers barge-in to interrupt TTS playback.
    """

    def __init__(
        self,
        barge_in_rms: float = 0.085,
        barge_in_ratio: float = 1.65,
        confirm_frames: int = 2,
        tail_guard_sec: float = 0.25,
    ) -> None:
        self.barge_in_rms = barge_in_rms
        self.barge_in_ratio = barge_in_ratio
        self.confirm_frames = max(1, confirm_frames)
        self.tail_guard_sec = max(0.0, tail_guard_sec)

        self._lock = threading.Lock()
        self._tts_active = False
        self._tts_reference_rms = 0.0
        self._last_tts_end_ts = 0.0
        self._loud_streak = 0

    @property
    def tts_active(self) -> bool:
        with self._lock:
            return self._tts_active

    def set_tts_active(self, active: bool, reference_rms: float = 0.0) -> None:
        now = time.monotonic()
        with self._lock:
            if active:
                self._tts_active = True
                self._tts_reference_rms = max(0.0, float(reference_rms))
            else:
                if self._tts_active:
                    self._last_tts_end_ts = now
                self._tts_active = False
                self._tts_reference_rms = 0.0
                self._loud_streak = 0

    def update_tts_reference_rms(self, reference_rms: float) -> None:
        with self._lock:
            if self._tts_active:
                self._tts_reference_rms = max(0.0, float(reference_rms))

    def evaluate_frame(self, mic_rms: float, now: Optional[float] = None) -> tuple[bool, bool]:
        """Decide whether a microphone frame should pass to STT and whether barge-in fired.

        Returns `(allow_for_stt, triggered_barge_in)`.
        """
        ts = time.monotonic() if now is None else now
        rms = max(0.0, float(mic_rms))

        with self._lock:
            if self._tts_active:
                threshold = max(self.barge_in_rms, self._tts_reference_rms * self.barge_in_ratio)
                if rms >= threshold:
                    self._loud_streak += 1
                    if self._loud_streak >= self.confirm_frames:
                        # Loud user speech overrides TTS immediately
                        self._tts_active = False
                        self._tts_reference_rms = 0.0
                        self._loud_streak = 0
                        return True, True
                else:
                    self._loud_streak = 0
                return False, False

            # Post-TTS acoustic tail guard prevents room reverb from triggering STT
            if self._last_tts_end_ts > 0.0 and (ts - self._last_tts_end_ts) < self.tail_guard_sec:
                if rms >= self.barge_in_rms:
                    return True, False
                return False, False

            return True, False


class AudioCapturePipeline:
    """Background WASAPI / sounddevice capture stream with bounded ring buffer."""

    def __init__(
        self,
        device_index: Optional[int] = None,
        barge_in_guard: Optional[BargeInGuard] = None,
        on_speech_start: Optional[Callable[[np.ndarray], None]] = None,
        on_audio_chunk: Optional[Callable[[np.ndarray], None]] = None,
        on_speech_end: Optional[Callable[[], None]] = None,
        on_barge_in: Optional[Callable[[], None]] = None,
        on_health: Optional[Callable[[FrameHealth], None]] = None,
        ring_capacity: int = 256,
        tail_hangover_ms: int = 1250,
    ) -> None:
        self.device_index = device_index
        self.barge_in_guard = barge_in_guard or BargeInGuard()
        self.on_speech_start = on_speech_start
        self.on_audio_chunk = on_audio_chunk
        self.on_speech_end = on_speech_end
        self.on_barge_in = on_barge_in
        self.on_health = on_health

        self.dsp = AudioDSP(sample_rate=TARGET_SAMPLE_RATE)
        self.vad = VoiceActivityDetector(
            sample_rate=TARGET_SAMPLE_RATE,
            tail_hangover_ms=tail_hangover_ms,
        )

        self._ring: Deque[np.ndarray] = collections.deque(maxlen=max(32, ring_capacity))
        self._ring_lock = threading.Lock()
        self._data_ready = threading.Event()
        self._stop_event = threading.Event()
        self._stream = None
        self._worker: Optional[threading.Thread] = None
        self._input_sr = TARGET_SAMPLE_RATE
        self._residual = np.zeros(0, dtype=np.float32)

    def set_tail_hangover_ms(self, tail_hangover_ms: int) -> None:
        self.vad.set_tail_hangover_ms(tail_hangover_ms)

    @property
    def is_running(self) -> bool:
        return self._worker is not None and self._worker.is_alive() and not self._stop_event.is_set()

    def start(self, device_index: Optional[int] = None) -> None:
        if self.is_running:
            return
        if device_index is not None:
            self.device_index = device_index

        import sounddevice as sd

        self._stop_event.clear()
        self._ring.clear()
        self._residual = np.zeros(0, dtype=np.float32)
        self.dsp.reset()
        self.vad.reset()

        try:
            dev_info = sd.query_devices(self.device_index, kind="input")
        except Exception:
            # Saved device index may have changed after USB unplug/reboot; fall back to default input
            self.device_index = None
            dev_info = sd.query_devices(None, kind="input")
        native_sr = int(round(float(dev_info.get("default_samplerate", 48000) or 48000)))
        self._input_sr = native_sr if native_sr in (16000, 32000, 44100, 48000, 96000) else 48000
        blocksize = max(256, int(round(self._input_sr * (FRAME_MS / 1000.0))))

        def _callback(indata: np.ndarray, frames: int, time_info, status) -> None:
            if self._stop_event.is_set():
                return
            # Copy into bounded memory ring buffer; never touch disk
            chunk = np.array(indata[:, 0] if indata.ndim > 1 else indata, dtype=np.float32, copy=True)
            with self._ring_lock:
                self._ring.append(chunk)
            self._data_ready.set()

        self._stream = sd.InputStream(
            device=self.device_index,
            channels=1,
            samplerate=self._input_sr,
            blocksize=blocksize,
            dtype="float32",
            callback=_callback,
        )
        self._stream.start()
        self._worker = threading.Thread(target=self._run_worker, name="nue-audio-worker", daemon=True)
        self._worker.start()

    def stop(self) -> None:
        self._stop_event.set()
        self._data_ready.set()
        stream = self._stream
        self._stream = None
        if stream is not None:
            try:
                stream.stop()
            except Exception:
                pass
            try:
                stream.close()
            except Exception:
                pass
        worker = self._worker
        self._worker = None
        if worker is not None and worker.is_alive():
            worker.join(timeout=1.0)
        with self._ring_lock:
            self._ring.clear()

    def _run_worker(self) -> None:
        last_health_ts = 0.0
        while not self._stop_event.is_set():
            self._data_ready.wait(timeout=0.05)
            self._data_ready.clear()
            while not self._stop_event.is_set():
                with self._ring_lock:
                    if not self._ring:
                        break
                    raw = self._ring.popleft()

                pcm_16k = resample_to_16k(raw, self._input_sr)
                if pcm_16k.size == 0:
                    continue

                if self._residual.size > 0:
                    pcm_16k = np.concatenate([self._residual, pcm_16k])

                offset = 0
                while offset + FRAME_SAMPLES <= pcm_16k.size:
                    frame = pcm_16k[offset : offset + FRAME_SAMPLES]
                    offset += FRAME_SAMPLES

                    health = analyze_frame(frame)
                    now = time.monotonic()
                    if self.on_health and (now - last_health_ts) >= 0.08:
                        last_health_ts = now
                        try:
                            self.on_health(health)
                        except Exception:
                            pass

                    allow_stt, barge_in = self.barge_in_guard.evaluate_frame(health.rms, now=now)
                    if barge_in and self.on_barge_in:
                        try:
                            self.on_barge_in()
                        except Exception:
                            pass
                    if not allow_stt:
                        continue

                    cleaned = self.dsp.process(frame, is_speech_hint=self.vad.in_speech or health.speech_likely)
                    event, emitted = self.vad.process_frame(cleaned)
                    if event == "speech_start" and emitted is not None:
                        if self.on_speech_start:
                            try:
                                self.on_speech_start(emitted)
                            except Exception:
                                pass
                    elif event == "speech" and emitted is not None:
                        if self.on_audio_chunk:
                            try:
                                self.on_audio_chunk(emitted)
                            except Exception:
                                pass
                    elif event == "speech_end":
                        if emitted is not None and self.on_audio_chunk:
                            try:
                                self.on_audio_chunk(emitted)
                            except Exception:
                                pass
                        if self.on_speech_end:
                            try:
                                self.on_speech_end()
                            except Exception:
                                pass

                self._residual = pcm_16k[offset:].copy()
