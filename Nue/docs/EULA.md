# Nue End User License Agreement

**Effective Date:** December 27, 2026  
**Applies to:** Nue for Windows (v3.5.0)  
**Maintainer:** Trevor Kising'u (`trevorkisingu@gmail.com`) · https://arch-ai.co.ke

This agreement governs your installation and use of **Nue** for Windows. By installing or using Nue, you agree to these terms.

## 1. License
First-party source code for Nue is open-source under the MIT License (see `LICENSE` in the repository at https://github.com/Wizzit-254/Arch-Assistant-Repo). Bundled third-party runtimes and open-weight local models are governed by their respective licenses listed in `THIRD-PARTY-NOTICES.md`.

## 2. What Nue Does on Your Computer
Nue is a local-first, screen-aware voice and study companion. When instructed by you, Nue can transcribe speech locally, read the active window or screen on demand, speak responses aloud with instant voice barge-in, dictate text into focused inputs, and run user-supervised desktop actions.

Speech recognition and AI models can make mistakes. Always review and confirm actions before approving sensitive steps, and do not rely on Nue for medical, legal, financial, or safety-critical workflows.

## 3. Privacy, Microphone & Screen Boundaries
- Local speech-to-text, voice activity detection, text-to-speech, and local vision run on your device on loopback (`127.0.0.1`).
- Screen perception runs only on demand when requested; Nue does not save continuous screen recordings to disk.
- Visible indicators on the Nue pill show when Nue is listening or acting, and you can interrupt immediately by speaking or pressing the stop hotkey.
- See `PRIVACY.md` and https://arch-ai.co.ke/#privacy for full details.

## 4. Optional Online Features & Updater
Optional online model gateways only activate if you explicitly disable Offline-Only Mode and provide configuration. The bundled `updater.exe` checks `https://arch-ai.co.ke/downloads/updates.json` (or HTTP `HEAD` headers) to verify and apply clean updates while preserving your local models and settings.

## 5. No Warranty & Limitation of Liability
TO THE FULLEST EXTENT PERMITTED BY LAW, NUE IS PROVIDED "AS IS" AND "AS AVAILABLE," WITHOUT WARRANTIES OF ANY KIND. THE MAINTAINER IS NOT LIABLE FOR INDIRECT, INCIDENTAL, SPECIAL, OR CONSEQUENTIAL DAMAGES ARISING FROM USE OF THE SOFTWARE.

## 6. Contact
Email: trevorkisingu@gmail.com  
Repository: https://github.com/Wizzit-254/Arch-Assistant-Repo
