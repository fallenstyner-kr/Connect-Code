//! 단일 창 에이전트 관리 모드(Agent Management Mode) — 코어 모델 · 설정 · 2단계 스킬 ·
//! 개별 서버 헬스체크 · VRAM 호스트 순차 큐 · 비동기 병렬 서브 에이전트 실행.
//!
//! 명세: `plan/에이전트-관리-모드-구현계획-2026-11-23.md`

use crate::config::{SecretStore, Settings};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const SCHEMA_VERSION: &str = "1.0";
pub const AGENTS_CONFIG_REL_PATH: &str = ".connect-code/agents_config.json";
const MAX_SKILL_BODY_BYTES: usize = 16 * 1024;

// ================================================================ 데이터 모델

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ExecutionMode {
    #[serde(rename = "ALWAYS_ON")]
    AlwaysOn,
    #[serde(rename = "AUTO")]
    Auto,
    #[serde(rename = "DISABLED")]
    Disabled,
}

impl Default for ExecutionMode {
    fn default() -> Self {
        ExecutionMode::Auto
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ExecutionStage {
    #[serde(rename = "PRE_PROCESS")]
    PreProcess,
    #[serde(rename = "PARALLEL")]
    Parallel,
    #[serde(rename = "POST_PROCESS")]
    PostProcess,
    #[serde(rename = "ON_DEMAND")]
    OnDemand,
}

impl Default for ExecutionStage {
    fn default() -> Self {
        ExecutionStage::OnDemand
    }
}

impl ExecutionStage {
    pub fn as_str(&self) -> &'static str {
        match self {
            ExecutionStage::PreProcess => "PRE_PROCESS",
            ExecutionStage::Parallel => "PARALLEL",
            ExecutionStage::PostProcess => "POST_PROCESS",
            ExecutionStage::OnDemand => "ON_DEMAND",
        }
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct AgentServerConfig {
    #[serde(alias = "providerType")]
    pub provider_type: String, // "openai_compatible" | "ollama_native" | "anthropic" | "gemini"
    #[serde(alias = "baseUrl")]
    pub base_url: String,
    #[serde(alias = "apiKeyRef")]
    pub api_key_ref: String, // "" | "env:VAR" | "keychain:id"
    #[serde(alias = "modelId", alias = "model")]
    pub model_id: String,
    pub temperature: f64,
    #[serde(alias = "topP")]
    pub top_p: f64,
    #[serde(alias = "maxTokens")]
    pub max_tokens: u32,
    #[serde(alias = "contextWindow")]
    pub context_window: u32,
    #[serde(alias = "timeoutSec")]
    pub timeout_sec: u64,
}

impl Default for AgentServerConfig {
    fn default() -> Self {
        AgentServerConfig {
            provider_type: "openai_compatible".to_string(),
            base_url: "http://127.0.0.1:11434/v1".to_string(),
            api_key_ref: String::new(),
            model_id: String::new(),
            temperature: 0.2,
            top_p: 1.0,
            max_tokens: 4096,
            context_window: 32768,
            timeout_sec: 60,
        }
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct SkillBinding {
    pub skill_id: String,
    pub source_path: String,
    pub enabled: bool,
    pub priority: u32,
}

impl Default for SkillBinding {
    fn default() -> Self {
        SkillBinding {
            skill_id: String::new(),
            source_path: String::new(),
            enabled: true,
            priority: 1,
        }
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct RoutingPolicy {
    pub max_parallel_sub_agents: usize,
    pub fallback_to_main_on_sub_error: bool,
    pub sub_agent_timeout_sec: u64,
    pub serialize_same_host_different_models: bool,
}

impl Default for RoutingPolicy {
    fn default() -> Self {
        RoutingPolicy {
            max_parallel_sub_agents: 3,
            fallback_to_main_on_sub_error: true,
            sub_agent_timeout_sec: 60,
            serialize_same_host_different_models: true,
        }
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct MainAgentConfig {
    pub id: String,
    pub name: String,
    pub system_prompt: String,
    pub server: AgentServerConfig,
}

impl Default for MainAgentConfig {
    fn default() -> Self {
        MainAgentConfig {
            id: "main_orchestrator".to_string(),
            name: crate::i18n::tr("메인 오케스트레이터", "Main Orchestrator"),
            system_prompt: crate::i18n::tr("사용자 요청을 분석하여 필요한 하위 에이전트에 위임하고, 결과를 검증하여 최종 답변을 작성합니다.", "Analyse the user request, delegate to the right sub-agents, verify their results and write the final answer."),
            server: AgentServerConfig::default(),
        }
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct SubAgentConfig {
    pub id: String,
    pub name: String,
    pub execution_mode: ExecutionMode,
    pub execution_stage: ExecutionStage,
    pub description: String,
    pub system_prompt: String,
    pub max_retries: u32,
    pub skills: Vec<SkillBinding>,
    pub server: AgentServerConfig,
}

impl Default for SubAgentConfig {
    fn default() -> Self {
        SubAgentConfig {
            id: "sub_01".to_string(),
            name: crate::i18n::tr("새 하위 에이전트", "New Sub-Agent"),
            execution_mode: ExecutionMode::Auto,
            execution_stage: ExecutionStage::OnDemand,
            description: String::new(),
            system_prompt: String::new(),
            max_retries: 1,
            skills: Vec::new(),
            server: AgentServerConfig::default(),
        }
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct AgentsConfig {
    pub schema_version: String,
    pub enabled: bool,
    pub routing_policy: RoutingPolicy,
    pub main_agent: MainAgentConfig,
    pub sub_agents: Vec<SubAgentConfig>,
}

impl Default for AgentsConfig {
    fn default() -> Self {
        AgentsConfig {
            schema_version: SCHEMA_VERSION.to_string(),
            enabled: false,
            routing_policy: RoutingPolicy::default(),
            main_agent: MainAgentConfig::default(),
            sub_agents: Vec::new(),
        }
    }
}

impl AgentsConfig {
    /// 기존 Connect Code `Settings` 로 메인 에이전트 기본 서버를 채운다.
    pub fn default_from_settings(settings: &Settings) -> Self {
        let mut cfg = AgentsConfig::default();
        cfg.main_agent.server.provider_type = match settings.engine {
            crate::config::EngineId::Anthropic => "anthropic".to_string(),
            crate::config::EngineId::OpenaiCompat => "openai_compatible".to_string(),
        };
        if !settings.base_url.trim().is_empty() {
            cfg.main_agent.server.base_url = settings.base_url.clone();
        }
        if !settings.model.trim().is_empty() {
            cfg.main_agent.server.model_id = settings.model.clone();
        }
        cfg.main_agent.server.temperature = settings.temperature;
        cfg.main_agent.server.max_tokens = settings.max_tokens;
        cfg
    }

    /// 활성화된 하위 에이전트(`ALWAYS_ON` 또는 `AUTO`)가 있는지 여부.
    pub fn has_active_sub_agents(&self) -> bool {
        self.enabled
            && self
                .sub_agents
                .iter()
                .any(|s| s.execution_mode != ExecutionMode::Disabled)
    }
}

// ================================================================ 저장 · 로드 · 검증 · 비밀값

pub fn workspace_agents_config_path(cwd: &Path) -> PathBuf {
    cwd.join(AGENTS_CONFIG_REL_PATH)
}

pub fn global_agents_config_path() -> Option<PathBuf> {
    if cfg!(test)
        && std::env::var(crate::session::DATA_DIR_VAR)
            .ok()
            .map(|v| v.trim().is_empty())
            .unwrap_or(true)
    {
        return None;
    }
    let shared = crate::session::data_root().join("agents_config.json");
    if shared.is_file() {
        return Some(shared);
    }
    if let Some(legacy) = std::env::var_os("APPDATA")
        .or_else(|| std::env::var_os("HOME"))
        .map(|h| PathBuf::from(h).join("connect-code").join("agents_config.json"))
    {
        if legacy.is_file() {
            return Some(legacy);
        }
    }
    Some(shared)
}

/// 워크스페이스 `.connect-code/agents_config.json` 우선, 없으면 전역 설정, 없으면 Settings 기반 기본값.
pub fn load_agents_config(cwd: &Path, settings: Option<&Settings>) -> AgentsConfig {
    let ws_path = workspace_agents_config_path(cwd);
    if let Ok(raw) = std::fs::read_to_string(&ws_path) {
        if let Ok(mut cfg) = serde_json::from_str::<AgentsConfig>(raw.trim_start_matches('\u{feff}')) {
            normalize_agents_config(&mut cfg);
            return cfg;
        }
    }
    if let Some(gp) = global_agents_config_path() {
        if let Ok(raw) = std::fs::read_to_string(&gp) {
            if let Ok(mut cfg) = serde_json::from_str::<AgentsConfig>(raw.trim_start_matches('\u{feff}')) {
                normalize_agents_config(&mut cfg);
                return cfg;
            }
        }
    }
    match settings {
        Some(s) => AgentsConfig::default_from_settings(s),
        None => AgentsConfig::default(),
    }
}

/// `agents_config.json` 이 디스크에 실제로 존재하는 경우에만 로드 (미설정 시 기존 채팅 루프 100% 무영향).
pub fn load_existing_agents_config(cwd: &Path) -> Option<AgentsConfig> {
    let ws_path = workspace_agents_config_path(cwd);
    if let Ok(raw) = std::fs::read_to_string(&ws_path) {
        if let Ok(mut cfg) = serde_json::from_str::<AgentsConfig>(raw.trim_start_matches('\u{feff}')) {
            normalize_agents_config(&mut cfg);
            return Some(cfg);
        }
    }
    if let Some(gp) = global_agents_config_path() {
        if let Ok(raw) = std::fs::read_to_string(&gp) {
            if let Ok(mut cfg) = serde_json::from_str::<AgentsConfig>(raw.trim_start_matches('\u{feff}')) {
                normalize_agents_config(&mut cfg);
                return Some(cfg);
            }
        }
    }
    None
}

pub fn normalize_agents_config(cfg: &mut AgentsConfig) {
    if cfg.schema_version.trim().is_empty() {
        cfg.schema_version = SCHEMA_VERSION.to_string();
    }
    if cfg.main_agent.id.trim().is_empty() {
        cfg.main_agent.id = "main_orchestrator".to_string();
    }
    cfg.routing_policy.max_parallel_sub_agents =
        cfg.routing_policy.max_parallel_sub_agents.clamp(1, 16);
    cfg.routing_policy.sub_agent_timeout_sec =
        cfg.routing_policy.sub_agent_timeout_sec.clamp(5, 600);
    for sub in &mut cfg.sub_agents {
        match sub.execution_mode {
            ExecutionMode::Auto | ExecutionMode::Disabled => {
                sub.execution_stage = ExecutionStage::OnDemand;
            }
            ExecutionMode::AlwaysOn => {
                if sub.execution_stage == ExecutionStage::OnDemand {
                    sub.execution_stage = ExecutionStage::PreProcess;
                }
            }
        }
        sub.skills.sort_by_key(|s| s.priority);
    }
}

pub fn validate_agents_config(cfg: &AgentsConfig) -> Result<(), Vec<String>> {
    let mut errors = Vec::new();
    if cfg.schema_version != SCHEMA_VERSION {
        errors.push(crate::i18n::tr(
            &format!("지원하지 않는 schema_version: '{}' (기대값: '{SCHEMA_VERSION}')", cfg.schema_version),
            &format!("Unsupported schema_version: '{}' (expected '{SCHEMA_VERSION}')", cfg.schema_version),
        ));
    }
    validate_server("main_agent", &cfg.main_agent.server, &mut errors);
    let mut seen_ids: HashSet<String> = HashSet::new();
    seen_ids.insert(cfg.main_agent.id.to_lowercase());
    for (idx, sub) in cfg.sub_agents.iter().enumerate() {
        let id = sub.id.trim();
        if id.is_empty()
            || id.len() > 48
            || !id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            errors.push(crate::i18n::tr(
                &format!("sub_agents[{idx}].id '{}' 형식이 올바르지 않습니다 (영문·숫자·_·-, 최대 48자).", sub.id),
                &format!("sub_agents[{idx}].id '{}' is invalid (letters, digits, _ and - only; max 48 chars).", sub.id),
            ));
        } else if !seen_ids.insert(id.to_lowercase()) {
            errors.push(crate::i18n::tr(
                &format!("중복된 에이전트 id: '{}'", sub.id),
                &format!("Duplicate agent id: '{}'", sub.id),
            ));
        }
        if sub.name.trim().is_empty() {
            errors.push(crate::i18n::tr(
                &format!("에이전트 '{}' 의 이름이 비어 있습니다.", sub.id),
                &format!("Agent '{}' has an empty name.", sub.id),
            ));
        }
        if sub.execution_mode != ExecutionMode::Disabled {
            validate_server(&sub.id, &sub.server, &mut errors);
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

fn validate_server(agent_id: &str, srv: &AgentServerConfig, errors: &mut Vec<String>) {
    let allowed = ["openai_compatible", "ollama_native", "anthropic", "gemini"];
    if !allowed.contains(&srv.provider_type.as_str()) {
        errors.push(crate::i18n::tr(
            &format!("{agent_id}: 알 수 없는 provider_type '{}'", srv.provider_type),
            &format!("{agent_id}: unknown provider_type '{}'", srv.provider_type),
        ));
    }
    let url = srv.base_url.trim();
    if url.is_empty()
        || !(url.starts_with("http://")
            || url.starts_with("https://")
            || url.starts_with("stub://"))
    {
        errors.push(crate::i18n::tr(
            &format!("{agent_id}: base_url은 http:// 또는 https:// 로 시작해야 합니다 ('{url}')."),
            &format!("{agent_id}: base_url must start with http:// or https:// ('{url}')."),
        ));
    }
    // 평문 API 키 직접 저장 방지(sk- / ghp_ 등 감지).
    let kref = srv.api_key_ref.trim();
    if !kref.is_empty() && !kref.starts_with("env:") && !kref.starts_with("keychain:") {
        errors.push(crate::i18n::tr(
            &format!("{agent_id}: api_key_ref는 빈 값, 'env:<VAR>', 또는 'keychain:<ID>' 형식이어야 합니다."),
            &format!("{agent_id}: api_key_ref must be empty, 'env:<VAR>' or 'keychain:<ID>'."),
        ));
    }
}

pub fn save_agents_config(cwd: &Path, cfg: &AgentsConfig) -> Result<PathBuf, String> {
    let mut normalized = cfg.clone();
    normalize_agents_config(&mut normalized);
    if let Err(errs) = validate_agents_config(&normalized) {
        return Err(errs.join("; "));
    }
    let path = workspace_agents_config_path(cwd);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| crate::i18n::tr(&format!("설정 디렉터리 생성 실패: {e}"), &format!("Failed to create config directory: {e}")))?;
    }
    let body = serde_json::to_string_pretty(&normalized)
        .map_err(|e| crate::i18n::tr(&format!("JSON 직렬화 실패: {e}"), &format!("JSON serialization failed: {e}")))?;
    std::fs::write(&path, body).map_err(|e| crate::i18n::tr(&format!("agents_config.json 저장 실패: {e}"), &format!("Failed to save agents_config.json: {e}")))?;
    Ok(path)
}

/// 내보내기용 JSON — 평문 API 키가 없도록 `api_key_ref`만 유지.
pub fn export_safe_config(cfg: &AgentsConfig) -> Value {
    let mut cloned = cfg.clone();
    normalize_agents_config(&mut cloned);
    serde_json::to_value(cloned).unwrap_or_else(|_| json!({}))
}

/// `api_key_ref` (`""` | `"env:VAR"` | `"keychain:id"`)를 런타임 API 키로 해석.
pub fn resolve_api_key(api_key_ref: &str, cwd: &Path) -> Option<String> {
    let trimmed = api_key_ref.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(var_name) = trimmed.strip_prefix("env:") {
        let var = var_name.trim();
        if var.is_empty() {
            return None;
        }
        return std::env::var(var).ok().filter(|v| !v.trim().is_empty());
    }
    if let Some(secret_id) = trimmed.strip_prefix("keychain:") {
        let sid = secret_id.trim();
        if sid.is_empty() {
            return None;
        }
        let store = SecretStore::load(cwd);
        return store
            .get(&format!("agent:{sid}"))
            .or_else(|| store.get(sid))
            .map(String::from)
            .filter(|v| !v.trim().is_empty());
    }
    None
}

/// 에이전트 API 키를 OS DPAPI 암호화 저장소(`SecretStore`)에 안전하게 보관하고 `keychain:<id>` 참조 문자열을 반환한다.
pub fn save_agent_secret(cwd: &Path, secret_id: &str, raw_key: &str) -> Result<String, String> {
    let sid = secret_id.trim();
    if sid.is_empty() {
        return Err("secret_id is required".to_string());
    }
    let mut store = SecretStore::load(cwd);
    let storage_key = format!("agent:{sid}");
    if raw_key.trim().is_empty() {
        store.remove(&storage_key);
    } else {
        store.set(&storage_key, raw_key.trim());
    }
    store
        .save(cwd)
        .map_err(|e| crate::i18n::tr(&format!("SecretStore 저장 실패: {e}"), &format!("Failed to save to SecretStore: {e}")))?;
    if raw_key.trim().is_empty() {
        Ok(String::new())
    } else {
        Ok(format!("keychain:{sid}"))
    }
}

// ================================================================ Skill Frontmatter & 2단계 로딩

/// 에이전트 관리 모드용 Skill 메타데이터 + 본문 (`SKILL.md`).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AgentSkillMeta {
    pub skill_id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub triggers: Vec<String>,
    pub required_tools: Vec<String>,
    pub source_path: String,
    #[serde(default, skip_serializing)]
    pub body: String,
}

/// `SKILL.md` 의 YAML Frontmatter(`skill_id`, `name`, `version`, `description`, `triggers`, `required_tools`) + 본문 파싱.
pub fn parse_agent_skill_md(raw: &str, source_path: &str) -> Option<AgentSkillMeta> {
    let trimmed_raw = raw.trim_start_matches('\u{feff}');
    let lines: Vec<&str> = trimmed_raw.lines().collect();
    let mut skill_id = String::new();
    let mut name = String::new();
    let mut version = "1.0.0".to_string();
    let mut description = String::new();
    let mut triggers: Vec<String> = Vec::new();
    let mut required_tools: Vec<String> = Vec::new();
    let mut body_start = 0;

    if lines.first().map(|l| l.trim() == "---").unwrap_or(false) {
        if let Some(rel_end) = lines[1..].iter().position(|l| l.trim() == "---") {
            let end = rel_end + 1;
            let mut i = 1;
            while i < end {
                let line = lines[i];
                if let Some((k, v)) = line.split_once(':') {
                    let key = k.trim().to_lowercase();
                    let val = v.trim();
                    let unquoted = val.trim_matches('"').trim_matches('\'');
                    match key.as_str() {
                        "skill_id" | "id" => skill_id = unquoted.to_string(),
                        "name" => name = unquoted.to_string(),
                        "version" => {
                            if !unquoted.is_empty() {
                                version = unquoted.to_string();
                            }
                        }
                        "description" => description = unquoted.to_string(),
                        "triggers" => {
                            let (items, next_i) = parse_yaml_string_list(val, &lines, i, end);
                            triggers = items;
                            i = next_i;
                            continue;
                        }
                        "required_tools" | "requiredtools" | "tools" => {
                            let (items, next_i) = parse_yaml_string_list(val, &lines, i, end);
                            required_tools = items;
                            i = next_i;
                            continue;
                        }
                        _ => {}
                    }
                }
                i += 1;
            }
            body_start = end + 1;
        }
    }

    let fallback_name = Path::new(source_path)
        .parent()
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().to_string())
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("skills"))
        .or_else(|| {
            Path::new(source_path)
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
        })
        .unwrap_or_default();

    if name.is_empty() {
        name = fallback_name.clone();
    }
    if skill_id.is_empty() {
        skill_id = slugify_id(if !name.is_empty() { &name } else { &fallback_name });
    }
    if name.is_empty() || skill_id.is_empty() {
        return None;
    }

    let body = lines[body_start..].join("\n").trim().to_string();
    if body.is_empty() {
        return None;
    }
    let body = truncate_utf8(&body, MAX_SKILL_BODY_BYTES);

    Some(AgentSkillMeta {
        skill_id,
        name,
        version,
        description,
        triggers,
        required_tools,
        source_path: source_path.to_string(),
        body,
    })
}

fn parse_yaml_string_list(val: &str, lines: &[&str], current: usize, end: usize) -> (Vec<String>, usize) {
    let mut out = Vec::new();
    let trimmed = val.trim();
    if trimmed.starts_with('[') && trimmed.ends_with(']') {
        if let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(trimmed) {
            for v in arr {
                if let Some(s) = v.as_str() {
                    if !s.trim().is_empty() {
                        out.push(s.trim().to_string());
                    }
                }
            }
            return (out, current + 1);
        }
        for part in trimmed[1..trimmed.len() - 1].split(',') {
            let clean = part.trim().trim_matches('"').trim_matches('\'').trim();
            if !clean.is_empty() {
                out.push(clean.to_string());
            }
        }
        return (out, current + 1);
    }
    if !trimmed.is_empty() {
        out.push(trimmed.trim_matches('"').trim_matches('\'').to_string());
        return (out, current + 1);
    }
    let mut j = current + 1;
    while j < end {
        let item = lines[j].trim();
        if let Some(rest) = item.strip_prefix("- ") {
            let clean = rest.trim().trim_matches('"').trim_matches('\'').trim();
            if !clean.is_empty() {
                out.push(clean.to_string());
            }
            j += 1;
        } else if item.is_empty() {
            j += 1;
        } else {
            break;
        }
    }
    (out, j)
}

fn slugify_id(s: &str) -> String {
    let mut out = String::new();
    let mut prev_sep = false;
    for ch in s.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_sep = false;
        } else if !prev_sep && !out.is_empty() {
            out.push('_');
            prev_sep = true;
        }
    }
    out.trim_matches('_').to_string()
}

fn truncate_utf8(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let footer = "\n…(skill body truncated)";
    let mut end = max_bytes.saturating_sub(footer.len()).min(s.len());
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{}", &s[..end], footer)
}

/// 워크스페이스 · 설정 · Claude/플러그인 경로에서 사용 가능한 Skill 라이브러리 전체 탐색.
pub fn discover_available_skills(cwd: &Path, settings: Option<&Settings>) -> Vec<AgentSkillMeta> {
    let idx = crate::tools::build_active_skill_index(cwd, settings);
    let mut out = Vec::new();
    let mut seen_paths = HashSet::new();

    // 1. 워크스페이스 `skills/` 직하위도 탐색.
    let mut extra_files: Vec<PathBuf> = Vec::new();
    for base in [
        cwd.join("skills"),
        cwd.join(".connect-code").join("skills"),
        cwd.join(".claude").join("skills"),
    ] {
        collect_skill_md_files(&base, &mut extra_files, 0);
    }

    // 번들 스킬은 이 PC 의 추출 경로 대신 이식 가능한 `bundled:<skill>/SKILL.md` 로 노출한다 —
    // 에이전트 바인딩(agents_config.json)을 다른 PC 로 옮겨도 같은 스킬을 가리킨다.
    let bundled_root = crate::bundled_skills::root(settings);
    for rec in idx.list() {
        let p = Path::new(&rec.path);
        let key = p.to_string_lossy().to_lowercase();
        if !seen_paths.insert(key) {
            continue;
        }
        let portable = bundled_root
            .as_deref()
            .and_then(|root| crate::bundled_skills::to_spec_in(root, p));
        if let Ok(raw) = std::fs::read_to_string(p) {
            if let Some(mut meta) = parse_agent_skill_md(&raw, &rec.path) {
                if let Some(spec) = portable.clone() {
                    meta.source_path = spec;
                }
                out.push(meta);
                continue;
            }
        }
        out.push(AgentSkillMeta {
            skill_id: slugify_id(&rec.name),
            name: rec.name.clone(),
            version: "1.0.0".to_string(),
            description: rec.description.clone(),
            triggers: Vec::new(),
            required_tools: Vec::new(),
            source_path: portable.unwrap_or_else(|| rec.path.clone()),
            body: rec.body.clone(),
        });
    }

    for p in extra_files {
        let ps = p.to_string_lossy().to_string();
        if !seen_paths.insert(ps.to_lowercase()) {
            continue;
        }
        if let Ok(raw) = std::fs::read_to_string(&p) {
            if let Some(meta) = parse_agent_skill_md(&raw, &ps) {
                out.push(meta);
            }
        }
    }

    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    out
}

fn collect_skill_md_files(dir: &Path, out: &mut Vec<PathBuf>, depth: usize) {
    if depth > 3 || !dir.is_dir() {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_dir() {
            let skip = matches!(
                p.file_name().and_then(|n| n.to_str()),
                Some("node_modules" | ".git" | "target")
            );
            if !skip {
                collect_skill_md_files(&p, out, depth + 1);
            }
        } else if p.is_file() {
            let fname = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if fname.eq_ignore_ascii_case("SKILL.md")
                || (depth == 0 && fname.to_lowercase().ends_with(".md"))
            {
                out.push(p);
            }
        }
    }
}

/// UI에서 업로드된 로컬 `.md` 스킬 파일을 `.connect-code/skills/<slug>/SKILL.md` 로 안전하게 저장.
pub fn import_skill_markdown(
    cwd: &Path,
    file_name: &str,
    raw_content: &str,
) -> Result<AgentSkillMeta, String> {
    let trimmed = raw_content.trim();
    if trimmed.is_empty() {
        return Err(crate::i18n::tr("스킬 파일 내용이 비어 있습니다.", "The skill file is empty."));
    }
    let parsed = parse_agent_skill_md(trimmed, file_name)
        .ok_or_else(|| crate::i18n::tr("유효한 SKILL.md 형식이 아닙니다 (이름과 본문이 필요합니다).", "Not a valid SKILL.md (a name and a body are required)."))?;
    let slug = if !parsed.skill_id.is_empty() {
        parsed.skill_id.clone()
    } else {
        slugify_id(&parsed.name)
    };
    if slug.is_empty() {
        return Err(crate::i18n::tr("스킬 ID를 생성할 수 없습니다.", "Could not derive a skill id."));
    }
    let dest_dir = cwd.join(".connect-code").join("skills").join(&slug);
    std::fs::create_dir_all(&dest_dir)
        .map_err(|e| crate::i18n::tr(&format!("스킬 폴더 생성 실패: {e}"), &format!("Failed to create skill folder: {e}")))?;
    let dest_file = dest_dir.join("SKILL.md");
    std::fs::write(&dest_file, raw_content)
        .map_err(|e| crate::i18n::tr(&format!("스킬 파일 저장 실패: {e}"), &format!("Failed to save skill file: {e}")))?;
    let rel_path = format!("./.connect-code/skills/{slug}/SKILL.md");
    let mut final_meta = parsed;
    final_meta.source_path = rel_path;
    Ok(final_meta)
}

/// 1단계 로딩(라우팅 단계): `AUTO` 모드 하위 에이전트들의 요약 메타데이터(`name`, `description`, `triggers`)만
/// 메인 에이전트의 도구(`call_sub_agent`) 스키마로 조립한다.
/// - Skill 본문(Instructions)은 절대 포함하지 않는다(토큰 절약).
/// - `DISABLED` 서브 에이전트는 완전히 제외한다(토큰 0).
pub fn build_auto_routing_tool_def(cfg: &AgentsConfig, cwd: &Path) -> Option<Value> {
    if !cfg.enabled {
        return None;
    }
    let auto_subs: Vec<&SubAgentConfig> = cfg
        .sub_agents
        .iter()
        .filter(|s| s.execution_mode == ExecutionMode::Auto)
        .collect();
    if auto_subs.is_empty() {
        return None;
    }

    let mut catalog_lines = Vec::new();
    let mut id_enum = Vec::new();
    for sub in &auto_subs {
        id_enum.push(json!(sub.id));
        let skill_summaries: Vec<String> = sub
            .skills
            .iter()
            .filter(|sk| sk.enabled)
            .filter_map(|sk| load_bound_skill_meta(sk, cwd))
            .map(|m| {
                if m.triggers.is_empty() {
                    format!("{} ({})", m.name, m.description)
                } else {
                    format!("{} [triggers: {}] ({})", m.name, m.triggers.join(", "), m.description)
                }
            })
            .collect();
        let skills_part = if skill_summaries.is_empty() {
            String::new()
        } else {
            format!(" | Skills: {}", skill_summaries.join("; "))
        };
        catalog_lines.push(format!(
            "- {} ({}): {}{}",
            sub.id, sub.name, sub.description, skills_part
        ));
    }

    Some(json!({
        "type": "function",
        "function": {
            "name": "call_sub_agent",
            "description": format!(
                "Delegate a task to a specialised sub-agent (AUTO mode). Call only when needed.\nAvailable sub-agents:\n{}",
                catalog_lines.join("\n")
            ),
            "parameters": {
                "type": "object",
                "properties": {
                    "agent_id": {
                        "type": "string",
                        "enum": id_enum,
                        "description": "ID of the sub-agent to call"
                    },
                    "objective": {
                        "type": "string",
                        "description": "Concrete task instruction for the sub-agent"
                    },
                    "context_summary": {
                        "type": "string",
                        "description": "Condensed background and relevant code excerpts (context isolation)"
                    },
                    "expected_output_format": {
                        "type": "string",
                        "enum": ["markdown", "json", "text"],
                        "description": "Expected output format (default: markdown)"
                    }
                },
                "required": ["agent_id", "objective"]
            }
        }
    }))
}

/// 2단계 로딩(실행 단계): 호출된 하위 에이전트에 바인딩된 활성 Skill 본문(`priority` 순)과 `required_tools` 를 주입.
pub fn build_sub_agent_system_prompt(sub: &SubAgentConfig, cwd: &Path) -> (String, Vec<String>) {
    let mut parts: Vec<String> = Vec::new();
    if !sub.system_prompt.trim().is_empty() {
        parts.push(sub.system_prompt.trim().to_string());
    } else {
        parts.push(format!(
            "You are the specialised sub-agent '{}'. Focus on the Task Payload from the main orchestrator and return a concise, accurate result.",
            sub.name
        ));
    }

    let mut bindings: Vec<&SkillBinding> = sub.skills.iter().filter(|s| s.enabled).collect();
    bindings.sort_by_key(|s| s.priority);

    let mut required_tools: Vec<String> = Vec::new();
    let mut seen_tools: HashSet<String> = HashSet::new();

    for binding in bindings {
        if let Some(meta) = load_bound_skill_meta(binding, cwd) {
            parts.push(format!(
                "## Skill: {} (v{}, priority {})\n{}",
                meta.name, meta.version, binding.priority, meta.body
            ));
            for tool in meta.required_tools {
                if seen_tools.insert(tool.to_lowercase()) {
                    required_tools.push(tool);
                }
            }
        }
    }

    (parts.join("\n\n"), required_tools)
}

fn load_bound_skill_meta(binding: &SkillBinding, cwd: &Path) -> Option<AgentSkillMeta> {
    let raw_p = binding.source_path.trim();
    if raw_p.is_empty() {
        return None;
    }
    if let Some(real) = crate::bundled_skills::resolve_spec(raw_p, None) {
        let raw = std::fs::read_to_string(&real).ok()?;
        return parse_agent_skill_md(&raw, &real.to_string_lossy());
    }
    let candidate = PathBuf::from(raw_p);
    let resolved = if candidate.is_absolute() {
        candidate
    } else {
        cwd.join(&candidate)
    };
    let raw = std::fs::read_to_string(&resolved).ok()?;
    parse_agent_skill_md(&raw, &resolved.to_string_lossy())
}

// ================================================================ VRAM 호스트 충돌 감지 & 순차 큐

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VramConflict {
    pub host_key: String,
    pub agents: Vec<Value>,
    pub message: String,
}

/// `base_url` 에서 `host:port` 키를 정규화 추출 (`localhost` ↔ `127.0.0.1` 통일).
pub fn normalize_host_key(base_url: &str) -> String {
    let trimmed = base_url.trim().to_lowercase();
    let without_scheme = trimmed
        .strip_prefix("http://")
        .or_else(|| trimmed.strip_prefix("https://"))
        .or_else(|| trimmed.strip_prefix("stub://"))
        .unwrap_or(&trimmed);
    let host_port = without_scheme.split('/').next().unwrap_or("");
    let host_port = host_port.replacen("localhost", "127.0.0.1", 1);
    host_port.to_string()
}

/// 동일한 호스트(`base_url`)에 서로 다른 `model_id` 를 지정한 활성 에이전트 조합을 탐지한다.
pub fn detect_vram_conflicts(cfg: &AgentsConfig) -> Vec<VramConflict> {
    let mut by_host: HashMap<String, Vec<(String, String, String)>> = HashMap::new();
    let main_hk = normalize_host_key(&cfg.main_agent.server.base_url);
    if !main_hk.is_empty() && !cfg.main_agent.server.model_id.trim().is_empty() {
        by_host.entry(main_hk).or_default().push((
            cfg.main_agent.id.clone(),
            cfg.main_agent.name.clone(),
            cfg.main_agent.server.model_id.trim().to_string(),
        ));
    }
    for sub in &cfg.sub_agents {
        if sub.execution_mode == ExecutionMode::Disabled {
            continue;
        }
        let hk = normalize_host_key(&sub.server.base_url);
        if hk.is_empty() || sub.server.model_id.trim().is_empty() {
            continue;
        }
        by_host.entry(hk).or_default().push((
            sub.id.clone(),
            sub.name.clone(),
            sub.server.model_id.trim().to_string(),
        ));
    }

    let mut conflicts = Vec::new();
    let mut keys: Vec<String> = by_host.keys().cloned().collect();
    keys.sort();
    for hk in keys {
        let entries = &by_host[&hk];
        let distinct_models: HashSet<String> = entries
            .iter()
            .map(|(_, _, m)| m.to_lowercase())
            .collect();
        if distinct_models.len() > 1 {
            let agents_json: Vec<Value> = entries
                .iter()
                .map(|(id, name, model)| json!({ "id": id, "name": name, "modelId": model }))
                .collect();
            let models_list: Vec<String> = distinct_models.into_iter().collect();
            conflicts.push(VramConflict {
                host_key: hk.clone(),
                agents: agents_json,
                message: crate::i18n::tr(
                    &format!("동일 호스트({hk})에 서로 다른 모델({})이 배치되어 GPU VRAM 스와핑이 발생할 수 있습니다. 순차 실행 큐가 적용됩니다.", models_list.join(", ")),
                    &format!("Different models ({}) share host {hk}; GPU VRAM swapping may occur. A sequential queue is applied.", models_list.join(", ")),
                ),
            });
        }
    }
    conflicts
}

/// 동일 호스트 상이 모델 동시 호출 시 순차 실행을 보장하는 호스트별 비동기 락 테이블.
#[derive(Clone, Default)]
pub struct HostExecutionScheduler {
    locks: Arc<tokio::sync::Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>>,
    contested_hosts: Arc<HashSet<String>>,
    serialize_enabled: bool,
}

impl HostExecutionScheduler {
    pub fn from_config(cfg: &AgentsConfig) -> Self {
        let contested: HashSet<String> = detect_vram_conflicts(cfg)
            .into_iter()
            .map(|c| c.host_key)
            .collect();
        HostExecutionScheduler {
            locks: Arc::new(tokio::sync::Mutex::new(HashMap::new())),
            contested_hosts: Arc::new(contested),
            serialize_enabled: cfg.routing_policy.serialize_same_host_different_models,
        }
    }

    pub async fn acquire_if_contested(
        &self,
        base_url: &str,
    ) -> Option<tokio::sync::OwnedMutexGuard<()>> {
        if !self.serialize_enabled {
            return None;
        }
        let hk = normalize_host_key(base_url);
        if !self.contested_hosts.contains(&hk) {
            return None;
        }
        let host_lock = {
            let mut map = self.locks.lock().await;
            map.entry(hk)
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
                .clone()
        };
        Some(host_lock.lock_owned().await)
    }
}

// ================================================================ 헬스체크 & 모델 목록 조회

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionTestResult {
    pub ok: bool,
    pub status: String, // "ok" | "auth_error" | "model_not_found" | "unreachable"
    pub latency_ms: u64,
    pub models: Vec<String>,
    pub model_found: Option<bool>,
    pub message: String,
}

/// 에이전트 서버 헬스체크 (`/v1/models` 또는 Ollama `/api/tags`, `stub://` 지원).
pub async fn test_server_connection(server: &AgentServerConfig, cwd: &Path) -> ConnectionTestResult {
    let started = Instant::now();
    let base = server.base_url.trim().trim_end_matches('/');
    if base.starts_with("stub://") {
        let model = if server.model_id.trim().is_empty() {
            "stub-model".to_string()
        } else {
            server.model_id.clone()
        };
        return ConnectionTestResult {
            ok: true,
            status: "ok".to_string(),
            latency_ms: started.elapsed().as_millis() as u64,
            models: vec![model],
            model_found: Some(true),
            message: "Stub server ready".to_string(),
        };
    }

    let timeout_sec = server.timeout_sec.clamp(3, 30);
    let client = match reqwest::Client::builder()
        .timeout(Duration::from_secs(timeout_sec))
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            return ConnectionTestResult {
                ok: false,
                status: "unreachable".to_string(),
                latency_ms: started.elapsed().as_millis() as u64,
                models: Vec::new(),
                model_found: None,
                message: crate::i18n::tr(&format!("HTTP 클라이언트 생성 실패: {e}"), &format!("Failed to build HTTP client: {e}")),
            }
        }
    };

    let api_key = resolve_api_key(&server.api_key_ref, cwd);
    let (probe_url, is_ollama) = match server.provider_type.as_str() {
        "ollama_native" => {
            let root = base.strip_suffix("/v1").unwrap_or(base);
            (format!("{root}/api/tags"), true)
        }
        "anthropic" => (format!("{base}/models"), false),
        "gemini" => {
            if let Some(ref key) = api_key {
                (format!("{base}/models?key={key}"), false)
            } else {
                (format!("{base}/models"), false)
            }
        }
        _ => (format!("{base}/models"), false),
    };

    let mut req = client.get(&probe_url);
    if let Some(ref key) = api_key {
        if server.provider_type == "anthropic" {
            req = req
                .header("x-api-key", key)
                .header("anthropic-version", "2023-06-01");
        } else if server.provider_type != "gemini" {
            req = req.header("Authorization", format!("Bearer {key}"));
        }
    }

    match req.send().await {
        Ok(resp) => {
            let latency_ms = started.elapsed().as_millis() as u64;
            let code = resp.status();
            if code.as_u16() == 401 || code.as_u16() == 403 {
                return ConnectionTestResult {
                    ok: false,
                    status: "auth_error".to_string(),
                    latency_ms,
                    models: Vec::new(),
                    model_found: None,
                    message: crate::i18n::tr(&format!("인증 오류 (HTTP {}) — API 키를 확인하세요.", code.as_u16()), &format!("Authentication error (HTTP {}) — check the API key.", code.as_u16())),
                };
            }
            if !code.is_success() {
                return ConnectionTestResult {
                    ok: false,
                    status: "unreachable".to_string(),
                    latency_ms,
                    models: Vec::new(),
                    model_found: None,
                    message: crate::i18n::tr(&format!("서버 응답 오류 (HTTP {})", code.as_u16()), &format!("Server error (HTTP {})", code.as_u16())),
                };
            }
            let models = match resp.json::<Value>().await {
                Ok(v) => extract_models_from_response(&v, is_ollama),
                Err(_) => Vec::new(),
            };
            let target = server.model_id.trim();
            let model_found = if target.is_empty() || models.is_empty() {
                None
            } else {
                Some(models.iter().any(|m| m == target))
            };
            let (status, msg) = if model_found == Some(false) {
                (
                    "model_not_found".to_string(),
                    crate::i18n::tr(
                        &format!("서버 연결됨({latency_ms}ms), 단 모델 '{target}' 미발견 (조회 {}종)", models.len()),
                        &format!("Connected ({latency_ms}ms) but model '{target}' was not found ({} listed)", models.len()),
                    ),
                )
            } else {
                (
                    "ok".to_string(),
                    crate::i18n::tr(
                        &format!("정상 연결 ({latency_ms}ms · 모델 {}종)", models.len()),
                        &format!("Connected ({latency_ms}ms · {} models)", models.len()),
                    ),
                )
            };
            ConnectionTestResult {
                ok: status == "ok",
                status,
                latency_ms,
                models,
                model_found,
                message: msg,
            }
        }
        Err(e) => ConnectionTestResult {
            ok: false,
            status: "unreachable".to_string(),
            latency_ms: started.elapsed().as_millis() as u64,
            models: Vec::new(),
            model_found: None,
            message: crate::i18n::tr(&format!("연결 불가: {e}"), &format!("Unreachable: {e}")),
        },
    }
}

fn extract_models_from_response(v: &Value, is_ollama: bool) -> Vec<String> {
    let mut out = Vec::new();
    if is_ollama {
        if let Some(arr) = v.get("models").and_then(|m| m.as_array()) {
            for item in arr {
                if let Some(id) = item
                    .get("name")
                    .or_else(|| item.get("model"))
                    .and_then(|s| s.as_str())
                {
                    out.push(id.to_string());
                }
            }
            return out;
        }
    }
    if let Some(arr) = v.get("data").and_then(|d| d.as_array()) {
        for item in arr {
            if let Some(id) = item.get("id").and_then(|s| s.as_str()) {
                out.push(id.to_string());
            }
        }
    } else if let Some(arr) = v.get("models").and_then(|d| d.as_array()) {
        for item in arr {
            if let Some(id) = item
                .get("name")
                .or_else(|| item.get("id"))
                .and_then(|s| s.as_str())
            {
                let clean = id.strip_prefix("models/").unwrap_or(id);
                out.push(clean.to_string());
            }
        }
    }
    out
}

// ================================================================ 서브 에이전트 실행 (컨텍스트 격리 + 병렬 + 폴백)

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct TaskPayload {
    pub task_id: String,
    pub stage: String,
    pub objective: String,
    pub context_summary: String,
    pub expected_output_format: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_draft: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubAgentResult {
    pub agent_id: String,
    pub name: String,
    pub stage: String,
    pub ok: bool,
    pub output: String,
    pub latency_ms: u64,
    pub model_id: String,
    pub error: Option<String>,
    pub fallback_used: bool,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentStatusUpdate {
    pub agent_id: String,
    pub name: String,
    pub stage: String,
    pub status: String, // "idle" | "running" | "done" | "error" | "fallback" | "disabled"
    pub latency_ms: Option<u64>,
    pub message: String,
}

/// 단일 하위 에이전트를 독립 서버·격리 컨텍스트·2단계 Skill 본문 주입으로 실행한다.
pub async fn invoke_sub_agent(
    sub: &SubAgentConfig,
    payload: &TaskPayload,
    cfg: &AgentsConfig,
    cwd: &Path,
    scheduler: &HostExecutionScheduler,
) -> SubAgentResult {
    let started = Instant::now();
    if sub.execution_mode == ExecutionMode::Disabled {
        return SubAgentResult {
            agent_id: sub.id.clone(),
            name: sub.name.clone(),
            stage: payload.stage.clone(),
            ok: false,
            output: String::new(),
            latency_ms: 0,
            model_id: sub.server.model_id.clone(),
            error: Some("Agent is DISABLED".to_string()),
            fallback_used: false,
        };
    }

    // 동일 호스트 VRAM 충돌 방지를 위한 순차 실행 락 획득(해당 호스트가 충돌 대상일 때만).
    let _host_guard = scheduler.acquire_if_contested(&sub.server.base_url).await;

    let (system_prompt, _required_tools) = build_sub_agent_system_prompt(sub, cwd);
    let user_payload = serde_json::to_string_pretty(payload).unwrap_or_else(|_| payload.objective.clone());

    let timeout_sec = if sub.server.timeout_sec > 0 {
        sub.server.timeout_sec
    } else {
        cfg.routing_policy.sub_agent_timeout_sec
    }
    .clamp(5, 600);

    let max_attempts = sub.max_retries.saturating_add(1).clamp(1, 4);
    let mut last_err = String::new();

    for attempt in 0..max_attempts {
        match call_agent_server_once(&sub.server, &system_prompt, &user_payload, timeout_sec, cwd).await {
            Ok(text) => {
                return SubAgentResult {
                    agent_id: sub.id.clone(),
                    name: sub.name.clone(),
                    stage: payload.stage.clone(),
                    ok: true,
                    output: text,
                    latency_ms: started.elapsed().as_millis() as u64,
                    model_id: sub.server.model_id.clone(),
                    error: None,
                    fallback_used: false,
                };
            }
            Err(e) => {
                last_err = e;
                if attempt + 1 < max_attempts {
                    tokio::time::sleep(Duration::from_millis(250 * (attempt as u64 + 1))).await;
                }
            }
        }
    }

    SubAgentResult {
        agent_id: sub.id.clone(),
        name: sub.name.clone(),
        stage: payload.stage.clone(),
        ok: false,
        output: String::new(),
        latency_ms: started.elapsed().as_millis() as u64,
        model_id: sub.server.model_id.clone(),
        error: Some(last_err),
        fallback_used: cfg.routing_policy.fallback_to_main_on_sub_error,
    }
}

async fn call_agent_server_once(
    server: &AgentServerConfig,
    system_prompt: &str,
    user_content: &str,
    timeout_sec: u64,
    cwd: &Path,
) -> Result<String, String> {
    let base = server.base_url.trim().trim_end_matches('/');
    // 테스트/하네스용 결정적 스텁 서버 (`stub://<label>`).
    if let Some(stub_name) = base.strip_prefix("stub://") {
        if stub_name.starts_with("fail") {
            return Err(format!("stub simulated failure ({stub_name})"));
        }
        return Ok(format!(
            "[stub:{stub_name}/{}] processed: {}",
            server.model_id,
            user_content.lines().take(3).collect::<Vec<_>>().join(" ")
        ));
    }

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(timeout_sec))
        .build()
        .map_err(|e| format!("HTTP client error: {e}"))?;
    let api_key = resolve_api_key(&server.api_key_ref, cwd);

    match server.provider_type.as_str() {
        "ollama_native" => {
            let root = base.strip_suffix("/v1").unwrap_or(base);
            let url = format!("{root}/api/chat");
            let body = json!({
                "model": server.model_id,
                "stream": false,
                "messages": [
                    { "role": "system", "content": system_prompt },
                    { "role": "user", "content": user_content }
                ],
                "options": {
                    "temperature": server.temperature,
                    "top_p": server.top_p,
                    "num_predict": server.max_tokens,
                    "num_ctx": server.context_window,
                }
            });
            let mut req = client.post(&url).json(&body);
            if let Some(key) = api_key {
                req = req.header("Authorization", format!("Bearer {key}"));
            }
            let resp = req.send().await.map_err(|e| crate::i18n::tr(&format!("Ollama 요청 실패: {e}"), &format!("Ollama request failed: {e}")))?;
            if !resp.status().is_success() {
                let code = resp.status();
                let txt = resp.text().await.unwrap_or_default();
                return Err(format!("HTTP {code}: {}", truncate_utf8(&txt, 300)));
            }
            let val: Value = resp.json().await.map_err(|e| crate::i18n::tr(&format!("JSON 파싱 실패: {e}"), &format!("Failed to parse JSON: {e}")))?;
            Ok(val["message"]["content"].as_str().unwrap_or("").to_string())
        }
        "anthropic" => {
            let url = format!("{base}/messages");
            let body = json!({
                "model": server.model_id,
                "max_tokens": server.max_tokens.max(256),
                "temperature": server.temperature,
                "system": system_prompt,
                "messages": [
                    { "role": "user", "content": user_content }
                ]
            });
            let mut req = client
                .post(&url)
                .header("anthropic-version", "2023-06-01")
                .json(&body);
            if let Some(key) = api_key {
                req = req.header("x-api-key", key);
            }
            let resp = req.send().await.map_err(|e| crate::i18n::tr(&format!("Anthropic 요청 실패: {e}"), &format!("Anthropic request failed: {e}")))?;
            if !resp.status().is_success() {
                let code = resp.status();
                let txt = resp.text().await.unwrap_or_default();
                return Err(format!("HTTP {code}: {}", truncate_utf8(&txt, 300)));
            }
            let val: Value = resp.json().await.map_err(|e| crate::i18n::tr(&format!("JSON 파싱 실패: {e}"), &format!("Failed to parse JSON: {e}")))?;
            let text = val["content"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(|b| b.get("text").and_then(|t| t.as_str()))
                        .collect::<Vec<_>>()
                        .join("")
                })
                .unwrap_or_default();
            Ok(text)
        }
        "gemini" => {
            let url = if let Some(ref key) = api_key {
                format!("{base}/models/{}:generateContent?key={key}", server.model_id)
            } else {
                format!("{base}/models/{}:generateContent", server.model_id)
            };
            let body = json!({
                "systemInstruction": { "parts": [{ "text": system_prompt }] },
                "contents": [{ "role": "user", "parts": [{ "text": user_content }] }],
                "generationConfig": {
                    "temperature": server.temperature,
                    "topP": server.top_p,
                    "maxOutputTokens": server.max_tokens,
                }
            });
            let resp = client
                .post(&url)
                .json(&body)
                .send()
                .await
                .map_err(|e| crate::i18n::tr(&format!("Gemini 요청 실패: {e}"), &format!("Gemini request failed: {e}")))?;
            if !resp.status().is_success() {
                let code = resp.status();
                let txt = resp.text().await.unwrap_or_default();
                return Err(format!("HTTP {code}: {}", truncate_utf8(&txt, 300)));
            }
            let val: Value = resp.json().await.map_err(|e| crate::i18n::tr(&format!("JSON 파싱 실패: {e}"), &format!("Failed to parse JSON: {e}")))?;
            let text = val["candidates"][0]["content"]["parts"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(|p| p.get("text").and_then(|t| t.as_str()))
                        .collect::<Vec<_>>()
                        .join("")
                })
                .unwrap_or_default();
            Ok(text)
        }
        _ => {
            // openai_compatible (`/v1/chat/completions`)
            let url = format!("{base}/chat/completions");
            let body = json!({
                "model": server.model_id,
                "stream": false,
                "temperature": server.temperature,
                "top_p": server.top_p,
                "max_tokens": server.max_tokens,
                "messages": [
                    { "role": "system", "content": system_prompt },
                    { "role": "user", "content": user_content }
                ]
            });
            let mut req = client.post(&url).json(&body);
            if let Some(key) = api_key {
                req = req.header("Authorization", format!("Bearer {key}"));
            }
            let resp = req
                .send()
                .await
                .map_err(|e| crate::i18n::tr(&format!("OpenAI-compatible 요청 실패: {e}"), &format!("OpenAI-compatible request failed: {e}")))?;
            if !resp.status().is_success() {
                let code = resp.status();
                let txt = resp.text().await.unwrap_or_default();
                return Err(format!("HTTP {code}: {}", truncate_utf8(&txt, 300)));
            }
            let val: Value = resp.json().await.map_err(|e| crate::i18n::tr(&format!("JSON 파싱 실패: {e}"), &format!("Failed to parse JSON: {e}")))?;
            let text = val["choices"][0]["message"]["content"]
                .as_str()
                .unwrap_or("")
                .to_string();
            Ok(text)
        }
    }
}

/// 폴백이 꺼진(`fallback_to_main_on_sub_error=false`) 필수 서브 에이전트가 실패했는지 확인한다.
/// 실패했다면 요청 중단 사유(사용자 언어)를 돌려준다. `fallback_used` 가 true 면 메인이 이어받으므로 None.
pub fn required_failure(results: &[SubAgentResult]) -> Option<String> {
    results.iter().find(|r| !r.ok && !r.fallback_used).map(|r| {
        let why = r.error.clone().unwrap_or_else(|| crate::i18n::tr("오류", "Error"));
        crate::i18n::tr(
            &format!("필수 하위 에이전트 '{}' 가 실패하여 요청을 중단했습니다: {why}", r.name),
            &format!("Required sub-agent '{}' failed; request aborted: {why}", r.name),
        )
    })
}

/// 지정 단계(`PRE_PROCESS` | `PARALLEL` | `POST_PROCESS`)에 해당하는 `ALWAYS_ON` 하위 에이전트들을
/// `max_parallel_sub_agents` 세마포어 + 호스트 VRAM 큐로 비동기 병렬 실행한다.
pub async fn run_stage_sub_agents<F>(
    stage: ExecutionStage,
    cfg: &AgentsConfig,
    objective: &str,
    context_summary: &str,
    parent_draft: Option<String>,
    cwd: &Path,
    scheduler: &HostExecutionScheduler,
    mut on_status: F,
) -> Vec<SubAgentResult>
where
    F: FnMut(AgentStatusUpdate),
{
    if !cfg.enabled {
        return Vec::new();
    }
    let targets: Vec<SubAgentConfig> = cfg
        .sub_agents
        .iter()
        .filter(|s| s.execution_mode == ExecutionMode::AlwaysOn && s.execution_stage == stage)
        .cloned()
        .collect();
    if targets.is_empty() {
        return Vec::new();
    }

    for sub in &targets {
        on_status(AgentStatusUpdate {
            agent_id: sub.id.clone(),
            name: sub.name.clone(),
            stage: stage.as_str().to_string(),
            status: "running".to_string(),
            latency_ms: None,
            message: crate::i18n::tr(&format!("{} 단계 실행 중 ({})", stage.as_str(), sub.server.model_id), &format!("Running {} stage ({})", stage.as_str(), sub.server.model_id)),
        });
    }

    let sem = Arc::new(tokio::sync::Semaphore::new(
        cfg.routing_policy.max_parallel_sub_agents.clamp(1, 16),
    ));
    let mut join_set = tokio::task::JoinSet::new();
    let cfg_arc = Arc::new(cfg.clone());
    let cwd_buf = cwd.to_path_buf();

    for (idx, sub) in targets.into_iter().enumerate() {
        let sem_c = sem.clone();
        let cfg_c = cfg_arc.clone();
        let cwd_c = cwd_buf.clone();
        let sched_c = scheduler.clone();
        let payload = TaskPayload {
            task_id: format!("{}_{}", stage.as_str().to_lowercase(), idx + 1),
            stage: stage.as_str().to_string(),
            objective: objective.to_string(),
            context_summary: context_summary.to_string(),
            expected_output_format: "markdown".to_string(),
            parent_draft: parent_draft.clone(),
        };
        join_set.spawn(async move {
            let _permit = sem_c.acquire_owned().await.ok();
            invoke_sub_agent(&sub, &payload, &cfg_c, &cwd_c, &sched_c).await
        });
    }

    let mut results = Vec::new();
    while let Some(res) = join_set.join_next().await {
        if let Ok(r) = res {
            let status = if r.ok {
                "done".to_string()
            } else if r.fallback_used {
                "fallback".to_string()
            } else {
                "error".to_string()
            };
            let msg = if r.ok {
                crate::i18n::tr(&format!("완료 ({}ms)", r.latency_ms), &format!("Done ({}ms)", r.latency_ms))
            } else {
                r.error.clone().unwrap_or_else(|| crate::i18n::tr("오류", "Error"))
            };
            on_status(AgentStatusUpdate {
                agent_id: r.agent_id.clone(),
                name: r.name.clone(),
                stage: r.stage.clone(),
                status,
                latency_ms: Some(r.latency_ms),
                message: msg,
            });
            results.push(r);
        }
    }
    results
}

/// `/agent-manager [status|list|validate|vram]` 슬래시 명령 핸들러.
pub fn slash_agent_manager(cwd: &Path, raw_args: &str) -> Value {
    let sub = raw_args.split_whitespace().next().unwrap_or("status");
    let cfg = load_agents_config(cwd, None);
    let conflicts = detect_vram_conflicts(&cfg);
    match sub {
        "status" | "list" => {
            let always_n = cfg.sub_agents.iter().filter(|s| s.execution_mode == ExecutionMode::AlwaysOn).count();
            let auto_n = cfg.sub_agents.iter().filter(|s| s.execution_mode == ExecutionMode::Auto).count();
            let off_n = cfg.sub_agents.iter().filter(|s| s.execution_mode == ExecutionMode::Disabled).count();
            let mut lines = vec![format!(
                "Agent Management Mode (enabled={}) — Main: {} ({}) | Sub-Agents: {} (ALWAYS_ON:{always_n}, AUTO:{auto_n}, DISABLED:{off_n})",
                cfg.enabled, cfg.main_agent.name, cfg.main_agent.server.model_id, cfg.sub_agents.len()
            )];
            for s in &cfg.sub_agents {
                lines.push(format!(
                    "- {} ({}) [{:?}/{:?}] server={} model={} skills={}",
                    s.id, s.name, s.execution_mode, s.execution_stage, s.server.base_url, s.server.model_id, s.skills.len()
                ));
            }
            if !conflicts.is_empty() {
                lines.push("\n[VRAM Conflicts]".to_string());
                for c in &conflicts {
                    lines.push(format!("- {}", c.message));
                }
            }
            json!({
                "ok": true,
                "kind": "text",
                "config": export_safe_config(&cfg),
                "vramConflicts": conflicts,
                "text": lines.join("\n"),
            })
        }
        "validate" => match validate_agents_config(&cfg) {
            Ok(()) => json!({
                "ok": true,
                "kind": "text",
                "vramConflicts": conflicts,
                "text": crate::i18n::tr(&format!("agents_config.json 유효성 검증 통과 (VRAM 경고 {}건).", conflicts.len()), &format!("agents_config.json is valid ({} VRAM warning(s)).", conflicts.len())),
            }),
            Err(errs) => json!({
                "ok": false,
                "kind": "error",
                "errors": errs,
                "message": crate::i18n::tr(&format!("유효성 오류: {}", errs.join(" | ")), &format!("Validation errors: {}", errs.join(" | "))),
            }),
        },
        "vram" => json!({
            "ok": true,
            "kind": "text",
            "vramConflicts": conflicts,
            "text": if conflicts.is_empty() {
                crate::i18n::tr("동일 로컬 호스트 모델 충돌이 없습니다.", "No same-host model conflicts.")
            } else {
                conflicts.iter().map(|c| c.message.clone()).collect::<Vec<_>>().join("\n")
            },
        }),
        other => json!({
            "ok": false,
            "kind": "error",
            "message": format!("Unknown /agent-manager subcommand '{other}'. Use: status | list | validate | vram."),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_ws(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("connect-am-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn skill_frontmatter_parses_triggers_and_required_tools() {
        let raw = r#"---
skill_id: "python_quant_debugger"
name: "Python 코드 및 데이터 디버거"
version: "1.0.0"
description: "트레이스백 분석 및 패치 생성"
triggers:
  - "에러 로그 분석"
  - "코드 수정"
  - "리팩토링"
required_tools:
  - "file_read"
  - "code_lint"
---

# 실행 지침
1. 스택 트레이스를 먼저 특정한다."#;
        let meta = parse_agent_skill_md(raw, "./skills/python_quant_debugger/SKILL.md").unwrap();
        assert_eq!(meta.skill_id, "python_quant_debugger");
        assert_eq!(meta.name, "Python 코드 및 데이터 디버거");
        assert_eq!(meta.triggers, vec!["에러 로그 분석", "코드 수정", "리팩토링"]);
        assert_eq!(meta.required_tools, vec!["file_read", "code_lint"]);
        assert!(meta.body.contains("스택 트레이스"));
    }

    #[test]
    fn progressive_disclosure_omits_body_in_stage1_and_excludes_disabled() {
        let ws = temp_ws("prog");
        let skill_dir = ws.join("skills").join("dbg");
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(
            skill_dir.join("SKILL.md"),
            "---\nskill_id: dbg\nname: Debugger\ndescription: Finds bugs\ntriggers:\n  - stacktrace\nrequired_tools:\n  - read_file\n---\nSECRET_STAGE2_BODY_ONLY",
        )
        .unwrap();

        let mut cfg = AgentsConfig::default();
        cfg.enabled = true;
        cfg.sub_agents = vec![
            SubAgentConfig {
                id: "sub_auto".into(),
                name: "Auto Debugger".into(),
                execution_mode: ExecutionMode::Auto,
                execution_stage: ExecutionStage::OnDemand,
                description: "Debugs code".into(),
                skills: vec![SkillBinding {
                    skill_id: "dbg".into(),
                    source_path: "./skills/dbg/SKILL.md".into(),
                    enabled: true,
                    priority: 1,
                }],
                ..Default::default()
            },
            SubAgentConfig {
                id: "sub_off".into(),
                name: "Disabled Translator".into(),
                execution_mode: ExecutionMode::Disabled,
                execution_stage: ExecutionStage::OnDemand,
                description: "SHOULD_NEVER_APPEAR".into(),
                ..Default::default()
            },
        ];

        // 1단계: AUTO 메타데이터/트리거만 포함, 본문 미포함, DISABLED 완전 제외.
        let tool_def = build_auto_routing_tool_def(&cfg, &ws).unwrap();
        let desc = tool_def["function"]["description"].as_str().unwrap();
        assert!(desc.contains("sub_auto"));
        assert!(desc.contains("stacktrace"));
        assert!(!desc.contains("SECRET_STAGE2_BODY_ONLY"));
        assert!(!desc.contains("sub_off"));
        assert!(!desc.contains("SHOULD_NEVER_APPEAR"));

        // 2단계: 실행 시에만 Skill 본문 + required_tools 주입.
        let (sys_prompt, req_tools) = build_sub_agent_system_prompt(&cfg.sub_agents[0], &ws);
        assert!(sys_prompt.contains("SECRET_STAGE2_BODY_ONLY"));
        assert_eq!(req_tools, vec!["read_file"]);

        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn vram_conflict_detects_same_host_different_models_and_ignores_disabled() {
        let mut cfg = AgentsConfig::default();
        cfg.enabled = true;
        cfg.main_agent.server.base_url = "http://localhost:11434/v1".into();
        cfg.main_agent.server.model_id = "qwen-32b".into();
        cfg.sub_agents = vec![
            SubAgentConfig {
                id: "sub_1".into(),
                name: "Coder".into(),
                execution_mode: ExecutionMode::AlwaysOn,
                execution_stage: ExecutionStage::Parallel,
                server: AgentServerConfig {
                    base_url: "http://127.0.0.1:11434/v1".into(),
                    model_id: "coder-14b".into(),
                    ..Default::default()
                },
                ..Default::default()
            },
            SubAgentConfig {
                id: "sub_off".into(),
                name: "Off".into(),
                execution_mode: ExecutionMode::Disabled,
                server: AgentServerConfig {
                    base_url: "http://127.0.0.1:11434/v1".into(),
                    model_id: "translator-8b".into(),
                    ..Default::default()
                },
                ..Default::default()
            },
        ];

        let conflicts = detect_vram_conflicts(&cfg);
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0].host_key, "127.0.0.1:11434");
        assert_eq!(conflicts[0].agents.len(), 2); // sub_off 제외
    }

    #[test]
    fn save_load_and_secret_keychain_roundtrip() {
        let ws = temp_ws("save");
        let kref = save_agent_secret(&ws, "sub_02", "super-secret-token").unwrap();
        assert_eq!(kref, "keychain:sub_02");
        assert_eq!(resolve_api_key(&kref, &ws).as_deref(), Some("super-secret-token"));

        let mut cfg = AgentsConfig::default();
        cfg.enabled = true;
        cfg.sub_agents.push(SubAgentConfig {
            id: "sub_02".into(),
            name: "Verifier".into(),
            execution_mode: ExecutionMode::AlwaysOn,
            execution_stage: ExecutionStage::PostProcess,
            server: AgentServerConfig {
                base_url: "https://api.example.com/v1".into(),
                api_key_ref: kref,
                model_id: "fast-v1".into(),
                ..Default::default()
            },
            ..Default::default()
        });

        let saved = save_agents_config(&ws, &cfg).unwrap();
        let raw_file = std::fs::read_to_string(&saved).unwrap();
        assert!(!raw_file.contains("super-secret-token"), "평문 키는 JSON에 저장 금지");

        let loaded = load_agents_config(&ws, None);
        assert!(loaded.enabled);
        assert_eq!(loaded.sub_agents.len(), 1);
        assert_eq!(loaded.sub_agents[0].execution_stage, ExecutionStage::PostProcess);

        let _ = std::fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn parallel_stage_and_fallback_on_sub_error() {
        let ws = temp_ws("run");
        let mut cfg = AgentsConfig::default();
        cfg.enabled = true;
        cfg.routing_policy.fallback_to_main_on_sub_error = true;
        cfg.sub_agents = vec![
            SubAgentConfig {
                id: "sub_ok".into(),
                name: "Good Pre".into(),
                execution_mode: ExecutionMode::AlwaysOn,
                execution_stage: ExecutionStage::PreProcess,
                max_retries: 0,
                server: AgentServerConfig {
                    base_url: "stub://ok1".into(),
                    model_id: "m1".into(),
                    ..Default::default()
                },
                ..Default::default()
            },
            SubAgentConfig {
                id: "sub_fail".into(),
                name: "Bad Pre".into(),
                execution_mode: ExecutionMode::AlwaysOn,
                execution_stage: ExecutionStage::PreProcess,
                max_retries: 0,
                server: AgentServerConfig {
                    base_url: "stub://fail_500".into(),
                    model_id: "m2".into(),
                    ..Default::default()
                },
                ..Default::default()
            },
        ];

        let scheduler = HostExecutionScheduler::from_config(&cfg);
        let mut statuses = Vec::new();
        let results = run_stage_sub_agents(
            ExecutionStage::PreProcess,
            &cfg,
            "analyze code",
            "ctx",
            None,
            &ws,
            &scheduler,
            |st| statuses.push(st),
        )
        .await;

        assert_eq!(results.len(), 2);
        let ok_r = results.iter().find(|r| r.agent_id == "sub_ok").unwrap();
        assert!(ok_r.ok);
        let fail_r = results.iter().find(|r| r.agent_id == "sub_fail").unwrap();
        assert!(!fail_r.ok);
        assert!(fail_r.fallback_used);
        assert!(statuses.iter().any(|s| s.agent_id == "sub_fail" && s.status == "fallback"));

        let _ = std::fs::remove_dir_all(&ws);
    }

    // ---- 가짜 HTTP 서버 (연결 테스트 · 직렬화 · 무호출 검증용) ----

    #[derive(Clone, Default)]
    struct FakeLog {
        /// (요청 경로, 시작, 종료)
        hits: Arc<std::sync::Mutex<Vec<(String, Instant, Instant)>>>,
    }

    /// 단일 포트 가짜 서버. `status` 로 응답 코드를, `delay_ms` 로 응답 지연을 정한다.
    async fn fake_server(status: u16, delay_ms: u64) -> (String, FakeLog) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let log = FakeLog::default();
        let log_c = log.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else { break };
                let log = log_c.clone();
                tokio::spawn(async move {
                    let started = Instant::now();
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 4096];
                    loop {
                        let n = sock.read(&mut tmp).await.unwrap_or(0);
                        if n == 0 { break; }
                        buf.extend_from_slice(&tmp[..n]);
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            let head = String::from_utf8_lossy(&buf[..pos]).to_lowercase();
                            let want = head
                                .lines()
                                .find_map(|l| l.strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap_or(0)))
                                .unwrap_or(0);
                            if buf.len() >= pos + 4 + want { break; }
                        }
                    }
                    let req = String::from_utf8_lossy(&buf).to_string();
                    let path = req.split_whitespace().nth(1).unwrap_or("").to_string();
                    tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                    let body = if path.ends_with("/models") {
                        r#"{"data":[{"id":"m-present"}]}"#.to_string()
                    } else {
                        r#"{"choices":[{"message":{"content":"pong"}}]}"#.to_string()
                    };
                    let resp = format!(
                        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                    let _ = sock.shutdown().await;
                    log.hits.lock().unwrap().push((path, started, Instant::now()));
                });
            }
        });
        (format!("http://{addr}/v1"), log)
    }

    fn always_on(id: &str, stage: ExecutionStage, base: &str, model: &str) -> SubAgentConfig {
        SubAgentConfig {
            id: id.into(),
            name: id.into(),
            execution_mode: ExecutionMode::AlwaysOn,
            execution_stage: stage,
            max_retries: 0,
            server: AgentServerConfig {
                base_url: base.into(),
                model_id: model.into(),
                timeout_sec: 10,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn connection_test_classifies_ok_model_not_found_auth_and_unreachable() {
        let ws = temp_ws("conn");
        let (ok_url, _) = fake_server(200, 0).await;
        let mut srv = AgentServerConfig { base_url: ok_url.clone(), model_id: "m-present".into(), ..Default::default() };
        let r = test_server_connection(&srv, &ws).await;
        assert_eq!(r.status, "ok");
        assert_eq!(r.model_found, Some(true));
        srv.model_id = "absent".into();
        assert_eq!(test_server_connection(&srv, &ws).await.status, "model_not_found");

        let (auth_url, _) = fake_server(401, 0).await;
        srv.base_url = auth_url;
        assert_eq!(test_server_connection(&srv, &ws).await.status, "auth_error");

        // 아무도 듣지 않는 포트.
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let dead = format!("http://{}/v1", l.local_addr().unwrap());
        drop(l);
        srv.base_url = dead;
        let r = test_server_connection(&srv, &ws).await;
        assert_eq!(r.status, "unreachable");
        assert!(!r.ok);
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn same_host_different_models_serialize_but_distinct_hosts_run_in_parallel() {
        let ws = temp_ws("vram");
        // 같은 호스트(같은 포트) + 다른 모델 2개 → 직렬.
        let (url, log) = fake_server(200, 150).await;
        let mut cfg = AgentsConfig::default();
        cfg.enabled = true;
        cfg.routing_policy.serialize_same_host_different_models = true;
        cfg.routing_policy.max_parallel_sub_agents = 4;
        cfg.sub_agents = vec![
            always_on("a", ExecutionStage::PreProcess, &url, "model-1"),
            always_on("b", ExecutionStage::PreProcess, &url, "model-2"),
        ];
        let sched = HostExecutionScheduler::from_config(&cfg);
        let rs = run_stage_sub_agents(ExecutionStage::PreProcess, &cfg, "q", "", None, &ws, &sched, |_| {}).await;
        assert!(rs.iter().all(|r| r.ok), "{rs:?}");
        let mut spans: Vec<_> = log.hits.lock().unwrap().iter().filter(|h| h.0.ends_with("/chat/completions")).cloned().collect();
        assert_eq!(spans.len(), 2);
        spans.sort_by_key(|h| h.1);
        assert!(spans[1].1 >= spans[0].2, "같은 호스트의 두 요청 구간이 겹쳤다");

        // 서로 다른 호스트(포트) → 겹쳐서 실행.
        let (u1, l1) = fake_server(200, 200).await;
        let (u2, l2) = fake_server(200, 200).await;
        cfg.sub_agents = vec![
            always_on("a", ExecutionStage::PreProcess, &u1, "model-1"),
            always_on("b", ExecutionStage::PreProcess, &u2, "model-2"),
        ];
        let sched = HostExecutionScheduler::from_config(&cfg);
        let rs = run_stage_sub_agents(ExecutionStage::PreProcess, &cfg, "q", "", None, &ws, &sched, |_| {}).await;
        assert!(rs.iter().all(|r| r.ok));
        let a = l1.hits.lock().unwrap().iter().find(|h| h.0.ends_with("/chat/completions")).cloned().unwrap();
        let b = l2.hits.lock().unwrap().iter().find(|h| h.0.ends_with("/chat/completions")).cloned().unwrap();
        assert!(a.1 < b.2 && b.1 < a.2, "서로 다른 호스트는 병렬이어야 한다");
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn disabled_sub_agent_makes_zero_requests() {
        let ws = temp_ws("off");
        let (url, log) = fake_server(200, 0).await;
        let mut cfg = AgentsConfig::default();
        cfg.enabled = true;
        let mut off = always_on("off", ExecutionStage::PreProcess, &url, "m");
        off.execution_mode = ExecutionMode::Disabled;
        cfg.sub_agents = vec![off];
        let sched = HostExecutionScheduler::from_config(&cfg);
        let rs = run_stage_sub_agents(ExecutionStage::PreProcess, &cfg, "q", "", None, &ws, &sched, |_| {}).await;
        assert!(rs.is_empty());
        assert!(build_auto_routing_tool_def(&cfg, &ws).is_none());
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(log.hits.lock().unwrap().is_empty(), "DISABLED 는 요청 0건이어야 한다");
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn required_failure_only_when_fallback_is_off() {
        let ws = temp_ws("req");
        let mut cfg = AgentsConfig::default();
        cfg.enabled = true;
        cfg.sub_agents = vec![always_on("gate", ExecutionStage::PostProcess, "stub://fail_gate", "m")];
        let sched = HostExecutionScheduler::from_config(&cfg);

        cfg.routing_policy.fallback_to_main_on_sub_error = true;
        let rs = run_stage_sub_agents(ExecutionStage::PostProcess, &cfg, "q", "", Some("draft".into()), &ws, &sched, |_| {}).await;
        assert!(required_failure(&rs).is_none(), "폴백이 켜져 있으면 메인이 이어받는다");

        cfg.routing_policy.fallback_to_main_on_sub_error = false;
        let rs = run_stage_sub_agents(ExecutionStage::PostProcess, &cfg, "q", "", Some("draft".into()), &ws, &sched, |_| {}).await;
        let msg = required_failure(&rs).expect("폴백이 꺼지면 중단 사유가 있어야 한다");
        assert!(msg.contains("gate"));
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn user_facing_validation_messages_follow_language_pick() {
        // 전역 언어 상태를 건드리지 않고 두 언어 문구가 모두 존재하는지 `pick` 으로 확인한다.
        use crate::config::Language;
        assert_ne!(
            crate::i18n::pick(Language::Ko, "중복된 에이전트 id: 'x'", "Duplicate agent id: 'x'"),
            crate::i18n::pick(Language::En, "중복된 에이전트 id: 'x'", "Duplicate agent id: 'x'")
        );
    }

    #[test]
    fn server_config_accepts_camel_case_aliases() {
        let srv: AgentServerConfig = serde_json::from_str(
            r#"{
                "providerType": "openai_compatible",
                "baseUrl": "http://127.0.0.1:9999/v1",
                "apiKeyRef": "env:QA_KEY",
                "modelId": "m1",
                "topP": 0.8,
                "maxTokens": 2048,
                "contextWindow": 16384,
                "timeoutSec": 30
            }"#,
        )
        .unwrap();
        assert_eq!(srv.provider_type, "openai_compatible");
        assert_eq!(srv.base_url, "http://127.0.0.1:9999/v1");
        assert_eq!(srv.api_key_ref, "env:QA_KEY");
        assert_eq!(srv.model_id, "m1");
        assert!((srv.top_p - 0.8).abs() < 1e-9);
        assert_eq!(srv.max_tokens, 2048);
        assert_eq!(srv.context_window, 16384);
        assert_eq!(srv.timeout_sec, 30);
    }
}
