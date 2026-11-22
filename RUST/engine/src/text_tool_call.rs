//! 텍스트 function-call 파싱 — 원본 `src/providers` 의 `sseParser` text fallback / `toolCallBridge` 핵심.
//!
//! 일부 프로바이더는 구조적 `tool_calls` 필드 없이 **본문에 도구 호출을 텍스트로**
//! 넣는다. 이 모듈은 그 텍스트를 `ToolCall` 로 파싱한다:
//! - ```` ```tool_call ```` 코드 블록 — `{ "name": ..., "arguments": {...} }` JSON.
//! - `name({...})` 형태 — `write_file({"path": "a"})`.
//!
//! `provider.rs`(structured SSE) 와 별개로 자기 완결적·테스트 가능하다.
//! 원본의 `toolMapping`(alias) 은 `tools.rs::ToolSpec.aliases` 에 이미 있고,
//! `MessageAdapter`/`servedModel`/`url.ts` 는 재구현하지 않는다.

use serde_json::{json, Value};

/// 한 텍스트 도구 호출 — `provider.rs::ToolCall` 과 같은 형태.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct TextToolCall {
    pub name: String,
    pub input: Value,
}

/// 텍스트에서 도구 호출을 파싱 — 원본 `sseParser` text fallback.
///
/// 1. ```` ```tool_call ```` 코드 블록 안의 JSON(`name`+`arguments`).
/// 2. `name({...})` — 이름(알파벳·`_`·`-`) + JSON 객체 인자.
pub fn parse_text_tool_calls(text: &str) -> Vec<TextToolCall> {
    let mut out: Vec<TextToolCall> = Vec::new();
    // 1) ```tool_call 코드 블록.
    for block in extract_code_blocks(text, "tool_call") {
        if let Ok(v) = serde_json::from_str::<Value>(&block) {
            if let (Some(name), Some(args)) = (v["name"].as_str(), v.get("arguments")) {
                if !name.is_empty() {
                    out.push(TextToolCall {
                        name: name.to_string(),
                        input: args.clone(),
                    });
                }
            }
        }
    }
    // 2) name({...}) 형태.
    for (name, args) in extract_call_exprs(text) {
        if let Ok(v) = serde_json::from_str::<Value>(&args) {
            if v.is_object() {
                out.push(TextToolCall { name, input: v });
            }
        }
    }
    out
}

/// ```` ```<lang> ```` 코드 블록 본문 목록.
fn extract_code_blocks(text: &str, lang: &str) -> Vec<String> {
    let mut out = Vec::new();
    let marker = format!("```{lang}");
    let mut rest = text;
    while let Some(start) = rest.find(&marker) {
        let after = &rest[start + marker.len()..];
        let Some(end) = after.find("```") else {
            break;
        };
        out.push(after[..end].trim().to_string());
        rest = &after[end + 3..];
    }
    out
}

/// `name({...})` 표현식 — 이름 + 중괄호 균형 JSON 본문.
fn extract_call_exprs(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let bytes: Vec<char> = text.chars().collect();
    let n = bytes.len();
    let mut i = 0;
    while i < n {
        let c = bytes[i];
        if c.is_alphabetic() || c == '_' {
            // 이름 수집.
            let start = i;
            while i < n && (bytes[i].is_alphanumeric() || bytes[i] == '_' || bytes[i] == '-') {
                i += 1;
            }
            let name: String = bytes[start..i].iter().collect();
            // 이름 다음 공백을 건너뛰고 `(` 기대.
            let mut j = i;
            while j < n && bytes[j].is_whitespace() {
                j += 1;
            }
            if j < n && bytes[j] == '(' {
                // 중괄호 균형으로 JSON 본문 추출.
                let mut depth = 0;
                let mut k = j + 1;
                let mut in_str = false;
                let mut esc = false;
                let mut body_start = k;
                let mut found = false;
                while k < n {
                    let ch = bytes[k];
                    if in_str {
                        if esc {
                            esc = false;
                        } else if ch == '\\' {
                            esc = true;
                        } else if ch == '"' {
                            in_str = false;
                        }
                    } else {
                        match ch {
                            '"' => in_str = true,
                            '{' => {
                                if depth == 0 {
                                    body_start = k;
                                }
                                depth += 1;
                            }
                            '}' => {
                                depth -= 1;
                                if depth == 0 {
                                    found = true;
                                    break;
                                }
                            }
                            _ => {}
                        }
                    }
                    k += 1;
                }
                if found {
                    let body: String = bytes[body_start..=k].iter().collect();
                    out.push((name, body));
                    i = k + 1;
                    continue;
                }
            }
        }
        i += 1;
    }
    out
}

/// `TextToolCall` → `provider.rs::ToolCall`(id 자동 부여).
pub fn to_tool_calls(calls: &[TextToolCall]) -> Vec<crate::provider::ToolCall> {
    calls
        .iter()
        .enumerate()
        .map(|(i, c)| crate::provider::ToolCall {
            id: format!("tc-{i}"),
            name: c.name.clone(),
            input: c.input.clone(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tool_call_code_block() {
        let text = "결론: 파일을 쓰겠습니다.\n```tool_call\n{\"name\": \"write_file\", \"arguments\": {\"path\": \"a.txt\", \"content\": \"hi\"}}\n```\n끝.";
        let calls = parse_text_tool_calls(text);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "write_file");
        assert_eq!(calls[0].input["path"], "a.txt");
        assert_eq!(calls[0].input["content"], "hi");
    }

    #[test]
    fn parses_call_expression() {
        let text = "이제 실행합니다: read_file({\"path\": \"b.md\"}) 그리고 끝.";
        let calls = parse_text_tool_calls(text);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "read_file");
        assert_eq!(calls[0].input["path"], "b.md");
    }

    #[test]
    fn no_tool_calls_in_plain_text() {
        assert!(parse_text_tool_calls("단순 텍스트, 도구 없음").is_empty());
        // 불완전 JSON — 무시.
        assert!(parse_text_tool_calls("read_file({\"path\": ").is_empty());
    }

    #[test]
    fn to_tool_calls_assigns_ids() {
        let tcs = vec![
            TextToolCall {
                name: "a".into(),
                input: json!({}),
            },
            TextToolCall {
                name: "b".into(),
                input: json!({}),
            },
        ];
        let tcs2 = to_tool_calls(&tcs);
        assert_eq!(tcs2[0].id, "tc-0");
        assert_eq!(tcs2[1].id, "tc-1");
        assert_eq!(tcs2[1].name, "b");
    }
}
