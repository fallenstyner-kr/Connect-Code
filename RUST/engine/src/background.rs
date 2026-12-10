//! 백그라운드 작업 · 워커 — 원본 `src/engine/runtime` 의 `BackgroundTaskQueue`/`BackgroundWorker`/`WorkerTaskStore`/`InProcessTeammateTask` 핵심.
//!
//! `worker_task` 도구 3종이 쓰는 저장소:
//! - `WorkerTaskStore` — `.connect-code/workers.json` 에 작업 기록.
//! - 상태: `pending` → `running`(출력 추가 시) → `stopped`.
//! - `worker_task` — 작업 생성(또는 목록).
//! - `worker_task_output` — 출력 추가(pending→running 전환).
//! - `worker_task_stop` — 중지.
//!
//! 원본은 별도 워커 프로세스를 돌리지만, 여기서는 **기록 저장소 + 상태 전이**
//! 핵심만 재구현한다(실행은 `delegate_task`/`run_subagent` 가 담당).

use serde_json::{json, Value};
use std::path::Path;

/// 작업 상태.
pub const PENDING: &str = "pending";
pub const RUNNING: &str = "running";
pub const STOPPED: &str = "stopped";
/// 완료 — 워커가 정상 종료.
pub const COMPLETED: &str = "completed";
/// 실패 — 워커가 오류로 종료.
pub const FAILED: &str = "failed";

/// 취소 등록소 — 원본 `CancellationRegistry`.
/// `id` → 취소 플래그. 워커가 매 출력에서 확인한다.
pub struct CancellationRegistry {
    flags: std::collections::HashMap<String, std::sync::Arc<std::sync::atomic::AtomicBool>>,
}

impl CancellationRegistry {
    pub fn new() -> Self {
        CancellationRegistry {
            flags: std::collections::HashMap::new(),
        }
    }

    /// `id` 등록 — `Arc<AtomicBool>` 핸들 반환(워커가 공유).
    pub fn register(&mut self, id: &str) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
        let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.flags.insert(id.to_string(), flag.clone());
        flag
    }

    /// `id` 취소.
    pub fn cancel(&self, id: &str) -> bool {
        self.flags
            .get(id)
            .map(|f| {
                f.store(true, std::sync::atomic::Ordering::SeqCst);
                true
            })
            .unwrap_or(false)
    }

    /// `id` 취소 여부.
    pub fn is_cancelled(&self, id: &str) -> bool {
        self.flags
            .get(id)
            .map(|f| f.load(std::sync::atomic::Ordering::SeqCst))
            .unwrap_or(false)
    }

    /// 활성(미종료) 작업 id 목록.
    pub fn active(&self) -> Vec<String> {
        self.flags.keys().cloned().collect()
    }

    /// `id` 제거(완료 시).
    pub fn remove(&mut self, id: &str) {
        self.flags.remove(id);
    }
}

impl Default for CancellationRegistry {
    fn default() -> Self {
        Self::new()
    }
}

/// 백그라운드 작업 큐 — 원본 `BackgroundTaskQueue`.
/// `worker_task` 저장소 위에 **실행**을 얹는다: 워커 스레드로 `runner` 를 돌리고
/// 출력을 저장소에 붙인다. 취소는 `CancellationRegistry` 로.
pub struct BackgroundTaskQueue {
    pub store: WorkerTaskStore,
    pub cancellations: CancellationRegistry,
    /// 워커 생존 감시 — 원본 `WorkerHeartbeat`. 워커는 실행 내내 하트비트를 갱신하고
    /// 끝나면 등록을 지운다. 임계 시간을 넘기면 stale(죽은 것)로 본다.
    /// 스레드가 같이 쓰므로 잠금으로 감싼다.
    pub heartbeats: std::sync::Arc<std::sync::Mutex<crate::worker_heartbeat::WorkerHeartbeats>>,
}

/// 원본 `backgroundTasks.staleTimeoutMs` 기본값 (30분).
const STALE_AFTER: std::time::Duration = std::time::Duration::from_secs(1800);

fn heartbeats() -> std::sync::Arc<std::sync::Mutex<crate::worker_heartbeat::WorkerHeartbeats>> {
    std::sync::Arc::new(std::sync::Mutex::new(
        crate::worker_heartbeat::WorkerHeartbeats::new(STALE_AFTER),
    ))
}

impl BackgroundTaskQueue {
    pub fn new(workspace: &Path) -> Self {
        BackgroundTaskQueue {
            store: WorkerTaskStore::new(workspace),
            cancellations: CancellationRegistry::new(),
            heartbeats: heartbeats(),
        }
    }

    pub fn load(workspace: &Path) -> Self {
        BackgroundTaskQueue {
            store: WorkerTaskStore::load(workspace),
            cancellations: CancellationRegistry::new(),
            heartbeats: heartbeats(),
        }
    }

    /// `id` 작업을 백그라운드로 실행 — 원본 `BackgroundWorker`.
    /// `runner(id, prompt, cancelled) -> Vec<String>` — 출력 줄. 워커 스레드에서 실행.
    /// 즉시 `id` 반환(비동기). 완료/취소 시 상태 전이 + 저장.
    pub fn spawn<F>(&mut self, id: &str, prompt: &str, runner: F) -> String
    where
        F: FnOnce(String, String, std::sync::Arc<std::sync::atomic::AtomicBool>) -> Vec<String>
          + Send
          + 'static,
    {
        let flag = self.cancellations.register(id);
        self.heartbeats.lock().unwrap_or_else(|e| e.into_inner()).beat(id);
        // 저장소 상태 running.
        if let Some(t) = self.store.tasks.iter_mut().find(|t| &t.id == id) {
            t.status = RUNNING.into();
        }
        self.store.save();
        let workspace = self.store.workspace.clone();
        let id_owned = id.to_string();
        let prompt_owned = prompt.to_string();
        let heartbeats = self.heartbeats.clone();
        std::thread::spawn(move || {
            let cancelled = flag.clone();
            let outputs = runner(id_owned.clone(), prompt_owned, cancelled.clone());
            // 결과를 저장소에 반영 — 읽기·수정·쓰기를 한 잠금 안에서 (E-5).
            WorkerTaskStore::update(&workspace, |store| {
                if let Some(t) = store.tasks.iter_mut().find(|t| t.id == id_owned) {
                    t.output.extend(outputs);
                    t.status = if cancelled.load(std::sync::atomic::Ordering::SeqCst) {
                        STOPPED.into()
                    } else {
                        COMPLETED.into()
                    };
                }
                store.save();
            });
            // 워커가 끝났다 — 생존 감시 대상에서 뺀다.
            heartbeats.lock().unwrap_or_else(|e| e.into_inner()).remove(&id_owned);
        });
        id.to_string()
    }

    /// `id` 작업 상태 + 출력 — `background_output`.
    pub fn status_of(&self, id: &str) -> Option<Value> {
        self.store.get(id).map(|t| {
            json!({
                "id": t.id,
                "title": t.title,
                "status": t.status,
                "output": t.output,
                "stale": self.heartbeats.lock().unwrap_or_else(|e| e.into_inner()).is_stale(id),
            })
        })
    }

    /// 워커 생존 보고 — 원본 하트비트. 워커가 일을 진행할 때마다 불러야 하며,
    /// 이를 안 부른 워커는 `STALE_AFTER` 뒤에 stale 로 잡힌다.
    pub fn beat(&mut self, id: &str) {
        self.heartbeats.lock().unwrap_or_else(|e| e.into_inner()).beat(id);
    }

    /// `id` 취소 — `background_cancel`. 실행 중이면 플래그, 이미 종료면 상태만.
    pub fn cancel(&mut self, id: &str) -> bool {
        let known = self.store.get(id).is_some();
        let cancelled = self.cancellations.cancel(id);
        if known && !cancelled {
            // 이미 종료(플래그 없음) — 상태만 stopped 로.
            self.store.stop(id);
        }
        known
    }
}

static WORKER_STORE_LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();

fn worker_store_lock() -> std::sync::MutexGuard<'static, ()> {
    WORKER_STORE_LOCK
        .get_or_init(|| std::sync::Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn atomic_write_json(path: &Path, raw: &str) {
    let tmp = path.with_extension(format!(
        "tmp.{}.{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    if std::fs::write(&tmp, raw).is_ok() {
        if std::fs::rename(&tmp, path).is_err() {
            let _ = std::fs::remove_file(path);
            if std::fs::rename(&tmp, path).is_err() {
                let _ = std::fs::write(path, raw);
                let _ = std::fs::remove_file(&tmp);
            }
        }
    }
}

/// 한 워커 작업 — 원본 `WorkerTaskStore` 의 기록.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct WorkerTask {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub prompt: String,
    #[serde(default = "default_wt_status")]
    pub status: String,
    /// 누적 출력.
    #[serde(default)]
    pub output: Vec<String>,
}

fn default_wt_status() -> String {
    PENDING.into()
}

/// 워커 작업 저장소 — `.connect-code/workers.json`.
pub struct WorkerTaskStore {
    tasks: Vec<WorkerTask>,
    workspace: std::path::PathBuf,
    /// `update` 가 이미 `WORKER_STORE_LOCK` 을 쥐고 있다 — `save` 가 다시 잠그면 교착이다.
    lock_held: bool,
}

impl WorkerTaskStore {
    pub fn load(workspace: &Path) -> Self {
        let path = crate::storage::root(&workspace).join("workers.json");
        let tasks: Vec<WorkerTask> = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
        WorkerTaskStore {
            tasks,
            workspace: workspace.to_path_buf(),
            lock_held: false,
        }
    }

    pub fn new(workspace: &Path) -> Self {
        WorkerTaskStore {
            tasks: Vec::new(),
            workspace: workspace.to_path_buf(),
            lock_held: false,
        }
    }

    /// 읽기 → 수정 → 저장을 **한 잠금 안에서** 한다 (E-5, QA 3차 2026-12-03).
    /// 예전엔 `load`(잠금 없음) → 수정 → `save`(쓰기만 잠금) 였다 — 백그라운드 위임 둘이
    /// 거의 동시에 끝나면 늦게 저장하는 쪽이 낡은 스냅샷으로 먼저 끝난 쪽의 완료 기록을
    /// 덮어써, 이미 끝난 작업이 영구 "running" 으로 남았다. `f` 안의 `save` 는 다시 잠그지 않는다.
    pub fn update<R>(workspace: &Path, f: impl FnOnce(&mut WorkerTaskStore) -> R) -> R {
        let _guard = worker_store_lock();
        let mut store = WorkerTaskStore::load(workspace);
        store.lock_held = true;
        f(&mut store)
    }

    /// 새 작업 생성 — `worker_task`. id 없으면 자동 부여.
    pub fn create(&mut self, title: &str, prompt: &str) -> String {
        let id = uuid::Uuid::new_v4().simple().to_string();
        self.tasks.push(WorkerTask {
            id: id.clone(),
            title: title.to_string(),
            prompt: prompt.to_string(),
            status: PENDING.into(),
            output: Vec::new(),
        });
        self.save();
        id
    }

    pub fn get(&self, id: &str) -> Option<&WorkerTask> {
        self.tasks.iter().find(|t| t.id == id)
    }

    /// 출력 추가 — `worker_task_output`. `pending` → `running` 전환.
    pub fn append_output(&mut self, id: &str, text: &str) -> bool {
        if let Some(t) = self.tasks.iter_mut().find(|t| t.id == id) {
            if t.status == PENDING {
                t.status = RUNNING.into();
            }
            t.output.push(text.to_string());
            self.save();
            true
        } else {
            false
        }
    }

    /// 중지 — `worker_task_stop`.
    pub fn stop(&mut self, id: &str) -> bool {
        if let Some(t) = self.tasks.iter_mut().find(|t| t.id == id) {
            t.status = STOPPED.into();
            self.save();
            true
        } else {
            false
        }
    }

    /// 완료/실패 기록 — 백그라운드 실행이 끝난 후 상태와 최종 출력을 갱신한다.
    pub fn complete(&mut self, id: &str, ok: bool, final_output: &str) -> bool {
        if let Some(t) = self.tasks.iter_mut().find(|t| t.id == id) {
            if t.status == STOPPED {
                return true;
            }
            t.status = if ok { COMPLETED } else { FAILED }.into();
            if !final_output.is_empty() {
                t.output.push(final_output.to_string());
            }
            self.save();
            true
        } else {
            false
        }
    }

    /// 목록 — `worker_task` (title/prompt 없으면).
    pub fn list(&self) -> Value {
        json!({
            "tasks": self.tasks.iter().map(|t| json!({
                "id": t.id,
                "title": t.title,
                "status": t.status,
                "outputLines": t.output.len(),
            })).collect::<Vec<_>>()
        })
    }

    /// 한 작업의 전체 출력.
    pub fn output_of(&self, id: &str) -> Vec<String> {
        self.get(id).map(|t| t.output.clone()).unwrap_or_default()
    }

    pub fn save(&self) {
        // `update` 안이면 잠금을 이미 쥐고 있다.
        let _guard = (!self.lock_held).then(worker_store_lock);
        let dir = crate::storage::root(&self.workspace);
        if std::fs::create_dir_all(&dir).is_ok() {
            if let Ok(raw) = serde_json::to_string_pretty(&self.tasks) {
                atomic_write_json(&dir.join("workers.json"), &raw);
            }
        }
    }
}

/// 도구 실행 — `worker_task` · `worker_task_output` · `worker_task_stop`.
/// `(ok, result, message)`.
pub fn run_tool(name: &str, input: &Value, workspace: &Path) -> (bool, Value, String) {
    // E-5: 도구 하나의 읽기·수정·저장을 한 잠금 안에서 (`WorkerTaskStore::update`).
    WorkerTaskStore::update(workspace, |store| run_tool_on(name, input, store))
}

fn run_tool_on(name: &str, input: &Value, store: &mut WorkerTaskStore) -> (bool, Value, String) {
    match name {
        "worker_task" => {
            let title = input["title"].as_str().unwrap_or("");
            let prompt = input["prompt"].as_str().unwrap_or("");
            if title.is_empty() {
                // 목록.
                (true, store.list(), "worker task list".into())
            } else {
                let id = store.create(title, prompt);
                (
                    true,
                    json!({ "id": id, "status": PENDING }),
                    format!("worker task created: {id}"),
                )
            }
        }
        "worker_task_output" => {
            let id = input["id"].as_str().unwrap_or("");
            let text = input["text"].as_str().unwrap_or("");
            if !text.is_empty() {
                if !store.append_output(id, text) {
                    return (false, json!({}), format!("unknown worker task: {id}"));
                }
                let t = store.get(id).unwrap();
                (
                    true,
                    json!({
                        "id": t.id,
                        "title": t.title,
                        "status": t.status,
                        "output": t.output,
                        "outputLines": t.output.len(),
                    }),
                    "output appended".into(),
                )
            } else {
                match store.get(id) {
                    Some(t) => (
                        true,
                        json!({
                            "id": t.id,
                            "title": t.title,
                            "status": t.status,
                            "output": t.output,
                            "outputLines": t.output.len(),
                        }),
                        "worker output".into(),
                    ),
                    None => (false, json!({}), format!("unknown worker task: {id}")),
                }
            }
        }
        "worker_task_stop" => {
            let id = input["id"].as_str().unwrap_or("");
            if store.stop(id) {
                (true, json!({ "id": id, "status": STOPPED }), "worker task stopped".into())
            } else {
                (false, json!({}), format!("unknown worker task: {id}"))
            }
        }
        // background_* — 원본 `backgroundDelegationTools`. 워커 실행 상태·취소.
        "background_output" => {
            let id = input["id"].as_str().unwrap_or("");
            match store.get(id) {
                Some(t) => (
                    true,
                    json!({
                        "id": t.id,
                        "title": t.title,
                        "status": t.status,
                        "output": t.output,
                    }),
                    "background status".into(),
                ),
                None => (false, json!({}), format!("unknown background task: {id}")),
            }
        }
        "background_cancel" => {
            let id = input["id"].as_str().unwrap_or("");
            if store.stop(id) {
                (true, json!({ "id": id, "status": STOPPED }), "background task cancelled".into())
            } else {
                (false, json!({}), format!("unknown background task: {id}"))
            }
        }
        _ => (false, json!({}), format!("unknown worker tool: {name}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_and_list() {
        let dir = std::env::temp_dir().join(format!("connect-worker-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let mut s = WorkerTaskStore::new(&dir);
        let id = s.create("task", "do x");
        assert_eq!(s.get(&id).unwrap().status, PENDING);
        let list = s.list();
        assert_eq!(list["tasks"].as_array().unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn output_transitions_to_running() {
        let dir = std::env::temp_dir().join(format!("connect-worker2-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let mut s = WorkerTaskStore::new(&dir);
        let id = s.create("t", "p");
        assert!(s.append_output(&id, "line1"));
        assert_eq!(s.get(&id).unwrap().status, RUNNING);
        assert_eq!(s.output_of(&id), vec!["line1".to_string()]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stop_sets_stopped() {
        let dir = std::env::temp_dir().join(format!("connect-worker3-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let mut s = WorkerTaskStore::new(&dir);
        let id = s.create("t", "p");
        assert!(s.stop(&id));
        assert_eq!(s.get(&id).unwrap().status, STOPPED);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_tool_roundtrip() {
        let dir = std::env::temp_dir().join(format!("connect-worker4-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let (ok, r, _) = run_tool("worker_task", &json!({ "title": "t", "prompt": "p" }), &dir);
        assert!(ok);
        let id = r["id"].as_str().unwrap().to_string();
        let (ok2, r2, _) = run_tool("worker_task_output", &json!({ "id": id, "text": "out" }), &dir);
        assert!(ok2);
        assert_eq!(r2["status"], RUNNING);
        let (ok3, r3, _) = run_tool("worker_task_stop", &json!({ "id": id }), &dir);
        assert!(ok3);
        assert_eq!(r3["status"], STOPPED);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// E-5(QA 3차 2026-12-03): 두 작업이 거의 동시에 끝나도 두 완료 기록이 모두 남아야 한다.
    /// 수정 단계 안에서 일부러 잠시 쉬어 경쟁 구간을 넓힌다 — 예전 load→수정→save(쓰기만 잠금)
    /// 방식이면 늦게 저장하는 쪽이 낡은 스냅샷으로 다른 쪽 완료를 "running" 으로 되돌린다.
    #[test]
    fn e5_concurrent_completions_are_not_lost() {
        let dir = std::env::temp_dir().join(format!("connect-worker-e5-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let (a, b) = WorkerTaskStore::update(&dir, |s| {
            let a = s.create("a", "p");
            let b = s.create("b", "p");
            s.append_output(&a, "start");
            s.append_output(&b, "start");
            (a, b)
        });
        let handles: Vec<_> = [a.clone(), b.clone()]
            .into_iter()
            .map(|id| {
                let dir = dir.clone();
                std::thread::spawn(move || {
                    WorkerTaskStore::update(&dir, |s| {
                        // 읽은 뒤 · 저장 전 — 다른 스레드가 끼어들 틈.
                        std::thread::sleep(std::time::Duration::from_millis(80));
                        assert!(s.complete(&id, true, "done"));
                    });
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        let s = WorkerTaskStore::load(&dir);
        assert_eq!(s.get(&a).unwrap().status, COMPLETED, "first completion was lost");
        assert_eq!(s.get(&b).unwrap().status, COMPLETED, "second completion was lost");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unknown_task_fails() {
        let dir = std::env::temp_dir().join(format!("connect-worker5-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let (ok, _, msg) = run_tool("worker_task_output", &json!({ "id": "nope", "text": "x" }), &dir);
        assert!(!ok);
        assert!(msg.contains("unknown"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn wait_status(dir: &std::path::Path, id: &str, want: &str) -> bool {
        for _ in 0..200 {
            let s = WorkerTaskStore::load(dir);
            if s.get(id).map(|t| t.status.as_str()) == Some(want) {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        false
    }

    #[test]
    fn cancellation_registry() {
        let mut reg = CancellationRegistry::new();
        let _flag = reg.register("a");
        assert!(!reg.is_cancelled("a"));
        assert!(reg.cancel("a"));
        assert!(reg.is_cancelled("a"));
        assert!(!reg.cancel("nope"));
        // 미등록 키 (위 cancel) 는 false — 조용히 넘긴다. is_cancelled 도 같게 false.
        assert!(!reg.is_cancelled("nope"));
        // 중복 등록 — 같은 id 를 다시 register 하면 **두 번째 flag 가 그 자리를 덮는다**
        // (insert 규약, 코드가 정본: 문서에 중복 등록 동작이 명시되지 않았다).
        // 첫 flag 는 이미 버려지므로 취소해도 active 에 남지 않는다.
        let first = reg.register("dup");
        let _second = reg.register("dup");
        first.store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(!reg.is_cancelled("dup"), "두 번째 등록이 이기므로 첫 flag 의 취소는 안 반영된다");
        // active() 는 HashMap 키 순서 그대로 (정렬 보장 없음) — 순서 무관하게 비교.
        let mut active = reg.active();
        active.sort();
        assert_eq!(active, vec!["a".to_string(), "dup".to_string()]);
        reg.remove("dup");
        reg.remove("a");
        assert!(reg.active().is_empty());
    }

    #[test]
    fn queue_spawn_runs_and_completes() {
        let dir = std::env::temp_dir().join(format!("connect-bg-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let mut q = BackgroundTaskQueue::new(&dir);
        let id = q.store.create("bg task", "do work");
        q.spawn(&id, "do work", |_id, _prompt, _c| vec!["step1".into(), "step2".into()]);
        // 워커 스레드가 완료 — 상태 completed + 출력 2줄.
        assert!(wait_status(&dir, &id, COMPLETED), "not completed");
        let s = WorkerTaskStore::load(&dir);
        let t = s.get(&id).unwrap();
        assert_eq!(t.output, vec!["step1".to_string(), "step2".to_string()]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 배선 검증 — spawn 은 하트비트를 등록하고 완료 시 해제한다 (`background_output` 가 stale 을 실어 보낸다).
    #[test]
    fn spawn_registers_and_releases_heartbeat() {
        let dir = std::env::temp_dir().join(format!("connect-hb-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let mut q = BackgroundTaskQueue::new(&dir);
        let id = q.store.create("hb task", "p");
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        q.spawn(&id, "p", move |_id, _p, _c| {
            let _ = rx.recv();
            vec![]
        });
        assert!(q.heartbeats.lock().unwrap_or_else(|e| e.into_inner()).len() == 1, "spawn must register a heartbeat");
        assert!(!q.heartbeats.lock().unwrap_or_else(|e| e.into_inner()).is_stale(&id));
        // 하트비트 갱신 — stale 아님.
        q.beat(&id);
        assert!(q.status_of(&id).unwrap()["stale"] == json!(false));
        // 워커가 끝나면 감시에서 빠진다.
        tx.send(()).unwrap();
        assert!(wait_status(&dir, &id, COMPLETED), "not completed");
        assert_eq!(q.heartbeats.lock().unwrap_or_else(|e| e.into_inner()).len(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn queue_spawn_cancellation() {
        let dir = std::env::temp_dir().join(format!("connect-bg2-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let mut q = BackgroundTaskQueue::new(&dir);
        let id = q.store.create("bg cancel", "p");
        // 워커가 취소 플래그를 확인하고 중단.
        q.spawn(&id, "p", |_id, _prompt, c| {
            if c.load(std::sync::atomic::Ordering::SeqCst) {
                vec!["aborted".into()]
            } else {
                vec!["full".into()]
            }
        });
        // 즉시 취소 — 워커가 확인하면 stopped.
        q.cancel(&id);
        assert!(q.cancellations.is_cancelled(&id));
        // stopped 또는 completed(경쟁) — 둘 다 합법. stopped 이면 aborted 출력.
        assert!(wait_status(&dir, &id, STOPPED) || wait_status(&dir, &id, COMPLETED));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn background_output_and_cancel_tools() {
        let dir = std::env::temp_dir().join(format!("connect-bg3-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let (ok, r, _) = run_tool("worker_task", &json!({ "title": "t", "prompt": "p" }), &dir);
        assert!(ok);
        let id = r["id"].as_str().unwrap().to_string();
        // background_output — 상태·출력.
        let (ok2, r2, _) = run_tool("background_output", &json!({ "id": id }), &dir);
        assert!(ok2);
        assert_eq!(r2["status"], PENDING);
        // background_cancel — stopped.
        let (ok3, r3, _) = run_tool("background_cancel", &json!({ "id": id }), &dir);
        assert!(ok3);
        assert_eq!(r3["status"], STOPPED);
        // unknown.
        let (ok4, _, msg) = run_tool("background_output", &json!({ "id": "nope" }), &dir);
        assert!(!ok4);
        assert!(msg.contains("unknown"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn worker_task_output_empty_text_reads_without_mutating() {
        let dir = std::env::temp_dir().join(format!("connect-wt-read-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (ok, r, _) = run_tool("worker_task", &json!({ "title": "t", "prompt": "p" }), &dir);
        assert!(ok);
        let id = r["id"].as_str().unwrap().to_string();
        let (ok2, r2, _) = run_tool("worker_task_output", &json!({ "id": id, "text": "line-1" }), &dir);
        assert!(ok2);
        assert_eq!(r2["output"], json!(["line-1"]));
        // Empty text read must NOT push "" or change outputLines.
        let (ok3, r3, _) = run_tool("worker_task_output", &json!({ "id": id, "text": "" }), &dir);
        assert!(ok3);
        assert_eq!(r3["output"], json!(["line-1"]));
        assert_eq!(r3["outputLines"], json!(1));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
