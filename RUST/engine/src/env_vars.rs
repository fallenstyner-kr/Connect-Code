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

/// 읽지 못한 `.env` — 까닭과, 이 프로세스가 전에 읽어 둔 값(없으면 빈 것).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct UnreadEnv {
    pub why: String,
    pub last: BTreeMap<String, String>,
}

/// 사용자 공유 폴더(`<Connect Code>/.env`)를 읽어 파싱한다. 읽지 못하면 한 번 알리고 전에 읽은 값을 쓴다.
pub fn load_shared_env_file() -> BTreeMap<String, String> {
    try_load_shared_env_file().unwrap_or_else(|unread| {
        tell_unread_env(&unread.why);
        unread.last
    })
}

pub(crate) fn tell_unread_env(why: &str) {
    static TOLD: std::sync::Once = std::sync::Once::new();
    TOLD.call_once(|| eprintln!("connect-engine: {why}"));
}

/// [`load_shared_env_file`] 과 같되 읽지 못한 까닭을 돌려준다.
/// 단위 테스트 격리: 데이터 폴더를 따로 정하지 않은 `cfg!(test)` 실행에서는 실제 사용자 홈 `.env` 를 읽지 않는다.
pub(crate) fn try_load_shared_env_file() -> Result<BTreeMap<String, String>, UnreadEnv> {
    static LAST: std::sync::Mutex<Option<ReadEnv>> = std::sync::Mutex::new(None);
    #[cfg(test)]
    if crate::session::data_dir_override().is_none() {
        return Ok(BTreeMap::new());
    }
    read_env_file(&crate::session::shared_env_path(), &mut LAST.lock().unwrap_or_else(|e| e.into_inner()))
}

/// 이 프로세스가 마지막으로 읽은 `.env`.
struct ReadEnv {
    path: std::path::PathBuf,
    stamp: Option<crate::storage::FileStamp>,
    values: BTreeMap<String, String>,
}

/// 다른 프로그램이 잡고 있어 읽지 못하면 이 프로세스가 마지막으로 읽은 내용을 쓴다 — 켜져 있는 엔진이 설정을 다시 읽다가
/// 적어 둔 권한 모드를 잃지 않게. 그 뒤로 파일이 바뀌었으면 무엇이 적혔는지 모르므로 읽지 못한 것이다.
fn read_env_file(path: &std::path::Path, last: &mut Option<ReadEnv>) -> Result<BTreeMap<String, String>, UnreadEnv> {
    // 지문을 먼저 뜬다 — 읽는 사이에 바뀌면 다음에 다시 읽는다.
    let stamp = crate::storage::file_stamp(path);
    let values = match std::fs::read(path) {
        Ok(raw) => parse_env_bytes(&raw),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            *last = None;
            return Ok(BTreeMap::new());
        }
        Err(e) => {
            let known = last.as_ref().filter(|read| read.path == path);
            if let Some(read) = known.filter(|read| stamp.is_some() && read.stamp == stamp) {
                return Ok(read.values.clone());
            }
            let file = path.display();
            let why = crate::i18n::tr(
                &format!("{file} 을(를) 읽지 못해 거기 적은 설정을 알 수 없습니다: {e}"),
                &format!("could not read {file}, so the settings in it are not known: {e}"),
            );
            return Err(UnreadEnv { why, last: known.map(|read| read.values.clone()).unwrap_or_default() });
        }
    };
    *last = Some(ReadEnv { path: path.to_path_buf(), stamp, values: values.clone() });
    Ok(values)
}

/// 메모장이 UTF-16 이나 문자표로 저장한 파일도 읽는다 — 통째로 버리면 적어 둔 읽기 전용이 말없이 빠진다.
fn parse_env_bytes(raw: &[u8]) -> BTreeMap<String, String> {
    parse_env_file(&crate::tools::decode_file_bytes(raw).unwrap_or_else(|_| String::from_utf8_lossy(raw).into_owned()))
}

/// `CONNECT_<name>` · `CONNECT_CODE_<name>` 가운데 쓰이는 값. 진짜 환경 변수(어느 이름이든)가 `.env` 보다 앞선다.
pub fn env_value(name: &str, shared: &BTreeMap<String, String>) -> Option<String> {
    env_value_from(name, shared, |key| env::var(key).ok())
}

/// `.env` 나 환경 변수가 서버 주소를 정했는가 — 기본 주소를 적었어도 사용자가 정한 것이다.
pub fn names_server(shared: &BTreeMap<String, String>) -> bool {
    env_value("BASE_URL", shared).is_some()
}

/// `env_value` 의 본체 — 진짜 환경 변수를 읽는 방법을 받는다(시험이 프로세스 환경을 바꾸지 않게).
fn env_value_from(name: &str, shared: &BTreeMap<String, String>, real: impl Fn(&str) -> Option<String>) -> Option<String> {
    env_entry_from(name, shared, real).map(|(_, value)| value)
}

/// `env_value` 와 같은 것을 변수 이름과 함께.
fn env_entry_from(name: &str, shared: &BTreeMap<String, String>, real: impl Fn(&str) -> Option<String>) -> Option<(String, String)> {
    let names = [format!("CONNECT_{name}"), format!("CONNECT_CODE_{name}")];
    let find = |read: &dyn Fn(&str) -> Option<String>| names.iter().find_map(|key| Some((key.clone(), read(key).filter(|v| !v.trim().is_empty())?)));
    find(&real).or_else(|| find(&|key| shared.get(key).cloned()))
}

/// 환경 변수 · `.env` 에 없는 실행 모드(`MODE`) · 권한 모드(`PERMISSION_MODE`)를 적었으면 그 설명. 말없이 무시하면 읽기
/// 전용으로 쓰려던 사람이 모르는 채 쓰기를 허용한다.
pub fn wrong_mode<T: FromStr<Err = String>>(name: &str, shared: &BTreeMap<String, String>) -> Option<String> {
    wrong_mode_from::<T>(name, shared, |key| env::var(key).ok())
}

fn wrong_mode_from<T: FromStr<Err = String>>(name: &str, shared: &BTreeMap<String, String>, real: impl Fn(&str) -> Option<String>) -> Option<String> {
    let (key, value) = env_entry_from(name, shared, real)?;
    let why = T::from_str(&value).err()?;
    Some(crate::i18n::tr(
        &format!("환경 변수(.env 포함) {key} 의 값을 쓸 수 없습니다. ({why})"),
        &format!("The value of the environment variable {key} (also read from .env) cannot be used. ({why})"),
    ))
}

/// 공유 `.env` 에 적었지만 쓸 수 없는 값을 알리는 문장들.
pub fn shared_env_warnings(shared: &BTreeMap<String, String>) -> Vec<String> {
    let given = |key: &str| shared.get(key).map(|v| v.trim()).filter(|v| !v.is_empty());
    let mut out = Vec::new();
    if given(crate::session::DATA_DIR_VAR).is_some() {
        out.push(crate::i18n::tr(
            ".env 의 CONNECT_CODE_DATA_DIR 은 쓰이지 않습니다. .env 가 데이터 폴더 안에 있기 때문입니다. 폴더를 옮기려면 Windows 환경 변수로 정하세요.",
            "CONNECT_CODE_DATA_DIR in .env is not used, because .env lies inside the data folder. Set it as a real environment variable to move the folder.",
        ));
    }
    if given(crate::session::LOG_DIR_VAR).is_some_and(|v| !std::path::Path::new(v).is_absolute()) {
        out.push(crate::i18n::tr(
            ".env 의 CONNECT_CODE_LOG_DIR 은 전체 경로가 아니어서 쓰이지 않습니다. 드라이브부터 시작하는 전체 경로를 적으세요.",
            "CONNECT_CODE_LOG_DIR in .env is not an absolute path, so it is not used. Write the full path.",
        ));
    }
    out
}

/// 환경 변수를 설정으로 적용 — 원본 `applyEnvVars` + 공유 `.env` 폴백.
/// 진짜 환경 변수 > 공유 `.env` 순서이고, 같은 곳에 두 접두사가 있으면 `CONNECT_` 가 앞선다.
pub fn apply_env_vars(settings: &mut Settings) {
    let shared = load_shared_env_file();
    apply_env_vars_with(settings, &shared);
}

/// `apply_env_vars` 의 본체 — 공유 `.env` 내용을 받아 쓴다(시험이 프로세스 전역 데이터 폴더를 바꾸지 않고
/// 공유 `.env` 를 흉내 낼 수 있게 한 분리).
pub fn apply_env_vars_with(settings: &mut Settings, shared: &BTreeMap<String, String>) {
    let value = |name: &str| env_value(name, shared);
    if let Some(val) = value("API_KEY") {
        settings.api_key = Some(val);
    }
    if let Some(val) = value("BASE_URL") {
        settings.base_url = val;
    }
    if let Some(val) = value("MODEL") {
        settings.model = val;
    }
    if let Some(mode) = value("MODE").and_then(|v| RunMode::from_str(&v).ok()) {
        settings.mode = mode;
    }
    if let Some(n) = value("MAX_ITERATIONS").and_then(|v| v.parse::<u32>().ok()) {
        settings.max_iterations = n;
    }
    if let Some(f) = value("TEMPERATURE").and_then(|v| v.parse::<f64>().ok()) {
        settings.temperature = f;
    }
    if let Some(n) = value("MAX_TOKENS").and_then(|v| v.parse::<u32>().ok()) {
        settings.max_tokens = n;
        // 적은 값은 요청에 싣는다 — 표시만 바꾸고 보내지 않으면 무시한 것과 같다.
        settings.max_tokens_explicit = true;
    }
    if let Some(n) = value("MAX_CONTEXT_FILES").and_then(|v| v.parse::<u32>().ok()) {
        settings.max_context_files = n;
    }
    if let Some(pm) = value("PERMISSION_MODE").and_then(|v| PermissionMode::from_str(&v).ok()) {
        settings.permission_mode = pm;
    }
    if let Some(e) = value("ENGINE").and_then(|v| EngineId::from_str(&v).ok()) {
        settings.engine = e;
    }
    // 설정 파일이 정한 사고 수준(`think`, 끔 스위치)은 그대로 둔다.
    let file_decides_think = settings.raw.get("think").is_some_and(|v| !v.is_null())
        || settings.raw.pointer("/hooks/thinkMode/enabled").and_then(|v| v.as_bool()) == Some(false);
    if let Some(level) = value("THINK_MODE").filter(|_| !file_decides_think) {
        let level = level.trim().to_ascii_lowercase();
        if crate::args::THINK_VALUES.contains(&level.as_str()) {
            settings.think = level;
        }
    }
}

fn lookup_env(key: &str, shared: &BTreeMap<String, String>) -> Option<String> {
    env::var(key).ok().filter(|v| !v.is_empty()).or_else(|| shared.get(key).filter(|v| !v.is_empty()).cloned())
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

    /// 49차 재시험: `read-only` 라고 적으면 말없이 쓰기까지 허용됐다.
    #[test]
    fn a_mode_that_does_not_exist_is_reported_with_the_name_of_the_variable() {
        let none = BTreeMap::new();
        let real = |key: &str| (key == "CONNECT_CODE_PERMISSION_MODE").then(|| "read-only".to_string());
        let why = wrong_mode_from::<PermissionMode>("PERMISSION_MODE", &none, real).expect("reported");
        assert!(why.contains("CONNECT_CODE_PERMISSION_MODE") && why.contains("read-only") && why.contains("readOnly, workspaceWrite"), "{why}");
        let shared = BTreeMap::from([("CONNECT_MODE".to_string(), "plann".to_string())]);
        assert!(wrong_mode_from::<RunMode>("MODE", &shared, |_| None).is_some_and(|why| why.contains("CONNECT_MODE") && why.contains("plann")));
        assert_eq!(wrong_mode_from::<RunMode>("MODE", &shared, |_| Some("PLAN".into())), None);
        assert_eq!(wrong_mode_from::<RunMode>("MODE", &none, |_| Some(" ".into())), None);
        // 빈칸만 적은 변수가 다른 이름의 값이나 `.env` 를 가리면 안 된다.
        assert!(wrong_mode_from::<RunMode>("MODE", &shared, |_| Some(" ".into())).is_some());
        let text = "# 메모\r\nCONNECT_CODE_PERMISSION_MODE=readOnly\r\n";
        let utf16: Vec<u8> = [0xFF, 0xFE].into_iter().chain(text.encode_utf16().flat_map(u16::to_le_bytes)).collect();
        let code_page = [b"# \xB8\xDE\xB8\xF0\r\n".as_slice(), b"CONNECT_CODE_PERMISSION_MODE=readOnly\r\n"].concat();
        for raw in [text.as_bytes().to_vec(), utf16, code_page] {
            assert_eq!(parse_env_bytes(&raw).get("CONNECT_CODE_PERMISSION_MODE").map(String::as_str), Some("readOnly"), "{raw:?}");
        }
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
    fn the_think_level_variable_applies_unless_the_settings_file_decides() {
        let _g = env_guard();
        let shared: BTreeMap<String, String> = [("CONNECT_CODE_THINK_MODE".to_string(), "medium".to_string())].into();
        let mut settings = Settings::default();
        apply_env_vars_with(&mut settings, &shared);
        assert_eq!(settings.think, "medium");
        let mut settings = Settings::default();
        settings.raw = serde_json::json!({ "think": "low" });
        settings.think = "low".into();
        apply_env_vars_with(&mut settings, &shared);
        assert_eq!(settings.think, "low");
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

    /// 49차 BUG-052: `.env` 에 적은 이름이, 다른 이름으로 준 진짜 환경 변수를 이기지 않는다.
    #[test]
    fn a_real_environment_variable_of_either_name_beats_the_env_file() {
        let shared = parse_env_file("CONNECT_API_KEY=from-file\nCONNECT_MODEL=from-file\n");
        let real = |key: &str| matches!(key, "CONNECT_CODE_API_KEY" | "CONNECT_CODE_MODEL").then(|| "from-real".to_string());
        assert_eq!(env_value_from("API_KEY", &shared, real).as_deref(), Some("from-real"));
        assert_eq!(env_value_from("MODEL", &shared, real).as_deref(), Some("from-real"));
        // 진짜 환경 변수가 없으면 `.env` 를 쓰고, 빈 값은 없는 것이다.
        assert_eq!(env_value_from("MODEL", &shared, |_| Some(String::new())).as_deref(), Some("from-file"));
    }

    #[test]
    fn a_token_limit_from_the_env_file_is_sent_with_the_request() {
        let _g = env_guard();
        let mut settings = Settings::default();
        apply_env_vars_with(&mut settings, &parse_env_file("CONNECT_MAX_TOKENS=1234\n"));
        assert_eq!((settings.max_tokens, settings.max_tokens_explicit), (1234, true), "적은 상한은 요청에 싣는다");
    }

    /// 데이터 폴더는 `.env` 로 옮길 수 없으니 말하고, 로그 폴더는 `.env` 값을 쓴다.
    #[test]
    fn folder_settings_in_the_env_file_are_used_or_reported() {
        let root = env::temp_dir().join(format!("connect-envdir-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).expect("root");
        let logs = root.join("moved-logs");
        let _guard = crate::session::TestRootGuard::set(&root);
        std::fs::write(
            root.join(".env"),
            format!("CONNECT_CODE_DATA_DIR=C:/elsewhere\nCONNECT_CODE_LOG_DIR={}\n", logs.display()),
        )
        .expect("env");
        let warnings = shared_env_warnings(&load_shared_env_file());
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("CONNECT_CODE_DATA_DIR"), "{warnings:?}");
        if env::var_os("CONNECT_CODE_LOG_DIR").is_none() {
            assert_eq!(crate::session::shared_logs_dir(), logs);
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 다른 프로그램이 잡고 있는 `.env`: 그대로면 전에 읽은 값을 쓰고, 그 사이 바뀌었으면 읽지 못했다고 한다.
    #[test]
    fn an_env_file_that_cannot_be_read_again_keeps_its_last_values_only_if_unchanged() {
        let path = std::env::temp_dir().join(format!("connect-env-{}", uuid::Uuid::new_v4().simple()));
        let mut last = None;
        std::fs::write(&path, "CONNECT_PERMISSION_MODE=readOnly\n").unwrap();
        let first = read_env_file(&path, &mut last).unwrap();
        assert_eq!(first["CONNECT_PERMISSION_MODE"], "readOnly");
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let hold = || std::fs::OpenOptions::new().read(true).share_mode(0).open(&path).unwrap();
            let held = hold();
            assert_eq!(read_env_file(&path, &mut last), Ok(first.clone()));
            drop(held);
            std::fs::write(&path, "CONNECT_PERMISSION_MODE=workspaceWrite\n").unwrap();
            let held = hold();
            assert_eq!(read_env_file(&path, &mut last).unwrap_err().last, first);
            drop(held);
            assert_eq!(read_env_file(&path, &mut last).unwrap()["CONNECT_PERMISSION_MODE"], "workspaceWrite");
        }
        // 폴더는 파일처럼 읽히지 않는다 — 처음부터 읽지 못한 파일 대신 쓴다.
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(read_env_file(&path, &mut None).unwrap_err().last.is_empty());
        std::fs::remove_dir(&path).unwrap();
        assert_eq!(read_env_file(&path, &mut last), Ok(BTreeMap::new()), "the file is gone");
        assert!(last.is_none());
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
            model: Option<std::ffi::OsString>,
            url: Option<std::ffi::OsString>,
        }
        impl Drop for Reset {
            fn drop(&mut self) {
                match self.model.take() { Some(v) => env::set_var("CONNECT_MODEL", v), None => env::remove_var("CONNECT_MODEL") }
                match self.url.take() { Some(v) => env::set_var("CONNECT_BASE_URL", v), None => env::remove_var("CONNECT_BASE_URL") }
            }
        }
        let _g = env_guard();
        // 공유 `.env` 는 내용만 넘긴다 — 프로세스 전역 데이터 폴더(`CONNECT_CODE_DATA_DIR`)를 바꾸면 그 폴더에 기대는
        // 동시 시험(되돌리기·저장소)이 흔들린다.
        let shared = parse_env_file("CONNECT_MODEL=from-env-file\nCONNECT_BASE_URL=http://127.0.0.1:9123/v1\n");
        let _reset = Reset { model: env::var_os("CONNECT_MODEL"), url: env::var_os("CONNECT_BASE_URL") };
        env::remove_var("CONNECT_MODEL");
        env::set_var("CONNECT_BASE_URL", "http://127.0.0.1:9999/v1");

        let mut settings = Settings::default();
        apply_env_vars_with(&mut settings, &shared);
        assert_eq!(settings.model, "from-env-file");
        assert_eq!(settings.base_url, "http://127.0.0.1:9999/v1");
    }
}
