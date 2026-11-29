//! 실행 이력 — 원본 `src/engine/runtime` 의 `RunHistoryService` 핵심.
//!
//! `LOG/run-history.jsonl` 에 실행 기록을 쓰고, `LOG/last-run.json` 에
//! 마지막 실행을 둔다. `run_log_lookup` 도구가 과거 실행을 조회한다.
//! - `record` — 실행 시작/종료(요청 · 도구 호출 · stop reason · 최종 응답).
//! - `last` — 마지막 실행.
//! - `lookup` — runId(또는 `last`)로 타임라인 조회.
//!
//! 원본의 memory.md → JSONL → last-run.json 흐름을 재구현한다.

use serde_json::{json, Value};
use std::path::Path;

/// 이력 파일 이름 — `LOG/` 기준.
pub const HISTORY_FILE: &str = "run-history.jsonl";
pub const LAST_RUN_FILE: &str = "last-run.json";

/// 한 실행의 타임라인 항목.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct RunTimelineEntry {
    pub kind: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub turn: u32,
}

/// 한 실행의 기록.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct RunRecord {
    #[serde(default)]
    pub run_id: String,
    #[serde(default)]
    pub workspace: String,
    #[serde(default)]
    pub request: String,
    #[serde(default)]
    pub stop_reason: String,
    #[serde(default)]
    pub final_text: String,
    #[serde(default)]
    pub iterations: u32,
    #[serde(default)]
    pub timeline: Vec<RunTimelineEntry>,
    #[serde(default)]
    pub started: String,
    #[serde(default)]
    pub model: String,
    #[serde(default, rename = "inputTokens")]
    pub input_tokens: u64,
    #[serde(default, rename = "outputTokens")]
    pub output_tokens: u64,
    #[serde(default, rename = "ttftMs")]
    pub ttft_ms: Option<u64>,
    #[serde(default, rename = "elapsedMs")]
    pub elapsed_ms: Option<u64>,
    #[serde(default, rename = "tokensPerSec")]
    pub tokens_per_sec: Option<f64>,
}

/// 통합 로그 디렉터리 — `exec_log::resolve_logs_dir` 사용.
fn log_dir(ws: &Path) -> std::path::PathBuf {
    crate::exec_log::resolve_logs_dir(ws)
}

/// 실행 이력 서비스 — 원본 `RunHistoryService`.
pub struct RunHistory {
    records: Vec<RunRecord>,
    workspace: std::path::PathBuf,
}

impl RunHistory {
    pub fn load(workspace: &Path) -> Self {
        let path = log_dir(workspace).join(HISTORY_FILE);
        let records: Vec<RunRecord> = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| {
                raw.lines()
                    .filter_map(|l| serde_json::from_str(l).ok())
                    .collect()
            })
            .unwrap_or_default();
        RunHistory {
            records,
            workspace: workspace.to_path_buf(),
        }
    }

    pub fn new(workspace: &Path) -> Self {
        RunHistory {
            records: Vec::new(),
            workspace: workspace.to_path_buf(),
        }
    }

    /// 실행 시작 — 타임라인에 `run-start`.
    pub fn start(&mut self, run_id: &str, request: &str) {
        let rec = self
            .records
            .iter_mut()
            .find(|r| r.run_id == run_id)
            .cloned()
            .unwrap_or(RunRecord {
                run_id: run_id.to_string(),
                workspace: self.workspace.to_string_lossy().into_owned(),
                request: request.to_string(),
                stop_reason: String::new(),
                final_text: String::new(),
                iterations: 0,
                timeline: Vec::new(),
                started: now(),
                model: String::new(),
                input_tokens: 0,
                output_tokens: 0,
                ttft_ms: None,
                elapsed_ms: None,
                tokens_per_sec: None,
            });
        let rec = with_entry(rec, "run-start", request, 0);
        self.upsert(rec);
    }

    /// 타임라인 항목 — 도구 호출 · 이벤트.
    pub fn timeline(&mut self, run_id: &str, kind: &str, text: &str, turn: u32) {
        if let Some(r) = self.records.iter().find(|r| r.run_id == run_id) {
            let mut r = r.clone();
            r.timeline.push(RunTimelineEntry {
                kind: kind.to_string(),
                text: text.to_string(),
                turn,
            });
            r.iterations = turn;
            self.upsert(r);
        }
    }

    /// 실행 종료 — `run-end` + last-run.json.
    pub fn finish(&mut self, run_id: &str, stop_reason: &str, final_text: &str, iterations: u32) {
        self.finish_with_metrics(run_id, stop_reason, final_text, iterations, "", 0, 0, None, None, None);
    }

    /// 성능 지표(모델 · 토큰 · TTFT · tok/s)를 함께 기록하는 실행 종료.
    #[allow(clippy::too_many_arguments)]
    pub fn finish_with_metrics(
        &mut self,
        run_id: &str,
        stop_reason: &str,
        final_text: &str,
        iterations: u32,
        model: &str,
        input_tokens: u64,
        output_tokens: u64,
        ttft_ms: Option<u64>,
        elapsed_ms: Option<u64>,
        tokens_per_sec: Option<f64>,
    ) {
        if let Some(r) = self.records.iter().find(|r| r.run_id == run_id) {
            let mut r = r.clone();
            r.stop_reason = stop_reason.to_string();
            r.final_text = final_text.to_string();
            r.iterations = iterations;
            if !model.is_empty() {
                r.model = model.to_string();
            }
            r.input_tokens = input_tokens;
            r.output_tokens = output_tokens;
            r.ttft_ms = ttft_ms;
            r.elapsed_ms = elapsed_ms;
            r.tokens_per_sec = tokens_per_sec;
            r.timeline.push(RunTimelineEntry {
                kind: "run-end".into(),
                text: stop_reason.to_string(),
                turn: iterations,
            });
            // last-run.json — 원본 `last-run.json`(upsert 전에 써야 r 가 move 안 됨).
            let dir = log_dir(&self.workspace);
            if let Ok(_) = std::fs::create_dir_all(&dir) {
                if let Ok(raw) = serde_json::to_string_pretty(&r) {
                    let _ = std::fs::write(dir.join(LAST_RUN_FILE), raw);
                }
            }
            self.upsert(r);
        }
    }

    fn upsert(&mut self, rec: RunRecord) {
        match self.records.iter_mut().find(|r| r.run_id == rec.run_id) {
            Some(r) => *r = rec,
            None => self.records.push(rec),
        }
        self.save();
    }

    pub fn save(&self) {
        let dir = log_dir(&self.workspace);
        if let Ok(_) = std::fs::create_dir_all(&dir) {
            let raw: String = self
                .records
                .iter()
                .filter_map(|r| serde_json::to_string(r).ok())
                .collect::<Vec<_>>()
                .join("\n");
            if !raw.is_empty() {
                let _ = std::fs::write(dir.join(HISTORY_FILE), raw + "\n");
            }
        }
    }

    /// 마지막 실행.
    pub fn last(&self) -> Option<&RunRecord> {
        self.records.last()
    }

    /// runId(또는 `last`)로 조회 — `run_log_lookup`.
    pub fn lookup(&self, run_id: &str) -> Option<&RunRecord> {
        if run_id == "last" {
            self.records.last()
        } else {
            self.records.iter().find(|r| r.run_id == run_id)
        }
    }
}

fn with_entry(mut r: RunRecord, kind: &str, text: &str, turn: u32) -> RunRecord {
    r.timeline.push(RunTimelineEntry {
        kind: kind.to_string(),
        text: text.to_string(),
        turn,
    });
    r
}

fn now() -> String {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs().to_string())
        .unwrap_or_default()
}

/// 도구 실행 — `run_log_lookup`.
pub fn run_tool(input: &Value, workspace: &Path) -> (bool, Value, String) {
    let history = RunHistory::load(workspace);
    let run_id = input["run_id"]
        .as_str()
        .or_else(|| input["runId"].as_str())
        .unwrap_or("last");
    let max = input["max_entries"]
        .as_u64()
        .or_else(|| input["maxEntries"].as_u64())
        .unwrap_or(30) as usize;
    match history.lookup(run_id) {
        Some(r) => {
            let timeline: Vec<Value> = r
                .timeline
                .iter()
                .take(max)
                .map(|e| json!({ "kind": e.kind, "text": crate::exec_log::redact_secrets(&e.text), "turn": e.turn }))
                .collect();
            (
                true,
                json!({
                    "runId": r.run_id,
                    "request": crate::exec_log::redact_secrets(&r.request),
                    "stopReason": r.stop_reason,
                    "finalText": crate::exec_log::redact_secrets(&r.final_text),
                    "iterations": r.iterations,
                    "completeness": if r.stop_reason == "completed" { "complete" } else { "partial" },
                    "timeline": timeline,
                }),
                format!("run {} ({})", r.run_id, r.stop_reason),
            )
        }
        None => (false, json!({}), format!("no run found: {run_id}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn record_and_lookup() {
        let _g = crate::session::TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("connect-runhist-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let mut h = RunHistory::new(&dir);
        h.start("run-1", "do X");
        h.timeline("run-1", "tool", "bash", 1);
        h.finish("run-1", "completed", "done", 1);
        let r = h.lookup("run-1").unwrap();
        assert_eq!(r.stop_reason, "completed");
        assert_eq!(r.timeline.len(), 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn last_run_written() {
        let _g = crate::session::TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("connect-runhist2-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let mut h = RunHistory::new(&dir);
        h.start("run-a", "req");
        h.finish("run-a", "completed", "ok", 1);
        let last_path = dir.join(crate::exec_log::LOGS_DIR_NAME).join(LAST_RUN_FILE);
        assert!(last_path.exists());
        let v: Value = serde_json::from_str(&std::fs::read_to_string(last_path).unwrap()).unwrap();
        assert_eq!(v["run_id"], "run-a");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn persists_across_loads() {
        let _g = crate::session::TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("connect-runhist3-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        {
            let mut h = RunHistory::new(&dir);
            h.start("run-b", "req");
            h.finish("run-b", "completed", "ok", 1);
        }
        let h2 = RunHistory::load(&dir);
        assert_eq!(h2.last().unwrap().run_id, "run-b");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_tool_lookup() {
        let _g = crate::session::TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("connect-runhist4-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        {
            let mut h = RunHistory::new(&dir);
            h.start("run-c", "req with apiKey=secret123");
            h.finish("run-c", "completed", "final", 1);
        }
        let (ok, r, _) = run_tool(&json!({ "runId": "last" }), &dir);
        assert!(ok);
        assert_eq!(r["runId"], "run-c");
        // 비밀 마스킹 — finalText 에 apiKey 값이 안 드러나야 한다.
        let s = r.to_string();
        assert!(!s.contains("secret123"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
