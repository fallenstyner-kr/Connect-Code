//! 복구 장부 — 원본 `src/engine/runtime` 의 `FailureKind`/`RetryPolicy`/`RecoveryLedger` 핵심.
//!
//! 실패를 분류하고, 재시도 가능 여부를 결정하고, phase/run 단위 장부에 기록한다.

use serde_json::{json, Value};

/// 실패 종류.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureKind {
    /// 일시적(네트워크, 타임아웃) — 재시도 가능.
    Transient,
    /// 영구(권한, 잘못된 입력) — 재시도 무의미.
    Permanent,
    /// 예산 소진.
    Budget,
}

impl FailureKind {
    pub fn as_str(self) -> &'static str {
        match self {
            FailureKind::Transient => "transient",
            FailureKind::Permanent => "permanent",
            FailureKind::Budget => "budget",
        }
    }

    /// 에러 문구에서 실패 종류를 추론한다 — 네트워크/타임아웃은 transient,
    /// 연결 거부(`connection refused` / `os error 10061`)는 서버가 꺼져 있으므로 즉시 permanent.
    pub fn from_error(msg: &str) -> Self {
        let m = msg.to_lowercase();
        if m.contains("connection refused")
            || m.contains("actively refused")
            || m.contains("os error 10061")
            || m.contains("econnrefused")
        {
            return FailureKind::Permanent;
        }
        if m.contains("timeout")
            || m.contains("timed out")
            || m.contains("connection")
            || m.contains("fetch failed")
            || m.contains("unreachable")
            || m.contains("reset")
            || m.contains("stream truncated")
            || m.contains("broken pipe")
            || m.contains("unexpected eof")
            || m.contains("early eof")
            || m.contains("connection closed")
            || m.contains("rate limit")
            || m.contains("too many requests")
            || m.contains("gateway")
            || m.contains("429")
            || m.contains("504")
            || m.contains("503")
            || m.contains("502")
            || m.contains("500")
        {
            FailureKind::Transient
        } else {
            FailureKind::Permanent
        }
    }
}

/// 재시도 정책.
#[derive(Debug, Clone)]
pub struct RetryPolicy {
    pub max_attempts: u32,
    /// 기본 지연(ms) — 지수 백오프 기준.
    pub base_delay_ms: u64,
    /// 최대 지연(ms).
    pub max_delay_ms: u64,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        RetryPolicy {
            max_attempts: 3,
            base_delay_ms: 500,
            max_delay_ms: 30_000,
        }
    }
}

impl RetryPolicy {
    /// `attempt`(1-based) 의 지연(ms) — 지수 백오프, `max_delay_ms` 상한.
    pub fn delay_for(&self, attempt: u32) -> u64 {
        let exp = attempt.saturating_sub(1).min(30) as u64; // 2^30 overflow 방지
        let d = self.base_delay_ms.saturating_mul(1u64 << exp);
        d.min(self.max_delay_ms)
    }

    /// `attempt`(1-based) 를 재시도할지.
    pub fn should_retry(&self, attempt: u32, kind: FailureKind) -> bool {
        kind == FailureKind::Transient && attempt < self.max_attempts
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
        assert_eq!(FailureKind::from_error("HTTP 503"), FailureKind::Transient);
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
        assert_eq!(FailureKind::from_error("provider 429 Too Many Requests"), FailureKind::Transient);
        assert_eq!(FailureKind::from_error("HTTP 504 Gateway Timeout"), FailureKind::Transient);
        assert_eq!(FailureKind::from_error("provider 401 Unauthorized"), FailureKind::Permanent);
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
