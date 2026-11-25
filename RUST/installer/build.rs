fn main() {
    #[cfg(target_os = "windows")]
    compile_windows_resources();
}

#[cfg(target_os = "windows")]
fn compile_windows_resources() {
    use std::path::PathBuf;
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let res = out.join("installer.res");
    let manifest_src = manifest_dir.join("assets").join("installer.manifest");
    let icon = manifest_dir.parent().unwrap().join("desktop").join("assets").join("icon.ico");
    println!("cargo:rerun-if-changed={}", manifest_src.display());
    println!("cargo:rerun-if-changed={}", icon.display());

    let ver = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "1.0.6".into());
    let nums: Vec<u16> = ver
        .split('.')
        .take(3)
        .filter_map(|p| p.parse::<u16>().ok())
        .collect();
    let (v0, v1, v2) = (
        *nums.first().unwrap_or(&1),
        *nums.get(1).unwrap_or(&0),
        *nums.get(2).unwrap_or(&0),
    );
    let rc_gen = out.join("installer.rc");
    let icon_escaped = icon.to_string_lossy().replace('\\', "\\\\");
    let rc_body = format!(
        "1 ICON \"{icon_escaped}\"\r\n\
         1 24 \"{manifest_escaped}\"\r\n\
         1 VERSIONINFO\r\n\
         FILEVERSION {v0},{v1},{v2},0\r\n\
         PRODUCTVERSION {v0},{v1},{v2},0\r\n\
         FILEOS 0x40004\r\n\
         FILETYPE 0x1\r\n\
         BEGIN\r\n\
           BLOCK \"StringFileInfo\"\r\n\
           BEGIN\r\n\
             BLOCK \"040904B0\"\r\n\
             BEGIN\r\n\
               VALUE \"ProductName\", \"Connect Code Desktop Setup\"\r\n\
               VALUE \"FileDescription\", \"Connect Code Desktop Installer\"\r\n\
               VALUE \"FileVersion\", \"{ver}.0\"\r\n\
               VALUE \"ProductVersion\", \"{ver}\"\r\n\
             END\r\n\
           END\r\n\
           BLOCK \"VarFileInfo\"\r\n\
           BEGIN\r\n\
             VALUE \"Translation\", 0x0409, 1200\r\n\
           END\r\n\
         END\r\n",
        manifest_escaped = manifest_src.to_string_lossy().replace('\\', "\\\\")
    );
    std::fs::write(&rc_gen, rc_body).ok();

    let Some(rc) = find_rc_exe() else {
        println!("cargo:warning=rc.exe not found; skipping installer icon/manifest resource");
        return;
    };
    let ok = std::process::Command::new(rc)
        .args(["/nologo", "/fo"])
        .arg(&res)
        .arg(&rc_gen)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if ok && res.exists() {
        println!("cargo:rustc-link-arg-bin=connect-installer={}", res.display());
    }
}

#[cfg(target_os = "windows")]
fn find_rc_exe() -> Option<std::path::PathBuf> {
    if let Ok(p) = which_rc() {
        return Some(p);
    }
    let root = std::path::Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let mut dirs: Vec<_> = std::fs::read_dir(root)
        .ok()?
        .flatten()
        .filter(|e| e.path().is_dir())
        .collect();
    dirs.sort_by_key(|d| std::cmp::Reverse(d.file_name()));
    for d in dirs {
        let candidate = d.path().join("x64").join("rc.exe");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

#[cfg(target_os = "windows")]
fn which_rc() -> Result<std::path::PathBuf, ()> {
    let out = std::process::Command::new("where.exe")
        .arg("rc.exe")
        .output()
        .map_err(|_| ())?;
    if !out.status.success() {
        return Err(());
    }
    let first = String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()
        .ok_or(())?
        .trim()
        .to_string();
    Ok(std::path::PathBuf::from(first))
}
