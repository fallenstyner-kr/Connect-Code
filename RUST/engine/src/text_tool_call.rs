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
    for (name, args, _) in extract_call_exprs(text) {
        if let Ok(v) = serde_json::from_str::<Value>(&args) {
            if v.is_object() {
                out.push(TextToolCall { name, input: v });
            }
        }
    }
    out
}

/// 글의 끝이 [`parse_text_tool_calls`] 가 읽는 호출이고 그 앞은 짧은 말뿐인가 — 답이나 보고서에 든 예시는 호출이 아니다.
pub fn ends_with_text_call(text: &str) -> bool {
    const LEAD_IN_CHARS: usize = 200;
    let text = text.trim_end_matches(|c: char| c.is_whitespace() || c == '`' || c == ';');
    let total = text.chars().count();
    let calls = extract_call_exprs(text);
    if calls.last().is_some_and(|(_, _, range)| range.end == total) {
        return calls[0].2.start <= LEAD_IN_CHARS;
    }
    text.split_once("```tool_call").is_some_and(|(before, block)| !block.contains("```") && before.chars().count() <= LEAD_IN_CHARS)
}

/// `<tool_call>{"name": …, "arguments": {…}}</tool_call>` — 도구 호출 해석을 켜지 않은 서버가 Qwen·Hermes 계열
/// 모델의 호출을 글로 그대로 보낸다. 안쪽이 `<function=이름><parameter=키>값</parameter></function>` 인 꼴(Qwen3-Coder)도
/// 읽는다 — 그 값은 모두 글자다. 하위 에이전트만 쓴다(plan/49 M-19).
pub fn parse_tagged_tool_calls(text: &str) -> Vec<TextToolCall> {
    text.split("<tool_call>").skip(1).filter_map(|part| Some(tagged_call(part)?.0)).collect()
}

/// [`parse_tagged_tool_calls`] 가 호출로 읽은 부분을 걷어낸 나머지 글.
pub fn without_tagged_tool_calls(text: &str) -> String {
    let mut parts = text.split("<tool_call>");
    let mut out = parts.next().unwrap_or("").to_string();
    for part in parts {
        match tagged_call(part) {
            Some((_, rest)) => out.push_str(rest),
            None => out.extend(["<tool_call>", part]),
        }
    }
    out.trim().to_string()
}

/// `<tool_call>` 뒤의 글 → (호출, 닫는 태그 뒤의 글). 서버가 닫는 태그에서 끊어 보내면 나머지 전부가 호출이다.
fn tagged_call(part: &str) -> Option<(TextToolCall, &str)> {
    let (body, rest) = part.split_once("</tool_call>").unwrap_or((part, ""));
    if let Some(function) = body.trim().strip_prefix("<function=") {
        return Some((function_call(function)?, rest));
    }
    let call: Value = serde_json::from_str(body.trim()).ok()?;
    let input = call.get("arguments").or_else(|| call.get("parameters")).cloned().unwrap_or_else(|| json!({}));
    // 인자를 글로 한 번 더 감싸 적는 모델이 있다.
    let input = input.as_str().and_then(|raw| serde_json::from_str(raw).ok()).unwrap_or(input);
    let call = TextToolCall { name: call["name"].as_str()?.to_string(), input };
    (!call.name.is_empty() && call.input.is_object()).then_some((call, rest))
}

/// `<function=` 뒤의 글 → 호출. 값의 앞뒤 줄바꿈 하나씩은 꼴의 일부다.
fn function_call(text: &str) -> Option<TextToolCall> {
    let (name, params) = text.trim().strip_suffix("</function>")?.split_once('>')?;
    let mut input = serde_json::Map::new();
    for param in params.split("<parameter=").skip(1) {
        let (key, value) = param.split_once('>')?;
        let value = value.trim_end().strip_suffix("</parameter>")?;
        let value = value.strip_prefix('\n').unwrap_or(value);
        input.insert(key.trim().to_string(), json!(value.strip_suffix('\n').unwrap_or(value)));
    }
    let name = name.trim().to_string();
    (!name.is_empty()).then_some(TextToolCall { name, input: Value::Object(input) })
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

/// `name({...})` 표현식 — 이름 + 중괄호 균형 JSON 본문 + 글에서의 자리(글자 수).
fn extract_call_exprs(text: &str) -> Vec<(String, String, std::ops::Range<usize>)> {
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
            // R-05: `(` 바로 다음(공백 제외)에 `{` 가 와야 하고, 균형 잡힌 `}` 다음에 `)` 가 와야 호출식이다.
            // 예전엔 `(` 뒤 어디서든 처음 만난 `{...}` 를 본문으로 삼아, 설명 글 속의 `bash()` 와 뒤쪽 JSON 예시가
            // 합쳐져 실제 도구 호출로 실행됐다.
            if j < n && bytes[j] == '(' {
                let mut k = j + 1;
                while k < n && bytes[k].is_whitespace() {
                    k += 1;
                }
                if k < n && bytes[k] == '{' {
                    let body_start = k;
                    let mut depth = 0usize;
                    let mut in_str = false;
                    let mut esc = false;
                    let mut end = None;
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
                                '{' => depth += 1,
                                '}' => {
                                    depth -= 1;
                                    if depth == 0 {
                                        end = Some(k);
                                        break;
                                    }
                                }
                                _ => {}
                            }
                        }
                        k += 1;
                    }
                    if let Some(end) = end {
                        let mut close = end + 1;
                        while close < n && bytes[close].is_whitespace() {
                            close += 1;
                        }
                        if close < n && bytes[close] == ')' {
                            let body: String = bytes[body_start..=end].iter().collect();
                            out.push((name, body, start..close + 1));
                            i = close + 1;
                            continue;
                        }
                    }
                }
            }
        }
        i += 1;
    }
    out
}

/// 호출마다 고유한 id — 서버가 비워 보냈거나 글에서 뽑아낸 호출용. 턴이 바뀌어도 겹치지 않아야 결과 짝이 맞는다 (CTX-06).
pub fn new_call_id() -> String {
    format!("tc-{}", &uuid::Uuid::new_v4().simple().to_string()[..12])
}

/// `TextToolCall` → `provider.rs::ToolCall`(id 자동 부여).
pub fn to_tool_calls(calls: &[TextToolCall]) -> Vec<crate::provider::ToolCall> {
    calls
        .iter()
        .map(|c| crate::provider::ToolCall {
            id: new_call_id(),
            name: c.name.clone(),
            input: c.input.clone(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tagged_calls() {
        let text = "먼저 봅니다.\n<tool_call>\n{\"name\": \"read_file\", \"arguments\": {\"path\": \"a.txt\"}}\n</tool_call>\n<tool_call>{\"name\": \"glob\", \"arguments\": \"{\\\"pattern\\\": \\\"*.rs\\\"}\"}</tool_call>";
        let calls = parse_tagged_tool_calls(text);
        assert_eq!(calls.len(), 2, "{calls:?}");
        assert_eq!((calls[0].name.as_str(), &calls[0].input["path"]), ("read_file", &json!("a.txt")));
        assert_eq!(calls[1].input["pattern"], "*.rs");
        assert_eq!(without_tagged_tool_calls(text), "먼저 봅니다.");
        for not_a_call in ["<tool_call>{\"name\": \"read_file\"", "<tool_call>설명</tool_call>", "<tool_call><function=read_file><parameter=path>a.t", "글뿐"] {
            assert!(parse_tagged_tool_calls(not_a_call).is_empty(), "{not_a_call}");
            assert_eq!(without_tagged_tool_calls(not_a_call), not_a_call);
        }
        // 서버가 닫는 태그에서 끊어 보낸 호출.
        let cut = "봅니다.\n<tool_call>\n{\"name\": \"read_file\", \"arguments\": {\"path\": \"a.txt\"}}\n";
        assert_eq!(parse_tagged_tool_calls(cut)[0].input["path"], "a.txt");
        assert_eq!(without_tagged_tool_calls(cut), "봅니다.");
    }

    #[test]
    fn parses_the_function_form_of_a_tagged_call() {
        let text = "<tool_call>\n<function=grep>\n<parameter=pattern>\nfn a<T>() {\n  1\n</parameter>\n<parameter=limit>\n5\n</parameter>\n</function>\n</tool_call>\n<tool_call><function=list_dir></function></tool_call>";
        let calls = parse_tagged_tool_calls(text);
        assert_eq!(calls.len(), 2, "{calls:?}");
        assert_eq!((calls[0].name.as_str(), &calls[0].input), ("grep", &json!({ "pattern": "fn a<T>() {\n  1", "limit": "5" })));
        assert_eq!((calls[1].name.as_str(), &calls[1].input), ("list_dir", &json!({})));
        assert_eq!(without_tagged_tool_calls(text), "");
    }

    #[test]
    fn an_example_inside_an_answer_is_not_a_call() {
        let long = "가".repeat(300);
        for call in [
            "read_file({\"path\": \"a\"})",
            "먼저 봅니다: `read_file({\"path\": \"a\"})`\n",
            "```\nread_file({\"path\": \"a\"})\ngrep({\"pattern\": \"b\"});\n```",
            "```tool_call\n{\"name\": \"read_file\", \"arguments\": {}}\n```",
        ] {
            assert!(ends_with_text_call(call), "{call}");
        }
        for answer in [
            "Use read_file({\"path\": \"a\"}).".to_string(),
            "`read_file({\"path\": \"a\"})` 를 부르면 됩니다".to_string(),
            format!("{long} read_file({{\"path\": \"a\"}})"),
            format!("{long}\n```tool_call\n{{}}\n```"),
            "```tool_call\n{}\n```\n이렇게 적습니다.".to_string(),
            "글뿐".to_string(),
        ] {
            assert!(!ends_with_text_call(&answer), "{answer}");
        }
    }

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
    fn call_expression_must_be_name_paren_json_paren() {
        // R-05: 설명 글 속의 `bash()` 와 뒤쪽 JSON 예시가 합쳐져 실행되면 안 된다.
        assert!(parse_text_tool_calls("// see bash() then {\"command\":\"rm\"}").is_empty());
        assert!(parse_text_tool_calls("bash(x) } {\"command\":\"ls\"})").is_empty());
        assert!(parse_text_tool_calls("bash({\"command\":\"ls\"}").is_empty());
        let ok = parse_text_tool_calls("bash( {\"command\":\"ls\"} )");
        assert_eq!(ok.len(), 1);
        assert_eq!(ok[0].name, "bash");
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
        assert!(tcs2[0].id.starts_with("tc-"));
        assert_ne!(tcs2[0].id, tcs2[1].id);
        assert_eq!(tcs2[1].name, "b");
    }
}
