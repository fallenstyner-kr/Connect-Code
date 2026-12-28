//! C5·D1 — 원본 `src/config/schema.ts` 의 전체 스키마 + 검증기(순수판).
//!
//! - **SettingsSchema** — 핵심 12개 키 + 서브-섹션(runtime·contextWindow·compaction·contextStore) 전체.
//! - **validate** — 타입·범위·열거 검증(원본 `SchemaValidator` 정밀도).
//!
//! 원본의 1897줄 전체 스키마 중 **자기 완결적 핵심 서브-섹션**만 재구현.
//! 각 필드의 min/max/default 는 원본 `schema.ts` 의 상수와 일치.

use serde_json::Value;

// ================================================================ 상수 (원본 schema.ts)

pub const ENGINES: [&str; 2] = ["openai-compat", "anthropic"];
pub const OPERATION_MODES: [&str; 5] = ["plan", "edit", "multi-edit", "run", "auto"];
pub const PERMISSION_MODES: [&str; 3] = ["readOnly", "workspaceWrite", "dangerFullAccess"];
pub const LANGUAGES: [&str; 3] = ["auto", "ko", "en"];
pub const COMPACTION_BLOCKS_MODES: [&str; 2] = ["off", "auto"];
pub const COMPACTION_QUALITY_GATE_MODES: [&str; 2] = ["shadow", "enforce"];
pub const CONTEXT_STORE_STALE_POLICIES: [&str; 3] = ["mark", "reject", "reindex"];

/// 원본 `PROTECT_LAST_MESSAGES` — min 0, max 16, default 4.
pub const PROTECT_LAST_MESSAGES: (u32, u32, u32) = (0, 16, 4);
/// 원본 `COMPACTION_MIN_QUALITY_SCORE` — min 0.5, max 1, default 0.9.
pub const COMPACTION_MIN_QUALITY_SCORE: (f64, f64, f64) = (0.5, 1.0, 0.9);
/// 원본 `COMPACTION_MAX_SUMMARY_RETRIES` — min 0, max 5, default 2.
pub const COMPACTION_MAX_SUMMARY_RETRIES: (u32, u32, u32) = (0, 5, 2);
/// 원본 `COMPACTION_MAX_TIER` — min 1, max 3, default 3.
pub const COMPACTION_MAX_TIER: (u32, u32, u32) = (1, 3, 3);
/// 원본 `COMPACTION_MIN_RANGE_TOKENS` — min 500, max 99999, default 4000.
pub const COMPACTION_MIN_RANGE_TOKENS: (u32, u32, u32) = (500, 99_999, 4_000);
/// 원본 `CONTEXT_STORE_RETENTION_DAYS` — min 0, max 999, default 60.
pub const CONTEXT_STORE_RETENTION_DAYS: (u32, u32, u32) = (0, 999, 60);
/// 원본 `CONTEXT_STORE_RECALL_MAX_BYTES` — min 256, max 16384, default 1536.
pub const CONTEXT_STORE_RECALL_MAX_BYTES: (u32, u32, u32) = (256, 16_384, 1_536);
/// 원본 `CONTEXT_STORE_SEARCH_MAX_TOTAL_TOKENS` — min 200, max 20000, default 2400.
pub const CONTEXT_STORE_SEARCH_MAX_TOTAL_TOKENS: (u32, u32, u32) = (200, 20_000, 2_400);
/// 원본 `CONTEXT_STORE_SEARCH_TOP_K` — min 1, max 20, default 4.
pub const CONTEXT_STORE_SEARCH_TOP_K: (u32, u32, u32) = (1, 20, 4);
/// 원본 `CONTEXT_STORE_SEARCH_MAX_QUERIES` — min 1, max 10, default 5.
pub const CONTEXT_STORE_SEARCH_MAX_QUERIES: (u32, u32, u32) = (1, 10, 5);
/// 원본 `CONTEXT_STORE_RESUME_MAX_BYTES` — min 1024, max 16384, default 3072.
pub const CONTEXT_STORE_RESUME_MAX_BYTES: (u32, u32, u32) = (1_024, 16_384, 3_072);
/// 원본 `CONTEXT_STORE_RESTORE_MAX_BYTES` — min 1024, max 262144, default 16384.
pub const CONTEXT_STORE_RESTORE_MAX_BYTES: (u32, u32, u32) = (1_024, 262_144, 16_384);

// ================================================================ 서브-섹션

/// 원본 `RuntimeSettings` 핵심.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
#[serde(default)]
pub struct RuntimeSchema {
    #[serde(alias = "maxIterations")]
    pub max_iterations: u32,
    #[serde(alias = "autoContinueUntilComplete")]
    pub auto_continue_until_complete: bool,
    #[serde(alias = "maxAutoContinues")]
    pub max_auto_continues: u32,
    #[serde(alias = "stallWarnMs")]
    pub stall_warn_ms: u64,
    #[serde(alias = "streamIdleTimeoutMs")]
    pub stream_idle_timeout_ms: u64,
    #[serde(alias = "firstTokenTimeoutMs")]
    pub first_token_timeout_ms: u64,
    #[serde(alias = "absoluteProviderAttemptTimeoutMs")]
    pub absolute_provider_attempt_timeout_ms: u64,
    #[serde(alias = "maxRunDurationMs")]
    pub max_run_duration_ms: u64,
    #[serde(alias = "iterationDelayMs")]
    pub iteration_delay_ms: u64,
}

impl Default for RuntimeSchema {
    fn default() -> Self {
        RuntimeSchema {
            max_iterations: 198,
            auto_continue_until_complete: true,
            max_auto_continues: 8,
            stall_warn_ms: 15_000,
            stream_idle_timeout_ms: 0,
            first_token_timeout_ms: 300_000,
            absolute_provider_attempt_timeout_ms: 1_800_000,
            max_run_duration_ms: 14_400_000,
            iteration_delay_ms: 1_000,
        }
    }
}

/// 원본 `ContextCompactionSettings` 핵심.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
#[serde(default)]
pub struct CompactionSchema {
    #[serde(alias = "summaryMaxTokens")]
    pub summary_max_tokens: u32,
    #[serde(alias = "timeoutMs")]
    pub timeout_ms: u64,
    #[serde(alias = "protectLastMessages")]
    pub protect_last_messages: u32,
    #[serde(alias = "blocksMode")]
    pub blocks_mode: String,
    #[serde(alias = "qualityGateMode")]
    pub quality_gate_mode: String,
    #[serde(alias = "minQualityScore")]
    pub min_quality_score: f64,
    #[serde(alias = "maxSummaryRetries")]
    pub max_summary_retries: u32,
    #[serde(alias = "maxTier")]
    pub max_tier: u32,
    #[serde(alias = "minRangeTokens")]
    pub min_range_tokens: u32,
}

impl Default for CompactionSchema {
    fn default() -> Self {
        CompactionSchema {
            summary_max_tokens: 4_000,
            timeout_ms: 120_000,
            protect_last_messages: PROTECT_LAST_MESSAGES.2,
            blocks_mode: COMPACTION_BLOCKS_MODES[0].into(),
            quality_gate_mode: COMPACTION_QUALITY_GATE_MODES[0].into(),
            min_quality_score: COMPACTION_MIN_QUALITY_SCORE.2,
            max_summary_retries: COMPACTION_MAX_SUMMARY_RETRIES.2,
            max_tier: COMPACTION_MAX_TIER.2,
            min_range_tokens: COMPACTION_MIN_RANGE_TOKENS.2,
        }
    }
}

/// 원본 `ContextWindowSettings` 핵심.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
#[serde(default)]
pub struct ContextWindowSchema {
    #[serde(alias = "maxTokens")]
    pub max_tokens: u32,
    #[serde(alias = "warnThresholdRatio")]
    pub warn_threshold_ratio: f64,
    #[serde(alias = "autoCompact")]
    pub auto_compact: bool,
    #[serde(alias = "autoCompactOnOverflow")]
    pub auto_compact_on_overflow: bool,
    #[serde(alias = "compactAtTokens")]
    pub compact_at_tokens: u32,
    #[serde(alias = "serverProbe")]
    pub server_probe: bool,
    pub compaction: CompactionSchema,
}

impl Default for ContextWindowSchema {
    fn default() -> Self {
        ContextWindowSchema {
            max_tokens: 128_000,
            warn_threshold_ratio: 0.85,
            auto_compact: true,
            auto_compact_on_overflow: true,
            compact_at_tokens: 128_000,
            server_probe: true,
            compaction: CompactionSchema::default(),
        }
    }
}

/// 원본 `ContextStoreSettings` 핵심.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
#[serde(default)]
pub struct ContextStoreSchema {
    pub enabled: bool,
    #[serde(alias = "retentionDays")]
    pub retention_days: u32,
    #[serde(alias = "resumeMaxBytes")]
    pub resume_max_bytes: u32,
    #[serde(alias = "recallMaxBytes")]
    pub recall_max_bytes: u32,
    #[serde(alias = "stalePolicy")]
    pub stale_policy: String,
    #[serde(alias = "searchMaxTotalTokens")]
    pub search_max_total_tokens: u32,
    #[serde(alias = "searchTopK")]
    pub search_top_k: u32,
    #[serde(alias = "searchMaxQueries")]
    pub search_max_queries: u32,
    #[serde(alias = "restoreMaxBytes")]
    pub restore_max_bytes: u32,
}

impl Default for ContextStoreSchema {
    fn default() -> Self {
        ContextStoreSchema {
            enabled: true,
            retention_days: CONTEXT_STORE_RETENTION_DAYS.2,
            resume_max_bytes: CONTEXT_STORE_RESUME_MAX_BYTES.2,
            recall_max_bytes: CONTEXT_STORE_RECALL_MAX_BYTES.2,
            stale_policy: CONTEXT_STORE_STALE_POLICIES[0].into(),
            search_max_total_tokens: CONTEXT_STORE_SEARCH_MAX_TOTAL_TOKENS.2,
            search_top_k: CONTEXT_STORE_SEARCH_TOP_K.2,
            search_max_queries: CONTEXT_STORE_SEARCH_MAX_QUERIES.2,
            restore_max_bytes: CONTEXT_STORE_RESTORE_MAX_BYTES.2,
        }
    }
}

// ================================================================ 전체 스키마

/// 전체 설정 스키마 — 원본 `schema.ts` 의 자기 완결적 핵심.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
#[serde(default)]
pub struct SettingsSchema {
    pub engine: String,
    pub model: String,
    // E-3(QA 3차 2026-12-03): 실제 설정(`Settings.raw`)은 camelCase 키를 쓴다. 별칭이 없던
    // 다섯 필드(baseUrl·permissionMode·outputLanguage·contextWindow·contextStore)는 실제 값을
    // 못 읽고 늘 기본값만 검사했다. 다른 필드와 같은 방식(alias)으로 두 표기를 모두 받는다.
    #[serde(alias = "baseUrl")]
    pub base_url: String,
    #[serde(alias = "permissionMode")]
    pub permission_mode: String,
    pub mode: String,
    #[serde(alias = "outputLanguage")]
    pub output_language: String,
    pub language: String,
    #[serde(alias = "maxIterations")]
    pub max_iterations: u32,
    pub temperature: f64,
    #[serde(alias = "maxTokens")]
    pub max_tokens: u32,
    #[serde(alias = "maxContextFiles")]
    pub max_context_files: u32,
    pub runtime: RuntimeSchema,
    #[serde(alias = "contextWindow")]
    pub context_window: ContextWindowSchema,
    #[serde(alias = "contextStore")]
    pub context_store: ContextStoreSchema,
}

impl Default for SettingsSchema {
    fn default() -> Self {
        SettingsSchema {
            engine: ENGINES[0].into(),
            model: String::new(),
            base_url: "http://127.0.0.1:8000/v1".into(),
            permission_mode: PERMISSION_MODES[1].into(),
            mode: OPERATION_MODES[3].into(),
            output_language: LANGUAGES[0].into(),
            language: LANGUAGES[0].into(),
            max_iterations: 198,
            temperature: 0.7,
            max_tokens: 8_192,
            max_context_files: 12,
            runtime: RuntimeSchema::default(),
            context_window: ContextWindowSchema::default(),
            context_store: ContextStoreSchema::default(),
        }
    }
}

impl SettingsSchema {
    /// `Value` 에서 스키마 파싱 — 없으면 기본값.
    pub fn from_value(v: &Value) -> Self {
        serde_json::from_value(v.clone()).unwrap_or_default()
    }
}

// ================================================================ 검증기 (D1)

/// 검증 결과.
#[derive(Debug, Clone, Default)]
pub struct ValidationResult {
    pub errors: Vec<String>,
}

impl ValidationResult {
    pub fn is_valid(&self) -> bool {
        self.errors.is_empty()
    }
}

fn range_check(
    errors: &mut Vec<String>,
    field: &str,
    value: u32,
    bounds: (u32, u32, u32),
) {
    if value < bounds.0 || value > bounds.1 {
        errors.push(format!(
            "{field}: {value} is out of range [{}, {}]",
            bounds.0, bounds.1
        ));
    }
}

fn enum_check(errors: &mut Vec<String>, field: &str, value: &str, allowed: &[&str]) {
    if !allowed.contains(&value) {
        errors.push(format!(
            "{field}: '{value}' is not one of {:?}",
            allowed
        ));
    }
}

/// 대소문자·앞뒤 공백만 다른 값은 허용값의 표기로 바꿔 돌려준다(없으면 원래 값).
pub fn canonical_enum(value: &str, allowed: &[&str]) -> String {
    let v = value.trim();
    allowed.iter().find(|a| a.eq_ignore_ascii_case(v)).map(|a| (*a).to_string()).unwrap_or_else(|| value.to_string())
}

/// 검증 오류를 현재 UI 언어로. `validate` 는 영어로 적는다.
pub fn error_text(error: &str) -> String {
    let mut ko = error.to_string();
    for (en, before, after) in [
        (" must be >= ", " — ", " 이상이어야 합니다"),
        (" must be <= ", " — ", " 이하여야 합니다"),
        (" is out of range ", " — 허용 범위 ", " 를 벗어났습니다"),
        (" is not one of ", " — 다음 중 하나여야 합니다: ", ""),
    ] {
        if let Some((head, rest)) = error.split_once(en) {
            ko = format!("{head}{before}{rest}{after}");
        }
    }
    crate::i18n::tr(&ko, error)
}

/// 스키마 검증 — 원본 `SchemaValidator` 정밀도(타입·범위·열거).
pub fn validate(schema: &SettingsSchema) -> ValidationResult {
    let mut errors = Vec::new();

    // 열거.
    enum_check(&mut errors, "engine", &schema.engine, &ENGINES);
    // `mode`·`permissionMode` 는 읽는 쪽(`RunMode`/`PermissionMode::from_str`)이 대소문자·공백을 받아들인다 — 검증도 같게 한다.
    enum_check(&mut errors, "permission_mode", &canonical_enum(&schema.permission_mode, &PERMISSION_MODES), &PERMISSION_MODES);
    enum_check(&mut errors, "mode", &canonical_enum(&schema.mode, &OPERATION_MODES), &OPERATION_MODES);
    enum_check(&mut errors, "output_language", &schema.output_language, &LANGUAGES);
    enum_check(&mut errors, "language", &schema.language, &LANGUAGES);

    // 범위.
    if schema.max_iterations < 1 {
        errors.push(format!("max_iterations: {} must be >= 1", schema.max_iterations));
    }
    if !(0.0..=2.0).contains(&schema.temperature) {
        errors.push(format!("temperature: {} is out of range [0, 2]", schema.temperature));
    }
    if schema.max_tokens < 1 {
        errors.push(format!("max_tokens: {} must be >= 1", schema.max_tokens));
    }

    // runtime.
    let r = &schema.runtime;
    if r.max_iterations < 1 {
        errors.push(format!("runtime.max_iterations: {} must be >= 1", r.max_iterations));
    }
    // 원본 `package.json` 의 `connectCode.runtime.maxAutoContinues`(minimum 0, maximum 1000) 과
    // 맞춘다 — 여기 상한이 100으로 더 좁아 데스크톱 설정 화면(최대 999)에서 고른 값이 멀쩡히
    // 저장된 뒤에도 "설정 경고"로 거절되는 실사용 결함이 있었다.
    if r.max_auto_continues > 1000 {
        errors.push(format!("runtime.max_auto_continues: {} must be <= 1000", r.max_auto_continues));
    }
    // 설정 화면의 상한 · 엔진이 쓰는 상한(`agent.rs`)과 같다(49차 BUG-104).
    if r.iteration_delay_ms > 60_000 {
        errors.push(format!(
            "runtime.iteration_delay_ms: {} must be <= 60000",
            r.iteration_delay_ms
        ));
    }

    // contextWindow.
    let w = &schema.context_window;
    if w.max_tokens < 1 {
        errors.push(format!("contextWindow.max_tokens: {} must be >= 1", w.max_tokens));
    }
    if !(0.0..=1.0).contains(&w.warn_threshold_ratio) {
        errors.push(format!(
            "contextWindow.warnThresholdRatio: {} is out of range [0, 1]",
            w.warn_threshold_ratio
        ));
    }
    range_check(
        &mut errors,
        "contextWindow.compaction.protectLastMessages",
        w.compaction.protect_last_messages,
        PROTECT_LAST_MESSAGES,
    );
    enum_check(
        &mut errors,
        "contextWindow.compaction.blocksMode",
        &w.compaction.blocks_mode,
        &COMPACTION_BLOCKS_MODES,
    );
    enum_check(
        &mut errors,
        "contextWindow.compaction.qualityGateMode",
        &w.compaction.quality_gate_mode,
        &COMPACTION_QUALITY_GATE_MODES,
    );
    if !(COMPACTION_MIN_QUALITY_SCORE.0..=COMPACTION_MIN_QUALITY_SCORE.1)
        .contains(&w.compaction.min_quality_score)
    {
        errors.push(format!(
            "contextWindow.compaction.minQualityScore: {} is out of range [{}, {}]",
            w.compaction.min_quality_score,
            COMPACTION_MIN_QUALITY_SCORE.0,
            COMPACTION_MIN_QUALITY_SCORE.1
        ));
    }
    range_check(
        &mut errors,
        "contextWindow.compaction.maxSummaryRetries",
        w.compaction.max_summary_retries,
        COMPACTION_MAX_SUMMARY_RETRIES,
    );
    range_check(
        &mut errors,
        "contextWindow.compaction.maxTier",
        w.compaction.max_tier,
        COMPACTION_MAX_TIER,
    );
    range_check(
        &mut errors,
        "contextWindow.compaction.minRangeTokens",
        w.compaction.min_range_tokens,
        COMPACTION_MIN_RANGE_TOKENS,
    );

    // contextStore.
    let s = &schema.context_store;
    range_check(
        &mut errors,
        "contextStore.retentionDays",
        s.retention_days,
        CONTEXT_STORE_RETENTION_DAYS,
    );
    range_check(
        &mut errors,
        "contextStore.resumeMaxBytes",
        s.resume_max_bytes,
        CONTEXT_STORE_RESUME_MAX_BYTES,
    );
    range_check(
        &mut errors,
        "contextStore.recallMaxBytes",
        s.recall_max_bytes,
        CONTEXT_STORE_RECALL_MAX_BYTES,
    );
    enum_check(
        &mut errors,
        "contextStore.stalePolicy",
        &s.stale_policy,
        &CONTEXT_STORE_STALE_POLICIES,
    );
    range_check(
        &mut errors,
        "contextStore.searchMaxTotalTokens",
        s.search_max_total_tokens,
        CONTEXT_STORE_SEARCH_MAX_TOTAL_TOKENS,
    );
    range_check(
        &mut errors,
        "contextStore.searchTopK",
        s.search_top_k,
        CONTEXT_STORE_SEARCH_TOP_K,
    );
    range_check(
        &mut errors,
        "contextStore.searchMaxQueries",
        s.search_max_queries,
        CONTEXT_STORE_SEARCH_MAX_QUERIES,
    );
    range_check(
        &mut errors,
        "contextStore.restoreMaxBytes",
        s.restore_max_bytes,
        CONTEXT_STORE_RESTORE_MAX_BYTES,
    );

    ValidationResult { errors }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_valid() {
        let s = SettingsSchema::default();
        let r = validate(&s);
        assert!(r.is_valid(), "defaults should be valid: {:?}", r.errors);
    }

    #[test]
    fn default_values_match_original() {
        let s = SettingsSchema::default();
        assert_eq!(s.engine, "openai-compat");
        assert_eq!(s.permission_mode, "workspaceWrite");
        assert_eq!(s.mode, "run");
        assert_eq!(s.max_iterations, 198);
        assert!((s.temperature - 0.7).abs() < f64::EPSILON);
        assert_eq!(s.max_tokens, 8_192);
        assert_eq!(s.max_context_files, 12);
        // runtime.
        assert_eq!(s.runtime.stall_warn_ms, 15_000);
        assert_eq!(s.runtime.first_token_timeout_ms, 300_000);
        assert_eq!(s.runtime.iteration_delay_ms, 1_000);
        // contextWindow.
        assert_eq!(s.context_window.max_tokens, 128_000);
        assert!((s.context_window.warn_threshold_ratio - 0.85).abs() < f64::EPSILON);
        assert_eq!(s.context_window.compaction.protect_last_messages, 4);
        assert_eq!(s.context_window.compaction.blocks_mode, "off");
        assert_eq!(s.context_window.compaction.quality_gate_mode, "shadow");
        assert!((s.context_window.compaction.min_quality_score - 0.9).abs() < f64::EPSILON);
        assert_eq!(s.context_window.compaction.max_summary_retries, 2);
        assert_eq!(s.context_window.compaction.max_tier, 3);
        assert_eq!(s.context_window.compaction.min_range_tokens, 4_000);
        // contextStore.
        assert_eq!(s.context_store.retention_days, 60);
        assert_eq!(s.context_store.recall_max_bytes, 1_536);
        assert_eq!(s.context_store.stale_policy, "mark");
        assert_eq!(s.context_store.search_top_k, 4);
        assert_eq!(s.context_store.search_max_queries, 5);
        assert_eq!(s.context_store.restore_max_bytes, 16_384);
    }

    #[test]
    fn validate_engine_enum() {
        let mut s = SettingsSchema::default();
        s.engine = "bogus".into();
        let r = validate(&s);
        assert!(!r.is_valid());
        assert!(r.errors.iter().any(|e| e.starts_with("engine")));
    }

    #[test]
    fn validate_temperature_range() {
        let mut s = SettingsSchema::default();
        s.temperature = 3.0;
        let r = validate(&s);
        assert!(!r.is_valid());
        assert!(r.errors.iter().any(|e| e.starts_with("temperature")));
    }

    #[test]
    fn validate_protect_last_messages_range() {
        let mut s = SettingsSchema::default();
        s.context_window.compaction.protect_last_messages = 20; // max 16.
        let r = validate(&s);
        assert!(!r.is_valid());
        assert!(r.errors
            .iter()
            .any(|e| e.contains("protectLastMessages")));
    }

    /// 실사용 결함: `runtime.maxAutoContinues` 상한이 100으로 너무 좁아, 원본
    /// `package.json`(`connectCode.runtime.maxAutoContinues` minimum 0 maximum 1000)·데스크톱
    /// 설정 화면(최대 999)에서 고른 999가 "설정 경고"로 거절됐다.
    #[test]
    fn validate_max_auto_continues_allows_up_to_the_original_1000_bound() {
        let mut s = SettingsSchema::default();
        s.runtime.max_auto_continues = 999;
        let r = validate(&s);
        assert!(r.is_valid(), "999 should be valid: {:?}", r.errors);

        s.runtime.max_auto_continues = 1000;
        let r = validate(&s);
        assert!(r.is_valid(), "1000 (the original's own maximum) should be valid: {:?}", r.errors);

        s.runtime.max_auto_continues = 1001;
        let r = validate(&s);
        assert!(!r.is_valid());
        assert!(r.errors.iter().any(|e| e.starts_with("runtime.max_auto_continues")));
    }

    #[test]
    fn mode_and_permission_mode_validate_case_insensitively_like_they_are_read() {
        let mut s = SettingsSchema::default();
        s.mode = " AUTO ".into();
        s.permission_mode = "ReadOnly".into();
        assert!(validate(&s).is_valid(), "{:?}", validate(&s).errors);
        s.mode = "turbo".into();
        let r = validate(&s);
        assert!(r.errors.iter().any(|e| e.contains("mode") && e.contains("turbo")), "{:?}", r.errors);
    }

    #[test]
    fn validate_compaction_blocks_mode() {
        let mut s = SettingsSchema::default();
        s.context_window.compaction.blocks_mode = "bogus".into();
        let r = validate(&s);
        assert!(!r.is_valid());
        assert!(r.errors.iter().any(|e| e.contains("blocksMode")));
    }

    #[test]
    fn validate_context_store_retention() {
        let mut s = SettingsSchema::default();
        s.context_store.retention_days = 1_000; // max 999.
        let r = validate(&s);
        assert!(!r.is_valid());
        assert!(r.errors.iter().any(|e| e.contains("retentionDays")));
    }

    #[test]
    fn validate_stale_policy_enum() {
        let mut s = SettingsSchema::default();
        s.context_store.stale_policy = "bogus".into();
        let r = validate(&s);
        assert!(!r.is_valid());
        assert!(r.errors.iter().any(|e| e.contains("stalePolicy")));
    }

    #[test]
    fn from_value_partial_fills_defaults() {
        let v = serde_json::json!({ "engine": "anthropic", "maxIterations": 50 });
        let s = SettingsSchema::from_value(&v);
        assert_eq!(s.engine, "anthropic");
        assert_eq!(s.max_iterations, 50);
        // 나머지는 기본값.
        assert_eq!(s.permission_mode, "workspaceWrite");
        assert_eq!(s.context_store.retention_days, 60);
        let r = validate(&s);
        assert!(r.is_valid(), "{:?}", r.errors);
    }

    /// E-3(QA 3차 2026-12-03): 실제 설정 모양(camelCase 중첩 객체)의 범위 밖 값이 경고로 잡혀야 한다.
    /// 예전엔 `contextWindow`/`contextStore` 를 못 읽어 기본값만 검사했고 경고가 0건이었다.
    #[test]
    fn e3_camel_case_context_sections_are_actually_validated() {
        let v = serde_json::json!({
            "contextWindow": { "maxTokens": 64000, "compaction": { "protectLastMessages": 20 } },
            "contextStore": { "retentionDays": 1000, "stalePolicy": "bogus" },
            "permissionMode": "readOnly",
            "outputLanguage": "en",
            "baseUrl": "http://127.0.0.1:9000/v1"
        });
        let s = SettingsSchema::from_value(&v);
        assert_eq!(s.context_window.max_tokens, 64_000, "contextWindow must be read");
        assert_eq!(s.context_store.retention_days, 1_000, "contextStore must be read");
        assert_eq!(s.permission_mode, "readOnly");
        assert_eq!(s.output_language, "en");
        assert_eq!(s.base_url, "http://127.0.0.1:9000/v1");
        let r = validate(&s);
        assert!(r.errors.iter().any(|e| e.contains("protectLastMessages")), "{:?}", r.errors);
        assert!(r.errors.iter().any(|e| e.contains("retentionDays")), "{:?}", r.errors);
        assert!(r.errors.iter().any(|e| e.contains("stalePolicy")), "{:?}", r.errors);

        // snake_case 표기도 계속 받는다.
        let v2 = serde_json::json!({ "context_store": { "retentionDays": 30 } });
        assert_eq!(SettingsSchema::from_value(&v2).context_store.retention_days, 30);
    }

    #[test]
    fn from_value_invalid_json_gives_defaults() {
        let v = serde_json::json!({ "engine": 123 });
        let s = SettingsSchema::from_value(&v);
        // engine 이 숫자면 파싱 실패 → 기본값.
        assert_eq!(s.engine, "openai-compat");
    }

    /// 설정 화면이 받는 반복 지연은 점검도 받는다.
    #[test]
    fn the_longest_repeat_delay_the_window_offers_is_valid() {
        let mut s = SettingsSchema::default();
        s.runtime.iteration_delay_ms = 60_000;
        let r = validate(&s);
        assert!(!r.errors.iter().any(|e| e.contains("iteration_delay_ms")), "{:?}", r.errors);
    }
}
