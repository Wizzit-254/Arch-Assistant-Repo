# Build two separate standalone <= 2.0 GB Windows installers:
#   1) C:\Users\trevo\Downloads\Arch-Installer-Out\ArchAssistantSetup-x64.exe
#   2) C:\Users\trevo\Downloads\Arch-Installer-Out\NueSetup-x64.exe

$ErrorActionPreference = 'Stop'
$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
$StageRedist = "C:\Users\trevo\Downloads\Arch-Installer-Stage\redist"
$OutDir = "C:\Users\trevo\Downloads\Arch-Installer-Out"
$Iscc = "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe"

if (-not (Test-Path $Iscc)) {
    throw "Inno Setup 6 ISCC.exe not found at $Iscc"
}

New-Item -ItemType Directory -Force -Path $StageRedist | Out-Null
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

# Stage official VC++ 2015-2022 x64 redistributable if missing
$vc = Join-Path $StageRedist "vc_redist.x64.exe"
if (-not (Test-Path $vc)) {
    Write-Host "Downloading official vc_redist.x64.exe..."
    curl.exe -L --retry 3 --fail -o "$vc.part" "https://aka.ms/vs/17/release/vc_redist.x64.exe"
    if ($LASTEXITCODE -ne 0) { throw "Failed to download vc_redist.x64.exe" }
    Move-Item -Force "$vc.part" $vc
}

# Clean stale combined installer slices to save disk space
Get-ChildItem $OutDir -Filter "ArchAndNueSetup*" -ErrorAction SilentlyContinue | Remove-Item -Force -ErrorAction SilentlyContinue

Write-Host "=== Compiling ArchAssistantSetup-x64.exe ==="
& $Iscc (Join-Path $PSScriptRoot "ArchOnlySetup.iss")
if ($LASTEXITCODE -ne 0) { throw "ArchOnlySetup.iss compile failed ($LASTEXITCODE)" }

Write-Host "=== Compiling NueSetup-x64.exe ==="
& $Iscc (Join-Path $PSScriptRoot "NueOnlySetup.iss")
if ($LASTEXITCODE -ne 0) { throw "NueOnlySetup.iss compile failed ($LASTEXITCODE)" }

$limitBytes = 2147483648 # 2.0 GiB
foreach ($name in @("ArchAssistantSetup-x64.exe", "NueSetup-x64.exe")) {
    $path = Join-Path $OutDir $name
    if (-not (Test-Path $path)) { throw "Expected installer missing: $path" }
    $fi = Get-Item $path
    $gb = $fi.Length / 1GB
    $sha = (Get-FileHash $path -Algorithm SHA256).Hash.ToLower()
    Write-Host ("OK {0,-28} {1:N3} GiB ({2:N1} MB) SHA256={3}" -f $name, $gb, ($fi.Length/1MB), $sha)
    if ($fi.Length -ge $limitBytes) {
        throw "Installer $name exceeded 2.0 GiB limit ($($fi.Length) bytes)"
    }
}
