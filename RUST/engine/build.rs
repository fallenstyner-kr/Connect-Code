//! Build script — embeds the bundled default skills into the engine binary.
//!
//! Source of truth: `../wrapper/vscode/resources/skills/` (the same folder the VS Code and
//! VS 2022 packages ship as `resources/skills`). Every file under it is embedded with
//! `include_bytes!`; `src/bundled_skills.rs` extracts them to a per-user folder at run time so
//! skill scripts and assets exist as real files on any PC the binary is copied to.
//!
//! Output (`$OUT_DIR/bundled_skills.rs`):
//! - `BUNDLED_FILES: &[(&str, &[u8])]` — (relative path with `/`, bytes), sorted by path.
//! - `BUNDLED_DIGEST: &str` — FNV-1a 64 over path + length + bytes; names the extraction folder,
//!   so a changed skill set never reuses a stale extraction.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

const SKIP_DIRS: &[&str] = &["node_modules", ".git", "__pycache__", "target"];
const SKIP_FILES: &[&str] = &[".DS_Store", "Thumbs.db"];

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let skills_dir = manifest.join("..").join("wrapper").join("vscode").join("resources").join("skills");
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR")).join("bundled_skills.rs");

    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={}", skills_dir.display());

    let mut files: Vec<(String, PathBuf)> = Vec::new();
    if skills_dir.is_dir() {
        collect(&skills_dir, &skills_dir, &mut files);
    } else {
        println!("cargo:warning=bundled skills folder not found: {} — building without bundled skills", skills_dir.display());
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let mut hash: u64 = 0xcbf29ce484222325;
    let mut feed = |bytes: &[u8]| {
        for b in bytes {
            hash ^= *b as u64;
            hash = hash.wrapping_mul(0x100000001b3);
        }
    };
    let mut src = String::from("pub static BUNDLED_FILES: &[(&str, &[u8])] = &[\n");
    for (rel, abs) in &files {
        let bytes = fs::read(abs).unwrap_or_else(|e| panic!("read {}: {e}", abs.display()));
        feed(rel.as_bytes());
        feed(&(bytes.len() as u64).to_le_bytes());
        feed(&bytes);
        // Forward slashes work for include_bytes! on every platform and need no escaping.
        let path = abs.to_string_lossy().replace('\\', "/");
        src.push_str(&format!("    ({:?}, include_bytes!({:?})),\n", rel, path));
    }
    src.push_str("];\n");
    src.push_str(&format!("pub const BUNDLED_DIGEST: &str = \"{:016x}\";\n", hash));

    let mut f = fs::File::create(&out).expect("create bundled_skills.rs");
    f.write_all(src.as_bytes()).expect("write bundled_skills.rs");

    embed_windows_manifest(&manifest);
}

/// Puts the engine on the Windows segment heap (`engine.manifest`).
///
/// A run rebuilds the conversation JSON — tens of thousands of small blocks — on every step. The
/// default NT heap cannot give the holes back, so a run of hundreds of steps keeps growing although
/// little is alive. Windows versions without the segment heap (before 10 2004) ignore the setting.
fn embed_windows_manifest(crate_dir: &Path) {
    let file = crate_dir.join("engine.manifest");
    println!("cargo:rerun-if-changed={}", file.display());
    let target = |key: &str| std::env::var(key).unwrap_or_default();
    if target("CARGO_CFG_TARGET_OS") == "windows" && target("CARGO_CFG_TARGET_ENV") == "msvc" {
        println!("cargo:rustc-link-arg-bin=connect-engine=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg-bin=connect-engine=/MANIFESTINPUT:{}", file.display());
        // The whole run lives on the main thread. Windows gives it 1 MB, which an unoptimised build
        // exceeds; use the 8 MB of Linux and macOS (address space only, committed on demand).
        println!("cargo:rustc-link-arg-bin=connect-engine=/STACK:8388608");
    }
}

fn collect(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for entry in rd.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if path.is_dir() {
            if !SKIP_DIRS.contains(&name.as_str()) {
                collect(root, &path, out);
            }
        } else if path.is_file() && !SKIP_FILES.contains(&name.as_str()) {
            let rel = path
                .strip_prefix(root)
                .expect("under root")
                .to_string_lossy()
                .replace('\\', "/");
            out.push((rel, path));
        }
    }
}
