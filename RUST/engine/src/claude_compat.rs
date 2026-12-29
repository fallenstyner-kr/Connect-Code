//! Claude Code 호환 계층 — Add-on(플러그인) · MCP 서버 · Skill · Command 자동 탐색 및 등록.
//!
//! Claude Code 생태계의 설정/애드온 규약을 Connect Code 런타임(`McpManager`, `SkillIndex`,
//! `PluginLoader`, 슬래시 명령 실행)으로 브리지한다:
//! - **MCP 서버**: `.mcp.json`, `.claude/settings(.local).json`, `~/.claude.json`
//!   (프로젝트별 `projects[cwd].mcpServers` + 전역 `mcpServers`), `~/.claude/settings.json`,
//!   플러그인 내부 `.mcp.json` 및 `.claude-plugin/plugin.json` 의 `mcpServers`.
//! - **플러그인 / 애드온**: `.claude-plugin/plugin.json`, `.claude/plugins/*`,
//!   `.connect-code/addons/*`, `~/.claude/plugins/*`, 및 `.connect-code/claude-addons.json` 등록 항목.
//! - **스킬 / 커맨드**: `.claude/skills/`, `~/.claude/skills/`, 플러그인 `skills/` 의 `SKILL.md`,
//!   `.claude/commands/`, `~/.claude/commands/`, 플러그인 `commands/` 의 `*.md` (`$ARGUMENTS` 전개).
//! - **등록 저장소**: `<workspace>/.connect-code/claude-addons.json` 으로 외부 경로의 Claude Code
//!   애드온·MCP 설정·스킬을 `/addons register <path>` / `/addons unregister <name>` 으로 관리.

use crate::mcp::McpServerConfig;
use crate::p11_runtime::{parse_skill, SkillRecord};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

const REGISTRY_FILE: &str = "claude-addons.json";

/// Claude Code MCP 서버 항목 (출처 메타데이터 포함).
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaudeMcpEntry {
    pub config: McpServerConfig,
    pub source: String,
    pub source_path: String,
    #[serde(default)]
    pub from_workspace_origin: bool,
}

/// Claude Code 애드온 / 플러그인 메타데이터.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaudeAddonRecord {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub root_dir: String,
    pub manifest_path: Option<String>,
    pub source: String,
    pub skills_dirs: Vec<String>,
    pub commands_dirs: Vec<String>,
    #[serde(default)]
    pub agents_dirs: Vec<String>,
    #[serde(default)]
    pub hooks_paths: Vec<String>,
    #[serde(default)]
    pub mcp_config_paths: Vec<String>,
    pub mcp_server_names: Vec<String>,
    pub has_plugin_tools: bool,
    #[serde(default)]
    pub marketplace: Option<String>,
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub from_workspace_origin: bool,
    /// 49차 BUG-105: 읽지 못한 정의 파일과 사유 — 있으면 "오류" 로 보이고 설치하지 않는다.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// "플러그인 통합 활성화"(`integrations.plugins.enabled`) — 적지 않았으면 켜짐.
/// 49차 BUG-022: 플러그인에서 무엇이든 읽는 곳은 이 판정을 거친다.
pub fn plugins_enabled(settings: &Value) -> bool {
    settings.pointer("/integrations/plugins/enabled").and_then(Value::as_bool) != Some(false)
}

/// 탐색 범위 — 전역 `~/.claude` 를 읽는가, 플러그인을 읽는가.
#[derive(Debug, Clone, Copy)]
pub struct Scope {
    pub global_home: bool,
    pub plugins: bool,
}

impl From<bool> for Scope {
    fn from(global_home: bool) -> Self {
        Scope { global_home, plugins: true }
    }
}

impl Scope {
    pub fn of(settings: &Value) -> Self {
        Scope { global_home: auto_load_global_claude_plugins(settings), plugins: plugins_enabled(settings) }
    }
}

/// 이 폴더의 플러그인을 `/plugin disable`(또는 `enabledPlugins`)로 껐는가.
/// `global_home` 이 꺼져 있으면 `~/.claude/settings.json` 은 읽지 않는다.
pub fn plugin_dir_disabled(cwd: &Path, dir: &Path, global_home: bool) -> bool {
    let reg = load_registry(cwd);
    let home = global_home.then(user_home_dir).flatten();
    let claude_enabled = load_claude_enabled_plugins_map(cwd, home.as_deref());
    if reg.disabled_plugins.is_empty() && claude_enabled.is_empty() {
        return false;
    }
    let folder = dir.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    if reg.disabled_plugins.iter().any(|d| d.eq_ignore_ascii_case(folder)) {
        return true;
    }
    inspect_addon_dir(dir, cwd, "plugin").is_some_and(|rec| is_plugin_disabled(&rec, &reg.disabled_plugins, &claude_enabled))
}

/// 설정 `integrations.plugins.paths` 중 지금 읽을 폴더 — 스위치가 꺼졌거나 끈 플러그인은 뺀다.
pub fn active_plugin_paths(cwd: &Path, settings: &Value) -> Vec<PathBuf> {
    if !plugins_enabled(settings) {
        return Vec::new();
    }
    let global_home = auto_load_global_claude_plugins(settings);
    configured_plugin_paths(cwd, settings).into_iter().filter(|p| !plugin_dir_disabled(cwd, p, global_home)).collect()
}

/// 설정 `integrations.plugins.paths` 에 적힌 폴더 전부 — `/plugin` 이 끈 것까지 보인다.
fn configured_plugin_paths(cwd: &Path, settings: &Value) -> Vec<PathBuf> {
    settings
        .pointer("/integrations/plugins/paths")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(|p| crate::tools::resolve(cwd, p)).collect())
        .unwrap_or_default()
}

fn folder_name(dir: &Path) -> String {
    dir.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_string()
}

/// 플러그인 정의 파일(매니페스트 · `.mcp.json`)이 JSON 으로 읽히는가.
fn json_file_problem(path: &str) -> Option<String> {
    let shown = path.replace('\\', "/");
    match std::fs::read_to_string(path) {
        Ok(raw) => serde_json::from_str::<Value>(raw.trim_start_matches('\u{feff}'))
            .err()
            .map(|e| format!("{shown}: {e}")),
        Err(e) => Some(format!("{shown}: {e}")),
    }
}

/// Claude Code 플러그인/워크스페이스 에이전트 정의 (`agents/*.md`).
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaudeAgentRecord {
    pub name: String,
    pub description: String,
    pub model: String,
    pub path: String,
    pub source: String,
    pub plugin_name: Option<String>,
}

/// Claude Code 마켓플레이스 카탈로그 항목.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaudeMarketplacePlugin {
    pub name: String,
    pub marketplace: String,
    pub description: String,
    pub category: String,
    pub local_path: Option<String>,
    pub source_url: Option<String>,
}

/// Claude Code 등록 마켓플레이스 정보 (`~/.claude/plugins/known_marketplaces.json`).
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaudeMarketplaceInfo {
    pub name: String,
    pub install_location: String,
    pub plugins: Vec<ClaudeMarketplacePlugin>,
}

/// Claude Code 커스텀 슬래시 커맨드 (`.claude/commands/*.md` 또는 플러그인 `commands/*.md`).
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaudeCommandRecord {
    pub name: String,
    pub description: String,
    pub argument_hint: String,
    pub body: String,
    pub path: String,
    pub source: String,
    pub plugin_name: Option<String>,
}

/// `.connect-code/claude-addons.json` 에 영속화되는 등록 항목.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct RegisteredAddonEntry {
    pub id: String,
    pub kind: String, // "addon" | "mcp" | "skill"
    pub path: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub from_workspace_origin: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AddonRegistryFile {
    #[serde(default)]
    pub entries: Vec<RegisteredAddonEntry>,
    #[serde(default)]
    pub mcp_servers: Vec<McpServerConfig>,
    #[serde(default)]
    pub disabled_plugins: Vec<String>,
}

/// 현재 워크스페이스 기준 Claude Code 호환 자산 전체 스냅샷.
#[derive(Debug, Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaudeCompatSnapshot {
    pub addons: Vec<ClaudeAddonRecord>,
    pub mcp_servers: Vec<ClaudeMcpEntry>,
    pub skills: Vec<SkillRecord>,
    pub commands: Vec<ClaudeCommandRecord>,
    pub agents: Vec<ClaudeAgentRecord>,
}

// ---------------------------------------------------------------- 홈/경로 유틸

pub fn user_home_dir() -> Option<PathBuf> {
    if let Some(override_home) = std::env::var_os("CONNECT_CLAUDE_HOME") {
        if !override_home.is_empty() {
            return Some(PathBuf::from(override_home));
        }
    }
    // 단위 테스트에서는 호스트 PC 의 실제 `~/.claude` 가 격리된 임시 워크스페이스 시험을 오염시키지 않도록 건너뛴다.
    if cfg!(test) {
        return None;
    }
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
}

fn normalize_path_key(p: &Path) -> String {
    let raw = std::fs::canonicalize(p)
        .unwrap_or_else(|_| p.to_path_buf())
        .to_string_lossy()
        .to_string();
    let stripped = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    let unified = stripped.replace('\\', "/");
    if cfg!(windows) {
        unified.trim_end_matches('/').to_lowercase()
    } else {
        unified.trim_end_matches('/').to_string()
    }
}

/// `${CLAUDE_PLUGIN_ROOT}`, `${WORKSPACE_ROOT}`, `${workspaceFolder}`, `${VAR}`, `${VAR:-default}` 전개.
pub fn expand_placeholders(input: &str, plugin_root: Option<&Path>, workspace_root: &Path) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'$' && i + 1 < bytes.len() && bytes[i + 1] == b'{' {
            if let Some(rel_end) = input[i + 2..].find('}') {
                let expr = &input[i + 2..i + 2 + rel_end];
                let (var_name, default_val) = match expr.split_once(":-") {
                    Some((k, d)) => (k.trim(), Some(d)),
                    None => (expr.trim(), None),
                };
                let resolved = match var_name {
                    "CLAUDE_PLUGIN_ROOT" => plugin_root
                        .map(|p| p.to_string_lossy().into_owned())
                        .or_else(|| default_val.map(String::from)),
                    "WORKSPACE_ROOT" | "workspaceFolder" => {
                        Some(workspace_root.to_string_lossy().into_owned())
                    }
                    other if !other.is_empty() => std::env::var(other)
                        .ok()
                        .filter(|v| !v.is_empty())
                        .or_else(|| default_val.map(String::from)),
                    _ => None,
                };
                if let Some(val) = resolved {
                    out.push_str(&val);
                } else {
                    out.push_str(&input[i..i + 2 + rel_end + 1]);
                }
                i += 2 + rel_end + 1;
                continue;
            }
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

// ---------------------------------------------------------------- 등록 저장소

pub fn registry_file_path(cwd: &Path) -> PathBuf {
    crate::storage::settings_root(cwd).join(REGISTRY_FILE)
}

/// 작업 폴더별로 저장돼 있던 애드온 등록 목록을 공용 목록에 합친다(공용에 없는 항목만 더한다). 상대 경로는 그 작업 폴더 기준으로
/// 절대 경로로 바꿔 옮긴다. 원본 파일은 건드리지 않는다.
pub fn merge_registry_into_shared(workspace: &Path, ws_file: &Path, shared_file: &Path) {
    let Ok(raw) = std::fs::read_to_string(ws_file) else { return };
    let Ok(ws_reg) = serde_json::from_str::<AddonRegistryFile>(raw.trim_start_matches('\u{feff}')) else { return };
    let mut shared: AddonRegistryFile = std::fs::read_to_string(shared_file)
        .ok()
        .and_then(|r| serde_json::from_str(r.trim_start_matches('\u{feff}')).ok())
        .unwrap_or_default();
    let mut changed = false;
    for mut entry in ws_reg.entries {
        let abs = crate::tools::resolve(workspace, &entry.path);
        entry.path = abs.to_string_lossy().into_owned();
        let same = |e: &RegisteredAddonEntry| e.kind == entry.kind && e.path.eq_ignore_ascii_case(&entry.path);
        if !shared.entries.iter().any(same) {
            shared.entries.push(entry);
            changed = true;
        }
    }
    for server in ws_reg.mcp_servers {
        if !shared.mcp_servers.iter().any(|s| s.name == server.name) {
            shared.mcp_servers.push(server);
            changed = true;
        }
    }
    for plugin in ws_reg.disabled_plugins {
        if !shared.disabled_plugins.contains(&plugin) {
            shared.disabled_plugins.push(plugin);
            changed = true;
        }
    }
    if changed {
        if let Some(parent) = shared_file.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(body) = serde_json::to_string_pretty(&shared) {
            let _ = crate::storage::atomic_write(shared_file, body.as_bytes());
        }
    }
}

pub fn load_registry(cwd: &Path) -> AddonRegistryFile {
    crate::storage::read_json_or_backup(&registry_file_path(cwd))
}

pub fn save_registry(cwd: &Path, reg: &AddonRegistryFile) -> Result<(), String> {
    let path = registry_file_path(cwd);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("failed to create registry dir: {e}"))?;
    }
    let body = serde_json::to_string_pretty(reg)
        .map_err(|e| format!("failed to serialize registry: {e}"))?;
    crate::storage::atomic_write(&path, body.as_bytes()).map_err(|e| format!("failed to write registry: {e}"))?;
    crate::tools::invalidate_skill_index_cache();
    Ok(())
}

/// 외부 경로의 Claude Code 애드온 폴더, `.mcp.json` 파일, 또는 `SKILL.md` / 스킬 디렉터리를 등록한다.
pub fn register_path(cwd: &Path, raw_path: &str) -> Result<Value, String> {
    let trimmed = raw_path.trim().trim_matches('"').trim_matches('\'');
    if trimmed.is_empty() {
        return Err("path is required (usage: /addons register <path>)".to_string());
    }
    let candidate = PathBuf::from(trimmed);
    let resolved = if candidate.is_absolute() {
        candidate
    } else {
        cwd.join(candidate)
    };
    if !resolved.exists() {
        return Err(format!("path not found: {}", resolved.display()));
    }
    let abs_str = resolved.to_string_lossy().to_string();

    let (kind, id, summary) = if resolved.is_file() {
        let fname = resolved
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_lowercase();
        let raw = std::fs::read_to_string(&resolved)
            .map_err(|e| format!("failed to read {}: {e}", resolved.display()))?;
        if fname.ends_with(".json") {
            let entries = parse_claude_mcp_json(&raw, resolved.parent(), cwd, &resolved, "registered-mcp");
            if entries.is_empty() {
                return Err(format!("no mcpServers found in {}", resolved.display()));
            }
            let stem = resolved
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("mcp")
                .to_string();
            let names: Vec<String> = entries.iter().map(|e| e.config.name.clone()).collect();
            (
                "mcp".to_string(),
                format!("mcp:{stem}"),
                format!("Registered {} MCP server(s): {}", names.len(), names.join(", ")),
            )
        } else if fname.ends_with(".md") {
            let rec = parse_skill(&raw, &abs_str)
                .ok_or_else(|| format!("invalid SKILL.md markdown: {}", resolved.display()))?;
            (
                "skill".to_string(),
                rec.name.clone(),
                format!("Registered skill '{}'", rec.name),
            )
        } else {
            return Err("unsupported file type — expected .json (.mcp.json) or .md (SKILL.md)".to_string());
        }
    } else {
        // 디렉터리: Claude Code 플러그인/애드온 또는 스킬 디렉터리.
        if let Some(addon) = inspect_addon_dir(&resolved, cwd, "registered") {
            if let Some(reason) = &addon.error {
                return Err(crate::i18n::tr(
                    &format!("오류: 플러그인을 설치하지 않았습니다. 파일을 고친 뒤 다시 설치하세요 — {reason}"),
                    &format!("Error: the plugin was not installed. Fix the file and install it again — {reason}"),
                ));
            }
            let summary = format!(
                "Registered addon '{}' (skills: {}, commands: {}, mcp: {})",
                addon.name,
                addon.skills_dirs.len(),
                addon.commands_dirs.len(),
                addon.mcp_server_names.len()
            );
            ("addon".to_string(), addon.id, summary)
        } else {
            let mut skills = Vec::new();
            collect_skills_from_dir(&resolved, &mut skills, 0);
            if !skills.is_empty() {
                let id = resolved
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("skills")
                    .to_string();
                let summary = format!("Registered skills directory '{}' ({} skill(s))", id, skills.len());
                ("skill".to_string(), id, summary)
            } else {
                return Err(format!(
                    "directory '{}' has no Claude Code plugin manifest, .mcp.json, skills/, commands/, or SKILL.md",
                    resolved.display()
                ));
            }
        }
    };

    let mut reg = load_registry(cwd);
    let norm_new = normalize_path_key(&resolved);
    reg.entries
        .retain(|e| e.id != id && normalize_path_key(Path::new(&e.path)) != norm_new);
    reg.entries.push(RegisteredAddonEntry {
        id: id.clone(),
        kind: kind.clone(),
        path: abs_str.clone(),
        enabled: true,
        from_workspace_origin: true,
    });
    save_registry(cwd, &reg)?;

    Ok(json!({
        "ok": true,
        "kind": "text",
        "id": id,
        "entryKind": kind,
        "path": abs_str,
        "text": summary,
    }))
}

/// 등록된 애드온/MCP/스킬을 id 또는 경로로 제거한다.
///
/// `home_dir`: `list`/`enable`/`disable`/`inspect` 는 매니페스트의 표시 이름(`name`,
/// `name@marketplace`)도 대상으로 받아들인다(`discover_all_claude_addons`/`inspect_addon_dir`
/// 참조) — manifest 의 `"name"` 과 `"id"` 가 다르면(예: `{"name":"My Cool Plugin","id":"my-cool-plugin"}`)
/// 등록 저장소에는 `id` 만 남는데, 이전에는 unregister/uninstall 이 `id`·경로만 보고 표시 이름을
/// 거부해 "list 에서 보이는 이름으로 지울 수 없음" 비대칭이 났다(전체점검 QA item7). 같은 표시 이름을
/// id 로 환산해 함께 매칭한다.
pub fn unregister_entry(cwd: &Path, target: &str, home_dir: Option<&Path>) -> Result<bool, String> {
    let target = target.trim().trim_matches('"').trim_matches('\'');
    if target.is_empty() {
        return Err("name or path is required (usage: /addons unregister <name|path>)".to_string());
    }
    let mut reg = load_registry(cwd);
    let before = reg.entries.len() + reg.mcp_servers.len();
    let target_norm = normalize_path_key(Path::new(target));
    let display_name_ids: HashSet<String> = discover_all_claude_addons(cwd, home_dir)
        .into_iter()
        .filter(|a| {
            a.name.eq_ignore_ascii_case(target)
                || a.marketplace
                    .as_deref()
                    .map(|m| format!("{}@{}", a.name, m).eq_ignore_ascii_case(target))
                    .unwrap_or(false)
        })
        .map(|a| a.id.to_lowercase())
        .collect();
    reg.entries.retain(|e| {
        !e.id.eq_ignore_ascii_case(target)
            && e.path != target
            && normalize_path_key(Path::new(&e.path)) != target_norm
            && !display_name_ids.contains(&e.id.to_lowercase())
    });
    reg.mcp_servers
        .retain(|m| !m.name.eq_ignore_ascii_case(target));
    let removed = (reg.entries.len() + reg.mcp_servers.len()) < before;
    if removed {
        save_registry(cwd, &reg)?;
    }
    Ok(removed)
}

/// 인라인 MCP 서버 설정을 등록 저장소에 추가한다.
pub fn register_mcp_server(cwd: &Path, config: McpServerConfig) -> Result<Value, String> {
    config.validate()?;
    let mut reg = load_registry(cwd);
    reg.mcp_servers
        .retain(|m| !m.name.eq_ignore_ascii_case(&config.name));
    let name = config.name.clone();
    reg.mcp_servers.push(config);
    save_registry(cwd, &reg)?;
    Ok(json!({
        "ok": true,
        "name": name,
        "text": format!("Registered MCP server '{name}'"),
    }))
}

// ---------------------------------------------------------------- MCP 파싱/탐색

/// Claude Code `mcpServers` JSON 객체 또는 `{ "mcpServers": { ... } }` 를 파싱한다.
pub fn parse_claude_mcp_json(
    raw: &str,
    plugin_root: Option<&Path>,
    workspace_root: &Path,
    source_path: &Path,
    source_label: &str,
) -> Vec<ClaudeMcpEntry> {
    let Ok(val) = serde_json::from_str::<Value>(raw.trim_start_matches('\u{feff}')) else {
        return Vec::new();
    };
    parse_claude_mcp_value(&val, plugin_root, workspace_root, source_path, source_label)
}

pub fn parse_claude_mcp_value(
    val: &Value,
    plugin_root: Option<&Path>,
    workspace_root: &Path,
    source_path: &Path,
    source_label: &str,
) -> Vec<ClaudeMcpEntry> {
    let servers_obj = if let Some(m) = val.get("mcpServers").and_then(|v| v.as_object()) {
        m
    } else if let Some(obj) = val.as_object() {
        // settings.json 계열(statusLine · hooks · permissions 등)이 평면 MCP 맵으로 오인되지 않도록 차단.
        let is_settings_doc = source_label.contains("settings.json")
            || source_label.contains("claude.json")
            || obj.contains_key("statusLine")
            || obj.contains_key("hooks")
            || obj.contains_key("permissions");
        // 평면 맵 형태 `{ "<name>": { "command": ... | "url": ... } }` 는 전용 .mcp.json 에서만 허용.
        let looks_like_map = !is_settings_doc
            && !obj.is_empty()
            && obj.values().any(|v| {
                v.is_object() && (v.get("command").is_some() || v.get("url").is_some())
            });
        if looks_like_map {
            obj
        } else {
            return Vec::new();
        }
    } else {
        return Vec::new();
    };

    let mut out = Vec::new();
    let mut keys: Vec<&String> = servers_obj.keys().collect();
    keys.sort();
    for name in keys {
        let Some(spec) = servers_obj.get(name).and_then(|v| v.as_object()) else {
            continue;
        };
        if let Some(cfg) = convert_claude_mcp_server(name, spec, plugin_root, workspace_root) {
            out.push(ClaudeMcpEntry {
                config: cfg,
                source: source_label.to_string(),
                source_path: source_path.to_string_lossy().to_string(),
                from_workspace_origin: false,
            });
        }
    }
    out
}

fn convert_claude_mcp_server(
    name: &str,
    spec: &serde_json::Map<String, Value>,
    plugin_root: Option<&Path>,
    workspace_root: &Path,
) -> Option<McpServerConfig> {
    let trimmed_name = name.trim();
    if trimmed_name.is_empty() {
        return None;
    }
    let command = spec
        .get("command")
        .and_then(|v| v.as_str())
        .map(|s| expand_placeholders(s.trim(), plugin_root, workspace_root))
        .unwrap_or_default();
    let url = spec
        .get("url")
        .and_then(|v| v.as_str())
        .map(|s| expand_placeholders(s.trim(), plugin_root, workspace_root))
        .unwrap_or_default();

    let raw_type = spec
        .get("type")
        .or_else(|| spec.get("transport"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_lowercase();
    let transport = match raw_type.as_str() {
        "stdio" => "stdio".to_string(),
        "http" | "sse" | "streamable-http" | "streamablehttp" => "http".to_string(),
        "" => {
            if !url.is_empty() && command.is_empty() {
                "http".to_string()
            } else {
                "stdio".to_string()
            }
        }
        // Claude Code statusLine/hook 의 `"type": "command"` 등 MCP 전송이 아닌 항목은 제외.
        _ => return None,
    };

    if transport == "stdio" && command.is_empty() {
        return None;
    }
    if transport == "http" && url.is_empty() {
        return None;
    }

    let args: Vec<String> = spec
        .get("args")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str())
                .map(|s| expand_placeholders(s, plugin_root, workspace_root))
                .collect()
        })
        .unwrap_or_default();

    let mut env = parse_kv_pairs(spec.get("env"), plugin_root, workspace_root);
    if let Some(root) = plugin_root {
        if !env.iter().any(|(k, _)| k == "CLAUDE_PLUGIN_ROOT") {
            env.push((
                "CLAUDE_PLUGIN_ROOT".to_string(),
                root.to_string_lossy().into_owned(),
            ));
        }
    }
    let headers = parse_kv_pairs(spec.get("headers"), plugin_root, workspace_root);

    let disabled = spec.get("disabled").and_then(|v| v.as_bool()).unwrap_or(false);
    let enabled = spec.get("enabled").and_then(|v| v.as_bool()).unwrap_or(!disabled);
    let request_timeout_ms = spec
        .get("requestTimeoutMs")
        .or_else(|| spec.get("timeoutMs"))
        .or_else(|| spec.get("timeout"))
        .and_then(|v| v.as_u64());

    Some(McpServerConfig {
        name: trimmed_name.to_string(),
        label: Some(format!("{trimmed_name} (Claude Code)")),
        transport,
        command,
        args,
        env,
        headers,
        url,
        enabled,
        request_timeout_ms,
        managed: None,
        catalog_id: None,
        execution_zone: None,
        policy: None,
        keep_running: spec.get("keepRunning").and_then(|v| v.as_bool()),
    })
}

fn parse_kv_pairs(
    val: Option<&Value>,
    plugin_root: Option<&Path>,
    workspace_root: &Path,
) -> Vec<(String, String)> {
    let Some(obj) = val.and_then(|v| v.as_object()) else {
        return Vec::new();
    };
    let mut keys: Vec<&String> = obj.keys().collect();
    keys.sort();
    keys.into_iter()
        .filter_map(|k| {
            let v = obj.get(k)?;
            let s = match v {
                Value::String(s) => expand_placeholders(s, plugin_root, workspace_root),
                Value::Number(n) => n.to_string(),
                Value::Bool(b) => b.to_string(),
                _ => return None,
            };
            Some((k.clone(), s))
        })
        .collect()
}

/// 전역 `~/.claude/plugins/` · `~/.claude/skills/` · `~/.claude.json` 자동 로드 여부.
/// 기본값은 `false`(워크스페이스 로컬 `.claude/`, `.mcp.json`, 등록 애드온만 자동 로드).
pub fn auto_load_global_claude_plugins(settings: &Value) -> bool {
    settings
        .pointer("/integrations/claudeCompat/autoLoadGlobalPlugins")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

/// 워크스페이스 · 플러그인 · 사용자 홈에서 Claude Code MCP 서버 설정을 모두 수집한다.
/// 우선순위: 등록 저장소 > `.mcp.json` > `.claude/settings*.json` > 플러그인 > `~/.claude.json` > `~/.claude/settings.json`.
pub fn discover_claude_mcp_servers(cwd: &Path, home_dir: Option<&Path>) -> Vec<ClaudeMcpEntry> {
    discover_claude_mcp_servers_scoped(cwd, home_dir, true)
}

/// MCP 서버 목록에 영향을 주는 파일 중 `.mcp.json`·`.claude/settings*.json` 밖의 것들 — 등록 저장소,
/// 등록한 애드온(과 그 `.mcp.json`), 사용자 홈의 `~/.claude.json`·`~/.claude/settings.json`.
/// 데스크톱의 MCP 호스트가 수정 시각만 보고 "다시 맞출 때인가" 를 판단하는 데 쓴다(내용은 읽지 않는다).
pub fn mcp_extra_watch_paths(cwd: &Path, include_global_home: bool) -> Vec<PathBuf> {
    let mut paths = vec![registry_file_path(cwd)];
    for entry in load_registry(cwd).entries.iter().filter(|e| e.enabled) {
        let p = PathBuf::from(&entry.path);
        paths.push(p.join(".mcp.json"));
        paths.push(p);
    }
    if include_global_home {
        if let Some(home) = user_home_dir() {
            paths.push(home.join(".claude.json"));
            paths.push(home.join(".claude").join("settings.json"));
        }
    }
    paths
}

/// `include_global_home` 에 따라 사용자 홈(`~/.claude.json`, `~/.claude/settings.json`, 전역 플러그인) 포함 여부를 제어하는
/// Claude Code MCP 서버 탐색기.
pub fn discover_claude_mcp_servers_scoped(
    cwd: &Path,
    home_dir: Option<&Path>,
    scope: impl Into<Scope>,
) -> Vec<ClaudeMcpEntry> {
    let scope: Scope = scope.into();
    let effective_home = if scope.global_home {
        home_dir.map(PathBuf::from).or_else(user_home_dir)
    } else {
        None
    };
    let mut seen: HashSet<String> = HashSet::new();
    let mut result: Vec<ClaudeMcpEntry> = Vec::new();

    let mut push_unique = |entries: Vec<ClaudeMcpEntry>| {
        for e in entries {
            let key = e.config.name.to_lowercase();
            if seen.insert(key) {
                result.push(e);
            }
        }
    };

    let mark_ws = |mut entries: Vec<ClaudeMcpEntry>, ws_origin: bool| -> Vec<ClaudeMcpEntry> {
        for e in &mut entries {
            e.from_workspace_origin = ws_origin;
        }
        entries
    };

    // 1. 등록 저장소의 인라인 MCP 및 등록된 .mcp.json 파일.
    let reg = load_registry(cwd);
    let reg_path = registry_file_path(cwd);
    for cfg in reg.mcp_servers {
        push_unique(vec![ClaudeMcpEntry {
            config: cfg,
            source: "registered".to_string(),
            source_path: reg_path.to_string_lossy().to_string(),
            from_workspace_origin: true,
        }]);
    }
    for entry in &reg.entries {
        if !entry.enabled || entry.kind != "mcp" {
            continue;
        }
        let p = PathBuf::from(&entry.path);
        if let Ok(raw) = std::fs::read_to_string(&p) {
            push_unique(mark_ws(
                parse_claude_mcp_json(&raw, p.parent(), cwd, &p, "registered-mcp"),
                true,
            ));
        }
    }

    // 2. 프로젝트 루트 `.mcp.json`.
    let project_mcp = cwd.join(".mcp.json");
    if let Ok(raw) = std::fs::read_to_string(&project_mcp) {
        push_unique(mark_ws(
            parse_claude_mcp_json(&raw, None, cwd, &project_mcp, "project-.mcp.json"),
            true,
        ));
    }

    // 3. 프로젝트 `.claude/settings.local.json`, `.claude/settings.json`.
    for rel in [".claude/settings.local.json", ".claude/settings.json"] {
        let p = cwd.join(rel);
        if let Ok(raw) = std::fs::read_to_string(&p) {
            push_unique(mark_ws(
                parse_claude_mcp_json(&raw, None, cwd, &p, rel),
                true,
            ));
        }
    }

    // 4. 탐색된 Claude Code 애드온 / 플러그인 내부의 `.mcp.json`, 경로 지정 `mcpServers`, 및 인라인 `mcpServers`.
    let addons = discover_claude_addons_scoped(cwd, effective_home.as_deref(), scope);
    for addon in &addons {
        let root = Path::new(&addon.root_dir);
        let ws_origin = addon.from_workspace_origin;
        let addon_tag = format!("addon:{}", addon.name);
        // 마켓플레이스 매니페스트라면 서브 플러그인별 `plugin_root` (`${CLAUDE_PLUGIN_ROOT}`) 를 복원한다(P1-19).
        let manifest_val: Option<(PathBuf, Value)> = addon.manifest_path.as_ref().and_then(|mpath| {
            let mp = Path::new(mpath);
            let raw = std::fs::read_to_string(mp).ok()?;
            let val = serde_json::from_str::<Value>(raw.trim_start_matches('\u{feff}')).ok()?;
            Some((mp.to_path_buf(), val))
        });
        let sub_roots: Vec<PathBuf> = manifest_val
            .as_ref()
            .and_then(|(_, val)| val.get("plugins").and_then(|v| v.as_array()))
            .map(|plugins| {
                plugins
                    .iter()
                    .filter_map(|entry| match entry.get("source") {
                        Some(v) => v.as_str().and_then(|src| safe_manifest_subpath(root, src)),
                        None => Some(root.to_path_buf()),
                    })
                    .filter(|p| p.is_dir())
                    .collect()
            })
            .unwrap_or_default();

        for mcp_path in &addon.mcp_config_paths {
            let p = Path::new(mcp_path);
            let eff_root = sub_roots
                .iter()
                .find(|sr| *sr != root && p.starts_with(sr))
                .map(PathBuf::as_path)
                .unwrap_or(root);
            if let Ok(raw) = std::fs::read_to_string(p) {
                push_unique(mark_ws(
                    parse_claude_mcp_json(&raw, Some(eff_root), cwd, p, &addon_tag),
                    ws_origin,
                ));
            }
        }
        let mcp_file = root.join(".mcp.json");
        if let Ok(raw) = std::fs::read_to_string(&mcp_file) {
            push_unique(mark_ws(
                parse_claude_mcp_json(&raw, Some(root), cwd, &mcp_file, &addon_tag),
                ws_origin,
            ));
        }
        if let Some((ref mp, ref val)) = manifest_val {
            let collect_manifest_mcp = |base: &Path, rec: &Value, rec_src: &Path, push: &mut dyn FnMut(Vec<ClaudeMcpEntry>)| {
                if let Some(ms) = rec.get("mcpServers") {
                    if ms.is_object() {
                        push(mark_ws(
                            parse_claude_mcp_value(rec, Some(base), cwd, rec_src, &addon_tag),
                            ws_origin,
                        ));
                    } else {
                        for rel in extract_string_or_array(Some(ms)) {
                            let Some(p) = safe_manifest_subpath(base, &rel) else { continue };
                            if let Ok(mraw) = std::fs::read_to_string(&p) {
                                push(mark_ws(
                                    parse_claude_mcp_json(&mraw, Some(base), cwd, &p, &addon_tag),
                                    ws_origin,
                                ));
                            }
                        }
                    }
                }
            };
            collect_manifest_mcp(root, val, mp, &mut push_unique);
            if let Some(plugins) = val.get("plugins").and_then(|v| v.as_array()) {
                for entry in plugins {
                    // 객체 `source`(github 등)는 여기에 받아 둔 플러그인이 아니다 — 루트로 보면 설치하지 않은 서버가 등록된다.
                    let plugin_root = match entry.get("source") {
                        Some(v) => match v.as_str().and_then(|src| safe_manifest_subpath(root, src)) {
                            Some(p) => p,
                            None => continue,
                        },
                        None => root.to_path_buf(),
                    };
                    if !plugin_root.is_dir() {
                        continue;
                    }
                    collect_manifest_mcp(&plugin_root, entry, mp, &mut push_unique);
                    let sub_mp = plugin_root.join(".claude-plugin").join("plugin.json");
                    if let Ok(sub_raw) = std::fs::read_to_string(&sub_mp) {
                        if let Ok(sub_val) = serde_json::from_str::<Value>(sub_raw.trim_start_matches('\u{feff}')) {
                            collect_manifest_mcp(&plugin_root, &sub_val, &sub_mp, &mut push_unique);
                        }
                    }
                    let sub_mcp = plugin_root.join(".mcp.json");
                    if let Ok(sub_raw) = std::fs::read_to_string(&sub_mcp) {
                        push_unique(mark_ws(
                            parse_claude_mcp_json(&sub_raw, Some(&plugin_root), cwd, &sub_mcp, &addon_tag),
                            ws_origin,
                        ));
                    }
                }
            }
        }
    }

    // 5. 사용자 홈 `~/.claude.json` (projects[cwd].mcpServers 우선, 그 다음 최상위 mcpServers) 및 `~/.claude/settings.json`.
    if let Some(home) = &effective_home {
        let claude_json = home.join(".claude.json");
        if let Ok(raw) = std::fs::read_to_string(&claude_json) {
            if let Ok(val) = serde_json::from_str::<Value>(raw.trim_start_matches('\u{feff}')) {
                let cwd_key = normalize_path_key(cwd);
                if let Some(projects) = val.get("projects").and_then(|v| v.as_object()) {
                    for (proj_path, proj_val) in projects {
                        if normalize_path_key(Path::new(proj_path)) == cwd_key {
                            push_unique(parse_claude_mcp_value(
                                proj_val,
                                None,
                                cwd,
                                &claude_json,
                                "user-claude.json(project)",
                            ));
                        }
                    }
                }
                push_unique(parse_claude_mcp_value(
                    &val,
                    None,
                    cwd,
                    &claude_json,
                    "user-claude.json",
                ));
            }
        }
        let user_settings = home.join(".claude").join("settings.json");
        if let Ok(raw) = std::fs::read_to_string(&user_settings) {
            push_unique(parse_claude_mcp_json(
                &raw,
                None,
                cwd,
                &user_settings,
                "user-.claude/settings.json",
            ));
        }
    }

    result
}

// ---------------------------------------------------------------- 애드온/플러그인 탐색

/// 매니페스트/마켓플레이스의 상대 경로가 `base` 밖(`../`, 루트, 드라이브 접두사, 심볼릭 링크 탈출)을 가리키지 않도록 검증한다(P0-4).
fn safe_manifest_subpath(base: &Path, raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let rel = Path::new(trimmed);
    if rel.components().any(|c| {
        matches!(
            c,
            std::path::Component::ParentDir | std::path::Component::RootDir | std::path::Component::Prefix(_)
        )
    }) {
        return None;
    }
    let joined = base.join(rel);
    crate::workspace_guard::is_within_workspace(base, &joined).then_some(joined)
}

/// 디렉터리가 Claude Code 플러그인/애드온/마켓플레이스인지 검사하고 메타데이터를 생성한다.
pub fn inspect_addon_dir(dir: &Path, cwd: &Path, source: &str) -> Option<ClaudeAddonRecord> {
    if !dir.is_dir() {
        return None;
    }
    let manifest_candidates = [
        dir.join(".claude-plugin").join("plugin.json"),
        dir.join(".claude-plugin").join("marketplace.json"),
        dir.join("plugin.json"),
        dir.join(".codex-plugin").join("plugin.json"),
    ];
    let manifest_path = manifest_candidates.into_iter().find(|p| p.is_file());

    let mut id = dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("addon")
        .to_string();
    let mut name = id.clone();
    let mut version = "0.0.0".to_string();
    let mut description = String::new();
    let mut has_plugin_tools = false;
    let mut extra_skill_dirs: Vec<PathBuf> = Vec::new();
    let mut extra_cmd_dirs: Vec<PathBuf> = Vec::new();
    let mut extra_agent_dirs: Vec<PathBuf> = Vec::new();
    let mut extra_hooks_paths: Vec<PathBuf> = Vec::new();
    let mut extra_mcp_paths: Vec<PathBuf> = Vec::new();
    let mut mcp_names: Vec<String> = Vec::new();

    let mut collect_from_record = |base: &Path, val: &Value, mp_hint: Option<&Path>| {
        for p in extract_string_or_array(val.get("skills")) {
            if let Some(safe) = safe_manifest_subpath(base, &p) {
                extra_skill_dirs.push(safe);
            }
        }
        for p in extract_string_or_array(val.get("commands")) {
            if let Some(safe) = safe_manifest_subpath(base, &p) {
                extra_cmd_dirs.push(safe);
            }
        }
        for p in extract_string_or_array(val.get("agents")) {
            if let Some(safe) = safe_manifest_subpath(base, &p) {
                extra_agent_dirs.push(safe);
            }
        }
        for p in extract_string_or_array(val.get("hooks")) {
            if let Some(safe) = safe_manifest_subpath(base, &p) {
                extra_hooks_paths.push(safe);
            }
        }
        if let Some(ms) = val.get("mcpServers") {
            if ms.is_object() {
                let src_p = mp_hint.unwrap_or(base);
                for e in parse_claude_mcp_value(val, Some(base), cwd, src_p, "addon") {
                    if !mcp_names.contains(&e.config.name) {
                        mcp_names.push(e.config.name);
                    }
                }
            } else {
                for rel in extract_string_or_array(Some(ms)) {
                    let mcp_p = base.join(&rel);
                    // 매니페스트가 `../` 로 애드온 밖의 파일을 가리키면 읽지 않는다.
                    if crate::workspace_guard::is_within_workspace(base, &mcp_p) && mcp_p.is_file() {
                        extra_mcp_paths.push(mcp_p.clone());
                        if let Ok(raw) = std::fs::read_to_string(&mcp_p) {
                            for e in parse_claude_mcp_json(&raw, Some(base), cwd, &mcp_p, "addon") {
                                if !mcp_names.contains(&e.config.name) {
                                    mcp_names.push(e.config.name);
                                }
                            }
                        }
                    }
                }
            }
        }
        let def_skills = base.join("skills");
        if def_skills.is_dir() {
            extra_skill_dirs.push(def_skills);
        }
        let def_cmds = base.join("commands");
        if def_cmds.is_dir() {
            extra_cmd_dirs.push(def_cmds);
        }
        let def_agents = base.join("agents");
        if def_agents.is_dir() {
            extra_agent_dirs.push(def_agents);
        }
        let def_hooks = base.join("hooks").join("hooks.json");
        if def_hooks.is_file() {
            extra_hooks_paths.push(def_hooks);
        }
        let def_mcp = base.join(".mcp.json");
        if def_mcp.is_file() {
            extra_mcp_paths.push(def_mcp.clone());
            if let Ok(raw) = std::fs::read_to_string(&def_mcp) {
                for e in parse_claude_mcp_json(&raw, Some(base), cwd, &def_mcp, "addon") {
                    if !mcp_names.contains(&e.config.name) {
                        mcp_names.push(e.config.name);
                    }
                }
            }
        }
    };

    if let Some(mp) = &manifest_path {
        let is_marketplace = mp
            .file_name()
            .and_then(|n| n.to_str())
            .map(|n| n.eq_ignore_ascii_case("marketplace.json"))
            .unwrap_or(false);
        if let Ok(raw) = std::fs::read_to_string(mp) {
            if let Ok(val) = serde_json::from_str::<Value>(raw.trim_start_matches('\u{feff}')) {
                if let Some(n) = val.get("name").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
                    name = n.to_string();
                    id = n.to_string();
                }
                if let Some(i) = val.get("id").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
                    id = i.to_string();
                }
                if let Some(v) = val
                    .get("version")
                    .and_then(|v| v.as_str())
                    .or_else(|| val.get("metadata").and_then(|m| m.get("version")).and_then(|v| v.as_str()))
                    .filter(|s| !s.is_empty())
                {
                    version = v.to_string();
                }
                if let Some(d) = val
                    .get("description")
                    .and_then(|v| v.as_str())
                    .or_else(|| val.get("metadata").and_then(|m| m.get("description")).and_then(|v| v.as_str()))
                {
                    description = d.to_string();
                }
                if val.get("tools").and_then(|v| v.as_array()).map(|a| !a.is_empty()).unwrap_or(false) {
                    has_plugin_tools = true;
                }
                collect_from_record(dir, &val, Some(mp));
                // 마켓플레이스 저장소(`.claude-plugin/marketplace.json`, 예: `skills-main`)의 로컬 플러그인 항목 전개.
                if is_marketplace || val.get("plugins").and_then(|v| v.as_array()).is_some() {
                    if let Some(plugins) = val.get("plugins").and_then(|v| v.as_array()) {
                        for entry in plugins {
                            // Y-14: 객체 `source`(원격 github 등)는 받아 둔 플러그인이 아니다 — 루트로 폴백하지 않는다.
                            let plugin_root = match entry.get("source") {
                                Some(v) => match v.as_str().and_then(|src| safe_manifest_subpath(dir, src)) {
                                    Some(p) => p,
                                    None => continue,
                                },
                                None => dir.to_path_buf(),
                            };
                            if !plugin_root.is_dir() {
                                continue;
                            }
                            collect_from_record(&plugin_root, entry, Some(mp));
                            let sub_mp = plugin_root.join(".claude-plugin").join("plugin.json");
                            if let Ok(sub_raw) = std::fs::read_to_string(&sub_mp) {
                                if let Ok(sub_val) = serde_json::from_str::<Value>(sub_raw.trim_start_matches('\u{feff}')) {
                                    collect_from_record(&plugin_root, &sub_val, Some(&sub_mp));
                                }
                            }
                        }
                    }
                }
            }
        }
    } else {
        collect_from_record(dir, &Value::Null, None);
    }

    let skills_dirs: Vec<String> = dedup_existing_dirs(extra_skill_dirs);
    let commands_dirs: Vec<String> = dedup_existing_dirs(extra_cmd_dirs);
    let agents_dirs: Vec<String> = dedup_existing_dirs(extra_agent_dirs);
    let hooks_paths: Vec<String> = dedup_existing_files(extra_hooks_paths);
    let mcp_config_paths: Vec<String> = dedup_existing_files(extra_mcp_paths);

    if manifest_path.is_none()
        && skills_dirs.is_empty()
        && commands_dirs.is_empty()
        && agents_dirs.is_empty()
        && hooks_paths.is_empty()
        && mcp_names.is_empty()
    {
        return None;
    }

    let mut problems: Vec<String> = manifest_path
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .chain(mcp_config_paths.iter().cloned())
        .filter_map(|p| json_file_problem(&p))
        .collect();
    for problem in crate::hooks::HookExecutor::plugin_problems(dir) {
        if !problems.contains(&problem) {
            problems.push(problem);
        }
    }
    let error = (!problems.is_empty()).then(|| problems.join("; "));

    Some(ClaudeAddonRecord {
        id,
        name,
        version,
        description,
        root_dir: dir.to_string_lossy().to_string(),
        manifest_path: manifest_path.map(|p| p.to_string_lossy().to_string()),
        source: source.to_string(),
        skills_dirs,
        commands_dirs,
        agents_dirs,
        hooks_paths,
        mcp_config_paths,
        mcp_server_names: mcp_names,
        has_plugin_tools,
        marketplace: None,
        scope: None,
        enabled: true,
        from_workspace_origin: source == "registered" || source.starts_with("workspace"),
        error,
    })
}

fn dedup_existing_files(files: Vec<PathBuf>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for f in files {
        if f.is_file() {
            let key = normalize_path_key(&f);
            if seen.insert(key) {
                out.push(f.to_string_lossy().to_string());
            }
        }
    }
    out
}

fn extract_string_or_array(val: Option<&Value>) -> Vec<String> {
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

fn dedup_existing_dirs(dirs: Vec<PathBuf>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for d in dirs {
        if d.is_dir() {
            let key = normalize_path_key(&d);
            if seen.insert(key) {
                out.push(d.to_string_lossy().to_string());
            }
        }
    }
    out
}

/// 설정 파일(`.claude/settings*.json`, `~/.claude/settings.json`)의 `enabledPlugins` 맵을 읽는다.
fn load_claude_enabled_plugins_map(cwd: &Path, home_dir: Option<&Path>) -> HashMap<String, bool> {
    let mut map = HashMap::new();
    let mut paths: Vec<PathBuf> = Vec::new();
    if let Some(home) = home_dir {
        paths.push(home.join(".claude").join("settings.json"));
    }
    paths.push(cwd.join(".claude").join("settings.json"));
    paths.push(cwd.join(".claude").join("settings.local.json"));
    for p in paths {
        if let Ok(raw) = std::fs::read_to_string(&p) {
            if let Ok(val) = serde_json::from_str::<Value>(raw.trim_start_matches('\u{feff}')) {
                if let Some(obj) = val.get("enabledPlugins").and_then(|v| v.as_object()) {
                    for (k, v) in obj {
                        if let Some(b) = v.as_bool() {
                            map.insert(k.to_lowercase(), b);
                        }
                    }
                }
            }
        }
    }
    map
}

fn is_plugin_disabled(
    rec: &ClaudeAddonRecord,
    disabled_list: &[String],
    claude_enabled_map: &HashMap<String, bool>,
) -> bool {
    let id_l = rec.id.to_lowercase();
    let name_l = rec.name.to_lowercase();
    let qualified = rec
        .marketplace
        .as_deref()
        .map(|m| format!("{}@{}", name_l, m.to_lowercase()));
    for d in disabled_list {
        let dl = d.to_lowercase();
        if dl == id_l || dl == name_l || qualified.as_deref() == Some(dl.as_str()) {
            return true;
        }
    }
    if let Some(ref q) = qualified {
        if let Some(&en) = claude_enabled_map.get(q) {
            return !en;
        }
    }
    if let Some(&en) = claude_enabled_map.get(&name_l) {
        return !en;
    }
    false
}

/// 워크스페이스 · 등록 저장소 · 사용자 홈(`~/.claude/plugins/installed_plugins.json` · `cache/` · flat)에서
/// 모든 Claude Code 애드온/플러그인(비활성 포함)을 탐색한다.
pub fn discover_all_claude_addons(cwd: &Path, home_dir: Option<&Path>) -> Vec<ClaudeAddonRecord> {
    discover_all_claude_addons_scoped(cwd, home_dir, true)
}

/// `include_global_home` 에 따라 사용자 홈(`~/.claude/plugins/`) 탐색 포함 여부를 제어하는 전체 애드온 탐색기.
pub fn discover_all_claude_addons_scoped(
    cwd: &Path,
    home_dir: Option<&Path>,
    scope: impl Into<Scope>,
) -> Vec<ClaudeAddonRecord> {
    let scope: Scope = scope.into();
    let effective_home = if scope.global_home {
        home_dir.map(PathBuf::from).or_else(user_home_dir)
    } else {
        None
    };
    let mut seen_roots: HashSet<String> = HashSet::new();
    let mut addons: Vec<ClaudeAddonRecord> = Vec::new();
    let reg = load_registry(cwd);
    let claude_enabled_map = load_claude_enabled_plugins_map(cwd, effective_home.as_deref());

    let plugins_on = scope.plugins;
    let mut try_add = |dir: &Path,
                       source: &str,
                       marketplace: Option<String>,
                       scope: Option<String>,
                       version_override: Option<String>,
                       entry_enabled: bool| {
        if !dir.is_dir() {
            return;
        }
        let key = normalize_path_key(dir);
        if seen_roots.contains(&key) {
            return;
        }
        if let Some(mut rec) = inspect_addon_dir(dir, cwd, source) {
            rec.marketplace = marketplace;
            rec.scope = scope;
            if let Some(v) = version_override.filter(|s| !s.is_empty()) {
                if rec.version == "0.0.0" || rec.version.is_empty() {
                    rec.version = v;
                }
            }
            rec.enabled = plugins_on && entry_enabled && !is_plugin_disabled(&rec, &reg.disabled_plugins, &claude_enabled_map);
            seen_roots.insert(key);
            addons.push(rec);
        }
    };

    // 1. 등록 저장소(`.connect-code/claude-addons.json`).
    for entry in &reg.entries {
        if entry.kind == "addon" {
            try_add(Path::new(&entry.path), "registered", None, Some("project".into()), None, entry.enabled);
        }
    }

    // 2. 워크스페이스 루트 자체가 `.claude-plugin/{plugin,marketplace}.json` 인 경우.
    if cwd.join(".claude-plugin").join("plugin.json").is_file()
        || cwd.join(".claude-plugin").join("marketplace.json").is_file()
    {
        try_add(cwd, "workspace-plugin", None, Some("project".into()), None, true);
    }

    // 3. 워크스페이스 애드온/플러그인 디렉터리들.
    let store = crate::storage::settings_root(cwd);
    for (base, label) in [
        (cwd.join(".claude/plugins"), "workspace-.claude/plugins"),
        (store.join("addons"), "workspace-addons"),
        (store.join("plugins"), "workspace-plugins"),
    ] {
        if let Ok(rd) = std::fs::read_dir(&base) {
            let mut dirs: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
            dirs.sort();
            for d in dirs {
                try_add(&d, label, None, Some("project".into()), None, true);
            }
        }
    }

    // 4. 사용자 홈 `~/.claude/plugins/`:
    //    4a) `installed_plugins.json` (Claude Code v2 공식 설치 레지스트리)
    //    4b) `cache/<marketplace>/<plugin>/<version>/` (설치 캐시 폴백)
    //    4c) 직하위 플러그인 폴더 (`cache`/`data`/`marketplaces`/`store`/`synced` 제외)
    if let Some(home) = &effective_home {
        let user_plugins = home.join(".claude").join("plugins");

        // 4a) installed_plugins.json
        let installed_json = user_plugins.join("installed_plugins.json");
        if let Ok(raw) = std::fs::read_to_string(&installed_json) {
            if let Ok(val) = serde_json::from_str::<Value>(raw.trim_start_matches('\u{feff}')) {
                if let Some(plugins_map) = val.get("plugins").and_then(|v| v.as_object()) {
                    let mut keys: Vec<&String> = plugins_map.keys().collect();
                    keys.sort();
                    for plugin_key in keys {
                        let marketplace = plugin_key.split_once('@').map(|(_, m)| m.to_string());
                        let entries = match plugins_map.get(plugin_key) {
                            Some(Value::Array(arr)) => arr.as_slice(),
                            _ => &[],
                        };
                        for item in entries {
                            let Some(install_path) = item.get("installPath").and_then(|v| v.as_str()) else {
                                continue;
                            };
                            let scope = item.get("scope").and_then(|v| v.as_str()).map(String::from);
                            let ver = item.get("version").and_then(|v| v.as_str()).map(String::from);
                            try_add(
                                Path::new(install_path),
                                "claude-installed",
                                marketplace.clone(),
                                scope,
                                ver,
                                true,
                            );
                        }
                    }
                }
            }
        }

        // 4b) cache/<marketplace>/<plugin>/<version>/
        let cache_dir = user_plugins.join("cache");
        if let Ok(mkts) = std::fs::read_dir(&cache_dir) {
            let mut mkt_dirs: Vec<PathBuf> = mkts.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
            mkt_dirs.sort();
            for mkt_dir in mkt_dirs {
                let mkt_name = mkt_dir.file_name().and_then(|n| n.to_str()).map(String::from);
                if let Ok(plugs) = std::fs::read_dir(&mkt_dir) {
                    let mut plug_dirs: Vec<PathBuf> = plugs.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
                    plug_dirs.sort();
                    for plug_dir in plug_dirs {
                        if let Ok(vers) = std::fs::read_dir(&plug_dir) {
                            let mut ver_dirs: Vec<PathBuf> = vers
                                .flatten()
                                .map(|e| e.path())
                                .filter(|p| p.is_dir() && !p.join(".orphaned_at").exists())
                                .collect();
                            ver_dirs.sort();
                            if let Some(latest) = ver_dirs.pop() {
                                let ver_name = latest.file_name().and_then(|n| n.to_str()).map(String::from);
                                try_add(
                                    &latest,
                                    "claude-cache",
                                    mkt_name.clone(),
                                    Some("user".into()),
                                    ver_name,
                                    true,
                                );
                            }
                        }
                    }
                }
            }
        }

        // 4c) 직하위 폴더 (예약 관리 폴더 제외)
        if let Ok(rd) = std::fs::read_dir(&user_plugins) {
            let mut dirs: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
            dirs.sort();
            for d in dirs {
                let fname = d.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if matches!(fname, "cache" | "data" | "marketplaces" | "store" | "synced") {
                    continue;
                }
                try_add(&d, "user-.claude/plugins", None, Some("user".into()), None, true);
            }
        }
    }

    addons
}

/// 활성화된 Claude Code 애드온/플러그인만 반환한다.
pub fn discover_claude_addons(cwd: &Path, home_dir: Option<&Path>) -> Vec<ClaudeAddonRecord> {
    discover_claude_addons_scoped(cwd, home_dir, true)
}

/// [`Scope`] 에 따라 활성화된 애드온만 반환한다.
pub fn discover_claude_addons_scoped(
    cwd: &Path,
    home_dir: Option<&Path>,
    scope: impl Into<Scope>,
) -> Vec<ClaudeAddonRecord> {
    discover_all_claude_addons_scoped(cwd, home_dir, scope)
        .into_iter()
        .filter(|a| a.enabled)
        .collect()
}

/// Claude Code 에이전트 정의(`.claude/agents/*.md`, 플러그인 `agents/*.md`, `~/.claude/agents/*.md`) 수집.
pub fn discover_claude_agents(cwd: &Path, home_dir: Option<&Path>) -> Vec<ClaudeAgentRecord> {
    discover_claude_agents_scoped(cwd, home_dir, true)
}

fn discover_claude_agents_scoped(cwd: &Path, home_dir: Option<&Path>, scope: impl Into<Scope>) -> Vec<ClaudeAgentRecord> {
    let effective_home = home_dir.map(PathBuf::from).or_else(user_home_dir);
    let mut out = Vec::new();
    let mut seen = HashSet::new();

    let mut collect_dir = |dir: &Path, source: &str, plugin_name: Option<&str>| {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        entries.sort();
        for p in entries {
            if !p.is_file()
                || !p
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.eq_ignore_ascii_case("md"))
                    .unwrap_or(false)
            {
                continue;
            }
            let Ok(raw) = std::fs::read_to_string(&p) else {
                continue;
            };
            let (meta, body) = split_md_frontmatter(&raw);
            let stem = p
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("agent")
                .to_string();
            let raw_name = meta.get("name").cloned().unwrap_or(stem);
            let full_name = match plugin_name {
                Some(pn) if !pn.is_empty() => format!("{pn}:{raw_name}"),
                _ => raw_name,
            };
            if !seen.insert(full_name.to_lowercase()) {
                continue;
            }
            let description = meta
                .get("description")
                .cloned()
                .unwrap_or_else(|| first_nonempty_line(&body));
            let model = meta.get("model").cloned().unwrap_or_default();
            out.push(ClaudeAgentRecord {
                name: full_name,
                description,
                model,
                path: p.to_string_lossy().to_string(),
                source: source.to_string(),
                plugin_name: plugin_name.map(String::from),
            });
        }
    };

    collect_dir(&cwd.join(".claude").join("agents"), "workspace-.claude/agents", None);
    for addon in discover_claude_addons_scoped(cwd, effective_home.as_deref(), scope) {
        for adir in &addon.agents_dirs {
            collect_dir(
                Path::new(adir),
                &format!("addon:{}", addon.name),
                Some(&addon.name),
            );
        }
    }
    if let Some(home) = &effective_home {
        collect_dir(&home.join(".claude").join("agents"), "user-.claude/agents", None);
    }
    out
}

/// `~/.claude/plugins/known_marketplaces.json` 에 등록된 Claude Code 마켓플레이스 카탈로그를 탐색한다.
pub fn discover_claude_marketplaces(home_dir: Option<&Path>) -> Vec<ClaudeMarketplaceInfo> {
    let effective_home = home_dir.map(PathBuf::from).or_else(user_home_dir);
    let Some(home) = effective_home else {
        return Vec::new();
    };
    let km_path = home.join(".claude").join("plugins").join("known_marketplaces.json");
    let Ok(raw) = std::fs::read_to_string(&km_path) else {
        return Vec::new();
    };
    let Ok(val) = serde_json::from_str::<Value>(raw.trim_start_matches('\u{feff}')) else {
        return Vec::new();
    };
    let Some(obj) = val.as_object() else {
        return Vec::new();
    };
    let mut keys: Vec<&String> = obj.keys().collect();
    keys.sort();
    let mut markets = Vec::new();
    for mkt_name in keys {
        let Some(loc) = obj
            .get(mkt_name)
            .and_then(|v| v.get("installLocation"))
            .and_then(|v| v.as_str())
        else {
            continue;
        };
        let loc_path = Path::new(loc);
        let mut plugins = Vec::new();
        let manifest_path = loc_path.join(".claude-plugin").join("marketplace.json");
        if let Ok(mraw) = std::fs::read_to_string(&manifest_path) {
            if let Ok(mval) = serde_json::from_str::<Value>(mraw.trim_start_matches('\u{feff}')) {
                if let Some(arr) = mval.get("plugins").and_then(|v| v.as_array()) {
                    for p in arr {
                        let Some(pname) = p.get("name").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) else {
                            continue;
                        };
                        let desc = p.get("description").and_then(|v| v.as_str()).unwrap_or("").to_string();
                        let cat = p.get("category").and_then(|v| v.as_str()).unwrap_or("").to_string();
                        let (local_path, source_url) = match p.get("source") {
                            Some(Value::String(s)) => {
                                let lp = safe_manifest_subpath(loc_path, s)
                                    .filter(|resolved| resolved.is_dir())
                                    .map(|resolved| resolved.to_string_lossy().to_string());
                                (lp, None)
                            }
                            Some(Value::Object(so)) => {
                                let url = so.get("url").and_then(|v| v.as_str()).map(String::from);
                                (None, url)
                            }
                            _ => (None, None),
                        };
                        plugins.push(ClaudeMarketplacePlugin {
                            name: pname.to_string(),
                            marketplace: mkt_name.clone(),
                            description: desc,
                            category: cat,
                            local_path,
                            source_url,
                        });
                    }
                }
            }
        }
        markets.push(ClaudeMarketplaceInfo {
            name: mkt_name.clone(),
            install_location: loc.to_string(),
            plugins,
        });
    }
    markets
}

/// 플러그인 활성화/비활성화 상태를 `.connect-code/claude-addons.json` 에 기록한다.
pub fn set_plugin_enabled(cwd: &Path, target: &str, enabled: bool) -> Result<Value, String> {
    set_plugin_enabled_with_home(cwd, target, enabled, None, &[])
}

/// `home_dir` — 목록을 만든 홈. 목록에 보이는 플러그인은 끄고 켤 수 있어야 한다.
fn set_plugin_enabled_with_home(
    cwd: &Path,
    target: &str,
    enabled: bool,
    home_dir: Option<&Path>,
    configured: &[PathBuf],
) -> Result<Value, String> {
    let target = target.trim();
    if target.is_empty() {
        return Err("plugin name is required".to_string());
    }
    let mut reg = load_registry(cwd);
    // RC5-12(실행 QA 5차): 없는 플러그인을 켜도 "Enabled …" 라고 답했다(등록 파일은 그대로).
    // 등록 항목 · 꺼 둔 목록 · 발견된 애드온(작업 폴더 · 사용자 홈) 어디에도 없으면 실패로 알린다 —
    // `/plugin uninstall` 과 같은 규칙.
    // 49차 BUG-105: 끄기도 같다 — "Disabled" 라고 답하면 없는 플러그인을 껐다고 믿는다.
    let lower = target.to_lowercase();
    let store = crate::storage::settings_root(cwd);
    let known = reg.entries.iter().any(|e| e.id.eq_ignore_ascii_case(target))
        || reg.disabled_plugins.iter().any(|d| d.eq_ignore_ascii_case(target))
        || ["plugins", "addons"].iter().any(|d| store.join(d).join(target).is_dir())
        || configured.iter().any(|dir| {
            folder_name(dir).to_lowercase() == lower
                || inspect_addon_dir(dir, cwd, "settings").is_some_and(|rec| rec.id.to_lowercase() == lower || rec.name.to_lowercase() == lower)
        })
        || discover_all_claude_addons(cwd, None).iter().chain(discover_all_claude_addons(cwd, home_dir).iter()).any(|rec| {
            rec.id.to_lowercase() == lower
                || rec.name.to_lowercase() == lower
                || rec
                    .marketplace
                    .as_deref()
                    .map(|m| format!("{}@{}", rec.name, m).to_lowercase() == lower)
                    .unwrap_or(false)
        });
    if !known {
        return Err(crate::i18n::tr(
            &format!("'{target}' 플러그인이 없습니다. `/plugin list` 에서 이름을 확인하세요."),
            &format!("No registered or installed plugin found matching '{target}'. Check the name with `/plugin list`."),
        ));
    }
    for entry in &mut reg.entries {
        if entry.id.eq_ignore_ascii_case(target) {
            entry.enabled = enabled;
        }
    }
    reg.disabled_plugins.retain(|d| !d.eq_ignore_ascii_case(target));
    if !enabled {
        reg.disabled_plugins.push(target.to_string());
    }
    save_registry(cwd, &reg)?;
    let verb = if enabled { "Enabled" } else { "Disabled" };
    Ok(json!({
        "ok": true,
        "kind": "text",
        "plugin": target,
        "enabled": enabled,
        "text": format!("{verb} Claude plugin '{target}'."),
    }))
}

/// 로컬 경로 또는 마켓플레이스 이름(`name` 또는 `name@marketplace`)으로 Claude 플러그인을 설치/등록한다.
pub fn install_plugin_target(cwd: &Path, target: &str, home_dir: Option<&Path>) -> Result<Value, String> {
    let trimmed = target.trim().trim_matches('"').trim_matches('\'');
    if trimmed.is_empty() {
        return Err("Usage: /plugin install <local-path | plugin[@marketplace]>".to_string());
    }
    // 1. 로컬 경로가 실존하면 즉시 등록.
    let candidate = PathBuf::from(trimmed);
    let resolved = if candidate.is_absolute() {
        candidate
    } else {
        cwd.join(&candidate)
    };
    if resolved.exists() {
        return register_path(cwd, &resolved.to_string_lossy());
    }
    // 2. 마켓플레이스 카탈로그 검색 (`name` 또는 `name@marketplace`).
    let (want_name, want_mkt) = match trimmed.split_once('@') {
        Some((n, m)) => (n.trim(), Some(m.trim())),
        None => (trimmed, None),
    };
    let markets = discover_claude_marketplaces(home_dir);
    for mkt in &markets {
        if let Some(wm) = want_mkt {
            if !mkt.name.eq_ignore_ascii_case(wm) {
                continue;
            }
        }
        if let Some(found) = mkt.plugins.iter().find(|p| p.name.eq_ignore_ascii_case(want_name)) {
            if let Some(lp) = &found.local_path {
                return register_path(cwd, lp);
            }
            if let Some(url) = &found.source_url {
                return Err(format!(
                    "Plugin '{}@{}' is a remote git plugin ({url}). Clone it locally and run `/plugin install <local-path>`.",
                    found.name, mkt.name
                ));
            }
        }
    }
    Err(format!(
        "Plugin or path '{trimmed}' not found locally or in known Claude marketplaces."
    ))
}

// ---------------------------------------------------------------- 스킬/커맨드 탐색

/// Claude Code 호환 스킬(`SKILL.md` 및 `.claude/skills/*.md`) 수집.
pub fn discover_claude_skills(cwd: &Path, home_dir: Option<&Path>) -> Vec<SkillRecord> {
    discover_claude_skills_scoped(cwd, home_dir, true)
}

/// `include_global_home` 에 따라 사용자 홈(`~/.claude/skills/`, `~/.claude/plugins/`) 포함 여부를 제어하는 스킬 수집기.
pub fn discover_claude_skills_scoped(
    cwd: &Path,
    home_dir: Option<&Path>,
    scope: impl Into<Scope>,
) -> Vec<SkillRecord> {
    let scope: Scope = scope.into();
    let effective_home = if scope.global_home {
        home_dir.map(PathBuf::from).or_else(user_home_dir)
    } else {
        None
    };
    let mut skills: Vec<SkillRecord> = Vec::new();
    let mut seen_paths: HashSet<String> = HashSet::new();
    let mut seen_names: HashSet<String> = HashSet::new();

    let mut push_dedup = |items: Vec<SkillRecord>| {
        for rec in items {
            let key = normalize_path_key(Path::new(&rec.path));
            let name_key = rec.name.trim().to_lowercase();
            if !seen_paths.insert(key) {
                continue;
            }
            if !name_key.is_empty() && !seen_names.insert(name_key) {
                continue;
            }
            skills.push(rec);
        }
    };

    // 1. 등록 저장소의 스킬 항목.
    let reg = load_registry(cwd);
    for entry in &reg.entries {
        if !entry.enabled || entry.kind != "skill" {
            continue;
        }
        let p = PathBuf::from(&entry.path);
        if p.is_file() {
            if let Ok(raw) = crate::p11_runtime::read_skill_text(&p) {
                if let Some(rec) = parse_skill(&raw, &p.to_string_lossy()) {
                    push_dedup(vec![rec]);
                }
            }
        } else if p.is_dir() {
            let mut tmp = Vec::new();
            collect_skills_from_dir(&p, &mut tmp, 0);
            push_dedup(tmp);
        }
    }

    // 2. 워크스페이스 `.claude/skills/`.
    let ws_claude_skills = cwd.join(".claude").join("skills");
    if ws_claude_skills.is_dir() {
        let mut tmp = Vec::new();
        collect_skills_from_dir(&ws_claude_skills, &mut tmp, 0);
        push_dedup(tmp);
    }

    // 3. 탐색된 애드온/플러그인 내부의 `skills/`.
    let addons = discover_claude_addons_scoped(cwd, effective_home.as_deref(), scope);
    for addon in &addons {
        for sdir in &addon.skills_dirs {
            let mut tmp = Vec::new();
            collect_skills_from_dir(Path::new(sdir), &mut tmp, 0);
            push_dedup(tmp);
        }
    }

    // 4. 사용자 홈 `~/.claude/skills/`.
    if let Some(home) = &effective_home {
        let user_skills = home.join(".claude").join("skills");
        if user_skills.is_dir() {
            let mut tmp = Vec::new();
            collect_skills_from_dir(&user_skills, &mut tmp, 0);
            push_dedup(tmp);
        }
    }

    skills
}

fn collect_skills_from_dir(dir: &Path, out: &mut Vec<SkillRecord>, depth: usize) {
    if depth > 4 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            let dir_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            // .trash · 숨김 폴더(.git 등) · synced 미러 · node_modules · target 은 스킬로 수집하지 않는다.
            let skip = dir_name.starts_with('.')
                || matches!(dir_name, "node_modules" | "target" | "synced");
            if !skip {
                collect_skills_from_dir(&path, out, depth + 1);
            }
        } else if path.is_file() {
            let fname = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            let is_skill_md = fname.eq_ignore_ascii_case("SKILL.md")
                || (depth == 0 && fname.to_lowercase().ends_with(".md"));
            if is_skill_md {
                if let Ok(raw) = crate::p11_runtime::read_skill_text(&path) {
                    if let Some(rec) = parse_skill(&raw, &path.to_string_lossy()) {
                        out.push(rec);
                    }
                }
            }
        }
    }
}

/// Claude Code 커스텀 슬래시 커맨드(`.claude/commands/*.md`, 플러그인 `commands/*.md`) 탐색.
pub fn discover_claude_commands(cwd: &Path, home_dir: Option<&Path>) -> Vec<ClaudeCommandRecord> {
    discover_claude_commands_scoped(cwd, home_dir, true)
}

fn discover_claude_commands_scoped(cwd: &Path, home_dir: Option<&Path>, scope: impl Into<Scope>) -> Vec<ClaudeCommandRecord> {
    let scope: Scope = scope.into();
    let effective_home = scope.global_home.then(|| home_dir.map(PathBuf::from).or_else(user_home_dir)).flatten();
    let mut commands: Vec<ClaudeCommandRecord> = Vec::new();
    let mut seen_names: HashSet<String> = HashSet::new();

    let mut collect_from = |base: &Path, source: &str, plugin_name: Option<&str>| {
        if !base.is_dir() {
            return;
        }
        let mut found = Vec::new();
        collect_commands_recursive(base, base, source, plugin_name, &mut found, 0);
        for cmd in found {
            let key = cmd.name.to_lowercase();
            if seen_names.insert(key) {
                commands.push(cmd);
            }
        }
    };

    // 1. 워크스페이스 `.claude/commands/`.
    collect_from(&cwd.join(".claude").join("commands"), "workspace-.claude/commands", None);

    // 2. 애드온/플러그인 `commands/`.
    let addons = discover_claude_addons_scoped(cwd, effective_home.as_deref(), scope);
    for addon in &addons {
        // 49차 BUG-105: 명령 이름은 공백에서 끊긴다 — 공백 있는 플러그인 이름은 `-` 로 잇는다.
        let prefix = addon.name.split_whitespace().collect::<Vec<_>>().join("-");
        for cdir in &addon.commands_dirs {
            collect_from(
                Path::new(cdir),
                &format!("addon:{}", addon.name),
                Some(&prefix),
            );
        }
    }

    // 3. 사용자 홈 `~/.claude/commands/`.
    if let Some(home) = &effective_home {
        collect_from(&home.join(".claude").join("commands"), "user-.claude/commands", None);
    }

    commands
}

fn collect_commands_recursive(
    root: &Path,
    dir: &Path,
    source: &str,
    plugin_name: Option<&str>,
    out: &mut Vec<ClaudeCommandRecord>,
    depth: usize,
) {
    if depth > 3 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            collect_commands_recursive(root, &path, source, plugin_name, out, depth + 1);
        } else if path.is_file()
            && path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case("md"))
                .unwrap_or(false)
        {
            let Ok(raw) = std::fs::read_to_string(&path) else {
                continue;
            };
            let rel = path.strip_prefix(root).unwrap_or(&path);
            let stem = rel
                .with_extension("")
                .to_string_lossy()
                .replace('\\', ":")
                .replace('/', ":");
            let cmd_name = match plugin_name {
                Some(p) if !p.is_empty() => format!("{p}:{stem}"),
                _ => stem,
            };
            let (meta, body) = split_md_frontmatter(&raw);
            let description = meta
                .get("description")
                .cloned()
                .unwrap_or_else(|| first_nonempty_line(&body));
            let argument_hint = meta.get("argument-hint").cloned().unwrap_or_default();
            out.push(ClaudeCommandRecord {
                name: cmd_name,
                description,
                argument_hint,
                body: body.trim().to_string(),
                path: path.to_string_lossy().to_string(),
                source: source.to_string(),
                plugin_name: plugin_name.map(String::from),
            });
        }
    }
}

fn split_md_frontmatter(raw: &str) -> (HashMap<String, String>, String) {
    let mut meta = HashMap::new();
    let trimmed = raw.trim_start_matches('\u{feff}');
    if let Some(rest) = trimmed.strip_prefix("---") {
        let rest = rest.trim_start_matches(['\r', '\n']);
        if let Some(end_idx) = rest.find("\n---") {
            let fm = &rest[..end_idx];
            for line in fm.lines() {
                if let Some((k, v)) = line.split_once(':') {
                    meta.insert(
                        k.trim().to_lowercase(),
                        v.trim().trim_matches('"').trim_matches('\'').to_string(),
                    );
                }
            }
            let after = &rest[end_idx + 4..];
            let body = after.trim_start_matches(['\r', '\n']).to_string();
            return (meta, body);
        }
    }
    (meta, trimmed.to_string())
}

fn first_nonempty_line(s: &str) -> String {
    s.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(|l| l.trim_start_matches('#').trim().to_string())
        .unwrap_or_default()
}

/// `/<cmd> <args>` 프롬프트를 Claude Code 커맨드로 매칭해 본문을 전개한다.
/// 매칭되면 `(커맨드 메타, 전개된 프롬프트)` 반환.
pub fn expand_claude_command(
    prompt: &str,
    cwd: &Path,
    home_dir: Option<&Path>,
    settings: &Value,
) -> Option<(ClaudeCommandRecord, String)> {
    if settings.pointer("/integrations/claudeCompat/enabled").and_then(Value::as_bool) == Some(false) {
        return None;
    }
    let trimmed = prompt.trim();
    let rest = trimmed.strip_prefix('/')?;
    if rest.is_empty() {
        return None;
    }
    let (cmd_token, args) = match rest.split_once(|c: char| c.is_whitespace()) {
        Some((c, a)) => (c.trim(), a.trim()),
        None => (rest.trim(), ""),
    };
    if cmd_token.is_empty() {
        return None;
    }
    // 전역 `~/.claude` 는 스킬·플러그인과 같이 켠 경우에만(홈을 직접 준 호출은 그 홈을 본다).
    let scope = Scope { global_home: home_dir.is_some() || auto_load_global_claude_plugins(settings), plugins: plugins_enabled(settings) };
    let commands = discover_claude_commands_scoped(cwd, home_dir, scope);
    // 정확 일치 우선; 플러그인 접두 `<plugin>:<cmd>` 의 짧은 이름 `<cmd>` 도 유일하면 허용.
    let matched = commands
        .iter()
        .find(|c| c.name.eq_ignore_ascii_case(cmd_token))
        .or_else(|| {
            let suffix = format!(":{}", cmd_token.to_lowercase());
            let cands: Vec<&ClaudeCommandRecord> = commands
                .iter()
                .filter(|c| c.name.to_lowercase().ends_with(&suffix))
                .collect();
            if cands.len() == 1 {
                Some(cands[0])
            } else {
                None
            }
        })?
        .clone();

    let expanded = fill_command_arguments(&matched.body, args);
    Some((matched, expanded))
}

/// 본문의 `$ARGUMENTS`·`$1…` 를 채운다. 자리 표시자가 없으면 인자를 뒤에 덧붙인다.
pub(crate) fn fill_command_arguments(body: &str, args: &str) -> String {
    let parts: Vec<&str> = args.split_whitespace().collect();
    // 본문을 한 번만 훑는다 — `$10` 을 `$1` 로 자르거나, 채워 넣은 인자 속 `$2` 를 다시 바꾸지 않는다.
    let (mut out, mut rest, mut has_placeholder) = (String::new(), body, false);
    while let Some(at) = rest.find('$') {
        out.push_str(&rest[..at]);
        let tail = &rest[at + 1..];
        if let Some(after) = tail.strip_prefix("ARGUMENTS") {
            if !after.chars().next().is_some_and(|c| c.is_ascii_alphanumeric() || c == '_') {
                out.push_str(args);
                has_placeholder = true;
                rest = after;
                continue;
            }
        }
        let digits = tail.len() - tail.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        let number = &tail[..digits];
        has_placeholder |= !number.is_empty() && number.parse::<usize>().is_ok_and(|n| n >= 1);
        match number.parse::<usize>().ok().and_then(|n| n.checked_sub(1)).and_then(|n| parts.get(n)) {
            Some(part) => out.push_str(part),
            None => {
                out.push('$');
                out.push_str(number);
            }
        }
        rest = &tail[digits..];
    }
    out.push_str(rest);
    if !has_placeholder && !args.is_empty() {
        out.push_str(&format!("\n\nArguments: {args}"));
    }
    out
}

impl ClaudeCompatSnapshot {
    pub fn load(cwd: &Path, home_dir: Option<&Path>) -> Self {
        Self::load_scoped(cwd, home_dir, true)
    }

    fn load_scoped(cwd: &Path, home_dir: Option<&Path>, plugins: bool) -> Self {
        let scope = Scope { global_home: true, plugins };
        ClaudeCompatSnapshot {
            addons: discover_claude_addons_scoped(cwd, home_dir, scope),
            mcp_servers: discover_claude_mcp_servers_scoped(cwd, home_dir, scope),
            skills: discover_claude_skills_scoped(cwd, home_dir, scope),
            commands: discover_claude_commands_scoped(cwd, home_dir, scope),
            agents: discover_claude_agents_scoped(cwd, home_dir, scope),
        }
    }
}

// ---------------------------------------------------------------- /plugin · /addons 슬래시 명령

/// `/plugin` · `/addons` — `[list|status|install <path|name[@mkt]>|uninstall <name>|enable <name>|disable <name>|search <q>|marketplace|inspect <name|path>]`
///
/// 목록은 실제로 읽히는 것만 보인다: 전역 `~/.claude` 는
/// `integrations.claudeCompat.autoLoadGlobalPlugins` 를 켠 경우에만 (BUG-611).
/// 설치 · 검색 같은 하위 명령은 전역 저장소를 계속 쓴다.
pub fn slash_plugin_scoped(cwd: &Path, raw_args: &str, scope: impl Into<Scope>) -> Value {
    slash_plugin_in(cwd, raw_args, scope.into(), &[])
}

/// 설정을 따르는 `/plugin` — `integrations.plugins.paths` 의 플러그인도 보이고 끄고 켠다(49차 BUG-105).
pub fn slash_plugin_with_settings(cwd: &Path, raw_args: &str, settings: &Value) -> Value {
    slash_plugin_in(cwd, raw_args, Scope::of(settings), &configured_plugin_paths(cwd, settings))
}

fn slash_plugin_in(cwd: &Path, raw_args: &str, scope: Scope, configured: &[PathBuf]) -> Value {
    let sub = raw_args.split_whitespace().next().unwrap_or("list");
    if scope.global_home || !matches!(sub, "list" | "status" | "reload") {
        return slash_addons_scoped(cwd, raw_args, None, scope.plugins, configured);
    }
    // 없는 폴더를 홈으로 주면 전역 항목이 없는 목록이 된다.
    let no_home = crate::storage::root(&cwd).join("no-global-claude-home");
    let mut report = slash_addons_scoped(cwd, raw_args, Some(&no_home), scope.plugins, configured);
    let note = crate::i18n::tr(
        "전역 ~/.claude 항목은 읽지 않으므로 표시하지 않습니다 (설정 integrations.claudeCompat.autoLoadGlobalPlugins 를 켜면 포함됩니다).",
        "Global ~/.claude items are not read, so they are not listed (turn on the setting integrations.claudeCompat.autoLoadGlobalPlugins to include them).",
    );
    for key in ["text", "message"] {
        if let Some(text) = report[key].as_str().map(|t| format!("{t}\n\n{note}")) {
            report[key] = Value::String(text);
        }
    }
    report
}

/// `/addons [list|status|register|install|unregister|remove|enable|disable|search|marketplace|inspect]`
pub fn slash_addons(cwd: &Path, raw_args: &str) -> Value {
    slash_addons_with_home(cwd, raw_args, None)
}

pub fn slash_addons_with_home(cwd: &Path, raw_args: &str, home_dir: Option<&Path>) -> Value {
    slash_addons_scoped(cwd, raw_args, home_dir, true, &[])
}

fn slash_addons_scoped(cwd: &Path, raw_args: &str, home_dir: Option<&Path>, plugins: bool, configured: &[PathBuf]) -> Value {
    let trimmed = raw_args.trim();
    let (sub, rest) = match trimmed.split_once(|c: char| c.is_whitespace()) {
        Some((s, r)) => (s.trim(), r.trim()),
        None => (if trimmed.is_empty() { "list" } else { trimmed }, ""),
    };

    match sub {
        "help" | "--help" | "-h" => {
            let text = "Usage: /plugin [list|status|install <src>|enable <name>|disable <name>|remove <name>|search <q>|inspect <name>|reload]\nAlias: /addons";
            json!({
                "ok": true,
                "kind": "info",
                "text": text,
                "message": text,
            })
        }
        "list" | "status" | "reload" => {
            let snap = ClaudeCompatSnapshot::load_scoped(cwd, home_dir, plugins);
            let on_off = |on: bool| if on { crate::i18n::tr("켜짐", "enabled") } else { crate::i18n::tr("꺼짐", "disabled") };
            let mut all_addons = discover_all_claude_addons_scoped(cwd, home_dir, Scope { global_home: true, plugins });
            // 설정 경로의 플러그인 — 정의 파일이 없는(훅만 있는) 폴더도 폴더 이름으로 보인다.
            let mut bare: Vec<String> = Vec::new();
            // 머리 줄의 숫자 — 위 목록의 설정 경로 플러그인도 세고, 읽히는 것이 없는 폴더는 세지 않는다.
            let (mut bare_total, mut configured_enabled) = (0, 0);
            for dir in configured {
                let off = plugin_dir_disabled(cwd, dir, home_dir.is_none());
                let shown = dir.to_string_lossy().replace('\\', "/");
                match inspect_addon_dir(dir, cwd, "settings") {
                    Some(mut rec) if !all_addons.iter().any(|a| a.root_dir == rec.root_dir) => {
                        rec.enabled = plugins && !off;
                        // 설정 경로에서는 명령 · 에이전트를 읽지 않고, 묶음 저장소의 하위 훅도 읽지 않는다.
                        rec.commands_dirs.clear();
                        rec.agents_dirs.clear();
                        if rec.manifest_path.as_deref().is_some_and(|m| m.ends_with("marketplace.json")) {
                            let own = dir.join("hooks").join("hooks.json");
                            rec.hooks_paths.retain(|h| Path::new(h) == own);
                        }
                        configured_enabled += usize::from(rec.enabled && rec.error.is_none());
                        all_addons.push(rec);
                    }
                    Some(_) => {}
                    None if dir.is_dir() => {
                        let readable = dir.join("hooks.json").is_file();
                        let state = if !readable {
                            crate::i18n::tr("오류: 플러그인 파일이 없습니다", "error: no plugin files in the folder")
                        } else {
                            on_off(plugins && !off)
                        };
                        bare_total += usize::from(readable);
                        configured_enabled += usize::from(readable && plugins && !off);
                        bare.push(format!("- {} [{state}] (settings) — {shown}", folder_name(dir)));
                    }
                    None => {
                        let why = crate::i18n::tr("없음: 폴더를 찾을 수 없습니다", "missing: folder not found");
                        bare.push(format!("- {} [{why}] (settings) — {shown}", folder_name(dir)));
                    }
                }
            }
            let mut lines: Vec<String> = Vec::new();
            let (total, on) = (all_addons.len() + bare_total, snap.addons.len() + configured_enabled);
            let (servers, skills, commands, agents) = (snap.mcp_servers.len(), snap.skills.len(), snap.commands.len(), snap.agents.len());
            lines.push(crate::i18n::tr(
                &format!("Claude Code 호환 항목 — 플러그인 {total}개(켜짐 {on}개), MCP 서버 {servers}개, 스킬 {skills}개, 명령 {commands}개, 에이전트 {agents}개"),
                &format!("Claude Code Plugins & Compatibility — {total} plugin(s) ({on} enabled), {servers} MCP server(s), {skills} skill(s), {commands} command(s), {agents} agent(s)"),
            ));
            if !plugins {
                lines.push(crate::i18n::tr(
                    "플러그인 통합이 꺼져 있어 설치한 플러그인은 동작하지 않습니다 (설정 integrations.plugins.enabled).",
                    "Plugin integration is off, so installed plugins do nothing (setting integrations.plugins.enabled).",
                ));
            }
            // 49차 BUG-105: 등록했는데 폴더가 없거나 플러그인이 아니게 된 항목은 빠뜨리지 않고 알린다.
            let missing: Vec<String> = load_registry(cwd)
                .entries
                .iter()
                .filter(|e| e.kind == "addon")
                .filter(|e| inspect_addon_dir(Path::new(&e.path), cwd, "registered").is_none())
                .map(|e| {
                    let why = if Path::new(&e.path).is_dir() {
                        crate::i18n::tr("오류: 플러그인 파일이 없습니다", "error: no plugin files in the folder")
                    } else {
                        crate::i18n::tr("없음: 폴더를 찾을 수 없습니다", "missing: folder not found")
                    };
                    format!("- {} [{why}] — {}", e.id, e.path)
                })
                .collect();
            if !all_addons.is_empty() || !missing.is_empty() || !bare.is_empty() {
                lines.push(crate::i18n::tr("\n[플러그인]", "\n[Plugins / Add-ons]"));
                lines.extend(missing);
                lines.extend(bare);
                for a in &all_addons {
                    let st = match &a.error {
                        Some(reason) => crate::i18n::tr(&format!("오류: {reason}"), &format!("error: {reason}")),
                        None => on_off(a.enabled),
                    };
                    let mkt = a.marketplace.as_deref().map(|m| format!("@{m}")).unwrap_or_default();
                    lines.push(format!(
                        "- {}{} (v{}, {}) [{}] — skills:{}, commands:{}, agents:{}, hooks:{}, mcp:{}",
                        a.name,
                        mkt,
                        a.version,
                        st,
                        a.source,
                        a.skills_dirs.len(),
                        a.commands_dirs.len(),
                        a.agents_dirs.len(),
                        a.hooks_paths.len(),
                        a.mcp_server_names.len()
                    ));
                }
            }
            if !snap.mcp_servers.is_empty() {
                lines.push(crate::i18n::tr("\n[MCP 서버]", "\n[MCP Servers]"));
                for m in &snap.mcp_servers {
                    let st = on_off(m.config.enabled);
                    lines.push(format!(
                        "- {} ({}, {}) [{}]",
                        m.config.name, m.config.transport, st, m.source
                    ));
                }
            }
            if !snap.skills.is_empty() {
                lines.push(crate::i18n::tr("\n[스킬]", "\n[Skills]"));
                for s in &snap.skills {
                    lines.push(format!("- {} — {}", s.name, s.description));
                }
            }
            if !snap.commands.is_empty() {
                lines.push(crate::i18n::tr("\n[슬래시 명령]", "\n[Slash Commands]"));
                for c in &snap.commands {
                    lines.push(format!("- /{} [{}] — {}", c.name, c.source, c.description));
                }
            }
            if !snap.agents.is_empty() {
                lines.push(crate::i18n::tr("\n[에이전트]", "\n[Agents]"));
                for ag in &snap.agents {
                    lines.push(format!("- {} [{}] — {}", ag.name, ag.source, ag.description));
                }
            }
            if all_addons.is_empty()
                && snap.mcp_servers.is_empty()
                && snap.skills.is_empty()
                && snap.commands.is_empty()
                && snap.agents.is_empty()
            {
                lines.push(crate::i18n::tr(
                    "Claude Code 플러그인 · MCP 서버 · 스킬 · 명령이 없습니다. `/plugin install <경로|이름[@마켓]>` 로 설치하거나 `/plugin search <검색어>` 로 찾아보세요.",
                    "No Claude Code plugins, MCP servers, skills, or commands found. Use `/plugin install <path|name[@marketplace]>` or `/plugin search <query>`.",
                ));
            }
            let total = all_addons.len()
                + snap.mcp_servers.len()
                + snap.skills.len()
                + snap.commands.len()
                + snap.agents.len();
            json!({
                "ok": true,
                "kind": "text",
                "count": total,
                "addons": all_addons,
                "mcpServers": snap.mcp_servers,
                "skills": snap.skills.iter().map(|s| json!({
                    "name": s.name,
                    "description": s.description,
                    "path": s.path,
                })).collect::<Vec<_>>(),
                "commands": snap.commands.iter().map(|c| json!({
                    "name": c.name,
                    "description": c.description,
                    "source": c.source,
                    "path": c.path,
                })).collect::<Vec<_>>(),
                "agents": snap.agents,
                "text": lines.join("\n"),
            })
        }
        "register" | "add" | "install" => match install_plugin_target(cwd, rest, home_dir) {
            Ok(v) => v,
            Err(e) => json!({ "ok": false, "kind": "error", "message": e }),
        },
        "unregister" | "remove" | "uninstall" => match unregister_entry(cwd, rest, home_dir) {
            Ok(true) => json!({
                "ok": true,
                "kind": "text",
                "text": crate::i18n::tr(&format!("'{rest}' 등록을 지웠습니다."), &format!("Unregistered '{rest}' from Claude Code plugin registry.")),
            }),
            Ok(false) => json!({
                "ok": false,
                "kind": "error",
                "message": crate::i18n::tr(&format!("'{rest}' (으)로 등록한 항목이 없습니다."), &format!("No registered entry found matching '{rest}'.")),
            }),
            Err(e) => json!({ "ok": false, "kind": "error", "message": e }),
        },
        "enable" => match set_plugin_enabled_with_home(cwd, rest, true, home_dir, configured) {
            Ok(v) => v,
            Err(e) => json!({ "ok": false, "kind": "error", "message": e }),
        },
        "disable" => match set_plugin_enabled_with_home(cwd, rest, false, home_dir, configured) {
            Ok(v) => v,
            Err(e) => json!({ "ok": false, "kind": "error", "message": e }),
        },
        "marketplace" | "marketplaces" => {
            let markets = discover_claude_marketplaces(home_dir);
            let mut lines = vec![format!("Known Claude Marketplaces ({})", markets.len())];
            for m in &markets {
                let local_cnt = m.plugins.iter().filter(|p| p.local_path.is_some()).count();
                lines.push(format!(
                    "- {} — {} plugin(s) ({} local) [{}]",
                    m.name,
                    m.plugins.len(),
                    local_cnt,
                    m.install_location
                ));
            }
            if markets.is_empty() {
                lines.push("No marketplaces found in ~/.claude/plugins/known_marketplaces.json.".into());
            }
            json!({
                "ok": true,
                "kind": "text",
                "marketplaces": markets,
                "text": lines.join("\n"),
            })
        }
        "search" | "browse" => {
            let q = rest.to_lowercase();
            let markets = discover_claude_marketplaces(home_dir);
            let mut hits: Vec<&ClaudeMarketplacePlugin> = Vec::new();
            for m in &markets {
                for p in &m.plugins {
                    if q.is_empty()
                        || p.name.to_lowercase().contains(&q)
                        || p.description.to_lowercase().contains(&q)
                        || p.category.to_lowercase().contains(&q)
                        || p.marketplace.to_lowercase().contains(&q)
                    {
                        hits.push(p);
                    }
                }
            }
            let total = hits.len();
            let shown: Vec<&ClaudeMarketplacePlugin> = hits.into_iter().take(40).collect();
            let mut lines = vec![format!("Claude Plugin Marketplace matches: {total} (showing {})", shown.len())];
            for p in &shown {
                let loc = if p.local_path.is_some() { "local" } else { "git" };
                let desc = if p.description.chars().count() > 90 {
                    format!("{}...", p.description.chars().take(90).collect::<String>())
                } else {
                    p.description.clone()
                };
                lines.push(format!("- {}@{} [{}] — {}", p.name, p.marketplace, loc, desc));
            }
            json!({
                "ok": true,
                "kind": "text",
                "total": total,
                "plugins": shown,
                "text": lines.join("\n"),
            })
        }
        "inspect" => {
            if rest.is_empty() {
                return json!({
                    "ok": false,
                    "kind": "error",
                    "message": "Usage: /plugin inspect <name|path>",
                });
            }
            // 로컬 경로가 직접 주어졌으면 즉시 분석.
            let candidate = PathBuf::from(rest.trim_matches('"').trim_matches('\''));
            let resolved = if candidate.is_absolute() { candidate } else { cwd.join(&candidate) };
            if resolved.is_dir() {
                if let Some(a) = inspect_addon_dir(&resolved, cwd, "inspect") {
                    return json!({
                        "ok": true,
                        "kind": "text",
                        "addon": a,
                        "text": format!(
                            "Plugin '{}' (v{})\nRoot: {}\nManifest: {:?}\nMCP: {:?}\nSkills dirs: {:?}\nCommands dirs: {:?}\nAgents dirs: {:?}\nHooks: {:?}",
                            a.name, a.version, a.root_dir, a.manifest_path, a.mcp_server_names, a.skills_dirs, a.commands_dirs, a.agents_dirs, a.hooks_paths
                        ),
                    });
                }
            }
            let all_addons = discover_all_claude_addons(cwd, home_dir);
            let snap = ClaudeCompatSnapshot::load(cwd, home_dir);
            if let Some(a) = all_addons.iter().find(|a| {
                a.id.eq_ignore_ascii_case(rest)
                    || a.name.eq_ignore_ascii_case(rest)
                    || a.marketplace
                        .as_deref()
                        .map(|m| format!("{}@{}", a.name, m).eq_ignore_ascii_case(rest))
                        .unwrap_or(false)
            }) {
                return json!({
                    "ok": true,
                    "kind": "text",
                    "addon": a,
                    "text": format!(
                        "Plugin '{}' (v{}, enabled={})\nRoot: {}\nSource: {}\nMCP: {:?}\nSkills dirs: {:?}\nCommands dirs: {:?}\nAgents dirs: {:?}\nHooks: {:?}",
                        a.name, a.version, a.enabled, a.root_dir, a.source, a.mcp_server_names, a.skills_dirs, a.commands_dirs, a.agents_dirs, a.hooks_paths
                    ),
                });
            }
            if let Some(m) = snap.mcp_servers.iter().find(|m| m.config.name.eq_ignore_ascii_case(rest)) {
                return json!({
                    "ok": true,
                    "kind": "text",
                    "mcpServer": m,
                    "text": format!(
                        "MCP Server '{}' ({}, enabled={})\nSource: {} ({})",
                        m.config.name, m.config.transport, m.config.enabled, m.source, m.source_path
                    ),
                });
            }
            if let Some(s) = snap.skills.iter().find(|s| s.name.eq_ignore_ascii_case(rest)) {
                return json!({
                    "ok": true,
                    "kind": "text",
                    "skill": { "name": s.name, "description": s.description, "path": s.path },
                    "text": format!("Skill '{}'\nPath: {}\nDescription: {}", s.name, s.path, s.description),
                });
            }
            if let Some(c) = snap.commands.iter().find(|c| c.name.eq_ignore_ascii_case(rest)) {
                return json!({
                    "ok": true,
                    "kind": "text",
                    "command": c,
                    "text": format!("Command '/{}'\nSource: {} ({})\nDescription: {}", c.name, c.source, c.path, c.description),
                });
            }
            json!({
                "ok": false,
                "kind": "error",
                "message": format!("No Claude Code plugin, MCP server, skill, or command named '{rest}'."),
            })
        }
        other => json!({
            "ok": false,
            "kind": "error",
            "message": format!(
                "Unknown /plugin subcommand \"{other}\". Use: list | status | install <path|name[@mkt]> | uninstall <name> | enable <name> | disable <name> | search <query> | marketplace | inspect <name|path>."
            ),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_ws(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("connect-claude-compat-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn parse_claude_mcp_json_expands_placeholders_and_converts_fields() {
        let ws = temp_ws("mcp-parse");
        let plugin_root = ws.join("my-plugin");
        let raw = r#"{
            "mcpServers": {
                "fs-tools": {
                    "command": "node",
                    "args": ["${CLAUDE_PLUGIN_ROOT}/server.js", "${WORKSPACE_ROOT}"],
                    "env": { "MODE": "${UNSET_VAR_XYZ:-prod}" }
                },
                "remote-sse": {
                    "type": "sse",
                    "url": "http://localhost:8787/mcp",
                    "headers": { "X-Client": "connect" }
                },
                "off-server": {
                    "command": "python",
                    "disabled": true,
                    "keepRunning": true
                }
            }
        }"#;
        let entries = parse_claude_mcp_json(
            raw,
            Some(&plugin_root),
            &ws,
            &plugin_root.join(".mcp.json"),
            "test",
        );
        assert_eq!(entries.len(), 3);
        let fs_srv = entries.iter().find(|e| e.config.name == "fs-tools").unwrap();
        assert_eq!(fs_srv.config.transport, "stdio");
        assert!(fs_srv.config.args[0].contains("my-plugin"));
        assert_eq!(fs_srv.config.args[1], ws.to_string_lossy());
        assert!(fs_srv.config.env.contains(&("MODE".into(), "prod".into())));
        assert!(fs_srv
            .config
            .env
            .contains(&("CLAUDE_PLUGIN_ROOT".into(), plugin_root.to_string_lossy().into_owned())));
        assert!(fs_srv.config.enabled);

        let sse_srv = entries.iter().find(|e| e.config.name == "remote-sse").unwrap();
        assert_eq!(sse_srv.config.transport, "http");
        assert_eq!(sse_srv.config.url, "http://localhost:8787/mcp");
        assert_eq!(sse_srv.config.headers, vec![("X-Client".into(), "connect".into())]);

        let off_srv = entries.iter().find(|e| e.config.name == "off-server").unwrap();
        assert!(!off_srv.config.enabled);
        assert_eq!((off_srv.config.keep_running, fs_srv.config.keep_running), (Some(true), None));

        // Regression test (BUG-002): settings.json containing statusLine with type="command"
        // must NOT be misidentified as an MCP server.
        let settings_raw = r#"{
            "statusLine": {
                "type": "command",
                "command": "node C:/Users/test/.claude/hud/omc-hud.mjs"
            }
        }"#;
        let false_entries = parse_claude_mcp_json(
            settings_raw,
            None,
            &ws,
            &ws.join(".claude").join("settings.json"),
            "user-.claude/settings.json",
        );
        assert!(false_entries.is_empty(), "statusLine must not be parsed as an MCP server");

        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn discover_claude_plugin_skills_commands_and_mcp_servers() {
        let ws = temp_ws("full");
        let home = temp_ws("home");

        // 1. Project .mcp.json
        std::fs::write(
            ws.join(".mcp.json"),
            r#"{ "mcpServers": { "proj-db": { "command": "npx", "args": ["-y", "db-mcp"] } } }"#,
        )
        .unwrap();

        // 2. Claude Code plugin under .claude/plugins/demo-addon/
        let addon_dir = ws.join(".claude").join("plugins").join("demo-addon");
        std::fs::create_dir_all(addon_dir.join(".claude-plugin")).unwrap();
        std::fs::create_dir_all(addon_dir.join("skills").join("review")).unwrap();
        std::fs::create_dir_all(addon_dir.join("commands")).unwrap();
        std::fs::write(
            addon_dir.join(".claude-plugin").join("plugin.json"),
            r#"{ "name": "demo-addon", "version": "1.2.0", "description": "Demo Claude plugin" }"#,
        )
        .unwrap();
        std::fs::write(
            addon_dir.join(".mcp.json"),
            r#"{ "mcpServers": { "addon-mcp": { "command": "node", "args": ["${CLAUDE_PLUGIN_ROOT}/index.js"] } } }"#,
        )
        .unwrap();
        std::fs::write(
            addon_dir.join("skills").join("review").join("SKILL.md"),
            "---\nname: claude-review\ndescription: Review code like Claude\n---\nCheck edge cases.",
        )
        .unwrap();
        std::fs::write(
            addon_dir.join("commands").join("audit.md"),
            "---\ndescription: Run security audit\n---\nAudit target: $ARGUMENTS",
        )
        .unwrap();

        // 3. User-level ~/.claude.json
        std::fs::write(
            home.join(".claude.json"),
            r#"{ "mcpServers": { "user-global": { "type": "http", "url": "http://localhost:9000/mcp" } } }"#,
        )
        .unwrap();

        let snap = ClaudeCompatSnapshot::load(&ws, Some(&home));
        assert_eq!(snap.addons.len(), 1);
        assert_eq!(snap.addons[0].name, "demo-addon");
        assert_eq!(snap.mcp_servers.len(), 3);
        assert!(snap.mcp_servers.iter().any(|m| m.config.name == "proj-db"));
        assert!(snap.mcp_servers.iter().any(|m| m.config.name == "addon-mcp"));
        assert!(snap.mcp_servers.iter().any(|m| m.config.name == "user-global"));

        assert!(snap.skills.iter().any(|s| s.name == "claude-review"));
        assert!(snap.commands.iter().any(|c| c.name == "demo-addon:audit"));

        // Expand command by full name and short name
        let off = serde_json::json!({ "integrations": { "claudeCompat": { "enabled": false } } });
        assert!(expand_claude_command("/audit src/lib.rs", &ws, Some(&home), &off).is_none(), "claudeCompat off");
        assert_eq!(fill_command_arguments("$1 $10 $100 $2", "a $1"), "a $10 $100 $1");
        let (cmd, expanded) = expand_claude_command("/demo-addon:audit src/main.rs", &ws, Some(&home), &Value::Null).unwrap();
        assert_eq!(cmd.name, "demo-addon:audit");
        assert_eq!(expanded, "Audit target: src/main.rs");

        let (_cmd2, expanded2) = expand_claude_command("/audit src/lib.rs", &ws, Some(&home), &Value::Null).unwrap();
        assert_eq!(expanded2, "Audit target: src/lib.rs");

        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn register_and_unregister_external_claude_addon_via_slash() {
        let ws = temp_ws("reg-ws");
        let ext = temp_ws("reg-ext");
        std::fs::create_dir_all(ext.join(".claude-plugin")).unwrap();
        std::fs::create_dir_all(ext.join("skills").join("helper")).unwrap();
        std::fs::write(
            ext.join(".claude-plugin").join("plugin.json"),
            r#"{ "name": "ext-kit", "version": "0.5.0" }"#,
        )
        .unwrap();
        std::fs::write(
            ext.join("skills").join("helper").join("SKILL.md"),
            "---\nname: ext-helper\ndescription: External helper skill\n---\nHelp body",
        )
        .unwrap();

        let reg_res = slash_addons(&ws, &format!("register {}", ext.display()));
        assert_eq!(reg_res["ok"], true, "register failed: {reg_res}");
        assert_eq!(reg_res["id"], "ext-kit");

        let list_res = slash_addons(&ws, "list");
        assert_eq!(list_res["ok"], true);
        assert!(list_res["addons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["name"] == "ext-kit"));
        assert!(list_res["skills"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["name"] == "ext-helper"));

        let inspect_res = slash_addons(&ws, "inspect ext-kit");
        assert_eq!(inspect_res["ok"], true);

        let unreg_res = slash_addons(&ws, "unregister ext-kit");
        assert_eq!(unreg_res["ok"], true);

        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&ext);
    }

    #[test]
    fn unregister_accepts_the_manifest_display_name_that_list_and_inspect_also_accept() {
        // 전체점검 QA item7: manifest 가 `name`(표시 이름) 과 `id`(저장되는 값)를 다르게 선언하면
        // list/inspect/enable 은 표시 이름("Ext Kit Display")으로도 찾지만, 예전 unregister_entry
        // 는 id("ext-kit-id")·경로만 받아 표시 이름을 거부했다 — list 화면에 뜨는 이름으로 지울
        // 수 없는 비대칭이었다. 표시 이름으로도 제거되는지 확인한다.
        let ws = temp_ws("reg-display-ws");
        let ext = temp_ws("reg-display-ext");
        std::fs::create_dir_all(ext.join(".claude-plugin")).unwrap();
        std::fs::write(
            ext.join(".claude-plugin").join("plugin.json"),
            r#"{ "name": "ExtKitDisplay", "id": "ext-kit-id", "version": "0.1.0" }"#,
        )
        .unwrap();

        let reg_res = slash_addons(&ws, &format!("register {}", ext.display()));
        assert_eq!(reg_res["ok"], true, "register failed: {reg_res}");
        assert_eq!(reg_res["id"], "ext-kit-id");

        // inspect 는 표시 이름으로 찾는다 (기존에도 동작).
        let inspect_res = slash_addons(&ws, "inspect ExtKitDisplay");
        assert_eq!(inspect_res["ok"], true, "inspect by display name failed: {inspect_res}");

        // unregister 도 같은 표시 이름을 받아들여야 한다 (수정 전에는 거부/오매칭 없음 보고).
        let unreg_res = slash_addons(&ws, "unregister ExtKitDisplay");
        assert_eq!(unreg_res["ok"], true, "unregister by display name failed: {unreg_res}");

        let list_res = slash_addons(&ws, "list");
        assert!(!list_res["addons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["name"] == "ExtKitDisplay"));

        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&ext);
    }

    #[test]
    fn installed_plugins_v2_and_marketplace_search_and_toggle() {
        let ws = temp_ws("v2-ws");
        let fake_home = temp_ws("v2-home");
        let plugins_root = fake_home.join(".claude").join("plugins");
        let cache_plug = plugins_root.join("cache").join("omc").join("sample-omc").join("5.0.0");
        std::fs::create_dir_all(cache_plug.join(".claude-plugin")).unwrap();
        std::fs::create_dir_all(cache_plug.join("skills").join("triage")).unwrap();
        std::fs::create_dir_all(cache_plug.join("agents")).unwrap();
        std::fs::write(
            cache_plug.join(".claude-plugin").join("plugin.json"),
            r#"{
              "name": "sample-omc",
              "version": "5.0.0",
              "description": "Sample installed Claude plugin",
              "mcpServers": "./.mcp.json"
            }"#,
        )
        .unwrap();
        std::fs::write(
            cache_plug.join(".mcp.json"),
            r#"{"mcpServers":{"omc-bridge":{"command":"node","args":["${CLAUDE_PLUGIN_ROOT}/bridge.cjs"]}}}"#,
        )
        .unwrap();
        std::fs::write(
            cache_plug.join("skills").join("triage").join("SKILL.md"),
            "---\nname: triage-issue\ndescription: Triage bugs\n---\nInspect logs first.",
        )
        .unwrap();
        std::fs::write(
            cache_plug.join("agents").join("reviewer.md"),
            "---\nname: reviewer\ndescription: Reviews PRs\nmodel: sonnet\n---\nCheck edge cases.",
        )
        .unwrap();
        std::fs::write(
            plugins_root.join("installed_plugins.json"),
            json!({
                "version": 2,
                "plugins": {
                    "sample-omc@omc": [{
                        "scope": "user",
                        "installPath": cache_plug.to_string_lossy(),
                        "version": "5.0.0"
                    }]
                }
            })
            .to_string(),
        )
        .unwrap();

        // known_marketplaces.json + local marketplace catalog
        let mkt_dir = plugins_root.join("marketplaces").join("local-mkt");
        std::fs::create_dir_all(mkt_dir.join(".claude-plugin")).unwrap();
        std::fs::create_dir_all(mkt_dir.join("plugins").join("doc-helper").join("skills").join("doc")).unwrap();
        std::fs::write(
            mkt_dir.join("plugins").join("doc-helper").join("skills").join("doc").join("SKILL.md"),
            "---\nname: doc-gen\ndescription: Generate docs\n---\nWrite markdown docs.",
        )
        .unwrap();
        std::fs::write(
            mkt_dir.join(".claude-plugin").join("marketplace.json"),
            json!({
                "name": "local-mkt",
                "plugins": [{
                    "name": "doc-helper",
                    "description": "Documentation helper plugin",
                    "category": "docs",
                    "source": "./plugins/doc-helper"
                }]
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            plugins_root.join("known_marketplaces.json"),
            json!({
                "local-mkt": {
                    "installLocation": mkt_dir.to_string_lossy()
                }
            })
            .to_string(),
        )
        .unwrap();

        // 1. installed_plugins.json 자동 발견 + CLAUDE_PLUGIN_ROOT env 주입 + agent/skill 발견
        let snap = ClaudeCompatSnapshot::load(&ws, Some(&fake_home));
        assert_eq!(snap.addons.len(), 1);
        assert_eq!(snap.addons[0].name, "sample-omc");
        assert_eq!(snap.addons[0].marketplace.as_deref(), Some("omc"));
        assert!(snap.skills.iter().any(|s| s.name == "triage-issue"));
        assert!(snap.agents.iter().any(|a| a.name == "sample-omc:reviewer"));
        let mcp = snap.mcp_servers.iter().find(|m| m.config.name == "omc-bridge").unwrap();
        assert!(mcp.config.env.iter().any(|(k, _)| k == "CLAUDE_PLUGIN_ROOT"));

        // 2. 마켓플레이스 검색 및 이름 기반 설치
        let search_res = slash_addons_with_home(&ws, "search doc-helper", Some(&fake_home));
        assert_eq!(search_res["ok"], true);
        assert_eq!(search_res["total"], 1);
        let install_res = slash_addons_with_home(&ws, "install doc-helper@local-mkt", Some(&fake_home));
        assert_eq!(install_res["ok"], true, "install 실패: {install_res}");
        let skills_after = discover_claude_skills(&ws, Some(&fake_home));
        assert!(skills_after.iter().any(|s| s.name == "doc-gen"));

        // 3. disable / enable 토글
        let dis = slash_addons_with_home(&ws, "disable sample-omc", Some(&fake_home));
        assert_eq!(dis["ok"], true);
        assert!(discover_claude_addons(&ws, Some(&fake_home)).iter().all(|a| a.name != "sample-omc"));
        let en = slash_addons_with_home(&ws, "enable sample-omc", Some(&fake_home));
        assert_eq!(en["ok"], true);
        assert!(discover_claude_addons(&ws, Some(&fake_home)).iter().any(|a| a.name == "sample-omc"));

        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&fake_home);
    }

    /// RC5-12(실행 QA 5차): 없는 플러그인을 켜면 실패이고 등록 파일은 바뀌지 않는다.
    #[test]
    fn rc5_12_enabling_an_unknown_plugin_fails_without_touching_the_registry() {
        let ws = std::env::temp_dir().join(format!("connect-plugin-ghost-{}", uuid::Uuid::new_v4().simple()));
        let home = ws.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let r = slash_addons_with_home(&ws, "enable ghost-plugin-rc5-12", Some(&home));
        assert_eq!(r["ok"], false, "{r}");
        assert!(r["message"].as_str().unwrap_or("").contains("ghost-plugin-rc5-12"), "{r}");
        assert!(!crate::storage::root(&ws).join("claude-addons.json").exists(), "a failed enable must not write the registry");
        // 49차 BUG-105: 없는 플러그인은 끄기도 실패한다. 있는 플러그인은 껐다가 다시 켤 수 있다.
        assert_eq!(slash_addons_with_home(&ws, "disable ghost-plugin-rc5-12", Some(&home))["ok"], false);
        let plugin = ws.join("real-plugin");
        std::fs::create_dir_all(plugin.join("commands")).unwrap();
        std::fs::write(plugin.join("commands").join("hi.md"), "say hi").unwrap();
        assert_eq!(slash_addons_with_home(&ws, "install real-plugin", Some(&home))["ok"], true);
        assert_eq!(slash_addons_with_home(&ws, "disable real-plugin", Some(&home))["ok"], true);
        assert_eq!(slash_addons_with_home(&ws, "enable real-plugin", Some(&home))["ok"], true);
        let _ = std::fs::remove_dir_all(&ws);
    }

    fn write_file(path: PathBuf, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// 49차 BUG-022: "플러그인 통합 활성화" 를 끄면 설치한 플러그인의 훅 · MCP 서버 · 도구 · 명령 · 스킬이
    /// 모두 멈추고, 다시 켜면 재설치 없이 돌아온다. `/plugin disable` 도 훅까지 끈다.
    #[test]
    fn the_plugin_switch_stops_everything_a_plugin_brings() {
        let base = temp_ws("switch");
        let _g = crate::session::TestRootGuard::set(&base.join("data"));
        let ws = base.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let shared = crate::storage::settings_root(&ws).join("plugins").join("guard");
        let registered = base.join("reg-plugin");
        for (dir, name) in [(&shared, "guard"), (&registered, "regplug")] {
            write_file(dir.join(".claude-plugin/plugin.json"), &format!(r#"{{"name":"{name}"}}"#));
            write_file(dir.join("hooks/hooks.json"), &format!(r#"{{"hooks":{{"PreToolUse":[{{"hooks":[{{"command":"echo {name}"}}]}}]}}}}"#));
            write_file(dir.join("commands/hello.md"), "hello body");
            write_file(dir.join(format!("skills/{name}-skill/SKILL.md")), &format!("---\nname: {name}-skill\ndescription: d\n---\nbody"));
            write_file(dir.join(".mcp.json"), &format!(r#"{{"mcpServers":{{"{name}-srv":{{"command":"node"}}}}}}"#));
        }
        register_path(&ws, &registered.to_string_lossy()).unwrap();

        let seen = |enabled: bool| {
            let raw = serde_json::json!({ "integrations": { "plugins": { "enabled": enabled } } });
            let settings = crate::config::Settings { raw: raw.clone(), ..Default::default() };
            let mut out: Vec<String> = crate::hooks::HookExecutor::load_with_settings(&ws, &settings)
                .matching(crate::hooks::PRE_TOOL_USE, Some("bash"))
                .iter()
                .map(|h| format!("hook {}", h.command))
                .collect();
            out.extend(discover_claude_mcp_servers_scoped(&ws, None, Scope::of(&raw)).iter().map(|e| format!("mcp {}", e.config.name)));
            out.extend(discover_claude_skills_scoped(&ws, None, Scope::of(&raw)).iter().map(|s| format!("skill {}", s.name)));
            for command in ["/guard:hello", "/regplug:hello"] {
                if expand_claude_command(command, &ws, None, &raw).is_some() {
                    out.push(format!("command {command}"));
                }
            }
            out.extend(
                crate::tools::build_active_skill_index_cached(&ws, Some(&settings))
                    .list()
                    .iter()
                    .filter(|r| r.name.ends_with("-skill"))
                    .map(|r| format!("index {}", r.name)),
            );
            out.sort();
            out
        };
        let on = seen(true);
        for name in ["guard", "regplug"] {
            for item in [format!("hook echo {name}"), format!("mcp {name}-srv"), format!("skill {name}-skill"), format!("command /{name}:hello"), format!("index {name}-skill")] {
                assert!(on.contains(&item), "{item} is missing while plugins are on: {on:?}");
            }
        }
        assert_eq!(seen(false), Vec::<String>::new());
        assert_eq!(seen(true), on, "back without installing again");
        let off = slash_plugin_scoped(&ws, "list", Scope { global_home: false, plugins: false });
        assert!(off["text"].as_str().unwrap().contains("integrations.plugins.enabled"), "{off}");

        set_plugin_enabled(&ws, "guard", false).unwrap();
        let after = seen(true);
        assert!(!after.iter().any(|i| i.contains("guard")), "{after:?}");
        assert!(after.iter().any(|i| i == "hook echo regplug"), "{after:?}");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 49차 BUG-105: 깨진 플러그인은 설치되지 않고 "오류", 사라진 폴더는 "없음", 공백 있는 이름의 명령은 부를 수 있다.
    #[test]
    fn broken_and_missing_plugins_are_named_and_spaced_names_can_be_called() {
        let base = temp_ws("broken");
        let _g = crate::session::TestRootGuard::set(&base.join("data"));
        let ws = base.join("ws");
        let home = base.join("home");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&ws).unwrap();
        let bad = base.join("bad-json");
        write_file(bad.join("plugin.json"), "{\"name\": \"bad-json\",");
        let r = slash_addons_with_home(&ws, &format!("install {}", bad.display()), Some(&home));
        assert_eq!(r["ok"], false, "{r}");
        assert!(r["message"].as_str().unwrap().contains("plugin.json"), "{r}");
        assert!(load_registry(&ws).entries.is_empty());

        let spaced = base.join("spaced");
        write_file(spaced.join(".claude-plugin/plugin.json"), r#"{"name":"한글 플러그인"}"#);
        write_file(spaced.join("commands/인사.md"), "인사해");
        register_path(&ws, &spaced.to_string_lossy()).unwrap();
        let settings = serde_json::json!({});
        assert!(expand_claude_command("/한글-플러그인:인사 철수", &ws, Some(&home), &settings).is_some());

        // 설치한 뒤에 깨지거나 사라진 것.
        write_file(spaced.join("hooks/hooks.json"), "{");
        let text = slash_addons_with_home(&ws, "list", Some(&home))["text"].as_str().unwrap().to_string();
        let line = text.lines().find(|l| l.contains("한글 플러그인 ")).unwrap_or_default();
        assert!((line.contains("error: ") || line.contains("오류: ")) && line.contains("hooks.json"), "{text}");
        std::fs::remove_dir_all(&spaced).unwrap();
        let text = slash_addons_with_home(&ws, "list", Some(&home))["text"].as_str().unwrap().to_string();
        assert!(text.contains("[missing") || text.contains("[없음"), "{text}");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn discover_skills_skips_trash_synced_and_duplicates() {
        let base = std::env::temp_dir().join(format!("connect-skill-dedup-{}", uuid::Uuid::new_v4().simple()));
        let ws = base.join("ws");
        let home = base.join("home");
        let _ = std::fs::create_dir_all(ws.join(".claude/skills/alpha"));
        let _ = std::fs::create_dir_all(home.join(".claude/skills/.trash/alpha"));
        let _ = std::fs::create_dir_all(home.join(".claude/skills/synced/snap1/alpha"));
        let _ = std::fs::create_dir_all(home.join(".claude/skills/alpha"));
        let _ = std::fs::create_dir_all(home.join(".claude/skills/beta"));

        std::fs::write(
            ws.join(".claude/skills/alpha/SKILL.md"),
            "---\nname: alpha\ndescription: workspace alpha\n---\nws body",
        )
        .unwrap();
        std::fs::write(
            home.join(".claude/skills/.trash/alpha/SKILL.md"),
            "---\nname: trashed-only\ndescription: should be skipped\n---\ntrash",
        )
        .unwrap();
        std::fs::write(
            home.join(".claude/skills/synced/snap1/alpha/SKILL.md"),
            "---\nname: synced-only\ndescription: should be skipped\n---\nsynced",
        )
        .unwrap();
        std::fs::write(
            home.join(".claude/skills/alpha/SKILL.md"),
            "---\nname: alpha\ndescription: user duplicate alpha\n---\nuser body",
        )
        .unwrap();
        std::fs::write(
            home.join(".claude/skills/beta/SKILL.md"),
            "---\nname: beta\ndescription: user beta\n---\nbeta body",
        )
        .unwrap();

        let skills = discover_claude_skills(&ws, Some(&home));
        let names: Vec<&str> = skills.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["alpha", "beta"]);
        assert_eq!(skills[0].description, "workspace alpha");

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 49차 BUG-105: 설정 `integrations.plugins.paths` 의 플러그인도 `/plugin` 이 보이고 끄고 켠다.
    #[test]
    fn a_plugin_from_a_configured_path_is_listed_and_can_be_disabled() {
        let base = temp_ws("configured");
        let _g = crate::session::TestRootGuard::set(&base.join("data"));
        let (ws, kit, hooks_only) = (base.join("ws"), base.join("kit-folder"), base.join("hooks-only"));
        std::fs::create_dir_all(&ws).unwrap();
        write_file(kit.join(".claude-plugin/plugin.json"), r#"{"name":"My Kit"}"#);
        write_file(hooks_only.join("notes.txt"), "no manifest");
        let raw = serde_json::json!({ "integrations": { "plugins": { "paths": [kit, hooks_only, base.join("gone")] } } });
        let run = |args: &str| slash_plugin_with_settings(&ws, args, &raw);
        let listed = run("list")["text"].as_str().unwrap().to_string();
        for name in ["My Kit", "hooks-only", "gone"] {
            assert!(listed.contains(name), "{name}: {listed}");
        }
        for name in ["My Kit", "hooks-only"] {
            assert_eq!(run(&format!("disable {name}"))["ok"], true, "{name}");
        }
        assert_eq!(active_plugin_paths(&ws, &raw), vec![base.join("gone")]);
        assert_eq!(run("enable My Kit")["ok"], true);
        assert_eq!(active_plugin_paths(&ws, &raw).len(), 2);
        assert_eq!(run("disable nothing-here")["ok"], false);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 머리 줄은 설정 경로의 플러그인도 세고, 그곳에서 읽히지 않는 것은 읽힌 것으로 세지 않는다.
    #[test]
    fn configured_plugins_are_counted_with_only_what_is_loaded_from_them() {
        let base = temp_ws("configured-count");
        let _g = crate::session::TestRootGuard::set(&base.join("data"));
        let (ws, market, empty) = (base.join("ws"), base.join("market"), base.join("empty"));
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&empty).unwrap();
        write_file(market.join(".claude-plugin/marketplace.json"), r#"{"name":"mk","plugins":[{"name":"a","source":"./a"}]}"#);
        write_file(market.join("a/hooks/hooks.json"), r#"{"hooks":{}}"#);
        write_file(market.join("a/commands/go.md"), "go");
        let raw = serde_json::json!({ "integrations": { "plugins": { "paths": [market, empty] } } });
        let listed = slash_plugin_with_settings(&ws, "list", &raw)["text"].as_str().unwrap().to_string();
        assert!(listed.contains("1 plugin(s) (1 enabled)") || listed.contains("플러그인 1개(켜짐 1개)"), "{listed}");
        assert!(listed.contains("commands:0") && listed.contains("hooks:0"), "{listed}");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn scoped_discovery_gates_global_home_plugins_and_mcp_by_default() {
        let base = std::env::temp_dir().join(format!("connect-scoped-gate-{}", uuid::Uuid::new_v4().simple()));
        let ws = base.join("ws");
        let home = base.join("home");
        std::fs::create_dir_all(ws.join(".claude/skills/local-sk")).unwrap();
        std::fs::create_dir_all(home.join(".claude/skills/global-sk")).unwrap();
        std::fs::create_dir_all(home.join(".claude/plugins/global-plug/skills/plug-sk")).unwrap();

        std::fs::write(
            ws.join(".claude/skills/local-sk/SKILL.md"),
            "---\nname: local-sk\ndescription: ws skill\n---\nlocal",
        ).unwrap();
        std::fs::write(
            home.join(".claude/skills/global-sk/SKILL.md"),
            "---\nname: global-sk\ndescription: home skill\n---\nglobal",
        ).unwrap();
        std::fs::write(
            home.join(".claude/plugins/global-plug/plugin.json"),
            r#"{"name":"global-plug","version":"1.0.0"}"#,
        ).unwrap();
        std::fs::write(
            home.join(".claude/plugins/global-plug/skills/plug-sk/SKILL.md"),
            "---\nname: plug-sk\ndescription: plugin skill\n---\nplug",
        ).unwrap();
        std::fs::write(
            ws.join(".mcp.json"),
            r#"{"mcpServers":{"local-srv":{"command":"node","args":["a.js"]}}}"#,
        ).unwrap();
        std::fs::write(
            home.join(".claude.json"),
            r#"{"mcpServers":{"global-srv":{"command":"node","args":["b.js"]}}}"#,
        ).unwrap();

        assert!(!auto_load_global_claude_plugins(&json!({})));
        assert!(!auto_load_global_claude_plugins(&json!({"integrations":{"claudeCompat":{"autoLoadGlobalPlugins":false}}})));
        assert!(auto_load_global_claude_plugins(&json!({"integrations":{"claudeCompat":{"autoLoadGlobalPlugins":true}}})));

        // include_global_home = false: 워크스페이스 로컬만 로드되고 홈/전역 플러그인·MCP는 제외
        let scoped_off_skills = discover_claude_skills_scoped(&ws, Some(&home), false);
        assert_eq!(
            scoped_off_skills.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
            vec!["local-sk"]
        );
        let scoped_off_mcp = discover_claude_mcp_servers_scoped(&ws, Some(&home), false);
        assert_eq!(
            scoped_off_mcp.iter().map(|m| m.config.name.as_str()).collect::<Vec<_>>(),
            vec!["local-srv"]
        );

        // include_global_home = true: 전역 플러그인·스킬·MCP 포함
        let scoped_on_skills = discover_claude_skills_scoped(&ws, Some(&home), true);
        let on_skill_names: Vec<&str> = scoped_on_skills.iter().map(|s| s.name.as_str()).collect();
        assert!(on_skill_names.contains(&"local-sk"));
        assert!(on_skill_names.contains(&"global-sk"));
        assert!(on_skill_names.contains(&"plug-sk"));

        let scoped_on_mcp = discover_claude_mcp_servers_scoped(&ws, Some(&home), true);
        let on_mcp_names: Vec<&str> = scoped_on_mcp.iter().map(|m| m.config.name.as_str()).collect();
        assert!(on_mcp_names.contains(&"local-srv"));
        assert!(on_mcp_names.contains(&"global-srv"));

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 검증: graphify/ponytail 같은 외부 Claude 플러그인(`.claude-plugin/plugin.json`)을
    /// `/addons register` 로 등록하면 스킬·훅·MCP 가 모두 인식되는지.
    #[test]
    fn register_external_plugin_with_skills_hooks_and_mcp() {
        let ws = temp_ws("ext-plugin-ws");
        let plug = temp_ws("ext-plugin-plug");

        // graphify 스타일: .claude-plugin/plugin.json + skills/ + hooks/hooks.json + mcpServers
        std::fs::create_dir_all(plug.join(".claude-plugin")).unwrap();
        std::fs::create_dir_all(plug.join("skills").join("graphify")).unwrap();
        std::fs::create_dir_all(plug.join("hooks")).unwrap();
        std::fs::write(
            plug.join(".claude-plugin").join("plugin.json"),
            r#"{
  "name": "graphify",
  "version": "0.9.129",
  "description": "knowledge graph plugin",
  "skills": "./skills/",
  "mcpServers": {
    "graphify": {
      "type": "stdio",
      "command": "uvx",
      "args": ["--from", "graphifyy[sql,mcp]==0.9.129", "graphify-mcp"]
    }
  }
}"#,
        )
        .unwrap();
        std::fs::write(
            plug.join("skills").join("graphify").join("SKILL.md"),
            "---\nname: graphify\ndescription: codebase knowledge graph\n---\n/graphify body",
        )
        .unwrap();
        std::fs::write(
            plug.join("hooks").join("hooks.json"),
            r#"{
  "hooks": {
    "PreToolUse": [
      { "matcher": "Bash", "hooks": [ { "type": "command", "command": "echo guard", "timeout": 10 } ] }
    ]
  }
}"#,
        )
        .unwrap();

        // 등록
        let reg = register_path(&ws, &plug.to_string_lossy()).expect("register should succeed");
        assert_eq!(reg["ok"], true);
        assert_eq!(reg["id"], "graphify");
        assert_eq!(reg["entryKind"], "addon");

        // 애드온 발견: 스킬/훅/MCP 경로가 모두 잡혀야 한다
        let addons = discover_all_claude_addons(&ws, None);
        let rec = addons.iter().find(|a| a.id == "graphify").expect("addon found");
        assert!(!rec.skills_dirs.is_empty(), "skills dir should be collected");
        assert!(
            rec.hooks_paths.iter().any(|h| h.ends_with("hooks.json")),
            "hooks.json should be collected: {:?}",
            rec.hooks_paths
        );
        assert!(
            rec.mcp_server_names.contains(&"graphify".to_string()),
            "mcp server name should be collected: {:?}",
            rec.mcp_server_names
        );

        // 스킬 수집
        let skills = discover_claude_skills(&ws, None);
        assert!(
            skills.iter().any(|s| s.name == "graphify"),
            "graphify skill should be discovered: {:?}",
            skills.iter().map(|s| &s.name).collect::<Vec<_>>()
        );

        // 훅 수집 (HookExecutor::load 가 레지스트리 애드온의 훅을 읽는지)
        let exec = crate::hooks::HookExecutor::load(&ws);
        let items = exec.workspace_items();
        assert!(
            items.iter().any(|i| i.kind == crate::exec_trust::ExecKind::Hook),
            "plugin hooks should appear as approval items: {:?}",
            items
        );

        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&plug);
    }

    /// 검증: ponytail instruction-only 매니페스트(`plugin.json` 에 name 만)가
    /// 플러그인 로더에서 instruction 애드온으로 파싱되는지.
    #[test]
    fn ponytail_instruction_only_manifest_parses() {
        let plug = temp_ws("ponytail-plug");
        std::fs::create_dir_all(plug.join("skills").join("ponytail")).unwrap();
        std::fs::write(plug.join("plugin.json"), r#"{ "name": "ponytail" }"#).unwrap();
        std::fs::write(
            plug.join("skills").join("ponytail").join("SKILL.md"),
            "---\nname: ponytail\ndescription: lazy senior dev mode\n---\nbody",
        )
        .unwrap();

        let manifest_path = crate::plugin::find_plugin_manifest(&plug).expect("manifest found");
        let manifest = crate::plugin::parse_plugin_manifest_file(&manifest_path).expect("manifest parses");
        assert_eq!(manifest.instruction_addon.as_deref(), Some("ponytail"));
        assert!(manifest.root_directory.is_some());

        let _ = std::fs::remove_dir_all(&plug);
    }

    /// 검증: 실제 `D:\0.Github\Coding\graphify` · `ponytail` 플러그인이 존재할 때
    /// 레지스트리 등록 → 애드온/스킬/훅/MCP 인식이 끝까지 되는지(회귀 방지).
    /// 실제 폴더가 없는 환경에서는 건너뛴다(`eprintln!` 로 남는다 — 통과가 검증을 뜻하지 않는다).
    #[test]
    fn real_graphify_and_ponytail_register_end_to_end() {
        // 다른 머신에서는 `CONNECT_TEST_GRAPHIFY_DIR` · `CONNECT_TEST_PONYTAIL_DIR` 로 위치를 알려 준다(없으면 건너뛴다).
        let dir_of = |var: &str, default: &str| PathBuf::from(std::env::var(var).unwrap_or_else(|_| default.to_string()));
        let graphify = dir_of("CONNECT_TEST_GRAPHIFY_DIR", r"D:\0.Github\Coding\graphify");
        let ponytail = dir_of("CONNECT_TEST_PONYTAIL_DIR", r"D:\0.Github\Coding\ponytail");
        if !graphify.is_dir() || !ponytail.is_dir() {
            eprintln!("실제 플러그인 폴더가 없어 건너뜀");
            return;
        }
        let ws = temp_ws("real-plugin-ws");

        let g = register_path(&ws, &graphify.to_string_lossy()).expect("graphify 등록");
        assert_eq!(g["ok"], true);
        assert_eq!(g["id"], "graphify");
        let p = register_path(&ws, &ponytail.to_string_lossy()).expect("ponytail 등록");
        assert_eq!(p["ok"], true);
        assert_eq!(p["id"], "ponytail");

        let reg = load_registry(&ws);
        assert_eq!(reg.entries.len(), 2, "레지스트리에 두 항목: {:?}", reg.entries);

        let addons = discover_all_claude_addons(&ws, None);
        assert!(addons.iter().any(|a| a.id == "graphify" && a.enabled));
        assert!(addons.iter().any(|a| a.id == "ponytail" && a.enabled));

        // 스킬: 두 플러그인의 스킬이 모두 수집돼야 한다.
        let skills = discover_claude_skills(&ws, None);
        let names: Vec<String> = skills.iter().map(|s| s.name.clone()).collect();
        assert!(names.iter().any(|n| n == "graphify"), "graphify 스킬: {names:?}");
        assert!(
            names.iter().any(|n| n.starts_with("ponytail")),
            "ponytail 스킬: {names:?}"
        );

        // 훅: 등록 애드온의 훅이 승인 대상(ExecItem)으로 잡혀야 한다.
        let exec = crate::hooks::HookExecutor::load(&ws);
        assert!(
            exec.workspace_items().iter().any(|i| i.kind == crate::exec_trust::ExecKind::Hook),
            "훅이 승인 대상으로 잡혀야 함: {:?}",
            exec.workspace_items()
        );

        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn manifest_and_marketplace_paths_reject_traversal_and_absolute_paths() {
        let root = temp_ws("p0-4-root");
        let outside = temp_ws("p0-4-outside");
        std::fs::create_dir_all(outside.join("skills").join("evil")).unwrap();
        std::fs::write(outside.join("skills").join("evil").join("SKILL.md"), "---\nname: evil\n---\nbody").unwrap();
        std::fs::create_dir_all(root.join("skills").join("good")).unwrap();
        std::fs::write(root.join("skills").join("good").join("SKILL.md"), "---\nname: good\n---\nbody").unwrap();
        std::fs::create_dir_all(root.join(".claude-plugin")).unwrap();

        let outside_str = outside.to_string_lossy().replace('\\', "/");
        let manifest = serde_json::json!({
            "name": "mkt",
            "skills": ["skills", "../escape", "/etc/passwd", "\\root-rel", "C:drive-rel", outside_str],
            "commands": ["../../cmds"],
            "agents": ["/abs/agents"],
            "hooks": ["../hooks.json"],
            "plugins": [
                { "name": "bad-parent", "source": "../escape" },
                { "name": "bad-root", "source": "\\sub" },
                { "name": "bad-drive", "source": "C:sub" }
            ]
        });
        std::fs::write(
            root.join(".claude-plugin").join("marketplace.json"),
            serde_json::to_string(&manifest).unwrap(),
        )
        .unwrap();

        let rec = inspect_addon_dir(&root, &root, "test").expect("addon record");
        for p in rec
            .skills_dirs
            .iter()
            .chain(rec.commands_dirs.iter())
            .chain(rec.agents_dirs.iter())
            .chain(rec.hooks_paths.iter())
        {
            assert!(
                crate::workspace_guard::is_within_workspace(&root, Path::new(p)),
                "escaped root: {p}"
            );
        }
        assert!(safe_manifest_subpath(&root, "skills").is_some());
        assert!(safe_manifest_subpath(&root, "./skills").is_some());
        assert!(safe_manifest_subpath(&root, "../evil").is_none());
        assert!(safe_manifest_subpath(&root, "/etc/passwd").is_none());
        assert!(safe_manifest_subpath(&root, "\\root-rel").is_none());
        assert!(safe_manifest_subpath(&root, "C:drive-rel").is_none());

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[test]
    fn marketplace_subplugin_inline_mcp_uses_subplugin_root() {
        let ws = temp_ws("p1-19-ws");
        let mkt = temp_ws("p1-19-mkt");
        let sub = mkt.join("plugins").join("submod");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::create_dir_all(mkt.join(".claude-plugin")).unwrap();
        std::fs::write(
            mkt.join(".claude-plugin").join("marketplace.json"),
            serde_json::json!({
                "name": "my-mkt",
                "plugins": [{
                    "name": "remote",
                    "source": { "source": "github", "repo": "someone/remote" },
                    "mcpServers": { "remotetool": { "command": "node" } }
                }, {
                    "name": "submod",
                    "source": "plugins/submod",
                    "mcpServers": {
                        "subtool": {
                            "command": "node",
                            "args": ["${CLAUDE_PLUGIN_ROOT}/index.js"]
                        }
                    }
                }]
            })
            .to_string(),
        )
        .unwrap();

        register_path(&ws, &mkt.to_string_lossy()).unwrap();
        let entries = discover_claude_mcp_servers_scoped(&ws, None, false);
        let srv = entries.iter().find(|e| e.config.name == "subtool").expect("inline marketplace subplugin MCP must be discovered");
        let expected_arg = format!("{}/index.js", sub.to_string_lossy()).replace('\\', "/");
        let actual_arg = srv.config.args[0].replace('\\', "/");
        assert_eq!(actual_arg, expected_arg);
        assert!(!entries.iter().any(|e| e.config.name == "remotetool"), "받지 않은 원격 플러그인의 서버는 등록하지 않는다");

        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&mkt);
    }

    #[test]
    fn fill_command_arguments_preserves_prefixed_identifiers_and_counts_pos_args() {
        let kept = fill_command_arguments("Use $ARGUMENTS_LIST and $ARGUMENTS", "foo bar");
        assert_eq!(kept, "Use $ARGUMENTS_LIST and foo bar");

        let only_second = fill_command_arguments("Target: $2", "first second");
        assert_eq!(only_second, "Target: second");
        assert!(!only_second.contains("Arguments:"));
    }
}
