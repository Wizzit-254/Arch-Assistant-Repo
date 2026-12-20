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
    [switch]$Quick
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

# ── 1. check the runtime assets ───────────────────────────────────────────
Step "Checking the installed files"

$required = @(
    @{ p = "Arch\Arch.exe";                     what = "Arch application" },
    @{ p = "Arch\resources\app.asar";           what = "Arch UI bundle" },
    @{ p = "Arch\mathjax\tex-mml-chtml.js";     what = "LaTeX renderer" },
    @{ p = "backend\nue_engine.exe";            what = "backend engine" },
    @{ p = "backend\nue_brain.exe";             what = "Nue brain bridge" },
    @{ p = "backend\nue_automation.exe";        what = "mouse, keyboard and screen control" },
    @{ p = "Nue\runtime\vision\nue_vision.exe"; what = "local vision sidecar" },
    @{ p = "Nue\runtime\models\llm\Qwen3.5-0.8B-Q4_K_S.gguf"; what = "local compact model" },
    @{ p = "Nue\runtime\models\llm-vision\Qwen3.5-0.8B-mmproj-F16.gguf"; what = "vision projector" },
    @{ p = "Nue\assets\Fable-5.1.mp4";          what = "Fable 5.1 intro clip" },
    @{ p = "Nue\Nue.exe";                       what = "Nue application" },
    @{ p = "ollama\ollama.exe";                 what = "portable local model runtime" },
    @{ p = "ollama\models\manifests-v2\ollama.com\library\luna\latest";  what = "offline Terra 5.3 model" },
    @{ p = "ollama\models\manifests-v2\ollama.com\library\mushy\latest"; what = "offline Chen Instruct 3 model" },
    @{ p = "ollama\models\manifests-v2\ollama.com\library\wun\latest";   what = "offline Fable 5.1 model" }
)

foreach ($r in $required) {
    $f = Join-Path $root $r.p
    if (Test-Path $f) { Good ("{0} ({1})" -f $r.what, $r.p) }
    else { Bad ("MISSING: {0} ({1})" -f $r.what, $r.p) }
}

# ── 2. write the runtime config for THIS machine ─────────────────────────
$cfgDir = Join-Path $env:LOCALAPPDATA "Nue App\config"
$cfgFile = Join-Path $cfgDir ".env"

if (-not $VerifyOnly) {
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
        Set-Content -Path $cfgFile -Value $text -Encoding UTF8
        Good "wrote $cfgFile"
        Say "        Brain server      = $(Join-Path $root 'backend\nue_brain.exe')"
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

# ── 3b. make sure the offline Ollama personas exist ───────────────────────
if (-not $VerifyOnly -and -not $Quick) {
    Step "Preparing the offline models (Terra / Chen / Fable)"

    $olExe = Join-Path $root "ollama\ollama.exe"
    $olModels = Join-Path $root "ollama\models"
    $manifests = Join-Path $olModels "manifests\registry.ollama.ai\library"

    if (-not (Test-Path $olExe)) {
        Warn "ollama\ollama.exe is missing - the offline brains fall back to the small bundled model"
    } else {
        $env:OLLAMA_MODELS = $olModels
        $env:OLLAMA_HOST = "127.0.0.1:53773"
        try {
            # The base models have to be in the store before the personas can
            # be created from their Modelfiles.
            foreach ($base in @("dolphin-phi:2.7b-v2.6-q4_K_S", "dolphin-mistral:7b-v2.8-q4_K_S")) {
                $short = $base.Split(":")[0]
                $tag = $base.Split(":")[1]
                $have = Test-Path (Join-Path $manifests $short $tag)
                if ($have) { Good "base model present: $base" }
                else { Warn "base model missing: $base (run: ollama pull $base)" }
            }

            $defs = @(
                @{ name = "luna";  file = "Luna.Modelfile" },
                @{ name = "mushy"; file = "Mushy.Modelfile" },
                @{ name = "wun";   file = "Wun.Modelfile" }
            )
            foreach ($d in $defs) {
                $found = (Test-Path (Join-Path $olModels "manifests-v2\ollama.com\library\$($d.name)\latest")) -or
                          (Test-Path (Join-Path $manifests $d.name "latest"))
                if ($found) {
                    Good "offline persona present: $($d.name)"
                    continue
                }
                $mf = Join-Path $root "Nue\runtime\models\llm\$($d.file)"
                if (-not (Test-Path $mf)) { Bad "Modelfile missing: $mf"; continue }
                $out = & $olExe create $d.name -f $mf 2>&1 | Out-String
                $made = (Test-Path (Join-Path $olModels "manifests-v2\ollama.com\library\$($d.name)\latest")) -or
                        (Test-Path (Join-Path $manifests $d.name "latest"))
                if ($out -match "success" -or $made) {
                    Good "created offline persona: $($d.name)"
                } else {
                    Bad "could not create $($d.name): " + ($out -replace "\s+", " ").Substring(0, [Math]::Min(160, ($out -replace "\s+", " ").Length))
                }
            }
        } finally {
            Remove-Item Env:\OLLAMA_MODELS -ErrorAction SilentlyContinue
            Remove-Item Env:\OLLAMA_HOST -ErrorAction SilentlyContinue
        }
    }
}

# ── 4. desktop shortcuts ─────────────────────────────────────────────────
if (-not $VerifyOnly) {
    Step "Creating the desktop shortcuts"

    $ws = New-Object -ComObject WScript.Shell
    $desktop = [Environment]::GetFolderPath("Desktop")
    $ico = Join-Path $root "Arch\Arch.ico"

    $links = @(
        @{ n = "Arch"; t = (Join-Path $root "Arch\Arch.exe"); w = (Join-Path $root "Arch") },
        @{ n = "Nue";  t = (Join-Path $root "Nue\Nue.exe");   w = (Join-Path $root "Nue") }
    )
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
            if (Test-Path $ico) { $s.IconLocation = "$ico,0" }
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

# Ask one of the offline models a question - proves the local weights load.
$olExe2 = Join-Path $root "ollama\ollama.exe"
$olModels2 = Join-Path $root "ollama\models"
if ((Test-Path $olExe2) -and (Test-Path $olModels2)) {
    try {
        $env:OLLAMA_MODELS = $olModels2
        $env:OLLAMA_HOST = "127.0.0.1:53773"
        $body = '{"model":"luna","messages":[{"role":"user","content":"Reply with the single word: ready"}],"stream":false,"options":{"num_predict":16}}'
        $ans = Invoke-WebRequest "http://127.0.0.1:53773/api/chat" -Method POST -Body $body -ContentType "application/json" -UseBasicParsing -TimeoutSec 180
        if ($ans.StatusCode -eq 200) { Good "offline model answers (luna / Terra 5.3)" }
        else { Bad "offline model test returned HTTP $($ans.StatusCode)" }
    } catch {
        Warn ("offline model test did not complete: " + $_.Exception.Message)
    } finally {
        Remove-Item Env:\OLLAMA_MODELS -ErrorAction SilentlyContinue
        Remove-Item Env:\OLLAMA_HOST -ErrorAction SilentlyContinue
    }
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
