# Nue Supported Features & Educational Workflows

**Applies to:** Nue for Windows (x64)

Nue is a floating desktop companion pill (`Nue.exe`) designed to work alongside **Arch** or standalone as an offline-first voice, dictation, and screen-aware study assistant.

## Core Educational & Productivity Workflows

| Area | What Nue Does | Offline / Online |
| --- | --- | --- |
| **Screen Error & Diagram Reading** | Ask *"What does this compiler error mean?"* or *"Explain the circuit diagram on my screen"* — captures the current window on demand and explains it aloud with Local Neural TTS. | **100% Offline** (Nue-Vision-0.8B Vision) + optional online escalation |
| **Step-by-Step App Guidance** | Guides students step-by-step inside spreadsheets, IDEs, PDFs, or notebooks using Windows UI Automation and semantic element targeting rather than blind coordinate guessing. | **Offline & Online** |
| **Hands-Free Voice Dictation** | Dictate lecture notes, essays, lab reports, or docstrings directly into any focused Windows text box. Dictate mode strictly types text and never runs commands. | **100% Offline** (Local Neural STT + Silero VAD) |
| **Instant Voice Barge-In** | Spoken replies use local Local Neural TTS narration (10 English voices, `bm_fable` default) and stop immediately the moment you start speaking. | **100% Offline** |
| **Tasks, Focus Timers & Reminders** | Local study timers, quick notes, and scheduled reminders shown cleanly inside the floating pill. | **100% Offline** |
| **Desktop Automation with Safety Gate** | Multi-step workflows (opening study apps, organizing project folders, navigating research tabs) guarded by a deterministic Tier 0–3 policy that confirms sensitive actions and blocks forbidden ones. | **Offline & Online** |
| **Automatic Updates (`updater.exe`)** | Checks `https://arch-ai.co.ke/downloads/` for newer Windows installers, verifies downloads, preserves local models and user data, and cleanly updates with automatic rollback on failure. | **Online check only** |

## Architecture Summary

1. **UI Process (`Nue/Nue.exe`):** Compact floating obsidian pill (`272×66` resting, expandable panel) rendering live states (Idle, Listening, Thinking, Acting, Waiting, Error) and icon-only controls (Mic, Dictate, Expand, Settings).
2. **Local Engine (`backend/nue_engine.exe`):** Native Rust HTTP service on loopback (`127.0.0.1:9332`, per-session auth token) managing `llama.cpp` inference, zero-egress offline enforcement, DPAPI secrets (`nue_secure.exe`), and the safety policy engine.
3. **Desktop Agent & Speech Pipeline (`src/nue_agent/`, `backend/local-tts_tts_server.py`, `backend/nue_helper.exe`):** Portable Python 3.12 runtime + native Rust helper executing UI Automation, screen capture, Local Neural STT, Silero VAD, and Local Neural TTS.

## Honest Boundaries

- Windows 10/11 x64 only (macOS and Linux are not currently supported for Nue's Windows UI Automation layer).
- Small local vision models (`0.8B`) excel at UI labels, short errors, and clear diagrams, but dense multi-column academic PDFs are best handled by attaching the text/PDF in **Arch** (`Fennec` or `Lithos` tier).
- Harmless read-only actions run automatically; destructive or external-side-effect actions always pause for explicit confirmation.
