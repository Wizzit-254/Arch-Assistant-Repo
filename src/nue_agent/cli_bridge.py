"""Named-Pipe bridge allowing `backend/nue_engine.exe` (called by the untouched
167 MB `Nue.exe` pill) to execute complex multi-step desktop computer-use tasks
and software installations via `nue_agent`, with real human-in-the-loop native
Windows confirmation dialogs for sensitive actions (install, delete, overwrite,
send/post, mutating PowerShell).

Usage:
  python -m nue_agent.cli_bridge --goal "<user request>" [--offline]

Prints a single JSON line to stdout:
  {"ok": true, "state": "done", "summary": "...", "step_count": 3, "backend": "online"}
"""

from __future__ import annotations

import argparse
import ctypes
import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
if str(ROOT / "src") not in sys.path:
    sys.path.insert(0, str(ROOT / "src"))

from nue_agent.ipc import NamedPipeClient
from nue_agent.service import NueAgentService

# Win32 MessageBoxW flags: Yes/No + Question icon + Always on top + Foreground
_MB_YESNO = 0x00000004
_MB_ICONQUESTION = 0x00000020
_MB_TOPMOST = 0x00040000
_MB_SETFOREGROUND = 0x00010000
_IDYES = 6


def _ask_human_confirmation(action: str, target: str, reason: str) -> bool:
    """Show a native Windows confirmation dialog that ONLY a human clicking Yes can approve."""
    title = "Nue — Confirm Action"
    body = (
        f"Nue wants to perform a sensitive action:\n\n"
        f"Action: {action}\n"
        f"Target: {target}\n"
        f"Reason: {reason}\n\n"
        f"Click Yes to approve, or No to cancel."
    )
    try:
        res = ctypes.windll.user32.MessageBoxW(
            None,
            body,
            title,
            _MB_YESNO | _MB_ICONQUESTION | _MB_TOPMOST | _MB_SETFOREGROUND,
        )
        return int(res) == _IDYES
    except Exception:
        return False


def _run_goal(goal: str, offline_only: bool = False) -> dict:
    svc = NueAgentService(offline_only=bool(offline_only), repo_root=ROOT)
    # Give complex multi-step tasks and software installs ample step/time budget
    svc.loop.max_steps = 30
    svc.loop.max_seconds = 240.0
    svc.start()
    try:
        client = NamedPipeClient(svc.pipe_name, svc.session_token, timeout_ms=260000)
        resp = client.request(
            "run_task",
            {
                "goal": goal,
                "include_screenshot": not offline_only,
                "allow_deterministic": True,
            },
        )
        p = resp.payload or {}

        # Real human-in-the-loop confirmation loop (up to 6 sensitive steps per task)
        for _round in range(6):
            if str(p.get("state") or "") != "waiting_for_user":
                break
            cfm = p.get("pending_confirmation") or {}
            cid = str(cfm.get("confirmation_id") or "")
            if not cid:
                break
            act = str(cfm.get("action") or "sensitive action")
            tgt = str(cfm.get("target") or "")
            reason = str(cfm.get("reason") or "Requires explicit human confirmation.")
            approved = _ask_human_confirmation(act, tgt, reason)
            client.request(
                "confirm",
                {"confirmation_id": cid, "approved": approved, "source": "human_ui"},
            )
            if not approved:
                return {
                    "ok": False,
                    "state": "cancelled",
                    "summary": f"Cancelled {act} because you declined the confirmation.",
                    "step_count": int(p.get("step_count") or 0),
                    "backend": str(p.get("backend") or ""),
                }
            resp = client.request(
                "run_task",
                {
                    "goal": goal,
                    "task_id": p.get("task_id"),
                    "resume": True,
                    "approval_id": cid,
                    "include_screenshot": not offline_only,
                },
            )
            p = resp.payload or {}

        state = str(p.get("state") or "failed")
        summary = str(p.get("summary") or "Completed.")
        return {
            "ok": bool(p.get("ok")),
            "state": state,
            "summary": summary,
            "step_count": int(p.get("step_count") or 0),
            "backend": str(p.get("backend") or ""),
        }
    finally:
        svc.stop()


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--goal", required=True)
    parser.add_argument("--offline", action="store_true")
    args = parser.parse_args()
    try:
        out = _run_goal(args.goal.strip(), offline_only=bool(args.offline))
    except Exception as exc:
        out = {"ok": False, "state": "error", "summary": f"Agent error: {exc}", "step_count": 0, "backend": ""}
    print(json.dumps(out, ensure_ascii=False), flush=True)
    return 0 if out.get("ok") else 1


if __name__ == "__main__":
    raise SystemExit(main())
