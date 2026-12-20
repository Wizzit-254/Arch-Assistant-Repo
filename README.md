# Arch & Nue

Desktop assistant suite for Windows (online and offline).

## Running the apps

- **`Arch\Arch.exe`** — Arch desktop chat, Library, and Agent mode.
- **`Nue\Nue.exe`** — Nue voice, wake-word, and desktop Cowork bar.

Both apps share the local engine in `backend\` and run cleanly as single apps in the taskbar.

## First-time setup on a new PC

Copy the entire `Arch-Assistant-App` folder to an NTFS drive, then run:

```cmd
setup\SETUP.cmd
```

This writes machine-local paths to `%LOCALAPPDATA%\Nue App\config\.env`, imports your online key into Windows DPAPI (if `setup\online_bootstrap_key.txt` is present), verifies offline models and voice assets, and creates desktop shortcuts.

## Folder layout

```text
Arch-Assistant-App/
├── Arch/          Arch desktop app (Arch.exe)
├── Nue/           Nue voice & Cowork bar (Nue.exe) and bundled voice/vision runtimes
├── backend/       Compiled local services (engine, brain bridge, voice, automation)
├── ollama/        Portable offline model runtime and local weights
├── src/           Rust source workspace for backend/ binaries
└── setup/         One-click setup, installer scripts, and packaging tools
```

## Rebuilding the backend

Requires Rust (`cargo`):

```powershell
powershell -ExecutionPolicy Bypass -File setup\installer\build_backends.ps1
```

## Author

Created by Trevor Mwengi Kising'u.
