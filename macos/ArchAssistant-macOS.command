#!/bin/bash
#
# Arch Assistant v3.1.0 — macOS Guided Setup Script
# Installs Arch Desktop + Ollama local models + optional Nue voice companion into ~/Arch Assistant.
# For signed & notarized native .dmg builds, see https://github.com/Wizzit-254/Arch-Assistant-Repo/releases
#
set -euo pipefail

APP_VERSION="3.1.0"
REPO_TAG="v3.1.0"
RELEASE_BASE="https://github.com/Wizzit-254/Arch-Assistant-Repo/releases/download/${REPO_TAG}"
PAYLOAD_URL="${RELEASE_BASE}/Arch-Assistant-macOS-${APP_VERSION}.zip"
ELECTRON_VER="v35.2.0"
OLLAMA_URL="https://github.com/ollama/ollama/releases/download/v0.12.9/ollama-darwin.tgz"

say()  { printf "\n\033[1m%s\033[0m\n" "$1"; }
info() { printf "  %s\n" "$1"; }
die()  { printf "\nERROR: %s\n" "$1" >&2; exit 1; }

[[ "$(uname -s)" == "Darwin" ]] || die "This installer is for macOS only."
command -v curl >/dev/null || die "curl is required."
command -v python3 >/dev/null || die "python3 is required (install Xcode Command Line Tools: xcode-select --install)."

ARCH="$(uname -m)"
if [[ "$ARCH" == "arm64" ]]; then E_ARCH="arm64"; else E_ARCH="x64"; fi
ELECTRON_URL="https://github.com/electron/electron/releases/download/${ELECTRON_VER}/electron-${ELECTRON_VER}-darwin-${E_ARCH}.zip"

say "Arch Assistant ${APP_VERSION} — macOS Setup"
info "Detected architecture: ${ARCH} (darwin-${E_ARCH})"
info "Default install location: $HOME/Arch Assistant"
echo ""
read -r -p "Continue? [Y/n] " go
case "${go:-Y}" in [Yy]*) ;; *) exit 0;; esac

read -r -p "Install directory [$HOME/Arch Assistant]: " dest
DEST="${dest:-$HOME/Arch Assistant}"
mkdir -p "$DEST"
cd "$DEST"

say "Downloading Arch Assistant ${APP_VERSION} payload..."
curl -fL -C - --retry 5 --retry-delay 3 -o "Arch-Assistant-macOS.zip" "$PAYLOAD_URL" \
  || die "Failed to download ${PAYLOAD_URL}. Check internet or Releases page."

rm -rf "payload"
python3 -c "import zipfile; zipfile.ZipFile('Arch-Assistant-macOS.zip').extractall('payload')"

say "Downloading Electron ${ELECTRON_VER} (${E_ARCH})..."
curl -fL -C - --retry 5 --retry-delay 3 -o "electron.zip" "$ELECTRON_URL"
rm -rf "Arch.app" "Electron.app" __MACOSX
ditto -x -k "electron.zip" "."
mv "Electron.app" "Arch.app"
mkdir -p "Arch.app/Contents/Resources/app"
cp -R payload/Arch/* "Arch.app/Contents/Resources/app/"
cp -R payload/prompts "Arch.app/Contents/Resources/prompts" 2>/dev/null || true
cp payload/models.json payload/Config.json "Arch.app/Contents/Resources/" 2>/dev/null || true

say "Downloading Ollama for macOS..."
mkdir -p "$DEST/ollama"
curl -fL -C - --retry 5 --retry-delay 3 -o "ollama-darwin.tgz" "$OLLAMA_URL"
tar -xzf "ollama-darwin.tgz" -C "$DEST/ollama"
chmod +x "$DEST/ollama/ollama"

python3 - <<'EOF'
import plistlib
pl = "Arch.app/Contents/Info.plist"
with open(pl, "rb") as f:
    d = plistlib.load(f)
d["CFBundleName"] = "Arch Assistant"
d["CFBundleDisplayName"] = "Arch Assistant"
d["CFBundleIdentifier"] = "ke.co.archai.assistant"
d["NSMicrophoneUsageDescription"] = "Nue uses your microphone only while you actively invoke voice input."
d["NSScreenCaptureUsageDescription"] = "Nue inspects the active window only when you ask a screen question."
with open(pl, "wb") as f:
    plistlib.dump(d, f)
EOF

mkdir -p "$HOME/Applications"
ln -sfn "$DEST/Arch.app" "$HOME/Applications/Arch.app"
rm -f "electron.zip" "ollama-darwin.tgz" "Arch-Assistant-macOS.zip"
rm -rf "payload"

say "Done! Arch Assistant ${APP_VERSION} is installed in: $DEST"
info "Note: Because this script assembles Arch.app locally without an Apple Developer ID signature,"
info "on first launch right-click Arch.app in ~/Applications and choose Open."
