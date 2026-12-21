# Nue System Requirements

**Release target:** Windows 10 (2004+) / Windows 11 (64-bit).

## Required
- 64-bit Windows 10 or Windows 11
- Working microphone accessible to desktop applications
- Intel Core i3 (12th gen or equivalent) or newer, 8 GB RAM minimum (16 GB recommended)
- ~1.2 GB free disk space (includes pre-installed Qwen3.5-0.8B text & vision, Moonshine 123M STT, and Kokoro-82M TTS)
- Standard non-administrator user account (no persistent elevation required)

## Pre-Installed Offline Stack (Zero Extra Downloads Required)
- **Local AI:** Qwen3.5-0.8B (Q4_K_S) + Qwen3.5-0.8B vision projector (`mmproj`) running on Vulkan GPU or CPU
- **Offline Speech-to-Text:** Parakeet TDT 0.6B v3 (int8 ONNX via `onnx_asr`, restored from E: backup)
- **Offline Text-to-Speech:** Kokoro-82M (int8 ONNX) with 10 built-in English voices
- **Online Enhancement:** Automatic Kilo Code online gateway when Wi-Fi is connected (can be disabled via Offline-Only Mode)
