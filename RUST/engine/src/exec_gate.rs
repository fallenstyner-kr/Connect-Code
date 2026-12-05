//! 작업 폴더가 가져온 실행 항목의 승인 절차 (`BUG-002`).
//!
//! 규칙:
//! - 이미 승인한 내용(`exec_trust`)은 그대로 실행한다.
//! - 읽기 전용·계획 모드에서는 새로 묻지 않고 건너뛴다.
//! - 사람이 답할 수 있으면(터미널 · 대화형 화면) 실행 내용을 보여 주고 묻는다.
//! - 답할 사람이 없으면 **실행하지 않고** 승인 방법을 알린다. `--yes` 도 승인하지 않는다.

use crate::exec_trust::{ExecItem, ExecKind, ExecTrust};
use crate::i18n::tr;
use crate::webview::WebviewRenderer;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

const POLL_MS: u64 = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Approval {
    Run,
    Skip,
    /// 승인을 기다리는 동안 중지 요청이 왔다.
    Aborted,
}

/// 승인을 받을 때 필요한 실행 환경.
pub struct GateContext<'a> {
    pub workspace: &'a Path,
    pub control_file: &'a Path,
    pub terminal: bool,
    /// 조종 채널로 답을 받을 수 있는 대화형 호스트인가.
    pub host_control: bool,
    pub timeout_ms: u64,
    /// 읽기 전용 · 계획 모드면 그 이름.
    pub restricted: Option<&'static str>,
}

/// 이번 프로세스에서 "실행해도 된다" 고 결정된 항목 — (작업 폴더, 지문).
/// 실행 지점은 승인 절차를 거치지 않은 호출(하위 에이전트 등)도 여기서 거절한다.
fn run_approvals() -> std::sync::MutexGuard<'static, HashSet<(String, String)>> {
    static APPROVED: OnceLock<Mutex<HashSet<(String, String)>>> = OnceLock::new();
    APPROVED
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn approval_key(workspace: &Path, item: &ExecItem) -> (String, String) {
    (crate::exec_trust::workspace_key(workspace), item.fingerprint.clone())
}

/// 이 항목을 지금 실행해도 되는가 — 저장된 승인이거나 이번 실행에서 허용한 것.
pub fn is_approved(workspace: &Path, item: &ExecItem) -> bool {
    run_approvals().contains(&approval_key(workspace, item))
        || ExecTrust::load().is_trusted(workspace, item)
}

pub(crate) fn mark_approved(workspace: &Path, item: &ExecItem) {
    run_approvals().insert(approval_key(workspace, item));
}

/// 승인하지 않은 항목을 실행하려 할 때 돌려주는 사유.
pub fn refusal(item: &ExecItem) -> String {
    let (kind, label, detail) = (kind_name(item.kind), &item.label, &item.detail);
    tr(
        &format!("승인하지 않은 {kind} '{label}' 은(는) 실행하지 않습니다. 대화형 화면에서 허용하거나, 내용을 확인한 뒤 `/hooks trust` 를 실행하세요 — {detail}"),
        &format!("The unapproved {kind} '{label}' is not run. Allow it in an interactive screen, or review it and run `/hooks trust` — {detail}"),
    )
}

/// 한 실행 동안의 승인 상태.
pub struct ExecGate {
    trust: ExecTrust,
    allow_all_for_run: bool,
    /// 이번 실행에서 이미 내린 결정(지문 → 실행 여부) — 같은 것을 두 번 묻지 않는다.
    decided: HashMap<String, bool>,
    announced: HashSet<String>,
}

impl ExecGate {
    pub fn new() -> Self {
        Self::with_store(ExecTrust::load())
    }

    pub fn with_store(trust: ExecTrust) -> Self {
        ExecGate {
            trust,
            allow_all_for_run: false,
            decided: HashMap::new(),
            announced: HashSet::new(),
        }
    }

    /// 다른 프로세스(`/hooks trust`)가 바꿨을 수 있으므로 다시 읽는다.
    pub fn reload(&mut self) {
        self.trust = ExecTrust::load();
        self.decided.clear();
        run_approvals().clear();
    }

    /// 권한 모드가 바뀌면 `이번 실행 동안 허용` 을 거둔다 — 도구 승인(`allow_for_run`)과 같은 규칙.
    pub fn revoke_run_approval(&mut self) {
        self.allow_all_for_run = false;
    }

    /// 안내를 이번 실행에서 처음 내는 것이면 `true`.
    pub fn first_notice(&mut self, key: &str) -> bool {
        self.announced.insert(key.to_string())
    }

    /// 승인 절차를 거쳐 실행 여부를 정한다. 허용한 항목은 실행 지점에서도 통과한다.
    pub async fn approve(
        &mut self,
        renderer: &mut WebviewRenderer,
        ctx: &GateContext<'_>,
        item: &ExecItem,
        queue: &mut crate::p16_admission::PromptQueue,
        cancel_tx: &tokio::sync::watch::Sender<bool>,
    ) -> Approval {
        let approval = self.decide(renderer, ctx, item, queue, cancel_tx).await;
        if approval == Approval::Run {
            mark_approved(ctx.workspace, item);
        }
        approval
    }

    async fn decide(
        &mut self,
        renderer: &mut WebviewRenderer,
        ctx: &GateContext<'_>,
        item: &ExecItem,
        queue: &mut crate::p16_admission::PromptQueue,
        cancel_tx: &tokio::sync::watch::Sender<bool>,
    ) -> Approval {
        if self.trust.is_trusted(ctx.workspace, item) {
            return Approval::Run;
        }
        if let Some(run) = self.decided.get(&item.fingerprint) {
            return if *run { Approval::Run } else { Approval::Skip };
        }
        if let Some(mode) = ctx.restricted {
            let why = tr(&format!("{mode}에서는 새로 승인하지 않습니다"), &format!("nothing new is approved in {mode}"));
            self.skip(renderer, item, &why);
            return Approval::Skip;
        }
        if self.allow_all_for_run {
            return Approval::Run;
        }
        if ctx.terminal {
            return self.ask_terminal(renderer, ctx, item);
        }
        if ctx.host_control {
            return self.ask_host(renderer, ctx, item, queue, cancel_tx).await;
        }
        self.skip(
            renderer,
            item,
            &tr(
                "승인이 필요하지만 지금은 물을 수 없습니다. 대화형 화면에서 허용하거나, 내용을 확인한 뒤 `/hooks trust` 를 실행하세요",
                "approval is needed but nobody can be asked now. Allow it in an interactive screen, or review it and run `/hooks trust`",
            ),
        );
        Approval::Skip
    }

    fn skip(&mut self, renderer: &mut WebviewRenderer, item: &ExecItem, why: &str) {
        self.decided.insert(item.fingerprint.clone(), false);
        let (kind, label, source, detail) = (kind_name(item.kind), &item.label, &item.source, &item.detail);
        let message = tr(
            &format!("작업 폴더의 {kind} '{label}' 을(를) 실행하지 않았습니다 — {why}.\n정의: {source}\n내용: {detail}"),
            &format!("Did not run the workspace {kind} '{label}' — {why}.\nDefined in: {source}\nContent: {detail}"),
        );
        // 터미널 출력은 아래 이벤트를 stderr 에 쓰므로 한 번만 낸다.
        if !renderer.is_tty() {
            eprintln!("[trust] {message}");
        }
        renderer.event(&json!({
            "type": "userMessage",
            "event": { "message": message, "level": "warning" },
        }));
    }

    fn remember(&mut self, ctx: &GateContext<'_>, item: &ExecItem) {
        self.trust.trust(ctx.workspace, item);
        if let Err(error) = self.trust.save() {
            eprintln!("[trust] 승인을 저장하지 못했습니다: {error}");
        }
    }

    fn ask_terminal(
        &mut self,
        renderer: &mut WebviewRenderer,
        ctx: &GateContext<'_>,
        item: &ExecItem,
    ) -> Approval {
        let mut read = crate::tty::stdin_lines();
        let reason = format!("{} ({}) — {}", item.detail, item.label, item.source);
        let kind = kind_name(item.kind);
        let title = tr(&format!("작업 폴더의 {kind}"), &format!("Workspace {kind}"));
        match crate::tty::prompt_permission(&mut read, &title, &reason) {
            Some(true) => {
                self.remember(ctx, item);
                Approval::Run
            }
            _ => {
                self.skip(renderer, item, &tr("사용자가 거부했습니다", "you denied it"));
                Approval::Skip
            }
        }
    }

    async fn ask_host(
        &mut self,
        renderer: &mut WebviewRenderer,
        ctx: &GateContext<'_>,
        item: &ExecItem,
        queue: &mut crate::p16_admission::PromptQueue,
        cancel_tx: &tokio::sync::watch::Sender<bool>,
    ) -> Approval {
        let request_id = uuid::Uuid::new_v4().simple().to_string();
        renderer.event(&permission_card(&request_id, item));
        let deadline = tokio::time::Instant::now() + Duration::from_millis(ctx.timeout_ms);
        let mut pending = crate::p16_admission::PendingInteractions::new();
        pending.register(&request_id, crate::p16_admission::InteractionKind::Permission);
        loop {
            let msgs = crate::agent::read_inbox(ctx.control_file);
            // DL-03(코드감사 2026-12-01): `check_permission`/`ask_user`와 같은 결함 — 훅·작업
            // 폴더 실행 승인 대기 중에도 `queue`/`inject` 프롬프트와 abort-redirect 의 새
            // 지시문을 버리지 않고 적재한다.
            let mut abort_found: Option<(String, Vec<String>)> = None;
            for msg in &msgs {
                for p in crate::p16_admission::parse_control_prompts(msg) {
                    match p.mode {
                        crate::p16_admission::QueuedPromptMode::AbortRedirect => {
                            abort_found = Some((p.text.clone(), p.client_ids.clone()));
                        }
                        crate::p16_admission::QueuedPromptMode::Inject => {
                            queue.enqueue_front_ids(&p.text, p.mode, p.model, p.skip_keyword_gate, p.client_ids.clone());
                        }
                        crate::p16_admission::QueuedPromptMode::Queue => {
                            queue.enqueue_ids(&p.text, p.mode, p.model, p.skip_keyword_gate, p.client_ids.clone());
                        }
                    }
                }
            }
            if let Some((text, ids)) = abort_found {
                pending.abort_all();
                if !text.trim().is_empty() {
                    queue.enqueue_front_ids(&text, crate::p16_admission::QueuedPromptMode::Queue, None, false, ids);
                }
                let _ = cancel_tx.send(true);
                resolve_card(renderer, &request_id, false);
                return Approval::Aborted;
            }
            for msg in &msgs {
                for response in crate::p16_admission::parse_control_responses(msg) {
                    if response.id != request_id || !pending.settle(&response.id, &response.answer) {
                        continue;
                    }
                    let approved = response.answer.approved.unwrap_or(false);
                    resolve_card(renderer, &request_id, approved);
                    if !approved {
                        self.skip(renderer, item, &tr("사용자가 거부했습니다", "you denied it"));
                        return Approval::Skip;
                    }
                    if response.answer.remember.unwrap_or(false) {
                        self.remember(ctx, item);
                    }
                    if response.answer.remember_for_run.unwrap_or(false) {
                        self.allow_all_for_run = true;
                    }
                    self.decided.insert(item.fingerprint.clone(), true);
                    return Approval::Run;
                }
            }
            if tokio::time::Instant::now() > deadline {
                resolve_card(renderer, &request_id, false);
                self.skip(renderer, item, &tr("승인 대기 시간이 지났습니다", "the approval request timed out"));
                return Approval::Skip;
            }
            tokio::time::sleep(Duration::from_millis(POLL_MS)).await;
        }
    }
}

impl Default for ExecGate {
    fn default() -> Self {
        Self::new()
    }
}

/// 한 이벤트의 훅 실행 결과.
#[derive(Debug, Default, Clone, Copy)]
pub struct HookRun {
    pub ran: usize,
    /// 승인 대기 중이거나 훅이 도는 중에 중지 요청이 왔다.
    pub aborted: bool,
}

/// 이벤트에 해당하는 훅을 승인 → 실행한다. 읽기 전용·계획 모드에서는 어떤 훅도 돌리지 않는다
/// (훅은 파일을 바꿀 수 있는 임의 명령이다).
#[allow(clippy::too_many_arguments)]
pub async fn run_hooks(
    gate: &mut ExecGate,
    renderer: &mut WebviewRenderer,
    ctx: &GateContext<'_>,
    hooks: &crate::hooks::HookExecutor,
    event: &str,
    tool: Option<&str>,
    vars: &Value,
    cancel: &tokio::sync::watch::Receiver<bool>,
    queue: &mut crate::p16_admission::PromptQueue,
    cancel_tx: &tokio::sync::watch::Sender<bool>,
) -> HookRun {
    let mut run = HookRun::default();
    let matching = hooks.matching(event, tool);
    if matching.is_empty() {
        return run;
    }
    if let Some(mode) = ctx.restricted {
        if gate.first_notice("hooks-restricted") {
            renderer.event(&json!({
                "type": "userMessage",
                "event": { "message": tr(&format!("{mode}에서는 훅을 실행하지 않습니다."), &format!("Hooks are not run in {mode}.")), "level": "info" },
            }));
        }
        return run;
    }
    // plan/06 §3.5(2026-12-05): 1단계 — 승인은 예전처럼 하나씩 차례로 묻는다(카드는 한 번에 하나).
    let mut approved = Vec::new();
    for hook in matching {
        if let Some(item) = crate::hooks::HookExecutor::exec_item(&hook) {
            match gate.approve(renderer, ctx, &item, queue, cancel_tx).await {
                Approval::Run => {}
                Approval::Skip => continue,
                Approval::Aborted => {
                    run.aborted = true;
                    return run;
                }
            }
        }
        if gate.first_notice(&format!("hook-run:{}", hook.command)) {
            renderer.event(&json!({
                "type": "userMessage",
                "event": {
                    "message": format!("훅 실행 ({event}): {}", hook.command),
                    "level": "info",
                },
            }));
        }
        approved.push(hook);
    }
    // 2단계 — 실행. 훅의 결과(출력 · 종료 코드)는 다음 훅의 입력이 되지도, 도구 실행을 막거나 바꾸지도
    // 않는다(이 함수는 실행 수와 중지 여부만 돌려준다) — 그래서 순서에 기대는 데이터 흐름이 없고,
    // 전엔 하나씩 끝나길 기다리던 것을 `JoinSet` 으로 함께 돌린다(총 소요 = 가장 느린 훅 하나).
    // `"async": true` 훅은 기다리지 않고 떼어 낸다(로깅/알림용 — 실패는 로그로만).
    // 경고 카드는 정의 순서대로 낸다.
    let mut set = tokio::task::JoinSet::new();
    for (index, hook) in approved.into_iter().enumerate() {
        let (vars, workspace) = (vars.clone(), ctx.workspace.to_path_buf());
        let (control, cancel) = (ctx.control_file.to_path_buf(), cancel.clone());
        if hook.run_async {
            run.ran += 1;
            tokio::task::spawn_blocking(move || {
                let (result, aborted) =
                    crate::hooks::HookExecutor::run_one(&hook, &vars, &workspace, Some(&control), Some(&cancel));
                if !aborted && result["ok"] == false {
                    eprintln!("[hooks] 비동기 훅이 실패했습니다: {} ({})", hook.command, result["message"].as_str().unwrap_or(""));
                }
            });
            continue;
        }
        set.spawn_blocking(move || {
            let outcome = crate::hooks::HookExecutor::run_one(&hook, &vars, &workspace, Some(&control), Some(&cancel));
            (index, hook.command, outcome)
        });
    }
    let mut finished = Vec::new();
    while let Some(joined) = set.join_next().await {
        run.ran += 1;
        match joined {
            Ok(done) => finished.push(done),
            Err(error) => eprintln!("[hooks] 훅 작업이 비정상 종료했습니다: {error}"),
        }
    }
    finished.sort_by_key(|(index, _, _)| *index);
    for (_, hook_command, (result, aborted)) in finished {
        if result["timedOut"] == true {
            renderer.event(&json!({
                "type": "userMessage",
                "event": {
                    "message": format!("훅이 제한 시간을 넘겨 중단했습니다: {}", result["command"].as_str().unwrap_or("")),
                    "level": "warning",
                },
            }));
        } else if !aborted && result["ok"] == false {
            // RC5-9(실행 QA 5차): 실패한 훅(0 이 아닌 종료 코드 · 구문 오류)이 성공과 구별되지
            // 않았다 — 시간 초과만 경고였다. 훅은 best-effort 라 실행은 계속하되 경고로 알린다.
            renderer.event(&json!({
                "type": "userMessage",
                "event": { "message": hook_failure_message(event, &hook_command, &result), "level": "warning" },
            }));
        }
        if aborted {
            run.aborted = true;
        }
    }
    run
}

/// 실패한 훅의 경고 문구 — 종료 코드와 stderr 첫 줄(있으면).
fn hook_failure_message(event: &str, command: &str, result: &Value) -> String {
    let code = result["exitCode"].as_i64().unwrap_or(-1);
    let stderr = result["stderr"]
        .as_str()
        .and_then(|s| s.lines().find(|l| !l.trim().is_empty()))
        .map(|l| l.chars().take(300).collect::<String>())
        .unwrap_or_default();
    let detail = if stderr.is_empty() { String::new() } else { format!(" — {stderr}") };
    tr(
        &format!("훅 실패 ({event}, 종료 코드 {code}): {command}{detail}"),
        &format!("Hook failed ({event}, exit code {code}): {command}{detail}"),
    )
}

fn kind_name(kind: ExecKind) -> &'static str {
    let (ko, en) = match kind {
        ExecKind::Hook => ("훅 명령", "hook command"),
        ExecKind::McpServer => ("MCP 서버", "MCP server"),
        ExecKind::LocalProgram => ("실행 파일", "program"),
        ExecKind::LanguageServer => ("언어 서버", "language server"),
        ExecKind::PluginTool => ("플러그인 도구", "plugin tool"),
        ExecKind::SkillMcp => ("스킬 MCP 서버", "skill MCP server"),
        ExecKind::AgentServers => ("에이전트 설정", "agent settings"),
    };
    match crate::i18n::ui_language() {
        crate::config::Language::Ko => ko,
        _ => en,
    }
}

fn permission_card(request_id: &str, item: &ExecItem) -> Value {
    let tool = match item.kind {
        ExecKind::Hook => "workspace_hook",
        ExecKind::McpServer => "workspace_mcp_server",
        ExecKind::LocalProgram => "workspace_program",
        ExecKind::LanguageServer => "workspace_language_server",
        ExecKind::PluginTool => "workspace_plugin_tool",
        ExecKind::SkillMcp => "workspace_skill_mcp_server",
        ExecKind::AgentServers => "workspace_agents_config",
    };
    json!({
        "type": "permission-request",
        "requestId": request_id,
        "tool": tool,
        "reason": tr(
            &format!("[작업 폴더의 {}] 이 폴더의 파일이 아래 내용을 실행하려고 합니다. 직접 확인한 경우에만 허용하세요. 정의: {}", kind_name(item.kind), item.source),
            &format!("[Workspace {}] A file in this folder wants to run the content below. Allow it only if you have checked it. Defined in: {}", kind_name(item.kind), item.source),
        ),
        "input": { "command": item.detail, "event": item.label, "source": item.source },
        "critical": false,
        "cannotRemember": false,
        "allowAlwaysScope": format!("exec:{}", item.fingerprint),
    })
}

fn resolve_card(renderer: &mut WebviewRenderer, request_id: &str, approved: bool) {
    renderer.event(&json!({
        "type": "permission-result",
        "requestId": request_id,
        "approved": approved,
    }));
}

/// 작업 폴더의 실행 항목 전부 (훅 + MCP 서버).
fn workspace_items(workspace: &Path, settings: &crate::config::Settings) -> Vec<ExecItem> {
    let mut items = crate::hooks::HookExecutor::load_with_settings(workspace, settings).workspace_items();
    let manager = crate::mcp::McpManager::from_settings_and_workspace(&settings.raw, workspace);
    items.extend(manager.workspace_items().into_iter().map(|(_, item)| item));
    items.extend(crate::workspace_exec::all_items(workspace, settings));
    items
}

/// `/hooks trust | pending | untrust` — 대화형 화면이 없는 곳에서 확인하고 승인하는 길.
pub fn slash_trust(workspace: &Path, settings: &crate::config::Settings, sub: &str) -> Value {
    let mut store = ExecTrust::load();
    if sub == "untrust" {
        let removed = store.untrust_workspace(workspace);
        return match store.save() {
            Ok(()) => json!({ "kind": "text", "text": tr(&format!("이 작업 폴더의 실행 승인 {removed}개를 취소했습니다."), &format!("Revoked {removed} execution approval(s) for this folder.")) }),
            Err(e) => json!({ "kind": "error", "message": tr(&format!("승인 저장 실패: {e}"), &format!("Could not save the approval: {e}")) }),
        };
    }
    let items = workspace_items(workspace, settings);
    if items.is_empty() {
        return json!({ "kind": "text", "text": tr("이 작업 폴더에는 승인이 필요한 실행 항목이 없습니다.", "Nothing in this folder needs execution approval.") });
    }
    let approve = sub == "trust";
    let lines: Vec<String> = items
        .iter()
        .map(|item| {
            let state = if approve {
                tr("승인함", "approved now")
            } else if store.is_trusted(workspace, item) {
                tr("승인됨", "approved")
            } else {
                tr("미승인", "not approved")
            };
            format!("- [{state}] {} '{}' — {}\n    {}", kind_name(item.kind), item.label, item.source, item.detail)
        })
        .collect();
    if approve {
        for item in &items {
            store.trust(workspace, item);
        }
        if let Err(e) = store.save() {
            return json!({ "kind": "error", "message": tr(&format!("승인 저장 실패: {e}"), &format!("Could not save the approval: {e}")) });
        }
    }
    let head = if approve {
        tr(
            "아래 항목을 이 작업 폴더에서 실행하도록 승인했습니다 (내용이 바뀌면 다시 확인합니다).",
            "Approved the items below to run in this folder (a change asks again).",
        )
    } else {
        tr(
            "이 작업 폴더의 실행 항목입니다. 확인한 뒤 `/hooks trust` 로 승인하세요.",
            "Items this folder wants to run. Review them, then approve with `/hooks trust`.",
        )
    };
    json!({ "kind": "text", "text": format!("{head}\n{}", lines.join("\n")) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn setup(tag: &str) -> (PathBuf, ExecGate, ExecItem) {
        let dir = std::env::temp_dir().join(format!("connect-execgate-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let gate = ExecGate::with_store(ExecTrust::load_from(dir.join("exec-trust.json")));
        let item = ExecItem::new(ExecKind::Hook, "userPromptSubmit", "echo x", "hooks.json", &["echo x"]);
        (dir, gate, item)
    }

    fn ctx<'a>(dir: &'a Path, control: &'a Path, host_control: bool, restricted: Option<&'static str>) -> GateContext<'a> {
        GateContext { workspace: dir, control_file: control, terminal: false, host_control, timeout_ms: 3_000, restricted }
    }

    #[tokio::test]
    async fn headless_and_restricted_runs_never_execute_unapproved_items() {
        let (dir, mut gate, item) = setup("headless");
        let control = dir.join("control.json");
        let mut renderer = WebviewRenderer::new_capturing(&crate::config::Settings::default());
        let mut queue = crate::p16_admission::PromptQueue::new();
        let (cancel_tx, _cancel_rx) = tokio::sync::watch::channel(false);
        assert_eq!(gate.approve(&mut renderer, &ctx(&dir, &control, false, None), &item, &mut queue, &cancel_tx).await, Approval::Skip);
        let (dir2, mut gate2, item2) = setup("restricted");
        let control2 = dir2.join("control.json");
        let restricted = ctx(&dir2, &control2, true, Some("읽기 전용 모드"));
        assert_eq!(gate2.approve(&mut renderer, &restricted, &item2, &mut queue, &cancel_tx).await, Approval::Skip);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&dir2);
    }

    #[tokio::test]
    async fn approved_item_runs_without_asking() {
        let (dir, mut gate, item) = setup("approved");
        gate.trust.trust(&dir, &item);
        let control = dir.join("control.json");
        let mut renderer = WebviewRenderer::new_capturing(&crate::config::Settings::default());
        let mut queue = crate::p16_admission::PromptQueue::new();
        let (cancel_tx, _cancel_rx) = tokio::sync::watch::channel(false);
        let restricted = ctx(&dir, &control, false, Some("계획 모드"));
        assert_eq!(gate.approve(&mut renderer, &restricted, &item, &mut queue, &cancel_tx).await, Approval::Run);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn run_approval_ends_when_revoked() {
        let (dir, mut gate, item) = setup("revoke");
        let control = dir.join("control.json");
        let mut renderer = WebviewRenderer::new_capturing(&crate::config::Settings::default());
        let mut queue = crate::p16_admission::PromptQueue::new();
        let (cancel_tx, _cancel_rx) = tokio::sync::watch::channel(false);
        let headless = ctx(&dir, &control, false, None);
        gate.allow_all_for_run = true;
        assert_eq!(gate.approve(&mut renderer, &headless, &item, &mut queue, &cancel_tx).await, Approval::Run);
        gate.revoke_run_approval();
        assert_eq!(gate.approve(&mut renderer, &headless, &item, &mut queue, &cancel_tx).await, Approval::Skip);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn host_answer_is_applied_and_abort_is_reported() {
        let (dir, mut gate, item) = setup("host");
        let control = dir.join("control.json");
        let mut renderer = WebviewRenderer::new_capturing(&crate::config::Settings::default());
        let mut queue = crate::p16_admission::PromptQueue::new();
        let (cancel_tx, _cancel_rx) = tokio::sync::watch::channel(false);
        crate::control::write_abort(&control).unwrap();
        assert_eq!(gate.approve(&mut renderer, &ctx(&dir, &control, true, None), &item, &mut queue, &cancel_tx).await, Approval::Aborted);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// RC5-9(실행 QA 5차): 0 이 아닌 코드로 끝난 훅은 정보가 아니라 경고로 알린다.
    #[tokio::test]
    async fn rc5_9_failing_hook_emits_a_warning_with_its_exit_code() {
        let (dir, mut gate, _item) = setup("hookfail");
        let control = dir.join("control.json");
        let mut renderer = WebviewRenderer::new_capturing(&crate::config::Settings::default());
        let mut queue = crate::p16_admission::PromptQueue::new();
        let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        let hooks = crate::hooks::HookExecutor::new(vec![
            crate::hooks::HookDef {
                event: crate::hooks::USER_PROMPT_SUBMIT.into(),
                command: "exit 7".into(),
                origin: crate::hooks::HookOrigin::User,
                ..Default::default()
            },
            crate::hooks::HookDef {
                event: crate::hooks::USER_PROMPT_SUBMIT.into(),
                command: "exit 0".into(),
                origin: crate::hooks::HookOrigin::User,
                ..Default::default()
            },
        ]);
        let run = run_hooks(
            &mut gate,
            &mut renderer,
            &ctx(&dir, &control, false, None),
            &hooks,
            crate::hooks::USER_PROMPT_SUBMIT,
            None,
            &json!({ "prompt": "p" }),
            &cancel_rx,
            &mut queue,
            &cancel_tx,
        )
        .await;
        assert_eq!(run.ran, 2);
        let events = renderer.captured.take().unwrap_or_default();
        let warnings: Vec<String> = events
            .iter()
            .map(|e| e.to_string())
            .filter(|s| s.contains("warning"))
            .collect();
        assert_eq!(warnings.len(), 1, "exactly the failing hook warns: {events:?}");
        assert!(
            warnings[0].contains("exit code 7") || warnings[0].contains("종료 코드 7"),
            "{}",
            warnings[0]
        );
        assert!(warnings[0].contains("exit 7"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// plan/06 §3.5: 같은 이벤트에 걸린 훅들은 함께 돌고(총 소요 ≈ 가장 느린 하나), `"async": true`
    /// 훅은 기다리지 않는다 — 그래도 백그라운드에서 끝까지 실행된다.
    #[tokio::test]
    async fn matching_hooks_run_concurrently_and_async_hooks_do_not_block() {
        let (dir, mut gate, _item) = setup("hookpar");
        let control = dir.join("control.json");
        let mut renderer = WebviewRenderer::new_capturing(&crate::config::Settings::default());
        let mut queue = crate::p16_admission::PromptQueue::new();
        let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        let sleeper = |tag: &str| crate::hooks::HookDef {
            event: crate::hooks::USER_PROMPT_SUBMIT.into(),
            command: if cfg!(windows) {
                format!("Start-Sleep -Milliseconds 1500; Set-Content -Path {tag}.txt -Value done")
            } else {
                format!("sleep 1.5; echo done > {tag}.txt")
            },
            origin: crate::hooks::HookOrigin::User,
            ..Default::default()
        };
        let mut background = crate::hooks::HookDef {
            command: if cfg!(windows) {
                "Start-Sleep -Seconds 4; Set-Content -Path async.txt -Value done".into()
            } else {
                "sleep 4; echo done > async.txt".into()
            },
            ..sleeper("unused")
        };
        background.run_async = true;
        let hooks = crate::hooks::HookExecutor::new(vec![sleeper("a"), sleeper("b"), sleeper("c"), background]);
        let started = std::time::Instant::now();
        let run = run_hooks(
            &mut gate,
            &mut renderer,
            &ctx(&dir, &control, false, None),
            &hooks,
            crate::hooks::USER_PROMPT_SUBMIT,
            None,
            &json!({ "prompt": "p" }),
            &cancel_rx,
            &mut queue,
            &cancel_tx,
        )
        .await;
        let elapsed = started.elapsed();
        assert_eq!(run.ran, 4);
        assert!(!run.aborted);
        for tag in ["a", "b", "c"] {
            assert!(dir.join(format!("{tag}.txt")).exists(), "{tag} must have finished before run_hooks returned");
        }
        // 차례로 돌았다면 1.5초 × 3 = 4.5초 이상(셸 기동 별도) — 함께 돌면 그 아래로 끝난다.
        assert!(elapsed < Duration::from_millis(4_000), "hooks were not run concurrently: {elapsed:?}");
        // 비동기 훅(4초)은 기다리지 않았다.
        assert!(!dir.join("async.txt").exists(), "an async hook must not block run_hooks");
        let wait_start = std::time::Instant::now();
        while !dir.join("async.txt").exists() && wait_start.elapsed() < Duration::from_secs(15) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(dir.join("async.txt").exists(), "the async hook must still run to completion in the background");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn dl03_host_approval_wait_preserves_queued_prompts_and_abort_redirect_text() {
        // DL-03(코드감사 2026-12-01): 작업 폴더 실행 항목 승인 대기 중 도착한 `queue` 프롬프트와
        // `abort-redirect`의 새 지시문이 예전엔 inbox 에서 지워진 채로 완전히 사라졌다.
        let (dir, mut gate, item) = setup("preserve");
        let control = dir.join("control.json");
        let mut renderer = WebviewRenderer::new_capturing(&crate::config::Settings::default());
        let mut queue = crate::p16_admission::PromptQueue::new();
        let (cancel_tx, _cancel_rx) = tokio::sync::watch::channel(false);
        crate::control::write_prompt(&control, "do this too", "queue").unwrap();
        crate::control::write_prompt(&control, "new direction", "abort-redirect").unwrap();
        let approval = gate.approve(&mut renderer, &ctx(&dir, &control, true, None), &item, &mut queue, &cancel_tx).await;
        assert_eq!(approval, Approval::Aborted);
        let texts: Vec<&str> = queue.pending().iter().map(|p| p.text.as_str()).collect();
        assert!(texts.contains(&"do this too"), "{texts:?}");
        assert!(texts.contains(&"new direction"), "{texts:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
