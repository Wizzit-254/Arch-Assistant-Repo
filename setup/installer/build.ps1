# Builds the small Arch Assistant setup wizard (ArchSetup.exe).
#
# The wizard is only the UI and the installer logic. The application itself
# stays in the Arch-Assistant-App folder next to the executable, so the
# installer can be copied to a FAT32 USB stick without hitting the 4 GB
# per-file limit.

$ErrorActionPreference = 'Stop'
$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$csc = Join-Path $env:WINDIR 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'

if (-not (Test-Path $csc)) {
    throw "csc.exe was not found at $csc"
}

$out = Join-Path $here 'ArchSetup.exe'

& $csc /nologo /target:winexe /platform:x64 /optimize+ /codepage:65001 `
    "/out:$out" `
    "/win32manifest:$here\ArchSetup.manifest" `
    "/win32icon:$here\ArchSetup.ico" `
    "/resource:$here\ArchSetup.png" `
    /reference:System.dll `
    /reference:System.Drawing.dll `
    /reference:System.Windows.Forms.dll `
    /reference:System.Net.dll `
    /reference:System.IO.Compression.dll `
    /reference:Microsoft.CSharp.dll `
    "$here\ArchSetup.cs"

if ($LASTEXITCODE -ne 0) {
    throw "compile failed (exit $LASTEXITCODE)"
}

$size = (Get-Item $out).Length
Write-Host ("Built {0} ({1:N0} bytes)" -f $out, $size)
Write-Host "Copy ArchSetup.exe next to the Arch-Assistant-App folder to deploy it."
