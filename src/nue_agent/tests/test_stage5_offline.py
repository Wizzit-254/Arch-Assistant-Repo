"""Stage 5 Verification Suite:
1. Offline local model capability inspection (GGUF format, vision mmproj, context length).
2. Live offline llama.cpp JSON-schema constrained tool calling (guaranteed valid tool JSON).
3. Seamless online->offline failover preserving task state without losing progress.
4. Strict ZERO-NETWORK-EGRESS verification in offline mode (blocks external TCP at socket layer).
"""

from __future__ import annotations

import socket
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
from nue_agent.core.router import ModelRouter, OfflineEgressBlockedError, OfflineSocketGuard
from nue_agent.helper_client import NativeHelperClient
from nue_agent.memory.store import AgentMemoryStore
from nue_agent.models.base import ModelBackend, StreamEvent
from nue_agent.models.local_llama import LocalLlamaModel
from nue_agent.perception.observer import DesktopObserver
from nue_agent.safety.audit import AuditLogger
from nue_agent.safety.gate import SafetyGate


class _FailingNetworkBackend(ModelBackend):
    name = "simulated_network_drop"

    def stream(self, messages, tools=None, images=None, *, temperature=0.2, max_tokens=512):
        yield StreamEvent(kind="error", error="Simulated network disconnect")


class TestStage5OfflineAndZeroEgress(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls._tmp = tempfile.TemporaryDirectory()
        cls.tmp = Path(cls._tmp.name)
        cls.local = LocalLlamaModel(port=11442, context_length=4096)
        cls.store = AgentMemoryStore(cls.tmp / "stage5.db")
        cls.gate = SafetyGate(offline_mode=True)
        cls.audit = AuditLogger(cls.tmp / "stage5_audit.jsonl")
        cls.helper = NativeHelperClient()
        cls.helper.start()
        cls.observer = DesktopObserver()
        cls.executor = ActionExecutor(
            gate=cls.gate,
            audit=cls.audit,
            helper=cls.helper,
            observer=cls.observer,
        )

    @classmethod
    def tearDownClass(cls) -> None:
        OfflineSocketGuard.disable()
        cls.local.close()
        cls.observer.close()
        cls.helper.close()
        cls.store.close()
        cls._tmp.cleanup()

    def test_01_inspect_offline_model_capabilities(self) -> None:
        caps = self.local.inspect_capabilities()
        print(f"\n[Stage 5 Offline Caps] {caps}")
        self.assertEqual(caps.format, "GGUF")
        self.assertGreater(caps.size_mb, 100.0)
        self.assertEqual(caps.context_length, 4096)
        self.assertTrue(caps.supports_json_schema_tools)

    def test_02_zero_network_egress_in_offline_mode(self) -> None:
        OfflineSocketGuard.enable()
        try:
            with self.assertRaises(OfflineEgressBlockedError):
                socket.create_connection(("ai-gateway.kilo.ai", 443), timeout=2)
            with self.assertRaises(OfflineEgressBlockedError):
                socket.create_connection(("1.1.1.1", 443), timeout=2)
            # Loopback llama.cpp MUST still work under offline zero-egress gate!
            self.assertTrue(self.local.ensure_started(wait_s=40.0))
        finally:
            OfflineSocketGuard.disable()

    def test_03_constrained_json_schema_tool_call_and_failover(self) -> None:
        OfflineSocketGuard.enable()
        try:
            tools = get_openai_tools_schema()
            router = ModelRouter(online=_FailingNetworkBackend(), offline=self.local, offline_only=False)
            res = router.generate(
                [
                    {
                        "role": "system",
                        "content": 'Respond ONLY with JSON {"thought":"...","tool":"clipboard","args":{"action":"get"}}.',
                    },
                    {"role": "user", "content": "Read the clipboard."},
                ],
                tools=tools,
                max_tokens=160,
            )
            print(f"\n[Stage 5 Failover] backend={router.last_backend_used} tools={[(t.name, t.arguments) for t in res.tool_calls]} total_ms={res.total_ms}")
            self.assertEqual(router.last_backend_used, "offline_fallback")
            self.assertEqual(res.error, "")
            self.assertGreaterEqual(len(res.tool_calls), 1)
            self.assertIn(res.tool_calls[0].name, {t["function"]["name"] for t in tools})
        finally:
            OfflineSocketGuard.disable()

    def test_04_offline_end_to_end_agent_task(self) -> None:
        OfflineSocketGuard.enable()
        try:
            router = ModelRouter(online=None, offline=self.local, offline_only=True)
            loop = AgentLoop(executor=self.executor, router=router, store=self.store, max_steps=4)
            res = loop.run_task("check battery")
            self.assertEqual(res.state, AgentState.DONE)
            self.assertLess(res.elapsed_ms, 500.0)
        finally:
            OfflineSocketGuard.disable()


if __name__ == "__main__":
    unittest.main(verbosity=2)
