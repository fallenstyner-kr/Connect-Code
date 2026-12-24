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
    /// 설정 `ui.hideHookNotices`(기본 켬) — "훅 실행" 안내만 숨긴다. 실패·시간 초과 경고는 계속 낸다.
    pub hide_hook_notices: bool,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Decision {
    /// 이번 실행에서 허용(`allowForRun` 포함).
    Approved,
    /// 사용자가 명시적으로 거절 — 같은 실행 동안 다시 묻지 않는다.
    Denied,
    /// Plan/ReadOnly 제한으로 일시 건너뜀 — 권한 모드 전환 시(`revoke_run_approval`) 풀린다(P1-5).
    Restricted,
}

/// 한 실행 동안의 승인 상태.
pub struct ExecGate {
    trust: ExecTrust,
    allow_all_for_run: bool,
    /// 이번 실행에서 이미 내린 결정(지문 → 결정) — 같은 것을 두 번 묻지 않는다.
    decided: HashMap<String, Decision>,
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

    /// 권한 모드가 바뀌면 `이번 실행 동안 허용` 과 Plan/ReadOnly 제한 건너뜀 기록을 함께 거둔다(P1-5).
    pub fn revoke_run_approval(&mut self) {
        self.allow_all_for_run = false;
        self.decided.retain(|_, decision| matches!(decision, Decision::Denied));
        run_approvals().clear();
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
        if let Some(decision) = self.decided.get(&item.fingerprint) {
            return match decision {
                Decision::Approved => Approval::Run,
                Decision::Denied | Decision::Restricted => Approval::Skip,
            };
        }
        if let Some(mode) = ctx.restricted {
            let why = tr(&format!("{mode}에서는 새로 승인하지 않습니다"), &format!("nothing new is approved in {mode}"));
            self.skip_with(renderer, item, &why, Decision::Restricted);
            return Approval::Skip;
        }
        if self.allow_all_for_run {
            return Approval::Run;
        }
        if ctx.terminal {
            return self.ask_terminal(renderer, ctx, item, cancel_tx);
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
        self.skip_with(renderer, item, why, Decision::Denied);
    }

    fn skip_with(&mut self, renderer: &mut WebviewRenderer, item: &ExecItem, why: &str, decision: Decision) {
        self.decided.insert(item.fingerprint.clone(), decision);
        let (kind, label, source, detail) = (origin_name(item.kind), &item.label, &item.source, &item.detail);
        let message = tr(
            &format!("{kind} '{label}' 을(를) 실행하지 않았습니다 — {why}.\n정의: {source}\n내용: {detail}"),
            &format!("{kind} '{label}' was not run — {why}.\nDefined in: {source}\nContent: {detail}"),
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
        cancel_tx: &tokio::sync::watch::Sender<bool>,
    ) -> Approval {
        // H-4: 대기 상한(`timeout_ms`)이나 중지(Ctrl+C)에 읽기를 끝낸다(예전엔 영구 대기).
        let stop = cancel_tx.subscribe();
        let mut read = crate::tty::stdin_lines_until(move || *stop.borrow(), std::time::Duration::from_millis(ctx.timeout_ms));
        let reason = format!("{} ({}) — {}", item.detail, item.label, item.source);
        let title = origin_name(item.kind);
        // 블로킹 읽기 — 런타임이 Ctrl+C 처리기를 계속 돌릴 수 있게 워커를 비운다.
        let answer = crate::agent::run_blocking_safe(|| crate::tty::prompt_permission(&mut read, &title, &reason));
        if *cancel_tx.borrow() {
            return Approval::Aborted; // 중지는 거절이 아니다 — 다음에 다시 묻는다.
        }
        match answer {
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
            // 37차 QA BUG-1210-003: 종료 요청이 오면 카드에 답할 사람이 없다 — 빈 중지처럼 카드를 거둔다.
            if abort_found.is_none() && (*cancel_tx.borrow() || crate::control::shutdown_requested(ctx.control_file)) {
                abort_found = Some((String::new(), Vec::new()));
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
                    self.decided.insert(item.fingerprint.clone(), Decision::Approved);
                    return Approval::Run;
                }
            }
            if tokio::time::Instant::now() > deadline {
                resolve_card(renderer, &request_id, false);
                self.skip(renderer, item, &tr("승인 대기 시간이 지났습니다", "the approval request timed out"));
                return Approval::Skip;
            }
            let _ = crate::control::wait_inbox_event(ctx.control_file, Duration::from_millis(250)).await;
        }
    }
}

impl Default for ExecGate {
    fn default() -> Self {
        Self::new()
    }
}

/// 한 이벤트의 훅 실행 결과.
#[derive(Debug, Default, Clone)]
pub struct HookRun {
    pub ran: usize,
    /// `preToolUse` 훅이 도구 실행을 막은 이유 (`hooks::blocking_reason`).
    pub blocked: Option<String>,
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
        if crate::hooks::HookExecutor::lacks_bash(&hook) && gate.first_notice("hooks-no-bash") {
            renderer.event(&json!({
                "type": "userMessage",
                "event": {
                    "message": tr(
                        "Git Bash 를 찾지 못해 bash 훅을 PowerShell 로 실행합니다. 차단 훅이 동작하지 않을 수 있습니다.",
                        "Git Bash was not found, so bash hooks run in PowerShell. Blocking hooks may not work.",
                    ),
                    "level": "warning",
                },
            }));
        }
        if !ctx.hide_hook_notices && gate.first_notice(&format!("hook-run:{}", hook.command)) {
            renderer.event(&json!({
                "type": "userMessage",
                "event": {
                    "message": tr(&format!("훅 실행 ({event}): {}", hook.command), &format!("Running hook ({event}): {}", hook.command)),
                    "level": "info",
                },
            }));
        }
        approved.push(hook);
    }
    // 2단계 — 실행. 훅의 결과는 다음 훅의 입력이 되지 않는다(도구를 막는 것은 `preToolUse` 의 종료 코드 2 뿐이고
    // 도구를 바꾸지는 않는다) — 그래서 순서에 기대는 데이터 흐름이 없고,
    // 전엔 하나씩 끝나길 기다리던 것을 `JoinSet` 으로 함께 돌린다(총 소요 = 가장 느린 훅 하나).
    // `"async": true` 훅은 기다리지 않고 떼어 낸다(로깅/알림용 — 실패는 로그로만).
    // 경고 카드는 정의 순서대로 낸다.
    // 25차 QA(2026-12-06, TEST-M1): `spawn_blocking` 자체는 `run_hooks` 를 막지 않지만, 이걸
    // 맨 OS 스레드(`std::thread::spawn`)로 바꿔 보니 — 턴이 끝나고 `main.rs` 가 `std::process::
    // exit` 로 곧장 종료할 때 그 새 스레드가 **스케줄링될 틈도 없이**(자식 프로세스를 띄우기도
    // 전에) 함께 죽어, 비동기 훅이 "느리게 끝난다"가 아니라 "아예 실행 안 된다"로 더 나빠졌다
    // (실측: 15초 훅의 표시 파일이 영원히 생기지 않음). 그대로 `spawn_blocking` 을 쓴다 — 대신
    // `main.rs` 가 `Runtime` 을 무기한 기다리며 드롭하지 않고 `shutdown_timeout` 으로 짧게만
    // 기다리게 고친다(아래 참조). 실측으로 확인한 한계: 이 콘솔에 붙은 자식 프로세스는 부모가
    // `std::process::exit` 로 종료하면 (코드 주석이 가정했던 "Windows 는 부모가 죽어도 자식을
    // 거두지 않는다" 와 달리) **함께 끊긴다** — 그래서 `shutdown_timeout` 유예(기본 2초) 안에
    // 끝나는 짧은 알림/로깅 훅만 완료가 보장되고, 그보다 느린 훅은 유예가 끝나면 끊길 수 있다.
    // "무기한 기다린다"는 원래 버그보다는 훨씬 낫지만 "언젠가는 끝난다"는 보장은 아니다.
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
            let command = result["command"].as_str().unwrap_or("");
            let message = tr(&format!("훅이 제한 시간을 넘겨 중단했습니다: {command}"), &format!("Hook stopped after its time limit: {command}"));
            renderer.event(&json!({
                "type": "userMessage",
                "event": {
                    "message": message,
                    "level": "warning",
                },
            }));
        } else if let Some(reason) = crate::hooks::blocking_reason(event, &result) {
            // 막은 것은 호출부가 도구 결과로 알리므로 실패 경고를 겹쳐 내지 않는다.
            run.blocked.get_or_insert(reason);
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
    // 이유를 표준 출력에 적는 훅(`echo BLOCKED…; exit 2`)도 있어 stderr 가 비면 stdout 첫 줄을 쓴다.
    let stderr = ["stderr", "stdout"]
        .iter()
        .find_map(|key| result[*key].as_str()?.lines().find(|l| !l.trim().is_empty()))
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
        ExecKind::ModelServer => ("모델 서버", "model server"),
    };
    match crate::i18n::ui_language() {
        crate::config::Language::Ko => ko,
        _ => en,
    }
}

/// 어디서 온 실행 항목인가까지 붙인 이름 — 모델 서버는 작업 폴더가 아니라 사용자의 에이전트 설정에서 온다.
fn origin_name(kind: ExecKind) -> String {
    let name = kind_name(kind);
    match kind {
        ExecKind::ModelServer => tr(&format!("에이전트 설정의 {name}"), &format!("Agent settings {name}")),
        _ => tr(&format!("작업 폴더의 {name}"), &format!("Workspace {name}")),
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
        ExecKind::ModelServer => "agent_model_server",
    };
    let reason = match item.kind {
        ExecKind::ModelServer => tr(
            &format!("[{}] 하위 에이전트를 부를 때 아래 프로그램을 켜고, 다 쓰면 끕니다. 직접 적은 내용이 맞으면 허용하세요. 정의: {}", origin_name(item.kind), item.source),
            &format!("[{}] The program below is started when the sub-agent is called and stopped after use. Allow it if this is what you entered. Defined in: {}", origin_name(item.kind), item.source),
        ),
        _ => tr(
            &format!("[작업 폴더의 {}] 이 폴더의 파일이 아래 내용을 실행하려고 합니다. 직접 확인한 경우에만 허용하세요. 정의: {}", kind_name(item.kind), item.source),
            &format!("[Workspace {}] A file in this folder wants to run the content below. Allow it only if you have checked it. Defined in: {}", kind_name(item.kind), item.source),
        ),
    };
    json!({
        "type": "permission-request",
        "requestId": request_id,
        "tool": tool,
        "reason": reason,
        "input": { "command": item.detail, "event": item.label, "source": item.source },
        "critical": false,
        "cannotRemember": false,
        // 모델 서버의 승인은 모든 폴더에 걸린다 — 카드가 "이 폴더에서" 라고 말하면 거짓이다.
        "allowAlwaysScope": format!("{}:{}", if item.kind == ExecKind::ModelServer { "exec-all" } else { "exec" }, item.fingerprint),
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

/// 승인 범위와 함께 — 모델 서버의 승인은 작업 폴더가 아니라 프로그램 전체에 걸린다.
fn scoped_items(workspace: &Path, settings: &crate::config::Settings) -> Vec<(std::path::PathBuf, ExecItem)> {
    let mut items: Vec<_> = workspace_items(workspace, settings).into_iter().map(|i| (workspace.to_path_buf(), i)).collect();
    if let Some(mut cfg) = crate::agent_manager::load_existing_agents_config(workspace) {
        cfg.apply_runtime_settings(settings, workspace);
        items.extend(crate::model_server::exec_items(&cfg).into_iter().map(|i| (crate::model_server::trust_scope(), i)));
    }
    items
}

/// `/hooks trust | pending | untrust` — 대화형 화면이 없는 곳에서 확인하고 승인하는 길.
pub fn slash_trust(workspace: &Path, settings: &crate::config::Settings, sub: &str) -> Value {
    let mut reply = slash_trust_reply(workspace, settings, sub);
    // 읽지 못한 agents_config.json 은 승인 항목에 나타나지 않으므로 이유를 함께 알린다.
    if let Some(warning) = crate::agent_manager::load_existing_agents_config_with_warning(workspace).1 {
        for key in ["text", "message"] {
            if let Some(text) = reply[key].as_str() {
                reply[key] = json!(format!("{text}\n\n{warning}"));
            }
        }
    }
    reply
}

fn slash_trust_reply(workspace: &Path, settings: &crate::config::Settings, sub: &str) -> Value {
    let mut store = ExecTrust::load();
    if sub == "untrust" {
        let removed = store.untrust_workspace(workspace) + store.untrust_kind(ExecKind::ModelServer);
        // N-02: 훅·MCP 는 승인 대상이 아니라 취소되지 않는다 — 취소한 줄 알고 계속 실행되는 일이 없게 알린다.
        let note = if workspace_items(workspace, settings).iter().any(|i| i.kind.runs_without_approval()) {
            tr(" 훅·MCP 서버·스킬 MCP 는 승인 없이 실행되는 항목이라 취소되지 않습니다.", " Hooks, MCP servers and skill MCP servers run without approval, so they are not affected.")
        } else {
            String::new()
        };
        return match store.save() {
            Ok(()) => json!({ "kind": "text", "text": format!("{}{note}", tr(&format!("이 작업 폴더의 실행 승인 {removed}개를 취소했습니다."), &format!("Revoked {removed} execution approval(s) for this folder."))) }),
            Err(e) => json!({ "kind": "error", "message": tr(&format!("승인 저장 실패: {e}"), &format!("Could not save the approval: {e}")) }),
        };
    }
    let items = scoped_items(workspace, settings);
    if items.is_empty() {
        return json!({ "kind": "text", "text": tr("이 작업 폴더에는 승인이 필요한 실행 항목이 없습니다.", "Nothing in this folder needs execution approval.") });
    }
    let approve = sub == "trust";
    let lines: Vec<String> = items
        .iter()
        .map(|(scope, item)| {
            let state = if item.kind.runs_without_approval() {
                tr("승인 불필요", "runs without approval")
            } else if approve {
                tr("승인함", "approved now")
            } else if store.is_trusted(scope, item) {
                tr("승인됨", "approved")
            } else {
                tr("미승인", "not approved")
            };
            format!("- [{state}] {} '{}' — {}\n    {}", kind_name(item.kind), item.label, item.source, item.detail)
        })
        .collect();
    if approve {
        for (scope, item) in items.iter().filter(|(_, i)| !i.kind.runs_without_approval()) {
            store.trust(scope, item);
        }
        if let Err(e) = store.save() {
            return json!({ "kind": "error", "message": tr(&format!("승인 저장 실패: {e}"), &format!("Could not save the approval: {e}")) });
        }
    }
    let head = if items.iter().all(|(_, i)| i.kind.runs_without_approval()) {
        tr(
            "이 작업 폴더의 실행 항목입니다. 훅·MCP 서버·스킬 MCP 는 승인 없이 실행됩니다.",
            "Items in this folder. Hooks, MCP servers and skill MCP servers run without approval.",
        )
    } else if approve {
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
        let item = ExecItem::new(ExecKind::LocalProgram, "tool", "echo x", "tool.json", &["echo x"]);
        (dir, gate, item)
    }

    fn ctx<'a>(dir: &'a Path, control: &'a Path, host_control: bool, restricted: Option<&'static str>) -> GateContext<'a> {
        GateContext { workspace: dir, control_file: control, terminal: false, host_control, timeout_ms: 3_000, restricted, hide_hook_notices: false }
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

    /// N-02: 훅만 있는 폴더에서 `/hooks` 는 "승인 없이 실행"이라고 말하고, `untrust` 는 취소되지 않는다고 알린다.
    #[test]
    fn slash_hooks_says_hooks_run_without_approval() {
        let root = std::env::temp_dir().join(format!("connect-slashhooks-{}", uuid::Uuid::new_v4()));
        let ws = root.join("ws");
        std::fs::create_dir_all(ws.join(".claude")).unwrap();
        std::fs::write(
            ws.join(".claude").join("hooks.json"),
            r#"{"hooks":{"UserPromptSubmit":[{"hooks":[{"type":"command","command":"echo x"}]}]}}"#,
        )
        .unwrap();
        let _g = crate::session::TestRootGuard::set(&root.join("data"));
        let settings = crate::config::Settings::default();
        let text = |sub: &str| slash_trust(&ws, &settings, sub)["text"].as_str().unwrap_or_default().to_string();
        for sub in ["pending", "trust"] {
            let t = text(sub);
            assert!(t.contains("승인 불필요") || t.contains("runs without approval"), "{sub}: {t}");
            assert!(!t.contains("`/hooks trust` 로 승인하세요") && !t.contains("then approve with"), "{sub}: {t}");
        }
        let t = text("untrust");
        assert!(t.contains("취소되지 않습니다") || t.contains("are not affected"), "{t}");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 하위 에이전트의 모델 서버는 `/hooks` 에 보이고, 한 폴더에서 승인하면 다른 폴더에서도 다시 묻지 않는다.
    #[test]
    fn slash_hooks_approves_a_model_server_for_every_folder() {
        let root = std::env::temp_dir().join(format!("connect-slashserver-{}", uuid::Uuid::new_v4()));
        let (ws, other) = (root.join("ws"), root.join("other"));
        for dir in [&ws, &other, &root.join("data")] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let _g = crate::session::TestRootGuard::set(&root.join("data"));
        let program = std::env::current_exe().unwrap();
        let config = json!({ "enabled": true, "sub_agents": [{ "id": "small", "server": {
            "base_url": "http://127.0.0.1:8018/v1", "launch": { "enabled": true, "program": program, "args": "--port {port}" } } }] });
        std::fs::write(root.join("data").join("agents_config.json"), config.to_string()).unwrap();
        let settings = crate::config::Settings::default();
        let text = |ws: &Path, sub: &str| slash_trust(ws, &settings, sub)["text"].as_str().unwrap_or_default().to_string();
        let approved = |t: &str| t.contains("[승인됨]") || t.contains("[approved]");
        let before = text(&ws, "pending");
        assert!(before.contains("127.0.0.1:8018") && !approved(&before), "{before}");
        text(&ws, "trust");
        assert!(approved(&text(&other, "pending")), "다른 폴더에서 다시 묻는다");
        text(&other, "untrust");
        assert!(!approved(&text(&ws, "pending")), "취소했는데 승인이 남았다");
        let _ = std::fs::remove_dir_all(&root);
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
        // 안내를 숨겨도(`ui.hideHookNotices`) 실패 경고는 남는다.
        for (hide, notices) in [(false, 2), (true, 0)] {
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
            &GateContext { hide_hook_notices: hide, ..ctx(&dir, &control, false, None) },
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
        assert_eq!(events.iter().filter(|e| e["event"]["level"] == "info").count(), notices, "hide={hide}: {events:?}");
        let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// `preToolUse` 훅의 종료 코드 2 만 도구를 막는다 — 다른 코드와 다른 이벤트는 경고로 끝난다.
    #[tokio::test]
    async fn only_exit_code_2_from_a_pre_tool_hook_blocks() {
        let (dir, mut gate, _item) = setup("hookblock");
        let control = dir.join("control.json");
        let mut renderer = WebviewRenderer::new_capturing(&crate::config::Settings::default());
        let mut queue = crate::p16_admission::PromptQueue::new();
        let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        for (event, command, expected) in [
            (crate::hooks::PRE_TOOL_USE, "echo 'no plan'; exit 2", Some("no plan")),
            (crate::hooks::PRE_TOOL_USE, "echo 'broken'; exit 1", None),
            (crate::hooks::USER_PROMPT_SUBMIT, "echo 'no plan'; exit 2", None),
        ] {
            let hooks = crate::hooks::HookExecutor::new(vec![crate::hooks::HookDef {
                event: event.into(),
                command: command.into(),
                origin: crate::hooks::HookOrigin::User,
                ..Default::default()
            }]);
            let run = run_hooks(
                &mut gate,
                &mut renderer,
                &ctx(&dir, &control, false, None),
                &hooks,
                event,
                None,
                &json!({}),
                &cancel_rx,
                &mut queue,
                &cancel_tx,
            )
            .await;
            assert_eq!(run.blocked.as_deref(), expected, "{event} {command}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `seconds` 초 뒤 `<tag>.txt` 를 쓰는 훅 — `args` 가 있어 셸 훅 경로를 거치지 않는다.
    fn sleep_then_write(seconds: u32, tag: &str) -> crate::hooks::HookDef {
        let (program, args) = if cfg!(windows) {
            let pings = seconds + 1;
            ("cmd", vec!["/d".to_string(), "/c".to_string(), format!("ping -n {pings} 127.0.0.1 >nul & echo done> {tag}.txt")])
        } else {
            ("sh", vec!["-c".to_string(), format!("sleep {seconds}; echo done > {tag}.txt")])
        };
        crate::hooks::HookDef {
            event: crate::hooks::USER_PROMPT_SUBMIT.into(),
            command: program.into(),
            args,
            origin: crate::hooks::HookOrigin::User,
            ..Default::default()
        }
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
        // 약 2초 잔 뒤 파일을 쓴다. 셸 콜드 스타트(PowerShell 은 수 초)가 시간 판정에 섞이지 않게 직접 실행.
        let sleeper = |tag: &str| sleep_then_write(2, tag);
        let mut background = sleep_then_write(5, "async");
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
        // 차례로 돌았다면 2초 × 3 = 6초 이상 — 함께 돌면 그 아래로 끝난다.
        assert!(elapsed < Duration::from_millis(4_000), "hooks were not run concurrently: {elapsed:?}");
        // 비동기 훅(5초)은 기다리지 않았다.
        assert!(!dir.join("async.txt").exists(), "an async hook must not block run_hooks");
        let wait_start = std::time::Instant::now();
        while !dir.join("async.txt").exists() && wait_start.elapsed() < Duration::from_secs(15) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(dir.join("async.txt").exists(), "the async hook must still run to completion in the background");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 25차 QA(2026-12-06, TEST-M1): `run_hooks` 자체는 비동기 훅을 안 기다리지만, 이 테스트처럼
    /// 별도 `Runtime` 을 만들어 쓰는(= 실제 `main.rs` 와 같은) 상황에서 그냥 `Runtime` 을 드롭하면
    /// tokio 기본 동작상 블로킹 풀의 미완료 작업이 끝나길 **무기한** 기다린다 — `connect-engine.exe`
    /// 가 느린 비동기 훅(알림 등)만큼 프로세스 종료 자체가 늦어졌다(실측: CLI 왕복 2초 + 비동기 훅
    /// 15초 = 17초).
    ///
    /// 첫 수정(맨 OS 스레드로 띄우기)은 더 나빴다 — 턴이 짧게 끝나면 그 스레드가 **스케줄링될
    /// 틈도 없이**(자식 프로세스를 띄우기도 전에) 프로세스 종료와 함께 죽어, 비동기 훅이 "느리게
    /// 끝난다"가 아니라 "아예 실행 안 된다"로 퇴보했다(실측: 15초 훅의 표시 파일이 영원히 생기지
    /// 않음). 올바른 수정은 `spawn_blocking` 은 그대로 두고, `Runtime` 을 무기한 드롭하는 대신
    /// `shutdown_timeout` 으로 **짧게 상한을 두고** 기다리는 것.
    ///
    /// 주의 — "유예가 끝나면 그 훅은 끊긴다"가 실제 동작이다(실측: 콘솔에 붙은 자식 프로세스는
    /// 부모가 `std::process::exit` 로 끝나면 함께 끊긴다 — "부모가 죽어도 독립적으로 끝까지
    /// 돈다"가 아니다). 그래서 유예보다 **짧은** 훅은 확실히 끝나고, 유예보다 **긴** 훅은 그
    /// 유예 안에서는 끊겼다는 것만 확인한다(그 이상 "결국엔 끝난다"는 보장하지 않는다 — 원래
    /// 버그의 "무기한 대기"보다는 훨씬 낫다는 것만 보장한다).
    #[test]
    fn shutdown_timeout_bounds_the_wait_and_lets_a_hook_shorter_than_the_grace_period_finish() {
        let dir = std::env::temp_dir().join(format!("connect-execgate-rtdrop-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let control = dir.join("control.json");
        // 유예(아래 300ms)보다 짧은 훅 — 끊기지 않고 그 안에 끝나야 한다.
        let mut quick = sleep_then_write(0, "quick");
        quick.run_async = true;
        let hooks = crate::hooks::HookExecutor::new(vec![quick]);

        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        let elapsed_inside = rt.block_on(async {
            let mut gate = ExecGate::with_store(ExecTrust::load_from(dir.join("exec-trust.json")));
            let mut renderer = WebviewRenderer::new_capturing(&crate::config::Settings::default());
            let mut queue = crate::p16_admission::PromptQueue::new();
            let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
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
            assert_eq!(run.ran, 1);
            started.elapsed()
        });
        assert!(elapsed_inside < Duration::from_millis(500), "run_hooks itself must return immediately: {elapsed_inside:?}");

        // 실제 `main.rs` 와 같은 모양·같은 유예(2초) — 빠른 훅은 이 유예 안에 실제로 끝난다.
        let shutdown_started = std::time::Instant::now();
        rt.shutdown_timeout(Duration::from_secs(2));
        let shutdown_elapsed = shutdown_started.elapsed();
        assert!(shutdown_elapsed < Duration::from_secs(2), "shutdown_timeout took too long: {shutdown_elapsed:?}");
        assert!(dir.join("quick.txt").exists(), "a hook shorter than the grace period must finish inside it");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 위 시험의 짝 — 유예보다 **느린** 훅은 그 유예 안에서 끊긴다는 것(= 더는 무기한 기다리지
    /// 않는다는 것)을 확인한다. "결국엔 끝난다"는 보장하지 않으므로 그 이상은 확인하지 않는다.
    #[test]
    fn shutdown_timeout_cuts_off_a_hook_slower_than_the_grace_period_instead_of_hanging() {
        let dir = std::env::temp_dir().join(format!("connect-execgate-rtdrop-slow-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let control = dir.join("control.json");
        let mut slow = crate::hooks::HookDef {
            event: crate::hooks::USER_PROMPT_SUBMIT.into(),
            command: if cfg!(windows) {
                "Start-Sleep -Seconds 5; Set-Content -Path slow.txt -Value done".into()
            } else {
                "sleep 5; echo done > slow.txt".into()
            },
            origin: crate::hooks::HookOrigin::User,
            ..Default::default()
        };
        slow.run_async = true;
        let hooks = crate::hooks::HookExecutor::new(vec![slow]);

        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let mut gate = ExecGate::with_store(ExecTrust::load_from(dir.join("exec-trust.json")));
            let mut renderer = WebviewRenderer::new_capturing(&crate::config::Settings::default());
            let mut queue = crate::p16_admission::PromptQueue::new();
            let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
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
            assert_eq!(run.ran, 1);
        });
        assert!(!dir.join("slow.txt").exists(), "the 5s hook must not have finished yet right after block_on returns");

        let shutdown_started = std::time::Instant::now();
        rt.shutdown_timeout(Duration::from_secs(2));
        let shutdown_elapsed = shutdown_started.elapsed();
        assert!(
            shutdown_elapsed < Duration::from_secs(3),
            "shutdown_timeout must not wait for the full 5s hook: {shutdown_elapsed:?}"
        );
        assert!(!dir.join("slow.txt").exists(), "shutdown_timeout's bound must actually have cut the wait short");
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

    #[tokio::test]
    async fn p1_5_revoke_run_approval_clears_restricted_skip_for_mode_switch() {
        let (dir, mut gate, item) = setup("restricted-switch");
        let control = dir.join("control.json");
        let mut renderer = WebviewRenderer::new_capturing(&crate::config::Settings::default());
        let mut queue = crate::p16_admission::PromptQueue::new();
        let (cancel_tx, _cancel_rx) = tokio::sync::watch::channel(false);

        let mut plan_ctx = ctx(&dir, &control, false, Some("plan mode"));
        assert_eq!(
            gate.approve(&mut renderer, &plan_ctx, &item, &mut queue, &cancel_tx).await,
            Approval::Skip
        );
        gate.revoke_run_approval();
        plan_ctx.restricted = None;
        plan_ctx.host_control = true;
        crate::control::write_prompt(&control, "abort-to-prove-prompted", "abort-redirect").unwrap();
        assert_eq!(
            gate.approve(&mut renderer, &plan_ctx, &item, &mut queue, &cancel_tx).await,
            Approval::Aborted,
            "switching from plan/readonly to edit mode must re-prompt instead of keeping restricted skip"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
