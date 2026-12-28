# Arch & Nue — Offline-First AI for Deep Understanding

**ConstructEd 2026 Submission** · Built by **Trevor Kising'u** (`trevorkisingu@gmail.com`)  
**Website:** https://arch-ai.co.ke · **Repository:** https://github.com/Wizzit-254/Arch-Assistant-Repo

Arch is an **offline-first, all-around educational and general-purpose desktop AI assistant** (math, science, humanities, writing, research, and coding) engineered to run smoothly on everyday **8 GB CPU-only student laptops** with zero cloud lock-in. Paired with **Nue** — a screen-aware local voice and dictation companion for Windows — the suite helps learners **build beyond the right answer** through built-in Socratic scaffolding, misconception diagnosis, and prerequisite mapping.

---

## Screenshots

| Offline Misconception Diagnosis (MathJax + Learning Skills) | Thinking Tier Selector (`Canto` · `Fennec` · `Lithos`) |
| :---: | :---: |
| ![Arch Offline Misconception Diagnostic](docs/screenshots/arch-socratic-offline.png) | ![Arch Thinking Tiers](docs/screenshots/arch-model-tiers.png) |

| Blended Learning Skills Panel (`Settings → Learning Skills`) | Native Arabic Localization (11 UI Languages, RTL) |
| :---: | :---: |
| ![Arch Learning Skills Settings](docs/screenshots/arch-learning-skills.png) | ![Arch Arabic RTL UI](docs/screenshots/arch-arabic.png) |

| Nue Screen-Aware Offline Voice Study Companion |
| :---: |
| ![Nue Educational Workflow](docs/screenshots/nue-education-workflow.png) |

---

## Why Arch & Nue? ("Build Beyond the Right Answer")

1. **Solves the Offline Access & Privacy Barrier:** Students in offline classrooms, rural areas, or bandwidth-limited computer labs cannot rely on cloud-only AI. Arch enforces a native Rust **zero-egress Offline-Only gate** (`src/nue_engine/src/net.rs`) toggled right in **Settings → General → Offline-Only Mode**. One download (< 2 GiB) can be copied via USB flash drive across an entire school computer lab.
2. **Fixes the Homework Answer-Dumping Trap:** Standard chatbots answer homework immediately without checking understanding. Arch ships native pedagogical skills inside [`skills/installed.json`](skills/installed.json), toggled cleanly under **Settings → Learning Skills** (applying immediately on your next reply):
   - **`socratic-tutor` (Socratic Tutor):** Overrides Arch's default direct-answer policy, refuses to dump the final solution on turn 1, asks for the learner's intuition, gives one targeted hint, and unlocks full verification only after demonstrated reasoning.
   - **`misconception-diagnostic` (Diagnose Mistake):** Pinpoints the exact false assumption in flawed student work, explains *why* the mental trap occurs, repairs the step, and closes with a 1-question check.
   - **`prerequisite-check` (Prerequisite Mapper):** Breaks difficult concepts into 3–5 ordered foundational prerequisites with a diagnostic starter question.
   - Integrated alongside 5 automatic reasoning & epistemic skills (`maths-olympiad`, `anti-hallucination`, `scientific-critical-thinking`, `explicit-iteration`, `verification-rigoureuse`).
3. **Engineered for Entry-Level Student Hardware:** Runs on an Intel Core i3-1215U with 7.73 GB RAM and no GPU. Heavy specialist sidecars (`Lithos` and Nue's vision projector) launch lazily on demand and are **automatically reaped after 180 seconds of inactivity**, reclaiming **1,176.6 MB (~1.15 GiB) of RAM** (measured live in [`EVALUATION.md`](EVALUATION.md)).

---

## Honest Model & Runtime Architecture (100% Transparent)

> **Transparency Note:** Arch & Nue do **not** claim to have pre-trained a foundation LLM from scratch. Both apps run verified open-weight models locally via native `llama.cpp` (`ncore-server-impl.dll` and `nue_vision.exe`) and ONNX Runtime — with **zero Ollama dependency**. Our differentiation is the native Rust orchestration engine, pedagogical skill layer, disk-footprint optimization, desktop safety policy, voice barge-in pipeline, and atomic updater.

### Arch Local Thinking Tiers

| Tier | Guidance | Underlying Open-Weight Model | Quantization & Size | License | Runtime |
| --- | --- | --- | --- | --- | --- |
| **Canto** *(Fast)* | Quick explanations, concept checks, summaries, everyday study | `Canto-Fennec-1.7B.gguf` *(local open-weight 1.7B)* | `Q4_K_M` (`1,056.1 MB`) | Apache-2.0 | In-process `llama.cpp` (`127.0.0.1:11435`) |
| **Fennec** *(Reliable / Medium)* | Balanced multi-step reasoning, science, writing, coursework | Shares `Canto-Fennec-1.7B` weights *(intentional trade-off)* | Shared (`+0 MB` extra) | Apache-2.0 | In-process `llama.cpp` + deeper reasoning protocol |
| **Lithos** *(High Thinking)* | Deep, deliberate reasoning for difficult math, proofs & technical problems | `Lithos-Math-1.5B.gguf` *(local open-weight 1.5B math)* (`bartowski`) | `IQ4_XS` (`854.2 MB`) | Apache-2.0 | Lazy `llama.cpp` sidecar (`127.0.0.1:11437`), idle-reaped after 180s |
| **Optional Online** *(BYOK)* | Optional cloud escalation & web grounding when Offline-Only is off | `nvidia/nemotron-3.5-super-vl:free` (OpenAI-compatible gateway) | Cloud (optional) | Provider terms | Disabled automatically in Offline-Only mode; keys DPAPI-encrypted |

*Why Canto & Fennec share weights:* Sharing `Canto-Fennec-1.7B.gguf` while differentiating thinking budgets and system protocols saves **1,056.1 MB** of student disk space and avoids double-loading weights on 8 GB laptops — keeping `ArchAssistantSetup-x64.exe` strictly under `2.0 GiB`.

### Nue Local Voice & Screen Stack (Windows x64)

| Component | Underlying Open-Weight Model / Runtime | Size | License |
| --- | --- | ---: | --- |
| **Offline Speech-to-Text** | Local Neural STT (INT8 ONNX via `onnx_asr`) | `629.4 MB` | CC-BY-4.0 |
| **Voice Activity & Barge-In** | Silero VAD (ONNX) — cuts off narration in ~15 ms when you speak | `1.7 MB` | MIT |
| **Offline Text-to-Speech** | Local Neural TTS (FP32 ONNX, 10 English voices, `bm_fable` default) | `337.4 MB` | Apache-2.0 / MIT (eSpeak NG: GPL-3.0) |
| **Offline Vision & Text** | `Nue-Vision-0.8B.gguf` *(local open-weight 0.8B)* (`Q4_K_S` + on-demand `mmproj-F16`, idle-reaped 180s) | `677.3 MB` | Apache-2.0 |
| **Safety & Privacy Controls** | Visible pill state indicator, on-demand screen capture only (no recordings), Escape instant-stop, deterministic Tier 0–3 confirmation gate (`src/nue_engine/src/policy.rs`, `src/nue_agent/safety/`) | Built-in | First-party |

---

## Real Measured Evaluation Summary ([`EVALUATION.md`](EVALUATION.md))

Measured strictly offline on an entry-level **Lenovo IdeaPad 1i (12th Gen Intel Core i3-1215U, 7.73 GB RAM, CPU-only, Windows 11)** using [`benchmarks/run_eval.py`](benchmarks/run_eval.py):

- **Tier Speed (Offline CPU):**
  - **Canto:** `0.61 s` TTFT · `~16.7 tok/s` · `1,946.9 MB` peak RSS
  - **Fennec:** `4.41 s` TTFT · `~13.3 tok/s` · `1,991.3 MB` peak RSS
  - **Lithos:** `9.07 s` cold-start TTFT · `~10.4 tok/s` · `3,163.0 MB` peak RSS
- **Idle RAM Watchdog (180s):** Automatically reclaimed **`1,176.6 MB`** (`1,179.3 MB` -> `2.7 MB`) after Lithos went idle.
- **15-Question Multi-Subject Misconception Eval (Offline Local 1.7B):**
  - Guided Reasoning / No-Spoiler Compliance: **`6.7%`** (Baseline) -> **`53.3%`** (+Pedagogical Skills — **8.0× improvement**, including **77.8%** on Misconception Diagnostic).
  - Final Stepwise Accuracy: **`93.3%`** -> **`100.0%`**.
  - Honest failure analysis & mitigations (including small-model Socratic leakage under adversarial pressure) are documented transparently in [`EVALUATION.md`](EVALUATION.md).

---

## Standalone Atomic Updater (`backend/updater.exe`)

Both Windows installers bundle [`src/nue_updater`](src/nue_updater) compiled as a standalone `1.42 MB` Rust binary (`backend/updater.exe`, zero missing DLLs):

- **Automatic Change Detection:** Queries `https://arch-ai.co.ke/downloads/updates.json` (version + SHA-256 + URL) and automatically falls back to HTTP `HEAD` (`ETag`, `Last-Modified`, `Content-Length`) against `%LOCALAPPDATA%\Arch\update_state.json` and `%LOCALAPPDATA%\Nue\update_state.json`. Independently updates only the app(s) that changed.
- **Zero-Brick Verification First:** Resumable download to `%TEMP%`, verifying non-zero size, `Content-Length`, valid Windows PE `MZ` header, and optional SHA-256 *before* touching the existing install.
- **Windows Lock-Safe Self-Relocation:** Copies itself to `%TEMP%\arch_nue_updater_worker.exe`, spawns `--worker`, and exits immediately so Windows never hits `Access Denied` when replacing `install_dir`.
- **User-Data Preservation & Automatic Rollback:** Preserves local AI weights, chat history, custom skills, and `Config.json` across updates, and rolls back automatically if reinstall fails.

```powershell
# Check for updates without modifying installation (exit 0 = up-to-date, exit 10 = update available)
backend\updater.exe --check --app all

# Update Arch or Nue interactively (or add --silent for unattended lab updates)
backend\updater.exe --app arch
backend\updater.exe --app nue --silent
```

---

## Installation & System Requirements

| App | Platform | Installer | Free Disk Needed | Requirements |
| --- | --- | --- | --- | --- |
| **Arch** | Windows 10/11 x64 | `ArchAssistantSetup-x64.exe` (< 2.0 GiB) | ~3.4 GB installed | Dual-core AVX2 CPU, 8 GB RAM recommended, no GPU, per-user (no admin needed) |
| **Arch** | macOS 11+ (Intel & Apple Silicon) | `ArchAssistant-macOS.command` / `.dmg` | ~3.0 GB | macOS 11+ (Nue Windows UI Automation is Windows-only) |
| **Nue** | Windows 10/11 x64 | `NueSetup-x64.exe` (< 2.0 GiB) | ~3.2 GB installed | Dual-core AVX2 CPU, 8 GB RAM recommended, microphone, per-user (bundles portable Python 3.12 + VC++ runtime) |

**School / Lab Offline USB Sideloading:** Download `ArchAssistantSetup-x64.exe` and/or `NueSetup-x64.exe` once, copy to a USB drive, and install on any offline Windows lab PC with zero per-machine downloads.

---

## Repository Layout & Build From Source

```text
Arch-Assistant-App/
├── Arch/               Electron desktop shell (index.html, main.js, preload.js, MathJax, local fonts)
├── Nue/                Nue floating pill UI, docs (PRIVACY, SUPPORTED_FEATURES, SYSTEM_REQUIREMENTS), licenses
├── backend/            Compiled Rust services (nue_engine, nue_brain, nue_helper, nue_secure, nue_system, nue_automation, nue_tts, updater) + local-tts_tts_server.py
├── skills/             Local pedagogical & reasoning skill definitions (installed.json, reasoning-pack.json)
├── prompts/            Canonical answer policy (answer-policy.md)
├── src/                Rust workspace (8 crates) + Python desktop agent (src/nue_agent/, src/nue_app/)
├── benchmarks/         Reproducible offline hardware & 15-question pedagogical evaluation suite
├── tests/              Updater E2E mock-server test suite + answer/coding/voice eval harnesses
├── setup/              Per-user setup script & Inno Setup 6 scripts (ArchOnlySetup.iss, NueOnlySetup.iss)
├── website/            Source for https://arch-ai.co.ke (index.html, updates.json, favicon.png)
├── docs/               Architecture decisions, dependencies, screenshots
├── macos/ & ios/       macOS packaging scripts & iOS companion SwiftUI source
├── EVALUATION.md       Measured benchmarks, 15-question pedagogical eval, failure modes & mitigations
└── PROJECT_SUMMARY.md  Executive summary for ConstructEd 2026
```

### Build & Verify Commands

```powershell
# 1. Build all 8 Rust release binaries into backend/
powershell -ExecutionPolicy Bypass -File setup\installer\build_backends.ps1

# 2. Repack Arch Electron UI bundle (requires @electron/asar)
# (Pack Arch.ico, index.html, main.js, package.json, preload.js, fonts/, mathjax/ -> Arch/resources/app.asar)

# 3. Run Rust workspace unit tests (111 tests)
cargo test --manifest-path src\Cargo.toml

# 4. Run standalone updater.exe mock-server E2E suite (Tests 1, 2a, 2b, 3a, 3b)
python tests\test_updater_e2e.py

# 5. Run Nue Stage 1-8 desktop agent tests (33 tests)
$env:PYTHONPATH = (Resolve-Path src).Path; python -m unittest discover -s src\nue_agent\tests

# 6. Build both standalone < 2.0 GiB Windows installers (requires Inno Setup 6)
powershell -ExecutionPolicy Bypass -File setup\installer\build_separate_installers.ps1
```

---

## AI Usage Disclosure

In accordance with **ConstructEd 2026** guidelines:
- **AI-assisted engineering:** AI coding assistants were used during development for Rust/JavaScript/Python refactoring, writing automated test harnesses (`test_updater_e2e.py`, `benchmarks/run_eval.py`), and technical documentation review. Every binary, test, benchmark, installer, and UI workflow was compiled, executed, and verified directly on real hardware by the project author.
- **Open-weight runtime models:** Arch & Nue run open-weight third-party models (`Canto-Fennec-1.7B`, `Lithos-Math-1.5B`, `Nue-Vision-0.8B`, `Local Neural STT`, `Local Neural TTS`, `Silero VAD`) locally under their respective open licenses (Apache-2.0, CC-BY-4.0, MIT). No model weights are claimed to be trained from scratch.

---

## Contact

- **Author:** Trevor Kising'u
- **Email:** trevorkisingu@gmail.com
- **GitHub:** https://github.com/Wizzit-254/Arch-Assistant-Repo
- **Website:** https://arch-ai.co.ke
