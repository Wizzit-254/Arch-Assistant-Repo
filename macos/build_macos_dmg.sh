#!/usr/bin/env bash
# Arch + Nue macOS Desktop Builder (arm64 / x86_64)
# Must be executed on macOS (14+) with Xcode Command Line Tools, Rust, Node.js, and Python 3.12.
# For public release distribution, supply APPLE_ID, APPLE_TEAM_ID, APPLE_APP_SPECIFIC_PASSWORD,
# and CSC_LINK / CSC_KEY_PASSWORD (Apple Developer ID Application certificate).
set -euo pipefail

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "ERROR: macOS desktop build requires a macOS host (current OS: $(uname -s))." >&2
  exit 1
fi

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
ARCH_TARGET="${1:-$(uname -m)}"
case "$ARCH_TARGET" in
  arm64|aarch64) RUST_TARGET="aarch64-apple-darwin"; EB_ARCH="--arm64" ;;
  x86_64|x64)    RUST_TARGET="x86_64-apple-darwin";  EB_ARCH="--x64"   ;;
  *) echo "Unsupported arch: $ARCH_TARGET" >&2; exit 1 ;;
esac

echo "=== 1. Building Rust workspace for $RUST_TARGET ==="
rustup target add "$RUST_TARGET" >/dev/null 2>&1 || true
mkdir -p "$ROOT_DIR/backend-macos"
for crate in nue_engine nue_brain nue_secure nue_system nue_automation; do
  cargo build --release --target "$RUST_TARGET" --manifest-path "$ROOT_DIR/src/$crate/Cargo.toml"
  cp "$ROOT_DIR/src/target/$RUST_TARGET/release/$crate" "$ROOT_DIR/backend-macos/$crate"
  chmod +x "$ROOT_DIR/backend-macos/$crate"
done

echo "=== 2. Packaging Nue.app (Moonshine 123M STT + Kokoro-82M TTS) ==="
python3 -m pip install --quiet pyinstaller PySide6 moonshine-voice kokoro-onnx onnxruntime sounddevice numpy scipy pillow psutil requests
python3 -m PyInstaller \
  --noconfirm --clean --windowed \
  --name "Nue" \
  --paths "$ROOT_DIR/src" \
  --add-data "$ROOT_DIR/Nue/assets:assets" \
  --add-data "$ROOT_DIR/Nue/runtime/speech:runtime/speech" \
  --distpath "$ROOT_DIR/dist-macos/nue" \
  "$ROOT_DIR/src/nue_launcher.py"

echo "=== 3. Packaging Arch Assistant DMG with Electron Builder ==="
(cd "$ROOT_DIR/Arch" && npx --yes electron-builder --mac dmg $EB_ARCH --config "$ROOT_DIR/macos/electron-builder-mac.yml")

DMG_FILE="$(ls -t "$ROOT_DIR/dist-macos"/*.dmg | head -n 1)"
echo "Built DMG: $DMG_FILE"

if [[ -n "${APPLE_ID:-}" && -n "${APPLE_TEAM_ID:-}" && -n "${APPLE_APP_SPECIFIC_PASSWORD:-}" ]]; then
  echo "=== 4. Submitting for Apple Notarization & Stapling ==="
  xcrun notarytool submit "$DMG_FILE" \
    --apple-id "$APPLE_ID" \
    --team-id "$APPLE_TEAM_ID" \
    --password "$APPLE_APP_SPECIFIC_PASSWORD" \
    --wait
  xcrun stapler staple "$DMG_FILE"
  spctl --assess --type open --context context:primary-signature -v "$DMG_FILE"
  echo "Notarized and stapled: $DMG_FILE"
else
  echo "WARNING: Apple Developer ID / notarytool credentials not set."
  echo "Artifact is UNSIGNED development build — NOT cleared for public release."
fi

shasum -a 256 "$DMG_FILE" > "${DMG_FILE}.sha256"
cat "${DMG_FILE}.sha256"
