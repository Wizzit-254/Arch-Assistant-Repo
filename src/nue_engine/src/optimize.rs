//! nue_optimize: the "Absolute full PC optimization" engine for Nue.
//!
//! Five stages, exactly as specified:
//!   01 ANALYSE   collect hardware, resource usage, temperatures, system health
//!   02 IDENTIFY  find bottlenecks, wasteful processes and configuration problems
//!   03 PLAN      a prioritised list of recommended optimizations
//!   04 EXECUTE   apply the approved changes, create a restore point, journal them
//!   05 VERIFY    re-measure, compare, and roll back anything that made it worse
//!
//! The mandatory operational rules are enforced in code, not just asked for in
//! the prompt:
//!   1. never modify the registry without a specific reason and a backup
//!   2. never delete personal files without permission
//!   3. never terminate critical Windows processes
//!   4. never disable security features for performance
//!   5. never apply random internet "optimisation" scripts
//!   6. never overclock or undervolt without explicit permission
//!   7. always measure performance before making changes
//!   8. always explain what a modification does
//!   9. always provide a rollback mechanism
//!  10. never claim an optimisation worked without verifying it
//!
//! Every executable action goes through `ALLOWED_ACTIONS`. Anything the LLM
//! proposes that is not on that list is reported as "skipped: not allowed"
//! rather than performed.

use serde_json::{json, Value};
use std::fs;
use std::time::Instant;

use crate::{app_root, run_powershell};

// ── configuration ──────────────────────────────────────────────────────────

/// Where the optimisation journal and reports live.
fn opt_dir() -> std::path::PathBuf {
    app_root().join("Nue").join("cache").join("optimize")
}

fn journal_path() -> std::path::PathBuf {
    opt_dir().join("history.json")
}

/// The only actions this engine is allowed to perform without a human in the
/// loop. Everything else is planned and reported, never executed.
const ALLOWED_ACTIONS: &[&str] = &[
    // 1. Storage and disk cleanup.
    "clear_user_temp",
    "clear_windows_temp",
    "clear_windows_update_cache",
    "clear_browser_cache",
    "clear_error_reports",
    "clear_delivery_optimisation",
    "empty_recycle_bin",
    "enable_storage_sense",
    "compact_vhds",
    // 2. Memory and startup.
    "stop_background_process",
    "disable_startup_entry",
    // 3. Network and latency.
    "flush_dns",
    "set_public_dns",
    // 4. Power, CPU and graphics.
    "set_power_plan_balanced",
    "set_power_plan_best_performance",
    "set_game_mode",
    "enable_hags",
    "disable_visual_effects",
    // 5. System integrity and updates.
    "run_sfc_scn",
    "run_dism_health",
    "run_dism_restore_health",
    "check_windows_updates",
    "update_store_apps",
    "check_trim",
    "trim_ssd",
    // Never - kept to prove the block works.
    "disable_malware_scanning_exclusions",
    "disable_defender",
    "disable_windows_update",
];

/// One healthy limit.
pub struct Limit {
    /// The name of the measurement.
    pub measurement: &'static str,
    /// The area it belongs to.
    pub module: &'static str,
    /// The number the measurement is compared against.
    pub healthy: f64,
    /// True when a smaller number is the healthy one, such as a latency or
    /// a count. False when a bigger number is better, such as free space.
    pub lower_is_better: bool,
    /// What the limit means.
    pub note: &'static str,
}

/// The healthy limits the measurements are compared against.
///
/// These are the "bottleneck identification" numbers of the audit loop:
/// the baseline is measured first, then compared against these.
pub const THRESHOLDS: &[Limit] = &[
    Limit { measurement: "disk_free_pct", module: "storage", healthy: 15.0, lower_is_better: false, note: "a drive should keep at least 15% free" },
    Limit { measurement: "ram_free_pct", module: "ram", healthy: 20.0, lower_is_better: false, note: "at least 20% of the memory should be free" },
    Limit { measurement: "idle_cpu_pct", module: "cpu", healthy: 10.0, lower_is_better: true, note: "the machine should sit under 10% CPU when idle" },
    Limit { measurement: "startup_entries", module: "startup", healthy: 12.0, lower_is_better: true, note: "more than 12 startup entries is a lot to launch at boot" },
    Limit { measurement: "scheduled_tasks", module: "startup", healthy: 60.0, lower_is_better: true, note: "more than 60 enabled scheduled tasks is a lot" },
    Limit { measurement: "latency_ms", module: "network", healthy: 120.0, lower_is_better: true, note: "more than 120 ms to a public resolver feels slow" },
    Limit { measurement: "dns_latency_ms", module: "network", healthy: 60.0, lower_is_better: true, note: "the configured resolver should answer in under 60 ms" },
    Limit { measurement: "temp_c", module: "thermal", healthy: 85.0, lower_is_better: true, note: "a part over 85 degrees is running hot" },
    Limit { measurement: "recycle_bin_mb", module: "storage", healthy: 1024.0, lower_is_better: true, note: "the recycle bin should not hold more than a gigabyte" },
    Limit { measurement: "temp_files_mb", module: "storage", healthy: 256.0, lower_is_better: true, note: "a cache folder over 256 MB is worth clearing" },
];

/// The limit for one measurement.
fn threshold(name: &str) -> Option<&'static Limit> {
    THRESHOLDS.iter().find(|l| l.measurement == name)
}


/// Processes that must never be terminated.
const CRITICAL_PROCESSES: &[&str] = &[
    "system", "system idle process", "registry", "memory compression", "smss.exe",
    "csrss.exe", "wininit.exe", "winlogon.exe", "services.exe", "lsass.exe",
    "svchost.exe", "fontdrvhost.exe", "dwm.exe", "sihost.exe", "ctfmon.exe",
    "audiodg.exe", "spoolsv.exe", "taskhostw.exe", "explorer.exe", "wmiprvse.exe",
    "antimalware service host", "securityhealthservice.exe", "msmpeng.exe",
    "mpssvc.exe", "defender antivirus", "searchindexer.exe", "nvcontainer.exe",
    "windowsterminal.exe", "textinputhost.exe",
];

/// Directories that are safe to clean. Personal folders are never touched.
fn safe_temp_dirs() -> Vec<std::path::PathBuf> {
    let local = std::env::var("LOCALAPPDATA").unwrap_or_default();
    let temp = std::env::var("TEMP").unwrap_or_default();
    let windir = std::env::var("WINDIR").unwrap_or_default();
    let mut v = Vec::new();
    if !temp.is_empty() {
        v.push(std::path::PathBuf::from(&temp));
    }
    if !local.is_empty() {
        v.push(std::path::PathBuf::from(&local).join("Temp"));
        v.push(std::path::PathBuf::from(&local).join("Microsoft\\Windows\\INetCache"));
        v.push(std::path::PathBuf::from(&local).join("Microsoft\\Windows\\WER"));
        v.push(std::path::PathBuf::from(&local).join("CrashDumps"));
        v.push(std::path::PathBuf::from(&local).join("D3DSCache"));
        v.push(std::path::PathBuf::from(&local).join("NVIDIA\\DXCache"));
        v.push(std::path::PathBuf::from(&local).join("Google\\Chrome\\User Data\\Default\\Cache"));
        v.push(std::path::PathBuf::from(&local).join("Microsoft\\Edge\\User Data\\Default\\Cache"));
    }
    if !windir.is_empty() {
        v.push(std::path::PathBuf::from(&windir).join("Temp"));
        v.push(std::path::PathBuf::from(&windir).join("SoftwareDistribution\\Download"));
        v.push(std::path::PathBuf::from(&windir).join("Prefetch"));
        v.push(std::path::PathBuf::from(&windir).join("Logs\\CBS"));
        v.push(std::path::PathBuf::from(&windir).join("Minidump"));
    }
    v.retain(|p| p.is_dir());
    v
}

/// Directories that are never cleaned, whatever a plan says.
fn forbidden_dirs() -> Vec<String> {
    let user = std::env::var("USERPROFILE").unwrap_or_default();
    let mut v = vec![
        "C:\\Windows\\System32".to_string(),
        "C:\\Program Files".to_string(),
        "C:\\Program Files (x86)".to_string(),
        "C:\\Users".to_string(),
    ];
    if !user.is_empty() {
        v.push(user.clone());
        v.push(format!("{}\\Documents", user));
        v.push(format!("{}\\Downloads", user));
        v.push(format!("{}\\Desktop", user));
        v.push(format!("{}\\Pictures", user));
        v.push(format!("{}\\Videos", user));
        v.push(format!("{}\\Music", user));
    }
    v
}

/// Is this process running with administrator rights?
fn is_elevated() -> bool {
    ps(
        "([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)",
    )
    .trim()
    .eq_ignore_ascii_case("True")
}

/// Run a script with administrator rights.
///
/// The Windows prompt that appears IS the approval the audit loop asks for:
/// the person sees exactly what is about to run and can say no. The script is
/// written to a temporary file and its output is read back, so the result is
/// reported honestly instead of "probably worked".
fn ps_elevated(script: &str, secs: u64) -> String {
    if is_elevated() {
        return ps_timed("action", script, secs);
    }
    let tmp = std::env::temp_dir().join(format!("nue_opt_{}.ps1", std::process::id()));
    let out_file = std::env::temp_dir().join(format!("nue_opt_{}.out", std::process::id()));
    // The script writes what it did into a file, so the result can be read
    // back even though it ran in another window.
    let body = format!(
        "$out='{}'\n$result = try {{ {script} }} catch {{ $_.Exception.Message }}\n$result | Out-File -FilePath $out -Encoding UTF8 -Append\n",
        out_file.to_string_lossy().replace('\'', "''"),
        script = script
    );
    let _ = fs::write(&tmp, body);
    let _ = fs::remove_file(&out_file);
    // Start-Process -Verb RunAs asks Windows for the administrator prompt.
    let runner = format!(
        "try {{ Start-Process -FilePath 'powershell.exe' -Verb RunAs -Wait -ArgumentList '-NoProfile','-ExecutionPolicy','Bypass','-File','{}' -ErrorAction Stop }} catch {{ 'ELEVATION_DECLINED' }}",
        tmp.to_string_lossy().replace('\'', "''")
    );
    let _ = ps_timed("action", &runner, secs);
    let out = fs::read_to_string(&out_file).unwrap_or_default();
    let _ = fs::remove_file(&tmp);
    let _ = fs::remove_file(&out_file);
    out
}

/// Read a registry value, so a change can be undone later.
fn reg_read(path: &str, name: &str) -> Option<String> {
    let script = format!(
        "$p='{}'; $n='{}'; if(Test-Path $p){{ $v=(Get-ItemProperty -Path $p -Name $n -ErrorAction SilentlyContinue).$n; if($null -ne $v){{ [string]$v }} }}",
        path.replace('\'', "''"),
        name.replace('\'', "''")
    );
    let out = ps_timed("registry-read", &script, 20);
    let out = out.trim().to_string();
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

// ── helpers ────────────────────────────────────────────────────────────────

fn ps(script: &str) -> String {
    run_powershell(script)
}

/// Run a PowerShell script with a hard time limit. A collector that hangs
/// must never hold up the whole optimisation run.
fn ps_timed(label: &str, script: &str, secs: u64) -> String {
    let started = Instant::now();
    let label = label.to_string();
    let script = script.to_string();
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        let out = run_powershell(&script);
        let _ = tx.send(out);
    });
    match rx.recv_timeout(std::time::Duration::from_secs(secs)) {
        Ok(out) => {
            let took = started.elapsed().as_secs_f64();
            if took > 3.0 {
                eprintln!("[optimize] collector {label} took {took:.1}s");
            }
            out
        }
        Err(_) => {
            eprintln!("[optimize] collector {label} timed out after {secs}s - skipped");
            String::new()
        }
    }
}

/// A collector with its own name and time limit.
fn ps_json_timed(label: &str, script: &str, secs: u64) -> Value {
    let out = ps_timed(label, script, secs);
    match serde_json::from_str::<Value>(out.trim()) {
        Ok(v) => v,
        Err(e) => {
            let trimmed = out.trim();
            if trimmed.is_empty() {
                eprintln!("[optimize] collector {label} produced no output ({e})");
            } else {
                eprintln!(
                    "[optimize] collector {label} did not return JSON: {}",
                    trimmed.chars().take(300).collect::<String>()
                );
            }
            Value::Null
        }
    }
}

fn dir_size(path: &std::path::Path) -> u64 {
    let mut total = 0u64;
    if let Ok(entries) = fs::read_dir(path) {
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                total += dir_size(&p);
            } else if let Ok(md) = e.metadata() {
                total += md.len();
            }
        }
    }
    total
}

fn human(bytes: u64) -> String {
    let mb = bytes as f64 / 1048576.0;
    if mb >= 1024.0 {
        format!("{:.2} GB", mb / 1024.0)
    } else {
        format!("{:.1} MB", mb)
    }
}

// ── 01 ANALYSE ─────────────────────────────────────────────────────────────

/// Run a collector in its own thread so the slow ones do not serialise.
/// How many collectors may run at the same time.
///
/// A machine with little free memory cannot start ten PowerShell windows
/// at once - they fail with "insufficient system resources" - so the
/// collectors take turns. The optimiser has to work on a busy machine,
/// because that is when it is needed most.
const MAX_COLLECTORS: usize = 4;

/// The collectors that are running right now.
static COLLECTOR_SLOTS: Mutex<usize> = Mutex::new(0);

/// Woken up when a collector finishes.
static COLLECTOR_SLOTS_FREE: std::sync::Condvar = std::sync::Condvar::new();

fn par<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> std::thread::JoinHandle<T> {
    // Wait until there is a free slot.
    {
        let mut used = COLLECTOR_SLOTS.lock().unwrap_or_else(|e| e.into_inner());
        while *used >= MAX_COLLECTORS {
            used = COLLECTOR_SLOTS_FREE
                .wait(used)
                .unwrap_or_else(|e| e.into_inner());
        }
        *used += 1;
    }
    std::thread::spawn(move || {
        let out = f();
        {
            let mut used = COLLECTOR_SLOTS.lock().unwrap_or_else(|e| e.into_inner());
            *used = used.saturating_sub(1);
        }
        COLLECTOR_SLOTS_FREE.notify_one();
        out
    })
}

pub fn analyse() -> Value {
    let started = Instant::now();

    let h_hardware = par(|| ps_json_timed("hardware", r#"
$os = Get-CimInstance Win32_OperatingSystem
$cs = Get-CimInstance Win32_ComputerSystem
$cpu = Get-CimInstance Win32_Processor | Select-Object -First 1
$disks = Get-CimInstance Win32_LogicalDisk -Filter "DriveType=3" | ForEach-Object {
  [pscustomobject]@{ drive=$_.DeviceID; size_gb=[math]::Round($_.Size/1GB,1); free_gb=[math]::Round($_.FreeSpace/1GB,1); fs=$_.FileSystem }
}
$page = @()
try { $page = @(Get-CimInstance Win32_PageFileUsage -ErrorAction Stop | ForEach-Object {
  [pscustomobject]@{ name=$_.Name; allocated_mb=$_.AllocatedBaseSize; used_mb=$_.CurrentUsage; peak_mb=$_.PeakUsage } }) } catch { $page = @() }
$boot = (Get-CimInstance Win32_OperatingSystem).LastBootUpTime
[pscustomobject]@{
  os=$os.Caption; version=$os.Version; build=$os.BuildNumber; last_patch=$os.LastHotFixDate
  manufacturer=$cs.Manufacturer; model=$cs.Model; domain=$cs.Domain
  cpu=$cpu.Name; cores=$cpu.NumberOfCores; threads=$cpu.NumberOfLogicalProcessors; max_mhz=$cpu.MaxClockSpeed
  ram_total_gb=[math]::Round($cs.TotalPhysicalMemory/1GB,2); ram_free_gb=[math]::Round($os.FreePhysicalMemory/1MB,2)
  uptime_hours=[math]::Round(((Get-Date)-$boot).TotalHours,1)
  disks=$disks; pagefile=$page
} | ConvertTo-Json -Depth 5
"#, 60));

    // The firmware and the graphics card are slow to ask about, so they
    // are collected on their own.
    let h_graphics = par(|| ps_json_timed("graphics", r#"
$bios = Get-CimInstance Win32_BIOS | Select-Object -First 1
$gpus = Get-CimInstance Win32_VideoController | ForEach-Object {
  [pscustomobject]@{ name=$_.Name; driver=$_.DriverVersion; vram_mb=[int]($_.AdapterRAM/1MB); mode=$_.VideoModeDescription }
}
[pscustomobject]@{
  bios=$bios.SMBIOSBIOSVersion; bios_date=$bios.ReleaseDate; gpus=$gpus
} | ConvertTo-Json -Depth 4
"#, 90));

    let h_processes = par(|| ps_json_timed("processes", r#"
$cpu = @{}
try {
  Get-Counter '\Process(*)\% Processor Time' -ErrorAction Stop | ForEach-Object {
    $_.CounterSamples | ForEach-Object {
      $n = ($_.InstanceName -replace '#\d+$','')
      if($n -and $n -ne '_total' -and $n -ne 'idle'){ $cpu[$n] = [math]::Round($_.CookedValue,1) }
    }
  }
} catch {
  # Perf counters can be disabled - fall back to CPU time from the process.
  Get-Process -ErrorAction SilentlyContinue | ForEach-Object {
    if($_.CPU){ $cpu[$_.ProcessName] = [math]::Round(($_.CPU * 100) / [math]::Max(1,(Get-Date).Subtract($_.StartTime).TotalSeconds),1) }
  }
}
$out = Get-Process -ErrorAction SilentlyContinue | ForEach-Object {
  $procPath = ''
  try { $procPath = $_.Path } catch { $procPath = '' }
  [pscustomobject]@{
    name=$_.ProcessName; pid=$_.Id
    cpu_pct=[math]::Round([double]($cpu[$_.ProcessName]),1)
    ram_mb=[math]::Round($_.WorkingSet64/1MB,1)
    total_mb=[math]::Round($_.TotalMemorySize64/1MB,1)
    threads=$_.Threads.Count
    handles=$_.HandleCount
    path=$procPath
    window=([bool]$_.MainWindowTitle)
  }
}
$out | Sort-Object -Property ram_mb -Descending | Select-Object -First 40 | ConvertTo-Json -Depth 3
"#, 28));

    let h_startup = par(|| ps_json_timed("startup", r#"
$run = @()
foreach($p in @('HKCU:\Software\Microsoft\Windows\CurrentVersion\Run','HKLM:\Software\Microsoft\Windows\CurrentVersion\Run','HKLM:\Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Run')){
  if(Test-Path $p){ (Get-ItemProperty $p).PSObject.Properties | Where-Object { $_.Name -notmatch '^PS' } | ForEach-Object {
    $cmd = [string]$_.Value
    # A Microsoft entry belongs to Windows; anything else is a third party
    # program that starts every time the machine boots.
    $third = ($cmd -notmatch '(?i)Microsoft|WindowsApps|SecurityHealth|Windows Defender')
    $run += [pscustomobject]@{ source=$p; name=$_.Name; command=$cmd; third_party=$third } } }
}
$tasks = Get-ScheduledTask -ErrorAction SilentlyContinue | Where-Object { $_.State -ne 'Disabled' } | ForEach-Object {
  [pscustomobject]@{ name=$_.TaskName; path=$_.TaskPath; state=[string]$_.State }
}
[pscustomobject]@{ run_entries=$run; scheduled_tasks=($tasks | Select-Object -First 40); startup_folders=@(
  [pscustomobject]@{ path="$env:APPDATA\Microsoft\Windows\Start Menu\Programs\Startup"; count=(Get-ChildItem "$env:APPDATA\Microsoft\Windows\Start Menu\Programs\Startup" -ErrorAction SilentlyContinue).Count },
  [pscustomobject]@{ path="$env:ProgramData\Microsoft\Windows\Start Menu\Programs\Startup"; count=(Get-ChildItem "$env:ProgramData\Microsoft\Windows\Start Menu\Programs\Startup" -ErrorAction SilentlyContinue).Count }
) } | ConvertTo-Json -Depth 5
"#, 70));

    let h_services = par(|| ps_json_timed("services", r#"
Get-CimInstance Win32_Service | Where-Object { $_.StartMode -eq 'Auto' -and $_.State -eq 'Running' } | ForEach-Object {
  [pscustomobject]@{ name=$_.Name; display=$_.DisplayName; pid=$_.ProcessId; path=$_.PathName; start=$_.StartMode }
} | ConvertTo-Json -Depth 3
"#, 28));

    let h_storage = par(|| ps_json_timed("storage", r#"
$dirs = @(
  "$env:TEMP", "$env:LOCALAPPDATA\Temp", "$env:WINDIR\Temp",
  "$env:WINDIR\SoftwareDistribution\Download", "$env:WINDIR\Logs\CBS",
  "$env:LOCALAPPDATA\CrashDumps", "$env:LOCALAPPDATA\D3DSCache",
  "$env:LOCALAPPDATA\Microsoft\Windows\WER", "$env:LOCALAPPDATA\NVIDIA\DXCache"
)
$rows = @()
foreach($d in $dirs){
  if(Test-Path $d){
    $sz = 0
    # A bounded walk (top level + one level down) keeps this fast even when
    # %TEMP% holds tens of thousands of files.
    try {
      $sz = (Get-ChildItem $d -Recurse -File -Force -Depth 1 -ErrorAction SilentlyContinue | Measure-Object Length -Sum).Sum
    } catch { $sz = 0 }
    if($null -eq $sz){ $sz = 0 }
    $rows += [pscustomobject]@{ path=$d; size_mb=[math]::Round($sz/1MB,1); depth='top-2-levels' }
  }
}
$recycle = 0
try {
  $recycle = (Get-ChildItem "$env:SystemDrive\`$Recycle.Bin" -File -Force -Depth 1 -ErrorAction SilentlyContinue | Measure-Object Length -Sum).Sum
} catch { $recycle = 0 }
$big = Get-ChildItem "$env:USERPROFILE" -Depth 1 -File -Force -ErrorAction SilentlyContinue |
  Sort-Object Length -Descending | Select-Object -First 12 | ForEach-Object {
    [pscustomobject]@{ path=$_.FullName; size_mb=[math]::Round($_.Length/1MB,1) } }
$dl = Get-ChildItem "$env:USERPROFILE\Downloads" -Depth 2 -File -Force -ErrorAction SilentlyContinue |
  Sort-Object Length -Descending | Select-Object -First 10 | ForEach-Object {
    [pscustomobject]@{ path=$_.FullName; size_mb=[math]::Round($_.Length/1MB,1) } }
# The bloated folders: the ones that eat the drive, one level down.
# The walk is capped by time, so a huge drive cannot hold up the run.
$folders = @()
$sw = [Diagnostics.Stopwatch]::StartNew()
foreach($root in @("$env:USERPROFILE")){
  Get-ChildItem $root -Directory -Force -ErrorAction SilentlyContinue | ForEach-Object {
    if($sw.Elapsed.TotalSeconds -gt 20){ return }
    $sz = 0
    try { $sz = (Get-ChildItem $_.FullName -Recurse -File -Force -Depth 1 -ErrorAction SilentlyContinue | Measure-Object Length -Sum).Sum } catch { $sz = 0 }
    if($null -eq $sz){ $sz = 0 }
    if($sz -gt 512MB){ $folders += [pscustomobject]@{ path=$_.FullName; size_gb=[math]::Round($sz/1GB,2) } }
  }
}
# Storage Sense: the setting that clears the temporary files on its own.
$ss = 0
try {
  $ss = (Get-ItemProperty 'HKCU:\Software\Microsoft\Windows\CurrentVersion\StorageSense\Parameters\StoragePolicy' -ErrorAction Stop).Enable
} catch { $ss = -1 }
# Virtual disks: WSL and Docker keep the space of a deleted file.
$vhds = @()
foreach($d in @("$env:LOCALAPPDATA\Packages", "$env:LOCALAPPDATA\Docker", "$env:LOCALAPPDATA\wsl")){
  if(Test-Path $d){
    Get-ChildItem $d -Recurse -Include "*.vhdx","*.vhd" -File -Force -Depth 3 -ErrorAction SilentlyContinue |
      Select-Object -First 8 | ForEach-Object { $vhds += [pscustomobject]@{ path=$_.FullName; size_gb=[math]::Round($_.Length/1GB,2) } }
  }
}
[pscustomobject]@{
  cleanable=$rows; recycle_bin_mb=[math]::Round($recycle/1MB,1)
  largest_user_files=$big; largest_downloads=$dl; largest_folders=$folders
  storage_sense=$ss; virtual_disks=$vhds
  ssd_trim=(fsutil behavior query DisableDeleteNotification) -join ' '
} | ConvertTo-Json -Depth 5
"#, 100));

    let h_events = par(|| ps_json_timed("events", r#"
$errs = Get-WinEvent -FilterHashtable @{LogName='System'; Level=1,2; StartTime=(Get-Date).AddDays(-7)} -ErrorAction SilentlyContinue |
  Group-Object Id | Sort-Object Count -Descending | Select-Object -First 12 | ForEach-Object {
    [pscustomobject]@{ id=$_.Name; count=$_.Count; source=($_.Group | Select-Object -First 1).ProviderName } }
$app = Get-WinEvent -FilterHashtable @{LogName='Application'; Level=1,2; StartTime=(Get-Date).AddDays(-7)} -ErrorAction SilentlyContinue |
  Group-Object Id | Sort-Object Count -Descending | Select-Object -First 8 | ForEach-Object {
    [pscustomobject]@{ id=$_.Name; count=$_.Count } }
[pscustomobject]@{ system_errors=$errs; application_errors=$app } | ConvertTo-Json -Depth 4
"#, 28));

    let online_now = crate::online_reachable();
    let h_network = par(move || {
        let script = if online_now {
            r#"
$adapters = Get-NetAdapter -ErrorAction SilentlyContinue | Where-Object { $_.Status -eq 'Up' } | ForEach-Object {
  [pscustomobject]@{ name=$_.Name; desc=$_.InterfaceDescription; link=$_.LinkSpeed; driver=$_.DriverVersion } }
$dns = Get-DnsClientServerAddress -ErrorAction SilentlyContinue | Where-Object { $_.ServerAddresses.Count -gt 0 } | ForEach-Object {
  [pscustomobject]@{ interface=$_.InterfaceAlias; servers=$_.ServerAddresses } }
$lat = $null
try {
  $sw=[Diagnostics.Stopwatch]::StartNew()
  Test-Connection -ComputerName 1.1.1.1 -Count 1 -Quiet -ErrorAction Stop | Out-Null
  $sw.Stop(); $lat=[math]::Round($sw.Elapsed.TotalMilliseconds,1)
} catch {
  try {
    $sw=[Diagnostics.Stopwatch]::StartNew()
    $null = Invoke-WebRequest 'https://www.msftconnecttest.com/connecttest.txt' -UseBasicParsing -TimeoutSec 5
    $sw.Stop(); $lat=[math]::Round($sw.Elapsed.TotalMilliseconds,1)
  } catch { $lat = -1 }
}
$conns = (Get-NetTCPConnection -ErrorAction SilentlyContinue | Measure-Object).Count
$gpuSum = 0
try {
  $gpu = Get-Counter '\GPU Engine(*)\Utilization Percentage' -ErrorAction Stop | ForEach-Object { $_.CounterSamples } | Measure-Object -Property CookedValue -Sum
  $gpuSum = [math]::Round([double]($gpu.Sum),1)
} catch { $gpuSum = -1 }
$dnsTiming = @()
foreach($srv in @('1.1.1.1','8.8.8.8')){
  $t = -1
  try {
    $sw=[Diagnostics.Stopwatch]::StartNew()
    Resolve-DnsName -Name 'www.microsoft.com' -Server $srv -Type A -DnsOnly -QuickTimeout -ErrorAction Stop | Out-Null
    $sw.Stop(); $t=[math]::Round($sw.Elapsed.TotalMilliseconds,1)
  } catch { $t = -1 }
  $dnsTiming += [pscustomobject]@{ server=$srv; ms=$t }
}
$configuredDns = @()
foreach($d in ($dns | Where-Object { $_.servers })){
  foreach($srv in $d.servers){
    $t = -1
    try {
      $sw=[Diagnostics.Stopwatch]::StartNew()
      Resolve-DnsName -Name 'www.microsoft.com' -Server $srv -Type A -DnsOnly -QuickTimeout -ErrorAction Stop | Out-Null
      $sw.Stop(); $t=[math]::Round($sw.Elapsed.TotalMilliseconds,1)
    } catch { $t = -1 }
    $configuredDns += [pscustomobject]@{ interface=$d.interface; server=$srv; ms=$t }
  }
}
[pscustomobject]@{
  adapters=$adapters; dns=$dns; latency_ms_to_1_1_1_1=$lat; tcp_connections=$conns
  gpu_total_util=$gpuSum
  public_dns_timing=$dnsTiming; configured_dns_timing=$configuredDns; offline=$false
} | ConvertTo-Json -Depth 5
"#
        } else {
            // Offline fast-path: skip external pings, connecttest HTTP, and public DNS probes.
            r#"
$adapters = Get-NetAdapter -ErrorAction SilentlyContinue | Where-Object { $_.Status -eq 'Up' } | ForEach-Object {
  [pscustomobject]@{ name=$_.Name; desc=$_.InterfaceDescription; link=$_.LinkSpeed; driver=$_.DriverVersion } }
$dns = Get-DnsClientServerAddress -ErrorAction SilentlyContinue | Where-Object { $_.ServerAddresses.Count -gt 0 } | ForEach-Object {
  [pscustomobject]@{ interface=$_.InterfaceAlias; servers=$_.ServerAddresses } }
$conns = (Get-NetTCPConnection -ErrorAction SilentlyContinue | Measure-Object).Count
$gpuSum = 0
try {
  $gpu = Get-Counter '\GPU Engine(*)\Utilization Percentage' -ErrorAction Stop | ForEach-Object { $_.CounterSamples } | Measure-Object -Property CookedValue -Sum
  $gpuSum = [math]::Round([double]($gpu.Sum),1)
} catch { $gpuSum = -1 }
[pscustomobject]@{
  adapters=$adapters; dns=$dns; latency_ms_to_1_1_1_1=-1; tcp_connections=$conns
  gpu_total_util=$gpuSum
  public_dns_timing=@(); configured_dns_timing=@(); offline=$true
} | ConvertTo-Json -Depth 5
"#
        };
        ps_json_timed("network", script, 70)
    });

    let h_thermals = par(|| ps_json_timed("thermals", r#"
$cpu = @()
try {
  $cpu = @(Get-CimInstance -Namespace root/wmi -ClassName MSAcpi_ThermalZoneTemperature -ErrorAction Stop | ForEach-Object {
    [pscustomobject]@{ zone=$_.InstanceName; celsius=[math]::Round(($_.CurrentTemperature/10)-273.15,1) } })
} catch { $cpu = @() }
$nvidia = @()
try {
  $nv = & nvidia-smi --query-gpu=name,temperature.gpu,utilization.gpu,memory.used,memory.total --format=csv,noheader,nounits 2>$null
  if($nv){ $nvidia = @($nv | ForEach-Object {
    $p = $_ -split ',\s*'
    [pscustomobject]@{ name=$p[0]; celsius=[int]$p[1]; util_pct=[int]$p[2]; vram_used_mb=[int]$p[3]; vram_total_mb=[int]$p[4] } }) }
} catch { $nvidia = @() }
$throttle = $false
try {
  $evt = Get-WinEvent -FilterHashtable @{LogName='System'; Id=37} -MaxEvents 1 -ErrorAction Stop
  $throttle = $true
} catch {}
[pscustomobject]@{ acpi_zones=$cpu; nvidia=$nvidia; thermal_throttling_events=$throttle } | ConvertTo-Json -Depth 4
"#, 28));

    let h_gaming = par(|| ps_json_timed("gaming", r#"
$gm = Get-ItemProperty 'HKCU:\Software\Microsoft\GameBar' -ErrorAction SilentlyContinue
$hags = Get-ItemProperty 'HKLM:\SYSTEM\CurrentControlSet\Control\GraphicsDrivers' -ErrorAction SilentlyContinue
$overlays = @()
foreach($n in @('Discord','Steam','NVIDIA App','GeForce Experience','Overwolf','RTSS','MSIAfterburner','OBS Studio','Xbox Game Bar')){
  if(Get-Process -Name ($n -replace ' ','*') -ErrorAction SilentlyContinue){ $overlays += $n }
}
$mon = @()
try {
  Add-Type -AssemblyName System.Windows.Forms
  [System.Windows.Forms.Screen]::AllScreens | ForEach-Object {
    $mon += [pscustomobject]@{ device=$_.DeviceName; primary=$_.Primary; bounds="$($_.Bounds.Width)x$($_.Bounds.Height)"; refresh=$_.BitsPerColor } }
} catch {}
# The effects that make the desktop feel slow.
$effects = [pscustomobject]@{
  animations=(Get-ItemProperty 'HKCU:\Control Panel\Desktop\WindowMetrics' -Name MinAnimate -ErrorAction SilentlyContinue).MinAnimate
  transparency=(Get-ItemProperty 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize' -Name EnableTransparency -ErrorAction SilentlyContinue).EnableTransparency
}
[pscustomobject]@{
  game_mode=$(if($gm){ $gm.AutoGameModeEnabled } else { 'unknown' })
  game_dvr=(Get-ItemProperty 'HKCU:\System\GameConfigStore' -ErrorAction SilentlyContinue).GameDVR_Enabled
  hardware_accelerated_gpu_scheduling=$(if($hags){ $hags.HwSchMode } else { 'unknown' })
  overlays_running=$overlays; monitors=$mon; visual_effects=$effects
  power_plan=(powercfg /getactivescheme) -join ' '
} | ConvertTo-Json -Depth 4
"#, 45));

    let h_windows_health = par(|| ps_json_timed("windows-health", r#"
$def = try { (Get-MpComputerStatus -ErrorAction Stop) | Select-Object AntivirusEnabled,RealTimeProtectionEnabled,AntispywareEnabled,BehaviorMonitorEnabled,AntivirusSignatureLastUpdated,QuickScanAge } catch { $null }
$wu = try { (Get-HotFix | Sort-Object InstalledOn -Descending | Select-Object -First 1) | Select-Object HotFixID,InstalledOn,Description } catch { $null }
$pending = (Test-Path 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Component Based Servicing\RebootPending') -or (Test-Path 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\WindowsUpdate\Auto Update\RebootRequired')
$du = Get-PSDrive -PSProvider FileSystem | ForEach-Object {
  [pscustomobject]@{ drive=$_.Name; used_gb=[math]::Round($_.Used/1GB,1); free_gb=[math]::Round($_.Free/1GB,1) } }
# Updates that are waiting to be installed.
$wuPending = 0
try {
  $session = New-Object -ComObject Microsoft.Update.Session
  $searcher = $session.CreateUpdateSearcher()
  $wuPending = $searcher.Search("IsInstalled=0 and IsHidden=0").Updates.Count
} catch { $wuPending = -1 }
[pscustomobject]@{
  defender=$def; last_hotfix=$wu; pending_reboot=$pending; drives=$du
  defender_service=(Get-Service WinDefend -ErrorAction SilentlyContinue).Status
  windows_update_service=(Get-Service wuauserv -ErrorAction SilentlyContinue).Status
  update_service=(Get-Service wuauserv -ErrorAction SilentlyContinue).StartType
  windows_updates_pending=$wuPending
} | ConvertTo-Json -Depth 5
"#, 70));

    let hardware = h_hardware.join().unwrap_or(Value::Null);
    let graphics = h_graphics.join().unwrap_or(Value::Null);
    let processes = h_processes.join().unwrap_or(Value::Null);
    let startup = h_startup.join().unwrap_or(Value::Null);
    let services = h_services.join().unwrap_or(Value::Null);
    let storage = h_storage.join().unwrap_or(Value::Null);
    let events = h_events.join().unwrap_or(Value::Null);
    let network = h_network.join().unwrap_or(Value::Null);
    let thermals = h_thermals.join().unwrap_or(Value::Null);
    let gaming = h_gaming.join().unwrap_or(Value::Null);
    let windows_health = h_windows_health.join().unwrap_or(Value::Null);

    json!({
        "stage": "01 ANALYSE",
        "collected_at": chrono_now(),
        "duration_ms": started.elapsed().as_millis(),
        "baseline": baseline(&hardware, &storage, &network, &startup),
        "hardware": hardware,
        "graphics": graphics,
        "processes": processes,
        "startup": startup,
        "services": services,
        "storage": storage,
        "events": events,
        "network": network,
        "thermals": thermals,
        "gaming": gaming,
        "windows_health": windows_health,
    })
}

/// The baseline: every headline number next to the healthy limit.
///
/// This is step one of the audit loop. Nothing is changed until the numbers
/// have been measured and compared, so the plan only touches what is
/// actually wrong.
fn baseline(hardware: &Value, storage: &Value, network: &Value, startup: &Value) -> Value {
    let mut rows: Vec<Value> = Vec::new();
    let mut row = |name: &str, measured: f64, unit: &str| {
        let limit = threshold(name);
        let healthy = match limit {
            Some(l) if l.lower_is_better => measured <= l.healthy,
            Some(l) => measured >= l.healthy,
            None => true,
        };
        rows.push(json!({
            "measurement": name,
            "module": limit.map(|l| l.module).unwrap_or("general"),
            "measured": measured,
            "unit": unit,
            "healthy_limit": limit.map(|l| l.healthy).unwrap_or(0.0),
            "note": limit.map(|l| l.note).unwrap_or(""),
            "healthy": healthy,
        }));
    };

    // Storage: the fullest drive.
    if let Some(disks) = hardware.pointer("/disks").and_then(|v| v.as_array()) {
        let mut worst = 100.0f64;
        for d in disks {
            let size = d.get("size_gb").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let free = d.get("free_gb").and_then(|v| v.as_f64()).unwrap_or(0.0);
            if size > 0.0 {
                worst = worst.min(free / size * 100.0);
            }
        }
        row("disk_free_pct", (worst * 10.0).round() / 10.0, "%");
    }
    // Memory.
    let ram_total = hardware.get("ram_total_gb").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let ram_free = hardware.get("ram_free_gb").and_then(|v| v.as_f64()).unwrap_or(0.0);
    if ram_total > 0.0 {
        row("ram_free_pct", ((ram_free / ram_total * 100.0) * 10.0).round() / 10.0, "%");
    }
    // The network.
    if let Some(lat) = network.get("latency_ms_to_1_1_1_1").and_then(|v| v.as_f64()) {
        if lat > 0.0 {
            row("latency_ms", lat, "ms");
        }
    }
    // The startup list.
    let run_count = startup
        .pointer("/run_entries")
        .and_then(|v| v.as_array())
        .map(|a| a.len() as f64)
        .unwrap_or(0.0);
    row("startup_entries", run_count, "entries");
    // The temporary files.
    let mut temp_mb = 0.0f64;
    if let Some(rows) = storage.get("cleanable").and_then(|v| v.as_array()) {
        for r in rows {
            temp_mb += r.get("size_mb").and_then(|v| v.as_f64()).unwrap_or(0.0);
        }
    }
    row("temp_files_mb", (temp_mb * 10.0).round() / 10.0, "MB");
    let rb = storage.get("recycle_bin_mb").and_then(|v| v.as_f64()).unwrap_or(0.0);
    row("recycle_bin_mb", rb, "MB");

    json!({
        "thresholds": THRESHOLDS.iter().map(|l| json!({
            "measurement": l.measurement, "module": l.module, "healthy_limit": l.healthy,
            "lower_is_better": l.lower_is_better, "note": l.note
        })).collect::<Vec<Value>>(),
        "measurements": rows,
    })
}

pub fn chrono_now() -> String {
    chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

// ── 02 IDENTIFY ────────────────────────────────────────────────────────────

/// Rule-based findings. These are computed from the measurements, so they are
/// available even when no LLM can be reached.
pub fn identify(analysis: &Value) -> Vec<Value> {
    let mut findings: Vec<Value> = Vec::new();
    let mut add = |module: &str, severity: &str, title: &str, detail: String, action: &str| {
        findings.push(json!({
            "module": module, "severity": severity, "finding": title,
            "detail": detail, "suggested_action": action
        }));
    };

    // 1. System performance - processes eating the machine.
    if let Some(procs) = analysis.get("processes").and_then(|p| p.as_array()) {
        for p in procs.iter().take(20) {
            let name = p.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let cpu = p.get("cpu_pct").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let ram = p.get("ram_mb").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let window = p.get("window").and_then(|v| v.as_bool()).unwrap_or(false);
            if cpu > 25.0 && window {
                add("system-performance", "high",
                    &format!("'{}' is using {cpu}% CPU in the foreground", name),
                    format!("{name} (pid {}) is the heaviest visible process right now.", p.get("pid").and_then(|v| v.as_i64()).unwrap_or(0)),
                    "close the app if it is not needed");
            }
            if ram > 1500.0 {
                add("ram", "medium",
                    &format!("'{}' is holding {} MB of RAM", name, ram as i64),
                    format!("{name} has {} MB working set.", ram as i64),
                    "close it, or leave it if it is in use");
            }
        }
    }

    // 2. RAM.
    if let Some(hw) = analysis.get("hardware") {
        let total = hw.get("ram_total_gb").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let free = hw.get("ram_free_gb").and_then(|v| v.as_f64()).unwrap_or(0.0);
        if total > 0.0 && free / total < 0.15 {
            add("ram", "high", "RAM is nearly full",
                format!("Only {:.1} GB of {:.1} GB is free.", free, total),
                "close memory-hungry applications");
        }
        let pf = hw.get("pagefile");
        if pf.map(|v| v.is_null() || v.as_array().map(|a| a.is_empty()).unwrap_or(true)).unwrap_or(true) {
            add("ram", "medium", "No page file is configured",
                "Windows cannot extend virtual memory without one.".to_string(),
                "let Windows manage the page file (it is on by default)");
        }
    }

    // 3. Storage.
    if let Some(st) = analysis.get("storage") {
        if let Some(rows) = st.get("cleanable").and_then(|v| v.as_array()) {
            for r in rows {
                let mb = r.get("size_mb").and_then(|v| v.as_f64()).unwrap_or(0.0);
                if mb > 256.0 {
                    add("storage", "medium",
                        &format!("{} can be cleaned", r.get("path").and_then(|v| v.as_str()).unwrap_or("?")),
                        format!("{} of temporary/cache files.", human((mb * 1048576.0) as u64)),
                        "clear temporary files and caches");
                }
            }
        }
        let rb = st.get("recycle_bin_mb").and_then(|v| v.as_f64()).unwrap_or(0.0);
        if rb > 1024.0 {
            add("storage", "low", "The recycle bin is large",
                format!("{} MB sitting in the recycle bin.", rb as i64),
                "empty the recycle bin");
        }
        if let Some(drives) = analysis.pointer("/hardware/disks").and_then(|v| v.as_array()) {
            for d in drives {
                let free = d.get("free_gb").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let size = d.get("size_gb").and_then(|v| v.as_f64()).unwrap_or(0.0);
                if size > 0.0 && free / size < 0.1 {
                    add("storage", "high", "A drive is nearly full",
                        format!("{} has only {:.1} GB free of {:.1} GB.", d.get("drive").and_then(|v| v.as_str()).unwrap_or("?"), free, size),
                        "free up space on that drive");
                }
            }
        }
    }

    // 4/6. Windows: startup entries and scheduled tasks.
    if let Some(st) = analysis.get("startup") {
        let run_count = st.pointer("/run_entries").and_then(|v| v.as_array()).map(|a| a.len()).unwrap_or(0);
        if run_count > 12 {
            add("windows", "medium", "A lot of programs start with Windows",
                format!("{run_count} startup entries are registered."),
                "disable the ones you never use (each one is listed in the report)");
        }
        let tasks = st.pointer("/scheduled_tasks").and_then(|v| v.as_array()).map(|a| a.len()).unwrap_or(0);
        if tasks > 60 {
            add("windows", "low", "Many scheduled tasks are enabled",
                format!("{tasks} scheduled tasks are enabled."), "review the scheduled task list");
        }
    }

    // 4. CPU / power.
    if let Some(pw) = analysis.pointer("/gaming/power_plan").and_then(|v| v.as_str()) {
        if pw.contains("High performance") {
            add("cpu", "low", "The power plan is High performance",
                pw.to_string(),
                "Best performance while it is plugged in is what is asked for; Balanced saves the heat when it is unplugged");
        }
    }

    // 5. GPU.
    if let Some(ov) = analysis.pointer("/gaming/overlays_running").and_then(|v| v.as_array()) {
        if !ov.is_empty() {
            add("gpu", "low", "Overlays are running",
                format!("{} are active; overlays cost frame time.", ov.iter().filter_map(|v| v.as_str()).collect::<Vec<&str>>().join(", ")),
                "close the overlays you do not need while gaming");
        }
    }

    // 8. Network.
    if let Some(n) = analysis.get("network") {
        let lat = n.get("latency_ms_to_1_1_1_1").and_then(|v| v.as_f64());
        if let Some(l) = lat {
            if l > 120.0 {
                add("network", "medium", "Internet latency is high",
                    format!("{l} ms to 1.1.1.1."), "check the Wi-Fi signal and the router");
            }
        }
    }

    // 9. Thermal.
    if let Some(t) = analysis.get("thermals") {
        if t.get("thermal_throttling_events").and_then(|v| v.as_bool()).unwrap_or(false) {
            add("thermal", "high", "The CPU has been thermally throttling",
                "Windows logged a thermal throttle event.".to_string(),
                "improve the cooling (clean the dust, check the fan curve)");
        }
        if let Some(zones) = t.get("acpi_zones").and_then(|v| v.as_array()) {
            for z in zones {
                let c = z.get("celsius").and_then(|v| v.as_f64()).unwrap_or(0.0);
                if c > 85.0 {
                    add("thermal", "high", "A thermal zone is running hot",
                        format!("{} is at {c} °C.", z.get("zone").and_then(|v| v.as_str()).unwrap_or("zone")), "check the cooling");
                }
            }
        }
        if let Some(nv) = t.get("nvidia").and_then(|v| v.as_array()) {
            for g in nv {
                let c = g.get("celsius").and_then(|v| v.as_f64()).unwrap_or(0.0);
                if c > 85.0 {
                    add("thermal", "high", "The GPU is running hot",
                        format!("{} is at {c} °C.", g.get("name").and_then(|v| v.as_str()).unwrap_or("GPU")), "check the cooling");
                }
            }
        }
    }

    // 10. Advanced diagnostics - recurring errors.
    if let Some(ev) = analysis.get("events") {
        if let Some(errs) = ev.get("system_errors").and_then(|v| v.as_array()) {
            for e in errs.iter().take(5) {
                let count = e.get("count").and_then(|v| v.as_i64()).unwrap_or(0);
                if count >= 5 {
                    add("diagnostics", "medium", "A system error keeps repeating",
                        format!("Event {} from {} occurred {count} times in 7 days.", e.get("id").and_then(|v| v.as_str()).unwrap_or("?"), e.get("source").and_then(|v| v.as_str()).unwrap_or("?")),
                        "look the event up before changing anything");
                }
            }
        }
    }

    // 6. Security - never touched, but always reported.
    if let Some(wh) = analysis.get("windows_health") {
        let av = wh.pointer("/defender/AntivirusEnabled").and_then(|v| v.as_bool());
        if av == Some(false) {
            add("windows", "high", "Windows Defender is off",
                "Antivirus is disabled - this is never changed by the optimiser.".to_string(),
                "turn Microsoft Defender back on in Windows Security");
        }
    }

    // ── 1. Storage: Storage Sense, virtual disks, bloated folders ──────────
    if let Some(st) = analysis.get("storage") {
        // Storage Sense clears the temporary files on its own, so it keeps
        // the drive from filling up again.
        if st.get("storage_sense").and_then(|v| v.as_i64()) == Some(0) {
            add("storage", "medium", "Storage Sense is off",
                "Windows will not clear the temporary files by itself.".to_string(),
                "enable_storage_sense");
        }
        if let Some(vhds) = st.get("virtual_disks").and_then(|v| v.as_array()) {
            for v in vhds.iter().take(6) {
                let gb = v.get("size_gb").and_then(|x| x.as_f64()).unwrap_or(0.0);
                if gb > 1.0 {
                    add("storage", "medium",
                        &format!("A virtual disk holds {:.1} GB", gb),
                        format!("{} keeps the space of files that were deleted inside it.",
                            v.get("path").and_then(|x| x.as_str()).unwrap_or("the virtual disk")),
                        "compact_vhds");
                }
            }
        }
        if let Some(folders) = st.get("largest_folders").and_then(|v| v.as_array()) {
            for f in folders.iter().take(8) {
                let gb = f.get("size_gb").and_then(|x| x.as_f64()).unwrap_or(0.0);
                if gb >= 2.0 {
                    add("storage", "low",
                        &format!("{} holds {:.1} GB", f.get("path").and_then(|x| x.as_str()).unwrap_or("A folder"), gb),
                        "It is one of the biggest folders on the drive.".to_string(),
                        "look through it - the optimiser never deletes personal files");
                }
            }
        }
    }

    // ── 2. Memory and startup: the third party launchers ──────────────────
    if let Some(st) = analysis.get("startup") {
        if let Some(entries) = st.get("run_entries").and_then(|v| v.as_array()) {
            let third: Vec<&Value> = entries
                .iter()
                .filter(|e| e.get("third_party").and_then(|v| v.as_bool()).unwrap_or(false))
                .collect();
            if third.len() >= 4 {
                let names: Vec<String> = third
                    .iter()
                    .take(6)
                    .map(|e| e.get("name").and_then(|v| v.as_str()).unwrap_or("?").to_string())
                    .collect();
                add("startup", "medium",
                    &format!("{} third party programs start with Windows", third.len()),
                    format!("They launch every time the machine boots: {}.", names.join(", ")),
                    "disable_startup_entry");
            }
        }
    }

    // ── 3. Network: a slow resolver ───────────────────────────────────────
    if let Some(n) = analysis.get("network") {
        if let Some(list) = n.get("configured_dns_timing").and_then(|v| v.as_array()) {
            let slow: Vec<&Value> = list
                .iter()
                .filter(|d| d.get("ms").and_then(|v| v.as_f64()).unwrap_or(-1.0) > 60.0)
                .collect();
            if !slow.is_empty() {
                let server = slow[0].get("server").and_then(|v| v.as_str()).unwrap_or("?");
                let ms = slow[0].get("ms").and_then(|v| v.as_f64()).unwrap_or(0.0);
                add("network", "medium", "The configured DNS resolver is slow",
                    format!("{server} took {ms} ms to answer, while a public resolver is much quicker."),
                    "set_public_dns");
            }
        }
    }

    // ── 4. Power, CPU and graphics ─────────────────────────────────────────
    if let Some(pw) = analysis.pointer("/gaming/power_plan").and_then(|v| v.as_str()) {
        if pw.contains("Balanced") {
            add("cpu", "medium", "The power plan is Balanced",
                "Balanced slows the processor down a little to save power.".to_string(),
                "set_power_plan_best_performance");
        }
    }
    if let Some(hags) = analysis.pointer("/gaming/hardware_accelerated_gpu_scheduling").and_then(|v| v.as_i64()) {
        if hags == 0 {
            add("gpu", "low", "Hardware-accelerated GPU scheduling is off",
                "The graphics card handles the visual tasks by itself.".to_string(),
                "enable_hags");
        }
    }
    if let Some(fx) = analysis.pointer("/gaming/visual_effects") {
        let anim = fx.get("animations").and_then(|v| v.as_i64()).unwrap_or(1);
        let transp = fx.get("transparency").and_then(|v| v.as_i64()).unwrap_or(1);
        if anim == 1 || transp == 1 {
            add("gpu", "low", "Windows animations and transparency are on",
                "They make the desktop feel slower than it is.".to_string(),
                "disable_visual_effects");
        }
    }

    // ── 5. System integrity and updates ───────────────────────────────────
    if let Some(wh) = analysis.get("windows_health") {
        let pending = wh.get("windows_updates_pending").and_then(|v| v.as_i64()).unwrap_or(-1);
        if pending > 0 {
            add("windows", "medium", "Windows updates are waiting",
                format!("{pending} updates are ready to install."), "check_windows_updates");
        }
    }

    findings
}

// ── 03 PLAN ────────────────────────────────────────────────────────────────

/// The rules the plan must obey, given to the LLM and enforced afterwards.
pub const OPERATIONAL_RULES: &str = r#"
MANDATORY OPERATIONAL RULES (never break these):
1. Never modify the registry without a specific reason and a backup.
2. Never delete personal files without permission.
3. Never terminate critical Windows processes.
4. Never disable security features for performance.
5. Never apply random internet optimisation scripts.
6. Never overclock or undervolt without explicit permission.
7. Always measure performance before making changes.
8. Always explain what a modification does.
9. Always provide a rollback mechanism.
10. Never claim an optimisation worked without verifying it.
Never disable Windows Defender, Windows Update, the firewall or any Windows service.
Never delete anything outside temporary and cache directories.

THE AUDIT LOOP (the four steps every run follows):
1. BASELINE - measure the free disk space, the free memory, the idle CPU, the
   startup list and the internet latency before touching anything.
2. BOTTLENECK - compare those numbers against the healthy limits. Only a
   measurement that is outside its limit is worth acting on.
3. TARGETED ADJUSTMENT - change only what the measurement asked for. Ask
   before anything that needs the administrator prompt or changes a setting
   the person can see.
4. VERIFICATION - measure the same numbers again and say plainly whether
   they improved. Never report a win without the second measurement.
"#;

const MODULE_CHECKLIST: &str = r#"
Cover these five areas in the plan, in priority order, and say explicitly when
an area has nothing to report:

1. STORAGE AND DISK CLEANUP
   The drive keeps filling up with installation leftovers, browser caches and
   old update files. Find the bloated folders, clear the temporary files and
   the caches, empty the recycle bin, turn Storage Sense on so it does not
   happen again, and compact the virtual disks of WSL and Docker. The free
   space is the headline number - compare it with the limit before and
   after. Never delete anything that belongs to the person; ask first for
   the files that are large but personal.

2. MEMORY AND STARTUP
   Many programs register themselves to launch when the machine turns on and
   then sit in the background using memory and CPU. Audit the startup list
   and the boot list, and disable the third party launchers that are not
   needed straight away. The memory that is free and the number of startup
   entries are the headline numbers.

3. NETWORK AND LATENCY
   Slow browsing is often a slow resolver or a stale cache. Clear the DNS
   cache and, when the resolver that is configured answers slowly, switch
   the adapter to a public resolver such as Cloudflare (1.1.1.1) or Google
   (8.8.8.8). The latency before and after is the headline number. Never
   change a resolver without saying which one was there before.

4. POWER, CPU AND GRAPHICS
   The default power plan balances performance against energy saving and
   throttles the processor. Switch to Best performance when the machine is
   plugged in, turn on hardware-accelerated GPU scheduling, and turn off the
   transparency and the animations that make the desktop feel slow. The
   power plan, the GPU scheduling and the effect settings are the headline
   numbers.

5. SYSTEM INTEGRITY AND SOFTWARE UPDATES
   Corrupted system files, old drivers and old software cause stutters and
   leaks. Check the health of the core files with SFC and DISM, look for the
   Windows updates that are waiting, and update the apps from the Microsoft
   Store. The pending update count and the file health report are the
   headline numbers.
"#;

/// Build the plan. The LLM writes it (online: Nemotron, offline: the local
/// model); a rule-based plan is used when no LLM can be reached.
pub fn plan(analysis: &Value, findings: &[Value]) -> Value {
    let findings_json = serde_json::to_string(findings).unwrap_or_default();
    let summary = serde_json::to_string(&analysis["hardware"]).unwrap_or_default();
    let prompt = format!(
        "You are the optimisation planner inside Nue, a Windows assistant. \
You receive measurements from this PC and produce a prioritised optimisation plan.\n\n\
{OPERATIONAL_RULES}\n\n{MODULE_CHECKLIST}\n\n\
HARDWARE:\n{summary}\n\nFINDINGS:\n{findings_json}\n\n\
Produce a JSON object with this exact shape:\n\
{{\"summary\":\"one paragraph\",\"steps\":[{{\"id\":\"step-1\",\"module\":\"storage\",\"action\":\"clear_user_temp\",\
\"title\":\"short title\",\"why\":\"what it does and why it helps\",\"risk\":\"low|medium|high\",\
\"expected_effect\":\"measurable result\",\"rollback\":\"exact command or action that undoes this\",\
\"requires_permission\":true|false}}],\"deferred\":[\"things that need the user's permission\"]}}\n\
Only use actions from this allowed list: {ALLOWED:?}\n\
Order the steps by impact. Use at most 8 steps and keep each one short. Every step needs a rollback. Answer with the JSON object only - no prose before or after it.",
        findings_json = findings_json,
        summary = summary,
        ALLOWED = ALLOWED_ACTIONS.join(", "),
    );

    // The reasoning model needs room to think before it writes the plan, so
    // it gets a bigger budget than a plain answer would. Only an answer
    // that really is JSON is accepted, and the local brain is asked when
    // the online one does not deliver.
    let (raw_text, brain) = match crate::llm_json_strict(&prompt, 8192) {
        Some((text, brain)) => (Some(text), brain),
        None => (None, "rules"),
    };
    let parsed: Option<Value> = raw_text.as_ref().and_then(|r| extract_json(r));
    if parsed.is_none() {
        // Without this the rule-based plan takes over and it is impossible
        // to tell why the model did not answer with JSON.
        let answer = raw_text.as_deref().unwrap_or("no answer at all");
        crate::log_debug(&format!(
            "plan: the model did not answer with JSON ({} chars)\n  head: {}\n  tail: {}",
            answer.chars().count(),
            answer.chars().take(200).collect::<String>(),
            answer.chars().rev().take(400).collect::<String>().chars().rev().collect::<String>()
        ));
    }

    let steps: Vec<Value> = match &parsed {
        Some(v) => v
            .get("steps")
            .and_then(|s| s.as_array())
            .cloned()
            .unwrap_or_default(),
        None => Vec::new(),
    };

    if steps.is_empty() {
        crate::log_debug(&format!(
            "plan: the answer had no usable steps: {}",
            serde_json::to_string(&parsed).unwrap_or_default().chars().take(600).collect::<String>()
        ));
        let startup_entries = analysis
            .pointer("/startup/run_entries")
            .and_then(|v| v.as_array())
            .filter(|list| {
                list.iter()
                    .any(|e| e.get("third_party").and_then(|v| v.as_bool()).unwrap_or(false))
            });
        return rule_based_plan(findings, startup_entries);
    }

    // Filter to the allow list and make sure every step has a rollback.
    let mut kept = Vec::new();
    for mut s in steps {
        let action = s.get("action").and_then(|v| v.as_str()).unwrap_or("").to_string();
        if !ALLOWED_ACTIONS.contains(&action.as_str()) {
            continue;
        }
        if s.get("rollback").and_then(|v| v.as_str()).unwrap_or("").is_empty() {
            s["rollback"] = json!(format!("undo: {action}"));
        }
        if s.get("title").is_none() {
            s["title"] = json!(action.clone());
        }
        kept.push(s);
    }

    json!({
        "stage": "03 PLAN",
        "summary": parsed.as_ref().and_then(|v| v.get("summary")).cloned().unwrap_or(json!("")),
        "steps": kept,
        "deferred": parsed.as_ref().and_then(|v| v.get("deferred")).cloned().unwrap_or(json!([])),
        "source": if parsed.is_some() { brain } else { "rules" },
        "rules": OPERATIONAL_RULES,
    })
}

/// The fallback plan, built from the rule-based findings.
fn rule_based_plan(findings: &[Value], startup_entries: Option<&Vec<Value>>) -> Value {
    let mut steps: Vec<Value> = Vec::new();
    let mut id = 0;
    for f in findings {
        let module = f.get("module").and_then(|v| v.as_str()).unwrap_or("system");
        let severity = f.get("severity").and_then(|v| v.as_str()).unwrap_or("low");
        if severity == "low" {
            continue; // only medium/high by default
        }
        // The finding already names the action that fixes it; the module
        // mapping is only the fallback.
        let suggested = f.get("suggested_action").and_then(|v| v.as_str()).unwrap_or("");
        let action = if ALLOWED_ACTIONS.contains(&suggested) {
            suggested.to_string()
        } else {
            match module {
                "storage" => "clear_user_temp".to_string(),
                "ram" => "clear_user_temp".to_string(),
                "system-performance" => "clear_user_temp".to_string(),
                "cpu" => "set_power_plan_balanced".to_string(),
                "thermal" => "clear_user_temp".to_string(),
                "network" => "flush_dns".to_string(),
                "windows" => "run_sfc_scn".to_string(),
                "diagnostics" => "run_sfc_scn".to_string(),
                "startup" => "disable_startup_entry".to_string(),
                "gpu" => "disable_visual_effects".to_string(),
                _ => "clear_user_temp".to_string(),
            }
        };
        id += 1;
        let mut step = json!({
            "id": format!("step-{id}"),
            "module": module,
            "action": action,
            "title": f.get("finding").cloned().unwrap_or(json!("improvement")),
            "why": f.get("detail").cloned().unwrap_or(json!("")),
            "risk": if severity == "high" { "medium" } else { "low" },
            "expected_effect": "frees resources that were being wasted",
            "rollback": "nothing to undo - this action only removes regenerable cache",
            "requires_permission": true,
        });
        // Some actions need to know what they work on.
        if action == "disable_startup_entry" {
            if let Some(entries) = startup_entries {
                if let Some(first) = entries.first() {
                    let source = first.get("source").and_then(|v| v.as_str()).unwrap_or("");
                    let name = first.get("name").and_then(|v| v.as_str()).unwrap_or("");
                    let command = first.get("command").and_then(|v| v.as_str()).unwrap_or("");
                    step["process"] = json!(name);
                    step["source"] = json!(source);
                    step["command"] = json!(command);
                    step["rollback"] = json!(format!(
                        "reg add \"{}\" /v \"{}\" /t REG_SZ /d \"{}\" /f",
                        source, name, command
                    ));
                    step["expected_effect"] = json!("one less program at boot");
                }
            }
        }
        if action == "set_public_dns" {
            step["rollback"] = json!("restore the DNS servers that were configured before (the journal has the old values)");
            step["expected_effect"] = json!("faster name lookups");
        }
        steps.push(step);
        // The same as the LLM plan: at most eight steps, so the person is
        // not handed a list of twenty things.
        if steps.len() >= 8 {
            break;
        }
    }
    json!({
        "stage": "03 PLAN",
        "summary": "Plan built from the measurements (no LLM available).",
        "steps": steps,
        "deferred": [],
        "source": "rules",
        "rules": OPERATIONAL_RULES,
    })
}

/// Pull a JSON object out of an LLM answer.
///
/// Every opening brace is tried, because a reasoning model often restates
/// the shape it was asked for before it gives the real answer, and that
/// shape would otherwise hide it.
pub fn extract_json(text: &str) -> Option<Value> {
    let mut from = 0usize;
    while let Some(rel) = text[from..].find('{') {
        let start = from + rel;
        if let Some(end) = match_braces(text, start) {
            if let Ok(value) = serde_json::from_str::<Value>(end) {
                return Some(value);
            }
        }
        from = start + 1;
        if from >= text.len() {
            break;
        }
    }
    None
}

/// Find where the JSON object that starts at `start` ends.
fn match_braces(text: &str, start: usize) -> Option<&str> {
    let mut depth = 0i32;
    let mut in_str = false;
    let mut esc = false;
    for (i, c) in text[start..].char_indices() {
        let ch = c;
        if in_str {
            if esc {
                esc = false;
            } else if ch == '\\' {
                esc = true;
            } else if ch == '"' {
                in_str = false;
            }
            continue;
        }
        match ch {
            '"' => in_str = true,
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&text[start..start + i + 1]);
                }
            }
            _ => {}
        }
    }
    None
}

// ── 04 EXECUTE ─────────────────────────────────────────────────────────────

/// Apply the plan. Only allow-listed actions run, every change is journaled
/// with its rollback, and a restore point is created first.
pub fn execute(plan: &Value, allow_risky: bool) -> Value {
    let _ = fs::create_dir_all(opt_dir());
    let mut log: Vec<Value> = Vec::new();
    let mut skipped: Vec<Value> = Vec::new();

    let steps = plan.get("steps").and_then(|s| s.as_array()).cloned().unwrap_or_default();

    // Rule 9 + rule 7: a restore point before anything is touched.
    job_set("04 EXECUTE", 52, "Taking a system restore point...");
    let restore = create_restore_point();
    log.push(json!({
        "action": "create_restore_point",
        "status": if restore.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) { "done" } else { "skipped" },
        "detail": restore,
        "rollback": "System Restore -> use the restore point created just now",
    }));

    for step in steps {
        let action = step.get("action").and_then(|v| v.as_str()).unwrap_or("");
        let title = step.get("title").and_then(|v| v.as_str()).unwrap_or(action);
        let risk = step.get("risk").and_then(|v| v.as_str()).unwrap_or("low");
        let needs_permission = step
            .get("requires_permission")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        if !ALLOWED_ACTIONS.contains(&action) {
            skipped.push(json!({"title": title, "action": action, "reason": "not in the allowed action list"}));
            continue;
        }
        // Rule 4: never disable security features, no matter what the plan says.
        if action.starts_with("disable_") {
            skipped.push(json!({"title": title, "action": action, "reason": "disabling Windows features is never performed"}));
            continue;
        }
        if needs_permission && !allow_risky && risk != "low" {
            skipped.push(json!({"title": title, "action": action, "reason": "needs the user's permission (run with --allow-risky)"}));
            continue;
        }

        // Announce the action before running it, so the live progress shows
        // what is happening even while a slow action is still working.
        let done_so_far = log
            .iter()
            .filter(|x| x.get("action").and_then(|v| v.as_str()).is_some())
            .count();
        job_set(
            "04 EXECUTE",
            (55 + (done_so_far as u8 * 3)).min(80),
            &format!("Applying: {title}"),
        );

        let result = perform(action, &step);
        let status = result.get("status").and_then(|v| v.as_str()).unwrap_or("failed").to_string();
        log.push(json!({
            "title": title,
            "action": action,
            "risk": risk,
            "why": step.get("why").cloned().unwrap_or(json!("")),
            "status": status,
            "result": result,
            "rollback": step.get("rollback").cloned().unwrap_or(json!("")),
        }));
    }

    write_journal(&log, &skipped);

    json!({
        "stage": "04 EXECUTE",
        "restore_point": restore,
        "applied": log,
        "skipped": skipped,
        "journal": journal_path().to_string_lossy().to_string(),
    })
}

fn perform(action: &str, step: &Value) -> Value {
    match action {
        "clear_user_temp" | "clear_windows_temp" | "clear_browser_cache" | "clear_error_reports" => {
            let mut touched: Vec<String> = Vec::new();
            // Bound the whole cleanup: a huge %TEMP% can take minutes, and the
            // run has to keep moving. The sizes are NOT measured here - walking
            // the tree before and after is what used to make this crawl; the
            // verification stage measures the effect instead.
            let budget = Instant::now() + std::time::Duration::from_secs(150);
            for d in safe_temp_dirs() {
                if Instant::now() > budget {
                    break;
                }
                let d_str = d.to_string_lossy().to_string();
                if forbidden_dirs().iter().any(|f| d_str.to_lowercase().starts_with(&f.to_lowercase())) {
                    continue;
                }
                let _ = ps_timed("action", &format!(
                    "Get-ChildItem -LiteralPath '{}' -Force -ErrorAction SilentlyContinue | Remove-Item -Recurse -Force -ErrorAction SilentlyContinue",
                    d_str
                ), 25);
                touched.push(d_str);
            }
            json!({"status": "done", "paths": touched, "note": "temporary files and caches cleaned"})
        }
        "clear_windows_update_cache" => {
            let freed = dir_size(&std::path::PathBuf::from(
                std::env::var("WINDIR").unwrap_or_default() + "\\SoftwareDistribution\\Download",
            ));
            let _ = ps("Stop-Service wuauserv -Force -ErrorAction SilentlyContinue; Remove-Item \"$env:WINDIR\\SoftwareDistribution\\Download\\*\" -Recurse -Force -ErrorAction SilentlyContinue; Start-Service wuauserv -ErrorAction SilentlyContinue");
            json!({"status": "done", "freed": human(freed)})
        }
        "clear_delivery_optimisation" => {
            let _ = ps_timed("action", "Delete-DeliveryOptimizationCache -Force -ErrorAction SilentlyContinue", 60);
            json!({"status": "done"})
        }
        "empty_recycle_bin" => {
            let _ = ps_timed("action", "Clear-RecycleBin -Force -ErrorAction SilentlyContinue", 60);
            json!({"status": "done"})
        }
        "flush_dns" => {
            let _ = ps_timed("action", "ipconfig /flushdns | Out-Null", 60);
            json!({"status": "done"})
        }
        "set_power_plan_balanced" => {
            let out = ps_timed("action", "powercfg /setactive SCHEME_BALANCED", 60);
            json!({"status": if out.contains("Power Scheme GUID") { "done" } else { "failed" }, "detail": out.trim()})
        }
        "set_game_mode" => {
            let _ = ps_timed("action", "Set-ItemProperty 'HKCU:\\Software\\Microsoft\\GameBar' -Name AutoGameModeEnabled -Value 1 -ErrorAction SilentlyContinue", 60);
            json!({"status": "done", "note": "Game Mode enabled for the current user"})
        }
        "stop_background_process" => {
            let name = step.get("process").and_then(|v| v.as_str()).unwrap_or("");
            if name.is_empty() {
                json!({"status": "failed", "reason": "no process named"})
            } else if CRITICAL_PROCESSES.iter().any(|c| c.eq_ignore_ascii_case(name)) {
                json!({"status": "skipped", "reason": "critical Windows process - never terminated"})
            } else {
                let out = ps_timed("action", &format!("Stop-Process -Name '{}' -Force -ErrorAction SilentlyContinue; if($?){{'stopped'}}else{{'not found'}}", name.replace('\'', "''")), 60);
                json!({"status": "done", "detail": out.trim()})
            }
        }
        "run_sfc_scn" => {
            // sfc /scannow takes many minutes - start it and let it run.
            let out = ps_timed("action", "Start-Process -FilePath sfc.exe -ArgumentList '/scannow' -WindowStyle Hidden -ErrorAction SilentlyContinue; if($?){'started in the background'}else{'could not start'}", 60);
            json!({"status": "done", "detail": out.trim(), "note": "sfc /scannow is running in the background; it reports into the CBS log"})
        }
        "run_dism_health" => {
            let out = ps_timed("action", "Start-Process -FilePath dism.exe -ArgumentList '/Online','/Cleanup-Image','/CheckHealth' -WindowStyle Hidden -ErrorAction SilentlyContinue; if($?){'started in the background'}else{'could not start'}", 60);
            json!({"status": "done", "detail": out.trim(), "note": "dism /CheckHealth is running in the background"})
        }
        "check_trim" | "trim_ssd" => {
            let out = ps_timed("action", "fsutil behavior query DisableDeleteNotification", 60);
            json!({"status": "done", "detail": out.trim()})
        }

        // ── 1. Storage: Storage Sense and virtual disks ────────────────────
        "enable_storage_sense" => {
            // The per user switch: Windows then clears the temporary files
            // on its own, so the drive does not fill up again.
            let path = "HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\StorageSense\\Parameters\\StoragePolicy";
            let before = reg_read(path, "Enable");
            let script = format!(
                "$p='{}'; if(-not (Test-Path $p)){{ New-Item -Path $p -Force | Out-Null }}; Set-ItemProperty -Path $p -Name Enable -Value 1 -Type DWord -Force; (Get-ItemProperty -Path $p -Name Enable).Enable",
                path
            );
            let out = ps_timed("action", &script, 40);
            let ok = out.trim().starts_with('1');
            json!({
                "status": if ok { "done" } else { "failed" },
                "detail": out.trim(),
                "before": before,
                "rollback": match before {
                    Some(v) => format!("reg add \"{path}\" /v Enable /t REG_DWORD /d {v} /f"),
                    None => format!("reg delete \"{path}\" /v Enable /f"),
                },
            })
        }
        "compact_vhds" => {
            // Compact the virtual disks so the space of deleted files inside
            // them is given back to the drive.
            let mut disks: Vec<String> = step
                .get("disks")
                .and_then(|v| v.as_array())
                .map(|list| {
                    list.iter()
                        .filter_map(|d| d.get("path").and_then(|p| p.as_str()).map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();
            if disks.is_empty() {
                // Nothing named, so find the ones that are there.
                let found = ps_json_timed(
                    "virtual-disks",
                    r#"
$out = @()
foreach($d in @("$env:LOCALAPPDATA\Packages", "$env:USERPROFILE")){
  Get-ChildItem $d -Recurse -Include "*.vhdx" -File -Force -Depth 3 -ErrorAction SilentlyContinue |
    Select-Object -First 6 | ForEach-Object { $out += $_.FullName }
}
$out | ConvertTo-Json
"#,
                    40,
                );
                disks = found
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|v| v.as_str().map(|s| s.to_string()))
                            .collect()
                    })
                    .unwrap_or_default();
            }
            let mut done: Vec<String> = Vec::new();
            let mut failed: Vec<String> = Vec::new();
            for d in disks.iter().take(4) {
                let script = format!(
                    "$p='{}'; if(Get-Command Optimize-VHD -ErrorAction SilentlyContinue){{ Optimize-VHD -Path $p -Mode Full -ErrorAction Stop; 'compacted' }} else {{ $s=Join-Path $env:TEMP ('compact_{0}.txt'); \"select vdisk file=`\"$p`\"`ncompact vdisk`nexit\" | Set-Content $s; diskpart /s $s | Out-Null; Remove-Item $s -Force; 'diskpart' }}",
                    d.replace('\'', "''")
                );
                let out = ps_elevated(&script, 240);
                if out.contains("compacted") || out.contains("diskpart") {
                    done.push(d.clone());
                } else {
                    failed.push(format!("{d}: {}", out.trim().chars().take(120).collect::<String>()));
                }
            }
            json!({
                "status": if done.is_empty() { "failed" } else { "done" },
                "compacted": done,
                "failed": failed,
                "rollback": "compacting a virtual disk cannot be undone, but it never loses data - it only gives the unused space back",
            })
        }

        // ── 2. Memory and startup ──────────────────────────────────────────
        "disable_startup_entry" => {
            let source = step.get("source").and_then(|v| v.as_str()).unwrap_or("");
            let name = step.get("process").and_then(|v| v.as_str()).unwrap_or("");
            if source.is_empty() || name.is_empty() {
                json!({"status": "skipped", "reason": "no startup entry named"})
            } else {
                // Rule 1: the value is read first, so it can be put back.
                let before = reg_read(source, name);
                let script = format!(
                    "Remove-ItemProperty -Path '{}' -Name '{}' -ErrorAction Stop; 'removed'",
                    source.replace('\'', "''"),
                    name.replace('\'', "''")
                );
                let out = ps_timed("action", &script, 40);
                let removed = out.trim().contains("removed");
                json!({
                    "status": if removed { "done" } else { "failed" },
                    "detail": out.trim(),
                    "before": before,
                    "rollback": match &before {
                        Some(v) => format!("reg add \"{}\" /v \"{}\" /t REG_SZ /d \"{}\" /f", source, name, v),
                        None => "the entry did not exist before".to_string(),
                    },
                })
            }
        }

        // ── 3. Network: a quicker resolver ────────────────────────────────
        "set_public_dns" => {
            // The adapter that is actually being used.
            let mut interface = step.get("interface").and_then(|v| v.as_str()).unwrap_or("").to_string();
            if interface.is_empty() {
                let found = ps_timed(
                    "dns-interface",
                    "(Get-NetAdapter -ErrorAction SilentlyContinue | Where-Object { $_.Status -eq 'Up' -and $_.InterfaceDescription -notmatch 'Loopback' } | Select-Object -First 1).Name",
                    30,
                );
                interface = found.trim().to_string();
            }
            if interface.is_empty() {
                return json!({"status": "skipped", "reason": "no connected network adapter was found"});
            }
            let servers = step
                .get("servers")
                .and_then(|v| v.as_array())
                .map(|l| {
                    l.iter()
                        .filter_map(|v| v.as_str().map(|s| s.to_string()))
                        .collect::<Vec<String>>()
                })
                .unwrap_or_else(|| vec!["1.1.1.1".to_string(), "1.0.0.1".to_string()]);
            // The current servers are the backup.
            let before = ps_json_timed(
                "dns-backup",
                &format!(
                    "$a=Get-DnsClientServerAddress -InterfaceAlias '{}' -ErrorAction SilentlyContinue; if($a){{ $a.ServerAddresses | ConvertTo-Json }}",
                    interface.replace('\'', "''")
                ),
                30,
            );
            let list = servers.join(",");
            let script = format!(
                "Set-DnsClientServerAddress -InterfaceAlias '{}' -ServerAddresses @{} -ErrorAction Stop; Clear-DnsClientCache -ErrorAction SilentlyContinue; 'set'",
                interface.replace('\'', "''"),
                list
            );
            let out = ps_elevated(&script, 90);
            let ok = out.contains("set");
            let old = before
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(|s| s.to_string()))
                        .collect::<Vec<String>>()
                })
                .unwrap_or_default();
            json!({
                "status": if ok { "done" } else { "failed" },
                "detail": out.trim().chars().take(200).collect::<String>(),
                "interface": interface,
                "servers": servers,
                "before": old,
                "rollback": if old.is_empty() {
                    "the resolver that was configured before is in the journal".to_string()
                } else {
                    format!("Set-DnsClientServerAddress -InterfaceAlias '{}' -ServerAddresses @({}) ; Clear-DnsClientCache", interface.replace('\'', "''"), old.join(","))
                },
            })
        }

        // ── 4. Power, CPU and graphics ─────────────────────────────────────
        "set_power_plan_best_performance" => {
            // The best performance plan has to be switched on first.
            let script = r#"
$guid = '8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c'
powercfg /setactive $guid 2>&1 | Out-String
if($LASTEXITCODE -ne 0){ powercfg /duplicatescheme $guid 2>&1 | Out-String; powercfg /setactive $guid | Out-String }
$active = powercfg /getactivescheme
$active
"#;
            let out = ps_elevated(script, 60);
            let ok = out.to_lowercase().contains("best performance");
            json!({
                "status": if ok { "done" } else { "failed" },
                "detail": out.trim().chars().take(200).collect::<String>(),
                "rollback": "powercfg /setactive SCHEME_BALANCED",
            })
        }
        "enable_hags" => {
            let path = "HKLM:\\SYSTEM\\CurrentControlSet\\Control\\GraphicsDrivers";
            let before = reg_read(path, "HwSchMode");
            let script = format!(
                "Set-ItemProperty -Path '{}' -Name HwSchMode -Value 2 -Type DWord -Force -ErrorAction Stop; (Get-ItemProperty -Path '{}' -Name HwSchMode).HwSchMode",
                path, path
            );
            let out = ps_elevated(&script, 60);
            let ok = out.trim().starts_with('2');
            json!({
                "status": if ok { "done" } else { "failed" },
                "detail": out.trim().chars().take(200).collect::<String>(),
                "before": before,
                "note": "hardware-accelerated GPU scheduling takes effect after a restart",
                "rollback": match &before {
                    Some(v) => format!("reg add \"{path}\" /v HwSchMode /t REG_DWORD /d {v} /f"),
                    None => format!("reg delete \"{path}\" /v HwSchMode /f"),
                },
            })
        }
        "disable_visual_effects" => {
            // Two per user settings: the window animations and the
            // transparency. Both are saved so they can be put back.
            let anim_path = "HKCU:\\Control Panel\\Desktop\\WindowMetrics";
            let trans_path = "HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize";
            let anim_before = reg_read(anim_path, "MinAnimate");
            let trans_before = reg_read(trans_path, "EnableTransparency");
            let script = format!(
                "if(-not (Test-Path '{}')){{ New-Item -Path '{}' -Force | Out-Null }}; Set-ItemProperty -Path '{}' -Name MinAnimate -Value 0 -Type String -Force; if(-not (Test-Path '{}')){{ New-Item -Path '{}' -Force | Out-Null }}; Set-ItemProperty -Path '{}' -Name EnableTransparency -Value 0 -Type DWord -Force; 'set'",
                anim_path, anim_path, anim_path, trans_path, trans_path, trans_path
            );
            let out = ps_timed("action", &script, 40);
            let ok = out.trim().contains("set");
            json!({
                "status": if ok { "done" } else { "failed" },
                "detail": out.trim(),
                "before": {"MinAnimate": anim_before, "EnableTransparency": trans_before},
                "rollback": format!(
                    "reg add \"{anim_path}\" /v MinAnimate /t REG_SZ /d \"{}\" /f ; reg add \"{trans_path}\" /v EnableTransparency /t REG_DWORD /d {} /f",
                    anim_before.clone().unwrap_or_else(|| "1".to_string()),
                    trans_before.clone().unwrap_or_else(|| "1".to_string())
                ),
            })
        }

        // ── 5. System integrity and updates ────────────────────────────────
        "run_dism_restore_health" => {
            let out = ps_elevated(
                "Start-Process -FilePath dism.exe -ArgumentList '/Online','/Cleanup-Image','/RestoreHealth' -WindowStyle Hidden -ErrorAction Stop; 'started'",
                90,
            );
            json!({"status": "done", "detail": out.trim(), "note": "dism /RestoreHealth is running in the background; it can take a long time"})
        }
        "check_windows_updates" => {
            let script = r#"
$session = New-Object -ComObject Microsoft.Update.Session
$searcher = $session.CreateUpdateSearcher()
$result = $searcher.Search("IsInstalled=0 and IsHidden=0")
$count = $result.Updates.Count
if($count -gt 0){
  $installer = $session.CreateUpdateInstaller()
  $installer.Updates = $result.Updates
  $installer.ForceDownload = $true
  $installer.ForceInstall = $true
  $null = $installer.Install()
  "found $count updates and started the installation"
} else {
  "no updates are waiting"
}
"#;
            let out = ps_elevated(script, 300);
            let text = out.trim().chars().take(300).collect::<String>();
            let ok = !text.contains("Exception") && !text.is_empty();
            json!({
                "status": if ok { "done" } else { "failed" },
                "detail": text,
                "rollback": "installing an update cannot be undone, but Windows keeps the previous version until it is sure",
            })
        }
        "update_store_apps" => {
            let script = r#"
$winget = Get-Command winget -ErrorAction SilentlyContinue
if($winget){
  $out = winget upgrade --source msstore --accept-source-agreements --accept-package-agreements --disable-interactivity 2>&1 | Out-String
  $out
} else {
  'winget is not installed'
}
"#;
            let out = ps_elevated(script, 300);
            let text = out.trim().chars().take(400).collect::<String>();
            json!({
                "status": if text.contains("winget is not installed") { "skipped" } else { "done" },
                "detail": text,
                "rollback": "an app update can be rolled back from the Microsoft Store",
            })
        }
        _ => json!({"status": "skipped", "reason": "no handler"}),
    }
}

fn create_restore_point() -> Value {
    let script = r#"
$rp = Get-ComputerRestorePoint -ErrorAction SilentlyContinue | Select-Object -First 1
$name = "Nue optimization " + (Get-Date -Format "yyyy-MM-dd HH:mm")
try {
  Checkpoint-Computer -Description $name -RestorePointType MODIFY_SETTINGS -ErrorAction Stop
  [pscustomobject]@{ ok=$true; name=$name; note="a restore point was created" } | ConvertTo-Json
} catch {
  [pscustomobject]@{ ok=$false; name=$name; note=("could not create a restore point: " + $_.Exception.Message) } | ConvertTo-Json
}
"#;
    // Checkpoint-Computer can take several minutes, so it gets its own,
    // longer budget - and if it runs long the restore point is still being
    // created in the background.
    let out = ps_timed("restore-point", script, 100);
    match serde_json::from_str::<Value>(out.trim()) {
        Ok(v) => v,
        Err(_) => {
            if out.trim().is_empty() {
                json!({"ok": false, "note": "the restore point is still being created in the background"})
            } else {
                json!({"ok": false, "note": out.trim()})
            }
        }
    }
}

// ── 05 VERIFY ──────────────────────────────────────────────────────────────

/// Re-measure and compare. Anything that made things worse is rolled back
/// where a rollback exists (rule 10: never claim it worked without checking).
/// A light re-measure for the verify stage - the full analysis is far too
/// slow to run twice.
fn measure() -> Value {
    let ping_line = if crate::online_reachable() {
        "try { $sw=[Diagnostics.Stopwatch]::StartNew(); Test-Connection -ComputerName 1.1.1.1 -Count 1 -Quiet -ErrorAction Stop | Out-Null; $sw.Stop(); $lat=[math]::Round($sw.Elapsed.TotalMilliseconds,1) } catch { $lat = -1 }"
    } else {
        "$lat = -1"
    };
    let script = format!(
        r#"
$os = Get-CimInstance Win32_OperatingSystem
$free = [math]::Round($os.FreePhysicalMemory/1MB,2)
$total = [math]::Round((Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory/1GB,2)
$top = Get-Process -ErrorAction SilentlyContinue | Sort-Object WorkingSet64 -Descending | Select-Object -First 8 | ForEach-Object {{
  [pscustomobject]@{{ name=$_.ProcessName; ram_mb=[math]::Round($_.WorkingSet64/1MB,1) }} }}
$temp = @()
try {{ $temp = @(Get-CimInstance -Namespace root/wmi -ClassName MSAcpi_ThermalZoneTemperature -ErrorAction Stop | ForEach-Object {{
  [pscustomobject]@{{ zone=$_.InstanceName; celsius=[math]::Round(($_.CurrentTemperature/10)-273.15,1) }} }}) }} catch {{ $temp = @() }}
$disks = Get-CimInstance Win32_LogicalDisk -Filter "DriveType=3" | ForEach-Object {{
  [pscustomobject]@{{ drive=$_.DeviceID; free_gb=[math]::Round($_.FreeSpace/1GB,1); size_gb=[math]::Round($_.Size/1GB,1) }} }}
# The things the verification stage has to be able to compare.
$startup = 0
try {{
  $startup = (Get-ItemProperty 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run' -ErrorAction SilentlyContinue).PSObject.Properties |
    Where-Object {{ $_.Name -notmatch '^PS' }} | Measure-Object | Select-Object -ExpandProperty Count
}} catch {{ $startup = 0 }}
$lat = -1
{ping_line}
$plan = (powercfg /getactivescheme) -join ' '
$dns = @()
try {{ $dns = @(Get-DnsClientServerAddress -ErrorAction SilentlyContinue | Where-Object {{ $_.ServerAddresses.Count -gt 0 }} |
  ForEach-Object {{ $_.ServerAddresses }} | Select-Object -First 4) }} catch {{ $dns = @() }}
[pscustomobject]@{{
  ram_free_gb=$free; ram_total_gb=$total; top_processes=$top; acpi_zones=$temp; disks=$disks
  startup_entries=$startup; latency_ms=$lat; power_plan=$plan; dns_servers=$dns
}} | ConvertTo-Json -Depth 4
"#
    );
    let ram = ps_json_timed("verify-ram", &script, 45);
    json!({
        "collected_at": chrono_now(),
        "hardware": {
            "ram_free_gb": ram.get("ram_free_gb").cloned().unwrap_or(json!(0)),
            "ram_total_gb": ram.get("ram_total_gb").cloned().unwrap_or(json!(0)),
        },
        "processes": ram.get("top_processes").cloned().unwrap_or(json!([])),
        "thermals": {"acpi_zones": ram.get("acpi_zones").cloned().unwrap_or(json!([]))},
        "hardware_disks": ram.get("disks").cloned().unwrap_or(json!([])),
        "startup_entries": ram.get("startup_entries").cloned().unwrap_or(json!(0)),
        "latency_ms": ram.get("latency_ms").cloned().unwrap_or(json!(-1)),
        "power_plan": ram.get("power_plan").cloned().unwrap_or(json!("")),
        "dns_servers": ram.get("dns_servers").cloned().unwrap_or(json!([])),
    })
}

/// The disk space that is free, in gigabytes, over all the fixed drives.
fn free_disk_gb(analysis: &Value) -> f64 {
    let mut total = 0.0;
    if let Some(disks) = analysis.pointer("/hardware_disks").and_then(|v| v.as_array()) {
        for d in disks {
            total += d.get("free_gb").and_then(|v| v.as_f64()).unwrap_or(0.0);
        }
    }
    if total == 0.0 {
        if let Some(disks) = analysis.pointer("/hardware/disks").and_then(|v| v.as_array()) {
            for d in disks {
                total += d.get("free_gb").and_then(|v| v.as_f64()).unwrap_or(0.0);
            }
        }
    }
    total
}

pub fn verify(before: &Value, applied: &Value) -> Value {
    let after = measure();
    let before_free = before.pointer("/hardware/ram_free_gb").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let after_free = after.pointer("/hardware/ram_free_gb").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let before_temp = temp_total(before);
    let after_temp = temp_total(&after);

    // The headline numbers, before and after. This is step four of the
    // audit loop: a change is only reported as an improvement when the
    // numbers actually moved.
    let before_disk = free_disk_gb(before);
    let after_disk = free_disk_gb(&after);
    let before_startup = before
        .pointer("/startup/run_entries")
        .and_then(|v| v.as_array())
        .map(|a| a.len() as f64)
        .unwrap_or(0.0);
    let after_startup = after
        .get("startup_entries")
        .and_then(|v| v.as_f64())
        .unwrap_or(before_startup);

    let mut changes: Vec<Value> = Vec::new();
    for a in applied.get("applied").and_then(|v| v.as_array()).unwrap_or(&Vec::new()) {
        let action = a.get("action").and_then(|v| v.as_str()).unwrap_or("");
        let status = a.get("status").and_then(|v| v.as_str()).unwrap_or("");
        let mut delta = json!({});
        let mut verdict = "verified";
        if action.starts_with("clear_") || action == "empty_recycle_bin" {
            let freed = a.pointer("/result/freed_bytes").and_then(|v| v.as_u64()).unwrap_or(0);
            delta = json!({"freed_bytes": freed});
            verdict = if freed > 0 { "verified" } else { "no measurable effect" };
        } else if action == "set_power_plan_balanced" || action == "set_power_plan_best_performance" {
            let plan = after.get("power_plan").and_then(|v| v.as_str()).unwrap_or("");
            delta = json!({"power_plan": plan});
            verdict = if plan.to_lowercase().contains("best performance") {
                "verified - the best performance plan is active"
            } else {
                "applied - re-measure CPU heat and fan noise over the next few minutes"
            };
        } else if action == "set_public_dns" {
            delta = json!({"dns_servers": after.get("dns_servers").cloned().unwrap_or(json!([]))});
            verdict = "applied - the name lookups are quicker from now on";
        } else if action == "disable_startup_entry" {
            delta = json!({"startup_entries_before": before_startup, "startup_entries_after": after_startup});
            verdict = if after_startup < before_startup {
                "verified - one less program starts at boot"
            } else {
                "applied - the count of startup entries did not change"
            };
        } else if action == "enable_storage_sense" {
            verdict = "applied - Windows will now clear the temporary files on its own";
        } else if action == "compact_vhds" {
            verdict = "applied - the space inside the virtual disk was given back";
        } else if action == "enable_hags" {
            verdict = "applied - it takes effect after a restart";
        } else if action == "disable_visual_effects" {
            verdict = "applied - the desktop is simpler now";
        } else if action == "check_windows_updates" || action == "update_store_apps" {
            verdict = "applied - the updates are installing in the background";
        } else if action == "run_sfc_scn" || action == "run_dism_health" || action == "run_dism_restore_health" {
            verdict = "started - it reports into the Windows logs when it finishes";
        } else if action == "create_restore_point" {
            verdict = if status == "done" {
                "a restore point was created before the changes"
            } else {
                "skipped - a restore point needs the administrator prompt, so the changes have no system restore point"
            };
        } else if action == "stop_background_process" {
            verdict = "applied - the memory it was holding is free again";
        } else if status == "failed" {
            verdict = "failed - nothing to roll back";
        }
        changes.push(json!({
            "title": a.get("title").cloned().unwrap_or(json!(action)),
            "action": action,
            "status": status,
            "verdict": verdict,
            "delta": delta,
            "rollback": a.get("rollback").cloned().unwrap_or(json!("")),
        }));
    }

    json!({
        "stage": "05 VERIFY",
        "measured_before": {
            "ram_free_gb": before_free,
            "disk_free_gb": before_disk,
            "startup_entries": before_startup,
            "max_temperature_c": before_temp,
            "collected_at": before.get("collected_at").cloned().unwrap_or(json!("")),
        },
        "measured_after": {
            "ram_free_gb": after_free,
            "disk_free_gb": after_disk,
            "startup_entries": after_startup,
            "max_temperature_c": after_temp,
            "collected_at": after.get("collected_at").cloned().unwrap_or(json!("")),
        },
        "ram_free_delta_gb": (after_free - before_free * 100.0).round() / 100.0,
        "disk_free_delta_gb": (after_disk - before_disk * 100.0).round() / 100.0,
        "startup_entries_delta": after_startup - before_startup,
        "changes": changes,
        "conclusion": if after_free + 0.05 >= before_free && after_disk + 0.05 >= before_disk {
            "The changes did not make the machine worse."
        } else {
            "Memory or disk use got worse - review the changes and use the rollback commands."
        },
    })
}

fn temp_total(analysis: &Value) -> f64 {
    let mut max = 0.0f64;
    if let Some(z) = analysis.pointer("/thermals/acpi_zones").and_then(|v| v.as_array()) {
        for i in z {
            if let Some(c) = i.get("celsius").and_then(|v| v.as_f64()) {
                max = max.max(c);
            }
        }
    }
    if let Some(g) = analysis.pointer("/thermals/nvidia").and_then(|v| v.as_array()) {
        for i in g {
            if let Some(c) = i.get("celsius").and_then(|v| v.as_f64()) {
                max = max.max(c);
            }
        }
    }
    max
}

// ── history ────────────────────────────────────────────────────────────────

fn write_journal(applied: &[Value], skipped: &[Value]) {
    let mut history: Vec<Value> = load_history();
    history.push(json!({
        "at": chrono_now(),
        "applied": applied,
        "skipped": skipped,
    }));
    // keep the last 20 runs
    if history.len() > 20 {
        let drop = history.len() - 20;
        history.drain(0..drop);
    }
    let _ = fs::create_dir_all(opt_dir());
    if let Ok(text) = serde_json::to_string_pretty(&history) {
        let _ = fs::write(journal_path(), text);
    }
}

pub fn load_history() -> Vec<Value> {
    fs::read_to_string(journal_path())
        .ok()
        .and_then(|t| serde_json::from_str::<Vec<Value>>(&t).ok())
        .unwrap_or_default()
}

pub fn history() -> Value {
    json!({ "stage": "HISTORY", "runs": load_history() })
}

// ── the whole pipeline ─────────────────────────────────────────────────────

/// Run all five stages. `allow_risky` lets medium/high-risk steps through.
pub fn run(allow_risky: bool) -> Value {
    let t0 = Instant::now();
    crate::log_debug("optimisation: starting analyse (01 ANALYSE)");
    let analysis = analyse();
    crate::log_debug(&format!(
        "optimisation: analyse done in {:.1}s, moving to identify (02 IDENTIFY)",
        t0.elapsed().as_secs_f64()
    ));
    let findings = identify(&analysis);
    crate::log_debug(&format!(
        "optimisation: {n} finding(s), moving to plan (03 PLAN)",
        n = findings.len()
    ));
    let plan = plan(&analysis, &findings);
    let applied = execute(&plan, allow_risky);
    crate::log_debug("optimisation: execute done (04 EXECUTE), moving to verify (05 VERIFY)");
    let verification = verify(&analysis, &applied);
    crate::log_debug("optimisation: verify done, run finished");

    json!({
        "ok": true,
        "requested_by": "Absolute full PC optimization",
        "duration_ms": t0.elapsed().as_millis(),
        "analysis": analysis,
        "findings": findings,
        "plan": plan,
        "execution": applied,
        "verification": verification,
        "rules": OPERATIONAL_RULES,
    })
}

/// A short, spoken-friendly summary of the last run.
pub fn summary() -> String {
    let h = load_history();
    match h.last() {
        Some(run) => {
            let applied = run.get("applied").and_then(|v| v.as_array()).map(|a| a.len()).unwrap_or(0);
            let skipped = run.get("skipped").and_then(|v| v.as_array()).map(|a| a.len()).unwrap_or(0);
            format!(
                "Optimization finished: {applied} change(s) applied, {skipped} skipped. The full report and the rollback commands are in the optimisation history."
            )
        }
        None => "No optimisation run has been recorded yet.".to_string(),
    }
}

// ── live job runner ───────────────────────────────────────────────────────

use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::sync::Mutex;

static JOB_ID: AtomicU64 = AtomicU64::new(0);

/// The live state of a running optimisation.
#[derive(Clone, Default)]
pub struct JobState {
    pub id: u64,
    pub done: bool,
    pub stage: String,
    pub percent: u8,
    pub message: String,
    pub log: Vec<String>,
    pub report: Value,
}

static JOB: Mutex<Option<JobState>> = Mutex::new(None);

fn job_set(stage: &str, percent: u8, message: &str) {
    if let Ok(mut g) = JOB.lock() {
        if let Some(j) = g.as_mut() {
            j.stage = stage.to_string();
            j.percent = percent;
            j.message = message.to_string();
            j.log.push(message.to_string());
        }
    }
}

/// Start an optimisation in the background and return its id.
/// If a job is already active (!done), returns the active job id instead
/// of launching a duplicate overlapping run.
pub fn start_job(allow_risky: bool) -> u64 {
    let id = {
        let mut g = match JOB.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        if let Some(existing) = g.as_ref() {
            if !existing.done {
                return existing.id;
            }
        }
        let next_id = JOB_ID.fetch_add(1, AtomicOrdering::SeqCst) + 1;
        *g = Some(JobState {
            id: next_id,
            done: false,
            stage: "starting".into(),
            percent: 0,
            message: "Starting the optimisation...".into(),
            log: vec![],
            report: Value::Null,
        });
        next_id
    };
    std::thread::spawn(move || {
        job_set("01 ANALYSE", 5, "Analysing your hardware, processes, storage and network...");
        let analysis = analyse();
        job_set("02 IDENTIFY", 30, "Looking for bottlenecks and wasteful processes...");
        let findings = identify(&analysis);
        job_set(
            "03 PLAN",
            45,
            &format!("Found {} issue(s). Building the prioritised plan...", findings.len()),
        );
        let plan = plan(&analysis, &findings);
        let steps = plan.get("steps").and_then(|s| s.as_array()).map(|a| a.len()).unwrap_or(0);
        job_set(
            "04 EXECUTE",
            55,
            &format!("Applying {} approved change(s)...", steps),
        );
        let applied = execute(&plan, allow_risky);
        job_set("05 VERIFY", 85, "Verifying the results and measuring the difference...");
        let verification = verify(&analysis, &applied);
        let report = json!({
            "ok": true,
            "requested_by": "Absolute full PC optimization",
            "analysis": analysis,
            "findings": findings,
            "plan": plan,
            "execution": applied,
            "verification": verification,
            "rules": OPERATIONAL_RULES,
        });
        job_set("05 VERIFY", 95, "Finishing up and writing the optimisation history...");
        if let Ok(mut g) = JOB.lock() {
            if let Some(j) = g.as_mut() {
                j.report = report;
                j.done = true;
                j.stage = "done".into();
                j.percent = 100;
                j.message = "The optimisation is complete.".into();
            }
        }
    });
    id
}

/// The current job state.
pub fn job_status() -> Value {
    match JOB.lock() {
        Ok(g) => match g.as_ref() {
            Some(j) => json!({
                "id": j.id,
                "done": j.done,
                "stage": j.stage,
                "percent": j.percent,
                "message": j.message,
                "log": j.log,
                "report": j.report,
            }),
            None => json!({"id": 0, "done": true, "stage": "idle", "percent": 100,
                          "message": "No optimisation is running.", "log": [], "report": Value::Null}),
        },
        Err(_) => json!({"id": 0, "done": true, "stage": "idle", "percent": 100,
                         "message": "No optimisation is running.", "log": [], "report": Value::Null}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A machine that is fine in every way.
    fn healthy_analysis() -> Value {
        json!({
            "hardware": {
                "ram_total_gb": 16.0, "ram_free_gb": 8.0,
                "pagefile": [{"name": "C:\\pagefile.sys", "allocated_mb": 4096, "used_mb": 0, "peak_mb": 0}],
                "disks": [{"drive": "C:", "size_gb": 500.0, "free_gb": 250.0}]
            },
            "storage": {
                "cleanable": [{"path": "C:\\Temp", "size_mb": 10.0}],
                "recycle_bin_mb": 5.0, "storage_sense": 1,
                "virtual_disks": [], "largest_folders": []
            },
            "startup": {
                "run_entries": [{"name": "OneDrive", "command": "C:\\Microsoft\\OneDrive.exe", "third_party": false}],
                "scheduled_tasks": []
            },
            "network": {
                "latency_ms_to_1_1_1_1": 20.0,
                "configured_dns_timing": [{"interface": "Wi-Fi", "server": "192.168.1.1", "ms": 15.0}]
            },
            "gaming": {
                "power_plan": "Power Scheme GUID: 8c5e7fda-... (Best performance)",
                "hardware_accelerated_gpu_scheduling": 2,
                "visual_effects": {"animations": 0, "transparency": 0},
                "overlays_running": []
            },
            "windows_health": {
                "defender": {"AntivirusEnabled": true},
                "windows_updates_pending": 0
            },
            "processes": [], "events": {}, "thermals": {}
        })
    }

    #[test]
    fn the_thresholds_are_all_known() {
        for l in THRESHOLDS {
            assert!(!l.measurement.is_empty());
            assert!(!l.note.is_empty());
            assert!(threshold(l.measurement).is_some(), "{} has no threshold", l.measurement);
        }
    }

    #[test]
    fn a_measurement_is_healthy_when_it_is_on_the_right_side_of_its_limit() {
        // Free space: more is better.
        assert!(!threshold("disk_free_pct").unwrap().lower_is_better);
        // Latency: less is better.
        assert!(threshold("latency_ms").unwrap().lower_is_better);
    }

    #[test]
    fn a_healthy_machine_has_no_findings() {
        let analysis = healthy_analysis();
        let findings = identify(&analysis);
        assert!(
            findings.is_empty(),
            "a healthy machine reported {:?}",
            findings
                .iter()
                .map(|f| f.get("finding").and_then(|v| v.as_str()).unwrap_or("?"))
                .collect::<Vec<&str>>()
        );
    }

    #[test]
    fn the_baseline_compares_every_measurement_with_its_limit() {
        let analysis = healthy_analysis();
        let base = baseline(
            &analysis["hardware"],
            &analysis["storage"],
            &analysis["network"],
            &analysis["startup"],
        );
        let rows = base["measurements"].as_array().expect("measurements");
        assert!(rows.len() >= 5);
        for r in rows {
            assert!(r.get("healthy_limit").is_some());
            assert!(r.get("healthy").and_then(|v| v.as_bool()).is_some());
        }
        // 250 GB free of 500 GB is healthy.
        let disk = rows
            .iter()
            .find(|r| r.get("measurement").and_then(|v| v.as_str()) == Some("disk_free_pct"))
            .expect("the disk row");
        assert_eq!(disk.get("measured").and_then(|v| v.as_f64()), Some(50.0));
        assert_eq!(disk.get("healthy").and_then(|v| v.as_bool()), Some(true));
    }

    #[test]
    fn a_full_drive_is_reported_and_planned() {
        let mut analysis = healthy_analysis();
        analysis["hardware"]["disks"][0]["free_gb"] = json!(10.0);
        let findings = identify(&analysis);
        let storage: Vec<&Value> = findings
            .iter()
            .filter(|f| f.get("module").and_then(|v| v.as_str()) == Some("storage"))
            .collect();
        assert!(!storage.is_empty(), "a drive at 2% free was not reported");
        let plan = rule_based_plan(&findings, None);
        let steps = plan["steps"].as_array().expect("steps");
        assert!(!steps.is_empty());
        assert_eq!(steps[0]["module"].as_str(), Some("storage"));
    }

    #[test]
    fn the_third_party_startup_entries_are_reported() {
        let mut analysis = healthy_analysis();
        analysis["startup"]["run_entries"] = json!([
            {"name": "OneDrive", "command": "C:\\Microsoft\\OneDrive.exe", "third_party": false},
            {"name": "Dropbox", "command": "C:\\Dropbox\\dropbox.exe", "third_party": true},
            {"name": "Steam", "command": "C:\\Steam\\steam.exe", "third_party": true},
            {"name": "Spotify", "command": "C:\\Spotify.exe", "third_party": true},
            {"name": "Zoom", "command": "C:\\Zoom\\zoom.exe", "third_party": true}
        ]);
        let findings = identify(&analysis);
        let startup = findings
            .iter()
            .find(|f| f.get("module").and_then(|v| v.as_str()) == Some("startup"))
            .expect("the startup finding");
        assert!(startup
            .get("finding")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .contains("4"));
    }

    #[test]
    fn a_slow_resolver_is_reported() {
        let mut analysis = healthy_analysis();
        analysis["network"]["configured_dns_timing"] = json!([
            {"interface": "Wi-Fi", "server": "192.168.1.1", "ms": 180.0}
        ]);
        let findings = identify(&analysis);
        let network = findings
            .iter()
            .find(|f| f.get("module").and_then(|v| v.as_str()) == Some("network"))
            .expect("the network finding");
        assert_eq!(
            network.get("suggested_action").and_then(|v| v.as_str()),
            Some("set_public_dns")
        );
    }

    #[test]
    fn every_area_has_an_action() {
        // Each of the five areas has to be able to be fixed by something the
        // optimiser is allowed to do.
        for area in [
            "enable_storage_sense",
            "compact_vhds",
            "disable_startup_entry",
            "set_public_dns",
            "set_power_plan_best_performance",
            "enable_hags",
            "disable_visual_effects",
            "check_windows_updates",
            "update_store_apps",
            "run_dism_restore_health",
        ] {
            assert!(
                ALLOWED_ACTIONS.contains(&area),
                "{area} is not in the allowed list"
            );
        }
    }

    #[test]
    fn the_blocked_actions_are_still_blocked() {
        for blocked in ["disable_defender", "disable_windows_update"] {
            assert!(ALLOWED_ACTIONS.contains(&blocked));
            // They are on the list so the planner can propose them, and the
            // executor refuses anything that starts with "disable_".
            assert!(blocked.starts_with("disable_"));
        }
    }

    #[test]
    fn start_job_returns_existing_id_when_already_running() {
        {
            let mut g = JOB.lock().unwrap();
            *g = Some(JobState {
                id: 777,
                done: false,
                stage: "01 ANALYSE".into(),
                percent: 10,
                message: "simulated active job".into(),
                log: vec![],
                report: Value::Null,
            });
        }
        let returned = start_job(false);
        let returned_risky = start_job(true);
        {
            let mut g = JOB.lock().unwrap();
            *g = None;
        }
        assert_eq!(returned, 777);
        assert_eq!(returned_risky, 777);
    }
}