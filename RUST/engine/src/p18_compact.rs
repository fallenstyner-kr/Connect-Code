//! C5·C8 — 원본 `src/engine/runtime` 의 압축·병렬 에이전트 핵심(순수·동기판).
//!
//! - **AutoCompact** — `can_compact_safely`(tool-pair-safe) + `find_safe_retain_boundary` + `truncate_oversized_tool_messages`.
//! - **ParallelAgentCoordinator** — `ParallelAgentTask` + `ParallelAgentTaskStore`(메모리) + `is_pid_alive`.
//!
//! 원본의 프로세스 체크·git worktree는 재구현하지 않는다 — 순수·결정적 판정 + `agents.json` 읽기.

use serde_json::Value;
use std::path::Path;

// ================================================================ AutoCompact (C5)

/// 최대 tool 메시지 char — 원본 `MAX_TOOL_MSG_CHARS`(≈20k tokens).
pub const MAX_TOOL_MSG_CHARS: usize = 80_000;
/// 최대 앵커 char — 원본 `MAX_ANCHOR_CHARS`.
pub const MAX_ANCHOR_CHARS: usize = 4_000;

/// 압축용 메시지 — 원본 `ChatMessage`(핵심 필드).
#[derive(Debug, Clone)]
pub struct CompactMessage {
    pub role: String, // "user" | "assistant" | "tool"
    pub content: String,
    /// assistant 의 tool call id 목록.
    pub tool_call_ids: Vec<String>,
    /// tool 의 tool_call_id.
    pub tool_call_id: Option<String>,
}

/// tool-pair-safe 판정 — 원본 `canCompactSafely`.
/// tail(retain_count) 에서:
/// - assistant tool_call → pending에 추가
/// - tool result → pending에서 제거 (orphan이면 false)
/// - 끝에서 pending이 비어 있어야 safe.
pub fn can_compact_safely(messages: &[CompactMessage], retain_count: usize) -> bool {
    let start = messages.len().saturating_sub(retain_count);
    let tail = &messages[start..];
    let mut pending: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for msg in tail {
        if msg.role == "assistant" {
            for id in &msg.tool_call_ids {
                pending.insert(id.clone());
                seen.insert(id.clone());
            }
        } else if msg.role == "tool" {
            if let Some(tc_id) = &msg.tool_call_id {
                if !seen.contains(tc_id) {
                    return false; // orphan tool_result.
                }
                pending.remove(tc_id);
            }
        }
    }
    pending.is_empty()
}

/// 안전 retain 경계 — 원본 `findSafeRetainBoundary`.
/// min_retain 부터 messages.len() 까지 1씩 늘려서 safe한 경계 반환.
/// 없으면 전체 길이(모두 유지).
pub fn find_safe_retain_boundary(messages: &[CompactMessage], min_retain: usize) -> usize {
    let start = min_retain.max(1);
    let max = messages.len();
    for retain in start..=max {
        if can_compact_safely(messages, retain) {
            return retain;
        }
    }
    max
}

/// 과대 tool 메시지 절단 — 원본 `truncateOversizedToolMessages`.
/// `MAX_TOOL_MSG_CHARS` 초과 tool 메시지를 절단. 변경 여부 반환.
pub fn truncate_oversized_tool_messages(messages: &mut [CompactMessage]) -> bool {
    let mut changed = false;
    for msg in messages.iter_mut() {
        if msg.role == "tool" && msg.content.len() > MAX_TOOL_MSG_CHARS {
            // 한글 등 멀티바이트 문자가 상한 바로 앞에 걸치면 그 중간을 자르게 되어 패닉한다
            // (실사용 보고, 2026-12-03) — UTF-8 글자 경계로 내린다(`p11_runtime.rs` 등과 같은 관례).
            let mut end = MAX_TOOL_MSG_CHARS;
            while end > 0 && !msg.content.is_char_boundary(end) {
                end -= 1;
            }
            msg.content = format!(
                "{}\n[...truncated: output exceeded context limit...]",
                &msg.content[..end]
            );
            changed = true;
        }
    }
    changed
}

// ================================================================ ParallelAgentCoordinator (C8)

/// 병렬 에이전트 태스크 — 원본 `ParallelAgentTask`(핵심 필드).
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct ParallelAgentTask {
    pub id: String,
    pub title: String,
    pub objective: String,
    /// "pending" | "running" | "completed" | "merged" | "worktree_ready" | "failed" | "cancelled".
    pub status: String,
    #[serde(default)]
    pub write_scope: Vec<String>,
    /// 실제로 바꾼 파일(없으면 write_scope로).
    #[serde(default)]
    pub changed_paths: Vec<String>,
    #[serde(default)]
    pub depends_on: Vec<String>,
    /// 미충족 의존 id(비어 있으면 대기 아님).
    #[serde(default)]
    pub blocked_on_deps: Vec<String>,
    /// 하위 에이전트가 자기 브랜치 · stash 에 남겨 병합되지 않는 것(`WorktreeManager::work_left_elsewhere`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub left_elsewhere: Vec<String>,
}

impl ParallelAgentTask {
    /// 실행 가능 — pending + 의존 모두 완료.
    pub fn is_ready(&self, completed: &std::collections::HashSet<String>) -> bool {
        self.status == "pending" && self.depends_on.iter().all(|d| completed.contains(d))
    }

    /// 실제 변경 파일 — changed_paths 비어 있으면 write_scope.
    pub fn effective_changed_paths(&self) -> &[String] {
        if self.changed_paths.is_empty() {
            &self.write_scope
        } else {
            &self.changed_paths
        }
    }
}

/// `agents.json` 에 남기는 끝난(merged·failed·cancelled) 기록의 수(plan/44 S-08). 병합 대기(`completed`·`worktree_ready`)와
/// 진행 중·대기 중, 그리고 아직 끝나지 않은 다른 작업이 의존하는 기록은 자르지 않는다.
const MAX_FINISHED_TASKS: usize = 500;

fn is_prunable_status(status: &str) -> bool {
    matches!(status, "merged" | "failed" | "cancelled" | "canceled")
}

/// `agents.json` 읽기-수정-저장 전체를 감싸는 프로세스 내 잠금 (RC-8).
static AGENTS_STORE_LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();

fn agents_store_lock() -> std::sync::MutexGuard<'static, ()> {
    AGENTS_STORE_LOCK
        .get_or_init(|| std::sync::Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// 병렬 에이전트 태스크 스토어 — 원본 `ParallelAgentTaskStore`(메모리).
#[derive(Debug, Clone, Default)]
pub struct ParallelAgentTaskStore {
    tasks: Vec<ParallelAgentTask>,
}

impl ParallelAgentTaskStore {
    pub fn new() -> Self {
        ParallelAgentTaskStore { tasks: Vec::new() }
    }

    /// 원본 규약 — `workspaceStatePaths(workspace).agents` = `.connect-code/agents.json`.
    /// `apply_agent_merge` 가 완료된 task 의 브랜치를 여기에서 resolves.
    pub fn load(workspace: &Path) -> Self {
        let path = Self::file(workspace);
        // Q-09: 손상된 파일은 `.corrupt-*.bak` 로 보관하고 빈 목록으로 시작한다.
        let tasks: Vec<ParallelAgentTask> = crate::storage::read_json_or_backup(&path);
        ParallelAgentTaskStore { tasks }
    }

    fn file(workspace: &Path) -> std::path::PathBuf {
        crate::storage::root(workspace).join("agents.json")
    }

    /// `deps` 가운데 `counts` 가 아니라고 한 작업을 그 작업이 이어받은 작업으로 바꾼다 — A → B(바꾼 것 없음) → C 에서 C 는
    /// A 에 이어진 작업이다. 기록이 없는 id 는 그대로 둔다.
    pub fn nearest_dependencies(&self, deps: &[String], counts: impl Fn(&ParallelAgentTask) -> bool) -> Vec<String> {
        let (mut out, mut seen) = (Vec::new(), std::collections::HashSet::new());
        let mut stack: Vec<&String> = deps.iter().rev().collect();
        while let Some(id) = stack.pop() {
            if !seen.insert(id) {
                continue;
            }
            match self.get(id) {
                Some(t) if !counts(t) => stack.extend(t.depends_on.iter().rev()),
                _ => out.push(id.clone()),
            }
        }
        out
    }

    /// 전체 목록.
    pub fn list(&self) -> &[ParallelAgentTask] {
        &self.tasks
    }

    /// id로 조회.
    pub fn get(&self, id: &str) -> Option<&ParallelAgentTask> {
        self.tasks.iter().find(|t| t.id == id)
    }

    /// 추가.
    pub fn add(&mut self, task: ParallelAgentTask) {
        self.tasks.push(task);
    }

    /// 전체 교체 — 원본 `saveAll`.
    pub fn save_all(&mut self, tasks: Vec<ParallelAgentTask>) {
        self.tasks = tasks;
    }

    /// 읽기 → 수정 → 저장을 **한 잠금 안에서** 한다 — `background::WorkerTaskStore::update` (E-5) 와 같은 방식.
    ///
    /// RC-8(실행 QA 4차 2026-12-03): 예전 호출부는 `load`(잠금 없음) → `add` → `save`(쓰기만 잠금)
    /// 였다. 백그라운드 위임 둘이 거의 동시에 끝나면 늦게 저장하는 쪽이 낡은 스냅샷으로 먼저 끝난
    /// 쪽의 기록을 덮어써 `agents.json` 에서 작업 하나가 사라졌다(15회 중 3회). `f` 가 끝나면 저장한다.
    ///
    /// 같은 폴더를 연 다른 프로세스도 이 파일을 고친다 — 파일 잠금을 함께 잡는다.
    pub fn update<R>(workspace: &Path, f: impl FnOnce(&mut ParallelAgentTaskStore) -> R) -> R {
        let _guard = agents_store_lock();
        let _file = crate::session::lock_shared_state(&Self::file(workspace));
        let mut store = ParallelAgentTaskStore::load(workspace);
        let out = f(&mut store);
        store.write_unlocked(workspace);
        out
    }

    /// `.connect-code/agents.json` 에 현재 태스크 목록을 영속화한다.
    pub fn save(&self, workspace: &Path) {
        let _guard = agents_store_lock();
        let _file = crate::session::lock_shared_state(&Self::file(workspace));
        self.write_unlocked(workspace);
    }

    /// 잠금은 호출자가 쥔다 (`save` · `update`). std `Mutex` 는 재진입이 안 된다.
    fn write_unlocked(&self, workspace: &Path) {
        // Q-09: 공용 원자적 쓰기 — 교체가 안 될 때 원본을 먼저 지우던 자체 폴백을 없앴다.
        let path = Self::file(workspace);
        let pruned = self.pruned();
        if let Err(e) = crate::storage::save_json_atomic(&path, pruned.as_deref().unwrap_or(&self.tasks)) {
            crate::storage::warn_save_failed_once("agents.json", &e);
        }
    }

    /// 보존 상한을 넘으면 오래된 끝난 기록을 뺀 사본(없으면 `None`).
    fn pruned(&self) -> Option<Vec<ParallelAgentTask>> {
        let prunable = self.tasks.iter().filter(|t| is_prunable_status(&t.status)).count();
        if prunable <= MAX_FINISHED_TASKS {
            return None;
        }
        // 아직 끝나지 않은 작업이 기다리는 id 는 남긴다 — 지우면 기다리던 작업이 "모르는 id" 로 실패한다.
        let needed: std::collections::HashSet<&str> = self
            .tasks
            .iter()
            .filter(|t| !is_prunable_status(&t.status))
            .flat_map(|t| t.depends_on.iter().chain(t.blocked_on_deps.iter()))
            .map(String::as_str)
            .collect();
        let mut to_drop = prunable - MAX_FINISHED_TASKS;
        let kept = self
            .tasks
            .iter()
            .filter(|t| {
                if to_drop > 0 && is_prunable_status(&t.status) && !needed.contains(t.id.as_str()) {
                    to_drop -= 1;
                    false
                } else {
                    true
                }
            })
            .cloned()
            .collect();
        Some(kept)
    }

    /// 상태 변경.
    pub fn set_status(&mut self, id: &str, status: &str) -> bool {
        if let Some(t) = self.tasks.iter_mut().find(|t| t.id == id) {
            t.status = status.to_string();
            true
        } else {
            false
        }
    }

    /// 실행 가능한 태스크 — pending + 의존 충족.
    pub fn ready_tasks(&self) -> Vec<&ParallelAgentTask> {
        let completed: std::collections::HashSet<String> = self
            .tasks
            .iter()
            .filter(|t| t.status == "completed")
            .map(|t| t.id.clone())
            .collect();
        self.tasks
            .iter()
            .filter(|t| t.is_ready(&completed))
            .collect()
    }

    /// 충돌 감지 — 두 태스크의 effective_changed_paths 오버랩.
    pub fn detect_conflicts(&self) -> Vec<(String, String, String)> {
        let mut out = Vec::new();
        for i in 0..self.tasks.len() {
            for j in (i + 1)..self.tasks.len() {
                let a = self.tasks[i].effective_changed_paths();
                let b = self.tasks[j].effective_changed_paths();
                for fa in a {
                    for fb in b {
                        if fa == fb {
                            out.push((
                                self.tasks[i].id.clone(),
                                self.tasks[j].id.clone(),
                                fa.clone(),
                            ));
                        }
                    }
                }
            }
        }
        out
    }

    /// 의존성 스케줄러 — 원본 `releaseReadyBackgroundDependents`.
    ///
    /// 완료된 태스크의 의존을 충족시켜 blocked 태스크를 해제한다.
    /// 반환: 해제된 태스크 id 목록.
    pub fn release_ready_dependents(&mut self) -> Vec<String> {
        let completed: std::collections::HashSet<String> = self
            .tasks
            .iter()
            .filter(|t| t.status == "completed")
            .map(|t| t.id.clone())
            .collect();

        let mut released = Vec::new();
        for task in self.tasks.iter_mut() {
            if task.blocked_on_deps.is_empty() {
                continue;
            }
            // 모든 의존이 완료되었는지 확인.
            let all_deps_met = task
                .blocked_on_deps
                .iter()
                .all(|d| completed.contains(d));
            if all_deps_met {
                task.blocked_on_deps.clear();
                released.push(task.id.clone());
            }
        }
        released
    }

    /// 태스크 실패 — 원본 `markTaskFailed`.
    /// 실패한 태스크의 의존을 가진 태스크도 실패로 전파.
    pub fn mark_task_failed(&mut self, id: &str, reason: &str) -> Vec<String> {
        let mut failed = Vec::new();
        if let Some(t) = self.tasks.iter_mut().find(|t| t.id == id) {
            t.status = "failed".into();
            failed.push(id.to_string());
        }
        // 의존 전파: 이 태스크를 의존하는 태스크도 실패.
        for task in self.tasks.iter_mut() {
            if task.blocked_on_deps.contains(&id.to_string()) && task.status == "pending" {
                task.status = "failed".into();
                failed.push(task.id.clone());
            }
        }
        failed
    }

    /// 태스크 완료 — 원본 `markTaskCompleted`.
    /// 완료 후 의존성 스케줄러 호출.
    pub fn mark_task_completed(&mut self, id: &str) -> Vec<String> {
        if let Some(t) = self.tasks.iter_mut().find(|t| t.id == id) {
            t.status = "completed".into();
        }
        self.release_ready_dependents()
    }
}

/// pid alive 판정 — 원본 `isPidAlive`(순수: pid > 0).
/// 순수 단위 규칙 보존; 실제 OS 프로세스 생존 판정은 `is_os_pid_alive` 를 쓴다.
pub fn is_pid_alive(pid: u32) -> bool {
    pid > 0
}

/// 실제 OS 프로세스 생존 판정 — 죽은 PID 의 `open` 체크포인트를 중단 복구 대상으로 식별한다 (R-03).
pub fn is_os_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    if pid == std::process::id() {
        return true;
    }
    #[cfg(windows)]
    {
        const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
        const STILL_ACTIVE: u32 = 259;
        const ERROR_ACCESS_DENIED: u32 = 5;
        extern "system" {
            fn OpenProcess(access: u32, inherit: i32, pid: u32) -> isize;
            fn GetExitCodeProcess(process: isize, exit_code: *mut u32) -> i32;
            fn CloseHandle(object: isize) -> i32;
            fn GetLastError() -> u32;
        }
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h == 0 {
                return GetLastError() == ERROR_ACCESS_DENIED;
            }
            let mut code = 0u32;
            let ok = GetExitCodeProcess(h, &mut code);
            CloseHandle(h);
            ok != 0 && code == STILL_ACTIVE
        }
    }
    #[cfg(all(unix, not(windows)))]
    {
        extern "C" {
            fn kill(pid: i32, signal: i32) -> i32;
        }
        /// 남의 프로세스다 — 있기는 하다.
        const EPERM: i32 = 1;
        // SAFETY: 신호 0 은 아무것도 보내지 않고 있는지만 묻는다. `/proc` 은 macOS 에 없다.
        i32::try_from(pid).is_ok_and(|pid| {
            let found = unsafe { kill(pid, 0) } == 0;
            found || std::io::Error::last_os_error().raw_os_error() == Some(EPERM)
        })
    }
    #[cfg(not(any(windows, unix)))]
    {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user(content: &str) -> CompactMessage {
        CompactMessage {
            role: "user".into(),
            content: content.into(),
            tool_call_ids: vec![],
            tool_call_id: None,
        }
    }

    fn assistant_with_tools(ids: &[&str]) -> CompactMessage {
        CompactMessage {
            role: "assistant".into(),
            content: String::new(),
            tool_call_ids: ids.iter().map(|s| s.to_string()).collect(),
            tool_call_id: None,
        }
    }

    fn tool_result(id: &str) -> CompactMessage {
        CompactMessage {
            role: "tool".into(),
            content: "result".into(),
            tool_call_ids: vec![],
            tool_call_id: Some(id.into()),
        }
    }

    #[test]
    fn can_compact_safely_all_pairs() {
        // user + assistant(2 tools) + 2 tool results — safe.
        let msgs = vec![
            user("hi"),
            assistant_with_tools(&["t1", "t2"]),
            tool_result("t1"),
            tool_result("t2"),
        ];
        assert!(can_compact_safely(&msgs, 4));
        // retain 2 (tail: tool1, tool2) — orphan (no assistant) — unsafe.
        assert!(!can_compact_safely(&msgs, 2));
        // retain 3 (tail: assistant, tool1, tool2) — safe.
        assert!(can_compact_safely(&msgs, 3));
    }

    #[test]
    fn can_compact_safely_orphan_tool() {
        // tool result without matching assistant call — orphan.
        let msgs = vec![user("hi"), tool_result("t1")];
        assert!(!can_compact_safely(&msgs, 2));
    }

    #[test]
    fn can_compact_safely_pending_tool() {
        // assistant with tool call but no result — pending.
        let msgs = vec![user("hi"), assistant_with_tools(&["t1"])];
        assert!(!can_compact_safely(&msgs, 2));
    }

    #[test]
    fn find_safe_retain_boundary_works() {
        let msgs = vec![
            user("hi"),
            assistant_with_tools(&["t1"]),
            tool_result("t1"),
            user("next"),
        ];
        // min_retain 1: retain=1 (tail: user) — safe.
        assert_eq!(find_safe_retain_boundary(&msgs, 1), 1);
        // min_retain 2: retain=2 (tail: tool, user) — orphan tool — unsafe; retain=3 (assistant, tool, user) — safe.
        assert_eq!(find_safe_retain_boundary(&msgs, 2), 3);
        // min_retain 4: retain=4 — safe.
        assert_eq!(find_safe_retain_boundary(&msgs, 4), 4);
    }

    #[test]
    fn truncate_oversized_tool() {
        let mut msgs = vec![
            user("hi"),
            CompactMessage {
                role: "tool".into(),
                content: "x".repeat(MAX_TOOL_MSG_CHARS + 100),
                tool_call_ids: vec![],
                tool_call_id: Some("t1".into()),
            },
        ];
        assert!(truncate_oversized_tool_messages(&mut msgs));
        assert!(msgs[1].content.len() <= MAX_TOOL_MSG_CHARS + 60); // footer.
        assert!(msgs[1].content.contains("truncated"));
        // 이미 작은 것 — 변경 없음.
        let mut msgs2 = vec![user("hi")];
        assert!(!truncate_oversized_tool_messages(&mut msgs2));
    }

    /// 실사용 재현(2026-12-03): 한글(3바이트) 등 멀티바이트 문자로 가득 찬 tool 출력은
    /// `MAX_TOOL_MSG_CHARS` 바이트 위치가 글자 중간에 걸릴 확률이 높다 — 고치기 전에는
    /// `byte index … is not a char boundary` 로 패닉했다.
    #[test]
    fn truncate_oversized_tool_message_on_multibyte_text_does_not_panic_on_a_utf8_boundary() {
        let content = "가".repeat(MAX_TOOL_MSG_CHARS / 3 + 20);
        assert!(content.len() > MAX_TOOL_MSG_CHARS);
        let mut msgs = vec![CompactMessage {
            role: "tool".into(),
            content,
            tool_call_ids: vec![],
            tool_call_id: Some("t1".into()),
        }];
        assert!(truncate_oversized_tool_messages(&mut msgs));
        assert!(msgs[0].content.contains("truncated"));
        assert!(msgs[0].content.is_char_boundary(0)); // 잘린 본문이 여전히 유효한 UTF-8 이어야 한다.
    }

    /// RC-8(실행 QA 4차): 동시에 끝난 두 위임이 각자 `agents.json` 에 기록해도 둘 다 남는다.
    /// 수정 단계 안에서 80ms 쉬어 경쟁 구간을 강제한다 — 예전 방식(load → add → save)이면
    /// 늦게 저장하는 쪽이 낡은 스냅샷으로 덮어써 한쪽이 확정적으로 사라진다.
    #[test]
    fn rc8_concurrent_agent_records_are_not_lost() {
        let dir = std::env::temp_dir().join(format!("connect-agents-rc8-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let handles: Vec<_> = ["a", "b"]
            .into_iter()
            .map(|id| {
                let dir = dir.clone();
                std::thread::spawn(move || {
                    ParallelAgentTaskStore::update(&dir, |store| {
                        std::thread::sleep(std::time::Duration::from_millis(80));
                        store.add(ParallelAgentTask {
                            id: id.into(),
                            title: id.into(),
                            objective: String::new(),
                            status: "completed".into(),
                            write_scope: vec![],
                            changed_paths: vec![],
                            depends_on: vec![],
                            blocked_on_deps: vec![],
                            left_elsewhere: Vec::new(),
                        });
                    });
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        let store = ParallelAgentTaskStore::load(&dir);
        assert!(store.get("a").is_some(), "first record was lost: {:?}", store.list());
        assert!(store.get("b").is_some(), "second record was lost: {:?}", store.list());
        assert_eq!(store.list().len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn finished(id: &str, changed: &[&str], deps: &[&str]) -> ParallelAgentTask {
        ParallelAgentTask {
            id: id.into(),
            title: id.into(),
            objective: String::new(),
            status: "completed".into(),
            write_scope: vec![],
            changed_paths: changed.iter().map(|s| s.to_string()).collect(),
            depends_on: deps.iter().map(|s| s.to_string()).collect(),
            blocked_on_deps: vec![],
            left_elsewhere: vec![],
        }
    }

    /// plan/49 M-29: 다른 프로세스가 파일을 고치는 동안은 기다렸다가 다시 읽고 쓴다 — 기다리지 않으면 어느 한쪽의 기록이 사라진다.
    #[test]
    fn records_from_another_process_survive_a_simultaneous_update() {
        let dir = std::env::temp_dir().join(format!("connect-agents-m29-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = ParallelAgentTaskStore::file(&dir);
        // 다른 프로세스: 잠그고 읽은 뒤 한참 있다가 쓴다.
        let other = crate::session::SessionFileLock::acquire_blocking(&file);
        assert!(other.held());
        let mine = {
            let dir = dir.clone();
            std::thread::spawn(move || ParallelAgentTaskStore::update(&dir, |store| store.add(finished("mine", &[], &[]))))
        };
        std::thread::sleep(std::time::Duration::from_millis(400));
        crate::storage::save_json_atomic(&file, &[finished("theirs", &[], &[])]).unwrap();
        drop(other);
        mine.join().unwrap();
        let store = ParallelAgentTaskStore::load(&dir);
        assert!(store.get("mine").is_some() && store.get("theirs").is_some(), "{:?}", store.list());
        let _ = std::fs::remove_dir_all(crate::storage::root(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// plan/49 M-07: 바꾼 것이 없는 작업을 건너뛰어 실제로 이어받은 작업을 찾는다.
    #[test]
    fn nearest_dependencies_look_through_tasks_that_changed_nothing() {
        let changed = |t: &ParallelAgentTask| !t.changed_paths.is_empty();
        let store = ParallelAgentTaskStore {
            tasks: vec![
                finished("a", &["x"], &[]),
                finished("review1", &[], &["a"]),
                finished("review2", &[], &["review1"]),
                finished("b", &["y"], &["a"]),
                finished("both", &[], &["review1", "b"]),
                finished("loop1", &[], &["loop2"]),
                finished("loop2", &[], &["loop1"]),
            ],
        };
        let near = |deps: &[&str]| store.nearest_dependencies(&deps.iter().map(|s| s.to_string()).collect::<Vec<_>>(), changed);
        assert_eq!(near(&["a"]), ["a"]);
        assert_eq!(near(&["review2"]), ["a"], "검토가 둘 이어져도 앞의 작업을 찾는다");
        assert_eq!(near(&["review1", "review2"]), ["a"], "같은 작업은 한 번만");
        assert_eq!(near(&["both"]), ["a", "b"], "갈라진 두 작업은 둘 다");
        assert_eq!(near(&["unknown"]), ["unknown"]);
        assert!(near(&["loop1"]).is_empty(), "순환이어도 끝난다");
    }

    /// plan/44 S-08: 끝난 기록만 상한으로 자르고, 병합 대기·진행 중·누군가 기다리는 기록은 남긴다.
    #[test]
    fn agents_json_prunes_only_old_finished_records() {
        let task = |id: String, status: &str, deps: Vec<String>| ParallelAgentTask {
            id,
            title: String::new(),
            objective: String::new(),
            status: status.into(),
            write_scope: vec![],
            changed_paths: vec![],
            depends_on: deps,
            blocked_on_deps: vec![],
            left_elsewhere: Vec::new(),
        };
        let dir = std::env::temp_dir().join(format!("connect-agents-s08-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        ParallelAgentTaskStore::update(&dir, |store| {
            store.add(task("old-waited-on".into(), "failed", vec![])); // 가장 오래됐지만 아래 작업이 기다린다.
            store.add(task("old-ready".into(), "completed", vec![])); // 병합 대기 — 자르지 않는다.
            for i in 0..(MAX_FINISHED_TASKS + 20) {
                store.add(task(format!("m{i}"), "merged", vec![]));
            }
            store.add(task("waiter".into(), "pending", vec!["old-waited-on".into()]));
        });
        let loaded = ParallelAgentTaskStore::load(&dir);
        let prunable = loaded.list().iter().filter(|t| is_prunable_status(&t.status)).count();
        assert_eq!(prunable, MAX_FINISHED_TASKS, "끝난 것은 상한까지(기다리는 쪽이 필요로 하는 1건 포함)");
        assert!(loaded.get("old-waited-on").is_some(), "기다리는 작업이 있는 의존 기록은 남는다");
        assert!(loaded.get("old-ready").is_some() && loaded.get("waiter").is_some());
        assert!(loaded.get("m0").is_none() && loaded.get("m20").is_none(), "오래된 병합 완료는 사라진다");
        assert!(loaded.get("m21").is_some());
        assert!(loaded.get(&format!("m{}", MAX_FINISHED_TASKS + 19)).is_some(), "최근 것은 남는다");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn task_ready_and_conflict() {
        let mut store = ParallelAgentTaskStore::new();
        store.add(ParallelAgentTask {
            id: "a".into(),
            title: "A".into(),
            objective: String::new(),
            status: "pending".into(),
            write_scope: vec!["src/a.rs".into()],
            changed_paths: vec![],
            depends_on: vec![],
            blocked_on_deps: vec![],
            left_elsewhere: Vec::new(),
        });
        store.add(ParallelAgentTask {
            id: "b".into(),
            title: "B".into(),
            objective: String::new(),
            status: "pending".into(),
            write_scope: vec!["src/b.rs".into()],
            changed_paths: vec![],
            depends_on: vec!["a".into()],
            blocked_on_deps: vec!["a".into()],
            left_elsewhere: Vec::new(),
        });
        // a는 ready, b는 의존 미충족.
        let ready = store.ready_tasks();
        assert_eq!(ready.len(), 1);
        assert_eq!(ready[0].id, "a");
        // a 완료 후 b ready.
        store.set_status("a", "completed");
        let ready2 = store.ready_tasks();
        assert_eq!(ready2.len(), 1);
        assert_eq!(ready2[0].id, "b");
        // 충돌 없음.
        assert!(store.detect_conflicts().is_empty());
    }

    #[test]
    fn task_conflict_detection() {
        let mut store = ParallelAgentTaskStore::new();
        store.add(ParallelAgentTask {
            id: "a".into(),
            title: "A".into(),
            objective: String::new(),
            status: "pending".into(),
            write_scope: vec!["src/shared.rs".into()],
            changed_paths: vec![],
            depends_on: vec![],
            blocked_on_deps: vec![],
            left_elsewhere: Vec::new(),
        });
        store.add(ParallelAgentTask {
            id: "b".into(),
            title: "B".into(),
            objective: String::new(),
            status: "pending".into(),
            write_scope: vec!["src/shared.rs".into(), "src/b.rs".into()],
            changed_paths: vec![],
            depends_on: vec![],
            blocked_on_deps: vec![],
            left_elsewhere: Vec::new(),
        });
        let conflicts = store.detect_conflicts();
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0].2, "src/shared.rs");
    }

    #[test]
    fn task_effective_changed_paths() {
        let t = ParallelAgentTask {
            id: "a".into(),
            title: "A".into(),
            objective: String::new(),
            status: "pending".into(),
            write_scope: vec!["src/a.rs".into()],
            changed_paths: vec!["src/actual.rs".into()],
            depends_on: vec![],
            blocked_on_deps: vec![],
            left_elsewhere: Vec::new(),
        };
        // changed_paths 있음 — 그 값.
        assert_eq!(t.effective_changed_paths(), &vec!["src/actual.rs".to_string()]);
        // changed_paths 없음 — write_scope.
        let t2 = ParallelAgentTask {
            changed_paths: vec![],
            ..t.clone()
        };
        assert_eq!(t2.effective_changed_paths(), &vec!["src/a.rs".to_string()]);
    }

    #[test]
    fn is_pid_alive_rules() {
        assert!(is_pid_alive(1234));
        assert!(!is_pid_alive(0));
    }

    #[test]
    fn release_ready_dependents() {
        let mut store = ParallelAgentTaskStore::new();
        store.add(ParallelAgentTask {
            id: "a".into(),
            title: "A".into(),
            objective: String::new(),
            status: "pending".into(),
            write_scope: vec!["src/a.rs".into()],
            changed_paths: vec![],
            depends_on: vec![],
            blocked_on_deps: vec![],
            left_elsewhere: Vec::new(),
        });
        store.add(ParallelAgentTask {
            id: "b".into(),
            title: "B".into(),
            objective: String::new(),
            status: "pending".into(),
            write_scope: vec!["src/b.rs".into()],
            changed_paths: vec![],
            depends_on: vec!["a".into()],
            blocked_on_deps: vec!["a".into()],
            left_elsewhere: Vec::new(),
        });
        // a 완료 → b 해제.
        let released = store.mark_task_completed("a");
        assert_eq!(released, vec!["b"]);
        let b = store.get("b").unwrap();
        assert!(b.blocked_on_deps.is_empty());
    }

    #[test]
    fn mark_task_failed_propagates() {
        let mut store = ParallelAgentTaskStore::new();
        store.add(ParallelAgentTask {
            id: "a".into(),
            title: "A".into(),
            objective: String::new(),
            status: "pending".into(),
            write_scope: vec!["src/a.rs".into()],
            changed_paths: vec![],
            depends_on: vec![],
            blocked_on_deps: vec![],
            left_elsewhere: Vec::new(),
        });
        store.add(ParallelAgentTask {
            id: "b".into(),
            title: "B".into(),
            objective: String::new(),
            status: "pending".into(),
            write_scope: vec!["src/b.rs".into()],
            changed_paths: vec![],
            depends_on: vec!["a".into()],
            blocked_on_deps: vec!["a".into()],
            left_elsewhere: Vec::new(),
        });
        // a 실패 → b도 실패.
        let failed = store.mark_task_failed("a", "error");
        assert_eq!(failed, vec!["a", "b"]);
        assert_eq!(store.get("b").unwrap().status, "failed");
    }
}
