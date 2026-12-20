#!/usr/bin/env bash
# Builds a genuine native macOS drag-to-Applications .dmg package containing:
#   - Arch Assistant.app (Electron macOS + native macOS backend + prompts + models.json)
#   - Nue.app (frozen PySide6 + Moonshine 123M STT + Kokoro-82M 10-voice TTS + macOS adapter)
#   - /Applications drag-install symlink
# Must run on macOS (e.g. GitHub Actions macos-15 runner or local Apple Silicon/Intel Mac).
set -euo pipefail

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "ERROR: macOS .dmg build requires macOS (current OS: $(uname -s))." >&2
  exit 1
fi

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
APP_VERSION="${APP_VERSION:-3.1.0}"
ARCH_TARGET="${1:-$(uname -m)}"
case "$ARCH_TARGET" in
  arm64|aarch64) E_ARCH="arm64" ;;
  x86_64|x64)    E_ARCH="x64"   ;;
  *) echo "Unsupported arch: $ARCH_TARGET" >&2; exit 1 ;;
esac

ELECTRON_VER="v35.2.0"
DIST_DIR="$ROOT_DIR/dist-macos"
STAGE_DIR="$DIST_DIR/dmg-stage"
rm -rf "$DIST_DIR"
mkdir -p "$STAGE_DIR"

echo "=== 1. Downloading Electron $ELECTRON_VER (darwin-$E_ARCH) ==="
curl -fL --retry 5 -o "$DIST_DIR/electron.zip" \
  "https://github.com/electron/electron/releases/download/${ELECTRON_VER}/electron-${ELECTRON_VER}-darwin-${E_ARCH}.zip"
ditto -x -k "$DIST_DIR/electron.zip" "$DIST_DIR/electron-unpacked"
mv "$DIST_DIR/electron-unpacked/Electron.app" "$STAGE_DIR/Arch Assistant.app"

APP_RES="$STAGE_DIR/Arch Assistant.app/Contents/Resources/app"
mkdir -p "$APP_RES"
for item in index.html main.js preload.js package.json chats.json Arch.ico mathjax; do
  cp -R "$ROOT_DIR/Arch/$item" "$APP_RES/"
done
cp -R "$ROOT_DIR/prompts" "$STAGE_DIR/Arch Assistant.app/Contents/Resources/prompts"
cp "$ROOT_DIR/models.json" "$ROOT_DIR/Config.json" "$STAGE_DIR/Arch Assistant.app/Contents/Resources/"
cp "$ROOT_DIR/macos/arch_mac_backend.py" "$STAGE_DIR/Arch Assistant.app/Contents/Resources/arch_mac_backend.py"
chmod +x "$STAGE_DIR/Arch Assistant.app/Contents/Resources/arch_mac_backend.py"

python3 - "$STAGE_DIR/Arch Assistant.app/Contents/Info.plist" "$APP_VERSION" <<'EOF'
import plistlib, sys
pl, ver = sys.argv[1], sys.argv[2]
with open(pl, "rb") as f:
    d = plistlib.load(f)
d["CFBundleName"] = "Arch Assistant"
d["CFBundleDisplayName"] = "Arch Assistant"
d["CFBundleIdentifier"] = "ke.co.archai.assistant"
d["CFBundleShortVersionString"] = ver
d["CFBundleVersion"] = ver
d["NSMicrophoneUsageDescription"] = "Nue uses your microphone only when you actively invoke voice input or dictation."
d["NSScreenCaptureUsageDescription"] = "Nue inspects the active window only when you ask a screen question."
with open(pl, "wb") as f:
    plistlib.dump(d, f)
EOF

echo "=== 2. Building Nue.app (Moonshine 123M STT + Kokoro-82M 10-voice TTS) ==="
python3 -m pip install --quiet --upgrade pip
python3 -m pip install --quiet pyinstaller PySide6 moonshine-voice kokoro-onnx onnxruntime sounddevice numpy scipy pillow psutil requests
python3 -m PyInstaller \
  --noconfirm --clean --windowed \
  --name "Nue" \
  --paths "$ROOT_DIR/src" \
  --collect-all moonshine_voice \
  --collect-all kokoro_onnx \
  --collect-all espeakng_loader \
  --collect-all phonemizer \
  --collect-submodules nue_app \
  --exclude-module torch --exclude-module transformers --exclude-module matplotlib \
  --exclude-module PySide6.QtWebEngine --exclude-module PySide6.QtWebEngineCore --exclude-module PySide6.QtWebEngineWidgets \
  --distpath "$DIST_DIR/nue-dist" \
  "$ROOT_DIR/src/nue_launcher.py"
cp -R "$DIST_DIR/nue-dist/Nue.app" "$STAGE_DIR/Nue.app"

echo "=== 3. Creating drag-to-Applications symlink & packaging .dmg ==="
ln -s /Applications "$STAGE_DIR/Applications"

DMG_NAME="ArchAssistant-${APP_VERSION}-macOS-${E_ARCH}.dmg"
DMG_PATH="$DIST_DIR/$DMG_NAME"

# Sign if Apple Developer ID is provided; otherwise ad-hoc sign for local testing
if [[ -n "${APPLE_SIGN_IDENTITY:-}" ]]; then
  codesign --force --deep --options runtime --entitlements "$ROOT_DIR/macos/entitlements.mac.plist" \
    --sign "$APPLE_SIGN_IDENTITY" --timestamp "$STAGE_DIR/Arch Assistant.app"
  codesign --force --deep --options runtime --entitlements "$ROOT_DIR/macos/entitlements.mac.plist" \
    --sign "$APPLE_SIGN_IDENTITY" --timestamp "$STAGE_DIR/Nue.app"
else
  codesign --force --deep --sign - "$STAGE_DIR/Arch Assistant.app" || true
  codesign --force --deep --sign - "$STAGE_DIR/Nue.app" || true
fi

hdiutil create -volname "Arch Assistant ${APP_VERSION}" \
  -srcfolder "$STAGE_DIR" \
  -ov -format UDZO \
  "$DMG_PATH"

if [[ -n "${APPLE_ID:-}" && -n "${APPLE_TEAM_ID:-}" && -n "${APPLE_APP_SPECIFIC_PASSWORD:-}" && -n "${APPLE_SIGN_IDENTITY:-}" ]]; then
  codesign --force --sign "$APPLE_SIGN_IDENTITY" --timestamp "$DMG_PATH"
  xcrun notarytool submit "$DMG_PATH" \
    --apple-id "$APPLE_ID" \
    --team-id "$APPLE_TEAM_ID" \
    --password "$APPLE_APP_SPECIFIC_PASSWORD" \
    --wait
  xcrun stapler staple "$DMG_PATH"
  spctl --assess --type open --context context:primary-signature -v "$DMG_PATH"
fi

shasum -a 256 "$DMG_PATH" > "${DMG_PATH}.sha256"
echo "BUILT DMG: $DMG_PATH"
cat "${DMG_PATH}.sha256"
