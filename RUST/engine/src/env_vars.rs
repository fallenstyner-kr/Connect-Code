//! Connect Code 환경 변수 — 원본 `src/config/env.ts` + 사용자 공유 `.env`.
//!
//! 프로세스 환경 변수를 1순위로, 사용자 공유 폴더(`<USERPROFILE>/Connect Code/.env`)를
//! 2순위 폴백으로 읽어 설정에 반영한다.

use crate::config::{EngineId, PermissionMode, RunMode, Settings};
use std::collections::BTreeMap;
use std::env;
use std::str::FromStr;

/// Connect 환경 변수 목록 — 원본 `CONNECT_ENV_VARS`.
pub const CONNECT_ENV_VARS: &[&str] = &[
    "CONNECT_CODE_DATA_DIR",
    "CONNECT_CODE_LOG_DIR",
    "CONNECT_API_KEY",
    "CONNECT_BASE_URL",
    "CONNECT_MODEL",
    "CONNECT_MODE",
    "CONNECT_MAX_ITERATIONS",
    "CONNECT_TEMPERATURE",
    "CONNECT_MAX_TOKENS",
    "CONNECT_MAX_CONTEXT_FILES",
    "CONNECT_PERMISSION_MODE",
    "CONNECT_ENGINE",
    "CONNECT_OUTPUT_FORMAT",
    "CONNECT_SESSION",
    "CONNECT_CONFIG",
    "CONNECT_ASSET_BASE",
    "CONNECT_NON_INTERACTIVE",
    "CONNECT_CI",
    "CONNECT_LOG_LEVEL",
    "CONNECT_TIMEOUT",
    "CONNECT_RETRY_COUNT",
    "CONNECT_RETRY_DELAY",
    // CONNECT_CODE_* prefix (original TS convention)
    "CONNECT_CODE_API_KEY",
    "CONNECT_CODE_BASE_URL",
    "CONNECT_CODE_MODEL",
    "CONNECT_CODE_MODE",
    "CONNECT_CODE_MAX_ITERATIONS",
    "CONNECT_CODE_TEMPERATURE",
    "CONNECT_CODE_MAX_TOKENS",
    "CONNECT_CODE_MAX_CONTEXT_FILES",
    "CONNECT_CODE_PERMISSION_MODE",
    "CONNECT_CODE_ENGINE",
    "CONNECT_CODE_OUTPUT_FORMAT",
    "CONNECT_CODE_SESSION",
    "CONNECT_CODE_CONFIG",
    "CONNECT_CODE_NON_INTERACTIVE",
    "CONNECT_CODE_CI",
    "CONNECT_CODE_LOG_LEVEL",
    "CONNECT_CODE_TIMEOUT",
    "CONNECT_CODE_DEBUG",
    "CONNECT_CODE_WORKER_INSTANCE_ID",
    "CONNECT_CODE_CONTEXT_TOKENS",
    "CONNECT_CODE_FIRST_TOKEN_TIMEOUT_MS",
    "CONNECT_CODE_ITERATION_DELAY_MS",
    "CONNECT_CODE_THINK_MODE",
    "CONNECT_CODE_COMPLETION_VERIFICATION_ENABLED",
    "CONNECT_CODE_AMBIGUITY_GATE_ENABLED",
    "CONNECT_CODE_EXEC_LOG_ENABLED",
    "CONNECT_CODE_EXEC_LOG_MAX_ENTRY_BYTES",
    "CONNECT_CODE_EXEC_LOG_MAX_TOTAL_MIB",
    "CONNECT_CODE_GITHUB_ENABLED",
    "CONNECT_CODE_MCP_ENABLED",
    "CONNECT_CODE_MCP_SERVERS",
    "CONNECT_CODE_GENERATION_MAX_OUTPUT_TOKENS",
    "CONNECT_CODE_GENERATION_SPLIT_INLINE_THINK",
];

/// 공유 `.env` 파일 포맷 파서 (`#` 주석, 빈 줄, `export KEY=VALUE`, 양끝 `"`/`'` 따옴표 지원).
pub fn parse_env_file(raw: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for line in raw.trim_start_matches('\u{feff}').lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let body = trimmed
            .strip_prefix("export ")
            .map(str::trim_start)
            .unwrap_or(trimmed);
        let Some((k_raw, v_raw)) = body.split_once('=') else {
            continue;
        };
        let key = k_raw.trim();
        if key.is_empty() {
            continue;
        }
        let mut val = v_raw.trim();
        if (val.starts_with('"') && val.ends_with('"') && val.len() >= 2)
            || (val.starts_with('\'') && val.ends_with('\'') && val.len() >= 2)
        {
            val = &val[1..val.len() - 1];
        }
        map.insert(key.to_string(), val.to_string());
    }
    map
}

/// 사용자 공유 폴더(`<Connect Code>/.env`)를 읽어 파싱한다.
/// 단위 테스트 격리: `CONNECT_CODE_DATA_DIR` 가 명시되지 않은 `cfg!(test)` 실행에서는 실제 사용자 홈 `.env` 를 읽지 않는다.
pub fn load_shared_env_file() -> BTreeMap<String, String> {
    if cfg!(test)
        && env::var(crate::session::DATA_DIR_VAR)
            .ok()
            .map(|v| v.trim().is_empty())
            .unwrap_or(true)
    {
        return BTreeMap::new();
    }
    let path = crate::session::shared_env_path();
    match std::fs::read_to_string(&path) {
        Ok(raw) => parse_env_file(&raw),
        Err(_) => BTreeMap::new(),
    }
}

fn lookup_env(key: &str, shared: &BTreeMap<String, String>) -> Option<String> {
    if let Ok(val) = env::var(key) {
        if !val.is_empty() {
            return Some(val);
        }
    }
    shared.get(key).filter(|v| !v.is_empty()).cloned()
}

/// 환경 변수를 설정으로 적용 — 원본 `applyEnvVars` + 공유 `.env` 폴백.
/// 프로세스 환경변수 > 공유 `.env` 순서, 접두사는 CONNECT_ 우선 / CONNECT_CODE_ 폴백.
pub fn apply_env_vars(settings: &mut Settings) {
    let shared = load_shared_env_file();
    // API key — CONNECT_ 우선, CONNECT_CODE_ fallback.
    if let Some(val) = lookup_env("CONNECT_API_KEY", &shared).or_else(|| lookup_env("CONNECT_CODE_API_KEY", &shared)) {
        settings.api_key = Some(val);
    }
    // Base URL.
    if let Some(val) = lookup_env("CONNECT_BASE_URL", &shared).or_else(|| lookup_env("CONNECT_CODE_BASE_URL", &shared)) {
        settings.base_url = val;
    }
    // Model.
    if let Some(val) = lookup_env("CONNECT_MODEL", &shared).or_else(|| lookup_env("CONNECT_CODE_MODEL", &shared)) {
        settings.model = val;
    }
    // Mode.
    if let Some(val) = lookup_env("CONNECT_MODE", &shared).or_else(|| lookup_env("CONNECT_CODE_MODE", &shared)) {
        if let Ok(mode) = RunMode::from_str(&val) {
            settings.mode = mode;
        }
    }
    // Max iterations.
    if let Some(val) = lookup_env("CONNECT_MAX_ITERATIONS", &shared)
        .or_else(|| lookup_env("CONNECT_CODE_MAX_ITERATIONS", &shared))
    {
        if let Ok(n) = val.parse::<u32>() {
            settings.max_iterations = n;
        }
    }
    // Temperature.
    if let Some(val) = lookup_env("CONNECT_TEMPERATURE", &shared)
        .or_else(|| lookup_env("CONNECT_CODE_TEMPERATURE", &shared))
    {
        if let Ok(f) = val.parse::<f64>() {
            settings.temperature = f;
        }
    }
    // Max tokens.
    if let Some(val) = lookup_env("CONNECT_MAX_TOKENS", &shared)
        .or_else(|| lookup_env("CONNECT_CODE_MAX_TOKENS", &shared))
    {
        if let Ok(n) = val.parse::<u32>() {
            settings.max_tokens = n;
        }
    }
    // Max context files.
    if let Some(val) = lookup_env("CONNECT_MAX_CONTEXT_FILES", &shared)
        .or_else(|| lookup_env("CONNECT_CODE_MAX_CONTEXT_FILES", &shared))
    {
        if let Ok(n) = val.parse::<u32>() {
            settings.max_context_files = n;
        }
    }
    // Permission mode.
    if let Some(val) = lookup_env("CONNECT_PERMISSION_MODE", &shared)
        .or_else(|| lookup_env("CONNECT_CODE_PERMISSION_MODE", &shared))
    {
        if let Ok(pm) = PermissionMode::from_str(&val) {
            settings.permission_mode = pm;
        }
    }
    // Engine.
    if let Some(val) = lookup_env("CONNECT_ENGINE", &shared).or_else(|| lookup_env("CONNECT_CODE_ENGINE", &shared)) {
        if let Ok(e) = EngineId::from_str(&val) {
            settings.engine = e;
        }
    }
}

/// 환경 변수로 설정된 값 목록 — 원본 `getEnvVarSettings` (프로세스 + 공유 `.env`).
pub fn get_env_var_settings() -> Vec<String> {
    let shared = load_shared_env_file();
    let mut result = Vec::new();
    for var in CONNECT_ENV_VARS {
        if let Some(val) = lookup_env(var, &shared) {
            result.push(format!("{var}={val}"));
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 환경 변수는 프로세스 전역이고 캐고 테스트는 스레드마다 돌아간다.
    /// 같은 변수를 set/remove 하는 테스트들이 서로의 값을 지워 경쟁한다.
    /// → 이 모듈의 테스트는 하나씩 직렬화한다.
    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// 테스트가 죽어도 다음 테스트가 안 깨지게 poison 을 무시한다.
    fn env_guard() -> std::sync::MutexGuard<'static, ()> {
        crate::session::TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn env_vars_list() {
        assert!(CONNECT_ENV_VARS.contains(&"CONNECT_API_KEY"));
        assert!(CONNECT_ENV_VARS.contains(&"CONNECT_MODEL"));
        assert!(CONNECT_ENV_VARS.contains(&"CONNECT_MODE"));
        assert!(CONNECT_ENV_VARS.contains(&"CONNECT_NON_INTERACTIVE"));
        assert!(CONNECT_ENV_VARS.contains(&"CONNECT_CI"));
    }

    #[test]
    fn apply_env_vars_basic() {
        let _g = env_guard();
        env::set_var("CONNECT_MODEL", "test-model");
        env::set_var("CONNECT_MAX_ITERATIONS", "10");
        let mut settings = Settings::default();
        apply_env_vars(&mut settings);
        assert_eq!(settings.model, "test-model");
        assert_eq!(settings.max_iterations, 10);
        env::remove_var("CONNECT_MODEL");
        env::remove_var("CONNECT_MAX_ITERATIONS");
    }

    #[test]
    fn apply_env_vars_mode() {
        let _g = env_guard();
        env::set_var("CONNECT_MODE", "auto");
        let mut settings = Settings::default();
        apply_env_vars(&mut settings);
        assert_eq!(settings.mode, RunMode::Auto);
        env::remove_var("CONNECT_MODE");
    }

    #[test]
    fn apply_env_vars_permission_mode() {
        let _g = env_guard();
        env::set_var("CONNECT_PERMISSION_MODE", "readOnly");
        let mut settings = Settings::default();
        apply_env_vars(&mut settings);
        assert_eq!(settings.permission_mode, PermissionMode::ReadOnly);
        env::remove_var("CONNECT_PERMISSION_MODE");
    }

    #[test]
    fn apply_env_vars_engine() {
        let _g = env_guard();
        env::set_var("CONNECT_ENGINE", "anthropic");
        let mut settings = Settings::default();
        apply_env_vars(&mut settings);
        assert_eq!(settings.engine, EngineId::Anthropic);
        env::remove_var("CONNECT_ENGINE");
    }

    #[test]
    fn test_get_env_var_settings() {
        let _g = env_guard();
        env::set_var("CONNECT_MODEL", "test");
        let vars = super::get_env_var_settings();
        assert!(vars.iter().any(|v| v.starts_with("CONNECT_MODEL=")));
        env::remove_var("CONNECT_MODEL");
    }

    #[test]
    fn connect_code_prefix_fallback() {
        let _g = env_guard();
        env::set_var("CONNECT_CODE_MODEL", "connect-model");
        let mut settings = Settings::default();
        apply_env_vars(&mut settings);
        assert_eq!(settings.model, "connect-model");
        env::remove_var("CONNECT_CODE_MODEL");
    }

    #[test]
    fn connect_prefix_takes_priority_over_connect() {
        let _g = env_guard();
        env::set_var("CONNECT_MODEL", "connect-model");
        env::set_var("CONNECT_CODE_MODEL", "connect-model");
        let mut settings = Settings::default();
        apply_env_vars(&mut settings);
        assert_eq!(settings.model, "connect-model");
        env::remove_var("CONNECT_MODEL");
        env::remove_var("CONNECT_CODE_MODEL");
    }

    #[test]
    fn parse_env_file_handles_comments_quotes_and_export() {
        let raw = "\u{feff}# comment\n\nCONNECT_MODEL=\"qwen-shared\"\nexport CONNECT_BASE_URL='http://127.0.0.1:9001/v1'\nCONNECT_MODE=edit\n";
        let m = parse_env_file(raw);
        assert_eq!(m.get("CONNECT_MODEL").map(String::as_str), Some("qwen-shared"));
        assert_eq!(m.get("CONNECT_BASE_URL").map(String::as_str), Some("http://127.0.0.1:9001/v1"));
        assert_eq!(m.get("CONNECT_MODE").map(String::as_str), Some("edit"));
    }

    #[test]
    fn apply_env_vars_loads_shared_env_with_process_override() {
        struct Reset {
            dir: Option<std::ffi::OsString>,
            model: Option<std::ffi::OsString>,
            url: Option<std::ffi::OsString>,
        }
        impl Drop for Reset {
            fn drop(&mut self) {
                match self.dir.take() { Some(v) => env::set_var(crate::session::DATA_DIR_VAR, v), None => env::remove_var(crate::session::DATA_DIR_VAR) }
                match self.model.take() { Some(v) => env::set_var("CONNECT_MODEL", v), None => env::remove_var("CONNECT_MODEL") }
                match self.url.take() { Some(v) => env::set_var("CONNECT_BASE_URL", v), None => env::remove_var("CONNECT_BASE_URL") }
            }
        }
        let _g = env_guard();
        let base = std::env::temp_dir().join(format!("connect-envfile-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&base).unwrap();
        std::fs::write(
            base.join(".env"),
            "CONNECT_MODEL=from-env-file\nCONNECT_BASE_URL=http://127.0.0.1:9123/v1\n",
        ).unwrap();
        let _reset = Reset {
            dir: env::var_os(crate::session::DATA_DIR_VAR),
            model: env::var_os("CONNECT_MODEL"),
            url: env::var_os("CONNECT_BASE_URL"),
        };
        env::set_var(crate::session::DATA_DIR_VAR, &base);
        env::remove_var("CONNECT_MODEL");
        env::set_var("CONNECT_BASE_URL", "http://127.0.0.1:9999/v1");

        let mut settings = Settings::default();
        apply_env_vars(&mut settings);
        assert_eq!(settings.model, "from-env-file");
        assert_eq!(settings.base_url, "http://127.0.0.1:9999/v1");

        drop(_reset);
        let _ = std::fs::remove_dir_all(&base);
    }
}