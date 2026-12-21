//! SessionView — 웹뷰 세션 관리.
//!
//! 원본 `src/ui/host/SessionView.ts` 의 핵심. 세션 목록·선택·이력 관리를
//! 웹뷰 프로토콜 메시지로 변환한다.

use crate::session;
use serde_json::{json, Value};
use std::io::Write;

/// 웹뷰 세션 뷰 — 세션 목록·선택·이력 관리.
pub struct SessionView {
    session_file: std::path::PathBuf,
}

impl SessionView {
    pub fn new(session_file: &std::path::Path) -> Self {
        SessionView {
            session_file: session_file.to_path_buf(),
        }
    }

    fn write(&mut self, message: Value) {
        let line = message.to_string();
        let _ = std::io::stdout().write_all(line.as_bytes());
        let _ = std::io::stdout().write_all(b"\n");
        let _ = std::io::stdout().flush();
    }

    /// 세션 목록 — 원본 `SessionView.listSessions` (`renameSupported: true` 포함).
    pub fn list_sessions(&mut self) {
        let sessions = crate::agent::list_sessions(&self.session_file);
        self.write(json!({ "type": "sessionList", "sessions": sessions, "renameSupported": true }));
    }

    /// 새 대화 — 원본 `SessionView.newSession`.
    pub fn new_session(&mut self) {
        self.write(json!({ "type": "session", "action": "new", "sessionId": null }));
    }

    /// 대화 복원 — 원본 `SessionView.restoreSession`.
    pub fn restore_session(&mut self) {
        self.write(json!({ "type": "session", "action": "restore" }));
    }

    /// 대화 열기 — 원본 `SessionView.loadSession`.
    pub fn load_session(&mut self, id: &str) {
        let history = self.read_session_history(id);
        self.write(json!({
            "type": "session",
            "action": "load",
            "sessionId": id,
            "history": history,
        }));
    }

    /// 전환 시 그리는 세 줄 — 원본 `sessionSwitchMessages`.
    ///
    /// 셋째 줄(`sessionRestored`) 이 없으면 화면은 대화를 다시 그리기만 하고
    /// "어떤 대화를 연 것" 을 모른다 (Rust 화면이 `sessionRestored` 를 처리하고 있다).
    pub fn switch_messages(&self, action: &str) -> Vec<Value> {
        let id = crate::session::active_conversation_id(&self.session_file);
        let shown = crate::session::active_display_messages(&self.session_file);
        let title = crate::session::active_conversation_title(&self.session_file).unwrap_or_default();
        let estimated_tokens = if shown.is_empty() {
            0
        } else {
            let full_history = id
                .as_deref()
                .map(|sid| self.read_session_history(sid))
                .unwrap_or_default();
            let msgs = if full_history.is_empty() { &shown } else { &full_history };
            crate::compact::ContextCompactor::new(Default::default()).total_tokens(msgs)
        };
        let mut lines = Vec::new();
        // `restore` 는 떠나지 않으니 지울 것이 없다 (빈 대화면 지울 것도 없고).
        if action != "restore" || !shown.is_empty() {
            lines.push(json!({ "type": "clearChat" }));
        }
        if !shown.is_empty() {
            lines.push(json!({ "type": "restoreMessages", "value": shown, "estimatedTokens": estimated_tokens }));
        }
        // `title` 이 없으면 화면은 "옛 호스트" 로 보고 머리글을 그대로 둔다 — 그래서 대화를 바꿔도
        // 직전 대화의 이름이 남았다 (QA 2026-11-21 BUG-027). 빈 글이면 앱 이름으로 돌아간다.
        lines.push(json!({
            "type": "sessionRestored",
            "sessionId": id.map(Value::from).unwrap_or(Value::Null),
            "title": title,
            "messages": shown,
            "estimatedTokens": estimated_tokens,
        }));
        lines
    }

    /// 세션 파일에서 대화 이력 읽기.
    fn read_session_history(&self, id: &str) -> Vec<Value> {
        let raw = match std::fs::read_to_string(&self.session_file) {
            Ok(r) => r,
            Err(_) => return vec![],
        };
        // 메모장 등이 붙인 BOM 때문에 빈 대화로 읽히지 않게 한다 — `session.rs` 와 같은 규칙 (plan/41 Q-44).
        let v: Value = match serde_json::from_str(raw.trim_start_matches('\u{feff}')) {
            Ok(v) => v,
            Err(_) => return vec![],
        };
        v["conversations"]
            .as_array()
            .and_then(|a| a.iter().find(|c| c["id"] == id))
            .map(crate::session::transcript_of)
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// plan/41 Q-44: BOM 이 붙은 세션 파일도 빈 대화로 읽히지 않는다.
    #[test]
    fn a_session_file_with_a_bom_is_not_read_as_empty() {
        let root = std::env::temp_dir().join(format!("connect-sv-bom-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("session.json");
        let id = crate::session::start_new_conversation(&file).unwrap();
        let body = json!({
            "active": id,
            "conversations": [ { "id": id, "messages": [ { "role": "user", "content": "hello" } ] } ]
        })
        .to_string();
        std::fs::write(&file, format!("\u{feff}{body}")).unwrap();
        let lines = SessionView::new(&file).switch_messages("new");
        assert_eq!(lines[1]["value"].as_array().map(|a| a.len()), Some(1), "BOM 파일이 빈 대화로 읽혔다: {lines:?}");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 배선 검증 — 전환 메시지는 세 줄(화면이 `sessionRestored` 를 처리하고 있다).
    #[test]
    fn switch_messages_emits_the_three_lines() {
        let root = std::env::temp_dir().join(format!("connect-sv2-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("session.json");
        let id = crate::session::start_new_conversation(&file).unwrap();
        std::fs::write(
            &file,
            json!({
                "active": id,
                "conversations": [ { "id": id, "messages": [ { "role": "user", "content": "hello" } ] } ]
            })
            .to_string(),
        )
        .unwrap();

        let lines = SessionView::new(&file).switch_messages("new");
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0]["type"], "clearChat");
        assert_eq!(lines[1]["type"], "restoreMessages");
        assert_eq!(lines[1]["value"].as_array().unwrap().len(), 1);
        assert_eq!(lines[2]["type"], "sessionRestored");
        assert_eq!(lines[2]["sessionId"], id);
        assert_eq!(lines[2]["messages"].as_array().unwrap().len(), 1);
        // BUG-027: 전환한 대화의 이름이 실린다 — 없으면 머리글에 직전 대화 이름이 남는다.
        assert_eq!(lines[2]["title"], "hello");
        assert!(lines[2]["estimatedTokens"].as_u64().unwrap_or(0) > 0);

        // 빈 대화의 `restore` — clearChat 없음, sessionRestored 는 남는다.
        let empty = std::env::temp_dir().join(format!("connect-sv3-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&empty).unwrap();
        let lines2 = SessionView::new(&empty.join("session.json")).switch_messages("restore");
        assert_eq!(lines2.len(), 1);
        // 빈 대화는 빈 이름 — 화면은 앱 이름으로 돌아간다.
        assert_eq!(lines2[0]["title"], "");
        assert_eq!(lines2[0]["type"], "sessionRestored");
        assert_eq!(lines2[0]["estimatedTokens"], 0);
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&empty);
    }

    #[test]
    fn session_view_new_session() {
        let root = std::env::temp_dir().join(format!("connect-sv-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&root);
        let file = root.join("session.json");
        let mut sv = SessionView::new(&file);
        // 새 대화 메시지 형식 확인.
        sv.new_session();
        let _ = std::fs::remove_dir_all(&root);
    }
}