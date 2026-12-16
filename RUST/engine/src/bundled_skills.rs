//! Bundled default skills — shipped inside the binary, registered on every PC.
//!
//! The skill folders under `wrapper/vscode/resources/skills/` are embedded at build time
//! (`build.rs`). On first use they are extracted to a per-user folder so skill scripts and
//! assets exist as real files, then that folder is registered as a default skill root
//! (`tools::build_active_skill_index`). Agent Management Mode lists them like any other skill.
//!
//! - Disable: env `CONNECT_CODE_BUNDLED_SKILLS=0`, or settings `skills.bundled = false`.
//! - Per-skill off: the existing `skills.disabled` list still applies.
//! - Extraction folder: `<data>/connect-code/bundled-skills/<digest>/` — `<data>` is
//!   `%APPDATA%` (Windows), `~/Library/Application Support` (macOS) or `$XDG_DATA_HOME` /
//!   `~/.local/share` (Linux). Override with `CONNECT_CODE_BUNDLED_SKILLS_DIR` (tests).
//! - Agent bindings use the portable spec `bundled:<skill>/SKILL.md` instead of the machine
//!   specific extraction path, so a shared `agents_config.json` works on another PC.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

mod data {
    include!(concat!(env!("OUT_DIR"), "/bundled_skills.rs"));
}

/// Prefix of the portable skill path used in agent skill bindings.
pub const SPEC_PREFIX: &str = "bundled:";
const MARKER: &str = ".bundled-complete";
const DIR_ENV: &str = "CONNECT_CODE_BUNDLED_SKILLS_DIR";
const SWITCH_ENV: &str = "CONNECT_CODE_BUNDLED_SKILLS";

/// 추출에 성공한 경로만 기억한다 — 한 번 실패(디스크 일시 오류 등)했다고 프로세스가 끝날 때까지 번들 스킬이
/// 사라지지 않게 한다(plan/16, 이전엔 `OnceLock` 이 실패도 기억했다).
static ROOT: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Number of files embedded in this build (0 when the skills folder was absent at build time).
pub fn embedded_file_count() -> usize {
    data::BUNDLED_FILES.len()
}

/// Digest of the embedded skill set (names the extraction folder).
pub fn digest() -> &'static str {
    data::BUNDLED_DIGEST
}

/// Whether bundled skills are registered. `skills.bundled` in settings and the
/// `CONNECT_CODE_BUNDLED_SKILLS` env switch can turn them off; unit tests of this crate stay
/// off unless a test directory is given, so no test writes to the real user folder.
pub fn enabled(settings: Option<&crate::config::Settings>) -> bool {
    if let Ok(v) = std::env::var(SWITCH_ENV) {
        if matches!(v.trim().to_lowercase().as_str(), "0" | "false" | "off" | "no") {
            return false;
        }
    }
    if cfg!(test) && std::env::var_os(DIR_ENV).is_none() {
        return false;
    }
    settings.map(|s| s.raw_bool("skills.bundled", true)).unwrap_or(true)
}

/// Extraction root of the bundled skills (`<root>/<skill>/SKILL.md`), extracting on first use.
/// `None` when disabled, nothing is embedded, or the folder cannot be written.
pub fn root(settings: Option<&crate::config::Settings>) -> Option<PathBuf> {
    if !enabled(settings) || embedded_file_count() == 0 {
        return None;
    }
    let mut cached = ROOT.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(p) = cached.as_ref().filter(|p| p.join(MARKER).is_file()) {
        return Some(p.clone());
    }
    match ensure_extracted() {
        Ok(p) => {
            *cached = Some(p.clone());
            Some(p)
        }
        Err(e) => {
            // 실패는 호출마다 되풀이되므로 실행당 한 번만 알린다(B-09).
            static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            if !WARNED.swap(true, std::sync::atomic::Ordering::SeqCst) {
                eprintln!("bundled skills: extraction failed — {e}");
            }
            None
        }
    }
}

fn data_base_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os(DIR_ENV) {
        return Some(PathBuf::from(d));
    }
    Some(crate::session::data_root().join("bundled-skills"))
}

fn ensure_extracted() -> std::io::Result<PathBuf> {
    let base = data_base_dir()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "no user data directory"))?;
    extract_into(&base)
}

/// Extract the embedded files into `<base>/<digest>/` (idempotent). Written to a temp folder
/// first and renamed, so a crash never leaves a half-extracted tree that looks complete.
pub fn extract_into(base: &Path) -> std::io::Result<PathBuf> {
    let target = base.join(data::BUNDLED_DIGEST);
    if target.join(MARKER).is_file() {
        // 이미 추출돼 있어도 죽은 프로세스가 남긴 임시 폴더는 치운다.
        prune_stale(base);
        return Ok(target);
    }
    std::fs::create_dir_all(base)?;
    let tmp = base.join(format!("{}.tmp-{}", data::BUNDLED_DIGEST, std::process::id()));
    if tmp.exists() {
        let _ = std::fs::remove_dir_all(&tmp);
    }
    for (rel, bytes) in data::BUNDLED_FILES {
        let dest = tmp.join(rel);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&dest, bytes)?;
    }
    std::fs::write(tmp.join(MARKER), data::BUNDLED_DIGEST)?;
    match std::fs::rename(&tmp, &target) {
        Ok(()) => {}
        Err(e) => {
            // Another process finished first — fine if its tree is complete.
            let _ = std::fs::remove_dir_all(&tmp);
            if !target.join(MARKER).is_file() {
                return Err(e);
            }
        }
    }
    prune_stale(base);
    Ok(target)
}

/// Remove extraction folders of older builds (best effort).
fn prune_stale(base: &Path) {
    let Ok(rd) = std::fs::read_dir(base) else { return };
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        // 다른 도구가 이 폴더에 멀티바이트(한글 등) 이름의 디렉터리를 같이 둘 수 있다 —
        // 바이트 길이만 보고 `name[..16]`로 바로 자르면 그 디렉터리명이 글자 중간에서
        // 잘릴 때 패닉한다(실사용 보고, 2026-12-03). 글자 경계가 아니면 다이제스트 폴더가
        // 아닌 것으로 본다(가지치기 대상에서 제외 — 안전한 쪽으로).
        let is_digest_dir = name.len() >= 16
            && name.is_char_boundary(16)
            && name[..16].chars().all(|c| c.is_ascii_hexdigit())
            && (name.len() == 16 || name[16..].starts_with(".tmp-"));
        if is_digest_dir && !name.starts_with(data::BUNDLED_DIGEST) && entry.path().is_dir() {
            let _ = std::fs::remove_dir_all(entry.path());
            continue;
        }
        // 이 빌드의 추출 도중 죽은 프로세스가 남긴 임시 폴더(`<digest>.tmp-<pid>`) — 주인이 없으면 지운다.
        if let Some(pid) = name
            .strip_prefix(data::BUNDLED_DIGEST)
            .and_then(|rest| rest.strip_prefix(".tmp-"))
            .and_then(|pid| pid.parse::<u32>().ok())
        {
            if pid != std::process::id() && !crate::p18_compact::is_os_pid_alive(pid) && entry.path().is_dir() {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }
}

/// `bundled:<skill>/SKILL.md` → real file under `root`. Rejects absolute paths and `..` so a
/// spec can never point outside the bundled tree.
pub fn resolve_spec_in(root: &Path, spec: &str) -> Option<PathBuf> {
    let rel = spec.trim().strip_prefix(SPEC_PREFIX)?.trim_start_matches('/');
    if rel.is_empty() || rel.split(['/', '\\']).any(|seg| seg == ".." || seg.is_empty() || seg.contains(':')) {
        return None;
    }
    let p = root.join(rel);
    p.is_file().then_some(p)
}

/// Real extracted file under `root` → portable `bundled:` spec (`None` outside the tree).
pub fn to_spec_in(root: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(root).ok()?;
    Some(format!("{SPEC_PREFIX}{}", rel.to_string_lossy().replace('\\', "/")))
}

/// `resolve_spec_in` against the active extraction root.
pub fn resolve_spec(spec: &str, settings: Option<&crate::config::Settings>) -> Option<PathBuf> {
    if !spec.trim().starts_with(SPEC_PREFIX) {
        return None;
    }
    resolve_spec_in(&root(settings)?, spec)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("cc-bundled-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn embeds_the_skill_set_and_extracts_idempotently() {
        assert!(embedded_file_count() > 100, "build.rs embedded {} files", embedded_file_count());
        assert_eq!(digest().len(), 16);
        let base = temp_dir("extract");
        let root = extract_into(&base).unwrap();
        assert!(root.join("pdf").join("SKILL.md").is_file());
        assert!(root.join("docx").join("SKILL.md").is_file());
        assert!(root.join(MARKER).is_file());
        let before = std::fs::metadata(root.join("pdf").join("SKILL.md")).unwrap().modified().unwrap();
        let again = extract_into(&base).unwrap();
        assert_eq!(root, again);
        let after = std::fs::metadata(again.join("pdf").join("SKILL.md")).unwrap().modified().unwrap();
        assert_eq!(before, after, "second call must not rewrite files");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn extraction_prunes_older_builds_and_leftover_temp_dirs() {
        let base = temp_dir("prune");
        std::fs::create_dir_all(base.join("0123456789abcdef")).unwrap();
        std::fs::create_dir_all(base.join("0123456789abcdef.tmp-1")).unwrap();
        std::fs::create_dir_all(base.join("not-a-digest-dir")).unwrap();
        // 실사용 재현(2026-12-03): 이 폴더 바로 옆에 다른 도구가 둔 한글 이름 폴더가 있으면
        // 바이트 길이만 보고 16바이트로 자르던 예전 코드가 글자 중간에서 패닉했다
        // (`가나다라마바사` 는 21바이트, 16바이트 자리는 6번째 글자 중간).
        std::fs::create_dir_all(base.join("가나다라마바사")).unwrap();
        let root = extract_into(&base).unwrap();
        assert!(root.is_dir());
        assert!(!base.join("0123456789abcdef").exists());
        assert!(!base.join("0123456789abcdef.tmp-1").exists());
        assert!(base.join("not-a-digest-dir").exists(), "unrelated folders are left alone");
        assert!(base.join("가나다라마바사").exists(), "multibyte-named folders are left alone, not panicked on");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn spec_resolution_is_confined_to_the_bundled_tree() {
        let base = temp_dir("spec");
        let root = extract_into(&base).unwrap();
        let real = resolve_spec_in(&root, "bundled:pdf/SKILL.md").expect("pdf resolves");
        assert!(real.is_file());
        assert_eq!(to_spec_in(&root, &real).as_deref(), Some("bundled:pdf/SKILL.md"));
        assert!(resolve_spec_in(&root, "bundled:../x/SKILL.md").is_none());
        assert!(resolve_spec_in(&root, "bundled:/etc/passwd").is_none());
        assert!(resolve_spec_in(&root, "bundled:C:/Windows/win.ini").is_none());
        assert!(resolve_spec_in(&root, "bundled:nope/SKILL.md").is_none());
        assert!(resolve_spec_in(&root, "./skills/pdf/SKILL.md").is_none());
        assert!(to_spec_in(&root, Path::new("d:/elsewhere/pdf/SKILL.md")).is_none());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn leftover_temp_folder_of_a_dead_process_for_the_current_build_is_pruned() {
        let base = temp_dir("dead-tmp");
        // 존재하지 않을 법한 아주 큰 pid — 살아 있는 프로세스가 아니다.
        let dead = base.join(format!("{}.tmp-4294967290", data::BUNDLED_DIGEST));
        std::fs::create_dir_all(&dead).unwrap();
        let mine = base.join(format!("{}.tmp-{}", data::BUNDLED_DIGEST, std::process::id()));
        std::fs::create_dir_all(base.join("x")).unwrap();
        extract_into(&base).unwrap();
        assert!(!dead.exists(), "a dead process's temp tree must be removed");
        let _ = mine; // 자기 pid 의 임시 폴더는 extract_into 가 직접 만들고 rename 한다
        let _ = std::fs::remove_dir_all(&base);
    }
}
