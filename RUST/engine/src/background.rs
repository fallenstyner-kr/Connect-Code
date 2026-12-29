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
/// 실행하던 프로세스가 사라져 끝을 알 수 없는 작업.
pub const INTERRUPTED: &str = "interrupted";

/// `workers.json` 에 남기는 끝난 작업의 수 — 상주 엔진에서 파일이 끝없이 커지지 않게(plan/44 S-08). 진행 중·대기 중은 자르지 않는다.
const MAX_FINISHED_WORKERS: usize = 200;
/// 한 작업의 출력에 남기는 줄 수(최근 것). 넘으면 맨 앞 줄이 잘렸음을 알린다.
const MAX_OUTPUT_LINES: usize = 200;
const OUTPUT_TRIMMED_MARK: &str = "…(earlier output trimmed)";

fn is_finished_status(status: &str) -> bool {
    matches!(status, COMPLETED | FAILED | STOPPED | INTERRUPTED)
}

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

/// Z-10(plan/33): **시험에서만 쓰이는 큐다.** 실제 백그라운드 위임은 `tools::spawn_background_delegate` 가 자체 구현으로 하며(패닉 격리 `catch_unwind` 포함),
/// 이 큐의 `spawn` 은 러너가 패닉하면 작업을 `running` 으로 영구히 남긴다(격리 없음). 제품 경로에 연결하려면 먼저 러너 패닉을 격리해 완료로 기록해야 한다.
/// 백그라운드 작업 큐 — 원본 `BackgroundTaskQueue`.
/// `worker_task` 저장소 위에 **실행**을 얹는다: 워커 스레드로 `runner` 를 돌리고
/// 출력을 저장소에 붙인다. 취소는 `CancellationRegistry` 로.
pub struct BackgroundTaskQueue {
    pub store: WorkerTaskStore,
    pub cancellations: CancellationRegistry,
}

impl BackgroundTaskQueue {
    pub fn new(workspace: &Path) -> Self {
        BackgroundTaskQueue {
            store: WorkerTaskStore::new(workspace),
            cancellations: CancellationRegistry::new(),
        }
    }

    pub fn load(workspace: &Path) -> Self {
        BackgroundTaskQueue {
            store: WorkerTaskStore::load(workspace),
            cancellations: CancellationRegistry::new(),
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
        // 저장소 상태 running.
        if let Some(t) = self.store.tasks.iter_mut().find(|t| &t.id == id) {
            t.status = RUNNING.into();
            t.owner_pid = Some(std::process::id());
        }
        self.store.save();
        let workspace = self.store.workspace.clone();
        let id_owned = id.to_string();
        let prompt_owned = prompt.to_string();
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
            })
        })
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

/// Q-09: 공용 원자적 쓰기로 — 예전 자체 구현은 교체가 안 되면 원본을 먼저 지운 뒤 비원자 쓰기로 되돌아갔고, 임시 파일 쓰기가
/// 실패하면 반쪽 임시 파일을 남겼다. 저장 실패는 프로세스당 한 번 stderr 로 알린다.
fn atomic_write_json(path: &Path, raw: &str) {
    if let Err(e) = crate::storage::atomic_write(path, raw.as_bytes()) {
        crate::storage::warn_save_failed_once(&path.display().to_string(), &e.to_string());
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
    /// 이 작업을 실행 중인 엔진 프로세스 — 실행한 작업에만 있다.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_pid: Option<u32>,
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
    fn file(workspace: &Path) -> std::path::PathBuf {
        crate::storage::root(workspace).join("workers.json")
    }

    pub fn load(workspace: &Path) -> Self {
        let path = Self::file(workspace);
        // 손상된 파일은 `.corrupt-*.bak` 로 보관하고 빈 목록으로 시작한다(다음 저장이 원본을 덮어 소실되지 않게).
        let mut tasks: Vec<WorkerTask> = crate::storage::read_json_or_backup(&path);
        // 실행하던 프로세스가 끝났으면 `running` 이 아니다(plan/46 K-11). 주인이 적히지 않은 예전 기록은 건드리지 않는다.
        for t in &mut tasks {
            if matches!(t.status.as_str(), PENDING | RUNNING) && t.owner_pid.is_some_and(|pid| !crate::p18_compact::is_os_pid_alive(pid)) {
                t.status = INTERRUPTED.into();
            }
        }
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
    ///
    /// 같은 폴더를 연 다른 프로세스(CLI · 데스크톱)도 이 파일을 고친다 — 파일 잠금을 함께 잡고 그 안에서 다시 읽는다.
    pub fn update<R>(workspace: &Path, f: impl FnOnce(&mut WorkerTaskStore) -> R) -> R {
        let _guard = worker_store_lock();
        let _file = crate::session::lock_shared_state(&Self::file(workspace));
        let mut store = WorkerTaskStore::load(workspace);
        store.lock_held = true;
        f(&mut store)
    }

    /// 프로세스 `pid` 가 뒤에서 돌리는 작업이 남아 있는가 — 그 프로세스를 끄면 함께 사라진다.
    pub fn has_work_of(&self, pid: u32) -> bool {
        self.tasks.iter().any(|t| t.owner_pid == Some(pid) && matches!(t.status.as_str(), PENDING | RUNNING))
    }

    /// 끝나지 않은 `id` 를 다른 프로세스가 돌리고 있으면 그 프로세스 — 여기서는 멈출 수 없다.
    pub fn running_elsewhere(&self, id: &str) -> Option<u32> {
        let owner = self.get(id).filter(|t| matches!(t.status.as_str(), PENDING | RUNNING))?.owner_pid?;
        (owner != std::process::id()).then_some(owner)
    }

    /// 모든 작업의 상태와 출력 줄 수 — 둘을 견주면 그사이 새 소식이 있었는지 안다.
    fn progress(&self) -> Vec<(String, String, usize)> {
        self.tasks.iter().map(|t| (t.id.clone(), t.status.clone(), t.output.len())).collect()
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
            owner_pid: None,
        });
        self.save();
        id
    }

    /// 이 프로세스가 `id` 를 실행한다고 적는다.
    pub fn claim(&mut self, id: &str) {
        if let Some(t) = self.tasks.iter_mut().find(|t| t.id == id) {
            t.owner_pid = Some(std::process::id());
            self.save();
        }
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

    /// 중지 — `worker_task_stop`. **이미 끝난**(completed/failed/stopped) 작업은 상태를 바꾸지 않는다 —
    /// 끝난 기록을 "stopped" 로 덮으면 결과를 확인하는 모델이 완료된 작업을 중단된 것으로 오인한다(plan/44 S-07).
    /// 알 수 없는 id 만 `false`. 실제 상태는 `get(id)` 로 본다.
    pub fn stop(&mut self, id: &str) -> bool {
        if let Some(t) = self.tasks.iter_mut().find(|t| t.id == id) {
            if is_finished_status(&t.status) {
                return true;
            }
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
            // 중지한 작업은 중지로 남지만, 하던 일을 저장한 브랜치 이름이 든 마지막 보고는 버리지 않는다.
            if t.status != STOPPED {
                t.status = if ok { COMPLETED } else { FAILED }.into();
            }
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

    /// 보존 상한을 넘으면 자른 사본(없으면 `None`) — 끝난 작업은 최근 `MAX_FINISHED_WORKERS` 개, 출력은 최근 `MAX_OUTPUT_LINES` 줄.
    fn pruned(&self) -> Option<Vec<WorkerTask>> {
        let finished = self.tasks.iter().filter(|t| is_finished_status(&t.status)).count();
        let too_long = self.tasks.iter().any(|t| t.output.len() > MAX_OUTPUT_LINES);
        if finished <= MAX_FINISHED_WORKERS && !too_long {
            return None;
        }
        let mut drop_finished = finished.saturating_sub(MAX_FINISHED_WORKERS);
        let mut out = Vec::with_capacity(self.tasks.len());
        for t in &self.tasks {
            // 앞(오래된) 것부터 끝난 작업을 버린다.
            if drop_finished > 0 && is_finished_status(&t.status) {
                drop_finished -= 1;
                continue;
            }
            let mut t = t.clone();
            if t.output.len() > MAX_OUTPUT_LINES {
                let cut = t.output.len() - (MAX_OUTPUT_LINES - 1);
                t.output.drain(..cut);
                t.output.insert(0, OUTPUT_TRIMMED_MARK.to_string());
            }
            out.push(t);
        }
        Some(out)
    }

    pub fn save(&self) {
        // `update` 안이면 잠금을 이미 쥐고 있다.
        let path = Self::file(&self.workspace);
        let _guard = (!self.lock_held).then(|| (worker_store_lock(), crate::session::lock_shared_state(&path)));
        if path.parent().is_some_and(|dir| std::fs::create_dir_all(dir).is_ok()) {
            let pruned = self.pruned();
            if let Ok(raw) = serde_json::to_string_pretty(pruned.as_deref().unwrap_or(&self.tasks)) {
                atomic_write_json(&path, &raw);
            }
        }
    }
}

/// 도구 실행 — `worker_task` · `worker_task_output` · `worker_task_stop`.
/// `(ok, result, message)`.
pub fn run_tool(name: &str, input: &Value, workspace: &Path) -> (bool, Value, String) {
    if name == "background_output" {
        return run_tool_on(name, input, &mut WorkerTaskStore::load(workspace));
    }
    // E-5: 도구 하나의 읽기·수정·저장을 한 잠금 안에서 (`WorkerTaskStore::update`).
    WorkerTaskStore::update(workspace, |store| run_tool_on(name, input, store))
}

/// 아직 도는 작업 `id` 의 소식을 `limit` 까지 기다린다 — 새 출력이 나오거나, 끝나거나, 이 폴더의 다른 작업에 소식이 있으면
/// 바로 돌아온다. 기다리지 않았으면(끝난 작업 · 모르는 id · 돌리는 프로세스가 적히지 않은 기록) `false`.
/// `wrapping_up` 은 중지한 작업이 아직 하던 일을 저장하는 중인지다.
pub fn wait_for_news(workspace: &Path, id: &str, limit: std::time::Duration, wrapping_up: impl Fn() -> bool) -> bool {
    let waits = |store: &WorkerTaskStore| {
        store.get(id).is_some_and(|t| match t.status.as_str() {
            PENDING | RUNNING => t.owner_pid.is_some(),
            STOPPED => wrapping_up(),
            _ => false,
        })
    };
    let file = WorkerTaskStore::file(workspace);
    let mut stamp = crate::storage::file_stamp(&file);
    let mut store = WorkerTaskStore::load(workspace);
    if !waits(&store) {
        return false;
    }
    let before = store.progress();
    let started = std::time::Instant::now();
    let mut read_at = started;
    while started.elapsed() < limit {
        std::thread::sleep(std::time::Duration::from_millis(200).min(limit));
        // 돌리던 프로세스가 죽으면 파일은 그대로다 — 가끔은 바뀌지 않았어도 다시 읽는다.
        let now = crate::storage::file_stamp(&file);
        if now != stamp || read_at.elapsed() >= std::time::Duration::from_secs(5) {
            (stamp, read_at) = (now, std::time::Instant::now());
            store = WorkerTaskStore::load(workspace);
        }
        if store.progress() != before || !waits(&store) {
            break;
        }
    }
    true
}

/// 중지 응답 — 실제 상태를 알린다. 이미 끝난 작업이면 끝난 그대로라고 알린다(`stop` 이 바꾸지 않았다).
fn stop_reply(store: &WorkerTaskStore, id: &str, stopped_message: &str) -> (bool, Value, String) {
    let status = store.get(id).map(|t| t.status.clone()).unwrap_or_else(|| STOPPED.to_string());
    if status == STOPPED {
        (true, json!({ "id": id, "status": status }), stopped_message.into())
    } else {
        (true, json!({ "id": id, "status": status, "alreadyFinished": true }), format!("task already finished ({status}); nothing to stop"))
    }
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
                stop_reply(store, id, "worker task stopped")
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
                stop_reply(store, id, "background task cancelled")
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

    /// Q-09 — 손상된 `workers.json` 은 `.corrupt-*.bak` 로 보관되고, 다음 저장이 원본을 덮어 증거를 지우지 않는다.
    #[test]
    fn q09_corrupt_worker_store_is_backed_up_not_silently_dropped() {
        let dir = std::env::temp_dir().join(format!("connect-worker-q09-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let file = crate::storage::root(&dir).join("workers.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "{ this is not json").unwrap();
        let mut s = WorkerTaskStore::load(&dir);
        assert!(s.get("none").is_none());
        let baks = std::fs::read_dir(file.parent().unwrap())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".corrupt-"))
            .count();
        assert_eq!(baks, 1, "the unreadable file must be kept next to the store");
        s.create("after", "p");
        let again = WorkerTaskStore::load(&dir);
        assert_eq!(again.list()["tasks"].as_array().unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(crate::storage::root(&dir));
    }

    /// plan/46 K-11: 주인 프로세스가 사라진 작업은 `interrupted`, 주인이 없는 기록은 그대로.
    #[test]
    fn a_task_whose_engine_is_gone_reads_as_interrupted() {
        let dir = std::env::temp_dir().join(format!("connect-bg-owner-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(crate::storage::root(&dir)).unwrap();
        let task = |id: &str, owner: Option<u32>| json!({ "id": id, "title": id, "status": "running", "owner_pid": owner });
        std::fs::write(
            crate::storage::root(&dir).join("workers.json"),
            json!([task("dead", Some(0)), task("mine", Some(std::process::id())), task("old", None)]).to_string(),
        )
        .unwrap();
        let store = WorkerTaskStore::load(&dir);
        for (id, status) in [("dead", INTERRUPTED), ("mine", RUNNING), ("old", RUNNING)] {
            assert_eq!(store.get(id).unwrap().status, status, "{id}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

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

    /// plan/44 S-07: 끝난 작업에 중지를 불러도 완료·실패 기록이 "stopped" 로 덮이지 않는다.
    #[test]
    fn stop_does_not_overwrite_a_finished_task() {
        let dir = std::env::temp_dir().join(format!("connect-worker-s07-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let mut s = WorkerTaskStore::new(&dir);
        let (done, failed) = (s.create("a", "p"), s.create("b", "p"));
        s.complete(&done, true, "result");
        s.complete(&failed, false, "boom");
        assert!(s.stop(&done) && s.stop(&failed), "알려진 id 는 성공 응답");
        assert_eq!(s.get(&done).unwrap().status, COMPLETED);
        assert_eq!(s.get(&failed).unwrap().status, FAILED);
        let _ = std::fs::remove_dir_all(&dir);
        // 도구 응답도 실제 상태를 말한다.
        let dir = std::env::temp_dir().join(format!("connect-worker-s07b-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let id = WorkerTaskStore::update(&dir, |s| {
            let id = s.create("a", "p");
            s.complete(&id, true, "result");
            id
        });
        for tool in ["worker_task_stop", "background_cancel"] {
            let (ok, r, msg) = run_tool(tool, &json!({ "id": id }), &dir);
            assert!(ok);
            assert_eq!(r["status"], COMPLETED, "{tool}");
            assert_eq!(r["alreadyFinished"], true);
            assert!(msg.contains("already finished"), "{msg}");
        }
        assert_eq!(WorkerTaskStore::load(&dir).get(&id).unwrap().status, COMPLETED);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// plan/44 S-08: 끝난 작업·출력 줄 수에 상한 — 진행 중인 것은 자르지 않는다.
    #[test]
    fn workers_json_is_capped_but_never_drops_running_tasks() {
        let dir = std::env::temp_dir().join(format!("connect-worker-s08-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let running = WorkerTaskStore::update(&dir, |s| {
            let running = s.create("running-one", "p");
            s.append_output(&running, "first line");
            for i in 0..(MAX_FINISHED_WORKERS + 30) {
                let id = s.create(&format!("t{i}"), "p");
                s.complete(&id, true, "ok");
            }
            for i in 0..(MAX_OUTPUT_LINES + 50) {
                s.append_output(&running, &format!("line {i}"));
            }
            running
        });
        let loaded = WorkerTaskStore::load(&dir);
        let finished = loaded.tasks.iter().filter(|t| is_finished_status(&t.status)).count();
        assert_eq!(finished, MAX_FINISHED_WORKERS, "끝난 작업은 최근 {MAX_FINISHED_WORKERS}개");
        assert!(loaded.tasks.iter().any(|t| t.title == "t229"), "가장 최근 것은 남는다");
        assert!(!loaded.tasks.iter().any(|t| t.title == "t0"), "가장 오래된 끝난 것은 사라진다");
        let r = loaded.get(&running).expect("진행 중인 작업은 자르지 않는다");
        assert_eq!(r.status, RUNNING);
        assert_eq!(r.output.len(), MAX_OUTPUT_LINES);
        assert_eq!(r.output[0], OUTPUT_TRIMMED_MARK);
        assert_eq!(r.output.last().unwrap(), &format!("line {}", MAX_OUTPUT_LINES + 49), "최근 줄이 남는다");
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

    /// plan/49 M-29: 다른 프로세스가 `workers.json` 을 고치는 동안 기다렸다가 다시 읽고 쓴다.
    #[test]
    fn records_from_another_process_survive_a_simultaneous_update() {
        let dir = std::env::temp_dir().join(format!("connect-worker-m29-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = WorkerTaskStore::file(&dir);
        let other = crate::session::SessionFileLock::acquire_blocking(&file);
        assert!(other.held());
        let mine = {
            let dir = dir.clone();
            std::thread::spawn(move || WorkerTaskStore::update(&dir, |s| s.create("mine", "p")))
        };
        std::thread::sleep(std::time::Duration::from_millis(400));
        std::fs::write(&file, json!([{ "id": "theirs", "title": "theirs", "status": "completed" }]).to_string()).unwrap();
        drop(other);
        let mine = mine.join().unwrap();
        let store = WorkerTaskStore::load(&dir);
        assert!(store.get(&mine).is_some() && store.get("theirs").is_some(), "{}", store.list());
        let _ = std::fs::remove_dir_all(crate::storage::root(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// plan/49 M-28: 중지한 작업도 마지막 보고(하던 일을 저장한 브랜치 이름)를 남긴다.
    #[test]
    fn a_stopped_task_keeps_its_last_report() {
        let dir = std::env::temp_dir().join(format!("connect-worker-m28-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = WorkerTaskStore::new(&dir);
        let id = s.create("t", "p");
        s.append_output(&id, "started");
        assert!(s.stop(&id));
        assert!(s.complete(&id, false, "cancelled; saved on branch connect-medit/x"));
        let task = WorkerTaskStore::load(&dir).get(&id).cloned().unwrap();
        assert_eq!(task.status, STOPPED);
        assert_eq!(task.output.last().map(String::as_str), Some("cancelled; saved on branch connect-medit/x"));
        let _ = std::fs::remove_dir_all(crate::storage::root(&dir));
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

    /// 함께 도는 시험이 저장소 잠금을 몇 초씩 쥔다(`workers_json_is_capped_but_never_drops_running_tasks`).
    fn wait_status(dir: &std::path::Path, id: &str, want: &str) -> bool {
        for _ in 0..1200 {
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
