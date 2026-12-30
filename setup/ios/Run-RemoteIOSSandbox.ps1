<#
.SYNOPSIS
    Remote iOS Sandbox & Simulator Test Runner from Windows (GitHub Actions macos-15 + optional Appetize.io).
.DESCRIPTION
    Because Windows cannot run Apple's native iOS Simulator locally, this script orchestrates a real
    remote iOS Simulator sandbox on GitHub Actions (macos-15 + Xcode 16 + xcrun simctl + XCTest/XCUITest),
    downloads screenshots, walkthrough video, .xcresult logs, Simulator .app.zip bundles, and .ipa installers
    back to this Windows PC, and optionally uploads the Simulator .app.zip to Appetize.io for live
    interactive touch testing directly inside your Windows browser.
.EXAMPLE
    .\Run-RemoteIOSSandbox.ps1 -CheckOnly
    .\Run-RemoteIOSSandbox.ps1 -Dispatch -Ref main
    .\Run-RemoteIOSSandbox.ps1 -DownloadLatest
    $env:APPETIZE_API_TOKEN = "<token>"; .\Run-RemoteIOSSandbox.ps1 -UploadAppetize
#>
[CmdletBinding()]
param(
    [string]$Repo = "Wizzit-254/Arch-Assistant-Repo",

    [string]$Workflow = "ios-sandbox-and-build.yml",

    [string]$Ref = "",

    [ValidateSet("all", "ArchNueCompanion", "ArchIOS", "NueIOS")]
    [string]$Scheme = "all",

    [switch]$CheckOnly,

    [switch]$Dispatch,

    [switch]$DownloadLatest,

    [switch]$UploadAppetize,

    [string]$AppZipPath = "",

    [string]$AppetizePublicKey = "",

    [switch]$OpenBrowser
)

$ErrorActionPreference = "Stop"

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$RepoRoot = (Resolve-Path (Join-Path $ScriptDir "..\..")).Path
$DistDir = Join-Path $RepoRoot "dist-ios"

function Write-Section([string]$Title) {
    Write-Host ""
    Write-Host "=== $Title ===" -ForegroundColor Cyan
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

function Assert-GhReady {
    if (-not (Get-Command "gh" -ErrorAction SilentlyContinue)) {
        throw "GitHub CLI (gh) is not installed. Install with: winget install GitHub.cli"
    }
    if (-not (Invoke-NativeQuiet { gh auth status })) {
        throw "GitHub CLI is not authenticated. Run: gh auth login"
    }
}

if ([string]::IsNullOrWhiteSpace($Ref)) {
    $prev = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    try {
        $branch = & git -c "safe.directory=$($RepoRoot -replace '\\','/')" -C $RepoRoot rev-parse --abbrev-ref HEAD 2>$null
        if ($LASTEXITCODE -eq 0 -and $branch) {
            $Ref = $branch.Trim()
        } else {
            $Ref = "main"
        }
    } finally {
        $ErrorActionPreference = $prev
    }
}

if ($CheckOnly) {
    Write-Section "Remote iOS Sandbox Readiness Check (Windows)"
    $hasGh = $null -ne (Get-Command "gh" -ErrorAction SilentlyContinue)
    $ghOk = $false
    if ($hasGh) {
        $ghOk = Invoke-NativeQuiet { gh auth status }
    }
    $wfLocal = Test-Path (Join-Path $RepoRoot ".github\workflows\$Workflow")
    $projectYml = Test-Path (Join-Path $RepoRoot "ios\project.yml")
    $hasAppetizeToken = -not [string]::IsNullOrWhiteSpace($env:APPETIZE_API_TOKEN)
    $hasLocalSimZip = Test-Path (Join-Path $DistDir "sim\ArchNueCompanion-Simulator.app.zip")

    Write-Host ("  Repository                 : {0}" -f $Repo)
    Write-Host ("  Current Git Branch         : {0}" -f $Ref)
    Write-Host ("  GitHub CLI (gh) Auth       : {0}" -f ($(if ($ghOk) { "Ready" } else { "Not authenticated" })))
    Write-Host ("  Local Workflow YAML        : {0}" -f ($(if ($wfLocal) { "Present (.github/workflows/$Workflow)" } else { "Missing" })))
    Write-Host ("  Local XcodeGen Spec        : {0}" -f ($(if ($projectYml) { "Present (ios/project.yml)" } else { "Missing" })))
    Write-Host ("  Local Simulator .app.zip   : {0}" -f ($(if ($hasLocalSimZip) { "Present (dist-ios/sim/)" } else { "Not yet downloaded" })))
    Write-Host ("  Appetize.io API Token Env  : {0}" -f ($(if ($hasAppetizeToken) { "Set (redacted)" } else { "Optional (set `$env:APPETIZE_API_TOKEN for live browser sandbox)" })))

    if ($ghOk) {
        Write-Host ""
        Write-Host "Registered GitHub Actions workflows on ${Repo}:" -ForegroundColor DarkCyan
        & gh workflow list -R $Repo 2>&1 | ForEach-Object { Write-Host "  $_" }
    }
    exit 0
}

if ($Dispatch) {
    Assert-GhReady
    Write-Section "Dispatching Remote iOS Simulator Sandbox on GitHub Actions ($Repo @ $Ref)"
    Write-Host "Note: Make sure your latest ios/ and .github/workflows/$Workflow commits are pushed to '$Ref' on GitHub first." -ForegroundColor Yellow

    $dispatchArgs = @(
        "workflow", "run", $Workflow,
        "-R", $Repo,
        "--ref", $Ref,
        "-f", "scheme=$Scheme",
        "-f", "run_simulator_tests=true"
    )
    if ($UploadAppetize) {
        $dispatchArgs += @("-f", "upload_appetize=true")
    }

    & gh @dispatchArgs
    if ($LASTEXITCODE -ne 0) {
        throw "Failed to dispatch workflow '$Workflow' on branch '$Ref'. Ensure the workflow file exists on origin/$Ref."
    }

    Write-Host "Waiting for workflow run registration..." -ForegroundColor Cyan
    Start-Sleep -Seconds 5
    $runId = (& gh run list -R $Repo --workflow $Workflow --branch $Ref -L 1 --json databaseId --jq ".[0].databaseId").Trim()
    if ([string]::IsNullOrWhiteSpace($runId)) {
        throw "Could not locate newly dispatched run ID."
    }

    Write-Host "Watching remote macos-15 iOS Simulator run #$runId live..." -ForegroundColor Cyan
    & gh run watch $runId -R $Repo --exit-status
    $watchExit = $LASTEXITCODE

    Write-Section "Downloading Remote Simulator Screenshots, Video, Bundles & IPAs"
    $runOutDir = Join-Path $DistDir "run-$runId"
    New-Item -ItemType Directory -Path $runOutDir -Force | Out-Null
    & gh run download $runId -R $Repo -D $runOutDir

    $reportJson = Get-ChildItem -Path $runOutDir -Filter "sandbox-report.json" -Recurse -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($reportJson) {
        Write-Section "Remote iOS Simulator Report"
        Get-Content $reportJson.FullName -Raw | Write-Host
    }

    if ($watchExit -ne 0) {
        throw "Remote iOS Simulator run #$runId failed (exit $watchExit). Inspect logs in $runOutDir."
    }
    Write-Host "Remote iOS Simulator sandbox passed! Artifacts saved to: $runOutDir" -ForegroundColor Green
    exit 0
}

if ($DownloadLatest) {
    Assert-GhReady
    Write-Section "Downloading Latest Remote iOS Sandbox Artifacts"
    $runId = (& gh run list -R $Repo --workflow $Workflow -L 1 --json databaseId --jq ".[0].databaseId").Trim()
    if ([string]::IsNullOrWhiteSpace($runId)) {
        throw "No runs found for workflow $Workflow on $Repo."
    }
    New-Item -ItemType Directory -Path $DistDir -Force | Out-Null
    & gh run download $runId -R $Repo -D $DistDir
    if ($LASTEXITCODE -ne 0) {
        throw "Failed to download artifacts for run #$runId."
    }
    Write-Host "Downloaded artifacts from run #$runId into: $DistDir" -ForegroundColor Green
    exit 0
}

if ($UploadAppetize) {
    Write-Section "Uploading Simulator .app.zip to Appetize.io Interactive Browser Sandbox"
    if ([string]::IsNullOrWhiteSpace($env:APPETIZE_API_TOKEN)) {
        throw "Set `$env:APPETIZE_API_TOKEN (free developer token from https://appetize.io/docs#api-token) before uploading."
    }
    if ([string]::IsNullOrWhiteSpace($AppZipPath)) {
        $candidate = Get-ChildItem -Path $DistDir -Filter "ArchNueCompanion-Simulator.app.zip" -Recurse -ErrorAction SilentlyContinue | Select-Object -First 1
        if (-not $candidate) {
            throw "ArchNueCompanion-Simulator.app.zip not found under $DistDir. Run -Dispatch or -DownloadLatest first."
        }
        $AppZipPath = $candidate.FullName
    }
    if (-not (Test-Path $AppZipPath)) {
        throw "Simulator bundle not found: $AppZipPath"
    }

    $uploadScript = @"
import json, os, pathlib, requests, sys
token = os.environ["APPETIZE_API_TOKEN"]
pub_key = sys.argv[2]
url = f"https://api.appetize.io/v1/apps/{pub_key}" if pub_key else "https://api.appetize.io/v1/apps"
zip_path = pathlib.Path(sys.argv[1])
with zip_path.open("rb") as fh:
    resp = requests.post(
        url,
        headers={"X-API-KEY": token},
        files={"file": (zip_path.name, fh, "application/zip")},
        data={"platform": "ios"},
        timeout=180,
    )
if resp.status_code >= 400:
    sys.stderr.write(f"Appetize upload failed (HTTP {resp.status_code}): {resp.text[:300]}\n")
    raise SystemExit(1)
doc = resp.json()
print(json.dumps({"publicKey": doc.get("publicKey", ""), "appURL": f"https://appetize.io/app/{doc.get('publicKey', '')}"}))
"@
    $resultJson = & python -c $uploadScript $AppZipPath $AppetizePublicKey
    if ($LASTEXITCODE -ne 0) {
        throw "Appetize.io upload failed."
    }
    $result = $resultJson | ConvertFrom-Json
    Write-Host "Interactive iOS Sandbox Live!" -ForegroundColor Green
    Write-Host "  Public Key : $($result.publicKey)"
    Write-Host "  Sandbox URL: $($result.appURL)"
    if ($OpenBrowser -and $result.appURL) {
        Start-Process $result.appURL
    }
    exit 0
}

Write-Host "Specify one action: -CheckOnly, -Dispatch, -DownloadLatest, or -UploadAppetize" -ForegroundColor Yellow
Write-Host "Example: .\setup\ios\Run-RemoteIOSSandbox.ps1 -CheckOnly"
