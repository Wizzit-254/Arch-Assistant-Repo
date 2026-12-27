"""Main entrypoint & `--self-test` verification harness for Nue Desktop Assistant."""

from __future__ import annotations

import argparse
import json
import os
import sys
import tempfile
import time
from pathlib import Path
from typing import Any, Optional

# Ensure CPUExecutionProvider is selected by default before any ONNX load
os.environ.setdefault("ONNX_PROVIDER", "CPUExecutionProvider")

from . import APP_NAME, APP_VERSION
from .audio_pipeline import BargeInGuard, analyze_frame, resample_to_16k
from .config import (
    NueDatabase,
    OfflineEgressError,
    SettingsStore,
    assert_egress_allowed,
    get_data_dir,
    resolve_runtime_paths,
)
from .desktop_agent import DesktopAgent, FastPathRouter, Tier3Gate, strip_markdown_asterisks
from .mcp_server import handle_jsonrpc_request, run_stdio_server
from .platform_windows import ActionResult, PlatformAdapter, ScreenCaptureResult, WindowInfo, is_window_blocked
from .productivity import apply_dictation_personalization, build_daily_briefing, parse_reminder_time, today_iso_date
from .stt_moonshine import clean_stutters_and_punctuate
from .stt_parakeet import ParakeetSTTEngine
from .tts_kokoro import KOKORO_SAMPLE_RATE, KOKORO_VOICES, KokoroTTSEngine


class _SelfTestMockPlatform(PlatformAdapter):
    """Non-intrusive mock platform for deterministic `--self-test` verification."""

    def __init__(self) -> None:
        self.dictated_texts: list[str] = []
        self.launched_apps: list[str] = []

    def inspect_active_window(self, include_uia_text: bool = False) -> WindowInfo:
        return WindowInfo(title="SelfTest Window", process_name="selftest.exe")

    def capture_screen(self, active_window_only: bool = True, save_path: Optional[Path] = None) -> ScreenCaptureResult:
        return ScreenCaptureResult(ok=True, message="mock")

    def ocr_image(self, image: Any) -> str:
        return ""

    def list_apps(self, refresh: bool = False):
        return []

    def launch_app(self, query: str) -> ActionResult:
        self.launched_apps.append(query)
        return ActionResult(ok=True, message=f"Launched {query}")

    def switch_to_app(self, query: str) -> ActionResult:
        return ActionResult(ok=True, message=f"Switched to {query}")

    def close_active_window(self) -> ActionResult:
        return ActionResult(ok=True, message="Closed")

    def media_control(self, action: str, offline_only: bool = True) -> ActionResult:
        return ActionResult(ok=True, message=f"Media {action}")

    def volume_control(self, action: str, value: Optional[int] = None) -> ActionResult:
        return ActionResult(ok=True, message=f"Volume {action}")

    def dictate_text(self, text: str) -> ActionResult:
        self.dictated_texts.append(text)
        return ActionResult(ok=True, message=f"Inserted {len(text)} characters.")

    def fill_active_field(self, text: str, clear_first: bool = False) -> ActionResult:
        return self.dictate_text(text)

    def scroll(self, direction: str, amount: int = 3) -> ActionResult:
        return ActionResult(ok=True, message=f"Scrolled {direction}")


def run_self_test() -> int:
    """Run non-interactive offline smoke verification for both source and frozen builds."""
    t0 = time.perf_counter()
    checks: dict[str, Any] = {}
    all_ok = True

    def _record(name: str, ok: bool, detail: Any) -> None:
        nonlocal all_ok
        checks[name] = {"ok": bool(ok), "detail": detail}
        if not ok:
            all_ok = False

    paths = resolve_runtime_paths()
    _record(
        "runtime_paths",
        (paths.parakeet_dir / "encoder-model.int8.onnx").is_file() and paths.kokoro_dir.is_dir() and paths.vision_model_path.is_file(),
        {
            "nue_dir": str(paths.nue_dir),
            "parakeet_exists": (paths.parakeet_dir / "encoder-model.int8.onnx").is_file(),
            "kokoro_exists": paths.kokoro_dir.is_dir(),
            "nue_vision_exists": paths.vision_model_path.is_file(),
            "nue_mmproj_exists": paths.vision_mmproj_path.is_file(),
            "nue_vision_exists": paths.nue_vision_exe.is_file(),
            "assets_exists": paths.assets_dir.is_dir(),
        },
    )

    with tempfile.TemporaryDirectory(prefix="nue_selftest_") as tmpdir:
        tmp_path = Path(tmpdir)
        store = SettingsStore(data_dir=tmp_path)
        db = NueDatabase(data_dir=tmp_path)
        try:
            sid = db.create_session("Self-Test Session")
            db.add_message(sid, "user", "hello nue")
            db.add_message(sid, "assistant", "hi there")
            msgs = db.get_messages(sid)
            _record(
                "db_and_settings",
                len(msgs) == 2 and store.settings.kokoro_voice == "af_heart" and store.settings.wake_word_enabled is False,
                {"messages": len(msgs), "default_voice": store.settings.kokoro_voice, "wake_default": store.settings.wake_word_enabled},
            )

            # Zero-egress offline gate
            egress_blocked = False
            try:
                assert_egress_allowed("https://api.openai.com/v1/chat/completions", offline_only=True)
            except OfflineEgressError:
                egress_blocked = True
            loopback_allowed = assert_egress_allowed("http://127.0.0.1:9332/api/chat", offline_only=True) == "http://127.0.0.1:9332/api/chat"
            _record(
                "zero_egress_gate",
                egress_blocked and loopback_allowed,
                {"external_blocked": egress_blocked, "loopback_allowed": loopback_allowed},
            )

            # Kokoro-82M 10 voices + synthesis
            tts = KokoroTTSEngine(paths=paths)
            available = tts.available_voice_ids()
            expected_ids = [v.voice_id for v in KOKORO_VOICES]
            samples, sr = tts.synthesize_to_array("Open Spotify and play music.", voice_id="af_heart", speed=1.0)
            tts_ok = (len(available) == 10 and available == expected_ids and sr == KOKORO_SAMPLE_RATE and samples.size > 4000)
            _record(
                "kokoro_10_voices",
                tts_ok,
                {"voices_verified": len(available), "sample_rate": sr, "samples": int(samples.size)},
            )

            # Parakeet TDT 0.6B v3 (E: backup STT) load + round-trip transcription of Kokoro waveform
            stt = ParakeetSTTEngine(paths=paths, custom_vocab=store.settings.custom_vocab)
            try:
                audio_16k = resample_to_16k(samples, sr)
                transcript = stt.transcribe_array(audio_16k, sample_rate=16000)
                stt_ok = ("spotify" in transcript.lower() and "music" in transcript.lower())
                _record(
                    "parakeet_tdt_v3",
                    stt_ok,
                    {"model_dir": str(stt.model_dir), "transcript": transcript},
                )
            finally:
                stt.close()

            # Command router + compound chains + strict Dictate-vs-Command separation
            router = FastPathRouter()
            r_open = router.route("Can you open up Spotify please?")
            r_chain = router.route_chain("Okay can you open my notepad and type is this the best AI of all time okay")
            mock_plat = _SelfTestMockPlatform()
            agent = DesktopAgent(settings_store=store, db=db, platform=mock_plat)
            dict_resp = agent.handle_utterance("open Chrome", dictate_mode=True, persist_chat=False)
            stutter_clean = clean_stutters_and_punctuate("uh can you can you open open up? Or spotify", is_final=True)
            plain_out = strip_markdown_asterisks("### Result\nUse **plain** English and *no* asterisks.")
            sep_ok = (
                r_open is not None
                and r_open.intent == "open_app"
                and r_open.args.get("query", "").lower() == "spotify"
                and len(r_chain) == 2
                and r_chain[0].intent == "open_app"
                and r_chain[1].intent == "dictate"
                and dict_resp.intent == "dictate_pure"
                and not dict_resp.command_executed
                and mock_plat.launched_apps == []
                and mock_plat.dictated_texts == ["open Chrome"]
                and stutter_clean.endswith("?")
                and "uh" not in stutter_clean.lower()
                and "**" not in plain_out
                and "*" not in plain_out
            )
            _record(
                "router_and_dictate_separation",
                sep_ok,
                {
                    "routed_intent": r_open.intent if r_open else None,
                    "chain_intents": [c.intent for c in r_chain],
                    "stutter_cleaned": stutter_clean,
                    "plain_english_ok": ("*" not in plain_out),
                    "dictate_launched_apps": mock_plat.launched_apps,
                },
            )

            # Privacy blocklist + Tier-3 >=3s confirmation gate
            p_blocked, p_reason = is_window_blocked("1Password — Vault", "1Password.exe")
            inc_blocked, _ = is_window_blocked("New Tab - Google Chrome (Incognito)", "chrome.exe")
            gate = Tier3Gate()
            req = gate.create_request("Submit form", target_window="Browser")
            early_ok, _ = gate.confirm(req, now=req.created_monotonic + 1.0)
            ready_ok, _ = gate.confirm(req, now=req.created_monotonic + 3.1)
            _record(
                "privacy_and_tier3_gate",
                p_blocked and inc_blocked and (not early_ok) and ready_ok,
                {"1password_blocked": p_blocked, "reason": p_reason, "early_rejected": not early_ok, "after_3s_accepted": ready_ok},
            )

            # Audio health & AEC barge-in guard quick check
            guard = BargeInGuard()
            guard.set_tts_active(True, reference_rms=0.05)
            allow_echo, barge_echo = guard.evaluate_frame(0.04)
            _record(
                "audio_aec_guard",
                (not allow_echo) and (not barge_echo),
                {"echo_suppressed": not allow_echo},
            )

            # Productivity, Memory, Routines, Dictation Personalization & MCP JSON-RPC check
            db.add_task("Ship Nue release")
            db.add_note("Nue-Vision-0.8B is pre-installed")
            h = db.track_habit("Coding", today_iso_date())
            rem_ts, rem_lbl = parse_reminder_time("in 10 minutes")
            if rem_ts is not None:
                db.add_reminder("Stretch", rem_ts)
            db.add_memory("User prefers dark mode")
            db.save_routine("start my day", ["open spotify", "open gmail"])
            db.set_dictionary_entry("new", "Nue")
            db.set_snippet("my sig", "Best regards, Nue User")
            repaired = apply_dictation_personalization("Meet at 5 make that 6 with new", db, mode="clean")
            snip_out = apply_dictation_personalization("insert my sig", db, mode="clean")
            briefing = build_daily_briefing(db, address_title="sir")
            mcp_init = handle_jsonrpc_request({"jsonrpc": "2.0", "id": 1, "method": "initialize"}, db, tmp_path)
            mcp_tools = handle_jsonrpc_request({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}, db, tmp_path)
            prod_ok = (
                len(db.list_tasks()) == 1
                and len(db.search_notes("Nue-Vision")) == 1
                and h["streak"] == 1
                and rem_ts is not None
                and "6" in repaired
                and "Nue" in repaired
                and snip_out == "Best regards, Nue User"
                and "open task" in briefing.lower()
                and mcp_init is not None
                and mcp_tools is not None
                and len(mcp_tools["result"]["tools"]) >= 8
            )
            _record(
                "productivity_and_mcp",
                prod_ok,
                {
                    "repaired": repaired,
                    "snippet": snip_out,
                    "reminder_label": rem_lbl,
                    "mcp_tool_count": len(mcp_tools["result"]["tools"]) if mcp_tools else 0,
                },
            )
        finally:
            db.close()

    report = {
        "app": APP_NAME,
        "version": APP_VERSION,
        "ok": all_ok,
        "elapsed_ms": round((time.perf_counter() - t0) * 1000.0, 1),
        "checks": checks,
    }
    print(json.dumps(report, indent=2))
    return 0 if all_ok else 1


def _acquire_single_instance_mutex() -> Any:
    """Prevent duplicate Nue.exe pill instances on Windows."""
    if sys.platform != "win32":
        return None
    try:
        import ctypes

        handle = ctypes.windll.kernel32.CreateMutexW(None, False, "Local\\NueDesktopAssistantSingleInstance")
        if ctypes.windll.kernel32.GetLastError() == 183:  # ERROR_ALREADY_EXISTS
            return False
        return handle
    except Exception:
        return None


def main(argv: Optional[list[str]] = None) -> int:
    parser = argparse.ArgumentParser(prog="nue", description=f"{APP_NAME} Desktop Assistant {APP_VERSION}")
    parser.add_argument("--self-test", action="store_true", help="Run offline self-test and emit JSON report.")
    parser.add_argument("--mcp", action="store_true", help="Run Nue JSON-RPC 2.0 stdio MCP server.")
    parser.add_argument("--offline-only", action="store_true", help="Force offline-only zero-egress mode on startup.")
    parser.add_argument("--data-dir", type=str, default=None, help="Override Nue isolated data directory.")
    # Accept and ignore any legacy shortcut flags (e.g. --tray, --bar) instead of exiting with code 2
    args, _unknown = parser.parse_known_args(argv)

    if args.self_test:
        return run_self_test()

    if args.mcp:
        return run_stdio_server()

    mutex = _acquire_single_instance_mutex()
    if mutex is False:
        return 0

    data_dir = get_data_dir(override=args.data_dir)
    log_dir = data_dir / "logs"
    log_dir.mkdir(parents=True, exist_ok=True)
    startup_log = log_dir / "nue_startup.log"
    crash_log = log_dir / "nue_crash.log"

    def _safe_excepthook(exc_type, exc_val, exc_tb) -> None:
        import traceback

        try:
            text = "".join(traceback.format_exception(exc_type, exc_val, exc_tb))
            crash_log.write_text(text, encoding="utf-8")
        except Exception:
            pass

    sys.excepthook = _safe_excepthook

    try:
        store = SettingsStore(data_dir=data_dir)
        if args.offline_only:
            store.update(offline_only=True)
        db = NueDatabase(data_dir=data_dir)

        from PySide6.QtWidgets import QApplication
        from .ui import NueWindow

        app = QApplication(sys.argv)
        app.setApplicationName(APP_NAME)
        app.setApplicationVersion(APP_VERSION)

        win = NueWindow(settings_store=store, db=db, paths=resolve_runtime_paths())
        win.show()
        win.raise_()
        win.activateWindow()
        return app.exec()
    except Exception:
        import traceback

        try:
            startup_log.write_text(traceback.format_exc(), encoding="utf-8")
        except Exception:
            pass
        raise


if __name__ == "__main__":
    raise SystemExit(main())
