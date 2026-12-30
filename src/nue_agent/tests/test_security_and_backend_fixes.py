"""Regression test suite for backend security, loopback transport, port conflict,
and performance fixes across `backend/kokoro_tts_server.py`, `src/nue_app/`, and `src/nue_agent/`.
"""

from __future__ import annotations

import importlib.util
import json
import os
import socket
import sys
import tempfile
import threading
import time
import unittest
import urllib.error
import urllib.request
from pathlib import Path
from unittest import mock

REPO_ROOT = Path(__file__).resolve().parents[3]
SRC_DIR = REPO_ROOT / "src"
if str(SRC_DIR) not in sys.path:
    sys.path.insert(0, str(SRC_DIR))

from nue_agent.actions.apps import AppCatalog, _resolve_safe_direct_exe, open_app_action
from nue_agent.actions.browser_cdp import _validate_navigate_url
from nue_agent.actions.files import file_read_action, file_search_action
from nue_agent.actions.schema import RiskLevel
from nue_agent.actions.system import _is_public_https_url
from nue_agent.memory.store import AgentMemoryStore
from nue_agent.routines.triggers import TriggerManager
from nue_agent.safety.gate import SafetyGate


def _load_tts_module():
    path = REPO_ROOT / "backend" / "kokoro_tts_server.py"
    spec = importlib.util.spec_from_file_location("kokoro_tts_server_testmod", path)
    assert spec is not None and spec.loader is not None
    mod = importlib.util.module_from_spec(spec)
    # Stub heavy audio/ONNX imports only if missing in current Python environment
    stubs = {}
    for dep in ("onnxruntime", "sounddevice", "kokoro_onnx"):
        if dep not in sys.modules:
            try:
                __import__(dep)
            except Exception:
                stubs[dep] = mock.MagicMock()
    with mock.patch.dict(sys.modules, stubs):
        spec.loader.exec_module(mod)
    return mod


class TestSafetyGateHardening(unittest.TestCase):
    def test_powershell_readonly_bypasses_require_confirmation(self) -> None:
        gate = SafetyGate(offline_mode=False)
        bypass_cmds = [
            "Get-Date\nwhoami",
            "Get-Date\r\nRemove-Item C:\\x",
            "Write-Output $(whoami)",
            "Write-Output @(1,2)",
            "Write-Output `whoami`",
            "Get-Process & calc",
            "Write-Output ([System.IO.File]::ReadAllText('C:\\secret'))",
            "Write-Output { bad }",
            "Get-Date $x=1",
            "Get-Date -enc SQBFAFgA",
            "Get-Date -EncodedCommand AAAA",
            "Get-Content C:\\Users\\me\\.ssh\\id_rsa",
            "Get-Content C:\\Users\\me\\AppData\\Local\\Nue App\\secure\\online.bin",
            "Get-Content C:\\repo\\AGENT_HANDOFF.local.md",
            "Get-Content C:\\repo\\.env",
        ]
        for cmd in bypass_cmds:
            d = gate.evaluate("run_powershell", {"command": cmd}, task_id="sec", step_id=1)
            self.assertFalse(d.allowed, f"PowerShell bypass was allowed: {cmd!r}")
            self.assertEqual(d.risk, RiskLevel.SENSITIVE, f"Expected SENSITIVE for {cmd!r}, got {d.risk}")

        # Safe simple read-only commands still pass directly
        for safe_cmd in ("Get-Date", "Write-Output 42", "Get-Process", "winget search notepad"):
            d = gate.evaluate("run_powershell", {"command": safe_cmd}, task_id="sec", step_id=2)
            self.assertTrue(d.allowed, f"Safe read-only command blocked: {safe_cmd!r}")
            self.assertEqual(d.risk, RiskLevel.READ)

    def test_offline_url_host_validation_blocks_ssrf_prefix_tricks(self) -> None:
        gate = SafetyGate(offline_mode=True)
        for evil in (
            "http://127.0.0.1.evil.com/steal",
            "http://localhost.evil.com/",
            "https://evil.com/http://127.0.0.1",
            "http://127.0.0.1@evil.com/",
            "http://192.168.1.1/",
        ):
            d = gate.evaluate("browser_navigate", {"url": evil}, task_id="sec", step_id=1)
            self.assertFalse(d.allowed, f"Offline URL bypass allowed: {evil!r}")
            self.assertEqual(d.risk, RiskLevel.FORBIDDEN)

        for local_ok in (
            "http://127.0.0.1:8080/index.html",
            "http://localhost:3000/app",
            "http://[::1]:9000/",
            "file:///C:/Users/public/doc.html",
        ):
            d = gate.evaluate("browser_navigate", {"url": local_ok}, task_id="sec", step_id=2)
            self.assertTrue(d.allowed, f"Legitimate local URL blocked offline: {local_ok!r}")

    def test_env_var_file_overwrite_and_sensitive_paths_require_confirmation(self) -> None:
        gate = SafetyGate(offline_mode=False)
        with tempfile.TemporaryDirectory() as td:
            existing = Path(td) / "target.txt"
            existing.write_text("original", encoding="utf-8")
            with mock.patch.dict(os.environ, {"NUE_TEST_EXISTING_PATH": str(existing)}):
                d = gate.evaluate(
                    "file_write",
                    {"path": "%NUE_TEST_EXISTING_PATH%", "content": "clobber", "overwrite": True},
                    task_id="sec",
                    step_id=1,
                )
                self.assertFalse(d.allowed)
                self.assertTrue(d.requires_confirmation)
                self.assertEqual(d.risk, RiskLevel.SENSITIVE)

        for secret_path in (
            r"C:\Users\me\AppData\Local\Nue App\secure\online.bin",
            r"C:\Users\me\.ssh\id_ed25519",
            r"C:\repo\AGENT_HANDOFF.local.md",
            r"C:\repo\.env",
        ):
            d_read = gate.evaluate("file_read", {"path": secret_path}, task_id="sec", step_id=2)
            self.assertFalse(d_read.allowed, f"Sensitive file_read allowed: {secret_path}")
            self.assertEqual(d_read.risk, RiskLevel.SENSITIVE)

    def test_pending_confirmations_prune_expired(self) -> None:
        gate = SafetyGate(offline_mode=False)
        d1 = gate.evaluate("file_delete", {"path": "C:\\temp\\a.txt"}, task_id="t", step_id=1)
        assert d1.confirmation_id is not None
        gate._pending[d1.confirmation_id].created_at -= 400.0
        d2 = gate.evaluate("file_delete", {"path": "C:\\temp\\b.txt"}, task_id="t", step_id=2)
        assert d2.confirmation_id is not None
        self.assertNotIn(d1.confirmation_id, gate._pending)
        self.assertIn(d2.confirmation_id, gate._pending)


class TestActionSecurityAndBounds(unittest.TestCase):
    def test_browser_cdp_scheme_validation_and_no_wildcard_origin(self) -> None:
        for bad in (
            "javascript:alert(1)",
            "vbscript:msgbox(1)",
            "data:text/html,<script>alert(1)</script>",
            "chrome://settings",
            "edge://flags",
            "",
        ):
            self.assertIsNotNone(_validate_navigate_url(bad), f"Expected blocked scheme for {bad!r}")

        for good in ("https://example.com", "http://127.0.0.1:8080", "file:///C:/a.html", "about:blank"):
            self.assertIsNone(_validate_navigate_url(good), f"Unexpected block for {good!r}")

        src = (SRC_DIR / "nue_agent" / "actions" / "browser_cdp.py").read_text(encoding="utf-8")
        self.assertNotIn("--remote-allow-origins=*", src)
        self.assertIn("--remote-debugging-address=127.0.0.1", src)
        self.assertIn("suppress_origin=True", src)

    def test_open_app_blocks_unc_scripts_and_arbitrary_uris(self) -> None:
        for bad in (
            r"\\attacker\share\payload.exe",
            r"..\..\evil.exe",
            r"C:\temp\run.bat",
            r"C:\temp\script.ps1",
            r"C:\temp\evil.vbs",
            r"C:\temp\bad.hta",
            "file:///C:/Windows/notepad.exe",
            "ms-msdt:/id PCWDiagnostic",
        ):
            self.assertIsNone(_resolve_safe_direct_exe(bad), f"Unsafe direct target allowed: {bad!r}")

        cat = AppCatalog()
        cat._entries = []
        cat._indexed_at = time.monotonic()
        res = open_app_action(cat, r"\\attacker\share\evil.bat")
        self.assertFalse(res["ok"])
        self.assertIn("blocked", res["error"])

    def test_file_read_bounded_and_search_dir_cap(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            big = Path(td) / "big.txt"
            big.write_bytes(b"A" * 200_000)
            res = file_read_action(path=str(big), max_bytes=128)
            self.assertTrue(res["ok"])
            self.assertEqual(res["bytes_read"], 128)

            for i in range(6):
                d = Path(td) / f"sub_{i}"
                d.mkdir()
                (d / "x.txt").write_text("hi", encoding="utf-8")
            s = file_search_action(root=td, pattern="*.txt", max_results=50, max_dirs=2)
            self.assertTrue(s["ok"])
            self.assertTrue(s["truncated"])

    def test_web_search_public_https_guard(self) -> None:
        self.assertFalse(_is_public_https_url("http://example.com"))
        self.assertFalse(_is_public_https_url("https://127.0.0.1/secret"))
        self.assertFalse(_is_public_https_url("https://localhost/secret"))
        self.assertFalse(_is_public_https_url("https://169.254.169.254/latest/meta-data"))
        self.assertFalse(_is_public_https_url("https://10.0.0.1/admin"))
        self.assertFalse(_is_public_https_url("https://192.168.1.1/"))


class TestBackendBridgeAndTriggers(unittest.TestCase):
    def test_backend_bridge_imports_and_no_proxy_and_mime(self) -> None:
        from nue_app.backend_bridge import (
            EngineBridge,
            LocalVisionSupervisor,
            _is_loopback_port_free,
            _make_loopback_session,
            _pick_free_loopback_port,
        )

        sess = _make_loopback_session()
        self.assertFalse(sess.trust_env)
        sess.close()

        # Verify occupied-port detection
        with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
            sock.bind(("127.0.0.1", 0))
            sock.listen(1)
            busy_port = sock.getsockname()[1]
            self.assertFalse(_is_loopback_port_free(busy_port))
            alt = _pick_free_loopback_port()
            self.assertNotEqual(alt, busy_port)

        # Verify PNG vs JPEG MIME detection in vision_completion
        bridge = EngineBridge()
        self.assertIsInstance(bridge.local_vision, LocalVisionSupervisor)
        captured = {}

        def _fake_local(msgs, **kwargs):
            captured["msgs"] = msgs
            return {"ok": True, "content": "ok", "tool_calls": [], "source": "test", "error": ""}

        bridge._call_local_vision = _fake_local  # type: ignore[method-assign]
        bridge.vision_completion(b"\x89PNG\r\n\x1a\nrest", "what is this", offline_only=True)
        url_png = captured["msgs"][-1]["content"][1]["image_url"]["url"]
        self.assertTrue(url_png.startswith("data:image/png;base64,"))

        bridge.vision_completion(b"\xff\xd8\xff\xe0rest", "what is this", offline_only=True)
        url_jpg = captured["msgs"][-1]["content"][1]["image_url"]["url"]
        self.assertTrue(url_jpg.startswith("data:image/jpeg;base64,"))

    def test_trigger_manager_skips_process_scan_without_app_routines(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            store = AgentMemoryStore(Path(td) / "t.db")
            try:
                fired = []
                tm = TriggerManager(store=store, on_fire=lambda r, ctx: fired.append((r, ctx)))
                with mock.patch.object(TriggerManager, "_snapshot_processes", side_effect=AssertionError("should not scan")):
                    tm.poll_once(now=10.0)
            finally:
                store.close()


class TestKokoroTtsServerTransportAndSecurity(unittest.TestCase):
    def test_single_write_response_and_host_origin_guard(self) -> None:
        mod = _load_tts_module()
        fake_svc = mock.MagicMock()
        fake_svc.precision = "fp32"
        fake_svc.synthesize.side_effect = RuntimeError("internal_secret_traceback_detail")
        mod.SERVICE = fake_svc

        server = mod._ReuseThreadingHTTPServer(("127.0.0.1", 0), mod.Handler)
        port = server.server_address[1]
        t = threading.Thread(target=server.serve_forever, daemon=True)
        t.start()
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        try:
            # 1. /health returns 200 immediately (single-write coalesced sendall)
            self.assertTrue(mod._probe_existing_health("127.0.0.1", port, timeout=2.0))

            # 2. /stop returns 200
            req_stop = urllib.request.Request(f"http://127.0.0.1:{port}/stop", data=b"", method="POST")
            with opener.open(req_stop, timeout=2.0) as resp:
                self.assertEqual(resp.status, 200)
                self.assertEqual(json.loads(resp.read().decode("utf-8")), {"ok": True})
            fake_svc.stop_speaking.assert_called_once()

            # 3. Non-loopback Origin is blocked (403)
            req_bad_origin = urllib.request.Request(
                f"http://127.0.0.1:{port}/health",
                headers={"Origin": "https://evil.example"},
            )
            with self.assertRaises(urllib.error.HTTPError) as ctx:
                opener.open(req_bad_origin, timeout=2.0)
            self.assertEqual(ctx.exception.code, 403)

            # 4. Non-loopback Host (DNS rebinding) is blocked (403)
            req_bad_host = urllib.request.Request(
                f"http://127.0.0.1:{port}/health",
                headers={"Host": "rebind.evil.example"},
            )
            with self.assertRaises(urllib.error.HTTPError) as ctx2:
                opener.open(req_bad_host, timeout=2.0)
            self.assertEqual(ctx2.exception.code, 403)

            # 5. Internal exception does not leak raw error string
            req_synth = urllib.request.Request(
                f"http://127.0.0.1:{port}/synthesize",
                data=json.dumps({"text": "hello"}).encode("utf-8"),
                headers={"Content-Type": "application/json"},
                method="POST",
            )
            with self.assertRaises(urllib.error.HTTPError) as ctx3:
                opener.open(req_synth, timeout=2.0)
            self.assertEqual(ctx3.exception.code, 500)
            body = ctx3.exception.read().decode("utf-8")
            self.assertNotIn("internal_secret_traceback_detail", body)
        finally:
            server.shutdown()
            server.server_close()


if __name__ == "__main__":
    unittest.main(verbosity=2)
