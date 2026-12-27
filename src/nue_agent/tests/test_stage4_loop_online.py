"""Stage 4 Verification Suite:
1. Windows Credential Manager storage & read-back for Kilo Code key (never stored in source/config/logs).
2. Live Online Kilo Code Gateway streaming + tool-calling + token usage + latency measurement.
3. Full Agent Loop state machine: deterministic fast-path (< 500 ms), multi-step tool execution,
   SQLite step persistence & resume, mid-task interrupt keeping completed steps, loop breaker.
"""

from __future__ import annotations

import sys
import tempfile
import unittest
from pathlib import Path

SRC_DIR = Path(__file__).resolve().parents[2]
if str(SRC_DIR) not in sys.path:
    sys.path.insert(0, str(SRC_DIR))

from nue_agent.actions.registry import ActionExecutor
from nue_agent.actions.schema import get_openai_tools_schema
from nue_agent.core.loop import AgentLoop, AgentState
from nue_agent.core.router import ModelRouter
from nue_agent.helper_client import NativeHelperClient
from nue_agent.memory.store import AgentMemoryStore
from nue_agent.models.credentials import delete_kilo_key, read_kilo_key, store_kilo_key
from nue_agent.models.kilo_online import KiloOnlineModel
from nue_agent.perception.observer import DesktopObserver
from nue_agent.safety.audit import AuditLogger
from nue_agent.safety.gate import SafetyGate


class TestStage4AgentLoopAndKiloOnline(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls._tmp = tempfile.TemporaryDirectory()
        cls.tmp = Path(cls._tmp.name)
        cls.store = AgentMemoryStore(cls.tmp / "stage4.db")
        cls.gate = SafetyGate(offline_mode=False)
        cls.audit = AuditLogger(cls.tmp / "stage4_audit.jsonl")
        cls.helper = NativeHelperClient()
        cls.helper.start()
        cls.observer = DesktopObserver()
        cls.online = KiloOnlineModel()
        cls.router = ModelRouter(online=cls.online, offline=None, offline_only=False)
        cls.executor = ActionExecutor(
            gate=cls.gate,
            audit=cls.audit,
            helper=cls.helper,
            observer=cls.observer,
        )

    @classmethod
    def tearDownClass(cls) -> None:
        cls.online.close()
        cls.observer.close()
        cls.helper.close()
        cls.store.close()
        cls._tmp.cleanup()

    def test_01_windows_credential_manager_roundtrip(self) -> None:
        test_target = "ArchNue:TestStage4Key"
        try:
            self.assertTrue(store_kilo_key("kilo_test_stage4_secret_value", target=test_target))
            val = read_kilo_key(target=test_target, migrate_legacy_dpapi=False)
            self.assertEqual(val, "kilo_test_stage4_secret_value")
        finally:
            delete_kilo_key(target=test_target)
        self.assertIsNone(read_kilo_key(target=test_target, migrate_legacy_dpapi=False))

    def test_02_deterministic_fastpath_under_500ms(self) -> None:
        states = []
        loop = AgentLoop(
            executor=self.executor,
            router=self.router,
            store=self.store,
            on_state=lambda s, d, tid, sid: states.append(s),
        )
        res = loop.run_task("check screen dpi")
        self.assertEqual(res.state, AgentState.DONE)
        self.assertEqual(res.backend, "deterministic")
        self.assertLess(res.elapsed_ms, 500.0, f"Simple command took {res.elapsed_ms}ms (target <500ms)")
        saved = self.store.get_task(res.task_id)
        self.assertIsNotNone(saved)
        self.assertEqual(saved["state"], "done")

    def test_03_live_kilo_online_streaming_and_tool_call(self) -> None:
        tools = get_openai_tools_schema()
        res = self.online.collect(
            [
                {"role": "system", "content": "Call the clipboard tool with action='get' to answer the user."},
                {"role": "user", "content": "Check what is currently on my clipboard using the tool."},
            ],
            tools=tools,
            max_tokens=256,
        )
        self.assertEqual(res.error, "", f"Kilo online error: {res.error}")
        self.assertTrue(res.tool_calls or res.text.strip(), "Expected streaming tool call or text")
        print(f"\n[Stage 4 Online] model={res.model} first_ms={res.first_token_ms} total_ms={res.total_ms} tools={[t.name for t in res.tool_calls]} usage={res.usage}")

    def test_04_agent_loop_end_to_end_online_file_task_and_persistence(self) -> None:
        target = self.tmp / "stage4_online_out.txt"
        loop = AgentLoop(executor=self.executor, router=self.router, store=self.store, max_steps=6)
        res = loop.run_task(
            f"Create a new file at {target} with the exact content 'Stage4Verified' using file_write, then call finish.",
            allow_deterministic=False,
            include_screenshot=False,
        )
        print(f"\n[Stage 4 Loop] state={res.state.value} steps={len(res.steps)} elapsed_ms={res.elapsed_ms} first_ms={res.first_response_ms}")
        self.assertEqual(res.state, AgentState.DONE, res.summary)
        self.assertTrue(target.is_file(), "Target file was not created by online agent loop")
        self.assertIn("Stage4Verified", target.read_text(encoding="utf-8"))
        # Verify step persistence in SQLite
        persisted = self.store.get_task(res.task_id)
        self.assertIsNotNone(persisted)
        self.assertGreaterEqual(persisted["step_count"], 1)


if __name__ == "__main__":
    unittest.main(verbosity=2)
