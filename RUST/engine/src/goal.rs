//! 목표 런타임 — 원본 `src/engine/runtime` 의 `GoalRuntime`/`GoalStore` 핵심.
//!
//! `/goal`: 목표를 반복 실행하고, 완료 판정(`is_complete`)이 true가 되면 끝낸다.
//! 최대 반복 수(`max_iterations`)를 넘으면 중단한다. `GoalStore` 는 JSON 저장.

use serde_json::{json, Value};
use std::path::Path;

/// 목표 — `id` + 제목 + 상태 + 반복 횟수.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct Goal {
    pub id: String,
    pub title: String,
    #[serde(default = "default_goal_status")]
    pub status: String,
    #[serde(default)]
    pub iterations: u32,
    #[serde(default)]
    pub note: String,
}

fn default_goal_status() -> String {
    "pending".into()
}

/// 목표 저장소 — `.connect-code/goals.json`.
pub struct GoalStore {
    goals: Vec<Goal>,
    workspace: std::path::PathBuf,
}

impl GoalStore {
    pub fn load(workspace: &Path) -> Self {
        let path = crate::storage::path(workspace, "goals.json");
        let goals: Vec<Goal> = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
        GoalStore {
            goals,
            workspace: workspace.to_path_buf(),
        }
    }

    pub fn new(workspace: &Path) -> Self {
        GoalStore {
            goals: Vec::new(),
            workspace: workspace.to_path_buf(),
        }
    }

    pub fn create(&mut self, title: &str) -> String {
        let id = uuid::Uuid::new_v4().simple().to_string();
        self.goals.push(Goal {
            id: id.clone(),
            title: title.to_string(),
            status: "pending".into(),
            iterations: 0,
            note: String::new(),
        });
        self.save();
        id
    }

    pub fn get(&self, id: &str) -> Option<&Goal> {
        self.goals.iter().find(|g| g.id == id)
    }

    pub fn update(&mut self, id: &str, status: &str, iterations: u32, note: &str) {
        if let Some(g) = self.goals.iter_mut().find(|g| g.id == id) {
            g.status = status.to_string();
            g.iterations = iterations;
            g.note = note.to_string();
        }
        self.save();
    }

    pub fn last(&self) -> Option<&Goal> {
        self.goals.last()
    }

    pub fn save(&self) {
        let dir = crate::storage::root(&self.workspace);
        if let Ok(_) = std::fs::create_dir_all(&dir) {
            if let Ok(raw) = serde_json::to_string_pretty(&self.goals) {
                let _ = std::fs::write(dir.join("goals.json"), raw);
            }
        }
    }

    pub fn to_json(&self) -> Value {
        json!({ "goals": self.goals.len() })
    }
}

/// 목표 런타임 — 목표를 반복 실행한다.
pub struct GoalRuntime {
    pub store: GoalStore,
    pub max_iterations: u32,
}

impl GoalRuntime {
    pub fn new(workspace: &Path, max_iterations: u32) -> Self {
        GoalRuntime {
            store: GoalStore::load(workspace),
            max_iterations,
        }
    }

    /// 목표를 반복 실행한다.
    /// - `step(goal, iteration) -> (progress_text, is_complete)`: 한 반복을 실행.
    /// - `is_complete` 가 true면 `done`, `max_iterations` 도달이면 `max-iterations`.
    pub fn run<F>(&mut self, title: &str, mut step: F) -> Value
    where
        F: FnMut(&str, u32) -> (String, bool),
    {
        let goal_id = self.store.create(title);
        let mut iterations = 0u32;
        let mut final_status = "max-iterations".to_string();
        let mut last_note = String::new();
        loop {
            iterations += 1;
            self.store
                .update(&goal_id, "running", iterations, "iterating");
            let (note, complete) = step(title, iterations);
            last_note = note;
            if complete {
                final_status = "done".into();
                self.store
                    .update(&goal_id, "done", iterations, &last_note);
                break;
            }
            if iterations >= self.max_iterations {
                final_status = "max-iterations".into();
                self.store
                    .update(&goal_id, "max-iterations", iterations, &last_note);
                break;
            }
        }
        // `ok` — 워크플로 결과 카드의 성패 (agent.rs 가 읽는다). 원본 GoalRuntime 은
        // max_iterations 도 정상 종료로 본다(에러는 failed 만).
        json!({
            "ok": final_status != "failed",
            "goalId": goal_id,
            "status": final_status,
            "iterations": iterations,
            "note": last_note,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_and_get_goal() {
        let dir = std::env::temp_dir().join(format!("connect-goal-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let mut store = GoalStore::new(&dir);
        let id = store.create("ship it");
        let g = store.get(&id).unwrap();
        assert_eq!(g.title, "ship it");
        assert_eq!(g.status, "pending");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_completes() {
        let dir = std::env::temp_dir().join(format!("connect-goal2-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let mut rt = GoalRuntime::new(&dir, 5);
        let out = rt.run("t", |_g, i| (format!("iter {i}"), i >= 2));
        assert_eq!(out["status"], "done");
        assert_eq!(out["iterations"], 2);
        assert_eq!(out["ok"], true);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_hits_max_iterations() {
        let dir = std::env::temp_dir().join(format!("connect-goal3-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let mut rt = GoalRuntime::new(&dir, 3);
        let out = rt.run("t", |_g, _i| ("never".into(), false));
        assert_eq!(out["status"], "max-iterations");
        assert_eq!(out["iterations"], 3);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
