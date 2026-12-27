# Arch & Nue — Project Summary (ConstructEd 2026)

**Author:** Trevor Kising'u (`trevorkisingu@gmail.com`)  
**Repository:** https://github.com/Wizzit-254/Arch-Assistant-Repo  
**Website:** https://arch-ai.co.ke  
**Platforms:** Windows 10/11 x64 (Arch + Nue); macOS 11+ Intel & Apple Silicon (Arch)

---

## 1. The Educational Problem

Millions of secondary and university students study on entry-level laptops (8 GB RAM, integrated graphics, intermittent or expensive Wi-Fi). Meanwhile, mainstream cloud AI assistants fail learners in two opposite ways:
1. **Access & privacy barrier:** They require continuous high-speed internet, accounts, and cloud uploads of student work — locking out offline classrooms, rural homes, and bandwidth-constrained computer labs.
2. **The "copy-the-answer" trap:** Standard chat interfaces optimize for giving the final answer in the first sentence. Students paste homework, copy the result, and leave with the same underlying misconception intact.

**Arch & Nue** solve both problems together: an **offline-first, zero-egress educational & general-purpose desktop AI suite** engineered to run smoothly on 8 GB CPU-only laptops while shifting student interaction from answer-dumping to **Socratic scaffolding, misconception diagnosis, and prerequisite mapping**.

---

## 2. What Actually Runs on Disk (100% Transparent Stack)

We do **not** claim to have pre-trained a foundation LLM from scratch. Our differentiation is custom systems engineering, native Rust orchestration, pedagogical skill architecture, disk-footprint optimization, desktop safety gates, and zero-brick updates built on top of transparent Apache-2.0 / CC-BY-4.0 open-weight models.

### Arch Desktop Application (`Arch/`)
- **UI Shell:** Electron (`Arch/Arch.exe`, `Arch/resources/app.asar`) hardened with 5 security fuses (`RunAsNode=off`, `OnlyLoadAppFromAsar=on`, `EnableCookieEncryption=on`), bundled MathJax 3 and local academic typography (Inter, New Computer Modern, Source Serif 4, STIX Two Text), and **11 UI languages** (`en`, `sw`, `fr`, `es`, `de`, `pt`, `it`, `zh`, `ja`, `ar`, `tl`).
- **Native Engine (`backend/nue_engine.exe`):** Rust HTTP backend on loopback (`127.0.0.1:9332`, per-launch random bearer token) orchestrating native `llama.cpp` (`ncore-server-impl.dll` + on-demand `nue_vision.exe`), zero-egress Offline-Only Mode (`src/nue_engine/src/net.rs`), DPAPI secrets (`nue_secure.exe`), and local learning skills (`skills/installed.json`).
- **Three Honest Local Thinking Tiers:**
  - **Canto (Fast):** `Canto-Fennec-1.7B.gguf` (`1.11 GB`, Apache-2.0) — quick explanations, concept checks, summaries, everyday study.
  - **Fennec (Reliable / Medium Thinking):** Intentionally shares `Canto-Fennec-1.7B.gguf` weights with Canto while elevating reasoning protocols and token budgets — a deliberate disk-footprint engineering trade-off that saves ~1.1 GB on student laptops and keeps the full standalone installer under `2.0 GiB`.
  - **Lithos (High Thinking):** `Lithos-Math-1.5B.gguf` (`896 MB`, `Lithos-Math-1.5B.gguf (local open-weight 1.5B math specialist)` IQ4_XS, Apache-2.0) — launched lazily as a managed `nue_vision.exe` sidecar and automatically reaped after **180 seconds** of inactivity (`src/nue_engine/src/local_llm.rs`) to reclaim RAM.
- **Built-in "Beyond the Right Answer" Learning Engine (`skills/installed.json`):**
  - `socratic-tutor` — overrides direct-answer-first policy, refuses to spoil turn 1, asks for student intuition, gives one targeted hint, and unlocks full verification only after demonstrated reasoning.
  - `misconception-diagnostic` — quotes/pinpoints the exact false assumption in flawed student work, explains *why* the mental trap occurs, repairs the step, and closes with a 1-question check.
  - `prerequisite-check` — decomposes difficult topics into 3–5 ordered prerequisite foundations with a diagnostic starter question.
  - Paired with 5 automatic reasoning/epistemic protocols (`maths-olympiad`, `anti-hallucination`, `scientific-critical-thinking`, `explicit-iteration`, `verification-rigoureuse`).

### Nue Desktop Companion (`Nue/`) — Windows x64
- **UI Process (`Nue/Nue.exe`):** Compact floating obsidian pill rendering live states (Idle, Listening, Thinking, Acting, Waiting, Error) with visible mic/screen indicators and instant stop / voice barge-in.
- **Offline Voice & Vision Stack:** Parakeet TDT 0.6B v3 INT8 ONNX STT (`~660 MB`), Silero VAD (`1.8 MB`), Kokoro-82M v1.0 ONNX TTS (`354 MB`, 10 English voices), and `Nue-Vision-0.8B` (`Q4_K_S` + on-demand `mmproj-F16`, idle-reaped after 180s) via native `llama.cpp`.
- **Educational Workflows & Safety Gate (`src/nue_agent/`, `src/nue_engine/src/policy.rs`):** Reads compiler errors and diagrams aloud, guides students step-by-step inside spreadsheets/IDEs/PDFs using Windows UI Automation, and dictates notes strictly into focused text fields without executing commands. Sensitive actions require explicit user confirmation; password/payment/CAPTCHA/UAC bypass actions are blocked in code.

### Standalone Atomic Updater (`backend/updater.exe`)
- Lean standalone Rust binary (`~1.4 MB`, zero missing DLLs) bundled in **both** `ArchAssistantSetup-x64.exe` and `NueSetup-x64.exe`.
- Checks `https://arch-ai.co.ke/downloads/updates.json` with automatic HTTP `HEAD` (`ETag`, `Last-Modified`, `Content-Length`) fallback against `%LOCALAPPDATA%\{Arch,Nue}\update_state.json`.
- Verifies resumable downloads (size, `Content-Length`, PE `MZ` header, optional SHA-256) *before* touching the existing install, self-relocates to `%TEMP%\arch_nue_updater_worker.exe` to avoid Windows file-lock `Access Denied` errors, preserves local models, chats, custom skills, and settings, and rolls back automatically on failure.

---

## 3. Distribution & School Computer Lab Deployment

Both Windows installers (`ArchAssistantSetup-x64.exe` and `NueSetup-x64.exe`) are strictly under `2.0 GiB` each, install per-user without administrator privileges or developer toolchains, and include all required local AI weights, runtimes, and `updater.exe`. A school or ICT lab can download each installer once and sideload across every offline classroom computer via USB flash drive.

---

## 4. Evaluation & Verification

See [EVALUATION.md](EVALUATION.md) for measured hardware benchmarks on Intel Core i3-1215U (7.73 GB RAM), idle-reaper RAM reclamation, our 15-question multi-subject pedagogical evaluation (Baseline vs. Socratic/Misconception skills), failure modes, and mitigations.
