"""Standalone Nue Agent Service process communicating over authenticated Windows Named Pipe.

Zero network ports opened. Every IPC message is typed JSON with task_id, step_id, timestamp.
Holds: AgentLoop, ModelRouter (Online Kilo + Offline llama.cpp), ActionExecutor, SafetyGate,
DesktopObserver, BrowserController, MediaController, RoutineEngine, TriggerManager, AgentMemoryStore.
"""

from __future__ import annotations

import json
import os
import sys
import threading
from pathlib import Path
from typing import Any, Dict, Optional

from nue_agent.actions.browser_cdp import CdpBrowserController
from nue_agent.actions.media import WindowsMediaController
from nue_agent.actions.registry import ActionExecutor
from nue_agent.core.loop import AgentLoop, AgentState
from nue_agent.core.router import ModelRouter
from nue_agent.helper_client import NativeHelperClient
from nue_agent.ipc import IpcMessage, NamedPipeServer, make_pipe_name, new_session_token
from nue_agent.memory.store import AgentMemoryStore
from nue_agent.models.kilo_online import KiloOnlineModel
from nue_agent.models.local_llama import LocalLlamaModel
from nue_agent.perception.observer import DesktopObserver
from nue_agent.routines.engine import RoutineEngine
from nue_agent.safety.audit import AuditLogger
from nue_agent.safety.gate import SafetyGate


class NueAgentService:
    def __init__(
        self,
        *,
        pipe_name: Optional[str] = None,
        session_token: Optional[str] = None,
        offline_only: bool = False,
        db_path: Optional[Path] = None,
        audit_path: Optional[Path] = None,
        repo_root: Optional[Path] = None,
    ) -> None:
        self.pipe_name = pipe_name or make_pipe_name()
        self.session_token = session_token or new_session_token()
        self.store = AgentMemoryStore(db_path=db_path)
        self.audit = AuditLogger(path=audit_path)
        self.gate = SafetyGate(offline_mode=offline_only)
        self.helper = NativeHelperClient()
        self.observer = DesktopObserver()
        self.browser = CdpBrowserController()
        self.media = WindowsMediaController()

        self.online_model = KiloOnlineModel()
        try:
            self.offline_model: Optional[LocalLlamaModel] = LocalLlamaModel(repo_root=repo_root)
        except FileNotFoundError:
            self.offline_model = None

        self.router = ModelRouter(online=self.online_model, offline=self.offline_model, offline_only=offline_only)
        self.router.set_offline_only(offline_only)

        self.last_state: Dict[str, Any] = {"state": AgentState.IDLE.value, "detail": "", "task_id": "system", "step_id": 0}
        self._overlay_events: list[Dict[str, Any]] = []

        self.executor = ActionExecutor(
            gate=self.gate,
            audit=self.audit,
            helper=self.helper,
            observer=self.observer,
            browser=self.browser,
            media=self.media,
            overlay_callback=self._record_overlay,
        )
        self.loop = AgentLoop(
            executor=self.executor,
            router=self.router,
            store=self.store,
            on_state=self._on_state,
        )
        self.routines = RoutineEngine(store=self.store, executor=self.executor, loop=self.loop)
        self._server = NamedPipeServer(self.pipe_name, self.session_token, self._handle_ipc)

    def _record_overlay(self, cmd: Dict[str, Any]) -> bool:
        self._overlay_events.append(cmd)
        if len(self._overlay_events) > 20:
            self._overlay_events.pop(0)
        return True

    def _on_state(self, state: AgentState, detail: str, task_id: str, step_id: int) -> None:
        self.last_state = {"state": state.value, "detail": detail, "task_id": task_id, "step_id": step_id}

    def start(self) -> Dict[str, Any]:
        self.helper.start()
        self._server.start()
        return {"ok": True, "pipe_name": self.pipe_name}

    def stop(self) -> None:
        self._server.stop()
        self.browser.close()
        self.observer.close()
        self.online_model.close()
        if self.offline_model:
            self.offline_model.close()
        self.helper.close()
        self.store.close()

    def _handle_ipc(self, req: IpcMessage) -> IpcMessage:
        t = req.msg_type
        p = req.payload
        try:
            if t == "ping":
                return IpcMessage("pong", {"ok": True, "state": self.last_state}, req.task_id, req.step_id)

            if t == "set_offline":
                off = bool(p.get("offline", False))
                self.gate.set_offline_mode(off)
                self.router.set_offline_only(off)
                return IpcMessage("ok", {"ok": True, "offline": off}, req.task_id, req.step_id)

            if t == "run_task":
                res = self.loop.run_task(
                    str(p.get("goal", "")),
                    task_id=p.get("task_id") or None,
                    resume=bool(p.get("resume", False)),
                    approval_id=p.get("approval_id"),
                    allow_deterministic=bool(p.get("allow_deterministic", True)),
                    include_screenshot=bool(p.get("include_screenshot", True)),
                )
                return IpcMessage(
                    "task_result",
                    {
                        "ok": res.state == AgentState.DONE,
                        "task_id": res.task_id,
                        "state": res.state.value,
                        "summary": res.summary,
                        "done_criteria": res.done_criteria,
                        "backend": res.backend,
                        "step_count": len(res.steps),
                        "elapsed_ms": res.elapsed_ms,
                        "first_response_ms": res.first_response_ms,
                        "pending_confirmation": res.pending_confirmation,
                        "offer_save_routine": res.offer_save_routine,
                        "overlays": list(self._overlay_events),
                    },
                    res.task_id,
                    len(res.steps),
                )

            if t == "confirm":
                ok, msg = self.gate.resolve_confirmation(
                    str(p.get("confirmation_id", "")),
                    bool(p.get("approved", False)),
                    source=str(p.get("source", "")),
                )
                return IpcMessage("confirm_result", {"ok": ok, "message": msg}, req.task_id, req.step_id)

            if t == "cancel":
                self.loop.cancel()
                return IpcMessage("cancelled", {"ok": True}, req.task_id, req.step_id)

            if t == "interrupt":
                self.loop.interrupt_with(str(p.get("instruction", "")))
                return IpcMessage("interrupted", {"ok": True}, req.task_id, req.step_id)

            if t == "status":
                return IpcMessage(
                    "status",
                    {"ok": True, "state": self.last_state, "overlays": list(self._overlay_events)},
                    req.task_id,
                    req.step_id,
                )

            if t == "save_routine":
                r = self.routines.save_from_task(
                    str(p.get("task_id", "")),
                    name=str(p.get("name", "Routine")),
                    trigger_type=str(p.get("trigger_type", "voice")),
                    trigger_config=p.get("trigger_config") or {},
                    variables=p.get("variables") or {},
                )
                return IpcMessage("routine_saved", {"ok": True, "routine": r}, req.task_id, req.step_id)

            if t == "replay_routine":
                r = self.routines.replay(str(p.get("routine_id", "")), variables=p.get("variables") or {})
                return IpcMessage("routine_replayed", r, req.task_id, req.step_id)

            if t == "list_memory":
                return IpcMessage(
                    "memory_data",
                    {
                        "ok": True,
                        "tasks": self.store.list_tasks(limit=int(p.get("limit", 30))),
                        "routines": self.store.list_routines(),
                        "preferences": self.store.list_preferences(),
                    },
                    req.task_id,
                    req.step_id,
                )

            return IpcMessage("error", {"ok": False, "error": f"unknown_message_type: {t}"}, req.task_id, req.step_id)
        except Exception as exc:
            return IpcMessage("error", {"ok": False, "error": str(exc)}, req.task_id, req.step_id)


def main() -> None:
    pipe = os.environ.get("NUE_AGENT_PIPE") or make_pipe_name()
    token = os.environ.get("NUE_AGENT_TOKEN") or new_session_token()
    offline = os.environ.get("NUE_OFFLINE_ONLY", "0") == "1"
    svc = NueAgentService(pipe_name=pipe, session_token=token, offline_only=offline)
    svc.start()
    print(json.dumps({"ready": True, "pipe_name": pipe}), flush=True)
    stop_evt = threading.Event()
    try:
        stop_evt.wait()
    except KeyboardInterrupt:
        pass
    finally:
        svc.stop()


if __name__ == "__main__":
    main()
