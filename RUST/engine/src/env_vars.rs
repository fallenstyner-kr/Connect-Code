//! CONNECT Code 환경 변수 — 원본 `src/config/env.ts` 핵심.
//!
//! 모든 CONNECT_ 환경 변수를 파싱하고 설정으로 변환.

use crate::config::{EngineId, PermissionMode, RunMode, Settings};
use std::env;
use std::str::FromStr;

/// CONNECT 환경 변수 목록 — 원본 `CONNECT_ENV_VARS`.
pub const CONNECT_ENV_VARS: &[&str] = &[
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

/// 환경 변수를 설정으로 적용 — 원본 `applyEnvVars`.
/// CONNECT_ 접두사 우선, CONNECT_CODE_ 접두사는 fallback.
pub fn apply_env_vars(settings: &mut Settings) {
    // API key — CONNECT_ 우선, CONNECT_CODE_ fallback.
    if let Ok(val) = env::var("CONNECT_API_KEY") {
        if !val.is_empty() {
            settings.api_key = Some(val);
        }
    } else if let Ok(val) = env::var("CONNECT_CODE_API_KEY") {
        if !val.is_empty() {
            settings.api_key = Some(val);
        }
    }
    // Base URL.
    if let Ok(val) = env::var("CONNECT_BASE_URL") {
        if !val.is_empty() {
            settings.base_url = val;
        }
    } else if let Ok(val) = env::var("CONNECT_CODE_BASE_URL") {
        if !val.is_empty() {
            settings.base_url = val;
        }
    }
    // Model.
    if let Ok(val) = env::var("CONNECT_MODEL") {
        if !val.is_empty() {
            settings.model = val;
        }
    } else if let Ok(val) = env::var("CONNECT_CODE_MODEL") {
        if !val.is_empty() {
            settings.model = val;
        }
    }
    // Mode.
    if let Ok(val) = env::var("CONNECT_MODE") {
        if !val.is_empty() {
            if let Ok(mode) = RunMode::from_str(&val) {
                settings.mode = mode;
            }
        }
    } else if let Ok(val) = env::var("CONNECT_CODE_MODE") {
        if !val.is_empty() {
            if let Ok(mode) = RunMode::from_str(&val) {
                settings.mode = mode;
            }
        }
    }
    // Max iterations.
    if let Ok(val) = env::var("CONNECT_MAX_ITERATIONS") {
        if let Ok(n) = val.parse::<u32>() {
            settings.max_iterations = n;
        }
    } else if let Ok(val) = env::var("CONNECT_CODE_MAX_ITERATIONS") {
        if let Ok(n) = val.parse::<u32>() {
            settings.max_iterations = n;
        }
    }
    // Temperature.
    if let Ok(val) = env::var("CONNECT_TEMPERATURE") {
        if let Ok(f) = val.parse::<f64>() {
            settings.temperature = f;
        }
    } else if let Ok(val) = env::var("CONNECT_CODE_TEMPERATURE") {
        if let Ok(f) = val.parse::<f64>() {
            settings.temperature = f;
        }
    }
    // Max tokens.
    if let Ok(val) = env::var("CONNECT_MAX_TOKENS") {
        if let Ok(n) = val.parse::<u32>() {
            settings.max_tokens = n;
        }
    } else if let Ok(val) = env::var("CONNECT_CODE_MAX_TOKENS") {
        if let Ok(n) = val.parse::<u32>() {
            settings.max_tokens = n;
        }
    }
    // Max context files.
    if let Ok(val) = env::var("CONNECT_MAX_CONTEXT_FILES") {
        if let Ok(n) = val.parse::<u32>() {
            settings.max_context_files = n;
        }
    } else if let Ok(val) = env::var("CONNECT_CODE_MAX_CONTEXT_FILES") {
        if let Ok(n) = val.parse::<u32>() {
            settings.max_context_files = n;
        }
    }
    // Permission mode.
    if let Ok(val) = env::var("CONNECT_PERMISSION_MODE") {
        if !val.is_empty() {
            if let Ok(pm) = PermissionMode::from_str(&val) {
                settings.permission_mode = pm;
            }
        }
    } else if let Ok(val) = env::var("CONNECT_CODE_PERMISSION_MODE") {
        if !val.is_empty() {
            if let Ok(pm) = PermissionMode::from_str(&val) {
                settings.permission_mode = pm;
            }
        }
    }
    // Engine.
    if let Ok(val) = env::var("CONNECT_ENGINE") {
        if !val.is_empty() {
            if let Ok(e) = EngineId::from_str(&val) {
                settings.engine = e;
            }
        }
    } else if let Ok(val) = env::var("CONNECT_CODE_ENGINE") {
        if !val.is_empty() {
            if let Ok(e) = EngineId::from_str(&val) {
                settings.engine = e;
            }
        }
    }
}

/// 환경 변수로 설정된 값 목록 — 원본 `getEnvVarSettings`.
pub fn get_env_var_settings() -> Vec<String> {
    let mut result = Vec::new();
    for var in CONNECT_ENV_VARS {
        if let Ok(val) = env::var(var) {
            if !val.is_empty() {
                result.push(format!("{}={}", var, val));
            }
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
        ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner())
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
}