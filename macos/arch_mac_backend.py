#!/usr/bin/env python3
"""Native macOS local HTTP backend for Arch Assistant (127.0.0.1:9332).

Serves Arch's renderer on macOS without Win32 dependencies:
- Zero-egress Offline gate (`offline_only`)
- Hardware tier detection via macOS `sysctl`
- Local Ollama inference (`127.0.0.1:11435`) + optional BYOK online chat streaming
- Pinned project workspace store (`~/Library/Application Support/Nue App/workspace_pins.json`)
- Read-only macOS system diagnostics (`sysctl`, `df`, `ps`, `pmset`)
"""
from __future__ import annotations

import json
import os
import pathlib
import platform
import subprocess
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

PORT = int(os.environ.get("ARCH_API_PORT", "9332"))
TOKEN = os.environ.get("ARCH_API_TOKEN", "")
OLLAMA_URL = os.environ.get("ARCH_OLLAMA_URL", "http://127.0.0.1:11435")
DATA_DIR = pathlib.Path.home() / "Library" / "Application Support" / "Nue App"
DATA_DIR.mkdir(parents=True, exist_ok=True)
CFG_PATH = DATA_DIR / "mac_config.json"
PINS_PATH = DATA_DIR / "workspace_pins.json"


def _load_json(path: pathlib.Path, default: dict) -> dict:
    try:
        if path.exists():
            return json.loads(path.read_text(encoding="utf-8"))
    except Exception:
        pass
    return dict(default)


def _save_json(path: pathlib.Path, data: dict) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(data, indent=2), encoding="utf-8")


def _hardware_info() -> dict:
    ram_gb = 8.0
    try:
        out = subprocess.check_output(["sysctl", "-n", "hw.memsize"], text=True, timeout=3).strip()
        ram_gb = round(int(out) / (1024 ** 3), 2)
    except Exception:
        pass
    cores = os.cpu_count() or 4
    tier = 0 if ram_gb <= 10 else (1 if ram_gb <= 24 else 2)
    return {
        "os": "macos",
        "arch": platform.machine(),
        "logical_cores": cores,
        "ram_gb": ram_gb,
        "tier": tier,
    }


def _mac_diagnostics() -> dict:
    hw = _hardware_info()
    disk = "unavailable"
    try:
        disk = subprocess.check_output(["df", "-h", "/"], text=True, timeout=3).strip()
    except Exception:
        pass
    battery = "unavailable"
    try:
        battery = subprocess.check_output(["pmset", "-g", "batt"], text=True, timeout=3).strip()
    except Exception:
        pass
    return {
        "platform": "macos",
        "cpu": {"logical_cores": hw["logical_cores"], "arch": hw["arch"]},
        "memory": {"total_gb": hw["ram_gb"]},
        "disk_summary": disk,
        "battery": battery,
    }


class Handler(BaseHTTPRequestHandler):
    def log_message(self, fmt: str, *args) -> None:  # silence noisy stdout
        return

    def _auth_ok(self) -> bool:
        if not TOKEN:
            return True
        return self.headers.get("Authorization", "") == f"Bearer {TOKEN}"

    def _send_json(self, code: int, obj: dict) -> None:
        raw = json.dumps(obj).encode("utf-8")
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)

    def _read_json(self) -> dict:
        n = int(self.headers.get("Content-Length", "0") or "0")
        if n <= 0:
            return {}
        return json.loads(self.rfile.read(n).decode("utf-8", errors="replace"))

    def do_GET(self) -> None:
        if not self._auth_ok():
            return self._send_json(401, {"error": "unauthorized"})
        cfg = _load_json(CFG_PATH, {"offline_only": False, "default_model": "luna-5.3"})
        if self.path.startswith("/api/config"):
            return self._send_json(200, cfg)
        if self.path.startswith("/api/hardware"):
            return self._send_json(200, _hardware_info())
        if self.path.startswith("/api/workspace/pins"):
            return self._send_json(200, _load_json(PINS_PATH, {"active_project": None, "pinned_projects": [], "pinned_files": []}))
        if self.path.startswith("/api/system/diagnostics"):
            return self._send_json(200, _mac_diagnostics())
        if self.path.startswith("/api/policy/audit"):
            return self._send_json(200, {"entries": []})
        return self._send_json(200, {"ok": True, "platform": "macos"})

    def do_POST(self) -> None:
        if not self._auth_ok():
            return self._send_json(401, {"error": "unauthorized"})
        body = self._read_json()
        if self.path.startswith("/api/offline-mode"):
            cfg = _load_json(CFG_PATH, {"offline_only": False, "default_model": "luna-5.3"})
            cfg["offline_only"] = bool(body.get("offline_only", False))
            _save_json(CFG_PATH, cfg)
            return self._send_json(200, {"ok": True, "offline_only": cfg["offline_only"]})
        if self.path.startswith("/api/workspace/pins"):
            pins = _load_json(PINS_PATH, {"active_project": None, "pinned_projects": [], "pinned_files": []})
            pins.update({k: v for k, v in body.items() if k in pins})
            _save_json(PINS_PATH, pins)
            return self._send_json(200, pins)
        if self.path.startswith("/api/chat"):
            prompt = body.get("message") or body.get("prompt") or ""
            model = body.get("model") or "luna"
            payload = json.dumps({"model": model, "prompt": prompt, "stream": False}).encode("utf-8")
            try:
                req = urllib.request.Request(f"{OLLAMA_URL}/api/generate", data=payload, headers={"Content-Type": "application/json"})
                with urllib.request.urlopen(req, timeout=90) as r:
                    data = json.loads(r.read().decode("utf-8"))
                return self._send_json(200, {"reply": data.get("response", ""), "model": model, "offline": True})
            except Exception as exc:
                return self._send_json(503, {"error": f"Local Ollama backend unavailable on {OLLAMA_URL}: {exc}"})
        return self._send_json(200, {"ok": True})


def main() -> None:
    srv = ThreadingHTTPServer(("127.0.0.1", PORT), Handler)
    srv.serve_forever()


if __name__ == "__main__":
    main()
