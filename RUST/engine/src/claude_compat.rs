//! Claude Code 호환 계층 — Add-on(플러그인) · MCP 서버 · Skill · Command 자동 탐색 및 등록.
//!
//! Claude Code 생태계의 설정/애드온 규약을 CONNECT Code 런타임(`McpManager`, `SkillIndex`,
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

const REGISTRY_REL_PATH: &str = ".connect-code/claude-addons.json";

/// Claude Code MCP 서버 항목 (출처 메타데이터 포함).
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaudeMcpEntry {
    pub config: McpServerConfig,
    pub source: String,
    pub source_path: String,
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
    pub mcp_server_names: Vec<String>,
    pub has_plugin_tools: bool,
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
}

/// 현재 워크스페이스 기준 Claude Code 호환 자산 전체 스냅샷.
#[derive(Debug, Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaudeCompatSnapshot {
    pub addons: Vec<ClaudeAddonRecord>,
    pub mcp_servers: Vec<ClaudeMcpEntry>,
    pub skills: Vec<SkillRecord>,
    pub commands: Vec<ClaudeCommandRecord>,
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
    cwd.join(REGISTRY_REL_PATH)
}

pub fn load_registry(cwd: &Path) -> AddonRegistryFile {
    let path = registry_file_path(cwd);
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return AddonRegistryFile::default();
    };
    serde_json::from_str(raw.trim_start_matches('\u{feff}')).unwrap_or_default()
}

pub fn save_registry(cwd: &Path, reg: &AddonRegistryFile) -> Result<(), String> {
    let path = registry_file_path(cwd);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("failed to create registry dir: {e}"))?;
    }
    let body = serde_json::to_string_pretty(reg)
        .map_err(|e| format!("failed to serialize registry: {e}"))?;
    std::fs::write(&path, body).map_err(|e| format!("failed to write registry: {e}"))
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
pub fn unregister_entry(cwd: &Path, target: &str) -> Result<bool, String> {
    let target = target.trim().trim_matches('"').trim_matches('\'');
    if target.is_empty() {
        return Err("name or path is required (usage: /addons unregister <name|path>)".to_string());
    }
    let mut reg = load_registry(cwd);
    let before = reg.entries.len() + reg.mcp_servers.len();
    let target_norm = normalize_path_key(Path::new(target));
    reg.entries.retain(|e| {
        !e.id.eq_ignore_ascii_case(target)
            && e.path != target
            && normalize_path_key(Path::new(&e.path)) != target_norm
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

    let env = parse_kv_pairs(spec.get("env"), plugin_root, workspace_root);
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

/// 워크스페이스 · 플러그인 · 사용자 홈에서 Claude Code MCP 서버 설정을 모두 수집한다.
/// 우선순위: 등록 저장소 > `.mcp.json` > `.claude/settings*.json` > 플러그인 > `~/.claude.json` > `~/.claude/settings.json`.
pub fn discover_claude_mcp_servers(cwd: &Path, home_dir: Option<&Path>) -> Vec<ClaudeMcpEntry> {
    let effective_home = home_dir.map(PathBuf::from).or_else(user_home_dir);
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

    // 1. 등록 저장소의 인라인 MCP 및 등록된 .mcp.json 파일.
    let reg = load_registry(cwd);
    let reg_path = registry_file_path(cwd);
    for cfg in reg.mcp_servers {
        push_unique(vec![ClaudeMcpEntry {
            config: cfg,
            source: "registered".to_string(),
            source_path: reg_path.to_string_lossy().to_string(),
        }]);
    }
    for entry in &reg.entries {
        if !entry.enabled || entry.kind != "mcp" {
            continue;
        }
        let p = PathBuf::from(&entry.path);
        if let Ok(raw) = std::fs::read_to_string(&p) {
            push_unique(parse_claude_mcp_json(&raw, p.parent(), cwd, &p, "registered-mcp"));
        }
    }

    // 2. 프로젝트 루트 `.mcp.json`.
    let project_mcp = cwd.join(".mcp.json");
    if let Ok(raw) = std::fs::read_to_string(&project_mcp) {
        push_unique(parse_claude_mcp_json(&raw, None, cwd, &project_mcp, "project-.mcp.json"));
    }

    // 3. 프로젝트 `.claude/settings.local.json`, `.claude/settings.json`.
    for rel in [".claude/settings.local.json", ".claude/settings.json"] {
        let p = cwd.join(rel);
        if let Ok(raw) = std::fs::read_to_string(&p) {
            push_unique(parse_claude_mcp_json(&raw, None, cwd, &p, rel));
        }
    }

    // 4. 탐색된 Claude Code 애드온 / 플러그인 내부의 `.mcp.json` 및 인라인 `mcpServers`.
    let addons = discover_claude_addons(cwd, effective_home.as_deref());
    for addon in &addons {
        let root = Path::new(&addon.root_dir);
        let mcp_file = root.join(".mcp.json");
        if let Ok(raw) = std::fs::read_to_string(&mcp_file) {
            push_unique(parse_claude_mcp_json(
                &raw,
                Some(root),
                cwd,
                &mcp_file,
                &format!("addon:{}", addon.name),
            ));
        }
        if let Some(mpath) = &addon.manifest_path {
            let mp = Path::new(mpath);
            if let Ok(raw) = std::fs::read_to_string(mp) {
                if let Ok(val) = serde_json::from_str::<Value>(raw.trim_start_matches('\u{feff}')) {
                    if val.get("mcpServers").is_some() {
                        push_unique(parse_claude_mcp_value(
                            &val,
                            Some(root),
                            cwd,
                            mp,
                            &format!("addon:{}", addon.name),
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

/// 디렉터리가 Claude Code 플러그인/애드온인지 검사하고 메타데이터를 생성한다.
pub fn inspect_addon_dir(dir: &Path, cwd: &Path, source: &str) -> Option<ClaudeAddonRecord> {
    if !dir.is_dir() {
        return None;
    }
    let manifest_candidates = [
        dir.join(".claude-plugin").join("plugin.json"),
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
    let mut mcp_names: Vec<String> = Vec::new();

    if let Some(mp) = &manifest_path {
        if let Ok(raw) = std::fs::read_to_string(mp) {
            if let Ok(val) = serde_json::from_str::<Value>(raw.trim_start_matches('\u{feff}')) {
                if let Some(n) = val.get("name").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
                    name = n.to_string();
                    id = n.to_string();
                }
                if let Some(i) = val.get("id").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
                    id = i.to_string();
                }
                if let Some(v) = val.get("version").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
                    version = v.to_string();
                }
                if let Some(d) = val.get("description").and_then(|v| v.as_str()) {
                    description = d.to_string();
                }
                if val.get("tools").and_then(|v| v.as_array()).map(|a| !a.is_empty()).unwrap_or(false) {
                    has_plugin_tools = true;
                }
                for p in extract_string_or_array(val.get("skills")) {
                    extra_skill_dirs.push(dir.join(p));
                }
                for p in extract_string_or_array(val.get("commands")) {
                    extra_cmd_dirs.push(dir.join(p));
                }
                if val.get("mcpServers").is_some() {
                    for e in parse_claude_mcp_value(&val, Some(dir), cwd, mp, "addon") {
                        mcp_names.push(e.config.name);
                    }
                }
            }
        }
    }

    let default_skills = dir.join("skills");
    if default_skills.is_dir() {
        extra_skill_dirs.push(default_skills);
    }
    let default_cmds = dir.join("commands");
    if default_cmds.is_dir() {
        extra_cmd_dirs.push(default_cmds);
    }
    let mcp_file = dir.join(".mcp.json");
    if let Ok(raw) = std::fs::read_to_string(&mcp_file) {
        for e in parse_claude_mcp_json(&raw, Some(dir), cwd, &mcp_file, "addon") {
            if !mcp_names.contains(&e.config.name) {
                mcp_names.push(e.config.name);
            }
        }
    }

    let skills_dirs: Vec<String> = dedup_existing_dirs(extra_skill_dirs);
    let commands_dirs: Vec<String> = dedup_existing_dirs(extra_cmd_dirs);

    if manifest_path.is_none() && skills_dirs.is_empty() && commands_dirs.is_empty() && mcp_names.is_empty() {
        return None;
    }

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
        mcp_server_names: mcp_names,
        has_plugin_tools,
    })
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

/// 워크스페이스 · 등록 저장소 · 사용자 홈에서 Claude Code 애드온/플러그인을 탐색한다.
pub fn discover_claude_addons(cwd: &Path, home_dir: Option<&Path>) -> Vec<ClaudeAddonRecord> {
    let effective_home = home_dir.map(PathBuf::from).or_else(user_home_dir);
    let mut seen_roots: HashSet<String> = HashSet::new();
    let mut addons: Vec<ClaudeAddonRecord> = Vec::new();

    let mut try_add = |dir: &Path, source: &str| {
        if !dir.is_dir() {
            return;
        }
        let key = normalize_path_key(dir);
        if seen_roots.contains(&key) {
            return;
        }
        if let Some(rec) = inspect_addon_dir(dir, cwd, source) {
            seen_roots.insert(key);
            addons.push(rec);
        }
    };

    // 1. 등록 저장소.
    let reg = load_registry(cwd);
    for entry in &reg.entries {
        if entry.enabled && entry.kind == "addon" {
            try_add(Path::new(&entry.path), "registered");
        }
    }

    // 2. 워크스페이스 루트 자체가 `.claude-plugin/plugin.json` 인 경우.
    if cwd.join(".claude-plugin").join("plugin.json").is_file() {
        try_add(cwd, "workspace-plugin");
    }

    // 3. 워크스페이스 애드온/플러그인 디렉터리들.
    for (rel, label) in [
        (".claude/plugins", "workspace-.claude/plugins"),
        (".connect-code/addons", "workspace-.connect-code/addons"),
        (".connect-code/plugins", "workspace-.connect-code/plugins"),
    ] {
        let base = cwd.join(rel);
        if let Ok(rd) = std::fs::read_dir(&base) {
            let mut dirs: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
            dirs.sort();
            for d in dirs {
                try_add(&d, label);
            }
        }
    }

    // 4. 사용자 홈 `~/.claude/plugins/*`.
    if let Some(home) = &effective_home {
        let user_plugins = home.join(".claude").join("plugins");
        if let Ok(rd) = std::fs::read_dir(&user_plugins) {
            let mut dirs: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
            dirs.sort();
            for d in dirs {
                try_add(&d, "user-.claude/plugins");
            }
        }
    }

    addons
}

// ---------------------------------------------------------------- 스킬/커맨드 탐색

/// Claude Code 호환 스킬(`SKILL.md` 및 `.claude/skills/*.md`) 수집.
pub fn discover_claude_skills(cwd: &Path, home_dir: Option<&Path>) -> Vec<SkillRecord> {
    let effective_home = home_dir.map(PathBuf::from).or_else(user_home_dir);
    let mut skills: Vec<SkillRecord> = Vec::new();
    let mut seen_paths: HashSet<String> = HashSet::new();

    let mut push_dedup = |items: Vec<SkillRecord>| {
        for rec in items {
            let key = normalize_path_key(Path::new(&rec.path));
            if seen_paths.insert(key) {
                skills.push(rec);
            }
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
            if let Ok(raw) = std::fs::read_to_string(&p) {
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
    let addons = discover_claude_addons(cwd, effective_home.as_deref());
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
            let skip = matches!(
                path.file_name().and_then(|n| n.to_str()),
                Some("node_modules" | ".git" | "target")
            );
            if !skip {
                collect_skills_from_dir(&path, out, depth + 1);
            }
        } else if path.is_file() {
            let fname = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            let is_skill_md = fname.eq_ignore_ascii_case("SKILL.md")
                || (depth == 0 && fname.to_lowercase().ends_with(".md"));
            if is_skill_md {
                if let Ok(raw) = std::fs::read_to_string(&path) {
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
    let effective_home = home_dir.map(PathBuf::from).or_else(user_home_dir);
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
    let addons = discover_claude_addons(cwd, effective_home.as_deref());
    for addon in &addons {
        for cdir in &addon.commands_dirs {
            collect_from(
                Path::new(cdir),
                &format!("addon:{}", addon.name),
                Some(&addon.name),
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
) -> Option<(ClaudeCommandRecord, String)> {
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
    let commands = discover_claude_commands(cwd, home_dir);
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

    let mut expanded = matched.body.clone();
    let has_placeholder = expanded.contains("$ARGUMENTS") || expanded.contains("$1");
    expanded = expanded.replace("$ARGUMENTS", args);
    for (idx, part) in args.split_whitespace().enumerate() {
        expanded = expanded.replace(&format!("${}", idx + 1), part);
    }
    if !has_placeholder && !args.is_empty() {
        expanded.push_str(&format!("\n\nArguments: {args}"));
    }
    Some((matched, expanded))
}

impl ClaudeCompatSnapshot {
    pub fn load(cwd: &Path, home_dir: Option<&Path>) -> Self {
        ClaudeCompatSnapshot {
            addons: discover_claude_addons(cwd, home_dir),
            mcp_servers: discover_claude_mcp_servers(cwd, home_dir),
            skills: discover_claude_skills(cwd, home_dir),
            commands: discover_claude_commands(cwd, home_dir),
        }
    }
}

// ---------------------------------------------------------------- /addons 슬래시 명령

/// `/addons [list|status|register <path>|unregister <name>|inspect <name>]`
pub fn slash_addons(cwd: &Path, raw_args: &str) -> Value {
    let trimmed = raw_args.trim();
    let (sub, rest) = match trimmed.split_once(|c: char| c.is_whitespace()) {
        Some((s, r)) => (s.trim(), r.trim()),
        None => (if trimmed.is_empty() { "list" } else { trimmed }, ""),
    };

    match sub {
        "list" | "status" => {
            let snap = ClaudeCompatSnapshot::load(cwd, None);
            let mut lines: Vec<String> = Vec::new();
            lines.push(format!(
                "Claude Code Compatibility Layer — {} addon(s), {} MCP server(s), {} skill(s), {} command(s)",
                snap.addons.len(),
                snap.mcp_servers.len(),
                snap.skills.len(),
                snap.commands.len()
            ));
            if !snap.addons.is_empty() {
                lines.push("\n[Add-ons / Plugins]".to_string());
                for a in &snap.addons {
                    lines.push(format!(
                        "- {} (v{}) [{}] — skills:{}, commands:{}, mcp:{}",
                        a.name,
                        a.version,
                        a.source,
                        a.skills_dirs.len(),
                        a.commands_dirs.len(),
                        a.mcp_server_names.len()
                    ));
                }
            }
            if !snap.mcp_servers.is_empty() {
                lines.push("\n[MCP Servers]".to_string());
                for m in &snap.mcp_servers {
                    let st = if m.config.enabled { "enabled" } else { "disabled" };
                    lines.push(format!(
                        "- {} ({}, {}) [{}]",
                        m.config.name, m.config.transport, st, m.source
                    ));
                }
            }
            if !snap.skills.is_empty() {
                lines.push("\n[Skills]".to_string());
                for s in &snap.skills {
                    lines.push(format!("- {} — {}", s.name, s.description));
                }
            }
            if !snap.commands.is_empty() {
                lines.push("\n[Slash Commands]".to_string());
                for c in &snap.commands {
                    lines.push(format!("- /{} [{}] — {}", c.name, c.source, c.description));
                }
            }
            if snap.addons.is_empty()
                && snap.mcp_servers.is_empty()
                && snap.skills.is_empty()
                && snap.commands.is_empty()
            {
                lines.push(
                    "No Claude Code addons, MCP servers, skills, or commands found. Use `/addons register <path>` or add `.mcp.json` / `.claude/skills/` / `.claude/commands/`."
                        .to_string(),
                );
            }
            let total = snap.addons.len()
                + snap.mcp_servers.len()
                + snap.skills.len()
                + snap.commands.len();
            json!({
                "ok": true,
                "kind": "text",
                "count": total,
                "addons": snap.addons,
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
                "text": lines.join("\n"),
            })
        }
        "register" | "add" => match register_path(cwd, rest) {
            Ok(v) => v,
            Err(e) => json!({ "ok": false, "kind": "error", "message": e }),
        },
        "unregister" | "remove" => match unregister_entry(cwd, rest) {
            Ok(true) => json!({
                "ok": true,
                "kind": "text",
                "text": format!("Unregistered '{rest}' from Claude Code addon registry."),
            }),
            Ok(false) => json!({
                "ok": false,
                "kind": "error",
                "message": format!("No registered entry found matching '{rest}'."),
            }),
            Err(e) => json!({ "ok": false, "kind": "error", "message": e }),
        },
        "inspect" => {
            if rest.is_empty() {
                return json!({
                    "ok": false,
                    "kind": "error",
                    "message": "Usage: /addons inspect <name>",
                });
            }
            let snap = ClaudeCompatSnapshot::load(cwd, None);
            if let Some(a) = snap.addons.iter().find(|a| a.id.eq_ignore_ascii_case(rest) || a.name.eq_ignore_ascii_case(rest)) {
                return json!({
                    "ok": true,
                    "kind": "text",
                    "addon": a,
                    "text": format!(
                        "Addon '{}' (v{})\nRoot: {}\nSource: {}\nMCP: {:?}\nSkills dirs: {:?}\nCommands dirs: {:?}",
                        a.name, a.version, a.root_dir, a.source, a.mcp_server_names, a.skills_dirs, a.commands_dirs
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
                "message": format!("No Claude Code addon, MCP server, skill, or command named '{rest}'."),
            })
        }
        other => json!({
            "ok": false,
            "kind": "error",
            "message": format!(
                "Unknown /addons subcommand \"{other}\". Use: list | status | register <path> | unregister <name> | inspect <name>."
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
                    "disabled": true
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
        assert_eq!(fs_srv.config.env, vec![("MODE".into(), "prod".into())]);
        assert!(fs_srv.config.enabled);

        let sse_srv = entries.iter().find(|e| e.config.name == "remote-sse").unwrap();
        assert_eq!(sse_srv.config.transport, "http");
        assert_eq!(sse_srv.config.url, "http://localhost:8787/mcp");
        assert_eq!(sse_srv.config.headers, vec![("X-Client".into(), "connect".into())]);

        let off_srv = entries.iter().find(|e| e.config.name == "off-server").unwrap();
        assert!(!off_srv.config.enabled);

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
        let (cmd, expanded) = expand_claude_command("/demo-addon:audit src/main.rs", &ws, Some(&home)).unwrap();
        assert_eq!(cmd.name, "demo-addon:audit");
        assert_eq!(expanded, "Audit target: src/main.rs");

        let (_cmd2, expanded2) = expand_claude_command("/audit src/lib.rs", &ws, Some(&home)).unwrap();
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
}
