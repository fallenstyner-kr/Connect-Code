//! 되돌리기 · 실행 저널 — 원본 `src/engine/runtime` 의 undo/execution journal 핵심.
//!
//! 파일 쓰기 전후 스냅샷을 `.connect-code/undo.json` 에 기록하고,
//! 되감기(rewind)로 이전 상태로 복원한다.

use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// 한 체크포인트 — `id` + 파일별 before/after 스냅샷.
/// G-08 (p9) — 원본 `UndoCheckpoint` 의 상태·소유 필드 (plan_restore·중단 판정 배선).
/// 기존 undo.json 은 커밋된 기록만 담기 때문에 status 기본값은 committed.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct Checkpoint {
    pub id: String,
    #[serde(default)]
    pub files: Vec<FileSnapshot>,
    #[serde(default)]
    pub createdAt: String,
    /// 원본 `UndoCheckpointStatus` — open/committed/undone/redone/discarded.
    #[serde(default = "default_cp_status")]
    pub status: String,
    #[serde(default)]
    pub session_id: String,
    /// 소유 프로세스 pid(없으면 옛 기록 — 중단 판정에서 제외).
    #[serde(default)]
    pub owner_pid: Option<u32>,
    #[serde(default)]
    pub owner_host: Option<String>,
    #[serde(default)]
    pub owner_instance: Option<String>,
    /// 커밋 실패로 소유 프로세스가 더는 끝내지 않음.
    #[serde(default)]
    pub abandoned: bool,
}

fn default_cp_status() -> String {
    "committed".to_string()
}

#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct FileSnapshot {
    pub path: String,
    /// 쓰기 전 내용 — `None` 이면 그 전에 파일이 없었음(새 파일).
    #[serde(default)]
    pub before: Option<String>,
    /// 쓰기 후 내용.
    #[serde(default)]
    pub after: Option<String>,
}

/// 되돌리기 관리자 — 체크포인트를 갖고 되감는다.
pub struct UndoManager {
    checkpoints: Vec<Checkpoint>,
    /// 되감은 체크포인트 — `/redo` 로 되살린다.
    redo_stack: Vec<Checkpoint>,
    workspace: PathBuf,
}

impl UndoManager {
    pub fn new(workspace: &Path) -> Self {
        UndoManager {
            checkpoints: Vec::new(),
            redo_stack: Vec::new(),
            workspace: workspace.to_path_buf(),
        }
    }

    /// `.connect-code/undo.json` 에서 복원해 만든다 — 엔진은 프롬프트마다 새로 뜨므로
    /// 크로스 프로세스 `/undo` 에는 영속이 필요하다 (2026-11-15).
    pub fn load(workspace: &Path) -> Self {
        let mut um = Self::new(workspace);
        let path = crate::storage::path(workspace, "undo.json");
        let Ok(raw) = std::fs::read_to_string(&path) else {
            return um;
        };
        // `{ checkpoints, redo }` — 되돌린 스택도 영속해야 `/undo` 다음 실행의
        // `/redo` 가 되살릴 것을 갖는다 (2026-11-15 실측: checkpoints 만 저장하면
        // 크로스 프로세스 `/redo` 가 항상 빈 손으로 끝난다).
        if let Ok(v) = serde_json::from_str::<Value>(&raw) {
            for (key, target) in [
                ("checkpoints", &mut um.checkpoints),
                ("redo", &mut um.redo_stack),
            ] {
                if let Some(raw_value) = v.get(key) {
                    if let Ok(parsed) = serde_json::from_value::<Vec<Checkpoint>>(raw_value.clone()) {
                        *target = parsed;
                    }
                }
            }
            return um;
        }
        // 이전 형식 (체크포인트 배열 그 자체) 도 읽는다.
        if let Ok(cps) = serde_json::from_str::<Vec<Checkpoint>>(&raw) {
            um.checkpoints = cps;
        }
        um
    }

    /// 체크포인트를 연다(새 실행 시작) — 원본처럼 `open` 으로 열고 커밋으로 넘어간다
    /// (G-08 — plan_restore·중단 판정이 상태를 본다).
    pub fn start_prompt(&mut self) -> String {
        let id = uuid::Uuid::new_v4().simple().to_string();
        self.checkpoints.push(Checkpoint {
            id: id.clone(),
            files: Vec::new(),
            createdAt: now(),
            status: crate::p19_undo::UndoStatus::Open.as_str().to_string(),
            session_id: String::new(),
            owner_pid: None,
            owner_host: None,
            owner_instance: None,
            abandoned: false,
        });
        id
    }

    /// `path` 의 before 스냅샷을 기록한다(쓰기 직전).
    pub fn record_before(&mut self, path: &str) {
        let abs = self.workspace.join(path);
        let before = std::fs::read_to_string(&abs).ok();
        if let Some(cp) = self.checkpoints.last_mut() {
            if !cp.files.iter().any(|f| f.path == path) {
                cp.files.push(FileSnapshot {
                    path: path.to_string(),
                    before,
                    after: None,
                });
            }
        }
    }

    /// `path` 의 after 스냅샷을 기록한다(쓰기 직후).
    pub fn record_after(&mut self, path: &str) {
        let abs = self.workspace.join(path);
        let after = std::fs::read_to_string(&abs).ok();
        if let Some(cp) = self.checkpoints.last_mut() {
            if let Some(f) = cp.files.iter_mut().find(|f| f.path == path) {
                f.after = after;
            } else {
                cp.files.push(FileSnapshot {
                    path: path.to_string(),
                    before: None,
                    after,
                });
            }
        }
    }

    /// `id` 체크포인트를 커밋한다(실행 끝) — 원본 상태 전이.
    pub fn commit(&mut self, id: &str) {
        if let Some(cp) = self.checkpoints.iter_mut().find(|c| c.id == id) {
            cp.status = crate::p19_undo::UndoStatus::Committed.as_str().to_string();
        }
    }

    /// 마지막 체크포인트를 **되감지 않고** 버린다 — `/undo` · `/redo` 턴이
    /// 자기용으로 연 빈 체크포인트를 되돌림 대상에서 빼는 데 쓴다.
    pub fn drop_last_checkpoint(&mut self) {
        self.checkpoints.pop();
    }

    /// 마지막 체크포인트를 되감는다 — G-08 (p9): 원본 `planRestore` + 충돌 게이트를 경유한다.
    /// 후보 선택은 p19 규칙(committed/redone/중단된 것) · 파일마다 현재 해시를 기대치와
    /// 비교해 충돌이면 되감지 않고 사유를 돌려준다 (원본 buildRestorePlan/restorable).
    /// 되감은 파일 목록을 반환한다. `session_id` 가 있으면 그 세션 체크포인트만 대상이다.
    pub fn rewind_last(&mut self, session_id: Option<&str>) -> Result<Vec<String>, Value> {
        let Some(target) = self.select_target("undo", session_id) else {
            return Ok(vec![]);
        };
        if let Some(reason) = self.restore_block_reason(&target, "undo") {
            return Err(json!({ "blocked": true, "reason": reason, "checkpointId": target.id }));
        }
        let cp = self.checkpoints.remove(self.checkpoints.iter().position(|c| c.id == target.id).unwrap());
        let mut cp = cp.clone();
        let restored = self.apply_snapshots(&cp.files, SnapshotSide::Before);
        cp.status = crate::p19_undo::UndoStatus::Undone.as_str().to_string();
        self.redo_stack.push(cp);
        Ok(restored)
    }

    /// 되감은 마지막을 되살린다 — after 로 복원 (`/redo`). 원본처럼 undone 후보만 대상이고
    /// 충돌 게이트를 경유한다.
    pub fn redo_last(&mut self, session_id: Option<&str>) -> Result<Vec<String>, Value> {
        let Some(target) = self.select_target("redo", session_id) else {
            return Ok(vec![]);
        };
        if let Some(reason) = self.restore_block_reason(&target, "redo") {
            return Err(json!({ "blocked": true, "reason": reason, "checkpointId": target.id }));
        }
        let idx = self.redo_stack.iter().position(|c| c.id == target.id).unwrap();
        let mut cp = self.redo_stack.remove(idx).clone();
        let restored = self.apply_snapshots(&cp.files, SnapshotSide::After);
        cp.status = crate::p19_undo::UndoStatus::Redone.as_str().to_string();
        self.checkpoints.push(cp);
        Ok(restored)
    }

    /// 원본 `selectTarget` — p19 규칙 (undo: committed/redone/중단, redo: undone, createdAt 최신).
    fn select_target(&self, action: &str, session_id: Option<&str>) -> Option<&Checkpoint> {
        let to_cp = |c: &Checkpoint| crate::p19_undo::UndoCheckpoint {
            id: c.id.clone(),
            session_id: c.session_id.clone(),
            status: crate::p19_undo::UndoStatus::from_str(&c.status),
            created_at: c.createdAt.clone(),
            owner_pid: c.owner_pid,
            owner_host: c.owner_host.clone(),
            owner_instance: c.owner_instance.clone(),
            abandoned: c.abandoned,
        };
        let candidates: Vec<crate::p19_undo::UndoCheckpoint> = self
            .checkpoints
            .iter()
            .chain(self.redo_stack.iter())
            .filter(|c| session_id.map(|s| c.session_id == s).unwrap_or(true))
            .map(to_cp)
            .collect();
        // G-08 — 중단 판정 (p19 규칙, pid alive 는 p18 근사).
        let current_pid = std::process::id();
        let picked = crate::p19_undo::plan_restore(
            &candidates,
            action,
            None,
            |c| crate::p19_undo::is_interrupted_checkpoint(c, current_pid, "", "", crate::p18_compact::is_pid_alive),
        )?;
        self.checkpoints
            .iter()
            .chain(self.redo_stack.iter())
            .find(|c| c.id == picked.id)
    }

    /// 원본 `isConflict` — 파일마다 기대 상태 vs 현재 해시. 하나라도 충돌이면 사유를 준다.
    /// 체크포인트는 내용 원문을 담으므로 비교 전에 해시로 정규화한다 (원본은 sha256 끼리 비교).
    /// 원본 M-5: 이미 목표와 같은 파일은 충돌이 아니라 할 일이 없다.
    fn restore_block_reason(&self, cp: &Checkpoint, action: &str) -> Option<String> {
        for f in &cp.files {
            let (expected, target) = match action {
                "undo" => (f.after.as_deref(), f.before.as_deref()),
                _ => (f.before.as_deref(), f.after.as_deref()),
            };
            let current = crate::tools::file_fingerprint(&self.workspace, &f.path);
            let target_hash = content_sha(target);
            let at_target = match &target_hash {
                Some(h) => current.as_ref() == Some(h),
                None => current.is_none(),
            };
            if at_target {
                continue;
            }
            let expected_hash = content_sha(expected);
            if crate::p19_undo::is_conflict(
                expected.is_some(),
                expected_hash.as_deref(),
                current.as_deref(),
            ) {
                return Some(format!(
                    "cannot {action} (the file was changed after this run): {}",
                    f.path
                ));
            }
        }
        None
    }

    /// 스냅샷 집합을 디스크에 적용한다 — undo(before) · redo(after) 가 같은 경로를 쓴다.
    /// `before` 가 `None` 이면 그 전에 파일이 없었음 → 새 파일은 삭제.
    fn apply_snapshots(&self, files: &[FileSnapshot], side: SnapshotSide) -> Vec<String> {
        let mut restored = Vec::new();
        for f in files {
            let abs = self.workspace.join(&f.path);
            let content = match side {
                SnapshotSide::Before => f.before.as_deref(),
                SnapshotSide::After => f.after.as_deref(),
            };
            // 원본 M-5: 이미 목표와 같은 파일은 할 일이 없다 — 쓰지 않고 목록에도 넣지 않는다
            // (도구가 거절해 스냅샷만 남은 경로가 `/undo` 를 "성공" 으로 보고하게 두지 않는다,
            //  QA BUG-005).
            if let Some(c) = content {
                if std::fs::read_to_string(&abs).ok().as_deref() == Some(c) {
                    continue;
                }
            }
            match content {
                Some(content) => {
                    if let Some(parent) = abs.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    if std::fs::write(&abs, content).is_ok() {
                        restored.push(f.path.clone());
                    }
                }
                None => {
                    // 그 쪽에 내용이 없었다 — 파일이 없던 상태이므로 삭제.
                    if std::fs::remove_file(&abs).is_ok() {
                        restored.push(f.path.clone());
                    }
                }
            }
        }
        restored
    }

    /// 실패한 도구 호출에서 `before` 와 동일하거나 `after` 가 없는 파일 스냅샷을 제거한다.
    pub fn discard_file_if_unchanged(&mut self, path: &str) {
        if let Some(cp) = self.checkpoints.last_mut() {
            if cp.status == crate::p19_undo::UndoStatus::Open.as_str() {
                cp.files
                    .retain(|f| !(f.path == path && (f.after.is_none() || f.before == f.after)));
            }
        }
    }

    /// G-08 (p9) — run 경계 커밋: 실제로 내용이 바뀐 파일만 남기고 커밋으로 넘긴다.
    /// 빈 체크포인트(또는 실패한 쓰기만 남아 변동이 없는 체크포인트)는 제거한다.
    pub fn commit_open(&mut self) {
        let open = crate::p19_undo::UndoStatus::Open.as_str();
        let committed = crate::p19_undo::UndoStatus::Committed.as_str();
        for cp in &mut self.checkpoints {
            if cp.status == open {
                cp.files.retain(|f| f.before != f.after);
                if !cp.files.is_empty() {
                    cp.status = committed.to_string();
                }
            }
        }
        self.checkpoints
            .retain(|cp| !(cp.status == open && cp.files.is_empty()));
    }

    /// 체크포인트 수.
    pub fn len(&self) -> usize {
        self.checkpoints.len()
    }

    pub fn is_empty(&self) -> bool {
        self.checkpoints.is_empty()
    }

    /// 커밋/오픈된 체크포인트 목록(읽기 전용).
    pub fn checkpoints(&self) -> &[Checkpoint] {
        &self.checkpoints
    }

    /// 되돌린 뒤 재실행 가능한 redo 스택(읽기 전용).
    pub fn redo_stack(&self) -> &[Checkpoint] {
        &self.redo_stack
    }

    /// `.connect-code/undo.json` 에 저장한다.
    pub fn save(&self, workspace: &Path) -> std::io::Result<()> {
        let dir = crate::storage::root(workspace);
        std::fs::create_dir_all(&dir)?;
        // `checkpoints` · `redo` 두 스택을 함께 저장한다 — 되돌림은 엔진이 프롬프트마다
        // 새로 뜨므로 이 파일이 유일한 기억이다.
        let doc = json!({ "checkpoints": self.checkpoints, "redo": self.redo_stack });
        let raw = serde_json::to_string_pretty(&doc)?;
        std::fs::write(dir.join("undo.json"), raw)
    }

    /// JSON 직렬화 — 테스트/이벤트.
    pub fn to_json(&self) -> Value {
        json!({ "checkpoints": self.checkpoints.len() })
    }
}

/// 스냅샷의 어느 쪽을 디스크에 적용할지 — undo(before) · redo(after).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SnapshotSide {
    Before,
    After,
}

/// 파일 변이 종류 — 원본 `RunMutationTracker`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum MutationKind {
    Create,
    Update,
    Delete,
}

/// 한 파일 변이 — 원본 `RunMutationTracker`.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Mutation {
    pub path: String,
    pub kind: MutationKind,
    /// 실행 내 순서(0-based).
    pub seq: u32,
}

/// 실행 변경 트래커 — 원본 `RunMutationTracker`.
/// `UndoManager`(체크포인트) 와 별개로, 한 실행 중 파일 **변이**를
/// create/update/delete 로 세밀히 추적한다(변경 트래커 수준).
#[derive(Debug, Default)]
pub struct RunMutationTracker {
    mutations: Vec<Mutation>,
}

impl RunMutationTracker {
    pub fn new() -> Self {
        RunMutationTracker {
            mutations: Vec::new(),
        }
    }

    /// 쓰기 변이 기록 — `existed`(쓰기 전 파일 존재) 로 create/update 판정.
    pub fn track_write(&mut self, path: &str, existed: bool) {
        self.mutations.push(Mutation {
            path: path.to_string(),
            kind: if existed { MutationKind::Update } else { MutationKind::Create },
            seq: self.mutations.len() as u32,
        });
    }

    /// 삭제 변이 기록.
    pub fn track_delete(&mut self, path: &str) {
        self.mutations.push(Mutation {
            path: path.to_string(),
            kind: MutationKind::Delete,
            seq: self.mutations.len() as u32,
        });
    }

    /// 변이 목록.
    pub fn mutations(&self) -> &[Mutation] {
        &self.mutations
    }

    /// 요약 — 경로별 최종 변이 종류 + 총 변이 수.
    /// (같은 파일의 여러 변이 중 마지막이 최종 상태.)
    pub fn summary(&self) -> Vec<(String, MutationKind)> {
        let mut map: std::collections::BTreeMap<String, MutationKind> =
            std::collections::BTreeMap::new();
        for m in &self.mutations {
            map.insert(m.path.clone(), m.kind);
        }
        map.into_iter().collect()
    }

    pub fn len(&self) -> usize {
        self.mutations.len()
    }

    pub fn is_empty(&self) -> bool {
        self.mutations.is_empty()
    }
}

/// 체크포인트 내용(원문) → 원본과 같은 sha256 지문. None 은 그대로 (없음).
fn content_sha(content: Option<&str>) -> Option<String> {
    let data = content?.as_bytes();
    if data.len() > 1_048_576 {
        return Some(format!("stat:{}", data.len()));
    }
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(data);
    Some(format!("sha256:{:x}", h.finalize()))
}

fn now() -> String {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs().to_string())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn record_and_rewind_restores() {
        let dir = std::env::temp_dir().join(format!("connect-undo-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join("a.txt");
        std::fs::write(&file, "original").unwrap();

        let mut um = UndoManager::new(&dir);
        let id = um.start_prompt();
        um.record_before("a.txt");
        std::fs::write(&file, "changed").unwrap();
        um.record_after("a.txt");
        um.commit(&id);

        let restored = um.rewind_last(None).unwrap();
        assert_eq!(restored, vec!["a.txt".to_string()]);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "original");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rewind_new_file_deletes() {
        let dir = std::env::temp_dir().join(format!("connect-undo-new-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join("new.txt");

        let mut um = UndoManager::new(&dir);
        let id = um.start_prompt();
        um.record_before("new.txt"); // before=None (없음)
        std::fs::write(&file, "created").unwrap();
        um.record_after("new.txt");
        um.commit(&id);

        let restored = um.rewind_last(None).unwrap();
        assert_eq!(restored, vec!["new.txt".to_string()]);
        assert!(!file.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_rewind_noop() {
        let dir = std::env::temp_dir().join(format!("connect-undo-empty-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let mut um = UndoManager::new(&dir);
        assert!(um.rewind_last(None).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// G-08 (p9) — 원본 planRestore + 충돌 게이트 배선 검증.
    /// 커밋된 체크포인트는 되감기고, 실행 뒤에 파일이 바뀐 체크포인트는 막힌다.
    #[test]
    fn rewind_goes_through_plan_restore_and_conflict_gate() {
        let dir = std::env::temp_dir().join(format!("connect-undo-g08-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        std::fs::write(dir.join("a.txt"), "original").unwrap();

        let mut um = UndoManager::new(&dir);
        let id = um.start_prompt();
        um.record_before("a.txt");
        std::fs::write(&file_in(&dir, "a.txt"), "run wrote this").unwrap();
        um.record_after("a.txt");
        um.commit(&id);
        assert_eq!(um.checkpoints[0].status, "committed");

        // 사용자가 실행 뒤에 그 파일을 고쳤다 → 원본 규칙대로 충돌 (되감지 않는다).
        std::fs::write(file_in(&dir, "a.txt"), "user edited after").unwrap();
        let blocked = um.rewind_last(None).unwrap_err();
        assert_eq!(blocked["blocked"], true);
        assert!(blocked["reason"].as_str().unwrap().contains("changed after this run"));
        // 체크포인트는 그대로 있고 상태도 그대로.
        assert_eq!(um.checkpoints.len(), 1);
        assert_eq!(um.checkpoints[0].status, "committed");

        // 파일이 체크포인트의 after 와 같아지면 (누가 고쳤든 atTarget → 할 일 없음)
        // 되감기가 통과한다 (원본 M-5: 이미 목표와 같은 파일은 충돌이 아니다).
        std::fs::write(file_in(&dir, "a.txt"), "run wrote this").unwrap();
        let restored = um.rewind_last(None).unwrap();
        assert_eq!(restored, vec!["a.txt".to_string()]);
        assert_eq!(std::fs::read_to_string(file_in(&dir, "a.txt")).unwrap(), "original");
        // 상태 전이: undone 스택 → /redo 로 되살린다.
        assert!(um.checkpoints.is_empty());
        assert_eq!(um.redo_stack.len(), 1);
        assert_eq!(um.redo_stack[0].status, "undone");
        let restored = um.redo_last(None).unwrap();
        assert_eq!(restored, vec!["a.txt".to_string()]);
        assert_eq!(std::fs::read_to_string(file_in(&dir, "a.txt")).unwrap(), "run wrote this");
        assert_eq!(um.checkpoints[0].status, "redone");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn file_in(dir: &std::path::Path, name: &str) -> std::path::PathBuf {
        dir.join(name)
    }

    #[test]
    fn mutation_tracker_kinds_and_summary() {
        let mut t = RunMutationTracker::new();
        t.track_write("a.txt", false); // create
        t.track_write("a.txt", true); // update (같은 파일)
        t.track_write("b.txt", false); // create
        t.track_delete("b.txt"); // delete
        assert_eq!(t.len(), 4);
        assert_eq!(t.mutations()[0].kind, MutationKind::Create);
        assert_eq!(t.mutations()[1].kind, MutationKind::Update);
        assert_eq!(t.mutations()[3].kind, MutationKind::Delete);
        // 요약 — 경로별 최종 변이: a=Update, b=Delete.
        let s = t.summary();
        assert_eq!(s, vec![
            ("a.txt".to_string(), MutationKind::Update),
            ("b.txt".to_string(), MutationKind::Delete),
        ]);
        assert!(RunMutationTracker::new().is_empty());
    }

    #[test]
    fn commit_open_drops_unchanged_and_empty_checkpoints() {
        let dir = std::env::temp_dir().join(format!("connect-undo-pol-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join("blocked.txt");
        std::fs::write(&file, "V1").unwrap();

        let mut um = UndoManager::new(&dir);
        let _id = um.start_prompt();
        um.record_before("blocked.txt");
        // Write failed: content still "V1". Simulate discard_file_if_unchanged OR record_after(V1).
        um.record_after("blocked.txt");
        um.commit_open();
        assert!(um.checkpoints().is_empty(), "변동 없는 체크포인트는 커밋되지 않아야 한다");

        let _id2 = um.start_prompt();
        um.record_before("blocked.txt");
        um.discard_file_if_unchanged("blocked.txt");
        um.commit_open();
        assert!(um.checkpoints().is_empty(), "실패한 쓰기로 열린 빈 체크포인트는 제거되어야 한다");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
