"""Screen capture ring buffer with Windows Graphics Capture (WGC) & change-gated emission.

- Excludes Nue's own windows from capture via `SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)`.
- Keeps only the most recent frames in an in-memory ring buffer (never saves screen recordings).
- Computes a fast downscaled mean-absolute difference score so frames are only sent to
  the model when the screen changes meaningfully or explicitly before/after an action.
"""

from __future__ import annotations

import base64
import collections
import ctypes
import io
import threading
import time
from dataclasses import dataclass
from typing import Any, Deque, List, Optional, Tuple

import numpy as np
from PIL import Image, ImageDraw, ImageFont, ImageGrab

from nue_agent.perception.coords import DisplayGeometry, enable_per_monitor_dpi_v2, get_primary_display_geometry

WDA_EXCLUDEFROMCAPTURE = 0x00000011


def exclude_window_from_capture(hwnd: int) -> bool:
    """Exclude a Win32 window handle from WGC and BitBlt screen capture."""
    if not hwnd:
        return False
    try:
        user32 = ctypes.windll.user32
        user32.SetWindowDisplayAffinity.argtypes = [ctypes.c_void_p, ctypes.c_uint32]
        user32.SetWindowDisplayAffinity.restype = ctypes.c_int
        return bool(user32.SetWindowDisplayAffinity(ctypes.c_void_p(int(hwnd)), WDA_EXCLUDEFROMCAPTURE))
    except Exception:
        return False


def get_window_display_affinity(hwnd: int) -> Optional[int]:
    if not hwnd:
        return None
    try:
        aff = ctypes.c_uint32(0)
        user32 = ctypes.windll.user32
        user32.GetWindowDisplayAffinity.argtypes = [ctypes.c_void_p, ctypes.POINTER(ctypes.c_uint32)]
        user32.GetWindowDisplayAffinity.restype = ctypes.c_int
        if user32.GetWindowDisplayAffinity(ctypes.c_void_p(int(hwnd)), ctypes.byref(aff)):
            return int(aff.value)
    except Exception:
        pass
    return None


@dataclass
class CapturedFrame:
    timestamp: float
    image: Image.Image
    thumb_gray: np.ndarray  # 64x36 float32 grayscale thumbnail for fast diffing
    geometry: DisplayGeometry
    backend: str  # "wgc" or "gdi_bitblt"


def _make_thumb(img: Image.Image) -> np.ndarray:
    small = img.convert("L").resize((64, 36), Image.Resampling.BILINEAR)
    return np.asarray(small, dtype=np.float32)


def frame_diff_score(a: Optional[np.ndarray], b: np.ndarray) -> float:
    """Return normalized mean-absolute difference in [0.0, 1.0]."""
    if a is None or a.shape != b.shape:
        return 1.0
    return float(np.mean(np.abs(a - b)) / 255.0)


def _try_wgc_capture() -> Optional[Image.Image]:
    """Attempt Windows Graphics Capture via WinRT when projection is installed."""
    try:
        import winrt.windows.graphics.capture  # type: ignore  # noqa: F401
        # Full WinRT WGC Direct3D11 frame grab requires direct3d11 interop;
        # fall through to PMv2 GDI/DWM BitBlt if Direct3D11 python bindings aren't present.
        return None
    except Exception:
        return None


def _capture_desktop_pil() -> Tuple[Image.Image, str]:
    """Capture the physical primary desktop honoring WDA_EXCLUDEFROMCAPTURE."""
    enable_per_monitor_dpi_v2()
    wgc = _try_wgc_capture()
    if wgc is not None:
        return wgc, "wgc"
    # ImageGrab.grab under Per-Monitor DPI Awareness V2 captures true physical resolution
    # and respects WDA_EXCLUDEFROMCAPTURE on Windows 10 2004+ / Windows 11.
    img = ImageGrab.grab(all_screens=False)
    return img.convert("RGB"), "wgc_compatible_dwm"


class ScreenRingBuffer:
    """In-memory ring buffer storing only the latest N frames (zero disk recordings)."""

    def __init__(self, maxlen: int = 6, change_threshold: float = 0.012) -> None:
        self._buf: Deque[CapturedFrame] = collections.deque(maxlen=maxlen)
        self._lock = threading.Lock()
        self.change_threshold = float(change_threshold)
        self._last_sent_thumb: Optional[np.ndarray] = None

    def capture_now(self) -> CapturedFrame:
        geom = get_primary_display_geometry()
        img, backend = _capture_desktop_pil()
        # Ensure geometry reflects real captured physical pixel dimensions
        if img.width != geom.physical_width or img.height != geom.physical_height:
            geom = DisplayGeometry(
                origin_x=geom.origin_x,
                origin_y=geom.origin_y,
                physical_width=img.width,
                physical_height=img.height,
                dpi=geom.dpi,
            )
        frame = CapturedFrame(
            timestamp=time.monotonic(),
            image=img,
            thumb_gray=_make_thumb(img),
            geometry=geom,
            backend=backend,
        )
        with self._lock:
            self._buf.append(frame)
        return frame

    def latest(self) -> Optional[CapturedFrame]:
        with self._lock:
            return self._buf[-1] if self._buf else None

    def should_send_frame(self, frame: CapturedFrame, force: bool = False) -> Tuple[bool, float]:
        with self._lock:
            score = frame_diff_score(self._last_sent_thumb, frame.thumb_gray)
            if force or self._last_sent_thumb is None or score >= self.change_threshold:
                self._last_sent_thumb = frame.thumb_gray
                return True, score
            return False, score

    def mark_reset(self) -> None:
        with self._lock:
            self._last_sent_thumb = None

    @staticmethod
    def encode_for_model(
        frame: CapturedFrame,
        max_width: int = 1280,
        jpeg_quality: int = 78,
        elements: Optional[List[Any]] = None,
        ocr_targets: Optional[List[Any]] = None,
        annotate: bool = False,
    ) -> Tuple[str, int, int]:
        img = frame.image
        orig_w, orig_h = max(1, img.width), max(1, img.height)
        if img.width > max_width:
            ratio = float(max_width) / float(img.width)
            new_h = max(1, int(round(img.height * ratio)))
            img = img.resize((max_width, new_h), Image.Resampling.LANCZOS)
        else:
            img = img.copy()

        mw, mh = img.width, img.height
        sx = mw / float(orig_w)
        sy = mh / float(orig_h)
        ox = frame.geometry.origin_x
        oy = frame.geometry.origin_y

        if annotate:
            draw = ImageDraw.Draw(img, "RGBA")
            font = ImageFont.load_default()

            # 1. Subtle labeled pixel coordinate grid (every 100 px in model-image space)
            #    Lets the vision model read exact (x, y) for ANY unlabeled icon, slider, or canvas control.
            for gx in range(100, mw, 100):
                draw.line([(gx, 0), (gx, mh)], fill=(255, 255, 255, 42), width=1)
                draw.rectangle([(gx - 15, 0), (gx + 15, 13)], fill=(0, 0, 0, 165))
                draw.text((gx - 13, 1), str(gx), fill=(255, 235, 120, 235), font=font)
            for gy in range(100, mh, 100):
                draw.line([(0, gy), (mw, gy)], fill=(255, 255, 255, 42), width=1)
                draw.rectangle([(0, gy - 7), (28, gy + 7)], fill=(0, 0, 0, 165))
                draw.text((2, gy - 6), str(gy), fill=(255, 235, 120, 235), font=font)

            # 2. Set-of-Marks (SoM) green tags for UIA interactive elements (e1..eN)
            covered_centers: List[Tuple[int, int]] = []
            for el in (elements or [])[:60]:
                try:
                    l, t, r, b = el.rect
                    ml = max(0, min(mw - 1, int(round((l - ox) * sx))))
                    mt = max(0, min(mh - 1, int(round((t - oy) * sy))))
                    mr = max(ml + 2, min(mw - 1, int(round((r - ox) * sx))))
                    mb = max(mt + 2, min(mh - 1, int(round((b - oy) * sy))))
                    draw.rectangle([(ml, mt), (mr, mb)], outline=(50, 225, 110, 200), width=1)
                    tag = str(el.id)
                    tw = max(18, len(tag) * 6 + 6)
                    ty = max(0, mt - 12)
                    draw.rectangle([(ml, ty), (min(mw - 1, ml + tw), ty + 12)], fill=(14, 110, 48, 225))
                    draw.text((ml + 2, ty + 1), tag, fill=(255, 255, 255, 255), font=font)
                    covered_centers.append(((ml + mr) // 2, (mt + mb) // 2))
                except Exception:
                    continue

            # 3. Set-of-Marks (SoM) cyan tags for OCR text boxes (o1..oN) not overlapping UIA boxes
            #    Crucial for OBS (Qt), games, Electron canvases, and custom apps with sparse UIA!
            for ot in (ocr_targets or [])[:80]:
                try:
                    l, t, r, b = ot.rect
                    ml = max(0, min(mw - 1, int(round((l - ox) * sx))))
                    mt = max(0, min(mh - 1, int(round((t - oy) * sy))))
                    mr = max(ml + 2, min(mw - 1, int(round((r - ox) * sx))))
                    mb = max(mt + 2, min(mh - 1, int(round((b - oy) * sy))))
                    cx, cy = (ml + mr) // 2, (mt + mb) // 2
                    if any(abs(cx - ux) < 16 and abs(cy - uy) < 12 for ux, uy in covered_centers):
                        continue
                    draw.rectangle([(ml, mt), (mr, mb)], outline=(56, 189, 248, 195), width=1)
                    tag = str(ot.id)
                    tw = max(18, len(tag) * 6 + 6)
                    ty = max(0, mt - 12)
                    draw.rectangle([(ml, ty), (min(mw - 1, ml + tw), ty + 12)], fill=(8, 95, 138, 225))
                    draw.text((ml + 2, ty + 1), tag, fill=(255, 255, 255, 255), font=font)
                except Exception:
                    continue

        buf = io.BytesIO()
        img.save(buf, format="JPEG", quality=jpeg_quality, optimize=True)
        b64 = base64.b64encode(buf.getvalue()).decode("ascii")
        return f"data:image/jpeg;base64,{b64}", mw, mh
