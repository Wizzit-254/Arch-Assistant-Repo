# Nue System Requirements & Troubleshooting

## Requirements
- **OS:** Windows 10 (2004+) or Windows 11 (64-bit)
- **CPU / RAM:** Intel Core i3 (12th gen or equivalent) or newer, 8 GB RAM minimum (16 GB recommended)
- **Storage:** ~1.2 GB free disk space (includes pre-installed Qwen3.5-0.8B text + vision, Moonshine 123M STT, and Kokoro-82M TTS)

## Quick Troubleshooting
- **Run System Check:** Open Settings -> System Check to verify your microphone, Moonshine 123M STT, Kokoro-82M TTS, Qwen3.5-0.8B local engine, Online Kilo status, and global hotkeys.
- **Pill Off-Screen:** Right-click the Nue system tray icon and choose **Show & Center Pill**.
- **Self-Test:** Run `Nue.exe --self-test` in a terminal to emit a full JSON diagnostic report.
- **Logs:** Startup and crash diagnostics are saved locally under `%LOCALAPPDATA%\Nue App\logs\`.
