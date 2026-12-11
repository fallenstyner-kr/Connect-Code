//! 프롬프트 캐시 이탈 탐지(plan2 P2-14) — 턴 사이에 캐시 적중 토큰이 갑자기 줄었을 때 원인을 귀속한다.
//!
//! 요청 직전 `record` 로 시스템 프롬프트·도구 스키마·모델의 해시를 남기고, 응답 직후 `check` 가
//! 직전 턴과 비교한다. 서버 쪽 KV 캐시(llama.cpp · vLLM · Anthropic · OpenAI)는 접두사가 한 바이트라도
//! 달라지면 그 뒤를 전부 다시 계산하므로, 어디가 바뀌었는지 아는 것이 첫 번째 진단이다.
//! shortcut: temperature 등 생성 파라미터와 `cache_control` 앵커는 해시에 넣지 않았다 — 접두사를
//! 바꾸는 것은 시스템·도구·모델이고 앵커는 제공자 어댑터가 결정적으로 만든다. 필요해지면 `record` 에 더한다.

use std::collections::hash_map::DefaultHasher;
use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};
use std::time::{Duration, Instant};

use serde_json::Value;

/// 직전보다 이만큼(%) 이상 그리고 이만큼(토큰) 이상 줄어야 이탈로 본다 — 서버 쪽 정상 변동을 거른다.
const DROP_PERCENT: u64 = 5;
const DROP_MIN_TOKENS: u64 = 2_000;
/// Anthropic 기본 캐시 수명 — 이보다 오래 쉬었으면 만료가 가장 그럴듯한 원인이다.
const TTL: Duration = Duration::from_secs(5 * 60);

fn hash_of<T: Hash + ?Sized>(v: &T) -> u64 {
    let mut h = DefaultHasher::new();
    v.hash(&mut h);
    h.finish()
}

#[derive(Debug, Clone)]
struct Snapshot {
    system: u64,
    model: u64,
    tools: BTreeMap<String, u64>,
    messages: usize,
}

#[derive(Debug, Default)]
pub struct PromptCacheBreakDetector {
    pending: Option<Snapshot>,
    prev: Option<Snapshot>,
    prev_cached: u64,
    prev_at: Option<Instant>,
    /// 직전에 히스토리를 압축했다 — 메시지 수가 그대로여도(도구 결과 내용만 줄인 경우) 접두사가 바뀐 것이 정상이다.
    after_compaction: bool,
}

impl PromptCacheBreakDetector {
    pub fn new() -> Self {
        Self::default()
    }

    /// 히스토리를 압축한 직후 부른다 — 다음 응답 한 번은 캐시 하락을 이탈로 보지 않는다.
    pub fn notify_compaction(&mut self) {
        self.after_compaction = true;
    }

    /// 요청 직전 호출 — `history[0]`(시스템), 도구 스키마, 모델, 메시지 수를 기록한다.
    pub fn record(&mut self, history: &[Value], tools: &[Value], model: &str) {
        let system = history
            .first()
            .filter(|m| m["role"] == "system")
            .map(|m| hash_of(&m["content"].to_string()))
            .unwrap_or(0);
        let tools = tools
            .iter()
            .map(|t| {
                let name = t["function"]["name"].as_str().or_else(|| t["name"].as_str()).unwrap_or("?");
                (name.to_string(), hash_of(&t.to_string()))
            })
            .collect();
        self.pending = Some(Snapshot { system, model: hash_of(model), tools, messages: history.len() });
    }

    /// 응답 직후 호출 — 이탈이면 원인 문구를 돌려준다. `cached` 는 이번 응답의 캐시 적중 토큰.
    pub fn check(&mut self, cached: u64, now: Instant) -> Option<String> {
        let cur = self.pending.take()?;
        let expected = std::mem::take(&mut self.after_compaction);
        let reason = self.prev.as_ref().filter(|_| !expected).and_then(|prev| {
            let dropped = self.prev_cached.saturating_sub(cached);
            if dropped < DROP_MIN_TOKENS || dropped * 100 < self.prev_cached * DROP_PERCENT {
                return None;
            }
            // 압축이나 되돌리기로 메시지가 줄었으면 접두사가 바뀌는 것이 정상이다.
            if cur.messages < prev.messages {
                return None;
            }
            Some(format!(
                "{} (cached {} → {} tokens)",
                Self::attribute(prev, &cur, self.prev_at.map(|t| now.saturating_duration_since(t))),
                self.prev_cached,
                cached
            ))
        });
        self.prev = Some(cur);
        self.prev_cached = cached;
        self.prev_at = Some(now);
        reason
    }

    fn attribute(prev: &Snapshot, cur: &Snapshot, idle: Option<Duration>) -> String {
        if prev.system != cur.system {
            return "system prompt changed".into();
        }
        if prev.tools != cur.tools {
            let changed: Vec<&str> = cur
                .tools
                .iter()
                .filter(|(k, v)| prev.tools.get(*k) != Some(v))
                .map(|(k, _)| k.as_str())
                .chain(prev.tools.keys().filter(|k| !cur.tools.contains_key(*k)).map(String::as_str))
                .take(5)
                .collect();
            return format!("tools changed ({})", changed.join(", "));
        }
        if prev.model != cur.model {
            return "model changed".into();
        }
        if idle.is_some_and(|d| d > TTL) {
            return "possible cache TTL expiry (idle > 5m)".into();
        }
        "likely server-side cache eviction".into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn hist(system: &str, n: usize) -> Vec<Value> {
        let mut h = vec![json!({"role":"system","content":system})];
        h.extend((0..n).map(|i| json!({"role":"user","content":format!("m{i}")})));
        h
    }
    fn tool(name: &str, desc: &str) -> Value {
        json!({"type":"function","function":{"name":name,"description":desc}})
    }

    /// 두 턴을 흘리고 둘째 턴의 판정을 돌려준다.
    fn second_turn(h2: &[Value], t2: &[Value], m2: &str, c2: u64, idle: Duration) -> Option<String> {
        let mut d = PromptCacheBreakDetector::new();
        let t0 = Instant::now();
        d.record(&hist("sys", 2), &[tool("a", "x")], "m");
        assert!(d.check(10_000, t0).is_none(), "첫 턴은 비교 대상이 없다");
        d.record(h2, t2, m2);
        d.check(c2, t0 + idle)
    }

    #[test]
    fn attributes_each_cause() {
        let s = Duration::from_secs(1);
        let ok_t = [tool("a", "x")];
        let r = second_turn(&hist("sys2", 3), &ok_t, "m", 0, s).unwrap();
        assert!(r.starts_with("system prompt changed"), "{r}");
        let r = second_turn(&hist("sys", 3), &[tool("a", "y")], "m", 0, s).unwrap();
        assert!(r.starts_with("tools changed (a)"), "{r}");
        let r = second_turn(&hist("sys", 3), &ok_t, "m2", 0, s).unwrap();
        assert!(r.starts_with("model changed"), "{r}");
        let r = second_turn(&hist("sys", 3), &ok_t, "m", 0, Duration::from_secs(600)).unwrap();
        assert!(r.contains("TTL"), "{r}");
        let r = second_turn(&hist("sys", 3), &ok_t, "m", 0, s).unwrap();
        assert!(r.contains("eviction"), "{r}");
    }

    #[test]
    fn a_drop_right_after_compaction_is_expected_even_when_the_message_count_is_unchanged() {
        let mut d = PromptCacheBreakDetector::new();
        let t0 = Instant::now();
        let t = [tool("a", "x")];
        d.record(&hist("sys", 3), &t, "m");
        assert!(d.check(10_000, t0).is_none());
        d.notify_compaction(); // 도구 결과만 줄였다 — 메시지 수는 같다
        d.record(&hist("sys", 3), &t, "m");
        assert!(d.check(0, t0).is_none(), "압축 직후 한 번은 정상");
        d.record(&hist("sys", 3), &t, "m");
        assert!(d.check(10_000, t0).is_none(), "다시 올라가면 이탈 아님");
        d.record(&hist("sys", 3), &t, "m");
        assert!(d.check(0, t0).is_some(), "한 번 지나면 다시 탐지한다");
    }

    #[test]
    fn small_drops_compaction_and_first_turns_are_not_breaks() {
        let s = Duration::from_secs(1);
        let ok_t = [tool("a", "x")];
        // 2,000 토큰 미만 하락
        assert!(second_turn(&hist("sys", 3), &ok_t, "m", 9_000, s).is_none());
        // 메시지 수가 줄었다(압축) — 시스템이 달라도 오탐하지 않는다
        assert!(second_turn(&hist("sys2", 1), &ok_t, "m", 0, s).is_none());
        // 오르는 쪽
        assert!(second_turn(&hist("sys", 3), &ok_t, "m", 20_000, s).is_none());
    }
}
