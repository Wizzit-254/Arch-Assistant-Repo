<#
    Setup-Arch.ps1 - install the Arch / Nue assistant on THIS computer.

    Run SETUP.cmd (or this file) once after copying the folder to a new PC.
    It rewrites every machine-specific path, imports the online access credential into this
    machine's DPAPI store, checks that the voice + model assets are all there,
    and creates the desktop shortcuts.

    Usage:
        powershell -ExecutionPolicy Bypass -File .\setup\Setup-Arch.ps1
        powershell -ExecutionPolicy Bypass -File .\setup\Setup-Arch.ps1 -VerifyOnly
        powershell -ExecutionPolicy Bypass -File .\setup\Setup-Arch.ps1 -Launch
#>

param(
    [switch]$VerifyOnly,
    [switch]$Launch,
    [switch]$SkipKey,
    [switch]$Quick,
    [switch]$NoShortcuts
)

$ErrorActionPreference = 'Continue'
$root = (Resolve-Path (Split-Path -Parent $PSScriptRoot)).Path
$ok = $true

function Say($msg) { Write-Host $msg }
function Step($msg) { Write-Host "`n== $msg" -ForegroundColor Cyan }
function Good($msg) { Write-Host "   OK   $msg" -ForegroundColor Green }
function Bad($msg) { Write-Host "   FAIL $msg" -ForegroundColor Red; $script:ok = $false }
function Warn($msg) { Write-Host "   --   $msg" -ForegroundColor Yellow }

Say ""
Say "  Arch / Nue Assistant - setup on this computer"
Say "  App root: $root"
Say "  ---------------------------------------------"

# ── 0. the filesystem has to support the Chromium sandbox ────────────────
# Chromium needs NTFS-style ACLs. On FAT32/exFAT the Electron app starts
# its main process but can never spawn the GPU/renderer helpers, so the
# window never appears.
$driveLetter = ([System.IO.Path]::GetPathRoot($root)).TrimEnd('\').TrimEnd(':')
$fsCheck = Get-Volume -DriveLetter $driveLetter -ErrorAction SilentlyContinue
if ($fsCheck) {
    if ($fsCheck.FileSystem -eq "NTFS") {
        Good ("filesystem: NTFS on {0} - the Electron app will run" -f $fsCheck.DriveLetter)
    } else {
        Warn ("filesystem: {0} on {1}. Chromium's sandbox needs NTFS, so Arch.exe will NOT open" -f $fsCheck.FileSystem, $fsCheck.DriveLetter)
        Warn ("  Put the folder on an NTFS volume (or reformat it as NTFS) to run the Arch window.")
        Warn ("  The bar (Nue.exe), the voice and the models still work from here.")
    }
}

# ── 0b. Windows loopback TCP health check (2-write cwnd=0 regression guard) ──
# Windows 11 Build 26100/26200/26300 with BBR2 + loopbacklargemtu=enabled can
# collapse cwnd to 0 after the first small send on passive loopback TCP sockets,
# causing local HTTP engines (such as Nue's embedded engine on port 7860) to stall
# on health checks and report a misleading "port in use" error.
function Test-WindowsLoopbackTwoWrite {
    $listener = $null
    $client = $null
    $server = $null
    try {
        $listener = [System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Loopback, 0)
        $listener.Start()
        $port = ([System.Net.IPEndPoint]$listener.LocalEndpoint).Port
        $acceptTask = $listener.AcceptTcpClientAsync()
        $client = [System.Net.Sockets.TcpClient]::new()
        $client.ReceiveTimeout = 1500
        $client.SendTimeout = 1500
        $client.Connect([System.Net.IPAddress]::Loopback, $port)
        if (-not $acceptTask.Wait(1500)) { return $false }
        $server = $acceptTask.Result
        $server.NoDelay = $true
        $client.NoDelay = $true
        $sStream = $server.GetStream()
        $cStream = $client.GetStream()
        $p1 = [System.Text.Encoding]::ASCII.GetBytes("HTTP/1.1 200 OK`r`nContent-Length: 4`r`n`r`n")
        $p2 = [System.Text.Encoding]::ASCII.GetBytes("PING")
        $sStream.Write($p1, 0, $p1.Length)
        $sStream.Flush()
        Start-Sleep -Milliseconds 15
        $sStream.Write($p2, 0, $p2.Length)
        $sStream.Flush()
        $expected = $p1.Length + $p2.Length
        $buf = New-Object byte[] ($expected + 16)
        $got = 0
        while ($got -lt $expected) {
            $n = $cStream.Read($buf, $got, $expected - $got)
            if ($n -le 0) { break }
            $got += $n
        }
        return ($got -eq $expected)
    } catch {
        return $false
    } finally {
        if ($server) { try { $server.Close() } catch {} }
        if ($client) { try { $client.Close() } catch {} }
        if ($listener) { try { $listener.Stop() } catch {} }
    }
}

Step "Checking Windows loopback TCP health"
$isAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
if (Test-WindowsLoopbackTwoWrite) {
    Good "Windows loopback TCP multi-write transport is healthy"
} else {
    Warn "Detected Windows loopback TCP stall (BBR2 + loopbacklargemtu cwnd=0 bug)"
    if (-not $VerifyOnly -and $isAdmin) {
        netsh int ipv4 set global loopbacklargemtu=disable | Out-Null
        netsh int ipv6 set global loopbacklargemtu=disable | Out-Null
        if (Test-WindowsLoopbackTwoWrite) {
            Good "Repaired Windows loopback TCP (disabled loopbacklargemtu for IPv4 & IPv6)"
        } else {
            Bad "Loopback TCP still stalled after disabling loopbacklargemtu; run Set-NetTCPSetting -SettingName * -CongestionProvider CUBIC as Administrator"
        }
    } else {
        Warn "Nue local engine (port 7860) will stall until loopbacklargemtu is disabled."
        Warn "Run these two commands ONCE in an Administrator PowerShell / Command Prompt:"
        Warn "  netsh int ipv4 set global loopbacklargemtu=disable"
        Warn "  netsh int ipv6 set global loopbacklargemtu=disable"
    }
}

# ── 1. check the runtime assets ───────────────────────────────────────────
Step "Checking the installed files"

$hasArch = Test-Path (Join-Path $root "Arch\Arch.exe")
$hasNue  = Test-Path (Join-Path $root "Nue\Nue.exe")

$required = @(
    @{ p = "backend\nue_engine.exe";            what = "backend engine" },
    @{ p = "backend\nue_automation.exe";        what = "mouse, keyboard and screen control" },
    @{ p = "Nue\runtime\vision\nue_vision.exe"; what = "local llama.cpp runtime" }
)
if ($hasArch) {
    $required += @(
        @{ p = "Arch\Arch.exe";                                 what = "Arch application" },
        @{ p = "Arch\resources\app.asar";                       what = "Arch UI bundle" },
        @{ p = "Arch\mathjax\tex-mml-chtml.js";                 what = "LaTeX renderer" },
        @{ p = "Nue\runtime\models\llm\Canto-Fennec-1.7B.gguf"; what = "Canto & Fennec offline model (Canto-Fennec 1.7B)" },
        @{ p = "Nue\runtime\models\llm\Lithos-Math-1.5B.gguf";  what = "Lithos offline math & coding model (1.5B)" }
    )
}
if ($hasNue) {
    $required += @(
        @{ p = "Nue\Nue.exe";                                              what = "Nue application" },
        @{ p = "backend\nue_helper.exe";                                   what = "Nue native stop-hotkey helper" },
        @{ p = "Nue\runtime\models\silero_vad.onnx";                       what = "Silero VAD model" },
        @{ p = "Nue\runtime\models\llm\Nue-Vision-0.8B.gguf";          what = "Nue offline vision/agent model" },
        @{ p = "Nue\runtime\models\llm-vision\Nue-Vision-0.8B-mmproj.gguf"; what = "Nue vision projector" },
        @{ p = "Nue\runtime\speech\kokoro\kokoro-v1.0.onnx";               what = "offline neural TTS engine" }
    )
}

foreach ($r in $required) {
    $f = Join-Path $root $r.p
    if (Test-Path $f) { Good ("{0} ({1})" -f $r.what, $r.p) }
    else { Bad ("MISSING: {0} ({1})" -f $r.what, $r.p) }
}

# ── 2. write the runtime config for THIS machine ─────────────────────────
$cfgDir = Join-Path $env:LOCALAPPDATA "Nue App\config"
$cfgFile = Join-Path $cfgDir ".env"

if (-not $VerifyOnly -and $hasNue) {
    Step "Writing the runtime configuration"

    if (-not (Test-Path $cfgDir)) {
        New-Item -ItemType Directory -Force -Path $cfgDir | Out-Null
        Good "created $cfgDir"
    }

    $template = Join-Path $PSScriptRoot "nue.env.template"
    if (-not (Test-Path $template)) {
        Bad "setup\nue.env.template is missing"
    } else {
        $text = Get-Content $template -Raw
        $text = $text.Replace("__APP_ROOT__", $root)
        # The audio device index is machine specific - let the app pick the
        # Windows default on a new machine.
        $text = ($text -split "`r?`n" |
                 Where-Object { $_ -notmatch "^NEXUS_AUDIO_DEVICE=" }) -join "`r`n"
        [System.IO.File]::WriteAllText($cfgFile, $text, (New-Object System.Text.UTF8Encoding($false)))
        [Environment]::SetEnvironmentVariable("NEXUS_DISCORD_URL", "none", "User")
        Good "wrote $cfgFile"
        Say "        Brain server      = $(Join-Path $root 'backend\nue_engine.exe')"
    }

    # Strip UTF-8 BOM from sites.json if present so Python json.load never fails
    $sitesFile = Join-Path $cfgDir "sites.json"
    if (Test-Path $sitesFile) {
        try {
            $rawBytes = [System.IO.File]::ReadAllBytes($sitesFile)
            if ($rawBytes.Length -ge 3 -and $rawBytes[0] -eq 0xEF -and $rawBytes[1] -eq 0xBB -and $rawBytes[2] -eq 0xBF) {
                $cleanText = [System.Text.Encoding]::UTF8.GetString($rawBytes, 3, $rawBytes.Length - 3)
                [System.IO.File]::WriteAllText($sitesFile, $cleanText, (New-Object System.Text.UTF8Encoding($false)))
                Good "removed UTF-8 BOM from $sitesFile"
            }
        } catch {}
    }

    # Ensure bundled Python runtime is readable by standard users (fixes PermissionError on numpy\__init__.py)
    $pyRuntime = Join-Path $root "Nue\runtime\python"
    if ((Test-Path $pyRuntime) -and $isAdmin) {
        icacls $pyRuntime /grant "*S-1-5-32-545:(OI)(CI)RX" /T /C /Q | Out-Null
        Good "verified standard-user read/execute ACLs on Nue\runtime\python"
    }

    $guardFile = Join-Path (Join-Path $env:LOCALAPPDATA "Nue App") "startup-guard.json"
    [System.IO.File]::WriteAllText($guardFile, '{"unfinished": 0}', (New-Object System.Text.UTF8Encoding($false)))
    Good "reset $guardFile"
}

# ── 3. import the online access credential into this machine's DPAPI store ────────────────
if (-not $VerifyOnly -and -not $SkipKey) {
    Step "Importing the online access credential (for the online Nemotron brain)"

    $secure = Join-Path $root "backend\nue_secure.exe"
    $keyFile = Join-Path $PSScriptRoot "online_bootstrap_key.txt"

    if (-not (Test-Path $secure)) {
        Bad "backend\nue_secure.exe is missing"
    } elseif (-not (Test-Path $keyFile)) {
        Warn "setup\online_bootstrap_key.txt is not present - the ONLINE brain will not work."
        Warn "  Ask for the key and run:  set ONLINE_BOOTSTRAP_KEY=<key>  then  nue_secure.exe bootstrap"
    } else {
        $key = (Get-Content $keyFile -Raw).Trim()
        if (-not $key) {
            Warn "the key file is empty - the ONLINE brain will not work"
        } else {
            $env:ONLINE_BOOTSTRAP_KEY = $key
            $out = & $secure bootstrap 2>&1 | Out-String
            if ($out -match '"ok":\s*true') {
                Good "online access credential stored (encrypted with this machine's DPAPI)"
            } else {
                Bad "could not store the online access credential: $out"
            }
            Remove-Item Env:\ONLINE_BOOTSTRAP_KEY -ErrorAction SilentlyContinue
        }
    }
}

# ── 3b. verify the bundled offline GGUF models ────────────────────────────
if (-not $VerifyOnly -and -not $Quick) {
    Step "Verifying bundled offline models (Canto-Fennec 1.7B + Nue-Vision 0.8B Vision)"
    $cantoModel = Join-Path $root "Nue\runtime\models\llm\Canto-Fennec-1.7B.gguf"
    if (Test-Path $cantoModel) { Good "offline Math, LaTeX & Coding model present: Canto-Fennec-1.7B.gguf" }
    else { Bad "offline Math & Coding model missing: $cantoModel" }
}

# ── 4. desktop shortcuts ─────────────────────────────────────────────────
if (-not $VerifyOnly -and -not $NoShortcuts) {
    Step "Creating the desktop shortcuts"

    $ws = New-Object -ComObject WScript.Shell
    $desktop = [Environment]::GetFolderPath("Desktop")
    $ico = Join-Path $root "Arch\Arch.ico"
    $nueIco = Join-Path $root "Nue\assets\brand\Nue.ico"

    $links = @()
    if ($hasArch) { $links += @{ n = "Arch"; t = (Join-Path $root "Arch\Arch.exe"); w = (Join-Path $root "Arch"); i = $ico } }
    if ($hasNue)  { $links += @{ n = "Nue";  t = (Join-Path $root "Nue\Nue.exe");   w = (Join-Path $root "Nue");  i = $(if (Test-Path $nueIco) { $nueIco } else { $ico }) } }
    foreach ($l in $links) {
        if (-not (Test-Path $l.t)) { Bad ("{0}: target missing ({1})" -f $l.n, $l.t); continue }
        $lnk = Join-Path $desktop ($l.n + ".lnk")
        $existing = $null
        if (Test-Path $lnk) {
            try { $existing = $ws.CreateShortcut($lnk).TargetPath } catch { $existing = $null }
        }
        # Never hijack a shortcut that belongs to a different installation
        # (for example the working copy on C: when this folder is a portable
        # copy on a USB stick). Only refresh our own.
        if ($existing -and -not $existing.StartsWith($root, [System.StringComparison]::OrdinalIgnoreCase)) {
            Warn ("{0}.lnk already points at {1} - left it alone." -f $l.n, $existing)
            continue
        }
        try {
            $s = $ws.CreateShortcut($lnk)
            $s.TargetPath = $l.t
            $s.WorkingDirectory = $l.w
            if ($l.i -and (Test-Path $l.i)) { $s.IconLocation = "$($l.i),0" }
            $s.Description = $l.n
            $s.Save()
            Good ("{0}.lnk -> {1}" -f $l.n, $l.t)
        } catch { Bad ("could not create {0}.lnk: {1}" -f $l.n, $_.Exception.Message) }
    }
    # Repair any legacy Start Menu shortcuts still pointing at removed NueLaunch.exe
    $startMenu = Join-Path $env:APPDATA "Microsoft\Windows\Start Menu\Programs"
    $nueExe = Join-Path $root "Nue\Nue.exe"
    if ((Test-Path $startMenu) -and (Test-Path $nueExe)) {
        Get-ChildItem $startMenu -Recurse -Filter "*.lnk" -ErrorAction SilentlyContinue | ForEach-Object {
            try {
                $sc = $ws.CreateShortcut($_.FullName)
                if ($sc.TargetPath -and $sc.TargetPath -like "*NueLaunch.exe") {
                    $sc.TargetPath = $nueExe
                    $sc.WorkingDirectory = (Join-Path $root "Nue")
                    $sc.Arguments = ""
                    if (Test-Path $ico) { $sc.IconLocation = "$ico,0" }
                    $sc.Save()
                    Good ("Repaired legacy Start Menu shortcut: {0} -> {1}" -f $_.Name, $nueExe)
                }
            } catch {}
        }
    }
}

# ── 5. self test ─────────────────────────────────────────────────────────
if (-not $Quick) {
Step "Self test"

# Verify bundled local GGUF exists for the offline engine.
$localGguf = Join-Path $root "Nue\runtime\models\llm\Canto-Fennec-1.7B.gguf"
if (Test-Path $localGguf) {
    Good "offline GGUF weights ready (Canto-Fennec-1.7B.gguf)"
} else {
    Warn "offline GGUF weights missing ($localGguf)"
}

$engine = Join-Path $root "backend\nue_engine.exe"
if (Test-Path $engine) {
    # Start the engine on a spare port with a per-test Bearer token and verify auth + /api/config.
    $testPort = 19332
    $testTok = [guid]::NewGuid().ToString("N") + [guid]::NewGuid().ToString("N")
    $prevTok = $env:ARCH_API_TOKEN
    try {
        $env:ARCH_API_TOKEN = $testTok
        $p = Start-Process $engine -ArgumentList $testPort -PassThru -WindowStyle Hidden
        $alive = $false
        for ($i = 0; $i -lt 15; $i++) {
            Start-Sleep -Milliseconds 500
            try {
                $cfg = Invoke-WebRequest "http://127.0.0.1:$testPort/api/config" -Headers @{ Authorization = "Bearer $testTok" } -UseBasicParsing -TimeoutSec 3
                if ($cfg.StatusCode -eq 200) { $alive = $true; break }
            } catch { }
        }
        try {
            Invoke-WebRequest "http://127.0.0.1:$testPort/api/shutdown" -Method POST -Headers @{ Authorization = "Bearer $testTok" } -UseBasicParsing -TimeoutSec 2 | Out-Null
            Start-Sleep -Milliseconds 150
        } catch { }
        Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
        if ($alive) { Good "backend engine starts and answers authenticated /api/config" }
        else { Bad "backend engine did not answer on the test port" }
    } catch { Bad "backend engine test failed: $($_.Exception.Message)" }
    finally {
        if ($null -ne $prevTok) { $env:ARCH_API_TOKEN = $prevTok }
        else { Remove-Item Env:\ARCH_API_TOKEN -ErrorAction SilentlyContinue }
    }
}
}

# ── 6. launch ────────────────────────────────────────────────────────────
if ($Launch -and -not $VerifyOnly) {
    Step "Launching"
    Start-Process (Join-Path $root "Arch\Arch.exe") -WorkingDirectory (Join-Path $root "Arch")
    Start-Sleep -Seconds 6
    Start-Process (Join-Path $root "Nue\Nue.exe") -WorkingDirectory (Join-Path $root "Nue")
    Good "Arch and Nue are starting"
}

Say ""
Say "  ---------------------------------------------"
if ($ok) {
    Say "  Setup complete. Launch Arch\Arch.exe or Nue\Nue.exe."
    Say "  The online brain (Nemotron) needs internet; the offline brain works"
    Say "  with no internet at all."
} else {
    Say "  Setup finished with problems - see the FAIL lines above."
}
Say ""
