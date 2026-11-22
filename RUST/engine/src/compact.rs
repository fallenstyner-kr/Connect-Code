//! 컨텍스트 압축 — 원본 `src/engine/runtime` 의 `ContextPreflight`/`ContextCompactor` 핵심.
//!
//! 토큰 예산을 넘으면 오래된 도구 결과를 짧은 요약으로 압축한다.
//! 토큰 카운트는 추정(4자/토큰) — 원본의 `TokenCalibration` 과 같은 근사.

use serde_json::{json, Value};

/// 창 크기 기본값 — 학습·서버 값이 없을 때의 기준 (원본 기본 창과 같은 규모).
pub const DEFAULT_WINDOW_TOKENS: u32 = 128_000;

/// 토큰 추정 — 4자/토큰(간단한 근사).
pub fn estimate_tokens(text: &str) -> u64 {
    text.len() as u64 / 4
}

/// 보정된 토큰 추정 — UTF-8 문자 수 기반 + 모델별 보정.
///
/// - ASCII: 4자/토큰
/// - 한국어/중국어/일본어: 1.5자/토큰(한자가 더 효율적)
/// - 공백/구두점: 별도 계산
///
/// 원본 `estimateTokens` 보다 정확한 근사.
pub fn estimate_tokens_corrected(text: &str) -> u64 {
    let mut ascii_chars = 0u64;
    let mut cjk_chars = 0u64;
    let mut other_chars = 0u64;
    let mut whitespace = 0u64;

    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() {
            ascii_chars += 1;
        } else if ch.is_ascii_punctuation() || ch == ' ' || ch == '\t' || ch == '\n' || ch == '\r' {
            whitespace += 1;
        } else if ch >= '\u{3040}' && ch <= '\u{30FF}' {
            // Hiragana, Katakana
            cjk_chars += 1;
        } else if ch >= '\u{4E00}' && ch <= '\u{9FFF}' {
            // CJK Unified Ideographs
            cjk_chars += 1;
        } else if ch >= '\u{AC00}' && ch <= '\u{D7AF}' {
            // Hangul Syllables
            cjk_chars += 1;
        } else {
            other_chars += 1;
        }
    }

    // ASCII: 4자/토큰
    let ascii_tokens = (ascii_chars + whitespace) / 4;
    // CJK: 1.5자/토큰
    let cjk_tokens = (cjk_chars * 2) / 3;
    // Other: 2자/토큰
    let other_tokens = other_chars / 2;

    ascii_tokens + cjk_tokens + other_tokens
}

/// 토큰 보정 — 원본 `TokenCalibration`/`TokenCalibrationStore` 핵심.
/// `ratio` 를 곱해 추정을 보정한다(모델별 실측 비율).
/// `.connect-code/token-calibration.json` 에서 로드한다.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct TokenCalibration {
    #[serde(default = "default_ratio")]
    pub ratio: f64,
    #[serde(default)]
    pub samples: u32,
    #[serde(default)]
    pub key_digest: String,
}

fn default_ratio() -> f64 {
    1.0
}

impl Default for TokenCalibration {
    fn default() -> Self {
        TokenCalibration {
            ratio: 1.0,
            samples: 0,
            key_digest: String::new(),
        }
    }
}

impl TokenCalibration {
    /// `.connect-code/token-calibration.json` 에서 로드(없으면 기본 1.0).
    pub fn load(workspace: &std::path::Path) -> Self {
        let path = workspace.join(".connect-code").join("token-calibration.json");
        std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default()
    }

    /// 보정된 토큰 추정(기존 4자/토큰 근사).
    pub fn estimate(&self, text: &str) -> u64 {
        (estimate_tokens(text) as f64 * self.ratio) as u64
    }

    /// 정확한 토큰 추정(UTF-8 문자 수 기반 + 모델별 보정).
    pub fn estimate_corrected(&self, text: &str) -> u64 {
        (estimate_tokens_corrected(text) as f64 * self.ratio) as u64
    }

    /// 저장.
    pub fn save(&self, workspace: &std::path::Path) {
        let dir = workspace.join(".connect-code");
        if let Ok(_) = std::fs::create_dir_all(&dir) {
            if let Ok(raw) = serde_json::to_string_pretty(self) {
                let _ = std::fs::write(dir.join("token-calibration.json"), raw);
            }
        }
    }
}

/// 압축 설정.
#[derive(Debug, Clone)]
pub struct CompactConfig {
    /// 토큰 예산 — 초과 시 압축.
    pub budget_tokens: u64,
    /// 도구 결과를 이 길이(자) 이하로 줄인다.
    pub max_tool_result_chars: usize,
}

impl Default for CompactConfig {
    fn default() -> Self {
        CompactConfig {
            budget_tokens: 120_000,
            max_tool_result_chars: 2_000,
        }
    }
}

/// 압축 전략 — 원본 `ContextCompactor` 의 semantic/extractive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompactStrategy {
    /// 의미 기반 요약(semantic) — LLM 호출 필요.
    Semantic,
    /// 추출 기반(extractive) — 원문에서 핵심만 추출.
    Extractive,
    /// 절단(truncate) — 단순 길이 제한.
    Truncate,
}

/// 컨텍스트 압축기.
pub struct ContextCompactor {
    pub config: CompactConfig,
    pub strategy: CompactStrategy,
}

impl ContextCompactor {
    pub fn new(config: CompactConfig) -> Self {
        ContextCompactor {
            config,
            strategy: CompactStrategy::Truncate,
        }
    }

    /// 의미 기반 요약 — 원본 `ContextCompactor` 의 semantic 압축 핵심.
    ///
    /// map-reduce 방식:
    /// 1. map: 메시지 그룹을 요약 프롬프트로 분할
    /// 2. reduce: 요약 결과를 병합
    ///
    /// 실제 LLM 호출은 `summarize_fn` 콜백으로 받는다(순수 함수로 유지).
    pub fn semantic_compact<F>(&self, messages: &[Value], summarize_fn: F) -> Vec<Value>
    where
        F: Fn(&str) -> String,
    {
        if !self.over_budget(messages) {
            return messages.to_vec();
        }

        // 마지막 도구 결과는 보존.
        let last_tool_idx = messages
            .iter()
            .rposition(|m| m["role"] == "tool")
            .unwrap_or(usize::MAX);

        // 메시지 분할: 오래된 메시지 요약, 최근 메시지 보존.
        let split = messages.len().saturating_sub(4);
        let (old, recent) = messages.split_at(split);

        // map: 오래된 메시지 요약.
        let old_text: String = old
            .iter()
            .map(|m| format!("[{}]: {}", m["role"], m["content"].as_str().unwrap_or("")))
            .collect::<Vec<_>>()
            .join("\n");

        let summary = if old_text.is_empty() {
            String::new()
        } else {
            let prompt = format!(
                "Summarize this conversation history concisely, preserving key decisions, facts, and state:\n\n{}",
                old_text
            );
            summarize_fn(&prompt)
        };

        // reduce: 요약 + 최근 메시지 병합.
        let mut result = Vec::new();
        if !summary.is_empty() {
            result.push(json!({
                "role": "system",
                "content": format!("[요약] 이전 대화 요약:\n{}", summary)
            }));
        }
        result.extend(recent.iter().cloned());
        result
    }

    /// 추출 기반 압축 — 원본 `ContextCompactor` 의 extractive 압축 핵심.
    ///
    /// 핵심 메시지만 추출(요약 아님):
    /// - user 메시지: 모두 보존
    /// - assistant 메시지: tool call 포함 메시지만 보존
    /// - tool 메시지: 마지막 tool call에 대한 결과만 보존
    pub fn extractive_compact(&self, messages: &[Value]) -> Vec<Value> {
        if !self.over_budget(messages) {
            return messages.to_vec();
        }

        // 마지막 tool call id 찾기.
        let last_tool_call_id = messages
            .iter()
            .rfind(|m| {
                if m["role"] != "assistant" {
                    return false;
                }
                let calls = m["tool_calls"].as_array();
                calls.map(|c| !c.is_empty()).unwrap_or(false)
            })
            .and_then(|m| {
                m["tool_calls"]
                    .as_array()
                    .and_then(|calls| calls.last())
                    .and_then(|call| call["id"].as_str())
            });

        let mut result = Vec::new();
        for m in messages {
            let role = m["role"].as_str().unwrap_or("");
            match role {
                "user" => {
                    result.push(m.clone());
                }
                "assistant" => {
                    // tool call 포함 메시지만 보존.
                    let has_tool_calls = m["tool_calls"]
                        .as_array()
                        .map(|c| !c.is_empty())
                        .unwrap_or(false);
                    if has_tool_calls {
                        result.push(m.clone());
                    }
                }
                "tool" => {
                    // 마지막 tool call에 대한 결과만 보존.
                    if let Some(id) = m["tool_call_id"].as_str() {
                        if last_tool_call_id == Some(id) {
                            result.push(m.clone());
                        }
                    }
                }
                _ => {
                    result.push(m.clone());
                }
            }
        }
        result
    }

    /// 대화 전체 토큰 추정.
    pub fn total_tokens(&self, messages: &[Value]) -> u64 {
        messages
            .iter()
            .map(|m| {
                let s = m.to_string();
                estimate_tokens(&s)
            })
            .sum()
    }

    /// 예산 초과 여부.
    pub fn over_budget(&self, messages: &[Value]) -> bool {
        self.total_tokens(messages) > self.config.budget_tokens
    }

    /// 오래된 도구 결과를 짧은 요약으로 압축한다.
    /// - `role == "tool"` 인 메시지의 `content` 가 `max_tool_result_chars` 를 넘으면
    ///   앞 1000자 + `…[압축: N자→M자]…` + 뒤 500자로 줄인다.
    /// - 최신(마지막) 도구 결과는 그대로 둔다(모델이 지금 쓰는 것).
    /// - user/assistant 텍스트는 건드리지 않는다.
    pub fn compact(&self, messages: &[Value]) -> Vec<Value> {
        if !self.over_budget(messages) {
            return messages.to_vec();
        }
        // 마지막 도구 결과 인덱스 — 이것만 보존.
        let last_tool_idx = messages
            .iter()
            .rposition(|m| m["role"] == "tool")
            .unwrap_or(usize::MAX);
        messages
            .iter()
            .enumerate()
            .map(|(i, m)| {
                if m["role"] == "tool" && i != last_tool_idx {
                    let content = m["content"].as_str().unwrap_or("").to_string();
                    if content.len() > self.config.max_tool_result_chars {
                        let mut out = m.clone();
                        let head: String = content.chars().take(1000).collect();
                        let tail: String = content
                            .chars()
                            .rev()
                            .take(500)
                            .collect::<Vec<_>>()
                            .into_iter()
                            .rev()
                            .collect();
                        out["content"] = Value::String(format!(
                            "{head}…[압축: {}자→{}자]…{tail}",
                            content.len(),
                            head.len() + tail.len()
                        ));
                        out
                    } else {
                        m.clone()
                    }
                } else {
                    m.clone()
                }
            })
            .collect()
    }

    /// 전략에 따라 압축 — 원본 `ContextCompactor.compact`.
    /// - Semantic: 의미 기반 요약(summarize_fn 필요)
    /// - Extractive: 핵심 메시지 추출
    /// - Truncate: 도구 결과 절단(기존 compact)
    pub fn compact_by_strategy<F>(&self, messages: &[Value], summarize_fn: F) -> Vec<Value>
    where
        F: Fn(&str) -> String,
    {
        match self.strategy {
            CompactStrategy::Semantic => self.semantic_compact(messages, summarize_fn),
            CompactStrategy::Extractive => self.extractive_compact(messages),
            CompactStrategy::Truncate => self.compact(messages),
        }
    }
}

/// 블록 압축기 — 원본 `BlockCompactor` 핵심.
///
/// 대화 메시지를 블록 단위로 분할하고 각 블록을 독립적으로 압축.
/// map-reduce 패턴: 분할 → 각 블록 압축 → 병합.
pub struct BlockCompactor {
    pub block_size: usize, // 블록당 메시지 수
    pub compactor: ContextCompactor,
}

impl BlockCompactor {
    pub fn new(block_size: usize, compactor: ContextCompactor) -> Self {
        BlockCompactor {
            block_size,
            compactor,
        }
    }

    /// 블록 단위로 분할.
    fn split_blocks(&self, messages: &[Value]) -> Vec<Vec<Value>> {
        let mut blocks = Vec::new();
        let mut current = Vec::new();
        for m in messages {
            current.push(m.clone());
            if current.len() >= self.block_size {
                blocks.push(std::mem::take(&mut current));
            }
        }
        if !current.is_empty() {
            blocks.push(current);
        }
        blocks
    }

    /// map: 각 블록을 독립적으로 압축.
    fn map_blocks<F>(&self, blocks: &[Vec<Value>], summarize_fn: F) -> Vec<Vec<Value>>
    where
        F: Fn(&str) -> String,
    {
        blocks
            .iter()
            .map(|block| self.compactor.compact_by_strategy(block, &summarize_fn))
            .collect()
    }

    /// reduce: 압축된 블록을 병합.
    fn reduce_blocks(&self, blocks: &[Vec<Value>]) -> Vec<Value> {
        let mut result = Vec::new();
        for block in blocks {
            result.extend(block.iter().cloned());
        }
        result
    }

    /// 블록 압축 — map-reduce 패턴.
    /// 1. 분할: 메시지를 블록으로 분할
    /// 2. map: 각 블록을 독립적으로 압축
    /// 3. reduce: 압축된 블록을 병합
    pub fn compact<F>(&self, messages: &[Value], summarize_fn: F) -> Vec<Value>
    where
        F: Fn(&str) -> String,
    {
        if !self.compactor.over_budget(messages) {
            return messages.to_vec();
        }
        let blocks = self.split_blocks(messages);
        let compressed_blocks = self.map_blocks(&blocks, summarize_fn);
        self.reduce_blocks(&compressed_blocks)
    }
}

/// 전송 전 사전 검사 — 원본 `ContextPreflight`/`KnownWindowBounds` 핵심.
///
/// 요청을 보내기 **전**에 토큰 예산을 검사한다:
/// - `over_budget` — 예산 초과 여부.
/// - `headroom` — 남은 여유(0이면 초과).
/// - `verdict` — `Ok`(전송 가능) / `Compact`(압축 후 재검사) / `Reject`(창 초과, 압축 불가).
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub enum PreflightVerdict {
    /// 전송 가능.
    Ok,
    /// 압축 후 재검사 필요.
    Compact,
    /// 창 크기 초과 — 압축으로도 안 됨.
    Reject,
}

/// 사전 검사 결과 — 원본 `ContextPreflight`.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct PreflightResult {
    pub total_tokens: u64,
    pub budget_tokens: u64,
    /// 남은 여유(초과면 0).
    pub headroom: u64,
    pub verdict: PreflightVerdict,
}

/// 송신 전 컨텍스트 게이트 결과 — 원본 `ContextPreflight` 의 한 바퀴 결과.
#[derive(Debug, Clone, serde::Serialize)]
pub struct PreflightGate {
    pub verdict: &'static str,
    pub window: u32,
    pub window_source: &'static str,
    pub total_tokens: u64,
    pub max_output: Option<u32>,
    pub compacted: bool,
    pub note: String,
}

/// 송신 전 컨텍스트 게이트 — 원본 `ContextPreflight.ts` 의 단일 진입점 (Phase 4-1).
///
/// 창 학습(p11) → 아는 창 조회(p17) → 송신 전 예산 판정(p9) → 안전 압축(p18 + 품질 게이트)
/// 를 한 곳에서 돌린다. `history` 를 압축하면 제자리에서 교체한다.
#[allow(clippy::too_many_arguments)]
pub fn preflight_gate(
    compactor: &ContextCompactor,
    history: &mut Vec<Value>,
    registry: &mut crate::p11_runtime::ContextWindowRegistry,
    key: &crate::p11_runtime::WindowKey,
    now_ms: u64,
    default_window: u32,
    configured_max_tokens: u32,
) -> PreflightGate {
    use crate::p18_compact::{can_compact_safely, find_safe_retain_boundary, CompactMessage};
    use crate::p9_runtime::{pre_send_verdict, PreSendInput, PreSendVerdict};
    use crate::p17_recovery::lookup_known_window_bounds;

    let bounds = lookup_known_window_bounds(registry, key, now_ms, None, false);
    let resolved = crate::p9_runtime::resolve_window(default_window, bounds.learned_max_tokens, None);
    let total = compactor.total_tokens(history);
    // 원본 `ContextBudgetPlanner`: safetyReserve = max(256, 0.10W).
    let safety_reserve = 256u32.max((resolved.tokens as f64 * 0.10) as u32);
    let mut compacted = false;
    let mut note = String::new();

    let verdict = pre_send_verdict(&PreSendInput {
        window_tokens: resolved.tokens,
        window_known: resolved.source != "default",
        prompt_lower: total as u32,
        prompt_upper: total as u32,
        safety_reserve,
        configured_max_tokens,
        min_answer_tokens: crate::p9_runtime::MIN_ANSWER_TOKENS,
        optional_injects_remaining: false,
        compaction_attempted: false,
    });

    // 압축이 필요하면: tool-pair-safe 경계(p18) 안에서만 잘라내고, 품질 게이트를 통과해야 받아들인다.
    let verdict = if matches!(verdict, PreSendVerdict::Compact { .. }) {
        let msgs: Vec<CompactMessage> = history.iter().map(to_compact_message).collect();
        let retain = find_safe_retain_boundary(&msgs, 8);
        if can_compact_safely(&msgs, retain) {
            let kept: Vec<Value> = history.split_off(history.len().saturating_sub(retain));
            let dropped: Vec<Value> = std::mem::take(history);
            let summary = extractive_summary(&dropped);
            let gate = crate::compact_quality::SummaryQualityGate::default();
            let original_text: String = dropped
                .iter()
                .map(|m| m["content"].as_str().unwrap_or(""))
                .collect::<Vec<_>>()
                .join("\n");
            match gate.check(&original_text, &summary) {
                crate::compact_quality::QualityVerdict::Pass => {
                    *history = kept;
                    history.insert(0, summary_message(&summary));
                    compacted = true;
                    note = format!("{}건 압축 (보류 {}건)", dropped.len(), retain);
                }
                crate::compact_quality::QualityVerdict::Reject(why) => {
                    *history = dropped;
                    history.extend(kept);
                    note = format!("압축 보류 — {why}");
                }
            }
        } else {
            note = "압축 보류 — tool pair 경계가 안전하지 않음".to_string();
        }
        // 압축 후 재판정 (2차 압축 시도는 하지 않는다).
        let total2 = compactor.total_tokens(history);
        pre_send_verdict(&PreSendInput {
            window_tokens: resolved.tokens,
            window_known: resolved.source != "default",
            prompt_lower: total2 as u32,
            prompt_upper: total2 as u32,
            safety_reserve,
            configured_max_tokens,
            min_answer_tokens: crate::p9_runtime::MIN_ANSWER_TOKENS,
            optional_injects_remaining: false,
            compaction_attempted: true,
        })
    } else {
        verdict
    };

    let (name, max_output) = match &verdict {
        PreSendVerdict::Send { max_tokens, .. } => ("send", *max_tokens),
        PreSendVerdict::TrimInjects => ("trim-injects", None),
        PreSendVerdict::Compact { .. } => ("compact", None),
        PreSendVerdict::Block { .. } => ("block", None),
    };
    PreflightGate {
        verdict: name,
        window: resolved.tokens,
        window_source: resolved.source,
        total_tokens: compactor.total_tokens(history),
        max_output,
        compacted,
        note,
    }
}

fn to_compact_message(m: &Value) -> crate::p18_compact::CompactMessage {
    crate::p18_compact::CompactMessage {
        role: m["role"].as_str().unwrap_or("user").to_string(),
        content: m["content"].as_str().unwrap_or("").to_string(),
        tool_call_ids: m["tool_calls"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|c| c["id"].as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default(),
        tool_call_id: m["tool_call_id"].as_str().map(String::from),
    }
}

/// 압축된 구간을 한 덩어리 요약으로 줄인다 — 원본 `extractive_compact` 의 추출 방식.
///
/// 요약 예산을 **원본 길이의 12%** 로 잡는다 — `SummaryQualityGate` 의 커버리지 하한(0.1)을
/// 정식으로 통과하게 하기 위해서다. 게이트 기준을 낮춰서 통과시키는 것은 압축 품질을
/// 약화시키는 것이므로 쓰지 않는다.
/// shortcut: 4자/토큰 근사(`estimate_tokens`) 기준으로 산정한 비율 — 실제 토큰화로 압축을
/// 재설계할 때 이 비율을 다시 계산해야 한다.
fn extractive_summary(messages: &[Value]) -> String {
    let total: usize = messages
        .iter()
        .map(|m| m["content"].as_str().unwrap_or("").len())
        .sum();
    let budget = ((total as f64 * 0.12) as usize).max(400);
    let per = (budget / messages.len().max(1)).max(80);
    let mut out = String::new();
    for m in messages {
        let role = m["role"].as_str().unwrap_or("?");
        let text = m["content"].as_str().unwrap_or("");
        let head: String = text.chars().take(per).collect();
        out.push_str(&format!("{role}: {head}\n"));
    }
    format!(
        "{}이전 대화 {}건 압축 — 각 메시지의 앞부분 추출(원본 {}자의 12%).\n{}",
        crate::p9_runtime::ANCHOR_PREFIX,
        messages.len(),
        total,
        out
    )
}

fn summary_message(summary: &str) -> Value {
    serde_json::json!({ "role": "user", "content": summary })
}

impl ContextCompactor {
    /// 전송 전 예산 검사 — 원본 `ContextPreflight`.
    ///
    /// - 예산 이내 → `Ok`.
    /// - 예산 초과, `window`(창) 이내 → `Compact`(압축 후 재검사).
    /// - `window` 초과 → `Reject`(압축 불가).
    /// `window` 가 `None` 이면 `Reject` 분기가 없다.
    pub fn preflight(&self, messages: &[Value], window: Option<u64>) -> PreflightResult {
        let total = self.total_tokens(messages);
        let budget = self.config.budget_tokens;
        let headroom = budget.saturating_sub(total);
        let verdict = if total <= budget {
            PreflightVerdict::Ok
        } else if window.map(|w| total <= w).unwrap_or(true) {
            PreflightVerdict::Compact
        } else {
            PreflightVerdict::Reject
        };
        PreflightResult {
            total_tokens: total,
            budget_tokens: budget,
            headroom,
            verdict,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn big_history(turns: usize) -> Vec<Value> {
        let mut v = vec![json!({ "role": "user", "content": "시작 요청" })];
        for i in 0..turns {
            // 원본 대화 순서: assistant(tool_calls) → tool 결과. 반대면 orphan tool_result 다.
            v.push(json!({
                "role": "assistant",
                "content": format!("{i}: {}", "y".repeat(4000)),
                "tool_calls": [{ "id": format!("t{i}"), "name": "bash", "input": {} }]
            }));
            v.push(json!({ "role": "tool", "tool_call_id": format!("t{i}"), "content": format!("{i}: {}", "x".repeat(8000)) }));
        }
        v
    }

    fn key() -> crate::p11_runtime::WindowKey {
        crate::p11_runtime::WindowKey {
            profile_id: "p".into(),
            engine: "openai-compat".into(),
            effective_model: "m".into(),
            provider_config_digest: crate::p11_runtime::provider_config_digest("openai-compat", "https://x", "m"),
        }
    }

    #[test]
    fn gate_sends_when_window_is_ample() {
        let c = ContextCompactor::new(CompactConfig::default());
        let mut reg = crate::p11_runtime::ContextWindowRegistry::new();
        let mut h = big_history(2);
        let g = preflight_gate(&c, &mut h, &mut reg, &key(), 1, DEFAULT_WINDOW_TOKENS, 8192);
        assert_eq!(g.verdict, "send");
        assert_eq!(g.window_source, "default");
        assert!(!g.compacted);
    }

    #[test]
    fn gate_compacts_when_learned_window_is_tight() {
        let c = ContextCompactor::new(CompactConfig::default());
        let mut reg = crate::p11_runtime::ContextWindowRegistry::new();
        // 학습 창 1500 — history(약 3000토큰) 가 창을 넘긴다.
        assert!(reg.observe(&key(), 1500, 10));
        let mut h = big_history(40);
        let before = h.len();
        let g = preflight_gate(&c, &mut h, &mut reg, &key(), 20, DEFAULT_WINDOW_TOKENS, 8192);
        assert_eq!(g.window_source, "learned", "학습 창이 기본 창을 이긴다");
        assert_eq!(g.window, 1500);
        assert!(g.compacted, "창 초과에서 압축이 실행돼야 한다 (노트: {})", g.note);
        assert!(h.len() < before, "압축으로 메시지 수가 줄어야 한다");
    }

    #[test]
    fn gate_blocks_when_no_answer_room_even_after_compaction() {
        let c = ContextCompactor::new(CompactConfig::default());
        let mut reg = crate::p11_runtime::ContextWindowRegistry::new();
        assert!(reg.observe(&key(), 1200, 10));
        // 압축 후에도 user/assistant 텍스트가 창을 통째로 채운다 (도구 결과만 압축 대상).
        let mut h = vec![json!({ "role": "user", "content": "z".repeat(60_000) })];
        for i in 0..30 {
            h.push(json!({ "role": "user", "content": format!("{i}: {}", "z".repeat(20_000)) }));
        }
        let g = preflight_gate(&c, &mut h, &mut reg, &key(), 30, DEFAULT_WINDOW_TOKENS, 8192);
        assert_eq!(g.verdict, "block", "답할 자리가 없으면 차단");
    }

    #[test]
    fn gate_keeps_tool_pair_safe_boundary() {
        let c = ContextCompactor::new(CompactConfig::default());
        let mut reg = crate::p11_runtime::ContextWindowRegistry::new();
        assert!(reg.observe(&key(), 1500, 10));
        let mut h = big_history(40);
        let g = preflight_gate(&c, &mut h, &mut reg, &key(), 40, DEFAULT_WINDOW_TOKENS, 8192);
        // 압축 후에도 tool 메시지는 자기 assistant(tool_calls) 짝 안에서만 잘렸어야 한다.
        for (i, m) in h.iter().enumerate().skip(1) {
            if m["role"] == "tool" {
                let id = m["tool_call_id"].as_str().unwrap();
                let owner = h[..i].iter().rev().find(|x| {
                    x["tool_calls"]
                        .as_array()
                        .map(|a| a.iter().any(|c| c["id"] == id))
                        .unwrap_or(false)
                });
                assert!(owner.is_some(), "도구 결과 {id} 의 짝이 잘리면 안 된다");
            }
        }
        assert!(g.compacted);
    }

    #[test]
    fn estimate_tokens_proportional() {
        assert_eq!(estimate_tokens(""), 0);
        let big = "a".repeat(4000);
        assert!(estimate_tokens(&big) >= 1000);
    }

    #[test]
    fn estimate_tokens_corrected_ascii() {
        // ASCII: 4자/토큰
        let text = "Hello, world! This is a test.";
        let est = estimate_tokens_corrected(text);
        // 28 chars / 4 = 7 tokens
        assert_eq!(est, 7);
    }

    #[test]
    fn estimate_tokens_corrected_cjk() {
        // CJK: 1.5자/토큰
        let text = "안녕하세요 세계";
        let est = estimate_tokens_corrected(text);
        // 7 Hangul chars * 2 / 3 = 4 tokens (integer division)
        assert_eq!(est, 4);
    }

    #[test]
    fn estimate_tokens_corrected_mixed() {
        // Mixed ASCII and CJK
        let text = "Hello 안녕하세요";
        let est = estimate_tokens_corrected(text);
        // ASCII: 6 chars / 4 = 1 token
        // CJK: 5 chars * 2 / 3 = 3 tokens
        // Total: 4 tokens
        assert_eq!(est, 4);
    }

    #[test]
    fn estimate_tokens_corrected_vs_simple() {
        // ASCII text: corrected should be similar to simple estimate
        let text = "Hello world this is a test of the token estimation";
        let simple = estimate_tokens(text);
        let corrected = estimate_tokens_corrected(text);
        // Both should be close for ASCII text
        let diff = if simple > corrected { simple - corrected } else { corrected - simple };
        assert!(diff <= 2);
    }

    #[test]
    fn token_calibration_estimate_corrected() {
        let cal = TokenCalibration { ratio: 0.9, ..Default::default() };
        let text = "Hello world";
        let est = cal.estimate_corrected(text);
        // 11 chars / 4 = 2 tokens * 0.9 = 1.8 → 1
        assert_eq!(est, 1);
    }

    #[test]
    fn under_budget_no_change() {
        let c = ContextCompactor::new(CompactConfig {
            budget_tokens: 1_000_000,
            ..Default::default()
        });
        let msgs = vec![json!({ "role": "user", "content": "hi" })];
        assert!(!c.over_budget(&msgs));
        assert_eq!(c.compact(&msgs), msgs);
    }

    #[test]
    fn over_budget_compacts_old_tool() {
        let c = ContextCompactor::new(CompactConfig {
            budget_tokens: 10, // 매우 작게 — 항상 초과.
            max_tool_result_chars: 100,
        });
        let big = "x".repeat(500);
        let msgs = vec![
            json!({ "role": "tool", "tool_call_id": "1", "content": big }),
            json!({ "role": "tool", "tool_call_id": "2", "content": big }),
        ];
        assert!(c.over_budget(&msgs));
        let out = c.compact(&msgs);
        // 첫 도구 결과는 압축, 마지막은 보존.
        assert!(out[0]["content"].as_str().unwrap().contains("압축"));
        assert_eq!(out[1]["content"].as_str().unwrap(), big);
    }

    #[test]
    fn compact_preserves_user_assistant() {
        let c = ContextCompactor::new(CompactConfig {
            budget_tokens: 10,
            max_tool_result_chars: 100,
        });
        let big = "y".repeat(500);
        let msgs = vec![
            json!({ "role": "user", "content": big }),
            json!({ "role": "assistant", "content": big }),
        ];
        let out = c.compact(&msgs);
        // user/assistant 는 압축하지 않는다.
        assert_eq!(out[0]["content"].as_str().unwrap(), big);
        assert_eq!(out[1]["content"].as_str().unwrap(), big);
    }

    #[test]
    fn token_calibration_default_and_estimate() {
        let cal = TokenCalibration::default();
        assert_eq!(cal.ratio, 1.0);
        // ratio 1.0 — 추정과 동일.
        let text = "a".repeat(4000);
        assert_eq!(cal.estimate(&text), estimate_tokens(&text));
        // ratio 0.5 — 절반.
        let half = TokenCalibration { ratio: 0.5, ..Default::default() };
        assert_eq!(half.estimate(&text), estimate_tokens(&text) / 2);
    }

    #[test]
    fn token_calibration_load_save_roundtrip() {
        let dir = std::env::temp_dir().join(format!("connect-calib-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let cal = TokenCalibration { ratio: 0.87, samples: 5, key_digest: "abc".into() };
        cal.save(&dir);
        let loaded = TokenCalibration::load(&dir);
        assert!((loaded.ratio - 0.87).abs() < 1e-9);
        assert_eq!(loaded.samples, 5);
        assert_eq!(loaded.key_digest, "abc");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn token_calibration_load_absent_is_default() {
        let dir = std::env::temp_dir().join(format!("connect-calib2-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let cal = TokenCalibration::load(&dir);
        assert_eq!(cal.ratio, 1.0);
        assert_eq!(cal.samples, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn semantic_compact_over_budget() {
        let c = ContextCompactor {
            config: CompactConfig {
                budget_tokens: 10,
                max_tool_result_chars: 100,
            },
            strategy: CompactStrategy::Semantic,
        };
        let msgs = vec![
            json!({ "role": "user", "content": "a".repeat(100) }),
            json!({ "role": "assistant", "content": "b".repeat(100) }),
            json!({ "role": "user", "content": "c".repeat(100) }),
            json!({ "role": "assistant", "content": "d".repeat(100) }),
            json!({ "role": "user", "content": "e".repeat(100) }),
        ];
        let out = c.semantic_compact(&msgs, |_prompt| "요약된 내용".to_string());
        // 요약 메시지 + 최근 4개 메시지.
        assert_eq!(out.len(), 5);
        assert_eq!(out[0]["role"], "system");
        assert!(out[0]["content"].as_str().unwrap().contains("요약된 내용"));
    }

    #[test]
    fn semantic_compact_under_budget() {
        let c = ContextCompactor {
            config: CompactConfig {
                budget_tokens: 1_000_000,
                max_tool_result_chars: 100,
            },
            strategy: CompactStrategy::Semantic,
        };
        let msgs = vec![json!({ "role": "user", "content": "hi" })];
        let out = c.semantic_compact(&msgs, |_prompt| "요약".to_string());
        assert_eq!(out, msgs);
    }

    #[test]
    fn extractive_compact_keeps_user_and_tool_calls() {
        let c = ContextCompactor {
            config: CompactConfig {
                budget_tokens: 10,
                max_tool_result_chars: 100,
            },
            strategy: CompactStrategy::Extractive,
        };
        let msgs = vec![
            json!({ "role": "user", "content": "hi" }),
            json!({ "role": "assistant", "content": "let me check", "tool_calls": [{"id": "t1", "name": "read_file"}] }),
            json!({ "role": "tool", "tool_call_id": "t1", "content": "file content" }),
            json!({ "role": "assistant", "content": "here's the answer" }),
        ];
        let out = c.extractive_compact(&msgs);
        // user + tool call assistant + tool result (last) — no final assistant text.
        assert_eq!(out.len(), 3);
        assert_eq!(out[0]["role"], "user");
        assert_eq!(out[1]["role"], "assistant");
        assert_eq!(out[2]["role"], "tool");
    }

    #[test]
    fn compact_by_strategy_dispatches() {
        let truncate_c = ContextCompactor {
            config: CompactConfig {
                budget_tokens: 10,
                max_tool_result_chars: 100,
            },
            strategy: CompactStrategy::Truncate,
        };
        // Two tool messages: first gets compacted, last preserved.
        let msgs = vec![
            json!({ "role": "tool", "tool_call_id": "t1", "content": "x".repeat(500) }),
            json!({ "role": "tool", "tool_call_id": "t2", "content": "y".repeat(500) }),
        ];
        let out = truncate_c.compact_by_strategy(&msgs, |_p| "요약".to_string());
        assert!(out[0]["content"].as_str().unwrap().contains("압축"));
        assert!(!out[1]["content"].as_str().unwrap().contains("압축"));
    }

    #[test]
    fn block_compactor_map_reduce() {
        let compactor = ContextCompactor {
            config: CompactConfig {
                budget_tokens: 10,
                max_tool_result_chars: 100,
            },
            strategy: CompactStrategy::Truncate,
        };
        let bc = BlockCompactor::new(2, compactor);
        let msgs = vec![
            json!({ "role": "tool", "content": "x".repeat(500) }),
            json!({ "role": "tool", "content": "y".repeat(500) }),
            json!({ "role": "tool", "content": "z".repeat(500) }),
            json!({ "role": "tool", "content": "w".repeat(500) }),
        ];
        let out = bc.compact(&msgs, |_p| "요약".to_string());
        // 2 blocks of 2, each compacted.
        assert_eq!(out.len(), 4);
    }

    #[test]
    fn estimate_tokens_corrected_japanese() {
        // Japanese: Hiragana + Katakana
        let text = "こんにちは世界";
        let est = estimate_tokens_corrected(text);
        // 7 Hiragana chars * 2 / 3 = 4 tokens
        assert_eq!(est, 4);
    }

    #[test]
    fn estimate_tokens_corrected_chinese() {
        // Chinese: CJK Unified Ideographs
        let text = "你好世界";
        let est = estimate_tokens_corrected(text);
        // 4 CJK chars * 2 / 3 = 2 tokens
        assert_eq!(est, 2);
    }

    #[test]
    fn preflight_verdicts() {
        let c = ContextCompactor::new(CompactConfig {
            budget_tokens: 100,
            ..Default::default()
        });
        // 예산 이내 — Ok.
        let small = vec![json!({ "role": "user", "content": "hi" })];
        let r = c.preflight(&small, Some(200));
        assert_eq!(r.verdict, PreflightVerdict::Ok);
        assert!(r.headroom > 0);
        // 예산 초과, 창 이내 — Compact.
        let mid: String = "a".repeat(800); // 200 토큰.
        let mid_msgs = vec![json!({ "role": "user", "content": mid })];
        let r2 = c.preflight(&mid_msgs, Some(500));
        assert_eq!(r2.verdict, PreflightVerdict::Compact);
        assert_eq!(r2.headroom, 0);
        // 창 초과 — Reject.
        let r3 = c.preflight(&mid_msgs, Some(150));
        assert_eq!(r3.verdict, PreflightVerdict::Reject);
        // window None — Reject 분기 없음(Compact).
        let r4 = c.preflight(&mid_msgs, None);
        assert_eq!(r4.verdict, PreflightVerdict::Compact);
    }
}
