"""Chrome DevTools Protocol (CDP) Browser Automation (`/actions/browser_cdp.py`).

- Priority: CDP WebSocket directly (via installed `websocket-client`) against Chromium/Edge/Chrome.
- Isolated temporary profile by default; NEVER attaches to the user's logged-in Chrome profile
  unless the user explicitly approved `use_logged_in_profile=True` via the Safety Gate!
- All page text is wrapped in `<UNTRUSTED_DATA>` so web pages are strictly data, never instructions.
"""

from __future__ import annotations

import atexit
import json
import os
import shutil
import socket
import subprocess
import tempfile
import time
from pathlib import Path
from typing import Any, Dict, List, Optional
from urllib.parse import urlparse

import httpx
import websocket

from nue_agent.safety.gate import wrap_untrusted_data

_ALLOWED_NAV_SCHEMES = frozenset({"http", "https", "file"})


def _validate_navigate_url(url: str) -> Optional[str]:
    raw = str(url or "").strip()
    if not raw:
        return "empty_url"
    if raw.lower() == "about:blank":
        return None
    try:
        parsed = urlparse(raw)
    except Exception:
        return "invalid_url"
    scheme = (parsed.scheme or "").lower()
    if scheme not in _ALLOWED_NAV_SCHEMES:
        return f"blocked_url_scheme:{scheme or 'missing'}"
    return None


def _is_port_free(port: int) -> bool:
    try:
        with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
            s.bind(("127.0.0.1", int(port)))
            return True
    except OSError:
        return False


def _pick_free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


def _find_chromium_exe() -> Optional[str]:
    candidates = [
        Path(os.environ.get("PROGRAMFILES", r"C:\Program Files")) / "Google" / "Chrome" / "Application" / "chrome.exe",
        Path(os.environ.get("PROGRAMFILES(X86)", r"C:\Program Files (x86)")) / "Google" / "Chrome" / "Application" / "chrome.exe",
        Path(os.environ.get("LOCALAPPDATA", "")) / "Google" / "Chrome" / "Application" / "chrome.exe",
        Path(os.environ.get("PROGRAMFILES(X86)", r"C:\Program Files (x86)")) / "Microsoft" / "Edge" / "Application" / "msedge.exe",
        Path(os.environ.get("PROGRAMFILES", r"C:\Program Files")) / "Microsoft" / "Edge" / "Application" / "msedge.exe",
    ]
    for p in candidates:
        if p.is_file():
            return str(p)
    return None


class CdpBrowserController:
    """Manages a CDP-controlled Chromium/Edge browser session."""

    def __init__(self, debug_port: int = 9244, headless: bool = False) -> None:
        self.debug_port = debug_port
        self.headless = headless
        self._proc: Optional[subprocess.Popen] = None
        self._profile_dir: Optional[str] = None
        self._ws: Optional[websocket.WebSocket] = None
        self._msg_id = 0
        self._dom_map: Dict[str, str] = {}  # short ID ("b1", "b2") -> CSS selector
        self._using_logged_in_profile = False
        atexit.register(self.close)

    def _cdp_list_targets(self) -> List[Dict[str, Any]]:
        try:
            with httpx.Client(trust_env=False, timeout=2.0) as client:
                r = client.get(f"http://127.0.0.1:{self.debug_port}/json/list")
                if r.status_code == 200:
                    data = r.json()
                    return data if isinstance(data, list) else []
        except Exception:
            pass
        return []

    def ensure_connected(self, *, use_logged_in_profile: bool = False) -> bool:
        if self._ws is not None and self._ws.connected:
            return True

        targets = self._cdp_list_targets()
        if not targets:
            exe = _find_chromium_exe()
            if not exe:
                raise RuntimeError("No Chromium/Chrome/Edge executable found for CDP")
            if not _is_port_free(self.debug_port):
                self.debug_port = _pick_free_port()
            if use_logged_in_profile:
                self._using_logged_in_profile = True
                user_data = str(Path(os.environ.get("LOCALAPPDATA", "")) / "Google" / "Chrome" / "User Data")
            else:
                self._using_logged_in_profile = False
                if not self._profile_dir:
                    self._profile_dir = os.path.join(
                        tempfile.gettempdir(), f"nue_cdp_profile_{os.getpid()}_{self.debug_port}"
                    )
                    os.makedirs(self._profile_dir, exist_ok=True)
                user_data = self._profile_dir
            args = [
                exe,
                "--remote-debugging-address=127.0.0.1",
                f"--remote-debugging-port={self.debug_port}",
                f"--user-data-dir={user_data}",
                "--no-first-run",
                "--no-default-browser-check",
                "about:blank",
            ]
            if self.headless:
                args.insert(1, "--headless=new")
            self._proc = subprocess.Popen(args, close_fds=True)

            deadline = time.monotonic() + 14.0
            while time.monotonic() < deadline:
                targets = self._cdp_list_targets()
                if any(t.get("type") == "page" and t.get("webSocketDebuggerUrl") for t in targets):
                    break
                if self._proc.poll() is not None:
                    break
                time.sleep(0.25)

        page = next((t for t in targets if t.get("type") == "page" and t.get("webSocketDebuggerUrl")), None)
        if not page:
            return False
        self._ws = websocket.create_connection(
            page["webSocketDebuggerUrl"],
            timeout=10.0,
            suppress_origin=True,
        )
        self._send_cdp("Page.enable")
        self._send_cdp("Runtime.enable")
        return True

    def _send_cdp(self, method: str, params: Optional[Dict[str, Any]] = None) -> Dict[str, Any]:
        assert self._ws is not None
        self._msg_id += 1
        cid = self._msg_id
        self._ws.send(json.dumps({"id": cid, "method": method, "params": params or {}}))
        deadline = time.monotonic() + 12.0
        while time.monotonic() < deadline:
            raw = self._ws.recv()
            msg = json.loads(raw)
            if msg.get("id") == cid:
                return msg
        raise TimeoutError(f"CDP {method} timed out")

    def _eval_js(self, expr: str) -> Any:
        res = self._send_cdp("Runtime.evaluate", {"expression": expr, "returnByValue": True, "awaitPromise": True})
        val = res.get("result", {}).get("result", {})
        return val.get("value")

    def navigate(self, url: str, *, use_logged_in_profile: bool = False) -> Dict[str, Any]:
        err = _validate_navigate_url(url)
        if err:
            return {"ok": False, "verified": False, "error": err}
        if not self.ensure_connected(use_logged_in_profile=use_logged_in_profile):
            return {"ok": False, "verified": False, "error": "cdp_connect_failed"}
        self._send_cdp("Page.navigate", {"url": url})
        # Condition wait for document.readyState interactive/complete
        deadline = time.monotonic() + 12.0
        ready = ""
        cur_url = ""
        title = ""
        while time.monotonic() < deadline:
            info = self._eval_js("({ready: document.readyState, url: location.href, title: document.title})")
            if isinstance(info, dict):
                ready = str(info.get("ready", ""))
                cur_url = str(info.get("url", ""))
                title = str(info.get("title", ""))
                if ready in ("interactive", "complete") and cur_url != "about:blank":
                    break
            time.sleep(0.12)
        return {
            "ok": True,
            "verified": ready in ("interactive", "complete"),
            "url": cur_url,
            "title": title,
            "ready_state": ready,
            "logged_in_profile": self._using_logged_in_profile,
        }

    def read(self, *, selector: Optional[str] = None, max_chars: int = 8000) -> Dict[str, Any]:
        if not self.ensure_connected():
            return {"ok": False, "verified": False, "error": "cdp_not_connected"}
        sel_js = json.dumps(selector) if selector else "null"
        js = f"""
        (() => {{
            const root = {sel_js} ? document.querySelector({sel_js}) : document.body;
            const text = root ? (root.innerText || '').slice(0, {int(max_chars)}) : '';
            const els = [];
            const nodes = (root || document).querySelectorAll('a, button, input, textarea, select, [role="button"]');
            let idx = 0;
            for (const n of nodes) {{
                const r = n.getBoundingClientRect();
                if (r.width < 2 || r.height < 2) continue;
                idx++;
                const bid = 'b' + idx;
                n.setAttribute('data-nue-id', bid);
                els.push({{
                    id: bid,
                    tag: n.tagName.toLowerCase(),
                    text: (n.innerText || n.value || n.placeholder || n.getAttribute('aria-label') || '').trim().slice(0, 80)
                }});
                if (els.length >= 60) break;
            }}
            return {{ url: location.href, title: document.title, text, elements: els }};
        }})()
        """
        data = self._eval_js(js)
        if not isinstance(data, dict):
            return {"ok": False, "verified": False, "error": "cdp_read_failed"}
        self._dom_map = {e["id"]: f'[data-nue-id="{e["id"]}"]' for e in data.get("elements", [])}
        return {
            "ok": True,
            "verified": True,
            "url": data.get("url", ""),
            "title": data.get("title", ""),
            "elements": data.get("elements", []),
            "text": wrap_untrusted_data("browser_dom", str(data.get("text", "")), max_chars=max_chars),
            "raw_text": str(data.get("text", "")),
        }

    def click(self, *, selector: Optional[str] = None, element_id: Optional[str] = None) -> Dict[str, Any]:
        if not self.ensure_connected():
            return {"ok": False, "verified": False, "error": "cdp_not_connected"}
        sel = selector or (self._dom_map.get(element_id) if element_id else None)
        if not sel:
            return {"ok": False, "verified": False, "error": "selector or valid element_id required"}
        res = self._eval_js(
            f"""(() => {{
                const el = document.querySelector({json.dumps(sel)});
                if (!el) return {{ok: false, error: 'not_found'}};
                el.scrollIntoView({{block: 'center'}});
                el.click();
                return {{ok: true, tag: el.tagName.toLowerCase()}};
            }})()"""
        )
        ok = isinstance(res, dict) and bool(res.get("ok"))
        return {"ok": ok, "verified": ok, "selector": sel, "detail": res}

    def type_text(
        self,
        text: str,
        *,
        selector: Optional[str] = None,
        element_id: Optional[str] = None,
        press_enter: bool = False,
    ) -> Dict[str, Any]:
        if not self.ensure_connected():
            return {"ok": False, "verified": False, "error": "cdp_not_connected"}
        sel = selector or (self._dom_map.get(element_id) if element_id else None)
        if not sel:
            return {"ok": False, "verified": False, "error": "selector or valid element_id required"}
        res = self._eval_js(
            f"""(() => {{
                const el = document.querySelector({json.dumps(sel)});
                if (!el) return {{ok: false, error: 'not_found'}};
                el.focus();
                el.value = {json.dumps(text)};
                el.dispatchEvent(new Event('input', {{bubbles: true}}));
                el.dispatchEvent(new Event('change', {{bubbles: true}}));
                if ({'true' if press_enter else 'false'} && el.form) {{
                    el.form.dispatchEvent(new Event('submit', {{bubbles: true, cancelable: true}}));
                }}
                return {{ok: true, value: el.value}};
            }})()"""
        )
        ok = isinstance(res, dict) and bool(res.get("ok")) and res.get("value") == text
        return {"ok": ok, "verified": ok, "selector": sel, "detail": res}

    def close(self) -> None:
        if self._ws is not None:
            try:
                self._send_cdp("Browser.close")
            except Exception:
                pass
            try:
                self._ws.close()
            except Exception:
                pass
            self._ws = None
        if self._proc is not None and self._proc.poll() is None:
            try:
                self._proc.terminate()
                self._proc.wait(timeout=3.0)
            except Exception:
                try:
                    self._proc.kill()
                except Exception:
                    pass
            self._proc = None
        if self._profile_dir and os.path.isdir(self._profile_dir):
            try:
                shutil.rmtree(self._profile_dir, ignore_errors=True)
            except Exception:
                pass
            self._profile_dir = None
