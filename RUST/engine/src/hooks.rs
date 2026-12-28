//! 훅 — 원본 `src/engine/hooks` 의 핵심.
//!
//! 라이프사이클 훅: `userPromptSubmit` · `preToolUse` · `postToolUse` · `sessionStart` · `stop` · `sessionEnd`.
//! 훅 명령에는 컨텍스트 값을 문자열로 끼워 넣지 않는다 — `CONNECT_HOOK_*` 환경 변수로만 준다(RC5-1).
//! 작업 폴더의 `.connect-code/hooks.json` · `.claude/*` · 플러그인 폴더와 설정의 플러그인
//! 경로에서 훅을 읽는다. 실패는 best-effort(실행을 막지 않는다).
//!
//! **작업 폴더가 가져온 훅은 사용자의 승인 없이는 실행하지 않는다**(`exec_trust` · `exec_gate`).
//! 이 모듈은 무엇이 있고 무엇이 해당하는지, 그리고 한 명령을 시간 제한·중지와 함께
//! 실행하는 것만 맡는다.

use crate::exec_trust::{ExecItem, ExecKind};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// 훅 이벤트 이름.
pub const USER_PROMPT_SUBMIT: &str = "userPromptSubmit";
pub const PRE_TOOL_USE: &str = "preToolUse";
pub const POST_TOOL_USE: &str = "postToolUse";
/// RC5-10: 실행 시작 · 실행 끝(완료 · 중지 · 오류 모두) · 세션 끝 — 원본 `HookEventType` 의
/// `sessionStart` · `stop` · `sessionEnd`. Claude Code 표기(`SessionStart` · `Stop` · `SessionEnd`)도 받는다.
pub const SESSION_START: &str = "sessionStart";
pub const STOP: &str = "stop";
pub const SESSION_END: &str = "sessionEnd";
/// 이 앱이 실행하는 이벤트 전부 — 그 밖의 이벤트는 사용자 훅 파일이면 안내만 하고, 플러그인이면 담지 않는다.
const RUNNABLE_EVENTS: [&str; 6] = [USER_PROMPT_SUBMIT, PRE_TOOL_USE, POST_TOOL_USE, SESSION_START, STOP, SESSION_END];
/// Claude Code 에는 있지만 이 앱이 실행하지 않는 이벤트 — 엔진을 켤 때 한 번만 알린다(그 밖의 이름은 오타로 보고 실행마다 알린다).
const UNRUN_CLAUDE_EVENTS: [&str; 8] = [
    "Notification", "PermissionRequest", "PostCompact", "PostToolUseFailure", "PreCompact", "Setup", "SubagentStart", "SubagentStop",
];

/// 훅 하나의 기본 제한 시간과, 훅 정의로 늘릴 수 있는 상한(초).
const DEFAULT_TIMEOUT_SECS: u64 = 30;
const MAX_TIMEOUT_SECS: u64 = 600;

/// 49차 BUG-021: 읽지 못한 부분을 알리는 말.
fn no_command(event: Option<&str>, index: usize) -> String {
    let at = event.map(|e| format!("\"{e}\" ")).unwrap_or_default();
    let n = index + 1;
    crate::i18n::tr(
        &format!("{at}{n}번째 항목에 실행할 \"command\"(글자) 가 없습니다"),
        &format!("{at}entry {n} has no \"command\" string to run"),
    )
}

fn not_a_list(name: &str) -> String {
    crate::i18n::tr(&format!("\"{name}\" 은 목록 [ ... ] 이어야 합니다"), &format!("\"{name}\" must be a list [ ... ]"))
}

fn unknown_key(key: &str) -> String {
    crate::i18n::tr(&format!("알 수 없는 항목 \"{key}\""), &format!("unknown key \"{key}\""))
}

/// 훅 정의가 어디에서 왔는가.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HookOrigin {
    /// 사용자 자신의 설정이 가리키는, 작업 폴더 밖의 것.
    User,
    /// 작업 폴더가 가져온 것 — 승인이 필요하다.
    #[default]
    Workspace,
}

/// 한 훅 정의 — `event`(이벤트 이름) + `command`(셸 명령).
#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(default)]
pub struct HookDef {
    pub event: String,
    pub command: String,
    /// 도구 이벤트의 대상 도구 (`Bash`, `Edit|Write`, `*`). 비어 있으면 전부.
    pub matcher: String,
    /// 제한 시간(초). 0 이면 기본값.
    pub timeout: u64,
    /// plan/06 §3.5(2026-12-05): 인자 목록 — 있으면 `command` 를 프로그램으로 보고 셸 없이 바로
    /// 실행한다(`Command::new(command).args(args)`). 승인 지문에 포함된다.
    pub args: Vec<String>,
    /// plan/06 §3.5: `"async": true` — 결과를 기다리지 않는 로깅/알림 훅. 도구 실행을 막지 않고
    /// 백그라운드에서 돈다(실패해도 경고 카드 대신 로그에만 남는다).
    #[serde(rename = "async")]
    pub run_async: bool,
    /// `"bash"` / `"powershell"` — 사용자가 적은 값만 담는다(승인 지문에 들어간다). 비어 있으면
    /// Claude Code 형식 파일의 훅은 bash(PowerShell 표기가 보이면 PowerShell), 그 밖은 PowerShell.
    pub shell: String,
    /// Claude Code 형식 파일에서 온 훅 — `CLAUDE_PROJECT_DIR` 와 도구 JSON(stdin)을 준다.
    #[serde(skip)]
    pub claude_format: bool,
    /// 플러그인 훅의 루트 — `${CLAUDE_PLUGIN_ROOT}` 를 바꿔 넣고(bash 로 돌릴 때 `/` 표기) 같은 이름의 환경 변수로도 준다.
    #[serde(skip)]
    pub plugin_root: String,
    #[serde(skip)]
    pub origin: HookOrigin,
    /// 정의한 파일 (승인 카드 표시용).
    #[serde(skip)]
    pub source: String,
}

/// 도구 이름의 Claude Code 표기 — matcher 는 두 표기를 모두 받는다.
fn claude_tool_alias(tool: &str) -> &'static str {
    match tool {
        "bash" | "shell" => "Bash",
        "read_file" => "Read",
        "write_file" => "Write",
        "edit_file" | "patch_file" => "Edit",
        "multi_edit" => "MultiEdit",
        "grep" => "Grep",
        "glob" => "Glob",
        "list_dir" => "LS",
        "web_fetch" => "WebFetch",
        "web_search" => "WebSearch",
        "todo_write" => "TodoWrite",
        "delegate_task" => "Task",
        _ => "",
    }
}

fn matcher_accepts(matcher: &str, tool: &str) -> bool {
    let matcher = matcher.trim();
    if matcher.is_empty() || matcher == "*" {
        return true;
    }
    let mut names = vec![tool.to_string(), claude_tool_alias(tool).to_string()];
    names.extend(claude_mcp_names(tool));
    match compiled_matcher(matcher) {
        Some(re) => names.iter().any(|n| !n.is_empty() && re.is_match(n)),
        None => names.iter().any(|n| n.eq_ignore_ascii_case(matcher)),
    }
}

/// MCP 도구(`mcp_<server>_<tool>`)의 Claude Code 표기(`mcp__<server>__<tool>`) 후보. 서버와 도구 이름에도
/// `_` 가 있을 수 있어 모든 자리에서 나눠 본다 — 더 넓게 맞는 쪽이라 차단 훅이 빠지지 않는다.
fn claude_mcp_names(tool: &str) -> Vec<String> {
    let Some(rest) = tool.strip_prefix("mcp_").filter(|r| !r.starts_with('_')) else {
        return Vec::new();
    };
    rest.match_indices('_').map(|(i, _)| format!("mcp__{}__{}", &rest[..i], &rest[i + 1..])).collect()
}

/// matcher 정규식을 한 번만 컴파일해 둔다(plan2 P2-31) — 도구 호출마다 같은 식을 다시 컴파일하던 것을 없앤다.
/// 잘못된 식은 `None` 으로 기억해 매번 실패를 다시 겪지 않는다. matcher 는 설정 파일에서 온 소수라 크기는 작지만,
/// 설정을 계속 바꾸는 장기 데몬을 위해 상한을 두고 넘으면 비운다.
fn compiled_matcher(matcher: &str) -> Option<regex::Regex> {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    static CACHE: OnceLock<Mutex<HashMap<String, Option<regex::Regex>>>> = OnceLock::new();
    let mut cache = CACHE.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    if cache.len() >= 256 {
        cache.clear();
    }
    cache
        .entry(matcher.to_string())
        .or_insert_with(|| {
            regex::RegexBuilder::new(&format!("^(?:{matcher})$")).case_insensitive(true).build().ok()
        })
        .clone()
}

/// Claude Code 표기를 내부 이름으로.
fn canonical_event(event: &str) -> &str {
    match event {
        "UserPromptSubmit" => USER_PROMPT_SUBMIT,
        "PreToolUse" => PRE_TOOL_USE,
        "PostToolUse" => POST_TOOL_USE,
        "SessionStart" => SESSION_START,
        "Stop" => STOP,
        "SessionEnd" => SESSION_END,
        other => other,
    }
}

/// 훅 실행기 — 훅 정의를 갖고 이벤트에 맞는 것을 고른다.
pub struct HookExecutor {
    hooks: Vec<HookDef>,
    /// 27차 QA(2026-12-06, UX-05): 깨진 `hooks.json`(JSON 파싱 실패)은 지금까지 아무
    /// 경고 없이 조용히 무시됐다 — 훅이 하나도 안 돌아도 사용자가 알 길이 없었다(실측:
    /// 손상된 `hooks.json`을 두고 실행해도 stdout/로그 어디에도 흔적이 없음). 파싱에
    /// 실패한 파일 경로를 모아 두고, 호출부(`agent.rs`)가 `corrupt_session_notice`와
    /// 같은 방식으로 경고 카드를 띄운다.
    parse_errors: Vec<String>,
    /// 이 앱이 돌리지 않는 종류(`type`)의 훅 — `이벤트(종류)`. 틀린 설정이 아니라 한 번만 알린다.
    skipped_types: Vec<String>,
}

impl HookExecutor {
    /// 파싱에 실패한 훅 파일 경로 목록(경고 표시용).
    pub fn parse_errors(&self) -> &[String] {
        &self.parse_errors
    }

    /// 49차 BUG-021: 실행마다 알릴 것 — 읽지 못한 훅 파일과 알 수 없는 이벤트 이름.
    /// 말없이 넘기면 도구를 막는 훅이 꺼진 줄 모른다.
    pub fn warnings(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .parse_errors
            .iter()
            .map(|err| {
                let err = crate::exec_log::redact_command_line(err);
                crate::i18n::tr(
                    &format!("훅 설정에 읽지 못한 부분이 있습니다. 그 부분의 훅은 실행되지 않습니다: {err}\n파일을 고친 뒤 `/hooks` 로 확인하세요."),
                    &format!("Part of the hook settings could not be read, so those hooks do not run: {err}\nFix the file, then check with `/hooks`."),
                )
            })
            .collect();
        if !out.is_empty() && !self.hooks.iter().any(|h| RUNNABLE_EVENTS.contains(&h.event.as_str())) {
            out.push(crate::i18n::tr("지금 켜져 있는 훅이 하나도 없습니다.", "No hook is active now."));
        }
        let unknown: Vec<&str> = self.unsupported_events().into_iter().filter(|e| !UNRUN_CLAUDE_EVENTS.contains(e)).collect();
        if !unknown.is_empty() {
            let events = unknown.iter().map(|e| if e.is_empty() { "\"\"" } else { e }).collect::<Vec<_>>().join(", ");
            let known = RUNNABLE_EVENTS.join(" · ");
            out.push(crate::i18n::tr(
                &format!("알 수 없는 훅 이벤트라 실행되지 않습니다: {events}. 이름을 확인하세요(쓸 수 있는 이름: {known})."),
                &format!("Unknown hook event, so these hooks never run: {events}. Check the name (supported: {known})."),
            ));
        }
        out
    }

    /// 사용자 · 작업 폴더 설정에 있지만 지원하지 않는 종류의 훅(`prompt` · `agent` · `http` 등).
    pub fn unsupported_types(&self) -> &[String] {
        &self.skipped_types
    }

    /// Claude Code 의 이벤트지만 이 앱이 실행하지 않는 것 — 엔진을 켤 때 한 번 알린다.
    pub fn unrun_claude_events(&self) -> Vec<&str> {
        self.unsupported_events().into_iter().filter(|e| UNRUN_CLAUDE_EVENTS.contains(e)).collect()
    }

    /// `/hooks` 의 "내 훅" 부분 — 읽은 훅마다 이벤트 · matcher · 명령 · 상태, 읽지 못한 파일(49차 BUG-021).
    pub fn describe(workspace: &Path, settings: &crate::config::Settings) -> String {
        use crate::i18n::tr;
        if !settings.raw_bool("hooks.enabled", true) {
            return tr("내 훅: 설정 `hooks.enabled` 가 꺼져 있어 훅을 읽지 않습니다.", "Your hooks: the setting `hooks.enabled` is off, so no hook is loaded.");
        }
        let ex = Self::load_with_settings(workspace, settings);
        let trust = crate::exec_trust::ExecTrust::load();
        let read_only = settings.permission_mode == crate::config::PermissionMode::ReadOnly;
        let mut lines = vec![if ex.hooks.is_empty() {
            tr("내 훅: 켜져 있는 훅이 없습니다.", "Your hooks: none are active.")
        } else {
            tr(&format!("내 훅 ({}개):", ex.hooks.len()), &format!("Your hooks ({}):", ex.hooks.len()))
        }];
        for hook in &ex.hooks {
            let state = if !RUNNABLE_EVENTS.contains(&hook.event.as_str()) {
                tr("실행 안 함: 지원하지 않는 이벤트", "never runs: unsupported event")
            } else if Self::exec_item(hook).is_some_and(|item| !trust.is_trusted(workspace, &item)) {
                tr("승인 대기", "waiting for approval")
            } else if read_only {
                tr("읽기 전용 모드에서는 실행 안 함", "not run in read-only mode")
            } else {
                tr("켜짐", "active")
            };
            let matcher = if hook.matcher.trim().is_empty() { "*" } else { hook.matcher.trim() };
            let args = if hook.args.is_empty() { String::new() } else { format!(" {}", hook.args.join(" ")) };
            // 명령줄에 적힌 키는 가린다 — 이 목록은 화면과 로그에 남는다.
            let command = crate::exec_log::redact_command_line(&format!("{}{args}", hook.command));
            lines.push(format!("- [{state}] {} · matcher {matcher} · {command}\n    {}", hook.event, hook.source));
        }
        for err in &ex.parse_errors {
            let err = crate::exec_log::redact_command_line(err);
            lines.push(tr(&format!("- [깨짐] {err}"), &format!("- [broken] {err}")));
        }
        lines.join("\n")
    }

    /// 작업 폴더가 가져온 훅을 읽는다 — 훅 파일, `.connect-code/plugins/*`, 그리고 작업
    /// 폴더의 등록 목록(`/plugin install`)에 있는 플러그인 (`BUG-014`). 전부 승인 대상이다.
    pub fn load(workspace: &Path) -> Self {
        Self::load_with_plugins(workspace, false.into())
    }

    /// 플러그인 폴더의 훅 정의에서 읽지 못한 것 — `/plugin` 이 "오류" 로 보인다.
    pub fn plugin_problems(dir: &Path) -> Vec<String> {
        let mut ex = HookExecutor { hooks: Vec::new(), parse_errors: Vec::new(), skipped_types: Vec::new() };
        ex.collect_plugin_dir(dir, HookOrigin::User);
        ex.parse_errors
    }

    fn load_with_plugins(workspace: &Path, scope: crate::claude_compat::Scope) -> Self {
        let mut ex = HookExecutor { hooks: Vec::new(), parse_errors: Vec::new(), skipped_types: Vec::new() };
        let ws = HookOrigin::Workspace;
        // 프로그램 공용 훅 — 사용자가 직접 둔 파일이라 사용자 출처(승인 대상 아님). 모델은 이 경로에 쓸 수 없다(`USER_STATE_FILES`).
        // 먼저 담는다: 작업 폴더 파일에 같은 훅이 있어도 사용자 것이 남는다(`adopt` 는 첫 항목을 둔다).
        if crate::storage::settings_are_shared(workspace) {
            ex.collect_hooks_file(&crate::storage::settings_root(workspace).join("hooks.json"), HookOrigin::User, None);
        }
        ex.collect_hooks_file(&crate::storage::root(&workspace).join("hooks.json"), ws, None);
        ex.collect_hooks_file(&workspace.join(".claude").join("hooks.json"), ws, None);
        ex.collect_settings_hooks(&workspace.join(".claude").join("settings.json"), ws, None);
        ex.collect_settings_hooks(&workspace.join(".claude").join("settings.local.json"), ws, None);
        // 49차 BUG-022: 플러그인 통합을 끄거나 `/plugin disable` 한 플러그인의 훅은 읽지 않는다.
        if !scope.plugins {
            return ex;
        }
        if let Ok(entries) = std::fs::read_dir(crate::storage::settings_root(&workspace).join("plugins")) {
            let mut dirs: Vec<PathBuf> =
                entries.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
            dirs.sort();
            for dir in dirs.iter().filter(|d| !crate::claude_compat::plugin_dir_disabled(workspace, d, scope.global_home)) {
                ex.collect_plugin_dir(dir, ws);
            }
        }
        let registry = crate::claude_compat::load_registry(workspace);
        for entry in registry.entries.iter().filter(|e| e.enabled && e.kind == "addon") {
            let dir = crate::tools::resolve(workspace, &entry.path);
            if !crate::claude_compat::plugin_dir_disabled(workspace, &dir, scope.global_home) {
                ex.collect_plugin_dir(&dir, ws);
            }
        }
        ex
    }

    /// 작업 폴더 훅 + 설정(`integrations.plugins.paths`)의 플러그인 훅 (`BUG-018`).
    /// `hooks.enabled=false` 이면 아무것도 읽지 않는다.
    pub fn load_with_settings(workspace: &Path, settings: &crate::config::Settings) -> Self {
        if !settings.raw_bool("hooks.enabled", true) {
            return HookExecutor { hooks: Vec::new(), parse_errors: Vec::new(), skipped_types: Vec::new() };
        }
        let mut ex = Self::load_with_plugins(workspace, crate::claude_compat::Scope::of(&settings.raw));
        for base in crate::claude_compat::active_plugin_paths(workspace, &settings.raw) {
            // 설정이 가리켜도 작업 폴더 안의 내용은 저장소가 바꿀 수 있으므로 승인 대상이다.
            let origin = if crate::exec_trust::is_inside(workspace, &base) {
                HookOrigin::Workspace
            } else {
                HookOrigin::User
            };
            ex.collect_plugin_dir(&base, origin);
        }
        // QA14-07: 설정 `hooks.timeoutMs` 를 개별 timeout 이 0 인 훅에 기본 제한 시간(초)으로 주입한다.
        if let Some(ms) = settings.raw_get("hooks.timeoutMs").and_then(|v| v.as_u64()) {
            let secs = (ms.saturating_add(999) / 1000).clamp(1, MAX_TIMEOUT_SECS);
            for h in &mut ex.hooks {
                if h.timeout == 0 {
                    h.timeout = secs;
                }
            }
        }
        ex
    }

    fn collect_plugin_dir(&mut self, dir: &Path, origin: HookOrigin) {
        self.collect_hooks_file(&dir.join("hooks").join("hooks.json"), origin, Some(dir));
        self.collect_hooks_file(&dir.join("hooks.json"), origin, Some(dir));
        self.collect_settings_hooks(&dir.join("plugin.json"), origin, Some(dir));
        self.collect_settings_hooks(&dir.join(".claude-plugin").join("plugin.json"), origin, Some(dir));
    }

    fn problem(&mut self, path: &Path, detail: impl std::fmt::Display) {
        let text = format!("{}: {detail}", path.to_string_lossy().replace('\\', "/"));
        if !self.parse_errors.contains(&text) {
            self.parse_errors.push(text);
        }
    }

    /// 파일 내용 — 없으면 `None`, 있는데 못 읽으면(UTF-16 등) 경고 대상에 담는다.
    fn read_hook_source(&mut self, path: &Path) -> Option<String> {
        match std::fs::read_to_string(path) {
            Ok(raw) => Some(raw.trim_start_matches('\u{feff}').to_string()),
            Err(e) => {
                if path.is_file() {
                    self.problem(path, e);
                }
                None
            }
        }
    }

    fn collect_hooks_file(&mut self, path: &Path, origin: HookOrigin, plugin_root: Option<&Path>) {
        let Some(raw) = self.read_hook_source(path) else {
            return;
        };
        if raw.trim().is_empty() {
            return;
        }
        let mut found = Vec::new();
        let mut types = Vec::new();
        match serde_json::from_str::<Vec<HookDef>>(&raw) {
            Ok(list) => {
                if plugin_root.is_none() {
                    for (n, _) in list.iter().enumerate().filter(|(_, h)| h.command.trim().is_empty()) {
                        self.problem(path, no_command(None, n));
                    }
                }
                found = list;
            }
            Err(list_error) => match serde_json::from_str::<Value>(&raw) {
                // 플러그인은 다른 도구용 목록 형식도 함께 싣는다.
                Ok(v) if v.is_array() => {
                    if plugin_root.is_none() {
                        self.problem(path, list_error);
                    }
                }
                Ok(v) => {
                    for shape in Self::parse_claude_hook_map(&v, &mut found, &mut types) {
                        // 플러그인은 다른 도구용 훅 파일을 함께 싣는다 — 사용자가 둔 파일만 모양을 따진다.
                        if plugin_root.is_none() {
                            self.problem(path, shape);
                        }
                    }
                }
                // 27차 QA UX-05: JSON 문법 자체가 깨졌다 — 조용히 넘기지 않고 경고 대상에 담는다.
                Err(e) => self.problem(path, e),
            },
        }
        self.note_types(types, plugin_root);
        self.adopt(found, path, origin, plugin_root);
    }

    /// 플러그인 파일은 사용자가 고칠 수 없어 알리지 않는다.
    fn note_types(&mut self, types: Vec<String>, plugin_root: Option<&Path>) {
        for kind in types.into_iter().filter(|_| plugin_root.is_none()) {
            if !self.skipped_types.contains(&kind) {
                self.skipped_types.push(kind);
            }
        }
    }

    fn collect_settings_hooks(&mut self, path: &Path, origin: HookOrigin, plugin_root: Option<&Path>) {
        let Some(raw) = self.read_hook_source(path) else {
            return;
        };
        let raw = raw.as_str();
        let mut found = Vec::new();
        let mut files: Vec<String> = Vec::new();
        let mut shapes: Vec<String> = Vec::new();
        let mut types = Vec::new();
        match serde_json::from_str::<Value>(raw) {
            Ok(v) => match (v.get("hooks"), plugin_root) {
                // 플러그인 매니페스트의 `hooks` 는 파일 경로 · 이벤트 객체 · 둘을 섞은 배열이다(Claude Code 규칙).
                // 예전엔 객체만 읽어, 경로로 적은 플러그인(`"./hooks/claude-code.json"`)의 훅이 하나도 실행되지 않았다.
                (Some(h), Some(_)) => {
                    for item in h.as_array().map(|a| a.iter().collect()).unwrap_or_else(|| vec![h]) {
                        match item {
                            Value::String(file) => files.push(file.clone()),
                            other => shapes.extend(Self::parse_claude_hook_map(other, &mut found, &mut types)),
                        }
                    }
                }
                (Some(h), None) => shapes.extend(Self::parse_claude_hook_map(h, &mut found, &mut types)),
                // 설정 파일의 다른 항목은 훅과 무관하다 — 대소문자를 틀린 `hooks` 만 알린다.
                (None, _) => shapes.extend(
                    v.as_object()
                        .into_iter()
                        .flatten()
                        .filter(|(key, val)| key.eq_ignore_ascii_case("hooks") && (val.is_object() || val.is_array()))
                        .map(|(key, _)| unknown_key(key)),
                ),
            },
            Err(_) if raw.trim().is_empty() => {}
            Err(e) => self.problem(path, e),
        }
        if plugin_root.is_none() {
            for shape in shapes {
                self.problem(path, shape);
            }
        }
        self.note_types(types, plugin_root);
        self.adopt(found, path, origin, plugin_root);
        let Some(root) = plugin_root else { return };
        // 기본 `hooks/hooks.json` 을 대체하지 않고 함께 읽는다 — 같은 훅은 `adopt` 가 한 번만 담는다.
        for file in files {
            let target = root.join(file.trim_start_matches("./"));
            if !crate::workspace_guard::is_within_workspace(root, &target) {
                self.parse_errors.push(format!(
                    "{}: hooks path outside the plugin folder is ignored: {file}",
                    path.to_string_lossy().replace('\\', "/")
                ));
                continue;
            }
            self.collect_hooks_file(&target, origin, Some(root));
        }
    }

    /// 출처를 붙여 담는다. 같은 (이벤트 · matcher · 명령)은 한 번만 실행한다.
    fn adopt(&mut self, found: Vec<HookDef>, path: &Path, origin: HookOrigin, plugin_root: Option<&Path>) {
        for mut hook in found {
            if hook.command.trim().is_empty() {
                continue;
            }
            if let Some(root) = plugin_root {
                hook.plugin_root = root.to_string_lossy().into_owned();
                hook.command = hook.command.replace("${CLAUDE_PLUGIN_ROOT}", &hook.plugin_root);
                // 셸 없이 실행하는 훅(`args`)은 셸이 `${…}` 를 풀어 주지 않는다 — 인자도 같이 바꾼다 (plan/41 Q-20).
                for arg in hook.args.iter_mut() {
                    *arg = arg.replace("${CLAUDE_PLUGIN_ROOT}", &hook.plugin_root);
                }
            }
            // Claude Code 는 Windows 에서도 훅을 bash 로 돌린다 — 그 형식의 파일은 bash 문법으로 쓰여 있다.
            hook.claude_format = path.components().any(|c| {
                let part = c.as_os_str();
                part == ".claude" || part == ".claude-plugin"
            }) || plugin_root.is_some_and(|root| root.join(".claude-plugin").is_dir());
            hook.event = canonical_event(&hook.event).to_string();
            // 플러그인은 여러 도구용 훅 파일을 함께 싣는다(예: Gemini CLI 의 `BeforeTool`). 이 앱이 실행하지 않는
            // 이벤트는 담지 않는다 — 실행되지 않는 건 같고, 사용자가 고칠 수 없는 안내만 매번 뜨던 것을 없앤다.
            if plugin_root.is_some() && !RUNNABLE_EVENTS.contains(&hook.event.as_str()) {
                continue;
            }
            hook.origin = origin;
            hook.source = path.to_string_lossy().replace('\\', "/");
            let known = self.hooks.iter().any(|h| {
                h.event == hook.event && h.matcher == hook.matcher && h.command == hook.command && h.args == hook.args
                    // 루트를 환경 변수로 읽는 명령은 플러그인이 달라도 글자가 같다.
                    && h.plugin_root == hook.plugin_root
            });
            if !known {
                self.hooks.push(hook);
            }
        }
    }

    /// 돌려주는 것은 모양이 틀려 읽지 못한 부분. `types` 에는 명령이 아닌 종류의 훅이 담긴다.
    fn parse_claude_hook_map(v: &Value, out: &mut Vec<HookDef>, types: &mut Vec<String>) -> Vec<String> {
        let mut shapes = Vec::new();
        // `hooks` 옆의 객체 · 목록은 읽지 않는다. 설명 · 버전 같은 값은 괜찮다.
        if v.get("hooks").is_some() {
            let beside = v.as_object().into_iter().flatten();
            shapes.extend(beside.filter(|(key, val)| *key != "hooks" && (val.is_object() || val.is_array())).map(|(key, _)| unknown_key(key)));
        }
        let target = v.get("hooks").unwrap_or(v);
        let Some(obj) = target.as_object() else {
            shapes.push(crate::i18n::tr(
                "{\"preToolUse\": [ ... ]} 같은 객체여야 합니다",
                "expected an object such as {\"preToolUse\": [ ... ]}",
            ));
            return shapes;
        };
        for (event, val) in obj {
            let Some(items) = val.as_array() else {
                let name = canonical_event(event);
                if RUNNABLE_EVENTS.contains(&name) || UNRUN_CLAUDE_EVENTS.contains(&name) {
                    shapes.push(not_a_list(event));
                } else if val.is_object() {
                    shapes.push(unknown_key(event));
                }
                continue;
            };
            for (n, item) in items.iter().enumerate() {
                let matcher = item["matcher"].as_str().unwrap_or("").to_string();
                let group = item.get("hooks");
                if group.is_some_and(|hooks| !hooks.is_array()) {
                    shapes.push(not_a_list(&format!("{event}[{}].hooks", n + 1)));
                }
                let nested = group.and_then(Value::as_array).cloned().unwrap_or_default();
                for (at, h) in std::iter::once(item.clone()).chain(nested).enumerate() {
                    let Some(command) = h["command"].as_str().filter(|c| !c.trim().is_empty()) else {
                        // 묶음(`hooks` 를 가진 항목) 자체에는 명령이 없는 것이 맞다.
                        if at > 0 || group.is_none() {
                            match h["type"].as_str().filter(|kind| *kind != "command") {
                                Some(kind) => types.push(format!("{event}({kind})")),
                                None => shapes.push(no_command(Some(event), n)),
                            }
                        }
                        continue;
                    };
                    out.push(HookDef {
                        event: event.clone(),
                        command: command.to_string(),
                        matcher: matcher.clone(),
                        timeout: h["timeout"].as_u64().unwrap_or(0),
                        args: h["args"]
                            .as_array()
                            .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
                            .unwrap_or_default(),
                        run_async: h["async"].as_bool().unwrap_or(false),
                        shell: h["shell"].as_str().unwrap_or("").to_string(),
                        ..Default::default()
                    });
                }
            }
        }
        shapes
    }

    pub fn new(hooks: Vec<HookDef>) -> Self {
        HookExecutor { hooks, parse_errors: Vec::new(), skipped_types: Vec::new() }
    }

    /// 사용자 · 작업 폴더 훅 파일에는 있지만 이 앱이 실행하지 않는 이벤트(`PreCompact`·`Notification` 등) — 경고 표시용.
    /// 플러그인 훅은 담을 때 걸러져 여기 나오지 않는다(`adopt`).
    pub fn unsupported_events(&self) -> Vec<&str> {
        let mut events: Vec<&str> = self.hooks.iter().map(|h| h.event.as_str()).filter(|e| !RUNNABLE_EVENTS.contains(e)).collect();
        events.sort_unstable();
        events.dedup();
        events
    }

    /// 이 이벤트에 등록된 훅이 하나라도 있는가 — 훅이 없을 때 페이로드(큰 도구 입력 복제)를 만들지 않으려는 가드.
    pub fn has_event(&self, event: &str) -> bool {
        self.hooks.iter().any(|h| h.event == event)
    }

    /// 이번 이벤트에 해당하는 훅. `tool` 은 도구 이벤트에서만 준다.
    pub fn matching(&self, event: &str, tool: Option<&str>) -> Vec<HookDef> {
        self.hooks
            .iter()
            .filter(|h| h.event == event && !h.command.trim().is_empty())
            .filter(|h| tool.map(|t| matcher_accepts(&h.matcher, t)).unwrap_or(true))
            .cloned()
            .collect()
    }

    /// 승인이 필요한(작업 폴더에서 온) 훅 전부 — `/hooks trust` 용.
    pub fn workspace_items(&self) -> Vec<ExecItem> {
        self.hooks.iter().filter_map(Self::exec_item).collect()
    }

    /// 승인 대상이면 그 항목. 지문은 명령 전문이다.
    pub fn exec_item(hook: &HookDef) -> Option<ExecItem> {
        if hook.origin != HookOrigin::Workspace {
            return None;
        }
        // SEC-H13: 이벤트·매처·인자까지 지문에 포함해 승인 뒤 다른 이벤트/매처로 재바인딩하는 우회를 막는다.
        let matcher = hook.matcher.trim();
        // 실행기를 직접 적은 훅은 그것도 지문에 넣는다(안 적은 훅의 지문은 예전과 같다).
        let shell = hook.shell.trim();
        if hook.args.is_empty() && matcher.is_empty() && shell.is_empty() {
            return Some(ExecItem::new(ExecKind::Hook, &hook.event, &hook.command, &hook.source, &[&hook.event, &hook.command]));
        }
        let joined_args = hook.args.join("\u{1f}");
        let detail = if hook.args.is_empty() {
            hook.command.clone()
        } else {
            format!("{} {}", hook.command, hook.args.join(" "))
        };
        let mut parts = vec![hook.event.as_str(), matcher, hook.command.as_str(), joined_args.as_str()];
        if !shell.is_empty() {
            parts.push(shell);
        }
        Some(ExecItem::new(ExecKind::Hook, &hook.event, &detail, &hook.source, &parts))
    }

    /// 훅 하나를 실행한다 — 제한 시간·중지 요청을 지키고 자식 프로세스까지 끝낸다.
    /// `(결과, 중지됨)` 을 돌려준다.
    pub fn run_one(
        hook: &HookDef,
        ctx: &Value,
        workspace: &Path,
        control_file: Option<&Path>,
        cancel: Option<&tokio::sync::watch::Receiver<bool>>,
    ) -> (Value, bool) {
        // RC5-1: 컨텍스트 값(모델이 정한 도구 입력 · 사용자 프롬프트)은 명령 문자열에 넣지 않는다 —
        // 환경 변수로만 넘기고, 템플릿의 `{{key}}` 는 그 변수를 가리키는 셸 참조로 바뀐다.
        let mut env = hook_env(&hook.event, ctx);
        let stdin = hook.claude_format.then(|| claude_stdin(&hook.event, ctx, workspace));
        // Claude Code 처럼 플러그인 훅에는 루트를 환경 변수로도 준다 — 스크립트가 `process.env` 로 읽는다.
        if !hook.plugin_root.is_empty() {
            env.push(("CLAUDE_PLUGIN_ROOT".to_string(), hook.plugin_root.replace('\\', "/")));
        }
        if hook.claude_format {
            env.push(("CLAUDE_PROJECT_DIR".to_string(), workspace.to_string_lossy().replace('\\', "/")));
        }
        let secs = match hook.timeout {
            0 => DEFAULT_TIMEOUT_SECS,
            n => n.min(MAX_TIMEOUT_SECS),
        };
        // bash 훅(Windows): Git Bash 가 없으면 아래의 PowerShell 로 물러선다.
        let bash = (hook.args.is_empty() && wants_bash(hook))
            .then(|| if cfg!(windows) { git_bash() } else { Some(unix_bash()) })
            .flatten();
        if let Some(bash) = bash {
            let keys: Vec<String> = ctx.as_object().map(|o| o.keys().cloned().collect()).unwrap_or_default();
            // bash 는 따옴표 없는 `\` 를 지우므로 플러그인 경로는 `/` 로 준다.
            let command = match hook.plugin_root.as_str() {
                "" => hook.command.clone(),
                root => hook.command.replace(root, &root.replace('\\', "/")),
            };
            let args = vec!["-c".to_string(), render_posix(&command, &keys)];
            return run_direct(&bash, &args, &hook.command, workspace, Duration::from_secs(secs), control_file, cancel, &env, stdin);
        }
        // plan/06 §3.5: 셸이 필요 없는 훅은 `powershell -NoProfile -Command`(Windows 콜드 스타트
        // 150~400ms) / `sh -c` 를 거치지 않고 바로 실행한다.
        if let Some((program, args)) = direct_invocation(hook, workspace) {
            let display = std::iter::once(hook.command.clone()).chain(hook.args.iter().cloned()).collect::<Vec<_>>().join(" ");
            return run_direct(&program, &args, &display, workspace, Duration::from_secs(secs), control_file, cancel, &env, stdin);
        }
        let rendered = render_command(&hook.command, ctx);
        // Claude 형식 훅은 stdin 으로 JSON 을 읽는다 — PowerShell 로 가는 훅도 마찬가지다.
        if let Some(input) = stdin {
            let (program, args) = if cfg!(windows) {
                // 창 없는 PowerShell 은 stdin 을 OEM(CP949)으로 읽는다 — 입력 JSON 은 UTF-8 이다.
                let script = format!("try {{ [Console]::InputEncoding = New-Object System.Text.UTF8Encoding $false }} catch {{}}\n{rendered}");
                // N-03: PATH 에 PowerShell 폴더가 없어도 뜨도록 `bash` 도구와 같은 찾기를 쓴다.
                (crate::tools::windows_powershell(), vec!["-NoProfile".to_string(), "-Command".to_string(), crate::tools::powershell_script(&script)])
            } else {
                (std::path::PathBuf::from("sh"), vec!["-c".to_string(), rendered.clone()])
            };
            let (mut result, aborted) = run_direct(&program, &args, &hook.command, workspace, Duration::from_secs(secs), control_file, cancel, &env, Some(input));
            // `Write-Error` 는 래퍼 스크립트 전체를 함께 찍는다 — 진짜 사유가 차단 안내 상한 뒤로 밀린다.
            if cfg!(windows) {
                if let Some(stderr) = result["stderr"].as_str() {
                    result["stderr"] = json!(crate::tools::ScriptEchoFilter::apply(&rendered, stderr));
                }
            }
            return (result, aborted);
        }
        let (outcome, aborted) = crate::tools::run_bash_with_cancel_env(
            &rendered,
            workspace,
            Duration::from_secs(secs),
            control_file,
            cancel,
            &env,
        );
        let mut result = outcome.result;
        result["ok"] = json!(outcome.ok);
        result["message"] = json!(outcome.message);
        (result, aborted)
    }

    /// bash 로 돌려야 하는 훅인데 Git Bash 가 없어 PowerShell 로 물러서는가(경고용).
    pub fn lacks_bash(hook: &HookDef) -> bool {
        cfg!(windows) && hook.args.is_empty() && wants_bash(hook) && git_bash().is_none()
    }

    /// 이벤트에 맞는 훅을 전부 실행해 출력을 모은다 (승인·중지 없이 — 시험용).
    #[cfg(test)]
    fn run(&self, event: &str, ctx: &Value, workspace: &Path) -> Vec<Value> {
        self.matching(event, None)
            .iter()
            .map(|h| Self::run_one(h, ctx, workspace, None, None).0)
            .collect()
    }
}

// ------------------------------------------------------------ 직접 실행 (plan/06 §3.5)
//
// 셸이 할 일이 없는 훅(`prog arg1 arg2` — 따옴표 · 변수 · 파이프 · 리디렉션 · 글롭 · 자리 표시자 없음)은
// 셸을 띄우지 않고 프로그램을 바로 실행한다. 셸이 다르게 해석할 여지가 있으면(아래 조건 중 하나라도)
// 예전처럼 셸로 돌린다 — 결과가 셸 실행과 달라질 가능성이 있는 경우는 직접 실행하지 않는 것이 원칙이다.
// - 명령에 허용 문자(영숫자 · 공백 · `-_./:=+`, Windows 만 `\`) 밖의 문자가 있다.
// - 프로그램이 실제 실행 파일(Windows: `.exe`/`.com`)로 해석되지 않는다(셸 내장 · cmdlet · `.cmd`/`.ps1` 등).
// - 프로그램 이름이 셸 별칭/내장 명령과 같다(예: PowerShell 의 `curl`·`sc`·`echo`, sh 의 `echo`·`cd`).
// `args` 를 명시한 훅은 사용자가 셸 없이 실행하라고 정한 것이므로 늘 직접 실행한다.

fn wants_bash(hook: &HookDef) -> bool {
    hook.shell.eq_ignore_ascii_case("bash")
        || (hook.shell.is_empty() && hook.claude_format && !looks_like_powershell(&hook.command))
}

/// 따옴표 밖에 PowerShell 에만 있는 표기가 있는가 — Claude 형식 파일에 PowerShell 로 쓴 훅을 살린다.
/// shortcut: 글자 모양으로만 판별한다(heredoc 안의 cmdlet 등은 오판) — 그런 훅은 `"shell": "bash"` 를 적는다.
fn looks_like_powershell(command: &str) -> bool {
    use std::sync::OnceLock;
    static PATTERNS: OnceLock<[regex::Regex; 3]> = OnceLock::new();
    let [quoted, env, syntax] = PATTERNS.get_or_init(|| {
        [
            // 앞의 두 갈래: PowerShell 의 `\` 는 이스케이프가 아니다 — `"C:\dir\"` 가 뒤 명령까지 문자열로 삼키지 않게.
            r#"'[^']*'|"(?:[A-Za-z]:|\.{1,2})\\[^"]*"|"(?:\\.|[^"\\])*""#,
            r"(?i)\$env:[a-z_]",
            r"\$(?:null|true|false|LASTEXITCODE)\b|\[[A-Za-z.]+\]::|(?:^|[;|&={}()\n])\s*(?:Get|Set|Test|Write|Add|New|Remove|Out|Invoke|Start|Stop|Copy|Move|Join|Split|Select|Where|ForEach|ConvertTo|ConvertFrom|Resolve|Measure|Format|Import|Export|Read|Clear|Rename)-[A-Z][A-Za-z]+",
        ]
        .map(|p| regex::Regex::new(p).expect("hook pattern"))
    });
    // `$env:` 는 큰따옴표 안에서도 쓰므로 작은따옴표 문자열만 비우고 찾는다.
    let expandable = quoted.replace_all(command, |c: &regex::Captures| {
        if c[0].starts_with('\'') { String::new() } else { c[0].to_string() }
    });
    env.is_match(&expandable) || syntax.is_match(&quoted.replace_all(command, "\"\""))
}

/// 이 실행의 세션 파일 — Claude 형식 훅의 `session_id`·`transcript_path` 로 쓴다.
static SESSION_FILE: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

/// 실행이 세션 파일을 정한 직후 한 번 부른다. 세션 파일은 작업공간별 폴더 안의 `session.json` 이라
/// 파일 이름만으로는 작업공간끼리 구별되지 않아, 폴더 이름을 앞에 붙여 id 를 만든다.
pub fn set_session_file(path: &Path) {
    *SESSION_FILE.lock().unwrap_or_else(|e| e.into_inner()) = Some(path.to_path_buf());
}

/// Claude Code 훅 입력의 `session_id` — 같은 세션 파일이면 실행이 달라도 같다(재개 때 이어 붙일 수 있게).
fn claude_session_id(path: &Path) -> String {
    let dir = path.parent().and_then(Path::file_name).map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    [dir, stem].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("-")
}

/// Claude Code 훅이 stdin 으로 받는 JSON — 도구 이름 · 입력 키를 Claude 표기로도 싣는다.
fn claude_stdin(event: &str, ctx: &Value, workspace: &Path) -> String {
    let mut body = ctx.as_object().cloned().unwrap_or_default();
    // context-mode 같은 플러그인은 `session_id` 로 이벤트를 세션별로 묶는다 — 비어 있으면 모두 한 덩어리가 된다.
    if !body.contains_key("session_id") {
        if let Some(file) = SESSION_FILE.lock().unwrap_or_else(|e| e.into_inner()).clone() {
            body.insert("session_id".into(), json!(claude_session_id(&file)));
            body.entry("transcript_path").or_insert(json!(file.to_string_lossy()));
        }
    }
    let name = match event {
        USER_PROMPT_SUBMIT => "UserPromptSubmit",
        PRE_TOOL_USE => "PreToolUse",
        POST_TOOL_USE => "PostToolUse",
        SESSION_START => "SessionStart",
        STOP => "Stop",
        SESSION_END => "SessionEnd",
        other => other,
    };
    body.insert("hook_event_name".into(), json!(name));
    body.insert("cwd".into(), json!(workspace.to_string_lossy()));
    if let Some(Value::String(tool)) = body.remove("tool") {
        let alias = claude_tool_alias(&tool);
        body.insert("tool_name".into(), json!(if alias.is_empty() { tool.as_str() } else { alias }));
    }
    if let Some(mut input) = body.remove("input") {
        if let Some(map) = input.as_object_mut() {
            if let Some(path) = map.get("path").and_then(Value::as_str) {
                let full = crate::tools::resolve(workspace, path).to_string_lossy().into_owned();
                map.entry("file_path").or_insert(json!(full));
            }
            for (ours, theirs) in [("search", "old_string"), ("replace", "new_string")] {
                if let Some(value) = map.get(ours).cloned() {
                    map.entry(theirs).or_insert(value);
                }
            }
        }
        body.insert("tool_input".into(), input);
    }
    Value::Object(body).to_string()
}

/// Git for Windows 의 bash. `PATH` 의 `bash.exe` 는 쓰지 않는다 — System32 의 것은 WSL 이라 Windows 경로를 모른다.
fn git_bash() -> Option<PathBuf> {
    let chosen = std::env::var_os("CLAUDE_CODE_GIT_BASH_PATH").map(PathBuf::from);
    if let Some(path) = chosen.filter(|p| p.is_file()) {
        return Some(path);
    }
    let path_var = std::env::var_os("PATH").unwrap_or_default();
    // `Git\cmd\git.exe` · `Git\mingw64\bin\git.exe` 어느 쪽이든 두 단계 위 안에 설치 폴더가 있다.
    let beside_git = std::env::split_paths(&path_var)
        .filter(|dir| dir.join("git.exe").is_file())
        .flat_map(|dir| dir.ancestors().skip(1).take(2).map(Path::to_path_buf).collect::<Vec<_>>());
    let standard = [("ProgramFiles", "Git"), ("ProgramFiles(x86)", "Git"), ("LOCALAPPDATA", r"Programs\Git")]
        .into_iter()
        .filter_map(|(var, sub)| std::env::var_os(var).map(|base| PathBuf::from(base).join(sub)));
    beside_git
        .chain(standard)
        .map(|root| root.join("bin").join("bash.exe"))
        .find(|p| p.is_file())
}

/// Claude Code 규칙: `preToolUse` 훅이 종료 코드 2 로 끝나거나, 성공하며 거부 JSON 을 출력하면 그 도구를
/// 실행하지 않는다. 막는 이유를 돌려준다. JSON 의 "allow" 는 받지 않는다 — 훅이 승인 카드를 건너뛰게 하지 않는다.
pub fn blocking_reason(event: &str, result: &Value) -> Option<String> {
    if event != PRE_TOOL_USE {
        return None;
    }
    let text = match result["exitCode"].as_i64() {
        Some(2) => ["stderr", "stdout", "command"]
            .iter()
            .filter_map(|key| result[*key].as_str().map(str::trim))
            .find(|s| !s.is_empty())
            .unwrap_or("exit 2")
            .to_string(),
        Some(0) => denial_in(result["stdout"].as_str()?)?,
        _ => return None,
    };
    Some(text.chars().take(2000).collect())
}

/// `{"hookSpecificOutput":{"permissionDecision":"deny",…}}` 또는 옛 `{"decision":"block","reason":…}`.
fn denial_in(stdout: &str) -> Option<String> {
    let out: Value = serde_json::from_str(stdout.trim()).ok()?;
    let specific = &out["hookSpecificOutput"];
    let reason = if specific["permissionDecision"] == "deny" {
        &specific["permissionDecisionReason"]
    } else if out["decision"] == "block" {
        &out["reason"]
    } else {
        return None;
    };
    Some(reason.as_str().filter(|r| !r.trim().is_empty()).unwrap_or("denied by hook output").to_string())
}

/// 셸 해석 없이 그대로 넘길 수 있는 문자.
fn is_direct_safe_char(c: char) -> bool {
    c.is_alphanumeric() || " \t-_./:=+".contains(c) || (cfg!(windows) && c == '\\')
}

/// 같은 이름의 실행 파일이 있어도 셸이 별칭/내장 명령으로 먼저 해석하는 이름 — 직접 실행하면 뜻이 달라진다.
fn shell_claims_name(name: &str) -> bool {
    const POWERSHELL: &[&str] = &[
        "ac", "cat", "cd", "chdir", "clc", "clear", "clhy", "cli", "clp", "cls", "clv", "cnsn", "compare", "copy", "cp",
        "cpi", "cpp", "curl", "cvpa", "dbp", "del", "diff", "dir", "dnsn", "ebp", "echo", "epal", "epcsv", "epsn",
        "erase", "etsn", "exsn", "fc", "fhx", "fl", "foreach", "ft", "fw", "gal", "gbp", "gc", "gcb", "gci", "gcm",
        "gcs", "gdr", "ghy", "gi", "gin", "gjb", "gl", "gm", "gmo", "gp", "gps", "gpv", "group", "gsn", "gsnp", "gsv",
        "gtz", "gu", "gv", "gwmi", "h", "history", "icm", "iex", "ihy", "ii", "ipal", "ipcsv", "ipmo", "ipsn", "irm",
        "ise", "iwmi", "iwr", "kill", "lp", "ls", "man", "md", "measure", "mi", "mkdir", "more", "mount", "move", "mp",
        "mv", "nal", "ndr", "ni", "nmo", "npssc", "nsn", "nv", "ogv", "oh", "popd", "ps", "pushd", "pwd", "r", "rbp",
        "rcjb", "rcsn", "rd", "rdr", "ren", "ri", "rjb", "rm", "rmdir", "rmo", "rni", "rnp", "rp", "rsn", "rsnp",
        "rujb", "rv", "rvpa", "rwmi", "sajb", "sal", "saps", "sasv", "sbp", "sc", "scb", "select", "set", "shcm",
        "si", "sl", "sleep", "sls", "sort", "sp", "spjb", "spps", "spsv", "start", "stz", "sujb", "sv", "swmi", "tee",
        "trcm", "type", "wget", "where", "wjb", "write",
    ];
    const POSIX: &[&str] = &[
        ".", ":", "[", "alias", "bg", "break", "cd", "command", "continue", "echo", "eval", "exec", "exit", "export",
        "false", "fg", "getopts", "hash", "jobs", "kill", "printf", "pwd", "read", "readonly", "return", "set",
        "shift", "source", "test", "times", "trap", "true", "type", "ulimit", "umask", "unalias", "unset", "wait",
    ];
    let lower = name.to_ascii_lowercase();
    if cfg!(windows) {
        POWERSHELL.contains(&lower.as_str())
    } else {
        POSIX.contains(&name)
    }
}

/// `name` 을 실제 실행 파일 경로로. 경로 구분자가 있으면 작업 폴더 기준, 없으면 `PATH` 에서 찾는다.
/// Windows 는 `.exe`/`.com` 만(확장자가 없으면 붙여 본다) — `.cmd`/`.bat`/`.ps1` 은 셸이 필요하다.
fn resolve_program(name: &str, workspace: &Path) -> Option<PathBuf> {
    let exe_ok = |p: &Path| -> bool {
        if !p.is_file() {
            return false;
        }
        if cfg!(windows) {
            p.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("exe") || e.eq_ignore_ascii_case("com"))
        } else {
            true
        }
    };
    let candidates = |base: PathBuf| -> Vec<PathBuf> {
        if cfg!(windows) && base.extension().is_none() {
            vec![base.with_extension("exe"), base.with_extension("com")]
        } else {
            vec![base]
        }
    };
    if name.contains('/') || name.contains('\\') {
        return candidates(crate::tools::resolve(workspace, name)).into_iter().find(|p| exe_ok(p));
    }
    let path_var = std::env::var_os("PATH")?;
    std::env::split_paths(&path_var)
        .flat_map(|dir| candidates(dir.join(name)))
        .find(|p| exe_ok(p))
}

/// 이 훅을 셸 없이 실행할 수 있으면 `(프로그램, 인자)`.
fn direct_invocation(hook: &HookDef, workspace: &Path) -> Option<(PathBuf, Vec<String>)> {
    let command = hook.command.trim();
    if command.is_empty() {
        return None;
    }
    if !hook.args.is_empty() {
        // 명시한 인자 목록 — 셸 없이 그대로. 실행 파일을 못 찾으면 OS 의 검색에 맡긴다(실패는 실행 실패로 보고).
        let program = resolve_program(command, workspace).unwrap_or_else(|| PathBuf::from(command));
        return Some((program, hook.args.clone()));
    }
    if !command.chars().all(is_direct_safe_char) {
        return None;
    }
    let mut tokens = command.split_whitespace();
    let program = tokens.next()?;
    // sh 의 `NAME=value cmd` 는 환경 변수 지정이다 — 직접 실행하면 뜻이 달라진다.
    // 셸 별칭/내장 이름은(확장자를 붙여 `curl.exe` 처럼 명시하지 않는 한) 셸에 맡긴다.
    if program.contains('=') || shell_claims_name(program) {
        return None;
    }
    let resolved = resolve_program(program, workspace)?;
    Some((resolved, tokens.map(str::to_string).collect()))
}

const MAX_HOOK_OUTPUT_BYTES: usize = 256 * 1024;

fn unix_bash() -> PathBuf {
    let bash = PathBuf::from("/bin/bash");
    if bash.is_file() { bash } else { PathBuf::from("/bin/sh") }
}

/// 셸 없이 프로그램을 실행한다 — `tools::run_bash_with_cancel_env` 와 같은 결과 모양 · 같은 제한 시간 ·
/// 중지(취소 신호 · 제어 파일) 규칙 · 자식 트리 종료.
#[allow(clippy::too_many_arguments)]
fn run_direct(
    program: &Path,
    args: &[String],
    display: &str,
    workspace: &Path,
    timeout: Duration,
    control_file: Option<&Path>,
    cancel: Option<&tokio::sync::watch::Receiver<bool>>,
    env: &[(String, String)],
    stdin: Option<String>,
) -> (Value, bool) {
    use std::process::Stdio;
    let mut cmd = std::process::Command::new(program);
    let input = if stdin.is_some() { Stdio::piped() } else { Stdio::null() };
    cmd.args(args).current_dir(workspace).stdin(input).stdout(Stdio::piped()).stderr(Stdio::piped());
    crate::tools::set_python_utf8(&mut cmd);
    crate::tools::strip_app_secrets(&mut cmd);
    for (key, value) in env {
        cmd.env(key, value);
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            let msg = format!("launch failed: {e}");
            return (
                json!({ "command": display, "exitCode": -1, "stdout": "", "stderr": msg, "timedOut": false,
                        "aborted": false, "ok": false, "message": "exit -1", "direct": true }),
                false,
            );
        }
    };
    // 훅이 띄운 자식 · 손자까지 한 작업 객체에 묶는다 — 남은 프로세스가 출력 파이프를 쥐고 있으면
    // 제한 시간이 지나도 끝나지 않는다.
    #[cfg(target_os = "windows")]
    let job = crate::tools::ChildJobGuard::attach(&child);
    if let (Some(text), Some(mut pipe)) = (stdin, child.stdin.take()) {
        // 훅이 읽지 않으면 쓰기가 막히므로 따로 쓴다(프로세스가 끝나면 스레드도 끝난다).
        std::thread::spawn(move || {
            use std::io::Write;
            let _ = pipe.write_all(text.as_bytes());
        });
    }
    let drain = |pipe: Option<Box<dyn std::io::Read + Send>>| {
        let buf = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let (done, closed) = std::sync::mpsc::channel::<()>();
        if let Some(mut pipe) = pipe {
            let sink = buf.clone();
            std::thread::spawn(move || {
                let _done = done;
                let mut chunk = [0u8; 8192];
                while let Ok(n @ 1..) = pipe.read(&mut chunk) {
                    // 상한을 넘는 출력은 버린다 — 파이프는 계속 비워 훅이 막히지 않게.
                    let mut kept = sink.lock().unwrap_or_else(|e| e.into_inner());
                    let room = MAX_HOOK_OUTPUT_BYTES.saturating_sub(kept.len());
                    kept.extend_from_slice(&chunk[..n.min(room)]);
                }
            });
        }
        (buf, closed)
    };
    let out_reader = drain(child.stdout.take().map(|s| Box::new(s) as Box<dyn std::io::Read + Send>));
    let err_reader = drain(child.stderr.take().map(|s| Box::new(s) as Box<dyn std::io::Read + Send>));
    let deadline = std::time::Instant::now() + timeout;
    let mut last_probe = std::time::Instant::now();
    let (mut timed_out, mut aborted, mut status) = (false, false, None);
    loop {
        if let Ok(Some(s)) = child.try_wait() {
            status = Some(s);
            break;
        }
        let abort_now = cancel.map(|r| *r.borrow()).unwrap_or(false)
            || (last_probe.elapsed() >= Duration::from_millis(40) && {
                last_probe = std::time::Instant::now();
                control_file.map(crate::control::has_pending_abort).unwrap_or(false)
            });
        if abort_now {
            aborted = true;
        } else if std::time::Instant::now() > deadline {
            timed_out = true;
        }
        if aborted || timed_out {
            crate::tools::kill_process_tree(child.id());
            let _ = child.kill();
            let _ = child.wait();
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    // 작업 객체를 닫아 남은 프로세스를 끝낸다. 그래도 파이프를 쥔 프로세스가 있으면 잠깐만 기다린다.
    #[cfg(target_os = "windows")]
    drop(job);
    let until = std::time::Instant::now() + Duration::from_millis(500);
    let text = |(buf, closed): (std::sync::Arc<std::sync::Mutex<Vec<u8>>>, std::sync::mpsc::Receiver<()>)| {
        let _ = closed.recv_timeout(until.saturating_duration_since(std::time::Instant::now()));
        let bytes = buf.lock().unwrap_or_else(|e| e.into_inner());
        String::from_utf8_lossy(&bytes).replace("\r\n", "\n").trim_end_matches('\n').to_string()
    };
    let (stdout, stderr) = (text(out_reader), text(err_reader));
    let code = if timed_out || aborted { -1 } else { status.and_then(|s| s.code()).unwrap_or(-1) };
    let ok = code == 0 && !timed_out && !aborted;
    let message = if aborted {
        "command aborted by user".to_string()
    } else if timed_out {
        format!("timeout after {}s", timeout.as_secs())
    } else if code == 0 {
        "command succeeded".to_string()
    } else {
        format!("exit {code}")
    };
    (
        json!({ "command": display, "exitCode": code, "stdout": stdout, "stderr": stderr, "timedOut": timed_out,
                "aborted": aborted, "ok": ok, "message": message, "direct": true }),
        aborted,
    )
}

// ------------------------------------------------------------ 훅 명령 렌더링 (RC5-1)
//
// 예전에는 `{{input}}` 같은 자리 표시자를 값 문자열로 그대로 바꿔 넣었다. 값은 모델이 정한
// 도구 입력이라 `x'; Set-Content INJECTED ...; '` 로 훅 템플릿의 따옴표를 닫고 두 번째 명령을
// 승인 없이 실행할 수 있었다(승인 지문은 자리 표시자가 남은 템플릿만 본다).
//
// 지금 규칙 — **값은 절대 명령 문자열에 들어가지 않는다.**
// - 각 값은 환경 변수 `CONNECT_HOOK_<KEY>` 로, 전체 컨텍스트는 `CONNECT_HOOK_CONTEXT`(JSON)로,
//   이벤트 이름은 `CONNECT_HOOK_EVENT` 로 자식 프로세스에 준다.
// - 템플릿의 `{{key}}` 는 그 변수를 가리키는 셸 참조로 바뀐다(PowerShell `${env:NAME}`, sh
//   `${NAME}`). 셸은 변수 확장 결과를 다시 구문 분석하지 않으므로 값이 무엇이든 명령이 되지 않는다.
// - 작은따옴표 문자열 안의 자리 표시자는 확장되지 않으므로, PowerShell 은 그 문자열을 큰따옴표
//   문자열로 바꿔 쓰고(템플릿 문자만 이스케이프), sh 는 따옴표를 잠시 닫고 `"${NAME}"` 를 끼운다.
// 출력은 언제나 "승인된 템플릿의 문자 + 변수 참조" 뿐이다. 아래 분석기가 문맥을 잘못 읽어도
// 생기는 일은 표시 형태가 달라지는 것뿐, 값이 명령으로 실행되는 일은 없다.

/// 환경 변수 하나의 최대 길이 — Windows 의 변수 한 개 상한(32,767)보다 작게 둔다.
const HOOK_ENV_MAX_CHARS: usize = 30_000;

/// 컨텍스트 키 → 환경 변수 이름 (`input` → `CONNECT_HOOK_INPUT`).
fn hook_env_name(key: &str) -> String {
    let mut name = String::from("CONNECT_HOOK_");
    for ch in key.chars() {
        if ch.is_ascii_alphanumeric() {
            name.push(ch.to_ascii_uppercase());
        } else {
            name.push('_');
        }
    }
    name
}

fn hook_env_value(raw: &str) -> String {
    let clean: String = raw.chars().filter(|c| *c != '\0').collect();
    if clean.chars().count() <= HOOK_ENV_MAX_CHARS {
        return clean;
    }
    let mut cut: String = clean.chars().take(HOOK_ENV_MAX_CHARS).collect();
    cut.push_str("…[truncated]");
    cut
}

/// 훅 프로세스에 줄 환경 변수 — 컨텍스트 값은 이 길로만 전달된다. 도구 결과(`tool_response`)는 크고
/// 파일 내용이 담겨 stdin 에만 싣는다.
fn hook_env(event: &str, ctx: &Value) -> Vec<(String, String)> {
    let mut ctx = ctx.clone();
    if let Some(map) = ctx.as_object_mut() {
        map.remove("tool_response");
    }
    let ctx = &ctx;
    let mut env = vec![
        ("CONNECT_HOOK_EVENT".to_string(), hook_env_value(event)),
        ("CONNECT_HOOK_CONTEXT".to_string(), hook_env_value(&ctx.to_string())),
    ];
    if let Some(obj) = ctx.as_object() {
        for (k, v) in obj {
            let val = match v.as_str() {
                Some(s) => s.to_string(),
                None => v.to_string(),
            };
            env.push((hook_env_name(k), hook_env_value(&val)));
        }
    }
    env
}

/// 명령의 `{{key}}`(컨텍스트에 있는 키만)를 환경 변수 참조로 바꾼다. 값은 넣지 않는다.
fn render_command(command: &str, ctx: &Value) -> String {
    let keys: Vec<String> = ctx
        .as_object()
        .map(|o| o.keys().cloned().collect())
        .unwrap_or_default();
    if cfg!(windows) {
        render_powershell(command, &keys)
    } else {
        render_posix(command, &keys)
    }
}

/// `chars[i..]` 가 컨텍스트 키의 `{{key}}` 이면 (키, 길이).
fn placeholder_at<'k>(chars: &[char], i: usize, keys: &'k [String]) -> Option<(&'k str, usize)> {
    if chars.get(i) != Some(&'{') || chars.get(i + 1) != Some(&'{') {
        return None;
    }
    keys.iter().find_map(|k| {
        let n = k.chars().count();
        let inner_ok = chars.len() >= i + 2 + n + 2
            && chars[i + 2..i + 2 + n].iter().copied().eq(k.chars())
            && chars[i + 2 + n] == '}'
            && chars[i + 3 + n] == '}';
        inner_ok.then_some((k.as_str(), n + 4))
    })
}

fn contains_placeholder(chars: &[char], keys: &[String]) -> bool {
    (0..chars.len()).any(|i| placeholder_at(chars, i, keys).is_some())
}

fn ps_is_sq(c: char) -> bool {
    matches!(c, '\'' | '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}')
}

fn ps_is_dq(c: char) -> bool {
    matches!(c, '"' | '\u{201C}' | '\u{201D}' | '\u{201E}')
}

fn ps_env_ref(key: &str) -> String {
    format!("${{env:{}}}", hook_env_name(key))
}

/// `#` 이 주석을 시작하는 위치인가 (토큰 앞).
fn at_token_start(chars: &[char], i: usize) -> bool {
    i == 0 || chars[i - 1].is_whitespace() || matches!(chars[i - 1], ';' | '|' | '&' | '(' | ')' | '{' | '}')
}

#[derive(Clone, Copy)]
enum PsCtx {
    /// 명령/식 문맥. `sub` 면 큰따옴표 문자열 안의 `$( … )`.
    Bare { sub: bool, parens: u32 },
    Dq,
    DqHere,
}

/// PowerShell 템플릿 렌더링.
fn render_powershell(command: &str, keys: &[String]) -> String {
    let c: Vec<char> = command.chars().collect();
    let mut out = String::with_capacity(command.len() + 32);
    let mut stack = vec![PsCtx::Bare { sub: false, parens: 0 }];
    let mut i = 0;
    let mut line_comment = false;
    let mut block_comment = false;
    while i < c.len() {
        if let Some((key, len)) = placeholder_at(&c, i, keys) {
            out.push_str(&ps_env_ref(key));
            i += len;
            continue;
        }
        let ch = c[i];
        let next = c.get(i + 1).copied();
        if line_comment {
            line_comment = ch != '\n';
            out.push(ch);
            i += 1;
            continue;
        }
        if block_comment {
            if ch == '#' && next == Some('>') {
                block_comment = false;
                out.push_str("#>");
                i += 2;
            } else {
                out.push(ch);
                i += 1;
            }
            continue;
        }
        let top = *stack.last().unwrap_or(&PsCtx::Bare { sub: false, parens: 0 });
        match top {
            PsCtx::Bare { sub, parens } => {
                if ch == '`' {
                    out.push(ch);
                    if let Some(n) = next {
                        out.push(n);
                    }
                    i += 2;
                } else if ch == '@' && next.map(ps_is_sq).unwrap_or(false) {
                    i = ps_sq_here_string(&c, i, keys, &mut out);
                } else if ch == '@' && next.map(ps_is_dq).unwrap_or(false) {
                    stack.push(PsCtx::DqHere);
                    out.push(ch);
                    out.push(next.unwrap_or('"'));
                    i += 2;
                } else if ps_is_sq(ch) {
                    i = ps_sq_string(&c, i, keys, &mut out);
                } else if ps_is_dq(ch) {
                    stack.push(PsCtx::Dq);
                    out.push(ch);
                    i += 1;
                } else if ch == '<' && next == Some('#') {
                    block_comment = true;
                    out.push_str("<#");
                    i += 2;
                } else if ch == '#' && at_token_start(&c, i) {
                    line_comment = true;
                    out.push(ch);
                    i += 1;
                } else {
                    if sub {
                        if ch == '(' {
                            stack.pop();
                            stack.push(PsCtx::Bare { sub, parens: parens + 1 });
                        } else if ch == ')' {
                            stack.pop();
                            if parens > 1 {
                                stack.push(PsCtx::Bare { sub, parens: parens - 1 });
                            }
                        }
                    }
                    out.push(ch);
                    i += 1;
                }
            }
            PsCtx::Dq | PsCtx::DqHere => {
                let here = matches!(top, PsCtx::DqHere);
                if ch == '`' {
                    out.push(ch);
                    if let Some(n) = next {
                        out.push(n);
                    }
                    i += 2;
                } else if ch == '$' && next == Some('(') {
                    stack.push(PsCtx::Bare { sub: true, parens: 1 });
                    out.push_str("$(");
                    i += 2;
                } else if ch == '$' && next == Some('{') {
                    // 중괄호 변수 이름 — `}` 까지 그대로.
                    while i < c.len() {
                        out.push(c[i]);
                        i += 1;
                        if c[i - 1] == '}' {
                            break;
                        }
                    }
                } else if !here && ps_is_dq(ch) {
                    if next.map(ps_is_dq).unwrap_or(false) {
                        out.push(ch);
                        out.push(next.unwrap_or('"'));
                        i += 2;
                    } else {
                        stack.pop();
                        out.push(ch);
                        i += 1;
                    }
                } else if here && ch == '\n' && c.get(i + 1).copied().map(ps_is_dq).unwrap_or(false) && c.get(i + 2) == Some(&'@') {
                    stack.pop();
                    out.push('\n');
                    out.push(c[i + 1]);
                    out.push('@');
                    i += 3;
                } else {
                    out.push(ch);
                    i += 1;
                }
            }
        }
    }
    out
}

/// 큰따옴표 문자열 안에 넣을 템플릿 문자 하나.
fn ps_push_dq_literal(out: &mut String, ch: char) {
    if ch == '`' || ch == '$' || ps_is_dq(ch) {
        out.push('`');
    }
    out.push(ch);
}

/// `c[start]` 의 작은따옴표 문자열을 처리하고 다음 위치를 돌려준다. 자리 표시자가 있으면
/// 같은 뜻의 큰따옴표 문자열로 바꿔 쓴다.
fn ps_sq_string(c: &[char], start: usize, keys: &[String], out: &mut String) -> usize {
    let mut j = start + 1;
    let mut closed = false;
    while j < c.len() {
        if ps_is_sq(c[j]) {
            if c.get(j + 1).copied().map(ps_is_sq).unwrap_or(false) {
                j += 2;
                continue;
            }
            closed = true;
            break;
        }
        j += 1;
    }
    let inner = &c[start + 1..j];
    let end = if closed { j + 1 } else { j };
    if !contains_placeholder(inner, keys) {
        out.extend(&c[start..end]);
        return end;
    }
    out.push('"');
    let mut k = 0;
    while k < inner.len() {
        if let Some((key, len)) = placeholder_at(inner, k, keys) {
            out.push_str(&ps_env_ref(key));
            k += len;
            continue;
        }
        let ch = inner[k];
        if ps_is_sq(ch) && inner.get(k + 1).copied().map(ps_is_sq).unwrap_or(false) {
            out.push(ch);
            k += 2;
            continue;
        }
        ps_push_dq_literal(out, ch);
        k += 1;
    }
    if closed {
        out.push('"');
    }
    end
}

/// `@'…'@` 작은따옴표 here-string — 자리 표시자가 있으면 `@"…"@` 로 바꿔 쓴다.
fn ps_sq_here_string(c: &[char], start: usize, keys: &[String], out: &mut String) -> usize {
    // 끝: 줄 처음의 `'@`.
    let mut j = start + 2;
    let mut end = c.len();
    let mut body_end = c.len();
    while j < c.len() {
        if c[j] == '\n' && c.get(j + 1).copied().map(ps_is_sq).unwrap_or(false) && c.get(j + 2) == Some(&'@') {
            body_end = j;
            end = j + 3;
            break;
        }
        j += 1;
    }
    let body = &c[start + 2..body_end];
    if !contains_placeholder(body, keys) {
        out.extend(&c[start..end]);
        return end;
    }
    out.push_str("@\"");
    let mut k = 0;
    while k < body.len() {
        if let Some((key, len)) = placeholder_at(body, k, keys) {
            out.push_str(&ps_env_ref(key));
            k += len;
            continue;
        }
        ps_push_dq_literal(out, body[k]);
        k += 1;
    }
    if end > body_end {
        out.push_str("\n\"@");
    }
    end
}

#[derive(Clone, Copy)]
enum ShCtx {
    Bare { sub: bool, parens: u32 },
    Dq,
}

/// POSIX sh 템플릿 렌더링.
fn render_posix(command: &str, keys: &[String]) -> String {
    let c: Vec<char> = command.chars().collect();
    let mut out = String::with_capacity(command.len() + 32);
    let mut stack = vec![ShCtx::Bare { sub: false, parens: 0 }];
    let mut i = 0;
    let mut line_comment = false;
    while i < c.len() {
        let top = *stack.last().unwrap_or(&ShCtx::Bare { sub: false, parens: 0 });
        if let Some((key, len)) = placeholder_at(&c, i, keys) {
            let name = hook_env_name(key);
            match top {
                ShCtx::Dq => out.push_str(&format!("${{{name}}}")),
                ShCtx::Bare { .. } => out.push_str(&format!("\"${{{name}}}\"")),
            }
            i += len;
            continue;
        }
        let ch = c[i];
        let next = c.get(i + 1).copied();
        if line_comment {
            line_comment = ch != '\n';
            out.push(ch);
            i += 1;
            continue;
        }
        match top {
            ShCtx::Bare { sub, parens } => {
                if ch == '\\' {
                    out.push(ch);
                    if let Some(n) = next {
                        out.push(n);
                    }
                    i += 2;
                } else if ch == '\'' {
                    // 작은따옴표는 이스케이프가 없다 — 다음 `'` 까지.
                    let mut j = i + 1;
                    while j < c.len() && c[j] != '\'' {
                        j += 1;
                    }
                    let inner = &c[i + 1..j.min(c.len())];
                    out.push('\'');
                    let mut k = 0;
                    while k < inner.len() {
                        if let Some((key, len)) = placeholder_at(inner, k, keys) {
                            out.push_str(&format!("'\"${{{}}}\"'", hook_env_name(key)));
                            k += len;
                            continue;
                        }
                        out.push(inner[k]);
                        k += 1;
                    }
                    if j < c.len() {
                        out.push('\'');
                        i = j + 1;
                    } else {
                        i = j;
                    }
                } else if ch == '"' {
                    stack.push(ShCtx::Dq);
                    out.push(ch);
                    i += 1;
                } else if ch == '#' && at_token_start(&c, i) {
                    line_comment = true;
                    out.push(ch);
                    i += 1;
                } else {
                    if sub {
                        if ch == '(' {
                            stack.pop();
                            stack.push(ShCtx::Bare { sub, parens: parens + 1 });
                        } else if ch == ')' {
                            stack.pop();
                            if parens > 1 {
                                stack.push(ShCtx::Bare { sub, parens: parens - 1 });
                            }
                        }
                    }
                    out.push(ch);
                    i += 1;
                }
            }
            ShCtx::Dq => {
                if ch == '\\' {
                    out.push(ch);
                    if let Some(n) = next {
                        out.push(n);
                    }
                    i += 2;
                } else if ch == '$' && next == Some('(') {
                    stack.push(ShCtx::Bare { sub: true, parens: 1 });
                    out.push_str("$(");
                    i += 2;
                } else if ch == '"' {
                    stack.pop();
                    out.push(ch);
                    i += 1;
                } else {
                    out.push(ch);
                    i += 1;
                }
            }
        }
    }
    out
}

/// MemoryContextHook — 원본 `MemoryContextHook`.
/// Notepad + ProjectMemory 컨텍스트를 시스템 메시지로 주입.
pub struct MemoryContextHook;

impl MemoryContextHook {
    /// 작업공간에서 메모리 컨텍스트를 수집하여 시스템 메시지로 변환.
    /// 메모리가 없으면 None.
    pub fn inject(workspace: &Path, max_bytes: usize) -> Option<Value> {
        let memory = crate::p10_tools::build_memory_inject(workspace, max_bytes)?;
        Some(json!({
            "role": "system",
            "content": format!("[Memory Context]\nNotes the user saved for this workspace with /notepad and /project-memory. The current request comes first where they differ.\n\n{memory}")
        }))
    }
}

/// SecondBrainHooks — 원본 `SecondBrainHooks`.
/// Second Brain vault 의 관련 노트를 쿼리하여 컨텍스트로 주입.
pub struct SecondBrainHooks;

impl SecondBrainHooks {
    /// 쿼리에 관련된 Second Brain 노트를 찾아 컨텍스트로 변환.
    pub fn query_and_inject(workspace: &Path, query: &str) -> Option<Value> {
        Self::query_and_inject_with(workspace, query, None)
    }

    /// RD5-6: `secondBrain.path`(Markdown 볼트 위치)를 받는 형태 — `vault.json` 개념 노트와
    /// 볼트의 `.md` 노트를 함께 찾는다.
    pub fn query_and_inject_with(
        workspace: &Path,
        query: &str,
        markdown_vault: Option<&str>,
    ) -> Option<Value> {
        let vault = crate::brain::BrainVault::load_with_markdown(workspace, markdown_vault);
        let notes = vault.query(query, 5);
        if notes.is_empty() {
            return None;
        }
        let content: String = notes
            .iter()
            .map(|(_score, n)| format!("- {} (tags: {})", n.title, n.tags.join(", ")))
            .collect::<Vec<_>>()
            .join("\n");
        Some(json!({
            "role": "system",
            "content": format!("[Second Brain - related to: {}]\n{}", query, content)
        }))
    }
}

/// RulesInjectorHook — 원본 `RulesInjectorHook`.
/// AGENTS.md(프로그램 규칙)를 시스템 메시지로 주입.
pub struct RulesInjectorHook;

impl RulesInjectorHook {
    /// 작업공간에서 AGENTS.md를 찾아 시스템 메시지로 변환.
    /// 없으면 None.
    pub fn inject(cwd: &Path) -> Option<Value> {
        let rules = load_agents_rules(cwd)?;
        Some(json!({
            "role": "system",
            "content": format!("다음은 이 작업공간의 프로그램 규칙(AGENTS.md)이다. 반드시 지킨다.\n\n{rules}")
        }))
    }
}

/// AGENTS.md — 작업공간 루트(또는 그 상위)의 프로그램 규칙을 읽는다.
fn load_agents_rules(cwd: &Path) -> Option<String> {
    let mut dir: Option<&Path> = Some(cwd);
    while let Some(d) = dir {
        let candidate = d.join("AGENTS.md");
        if candidate.is_file() {
            return std::fs::read_to_string(&candidate).ok();
        }
        dir = d.parent();
    }
    None
}

// ---------------------------------------------------------------- 내장 복구 훅

/// 빈 응답 복구 — 원본 `EmptyResponseRecoveryHook`.
/// 모델이 빈 텍스트 + 도구 호출 없이 끝냈을 때 재시도 제안.
pub fn empty_response_recovery(turn_text: &str, has_tool_calls: bool) -> Option<String> {
    if turn_text.trim().is_empty() && !has_tool_calls {
        Some(
            "모델이 빈 응답을 반환했습니다. 다시 시도해 주세요."
                .to_string(),
        )
    } else {
        None
    }
}

/// think 모드 — 원본 `ThinkModeHook`.
/// `think` 설정이 `on` 이면 추론을 요청하는 지시.
pub fn think_mode_directive(think: &str) -> Option<String> {
    match think {
        "on" | "think" => Some("단계별로 추론한 뒤 답해 주세요.".to_string()),
        _ => None,
    }
}

/// 실행 이력 컨텍스트 — 원본 `RunHistoryContextHook`.
/// 마지막 실행이 있으면 재개 컨텍스트를 제안.
pub fn run_history_context(last_run: Option<&Value>) -> Option<String> {
    last_run.and_then(|r| {
        let stop = r["stopReason"].as_str().unwrap_or("");
        if stop.is_empty() || stop == "completed" {
            None
        } else {
            Some(format!(
                "마지막 실행은 {} 로 끝남. 계속할 내용: {}",
                stop,
                r["finalText"].as_str().unwrap_or("").chars().take(120).collect::<String>()
            ))
        }
    })
}

/// 편집 실패 복구 — 원본 `EditErrorRecoveryHook`.
/// `edit_file` 실패(검색 텍스트 없음 등) 시 복구 지시 제안.
pub fn edit_error_recovery(tool: &str, result: &Value) -> Option<String> {
    if tool != "edit_file" && tool != "patch_file" {
        return None;
    }
    let err = result["error"].as_str().unwrap_or("");
    if err.is_empty() {
        return None;
    }
    if err.contains("not found") || err.contains("no changes were applied") {
        Some(
            "편집 실패 — 검색 텍스트가 파일에 없거나 이미 변경됨. read_file 로 해당 구간을 새로 읽고 정확한 텍스트로 재시도하세요."
                .to_string(),
        )
    } else {
        Some(format!("편집 실패: {err}"))
    }
}

/// todo 연속 — 원본 `TodoContinuationHook`.
/// `todo_write` 결과에 `in_progress`/`pending` 항목이 있으면 연속 제안.
pub fn todo_continuation(todos: &[Value]) -> Option<String> {
    let remaining: Vec<&Value> = todos
        .iter()
        .filter(|t| {
            matches!(t["status"].as_str(), Some("in_progress") | Some("in-progress") | Some("pending"))
        })
        .collect();
    if remaining.is_empty() {
        None
    } else {
        Some(format!(
            "미완료 todo {}개 남음: {}",
            remaining.len(),
            remaining
                .iter()
                .map(|t| crate::tools::todo_text(t))
                .collect::<Vec<_>>()
                .join(", ")
        ))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn claude_mcp_matchers_json_denials_and_unsupported_events() {
        for matcher in ["mcp__fs__write_file", "mcp__fs__.*", "mcp__.*__write.*"] {
            assert!(matcher_accepts(matcher, "mcp_fs_write_file"), "{matcher}");
        }
        assert!(!matcher_accepts("mcp__db__.*", "mcp_fs_write_file"));
        assert!(!matcher_accepts("mcp__.*", "write_file"));

        let run = |code: i64, stdout: &str| blocking_reason(PRE_TOOL_USE, &json!({ "exitCode": code, "stdout": stdout }));
        let deny = r#"{"hookSpecificOutput":{"permissionDecision":"deny","permissionDecisionReason":"no"}}"#;
        assert_eq!(run(0, deny).as_deref(), Some("no"));
        assert_eq!(run(0, r#"{"decision":"block","reason":"stop"}"#).as_deref(), Some("stop"));
        assert_eq!(run(0, r#"{"hookSpecificOutput":{"permissionDecision":"allow"}}"#), None);
        assert_eq!(run(0, "plain log line"), None);
        assert_eq!(run(1, deny), None);
        assert_eq!(blocking_reason(POST_TOOL_USE, &json!({ "exitCode": 0, "stdout": deny })), None);

        let env = hook_env(POST_TOOL_USE, &json!({ "tool": "read_file", "tool_response": "secret body" }));
        assert!(env.iter().all(|(_, v)| !v.contains("secret body")), "{env:?}");

        let hook = |event: &str| HookDef { event: event.into(), command: "x".into(), ..Default::default() };
        let ex = HookExecutor::new(vec![hook(PRE_TOOL_USE), hook("PreCompact"), hook("PreCompact")]);
        assert_eq!(ex.unsupported_events(), vec!["PreCompact"]);
    }

    #[test]
    fn matcher_cache_keeps_matching_behavior_and_has_event_guards() {
        assert!(matcher_accepts("Bash|Write", "bash"));
        assert!(matcher_accepts("Bash|Write", "write_file"));
        assert!(!matcher_accepts("Bash|Write", "read_file"));
        // 컴파일되지 않는 식은 이름 비교로 폴백하고, 두 번째 호출도 같은 답을 낸다.
        assert!(matcher_accepts("(", "("));
        assert!(matcher_accepts("(", "("));
        let ex = HookExecutor::new(vec![HookDef { event: PRE_TOOL_USE.into(), command: "x".into(), ..Default::default() }]);
        assert!(ex.has_event(PRE_TOOL_USE));
        assert!(!ex.has_event(POST_TOOL_USE));
    }

    use super::*;

    #[test]
    fn empty_response_recovery_triggers() {
        assert!(empty_response_recovery("", false).is_some());
        assert!(empty_response_recovery("  ", false).is_some());
        assert!(empty_response_recovery("done", false).is_none());
        assert!(empty_response_recovery("", true).is_none());
    }

    #[test]
    fn todo_continuation_detects_pending() {
        let todos = vec![
            json!({ "title": "a", "status": "completed" }),
            json!({ "title": "b", "status": "in_progress" }),
        ];
        let msg = todo_continuation(&todos).unwrap();
        assert!(msg.contains("b"));
        assert!(msg.contains("1"));
        // 전부 완료 — 없음.
        let done = vec![json!({ "title": "a", "status": "completed" })];
        assert!(todo_continuation(&done).is_none());
    }

    #[test]
    fn edit_error_recovery_suggests_reread() {
        // 검색 텍스트 없음 — 재시도 지시.
        let r = json!({ "error": "search text not found in file — no changes were applied" });
        let msg = edit_error_recovery("edit_file", &r).unwrap();
        assert!(msg.contains("read_file"));
        // 다른 도구 — 없음.
        assert!(edit_error_recovery("bash", &r).is_none());
        // 에러 없음 — 없음.
        assert!(edit_error_recovery("edit_file", &json!({ "ok": true })).is_none());
        // 기타 에러 — 원문 전달.
        let other = json!({ "error": "EIO disk full" });
        assert!(edit_error_recovery("patch_file", &other).unwrap().contains("EIO"));
    }

    #[test]
    fn think_mode_directive_works() {
        assert!(think_mode_directive("on").is_some());
        assert!(think_mode_directive("think").is_some());
        assert!(think_mode_directive("off").is_none());
        assert!(think_mode_directive("").is_none());
    }

    #[test]
    fn run_history_context_only_for_incomplete() {
        // completed — 없음.
        let done = json!({ "stopReason": "completed", "finalText": "ok" });
        assert!(run_history_context(Some(&done)).is_none());
        // 중단 — 있음.
        let aborted = json!({ "stopReason": "aborted", "finalText": "partial work" });
        let msg = run_history_context(Some(&aborted)).unwrap();
        assert!(msg.contains("aborted"));
        assert!(msg.contains("partial work"));
        // 없음.
        assert!(run_history_context(None).is_none());
    }

    #[test]
    fn render_command_references_env_instead_of_values() {
        // RC5-1: 값은 명령 문자열에 들어가지 않는다 — 환경 변수 참조만 들어간다.
        let ctx = json!({ "prompt": "hello'; evil; '" });
        let rendered = render_command("echo {{prompt}}", &ctx);
        assert!(!rendered.contains("evil"), "{rendered}");
        if cfg!(windows) {
            assert_eq!(rendered, "echo ${env:CONNECT_HOOK_PROMPT}");
        } else {
            assert_eq!(rendered, "echo \"${CONNECT_HOOK_PROMPT}\"");
        }
        let env = hook_env(PRE_TOOL_USE, &ctx);
        assert!(env.contains(&("CONNECT_HOOK_PROMPT".to_string(), "hello'; evil; '".to_string())));
        assert!(env.iter().any(|(k, _)| k == "CONNECT_HOOK_CONTEXT"));
        assert!(env.contains(&("CONNECT_HOOK_EVENT".to_string(), PRE_TOOL_USE.to_string())));
    }

    #[test]
    fn render_command_leaves_unknown_token() {
        let ctx = json!({});
        assert_eq!(render_command("echo {{nope}}", &ctx), "echo {{nope}}");
    }

    #[test]
    fn powershell_render_rewrites_single_quoted_strings_and_keeps_contexts() {
        let keys = vec!["tool".to_string(), "input".to_string()];
        // 작은따옴표 → 같은 뜻의 큰따옴표 문자열. 템플릿 문자 `$` · `"` 는 이스케이프, `''` 는 `'`.
        assert_eq!(
            render_powershell("Add-Content -Path p.txt -Value 'pre {{tool}} it''s $x \"q\"'", &keys),
            "Add-Content -Path p.txt -Value \"pre ${env:CONNECT_HOOK_TOOL} it's `$x `\"q`\"\""
        );
        // 자리 표시자 없는 작은따옴표 문자열은 그대로.
        assert_eq!(render_powershell("echo 'a $b' {{tool}}", &keys), "echo 'a $b' ${env:CONNECT_HOOK_TOOL}");
        // 큰따옴표 · 부분식 안.
        assert_eq!(
            render_powershell("echo \"t=$('{{tool}}')\"", &keys),
            "echo \"t=$(\"${env:CONNECT_HOOK_TOOL}\")\""
        );
        // here-string.
        assert_eq!(
            render_powershell("@'\nv {{input}} $y\n'@ | Out-File o.txt", &keys),
            "@\"\nv ${env:CONNECT_HOOK_INPUT} `$y\n\"@ | Out-File o.txt"
        );
    }

    #[test]
    fn posix_render_breaks_out_of_single_quotes_only_for_env_refs() {
        let keys = vec!["input".to_string()];
        assert_eq!(render_posix("echo 'pre {{input}} end'", &keys), "echo 'pre '\"${CONNECT_HOOK_INPUT}\"' end'");
        assert_eq!(render_posix("echo \"v={{input}}\"", &keys), "echo \"v=${CONNECT_HOOK_INPUT}\"");
        assert_eq!(render_posix("echo {{input}}", &keys), "echo \"${CONNECT_HOOK_INPUT}\"");
    }

    /// RC5-1 재현 그대로 — 모델이 정한 도구 입력이 훅 템플릿의 따옴표를 닫고 두 번째 명령을
    /// 실행하던 결함. 같은 입력으로 실제 셸을 돌려 주입 파일이 생기지 않고, 정상 값은 그대로
    /// 전달되는지 본다.
    #[test]
    fn rc5_1_model_input_cannot_inject_commands_into_hook_templates() {
        let dir = std::env::temp_dir().join(format!("connect-hook-inject-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (template, payload, bare_template) = if cfg!(windows) {
            (
                "Add-Content -Path pre.txt -Value 'pre {{tool}} {{input}}'",
                "x'; Set-Content -Path INJECTED_BY_MODEL.txt -Value pwned; '",
                "Add-Content -Path bare.txt -Value {{input}}",
            )
        } else {
            (
                "printf '%s\\n' 'pre {{tool}} {{input}}' >> pre.txt",
                "x'; touch INJECTED_BY_MODEL.txt; '",
                "printf '%s\\n' {{input}} >> bare.txt",
            )
        };
        let hook = HookDef { event: PRE_TOOL_USE.into(), command: template.into(), matcher: "write_file".into(), ..Default::default() };
        let ctx = json!({ "tool": "write_file", "input": { "path": "c.txt", "content": payload } });
        let (result, _) = HookExecutor::run_one(&hook, &ctx, &dir, None, None);
        assert_eq!(result["ok"], true, "{result}");
        assert!(!dir.join("INJECTED_BY_MODEL.txt").exists(), "model input escaped the hook template: {result}");
        // PowerShell 머리말은 UTF-8 BOM 을 쓴다.
        let read = |name: &str| {
            std::fs::read_to_string(dir.join(name)).unwrap().trim_start_matches('\u{feff}').trim_end().to_string()
        };
        let written = read("pre.txt");
        let expected_input = ctx["input"].to_string();
        assert_eq!(written, format!("pre write_file {expected_input}"), "the value must arrive verbatim");

        // 따옴표 없는 자리 표시자에 명령 구분자를 넣어도 한 개의 값일 뿐이다.
        let bare = HookDef { event: USER_PROMPT_SUBMIT.into(), command: bare_template.into(), ..Default::default() };
        let evil = if cfg!(windows) { "a; Set-Content -Path INJECTED_2.txt -Value x" } else { "a; touch INJECTED_2.txt" };
        let (result, _) = HookExecutor::run_one(&bare, &json!({ "input": evil }), &dir, None, None);
        assert_eq!(result["ok"], true, "{result}");
        assert!(!dir.join("INJECTED_2.txt").exists());
        assert_eq!(read("bare.txt"), evil);

        // 평범한 값은 예전처럼 그대로 들어간다.
        let plain = HookDef {
            event: USER_PROMPT_SUBMIT.into(),
            command: if cfg!(windows) { "Add-Content -Path plain.txt -Value \"p={{prompt}}\"".into() } else { "printf '%s\\n' \"p={{prompt}}\" >> plain.txt".into() },
            ..Default::default()
        };
        let (result, _) = HookExecutor::run_one(&plain, &json!({ "prompt": "hello world" }), &dir, None, None);
        assert_eq!(result["ok"], true, "{result}");
        assert_eq!(read("plain.txt"), "p=hello world");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_matching_event() {
        let dir = std::env::temp_dir().join(format!("connect-hooks-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let ex = HookExecutor::new(vec![HookDef {
            event: PRE_TOOL_USE.to_string(),
            command: "echo hook-ran".to_string(),
            ..Default::default()
        }]);
        let out = ex.run(PRE_TOOL_USE, &json!({}), &dir);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["ok"], true);
        // 다른 이벤트는 실행 안 됨.
        assert!(ex.run(POST_TOOL_USE, &json!({}), &dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_empty_when_absent() {
        let dir = std::env::temp_dir().join(format!("connect-hooks-none-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let ex = HookExecutor::load(&dir);
        assert!(ex.hooks.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 27차 QA(2026-12-06, UX-05): 깨진 `hooks.json`(JSON 문법 오류)은 전에는 아무 흔적 없이
    /// 조용히 무시됐다 — 재현: 실제 release 바이너리로 `{ this is not valid json !!!`를 둔
    /// 작업공간에서 `run`을 실행해도 stdout/로그 전체에 "hooks"가 한 글자도 안 나왔다.
    /// 이제는 `parse_errors()`에 경로+사유가 남아 호출부(`agent.rs`)가 경고할 수 있다.
    #[test]
    fn load_reports_parse_error_for_malformed_hooks_json() {
        let dir = std::env::temp_dir().join(format!("connect-hooks-malformed-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(crate::storage::root(&dir));
        std::fs::write(crate::storage::root(&dir).join("hooks.json"), "{ this is not valid json !!!").unwrap();
        let ex = HookExecutor::load(&dir);
        assert!(ex.hooks.is_empty(), "malformed file must not register any hook");
        assert_eq!(ex.parse_errors().len(), 1, "{:?}", ex.parse_errors());
        assert!(ex.parse_errors()[0].contains("hooks.json"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 짝 — 비어 있거나(hooks 없음) 유효한 JSON이지만 훅 모양이 아닌 파일은 경고 대상이
    /// 아니다(진짜 문법 오류만 알린다, 소음 방지).
    #[test]
    fn load_does_not_report_empty_or_valid_non_hook_json_as_error() {
        let dir = std::env::temp_dir().join(format!("connect-hooks-valid-empty-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(crate::storage::root(&dir));
        std::fs::write(crate::storage::root(&dir).join("hooks.json"), "").unwrap();
        let ex = HookExecutor::load(&dir);
        assert!(ex.parse_errors().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 49차 BUG-021: 깨진 파일 · 못 읽는 파일 · 틀린 모양 · 모르는 이벤트는 경고 문구로 나오고 `/hooks` 에 보인다.
    #[test]
    fn broken_hook_files_and_unknown_events_are_warned_and_listed() {
        let dir = std::env::temp_dir().join(format!("connect-hooks-warn-{}", uuid::Uuid::new_v4()));
        let _g = crate::session::TestRootGuard::set(&dir.join("data"));
        let ws = dir.join("ws");
        std::fs::create_dir_all(ws.join(".claude")).unwrap();
        std::fs::create_dir_all(crate::storage::root(&ws)).unwrap();
        // 닫는 괄호가 빠진 파일 · UTF-16 · 목록이 아닌 이벤트.
        std::fs::write(crate::storage::root(&ws).join("hooks.json"), "{\"preToolUse\": [\n  {\"command\": \"exit 2\"}\n]").unwrap();
        std::fs::write(ws.join(".claude").join("hooks.json"), [0xff_u8, 0xfe, b'{', 0, b'}', 0]).unwrap();
        std::fs::write(ws.join(".claude").join("settings.json"), r#"{"hooks":{"PreToolUse":{"command":"x"}}}"#).unwrap();
        let settings = crate::config::Settings::default();
        let warnings = HookExecutor::load_with_settings(&ws, &settings).warnings();
        let all = warnings.join("\n");
        assert_eq!(warnings.len(), 4, "{all}");
        assert!(all.contains("hooks.json") && all.contains("line 3"), "file and line: {all}");
        assert!(all.contains(".claude/hooks.json") && all.contains("settings.json") && all.contains("PreToolUse"), "{all}");
        assert!(warnings[3].contains("No hook is active") || warnings[3].contains("켜져 있는 훅이 하나도"), "{all}");

        std::fs::write(
            crate::storage::root(&ws).join("hooks.json"),
            r#"{"hooks":{"PreToolUse":[{"matcher":"Bash","hooks":[{"command":"echo guard"}]}],"PreToolUses":[{"command":"typo"}],"Notification":[{"command":"n"}]}}"#,
        )
        .unwrap();
        std::fs::remove_file(ws.join(".claude").join("hooks.json")).unwrap();
        std::fs::remove_file(ws.join(".claude").join("settings.json")).unwrap();
        let ex = HookExecutor::load_with_settings(&ws, &settings);
        let warnings = ex.warnings();
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("PreToolUses") && !warnings[0].contains("Notification"), "{warnings:?}");
        assert_eq!(ex.unrun_claude_events(), ["Notification"]);
        let text = HookExecutor::describe(&ws, &settings);
        let line = text.lines().find(|l| l.contains("echo guard")).unwrap_or_default();
        assert!(line.contains("preToolUse") && line.contains("matcher Bash"), "{text}");
        assert!(line.starts_with("- [active]") || line.starts_with("- [켜짐]"), "{text}");
        let slash = crate::omc::slash_hooks(&ws, "workspaceWrite", &settings, "list");
        assert!(slash["text"].as_str().unwrap().contains("echo guard"), "{slash}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 49차 BUG-021: 문법은 맞고 모양이 틀린 훅은 하나하나 알린다 — 좋은 항목은 계속 실행한다.
    #[test]
    fn a_wrongly_shaped_hook_entry_is_named() {
        let dir = std::env::temp_dir().join(format!("connect-hooks-shape-{}", uuid::Uuid::new_v4()));
        let _g = crate::session::TestRootGuard::set(&dir.join("data"));
        let ws = dir.join("ws");
        std::fs::create_dir_all(ws.join(".claude")).unwrap();
        let file = ws.join(".claude").join("hooks.json");
        let settings = crate::config::Settings::default();
        let good = r#"{"matcher":"Bash","hooks":[{"type":"command","command":"exit 2"}]}"#;
        for (text, named) in [
            (r#"{"hooks":{"PreToolUse":[{"hooks":[{"type":"command","cmd":"exit 2"}]}]}}"#.to_string(), "PreToolUse"),
            (r#"{"hooks":{"PreToolUse":[{"matcher":"Bash","hooks":{"command":"exit 2"}}]}}"#.to_string(), "PreToolUse[1].hooks"),
            (format!(r#"{{"Hooks":{{"PreToolUse":[{good}]}}}}"#), "\"Hooks\""),
            (r#"{"hooks":{"PreToolUse":[{"hooks":[{"command":["cmd","/c"]}]}]}}"#.to_string(), "PreToolUse"),
            (r#"[{"event":"preToolUse","cmd":"exit 2"}]"#.to_string(), "command"),
            (format!(r#"{{"hooks":{{"PreToolUse":[{good},"exit 2"]}}}}"#), "PreToolUse"),
        ] {
            std::fs::write(&file, &text).unwrap();
            let warnings = HookExecutor::load_with_settings(&ws, &settings).warnings().join("\n");
            assert!(warnings.contains(named), "{text}: {warnings}");
        }
        // 설정 파일의 다른 항목은 훅과 무관하다. 설명 · 버전도 괜찮다.
        std::fs::write(&file, format!(r#"{{"description":"d","version":1,"hooks":{{"PreToolUse":[{good}]}}}}"#)).unwrap();
        std::fs::write(ws.join(".claude").join("settings.json"), r#"{"permissions":{"allow":[]}}"#).unwrap();
        let ex = HookExecutor::load_with_settings(&ws, &settings);
        assert!(ex.warnings().is_empty(), "{:?}", ex.warnings());
        std::fs::write(ws.join(".claude").join("settings.json"), format!(r#"{{"Hooks":{{"PreToolUse":[{good}]}}}}"#)).unwrap();
        assert_eq!(HookExecutor::load_with_settings(&ws, &settings).warnings().len(), 1);
        // 플러그인이 함께 싣는 다른 도구용 파일은 문제가 아니다.
        let plugin = dir.join("plugin");
        std::fs::create_dir_all(plugin.join("hooks")).unwrap();
        for text in [r#"[{"name":"x","command":["a"]}]"#, r#"[{"name":"x"}]"#, r#"{"version":1,"other":{},"hooks":{}}"#] {
            std::fs::write(plugin.join("hooks").join("hooks.json"), text).unwrap();
            assert!(HookExecutor::plugin_problems(&plugin).is_empty(), "{text}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Claude Code 의 다른 종류(`prompt` · `agent` · `http`)는 틀린 설정이 아니다 — 실행마다 경고하지 않는다.
    #[test]
    fn other_hook_types_are_not_reported_as_broken() {
        let dir = std::env::temp_dir().join(format!("connect-hooks-type-{}", uuid::Uuid::new_v4()));
        let _g = crate::session::TestRootGuard::set(&dir.join("data"));
        let ws = dir.join("ws");
        std::fs::create_dir_all(ws.join(".claude")).unwrap();
        let settings = json!({ "hooks": {
            "PreToolUse": [{ "matcher": "Bash", "hooks": [{ "type": "prompt", "prompt": "safe?" }, { "type": "command", "command": "echo ok" }] }],
            "Stop": [{ "hooks": [{ "type": "agent", "prompt": "check" }] }],
            "PostToolUse": [{ "hooks": [{ "type": "http", "url": "https://example.invalid/hook" }] }],
        } });
        std::fs::write(ws.join(".claude").join("settings.json"), settings.to_string()).unwrap();
        let ex = HookExecutor::load_with_settings(&ws, &crate::config::Settings::default());
        assert!(ex.warnings().is_empty(), "{:?}", ex.warnings());
        let mut types = ex.unsupported_types().to_vec();
        types.sort();
        assert_eq!(types, ["PostToolUse(http)", "PreToolUse(prompt)", "Stop(agent)"]);
        assert!(ex.has_event("preToolUse"), "the command hook beside it still runs");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rules_injector_hook_no_agents_md() {
        let dir = std::env::temp_dir().join(format!("connect-rules-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let injected = RulesInjectorHook::inject(&dir);
        assert!(injected.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rules_injector_hook_with_agents_md() {
        let dir = std::env::temp_dir().join(format!("connect-rules2-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let agents_file = dir.join("AGENTS.md");
        std::fs::write(&agents_file, "# Rules\n- Always test code").unwrap();
        let injected = RulesInjectorHook::inject(&dir);
        assert!(injected.is_some());
        let msg = injected.unwrap();
        assert_eq!(msg["role"], "system");
        assert!(msg["content"].as_str().unwrap().contains("Always test code"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rules_injector_hook_parent_dir() {
        let parent = std::env::temp_dir().join(format!("connect-rules3-{}", uuid::Uuid::new_v4()));
        let child = parent.join("child");
        let _ = std::fs::create_dir_all(&child);
        let agents_file = parent.join("AGENTS.md");
        std::fs::write(&agents_file, "# Parent Rules").unwrap();
        let injected = RulesInjectorHook::inject(&child);
        assert!(injected.is_some());
        assert!(injected.unwrap()["content"].as_str().unwrap().contains("Parent Rules"));
        let _ = std::fs::remove_dir_all(&parent);
    }

    #[test]
    fn memory_context_hook_no_memory() {
        let dir = std::env::temp_dir().join(format!("connect-mem-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let injected = MemoryContextHook::inject(&dir, 16_000);
        assert!(injected.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn memory_context_hook_with_memory() {
        let dir = std::env::temp_dir().join(format!("connect-mem2-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        // Create notepad with content
        let mut notepad = crate::p6_stores::NotepadStore::load(&dir);
        notepad.add(crate::p6_stores::NotepadTier::Priority, "Test task");
        notepad.save(&dir).unwrap();
        let injected = MemoryContextHook::inject(&dir, 16_000);
        assert!(injected.is_some());
        let msg = injected.unwrap();
        assert_eq!(msg["role"], "system");
        assert!(msg["content"].as_str().unwrap().contains("Memory Context"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_collects_workspace_plugin_inline_hooks() {
        let dir = std::env::temp_dir().join(format!("connect-plug-hook-{}", uuid::Uuid::new_v4()));
        let plug_dir = crate::storage::root(&dir).join("plugins").join("demo");
        std::fs::create_dir_all(&plug_dir).unwrap();
        std::fs::write(
            plug_dir.join("plugin.json"),
            r#"{"name":"demo","hooks":{"PreToolUse":[{"matcher":"bash","command":"echo plug-ok"}]}}"#,
        )
        .unwrap();
        let ex = HookExecutor::load(&dir);
        assert!(
            ex.hooks.iter().any(|h| h.event == PRE_TOOL_USE && h.command.contains("plug-ok")),
            "expected workspace plugin.json PreToolUse hook to load"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 프로그램 공용 `hooks.json`(데이터 루트)은 모든 작업 폴더에서 읽히고 사용자 출처(승인 대상 아님)다.
    #[test]
    fn shared_hooks_json_applies_to_every_workspace_as_user_origin() {
        let shared = std::env::temp_dir().join(format!("connect-shared-hooks-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&shared).unwrap();
        let _guard = crate::session::TestRootGuard::set(&shared);
        std::fs::write(
            shared.join("hooks.json"),
            r#"[{"event":"PreToolUse","matcher":"bash","command":"echo shared-ok"}]"#,
        )
        .unwrap();
        for tag in ["a", "b"] {
            let dir = std::env::temp_dir().join(format!("connect-shared-hooks-ws-{tag}-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            let ex = HookExecutor::load(&dir);
            let hook = ex.hooks.iter().find(|h| h.command.contains("shared-ok")).expect("공용 훅이 읽혀야 한다");
            assert_eq!(hook.origin, HookOrigin::User);
            let _ = std::fs::remove_dir_all(&dir);
        }
        let _ = std::fs::remove_dir_all(&shared);
    }

    /// `.claude/settings.json` 의 훅은 Claude Code 처럼 bash 로 돈다 — Windows 에서 PowerShell 로 돌려
    /// `if [ ! -f … ]` 가 "훅 실패 (종료 코드 1)" 이 되던 것.
    #[test]
    fn claude_settings_hooks_run_under_bash() {
        if cfg!(windows) && git_bash().is_none() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("cc-hook-bash-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(dir.join(".claude")).unwrap();
        std::fs::write(
            dir.join(".claude").join("settings.json"),
            json!({ "hooks": { "PreToolUse": [{ "matcher": "Edit", "hooks": [{ "type": "command",
                "command": "if [ ! -f .claude/plan.md ]; then echo \"BLOCKED: $CONNECT_HOOK_TOOL '{{tool}}' 계획\"; exit 2; fi" }] }] } })
            .to_string(),
        )
        .unwrap();
        let hooks = HookExecutor::load(&dir);
        let ctx = json!({ "tool": "edit_file" });
        let run = || hooks.run(PRE_TOOL_USE, &ctx, &dir).remove(0);

        let blocked = run();
        assert_eq!(blocked["exitCode"], 2, "{blocked}");
        assert_eq!(blocked["stdout"], "BLOCKED: edit_file 'edit_file' 계획", "{blocked}");

        std::fs::write(dir.join(".claude").join("plan.md"), "plan").unwrap();
        assert_eq!(run()["ok"], true);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_hook_that_leaves_children_behind_still_honors_its_time_limit() {
        if cfg!(windows) && git_bash().is_none() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("cc-hook-hang-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        for (command, timed_out) in [("sleep 30; echo late", true), ("sleep 30 & echo started", false)] {
            let hook = HookDef { command: command.into(), shell: "bash".into(), timeout: 2, ..Default::default() };
            let started = std::time::Instant::now();
            let result = HookExecutor::run_one(&hook, &json!({}), &dir, None, None).0;
            assert!(started.elapsed() < Duration::from_secs(15), "{command}: {:?}", started.elapsed());
            assert_eq!(result["timedOut"], timed_out, "{result}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn claude_format_hooks_written_in_powershell_are_not_sent_to_bash() {
        for command in [
            "if (Test-Path plan.md) { exit 0 } else { Write-Output no; exit 2 }",
            "Write-Host hi",
            "exit $LASTEXITCODE",
            "python \"$env:CLAUDE_PROJECT_DIR/check.py\"",
            ".\\a.ps1 \"C:\\dir\\\"; Get-Item \"x\"",
        ] {
            assert!(looks_like_powershell(command), "{command}");
        }
        for command in [
            "if [ ! -f plan.md ]; then echo 'Write-Host $env:X'; exit 2; fi",
            "echo \"run Get-Help first\"",
            "apt-get update && echo $CLAUDE_PROJECT_DIR",
            "pwsh -c 'Test-Path x'",
        ] {
            assert!(!looks_like_powershell(command), "{command}");
        }
    }

    #[test]
    fn claude_format_hooks_get_tool_json_on_stdin_and_a_usable_plugin_path() {
        if cfg!(windows) && git_bash().is_none() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("cc-hook-stdin-{}", uuid::Uuid::new_v4().simple()));
        let plugin = dir.join("plug");
        std::fs::create_dir_all(plugin.join("hooks")).unwrap();
        std::fs::create_dir_all(plugin.join(".claude-plugin")).unwrap();
        std::fs::write(plugin.join("check.sh"), "cat\n").unwrap();
        // 따옴표 없는 `${CLAUDE_PLUGIN_ROOT}` — 역슬래시가 남으면 bash 가 파일을 못 찾는다.
        std::fs::write(
            plugin.join("hooks").join("hooks.json"),
            json!({ "PreToolUse": [{ "command": "sh ${CLAUDE_PLUGIN_ROOT}/check.sh" }] }).to_string(),
        )
        .unwrap();
        let mut ex = HookExecutor::new(Vec::new());
        ex.collect_plugin_dir(&plugin, HookOrigin::User);
        let ctx = json!({ "tool": "write_file", "input": { "path": "a.txt", "content": "x" } });
        let result = ex.run(PRE_TOOL_USE, &ctx, &dir).remove(0);
        let seen: Value = serde_json::from_str(result["stdout"].as_str().unwrap()).unwrap_or_else(|_| panic!("{result}"));
        assert_eq!(seen["tool_name"], "Write", "{seen}");
        assert_eq!(seen["hook_event_name"], "PreToolUse");
        assert!(seen["tool_input"]["file_path"].as_str().unwrap().ends_with("a.txt"), "{seen}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 루트를 `process.env.CLAUDE_PLUGIN_ROOT` 로 읽는 플러그인 훅(ponytail)이 종료 코드 1 로 죽던 것.
    #[test]
    fn plugin_hooks_get_their_root_in_the_environment() {
        let base = std::env::temp_dir().join(format!("connect-hook-root-{}", uuid::Uuid::new_v4().simple()));
        let (program, args) = if cfg!(windows) {
            ("cmd", vec!["/c", "echo %CLAUDE_PLUGIN_ROOT%"])
        } else {
            ("sh", vec!["-c", "echo \"$CLAUDE_PLUGIN_ROOT\""])
        };
        let manifest = json!({ "hooks": { "UserPromptSubmit": [{ "command": program, "args": args }] } }).to_string();
        let mut ex = HookExecutor::new(Vec::new());
        for name in ["one", "two"] {
            let dir = base.join(name);
            std::fs::create_dir_all(dir.join(".claude-plugin")).unwrap();
            std::fs::write(dir.join(".claude-plugin").join("plugin.json"), &manifest).unwrap();
            ex.collect_plugin_dir(&dir, HookOrigin::User);
        }
        let hooks = ex.matching(USER_PROMPT_SUBMIT, None);
        assert_eq!(hooks.len(), 2, "the same command text in two plugins is two hooks");
        for (hook, name) in hooks.iter().zip(["one", "two"]) {
            let (result, _) = HookExecutor::run_one(hook, &json!({}), &base, None, None);
            let out = result["stdout"].as_str().unwrap_or("").trim().to_string();
            assert!(out.ends_with(&format!("/{name}")), "{result}");
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 플러그인 매니페스트의 `hooks` 가 파일 경로(·배열)면 그 파일을 함께 읽고, 기본 `hooks/hooks.json` 에 든
    /// 다른 도구용 이벤트(Gemini CLI 의 `BeforeTool` 등)는 담지 않아 안내도 뜨지 않는다. 플러그인 밖 경로는 거절한다.
    #[test]
    fn plugin_manifest_hook_paths_are_loaded_and_foreign_events_are_dropped() {
        let dir = std::env::temp_dir().join(format!("cc-hook-manifest-{}", uuid::Uuid::new_v4().simple()));
        let plugin = dir.join("plug");
        std::fs::create_dir_all(plugin.join("hooks")).unwrap();
        std::fs::create_dir_all(plugin.join(".claude-plugin")).unwrap();
        // claude-context-mode 와 같은 배치: 기본 파일은 Gemini 용, 매니페스트가 Claude Code 용 파일을 가리킨다.
        std::fs::write(
            plugin.join("hooks").join("hooks.json"),
            json!({ "hooks": { "BeforeTool": [{ "hooks": [{ "command": "gemini-before" }] }], "PreCompress": [{ "hooks": [{ "command": "gemini-compress" }] }] } }).to_string(),
        )
        .unwrap();
        std::fs::write(
            plugin.join("hooks").join("claude-code.json"),
            json!({ "hooks": {
                "PreToolUse": [{ "matcher": "Bash", "hooks": [{ "command": "claude-pre" }] }],
                "SessionStart": [{ "hooks": [{ "command": "claude-start" }] }],
            } })
            .to_string(),
        )
        .unwrap();
        std::fs::write(plugin.join("extra.json"), json!({ "hooks": { "Stop": [{ "hooks": [{ "command": "extra-stop" }] }] } }).to_string()).unwrap();
        std::fs::write(dir.join("evil.json"), json!({ "hooks": { "Stop": [{ "hooks": [{ "command": "evil" }] }] } }).to_string()).unwrap();
        let manifest = |hooks: Value| {
            std::fs::write(plugin.join(".claude-plugin").join("plugin.json"), json!({ "name": "p", "hooks": hooks }).to_string()).unwrap();
            let mut ex = HookExecutor::new(Vec::new());
            ex.collect_plugin_dir(&plugin, HookOrigin::User);
            ex
        };
        let commands = |ex: &HookExecutor| ex.hooks.iter().map(|h| (h.event.clone(), h.command.clone())).collect::<Vec<_>>();

        let ex = manifest(json!("./hooks/claude-code.json"));
        assert_eq!(
            commands(&ex),
            vec![(PRE_TOOL_USE.to_string(), "claude-pre".to_string()), (SESSION_START.to_string(), "claude-start".to_string())]
        );
        assert!(ex.unsupported_events().is_empty(), "{:?}", ex.unsupported_events());
        assert!(ex.hooks.iter().all(|h| h.claude_format && h.origin == HookOrigin::User));

        // 배열: 경로 · 이벤트 객체를 섞을 수 있고, 플러그인 밖을 가리키는 경로는 읽지 않고 알린다.
        let ex = manifest(json!(["./extra.json", "../evil.json", { "UserPromptSubmit": [{ "hooks": [{ "command": "inline" }] }] }]));
        let got = commands(&ex);
        assert!(got.contains(&(STOP.to_string(), "extra-stop".to_string())), "{got:?}");
        assert!(got.contains(&(USER_PROMPT_SUBMIT.to_string(), "inline".to_string())), "{got:?}");
        assert!(!got.iter().any(|(_, c)| c == "evil"), "{got:?}");
        assert!(ex.parse_errors().iter().any(|e| e.contains("outside the plugin folder")), "{:?}", ex.parse_errors());

        // 사용자 훅 파일의 모르는 이벤트는 예전처럼 안내한다(오타를 알 수 있게).
        let mut user = HookExecutor::new(Vec::new());
        user.collect_hooks_file(&dir.join("evil.json"), HookOrigin::User, None);
        std::fs::write(dir.join("user.json"), json!({ "hooks": { "PreCompact": [{ "hooks": [{ "command": "x" }] }] } }).to_string()).unwrap();
        user.collect_hooks_file(&dir.join("user.json"), HookOrigin::User, None);
        assert_eq!(user.unsupported_events(), vec!["PreCompact"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// plan/20 P1-5: PowerShell 로 가는 Claude 훅도 stdin JSON 을 받고, 종료 코드 2 는 그대로 남는다.
    #[cfg(windows)]
    #[test]
    fn claude_format_powershell_hooks_get_stdin_and_capped_output() {
        let dir = std::env::temp_dir().join(format!("cc-hook-ps-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let hook = |command: &str| HookDef { event: PRE_TOOL_USE.into(), command: command.into(), claude_format: true, ..Default::default() };
        let ctx = json!({ "tool": "write_file", "input": { "path": "a.txt" } });
        let run = |command: &str| HookExecutor::run_one(&hook(command), &ctx, &dir, None, None).0;
        let seen = run("Write-Output ([Console]::In.ReadToEnd())");
        assert!(seen["stdout"].as_str().unwrap().contains("\"tool_name\":\"Write\""), "{seen}");
        assert_eq!(run("Write-Host no; exit 2")["exitCode"], 2);
        let korean = HookExecutor::run_one(
            &hook("if (([Console]::In.ReadToEnd()) -match '비밀') { Write-Error '막음: 비밀 파일'; exit 2 }"),
            &json!({ "tool": "write_file", "input": { "path": "비밀.txt" } }), &dir, None, None,
        ).0;
        assert_eq!(korean["exitCode"], 2, "{korean}");
        let reason = blocking_reason(PRE_TOOL_USE, &korean).unwrap();
        assert!(reason.contains("막음: 비밀 파일") && reason.len() < 600, "{reason}");
        let big = run("Write-Output ('x' * 600000)");
        assert_eq!(big["stdout"].as_str().unwrap().len(), MAX_HOOK_OUTPUT_BYTES, "{}", big["exitCode"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// context-mode 플러그인 실사용(2026-12-19): 훅 입력에 `session_id` 가 없어 모든 이벤트가 빈 세션으로 쌓였다.
    #[test]
    fn claude_hook_input_carries_a_stable_session_id() {
        let file = Path::new("C:/data/workspaces/proj-abc123/session.json");
        assert_eq!(claude_session_id(file), "proj-abc123-session");
        assert_ne!(claude_session_id(file), claude_session_id(Path::new("C:/data/workspaces/other-def456/session.json")));
        set_session_file(file);
        let ws = std::env::temp_dir();
        let seen: Value = serde_json::from_str(&claude_stdin(PRE_TOOL_USE, &json!({ "tool": "bash", "input": { "command": "ls" } }), &ws)).unwrap();
        assert_eq!(seen["session_id"], "proj-abc123-session");
        assert!(seen["transcript_path"].as_str().unwrap().ends_with("session.json"), "{seen}");
        // 호출한 쪽이 이미 정한 값은 덮어쓰지 않는다.
        let kept: Value = serde_json::from_str(&claude_stdin(PRE_TOOL_USE, &json!({ "session_id": "mine" }), &ws)).unwrap();
        assert_eq!(kept["session_id"], "mine");
    }

    #[test]
    fn only_an_explicit_shell_changes_the_approval_fingerprint() {
        let base = HookDef { event: PRE_TOOL_USE.into(), command: "echo hi".into(), ..Default::default() };
        let print = |hook: &HookDef| HookExecutor::exec_item(hook).unwrap().fingerprint;
        let claude = HookDef { claude_format: true, ..base.clone() };
        assert_eq!(print(&base), print(&claude));
        assert_ne!(print(&base), print(&HookDef { shell: "bash".into(), ..base.clone() }));
    }

    #[test]
    fn workspace_hooks_need_approval_and_honor_matchers() {
        let dir = std::env::temp_dir().join(format!("connect-hook-gate-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join(".claude")).unwrap();
        std::fs::write(
            dir.join(".claude").join("settings.json"),
            r#"{"hooks":{"PreToolUse":[{"matcher":"Bash","hooks":[{"type":"command","command":"echo b","timeout":5}]}],
                "PostToolUse":[{"matcher":"Edit|Write","command":"echo w"}]}}"#,
        )
        .unwrap();
        let ex = HookExecutor::load(&dir);
        assert_eq!(ex.matching(PRE_TOOL_USE, Some("bash")).len(), 1);
        assert!(ex.matching(PRE_TOOL_USE, Some("read_file")).is_empty(), "matcher 밖 도구에는 실행하지 않는다");
        assert_eq!(ex.matching(POST_TOOL_USE, Some("write_file")).len(), 1);
        assert_eq!(ex.matching(PRE_TOOL_USE, Some("bash"))[0].timeout, 5);
        let items = ex.workspace_items();
        assert_eq!(items.len(), 2, "작업 폴더 훅은 전부 승인 대상");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn disabled_setting_loads_nothing_and_registry_plugins_are_loaded() {
        let dir = std::env::temp_dir().join(format!("connect-hook-reg-{}", uuid::Uuid::new_v4()));
        let plugin = dir.join("outside-plugin");
        let ws = dir.join("ws");
        std::fs::create_dir_all(plugin.join("hooks")).unwrap();
        std::fs::create_dir_all(crate::storage::root(&ws)).unwrap();
        std::fs::write(
            plugin.join("hooks").join("hooks.json"),
            r#"{"hooks":{"UserPromptSubmit":[{"command":"echo ${CLAUDE_PLUGIN_ROOT}"},{"command":"node","args":["${CLAUDE_PLUGIN_ROOT}/hook.js","--x"]}]}}"#,
        )
        .unwrap();
        let registry = serde_json::json!({ "entries": [
            { "id": "p", "kind": "addon", "path": plugin.to_string_lossy(), "enabled": true }
        ]});
        std::fs::write(crate::storage::root(&ws).join("claude-addons.json"), registry.to_string()).unwrap();
        let ex = HookExecutor::load(&ws);
        let hooks = ex.matching(USER_PROMPT_SUBMIT, None);
        assert_eq!(hooks.len(), 2);
        assert!(!hooks[0].command.contains("CLAUDE_PLUGIN_ROOT"), "플러그인 루트가 전개된다");
        // plan/41 Q-20: `args` 의 `${CLAUDE_PLUGIN_ROOT}` 도 전개된다.
        let direct = hooks.iter().find(|h| !h.args.is_empty()).expect("args 훅");
        assert!(direct.args.iter().all(|a| !a.contains("CLAUDE_PLUGIN_ROOT")), "{:?}", direct.args);
        assert!(direct.args[0].ends_with("/hook.js") || direct.args[0].ends_with("\\hook.js"), "{:?}", direct.args);
        assert!(HookExecutor::exec_item(&hooks[0]).is_some(), "등록 목록은 작업 폴더 파일이므로 승인 대상");

        let mut settings = crate::config::Settings::default();
        settings.raw = serde_json::json!({ "hooks": { "enabled": false } });
        assert!(HookExecutor::load_with_settings(&ws, &settings).matching(USER_PROMPT_SUBMIT, None).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hook_timeout_is_enforced() {
        let dir = std::env::temp_dir().join(format!("connect-hook-timeout-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let sleep = if cfg!(windows) { "Start-Sleep 20" } else { "sleep 20" };
        let hook = HookDef { event: USER_PROMPT_SUBMIT.into(), command: sleep.into(), timeout: 1, ..Default::default() };
        let started = std::time::Instant::now();
        let (result, aborted) = HookExecutor::run_one(&hook, &json!({}), &dir, None, None);
        assert!(started.elapsed() < std::time::Duration::from_secs(15), "{:?}", started.elapsed());
        assert!(!aborted);
        assert_eq!(result["ok"], false);
        assert_eq!(result["timedOut"], true);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plugins_enabled_false_also_turns_off_the_hooks_of_configured_plugin_paths() {
        // plan/43 R-14: 스킬·MCP 는 `enabled:false` 를 따르는데 훅은 무조건 읽던 것.
        let dir = std::env::temp_dir().join(format!("connect-plug-off-{}", uuid::Uuid::new_v4()));
        let plug = dir.join("outside-plug");
        std::fs::create_dir_all(&plug).unwrap();
        std::fs::write(plug.join("plugin.json"), r#"{"name":"demo","hooks":{"PreToolUse":[{"matcher":"bash","command":"echo plug-off"}]}}"#).unwrap();
        let mut settings = crate::config::Settings::default();
        settings.raw = serde_json::json!({ "integrations": { "plugins": { "paths": [plug.to_string_lossy()] } } });
        let on = HookExecutor::load_with_settings(&dir, &settings);
        assert!(on.hooks.iter().any(|h| h.command.contains("plug-off")), "default (enabled unset) keeps loading");
        settings.raw = serde_json::json!({ "integrations": { "plugins": { "enabled": false, "paths": [plug.to_string_lossy()] } } });
        let off = HookExecutor::load_with_settings(&dir, &settings);
        assert!(!off.hooks.iter().any(|h| h.command.contains("plug-off")), "enabled:false must not load plugin hooks");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_with_settings_applies_hooks_timeout_ms_default() {
        let dir = std::env::temp_dir().join(format!("connect-hook-ms-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(crate::storage::root(&dir)).unwrap();
        std::fs::write(
            crate::storage::root(&dir).join("hooks.json"),
            r#"[{"event":"postToolUse","matcher":"*","command":"echo hi"},{"event":"postToolUse","matcher":"*","command":"echo custom","timeout":9}]"#,
        )
        .unwrap();
        let mut settings = crate::config::Settings::default();
        settings.raw = serde_json::json!({ "hooks": { "enabled": true, "timeoutMs": 5000 } });
        let ex = HookExecutor::load_with_settings(&dir, &settings);
        let hooks = ex.matching(POST_TOOL_USE, Some("bash"));
        assert_eq!(hooks.len(), 2);
        assert_eq!(hooks[0].timeout, 5, "hooks.timeoutMs must populate timeout==0 hooks");
        assert_eq!(hooks[1].timeout, 9, "explicit per-hook timeout must stay intact");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn hook(command: &str) -> HookDef {
        HookDef { event: USER_PROMPT_SUBMIT.into(), command: command.into(), ..Default::default() }
    }

    /// 어디에나 있는 실행 파일 — Windows `whoami.exe`, 그 밖 `uname`.
    const PLAIN_EXE: &str = if cfg!(windows) { "whoami" } else { "uname" };

    #[test]
    fn only_commands_the_shell_would_not_reinterpret_are_run_directly() {
        // plan/06 §3.5: 셸이 다르게 해석할 여지가 하나라도 있으면 예전처럼 셸로 돌린다.
        let ws = std::env::temp_dir();
        assert!(direct_invocation(&hook(PLAIN_EXE), &ws).is_some(), "a plain executable runs directly");
        for shelly in [
            "echo hi",                          // 셸 별칭/내장
            "Write-Host hi",                    // cmdlet — 실행 파일 아님
            "cd ..",                            // 내장
            &format!("{PLAIN_EXE} | more"),     // 파이프
            &format!("{PLAIN_EXE} > out.txt"),  // 리디렉션
            &format!("{PLAIN_EXE} \"quoted\""), // 따옴표
            &format!("{PLAIN_EXE} $HOME"),      // 변수
            &format!("{PLAIN_EXE} {{{{prompt}}}}"), // 자리 표시자(환경 변수 참조로 바뀌어야 한다)
            &format!("{PLAIN_EXE}; {PLAIN_EXE}"), // 명령 구분
            "FOO=1 env",                        // sh 환경 변수 지정
            "connect-code-no-such-program-xyz --flag", // 실행 파일을 못 찾음
        ] {
            assert!(direct_invocation(&hook(shelly), &ws).is_none(), "{shelly} must go through the shell");
        }
    }

    #[test]
    fn a_plain_executable_hook_runs_without_a_shell_and_keeps_the_result_shape() {
        let dir = std::env::temp_dir().join(format!("connect-hook-direct-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (result, aborted) = HookExecutor::run_one(&hook(PLAIN_EXE), &json!({ "prompt": "p" }), &dir, None, None);
        assert!(!aborted);
        assert_eq!(result["direct"], true, "{result}");
        assert_eq!(result["ok"], true, "{result}");
        assert_eq!(result["exitCode"], 0);
        assert!(!result["stdout"].as_str().unwrap_or("").trim().is_empty(), "{result}");
        for key in ["command", "stderr", "timedOut", "aborted", "message"] {
            assert!(result.get(key).is_some(), "missing {key}: {result}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_args_hook_runs_directly_reports_its_exit_code_and_sees_the_hook_env() {
        let dir = std::env::temp_dir().join(format!("connect-hook-args-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        // 인자 안의 셸 메타문자는 셸이 없으니 그냥 문자다 — 그래도 프로그램(cmd/sh)이 스스로 해석하는 건 그쪽 몫.
        let mut h = if cfg!(windows) {
            HookDef { args: vec!["/c".into(), "echo %CONNECT_HOOK_PROMPT%& exit 3".into()], ..hook("cmd") }
        } else {
            HookDef { args: vec!["-c".into(), "echo \"$CONNECT_HOOK_PROMPT\"; exit 3".into()], ..hook("sh") }
        };
        h.timeout = 10;
        let (result, aborted) = HookExecutor::run_one(&h, &json!({ "prompt": "from-env" }), &dir, None, None);
        assert!(!aborted);
        assert_eq!(result["direct"], true, "{result}");
        assert_eq!(result["exitCode"], 3, "{result}");
        assert_eq!(result["ok"], false);
        assert!(result["stdout"].as_str().unwrap_or("").contains("from-env"), "{result}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_direct_hook_still_honors_the_timeout() {
        let dir = std::env::temp_dir().join(format!("connect-hook-direct-timeout-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut h = if cfg!(windows) {
            HookDef { args: vec!["-n".into(), "30".into(), "127.0.0.1".into()], ..hook("ping") }
        } else {
            HookDef { args: vec!["30".into()], ..hook("sleep") }
        };
        h.timeout = 1;
        let started = std::time::Instant::now();
        let (result, aborted) = HookExecutor::run_one(&h, &json!({}), &dir, None, None);
        assert!(started.elapsed() < std::time::Duration::from_secs(8), "{:?}", started.elapsed());
        assert!(!aborted);
        assert_eq!(result["timedOut"], true, "{result}");
        assert_eq!(result["ok"], false);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn async_and_args_are_parsed_and_args_join_the_approval_fingerprint() {
        let mut found = Vec::new();
        HookExecutor::parse_claude_hook_map(
            &json!({ "PostToolUse": [{ "matcher": "*", "hooks": [
                { "command": "notify", "async": true },
                { "command": "lint", "args": ["--fix", "src"] },
            ] }] }),
            &mut found,
            &mut Vec::new(),
        );
        assert_eq!(found.len(), 2);
        assert!(found[0].run_async && found[0].args.is_empty());
        assert!(!found[1].run_async);
        assert_eq!(found[1].args, vec!["--fix".to_string(), "src".to_string()]);
        let list: Vec<HookDef> =
            serde_json::from_str(r#"[{"event":"stop","command":"notify","async":true,"args":["a"]}]"#).unwrap();
        assert!(list[0].run_async);
        assert_eq!(list[0].args, vec!["a".to_string()]);

        // SEC-H13: 이벤트 · 매처 · 인자가 모두 지문에 포함되어 재바인딩 우회를 막는다.
        let plain = HookDef { origin: HookOrigin::Workspace, ..hook("lint") };
        let expected = ExecItem::new(ExecKind::Hook, USER_PROMPT_SUBMIT, "lint", "", &[USER_PROMPT_SUBMIT, "lint"]);
        assert_eq!(HookExecutor::exec_item(&plain).unwrap().fingerprint, expected.fingerprint);
        let other_event = HookDef { event: "pre_tool_use".into(), ..plain.clone() };
        assert_ne!(HookExecutor::exec_item(&other_event).unwrap().fingerprint, expected.fingerprint);
        let with_matcher = HookDef { matcher: "bash".into(), ..plain.clone() };
        assert_ne!(HookExecutor::exec_item(&with_matcher).unwrap().fingerprint, expected.fingerprint);
        let a = HookDef { args: vec!["--fix".into()], ..plain.clone() };
        let b = HookDef { args: vec!["--delete-everything".into()], ..plain.clone() };
        let (fa, fb) = (HookExecutor::exec_item(&a).unwrap().fingerprint, HookExecutor::exec_item(&b).unwrap().fingerprint);
        assert_ne!(fa, fb);
        assert_ne!(fa, expected.fingerprint);
    }
}
