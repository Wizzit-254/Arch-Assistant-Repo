# Nue System Requirements

**Target platform:** Windows 10 / Windows 11 (64-bit x86-64)

## Minimum Requirements

- **OS:** Windows 10 (64-bit) or Windows 11 (64-bit)
- **CPU:** Dual-core x64 CPU with AVX2 support (tested on Intel Core i3-1215U, no dedicated GPU required)
- **RAM:** 8 GB RAM recommended (local Nue-Vision-0.8B vision sidecar auto-unloads after 180s idle to stay friendly on 8 GB student laptops)
- **Disk Space:** ~1.7 GB for the standalone installer (`NueSetup-x64.exe`), ~3.2 GB free during installation and staging
- **Audio:** Standard microphone for voice commands and dictation
- **Permissions:** Standard non-administrator user account (installs per-user by default under `%LOCALAPPDATA%\Programs\Nue`)

## Optional

- **Internet access:** Only needed for optional online model escalation, web lookups, or checking for updates via `updater.exe`. Core voice, dictation, and local vision run 100% offline.
- **No developer toolchains required:** The standalone installer bundles a self-contained portable Python 3.12 runtime, Microsoft VC++ redistributable, Rust backend binaries, and all local AI/speech weights.

## Not Currently Supported

- macOS, Linux, Windows on ARM, and 32-bit Windows (Nue relies on Windows UI Automation and Win32 APIs).
