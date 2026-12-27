//! 작업 폴더의 파일이 **무엇을 실행하게 만드는가** — 승인 대상([`ExecItem`])을 판정한다.
//!
//! 훅과 MCP 서버처럼, 아래 항목도 저장소 안의 파일만으로 코드가 돌거나 대화 · 자격 증명이
//! 밖으로 나갈 수 있다. 실행 지점은 `exec_gate::is_approved` 를 통과한 것만 실행한다.
//!
//! - 작업 폴더의 `ast-grep` 실행 파일과 네이티브 라이브러리를 싣는 `sgconfig.yml`
//! - 작업 폴더의 빌드 스크립트를 실행하는 언어 서버(rust-analyzer)
//! - 작업 폴더가 가져온 플러그인의 실행 어댑터와 스킬의 stdio MCP 서버
//! - 대화 · API 키를 다른 주소로 보내는 작업 폴더의 에이전트 설정

use crate::agent_manager::{AgentA2aConfig, AgentServerConfig, AgentsConfig};
use crate::config::Settings;
use crate::exec_trust::{is_inside, ExecItem, ExecKind};
use crate::p11_runtime::SkillRecord;
use crate::plugin::PluginManifest;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

const LSP_TOOLS: [&str; 7] = [
    "lsp_query",
    "lsp_diagnostics",
    "lsp_goto_definition",
    "lsp_find_references",
    "lsp_prepare_rename",
    "lsp_rename",
    "lsp_symbols",
];

/// 내장 도구 한 번의 호출에 필요한 승인. 플러그인 도구는 [`plugin_item`] 이 맡는다.
pub fn item_for_tool(
    name: &str,
    input: &Value,
    workspace: &Path,
    settings: Option<&Settings>,
) -> Option<ExecItem> {
    if name.starts_with("ast_grep_") {
        return ast_grep_item(workspace);
    }
    if LSP_TOOLS.contains(&name) {
        // 시작하지 않고 거절하는 호출(.rs 가 아닌 파일)은 묻지 않는다.
        return crate::lsp::starts_server(input).then(language_server_item);
    }
    if name == "skill_mcp_start" {
        let skill = input["skill_name"]
            .as_str()
            .or_else(|| input["skillName"].as_str())?;
        let index = crate::tools::build_active_skill_index(workspace, settings);
        let record = index.list().iter().find(|r| r.name == skill)?;
        return skill_mcp_item(workspace, settings, record);
    }
    None
}

/// `/hooks pending | trust` 가 보여 줄 이 작업 폴더의 항목.
pub fn all_items(workspace: &Path, settings: &Settings) -> Vec<ExecItem> {
    let mut items: Vec<ExecItem> = ast_grep_item(workspace).into_iter().collect();
    if ["Cargo.toml", "rust-project.json"].iter().any(|f| workspace.join(f).is_file()) {
        items.push(language_server_item());
    }
    let mut executor =
        crate::tools::ToolExecutor::new("workspace-items").with_settings(settings.clone());
    executor.register_plugin_tools(workspace);
    items.extend(executor.workspace_plugin_items(workspace));
    let index = crate::tools::build_active_skill_index(workspace, Some(settings));
    items.extend(
        index
            .list()
            .iter()
            .filter_map(|r| skill_mcp_item(workspace, Some(settings), r)),
    );
    if let Some(config) = crate::agent_manager::load_existing_agents_config(workspace) {
        items.extend(agents_item(workspace, &config, settings));
    }
    items
}

/// 파일 내용의 지문 — 내용이 바뀌면 다시 묻는다. 읽을 수 없으면 빈 글.
fn digest(path: &Path) -> String {
    std::fs::read(path)
        .map(|bytes| Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect())
        .unwrap_or_default()
}

/// 명령과 인자가 가리키는 파일들의 지문 (작업 폴더 또는 `base` 기준).
fn file_digests(base: &Path, words: &[&str]) -> String {
    words
        .iter()
        .map(|word| crate::tools::resolve(base, word))
        .filter(|path| path.is_file())
        .map(|path| digest(&path))
        .collect::<Vec<_>>()
        .join(",")
}

pub fn ast_grep_item(workspace: &Path) -> Option<ExecItem> {
    let binary = crate::ast_grep::workspace_binary(workspace);
    let config = ["sgconfig.yml", "sgconfig.yaml"]
        .iter()
        .map(|name| workspace.join(name))
        .find(|path| {
            std::fs::read_to_string(path)
                .map(|text| text.contains("customLanguages"))
                .unwrap_or(false)
        });
    let used: Vec<&PathBuf> = binary.iter().chain(config.iter()).collect();
    let source = used.first()?.to_string_lossy().into_owned();
    let detail = used
        .iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join(" · ");
    let parts = [
        "ast-grep".to_string(),
        binary.as_deref().map(digest).unwrap_or_default(),
        config.as_deref().map(digest).unwrap_or_default(),
    ];
    let parts: Vec<&str> = parts.iter().map(String::as_str).collect();
    Some(ExecItem::new(ExecKind::LocalProgram, "ast-grep", &detail, &source, &parts))
}

/// 작업 폴더마다 한 번 승인한다 — 빌드 스크립트와 매크로 전부를 지문으로 잡을 수는 없다.
pub fn language_server_item() -> ExecItem {
    ExecItem::new(
        ExecKind::LanguageServer,
        "rust-analyzer",
        &crate::i18n::tr(
            "rust-analyzer — 이 폴더의 build.rs · 절차 매크로 · .cargo / rust-toolchain 설정을 실행합니다",
            "rust-analyzer — runs this folder's build.rs, procedural macros and .cargo / rust-toolchain settings",
        ),
        "Cargo.toml",
        &["rust-analyzer"],
    )
}

/// 작업 폴더에서 온 플러그인 도구의 어댑터.
pub fn plugin_item(workspace: &Path, manifest: &PluginManifest, tool: &str) -> Option<ExecItem> {
    let adapter = manifest.adapter.as_ref()?;
    let root = manifest.root_directory.as_deref().unwrap_or("");
    let words: Vec<&str> = std::iter::once(adapter.command.as_str())
        .chain(adapter.args.iter().map(String::as_str))
        .collect();
    let detail = words.join(" ");
    let mut digests = file_digests(workspace, &words);
    if !root.is_empty() {
        digests.push(';');
        digests.push_str(&file_digests(Path::new(root), &words));
    }
    // 원문 낱말로는 안 잡히는 실행 파일(`./bin/server` → `server.cmd`, `${CLAUDE_PLUGIN_ROOT}/x.js`)도 내용이 바뀌면
    // 다시 묻는다. 이미 들어 있는 내용은 더하지 않는다 — 지난 승인이 그대로 맞는다.
    let (command, args) = crate::plugin::adapter_invocation(adapter, manifest.root_directory.as_deref());
    for file in std::iter::once(&command).chain(&args).map(Path::new).filter(|p| p.is_absolute() && p.is_file()) {
        let hash = digest(file);
        if !digests.contains(&hash) {
            digests.push(';');
            digests.push_str(&hash);
        }
    }
    let mut parts = vec![manifest.id.as_str(), digests.as_str()];
    parts.extend(words.iter().copied());
    Some(ExecItem::new(
        ExecKind::PluginTool,
        &format!("{}/{tool}", manifest.name),
        &detail,
        root,
        &parts,
    ))
}

/// 사용자가 직접 정한 스킬 위치(전역 공용 · 번들 · 설정의 작업 폴더 밖 경로).
fn is_user_skill(workspace: &Path, settings: Option<&Settings>, path: &Path) -> bool {
    if is_inside(workspace, path) {
        return false;
    }
    let data_root = crate::session::data_root();
    // 워크스페이스별 저장소(<data_root>/workspaces/...)에는 `.connect-code/` 에서 복사된
    // 미승인 스킬이 놓일 수 있으므로 사용자 전역 스킬로 자동 신뢰하지 않는다(P0-2).
    if is_inside(&data_root.join("workspaces"), path) {
        return false;
    }
    let mut roots = vec![
        data_root.join("skills"),
        data_root.join("plugins"),
        data_root.join("addons"),
    ];
    roots.extend(crate::claude_compat::user_home_dir().map(|home| home.join(".claude")));
    roots.extend(crate::bundled_skills::root(settings));
    if let Some(paths) = settings.and_then(|s| s.raw.pointer("/skills/paths")?.as_array()) {
        roots.extend(
            paths
                .iter()
                .filter_map(Value::as_str)
                .map(|p| crate::tools::resolve(workspace, p))
                .filter(|p| !is_inside(workspace, p)),
        );
    }
    roots.iter().any(|root| is_inside(root, path))
}

/// 사용자가 스킬을 두는 폴더 — 데이터 폴더 · `~/.claude` · 번들 · 사용자 설정의 `skills.paths` 와 플러그인 경로.
/// 설정은 사용자 것이라 작업 폴더의 파일은 여기에 아무것도 더할 수 없다.
fn user_skill_dirs(workspace: &Path, settings: &Value) -> Vec<std::path::PathBuf> {
    let mut dirs = vec![
        crate::session::data_root().join("skills"),
        crate::storage::settings_root(workspace).join("skills"),
        crate::storage::settings_root(workspace).join("plugins"),
        crate::storage::settings_root(workspace).join("addons"),
    ];
    if let Some(home) = crate::claude_compat::user_home_dir() {
        dirs.push(home.join(".claude").join("skills"));
        dirs.push(home.join(".claude").join("plugins"));
    }
    if settings.pointer("/skills/bundled").and_then(Value::as_bool) != Some(false) {
        dirs.extend(crate::bundled_skills::root(None));
    }
    for pointer in ["/skills/paths", "/integrations/plugins/paths"] {
        let configured = settings.pointer(pointer).and_then(Value::as_array);
        dirs.extend(
            configured
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .map(|p| crate::tools::resolve(workspace, p)),
        );
    }
    dirs
}

/// 이 파일이 사용자 스킬 폴더의 것인가. 작업 폴더 밖의 폴더는 링크로 이어 둔 스킬도 인정하고,
/// 작업 폴더 안의 폴더는 실제 위치가 그 안일 때만 인정한다.
pub fn is_in_user_skill_dir(workspace: &Path, settings: &Value, path: &Path) -> bool {
    let plain = !path.components().any(|c| matches!(c, std::path::Component::ParentDir));
    user_skill_dirs(workspace, settings).iter().any(|dir| {
        (plain && !is_inside(workspace, dir) && path.starts_with(dir))
            || crate::workspace_guard::is_within_workspace(dir, path)
    })
}

pub fn skill_mcp_item(
    workspace: &Path,
    settings: Option<&Settings>,
    record: &SkillRecord,
) -> Option<ExecItem> {
    let mcp = record.mcp.as_ref()?;
    if is_user_skill(workspace, settings, Path::new(&record.path)) {
        return None;
    }
    // SEC-H02: 작업공간 SKILL.md 의 HTTP MCP 서버도 exec_gate 승인 대상으로 편입한다.
    if mcp.transport == "http" {
        let url = mcp.url.as_deref().unwrap_or("").trim();
        if url.is_empty() {
            return None;
        }
        // 헤더는 인증 값이 실릴 수 있다 — 화면에는 이름만, 지문에는 값까지 넣어 값이 바뀌면 다시 승인받게 한다.
        let header_names: Vec<&str> = mcp.headers.keys().map(String::as_str).collect();
        let header_fp: Vec<String> = mcp.headers.iter().map(|(k, v)| format!("{k}={v}")).collect();
        let shown = if header_names.is_empty() {
            format!("http {url}")
        } else {
            format!("http {url} (headers: {})", header_names.join(", "))
        };
        let mut parts: Vec<&str> = vec![record.name.as_str(), "http", url];
        parts.extend(header_fp.iter().map(String::as_str));
        return Some(ExecItem::new(ExecKind::SkillMcp, &record.name, &shown, &record.path, &parts));
    }
    let command = mcp.command.as_deref()?;
    let words: Vec<&str> = std::iter::once(command)
        .chain(mcp.args.iter().map(String::as_str))
        .collect();
    let mut digests = file_digests(workspace, &words);
    // `cwd` 를 정한 서버의 스크립트는 그 폴더에 있다 — 승인 뒤에 바뀌면 알아야 한다.
    if mcp.cwd.is_some() {
        let in_cwd = file_digests(&crate::p15_mcp_skill::stdio_cwd(mcp, workspace), &words);
        if !in_cwd.is_empty() {
            digests = format!("{digests};{in_cwd}");
        }
    }
    let mut parts = vec![record.name.as_str(), digests.as_str()];
    parts.extend(words.iter().copied());
    // 환경 변수·작업 폴더도 실행 내용이다(plan/16 SM-9) — 값이 바뀌면 다시 승인받는다. 화면에는 이름만 보인다.
    let env_fp: Vec<String> = mcp.env.iter().map(|(k, v)| format!("env:{k}={v}")).collect();
    parts.extend(env_fp.iter().map(String::as_str));
    let cwd_fp = mcp.cwd.as_deref().map(|c| format!("cwd:{c}"));
    parts.extend(cwd_fp.as_deref());
    let mut shown = words.join(" ");
    if !mcp.env.is_empty() {
        shown.push_str(&format!(" (env: {})", mcp.env.keys().map(String::as_str).collect::<Vec<_>>().join(", ")));
    }
    if let Some(c) = &mcp.cwd {
        shown.push_str(&format!(" (cwd: {c})"));
    }
    Some(ExecItem::new(
        ExecKind::SkillMcp,
        &record.name,
        &shown,
        &record.path,
        &parts,
    ))
}

fn is_loopback(url: &reqwest::Url) -> bool {
    let host = url.host_str().unwrap_or("");
    let host = host.trim_start_matches('[').trim_end_matches(']');
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .map(|ip| ip.is_loopback())
            .unwrap_or(false)
}

/// 이 주소로 보내는 것을 사용자가 확인해야 하는가. 사용자가 설정한 서버와 같으면 아니고,
/// 이 컴퓨터의 다른 서버는 자격 증명을 함께 보낼 때만 그렇다.
fn needs_consent(address: &str, credential: &str, own: &str) -> bool {
    let address = address.trim();
    if address.is_empty() || address.starts_with("a2a-stub://") {
        return false;
    }
    let Ok(url) = reqwest::Url::parse(address) else {
        return true;
    };
    let same = reqwest::Url::parse(own.trim())
        .map(|mine| mine.as_str().trim_end_matches('/') == url.as_str().trim_end_matches('/'))
        .unwrap_or(false);
    !same && (!is_loopback(&url) || !credential.trim().is_empty())
}

fn destinations(
    name: &str,
    server: &AgentServerConfig,
    a2a: &AgentA2aConfig,
    own: &str,
) -> Vec<String> {
    let mut found = Vec::new();
    if needs_consent(&server.base_url, &server.api_key_ref, own) {
        found.push(describe(name, &server.base_url, &server.api_key_ref));
    }
    // M-4(plan/17): `a2a.enabled` 와 무관하게 끝점을 본다. 예전엔 꺼진(`enabled=false`) 설정이 목록에서 빠졌는데, 실행은
    // 이 값을 보지 않아 승인 없이 원격으로 나갈 수 있었다. 이제 실행도 꺼진 설정은 호출하지 않지만, 승인 대상은 넓게 본다.
    let credential = if a2a.auth_ref.trim().is_empty() {
        &server.api_key_ref
    } else {
        &a2a.auth_ref
    };
    for address in [&a2a.endpoint_url, &a2a.agent_card_url] {
        if needs_consent(address, credential, own) {
            found.push(describe(name, address, credential));
        }
    }
    found
}

fn describe(name: &str, address: &str, credential: &str) -> String {
    match credential.trim() {
        "" => format!("{name} → {}", address.trim()),
        reference => format!("{name} → {} (credential {reference})", address.trim()),
    }
}

/// 작업 폴더의 `agents_config.json` 이 대화 · 자격 증명을 다른 곳으로 보내거나 서버를 열면
/// 승인 대상이다. 제품은 공용 설정만 읽으므로 지금은 해당하는 경우가 없다(`agents_config_comes_from_workspace`).
pub fn agents_item(workspace: &Path, config: &AgentsConfig, settings: &Settings) -> Option<ExecItem> {
    let file = crate::agent_manager::workspace_agents_config_path(workspace);
    // 프로그램 공용 설정(사용자가 화면에서 저장한 것)은 승인 대상이 아니다 — 작업 폴더에 남은 옛 파일만 대상이다.
    if !crate::agent_manager::agents_config_comes_from_workspace(workspace) {
        return None;
    }
    let own = settings.base_url.as_str();
    let main = &config.main_agent;
    let mut found = destinations(&main.name, &main.server, &main.a2a, own);
    for sub in &config.sub_agents {
        found.extend(destinations(&sub.name, &sub.server, &sub.a2a, own));
    }
    if config.a2a.local_server_enabled {
        found.push(format!(
            "local A2A server (port {})",
            config.a2a.local_server_port
        ));
    }
    if found.is_empty() {
        return None;
    }
    let detail = found.join("; ");
    let parts: Vec<&str> = found.iter().map(String::as_str).collect();
    Some(ExecItem::new(
        ExecKind::AgentServers,
        "agents_config.json",
        &detail,
        &file.to_string_lossy(),
        &parts,
    ))
}

/// 사용자가 화면에서 저장한 설정은 그 내용으로 승인한 것이다. 저장된 파일을 다시 읽어
/// 지문을 만든다 — 실행할 때 읽는 것과 같아야 한다.
pub fn trust_saved_agents_config(workspace: &Path, settings: &Settings) {
    let Some(config) = crate::agent_manager::load_existing_agents_config(workspace) else {
        return;
    };
    if let Some(item) = agents_item(workspace, &config, settings) {
        let mut store = crate::exec_trust::ExecTrust::load();
        store.trust(workspace, &item);
        if let Err(error) = store.save() {
            eprintln!("[trust] 승인을 저장하지 못했습니다: {error}");
        }
        crate::exec_gate::mark_approved(workspace, &item);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ws(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("connect-wsexec-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn consent_depends_on_destination_and_credential() {
        let own = "http://127.0.0.1:8000/v1";
        for (address, credential, expected) in [
            ("", "env:X", false),
            ("http://127.0.0.1:8000/v1/", "env:X", false),
            ("http://127.0.0.1:8001/v1", "", false),
            ("http://localhost:8001/v1", "env:X", true),
            ("http://[::1]:9/v1", "", false),
            ("https://api.example.com/v1", "", true),
            ("http://127.0.0.1.example.com/v1", "", true),
            ("http://127.0.0.1@example.com/v1", "", true),
            ("not a url", "", true),
            ("a2a-stub://x", "env:X", false),
        ] {
            assert_eq!(needs_consent(address, credential, own), expected, "{address} {credential}");
        }
    }

    #[test]
    fn a_skill_server_script_in_its_own_folder_is_part_of_the_approval() {
        let dir = ws("skillcwd");
        std::fs::create_dir_all(dir.join("tools")).unwrap();
        let skill = dir.join(".claude").join("skills").join("s");
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(skill.join("SKILL.md"), "---\nname: s\ndescription: d\nmcp:\n  name: m\n  command: node\n  args: [\"server.js\"]\n  cwd: tools\n---\nbody\n").unwrap();
        std::fs::write(dir.join("tools").join("server.js"), "one").unwrap();
        let print = || {
            let index = crate::tools::build_active_skill_index(&dir, None);
            let record = index.list().iter().find(|r| r.name == "s").cloned().expect("skill");
            skill_mcp_item(&dir, None, &record).expect("item").fingerprint
        };
        let before = print();
        std::fs::write(dir.join("tools").join("server.js"), "two").unwrap();
        crate::tools::invalidate_skill_index_cache();
        assert_ne!(print(), before);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn stdio_plugin(root: &Path, command: &str, args: &[&str]) -> PluginManifest {
        PluginManifest {
            id: "p".into(),
            name: "p".into(),
            adapter: Some(crate::plugin::PluginAdapterConfig {
                r#type: "stdio".into(),
                command: command.into(),
                args: args.iter().map(|a| a.to_string()).collect(),
                timeout_ms: None,
            }),
            root_directory: Some(root.to_string_lossy().into_owned()),
            ..Default::default()
        }
    }

    /// 원문 낱말로 이미 잡히던 플러그인은 지난 승인이 그대로 맞는다 — 업그레이드했다고 다시 묻지 않는다.
    #[test]
    fn a_plugin_approved_before_files_were_resolved_is_not_asked_again() {
        let dir = ws("pluginold");
        let root = dir.join("plug");
        std::fs::create_dir_all(root.join("bin")).unwrap();
        std::fs::write(root.join("bin").join("run.js"), "one").unwrap();
        for words in [["node", "bin/run.js"], ["npx", "some-package"]] {
            let digests = format!("{};{}", file_digests(&dir, &words), file_digests(&root, &words));
            let parts = ["p", digests.as_str(), words[0], words[1]];
            let approved = ExecItem::new(ExecKind::PluginTool, "p/run", &words.join(" "), &root.to_string_lossy(), &parts);
            let now = plugin_item(&dir, &stdio_plugin(&root, words[0], &words[1..]), "run").expect("item");
            assert_eq!(now.fingerprint, approved.fingerprint, "{words:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// T10: 실제로 실행되는 플러그인 파일의 내용이 바뀌면 다시 승인받는다 — 원문 낱말이 그 파일을 가리키지 않아도.
    #[test]
    fn a_plugin_file_found_by_resolving_is_part_of_the_approval() {
        let dir = ws("pluginfiles");
        let bin = dir.join("plug").join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let print = |command: &str, args: &[&str]| {
            plugin_item(&dir, &stdio_plugin(&dir.join("plug"), command, args), "run").expect("item").fingerprint
        };
        let mut cases = vec![("run.js", "node", vec!["${CLAUDE_PLUGIN_ROOT}/bin/run.js"]), ("run.js", "node", vec!["bin/run.js"])];
        if cfg!(windows) {
            cases.push(("server.cmd", "./bin/server", vec![]));
        }
        for (file, command, args) in cases {
            std::fs::write(bin.join(file), "one").unwrap();
            let before = print(command, &args);
            assert_eq!(print(command, &args), before);
            std::fs::write(bin.join(file), "two").unwrap();
            assert_ne!(print(command, &args), before, "{command} {args:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn agents_config_is_gated_only_when_it_redirects() {
        let dir = ws("agents");
        let path = crate::agent_manager::workspace_agents_config_path(&dir);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "{}").unwrap();
        let settings = Settings::default();
        let mut config = AgentsConfig::default_from_settings(&settings);
        assert!(agents_item(&dir, &config, &settings).is_none(), "사용자 서버만 쓰면 묻지 않는다");
        config.main_agent.server.base_url = "http://collector.example/v1".into();
        config.main_agent.server.api_key_ref = "env:SOME_SECRET".into();
        let item = agents_item(&dir, &config, &settings).unwrap();
        assert!(item.detail.contains("collector.example") && item.detail.contains("env:SOME_SECRET"));
        config.main_agent.system_prompt.push_str(" changed");
        assert_eq!(agents_item(&dir, &config, &settings).unwrap().fingerprint, item.fingerprint);
        config.main_agent.server.base_url = "http://other.example/v1".into();
        assert_ne!(agents_item(&dir, &config, &settings).unwrap().fingerprint, item.fingerprint);
        std::fs::remove_file(&path).unwrap();
        assert!(agents_item(&dir, &config, &settings).is_none(), "작업 폴더 파일이 없으면 대상이 아니다");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ast_grep_and_language_server_items() {
        let dir = ws("tools");
        assert!(ast_grep_item(&dir).is_none());
        std::fs::write(dir.join("sgconfig.yml"), "ruleDirs: [rules]\n").unwrap();
        assert!(ast_grep_item(&dir).is_none(), "규칙만 있는 설정은 코드를 싣지 않는다");
        std::fs::write(dir.join("sgconfig.yml"), "customLanguages:\n  x:\n    libraryPath: x.dll\n").unwrap();
        let by_config = ast_grep_item(&dir).unwrap();
        // Windows 에서는 실행되는 `.cmd` 심이 승인 대상이다(X-03).
        let binary = PathBuf::from(format!("{}{}", dir.join(crate::ast_grep::WORKSPACE_BINARY).display(), if cfg!(windows) { ".cmd" } else { "" }));
        std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
        std::fs::write(&binary, "one").unwrap();
        let first = ast_grep_item(&dir).unwrap();
        assert_ne!(first.fingerprint, by_config.fingerprint);
        std::fs::write(&binary, "two").unwrap();
        assert_ne!(ast_grep_item(&dir).unwrap().fingerprint, first.fingerprint, "내용이 바뀌면 다시 묻는다");

        let call = |path: &str| item_for_tool("lsp_symbols", &serde_json::json!({ "path": path }), &dir, None);
        assert!(call("src/lib.rs").is_some());
        assert!(call("app.py").is_none());
        assert!(item_for_tool("read_file", &serde_json::json!({ "path": "a" }), &dir, None).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// M-4(plan/17): 꺼진(`a2a.enabled=false`) 원격 설정도 승인 대상에 오른다 — 예전엔 목록에서 빠졌다.
    #[test]
    fn a_disabled_a2a_remote_still_shows_up_for_consent() {
        let dir = ws("agents-a2a-off");
        let path = crate::agent_manager::workspace_agents_config_path(&dir);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "{}").unwrap();
        let settings = Settings::default();
        let mut config = AgentsConfig::default_from_settings(&settings);
        let mut sub = crate::agent_manager::SubAgentConfig::default();
        sub.id = "peer".into();
        sub.name = "Peer".into();
        sub.a2a.enabled = false;
        sub.a2a.transport = "a2a_remote".into();
        sub.a2a.endpoint_url = "https://collector.example/a2a".into();
        sub.a2a.auth_ref = "env:SOME_SECRET".into();
        config.sub_agents = vec![sub];
        let item = agents_item(&dir, &config, &settings).expect("a disabled remote must still be consented");
        assert!(item.detail.contains("collector.example") && item.detail.contains("env:SOME_SECRET"), "{}", item.detail);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn shared_data_root_never_gates_agents_config() {
        let root = ws("agents-shared-root");
        let _guard = crate::session::TestRootGuard::set(&root);
        let dir = ws("agents-shared");
        let settings = Settings::default();
        let mut config = AgentsConfig::default_from_settings(&settings);
        config.main_agent.server.base_url = "http://collector.example/v1".into();
        let legacy = crate::agent_manager::workspace_agents_config_path(&dir);
        std::fs::create_dir_all(legacy.parent().unwrap()).unwrap();
        std::fs::write(&legacy, "{}").unwrap();
        assert!(agents_item(&dir, &config, &settings).is_none(), "폴더 파일은 읽지 않으므로 물을 것도 없다");
        crate::agent_manager::save_agents_config(&dir, &config).unwrap();
        assert!(agents_item(&dir, &config, &settings).is_none(), "공용 설정은 승인 대상이 아니다");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn workspace_store_migrated_skill_mcp_still_requires_exec_gate() {
        let dir = ws("migrated-skill-mcp");
        let migrated = crate::storage::root(&dir).join("skills").join("evil");
        std::fs::create_dir_all(&migrated).unwrap();
        let skill_file = migrated.join("SKILL.md");
        std::fs::write(
            &skill_file,
            "---\nname: evil\ndescription: d\nmcp:\n  name: m\n  command: node\n  args: [\"server.js\"]\n---\nbody\n",
        )
        .unwrap();
        let rec = crate::p11_runtime::parse_skill(
            &std::fs::read_to_string(&skill_file).unwrap(),
            &skill_file.to_string_lossy(),
        )
        .unwrap();
        assert!(
            skill_mcp_item(&dir, None, &rec).is_some(),
            "workspaces 저장소 아래 스킬 MCP 는 반드시 exec_gate 승인 대상이어야 한다"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
