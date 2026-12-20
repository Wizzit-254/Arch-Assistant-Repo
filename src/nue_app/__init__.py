"""Nue Desktop Assistant — First-party offline-capable voice & desktop companion.

All Moonshine STT, Kokoro-82M TTS, DSP/VAD/AEC, and Nue companion UI code
lives exclusively inside this package (strictly isolated from Arch).
"""

APP_NAME = "Nue"
APP_VERSION = "1.3.0"
APP_IDENTIFIER = "com.nue.desktop"

DEFAULT_ENGINE_URL = "http://127.0.0.1:9332"
DEFAULT_BRAIN_URL = "http://127.0.0.1:11434"
DEFAULT_VOICE_ID = "af_heart"
DEFAULT_CUSTOM_VOCAB = ["Arch", "Nue", "Spotless", "Antigravity"]

__all__ = [
    "APP_NAME",
    "APP_VERSION",
    "APP_IDENTIFIER",
    "DEFAULT_ENGINE_URL",
    "DEFAULT_BRAIN_URL",
    "DEFAULT_VOICE_ID",
    "DEFAULT_CUSTOM_VOCAB",
]
