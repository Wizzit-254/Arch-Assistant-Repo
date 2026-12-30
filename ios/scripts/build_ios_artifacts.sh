#!/usr/bin/env bash
# Builds Arch & Nue iOS Simulator bundles (.app.zip for Appetize.io / xcrun simctl)
# and iOS Device installers (.ipa for AltStore / SideStore / Sideloadly / pymobiledevice3).
# Runs on macOS (Xcode 16+ / GitHub Actions macos-15 runner).
set -euo pipefail

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "ERROR: iOS Xcode builds require macOS (current OS: $(uname -s))." >&2
  echo "From Windows, use setup/ios/Run-RemoteIOSSandbox.ps1 to dispatch GitHub Actions macos-15." >&2
  exit 1
fi

ROOT_DIR="$(cd "$(dirname "$0")/../.." && pwd)"
IOS_DIR="$ROOT_DIR/ios"
OUT_DIR="${OUT_DIR:-$ROOT_DIR/dist-ios}"
APP_VERSION="${APP_VERSION:-3.5.0}"
BUILD_NUMBER="${BUILD_NUMBER:-350}"
TARGET_SCHEME="${1:-all}"

mkdir -p "$OUT_DIR/sim" "$OUT_DIR/ipa" "$OUT_DIR/logs"

echo "=== 1. Verifying Xcode & XcodeGen ==="
xcodebuild -version
if ! command -v xcodegen >/dev/null 2>&1; then
  echo "Installing xcodegen via Homebrew..."
  brew install xcodegen
fi

pushd "$IOS_DIR" >/dev/null
xcodegen generate --spec project.yml
popd >/dev/null

PROJECT_PATH="$IOS_DIR/ArchNueCompanion.xcodeproj"
DERIVED_DATA="$OUT_DIR/DerivedData"

declare -a SCHEMES
case "$TARGET_SCHEME" in
  all)
    SCHEMES=("ArchNueCompanion" "ArchIOS" "NueIOS")
    ;;
  ArchNueCompanion|ArchIOS|NueIOS)
    SCHEMES=("$TARGET_SCHEME")
    ;;
  *)
    echo "ERROR: Unknown scheme '$TARGET_SCHEME'. Expected: all | ArchNueCompanion | ArchIOS | NueIOS" >&2
    exit 1
    ;;
esac

ipa_filename_for_scheme() {
  case "$1" in
    ArchNueCompanion) echo "ArchNueCompanion-v${APP_VERSION}.ipa" ;;
    ArchIOS)          echo "Arch-iOS-v${APP_VERSION}.ipa" ;;
    NueIOS)           echo "Nue-iOS-v${APP_VERSION}.ipa" ;;
  esac
}

sim_zip_for_scheme() {
  case "$1" in
    ArchNueCompanion) echo "ArchNueCompanion-Simulator.app.zip" ;;
    ArchIOS)          echo "Arch-iOS-Simulator.app.zip" ;;
    NueIOS)           echo "Nue-iOS-Simulator.app.zip" ;;
  esac
}

product_name_for_scheme() {
  case "$1" in
    ArchNueCompanion) echo "ArchNueCompanion.app" ;;
    ArchIOS)          echo "Arch.app" ;;
    NueIOS)           echo "Nue.app" ;;
  esac
}

bundle_id_for_scheme() {
  case "$1" in
    ArchNueCompanion) echo "ke.co.archai.companion" ;;
    ArchIOS)          echo "ke.co.archai.arch" ;;
    NueIOS)           echo "ke.co.archai.nue" ;;
  esac
}

# Optional Apple Signing setup (only when CI secrets are configured; otherwise builds clean unsigned .ipa for AltStore/Sideloadly)
TEMP_KEYCHAIN=""
SIGN_IDENTITY=""
SIGN_TMP=""
PROFILE_DIR=""
cleanup_signing() {
  if [[ -n "${TEMP_KEYCHAIN:-}" ]]; then
    security delete-keychain "$TEMP_KEYCHAIN" >/dev/null 2>&1 || true
  fi
  if [[ -n "${PROFILE_DIR:-}" && -d "$PROFILE_DIR" ]]; then
    rm -rf "$PROFILE_DIR" >/dev/null 2>&1 || true
  fi
}
trap cleanup_signing EXIT

if [[ -n "${IOS_P12_BASE64:-}" && -n "${IOS_P12_PASSWORD:-}" ]]; then
  echo "=== Configuring temporary signing keychain ==="
  SIGN_TMP="${RUNNER_TEMP:-$(mktemp -d)}"
  PROFILE_DIR="$SIGN_TMP/profiles"
  mkdir -p "$PROFILE_DIR"
  TEMP_KEYCHAIN="$SIGN_TMP/ios-signing.keychain-db"
  KEYCHAIN_PASS="$(openssl rand -hex 24)"
  CERT_PATH="$SIGN_TMP/signing-cert.p12"
  printf '%s' "$IOS_P12_BASE64" | base64 --decode > "$CERT_PATH"

  security create-keychain -p "$KEYCHAIN_PASS" "$TEMP_KEYCHAIN"
  security set-keychain-settings -lut 21600 "$TEMP_KEYCHAIN"
  security unlock-keychain -p "$KEYCHAIN_PASS" "$TEMP_KEYCHAIN"
  security import "$CERT_PATH" -P "$IOS_P12_PASSWORD" -A -t cert -f pkcs12 -k "$TEMP_KEYCHAIN"
  security set-key-partition-list -S apple-tool:,apple: -k "$KEYCHAIN_PASS" "$TEMP_KEYCHAIN"
  security list-keychains -d user -s "$TEMP_KEYCHAIN"
  rm -f "$CERT_PATH"

  SIGN_IDENTITY="$(security find-identity -v -p codesigning "$TEMP_KEYCHAIN" | head -n 1 | sed -n 's/.*"\(.*\)".*/\1/p')"
  if [[ -n "${IOS_PROVISION_PROFILE_BASE64:-}" ]]; then
    printf '%s' "$IOS_PROVISION_PROFILE_BASE64" | base64 --decode > "$PROFILE_DIR/default.mobileprovision"
  fi
  if [[ -n "${ARCH_PROVISION_PROFILE_BASE64:-}" ]]; then
    printf '%s' "$ARCH_PROVISION_PROFILE_BASE64" | base64 --decode > "$PROFILE_DIR/ArchIOS.mobileprovision"
  fi
  if [[ -n "${NUE_PROVISION_PROFILE_BASE64:-}" ]]; then
    printf '%s' "$NUE_PROVISION_PROFILE_BASE64" | base64 --decode > "$PROFILE_DIR/NueIOS.mobileprovision"
  fi
fi

find_matching_profile_and_entitlements() {
  local target_bundle_id="$1"
  local scheme_name="$2"
  local out_entitlements="$3"
  python3 - "$PROFILE_DIR" "$target_bundle_id" "$scheme_name" "$out_entitlements" <<'PYEOF'
import fnmatch, pathlib, plistlib, subprocess, sys

pdir = pathlib.Path(sys.argv[1])
target_bid = sys.argv[2]
scheme = sys.argv[3]
out_ent = pathlib.Path(sys.argv[4])

candidates = []
preferred = pdir / f"{scheme}.mobileprovision"
if preferred.is_file():
    candidates.append(preferred)
default_p = pdir / "default.mobileprovision"
if default_p.is_file():
    candidates.append(default_p)

for prof in candidates:
    try:
        xml_bytes = subprocess.check_output(["security", "cms", "-D", "-i", str(prof)])
        doc = plistlib.loads(xml_bytes)
        ents = doc.get("Entitlements", {})
        app_id = ents.get("application-identifier", "")
        pattern = app_id.split(".", 1)[1] if "." in app_id else app_id
        if pattern == target_bid or fnmatch.fnmatchcase(target_bid, pattern):
            with out_ent.open("wb") as fh:
                plistlib.dump(ents, fh)
            print(str(prof))
            sys.exit(0)
    except Exception:
        continue
sys.exit(1)
PYEOF
}

for SCHEME in "${SCHEMES[@]}"; do
  PRODUCT_APP="$(product_name_for_scheme "$SCHEME")"
  SIM_ZIP="$(sim_zip_for_scheme "$SCHEME")"
  IPA_FILE="$(ipa_filename_for_scheme "$SCHEME")"

  echo "=== 2. Building Simulator .app bundle for $SCHEME ==="
  xcodebuild build \
    -project "$PROJECT_PATH" \
    -scheme "$SCHEME" \
    -configuration Debug \
    -sdk iphonesimulator \
    -destination "generic/platform=iOS Simulator" \
    -derivedDataPath "$DERIVED_DATA" \
    MARKETING_VERSION="$APP_VERSION" \
    CURRENT_PROJECT_VERSION="$BUILD_NUMBER" \
    CODE_SIGNING_ALLOWED=NO \
    CODE_SIGNING_REQUIRED=NO \
    CODE_SIGN_IDENTITY="" \
    | tee "$OUT_DIR/logs/build-sim-${SCHEME}.log"

  SIM_APP_PATH="$DERIVED_DATA/Build/Products/Debug-iphonesimulator/$PRODUCT_APP"
  if [[ ! -d "$SIM_APP_PATH" ]]; then
    echo "ERROR: Expected simulator bundle missing: $SIM_APP_PATH" >&2
    exit 1
  fi
  rm -f "$OUT_DIR/sim/$SIM_ZIP"
  ditto -c -k --sequesterRsrc --keepParent "$SIM_APP_PATH" "$OUT_DIR/sim/$SIM_ZIP"
  shasum -a 256 "$OUT_DIR/sim/$SIM_ZIP" > "$OUT_DIR/sim/${SIM_ZIP}.sha256"
  echo "Packaged Simulator bundle: $OUT_DIR/sim/$SIM_ZIP"

  echo "=== 3. Building Device .ipa installer for $SCHEME ==="
  xcodebuild build \
    -project "$PROJECT_PATH" \
    -scheme "$SCHEME" \
    -configuration Release \
    -sdk iphoneos \
    -destination "generic/platform=iOS" \
    -derivedDataPath "$DERIVED_DATA" \
    MARKETING_VERSION="$APP_VERSION" \
    CURRENT_PROJECT_VERSION="$BUILD_NUMBER" \
    CODE_SIGNING_ALLOWED=NO \
    CODE_SIGNING_REQUIRED=NO \
    CODE_SIGN_IDENTITY="" \
    | tee "$OUT_DIR/logs/build-device-${SCHEME}.log"

  DEV_APP_PATH="$DERIVED_DATA/Build/Products/Release-iphoneos/$PRODUCT_APP"
  if [[ ! -d "$DEV_APP_PATH" ]]; then
    echo "ERROR: Expected device bundle missing: $DEV_APP_PATH" >&2
    exit 1
  fi

  PAYLOAD_STAGE="$OUT_DIR/stage-${SCHEME}"
  rm -rf "$PAYLOAD_STAGE"
  mkdir -p "$PAYLOAD_STAGE/Payload"
  cp -R "$DEV_APP_PATH" "$PAYLOAD_STAGE/Payload/$PRODUCT_APP"

  if [[ -n "${SIGN_IDENTITY:-}" && -n "${PROFILE_DIR:-}" ]]; then
    TARGET_BUNDLE_ID="$(bundle_id_for_scheme "$SCHEME")"
    MERGED_ENTITLEMENTS="$PAYLOAD_STAGE/entitlements.plist"
    if MATCHED_PROFILE="$(find_matching_profile_and_entitlements "$TARGET_BUNDLE_ID" "$SCHEME" "$MERGED_ENTITLEMENTS")"; then
      echo "Embedding matching provisioning profile and signing $PRODUCT_APP ($TARGET_BUNDLE_ID)..."
      cp "$MATCHED_PROFILE" "$PAYLOAD_STAGE/Payload/$PRODUCT_APP/embedded.mobileprovision"
      codesign --force --deep --sign "$SIGN_IDENTITY" \
        --entitlements "$MERGED_ENTITLEMENTS" \
        "$PAYLOAD_STAGE/Payload/$PRODUCT_APP"
      codesign --verify --deep --strict "$PAYLOAD_STAGE/Payload/$PRODUCT_APP"
    else
      echo "No matching provisioning profile for $TARGET_BUNDLE_ID; packaging $IPA_FILE unsigned for AltStore/Sideloadly."
    fi
  fi

  rm -f "$OUT_DIR/ipa/$IPA_FILE"
  (cd "$PAYLOAD_STAGE" && zip -qry "$OUT_DIR/ipa/$IPA_FILE" Payload)
  rm -rf "$PAYLOAD_STAGE"
  shasum -a 256 "$OUT_DIR/ipa/$IPA_FILE" > "$OUT_DIR/ipa/${IPA_FILE}.sha256"
  echo "Packaged IPA installer: $OUT_DIR/ipa/$IPA_FILE"
done

echo "=== 4. Generating size-accurate AltStore / SideStore source manifest ==="
python3 - "$IOS_DIR/altstore-source.json" "$OUT_DIR/ipa" "$APP_VERSION" "$BUILD_NUMBER" <<'PYEOF'
import datetime, json, pathlib, sys

src_path = pathlib.Path(sys.argv[1])
ipa_dir = pathlib.Path(sys.argv[2])
version = sys.argv[3]
build_num = sys.argv[4]

doc = json.loads(src_path.read_text(encoding="utf-8"))
bundle_to_file = {
    "ke.co.archai.companion": f"ArchNueCompanion-v{version}.ipa",
    "ke.co.archai.arch": f"Arch-iOS-v{version}.ipa",
    "ke.co.archai.nue": f"Nue-iOS-v{version}.ipa",
}
today = datetime.date.today().isoformat()

for app in doc.get("apps", []):
    fname = bundle_to_file.get(app.get("bundleIdentifier", ""))
    if not fname:
        continue
    ipa_path = ipa_dir / fname
    size_bytes = ipa_path.stat().st_size if ipa_path.exists() else 0
    if app.get("versions"):
        v0 = app["versions"][0]
        v0["version"] = version
        v0["buildVersion"] = build_num
        v0["date"] = today
        v0["size"] = size_bytes
        v0["downloadURL"] = f"https://github.com/Wizzit-254/Arch-Assistant-Repo/releases/download/v{version}-ios/{fname}"

out_manifest = ipa_dir / "altstore-source.json"
out_manifest.write_text(json.dumps(doc, indent=2) + "\n", encoding="utf-8")
print(f"Wrote updated AltStore manifest: {out_manifest}")
PYEOF

echo "=== Build Summary ==="
ls -lh "$OUT_DIR/ipa" "$OUT_DIR/sim"
