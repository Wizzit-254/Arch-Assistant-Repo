"""Redacted JSONL audit logger for Nue computer-use agent.

- Never saves raw screen recordings or images.
- Automatically redacts all secrets/tokens/cards before writing.
- Rotates cleanly at 5 MiB.
"""

from __future__ import annotations

import json
import os
import threading
from pathlib import Path
from typing import Any, Dict, Optional

from nue_agent.ipc import utc_now_iso
from nue_agent.safety.gate import redact_obj

MAX_LOG_BYTES = 5 * 1024 * 1024


def default_audit_path() -> Path:
    base = os.environ.get("LOCALAPPDATA") or os.path.expanduser("~")
    return Path(base) / "Nue App" / "logs" / "nue_agent_audit.jsonl"


class AuditLogger:
    def __init__(self, path: Optional[Path] = None) -> None:
        self.path = Path(path) if path else default_audit_path()
        self._lock = threading.Lock()
        self.path.parent.mkdir(parents=True, exist_ok=True)

    def log(
        self,
        event: str,
        task_id: str,
        step_id: int,
        data: Optional[Dict[str, Any]] = None,
    ) -> Dict[str, Any]:
        safe_data = redact_obj(data or {})
        # Strip any accidental screenshot/base64 blobs so no screen recordings are ever saved.
        if isinstance(safe_data, dict):
            for k in ("screenshot", "screenshot_b64", "image_b64", "frame_bytes", "raw_image"):
                if k in safe_data:
                    safe_data[k] = "[OMITTED_NO_RECORDINGS]"
        entry = {
            "timestamp": utc_now_iso(),
            "task_id": task_id,
            "step_id": int(step_id),
            "event": event,
            "data": safe_data,
        }
        line = json.dumps(entry, ensure_ascii=False, separators=(",", ":")) + "\n"
        with self._lock:
            self._rotate_if_needed()
            with self.path.open("a", encoding="utf-8") as fh:
                fh.write(line)
        return entry

    def _rotate_if_needed(self) -> None:
        try:
            if self.path.exists() and self.path.stat().st_size >= MAX_LOG_BYTES:
                backup = self.path.with_suffix(".jsonl.1")
                if backup.exists():
                    backup.unlink()
                self.path.rename(backup)
        except Exception:
            pass
