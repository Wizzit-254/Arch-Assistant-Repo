# Arch & Nue for iOS (SwiftUI, iOS 17+)

Native SwiftUI iOS builds for **Arch** and **Nue**, plus a complete Windows iOS installer workflow and a Remote iOS Simulator Sandbox pipeline usable from Windows.

## Targets (`ios/project.yml`)

| Scheme | App Name | Bundle Identifier | Description |
|---|---|---|---|
| `ArchNueCompanion` | **Arch & Nue** | `ke.co.archai.companion` | Unified Arch + Nue iOS app (Arch chat, Nue floating pill, Settings). |
| `ArchIOS` | **Arch** | `ke.co.archai.arch` | Standalone Arch educational & coding assistant (`Canto`, `Fennec`, `Lithos`, learning skills). |
| `NueIOS` | **Nue** | `ke.co.archai.nue` | Standalone Nue floating pill voice, dictation & local Apple Vision OCR companion. |
| `ArchNueCompanionTests` | Unit Tests | `ke.co.archai.companion.tests` | Core unit tests (output sanitizer, offline zero-egress gate, SSRF/ATS validation, SSE parser, Keychain & persistence). |
| `ArchNueCompanionUITests` | UI Tests | `ke.co.archai.companion.uitests` | Automated iOS Simulator end-to-end UI tests + screenshot capture. |

## Security & Architecture Highlights

- **Hardware Keychain Only (`KeychainStore.swift`):** API keys and optional local desktop tokens are updated in-place (`SecItemUpdate` -> `SecItemAdd`) with `kSecAttrAccessibleWhenUnlockedThisDeviceOnly`. Zero secrets are written to `UserDefaults`, `@AppStorage`, backups, or logs.
- **Strict Transport Security (ATS):** `NSAllowsArbitraryLoads` is `false`. Remote connections to the Kilo Gateway strictly require HTTPS/TLS. `NSAllowsLocalNetworking` is scoped strictly to user-configured private RFC-1918 Wi-Fi IPs, `.local` Bonjour hosts, or loopback (`GatewayConfig.isPrivateOrLocalHost`), blocking public HTTP and cloud metadata SSRF (`169.254.169.254`).
- **True Zero-Egress Offline-Only Mode:** Enforced inside `StreamingChatClient` before constructing any `URLRequest`. On-device Apple Vision OCR and on-device speech dictation operate locally.
- **Modern SwiftUI & Swift Concurrency:** Uses `@Observable`, `@MainActor`, `actor`-isolated networking/OCR/persistence, `URLSession.bytes(for:)` SSE streaming, `os.Logger` with `privacy: .private`, zero force unwraps (`!`/`try!`/`as!`), and concurrent per-chat background streaming across Arch chat switches.

## Remote iOS Sandbox & Simulator Testing (from Windows)

Because iOS Simulator requires macOS/Xcode, testing from Windows uses **GitHub Actions `macos-15`** (plus optional **Appetize.io** interactive touch testing in your browser):

```powershell
# 1. Verify Windows readiness (gh auth, workflow files, optional Appetize token)
.\setup\ios\Run-RemoteIOSSandbox.ps1 -CheckOnly

# 2. Push your branch (after git safety check), then dispatch remote macOS-15 build + real iOS Simulator tests:
.\setup\ios\Run-RemoteIOSSandbox.ps1 -Dispatch -Ref main

# 3. Optional: upload the downloaded Simulator .app.zip to Appetize.io to interactively tap & test in Chrome/Edge:
$env:APPETIZE_API_TOKEN = "<your-appetize-token>"
.\setup\ios\Run-RemoteIOSSandbox.ps1 -UploadAppetize -OpenBrowser
```

Every remote sandbox run produces downloadable artifacts:
- `ios-ipa-installers`: `ArchNueCompanion-v3.5.0.ipa`, `Arch-iOS-v3.5.0.ipa`, `Nue-iOS-v3.5.0.ipa`, `.sha256` checksums, and size-updated `altstore-source.json`.
- `ios-simulator-sandbox-bundles`: `*-Simulator.app.zip` ready for Appetize.io or `xcrun simctl install`.
- `ios-simulator-test-report`: `ArchNueCompanion.xcresult`, simulator screenshots (`sim-arch.png`, `sim-nue.png`, `sim-settings.png`), `sim-walkthrough.mp4`, and `sandbox-report.json`.

## Installing on an iPhone / iPad from Windows

```powershell
# Check USB drivers, pymobiledevice3, connected devices, Sideloadly/AltServer
.\setup\ios\Install-iOS.ps1 -PreflightOnly

# Download the latest built IPA from GitHub Actions and install/guide sideloading
.\setup\ios\Install-iOS.ps1 -App ArchNueCompanion -DownloadFromCI

# Or serve a live Wi-Fi AltStore / SideStore source right from your Windows PC:
.\setup\ios\Install-iOS.ps1 -ServeAltStore
```

- **Signed `.ipa`** (built with optional `IOS_P12_BASE64`, `IOS_P12_PASSWORD`, `IOS_PROVISION_PROFILE_BASE64` GitHub Secrets): installs directly over USB using `pymobiledevice3 apps install --streaming`.
- **Unsigned `.ipa`** (default CI build, no paid Apple Developer account required): sideload with your free Apple ID using **SideStore**, **AltStore**, or **Sideloadly**.

## Building Locally on macOS

```bash
chmod +x ios/scripts/build_ios_artifacts.sh ios/scripts/run_simulator_sandbox.sh
./ios/scripts/build_ios_artifacts.sh all
./ios/scripts/run_simulator_sandbox.sh
```
