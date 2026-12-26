"""Client bridge to the native Rust `nue_helper.exe` process.

`nue_helper.exe` runs its own Win32 message loop for the global stop hotkey
(`Ctrl+Alt+X` / `Ctrl+Shift+Alt+Escape`) and writes an out-of-band stop signal
file so cancellation takes effect immediately even if the model or agent blocks.
"""

from __future__ import annotations

import json
import os
import subprocess
import tempfile
import threading
from pathlib import Path
from typing import Any, Dict, Optional


def find_helper_exe(repo_root: Optional[Path] = None) -> Path:
    candidates = []
    if repo_root:
        candidates.extend(
            [
                repo_root / "backend" / "nue_helper.exe",
                repo_root / "src" / "target" / "release" / "nue_helper.exe",
            ]
        )
    here = Path(__file__).resolve()
    for parent in here.parents:
        candidates.append(parent / "backend" / "nue_helper.exe")
        candidates.append(parent / "src" / "target" / "release" / "nue_helper.exe")
    for p in candidates:
        if p.is_file():
            return p
    raise FileNotFoundError("nue_helper.exe not found; build src/nue_helper first")


class NativeHelperClient:
    def __init__(self, exe_path: Optional[Path] = None) -> None:
        self.exe_path = exe_path or find_helper_exe()
        self._proc: Optional[subprocess.Popen] = None
        self._lock = threading.Lock()
        self._signal_file = Path(tempfile.gettempdir()) / f"nue_stop_{os.getpid()}_{id(self)}.flag"

    @property
    def signal_file(self) -> Path:
        return self._signal_file

    def start(self) -> Dict[str, Any]:
        with self._lock:
            if self._proc is not None and self._proc.poll() is None:
                return {"ok": True, "already_running": True}
            if self._signal_file.exists():
                try:
                    self._signal_file.unlink()
                except Exception:
                    pass
            flags = getattr(subprocess, "CREATE_NO_WINDOW", 0)
            self._proc = subprocess.Popen(
                [str(self.exe_path), "--stdio", "--signal-file", str(self._signal_file)],
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                stderr=subprocess.DEVNULL,
                text=True,
                encoding="utf-8",
                creationflags=flags,
            )
        return self.call("ping")

    def call(self, cmd: str, args: Optional[Dict[str, Any]] = None) -> Dict[str, Any]:
        with self._lock:
            if self._proc is None or self._proc.poll() is not None:
                raise RuntimeError("Native helper is not running")
            assert self._proc.stdin is not None and self._proc.stdout is not None
            payload = json.dumps({"cmd": cmd, "args": args or {}}, ensure_ascii=False)
            self._proc.stdin.write(payload + "\n")
            self._proc.stdin.flush()
            line = self._proc.stdout.readline()
            if not line:
                raise RuntimeError("Native helper closed stdout unexpectedly")
            return json.loads(line)

    def is_stopped(self) -> bool:
        if self._signal_file.exists():
            return True
        if self._proc is not None and self._proc.poll() is None:
            try:
                res = self.call("stop_status")
                return bool(res.get("stop_triggered"))
            except Exception:
                return False
        return False

    def reset_stop(self) -> None:
        if self._signal_file.exists():
            try:
                self._signal_file.unlink()
            except Exception:
                pass
        if self._proc is not None and self._proc.poll() is None:
            self.call("reset_stop")

    def trigger_stop(self) -> Dict[str, Any]:
        self._signal_file.write_text("STOP\n", encoding="utf-8")
        if self._proc is not None and self._proc.poll() is None:
            return self.call("trigger_stop")
        return {"ok": True, "stop_triggered": True}

    def close(self) -> None:
        with self._lock:
            if self._proc is not None and self._proc.poll() is None:
                try:
                    assert self._proc.stdin is not None
                    self._proc.stdin.write(json.dumps({"cmd": "shutdown"}) + "\n")
                    self._proc.stdin.flush()
                    self._proc.wait(timeout=2.0)
                except Exception:
                    try:
                        self._proc.terminate()
                    except Exception:
                        pass
                for pipe in (self._proc.stdin, self._proc.stdout):
                    try:
                        if pipe:
                            pipe.close()
                    except Exception:
                        pass
            self._proc = None
            if self._signal_file.exists():
                try:
                    self._signal_file.unlink()
                except Exception:
                    pass
