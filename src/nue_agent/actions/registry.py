"""Unified 27-tool Action Executor enforcing Schema -> Safety Gate -> Stop Check -> Execute -> Verify -> Audit."""

from __future__ import annotations

import time
from typing import Any, Callable, Dict, Optional

from nue_agent.actions.apps import AppCatalog, focus_window_action, open_app_action
from nue_agent.actions.files import (
    file_delete_action,
    file_move_action,
    file_read_action,
    file_search_action,
    file_write_action,
)
from nue_agent.actions.input_ui import (
    click_action,
    clipboard_action,
    drag_action,
    press_keys_action,
    read_text_action,
    scroll_action,
    type_text_action,
    wait_for_action,
)
from nue_agent.actions.schema import TOOL_SPECS
from nue_agent.actions.system import (
    draw_overlay_action,
    run_powershell_action,
    system_setting_action,
    web_search_action,
)
from nue_agent.helper_client import NativeHelperClient
from nue_agent.perception.observer import DesktopObserver
from nue_agent.safety.audit import AuditLogger
from nue_agent.safety.gate import SafetyDecision, SafetyGate


class ActionExecutor:
    """Dispatches all 27 tools through code-enforced safety, timeouts, verification, and audit logging."""

    def __init__(
        self,
        *,
        gate: SafetyGate,
        audit: AuditLogger,
        helper: NativeHelperClient,
        observer: DesktopObserver,
        browser: Optional[Any] = None,
        media: Optional[Any] = None,
        overlay_callback: Optional[Callable[[Dict[str, Any]], bool]] = None,
        ask_user_callback: Optional[Callable[[str, Optional[list]], str]] = None,
    ) -> None:
        self.gate = gate
        self.audit = audit
        self.helper = helper
        self.observer = observer
        self.catalog = AppCatalog()
        self.browser = browser
        self.media = media
        self.overlay_callback = overlay_callback
        self.ask_user_callback = ask_user_callback

    def execute(
        self,
        tool_name: str,
        args: Dict[str, Any],
        *,
        task_id: str,
        step_id: int,
        approval_id: Optional[str] = None,
    ) -> Dict[str, Any]:
        # 1. Global emergency stop check (works even if model stalled)
        if self.helper.is_stopped():
            out = {"ok": False, "verified": False, "cancelled": True, "error": "stopped_by_global_hotkey"}
            self.audit.log("tool_cancelled", task_id, step_id, {"tool": tool_name})
            return out

        # 2. Build live context for safety classification
        ctx: Dict[str, Any] = {}
        if self.observer.last_observation is not None:
            o = self.observer.last_observation
            ctx = {
                "active_window": o.active_window,
                "focused_control": o.focused_control.get("name", ""),
                "focused_role": o.focused_control.get("role", ""),
            }

        # 3. Code-enforced Safety Gate
        decision: SafetyDecision = self.gate.evaluate(
            tool_name,
            args,
            task_id=task_id,
            step_id=step_id,
            context=ctx,
            approval_id=approval_id,
        )
        if not decision.allowed:
            self.audit.log(
                "safety_blocked" if not decision.requires_confirmation else "safety_confirm_required",
                task_id,
                step_id,
                {
                    "tool": tool_name,
                    "risk": decision.risk.value,
                    "reason": decision.reason,
                    "target": decision.target,
                    "confirmation_id": decision.confirmation_id,
                },
            )
            return {
                "ok": False,
                "verified": False,
                "risk": decision.risk.value,
                "requires_confirmation": decision.requires_confirmation,
                "confirmation_id": decision.confirmation_id,
                "action": decision.action,
                "target": decision.target,
                "reason": decision.reason,
                "args": decision.redacted_args,
            }

        # 4. Execute tool
        spec = TOOL_SPECS[tool_name]
        t0 = time.monotonic()
        try:
            res = self._dispatch(tool_name, args, spec.timeout_s)
        except Exception as exc:
            res = {"ok": False, "verified": False, "error": str(exc)}

        elapsed_ms = round((time.monotonic() - t0) * 1000.0, 1)
        res["tool"] = tool_name
        res["risk"] = decision.risk.value
        res["elapsed_ms"] = elapsed_ms

        self.audit.log(
            "tool_executed",
            task_id,
            step_id,
            {
                "tool": tool_name,
                "risk": decision.risk.value,
                "args": decision.redacted_args,
                "ok": res.get("ok"),
                "verified": res.get("verified"),
                "elapsed_ms": elapsed_ms,
                "error": res.get("error"),
            },
        )
        return res

    def _dispatch(self, name: str, args: Dict[str, Any], timeout_s: float) -> Dict[str, Any]:
        if name == "observe":
            obs = self.observer.observe(
                include_screenshot=bool(args.get("include_screenshot", True)),
                include_ocr=bool(args.get("include_ocr", False)),
                force_frame=bool(args.get("force_refresh", False)),
            )
            return {"ok": True, "verified": True, "observation": obs.to_model_summary()}

        if name == "open_app":
            return open_app_action(self.catalog, str(args["app_name"]), args.get("args"))

        if name == "focus_window":
            return focus_window_action(
                title=args.get("title"),
                process=args.get("process"),
                hwnd=args.get("hwnd"),
            )

        if name == "click":
            return click_action(
                self.helper,
                self.observer,
                element_id=args.get("element_id"),
                target_text=args.get("target_text"),
                x=args.get("x"),
                y=args.get("y"),
                button=str(args.get("button", "left")),
                double_click=bool(args.get("double_click", False)),
                triple_click=bool(args.get("triple_click", False)),
                hover_only=bool(args.get("hover_only", False)),
                modifiers=args.get("modifiers"),
                physical_click=bool(args.get("physical_click", False)),
            )

        if name == "type_text":
            return type_text_action(
                self.helper,
                self.observer,
                text=str(args["text"]),
                element_id=args.get("element_id"),
                target_text=args.get("target_text"),
                x=args.get("x"),
                y=args.get("y"),
                press_enter=bool(args.get("press_enter", False)),
                clear_first=bool(args.get("clear_first", False)),
            )

        if name == "press_keys":
            return press_keys_action(self.helper, keys=list(args["keys"]), repeat=int(args.get("repeat", 1)))

        if name == "scroll":
            return scroll_action(
                self.helper,
                self.observer,
                direction=str(args["direction"]),
                amount=int(args.get("amount", 3)),
                element_id=args.get("element_id"),
                x=args.get("x"),
                y=args.get("y"),
            )

        if name == "drag":
            return drag_action(
                self.observer,
                from_element_id=args.get("from_element_id"),
                to_element_id=args.get("to_element_id"),
                from_x=args.get("from_x"),
                from_y=args.get("from_y"),
                to_x=args.get("to_x"),
                to_y=args.get("to_y"),
                button=str(args.get("button", "left")),
            )

        if name == "wait_for":
            return wait_for_action(
                self.observer,
                condition=str(args["condition"]),
                value=str(args.get("value", "")),
                timeout_s=float(args.get("timeout_s", min(timeout_s, 10.0))),
            )

        if name == "read_text":
            return read_text_action(
                self.observer,
                element_id=args.get("element_id"),
                source=str(args.get("source", "auto")),
            )

        if name == "clipboard":
            return clipboard_action(action=str(args["action"]), text=args.get("text"))

        if name == "file_search":
            return file_search_action(
                root=str(args["root"]),
                pattern=str(args["pattern"]),
                max_results=int(args.get("max_results", 50)),
            )

        if name == "file_read":
            return file_read_action(path=str(args["path"]), max_bytes=int(args.get("max_bytes", 65536)))

        if name == "file_write":
            return file_write_action(
                path=str(args["path"]),
                content=str(args["content"]),
                overwrite=bool(args.get("overwrite", False)),
            )

        if name == "file_move":
            return file_move_action(
                src=str(args["src"]),
                dst=str(args["dst"]),
                overwrite=bool(args.get("overwrite", False)),
            )

        if name == "file_delete":
            return file_delete_action(path=str(args["path"]))

        if name == "browser_navigate":
            if self.browser is None:
                return {"ok": False, "verified": False, "error": "browser_controller_not_attached"}
            return self.browser.navigate(
                str(args["url"]),
                use_logged_in_profile=bool(args.get("use_logged_in_profile", False)),
            )

        if name == "browser_read":
            if self.browser is None:
                return {"ok": False, "verified": False, "error": "browser_controller_not_attached"}
            return self.browser.read(selector=args.get("selector"), max_chars=int(args.get("max_chars", 8000)))

        if name == "browser_click":
            if self.browser is None:
                return {"ok": False, "verified": False, "error": "browser_controller_not_attached"}
            return self.browser.click(selector=args.get("selector"), element_id=args.get("element_id"))

        if name == "browser_type":
            if self.browser is None:
                return {"ok": False, "verified": False, "error": "browser_controller_not_attached"}
            return self.browser.type_text(
                str(args["text"]),
                selector=args.get("selector"),
                element_id=args.get("element_id"),
                press_enter=bool(args.get("press_enter", False)),
            )

        if name == "media_control":
            if self.media is None:
                return {"ok": False, "verified": False, "error": "media_controller_not_attached"}
            return self.media.control(str(args["command"]), app_hint=args.get("app_hint"))

        if name == "system_setting":
            return system_setting_action(
                setting=str(args["setting"]),
                action=str(args["action"]),
                value=args.get("value"),
            )

        if name == "run_powershell":
            return run_powershell_action(
                command=str(args["command"]),
                cwd=args.get("cwd"),
                timeout_s=timeout_s,
            )

        if name == "web_search":
            return web_search_action(
                query=str(args["query"]),
                max_results=int(args.get("max_results", 5)),
                offline_mode=self.gate.offline_mode,
            )

        if name == "draw_overlay":
            return draw_overlay_action(
                overlay_callback=self.overlay_callback,
                shape=str(args["shape"]),
                x=args.get("x"),
                y=args.get("y"),
                to_x=args.get("to_x"),
                to_y=args.get("to_y"),
                radius=args.get("radius"),
                label=str(args.get("label", "")),
                duration_ms=int(args.get("duration_ms", 2500)),
            )

        if name == "ask_user":
            q = str(args["question"])
            opts = args.get("options")
            if self.ask_user_callback is not None:
                ans = self.ask_user_callback(q, opts)
                return {"ok": True, "verified": True, "answer": ans}
            return {"ok": True, "verified": False, "waiting_for_user": True, "question": q, "options": opts}

        if name == "finish":
            return {
                "ok": True,
                "verified": True,
                "finished": True,
                "success": bool(args["success"]),
                "summary": str(args["summary"]),
                "evidence": str(args.get("evidence", "")),
            }

        return {"ok": False, "verified": False, "error": f"Unhandled tool: {name}"}
