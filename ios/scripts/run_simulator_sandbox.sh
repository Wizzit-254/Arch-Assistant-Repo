#!/usr/bin/env bash
# Boots a real iOS Simulator on macOS (GitHub Actions macos-15),
# executes ArchNueCompanionTests + ArchNueCompanionUITests,
# captures full-resolution screenshots for Arch, Nue, and Settings,
# and records a short walkthrough video.
set -euo pipefail

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "ERROR: iOS Simulator requires macOS (current OS: $(uname -s))." >&2
  exit 1
fi

ROOT_DIR="$(cd "$(dirname "$0")/../.." && pwd)"
IOS_DIR="$ROOT_DIR/ios"
OUT_DIR="${OUT_DIR:-$ROOT_DIR/dist-ios}"
REPORT_DIR="$OUT_DIR/sandbox-report"
SCREENSHOT_DIR="$REPORT_DIR/screenshots"
DERIVED_DATA="$OUT_DIR/DerivedData"

mkdir -p "$SCREENSHOT_DIR" "$OUT_DIR/logs"

echo "=== 1. Generating Xcode project if needed ==="
if [[ ! -d "$IOS_DIR/ArchNueCompanion.xcodeproj" ]]; then
  if ! command -v xcodegen >/dev/null 2>&1; then
    brew install xcodegen
  fi
  (cd "$IOS_DIR" && xcodegen generate --spec project.yml)
fi

echo "=== 2. Discovering & booting iOS Simulator ==="
# Warm up CoreSimulator runtimes on macos-15 runners before querying destinations
xcrun simctl list devices available >/dev/null 2>&1 || true

SIM_INFO="$(python3 - <<'PYEOF'
import json, subprocess, sys
raw = subprocess.check_output(["xcrun", "simctl", "list", "devices", "available", "--json"], text=True)
data = json.loads(raw)
candidates = []
for runtime, devices in data.get("devices", {}).items():
    if "iOS" not in runtime:
        continue
    for d in devices:
        if d.get("isAvailable") and "iPhone" in d.get("name", ""):
            candidates.append((runtime, d["name"], d["udid"]))
if not candidates:
    sys.stderr.write("No available iPhone simulator found.\n")
    sys.exit(1)
# Prefer newest iOS runtime and flagship iPhone (Pro / standard)
candidates.sort(key=lambda item: (item[0], "Pro" in item[1], item[1]), reverse=True)
rt, name, udid = candidates[0]
print(f"{udid}|{name}|{rt}")
PYEOF
)"

SIM_UDID="${SIM_INFO%%|*}"
REST="${SIM_INFO#*|}"
SIM_NAME="${REST%%|*}"
SIM_RUNTIME="${REST#*|}"

echo "Selected Simulator: $SIM_NAME ($SIM_UDID) [$SIM_RUNTIME]"
xcrun simctl boot "$SIM_UDID" 2>/dev/null || true
xcrun simctl bootstatus "$SIM_UDID" -b

# Clean dark status bar for crisp screenshots
xcrun simctl status_bar "$SIM_UDID" override \
  --time "09:41" \
  --batteryState charged \
  --batteryLevel 100 \
  --wifiBars 3 \
  --cellularBars 4 2>/dev/null || true

RESULT_BUNDLE="$REPORT_DIR/ArchNueCompanion.xcresult"
rm -rf "$RESULT_BUNDLE"

echo "=== 3. Running Unit Tests & XCUITest Suite on $SIM_NAME ==="
TEST_EXIT=0
xcodebuild test \
  -project "$IOS_DIR/ArchNueCompanion.xcodeproj" \
  -scheme ArchNueCompanion \
  -configuration Debug \
  -destination "platform=iOS Simulator,id=$SIM_UDID" \
  -derivedDataPath "$DERIVED_DATA" \
  -resultBundlePath "$RESULT_BUNDLE" \
  CODE_SIGNING_ALLOWED=NO \
  CODE_SIGNING_REQUIRED=NO \
  CODE_SIGN_IDENTITY="" \
  | tee "$OUT_DIR/logs/xcodebuild-test.log" || TEST_EXIT=$?

echo "=== 4. Capturing Direct Simulator Screenshots (Arch, Nue, Settings) ==="
SIM_APP="$DERIVED_DATA/Build/Products/Debug-iphonesimulator/ArchNueCompanion.app"
if [[ -d "$SIM_APP" ]]; then
  xcrun simctl install "$SIM_UDID" "$SIM_APP"

  # Record a short 7s H.264 walkthrough across Arch -> Nue -> Settings
  VIDEO_PATH="$REPORT_DIR/sim-walkthrough.mp4"
  rm -f "$VIDEO_PATH"
  xcrun simctl io "$SIM_UDID" recordVideo --codec=h264 --force "$VIDEO_PATH" >/dev/null 2>&1 &
  REC_PID=$!
  sleep 1

  for TAB in arch nue settings; do
    xcrun simctl terminate "$SIM_UDID" ke.co.archai.companion >/dev/null 2>&1 || true
    xcrun simctl launch "$SIM_UDID" ke.co.archai.companion -ui-test -tab "$TAB" >/dev/null
    sleep 2
    xcrun simctl io "$SIM_UDID" screenshot "$SCREENSHOT_DIR/sim-${TAB}.png"
    echo "Captured: $SCREENSHOT_DIR/sim-${TAB}.png"
  done

  kill -INT "$REC_PID" 2>/dev/null || true
  wait "$REC_PID" 2>/dev/null || true
fi

echo "=== 5. Exporting Sandbox Summary Report ==="
XCODE_VER="$(xcodebuild -version | tr '\n' ' ' | sed 's/  */ /g')"
python3 - "$REPORT_DIR/sandbox-report.json" "$SIM_NAME" "$SIM_UDID" "$SIM_RUNTIME" "$XCODE_VER" "$TEST_EXIT" "$SCREENSHOT_DIR" <<'PYEOF'
import json, pathlib, sys, datetime
out_path = pathlib.Path(sys.argv[1])
shots = sorted(p.name for p in pathlib.Path(sys.argv[7]).glob("*.png"))
doc = {
    "timestamp_utc": datetime.datetime.now(datetime.timezone.utc).isoformat(),
    "xcode": sys.argv[5].strip(),
    "simulator_name": sys.argv[2],
    "simulator_udid": sys.argv[3],
    "simulator_runtime": sys.argv[4],
    "test_exit_code": int(sys.argv[6]),
    "passed": int(sys.argv[6]) == 0,
    "screenshots": shots,
}
out_path.write_text(json.dumps(doc, indent=2) + "\n", encoding="utf-8")
print(json.dumps(doc, indent=2))
PYEOF

xcrun simctl shutdown "$SIM_UDID" 2>/dev/null || true
exit "$TEST_EXIT"
