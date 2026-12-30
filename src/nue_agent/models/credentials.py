"""Windows Credential Manager storage for the Kilo Code API key.

Never writes the key to source, config files, logs, or prompts.
Optionally migrates an existing DPAPI-sealed `%LOCALAPPDATA%\\Nue App\\secure\\online.bin`
key into Windows Credential Manager on first read.
"""

from __future__ import annotations

import ctypes
import os
from ctypes import wintypes
from pathlib import Path
from typing import Optional

import win32cred

CRED_TARGET = "ArchNue:KiloCodeApiKey"
CRED_USERNAME = "ArchNue"


def store_kilo_key(api_key: str, target: str = CRED_TARGET) -> bool:
    """Persist the Kilo Code API key exclusively in Windows Credential Manager."""
    cleaned = (api_key or "").strip()
    if not cleaned:
        raise ValueError("API key cannot be empty")
    cred = {
        "Type": win32cred.CRED_TYPE_GENERIC,
        "TargetName": target,
        "UserName": CRED_USERNAME,
        "CredentialBlob": cleaned,
        "Persist": win32cred.CRED_PERSIST_LOCAL_MACHINE,
        "Comment": "Kilo Code Gateway API key for Arch and Nue",
    }
    win32cred.CredWrite(cred, 0)
    return True


def read_kilo_key(target: str = CRED_TARGET, migrate_legacy_dpapi: bool = True) -> Optional[str]:
    """Read the Kilo Code API key from Windows Credential Manager."""
    for name in (target, "NueApp:KiloCodeApiKey", "KiloCodeApiKey"):
        try:
            cred = win32cred.CredRead(name, win32cred.CRED_TYPE_GENERIC, 0)
            blob = cred.get("CredentialBlob")
            if isinstance(blob, bytes):
                try:
                    val = blob.decode("utf-16-le").strip("\x00 \r\n")
                except Exception:
                    val = blob.decode("utf-8", errors="ignore").strip("\x00 \r\n")
            else:
                val = str(blob or "").strip()
            if val:
                return val
        except Exception:
            continue

    if migrate_legacy_dpapi:
        legacy = _read_legacy_dpapi_key()
        if legacy:
            try:
                store_kilo_key(legacy, target=target)
            except Exception:
                pass
            return legacy
    return None


def delete_kilo_key(target: str = CRED_TARGET) -> bool:
    try:
        win32cred.CredDelete(target, win32cred.CRED_TYPE_GENERIC, 0)
        return True
    except Exception:
        return False


class _DATA_BLOB(ctypes.Structure):
    _fields_ = [("cbData", wintypes.DWORD), ("pbData", ctypes.POINTER(ctypes.c_byte))]


def _read_legacy_dpapi_key() -> Optional[str]:
    base = os.environ.get("LOCALAPPDATA") or os.path.expanduser("~")
    sec_dir = Path(base) / "Nue App" / "secure"
    for fn in ("online.bin", "the online provider.bin"):
        p = sec_dir / fn
        try:
            if not p.is_file():
                continue
            raw = p.read_bytes()
        except OSError:
            continue
        if not raw:
            continue
        try:
            in_buf = ctypes.create_string_buffer(raw, len(raw))
            in_blob = _DATA_BLOB(len(raw), ctypes.cast(in_buf, ctypes.POINTER(ctypes.c_byte)))
            out_blob = _DATA_BLOB()
            if ctypes.windll.crypt32.CryptUnprotectData(
                ctypes.byref(in_blob), None, None, None, None, 0x01, ctypes.byref(out_blob)
            ):
                try:
                    plain = ctypes.string_at(out_blob.pbData, out_blob.cbData)
                    val = plain.decode("utf-8", errors="ignore").strip()
                    if val:
                        return val
                finally:
                    ctypes.windll.kernel32.LocalFree(out_blob.pbData)
        except Exception:
            continue
    return None
