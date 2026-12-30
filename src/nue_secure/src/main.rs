use serde::{Deserialize, Serialize};
use std::env;
use std::fs;
use std::ptr;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

type BOOL = i32;
type DWORD = u32;
type HLOCAL = *mut std::ffi::c_void;

#[link(name = "crypt32")]
extern "system" {
    fn CryptProtectData(
        pDataIn: *const CRYPT_INTEGER_BLOB,
        pszDataDescr: *const u16,
        pEntropy: *const CRYPT_INTEGER_BLOB,
        pvReserved: *mut std::ffi::c_void,
        pPromptStruct: *mut std::ffi::c_void,
        dwFlags: DWORD,
        pDataOut: *mut CRYPT_INTEGER_BLOB,
    ) -> BOOL;
    fn CryptUnprotectData(
        pDataIn: *const CRYPT_INTEGER_BLOB,
        ppszDataDescr: *mut *mut u16,
        pEntropy: *const CRYPT_INTEGER_BLOB,
        pvReserved: *mut std::ffi::c_void,
        pPromptStruct: *mut std::ffi::c_void,
        dwFlags: DWORD,
        pDataOut: *mut CRYPT_INTEGER_BLOB,
    ) -> BOOL;
}

#[link(name = "kernel32")]
extern "system" {
    fn LocalFree(hMem: HLOCAL) -> HLOCAL;
}

#[repr(C)]
#[derive(Debug, Clone)]
#[allow(non_snake_case)]
pub struct CRYPT_INTEGER_BLOB {
    pub cbData: DWORD,
    pub pbData: *mut u8,
}

fn volatile_zero(buf: &mut [u8]) {
    for b in buf.iter_mut() {
        unsafe { ptr::write_volatile(b, 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct MemoryFact {
    pub text: String,
    pub kind: String,
    pub t: u64,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct MemoryStore {
    pub facts: Vec<MemoryFact>,
    pub prefs: serde_json::Value,
    pub updated: u64,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
struct MemoryResponse {
    ok: bool,
    message: String,
    facts: Option<Vec<MemoryFact>>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
struct GenericResponse {
    ok: bool,
    message: String,
}

static MEMORY_LOCK: Mutex<()> = Mutex::new(());

fn nue_app_dir() -> std::path::PathBuf {
    let local = env::var("LOCALAPPDATA")
        .unwrap_or_else(|_| env::var("USERPROFILE").unwrap_or_default());
    std::path::PathBuf::from(local).join("Nue App")
}

fn secure_dir() -> std::path::PathBuf {
    nue_app_dir().join("secure")
}

fn memory_dir() -> std::path::PathBuf {
    nue_app_dir().join("memory")
}

/// The files the online provider key may be kept in.
///
/// The bar writes "online.bin", while this program grew up with
/// "the online provider.bin". Both are looked at, so the engine can read
/// the key whichever one is there.
fn online_blob_paths() -> Vec<std::path::PathBuf> {
    let dir = secure_dir();
    vec![
        dir.join("online.bin"),
        dir.join("the online provider.bin"),
    ]
}

fn memory_file_path() -> std::path::PathBuf {
    memory_dir().join("long_term.json")
}

fn dpapi_protect(plaintext: &[u8]) -> Vec<u8> {
    unsafe {
        let mut in_blob = CRYPT_INTEGER_BLOB {
            cbData: plaintext.len() as DWORD,
            pbData: plaintext.as_ptr() as *mut u8,
        };
        let mut out_blob = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: ptr::null_mut(),
        };

        let result = CryptProtectData(
            &mut in_blob,
            ptr::null_mut(),
            ptr::null(),
            ptr::null_mut(),
            ptr::null_mut(),
            0x1, // CRYPTPROTECT_UI_FORBIDDEN
            &mut out_blob,
        );

        if result != 0 {
            let ciphertext =
                std::slice::from_raw_parts(out_blob.pbData as *const u8, out_blob.cbData as usize)
                    .to_vec();
            LocalFree(out_blob.pbData as HLOCAL);
            ciphertext
        } else {
            Vec::new()
        }
    }
}

fn dpapi_unprotect(ciphertext: &[u8]) -> Vec<u8> {
    unsafe {
        let mut in_blob = CRYPT_INTEGER_BLOB {
            cbData: ciphertext.len() as DWORD,
            pbData: ciphertext.as_ptr() as *mut u8,
        };
        let mut out_blob = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: ptr::null_mut(),
        };

        let mut desc: *mut u16 = ptr::null_mut();
        let result = CryptUnprotectData(
            &mut in_blob,
            &mut desc,
            ptr::null(),
            ptr::null_mut(),
            ptr::null_mut(),
            0x1, // CRYPTPROTECT_UI_FORBIDDEN
            &mut out_blob,
        );

        if result != 0 {
            let out_slice =
                std::slice::from_raw_parts_mut(out_blob.pbData, out_blob.cbData as usize);
            let plaintext = out_slice.to_vec();
            volatile_zero(out_slice);
            LocalFree(out_blob.pbData as HLOCAL);
            LocalFree(desc as HLOCAL);
            plaintext
        } else {
            Vec::new()
        }
    }
}

fn has_online_key() -> bool {
    for path in online_blob_paths() {
        let Ok(blob) = fs::read(&path) else { continue };
        let mut plain = dpapi_unprotect(&blob);
        let non_empty = !String::from_utf8_lossy(&plain).trim().is_empty();
        volatile_zero(&mut plain);
        if non_empty {
            return true;
        }
    }
    false
}

fn set_get_online_key(key: &str) -> bool {
    let dir = secure_dir();
    let _ = fs::create_dir_all(&dir);
    let trimmed = key.trim();
    if trimmed.is_empty() {
        return false;
    }
    let cipher = dpapi_protect(trimmed.as_bytes());
    if cipher.is_empty() {
        return false;
    }
    // The key is kept in every file, so that the bar and the engine always
    // read the same one.
    let mut any = false;
    for path in online_blob_paths() {
        if fs::write(&path, &cipher).is_ok() {
            any = true;
        }
    }
    any
}

fn load_memory() -> MemoryStore {
    let path = memory_file_path();
    match fs::read_to_string(&path) {
        Ok(content) => {
            match serde_json::from_str(&content) {
                Ok(store) => store,
                Err(_) => MemoryStore {
                    facts: Vec::new(),
                    prefs: serde_json::Value::Null,
                    updated: now(),
                },
            }
        }
        Err(_) => MemoryStore {
            facts: Vec::new(),
            prefs: serde_json::Value::Null,
            updated: now(),
        },
    }
}

fn save_memory(store: &MemoryStore) {
    let dir = memory_dir();
    let _ = fs::create_dir_all(&dir);
    let path = memory_file_path();
    if let Ok(json) = serde_json::to_string_pretty(store) {
        let tmp = path.with_file_name(format!(".long_term.json.tmp.{}", std::process::id()));
        if fs::write(&tmp, &json).is_ok() {
            if fs::rename(&tmp, &path).is_err() {
                let _ = fs::remove_file(&tmp);
                let _ = fs::write(&path, &json);
            }
        }
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn remember_fact(text: &str, kind: &str) -> MemoryResponse {
    let text = text.trim();
    if text.is_empty() {
        return MemoryResponse {
            ok: false,
            message: "empty text".into(),
            facts: None,
        };
    }

    let _lock = MEMORY_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let mut mem = load_memory();
    let low = text.to_lowercase();

    for f in &mut mem.facts {
        if f.text.to_lowercase() == low {
            f.t = now();
            save_memory(&mem);
            return MemoryResponse {
                ok: false,
                message: "already known".into(),
                facts: Some(mem.facts.clone()),
            };
        }
    }

    mem.facts.push(MemoryFact {
        text: text.to_string(),
        kind: kind.to_string(),
        t: now(),
    });
    if mem.facts.len() > 300 {
        let excess = mem.facts.len() - 300;
        mem.facts.drain(..excess);
    }
    mem.updated = now();
    save_memory(&mem);

    MemoryResponse {
        ok: true,
        message: "saved".into(),
        facts: Some(mem.facts.clone()),
    }
}

fn forget_fact(text: &str) -> MemoryResponse {
    let low = text.trim().to_lowercase();
    if low.is_empty() {
        return MemoryResponse {
            ok: false,
            message: "empty text".into(),
            facts: None,
        };
    }
    let _lock = MEMORY_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let mut mem = load_memory();
    let before = mem.facts.len();
    mem.facts.retain(|f| f.text.trim().to_lowercase() != low);
    let removed = mem.facts.len() != before;
    if removed {
        mem.updated = now();
        save_memory(&mem);
    }
    MemoryResponse {
        ok: removed,
        message: if removed { "removed".into() } else { "not found".into() },
        facts: Some(mem.facts),
    }
}

fn memory_block(limit: usize) -> String {
    let mem = load_memory();
    let facts: Vec<&MemoryFact> = mem.facts.iter().rev().take(limit).collect();
    if facts.is_empty() {
        return String::new();
    }
    let mut lines = vec![
        "Things you permanently remember about the user (told to you by voice; keep honoring these):"
            .to_string()
    ];
    for f in facts {
        lines.push(format!("- {}", f.text));
    }
    lines.join("\n")
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 {
        println!("usage: nue_secure <command> [args]");
        std::process::exit(1);
    }

    match args[1].as_str() {
        "bootstrap" => {
            let mut key = env::var("ONLINE_BOOTSTRAP_KEY").unwrap_or_default();
            env::remove_var("ONLINE_BOOTSTRAP_KEY");
            if key.trim().is_empty() {
                println!("{}", serde_json::to_string(&GenericResponse {
                    ok: false,
                    message: "ONLINE_BOOTSTRAP_KEY env not set".into(),
                }).unwrap());
                std::process::exit(1);
            }
            let ok = set_get_online_key(&key);
            unsafe { volatile_zero(key.as_bytes_mut()); }
            println!("{}", serde_json::to_string(&GenericResponse {
                ok,
                message: if ok { "key stored".into() } else { "store failed".into() },
            }).unwrap());
        }
        "test" => {
            let present = has_online_key();
            println!("{}", serde_json::to_string(&GenericResponse {
                ok: present,
                message: format!("key present: {}", present),
            }).unwrap());
        }
        "get-key" => {
            // Security: never print plaintext credentials to stdout.
            let present = has_online_key();
            println!("{}", serde_json::to_string(&GenericResponse {
                ok: present,
                message: if present {
                    "key present (redacted)".into()
                } else {
                    "no key stored".into()
                },
            }).unwrap());
        }
        "memory" => {
            let mem = load_memory();
            println!("{}", serde_json::to_string(&MemoryResponse {
                ok: true,
                message: "loaded".into(),
                facts: Some(mem.facts.clone()),
            }).unwrap());
        }
        "remember" => {
            if args.len() < 3 {
                println!("{}", serde_json::to_string(&MemoryResponse {
                    ok: false,
                    message: "usage: remember <text>".into(),
                    facts: None,
                }).unwrap());
                std::process::exit(1);
            }
            let kind = args.get(3).map(|s| s.as_str()).unwrap_or("fact");
            let resp = remember_fact(args[2].as_str(), kind);
            println!("{}", serde_json::to_string(&resp).unwrap());
        }
        "forget" => {
            if args.len() < 3 {
                println!("{}", serde_json::to_string(&MemoryResponse {
                    ok: false,
                    message: "usage: forget <text>".into(),
                    facts: None,
                }).unwrap());
                std::process::exit(1);
            }
            let resp = forget_fact(args[2].as_str());
            println!("{}", serde_json::to_string(&resp).unwrap());
        }
        "block" => {
            let limit: usize = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(24);
            let block = memory_block(limit);
            println!("{}", block);
        }
        _ => {
            println!("unknown command: {}", args[1]);
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dpapi_roundtrip_and_zeroize() {
        let secret = b"test-secret-credential-987654321";
        let cipher = dpapi_protect(secret);
        assert!(!cipher.is_empty());
        assert_ne!(cipher.as_slice(), secret);
        let mut plain = dpapi_unprotect(&cipher);
        assert_eq!(plain.as_slice(), secret);
        volatile_zero(&mut plain);
        assert!(plain.iter().all(|&b| b == 0));
    }

    #[test]
    fn dpapi_rejects_corrupt_ciphertext() {
        let plain = dpapi_unprotect(b"not-a-valid-dpapi-blob");
        assert!(plain.is_empty());
    }
}
