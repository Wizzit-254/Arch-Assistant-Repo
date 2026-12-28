# Nue Troubleshooting

## Nue does not appear or fails to start

- Check the top-center of your primary monitor for the floating obsidian pill and check the Windows system tray for the Nue icon.
- Launching `Nue.exe` twice brings the existing instance to the foreground rather than starting a duplicate process.
- Inspect local logs under `%LOCALAPPDATA%\Nue App\logs` (or `%LOCALAPPDATA%\Arch\logs`).
- Verify the local engine is reachable on `127.0.0.1:9332` (`GET /api/health`).

## Voice listening or dictation does not insert text

- Ensure the target text field (Notepad, Word, IDE, browser) has the cursor focused before activating **Dictate**.
- In Windows Settings → Privacy & security → Microphone, allow desktop apps to access the microphone and verify your default input device.
- Speak naturally; Silero VAD detects speech onset and cuts off Local Neural TTS narration immediately when you interrupt.

## Screen understanding or offline model is slow

- On 8 GB CPU-only laptops, the first screen-understanding request lazily loads `Nue-Vision-0.8B` (`nue_vision.exe`) and takes a few seconds to warm up; subsequent turns are faster.
- The vision sidecar automatically unloads after 180 seconds of inactivity to keep RAM free for other study apps.

## Updating Nue

Run `backend\updater.exe --app nue` (or launch the bundled updater from the install directory). It verifies downloads before touching your existing install, preserves local models and user history, and automatically rolls back if an update fails.

## Contact

- GitHub: https://github.com/Wizzit-254/Arch-Assistant-Repo
- Email: trevorkisingu@gmail.com
