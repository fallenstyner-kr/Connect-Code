//! P6 스토어 — 원본 `src/engine/runtime` 의 `MemoryRecorder`/`NotepadStore`/`NotificationStore`/`RateLimitWaitStore`/`WorkflowStore`/`GeneratedSkillStore` 핵심.
//!
//! - `MemoryRecorder` — `memory.md` 에 실행 기록(AUTO LOG 섹션, 일별).
//! - `NotepadStore` — 3티어(priority/working/manual) 메모, markdown 렌더.
//! - `NotificationStore` — 라이프사이클 이벤트 append-only 로그(`LOG/notifications.log`).
//! - `RateLimitWaitStore` — 긴 rate-limit 대기 상태(waitingUntil, isReady/clear).
//! - `WorkflowStore` — 워크플로 기록(kind·status·stage, 세션별).
//! - `GeneratedSkillStore` — 생성 스킬 후보(draft/promoted/disabled) + 비밀 차단.
//!
//! 원본의 파일락·중앙 데이터 폴더·외부 채널(Telegram 등)은 재구현하지 않는다.

use serde_json::{json, Value};
use std::path::Path;

// ---------------------------------------------------------------- MemoryRecorder

/// 메모리 기록 — 원본 `MemoryRecord`(핵심 필드만).
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct MemoryRecord {
    pub run_id: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub prompt_preview: String,
    #[serde(default)]
    pub stop_reason: String,
    #[serde(default)]
    pub iterations: u32,
    #[serde(default)]
    pub result_preview: String,
    #[serde(default)]
    pub started_at: String,
}

/// 메모리 기록기 — 원본 `MemoryRecorder`. `memory.md` 의 AUTO LOG 섹션에 쓴다.
pub struct MemoryRecorder {
    path: std::path::PathBuf,
}

const AUTO_BEGIN: &str = "<!-- BEGIN AUTO LOG -->";
const AUTO_END: &str = "<!-- END AUTO LOG -->";

impl MemoryRecorder {
    pub fn open(workspace: &Path) -> Self {
        MemoryRecorder {
            // V-14: 작업 폴더가 아니라 사용자 폴더(`storage::root`)에 둔다(AGENTS.md §8.3).
            path: crate::storage::path(workspace, "memory.md"),
        }
    }

    /// 기록 추가 — AUTO LOG 섹션에 JSONL 한 줄.
    pub fn append(&self, rec: &MemoryRecord) -> std::io::Result<()> {
        let existing = std::fs::read_to_string(&self.path).unwrap_or_default();
        let line = serde_json::to_string(rec).unwrap_or_else(|_| String::new());
        let content = if let Some(start) = existing.find(AUTO_BEGIN) {
            if let Some(end_rel) = existing[start..].find(AUTO_END) {
                let end = start + end_rel;
                let before = &existing[..start + AUTO_BEGIN.len()];
                let middle = &existing[start + AUTO_BEGIN.len()..end];
                let after = &existing[end..];
                format!("{before}{middle}{line}\n{after}")
            } else {
                format!("{existing}\n{line}\n{AUTO_END}\n")
            }
        } else {
            format!("# Memory\n\n{AUTO_BEGIN}\n{line}\n{AUTO_END}\n")
        };
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&self.path, content)
    }

    /// 기록 목록 — AUTO LOG 섹션의 JSONL.
    pub fn records(&self) -> Vec<MemoryRecord> {
        let existing = match std::fs::read_to_string(&self.path) {
            Ok(e) => e,
            Err(_) => return Vec::new(),
        };
        let start = match existing.find(AUTO_BEGIN) {
            Some(s) => s + AUTO_BEGIN.len(),
            None => return Vec::new(),
        };
        let end = existing[start..]
            .find(AUTO_END)
            .map(|e| start + e)
            .unwrap_or(existing.len());
        existing[start..end]
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect()
    }
}

// ---------------------------------------------------------------- NotepadStore

/// 메모 티어 — 원본 `NotepadTier`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum NotepadTier {
    Priority,
    Working,
    Manual,
}

/// 티어마다 보관하는 메모 수.
pub const TIER_CAP: usize = 50;

impl NotepadTier {
    /// 모델에 싣는 순서.
    pub const ALL: [NotepadTier; 3] = [NotepadTier::Priority, NotepadTier::Working, NotepadTier::Manual];

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|tier| tier.as_str() == name)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            NotepadTier::Priority => "priority",
            NotepadTier::Working => "working",
            NotepadTier::Manual => "manual",
        }
    }
}

/// 메모 항목.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct NotepadEntry {
    pub text: String,
    #[serde(default)]
    pub ts: String,
}

/// 메모 저장소 — 원본 `NotepadStore`. `.connect-code/notepad.json`.
#[derive(Debug, Clone, Default, serde::Deserialize, serde::Serialize)]
pub struct NotepadStore {
    #[serde(default)]
    pub priority: Vec<NotepadEntry>,
    #[serde(default)]
    pub working: Vec<NotepadEntry>,
    #[serde(default)]
    pub manual: Vec<NotepadEntry>,
}

/// 메모 한 개를 목록 한 줄로. 여러 줄이면 들여 쓰고 빈 줄은 뺀다 — 시스템 메시지의 구획은 빈 줄로 나뉜다
/// (`agent::system_prompt_delta`).
pub fn bullet(text: &str) -> String {
    let lines: Vec<&str> = text.lines().map(str::trim_end).filter(|line| !line.is_empty()).collect();
    format!("- {}", lines.join("\n  "))
}

impl NotepadStore {
    pub fn file(workspace: &Path) -> std::path::PathBuf {
        crate::storage::path(workspace, "notepad.json")
    }

    pub fn load(workspace: &Path) -> Self {
        crate::storage::read_json_or_backup(&Self::file(workspace))
    }

    pub fn tier(&self, tier: NotepadTier) -> &[NotepadEntry] {
        match tier {
            NotepadTier::Priority => &self.priority,
            NotepadTier::Working => &self.working,
            NotepadTier::Manual => &self.manual,
        }
    }

    pub fn tier_mut(&mut self, tier: NotepadTier) -> &mut Vec<NotepadEntry> {
        match tier {
            NotepadTier::Priority => &mut self.priority,
            NotepadTier::Working => &mut self.working,
            NotepadTier::Manual => &mut self.manual,
        }
    }

    pub fn save(&self, workspace: &Path) -> std::io::Result<()> {
        crate::storage::save_json_atomic(&Self::file(workspace), self)
            .map_err(std::io::Error::other)
    }

    /// 티어에 항목 추가 — `TIER_CAP` 초과면 오래된 것 제거.
    pub fn add(&mut self, tier: NotepadTier, text: &str) {
        let v = self.tier_mut(tier);
        v.push(NotepadEntry {
            text: text.to_string(),
            ts: now(),
        });
        if v.len() > TIER_CAP {
            let remove = v.len() - TIER_CAP;
            v.drain(0..remove);
        }
    }

    /// markdown 렌더 — 원본 `renderNotepad`(priority→working→manual). 빈 티어는 싣지 않는다.
    pub fn render(&self) -> String {
        NotepadTier::ALL
            .into_iter()
            .filter(|tier| !self.tier(*tier).is_empty())
            .map(|tier| {
                let notes = self.tier(tier).iter().map(|e| bullet(&e.text)).collect::<Vec<_>>().join("\n");
                format!("## Notepad ({})\n{notes}", tier.as_str())
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    /// 통계 — 티어별 개수.
    pub fn stats(&self) -> (usize, usize, usize) {
        (self.priority.len(), self.working.len(), self.manual.len())
    }
}

// ---------------------------------------------------------------- NotificationStore

/// 알림 이벤트 — 원본 `NOTIFICATION_EVENTS`.
pub const NOTIFICATION_EVENTS: [&str; 5] = [
    "session-end",
    "workflow-complete",
    "permission-blocked",
    "rate-limit-wait",
    "background-task-complete",
];

/// 알림 항목 — 원본 `NotificationEntry`.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct NotificationEntry {
    pub ts: String,
    pub event: String,
    pub message: String,
    #[serde(default)]
    pub tags: Vec<String>,
}

/// 알림 저장소 — 원본 `NotificationStore`. `LOG/notifications.log`(append-only).
pub struct NotificationStore {
    path: std::path::PathBuf,
}

impl NotificationStore {
    pub fn open(workspace: &Path) -> Self {
        NotificationStore {
            path: crate::exec_log::resolve_logs_dir(workspace).join("notifications.log"),
        }
    }

    /// 이벤트 기록.
    pub fn record(&self, event: &str, message: &str, tags: &[String]) -> NotificationEntry {
        let entry = NotificationEntry {
            ts: now(),
            event: event.to_string(),
            message: message.to_string(),
            tags: tags.to_vec(),
        };
        if let Some(parent) = self.path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(raw) = serde_json::to_string(&entry) {
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.path)
            {
                let _ = f.write_all(raw.as_bytes());
                let _ = f.write_all(b"\n");
            }
        }
        entry
    }

    /// 기록 읽기 — `limit` 이면 마지막 N개.
    pub fn read(&self, limit: Option<usize>) -> Vec<NotificationEntry> {
        let raw = match std::fs::read_to_string(&self.path) {
            Ok(r) => r,
            Err(_) => return Vec::new(),
        };
        let entries: Vec<NotificationEntry> = raw
            .lines()
            .filter(|l| !l.trim().is_empty())
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect();
        match limit {
            Some(n) if n > 0 => entries
                .iter()
                .rev()
                .take(n)
                .rev()
                .cloned()
                .collect(),
            _ => entries,
        }
    }

    pub fn clear(&self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

// ---------------------------------------------------------------- RateLimitWaitStore

/// rate-limit 대기 상태 — 원본 `RateLimitWaitState`.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct RateLimitWaitState {
    pub waiting_until: String, // epoch ms
    pub reason: String,
}

/// rate-limit 대기 저장소 — 원본 `RateLimitWaitStore`. `.connect-code/rate-limit-wait.json`.
pub struct RateLimitWaitStore {
    path: std::path::PathBuf,
}

impl RateLimitWaitStore {
    pub fn open(workspace: &Path) -> Self {
        RateLimitWaitStore {
            path: crate::storage::path(workspace, "rate-limit-wait.json"),
        }
    }

    pub fn get(&self) -> Option<RateLimitWaitState> {
        std::fs::read_to_string(&self.path)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
    }

    /// 대기 기록 — `wait_ms` 후 준비.
    pub fn record(&self, wait_ms: u64, reason: &str) -> RateLimitWaitState {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let state = RateLimitWaitState {
            waiting_until: (now_ms + wait_ms).to_string(),
            reason: reason.to_string(),
        };
        let _ = crate::storage::atomic_write(
            &self.path,
            serde_json::to_string(&state).unwrap_or_default().as_bytes(),
        );
        state
    }

    /// 준비 여부 — 대기 없거나 대기 창 경과.
    pub fn is_ready(&self) -> bool {
        match self.get() {
            None => true,
            Some(s) => {
                let now_ms = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0);
                now_ms >= s.waiting_until.parse::<u64>().unwrap_or(0)
            }
        }
    }

    pub fn clear(&self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

// ---------------------------------------------------------------- WorkflowStore

/// 워크플로 종류 — 원본 `WorkflowKind`(핵심).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WorkflowKind {
    Autopilot,
    Ralph,
    Team,
    Ultrawork,
}

/// 워크플로 상태 — 원본 `WorkflowStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WorkflowStatus {
    Active,
    Paused,
    Completed,
    Failed,
    Cancelled,
}

/// 워크플로 기록 — 원본 `WorkflowRecord`(핵심).
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct WorkflowRecord {
    pub id: String,
    pub session_id: String,
    pub kind: WorkflowKind,
    pub status: WorkflowStatus,
    pub objective: String,
    #[serde(default)]
    pub stages: Vec<String>,
    #[serde(default)]
    pub created: String,
}

/// 워크플로 저장소 — 원본 `WorkflowStore`. `.connect-code/workflows.json`.
#[derive(Debug, Clone, Default, serde::Deserialize, serde::Serialize)]
pub struct WorkflowStore {
    #[serde(default)]
    pub records: Vec<WorkflowRecord>,
}

impl WorkflowStore {
    pub fn load(workspace: &Path) -> Self {
        crate::storage::read_json_or_backup(&crate::storage::path(workspace, "workflows.json"))
    }

    pub fn save(&self, workspace: &Path) -> std::io::Result<()> {
        crate::storage::save_json_atomic(&crate::storage::root(workspace).join("workflows.json"), self)
            .map_err(std::io::Error::other)
    }

    /// 새 워크플로 — `kind` + `objective`.
    pub fn create(
        &mut self,
        session_id: &str,
        kind: WorkflowKind,
        objective: &str,
        stages: &[&str],
    ) -> WorkflowRecord {
        let rec = WorkflowRecord {
            id: uuid::Uuid::new_v4().simple().to_string(),
            session_id: session_id.to_string(),
            kind,
            status: WorkflowStatus::Active,
            objective: objective.to_string(),
            stages: stages.iter().map(|s| s.to_string()).collect(),
            created: now(),
        };
        self.records.push(rec.clone());
        rec
    }

    /// 세션의 active 워크플로.
    pub fn active(&self, session_id: &str) -> Vec<&WorkflowRecord> {
        self.records
            .iter()
            .filter(|r| r.session_id == session_id && r.status == WorkflowStatus::Active)
            .collect()
    }

    /// 상태 전이.
    pub fn set_status(&mut self, id: &str, status: WorkflowStatus) {
        if let Some(r) = self.records.iter_mut().find(|r| r.id == id) {
            r.status = status;
        }
    }
}

// ---------------------------------------------------------------- GeneratedSkillStore

/// 생성 스킬 상태 — 원본 `GeneratedSkillStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GeneratedSkillStatus {
    Draft,
    Promoted,
    Disabled,
}

impl GeneratedSkillStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            GeneratedSkillStatus::Draft => "draft",
            GeneratedSkillStatus::Promoted => "promoted",
            GeneratedSkillStatus::Disabled => "disabled",
        }
    }
}

/// 생성 스킬 항목 — 원본 `GeneratedSkillEntry`.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct GeneratedSkillEntry {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub status: GeneratedSkillStatus,
    #[serde(default)]
    pub generated: String,
}

/// 생성 스킬 저장소 — 원본 `GeneratedSkillStore`. `.connect-code/skills-generated/index.json`.
#[derive(Debug, Clone, Default, serde::Deserialize, serde::Serialize)]
pub struct GeneratedSkillStore {
    #[serde(default)]
    pub entries: Vec<GeneratedSkillEntry>,
}

impl GeneratedSkillStore {
    pub fn load(workspace: &Path) -> Self {
        crate::storage::read_json_or_backup(
            &crate::storage::root(workspace).join("skills-generated").join("index.json"),
        )
    }

    pub fn save(&self, workspace: &Path) -> std::io::Result<()> {
        let dir = crate::storage::root(workspace).join("skills-generated");
        let res = crate::storage::save_json_atomic(&dir.join("index.json"), self)
            .map_err(std::io::Error::other);
        if res.is_ok() {
            crate::tools::invalidate_skill_index_cache();
        }
        res
    }

    /// 후보 추가 — `looks_like_secret` 이면 거부(비밀 차단). 빈 정제 이름 거부 · 중복 이름은 최신 항목으로 갱신(P1-12).
    pub fn add(&mut self, name: &str, description: &str, body: &str) -> Result<(), String> {
        if looks_like_secret(body) || looks_like_secret(description) {
            return Err("candidate contains a secret".into());
        }
        let clean = sanitize_name(name);
        if clean.is_empty() {
            return Err("skill name is empty after sanitization".into());
        }
        if let Some(existing) = self.entries.iter_mut().find(|e| e.name == clean) {
            existing.description = description.to_string();
            existing.status = GeneratedSkillStatus::Draft;
            existing.generated = now();
        } else {
            self.entries.push(GeneratedSkillEntry {
                name: clean,
                description: description.to_string(),
                status: GeneratedSkillStatus::Draft,
                generated: now(),
            });
        }
        Ok(())
    }

    /// 승격 — `promoted`.
    pub fn promote(&mut self, name: &str) -> bool {
        self.set_status(name, GeneratedSkillStatus::Promoted)
    }

    /// 상태 변경 — 원본 `setStatus` (promote/disable 둘 다 이 하나). 정제된 이름으로도 찾는다(P1-12).
    pub fn set_status(&mut self, name: &str, status: GeneratedSkillStatus) -> bool {
        let target = sanitize_name(name);
        if target.is_empty() {
            return false;
        }
        if let Some(e) = self.entries.iter_mut().find(|e| e.name == target) {
            e.status = status;
            true
        } else {
            false
        }
    }

    /// runtime 에 올라가는 스킬 — `promoted` 만.
    pub fn promoted(&self) -> Vec<&GeneratedSkillEntry> {
        self.entries
            .iter()
            .filter(|e| e.status == GeneratedSkillStatus::Promoted)
            .collect()
    }
}

/// 비밀 탐지 — 원본 `looksLikeSecret`.
pub fn looks_like_secret(text: &str) -> bool {
    let t = text.to_lowercase();
    t.contains("sk-") && t.len() > 12
        || t.contains("ghp_")
        || (t.contains("api_key") || t.contains("api-key") || t.contains("apikey"))
            && (t.contains(":") || t.contains("="))
        || t.contains("password") && (t.contains(":") || t.contains("="))
        || t.contains("-----begin") && t.contains("private key-----")
}

/// 이름 정제 — 원본 `sanitizeName`(유니코드 글자·숫자만, `-` 구분, 60자).
pub fn sanitize_name(name: &str) -> String {
    let mut out = String::new();
    let mut prev_sep = true;
    for c in name.to_lowercase().chars() {
        if c.is_alphanumeric() {
            out.push(c);
            prev_sep = false;
        } else if !prev_sep {
            out.push('-');
            prev_sep = true;
        }
    }
    out.trim_matches('-').chars().take(60).collect()
}

fn now() -> String {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs().to_string())
        .unwrap_or_default()
}

// ---------------------------------------------------------------- ContentBlobStore

/// 콘텐츠 blob 저장소 — 원본 `ContentBlobStore`.
/// 테이블에 직접 저장하는 대신 파일 기반 blob 스토어로 개선.
/// `.connect-code/blobs/` 디렉터리에 SHA-256 해시 이름으로 저장.
pub struct ContentBlobStore {
    blobs_dir: std::path::PathBuf,
}

impl ContentBlobStore {
    pub fn open(workspace: &Path) -> Self {
        ContentBlobStore {
            blobs_dir: crate::storage::root(workspace).join("blobs"),
        }
    }

    /// blob 저장 — SHA-256 해시 이름으로 파일 저장.
    /// 이미 존재하면 덮어쓰지 않음(중복 제거).
    pub fn put(&self, content: &str) -> Result<String, String> {
        std::fs::create_dir_all(&self.blobs_dir)
            .map_err(|e| format!("Failed to create blobs dir: {}", e))?;
        let hash = crate::p8_context::sha256_hex(content);
        let path = self.blobs_dir.join(&hash);
        if !path.exists() {
            std::fs::write(&path, content)
                .map_err(|e| format!("Failed to write blob: {}", e))?;
        }
        Ok(hash)
    }

    /// blob 조회 — 해시로 파일 읽기.
    pub fn get(&self, hash: &str) -> Result<String, String> {
        let path = self.blobs_dir.join(hash);
        std::fs::read_to_string(&path)
            .map_err(|e| format!("Failed to read blob '{}': {}", hash, e))
    }

    /// blob 존재 확인.
    pub fn exists(&self, hash: &str) -> bool {
        let path = self.blobs_dir.join(hash);
        path.exists()
    }

    /// blob 삭제.
    pub fn delete(&self, hash: &str) -> Result<(), String> {
        let path = self.blobs_dir.join(hash);
        std::fs::remove_file(&path)
            .map_err(|e| format!("Failed to delete blob '{}': {}", hash, e))
    }

    /// blob 목록 — 모든 blob 해시.
    pub fn list(&self) -> Result<Vec<String>, String> {
        if !self.blobs_dir.exists() {
            return Ok(Vec::new());
        }
        let entries = std::fs::read_dir(&self.blobs_dir)
            .map_err(|e| format!("Failed to read blobs dir: {}", e))?;
        let mut hashes = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|e| format!("Failed to read entry: {}", e))?;
            if let Some(name) = entry.file_name().to_str() {
                hashes.push(name.to_string());
            }
        }
        Ok(hashes)
    }

    /// blob 수.
    pub fn count(&self) -> Result<usize, String> {
        Ok(self.list()?.len())
    }
}

/// P6 스토어 도구 실행 — `p6_store` (테스트/도구용).
pub fn store_json(kind: &str, workspace: &Path) -> Value {
    match kind {
        "notepad" => {
            let s = NotepadStore::load(workspace);
            json!({ "priority": s.priority.len(), "working": s.working.len(), "manual": s.manual.len() })
        }
        "workflows" => {
            let s = WorkflowStore::load(workspace);
            json!({ "count": s.records.len() })
        }
        "skills" => {
            let s = GeneratedSkillStore::load(workspace);
            json!({ "count": s.entries.len(), "promoted": s.promoted().len() })
        }
        _ => json!({}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_recender_append_and_read() {
        let dir = std::env::temp_dir().join(format!("connect-mem-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let rec = MemoryRecorder::open(&dir);
        rec.append(&MemoryRecord {
            run_id: "r1".into(),
            model: "m".into(),
            mode: "auto".into(),
            prompt_preview: "hi".into(),
            stop_reason: "completed".into(),
            iterations: 1,
            result_preview: "ok".into(),
            started_at: "0".into(),
        })
        .unwrap();
        let recs = rec.records();
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0].run_id, "r1");
        let raw = std::fs::read_to_string(crate::storage::path(&dir, "memory.md")).unwrap();
        assert!(raw.contains(AUTO_BEGIN));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn notepad_add_render_stats() {
        let mut s = NotepadStore::default();
        s.add(NotepadTier::Priority, "important");
        s.add(NotepadTier::Working, "w1");
        s.add(NotepadTier::Working, "w2");
        assert_eq!(s.stats(), (1, 2, 0));
        let md = s.render();
        assert!(md.contains("## Notepad (priority)") && !md.contains("manual"));
        assert!(md.contains("- important"));
        assert!(md.contains("- w1"));
    }

    #[test]
    fn notepad_cap_50() {
        let mut s = NotepadStore::default();
        for i in 0..55 {
            s.add(NotepadTier::Manual, &format!("m{i}"));
        }
        assert_eq!(s.manual.len(), 50);
        // 오래된 것 제거 — 마지막이 남음.
        assert_eq!(s.manual.last().unwrap().text, "m54");
    }

    #[test]
    fn notification_record_and_read() {
        let _g = crate::session::TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("connect-notif-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let s = NotificationStore::open(&dir);
        s.record("session-end", "bye", &[]);
        s.record("workflow-complete", "done", &["wf".into()]);
        let all = s.read(None);
        assert_eq!(all.len(), 2);
        let last = s.read(Some(1));
        assert_eq!(last.len(), 1);
        assert_eq!(last[0].event, "workflow-complete");
        s.clear();
        assert!(s.read(None).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rate_limit_wait_state() {
        let dir = std::env::temp_dir().join(format!("connect-rlw-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let s = RateLimitWaitStore::open(&dir);
        assert!(s.is_ready()); // 대기 없음.
        s.record(60_000, "429"); // 60초 대기.
        assert!(!s.is_ready()); // 아직 대기 중.
        s.clear();
        assert!(s.is_ready());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn workflow_create_active_status() {
        let mut s = WorkflowStore::default();
        let rec = s.create("sess-1", WorkflowKind::Autopilot, "do X", &["plan", "exec"]);
        assert_eq!(s.active("sess-1").len(), 1);
        s.set_status(&rec.id, WorkflowStatus::Completed);
        assert_eq!(s.active("sess-1").len(), 0);
        let _ = s;
    }

    #[test]
    fn generated_skill_blocks_secret() {
        let mut s = GeneratedSkillStore::default();
        assert!(s.add("a", "d", "clean body").is_ok());
        assert!(s.add("b", "d", "apiKey: sk-1234567890").is_err());
        assert_eq!(s.entries.len(), 1);
        // 승격 — promoted 만 runtime.
        assert!(s.promote("a"));
        assert_eq!(s.promoted().len(), 1);
    }

    #[test]
    fn sanitize_name_keeps_unicode() {
        assert_eq!(sanitize_name("배포-check"), "배포-check");
        assert_eq!(sanitize_name("  My Skill  "), "my-skill");
    }

    #[test]
    fn content_blob_store_put_get() {
        let dir = std::env::temp_dir().join(format!("connect-blob-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let store = ContentBlobStore::open(&dir);
        let content = "Hello, blob world!";
        let hash = store.put(content).unwrap();
        assert_eq!(hash.len(), 64); // SHA-256 hex length.
        let retrieved = store.get(&hash).unwrap();
        assert_eq!(retrieved, content);
        assert!(store.exists(&hash));
        store.delete(&hash).unwrap();
        assert!(!store.exists(&hash));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn content_blob_store_dedup() {
        let dir = std::env::temp_dir().join(format!("connect-blob2-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let store = ContentBlobStore::open(&dir);
        let content = "Same content";
        let hash1 = store.put(content).unwrap();
        let hash2 = store.put(content).unwrap();
        assert_eq!(hash1, hash2); // Same hash for same content.
        assert_eq!(store.count().unwrap(), 1); // Only one blob stored.
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn content_blob_store_list() {
        let dir = std::env::temp_dir().join(format!("connect-blob3-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let store = ContentBlobStore::open(&dir);
        store.put("Content A").unwrap();
        store.put("Content B").unwrap();
        store.put("Content A").unwrap(); // Duplicate.
        let hashes = store.list().unwrap();
        assert_eq!(hashes.len(), 2); // Only 2 unique blobs.
        let _ = std::fs::remove_dir_all(&dir);
    }
}
