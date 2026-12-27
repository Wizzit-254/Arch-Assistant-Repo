# Full Codebase Review (docs/REVIEW.md)

- **Branch:** `work/v1.3-upgrade` | **Baseline tag:** `baseline-20261220`
- **Date:** 2026-12-20 | **Host:** Windows 11 Pro (Intel Core i3-1215U, 8 GB RAM, iGPU, SSD)
- **Total tracked files inventoried:** 369 (plus new untracked v1.3 additions staged for commit)

## 1. Automated Verification & Security Gates
- `cargo check --workspace`: **PASS** (0 warnings, 0 errors)
- `cargo test --workspace`: **PASS** (113 passed, 0 failed: `nue_engine` 101, `nue_brain` 10, `nue_secure` 2)
- `node --check` on `Arch/main.js`, `Arch/preload.js`, and 4 inline scripts in `Arch/index.html`: **PASS**
- `python -m py_compile` on all 13 Python files in `src/nue_app/` + `src/nue_launcher.py`: **PASS**
- `Nue\Nue.exe --self-test` (frozen standalone binary): **PASS** (`ok: true`, 8/8 checks)
- `python tests/voice-offline/run_voice_eval.py`: **PASS** (10/10 Kokoro voices, Moonshine 123M clean WER 3.7%, +20 dB pink 0.0%, +10 dB fan 0.0%, +5 dB white 1.8%)
- `python tests/answer-eval/run_eval.py --dry-run` (50 prompts) & `tests/coding-eval/run_coding_eval.py --dry-run` (10 tasks): **PASS**
- Secret pattern scan across tracked repo: **PASS** (0 leaked credentials)
- Spotless preservation (`git diff baseline-20261220 -- src/nue_engine/src/spotify.rs`): **PASS** (0 bytes changed)
- Arch voice boundary (Moonshine/Kokoro references in `Arch/`): **PASS** (0 matches)

## 2. Key Confirmed Defects Found & Fixed During Review
| Severity | Location | Finding | Fix & Verification |
| --- | --- | --- | --- |
| HIGH | `Arch/Arch.exe` | Electron security fuses (`RunAsNode`, `EnableNodeOptionsEnvironmentVariable`, `EnableNodeCliInspectArguments`) were enabled and `OnlyLoadAppFromAsar` was disabled. | Flipped 5 fuses via `@electron/fuses` and verified live launch. |
| HIGH | `src/nue_app/tts_kokoro.py` | `onnxruntime-directml` raised `80070057` on Kokoro `ConvTranspose` on Intel iGPU. | Pinned `CPUExecutionProvider` via `Kokoro.from_session`; all 10 voices verified. |
| HIGH | `src/nue_launcher.py` | PyInstaller frozen `main.py` raised relative-import `ImportError`. | Added package-safe `src/nue_launcher.py` entrypoint; `Nue\Nue.exe --self-test` passed. |
| MEDIUM | `src/nue_engine/src/optimize.rs` | `ram_free_delta_gb` / `disk_free_delta_gb` had missing parentheses in delta arithmetic, and temp cleanup lacked reversible quarantine. | Fixed delta math, added reversible quarantine + `undo_journal.json` + `POST /api/opt/rollback`, unit-tested. |
| MEDIUM | `website/index.html` (live `arch-ai.co.ke`) | Corrupted leading `?` character before `<!doctype html>` and `upgrade-insecure-requests` meta CSP warning. | Stripped leading `?`, cleaned CSP meta tag, preserved all Section 2.4 guardrails. |
| MEDIUM | `setup/installer/ArchAssistantSetup.iss` | Previously required admin and installed global Python/Node/Rust developer toolchains. | Switched to per-user default, removed dev toolchains, bundled Microsoft-signed `vc_redist.x64.exe` + frozen `Nue` + hardened `Arch`. |
| HIGH | `Arch/index.html` & `src/nue_engine/src/main.rs` | `readAttachFiles()` read PNG/JPG files with `readAsText()` and pasted raw binary bytes into user bubbles; offline Ollama lacked multimodal conversion. | Read images as `DataURL` with Canvas compression, render `<img>` previews with lightbox & Antigravity-style pinned file chips, forward `image_url` to online Nemotron VL and offline Ollama/Windows OCR. |
| HIGH | `src/nue_app/{config,backend_bridge,desktop_agent,ui}.py` | Nue defaulted to `offline_only=True`, lacked DPAPI session-token auth & auto-spawn for `nue_engine.exe`, had a wide rectangular bar instead of the HeyNixi floating pill, and cut off speech on 450 ms pauses. | Reverted UI to compact HeyNixi obsidian pill (`272×66`), added DPAPI-authenticated `EngineBridge`, upgraded compound/LLM desktop actions, increased VAD hangover to 1250 ms + 480 ms continuation merge + stutter/punctuation cleaner, pre-warmed Kokoro-82M for instant TTS. |
| MEDIUM | `prompts/answer-policy.md`, `Arch/index.html`, `nue_engine`, `nue_app` | Online and offline models emitted raw Markdown asterisks (`**`, `*`) displayed literally in prose. | Added plain-English rules in prompts and code/math-safe prose sanitizers across Arch and Nue (verified 0 asterisks online & offline). |
| MEDIUM | `.github/workflows/build-macos-ios.yml` | `swiftc -typecheck` rejected `@main` without `-parse-as-library`. | Added `-parse-as-library`; GitHub Actions run `50635097094` passed BOTH `verify-ios-source` and `build-macos-dmg` (`ArchAssistant-3.1.0-macOS-arm64.dmg`). |
| INFO | `packaging/runtime-dependencies.json` | `kokoro-onnx` loads eSpeak NG (GPL-3.0) dynamically for G2P. | Retained `Nue/licenses/GPL-3.0.txt` and documented compliance review for owner. |

## 3. First-Party Module Verdicts
- `Arch/main.js`, `Arch/preload.js`, `Arch/index.html` — **KEEP / OPTIMIZED** (GitHub Skills removed, Deep Think/Offline controls, Agent Manager & Optimization panel wired, ASAR repacked)
- `src/nue_engine/src/{net,main,openai_compat,context,workspace,cowork,optimize,policy}.rs` — **KEEP / OPTIMIZED** (Zero-egress gate, workspace engine, reversible optimization, deterministic Tier 0–3 policy & JSONL audit log)
- `src/nue_engine/src/spotify.rs` — **KEEP (UNTOUCHED)** (Spotless playback preserved)
- `src/nue_app/*.py`, `src/nue_launcher.py` — **KEEP / NEW FIRST-PARTY** (Replaces closed Nuitka binary with Moonshine 123M STT, Kokoro-82M 10-voice TTS, Skydive desktop agent & macOS adapter)
- `macos/*`, `ios/ArchNueCompanion/*`, `.github/workflows/build-macos-ios.yml` — **KEEP / NEW** (macOS/iOS source & CI ready; native Apple compilation/notarization requires macOS host + Apple certs)
- `Nue/onnx_asr`, `Nue/ctranslate2`, legacy Nuitka DLLs — **DELETED** (Replaced by verified Moonshine 123M + Kokoro-82M frozen runtime)
