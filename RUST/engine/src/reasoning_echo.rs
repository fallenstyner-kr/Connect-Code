//! 추론 에코 — 원본 `src/engine/runtime` 의 `ReasoningEcho` 핵심.
//!
//! 프로바이더 응답의 **추론(reasoning) 내용**을 추출해 출력 이벤트로 포맷한다.
//! `hooks.rs::think_mode_directive`(think 요청 지시) 와 별개로:
//! - `extract_reasoning` — 응답 JSON(`reasoning`/`thinking`/`reasoning_content` 필드)에서 추론 추출.
//! - `format_echo` — 추론을 `<thinking>` 블록으로 포맷(웹뷰/터미널 출력용).
//!
//! 원본의 `RunLease`/`RunAdmissionCoordinator`/`RequestMemorySampler`/`SummaryRequestMetrics`
//! 는 재구현하지 않는다(출력 핵심만 — 외부 의존성 없음).

use serde_json::Value;

/// 응답에서 추론 내용을 추출 — 원본 `ReasoningEcho.extract`.
///
/// 후보 필드(우선순위): `reasoning` → `thinking` → `reasoning_content`.
/// 비어 있으면 `None`.
pub fn extract_reasoning(response: &Value) -> Option<String> {
    for key in ["reasoning", "thinking", "reasoning_content"] {
        if let Some(v) = response[key].as_str() {
            let t = v.trim();
            if !t.is_empty() {
                return Some(t.to_string());
            }
        }
    }
    None
}

/// 추론을 출력 블록으로 포맷 — 원본 `ReasoningEcho.format`.
/// `None` 이면 빈 문자열(출력 안 함).
pub fn format_echo(reasoning: Option<&str>) -> String {
    match reasoning {
        Some(r) => format!("<thinking>\n{r}\n</thinking>"),
        None => String::new(),
    }
}

/// 응답 → 출력 이벤트(추론이 있으면 `reasoning-echo` 이벤트, 없으면 `None`).
pub fn echo_event(response: &Value) -> Option<Value> {
    let r = extract_reasoning(response)?;
    Some(serde_json::json!({
        "type": "reasoning-echo",
        "text": format_echo(Some(&r)),
    }))
}

/// 캐시 키 — 원본 `echoScopeKey`: hash 입력 `strict-echo-v1\0origin\0model\0key` 를 그대로 쓴다
/// (`p8_context::sha256_hex` 는 이 저장소의 house helper).
pub fn echo_scope(base_url: &str, model: &str, api_key: &str) -> String {
    crate::p8_context::sha256_hex(&format!("strict-echo-v1\0{base_url}\0{model}\0{api_key}"))
}

/// 경계 — 원본 `ECHO_MAX_*`.
pub const ECHO_MAX_ENTRIES: usize = 64;
pub const ECHO_MAX_TEXT_CHARS: usize = 64_000;
pub const ECHO_MAX_TOTAL_CHARS: usize = 512_000;

/// 저장된 에코 항목 — 원본 `ReasoningEchoRecord`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct EchoRecord {
    pub scope: String,
    pub tool_call_id: String,
    pub text: String,
}

/// scope 는 sha256 hex 64 — 원본 규칙. 알 수 없으면 드롭한다(추측하지 않는다).
fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b >= b'a' && b <= b'f'))
}

/// 저장된 에코를 규칙대로 읽는다 — 원본 `readReasoningEcho`.
///
/// 알 수 없는 scope ·assistant 도구 호출에 속하지 않는 id 는 **드롭한다**.
/// 마지막 64개를 거꾸로 돌며 채우고(중복 제외), 시크릿은 마스킹한다.
pub fn read_reasoning_echo(value: &Value, messages: &[Value]) -> Vec<EchoRecord> {
    let Some(arr) = value.as_array() else {
        return Vec::new();
    };
    let ids: std::collections::HashSet<&str> = messages
        .iter()
        .filter(|m| m["role"].as_str() == Some("assistant"))
        .flat_map(|m| m["tool_calls"].as_array().into_iter().flatten())
        .filter_map(|c| c["id"].as_str())
        .collect();
    let mut out: Vec<EchoRecord> = Vec::new();
    let mut seen: std::collections::HashSet<(String, String)> = std::collections::HashSet::new();
    let mut chars = 0usize;
    for item in arr.iter().rev().take(ECHO_MAX_ENTRIES) {
        let Some(scope) = item["scope"].as_str().filter(|s| is_sha256_hex(s)) else {
            continue;
        };
        let Some(tool_call_id) = item["toolCallId"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 256 && ids.contains(s))
        else {
            continue;
        };
        let Some(text) = item["text"]
            .as_str()
            .filter(|s| !s.trim().is_empty() && s.chars().count() <= ECHO_MAX_TEXT_CHARS)
        else {
            continue;
        };
        if !seen.insert((scope.to_string(), tool_call_id.to_string())) {
            continue;
        }
        let text = crate::exec_log::redact_secrets(text);
        if chars + text.chars().count() > ECHO_MAX_TOTAL_CHARS {
            continue;
        }
        chars += text.chars().count();
        out.push(EchoRecord {
            scope: scope.to_string(),
            tool_call_id: tool_call_id.to_string(),
            text,
        });
    }
    out.reverse();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn extracts_reasoning_fields() {
        assert_eq!(
            extract_reasoning(&json!({ "reasoning": " step-by-step " })),
            Some("step-by-step".into())
        );
        assert_eq!(
            extract_reasoning(&json!({ "thinking": "t" })),
            Some("t".into())
        );
        assert_eq!(
            extract_reasoning(&json!({ "reasoning_content": "r" })),
            Some("r".into())
        );
        // 없음 / 빈 값 — None.
        assert!(extract_reasoning(&json!({ "content": "hi" })).is_none());
        assert!(extract_reasoning(&json!({ "reasoning": "  " })).is_none());
    }

    #[test]
    fn formats_echo_block() {
        assert_eq!(format_echo(Some("a")), "<thinking>\na\n</thinking>");
        assert_eq!(format_echo(None), "");
        // 이벤트.
        let ev = echo_event(&json!({ "reasoning": "x" })).unwrap();
        assert_eq!(ev["type"], "reasoning-echo");
        assert!(ev["text"].as_str().unwrap().contains("x"));
        assert!(echo_event(&json!({})).is_none());
    }

    /// 배선 검증 — 원본 규칙: 알 수 없는 scope · stale 도구 id 는 드롭, 시크릿은 마스킹.
    #[test]
    fn read_reasoning_echo_keeps_only_verifiable_entries() {
        let scope = "a".repeat(64);
        let messages = vec![json!({
            "role": "assistant",
            "tool_calls": [ { "id": "tc-1" } ]
        })];
        let stored = json!([
            { "scope": scope, "toolCallId": "tc-1", "text": "step one" },
            { "scope": scope, "toolCallId": "tc-1", "text": "step one" },
            { "scope": scope, "toolCallId": "tc-ghost", "text": "stale id — dropped" },
            { "scope": "not-a-sha256", "toolCallId": "tc-1", "text": "unknown scope — dropped" },
            { "scope": scope, "toolCallId": "tc-1", "text": "  " },
            { "scope": scope, "toolCallId": "tc-1", "text": "key: sk-abc123456789" }
        ]);
        let kept = read_reasoning_echo(&stored, &messages);
        // 같은 key 의 중복은 **최신 것**이 이긴다 (원본은 slice(-64).reverse() 로 돈다).
        assert_eq!(kept.len(), 1, "검증되는 것만 남긴다");
        assert_eq!(kept[0].tool_call_id, "tc-1");
        assert!(kept[0].text.contains("[redacted"), "시크릿은 마스킹: {}", kept[0].text);
        // 배열이 아니면 빈 목록(추측하지 않는다).
        assert!(read_reasoning_echo(&json!(null), &messages).is_empty());
    }
}
