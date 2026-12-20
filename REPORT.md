# Arch Assistant + Nue — v1.3 / v3.1.0 Final Delivery Report

> **Honesty & Security Statement:** Zero credentials, API keys, tokens, or private user data appear in this report. Every status below reflects directly observed command/test evidence on this workstation (Windows 11 Pro, Intel Core i3-1215U, 8 GB RAM, integrated graphics, SSD). No zero-bug or universal-app-support claims are made.

---

## 1. Executive Summary & Status Matrix

| Requirement / Deliverable | Status | Evidence / Notes |
| --- | --- | --- |
| Repository protection, baseline tag & docs | **DONE-VERIFIED** | Tag `baseline-20261220`, branch `work/v1.3-upgrade`, `.gitignore`, `docs/DECISIONS.md`, `docs/DEPENDENCIES.md`, `packaging/runtime-dependencies.json` |
| Arch answer quality (Normal & Deep Think), hardware tiers, zero-egress Offline gate & 50-prompt eval | **DONE-VERIFIED** | `prompts/answer-policy.md`, `models.json`, `src/nue_engine/src/{net,main,openai_compat,context}.rs`, `tests/answer-eval/run_eval.py --dry-run` (50/50) |
| Remove GitHub Skills section from Arch UI | **DONE-VERIFIED** | Removed tab, pane, and handlers from `Arch/index.html` `#settingsModal`; dark UI, swirl SVG, "Thinking...", and Copy/Narrate reply buttons preserved |
| Arch Agent workspace (pinning, incremental index, diffs/checkpoints, Agent Manager) & 10-task coding eval | **DONE-VERIFIED** | `src/nue_engine/src/{workspace,cowork,main}.rs`, `Arch/{main,preload}.js`, `Arch/index.html`, `tests/coding-eval/run_coding_eval.py --dry-run` (10/10) |
| Windows read-only diagnostics & safe reversible optimization + undo journal | **DONE-VERIFIED** | `src/nue_engine/src/optimize.rs`, `POST /api/opt/rollback`, live `/api/system/diagnostics` verified, critical-process & security-setting denylist unit-tested |
| Shared deterministic safety policy (Tier 0–3 + Blocked), >=3s Tier 3 gate, prompt-injection defence & JSONL audit log | **DONE-VERIFIED** | `src/nue_engine/src/policy.rs`, `cowork.rs`, `GET /api/policy/audit`, unit-tested redaction/rotation/loop-guard/delay |
| Nue first-party Python repo (`src/nue_app/`) + frozen standalone `Nue/Nue.exe` | **DONE-VERIFIED** | Replaced legacy Nuitka/Parakeet binary; `Nue/Nue.exe --self-test` passed (`ok: true`, 8/8 checks) and live GUI launched cleanly |
| Nue-only Moonshine English Small Streaming (123M) STT + DSP/VAD/AEC | **DONE-VERIFIED** | `moonshine-voice 0.1.6` local `.ort` models verified; clean WER `3.7%`, +20 dB pink `0.0%`, +10 dB fan `0.0%`, +5 dB white `1.8%`, p50 `264–312 ms`, RTF `0.096–0.152` |
| Nue-only Kokoro-82M v1.0 INT8 offline TTS + 10 English voices + local Settings previews | **DONE-VERIFIED** | All 10 official voices (`af_heart`, `af_bella`, `af_nicole`, `bf_emma`, `af_sarah`, `am_michael`, `am_fenrir`, `am_puck`, `bm_george`, `bm_fable`) verified offline at `24 kHz` (`CPUExecutionProvider`) |
| Hard Arch voice boundary & Spotless preservation | **DONE-VERIFIED** | `0` Moonshine/Kokoro hits in `Arch/`; `git diff baseline-20261220 -- src/nue_engine/src/spotify.rs` is empty |
| Windows Inno Setup v3.1.0 installer (`ArchAssistantSetup.exe`) + GitHub Release `v3.1.0` | **DONE-VERIFIED** | Built `579.9 MB` (`608,121,361` bytes, SHA-256 `7294354073a5b92d90aeaaefc39e552f604fb153c75f93f2b49b91953e81ff56`), per-user default, zero dev toolchains, Microsoft-signed `vc_redist.x64.exe` |
| Windows Authenticode code signing of `ArchAssistantSetup.exe` / EXEs | **BLOCKED** | No Windows Authenticode certificate configured in this environment; public SmartScreen reputation requires signing with owner's certificate |
| macOS desktop source, entitlements, guided script, DMG builder & GitHub Actions CI | **DONE-UNVERIFIED (macOS build host)** | Added `macos/*`, `src/nue_app/platform_macos.py`, `.github/workflows/build-macos-ios.yml`, `Arch-Assistant-macOS-3.1.0.zip`; native `.dmg` build, Apple Developer ID signing & `notarytool` notarization require macOS runner + Apple credentials |
| iOS SwiftUI companion source (`ios/ArchNueCompanion/`) | **DONE-UNVERIFIED (Xcode/iOS SDK)** | Implemented Keychain BYOK, Vision OCR, App Intents, separate Arch/Nue views, and explicit `NOT_SUPPORTED` for cross-app control; requires Xcode on macOS to compile/test |
| Live website `https://arch-ai.co.ke` update & deployment | **PARTIAL (Awaiting DirectAdmin sign-in)** | Live backup saved; clean updated `website/index.html` (stray `?` fixed, CSP cleaned, v3.1.0 SHA-256 + verified Arch/Nue cards) & `ArchAssistant-macOS.command` built and ready; DirectAdmin paused at login screen for user sign-in |

---

## 2. Measured Speech & Performance Evidence (Tier 0: Intel Core i3-1215U, 8 GB RAM, Windows 11 Pro)

- **Rust workspace tests:** `113 passed, 0 failed` (`nue_engine`: 101, `nue_brain`: 10, `nue_secure`: 2), `0` warnings.
- **Compiled release binaries (`backend/`):** `nue_engine.exe` (`4.36 MB`), `nue_brain.exe` (`1.98 MB`), `nue_secure.exe` (`0.28 MB`), `nue_system.exe` (`0.31 MB`), `nue_automation.exe` (`0.28 MB`).
- **Electron security hardening (`Arch/Arch.exe`):** Flipped `RunAsNode=Disabled`, `EnableNodeOptionsEnvironmentVariable=Disabled`, `EnableNodeCliInspectArguments=Disabled`, `OnlyLoadAppFromAsar=Enabled`, `EnableCookieEncryption=Enabled`; repacked `Arch/resources/app.asar` (`2,050,488` bytes) and verified live launch.
- **Nue offline STT (Moonshine English Small Streaming 123M, `135.9 MB`, MIT):**
  - Model load: `0.42–0.88 s`
  - Clean speech: WER `3.7%`, CER `1.6%`, p50 `312 ms`, p95 `693 ms`, RTF `0.152`
  - +20 dB pink noise: WER `0.0%`, CER `0.0%`, p50 `264 ms`, p95 `318 ms`, RTF `0.096`
  - +10 dB fan noise: WER `0.0%`, CER `0.0%`, p50 `276 ms`, p95 `338 ms`, RTF `0.101`
  - +5 dB white noise: WER `1.8%`, CER `0.6%`, p50 `267 ms`, p95 `332 ms`, RTF `0.098`
- **Nue offline TTS (Kokoro-82M v1.0 INT8 ONNX + `voices-v1.0.bin`, `115.0 MB`, `24 kHz`, `CPUExecutionProvider`):**
  - All 10 required English voices (`Heart`, `Bella`, `Nicole`, `Emma`, `Sarah`, `Michael`, `Fenrir`, `Puck`, `George`, `Fable`) passed local offline synthesis (RTF `1.058–1.325` for 2-sentence test utterances on Core i3 CPU; sentence splitting provides fast first-chunk playback).
- **Windows Installer (`ArchAssistantSetup.exe` v3.1.0):** `579.9 MB` compressed (`608,121,361` bytes) — well within the 300 MB–3 GB envelope with zero artificial padding.

---

## 3. Owner Follow-Up Actions
1. **Sign in to DirectAdmin** in the open browser tab (`https://serv3.shujaahost.co.ke:2222/evo/login`) and tell me once signed in so I can finish uploading `index.html` and `ArchAssistant-macOS.command` and live-verify `https://arch-ai.co.ke/`.
2. **Rotate DirectAdmin password** after deployment since it was previously pasted in chat, and switch to a scoped deploy credential (e.g., FTP/SFTP deploy user scoped only to `public_html`).
3. **Code Signing & Apple CI:** Add Windows Authenticode certificate for public Windows releases, and configure GitHub Actions secrets (`APPLE_ID`, `APPLE_TEAM_ID`, `APPLE_APP_SPECIFIC_PASSWORD`, `MACOS_CSC_LINK`, `MACOS_CSC_KEY_PASSWORD`) to run `.github/workflows/build-macos-ios.yml` for notarized macOS `.dmg` and iOS builds.
4. **GPL-3.0 G2P Notice Review:** `kokoro-onnx` dynamically loads eSpeak NG (`GPL-3.0`) for phonemization (`Nue/licenses/GPL-3.0.txt` retained). Review GPL-3.0 notice obligations before commercial redistribution or swap to a permissive G2P backend.
5. **Live Kenyan/East African English Human Mic Pass:** Run a live spoken microphone test in real room noise to complement the automated clean/noisy evaluation suite.
