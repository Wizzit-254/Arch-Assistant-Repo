"""Stage 3 Verification Suite: Core Actions (files, clipboard, app discovery, PowerShell, system_setting, wait_for, overlay)."""

from __future__ import annotations

import sys
import tempfile
import unittest
from pathlib import Path

SRC_DIR = Path(__file__).resolve().parents[2]
if str(SRC_DIR) not in sys.path:
    sys.path.insert(0, str(SRC_DIR))

from nue_agent.actions.apps import AppCatalog
from nue_agent.actions.registry import ActionExecutor
from nue_agent.helper_client import NativeHelperClient
from nue_agent.perception.observer import DesktopObserver
from nue_agent.safety.audit import AuditLogger
from nue_agent.safety.gate import SafetyGate


class TestStage3CoreActions(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls._tmp = tempfile.TemporaryDirectory()
        cls.tmp_dir = Path(cls._tmp.name)
        cls.gate = SafetyGate(offline_mode=False)
        cls.audit = AuditLogger(cls.tmp_dir / "stage3_audit.jsonl")
        cls.helper = NativeHelperClient()
        cls.helper.start()
        cls.observer = DesktopObserver()
        cls.overlays = []
        cls.exec = ActionExecutor(
            gate=cls.gate,
            audit=cls.audit,
            helper=cls.helper,
            observer=cls.observer,
            overlay_callback=lambda cmd: (cls.overlays.append(cmd), True)[1],
        )

    @classmethod
    def tearDownClass(cls) -> None:
        cls.observer.close()
        cls.helper.close()
        cls._tmp.cleanup()

    def test_01_app_discovery_start_menu_and_startapps(self) -> None:
        cat = AppCatalog()
        entries = cat.index(force=True)
        self.assertGreaterEqual(len(entries), 10)
        for query in ("notepd", "calculatr", "paint"):
            hit = cat.find_best(query)
            self.assertIsNotNone(hit, f"Fuzzy app match failed for {query}")
            assert hit is not None
            self.assertGreaterEqual(hit[1], 0.70)

    def test_02_file_lifecycle_with_recycle_bin_confirmation(self) -> None:
        f1 = self.tmp_dir / "note.txt"
        f2 = self.tmp_dir / "note_moved.txt"

        w = self.exec.execute("file_write", {"path": str(f1), "content": "hello nue stage 3"}, task_id="s3", step_id=1)
        self.assertTrue(w["ok"] and w["verified"], w)

        s = self.exec.execute("file_search", {"root": str(self.tmp_dir), "pattern": "*.txt"}, task_id="s3", step_id=2)
        self.assertTrue(s["ok"] and s["count"] >= 1, s)

        r = self.exec.execute("file_read", {"path": str(f1)}, task_id="s3", step_id=3)
        self.assertTrue(r["ok"] and "hello nue stage 3" in r["content"] and "<UNTRUSTED_DATA" in r["content"])

        # Overwrite existing file must require confirmation
        ov = self.exec.execute("file_write", {"path": str(f1), "content": "v2", "overwrite": True}, task_id="s3", step_id=4)
        self.assertFalse(ov["ok"])
        self.assertTrue(ov["requires_confirmation"])

        # Move to new file (reversible)
        mv = self.exec.execute("file_move", {"src": str(f1), "dst": str(f2)}, task_id="s3", step_id=5)
        self.assertTrue(mv["ok"] and mv["verified"], mv)

        # Delete must require confirmation, then succeed via Recycle Bin
        dl1 = self.exec.execute("file_delete", {"path": str(f2)}, task_id="s3", step_id=6)
        self.assertFalse(dl1["ok"])
        self.assertTrue(dl1["requires_confirmation"])
        self.gate.resolve_confirmation(dl1["confirmation_id"], True, source="human_ui")
        dl2 = self.exec.execute(
            "file_delete", {"path": str(f2)}, task_id="s3", step_id=6, approval_id=dl1["confirmation_id"]
        )
        self.assertTrue(dl2["ok"] and dl2["verified"] and dl2["recycle_bin"], dl2)

    def test_03_clipboard_roundtrip(self) -> None:
        marker = "nue_stage3_clipboard_check_2026"
        s = self.exec.execute("clipboard", {"action": "set", "text": marker}, task_id="s3", step_id=10)
        self.assertTrue(s["ok"] and s["verified"], s)
        g = self.exec.execute("clipboard", {"action": "get"}, task_id="s3", step_id=11)
        self.assertTrue(g["ok"] and g["raw_text"] == marker and "<UNTRUSTED_DATA" in g["text"])

    def test_04_powershell_readonly_and_system_settings_and_wait_for(self) -> None:
        ps = self.exec.execute("run_powershell", {"command": "Write-Output 42"}, task_id="s3", step_id=12)
        self.assertTrue(ps["ok"] and "42" in ps["raw_stdout"], ps)

        dpi = self.exec.execute("system_setting", {"setting": "display_dpi", "action": "get"}, task_id="s3", step_id=13)
        self.assertTrue(dpi["ok"] and dpi["dpi"] >= 96, dpi)

        bat = self.exec.execute("system_setting", {"setting": "battery", "action": "get"}, task_id="s3", step_id=14)
        self.assertTrue(bat["ok"], bat)

        ov = self.exec.execute("draw_overlay", {"shape": "circle", "x": 100, "y": 100, "label": "Click here"}, task_id="s3", step_id=15)
        self.assertTrue(ov["ok"] and len(self.overlays) == 1)

        wf_file = self.tmp_dir / "ready.flag"
        wf_file.write_text("1", encoding="utf-8")
        wf = self.exec.execute("wait_for", {"condition": "file_exists", "value": str(wf_file), "timeout_s": 2.0}, task_id="s3", step_id=16)
        self.assertTrue(wf["ok"] and wf["verified"], wf)


if __name__ == "__main__":
    unittest.main(verbosity=2)
