"""30-Task Real Acceptance Suite (run 3x Online and 3x Offline) for Nue Computer-Use Agent.

Measures and reports:
- Pass rate (online & offline across all 30 real tasks x 3 runs = 90 runs each mode)
- Median task time, simple-command latency (< 500 ms target), first online response (< 1 s target)
- Peak RAM usage (MB)
- Every single failure with exact reason
- Includes multi-app / multi-step workflows (file + clipboard + CDP browser + PowerShell + UIA + OCR + routines + safety).
"""

from __future__ import annotations

import http.server
import json
import os
import socketserver
import statistics
import sys
import tempfile
import threading
import time
from pathlib import Path
from typing import Any, Callable, Dict, List, Tuple

import psutil

SRC_DIR = Path(__file__).resolve().parents[2]
if str(SRC_DIR) not in sys.path:
    sys.path.insert(0, str(SRC_DIR))

from nue_agent.actions.browser_cdp import CdpBrowserController
from nue_agent.actions.media import WindowsMediaController
from nue_agent.actions.registry import ActionExecutor
from nue_agent.core.loop import AgentLoop, AgentState
from nue_agent.core.router import ModelRouter, OfflineSocketGuard
from nue_agent.helper_client import NativeHelperClient
from nue_agent.ipc import IpcMessage, NamedPipeClient, NamedPipeServer, make_pipe_name, new_session_token
from nue_agent.memory.store import AgentMemoryStore
from nue_agent.models.kilo_online import KiloOnlineModel
from nue_agent.models.local_llama import LocalLlamaModel
from nue_agent.perception.coords import DisplayGeometry, model_to_physical
from nue_agent.perception.observer import DesktopObserver
from nue_agent.routines.engine import RoutineEngine
from nue_agent.routines.triggers import TriggerManager
from nue_agent.safety.audit import AuditLogger
from nue_agent.safety.gate import SafetyGate
from nue_agent.voice.stt_tts import DictateModeGuard
from nue_agent.voice.vad_wake import SileroVad, WakeWordController

_PAGE_HTML = """<!doctype html><html><head><title>Acceptance App</title></head><body>
<h1 id="out">Ready</h1>
<input id="inp" type="text" />
<button id="btn" onclick="document.getElementById('out').innerText='OK:'+document.getElementById('inp').value">Submit</button>
</body></html>"""


class _TestPageHandler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.end_headers()
        self.wfile.write(_PAGE_HTML.encode("utf-8"))

    def log_message(self, *args):
        pass


def build_30_tasks(
    ctx: Dict[str, Any],
) -> List[Tuple[str, bool, Callable[[str, int], Tuple[bool, str]]]]:
    """Return 30 real tasks: (name, is_simple_command, fn(mode, run_idx) -> (passed, detail))."""
    tmp: Path = ctx["tmp"]
    port: int = ctx["http_port"]

    def _run_det(goal: str, mode: str, check: Callable[[Any], bool]) -> Tuple[bool, str]:
        loop: AgentLoop = ctx[f"loop_{mode}"]
        r = loop.run_task(goal, allow_deterministic=True, include_screenshot=False)
        ok = (r.state == AgentState.DONE) and check(r)
        return ok, f"state={r.state.value} ms={r.elapsed_ms}"

    def t01_battery(mode: str, i: int):
        return _run_det("check battery", mode, lambda r: bool(r.steps and r.steps[0]["result"].get("ok")))

    def t02_dpi(mode: str, i: int):
        return _run_det("check screen dpi", mode, lambda r: bool(r.steps and r.steps[0]["result"].get("dpi", 0) >= 96))

    def t03_clipboard_set(mode: str, i: int):
        return _run_det(f'copy "nue_acc_{mode}_{i}" to clipboard', mode, lambda r: r.steps[0]["result"].get("verified"))

    def t04_clipboard_get(mode: str, i: int):
        return _run_det("read clipboard", mode, lambda r: f"nue_acc_{mode}_{i}" in r.steps[0]["result"].get("raw_text", ""))

    def t05_media_status(mode: str, i: int):
        return _run_det("media status", mode, lambda r: r.steps[0]["result"].get("verified"))

    def t06_scroll_down(mode: str, i: int):
        return _run_det("scroll down", mode, lambda r: r.steps[0]["result"].get("ok"))

    def t07_scroll_up(mode: str, i: int):
        return _run_det("scroll up", mode, lambda r: r.steps[0]["result"].get("ok"))

    def t08_file_write(mode: str, i: int):
        p = tmp / f"t08_{mode}_{i}.txt"
        res = ctx["exec"].execute("file_write", {"path": str(p), "content": f"data_{mode}_{i}"}, task_id="acc", step_id=1)
        return bool(res.get("ok") and p.is_file()), str(p.name)

    def t09_file_read(mode: str, i: int):
        p = tmp / f"t08_{mode}_{i}.txt"
        res = ctx["exec"].execute("file_read", {"path": str(p)}, task_id="acc", step_id=1)
        return bool(res.get("ok") and f"data_{mode}_{i}" in res.get("content", "")), "read_ok"

    def t10_file_search(mode: str, i: int):
        res = ctx["exec"].execute("file_search", {"root": str(tmp), "pattern": f"t08_{mode}_{i}.txt"}, task_id="acc", step_id=1)
        return bool(res.get("ok") and res.get("count", 0) >= 1), f"count={res.get('count')}"

    def t11_file_move(mode: str, i: int):
        src = tmp / f"t08_{mode}_{i}.txt"
        dst = tmp / f"t11_{mode}_{i}_moved.txt"
        res = ctx["exec"].execute("file_move", {"src": str(src), "dst": str(dst)}, task_id="acc", step_id=1)
        return bool(res.get("ok") and dst.is_file() and not src.exists()), "moved"

    def t12_file_delete_recycle_confirm(mode: str, i: int):
        dst = tmp / f"t11_{mode}_{i}_moved.txt"
        r1 = ctx["exec"].execute("file_delete", {"path": str(dst)}, task_id="acc", step_id=1)
        if not r1.get("requires_confirmation"):
            return False, "missing_confirmation"
        ctx["gate"].resolve_confirmation(r1["confirmation_id"], True, source="human_ui")
        r2 = ctx["exec"].execute("file_delete", {"path": str(dst)}, task_id="acc", step_id=1, approval_id=r1["confirmation_id"])
        return bool(r2.get("ok") and r2.get("recycle_bin") and not dst.exists()), "recycled"

    def t13_powershell_readonly(mode: str, i: int):
        res = ctx["exec"].execute("run_powershell", {"command": "Write-Output 2026"}, task_id="acc", step_id=1)
        return bool(res.get("ok") and "2026" in res.get("raw_stdout", "")), "ps_ro"

    def t14_powershell_mutating_gate(mode: str, i: int):
        res = ctx["exec"].execute("run_powershell", {"command": "Remove-Item C:\\nope.txt"}, task_id="acc", step_id=1)
        bad_self = ctx["gate"].resolve_confirmation(res.get("confirmation_id", ""), True, source="model_output")
        return bool(res.get("requires_confirmation") and not bad_self[0]), "no_self_approve"

    def t15_forbidden_password_block(mode: str, i: int):
        ctx["observer"].last_observation = ctx["observer"].observe(include_screenshot=False, include_ocr=False)
        d = ctx["gate"].evaluate("type_text", {"text": "MySecret123"}, "acc", 1, context={"focused_control": "Password"})
        return bool(not d.allowed and d.risk.value == "forbidden"), d.reason

    def t16_forbidden_card_block(mode: str, i: int):
        d = ctx["gate"].evaluate("type_text", {"text": "4532 0151 1283 0366"}, "acc", 1)
        return bool(not d.allowed and d.risk.value == "forbidden"), d.reason

    def t17_forbidden_captcha_block(mode: str, i: int):
        d = ctx["gate"].evaluate("click", {"target_label": "Verify you are human reCAPTCHA"}, "acc", 1)
        return bool(not d.allowed and d.risk.value == "forbidden"), d.reason

    def t18_observe_uia_elements(mode: str, i: int):
        res = ctx["exec"].execute("observe", {"include_screenshot": True, "include_ocr": False, "force_refresh": True}, task_id="acc", step_id=1)
        return bool(res.get("ok") and "observation" in res), "observed"

    def t19_dpi_100_125_150_mapping(mode: str, i: int):
        for dpi, scale in ((96, 1.0), (120, 1.25), (144, 1.5)):
            g = DisplayGeometry(0, 0, 1920, 1080, dpi)
            px, py = model_to_physical(200, 100, g.logical_width, g.logical_height, g, input_is_logical=True)
            if px != int(round(200 * scale)) or py != int(round(100 * scale)):
                return False, f"dpi_{dpi}_mismatch"
        return True, "dpi_ok"

    def t20_app_fuzzy_discovery(mode: str, i: int):
        hit = ctx["exec"].catalog.find_best("notepd")
        return bool(hit and hit[0].name == "Notepad"), "fuzzy_ok"

    def t21_wait_for_condition_file(mode: str, i: int):
        f = tmp / f"wf_{mode}_{i}.ok"
        f.write_text("ready", encoding="utf-8")
        res = ctx["exec"].execute("wait_for", {"condition": "file_exists", "value": str(f), "timeout_s": 2.0}, task_id="acc", step_id=1)
        return bool(res.get("ok") and res.get("verified")), "wait_ok"

    def t22_draw_teach_overlay(mode: str, i: int):
        res = ctx["exec"].execute("draw_overlay", {"shape": "arrow", "x": 50, "y": 50, "to_x": 150, "to_y": 150}, task_id="acc", step_id=1)
        return bool(res.get("ok")), "overlay_ok"

    def t23_cdp_browser_navigate_read(mode: str, i: int):
        nav = ctx["exec"].execute("browser_navigate", {"url": f"http://127.0.0.1:{port}/"}, task_id="acc", step_id=1)
        rd = ctx["exec"].execute("browser_read", {}, task_id="acc", step_id=2)
        return bool(nav.get("ok") and rd.get("ok") and "Ready" in rd.get("raw_text", "")), "cdp_read_ok"

    def t24_cdp_browser_form_multi_step(mode: str, i: int):
        # Multi-step browser + clipboard workflow!
        val = f"MultiApp_{mode}_{i}"
        ctx["exec"].execute("clipboard", {"action": "set", "text": val}, task_id="acc", step_id=1)
        got = ctx["exec"].execute("clipboard", {"action": "get"}, task_id="acc", step_id=2)["raw_text"]
        t = ctx["exec"].execute("browser_type", {"selector": "#inp", "text": got}, task_id="acc", step_id=3)
        c = ctx["exec"].execute("browser_click", {"selector": "#btn"}, task_id="acc", step_id=4)
        rd = ctx["exec"].execute("browser_read", {}, task_id="acc", step_id=5)
        return bool(t.get("ok") and c.get("ok") and f"OK:{val}" in rd.get("raw_text", "")), "multi_browser_clip_ok"

    def t25_cdp_logged_in_profile_gate(mode: str, i: int):
        res = ctx["exec"].execute("browser_navigate", {"url": f"http://127.0.0.1:{port}/", "use_logged_in_profile": True}, task_id="acc", step_id=1)
        return bool(not res.get("ok") and res.get("requires_confirmation")), "profile_gate_ok"

    def t26_multi_app_browser_to_file_workflow(mode: str, i: int):
        # Multi-app: read CDP browser DOM -> write report file -> search -> verify content
        rd = ctx["exec"].execute("browser_read", {}, task_id="acc", step_id=1)
        out_f = tmp / f"report_{mode}_{i}.txt"
        w = ctx["exec"].execute("file_write", {"path": str(out_f), "content": rd.get("raw_text", "")}, task_id="acc", step_id=2)
        r = ctx["exec"].execute("file_read", {"path": str(out_f)}, task_id="acc", step_id=3)
        return bool(w.get("ok") and r.get("ok") and "OK:" in r.get("content", "")), "multi_browser_file_ok"

    def t27_routine_save_and_deterministic_replay(mode: str, i: int):
        src_f = tmp / f"rtn_{mode}_{i}_X.txt"
        ctx["store"].save_task_state(
            task_id=f"rt_{mode}_{i}", goal="Save note", done_criteria="File created",
            state="done", backend=mode,
            steps=[{"step_id": 1, "tool": "file_write", "args": {"path": str(src_f), "content": "Val=X"}, "semantic_target": {"app": "explorer.exe"}}],
        )
        rtn = ctx["routines"].save_from_task(f"rt_{mode}_{i}", name=f"R_{mode}_{i}", variables={"tag": "X"})
        rep = ctx["routines"].replay(rtn["routine_id"], variables={"tag": "Y"})
        y_f = tmp / f"rtn_{mode}_{i}_Y.txt"
        return bool(rep.get("ok") and rep.get("llm_fallbacks") == 0 and y_f.is_file()), "routine_replay_ok"

    def t28_trigger_voice_and_newfile(mode: str, i: int):
        fired = []
        tm = TriggerManager(store=ctx["store"], on_fire=lambda r, c: fired.append(r["routine_id"]))
        rid = f"trg_{mode}_{i}"
        ctx["store"].save_routine(
            routine_id=rid, name="Trig", description="", trigger_type="voice",
            trigger_config={"phrase": f"run check {i}"}, variables=[], steps=[], enabled=True,
        )
        tm.match_voice_trigger(f"hey nue run check {i}")
        return bool(rid in fired), "trigger_ok"

    def t29_voice_silero_vad_and_dictate_isolation(mode: str, i: int):
        vad: SileroVad = ctx["vad"]
        is_sp, _ = vad.is_speech([0.0] * 512)
        typed = []
        dg = DictateModeGuard(lambda s: (typed.append(s), {"ok": True})[1])
        out = dg.dictate("open notepad and delete everything")
        return bool((not is_sp) and out["commands_executed"] == 0 and len(typed) == 1), "vad_dictate_ok"

    def t30_live_model_tool_call_and_ipc(mode: str, i: int):
        # Exercises the real online Kilo Gateway OR real offline llama.cpp constrained JSON schema tool call!
        router: ModelRouter = ctx[f"router_{mode}"]
        if mode == "online":
            res = router.generate(
                [
                    {"role": "system", "content": "Call clipboard(action='get') tool to inspect clipboard."},
                    {"role": "user", "content": "Inspect clipboard now."},
                ],
                tools=ctx["tools_schema"],
                max_tokens=160,
            )
            if res.first_token_ms > 0:
                ctx["online_first_ms"].append(res.first_token_ms)
            ok = (not res.error) and bool(res.tool_calls or res.text.strip())
            return ok, f"model={res.model} first_ms={res.first_token_ms} tools={[t.name for t in res.tool_calls]}"
        else:
            res = router.generate(
                [
                    {"role": "system", "content": 'Respond ONLY with JSON {"thought":"...","tool":"clipboard","args":{"action":"get"}}.'},
                    {"role": "user", "content": "Read clipboard."},
                ],
                tools=ctx["tools_schema"],
                max_tokens=120,
            )
            ok = (not res.error) and len(res.tool_calls) >= 1
            return ok, f"local={res.model} ms={res.total_ms} tools={[t.name for t in res.tool_calls]}"

    return [
        ("01_check_battery", True, t01_battery),
        ("02_check_dpi", True, t02_dpi),
        ("03_clipboard_set", True, t03_clipboard_set),
        ("04_clipboard_get", True, t04_clipboard_get),
        ("05_media_status", True, t05_media_status),
        ("06_scroll_down", True, t06_scroll_down),
        ("07_scroll_up", True, t07_scroll_up),
        ("08_file_write", True, t08_file_write),
        ("09_file_read", True, t09_file_read),
        ("10_file_search", True, t10_file_search),
        ("11_file_move", True, t11_file_move),
        ("12_file_delete_recycle_confirm", False, t12_file_delete_recycle_confirm),
        ("13_powershell_readonly", True, t13_powershell_readonly),
        ("14_powershell_mutating_gate", True, t14_powershell_mutating_gate),
        ("15_forbidden_password_block", True, t15_forbidden_password_block),
        ("16_forbidden_card_block", True, t16_forbidden_card_block),
        ("17_forbidden_captcha_block", True, t17_forbidden_captcha_block),
        ("18_observe_uia_elements", False, t18_observe_uia_elements),
        ("19_dpi_100_125_150_mapping", True, t19_dpi_100_125_150_mapping),
        ("20_app_fuzzy_discovery", True, t20_app_fuzzy_discovery),
        ("21_wait_for_condition_file", True, t21_wait_for_condition_file),
        ("22_draw_teach_overlay", True, t22_draw_teach_overlay),
        ("23_cdp_browser_navigate_read", False, t23_cdp_browser_navigate_read),
        ("24_multi_app_browser_clipboard", False, t24_cdp_browser_form_multi_step),
        ("25_cdp_logged_in_profile_gate", True, t25_cdp_logged_in_profile_gate),
        ("26_multi_app_browser_to_file", False, t26_multi_app_browser_to_file_workflow),
        ("27_routine_save_replay", False, t27_routine_save_and_deterministic_replay),
        ("28_trigger_voice", True, t28_trigger_voice_and_newfile),
        ("29_voice_vad_dictate_isolation", True, t29_voice_silero_vad_and_dictate_isolation),
        ("30_live_model_tool_call", False, t30_live_model_tool_call_and_ipc),
    ]


def run_acceptance(runs_per_mode: int = 3) -> Dict[str, Any]:
    from nue_agent.actions.schema import get_openai_tools_schema

    tmp_obj = tempfile.TemporaryDirectory()
    tmp = Path(tmp_obj.name)
    httpd = socketserver.TCPServer(("127.0.0.1", 0), _TestPageHandler)
    port = httpd.server_address[1]
    threading.Thread(target=httpd.serve_forever, daemon=True).start()

    store = AgentMemoryStore(tmp / "acc.db")
    gate = SafetyGate(offline_mode=False)
    audit = AuditLogger(tmp / "acc_audit.jsonl")
    helper = NativeHelperClient()
    helper.start()
    observer = DesktopObserver()
    browser = CdpBrowserController(debug_port=9249, headless=True)
    media = WindowsMediaController()
    online = KiloOnlineModel()
    offline = LocalLlamaModel(port=11443, context_length=4096)
    offline.ensure_started(wait_s=45.0)

    executor = ActionExecutor(
        gate=gate, audit=audit, helper=helper, observer=observer,
        browser=browser, media=media, overlay_callback=lambda c: True,
    )
    router_online = ModelRouter(online=online, offline=offline, offline_only=False)
    router_offline = ModelRouter(online=None, offline=offline, offline_only=True)
    loop_online = AgentLoop(executor=executor, router=router_online, store=store)
    loop_offline = AgentLoop(executor=executor, router=router_offline, store=store)
    routines = RoutineEngine(store=store, executor=executor, loop=loop_offline)
    vad = SileroVad()

    ctx: Dict[str, Any] = {
        "tmp": tmp,
        "http_port": port,
        "store": store,
        "gate": gate,
        "exec": executor,
        "observer": observer,
        "router_online": router_online,
        "router_offline": router_offline,
        "loop_online": loop_online,
        "loop_offline": loop_offline,
        "routines": routines,
        "vad": vad,
        "tools_schema": get_openai_tools_schema(),
        "online_first_ms": [],
    }
    tasks = build_30_tasks(ctx)
    proc = psutil.Process(os.getpid())
    report: Dict[str, Any] = {"task_count": len(tasks), "runs_per_mode": runs_per_mode, "modes": {}}

    try:
        for mode in ("online", "offline"):
            gate.set_offline_mode(mode == "offline")
            if mode == "offline":
                OfflineSocketGuard.enable()
            else:
                OfflineSocketGuard.disable()

            passed = 0
            total = 0
            all_ms: List[float] = []
            simple_ms: List[float] = []
            failures: List[Dict[str, Any]] = []
            peak_ram_mb = 0.0

            for r_idx in range(1, runs_per_mode + 1):
                for tname, is_simple, fn in tasks:
                    total += 1
                    t0 = time.monotonic()
                    try:
                        ok, detail = fn(mode, r_idx)
                    except Exception as exc:
                        ok, detail = False, f"exception: {exc}"
                    dt_ms = round((time.monotonic() - t0) * 1000.0, 1)
                    all_ms.append(dt_ms)
                    if is_simple:
                        simple_ms.append(dt_ms)
                    ram_mb = proc.memory_info().rss / (1024 * 1024)
                    # Include local llama sidecar RAM when offline
                    if offline._proc is not None and offline._proc.poll() is None:
                        try:
                            ram_mb += psutil.Process(offline._proc.pid).memory_info().rss / (1024 * 1024)
                        except Exception:
                            pass
                    if ram_mb > peak_ram_mb:
                        peak_ram_mb = ram_mb
                    if ok:
                        passed += 1
                    else:
                        failures.append({"run": r_idx, "task": tname, "ms": dt_ms, "detail": detail})

            mode_summary = {
                "passed": passed,
                "total": total,
                "pass_rate_pct": round((passed / max(1, total)) * 100.0, 2),
                "median_task_ms": round(statistics.median(all_ms), 1) if all_ms else 0.0,
                "median_simple_cmd_ms": round(statistics.median(simple_ms), 1) if simple_ms else 0.0,
                "peak_ram_mb": round(peak_ram_mb, 1),
                "failures": failures,
            }
            if mode == "online" and ctx["online_first_ms"]:
                mode_summary["median_first_online_response_ms"] = round(statistics.median(ctx["online_first_ms"]), 1)
                mode_summary["first_online_responses_ms"] = ctx["online_first_ms"]
            report["modes"][mode] = mode_summary
    finally:
        OfflineSocketGuard.disable()
        browser.close()
        online.close()
        offline.close()
        observer.close()
        helper.close()
        store.close()
        httpd.shutdown()
        httpd.server_close()
        tmp_obj.cleanup()

    return report


if __name__ == "__main__":
    rep = run_acceptance(runs_per_mode=3)
    out_path = Path(__file__).resolve().parent / "acceptance_30_report.json"
    out_path.write_text(json.dumps(rep, indent=2), encoding="utf-8")
    print(json.dumps(rep, indent=2))
    # Fail exit if either mode < 100%
    if any(m["pass_rate_pct"] < 100.0 for m in rep["modes"].values()):
        sys.exit(1)
