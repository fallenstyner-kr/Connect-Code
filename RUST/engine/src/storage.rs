//! 스토리지/IO 어댑터 계층 — 07-PhaseA-체크리스트 §6 "storage 포트 정의 + 기본 구현".
//!
//! 문서 06-계약표 §5 가 열거한 저장 경로(호스트가 엔진을 거치지 않고 직접 읽는 파일) 는
//! 전부 워크스페이스 루트 아래 `.connect-code/<name>.json` 다 (실측: plans·goals·undo·trust·
//! notepad·rate-limit-wait·workflows·skills-generated/index). 그 경로를 **한 곳**에서 내고
//! (아래 `root`/`path` — 그 전엔 45개 모듈이 같은 문자열을 인라인하고 있었다), 형식별로
//! 읽기·쓰기·삭제를 제공한다:
//!
//! | 형식 | 어댑터 | 문서 §5 어디에 적혀 있나 |
//! |---|---|---|
//! | JSON 문서 | `JsonFile` | plans·goals·undo·trust·notepad·workflows·rate-limit-wait·skills-generated/index |
//! | JSONL (한 줄 = 한 항목) | `JsonLines` | memory.md AUTO LOG 섹션 · journal |
//! | 파일 하나 = 키 하나 | `BlobDir` | ContentBlobStore |
//!
//! SQLite(`context_store.rs`) 는 어댑터가 아니라 그 자체가 저장 엔진이라 여기 안 넣는다
//! (그 파일 자기 load/save 가 정본). 기존 스토어 모듈은 자기 load/save 를 그대로 두고
//! **경로만** 이 모듈에서 받는다 — 07-PhaseA §6 의 "구체 타입 직접 호출" 상태를포트로 넓힌 것이다.

use serde_json::Value;
use std::path::{Path, PathBuf};

/// 저장 어댑터 포트 — 읽기·쓰기·삭제 기본 연산 (07-PhaseA §6).
///
/// `read` 는 항목이 없으면 `None` (기존 스토어 동작: 파일 없으면 기본값).
/// `delete` 는 지울 것이 없으면 성공 (기존 `control.rs::clear_stale` 동작 — 제거 대상 없으면 조용히 넘긴다).
pub trait StorageAdapter {
    fn read(&self) -> Option<Value>;
    fn write(&self, value: &Value) -> std::io::Result<()>;
    fn delete(&self) -> std::io::Result<()>;
}

/// 워크스페이스 저장 루트 — 문서 §5 의 파일들이 있는 자리. **단일 지점** (수정 전엔 45개 인라인).
pub fn root(workspace: &Path) -> PathBuf {
    workspace.join(".connect-code")
}

/// 루트 아래 파일 경로 (단일 지점).
pub fn path(workspace: &Path, file: &str) -> PathBuf {
    root(workspace).join(file)
}

/// 이 앱이 작업 폴더에 만드는 상태 파일 — 사용자의 git 에 올라가면 안 되는 것들.
/// 사람이 만들어 함께 쓰는 것(`skills/` · `agents_config.json` · `hooks.json` · `plugins/` 등)은 넣지 않는다.
const GENERATED_STATE: &[&str] = &[
    "*.bak",
    "*.corrupt*",
    "*.lock",
    "*.tmp",
    "artifacts/",
    "blobs/",
    "brain/",
    "context-store.db*",
    "context-windows.json",
    "journal.json",
    "memory/",
    "pending_draft.json",
    "secrets.json",
    "token-calibration.json",
    "todos.json",
    "trust.json",
    "undo*",
    "worktrees/",
    "workers.json",
    "agents.json",
    "goals.json",
    "plans.json",
    "report.json",
];

/// 사람이 만드는 폴더 — 안의 이름이 상태 파일 규칙(`memory/` · `undo*`)과 겹쳐도 git 에서 빼지 않는다.
const USER_CONTENT: &[&str] = &["!/skills/**", "!/plugins/**", "!/commands/**"];

/// `.connect-code` 가 있으면 그 안의 `.gitignore` 에 상태 파일을 적는다. Undo 백업은 사용자 파일의
/// 사본이라 `git add .` 로 커밋될 수 있었다(BUG-019). 사용자가 고친 `.gitignore` 는 건드리지 않는다.
pub fn ignore_generated_state(workspace: &Path) {
    let dir = root(workspace);
    let ignore = dir.join(".gitignore");
    if !dir.is_dir() {
        return;
    }
    let state_only = format!(
        "# Connect Code 가 만드는 상태 파일 (이 파일은 고쳐도 덮어쓰지 않는다)\n.gitignore\n{}\n",
        GENERATED_STATE.join("\n")
    );
    // 앞서 만든 글 그대로면 새 규칙으로 바꾼다.
    if std::fs::read_to_string(&ignore).map_or(ignore.exists(), |now| now != state_only) {
        return;
    }
    let _ = std::fs::write(ignore, format!("{state_only}{}\n", USER_CONTENT.join("\n")));
}

// ================================================================ JSON 문서

/// JSON 문서 어댑터 — `.connect-code/<file>.json`.
#[derive(Debug, Clone)]
pub struct JsonFile {
    path: PathBuf,
}

impl JsonFile {
    /// 워크스페이스 루트 아래 (문서 §5 파일들).
    pub fn new(workspace: &Path, file: &str) -> Self {
        JsonFile { path: path(workspace, file) }
    }
    /// 경로가 이미 정해져 있는 곳 (세션 파일처럼 루트가 워크스페이스가 아닌 경우).
    pub fn at(path: PathBuf) -> Self {
        JsonFile { path }
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl StorageAdapter for JsonFile {
    fn read(&self) -> Option<Value> {
        let raw = std::fs::read_to_string(&self.path).ok()?;
        serde_json::from_str(raw.trim_start_matches('\u{feff}')).ok()
    }
    /// 쓰기 — 기존 스토어 중 가장 엄격한 쪽(session.rs) 에 맞춘다: 디렉터리 생성·
    /// 직렬화 실패를 조용히 삼키지 않고 전파한다 (데이터 손실을 막는 자리).
    ///
    /// DL-04/DL-08(코드감사 2026-12-01): `std::fs::write` 는 대상 파일을 먼저 0바이트로
    /// 자른 뒤 쓴다 — 그 찰나에 다른 프로세스(백신·인덱서·동시 실행 중인 CLI)가 같은
    /// 파일을 읽으면 빈 내용을 본다. 같은 디렉터리에 임시 파일로 먼저 쓰고 `rename` 으로
    /// 바꿔 치운다(Windows 에서도 대상이 있으면 교체한다) — 어느 시점에 봐도 이전 내용
    /// 아니면 새 내용이지, 빈 파일은 없다.
    fn write(&self, value: &Value) -> std::io::Result<()> {
        atomic_write(&self.path, serde_json::to_string_pretty(value).map_err(std::io::Error::other)?.as_bytes())
    }
    fn delete(&self) -> std::io::Result<()> {
        delete_if_present(&self.path)
    }
}

/// SEC-H03: 시크릿·OAuth 토큰 등 민감 파일용 원자적 쓰기(Unix 0600 강제).
pub fn atomic_write_secret(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        if !dir.as_os_str().is_empty() {
            std::fs::create_dir_all(dir)?;
        }
    }
    static SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let tmp_name = format!(
        "{}.sec-tmp-{}-{seq}",
        path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        std::process::id()
    );
    let tmp_path = path.with_file_name(tmp_name);
    let _ = std::fs::remove_file(&tmp_path);
    let write_result = (|| -> std::io::Result<()> {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp_path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
        use std::io::Write;
        f.write_all(bytes)?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(e) = write_result {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(e);
    }
    let mut last_err = None;
    for attempt in 0..5 {
        match std::fs::rename(&tmp_path, path) {
            Ok(()) => return Ok(()),
            Err(e) => {
                last_err = Some(e);
                std::thread::sleep(std::time::Duration::from_millis(10 * (attempt + 1)));
            }
        }
    }
    let _ = std::fs::remove_file(&tmp_path);
    Err(last_err.unwrap_or_else(|| std::io::Error::other("atomic_write_secret rename failed")))
}

/// DL-04/DL-08(코드감사 2026-12-01): 같은 디렉터리에 `.tmp-<pid>-<seq>` 로 먼저 쓰고
/// `rename` 으로 원자적으로 바꿔 치운다 — 쓰는 도중 죽거나 다른 프로세스가 동시에 읽어도
/// 0바이트/반쪽 내용을 볼 수 없다.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        if !dir.as_os_str().is_empty() {
            std::fs::create_dir_all(dir)?;
        }
    }
    static SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let tmp_name = format!(
        "{}.tmp-{}-{seq}",
        path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        std::process::id()
    );
    let tmp_path = path.with_file_name(tmp_name);
    let write_result = (|| -> std::io::Result<()> {
        let mut f = std::fs::File::create(&tmp_path)?;
        use std::io::Write;
        f.write_all(bytes)?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(e) = write_result {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(e);
    }
    // Windows 에서도 대상이 이미 있으면 `rename` 이 바꿔 치운다. 공유 잠금 등으로 잠깐
    // 실패할 수 있어 몇 번 재시도한다 — 끝까지 실패하면 임시 파일을 지우고 그대로 전파한다
    // (여기서 비원자적 `fs::write` 로 되돌아가면 이 함수를 만든 이유가 없어진다).
    let mut last_err = None;
    for attempt in 0..5 {
        match std::fs::rename(&tmp_path, path) {
            Ok(()) => return Ok(()),
            Err(e) => {
                last_err = Some(e);
                if attempt < 4 {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
            }
        }
    }
    let _ = std::fs::remove_file(&tmp_path);
    Err(last_err.unwrap_or_else(|| std::io::Error::other("atomic_write: rename failed")))
}

/// plan/11 N-2·N-7: 상태 파일(JSON)을 읽는다. 파일이 없으면 기본값, **있는데 읽을 수 없으면 옆에
/// `<이름>.corrupt-<초>.bak` 로 보관한 뒤** 기본값을 돌려준다 — 예전에는 조용히 빈 값으로 시작해 다음
/// 저장이 손상된 원본을 덮어썼다. 같은 내용의 백업이 이미 있으면 새로 만들지 않는다.
pub fn read_json_or_backup<T: serde::de::DeserializeOwned + Default>(path: &Path) -> T {
    let raw = match std::fs::read(path) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(_) => return T::default(),
    };
    let text = raw.trim_start_matches('\u{feff}');
    if text.trim().is_empty() {
        return T::default();
    }
    match serde_json::from_str::<T>(text) {
        Ok(v) => v,
        Err(_) => {
            back_up_unreadable(path, &raw);
            T::default()
        }
    }
}

fn back_up_unreadable(path: &Path, raw: &str) {
    let Some(dir) = path.parent() else { return };
    let stem = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let prefix = format!("{stem}.corrupt-");
    if let Ok(entries) = std::fs::read_dir(dir) {
        let dup = entries.flatten().map(|e| e.path()).any(|p| {
            p.file_name().is_some_and(|n| {
                let n = n.to_string_lossy();
                n.starts_with(&prefix) && n.ends_with(".bak")
            }) && std::fs::read_to_string(&p).is_ok_and(|old| old == raw)
        });
        if dup {
            return;
        }
    }
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let bak = dir.join(format!("{prefix}{ts}.bak"));
    if std::fs::write(&bak, raw).is_ok() {
        eprintln!("[storage] unreadable state file {} was kept as {}", path.display(), bak.display());
    }
}

/// plan/11 N-2: 직렬화 후 원자적으로 쓴다. 실패 사유를 문자열로 돌려준다(경로 포함, 내용은 넣지 않는다).
pub fn save_json_atomic<T: serde::Serialize + ?Sized>(path: &Path, value: &T) -> Result<(), String> {
    let raw = serde_json::to_string_pretty(value).map_err(|e| format!("serialize {}: {e}", path.display()))?;
    atomic_write(path, raw.as_bytes()).map_err(|e| format!("write {}: {e}", path.display()))
}

/// 저장 실패를 프로세스당 파일 하나에 한 번만 stderr 로 알린다 (이벤트마다 쓰는 저장소가 로그를 도배하지 않게).
pub fn warn_save_failed_once(what: &str, err: &str) {
    static SEEN: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> =
        std::sync::OnceLock::new();
    let set = SEEN.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()));
    let first = set.lock().map(|mut s| s.insert(what.to_string())).unwrap_or(true);
    if first {
        eprintln!("[warn] could not save {what}: {err}");
    }
}

// ================================================================ JSONL

/// JSONL 어댑터 — 한 줄 = 한 항목 (memory.md AUTO LOG · journal 형식).
#[derive(Debug, Clone)]
pub struct JsonLines {
    path: PathBuf,
}

impl JsonLines {
    pub fn new(workspace: &Path, file: &str) -> Self {
        JsonLines { path: path(workspace, file) }
    }
    /// 경로가 이미 정해져 있는 곳.
    pub fn at(path: PathBuf) -> Self {
        JsonLines { path }
    }
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 항목 추가 — 기존 `MemoryRecorder::append` 와 같이 한 줄 append.
    pub fn append(&self, value: &Value) -> std::io::Result<()> {
        use std::io::Write;
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        writeln!(f, "{}", serde_json::to_string(value).unwrap_or_default())
    }
}

impl StorageAdapter for JsonLines {
    /// 전체 항목 (줄별 파싱).
    fn read(&self) -> Option<Value> {
        let raw = std::fs::read_to_string(&self.path).ok()?;
        let items: Vec<Value> = raw
            .lines()
            .filter(|l| !l.trim().is_empty())
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect();
        Some(Value::Array(items))
    }
    /// 전체를 한 번에 — 기존 줄을 덮어쓴다 (추가가 아니라면 `append` 를 쓴다).
    fn write(&self, value: &Value) -> std::io::Result<()> {
        let Some(items) = value.as_array() else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "JsonLines::write 는 항목 배열을 받는다",
            ));
        };
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut body = String::new();
        for item in items {
            body.push_str(&serde_json::to_string(item).unwrap_or_default());
            body.push('\n');
        }
        std::fs::write(&self.path, body)
    }
    fn delete(&self) -> std::io::Result<()> {
        delete_if_present(&self.path)
    }
}

// ================================================================ blob 디렉터리

/// 파일 하나 = 키 하나 어댑터 — 원본 `ContentBlobStore` 형식.
/// 키가 경로 조각이라 포트(`read()`) 가 아니라 키를 받는다 — 트레이트로 억지로 맞추지 않는다.
#[derive(Debug, Clone)]
pub struct BlobDir {
    dir: PathBuf,
}

impl BlobDir {
    pub fn new(workspace: &Path, dir_name: &str) -> Self {
        BlobDir { dir: root(workspace).join(dir_name) }
    }
    pub fn path(&self) -> &Path {
        &self.dir
    }
    fn blob_path(&self, key: &str) -> PathBuf {
        self.dir.join(key)
    }

    pub fn read(&self, key: &str) -> Option<Vec<u8>> {
        std::fs::read(self.blob_path(key)).ok()
    }
    pub fn write(&self, key: &str, bytes: &[u8]) -> std::io::Result<()> {
        let _ = std::fs::create_dir_all(&self.dir);
        std::fs::write(self.blob_path(key), bytes)
    }
    pub fn delete(&self, key: &str) -> std::io::Result<()> {
        delete_if_present(&self.blob_path(key))
    }
    pub fn list(&self) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        entries
            .flatten()
            .filter_map(|e| e.file_name().to_str().map(String::from))
            .collect()
    }
}

// ================================================================ 공통

/// 지울 것이 없으면 성공 — 기존 `clear_stale` 규약 (제거 대상 없으면 조용히 넘긴다).
fn delete_if_present(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tmp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("connect-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("tmpdir");
        dir
    }

    #[test]
    fn the_ignore_file_keeps_user_content_and_only_upgrades_what_the_app_wrote() {
        let ws = tmp("ignore-rules");
        std::fs::create_dir_all(root(&ws)).unwrap();
        let ignore = root(&ws).join(".gitignore");
        ignore_generated_state(&ws);
        let written = std::fs::read_to_string(&ignore).unwrap();
        // 뒤의 규칙이 이긴다 — 사용자 폴더의 예외는 상태 규칙보다 뒤에 있어야 한다.
        assert!(written.find("memory/").unwrap() < written.find("!/skills/**").unwrap(), "{written}");

        let earlier = written.split("!/skills/**").next().unwrap();
        std::fs::write(&ignore, earlier).unwrap();
        ignore_generated_state(&ws);
        assert_eq!(std::fs::read_to_string(&ignore).unwrap(), written);

        std::fs::write(&ignore, "mine\n").unwrap();
        ignore_generated_state(&ws);
        assert_eq!(std::fs::read_to_string(&ignore).unwrap(), "mine\n");
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn root_is_the_single_place_the_measured_files_live() {
        let ws = Path::new("C:/ws");
        assert_eq!(root(&ws), PathBuf::from("C:/ws/.connect-code"));
        // 문서 §5 가 열거한 파일들 — 전부 이 한 곳에서 나온다.
        for f in [
            "plans.json",
            "goals.json",
            "undo.json",
            "trust.json",
            "notepad.json",
            "workflows.json",
            "rate-limit-wait.json",
        ] {
            assert_eq!(path(&ws, f), PathBuf::from("C:/ws/.connect-code").join(f), "{f}");
        }
    }

    #[test]
    fn json_file_read_write_delete_roundtrip() {
        let ws = tmp("adapter-json");
        let a = JsonFile::new(&ws, "plans.json");
        assert_eq!(a.read(), None, "없는 파일은 None (기존 스토어 동작)");
        a.write(&json!({ "items": [1, 2] })).expect("write");
        assert_eq!(a.read(), Some(json!({ "items": [1, 2] })));
        assert!(a.path().is_file());
        a.delete().expect("delete");
        assert_eq!(a.read(), None);
        // 지울 것이 없어도 성공 (clear_stale 규약).
        a.delete().expect("없는 삭제도 성공");
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn json_lines_append_then_read() {
        let ws = tmp("adapter-jsonl");
        let a = JsonLines::new(&ws, "journal.jsonl");
        a.append(&json!({ "kind": "a" })).expect("append");
        a.append(&json!({ "kind": "b" })).expect("append");
        assert_eq!(a.read(), Some(json!([{ "kind": "a" }, { "kind": "b" }])));
        // 전체 덮어쓰기.
        a.write(&json!([{ "kind": "c" }])).expect("write");
        assert_eq!(a.read(), Some(json!([{ "kind": "c" }])));
        a.delete().expect("delete");
        assert_eq!(a.read(), None);
        let _ = std::fs::remove_dir_all(&ws);
    }

    /// plan/11 N-2·N-7: 읽을 수 없는 상태 파일은 백업되고(같은 내용은 한 번만), 없는 파일은 기본값이다.
    #[test]
    fn read_json_or_backup_keeps_unreadable_files_once() {
        let ws = tmp("json-backup");
        let path = ws.join("state.json");
        assert!(read_json_or_backup::<Vec<u32>>(&path).is_empty(), "없으면 기본값 — 백업 없음");
        std::fs::write(&path, "[1, 2").unwrap();
        assert!(read_json_or_backup::<Vec<u32>>(&path).is_empty());
        assert!(read_json_or_backup::<Vec<u32>>(&path).is_empty());
        let baks = std::fs::read_dir(&ws)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains("state.json.corrupt-"))
            .count();
        assert_eq!(baks, 1, "같은 내용의 백업은 한 번만");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "[1, 2", "원본은 건드리지 않는다");
        save_json_atomic(&path, &vec![7u32]).unwrap();
        assert_eq!(read_json_or_backup::<Vec<u32>>(&path), vec![7]);
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn blob_dir_one_file_per_key() {
        let ws = tmp("adapter-blob");
        let a = BlobDir::new(&ws, "blobs");
        assert!(a.list().is_empty());
        a.write("deadbeef", b"payload").expect("write");
        assert_eq!(a.read("deadbeef"), Some(b"payload".to_vec()));
        assert_eq!(a.list(), vec!["deadbeef".to_string()]);
        a.delete("deadbeef").expect("delete");
        assert_eq!(a.read("deadbeef"), None);
        assert!(a.list().is_empty());
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn adapters_and_the_existing_stores_share_one_file() {
        // 어댑터가 "단일 지점" 이어야 함의 시험: 기존 스토어가 쓴 파일을 어댑터가 읽는다 (그 반대).
        let ws = tmp("adapter-share");
        let a = JsonFile::new(&ws, "trust.json");
        a.write(&json!({ "entries": [] })).expect("write");
        // 기존 스토어 (trust.rs) 는 `.connect-code/trust.json` 을 인라인한다 (실측) —
        // 어댑터가 내는 경로가 그 자리와 같아야 한다 (root 가 옮겨지면 이 라인이 걸린다).
        assert_eq!(a.path(), ws.join(".connect-code").join("trust.json"));
        assert!(a.path().is_file(), "어댑터가 쓴 파일을 같은 경로에서 읽을 수 있어야 한다");
        assert_eq!(a.read(), Some(json!({ "entries": [] })));
        let _ = std::fs::remove_dir_all(&ws);
    }
}
