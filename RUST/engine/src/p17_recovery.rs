//! C5·C3 — 원본 `src/engine/runtime` 의 복구·창·계속 핵심(순수·동기판).
//!
//! - **KnownWindowBounds** — "이미 아는 창" 조회(학습 창 + 서버 계측 창, 탐침 없음).
//! - **RuntimeContinuation** — 무진행 복구 힌트(단계 상승) + 계속 수락 가드.
//! - **RecoveryLedger** — 페이즈 복구 원장(지문 + 무진행 연속 카운트).
//! - **DriveRecoveryLedger** — 드라이브 복구 원장(shadow 모드 — 카운트만).
//!
//! 원본의 async·파일 IO·서버 탐침은 재구현하지 않는다 — 순수·결정적 판정만.
//! `p11_runtime::ContextWindowRegistry` 재사용.

use serde_json::Value;
use std::collections::HashMap;

// ================================================================ KnownWindowBounds (C5)

/// 이미 아는 창 — 원본 `KnownWindowBounds`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct KnownWindowBounds {
    /// 넘침에서 학습한 창(`ContextWindowRegistry`).
    pub learned_max_tokens: Option<u32>,
    /// 서버가 알린 창(서버 계측 캐시).
    pub server_window_tokens: Option<u32>,
}

impl KnownWindowBounds {
    /// 유효 창 — 학습 값 우선, 없으면 서버 값, 없으면 None.
    pub fn effective(&self) -> Option<u32> {
        self.learned_max_tokens.or(self.server_window_tokens)
    }
}

/// "이미 아는 창" 조회 — 원본 `lookupKnownWindowBounds`(탐침 없음, 조회만).
/// `registry` 학습 창 + `server_window` 서버 계측 창.
pub fn lookup_known_window_bounds(
    registry: &crate::p11_runtime::ContextWindowRegistry,
    key: &crate::p11_runtime::WindowKey,
    now_ms: u64,
    server_window: Option<u32>,
    server_probe_enabled: bool,
) -> KnownWindowBounds {
    let learned = registry.lookup(key, now_ms);
    let server = if server_probe_enabled { server_window } else { None };
    KnownWindowBounds {
        learned_max_tokens: learned,
        server_window_tokens: server,
    }
}

// ================================================================ RuntimeContinuation (C3)

/// 무진행 복구 힌트 — 원본 `NO_PROGRESS_RECOVERY_HINTS`(단계 상승).
pub const NO_PROGRESS_RECOVERY_HINTS: [&str; 2] = [
    "You repeated your previous answer verbatim, which means no progress was made. Do NOT repeat that answer again. Diagnose specifically what is blocking you, then try a DIFFERENT approach, tool, or decomposition this turn — change something concrete.",
    "You are STILL repeating the same answer. Stop retrying the same path entirely. Either (a) take a concretely different action you have not attempted yet, or (b) if you genuinely cannot proceed, output a final summary stating exactly what is blocking you and what input or decision you need — then stop.",
];

/// 최대 무진행 복구 횟수 — 원본 `MAX_NO_PROGRESS_RECOVERIES`.
pub const MAX_NO_PROGRESS_RECOVERIES: usize = NO_PROGRESS_RECOVERY_HINTS.len();

/// 최대 호스트 계속 시도 — 원본 `MAX_HOST_CONTINUATION_ATTEMPTS`.
pub const MAX_HOST_CONTINUATION_ATTEMPTS: u32 = 20;

/// 무진행 복구 힌트 — 원본 `noProgressRecoveryHint`(0-based, 최강 힌트 클램프).
pub fn no_progress_recovery_hint(attempt: usize) -> &'static str {
    let i = attempt.min(NO_PROGRESS_RECOVERY_HINTS.len() - 1);
    NO_PROGRESS_RECOVERY_HINTS[i]
}

/// 계속 — 원본 `RuntimeContinuation`.
#[derive(Debug, Clone)]
pub struct RuntimeContinuation {
    pub kind: String,
    pub prompt: String,
    pub attempt: u32,
    pub max_attempts: u32,
}

/// 계속 수락 — 원본 `acceptRuntimeContinuation`(진행만, 재시도 예산 내).
/// `seen_attempts` 는 kind → 마지막 수락 attempt.
pub fn accept_runtime_continuation(
    continuation: &Option<RuntimeContinuation>,
    seen_attempts: &mut HashMap<String, u32>,
) -> bool {
    let Some(c) = continuation else {
        return false;
    };
    if c.kind.trim().is_empty() || c.prompt.trim().is_empty() {
        return false;
    }
    if c.attempt < 1 || c.max_attempts < 1 {
        return false;
    }
    if c.max_attempts > MAX_HOST_CONTINUATION_ATTEMPTS {
        return false;
    }
    if c.attempt > c.max_attempts {
        return false;
    }
    let seen = seen_attempts.get(&c.kind).copied().unwrap_or(0);
    if c.attempt <= seen {
        return false;
    }
    seen_attempts.insert(c.kind.clone(), c.attempt);
    true
}

// ================================================================ RecoveryLedger (C5)

/// 페이즈 복구 상태 — 원본 `PhaseRecoveryState`.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct PhaseRecoveryState {
    pub drive_attempt: u32,
    pub provider_attempts: u64,
    pub continuation_attempts: u64,
    pub identical_no_progress_count: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_failure_fingerprint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_failure_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_progress_at: Option<u64>,
}

/// 실패 지문 — 원본 `failureFingerprint`(providerId:model:failureKind:deadlineStage).
/// endpoint/API key 는 포함 안 함. failureKind 없으면 None.
pub fn failure_fingerprint(
    provider_id: &str,
    effective_model: &str,
    failure_kind: &str,
    deadline_stage: &str,
) -> Option<String> {
    if failure_kind.is_empty() {
        return None;
    }
    Some(format!(
        "{provider_id}:{effective_model}:{failure_kind}:{deadline_stage}"
    ))
}

/// 페이즈 복구 시도 기록 — 원본 `recordPhaseRecoveryAttempt`.
/// `made_progress` 는 무진행 연속을 리셋, 같은 지문은 카운트 증가.
pub fn record_phase_recovery_attempt(
    state: &Option<PhaseRecoveryState>,
    provider_attempts: u64,
    continuation_attempts: u64,
    made_progress: bool,
    fingerprint: &Option<String>,
    now_ms: u64,
) -> PhaseRecoveryState {
    let s = state.as_ref();
    let mut next = PhaseRecoveryState {
        drive_attempt: s.map(|x| x.drive_attempt).unwrap_or(0) + 1,
        provider_attempts: s
            .map(|x| x.provider_attempts)
            .unwrap_or(0)
            .saturating_add(provider_attempts),
        continuation_attempts: s
            .map(|x| x.continuation_attempts)
            .unwrap_or(0)
            .saturating_add(continuation_attempts),
        identical_no_progress_count: s.map(|x| x.identical_no_progress_count).unwrap_or(0),
        last_failure_fingerprint: s.and_then(|x| x.last_failure_fingerprint.clone()),
        first_failure_at: s.and_then(|x| x.first_failure_at),
        last_progress_at: s.and_then(|x| x.last_progress_at),
    };
    if made_progress {
        next.identical_no_progress_count = 0;
        next.last_progress_at = Some(now_ms);
        next.last_failure_fingerprint = None;
    } else if let Some(fp) = fingerprint {
        let same = next.last_failure_fingerprint.as_deref() == Some(fp.as_str());
        next.identical_no_progress_count = if same {
            next.identical_no_progress_count.saturating_add(1)
        } else {
            1
        };
        next.last_failure_fingerprint = Some(fp.clone());
        if next.first_failure_at.is_none() {
            next.first_failure_at = Some(now_ms);
        }
    }
    next
}

// ================================================================ DriveRecoveryLedger (C5)

/// 드라이브 복구 원장 — 원본 `DriveRecoveryLedger`(shadow 모드 — 카운트만).
#[derive(Debug, Clone, Default)]
pub struct DriveRecoveryLedger {
    counters: HashMap<String, u64>,
}

impl DriveRecoveryLedger {
    pub fn new() -> Self {
        DriveRecoveryLedger {
            counters: HashMap::new(),
        }
    }

    /// 카운트 증가 — 원본 `record`.
    pub fn record(&mut self, kind: &str, amount: u64) {
        *self.counters.entry(kind.to_string()).or_insert(0) += amount;
    }

    /// 카운트 조회.
    pub fn count(&self, kind: &str) -> u64 {
        self.counters.get(kind).copied().unwrap_or(0)
    }

    /// shadow 모드 — 항상 `false`(원본: shadow 는 차단 안 함).
    pub fn exhausted(&self) -> bool {
        false
    }

    /// 전체 카운트.
    pub fn snapshot(&self) -> Value {
        let mut map = serde_json::Map::new();
        for (k, v) in &self.counters {
            map.insert(k.clone(), Value::from(*v));
        }
        Value::Object(map)
    }
}

/// 실행 기록 — 원본 `recordDriveRun`(failureKind → 버킷).
pub fn record_drive_run(
    ledger: &mut DriveRecoveryLedger,
    provider_attempts: u64,
    tool_protocol_repairs: u64,
    router_candidates: u64,
    failure_kind: &str,
) {
    ledger.record("providerRequests", provider_attempts.max(1));
    ledger.record("toolProtocolRepairs", tool_protocol_repairs);
    ledger.record("routerCandidates", router_candidates);
    match failure_kind {
        "timeout" => ledger.record("idleAborts", 1),
        "network" => ledger.record("networkRetries", 1),
        "no-tool" | "empty" => ledger.record("noToolRetries", 1),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::p11_runtime::WindowKey;

    #[test]
    fn known_window_bounds_effective() {
        let b = KnownWindowBounds {
            learned_max_tokens: Some(32_000),
            server_window_tokens: Some(128_000),
        };
        assert_eq!(b.effective(), Some(32_000)); // 학습 우선.
        let b2 = KnownWindowBounds {
            learned_max_tokens: None,
            server_window_tokens: Some(128_000),
        };
        assert_eq!(b2.effective(), Some(128_000));
        let b3 = KnownWindowBounds::default();
        assert_eq!(b3.effective(), None);
    }

    #[test]
    fn lookup_known_window_bounds_works() {
        let mut reg = crate::p11_runtime::ContextWindowRegistry::new();
        let key = WindowKey {
            profile_id: "p".into(),
            engine: "openai-compat".into(),
            effective_model: "m".into(),
            provider_config_digest: "d".into(),
        };
        reg.observe(&key, 32_000, 1000);
        // 학습 + 서버.
        let b = lookup_known_window_bounds(&reg, &key, 2000, Some(128_000), true);
        assert_eq!(b.learned_max_tokens, Some(32_000));
        assert_eq!(b.server_window_tokens, Some(128_000));
        // 서버 계측 끔 — 서버 값 없음.
        let b2 = lookup_known_window_bounds(&reg, &key, 2000, Some(128_000), false);
        assert_eq!(b2.server_window_tokens, None);
        // 학습 만료 — None.
        let b3 = lookup_known_window_bounds(&reg, &key, 1000 + crate::p11_runtime::DEFAULT_WINDOW_TTL_MS + 1, Some(128_000), true);
        assert_eq!(b3.learned_max_tokens, None);
    }

    #[test]
    fn no_progress_hint_clamps() {
        assert_eq!(no_progress_recovery_hint(0), NO_PROGRESS_RECOVERY_HINTS[0]);
        assert_eq!(no_progress_recovery_hint(1), NO_PROGRESS_RECOVERY_HINTS[1]);
        // 초과 — 최강 힌트 클램프.
        assert_eq!(no_progress_recovery_hint(99), NO_PROGRESS_RECOVERY_HINTS[1]);
        assert_eq!(MAX_NO_PROGRESS_RECOVERIES, 2);
    }

    #[test]
    fn accept_continuation_forward_only() {
        let mut seen = HashMap::new();
        let c = RuntimeContinuation {
            kind: "run".into(),
            prompt: "go".into(),
            attempt: 1,
            max_attempts: 5,
        };
        assert!(accept_runtime_continuation(&Some(c.clone()), &mut seen));
        // 같은 attempt — 거부(진행 아님).
        assert!(!accept_runtime_continuation(&Some(c.clone()), &mut seen));
        // 진행 — ok.
        let c2 = RuntimeContinuation {
            kind: "run".into(),
            prompt: "go".into(),
            attempt: 2,
            max_attempts: 5,
        };
        assert!(accept_runtime_continuation(&Some(c2), &mut seen));
        // None — false.
        assert!(!accept_runtime_continuation(&None, &mut seen));
        // maxAttempts 초과 — false.
        let c3 = RuntimeContinuation {
            kind: "run".into(),
            prompt: "go".into(),
            attempt: 1,
            max_attempts: 100,
        };
        assert!(!accept_runtime_continuation(&Some(c3), &mut seen));
        // attempt > maxAttempts — false.
        let c4 = RuntimeContinuation {
            kind: "x".into(),
            prompt: "go".into(),
            attempt: 5,
            max_attempts: 3,
        };
        assert!(!accept_runtime_continuation(&Some(c4), &mut seen));
    }

    #[test]
    fn failure_fingerprint_redacted() {
        assert_eq!(
            failure_fingerprint("prov", "model", "timeout", "send"),
            Some("prov:model:timeout:send".into())
        );
        // failureKind 없음 — None.
        assert_eq!(failure_fingerprint("prov", "model", "", ""), None);
    }

    #[test]
    fn phase_recovery_progress_resets() {
        let fp = Some("p:m:timeout:send".into());
        let s1 = record_phase_recovery_attempt(&None, 1, 0, false, &fp, 1000);
        assert_eq!(s1.drive_attempt, 1);
        assert_eq!(s1.identical_no_progress_count, 1);
        assert_eq!(s1.first_failure_at, Some(1000));
        // 같은 지문 — 카운트 증가.
        let s2 = record_phase_recovery_attempt(&Some(s1.clone()), 1, 0, false, &fp, 2000);
        assert_eq!(s2.identical_no_progress_count, 2);
        assert_eq!(s2.first_failure_at, Some(1000)); // 유지.
        // 진행 — 리셋.
        let s3 = record_phase_recovery_attempt(&Some(s2.clone()), 1, 0, true, &fp, 3000);
        assert_eq!(s3.identical_no_progress_count, 0);
        assert_eq!(s3.last_progress_at, Some(3000));
        assert_eq!(s3.last_failure_fingerprint, None);
    }

    #[test]
    fn drive_ledger_shadow_and_buckets() {
        let mut l = DriveRecoveryLedger::new();
        record_drive_run(&mut l, 3, 1, 0, "timeout");
        assert_eq!(l.count("providerRequests"), 3);
        assert_eq!(l.count("toolProtocolRepairs"), 1);
        assert_eq!(l.count("idleAborts"), 1);
        // shadow — 항상 false.
        assert!(!l.exhausted());
        // network → networkRetries.
        record_drive_run(&mut l, 1, 0, 0, "network");
        assert_eq!(l.count("networkRetries"), 1);
        // no-tool → noToolRetries.
        record_drive_run(&mut l, 1, 0, 0, "no-tool");
        assert_eq!(l.count("noToolRetries"), 1);
        // providerRequests 최소 1.
        let mut l2 = DriveRecoveryLedger::new();
        record_drive_run(&mut l2, 0, 0, 0, "");
        assert_eq!(l2.count("providerRequests"), 1);
    }
}
