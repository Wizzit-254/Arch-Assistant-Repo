"""OG HeyNixi-style Dynamic Island floating pill UI & full Settings for Nue Desktop Assistant.

Design:
  - Resting Idle Dock (`hud_rest=True`): Ultra-sleek pure black (`#000000`, customizable)
    Dynamic Island capsule (~116x38 px) docked at top-center (draggable anywhere, remembered)
    showing ONLY Nue's animated cloud mascot (with customizable eye color) and subtle label.
  - Hover / Active Pill (~252x44 px): Smoothly reveals the 4 circular micro-controls
    (Mic, Dictate, Expand, Settings) and live status / transcript ticker.
  - Unified Expanded Notch (~432 px wide): Drops seamlessly from the pill for typed input,
    plain-English chat cards (Copy & Narrate), Screen capture button, and Stop.
  - Real global Windows hotkeys (`Right Ctrl` PTT Toggle/Hold, `Right Alt` Dictate,
    `F1` Command Toggle, `F9` Panel Toggle, `Ctrl+Alt+W` Write) with live rebinding in Settings.
  - Full OG tabbed Settings dialog (General & Look, Trigger & Hotkeys, Voice & Speech with
    live Mic Test + 10-voice Kokoro-82M picker, AI & Privacy).
"""

from __future__ import annotations

import math
import sys
import threading
import time
from pathlib import Path
from typing import Optional

from PySide6.QtCore import QEvent, QPoint, QRectF, QSize, Qt, QTimer, Signal
from PySide6.QtGui import (
    QAction,
    QColor,
    QIcon,
    QImage,
    QKeyEvent,
    QKeySequence,
    QMouseEvent,
    QPainter,
    QPainterPath,
    QPen,
    QPixmap,
    QShortcut,
)
from PySide6.QtWidgets import (
    QApplication,
    QButtonGroup,
    QCheckBox,
    QColorDialog,
    QComboBox,
    QDialog,
    QFrame,
    QGraphicsDropShadowEffect,
    QHBoxLayout,
    QLabel,
    QLineEdit,
    QMenu,
    QMessageBox,
    QProgressBar,
    QPushButton,
    QRadioButton,
    QScrollArea,
    QSlider,
    QSpinBox,
    QSystemTrayIcon,
    QTabWidget,
    QVBoxLayout,
    QWidget,
)

from . import APP_NAME, APP_VERSION
from .audio_pipeline import AudioCapturePipeline, BargeInGuard, FrameHealth, list_input_devices
from .config import NueDatabase, NueSettings, RuntimePaths, SettingsStore, resolve_runtime_paths
from .desktop_agent import AgentResponse, DesktopAgent, Tier3ConfirmationRequest, Tier3Gate
from .hotkeys import (
    GlobalHotkeyManager,
    apply_start_with_windows,
    format_hotkey_label,
    is_foreground_fullscreen,
)
from .stt_moonshine import MoonshineSTTEngine, clean_stutters_and_punctuate
from .tts_kokoro import KokoroTTSEngine, get_voice_spec, voices_by_gender


def _build_pill_stylesheet(hud_color: str = "#000000") -> str:
    bg = hud_color if (len(hud_color) == 7 and hud_color.startswith("#")) else "#000000"
    return f"""
QWidget {{
    color: #F4F1EC;
    font-family: "Segoe UI", "SF Pro Text", -apple-system, sans-serif;
    font-size: 12.5px;
}}
QFrame#NotchShell {{
    background-color: {bg};
    border: 1px solid #222227;
    border-radius: 19px;
}}
QFrame#NotchShell[activeStrip="true"] {{
    border-radius: 22px;
    border: 1px solid #2A2A31;
}}
QFrame#NotchShell[expanded="true"] {{
    border-radius: 22px;
    border: 1px solid #2A2A31;
}}
QFrame#NotchDivider {{
    background-color: #1E1E23;
    max-height: 1px;
    min-height: 1px;
}}
QFrame#MessageCardUser {{
    background-color: #18181D;
    border: 1px solid #26262E;
    border-radius: 13px;
}}
QFrame#MessageCardAssistant {{
    background-color: #121216;
    border: 1px solid #222229;
    border-radius: 13px;
}}
QLineEdit, QSpinBox {{
    background-color: #16161B;
    border: 1px solid #2A2A32;
    border-radius: 8px;
    padding: 5px 10px;
    color: #F4F1EC;
}}
QLineEdit#NotchInput {{
    background-color: #151519;
    border: 1px solid #292930;
    border-radius: 16px;
    padding: 6px 12px;
    color: #F4F1EC;
    selection-background-color: #E07A5F;
}}
QLineEdit#NotchInput:focus {{
    border: 1px solid #E07A5F;
}}
QPushButton#IconBtn {{
    background-color: #16161A;
    border: 1px solid #26262E;
    border-radius: 14px;
    padding: 0px;
}}
QPushButton#IconBtn:hover {{
    background-color: #23232A;
    border-color: #3A3A44;
}}
QPushButton#IconBtn:pressed {{
    background-color: #2E2E36;
}}
QPushButton#IconBtn[active="true"] {{
    background-color: #E07A5F;
    border-color: #F29C85;
}}
QPushButton#IconBtn[dictateActive="true"] {{
    background-color: #2A9D8F;
    border-color: #52C4B6;
}}
QPushButton#SendIconBtn {{
    background-color: #F4F1EC;
    border: none;
    border-radius: 15px;
    padding: 0px;
}}
QPushButton#SendIconBtn:hover {{
    background-color: #FFFFFF;
}}
QPushButton#StopButton {{
    background-color: #D94848;
    border: 1px solid #F06A6A;
    color: #FFFFFF;
    font-weight: 700;
    font-size: 11.5px;
    border-radius: 11px;
    padding: 4px 11px;
}}
QPushButton#StopButton:hover {{
    background-color: #E65555;
}}
QPushButton#SmallActionBtn {{
    background-color: #1A1A1F;
    border: 1px solid #2B2B33;
    border-radius: 8px;
    padding: 3px 8px;
    font-size: 11px;
    color: #B8B3AC;
}}
QPushButton#SmallActionBtn:hover {{
    background-color: #26262D;
    color: #F4F1EC;
}}
QPushButton#KeybindBtn {{
    background-color: #141418;
    border: 1px solid #32323C;
    border-radius: 8px;
    padding: 5px 12px;
    color: #F4F1EC;
    font-weight: 600;
    min-width: 130px;
}}
QPushButton#KeybindBtn:hover {{
    border-color: #E07A5F;
    background-color: #1D1D23;
}}
QPushButton#KeybindBtn[recording="true"] {{
    background-color: #2C1B18;
    border: 1px solid #E07A5F;
    color: #F6A690;
}}
QLabel#ModePill {{
    background-color: #151519;
    border: 1px solid #26262E;
    border-radius: 9px;
    padding: 2px 8px;
    font-size: 10.5px;
    color: #9F9A93;
}}
QDialog {{
    background-color: #0E0E11;
}}
QTabWidget::pane {{
    border: 1px solid #24242C;
    border-radius: 10px;
    background-color: #131317;
    top: -1px;
}}
QTabBar::tab {{
    background-color: #15151A;
    border: 1px solid #24242C;
    border-bottom: none;
    border-top-left-radius: 8px;
    border-top-right-radius: 8px;
    padding: 7px 14px;
    margin-right: 3px;
    color: #9F9A93;
    font-weight: 600;
}}
QTabBar::tab:selected {{
    background-color: #1E1E25;
    color: #F4F1EC;
    border-color: #363642;
}}
QFrame#SettingsCard {{
    background-color: #17171C;
    border: 1px solid #26262F;
    border-radius: 11px;
}}
QPushButton {{
    background-color: #1C1C22;
    border: 1px solid #2E2E38;
    border-radius: 9px;
    padding: 6px 12px;
    color: #F4F1EC;
    font-weight: 500;
}}
QPushButton:hover {{
    background-color: #26262E;
}}
QPushButton[primary="true"] {{
    background-color: #E07A5F;
    border-color: #F29C85;
    color: #111114;
    font-weight: 700;
}}
QComboBox {{
    background-color: #151519;
    border: 1px solid #2D2D36;
    border-radius: 8px;
    padding: 5px 10px;
}}
QProgressBar {{
    background-color: #151519;
    border: 1px solid #282832;
    border-radius: 5px;
    height: 10px;
    text-align: center;
}}
QProgressBar::chunk {{
    background-color: #2A9D8F;
    border-radius: 4px;
}}
QScrollArea {{
    border: none;
    background: transparent;
}}
QScrollBar:vertical {{
    background: transparent;
    width: 5px;
    margin: 2px 0px;
}}
QScrollBar::handle:vertical {{
    background: #303039;
    border-radius: 2px;
    min-height: 20px;
}}
QScrollBar::add-line:vertical, QScrollBar::sub-line:vertical {{
    height: 0px;
}}
"""


def _draw_vector_icon(kind: str, color: str = "#ECE8E1", size: int = 16) -> QIcon:
    """Render crisp minimal vector icons via QPainter."""
    pm = QPixmap(size, size)
    pm.fill(Qt.GlobalColor.transparent)
    p = QPainter(pm)
    p.setRenderHint(QPainter.RenderHint.Antialiasing)
    pen = QPen(QColor(color))
    pen.setWidthF(1.65)
    pen.setCapStyle(Qt.PenCapStyle.RoundCap)
    pen.setJoinStyle(Qt.PenJoinStyle.RoundJoin)
    p.setPen(pen)

    s = float(size)
    if kind == "mic":
        p.drawRoundedRect(QRectF(s * 0.34, s * 0.14, s * 0.32, s * 0.44), s * 0.16, s * 0.16)
        path = QPainterPath()
        path.arcMoveTo(QRectF(s * 0.22, s * 0.28, s * 0.56, s * 0.44), 195)
        path.arcTo(QRectF(s * 0.22, s * 0.28, s * 0.56, s * 0.44), 195, 150)
        p.drawPath(path)
        p.drawLine(int(s * 0.5), int(s * 0.72), int(s * 0.5), int(s * 0.88))
        p.drawLine(int(s * 0.36), int(s * 0.88), int(s * 0.64), int(s * 0.88))
    elif kind == "dictate":
        p.drawLine(int(s * 0.22), int(s * 0.78), int(s * 0.30), int(s * 0.56))
        p.drawLine(int(s * 0.30), int(s * 0.56), int(s * 0.68), int(s * 0.18))
        p.drawLine(int(s * 0.68), int(s * 0.18), int(s * 0.82), int(s * 0.32))
        p.drawLine(int(s * 0.82), int(s * 0.32), int(s * 0.44), int(s * 0.70))
        p.drawLine(int(s * 0.44), int(s * 0.70), int(s * 0.22), int(s * 0.78))
    elif kind == "expand":
        p.drawLine(int(s * 0.26), int(s * 0.40), int(s * 0.50), int(s * 0.64))
        p.drawLine(int(s * 0.50), int(s * 0.64), int(s * 0.74), int(s * 0.40))
    elif kind == "collapse":
        p.drawLine(int(s * 0.26), int(s * 0.62), int(s * 0.50), int(s * 0.38))
        p.drawLine(int(s * 0.50), int(s * 0.38), int(s * 0.74), int(s * 0.62))
    elif kind == "settings":
        p.drawEllipse(QRectF(s * 0.34, s * 0.34, s * 0.32, s * 0.32))
        for deg in range(0, 360, 45):
            rad = math.radians(deg)
            x1 = s * 0.5 + math.cos(rad) * (s * 0.26)
            y1 = s * 0.5 + math.sin(rad) * (s * 0.26)
            x2 = s * 0.5 + math.cos(rad) * (s * 0.38)
            y2 = s * 0.5 + math.sin(rad) * (s * 0.38)
            p.drawLine(int(x1), int(y1), int(x2), int(y2))
    elif kind == "screen":
        p.drawRoundedRect(QRectF(s * 0.16, s * 0.22, s * 0.68, s * 0.46), 2.5, 2.5)
        p.drawLine(int(s * 0.36), int(s * 0.82), int(s * 0.64), int(s * 0.82))
        p.drawLine(int(s * 0.50), int(s * 0.68), int(s * 0.50), int(s * 0.82))
    elif kind == "send":
        p.drawLine(int(s * 0.50), int(s * 0.78), int(s * 0.50), int(s * 0.24))
        p.drawLine(int(s * 0.28), int(s * 0.44), int(s * 0.50), int(s * 0.22))
        p.drawLine(int(s * 0.72), int(s * 0.44), int(s * 0.50), int(s * 0.22))

    p.end()
    return QIcon(pm)


def _tint_mascot_eyes(pixmap: QPixmap, eye_hex: str) -> QPixmap:
    """Tint bright white eye pixels on the mascot sprite to `eye_hex` (e.g. `#FFFFFF`, `#60A5FA`)."""
    if not eye_hex or eye_hex.upper() == "#FFFFFF":
        return pixmap
    target = QColor(eye_hex)
    if not target.isValid():
        return pixmap
    img = pixmap.toImage().convertToFormat(QImage.Format.Format_ARGB32)
    w, h = img.width(), img.height()
    tr, tg, tb = target.red(), target.green(), target.blue()
    for y in range(h):
        for x in range(w):
            c = img.pixelColor(x, y)
            if c.alpha() > 40 and c.red() > 195 and c.green() > 195 and c.blue() > 195:
                img.setPixelColor(x, y, QColor(tr, tg, tb, c.alpha()))
    return QPixmap.fromImage(img)


class MascotFaceWidget(QLabel):
    """Displays Nue's animated HeyNixi cloud mascot with customizable character & eye color."""

    def __init__(
        self,
        paths: RuntimePaths,
        size: int = 28,
        eye_color: str = "#FFFFFF",
        character: str = "glow",
        parent: Optional[QWidget] = None,
    ) -> None:
        super().__init__(parent)
        self.paths = paths
        self.icon_size = size
        self._eye_color = eye_color
        self._character = character
        self.setFixedSize(size, size)
        self.setAlignment(Qt.AlignmentFlag.AlignCenter)
        self._mood = "idle"
        self._frames: dict[str, list[QPixmap]] = {}
        self._frame_idx = 0
        self._load_moods()

        self._anim_timer = QTimer(self)
        self._anim_timer.setInterval(85)
        self._anim_timer.timeout.connect(self._tick_frame)
        self._anim_timer.start()
        self.set_mood("idle")

    def set_appearance(self, eye_color: str, character: str) -> None:
        if eye_color == self._eye_color and character == self._character:
            return
        self._eye_color = eye_color
        self._character = character
        self._frames.clear()
        self._load_moods()
        self.set_mood(self._mood)

    def _draw_minimal_eyes(self, mood: str) -> QPixmap:
        pm = QPixmap(self.icon_size, self.icon_size)
        pm.fill(Qt.GlobalColor.transparent)
        p = QPainter(pm)
        p.setRenderHint(QPainter.RenderHint.Antialiasing)
        eye_col = QColor(self._eye_color)
        if mood == "listening":
            eye_col = QColor("#E07A5F")
        elif mood == "error":
            eye_col = QColor("#F28B82")
        elif mood == "success":
            eye_col = QColor("#52C4B6")
        p.setBrush(eye_col)
        p.setPen(Qt.PenStyle.NoPen)
        s = float(self.icon_size)
        p.drawRoundedRect(QRectF(s * 0.24, s * 0.26, s * 0.18, s * 0.46), s * 0.09, s * 0.09)
        p.drawRoundedRect(QRectF(s * 0.58, s * 0.26, s * 0.18, s * 0.46), s * 0.09, s * 0.09)
        p.end()
        return pm

    def _load_moods(self) -> None:
        if self._character == "minimal":
            for mood in ("idle", "listening", "thinking", "speaking", "writing", "success", "error", "waiting"):
                self._frames[mood] = [self._draw_minimal_eyes(mood)]
            return

        pack = self.paths.face_pack_dir
        if not pack.is_dir():
            for mood in ("idle", "listening", "thinking", "speaking", "writing", "success", "error", "waiting"):
                self._frames[mood] = [self._draw_minimal_eyes(mood)]
            return

        for mood in ("idle", "listening", "thinking", "speaking", "writing", "success", "error", "waiting"):
            mdir = pack / mood
            if not mdir.is_dir():
                continue
            pixmaps: list[QPixmap] = []
            pngs = sorted(mdir.glob("frame_*.png"))
            if len(pngs) > 24:
                step = max(1, len(pngs) // 24)
                pngs = pngs[::step][:24]
            for p in pngs:
                pm = QPixmap(str(p))
                if not pm.isNull():
                    scaled = pm.scaled(
                        self.icon_size,
                        self.icon_size,
                        Qt.AspectRatioMode.KeepAspectRatio,
                        Qt.TransformationMode.SmoothTransformation,
                    )
                    pixmaps.append(_tint_mascot_eyes(scaled, self._eye_color))
            if pixmaps:
                self._frames[mood] = pixmaps

    def set_mood(self, mood: str) -> None:
        mapped = "writing" if mood == "working" else mood
        if mapped not in self._frames:
            mapped = "idle"
        self._mood = mapped
        self._frame_idx = 0
        frames = self._frames.get(self._mood)
        if frames:
            self.setPixmap(frames[0])
        else:
            self.setText("●")

    def _tick_frame(self) -> None:
        frames = self._frames.get(self._mood)
        if frames and len(frames) > 1:
            self._frame_idx = (self._frame_idx + 1) % len(frames)
            self.setPixmap(frames[self._frame_idx])


class KeybindCaptureButton(QPushButton):
    """Interactive keybind recorder supporting Right Ctrl, Right Alt, F1-F12, and combos."""

    keybind_changed = Signal(str)

    # Windows VK codes for right/left modifier distinction
    _WIN_VK_NAMES: dict[int, str] = {
        0xA2: "left ctrl",
        0xA3: "right ctrl",
        0xA4: "left alt",
        0xA5: "right alt",
        0xA0: "left shift",
        0xA1: "right shift",
        0x14: "caps lock",
        0x91: "scroll lock",
        0x13: "pause",
        0x2D: "insert",
        0x2E: "delete",
        0x24: "home",
        0x23: "end",
        0x21: "page up",
        0x22: "page down",
        0x20: "space",
    }

    def __init__(
        self,
        initial_spec: str,
        on_recording_state=None,
        parent: Optional[QWidget] = None,
    ) -> None:
        super().__init__(parent)
        self.setObjectName("KeybindBtn")
        self._spec = (initial_spec or "").strip().lower()
        self._recording = False
        self._on_recording_state = on_recording_state
        self._update_label()
        self.clicked.connect(self._start_recording)

    def spec(self) -> str:
        return self._spec

    def set_spec(self, spec: str) -> None:
        self._spec = (spec or "").strip().lower()
        self._stop_recording()
        self._update_label()

    def _update_label(self) -> None:
        if self._recording:
            self.setText("Press any key...")
        else:
            self.setText(format_hotkey_label(self._spec))

    def _start_recording(self) -> None:
        self._recording = True
        self.setProperty("recording", True)
        self.style().unpolish(self)
        self.style().polish(self)
        self._update_label()
        self.setFocus(Qt.FocusReason.MouseFocusReason)
        self.grabKeyboard()
        if self._on_recording_state is not None:
            self._on_recording_state(True)

    def _stop_recording(self) -> None:
        if not self._recording:
            return
        self._recording = False
        self.releaseKeyboard()
        self.setProperty("recording", False)
        self.style().unpolish(self)
        self.style().polish(self)
        self._update_label()
        if self._on_recording_state is not None:
            self._on_recording_state(False)

    def keyPressEvent(self, event: QKeyEvent) -> None:
        if not self._recording:
            super().keyPressEvent(event)
            return

        key = event.key()
        if key == Qt.Key.Key_Escape:
            self._stop_recording()
            event.accept()
            return
        if key == Qt.Key.Key_Backspace:
            self._spec = ""
            self._stop_recording()
            self.keybind_changed.emit(self._spec)
            event.accept()
            return

        # Distinguish Left/Right Ctrl/Alt/Shift on Windows using nativeVirtualKey / scanCode
        vk = int(event.nativeVirtualKey())
        sc = int(event.nativeScanCode())
        if sys.platform == "win32":
            # Extended key bit or specific scan codes for Right Ctrl / Right Alt / Right Shift
            if vk == 0x11:  # generic VK_CONTROL
                vk = 0xA3 if sc in (0x11D, 285) else 0xA2
            elif vk == 0x12:  # generic VK_MENU (Alt)
                vk = 0xA5 if sc in (0x138, 312) else 0xA4
            elif vk == 0x10:  # generic VK_SHIFT
                vk = 0xA1 if sc in (0x36, 54) else 0xA0

        if vk in self._WIN_VK_NAMES:
            # Bare modifier / special key (e.g. Right Ctrl, Right Alt)
            self._spec = self._WIN_VK_NAMES[vk]
            self._stop_recording()
            self.keybind_changed.emit(self._spec)
            event.accept()
            return

        # Function keys F1-F24
        if Qt.Key.Key_F1 <= key <= Qt.Key.Key_F24:
            fnum = key - Qt.Key.Key_F1 + 1
            mods = self._modifier_prefixes(event)
            self._spec = "+".join(mods + [f"f{fnum}"])
            self._stop_recording()
            self.keybind_changed.emit(self._spec)
            event.accept()
            return

        # Letter / digit / punctuation (require modifier or accept combo)
        text = QKeySequence(key).toString().strip().lower()
        if text:
            mods = self._modifier_prefixes(event)
            self._spec = "+".join(mods + [text])
            self._stop_recording()
            self.keybind_changed.emit(self._spec)
            event.accept()
            return

        event.accept()

    @staticmethod
    def _modifier_prefixes(event: QKeyEvent) -> list[str]:
        mods: list[str] = []
        m = event.modifiers()
        if m & Qt.KeyboardModifier.ControlModifier:
            mods.append("ctrl")
        if m & Qt.KeyboardModifier.AltModifier:
            mods.append("alt")
        if m & Qt.KeyboardModifier.ShiftModifier:
            mods.append("shift")
        return mods


class ActionSafetyOverlay(QWidget):
    """Compact always-on-top stop pill shown during active desktop actions."""

    stop_requested = Signal()

    def __init__(self) -> None:
        super().__init__(
            None,
            Qt.WindowType.FramelessWindowHint
            | Qt.WindowType.WindowStaysOnTopHint
            | Qt.WindowType.Tool,
        )
        self.setAttribute(Qt.WidgetAttribute.WA_TranslucentBackground)
        self.setStyleSheet(_build_pill_stylesheet("#000000"))

        outer = QVBoxLayout(self)
        outer.setContentsMargins(6, 6, 6, 6)

        frame = QFrame()
        frame.setObjectName("NotchShell")
        row = QHBoxLayout(frame)
        row.setContentsMargins(14, 7, 10, 7)
        row.setSpacing(10)

        self._dot = QLabel("●")
        self._dot.setStyleSheet("color: #E07A5F; font-size: 13px;")
        self._label = QLabel("Working...")
        self._label.setStyleSheet("font-weight: 600; color: #F4F1EC;")

        self._stop_btn = QPushButton("Stop")
        self._stop_btn.setObjectName("StopButton")
        self._stop_btn.setToolTip("Stop immediately (or press Escape twice)")
        self._stop_btn.clicked.connect(self.stop_requested.emit)

        row.addWidget(self._dot)
        row.addWidget(self._label)
        row.addWidget(self._stop_btn)
        outer.addWidget(frame)

    def show_status(self, text: str) -> None:
        self._label.setText(text or "Working...")
        self.adjustSize()
        screen = QApplication.primaryScreen()
        if screen is not None:
            geo = screen.availableGeometry()
            x = geo.center().x() - self.width() // 2
            y = geo.bottom() - self.height() - 28
            self.move(x, y)
        self.show()
        self.raise_()


class Tier3ConfirmDialog(QDialog):
    """Mandatory >=3.0-second review countdown confirmation for irreversible Tier-3 actions."""

    def __init__(
        self,
        request: Tier3ConfirmationRequest,
        gate: Tier3Gate,
        parent: Optional[QWidget] = None,
    ) -> None:
        super().__init__(parent)
        self.request = request
        self.gate = gate
        self.approved = False

        self.setWindowTitle("Confirm Irreversible Action — Nue Safety Gate")
        self.setModal(True)
        self.setMinimumWidth(440)
        self.setStyleSheet(_build_pill_stylesheet("#000000"))

        layout = QVBoxLayout(self)
        layout.setSpacing(12)
        layout.setContentsMargins(18, 18, 18, 18)

        header = QLabel("Safety Confirmation Required")
        header.setStyleSheet("font-size: 15px; font-weight: 700; color: #F28B82;")
        layout.addWidget(header)

        desc = QLabel(
            "This action may submit, send, publish, or delete data outside Nue. "
            "Review carefully before confirming."
        )
        desc.setWordWrap(True)
        desc.setStyleSheet("color: #CFC7BC;")
        layout.addWidget(desc)

        card = QFrame()
        card.setObjectName("SettingsCard")
        card_lay = QVBoxLayout(card)
        card_lay.setContentsMargins(12, 10, 12, 10)
        card_lay.setSpacing(6)

        card_lay.addWidget(QLabel(f"<b>Action:</b> {request.summary}"))
        if request.target_window:
            card_lay.addWidget(QLabel(f"<b>Target Window:</b> {request.target_window}"))
        if request.text_preview:
            preview = QLabel(f"<b>Preview:</b> {request.text_preview}")
            preview.setWordWrap(True)
            preview.setStyleSheet("color: #D8D1C7;")
            card_lay.addWidget(preview)
        layout.addWidget(card)

        btn_row = QHBoxLayout()
        btn_row.addStretch(1)

        cancel_btn = QPushButton("Cancel")
        cancel_btn.clicked.connect(self.reject)
        btn_row.addWidget(cancel_btn)

        self._confirm_btn = QPushButton("Confirm (3s)")
        self._confirm_btn.setEnabled(False)
        self._confirm_btn.setObjectName("StopButton")
        self._confirm_btn.clicked.connect(self._on_confirm_clicked)
        btn_row.addWidget(self._confirm_btn)
        layout.addLayout(btn_row)

        self._timer = QTimer(self)
        self._timer.setInterval(100)
        self._timer.timeout.connect(self._tick_countdown)
        self._timer.start()
        self._tick_countdown()

    def _tick_countdown(self) -> None:
        rem = self.gate.remaining_seconds(self.request)
        if rem > 0.0:
            self._confirm_btn.setEnabled(False)
            self._confirm_btn.setText(f"Confirm ({int(rem + 0.99)}s)")
        else:
            self._confirm_btn.setEnabled(True)
            self._confirm_btn.setText("Confirm")
            self._timer.stop()

    def _on_confirm_clicked(self) -> None:
        ok, _ = self.gate.confirm(self.request)
        if ok:
            self.approved = True
            self.accept()


class SettingsDialog(QDialog):
    """OG HeyNixi-style tabbed Settings dialog with real working Keybinds, Look, Mic Test, and 10 Kokoro Voices."""

    history_cleared = Signal()
    _mic_level_signal = Signal(int, str)

    def __init__(
        self,
        settings_store: SettingsStore,
        tts_engine: KokoroTTSEngine,
        hotkey_mgr: GlobalHotkeyManager,
        on_clear_history,
        on_reset_position,
        on_live_opacity,
        parent: Optional[QWidget] = None,
    ) -> None:
        super().__init__(parent)
        self.settings_store = settings_store
        self.tts_engine = tts_engine
        self.hotkey_mgr = hotkey_mgr
        self._on_clear_history = on_clear_history
        self._on_reset_position = on_reset_position
        self._on_live_opacity = on_live_opacity

        s = settings_store.settings
        self._selected_voice_id = s.kokoro_voice
        self._hud_color = s.hud_color
        self._hud_eyes = s.hud_eyes
        self._test_pipeline: Optional[AudioCapturePipeline] = None

        self.setWindowTitle(f"{APP_NAME} Settings")
        self.setMinimumSize(540, 620)
        self.setStyleSheet(_build_pill_stylesheet(s.hud_color))
        self._mic_level_signal.connect(self._on_mic_test_level)

        root = QVBoxLayout(self)
        root.setContentsMargins(14, 14, 14, 14)
        root.setSpacing(10)

        self.tabs = QTabWidget()
        self.tabs.addTab(self._build_general_tab(s), "General && Look")
        self.tabs.addTab(self._build_hotkeys_tab(s), "Trigger && Hotkeys")
        self.tabs.addTab(self._build_voice_tab(s), "Voice && Speech")
        self.tabs.addTab(self._build_privacy_tab(s), "AI && Privacy")
        root.addWidget(self.tabs, 1)

        footer = QHBoxLayout()
        footer.addStretch(1)
        cancel_btn = QPushButton("Cancel")
        cancel_btn.clicked.connect(self.reject)
        save_btn = QPushButton("Save Settings")
        save_btn.setProperty("primary", True)
        save_btn.clicked.connect(self._save_and_close)
        footer.addWidget(cancel_btn)
        footer.addWidget(save_btn)
        root.addLayout(footer)

    def _wrap_scroll(self, inner: QWidget) -> QScrollArea:
        sc = QScrollArea()
        sc.setWidgetResizable(True)
        sc.setWidget(inner)
        return sc

    # ── Tab 1: General & Look (OG HeyNixi pill appearance & behavior) ──
    def _build_general_tab(self, s: NueSettings) -> QWidget:
        w = QWidget()
        lay = QVBoxLayout(w)
        lay.setContentsMargins(12, 12, 12, 12)
        lay.setSpacing(12)

        # Look & Pill Card
        look_card = QFrame()
        look_card.setObjectName("SettingsCard")
        ll = QVBoxLayout(look_card)
        ll.setContentsMargins(14, 12, 14, 12)
        ll.setSpacing(10)

        h = QLabel("Pill & Mascot Appearance")
        h.setStyleSheet("font-size: 13.5px; font-weight: 700;")
        ll.addWidget(h)

        # Character style
        char_row = QHBoxLayout()
        char_row.addWidget(QLabel("Mascot Character:"))
        self._char_combo = QComboBox()
        for val, label in [("glow", "Glow (OG Cloud)"), ("bloub", "Bloub"), ("minimal", "Minimal Eyes")]:
            self._char_combo.addItem(label, val)
        idx = self._char_combo.findData(s.hud_character)
        if idx >= 0:
            self._char_combo.setCurrentIndex(idx)
        char_row.addWidget(self._char_combo, 1)
        ll.addLayout(char_row)

        # Pill & Eye Colors
        col_row = QHBoxLayout()
        col_row.addWidget(QLabel("Pill Color:"))
        self._pill_col_btn = QPushButton(self._hud_color)
        self._pill_col_btn.clicked.connect(self._pick_hud_color)
        self._style_swatch(self._pill_col_btn, self._hud_color)
        col_row.addWidget(self._pill_col_btn)

        col_row.addSpacing(12)
        col_row.addWidget(QLabel("Eye Color:"))
        self._eye_col_btn = QPushButton(self._hud_eyes)
        self._eye_col_btn.clicked.connect(self._pick_eye_color)
        self._style_swatch(self._eye_col_btn, self._hud_eyes)
        col_row.addWidget(self._eye_col_btn)
        col_row.addStretch(1)
        ll.addLayout(col_row)

        # Opacity slider (30% - 100%, live preview)
        op_row = QHBoxLayout()
        self._op_lbl = QLabel(f"Pill Opacity: {int(round(s.opacity * 100))}%")
        self._op_slider = QSlider(Qt.Orientation.Horizontal)
        self._op_slider.setMinimum(30)
        self._op_slider.setMaximum(100)
        self._op_slider.setValue(int(round(s.opacity * 100)))
        self._op_slider.valueChanged.connect(self._on_opacity_dragged)
        op_row.addWidget(self._op_lbl)
        op_row.addWidget(self._op_slider, 1)
        ll.addLayout(op_row)

        self._rest_chk = QCheckBox("Idle dock (shrink to minimal Dynamic Island pill when resting)")
        self._rest_chk.setChecked(s.hud_rest)
        ll.addWidget(self._rest_chk)

        self._mascot_chk = QCheckBox("Show Nue mascot face in pill")
        self._mascot_chk.setChecked(s.hud_mascot)
        ll.addWidget(self._mascot_chk)

        self._fullscreen_chk = QCheckBox("Hide resting pill during full-screen games & videos")
        self._fullscreen_chk.setChecked(s.hud_hide_fullscreen)
        ll.addWidget(self._fullscreen_chk)

        self._music_chk = QCheckBox("Show Now Playing music controls in pill")
        self._music_chk.setChecked(s.hud_music)
        ll.addWidget(self._music_chk)

        pos_row = QHBoxLayout()
        reset_pos_btn = QPushButton("Reset Pill to Top-Center")
        reset_pos_btn.clicked.connect(self._on_reset_position)
        pos_row.addWidget(reset_pos_btn)
        pos_row.addStretch(1)
        ll.addLayout(pos_row)

        lay.addWidget(look_card)

        # System & Personalization Card
        sys_card = QFrame()
        sys_card.setObjectName("SettingsCard")
        sl = QVBoxLayout(sys_card)
        sl.setContentsMargins(14, 12, 14, 12)
        sl.setSpacing(10)

        sh = QLabel("System & Personalization")
        sh.setStyleSheet("font-size: 13.5px; font-weight: 700;")
        sl.addWidget(sh)

        self._startup_chk = QCheckBox("Start Nue automatically with Windows")
        self._startup_chk.setChecked(s.start_with_windows)
        sl.addWidget(self._startup_chk)

        addr_row = QHBoxLayout()
        addr_row.addWidget(QLabel("Address Title:"))
        self._addr_combo = QComboBox()
        for val, label in [("sir", "Sir"), ("ma'am", "Ma'am"), ("none", "None")]:
            self._addr_combo.addItem(label, val)
        aidx = self._addr_combo.findData(s.address_title)
        if aidx >= 0:
            self._addr_combo.setCurrentIndex(aidx)
        addr_row.addWidget(self._addr_combo, 1)
        sl.addLayout(addr_row)

        br_row = QHBoxLayout()
        br_row.addWidget(QLabel("Default Browser:"))
        self._browser_combo = QComboBox()
        for val, label in [
            ("zen", "Zen Browser"),
            ("chrome", "Google Chrome"),
            ("edge", "Microsoft Edge"),
            ("firefox", "Firefox"),
            ("brave", "Brave"),
            ("system", "System Default"),
        ]:
            self._browser_combo.addItem(label, val)
        bidx = self._browser_combo.findData(s.default_browser)
        if bidx >= 0:
            self._browser_combo.setCurrentIndex(bidx)
        br_row.addWidget(self._browser_combo, 1)
        sl.addLayout(br_row)

        lay.addWidget(sys_card)
        lay.addStretch(1)
        return self._wrap_scroll(w)

    # ── Tab 2: Trigger & Hotkeys (OG Keybinds — Live Global Windows Hook) ──
    def _build_hotkeys_tab(self, s: NueSettings) -> QWidget:
        w = QWidget()
        lay = QVBoxLayout(w)
        lay.setContentsMargins(12, 12, 12, 12)
        lay.setSpacing(12)

        card = QFrame()
        card.setObjectName("SettingsCard")
        cl = QVBoxLayout(card)
        cl.setContentsMargins(14, 12, 14, 12)
        cl.setSpacing(10)

        h = QLabel("Global Keyboard Shortcuts")
        h.setStyleSheet("font-size: 13.5px; font-weight: 700;")
        cl.addWidget(h)

        sub = QLabel(
            "Click any button, then press your desired key (supports Right Ctrl, Right Alt, "
            "F1–F12, and combos like Ctrl+Space). Press Esc to cancel or Backspace to clear."
        )
        sub.setWordWrap(True)
        sub.setStyleSheet("color: #9F9A93; font-size: 11.5px;")
        cl.addWidget(sub)

        def _kb_row(label: str, initial: str) -> KeybindCaptureButton:
            row = QHBoxLayout()
            row.addWidget(QLabel(label), 1)
            btn = KeybindCaptureButton(
                initial,
                on_recording_state=lambda rec: self.hotkey_mgr.set_suspended(rec),
            )
            row.addWidget(btn)
            cl.addLayout(row)
            return btn

        self._ptt_btn = _kb_row("Push-to-Talk / Voice Trigger:", s.ptt_key)

        mode_row = QHBoxLayout()
        mode_row.addWidget(QLabel("Push-to-Talk Mode:"), 1)
        self._ptt_mode_combo = QComboBox()
        self._ptt_mode_combo.addItem("Toggle (press to start / stop)", "toggle")
        self._ptt_mode_combo.addItem("Hold (hold key while speaking)", "hold")
        midx = self._ptt_mode_combo.findData(s.ptt_mode)
        if midx >= 0:
            self._ptt_mode_combo.setCurrentIndex(midx)
        mode_row.addWidget(self._ptt_mode_combo)
        cl.addLayout(mode_row)

        self._dict_btn = _kb_row("Dictation Toggle Key:", s.dictation_key)

        dstyle_row = QHBoxLayout()
        dstyle_row.addWidget(QLabel("Dictation Style:"), 1)
        self._dict_mode_combo = QComboBox()
        self._dict_mode_combo.addItem("Clean (auto-punctuate & remove stutters)", "clean")
        self._dict_mode_combo.addItem("Exact (verbatim)", "exact")
        self._dict_mode_combo.addItem("Polished (AI-refined)", "polished")
        didx = self._dict_mode_combo.findData(s.dictation_mode)
        if didx >= 0:
            self._dict_mode_combo.setCurrentIndex(didx)
        dstyle_row.addWidget(self._dict_mode_combo)
        cl.addLayout(dstyle_row)

        self._cmd_btn = _kb_row("Command Mode Key:", s.command_toggle_key)
        self._panel_btn = _kb_row("Expand / Collapse Pill Panel:", s.panel_key)
        self._write_btn = _kb_row("Quick Write / Ask Shortcut:", s.write_key)

        reset_kb_row = QHBoxLayout()
        reset_kb_btn = QPushButton("Restore OG Default Keybinds")
        reset_kb_btn.clicked.connect(self._reset_default_keybinds)
        reset_kb_row.addWidget(reset_kb_btn)
        reset_kb_row.addStretch(1)
        cl.addLayout(reset_kb_row)

        lay.addWidget(card)
        lay.addStretch(1)
        return self._wrap_scroll(w)

    # ── Tab 3: Voice, Microphone & Kokoro-82M 10-Voice Picker ──
    def _build_voice_tab(self, s: NueSettings) -> QWidget:
        w = QWidget()
        lay = QVBoxLayout(w)
        lay.setContentsMargins(12, 12, 12, 12)
        lay.setSpacing(12)

        # Microphone & Speech Input Card
        mic_card = QFrame()
        mic_card.setObjectName("SettingsCard")
        ml = QVBoxLayout(mic_card)
        ml.setContentsMargins(14, 12, 14, 12)
        ml.setSpacing(10)

        mh = QLabel("Microphone & Speech Recognition (Moonshine 123M Offline)")
        mh.setStyleSheet("font-size: 13.5px; font-weight: 700;")
        ml.addWidget(mh)

        mic_row = QHBoxLayout()
        mic_row.addWidget(QLabel("Microphone:"))
        self._mic_combo = QComboBox()
        self._mic_combo.addItem("System Default", None)
        for dev in list_input_devices():
            self._mic_combo.addItem(f"{dev.name} ({dev.hostapi})", dev.index)
        if s.mic_device is not None:
            for i in range(self._mic_combo.count()):
                if self._mic_combo.itemData(i) == s.mic_device:
                    self._mic_combo.setCurrentIndex(i)
                    break
        mic_row.addWidget(self._mic_combo, 1)
        self._test_mic_btn = QPushButton("Test Mic")
        self._test_mic_btn.setObjectName("SmallActionBtn")
        self._test_mic_btn.clicked.connect(self._toggle_mic_test)
        mic_row.addWidget(self._test_mic_btn)
        ml.addLayout(mic_row)

        self._mic_meter = QProgressBar()
        self._mic_meter.setRange(0, 100)
        self._mic_meter.setValue(0)
        self._mic_meter.setTextVisible(False)
        ml.addWidget(self._mic_meter)

        self._mic_status_lbl = QLabel("Click Test Mic to verify live audio capture.")
        self._mic_status_lbl.setStyleSheet("color: #9F9A93; font-size: 11px;")
        ml.addWidget(self._mic_status_lbl)

        # Pause / stutter tolerance slider
        pause_row = QHBoxLayout()
        self._pause_lbl = QLabel(f"Pause / Stutter Tolerance: {s.pause_tolerance_ms / 1000.0:.2f}s")
        self._pause_slider = QSlider(Qt.Orientation.Horizontal)
        self._pause_slider.setMinimum(600)
        self._pause_slider.setMaximum(2500)
        self._pause_slider.setSingleStep(50)
        self._pause_slider.setValue(s.pause_tolerance_ms)
        self._pause_slider.valueChanged.connect(
            lambda v: self._pause_lbl.setText(f"Pause / Stutter Tolerance: {v / 1000.0:.2f}s")
        )
        pause_row.addWidget(self._pause_lbl)
        pause_row.addWidget(self._pause_slider, 1)
        ml.addLayout(pause_row)

        # Wake phrase
        wake_row = QHBoxLayout()
        self._wake_chk = QCheckBox("Wake Phrase:")
        self._wake_chk.setChecked(s.wake_word_enabled)
        self._wake_edit = QLineEdit(s.wake_phrase)
        self._wake_edit.setPlaceholderText("Hey Nue")
        wake_row.addWidget(self._wake_chk)
        wake_row.addWidget(self._wake_edit, 1)
        ml.addLayout(wake_row)

        lay.addWidget(mic_card)

        # Offline Kokoro-82M 10-Voice Card
        voice_card = QFrame()
        voice_card.setObjectName("SettingsCard")
        vlay = QVBoxLayout(voice_card)
        vlay.setContentsMargins(14, 12, 14, 12)
        vlay.setSpacing(6)

        vh = QLabel("Voice Narration (Offline Kokoro-82M)")
        vh.setStyleSheet("font-size: 13.5px; font-weight: 700;")
        vlay.addWidget(vh)

        self._speak_chk = QCheckBox("Read out AI replies automatically as soon as they finish")
        self._speak_chk.setChecked(s.speak_replies)
        vlay.addWidget(self._speak_chk)

        speed_row = QHBoxLayout()
        self._speed_lbl = QLabel(f"Speech Speed: {s.speech_speed:.2f}x")
        self._speed_slider = QSlider(Qt.Orientation.Horizontal)
        self._speed_slider.setMinimum(75)
        self._speed_slider.setMaximum(140)
        self._speed_slider.setValue(int(round(s.speech_speed * 100)))
        self._speed_slider.valueChanged.connect(
            lambda v: self._speed_lbl.setText(f"Speech Speed: {v / 100.0:.2f}x")
        )
        speed_row.addWidget(self._speed_lbl)
        speed_row.addWidget(self._speed_slider, 1)
        vlay.addLayout(speed_row)

        self._voice_group = QButtonGroup(self)
        self._voice_group.setExclusive(True)
        grouped = voices_by_gender()
        for gender in ("Female", "Male"):
            g_lbl = QLabel(f"{gender} ({len(grouped[gender])})")
            g_lbl.setStyleSheet("font-weight: 700; color: #E07A5F; margin-top: 6px;")
            vlay.addWidget(g_lbl)
            for spec in grouped[gender]:
                row_w = QWidget()
                row_l = QHBoxLayout(row_w)
                row_l.setContentsMargins(4, 2, 4, 2)
                row_l.setSpacing(8)
                radio = QRadioButton(f"{spec.label}  —  {spec.accent}")
                radio.setProperty("voice_id", spec.voice_id)
                if spec.voice_id == self._selected_voice_id:
                    radio.setChecked(True)
                radio.toggled.connect(lambda checked, vid=spec.voice_id: self._select_voice(vid, checked))
                self._voice_group.addButton(radio)
                preview_btn = QPushButton("Preview")
                preview_btn.setObjectName("SmallActionBtn")
                preview_btn.setFixedWidth(72)
                preview_btn.clicked.connect(lambda _=False, vid=spec.voice_id: self._preview_voice(vid))
                row_l.addWidget(radio, 1)
                row_l.addWidget(preview_btn, 0)
                vlay.addWidget(row_w)

        lay.addWidget(voice_card)
        lay.addStretch(1)
        return self._wrap_scroll(w)

    # ── Tab 4: AI Mode & Privacy ──
    def _build_privacy_tab(self, s: NueSettings) -> QWidget:
        w = QWidget()
        lay = QVBoxLayout(w)
        lay.setContentsMargins(12, 12, 12, 12)
        lay.setSpacing(12)

        card = QFrame()
        card.setObjectName("SettingsCard")
        cl = QVBoxLayout(card)
        cl.setContentsMargins(14, 12, 14, 12)
        cl.setSpacing(10)

        h = QLabel("AI Engine & Privacy")
        h.setStyleSheet("font-size: 13.5px; font-weight: 700;")
        cl.addWidget(h)

        self._offline_chk = QCheckBox("Offline-Only Mode (block cloud Kilo model & force local Ollama)")
        self._offline_chk.setChecked(s.offline_only)
        cl.addWidget(self._offline_chk)

        hist_row = QHBoxLayout()
        hist_row.addWidget(QLabel("Keep Local History (days):"))
        self._hist_spin = QSpinBox()
        self._hist_spin.setRange(1, 365)
        self._hist_spin.setValue(s.history_days)
        hist_row.addWidget(self._hist_spin)
        hist_row.addStretch(1)
        cl.addLayout(hist_row)

        clear_row = QHBoxLayout()
        clear_btn = QPushButton("Clear Nue Conversation History")
        clear_btn.clicked.connect(self._handle_clear_history)
        clear_row.addWidget(clear_btn)
        clear_row.addStretch(1)
        cl.addLayout(clear_row)

        lay.addWidget(card)
        lay.addStretch(1)
        return self._wrap_scroll(w)

    @staticmethod
    def _style_swatch(btn: QPushButton, hex_col: str) -> None:
        c = QColor(hex_col)
        lum = 0.299 * c.red() + 0.587 * c.green() + 0.114 * c.blue()
        fg = "#111114" if lum > 140 else "#F4F1EC"
        btn.setText(hex_col.upper())
        btn.setStyleSheet(
            f"background-color: {hex_col}; color: {fg}; border: 1px solid #444452; "
            f"border-radius: 7px; padding: 4px 10px; font-weight: 600;"
        )

    def _pick_hud_color(self) -> None:
        c = QColorDialog.getColor(QColor(self._hud_color), self, "Choose Pill Color")
        if c.isValid():
            self._hud_color = c.name().upper()
            self._style_swatch(self._pill_col_btn, self._hud_color)

    def _pick_eye_color(self) -> None:
        c = QColorDialog.getColor(QColor(self._hud_eyes), self, "Choose Mascot Eye Color")
        if c.isValid():
            self._hud_eyes = c.name().upper()
            self._style_swatch(self._eye_col_btn, self._hud_eyes)

    def _on_opacity_dragged(self, val: int) -> None:
        self._op_lbl.setText(f"Pill Opacity: {val}%")
        if self._on_live_opacity is not None:
            self._on_live_opacity(val / 100.0)

    def _reset_default_keybinds(self) -> None:
        self._ptt_btn.set_spec("right ctrl")
        self._ptt_mode_combo.setCurrentIndex(0)
        self._dict_btn.set_spec("right alt")
        self._dict_mode_combo.setCurrentIndex(0)
        self._cmd_btn.set_spec("f1")
        self._panel_btn.set_spec("f9")
        self._write_btn.set_spec("ctrl+alt+w")

    def _toggle_mic_test(self) -> None:
        if self._test_pipeline is not None:
            self._stop_mic_test()
            return
        try:
            dev_idx = self._mic_combo.currentData()
            self._test_pipeline = AudioCapturePipeline(
                device_index=dev_idx,
                on_health=lambda h: self._mic_level_signal.emit(
                    min(100, int(h.rms * 650)),
                    h.warning or f"Live mic active (RMS {h.rms:.3f})",
                ),
            )
            self._test_pipeline.start(device_index=dev_idx)
            self._test_mic_btn.setText("Stop Test")
            self._mic_status_lbl.setText("Listening to microphone...")
        except Exception as exc:
            self._test_pipeline = None
            self._mic_status_lbl.setText(f"Mic error: {exc}")

    def _stop_mic_test(self) -> None:
        if self._test_pipeline is not None:
            try:
                self._test_pipeline.stop()
            except Exception:
                pass
            self._test_pipeline = None
        self._test_mic_btn.setText("Test Mic")
        self._mic_meter.setValue(0)
        self._mic_status_lbl.setText("Mic test stopped.")

    def _on_mic_test_level(self, pct: int, msg: str) -> None:
        self._mic_meter.setValue(pct)
        self._mic_status_lbl.setText(msg)

    def _select_voice(self, voice_id: str, checked: bool) -> None:
        if checked:
            self._selected_voice_id = voice_id

    def _preview_voice(self, voice_id: str) -> None:
        speed = self._speed_slider.value() / 100.0
        self.tts_engine.preview_voice(voice_id=voice_id, speed=speed)

    def _handle_clear_history(self) -> None:
        reply = QMessageBox.question(
            self,
            "Clear Nue History",
            "Delete all saved Nue conversation history? (Arch history is untouched.)",
            QMessageBox.StandardButton.Yes | QMessageBox.StandardButton.No,
        )
        if reply == QMessageBox.StandardButton.Yes:
            self._on_clear_history()
            self.history_cleared.emit()

    def _save_and_close(self) -> None:
        self._stop_mic_test()
        self.hotkey_mgr.set_suspended(False)
        self.settings_store.update(
            kokoro_voice=self._selected_voice_id,
            offline_only=self._offline_chk.isChecked(),
            speak_replies=self._speak_chk.isChecked(),
            wake_word_enabled=self._wake_chk.isChecked(),
            wake_phrase=self._wake_edit.text().strip() or "Hey Nue",
            speech_speed=round(self._speed_slider.value() / 100.0, 2),
            pause_tolerance_ms=int(self._pause_slider.value()),
            opacity=round(self._op_slider.value() / 100.0, 2),
            mic_device=self._mic_combo.currentData(),
            ptt_key=self._ptt_btn.spec(),
            ptt_mode=str(self._ptt_mode_combo.currentData()),
            dictation_key=self._dict_btn.spec(),
            dictation_mode=str(self._dict_mode_combo.currentData()),
            command_toggle_key=self._cmd_btn.spec(),
            panel_key=self._panel_btn.spec(),
            write_key=self._write_btn.spec(),
            hud_rest=self._rest_chk.isChecked(),
            hud_character=str(self._char_combo.currentData()),
            hud_color=self._hud_color,
            hud_eyes=self._hud_eyes,
            hud_mascot=self._mascot_chk.isChecked(),
            hud_hide_fullscreen=self._fullscreen_chk.isChecked(),
            hud_music=self._music_chk.isChecked(),
            start_with_windows=self._startup_chk.isChecked(),
            address_title=str(self._addr_combo.currentData()),
            default_browser=str(self._browser_combo.currentData()),
            history_days=int(self._hist_spin.value()),
        )
        self.accept()

    def reject(self) -> None:
        self._stop_mic_test()
        self.hotkey_mgr.set_suspended(False)
        if self._on_live_opacity is not None:
            self._on_live_opacity(self.settings_store.settings.opacity)
        super().reject()

    def closeEvent(self, event) -> None:
        self._stop_mic_test()
        self.hotkey_mgr.set_suspended(False)
        super().closeEvent(event)


class NueWindow(QWidget):
    """OG HeyNixi-style Dynamic Island floating pill companion window."""

    partial_received = Signal(str)
    final_received = Signal(str)
    response_ready = Signal(object)  # AgentResponse
    action_state_changed = Signal(bool, str)
    capture_state_changed = Signal(bool)
    health_updated = Signal(object)  # FrameHealth
    tts_state_changed = Signal(bool)
    mode_status_changed = Signal(str)
    tier3_requested = Signal(object, object)
    hotkey_pressed = Signal(str)
    hotkey_released = Signal(str)

    IDLE_DOCK_WIDTH = 116
    ACTIVE_PILL_WIDTH = 256
    EXPANDED_WIDTH = 432

    def __init__(
        self,
        settings_store: SettingsStore,
        db: NueDatabase,
        paths: Optional[RuntimePaths] = None,
    ) -> None:
        super().__init__(
            None,
            Qt.WindowType.FramelessWindowHint | Qt.WindowType.WindowStaysOnTopHint,
        )
        self.paths = paths or resolve_runtime_paths()
        self.settings_store = settings_store
        self.db = db

        s = settings_store.settings
        self.setAttribute(Qt.WidgetAttribute.WA_TranslucentBackground)
        self.setWindowTitle(f"{APP_NAME} {APP_VERSION}")
        self.setStyleSheet(_build_pill_stylesheet(s.hud_color))

        icon_path = self.paths.brand_dir / "notch-mark.png"
        if icon_path.is_file():
            self.setWindowIcon(QIcon(str(icon_path)))

        # Core engines (100% Nue-isolated)
        self.barge_in_guard = BargeInGuard()
        self.tts = KokoroTTSEngine(paths=self.paths, barge_in_guard=self.barge_in_guard)
        self.stt = MoonshineSTTEngine(paths=self.paths, custom_vocab=s.custom_vocab)
        self.agent = DesktopAgent(
            settings_store=self.settings_store,
            db=self.db,
            tts_engine=self.tts,
            paths=self.paths,
            on_action_state=lambda active, label: self.action_state_changed.emit(active, label),
            on_screen_capture_state=lambda active: self.capture_state_changed.emit(active),
            tier3_prompt_callback=self._prompt_tier3_blocking,
        )

        self._stt_session_gen: int = 0
        self._listening = False
        self._dictate_mode = False
        self._expanded = False
        self._hovered = False
        self._speaking = False
        self._working = False
        self._hidden_for_fullscreen = False
        self._drag_pos: Optional[QPoint] = None
        self._last_esc_ts = 0.0
        self._tier3_result: dict[str, bool] = {}

        # Utterance continuation buffer: merges speech resumed within 480 ms after a pause/stutter
        self._pending_utterance_parts: list[str] = []
        self._utterance_flush_timer = QTimer(self)
        self._utterance_flush_timer.setSingleShot(True)
        self._utterance_flush_timer.setInterval(480)
        self._utterance_flush_timer.timeout.connect(self._flush_pending_utterance)

        # Hover-out grace timer before shrinking back to the OG Dynamic Island resting pill
        self._hover_collapse_timer = QTimer(self)
        self._hover_collapse_timer.setSingleShot(True)
        self._hover_collapse_timer.setInterval(380)
        self._hover_collapse_timer.timeout.connect(self._sync_pill_mode)

        self.audio_pipeline = AudioCapturePipeline(
            device_index=s.mic_device,
            barge_in_guard=self.barge_in_guard,
            on_speech_start=self._on_speech_start,
            on_audio_chunk=self._on_audio_chunk,
            on_speech_end=self._on_speech_end,
            on_barge_in=self._on_barge_in,
            on_health=lambda h: self.health_updated.emit(h),
            tail_hangover_ms=s.pause_tolerance_ms,
        )

        # Real global Windows hotkey listener
        self.hotkey_mgr = GlobalHotkeyManager(
            on_press=lambda action: self.hotkey_pressed.emit(action),
            on_release=lambda action: self.hotkey_released.emit(action),
        )

        self.safety_overlay = ActionSafetyOverlay()
        self.safety_overlay.stop_requested.connect(self._handle_stop)

        self._build_ui()
        self._build_tray()
        self._connect_signals()
        self._load_history_cards()
        self._apply_all_settings(initial=True)
        self._restore_or_center_position()

        # Fullscreen auto-hide watcher (1 s)
        self._fs_timer = QTimer(self)
        self._fs_timer.setInterval(1000)
        self._fs_timer.timeout.connect(self._check_fullscreen_hide)
        self._fs_timer.start()

        # Start global hotkeys + pre-warm Kokoro-82M TTS and `nue_engine`
        self.hotkey_mgr.start()
        self.tts.warm_up_async()
        self.agent.warm_up_backend_async(on_status=lambda lbl: self.mode_status_changed.emit(lbl))

    def _build_ui(self) -> None:
        s = self.settings_store.settings
        outer = QVBoxLayout(self)
        outer.setContentsMargins(10, 4, 10, 12)
        outer.setSpacing(0)

        self.shell = QFrame()
        self.shell.setObjectName("NotchShell")
        self.shell.setProperty("expanded", False)
        self.shell.setProperty("activeStrip", False)
        shadow = QGraphicsDropShadowEffect(self.shell)
        shadow.setBlurRadius(26)
        shadow.setOffset(0, 6)
        shadow.setColor(QColor(0, 0, 0, 185))
        self.shell.setGraphicsEffect(shadow)

        shell_lay = QVBoxLayout(self.shell)
        shell_lay.setContentsMargins(0, 0, 0, 0)
        shell_lay.setSpacing(0)

        # ── Compact Top Pill Strip (OG Dynamic Island capsule) ──
        self.pill_strip = QWidget()
        self.pill_strip.setFixedHeight(38)
        prow = QHBoxLayout(self.pill_strip)
        prow.setContentsMargins(10, 4, 10, 4)
        prow.setSpacing(6)

        self.mascot = MascotFaceWidget(
            self.paths,
            size=26,
            eye_color=s.hud_eyes,
            character=s.hud_character,
        )
        prow.addWidget(self.mascot)

        self.pill_label = QLabel("Nue")
        self.pill_label.setStyleSheet("font-weight: 600; font-size: 12.5px; color: #F4F1EC;")
        self.pill_label.setCursor(Qt.CursorShape.PointingHandCursor)
        prow.addWidget(self.pill_label, 1)

        self.capture_badge = QLabel("●")
        self.capture_badge.setToolTip("Reading active window")
        self.capture_badge.setStyleSheet("color: #3B82F6; font-size: 11px;")
        self.capture_badge.hide()
        prow.addWidget(self.capture_badge)

        # Hover / active micro-controls container (hidden in OG resting idle dock)
        self.controls_box = QWidget()
        crow = QHBoxLayout(self.controls_box)
        crow.setContentsMargins(0, 0, 0, 0)
        crow.setSpacing(5)

        self.mic_btn = QPushButton()
        self.mic_btn.setObjectName("IconBtn")
        self.mic_btn.setFixedSize(28, 28)
        self.mic_btn.setIcon(_draw_vector_icon("mic", "#ECE8E1", 15))
        self.mic_btn.setIconSize(QSize(15, 15))
        self.mic_btn.setToolTip(f"Voice listening ({format_hotkey_label(s.ptt_key)})")
        self.mic_btn.clicked.connect(self._toggle_mic)
        crow.addWidget(self.mic_btn)

        self.dictate_btn = QPushButton()
        self.dictate_btn.setObjectName("IconBtn")
        self.dictate_btn.setFixedSize(28, 28)
        self.dictate_btn.setIcon(_draw_vector_icon("dictate", "#ECE8E1", 15))
        self.dictate_btn.setIconSize(QSize(15, 15))
        self.dictate_btn.setToolTip(f"Dictate mode ({format_hotkey_label(s.dictation_key)})")
        self.dictate_btn.clicked.connect(self._toggle_dictate_mode)
        crow.addWidget(self.dictate_btn)

        self.expand_btn = QPushButton()
        self.expand_btn.setObjectName("IconBtn")
        self.expand_btn.setFixedSize(28, 28)
        self.expand_btn.setIcon(_draw_vector_icon("expand", "#ECE8E1", 15))
        self.expand_btn.setIconSize(QSize(15, 15))
        self.expand_btn.setToolTip(f"Expand / collapse pill ({format_hotkey_label(s.panel_key)})")
        self.expand_btn.clicked.connect(self._toggle_expanded)
        crow.addWidget(self.expand_btn)

        self.settings_btn = QPushButton()
        self.settings_btn.setObjectName("IconBtn")
        self.settings_btn.setFixedSize(28, 28)
        self.settings_btn.setIcon(_draw_vector_icon("settings", "#ECE8E1", 15))
        self.settings_btn.setIconSize(QSize(15, 15))
        self.settings_btn.setToolTip("Nue Settings (Hotkeys, Look, Voice, Privacy)")
        self.settings_btn.clicked.connect(self._open_settings)
        crow.addWidget(self.settings_btn)

        prow.addWidget(self.controls_box)
        shell_lay.addWidget(self.pill_strip)

        # ── Unified Expanded Notch Body ──
        self.drawer = QWidget()
        dlay = QVBoxLayout(self.drawer)
        dlay.setContentsMargins(10, 0, 10, 10)
        dlay.setSpacing(8)

        div = QFrame()
        div.setObjectName("NotchDivider")
        dlay.addWidget(div)

        meta_row = QHBoxLayout()
        meta_row.setSpacing(6)

        self.mode_pill = QLabel("Offline · Local" if s.offline_only else "Connecting...")
        self.mode_pill.setObjectName("ModePill")
        meta_row.addWidget(self.mode_pill)

        self.status_lbl = QLabel("Ready")
        self.status_lbl.setStyleSheet("color: #9F9A93; font-size: 11.5px;")
        meta_row.addWidget(self.status_lbl, 1)

        self.screen_btn = QPushButton()
        self.screen_btn.setObjectName("IconBtn")
        self.screen_btn.setFixedSize(26, 26)
        self.screen_btn.setIcon(_draw_vector_icon("screen", "#ECE8E1", 14))
        self.screen_btn.setIconSize(QSize(14, 14))
        self.screen_btn.setToolTip("Read & answer what is on your active window")
        self.screen_btn.clicked.connect(self._trigger_screen_answer)
        meta_row.addWidget(self.screen_btn)

        self.stop_inline_btn = QPushButton("Stop")
        self.stop_inline_btn.setObjectName("StopButton")
        self.stop_inline_btn.clicked.connect(self._handle_stop)
        self.stop_inline_btn.hide()
        meta_row.addWidget(self.stop_inline_btn)

        dlay.addLayout(meta_row)

        self.chat_scroll = QScrollArea()
        self.chat_scroll.setWidgetResizable(True)
        self.chat_scroll.setMinimumHeight(180)
        self.chat_scroll.setMaximumHeight(320)
        self.chat_container = QWidget()
        self.chat_layout = QVBoxLayout(self.chat_container)
        self.chat_layout.setContentsMargins(0, 2, 2, 10)
        self.chat_layout.setSpacing(7)
        self.chat_layout.addStretch(1)
        self.chat_scroll.setWidget(self.chat_container)
        dlay.addWidget(self.chat_scroll, 1)

        comp_row = QHBoxLayout()
        comp_row.setSpacing(6)

        self.input_box = QLineEdit()
        self.input_box.setObjectName("NotchInput")
        self.input_box.setPlaceholderText("Ask Nue or say a command...")
        self.input_box.returnPressed.connect(self._send_text_input)
        comp_row.addWidget(self.input_box, 1)

        self.send_btn = QPushButton()
        self.send_btn.setObjectName("SendIconBtn")
        self.send_btn.setFixedSize(30, 30)
        self.send_btn.setIcon(_draw_vector_icon("send", "#0D0D0F", 15))
        self.send_btn.setIconSize(QSize(15, 15))
        self.send_btn.setToolTip("Send")
        self.send_btn.clicked.connect(self._send_text_input)
        comp_row.addWidget(self.send_btn)

        dlay.addLayout(comp_row)
        self.drawer.hide()
        shell_lay.addWidget(self.drawer)

        outer.addWidget(self.shell)

        esc = QShortcut(QKeySequence(Qt.Key.Key_Escape), self)
        esc.activated.connect(self._on_escape_pressed)

    def _connect_signals(self) -> None:
        self.partial_received.connect(self._on_partial_ui)
        self.final_received.connect(self._on_final_ui)
        self.response_ready.connect(self._on_response_ui)
        self.action_state_changed.connect(self._on_action_state_ui)
        self.capture_state_changed.connect(self._on_capture_state_ui)
        self.health_updated.connect(self._on_health_ui)
        self.tts_state_changed.connect(self._on_tts_state_ui)
        self.mode_status_changed.connect(self._on_mode_status_ui)
        self.tier3_requested.connect(self._show_tier3_dialog_ui)
        self.hotkey_pressed.connect(self._on_global_hotkey_press)
        self.hotkey_released.connect(self._on_global_hotkey_release)

    # ── Hover & OG Dynamic Island Morphing ──
    def enterEvent(self, event: QEvent) -> None:
        self._hover_collapse_timer.stop()
        if not self._hovered:
            self._hovered = True
            self._sync_pill_mode()
        super().enterEvent(event)

    def leaveEvent(self, event: QEvent) -> None:
        self._hovered = False
        if not self._expanded:
            self._hover_collapse_timer.start()
        super().leaveEvent(event)

    def _sync_pill_mode(self) -> None:
        """Morph smoothly between OG resting Dynamic Island pill, hover/active pill, and expanded drawer."""
        s = self.settings_store.settings
        old_w = self.width()

        show_controls = (
            self._expanded
            or self._hovered
            or self._listening
            or self._dictate_mode
            or self._speaking
            or self._working
            or (not s.hud_rest)
        )
        self.controls_box.setVisible(show_controls)
        self.mascot.setVisible(s.hud_mascot)
        self.pill_strip.setFixedHeight(44 if show_controls else 38)
        self.shell.setProperty("activeStrip", show_controls and not self._expanded)
        self.shell.setProperty("expanded", self._expanded)
        self._repolish(self.shell)

        if self._expanded:
            target_w = self.EXPANDED_WIDTH + 20
        elif show_controls:
            target_w = self.ACTIVE_PILL_WIDTH + 20
        else:
            target_w = self.IDLE_DOCK_WIDTH + 20

        if old_w != target_w:
            self._recenter_width_change(old_w, target_w)
        else:
            self.adjustSize()

    def _apply_all_settings(self, initial: bool = False) -> None:
        s = self.settings_store.settings
        self.setStyleSheet(_build_pill_stylesheet(s.hud_color))
        self.setWindowOpacity(s.opacity)
        self.mascot.set_appearance(s.hud_eyes, s.hud_character)
        self.mascot.setVisible(s.hud_mascot)
        self.stt.set_custom_vocab(s.custom_vocab)
        self.audio_pipeline.set_tail_hangover_ms(s.pause_tolerance_ms)

        # Update tooltips with active keybinds
        self.mic_btn.setToolTip(f"Voice listening ({format_hotkey_label(s.ptt_key)})")
        self.dictate_btn.setToolTip(f"Dictate mode ({format_hotkey_label(s.dictation_key)})")
        self.expand_btn.setToolTip(f"Expand / collapse pill ({format_hotkey_label(s.panel_key)})")

        # Live-rebind global Windows hotkeys
        self.hotkey_mgr.update_bindings(
            {
                "ptt": s.ptt_key,
                "dictation": s.dictation_key,
                "command_toggle": s.command_toggle_key,
                "panel": s.panel_key,
                "write": s.write_key,
            }
        )

        if not initial:
            if getattr(sys, "frozen", False):
                apply_start_with_windows(s.start_with_windows, sys.executable)
            self.agent.warm_up_backend_async(on_status=lambda lbl: self.mode_status_changed.emit(lbl))

        self._sync_pill_mode()

    # ── Global Hotkey Handlers (Main Thread) ──
    def _on_global_hotkey_press(self, action: str) -> None:
        s = self.settings_store.settings
        if self._hidden_for_fullscreen:
            self._hidden_for_fullscreen = False
            self.show()

        if action == "ptt":
            if s.ptt_mode == "hold":
                self._dictate_mode = False
                self._sync_dictate_visual()
                if not self._listening:
                    self._start_listening()
            else:
                self._toggle_mic()
        elif action == "dictation":
            self._toggle_dictate_mode()
        elif action == "command_toggle":
            if self._dictate_mode:
                self._dictate_mode = False
                self._sync_dictate_visual()
            self._toggle_mic()
        elif action == "panel":
            if not self.isVisible():
                self.show()
            self._toggle_expanded()
            if self._expanded:
                self.raise_()
                self.activateWindow()
        elif action == "write":
            if not self.isVisible():
                self.show()
            self._set_expanded(True)
            self.raise_()
            self.activateWindow()
            self.input_box.setFocus()

    def _on_global_hotkey_release(self, action: str) -> None:
        s = self.settings_store.settings
        if action == "ptt" and s.ptt_mode == "hold" and self._listening:
            # Flush any buffered speech and stop listening
            self._stop_listening(flush_pending=True)

    def _check_fullscreen_hide(self) -> None:
        s = self.settings_store.settings
        if not s.hud_hide_fullscreen:
            if self._hidden_for_fullscreen:
                self._hidden_for_fullscreen = False
                self.show()
            return
        # Never hide while actively expanded, listening, speaking, or working
        if self._expanded or self._listening or self._speaking or self._working:
            return
        fs = is_foreground_fullscreen(exclude_hwnd=int(self.winId()))
        if fs and not self._hidden_for_fullscreen:
            self._hidden_for_fullscreen = True
            self.hide()
        elif not fs and self._hidden_for_fullscreen:
            self._hidden_for_fullscreen = False
            self.show()

    def _restore_or_center_position(self) -> None:
        self.adjustSize()
        s = self.settings_store.settings
        screen = QApplication.primaryScreen()
        if screen is None:
            return
        geo = screen.availableGeometry()
        if s.pill_x is not None and s.pill_y is not None:
            x = max(geo.left(), min(geo.right() - self.width(), s.pill_x))
            y = max(geo.top(), min(geo.bottom() - self.height(), s.pill_y))
            self.move(x, y)
            return
        x = geo.center().x() - self.width() // 2
        y = geo.top() + 4
        self.move(x, y)

    def _reset_position_top_center(self) -> None:
        self.settings_store.update(pill_x=None, pill_y=None)
        screen = QApplication.primaryScreen()
        if screen is not None:
            geo = screen.availableGeometry()
            self.move(geo.center().x() - self.width() // 2, geo.top() + 4)

    def _recenter_width_change(self, old_width: int, new_width: int) -> None:
        """Keep the pill horizontally centered on its anchor when morphing width."""
        dx = (old_width - new_width) // 2
        new_x = self.x() + dx
        screen = QApplication.primaryScreen()
        if screen is not None:
            geo = screen.availableGeometry()
            new_x = max(geo.left(), min(geo.right() - new_width, new_x))
        self.setFixedWidth(new_width)
        self.adjustSize()
        self.move(new_x, self.y())

    # ── Draggable Pill + Right-Click Context Menu ──
    def mousePressEvent(self, event: QMouseEvent) -> None:
        if event.button() == Qt.MouseButton.LeftButton:
            self._drag_pos = event.globalPosition().toPoint() - self.frameGeometry().topLeft()
            event.accept()
        elif event.button() == Qt.MouseButton.RightButton:
            self._show_context_menu(event.globalPosition().toPoint())
            event.accept()

    def mouseDoubleClickEvent(self, event: QMouseEvent) -> None:
        if event.button() == Qt.MouseButton.LeftButton:
            self._toggle_expanded()
            event.accept()

    def mouseMoveEvent(self, event: QMouseEvent) -> None:
        if self._drag_pos is not None and event.buttons() & Qt.MouseButton.LeftButton:
            self.move(event.globalPosition().toPoint() - self._drag_pos)
            event.accept()

    def mouseReleaseEvent(self, event: QMouseEvent) -> None:
        if self._drag_pos is not None:
            self._drag_pos = None
            self.settings_store.update(pill_x=self.x(), pill_y=self.y())

    def _show_context_menu(self, global_pos: QPoint) -> None:
        menu = QMenu(self)
        menu.setStyleSheet(
            "QMenu { background:#111115; border:1px solid #2A2A32; border-radius:10px; padding:4px; color:#F4F1EC; }"
            "QMenu::item { padding:6px 14px; border-radius:6px; }"
            "QMenu::item:selected { background:#24242C; }"
        )
        act_toggle = QAction("Collapse Pill" if self._expanded else "Expand Pill", self)
        act_toggle.triggered.connect(self._toggle_expanded)
        menu.addAction(act_toggle)

        act_screen = QAction("Read Active Screen", self)
        act_screen.triggered.connect(self._trigger_screen_answer)
        menu.addAction(act_screen)

        act_settings = QAction("Settings...", self)
        act_settings.triggered.connect(self._open_settings)
        menu.addAction(act_settings)

        act_center = QAction("Reset to Top-Center", self)
        act_center.triggered.connect(self._reset_position_top_center)
        menu.addAction(act_center)

        menu.addSeparator()
        act_quit = QAction("Quit Nue", self)
        act_quit.triggered.connect(self.close)
        menu.addAction(act_quit)
        menu.exec(global_pos)

    def _build_tray(self) -> None:
        self._tray: Optional[QSystemTrayIcon] = None
        if not QSystemTrayIcon.isSystemTrayAvailable():
            return
        icon = self.windowIcon()
        if icon.isNull():
            icon = _draw_vector_icon("mic", "#E07A5F", 24)
        tray = QSystemTrayIcon(icon, self)
        tray.setToolTip(f"{APP_NAME} {APP_VERSION}")
        menu = QMenu(self)
        act_show = QAction("Show & Center Pill", self)
        act_show.triggered.connect(self._bring_to_front)
        menu.addAction(act_show)
        act_settings = QAction("Settings...", self)
        act_settings.triggered.connect(self._open_settings)
        menu.addAction(act_settings)
        menu.addSeparator()
        act_quit = QAction("Quit Nue", self)
        act_quit.triggered.connect(self.close)
        menu.addAction(act_quit)
        tray.setContextMenu(menu)
        tray.activated.connect(
            lambda reason: self._bring_to_front()
            if reason in (QSystemTrayIcon.ActivationReason.Trigger, QSystemTrayIcon.ActivationReason.DoubleClick)
            else None
        )
        tray.show()
        self._tray = tray

    def _bring_to_front(self) -> None:
        self._hidden_for_fullscreen = False
        self._reset_position_top_center()
        self.show()
        self.raise_()
        self.activateWindow()

    def closeEvent(self, event) -> None:
        self._fs_timer.stop()
        self.hotkey_mgr.stop()
        if self._tray is not None:
            self._tray.hide()
        self._utterance_flush_timer.stop()
        self._stop_listening()
        self.agent.shutdown()
        self.tts.stop()
        self.stt.close()
        self.safety_overlay.close()
        self.db.close()
        super().closeEvent(event)

    # ── Mic / Dictate / Text Controls ──
    def _toggle_mic(self) -> None:
        if self._listening:
            self._stop_listening()
        else:
            self._start_listening()

    def _start_listening(self) -> None:
        if self._listening:
            return
        try:
            self.stt.set_custom_vocab(self.settings_store.settings.custom_vocab)
            self.audio_pipeline.set_tail_hangover_ms(self.settings_store.settings.pause_tolerance_ms)
            self.audio_pipeline.start(device_index=self.settings_store.settings.mic_device)
            self._listening = True
            self.mic_btn.setProperty("active", True)
            self.mic_btn.setIcon(_draw_vector_icon("mic", "#111114", 15))
            self._repolish(self.mic_btn)
            self.mascot.set_mood("listening")
            self.pill_label.setText("Dictating..." if self._dictate_mode else "Listening...")
            self.status_lbl.setText("Listening offline (Moonshine 123M)...")
            self._sync_pill_mode()
        except Exception as exc:
            self.pill_label.setText("Mic error")
            self.status_lbl.setText(f"Microphone unavailable: {exc}")
            self.mascot.set_mood("error")

    def _stop_listening(self, flush_pending: bool = False) -> None:
        if not self._listening:
            return
        self._listening = False
        self.audio_pipeline.stop()
        if flush_pending and self._stt_session_gen:
            gen = self._stt_session_gen
            self._stt_session_gen = 0
            self.stt.finish_session(gen)
        else:
            self._utterance_flush_timer.stop()
            self._pending_utterance_parts.clear()
            self.stt.cancel_session()
        self.mic_btn.setProperty("active", False)
        self.mic_btn.setIcon(_draw_vector_icon("mic", "#ECE8E1", 15))
        self._repolish(self.mic_btn)
        self.mascot.set_mood("idle")
        self.pill_label.setText("Nue")
        self.status_lbl.setText("Ready")
        self._sync_pill_mode()

    def _sync_dictate_visual(self) -> None:
        self.dictate_btn.setProperty("dictateActive", self._dictate_mode)
        self.dictate_btn.setIcon(
            _draw_vector_icon("dictate", "#101414" if self._dictate_mode else "#ECE8E1", 15)
        )
        self._repolish(self.dictate_btn)

    def _toggle_dictate_mode(self) -> None:
        self._dictate_mode = not self._dictate_mode
        self._sync_dictate_visual()
        if self._dictate_mode:
            self.input_box.setPlaceholderText("DICTATE MODE — spoken words insert verbatim...")
            self.pill_label.setText("Dictate ON")
            self.status_lbl.setText("Dictate Mode ON (commands disabled)")
            if not self._listening:
                self._start_listening()
        else:
            self.input_box.setPlaceholderText("Ask Nue or say a command...")
            self.pill_label.setText("Listening..." if self._listening else "Nue")
            self.status_lbl.setText("Ready")
        self._sync_pill_mode()

    def _trigger_screen_answer(self) -> None:
        self._set_expanded(True)
        self._submit_utterance("answer this", dictate_mode=False)

    def _send_text_input(self) -> None:
        text = self.input_box.text().strip()
        if not text:
            return
        self.input_box.clear()
        if not self._dictate_mode:
            self._set_expanded(True)
        self._submit_utterance(text, dictate_mode=self._dictate_mode)

    def _submit_utterance(self, text: str, dictate_mode: bool) -> None:
        if not dictate_mode:
            self._append_chat_card("user", text)
            self._working = True
            self.mascot.set_mood("thinking")
            self.pill_label.setText("Thinking...")
            self.stop_inline_btn.show()
            self._sync_pill_mode()
        else:
            self.mascot.set_mood("writing")
            self.pill_label.setText("Dictating...")

        def _worker() -> None:
            resp = self.agent.handle_utterance(text, dictate_mode=dictate_mode, persist_chat=not dictate_mode)
            self.response_ready.emit(resp)

        threading.Thread(target=_worker, name="nue-agent-turn", daemon=True).start()

    # ── Audio Pipeline Worker Callbacks (Background Thread -> Qt Signals) ──
    def _on_speech_start(self, pre_roll_pcm) -> None:
        QTimer.singleShot(0, self._utterance_flush_timer.stop)
        gen = self.stt.start_session(
            on_partial=lambda p: self.partial_received.emit(p),
            on_final=lambda f: self.final_received.emit(f),
        )
        self._stt_session_gen = gen
        self.stt.feed_audio(pre_roll_pcm, gen)

    def _on_audio_chunk(self, pcm) -> None:
        if self._stt_session_gen:
            self.stt.feed_audio(pcm, self._stt_session_gen)

    def _on_speech_end(self) -> None:
        gen = self._stt_session_gen
        self._stt_session_gen = 0
        if gen:
            self.stt.finish_session(gen)

    def _on_barge_in(self) -> None:
        self.tts.stop()

    # ── UI Signal Handlers (Main Thread) ──
    def _on_partial_ui(self, text: str) -> None:
        self._utterance_flush_timer.stop()
        combined = " ".join(self._pending_utterance_parts + [text]).strip()
        self.input_box.setText(combined)
        short = combined if len(combined) <= 22 else ("…" + combined[-21:])
        self.pill_label.setText(short or "Listening...")
        self.mascot.set_mood("listening")

    def _on_final_ui(self, text: str) -> None:
        clean = (text or "").strip()
        if not clean:
            return
        self._pending_utterance_parts.append(clean)
        preview = clean_stutters_and_punctuate(" ".join(self._pending_utterance_parts), is_final=False)
        self.input_box.setText(preview)
        self._utterance_flush_timer.start()

    def _flush_pending_utterance(self) -> None:
        if not self._pending_utterance_parts:
            return
        raw_joined = " ".join(self._pending_utterance_parts)
        self._pending_utterance_parts.clear()
        final_text = clean_stutters_and_punctuate(raw_joined, is_final=True)
        self.input_box.clear()
        if not final_text:
            return
        if not self._dictate_mode:
            self._set_expanded(True)
        self._submit_utterance(final_text, dictate_mode=self._dictate_mode)

    def _on_response_ui(self, resp: AgentResponse) -> None:
        self._working = False
        if resp.intent == "dictate_pure":
            self.status_lbl.setText(resp.reply_text or "Inserted dictated text.")
            self.pill_label.setText("Dictate ON" if self._dictate_mode else "Nue")
            self.mascot.set_mood("listening" if self._listening else "idle")
            self._sync_pill_mode()
            return

        settings = self.settings_store.settings
        will_speak = bool(settings.speak_replies and resp.speak and resp.reply_text)
        if will_speak:
            self.tts.speak(
                resp.reply_text,
                voice_id=settings.kokoro_voice,
                speed=settings.speech_speed,
                on_start=lambda: self.tts_state_changed.emit(True),
                on_finish=lambda _c: self.tts_state_changed.emit(False),
            )

        if resp.reply_text:
            self._append_chat_card("assistant", resp.reply_text)
        self.mode_pill.setText(self.agent.bridge.mode_label)
        if not will_speak:
            self.stop_inline_btn.hide()
            self.mascot.set_mood("success" if resp.ok else "error")
            self.pill_label.setText("Listening..." if self._listening else "Nue")
            self._sync_pill_mode()

        if resp.tier3_request is not None and not resp.tier3_request.confirmed and not resp.tier3_request.denied:
            dlg = Tier3ConfirmDialog(resp.tier3_request, self.agent.tier3_gate, parent=self)
            dlg.exec()

    def _on_action_state_ui(self, active: bool, label: str) -> None:
        self._working = active
        if active:
            self.mascot.set_mood("working")
            short = label if len(label) <= 22 else (label[:21] + "…")
            self.pill_label.setText(short or "Working...")
            self.status_lbl.setText(label or "Working...")
            self.stop_inline_btn.show()
            self.safety_overlay.show_status(label or "Working...")
        else:
            self.safety_overlay.hide()
            self.mascot.set_mood("listening" if self._listening else "idle")
        self._sync_pill_mode()

    def _on_capture_state_ui(self, active: bool) -> None:
        self.capture_badge.setVisible(active)

    def _on_health_ui(self, health: FrameHealth) -> None:
        if health.warning and self._listening:
            self.status_lbl.setText(health.warning)

    def _on_mode_status_ui(self, label: str) -> None:
        self.mode_pill.setText(label or "Ready")

    def _on_tts_state_ui(self, speaking: bool) -> None:
        self._speaking = speaking
        if speaking:
            self.mascot.set_mood("speaking")
            self.pill_label.setText("Speaking...")
            self.status_lbl.setText("Speaking...")
            self.stop_inline_btn.show()
        else:
            self.stop_inline_btn.hide()
            self.mascot.set_mood("listening" if self._listening else "idle")
            self.pill_label.setText("Listening..." if self._listening else "Nue")
            self.status_lbl.setText("Listening..." if self._listening else "Ready")
        self._sync_pill_mode()

    def _prompt_tier3_blocking(self, req: Tier3ConfirmationRequest) -> bool:
        done = threading.Event()
        self.tier3_requested.emit(req, done)
        done.wait(timeout=120.0)
        return bool(self._tier3_result.pop(req.action_id, False))

    def _show_tier3_dialog_ui(self, req: Tier3ConfirmationRequest, done: threading.Event) -> None:
        dlg = Tier3ConfirmDialog(req, self.agent.tier3_gate, parent=self)
        dlg.exec()
        self._tier3_result[req.action_id] = dlg.approved
        done.set()

    def _on_escape_pressed(self) -> None:
        now = time.monotonic()
        if now - self._last_esc_ts <= 0.6:
            self._handle_stop()
            self._last_esc_ts = 0.0
        else:
            self._last_esc_ts = now
            if self._expanded and not self.stop_inline_btn.isVisible():
                self._set_expanded(False)

    def _handle_stop(self) -> None:
        self._working = False
        self._speaking = False
        self._utterance_flush_timer.stop()
        self._pending_utterance_parts.clear()
        self.agent.stop()
        self.tts.stop()
        self.stt.cancel_session()
        self.safety_overlay.hide()
        self.stop_inline_btn.hide()
        self.status_lbl.setText("Stopped.")
        self.pill_label.setText("Listening..." if self._listening else "Nue")
        self.mascot.set_mood("idle")
        self._sync_pill_mode()

    # ── Expand / Collapse Notch ──
    def _toggle_expanded(self) -> None:
        self._set_expanded(not self._expanded)

    def _set_expanded(self, expanded: bool) -> None:
        if self._expanded == expanded:
            return
        self._expanded = expanded
        self.drawer.setVisible(expanded)
        self.expand_btn.setIcon(
            _draw_vector_icon("collapse" if expanded else "expand", "#ECE8E1", 15)
        )
        self._sync_pill_mode()
        if expanded:
            self.input_box.setFocus()

    @staticmethod
    def _repolish(widget: QWidget) -> None:
        widget.style().unpolish(widget)
        widget.style().polish(widget)

    # ── Chat History Cards ──
    def _load_history_cards(self) -> None:
        for msg in self.db.get_messages(self.agent.session_id, limit=40):
            self._append_chat_card(msg["role"], msg["content"])

    def _clear_chat_widgets(self) -> None:
        while self.chat_layout.count() > 1:
            item = self.chat_layout.takeAt(0)
            w = item.widget()
            if w is not None:
                w.deleteLater()

    def _append_chat_card(self, role: str, text: str) -> None:
        card = QFrame()
        card.setObjectName("MessageCardUser" if role == "user" else "MessageCardAssistant")
        clay = QVBoxLayout(card)
        clay.setContentsMargins(10, 8, 10, 8)
        clay.setSpacing(5)

        who = QLabel("You" if role == "user" else "Nue")
        who.setStyleSheet(
            "font-size: 10.5px; font-weight: 700; color: "
            + ("#9F9A93;" if role == "user" else "#E07A5F;")
        )
        clay.addWidget(who)

        body = QLabel(text)
        body.setWordWrap(True)
        body.setTextInteractionFlags(Qt.TextInteractionFlag.TextSelectableByMouse)
        clay.addWidget(body)

        if role == "assistant":
            actions = QHBoxLayout()
            actions.addStretch(1)

            copy_btn = QPushButton("Copy")
            copy_btn.setObjectName("SmallActionBtn")
            copy_btn.clicked.connect(lambda _=False, t=text: QApplication.clipboard().setText(t))
            actions.addWidget(copy_btn)

            narrate_btn = QPushButton("Narrate")
            narrate_btn.setObjectName("SmallActionBtn")
            narrate_btn.clicked.connect(lambda _=False, t=text: self._narrate_text(t))
            actions.addWidget(narrate_btn)

            clay.addLayout(actions)

        self.chat_layout.insertWidget(max(0, self.chat_layout.count() - 1), card)
        QTimer.singleShot(
            20,
            lambda: self.chat_scroll.verticalScrollBar().setValue(
                self.chat_scroll.verticalScrollBar().maximum()
            ),
        )

    def _narrate_text(self, text: str) -> None:
        settings = self.settings_store.settings
        self.tts.speak(
            text,
            voice_id=settings.kokoro_voice,
            speed=settings.speech_speed,
            on_start=lambda: self.tts_state_changed.emit(True),
            on_finish=lambda _c: self.tts_state_changed.emit(False),
        )

    def _open_settings(self) -> None:
        dlg = SettingsDialog(
            settings_store=self.settings_store,
            tts_engine=self.tts,
            hotkey_mgr=self.hotkey_mgr,
            on_clear_history=self._clear_all_history,
            on_reset_position=self._reset_position_top_center,
            on_live_opacity=lambda op: self.setWindowOpacity(op),
            parent=self,
        )
        if dlg.exec() == QDialog.DialogCode.Accepted:
            self._apply_all_settings(initial=False)
            s = self.settings_store.settings
            spec = get_voice_spec(s.kokoro_voice)
            self.status_lbl.setText(
                f"Voice: {spec.label} · PTT: {format_hotkey_label(s.ptt_key)} · "
                + ("Offline-Only" if s.offline_only else "Online + Offline")
            )

    def _clear_all_history(self) -> None:
        self.agent.reset_history()
        self._clear_chat_widgets()
        self.status_lbl.setText("Cleared Nue history.")
