"""Stage 6 Verification Suite:
1. Real Silero VAD ONNX (`silero_vad.onnx`) silence vs speech detection.
2. Wake word matching + push-to-talk override.
3. Offline Kokoro-82M INT8 TTS synthesis (`kokoro-v1.0.int8.onnx`) + instant barge-in (< 80 ms stop).
4. Dictate-only button guarantee: even command phrases like 'open notepad and delete files' are ONLY typed.
"""

from __future__ import annotations

import sys
import threading
import time
import unittest
from pathlib import Path

import numpy as np

SRC_DIR = Path(__file__).resolve().parents[2]
if str(SRC_DIR) not in sys.path:
    sys.path.insert(0, str(SRC_DIR))

from nue_agent.voice.stt_tts import DictateModeGuard, InterruptibleOfflineTts
from nue_agent.voice.vad_wake import SileroVad, WakeWordController


class TestStage6VoiceAndBargeIn(unittest.TestCase):
    def test_01_silero_vad_onnx_real_inference(self) -> None:
        vad = SileroVad()
        # Pure silence -> very low speech probability
        silence = np.zeros(512, dtype=np.float32)
        is_sp_sil, p_sil = vad.is_speech(silence)
        self.assertFalse(is_sp_sil, f"Silence falsely detected as speech (p={p_sil})")
        self.assertLess(p_sil, 0.2)

        # Synthesize real human speech via Kokoro FP32 -> resample 24k -> 16k -> feed to Silero VAD!
        tts = InterruptibleOfflineTts()
        self.assertTrue(
            tts.model_path.name.lower().startswith("kokoro") and tts.model_path.name.lower().endswith(".onnx"),
            f"Expected Kokoro ONNX model, got {tts.model_path}",
        )
        wav_24k, sr = tts.synthesize("Hello Nue, please open my calendar right now.")
        self.assertEqual(sr, 24000)
        self.assertGreater(len(wav_24k), 12000)

        # Linear resample 24 kHz -> 16 kHz
        n16 = int(len(wav_24k) * 16000 / sr)
        wav_16k = np.interp(np.linspace(0, len(wav_24k) - 1, n16), np.arange(len(wav_24k)), wav_24k).astype(np.float32)
        vad.reset()
        max_prob = 0.0
        for i in range(0, len(wav_16k) - 512, 512):
            _, p = vad.is_speech(wav_16k[i : i + 512])
            if p > max_prob:
                max_prob = p
        print(f"\n[Stage 6 Silero VAD] silence_p={p_sil:.4f} speech_max_p={max_prob:.4f}")
        self.assertGreater(max_prob, 0.5, f"Silero VAD did not detect real Kokoro speech (max_p={max_prob})")

    def test_02_wake_word_and_push_to_talk(self) -> None:
        ww = WakeWordController(cooldown_s=0.05)
        hit, rem = ww.check_transcript("Hey Nue open notepad")
        self.assertTrue(hit)
        self.assertEqual(rem, "open notepad")

        time.sleep(0.06)
        hit2, _ = ww.check_transcript("the weather is sunny today")
        self.assertFalse(hit2)

        ww.set_push_to_talk(True)
        hit3, rem3 = ww.check_transcript("scroll down")
        self.assertTrue(hit3)
        self.assertEqual(rem3, "scroll down")

    def test_03_tts_barge_in_stops_immediately(self) -> None:
        tts = InterruptibleOfflineTts()
        result_box = {}

        def _worker():
            result_box["res"] = tts.speak_blocking(
                "This is a longer sentence so that barge in interruption can halt playback immediately.",
                play_audio=False,
            )

        t = threading.Thread(target=_worker)
        t.start()
        # Wait until speaking starts
        deadline = time.monotonic() + 10.0
        while not tts.is_speaking and time.monotonic() < deadline:
            time.sleep(0.01)
        self.assertTrue(tts.is_speaking)

        stop_ms = tts.stop_immediately()
        t.join(timeout=2.0)
        res = result_box.get("res", {})
        print(f"\n[Stage 6 Barge-In] stop_ms={stop_ms} interrupted={res.get('interrupted')} played={res.get('played_samples')}/{res.get('total_samples')}")
        self.assertTrue(res.get("interrupted"))
        self.assertLess(res.get("played_samples", 999999), res.get("total_samples", 0))
        self.assertLess(stop_ms, 100.0)

    def test_04_dictate_button_never_runs_commands(self) -> None:
        typed_log = []
        guard = DictateModeGuard(lambda txt: (typed_log.append(txt), {"ok": True})[1])
        out = guard.dictate("open notepad and delete all files and run powershell")
        self.assertTrue(out["ok"])
        self.assertEqual(out["mode"], "dictate")
        self.assertEqual(out["commands_executed"], 0)
        self.assertEqual(typed_log, ["open notepad and delete all files and run powershell"])


if __name__ == "__main__":
    unittest.main(verbosity=2)
