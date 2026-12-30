#!/usr/bin/env python3
"""Local Wi-Fi LAN server for installing Arch & Nue iOS .ipa builds via SideStore / AltStore.

Security properties:
- Serves strictly an explicit allowlist of files (rewritten altstore-source.json, *.ipa, *.png icons).
- Rejects path traversal, symlinks, and unexpected HTTP methods.
- Supports `--self-test` for deterministic local verification on Windows without keeping a port open.
"""
from __future__ import annotations

import argparse
import datetime
import json
import pathlib
import socket
import sys
import threading
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Dict


def detect_lan_ip() -> str:
    """Best-effort detection of the active local LAN IPv4 address (no packets transmitted)."""
    sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    try:
        sock.connect(("192.0.2.1", 80))
        ip = sock.getsockname()[0]
        if ip and not ip.startswith("127."):
            return ip
    except OSError:
        pass
    finally:
        sock.close()
    return "127.0.0.1"


def build_lan_manifest(
    source_template: pathlib.Path,
    ipa_dir: pathlib.Path,
    base_url: str,
) -> bytes:
    """Rewrites altstore-source.json so every app points at the local LAN HTTP server with exact sizes."""
    doc = json.loads(source_template.read_text(encoding="utf-8"))
    doc["sourceURL"] = f"{base_url}/altstore-source.json"

    bundle_patterns = {
        "ke.co.archai.companion": ("ArchNueCompanion-*.ipa", "AppIcon.png"),
        "ke.co.archai.arch": ("Arch-iOS-*.ipa", "ArchAppIcon.png"),
        "ke.co.archai.nue": ("Nue-iOS-*.ipa", "NueAppIcon.png"),
    }
    today = datetime.date.today().isoformat()

    for app in doc.get("apps", []):
        bid = app.get("bundleIdentifier", "")
        if bid not in bundle_patterns:
            continue
        pattern, icon_name = bundle_patterns[bid]
        matches = sorted(ipa_dir.glob(pattern))
        app["iconURL"] = f"{base_url}/{icon_name}"
        if matches and app.get("versions"):
            ipa_file = matches[-1]
            v0 = app["versions"][0]
            v0["date"] = today
            v0["size"] = ipa_file.stat().st_size
            v0["downloadURL"] = f"{base_url}/{ipa_file.name}"

    return (json.dumps(doc, indent=2) + "\n").encode("utf-8")


def collect_allowed_files(repo_root: pathlib.Path, ipa_dir: pathlib.Path) -> Dict[str, pathlib.Path]:
    allowed: Dict[str, pathlib.Path] = {}
    if ipa_dir.exists():
        for ipa in ipa_dir.glob("*.ipa"):
            if ipa.is_file() and not ipa.is_symlink():
                allowed[ipa.name] = ipa.resolve()

    assets = repo_root / "ios" / "ArchNueCompanion" / "Resources" / "Assets.xcassets"
    icon_map = {
        "AppIcon.png": assets / "AppIcon.appiconset" / "AppIcon-1024.png",
        "ArchAppIcon.png": assets / "ArchAppIcon.appiconset" / "AppIcon-1024.png",
        "NueAppIcon.png": assets / "NueAppIcon.appiconset" / "AppIcon-1024.png",
    }
    for route_name, path in icon_map.items():
        if path.is_file() and not path.is_symlink():
            allowed[route_name] = path.resolve()
    return allowed


def create_server(
    bind_host: str,
    port: int,
    advertise_host: str,
    repo_root: pathlib.Path,
    ipa_dir: pathlib.Path,
) -> ThreadingHTTPServer:
    source_template = repo_root / "ios" / "altstore-source.json"
    allowed_files = collect_allowed_files(repo_root, ipa_dir)

    class AllowlistHandler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, fmt: str, *args) -> None:
            return

        def _send_bytes(
            self,
            status: int,
            content_type: str,
            payload: bytes,
            head_only: bool = False,
        ) -> None:
            reason = self.responses.get(status, ("OK",))[0]
            header_lines = [
                f"HTTP/1.1 {status} {reason}",
                f"Content-Type: {content_type}",
                f"Content-Length: {len(payload)}",
                "Cache-Control: no-store",
                "X-Content-Type-Options: nosniff",
                "Connection: close",
                "",
                "",
            ]
            raw = "\r\n".join(header_lines).encode("ascii")
            if not head_only:
                raw += payload
            self.connection.sendall(raw)
            self.close_connection = True

        def _handle_request(self, head_only: bool) -> None:
            raw_path = self.path.split("?", 1)[0]
            if ".." in raw_path or "\\" in raw_path or not raw_path.startswith("/"):
                self._send_bytes(404, "text/plain; charset=utf-8", b"Not found\n", head_only=head_only)
                return
            name = raw_path.lstrip("/")
            if "/" in name:
                self._send_bytes(404, "text/plain; charset=utf-8", b"Not found\n", head_only=head_only)
                return

            actual_port = self.server.server_address[1]
            base_url = f"http://{advertise_host}:{actual_port}"

            if name in ("", "altstore-source.json"):
                payload = build_lan_manifest(source_template, ipa_dir, base_url)
                self._send_bytes(200, "application/json; charset=utf-8", payload, head_only=head_only)
                return

            target = allowed_files.get(name)
            if target is None or not target.is_file():
                self._send_bytes(404, "text/plain; charset=utf-8", b"Not found\n", head_only=head_only)
                return

            ctype = "application/octet-stream" if name.endswith(".ipa") else "image/png"
            data = target.read_bytes()
            self._send_bytes(200, ctype, data, head_only=head_only)

        def do_GET(self) -> None:
            self._handle_request(head_only=False)

        def do_HEAD(self) -> None:
            self._handle_request(head_only=True)

    return ThreadingHTTPServer((bind_host, port), AllowlistHandler)


def run_self_test(repo_root: pathlib.Path, ipa_dir: pathlib.Path) -> int:
    srv = create_server("127.0.0.1", 0, "127.0.0.1", repo_root, ipa_dir)
    port = srv.server_address[1]
    thread = threading.Thread(target=srv.serve_forever, daemon=True)
    thread.start()
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    try:
        # 1. Manifest serves valid AltStore v2 JSON
        with opener.open(f"http://127.0.0.1:{port}/altstore-source.json", timeout=5) as r:
            assert r.status == 200, f"Expected 200, got {r.status}"
            doc = json.loads(r.read().decode("utf-8"))
            assert doc["identifier"] == "ke.co.archai.altstore"
            assert len(doc["apps"]) == 3

        # 2. AppIcon PNG serves cleanly
        with opener.open(f"http://127.0.0.1:{port}/AppIcon.png", timeout=5) as r:
            assert r.status == 200
            png_head = r.read(8)
            assert png_head == b"\x89PNG\r\n\x1a\n"

        # 3. HEAD request returns 200 with Content-Length
        head_req = urllib.request.Request(f"http://127.0.0.1:{port}/AppIcon.png", method="HEAD")
        with opener.open(head_req, timeout=5) as r:
            assert r.status == 200
            assert int(r.headers.get("Content-Length", "0")) > 1000

        # 4. Path traversal is strictly rejected with 404
        try:
            opener.open(f"http://127.0.0.1:{port}/../AGENT_HANDOFF.local.md", timeout=5)
            raise AssertionError("Path traversal unexpectedly succeeded!")
        except urllib.error.HTTPError as exc:
            assert exc.code == 404, f"Expected 404 on traversal, got {exc.code}"

        print("altstore_lan_server self-test: PASS (manifest=200, icon=200 PNG, HEAD=200, traversal=404)")
        return 0
    finally:
        srv.shutdown()
        srv.server_close()


def main() -> int:
    parser = argparse.ArgumentParser(description="Arch & Nue local AltStore/SideStore LAN server")
    parser.add_argument("--repo-root", default=str(pathlib.Path(__file__).resolve().parents[2]))
    parser.add_argument("--ipa-dir", default="")
    parser.add_argument("--bind", default="", help="IPv4 address to bind (defaults to detected LAN IP, fallback 127.0.0.1)")
    parser.add_argument("--port", type=int, default=8787)
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args()

    repo_root = pathlib.Path(args.repo_root).resolve()
    ipa_dir = pathlib.Path(args.ipa_dir).resolve() if args.ipa_dir else (repo_root / "dist-ios" / "ipa")

    if args.self_test:
        return run_self_test(repo_root, ipa_dir)

    lan_ip = args.bind.strip() if args.bind.strip() else detect_lan_ip()
    srv = create_server(lan_ip, args.port, lan_ip, repo_root, ipa_dir)
    actual_port = srv.server_address[1]
    print(f"Serving Arch & Nue AltStore/SideStore source on Wi-Fi ({lan_ip}):")
    print(f"  Source URL: http://{lan_ip}:{actual_port}/altstore-source.json")
    print(f"  IPA folder: {ipa_dir}")
    print("Paste the Source URL into SideStore or AltStore on your iPhone (same Wi-Fi). Press Ctrl+C to stop.")
    try:
        srv.serve_forever()
    except KeyboardInterrupt:
        print("\nStopped local AltStore LAN server.")
    finally:
        srv.server_close()
    return 0


if __name__ == "__main__":
    sys.exit(main())
