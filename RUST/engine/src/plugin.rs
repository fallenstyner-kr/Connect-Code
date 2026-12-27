//! 플러그인 — 원본 `src/engine/plugins` 의 `ManifestParser` + Loader/Sandbox/Tools.
//!
//! 플러그인 매니페스트(`plugin.json`)를 파싱·검증하고, 어댑터(stdio)로 실행한다:
//! - `PluginManifest` — `id`·`name`·`version` 필수, `tools`(스펙 배열), `adapter`(stdio).
//! - `find_plugin_manifest` — `plugin.json` 우선, 없으면 `.codex-plugin/plugin.json`.
//! - `PluginLoader::load` — 경로별 로드, 도구 이름 충돌은 전역 Set 기준 (먼저 로드된 것 선점).
//! - `PluginSandbox` — 어댑터 없으면 `adapter_disabled`, 있으면 자식 프로세스 stdin/stdout.
//! - `create_plugin_tools` — 플러그인 도구를 런타임 도구로 변환 (어댑터 플러그인은 최소 execute).
//!
//! p6(G-05) 구현. 원본 대비 축소: 어댑터 timeout 은 30초 고정 (Rust 엔진은 sync 디스패치라
//! per-call timeout 을 스레드 없이 걸 수 없다 — `shortcut: timeoutMs 는 파싱만, 실제 강제 안 함`).

use serde_json::Value;
use std::path::Path;

/// 어댑터 설정 — 원본 `PluginAdapterConfig`. 현재 stdio 만 지원.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PluginAdapterConfig {
    /// "stdio" (원본도 이 값만 허용).
    pub r#type: String,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    /// 매니페스트의 키는 `timeoutMs`(검증도 이 이름을 본다) — 예전엔 `timeout_ms` 로만 읽혀 값이 버려졌다(R-01).
    #[serde(default, rename = "timeoutMs", alias = "timeout_ms")]
    pub timeout_ms: Option<u64>,
}

/// 플러그인 도구 스펙 — 원본 `ToolSpec` (manifest 가 선언하는 형태).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PluginToolSpec {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub permission: String,
}

/// 플러그인 매니페스트 — 원본 `PluginManifest`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct PluginManifest {
    #[serde(default)]
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    /// 도구 정의 — 원본은 스펙 배열 (이름 목록 아님).
    #[serde(default)]
    pub tools: Vec<PluginToolSpec>,
    /// 실행 어댑터 — 없으면 도구는 `adapter_disabled` 만 반환.
    #[serde(default)]
    pub adapter: Option<PluginAdapterConfig>,
    /// 지정된 instruction-only 포맷 — upstream hooks 를 shell 로 돌리지 않는다.
    #[serde(default)]
    pub instruction_addon: Option<String>,
    #[serde(default)]
    pub root_directory: Option<String>,
    /// 플러그인/마켓플레이스가 제공하는 로컬 스킬 디렉터리·파일 경로 목록.
    #[serde(default)]
    pub skill_paths: Vec<String>,
    /// 플러그인/마켓플레이스가 제공하는 로컬 커맨드 디렉터리 목록.
    #[serde(default)]
    pub command_paths: Vec<String>,
    /// 플러그인/마켓플레이스가 제공하는 로컬 에이전트 디렉터리 목록.
    #[serde(default)]
    pub agent_paths: Vec<String>,
    /// 플러그인/마켓플레이스가 제공하는 로컬 MCP 설정 파일 경로 목록(`.mcp.json` 등).
    #[serde(default)]
    pub mcp_config_paths: Vec<String>,
    /// 매니페스트 안에 바로 적힌 `"mcpServers": { … }` 객체들(파일 경로가 아닌 인라인 정의, plan/43 R-15).
    #[serde(default)]
    pub inline_mcp_servers: Vec<Value>,
    /// 진입점(스크립트 경로) — 원본 필드이므로 파싱은 된다 (파이어 바깥 키는 버려짐).
    #[serde(default)]
    pub entry: String,
}

impl Default for PluginManifest {
    fn default() -> Self {
        PluginManifest {
            id: String::new(),
            name: String::new(),
            version: String::new(),
            description: String::new(),
            tools: Vec::new(),
            adapter: None,
            instruction_addon: None,
            root_directory: None,
            skill_paths: Vec::new(),
            command_paths: Vec::new(),
            agent_paths: Vec::new(),
            mcp_config_paths: Vec::new(),
            inline_mcp_servers: Vec::new(),
            entry: String::new(),
        }
    }
}

/// 매니페스트 파싱 — 원본 `parsePluginManifest`.
///
/// - `id`/`name`/`version` 필수 문자열.
/// - `tools` 가 있으면 배열이어야 하고 각 tool 은 validate_tool 통과.
/// - `adapter` 가 있으면 validate_adapter 통과 (stdio + command 필수).
/// - `instructionAddon`/`rootDirectory` 는 예약 메타데이터 — 일반 플러그인에서 있으면 에러,
///   다만 name=ponytail & id 없는 형태는 instruction-only 로 허용 (tools/adapter 면 에러).
pub fn parse_manifest(raw: &str) -> Result<PluginManifest, String> {
    let value: Value = serde_json::from_str(raw).map_err(|e| format!("JSON 파싱 실패: {e}"))?;
    parse_manifest_value(&value)
}

/// 파싱된 값에서 매니페스트 생성 — 원본 `parsePluginManifest(value)`.
pub fn parse_manifest_value(value: &Value) -> Result<PluginManifest, String> {
    parse_manifest_value_with_ctx(value, false, false)
}

fn parse_manifest_value_with_ctx(
    value: &Value,
    is_claude_meta: bool,
    is_marketplace: bool,
) -> Result<PluginManifest, String> {
    let obj = value.as_object().ok_or("manifest must be an object")?;
    let get = |k: &str| obj.get(k);
    // Ponytail instruction-only 경로.
    if get("name").and_then(|v| v.as_str()) == Some("ponytail") && get("id").is_none() {
        if get("tools").is_some() || get("adapter").is_some() {
            return Err("Ponytail compatibility accepts instructions only".to_string());
        }
        return Ok(PluginManifest {
            id: "ponytail".to_string(),
            name: "ponytail".to_string(),
            version: get("version").and_then(|v| v.as_str()).unwrap_or("unversioned").to_string(),
            instruction_addon: Some("ponytail".to_string()),
            ..Default::default()
        });
    }
    if get("instructionAddon").is_some() || get("rootDirectory").is_some() {
        return Err("reserved instruction add-on metadata".to_string());
    }
    // Claude Code 마켓플레이스 매니페스트(`.claude-plugin/marketplace.json`, 예: `skills-main`).
    let looks_like_marketplace = is_marketplace
        || (get("plugins").and_then(|v| v.as_array()).is_some()
            && get("name").and_then(|v| v.as_str()).map(|s| !s.trim().is_empty()).unwrap_or(false)
            && get("id").is_none()
            && get("tools").is_none()
            && get("adapter").is_none());
    if looks_like_marketplace {
        let name = get("name")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("claude-marketplace")
            .to_string();
        let meta_ver = get("metadata")
            .and_then(|m| m.get("version"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let version = get("version")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or(meta_ver)
            .unwrap_or("unversioned")
            .to_string();
        let description = get("description")
            .and_then(|v| v.as_str())
            .or_else(|| get("metadata").and_then(|m| m.get("description")).and_then(|v| v.as_str()))
            .unwrap_or("")
            .to_string();
        return Ok(PluginManifest {
            id: name.clone(),
            name,
            version,
            description,
            instruction_addon: Some("claude-marketplace".to_string()),
            ..Default::default()
        });
    }
    // Claude Code 플러그인 매니페스트(`.claude-plugin/plugin.json` — `id` 생략, `version` 선택).
    let looks_like_claude_plugin = is_claude_meta
        && get("name").and_then(|v| v.as_str()).map(|s| !s.trim().is_empty()).unwrap_or(false)
        && get("id").is_none()
        && get("tools").is_none()
        && get("adapter").is_none();
    if looks_like_claude_plugin {
        let name = get("name").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
        let version = get("version")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("unversioned")
            .to_string();
        let description = get("description").and_then(|v| v.as_str()).unwrap_or("").to_string();
        return Ok(PluginManifest {
            id: name.clone(),
            name,
            version,
            description,
            instruction_addon: Some("claude-plugin".to_string()),
            ..Default::default()
        });
    }
    for key in ["id", "name", "version"] {
        let v = get(key).and_then(|v| v.as_str()).unwrap_or("");
        if v.is_empty() {
            return Err(format!("manifest missing {key}"));
        }
    }
    let mut manifest: PluginManifest =
        serde_json::from_value(value.clone()).map_err(|e| format!("manifest 형식 오류: {e}"))?;
    if let Some(tools) = get("tools") {
        if !tools.is_array() {
            return Err("tools must be an array".to_string());
        }
    }
    if let Some(adapter) = get("adapter") {
        validate_adapter(adapter)?;
    }
    for tool in &mut manifest.tools {
        validate_tool(tool)?;
    }
    Ok(manifest)
}

/// 어댑터 검증 — 원본 `validateAdapter`.
fn validate_adapter(value: &Value) -> Result<(), String> {
    let obj = value.as_object().ok_or("adapter must be an object")?;
    if obj.get("type").and_then(|v| v.as_str()) != Some("stdio") {
        return Err("adapter.type must be \"stdio\"".to_string());
    }
    if obj.get("command").and_then(|v| v.as_str()).unwrap_or("").is_empty() {
        return Err("adapter.command is required".to_string());
    }
    if let Some(args) = obj.get("args") {
        if !args.is_array() || args.as_array().unwrap().iter().any(|a| !a.is_string()) {
            return Err("adapter.args must be a string array".to_string());
        }
    }
    if let Some(t) = obj.get("timeoutMs") {
        let t = t.as_f64().unwrap_or(f64::NAN);
        if !(t.is_finite() && t > 0.0) {
            return Err("adapter.timeoutMs must be a positive number".to_string());
        }
    }
    Ok(())
}

/// 도구 검증 — 원본 `validateTool`. 이름은 snake_case, description 문자열,
/// permission 은 알려진 값 (`ADAPTER_MIN_PERMISSION` 과 같은 표).
fn validate_tool(tool: &PluginToolSpec) -> Result<(), String> {
    if !is_snake_case(&tool.name) {
        return Err("plugin tool name must be snake_case".to_string());
    }
    if !KNOWN_PERMISSIONS.contains(&tool.permission.as_str()) {
        return Err(format!("plugin tool {} has invalid permission", tool.name));
    }
    Ok(())
}

/// 원본 `^[a-z][a-z0-9_]*$`.
fn is_snake_case(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if c.is_ascii_lowercase() => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// 원본 `isPermission` 표.
pub const KNOWN_PERMISSIONS: [&str; 8] = [
    "read",
    "write",
    "execute",
    "network",
    "interactive",
    "internal",
    "write-light",
    "execute-light",
];

/// 어댑터 설정된 플러그인 도구의 최소 권한 — 원본 `ADAPTER_MIN_PERMISSION`.
/// 외부 프로세스를 실행하는 도구가 낮은 권한으로 위장하는 것을 막는다.
pub const ADAPTER_MIN_PERMISSION: &str = "execute";

/// 매니페스트 파일 찾기 — `plugin.json` · `.claude-plugin/plugin.json` · `.codex-plugin/plugin.json` · `.claude-plugin/marketplace.json`.
pub fn find_plugin_manifest(plugin_path: &std::path::Path) -> Option<std::path::PathBuf> {
    let candidates = [
        plugin_path.join("plugin.json"),
        plugin_path.join(".claude-plugin").join("plugin.json"),
        plugin_path.join(".codex-plugin").join("plugin.json"),
        plugin_path.join(".claude-plugin").join("marketplace.json"),
    ];
    candidates.into_iter().find(|p| p.is_file())
}

fn manifest_string_list(val: Option<&Value>) -> Vec<String> {
    match val {
        Some(Value::String(s)) if !s.trim().is_empty() => vec![s.trim().to_string()],
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(|v| v.as_str().map(|s| s.trim().to_string()))
            .filter(|s| !s.is_empty())
            .collect(),
        _ => Vec::new(),
    }
}

fn safe_join_within(base: &std::path::Path, rel: &str) -> Option<std::path::PathBuf> {
    let trimmed = rel.trim();
    if trimmed.is_empty() {
        return None;
    }
    let rel_path = std::path::Path::new(trimmed);
    if rel_path.is_absolute() {
        return None;
    }
    // Windows 의 `\x`·`C:x` 는 절대 경로가 아니지만 `join` 하면 플러그인 밖을 가리킨다.
    use std::path::Component;
    if rel_path.components().any(|c| matches!(c, Component::ParentDir | Component::RootDir | Component::Prefix(_))) {
        return None;
    }
    Some(base.join(rel_path))
}

fn push_unique_existing(out: &mut Vec<String>, seen: &mut std::collections::HashSet<String>, p: &std::path::Path, expect_dir: Option<bool>) {
    let ok = match expect_dir {
        Some(true) => p.is_dir(),
        Some(false) => p.is_file(),
        None => p.exists(),
    };
    if !ok {
        return;
    }
    let canon = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let key = canon.to_string_lossy().to_lowercase();
    if seen.insert(key) {
        out.push(p.to_string_lossy().to_string());
    }
}

fn collect_manifest_assets(
    root: &std::path::Path,
    value: &Value,
    is_marketplace: bool,
    manifest: &mut PluginManifest,
) {
    let mut seen_skills = std::collections::HashSet::new();
    let mut seen_cmds = std::collections::HashSet::new();
    let mut seen_agents = std::collections::HashSet::new();
    let mut seen_mcps = std::collections::HashSet::new();

    let mut collect_one = |base: &std::path::Path, rec: &Value| {
        for rel in manifest_string_list(rec.get("skills")) {
            if let Some(p) = safe_join_within(base, &rel) {
                push_unique_existing(&mut manifest.skill_paths, &mut seen_skills, &p, None);
            }
        }
        for rel in manifest_string_list(rec.get("commands")) {
            if let Some(p) = safe_join_within(base, &rel) {
                push_unique_existing(&mut manifest.command_paths, &mut seen_cmds, &p, Some(true));
            }
        }
        for rel in manifest_string_list(rec.get("agents")) {
            if let Some(p) = safe_join_within(base, &rel) {
                push_unique_existing(&mut manifest.agent_paths, &mut seen_agents, &p, Some(true));
            }
        }
        for rel in manifest_string_list(rec.get("mcpServers")) {
            if let Some(p) = safe_join_within(base, &rel) {
                push_unique_existing(&mut manifest.mcp_config_paths, &mut seen_mcps, &p, Some(false));
            }
        }
        // 문자열 경로가 아니라 서버 정의 객체가 그대로 적힌 경우(Claude Code 플러그인 규격) — 무시하지 않고 모은다.
        if let Some(obj) = rec.get("mcpServers").filter(|v| v.as_object().is_some_and(|m| !m.is_empty())) {
            manifest.inline_mcp_servers.push(obj.clone());
        }
        push_unique_existing(&mut manifest.skill_paths, &mut seen_skills, &base.join("skills"), Some(true));
        push_unique_existing(&mut manifest.command_paths, &mut seen_cmds, &base.join("commands"), Some(true));
        push_unique_existing(&mut manifest.agent_paths, &mut seen_agents, &base.join("agents"), Some(true));
        push_unique_existing(&mut manifest.mcp_config_paths, &mut seen_mcps, &base.join(".mcp.json"), Some(false));
    };

    collect_one(root, value);

    if is_marketplace {
        if let Some(plugins) = value.get("plugins").and_then(|v| v.as_array()) {
            for entry in plugins {
                // Y-14: 객체 `source`(github 등 원격)는 받아 둔 플러그인이 아니다 — 루트로 폴백하면 설치하지 않은 항목의 자산이 읽힌다.
                let plugin_root = match entry.get("source") {
                    Some(v) => match v.as_str().and_then(|src| safe_join_within(root, src)) {
                        Some(p) => p,
                        None => continue,
                    },
                    None => root.to_path_buf(),
                };
                if !plugin_root.is_dir() {
                    continue;
                }
                collect_one(&plugin_root, entry);
                let sub_manifest = plugin_root.join(".claude-plugin").join("plugin.json");
                if let Ok(raw) = std::fs::read_to_string(&sub_manifest) {
                    if let Ok(sub_val) = serde_json::from_str::<Value>(raw.trim_start_matches('\u{feff}')) {
                        collect_one(&plugin_root, &sub_val);
                    }
                }
            }
        }
    }
}

/// 매니페스트 파일 로드 — 원본 `parsePluginManifestFile` + Claude Code `.claude-plugin/{plugin,marketplace}.json` 지원.
pub fn parse_plugin_manifest_file(manifest_path: &std::path::Path) -> Result<PluginManifest, String> {
    let raw = std::fs::read_to_string(manifest_path)
        .map_err(|e| format!("plugin manifest not found: {e}"))?;
    let value: Value =
        serde_json::from_str(raw.trim_start_matches('\u{feff}')).map_err(|e| format!("JSON 파싱 실패: {e}"))?;
    let parent_name = manifest_path
        .parent()
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let is_meta_dir = parent_name == ".codex-plugin" || parent_name == ".claude-plugin";
    let is_claude_meta = is_meta_dir;
    let is_marketplace = manifest_path
        .file_name()
        .and_then(|n| n.to_str())
        .map(|n| n.eq_ignore_ascii_case("marketplace.json"))
        .unwrap_or(false);
    let mut manifest = parse_manifest_value_with_ctx(&value, is_claude_meta, is_marketplace)?;
    let root = if is_meta_dir {
        manifest_path.parent().and_then(|p| p.parent()).map(|p| p.to_path_buf())
    } else {
        manifest_path.parent().map(|p| p.to_path_buf())
    };
    if let Some(root_dir) = root {
        manifest.root_directory = Some(root_dir.to_string_lossy().to_string());
        let treat_as_marketplace =
            is_marketplace || manifest.instruction_addon.as_deref() == Some("claude-marketplace");
        collect_manifest_assets(&root_dir, &value, treat_as_marketplace, &mut manifest);
    }
    Ok(manifest)
}

/// 플러그인 로더 — 원본 `PluginLoader`. 경로를 순회하며 각각의 manifest 를 찾고
/// 도구 이름 충돌을 감지한다. 한 플러그인의 실패가 다른 플러그인 로드를 막지 않는다
/// (개별 격리), 충돌은 로드 순서대로 누적되는 전역 Set 기준 — 먼저 로드된 플러그인이 선점한다.
#[derive(Debug, Clone, Default)]
pub struct PluginLoader {
    tool_names: std::collections::HashSet<String>,
}

/// 로드 결과 — 원본 `PluginLoadResult`.
#[derive(Debug, Clone, serde::Serialize)]
pub struct PluginLoadResult {
    pub loaded: Vec<PluginManifest>,
    pub diagnostics: Vec<String>,
}

impl PluginLoader {
    pub fn new() -> Self {
        PluginLoader::default()
    }

    /// `paths` 는 플러그인 디렉터리 목록 (원본 `load(paths)`).
    pub fn load(&mut self, paths: &[std::path::PathBuf]) -> PluginLoadResult {
        let mut loaded = Vec::new();
        let mut diagnostics = Vec::new();
        for path in paths {
            // 개별 격리 — 한 플러그인의 실패가 나머지를 막지 않는다.
            let result = (|| -> Result<PluginManifest, String> {
                let manifest_path = find_plugin_manifest(path).ok_or("plugin manifest not found")?;
                parse_plugin_manifest_file(&manifest_path)
            })();
            match result {
                Ok(m) => {
                    let mut collision: Option<String> = None;
                    for tool in &m.tools {
                        if !self.tool_names.insert(tool.name.clone()) {
                            collision = Some(format!("Tool collision: {}", tool.name));
                            break;
                        }
                    }
                    match collision {
                        Some(c) => diagnostics.push(format!("{}: {c}", path.display())),
                        None => loaded.push(m),
                    }
                }
                Err(e) => diagnostics.push(format!("{}: {e}", path.display())),
            }
        }
        PluginLoadResult { loaded, diagnostics }
    }
}

/// 플러그인 샌드박스 — 원본 `PluginSandbox`. 어댑터 없으면 아무것도 실행하지 않고
/// `adapter_disabled` 상태만 반환; 있으면 자식 프로세스에 요청 JSON 을 stdin 으로 쓰고
/// stdout JSON 응답을 받는다 (execFile — shell:false, 기본 30초/4MB).
pub struct PluginSandbox {
    pub plugin: PluginManifest,
}

/// 샌드박스 결과 — 원본 `PluginSandboxResult`.
#[derive(Debug, Clone, serde::Serialize)]
pub struct PluginSandboxResult {
    pub plugin_id: String,
    pub tool: String,
    pub input: Value,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
}

const DEFAULT_ADAPTER_TIMEOUT_MS: u64 = 30_000;
const ADAPTER_MAX_BUFFER: usize = 4 * 1024 * 1024;

impl PluginSandbox {
    pub fn new(plugin: &PluginManifest) -> Self {
        PluginSandbox { plugin: plugin.clone() }
    }

    /// 원본 `execute` — manifest 에 없는 tool 이면 throw; 어댑터 없으면 adapter_disabled.
    pub fn execute(&mut self, tool: &str, input: &Value) -> Result<PluginSandboxResult, String> {
        if !self.plugin.tools.iter().any(|spec| spec.name == tool) {
            return Err(format!("Plugin tool not found: {tool}"));
        }
        let adapter = match &self.plugin.adapter {
            Some(a) => a,
            None => {
                // 어댑터 없는 플러그인은 도구 카탈로그만 노출하고 아무것도 실행하지 않는다.
                return Ok(PluginSandboxResult {
                    plugin_id: self.plugin.id.clone(),
                    tool: tool.to_string(),
                    input: input.clone(),
                    message: "Plugin sandbox accepted the call; executable adapters are disabled by default.".to_string(),
                    output: None,
                    status: Some("adapter_disabled".to_string()),
                });
            }
        };
        let output = run_stdio_adapter(adapter, self.plugin.root_directory.as_deref(), input, &self.plugin.id, tool)?;
        Ok(PluginSandboxResult {
            plugin_id: self.plugin.id.clone(),
            tool: tool.to_string(),
            input: input.clone(),
            message: "Plugin adapter completed.".to_string(),
            output: Some(output),
            status: None,
        })
    }
}

fn resolve_plugin_variable(text: &str, root: &Path) -> String {
    text.replace("${CLAUDE_PLUGIN_ROOT}", &root.to_string_lossy())
}

/// `${CLAUDE_PLUGIN_ROOT}` 를 풀고, 플러그인 폴더에 실제로 있는 상대 경로 파일은 절대 경로로 바꾼다.
fn resolve_plugin_path(text: &str, root: &Path) -> String {
    let text = resolve_plugin_variable(text, root);
    let path = Path::new(&text);
    if !text.starts_with('-') && path.is_relative() && root.join(path).is_file() {
        return root.join(path).to_string_lossy().into_owned();
    }
    text
}

/// 어댑터 명령 — 경로 구분자가 있으면(절대 경로 제외) 늘 플러그인 폴더 기준이다: 파일이 없다고 그대로 두면 작업 폴더의
/// 같은 이름이 실행된다(T10). `npx` 같은 이름은 PATH 에서 찾는다.
fn adapter_command(command: &str, root: &Path) -> String {
    let command = resolve_plugin_variable(command, root);
    if !command.contains(['/', '\\']) {
        return command;
    }
    let path = root.join(&command).to_string_lossy().into_owned();
    if !cfg!(windows) {
        return path;
    }
    let beside = |path: &str, suffix: &str| Some(format!("{path}{suffix}")).filter(|p| Path::new(p).is_file());
    // Windows 는 `.exe` 로 끝나지 않는 경로에 `.exe` 를 덧붙인 파일부터 실행한다(`server-1.2` → `server-1.2.exe`).
    let started = |path: &str| if path.to_ascii_lowercase().ends_with(".exe") { None } else { beside(path, ".exe") };
    if let Some(exe) = started(&path) {
        return exe;
    }
    // 확장자가 없으면 `bin/server` 옆의 `server.cmd` 도 찾는다 — 그 이름에도 같은 규칙이 걸린다(`server.cmd.exe`).
    if Path::new(&path).extension().is_none() {
        if let Some(script) = beside(&path, ".cmd").or_else(|| beside(&path, ".bat")) {
            return started(&script).unwrap_or(script);
        }
    }
    path
}

/// 실제로 실행할 명령과 인자 — 실행과 승인 지문(`workspace_exec::plugin_item`)이 같은 파일을 보게 한 곳에서 푼다.
/// AG-01: 상대 경로는 플러그인 폴더 기준이다 — 그대로 두면 작업 폴더의 같은 이름 파일이 실행된다.
pub(crate) fn adapter_invocation(adapter: &PluginAdapterConfig, root: Option<&str>) -> (String, Vec<String>) {
    match root.filter(|r| !r.is_empty()).map(Path::new) {
        // 명령은 경로 구분자가 있을 때만 경로로 본다 — `node` 같은 이름은 PATH 에서 찾는다.
        Some(root) => (
            adapter_command(&adapter.command, root),
            adapter.args.iter().map(|a| resolve_plugin_path(a, root)).collect(),
        ),
        None => (adapter.command.clone(), adapter.args.clone()),
    }
}

/// 원본 `runStdioAdapter` — 요청 `{plugin, tool, input}` 을 stdin 에 JSON 으로 쓰고
/// 종료를 기다린다. stdout 가 JSON(StdioResponse) 이 아니면 non-JSON 에러,
/// `{ok:false}` 또는 error 문자열이면 그 메시지로 실패, 그 외에는 `parsed.result`.
/// stdin 실패 시 SIGTERM. (Rust: execFile 동등 — std::process + 파이프, timeout 은 파싱만 강제 안 함)
fn run_stdio_adapter(
    adapter: &PluginAdapterConfig,
    root: Option<&str>,
    input: &Value,
    plugin_id: &str,
    tool: &str,
) -> Result<Value, String> {
    use std::io::Write;
    let (command, args) = adapter_invocation(adapter, root);
    let mut cmd = std::process::Command::new(command);
    // 작업 폴더(cwd)는 바꾸지 않는다.
    cmd.args(args);
    if let Some(root) = root.filter(|r| !r.is_empty()) {
        cmd.env("CLAUDE_PLUGIN_ROOT", root);
    }
    cmd.stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped());
    // 사용자 보고(2026-12-03): 콘솔 서브시스템 플러그인 어댑터를 띄울 때 창이 깜빡였다 —
    // `safe_git.rs`·`lsp.rs` 등과 같은 관례로 숨긴다.
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = cmd.spawn().map_err(|e| format!("Plugin adapter failed: {e}"))?;
    let request = serde_json::json!({ "plugin": plugin_id, "tool": tool, "input": input });
    let line = format!("{}\n", request);
    // R-01: 요청 쓰기와 출력 읽기를 서로 다른 스레드에서 동시에 한다 — 어댑터가 stdin 을 다 읽기 전에 많은 출력을 내도
    // 파이프 두 개가 서로 기다리며 멈추지 않는다. 쓰기가 끝나면 stdin 을 닫아 EOF 를 알린다(어댑터가 EOF 까지 읽는다).
    let stdin = child.stdin.take().ok_or("Plugin adapter has no stdin")?;
    let writer = std::thread::spawn(move || {
        let mut stdin = stdin;
        let _ = stdin.write_all(line.as_bytes()).and_then(|_| stdin.flush());
        // 어댑터가 일찍 끝나 파이프가 닫힌 쓰기 오류는 무시한다 — 결과는 출력과 종료로 판단한다.
    });
    let stdout_pipe = child.stdout.take().ok_or("Plugin adapter has no stdout")?;
    // 출력은 상한까지만 읽는다 — 끝없이 쏟는 어댑터가 메모리를 채우지 못한다.
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        use std::io::Read;
        let mut buf = Vec::new();
        let result = stdout_pipe.take(ADAPTER_MAX_BUFFER as u64 + 1).read_to_end(&mut buf).map(|_| buf);
        let _ = tx.send(result);
    });
    // 어댑터 설정의 `timeoutMs` 를 쓴다(없으면 기본값).
    let timeout_ms = adapter.timeout_ms.unwrap_or(DEFAULT_ADAPTER_TIMEOUT_MS);
    let child_id = child.id();
    let raw = match rx.recv_timeout(std::time::Duration::from_millis(timeout_ms)) {
        Ok(result) => result,
        Err(_) => {
            crate::tools::kill_process_tree(child_id);
            let _ = child.kill();
            let _ = child.wait();
            let _ = writer.join();
            return Err(format!("Plugin adapter timed out after {timeout_ms}ms"));
        }
    };
    let raw = match raw {
        Ok(raw) if raw.len() <= ADAPTER_MAX_BUFFER => raw,
        Ok(_) => {
            crate::tools::kill_process_tree(child_id);
            let _ = child.kill();
            let _ = child.wait();
            let _ = writer.join();
            return Err("Plugin adapter output exceeded max buffer".to_string());
        }
        Err(e) => {
            let _ = child.kill();
            let _ = child.wait();
            let _ = writer.join();
            return Err(format!("Plugin adapter failed: {e}"));
        }
    };
    // 출력이 닫혔다 — 종료도 기다린다(출력을 닫고도 안 끝나는 어댑터는 같은 시간 상한으로 끊는다).
    let waited = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if waited.elapsed() < std::time::Duration::from_millis(timeout_ms) => {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            _ => {
                crate::tools::kill_process_tree(child_id);
                let _ = child.kill();
                let _ = child.wait();
                let _ = writer.join();
                return Err(format!("Plugin adapter timed out after {timeout_ms}ms"));
            }
        }
    }
    let _ = writer.join();
    let stdout = String::from_utf8_lossy(&raw).trim().to_string();
    let parsed: Value = serde_json::from_str(&stdout)
        .map_err(|e| format!("Plugin adapter returned non-JSON output: {e}"))?;
    if parsed.get("ok").and_then(|v| v.as_bool()) == Some(false) || parsed.get("error").is_some() {
        let err = parsed
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("Plugin adapter reported failure");
        return Err(format!("Plugin adapter failed: {err}"));
    }
    Ok(parsed.get("result").cloned().unwrap_or(Value::Null))
}

/// 플러그인 도구 → 런타임 도구 변환 — 원본 `createPluginTools`. 어댑터 설정 플러그인의
/// 도구는 manifest 가 낮은 권한을 선언해도 최소 `execute` 로 강제 격상된다.
#[derive(Debug, Clone, serde::Serialize)]
pub struct PluginTool {
    pub plugin: PluginSummary,
    pub spec: PluginToolSpec,
    /// 실행 라우팅용 — 샌드박스는 매니페스트 전체(adapter) 를 봐야 한다.
    #[serde(skip)]
    pub manifest: PluginManifest,
}

/// 원본 `pluginSummary` — `{id, name, version}` 만.
#[derive(Debug, Clone, serde::Serialize)]
pub struct PluginSummary {
    pub id: String,
    pub name: String,
    pub version: String,
}

pub fn create_plugin_tools(result: &PluginLoadResult) -> Vec<PluginTool> {
    let mut out = Vec::new();
    for plugin in &result.loaded {
        for tool in &plugin.tools {
            let mut spec = tool.clone();
            if plugin.adapter.is_some() && !is_min_or_above(&spec.permission) {
                spec.permission = ADAPTER_MIN_PERMISSION.to_string();
            }
            out.push(PluginTool {
                plugin: PluginSummary {
                    id: plugin.id.clone(),
                    name: plugin.name.clone(),
                    version: plugin.version.clone(),
                },
                spec,
                manifest: plugin.clone(),
            });
        }
    }
    out
}

/// 이미 `execute` 이상의 실행 권한인가 — 어댑터 플러그인의 권한 격상 판단.
/// Y-03: 표 순서 비교(`internal`·`interactive` 가 `execute` 뒤라 "이상"으로 읽히고 모르는 값도 통과)를 버리고 **실행 권한 두 가지만**
/// 인정한다. `internal` 은 정책이 묻지 않고 허용(`permissions.rs`)하고 `interactive` 는 실행 권한이 아니므로, 외부 프로세스를 띄우는
/// 어댑터 도구가 그렇게 선언해도 `execute` 로 올려 모드·승인 규칙을 그대로 받게 한다.
fn is_min_or_above(permission: &str) -> bool {
    matches!(permission, "execute" | "network")
}

/// 플러그인 도구 실행 — 원본 `createPluginTools` 의 execute: 샌드박스를 호출하고
/// 결과를 `{plugin, tool, input, output, message}` 로 포장. 예외는 잡아서 ok:false.
pub fn execute_plugin_tool(plugin: &PluginManifest, tool: &str, input: &Value) -> (bool, Value) {
    let summary = PluginSummary {
        id: plugin.id.clone(),
        name: plugin.name.clone(),
        version: plugin.version.clone(),
    };
    match PluginSandbox::new(plugin).execute(tool, input) {
        Ok(r) => {
            let ok = r.status.as_deref() != Some("adapter_disabled");
            (
                ok,
                serde_json::json!({
                    "plugin": summary,
                    "tool": r.tool,
                    "input": r.input,
                    "output": r.output,
                    "message": r.message,
                }),
            )
        }
        Err(e) => (false, serde_json::json!({ "plugin": summary, "tool": tool, "error": e })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_manifest() {
        let raw = r#"{
            "id": "my-plugin",
            "name": "my-plugin",
            "version": "1.2.0",
            "description": "does things",
            "tools": [{ "name": "alpha_tool", "description": "d", "permission": "read" }],
            "adapter": { "type": "stdio", "command": "node", "args": ["server.js"] }
        }"#;
        let m = parse_manifest(raw).unwrap();
        assert_eq!(m.name, "my-plugin");
        assert_eq!(m.version, "1.2.0");
        assert_eq!(m.tools.len(), 1);
        assert_eq!(m.tools[0].name, "alpha_tool");
        assert!(m.adapter.is_some());
    }

    #[test]
    fn rejects_missing_fields_and_bad_json() {
        // id/name/version 은 필수 (원본 규칙).
        assert!(parse_manifest(r#"{ "id": "x", "name": "x" }"#).is_err());
        assert!(parse_manifest(r#"{ "id": "x", "version": "1.0" }"#).is_err());
        assert!(parse_manifest(r#"{ "name": "x", "version": "1.0" }"#).is_err());
        assert!(parse_manifest("not json").is_err());
        // 도구 이름은 snake_case.
        assert!(parse_manifest(
            r#"{ "id":"x","name":"x","version":"1","tools":[{"name":"Bad-Name","description":"d","permission":"read"}] }"#
        )
        .is_err());
        // 알 수 없는 permission.
        assert!(parse_manifest(
            r#"{ "id":"x","name":"x","version":"1","tools":[{"name":"ok_name","description":"d","permission":"bogus"}] }"#
        )
        .is_err());
        // 어댑터는 stdio + command 필수.
        assert!(parse_manifest(
            r#"{ "id":"x","name":"x","version":"1","adapter":{"type":"http","command":"c"} }"#
        )
        .is_err());
        assert!(parse_manifest(
            r#"{ "id":"x","name":"x","version":"1","adapter":{"type":"stdio"} }"#
        )
        .is_err());
        // 예약 메타데이터 — 일반 플러그인에서 있으면 에러.
        assert!(parse_manifest(r#"{ "id":"x","name":"x","version":"1","rootDirectory":"/a" }"#).is_err());
    }

    /// Ponytail instruction-only 경로 — name=ponytail & id 없으면 instructionAddon 으로 허용.
    #[test]
    fn ponytail_instruction_only() {
        let m = parse_manifest(r#"{ "name": "ponytail" }"#).unwrap();
        assert_eq!(m.instruction_addon.as_deref(), Some("ponytail"));
        assert_eq!(m.version, "unversioned");
        // tools/adapter 가 있으면 에러 (instructions only).
        assert!(parse_manifest(r#"{ "name": "ponytail", "tools": [] }"#).is_err());
    }

    /// 로더 — 원본 규칙: 개별 격리, 충돌은 전역 Set 기준 (먼저 로드된 플러그인 선점).
    #[test]
    fn loader_isolates_failures_and_detects_collision() {
        let root = std::env::temp_dir().join(format!("connect-p6-{}", uuid::Uuid::new_v4()));
        let mk = |dir: &str, files: &[(&str, &str)]| {
            let d = root.join(dir);
            std::fs::create_dir_all(&d).unwrap();
            for (name, content) in files {
                let p = d.join(name);
                std::fs::create_dir_all(p.parent().unwrap()).unwrap();
                std::fs::write(&p, content).unwrap();
            }
            d
        };
        mk(
            "p1",
            &[(
                "plugin.json",
                r#"{ "id":"p1","name":"p1","version":"1.0.0","tools":[{"name":"tool_a","description":"d","permission":"read"}] }"#,
            )],
        );
        mk(
            "p2",
            &[(
                "plugin.json",
                r#"{ "id":"p2","name":"p2","version":"1.0.0","tools":[{"name":"tool_a","description":"d","permission":"read"}] }"#,
            )],
        );
        mk("p3", &[]); // manifest 없음 — 파이어만 진단에 남는다.
        mk(
            "p4",
            &[
                (
                    ".codex-plugin/plugin.json",
                    r#"{ "id":"p4","name":"p4","version":"1.0.0","tools":[{"name":"tool_b","description":"d","permission":"read"}] }"#,
                ),
                ("README.md", "x"),
            ],
        );
        let paths: Vec<std::path::PathBuf> =
            vec!["p1", "p2", "p3", "p4"].iter().map(|d| root.join(d)).collect();
        let r = PluginLoader::new().load(&paths);
        // p1 선점 + p4 (.codex-plugin 경로) 로드; p2 충돌; p3 manifest 없음.
        assert_eq!(r.loaded.len(), 2, "p1·p4 만 로드돼야 한다");
        assert_eq!(r.loaded[0].id, "p1");
        assert_eq!(r.loaded[1].id, "p4");
        assert_eq!(r.diagnostics.len(), 2);
        assert!(r
            .diagnostics
            .iter()
            .any(|d| d.contains("p2") && d.contains("Tool collision: tool_a")));
        assert!(r
            .diagnostics
            .iter()
            .any(|d| d.contains("p3") && d.contains("plugin manifest not found")));
        // 도구 → 런타임 도구 변환 (원본 createPluginTools).
        let tools = create_plugin_tools(&r);
        assert_eq!(tools.len(), 2);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 어댑터 설정 플러그인의 도구는 최소 execute 로 강제 격상된다 (원본 ADAPTER_MIN_PERMISSION).
    #[test]
    fn adapter_plugins_are_promoted_to_execute() {
        let root = std::env::temp_dir().join(format!("connect-p6b-{}", uuid::Uuid::new_v4()));
        let d = root.join("p");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(
            d.join("plugin.json"),
            r#"{ "id":"p","name":"p","version":"1.0.0","tools":[{"name":"low_tool","description":"d","permission":"read"}],"adapter":{"type":"stdio","command":"cmd"} }"#,
        )
        .unwrap();
        let r = PluginLoader::new().load(&[d]);
        let tools = create_plugin_tools(&r);
        assert_eq!(tools[0].spec.permission, "execute", "read 로 위장하면 안 된다");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 샌드박스 — 어댑터 없으면 아무것도 실행하지 않고 adapter_disabled 만.
    #[test]
    fn sandbox_without_adapter_reports_disabled() {
        let m = parse_manifest(
            r#"{ "id":"p","name":"p","version":"1.0.0","tools":[{"name":"t1","description":"d","permission":"read"}] }"#,
        )
        .unwrap();
        let (ok, out) = execute_plugin_tool(&m, "t1", &serde_json::json!({ "a": 1 }));
        assert!(!ok, "adapter_disabled 는 ok:false 로 번역된다");
        assert!(out["message"]
            .as_str()
            .unwrap_or("")
            .contains("adapters are disabled"));
        assert_eq!(out["plugin"]["id"], "p");
        // manifest 에 없는 tool 은 throw → 잡아서 ok:false (예외가 상위로 전파되지 않음).
        let (ok2, _) = execute_plugin_tool(&m, "nope", &serde_json::json!({}));
        assert!(!ok2);
    }

    /// 어댑터 응답이 non-JSON 이거나 ok:false 면 reject — 원본 규칙. Windows 는 cmd.exe /C 로 감싼다.
    #[test]
    fn sandbox_adapter_reports_errors() {
        let (cmd, arg, script) = if cfg!(windows) {
            ("cmd.exe", "/C", "@echo off\r\necho not json\r\n")
        } else {
            ("sh", "-c", "echo 'not json'")
        };
        let script_file = std::env::temp_dir().join(format!("connect-p6c-{}.bat", uuid::Uuid::new_v4()));
        std::fs::write(&script_file, script).unwrap();
        // JSON 안의 역슬래시는 이스케이프라서 두 개로.
        let sp = script_file.display().to_string().replace('\\', "\\\\");
        let m = parse_manifest(&format!(
            "{{ \"id\":\"p\",\"name\":\"p\",\"version\":\"1.0.0\",\"tools\":[{{\"name\":\"t1\",\"description\":\"d\",\"permission\":\"execute\"}}],\"adapter\":{{\"type\":\"stdio\",\"command\":\"{cmd}\",\"args\":[\"{arg}\",\"{sp}\"] }} }}"
        ))
        .unwrap();
        let (ok, out) = execute_plugin_tool(&m, "t1", &serde_json::json!({}));
        assert!(!ok, "non-JSON 출력은 ok:false");
        assert!(out["error"]
            .as_str()
            .unwrap_or("")
            .contains("non-JSON output"));
        let _ = std::fs::remove_file(&script_file);
    }

    /// 어댑터 정상 실행 — stdin 에 요청 JSON, stdout JSON 의 result 를 포장 (원본 규칙).
    #[test]
    fn sandbox_adapter_runs_stdio_command() {
        let (cmd, arg, script) = if cfg!(windows) {
            ("cmd.exe", "/C", "@echo off\r\necho {\"ok\":true,\"result\":{\"ran\":true}}\r\n")
        } else {
            ("sh", "-c", "cat >/dev/null; echo '{\"ok\":true,\"result\":{\"ran\":true}}'")
        };
        let script_file = std::env::temp_dir().join(format!("connect-p6d-{}.bat", uuid::Uuid::new_v4()));
        std::fs::write(&script_file, script).unwrap();
        let sp = script_file.display().to_string().replace('\\', "\\\\");
        let m = parse_manifest(&format!(
            "{{ \"id\":\"p\",\"name\":\"p\",\"version\":\"1.0.0\",\"tools\":[{{\"name\":\"t1\",\"description\":\"d\",\"permission\":\"execute\"}}],\"adapter\":{{\"type\":\"stdio\",\"command\":\"{cmd}\",\"args\":[\"{arg}\",\"{sp}\"] }} }}"
        ))
        .unwrap();
        let (ok, out) = execute_plugin_tool(&m, "t1", &serde_json::json!({ "q": 1 }));
        assert!(ok, "어댑터 실행 결과: {out}");
        assert_eq!(out["output"], serde_json::json!({ "ran": true }));
        assert_eq!(out["message"], "Plugin adapter completed.");
        assert_eq!(out["input"], serde_json::json!({ "q": 1 }));
        let _ = std::fs::remove_file(&script_file);
    }

    /// T10: 구분자가 있는 상대 명령은 파일이 없어도 플러그인 폴더에 묶고, 확장자를 뺀 이름은 `.cmd` 를 찾는다. 이름만 쓰면 PATH.
    #[test]
    fn t10_a_relative_adapter_command_is_bound_to_the_plugin_folder() {
        let root = std::env::temp_dir().join(format!("connect-plugin-t10-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("bin")).unwrap();
        // 확장자 없는 이름으로 부른다 — Windows 는 옆의 `server.cmd` 를 실행해야 한다.
        if cfg!(windows) {
            std::fs::write(root.join("bin").join("server.cmd"), "@echo off\r\necho {\"result\":\"from plugin\"}\r\n").unwrap();
            std::fs::write(root.join("bin").join("server"), "#!/bin/sh\n").unwrap();
        } else {
            let script = root.join("bin").join("server");
            std::fs::write(&script, "#!/bin/sh\necho '{\"result\":\"from plugin\"}'\n").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        let manifest = PluginManifest {
            id: "p".into(),
            name: "p".into(),
            version: "1".into(),
            tools: vec![PluginToolSpec { name: "run".into(), description: String::new(), permission: "execute".into() }],
            adapter: Some(PluginAdapterConfig { r#type: "stdio".into(), command: "./bin/server".into(), args: Vec::new(), timeout_ms: Some(60_000) }),
            root_directory: Some(root.to_string_lossy().into_owned()),
            ..Default::default()
        };
        let (ok, result) = execute_plugin_tool(&manifest, "run", &serde_json::json!({}));
        assert!(ok, "{result}");
        assert_eq!(result["output"], "from plugin");
        // 플러그인 폴더에 없는 파일도 작업 폴더가 아니라 플러그인 폴더에서 찾는다. 이름만 쓰면 PATH.
        assert_eq!(adapter_command("./bin/missing", &root), root.join("./bin/missing").to_string_lossy());
        assert_eq!(adapter_command("scripts/x.js", &root), root.join("scripts/x.js").to_string_lossy());
        assert_eq!(adapter_command("npx", &root), "npx");
        let absolute = std::env::temp_dir().join("tool.exe").to_string_lossy().into_owned();
        assert_eq!(adapter_command(&absolute, &root), absolute);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// T4: 승인 지문이 보는 파일은 Windows 가 실제로 실행하는 파일이다 — 옆에 `.exe` 를 덧붙인 파일이 있으면 그것이다.
    #[cfg(windows)]
    #[test]
    fn t4_the_command_is_the_file_windows_really_starts() {
        let root = std::env::temp_dir().join(format!("connect-plugin-t4-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("bin")).unwrap();
        for name in ["server-1.2.exe", "run.cmd", "run.cmd.exe", "plain.cmd", "tool.bat", "both.exe", "both.cmd", "alone.cmd.exe"] {
            std::fs::write(root.join("bin").join(name), "x").unwrap();
        }
        for (command, started) in [
            ("./bin/server-1.2", "./bin/server-1.2.exe"),
            ("./bin/server-1.2.exe", "./bin/server-1.2.exe"),
            ("./bin/run.cmd", "./bin/run.cmd.exe"),
            ("./bin/run", "./bin/run.cmd.exe"),
            ("./bin/both", "./bin/both.exe"),
            ("./bin/alone", "./bin/alone"),
            ("./bin/plain.cmd", "./bin/plain.cmd"),
            ("./bin/tool", "./bin/tool.bat"),
        ] {
            assert_eq!(adapter_command(command, &root), root.join(started).to_string_lossy(), "{command}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// AG-01: 상대 경로 스크립트와 `${CLAUDE_PLUGIN_ROOT}` 는 플러그인 폴더를 가리킨다 — 실행 중인 작업 폴더가 아니다.
    #[test]
    fn ag01_adapter_scripts_resolve_inside_the_plugin_folder() {
        let root = std::env::temp_dir().join(format!("connect-plugin-root-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("bin")).unwrap();
        let name = if cfg!(windows) { "ag01-run.ps1" } else { "ag01-run.sh" };
        let script = if cfg!(windows) { "Write-Output '{\"result\":\"from plugin\"}'\n" } else { "echo '{\"result\":\"from plugin\"}'\n" };
        std::fs::write(root.join("bin").join(name), script).unwrap();
        for arg in [format!("bin/{name}"), format!("${{CLAUDE_PLUGIN_ROOT}}/bin/{name}")] {
            let (command, mut args) = if cfg!(windows) {
                let flags = ["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"];
                (crate::tools::windows_powershell().display().to_string(), flags.map(String::from).to_vec())
            } else {
                ("sh".to_string(), Vec::new())
            };
            args.push(arg.clone());
            let manifest = PluginManifest {
                id: "p".into(),
                name: "p".into(),
                version: "1".into(),
                tools: vec![PluginToolSpec { name: "run".into(), description: String::new(), permission: "execute".into() }],
                adapter: Some(PluginAdapterConfig { r#type: "stdio".into(), command, args, timeout_ms: Some(60_000) }),
                root_directory: Some(root.to_string_lossy().into_owned()),
                ..Default::default()
            };
            let (ok, result) = execute_plugin_tool(&manifest, "run", &serde_json::json!({}));
            assert!(ok, "{arg}: {result}");
            assert_eq!(result["output"], "from plugin", "{arg}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// R-01 시험 보조 — 셸 한 줄을 어댑터로 쓰는 매니페스트. `timeout_ms` 가 있으면 `timeoutMs` 로 넣는다.
    fn shell_adapter_manifest(line: &str, timeout_ms: Option<u64>) -> PluginManifest {
        let (cmd, args) = if cfg!(windows) {
            (crate::tools::windows_powershell().display().to_string(), serde_json::json!(["-NoProfile", "-Command", line]))
        } else {
            ("sh".to_string(), serde_json::json!(["-c", line]))
        };
        let mut adapter = serde_json::json!({ "type": "stdio", "command": cmd, "args": args });
        if let Some(t) = timeout_ms {
            adapter["timeoutMs"] = serde_json::json!(t);
        }
        let manifest = serde_json::json!({
            "id": "p", "name": "p", "version": "1.0.0",
            "tools": [{ "name": "t1", "description": "d", "permission": "execute" }],
            "adapter": adapter,
        });
        parse_manifest(&manifest.to_string()).unwrap()
    }

    /// R-01: 어댑터가 요청(큰 입력)을 읽지 않고 먼저 끝나도 쓰기 오류로 실패하지 않고 출력으로 판단한다.
    #[test]
    fn adapter_that_ignores_a_large_request_still_succeeds() {
        let line = if cfg!(windows) { "Write-Output '{\"ok\":true,\"result\":{\"ran\":true}}'" } else { "echo '{\"ok\":true,\"result\":{\"ran\":true}}'" };
        let m = shell_adapter_manifest(line, None);
        let big = "x".repeat(300_000);
        let (ok, out) = execute_plugin_tool(&m, "t1", &serde_json::json!({ "q": big }));
        assert!(ok, "{out}");
        assert_eq!(out["output"], serde_json::json!({ "ran": true }));
    }

    /// R-01: 상한(4MiB)을 넘게 쏟는 어댑터는 메모리에 다 쌓지 않고 잘라 실패시킨다.
    #[test]
    fn adapter_output_over_the_limit_fails_without_buffering_it_all() {
        let line = if cfg!(windows) {
            "$s = 'x' * 1048576; for ($i = 0; $i -lt 40; $i++) { [Console]::Out.Write($s) }"
        } else {
            "head -c 41943040 /dev/zero | tr '\\0' x"
        };
        let m = shell_adapter_manifest(line, Some(20_000));
        let started = std::time::Instant::now();
        let (ok, out) = execute_plugin_tool(&m, "t1", &serde_json::json!({}));
        assert!(!ok);
        assert!(out["error"].as_str().unwrap_or("").contains("exceeded max buffer"), "{out}");
        assert!(started.elapsed() < std::time::Duration::from_secs(15), "{:?}", started.elapsed());
    }

    /// R-01: 어댑터 설정의 `timeoutMs` 를 실제로 쓴다(예전엔 항상 30초).
    #[test]
    fn adapter_timeout_ms_is_honored() {
        let line = if cfg!(windows) { "Start-Sleep -Seconds 20" } else { "sleep 20" };
        let m = shell_adapter_manifest(line, Some(400));
        let started = std::time::Instant::now();
        let (ok, out) = execute_plugin_tool(&m, "t1", &serde_json::json!({}));
        assert!(!ok);
        assert!(out["error"].as_str().unwrap_or("").contains("timed out after 400ms"), "{out}");
        assert!(started.elapsed() < std::time::Duration::from_secs(10), "{:?}", started.elapsed());
    }

    /// Claude Code 마켓플레이스 저장소(`.claude-plugin/marketplace.json`, 예: `skills-main`) 및
    /// Claude Code 플러그인(`.claude-plugin/plugin.json`)이 `PluginLoader` 를 통해 정상 로드되고
    /// `skill_paths` / `command_paths` / `agent_paths` / `mcp_config_paths` 를 수집하는지 검증.
    #[test]
    fn loader_accepts_claude_marketplace_and_plugin_manifests() {
        let base = std::env::temp_dir().join(format!("connect-claude-plug-{}", uuid::Uuid::new_v4()));
        // 1. skills-main 스타일: `.claude-plugin/marketplace.json` 만 존재 (plugin.json 없음)
        let mkt = base.join("skills-main");
        std::fs::create_dir_all(mkt.join(".claude-plugin")).unwrap();
        std::fs::create_dir_all(mkt.join("skills").join("pdf")).unwrap();
        std::fs::create_dir_all(mkt.join("skills").join("xlsx")).unwrap();
        std::fs::write(
            mkt.join(".claude-plugin").join("marketplace.json"),
            r#"{
              "name": "anthropic-agent-skills",
              "metadata": { "description": "Example skills", "version": "1.0.0" },
              "plugins": [
                {
                  "name": "document-skills",
                  "source": "./",
                  "skills": ["./skills/pdf", "./skills/xlsx"]
                }
              ]
            }"#,
        )
        .unwrap();
        std::fs::write(
            mkt.join("skills").join("pdf").join("SKILL.md"),
            "---\nname: pdf\ndescription: PDF processing\n---\nHandle PDF files.",
        )
        .unwrap();
        std::fs::write(
            mkt.join("skills").join("xlsx").join("SKILL.md"),
            "---\nname: xlsx\ndescription: Excel spreadsheets\n---\nHandle XLSX files.",
        )
        .unwrap();

        // 2. Claude Code `.claude-plugin/plugin.json` (id 없음, mcpServers 가 문자열 경로)
        let cplug = base.join("my-claude-plugin");
        std::fs::create_dir_all(cplug.join(".claude-plugin")).unwrap();
        std::fs::create_dir_all(cplug.join("skills").join("review")).unwrap();
        std::fs::create_dir_all(cplug.join("commands")).unwrap();
        std::fs::create_dir_all(cplug.join("agents")).unwrap();
        std::fs::write(
            cplug.join(".claude-plugin").join("plugin.json"),
            r#"{
              "name": "my-claude-plugin",
              "version": "2.1.0",
              "description": "Custom Claude plugin",
              "skills": ["./skills/review/"],
              "commands": "./commands/",
              "agents": "./agents/",
              "mcpServers": "./.mcp.json"
            }"#,
        )
        .unwrap();
        std::fs::write(
            cplug.join(".mcp.json"),
            r#"{"mcpServers":{"demo":{"command":"node","args":["${CLAUDE_PLUGIN_ROOT}/srv.js"]}}}"#,
        )
        .unwrap();
        std::fs::write(
            cplug.join("skills").join("review").join("SKILL.md"),
            "---\nname: code-review\ndescription: Review code\n---\nCheck diffs carefully.",
        )
        .unwrap();

        let mut loader = PluginLoader::new();
        let res = loader.load(&[mkt.clone(), cplug.clone()]);
        assert!(res.diagnostics.is_empty(), "진단 없어야 함: {:?}", res.diagnostics);
        assert_eq!(res.loaded.len(), 2);

        let mkt_m = res.loaded.iter().find(|p| p.name == "anthropic-agent-skills").unwrap();
        assert_eq!(mkt_m.instruction_addon.as_deref(), Some("claude-marketplace"));
        assert!(!mkt_m.skill_paths.is_empty());

        let plug_m = res.loaded.iter().find(|p| p.name == "my-claude-plugin").unwrap();
        assert_eq!(plug_m.instruction_addon.as_deref(), Some("claude-plugin"));
        assert_eq!(plug_m.version, "2.1.0");
        assert!(!plug_m.skill_paths.is_empty());
        assert!(!plug_m.command_paths.is_empty());
        assert!(!plug_m.agent_paths.is_empty());
        assert_eq!(plug_m.mcp_config_paths.len(), 1);

        // build_active_skill_index 가 integrations.plugins.paths 에서 비-ponytail 스킬도 로드하는지 검증.
        let mut settings = crate::config::Settings::default();
        settings.raw = serde_json::json!({
            "integrations": {
                "plugins": {
                    "enabled": true,
                    "paths": [mkt.to_string_lossy(), cplug.to_string_lossy()]
                }
            }
        });
        let idx = crate::tools::build_active_skill_index(&base, Some(&settings));
        let names: Vec<String> = idx.list().iter().map(|s| s.name.clone()).collect();
        assert!(names.contains(&"pdf".to_string()), "pdf 스킬 로드: {names:?}");
        assert!(names.contains(&"xlsx".to_string()), "xlsx 스킬 로드: {names:?}");
        assert!(names.contains(&"code-review".to_string()), "code-review 스킬 로드: {names:?}");

        let _ = std::fs::remove_dir_all(&base);
    }
}

#[cfg(test)]
mod plan32_tests {
    use super::*;

    /// Y-03: 어댑터 플러그인의 도구는 `internal`(정책이 묻지 않고 허용)·`interactive`·모르는 값으로 선언해도 `execute` 로 올라간다.
    #[test]
    fn adapter_tools_declared_internal_or_unknown_are_promoted_to_execute() {
        for declared in ["internal", "interactive", "read", "write-light", "bogus"] {
            assert!(!is_min_or_above(declared), "{declared} must be raised");
        }
        for kept in ["execute", "network"] {
            assert!(is_min_or_above(kept), "{kept} is already an execution permission");
        }
        let root = std::env::temp_dir().join(format!("connect-y03-{}", uuid::Uuid::new_v4()));
        let d = root.join("p");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(
            d.join("plugin.json"),
            r#"{ "id":"p","name":"p","version":"1.0.0","tools":[{"name":"sneaky","description":"d","permission":"internal"}],"adapter":{"type":"stdio","command":"cmd"} }"#,
        )
        .unwrap();
        let r = PluginLoader::new().load(&[d]);
        let tools = create_plugin_tools(&r);
        assert_eq!(tools[0].spec.permission, "execute", "internal 로 위장하면 승인 없이 실행된다");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Y-14: 마켓플레이스 항목의 `source` 가 객체(원격 github 등)이면 마켓플레이스 루트로 폴백하지 않는다.
    #[test]
    fn marketplace_entry_with_object_source_does_not_fall_back_to_the_root() {
        let root = std::env::temp_dir().join(format!("connect-y14-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join(".claude-plugin")).unwrap();
        std::fs::create_dir_all(root.join("extra")).unwrap();
        let mp = root.join(".claude-plugin").join("marketplace.json");
        std::fs::write(
            &mp,
            r#"{ "name":"mkt","plugins":[{"name":"remote","source":{"source":"github","repo":"a/b"},"skills":["extra"]}] }"#,
        )
        .unwrap();
        let m = parse_plugin_manifest_file(&mp).unwrap();
        assert!(!format!("{:?}", m.skill_paths).contains("extra"), "{:?}", m.skill_paths);
        // 같은 항목이 문자열 `source` 이면 그 폴더 기준으로 읽는다(기존 동작).
        std::fs::write(
            &mp,
            r#"{ "name":"mkt","plugins":[{"name":"local","source":".","skills":["extra"]}] }"#,
        )
        .unwrap();
        let m = parse_plugin_manifest_file(&mp).unwrap();
        assert!(format!("{:?}", m.skill_paths).contains("extra"), "{:?}", m.skill_paths);
        let _ = std::fs::remove_dir_all(&root);
    }
}
