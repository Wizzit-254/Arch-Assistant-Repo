"""Routines Engine (`/routines/engine.py`):
- Offers to save a successful task as semantic targets (app, control_name, role) — NEVER raw coordinates — with variables.
- Replays routines deterministically; calls the agent LLM ONLY when a semantic step no longer matches.
"""

from __future__ import annotations

import copy
import secrets
from typing import Any, Dict, List, Optional

from nue_agent.actions.registry import ActionExecutor
from nue_agent.core.loop import AgentLoop, AgentState
from nue_agent.memory.store import AgentMemoryStore


def _substitute_vars(obj: Any, variables: Dict[str, str]) -> Any:
    if isinstance(obj, str):
        out = obj
        for k, v in variables.items():
            out = out.replace("{{" + k + "}}", str(v))
        return out
    if isinstance(obj, list):
        return [_substitute_vars(x, variables) for x in obj]
    if isinstance(obj, dict):
        return {k: _substitute_vars(v, variables) for k, v in obj.items()}
    return obj


def _parameterize_args(args: Dict[str, Any], var_samples: Dict[str, str]) -> Dict[str, Any]:
    out = copy.deepcopy(args)
    if not var_samples:
        return out

    def _rep(val: Any) -> Any:
        if isinstance(val, str):
            s = val
            for vname, sample in var_samples.items():
                if sample and sample in s:
                    s = s.replace(sample, "{{" + vname + "}}")
            return s
        if isinstance(val, list):
            return [_rep(x) for x in val]
        if isinstance(val, dict):
            return {k: _rep(v) for k, v in val.items()}
        return val

    return _rep(out)


class RoutineEngine:
    def __init__(
        self,
        *,
        store: AgentMemoryStore,
        executor: ActionExecutor,
        loop: Optional[AgentLoop] = None,
    ) -> None:
        self.store = store
        self.executor = executor
        self.loop = loop

    def save_from_task(
        self,
        task_id: str,
        *,
        name: str,
        description: str = "",
        trigger_type: str = "voice",
        trigger_config: Optional[Dict[str, Any]] = None,
        variables: Optional[Dict[str, str]] = None,
    ) -> Dict[str, Any]:
        """Convert a completed task into a semantic, coordinate-free, variable-driven routine."""
        task = self.store.get_task(task_id)
        if not task:
            raise ValueError(f"Task '{task_id}' not found")
        var_samples = variables or {}
        semantic_steps: List[Dict[str, Any]] = []
        for s in task.get("steps", []):
            tool = s.get("tool")
            if tool in ("observe", "finish", "ask_user"):
                continue
            args = copy.deepcopy(s.get("args") or {})
            # Strip raw pixel coordinates — routines store semantic targets only!
            for coord_key in ("x", "y", "from_x", "from_y", "to_x", "to_y", "element_id"):
                args.pop(coord_key, None)
            args = _parameterize_args(args, var_samples)
            sem = s.get("semantic_target") or {}
            semantic_steps.append(
                {
                    "tool": tool,
                    "args": args,
                    "target": {
                        "app": sem.get("app", ""),
                        "control_name": sem.get("control_name", ""),
                        "role": sem.get("role", ""),
                        "automation_id": sem.get("automation_id", ""),
                    },
                }
            )
        rid = f"rtn_{secrets.token_hex(6)}"
        self.store.save_routine(
            routine_id=rid,
            name=name,
            description=description or task.get("goal", ""),
            trigger_type=trigger_type,
            trigger_config=trigger_config or {},
            variables=list(var_samples.keys()),
            steps=semantic_steps,
            enabled=True,
        )
        return self.store.get_routine(rid) or {}

    def replay(
        self,
        routine_id: str,
        *,
        variables: Optional[Dict[str, str]] = None,
        approval_id: Optional[str] = None,
    ) -> Dict[str, Any]:
        """Replay deterministically; invoke the LLM loop ONLY when a semantic step no longer matches."""
        routine = self.store.get_routine(routine_id)
        if not routine:
            return {"ok": False, "error": f"Routine '{routine_id}' not found"}
        vars_map = {str(k): str(v) for k, v in (variables or {}).items()}
        task_id = f"replay_{routine_id}_{secrets.token_hex(4)}"
        llm_fallbacks = 0
        executed: List[Dict[str, Any]] = []

        for idx, step in enumerate(routine.get("steps", []), start=1):
            tool = str(step["tool"])
            args = _substitute_vars(copy.deepcopy(step.get("args") or {}), vars_map)
            target = step.get("target") or {}

            # If this step targets a semantic UI control (control_name / role), resolve it freshly from live UIA!
            if tool in ("click", "type_text") and (target.get("control_name") or target.get("role")):
                obs = self.executor.observer.observe(include_screenshot=False, include_ocr=False)
                cname = str(target.get("control_name", "")).lower()
                crole = str(target.get("role", "")).lower()
                caid = str(target.get("automation_id", "")).lower()
                matched_id = None
                for el in obs.elements:
                    if caid and el.automation_id.lower() == caid:
                        matched_id = el.id
                        break
                    if cname and el.name.lower() == cname and (not crole or el.role.lower() == crole):
                        matched_id = el.id
                        break
                if matched_id:
                    args["element_id"] = matched_id
                else:
                    # Semantic target no longer matches -> invoke LLM recovery ONLY for this step
                    if self.loop is not None:
                        llm_fallbacks += 1
                        rec = self.loop.run_task(
                            f"Routine step recovery: perform {tool} on control '{target.get('control_name')}' (role '{target.get('role')}') with args {args}",
                            allow_deterministic=False,
                            include_screenshot=False,
                        )
                        executed.append({"step": idx, "mode": "llm_fallback", "ok": rec.state == AgentState.DONE, "summary": rec.summary})
                        if rec.state != AgentState.DONE:
                            return {"ok": False, "routine_id": routine_id, "steps": executed, "llm_fallbacks": llm_fallbacks}
                        continue
                    return {
                        "ok": False,
                        "error": f"Semantic target '{target.get('control_name')}' not matched and no LLM loop attached",
                        "routine_id": routine_id,
                        "steps": executed,
                    }

            res = self.executor.execute(tool, args, task_id=task_id, step_id=idx, approval_id=approval_id)
            executed.append({"step": idx, "mode": "deterministic", "tool": tool, "ok": bool(res.get("ok")), "result": res})
            if not res.get("ok"):
                return {
                    "ok": False,
                    "routine_id": routine_id,
                    "steps": executed,
                    "llm_fallbacks": llm_fallbacks,
                    "failed_step": idx,
                    "error": res.get("error") or res.get("reason"),
                }

        return {
            "ok": True,
            "routine_id": routine_id,
            "steps": executed,
            "llm_fallbacks": llm_fallbacks,
            "deterministic_steps": sum(1 for s in executed if s["mode"] == "deterministic"),
        }
