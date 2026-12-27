"""Stage 2 Verification Suite:
1. Per-monitor DPI awareness and single coordinate conversion function tested at 100%, 125%, and 150% scaling.
2. Frame ring buffer and meaningful screen-change gating (plus forced before/after capture).
3. In-process UIA tree inspection with visible interactive elements & short IDs (e1..eN).
4. Live Windows.Media.Ocr accuracy test on a synthetic high-contrast image.
5. WDA_EXCLUDEFROMCAPTURE window exclusion check.
"""

from __future__ import annotations

import sys
import unittest
from pathlib import Path

import numpy as np
from PIL import Image, ImageDraw, ImageFont

SRC_DIR = Path(__file__).resolve().parents[2]
if str(SRC_DIR) not in sys.path:
    sys.path.insert(0, str(SRC_DIR))

from nue_agent.perception.capture import (
    CapturedFrame,
    ScreenRingBuffer,
    WDA_EXCLUDEFROMCAPTURE,
    exclude_window_from_capture,
    get_window_display_affinity,
)
from nue_agent.perception.coords import (
    DisplayGeometry,
    enable_per_monitor_dpi_v2,
    model_to_physical,
    physical_to_model,
)
from nue_agent.perception.observer import DesktopObserver
from nue_agent.perception.uia_ocr import WindowsMediaOcr


class TestStage2Perception(unittest.TestCase):
    def test_01_dpi_coordinate_conversion_100_125_150(self) -> None:
        enable_per_monitor_dpi_v2()

        # Test 100% (96 DPI), 125% (120 DPI), and 150% (144 DPI) on 1920x1080 and secondary offset monitor
        cases = [
            # (dpi, scale, phys_w, phys_h, ox, oy)
            (96, 1.00, 1920, 1080, 0, 0),
            (120, 1.25, 1920, 1080, 0, 0),
            (144, 1.50, 1920, 1080, 0, 0),
            (120, 1.25, 2560, 1440, 1920, 0),  # Multi-monitor right of primary
            (144, 1.50, 3840, 2160, 0, 1080),  # Multi-monitor below primary
        ]
        for dpi, scale, pw, ph, ox, oy in cases:
            geom = DisplayGeometry(origin_x=ox, origin_y=oy, physical_width=pw, physical_height=ph, dpi=dpi)
            self.assertAlmostEqual(geom.scale_factor, scale, places=3)

            # 1) Model-image space (1280x720) -> physical center & corners
            cx, cy = model_to_physical(640, 360, 1280, 720, geom)
            self.assertAlmostEqual(cx, ox + (pw - 1) / 2, delta=1)
            self.assertAlmostEqual(cy, oy + (ph - 1) / 2, delta=1)

            tlx, tly = model_to_physical(0, 0, 1280, 720, geom)
            self.assertEqual((tlx, tly), (ox, oy))

            brx, bry = model_to_physical(1280, 720, 1280, 720, geom)
            self.assertEqual((brx, bry), (ox + pw - 1, oy + ph - 1))

            # Round-trip check
            rx, ry = physical_to_model(cx, cy, 1280, 720, geom)
            self.assertAlmostEqual(rx, 640, delta=1)
            self.assertAlmostEqual(ry, 360, delta=1)

            # 2) Logical DIP -> physical scaling check at 100%, 125%, 150%
            lx, ly = 400, 200
            px, py = model_to_physical(lx, ly, geom.logical_width, geom.logical_height, geom, input_is_logical=True)
            self.assertEqual(px, ox + int(round(lx * scale)))
            self.assertEqual(py, oy + int(round(ly * scale)))

    def test_02_ring_buffer_and_meaningful_change_gating(self) -> None:
        ring = ScreenRingBuffer(maxlen=3, change_threshold=0.02)
        geom = DisplayGeometry(0, 0, 1920, 1080, 120)

        img1 = Image.new("RGB", (320, 180), color=(20, 20, 20))
        img2_same = Image.new("RGB", (320, 180), color=(21, 21, 21))  # negligible noise
        img3_changed = Image.new("RGB", (320, 180), color=(220, 220, 220))  # meaningful change

        f1 = CapturedFrame(1.0, img1, np.full((36, 64), 20.0, dtype=np.float32), geom, "wgc")
        f2 = CapturedFrame(2.0, img2_same, np.full((36, 64), 21.0, dtype=np.float32), geom, "wgc")
        f3 = CapturedFrame(3.0, img3_changed, np.full((36, 64), 220.0, dtype=np.float32), geom, "wgc")

        send1, _ = ring.should_send_frame(f1, force=False)
        self.assertTrue(send1)
        send2, score2 = ring.should_send_frame(f2, force=False)
        self.assertFalse(send2, f"Expected identical frame skipped (score={score2})")
        send2_forced, _ = ring.should_send_frame(f2, force=True)
        self.assertTrue(send2_forced)
        send3, score3 = ring.should_send_frame(f3, force=False)
        self.assertTrue(send3, f"Expected changed frame emitted (score={score3})")

    def test_03_live_observation_uia_and_screenshot(self) -> None:
        obs_engine = DesktopObserver(max_model_width=1024)
        try:
            obs = obs_engine.observe(include_screenshot=True, include_ocr=False, force_frame=True)
            self.assertTrue(obs.timestamp.endswith("Z"))
            self.assertGreater(obs.geometry.physical_width, 640)
            self.assertGreater(obs.geometry.physical_height, 400)
            self.assertIsNotNone(obs.screenshot_data_url)
            self.assertTrue(obs.screenshot_data_url.startswith("data:image/jpeg;base64,"))
            self.assertEqual(len(obs.cursor_position), 2)
            # Verify short ID format (e1, e2, ...) when elements are present
            for idx, el in enumerate(obs.elements, start=1):
                self.assertEqual(el.id, f"e{idx}")
                self.assertIs(obs.get_element(el.id), el)
        finally:
            obs_engine.close()

    def test_04_windows_media_ocr_reads_rendered_text(self) -> None:
        img = Image.new("RGB", (640, 180), color=(255, 255, 255))
        draw = ImageDraw.Draw(img)
        try:
            font = ImageFont.truetype("arial.ttf", 44)
        except Exception:
            font = ImageFont.load_default()
        draw.text((30, 60), "ARCH NUE AGENT 2026", fill=(0, 0, 0), font=font)

        ocr = WindowsMediaOcr()
        try:
            text = ocr.recognize_image(img)
        finally:
            ocr.close()
        self.assertIn("ARCH", text.upper(), f"Unexpected OCR output: {text!r}")
        self.assertIn("AGENT", text.upper(), f"Unexpected OCR output: {text!r}")

    def test_05_window_capture_exclusion_api(self) -> None:
        # Verify WDA_EXCLUDEFROMCAPTURE on a real throwaway Win32 window created in this process
        import win32gui

        wc = win32gui.WNDCLASS()
        wc.lpszClassName = "NueStage2ExclusionTestClass"
        wc.lpfnWndProc = lambda h, m, w, l: win32gui.DefWindowProc(h, m, w, l)
        try:
            win32gui.RegisterClass(wc)
        except Exception:
            pass
        hwnd = win32gui.CreateWindow(
            "NueStage2ExclusionTestClass", "NueExclusionTest", 0, 0, 0, 100, 100, 0, 0, 0, None
        )
        try:
            self.assertTrue(exclude_window_from_capture(hwnd))
            aff = get_window_display_affinity(hwnd)
            self.assertEqual(aff, WDA_EXCLUDEFROMCAPTURE)
        finally:
            win32gui.DestroyWindow(hwnd)


if __name__ == "__main__":
    unittest.main(verbosity=2)
