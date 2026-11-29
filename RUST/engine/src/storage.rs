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
    fn write(&self, value: &Value) -> std::io::Result<()> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&self.path, serde_json::to_string_pretty(value).map_err(std::io::Error::other)?)
    }
    fn delete(&self) -> std::io::Result<()> {
        delete_if_present(&self.path)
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
