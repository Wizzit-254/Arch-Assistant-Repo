# Architecture & Product Decisions

This document records core architectural choices, product scope boundaries, and engineering trade-offs for **Arch** and **Nue**.

## 1. Core Design Philosophy

- **Offline-first, zero-egress capable:** Every study workflow in Arch and core voice/screen workflow in Nue runs completely offline on standard student laptops (8 GB RAM, CPU-only, no discrete GPU). When Offline-Only Mode is active, `src/nue_engine/src/net.rs` blocks all outbound network requests at the Rust layer.
- **Beyond the right answer:** Arch integrates native pedagogical skills (`socratic-tutor`, `misconception-diagnostic`, `prerequisite-check`) alongside rigorous reasoning skills (`maths-olympiad`, `anti-hallucination`, `scientific-critical-thinking`, `explicit-iteration`, `verification-rigoureuse`) directly inside the prompt orchestration layer so students build durable understanding rather than copying instant answers.
- **100% transparent open-weight models:** Arch and Nue do not claim to have pre-trained foundation LLMs from scratch. They run well-tested open-weight Apache-2.0 / CC-BY-4.0 models locally via native `llama.cpp` and ONNX Runtime, differentiated through custom Rust orchestration, pedagogy, disk-footprint engineering, safety gates, and UI/UX.

## 2. Model Tier Architecture & Disk-Footprint Trade-Off

- **Canto (Fast):** Backed by `Canto-Fennec-1.7B.gguf` (`1.11 GB`, `local-open-weight-1.7b-q4_k_m`, Apache-2.0) running in-process via `ncore-server-impl.dll` (`llama.cpp`, port `11435`). Optimized for rapid concept checks, summaries, and everyday study.
- **Fennec (Reliable / Medium Thinking):** Intentionally shares `Canto-Fennec-1.7B.gguf` weights with Canto while applying a deeper analytical multi-step system protocol and higher token budget. **Trade-off rationale:** Sharing weights saves ~1.1 GB of disk space and avoids double-loading RAM on 8 GB student laptops, keeping the entire standalone Arch installer under `2.0 GiB`.
- **Lithos (High Thinking):** Backed by `Lithos-Math-1.5B.gguf` (`896 MB`, `Lithos-Math-1.5B.gguf (local open-weight 1.5B math specialist)` IQ4_XS via `bartowski`, Apache-2.0) launched lazily as a managed `nue_vision.exe` (`llama.cpp`) sidecar on port `11437`. Automatically reaped after **180 seconds (3 minutes)** of inactivity (`src/nue_engine/src/local_llm.rs`) to reclaim ~1.1 GB RAM.
- **Nue Local Vision & Speech:** `Nue-Vision-0.8B.gguf` (`505 MB`) + on-demand `Nue-Vision-0.8B-mmproj.gguf` (`205 MB`, idle-reaped after 180s) + **Local Neural STT** INT8 ONNX STT + **Silero VAD** + **Local Neural TTS** ONNX TTS.

## 3. Hard Voice Scope Boundary & UI Decisions

- **Nue-only voice stack:** Local Neural STT, Silero VAD, and Local Neural TTS belong strictly to **Nue**. Arch keeps its lightweight independent interface.
- **Restrained academic visual identity:** Arch uses warm-charcoal dark mode and warm-stone light mode with bundled Computer Modern / Inter / Source Serif 4 / MathJax typography (no generic neon/purple AI clichés).
- **Electron security hardening (`Arch/Arch.exe`):** Hardened with `RunAsNode=Disabled`, `EnableNodeOptionsEnvironmentVariable=Disabled`, `EnableNodeCliInspectArguments=Disabled`, `OnlyLoadAppFromAsar=Enabled`, and `EnableCookieEncryption=Enabled`.
- **Media integration preservation:** `src/nue_engine/src/spotify.rs` remains untouched for optional user media playback.

## 4. Safety, Security & Updates

- **Secrets:** Optional online gateway credentials are encrypted with Windows DPAPI via `nue_secure.exe` and never stored in source, config files, logs, or installers.
- **Deterministic safety policy (`src/nue_engine/src/policy.rs`):** Tier 0–3 + Blocked action gating with confirmation pauses and append-only JSONL audit logging.
- **Safe atomic updater (`backend/updater.exe`):** Standalone Rust binary bundled in both Arch and Nue installers. Checks `updates.json` manifest with automatic HTTP `HEAD` (`ETag`/`Last-Modified`/`Content-Length`) fallback, downloads and verifies PE header + size + optional SHA-256 *before* touching the existing install, self-relocates to `%TEMP%` to avoid Windows file-lock `Access Denied` errors, preserves user data/models/chats/skills, and rolls back automatically on failure.
