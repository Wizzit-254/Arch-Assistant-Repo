"""Stage 8 Verification Suite: Routines (semantic targets + variables + deterministic replay),
All 4 Triggers (voice, schedule, app_launch, new_file), and SQLite Memory CRUD (separate from Arch).
"""

from __future__ import annotations

import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

SRC_DIR = Path(__file__).resolve().parents[2]
if str(SRC_DIR) not in sys.path:
    sys.path.insert(0, str(SRC_DIR))

from nue_agent.actions.registry import ActionExecutor
from nue_agent.helper_client import NativeHelperClient
from nue_agent.memory.store import AgentMemoryStore
from nue_agent.perception.observer import DesktopObserver
from nue_agent.routines.engine import RoutineEngine
from nue_agent.routines.triggers import TriggerManager
from nue_agent.safety.audit import AuditLogger
from nue_agent.safety.gate import SafetyGate


class TestStage8RoutinesTriggersMemory(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.tmp = Path(self._tmp.name)
        self.store = AgentMemoryStore(self.tmp / "nue_agent.db")
        self.gate = SafetyGate(offline_mode=False)
        self.audit = AuditLogger(self.tmp / "stage8_audit.jsonl")
        self.helper = NativeHelperClient()
        self.helper.start()
        self.observer = DesktopObserver()
        self.exec = ActionExecutor(
            gate=self.gate,
            audit=self.audit,
            helper=self.helper,
            observer=self.observer,
        )
        self.routines = RoutineEngine(store=self.store, executor=self.exec)

    def tearDown(self) -> None:
        self.observer.close()
        self.helper.close()
        self.store.close()
        self._tmp.cleanup()

    def test_01_sqlite_crud_separate_from_arch(self) -> None:
        # Preferences view/edit/delete
        self.store.set_preference("voice", "af_heart")
        self.assertEqual(self.store.get_preference("voice"), "af_heart")
        self.store.set_preference("voice", "am_michael")
        self.assertEqual(self.store.get_preference("voice"), "am_michael")
        self.assertTrue(self.store.delete_preference("voice"))
        self.assertIsNone(self.store.get_preference("voice"))

        # Task history view/delete
        self.store.save_task_state(
            task_id="hist_1", goal="Test", done_criteria="Done", state="done", backend="deterministic", steps=[]
        )
        self.assertEqual(len(self.store.list_tasks()), 1)
        self.assertTrue(self.store.delete_task("hist_1"))
        self.assertEqual(len(self.store.list_tasks()), 0)

    def test_02_save_semantic_routine_with_variables_and_deterministic_replay(self) -> None:
        sample_file = self.tmp / "daily_Alpha.txt"
        self.store.save_task_state(
            task_id="t_save",
            goal="Write daily note",
            done_criteria="File exists",
            state="done",
            backend="online",
            steps=[
                {
                    "step_id": 1,
                    "tool": "file_write",
                    "args": {"path": str(sample_file), "content": "Hello Alpha", "x": 123, "y": 456},
                    "semantic_target": {"app": "explorer.exe", "control_name": "Save", "role": "Button"},
                }
            ],
        )
        routine = self.routines.save_from_task(
            "t_save",
            name="Write Named Note",
            trigger_type="voice",
            trigger_config={"phrase": "write my note"},
            variables={"label": "Alpha"},
        )
        # Ensure raw pixel coordinates were stripped and variable templated!
        step0 = routine["steps"][0]
        self.assertNotIn("x", step0["args"])
        self.assertNotIn("y", step0["args"])
        self.assertIn("{{label}}", step0["args"]["path"])
        self.assertEqual(step0["target"]["control_name"], "Save")
        self.assertEqual(step0["target"]["role"], "Button")

        # Deterministic replay with new variable value (zero LLM calls!)
        rep = self.routines.replay(routine["routine_id"], variables={"label": "Beta"})
        self.assertTrue(rep["ok"], rep)
        self.assertEqual(rep["llm_fallbacks"], 0)
        self.assertEqual(rep["deterministic_steps"], 1)
        beta_file = self.tmp / "daily_Beta.txt"
        self.assertTrue(beta_file.is_file())
        self.assertEqual(beta_file.read_text(encoding="utf-8"), "Hello Beta")

    def test_03_all_four_triggers_voice_schedule_applaunch_newfile(self) -> None:
        watch_dir = self.tmp / "inbox"
        watch_dir.mkdir()
        fired = []
        tm = TriggerManager(store=self.store, on_fire=lambda r, ctx: fired.append((r["routine_id"], ctx)))

        self.store.save_routine(
            routine_id="r_voice", name="VoiceR", description="", trigger_type="voice",
            trigger_config={"phrase": "morning brief"}, variables=[], steps=[], enabled=True,
        )
        self.store.save_routine(
            routine_id="r_sched", name="SchedR", description="", trigger_type="schedule",
            trigger_config={"interval_s": 5.0}, variables=[], steps=[], enabled=True,
        )
        self.store.save_routine(
            routine_id="r_file", name="FileR", description="", trigger_type="new_file",
            trigger_config={"folder": str(watch_dir)}, variables=[], steps=[], enabled=True,
        )
        self.store.save_routine(
            routine_id="r_app", name="AppR", description="", trigger_type="app_launch",
            trigger_config={"process": "ping.exe"}, variables=[], steps=[], enabled=True,
        )

        # 1. Voice trigger
        tm.match_voice_trigger("Hey Nue run morning brief now")
        self.assertTrue(any(rid == "r_voice" for rid, _ in fired))

        # Baseline poll (initializes schedule clock & folder snapshot)
        tm.poll_once(now=100.0)

        # 2. Schedule trigger (+6s)
        tm.poll_once(now=106.0)
        self.assertTrue(any(rid == "r_sched" for rid, _ in fired))

        # 3. New file trigger
        (watch_dir / "drop.txt").write_text("hi", encoding="utf-8")
        tm.poll_once(now=107.0)
        self.assertTrue(any(rid == "r_file" and ctx.get("filename") == "drop.txt" for rid, ctx in fired))

        # 4. App launch trigger (spawn throwaway ping briefly)
        proc = subprocess.Popen(
            ["ping.exe", "-n", "4", "127.0.0.1"],
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
        )
        try:
            time.sleep(0.15)
            tm.poll_once(now=108.0)
            self.assertTrue(any(rid == "r_app" for rid, _ in fired), f"Fired list: {fired}")
        finally:
            proc.terminate()
            proc.wait(timeout=2.0)


if __name__ == "__main__":
    unittest.main(verbosity=2)
