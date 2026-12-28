//! 앱(편집기 · 탐색기)에서 사용자가 직접 바꾼 파일의 짧은 기록.
//!
//! 셸 명령의 변경 추적은 실행 전후를 견줄 뿐이라 누가 바꿨는지 모른다. 데스크톱이 사용자의 저장 · 생성 ·
//! 이름 변경 · 삭제를 여기에 남기고, 엔진은 그 상태 그대로인 파일을 AI 변경에서 뺀다(49차 BUG-017).
//! 명령이 그 뒤에 다시 바꿨으면 되돌릴 자리는 사용자의 판이므로, 작은 파일은 내용도 보관한다.
//!
//! 이 기록은 작업공간에서 실행이 도는 동안만 쓴다. 실행이 시작하고 끝날 때 내용까지 지우고, 비밀 파일의
//! 내용은 처음부터 담지 않는다.

use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

/// 이 작업공간에서 도는 실행의 표시 — `run-active-<pid>`.
const RUN_MARKER: &str = "run-active-";
/// 기록은 도는 명령(과 중단 복구)에만 쓰인다 — 그보다 오래된 것은 버린다.
const MAX_AGE_MS: u64 = 24 * 60 * 60 * 1000;
const MAX_ENTRIES: usize = 300;
/// 내용을 보관하는 파일 하나의 상한과 전체 상한.
const KEEP_FILE_BYTES: u64 = 2 * 1024 * 1024;
const KEEP_TOTAL_BYTES: u64 = 16 * 1024 * 1024;

/// 저장은 IPC 워커와 삭제 스레드가 함께 부른다.
static WRITING: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct UserChange {
    /// 작업 폴더 기준 `/` 경로. `/` 로 끝나면 폴더(그 아래 전부)다.
    pub path: String,
    pub at_ms: u64,
    /// 사용자의 동작 뒤에 있는가.
    pub exists: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(default)]
    pub size: u64,
    /// 내용을 `user-changes/<sha>.bin` 에 보관했는가.
    #[serde(default)]
    pub kept: bool,
    /// 지문을 재지 않은 큰 파일은 크기와 이 수정 시각으로 견준다.
    #[serde(default)]
    pub mtime_ns: u64,
    /// 비밀 파일(키 · `.env`)이라 내용을 담지 않았는가.
    #[serde(default)]
    pub secret: bool,
}

/// 되돌릴 자리로 쓸 사용자의 판.
#[derive(Debug, PartialEq)]
pub enum Version {
    Absent,
    Content(Vec<u8>),
    /// 보관하기에 컸거나 보관 파일이 없어졌다.
    NotKept(u64),
    /// 비밀 파일이라 내용을 보관하지 않는다.
    Secret,
}

impl UserChange {
    fn is_folder(&self) -> bool {
        self.path.ends_with('/')
    }

    /// `abs` 가 지금도 사용자가 남긴 그대로인가. 옮겨 온 폴더는 내용을 적지 않았으므로, 옮길 때 이미 있던
    /// 파일(만든 시각이 그 전)을 사용자의 것으로 본다.
    pub fn matches(&self, abs: &Path) -> bool {
        if !self.exists {
            return matches!(std::fs::symlink_metadata(abs), Err(e) if e.kind() == std::io::ErrorKind::NotFound);
        }
        if self.is_folder() {
            return std::fs::metadata(abs)
                .is_ok_and(|m| m.is_file() && m.created().map_or(true, |born| millis(born) <= self.at_ms));
        }
        let Ok(meta) = std::fs::metadata(abs) else {
            return false;
        };
        if meta.len() != self.size {
            return false;
        }
        match &self.sha256 {
            Some(sha) => std::fs::read(abs).is_ok_and(|bytes| sha_hex(&bytes) == *sha),
            None => modified_ns(&meta) == self.mtime_ns,
        }
    }

    /// 사용자의 동작이 남긴 판. 옮겨 온 폴더 안 파일의 내용은 적지 않아 `None`.
    pub fn version(&self, workspace: &Path) -> Option<Version> {
        if !self.exists {
            return Some(Version::Absent);
        }
        if self.is_folder() {
            return None;
        }
        if self.secret {
            return Some(Version::Secret);
        }
        let kept = self.sha256.as_deref().filter(|_| self.kept);
        Some(match kept.and_then(|sha| std::fs::read(blob_path(workspace, sha)).ok()) {
            Some(bytes) => Version::Content(bytes),
            None => Version::NotKept(self.size),
        })
    }
}

/// 어느 시각 뒤에 사용자가 바꾼 것들.
#[derive(Debug, Clone, Default)]
pub struct UserChanges(Vec<UserChange>);

impl UserChanges {
    pub fn since(workspace: &Path, at: SystemTime) -> Self {
        let from = millis(at);
        UserChanges(read(workspace).into_iter().filter(|c| c.at_ms >= from).collect())
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// `rel` 에 마지막으로 한 일 — 파일 자체나 그것을 담은 폴더의 기록.
    pub fn latest(&self, rel: &str) -> Option<&UserChange> {
        let rel = key(rel);
        self.0
            .iter()
            .filter(|c| {
                let path = key(&c.path);
                path == rel || (c.is_folder() && rel.starts_with(&path))
            })
            .max_by_key(|c| c.at_ms)
    }
}

/// 저장 · 새 파일.
pub fn record_saved(workspace: &Path, target: &Path) {
    if !run_active(workspace) {
        return;
    }
    if let Some(rel) = relative(workspace, target) {
        let change = file_change(workspace, &rel);
        add(workspace, vec![change]);
    }
}

/// 삭제. 폴더였으면 그 아래 전부가 없어진 것이다.
pub fn record_removed(workspace: &Path, target: &Path, folder: bool) {
    if !run_active(workspace) {
        return;
    }
    if let Some(rel) = relative(workspace, target) {
        add(workspace, vec![gone(rel, folder)]);
    }
}

/// 이름 바꾸기 · 옮기기. 부를 때는 이미 새 이름에 있다.
pub fn record_renamed(workspace: &Path, from: &Path, to: &Path) {
    if !run_active(workspace) {
        return;
    }
    let (Some(old), Some(new)) = (relative(workspace, from), relative(workspace, to)) else {
        return;
    };
    let folder = workspace.join(&new).is_dir();
    let arrived = if folder {
        UserChange { path: format!("{new}/"), exists: true, ..gone(String::new(), false) }
    } else {
        file_change(workspace, &new)
    };
    // 옛 이름을 먼저 — 대소문자만 바꾸면 두 기록의 키가 같아 뒤의 것(지금 있는 파일)이 남아야 한다.
    add(workspace, vec![gone(old, folder), arrived]);
}

fn gone(rel: String, folder: bool) -> UserChange {
    let path = if folder { format!("{rel}/") } else { rel };
    UserChange { path, at_ms: now_ms(), exists: false, sha256: None, size: 0, kept: false, mtime_ns: 0, secret: false }
}

fn file_change(workspace: &Path, rel: &str) -> UserChange {
    let abs = workspace.join(rel);
    let meta = std::fs::metadata(&abs).ok();
    let size = meta.as_ref().map_or(0, |m| m.len());
    let mtime_ns = meta.as_ref().map_or(0, modified_ns);
    // 보관하지 못할 큰 파일은 읽지 않는다 — 이름만 바꿔도 몇 GB 를 읽게 된다.
    let bytes = (size <= KEEP_FILE_BYTES).then(|| std::fs::read(&abs).ok()).flatten();
    let sha256 = bytes.as_deref().map(sha_hex);
    let secret = crate::permissions::is_sensitive_write_target(&serde_json::json!({ "path": rel }), workspace);
    let kept = match (&bytes, &sha256) {
        (Some(bytes), Some(sha)) if !secret => keep(workspace, sha, bytes),
        _ => false,
    };
    UserChange { path: rel.to_string(), at_ms: now_ms(), exists: true, sha256, size, kept, mtime_ns, secret }
}

/// 실행이 시작한다 — 지난 실행의 기록과 내용을 지우고 이 프로세스의 표시를 남긴다.
pub(crate) fn run_started(workspace: &Path) {
    let _guard = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    let dir = crate::storage::root(workspace);
    if !other_run_active(&dir) {
        clear(workspace);
    }
    let _ = std::fs::create_dir_all(&dir);
    if let Err(e) = std::fs::write(dir.join(format!("{RUN_MARKER}{}", std::process::id())), b"") {
        crate::storage::warn_save_failed_once("user change record", &e.to_string());
    }
}

/// 실행이 끝났다. 다른 실행이 없고 되살릴 중단 명령도 없으면 기록과 내용을 지운다.
pub(crate) fn run_ended(workspace: &Path) {
    let _guard = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    let dir = crate::storage::root(workspace);
    let _ = std::fs::remove_file(dir.join(format!("{RUN_MARKER}{}", std::process::id())));
    if !other_run_active(&dir) && !command_pending(&dir) {
        clear(workspace);
    }
}

/// 이 작업공간에서 실행이 돌거나(다른 창 · CLI 포함) 중단된 명령이 복구를 기다리는가.
fn run_active(workspace: &Path) -> bool {
    let dir = crate::storage::root(workspace);
    command_pending(&dir) || run_markers(&dir).any(|(pid, marker)| still_running(pid, &marker))
}

/// 표지를 남긴 실행이 아직 도는가. 강제로 끝난 엔진의 번호를 물려받은 프로세스는 표지보다 나중에 생겼다.
fn still_running(pid: u32, marker: &Path) -> bool {
    #[cfg(windows)]
    let started = crate::process_tree::started_at(pid);
    #[cfg(not(windows))]
    let started: Option<std::time::SystemTime> = None;
    let marked = std::fs::metadata(marker).and_then(|meta| meta.modified()).ok();
    crate::p18_compact::is_os_pid_alive(pid) && !matches!((started, marked), (Some(started), Some(marked)) if started > marked)
}

/// 살아 있는 다른 프로세스의 실행이 있는가. 죽은 프로세스의 표시는 걷는다.
fn other_run_active(dir: &Path) -> bool {
    let mut active = false;
    for (pid, path) in run_markers(dir) {
        if !still_running(pid, &path) {
            let _ = std::fs::remove_file(path);
        } else if pid != std::process::id() {
            active = true;
        }
    }
    active
}

fn run_markers(dir: &Path) -> impl Iterator<Item = (u32, PathBuf)> {
    std::fs::read_dir(dir).into_iter().flatten().flatten().filter_map(|entry| {
        let pid = entry.file_name().to_str()?.strip_prefix(RUN_MARKER)?.parse().ok()?;
        Some((pid, entry.path()))
    })
}

/// 셸 명령의 실행 전 상태가 남아 있는가 (도는 중이거나 복구 전).
fn command_pending(dir: &Path) -> bool {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .any(|entry| entry.file_name().to_string_lossy().starts_with(crate::undo::INFLIGHT_PREFIX))
}

fn clear(workspace: &Path) {
    let _ = std::fs::remove_file(record_path(workspace));
    let _ = std::fs::remove_dir_all(blobs_dir(workspace));
}

fn modified_ns(meta: &std::fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos() as u64)
}

fn keep(workspace: &Path, sha: &str, bytes: &[u8]) -> bool {
    let path = blob_path(workspace, sha);
    if path.is_file() {
        return true;
    }
    path.parent().is_some_and(|dir| std::fs::create_dir_all(dir).is_ok()) && crate::storage::atomic_write(&path, bytes).is_ok()
}

fn add(workspace: &Path, changes: Vec<UserChange>) {
    let _guard = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    let mut list = read(workspace);
    for change in changes {
        let path = key(&change.path);
        list.retain(|c| {
            let other = key(&c.path);
            other != path && !(change.is_folder() && other.starts_with(&path))
        });
        list.push(change);
    }
    prune(&mut list);
    let file = record_path(workspace);
    let _ = std::fs::create_dir_all(crate::storage::root(workspace));
    if let Err(e) = crate::storage::atomic_write(&file, serde_json::to_string(&list).unwrap_or_default().as_bytes()) {
        crate::storage::warn_save_failed_once("user change record", &e.to_string());
    }
    remove_unused_blobs(workspace, &list);
}

/// 새 것부터 남긴다. 보관 상한을 넘는 것은 지문만 남는다.
fn prune(list: &mut Vec<UserChange>) {
    let oldest = now_ms().saturating_sub(MAX_AGE_MS);
    list.retain(|c| c.at_ms >= oldest);
    list.drain(..list.len().saturating_sub(MAX_ENTRIES));
    let mut kept = 0u64;
    for change in list.iter_mut().rev().filter(|c| c.kept) {
        kept += change.size;
        change.kept = kept <= KEEP_TOTAL_BYTES;
    }
}

fn remove_unused_blobs(workspace: &Path, list: &[UserChange]) {
    let Ok(entries) = std::fs::read_dir(blobs_dir(workspace)) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let used = list.iter().any(|c| c.kept && c.sha256.as_deref().is_some_and(|sha| name == format!("{sha}.bin")));
        if !used {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

fn read(workspace: &Path) -> Vec<UserChange> {
    std::fs::read_to_string(record_path(workspace))
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn record_path(workspace: &Path) -> PathBuf {
    crate::storage::root(workspace).join("user-changes.json")
}

fn blobs_dir(workspace: &Path) -> PathBuf {
    crate::storage::root(workspace).join("user-changes")
}

fn blob_path(workspace: &Path, sha: &str) -> PathBuf {
    blobs_dir(workspace).join(format!("{sha}.bin"))
}

/// 작업 폴더 기준 `/` 경로. 없는 파일은 있는 부모를 기준으로 푼다. 폴더 밖이면 `None`.
pub(crate) fn relative(workspace: &Path, target: &Path) -> Option<String> {
    let abs = if target.is_absolute() { target.to_path_buf() } else { workspace.join(target) };
    let mut existing = abs.as_path();
    let mut rest = Vec::new();
    // 링크 항목을 지운 뒤에도 링크 이름으로 남기도록 마지막 마디는 풀지 않는다.
    loop {
        rest.push(existing.file_name()?.to_owned());
        existing = existing.parent()?;
        if existing.exists() {
            break;
        }
    }
    let mut full = std::fs::canonicalize(existing).ok()?;
    full.extend(rest.iter().rev());
    let inside = full.strip_prefix(std::fs::canonicalize(workspace).ok()?).ok()?;
    let parts: Vec<String> = inside
        .components()
        .filter_map(|c| match c {
            Component::Normal(name) => Some(name.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    (!parts.is_empty()).then(|| parts.join("/"))
}

fn key(path: &str) -> String {
    if cfg!(windows) {
        path.to_lowercase()
    } else {
        path.to_string()
    }
}

fn sha_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn millis(at: SystemTime) -> u64 {
    at.duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

pub(crate) fn now_ms() -> u64 {
    millis(SystemTime::now())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ws(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("connect-user-{tag}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        run_started(&dir);
        dir
    }

    fn blobs(dir: &Path) -> usize {
        std::fs::read_dir(blobs_dir(dir)).map_or(0, |d| d.count())
    }

    #[test]
    fn a_save_is_kept_only_while_a_run_is_active_and_leaves_with_it() {
        let dir = ws("active");
        std::fs::write(dir.join("a.txt"), "mine").unwrap();
        record_saved(&dir, &dir.join("a.txt"));
        assert_eq!(blobs(&dir), 1);
        run_ended(&dir);
        assert!(!record_path(&dir).exists() && !blobs_dir(&dir).exists(), "record and contents leave with the run");

        record_saved(&dir, &dir.join("a.txt"));
        record_removed(&dir, &dir.join("gone.txt"), false);
        assert!(!record_path(&dir).exists() && !blobs_dir(&dir).exists(), "nothing is kept without a run");

        run_started(&dir);
        record_saved(&dir, &dir.join("a.txt"));
        run_started(&dir);
        assert!(!record_path(&dir).exists() && !blobs_dir(&dir).exists(), "a new run starts clean");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 엔진이 강제로 끝난 뒤 그 번호를 다른 프로세스가 물려받아도 실행이 도는 것으로 보지 않는다.
    #[cfg(windows)]
    #[test]
    fn a_marker_older_than_its_process_is_not_a_running_engine() {
        let w = ws("reused-pid");
        assert!(run_active(&w));
        let marker = crate::storage::root(&w).join(format!("{RUN_MARKER}{}", std::process::id()));
        let file = std::fs::File::options().write(true).open(&marker).unwrap();
        file.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(86_400 * 30)).unwrap();
        drop(file);
        assert!(!run_active(&w));
        let _ = std::fs::remove_dir_all(&w);
    }

    #[test]
    fn a_secret_file_leaves_no_copy_of_its_content() {
        let dir = ws("secret");
        std::fs::write(dir.join(".env"), "TOKEN=dummy").unwrap();
        record_saved(&dir, &dir.join(".env"));
        std::fs::write(dir.join("sub/server.pem"), "dummy").unwrap();
        record_saved(&dir, &dir.join("sub/server.pem"));
        assert_eq!(blobs(&dir), 0);
        let changes = UserChanges::since(&dir, UNIX_EPOCH);
        let change = changes.latest(".env").unwrap();
        assert!(change.matches(&dir.join(".env")), "still recognised as the user's own");
        assert_eq!(change.version(&dir), Some(Version::Secret));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_latest_user_action_on_a_path_or_its_folder_is_found() {
        let dir = ws("latest");
        let started = SystemTime::now();
        std::fs::write(dir.join("sub/a.txt"), "one").unwrap();
        record_saved(&dir, &dir.join("sub/a.txt"));
        std::fs::write(dir.join("sub/a.txt"), "two").unwrap();
        record_saved(&dir, Path::new("sub/a.txt"));

        let changes = UserChanges::since(&dir, started);
        let change = changes.latest("sub/a.txt").expect("recorded");
        assert!(change.matches(&dir.join("sub/a.txt")));
        assert_eq!(change.version(&dir), Some(Version::Content(b"two".to_vec())));
        std::fs::write(dir.join("sub/a.txt"), "by the command").unwrap();
        assert!(!change.matches(&dir.join("sub/a.txt")));
        assert!(changes.latest("sub/b.txt").is_none());

        std::fs::rename(dir.join("sub"), dir.join("moved")).unwrap();
        record_renamed(&dir, &dir.join("sub"), &dir.join("moved"));
        let changes = UserChanges::since(&dir, started);
        assert!(changes.latest("sub/a.txt").is_some_and(|c| c.matches(&dir.join("sub/a.txt"))), "gone with its folder");
        assert!(changes.latest("moved/a.txt").is_some_and(|c| c.matches(&dir.join("moved/a.txt"))), "moved in by the user");

        assert!(UserChanges::since(&dir, SystemTime::now() + std::time::Duration::from_secs(5)).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_large_file_keeps_only_its_fingerprint_and_the_record_stays_small() {
        let dir = ws("large");
        let big = vec![b'x'; KEEP_FILE_BYTES as usize + 1];
        std::fs::write(dir.join("big.txt"), &big).unwrap();
        record_saved(&dir, &dir.join("big.txt"));
        let changes = UserChanges::since(&dir, UNIX_EPOCH);
        let change = changes.latest("big.txt").unwrap();
        assert!(change.matches(&dir.join("big.txt")));
        assert_eq!(change.version(&dir), Some(Version::NotKept(big.len() as u64)));
        assert_eq!(change.sha256, None, "a file too large to keep is not read");
        std::fs::rename(dir.join("big.txt"), dir.join("moved.txt")).unwrap();
        record_renamed(&dir, &dir.join("big.txt"), &dir.join("moved.txt"));
        let changes = UserChanges::since(&dir, UNIX_EPOCH);
        let change = changes.latest("moved.txt").unwrap();
        assert!(change.sha256.is_none() && change.matches(&dir.join("moved.txt")));
        std::fs::write(dir.join("moved.txt"), vec![b'y'; big.len()]).unwrap();
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
        std::fs::File::options().write(true).open(dir.join("moved.txt")).unwrap().set_modified(later).unwrap();
        assert!(!change.matches(&dir.join("moved.txt")), "same size, written again");

        for n in 0..MAX_ENTRIES + 5 {
            record_removed(&dir, &dir.join(format!("gone{n}.txt")), false);
        }
        assert_eq!(read(&dir).len(), MAX_ENTRIES);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
