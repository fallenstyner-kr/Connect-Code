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
/// plan/11 N-6: 이력 파일이 보관하는 최대 실행 수. 매 호출이 파일 전체를 다시 쓰므로 상한이 없으면 쓰기 시간이
/// 이력 길이에 비례해 늘어난다. 넘치면 가장 오래된 것부터 버린다(이 프로세스의 진행 중 실행은 항상 뒤쪽에 있다).
pub const MAX_HISTORY_RECORDS: usize = 2000;
/// 도구 목록(`kind: "tool"`)을 남기는 최근 실행 수. 한 실행에 100개 × 300자까지라 모든 실행에 두면 이력이 수백 MB 가 되고,
/// 쓸 때마다 전체를 다시 쓴다. 더 오래된 실행은 요청·결과만 남는다.
pub const MAX_RUNS_WITH_TOOLS: usize = 20;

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
    #[serde(default, rename = "cachedInputTokens")]
    pub cached_input_tokens: u64,
    #[serde(default, rename = "cacheCreationInputTokens")]
    pub cache_creation_input_tokens: u64,
    #[serde(default, rename = "ttftMs")]
    pub ttft_ms: Option<u64>,
    #[serde(default, rename = "elapsedMs")]
    pub elapsed_ms: Option<u64>,
    #[serde(default, rename = "tokensPerSec")]
    pub tokens_per_sec: Option<f64>,
    /// 이 실행을 돌리는 엔진 프로세스 — 호스트가 엔진을 끈 뒤 그 실행만 닫는다.
    #[serde(default)]
    pub pid: u32,
}

/// 통합 로그 디렉터리 — `exec_log::resolve_logs_dir` 사용.
fn log_dir(ws: &Path) -> std::path::PathBuf {
    crate::exec_log::resolve_logs_dir(ws)
}

/// 실행 이력 서비스 — 원본 `RunHistoryService`.
pub struct RunHistory {
    records: Vec<RunRecord>,
    workspace: std::path::PathBuf,
    /// 이 객체가 바꾼 실행 — 저장할 때 이것만 적는다.
    touched: std::collections::HashSet<String>,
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
            touched: Default::default(),
        }
    }

    pub fn new(workspace: &Path) -> Self {
        RunHistory {
            records: Vec::new(),
            workspace: workspace.to_path_buf(),
            touched: Default::default(),
        }
    }

    /// 실행 시작 — 타임라인에 `run-start` (SEC-H01: 기록 시점 마스킹).
    pub fn start(&mut self, run_id: &str, request: &str) {
        let safe_req = crate::exec_log::redact_secrets(request);
        let rec = self
            .records
            .iter_mut()
            .find(|r| r.run_id == run_id)
            .cloned()
            .unwrap_or(RunRecord {
                run_id: run_id.to_string(),
                workspace: self.workspace.to_string_lossy().into_owned(),
                request: safe_req.clone(),
                stop_reason: String::new(),
                final_text: String::new(),
                iterations: 0,
                timeline: Vec::new(),
                started: now(),
                model: String::new(),
                input_tokens: 0,
                output_tokens: 0,
                cached_input_tokens: 0,
                cache_creation_input_tokens: 0,
                ttft_ms: None,
                elapsed_ms: None,
                tokens_per_sec: None,
                pid: std::process::id(),
            });
        let rec = with_entry(rec, "run-start", &safe_req, 0);
        self.upsert(rec);
    }

    /// 도구 기록 `(글, 턴)` 을 더한다 (SEC-H01: 기록 시점 마스킹). 저장은 이어지는 `finish` 가 한다 —
    /// 호출마다 이력 파일 전체를 다시 쓰지 않는다.
    pub fn add_tools(&mut self, run_id: &str, tools: Vec<(String, u32)>) {
        if let Some(r) = self.records.iter_mut().find(|r| r.run_id == run_id) {
            self.touched.insert(run_id.to_string());
            r.timeline.extend(tools.into_iter().map(|(text, turn)| RunTimelineEntry {
                kind: "tool".to_string(),
                text: crate::exec_log::redact_secrets(&text),
                turn,
            }));
        }
    }

    /// plan/03 §3.3: 실행 종료 기록에 프롬프트 캐시 적중/생성 토큰 통계를 반영한다.
    pub fn record_cache_metrics(
        &mut self,
        run_id: &str,
        cached_input_tokens: u64,
        cache_creation_input_tokens: u64,
    ) {
        if cached_input_tokens == 0 && cache_creation_input_tokens == 0 {
            return;
        }
        if let Some(r) = self.records.iter().find(|r| r.run_id == run_id) {
            let mut r = r.clone();
            r.cached_input_tokens = cached_input_tokens;
            r.cache_creation_input_tokens = cache_creation_input_tokens;
            let dir = log_dir(&self.workspace);
            if let Ok(raw) = serde_json::to_string_pretty(&r) {
                // Q-09: 도중에 죽어도 반쪽 `last-run.json` 이 남지 않게 원자적으로 쓴다.
                let _ = crate::storage::atomic_write(&dir.join(LAST_RUN_FILE), raw.as_bytes());
            }
            self.upsert(r);
        }
    }

    /// 호스트가 실행 중인 엔진 `pid` 를 강제로 끈 뒤 부른다 — 그 엔진이 이 폴더에서 끝을 적지 못한 실행을
    /// `stop_reason` 으로 닫는다. 다른 창의 실행은 건드리지 않는다.
    pub fn finish_interrupted(&mut self, pid: u32, stop_reason: &str) {
        let workspace = workspace_key(&self.workspace.to_string_lossy());
        let Some(last) = self
            .records
            .iter()
            .rev()
            .find(|r| r.pid == pid && r.stop_reason.is_empty() && workspace_key(&r.workspace) == workspace)
        else {
            return;
        };
        let (run_id, iterations) = (last.run_id.clone(), last.iterations);
        self.finish(&run_id, stop_reason, "", iterations);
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
            r.final_text = crate::exec_log::redact_secrets(final_text);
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
            if let Ok(raw) = serde_json::to_string_pretty(&r) {
                let _ = crate::storage::atomic_write(&dir.join(LAST_RUN_FILE), raw.as_bytes());
            }
            self.upsert(r);
        }
    }

    fn upsert(&mut self, rec: RunRecord) {
        self.touched.insert(rec.run_id.clone());
        match self.records.iter_mut().find(|r| r.run_id == rec.run_id) {
            Some(r) => *r = rec,
            None => self.records.push(rec),
        }
        self.save();
    }

    /// DL-05(코드감사 2026-12-01): 이 파일은 사용자 공유 로그 디렉터리 하나를 모든
    /// 작업공간·동시 실행 프로세스가 같이 쓴다(`.jsonl` 이지만 실제로는 매 호출마다 전체를
    /// 다시 쓴다). 잠그고 디스크를 다시 읽어 **이 객체가 바꾼 실행만** 바꿔 적는다 — 시작할 때 읽어 둔
    /// 다른 실행의 옛 값을 다시 쓰면, 그 사이에 적힌 끝(중지 사유)이 사라진다.
    pub fn save(&self) {
        let dir = log_dir(&self.workspace);
        if std::fs::create_dir_all(&dir).is_err() {
            return;
        }
        let path = dir.join(HISTORY_FILE);
        let _lock = crate::session::SessionFileLock::acquire_blocking(&path);
        let mut merged: Vec<RunRecord> = std::fs::read_to_string(&path)
            .ok()
            .map(|raw| raw.lines().filter_map(|l| serde_json::from_str(l).ok()).collect())
            .unwrap_or_default();
        for mine in self.records.iter().filter(|r| self.touched.contains(&r.run_id)) {
            match merged.iter_mut().find(|r| r.run_id == mine.run_id) {
                Some(r) => *r = mine.clone(),
                None => merged.push(mine.clone()),
            }
        }
        if merged.len() > MAX_HISTORY_RECORDS {
            let excess = merged.len() - MAX_HISTORY_RECORDS;
            merged.drain(..excess);
        }
        keep_recent_tools(&mut merged);
        let raw: String = merged
            .iter()
            .filter_map(|r| serde_json::to_string(r).ok())
            .collect::<Vec<_>>()
            .join("\n");
        if !raw.is_empty() {
            let _ = crate::storage::atomic_write(&path, format!("{raw}\n").as_bytes());
        }
    }

    /// 마지막 실행.
    pub fn last(&self) -> Option<&RunRecord> {
        self.records.last()
    }

    /// runId(또는 `last`)로 조회 — `run_log_lookup`.
    /// `last` 는 이 작업공간의 직전 실행이다. 맨 뒤의 끝나지 않은 기록은 지금 조회하는 실행이라 건너뛴다.
    pub fn lookup(&self, run_id: &str) -> Option<&RunRecord> {
        if run_id != "last" {
            return self.records.iter().find(|r| r.run_id == run_id);
        }
        // shortcut: 같은 폴더에서 두 실행이 동시에 돌면 다른 쪽이 잡힐 수 있다. 정확히 하려면 도구에 현재 run_id 를 넘긴다.
        let workspace = workspace_key(&self.workspace.to_string_lossy());
        let mut mine = self.records.iter().rev().filter(|r| workspace_key(&r.workspace) == workspace).peekable();
        mine.next_if(|r| r.stop_reason.is_empty());
        mine.next()
    }
}

/// 시작 시각이 최근인 `MAX_RUNS_WITH_TOOLS` 개 실행에만 도구 목록을 남긴다(파일의 순서는 시각 순이 아니다).
fn keep_recent_tools(records: &mut [RunRecord]) {
    let mut with_tools: Vec<(u64, usize)> = records
        .iter()
        .enumerate()
        .filter(|(_, r)| r.timeline.iter().any(|e| e.kind == "tool"))
        .map(|(i, r)| (r.started.parse().unwrap_or(0), i))
        .collect();
    with_tools.sort_unstable_by(|a, b| b.cmp(a));
    for &(_, i) in with_tools.iter().skip(MAX_RUNS_WITH_TOOLS) {
        records[i].timeline.retain(|e| e.kind != "tool");
    }
}

/// 작업 폴더 문자열을 비교용으로 맞춘다 — `\\?\` 접두사 · 구분자 방향 · 끝 구분자, Windows 에서는 대소문자(드라이브 글자)가 달라도
/// 같은 폴더로 본다. 원문 비교는 한 번은 `D:\x`, 다음엔 `d:/x/` 로 실행한 같은 폴더의 이전 기록을 놓쳤다(plan/43 R-26).
fn workspace_key(path: &str) -> String {
    let p = path.trim().trim_start_matches(r"\\?\").replace('/', "\\");
    let p = p.trim_end_matches('\\');
    if cfg!(windows) { p.to_lowercase() } else { p.to_string() }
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
    let max = input["limit"]
        .as_u64()
        .or_else(|| input["max_entries"].as_u64())
        .or_else(|| input["maxEntries"].as_u64())
        .unwrap_or(30) as usize;
    match history.lookup(run_id) {
        Some(r) => {
            // 상한을 넘으면 뒤쪽(최근 도구 · run-end)을 남긴다.
            let timeline: Vec<Value> = r
                .timeline
                .iter()
                .skip(r.timeline.len().saturating_sub(max))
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
    fn workspace_keys_ignore_prefix_separator_direction_and_trailing_slash() {
        // plan/43 R-26
        assert_eq!(workspace_key(r"\\?\D:\work\proj"), workspace_key("D:/work/proj/"));
        assert_eq!(workspace_key(r"D:\work\proj\"), workspace_key(r"D:\work\proj"));
        assert_ne!(workspace_key(r"D:\work\proj"), workspace_key(r"D:\work\other"));
        if cfg!(windows) {
            assert_eq!(workspace_key(r"d:\Work\Proj"), workspace_key(r"D:\work\proj"));
        }
    }

    /// plan/11 N-6: 이력 파일은 상한을 넘으면 오래된 것부터 버리고, 진행 중인 실행은 남긴다.
    #[test]
    fn history_file_is_capped_keeping_the_newest_records() {
        let _g = crate::session::TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("connect-runhist-cap-{}", uuid::Uuid::new_v4()));
        let logs = dir.join(crate::exec_log::LOGS_DIR_NAME);
        std::fs::create_dir_all(&logs).unwrap();
        let mut seeded = String::new();
        for i in 0..(MAX_HISTORY_RECORDS + 50) {
            seeded.push_str(&format!(
                "{{\"run_id\":\"old-{i}\",\"workspace\":\"w\",\"request\":\"r\",\"status\":\"completed\",\"started\":\"\",\"timeline\":[]}}
"
            ));
        }
        std::fs::write(logs.join(HISTORY_FILE), seeded).unwrap();
        let mut h = RunHistory::new(&dir);
        h.start("run-new", "do X");
        let raw = std::fs::read_to_string(logs.join(HISTORY_FILE)).unwrap();
        let lines: Vec<&str> = raw.lines().collect();
        assert_eq!(lines.len(), MAX_HISTORY_RECORDS, "상한 유지");
        assert!(lines.last().unwrap().contains("run-new"), "진행 중 실행은 남는다");
        assert!(!raw.contains("\"old-0\""), "가장 오래된 것부터 버린다");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// L9: 도구 목록은 최근 실행에만 남는다 — 요청·결과는 그대로이고 예전 기록도 읽힌다.
    #[test]
    fn only_recent_runs_keep_their_tool_list() {
        let _g = crate::session::TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("connect-runhist-tools-{}", uuid::Uuid::new_v4()));
        let logs = dir.join(crate::exec_log::LOGS_DIR_NAME);
        std::fs::create_dir_all(&logs).unwrap();
        // 파일에서 뒤에 있는 것일수록 오래된 실행 — 순서가 아니라 시작 시각으로 고른다.
        let seeded: String = (0..MAX_RUNS_WITH_TOOLS + 5)
            .map(|i| {
                json!({ "run_id": format!("old-{i}"), "request": "r", "stop_reason": "completed", "started": (1000 - i).to_string(),
                    "timeline": [{ "kind": "run-start", "text": "r" }, { "kind": "tool", "text": "bash ok", "turn": 1 }] })
                .to_string()
                    + "\n"
            })
            .collect();
        std::fs::write(logs.join(HISTORY_FILE), seeded).unwrap();
        let mut h = RunHistory::load(&dir);
        h.start("run-new", "do X");
        h.add_tools("run-new", vec![("read_file ok".into(), 1)]);
        h.finish("run-new", "completed", "done", 1);
        let saved = RunHistory::load(&dir);
        let tools = |id: &str| saved.lookup(id).unwrap().timeline.iter().filter(|e| e.kind == "tool").count();
        assert_eq!(saved.records.len(), MAX_RUNS_WITH_TOOLS + 6);
        assert_eq!(saved.records.iter().filter(|r| r.timeline.iter().any(|e| e.kind == "tool")).count(), MAX_RUNS_WITH_TOOLS);
        assert_eq!((tools("run-new"), tools("old-0"), tools(&format!("old-{}", MAX_RUNS_WITH_TOOLS + 4))), (1, 1, 0));
        assert_eq!(saved.lookup(&format!("old-{}", MAX_RUNS_WITH_TOOLS + 4)).unwrap().timeline.len(), 1, "run-start 는 남는다");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn record_and_lookup() {
        let _g = crate::session::TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("connect-runhist-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let mut h = RunHistory::new(&dir);
        h.start("run-1", "do X");
        h.add_tools("run-1", vec![("bash ok".into(), 1)]);
        h.finish("run-1", "completed", "done", 1);
        let r = h.lookup("run-1").unwrap();
        assert_eq!(r.stop_reason, "completed");
        assert_eq!(r.timeline.len(), 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn last_is_the_previous_run_of_this_workspace_and_limit_applies() {
        let _g = crate::session::TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("connect-runhist-last-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let mut h = RunHistory::new(&dir);
        h.start("run-prev", "first");
        h.finish("run-prev", "completed", "done", 1);
        let mut other = h.records[0].clone();
        other.run_id = "run-other".into();
        other.workspace = "elsewhere".into();
        h.upsert(other);
        h.start("run-now", "second");
        let (ok, v, _) = run_tool(&json!({ "runId": "last", "limit": 1 }), &dir);
        assert!(ok);
        assert_eq!(v["runId"], "run-prev");
        assert_eq!(v["timeline"].as_array().unwrap().len(), 1);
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
    fn dl05_a_second_process_writing_a_different_run_id_is_not_erased() {
        // DL-05(코드감사 2026-12-01): 이 로그는 여러 프로세스가 공유한다. `save()`가
        // 메모리 스냅샷만으로 파일 전체를 덮어쓰면, 이 핸들이 시작된 뒤 다른 프로세스가
        // 쓴 run_id 가 사라졌다 — 두 핸들을 서로 다른 순서로 저장해도 둘 다 남는지 확인한다.
        let _g = crate::session::TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("connect-runhist-concurrent-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);

        // "프로세스 A" 가 먼저 시작해 메모리에 자기 run만 들고 있다.
        let mut handle_a = RunHistory::new(&dir);
        handle_a.start("run-a", "req-a");

        // "프로세스 B" 가 나중에 시작해 자기 run을 쓰고 끝낸다 — A 는 이 사실을 모른다.
        let mut handle_b = RunHistory::new(&dir);
        handle_b.start("run-b", "req-b");
        handle_b.finish("run-b", "completed", "ok-b", 1);

        // A 가 자기 run 을 마무리하며 다시 저장한다 — B 의 기록을 지우면 안 된다.
        handle_a.finish("run-a", "completed", "ok-a", 1);

        let reloaded = RunHistory::load(&dir);
        assert!(reloaded.lookup("run-a").is_some(), "run-a must survive");
        assert!(reloaded.lookup("run-b").is_some(), "run-b must survive A's later save, not be erased");
        assert_eq!(reloaded.lookup("run-b").unwrap().final_text, "ok-b");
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

    /// 호스트가 엔진을 강제로 끈 실행은 "중지" 로 닫는다 — 끝을 적은 실행은 건드리지 않는다.
    #[test]
    fn only_the_newest_unfinished_run_is_closed_as_interrupted() {
        let _g = crate::session::TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("connect-runstop-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let mut h = RunHistory::new(&dir);
        h.start("run-old", "a");
        h.start("run-new", "b");
        h.finish_interrupted(std::process::id(), "aborted");
        assert_eq!(h.lookup("run-new").unwrap().stop_reason, "aborted");
        assert_eq!(h.lookup("run-old").unwrap().stop_reason, "");
        h.finish("run-new", "completed", "done", 1);
        h.finish("run-old", "completed", "done", 1);
        h.finish_interrupted(std::process::id(), "aborted");
        assert_eq!(h.lookup("run-new").unwrap().stop_reason, "completed");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 실행 B 가 A 가 도는 동안 시작했다가 나중에 끝나도, 그 사이에 적힌 A 의 끝을 옛 값으로 되돌리지 않는다.
    #[test]
    fn a_run_that_started_earlier_does_not_take_back_how_another_run_ended() {
        let _g = crate::session::TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("connect-runsave-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let mut a = RunHistory::load(&dir);
        a.start("run-a", "a");
        let mut b = RunHistory::load(&dir);
        b.start("run-b", "b");
        a.finish("run-a", "aborted", "", 1);
        b.finish("run-b", "completed", "ok", 1);
        let after = RunHistory::load(&dir);
        assert_eq!(after.lookup("run-a").unwrap().stop_reason, "aborted");
        assert_eq!(after.lookup("run-b").unwrap().stop_reason, "completed");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 한 창의 중지는 다른 창(다른 엔진)의 도는 실행을 닫지 않는다.
    #[test]
    fn stopping_one_engine_leaves_the_run_of_another_engine_open() {
        let _g = crate::session::TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("connect-runpid-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let mut mine = RunHistory::load(&dir);
        mine.start("mine", "a");
        let mut other = RunHistory::load(&dir);
        other.start("other", "b");
        let other_pid = std::process::id().wrapping_add(1);
        other.records.iter_mut().find(|r| r.run_id == "other").unwrap().pid = other_pid;
        other.save();
        RunHistory::load(&dir).finish_interrupted(std::process::id(), "aborted");
        let after = RunHistory::load(&dir);
        assert_eq!(after.lookup("mine").unwrap().stop_reason, "aborted");
        assert_eq!(after.lookup("other").unwrap().stop_reason, "");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 화면은 `streamEnd` 를 받으면 엔진을 끌 수 있다 — 실행의 끝은 그보다 먼저 적는다.
    #[test]
    fn the_run_is_recorded_before_the_host_is_told_it_ended() {
        let agent = include_str!("agent.rs").replace("\r\n", "\n");
        let written = agent.find("run_history.finish_with_metrics(").expect("history write");
        let told = agent.find("renderer.summary(&final_text,").expect("summary");
        assert!(written < told, "the run history must be written before the summary is sent");
        for stopped in agent.match_indices("renderer.summary(\"\", false, \"aborted\")") {
            let before = agent[..stopped.0].trim_end();
            // 이어서 돌 지시가 있다는 표시는 기록 뒤에 온다.
            let before = before.strip_suffix("renderer.continue_after_summary();").unwrap_or(before).trim_end();
            // 시작하지 않은 지시를 버리는 자리는 적을 실행 기록이 없다.
            let never_started = before.ends_with("renderer.ensure_started();");
            assert!(never_started || before.ends_with("\"aborted\", \"\", iterations);"), "an early stop must record its reason first");
        }
    }
}
