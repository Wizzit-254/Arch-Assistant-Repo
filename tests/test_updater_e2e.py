"""End-to-end mock-HTTP-server test suite for backend/updater.exe.

Tests all 3 mandatory ConstructEd / Phase 3 scenarios against a real local HTTP server
with a real compiled Windows PE mock installer (.exe) and real self-relocation from
INSIDE the target installation folder:
  Test 1: No change on server -> reports up-to-date, touches nothing.
  Test 2a: Replace Arch installer only -> detects Arch only, self-relocates from
           <arch_dir>\\backend\\updater.exe to %TEMP%, cleanly replaces old binaries
           without Access Denied, preserves user data (Config.json, chats.json,
           custom skills, local .gguf model), and updates state file.
  Test 2b: Replace Nue installer only -> detects Nue only, self-relocates from
           <nue_dir>\\backend\\updater.exe to %TEMP%, cleanly replaces old binaries
           without Access Denied, preserves Nue memory/models, and updates state file.
  Test 3: Corrupt/failed download (bad PE header + SHA-256 mismatch) -> aborts safely,
          old install untouched.
"""

from __future__ import annotations

import hashlib
import http.server
import json
import os
import shutil
import socketserver
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path


REPO_ROOT = Path(__file__).resolve().parent.parent
UPDATER_BIN = REPO_ROOT / "backend" / "updater.exe"


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def build_mock_installer_exe(out_exe: Path, app_kind: str, version_marker: str) -> None:
    """Compile a tiny real Windows PE executable that mimics Inno Setup's /DIR=... flag."""
    rs_src = out_exe.with_suffix(".rs")
    exe_rel = r"Arch\Arch.exe" if app_kind == "arch" else r"Nue\Nue.exe"
    code = f'''
use std::env;
use std::fs;
use std::path::PathBuf;

fn main() {{
    let mut target_dir: Option<PathBuf> = None;
    for arg in env::args().skip(1) {{
        if let Some(rest) = arg.strip_prefix("/DIR=") {{
            target_dir = Some(PathBuf::from(rest.trim_matches('"')));
        }}
    }}
    let dir = target_dir.expect("missing /DIR=");
    let exe_path = dir.join(r"{exe_rel}");
    if let Some(p) = exe_path.parent() {{
        fs::create_dir_all(p).unwrap();
    }}
    fs::write(&exe_path, b"MZ_MOCK_UPDATED_BINARY_{version_marker}").unwrap();
    fs::write(dir.join("INSTALLED_VERSION.txt"), "{version_marker}").unwrap();
}}
'''
    rs_src.write_text(code, encoding="utf-8")
    res = subprocess.run(
        ["rustc", "-O", str(rs_src), "-o", str(out_exe)],
        capture_output=True,
        text=True,
    )
    if res.returncode != 0:
        raise RuntimeError(f"rustc failed building mock installer: {res.stderr}")


class MockReleaseState:
    def __init__(self) -> None:
        self.files: dict[str, dict] = {}
        self.manifest: dict | None = None

    def set_file(self, name: str, data: bytes, etag: str, last_modified: str) -> None:
        self.files[name] = {
            "data": data,
            "etag": etag,
            "last_modified": last_modified,
        }


def make_handler(state: MockReleaseState):
    class Handler(http.server.BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, fmt, *args):
            pass

        def _send_single(
            self,
            status: int,
            reason: str,
            headers: list[tuple[str, str]],
            body: bytes = b"",
        ) -> None:
            # Coalesce status + headers + body into ONE sendall() so loopback
            # responses never stall on Windows 11 Build 26300 (BBR2 + loopbacklargemtu).
            lines = [f"HTTP/1.1 {status} {reason}"]
            for k, v in headers:
                lines.append(f"{k}: {v}")
            lines.append("Connection: close")
            head = ("\r\n".join(lines) + "\r\n\r\n").encode("ascii")
            self.connection.sendall(head + body)
            self.close_connection = True

        def _serve(self, send_body: bool):
            path = self.path.split("?", 1)[0]
            if path == "/downloads/updates.json":
                if state.manifest is None:
                    self._send_single(404, "Not Found", [("Content-Length", "0")])
                    return
                body = json.dumps(state.manifest).encode("utf-8")
                self._send_single(
                    200,
                    "OK",
                    [
                        ("Content-Type", "application/json"),
                        ("Content-Length", str(len(body))),
                    ],
                    body if send_body else b"",
                )
                return

            if path.startswith("/downloads/"):
                fname = path[len("/downloads/"):]
                entry = state.files.get(fname)
                if not entry:
                    self._send_single(404, "Not Found", [("Content-Length", "0")])
                    return
                data: bytes = entry["data"]
                rng = self.headers.get("Range")
                if send_body and rng and rng.startswith("bytes="):
                    start_str = rng[len("bytes="):].split("-", 1)[0]
                    start = int(start_str) if start_str.isdigit() else 0
                    part = data[start:]
                    self._send_single(
                        206,
                        "Partial Content",
                        [
                            ("Content-Range", f"bytes {start}-{len(data)-1}/{len(data)}"),
                            ("Content-Length", str(len(part))),
                            ("ETag", entry["etag"]),
                            ("Last-Modified", entry["last_modified"]),
                        ],
                        part,
                    )
                    return

                self._send_single(
                    200,
                    "OK",
                    [
                        ("Content-Type", "application/octet-stream"),
                        ("Content-Length", str(len(data))),
                        ("ETag", entry["etag"]),
                        ("Last-Modified", entry["last_modified"]),
                    ],
                    data if send_body else b"",
                )
                return

            self._send_single(404, "Not Found", [("Content-Length", "0")])

        def do_HEAD(self):
            self._serve(send_body=False)

        def do_GET(self):
            self._serve(send_body=True)

    return Handler


def wait_for_file_content(path: Path, expected: str, timeout_s: float = 20.0) -> None:
    deadline = time.time() + timeout_s
    while time.time() < deadline:
        if path.is_file():
            try:
                if path.read_text(encoding="utf-8").strip() == expected:
                    return
            except OSError:
                pass
        time.sleep(0.2)
    actual = path.read_text(encoding="utf-8").strip() if path.is_file() else "<missing>"
    raise AssertionError(f"Timed out waiting for {path} == {expected!r}, got {actual!r}")


def main() -> int:
    if not UPDATER_BIN.is_file():
        print(f"ERROR: {UPDATER_BIN} not found. Build nue_updater first.", file=sys.stderr)
        return 1

    tmp = Path(tempfile.mkdtemp(prefix="arch_nue_updater_e2e_"))
    server = None
    try:
        # Build real Windows PE mock installers for v1 and v2
        arch_v1 = tmp / "arch_v1.exe"
        arch_v2 = tmp / "arch_v2.exe"
        nue_v1 = tmp / "nue_v1.exe"
        nue_v2 = tmp / "nue_v2.exe"
        build_mock_installer_exe(arch_v1, "arch", "3.5.0-v1")
        build_mock_installer_exe(arch_v2, "arch", "3.6.0-v2")
        build_mock_installer_exe(nue_v1, "nue", "3.5.0-v1")
        build_mock_installer_exe(nue_v2, "nue", "3.6.0-v2")

        mock_state = MockReleaseState()
        mock_state.set_file("ArchAssistantSetup-x64.exe", arch_v1.read_bytes(), '"arch-v1"', "Fri, 26 Dec 2026 10:00:00 GMT")
        mock_state.set_file("NueSetup-x64.exe", nue_v1.read_bytes(), '"nue-v1"', "Fri, 26 Dec 2026 10:00:00 GMT")

        httpd = socketserver.TCPServer(("127.0.0.1", 0), make_handler(mock_state))
        server = httpd
        port = httpd.server_address[1]
        threading.Thread(target=httpd.serve_forever, daemon=True).start()
        base_url = f"http://127.0.0.1:{port}/downloads"

        state_dir = tmp / "state"
        state_dir.mkdir()
        arch_dir = tmp / "install_arch"
        nue_dir = tmp / "install_nue"

        # Seed existing Arch install (including updater.exe INSIDE install_dir + user data!)
        (arch_dir / "Arch").mkdir(parents=True)
        (arch_dir / "backend").mkdir(parents=True)
        (arch_dir / "skills").mkdir(parents=True)
        (arch_dir / "Nue" / "runtime" / "models" / "llm").mkdir(parents=True)
        (arch_dir / "Arch" / "Arch.exe").write_bytes(b"MZ_OLD_ARCH_V1")
        (arch_dir / "INSTALLED_VERSION.txt").write_text("3.5.0-v1", encoding="utf-8")
        (arch_dir / "Config.json").write_text('{"profile":{"nickname":"StudentA"}}', encoding="utf-8")
        (arch_dir / "Arch" / "chats.json").write_text('[{"id":"c1","title":"Physics Lab"}]', encoding="utf-8")
        (arch_dir / "skills" / "installed.json").write_text('{"skills":[{"id":"custom-study"}]}', encoding="utf-8")
        (arch_dir / "Nue" / "runtime" / "models" / "llm" / "Canto-Fennec-1.7B.gguf").write_bytes(b"GGUF_PRESERVED_WEIGHTS")
        shutil.copy2(UPDATER_BIN, arch_dir / "backend" / "updater.exe")

        # Seed existing Nue install (including updater.exe INSIDE install_dir + user data!)
        (nue_dir / "Nue" / "memory").mkdir(parents=True)
        (nue_dir / "backend").mkdir(parents=True)
        (nue_dir / "Nue" / "runtime" / "models" / "llm").mkdir(parents=True)
        (nue_dir / "Nue" / "Nue.exe").write_bytes(b"MZ_OLD_NUE_V1")
        (nue_dir / "INSTALLED_VERSION.txt").write_text("3.5.0-v1", encoding="utf-8")
        (nue_dir / "Nue" / "memory" / "routines.json").write_text('{"routines":["study-timer"]}', encoding="utf-8")
        (nue_dir / "Nue" / "runtime" / "models" / "llm" / "Nue-Vision-0.8B.gguf").write_bytes(b"GGUF_NUE_PRESERVED")
        shutil.copy2(UPDATER_BIN, nue_dir / "backend" / "updater.exe")

        # Seed local state files matching v1 (HEAD fallback — no manifest yet)
        (state_dir / "arch_update_state.json").write_text(json.dumps({
            "app": "arch",
            "url": f"{base_url}/ArchAssistantSetup-x64.exe",
            "etag": '"arch-v1"',
            "last_modified": "Fri, 26 Dec 2026 10:00:00 GMT",
            "content_length": arch_v1.stat().st_size,
            "sha256": sha256_file(arch_v1),
            "updated_at_epoch": 1700000000,
        }), encoding="utf-8")
        (state_dir / "nue_update_state.json").write_text(json.dumps({
            "app": "nue",
            "url": f"{base_url}/NueSetup-x64.exe",
            "etag": '"nue-v1"',
            "last_modified": "Fri, 26 Dec 2026 10:00:00 GMT",
            "content_length": nue_v1.stat().st_size,
            "sha256": sha256_file(nue_v1),
            "updated_at_epoch": 1700000000,
        }), encoding="utf-8")

        # =====================================================================
        # TEST 1: No change on server -> reports up-to-date, touches nothing
        # =====================================================================
        r1 = subprocess.run(
            [
                str(arch_dir / "backend" / "updater.exe"),
                "--check", "--app", "all", "--silent",
                "--base-url", base_url,
                "--state-dir", str(state_dir),
            ],
            capture_output=True, text=True,
        )
        assert r1.returncode == 0, f"Test 1 expected exit 0, got {r1.returncode}: {r1.stdout} {r1.stderr}"
        j1 = json.loads(r1.stdout)
        assert j1["updates_available"] is False, f"Test 1 expected updates_available=False: {j1}"
        assert (arch_dir / "INSTALLED_VERSION.txt").read_text(encoding="utf-8") == "3.5.0-v1"
        assert (nue_dir / "INSTALLED_VERSION.txt").read_text(encoding="utf-8") == "3.5.0-v1"
        print("PASS Test 1: No server change -> up-to-date, untouched.")

        # =====================================================================
        # TEST 2a: Replace Arch installer ONLY (HEAD fallback, no manifest!)
        #          Run updater.exe from INSIDE arch_dir\backend\updater.exe
        # =====================================================================
        mock_state.set_file("ArchAssistantSetup-x64.exe", arch_v2.read_bytes(), '"arch-v2"', "Sat, 27 Dec 2026 12:00:00 GMT")

        # First verify --check detects ONLY Arch (Nue stays up-to-date!)
        r2_chk = subprocess.run(
            [
                str(arch_dir / "backend" / "updater.exe"),
                "--check", "--app", "all", "--silent",
                "--base-url", base_url,
                "--state-dir", str(state_dir),
            ],
            capture_output=True, text=True,
        )
        assert r2_chk.returncode == 10, f"Test 2a --check expected exit 10, got {r2_chk.returncode}"
        j2_chk = json.loads(r2_chk.stdout)
        by_app = {item["app"]: item["update_available"] for item in j2_chk["apps"]}
        assert by_app == {"arch": True, "nue": False}, f"Expected only arch=True, got {by_app}"

        # Run updater FROM INSIDE arch_dir\backend\updater.exe to prove %TEMP% self-relocation!
        r2a = subprocess.run(
            [
                str(arch_dir / "backend" / "updater.exe"),
                "--app", "arch", "--silent", "--no-relaunch",
                "--base-url", base_url,
                "--install-dir", str(arch_dir),
                "--state-dir", str(state_dir),
            ],
            capture_output=True, text=True,
        )
        assert r2a.returncode == 0, f"Test 2a updater spawn failed ({r2a.returncode}): {r2a.stdout} {r2a.stderr}"
        # Wait for relocated %TEMP%\arch_nue_updater_worker.exe to finish replacing arch_dir
        wait_for_file_content(arch_dir / "INSTALLED_VERSION.txt", "3.6.0-v2")
        # Wait briefly for state file update
        time.sleep(0.5)
        assert (arch_dir / "Arch" / "Arch.exe").read_bytes() == b"MZ_MOCK_UPDATED_BINARY_3.6.0-v2"
        # Verify ALL user data & local weights preserved!
        assert json.loads((arch_dir / "Config.json").read_text(encoding="utf-8"))["profile"]["nickname"] == "StudentA"
        assert "Physics Lab" in (arch_dir / "Arch" / "chats.json").read_text(encoding="utf-8")
        assert "custom-study" in (arch_dir / "skills" / "installed.json").read_text(encoding="utf-8")
        assert (arch_dir / "Nue" / "runtime" / "models" / "llm" / "Canto-Fennec-1.7B.gguf").read_bytes() == b"GGUF_PRESERVED_WEIGHTS"
        # Verify update_state.json updated
        arch_state_after = json.loads((state_dir / "arch_update_state.json").read_text(encoding="utf-8"))
        assert arch_state_after["etag"] == '"arch-v2"'
        assert arch_state_after["sha256"] == sha256_file(arch_v2)
        # Verify Nue was untouched
        assert (nue_dir / "INSTALLED_VERSION.txt").read_text(encoding="utf-8") == "3.5.0-v1"
        print("PASS Test 2a: Arch-only HEAD update -> self-relocated to %TEMP%, zero Access Denied, user data & models preserved, state updated.")

        # =====================================================================
        # TEST 2b: Replace Nue installer ONLY (with updates.json manifest + SHA-256)
        #          Run updater.exe from INSIDE nue_dir\backend\updater.exe
        # =====================================================================
        mock_state.set_file("NueSetup-x64.exe", nue_v2.read_bytes(), '"nue-v2"', "Sat, 27 Dec 2026 14:00:00 GMT")
        mock_state.manifest = {
            "apps": {
                "arch": {
                    "version": "3.6.0",
                    "url": f"{base_url}/ArchAssistantSetup-x64.exe",
                    "sha256": sha256_file(arch_v2),
                },
                "nue": {
                    "version": "3.6.0",
                    "url": f"{base_url}/NueSetup-x64.exe",
                    "sha256": sha256_file(nue_v2),
                },
            }
        }
        r2b = subprocess.run(
            [
                str(nue_dir / "backend" / "updater.exe"),
                "--app", "nue", "--silent", "--no-relaunch",
                "--base-url", base_url,
                "--install-dir", str(nue_dir),
                "--state-dir", str(state_dir),
            ],
            capture_output=True, text=True,
        )
        assert r2b.returncode == 0, f"Test 2b updater spawn failed ({r2b.returncode}): {r2b.stdout} {r2b.stderr}"
        wait_for_file_content(nue_dir / "INSTALLED_VERSION.txt", "3.6.0-v2")
        time.sleep(0.5)
        assert (nue_dir / "Nue" / "Nue.exe").read_bytes() == b"MZ_MOCK_UPDATED_BINARY_3.6.0-v2"
        assert "study-timer" in (nue_dir / "Nue" / "memory" / "routines.json").read_text(encoding="utf-8")
        assert (nue_dir / "Nue" / "runtime" / "models" / "llm" / "Nue-Vision-0.8B.gguf").read_bytes() == b"GGUF_NUE_PRESERVED"
        nue_state_after = json.loads((state_dir / "nue_update_state.json").read_text(encoding="utf-8"))
        assert nue_state_after["etag"] == '"nue-v2"'
        assert nue_state_after["sha256"] == sha256_file(nue_v2)
        print("PASS Test 2b: Nue-only manifest+SHA update -> self-relocated to %TEMP%, zero Access Denied, user data & models preserved, state updated.")

        # =====================================================================
        # TEST 3: Corrupt/failed download -> aborts safely, old install untouched
        # =====================================================================
        # 3a) Invalid non-PE payload (no MZ header)
        corrupt_bytes = b"NOT_A_WINDOWS_PE_EXECUTABLE_HTML_ERROR_PAGE" * 10
        mock_state.set_file("ArchAssistantSetup-x64.exe", corrupt_bytes, '"arch-v3-corrupt"', "Sun, 28 Dec 2026 09:00:00 GMT")
        mock_state.manifest = None
        r3a = subprocess.run(
            [
                str(UPDATER_BIN),
                "--app", "arch", "--silent", "--no-relaunch",
                "--base-url", base_url,
                "--install-dir", str(arch_dir),
                "--state-dir", str(state_dir),
            ],
            capture_output=True, text=True,
        )
        assert r3a.returncode != 0, "Test 3a should have rejected non-PE download"
        assert "invalid Windows PE header" in r3a.stderr, f"Unexpected stderr: {r3a.stderr}"
        assert (arch_dir / "INSTALLED_VERSION.txt").read_text(encoding="utf-8") == "3.6.0-v2"
        assert (arch_dir / "Arch" / "Arch.exe").read_bytes() == b"MZ_MOCK_UPDATED_BINARY_3.6.0-v2"

        # 3b) Valid PE header but SHA-256 mismatch in manifest
        mock_state.set_file("ArchAssistantSetup-x64.exe", arch_v1.read_bytes(), '"arch-v3-badsha"', "Sun, 28 Dec 2026 10:00:00 GMT")
        mock_state.manifest = {
            "apps": {
                "arch": {
                    "version": "3.7.0",
                    "url": f"{base_url}/ArchAssistantSetup-x64.exe",
                    "sha256": "0" * 64,
                }
            }
        }
        r3b = subprocess.run(
            [
                str(UPDATER_BIN),
                "--app", "arch", "--silent", "--no-relaunch",
                "--base-url", base_url,
                "--install-dir", str(arch_dir),
                "--state-dir", str(state_dir),
            ],
            capture_output=True, text=True,
        )
        assert r3b.returncode != 0, "Test 3b should have rejected SHA-256 mismatch"
        assert "SHA-256 mismatch" in r3b.stderr, f"Unexpected stderr: {r3b.stderr}"
        assert (arch_dir / "INSTALLED_VERSION.txt").read_text(encoding="utf-8") == "3.6.0-v2"
        print("PASS Test 3: Corrupt PE & SHA-256 mismatch aborted safely; old install 100% untouched.")

        print("\nALL UPDATER E2E TESTS PASSED (Tests 1, 2a, 2b, 3a, 3b).")
        return 0
    finally:
        if server:
            server.shutdown()
            server.server_close()
        shutil.rmtree(tmp, ignore_errors=True)


if __name__ == "__main__":
    raise SystemExit(main())
