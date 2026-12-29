//! 복구 장부 — 원본 `src/engine/runtime` 의 `FailureKind`/`RetryPolicy`/`RecoveryLedger` 핵심.
//!
//! 실패를 분류하고, 재시도 가능 여부를 결정하고, phase/run 단위 장부에 기록한다.

use serde_json::{json, Value};

/// 실패 종류.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureKind {
    /// 일시적(네트워크, 타임아웃) — 재시도 가능.
    Transient,
    /// 레이트리밋/용량 초과(429·503) — 재시도는 가능하나 쿨다운이 수십 초
    /// 단위라 일반 전송 오류와는 다른(더 길고 더 끈질긴) 재시도 정책이 필요하다
    /// (qwen-code 비교조사, 2026-12-05 — `plan/05` §1.5/§3.5).
    RateLimited,
    /// 영구(권한, 잘못된 입력) — 재시도 무의미.
    Permanent,
    /// 예산 소진.
    Budget,
}

impl FailureKind {
    pub fn as_str(self) -> &'static str {
        match self {
            FailureKind::Transient => "transient",
            FailureKind::RateLimited => "rate_limited",
            FailureKind::Permanent => "permanent",
            FailureKind::Budget => "budget",
        }
    }

    /// 에러 문구에서 실패 종류를 추론한다 — 네트워크/타임아웃은 transient,
    /// 연결 거부(`connection refused` / `os error 10061`)는 서버가 꺼져 있으므로 즉시 permanent,
    /// 레이트리밋/용량초과(429·503)는 `RateLimited`로 따로 분류한다.
    pub fn from_error(msg: &str) -> Self {
        let m = msg.to_lowercase();
        if m.contains("connection refused")
            || m.contains("actively refused")
            || m.contains("os error 10061")
            || m.contains("econnrefused")
            // plan/05 §3.5: 영구 쿼터·결제 한도 소진은 재시도해도 풀리지 않으므로 즉시 fail-fast.
            || m.contains("insufficient_quota")
            || m.contains("billing_hard_limit")
            || m.contains("credit balance is too low")
            || m.contains("exceeded your current quota")
        {
            return FailureKind::Permanent;
        }
        // 상태 코드는 `provider 503`·`HTTP 503`·`status 503` 처럼 접두어와 함께 볼 때만 믿는다 — 숫자만 찾으면
        // "you requested 40503 tokens" 같은 영구 오류(또는 JSON 본문의 토큰 수)까지 재시도 루프에 들어간다.
        let status = |code: &str| ["provider ", "http ", "status "].iter().any(|p| m.contains(&format!("{p}{code}")));
        // plan2 P2-10: 서버가 `x-should-retry: false` 로 다시 보내지 말라고 하면 따른다.
        if m.contains("[should-retry=false]") {
            return FailureKind::Permanent;
        }
        // plan2 P2-10: Anthropic 과부하(529 · overloaded_error)는 Permanent 로 떨어져 재시도 0회였다.
        if status("429")
            || status("503")
            || status("529")
            || m.contains("rate limit")
            || m.contains("too many requests")
            || m.contains("overloaded")
        {
            return FailureKind::RateLimited;
        }
        if m.contains("timeout")
            || m.contains("timed out")
            || m.contains("connection")
            || m.contains("fetch failed")
            || m.contains("unreachable")
            || m.contains("reset")
            || m.contains("stream truncated")
            // 스트림 도중 연결이 끊기면(RST · 청크 중간 종료) reqwest 는 "error sending request"
            // 가 아니라 이 문구를 낸다(webview.rs QA 20차 BUG-DESK-RST 와 같은 원인). 예전엔
            // Permanent 로 떨어져 재시도 없이 실행이 끝났다 — 잘린 스트림과 같은 일시 오류다.
            || m.contains("error decoding response body")
            || m.contains("broken pipe")
            || m.contains("unexpected eof")
            || m.contains("early eof")
            || m.contains("connection closed")
            || m.contains("gateway")
            || status("504")
            || status("502")
            || status("500")
            || status("408")
            || status("409")
        {
            FailureKind::Transient
        } else {
            FailureKind::Permanent
        }
    }
}

/// 에러 문구에 실려 온 `retry-after` 힌트(초)를 읽는다 — `provider.rs` 가
/// 429/503 응답의 `Retry-After` 헤더를 `" [retry-after=N]"` 꼬리표로 붙여 보낸다
/// (헤더는 응답을 소비하기 전에만 읽을 수 있어, 문자열화 이후에도 전달되게 이 방식을 쓴다).
pub fn parse_retry_after_secs(msg: &str) -> Option<u64> {
    let marker = "[retry-after=";
    let start = msg.find(marker)? + marker.len();
    let end = msg[start..].find(']')? + start;
    msg[start..end].trim().parse().ok()
}

/// 서버가 말한 대기 시간의 상한 — 그보다 길면 대화형 화면에서는 멈춘 것처럼 보인다(plan2 P2-6).
pub const MAX_SERVER_WAIT_MS: u64 = 120_000;

/// `provider.rs` 가 리셋 헤더에서 계산해 붙인 `" [retry-after-ms=N]"`.
pub fn parse_retry_after_ms_tag(msg: &str) -> Option<u64> {
    let marker = "[retry-after-ms=";
    let start = msg.find(marker)? + marker.len();
    let end = msg[start..].find(']')? + start;
    msg[start..end].trim().parse().ok()
}

/// Go `time.Duration` 표기(`250ms`, `6m0s`, `1h2m3.5s`)를 밀리초로. 다른 형식은 `None`.
pub fn parse_go_duration_ms(text: &str) -> Option<u64> {
    let mut rest = text.trim();
    let mut total = 0f64;
    if rest.is_empty() {
        return None;
    }
    while !rest.is_empty() {
        let digits = rest.find(|c: char| !(c.is_ascii_digit() || c == '.'))?;
        let value: f64 = rest[..digits].parse().ok()?;
        rest = &rest[digits..];
        // `ms` 는 `m` 보다 먼저 본다.
        let (unit, scale) = [("ms", 1.0), ("h", 3_600_000.0), ("m", 60_000.0), ("s", 1_000.0)]
            .into_iter()
            .find(|(unit, _)| rest.starts_with(unit))?;
        rest = &rest[unit.len()..];
        total += value * scale;
    }
    Some(total.min(u64::MAX as f64) as u64)
}

/// 재시도 지연에 `±jitter_ratio` 무작위 흔들림을 준다 — 동시에 실패한 여러
/// 프로세스/서브에이전트가 같은 타이밍에 재시도를 몰아서(thundering herd) 서버를
/// 더 압박하지 않게 한다. 암호학적 품질이 필요한 용도가 아니라 새 의존성 없이
/// 시간 기반으로 흔든다.
pub(crate) fn jitter_ratio() -> f64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let c = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let mixed = nanos.wrapping_mul(2_654_435_761).wrapping_add(c);
    let frac = (mixed % 1000) as f64 / 1000.0; // [0, 1)
    (frac - 0.5) * 0.6 // [-0.3, 0.3)
}

/// 재시도 정책.
#[derive(Debug, Clone)]
pub struct RetryPolicy {
    pub max_attempts: u32,
    /// 기본 지연(ms) — 지수 백오프 기준.
    pub base_delay_ms: u64,
    /// 최대 지연(ms).
    pub max_delay_ms: u64,
    /// `RateLimited`(429·503) 전용 최대 시도 수 — 일반 전송 오류(`max_attempts`)보다
    /// 넉넉하게 둔다. 레이트리밋 쿨다운은 보통 수십 초 단위라, 기존 `max_attempts=3`
    /// (지연 합 ~1.5초)로는 사실상 재시도가 끝나기 전에 쿨다운이 끝나지 않는다.
    pub rate_limit_max_attempts: u32,
    /// plan/05 §3.5: `Retry-After` 헤더가 없는 429/503 응답 전용 기본 지연(ms).
    pub rate_limit_base_delay_ms: u64,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        RetryPolicy {
            max_attempts: 3,
            base_delay_ms: 500,
            max_delay_ms: 30_000,
            rate_limit_max_attempts: 6,
            rate_limit_base_delay_ms: 5_000,
        }
    }
}

impl RetryPolicy {
    /// 설정에서 만든다. 사용자가 정한 시도 수(`retry.maxAttempts`)는 503·429 에도 그대로 적용한다 — 따로 정한
    /// `retry.rateLimitMaxAttempts` 가 있으면 그쪽이 이긴다. 정하지 않으면 기본값 (49차 BUG-073).
    pub fn from_user(max_attempts: Option<u64>, rate_limit_max_attempts: Option<u64>) -> Self {
        let defaults = RetryPolicy::default();
        let bounded = |v: u64| v.clamp(1, 99) as u32;
        let max_attempts = max_attempts.map(bounded);
        RetryPolicy {
            max_attempts: max_attempts.unwrap_or(defaults.max_attempts),
            rate_limit_max_attempts: rate_limit_max_attempts.map(bounded).or(max_attempts).unwrap_or(defaults.rate_limit_max_attempts),
            ..defaults
        }
    }

    /// `attempt`(1-based) 의 지연(ms) — 지수 백오프, `max_delay_ms` 상한. 순수 함수로 유지한다
    /// (지터는 [`jittered_delay_ms`](Self::jittered_delay_ms)에서만 적용 — 기존 결정적 단위시험 보존).
    pub fn delay_for(&self, attempt: u32) -> u64 {
        let exp = attempt.saturating_sub(1).min(30) as u64; // 2^30 overflow 방지
        let d = self.base_delay_ms.saturating_mul(1u64 << exp);
        d.min(self.max_delay_ms)
    }

    /// 실제로 기다릴 지연(ms) — 지수 백오프를 서버가 알려준 `retry_after_secs`(있다면)와
    /// `max()`로 존중하고, `±30%` 지터를 더한다. 호출부는 이 값을 실제 sleep에 쓴다.
    pub fn jittered_delay_ms(&self, attempt: u32, retry_after_secs: Option<u64>) -> u64 {
        self.jittered_delay_ms_for(attempt, FailureKind::Transient, retry_after_secs)
    }

    /// `FailureKind` 별 지터 지연(ms) — `RateLimited` 는 `Retry-After` 부재 시 전용 기본 지연(`rate_limit_base_delay_ms`)과
    /// 최대 60초 상한을 적용한다.
    pub fn jittered_delay_ms_for(
        &self,
        attempt: u32,
        kind: FailureKind,
        retry_after_secs: Option<u64>,
    ) -> u64 {
        let backoff = if kind == FailureKind::RateLimited {
            let exp = attempt.saturating_sub(1).min(30) as u64;
            let cap = self.max_delay_ms.max(60_000);
            self.rate_limit_base_delay_ms
                .saturating_mul(1u64 << exp)
                .min(cap)
        } else {
            self.delay_for(attempt)
        };
        let base = backoff.max(retry_after_secs.unwrap_or(0).saturating_mul(1000).min(MAX_SERVER_WAIT_MS));
        let adjusted = (base as f64) * (1.0 + jitter_ratio());
        adjusted.round().max(0.0) as u64
    }

    /// `attempt`(1-based) 를 재시도할지 — `RateLimited`는 전용 상한(`rate_limit_max_attempts`)을 쓴다.
    pub fn should_retry(&self, attempt: u32, kind: FailureKind) -> bool {
        attempt < self.max_attempts_for(kind)
    }

    /// 이 실패 종류에 허용하는 최대 시도 수 — 화면의 "재시도 n/m" 분모도 이 값을 쓴다.
    /// (36차 QA BUG-129-002: 레이트리밋은 10회까지 가는데 분모로 일반 상한 3을 보내 "9/3" 이 됐다.)
    pub fn max_attempts_for(&self, kind: FailureKind) -> u32 {
        match kind {
            FailureKind::Transient => self.max_attempts,
            FailureKind::RateLimited => self.rate_limit_max_attempts,
            FailureKind::Permanent | FailureKind::Budget => 0,
        }
    }
}

/// 복구 장부 — phase/run 단위 실패 기록.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct RecoveryEntry {
    pub unit: String, // phase id 또는 run id
    pub failure: String,
    pub kind: String,
    #[serde(default)]
    pub attempts: u32,
}

/// 복구 장부 관리자.
pub struct RecoveryLedger {
    entries: Vec<RecoveryEntry>,
}

impl RecoveryLedger {
    pub fn new() -> Self {
        RecoveryLedger { entries: Vec::new() }
    }

    /// 실패를 기록한다.
    pub fn record(&mut self, unit: &str, failure: &str, kind: FailureKind, attempts: u32) {
        self.entries.push(RecoveryEntry {
            unit: unit.to_string(),
            failure: failure.to_string(),
            kind: kind.as_str().to_string(),
            attempts,
        });
    }

    /// `unit` 의 최근 실패.
    pub fn last_for(&self, unit: &str) -> Option<&RecoveryEntry> {
        self.entries.iter().rev().find(|e| e.unit == unit)
    }

    /// 재시도 가능 여부 — 최근 실패가 transient 이고 예산 남았는지.
    pub fn can_retry(&self, unit: &str, policy: &RetryPolicy) -> bool {
        match self.last_for(unit) {
            Some(e) => {
                let kind = match e.kind.as_str() {
                    "transient" => FailureKind::Transient,
                    "rate_limited" => FailureKind::RateLimited,
                    "permanent" => FailureKind::Permanent,
                    _ => FailureKind::Budget,
                };
                policy.should_retry(e.attempts, kind)
            }
            None => false,
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn to_json(&self) -> Value {
        json!({ "entries": self.entries })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_delay_exponential_capped() {
        let p = RetryPolicy::default();
        assert_eq!(p.delay_for(1), 500);
        assert_eq!(p.delay_for(2), 1000);
        assert_eq!(p.delay_for(3), 2000);
        // 상한.
        assert_eq!(p.delay_for(20), 30_000);
    }

    #[test]
    fn should_retry_only_transient_under_max() {
        let p = RetryPolicy::default();
        assert!(p.should_retry(1, FailureKind::Transient));
        assert!(p.should_retry(2, FailureKind::Transient));
        assert!(!p.should_retry(3, FailureKind::Transient)); // max=3
        assert!(!p.should_retry(1, FailureKind::Permanent));
    }

    #[test]
    fn from_error_classifies() {
        assert_eq!(FailureKind::from_error("connection reset"), FailureKind::Transient);
        assert_eq!(FailureKind::from_error("request timed out"), FailureKind::Transient);
        assert_eq!(FailureKind::from_error("HTTP 503"), FailureKind::RateLimited);
        assert_eq!(FailureKind::from_error("permission denied"), FailureKind::Permanent);
        assert_eq!(FailureKind::from_error("bad input"), FailureKind::Permanent);
        assert_eq!(
            FailureKind::from_error("error sending request: tcp connect error: No connection could be made because the target machine actively refused it. (os error 10061)"),
            FailureKind::Permanent
        );
        assert_eq!(FailureKind::from_error("connection refused (ECONNREFUSED)"), FailureKind::Permanent);
        assert_eq!(
            FailureKind::from_error("provider stream truncated: invalid tool call arguments JSON for 'write_file': EOF"),
            FailureKind::Transient
        );
        assert_eq!(FailureKind::from_error("provider 429 Too Many Requests"), FailureKind::RateLimited);
        assert_eq!(FailureKind::from_error("provider 529 (overloaded_error): Overloaded"), FailureKind::RateLimited);
        assert_eq!(FailureKind::from_error("HTTP 529"), FailureKind::RateLimited);
        // 상태 코드는 접두어와 함께일 때만 — 토큰 수 속 숫자는 상태가 아니다.
        assert_eq!(FailureKind::from_error("provider 503 Service Unavailable: busy"), FailureKind::RateLimited);
        assert_eq!(FailureKind::from_error("provider 500 Internal Server Error"), FailureKind::Transient);
        assert_eq!(FailureKind::from_error("HTTP 502 Bad Gateway"), FailureKind::Transient);
        for n in ["40429", "40503", "40500", "40502", "40504"] {
            assert_eq!(
                FailureKind::from_error(&format!("provider 400 Bad Request: context is 32768 tokens, you requested {n} tokens")),
                FailureKind::Permanent,
                "{n}"
            );
        }
        assert_eq!(
            FailureKind::from_error("provider 400 Bad Request: maximum context length is 32768 tokens, you requested 40529 tokens"),
            FailureKind::Permanent
        );
        // 스트림 중간 끊김(reqwest 본문 디코드 오류)은 재시도 대상이다 — M-6 블랙박스에서 발견.
        assert_eq!(FailureKind::from_error("error decoding response body"), FailureKind::Transient);
        assert_eq!(FailureKind::from_error("HTTP 503 Service Unavailable"), FailureKind::RateLimited);
        assert_eq!(FailureKind::from_error("HTTP 504 Gateway Timeout"), FailureKind::Transient);
        assert_eq!(FailureKind::from_error("provider 401 Unauthorized"), FailureKind::Permanent);
    }

    #[test]
    fn rate_limited_gets_a_longer_retry_budget_than_generic_transient() {
        let p = RetryPolicy::default();
        // 일반 전송 오류는 max_attempts(3)에서 끊긴다.
        assert!(p.should_retry(2, FailureKind::Transient));
        assert!(!p.should_retry(3, FailureKind::Transient));
        // 레이트리밋은 rate_limit_max_attempts(6)까지 재시도한다.
        assert!(p.should_retry(3, FailureKind::RateLimited));
        assert!(p.should_retry(5, FailureKind::RateLimited));
        assert!(!p.should_retry(6, FailureKind::RateLimited));
    }

    #[test]
    fn a_retry_count_chosen_by_the_user_also_limits_rate_limit_retries() {
        let auto = RetryPolicy::from_user(None, None);
        assert_eq!((auto.max_attempts, auto.rate_limit_max_attempts), (3, 6));
        let one = RetryPolicy::from_user(Some(1), None);
        assert!(!one.should_retry(1, FailureKind::RateLimited) && !one.should_retry(1, FailureKind::Transient));
        let three = RetryPolicy::from_user(Some(3), None);
        assert_eq!(three.max_attempts_for(FailureKind::RateLimited), 3);
        let both = RetryPolicy::from_user(Some(2), Some(8));
        assert_eq!((both.max_attempts, both.rate_limit_max_attempts), (2, 8));
    }

    #[test]
    fn the_retry_denominator_matches_the_budget_of_the_failure_kind() {
        let p = RetryPolicy::default();
        // 화면의 "재시도 n/m" — 마지막 재시도 번호가 분모를 넘지 않아야 한다 (36차 QA BUG-129-002).
        for kind in [FailureKind::Transient, FailureKind::RateLimited] {
            let total = p.max_attempts_for(kind);
            let last_retry = (1..100).take_while(|&a| p.should_retry(a, kind)).last().unwrap();
            assert!(last_retry < total, "{kind:?}: 재시도 {last_retry}/{total}");
        }
        assert_eq!(p.max_attempts_for(FailureKind::RateLimited), 6);
        assert_eq!(p.max_attempts_for(FailureKind::Permanent), 0);
    }

    #[test]
    fn retry_after_hint_is_parsed_and_wins_over_a_smaller_exponential_delay() {
        assert_eq!(parse_retry_after_secs("provider 429: slow down [retry-after=30]"), Some(30));
        assert_eq!(parse_retry_after_secs("provider 500: oops"), None);
        let p = RetryPolicy::default();
        // attempt=1 의 지수 지연은 500ms 인데, 서버가 30초를 요구하면 그게 이긴다(지터 반영 전 기준이라
        // ±30% 범위 안에서 30_000ms 근방이어야 한다 — 500ms 쪽으로는 절대 내려가지 않는다).
        let d = p.jittered_delay_ms(1, Some(30));
        assert!(d >= 21_000 && d <= 39_000, "retry-after 30s 힌트를 반영하지 못함: {d}ms");
    }

    #[test]
    fn permanent_quota_exhaustion_fails_fast_and_rate_limit_uses_dedicated_base_delay() {
        assert_eq!(
            FailureKind::from_error("HTTP 429: insufficient_quota — You exceeded your current quota"),
            FailureKind::Permanent
        );
        assert_eq!(
            FailureKind::from_error("HTTP 400: credit balance is too low"),
            FailureKind::Permanent
        );
        let p = RetryPolicy::default();
        let rl_delay = p.jittered_delay_ms_for(1, FailureKind::RateLimited, None);
        assert!(rl_delay >= 3_500 && rl_delay <= 6_500, "rate limit base delay ~5s expected, got {rl_delay}ms");
    }

    #[test]
    fn jittered_delay_stays_within_30_percent_of_the_exponential_base() {
        let p = RetryPolicy::default();
        for attempt in 1..=3 {
            let base = p.delay_for(attempt) as f64;
            for _ in 0..20 {
                let d = p.jittered_delay_ms(attempt, None) as f64;
                assert!(
                    d >= base * 0.69 && d <= base * 1.31,
                    "attempt {attempt}: base={base} jittered={d} 가 ±30% 범위를 벗어남"
                );
            }
        }
    }

    #[test]
    fn ledger_records_and_can_retry() {
        let mut l = RecoveryLedger::new();
        let p = RetryPolicy::default();
        l.record("p1", "timeout", FailureKind::Transient, 1);
        assert!(l.can_retry("p1", &p));
        l.record("p1", "timeout", FailureKind::Transient, 3);
        assert!(!l.can_retry("p1", &p));
        l.record("p2", "denied", FailureKind::Permanent, 1);
        assert!(!l.can_retry("p2", &p));
    }
}

#[cfg(test)]
mod reset_header_tests {
    use super::*;

    #[test]
    fn go_durations_and_server_hints_are_read() {
        assert_eq!(parse_go_duration_ms("250ms"), Some(250));
        assert_eq!(parse_go_duration_ms("6m0s"), Some(360_000));
        assert_eq!(parse_go_duration_ms("1h2m3.5s"), Some(3_723_500));
        for bad in ["", "12", "soon", "5d"] {
            assert_eq!(parse_go_duration_ms(bad), None, "{bad}");
        }
        assert_eq!(parse_retry_after_ms_tag("provider 429: x [retry-after-ms=2000]"), Some(2000));
        assert_eq!(FailureKind::from_error("provider 503: busy [should-retry=false]"), FailureKind::Permanent);
        assert_eq!(FailureKind::from_error("provider 409: conflict"), FailureKind::Transient);
        assert_eq!(FailureKind::from_error("the model is overloaded"), FailureKind::RateLimited);
        // 서버가 한 시간을 말해도 2분(±30%) 넘게 기다리지 않는다.
        let delay = RetryPolicy::default().jittered_delay_ms_for(1, FailureKind::RateLimited, Some(3600));
        assert!(delay <= 156_000, "{delay}");
    }
}
