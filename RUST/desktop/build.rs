use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=assets/app.rc");

    if env::var("CARGO_CFG_TARGET_OS").unwrap_or_default() != "windows" {
        return;
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let rc_file = manifest_dir.join("assets").join("app.rc");
    let res_file = out_dir.join("app.res");

    if !rc_file.exists() {
        return;
    }

    let mut candidates = vec![PathBuf::from("rc.exe")];
    if let Ok(entries) = std::fs::read_dir(r"C:\Program Files (x86)\Windows Kits\10\bin") {
        let mut sdk_rcs: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path().join("x64").join("rc.exe"))
            .filter(|p| p.exists())
            .collect();
        sdk_rcs.sort();
        sdk_rcs.reverse();
        candidates.extend(sdk_rcs);
    }

    for rc_bin in candidates {
        let status = Command::new(&rc_bin)
            .args([
                "/nologo",
                "/fo",
                &res_file.to_string_lossy(),
                &rc_file.to_string_lossy(),
            ])
            .current_dir(manifest_dir.join("assets"))
            .status();
        if let Ok(st) = status {
            if st.success() && res_file.exists() {
                println!(
                    "cargo:rustc-link-arg-bin=connect-desktop={}",
                    res_file.display()
                );
                break;
            }
        }
    }
}
