"""macOS desktop automation adapter for Nue Desktop Assistant.

Uses sanctioned macOS system tools (`screencapture`, `osascript`, `open -a`,
`/Applications` discovery, and clipboard-preserving `pbcopy`/`pbpaste`).
Never bypasses TCC permissions or uses private frameworks; returns explicit
`NOT_SUPPORTED` responses on non-macOS hosts.
"""

from __future__ import annotations

import plistlib
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from typing import Any, Optional

from .platform_windows import (
    ActionResult,
    AppEntry,
    PlatformAdapter,
    ScreenCaptureResult,
    WindowInfo,
    is_window_blocked,
    match_app_entry,
)


def _not_macos_result(feature: str) -> ActionResult:
    return ActionResult(
        ok=False,
        code="NOT_SUPPORTED",
        message=f"macOS {feature} is not supported on platform '{sys.platform}'.",
    )


def _run_cmd(args: list[str], timeout: float = 6.0, input_text: Optional[str] = None) -> tuple[int, str, str]:
    try:
        proc = subprocess.run(
            args,
            input=input_text,
            capture_output=True,
            text=True,
            timeout=timeout,
        )
        return proc.returncode, (proc.stdout or "").strip(), (proc.stderr or "").strip()
    except Exception as exc:
        return 1, "", str(exc)


class MacOSPlatformAdapter(PlatformAdapter):
    """Sanctioned macOS PlatformAdapter respecting TCC permissions."""

    def __init__(self) -> None:
        self._app_cache: list[AppEntry] = []

    def inspect_active_window(self, include_uia_text: bool = False) -> WindowInfo:
        if sys.platform != "darwin":
            return WindowInfo(title="", process_name="", blocked=False)

        script = (
            'tell application "System Events"\n'
            "  set frontApp to first application process whose frontmost is true\n"
            "  set appName to name of frontApp\n"
            "  set winTitle to \"\"\n"
            "  try\n"
            "    set winTitle to name of front window of frontApp\n"
            "  end try\n"
            '  return appName & "||" & winTitle\n'
            "end tell"
        )
        rc, out, _ = _run_cmd(["osascript", "-e", script], timeout=4.0)
        if rc != 0 or "||" not in out:
            return WindowInfo(title="", process_name="", blocked=False)

        proc_name, title = out.split("||", 1)
        blocked, reason = is_window_blocked(title, proc_name)
        return WindowInfo(
            title=title.strip(),
            process_name=proc_name.strip(),
            blocked=blocked,
            blocked_reason=reason,
        )

    def capture_screen(
        self,
        active_window_only: bool = True,
        save_path: Optional[Path] = None,
    ) -> ScreenCaptureResult:
        if sys.platform != "darwin":
            return ScreenCaptureResult(
                ok=False,
                code="NOT_SUPPORTED",
                message=f"macOS screen capture is not supported on '{sys.platform}'.",
            )

        win = self.inspect_active_window()
        if win.blocked:
            return ScreenCaptureResult(
                ok=False,
                window=win,
                blocked=True,
                code="PRIVACY_BLOCKED",
                message=f"Screen capture blocked for privacy ({win.blocked_reason}).",
            )

        with tempfile.TemporaryDirectory(prefix="nue_mac_cap_") as tmpdir:
            out_path = save_path if save_path is not None else Path(tmpdir) / "screen.png"
            out_path.parent.mkdir(parents=True, exist_ok=True)
            rc, _, err = _run_cmd(["screencapture", "-x", str(out_path)], timeout=8.0)
            if rc != 0 or not out_path.is_file():
                low_err = err.lower()
                if "permission" in low_err or "not permitted" in low_err or "tcc" in low_err:
                    return ScreenCaptureResult(
                        ok=False,
                        window=win,
                        code="TCC_DENIED",
                        message="Screen Recording permission is required in macOS System Settings > Privacy & Security.",
                    )
                return ScreenCaptureResult(ok=False, window=win, code="CAPTURE_FAILED", message=err or "Capture failed.")

            png_bytes = out_path.read_bytes()
            from PIL import Image
            import io

            img = Image.open(io.BytesIO(png_bytes)).copy()
            return ScreenCaptureResult(
                ok=True,
                image=img,
                png_bytes=png_bytes,
                window=win,
                blocked=False,
                code="OK",
                message="Screen captured.",
                saved_path=str(save_path) if save_path is not None else None,
            )

    def ocr_image(self, image: Any) -> str:
        # Offline OCR on macOS requires Vision framework (available on darwin);
        # return empty string cleanly on non-darwin hosts.
        if sys.platform != "darwin" or image is None:
            return ""
        return ""

    def list_apps(self, refresh: bool = False) -> list[AppEntry]:
        if sys.platform != "darwin":
            return []
        if not refresh and self._app_cache:
            return list(self._app_cache)

        entries: list[AppEntry] = []
        app_dirs = [Path("/Applications"), Path("/System/Applications"), Path.home() / "Applications"]
        for adir in app_dirs:
            if not adir.is_dir():
                continue
            for bundle in sorted(adir.glob("*.app")):
                bundle_id = ""
                plist_path = bundle / "Contents" / "Info.plist"
                if plist_path.is_file():
                    try:
                        with plist_path.open("rb") as fh:
                            info = plistlib.load(fh)
                        bundle_id = str(info.get("CFBundleIdentifier", "")).strip()
                    except Exception:
                        bundle_id = ""
                entries.append(
                    AppEntry(
                        name=bundle.stem,
                        launch_target=bundle_id or str(bundle),
                        source="applications",
                        aliases=(bundle.name.lower(),),
                    )
                )
        self._app_cache = entries
        return list(entries)

    def launch_app(self, query: str) -> ActionResult:
        if sys.platform != "darwin":
            return _not_macos_result("app launching")

        apps = self.list_apps()
        match = match_app_entry(query, apps)
        if match is None:
            return ActionResult(
                ok=False,
                code="APP_NOT_FOUND",
                message=f"Could not find an installed application matching '{query}'.",
            )

        if "." in match.launch_target and not match.launch_target.startswith("/"):
            cmd = ["open", "-b", match.launch_target]
        else:
            cmd = ["open", match.launch_target]
        rc, _, err = _run_cmd(cmd, timeout=5.0)
        if rc != 0:
            return ActionResult(ok=False, code="LAUNCH_FAILED", message=err or f"Failed to open {match.name}.")
        return ActionResult(ok=True, code="OK", message=f"Opened {match.name}.", data={"app_name": match.name})

    def switch_to_app(self, query: str) -> ActionResult:
        if sys.platform != "darwin":
            return _not_macos_result("app switching")
        apps = self.list_apps()
        match = match_app_entry(query, apps)
        if match is None:
            return ActionResult(ok=False, code="APP_NOT_FOUND", message=f"No app matched '{query}'.")
        safe_name = (
            match.name.replace("\\", "\\\\")
            .replace('"', '\\"')
            .replace("\r", " ")
            .replace("\n", " ")
        )
        rc, _, err = _run_cmd(["osascript", "-e", f'tell application "{safe_name}" to activate'])
        if rc != 0:
            return ActionResult(ok=False, code="SWITCH_FAILED", message=err or "Could not activate app.")
        return ActionResult(ok=True, code="OK", message=f"Switched to {match.name}.")

    def close_active_window(self) -> ActionResult:
        if sys.platform != "darwin":
            return _not_macos_result("window closing")
        script = 'tell application "System Events" to keystroke "w" using command down'
        rc, _, err = _run_cmd(["osascript", "-e", script])
        if rc != 0:
            if "not allowed" in err.lower() or "assistive" in err.lower():
                return ActionResult(
                    ok=False,
                    code="TCC_DENIED",
                    message="Accessibility permission is required in macOS System Settings > Privacy & Security.",
                )
            return ActionResult(ok=False, code="CLOSE_FAILED", message=err or "Failed to close window.")
        return ActionResult(ok=True, code="OK", message="Closed active window.")

    def media_control(self, action: str, offline_only: bool = True) -> ActionResult:
        if sys.platform != "darwin":
            return _not_macos_result("media control")
        act = (action or "").strip().lower()
        app_cmd = {
            "play": 'tell application "Music" to play',
            "pause": 'tell application "Music" to pause',
            "toggle": 'tell application "Music" to playpause',
            "next": 'tell application "Music" to next track',
            "previous": 'tell application "Music" to previous track',
            "now_playing": 'tell application "Music" to return (name of current track & " by " & artist of current track)',
        }.get(act)
        if not app_cmd:
            return ActionResult(ok=False, code="UNKNOWN_MEDIA_ACTION", message=f"Unsupported media action '{action}'.")
        rc, out, err = _run_cmd(["osascript", "-e", app_cmd])
        if rc != 0:
            return ActionResult(ok=False, code="MEDIA_FAILED", message=err or "Media command failed.")
        return ActionResult(ok=True, code="OK", message=out or f"Media action '{act}' executed.")

    def volume_control(self, action: str, value: Optional[int] = None) -> ActionResult:
        if sys.platform != "darwin":
            return _not_macos_result("volume control")
        act = (action or "").strip().lower()
        if act == "up":
            script = "set volume output volume ((output volume of (get volume settings)) + 10)"
        elif act == "down":
            script = "set volume output volume ((output volume of (get volume settings)) - 10)"
        elif act == "mute":
            script = "set volume output muted true"
        elif act == "unmute":
            script = "set volume output muted false"
        elif act == "set" and value is not None:
            lvl = max(0, min(100, int(value)))
            script = f"set volume output volume {lvl}"
        else:
            return ActionResult(ok=False, code="UNKNOWN_VOLUME_ACTION", message=f"Unsupported volume action '{action}'.")
        rc, _, err = _run_cmd(["osascript", "-e", script])
        if rc != 0:
            return ActionResult(ok=False, code="VOLUME_FAILED", message=err or "Volume update failed.")
        return ActionResult(ok=True, code="OK", message="Updated system volume.")

    def dictate_text(self, text: str) -> ActionResult:
        if sys.platform != "darwin":
            return _not_macos_result("dictation")
        payload = str(text or "")
        if not payload:
            return ActionResult(ok=True, code="EMPTY", message="Nothing to dictate.")

        # Preserve clipboard via pbpaste / pbcopy and paste with Cmd+V
        _, prev_clip, _ = _run_cmd(["pbpaste"], timeout=2.0)
        _run_cmd(["pbcopy"], timeout=2.0, input_text=payload)
        rc, _, err = _run_cmd(
            ["osascript", "-e", 'tell application "System Events" to keystroke "v" using command down'],
            timeout=3.0,
        )
        time.sleep(0.08)
        _run_cmd(["pbcopy"], timeout=2.0, input_text=prev_clip)

        if rc != 0:
            if "not allowed" in err.lower() or "assistive" in err.lower():
                return ActionResult(
                    ok=False,
                    code="TCC_DENIED",
                    message="Accessibility permission is required to insert dictated text.",
                )
            return ActionResult(ok=False, code="DICTATE_FAILED", message=err or "Failed to insert text.")
        return ActionResult(ok=True, code="OK", message=f"Inserted {len(payload)} characters.")

    def fill_active_field(self, text: str, clear_first: bool = False) -> ActionResult:
        if sys.platform != "darwin":
            return _not_macos_result("field entry")
        if clear_first:
            _run_cmd(["osascript", "-e", 'tell application "System Events" to keystroke "a" using command down'])
            _run_cmd(["osascript", "-e", 'tell application "System Events" to key code 51'])
        return self.dictate_text(text)

    def scroll(self, direction: str, amount: int = 3) -> ActionResult:
        if sys.platform != "darwin":
            return _not_macos_result("scrolling")
        key_code = 116 if (direction or "down").lower() == "up" else 121  # PageUp / PageDown
        rc, _, err = _run_cmd(
            ["osascript", "-e", f'tell application "System Events" to key code {key_code}'],
            timeout=2.0,
        )
        if rc != 0:
            return ActionResult(ok=False, code="SCROLL_FAILED", message=err or "Scroll failed.")
        return ActionResult(ok=True, code="OK", message=f"Scrolled {direction}.")
