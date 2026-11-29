//! 작업 폴더가 가져온 실행 항목의 승인 절차 (`BUG-002`).
//!
//! 규칙:
//! - 이미 승인한 내용(`exec_trust`)은 그대로 실행한다.
//! - 읽기 전용·계획 모드에서는 새로 묻지 않고 건너뛴다.
//! - 사람이 답할 수 있으면(터미널 · 대화형 화면) 실행 내용을 보여 주고 묻는다.
//! - 답할 사람이 없으면 **실행하지 않고** 승인 방법을 알린다. `--yes` 도 승인하지 않는다.

use crate::exec_trust::{ExecItem, ExecKind, ExecTrust};
use crate::webview::WebviewRenderer;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::Path;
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
    }

    /// 권한 모드가 바뀌면 `이번 실행 동안 허용` 을 거둔다 — 도구 승인(`allow_for_run`)과 같은 규칙.
    pub fn revoke_run_approval(&mut self) {
        self.allow_all_for_run = false;
    }

    /// 안내를 이번 실행에서 처음 내는 것이면 `true`.
    pub fn first_notice(&mut self, key: &str) -> bool {
        self.announced.insert(key.to_string())
    }

    pub async fn approve(
        &mut self,
        renderer: &mut WebviewRenderer,
        ctx: &GateContext<'_>,
        item: &ExecItem,
    ) -> Approval {
        if self.trust.is_trusted(ctx.workspace, item) {
            return Approval::Run;
        }
        if let Some(run) = self.decided.get(&item.fingerprint) {
            return if *run { Approval::Run } else { Approval::Skip };
        }
        if let Some(mode) = ctx.restricted {
            self.skip(renderer, item, &format!("{mode}에서는 새로 승인하지 않습니다"));
            return Approval::Skip;
        }
        if self.allow_all_for_run {
            return Approval::Run;
        }
        if ctx.terminal {
            return self.ask_terminal(renderer, ctx, item);
        }
        if ctx.host_control {
            return self.ask_host(renderer, ctx, item).await;
        }
        self.skip(
            renderer,
            item,
            "승인이 필요하지만 지금은 물을 수 없습니다. 대화형 화면에서 허용하거나, 내용을 확인한 뒤 `/hooks trust` 를 실행하세요",
        );
        Approval::Skip
    }

    fn skip(&mut self, renderer: &mut WebviewRenderer, item: &ExecItem, why: &str) {
        self.decided.insert(item.fingerprint.clone(), false);
        let message = format!(
            "작업 폴더의 {} '{}' 을(를) 실행하지 않았습니다 — {why}.\n정의: {}\n내용: {}",
            kind_name(item.kind),
            item.label,
            item.source,
            item.detail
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
        let title = format!("작업 폴더의 {}", kind_name(item.kind));
        match crate::tty::prompt_permission(&mut read, &title, &reason) {
            Some(true) => {
                self.remember(ctx, item);
                Approval::Run
            }
            _ => {
                self.skip(renderer, item, "사용자가 거부했습니다");
                Approval::Skip
            }
        }
    }

    async fn ask_host(
        &mut self,
        renderer: &mut WebviewRenderer,
        ctx: &GateContext<'_>,
        item: &ExecItem,
    ) -> Approval {
        let request_id = uuid::Uuid::new_v4().simple().to_string();
        renderer.event(&permission_card(&request_id, item));
        let deadline = tokio::time::Instant::now() + Duration::from_millis(ctx.timeout_ms);
        let mut pending = crate::p16_admission::PendingInteractions::new();
        pending.register(&request_id, crate::p16_admission::InteractionKind::Permission);
        loop {
            for msg in crate::agent::read_inbox(ctx.control_file) {
                if crate::p16_admission::parse_control_prompts(&msg)
                    .iter()
                    .any(|p| p.mode == crate::p16_admission::QueuedPromptMode::AbortRedirect)
                {
                    pending.abort_all();
                    resolve_card(renderer, &request_id, false);
                    return Approval::Aborted;
                }
                for response in crate::p16_admission::parse_control_responses(&msg) {
                    if response.id != request_id || !pending.settle(&response.id, &response.answer) {
                        continue;
                    }
                    let approved = response.answer.approved.unwrap_or(false);
                    resolve_card(renderer, &request_id, approved);
                    if !approved {
                        self.skip(renderer, item, "사용자가 거부했습니다");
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
                self.skip(renderer, item, "승인 대기 시간이 지났습니다");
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
                "event": { "message": format!("{mode}에서는 훅을 실행하지 않습니다."), "level": "info" },
            }));
        }
        return run;
    }
    for hook in matching {
        if let Some(item) = crate::hooks::HookExecutor::exec_item(&hook) {
            match gate.approve(renderer, ctx, &item).await {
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
        let (vars, workspace) = (vars.clone(), ctx.workspace.to_path_buf());
        let (control, cancel) = (ctx.control_file.to_path_buf(), cancel.clone());
        let outcome = tokio::task::spawn_blocking(move || {
            crate::hooks::HookExecutor::run_one(&hook, &vars, &workspace, Some(&control), Some(&cancel))
        })
        .await;
        run.ran += 1;
        match outcome {
            Ok((result, aborted)) => {
                if result["timedOut"] == true {
                    renderer.event(&json!({
                        "type": "userMessage",
                        "event": {
                            "message": format!("훅이 제한 시간을 넘겨 중단했습니다: {}", result["command"].as_str().unwrap_or("")),
                            "level": "warning",
                        },
                    }));
                }
                if aborted {
                    run.aborted = true;
                    return run;
                }
            }
            Err(error) => eprintln!("[hooks] 훅 작업이 비정상 종료했습니다: {error}"),
        }
    }
    run
}

fn kind_name(kind: ExecKind) -> &'static str {
    match kind {
        ExecKind::Hook => "훅 명령",
        ExecKind::McpServer => "MCP 서버",
    }
}

fn permission_card(request_id: &str, item: &ExecItem) -> Value {
    let tool = match item.kind {
        ExecKind::Hook => "workspace_hook",
        ExecKind::McpServer => "workspace_mcp_server",
    };
    json!({
        "type": "permission-request",
        "requestId": request_id,
        "tool": tool,
        "reason": format!(
            "[작업 폴더의 {}] 이 폴더의 파일이 아래 내용을 실행하려고 합니다. 직접 확인한 경우에만 허용하세요. 정의: {}",
            kind_name(item.kind),
            item.source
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
    items
}

/// `/hooks trust | pending | untrust` — 대화형 화면이 없는 곳에서 확인하고 승인하는 길.
pub fn slash_trust(workspace: &Path, settings: &crate::config::Settings, sub: &str) -> Value {
    let mut store = ExecTrust::load();
    if sub == "untrust" {
        let removed = store.untrust_workspace(workspace);
        return match store.save() {
            Ok(()) => json!({ "kind": "text", "text": format!("이 작업 폴더의 실행 승인 {removed}개를 취소했습니다.") }),
            Err(e) => json!({ "kind": "error", "message": format!("승인 저장 실패: {e}") }),
        };
    }
    let items = workspace_items(workspace, settings);
    if items.is_empty() {
        return json!({ "kind": "text", "text": "이 작업 폴더에는 승인이 필요한 훅·MCP 서버가 없습니다." });
    }
    let approve = sub == "trust";
    let lines: Vec<String> = items
        .iter()
        .map(|item| {
            let state = if approve {
                "승인함"
            } else if store.is_trusted(workspace, item) {
                "승인됨"
            } else {
                "미승인"
            };
            format!("- [{state}] {} '{}' — {}\n    {}", kind_name(item.kind), item.label, item.source, item.detail)
        })
        .collect();
    if approve {
        for item in &items {
            store.trust(workspace, item);
        }
        if let Err(e) = store.save() {
            return json!({ "kind": "error", "message": format!("승인 저장 실패: {e}") });
        }
    }
    let head = if approve {
        "아래 항목을 이 작업 폴더에서 실행하도록 승인했습니다 (내용이 바뀌면 다시 확인합니다)."
    } else {
        "이 작업 폴더의 실행 항목입니다. 확인한 뒤 `/hooks trust` 로 승인하세요."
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
        assert_eq!(gate.approve(&mut renderer, &ctx(&dir, &control, false, None), &item).await, Approval::Skip);
        let (dir2, mut gate2, item2) = setup("restricted");
        let control2 = dir2.join("control.json");
        let restricted = ctx(&dir2, &control2, true, Some("읽기 전용 모드"));
        assert_eq!(gate2.approve(&mut renderer, &restricted, &item2).await, Approval::Skip);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&dir2);
    }

    #[tokio::test]
    async fn approved_item_runs_without_asking() {
        let (dir, mut gate, item) = setup("approved");
        gate.trust.trust(&dir, &item);
        let control = dir.join("control.json");
        let mut renderer = WebviewRenderer::new_capturing(&crate::config::Settings::default());
        let restricted = ctx(&dir, &control, false, Some("계획 모드"));
        assert_eq!(gate.approve(&mut renderer, &restricted, &item).await, Approval::Run);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn run_approval_ends_when_revoked() {
        let (dir, mut gate, item) = setup("revoke");
        let control = dir.join("control.json");
        let mut renderer = WebviewRenderer::new_capturing(&crate::config::Settings::default());
        let headless = ctx(&dir, &control, false, None);
        gate.allow_all_for_run = true;
        assert_eq!(gate.approve(&mut renderer, &headless, &item).await, Approval::Run);
        gate.revoke_run_approval();
        assert_eq!(gate.approve(&mut renderer, &headless, &item).await, Approval::Skip);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn host_answer_is_applied_and_abort_is_reported() {
        let (dir, mut gate, item) = setup("host");
        let control = dir.join("control.json");
        let mut renderer = WebviewRenderer::new_capturing(&crate::config::Settings::default());
        crate::control::write_abort(&control).unwrap();
        assert_eq!(gate.approve(&mut renderer, &ctx(&dir, &control, true, None), &item).await, Approval::Aborted);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
