//! C2·C3·C5·C13 — 원본 `src/config`/`src/providers`/`src/engine/runtime`/`src/skills` 의 미구현 핵심.
//!
//! - **ContextWindowRegistry** (C5) — `context_overflow` 오류에서 토큰 상한 학습 + 저장(TTL·LRU).
//! - **ProviderRequestCoordinator** (C3) — 프로바이더별 동시 요청(레인) 조정 + 격리 쿨다운.
//! - **settingsRegistry** (C2) — 설정 항목 레지스트리(타입·기본값·검증).
//! - **SkillIndex** (C13) — SKILL.md 파싱(frontmatter + 본문 절단) + 검색 인덱스.
//!
//! 원본의 async 대기·파일락·네트워크는 재구현하지 않는다 — 순수·결정적 핵심만.
//! 기존 `p8_context::sha256_hex` 재사용.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;

// ================================================================ ContextWindowRegistry (C5)

/// 최소·최대 합리적 토큰 — 원본 `MIN_PLAUSIBLE_TOKENS`/`MAX_PLAUSIBLE_TOKENS`.
pub const MIN_PLAUSIBLE_TOKENS: u32 = 1_000;
pub const MAX_PLAUSIBLE_TOKENS: u32 = 10_000_000;
/// 기본 TTL — 30일.
pub const DEFAULT_WINDOW_TTL_MS: u64 = 30 * 24 * 60 * 60 * 1000;
/// 최대 엔트리 — 원본 `MAX_ENTRIES`.
pub const MAX_WINDOW_ENTRIES: usize = 64;

/// 윈도우 키 — 원본 `WindowKey`(핵심).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WindowKey {
    pub profile_id: String,
    pub engine: String,
    pub effective_model: String,
    pub provider_config_digest: String,
}

/// 학습된 윈도우 기록 — 원본 `ContextWindowRecord`(핵심).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ContextWindowRecord {
    pub window_key_digest: String,
    pub max_tokens: u32,
    pub limit_kind: String, // "hard-max" | "observed-reject"
    pub observed_at: u64,
    pub updated_at: u64,
    pub expires_at: u64,
}

/// 프로바이더 설정 다이제스트 — 원본 `providerConfigDigest`(16 hex).
pub fn provider_config_digest(engine: &str, base_url: &str, model: &str) -> String {
    let joined = format!("{engine}\u{0}{base_url}\u{0}{model}");
    let h = crate::p8_context::sha256_hex(&joined);
    h[..16].to_string()
}

/// 윈도우 키 다이제스트 — 원본 `windowKeyDigest`(16 hex).
pub fn window_key_digest(key: &WindowKey) -> String {
    let joined = format!(
        "{}\u{0}{}\u{0}{}\u{0}{}",
        key.profile_id, key.engine, key.effective_model, key.provider_config_digest
    );
    let h = crate::p8_context::sha256_hex(&joined);
    h[..16].to_string()
}

/// `context_overflow` 오류에서 토큰 상한 추출 — 원본 `parseContextOverflowLimit`.
/// llama.cpp("available context size"), OpenAI/vLLM("maximum context length", "context window") 등 지원.
pub fn parse_context_overflow_limit(message: &str) -> Option<u32> {
    if message.is_empty() {
        return None;
    }
    let lower = message.to_lowercase();
    let keywords = [
        "available context size",
        "maximum context length",
        "context window",
        "context size",
        "context_length",
        "max_context",
        "n_ctx",
    ];
    for kw in &keywords {
        if let Some(pos) = lower.find(kw) {
            let mut end = (pos + kw.len() + 48).min(lower.len());
            // 서버 오류 문구에 한글 등이 있으면 48바이트 경계가 글자 중간일 수 있다.
            while !lower.is_char_boundary(end) {
                end -= 1;
            }
            let rest = &lower[pos + kw.len()..end];
            if let Some((byte_idx, _)) = rest.char_indices().find(|(_, c)| c.is_ascii_digit()) {
                let digits: String = rest[byte_idx..]
                    .chars()
                    .take_while(|c| c.is_ascii_digit() || *c == ',')
                    .filter(|c| c.is_ascii_digit())
                    .collect();
                if let Ok(n) = digits.parse::<u32>() {
                    if n >= MIN_PLAUSIBLE_TOKENS && n <= MAX_PLAUSIBLE_TOKENS {
                        return Some(n);
                    }
                }
            }
        }
    }
    None
}

/// 입력은 창에 들어가는데 `max_tokens` 까지 더하면 넘친다는 오류에서 `(입력 토큰, 창 한계)`.
/// Anthropic: `... exceed context limit: 190000 + 16000 > 200000`,
/// OpenAI 호환: `maximum context length is 128000 tokens. ... (120000 in the messages, 10000 in the completion)`.
pub fn parse_context_overflow_components(message: &str) -> Option<(u32, u32)> {
    let lower = message.to_lowercase();
    let number = |text: &str| -> Option<u32> { text.chars().filter(char::is_ascii_digit).collect::<String>().parse().ok() };
    let plausible = |input: u32, limit: u32| {
        (MIN_PLAUSIBLE_TOKENS..=MAX_PLAUSIBLE_TOKENS).contains(&limit) && input > 0 && input < limit
    };
    if let Some(rest) = lower.split_once("exceed context limit:").map(|(_, r)| r) {
        let (input, after) = rest.split_once('+')?;
        let (_, limit) = after.split_once('>')?;
        let limit: String = limit.trim_start().chars().take_while(char::is_ascii_digit).collect();
        let (input, limit) = (number(input)?, limit.parse().ok()?);
        return plausible(input, limit).then_some((input, limit));
    }
    let (before, _) = lower.split_once(" in the messages")?;
    let input = number(before.rsplit('(').next()?)?;
    let limit = parse_context_overflow_limit(message)?;
    plausible(input, limit).then_some((input, limit))
}

/// plan2 P2-11 — 지시에 적은 출력 토큰 예산(`+500k`, `+1.5M`, `use 2M tokens`). `+` 표기는 글의
/// 처음이나 끝, `use` 표기는 줄의 처음(`please` 허용)이나 끝에 있을 때만 — 본문의 "+5m"·
/// "will use 2k tokens per request" 같은 말을 예산으로 읽지 않는다.
pub fn parse_prompt_token_budget(prompt: &str) -> Option<u64> {
    static PATTERNS: std::sync::OnceLock<Vec<regex::Regex>> = std::sync::OnceLock::new();
    let patterns = PATTERNS.get_or_init(|| {
        [
            r"(?i)^\s*\+(\d+(?:\.\d+)?)\s*(k|m|b)\b",
            r"(?i)\s\+(\d+(?:\.\d+)?)\s*(k|m|b)\s*[.!?]?\s*$",
            r"(?im)^\s*(?:please\s+)?(?:use|spend)\s+(\d+(?:\.\d+)?)\s*(k|m|b)\s*tokens?\b",
            r"(?im)\b(?:use|spend)\s+(\d+(?:\.\d+)?)\s*(k|m|b)\s*tokens?\s*[.!?]?\s*$",
        ]
        .iter()
        .filter_map(|p| regex::Regex::new(p).ok())
        .collect()
    });
    let found = patterns.iter().find_map(|re| re.captures(prompt))?;
    let scale = match found[2].to_ascii_lowercase().as_str() {
        "k" => 1e3,
        "m" => 1e6,
        _ => 1e9,
    };
    let budget = found[1].parse::<f64>().ok()? * scale;
    (budget >= 1.0).then_some(budget as u64)
}

/// 예산이 있는 지시를 더 이어 가게 할지. 예산의 90% 를 썼으면 멈추고, 3번 넘게 이어 갔는데 두 번 연속
/// 500 토큰도 늘지 않았으면 헛도는 것으로 본다.
pub fn token_budget_continues(budget: u64, used: u64, continuations: u32, delta: u64, prev_delta: u64) -> bool {
    let stalled = continuations >= 3 && delta < 500 && prev_delta < 500;
    used < budget / 10 * 9 && !stalled
}

/// 위 오류 뒤에 다시 보낼 `max_tokens`. 남은 자리가 답 하나도 못 담으면 `None`(압축 경로로).
pub fn output_room(input: u32, limit: u32) -> Option<u32> {
    let room = limit.saturating_sub(input).saturating_sub((limit / 50).min(1_000));
    (room >= (limit / 4).min(3_000)).then_some(room)
}

/// 서버 응답 오류가 컨텍스트/프롬프트 길이 초과인지 판정한다.
pub fn is_context_overflow_error(message: &str) -> bool {
    if parse_context_overflow_limit(message).is_some() {
        return true;
    }
    let lower = message.to_lowercase();
    [
        "available context size",
        "maximum context length",
        "context_length_exceeded",
        "context length exceeded",
        "exceeds the context",
        "prompt is too long",
        "too many tokens",
        "exceed_context_size_error",
        "exceed context limit",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
}

/// 적응형 윈도우 레지스트리 — 원본 `ContextWindowRegistry`(메모리 + JSON 파일).
#[derive(Debug, Clone, Default)]
pub struct ContextWindowRegistry {
    records: HashMap<String, ContextWindowRecord>,
}

impl ContextWindowRegistry {
    pub fn new() -> Self {
        ContextWindowRegistry {
            records: HashMap::new(),
        }
    }

    /// 학습 기록 — `max_tokens` 합리적 범위여야 저장. 원본 `observe`.
    pub fn observe(&mut self, key: &WindowKey, max_tokens: u32, now_ms: u64) -> bool {
        if max_tokens < MIN_PLAUSIBLE_TOKENS || max_tokens > MAX_PLAUSIBLE_TOKENS {
            return false;
        }
        let digest = window_key_digest(key);
        let rec = ContextWindowRecord {
            window_key_digest: digest.clone(),
            max_tokens,
            limit_kind: "hard-max".to_string(),
            observed_at: now_ms,
            updated_at: now_ms,
            expires_at: now_ms + DEFAULT_WINDOW_TTL_MS,
        };
        self.records.insert(digest, rec);
        self.prune_lru(now_ms);
        true
    }

    /// 학습된 창 조회 — 만료된 것은 None. 원본 `lookup`.
    pub fn lookup(&self, key: &WindowKey, now_ms: u64) -> Option<u32> {
        let digest = window_key_digest(key);
        self.records.get(&digest).and_then(|r| {
            if r.expires_at > now_ms {
                Some(r.max_tokens)
            } else {
                None
            }
        })
    }

    /// LRU 정리 — `MAX_WINDOW_ENTRIES` 초과면 `updated_at` 오래된 것부터 제거.
    fn prune_lru(&mut self, _now_ms: u64) {
        if self.records.len() <= MAX_WINDOW_ENTRIES {
            return;
        }
        let mut v: Vec<(String, ContextWindowRecord)> =
            self.records.drain().collect();
        v.sort_by(|a, b| b.1.updated_at.cmp(&a.1.updated_at));
        v.truncate(MAX_WINDOW_ENTRIES);
        for (k, r) in v {
            self.records.insert(k, r);
        }
    }

    /// JSON 저장 — `.connect-code/context-windows.json`.
    pub fn save(&self, workspace: &Path) {
        let dir = crate::storage::root(&workspace);
        if std::fs::create_dir_all(&dir).is_err() {
            return;
        }
        let records: Vec<&ContextWindowRecord> = self.records.values().collect();
        if let Ok(raw) = serde_json::to_string_pretty(&records) {
            let _ = std::fs::write(dir.join("context-windows.json"), raw);
        }
    }

    /// JSON 로드.
    pub fn load(workspace: &Path) -> Self {
        let path = crate::storage::root(&workspace).join("context-windows.json");
        let records: Vec<ContextWindowRecord> = std::fs::read_to_string(path)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
        let mut reg = ContextWindowRegistry::new();
        for r in records {
            reg.records.insert(r.window_key_digest.clone(), r);
        }
        reg
    }

    pub fn len(&self) -> usize {
        self.records.len()
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }
}

// ================================================================ ProviderRequestCoordinator (C3)

/// 레인 상태 — 원본 `KeyState`(핵심).
#[derive(Debug, Clone)]
struct LaneState {
    current_in_flight: u32,
    total_requests: u64,
    max_observed: u32,
    quarantine_until: u64,
}

/// 프로바이더 요청 조정기 — 원본 `ProviderRequestCoordinator`(동기판).
#[derive(Debug, Clone, Default)]
pub struct ProviderRequestCoordinator {
    lanes: HashMap<String, LaneState>,
}

impl ProviderRequestCoordinator {
    pub fn new() -> Self {
        ProviderRequestCoordinator {
            lanes: HashMap::new(),
        }
    }

    fn ensure(&mut self, key: &str) -> &mut LaneState {
        self.lanes.entry(key.to_string()).or_insert_with(|| LaneState {
            current_in_flight: 0,
            total_requests: 0,
            max_observed: 0,
            quarantine_until: 0,
        })
    }

    /// 요청 시작 — 슬롯 확보. 원본 `acquire`(동기판).
    /// `max_in_flight` 초과면 `false`(대기 필요). 격리 중이면 `false`.
    pub fn begin(&mut self, key: &str, max_in_flight: u32, now_ms: u64) -> bool {
        let s = self.ensure(key);
        if now_ms < s.quarantine_until {
            return false; // 격리 중.
        }
        if s.current_in_flight >= max_in_flight {
            return false; // 용량 도달.
        }
        s.current_in_flight += 1;
        s.total_requests += 1;
        s.max_observed = s.max_observed.max(s.current_in_flight);
        true
    }

    /// 요청 종료 — 슬롯 반환. 원본 `end`.
    pub fn end(&mut self, key: &str) {
        if let Some(s) = self.lanes.get_mut(key) {
            s.current_in_flight = s.current_in_flight.saturating_sub(1);
        }
    }

    /// 격리 — 쿨다운. 원본 `quarantine`.
    pub fn quarantine(&mut self, key: &str, cooldown_ms: u64, now_ms: u64) {
        let s = self.ensure(key);
        s.quarantine_until = now_ms + cooldown_ms;
        // 격리 진입 시 슬롯 전부 해제.
        s.current_in_flight = 0;
    }

    /// 최대 관찰 동시 요청. 원본 `maxObservedInFlight`.
    pub fn max_observed_in_flight(&self, key: &str) -> u32 {
        self.lanes.get(key).map(|s| s.max_observed).unwrap_or(0)
    }

    /// 통계 스냅샷 — 원본 `snapshot`(핵심 필드).
    pub fn snapshot(&self) -> Vec<Value> {
        self.lanes
            .iter()
            .map(|(k, s)| {
                serde_json::json!({
                    "capacityKey": k,
                    "inFlight": s.current_in_flight,
                    "totalRequests": s.total_requests,
                    "maxObserved": s.max_observed,
                    "quarantined": s.quarantine_until > 0,
                })
            })
            .collect()
    }

    /// 리셋. 원본 `reset`.
    pub fn reset(&mut self) {
        self.lanes.clear();
    }
}

/// 프로바이더 용량 키 — 원본 `providerCapacityKey`.
pub fn provider_capacity_key(engine: &str, base_url: &str) -> String {
    format!("{engine}|{base_url}")
}

// ================================================================ settingsRegistry (C2)

/// 설정 항목 — 원본 `settingsRegistry`(핵심).
#[derive(Debug, Clone, serde::Serialize)]
pub struct SettingEntry {
    pub key: String,
    pub r#type: &'static str, // "string" | "number" | "boolean"
    pub default: Value,
    pub description: String,
}

/// 설정 레지스트리 — 원본 `settingsRegistry`(생성 코드 핵심).
#[derive(Debug, Clone, Default)]
pub struct SettingsRegistry {
    entries: Vec<SettingEntry>,
}

impl SettingsRegistry {
    pub fn new() -> Self {
        SettingsRegistry {
            entries: Vec::new(),
        }
    }

    /// 항목 등록.
    pub fn register(
        &mut self,
        key: &str,
        r#type: &'static str,
        default: Value,
        description: &str,
    ) {
        self.entries.push(SettingEntry {
            key: key.to_string(),
            r#type,
            default,
            description: description.to_string(),
        });
    }

    /// 기본값 조회.
    pub fn default_for(&self, key: &str) -> Option<&Value> {
        self.entries.iter().find(|e| e.key == key).map(|e| &e.default)
    }

    /// 값 검증 — 타입 일치. 원본 `validate`(핵심).
    pub fn validate(&self, key: &str, value: &Value) -> bool {
        let Some(e) = self.entries.iter().find(|e| e.key == key) else {
            return false; // 미등록.
        };
        match e.r#type {
            "string" => value.is_string(),
            "number" => value.is_number(),
            "boolean" => value.is_boolean(),
            _ => false,
        }
    }

    /// 전체 목록.
    pub fn list(&self) -> &[SettingEntry] {
        &self.entries
    }
}

// ================================================================ SkillIndex (C13)

/// 스킬 기록 — 원본 `SkillRecord`(핵심).
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct SkillRecord {
    pub name: String,
    pub description: String,
    pub body: String,
    pub path: String,
    /// frontmatter `mcp:` 블록 — 원본 `SkillRecord.mcp`. 없으면 이 필드만 비어 있다
    /// (잘못된 mcp 블록이 있어도 스킬 자체는 로드된다).
    #[serde(default)]
    pub mcp: Option<crate::p15_mcp_skill::SkillMcpConfig>,
    /// 에이전트 관리 모드 확장 frontmatter — 모두 선택 필드다 (없으면 빈 값, 기존 스킬과 100% 호환).
    #[serde(default)]
    pub skill_id: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub triggers: Vec<String>,
    #[serde(default)]
    pub required_tools: Vec<String>,
    /// plan/04 §3.3-4: 조건부 스킬 경로 글롭 패턴(`paths:`). 비어 있으면 전역 스킬로 정적
    /// 시스템 프롬프트에 노출되고, 패턴이 있으면 파일 도구가 일치 경로에 접근할 때 지연 활성화된다.
    #[serde(default)]
    pub paths: Vec<String>,
    /// frontmatter `disable-model-invocation: true` — 사용자가 `/이름` 으로만 부른다. 모델에는 알리지 않는다.
    #[serde(default)]
    pub disable_model_invocation: bool,
}

impl SkillRecord {
    /// 모델이 `skill_mcp_*` 로 쓸 수 있는 내장 MCP 설정 — `disable-model-invocation` 스킬은 없다.
    pub fn model_mcp(&self) -> Option<&crate::p15_mcp_skill::SkillMcpConfig> {
        self.mcp.as_ref().filter(|_| !self.disable_model_invocation)
    }
}

/// 본문 상한 — 원본 `MAX_BODY_BYTES`(16KB).
pub const MAX_SKILL_BODY_BYTES: usize = 16 * 1024;
pub const TRUNCATION_FOOTER: &str = "\n…(skill body truncated)";
const SKILL_PARSE_CACHE_CAP: usize = 256;
const SKILL_PARSE_CACHE_MAX_BYTES: usize = 16 * 1024;

struct SkillParseCache {
    entries: HashMap<(String, String), Option<SkillRecord>>,
    order: std::collections::VecDeque<(String, String)>,
}

fn skill_parse_cache() -> &'static std::sync::Mutex<SkillParseCache> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<SkillParseCache>> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| {
        std::sync::Mutex::new(SkillParseCache {
            entries: HashMap::new(),
            order: std::collections::VecDeque::new(),
        })
    })
}

/// 스킬 파일 크기 상한 — 이보다 큰 `SKILL.md` 는 읽지 않는다(본문은 16KB 로 잘리므로 의미가 없다).
pub const MAX_SKILL_FILE_BYTES: u64 = 1024 * 1024;

/// 스킬 파일을 읽는다 — UTF-8 이 아닌 파일(한국어 Windows 메모장의 CP949, UTF-16)도 디코딩하고,
/// 너무 크거나 읽을 수 없으면 `Err(사유)`. 예전엔 `read_to_string` 실패가 스킬을 말없이 빼 버렸다.
pub fn read_skill_text(path: &Path) -> Result<String, String> {
    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    if meta.len() > MAX_SKILL_FILE_BYTES {
        let kb = MAX_SKILL_FILE_BYTES / 1024;
        return Err(crate::i18n::tr(
            &format!("파일이 {kb} KB 보다 큽니다. 내용을 줄여 주세요."),
            &format!("file is larger than {kb} KB; make it shorter"),
        ));
    }
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    crate::tools::decode_file_bytes(&bytes).map_err(|e| e.to_string())
}

/// SKILL.md 파싱 — 원본 `parseSkill`(frontmatter + 본문 절단).
/// plan/04 §3.3: 16KB 이하 입력에 대해 256건 FIFO 프로세스 캐시를 적용해 동일 스킬 재파싱을 생략한다.
pub fn parse_skill(raw: &str, file: &str) -> Option<SkillRecord> {
    if raw.len() <= SKILL_PARSE_CACHE_MAX_BYTES {
        let key = (raw.to_string(), file.to_string());
        if let Ok(guard) = skill_parse_cache().lock() {
            if let Some(hit) = guard.entries.get(&key) {
                return hit.clone();
            }
        }
        let parsed = parse_skill_uncached(raw, file);
        if let Ok(mut guard) = skill_parse_cache().lock() {
            if !guard.entries.contains_key(&key) {
                while guard.order.len() >= SKILL_PARSE_CACHE_CAP {
                    if let Some(oldest) = guard.order.pop_front() {
                        guard.entries.remove(&oldest);
                    }
                }
                guard.order.push_back(key.clone());
                guard.entries.insert(key, parsed.clone());
            }
        }
        return parsed;
    }
    parse_skill_uncached(raw, file)
}

/// frontmatter 를 제외한 스킬 본문을 절단 없이 돌려준다(데스크톱 편집기용, P0-3).
pub fn extract_skill_body(raw: &str) -> String {
    let raw = raw.trim_start_matches('\u{feff}');
    let lines: Vec<&str> = raw.split('\n').collect();
    let body_start = if lines.first().map(|l| l.trim() == "---").unwrap_or(false) {
        lines[1..]
            .iter()
            .position(|l| l.trim() == "---")
            .map(|end| end + 2)
            .unwrap_or(0)
    } else {
        0
    };
    lines[body_start..].join("\n").trim().to_string()
}

/// 본문이 비어 `parse_skill` 이 `None` 을 돌려주더라도 frontmatter 의
/// `disable-model-invocation: true` 를 놓치지 않도록 직접 검사한다.
pub fn frontmatter_disables_model_invocation(raw: &str) -> bool {
    let raw = raw.trim_start_matches('\u{feff}');
    let lines: Vec<&str> = raw.split('\n').collect();
    if !lines.first().map(|l| l.trim() == "---").unwrap_or(false) {
        return false;
    }
    let Some(end) = lines[1..].iter().position(|l| l.trim() == "---") else {
        return false;
    };
    lines[1..end + 1].iter().any(|line| {
        let top_level = !line.starts_with(' ') && !line.starts_with('\t') && !line.trim_start().starts_with('#');
        top_level
            && line
                .split_once(':')
                .is_some_and(|(k, v)| k.trim() == "disable-model-invocation" && unquote_yaml_scalar(v).eq_ignore_ascii_case("true"))
    })
}

fn parse_skill_uncached(raw: &str, file: &str) -> Option<SkillRecord> {
    // 8차 QA(S-RT-01, 2026-12-04): UTF-8 BOM(`\u{feff}`)으로 시작하는 파일은 `read_to_string`이
    // 그대로 디코딩해 첫 줄이 `"\u{feff}---"`가 되고, 그 아래 `.trim() == "---"` 검사가 걸려
    // frontmatter 전체를 못 찾았다 — 이름을 디렉터리명으로 폴백하고 frontmatter 원문이 본문에
    // 그대로 노출됐다. 다른 설정 리더(`read_cfg`/`ExecTrust::load_from`)와 같은 방식으로 벗긴다.
    let raw = raw.trim_start_matches('\u{feff}');
    let lines: Vec<&str> = raw.split('\n').collect();
    let mut name: Option<String> = None;
    let mut description = String::new();
    let mut mcp: Option<crate::p15_mcp_skill::SkillMcpConfig> = None;
    let mut paths: Vec<String> = Vec::new();
    let mut disable_model_invocation = false;
    let mut body_start = 0;
    if lines.first().map(|l| l.trim() == "---").unwrap_or(false) {
        if let Some(end) = lines[1..].iter().position(|l| l.trim() == "---") {
            let end = end + 1;
            let mut i = 1;
            while i < end {
                let line = lines[i];
                if line.trim_start().starts_with('#') {
                    i += 1;
                    continue;
                }
                // 들여쓴 줄은 앞 키의 하위 항목이다 — `metadata:\n  name: x` 의 `name` 을 스킬 이름으로 읽지 않는다
                // (plan/16 SM-7). 이 키들이 쓰는 연속줄은 각 분기가 직접 소비한다.
                let top_level = !line.starts_with(' ') && !line.starts_with('\t');
                if let Some((k, v)) = line.split_once(':').filter(|_| top_level) {
                    let k = k.trim();
                    let v = v.trim();
                    match k {
                        "name" => {
                            let mut val = v.trim_matches('"').trim_matches('\'').to_string();
                            if val.is_empty() {
                                let mut j = i + 1;
                                while j < end && (lines[j].starts_with(' ') || lines[j].starts_with('\t')) {
                                    if !val.is_empty() { val.push(' '); }
                                    val.push_str(lines[j].trim());
                                    j += 1;
                                }
                                i = j;
                                name = Some(val);
                                continue;
                            }
                            name = Some(val);
                        }
                        "description" => {
                            if matches!(v, "|" | ">" | "|-" | ">-" | "|+" | ">+") || v.is_empty() {
                                let folded = !v.starts_with('|');
                                let mut parts = Vec::new();
                                let mut j = i + 1;
                                while j < end && (lines[j].starts_with(' ') || lines[j].starts_with('\t') || (v != "" && lines[j].trim().is_empty())) {
                                    parts.push(lines[j].trim());
                                    j += 1;
                                }
                                description = if folded { parts.join(" ") } else { parts.join("\n") }.trim().to_string();
                                i = j;
                                continue;
                            }
                            let mut val = v.trim_matches('"').trim_matches('\'').to_string();
                            let mut j = i + 1;
                            while j < end && (lines[j].starts_with(' ') || lines[j].starts_with('\t')) {
                                if !val.is_empty() { val.push(' '); }
                                val.push_str(lines[j].trim());
                                j += 1;
                            }
                            description = val;
                            i = j;
                            continue;
                        }
                        // plan/04 §3.3-4: 조건부 스킬 `paths:` (인라인 JSON/YAML 배열 · 쉼표 구분 · 멀티라인 리스트).
                        "paths" => {
                            if let Some(inner) = v.strip_prefix('[').and_then(|s| s.rsplit_once(']').map(|(i, _)| i)) {
                                for item in split_outside_braces(inner) {
                                    let p = unquote_yaml_scalar(item);
                                    if !p.is_empty() {
                                        paths.push(p);
                                    }
                                }
                            } else if !v.is_empty() {
                                for item in split_outside_braces(v) {
                                    let p = unquote_yaml_scalar(item);
                                    if !p.is_empty() {
                                        paths.push(p);
                                    }
                                }
                            } else {
                                let mut j = i + 1;
                                while j < end && (lines[j].starts_with(' ') || lines[j].starts_with('\t')) {
                                    let t = lines[j].trim();
                                    if let Some(rest) = t.strip_prefix('-') {
                                        let p = unquote_yaml_scalar(rest);
                                        if !p.is_empty() {
                                            paths.push(p);
                                        }
                                    }
                                    j += 1;
                                }
                                i = j;
                                continue;
                            }
                        }
                        "disable-model-invocation" => disable_model_invocation = unquote_yaml_scalar(v).eq_ignore_ascii_case("true"),
                        // 원본: `mcp:` 는 값이 없을 때만 인접 들여쓰기 블록을 모아 넘긴다.
                        "mcp" if v.is_empty() => {
                            let mut block: Vec<&str> = Vec::new();
                            let mut j = i + 1;
                            while j < end && (lines[j].starts_with(' ') || lines[j].starts_with('\t')) {
                                // 들여쓰기를 남겨 둔다 — `env:`/`headers:` 아래 항목을 구분하는 데 쓴다.
                                block.push(lines[j].trim_end());
                                j += 1;
                            }
                            mcp = parse_mcp_block(&block);
                            i = j;
                            continue;
                        }
                        _ => {} // 원본 assignFrontmatter 는 name/description 만 채운다.
                    }
                }
                i += 1;
            }
            body_start = end + 1;
        }
    }
    // 이름 없음이면 디렉터리 이름.
    let name = name
        .filter(|n| !n.trim().is_empty())
        .or_else(|| {
            Path::new(file)
                .parent()
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().to_string())
        })
        .unwrap_or_default();
    if name.is_empty() {
        return None;
    }
    let body: String = lines[body_start..].join("\n").trim().to_string();
    if body.is_empty() {
        return None;
    }
    // 절단 — footer 포함 상한.
    let body = if body.len() > MAX_SKILL_BODY_BYTES {
        let end = MAX_SKILL_BODY_BYTES
            .saturating_sub(TRUNCATION_FOOTER.len())
            .min(body.len());
        // UTF-8 경계.
        let mut e = end;
        while e > 0 && !body.is_char_boundary(e) {
            e -= 1;
        }
        format!("{}{}", &body[..e], TRUNCATION_FOOTER)
    } else {
        body
    };
    // 에이전트 관리 모드 확장 필드(`skill_id`/`version`/`triggers`/`required_tools`)는 한 곳(agent_manager)에서만 파싱한다.
    let ext = crate::agent_manager::parse_agent_skill_md(raw, file);
    let (skill_id, version, triggers, required_tools) = match ext {
        Some(m) => (m.skill_id, m.version, m.triggers, m.required_tools),
        None => (String::new(), String::new(), Vec::new(), Vec::new()),
    };
    Some(SkillRecord {
        name,
        description,
        body,
        path: file.to_string(),
        mcp,
        skill_id,
        version,
        triggers,
        required_tools,
        paths,
        disable_model_invocation,
    })
}

/// frontmatter `mcp:` 블록 파싱 — 원본 `parseMcpBlock`. `name` 이 없으면 전체를
/// 버린다 (잘못된 mcp 블록이 있어도 스킬 자체는 로드되고 mcp 만 없어짐).
/// `args` 는 인라인 JSON 배열(["-y","pkg"]) 또는 멀티라인 YAML 리스트(- "-y") 둘 다 지원.
/// YAML 스칼라의 둘러싼 따옴표를 벗긴다 — `"qsrv"`/`'qsrv'` → `qsrv`. 멀티라인 리스트 항목은
/// 이미 이렇게 벗기고 있었는데(아래 `args` 분기) `name`/`transport`/`command`/`url` 단일 값은
/// 안 그래서, 따옴표를 붙여 쓴 frontmatter 는 `mcpName="\"qsrv\""`로 저장되고 `command`는
/// 따옴표가 그대로 낀 채 실행돼 Windows 에서 `os error 123`으로 깨졌다(8차 QA M-RT-04B,
/// 2026-12-04).
fn unquote_yaml_scalar(v: &str) -> String {
    let v = v.trim();
    if v.len() >= 2 {
        let bytes = v.as_bytes();
        if (bytes[0] == b'"' && bytes[v.len() - 1] == b'"') || (bytes[0] == b'\'' && bytes[v.len() - 1] == b'\'') {
            return v[1..v.len() - 1].to_string();
        }
    }
    v.to_string()
}

fn parse_mcp_block(block: &[&str]) -> Option<crate::p15_mcp_skill::SkillMcpConfig> {
    use std::collections::BTreeMap;
    let indent = |l: &str| l.len() - l.trim_start().len();
    // 첫 번째로 의미 있는 줄의 들여쓰기가 이 블록의 최상위 키 줄이다.
    let base = block.iter().filter(|l| !l.trim().is_empty()).map(|l| indent(l)).min().unwrap_or(0);
    let mut name = String::new();
    let mut transport = String::new();
    let mut command: Option<String> = None;
    let mut args: Vec<String> = Vec::new();
    let mut url: Option<String> = None;
    let mut cwd: Option<String> = None;
    let mut env: BTreeMap<String, String> = BTreeMap::new();
    let mut headers: BTreeMap<String, String> = BTreeMap::new();
    let mut ignored: Vec<String> = Vec::new();
    let mut i = 0;
    while i < block.len() {
        let line = block[i];
        if line.trim().is_empty() || indent(line) > base {
            // 최상위 키가 소비하지 않은 깊은 줄 — 건너뛴다.
            i += 1;
            continue;
        }
        if let Some((k, v)) = line.trim().split_once(':') {
            let v = unquote_yaml_scalar(v);
            let v = v.as_str();
            match k.trim() {
                "name" => name = v.to_string(),
                "transport" => transport = v.to_string(),
                "command" => command = Some(v.to_string()),
                "url" => url = Some(v.to_string()),
                "cwd" => cwd = Some(v.to_string()).filter(|c| !c.is_empty()),
                key @ ("env" | "headers") if v.is_empty() => {
                    // 들여쓴 `KEY: value` 줄들이 이 맵의 항목이다.
                    let map = if key == "env" { &mut env } else { &mut headers };
                    let mut j = i + 1;
                    while j < block.len() && (block[j].trim().is_empty() || indent(block[j]) > base) {
                        if let Some((ek, ev)) = block[j].trim().split_once(':') {
                            let ek = unquote_yaml_scalar(ek);
                            if !ek.is_empty() {
                                map.insert(ek, unquote_yaml_scalar(ev));
                            }
                        }
                        j += 1;
                    }
                    i = j;
                    continue;
                }
                "args" => {
                    if let Some(json_part) = v.strip_prefix('[') {
                        // 인라인 JSON 배열 — 닫는 ] 까지 모은다 (블록이 한 줄로 잘려있지 않게).
                        let joined = block[i..].iter().fold(String::new(), |acc, l| acc + l.trim());
                        if let Some(end) = joined.find(']') {
                            let src = &joined[joined.find('[').unwrap_or(0)..=end];
                            if let Ok(Value::Array(items)) = serde_json::from_str::<Value>(src) {
                                args = items.iter().filter_map(|x| x.as_str().map(String::from)).collect();
                            }
                        }
                        let _ = json_part;
                    } else if v.is_empty() {
                        // 멀티라인 YAML 리스트.
                        let mut j = i + 1;
                        while j < block.len() {
                            let item = block[j].trim();
                            if let Some(rest) = item.strip_prefix("- ") {
                                args.push(rest.trim_matches('"').trim_matches('\'').to_string());
                            } else {
                                break;
                            }
                            j += 1;
                        }
                        i = j;
                        continue;
                    }
                }
                // 모르는 키는 조용히 버리지 않고 기록한다 — `skill_mcp_list` 가 "무시된 키" 로 알려 준다.
                other => ignored.push(other.to_string()),
            }
        }
        i += 1;
    }
    if name.is_empty() {
        return None;
    }
    Some(crate::p15_mcp_skill::SkillMcpConfig {
        name,
        transport: if transport.is_empty() { "stdio".to_string() } else { transport },
        command,
        args,
        url,
        env,
        headers,
        cwd,
        ignored_keys: ignored,
    })
}

/// 스킬 인덱스 — 원본 `SkillIndex`(검색).
#[derive(Debug, Clone, Default)]
pub struct SkillIndex {
    skills: Vec<SkillRecord>,
}

impl SkillIndex {
    pub fn new() -> Self {
        SkillIndex { skills: Vec::new() }
    }

    pub fn add(&mut self, record: SkillRecord) {
        if !record.path.is_empty() && self.skills.iter().any(|s| s.path == record.path) {
            return;
        }
        self.skills.push(record);
    }

    /// 비활성화된 스킬 이름(소문자 비교)을 인덱스에서 제외한다.
    pub fn retain_enabled(&mut self, disabled_names: &[String]) {
        if disabled_names.is_empty() {
            return;
        }
        let lowered: std::collections::HashSet<String> = disabled_names
            .iter()
            .map(|s| s.trim().to_lowercase())
            .filter(|s| !s.is_empty())
            .collect();
        self.skills
            .retain(|s| !lowered.contains(&s.name.trim().to_lowercase()));
    }

    /// 모델에게 보여 줄 것만 남긴다(`disable-model-invocation` 제외).
    pub fn retain_model_invocable(&mut self) {
        self.skills.retain(|s| !s.disable_model_invocation);
    }

    /// 검색 — 원본 `SkillIndex.search` 규칙: 이름 일치 ×3, 설명 ×2, 본문 ×1 가중치.
    /// 0점 초과만, 내림차순.
    pub fn search(&self, query: &str, limit: usize) -> Vec<&SkillRecord> {
        let q = query.to_lowercase();
        let mut scored: Vec<(usize, &SkillRecord)> = self
            .skills
            .iter()
            .map(|s| (score_skill(s, &q), s))
            .filter(|(sc, _)| *sc > 0)
            .collect();
        scored.sort_by_key(|(sc, _)| std::cmp::Reverse(*sc));
        scored.truncate(limit);
        scored.into_iter().map(|(_, s)| s).collect()
    }

    /// `SkillSearchInput` 검색 — 명세 규칙 그대로 (이름 → 정확 일치, 없으면 접두어).
    /// `name`만 있고 `query`가 없으면 기본 1, 그 외 기본 5 (1~20 clamp).
    /// 이름 정확 일치 + 결과 정확히 1개일 때만 전체 본문, 그 외 4KB 발췌.
    pub fn search_input(&self, name: &str, query: &str, limit: Option<usize>) -> Value {
        let mut pool: Vec<&SkillRecord> = if self.skills.is_empty() {
            Vec::new()
        } else if !name.is_empty() {
            let n = name.to_lowercase();
            let exact: Vec<&SkillRecord> = self
                .skills
                .iter()
                .filter(|s| s.name.to_lowercase() == n)
                .collect();
            if !exact.is_empty() {
                exact
            } else {
                self.skills
                    .iter()
                    .filter(|s| s.name.to_lowercase().starts_with(&n))
                    .collect()
            }
        } else {
            self.skills.iter().collect()
        };
        if !query.is_empty() {
            let q = query.to_lowercase();
            let mut scored: Vec<(usize, &SkillRecord)> = pool
                .iter()
                .map(|s| (score_skill(s, &q), *s))
                .filter(|(sc, _)| *sc > 0)
                .collect();
            scored.sort_by_key(|(sc, _)| std::cmp::Reverse(*sc));
            pool = scored.into_iter().map(|(_, s)| s).collect();
        }
        let limit = limit
            .unwrap_or(if !name.is_empty() && query.is_empty() { 1 } else { 5 })
            .clamp(1, 20);
        let truncated = pool.len() > limit;
        pool.truncate(limit);
        // 이름 정확 일치 + 정확히 1개일 때만 전체 본문.
        let full_body = !name.is_empty()
            && pool.len() == 1
            && pool[0].name.to_lowercase() == name.to_lowercase();
        let matches: Vec<Value> = pool
            .iter()
            .map(|s| json!({
                "id": s.name,
                "path": s.path,
                "name": s.name,
                "description": s.description,
                "body": if full_body { s.body.clone() } else { excerpt(&s.body) },
            }))
            .collect();
        json!({
            "matches": matches,
            "total": matches.len(),
            "truncated": truncated,
            "message": if self.skills.is_empty() {
                "No skills loaded — add a SKILL.md under a skills path or the user folder skills-generated store (promoted)."
            } else {
                ""
            },
        })
    }

    /// 원본 `addPromotedGenerated` — 생성 스킬 저장소에서 promoted 항목만 병합
    /// (이름 미충돌 시, 기존 스킬 우선). 본문 없으면 설명으로 대체. 추가된 수 반환.
    pub fn add_promoted_generated(&mut self, workspace: &Path) -> usize {
        let store = crate::p6_stores::GeneratedSkillStore::load(workspace);
        let mut added = 0;
        for e in store.promoted() {
            if self.skills.iter().any(|s| s.name.trim().eq_ignore_ascii_case(e.name.trim())) {
                continue; // 기존 스킬 우선.
            }
            // 원본 항목에는 본문이 없으면 설명으로 대체한다 — Rust 포터는 설명만 갖는다.
            let body = e.description.clone();
            self.skills.push(SkillRecord {
                name: e.name.clone(),
                description: e.description.clone(),
                body,
                path: format!("skills-generated/{}", e.name),
                // 생성 스킬에는 mcp 가 없다 (원본 GeneratedSkillEntry 도 필드 없음).
                mcp: None,
                skill_id: String::new(),
                version: String::new(),
                triggers: Vec::new(),
                required_tools: Vec::new(),
                paths: Vec::new(),
                disable_model_invocation: false,
            });
            added += 1;
        }
        added
    }

    pub fn list(&self) -> &[SkillRecord] {
        &self.skills
    }
}

/// `{ts,tsx}` 와 따옴표 안의 쉼표는 나누지 않는다.
fn split_outside_braces(list: &str) -> Vec<&str> {
    let (mut items, mut depth, mut start) = (Vec::new(), 0usize, 0);
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (at, c) in list.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if let Some(q) = quote {
            if c == '\\' {
                escaped = true;
            } else if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '\'' | '"' => quote = Some(c),
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                items.push(&list[start..at]);
                start = at + 1;
            }
            _ => {}
        }
    }
    items.push(&list[start..]);
    items
}

/// plan/04 §3.3-4: `paths:` 글롭이 지정된 조건부 스킬의 세션 내 1회 지연 활성화 레지스트리.
#[derive(Debug, Default)]
pub struct SkillActivationRegistry {
    scoped: Vec<(SkillRecord, globset::GlobSet)>,
    activated: std::collections::HashSet<String>,
}

impl SkillActivationRegistry {
    pub fn from_skills(skills: &[SkillRecord]) -> Self {
        let mut scoped = Vec::new();
        for sk in skills {
            if sk.paths.is_empty() || sk.disable_model_invocation {
                continue;
            }
            let mut builder = globset::GlobSetBuilder::new();
            let mut added = 0usize;
            for raw_pat in &sk.paths {
                let pat = raw_pat.trim().replace('\\', "/");
                if pat.is_empty() {
                    continue;
                }
                // Windows 경로는 대소문자를 가리지 않는다.
                let glob = |p: &str| globset::GlobBuilder::new(p).case_insensitive(cfg!(windows)).build();
                if let Ok(g) = glob(&pat) {
                    builder.add(g);
                    added += 1;
                }
                // `*.rs` 같은 단일 세그먼트 패턴이 하위 경로(`src/lib.rs`)에도 매칭되도록 `**/` 변형 추가.
                if !pat.contains('/') && !pat.starts_with("**") {
                    if let Ok(g2) = glob(&format!("**/{pat}")) {
                        builder.add(g2);
                    }
                }
            }
            if added > 0 {
                if let Ok(set) = builder.build() {
                    scoped.push((sk.clone(), set));
                }
            }
        }
        SkillActivationRegistry {
            scoped,
            activated: std::collections::HashSet::new(),
        }
    }

    /// 스킬 목록이 바뀌었을 때 다시 만든다 — 이미 넣은 스킬은 또 넣지 않는다.
    pub fn refresh(&mut self, skills: &[SkillRecord]) {
        self.scoped = Self::from_skills(skills).scoped;
    }

    /// 파일 도구가 접근한 경로 목록과 매칭되는 미활성 조건부 스킬을 찾아 세션당 1회 반환한다.
    pub fn activate_for_paths(&mut self, cwd: &Path, touched_paths: &[String]) -> Vec<SkillRecord> {
        if self.scoped.is_empty() || touched_paths.is_empty() {
            return Vec::new();
        }
        let normalized: Vec<String> = touched_paths
            .iter()
            .filter_map(|raw| {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return None;
                }
                let path = trimmed.replace('\\', "/");
                let root = format!("{}/", cwd.to_string_lossy().replace('\\', "/").trim_end_matches('/'));
                // `d:\` 와 `D:\` 처럼 대소문자만 다른 절대 경로도 작업 폴더 안으로 본다(Windows).
                let rel = match path.get(..root.len()) {
                    Some(head) if head == root || (cfg!(windows) && head.eq_ignore_ascii_case(&root)) => &path[root.len()..],
                    _ => path.as_str(),
                };
                Some(rel.trim_start_matches("./").to_string())
            })
            .collect();
        let mut newly = Vec::new();
        for (sk, set) in &self.scoped {
            let key = sk.name.trim().to_lowercase();
            if self.activated.contains(&key) {
                continue;
            }
            if normalized.iter().any(|p| set.is_match(p)) {
                self.activated.insert(key);
                newly.push(sk.clone());
            }
        }
        newly
    }

    pub fn format_activation_reminder(activated: &[SkillRecord]) -> Option<String> {
        if activated.is_empty() {
            return None;
        }
        let blocks: Vec<String> = activated
            .iter()
            .map(|sk| {
                format!(
                    "[Conditional Skill Activated: {} (paths: {})]\n{}",
                    sk.name,
                    sk.paths.join(", "),
                    sk.body
                )
            })
            .collect();
        Some(format!(
            "<system-reminder>\n{}\n</system-reminder>",
            blocks.join("\n\n---\n\n")
        ))
    }
}

/// 명세 가중치 — 이름 ×3, 설명 ×2, 본문 ×1 (부분일치 횟수).
fn score_skill(record: &SkillRecord, q_lower: &str) -> usize {
    if q_lower.is_empty() {
        return 0;
    }
    let count = |hay: &str| hay.to_lowercase().matches(q_lower).count();
    count(&record.name) * 3 + count(&record.description) * 2 + count(&record.body)
}

/// 발췌본 상한 — 원본 `BODY_EXCERPT_BYTES`(4KB).
pub const BODY_EXCERPT_BYTES: usize = 4 * 1024;

fn excerpt(body: &str) -> String {
    if body.len() <= BODY_EXCERPT_BYTES {
        return body.to_string();
    }
    let mut e = BODY_EXCERPT_BYTES;
    while e > 0 && !body.is_char_boundary(e) {
        e -= 1;
    }
    body[..e].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_overflow_limit_clear_phrase() {
        assert_eq!(
            parse_context_overflow_limit("maximum context length is 8192 tokens"),
            Some(8192)
        );
        assert_eq!(
            parse_context_overflow_limit("context window is 128,000 tokens"),
            Some(128_000)
        );
        // 모호한 오류 — None.
        assert_eq!(parse_context_overflow_limit("prompt is too long"), None);
        assert_eq!(parse_context_overflow_limit(""), None);
        // 범위 외 — None.
        assert_eq!(
            parse_context_overflow_limit("maximum context length is 500 tokens"),
            None
        );
    }

    #[test]
    fn window_digests_stable() {
        let d1 = provider_config_digest("openai-compat", "http://x", "m1");
        let d2 = provider_config_digest("openai-compat", "http://x", "m1");
        assert_eq!(d1, d2);
        assert_eq!(d1.len(), 16);
        // 다른 모델 — 다른 다이제스트.
        let d3 = provider_config_digest("openai-compat", "http://x", "m2");
        assert_ne!(d1, d3);
        let key = WindowKey {
            profile_id: "p".into(),
            engine: "openai-compat".into(),
            effective_model: "m1".into(),
            provider_config_digest: d1,
        };
        let kd = window_key_digest(&key);
        assert_eq!(kd.len(), 16);
    }

    #[test]
    fn window_registry_observe_lookup() {
        let mut reg = ContextWindowRegistry::new();
        let key = WindowKey {
            profile_id: "p".into(),
            engine: "openai-compat".into(),
            effective_model: "m1".into(),
            provider_config_digest: provider_config_digest("openai-compat", "http://x", "m1"),
        };
        assert!(reg.observe(&key, 32_000, 1000));
        assert_eq!(reg.lookup(&key, 2000), Some(32_000));
        // 만료 후 — None.
        assert_eq!(reg.lookup(&key, 1000 + DEFAULT_WINDOW_TTL_MS + 1), None);
        // 범위 외 — 저장 안 됨.
        assert!(!reg.observe(&key, 100, 1000));
    }

    #[test]
    fn window_registry_save_load() {
        let root = std::env::temp_dir().join(format!("connect-winreg-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&root);
        let mut reg = ContextWindowRegistry::new();
        let key = WindowKey {
            profile_id: "p".into(),
            engine: "e".into(),
            effective_model: "m".into(),
            provider_config_digest: "d".into(),
        };
        reg.observe(&key, 64_000, 1000);
        reg.save(&root);
        let loaded = ContextWindowRegistry::load(&root);
        assert_eq!(loaded.len(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn coordinator_begin_end() {
        let mut c = ProviderRequestCoordinator::new();
        let k = provider_capacity_key("openai-compat", "http://x");
        assert!(c.begin(&k, 2, 1000));
        assert!(c.begin(&k, 2, 1000));
        assert!(!c.begin(&k, 2, 1000)); // 용량 도달.
        c.end(&k);
        assert!(c.begin(&k, 2, 1000)); // 슬롯 반환 후.
        assert_eq!(c.max_observed_in_flight(&k), 2);
    }

    #[test]
    fn coordinator_quarantine() {
        let mut c = ProviderRequestCoordinator::new();
        let k = "k1";
        c.quarantine(k, 5000, 1000);
        assert!(!c.begin(k, 5, 2000)); // 격리 중.
        assert!(c.begin(k, 5, 7000)); // 격리 해제 후.
        let snap = c.snapshot();
        assert!(snap.iter().any(|s| s["capacityKey"] == "k1"));
    }

    #[test]
    fn settings_registry_validate() {
        let mut reg = SettingsRegistry::new();
        reg.register("model", "string", serde_json::json!("qwen"), "model name");
        reg.register("maxTokens", "number", serde_json::json!(4096), "max tokens");
        reg.register("verbose", "boolean", serde_json::json!(false), "verbose");
        assert!(reg.validate("model", &serde_json::json!("x")));
        assert!(!reg.validate("model", &serde_json::json!(123)));
        assert!(reg.validate("maxTokens", &serde_json::json!(100)));
        assert!(!reg.validate("maxTokens", &serde_json::json!("100")));
        assert!(reg.validate("verbose", &serde_json::json!(true)));
        // 미등록 — false.
        assert!(!reg.validate("unknown", &serde_json::json!("x")));
        assert_eq!(reg.default_for("model"), Some(&serde_json::json!("qwen")));
    }

    #[test]
    fn parse_skill_frontmatter() {
        let raw = "---\nname: my-skill\ndescription: does X\n---\n# Body\ncontent here";
        let rec = parse_skill(raw, "/skills/my-skill/SKILL.md").unwrap();
        assert_eq!(rec.name, "my-skill");
        assert_eq!(rec.description, "does X");
        assert!(rec.body.contains("content here"));
        // frontmatter 없음 — 디렉터리 이름.
        let rec2 = parse_skill("# Just body", "/skills/other/SKILL.md").unwrap();
        assert_eq!(rec2.name, "other");
        // 빈 본문 — None.
        assert!(parse_skill("---\nname: x\n---\n", "/skills/x/SKILL.md").is_none());
        // 8차 QA(S-RT-01, 2026-12-04): UTF-8 BOM 으로 시작해도 frontmatter 를 정상 찾아야 한다
        // (전엔 못 찾아 이름이 디렉터리명으로 폴백하고 frontmatter 원문이 본문에 노출됐다).
        let bom_raw = "\u{feff}---\nname: my-skill\ndescription: does X\n---\n# Body\ncontent here";
        let rec3 = parse_skill(bom_raw, "/skills/my-skill/SKILL.md").unwrap();
        assert_eq!(rec3.name, "my-skill", "BOM 때문에 디렉터리명으로 폴백하면 안 된다");
        assert_eq!(rec3.description, "does X");
        assert!(rec3.body.contains("content here"));
        assert!(!rec3.body.contains("---"), "frontmatter 원문이 본문에 새면 안 된다");
    }

    #[test]
    fn parse_skill_reads_agent_extension_fields_and_stays_backward_compatible() {
        let raw = "---\nskill_id: dbg_py\nname: dbg\nversion: 1.2.0\ndescription: d\ntriggers:\n  - fix bug\n  - refactor\nrequired_tools:\n  - file_read\n---\nbody text";
        let rec = parse_skill(raw, "/skills/dbg/SKILL.md").unwrap();
        assert_eq!(rec.skill_id, "dbg_py");
        assert_eq!(rec.version, "1.2.0");
        assert_eq!(rec.triggers, vec!["fix bug", "refactor"]);
        assert_eq!(rec.required_tools, vec!["file_read"]);
        // 확장 필드가 없는 기존 스킬은 그대로 로드되고 새 필드는 비어 있다.
        let old = parse_skill("---\nname: old\ndescription: x\n---\nbody", "/skills/old/SKILL.md").unwrap();
        assert_eq!(old.name, "old");
        assert!(old.triggers.is_empty() && old.required_tools.is_empty());
    }

    #[test]
    fn parse_skill_truncation() {
        let big = "a".repeat(MAX_SKILL_BODY_BYTES + 100);
        let rec = parse_skill(&format!("---\nname: big\n---\n{big}"), "/skills/big/SKILL.md").unwrap();
        assert!(rec.body.len() <= MAX_SKILL_BODY_BYTES);
        assert!(rec.body.ends_with(TRUNCATION_FOOTER));
    }

    #[test]
    fn skill_index_search() {
        let mut idx = SkillIndex::new();
        idx.add(SkillRecord {
            name: "deploy".into(),
            description: "deploy to prod".into(),
            body: "run deploy".into(),
            path: "a".into(),
            mcp: None,
            ..Default::default()
        });
        idx.add(SkillRecord {
            name: "test".into(),
            description: "run tests".into(),
            body: "cargo test".into(),
            path: "b".into(),
            mcp: None,
            ..Default::default()
        });
        let r = idx.search("deploy", 5);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].name, "deploy");
        let r2 = idx.search("nope", 5);
        assert!(r2.is_empty());
    }

    /// 명세 규칙: frontmatter `mcp:` 블록 → SkillRecord.mcp. name 없으면 mcp 만 버린다
    /// (스킬 자체는 로드). args 는 인라인 JSON 배열 · 멀티라인 YAML 리스트 둘 다.
    #[test]
    fn parse_skill_mcp_block() {
        // 인라인 JSON args.
        let raw = "---\nname: its-mcp\ndescription: d\nmcp:\n  name: its-mcp\n  transport: http\n  url: https://example.com/mcp\n  args: [\"-y\", \"pkg\"]\n---\nbody text";
        let r = parse_skill(raw, "f.md").unwrap();
        let mcp = r.mcp.clone().expect("mcp 블록이 파싱돼야 한다");
        assert_eq!(mcp.name, "its-mcp");
        assert_eq!(mcp.transport, "http");
        assert_eq!(mcp.url.as_deref(), Some("https://example.com/mcp"));
        assert_eq!(mcp.args, vec!["-y", "pkg"]);
        // 멀티라인 YAML 리스트 args.
        let raw2 = "---\nname: yaml-args\nmcp:\n  name: srv\n  command: node\n  args:\n    - \"-y\"\n    - \"pkg2\"\n---\nbody";
        let r2 = parse_skill(raw2, "g.md").unwrap();
        let mcp2 = r2.mcp.clone().unwrap();
        assert_eq!(mcp2.command.as_deref(), Some("node"));
        assert_eq!(mcp2.args, vec!["-y", "pkg2"]);
        assert_eq!(mcp2.transport, "stdio", "transport 없으면 기본 stdio");
        // name 없는 mcp 블록 — 스킬은 로드되고 mcp 만 없다.
        let raw3 = "---\nname: orphan\nmcp:\n  transport: http\n  url: https://example.com\n---\nbody";
        let r3 = parse_skill(raw3, "h.md").unwrap();
        assert!(r3.mcp.is_none(), "name 없는 mcp 블록은 통째로 버려야 한다");
        // mcp 없는 스킬.
        let r4 = parse_skill("---\nname: plain\n---\nbody", "i.md").unwrap();
        assert!(r4.mcp.is_none());
        // 8차 QA(M-RT-04B, 2026-12-04): 따옴표를 붙여 쓴 스칼라 값 — name/command 에 글자 그대로
        // 따옴표가 남으면 `mcpName="\"qsrv\""`로 저장되고, Windows 에서 명령을 그대로 실행하면
        // `os error 123`으로 깨진다. 벗겨내야 한다.
        let raw5 = "---\nname: quoted\nmcp:\n  name: \"qsrv\"\n  command: 'node'\n  transport: \"stdio\"\n---\nbody";
        let r5 = parse_skill(raw5, "j.md").unwrap();
        let mcp5 = r5.mcp.clone().expect("mcp 블록이 파싱돼야 한다");
        assert_eq!(mcp5.name, "qsrv", "둘러싼 쌍따옴표를 벗겨야 한다");
        assert_eq!(mcp5.command.as_deref(), Some("node"), "둘러싼 홑따옴표를 벗겨야 한다");
        assert_eq!(mcp5.transport, "stdio");
    }

    /// 명세 규칙: 이름 ×3 > 설명 ×2 > 본문 ×1 — 점수 순으로 정렬된다.
    #[test]
    fn search_input_scores_by_weight() {
        let mut idx = SkillIndex::new();
        // 이름 일치 1회 = 3점.
        idx.add(SkillRecord { name: "beta alpha".into(), description: "x".into(), body: "x".into(), path: "a".into(), mcp: None, ..Default::default() });
        // 설명 일치 2회 = 4점 → 이름 일치보다 위에 있어야 한다.
        idx.add(SkillRecord { name: "zeta".into(), description: "beta beta".into(), body: "x".into(), path: "b".into(), mcp: None, ..Default::default() });
        let r = idx.search_input("", "beta", None);
        assert_eq!(r["total"], 2);
        assert_eq!(r["matches"][0]["name"], "zeta", "설명이 2회 일치한 쪽이 먼저 나와야 한다");
        // 이름 정확 일치 + 결과 1개 → 전체 본문.
        let r2 = idx.search_input("beta alpha", "", None);
        assert_eq!(r2["total"], 1);
        assert_eq!(r2["matches"][0]["body"], "x");
        // 이름이 없으면 본문을 발췌로 반환 (여기선 본문이 짧아 동일).
        // 빈 인덱스 — 안내 메시지.
        let empty = SkillIndex::new();
        let r3 = empty.search_input("", "beta", None);
        assert_eq!(r3["total"], 0);
        assert!(r3["message"].as_str().unwrap_or("").contains("No skills loaded"));
    }

    /// 명세 규칙: 이름만 있고 query 없으면 기본 1개.
    #[test]
    fn search_input_name_only_defaults_to_one() {
        let mut idx = SkillIndex::new();
        idx.add(SkillRecord { name: "rel".into(), description: "a".into(), body: "b".into(), path: "a".into(), mcp: None, ..Default::default() });
        idx.add(SkillRecord { name: "rel2".into(), description: "a".into(), body: "b".into(), path: "b".into(), mcp: None, ..Default::default() });
        let r = idx.search_input("rel", "", None);
        // 접두어 매치로 2개가 풀에 오르지만 limit 기본 1.
        assert_eq!(r["total"], 1);
        assert_eq!(r["matches"][0]["name"], "rel");
    }

    /// 명세 규칙: promoted 항목만 병합, 이름 미충돌 시, 기존 스킬 우선.
    #[test]
    fn add_promoted_generated_merges_only_promoted() {
        let root = std::env::temp_dir().join(format!("connect-gen-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&root);
        let mut store = crate::p6_stores::GeneratedSkillStore::default();
        store.add("gen-a", "promoted desc", "").unwrap();
        store.promote("gen-a");
        store.add("gen-b", "draft desc", "").unwrap(); // draft — 병합 대상 아님
        store.save(&root).unwrap();
        let mut idx = SkillIndex::new();
        idx.add(SkillRecord { name: "existing".into(), description: "d".into(), body: "b".into(), path: "p".into(), mcp: None, ..Default::default() });
        let added = idx.add_promoted_generated(&root);
        assert_eq!(added, 1, "promoted 1건만 병합돼야 한다");
        assert_eq!(idx.list().len(), 2);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// G-04 파이프라인 — SKILL.md frontmatter mcp → SkillIndex → SkillMcpManager.
    #[test]
    fn skill_index_feeds_mcp_manager() {
        let root = std::env::temp_dir().join(format!("connect-p5-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&root);
        let d = root.join("with-mcp");
        let _ = std::fs::create_dir_all(&d);
        std::fs::write(
            d.join("SKILL.md"),
            "---\nname: with-mcp\ndescription: has embedded mcp\nmcp:\n  name: srv-a\n  transport: http\n  url: https://8.8.8.8/mcp\n---\nbody",
        )
        .unwrap();
        let d2 = root.join("no-mcp");
        let _ = std::fs::create_dir_all(&d2);
        std::fs::write(d2.join("SKILL.md"), "---\nname: no-mcp\ndescription: plain\n---\nbody").unwrap();
        let mut index = SkillIndex::new();
        for dir in [&d, &d2] {
            let file = dir.join("SKILL.md");
            let raw = std::fs::read_to_string(&file).unwrap();
            index.add(parse_skill(&raw, &file.to_string_lossy()).unwrap());
        }
        let mgr = crate::p15_mcp_skill::SkillMcpManager::from_skill_index(&index);
        // 원본 listAll: .mcp 있는 스킬만.
        let entries = mgr.list_all();
        assert_eq!(entries.len(), 1, "mcp 있는 스킬만 목록에 올라야 한다");
        assert_eq!(entries[0].skill_name, "with-mcp");
        assert_eq!(entries[0].status, "stopped");
        // http + 퍼블릭 URL — SSRF 검사를 통과해 전송이 만들어진다(연결은 하지 않는다).
        assert!(url_passes_ssrf_check(&entries[0].config));
        let _ = std::fs::remove_dir_all(&root);
    }

    fn url_passes_ssrf_check(cfg: &crate::p15_mcp_skill::SkillMcpConfig) -> bool {
        crate::p15_mcp_skill::build_http_transport(cfg.url.as_deref().unwrap_or(""), &[]).is_ok()
    }

    #[test]
    fn parse_skill_cache_returns_consistent_records_and_updates_path() {
        let raw = "---\nname: cached-skill\ndescription: memoized yaml\n---\n# Body\nHello";
        let first = parse_skill(raw, "/path/one/SKILL.md").expect("first parse");
        let second = parse_skill(raw, "/path/two/SKILL.md").expect("cached parse");
        assert_eq!(first.name, "cached-skill");
        assert_eq!(second.name, "cached-skill");
        assert_eq!(second.description, "memoized yaml");
        assert_eq!(second.path, "/path/two/SKILL.md");
    }

    #[test]
    fn parse_skill_paths_and_lazy_activation_registry_fires_once() {
        let raw = "---\nname: rust-only\ndescription: Rust rules\npaths:\n  - \"src/**/*.rs\"\n  - \"Cargo.toml\"\n---\nUse Result everywhere.";
        let sk = parse_skill(raw, "/ws/.connect-code/skills/rust-only/SKILL.md").expect("parse");
        assert_eq!(sk.paths, vec!["src/**/*.rs".to_string(), "Cargo.toml".to_string()]);

        let mut reg = SkillActivationRegistry::from_skills(&[sk]);
        let cwd = Path::new("/ws");
        assert!(reg.activate_for_paths(cwd, &["README.md".to_string()]).is_empty());
        let hit1 = reg.activate_for_paths(cwd, &["src/engine/main.rs".to_string()]);
        assert_eq!(hit1.len(), 1);
        assert_eq!(hit1[0].name, "rust-only");
        // 동일 세션에서 재접근해도 중복 주입하지 않는다.
        let hit2 = reg.activate_for_paths(cwd, &["Cargo.toml".to_string()]);
        assert!(hit2.is_empty(), "conditional skill must activate at most once per session");
        let reminder = SkillActivationRegistry::format_activation_reminder(&hit1).unwrap();
        assert!(reminder.contains("Use Result everywhere."));
    }

    #[test]
    fn inline_paths_keep_brace_globs_and_match_absolute_paths() {
        let raw = "---\nname: web\ndescription: d\npaths: [\"**/*.{ts,tsx}\", \"docs/**\"]\n---\nbody";
        let sk = parse_skill(raw, "/ws/skills/web/SKILL.md").unwrap();
        assert_eq!(sk.paths, ["**/*.{ts,tsx}", "docs/**"]);
        let mut reg = SkillActivationRegistry::from_skills(&[sk]);
        let cwd = Path::new("/ws/Proj");
        // Windows 에서는 드라이브·폴더의 대소문자가 달라도 작업 폴더 안이다.
        let touched = if cfg!(windows) { "/WS/proj/src/a.TSX" } else { "/ws/Proj/src/a.tsx" };
        assert_eq!(reg.activate_for_paths(cwd, &[touched.to_string()]).len(), 1);
        reg.refresh(&[]);
        assert!(reg.activate_for_paths(cwd, &["docs/x.md".to_string()]).is_empty());
    }

    // ---- plan/16 묶음 C (SM-7, SM-8)

    #[test]
    fn sm7_indented_frontmatter_lines_do_not_override_top_level_keys() {
        let raw = "---\nname: real-name\ndescription: real desc\nmetadata:\n  name: impostor\n  description: other\n  paths: [\"x/**\"]\npaths: [\"src/**\"]\n---\nbody text\n";
        let rec = parse_skill(raw, "/skills/real/SKILL.md").unwrap();
        assert_eq!(rec.name, "real-name");
        assert_eq!(rec.description, "real desc");
        assert_eq!(rec.paths, vec!["src/**".to_string()]);
        // 멀티라인 description 의 들여쓴 연속줄은 그대로 합쳐진다.
        let folded = "---\nname: f\ndescription: >\n  first\n  second\n---\nbody\n";
        assert_eq!(parse_skill(folded, "/skills/f/SKILL.md").unwrap().description, "first second");
    }

    #[test]
    fn sm8_read_skill_text_decodes_utf16_rejects_oversize_and_reports_missing() {
        let dir = std::env::temp_dir().join(format!("cc-sm8-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let text = "---\nname: 한글 스킬\ndescription: 설명\n---\n본문입니다\n";
        let mut bytes = vec![0xFF, 0xFE];
        for u in text.encode_utf16() {
            bytes.extend_from_slice(&u.to_le_bytes());
        }
        let utf16 = dir.join("utf16.md");
        std::fs::write(&utf16, &bytes).unwrap();
        let read = read_skill_text(&utf16).unwrap();
        assert_eq!(parse_skill(&read, "/s/utf16/SKILL.md").unwrap().name, "한글 스킬");
        let big = dir.join("big.md");
        std::fs::write(&big, vec![b'a'; (MAX_SKILL_FILE_BYTES + 1) as usize]).unwrap();
        assert!(read_skill_text(&big).unwrap_err().contains("larger"));
        assert!(read_skill_text(&dir.join("nope.md")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn extract_skill_body_preserves_full_content_over_16kib() {
        let large_body = format!("{}\nTAIL_MARKER", "x".repeat(20 * 1024));
        let raw = format!("---\nname: big\ndescription: big desc\n---\n\n{large_body}\n");
        let rec = parse_skill(&raw, "/s/big/SKILL.md").unwrap();
        assert!(rec.body.ends_with(TRUNCATION_FOOTER));
        assert!(rec.body.len() <= MAX_SKILL_BODY_BYTES);
        let full = extract_skill_body(&raw);
        assert_eq!(full, large_body);
        assert!(full.ends_with("TAIL_MARKER"));
    }

    #[test]
    fn p2_9_and_p2_10_paths_comments_and_empty_disable_guard() {
        let raw = "---\n# comment\nname: BracesSkill\npaths: [\"src/{a,b}.ts\", \"docs/*.md\"] # trailing\n---\nbody\n";
        let rec = parse_skill(raw, "/s/braces/SKILL.md").unwrap();
        assert_eq!(rec.paths, vec!["src/{a,b}.ts", "docs/*.md"]);

        assert!(split_outside_braces("},src/{x,y}.rs,docs/a.md").len() == 3);

        let hidden_empty = "---\nname: HiddenEmpty\ndisable-model-invocation: true\n---\n\n";
        assert!(frontmatter_disables_model_invocation(hidden_empty));
    }
}

#[cfg(test)]
mod overflow_room_tests {
    use super::*;

    #[test]
    fn output_only_overflow_is_shrunk_not_compacted() {
        let anthropic = "input length and max_tokens exceed context limit: 190000 + 16000 > 200000";
        assert_eq!(parse_context_overflow_components(anthropic), Some((190_000, 200_000)));
        assert!(is_context_overflow_error(anthropic));
        let openai = "This model's maximum context length is 128000 tokens. However, you requested 130000 tokens (120000 in the messages, 10000 in the completion).";
        assert_eq!(parse_context_overflow_components(openai), Some((120_000, 128_000)));
        assert_eq!(output_room(190_000, 200_000), Some(9_000));
        assert_eq!(output_room(199_500, 200_000), None, "답을 담을 자리가 없으면 압축한다");
        // 입력 자체가 창을 넘는 오류는 여기서 다루지 않는다.
        assert_eq!(parse_context_overflow_components("prompt is too long: 210000 tokens > 200000 maximum"), None);
    }

    #[test]
    fn a_token_budget_is_read_only_where_it_is_written_as_one() {
        assert_eq!(parse_prompt_token_budget("+500k 전체를 점검해"), Some(500_000));
        assert_eq!(parse_prompt_token_budget("refactor this +1.5M."), Some(1_500_000));
        assert_eq!(parse_prompt_token_budget("please use 2M tokens on it"), Some(2_000_000));
        assert_eq!(parse_prompt_token_budget("Spend 30k token here"), Some(30_000));
        assert_eq!(parse_prompt_token_budget("the offset is +5m from the start of the file"), None);
        assert_eq!(parse_prompt_token_budget("500k 줄짜리 파일"), None);
        assert_eq!(parse_prompt_token_budget("this module will use 2k tokens per request"), None);
        assert_eq!(parse_prompt_token_budget("전부 점검해. use 2M tokens"), Some(2_000_000));
        assert_eq!(parse_prompt_token_budget("코드를 고쳐\nuse 500k tokens 로"), Some(500_000));
    }

    #[test]
    fn a_budget_stops_near_its_end_or_when_continuing_adds_nothing() {
        assert!(token_budget_continues(10_000, 2_000, 0, 2_000, 0));
        assert!(!token_budget_continues(10_000, 9_000, 1, 3_000, 3_000), "90% 를 썼다");
        assert!(token_budget_continues(100_000, 3_000, 2, 100, 100), "3번까지는 본다");
        assert!(!token_budget_continues(100_000, 3_000, 3, 100, 100));
        assert!(token_budget_continues(100_000, 9_000, 3, 4_000, 100), "한 번 적었던 것만으로는 멈추지 않는다");
    }
}
