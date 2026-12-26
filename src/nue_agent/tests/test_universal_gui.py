"""Universal Human-Like Visual GUI Clicking, Hovering, Dragging, & Typing Test.

Spawns a REAL custom-drawn Windows canvas app with ZERO native UIA buttons
(simulating OBS Qt panels, Electron canvases, Photoshop, or games) and verifies:
  1. Windows.Media.Ocr extracts clickable o1..oN bounding boxes + annotated SoM/grid JPEG.
  2. Smooth human mouse clicking via OCR target_text, o# element_id, right-click, hover, drag slider, and coordinate type_text.
  3. Automatic natural routing in DesktopAgent (OBS, Discord, socials, browser, files -> NueAgentService).
  4. Live online vision agent clicking a zero-UIA canvas button end-to-end and verifying visual state change.
"""

from __future__ import annotations

import base64
import io
import json
import os
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

from PIL import Image

ROOT = Path(__file__).resolve().parents[3]
if str(ROOT / "src") not in sys.path:
    sys.path.insert(0, str(ROOT / "src"))

from nue_agent.actions.registry import ActionExecutor
from nue_agent.helper_client import NativeHelperClient
from nue_agent.perception.coords import physical_to_model
from nue_agent.perception.observer import DesktopObserver
from nue_agent.safety.audit import AuditLogger
from nue_agent.safety.gate import SafetyGate
from nue_agent.service import NueAgentService
from nue_app.desktop_agent import DesktopAgent, FastPathRouter

# Real standalone custom-painted Tkinter Canvas app with ZERO native Win32/UIA buttons!
_CANVAS_APP_CODE = r'''
import json, sys, tkinter as tk

state_path = sys.argv[1]
state = {
    "recording": False,
    "right_clicked": False,
    "hovered_scene": False,
    "slider_value": 10,
    "typed_text": "",
    "enter_pressed": False,
}

def save():
    with open(state_path, "w", encoding="utf-8") as f:
        json.dump(state, f)

root = tk.Tk()
root.title("Nue OBS Canvas Test App")
root.geometry("760x480+180+120")
root.configure(bg="#18181b")
root.attributes("-topmost", True)

canvas = tk.Canvas(root, width=760, height=480, bg="#18181b", highlightthickness=0)
canvas.pack(fill="both", expand=True)

# Custom painted button 1: START RECORDING (NO native Button widget -> ZERO UIA button!)
rec_rect = canvas.create_rectangle(40, 40, 300, 110, fill="#2563eb", outline="#93c5fd", width=2)
rec_txt = canvas.create_text(170, 75, text="START RECORDING", fill="#ffffff", font=("Segoe UI", 16, "bold"))

# Custom painted panel 2: AUDIO MIXER (for right-click test)
mix_rect = canvas.create_rectangle(340, 40, 580, 110, fill="#334155", outline="#94a3b8", width=2)
mix_txt = canvas.create_text(460, 75, text="AUDIO MIXER", fill="#ffffff", font=("Segoe UI", 16, "bold"))

# Custom painted panel 3: SCENE TWO (for hover test)
sc_rect = canvas.create_rectangle(40, 145, 300, 210, fill="#3f3f46", outline="#a1a1aa", width=2)
sc_txt = canvas.create_text(170, 177, text="SCENE TWO", fill="#ffffff", font=("Segoe UI", 15, "bold"))

# Custom painted horizontal slider (x=100..500, y=275)
canvas.create_text(160, 245, text="MIC VOLUME SLIDER", fill="#e4e4e7", font=("Segoe UI", 12, "bold"))
canvas.create_rectangle(100, 270, 500, 282, fill="#52525b", outline="")
knob = canvas.create_oval(126, 258, 154, 294, fill="#22c55e", outline="#ffffff", width=2)
slider_lbl = canvas.create_text(560, 276, text="10%", fill="#ffffff", font=("Segoe UI", 14, "bold"))

# Custom painted text input box (no native Entry widget — pure canvas key capture!)
canvas.create_text(140, 332, text="SCENE NAME BOX", fill="#e4e4e7", font=("Segoe UI", 12, "bold"))
box_rect = canvas.create_rectangle(40, 350, 460, 405, fill="#27272a", outline="#71717a", width=2)
box_txt = canvas.create_text(55, 377, text="", anchor="w", fill="#ffffff", font=("Segoe UI", 15))
box_focused = [False]
dragging = [False]

def on_left_press(ev):
    x, y = ev.x, ev.y
    if 40 <= x <= 300 and 40 <= y <= 110:
        state["recording"] = True
        canvas.itemconfig(rec_rect, fill="#dc2626")
        canvas.itemconfig(rec_txt, text="RECORDING ACTIVE")
        save()
    elif 95 <= x <= 505 and 250 <= y <= 305:
        dragging[0] = True
        _update_slider(x)
    elif 40 <= x <= 460 and 350 <= y <= 405:
        box_focused[0] = True
        canvas.itemconfig(box_rect, outline="#38bdf8", width=3)
    else:
        box_focused[0] = False
        canvas.itemconfig(box_rect, outline="#71717a", width=2)

def _update_slider(x):
    clamped = max(100, min(500, x))
    pct = int(round((clamped - 100) / 4.0))
    state["slider_value"] = pct
    canvas.coords(knob, clamped - 14, 258, clamped + 14, 294)
    canvas.itemconfig(slider_lbl, text=f"{pct}%")
    save()

def on_drag(ev):
    if dragging[0]:
        _update_slider(ev.x)

def on_release(ev):
    dragging[0] = False

def on_right_click(ev):
    if 340 <= ev.x <= 580 and 40 <= ev.y <= 110:
        state["right_clicked"] = True
        canvas.itemconfig(mix_rect, fill="#7c3aed")
        canvas.itemconfig(mix_txt, text="MIXER MENU OPEN")
        save()

def on_motion(ev):
    if 40 <= ev.x <= 300 and 145 <= ev.y <= 210:
        if not state["hovered_scene"]:
            state["hovered_scene"] = True
            canvas.itemconfig(sc_rect, fill="#0284c7")
            save()

def on_key(ev):
    if not box_focused[0]:
        return
    if ev.keysym == "Return":
        state["enter_pressed"] = True
        save()
    elif ev.keysym == "BackSpace":
        state["typed_text"] = state["typed_text"][:-1]
        canvas.itemconfig(box_txt, text=state["typed_text"])
        save()
    elif ev.char and ev.char.isprintable():
        state["typed_text"] += ev.char
        canvas.itemconfig(box_txt, text=state["typed_text"])
        save()

canvas.bind("<ButtonPress-1>", on_left_press)
canvas.bind("<B1-Motion>", on_drag)
canvas.bind("<ButtonRelease-1>", on_release)
canvas.bind("<Button-3>", on_right_click)
canvas.bind("<Motion>", on_motion)
root.bind("<Key>", on_key)
save()
root.mainloop()
'''


class UniversalGuiManipulationTests(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = Path(tempfile.mkdtemp(prefix="nue_univ_gui_"))
        self.app_script = self.tmp / "canvas_app.py"
        self.state_file = self.tmp / "state.json"
        self.app_script.write_text(_CANVAS_APP_CODE, encoding="utf-8")
        self.proc = subprocess.Popen(
            [sys.executable, str(self.app_script), str(self.state_file)],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        # Wait until canvas window renders and writes initial state
        deadline = time.monotonic() + 8.0
        while time.monotonic() < deadline and not self.state_file.exists():
            time.sleep(0.1)
        time.sleep(0.6)

        self.helper = NativeHelperClient()
        self.helper.start()
        self.observer = DesktopObserver()
        self.executor = ActionExecutor(
            gate=SafetyGate(offline_mode=False),
            audit=AuditLogger(path=self.tmp / "audit.jsonl"),
            helper=self.helper,
            observer=self.observer,
        )

    def tearDown(self) -> None:
        try:
            self.proc.terminate()
            self.proc.wait(timeout=3.0)
        except Exception:
            try:
                self.proc.kill()
            except Exception:
                pass
        self.observer.close()
        self.helper.close()

    def _read_state(self) -> dict:
        return json.loads(self.state_file.read_text(encoding="utf-8"))

    def test_1_ocr_boxes_som_grid_and_human_manipulation_on_zero_uia_canvas(self) -> None:
        # Focus our custom zero-UIA canvas window
        foc = self.executor.execute("focus_window", {"title": "Nue OBS Canvas Test App"}, task_id="u1", step_id=1)
        self.assertTrue(foc["ok"], foc)
        time.sleep(0.25)

        obs = self.observer.observe(include_screenshot=True, include_ocr=True, force_frame=True)
        self.assertGreater(len(obs.ocr_targets), 0, "WinRT OCR must return o1..oN clickable bounding boxes")
        self.assertIsNotNone(obs.screenshot_data_url)

        # Verify screenshot decodes cleanly as annotated JPEG
        raw_b64 = obs.screenshot_data_url.split(",", 1)[1]
        img = Image.open(io.BytesIO(base64.b64decode(raw_b64)))
        self.assertEqual(img.size, (obs.model_image_width, obs.model_image_height))

        # Verify OCR found the zero-UIA custom painted buttons
        rec_hit = obs.find_by_text("START RECORDING")
        mix_hit = obs.find_by_text("AUDIO MIXER")
        sc_hit = obs.find_by_text("SCENE TWO")
        box_lbl = obs.find_by_text("SCENE NAME BOX")
        knob_lbl = obs.find_by_text("MIC VOLUME SLIDER")
        self.assertIsNotNone(rec_hit, f"OCR targets: {[o.text for o in obs.ocr_targets]}")
        self.assertIsNotNone(mix_hit)
        self.assertIsNotNone(sc_hit)
        self.assertIsNotNone(box_lbl)
        self.assertIsNotNone(knob_lbl)

        # 1. Left-click custom canvas button via OCR target_text (no UIA!)
        r1 = self.executor.execute("click", {"target_text": "START RECORDING"}, task_id="u1", step_id=2)
        self.assertTrue(r1["ok"], r1)
        time.sleep(0.2)
        self.assertTrue(self._read_state()["recording"], "Canvas START RECORDING button was not activated")

        # 2. Right-click AUDIO MIXER via o# element_id
        r2 = self.executor.execute("click", {"element_id": mix_hit.id, "button": "right"}, task_id="u1", step_id=3)
        self.assertTrue(r2["ok"], r2)
        time.sleep(0.2)
        self.assertTrue(self._read_state()["right_clicked"], "Canvas AUDIO MIXER right-click failed")

        # 3. Smooth human hover over SCENE TWO
        r3 = self.executor.execute("click", {"element_id": sc_hit.id, "hover_only": True}, task_id="u1", step_id=4)
        self.assertTrue(r3["ok"], r3)
        time.sleep(0.2)
        self.assertTrue(self._read_state()["hovered_scene"], "Canvas SCENE TWO hover failed")

        # 4. Drag custom canvas slider using model-image grid coordinates
        # Slider track sits right below MIC VOLUME SLIDER (center x=160 logical -> inside 100..500, ~30 physical px below text)
        kx_phys = (knob_lbl.rect[0] + knob_lbl.rect[2]) // 2
        ky_phys = knob_lbl.rect[3] + 30
        tx_phys = kx_phys + 280
        m1x, m1y = physical_to_model(kx_phys, ky_phys, obs.model_image_width, obs.model_image_height, obs.geometry)
        m2x, m2y = physical_to_model(tx_phys, ky_phys, obs.model_image_width, obs.model_image_height, obs.geometry)
        r4 = self.executor.execute(
            "drag",
            {"from_x": m1x, "from_y": m1y, "to_x": m2x, "to_y": m2y},
            task_id="u1",
            step_id=5,
        )
        self.assertTrue(r4["ok"], r4)
        time.sleep(0.2)
        self.assertGreaterEqual(self._read_state()["slider_value"], 60, f"Slider value: {self._read_state()}")

        # 5. Click into unlabeled canvas input box via (x, y) and type text + Enter
        bx_phys = box_lbl.rect[0] + 40
        by_phys = box_lbl.rect[3] + 35
        mbx, mby = physical_to_model(bx_phys, by_phys, obs.model_image_width, obs.model_image_height, obs.geometry)
        r5 = self.executor.execute(
            "type_text",
            {"text": "Gaming Scene", "x": mbx, "y": mby, "press_enter": True},
            task_id="u1",
            step_id=6,
        )
        self.assertTrue(r5["ok"], r5)
        time.sleep(0.25)
        st = self._read_state()
        self.assertEqual(st["typed_text"], "Gaming Scene", st)
        self.assertTrue(st["enter_pressed"], st)

    def test_2_automatic_natural_routing_in_desktop_agent(self) -> None:
        router = FastPathRouter()
        should_route = [
            "open OBS and start recording",
            "in OBS switch to the Gaming scene and mute mic",
            "click the Settings gear icon in Discord",
            "go to Instagram and reply to Alex",
            "drag the audio slider up in OBS",
            "right click on the Audio Mixer panel",
            "create a folder called Exports and organize my files",
            "open Chrome, go to YouTube, and click the first video",
        ]
        for phrase in should_route:
            self.assertEqual(router.route_chain(phrase), [], f"FastPath should NOT hijack complex phrase: {phrase!r}")
            self.assertTrue(DesktopAgent._is_computer_use_request(phrase), f"Should auto-route to visual agent: {phrase!r}")

        should_stay_chat = [
            "what is OBS?",
            "how does Discord work?",
            "explain quantum mechanics simply",
            "who is the president of Kenya?",
        ]
        for phrase in should_stay_chat:
            self.assertFalse(DesktopAgent._is_computer_use_request(phrase), f"Pure Q&A should NOT launch GUI agent: {phrase!r}")

    def test_3_live_online_vision_agent_clicks_zero_uia_canvas(self) -> None:
        # Focus canvas window fresh
        svc = NueAgentService(
            offline_only=False,
            db_path=self.tmp / "live_agent.db",
            audit_path=self.tmp / "live_audit.jsonl",
        )
        svc.start()
        try:
            svc.executor.execute("focus_window", {"title": "Nue OBS Canvas Test App"}, task_id="v0", step_id=1)
            time.sleep(0.25)
            res = svc.loop.run_task(
                "Click the 'START RECORDING' button in the active 'Nue OBS Canvas Test App' window so it changes to 'RECORDING ACTIVE', then call finish.",
                allow_deterministic=False,
                include_screenshot=True,
            )
            self.assertEqual(res.state.value, "done", f"Online vision loop failed: {res.summary} steps={res.steps}")
            self.assertTrue(self._read_state()["recording"], "Online vision model did not actually click START RECORDING!")
        finally:
            svc.stop()


if __name__ == "__main__":
    unittest.main(verbosity=2)
