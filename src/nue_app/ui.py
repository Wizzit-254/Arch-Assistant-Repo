"""PySide6 floating dark companion UI for Nue Desktop Assistant.

Features:
  - Draggable frameless floating pill bar matching Nue's dark surface identity
    (`#181716` / `#242321` / `#F5F0E8`) with mascot face moods from `Nue\\assets\\face\\`
  - Live Moonshine 123M Mic button with real-time provisional partials in the input box
  - Distinct Dictate mode toggle (strict pure dictation — zero command execution)
  - Expandable Nue chat drawer (separate `nue.db` history) with per-reply Copy & Narrate
  - Visible screen-capture indicator badge
  - Settings dialog with grouped 10-voice Kokoro-82M picker (Female 5 / Male 5, hidden raw IDs,
    individual offline Preview button per voice), Offline-Only toggle, Speak Replies toggle,
    Speed slider, Microphone selector, Opt-In Wake Phrase toggle, and Clear History button
  - Active-Action Safety Overlay with red Stop button & double-Escape cancel shortcut
  - Tier-3 Confirmation Dialog enforcing a live 3-second countdown before Confirm unlocks
"""

from __future__ import annotations

import threading
import time
from pathlib import Path
from typing import Optional

from PySide6.QtCore import QEvent, QPoint, QSize, Qt, QTimer, Signal
from PySide6.QtGui import QColor, QFont, QIcon, QKeySequence, QMouseEvent, QPixmap, QShortcut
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
    QMessageBox,
    QPushButton,
    QRadioButton,
    QScrollArea,
    QSlider,
    QVBoxLayout,
    QWidget,
)

from . import APP_NAME, APP_VERSION
from .audio_pipeline import AudioCapturePipeline, BargeInGuard, FrameHealth, list_input_devices
from .config import NueDatabase, NueSettings, RuntimePaths, SettingsStore, resolve_runtime_paths
from .desktop_agent import AgentResponse, DesktopAgent, Tier3ConfirmationRequest, Tier3Gate
from .stt_moonshine import MoonshineSTTEngine
from .tts_kokoro import KOKORO_VOICES, KokoroTTSEngine, get_voice_spec, voices_by_gender

DARK_STYLESHEET = """
QWidget {
    color: #F5F0E8;
    font-family: "Segoe UI", "SF Pro Text", sans-serif;
    font-size: 13px;
}
QFrame#PillBar {
    background-color: #181716;
    border: 1px solid #32302C;
    border-radius: 24px;
}
QFrame#DrawerPanel {
    background-color: #181716;
    border: 1px solid #32302C;
    border-radius: 18px;
}
QFrame#MessageCardUser {
    background-color: #2A2724;
    border: 1px solid #3B3732;
    border-radius: 12px;
}
QFrame#MessageCardAssistant {
    background-color: #242321;
    border: 1px solid #34322E;
    border-radius: 12px;
}
QLineEdit {
    background-color: #242321;
    border: 1px solid #383530;
    border-radius: 14px;
    padding: 7px 12px;
    color: #F5F0E8;
    selection-background-color: #E07A5F;
}
QLineEdit:focus {
    border: 1px solid #E07A5F;
}
QPushButton {
    background-color: #242321;
    border: 1px solid #383530;
    border-radius: 12px;
    padding: 6px 11px;
    color: #F5F0E8;
    font-weight: 500;
}
QPushButton:hover {
    background-color: #2F2D2A;
    border-color: #4D4942;
}
QPushButton:pressed {
    background-color: #3A3733;
}
QPushButton[active="true"] {
    background-color: #E07A5F;
    border-color: #F29C85;
    color: #181716;
    font-weight: 700;
}
QPushButton[dictateActive="true"] {
    background-color: #2A9D8F;
    border-color: #52C4B6;
    color: #101414;
    font-weight: 700;
}
QPushButton#StopButton {
    background-color: #D94848;
    border: 1px solid #F06A6A;
    color: #FFFFFF;
    font-weight: 700;
    border-radius: 12px;
    padding: 5px 14px;
}
QPushButton#StopButton:hover {
    background-color: #E65555;
}
QPushButton#SmallActionBtn {
    background-color: #1E1D1B;
    border: 1px solid #33302C;
    border-radius: 8px;
    padding: 3px 8px;
    font-size: 11px;
    color: #CFC7BC;
}
QPushButton#SmallActionBtn:hover {
    background-color: #2D2B28;
    color: #F5F0E8;
}
QDialog {
    background-color: #181716;
}
QFrame#SettingsCard {
    background-color: #242321;
    border: 1px solid #34322E;
    border-radius: 12px;
}
QComboBox {
    background-color: #1E1D1B;
    border: 1px solid #3A3732;
    border-radius: 8px;
    padding: 5px 10px;
}
QScrollArea {
    border: none;
    background: transparent;
}
"""


class MascotFaceWidget(QLabel):
    """Displays Nue's mascot face mood from `Nue\\assets\\face\\pack\\<mood>\\`."""

    def __init__(self, paths: RuntimePaths, size: int = 38, parent: Optional[QWidget] = None) -> None:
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
        self._anim_timer.setInterval(90)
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
            # Load up to 24 evenly sampled frames for smooth low-CPU animation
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
    """Compact always-on-top status pill + red Stop button shown during desktop actions."""

    stop_requested = Signal()

    def __init__(self) -> None:
        super().__init__(
            None,
            Qt.WindowType.FramelessWindowHint
            | Qt.WindowType.WindowStaysOnTopHint
            | Qt.WindowType.Tool,
        )
        self.setAttribute(Qt.WidgetAttribute.WA_TranslucentBackground)
        self.setStyleSheet(DARK_STYLESHEET)

        outer = QVBoxLayout(self)
        outer.setContentsMargins(6, 6, 6, 6)

        frame = QFrame()
        frame.setObjectName("PillBar")
        row = QHBoxLayout(frame)
        row.setContentsMargins(14, 8, 10, 8)
        row.setSpacing(10)

        self._dot = QLabel("●")
        self._dot.setStyleSheet("color: #E07A5F; font-size: 14px;")
        self._label = QLabel("Working...")
        self._label.setStyleSheet("font-weight: 600; color: #F5F0E8;")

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
            y = geo.top() + 18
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
        self.setStyleSheet(DARK_STYLESHEET)

        layout = QVBoxLayout(self)
        layout.setSpacing(12)
        layout.setContentsMargins(18, 18, 18, 18)

        header = QLabel("Tier-3 Safety Confirmation Required")
        header.setStyleSheet("font-size: 15px; font-weight: 700; color: #F28B82;")
        layout.addWidget(header)

        desc = QLabel(
            "This action may submit, send, publish, or delete data outside Nue. "
            "Review the details carefully before confirming."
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
    """Nue Settings: Grouped 10-voice Kokoro-82M picker, Offline-Only, Mic, Speed, Wake, History."""

    history_cleared = Signal()

    def __init__(
        self,
        settings_store: SettingsStore,
        tts_engine: KokoroTTSEngine,
        on_clear_history,
        parent: Optional[QWidget] = None,
    ) -> None:
        super().__init__(parent)
        self.settings_store = settings_store
        self.tts_engine = tts_engine
        self._on_clear_history = on_clear_history
        self._selected_voice_id = settings_store.settings.kokoro_voice

        self.setWindowTitle(f"{APP_NAME} Settings")
        self.setMinimumSize(520, 620)
        self.setStyleSheet(DARK_STYLESHEET)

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
        vlay.setSpacing(8)

        title_lbl = QLabel("Offline Voice (Kokoro-82M)")
        title_lbl.setStyleSheet("font-size: 14px; font-weight: 700;")
        vlay.addWidget(title_lbl)

        sub_lbl = QLabel("100% local neural speech synthesis — choose a voice and preview offline.")
        sub_lbl.setStyleSheet("color: #A8A29E; font-size: 12px;")
        vlay.addWidget(sub_lbl)

        self._voice_group = QButtonGroup(self)
        self._voice_group.setExclusive(True)
        self._radio_to_voice_id: dict[QRadioButton, str] = {}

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

                # Display ONLY friendly name + accent; never display raw IDs like `af_heart`
                radio = QRadioButton(f"{spec.label}  —  {spec.accent}")
                radio.setProperty("voice_id", spec.voice_id)
                if spec.voice_id == self._selected_voice_id:
                    radio.setChecked(True)
                radio.toggled.connect(lambda checked, vid=spec.voice_id: self._select_voice(vid, checked))
                self._voice_group.addButton(radio)
                self._radio_to_voice_id[radio] = spec.voice_id

                preview_btn = QPushButton("Preview")
                preview_btn.setObjectName("SmallActionBtn")
                preview_btn.setFixedWidth(74)
                preview_btn.clicked.connect(lambda _=False, vid=spec.voice_id: self._preview_voice(vid))

                row_l.addWidget(radio, 1)
                row_l.addWidget(preview_btn, 0)
                vlay.addWidget(row_w)

        body.addWidget(voice_card)

        # ── Speech & Privacy Controls ──
        ctrl_card = QFrame()
        ctrl_card.setObjectName("SettingsCard")
        clay = QVBoxLayout(ctrl_card)
        clay.setContentsMargins(14, 12, 14, 12)
        clay.setSpacing(10)

        self._offline_chk = QCheckBox("Offline-Only Mode (strict zero external network egress)")
        self._offline_chk.setChecked(settings.offline_only)
        clay.addWidget(self._offline_chk)

        self._speak_chk = QCheckBox("Speak voice replies automatically")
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

        # Microphone selector
        mic_row = QHBoxLayout()
        mic_row.addWidget(QLabel("Microphone:"))
        self._mic_combo = QComboBox()
        self._mic_combo.addItem("System Default", None)
        for dev in list_input_devices():
            label = f"{dev.name} ({dev.hostapi})"
            self._mic_combo.addItem(label, dev.index)
        if settings.mic_device is not None:
            for i in range(self._mic_combo.count()):
                if self._mic_combo.itemData(i) == settings.mic_device:
                    self._mic_combo.setCurrentIndex(i)
                    break
        mic_row.addWidget(self._mic_combo, 1)
        clay.addLayout(mic_row)

        # Clear Nue history button
        clear_row = QHBoxLayout()
        clear_btn = QPushButton("Clear Nue History")
        clear_btn.clicked.connect(self._handle_clear_history)
        clear_row.addWidget(clear_btn)
        clear_row.addStretch(1)
        clay.addLayout(clear_row)

        body.addWidget(ctrl_card)
        body.addStretch(1)

        scroll.setWidget(content)
        root.addWidget(scroll, 1)

        # Save / Close bar
        footer = QHBoxLayout()
        footer.addStretch(1)
        cancel_btn = QPushButton("Cancel")
        cancel_btn.clicked.connect(self.reject)
        save_btn = QPushButton("Save Settings")
        save_btn.setProperty("active", True)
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
            "Delete all saved Nue conversation history? (Arch history is completely untouched.)",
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
            mic_device=self._mic_combo.currentData(),
        )
        self.accept()


class NueWindow(QWidget):
    """Floating draggable Nue Desktop Companion window."""

    partial_received = Signal(str)
    final_received = Signal(str)
    response_ready = Signal(object)  # AgentResponse
    action_state_changed = Signal(bool, str)
    capture_state_changed = Signal(bool)
    health_updated = Signal(object)  # FrameHealth
    tts_state_changed = Signal(bool)
    tier3_requested = Signal(object, object)  # (Tier3ConfirmationRequest, threading.Event)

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
        self.setStyleSheet(DARK_STYLESHEET)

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
            on_action_state=lambda active, label: self.action_state_changed.emit(active, label),
            on_screen_capture_state=lambda active: self.capture_state_changed.emit(active),
            tier3_prompt_callback=self._prompt_tier3_blocking,
        )

        self._stt_session_gen: int = 0
        self._listening = False
        self._dictate_mode = False
        self._drawer_open = False
        self._drag_pos: Optional[QPoint] = None
        self._last_esc_ts = 0.0
        self._tier3_result: dict[str, bool] = {}

        self.audio_pipeline = AudioCapturePipeline(
            device_index=settings_store.settings.mic_device,
            barge_in_guard=self.barge_in_guard,
            on_speech_start=self._on_speech_start,
            on_audio_chunk=self._on_audio_chunk,
            on_speech_end=self._on_speech_end,
            on_barge_in=self._on_barge_in,
            on_health=lambda h: self.health_updated.emit(h),
        )

        self.safety_overlay = ActionSafetyOverlay()
        self.safety_overlay.stop_requested.connect(self._handle_stop)

        self._build_ui()
        self._connect_signals()
        self._load_history_cards()
        self.setWindowOpacity(self.settings_store.settings.opacity)
        self._position_top_center()

    def _build_ui(self) -> None:
        root = QVBoxLayout(self)
        root.setContentsMargins(10, 10, 10, 10)
        root.setSpacing(8)

        # ── Main Floating Pill Bar ──
        self.pill = QFrame()
        self.pill.setObjectName("PillBar")
        shadow = QGraphicsDropShadowEffect(self.pill)
        shadow.setBlurRadius(24)
        shadow.setOffset(0, 6)
        shadow.setColor(QColor(0, 0, 0, 140))
        self.pill.setGraphicsEffect(shadow)

        pill_layout = QHBoxLayout(self.pill)
        pill_layout.setContentsMargins(12, 8, 12, 8)
        pill_layout.setSpacing(8)

        self.mascot = MascotFaceWidget(self.paths, size=36)
        pill_layout.addWidget(self.mascot)

        # Capture indicator badge (hidden unless reading screen)
        self.capture_badge = QLabel("SCREEN")
        self.capture_badge.setStyleSheet(
            "background-color: #3B82F6; color: #FFFFFF; font-size: 10px; "
            "font-weight: 700; border-radius: 6px; padding: 2px 6px;"
        )
        self.capture_badge.hide()
        pill_layout.addWidget(self.capture_badge)

        # Dictate indicator badge
        self.dictate_badge = QLabel("DICTATE")
        self.dictate_badge.setStyleSheet(
            "background-color: #2A9D8F; color: #101414; font-size: 10px; "
            "font-weight: 700; border-radius: 6px; padding: 2px 6px;"
        )
        self.dictate_badge.hide()
        pill_layout.addWidget(self.dictate_badge)

        self.input_box = QLineEdit()
        self.input_box.setPlaceholderText("Ask Nue, say a command, or toggle Dictate...")
        self.input_box.setMinimumWidth(280)
        self.input_box.returnPressed.connect(self._send_text_input)
        pill_layout.addWidget(self.input_box, 1)

        self.mic_btn = QPushButton("Mic")
        self.mic_btn.setToolTip("Toggle offline Moonshine 123M voice listening")
        self.mic_btn.clicked.connect(self._toggle_mic)
        pill_layout.addWidget(self.mic_btn)

        self.dictate_btn = QPushButton("Dictate")
        self.dictate_btn.setToolTip("Pure dictation mode — inserts spoken text verbatim, never runs commands")
        self.dictate_btn.clicked.connect(self._toggle_dictate_mode)
        pill_layout.addWidget(self.dictate_btn)

        self.screen_btn = QPushButton("Screen")
        self.screen_btn.setToolTip("Read & answer what is on your active window")
        self.screen_btn.clicked.connect(self._trigger_screen_answer)
        pill_layout.addWidget(self.screen_btn)

        self.send_btn = QPushButton("Send")
        self.send_btn.clicked.connect(self._send_text_input)
        pill_layout.addWidget(self.send_btn)

        self.drawer_btn = QPushButton("Chat")
        self.drawer_btn.setToolTip("Expand / collapse Nue chat history")
        self.drawer_btn.clicked.connect(self._toggle_drawer)
        pill_layout.addWidget(self.drawer_btn)

        self.settings_btn = QPushButton("Settings")
        self.settings_btn.setToolTip("Voice, offline-only, microphone, and privacy settings")
        self.settings_btn.clicked.connect(self._open_settings)
        pill_layout.addWidget(self.settings_btn)

        close_btn = QPushButton("×")
        close_btn.setFixedWidth(28)
        close_btn.setToolTip("Close Nue")
        close_btn.clicked.connect(self.close)
        pill_layout.addWidget(close_btn)

        root.addWidget(self.pill)

        # ── Expandable Chat Drawer ──
        self.drawer = QFrame()
        self.drawer.setObjectName("DrawerPanel")
        self.drawer.setMinimumHeight(280)
        self.drawer.setMaximumHeight(420)
        drawer_lay = QVBoxLayout(self.drawer)
        drawer_lay.setContentsMargins(12, 10, 12, 10)
        drawer_lay.setSpacing(6)

        drawer_head = QHBoxLayout()
        self.status_lbl = QLabel("Ready — Offline voice local")
        self.status_lbl.setStyleSheet("color: #A8A29E; font-size: 12px;")
        drawer_head.addWidget(self.status_lbl, 1)

        stop_small = QPushButton("Stop")
        stop_small.setObjectName("SmallActionBtn")
        stop_small.clicked.connect(self._handle_stop)
        drawer_head.addWidget(stop_small)
        drawer_lay.addLayout(drawer_head)

        self.chat_scroll = QScrollArea()
        self.chat_scroll.setWidgetResizable(True)
        self.chat_container = QWidget()
        self.chat_layout = QVBoxLayout(self.chat_container)
        self.chat_layout.setContentsMargins(2, 2, 2, 2)
        self.chat_layout.setSpacing(8)
        self.chat_layout.addStretch(1)
        self.chat_scroll.setWidget(self.chat_container)
        drawer_lay.addWidget(self.chat_scroll, 1)

        self.drawer.hide()
        root.addWidget(self.drawer)

        # Double-Escape quick stop shortcut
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
        self.tier3_requested.connect(self._show_tier3_dialog_ui)

    def _position_top_center(self) -> None:
        self.adjustSize()
        screen = QApplication.primaryScreen()
        if screen is not None:
            geo = screen.availableGeometry()
            x = geo.center().x() - self.width() // 2
            y = geo.top() + 56
            self.move(x, y)

    # ── Draggable Frameless Window ──
    def mousePressEvent(self, event: QMouseEvent) -> None:
        if event.button() == Qt.MouseButton.LeftButton:
            self._drag_pos = event.globalPosition().toPoint() - self.frameGeometry().topLeft()
            event.accept()

    def mouseMoveEvent(self, event: QMouseEvent) -> None:
        if self._drag_pos is not None and event.buttons() & Qt.MouseButton.LeftButton:
            self.move(event.globalPosition().toPoint() - self._drag_pos)
            event.accept()

    def mouseReleaseEvent(self, event: QMouseEvent) -> None:
        self._drag_pos = None

    def closeEvent(self, event) -> None:
        self._stop_listening()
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
            self.audio_pipeline.start(device_index=self.settings_store.settings.mic_device)
            self._listening = True
            self.mic_btn.setProperty("active", True)
            self.mic_btn.style().unpolish(self.mic_btn)
            self.mic_btn.style().polish(self.mic_btn)
            self.mic_btn.setText("Listening")
            self.mascot.set_mood("listening")
            self.status_lbl.setText("Listening offline with Moonshine 123M...")
        except Exception as exc:
            self.status_lbl.setText(f"Microphone unavailable: {exc}")
            self.mascot.set_mood("error")

    def _stop_listening(self) -> None:
        if not self._listening:
            return
        self._listening = False
        self.audio_pipeline.stop()
        self.stt.cancel_session()
        self.mic_btn.setProperty("active", False)
        self.mic_btn.style().unpolish(self.mic_btn)
        self.mic_btn.style().polish(self.mic_btn)
        self.mic_btn.setText("Mic")
        self.mascot.set_mood("idle")
        self.status_lbl.setText("Ready")

    def _toggle_dictate_mode(self) -> None:
        self._dictate_mode = not self._dictate_mode
        self.dictate_btn.setProperty("dictateActive", self._dictate_mode)
        self.dictate_btn.style().unpolish(self.dictate_btn)
        self.dictate_btn.style().polish(self.dictate_btn)
        self.dictate_badge.setVisible(self._dictate_mode)
        if self._dictate_mode:
            self.input_box.setPlaceholderText("DICTATE MODE — spoken or typed text inserts verbatim...")
            self.status_lbl.setText("Dictate Mode ON (commands disabled)")
            if not self._listening:
                self._start_listening()
        else:
            self.input_box.setPlaceholderText("Ask Nue, say a command, or toggle Dictate...")
            self.status_lbl.setText("Command & Chat Mode")

    def _trigger_screen_answer(self) -> None:
        self._ensure_drawer_open()
        self._submit_utterance("answer this", dictate_mode=False)

    def _send_text_input(self) -> None:
        text = self.input_box.text().strip()
        if not text:
            return
        self.input_box.clear()
        if not self._dictate_mode:
            self._ensure_drawer_open()
        self._submit_utterance(text, dictate_mode=self._dictate_mode)

    def _submit_utterance(self, text: str, dictate_mode: bool) -> None:
        if not dictate_mode:
            self._append_chat_card("user", text)
            self.mascot.set_mood("thinking")
        else:
            self.mascot.set_mood("writing")

        def _worker() -> None:
            resp = self.agent.handle_utterance(text, dictate_mode=dictate_mode, persist_chat=not dictate_mode)
            self.response_ready.emit(resp)

        threading.Thread(target=_worker, name="nue-agent-turn", daemon=True).start()

    # ── Audio Pipeline Worker Callbacks (Background Thread -> Qt Signals) ──
    def _on_speech_start(self, pre_roll_pcm) -> None:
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
        self.input_box.setText(text)
        self.mascot.set_mood("listening")

    def _on_final_ui(self, text: str) -> None:
        self.input_box.clear()
        if not text.strip():
            return
        if not self._dictate_mode:
            self._ensure_drawer_open()
        self._submit_utterance(text, dictate_mode=self._dictate_mode)

    def _on_response_ui(self, resp: AgentResponse) -> None:
        if resp.intent == "dictate_pure":
            self.status_lbl.setText(resp.reply_text or "Inserted dictated text.")
            self.mascot.set_mood("listening" if self._listening else "idle")
            return

        if resp.reply_text:
            self._append_chat_card("assistant", resp.reply_text)
        self.mascot.set_mood("success" if resp.ok else "error")

        if resp.tier3_request is not None and not resp.tier3_request.confirmed and not resp.tier3_request.denied:
            dlg = Tier3ConfirmDialog(resp.tier3_request, self.agent.tier3_gate, parent=self)
            dlg.exec()

        settings = self.settings_store.settings
        if settings.speak_replies and resp.speak and resp.reply_text:
            self.tts.speak(
                resp.reply_text,
                voice_id=settings.kokoro_voice,
                speed=settings.speech_speed,
                on_start=lambda: self.tts_state_changed.emit(True),
                on_finish=lambda _c: self.tts_state_changed.emit(False),
            )

    def _on_action_state_ui(self, active: bool, label: str) -> None:
        if active:
            self.mascot.set_mood("working")
            self.status_lbl.setText(label or "Working...")
            self.safety_overlay.show_status(label or "Working...")
        else:
            self.safety_overlay.hide()
            self.mascot.set_mood("listening" if self._listening else "idle")

    def _on_capture_state_ui(self, active: bool) -> None:
        self.capture_badge.setVisible(active)

    def _on_health_ui(self, health: FrameHealth) -> None:
        if health.warning and self._listening:
            self.status_lbl.setText(health.warning)

    def _on_tts_state_ui(self, speaking: bool) -> None:
        if speaking:
            self.mascot.set_mood("speaking")
            self.status_lbl.setText("Speaking offline (Kokoro-82M)...")
        else:
            self.mascot.set_mood("listening" if self._listening else "idle")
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

    def _handle_stop(self) -> None:
        self.agent.stop()
        self.tts.stop()
        self.stt.cancel_session()
        self.safety_overlay.hide()
        self.status_lbl.setText("Stopped.")
        self.mascot.set_mood("idle")

    # ── Chat Drawer & History ──
    def _toggle_drawer(self) -> None:
        self._drawer_open = not self._drawer_open
        self.drawer.setVisible(self._drawer_open)
        self.adjustSize()

    def _ensure_drawer_open(self) -> None:
        if not self._drawer_open:
            self._drawer_open = True
            self.drawer.show()
            self.adjustSize()

    def _load_history_cards(self) -> None:
        for msg in self.db.get_messages(self.agent.session_id, limit=50):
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
        clay.setSpacing(6)

        who = QLabel("You" if role == "user" else "Nue")
        who.setStyleSheet(
            "font-size: 11px; font-weight: 700; color: "
            + ("#A8A29E;" if role == "user" else "#E07A5F;")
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

        # Insert before trailing stretch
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
            parent=self,
        )
        if dlg.exec() == QDialog.DialogCode.Accepted:
            s = self.settings_store.settings
            self.setWindowOpacity(s.opacity)
            self.stt.set_custom_vocab(s.custom_vocab)
            spec = get_voice_spec(s.kokoro_voice)
            self.status_lbl.setText(
                f"Voice: {spec.label} ({spec.accent}) · "
                + ("Offline-Only" if s.offline_only else "Local + Online")
            )

    def _clear_all_history(self) -> None:
        self.agent.reset_history()
        self._clear_chat_widgets()
        self.status_lbl.setText("Cleared Nue history.")
