<#
.SYNOPSIS
    Windows iOS Installer & Preflight Utility for Arch & Nue (v3.5.0).
.DESCRIPTION
    Downloads or validates built iOS .ipa packages (Arch & Nue Companion, Arch standalone, or Nue standalone),
    inspects code-signature status, checks Windows USB/usbmux prerequisites (pymobiledevice3, Apple drivers,
    Sideloadly, AltServer), installs signed IPAs directly via pymobiledevice3, or launches Sideloadly / a
    wireless Wi-Fi AltStore/SideStore source server for free Apple ID sideloading.
.EXAMPLE
    .\Install-iOS.ps1 -PreflightOnly
    .\Install-iOS.ps1 -App ArchNueCompanion -DownloadFromCI
    .\Install-iOS.ps1 -App ArchNueCompanion -IpaPath .\dist-ios\ipa\ArchNueCompanion-v3.5.0.ipa
    .\Install-iOS.ps1 -ServeAltStore
#>
[CmdletBinding()]
param(
    [ValidateSet("ArchNueCompanion", "Arch", "Nue")]
    [string]$App = "ArchNueCompanion",

    [string]$IpaPath = "",

    [string]$Repo = "Wizzit-254/Arch-Assistant-Repo",

    [string]$ReleaseTag = "v3.5.0-ios",

    [switch]$DownloadFromCI,

    [switch]$DownloadFromRelease,

    [switch]$ServeAltStore,

    [int]$AltStorePort = 8787,

    [switch]$InstallPyMobileDevice3,

    [switch]$PreflightOnly
)

$ErrorActionPreference = "Stop"

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$RepoRoot = (Resolve-Path (Join-Path $ScriptDir "..\..")).Path
$DistIpaDir = Join-Path $RepoRoot "dist-ios\ipa"

function Write-Section([string]$Title) {
    Write-Host ""
    Write-Host "=== $Title ===" -ForegroundColor Cyan
}

function Get-ExpectedIpaName([string]$AppChoice) {
    switch ($AppChoice) {
        "ArchNueCompanion" { return "ArchNueCompanion-v3.5.0.ipa" }
        "Arch"             { return "Arch-iOS-v3.5.0.ipa" }
        "Nue"              { return "Nue-iOS-v3.5.0.ipa" }
    }
}

function Test-CommandExists([string]$Name) {
    return $null -ne (Get-Command $Name -ErrorAction SilentlyContinue)
}

function Invoke-NativeQuiet([scriptblock]$Block) {
    $prev = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    try {
        & $Block 2>$null | Out-Null
        return ($LASTEXITCODE -eq 0)
    } catch {
        return $false
    } finally {
        $ErrorActionPreference = $prev
    }
}

function Get-PyMobileDeviceVersion {
    if (-not (Test-CommandExists "python")) { return $null }
    $prev = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    try {
        $ver = & python -m pymobiledevice3 version 2>$null
        if ($LASTEXITCODE -eq 0 -and $ver) {
            return ($ver | Select-Object -First 1).ToString().Trim()
        }
    } catch {} finally {
        $ErrorActionPreference = $prev
    }
    return $null
}

function Find-SideloadTool {
    $candidates = @(
        @{ Name = "Sideloadly"; Path = "$env:ProgramFiles\Sideloadly\sideloadly.exe" },
        @{ Name = "Sideloadly"; Path = "$env:LOCALAPPDATA\Sideloadly\sideloadly.exe" },
        @{ Name = "Sideloadly"; Path = "$env:ProgramFiles(x86)\Sideloadly\sideloadly.exe" },
        @{ Name = "AltServer";  Path = "$env:ProgramFiles(x86)\AltServer\AltServer.exe" },
        @{ Name = "AltServer";  Path = "$env:ProgramFiles\AltServer\AltServer.exe" }
    )
    $found = @()
    foreach ($item in $candidates) {
        if (Test-Path $item.Path) {
            $found += $item
        }
    }
    return $found
}

function Test-AppleUsbDrivers {
    $paths = @(
        "$env:ProgramFiles\Common Files\Apple\Mobile Device Support",
        "$env:ProgramFiles(x86)\Common Files\Apple\Mobile Device Support",
        "$env:ProgramFiles\iTunes"
    )
    foreach ($p in $paths) {
        if (Test-Path $p) { return $true }
    }
    $svc = Get-Service -Name "Apple Mobile Device Service" -ErrorAction SilentlyContinue
    return ($null -ne $svc)
}

function Inspect-IpaPackage([string]$Path) {
    if (-not (Test-Path $Path)) {
        throw "IPA file not found: $Path"
    }
    $inspectScript = @"
import json, plistlib, sys, zipfile
p = sys.argv[1]
with zipfile.ZipFile(p, 'r') as zf:
    names = zf.namelist()
    app_dirs = sorted({n.split('/')[1] for n in names if n.startswith('Payload/') and len(n.split('/')) >= 3 and n.split('/')[1].endswith('.app')})
    if not app_dirs:
        raise SystemExit('Invalid IPA: missing Payload/*.app')
    app_dir = app_dirs[0]
    info_name = f'Payload/{app_dir}/Info.plist'
    if info_name not in names:
        raise SystemExit(f'Invalid IPA: missing {info_name}')
    info = plistlib.loads(zf.read(info_name))
    signed = f'Payload/{app_dir}/_CodeSignature/CodeResources' in names
    has_profile = f'Payload/{app_dir}/embedded.mobileprovision' in names
    print(json.dumps({
        'app_bundle': app_dir,
        'bundle_id': info.get('CFBundleIdentifier', ''),
        'display_name': info.get('CFBundleDisplayName', info.get('CFBundleName', '')),
        'version': info.get('CFBundleShortVersionString', ''),
        'build': info.get('CFBundleVersion', ''),
        'signed': signed,
        'has_provisioning_profile': has_profile
    }))
"@
    $jsonOut = & python -c $inspectScript $Path
    if ($LASTEXITCODE -ne 0) {
        throw "Failed to inspect IPA '$Path': $jsonOut"
    }
    return ($jsonOut | ConvertFrom-Json)
}

function Verify-Sha256IfPresent([string]$FilePath) {
    $shaFile = "$FilePath.sha256"
    if (-not (Test-Path $shaFile)) { return }
    $expected = ((Get-Content $shaFile -Raw).Trim() -split "\s+")[0].ToLowerInvariant()
    $actual = (Get-FileHash -Path $FilePath -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($expected -ne $actual) {
        throw "SHA-256 mismatch for $FilePath! Expected $expected, got $actual."
    }
    Write-Host "SHA-256 verified: $actual" -ForegroundColor Green
}

# 1. Optional pymobiledevice3 installation
if ($InstallPyMobileDevice3) {
    Write-Section "Installing pymobiledevice3"
    if (-not (Test-CommandExists "python")) {
        throw "Python 3 is required to install pymobiledevice3."
    }
    & python -m pip install --user --upgrade pymobiledevice3
    if ($LASTEXITCODE -ne 0) {
        throw "pip install pymobiledevice3 failed with exit code $LASTEXITCODE"
    }
}

# 2. Preflight checks
Write-Section "Arch & Nue iOS Installer Preflight (Windows)"
$hasGh = Test-CommandExists "gh"
$ghAuthed = $false
if ($hasGh) {
    $ghAuthed = Invoke-NativeQuiet { gh auth status }
}
$hasPython = Test-CommandExists "python"
$pmd3Ver = Get-PyMobileDeviceVersion
$hasDrivers = Test-AppleUsbDrivers
$sideloadTools = Find-SideloadTool
$usbDevices = @()

if ($pmd3Ver) {
    $prev = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    try {
        $rawUsb = & python -m pymobiledevice3 usbmux list 2>$null
        if ($LASTEXITCODE -eq 0 -and $rawUsb) {
            $parsed = ($rawUsb -join "`n") | ConvertFrom-Json -ErrorAction SilentlyContinue
            if ($parsed) { $usbDevices = @($parsed) }
        }
    } catch {} finally {
        $ErrorActionPreference = $prev
    }
}

Write-Host ("  GitHub CLI (gh)      : {0}" -f ($(if ($ghAuthed) { "Authenticated" } elseif ($hasGh) { "Installed (run 'gh auth login')" } else { "Not installed" })))
Write-Host ("  Python 3             : {0}" -f ($(if ($hasPython) { "Available" } else { "Missing" })))
Write-Host ("  pymobiledevice3      : {0}" -f ($(if ($pmd3Ver) { "v$pmd3Ver" } else { "Not installed (pass -InstallPyMobileDevice3)" })))
Write-Host ("  Apple USB Drivers    : {0}" -f ($(if ($hasDrivers) { "Detected" } else { "Not detected (install Apple Devices or iTunes from Microsoft Store)" })))
Write-Host ("  Connected iOS USB    : {0}" -f ($usbDevices.Count))
Write-Host ("  Sideloadly/AltServer : {0}" -f ($(if ($sideloadTools.Count -gt 0) { ($sideloadTools | ForEach-Object { $_.Name }) -join ", " } else { "Not installed" })))

if ($PreflightOnly) {
    Write-Host ""
    Write-Host "Preflight complete. Next steps:" -ForegroundColor Green
    Write-Host "  - Build & test remotely in iOS Simulator: .\setup\ios\Run-RemoteIOSSandbox.ps1 -Dispatch"
    Write-Host "  - Install over Wi-Fi via SideStore/AltStore: .\setup\ios\Install-iOS.ps1 -ServeAltStore"
    Write-Host "  - Install signed IPA over USB: .\setup\ios\Install-iOS.ps1 -IpaPath <path-to.ipa>"
    exit 0
}

# 3. Wireless AltStore / SideStore LAN server mode
if ($ServeAltStore) {
    Write-Section "Starting Local AltStore / SideStore Wi-Fi Source Server"
    if (-not $hasPython) { throw "Python 3 is required for -ServeAltStore." }
    $serverScript = Join-Path $ScriptDir "altstore_lan_server.py"
    & python $serverScript --repo-root $RepoRoot --ipa-dir $DistIpaDir --port $AltStorePort
    exit $LASTEXITCODE
}

# 4. Resolve IPA path (local -> CI artifact -> GitHub Release)
$expectedIpa = Get-ExpectedIpaName $App
if ([string]::IsNullOrWhiteSpace($IpaPath)) {
    $localCandidate = Join-Path $DistIpaDir $expectedIpa
    if ($DownloadFromCI) {
        Write-Section "Downloading latest iOS IPA artifact from GitHub Actions"
        if (-not $ghAuthed) { throw "GitHub CLI must be authenticated (`gh auth login`) to download CI artifacts." }
        New-Item -ItemType Directory -Path $DistIpaDir -Force | Out-Null
        $runId = (& gh run list -R $Repo --workflow "ios-sandbox-and-build.yml" --status success -L 1 --json databaseId --jq ".[0].databaseId").Trim()
        if ([string]::IsNullOrWhiteSpace($runId)) {
            throw "No successful 'ios-sandbox-and-build.yml' run found on $Repo. Run Run-RemoteIOSSandbox.ps1 -Dispatch first."
        }
        & gh run download $runId -R $Repo -n "ios-ipa-installers" -D $DistIpaDir
        if ($LASTEXITCODE -ne 0) { throw "Failed to download ios-ipa-installers from run $runId." }
        $IpaPath = $localCandidate
    } elseif ($DownloadFromRelease) {
        Write-Section "Downloading $expectedIpa from GitHub Release $ReleaseTag"
        if (-not $ghAuthed) { throw "GitHub CLI must be authenticated (`gh auth login`) to download releases." }
        New-Item -ItemType Directory -Path $DistIpaDir -Force | Out-Null
        & gh release download $ReleaseTag -R $Repo -p "$expectedIpa*" -D $DistIpaDir --clobber
        if ($LASTEXITCODE -ne 0) { throw "Failed to download $expectedIpa from release $ReleaseTag." }
        $IpaPath = $localCandidate
    } elseif (Test-Path $localCandidate) {
        $IpaPath = $localCandidate
    } else {
        Write-Host "No local IPA found at: $localCandidate" -ForegroundColor Yellow
        Write-Host "Build one remotely on GitHub Actions macos-15 first:" -ForegroundColor Yellow
        Write-Host "  .\setup\ios\Run-RemoteIOSSandbox.ps1 -Dispatch"
        Write-Host "Or download an existing build:" -ForegroundColor Yellow
        Write-Host "  .\setup\ios\Install-iOS.ps1 -App $App -DownloadFromCI"
        exit 1
    }
}

Write-Section "Validating IPA Package"
$IpaPath = (Resolve-Path $IpaPath).Path
Verify-Sha256IfPresent $IpaPath
$meta = Inspect-IpaPackage $IpaPath
Write-Host ("  App       : {0} ({1})" -f $meta.display_name, $meta.bundle_id)
Write-Host ("  Version   : {0} (build {1})" -f $meta.version, $meta.build)
Write-Host ("  Signed    : {0}" -f ($(if ($meta.signed) { "Yes (embedded signature present)" } else { "No (unsigned IPA — sign with Sideloadly / AltStore / SideStore)" })))

# 5. Install path based on actual signature state
if ($meta.signed -and $meta.has_provisioning_profile) {
    if (-not $pmd3Ver) {
        throw "pymobiledevice3 is required for direct USB installation. Re-run with -InstallPyMobileDevice3."
    }
    if ($usbDevices.Count -eq 0) {
        throw "No iPhone/iPad detected over USB. Connect via USB cable, unlock device, tap 'Trust This Computer', and ensure Apple Devices / iTunes is installed."
    }
    Write-Section "Installing Signed IPA Over USB via pymobiledevice3"
    & python -m pymobiledevice3 apps install --streaming $IpaPath
    if ($LASTEXITCODE -ne 0) {
        throw "pymobiledevice3 installation failed (exit $LASTEXITCODE). Ensure Developer Mode is enabled on iOS (Settings > Privacy & Security > Developer Mode)."
    }
    Write-Host "Installed $($meta.display_name) cleanly onto connected iOS device!" -ForegroundColor Green
    exit 0
}

Write-Section "Unsigned IPA Sideload Instructions (Free Apple ID)"
Write-Host "This .ipa was built cleanly without a paid Apple Developer Enterprise/Ad-Hoc profile." -ForegroundColor Yellow
Write-Host "Stock iOS requires signing with your free Apple ID via one of these supported tools:"
Write-Host ""
Write-Host "  Option A (Wireless Wi-Fi — SideStore / AltStore):" -ForegroundColor Green
Write-Host "    1. Run: .\setup\ios\Install-iOS.ps1 -ServeAltStore"
Write-Host "    2. Add the printed http://<your-pc-ip>:8787/altstore-source.json URL in SideStore or AltStore."
Write-Host "    3. Tap Install on Arch & Nue (or standalone Arch / Nue)."
Write-Host ""
Write-Host "  Option B (Windows USB — Sideloadly):" -ForegroundColor Green
Write-Host "    1. Open Sideloadly (https://sideloadly.io) and connect your iPhone via USB."
Write-Host "    2. Drag and drop: $IpaPath"
Write-Host "    3. Enter your free Apple ID to sign and install."
Write-Host "    4. On iPhone: Settings > General > VPN & Device Management > Trust your Apple ID."
Write-Host "    5. On iPhone (iOS 17+): Settings > Privacy & Security > Developer Mode > On."

$sideloadly = $sideloadTools | Where-Object { $_.Name -eq "Sideloadly" } | Select-Object -First 1
if ($sideloadly) {
    Write-Host ""
    Write-Host "Launching Sideloadly at $($sideloadly.Path)..." -ForegroundColor Cyan
    Start-Process -FilePath $sideloadly.Path -ArgumentList "`"$IpaPath`""
}
