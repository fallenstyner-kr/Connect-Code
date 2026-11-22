//! 세션 저널 · 재개 — 원본 `src/engine/runtime` 의 `EventJournal`/`ResumeSnapshot`/`TurnRecall` 핵심.
//!
//! 대화의 "사실"(사용자 결정 · 규칙 · 오류와 해소)을 이벤트로 기록하고,
//! 재개 시 스냅샷 텍스트로 모델이 한 번 더 받는다.

use serde_json::{json, Value};
use std::path::Path;

/// 이벤트 종류.
pub const USER_DECISION: &str = "user-decision";
pub const RULE: &str = "rule";
pub const ERROR: &str = "error";
pub const ERROR_RESOLVED: &str = "error-resolved";

/// 한 이벤트.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct JournalEvent {
    pub kind: String,
    pub text: String,
    #[serde(default)]
    pub turn: u32,
}

/// 저널이 보관하는 이벤트 수의 상한. 넘으면 오래된 것부터 버린다.
pub const MAX_EVENTS: usize = 2_000;

/// 재개 스냅샷(저널의 요약)을 다시 저널에 넣은 항목인가.
fn is_snapshot_echo(text: &str) -> bool {
    text.starts_with("이전 대화의 사실:") || text.starts_with("이전 세션 상태:")
}

fn trim_to_cap(events: &mut Vec<JournalEvent>) {
    if events.len() >= MAX_EVENTS {
        let drop = events.len() + 1 - MAX_EVENTS;
        events.drain(..drop);
    }
}

/// 이벤트 저널 — `.connect-code/journal.json`.
pub struct EventJournal {
    events: Vec<JournalEvent>,
    workspace: std::path::PathBuf,
}

impl EventJournal {
    /// G-08 (p9) — 회상 배선이 저널의 작업공간에서 컨텍스트 스토어를 열 수 있게.
    pub fn workspace_path(&self) -> std::path::PathBuf {
        self.workspace.clone()
    }
}

impl EventJournal {
    pub fn load(workspace: &Path) -> Self {
        let path = workspace.join(".connect-code").join("journal.json");
        let mut events: Vec<JournalEvent> = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
        // 과거 판이 저널에 되먹인 재개 스냅샷을 걷어낸다 — 그 항목들 때문에 파일이
        // 실행마다 2배가 됐다 (QA BUG-002). 읽는 순간 고쳐지므로 이미 커진 파일도 줄어든다.
        events.retain(|e| !is_snapshot_echo(&e.text));
        trim_to_cap(&mut events);
        EventJournal {
            events,
            workspace: workspace.to_path_buf(),
        }
    }

    pub fn new(workspace: &Path) -> Self {
        EventJournal {
            events: Vec::new(),
            workspace: workspace.to_path_buf(),
        }
    }

    /// 이벤트를 기록한다.
    pub fn record(&mut self, kind: &str, text: &str, turn: u32) {
        if is_snapshot_echo(text) {
            return;
        }
        trim_to_cap(&mut self.events);
        self.events.push(JournalEvent {
            kind: kind.to_string(),
            text: text.to_string(),
            turn,
        });
        self.save();
    }

    /// `kind` 필터로 이벤트 조회.
    pub fn of_kind(&self, kind: &str) -> Vec<&JournalEvent> {
        self.events.iter().filter(|e| e.kind == kind).collect()
    }

    /// 재개 스냅샷 — 모델이 한 번에 받는 텍스트.
    /// 사용자 결정 · 규칙 · 미해소 오류를 요약한다.
    pub fn resume_snapshot(&self) -> String {
        let mut lines = Vec::new();
        for e in &self.events {
            match e.kind.as_str() {
                USER_DECISION => lines.push(format!("- 결정: {}", e.text)),
                RULE => lines.push(format!("- 규칙: {}", e.text)),
                ERROR => lines.push(format!("- 오류(미해소): {}", e.text)),
                _ => {}
            }
        }
        if lines.is_empty() {
            String::new()
        } else {
            format!("이전 대화의 사실:\n{}", lines.join("\n"))
        }
    }

    /// G-08 (p9) — 원본 규칙: 압축이 있었던 세션(저널에 `compacted-out` 이 있다)의
    /// 새 실제 사용자 턴에서만 회상이 동작한다. 압축 지점에서 이 kind 로 기록한다.
    pub fn record_compacted_out(&mut self, turn: u32) {
        self.record("compacted-out", "context compacted at this turn", turn);
    }

    pub fn has_compacted_out(&self) -> bool {
        self.events.iter().any(|e| e.kind == "compacted-out")
    }

    /// 세션 상태 리듀스 — 원본 `SessionStateReducer`.
    /// 이벤트를 세션 상태로 리듀스(결정·규칙·오류·해결).
    pub fn reduce_to_state(&self) -> SessionState {
        let mut state = SessionState::default();
        for e in &self.events {
            match e.kind.as_str() {
                USER_DECISION => {
                    state.decisions.push(e.text.clone());
                }
                RULE => {
                    state.rules.push(e.text.clone());
                }
                ERROR => {
                    state.unresolved_errors.push(e.text.clone());
                }
                ERROR_RESOLVED => {
                    // 미해소 오류에서 제거.
                    if let Some(pos) = state.unresolved_errors.iter().position(|err| err == &e.text) {
                        state.unresolved_errors.remove(pos);
                    }
                    state.resolved_errors.push(e.text.clone());
                }
                _ => {}
            }
        }
        state
    }
}

/// 세션 상태 — 원본 `SessionState`.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct SessionState {
    pub decisions: Vec<String>,
    pub rules: Vec<String>,
    pub unresolved_errors: Vec<String>,
    pub resolved_errors: Vec<String>,
}

/// 이벤트 저널 기록기 — 원본 `EventJournalRecorder`.
/// 턴 기반 이벤트 기록(자동 턴 카운트).
pub struct EventJournalRecorder {
    journal: EventJournal,
    current_turn: u32,
}

impl EventJournalRecorder {
    pub fn new(workspace: &Path) -> Self {
        EventJournalRecorder {
            journal: EventJournal::load(workspace),
            current_turn: 1,
        }
    }

    /// 턴 증가.
    pub fn next_turn(&mut self) {
        self.current_turn += 1;
    }

    /// 이벤트 기록(현재 턴).
    pub fn record(&mut self, kind: &str, text: &str) {
        self.journal.record(kind, text, self.current_turn);
    }

    /// 사용자 결정 기록.
    pub fn record_decision(&mut self, text: &str) {
        self.record(USER_DECISION, text);
    }

    /// 규칙 기록.
    pub fn record_rule(&mut self, text: &str) {
        self.record(RULE, text);
    }

    /// 오류 기록.
    pub fn record_error(&mut self, text: &str) {
        self.record(ERROR, text);
    }

    /// 오류 해결 기록.
    pub fn record_error_resolved(&mut self, text: &str) {
        self.record(ERROR_RESOLVED, text);
    }

    /// 세션 상태 리듀스.
    pub fn session_state(&self) -> SessionState {
        self.journal.reduce_to_state()
    }

    /// 재개 스냅샷 텍스트 — 원본 `ResumeSnapshotText`.
    /// 모델이 재개 시 받는 텍스트(세션 상태 요약).
    pub fn resume_snapshot_text(&self) -> String {
        let state = self.session_state();
        let mut lines: Vec<String> = Vec::new();
        if !state.decisions.is_empty() {
            lines.push("사용자 결정:".to_string());
            for d in &state.decisions {
                lines.push(format!("  - {}", d));
            }
        }
        if !state.rules.is_empty() {
            lines.push("규칙:".to_string());
            for r in &state.rules {
                lines.push(format!("  - {}", r));
            }
        }
        if !state.unresolved_errors.is_empty() {
            lines.push("미해소 오류:".to_string());
            for e in &state.unresolved_errors {
                lines.push(format!("  - {}", e));
            }
        }
        if !state.resolved_errors.is_empty() {
            lines.push("해결된 오류:".to_string());
            for e in &state.resolved_errors {
                lines.push(format!("  - {}", e));
            }
        }
        if lines.is_empty() {
            String::new()
        } else {
            format!("이전 세션 상태:\n{}", lines.join("\n"))
        }
    }
}

impl EventJournal {
    pub fn len(&self) -> usize {
        self.events.len()
    }

    pub fn save(&self) {
        let dir = self.workspace.join(".connect-code");
        if let Ok(_) = std::fs::create_dir_all(&dir) {
            if let Ok(raw) = serde_json::to_string_pretty(&self.events) {
                let _ = std::fs::write(dir.join("journal.json"), raw);
            }
        }
    }

    pub fn to_json(&self) -> Value {
        json!({ "events": self.events.len() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn record_and_filter() {
        let dir = std::env::temp_dir().join(format!("connect-journal-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let mut j = EventJournal::new(&dir);
        j.record(USER_DECISION, "Korean output", 1);
        j.record(RULE, "no secrets", 1);
        j.record(ERROR, "build failed", 2);
        assert_eq!(j.of_kind(USER_DECISION).len(), 1);
        assert_eq!(j.of_kind(ERROR).len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resume_snapshot_lists_facts() {
        let dir = std::env::temp_dir().join(format!("connect-journal2-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let mut j = EventJournal::new(&dir);
        j.record(USER_DECISION, "use Rust", 1);
        j.record(RULE, "small diffs", 1);
        j.record(ERROR, "test red", 2);
        let snap = j.resume_snapshot();
        assert!(snap.contains("결정: use Rust"));
        assert!(snap.contains("규칙: small diffs"));
        assert!(snap.contains("오류(미해소): test red"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_snapshot_is_empty() {
        let dir = std::env::temp_dir().join(format!("connect-journal3-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let j = EventJournal::new(&dir);
        assert_eq!(j.resume_snapshot(), "");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn event_journal_recorder_turn_tracking() {
        let dir = std::env::temp_dir().join(format!("connect-rec-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let mut rec = EventJournalRecorder::new(&dir);
        rec.record_decision("use Rust");
        rec.next_turn();
        rec.record_rule("small diffs");
        rec.next_turn();
        rec.record_error("build failed");
        rec.record_error_resolved("build failed");
        let state = rec.session_state();
        assert_eq!(state.decisions.len(), 1);
        assert_eq!(state.rules.len(), 1);
        assert_eq!(state.unresolved_errors.len(), 0);
        assert_eq!(state.resolved_errors.len(), 1);
        let snap = rec.resume_snapshot_text();
        assert!(snap.contains("사용자 결정"));
        assert!(snap.contains("use Rust"));
        assert!(snap.contains("규칙"));
        assert!(snap.contains("small diffs"));
        assert!(snap.contains("해결된 오류"));
        assert!(snap.contains("build failed"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn session_state_reducer_error_resolution() {
        let dir = std::env::temp_dir().join(format!("connect-red-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let mut j = EventJournal::new(&dir);
        j.record(ERROR, "error A", 1);
        j.record(ERROR, "error B", 2);
        j.record(ERROR_RESOLVED, "error A", 3);
        let state = j.reduce_to_state();
        assert_eq!(state.unresolved_errors, vec!["error B"]);
        assert_eq!(state.resolved_errors, vec!["error A"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resume_snapshot_text_empty_state() {
        let dir = std::env::temp_dir().join(format!("connect-snap-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let rec = EventJournalRecorder::new(&dir);
        assert_eq!(rec.resume_snapshot_text(), "");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
