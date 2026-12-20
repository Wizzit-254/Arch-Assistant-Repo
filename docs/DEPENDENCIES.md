# Dependencies

Inventory of existing runtime and build dependencies for Arch & Nue. Update this file whenever new dependencies are added or upgraded.

## 1. Arch Desktop App (`Arch/package.json`)

| Package | Version | Role / Purpose | License |
| --- | --- | --- | --- |
| `electron` | `^45.2.3` | Desktop application shell (devDependency) | MIT |
| `electron-builder` | `^26.18.0` | Windows portable/installer packaging (devDependency) | MIT |

- App metadata: `arch-assistant` v`2.0.0`, license `MIT-0`.
- Bundled UI assets: `Arch/mathjax/` (MathJax rendering, Apache-2.0).

## 2. Rust Backend Workspace (`src/Cargo.toml`)

Workspace members (`edition = "2021"`, `resolver = "2"`):
- `nue_engine` (`v2.0.0`) — Unified Rust HTTP backend for Arch and Nue
- `nue_brain` (`v1.0.0`) — Ollama-compatible brain server (online/offline routing & live PC optimization)
- `nue_automation` (`v2.0.0`) — Mouse, keyboard, window, and screen control
- `nue_secure` (`v0.1.0`) — DPAPI-encrypted secrets and long-term memory
- `nue_system` (`v0.1.0`) — Native Windows API system inspection and optimization

| Crate | Version | Used By | Purpose | License |
| --- | --- | --- | --- | --- |
| `serde` | `1` (`derive`) | workspace, `nue_engine`, `nue_system`, `nue_secure` | Serialization/deserialization | MIT OR Apache-2.0 |
| `serde_json` | `1` | workspace, all 5 crates | JSON parsing and serialization | MIT OR Apache-2.0 |
| `reqwest` | `0.12` (`blocking`, `json`) | `nue_engine`, `nue_brain` | HTTP client for upstream/local APIs | MIT OR Apache-2.0 |
| `sha2` | `0.10` | `nue_engine` | SHA-256 hashing | MIT OR Apache-2.0 |
| `getrandom` | `0.2` | `nue_engine` | OS CSPRNG access | MIT OR Apache-2.0 |
| `base64` | `0.22` | `nue_engine` | Base64 encoding/decoding | MIT OR Apache-2.0 |
| `chrono` | `0.4` (`serde`) | `nue_engine` | Date/time handling | MIT OR Apache-2.0 |
| `flate2` | `1` | `nue_automation` | Deflate/zlib compression (PNG/screen capture) | MIT OR Apache-2.0 |
| `crc32fast` | `1` | `nue_automation` | Fast CRC32 checksums | MIT OR Apache-2.0 |

## 3. Local Model Runtime (`ollama/`)

| Component | Purpose | License |
| --- | --- | --- |
| Ollama (`ollama/ollama.exe`) | Local LLM inference server (`ollama_port`: `11435`) | MIT |

## 4. Nue Precompiled Voice & UI Runtime (`Nue/`)

Precompiled Nuitka binary (`Nue/Nue.exe`, `v0.3.0`, see `Nue/THIRD-PARTY-NOTICES.md` and `Nue/licenses/`):
- **UI:** PySide6 / Shiboken6 / Qt6 (LGPL-3.0)
- **Voice / Audio / ML:** `onnxruntime`, `onnx_asr`, `ctranslate2`, `_sounddevice_data`, `tokenizers`, `numpy`
- **Networking & Utilities:** `websockets`, `cryptography`, `psutil`, `Pillow` (`PIL`), `PyYAML` (`yaml`), `zstandard`, `certifi`, `winrt`

## 5. Installer & Packaging (`setup/`)

| Tool | Purpose | License |
| --- | --- | --- |
| Inno Setup 6 | Windows guided installer (`setup/installer/ArchAssistantSetup.iss`, `ArchSetup.iss`, `OllamaModelsSetup.iss`) | Inno Setup License |
| PowerShell / `cmd` scripts | Portable setup (`setup/SETUP.cmd`, `setup/Setup-Arch.ps1`) and backend build (`setup/installer/build_backends.ps1`) | Project |
| `@electron/asar` (npx build-time only) | Repacking `Arch/resources/app.asar` cleanly (not shipped at runtime) | MIT |
| `@electron/fuses` (npx build-time only) | Hardening Electron security fuses on `Arch/Arch.exe` (not shipped at runtime) | MIT |

## 6. v1.3 Dependency Delta

- **Runtime dependencies added:** None (`0` new Cargo crates, `0` new npm runtime packages).
- **Runtime dependencies removed:** None.
- **Build-time CLI tools used via `npx`:** `@electron/asar` (MIT) and `@electron/fuses` (MIT).
