use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=nue_engine.rc");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let res_obj = out_dir.join("nue_engine_res.o");
    let rc_file = PathBuf::from("nue_engine.rc");
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    let fmt = if target_env == "msvc" { "coff" } else { "coff" };
    let status = Command::new("llvm-windres")
        .args([
            "-O",
            fmt,
            "-F",
            "pe-x86-64",
            rc_file.to_str().unwrap(),
            res_obj.to_str().unwrap(),
        ])
        .status()
        .or_else(|_| {
            Command::new("windres")
                .args([
                    "-O",
                    fmt,
                    rc_file.to_str().unwrap(),
                    res_obj.to_str().unwrap(),
                ])
                .status()
        });
    if let Ok(st) = status {
        if st.success() && res_obj.is_file() {
            println!("cargo:rustc-link-arg-bins={}", res_obj.display());
        }
    }
}
