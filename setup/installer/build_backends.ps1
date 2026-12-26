# Builds the Rust backends and drops them into backend\.
#
#   nue_engine.exe      the HTTP backend the Arch window talks to (port 9332)
#   nue_brain.exe       the Ollama-compatible brain the bar talks to (port 11434)
#   nue_secure.exe      the DPAPI store for the online access credential
#   nue_system.exe      the system facts and the tidy up
#   nue_automation.exe  the mouse, the keyboard, the windows and the screen
#
# All of them are plain cargo builds; nothing else is needed.

$ErrorActionPreference = 'Stop'
$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$appRoot = (Resolve-Path (Join-Path $here '..\..')).Path
$rust = (Resolve-Path (Join-Path $appRoot 'src')).Path
$target = Join-Path $rust 'target\release'
$backend = (Resolve-Path (Join-Path $appRoot 'backend')).Path

$cargo = Join-Path $env:USERPROFILE '.cargo\bin\cargo.exe'
if (-not (Test-Path $cargo)) {
    $found = Get-Command cargo -ErrorAction SilentlyContinue
    if ($found) { $cargo = $found.Source }
    else { throw "cargo was not found at $cargo or in PATH" }
}

# Strip local user & workspace filesystem paths from compiled release binaries.
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }
$env:RUSTFLAGS = "--remap-path-prefix=$appRoot=/arch --remap-path-prefix=$cargoHome=/cargo --remap-path-prefix=$($env:USERPROFILE)=/user"

foreach ($crate in @('nue_engine', 'nue_brain', 'nue_secure', 'nue_system', 'nue_automation', 'nue_helper', 'nue_tts', 'nue_updater')) {
    $manifest = Join-Path $rust "$crate\Cargo.toml"
    Write-Host "=== building $crate ==="
    & $cargo build --release --manifest-path $manifest
    if ($LASTEXITCODE -ne 0) { throw "$crate failed to build (exit $LASTEXITCODE)" }

    $binName = if ($crate -eq 'nue_updater') { 'updater.exe' } else { "$crate.exe" }
    $built = Join-Path $target $binName
    if (-not (Test-Path $built)) { throw "$built was not produced" }

    Copy-Item $built (Join-Path $backend $binName) -Force
    $size = [math]::Round((Get-Item $built).Length / 1MB, 2)
    Write-Host "    -> $backend\$binName  ($size MB)"
}

Write-Host ""
Write-Host "Done. The new binaries are in backend\."
