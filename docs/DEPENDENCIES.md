# Dependencies & Third-Party Components

Accurate inventory of runtime and build dependencies actually present on disk for **Arch** and **Nue**.

## 1. Arch Desktop App (`Arch/`)

- **Shell:** Electron (`^45.2.3`, MIT) with security fuses hardened and UI packed into `Arch/resources/app.asar`.
- **Math & Typography:** Bundled MathJax 3 (`Arch/mathjax/`, Apache-2.0) and local font files (`Arch/fonts/`: Inter, New Computer Modern, Source Serif 4, STIX Two Text) for 100% offline math rendering.

## 2. Native Rust Backend Workspace (`src/Cargo.toml`)

Workspace crates (`edition = "2021"`, `resolver = "2"`):
- `nue_engine` (`backend/nue_engine.exe`) — Unified HTTP backend (`127.0.0.1:9332`), local `llama.cpp` orchestrator, pedagogical skill router, zero-egress offline gate, safety policy engine.
- `nue_brain` (`backend/nue_brain.exe`) — Local OpenAI/chat compatibility bridge (`127.0.0.1:11434`) for Nue.
- `nue_helper` (`backend/nue_helper.exe`) — Native Windows screen, UI Automation, and input helper for Nue.
- `nue_automation` (`backend/nue_automation.exe`) — Low-level window, keyboard, mouse, and screenshot utilities.
- `nue_secure` (`backend/nue_secure.exe`) — Windows DPAPI credential encryption and local memory store.
- `nue_system` (`backend/nue_system.exe`) — Read-only Windows diagnostics and reversible cleanup utilities.
- `nue_tts` (`backend/nue_tts.exe`) — Native speech helper bridge.
- `nue_updater` (`backend/updater.exe`) — Standalone self-relocating atomic updater for Arch and Nue.

Core Rust crates: `serde`, `serde_json`, `reqwest` (`blocking`, `json`), `sha2`, `getrandom`, `base64`, `chrono`, `flate2`, `crc32fast`.

## 3. Local Inference & Speech Runtimes (`Nue/runtime/`)

| Component | Runtime / Format | License | Used By |
| --- | --- | --- | --- |
| `llama.cpp` (`ncore-server-impl.dll`, `nue_vision.exe`) | Native C++ CPU AVX2 local LLM & multimodal server | MIT | Arch & Nue |
| `Canto-Fennec-1.7B.gguf` (`1.11 GB`) | GGUF Q4_K_M (`Canto-Fennec-1.7B.gguf (local open-weight 1.7B)`) | Apache-2.0 | Arch (Canto & Fennec) |
| `Lithos-Math-1.5B.gguf` (`896 MB`) | GGUF IQ4_XS (`Lithos-Math-1.5B.gguf (local open-weight 1.5B math specialist)`) | Apache-2.0 | Arch (Lithos) |
| `Nue-Vision-0.8B.gguf` + `mmproj-F16.gguf` (`710 MB`) | GGUF Q4_K_S + F16 vision projector | Apache-2.0 | Nue (offline text & vision) |
| Local Neural STT (`660 MB`) | INT8 ONNX (`onnx_asr` / `onnxruntime`) | CC-BY-4.0 | Nue (offline STT) |
| Silero VAD (`1.8 MB`) | ONNX (`onnxruntime`) | MIT | Nue (voice activity detection) |
| Local Neural TTS (`354 MB`) | FP32 ONNX (`local-tts-onnx`, `CPUExecutionProvider`) | Apache-2.0 / MIT (eSpeak NG G2P: GPL-3.0) | Nue (offline TTS) |

## 4. Packaging & Installers (`setup/installer/`)

- **Inno Setup 6:** Builds two independent standalone `< 2.0 GiB` Windows x64 installers (`ArchOnlySetup.iss` -> `ArchAssistantSetup-x64.exe` and `NueOnlySetup.iss` -> `NueSetup-x64.exe`).
- **Microsoft VC++ 2015–2022 x64 Redistributable:** Installed silently if not already present.
- **Portable Python 3.12 (`python-bundle.zip`, Nue only):** Extracted silently during Nue installation so end users never need Python installed globally.
- **Build-time tools (not shipped at runtime):** Rust `cargo`, `@electron/asar` (MIT).
