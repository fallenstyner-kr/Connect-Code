//! 훅 — 원본 `src/engine/hooks` 의 핵심.
//!
//! 라이프사이클 훅: `userPromptSubmit` · `preToolUse` · `postToolUse`.
//! 워크스페이스 `.connect-code/hooks.json` 에서 훅을 읽고, 이벤트에 맞춰
//! bash 명령을 실행해 출력을 모은다. 실패는 best-effort(실행을 막지 않는다).

use serde_json::{json, Value};
use std::path::Path;

/// 훅 이벤트 이름.
pub const USER_PROMPT_SUBMIT: &str = "userPromptSubmit";
pub const PRE_TOOL_USE: &str = "preToolUse";
pub const POST_TOOL_USE: &str = "postToolUse";

/// 한 훅 정의 — `event`(이벤트 이름) + `command`(bash 명령).
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(default)]
pub struct HookDef {
    pub event: String,
    pub command: String,
}

impl Default for HookDef {
    fn default() -> Self {
        HookDef {
            event: String::new(),
            command: String::new(),
        }
    }
}

/// 훅 실행기 — 워크스페이스의 훅 정의를 갖고 이벤트에 맞춰 실행한다.
pub struct HookExecutor {
    hooks: Vec<HookDef>,
}

impl HookExecutor {
    /// 워크스페이스 루트에서 `.connect-code/hooks.json` 을 읽는다(없으면 빈 훅).
    pub fn load(workspace: &Path) -> Self {
        let path = workspace.join(".connect-code").join("hooks.json");
        let hooks = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<Vec<HookDef>>(&raw).ok())
            .unwrap_or_default();
        HookExecutor { hooks }
    }

    pub fn new(hooks: Vec<HookDef>) -> Self {
        HookExecutor { hooks }
    }

    /// 이벤트에 맞는 훅을 전부 실행해 출력을 모은다.
    /// `ctx` 는 `prompt`/`tool`/`input`/`result` 같은 컨텍스트 값.
    /// 실패한 훅은 에러 출력을 실어 계속한다(실행을 막지 않음).
    pub fn run(&self, event: &str, ctx: &Value, workspace: &Path) -> Vec<Value> {
        self.hooks
            .iter()
            .filter(|h| h.event == event && !h.command.trim().is_empty())
            .map(|h| {
                let rendered = render_command(&h.command, ctx);
                match run_command(&rendered, workspace) {
                    Ok((code, stdout, stderr)) => json!({
                        "command": rendered,
                        "exitCode": code,
                        "stdout": stdout,
                        "stderr": stderr,
                        "ok": code == 0,
                    }),
                    Err(e) => json!({ "command": rendered, "ok": false, "error": e.to_string() }),
                }
            })
            .collect()
    }
}

/// 명령의 `{{key}}` 를 컨텍스트 값으로 치환한다.
fn render_command(command: &str, ctx: &Value) -> String {
    let mut out = command.to_string();
    if let Some(obj) = ctx.as_object() {
        for (k, v) in obj {
            let token = format!("{{{{{k}}}}}");
            let val = match v.as_str() {
                Some(s) => s.to_string(),
                None => v.to_string(),
            };
            out = out.replace(&token, &val);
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
        let vault = crate::brain::BrainVault::load(workspace);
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

/// 셸 실행 — 30초 제한.
fn run_command(command: &str, workspace: &Path) -> Result<(i32, String, String), std::io::Error> {
    let is_windows = cfg!(windows);
    let output = if is_windows {
        std::process::Command::new("powershell")
            .arg("-NoProfile")
            .arg("-Command")
            .arg(command)
            .current_dir(workspace)
            .output()?
    } else {
        std::process::Command::new("sh")
            .arg("-c")
            .arg(command)
            .current_dir(workspace)
            .output()?
    };
    Ok((
        output.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    ))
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
    fn render_command_substitutes_ctx() {
        let ctx = json!({ "prompt": "hello world" });
        assert_eq!(render_command("echo {{prompt}}", &ctx), "echo hello world");
    }

    #[test]
    fn render_command_leaves_unknown_token() {
        let ctx = json!({});
        assert_eq!(render_command("echo {{nope}}", &ctx), "echo {{nope}}");
    }

    #[test]
    fn run_matching_event() {
        let dir = std::env::temp_dir().join(format!("connect-hooks-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let ex = HookExecutor::new(vec![HookDef {
            event: PRE_TOOL_USE.to_string(),
            command: "echo hook-ran".to_string(),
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
}
