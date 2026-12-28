//! 컨텍스트 압축 — 원본 `src/engine/runtime` 의 `ContextPreflight`/`ContextCompactor` 핵심.
//!
//! 토큰 예산을 넘으면 오래된 도구 결과를 짧은 요약으로 압축한다.
//! 토큰 카운트는 추정(4자/토큰) — 원본의 `TokenCalibration` 과 같은 근사.

use serde_json::{json, Value};

/// 창 크기 기본값 — 학습·서버 값이 없을 때의 기준 (원본 기본 창과 같은 규모).
pub const DEFAULT_WINDOW_TOKENS: u32 = 128_000;

/// 토큰 추정 — 문자/숫자/구두점/비ASCII 가중치 근사.
/// - 영문/공백: 4자/토큰
/// - 숫자/구두점(CSV·JSON): 2자/토큰 (숫자열과 구분자는 LLM BPE에서 1~2자당 1토큰)
/// - 비ASCII(한글·CJK 등): 1자/토큰 근사
pub fn estimate_tokens(text: &str) -> u64 {
    if text.is_empty() {
        return 0;
    }
    let mut ascii_plain = 0u64;
    let mut dense_ascii = 0u64;
    let mut non_ascii = 0u64;
    // plan/03 §3.4: 순수 ASCII(영문 코드/JSON 대다수)는 UTF-8 char 디코딩 없이 바이트 루프로 고속 추정.
    if text.is_ascii() {
        let mut any_non_ws = false;
        for &b in text.as_bytes() {
            if b.is_ascii_alphabetic() || matches!(b, b' ' | b'\t' | b'\n' | b'\r') {
                if !matches!(b, b' ' | b'\t' | b'\n' | b'\r') {
                    any_non_ws = true;
                }
                ascii_plain += 1;
            } else if b.is_ascii_digit() || b.is_ascii_punctuation() {
                any_non_ws = true;
                dense_ascii += 1;
            } else {
                any_non_ws = true;
                non_ascii += 1;
            }
        }
        let est = (ascii_plain / 4) + ((dense_ascii + 1) / 2) + non_ascii;
        return est.max(if any_non_ws { 1 } else { 0 });
    }
    for ch in text.chars() {
        if ch.is_ascii_alphabetic() || ch == ' ' || ch == '\t' || ch == '\n' || ch == '\r' {
            ascii_plain += 1;
        } else if ch.is_ascii_digit() || ch.is_ascii_punctuation() {
            dense_ascii += 1;
        } else {
            non_ascii += 1;
        }
    }
    let est = (ascii_plain / 4) + ((dense_ascii + 1) / 2) + non_ascii;
    est.max(if text.trim().is_empty() { 0 } else { 1 })
}

/// 도구 정의 스키마 토큰 추정.
pub fn estimate_tools_tokens(tools: &[Value]) -> u64 {
    tools.iter().map(|t| count_value_tokens(t) + 4).sum()
}

/// 이미지·문서 블록의 고정 토큰 추정(plan2 P2-17).
pub(crate) const IMAGE_BLOCK_TOKENS: u64 = 2_000;

/// qwen-code 비교조사(2026-12-05, plan/03 §3.4) — `estimate_tokens(&v.to_string())`는 메시지
/// 하나를 추정할 때마다 전체를 JSON 문자열로 완전히 재직렬화(힙 할당)했다. 한 턴에 6회 이상
/// (`total_tokens`/`estimate_tools_tokens` 호출 다수) 불리고, 압축 Stage 3(`shrink_oversized_entries`)
/// 처럼 루프 안에서 불리면 대화가 길어질수록 `O(M²)`로 급증한다. `Value` 트리를 직접 훑어
/// 문자열 리프에만 `estimate_tokens`를 적용하고, 구조(따옴표·콜론·쉼표·중괄호)는 상수로
/// 근사한다 — 전체를 문자열로 만드는 힙 할당이 전혀 없다. 정확한 토큰 수가 아니라 추정값
/// 이므로(원래도 4자/토큰 근사였다) 자잘한 차이는 budget 임계값 판단에 영향을 주지 않는다.
/// 이미지 블록, 또는 Base64 로 실린 문서 블록 — 텍스트 출처의 `document` 는 글자 수대로 센다.
fn is_media_block(map: &serde_json::Map<String, Value>) -> bool {
    match map.get("type").and_then(Value::as_str) {
        Some("image" | "image_url" | "input_image") => true,
        Some("document") => map.get("source").and_then(|s| s["type"].as_str()) == Some("base64"),
        _ => false,
    }
}

pub fn count_value_tokens(v: &Value) -> u64 {
    match v {
        Value::Null => 1,
        Value::Bool(_) => 1,
        Value::Number(_) => 2,
        Value::String(s) if s.starts_with("data:image/") && s.contains(";base64,") => IMAGE_BLOCK_TOKENS,
        // plan_skydive P0: 살아 있는 스크린샷 표지는 요청에서 이미지 한 장이 된다.
        Value::String(s) => {
            estimate_tokens(s) + 1 + crate::desktop::image_store::live_tokens(s, IMAGE_BLOCK_TOKENS)
        }
        Value::Array(arr) => 1 + arr.iter().map(count_value_tokens).sum::<u64>(),
        // plan2 P2-17: Base64 이미지·문서 블록은 문자열 길이로 세면 1MB 가 25만 토큰이 되어 한 턴 만에
        // 압축이 걸린다. 비전 입력은 실제로 수천 토큰이므로 고정값으로 센다.
        Value::Object(map) if is_media_block(map) => IMAGE_BLOCK_TOKENS,
        Value::Object(map) => {
            1 + map
                .iter()
                .map(|(k, val)| estimate_tokens(k) + 1 + count_value_tokens(val))
                .sum::<u64>()
        }
    }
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
    /// plan/05 §3.3: 마지막으로 디스크에 기록한 비율(불필요한 매 턴 디스크 쓰기 억제용).
    #[serde(skip)]
    last_saved_ratio: Option<f64>,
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
            last_saved_ratio: None,
        }
    }
}

impl TokenCalibration {
    /// `.connect-code/token-calibration.json` 에서 로드(없으면 기본 1.0).
    pub fn load(workspace: &std::path::Path) -> Self {
        let path = crate::storage::root(&workspace).join("token-calibration.json");
        let mut cal: Self = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
        cal.last_saved_ratio = Some(cal.ratio);
        cal
    }

    /// 보정된 토큰 추정(기존 4자/토큰 근사).
    pub fn estimate(&self, text: &str) -> u64 {
        (estimate_tokens(text) as f64 * self.ratio) as u64
    }

    /// 정확한 토큰 추정(UTF-8 문자 수 기반 + 모델별 보정).
    pub fn estimate_corrected(&self, text: &str) -> u64 {
        (estimate_tokens_corrected(text) as f64 * self.ratio) as u64
    }

    /// 실측 입력 토큰을 반영해 모델별 토큰 비율을 갱신한다(EMA).
    pub fn observe(&mut self, estimated_tokens: u64, actual_input_tokens: u64, key_digest: &str) {
        if !key_digest.is_empty() && !self.key_digest.is_empty() && self.key_digest != key_digest {
            self.ratio = 1.0;
            self.samples = 0;
        }
        if !key_digest.is_empty() {
            self.key_digest = key_digest.to_string();
        }
        if estimated_tokens < 64 || actual_input_tokens < 64 {
            return;
        }
        let sample_ratio = (actual_input_tokens as f64 / estimated_tokens as f64).clamp(0.5, 6.0);
        let alpha = if self.samples == 0 {
            1.0
        } else if self.samples < 4 {
            0.5
        } else {
            0.25
        };
        self.ratio = (self.ratio * (1.0 - alpha) + sample_ratio * alpha).clamp(0.5, 6.0);
        self.samples = self.samples.saturating_add(1);
    }

    /// 저장.
    pub fn save(&self, workspace: &std::path::Path) {
        // X-05: 쓰다 끊겨 보정 파일이 잘리지 않게 임시 파일을 거쳐 바꿔 끼운다.
        let dir = crate::storage::root(&workspace);
        let _ = crate::storage::save_json_atomic(&dir.join("token-calibration.json"), self);
    }

    /// plan/05 §3.3: 직전 저장 대비 비율 변화가 `min_delta` 이상일 때만 디스크에 기록한다.
    pub fn save_if_shifted(&mut self, workspace: &std::path::Path, min_delta: f64) -> bool {
        if self.samples == 0 {
            return false;
        }
        let shifted = match self.last_saved_ratio {
            Some(prev) => (self.ratio - prev).abs() >= min_delta,
            None => true,
        };
        if !shifted {
            return false;
        }
        self.save(workspace);
        self.last_saved_ratio = Some(self.ratio);
        true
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
    /// 압축 요약 블록 최대 토큰 수 (`contextWindow.compaction.summaryMaxTokens`).
    pub summary_max_tokens: u64,
}

impl ContextCompactor {
    pub fn new(config: CompactConfig) -> Self {
        ContextCompactor {
            config,
            strategy: CompactStrategy::Truncate,
            summary_max_tokens: 20_000,
        }
    }

    /// 요약 최대 토큰 수를 설정한다 (`contextWindow.compaction.summaryMaxTokens`).
    pub fn with_summary_max_tokens(mut self, summary_max_tokens: u64) -> Self {
        self.summary_max_tokens = summary_max_tokens.clamp(500, 100_000);
        self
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
            let max_chars = (self.summary_max_tokens as usize).saturating_mul(4);
            let capped: String = if summary.chars().count() > max_chars {
                summary.chars().take(max_chars).collect()
            } else {
                summary
            };
            result.push(json!({
                "role": "system",
                "content": format!("[요약] 이전 대화 요약:\n{}", capped)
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

    /// 대화 전체 토큰 추정(메시지 + 인자 JSON).
    pub fn total_tokens(&self, messages: &[Value]) -> u64 {
        messages.iter().map(|m| count_value_tokens(m) + 4).sum()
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
                    let char_count = content.chars().count();
                    let cap = self.config.max_tool_result_chars;
                    if char_count > cap {
                        let head_n = 1000.min((cap * 2 / 3).max(1));
                        let tail_n = 500.min((cap / 3).max(1));
                        let head: String = content.chars().take(head_n).collect();
                        let tail: String = content
                            .chars()
                            .rev()
                            .take(tail_n)
                            .collect::<Vec<_>>()
                            .into_iter()
                            .rev()
                            .collect();
                        let shrunk = format!(
                            "{head}…[압축: {}자→{}자]…{tail}",
                            char_count,
                            head.chars().count() + tail.chars().count()
                        );
                        if shrunk.chars().count() < char_count {
                            let mut out = m.clone();
                            out["content"] = Value::String(shrunk);
                            out
                        } else {
                            m.clone()
                        }
                    } else {
                        m.clone()
                    }
                } else {
                    m.clone()
                }
            })
            .collect()
    }

    /// plan/03 §3.5(2026-12-05) 히스테리시스: `compact()`는 과대 도구 결과를 **전부** 고정
    /// head/tail(1000+500자)로 깎는다 — `budget_tokens`는 "깎을지 말지"만 정하고 깎는 양에는
    /// 영향을 주지 않는다. 그래서 트리거 임계치(78%)만 넘겼다가 바로 그 임계치 아래로 떨어지면,
    /// 다음 턴에 메시지가 조금만 늘어도 또 넘겨 다음 도구 결과를 깎는 식으로 매 턴
    /// `history[..sys_count]` 뒤쪽이 계속 변이해 KV-캐시 프리픽스가 깨진다.
    ///
    /// 이 함수는 오래된 `tool` 결과부터 순서대로 하나씩 깎으면서 총 토큰이 `low_watermark_tokens`
    /// (`target_ratio`, trigger_ratio 보다 낮다) 밑으로 떨어지는 즉시 멈춘다 — 그래야 압축 직후
    /// 여러 턴 동안 다시 압축이 걸리지 않을 여유가 생긴다. 마지막 도구 결과는 `compact()`와
    /// 동일하게 항상 보존한다.
    fn shrink_oldest_tool_results_to_watermark(
        &self,
        messages: &[Value],
        low_watermark_tokens: u64,
    ) -> (Vec<Value>, bool) {
        let tool_indices: Vec<usize> = messages
            .iter()
            .enumerate()
            .filter_map(|(i, m)| (m["role"] == "tool").then_some(i))
            .collect();
        let last_tool_idx = tool_indices.last().copied().unwrap_or(usize::MAX);
        // plan/03 §3.5: 최근 4개 도구 결과는 1차 패스에서 우선 보호하고, 그래도 워터마크를
        // 넘기면 2차 패스에서 마지막 1개만 남기고 추가 축소한다. 이미 게이트로 축소된 아티팩트
        // 스텁(`<persisted-output>` / `artifactId`)은 중복 훼손하지 않는다.
        let keep_recent_start = if tool_indices.len() > 4 {
            tool_indices[tool_indices.len() - 4]
        } else {
            0
        };
        let is_artifact_stub = |content: &str| {
            content.contains("<persisted-output>") || content.contains("\"artifactId\"")
        };
        let mut out = messages.to_vec();
        let mut total: u64 = out.iter().map(|m| count_value_tokens(m) + 4).sum();
        let mut changed = false;

        for pass in 0..2 {
            if total <= low_watermark_tokens {
                break;
            }
            for (i, m) in out.iter_mut().enumerate() {
                if total <= low_watermark_tokens {
                    break;
                }
                if i == last_tool_idx || m["role"] != "tool" {
                    continue;
                }
                if pass == 0 && i >= keep_recent_start && tool_indices.len() > 4 {
                    continue;
                }
                let content = m["content"].as_str().unwrap_or("").to_string();
                let char_count = content.chars().count();
                let cap = self.config.max_tool_result_chars;
                if char_count <= cap || is_artifact_stub(&content) {
                    continue;
                }
                let before_tok = count_value_tokens(m) + 4;
                let head_n = 1000.min((cap * 2 / 3).max(1));
                let tail_n = 500.min((cap / 3).max(1));
                let head: String = content.chars().take(head_n).collect();
                let tail: String = content
                    .chars()
                    .rev()
                    .take(tail_n)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect();
                let shrunk = format!(
                    "{head}…[압축: {}자→{}자]…{tail}",
                    char_count,
                    head.chars().count() + tail.chars().count()
                );
                if shrunk.chars().count() >= char_count {
                    continue;
                }
                m["content"] = Value::String(shrunk);
                let after_tok = count_value_tokens(m) + 4;
                total = total.saturating_sub(before_tok).saturating_add(after_tok);
                changed = true;
            }
        }
        (out, changed)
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

/// plan/03 §3.5-2: 요약 압축 서킷 브레이커 — **LLM 요약 호출**이 `max_consecutive_failures`(기본 3)회
/// 연속 실패(요청 오류·시간 초과·빈 응답·토큰 미감소)하면 LLM 요약 시도를 생략하고 결정적 추출
/// 폴백으로 즉시 전환한다. 수동 `/compact` 성공 또는 LLM 요약 성공 시 카운터를 초기화한다.
/// 결정적 추출은 실패할 수 없는 경로라 이 카운터에 들어가지 않는다(33차 QA: 예전엔 추출 결과를
/// 세서 브레이커가 사실상 열리지 않았다).
#[derive(Debug, Clone)]
pub struct CompactCircuitBreaker {
    pub consecutive_failures: u32,
    pub max_consecutive_failures: u32,
}

impl Default for CompactCircuitBreaker {
    fn default() -> Self {
        CompactCircuitBreaker {
            consecutive_failures: 0,
            max_consecutive_failures: 3,
        }
    }
}

impl CompactCircuitBreaker {
    pub fn new(max_consecutive_failures: u32) -> Self {
        CompactCircuitBreaker {
            consecutive_failures: 0,
            max_consecutive_failures: max_consecutive_failures.max(1),
        }
    }

    pub fn is_open(&self) -> bool {
        self.consecutive_failures >= self.max_consecutive_failures
    }

    pub fn record_failure(&mut self) {
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
    }

    pub fn record_success(&mut self) {
        self.consecutive_failures = 0;
    }
}

/// Stage 2 LLM 요약 실패 사유. `Cancelled`(사용자 중단)는 브레이커 실패로 세지 않는다.
#[derive(Debug, Clone, PartialEq)]
pub enum SummaryError {
    Cancelled,
    Failed(String),
}

/// Stage 2 LLM 요약기 — 호출부(에이전트)가 프로바이더로 구현한다. 없으면 결정적 추출만 쓴다.
pub trait CompactSummarizer {
    fn summarize<'a>(
        &'a mut self,
        dropped: &'a [Value],
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<String, SummaryError>> + 'a>>;
}

/// LLM 요약 요청의 system 지시 첫 줄 — 서버 로그에서 압축 요청을 구분하는 표식이기도 하다.
pub const LLM_SUMMARY_SYSTEM_HEAD: &str = "CONTEXT COMPACTION TASK.";

/// LLM 요약 본문의 최소 길이(자) — 이보다 짧으면 실패로 본다.
const LLM_SUMMARY_MIN_CHARS: usize = 20;

/// 압축될 구간을 요약 모델에 보낼 대본으로 만든다. 메시지마다 길이를 자르고, 전체가
/// `max_chars` 를 넘으면 앞(원 요청 쪽) 20% · 뒤 80% 만 남긴다.
pub fn render_transcript_for_summary(dropped: &[Value], max_chars: usize) -> String {
    fn clip(s: &str, n: usize) -> String {
        if s.chars().count() <= n {
            s.to_string()
        } else {
            let head: String = s.chars().take(n).collect();
            format!("{head}…[truncated]")
        }
    }
    let mut lines: Vec<String> = Vec::new();
    for m in dropped {
        let role = m["role"].as_str().unwrap_or("?");
        let text = m["content"].as_str().unwrap_or("");
        let limit = if role == "tool" { 1_500 } else { 4_000 };
        if !text.trim().is_empty() {
            lines.push(format!("[{role}] {}", clip(text, limit)));
        }
        if let Some(calls) = m["tool_calls"].as_array() {
            for c in calls {
                let name = c["function"]["name"].as_str().unwrap_or("?");
                let args = c["function"]["arguments"].as_str().unwrap_or("");
                lines.push(format!("[{role} → tool call] {name}({})", clip(args, 300)));
            }
        }
    }
    let full = lines.join("\n");
    let max_chars = max_chars.max(2_000);
    if full.chars().count() <= max_chars {
        return full;
    }
    let head_n = max_chars / 5;
    let tail_n = max_chars - head_n;
    let total = full.chars().count();
    let head: String = full.chars().take(head_n).collect();
    let tail: String = full.chars().skip(total - tail_n).collect();
    format!("{head}\n…[middle of the conversation omitted]…\n{tail}")
}

/// Stage 2 LLM 요약 요청 메시지 — 도구 없이 system + user 두 개.
pub fn llm_summary_request(dropped: &[Value], max_input_chars: usize, target_words: usize) -> Vec<Value> {
    let system = format!(
        "{LLM_SUMMARY_SYSTEM_HEAD} You summarize the earlier part of a conversation between a user and a \
coding agent so the agent can continue the task without it. Keep: the user's goals and constraints, \
decisions made, files read or changed and what was learned about them, errors and how they were \
resolved, and unfinished next steps. Do not invent anything. Write in the user's language, at most \
about {target_words} words. Output only the summary."
    );
    let transcript = render_transcript_for_summary(dropped, max_input_chars);
    vec![
        json!({ "role": "system", "content": system }),
        json!({ "role": "user", "content": format!("Conversation to summarize:\n\n{transcript}") }),
    ]
}

/// plan2 P2-13: 캐시 공유 압축 — 직전 요청(`history`)을 **그대로** 두고 지시 한 개만 끝에 붙인다.
/// 서버는 앞부분을 다시 읽지 않으므로 긴 대화의 요약이 훨씬 빨리 끝난다. 도구 목록도 호출부가 그대로 싣는다.
pub fn fork_summary_request(history: &[Value], target_words: usize) -> Vec<Value> {
    let instruction = format!(
        "{LLM_SUMMARY_SYSTEM_HEAD} Stop working on the task and do not call any tool. Summarize the conversation \
above so a coding agent can continue without it. Keep: the user's goals and constraints, decisions made, files \
read or changed and what was learned about them, errors and how they were resolved, and unfinished next steps. \
Do not invent anything. Write in the user's language, at most about {target_words} words. Output only the summary."
    );
    let mut messages = history.to_vec();
    // user 메시지가 두 번 이어지면 거절하는 채팅 템플릿이 있다 — 마지막이 user 면 거기에 덧붙인다.
    match messages.last_mut().filter(|m| m["role"] == "user" && m["content"].is_string()) {
        Some(last) => {
            let joined = format!("{}\n\n{instruction}", last["content"].as_str().unwrap_or(""));
            last["content"] = json!(joined);
        }
        None => messages.push(json!({ "role": "user", "content": instruction })),
    }
    messages
}

/// 압축 구간의 원 요청 원문 — 이전 압축이 옮겨 온 블록이 있으면 그것, 없으면 첫 실제 user 메시지.
fn original_request_text(messages: &[Value], max_chars: usize) -> Option<String> {
    carried_original_request(messages).or_else(|| {
        messages
            .iter()
            .find(|m| {
                m["role"].as_str() == Some("user")
                    && !is_synthetic_user_prefix(m["content"].as_str().unwrap_or(""))
            })
            .map(|m| m["content"].as_str().unwrap_or("").chars().take(max_chars).collect())
    })
}

/// LLM 요약 본문을 앵커 메시지로 감싼다 — 원 요청 블록은 추출 요약과 같은 규칙으로 옮긴다.
fn llm_summary_with_anchor(dropped: &[Value], body: &str) -> String {
    let original_block = original_request_text(dropped, 4_000)
        .filter(|o| !o.trim().is_empty())
        .map(|o| format!("{ORIGINAL_REQUEST_OPEN}{o}{ORIGINAL_REQUEST_CLOSE}"))
        .unwrap_or_default();
    format!(
        "{}{}이전 대화 {}건 압축 — 모델 요약.\n{}\n",
        crate::p9_runtime::ANCHOR_PREFIX,
        original_block,
        dropped.len(),
        body.trim()
    )
}

/// 대기하지 않는 future 를 즉시 끝낸다 — 요약기 없는 preflight 는 await 지점에서 멈추지 않는다.
fn complete_without_waiting<F: std::future::Future>(fut: F) -> F::Output {
    let mut fut = std::pin::pin!(fut);
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    match fut.as_mut().poll(&mut cx) {
        std::task::Poll::Ready(v) => v,
        std::task::Poll::Pending => unreachable!("preflight without a summarizer never waits"),
    }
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
    /// plan/02 §B.3(2026-12-06): 이번 압축으로 히스토리에서 잘리거나(절단) 통째로
    /// 빠진(요약 압축) `read_file` 결과의 경로 — 호출부가 `FileReadCache::mark_evicted`를
    /// 불러야 할 목록(`ToolExecutor::mark_file_evicted` 경유).
    pub evicted_read_paths: Vec<String>,
    /// plan/03 §3.5-2: Stage 2 **LLM 요약** 시도 및 성공 여부(서킷 브레이커 갱신용).
    /// 사용자 중단으로 끝난 시도는 `summary_attempted=false` 다.
    pub summary_attempted: bool,
    pub summary_succeeded: bool,
    /// plan/03 §3.5-2: Stage 2 전체 대화 압축(오래된 턴 drop)이 실제로 수행되었는지 여부(최근 파일 복원 트리거).
    pub full_compacted: bool,
}

/// `read_file` 도구 호출의 `tool_call_id → path` — assistant `tool_calls`에서 역추적한다.
/// `tool` 역할 메시지 자체에는 도구 이름/인자가 없어(원본 `ToolExecutor`가 그렇게 설계됨),
/// 압축이 어떤 경로의 결과를 지웠는지 알려면 이 역추적이 필요하다.
fn read_file_call_paths(history: &[Value]) -> std::collections::HashMap<String, String> {
    let mut map = std::collections::HashMap::new();
    for m in history {
        if m["role"] != "assistant" {
            continue;
        }
        let Some(calls) = m["tool_calls"].as_array() else { continue };
        for tc in calls {
            let name = tc["function"]["name"].as_str().unwrap_or("");
            if crate::tools::normalize_tool_name(name) != "read_file" {
                continue;
            }
            let Some(id) = tc["id"].as_str() else { continue };
            let args: Value = tc["function"]["arguments"]
                .as_str()
                .and_then(|s| serde_json::from_str(s).ok())
                .unwrap_or(Value::Null);
            if let Some(path) = args["path"].as_str() {
                map.insert(id.to_string(), path.to_string());
            }
        }
    }
    map
}

/// `tool_call_id → content` — 압축 전/후 스냅샷을 비교해 "그 결과가 그대로 살아남았는지"를 본다.
fn tool_result_contents(history: &[Value]) -> std::collections::HashMap<String, String> {
    history
        .iter()
        .filter(|m| m["role"] == "tool")
        .filter_map(|m| {
            let id = m["tool_call_id"].as_str()?.to_string();
            let content = m["content"].as_str().unwrap_or("").to_string();
            Some((id, content))
        })
        .collect()
}

/// 문자열을 `max_chars` 이하로 가운데를 줄여 앞·뒤 핵심을 보존한다.
fn middle_shrink(text: &str, max_chars: usize, label: &str) -> Option<String> {
    let total = text.chars().count();
    if total <= max_chars || max_chars < 64 {
        return None;
    }
    let head_len = (max_chars * 2) / 3;
    let tail_len = max_chars.saturating_sub(head_len).saturating_sub(48);
    let head: String = text.chars().take(head_len).collect();
    let tail: String = if tail_len > 0 {
        text.chars()
            .rev()
            .take(tail_len)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect()
    } else {
        String::new()
    };
    let omitted = total.saturating_sub(head_len + tail_len);
    Some(format!("{head}\n…[{label}: {total}자 중 {omitted}자 생략]…\n{tail}"))
}

/// 이번 지시가 컨텍스트 창에 맞지 않아 줄어 보내지면 (원래 글자 수, 보낸 글자 수).
pub fn prompt_cut(messages: &[Value], prompt: &str) -> Option<(usize, usize)> {
    let total = prompt.chars().count();
    if total < 1_024 {
        return None;
    }
    let users = || {
        messages
            .iter()
            .filter(|m| m["role"] == "user")
            .filter_map(|m| m["content"].as_str())
    };
    if users().any(|c| c.contains(prompt)) {
        return None;
    }
    let head: String = prompt.chars().take(64).collect();
    users()
        .filter(|c| c.starts_with(&head) && c.contains("[컨텍스트 압축:"))
        .map(|c| (total, c.chars().count()))
        .last()
}

/// 3단계 강제 축소 — 최신 도구 결과, 과대 `tool_calls[].function.arguments`,
/// 그리고 거대한 단일 user/assistant 메시지까지 목표 토큰 이하로 줄인다.
fn shrink_oversized_entries(
    messages: &mut Vec<Value>,
    sys_count: usize,
    compactor: &ContextCompactor,
    target_msg_tokens: u64,
    cal_ratio: f64,
) -> bool {
    let scaled_tokens = |msgs: &[Value]| -> u64 {
        ((compactor.total_tokens(msgs) as f64) * cal_ratio.clamp(0.5, 6.0)).ceil() as u64
    };
    if scaled_tokens(messages) <= target_msg_tokens || messages.len() <= sys_count {
        return false;
    }
    let mut changed = false;
    let char_budget = (((target_msg_tokens as f64) / cal_ratio.clamp(0.5, 6.0)) * 1.8) as usize;
    let tool_cap = compactor.config.max_tool_result_chars.min(char_budget.max(512)).max(256);

    for m in messages.iter_mut().skip(sys_count) {
        if m["role"] == "tool" {
            if let Some(s) = m["content"].as_str() {
                if s.chars().count() > tool_cap {
                    if let Some(shrunk) = middle_shrink(s, tool_cap, "도구 출력 압축") {
                        m["content"] = Value::String(shrunk);
                        changed = true;
                    }
                }
            }
        } else if m["role"] == "assistant" {
            if let Some(tcs) = m.get_mut("tool_calls").and_then(|v| v.as_array_mut()) {
                for tc in tcs.iter_mut() {
                    if let Some(args_s) = tc["function"]["arguments"].as_str() {
                        if args_s.chars().count() > 1_200 {
                            let preview: String = args_s.chars().take(400).collect();
                            let compact_json = serde_json::json!({
                                "_compacted": true,
                                "originalChars": args_s.chars().count(),
                                "preview": preview,
                            })
                            .to_string();
                            tc["function"]["arguments"] = Value::String(compact_json);
                            changed = true;
                        }
                    }
                }
            }
        }
    }

    if scaled_tokens(messages) > target_msg_tokens {
        let len = messages.len();
        let per_msg_cap = (char_budget / 2).max(1_024);
        // qwen-code 비교조사(2026-12-05, plan/03 §3.4) — 예전엔 이 루프 반복마다
        // `scaled_tokens(messages)`로 **대화 전체**를 다시 합산해 O(M²)였다(긴 대화에서
        // 급증). 루프 진입 전 1회만 전체를 합산하고, 메시지 하나를 줄일 때마다 그 메시지의
        // 전/후 토큰 차이만 누적 합계에서 빼는 식으로 O(M)으로 줄인다.
        let mut raw_total = compactor.total_tokens(messages);
        let is_under_budget = |raw: u64| -> bool {
            ((raw as f64) * cal_ratio.clamp(0.5, 6.0)).ceil() as u64 <= target_msg_tokens
        };
        for pass in 0..2 {
            let cap = if pass == 0 {
                per_msg_cap
            } else {
                (char_budget / 2).max(512).min(per_msg_cap / 2)
            };
            for idx in sys_count..len {
                if pass == 0 && idx + 1 == len {
                    continue;
                }
                {
                    let m = &mut messages[idx];
                    let role = m["role"].as_str().unwrap_or("");
                    if matches!(role, "user" | "assistant" | "tool") {
                        if let Some(s) = m["content"].as_str() {
                            if s.chars().count() > cap {
                                let before = count_value_tokens(m) + 4;
                                if let Some(shrunk) = middle_shrink(s, cap, "컨텍스트 압축") {
                                    m["content"] = Value::String(shrunk);
                                    changed = true;
                                    let after = count_value_tokens(m) + 4;
                                    raw_total = raw_total.saturating_sub(before).saturating_add(after);
                                }
                            }
                        }
                    }
                }
                if is_under_budget(raw_total) {
                    break;
                }
            }
            if is_under_budget(raw_total) {
                break;
            }
        }
    }
    changed
}

/// `preflight_gate_with_options` 확장 옵션.
#[derive(Debug, Clone)]
pub struct PreflightOptions {
    /// 도구 정의 JSON 스키마가 차지하는 추정 토큰.
    pub tools_tokens: u64,
    /// 실측 기반 토큰 보정 배율 (기본 1.0).
    pub calibration_ratio: f64,
    /// 설정 `contextWindow.maxTokens` 가 명시되었는지 여부.
    pub window_configured: bool,
    /// 서버 프로브(`/props`·`/models`)로 컨텍스트 창을 탐지했는지 여부.
    pub window_from_server: bool,
    /// 설정 `compaction.enabled`.
    pub compaction_enabled: bool,
    /// 설정 `compaction.triggerRatio` (예: 0.78).
    pub trigger_ratio: f64,
    /// 설정 `compaction.targetRatio` (예: 0.55).
    pub target_ratio: f64,
    /// plan/03 §3.5-2: 서킷 브레이커가 열린 상태면 Stage 2 LLM 요약을 건너뛰고 결정적 추출로 바로 간다.
    pub summary_circuit_open: bool,
}

impl Default for PreflightOptions {
    fn default() -> Self {
        PreflightOptions {
            tools_tokens: 0,
            calibration_ratio: 1.0,
            window_configured: false,
            window_from_server: false,
            compaction_enabled: true,
            trigger_ratio: 0.78,
            target_ratio: 0.55,
            summary_circuit_open: false,
        }
    }
}

/// 송신 전 컨텍스트 게이트 — 원본 `ContextPreflight.ts` 의 단일 진입점 (Phase 4-1).
///
/// 창 학습(p11) → 아는 창 조회(p17) → 송신 전 예산 판정(p9) → 안전 압축(p18 + 품질 게이트 + 강제 축소)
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
    preflight_gate_with_options(
        compactor,
        history,
        registry,
        key,
        now_ms,
        default_window,
        configured_max_tokens,
        &PreflightOptions::default(),
    )
}

#[allow(clippy::too_many_arguments)]
pub fn preflight_gate_with_options(
    compactor: &ContextCompactor,
    history: &mut Vec<Value>,
    registry: &mut crate::p11_runtime::ContextWindowRegistry,
    key: &crate::p11_runtime::WindowKey,
    now_ms: u64,
    default_window: u32,
    configured_max_tokens: u32,
    opts: &PreflightOptions,
) -> PreflightGate {
    complete_without_waiting(preflight_gate_async(
        compactor,
        history,
        registry,
        key,
        now_ms,
        default_window,
        configured_max_tokens,
        opts,
        None,
    ))
}

/// `preflight_gate_with_options` + Stage 2 LLM 요약(plan/03 §3.5-2). `summarizer` 가 있고 브레이커가
/// 닫혀 있으면 오래된 구간을 먼저 모델로 요약하고, 실패하면 같은 바퀴에서 결정적 추출로 폴백한다.
#[allow(clippy::too_many_arguments)]
pub async fn preflight_gate_async(
    compactor: &ContextCompactor,
    history: &mut Vec<Value>,
    registry: &mut crate::p11_runtime::ContextWindowRegistry,
    key: &crate::p11_runtime::WindowKey,
    now_ms: u64,
    default_window: u32,
    configured_max_tokens: u32,
    opts: &PreflightOptions,
    mut summarizer: Option<&mut dyn CompactSummarizer>,
) -> PreflightGate {
    use crate::p18_compact::{can_compact_safely, find_safe_retain_boundary, CompactMessage};
    use crate::p9_runtime::{pre_send_verdict, PreSendInput, PreSendVerdict};
    use crate::p17_recovery::lookup_known_window_bounds;

    let cal_ratio = opts.calibration_ratio.clamp(0.5, 6.0);
    let calc_total = |msgs: &[Value]| -> u64 {
        let msg_tok = ((compactor.total_tokens(msgs) as f64) * cal_ratio).ceil() as u64;
        msg_tok.saturating_add(opts.tools_tokens)
    };

    let bounds = lookup_known_window_bounds(registry, key, now_ms, None, false);
    // 설정·서버 창이 학습한 창보다 작으면 그쪽을 따른다 — 학습값이 낡았으면 창을 넘겨 보낸다(CTX-04).
    let learned = bounds.learned_max_tokens.filter(|&l| !opts.window_configured || l <= default_window);
    let mut resolved = crate::p9_runtime::resolve_window(default_window, learned, None);
    if resolved.source == "default" && opts.window_configured {
        resolved.source = if opts.window_from_server {
            "server"
        } else {
            "config"
        };
    }
    let window_known = resolved.source != "default";
    let total = calc_total(history);
    // 원본 `ContextBudgetPlanner`: safetyReserve = max(256, 0.10W).
    let safety_reserve = 256u32.max((resolved.tokens as f64 * 0.10) as u32);
    let mut compacted = false;
    let mut summary_attempted = false;
    let mut summary_succeeded = false;
    let mut full_compacted = false;
    let mut notes: Vec<String> = Vec::new();

    // 선행 `system` 메시지는 압축으로 잘려나가면 안 된다(항상 index 0 보존).
    let sys_count = history.iter().take_while(|m| m["role"] == "system").count();
    let window_room = resolved.tokens.saturating_sub(safety_reserve) as u64;
    let ratio_trigger = ((resolved.tokens as f64) * opts.trigger_ratio.clamp(0.3, 0.95)) as u64;
    let trigger_tokens = if compactor.config.budget_tokens > 0 {
        compactor.config.budget_tokens.min(window_room.max(1)).min(ratio_trigger.max(1))
    } else {
        window_room
            .saturating_sub(crate::p9_runtime::MIN_ANSWER_TOKENS as u64)
            .min(ratio_trigger.max(1))
            .max(1)
    };
    let target_total = ((resolved.tokens as f64) * opts.target_ratio.clamp(0.25, 0.85)) as u64;
    let target_msg_tokens = target_total.saturating_sub(opts.tools_tokens).max(512);
    // 도구 결과를 조금만 덜어 내도 서버의 프롬프트 캐시는 앞에서부터 깨져 대화 전체를 다시 읽는다. 그러니
    // 절단이 목표치까지 못 줄이면 거기서 멈추지 않고 요약까지 간다 — 안 그러면 몇 턴 뒤에 또 깨진다.
    // 모델 요약을 쓸 수 없으면 추출 요약의 손실이 커서, 여유가 절반도 안 생겼을 때만 넘어간다.
    let summary_usable = summarizer.is_some() && !opts.summary_circuit_open;
    let keep_trimmed_below = if summary_usable { target_total } else { (target_total + trigger_tokens) / 2 }.min(trigger_tokens);

    let verdict = pre_send_verdict(&PreSendInput {
        window_tokens: resolved.tokens,
        window_known,
        prompt_lower: total.min(u32::MAX as u64) as u32,
        prompt_upper: total.min(u32::MAX as u64) as u32,
        safety_reserve,
        configured_max_tokens,
        min_answer_tokens: crate::p9_runtime::MIN_ANSWER_TOKENS,
        optional_injects_remaining: false,
        compaction_attempted: false,
    });

    // 창이 default 여도 설정 예산(`compactAtTokens`/triggerRatio)을 넘으면 선제 압축을 실행한다.
    let should_compact = opts.compaction_enabled
        && (matches!(verdict, PreSendVerdict::Compact { .. }) || total >= trigger_tokens);
    // plan/02 §B.3(2026-12-06): 압축이 실제로 어떤 `read_file` 결과를 지우는지는 단계별로
    // 추적하기보다, 압축 전/후 스냅샷을 통째로 비교하는 쪽이 3단계(절단/요약/재압축) 전부를
    // 놓치지 않고 안전하다 — 압축을 시도할 때만 계산한다.
    let read_file_paths = if should_compact {
        read_file_call_paths(history)
    } else {
        std::collections::HashMap::new()
    };
    let before_tool_contents = if should_compact {
        tool_result_contents(history)
    } else {
        std::collections::HashMap::new()
    };
    let verdict = if should_compact && history.len() > sys_count {
        // 1단계: 최신 도구 결과를 제외한 오래된 과대 도구 결과 문자열을 먼저 절단한다(짝 유지).
        // plan/03 §3.5(2026-12-05) 히스테리시스: 트리거 임계치(78%)가 아니라 더 낮은 목표치
        // (`target_msg_tokens`, `target_ratio` 55%)까지 떨어질 때까지 오래된 것부터 순서대로만
        // 깎는다(`shrink_oldest_tool_results_to_watermark`) — 그래야 압축 직후 여러 턴 동안
        // 다시 압축이 걸리지 않을 여유가 생긴다.
        let stage1_compactor = ContextCompactor::new(CompactConfig {
            budget_tokens: compactor.total_tokens(history).saturating_sub(1).min(target_msg_tokens),
            max_tool_result_chars: compactor.config.max_tool_result_chars,
        });
        let (truncated_body, stage1_changed) =
            stage1_compactor.shrink_oldest_tool_results_to_watermark(&history[sys_count..], target_msg_tokens);
        let mut stage1_cand = history[..sys_count].to_vec();
        stage1_cand.extend(truncated_body);
        let after_stage1_tokens = calc_total(&stage1_cand);
        let mut before_trim: Option<Vec<Value>> = None;
        if stage1_changed && after_stage1_tokens < total {
            before_trim = Some(std::mem::replace(history, stage1_cand));
            compacted = true;
            notes.push(crate::i18n::tr(&format!("도구 출력 절단 ({total}→{after_stage1_tokens} tok)"), &format!("Trimmed tool output ({total}→{after_stage1_tokens} tok)")));
        }

        // 2단계: 여전히 예산을 넘거나 `Compact` 판정이면 오래된 대화 구간을 추출 요약으로 압축한다.
        let total_after_s1 = calc_total(history);
        let verdict_after_s1 = pre_send_verdict(&PreSendInput {
            window_tokens: resolved.tokens,
            window_known,
            prompt_lower: total_after_s1.min(u32::MAX as u64) as u32,
            prompt_upper: total_after_s1.min(u32::MAX as u64) as u32,
            safety_reserve,
            configured_max_tokens,
            min_answer_tokens: crate::p9_runtime::MIN_ANSWER_TOKENS,
            optional_injects_remaining: false,
            compaction_attempted: false,
        });
        let trimmed_too_little = compacted && total_after_s1 > keep_trimmed_below;
        let must_shrink = matches!(verdict_after_s1, PreSendVerdict::Compact { .. }) || total_after_s1 >= trigger_tokens;
        if must_shrink || trimmed_too_little {
            let body = &history[sys_count..];
            if body.len() > 2 {
                let min_retain = if body.len() > 8 {
                    8
                } else if body.len() > 4 {
                    4
                } else {
                    2
                };
                let msgs: Vec<CompactMessage> = body.iter().map(to_compact_message).collect();
                let retain = find_safe_retain_boundary(&msgs, min_retain);
                if retain < body.len() && can_compact_safely(&msgs, retain) {
                    let split_at = body.len().saturating_sub(retain);
                    let dropped: Vec<Value> = body[..split_at].to_vec();
                    let sys_prefix: Vec<Value> = history[..sys_count].to_vec();
                    let mut kept: Vec<Value> = body[split_at..].to_vec();
                    // 요약이 자리를 넉넉히 비우므로 남기는 최근 결과는 자르기 전 것으로 되돌린다(절단은 메시지 수를 바꾸지 않는다).
                    if let Some(original) = before_trim.as_ref().map(|h| &h[sys_count + split_at..]) {
                        let room = target_total.saturating_sub(compactor.summary_max_tokens);
                        if calc_total(&sys_prefix) + calc_total(original) <= room {
                            kept = original.to_vec();
                        }
                    }
                    let mut stage2_done = false;

                    // 2-a: LLM 요약 — 브레이커가 닫혀 있고 요약기가 있을 때만.
                    if opts.summary_circuit_open && summarizer.is_some() {
                        notes.push(crate::i18n::tr("요약 압축 서킷 브레이커 열림 — LLM 요약 생략, 추출 폴백", "Summary circuit breaker open — skipped the model summary, used extraction"));
                    } else if let Some(s) = summarizer.as_deref_mut() {
                        match s.summarize(&dropped).await {
                            // 사용자가 멈췄고 자른 대화로도 보낼 수 있으면 그대로 둔다 — 추출 요약은 잃는 것이 더 많다.
                            Err(SummaryError::Cancelled) if !must_shrink => stage2_done = true,
                            Err(SummaryError::Cancelled) => {
                                notes.push(crate::i18n::tr("LLM 요약 중단됨 — 추출 폴백", "Model summary interrupted — used extraction"));
                            }
                            Err(SummaryError::Failed(why)) => {
                                summary_attempted = true;
                                notes.push(crate::i18n::tr(&format!("LLM 요약 실패({why}) — 추출 폴백"), &format!("Model summary failed ({why}) — used extraction")));
                            }
                            Ok(text) if text.trim().chars().count() < LLM_SUMMARY_MIN_CHARS => {
                                summary_attempted = true;
                                notes.push(crate::i18n::tr("LLM 요약이 비어 있거나 너무 짧음 — 추출 폴백", "Model summary empty or too short — used extraction"));
                            }
                            Ok(text) => {
                                summary_attempted = true;
                                let summary = llm_summary_with_anchor(&dropped, &text);
                                let candidate = assemble_compacted_history(&sys_prefix, &kept, &summary);
                                let after_s2_tokens = calc_total(&candidate);
                                if after_s2_tokens < total_after_s1 {
                                    *history = candidate;
                                    compacted = true;
                                    summary_succeeded = true;
                                    full_compacted = true;
                                    stage2_done = true;
                                    notes.push(crate::i18n::tr(&format!("{}건 LLM 요약 압축 (보류 {}건 · {total_after_s1}→{after_s2_tokens} tok)", dropped.len(), retain), &format!("Summarised {} message(s) with the model (kept {} · {total_after_s1}→{after_s2_tokens} tok)", dropped.len(), retain)));
                                } else {
                                    notes.push(crate::i18n::tr("LLM 요약 후 토큰 감소 없음 — 추출 폴백", "Model summary saved no tokens — used extraction"));
                                }
                            }
                        }
                    }

                    // 2-b: 결정적 추출 폴백.
                    if !stage2_done {
                        let (summary, checked) = extractive_summary_parts(&dropped, compactor.summary_max_tokens);
                        let gate = crate::compact_quality::SummaryQualityGate::default();
                        let original_text: String = dropped
                            .iter()
                            .map(|m| m["content"].as_str().unwrap_or(""))
                            .collect::<Vec<_>>()
                            .join("\n");
                        match gate.check(&original_text, &checked) {
                            crate::compact_quality::QualityVerdict::Pass => {
                                let candidate = assemble_compacted_history(&sys_prefix, &kept, &summary);
                                let after_s2_tokens = calc_total(&candidate);
                                if after_s2_tokens < total_after_s1 {
                                    *history = candidate;
                                    compacted = true;
                                    full_compacted = true;
                                    notes.push(crate::i18n::tr(&format!("{}건 요약 압축 (보류 {}건 · {total_after_s1}→{after_s2_tokens} tok)", dropped.len(), retain), &format!("Summarised {} message(s) (kept {} · {total_after_s1}→{after_s2_tokens} tok)", dropped.len(), retain)));
                                } else {
                                    notes.push(crate::i18n::tr("압축 보류 — 요약 후 토큰 감소 없음", "Compaction skipped — the summary saved no tokens"));
                                }
                            }
                            crate::compact_quality::QualityVerdict::Reject(why) => {
                                notes.push(crate::i18n::tr(&format!("압축 보류 — {why}"), &format!("Compaction skipped — {why}")));
                            }
                        }
                    }
                } else {
                    notes.push(crate::i18n::tr("압축 보류 — tool pair 경계가 안전하지 않음", "Compaction skipped — unsafe tool call boundary"));
                }
            }
        }

        // 3단계: 1·2단계 후에도 여전히 예산을 넘기면 최신 도구 결과·tool_calls 인자·과대 메시지를 축소한다.
        let total_after_s2 = calc_total(history);
        if total_after_s2 >= trigger_tokens
            && shrink_oversized_entries(history, sys_count, compactor, target_msg_tokens, cal_ratio)
        {
            let after_s3 = calc_total(history);
            compacted = true;
            notes.push(crate::i18n::tr(&format!("과대 항목 압축 ({total_after_s2}→{after_s3} tok)"), &format!("Shrank oversized entries ({total_after_s2}→{after_s3} tok)")));
        }

        // 압축 후 재판정 (2차 압축 시도는 하지 않는다).
        let total2 = calc_total(history);
        pre_send_verdict(&PreSendInput {
            window_tokens: resolved.tokens,
            window_known,
            prompt_lower: total2.min(u32::MAX as u64) as u32,
            prompt_upper: total2.min(u32::MAX as u64) as u32,
            safety_reserve,
            configured_max_tokens,
            min_answer_tokens: crate::p9_runtime::MIN_ANSWER_TOKENS,
            optional_injects_remaining: false,
            compaction_attempted: true,
        })
    } else {
        verdict
    };

    let note = notes.join(" / ");
    let (name, max_output) = match &verdict {
        PreSendVerdict::Send { max_tokens, .. } => ("send", *max_tokens),
        PreSendVerdict::TrimInjects => ("trim-injects", None),
        PreSendVerdict::Compact { .. } => ("compact", None),
        PreSendVerdict::Block { .. } => ("block", None),
    };
    // plan/02 §B.3: 실제로 압축이 일어났을 때만 비교한다 — 내용이 그대로 살아있는(동일
    // `tool_call_id`에 동일 `content`) `read_file` 결과는 캐시를 계속 믿어도 안전하고,
    // 사라졌거나(요약 압축으로 통째로 drop) 내용이 바뀐(절단) 것만 퇴거 대상이다.
    let evicted_read_paths: Vec<String> = if compacted {
        let after_tool_contents = tool_result_contents(history);
        read_file_paths
            .iter()
            .filter(|(call_id, _)| {
                let intact = match (before_tool_contents.get(*call_id), after_tool_contents.get(*call_id)) {
                    (Some(b), Some(a)) => b == a,
                    _ => false,
                };
                !intact
            })
            .map(|(_, path)| path.clone())
            .collect()
    } else {
        Vec::new()
    };
    PreflightGate {
        verdict: name,
        window: resolved.tokens,
        window_source: resolved.source,
        total_tokens: calc_total(history),
        max_output,
        compacted,
        note,
        evicted_read_paths,
        summary_attempted,
        summary_succeeded,
        full_compacted,
    }
}

/// plan/03 §3.5-2: 압축 전 히스토리에서 가장 최근에 성공적으로 읽거나 편집한 파일 경로 최대
/// `max_files` 개를 최신순 중복 제거하여 수집한다(실패 호출 제외).
/// plan2 P2-3 — 비운 도구 결과 자리에 남기는 표시.
const CLEARED_NOTE: &str = "Old tool result content cleared";
/// 이보다 짧은 결과는 비워도 줄지 않는다.
const CLEAR_MIN_CHARS: usize = 600;
/// 게이트 봉투를 비울 때 남기는 앞 · 뒤 미리 보기 길이(문자).
const CLEARED_HEAD_CHARS: usize = 200;
const CLEARED_TAIL_CHARS: usize = 800;

/// 마지막 어시스턴트 응답 뒤로 `gap_minutes` 이상 지났는가 — 서버 캐시가 이미 사라졌을 시간.
/// 시각을 모르거나(0) 간격이 0 이면 발동하지 않는다.
pub fn evaluate_time_based_trigger(last_assistant_at: u64, now: u64, gap_minutes: u64) -> bool {
    last_assistant_at > 0 && gap_minutes > 0 && now > last_assistant_at && (now - last_assistant_at) / 60 >= gap_minutes
}

/// 최근 `keep_recent` 개를 뺀 오래된 도구 결과의 내용을 비운다(메시지와 호출 짝은 그대로).
/// 원본은 `save(도구 이름, 원본)` 이 돌려준 artifactId 로 복원할 수 있고, 보관하지 못하면 비우지 않는다.
/// 바뀌었는지와, 내용이 비워진 `read_file` 경로(읽기 캐시에서 퇴거할 것)를 돌려준다.
pub fn time_based_microcompact(
    history: &mut [Value],
    keep_recent: usize,
    save: &mut dyn FnMut(&str, &str) -> Option<String>,
) -> (bool, Vec<String>) {
    let mut calls = std::collections::HashMap::new();
    for msg in history.iter().filter(|m| m["role"] == "assistant") {
        for tc in msg["tool_calls"].as_array().into_iter().flatten() {
            let name = crate::tools::normalize_tool_name(tc["function"]["name"].as_str().unwrap_or(""));
            let path = serde_json::from_str::<Value>(tc["function"]["arguments"].as_str().unwrap_or(""))
                .ok()
                .and_then(|a| a["path"].as_str().map(str::to_string));
            calls.insert(tc["id"].as_str().unwrap_or("").to_string(), (name, path));
        }
    }
    let tools: Vec<usize> = (0..history.len()).filter(|&i| history[i]["role"] == "tool").collect();
    let old = &tools[..tools.len().saturating_sub(keep_recent)];
    let mut changed = false;
    let mut evicted = Vec::new();
    for &i in old {
        let Some(content) = history[i]["content"].as_str() else { continue };
        if content.len() <= CLEAR_MIN_CHARS || content.contains(CLEARED_NOTE) {
            continue;
        }
        let (name, path) = history[i]["tool_call_id"]
            .as_str()
            .and_then(|id| calls.get(id))
            .cloned()
            .unwrap_or_else(|| ("tool".to_string(), None));
        // 이미 게이트된 봉투면 그 보관분을 가리킨다 — 원본이 거기 있다.
        let envelope = serde_json::from_str::<Value>(content).ok().filter(|v| v["artifactId"].is_string());
        let kept = envelope.as_ref().and_then(|v| v["artifactId"].as_str().map(str::to_string));
        let Some(id) = kept.or_else(|| save(&name, content)) else { continue };
        let mut stub = json!({
            "cleared": true,
            "artifactId": id,
            "note": format!("{CLEARED_NOTE} after a long pause. Restore it with context_restore(artifactId=\"{id}\") if needed."),
        });
        // T5: 봉투의 보관 파일은 그새 정리돼 없을 수 있고 여기서는 확인할 수 없다 — 짧은 미리 보기를 남긴다.
        if let Some(v) = &envelope {
            if let Some(head) = v["head"].as_str() {
                stub["head"] = json!(head.chars().take(CLEARED_HEAD_CHARS).collect::<String>());
            }
            if let Some(tail) = v["tail"].as_str() {
                let skip = tail.chars().count().saturating_sub(CLEARED_TAIL_CHARS);
                stub["tail"] = json!(tail.chars().skip(skip).collect::<String>());
            }
        }
        history[i]["content"] = json!(stub.to_string());
        changed = true;
        if name == "read_file" {
            evicted.extend(path);
        }
    }
    (changed, evicted)
}

/// plan2 P2-17: 대화에 **파일 전체**를 읽은 결과가 그대로 남아 있는 경로들. 압축 뒤 복원에서 빼야 같은
/// 파일이 두 번 실리지 않는다. 경로마다 가장 최근에 손댄 호출만 본다(뒤에 편집했으면 옛 읽기는 낡았다).
pub fn intact_full_read_paths(history: &[Value]) -> std::collections::HashSet<String> {
    let results = tool_result_contents(history);
    let mut seen = std::collections::HashSet::new();
    let mut intact = std::collections::HashSet::new();
    let calls = history.iter().rev().filter(|m| m["role"] == "assistant").filter_map(|m| m["tool_calls"].as_array());
    for tc in calls.flat_map(|c| c.iter().rev()) {
        let name = crate::tools::normalize_tool_name(tc["function"]["name"].as_str().unwrap_or(""));
        if !matches!(name.as_str(), "read_file" | "edit_file" | "write_file" | "patch_file") {
            continue;
        }
        let args: Value = serde_json::from_str(tc["function"]["arguments"].as_str().unwrap_or("")).unwrap_or(Value::Null);
        let Some(path) = args["path"].as_str().map(str::trim).filter(|s| !s.is_empty()) else { continue };
        let result: Value = results
            .get(tc["id"].as_str().unwrap_or(""))
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or(Value::Null);
        // "바뀌지 않음" 응답은 내용이 없다 — 앞선 실제 읽기를 본다.
        if name == "read_file" && result["note"].as_str().is_some_and(|n| n.starts_with("file_unchanged")) {
            continue;
        }
        let key = path.replace('\\', "/").to_lowercase();
        if !seen.insert(key.clone()) {
            continue;
        }
        let whole = crate::tools::whole_number(&args["offset"]).unwrap_or(0) <= 1 && args["limit"].is_null();
        if name == "read_file"
            && whole
            && result["content"].is_string()
            && result["truncated"] == false
            && result["artifactId"].is_null()
        {
            intact.insert(key);
        }
    }
    intact
}

pub fn collect_recent_touched_files(history: &[Value], max_files: usize) -> Vec<String> {
    if max_files == 0 {
        return Vec::new();
    }
    let tool_results = tool_result_contents(history);
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for msg in history.iter().rev() {
        if msg["role"] != "assistant" {
            continue;
        }
        let Some(calls) = msg["tool_calls"].as_array() else { continue };
        for tc in calls.iter().rev() {
            let name = tc["function"]["name"].as_str().unwrap_or("");
            let norm = crate::tools::normalize_tool_name(name);
            if !matches!(norm.as_str(), "read_file" | "edit_file" | "write_file" | "patch_file") {
                continue;
            }
            let call_id = tc["id"].as_str().unwrap_or("");
            if let Some(res_txt) = tool_results.get(call_id) {
                if res_txt.contains("\"ok\":false")
                    || res_txt.contains("\"ok\": false")
                    || res_txt.contains("Permission denied")
                {
                    continue;
                }
            }
            let raw_args = tc["function"]["arguments"].as_str().unwrap_or("");
            let Ok(parsed) = serde_json::from_str::<Value>(raw_args) else { continue };
            let Some(path) = parsed["path"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
                continue;
            };
            let key = path.replace('\\', "/").to_lowercase();
            if seen.insert(key) {
                out.push(path.to_string());
                if out.len() >= max_files {
                    return out;
                }
            }
        }
    }
    out
}

/// 압축 직후 복원할 최근 파일에 쓸 토큰 예산 `(파일당, 합계)` — 창의 **남은 여유의 4분의 1** 까지만, 그리고 예전
/// 상한(5,000 / 50,000)을 넘지 않는다. 고정 50,000 이면 8K~32K 창에서 복원만으로 다음 요청이 창을 넘는다 (plan/41 Q-11).
pub fn post_compact_restore_budget(window: u32, max_output: Option<u32>, used_tokens: u64) -> (u64, u64) {
    let free = (window as u64)
        .saturating_sub(max_output.unwrap_or(0) as u64)
        .saturating_sub(used_tokens);
    let total = (free / 4).min(50_000);
    (total.min(5_000), total)
}

/// plan/03 §3.5-2: 최근 작업 파일들을 디스크에서 최신 상태로 읽어 `<system-reminder>` 텍스트로
/// 조립한다(파일당 최대 `per_file_max_tokens`, 합계 최대 `total_max_tokens`, 바이너리/부재 제외).
pub fn build_post_compact_file_restore_text(
    cwd: &std::path::Path,
    paths: &[String],
    per_file_max_tokens: u64,
    total_max_tokens: u64,
) -> Option<String> {
    if paths.is_empty() || per_file_max_tokens == 0 || total_max_tokens == 0 {
        return None;
    }
    let mut sections = Vec::new();
    let mut used_tokens = 0u64;
    for rel in paths {
        if used_tokens >= total_max_tokens {
            break;
        }
        let abs = crate::tools::resolve(cwd, rel);
        let Ok(meta) = std::fs::metadata(&abs) else { continue };
        if !meta.is_file() || meta.len() == 0 || meta.len() > 2 * 1024 * 1024 {
            continue;
        }
        let Ok(raw) = std::fs::read(&abs) else { continue };
        // 바이너리 파일 제외 (앞 8KB 내 NUL 바이트 존재 시 건너뜀)
        let probe_len = raw.len().min(8192);
        if raw[..probe_len].contains(&0) {
            continue;
        }
        let Ok(decoded) = crate::tools::decode_file_with_meta(&raw) else { continue };
        if decoded.lossy {
            continue;
        }
        let remaining_budget = total_max_tokens.saturating_sub(used_tokens);
        let file_cap_tokens = per_file_max_tokens.min(remaining_budget);
        if file_cap_tokens < 32 {
            break;
        }
        let mut max_chars = (file_cap_tokens.saturating_mul(4)) as usize;
        let mut snippet: String = decoded.text.chars().take(max_chars).collect();
        // 4글자=1토큰은 영문에만 맞다 — 한글 등은 추정 토큰이 예산에 들 때까지 더 줄인다(CTX-08).
        loop {
            let tok = estimate_tokens(&snippet);
            if tok <= file_cap_tokens {
                break;
            }
            max_chars = ((max_chars as u64).saturating_mul(file_cap_tokens) / tok) as usize;
            snippet = snippet.chars().take(max_chars).collect();
        }
        if snippet.len() < decoded.text.len() {
            snippet.push_str("\n…(post-compact file restore truncated)");
        }
        let tok = estimate_tokens(&snippet);
        used_tokens = used_tokens.saturating_add(tok);
        sections.push(format!("### File: {rel}\n```\n{snippet}\n```"));
    }
    if sections.is_empty() {
        return None;
    }
    Some(format!(
        "<system-reminder>\n[Post-Compact Recent Working Files — restored from disk so you do not need to re-read them]\n\n{}\n</system-reminder>",
        sections.join("\n\n")
    ))
}

/// plan2 P2-17: 요약으로 사라지면 모델이 다시 알아낼 수 없는 것 — 읽어 둔 스킬 본문과 맡겨 둔 작업 id.
/// 압축 **전에** 모은다. 값은 `(tool_call_id, 내용)`.
#[derive(Default)]
pub struct CarryState {
    skills: Vec<(String, String)>,
    workers: Vec<(String, String)>,
}

const CARRY_SKILL_CHARS: usize = 5_000;

pub fn collect_carry_state(history: &[Value]) -> CarryState {
    let skill_calls: std::collections::HashSet<&str> = history
        .iter()
        .filter_map(|m| m["tool_calls"].as_array())
        .flatten()
        .filter(|tc| crate::tools::normalize_tool_name(tc["function"]["name"].as_str().unwrap_or("")) == "skill_lookup")
        .filter_map(|tc| tc["id"].as_str())
        .collect();
    let mut state = CarryState::default();
    for message in history.iter().filter(|m| m["role"] == "tool") {
        let (Some(call), Some(content)) = (message["tool_call_id"].as_str(), message["content"].as_str()) else { continue };
        if skill_calls.contains(call) {
            state.skills.push((call.to_string(), content.to_string()));
        } else if content.contains("\"running\"") {
            let result: Value = serde_json::from_str(content).unwrap_or(Value::Null);
            if let (Some(id), Some("running")) = (result["id"].as_str(), result["status"].as_str()) {
                state.workers.push((call.to_string(), id.to_string()));
            }
        }
    }
    state
}

/// 압축 뒤 대화에서 **없어진 것만** 다시 싣는 글. `worker_line` 은 지금의 작업 상태 한 줄(모르는 id 는 `None`).
pub fn carry_state_text(
    state: &CarryState,
    history: &[Value],
    todos: &[Value],
    worker_line: impl Fn(&str) -> Option<String>,
    max_chars: usize,
) -> Option<String> {
    let kept = tool_result_contents(history);
    let lost = |call: &str, content: Option<&str>| match (kept.get(call), content) {
        (Some(now), Some(before)) => now != before,
        (now, _) => now.is_none(),
    };
    let mut sections = Vec::new();
    let todo_call_kept = history
        .iter()
        .filter_map(|m| m["tool_calls"].as_array())
        .flatten()
        .any(|tc| tc["function"]["name"].as_str() == Some("todo_write"));
    if !todo_call_kept && todos.iter().any(|t| t["status"] != "completed") {
        let lines: Vec<String> = todos
            .iter()
            .map(|t| format!("- [{}] {}", t["status"].as_str().unwrap_or("pending"), crate::tools::todo_text(t)))
            .collect();
        sections.push(format!("### Todo list\n{}", lines.join("\n")));
    }
    let workers: Vec<String> = state
        .workers
        .iter()
        .filter(|(call, _)| lost(call, None))
        .filter_map(|(_, id)| worker_line(id))
        .collect();
    if !workers.is_empty() {
        sections.push(format!("### Tasks you delegated (read results with background_output; do not start them again)\n{}", workers.join("\n")));
    }
    let mut used: usize = sections.iter().map(|s| s.chars().count()).sum();
    // 최근에 읽은 스킬부터.
    for (_, content) in state.skills.iter().rev().filter(|(call, content)| lost(call, Some(content))) {
        let room = max_chars.saturating_sub(used).min(CARRY_SKILL_CHARS);
        if room < 200 {
            break;
        }
        let body: String = content.chars().take(room).collect();
        used += body.chars().count();
        sections.push(format!("### Skill loaded earlier\n{body}"));
    }
    if sections.is_empty() {
        return None;
    }
    Some(format!("<system-reminder>\n[Post-Compact State — kept across the summary]\n\n{}\n</system-reminder>", sections.join("\n\n")))
}

/// 압축 직후 `history`의 첫 비-시스템 `user` 메시지에 최근 파일 복원 `<system-reminder>`를
/// 병합한다(strict chat template 의 role 교대 규칙을 깨지 않도록 별도 user 메시지를 추가하지 않음).
pub fn inject_post_compact_files_into_history(history: &mut Vec<Value>, reminder: &str) -> bool {
    if reminder.trim().is_empty() {
        return false;
    }
    let sys_count = history.iter().take_while(|m| m["role"] == "system").count();
    if let Some(first_user) = history[sys_count..].iter_mut().find(|m| m["role"] == "user") {
        if let Some(arr) = first_user["content"].as_array_mut() {
            arr.push(json!({ "type": "text", "text": format!("\n\n{reminder}") }));
            return true;
        }
        let existing = first_user["content"].as_str().unwrap_or("");
        let combined = if existing.is_empty() {
            reminder.to_string()
        } else {
            format!("{existing}\n\n{reminder}")
        };
        first_user["content"] = json!(combined);
        return true;
    }
    false
}

/// 수동 `/compact` 실행용 즉시 컨텍스트 압축 — 예산 초과 여부와 무관하게
/// 오래된 도구 결과 절단 및 오래된 대화 턴 요약 압축을 1회 수행한다.
/// 반환: `(압축 여부, 압축 전 토큰, 압축 후 토큰, 안내 문구)`.
pub fn manual_compact(compactor: &ContextCompactor, history: &mut Vec<Value>) -> (bool, u64, u64, String) {
    manual_compact_with_budget(compactor, history, 0, 1.0)
}

pub fn manual_compact_with_budget(
    compactor: &ContextCompactor,
    history: &mut Vec<Value>,
    tools_tokens: u64,
    calibration_ratio: f64,
) -> (bool, u64, u64, String) {
    use crate::p18_compact::{can_compact_safely, find_safe_retain_boundary, CompactMessage};

    let cal_ratio = calibration_ratio.clamp(0.5, 6.0);
    let calc_total = |msgs: &[Value]| -> u64 {
        ((compactor.total_tokens(msgs) as f64) * cal_ratio).ceil() as u64 + tools_tokens
    };
    let before_tokens = calc_total(history);
    let sys_count = history.iter().take_while(|m| m["role"] == "system").count();
    if history.len() <= sys_count {
        return (false, before_tokens, before_tokens, crate::i18n::tr("압축할 대화 이력이 없습니다.", "There is no conversation history to compact."));
    }

    let mut compacted = false;
    let mut notes: Vec<String> = Vec::new();

    // 1단계: 최신 도구 결과를 제외한 오래된 큰 도구 결과를 즉시 절단한다.
    let stage1_compactor = ContextCompactor::new(CompactConfig {
        budget_tokens: 0,
        max_tool_result_chars: compactor.config.max_tool_result_chars,
    });
    let truncated_body = stage1_compactor.compact(&history[sys_count..]);
    let mut stage1_cand = history[..sys_count].to_vec();
    stage1_cand.extend(truncated_body);
    let after_s1 = calc_total(&stage1_cand);
    if after_s1 < before_tokens {
        *history = stage1_cand;
        compacted = true;
        notes.push(crate::i18n::tr(&format!("도구 출력 절단 ({before_tokens}→{after_s1} tok)"), &format!("Trimmed tool output ({before_tokens}→{after_s1} tok)")));
    }

    // 2단계: 선행 system 과 최근 안전 경계만 남기고 오래된 대화 턴을 추출 요약으로 압축한다.
    let current_tokens = calc_total(history);
    let body = &history[sys_count..];
    if body.len() > 2 {
        let min_retain = if body.len() > 6 { 4 } else { 2 };
        let msgs: Vec<CompactMessage> = body.iter().map(to_compact_message).collect();
        let retain = find_safe_retain_boundary(&msgs, min_retain);
        if retain < body.len() && can_compact_safely(&msgs, retain) {
            let split_at = body.len().saturating_sub(retain);
            let dropped: Vec<Value> = body[..split_at].to_vec();
            let kept: Vec<Value> = body[split_at..].to_vec();
            let (summary, checked) = extractive_summary_parts(&dropped, compactor.summary_max_tokens);
            let gate = crate::compact_quality::SummaryQualityGate::default();
            let original_text: String = dropped
                .iter()
                .map(|m| m["content"].as_str().unwrap_or(""))
                .collect::<Vec<_>>()
                .join("\n");
            if let crate::compact_quality::QualityVerdict::Pass = gate.check(&original_text, &checked) {
                let candidate = assemble_compacted_history(&history[..sys_count], &kept, &summary);
                let after_s2 = calc_total(&candidate);
                if after_s2 < current_tokens {
                    *history = candidate;
                    compacted = true;
                    notes.push(crate::i18n::tr(&format!("{}건 요약 압축 (보류 {}건 · {current_tokens}→{after_s2} tok)", dropped.len(), retain), &format!("Summarised {} message(s) (kept {} · {current_tokens}→{after_s2} tok)", dropped.len(), retain)));
                }
            }
        }
    }

    // 3단계: 여전히 예산 초과이거나 이력이 1~2턴뿐이라 요약 못 했지만 거대한 메시지가 있으면 직접 축소한다.
    let after_s2 = calc_total(history);
    let msg_budget = compactor.config.budget_tokens.saturating_sub(tools_tokens).max(512);
    if after_s2 > compactor.config.budget_tokens
        && shrink_oversized_entries(history, sys_count, compactor, msg_budget, cal_ratio)
    {
        let after_s3 = calc_total(history);
        compacted = true;
        notes.push(crate::i18n::tr(&format!("과대 항목 압축 ({after_s2}→{after_s3} tok)"), &format!("Shrank oversized entries ({after_s2}→{after_s3} tok)")));
    }

    let after_tokens = calc_total(history);
    let note = if notes.is_empty() {
        if history.len() <= sys_count + 1 && after_tokens <= compactor.config.budget_tokens {
            return (false, before_tokens, after_tokens, crate::i18n::tr("압축할 이전 대화가 충분하지 않습니다.", "Not enough earlier conversation to compact."));
        }
        if after_tokens > compactor.config.budget_tokens {
            crate::i18n::tr(&format!("예산 초과 상태 ({after_tokens} tok / 예산 {})", compactor.config.budget_tokens), &format!("Over budget ({after_tokens} tok / budget {})", compactor.config.budget_tokens))
        } else {
            crate::i18n::tr(&format!("이미 간결한 상태 ({after_tokens} tok)"), &format!("Already compact ({after_tokens} tok)"))
        }
    } else {
        notes.join(" / ")
    };
    (compacted, before_tokens, after_tokens, note)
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

fn is_synthetic_user_prefix(text: &str) -> bool {
    let t = text.trim_start();
    t.starts_with(crate::p9_runtime::ANCHOR_PREFIX)
        || t.starts_with("[Context:")
        || t.starts_with("[Memory")
        || t.starts_with("[Todo Continuation]")
        || t.starts_with("[Incomplete Response Recovery]")
        || t.starts_with("[Empty Response Recovery]")
        || t.starts_with("[Auto Continue]")
        || t.starts_with("[Completion Verification Failed]")
}

/// 요약 메시지와 보존(`kept`) 구간을 합칠 때 연속 `user` 역할이 생기지 않도록 보정한다.
fn assemble_compacted_history(sys_prefix: &[Value], kept: &[Value], summary: &str) -> Vec<Value> {
    let mut candidate = sys_prefix.to_vec();
    if kept.first().and_then(|m| m["role"].as_str()) == Some("user") {
        let mut merged = kept[0].clone();
        if let Some(arr) = merged["content"].as_array_mut() {
            arr.insert(0, json!({ "type": "text", "text": format!("{summary}\n\n---") }));
        } else {
            let existing = merged["content"].as_str().unwrap_or("");
            let combined = if existing.is_empty() {
                summary.to_string()
            } else {
                format!("{summary}\n\n---\n{existing}")
            };
            merged["content"] = json!(combined);
        }
        candidate.push(merged);
        candidate.extend(kept[1..].iter().cloned());
    } else {
        candidate.push(summary_message(summary));
        candidate.extend(kept.iter().cloned());
    }
    candidate
}

/// 압축된 구간을 한 덩어리 요약으로 줄인다 — 원본 `extractive_compact` 의 추출 방식.
///
/// 요약 예산을 **원본 길이의 12%** 로 잡는다 — `SummaryQualityGate` 의 커버리지 하한(0.1)을
/// 정식으로 통과하게 하기 위해서다. 게이트 기준을 낮춰서 통과시키는 것은 압축 품질을
/// 약화시키는 것이므로 쓰지 않는다.
/// 최초 사용자 목표(`body[0]` 등의 첫 실제 `user` 메시지)와 후속 `user` 지시는
/// 큰 도구 출력에 밀려 40자로 잘리지 않도록 우선 예산을 배정한다.
/// shortcut: 4자/토큰 근사(`estimate_tokens`) 기준으로 산정한 비율 — 실제 토큰화로 압축을
/// 재설계할 때 이 비율을 다시 계산해야 한다.
fn extractive_summary(messages: &[Value]) -> String {
    extractive_summary_capped(messages, 20_000)
}

/// RC5-2(실행 QA 5차): 원 요청 원문 블록의 표식. 첫 압축이 원 요청 앞부분(최소 800자)을 이 블록에
/// 그대로 넣고, 이후 압축은 블록을 **다시 요약하지 않고 그대로 옮긴다**. 예전엔 요약 메시지 자체가
/// `ANCHOR_PREFIX` 로 시작해 다음 압축에서 "합성 메시지"(40자)로 분류됐고, 압축이 거듭되면 원 요청이
/// 사라진 채 "Original request" 머리말만 남았다.
const ORIGINAL_REQUEST_OPEN: &str = "<original-request>\n";
const ORIGINAL_REQUEST_CLOSE: &str = "\n</original-request>\n";

/// 이전 압축 요약(앵커)이 지니고 온 원 요청 원문.
fn carried_original_request(messages: &[Value]) -> Option<String> {
    messages
        .iter()
        .filter(|m| m["role"].as_str() == Some("user"))
        .find_map(|m| {
            let c = m["content"].as_str()?;
            if !c.trim_start().starts_with(crate::p9_runtime::ANCHOR_PREFIX) {
                return None;
            }
            let start = c.find(ORIGINAL_REQUEST_OPEN)? + ORIGINAL_REQUEST_OPEN.len();
            let end = start + c[start..].find(ORIGINAL_REQUEST_CLOSE)?;
            Some(c[start..end].to_string())
        })
}

/// 앵커 메시지에서 원 요청 블록을 뺀 나머지 — 블록은 따로 옮기므로 비례 추출에서 다시 자르지 않는다.
fn without_original_block(text: &str) -> std::borrow::Cow<'_, str> {
    let Some(start) = text.find(ORIGINAL_REQUEST_OPEN) else {
        return std::borrow::Cow::Borrowed(text);
    };
    match text[start..].find(ORIGINAL_REQUEST_CLOSE) {
        Some(rel) => {
            let end = start + rel + ORIGINAL_REQUEST_CLOSE.len();
            std::borrow::Cow::Owned(format!("{}{}", &text[..start], &text[end..]))
        }
        None => std::borrow::Cow::Borrowed(text),
    }
}

fn extractive_summary_capped(messages: &[Value], summary_max_tokens: u64) -> String {
    extractive_summary_parts(messages, summary_max_tokens).0
}

/// 추출 요약 `(전체 앵커 텍스트, 품질 게이트 검사용 본문)`. 검사용 본문에는 고정 머리말
/// (`ANCHOR_PREFIX` · "이전 대화 N건 압축" 줄)이 빠진다 — 머리말만으로 `min_chars` 를 넘겨
/// 내용이 비어도 통과하던 문제(33차 QA)를 막는다.
fn extractive_summary_parts(messages: &[Value], summary_max_tokens: u64) -> (String, String) {
    let total_chars: usize = messages
        .iter()
        .map(|m| m["content"].as_str().unwrap_or("").chars().count())
        .sum();
    let total_bytes: usize = messages
        .iter()
        .map(|m| m["content"].as_str().unwrap_or("").len())
        .sum();
    let first_real_user_idx = messages.iter().position(|m| {
        m["role"].as_str() == Some("user")
            && !is_synthetic_user_prefix(m["content"].as_str().unwrap_or(""))
    });
    // 원 요청: 이전 압축이 옮겨 온 원문이 있으면 그대로, 없으면(첫 압축) 첫 실제 user 메시지.
    let mut original_request = carried_original_request(messages);
    let original_idx = if original_request.is_none() { first_real_user_idx } else { None };
    let max_chars = (summary_max_tokens.clamp(500, 100_000) as usize).saturating_mul(4);
    let budget = ((total_chars as f64 * 0.14) as usize).max(400).min(max_chars);
    let mut out = String::new();
    for (idx, m) in messages.iter().enumerate() {
        let role = m["role"].as_str().unwrap_or("?");
        let raw = m["content"].as_str().unwrap_or("");
        let text_owned = if role == "user" { without_original_block(raw) } else { std::borrow::Cow::Borrowed(raw) };
        let text: &str = &text_owned;
        let msg_chars = text.chars().count();
        if msg_chars == 0 {
            continue;
        }
        let prop_share = if total_chars > 0 {
            ((budget as f64) * (msg_chars as f64 / total_chars as f64)).round() as usize
        } else {
            0
        };
        let min_share = if Some(idx) == first_real_user_idx {
            800.min(msg_chars)
        } else if role == "user" && !is_synthetic_user_prefix(text) {
            240.min(msg_chars)
        } else {
            40.min(msg_chars)
        };
        // 메시지 길이 비율대로 요약 예산을 배분하되, 최초/후속 사용자 지시는 우선 보존한다.
        let share = prop_share.max(min_share).min(msg_chars);
        let head: String = text.chars().take(share).collect();
        if Some(idx) == original_idx {
            // 원 요청은 아래 원문 블록에 한 번만 싣는다(중복으로 예산을 쓰지 않는다).
            original_request = Some(head);
            out.push_str("user: (original request — preserved verbatim above)\n");
            continue;
        }
        out.push_str(&format!("{role}: {head}\n"));
    }
    let original_block = original_request
        .map(|o| format!("{ORIGINAL_REQUEST_OPEN}{o}{ORIGINAL_REQUEST_CLOSE}"))
        .unwrap_or_default();
    let full = format!(
        "{}{}이전 대화 {}건 압축 — 각 메시지의 비례 요약 추출(원본 {}B의 ~14%).\n{}",
        crate::p9_runtime::ANCHOR_PREFIX,
        original_block,
        messages.len(),
        total_bytes,
        out
    );
    let checked = if original_block.is_empty() { out } else { format!("{original_block}{out}") };
    (full, checked)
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

    /// RC5-2(실행 QA 5차): 압축을 여러 번 거듭해도 원 요청 원문(최소 800자)이 글자 그대로 남는다.
    #[test]
    fn rc5_2_original_request_survives_repeated_compaction_verbatim() {
        let marker = "ORIGINAL-REQUEST-MARKER-7f3a";
        let original = format!("{marker} please refactor the parser. {}", "detail ".repeat(200));
        let preserved: String = original.chars().take(800).collect();
        let filler = |tag: usize| {
            vec![
                json!({ "role": "assistant", "content": format!("working on step {tag} {}", "z".repeat(6000)) }),
                json!({ "role": "user", "content": format!("follow-up {tag}") }),
                json!({ "role": "assistant", "content": format!("answer {tag} {}", "y".repeat(6000)) }),
            ]
        };
        let mut history = vec![json!({ "role": "system", "content": "sys" }), json!({ "role": "user", "content": original.clone() })];
        history.extend(filler(0));
        for round in 1..=4 {
            let body = history[1..].to_vec();
            let (dropped, kept) = body.split_at(body.len() - 1);
            let summary = extractive_summary_capped(dropped, 20_000);
            assert!(summary.starts_with(crate::p9_runtime::ANCHOR_PREFIX));
            assert!(
                summary.contains(&preserved),
                "round {round}: the original request must stay verbatim, got: {}",
                summary.chars().take(300).collect::<String>()
            );
            history = assemble_compacted_history(&history[..1], kept, &summary);
            history.extend(filler(round));
        }
        // 앵커는 원문을 한 번만 싣는다(라운드마다 겹겹이 감싸지 않는다).
        let anchor = history[1]["content"].as_str().unwrap_or("");
        assert_eq!(anchor.matches(marker).count(), 1, "{}", anchor.chars().take(400).collect::<String>());
        assert_eq!(carried_original_request(&history).as_deref(), Some(preserved.as_str()));
    }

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

    /// CTX-04: 설정·서버 창보다 큰 학습 창은 쓰지 않는다(작은 학습 창은 그대로 이긴다).
    #[test]
    fn a_learned_window_larger_than_the_configured_one_is_ignored() {
        let c = ContextCompactor::new(CompactConfig::default());
        let mut reg = crate::p11_runtime::ContextWindowRegistry::new();
        assert!(reg.observe(&key(), 200_000, 10));
        let opts = PreflightOptions { window_configured: true, ..Default::default() };
        let mut h = big_history(2);
        let g = preflight_gate_with_options(&c, &mut h, &mut reg, &key(), 20, 8_192, 2_048, &opts);
        assert_eq!(g.window, 8_192);
    }

    /// CTX-08: 파일 복원은 글자 수가 아니라 추정 토큰으로 자른다.
    #[test]
    fn restored_korean_files_stay_inside_the_token_budget() {
        let dir = std::env::temp_dir().join(format!("connect-compact-ko-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("ko.txt"), "가나다라".repeat(1_000)).unwrap();
        let text = build_post_compact_file_restore_text(&dir, &["ko.txt".to_string()], 200, 1_000).unwrap();
        assert!(estimate_tokens(&text) <= 300, "{}", estimate_tokens(&text));
        assert!(text.contains("truncated"));
        let _ = std::fs::remove_dir_all(&dir);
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

    /// `big_history`와 같지만 각 턴의 도구 호출이 실제 운영 형태(`function.name`/
    /// `function.arguments` JSON 문자열)의 `read_file`이라 `read_file_call_paths`로
    /// 경로를 역추적할 수 있다 — 라운드마다 다른 경로(`file{i}.txt`)를 써서 "오래된 것은
    /// 퇴거되고 최신 것은 보존된다"를 구분해 확인한다.
    fn big_history_with_read_file(turns: usize) -> Vec<Value> {
        let mut v = vec![json!({ "role": "user", "content": "시작 요청" })];
        for i in 0..turns {
            v.push(json!({
                "role": "assistant",
                "content": format!("{i}: {}", "y".repeat(4000)),
                "tool_calls": [{
                    "id": format!("t{i}"),
                    "type": "function",
                    "function": {
                        "name": "read_file",
                        "arguments": json!({ "path": format!("file{i}.txt") }).to_string(),
                    }
                }]
            }));
            v.push(json!({ "role": "tool", "tool_call_id": format!("t{i}"), "content": format!("{i}: {}", "x".repeat(8000)) }));
        }
        v
    }

    /// plan/02 §B.3(2026-12-06): 압축이 오래된 `read_file` 결과를 지우면(절단이든 요약
    /// 압축으로 통째로 drop 이든) 그 경로가 `evicted_read_paths`에 나와야 한다 — 그래야
    /// 호출부가 `FileReadCache`를 퇴거시켜, 모델이 다시 읽으려 할 때 캐시가 거짓으로
    /// "안 바뀜"을 돌려주지 않는다. 가장 최근 턴은 `compact()`/`shrink_*`가 항상 보존하는
    /// 대상이라 퇴거 목록에 들어가면 안 된다.
    #[test]
    fn preflight_gate_reports_evicted_read_file_paths_but_keeps_the_newest_intact() {
        let c = ContextCompactor::new(CompactConfig::default());
        let mut reg = crate::p11_runtime::ContextWindowRegistry::new();
        // 학습 창을 아주 작게 만들면(예: 1500) 3단계(`shrink_oversized_entries`)까지 밀려
        // "최신 도구 결과"도 깎인다(그 단계는 의도적으로 최신 것도 깎는다) — 그래서 기본
        // 창(128,000)을 그대로 써서 1단계만으로 예산을 맞추는 덜 극단적인 상황을 만든다.
        let mut h = big_history_with_read_file(40);
        let g = preflight_gate(&c, &mut h, &mut reg, &key(), 20, DEFAULT_WINDOW_TOKENS, 8192);
        assert!(g.compacted, "압축이 실행돼야 한다: {}", g.note);
        assert!(
            g.evicted_read_paths.contains(&"file0.txt".to_string()),
            "오래된 read_file 결과는 퇴거 목록에 있어야 한다: {:?}",
            g.evicted_read_paths
        );
        assert!(
            !g.evicted_read_paths.contains(&"file39.txt".to_string()),
            "가장 최근 read_file 결과는 보존돼야 한다: {:?}",
            g.evicted_read_paths
        );
    }

    #[test]
    fn preflight_gate_reports_no_evicted_paths_when_nothing_is_compacted() {
        let c = ContextCompactor::new(CompactConfig::default());
        let mut reg = crate::p11_runtime::ContextWindowRegistry::new();
        let mut h = big_history_with_read_file(2);
        let g = preflight_gate(&c, &mut h, &mut reg, &key(), 1, DEFAULT_WINDOW_TOKENS, 8192);
        assert!(!g.compacted);
        assert!(g.evicted_read_paths.is_empty(), "{:?}", g.evicted_read_paths);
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

    /// qwen-code 비교조사(2026-12-05, plan/03 §3.4) — `count_value_tokens`(Value 트리를
    /// 직접 훑는 제로-할당 추정)가 예전 `estimate_tokens(&v.to_string())` 방식과 같은
    /// 자릿수(order of magnitude)로 나오는지, 그리고 긴 대화에서 `total_tokens`가 매번
    /// 전체를 문자열로 만들지 않고도 합리적인 값을 내는지 확인한다.
    #[test]
    fn count_value_tokens_matches_the_order_of_magnitude_of_full_serialization() {
        let m = json!({ "role": "user", "content": "Hello, world! This is a test message with some content." });
        let direct = count_value_tokens(&m);
        let via_serialize = estimate_tokens(&m.to_string());
        let ratio = direct as f64 / via_serialize.max(1) as f64;
        assert!(
            ratio > 0.5 && ratio < 2.0,
            "제로-할당 추정({direct})이 전체 직렬화 추정({via_serialize})과 자릿수가 다르다"
        );
    }

    #[test]
    fn base64_media_blocks_count_as_a_flat_estimate() {
        let b64 = "A".repeat(1_000_000);
        let anthropic = json!({ "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": b64 } });
        let openai = json!({ "type": "image_url", "image_url": { "url": format!("data:image/png;base64,{b64}") } });
        assert_eq!(count_value_tokens(&anthropic), IMAGE_BLOCK_TOKENS);
        assert_eq!(count_value_tokens(&openai), IMAGE_BLOCK_TOKENS);
        let stray = json!({ "output": format!("data:image/png;base64,{b64}") });
        assert!(count_value_tokens(&stray) < 3_000);
        // 이미지가 아닌 data: 문자열과 텍스트 출처 문서는 글자 수대로 센다.
        let blob = json!({ "output": format!("data:application/octet-stream;base64,{b64}") });
        assert!(count_value_tokens(&blob) > 100_000);
        let text_doc = json!({ "type": "document", "source": { "type": "text", "data": "x".repeat(400_000) } });
        assert!(count_value_tokens(&text_doc) > 50_000);
        let b64_doc = json!({ "type": "document", "source": { "type": "base64", "data": b64 } });
        assert_eq!(count_value_tokens(&b64_doc), IMAGE_BLOCK_TOKENS);
    }

    // plan_skydive P0: 살아 있는 스크린샷 표지는 이미지 한 장으로, 생략된 표지는 글자로만 센다.
    #[test]
    fn live_screenshot_marker_counts_as_an_image() {
        use crate::desktop::image_store::{marker, put};
        let id = put("image/png", "AAAA".into(), 1440, 810);
        let msg = json!({ "role": "user", "content": marker(&id, 1440, 810) });
        assert!(count_value_tokens(&msg) >= IMAGE_BLOCK_TOKENS);
    }

    #[test]
    fn retired_marker_counts_as_text_only() {
        let msg = json!({ "role": "user", "content": crate::desktop::image_store::RETIRED });
        assert!(count_value_tokens(&msg) < IMAGE_BLOCK_TOKENS);
    }

    #[test]
    fn total_tokens_does_not_serialize_large_histories_and_stays_consistent_after_shrinking() {
        let compactor = ContextCompactor::new(CompactConfig {
            budget_tokens: 50_000,
            max_tool_result_chars: 2_000,
        });
        let mut messages = vec![json!({ "role": "system", "content": "sys" })];
        for i in 0..50 {
            messages.push(json!({ "role": "user", "content": format!("question {i}") }));
            messages.push(json!({
                "role": "tool",
                "content": "x".repeat(5_000),
                "tool_call_id": format!("tc{i}"),
            }));
        }
        let before = compactor.total_tokens(&messages);
        let mut msgs_mut = messages.clone();
        let changed = shrink_oversized_entries(&mut msgs_mut, 1, &compactor, 10_000, 1.0);
        assert!(changed, "큰 도구 결과가 있으니 축소가 일어나야 한다");
        let after = compactor.total_tokens(&msgs_mut);
        assert!(after < before, "축소 후 토큰 추정치가 줄어야 한다: {before} -> {after}");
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
        let cal = TokenCalibration { ratio: 0.87, samples: 5, key_digest: "abc".into(), ..Default::default() };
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
            summary_max_tokens: 20_000,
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
            summary_max_tokens: 20_000,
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
            summary_max_tokens: 20_000,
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
            summary_max_tokens: 20_000,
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
            summary_max_tokens: 20_000,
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

    #[test]
    fn gate_proactively_compacts_on_default_window_when_over_budget_and_preserves_system() {
        let c = ContextCompactor::new(CompactConfig {
            budget_tokens: 4_000,
            max_tool_result_chars: 1_000,
        });
        let mut reg = crate::p11_runtime::ContextWindowRegistry::new();
        let mut h = vec![json!({ "role": "system", "content": "You are Connect Code system prompt." })];
        h.extend(big_history(12));
        let before_tokens = c.total_tokens(&h);
        assert!(before_tokens > 4_000);
        let g = preflight_gate(&c, &mut h, &mut reg, &key(), 1, DEFAULT_WINDOW_TOKENS, 8192);
        assert_eq!(g.window_source, "default");
        assert!(g.compacted, "기본 창에서도 compactAtTokens 예산을 넘으면 선제 압축이 실행돼야 한다");
        assert!(g.total_tokens < before_tokens, "압축 후 토큰이 감소해야 한다");
        assert_eq!(h[0]["role"], "system", "history[0] system 메시지는 반드시 보존돼야 한다");
        assert_eq!(h[0]["content"], "You are Connect Code system prompt.");
    }

    #[test]
    fn gate_compacts_skewed_large_tool_outputs_without_quality_rollback() {
        let c = ContextCompactor::new(CompactConfig {
            budget_tokens: 4_000,
            max_tool_result_chars: 1_500,
        });
        let mut reg = crate::p11_runtime::ContextWindowRegistry::new();
        let mut h = vec![
            json!({ "role": "system", "content": "sys" }),
            json!({ "role": "user", "content": "시작" }),
            json!({ "role": "assistant", "content": "읽을게요", "tool_calls": [{ "id": "tbig", "name": "read_file", "input": {} }] }),
            json!({ "role": "tool", "tool_call_id": "tbig", "content": "Z".repeat(60_000) }),
        ];
        for i in 0..15 {
            h.push(json!({ "role": "user", "content": format!("질문 {i}") }));
            h.push(json!({ "role": "assistant", "content": format!("답변 {i}") }));
        }
        let before_tokens = c.total_tokens(&h);
        let g = preflight_gate(&c, &mut h, &mut reg, &key(), 1, DEFAULT_WINDOW_TOKENS, 8192);
        assert!(g.compacted, "편중된 대형 도구 출력도 요약 품질 게이트 거부 없이 압축돼야 한다");
        assert!(g.total_tokens < before_tokens);
        assert_eq!(h[0]["role"], "system");
    }

    /// plan/03 §3.5(2026-12-05): 예전 `ContextCompactor::compact()`는 트리거를 넘기면 "마지막
    /// 하나만 빼고 과대한 것은 전부" 고정 크기로 깎았다 — 가장 오래된 것 하나만 깎아도 목표치
    /// 아래로 떨어지는 상황에서도 나머지까지 불필요하게 깎아, 다음 턴들이 다시 읽어야 할 내용을
    /// 과도하게 지웠다. `shrink_oldest_tool_results_to_watermark`는 목표치 아래로 떨어지는
    /// 즉시 멈춰 더 최근(아직 안 건드린) 도구 결과는 그대로 남긴다.
    #[test]
    fn stage1_stops_as_soon_as_the_watermark_is_reached_and_leaves_newer_tool_results_untouched() {
        let c = ContextCompactor::new(CompactConfig { budget_tokens: 0, max_tool_result_chars: 1_500 });
        // 혼자서도 목표치(55% of 20_000 = 11_000 tok)를 넘기는 대형 도구 결과 하나만 깎아도
        // 충분한데, 그 뒤에 "아직 안 건드려도 되는" 과대 도구 결과를 하나 더 둔다.
        let body = vec![
            json!({ "role": "assistant", "content": "a", "tool_calls": [{ "id": "t0", "name": "x", "input": {} }] }),
            json!({ "role": "tool", "tool_call_id": "t0", "content": "A".repeat(80_000) }),
            json!({ "role": "assistant", "content": "b", "tool_calls": [{ "id": "t1", "name": "x", "input": {} }] }),
            json!({ "role": "tool", "tool_call_id": "t1", "content": "B".repeat(20_000) }),
        ];
        let (out, changed) = c.shrink_oldest_tool_results_to_watermark(&body, 11_000);
        assert!(changed);
        assert!(
            out[1]["content"].as_str().unwrap().len() < 2_000,
            "가장 오래된 과대 도구 결과는 깎여야 한다"
        );
        assert_eq!(
            out[3]["content"].as_str().unwrap().len(),
            20_000,
            "목표치에 이미 도달했다면 그 다음(더 최근) 도구 결과까지 불필요하게 깎으면 안 된다"
        );
    }

    /// plan/03 §3.5(2026-12-05) 히스테리시스: Stage1이 트리거 임계치(78%)가 아니라 더 낮은
    /// 목표치(`target_ratio`, 55%)까지 한 번에 깎아 두므로, 압축 직후 대화가 조금 더 자라나도
    /// 곧바로 다시 압축이 걸리지 않아야 한다(=KV-캐시 프리픽스가 여러 턴 동안 안정적으로 유지됨).
    ///
    /// Stage2(요약 압축)는 `body.len() > 2`일 때만 시도하므로, 이 시험은 `body`(system 뒤)를
    /// 딱 2개(`assistant` 툴콜 + `tool` 결과)로 둬서 Stage2가 끼어들지 않고 Stage1 만 작동하는
    /// 상황을 만든다 — 그래야 이 변경이 실제로 어떤 값을 만드는지 섞이지 않고 확인된다.
    #[test]
    fn stage1_compaction_leaves_headroom_so_a_small_follow_up_turn_does_not_recompact() {
        // 실제 운영 경로(agent.rs::make_compactor)처럼 `budget_tokens`를 명시 설정하지 않고
        // 창 비율(`trigger_ratio`=78%)에서 유도되게 둔다 — 그래야 `target_ratio`(55%) 기반
        // 목표치와 같은 창을 기준으로 비례해, 둘 사이에 실제 운영과 같은 비율의 여유가 생긴다.
        let c = ContextCompactor::new(CompactConfig {
            budget_tokens: 0,
            max_tool_result_chars: 1_500,
        });
        let small_window = 20_000u32;
        let mut reg = crate::p11_runtime::ContextWindowRegistry::new();
        let mut h = vec![
            json!({ "role": "system", "content": "sys" }),
            json!({
                "role": "assistant", "content": "읽을게요",
                "tool_calls": [{ "id": "t0", "name": "read_file", "input": {} }]
            }),
            json!({ "role": "tool", "tool_call_id": "t0", "content": "Z".repeat(90_000) }),
        ];

        let g1 = preflight_gate(&c, &mut h, &mut reg, &key(), 1, small_window, 8192);
        assert!(g1.compacted, "첫 호출은 압축이 걸려야 한다");
        let after_stage1 = h.clone();
        let after_stage1_tokens = c.total_tokens(&after_stage1);
        // target_ratio(55%)*window(20_000) = 11_000 쪽으로 떨어져야 한다 — trigger_ratio(78%)
        // 쪽인 ~15_600 에 바로 붙어 있으면 안 된다.
        assert!(
            after_stage1_tokens < 13_000,
            "Stage1 이 trigger_ratio 가 아니라 더 낮은 target_ratio 까지 깎아야 한다 (실제: {after_stage1_tokens})"
        );

        // target_ratio(55%) 와 trigger_ratio(78%) 사이의 여유 안에 들어가는 만큼만 더 보낸다
        // — 예전처럼 트리거 임계치에 바로 붙어 있었다면 이 정도 증가로도 다시 압축이 걸렸을
        // 것이다(이 테스트를 고치기 전 로직으로 되돌려 보면 실제로 다시 압축된다).
        for i in 0..4 {
            h.push(json!({ "role": "user", "content": format!("후속 질문 {i}: {}", "x".repeat(400)) }));
            h.push(json!({ "role": "assistant", "content": format!("후속 답변 {i}: {}", "y".repeat(400)) }));
        }
        let g2 = preflight_gate(&c, &mut h, &mut reg, &key(), 2, small_window, 8192);
        assert!(!g2.compacted, "압축 직후 생긴 여유(target_ratio) 덕에 작은 증가로는 다시 압축되지 않아야 한다");
        // Stage1 이 이미 깎아 둔 도구 결과 내용은 그대로여야 한다(KV-캐시 프리픽스 안정).
        for (a, b) in after_stage1.iter().zip(h.iter()) {
            assert_eq!(a, b, "이미 압축된 앞부분이 다시 변이되면 안 된다");
        }
    }

    #[test]
    fn manual_compact_shrinks_history_and_preserves_system_and_tool_pairs() {
        let c = ContextCompactor::new(CompactConfig {
            budget_tokens: 200_000,
            max_tool_result_chars: 1_000,
        });
        let mut h = vec![json!({ "role": "system", "content": "You are Connect Code." })];
        h.extend(big_history(8));
        let before = c.total_tokens(&h);
        let (ok, b_tok, a_tok, note) = manual_compact(&c, &mut h);
        assert!(ok, "수동 /compact 는 예산과 무관하게 압축을 수행해야 함 (note={note})");
        assert_eq!(b_tok, before);
        assert!(a_tok < b_tok);
        assert_eq!(h[0]["role"], "system");
        assert_eq!(h[0]["content"], "You are Connect Code.");
        for (i, m) in h.iter().enumerate().skip(1) {
            if m["role"] == "tool" {
                let id = m["tool_call_id"].as_str().unwrap();
                assert!(
                    h[..i].iter().any(|x| x["tool_calls"].as_array().map(|a| a.iter().any(|tc| tc["id"] == id)).unwrap_or(false)),
                    "orphan tool result {id} 발생"
                );
            }
        }
    }

    #[test]
    fn compact_preserves_initial_goal_and_avoids_consecutive_user_roles() {
        let c = ContextCompactor::new(CompactConfig {
            budget_tokens: 3_500,
            max_tool_result_chars: 1_500,
        });
        let mut reg = crate::p11_runtime::ContextWindowRegistry::new();
        let goal = "MULTI_STEP_GOAL_UNIQUE_MARKER: 1) inspect src, 2) fix all callers, 3) update tests and run verification until everything passes cleanly.";
        let mut h = vec![
            json!({ "role": "system", "content": "sys" }),
            json!({ "role": "user", "content": format!("{goal} {}", "extra context ".repeat(35)) }),
            json!({ "role": "assistant", "content": "working", "tool_calls": [{ "id": "t1", "name": "read_file", "input": {} }] }),
            json!({ "role": "tool", "tool_call_id": "t1", "content": "X".repeat(25_000) }),
        ];
        // Add enough turns so retain boundary falls on a `role: "user"` message!
        for i in 0..8 {
            h.push(json!({ "role": "user", "content": format!("후속 질문 {i}: {}", "세부 설명 ".repeat(20)) }));
            h.push(json!({ "role": "assistant", "content": format!("답변 {i}: {}", "진행 내용 ".repeat(20)) }));
        }
        let g = preflight_gate(&c, &mut h, &mut reg, &key(), 1, DEFAULT_WINDOW_TOKENS, 8192);
        assert!(g.compacted, "압축이 실행돼야 함");
        // No consecutive `user` messages anywhere!
        for pair in h.windows(2) {
            assert!(
                !(pair[0]["role"] == "user" && pair[1]["role"] == "user"),
                "압축 후 연속 user 메시지가 생기면 안 됨: {:?} -> {:?}",
                pair[0]["content"],
                pair[1]["content"]
            );
        }
        let joined: String = h
            .iter()
            .filter_map(|m| m["content"].as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            joined.contains("MULTI_STEP_GOAL_UNIQUE_MARKER")
                && joined.contains("update tests and run verification"),
            "초기 사용자 목표가 40자로 잘리지 않고 보존돼야 함: {joined}"
        );
    }

    #[test]
    fn numeric_csv_single_turn_compacts_below_window_with_tools_budget() {
        let c = ContextCompactor::new(CompactConfig {
            budget_tokens: 4_000,
            max_tool_result_chars: 1_500,
        });
        let mut reg = crate::p11_runtime::ContextWindowRegistry::new();
        let big_csv: String = (0..10_000).map(|i| format!("{i},{},{}", i * 2, i * 3)).collect::<Vec<_>>().join("\n");
        let mut h = vec![
            json!({ "role": "system", "content": "sys" }),
            json!({ "role": "user", "content": big_csv }),
        ];
        let opts = PreflightOptions {
            tools_tokens: 1_500,
            calibration_ratio: 1.0,
            window_configured: true,
            window_from_server: false,
            compaction_enabled: true,
            trigger_ratio: 0.78,
            target_ratio: 0.55,
            summary_circuit_open: false,
        };
        let g = preflight_gate_with_options(&c, &mut h, &mut reg, &key(), 1, 8_192, 2_048, &opts);
        assert!(g.compacted, "single oversized numeric turn must compact");
        assert!(g.total_tokens <= 8_192, "compacted total {} should fit window", g.total_tokens);
    }

    #[test]
    fn window_from_server_marks_source_as_server() {
        let c = ContextCompactor::new(CompactConfig::default());
        let mut reg = crate::p11_runtime::ContextWindowRegistry::new();
        let mut h = vec![json!({ "role": "user", "content": "hello" })];
        let opts = PreflightOptions {
            window_configured: true,
            window_from_server: true,
            ..Default::default()
        };
        let g = preflight_gate_with_options(&c, &mut h, &mut reg, &key(), 1, 8_192, 2_048, &opts);
        assert_eq!(g.window_source, "server");
        assert_eq!(g.verdict, "send");
    }

    /// 큰 창에서 옛 도구 결과를 덜어 내는 상황 — `old_chars` 짜리 결과 하나와 줄지 않는 긴 글, 최근 결과 6개.
    fn trim_case(old_chars: usize, text_chars: usize) -> Vec<Value> {
        let mut h = vec![
            json!({ "role": "system", "content": "sys" }),
            json!({ "role": "user", "content": "ORIGINAL_GOAL_MARKER: fix the parser" }),
            json!({ "role": "assistant", "content": "a", "tool_calls": [{ "id": "old", "function": { "name": "bash", "arguments": "{}" } }] }),
            json!({ "role": "tool", "tool_call_id": "old", "content": "z".repeat(old_chars) }),
            json!({ "role": "assistant", "content": "t".repeat(text_chars) }),
            json!({ "role": "user", "content": "go on" }),
        ];
        for i in 0..6 {
            h.push(json!({ "role": "assistant", "content": "r", "tool_calls": [{ "id": format!("r{i}"), "function": { "name": "bash", "arguments": "{}" } }] }));
            h.push(json!({ "role": "tool", "tool_call_id": format!("r{i}"), "content": "k".repeat(3_000) }));
        }
        h
    }

    fn trim_round(h: &mut Vec<Value>, summarizer: Option<&mut dyn CompactSummarizer>) -> PreflightGate {
        let c = ContextCompactor::new(CompactConfig { budget_tokens: 0, max_tool_result_chars: 1_500 });
        let mut reg = crate::p11_runtime::ContextWindowRegistry::new();
        let opts = PreflightOptions { window_configured: true, ..Default::default() };
        // 창 100,000 · 시작 78,000 · 목표 55,000.
        complete_without_waiting(preflight_gate_async(&c, h, &mut reg, &key(), 1, 100_000, 8_192, &opts, summarizer))
    }

    fn good_summary() -> ScriptedSummarizer {
        scripted(vec![Ok("The parser module was inspected and the failing tokenizer branch was found; the next step is the fix.".to_string())])
    }

    /// 실사용(2026-12-24): 202,327 → 188,238 처럼 조금만 자르면 캐시만 깨져 서버가 18만 토큰을 다시 읽었고,
    /// 몇 턴 뒤 또 깨졌다. 목표까지 못 줄이면 요약까지 간다 — 이때 최근 도구 결과는 자르기 전 그대로 남는다.
    #[test]
    fn a_trim_that_misses_the_target_goes_on_to_the_summary_and_keeps_recent_results_whole() {
        let mut h = trim_case(60_000, 260_000);
        let mut s = good_summary();
        let g = trim_round(&mut h, Some(&mut s));
        assert_eq!(s.calls, 1, "{}", g.note);
        assert!(g.full_compacted && g.summary_succeeded, "{}", g.note);
        assert!(g.total_tokens < 55_000, "{}", g.total_tokens);
        let recent: Vec<usize> = h.iter().filter(|m| m["role"] == "tool").map(|m| m["content"].as_str().unwrap().len()).collect();
        assert!(!recent.is_empty() && recent.iter().all(|&n| n == 3_000), "{recent:?}");
    }

    #[test]
    fn a_trim_that_reaches_the_target_stops_there() {
        let mut h = trim_case(200_000, 120_000);
        let mut s = good_summary();
        let g = trim_round(&mut h, Some(&mut s));
        assert!(g.compacted && !g.full_compacted, "{}", g.note);
        assert_eq!(s.calls, 0);
        assert!(g.total_tokens <= 55_000);
    }

    /// 모델 요약을 못 쓰면 추출 요약은 손실이 크다 — 여유가 절반 이상 생겼으면 자른 채로 두고, 거의 못 줄였을 때만 넘어간다.
    #[test]
    fn without_a_model_summary_only_a_poor_trim_falls_through_to_extraction() {
        let mut roomy = trim_case(100_000, 235_000); // → 약 6만
        let g = trim_round(&mut roomy, None);
        assert!(g.compacted && !g.full_compacted, "{} ({})", g.note, g.total_tokens);
        let mut poor = trim_case(40_000, 280_000); // → 약 7만 1천
        let g = trim_round(&mut poor, None);
        assert!(g.full_compacted, "{} ({})", g.note, g.total_tokens);
    }

    /// 요약 중에 사용자가 멈추면, 자른 대화로도 보낼 수 있는 한 추출 요약으로 바꾸지 않는다.
    #[test]
    fn stopping_an_optional_summary_keeps_the_trimmed_conversation() {
        let mut h = trim_case(60_000, 260_000);
        let count = h.len();
        let mut s = scripted(vec![Err(SummaryError::Cancelled)]);
        let g = trim_round(&mut h, Some(&mut s));
        assert_eq!(s.calls, 1);
        assert!(g.compacted && !g.full_compacted && !g.summary_attempted, "{}", g.note);
        assert_eq!(h.len(), count);
    }

    #[test]
    fn stage1_protects_recent_four_tools_and_artifact_stubs_before_fallback() {
        let c = ContextCompactor::new(CompactConfig {
            budget_tokens: 0,
            max_tool_result_chars: 1_500,
        });
        let stub = format!("{{\"artifactId\":\"art-1\",\"preview\":\"{}\"}}", "S".repeat(2_000));
        let mut body = vec![
            json!({ "role": "tool", "tool_call_id": "t_stub", "content": stub }),
            json!({ "role": "tool", "tool_call_id": "t_old", "content": "O".repeat(40_000) }),
        ];
        for i in 0..4 {
            body.push(json!({
                "role": "tool",
                "tool_call_id": format!("t_recent_{i}"),
                "content": "R".repeat(3_000),
            }));
        }
        // 오래된 1개(t_old)만 깎으면 4,000 tok 이하(최근 4개 ~3,000 tok + stub ~500 tok)로 도달한다.
        let (out, changed) = c.shrink_oldest_tool_results_to_watermark(&body, 5_000);
        assert!(changed);
        assert!(out[0]["content"].as_str().unwrap().contains("\"artifactId\":\"art-1\""), "artifact stub must not be truncated");
        assert!(out[1]["content"].as_str().unwrap().len() < 2_000, "oldest non-stub tool must shrink");
        for i in 0..4 {
            assert_eq!(
                out[2 + i]["content"].as_str().unwrap().len(),
                3_000,
                "recent 4 tool results must remain protected when watermark is reached"
            );
        }
    }

    #[test]
    fn compact_circuit_breaker_opens_at_threshold_and_resets_on_success() {
        let mut cb = CompactCircuitBreaker::default();
        assert!(!cb.is_open());
        cb.record_failure();
        cb.record_failure();
        assert!(!cb.is_open());
        cb.record_failure();
        assert!(cb.is_open(), "3 consecutive failures must open circuit breaker");
        cb.record_success();
        assert!(!cb.is_open(), "manual/summary success must reset circuit breaker");
    }

    struct ScriptedSummarizer {
        replies: Vec<Result<String, SummaryError>>,
        calls: usize,
    }

    impl CompactSummarizer for ScriptedSummarizer {
        fn summarize<'a>(
            &'a mut self,
            _dropped: &'a [Value],
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<String, SummaryError>> + 'a>> {
            let reply = self
                .replies
                .get(self.calls)
                .cloned()
                .unwrap_or_else(|| Err(SummaryError::Failed("scripted failure".into())));
            self.calls += 1;
            Box::pin(async move { reply })
        }
    }

    fn scripted(replies: Vec<Result<String, SummaryError>>) -> ScriptedSummarizer {
        ScriptedSummarizer { replies, calls: 0 }
    }

    /// Stage 1 이 손댈 도구 결과가 없어 Stage 2 가 반드시 도는 긴 텍스트 대화.
    fn long_text_history() -> Vec<Value> {
        let mut h = vec![
            json!({ "role": "system", "content": "sys" }),
            json!({ "role": "user", "content": "ORIGINAL_GOAL_MARKER: refactor the parser module" }),
        ];
        for i in 0..20 {
            h.push(json!({ "role": "assistant", "content": format!("step {i}: {}", "a".repeat(800)) }));
            h.push(json!({ "role": "user", "content": format!("continue {i} {}", "b".repeat(800)) }));
        }
        h
    }

    /// 에이전트 루프와 같은 순서 — 브레이커 상태로 옵션을 만들고, 결과로 브레이커를 갱신한다.
    fn preflight_round(
        h: &mut Vec<Value>,
        cb: &mut CompactCircuitBreaker,
        s: &mut ScriptedSummarizer,
    ) -> PreflightGate {
        let c = ContextCompactor::new(CompactConfig {
            budget_tokens: 2_000,
            max_tool_result_chars: 1_500,
        });
        let mut reg = crate::p11_runtime::ContextWindowRegistry::new();
        let opts = PreflightOptions {
            window_configured: true,
            summary_circuit_open: cb.is_open(),
            ..Default::default()
        };
        let g = complete_without_waiting(preflight_gate_async(
            &c,
            h,
            &mut reg,
            &key(),
            1,
            8_192,
            2_048,
            &opts,
            Some(s as &mut dyn CompactSummarizer),
        ));
        if g.summary_attempted {
            if g.summary_succeeded {
                cb.record_success();
            } else {
                cb.record_failure();
            }
        }
        g
    }

    #[test]
    fn three_consecutive_llm_summary_failures_open_the_breaker_and_stop_llm_calls() {
        let mut cb = CompactCircuitBreaker::default();
        let mut s = scripted(vec![]);
        for round in 1..=3 {
            let mut h = long_text_history();
            let g = preflight_round(&mut h, &mut cb, &mut s);
            assert!(g.summary_attempted && !g.summary_succeeded, "round {round}: {}", g.note);
            assert!(g.full_compacted, "round {round}: extractive fallback must still compact: {}", g.note);
            assert_eq!(s.calls, round);
        }
        assert!(cb.is_open(), "3 consecutive LLM failures must open the breaker");
        let mut h = long_text_history();
        let g = preflight_round(&mut h, &mut cb, &mut s);
        assert_eq!(s.calls, 3, "an open breaker must not call the summary model again");
        assert!(!g.summary_attempted);
        // 노트는 UI 언어를 따른다 (43차 QA) — 어느 언어든 같은 사실을 말해야 한다.
        assert!(g.note.contains("서킷 브레이커 열림") || g.note.contains("circuit breaker open"), "{}", g.note);
        assert!(g.full_compacted, "open breaker still compacts via extraction: {}", g.note);
    }

    #[test]
    fn llm_summary_success_after_two_failures_resets_the_breaker_and_keeps_the_original_request() {
        let mut cb = CompactCircuitBreaker::default();
        let body = "The user wants the parser refactored; steps 0-11 renamed tokens and fixed tests.";
        let mut s = scripted(vec![
            Err(SummaryError::Failed("HTTP 500".into())),
            Err(SummaryError::Failed("timeout".into())),
            Ok(body.to_string()),
        ]);
        for _ in 0..2 {
            let mut h = long_text_history();
            preflight_round(&mut h, &mut cb, &mut s);
        }
        assert_eq!(cb.consecutive_failures, 2);
        let mut h = long_text_history();
        let g = preflight_round(&mut h, &mut cb, &mut s);
        assert!(g.summary_succeeded && g.full_compacted, "{}", g.note);
        assert_eq!(cb.consecutive_failures, 0, "LLM summary success must reset the counter");
        let joined: String = h.iter().filter_map(|m| m["content"].as_str()).collect::<Vec<_>>().join("\n");
        assert!(joined.contains(body), "LLM summary must be in history");
        assert!(joined.contains("ORIGINAL_GOAL_MARKER"), "original request must be carried verbatim");
        assert!(g.note.contains("LLM 요약 압축") || g.note.contains("with the model"), "{}", g.note);
    }

    #[test]
    fn manual_compact_success_closes_an_open_breaker_so_llm_summary_is_tried_again() {
        let mut cb = CompactCircuitBreaker::default();
        let mut s = scripted(vec![]);
        for _ in 0..3 {
            let mut h = long_text_history();
            preflight_round(&mut h, &mut cb, &mut s);
        }
        assert!(cb.is_open());
        let c = ContextCompactor::new(CompactConfig {
            budget_tokens: 2_000,
            max_tool_result_chars: 1_500,
        });
        let mut h = long_text_history();
        let (did, ..) = manual_compact(&c, &mut h);
        assert!(did, "manual /compact must succeed on a long history");
        cb.record_success();
        assert!(!cb.is_open());
        let mut h = long_text_history();
        preflight_round(&mut h, &mut cb, &mut s);
        assert_eq!(s.calls, 4, "after manual compact the summary model is tried again");
    }

    #[test]
    fn cancelled_llm_summary_is_not_counted_and_short_reply_is_a_failure() {
        let mut cb = CompactCircuitBreaker::default();
        let mut s = scripted(vec![Err(SummaryError::Cancelled), Ok("ok".to_string())]);
        let mut h = long_text_history();
        let g = preflight_round(&mut h, &mut cb, &mut s);
        assert!(!g.summary_attempted, "user abort must not count against the breaker");
        assert!(g.full_compacted, "cancelled summary still falls back to extraction");
        assert_eq!(cb.consecutive_failures, 0);
        let mut h = long_text_history();
        let g = preflight_round(&mut h, &mut cb, &mut s);
        assert!(g.summary_attempted && !g.summary_succeeded, "{}", g.note);
        assert_eq!(cb.consecutive_failures, 1);
    }

    #[test]
    fn extractive_quality_check_ignores_the_fixed_header_so_empty_content_is_rejected() {
        let empty = vec![
            json!({ "role": "assistant", "content": "" }),
            json!({ "role": "assistant", "content": "" }),
        ];
        let (full, checked) = extractive_summary_parts(&empty, 4_000);
        assert!(full.len() > 20, "the anchor header alone is longer than min_chars");
        let gate = crate::compact_quality::SummaryQualityGate::default();
        assert!(
            matches!(gate.check("", &checked), crate::compact_quality::QualityVerdict::Reject(_)),
            "empty dropped content must not pass the quality gate on the header alone"
        );
        let real = vec![json!({ "role": "assistant", "content": "renamed the tokenizer and fixed three failing tests" })];
        let (_, checked) = extractive_summary_parts(&real, 4_000);
        let original = real[0]["content"].as_str().unwrap();
        assert!(matches!(gate.check(original, &checked), crate::compact_quality::QualityVerdict::Pass));
    }

    #[test]
    fn llm_summary_request_has_no_tools_and_caps_the_transcript() {
        let mut dropped = vec![json!({ "role": "user", "content": "GOAL_HEAD" })];
        for _ in 0..50 {
            dropped.push(json!({ "role": "tool", "tool_call_id": "t", "content": "x".repeat(5_000) }));
        }
        dropped.push(json!({ "role": "assistant", "content": "LAST_STEP" }));
        let msgs = llm_summary_request(&dropped, 10_000, 300);
        assert_eq!(msgs.len(), 2);
        assert!(msgs[0]["content"].as_str().unwrap().starts_with(LLM_SUMMARY_SYSTEM_HEAD));
        let user = msgs[1]["content"].as_str().unwrap();
        assert!(user.chars().count() < 10_200, "transcript must be capped: {}", user.chars().count());
        assert!(user.contains("GOAL_HEAD") && user.contains("LAST_STEP"), "head and tail are kept");
    }

    /// plan/41 Q-11: 복원 예산은 창의 남은 여유 안에 있고, 넓은 창에서는 예전 상한 그대로다.
    #[test]
    fn post_compact_restore_budget_stays_inside_the_free_window() {
        // 8K 창: 답 예약 2K, 이미 5K → 남은 약 1.1K 의 4분의 1.
        let (per, total) = post_compact_restore_budget(8_192, Some(2_048), 5_000);
        assert!(total <= (8_192 - 2_048 - 5_000) / 4 && per <= total, "{per} {total}");
        // 이미 창을 넘었으면 0 — 복원하지 않는다.
        assert_eq!(post_compact_restore_budget(8_192, Some(2_048), 9_000), (0, 0));
        // 16K 창에 5K 사용 중이어도 합계는 남은 여유(≈ 9K)의 4분의 1 안.
        let (_, total) = post_compact_restore_budget(16_384, Some(2_048), 5_000);
        assert!(total <= (16_384 - 2_048 - 5_000) / 4);
        // 넓은 창은 예전 상한(5,000 / 50,000).
        assert_eq!(post_compact_restore_budget(261_744, Some(20_000), 10_000), (5_000, 50_000));
        // 답 예약을 모르면(None) 0 으로 본다.
        assert_eq!(post_compact_restore_budget(100_000, None, 0), (5_000, 25_000));
    }

    #[test]
    fn post_compact_file_restore_collects_recent_text_files_and_skips_binary_or_failed() {
        let dir = std::env::temp_dir().join(format!("connect-compact-restore-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.rs"), "fn alpha() {}\n").unwrap();
        std::fs::write(dir.join("b.rs"), "fn beta() {}\n").unwrap();
        std::fs::write(dir.join("bin.dat"), b"\x00\x01\x02binary").unwrap();

        let history = vec![
            json!({ "role": "system", "content": "sys" }),
            json!({ "role": "user", "content": "work" }),
            json!({
                "role": "assistant",
                "content": "",
                "tool_calls": [
                    { "id": "c1", "type": "function", "function": { "name": "read_file", "arguments": "{\"path\":\"a.rs\"}" } },
                    { "id": "c2", "type": "function", "function": { "name": "read_file", "arguments": "{\"path\":\"bin.dat\"}" } },
                    { "id": "c3", "type": "function", "function": { "name": "edit_file", "arguments": "{\"path\":\"b.rs\"}" } },
                    { "id": "c4", "type": "function", "function": { "name": "read_file", "arguments": "{\"path\":\"fail.rs\"}" } }
                ]
            }),
            json!({ "role": "tool", "tool_call_id": "c1", "content": "{\"ok\":true}" }),
            json!({ "role": "tool", "tool_call_id": "c2", "content": "{\"ok\":true}" }),
            json!({ "role": "tool", "tool_call_id": "c3", "content": "{\"ok\":true}" }),
            json!({ "role": "tool", "tool_call_id": "c4", "content": "{\"ok\":false,\"error\":\"not found\"}" }),
        ];

        let recent = collect_recent_touched_files(&history, 5);
        assert_eq!(recent, vec!["b.rs".to_string(), "bin.dat".to_string(), "a.rs".to_string()]);
        let reminder = build_post_compact_file_restore_text(&dir, &recent, 5_000, 50_000)
            .expect("must build restore reminder");
        assert!(reminder.contains("fn alpha()"));
        assert!(reminder.contains("fn beta()"));
        assert!(!reminder.contains("bin.dat"), "binary files must be skipped");
        assert!(!reminder.contains("fail.rs"), "failed reads must be excluded");

        let mut compacted = vec![
            json!({ "role": "system", "content": "sys" }),
            json!({ "role": "user", "content": "[summary]" }),
        ];
        assert!(inject_post_compact_files_into_history(&mut compacted, &reminder));
        assert_eq!(compacted.len(), 2, "must not break role alternation by appending a second user turn");
        assert!(compacted[1]["content"].as_str().unwrap().contains("Post-Compact Recent Working Files"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn f05_cjk_tool_result_compaction_uses_char_count_and_never_expands() {
        let comp = ContextCompactor::new(CompactConfig {
            budget_tokens: 1,
            max_tool_result_chars: 1800,
            ..CompactConfig::default()
        });
        // 한글 1000자(3000바이트)는 글자 수 기준 상한(1800) 이하이고 head/tail(1500)보다 짧아 팽창하지 않는다.
        let cjk_1000 = "가".repeat(1000);
        let msgs = vec![
            json!({ "role": "user", "content": "hi" }),
            json!({ "role": "tool", "tool_call_id": "t1", "content": cjk_1000 }),
            json!({ "role": "tool", "tool_call_id": "t2", "content": "latest" }),
        ];
        let shrunk = comp.compact(&msgs);
        assert_eq!(shrunk[1]["content"].as_str().unwrap().chars().count(), 1000);

        // 한글 3000자는 정상적으로 축소되고 3000자→1500자로 기록된다.
        let cjk_3000 = "나".repeat(3000);
        let msgs2 = vec![
            json!({ "role": "user", "content": "hi" }),
            json!({ "role": "tool", "tool_call_id": "t1", "content": cjk_3000 }),
            json!({ "role": "tool", "tool_call_id": "t2", "content": "latest" }),
        ];
        let shrunk2 = comp.compact(&msgs2);
        let out = shrunk2[1]["content"].as_str().unwrap();
        assert!(out.contains("3000자→1500자"), "{out}");
        assert!(out.chars().count() < 1600, "{}", out.chars().count());
    }

    #[test]
    fn the_time_trigger_needs_a_known_time_and_a_long_enough_gap() {
        assert!(!evaluate_time_based_trigger(0, 100_000, 60), "시각을 모르면 발동하지 않는다");
        assert!(!evaluate_time_based_trigger(1, 100_000, 0), "간격 0 은 끔");
        assert!(!evaluate_time_based_trigger(100_000, 100_000 + 59 * 60, 60));
        assert!(evaluate_time_based_trigger(100_000, 100_000 + 60 * 60, 60));
        assert!(!evaluate_time_based_trigger(200_000, 100_000, 60), "시계가 뒤로 간 경우");
    }

    #[test]
    fn a_long_pause_clears_old_tool_results_but_keeps_the_pairs_and_the_originals() {
        let call = |id: &str, name: &str, args: &str| json!({ "role": "assistant", "content": "", "tool_calls": [ { "id": id, "type": "function", "function": { "name": name, "arguments": args } } ] });
        let result = |id: &str, content: String| json!({ "role": "tool", "tool_call_id": id, "content": content });
        let mut history = vec![
            json!({ "role": "system", "content": "s" }),
            call("a", "read_file", "{\"path\":\"src/a.rs\"}"),
            result("a", "x".repeat(2_000)),
            call("b", "bash", "{}"),
            result("b", json!({ "truncated": true, "artifactId": "art-bash-1", "head": "y".repeat(900) }).to_string()),
            call("c", "bash", "{}"),
            result("c", "short".into()),
            call("d", "bash", "{}"),
            result("d", "z".repeat(2_000)),
        ];
        let mut saved = Vec::new();
        let (changed, evicted) = time_based_microcompact(&mut history, 1, &mut |tool, text| {
            saved.push((tool.to_string(), text.len()));
            Some("art-new".to_string())
        });
        assert!(changed);
        assert_eq!(evicted, vec!["src/a.rs".to_string()]);
        assert_eq!(saved, vec![("read_file".to_string(), 2_000)], "이미 보관한 봉투와 짧은 결과는 다시 보관하지 않는다");
        assert!(history[2]["content"].as_str().unwrap().contains("art-new"));
        assert!(history[4]["content"].as_str().unwrap().contains("art-bash-1"));
        assert_eq!(history[6]["content"], "short");
        assert_eq!(history[8]["content"].as_str().unwrap().len(), 2_000, "최근 것은 남긴다");
        assert_eq!(history[2]["tool_call_id"], "a");
        let again = time_based_microcompact(&mut history, 1, &mut |_, _| panic!("이미 비운 것은 다시 만지지 않는다"));
        assert!(!again.0);
    }

    #[test]
    fn a_result_that_cannot_be_saved_is_not_cleared() {
        let mut history = vec![json!({ "role": "tool", "tool_call_id": "a", "content": "x".repeat(2_000) })];
        assert!(!time_based_microcompact(&mut history, 0, &mut |_, _| None).0);
        assert_eq!(history[0]["content"].as_str().unwrap().len(), 2_000);
    }

    /// T5: 이미 게이트된 봉투를 비울 때 짧은 미리 보기를 남긴다 — 보관 파일이 정리돼 없어졌으면 이것만 남는다.
    #[test]
    fn t5_a_cleared_envelope_keeps_a_short_preview() {
        let envelope = json!({
            "truncated": true,
            "artifactId": "art-bash-gone",
            "head": format!("HEAD-{}", "h".repeat(5_000)),
            "tail": format!("{}-TAIL", "t".repeat(20_000)),
        })
        .to_string();
        let mut history = vec![json!({ "role": "tool", "tool_call_id": "a", "content": envelope })];
        let (changed, _) = time_based_microcompact(&mut history, 0, &mut |_, _| panic!("이미 보관한 것은 다시 보관하지 않는다"));
        assert!(changed);
        let cleared = history[0]["content"].as_str().unwrap();
        assert!(cleared.contains("art-bash-gone"), "{cleared}");
        assert!(cleared.contains("HEAD-") && cleared.contains("-TAIL"), "{cleared}");
        assert!(cleared.len() < 2_000, "{}", cleared.len());
        assert!(!time_based_microcompact(&mut history, 0, &mut |_, _| None).0, "한 번만 비운다");
    }

    #[test]
    fn only_a_whole_and_still_current_read_counts_as_kept() {
        let call = |id: &str, name: &str, args: &str| json!({ "role": "assistant", "content": "", "tool_calls": [{ "id": id, "function": { "name": name, "arguments": args } }] });
        let result = |id: &str, body: &str| json!({ "role": "tool", "tool_call_id": id, "content": body });
        let whole = r#"{"content":"x","truncated":false}"#;
        let history = vec![
            call("1", "read_file", r#"{"path":"a.rs"}"#),
            result("1", whole),
            call("2", "read_file", r#"{"path":"b.rs","offset":5}"#),
            result("2", whole),
            call("3", "read_file", r#"{"path":"c.rs"}"#),
            result("3", whole),
            call("4", "edit_file", r#"{"path":"c.rs"}"#),
            result("4", r#"{"ok":true}"#),
            call("5", "read_file", r#"{"path":"d.rs"}"#),
            result("5", r#"{"truncated":true,"artifactId":"z"}"#),
            call("6", "read_file", r#"{"path":"a.rs"}"#),
            result("6", r#"{"note":"file_unchanged: previously read content is still in context"}"#),
        ];
        let kept = intact_full_read_paths(&history);
        assert_eq!(kept.into_iter().collect::<Vec<_>>(), ["a.rs"]);
    }

    #[test]
    fn state_lost_to_the_summary_is_carried_over_once() {
        let before = vec![
            json!({ "role": "assistant", "content": "", "tool_calls": [
                { "id": "s1", "function": { "name": "skill_lookup", "arguments": "{}" } },
                { "id": "w1", "function": { "name": "worker_task", "arguments": "{}" } },
            ] }),
            json!({ "role": "tool", "tool_call_id": "s1", "content": "SKILL BODY" }),
            json!({ "role": "tool", "tool_call_id": "w1", "content": r#"{"id":"abc","status":"running"}"# }),
        ];
        let state = collect_carry_state(&before);
        let todos = [json!({ "title": "ship it", "status": "in_progress" })];
        let line = |id: &str| Some(format!("- {id} [completed] job"));
        // 그대로 남아 있으면 할 일 목록만(그 호출은 여기 없다).
        let kept = carry_state_text(&state, &before, &todos, line, 10_000).unwrap();
        assert!(kept.contains("ship it") && !kept.contains("SKILL BODY") && !kept.contains("abc"));
        let lost = carry_state_text(&state, &[json!({ "role": "user", "content": "요약" })], &todos, line, 10_000).unwrap();
        assert!(lost.contains("SKILL BODY") && lost.contains("abc [completed]"));
        assert!(carry_state_text(&CarryState::default(), &before, &[], line, 10_000).is_none());
    }

    #[test]
    fn the_fork_summary_keeps_the_prefix_and_never_doubles_a_user_turn() {
        let history = vec![json!({ "role": "system", "content": "s" }), json!({ "role": "tool", "tool_call_id": "t", "content": "r" })];
        let forked = fork_summary_request(&history, 300);
        assert_eq!(&forked[..2], &history[..]);
        assert!(forked[2]["content"].as_str().unwrap().starts_with(LLM_SUMMARY_SYSTEM_HEAD));
        let history = vec![json!({ "role": "system", "content": "s" }), json!({ "role": "user", "content": "do it" })];
        let forked = fork_summary_request(&history, 300);
        assert_eq!(forked.len(), 2);
        assert!(forked[1]["content"].as_str().unwrap().starts_with("do it\n\n"));
    }
}
