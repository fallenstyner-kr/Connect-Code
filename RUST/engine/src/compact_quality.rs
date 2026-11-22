//! 컨텍스트 압축 품질 — 원본 `src/engine/contextStore/` 의 `SummaryQualityGate`/`ProtectionSet`/`RangeSelector` 핵심.
//!
//! `compact.rs`(압축) 와 `context_index.rs`(청크·FTS) 와 별개로:
//! - `SummaryQualityGate` — 요약이 **충분히 정보를 보존**하는지 판정(길이·토큰 커버리지).
//! - `ProtectionSet` — 압축에서 **제외할(보호할) 항목** 집합(최근 턴·사용자 메시지·비밀).
//! - `RangeSelector` — 압축 대상 **범위(구간)** 를 고른다(가장 오래된 N개, 보호 제외).
//!
//! 원본의 `CompressionLedger`/`BlockRender`/`LedgerRedaction`/`StoredContentPrivacy`/
//! `FileFactTracking`/`ResumePlanCheck`/`RuleExtractor`/`EventSignals` 는 재구현하지
//! 않는다(품질 게이트·보호·범위 핵심만 — 외부 의존성 없음).

use serde_json::Value;

/// 요약 품질 판정 — 원본 `SummaryQualityGate`.
#[derive(Debug, Clone, PartialEq)]
pub enum QualityVerdict {
    /// 통과 — 요약이 충분히 정보를 보존.
    Pass,
    /// 거부 — 요약이 너무 짧거나 원본 대비 커버리지 부족.
    Reject(String),
}

/// 요약 품질 게이트 — 원본 `SummaryQualityGate`.
#[derive(Debug, Clone)]
pub struct SummaryQualityGate {
    /// 요약의 최소 길이(자).
    pub min_chars: usize,
    /// 원본 대비 최소 토큰 커버리지(0.0~1.0).
    pub min_coverage: f64,
}

impl Default for SummaryQualityGate {
    fn default() -> Self {
        SummaryQualityGate {
            min_chars: 20,
            min_coverage: 0.1,
        }
    }
}

impl SummaryQualityGate {
    pub fn new(min_chars: usize, min_coverage: f64) -> Self {
        SummaryQualityGate {
            min_chars,
            min_coverage,
        }
    }

    /// 요약이 원본을 충분히 대변하는지 판정.
    /// 커버리지 = 요약 토큰 / 원본 토큰 (원본이 비어 있으면 1.0).
    pub fn check(&self, original: &str, summary: &str) -> QualityVerdict {
        if summary.trim().len() < self.min_chars {
            return QualityVerdict::Reject(format!(
                "요약이 너무 짧음: {} < {}",
                summary.trim().len(),
                self.min_chars
            ));
        }
        let orig_tokens = crate::compact::estimate_tokens(original) as f64;
        let sum_tokens = crate::compact::estimate_tokens(summary) as f64;
        let coverage = if orig_tokens == 0.0 {
            1.0
        } else {
            sum_tokens / orig_tokens
        };
        if coverage < self.min_coverage {
            return QualityVerdict::Reject(format!(
                "커버리지 부족: {coverage:.2} < {}",
                self.min_coverage
            ));
        }
        QualityVerdict::Pass
    }
}

/// 보호 집합 — 원본 `ProtectionSet`.
/// 압축에서 제외할(보호할) 항목을 판정한다.
#[derive(Debug, Clone)]
pub struct ProtectionSet {
    /// 최근 N개 턴은 보호(압축 안 함).
    pub protect_recent_turns: u32,
}

impl Default for ProtectionSet {
    fn default() -> Self {
        ProtectionSet {
            protect_recent_turns: 2,
        }
    }
}

impl ProtectionSet {
    pub fn new(protect_recent_turns: u32) -> Self {
        ProtectionSet {
            protect_recent_turns,
        }
    }

    /// 한 항목을 보호할지 판정.
    /// - `role == "user"` — 항상 보호(사용자 의도).
    /// - `turn` 이 최근 `protect_recent_turns` 안에 있으면 보호.
    /// - `content` 에 비밀 표시(`[redacted]`)가 있으면 보호.
    pub fn is_protected(&self, msg: &Value, total_turns: u32) -> bool {
        let role = msg["role"].as_str().unwrap_or("");
        if role == "user" {
            return true;
        }
        let turn = msg["turn"].as_u64().unwrap_or(0) as u32;
        if total_turns.saturating_sub(turn) < self.protect_recent_turns {
            return true;
        }
        let content = msg["content"].as_str().unwrap_or("");
        content.contains("[redacted]")
    }
}

/// 범위 선택 — 원본 `RangeSelector`.
/// 압축 대상(가장 오래된 N개)을 고른다. 보호 항목은 제외.
#[derive(Debug, Clone)]
pub struct RangeSelector<'a> {
    msgs: &'a [Value],
    protection: &'a ProtectionSet,
}

impl<'a> RangeSelector<'a> {
    pub fn new(msgs: &'a [Value], protection: &'a ProtectionSet) -> Self {
        RangeSelector {
            msgs,
            protection,
        }
    }

    /// 가장 오래된 `count` 개 **압축 대상** 인덱스(보호 제외, 오름차순).
    pub fn select_oldest(&self, count: usize) -> Vec<usize> {
        let total_turns = self
            .msgs
            .iter()
            .filter_map(|m| m["turn"].as_u64())
            .max()
            .unwrap_or(0) as u32;
        self.msgs
            .iter()
            .enumerate()
            .filter(|(_, m)| !self.protection.is_protected(m, total_turns))
            .map(|(i, _)| i)
            .take(count)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn quality_gate_pass_and_reject() {
        let gate = SummaryQualityGate::new(20, 0.1);
        // 충분한 요약 — 통과.
        let v = gate.check("a long original text with many words here", "a summary of the original text content");
        assert!(matches!(v, QualityVerdict::Pass));
        // 너무 짧은 요약 — 거부.
        let v2 = gate.check("original", "short");
        assert!(matches!(v2, QualityVerdict::Reject(_)));
        // 커버리지 부족 — 거부.
        let gate2 = SummaryQualityGate::new(5, 0.9);
        let v3 = gate2.check("a very long original text with many many words in it indeed", "tiny");
        assert!(matches!(v3, QualityVerdict::Reject(_)));
    }

    #[test]
    fn protection_set_rules() {
        let p = ProtectionSet::new(2);
        // user — 항상 보호.
        assert!(p.is_protected(&json!({ "role": "user", "turn": 0 }), 5));
        // 최근 턴 — 보호.
        assert!(p.is_protected(&json!({ "role": "assistant", "turn": 4 }), 5));
        // 오래된 assistant — 비보호.
        assert!(!p.is_protected(&json!({ "role": "assistant", "turn": 1 }), 5));
        // 비밀 — 보호.
        assert!(p.is_protected(
            &json!({ "role": "tool", "turn": 0, "content": "key=****[redacted]" }),
            5
        ));
    }

    #[test]
    fn range_selector_skips_protected() {
        let msgs = vec![
            json!({ "role": "assistant", "turn": 0, "content": "old" }),
            json!({ "role": "user", "turn": 1, "content": "hi" }),
            json!({ "role": "assistant", "turn": 2, "content": "mid" }),
        ];
        let p = ProtectionSet::new(0);
        let sel = RangeSelector::new(&msgs, &p);
        // turn 0(assistant, 비보호) 만 선택 — user 는 보호.
        let idx = sel.select_oldest(3);
        assert!(idx.contains(&0));
        assert!(!idx.contains(&1)); // user 보호.
    }
}
