"""Stage 7 Verification Suite: CDP Browser Automation + Profile Consent Gate + Windows SMTC Media."""

from __future__ import annotations

import http.server
import socketserver
import sys
import tempfile
import threading
import unittest
from pathlib import Path

SRC_DIR = Path(__file__).resolve().parents[2]
if str(SRC_DIR) not in sys.path:
    sys.path.insert(0, str(SRC_DIR))

from nue_agent.actions.browser_cdp import CdpBrowserController
from nue_agent.actions.media import WindowsMediaController
from nue_agent.actions.registry import ActionExecutor
from nue_agent.helper_client import NativeHelperClient
from nue_agent.perception.observer import DesktopObserver
from nue_agent.safety.audit import AuditLogger
from nue_agent.safety.gate import SafetyGate

_TEST_HTML = """<!doctype html>
<html><head><title>Nue CDP Test Page</title></head>
<body>
  <h1 id="hdr">Hello CDP</h1>
  <input id="q" type="text" placeholder="Type here" />
  <button id="go" onclick="document.getElementById('hdr').innerText='Clicked:' + document.getElementById('q').value">Apply</button>
</body></html>"""


class _QuietHandler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.end_headers()
        self.wfile.write(_TEST_HTML.encode("utf-8"))

    def log_message(self, format, *args):
        pass


class TestStage7BrowserAndMedia(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls._tmp = tempfile.TemporaryDirectory()
        cls.tmp = Path(cls._tmp.name)
        cls.httpd = socketserver.TCPServer(("127.0.0.1", 0), _QuietHandler)
        cls.port = cls.httpd.server_address[1]
        cls.srv_thread = threading.Thread(target=cls.httpd.serve_forever, daemon=True)
        cls.srv_thread.start()

        cls.gate = SafetyGate(offline_mode=False)
        cls.audit = AuditLogger(cls.tmp / "stage7_audit.jsonl")
        cls.helper = NativeHelperClient()
        cls.helper.start()
        cls.observer = DesktopObserver()
        cls.browser = CdpBrowserController(debug_port=9247, headless=True)
        cls.media = WindowsMediaController()
        cls.exec = ActionExecutor(
            gate=cls.gate,
            audit=cls.audit,
            helper=cls.helper,
            observer=cls.observer,
            browser=cls.browser,
            media=cls.media,
        )

    @classmethod
    def tearDownClass(cls) -> None:
        cls.browser.close()
        cls.observer.close()
        cls.helper.close()
        cls.httpd.shutdown()
        cls.httpd.server_close()
        cls._tmp.cleanup()

    def test_01_logged_in_chrome_profile_requires_user_confirmation(self) -> None:
        res = self.exec.execute(
            "browser_navigate",
            {"url": f"http://127.0.0.1:{self.port}/", "use_logged_in_profile": True},
            task_id="s7",
            step_id=1,
        )
        self.assertFalse(res["ok"])
        self.assertTrue(res["requires_confirmation"])
        self.assertIn("logged-in", res["reason"].lower())

    def test_02_cdp_navigate_read_type_click_verify(self) -> None:
        nav = self.exec.execute(
            "browser_navigate",
            {"url": f"http://127.0.0.1:{self.port}/", "use_logged_in_profile": False},
            task_id="s7",
            step_id=2,
        )
        self.assertTrue(nav["ok"] and nav["verified"], nav)
        self.assertEqual(nav["title"], "Nue CDP Test Page")

        rd = self.exec.execute("browser_read", {}, task_id="s7", step_id=3)
        self.assertTrue(rd["ok"] and "Hello CDP" in rd["raw_text"] and "<UNTRUSTED_DATA" in rd["text"], rd)

        ty = self.exec.execute("browser_type", {"selector": "#q", "text": "ArchEdu"}, task_id="s7", step_id=4)
        self.assertTrue(ty["ok"] and ty["verified"], ty)

        ck = self.exec.execute("browser_click", {"selector": "#go"}, task_id="s7", step_id=5)
        self.assertTrue(ck["ok"] and ck["verified"], ck)

        rd2 = self.exec.execute("browser_read", {}, task_id="s7", step_id=6)
        self.assertIn("Clicked:ArchEdu", rd2["raw_text"])

    def test_03_windows_smtc_media_control(self) -> None:
        st = self.exec.execute("media_control", {"command": "status"}, task_id="s7", step_id=7)
        self.assertTrue(st["ok"] and st["verified"], st)
        self.assertIn("smtc", st["method"])


if __name__ == "__main__":
    unittest.main(verbosity=2)
