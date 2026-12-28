# Third-Party Licenses & Notices — Arch & Nue (v3.5.0)

Arch & Nue first-party source code is licensed under the **MIT License** (see [`LICENSE`](../LICENSE)).  
The standalone installers also bundle the following open-source runtimes, libraries, and open-weight models under their respective licenses:

| Component | Purpose | License |
| --- | --- | --- |
| **Electron / Chromium** | Desktop shell for Arch | MIT / BSD-3-Clause |
| **MathJax v3** | Offline LaTeX & mathematical typesetting | Apache-2.0 |
| **Rust std, Tokio, Axum, Reqwest, Serde, Rusqlite** | Native local engine (`nue_engine.exe`) & atomic updater (`updater.exe`) | MIT / Apache-2.0 |
| **llama.cpp & ggml** (`ncore-server-impl.dll`, `nue_vision.exe`) | Native local GGUF inference (CPU AVX2 / Vulkan) | MIT |
| **LLVM OpenMP Runtime** (`libomp.dll`) | Parallel CPU inference runtime | Apache-2.0 WITH LLVM-exception |
| **PySide6** | Desktop floating pill UI for Nue | LGPL-3.0 |
| **onnx-asr & ONNX Runtime** | Local speech-to-text & voice activity inference | MIT |
| **Local Neural STT (INT8 ONNX)** (INT8 ONNX) | Offline speech recognition | CC-BY-4.0 |
| **Silero VAD** (`silero_vad.onnx`) | Local voice activity detection & instant barge-in | MIT |
| **Local Neural TTS** (ONNX) | Local neural text-to-speech (`nue_tts.exe`) | Apache-2.0 |
| **eSpeak NG** | Local phonemization for Local Neural TTS | GPL-3.0-or-later |
| **Local Open-Weight GGUF Models** (`Canto-Fennec-1.7B.gguf`, `Lithos-Math-1.5B.gguf`, `Nue-Vision-0.8B.gguf` + `mmproj`) | Offline text, math, and screen-vision inference | Apache-2.0 |

### Attribution Notices
- Speech recognition uses **Local Neural STT (INT8 ONNX)**, licensed under **CC-BY-4.0**.
- Local voice activity detection uses **Silero VAD**, licensed under the **MIT License**.
- Local neural text-to-speech uses **Local Neural TTS** (Apache-2.0) with **eSpeak NG** phonemization (GPL-3.0-or-later).
- Local GGUF inference uses **llama.cpp / ggml**, licensed under the **MIT License**.
