# Nue Privacy & Safety Notice

**Last updated:** 2026-12-26
**Applies to:** Nue for Windows (x64)

Nue is an offline-first voice and screen-aware desktop companion built by Trevor Kising'u. It requires no account, runs speech recognition, text-to-speech, and a local vision-language model directly on your PC, and sends zero telemetry or crash reports. For documentation and official downloads, visit https://arch-ai.co.ke.

## What stays on your PC

- **Speech-to-text:** Parakeet TDT 0.6B v3 (INT8 ONNX) and Silero VAD run 100% locally on your CPU. Microphone audio is processed in memory and discarded immediately after transcription.
- **Text-to-speech:** Kokoro-82M v1.0 (ONNX) generates natural voice responses locally at 24 kHz with instant voice barge-in (stops speaking immediately when you speak).
- **Local screen & text reasoning:** Nue-Vision-0.8B (Q4_K_S + on-demand mmproj F16) runs via native `llama.cpp` (`nue_vision.exe`) on loopback (`127.0.0.1`) and is automatically unloaded after 180 seconds of inactivity to reclaim RAM.
- **User state:** Conversations, reminders, routines, and preferences are stored locally under `%LOCALAPPDATA%\Nue App` (or `%LOCALAPPDATA%\Nue`). Updating or reinstalling preserves your user data.

## Visible indicators & listening boundaries

- While wake-phrase listening is enabled, Windows displays its system microphone-in-use indicator and the Nue pill visually indicates its live state (Idle, Listening, Thinking, Acting, Waiting, Error).
- Speech that does not match the wake phrase is discarded in memory and is not logged or uploaded.
- Wake-phrase listening can be toggled off at any time in Settings; push-to-talk and Dictate continue working without continuous listening.
- **Dictate mode** only transcribes speech into the focused text field (notes, essays, code comments) and never executes commands.

## Screen perception & supervision guarantees

- Screen capture is triggered **only on demand** when you ask Nue to read an error, explain an on-screen diagram, or guide you through a desktop workflow. Nue does not continuously record your screen or save screen videos.
- **Instant-stop control:** Pressing the global stop hotkey (`Escape` / pill Stop button) or speaking during narration immediately cancels the active step.
- **Deterministic safety gate (`src/nue_engine/src/policy.rs` & `src/nue_agent/safety/`):**
  - Read-only and reversible actions run locally and are recorded in a local JSONL audit log.
  - Sensitive actions (sending messages, deleting files, overwriting data, modifying system/security settings, running mutating shell commands) require explicit user confirmation showing the exact action and target.
  - Forbidden actions (typing passwords or payment details, bypassing authentication/UAC/CAPTCHA) are blocked in code.

## Offline vs. optional online boundaries

- **Offline-Only Mode:** Enforced in native Rust (`src/nue_engine/src/net.rs`). When active (or when disconnected from the internet), Nue makes **zero** outbound network requests.
- **Optional Online Mode:** If you optionally configure an API key (stored encrypted via Windows DPAPI through `nue_secure.exe`, never in plain text or logs), Nue can route complex reasoning or web lookups through the configured gateway when online.

## Data control & contact

You can inspect, export, or delete all local history, routines, and preferences at any time from Settings or `%LOCALAPPDATA%\Nue App`. For security reports or questions: `trevorkisingu@gmail.com` or https://github.com/Wizzit-254/Arch-Assistant-Repo.
