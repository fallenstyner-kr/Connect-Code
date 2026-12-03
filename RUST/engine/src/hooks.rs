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

/// 훅 하나의 기본 제한 시간과, 훅 정의로 늘릴 수 있는 상한(초).
const DEFAULT_TIMEOUT_SECS: u64 = 30;
const MAX_TIMEOUT_SECS: u64 = 600;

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
    let names = [tool, claude_tool_alias(tool)];
    match regex::RegexBuilder::new(&format!("^(?:{matcher})$"))
        .case_insensitive(true)
        .build()
    {
        Ok(re) => names.iter().any(|n| !n.is_empty() && re.is_match(n)),
        Err(_) => names.iter().any(|n| n.eq_ignore_ascii_case(matcher)),
    }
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
}

impl HookExecutor {
    /// 작업 폴더가 가져온 훅을 읽는다 — 훅 파일, `.connect-code/plugins/*`, 그리고 작업
    /// 폴더의 등록 목록(`/plugin install`)에 있는 플러그인 (`BUG-014`). 전부 승인 대상이다.
    pub fn load(workspace: &Path) -> Self {
        let mut ex = HookExecutor { hooks: Vec::new() };
        let ws = HookOrigin::Workspace;
        ex.collect_hooks_file(&workspace.join(".connect-code").join("hooks.json"), ws, None);
        ex.collect_hooks_file(&workspace.join(".claude").join("hooks.json"), ws, None);
        ex.collect_settings_hooks(&workspace.join(".claude").join("settings.json"), ws, None);
        ex.collect_settings_hooks(&workspace.join(".claude").join("settings.local.json"), ws, None);
        if let Ok(entries) = std::fs::read_dir(workspace.join(".connect-code").join("plugins")) {
            let mut dirs: Vec<PathBuf> =
                entries.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
            dirs.sort();
            for dir in dirs {
                ex.collect_plugin_dir(&dir, ws);
            }
        }
        let registry = crate::claude_compat::load_registry(workspace);
        for entry in registry.entries.iter().filter(|e| e.enabled && e.kind == "addon") {
            ex.collect_plugin_dir(&crate::tools::resolve(workspace, &entry.path), ws);
        }
        ex
    }

    /// 작업 폴더 훅 + 설정(`integrations.plugins.paths`)의 플러그인 훅 (`BUG-018`).
    /// `hooks.enabled=false` 이면 아무것도 읽지 않는다.
    pub fn load_with_settings(workspace: &Path, settings: &crate::config::Settings) -> Self {
        if !settings.raw_bool("hooks.enabled", true) {
            return HookExecutor { hooks: Vec::new() };
        }
        let mut ex = Self::load(workspace);
        if let Some(paths) = settings
            .raw
            .pointer("/integrations/plugins/paths")
            .and_then(|v| v.as_array())
        {
            for p in paths.iter().filter_map(|v| v.as_str()) {
                let base = crate::tools::resolve(workspace, p);
                // 설정이 가리켜도 작업 폴더 안의 내용은 저장소가 바꿀 수 있으므로 승인 대상이다.
                let origin = if crate::exec_trust::is_inside(workspace, &base) {
                    HookOrigin::Workspace
                } else {
                    HookOrigin::User
                };
                ex.collect_plugin_dir(&base, origin);
            }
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

    fn collect_hooks_file(&mut self, path: &Path, origin: HookOrigin, plugin_root: Option<&Path>) {
        let Ok(raw) = std::fs::read_to_string(path) else {
            return;
        };
        let raw = raw.trim_start_matches('\u{feff}');
        let mut found = Vec::new();
        if let Ok(list) = serde_json::from_str::<Vec<HookDef>>(raw) {
            found = list;
        } else if let Ok(v) = serde_json::from_str::<Value>(raw) {
            Self::parse_claude_hook_map(&v, &mut found);
        }
        self.adopt(found, path, origin, plugin_root);
    }

    fn collect_settings_hooks(&mut self, path: &Path, origin: HookOrigin, plugin_root: Option<&Path>) {
        let Ok(raw) = std::fs::read_to_string(path) else {
            return;
        };
        let mut found = Vec::new();
        if let Ok(v) = serde_json::from_str::<Value>(raw.trim_start_matches('\u{feff}')) {
            if let Some(h) = v.get("hooks") {
                Self::parse_claude_hook_map(h, &mut found);
            }
        }
        self.adopt(found, path, origin, plugin_root);
    }

    /// 출처를 붙여 담는다. 같은 (이벤트 · matcher · 명령)은 한 번만 실행한다.
    fn adopt(&mut self, found: Vec<HookDef>, path: &Path, origin: HookOrigin, plugin_root: Option<&Path>) {
        for mut hook in found {
            if hook.command.trim().is_empty() {
                continue;
            }
            if let Some(root) = plugin_root {
                hook.command = hook
                    .command
                    .replace("${CLAUDE_PLUGIN_ROOT}", &root.to_string_lossy());
            }
            hook.event = canonical_event(&hook.event).to_string();
            hook.origin = origin;
            hook.source = path.to_string_lossy().replace('\\', "/");
            let known = self.hooks.iter().any(|h| {
                h.event == hook.event && h.matcher == hook.matcher && h.command == hook.command
            });
            if !known {
                self.hooks.push(hook);
            }
        }
    }

    fn parse_claude_hook_map(v: &Value, out: &mut Vec<HookDef>) {
        let target = v.get("hooks").unwrap_or(v);
        let Some(obj) = target.as_object() else {
            return;
        };
        for (event, val) in obj {
            let Some(items) = val.as_array() else {
                continue;
            };
            for item in items {
                let matcher = item["matcher"].as_str().unwrap_or("").to_string();
                let nested = item["hooks"].as_array().cloned().unwrap_or_default();
                for h in std::iter::once(item.clone()).chain(nested) {
                    if let Some(command) = h["command"].as_str() {
                        out.push(HookDef {
                            event: event.clone(),
                            command: command.to_string(),
                            matcher: matcher.clone(),
                            timeout: h["timeout"].as_u64().unwrap_or(0),
                            ..Default::default()
                        });
                    }
                }
            }
        }
    }

    pub fn new(hooks: Vec<HookDef>) -> Self {
        HookExecutor { hooks }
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
        Some(ExecItem::new(
            ExecKind::Hook,
            &hook.event,
            &hook.command,
            &hook.source,
            &[&hook.command],
        ))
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
        let rendered = render_command(&hook.command, ctx);
        let env = hook_env(&hook.event, ctx);
        let secs = match hook.timeout {
            0 => DEFAULT_TIMEOUT_SECS,
            n => n.min(MAX_TIMEOUT_SECS),
        };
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

    /// 이벤트에 맞는 훅을 전부 실행해 출력을 모은다 (승인·중지 없이 — 시험용).
    #[cfg(test)]
    fn run(&self, event: &str, ctx: &Value, workspace: &Path) -> Vec<Value> {
        self.matching(event, None)
            .iter()
            .map(|h| Self::run_one(h, ctx, workspace, None, None).0)
            .collect()
    }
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

/// 훅 프로세스에 줄 환경 변수 — 컨텍스트 값은 이 길로만 전달된다.
fn hook_env(event: &str, ctx: &Value) -> Vec<(String, String)> {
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
    pub fn inject(workspace: &Path) -> Option<Value> {
        let memory = crate::p10_tools::build_memory_inject(workspace)?;
        Some(json!({
            "role": "system",
            "content": format!("[Memory Context]\n{}", memory)
        }))
    }
}

/// ToolOutputTruncatorHook — 원본 `ToolOutputTruncatorHook`.
/// 큰 도구 출력을 envelope(요약 + 원본 보관)으로 줄인다.
pub struct ToolOutputTruncatorHook {
    gate: crate::gate::ToolOutputGate,
}

impl ToolOutputTruncatorHook {
    pub fn new(threshold_chars: usize) -> Self {
        ToolOutputTruncatorHook {
            gate: crate::gate::ToolOutputGate::new(threshold_chars),
        }
    }

    /// 도구 출력에 truncation 게이트를 적용.
    pub fn truncate(&mut self, tool_name: &str, output: &str) -> crate::gate::GatedOutput {
        self.gate.process(tool_name, output)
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
            matches!(t["status"].as_str(), Some("in_progress") | Some("pending"))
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
                .map(|t| t["title"].as_str().unwrap_or("?"))
                .collect::<Vec<_>>()
                .join(", ")
        ))
    }
}

#[cfg(test)]
mod tests {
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
        let injected = MemoryContextHook::inject(&dir);
        assert!(injected.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tool_output_truncator_small() {
        let mut hook = ToolOutputTruncatorHook::new(100);
        let out = hook.truncate("bash", "short output");
        assert!(!out.gate_processed);
        assert_eq!(out.envelope.as_str(), Some("short output"));
    }

    #[test]
    fn tool_output_truncator_large() {
        let mut hook = ToolOutputTruncatorHook::new(100);
        let big = "x".repeat(500);
        let out = hook.truncate("bash", &big);
        assert!(out.gate_processed);
        assert!(out.artifact_id.is_some());
        assert_eq!(out.envelope["truncated"], true);
        assert_eq!(out.envelope["totalChars"], 500);
    }

    #[test]
    fn memory_context_hook_with_memory() {
        let dir = std::env::temp_dir().join(format!("connect-mem2-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        // Create notepad with content
        let mut notepad = crate::p6_stores::NotepadStore::load(&dir);
        notepad.add(crate::p6_stores::NotepadTier::Priority, "Test task");
        notepad.save(&dir).unwrap();
        let injected = MemoryContextHook::inject(&dir);
        assert!(injected.is_some());
        let msg = injected.unwrap();
        assert_eq!(msg["role"], "system");
        assert!(msg["content"].as_str().unwrap().contains("Memory Context"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_collects_workspace_plugin_inline_hooks() {
        let dir = std::env::temp_dir().join(format!("connect-plug-hook-{}", uuid::Uuid::new_v4()));
        let plug_dir = dir.join(".connect-code").join("plugins").join("demo");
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
        std::fs::create_dir_all(ws.join(".connect-code")).unwrap();
        std::fs::write(
            plugin.join("hooks").join("hooks.json"),
            r#"{"hooks":{"UserPromptSubmit":[{"command":"echo ${CLAUDE_PLUGIN_ROOT}"}]}}"#,
        )
        .unwrap();
        let registry = serde_json::json!({ "entries": [
            { "id": "p", "kind": "addon", "path": plugin.to_string_lossy(), "enabled": true }
        ]});
        std::fs::write(ws.join(".connect-code").join("claude-addons.json"), registry.to_string()).unwrap();
        let ex = HookExecutor::load(&ws);
        let hooks = ex.matching(USER_PROMPT_SUBMIT, None);
        assert_eq!(hooks.len(), 1);
        assert!(!hooks[0].command.contains("CLAUDE_PLUGIN_ROOT"), "플러그인 루트가 전개된다");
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
    fn load_with_settings_applies_hooks_timeout_ms_default() {
        let dir = std::env::temp_dir().join(format!("connect-hook-ms-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join(".connect-code")).unwrap();
        std::fs::write(
            dir.join(".connect-code").join("hooks.json"),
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
}
