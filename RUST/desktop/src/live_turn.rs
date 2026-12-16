//! 진행 중인 차례의 화면 메시지 보관 — 새로고침한 화면에 다시 보낸다 (BUG-606).
//!
//! 세션 파일에는 끝난 차례만 있다. 승인 카드를 기다리는 중에 화면을 새로 열면
//! 그 차례의 글 · 도구 카드 · 승인 카드 · 게이지는 여기에서만 되살릴 수 있다.

use serde_json::Value;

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
        let Ok(message) = serde_json::from_str::<Value>(line) else {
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
        self.messages.push(message);
        if self.messages.len() > LIMIT {
            // 응답을 기다리는 카드와 차례의 시작은 버리지 않는다.
            let droppable = self.messages.iter().position(|m| {
                !matches!(
                    m["type"].as_str(),
                    Some("streamStart" | "permissionRequest" | "permissionResolved" | "userQuestion")
                )
            });
            self.messages.remove(droppable.unwrap_or(0));
        }
    }

    pub fn messages(&self) -> &[Value] {
        &self.messages
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
