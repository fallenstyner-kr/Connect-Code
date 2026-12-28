//! 메모리 스토어 — 원본 `src/engine/memory/` 의 `ProjectMemoryStore`/`SharedMemoryStore`/`WikiStore` 핵심.
//!
//! `brain.rs` 의 `OkfVaultStore`(개념 노트)와 별개의 세 스토어:
//! - `ProjectMemoryStore` — **프로젝트 단위 사실**(키 → 값, 예: "db=postgres", "port=5432").
//!   `.connect-code/memory/project.json`.
//! - `SharedMemoryStore` — **세션 간 공유 메모**(제목 → 본문, 협업·재개용).
//!   `.connect-code/memory/shared.json`.
//! - `WikiStore` — **지식 문서**(제목 → 본문, 버전 증가). `.connect-code/memory/wiki.json`.
//!
//! 원본의 `MemoryRecorder`/`OmcAgentCatalog`/`CcgAdvisor`/`GeneratedSkillStore`/
//! `NotepadStore`/`NotificationStore`/`WorkflowStore`/`RateLimitWaitStore` 는 재구현하지
//! 않는다(세 스토어 핵심만 — JSON 파일, 외부 의존성 없음).

use serde_json::{json, Value};
use std::path::Path;

fn memory_dir(workspace: &Path) -> std::path::PathBuf {
    crate::storage::root(&workspace).join("memory")
}

fn now() -> String {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs().to_string())
        .unwrap_or_default()
}

// ---------------------------------------------------------------- ProjectMemoryStore

/// 프로젝트 사실 — 원본 `ProjectMemoryStore`.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct ProjectMemory {
    #[serde(default)]
    pub facts: Vec<ProjectFact>,
}

#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct ProjectFact {
    pub key: String,
    pub value: String,
    #[serde(default)]
    pub updated: String,
}

impl ProjectMemory {
    pub fn file(workspace: &Path) -> std::path::PathBuf {
        memory_dir(workspace).join("project.json")
    }

    pub fn load(workspace: &Path) -> Self {
        // V-09: 손상된 파일은 `.corrupt-*.bak` 로 보관한 뒤 빈 값으로 시작한다(다음 저장이 원본을 덮어쓰지 않게).
        crate::storage::read_json_or_backup(&Self::file(workspace))
    }

    pub fn new() -> Self {
        ProjectMemory { facts: Vec::new() }
    }

    /// 사실 기록 — 같은 `key` 는 덮어쓴다.
    pub fn set(&mut self, key: &str, value: &str) {
        if let Some(f) = self.facts.iter_mut().find(|f| f.key == key) {
            f.value = value.to_string();
            f.updated = now();
        } else {
            self.facts.push(ProjectFact {
                key: key.to_string(),
                value: value.to_string(),
                updated: now(),
            });
        }
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.facts.iter().find(|f| f.key == key).map(|f| f.value.as_str())
    }

    pub fn all(&self) -> &[ProjectFact] {
        &self.facts
    }

    /// markdown 렌더 — 원본 `ProjectMemoryStore.render`. `- key: value` 줄.
    /// 빈 스토어는 `"- (none)"`.
    pub fn render(&self) -> String {
        if self.facts.is_empty() {
            return "- (none)".to_string();
        }
        self.facts
            .iter()
            .map(|f| crate::p6_stores::bullet(&format!("{}: {}", f.key, f.value)))
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn save(&self, workspace: &Path) {
        let file = "project.json";
        if let Err(e) = crate::storage::save_json_atomic(&memory_dir(workspace).join(file), self) {
            crate::storage::warn_save_failed_once(&format!("memory/{file}"), &e);
        }
    }
}

impl Default for ProjectMemory {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------- SharedMemoryStore

/// 공유 메모 — 원본 `SharedMemoryStore`.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct SharedMemory {
    #[serde(default)]
    pub entries: Vec<SharedEntry>,
}

#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct SharedEntry {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub created: String,
}

impl SharedMemory {
    pub fn load(workspace: &Path) -> Self {
        // V-09: 손상된 파일은 `.corrupt-*.bak` 로 보관한 뒤 빈 값으로 시작한다(다음 저장이 원본을 덮어쓰지 않게).
        crate::storage::read_json_or_backup(&memory_dir(workspace).join("shared.json"))
    }

    pub fn new() -> Self {
        SharedMemory { entries: Vec::new() }
    }

    /// 메모 추가 — id 반환.
    pub fn add(&mut self, title: &str, body: &str) -> String {
        let id = format!("sh-{}", uuid::Uuid::new_v4().simple());
        self.entries.push(SharedEntry {
            id: id.clone(),
            title: title.to_string(),
            body: body.to_string(),
            created: now(),
        });
        id
    }

    pub fn get(&self, id: &str) -> Option<&SharedEntry> {
        self.entries.iter().find(|e| e.id == id)
    }

    /// 제목 키워드 검색 — 원본 공유 메모 조회.
    pub fn find(&self, keyword: &str, limit: usize) -> Vec<&SharedEntry> {
        let k = keyword.to_lowercase();
        self.entries
            .iter()
            .filter(|e| {
                e.title.to_lowercase().contains(&k) || e.body.to_lowercase().contains(&k)
            })
            .take(limit.max(1))
            .collect()
    }

    pub fn all(&self) -> &[SharedEntry] {
        &self.entries
    }

    pub fn save(&self, workspace: &Path) {
        let file = "shared.json";
        if let Err(e) = crate::storage::save_json_atomic(&memory_dir(workspace).join(file), self) {
            crate::storage::warn_save_failed_once(&format!("memory/{file}"), &e);
        }
    }
}

impl Default for SharedMemory {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------- WikiStore

/// 위키 문서 — 원본 `WikiStore`.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct Wiki {
    #[serde(default)]
    pub pages: Vec<WikiPage>,
}

#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct WikiPage {
    pub title: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub updated: String,
}

impl Wiki {
    pub fn load(workspace: &Path) -> Self {
        // V-09: 손상된 파일은 `.corrupt-*.bak` 로 보관한 뒤 빈 값으로 시작한다(다음 저장이 원본을 덮어쓰지 않게).
        crate::storage::read_json_or_backup(&memory_dir(workspace).join("wiki.json"))
    }

    pub fn new() -> Self {
        Wiki { pages: Vec::new() }
    }

    /// 페이지 기록 — 같은 `title` 은 버전 증가(덮어쓰기).
    pub fn put(&mut self, title: &str, body: &str) -> u32 {
        if let Some(p) = self.pages.iter_mut().find(|p| p.title == title) {
            p.body = body.to_string();
            p.version += 1;
            p.updated = now();
            p.version
        } else {
            self.pages.push(WikiPage {
                title: title.to_string(),
                body: body.to_string(),
                version: 1,
                updated: now(),
            });
            1
        }
    }

    pub fn get(&self, title: &str) -> Option<&WikiPage> {
        self.pages.iter().find(|p| p.title == title)
    }

    pub fn all(&self) -> &[WikiPage] {
        &self.pages
    }

    pub fn save(&self, workspace: &Path) {
        let file = "wiki.json";
        if let Err(e) = crate::storage::save_json_atomic(&memory_dir(workspace).join(file), self) {
            crate::storage::warn_save_failed_once(&format!("memory/{file}"), &e);
        }
    }
}

impl Default for Wiki {
    fn default() -> Self {
        Self::new()
    }
}

/// 세 스토어 JSON — 도구/테스트용.
pub fn stores_json(workspace: &Path) -> Value {
    json!({
        "project": ProjectMemory::load(workspace).facts.len(),
        "shared": SharedMemory::load(workspace).entries.len(),
        "wiki": Wiki::load(workspace).pages.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// V-09: 손상된 메모리 파일은 백업된 뒤 빈 값으로 시작한다.
    #[test]
    fn a_corrupt_memory_file_is_backed_up_not_silently_overwritten() {
        let dir = std::env::temp_dir().join(format!("connect-mem-bad-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let file = memory_dir(&dir).join("project.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "{ not json").unwrap();
        assert!(ProjectMemory::load(&dir).all().is_empty());
        let backups = std::fs::read_dir(file.parent().unwrap())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().starts_with("project.json.corrupt-"))
            .count();
        assert_eq!(backups, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn project_memory_set_get_roundtrip() {
        let dir = std::env::temp_dir().join(format!("connect-mem-p-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let mut m = ProjectMemory::new();
        m.set("db", "postgres");
        m.set("port", "5432");
        m.set("db", "mysql"); // 같은 key — 덮어쓰기.
        assert_eq!(m.get("db"), Some("mysql"));
        assert_eq!(m.get("port"), Some("5432"));
        assert_eq!(m.all().len(), 2);
        m.save(&dir);
        let m2 = ProjectMemory::load(&dir);
        assert_eq!(m2.get("db"), Some("mysql"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn shared_memory_add_find() {
        let dir = std::env::temp_dir().join(format!("connect-mem-s-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let mut m = SharedMemory::new();
        let id1 = m.add("결정", "포스트그레SQL 사용");
        let _id2 = m.add("참고", "문서 링크");
        assert!(m.get(&id1).is_some());
        let found = m.find("포스트", 5);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, id1);
        m.save(&dir);
        let m2 = SharedMemory::load(&dir);
        assert_eq!(m2.all().len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wiki_versions_increment() {
        let dir = std::env::temp_dir().join(format!("connect-mem-w-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let mut w = Wiki::new();
        assert_eq!(w.put("아키텍처", "v1"), 1);
        assert_eq!(w.put("아키텍처", "v2"), 2); // 같은 title — 버전 증가.
        assert_eq!(w.put("API", "v1"), 1);
        assert_eq!(w.get("아키텍처").unwrap().version, 2);
        assert_eq!(w.all().len(), 2);
        w.save(&dir);
        let w2 = Wiki::load(&dir);
        assert_eq!(w2.get("아키텍처").unwrap().version, 2);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
