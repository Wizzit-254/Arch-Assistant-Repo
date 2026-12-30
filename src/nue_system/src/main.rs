use serde::{Deserialize, Serialize};
use std::env;
use std::fs;
use std::mem;
use std::os::windows::process::CommandExt;
use std::ptr;

type BOOL = i32;
type DWORD = u32;
type WORD = u16;
type HANDLE = *mut std::ffi::c_void;
type LPCWSTR = *const u16;

const INVALID_HANDLE_VALUE: HANDLE = -1isize as HANDLE;
const TH32CS_SNAPPROCESS: DWORD = 0x00000002;
const MAX_PATH: usize = 260;

#[repr(C)]
#[derive(Debug, Clone)]
#[allow(non_snake_case)]
pub struct MEMORYSTATUSEX {
    pub dwLength: DWORD,
    pub dwMemoryLoad: DWORD,
    pub ullTotalPhys: u64,
    pub ullAvailPhys: u64,
    pub ullTotalPageFile: u64,
    pub ullAvailPageFile: u64,
    pub ullTotalVirtual: u64,
    pub ullAvailVirtual: u64,
    pub ullAvailExtendedVirtual: u64,
}

impl Default for MEMORYSTATUSEX {
    fn default() -> Self {
        MEMORYSTATUSEX {
            dwLength: mem::size_of::<MEMORYSTATUSEX>() as DWORD,
            dwMemoryLoad: 0,
            ullTotalPhys: 0,
            ullAvailPhys: 0,
            ullTotalPageFile: 0,
            ullAvailPageFile: 0,
            ullTotalVirtual: 0,
            ullAvailVirtual: 0,
            ullAvailExtendedVirtual: 0,
        }
    }
}

#[repr(C)]
#[derive(Debug, Clone)]
#[allow(non_snake_case)]
pub struct PROCESSENTRY32W {
    pub dwSize: DWORD,
    pub cntUsage: DWORD,
    pub th32ProcessID: DWORD,
    pub th32DefaultHeapID: *mut std::ffi::c_void,
    pub th32ModuleID: DWORD,
    pub cntThreads: DWORD,
    pub th32ParentProcessID: DWORD,
    pub pcPriClassBase: i32,
    pub dwFlags: DWORD,
    pub szExeFile: [u16; MAX_PATH],
}

impl Default for PROCESSENTRY32W {
    fn default() -> Self {
        PROCESSENTRY32W {
            dwSize: mem::size_of::<PROCESSENTRY32W>() as DWORD,
            cntUsage: 0,
            th32ProcessID: 0,
            th32DefaultHeapID: ptr::null_mut(),
            th32ModuleID: 0,
            cntThreads: 0,
            th32ParentProcessID: 0,
            pcPriClassBase: 0,
            dwFlags: 0,
            szExeFile: [0; MAX_PATH],
        }
    }
}

#[link(name = "kernel32")]
extern "system" {
    fn GlobalMemoryStatusEx(lpBuffer: *mut MEMORYSTATUSEX) -> BOOL;
    fn GetActiveProcessorCount(GroupNumber: WORD) -> DWORD;
    fn GetSystemPowerStatus(lpSystemPowerStatus: *mut SYSTEM_POWER_STATUS) -> BOOL;
    fn CreateToolhelp32Snapshot(dwFlags: DWORD, th32ProcessID: DWORD) -> HANDLE;
    fn Process32FirstW(hSnapshot: HANDLE, lppe: *mut PROCESSENTRY32W) -> BOOL;
    fn Process32NextW(hSnapshot: HANDLE, lppe: *mut PROCESSENTRY32W) -> BOOL;
    fn CloseHandle(hObject: HANDLE) -> BOOL;
    fn GetDiskFreeSpaceExW(
        lpDirectoryName: LPCWSTR,
        lpFreeBytesAvailableToCaller: *mut u64,
        lpTotalNumberOfBytes: *mut u64,
        lpTotalNumberOfFreeBytes: *mut u64,
    ) -> BOOL;
}

/// Every processor group.
const ALL_PROCESSOR_GROUPS: WORD = 0xFFFF;

/// The battery, as the system sees it.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
#[allow(non_snake_case)]
pub struct SYSTEM_POWER_STATUS {
    pub ACLineStatus: u8,
    pub BatteryFlag: u8,
    pub BatteryLifePercent: u8,
    pub Reserved1: u8,
    pub BatteryLifeTime: u32,
    pub BatteryFullLifeTime: u32,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
struct SystemSpecs {
    cpu_count: u32,
    ram_total_gb: f64,
    ram_avail_gb: f64,
    ram_load_pct: u32,
    disk_free_gb: f64,
    disk_total_gb: f64,
    battery_pct: Option<u8>,
    battery_status: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
struct RunningApp {
    name: String,
    pid: u32,
    mem_kb: u64,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
struct AppsResponse {
    ok: bool,
    apps: Vec<RunningApp>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
struct GenericResponse {
    ok: bool,
    message: String,
}

fn wstring(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn wide_to_string(wide: &[u16]) -> String {
    wide.iter()
        .take_while(|&&c| c != 0)
        .map(|&c| char::from_u32(c as u32).unwrap_or('\u{FFFD}'))
        .collect()
}

fn get_system_specs() -> SystemSpecs {
    let (ram_total_gb, ram_avail_gb, ram_load_pct) = unsafe {
        let mut mi = MEMORYSTATUSEX::default();
        GlobalMemoryStatusEx(&mut mi);
        (
            mi.ullTotalPhys as f64 / (1024.0 * 1024.0 * 1024.0),
            mi.ullAvailPhys as f64 / (1024.0 * 1024.0 * 1024.0),
            mi.dwMemoryLoad as u32,
        )
    };

    // The processor count.
    //
    // GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) is the one that is right
    // on a machine with more than one processor group, which is every
    // machine with more than 64 cores.
    let cpu_count = unsafe {
        let count = GetActiveProcessorCount(ALL_PROCESSOR_GROUPS);
        if count > 0 {
            count
        } else {
            std::thread::available_parallelism()
                .map(|n| n.get() as DWORD)
                .unwrap_or(1)
        }
    };

    let (battery_pct, battery_status) = get_battery();

    let mut free_bytes: u64 = 0;
    let mut total_bytes: u64 = 0;
    let mut _free_bytes_avail: u64 = 0;
    unsafe {
        let c_path = wstring("C:\\");
        GetDiskFreeSpaceExW(
            c_path.as_ptr(),
            &mut free_bytes,
            &mut total_bytes,
            &mut _free_bytes_avail,
        );
    }

    SystemSpecs {
        cpu_count,
        ram_total_gb,
        ram_avail_gb,
        ram_load_pct,
        disk_free_gb: free_bytes as f64 / (1024.0 * 1024.0 * 1024.0),
        disk_total_gb: total_bytes as f64 / (1024.0 * 1024.0 * 1024.0),
        battery_pct,
        battery_status,
    }
}

fn get_battery() -> (Option<u8>, Option<String>) {
    // The system power status has the charge in it, without needing the
    // slow WMI query the old helper used.
    unsafe {
        let mut status = SYSTEM_POWER_STATUS::default();
        if GetSystemPowerStatus(&mut status) == 0 {
            return (None, None);
        }
        // 255 means there is no battery, or the charge is not known.
        if status.BatteryLifePercent == 255 {
            return (None, None);
        }
        let charge = status.BatteryLifePercent;
        // The flag says whether the battery is charging, discharging or full.
        let state = match status.BatteryFlag {
            1 => "charging",
            2 => "on battery",
            3 => "full",
            4 => "low",
            5 => "critical",
            6 => "charging and low",
            7 => "charging and critical",
            8 => "charging and full",
            9 => "charging and saving",
            10 => "charging and saving and low",
            11 => "charging and saving and critical",
            _ => "unknown",
        };
        (Some(charge), Some(state.to_string()))
    }
}

fn list_running_apps() -> Vec<RunningApp> {
    let mut apps = Vec::new();

    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return apps;
        }

        let mut entry = PROCESSENTRY32W::default();

        if Process32FirstW(snapshot, &mut entry) != 0 {
            loop {
                let name = wide_to_string(&entry.szExeFile);
                let skip_list = [
                    "system idle process", "system", "registry", "smss.exe", "csrss.exe",
                    "wininit.exe", "services.exe", "lsass.exe", "svchost.exe",
                    "fontdrvhost.exe", "dwm.exe", "spoolsv.exe",
                ];
                let is_system = skip_list.iter().any(|s| name.to_lowercase() == *s);

                if !is_system {
                    apps.push(RunningApp {
                        name,
                        pid: entry.th32ProcessID,
                        mem_kb: entry.cntUsage as u64,
                    });
                }

                if Process32NextW(snapshot, &mut entry) == 0 {
                    break;
                }
            }
        }

        CloseHandle(snapshot);
    }

    apps.sort_by(|a, b| b.mem_kb.cmp(&a.mem_kb));
    apps.truncate(30);
    apps
}

fn clean_temp_dirs(max_files: usize) -> (usize, u64) {
    let raw_dirs = [
        env::var("TEMP").unwrap_or_default(),
        env::var("TMP").unwrap_or_default(),
        r"C:\Windows\Temp".to_string(),
        r"C:\Windows\Prefetch".to_string(),
    ];
    let mut seen = std::collections::HashSet::new();
    let mut total_freed: u64 = 0;
    let mut total_count: usize = 0;

    for dir in &raw_dirs {
        let trimmed = dir.trim();
        if trimmed.is_empty() {
            continue;
        }
        let key = trimmed.trim_end_matches(['\\', '/']).to_ascii_lowercase();
        if !seen.insert(key) || !std::path::Path::new(trimmed).exists() {
            continue;
        }
        if let Ok(entries) = fs::read_dir(trimmed) {
            for entry in entries.flatten() {
                if total_count >= max_files {
                    break;
                }
                let path = entry.path();
                if path.is_file() {
                    let size = path.metadata().map(|m| m.len()).unwrap_or(0);
                    // Only count bytes after the file is actually removed.
                    if fs::remove_file(&path).is_ok() {
                        total_freed = total_freed.saturating_add(size);
                        total_count += 1;
                    }
                }
            }
        }
        if total_count >= max_files {
            break;
        }
    }
    (total_count, total_freed)
}

fn clear_temp_files() -> GenericResponse {
    let (total_count, total_freed) = clean_temp_dirs(300);
    let mb = total_freed as f64 / (1024.0 * 1024.0);
    GenericResponse {
        ok: true,
        message: format!("Cleared {} temp files, freed about {:.1} MB.", total_count, mb),
    }
}

fn flush_dns() -> GenericResponse {
    let result = std::process::Command::new("ipconfig").arg("/flushdns").creation_flags(0x08000000).output();
    if result.is_ok() {
        GenericResponse {
            ok: true,
            message: "DNS cache flushed.".to_string(),
        }
    } else {
        GenericResponse {
            ok: false,
            message: "Could not flush DNS.".to_string(),
        }
    }
}

fn optimize_pc() -> GenericResponse {
    let (total_count, total_freed) = clean_temp_dirs(300);

    let _ = std::process::Command::new("ipconfig").arg("/flushdns").creation_flags(0x08000000).output();

    let mb = total_freed as f64 / (1024.0 * 1024.0);
    GenericResponse {
        ok: true,
        message: format!(
            "PC optimization done. Cleared {} temp files, freed about {:.1} MB. DNS cache flushed.",
            total_count, mb
        ),
    }
}

fn print_json<T: Serialize>(value: &T) {
    println!("{}", serde_json::to_string(value).unwrap_or_else(|_| "{}".to_string()));
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 {
        eprintln!("usage: nue_system <command>");
        std::process::exit(1);
    }

    match args[1].as_str() {
        "system_specs" => {
            let specs = get_system_specs();
            print_json(&specs);
        }
        "list_running_apps" => {
            let apps = list_running_apps();
            print_json(&AppsResponse { ok: true, apps });
        }
        "clear_temp_files" => {
            let resp = clear_temp_files();
            print_json(&resp);
        }
        "flush_dns" => {
            let resp = flush_dns();
            print_json(&resp);
        }
        "optimize_pc" => {
            let resp = optimize_pc();
            print_json(&resp);
        }
        "get_battery" => {
            let (pct, status) = get_battery();
            let resp = GenericResponse {
                ok: pct.is_some(),
                message: format!("battery: {:?}%, status: {:?}", pct, status),
            };
            print_json(&resp);
        }
        _ => {
            eprintln!("unknown command: {}", args[1]);
            std::process::exit(1);
        }
    }
}
