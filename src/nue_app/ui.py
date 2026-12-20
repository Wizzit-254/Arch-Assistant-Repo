"""HeyNixi-inspired compact floating obsidian pill/notch UI for Nue Desktop Assistant.

Design:
  - Compact resting pill (~248x46 px, `#0D0D0F`, rounded 23 px capsule) docked at
    top-center (draggable anywhere, remembered across restarts) with Nue's live
    animated mascot face, subtle status ticker, and 4 crisp circular icon-only
    micro-controls (Mic, Dictate, Expand, Settings).
  - Seamless unified notch expansion (~430 px wide) for prompt input, live speech
    transcript, plain-English chat cards (Copy & Narrate), Screen button, and Stop.
  - Utterance continuation merge buffer (480 ms) + 1250 ms VAD hangover so pauses
    and stutters never prematurely chop sentences.
  - Background pre-warming of Kokoro-82M TTS and `nue_engine` so online (Kilo Code)
    and offline (local Ollama) replies work immediately and speak without cold-load lag.
  - Settings dialog with grouped 10-voice Kokoro-82M picker (5 Female / 5 Male,
    offline Preview, hidden raw IDs), Online/Offline-Only toggle, Speak Replies,
    Pause/Stutter Tolerance slider, Speed slider, Opacity slider, Mic selector,
    Opt-in Wake Phrase, and Clear Nue History.
"""

from __future__ import annotations

import threading
import time
from pathlib import Path
from typing import Optional

from PySide6.QtCore import QPoint, QRectF, QSize, Qt, QTimer, Signal
from PySide6.QtGui import (
    QAction,
    QColor,
    QIcon,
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
    QComboBox,
    QDialog,
    QFrame,
    QGraphicsDropShadowEffect,
    QHBoxLayout,
    QLabel,
    QLineEdit,
    QMenu,
    QMessageBox,
    QPushButton,
    QRadioButton,
    QScrollArea,
    QSlider,
    QSystemTrayIcon,
    QVBoxLayout,
    QWidget,
)

from . import APP_NAME, APP_VERSION
from .audio_pipeline import AudioCapturePipeline, BargeInGuard, FrameHealth, list_input_devices
from .config import NueDatabase, NueSettings, RuntimePaths, SettingsStore, resolve_runtime_paths
from .desktop_agent import AgentResponse, DesktopAgent, Tier3ConfirmationRequest, Tier3Gate
from .stt_moonshine import MoonshineSTTEngine, clean_stutters_and_punctuate
from .tts_kokoro import KokoroTTSEngine, get_voice_spec, voices_by_gender

PILL_STYLESHEET = """
QWidget {
    color: #F4F1EC;
    font-family: "Segoe UI", "SF Pro Text", -apple-system, sans-serif;
    font-size: 12.5px;
}
QFrame#NotchShell {
    background-color: #0D0D0F;
    border: 1px solid #26262B;
    border-radius: 23px;
}
QFrame#NotchShell[expanded="true"] {
    border-radius: 22px;
}
QFrame#NotchDivider {
    background-color: #1E1E23;
    max-height: 1px;
    min-height: 1px;
}
QFrame#MessageCardUser {
    background-color: #1A1A1F;
    border: 1px solid #28282F;
    border-radius: 13px;
}
QFrame#MessageCardAssistant {
    background-color: #141418;
    border: 1px solid #232329;
    border-radius: 13px;
}
QLineEdit#NotchInput {
    background-color: #17171B;
    border: 1px solid #2A2A31;
    border-radius: 16px;
    padding: 6px 12px;
    color: #F4F1EC;
    selection-background-color: #E07A5F;
}
QLineEdit#NotchInput:focus {
    border: 1px solid #E07A5F;
}
QPushButton#IconBtn {
    background-color: #18181C;
    border: 1px solid #28282F;
    border-radius: 14px;
    padding: 0px;
}
QPushButton#IconBtn:hover {
    background-color: #232329;
    border-color: #3A3A44;
}
QPushButton#IconBtn:pressed {
    background-color: #2E2E36;
}
QPushButton#IconBtn[active="true"] {
    background-color: #E07A5F;
    border-color: #F29C85;
}
QPushButton#IconBtn[dictateActive="true"] {
    background-color: #2A9D8F;
    border-color: #52C4B6;
}
QPushButton#SendIconBtn {
    background-color: #F4F1EC;
    border: none;
    border-radius: 15px;
    padding: 0px;
}
QPushButton#SendIconBtn:hover {
    background-color: #FFFFFF;
}
QPushButton#StopButton {
    background-color: #D94848;
    border: 1px solid #F06A6A;
    color: #FFFFFF;
    font-weight: 700;
    font-size: 11.5px;
    border-radius: 11px;
    padding: 4px 11px;
}
QPushButton#StopButton:hover {
    background-color: #E65555;
}
QPushButton#SmallActionBtn {
    background-color: #1A1A1F;
    border: 1px solid #2B2B33;
    border-radius: 8px;
    padding: 3px 8px;
    font-size: 11px;
    color: #B8B3AC;
}
QPushButton#SmallActionBtn:hover {
    background-color: #26262D;
    color: #F4F1EC;
}
QLabel#ModePill {
    background-color: #17171B;
    border: 1px solid #27272E;
    border-radius: 9px;
    padding: 2px 8px;
    font-size: 10.5px;
    color: #9F9A93;
}
QDialog {
    background-color: #111114;
}
QFrame#SettingsCard {
    background-color: #18181D;
    border: 1px solid #292931;
    border-radius: 12px;
}
QPushButton {
    background-color: #1C1C22;
    border: 1px solid #2E2E38;
    border-radius: 10px;
    padding: 6px 12px;
    color: #F4F1EC;
    font-weight: 500;
}
QPushButton:hover {
    background-color: #26262E;
}
QPushButton[primary="true"] {
    background-color: #E07A5F;
    border-color: #F29C85;
    color: #111114;
    font-weight: 700;
}
QComboBox {
    background-color: #151519;
    border: 1px solid #2D2D36;
    border-radius: 8px;
    padding: 5px 10px;
}
QScrollArea {
    border: none;
    background: transparent;
}
QScrollBar:vertical {
    background: transparent;
    width: 5px;
    margin: 2px 0px;
}
QScrollBar::handle:vertical {
    background: #303039;
    border-radius: 2px;
    min-height: 20px;
}
QScrollBar::add-line:vertical, QScrollBar::sub-line:vertical {
    height: 0px;
}
"""


def _draw_vector_icon(kind: str, color: str = "#ECE8E1", size: int = 16) -> QIcon:
    """Render crisp minimal vector icons via QPainter (zero font-glyph/emoji inconsistency)."""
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
        # Capsule + stand
        p.drawRoundedRect(QRectF(s * 0.34, s * 0.14, s * 0.32, s * 0.44), s * 0.16, s * 0.16)
        path = QPainterPath()
        path.arcMoveTo(QRectF(s * 0.22, s * 0.28, s * 0.56, s * 0.44), 195)
        path.arcTo(QRectF(s * 0.22, s * 0.28, s * 0.56, s * 0.44), 195, 150)
        p.drawPath(path)
        p.drawLine(int(s * 0.5), int(s * 0.72), int(s * 0.5), int(s * 0.88))
        p.drawLine(int(s * 0.36), int(s * 0.88), int(s * 0.64), int(s * 0.88))
    elif kind == "dictate":
        # Crisp angled pencil icon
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
            import math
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


class MascotFaceWidget(QLabel):
    """Displays Nue's animated mascot face mood from `Nue\\assets\\face\\pack\\<mood>\\`."""

    def __init__(self, paths: RuntimePaths, size: int = 30, parent: Optional[QWidget] = None) -> None:
        super().__init__(parent)
        self.paths = paths
        self.icon_size = size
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

    def _load_moods(self) -> None:
        pack = self.paths.face_pack_dir
        if not pack.is_dir():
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
                    pixmaps.append(
                        pm.scaled(
                            self.icon_size,
                            self.icon_size,
                            Qt.AspectRatioMode.KeepAspectRatio,
                            Qt.TransformationMode.SmoothTransformation,
                        )
                    )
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
        self.setStyleSheet(PILL_STYLESHEET)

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
        self.setStyleSheet(PILL_STYLESHEET)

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
    """Nue Settings: Grouped 10-voice Kokoro-82M picker, Online/Offline, Pause Tolerance, Mic, Opacity."""

    history_cleared = Signal()

    def __init__(
        self,
        settings_store: SettingsStore,
        tts_engine: KokoroTTSEngine,
        on_clear_history,
        on_reset_position,
        parent: Optional[QWidget] = None,
    ) -> None:
        super().__init__(parent)
        self.settings_store = settings_store
        self.tts_engine = tts_engine
        self._on_clear_history = on_clear_history
        self._on_reset_position = on_reset_position
        self._selected_voice_id = settings_store.settings.kokoro_voice

        self.setWindowTitle(f"{APP_NAME} Settings")
        self.setMinimumSize(500, 620)
        self.setStyleSheet(PILL_STYLESHEET)

        root = QVBoxLayout(self)
        root.setContentsMargins(16, 16, 16, 16)
        root.setSpacing(12)

        scroll = QScrollArea()
        scroll.setWidgetResizable(True)
        content = QWidget()
        body = QVBoxLayout(content)
        body.setSpacing(14)
        body.setContentsMargins(2, 2, 8, 2)

        settings = settings_store.settings

        # ── Offline Voice (Kokoro-82M) Section ──
        voice_card = QFrame()
        voice_card.setObjectName("SettingsCard")
        vlay = QVBoxLayout(voice_card)
        vlay.setContentsMargins(14, 12, 14, 12)
        vlay.setSpacing(6)

        title_lbl = QLabel("Voice (Offline Kokoro-82M)")
        title_lbl.setStyleSheet("font-size: 14px; font-weight: 700;")
        vlay.addWidget(title_lbl)

        sub_lbl = QLabel("100% local neural voice synthesis — select a voice and preview offline.")
        sub_lbl.setStyleSheet("color: #9F9A93; font-size: 11.5px;")
        vlay.addWidget(sub_lbl)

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

        body.addWidget(voice_card)

        # ── Speech, AI & Pill Controls ──
        ctrl_card = QFrame()
        ctrl_card.setObjectName("SettingsCard")
        clay = QVBoxLayout(ctrl_card)
        clay.setContentsMargins(14, 12, 14, 12)
        clay.setSpacing(10)

        self._offline_chk = QCheckBox("Offline-Only Mode (block cloud Kilo model & force local Ollama)")
        self._offline_chk.setChecked(settings.offline_only)
        clay.addWidget(self._offline_chk)

        self._speak_chk = QCheckBox("Read out AI replies automatically as soon as they finish")
        self._speak_chk.setChecked(settings.speak_replies)
        clay.addWidget(self._speak_chk)

        self._wake_chk = QCheckBox("Wake phrase detection (opt-in, default OFF)")
        self._wake_chk.setChecked(settings.wake_word_enabled)
        clay.addWidget(self._wake_chk)

        # Speech speed slider (0.75x - 1.40x)
        speed_row = QHBoxLayout()
        self._speed_lbl = QLabel(f"Speech Speed: {settings.speech_speed:.2f}x")
        self._speed_slider = QSlider(Qt.Orientation.Horizontal)
        self._speed_slider.setMinimum(75)
        self._speed_slider.setMaximum(140)
        self._speed_slider.setValue(int(round(settings.speech_speed * 100)))
        self._speed_slider.valueChanged.connect(
            lambda v: self._speed_lbl.setText(f"Speech Speed: {v / 100.0:.2f}x")
        )
        speed_row.addWidget(self._speed_lbl)
        speed_row.addWidget(self._speed_slider, 1)
        clay.addLayout(speed_row)

        # Pause / stutter tolerance slider (600 ms - 2200 ms)
        pause_row = QHBoxLayout()
        self._pause_lbl = QLabel(f"Pause / Stutter Tolerance: {settings.pause_tolerance_ms / 1000.0:.2f}s")
        self._pause_slider = QSlider(Qt.Orientation.Horizontal)
        self._pause_slider.setMinimum(600)
        self._pause_slider.setMaximum(2200)
        self._pause_slider.setSingleStep(50)
        self._pause_slider.setValue(settings.pause_tolerance_ms)
        self._pause_slider.valueChanged.connect(
            lambda v: self._pause_lbl.setText(f"Pause / Stutter Tolerance: {v / 1000.0:.2f}s")
        )
        pause_row.addWidget(self._pause_lbl)
        pause_row.addWidget(self._pause_slider, 1)
        clay.addLayout(pause_row)

        # Pill opacity slider (45% - 100%)
        op_row = QHBoxLayout()
        self._op_lbl = QLabel(f"Pill Opacity: {int(round(settings.opacity * 100))}%")
        self._op_slider = QSlider(Qt.Orientation.Horizontal)
        self._op_slider.setMinimum(45)
        self._op_slider.setMaximum(100)
        self._op_slider.setValue(int(round(settings.opacity * 100)))
        self._op_slider.valueChanged.connect(lambda v: self._op_lbl.setText(f"Pill Opacity: {v}%"))
        op_row.addWidget(self._op_lbl)
        op_row.addWidget(self._op_slider, 1)
        clay.addLayout(op_row)

        # Microphone selector
        mic_row = QHBoxLayout()
        mic_row.addWidget(QLabel("Microphone:"))
        self._mic_combo = QComboBox()
        self._mic_combo.addItem("System Default", None)
        for dev in list_input_devices():
            self._mic_combo.addItem(f"{dev.name} ({dev.hostapi})", dev.index)
        if settings.mic_device is not None:
            for i in range(self._mic_combo.count()):
                if self._mic_combo.itemData(i) == settings.mic_device:
                    self._mic_combo.setCurrentIndex(i)
                    break
        mic_row.addWidget(self._mic_combo, 1)
        clay.addLayout(mic_row)

        # Utility buttons
        util_row = QHBoxLayout()
        reset_pos_btn = QPushButton("Reset Pill to Top-Center")
        reset_pos_btn.clicked.connect(self._on_reset_position)
        clear_btn = QPushButton("Clear Nue History")
        clear_btn.clicked.connect(self._handle_clear_history)
        util_row.addWidget(reset_pos_btn)
        util_row.addWidget(clear_btn)
        util_row.addStretch(1)
        clay.addLayout(util_row)

        body.addWidget(ctrl_card)
        body.addStretch(1)

        scroll.setWidget(content)
        root.addWidget(scroll, 1)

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
        self.settings_store.update(
            kokoro_voice=self._selected_voice_id,
            offline_only=self._offline_chk.isChecked(),
            speak_replies=self._speak_chk.isChecked(),
            wake_word_enabled=self._wake_chk.isChecked(),
            speech_speed=round(self._speed_slider.value() / 100.0, 2),
            pause_tolerance_ms=int(self._pause_slider.value()),
            opacity=round(self._op_slider.value() / 100.0, 2),
            mic_device=self._mic_combo.currentData(),
        )
        self.accept()


class NueWindow(QWidget):
    """HeyNixi-inspired compact floating obsidian pill/notch companion window."""

    partial_received = Signal(str)
    final_received = Signal(str)
    response_ready = Signal(object)  # AgentResponse
    action_state_changed = Signal(bool, str)
    capture_state_changed = Signal(bool)
    health_updated = Signal(object)  # FrameHealth
    tts_state_changed = Signal(bool)
    mode_status_changed = Signal(str)
    tier3_requested = Signal(object, object)  # (Tier3ConfirmationRequest, threading.Event)

    RESTING_WIDTH = 252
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

        self.setAttribute(Qt.WidgetAttribute.WA_TranslucentBackground)
        self.setWindowTitle(f"{APP_NAME} {APP_VERSION}")
        self.setStyleSheet(PILL_STYLESHEET)

        icon_path = self.paths.brand_dir / "notch-mark.png"
        if icon_path.is_file():
            self.setWindowIcon(QIcon(str(icon_path)))

        # Core engines (100% Nue-isolated)
        self.barge_in_guard = BargeInGuard()
        self.tts = KokoroTTSEngine(paths=self.paths, barge_in_guard=self.barge_in_guard)
        self.stt = MoonshineSTTEngine(paths=self.paths, custom_vocab=settings_store.settings.custom_vocab)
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
        self._drag_pos: Optional[QPoint] = None
        self._last_esc_ts = 0.0
        self._tier3_result: dict[str, bool] = {}

        # Utterance continuation buffer: merges speech resumed within 480 ms after a pause/stutter
        self._pending_utterance_parts: list[str] = []
        self._utterance_flush_timer = QTimer(self)
        self._utterance_flush_timer.setSingleShot(True)
        self._utterance_flush_timer.setInterval(480)
        self._utterance_flush_timer.timeout.connect(self._flush_pending_utterance)

        self.audio_pipeline = AudioCapturePipeline(
            device_index=settings_store.settings.mic_device,
            barge_in_guard=self.barge_in_guard,
            on_speech_start=self._on_speech_start,
            on_audio_chunk=self._on_audio_chunk,
            on_speech_end=self._on_speech_end,
            on_barge_in=self._on_barge_in,
            on_health=lambda h: self.health_updated.emit(h),
            tail_hangover_ms=settings_store.settings.pause_tolerance_ms,
        )

        self.safety_overlay = ActionSafetyOverlay()
        self.safety_overlay.stop_requested.connect(self._handle_stop)

        self._build_ui()
        self._build_tray()
        self._connect_signals()
        self._load_history_cards()
        self.setWindowOpacity(self.settings_store.settings.opacity)
        self._restore_or_center_position()

        # Pre-warm Kokoro-82M TTS and `nue_engine` immediately in background threads
        # so the very first online/offline response works and speaks instantly.
        self.tts.warm_up_async()
        self.agent.warm_up_backend_async(on_status=lambda lbl: self.mode_status_changed.emit(lbl))

    def _build_ui(self) -> None:
        outer = QVBoxLayout(self)
        outer.setContentsMargins(10, 8, 10, 12)
        outer.setSpacing(0)

        # Single unified HeyNixi-style obsidian notch shell
        self.shell = QFrame()
        self.shell.setObjectName("NotchShell")
        self.shell.setProperty("expanded", False)
        shadow = QGraphicsDropShadowEffect(self.shell)
        shadow.setBlurRadius(28)
        shadow.setOffset(0, 8)
        shadow.setColor(QColor(0, 0, 0, 175))
        self.shell.setGraphicsEffect(shadow)

        shell_lay = QVBoxLayout(self.shell)
        shell_lay.setContentsMargins(0, 0, 0, 0)
        shell_lay.setSpacing(0)

        # ── Compact Top Pill Strip (always visible) ──
        pill_strip = QWidget()
        pill_strip.setFixedHeight(44)
        prow = QHBoxLayout(pill_strip)
        prow.setContentsMargins(8, 6, 8, 6)
        prow.setSpacing(6)

        self.mascot = MascotFaceWidget(self.paths, size=30)
        prow.addWidget(self.mascot)

        # Compact live status / transcript ticker
        self.pill_label = QLabel("Nue")
        self.pill_label.setStyleSheet("font-weight: 600; font-size: 12.5px; color: #F4F1EC;")
        self.pill_label.setMinimumWidth(68)
        self.pill_label.setCursor(Qt.CursorShape.PointingHandCursor)
        prow.addWidget(self.pill_label, 1)

        # Screen capture indicator dot (visible only while reading screen)
        self.capture_badge = QLabel("●")
        self.capture_badge.setToolTip("Reading active window")
        self.capture_badge.setStyleSheet("color: #3B82F6; font-size: 12px;")
        self.capture_badge.hide()
        prow.addWidget(self.capture_badge)

        # Compact icon-only circular controls (Mic, Dictate, Expand, Settings)
        self.mic_btn = QPushButton()
        self.mic_btn.setObjectName("IconBtn")
        self.mic_btn.setFixedSize(28, 28)
        self.mic_btn.setIcon(_draw_vector_icon("mic", "#ECE8E1", 15))
        self.mic_btn.setIconSize(QSize(15, 15))
        self.mic_btn.setToolTip("Toggle voice listening (Moonshine 123M offline)")
        self.mic_btn.clicked.connect(self._toggle_mic)
        prow.addWidget(self.mic_btn)

        self.dictate_btn = QPushButton()
        self.dictate_btn.setObjectName("IconBtn")
        self.dictate_btn.setFixedSize(28, 28)
        self.dictate_btn.setIcon(_draw_vector_icon("dictate", "#ECE8E1", 15))
        self.dictate_btn.setIconSize(QSize(15, 15))
        self.dictate_btn.setToolTip("Dictate mode — inserts spoken words verbatim, never runs commands")
        self.dictate_btn.clicked.connect(self._toggle_dictate_mode)
        prow.addWidget(self.dictate_btn)

        self.expand_btn = QPushButton()
        self.expand_btn.setObjectName("IconBtn")
        self.expand_btn.setFixedSize(28, 28)
        self.expand_btn.setIcon(_draw_vector_icon("expand", "#ECE8E1", 15))
        self.expand_btn.setIconSize(QSize(15, 15))
        self.expand_btn.setToolTip("Expand / collapse Nue pill")
        self.expand_btn.clicked.connect(self._toggle_expanded)
        prow.addWidget(self.expand_btn)

        self.settings_btn = QPushButton()
        self.settings_btn.setObjectName("IconBtn")
        self.settings_btn.setFixedSize(28, 28)
        self.settings_btn.setIcon(_draw_vector_icon("settings", "#ECE8E1", 15))
        self.settings_btn.setIconSize(QSize(15, 15))
        self.settings_btn.setToolTip("Nue Settings (10 offline voices, Online/Offline, Pause tolerance)")
        self.settings_btn.clicked.connect(self._open_settings)
        prow.addWidget(self.settings_btn)

        shell_lay.addWidget(pill_strip)

        # ── Unified Expanded Notch Body (hidden in resting pill mode) ──
        self.drawer = QWidget()
        dlay = QVBoxLayout(self.drawer)
        dlay.setContentsMargins(10, 0, 10, 10)
        dlay.setSpacing(8)

        div = QFrame()
        div.setObjectName("NotchDivider")
        dlay.addWidget(div)

        # Compact status + mode pill + Screen + Stop row
        meta_row = QHBoxLayout()
        meta_row.setSpacing(6)

        self.mode_pill = QLabel(
            "Offline · Local" if self.settings_store.settings.offline_only else "Connecting..."
        )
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

        # Scrollable conversation cards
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

        # Sleek bottom composer row inside the expanded notch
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
        self.setFixedWidth(self.RESTING_WIDTH + 20)

        # Double-Escape emergency stop / single Escape collapses notch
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
        y = geo.top() + 10
        self.move(x, y)

    def _reset_position_top_center(self) -> None:
        self.settings_store.update(pill_x=None, pill_y=None)
        screen = QApplication.primaryScreen()
        if screen is not None:
            geo = screen.availableGeometry()
            self.move(geo.center().x() - self.width() // 2, geo.top() + 10)

    def _recenter_width_change(self, old_width: int, new_width: int) -> None:
        """Keep the pill horizontally centered on its current anchor when expanding/collapsing."""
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
            "QMenu { background:#141418; border:1px solid #2A2A32; border-radius:10px; padding:4px; color:#F4F1EC; }"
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
        """Add a lightweight system tray icon so Nue can always be brought back to front."""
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
        self._reset_position_top_center()
        self.show()
        self.raise_()
        self.activateWindow()

    def closeEvent(self, event) -> None:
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
        except Exception as exc:
            self.pill_label.setText("Mic error")
            self.status_lbl.setText(f"Microphone unavailable: {exc}")
            self.mascot.set_mood("error")

    def _stop_listening(self) -> None:
        if not self._listening:
            return
        self._listening = False
        self._utterance_flush_timer.stop()
        self._pending_utterance_parts.clear()
        self.audio_pipeline.stop()
        self.stt.cancel_session()
        self.mic_btn.setProperty("active", False)
        self.mic_btn.setIcon(_draw_vector_icon("mic", "#ECE8E1", 15))
        self._repolish(self.mic_btn)
        self.mascot.set_mood("idle")
        self.pill_label.setText("Nue")
        self.status_lbl.setText("Ready")

    def _toggle_dictate_mode(self) -> None:
        self._dictate_mode = not self._dictate_mode
        self.dictate_btn.setProperty("dictateActive", self._dictate_mode)
        self.dictate_btn.setIcon(
            _draw_vector_icon("dictate", "#101414" if self._dictate_mode else "#ECE8E1", 15)
        )
        self._repolish(self.dictate_btn)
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
            self.mascot.set_mood("thinking")
            self.pill_label.setText("Thinking...")
            self.stop_inline_btn.show()
        else:
            self.mascot.set_mood("writing")
            self.pill_label.setText("Dictating...")

        def _worker() -> None:
            resp = self.agent.handle_utterance(text, dictate_mode=dictate_mode, persist_chat=not dictate_mode)
            self.response_ready.emit(resp)

        threading.Thread(target=_worker, name="nue-agent-turn", daemon=True).start()

    # ── Audio Pipeline Worker Callbacks (Background Thread -> Qt Signals) ──
    def _on_speech_start(self, pre_roll_pcm) -> None:
        # Cancel any pending continuation timer if the user resumed speaking after a pause/stutter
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
        # Merge into continuation buffer; wait 480 ms before dispatching so mid-sentence
        # stutters/pauses stitch into one complete punctuated utterance.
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
        if resp.intent == "dictate_pure":
            self.status_lbl.setText(resp.reply_text or "Inserted dictated text.")
            self.pill_label.setText("Dictate ON" if self._dictate_mode else "Nue")
            self.mascot.set_mood("listening" if self._listening else "idle")
            return

        # 1. Start Kokoro TTS narration IMMEDIATELY the instant the response finishes!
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

        # 2. Render reply card and update pill state
        if resp.reply_text:
            self._append_chat_card("assistant", resp.reply_text)
        self.mode_pill.setText(self.agent.bridge.mode_label)
        if not will_speak:
            self.stop_inline_btn.hide()
            self.mascot.set_mood("success" if resp.ok else "error")
            self.pill_label.setText("Listening..." if self._listening else "Nue")

        if resp.tier3_request is not None and not resp.tier3_request.confirmed and not resp.tier3_request.denied:
            dlg = Tier3ConfirmDialog(resp.tier3_request, self.agent.tier3_gate, parent=self)
            dlg.exec()

    def _on_action_state_ui(self, active: bool, label: str) -> None:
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

    def _on_capture_state_ui(self, active: bool) -> None:
        self.capture_badge.setVisible(active)

    def _on_health_ui(self, health: FrameHealth) -> None:
        if health.warning and self._listening:
            self.status_lbl.setText(health.warning)

    def _on_mode_status_ui(self, label: str) -> None:
        self.mode_pill.setText(label or "Ready")

    def _on_tts_state_ui(self, speaking: bool) -> None:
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

    # ── Expand / Collapse Notch ──
    def _toggle_expanded(self) -> None:
        self._set_expanded(not self._expanded)

    def _set_expanded(self, expanded: bool) -> None:
        if self._expanded == expanded:
            return
        old_w = self.width()
        self._expanded = expanded
        self.shell.setProperty("expanded", expanded)
        self._repolish(self.shell)
        self.drawer.setVisible(expanded)
        self.expand_btn.setIcon(
            _draw_vector_icon("collapse" if expanded else "expand", "#ECE8E1", 15)
        )
        new_w = (self.EXPANDED_WIDTH if expanded else self.RESTING_WIDTH) + 20
        self._recenter_width_change(old_w, new_w)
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
            on_clear_history=self._clear_all_history,
            on_reset_position=self._reset_position_top_center,
            parent=self,
        )
        if dlg.exec() == QDialog.DialogCode.Accepted:
            s = self.settings_store.settings
            self.setWindowOpacity(s.opacity)
            self.stt.set_custom_vocab(s.custom_vocab)
            self.audio_pipeline.set_tail_hangover_ms(s.pause_tolerance_ms)
            spec = get_voice_spec(s.kokoro_voice)
            self.agent.warm_up_backend_async(on_status=lambda lbl: self.mode_status_changed.emit(lbl))
            self.status_lbl.setText(
                f"Voice: {spec.label} · " + ("Offline-Only" if s.offline_only else "Online + Offline")
            )

    def _clear_all_history(self) -> None:
        self.agent.reset_history()
        self._clear_chat_widgets()
        self.status_lbl.setText("Cleared Nue history.")
