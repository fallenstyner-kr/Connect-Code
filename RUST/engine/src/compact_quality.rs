//! 컨텍스트 압축 품질 — 원본 `src/engine/contextStore/` 의 `SummaryQualityGate`.
//!
//! `compact.rs`(압축) 와 `context_index.rs`(청크·FTS) 와 별개로, 요약이 충분히 정보를
//! 보존하는지 판정한다(길이·토큰 커버리지).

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

}
