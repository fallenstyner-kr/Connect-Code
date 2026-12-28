//! C9 — 원본 `src/engine/tools/ToolName.ts` 의 이름·입력 정규화(순수판).
//!
//! - `to_snake_case` — camelCase/PascalCase → snake_case.
//! - `normalize_tool_name` — alias + snake_case 정규화.
//! - `normalize_tool_input` — 톱-레벨 키 snake_case.
//! - `restore_schema_key_casing` — 스키마 선언 키 casing 복원.
//!
//! 원본 `ALIASES`(14개)와 일치. `tools.rs` 의 `ToolSpec.aliases` 와 별개의
//! 일반 정규화 함수(텍스트 tool-call 파서·검증기 공유).

/// 원본 `ALIASES` — 14개.
pub const ALIASES: [(&str, &str); 14] = [
    ("readFile", "read_file"),
    ("writeFile", "write_file"),
    ("edit", "edit_file"),
    ("shell", "bash"),
    ("read", "read_file"),
    ("write", "write_file"),
    ("todoWrite", "todo_write"),
    ("askUserQuestion", "ask_user_question"),
    ("readfile", "read_file"),
    ("writefile", "write_file"),
    ("editfile", "edit_file"),
    ("patchfile", "patch_file"),
    ("todowrite", "todo_write"),
    ("askuserquestion", "ask_user_question"),
];

/// camelCase/PascalCase → snake_case — 원본 `toSnakeCase`.
/// `readFile` → `read_file`, `read-file` → `read_file`, `read file` → `read_file`.
pub fn to_snake_case(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 4);
    for (i, c) in value.chars().enumerate() {
        if c.is_ascii_uppercase() {
            // 앞이 숫자/문자가 아니고 대문자면 _ 추가.
            if i > 0 {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
        } else if c == '-' || c == ' ' {
            out.push('_');
        } else {
            out.push(c);
        }
    }
    // 앞 _ 제거.
    out.trim_start_matches('_').to_string()
}

/// 도구 이름 정규화 — 원본 `normalizeToolName`.
/// `ALIASES[name] ?? ALIASES[toSnakeCase(name)] ?? toSnakeCase(name)`.
pub fn normalize_tool_name(name: &str) -> String {
    if let Some((_, canonical)) = ALIASES.iter().find(|(a, _)| *a == name) {
        return canonical.to_string();
    }
    let snake = to_snake_case(name);
    if let Some((_, canonical)) = ALIASES.iter().find(|(a, _)| *a == snake) {
        return canonical.to_string();
    }
    snake
}

/// 도구 입력 정규화 — 원본 `normalizeToolInput`.
/// 톱-레벨 키를 snake_case로. 객체 아님이면 그대로.
pub fn normalize_tool_input(input: &serde_json::Value) -> serde_json::Value {
    let Some(obj) = input.as_object() else {
        return input.clone();
    };
    let mut out = serde_json::Map::new();
    for (k, v) in obj {
        out.insert(to_snake_case(k), integral_numbers(v));
    }
    serde_json::Value::Object(out)
}

/// 소수점만 붙은 정수(`600.0`)를 정수로 바꾼다. 일부 서버·모델은 숫자를 늘 소수로 보내는데, 도구는
/// `as_u64` 로 읽어 값이 있는데도 기본값을 썼다(`timeout` 600 이 60초가 됨).
pub fn integral_numbers(value: &serde_json::Value) -> serde_json::Value {
    use serde_json::Value;
    /// 소수로 정확히 담을 수 있는 정수의 한계(2^53).
    const EXACT: f64 = 9_007_199_254_740_992.0;
    match value {
        Value::Number(n) if n.is_f64() => match n.as_f64() {
            Some(f) if f.fract() == 0.0 && f.abs() <= EXACT => {
                if f >= 0.0 {
                    Value::from(f as u64)
                } else {
                    Value::from(f as i64)
                }
            }
            _ => value.clone(),
        },
        Value::Array(items) => Value::Array(items.iter().map(integral_numbers).collect()),
        Value::Object(map) => Value::Object(map.iter().map(|(k, v)| (k.clone(), integral_numbers(v))).collect()),
        other => other.clone(),
    }
}

/// 스키마가 숫자라고 한 자리에 글자로 온 숫자(`"300"`)를 숫자로 바꾼다. 도구는 숫자로만 읽어, 값이 있는데도
/// 말없이 기본값을 썼다(`image_create` 의 `width: "30"` 이 1 이 됐다).
pub fn numbers_from_text(schema: &serde_json::Value, input: &mut serde_json::Value) {
    use serde_json::Value;
    match input {
        Value::Object(map) => map.iter_mut().for_each(|(key, value)| numbers_from_text(&schema["properties"][key.as_str()], value)),
        Value::Array(items) => items.iter_mut().for_each(|item| numbers_from_text(&schema["items"], item)),
        Value::String(text) if schema["type"] == "number" || schema["type"] == "integer" => {
            if let Some(number) = text.trim().parse::<f64>().ok().filter(|n| n.is_finite()) {
                *input = integral_numbers(&Value::from(number));
            }
        }
        _ => {}
    }
}

/// 스키마 키 casing 복원 — 원본 `restoreSchemaKeyCasing`.
/// `normalize_tool_input` 이 snake_case로 바꾼 톱-레벨 키 중,
/// 스키마가 camelCase로 선언한 것을 원래 spelling으로 복원.
/// 스키마에 없는 키는 그대로.
pub fn restore_schema_key_casing(
    schema: &Option<serde_json::Value>,
    input: &serde_json::Value,
) -> serde_json::Value {
    let Some(obj) = input.as_object() else {
        return input.clone();
    };
    let Some(schema_obj) = schema.as_ref().and_then(|s| s.get("properties")).and_then(|p| p.as_object())
    else {
        return input.clone();
    };
    let mut out = serde_json::Map::new();
    for (k, v) in obj {
        // 스키마에 이 키의 원래 spelling 이 있으면 그걸로.
        let restored = schema_obj
            .keys()
            .find(|declared| to_snake_case(declared) == k.as_str())
            .cloned()
            .unwrap_or_else(|| k.clone());
        out.insert(restored, v.clone());
    }
    serde_json::Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 모델이 보낸 `600.0` 이 도구에 600 으로 닿는다 (provider 가 쓰는 경로).
    #[test]
    fn whole_floats_reach_tools_as_integers() {
        let input = normalize_tool_input(&serde_json::json!({ "timeout": 600.0, "ratio": 0.5 }));
        assert_eq!(input["timeout"].as_u64(), Some(600));
        assert_eq!(input["ratio"].as_f64(), Some(0.5));
    }
    use serde_json::json;

    #[test]
    fn numbers_written_as_text_become_numbers_where_the_schema_asks_for_one() {
        let schema = json!({ "properties": {
            "width": { "type": "number" }, "name": { "type": "string" },
            "rows": { "type": "array", "items": { "properties": { "line": { "type": "integer" } } } }
        } });
        let mut input = json!({ "width": " 30 ", "name": "30", "other": "5", "rows": [{ "line": "7" }, { "line": "x" }] });
        numbers_from_text(&schema, &mut input);
        assert_eq!(input, json!({ "width": 30, "name": "30", "other": "5", "rows": [{ "line": 7 }, { "line": "x" }] }));
    }

    #[test]
    fn to_snake_case_rules() {
        assert_eq!(to_snake_case("readFile"), "read_file");
        assert_eq!(to_snake_case("read_file"), "read_file");
        assert_eq!(to_snake_case("read-file"), "read_file");
        assert_eq!(to_snake_case("read file"), "read_file");
        assert_eq!(to_snake_case("ReadFile"), "read_file");
        assert_eq!(to_snake_case("readfile"), "readfile"); // 대문자 없음 — 그대로.
        assert_eq!(to_snake_case("_readFile"), "read_file"); // 앞 _ 제거.
        // 원본 regex [A-Z] → _lowercase: 각 대문자에 _ (HTTPServer → h_t_t_p_server).
        assert_eq!(to_snake_case("HTTPServer"), "h_t_t_p_server");
    }

    #[test]
    fn normalize_tool_name_aliases() {
        // camelCase alias.
        assert_eq!(normalize_tool_name("readFile"), "read_file");
        assert_eq!(normalize_tool_name("writeFile"), "write_file");
        assert_eq!(normalize_tool_name("edit"), "edit_file");
        assert_eq!(normalize_tool_name("shell"), "bash");
        assert_eq!(normalize_tool_name("todoWrite"), "todo_write");
        assert_eq!(normalize_tool_name("askUserQuestion"), "ask_user_question");
        // all-lowercase combined.
        assert_eq!(normalize_tool_name("readfile"), "read_file");
        assert_eq!(normalize_tool_name("writefile"), "write_file");
        assert_eq!(normalize_tool_name("editfile"), "edit_file");
        assert_eq!(normalize_tool_name("patchfile"), "patch_file");
        assert_eq!(normalize_tool_name("todowrite"), "todo_write");
        assert_eq!(normalize_tool_name("askuserquestion"), "ask_user_question");
        // read/write (Claude-style).
        assert_eq!(normalize_tool_name("read"), "read_file");
        assert_eq!(normalize_tool_name("write"), "write_file");
        // canonical — 그대로.
        assert_eq!(normalize_tool_name("read_file"), "read_file");
        // 알려지지 않음 — snake_case.
        assert_eq!(normalize_tool_name("myTool"), "my_tool");
    }

    #[test]
    fn normalize_tool_input_snake_keys() {
        let input = json!({ "filePath": "/a", "maxTokens": 100 });
        let out = normalize_tool_input(&input);
        assert_eq!(out["file_path"], "/a"); // filePath → file_path.
        assert_eq!(out["max_tokens"], 100); // maxTokens → max_tokens.
        // 기존 snake_case 유지.
        let input2 = json!({ "file_path": "/b" });
        let out2 = normalize_tool_input(&input2);
        assert_eq!(out2["file_path"], "/b");
        // 객체 아님 — 그대로.
        let out3 = normalize_tool_input(&json!("text"));
        assert_eq!(out3, json!("text"));
    }

    #[test]
    fn restore_schema_key_casing_works() {
        let schema = Some(json!({
            "properties": {
                "filePath": {"type": "string"},
                "maxTokens": {"type": "number"}
            }
        }));
        let input = json!({ "file_path": "/a", "max_tokens": 100, "other": "x" });
        let out = restore_schema_key_casing(&schema, &input);
        assert_eq!(out["filePath"], "/a"); // 복원.
        assert_eq!(out["maxTokens"], 100); // 복원.
        assert_eq!(out["other"], "x"); // 스키마 없음 — 그대로.
        // 스키마 없음 — 그대로.
        let out2 = restore_schema_key_casing(&None, &input);
        assert_eq!(out2["file_path"], "/a");
    }

    #[test]
    fn alias_table_matches_original() {
        // 14개 alias 전부.
        assert_eq!(ALIASES.len(), 14);
        for (alias, canonical) in ALIASES {
            assert_eq!(normalize_tool_name(alias), canonical);
        }
    }
}
