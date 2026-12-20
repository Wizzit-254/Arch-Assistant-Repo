# Architecture & Product Decisions

This document records non-negotiable owner product decisions, scope boundaries, architectural choices, and known blockers for the Arch & Nue Assistant suite.

## 1. Preserved Arch UI & Product Decisions

- **Dark colour scheme:** Arch retains its dark-mode UI palette across all views.
- **Swirl SVG logo:** The Arch swirl SVG logo spins **only** when the sidebar is opened.
- **"Thinking..." indicator:** The assistant's "Thinking..." indicator is preserved as designed.
- **Reply action buttons:** Only **Copy** and **Narrate** buttons appear under assistant replies.
- **Voice & Narration:** `fish.audio` voice IDs remain hidden in the UI; Arch's existing voice and Narrate functionality is preserved untouched.
- **Agent tab:** The Agent tab preserves the Arch colour palette and swirl logo.

## 2. Preserved Nue UI & Hard Voice Scope Boundary

- **Nue-only voice stack:** Moonshine 123M STT, Kokoro-82M TTS, and DSP/VAD/AEC audio processing are strictly **Nue-only**.
- **Hard boundary:** Never install, configure, or route Moonshine STT or Kokoro TTS into Arch. Arch voice/Narrate remains untouched.
- **Nue UI:** Existing Nue voice, wake-word, and desktop Cowork bar UI decisions are preserved.

## 3. Spotless Preservation

- `src/nue_engine/src/spotify.rs` (Spotless playback integration) must remain **completely untouched**.

## 4. Core Architecture Decision

- **Frontend + Backend split:** Retain Electron (`Arch/`) + native Rust workspace (`src/` containing `nue_engine`, `nue_brain`, `nue_automation`, `nue_secure`, `nue_system`) compiled to `backend/*.exe`.
- **Offline gate & security:** Enforce a central zero-egress Offline gate (`src/nue_engine/src/net.rs`) when offline mode is active, DPAPI-encrypted secret storage (`nue_secure`), deterministic Tier 0–3 + Blocked action policy (`src/nue_engine/src/policy.rs`) with >= 3-second Tier 3 confirmation pause and append-only size-rotated JSONL audit log, and typed tool schemas for workspace, automation, and system operations.
- **GitHub Skills section removed:** Per explicit owner instruction, the GitHub Skills tab/pane and its unused JS handlers were removed from `Arch/index.html` (`#settingsModal`).
- **Electron fuses hardened (`Arch/Arch.exe`):** Flipped `RunAsNode=off`, `EnableNodeOptionsEnvironmentVariable=off`, `EnableNodeCliInspectArguments=off`, `OnlyLoadAppFromAsar=on`, and `EnableCookieEncryption=on` via `@electron/fuses`. `EnableEmbeddedAsarIntegrityValidation` remains `Disabled` on standalone fuse-flipping because Windows PE `ElectronAsar` integrity header embedding requires a full `@electron/packager` / `electron-builder` repack; turning it on without the PE integrity resource causes Electron to abort on launch.
- **Zero new runtime dependencies:** All v1.3 features (answer policy, Deep Think, zero-egress gate, workspace indexing/diffs/checkpoints, diagnostics/reversible optimization, policy engine, audit logging) were implemented with zero new Rust crates or npm runtime dependencies.

## 5. Implementation Status Matrix (v1.3)

| Area | Status | Notes / Evidence |
| --- | --- | --- |
| Repo protection, baseline tag & docs | `DONE-VERIFIED` | Tag `baseline-20261220`, branch `work/v1.3-upgrade`, `.gitignore`, `docs/DECISIONS.md`, `docs/DEPENDENCIES.md` |
| Arch answer quality, Deep Think, zero-egress gate, hardware tiers & 50-prompt eval | `DONE-VERIFIED` | `prompts/answer-policy.md`, `models.json`, `net.rs`, `main.rs`, `openai_compat.rs`, `tests/answer-eval/run_eval.py --dry-run` |
| Remove GitHub Skills section from Arch UI | `DONE-VERIFIED` | Removed from `Arch/index.html` `#settingsModal` |
| Arch Agent workspace, multi-folder/file pinning, incremental index, diffs/rollback, Agent Manager & 10-task coding eval | `DONE-VERIFIED` | `workspace.rs`, `cowork.rs`, `Arch/main.js`, `Arch/preload.js`, `Arch/index.html`, `tests/coding-eval/run_coding_eval.py --dry-run` |
| Windows read-only diagnostics & safe reversible optimization + undo journal | `DONE-VERIFIED` | `optimize.rs`, `main.rs`, `Arch/index.html`, unit-tested critical-process denylist & rollback journal |
| Deterministic safety policy (Tier 0–3 + Blocked), >=3s Tier 3 pause, prompt-injection defence & JSONL audit log | `DONE-VERIFIED` | `policy.rs`, `cowork.rs`, `main.rs`, unit-tested redaction, rotation, loop guard & delay gate |
| Release backend build, `app.asar` repack & Electron fuse hardening | `DONE-VERIFIED` | `backend/*.exe` built from workspace, `Arch/resources/app.asar` repacked, 5 fuses hardened on `Arch/Arch.exe` |
| Nue offline speech replacement (Moonshine 123M STT + Kokoro-82M 10-voice TTS + DSP/VAD/AEC) & Nue UI wiring | `BLOCKED` | `Nue/Nue.exe` is a Nuitka-compiled binary with no Python `.py` source files in this workspace; requires upstream Nue Python source repo |
| macOS desktop build/signing & iOS companion build | `BLOCKED` | Windows 11 Pro build host has no macOS, Xcode, or Apple signing certificates |
| Website updates (`arch-ai.co.ke` vs `archai.co.ke`) | `BLOCKED` | Local website source is not in this workspace and domain-name discrepancy requires owner confirmation |
