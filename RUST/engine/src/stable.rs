//! 안정 직렬화 · 중복 읽기 그림자 — 원본 `src/engine/runtime` 의 `StableStringify`/`DuplicateReadShadow` 핵심.
//!
//! - `stable_stringify` — JSON 값을 **키 순서**로 안정 직렬화. 같은 값은
//!   항상 같은 문자열(해시·지문·캐시 키에 쓴다).
//! - `DuplicateReadShadow` — 같은 파일·범위를 반복 읽지 않도록 지문으로
//!   중복을 감지한다. `read_file` 의 지문(해시)을 추적.
//!
//! 원본의 `WorkerHeartbeat` 은 재구현하지 않는다.

use serde_json::Value;
use std::collections::HashMap;

/// JSON 값을 키 순서로 안정 직렬화 — 원본 `StableStringify`.
/// 같은 값은 항상 같은 문자열을 낸다.
pub fn stable_stringify(v: &Value) -> String {
    match v {
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            let parts: Vec<String> = keys
                .iter()
                .map(|k| format!("{}:{}", k, stable_stringify(&m[k.as_str()])))
                .collect();
            format!("{{{}}}", parts.join(","))
        }
        Value::Array(a) => {
            let parts: Vec<String> = a.iter().map(stable_stringify).collect();
            format!("[{}]", parts.join(","))
        }
        Value::String(s) => format!("\"{}\"", s),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Null => "null".to_string(),
    }
}

/// 중복 읽기 그림자 — 원본 `DuplicateReadShadow`.
/// `(path, range)` 의 지문을 추적해 중복 읽기를 감지한다.
#[derive(Debug, Clone, Default)]
pub struct DuplicateReadShadow {
    seen: HashMap<String, String>, // key(path+range) -> fingerprint
}

impl DuplicateReadShadow {
    pub fn new() -> Self {
        DuplicateReadShadow {
            seen: HashMap::new(),
        }
    }

    /// 읽기 기록 — `(path, range)` + 지문.
    /// `true` 이면 **중복**(이미 같은 지문으로 읽음).
    pub fn record(&mut self, path: &str, range: &str, fingerprint: &str) -> bool {
        let key = format!("{path}#{range}");
        match self.seen.get(&key) {
            Some(prev) => prev == fingerprint,
            None => {
                self.seen.insert(key, fingerprint.to_string());
                false
            }
        }
    }

    /// `path` 의 읽기 수.
    pub fn read_count(&self, path: &str) -> usize {
        self.seen
            .keys()
            .filter(|k| k.starts_with(&format!("{path}#")))
            .count()
    }

    pub fn len(&self) -> usize {
        self.seen.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn stable_stringify_orders_keys() {
        let a = json!({ "b": 1, "a": 2 });
        let b = json!({ "a": 2, "b": 1 });
        assert_eq!(stable_stringify(&a), stable_stringify(&b));
        // 키 순서 — a 가 먼저.
        assert!(stable_stringify(&a).starts_with("{a:2"));
    }

    #[test]
    fn stable_stringify_nested() {
        let v = json!({ "x": [1, 2], "y": { "z": true } });
        let s = stable_stringify(&v);
        assert!(s.contains("x:[1,2]"));
        assert!(s.contains("y:{z:true}"));
    }

    #[test]
    fn stable_stringify_scalar() {
        assert_eq!(stable_stringify(&json!("hi")), "\"hi\"");
        assert_eq!(stable_stringify(&json!(5)), "5");
        assert_eq!(stable_stringify(&json!(true)), "true");
        assert_eq!(stable_stringify(&json!(null)), "null");
    }

    #[test]
    fn duplicate_read_shadow_detects() {
        let mut s = DuplicateReadShadow::new();
        // 첫 읽기 — 중복 아님.
        assert!(!s.record("a.txt", "1-10", "fp1"));
        // 같은 지문 — 중복.
        assert!(s.record("a.txt", "1-10", "fp1"));
        // 다른 지문(파일 변경) — 중복 아님.
        assert!(!s.record("a.txt", "1-10", "fp2"));
        // 다른 범위 — 중복 아님.
        assert!(!s.record("a.txt", "11-20", "fp1"));
        assert_eq!(s.read_count("a.txt"), 2);
    }

    #[test]
    fn duplicate_read_shadow_counts_paths() {
        let mut s = DuplicateReadShadow::new();
        s.record("a.txt", "1-10", "fp1");
        s.record("b.txt", "1-10", "fp1");
        assert_eq!(s.read_count("a.txt"), 1);
        assert_eq!(s.read_count("b.txt"), 1);
        assert_eq!(s.len(), 2);
    }
}
