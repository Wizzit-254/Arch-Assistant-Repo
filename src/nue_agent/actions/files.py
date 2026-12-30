"""Filesystem actions: search, read, write, move, and Recycle-Bin-only delete."""

from __future__ import annotations

import fnmatch
import os
import shutil
from pathlib import Path
from typing import Any, Dict, List

from nue_agent.safety.gate import send_to_recycle_bin, wrap_untrusted_data


def file_search_action(
    *, root: str, pattern: str, max_results: int = 50, max_dirs: int = 5000
) -> Dict[str, Any]:
    root_path = Path(os.path.expandvars(os.path.expanduser(root)))
    if not root_path.is_dir():
        return {"ok": False, "verified": False, "error": f"Directory not found: {root_path}"}
    matches: List[str] = []
    pat_low = pattern.lower()
    cap = max(1, min(200, int(max_results)))
    dir_cap = max(1, int(max_dirs))
    visited_dirs = 0
    truncated = False
    for dirpath, dirnames, filenames in os.walk(root_path, onerror=lambda _err: None):
        visited_dirs += 1
        if visited_dirs > dir_cap:
            dirnames.clear()
            truncated = True
            break
        for fn in filenames:
            if fnmatch.fnmatch(fn.lower(), pat_low) or pat_low in fn.lower():
                matches.append(os.path.join(dirpath, fn))
                if len(matches) >= cap:
                    break
        if len(matches) >= cap:
            break
    return {"ok": True, "verified": True, "count": len(matches), "matches": matches, "truncated": truncated}


def file_read_action(*, path: str, max_bytes: int = 65536) -> Dict[str, Any]:
    p = Path(os.path.expandvars(os.path.expanduser(path)))
    if not p.is_file():
        return {"ok": False, "verified": False, "error": f"File not found: {p}"}
    cap = max(1, min(524288, int(max_bytes)))
    with p.open("rb") as fh:
        raw = fh.read(cap)
    text = raw.decode("utf-8", errors="replace")
    return {
        "ok": True,
        "verified": True,
        "path": str(p),
        "bytes_read": len(raw),
        "content": wrap_untrusted_data(f"file:{p.name}", text, max_chars=cap),
    }


def file_write_action(*, path: str, content: str, overwrite: bool = False) -> Dict[str, Any]:
    p = Path(os.path.expandvars(os.path.expanduser(path)))
    if p.exists() and not overwrite:
        return {"ok": False, "verified": False, "error": f"File exists and overwrite=False: {p}"}
    p.parent.mkdir(parents=True, exist_ok=True)
    data = content.encode("utf-8")
    p.write_bytes(data)
    verified = p.is_file() and p.stat().st_size == len(data)
    return {"ok": verified, "verified": verified, "path": str(p), "bytes_written": len(data)}


def file_move_action(*, src: str, dst: str, overwrite: bool = False) -> Dict[str, Any]:
    sp = Path(os.path.expandvars(os.path.expanduser(src)))
    dp = Path(os.path.expandvars(os.path.expanduser(dst)))
    if not sp.exists():
        return {"ok": False, "verified": False, "error": f"Source not found: {sp}"}
    if dp.exists() and not overwrite:
        return {"ok": False, "verified": False, "error": f"Destination exists and overwrite=False: {dp}"}
    dp.parent.mkdir(parents=True, exist_ok=True)
    shutil.move(str(sp), str(dp))
    verified = dp.exists() and not sp.exists()
    return {"ok": verified, "verified": verified, "src": str(sp), "dst": str(dp)}


def file_delete_action(*, path: str) -> Dict[str, Any]:
    """Delete strictly via Windows Recycle Bin (FOF_ALLOWUNDO)."""
    p = Path(os.path.expandvars(os.path.expanduser(path)))
    ok, msg = send_to_recycle_bin(p)
    return {"ok": ok, "verified": ok and not p.exists(), "message": msg, "path": str(p), "recycle_bin": True}
