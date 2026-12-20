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
- **Offline gate & security:** Enforce a zero-egress Offline gate when offline mode is active, DPAPI-encrypted secret storage (`nue_secure`), and typed tool schemas for automation and system operations.

## 5. Known Blockers & Open Items

- **Missing Nue Python source:** `Nue/Nue.exe` is a compiled Nuitka binary without the corresponding Python `.py` source files in the repository.
- **Cross-platform builds:** macOS and iOS builds are blocked on the current Windows-only build host.
- **Domain discrepancy:** `arch-ai.co.ke` vs `archai.co.ke` domain naming discrepancy is pending owner confirmation.
