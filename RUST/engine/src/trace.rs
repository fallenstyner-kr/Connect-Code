//! 실행 트레이스 · 복구 레시피 — 원본 `src/engine/runtime` 의 `ExecutionTrace`/`RecoveryRecipes` 핵심.
//!
//! - `ExecutionTrace` — `traceStep` 으로 실행 단계를 기록. 런 종료 시
//!   `LOG/run-<id>.trace.jsonl` 로 쓴다(실행 로그와 별개의 상세 트레이스).
//! - `RecoveryRecipes` — 실패 종류별 복구 레시피(재시도·요약·중단).
//!   `recovery.rs` 의 `FailureKind` 를 레시피로 매핑한다.
//!
//! 원본의 `DuplicateReadShadow`/`StableStringify`/`WorkerHeartbeat` 은 재구현하지 않는다.

use serde_json::{json, Value};
use std::path::Path;

/// 트레이스 단계.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct TraceStep {
    pub kind: String,
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub turn: u32,
    #[serde(default)]
    pub at: String,
}

/// 실행 트레이스 — 원본 `ExecutionTrace`.
pub struct ExecutionTrace {
    steps: Vec<TraceStep>,
    path: std::path::PathBuf,
}

impl ExecutionTrace {
    /// 통합 로그 폴더(`<shared_logs>/run-<id>.trace.jsonl`)를 연다.
    pub fn open(workspace: &Path, run_id: &str) -> Self {
        let dir = crate::exec_log::resolve_logs_dir(workspace);
        let _ = std::fs::create_dir_all(&dir);
        ExecutionTrace {
            steps: Vec::new(),
            path: dir.join(format!("run-{run_id}.trace.jsonl")),
        }
    }

    /// 단계 기록 — 원본 `traceStep`.
    pub fn step(&mut self, kind: &str, detail: &str, turn: u32) {
        let step = TraceStep {
            kind: kind.to_string(),
            detail: crate::exec_log::redact_secrets(detail),
            turn,
            at: now(),
        };
        self.steps.push(step.clone());
        if let Ok(raw) = serde_json::to_string(&step) {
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
    }

    /// 전체 단계.
    pub fn steps(&self) -> &[TraceStep] {
        &self.steps
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// 복구 레시피 — 원본 `RecoveryRecipes`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryAction {
    /// 재시도(지연 후).
    Retry,
    /// 컨텍스트 요약 후 재시도.
    CompactThenRetry,
    /// 중단.
    Abort,
}

/// 실패 종류 → 복구 레시피 매핑 — 원본 `RecoveryRecipes`.
pub fn recipe_for(kind: &str) -> RecoveryAction {
    match kind {
        // transient — 재시도.
        "timeout" | "rate-limit" | "5xx" | "network" => RecoveryAction::Retry,
        // 컨텍스트 초과 — 요약 후 재시도.
        "context-length" | "too-large" => RecoveryAction::CompactThenRetry,
        // 그 외(인증·4xx) — 중단.
        _ => RecoveryAction::Abort,
    }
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
    fn trace_steps_written() {
        let _g = crate::session::TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("connect-trace-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let mut t = ExecutionTrace::open(&dir, "run-1");
        t.step("chat", "turn 1", 1);
        t.step("tool", "bash", 1);
        assert_eq!(t.steps().len(), 2);
        let raw = std::fs::read_to_string(t.path()).unwrap();
        let lines: Vec<&str> = raw.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains("\"chat\""));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recipe_mapping() {
        assert_eq!(recipe_for("timeout"), RecoveryAction::Retry);
        assert_eq!(recipe_for("rate-limit"), RecoveryAction::Retry);
        assert_eq!(recipe_for("context-length"), RecoveryAction::CompactThenRetry);
        assert_eq!(recipe_for("auth"), RecoveryAction::Abort);
        assert_eq!(recipe_for("unknown"), RecoveryAction::Abort);
    }
}
