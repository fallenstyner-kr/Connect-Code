//! 진행 중인 차례의 화면 메시지 보관 — 새로고침한 화면에 다시 보낸다 (BUG-606).
//!
//! 세션 파일에는 끝난 차례만 있다. 승인 카드를 기다리는 중에 화면을 새로 열면
//! 그 차례의 글 · 도구 카드 · 승인 카드 · 게이지는 여기에서만 되살릴 수 있다.

use connect_engine::storage::{file_stamp, FileStamp};
use serde_json::Value;
use std::path::Path;

/// 보관하는 메시지 수 상한. 이어지는 글 조각은 하나로 합치므로 카드가 아주 많은 차례에서만 닿는다.
const LIMIT: usize = 600;

#[derive(Default)]
pub struct LiveTurn {
    messages: Vec<Value>,
}

impl LiveTurn {
    /// 새 차례를 시작하거나 차례가 끝났다.
    pub fn clear(&mut self) {
        self.messages.clear();
    }

    /// 엔진이 낸 줄 하나. `streamEnd` 뒤의 차례는 세션 기록이 갖고 있으므로 비운다.
    pub fn record(&mut self, line: &str) {
        let Ok(mut message) = serde_json::from_str::<Value>(line) else {
            return;
        };
        let kind = message["type"].as_str().unwrap_or("").to_string();
        if kind == "streamEnd" {
            self.clear();
            return;
        }
        if matches!(kind.as_str(), "streamChunk" | "reasoningChunk") {
            if let Some(last) = self.messages.last_mut().filter(|m| m["type"] == kind.as_str()) {
                // Q-10: 조각마다 누적 문자열 전체를 다시 만들지 않고 제자리에 덧붙인다(긴 답에서 조각 수의 제곱으로 복사하던 것).
                let chunk = message["value"].as_str().unwrap_or("");
                match &mut last["value"] {
                    Value::String(text) => text.push_str(chunk),
                    other => *other = Value::String(chunk.to_string()),
                }
                return;
            }
        }
        if kind == "agentRun" {
            // plan/49 M-55: 하위 에이전트의 진행은 실행마다 마지막 상태만 남긴다 — 쌓아 두면 상한을 채워 도구 카드를 밀어낸다.
            // 화면처럼 새 값을 덧씌운다: 끝 이벤트에는 하던 일이 실려 있지 않다.
            let seen = self.messages.iter_mut().find(|m| m["type"] == "agentRun" && m["runId"].is_string() && m["runId"] == message["runId"]);
            if let (Some(seen), Some(new)) = (seen.and_then(Value::as_object_mut), message.as_object_mut()) {
                seen.append(new);
                return;
            }
        }
        self.messages.push(message);
        if self.messages.len() > LIMIT {
            // 응답을 기다리는 카드와 차례의 시작, 끝나지 않은 위임은 버리지 않는다.
            let droppable = self.messages.iter().position(|m| {
                !matches!(
                    m["type"].as_str(),
                    Some("streamStart" | "permissionRequest" | "permissionResolved" | "userQuestion")
                ) && !self.is_open_delegation(m)
            });
            self.messages.remove(droppable.unwrap_or(0));
        }
    }

    pub fn messages(&self) -> &[Value] {
        &self.messages
    }

    /// 하위 에이전트가 일하거나 그 결과를 병합하는 중인가 — 멈출 때 하던 일을 브랜치에 저장할 시간이 필요하다.
    pub fn agents_at_work(&self) -> bool {
        self.messages.iter().any(|m| self.is_open_delegation(m))
    }

    fn is_open_delegation(&self, m: &Value) -> bool {
        m["type"] == "toolStart"
            && matches!(m["toolUse"]["name"].as_str(), Some("delegate_task" | "apply_agent_merge"))
            && !self.messages.iter().any(|end| end["type"] == "toolEnd" && end["toolUse"]["id"] == m["toolUse"]["id"])
    }

    /// 엔진이 "중지됨" 카드를 이미 냈는가.
    pub fn shows_stopped(&self) -> bool {
        self.messages.iter().any(|m| m["type"] == "error" && m["stopReason"] == "aborted")
    }
}

/// [`ShownConversation::changed_elsewhere`] 의 답.
#[derive(Debug, PartialEq, Eq)]
pub enum Elsewhere {
    Same,
    Changed,
    /// 화면을 그릴 때 다른 프로그램이 잡고 있던 파일을 이제 읽을 수 있다.
    Readable,
    /// 파일이 깨졌다 — 세션 쪽이 남긴 안내(백업 위치)다.
    Damaged(String),
}

/// 화면이 보여 주고 있는 저장된 대화 — 명령줄이나 다른 창이 바꿨는지 가른다 (49차 BUG-029 · 110).
/// 이 창이 바꾸는 동안(실행 · 대화 전환)에는 모른다고 두고, 쉬는 때 다시 적는다.
#[derive(Default)]
pub struct ShownConversation {
    seen: Option<(Option<FileStamp>, u64)>,
    /// 다른 프로그램이 파일을 잡고 있어 대화를 읽지 못한 채 그렸다.
    unread: bool,
}

impl ShownConversation {
    /// 이 창이 파일을 바꾼다 — 그 결과는 화면에 이미 있다.
    pub fn forget(&mut self) {
        self.seen = None;
    }

    /// 저장된 대화로 화면을 다시 그렸다.
    pub fn redrawn(&mut self) {
        (self.seen, self.unread) = (None, false);
    }

    /// 읽지 못한 채 그렸다 — 읽을 수 있게 되면 [`Self::changed_elsewhere`] 가 `Readable` 을 돌려준다.
    pub fn mark_unread(&mut self) {
        (self.seen, self.unread) = (None, true);
    }

    pub fn is_unread(&self) -> bool {
        self.unread
    }

    pub fn is_unknown(&self) -> bool {
        self.seen.is_none() && !self.unread
    }

    /// 모르는 상태면 지금 파일이 화면에 있는 대화다.
    pub fn remember_if_unknown(&mut self, session_file: &Path) {
        if self.is_unknown() {
            let stamp = file_stamp(session_file);
            self.seen = Some((stamp, fingerprint(session_file)));
        }
    }

    /// 화면과 다른 대화가 저장돼 있는가. `Changed` 를 돌려준 뒤에는 그 내용을 본 것으로 친다(부른 쪽이 다시 그린다).
    /// 파일이 그대로면 읽지 않고, 보이는 글이 같으면(이름 바꾸기 · 고정) 바뀐 것으로 치지 않는다.
    pub fn changed_elsewhere(&mut self, session_file: &Path) -> Elsewhere {
        if self.unread {
            if connect_engine::session::is_held_now(session_file) {
                return Elsewhere::Same;
            }
            self.unread = false;
            self.remember_if_unknown(session_file);
            return Elsewhere::Readable;
        }
        let Some((stamp, shown)) = self.seen else { return Elsewhere::Same };
        let now = file_stamp(session_file);
        // 잡혀 있는 파일은 빈 대화로 읽힌다 — 놓으면 다시 본다.
        if now == stamp || connect_engine::session::is_held_now(session_file) {
            return Elsewhere::Same;
        }
        let stored = fingerprint(session_file);
        // 방금 읽다가 깨진 것을 알았다 — 빈 대화로 읽힌 값은 적지 않는다.
        if let Some(message) = connect_engine::session::take_corrupt_notice(session_file) {
            self.seen = Some((now, shown));
            return Elsewhere::Damaged(message);
        }
        self.seen = Some((now, stored));
        if stored == shown { Elsewhere::Same } else { Elsewhere::Changed }
    }
}

/// 활성 대화의 id 와 화면에 보이는 글.
fn fingerprint(session_file: &Path) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    connect_engine::session::active_conversation_id(session_file).hash(&mut hasher);
    for message in connect_engine::session::active_display_messages(session_file) {
        message["role"].as_str().hash(&mut hasher);
        message["content"].as_str().hash(&mut hasher);
    }
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agents_are_at_work_until_every_delegation_ended() {
        let mut live = LiveTurn::default();
        let mut line = |value: Value| {
            live.record(&value.to_string());
            (live.agents_at_work(), live.shows_stopped())
        };
        let start = |id: &str, name: &str| serde_json::json!({ "type": "toolStart", "toolUse": { "id": id, "name": name, "input": {} } });
        let end = |id: &str| serde_json::json!({ "type": "toolEnd", "toolUseId": id, "toolUse": { "id": id }, "ok": true });
        assert_eq!(line(start("b", "bash")), (false, false));
        assert_eq!(line(start("d1", "delegate_task")), (true, false));
        line(start("d2", "delegate_task"));
        assert_eq!(line(end("d1")), (true, false));
        assert_eq!(line(end("d2")), (false, false));
        assert_eq!(line(start("m", "apply_agent_merge")), (true, false));
        assert_eq!(line(serde_json::json!({ "type": "error", "message": "x", "stopReason": "aborted" })), (true, true));
        assert_eq!(line(serde_json::json!({ "type": "streamEnd" })), (false, false));
    }

    fn store(file: &Path, active: &str, conversations: &[(&str, &[(&str, &str)])]) {
        let conversations: Vec<Value> = conversations
            .iter()
            .map(|(id, messages)| {
                let messages: Vec<Value> = messages.iter().map(|(role, content)| serde_json::json!({ "role": role, "content": content })).collect();
                serde_json::json!({ "id": id, "messages": messages })
            })
            .collect();
        std::fs::write(file, serde_json::json!({ "active": active, "conversations": conversations }).to_string()).unwrap();
    }

    /// 다른 프로그램이 글을 더하거나 다른 대화로 바꾸면 알아챈다 — 이 창이 바꾼 것(`forget`)은 아니다.
    #[test]
    fn a_change_by_another_program_is_noticed_and_our_own_is_not() {
        let dir = std::env::temp_dir().join(format!("connect-shown-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("session.json");
        let first: &[(&str, &str)] = &[("user", "q1"), ("assistant", "a1")];
        store(&file, "c1", &[("c1", first)]);
        let mut shown = ShownConversation::default();
        assert_eq!(shown.changed_elsewhere(&file), Elsewhere::Same, "아직 그린 적이 없으면 다시 그리지 않는다");
        shown.remember_if_unknown(&file);
        assert_eq!(shown.changed_elsewhere(&file), Elsewhere::Same);
        // 내용이 같은 다시 쓰기(이름 바꾸기 · 고정).
        std::fs::write(&file, std::fs::read_to_string(&file).unwrap() + " ").unwrap();
        assert_eq!(shown.changed_elsewhere(&file), Elsewhere::Same, "보이는 글이 같으면 그대로 둔다");
        store(&file, "c1", &[("c1", &[("user", "q1"), ("assistant", "a1"), ("user", "from the terminal"), ("assistant", "a2")])]);
        assert_eq!(shown.changed_elsewhere(&file), Elsewhere::Changed, "명령줄이 더한 글");
        assert_eq!(shown.changed_elsewhere(&file), Elsewhere::Same, "한 번 알리면 본 것이다");
        store(&file, "c2", &[("c1", first), ("c2", &[("user", "other window")])]);
        assert_eq!(shown.changed_elsewhere(&file), Elsewhere::Changed, "다른 창이 새 대화를 열었다");
        shown.forget();
        store(&file, "c2", &[("c2", &[("user", "our own run")])]);
        shown.remember_if_unknown(&file);
        assert_eq!(shown.changed_elsewhere(&file), Elsewhere::Same);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 다른 프로그램이 잡고 있어 읽지 못한 대화는 비어 있는 것이 아니다 — 놓으면 다시 그린다.
    #[cfg(windows)]
    #[test]
    fn a_held_file_is_read_again_when_it_is_released() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = std::env::temp_dir().join(format!("connect-held-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("session.json");
        let hold = || std::fs::OpenOptions::new().read(true).share_mode(0).open(&file).unwrap();
        store(&file, "c1", &[("c1", &[("user", "q1")])]);
        let mut shown = ShownConversation::default();
        let held = hold();
        shown.mark_unread();
        shown.remember_if_unknown(&file);
        shown.forget();
        assert_eq!(shown.changed_elsewhere(&file), Elsewhere::Same, "아직 잡혀 있다");
        drop(held);
        assert_eq!(shown.changed_elsewhere(&file), Elsewhere::Readable);
        assert_eq!(shown.changed_elsewhere(&file), Elsewhere::Same);
        // 그린 뒤에 바뀌고 잡힌 파일을 빈 대화로 다시 그리지 않는다.
        store(&file, "c1", &[("c1", &[("user", "q1"), ("assistant", "a1")])]);
        let held = hold();
        assert_eq!(shown.changed_elsewhere(&file), Elsewhere::Same);
        drop(held);
        assert_eq!(shown.changed_elsewhere(&file), Elsewhere::Changed);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 깨진 파일은 다른 창이 바꾼 것이 아니다.
    #[test]
    fn a_damaged_file_is_told_apart_from_a_change() {
        let dir = std::env::temp_dir().join(format!("connect-damaged-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("session.json");
        store(&file, "c1", &[("c1", &[("user", "q1")])]);
        let mut shown = ShownConversation::default();
        shown.remember_if_unknown(&file);
        std::fs::write(&file, "{ this is not json").unwrap();
        assert!(matches!(shown.changed_elsewhere(&file), Elsewhere::Damaged(message) if !message.is_empty()));
        assert_eq!(shown.changed_elsewhere(&file), Elsewhere::Same, "한 번만 알린다");
        store(&file, "c1", &[("c1", &[("user", "q1")])]);
        assert_eq!(shown.changed_elsewhere(&file), Elsewhere::Same, "고친 파일이 화면과 같다");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn types(turn: &LiveTurn) -> Vec<String> {
        turn.messages()
            .iter()
            .map(|m| m["type"].as_str().unwrap_or("").to_string())
            .collect()
    }

    /// Q-10 — 아주 많은 조각도 하나로 이어 붙고 내용이 보존된다.
    #[test]
    fn many_chunks_join_in_place_without_losing_text() {
        let mut turn = LiveTurn::default();
        turn.record(r#"{"type":"streamStart"}"#);
        for _ in 0..20_000 {
            turn.record(r#"{"type":"streamChunk","value":"가나다"}"#);
        }
        assert_eq!(types(&turn), ["streamStart", "streamChunk"]);
        assert_eq!(turn.messages()[1]["value"].as_str().unwrap().chars().count(), 60_000);
    }

    #[test]
    fn keeps_cards_and_joins_text_until_the_turn_ends() {
        let mut turn = LiveTurn::default();
        turn.record(r#"{"type":"streamStart"}"#);
        turn.record(r#"{"type":"streamChunk","value":"AB"}"#);
        turn.record(r#"{"type":"streamChunk","value":"CD"}"#);
        turn.record("not json");
        turn.record(r#"{"type":"permissionRequest","request":{"requestId":"r1"}}"#);
        assert_eq!(types(&turn), ["streamStart", "streamChunk", "permissionRequest"]);
        assert_eq!(turn.messages()[1]["value"], "ABCD");
        turn.record(r#"{"type":"streamEnd"}"#);
        assert!(turn.messages().is_empty());
    }

    #[test]
    fn the_limit_drops_old_output_but_not_waiting_cards() {
        let mut turn = LiveTurn::default();
        turn.record(r#"{"type":"streamStart"}"#);
        turn.record(r#"{"type":"permissionRequest","request":{"requestId":"r1"}}"#);
        for _ in 0..(LIMIT + 20) {
            turn.record(r#"{"type":"progress","event":{}}"#);
        }
        assert_eq!(turn.messages().len(), LIMIT);
        assert_eq!(types(&turn)[..2], ["streamStart", "permissionRequest"]);
    }

    /// plan/49 M-55 — 하위 에이전트의 진행 이벤트는 실행마다 마지막 상태 하나만 남아 도구 카드를 밀어내지 않는다.
    #[test]
    fn agent_progress_keeps_one_entry_per_run_and_does_not_push_out_tool_cards() {
        let mut turn = LiveTurn::default();
        turn.record(r#"{"type":"streamStart"}"#);
        turn.record(r#"{"type":"toolStart","toolUse":{"id":"e1","name":"edit_file"}}"#);
        turn.record(r#"{"type":"toolEnd","toolUse":{"id":"e1"},"ok":true}"#);
        turn.record(r#"{"type":"toolStart","toolUse":{"id":"d1","name":"delegate_task"}}"#);
        for tools in 0..1_000 {
            for run in ["r1", "r2"] {
                let event = serde_json::json!({ "type": "agentRun", "runId": run, "status": "running", "objective": "o", "tools": tools });
                turn.record(&event.to_string());
            }
        }
        assert_eq!(types(&turn), ["streamStart", "toolStart", "toolEnd", "toolStart", "agentRun", "agentRun"]);
        assert!(turn.agents_at_work(), "위임이 끝나지 않았다");
        assert_eq!((&turn.messages()[4]["runId"], &turn.messages()[4]["tools"]), (&"r1".into(), &999.into()));
        // 마지막 상태로 바뀌되, 끝 이벤트에 없는 값(하던 일)은 화면처럼 남긴다.
        turn.record(r#"{"type":"agentRun","runId":"r1","status":"cancelled"}"#);
        assert_eq!(turn.messages().len(), 6);
        assert_eq!((&turn.messages()[4]["status"], &turn.messages()[4]["objective"]), (&"cancelled".into(), &"o".into()));
        assert_eq!(turn.messages()[5]["status"], "running", "다른 실행은 그대로다");
        turn.record(r#"{"type":"toolEnd","toolUse":{"id":"d1"},"ok":true}"#);
        assert!(!turn.agents_at_work());
    }

    /// plan/49 M-55 — 끝나지 않은 위임 · 병합은 다른 메시지가 아무리 많아도 밀려나지 않는다(중지할 때 저장할 시간을 준다).
    #[test]
    fn the_limit_keeps_unfinished_delegations_and_drops_finished_ones() {
        let flood = |turn: &mut LiveTurn| {
            for _ in 0..(LIMIT * 2) {
                turn.record(r#"{"type":"progress","event":{}}"#);
            }
        };
        for name in ["delegate_task", "apply_agent_merge"] {
            let mut turn = LiveTurn::default();
            turn.record(&serde_json::json!({ "type": "toolStart", "toolUse": { "id": "d", "name": name } }).to_string());
            flood(&mut turn);
            assert!(turn.agents_at_work(), "{name}");
            turn.record(r#"{"type":"toolEnd","toolUse":{"id":"d"},"ok":true}"#);
            assert!(!turn.agents_at_work(), "{name}");
            flood(&mut turn);
            assert_eq!(turn.messages().len(), LIMIT);
            assert!(!types(&turn).iter().any(|t| t.starts_with("tool")), "끝난 위임은 여느 카드처럼 밀려난다");
            assert!(!turn.agents_at_work(), "{name}");
        }
    }
}
