"""Unified Observation builder for Nue computer-use agent."""

from __future__ import annotations

from dataclasses import dataclass, field
from typing import Any, Dict, List, Optional, Tuple

from nue_agent.ipc import utc_now_iso
from nue_agent.perception.capture import ScreenRingBuffer
from nue_agent.perception.coords import DisplayGeometry, get_primary_display_geometry
from nue_agent.perception.uia_ocr import OcrTarget, UiElement, WindowsMediaOcr, inspect_uia_tree


@dataclass
class Observation:
    timestamp: str
    active_window: str
    hwnd: int
    process: str
    pid: int
    focused_control: Dict[str, Any]
    selected_text: str
    cursor_position: Tuple[int, int]
    elements: List[UiElement]
    ocr_text: str
    geometry: DisplayGeometry
    ocr_targets: List[OcrTarget] = field(default_factory=list)
    screenshot_data_url: Optional[str] = None
    model_image_width: int = 1280
    model_image_height: int = 720
    screen_changed: bool = True
    diff_score: float = 1.0
    capture_backend: str = "wgc_compatible_dwm"
    _index: Dict[str, Any] = field(default_factory=dict, repr=False)

    def __post_init__(self) -> None:
        self._index = {el.id: el for el in self.elements}
        for ot in self.ocr_targets:
            self._index[ot.id] = ot

    def get_element(self, element_id: str) -> Optional[Any]:
        return self._index.get(element_id)

    def find_by_text(self, query: str) -> Optional[Any]:
        """Find best matching clickable UIA element (e#) or OCR text box (o#) by label text."""
        q = (query or "").strip().lower()
        if not q:
            return None
        # Prefer exact UIA match -> exact OCR match -> substring UIA -> substring OCR
        for el in self.elements:
            if el.name.strip().lower() == q:
                return el
        for ot in self.ocr_targets:
            if ot.text.strip().lower() == q:
                return ot
        for el in self.elements:
            if q in el.name.strip().lower() or (el.automation_id and q in el.automation_id.lower()):
                return el
        for ot in self.ocr_targets:
            if q in ot.text.strip().lower():
                return ot
        return None

    def to_model_summary(self, max_elements: int = 60, max_ocr_targets: int = 60, max_ocr_chars: int = 2500) -> Dict[str, Any]:
        return {
            "timestamp": self.timestamp,
            "active_window": self.active_window,
            "process": self.process,
            "focused_control": self.focused_control,
            "selected_text": self.selected_text[:500],
            "cursor_position": list(self.cursor_position),
            "display_dpi": self.geometry.dpi,
            "physical_resolution": [self.geometry.physical_width, self.geometry.physical_height],
            "model_image_size": [self.model_image_width, self.model_image_height],
            "screen_changed": self.screen_changed,
            "elements": [el.to_dict() for el in self.elements[:max_elements]],
            "ocr_targets": [ot.to_dict() for ot in self.ocr_targets[:max_ocr_targets]],
            "ocr_text": self.ocr_text[:max_ocr_chars],
        }


class DesktopObserver:
    """Produces unified desktop observations with diff-gated screenshots and UIA IDs."""

    def __init__(self, max_model_width: int = 1280) -> None:
        self.max_model_width = max_model_width
        self.ring = ScreenRingBuffer(maxlen=6)
        self.ocr = WindowsMediaOcr()
        self.last_observation: Optional[Observation] = None

    def observe(
        self,
        *,
        include_screenshot: bool = True,
        include_ocr: bool = False,
        force_frame: bool = False,
        max_elements: int = 80,
        annotate_screenshot: bool = True,
    ) -> Observation:
        uia_res = inspect_uia_tree(max_elements=max_elements)
        win = uia_res.get("window", {})
        elements: List[UiElement] = uia_res.get("elements", [])

        frame = self.ring.capture_now()
        should_send, diff_score = self.ring.should_send_frame(frame, force=force_frame)

        ocr_text = ""
        ocr_targets: List[OcrTarget] = []
        # Run fast persistent WinRT OCR whenever requested OR whenever sending a frame
        # so custom/Qt/Electron/canvas apps (like OBS, Discord, games) ALWAYS get clickable o1..oN boxes!
        if include_ocr or (include_screenshot and should_send):
            ocr_text, ocr_targets = self.ocr.recognize_image_with_boxes(
                frame.image,
                origin_x=frame.geometry.origin_x,
                origin_y=frame.geometry.origin_y,
            )

        shot_url: Optional[str] = None
        mw, mh = self.max_model_width, int(round(self.max_model_width * frame.geometry.physical_height / max(1, frame.geometry.physical_width)))
        if include_screenshot and should_send:
            shot_url, mw, mh = self.ring.encode_for_model(
                frame,
                max_width=self.max_model_width,
                elements=elements,
                ocr_targets=ocr_targets,
                annotate=annotate_screenshot,
            )

        cur = win.get("cursor", [0, 0])
        obs = Observation(
            timestamp=utc_now_iso(),
            active_window=str(win.get("title", "")),
            hwnd=int(win.get("hwnd", 0)),
            process=str(win.get("process", "")),
            pid=int(win.get("pid", 0)),
            focused_control=uia_res.get("focused_control", {}),
            selected_text=str(uia_res.get("selected_text", "")),
            cursor_position=(int(cur[0]), int(cur[1])),
            elements=elements,
            ocr_text=ocr_text,
            ocr_targets=ocr_targets,
            geometry=frame.geometry or get_primary_display_geometry(),
            screenshot_data_url=shot_url,
            model_image_width=mw,
            model_image_height=mh,
            screen_changed=should_send,
            diff_score=diff_score,
            capture_backend=frame.backend,
        )
        self.last_observation = obs
        return obs

    def close(self) -> None:
        self.ocr.close()
