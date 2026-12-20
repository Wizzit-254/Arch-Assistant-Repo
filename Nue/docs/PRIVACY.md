# Nue Privacy Notice

- **Isolated Local Data:** All Nue conversations, tasks, notes, habits, reminders, memories, routines, personal dictionary entries, and snippets are stored locally on your PC under `%LOCALAPPDATA%\Nue App\nue.db`. Nue never mixes its history with Arch.
- **Offline-First Speech:** Offline speech recognition (Moonshine English Small Streaming 123M) and offline voice synthesis (Kokoro-82M) run 100% locally on your device. Raw microphone audio is processed in memory and is never saved to disk or uploaded.
- **Offline-Only Mode:** When Offline-Only Mode is enabled in Settings, Nue enforces a central loopback-only egress gate and uses only the pre-installed local Qwen3.5-0.8B text & vision model with zero outbound internet connections.
- **Screen Privacy Blocklist:** Nue automatically blocks screen capture and OCR on password managers (1Password, Bitwarden, KeePass, LastPass, Dashlane, Keeper, Enpass, NordPass, ProtonPass), private/incognito browser windows, and Windows UAC/lock screens.
- **Data Control:** You can export all local Nue data to JSON or permanently clear all local Nue data at any time from Settings -> AI & Privacy.
