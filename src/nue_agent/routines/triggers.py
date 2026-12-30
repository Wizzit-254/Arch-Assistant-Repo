"""Routine Triggers (`/routines/triggers.py`): voice, schedule, app launch, and new file."""

from __future__ import annotations

import os
import threading
import time
from pathlib import Path
from typing import Any, Callable, Dict, List, Optional, Set

import psutil

from nue_agent.memory.store import AgentMemoryStore


class TriggerManager:
    """Evaluates and dispatches all 4 trigger types: voice, schedule, app_launch, new_file."""

    def __init__(
        self,
        *,
        store: AgentMemoryStore,
        on_fire: Callable[[Dict[str, Any], Dict[str, str]], None],
        poll_interval_s: float = 0.5,
    ) -> None:
        self.store = store
        self.on_fire = on_fire
        self.poll_interval_s = poll_interval_s
        self._stop = threading.Event()
        self._thread: Optional[threading.Thread] = None
        self._last_schedule_run: Dict[str, float] = {}
        self._seen_procs: Optional[Set[str]] = None
        self._seen_files: Dict[str, Set[str]] = {}

    @staticmethod
    def _snapshot_processes() -> Set[str]:
        out: Set[str] = set()
        for p in psutil.process_iter(attrs=["name"]):
            name = (p.info.get("name") or "").lower()
            if name:
                out.add(name)
        return out

    def match_voice_trigger(self, transcript: str) -> List[Dict[str, Any]]:
        """Trigger type 1: voice phrase match."""
        tl = (transcript or "").strip().lower()
        fired = []
        for r in self.store.list_routines():
            if not r.get("enabled") or r.get("trigger_type") != "voice":
                continue
            phrase = str((r.get("trigger_config") or {}).get("phrase", "")).strip().lower()
            if phrase and phrase in tl:
                self.on_fire(r, {"transcript": transcript})
                fired.append(r)
        return fired

    def poll_once(self, *, now: Optional[float] = None) -> List[Dict[str, Any]]:
        """Evaluate schedule, app_launch, and new_file triggers once (deterministic & testable)."""
        t = now if now is not None else time.monotonic()
        fired: List[Dict[str, Any]] = []
        routines = [r for r in self.store.list_routines() if r.get("enabled")]

        # Trigger type 2: schedule (interval_s)
        for r in routines:
            if r.get("trigger_type") != "schedule":
                continue
            rid = r["routine_id"]
            interval = float((r.get("trigger_config") or {}).get("interval_s", 60.0))
            last = self._last_schedule_run.get(rid, 0.0)
            if last == 0.0:
                self._last_schedule_run[rid] = t
                continue
            if (t - last) >= interval:
                self._last_schedule_run[rid] = t
                self.on_fire(r, {"trigger": "schedule"})
                fired.append(r)

        # Trigger type 3: app_launch (only enumerate processes when at least one app_launch routine is active)
        app_routines = [r for r in routines if r.get("trigger_type") == "app_launch"]
        if app_routines:
            cur_procs = self._snapshot_processes()
            if self._seen_procs is None:
                self._seen_procs = cur_procs
                newly_launched: Set[str] = set()
            else:
                newly_launched = cur_procs - self._seen_procs
                self._seen_procs = cur_procs
            if newly_launched:
                for r in app_routines:
                    target_proc = str((r.get("trigger_config") or {}).get("process", "")).strip().lower()
                    if target_proc and any(target_proc in p for p in newly_launched):
                        self.on_fire(r, {"process": target_proc})
                        fired.append(r)
        else:
            self._seen_procs = None

        # Trigger type 4: new_file
        for r in routines:
            if r.get("trigger_type") != "new_file":
                continue
            cfg = r.get("trigger_config") or {}
            folder = str(cfg.get("folder", "")).strip()
            if not folder or not os.path.isdir(folder):
                continue
            rid = r["routine_id"]
            cur_files = {str(p) for p in Path(folder).iterdir() if p.is_file()}
            if rid not in self._seen_files:
                self._seen_files[rid] = cur_files
                continue
            added = sorted(cur_files - self._seen_files[rid])
            self._seen_files[rid] = cur_files
            for new_path in added:
                self.on_fire(r, {"new_file": new_path, "filename": os.path.basename(new_path)})
                fired.append(r)

        return fired

    def start(self) -> None:
        if self._thread and self._thread.is_alive():
            return
        self._stop.clear()
        self._thread = threading.Thread(target=self._run, name="nue-triggers", daemon=True)
        self._thread.start()

    def stop(self) -> None:
        self._stop.set()
        if self._thread:
            self._thread.join(timeout=2.0)

    def _run(self) -> None:
        while not self._stop.is_set():
            try:
                self.poll_once()
            except Exception:
                pass
            self._stop.wait(self.poll_interval_s)
