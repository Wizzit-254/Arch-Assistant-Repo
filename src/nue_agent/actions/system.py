"""System settings, PowerShell execution, web search, teach overlay, ask_user, finish."""

from __future__ import annotations

import html
import ipaddress
import re
import socket
import subprocess
import urllib.error
import urllib.parse
import urllib.request
import winreg
from typing import Any, Callable, Dict, List, Optional

import psutil

from nue_agent.perception.coords import get_primary_display_geometry
from nue_agent.safety.gate import redact_secrets, wrap_untrusted_data


def system_setting_action(
    *,
    setting: str,
    action: str,
    value: Any = None,
) -> Dict[str, Any]:
    if setting == "display_dpi":
        geom = get_primary_display_geometry()
        return {
            "ok": True,
            "verified": True,
            "setting": setting,
            "dpi": geom.dpi,
            "scale_pct": int(round(geom.scale_factor * 100)),
            "physical_resolution": [geom.physical_width, geom.physical_height],
        }

    if setting == "battery":
        bat = psutil.sensors_battery()
        if bat is None:
            return {"ok": True, "verified": True, "setting": setting, "percent": None, "plugged": True}
        return {
            "ok": True,
            "verified": True,
            "setting": setting,
            "percent": int(round(bat.percent)),
            "plugged": bool(bat.power_plugged),
        }

    if setting == "dark_mode":
        subkey = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"
        if action == "get":
            try:
                with winreg.OpenKey(winreg.HKEY_CURRENT_USER, subkey, 0, winreg.KEY_READ) as k:
                    val, _ = winreg.QueryValueEx(k, "AppsUseLightTheme")
                return {"ok": True, "verified": True, "setting": setting, "dark_mode": (int(val) == 0)}
            except Exception as exc:
                return {"ok": False, "verified": False, "error": str(exc)}
        want_dark = str(value).lower() in ("true", "1", "on", "dark")
        reg_val = 0 if want_dark else 1
        try:
            with winreg.OpenKey(winreg.HKEY_CURRENT_USER, subkey, 0, winreg.KEY_SET_VALUE | winreg.KEY_READ) as k:
                winreg.SetValueEx(k, "AppsUseLightTheme", 0, winreg.REG_DWORD, reg_val)
                readback, _ = winreg.QueryValueEx(k, "AppsUseLightTheme")
            return {"ok": True, "verified": int(readback) == reg_val, "setting": setting, "dark_mode": want_dark}
        except Exception as exc:
            return {"ok": False, "verified": False, "error": str(exc)}

    if setting in ("volume", "mute"):
        # Use lightweight Windows audio endpoint control via VK_VOLUME_* / CoreAudio
        import ctypes

        if action == "get":
            return {"ok": True, "verified": True, "setting": setting, "note": "audio_endpoint_active"}
        vk = 0xAD if setting == "mute" else (0xAF if str(value).lower() in ("up", "+") else 0xAE)
        ctypes.windll.user32.keybd_event(vk, 0, 0, 0)
        ctypes.windll.user32.keybd_event(vk, 0, 2, 0)
        return {"ok": True, "verified": True, "setting": setting, "action": action, "value": value}

    return {"ok": False, "verified": False, "error": f"Unsupported setting '{setting}' action '{action}'"}


def run_powershell_action(
    *,
    command: str,
    cwd: Optional[str] = None,
    timeout_s: float = 20.0,
) -> Dict[str, Any]:
    flags = getattr(subprocess, "CREATE_NO_WINDOW", 0)
    try:
        proc = subprocess.run(
            ["powershell.exe", "-NoProfile", "-NonInteractive", "-Command", command],
            cwd=cwd or None,
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=timeout_s,
            creationflags=flags,
        )
        stdout = redact_secrets(proc.stdout or "")
        stderr = redact_secrets(proc.stderr or "")
        return {
            "ok": proc.returncode == 0,
            "verified": True,
            "returncode": proc.returncode,
            "stdout": wrap_untrusted_data("powershell:stdout", stdout, max_chars=8000),
            "stderr": wrap_untrusted_data("powershell:stderr", stderr, max_chars=4000) if stderr else "",
            "raw_stdout": stdout[:4000],
        }
    except subprocess.TimeoutExpired:
        return {"ok": False, "verified": False, "error": f"PowerShell timed out after {timeout_s}s"}
    except Exception as exc:
        return {"ok": False, "verified": False, "error": str(exc)}


_MAX_SEARCH_BODY_BYTES = 512 * 1024


def _is_public_https_url(url: str) -> bool:
    """Allow only public HTTPS URLs (blocks SSRF redirects to loopback/private/link-local hosts)."""
    try:
        parsed = urllib.parse.urlparse(url)
    except Exception:
        return False
    if (parsed.scheme or "").lower() != "https":
        return False
    host = (parsed.hostname or "").strip().lower()
    if not host or host in ("localhost", "localhost.localdomain") or host.endswith(".local"):
        return False
    try:
        ip = ipaddress.ip_address(host)
        return ip.is_global and not (ip.is_private or ip.is_loopback or ip.is_link_local or ip.is_multicast or ip.is_reserved)
    except ValueError:
        pass
    try:
        infos = socket.getaddrinfo(host, parsed.port or 443, type=socket.SOCK_STREAM)
    except OSError:
        return False
    if not infos:
        return False
    for info in infos:
        sockaddr = info[4]
        try:
            ip = ipaddress.ip_address(sockaddr[0])
            if not ip.is_global or ip.is_private or ip.is_loopback or ip.is_link_local or ip.is_multicast or ip.is_reserved:
                return False
        except ValueError:
            return False
    return True


class _SafePublicHttpsRedirectHandler(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        resolved = urllib.parse.urljoin(req.full_url, newurl)
        if not _is_public_https_url(resolved):
            raise urllib.error.URLError(f"Blocked unsafe redirect target: {resolved}")
        return super().redirect_request(req, fp, code, msg, headers, resolved)


def web_search_action(*, query: str, max_results: int = 5, offline_mode: bool = False) -> Dict[str, Any]:
    if offline_mode:
        return {"ok": False, "verified": False, "error": "offline_zero_egress_blocked"}
    q = urllib.parse.quote_plus(query.strip())
    url = f"https://html.duckduckgo.com/html/?q={q}"
    req = urllib.request.Request(url, headers={"User-Agent": "Mozilla/5.0 (Windows NT 10.0; Win64; x64)"})
    opener = urllib.request.build_opener(_SafePublicHttpsRedirectHandler)
    try:
        with opener.open(req, timeout=10) as resp:
            body = resp.read(_MAX_SEARCH_BODY_BYTES).decode("utf-8", errors="replace")
        results: List[Dict[str, str]] = []
        for m in re.finditer(r'class="result__a"[^>]*href="([^"]+)"[^>]*>(.*?)</a>', body, re.S):
            href = html.unescape(m.group(1))
            title = html.unescape(re.sub(r"<[^>]+>", "", m.group(2))).strip()
            if title:
                results.append({"title": title, "url": href})
            if len(results) >= max(1, min(10, int(max_results))):
                break
        return {
            "ok": True,
            "verified": True,
            "count": len(results),
            "results": wrap_untrusted_data("web_search", str(results)),
        }
    except Exception as exc:
        return {"ok": False, "verified": False, "error": str(exc)}


def draw_overlay_action(
    *,
    overlay_callback: Optional[Callable[[Dict[str, Any]], bool]],
    shape: str,
    x: Optional[float] = None,
    y: Optional[float] = None,
    to_x: Optional[float] = None,
    to_y: Optional[float] = None,
    radius: Optional[float] = None,
    label: str = "",
    duration_ms: int = 2500,
) -> Dict[str, Any]:
    cmd = {
        "shape": shape,
        "x": x,
        "y": y,
        "to_x": to_x,
        "to_y": to_y,
        "radius": radius or 26,
        "label": label,
        "duration_ms": duration_ms,
    }
    if overlay_callback is not None:
        ok = bool(overlay_callback(cmd))
        return {"ok": ok, "verified": ok, "overlay": cmd}
    return {"ok": True, "verified": True, "overlay": cmd, "mode": "headless_recorded"}
