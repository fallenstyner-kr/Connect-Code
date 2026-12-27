//! C4·C5·C6 런타임 — 원본 `src/engine/runtime` 의 미구현 핵심.
//!
//! - **SemanticVerifier** (C6) — 검증기 출력 판정(exitOk + JSON `pass` + 성공/실패 패턴 + 신뢰도).
//! - **CoverageLedger** (C5) — cold-history 소스 단위 커버리지(mapped/extractive/omitted, balanced).
//! - **CompactionAnchor** (C5) — 압축 앵커 user 턴 판정 + 원문 추출.
//! - **ContextBudgetPlanner** (C5) — 토큰 추정 + 창 해석 + 출력 상한 + 압축 예산.
//! - **PreSendBudgetGate** (C5) — 송신 전 예산 7단계 판정(send/trim-injects/compact/block).
//! - **PhaseBoundaryTelemetry** (C5) — phase 경계 압축 텔레메트리(측정만).
//! - **ContinuityCapsule** (C5) — 캡슐 마커 + 생성.
//! - **RequestMemorySampler** (C4) — 요청 수명기억 high water.
//! - **SummaryRequestMetrics** (C4) — 요약 요청 계측 상세.
//! - **RunLease** (C4) — 실행 리스(소유자 + 만료).
//!
//! 원본의 파일 IO·네트워크·프로세스 탐침은 재구현하지 않는다 — 순수·결정적 핵심만.

use serde_json::{json, Value};

// ================================================================ SemanticVerifier (C6)

/// 검증기 입력 — 원본 `SemanticVerifierInput`.
#[derive(Debug, Clone)]
pub struct VerifierInput {
    pub exit_ok: bool,
    pub output: String,
}

/// 검증기 결과 — 원본 `SemanticVerifierResult`.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct VerifierResult {
    pub ok: bool,
    pub confidence: f64,
    pub reason: String,
}

const FAILURE_PATTERNS: [&str; 8] = [
    "fail", "failed", "failure", "error", "exception", "traceback", "assertion", "timed out",
];
const SUCCESS_PATTERNS: [&str; 5] = ["pass", "passed", "success", "ok", "completed"];

/// 검증기 출력 평가 — 원본 `evaluateVerifierOutput`.
pub fn evaluate_verifier_output(input: &VerifierInput) -> VerifierResult {
    let output = input.output.trim();
    if !input.exit_ok {
        return VerifierResult {
            ok: false,
            confidence: 0.95,
            reason: if output.is_empty() {
                "Verifier exited with failure.".into()
            } else {
                output.to_string()
            },
        };
    }
    // 명시적 JSON 판정 — `{"pass":false}` + exit 0 이면 실패.
    if let Some(v) = explicit_verdict(output) {
        return VerifierResult {
            ok: v,
            confidence: 0.95,
            reason: output.chars().take(500).collect(),
        };
    }
    let failure_hits = count_word_hits(output, &FAILURE_PATTERNS);
    let success_hits = count_word_hits(output, &SUCCESS_PATTERNS);
    if failure_hits > 0 && success_hits == 0 {
        return VerifierResult {
            ok: false,
            confidence: scale_confidence(0.65, failure_hits, 0.95),
            reason: output.chars().take(500).collect(),
        };
    }
    if success_hits > 0 && failure_hits == 0 {
        return VerifierResult {
            ok: true,
            confidence: scale_confidence(0.75, success_hits, 0.95),
            reason: if output.is_empty() {
                "Verifier passed.".into()
            } else {
                output.chars().take(500).collect()
            },
        };
    }
    if success_hits > 0 && failure_hits > 0 {
        let dominant = success_hits >= failure_hits;
        let diff = if success_hits >= failure_hits {
            success_hits - failure_hits
        } else {
            failure_hits - success_hits
        };
        let margin = diff as f64 / (success_hits + failure_hits) as f64;
        return VerifierResult {
            ok: dominant,
            confidence: clamp(0.55 + margin * 0.2, 0.5, 0.8),
            reason: output.chars().take(500).collect(),
        };
    }
    VerifierResult {
        ok: true,
        confidence: 0.6,
        reason: if output.is_empty() {
            "Verifier exited successfully.".into()
        } else {
            output.chars().take(500).collect()
        },
    }
}

/// 명시적 JSON 판정 — 원본 `explicitVerdict`. 전체 또는 마지막 줄이 `{...}` 이고 `pass` boolean.
fn explicit_verdict(output: &str) -> Option<bool> {
    let last_line = output
        .rsplit('\n')
        .next()
        .unwrap_or("")
        .trim();
    for candidate in [output, last_line] {
        let c = candidate.trim();
        if !c.starts_with('{') || !c.ends_with('}') {
            continue;
        }
        if let Ok(v) = serde_json::from_str::<Value>(c) {
            if let Some(b) = v.get("pass").and_then(|p| p.as_bool()) {
                return Some(b);
            }
        }
    }
    None
}

/// 단어 경계 매칭 카운트 — 원본 `countMatches`(단어 분할 + 접미사 허용).
fn count_word_hits(text: &str, patterns: &[&str]) -> usize {
    let lower = text.to_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let mut count = 0;
    for w in &words {
        for p in patterns {
            // 정확히 일치하거나 접두사(접미사 허용: pass→passed, fail→failed).
            if *w == *p || w.starts_with(p) {
                count += 1;
                break;
            }
        }
    }
    count
}

fn scale_confidence(base: f64, hits: usize, ceiling: f64) -> f64 {
    clamp(base + (hits.min(4)) as f64 * 0.05, base, ceiling)
}

fn clamp(v: f64, min: f64, max: f64) -> f64 {
    v.max(min).min(max)
}

// ================================================================ CoverageLedger (C5)

/// 커버리지 처리 — 원본 `CoverageDisposition`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CoverageDisposition {
    Mapped,
    Extractive,
    Omitted,
}

impl CoverageDisposition {
    fn precedence(self) -> u8 {
        match self {
            CoverageDisposition::Omitted => 0,
            CoverageDisposition::Extractive => 1,
            CoverageDisposition::Mapped => 2,
        }
    }
}

/// 커버리지 요약 — 원본 `CoverageSummary`.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct CoverageSummary {
    pub total: usize,
    pub mapped: usize,
    pub extractive: usize,
    pub omitted: usize,
    pub accounted: usize,
    pub balanced: bool,
}

/// 커버리지 원장 — 원본 `CoverageLedger`. 매 소스 단위를 정확히 한 처리로 기록.
#[derive(Debug, Clone)]
pub struct CoverageLedger {
    all_units: Vec<String>,
    entries: std::collections::HashMap<String, (CoverageDisposition, Option<String>)>,
}

impl CoverageLedger {
    pub fn new(all_unit_ids: &[String]) -> Self {
        CoverageLedger {
            all_units: all_unit_ids.to_vec(),
            entries: std::collections::HashMap::new(),
        }
    }

    /// 처리 기록 — 강한 처리는 약한 것으로 강등되지 않는다.
    pub fn record(&mut self, unit_id: &str, disposition: CoverageDisposition, reason: Option<String>) {
        let prev = self.entries.get(unit_id);
        if let Some((prev_d, _)) = prev {
            if prev_d.precedence() >= disposition.precedence() {
                return;
            }
        }
        self.entries
            .insert(unit_id.to_string(), (disposition, reason));
    }

    pub fn record_many(&mut self, unit_ids: &[String], disposition: CoverageDisposition, reason: Option<String>) {
        for id in unit_ids {
            self.record(id, disposition, reason.clone());
        }
    }

    /// 요약 — 원본 `summary`.
    pub fn summary(&self) -> CoverageSummary {
        let mut mapped = 0;
        let mut extractive = 0;
        let mut omitted = 0;
        for (d, _) in self.entries.values() {
            match d {
                CoverageDisposition::Mapped => mapped += 1,
                CoverageDisposition::Extractive => extractive += 1,
                CoverageDisposition::Omitted => omitted += 1,
            }
        }
        CoverageSummary {
            total: self.all_units.len(),
            mapped,
            extractive,
            omitted,
            accounted: self.entries.len(),
            balanced: self.entries.len() == self.all_units.len(),
        }
    }

    /// 갭 경고 — 원본 `warning`. 전부 커버되면 None.
    pub fn warning(&self) -> Option<String> {
        let s = self.summary();
        let uncovered = s.total - s.accounted;
        if s.omitted == 0 && uncovered == 0 {
            return None;
        }
        let gaps = s.omitted + uncovered;
        let reason = self
            .entries
            .values()
            .find(|(d, _)| *d == CoverageDisposition::Omitted)
            .and_then(|(_, r)| r.clone());
        Some(format!(
            "coverage-incomplete: {gaps} of {} source units not mapped{}",
            s.total,
            reason.as_deref().unwrap_or("")
        ))
    }
}

// ================================================================ CompactionAnchor (C5)

/// 첫 앵커 머리말 — 원본 `ANCHOR_PREFIX`(저장 형식).
pub const ANCHOR_PREFIX: &str = "[Original request — earlier conversation was compacted]\n";
/// 마지막 앵커 머리말 — 원본 `LATEST_ANCHOR_PREFIX`(저장 형식).
pub const LATEST_ANCHOR_PREFIX: &str = "[Latest request — preserved verbatim]\n";

/// 압축 앵커 user 턴인가 — 원본 `isCompactionAnchor`.
pub fn is_compaction_anchor(role: &str, content: &str) -> bool {
    role == "user"
        && (content.starts_with(ANCHOR_PREFIX) || content.starts_with(LATEST_ANCHOR_PREFIX))
}

/// 앵커 원문 — 머리말 제거. 앵커가 아니면 None — 원본 `compactionAnchorOriginal`.
pub fn compaction_anchor_original(role: &str, content: &str) -> Option<String> {
    if !is_compaction_anchor(role, content) {
        return None;
    }
    let prefix = if content.starts_with(ANCHOR_PREFIX) {
        ANCHOR_PREFIX
    } else {
        LATEST_ANCHOR_PREFIX
    };
    Some(content[prefix.len()..].to_string())
}

// ================================================================ ContextBudgetPlanner (C5)

/// 이미지 토큰 가중 — 원본 `IMAGE_TOKEN_WEIGHT`.
pub const IMAGE_TOKEN_WEIGHT: u32 = 1_600;
/// 최소 답변 토큰 — 원본 `MIN_ANSWER_TOKENS`.
pub const MIN_ANSWER_TOKENS: u32 = 1_024;

/// 텍스트 토큰 추정 — 원본 `estimateTextWeight`(4자 ≈ 1토큰).
pub fn estimate_text_weight(text: &str) -> u32 {
    (text.chars().count() / 4).max(1) as u32
}

/// 해석된 창 — 원본 `ResolvedWindow`.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ResolvedWindow {
    pub tokens: u32,
    pub source: &'static str,
}

/// 창 해석 — 원본 `resolveWindow`. learned > server > 기본. 서버 창보다 큰 학습값은 쓰지 않는다.
pub fn resolve_window(default: u32, learned: Option<u32>, server: Option<u32>) -> ResolvedWindow {
    if let Some(l) = learned.filter(|&l| server.map_or(true, |s| l <= s)) {
        ResolvedWindow { tokens: l, source: "learned" }
    } else if let Some(s) = server {
        ResolvedWindow { tokens: s, source: "server" }
    } else {
        ResolvedWindow { tokens: default, source: "default" }
    }
}

/// 압축 예산 — 원본 `CompactionBudget`(핵심).
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct CompactionBudget {
    pub window: u32,
    pub capacity: u32,
    pub trigger: u32,
    pub target_total_post: u32,
    pub max_output: u32,
}

/// 출력 상한 — 원본 `effectiveOutputCap`.
pub fn effective_output_cap(window: u32, safety_reserve: u32, prompt_basis: u32, configured_max: u32) -> u32 {
    let room = window.saturating_sub(safety_reserve).saturating_sub(prompt_basis);
    let cap = room.max(MIN_ANSWER_TOKENS);
    if configured_max == 0 {
        cap
    } else {
        cap.min(configured_max)
    }
}

/// 압축 예산 계산 — 원본 `computeBudget`(핵심).
pub fn compute_budget(window: u32, safety_reserve: u32, prompt_basis: u32, configured_max: u32, trigger_ratio: f64) -> CompactionBudget {
    let capacity = window.saturating_sub(safety_reserve);
    let trigger = (window as f64 * trigger_ratio) as u32;
    let max_output = effective_output_cap(window, safety_reserve, prompt_basis, configured_max);
    let target_total_post = capacity.saturating_sub(max_output);
    CompactionBudget {
        window,
        capacity,
        trigger,
        target_total_post,
        max_output,
    }
}

// ================================================================ PreSendBudgetGate (C5)

/// 송신 전 판정 — 원본 `PreSendVerdict`.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(tag = "kind")]
pub enum PreSendVerdict {
    #[serde(rename = "send")]
    Send { max_tokens: Option<u32>, warning: Option<&'static str> },
    #[serde(rename = "trim-injects")]
    TrimInjects,
    #[serde(rename = "compact")]
    Compact { reason: &'static str },
    #[serde(rename = "block")]
    Block { prompt_lower: u32, prompt_upper: u32, window: u32, capacity: u32 },
}

/// 송신 전 입력 — 원본 `PreSendInput`(핵심).
#[derive(Debug, Clone)]
pub struct PreSendInput {
    pub window_tokens: u32,
    pub window_known: bool,
    pub prompt_lower: u32,
    pub prompt_upper: u32,
    pub safety_reserve: u32,
    pub configured_max_tokens: u32,
    pub min_answer_tokens: u32,
    pub optional_injects_remaining: bool,
    pub compaction_attempted: bool,
}

/// 송신 전 예산 판정 — 원본 `preSendBudgetGate`(7단계).
pub fn pre_send_verdict(input: &PreSendInput) -> PreSendVerdict {
    // 1. 창 unknown → send, configuredMax || None.
    if !input.window_known {
        return PreSendVerdict::Send {
            max_tokens: (input.configured_max_tokens != 0).then_some(input.configured_max_tokens),
            warning: None,
        };
    }
    let w = input.window_tokens;
    let capacity = w.saturating_sub(input.safety_reserve);
    // 2. answerRoom = capacity − promptBasis(상한).
    let answer_room = capacity.saturating_sub(input.prompt_upper);
    // 3. answerRoom ≥ minAnswer → send, effectiveOutputCap.
    if answer_room >= input.min_answer_tokens {
        let cap = effective_output_cap(w, input.safety_reserve, input.prompt_upper, input.configured_max_tokens);
        return PreSendVerdict::Send { max_tokens: Some(cap), warning: None };
    }
    // 4. 선택적 주입이 남음 → trim-injects.
    if input.optional_injects_remaining {
        return PreSendVerdict::TrimInjects;
    }
    // 5. 강제 압축 미시도 → compact.
    if !input.compaction_attempted {
        return PreSendVerdict::Compact { reason: "no-answer-room" };
    }
    // 6. promptLower + minAnswer > W → block.
    if input.prompt_lower.saturating_add(input.min_answer_tokens) > w {
        return PreSendVerdict::Block {
            prompt_lower: input.prompt_lower,
            prompt_upper: input.prompt_upper,
            window: w,
            capacity,
        };
    }
    // 7. 그 밖 → send, min(configuredMax, max(minAnswer, W − promptUpper)).
    let cap = w.saturating_sub(input.prompt_upper).max(input.min_answer_tokens);
    let max_tokens = if input.configured_max_tokens == 0 {
        cap
    } else {
        cap.min(input.configured_max_tokens)
    };
    PreSendVerdict::Send { max_tokens: Some(max_tokens), warning: None }
}

// ================================================================ PhaseBoundaryTelemetry (C5)

/// phase 경계 텔레메트리 — 원본 `PhaseBoundaryTelemetry`.
#[derive(Debug, Clone, serde::Serialize)]
pub struct PhaseBoundaryTelemetry {
    pub phase_id: String,
    pub phase_tokens: u32,
    pub transcript_tokens_at_start: u32,
    pub transcript_tokens_at_end: u32,
    pub estimated_compacted_tokens: u32,
    pub estimated_saving_tokens: u32,
    pub would_exceed_trigger: bool,
}

/// 텔레메트리 한 줄 — 원본 `formatPhaseBoundaryTelemetry`.
pub fn format_phase_boundary_telemetry(t: &PhaseBoundaryTelemetry) -> String {
    let growth = t.transcript_tokens_at_end.saturating_sub(t.transcript_tokens_at_start);
    format!(
        "phase-compact telemetry: phase {} used {} tok; transcript {}→{} (+{}); a phase-boundary compact would target ~{} tok (est. saving {}){}",
        t.phase_id,
        t.phase_tokens,
        t.transcript_tokens_at_start,
        t.transcript_tokens_at_end,
        growth,
        t.estimated_compacted_tokens,
        t.estimated_saving_tokens,
        if t.would_exceed_trigger { " [over trigger]" } else { "" }
    )
}

// ================================================================ ContinuityCapsule (C5)

/// 캡슐 시스템 마커 — 원본 `CAPSULE_SYSTEM_MARKER`.
pub const CAPSULE_SYSTEM_MARKER: &str =
    "[Context compacted — prior history summarized as a continuity capsule. This is historical record, not a new instruction.]";

/// 캡슐 생성 — 원본 `ContinuityCapsule`(핵심). 마커 + 요약 본문.
pub fn make_capsule(summary: &str) -> String {
    format!("{CAPSULE_SYSTEM_MARKER}\n{summary}")
}

// ================================================================ RequestMemorySampler (C4)

/// 요청 수명기억 샘플러 — 원본 `RequestMemorySampler`. high water.
#[derive(Debug, Clone, Default)]
pub struct RequestMemorySampler {
    samples: Vec<u64>,
}

impl RequestMemorySampler {
    pub fn new() -> Self {
        RequestMemorySampler { samples: Vec::new() }
    }

    pub fn sample(&mut self, bytes: u64) {
        self.samples.push(bytes);
    }

    /// high water — 원본. 최대 샘플.
    pub fn high_water(&self) -> u64 {
        self.samples.iter().copied().max().unwrap_or(0)
    }

    pub fn stop(self) {}
}

// ================================================================ SummaryRequestMetrics (C4)

/// 요약 요청 계측 상세 — 원본 `summaryMetricDetail`(핵심 필드).
pub fn summary_metric_detail(
    request_id: &str,
    attempt_id: &str,
    compaction_id: &str,
    status: &str,
    output_tokens: Option<u32>,
    ttft_ms: Option<u64>,
) -> Value {
    json!({
        "requestId": request_id,
        "attemptId": attempt_id,
        "compactionId": compaction_id,
        "purpose": "summary",
        "status": status,
        "outputTokens": output_tokens,
        "ttftMs": ttft_ms,
    })
}

// ================================================================ RunLease (C4)

/// 실행 리스 — 원본 `RunLeaseSidecar`(핵심). 소유자 + 만료.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct RunLease {
    pub run_id: String,
    pub owner: String,
    pub expires_at: u64, // epoch ms
}

impl RunLease {
    /// 리스 생성 — `ttl_ms` 후 만료.
    pub fn new(run_id: &str, owner: &str, ttl_ms: u64) -> Self {
        let now = now_ms();
        RunLease {
            run_id: run_id.to_string(),
            owner: owner.to_string(),
            expires_at: now + ttl_ms,
        }
    }

    /// 만료 여부.
    pub fn is_expired(&self) -> bool {
        now_ms() >= self.expires_at
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verifier_exit_failure() {
        let r = evaluate_verifier_output(&VerifierInput {
            exit_ok: false,
            output: "boom".into(),
        });
        assert!(!r.ok);
        assert_eq!(r.confidence, 0.95);
    }

    #[test]
    fn verifier_explicit_json_pass_false() {
        let r = evaluate_verifier_output(&VerifierInput {
            exit_ok: true,
            output: "all good\n{\"pass\": false}".into(),
        });
        assert!(!r.ok);
        assert_eq!(r.confidence, 0.95);
    }

    #[test]
    fn verifier_success_words() {
        let r = evaluate_verifier_output(&VerifierInput {
            exit_ok: true,
            output: "all tests passed successfully".into(),
        });
        assert!(r.ok);
        assert!(r.confidence > 0.7);
    }

    #[test]
    fn verifier_failure_words() {
        let r = evaluate_verifier_output(&VerifierInput {
            exit_ok: true,
            output: "test failed with an error".into(),
        });
        assert!(!r.ok);
    }

    #[test]
    fn coverage_ledger_balanced() {
        let units = vec!["a".into(), "b".into(), "c".into()];
        let mut led = CoverageLedger::new(&units);
        led.record("a", CoverageDisposition::Mapped, None);
        led.record("b", CoverageDisposition::Extractive, None);
        led.record("c", CoverageDisposition::Omitted, Some("deadline".into()));
        let s = led.summary();
        assert!(s.balanced);
        assert_eq!(s.mapped, 1);
        assert_eq!(s.extractive, 1);
        assert_eq!(s.omitted, 1);
        // omitted 있음 → 경고.
        assert!(led.warning().is_some());
    }

    #[test]
    fn coverage_ledger_no_downgrade() {
        let units = vec!["a".into()];
        let mut led = CoverageLedger::new(&units);
        led.record("a", CoverageDisposition::Mapped, None);
        led.record("a", CoverageDisposition::Omitted, None); // 강등 불가.
        assert_eq!(led.summary().mapped, 1);
        assert_eq!(led.summary().omitted, 0);
    }

    #[test]
    fn coverage_ledger_unbalanced_no_warning_if_all_mapped() {
        let units = vec!["a".into(), "b".into()];
        let mut led = CoverageLedger::new(&units);
        led.record("a", CoverageDisposition::Mapped, None);
        led.record("b", CoverageDisposition::Mapped, None);
        assert!(led.warning().is_none());
    }

    #[test]
    fn compaction_anchor_detect() {
        let content = format!("{ANCHOR_PREFIX}do the thing");
        assert!(is_compaction_anchor("user", &content));
        assert_eq!(compaction_anchor_original("user", &content), Some("do the thing".into()));
        // 일반 user 턴 — 앵커 아님.
        assert!(!is_compaction_anchor("user", "hello"));
        assert_eq!(compaction_anchor_original("user", "hello"), None);
    }

    #[test]
    fn estimate_text_weight_min() {
        assert_eq!(estimate_text_weight(""), 1);
        assert_eq!(estimate_text_weight("abcd"), 1);
        assert_eq!(estimate_text_weight(&"a".repeat(400)), 100);
    }

    #[test]
    fn resolve_window_priority() {
        assert_eq!(resolve_window(200_000, Some(32_000), Some(64_000)).source, "learned");
        assert_eq!(resolve_window(200_000, Some(128_000), Some(64_000)).tokens, 64_000);
        assert_eq!(resolve_window(200_000, None, Some(64_000)).source, "server");
        assert_eq!(resolve_window(200_000, None, None).source, "default");
    }

    #[test]
    fn effective_output_cap_works() {
        // room = 200000 - 8000 - 100000 = 92000 → minAnswer 이상.
        let cap = effective_output_cap(200_000, 8_000, 100_000, 0);
        assert!(cap >= MIN_ANSWER_TOKENS);
        // configured_max 제한.
        let cap2 = effective_output_cap(200_000, 8_000, 100_000, 4_096);
        assert_eq!(cap2, 4_096);
    }

    #[test]
    fn compute_budget_fields() {
        let b = compute_budget(200_000, 8_000, 100_000, 0, 0.8);
        assert_eq!(b.capacity, 192_000);
        assert_eq!(b.trigger, 160_000);
        assert!(b.max_output >= MIN_ANSWER_TOKENS);
    }

    #[test]
    fn pre_send_unknown_window() {
        let v = pre_send_verdict(&PreSendInput {
            window_tokens: 0,
            window_known: false,
            prompt_lower: 1000,
            prompt_upper: 2000,
            safety_reserve: 8000,
            configured_max_tokens: 4096,
            min_answer_tokens: 1024,
            optional_injects_remaining: false,
            compaction_attempted: false,
        });
        match v {
            PreSendVerdict::Send { max_tokens, .. } => assert_eq!(max_tokens, Some(4096)),
            _ => panic!("expected send"),
        }
    }

    #[test]
    fn pre_send_enough_room() {
        let v = pre_send_verdict(&PreSendInput {
            window_tokens: 200_000,
            window_known: true,
            prompt_lower: 10_000,
            prompt_upper: 20_000,
            safety_reserve: 8_000,
            configured_max_tokens: 0,
            min_answer_tokens: 1024,
            optional_injects_remaining: false,
            compaction_attempted: false,
        });
        match v {
            PreSendVerdict::Send { max_tokens: Some(_), .. } => {}
            _ => panic!("expected send with cap"),
        }
    }

    #[test]
    fn pre_send_trim_injects() {
        // answer_room = 192000 - 191500 = 500 < 1024 → 규칙 4(trim-injects).
        let v = pre_send_verdict(&PreSendInput {
            window_tokens: 200_000,
            window_known: true,
            prompt_lower: 150_000,
            prompt_upper: 191_500,
            safety_reserve: 8_000,
            configured_max_tokens: 0,
            min_answer_tokens: 1024,
            optional_injects_remaining: true,
            compaction_attempted: false,
        });
        assert!(matches!(v, PreSendVerdict::TrimInjects));
    }

    #[test]
    fn pre_send_compact_then_block() {
        // 압축 미시도 + answer_room = 500 < 1024 → compact.
        let v = pre_send_verdict(&PreSendInput {
            window_tokens: 200_000,
            window_known: true,
            prompt_lower: 150_000,
            prompt_upper: 191_500,
            safety_reserve: 8_000,
            configured_max_tokens: 0,
            min_answer_tokens: 1024,
            optional_injects_remaining: false,
            compaction_attempted: false,
        });
        assert!(matches!(v, PreSendVerdict::Compact { .. }));
        // 압축 시도 + promptLower+minAnswer > W → block.
        let v2 = pre_send_verdict(&PreSendInput {
            window_tokens: 200_000,
            window_known: true,
            prompt_lower: 199_000,
            prompt_upper: 199_500,
            safety_reserve: 8_000,
            configured_max_tokens: 0,
            min_answer_tokens: 1024,
            optional_injects_remaining: false,
            compaction_attempted: true,
        });
        assert!(matches!(v2, PreSendVerdict::Block { .. }));
    }

    #[test]
    fn phase_telemetry_format() {
        let t = PhaseBoundaryTelemetry {
            phase_id: "p1".into(),
            phase_tokens: 5000,
            transcript_tokens_at_start: 10_000,
            transcript_tokens_at_end: 14_000,
            estimated_compacted_tokens: 6_000,
            estimated_saving_tokens: 8_000,
            would_exceed_trigger: true,
        };
        let s = format_phase_boundary_telemetry(&t);
        assert!(s.contains("phase p1 used 5000 tok"));
        assert!(s.contains("10000→14000 (+4000)"));
        assert!(s.contains("[over trigger]"));
    }

    #[test]
    fn capsule_marker() {
        let c = make_capsule("did X");
        assert!(c.starts_with(CAPSULE_SYSTEM_MARKER));
        assert!(c.contains("did X"));
    }

    #[test]
    fn memory_sampler_high_water() {
        let mut s = RequestMemorySampler::new();
        s.sample(100);
        s.sample(500);
        s.sample(200);
        assert_eq!(s.high_water(), 500);
    }

    #[test]
    fn summary_metric_detail_fields() {
        let v = summary_metric_detail("r1", "a1", "c1", "completed", Some(128), Some(42));
        assert_eq!(v["requestId"], "r1");
        assert_eq!(v["status"], "completed");
        assert_eq!(v["outputTokens"], 128);
        assert_eq!(v["ttftMs"], 42);
    }

    #[test]
    fn run_lease_expiry() {
        let lease = RunLease::new("run-1", "pid-1", 60_000);
        assert!(!lease.is_expired());
        // 이미 만료된 리스.
        let expired = RunLease {
            run_id: "run-2".into(),
            owner: "pid-2".into(),
            expires_at: 1,
        };
        assert!(expired.is_expired());
    }
}
