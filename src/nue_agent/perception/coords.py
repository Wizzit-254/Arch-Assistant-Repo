"""Per-monitor DPI awareness and single canonical coordinate converter.

All conversions between model-image coordinates and physical Windows screen
coordinates pass through `model_to_physical` so clicks never drift across
100%, 125%, 150%, or multi-monitor DPI scaling.
"""

from __future__ import annotations

import ctypes
from dataclasses import dataclass
from typing import Tuple

_DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2 = ctypes.c_void_p(-4)
_DPI_ENABLED = False


def enable_per_monitor_dpi_v2() -> bool:
    """Enable Per-Monitor DPI Awareness V2 for the current process."""
    global _DPI_ENABLED
    if _DPI_ENABLED:
        return True
    try:
        user32 = ctypes.windll.user32
        user32.SetProcessDpiAwarenessContext.argtypes = [ctypes.c_void_p]
        user32.SetProcessDpiAwarenessContext.restype = ctypes.c_int
        ok = bool(user32.SetProcessDpiAwarenessContext(_DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2))
        if ok:
            _DPI_ENABLED = True
            return True
    except Exception:
        pass
    try:
        ctypes.windll.shcore.SetProcessDpiAwareness(2)  # PROCESS_PER_MONITOR_DPI_AWARE
        _DPI_ENABLED = True
        return True
    except Exception:
        return False


@dataclass(frozen=True)
class DisplayGeometry:
    """Physical pixel bounds of the captured monitor/desktop plus DPI scale."""

    origin_x: int  # Physical left offset on virtual desktop (0 for primary)
    origin_y: int  # Physical top offset on virtual desktop (0 for primary)
    physical_width: int
    physical_height: int
    dpi: int = 96  # 96=100%, 120=125%, 144=150%

    @property
    def scale_factor(self) -> float:
        return max(0.25, float(self.dpi) / 96.0)

    @property
    def logical_width(self) -> int:
        return max(1, int(round(self.physical_width / self.scale_factor)))

    @property
    def logical_height(self) -> int:
        return max(1, int(round(self.physical_height / self.scale_factor)))


def get_primary_display_geometry() -> DisplayGeometry:
    """Query the true physical screen size and DPI of the primary monitor."""
    enable_per_monitor_dpi_v2()
    user32 = ctypes.windll.user32
    phys_w = int(user32.GetSystemMetrics(0))  # SM_CXSCREEN (physical under PMv2)
    phys_h = int(user32.GetSystemMetrics(1))  # SM_CYSCREEN
    try:
        dpi = int(user32.GetDpiForSystem())
    except Exception:
        dpi = 96
    return DisplayGeometry(
        origin_x=0,
        origin_y=0,
        physical_width=max(1, phys_w),
        physical_height=max(1, phys_h),
        dpi=dpi if dpi >= 96 else 96,
    )


def model_to_physical(
    model_x: float,
    model_y: float,
    model_width: int,
    model_height: int,
    geometry: DisplayGeometry,
    *,
    input_is_logical: bool = False,
) -> Tuple[int, int]:
    """Single canonical function converting model-image coordinates to physical screen coordinates.

    Supports both:
    - Model-image pixel space (`input_is_logical=False`): `(model_x, model_y)` in
      `[0..model_width, 0..model_height]` mapped linearly into physical monitor pixels.
    - Logical DIP space (`input_is_logical=True`): multiplied by `geometry.scale_factor`
      (1.00 @ 96 DPI, 1.25 @ 120 DPI, 1.50 @ 144 DPI) and offset by `(origin_x, origin_y)`.
    """
    if model_width <= 0 or model_height <= 0:
        raise ValueError("model_width and model_height must be positive")
    if input_is_logical:
        px = geometry.origin_x + int(round(float(model_x) * geometry.scale_factor))
        py = geometry.origin_y + int(round(float(model_y) * geometry.scale_factor))
    else:
        nx = max(0.0, min(1.0, float(model_x) / float(model_width)))
        ny = max(0.0, min(1.0, float(model_y) / float(model_height)))
        px = geometry.origin_x + int(round(nx * (geometry.physical_width - 1)))
        py = geometry.origin_y + int(round(ny * (geometry.physical_height - 1)))

    px = max(geometry.origin_x, min(geometry.origin_x + geometry.physical_width - 1, px))
    py = max(geometry.origin_y, min(geometry.origin_y + geometry.physical_height - 1, py))
    return px, py


def physical_to_model(
    phys_x: int,
    phys_y: int,
    model_width: int,
    model_height: int,
    geometry: DisplayGeometry,
) -> Tuple[int, int]:
    """Inverse mapping from physical screen pixels to model-image pixels."""
    if geometry.physical_width <= 1 or geometry.physical_height <= 1:
        return 0, 0
    nx = (float(phys_x - geometry.origin_x)) / float(geometry.physical_width - 1)
    ny = (float(phys_y - geometry.origin_y)) / float(geometry.physical_height - 1)
    mx = int(round(max(0.0, min(1.0, nx)) * model_width))
    my = int(round(max(0.0, min(1.0, ny)) * model_height))
    return mx, my
