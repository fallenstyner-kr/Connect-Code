//! 에이전트 실행 루프 — 원본 `src/engine/runtime/RuntimeController.ts` 의 핵심.
//!
//! `run` 명령: 프롬프트를 받아 프로바이더 턴을 돌리고, 도구 호출은 권한을 확인한 뒤
//! 실행해서 결과로 되돌린다. 조종 파일(inbox)을 250ms마다 폴링해 승인 · 질문 응답 ·
//! 후속 프롬프트 · 중지를 받는다. 출력은 `WebviewRenderer` 로 웹뷰 프로토콜.
//!
//! 실행 단위:
//!   1. 프롬프트(인자 · 파일 · 조종 큐)를 꺼낸다.
//!   2. 프로바이더 턴: 텍스트 답이면 끝, 도구 호출이면 권한 → 실행 → 결과로 재투입.
//!   3. 조종 파일에서 `abort-redirect` 가 오면 그 텍스트로 다음 턴을 시작한다.
//!   4. `maxIterations` 도달이면 `max-iterations` 으로 끝난다.

use crate::compact::ContextCompactor;
use crate::config::Settings;
use crate::control;
use crate::gate::ToolOutputGate;
use crate::hooks::HookExecutor;
use crate::journal::EventJournal;
use crate::mcp::McpManager;
use crate::provider::{Provider, ToolCall};
use crate::session;
use crate::tools::{self, ToolExecutor};
use crate::undo::UndoManager;
use crate::verify::CompletionVerifier;
use crate::webview::WebviewRenderer;
use serde_json::{json, Value};
use std::path::Path;
use std::time::Duration;

/// 실행이 오류로 끝났는가 — `main` 이 종료 코드를 정할 때 읽는다 (QA BUG-004).
/// 사유는 이미 stdout 이벤트로 나갔으므로 stderr 에 다시 쓰지 않는다.
pub static RUN_FAILED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// 서버가 `--model` 과 다른 모델로 응답했고 `--allow-unlisted-model` 이 꺼져 있으면 exit 2 (QA).
pub static RUN_MODEL_MISMATCH: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

const POLL_MS: u64 = 250;
const CARD_WAIT_MS: u64 = 300_000;

/// `--prompt-file` 인자를 검증(절대 경로 · 비심볼릭링크 · 일반 파일 · <=64MB · BOM/UTF-16 디코딩 · 비어 있지 않음)하고 읽는다.
pub fn validate_and_read_prompt_file(p: &Path) -> Result<String, String> {
    if p.as_os_str().is_empty() || !p.is_absolute() {
        return Err(format!("--prompt-file requires an absolute file path: {}", p.display()));
    }
    let meta = std::fs::symlink_metadata(p)
        .map_err(|e| format!("cannot read prompt file {}: {e}", p.display()))?;
    if meta.file_type().is_symlink() {
        return Err(format!("--prompt-file cannot be a symbolic link: {}", p.display()));
    }
    if !meta.is_file() {
        return Err(format!("--prompt-file is not a regular file: {}", p.display()));
    }
    if meta.len() > 64 * 1024 * 1024 {
        return Err(format!("--prompt-file exceeds 64 MB limit: {}", p.display()));
    }
    let bytes = std::fs::read(p)
        .map_err(|e| format!("cannot read prompt file {}: {e}", p.display()))?;
    let text = crate::tools::decode_file_bytes(&bytes)
        .map(|s| s.trim_start_matches('\u{feff}').to_string())
        .map_err(|e| format!("cannot read prompt file {}: {e}", p.display()))?;
    if text.trim().is_empty() {
        return Err(format!("no prompt to send — prompt file was empty: {}", p.display()));
    }
    Ok(text)
}

/// 요청 모델과 서버 응답 모델의 등가성 비교 (대소문자 무시 및 `:latest` 기본 태그 허용).
pub fn models_equivalent(requested: &str, served: &str) -> bool {
    let r = requested.trim().to_ascii_lowercase();
    let s = served.trim().to_ascii_lowercase();
    if r.is_empty() || s.is_empty() || r == s {
        return true;
    }
    let rn = r.strip_suffix(":latest").unwrap_or(&r);
    let sn = s.strip_suffix(":latest").unwrap_or(&s);
    r == sn || s == rn
}

/// `run` 명령.
pub async fn run_command(args: &crate::args::CliArgs) -> anyhow::Result<()> {
    RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
    RUN_MODEL_MISMATCH.store(false, std::sync::atomic::Ordering::SeqCst);
    let mut settings = Settings::load(&args.config)?;
    settings.apply_cli(args);

    // BUG-009: 명시된 --cwd 경로가 실제로 존재하지 않으면 즉시 오류로 알린다.
    if let Some(explicit_cwd) = &args.cwd {
        if !explicit_cwd.is_dir() {
            anyhow::bail!("작업 폴더를 찾을 수 없습니다: {}", explicit_cwd.display());
        }
    }
    let cwd = session::effective_cwd(&args.cwd);
    let _ = std::fs::create_dir_all(&cwd);

    let session_file = args
        .session
        .clone()
        .unwrap_or_else(|| session::default_session_file(&args.cwd));
    let control_file = args
        .control_file
        .clone()
        .unwrap_or_else(|| session_file.with_file_name("control.json"));

    // 실행 시작 직전에 낡은 조종을 지운다 — 원본 `ClearStale`.
    control::clear_stale(&control_file);

    // 모델이 비어 있는 상태로 실행되면 서버의 `/models` 목록을 조회해 프로필과 일치하거나 첫 번째 모델을 자동 선택한다.
    if settings.model.trim().is_empty() && !settings.base_url.starts_with("stub://") {
        let probe_provider = Provider::connect(&settings);
        if let Ok(models) = probe_provider.list_models().await {
            if !models.is_empty() {
                let active_prof = settings
                    .raw
                    .get("activeProfile")
                    .or_else(|| settings.raw.get("activeProfileId"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_lowercase();
                let chosen = if !active_prof.is_empty() {
                    models
                        .iter()
                        .find(|m| {
                            let ml = m.to_lowercase();
                            ml == active_prof
                                || ml.contains(&active_prof)
                                || active_prof.contains(&ml)
                        })
                        .cloned()
                        .unwrap_or_else(|| models[0].clone())
                } else {
                    models[0].clone()
                };
                settings.model = chosen;
            }
        }
    }

    crate::i18n::set_ui_language(settings.language, args.host_language.as_deref().unwrap_or(""));
    let mut renderer = WebviewRenderer::new(&settings, &args.host_language);
    // 원본 ttyRenderer — tty 모드에서 답은 stdout, 진행은 stderr.
    renderer.set_tty(args.output_format == "tty");
    renderer.set_json_mode(args.output_format == "json");
    let ids_aware = args.output_format == "webview";
    // 웹뷰 출력이면 첫 차례도 `streamStart.promptIds` 를 싣는다 (`--prompt-id` 없이 뜬 실행은 빈 배열).
    renderer.set_turn_prompt_ids(if ids_aware { Some(args.prompt_ids.clone()) } else { None });
    let mut provider = Provider::connect(&settings);
    // 원본 `persistedReasoning` — 세션 캐시의 이 (origin, 모델) 항목을 요청 조립 전에 로드한다.
    provider.load_persisted_echo(&session::reasoning_echo_records(&session_file));

    // 초기 프롬프트 (BUG-008/AGG-004: UTF-8/UTF-16LE/BE BOM 디코딩, BUG-010: `run -` 표준입력 파이프).
    let initial_prompt = match &args.prompt_file {
        Some(p) => validate_and_read_prompt_file(p).map_err(|e| anyhow::anyhow!("{e}"))?,
        None => match args.prompt.as_deref() {
            Some("-") => {
                use std::io::Read;
                let mut buf = String::new();
                std::io::stdin()
                    .read_to_string(&mut buf)
                    .map_err(|e| anyhow::anyhow!("cannot read prompt from stdin: {e}"))?;
                let cleaned = buf.trim_start_matches('\u{feff}').to_string();
                if cleaned.trim().is_empty() {
                    eprintln!("no prompt to send — standard input was empty");
                    std::process::exit(2);
                }
                cleaned
            }
            Some(s) => s.to_string(),
            None => String::new(),
        },
    };
    if initial_prompt.trim().is_empty() {
        anyhow::bail!("empty prompt");
    }

    let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);

    // 대화 이력 — 세션 파일에서 이 작업공간의 대화를 계속한다.
    let mut history: Vec<Value> = load_history(&session_file);
    // AGG-001: 동시 실행 프로세스 간 덮어쓰기 방지를 위해 이번 런에서 새로 추가된 메시지 시작점 추적.
    let mut saved_cursor = history.len();

    // 시스템 프롬프트 (L-12) — 도구 사용 규칙, 모드, 출력 언어, 작업 폴더 안내.
    let mut system_prompt = format!(
        "You are Connect Code, a private AI coding agent. You have access to tools for file operations, bash commands, web search, and more. Use them as needed to help the user.\n\n\
         Mode: {}\n\
         Permission mode: {}\n\
         Working directory: {}\n\
         Output language: {}",
        settings.mode.as_str(),
        settings.permission_mode.as_str(),
        cwd.display(),
        settings.output_language.as_str()
    );
    // AGENTS.md — 프로그램 규칙. RulesInjectorHook 로 주입 (`hooks.contextInjection.*` 상한 반영).
    // 세션 파일에는 저장하지 않고 매 실행 새로 읽는다(규칙 수정이 바로 반영).
    // **시스템 메시지는 하나로 합친다** — 채팅 템플릿이 "system 은 맨 앞 하나"만
    // 받는 서버(llama.cpp Jinja 등)는 둘째 system 에서 500 을 낸다 (QA BUG-001).
    let ctx_max_file = settings.raw_u64("hooks.contextInjection.maxCharsPerFile", 20_000) as usize;
    let ctx_max_total = settings.raw_u64("hooks.contextInjection.maxTotalChars", 80_000) as usize;
    let mut ctx_injected_chars = 0usize;
    if let Some(rules_msg) = crate::hooks::RulesInjectorHook::inject(&cwd) {
        if let Some(rules) = rules_msg["content"].as_str() {
            let cap = ctx_max_file.min(ctx_max_total.saturating_sub(ctx_injected_chars));
            let slice: String = rules.chars().take(cap).collect();
            ctx_injected_chars += slice.chars().count();
            system_prompt.push_str("\n\n");
            system_prompt.push_str(&slice);
        }
    }
    let inject_readme = settings.raw_bool(
        "hooks.contextInjection.injectReadme",
        settings.raw_bool("hooks.contextInjection.includeReadme", false),
    );
    if inject_readme && ctx_injected_chars < ctx_max_total {
        let readme_path = cwd.join("README.md");
        if let Ok(readme) = std::fs::read_to_string(&readme_path) {
            let cap = ctx_max_file.min(ctx_max_total.saturating_sub(ctx_injected_chars));
            let slice: String = readme.chars().take(cap).collect();
            if !slice.trim().is_empty() {
                system_prompt.push_str("\n\n[README.md]\n");
                system_prompt.push_str(&slice);
            }
        }
    }
    // Notepad/ProjectMemory — 원본 `MemoryContextHook`(userPromptSubmit, 상시 켜짐). 메모리가
    // 없으면 None 이므로 기본 동작은 그대로다. `--memory-log-disabled` (A-3) 이면 건너뛴다.
    // `memory.recall.maxInjectBytes` 상한을 적용한다.
    if !args.memory_log_disabled {
        if let Some(mem_msg) = crate::hooks::MemoryContextHook::inject(&cwd) {
            if let Some(mem) = mem_msg["content"].as_str() {
                let max_bytes = settings.raw_u64("memory.recall.maxInjectBytes", 16_000) as usize;
                let mem_slice = if mem.len() > max_bytes {
                    let mut end = max_bytes;
                    while end > 0 && !mem.is_char_boundary(end) {
                        end -= 1;
                    }
                    &mem[..end]
                } else {
                    mem
                };
                system_prompt.push_str("\n\n");
                system_prompt.push_str(mem_slice);
            }
        }
    }
    // Second Brain — `secondBrain.enabled` && `secondBrain.contextInjectEnabled` 둘 다 켜진 경우 관련 노트 주입.
    if settings.raw_bool("secondBrain.enabled", false)
        && settings.raw_bool("secondBrain.contextInjectEnabled", false)
    {
        if let Some(brain_msg) = crate::hooks::SecondBrainHooks::query_and_inject(&cwd, &initial_prompt) {
            if let Some(btxt) = brain_msg["content"].as_str() {
                system_prompt.push_str("\n\n");
                system_prompt.push_str(btxt);
            }
        }
    }
    // 활성화된 스킬 카탈로그 주입 (`skills.paths` + `.connect-code/skills`, `skills.disabled` 제외).
    // 활성 스킬이 하나도 없으면 시스템 프롬프트를 건드리지 않는다.
    let active_skills = crate::tools::build_active_skill_index(&cwd, Some(&settings));
    let skills_catalog = format_active_skills_catalog(active_skills.list());
    if !skills_catalog.is_empty() {
        system_prompt.push_str(&skills_catalog);
    }
    history.insert(0, json!({ "role": "system", "content": system_prompt }));
    let mut run_id = uuid::Uuid::new_v4().simple().to_string();

    // 실행 로그 — 원본 `RunExecutionLog`. `LOG/` (워크스페이스 루트) 에 JSONL.
    let mut exec_log = crate::exec_log::RunExecutionLog::open(&cwd, &run_id);
    exec_log.run_start(
        "cli",
        &json!({
            "engine": settings.engine.as_str(),
            "model": settings.model,
            "mode": settings.mode.as_str(),
            "permissionMode": settings.permission_mode.as_str(),
            "maxIterations": settings.max_iterations,
        }),
    );

    // G-24 (p11) — 원본 `createRuntimeEnvironment` 의 조립: OtelWrapper 하나를 런타임에
    // 붙이고 run 경계에서 span 을 남긴다 (필터·활성화 게이트는 래퍼 규칙).
    let mut telemetry = crate::p12_auth::OtelWrapper::new(&settings.raw);
    telemetry.record_span(
        "connect.runtime.run",
        &json!({
            "run_id": run_id,
            "mode": settings.mode.as_str(),
            "max_iterations": settings.max_iterations,
        }),
    );

    // 런타임 모듈 — 원본 engine-runtime 의 핵심을 실행 경로에 배선.
    let scope = format!("session:{run_id}");
    let mut executor = ToolExecutor::new(scope.clone()).with_settings(settings.clone());
    // 되돌리기 (Phase 4-4) — 엔진은 프롬프트마다 새로 뜨므로 이전 실행의
    // 체크포인트를 `.connect-code/undo.json` 에서 복원해 `/undo`·`/redo` 가 동작하게 한다.
    let mut undo = UndoManager::load(&cwd);
    let mut hooks = HookExecutor::load(&cwd);
    let journal_enabled = settings.raw_bool("contextStore.journal.enabled", true);
    let mut journal = EventJournal::load(&cwd);
    let gate_enabled = settings.raw_bool("toolOutput.gate.enabled", true);
    let gate_threshold = settings
        .raw_u64("hooks.toolOutputTruncator.maxOutputChars", 20_000)
        .max(1_000) as usize;
    let mut gate = ToolOutputGate::new(gate_threshold);
    // 실행 트레이스 — 원본 `ExecutionTrace`. MCP 브리지 호출 지점에서 단계를 남긴다
    // (`LOG/run-<id>.trace.jsonl`). 계측은 도구 실패를 만들지 않는다.
    let mut trace = crate::trace::ExecutionTrace::open(&cwd, &run_id);
    let compact_budget = settings
        .raw_u64("contextWindow.compactAtTokens", 0)
        .max(settings.raw_u64("contextWindow.maxTokens", 120_000) * 85 / 100)
        .max(8_000);
    let compactor = ContextCompactor::new(crate::compact::CompactConfig {
        budget_tokens: compact_budget,
        max_tool_result_chars: (gate_threshold / 4).clamp(1_000, 16_000),
    });
    // 창 크기 학습 (Phase 4-1) — 넘침에서 배운 창을 워크스페이스에 쌓는다.
    let mut window_registry = crate::p11_runtime::ContextWindowRegistry::load(&cwd);
    let window_key = crate::p11_runtime::WindowKey {
        profile_id: settings
            .raw_str("activeProfileId")
            .or_else(|| settings.raw_str("activeProfile"))
            .or_else(|| settings.raw_str("profile"))
            .unwrap_or("")
            .to_string(),
        engine: settings.engine.as_str().to_string(),
        effective_model: settings.model.clone(),
        provider_config_digest: crate::p11_runtime::provider_config_digest(
            settings.engine.as_str(),
            &settings.base_url,
            &settings.model,
        ),
    };
    // 플러그인 — 원본 createRuntimeEnvironment: 설정 경로에서 manifest 를 읽고
    // 도구를 레지스트리에 등록한다 (실행은 샌드박스로 라우팅).
    executor.register_plugin_tools(&cwd);

    let verifier = CompletionVerifier::from_settings(&settings.raw);
    let mut recovery = crate::recovery::RecoveryLedger::new();
    let mut retry_policy = crate::recovery::RetryPolicy::default();
    retry_policy.max_attempts = settings.raw_u64("retry.maxAttempts", retry_policy.max_attempts as u64).clamp(1, 99) as u32;
    let iteration_delay_ms = settings.raw_u64("runtime.iterationDelayMs", 0).min(60_000);
    let mut tool_call_counts: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
    // 스마트 라우팅 — 원본 `ProviderFactory.create` 의 게이트 (`smartRouter.enabled`) 와 같다:
    // 꺼져 있으면 라우터는 모델을 정하지 않는다 (그 밖에는 본문 바이트가 동일해야 한다).
    let smart_router_on = settings.raw["smartRouter"]["enabled"]
        .as_bool()
        .or_else(|| settings.raw["smartRouting"]["enabled"].as_bool())
        .unwrap_or(false);
    let mut smart_router = build_smart_router(&settings);
    let mut run_history = crate::run_history::RunHistory::load(&cwd);
    // 원본 `DriveRecoveryLedger` — 라우터가 후보를 넘긴 수를 여기에 남긴다
    // (원본 `ConversationRuntime.ts:3856` → `recordDriveRun`).
    let mut drive_ledger = crate::p17_recovery::DriveRecoveryLedger::new();
    let mut provider_attempts = 0u64;
    let mut trust = crate::trust::TrustStore::load(&cwd);
    // 이번 실행 동안 허용(`allowForRun`) — 프로세스 메모리에만 유지하며 디스크 `trust.json` 에 쓰지 않는다.
    let mut allow_for_run = false;
    // MCP — 지연 초기화: /undo · /redo · /plan-execute 등 슬래시 명령 전용 턴에서는 외부 MCP 서버를 기동하지 않고
    // 첫 실제 LLM 턴 진입 시에만 1회 연결해 도구 브리지를 등록한다.
    let mut mcp_opt: Option<McpManager> = None;
    let mut mcp_defs: Vec<Value> = Vec::new();

    // 대기열 — 조종 파일에서 온 후속 프롬프트 (L-05).
    // 원본 `PromptQueue` 를 그대로 쓴다: mode(queue · inject · abort-redirect) ·
    // 상한 1000 · 묶음 합성을 이 타입이 소유한다.
    let mut queue = crate::p16_admission::PromptQueue::new();
    queue.enqueue_ids(&initial_prompt, crate::p16_admission::QueuedPromptMode::Queue, None, false, args.prompt_ids.clone());
    // 승인·질문 대기소 — 원본 `PendingInteractions`. 중단 시 한 번에 해제한다.
    let mut pending = crate::p16_admission::PendingInteractions::new();
    // G-08 — 세션당 같은 항목 1회 (recall_deliveries).
    let mut delivered_recall: std::collections::HashSet<(String, String)> =
        std::collections::HashSet::new();
    // G-02 — ContextInjectionHook: 파일 도구 경로의 AGENTS.md 중복 주입 방지.
    let mut injected_context_paths: std::collections::HashSet<String> =
        std::collections::HashSet::new();

    let mut iterations = 0u32;
    let mut usage_input = 0u64;
    let mut usage_output = 0u64;
    let mut usage_estimate = 0u64;
    let mut run_ttft_ms: Option<u64> = None;
    let mut run_elapsed_ms: u64 = 0;
    let mut stop_reason = "completed".to_string();
    let mut final_text = String::new();
    let mut model_substituted: Option<(String, String)> = None;
    let mut aborted_text: Option<String> = None;
    let mut aborted_ids: Option<Vec<String>> = None;
    // 툴 루프 가드 — 원본 `ConversationRuntime` 의 동일 fingerprint 반복 감지.
    // 같은 도구 호출 세트가 연속 3회면 무한 루프로 보고 중단.
    let mut last_tool_fp: Option<String> = None;
    let mut tool_fp_streak = 0u32;
    const TOOL_LOOP_LIMIT: u32 = 3;
    // plan(진행) 이벤트 중복 제거 — 원본 `ttyRenderer`(터미널 렌더러).
    let mut plan_dedup = crate::tty::PlanDeduper::new();

    'daemon_session: loop {
    'outer: while let Some((prompt, prompt_ids)) = next_prompt(&mut queue) {
        if ids_aware {
            renderer.set_turn_prompt_ids(Some(prompt_ids));
        }
        // 되돌리기 체크포인트 (Phase 4-4) — 프롬프트 단위로 연다. 이게 없으면
        // `record_before` 이 기록할 체크포인트를 못 찾아서 `/undo` 가 되감을 것이 없다.
        let checkpoint_id = undo.start_prompt();
        // abort-redirect 로 온 텍스트는 다음 턴의 맨 앞.
        let prompt = match aborted_text.take() {
            Some(t) if !t.trim().is_empty() => format!("{t}\n{prompt}"),
            _ => prompt,
        };
        run_history.start(&run_id, &prompt);

        // slash command 워크플로 — /plan-execute · /goal · /ultrawork.
        // 목적 텍스트도 함께 뽑는다 (L-15) — 접두를 뺀 나머지를 분해 입력으로 쓴다.
        if let Some((workflow, objective)) =
            crate::slash::SlashCommandRegistry::new().parse_with_objective(&prompt)
        {
            // `/undo` · `/redo` 는 이 턴에서 파일을 바꾸지 않는다 — 방금 연 **빈**
            // 체크포인트가 되돌림 대상에 끼지 않게 먼저 지운다 (순서 중요:
            // `rewind_last` 는 마지막 체크포인트를 pop하므로 여기에 빈 것이 있으면
            // 되돌릴 것이 없는 상태로 끝난다).
            if matches!(workflow, "undo" | "redo") {
                undo.drop_last_checkpoint();
            }
            let result = run_workflow_with_settings(workflow, &objective, &cwd, &verifier, &provider, &mut undo, &settings).await;
            // plan(진행) 이벤트 중복 제거 — 같은 상태(지문)는 한 번만.
            // - 일반 워크플로: `ok: true/false` (boolean)
            // - multi-edit / ultrawork: `ok: <성공 수>`, `failed: <실패 수>` (numeric)
            // - OMC 카탈로그(/omc-agents · /hooks · /ccg · /skill): `kind: "text"` (성공) / `kind: "error"` (실패)
            let ok = result["ok"]
                .as_bool()
                .or_else(|| {
                    if result["ok"].is_u64() && result["failed"].is_u64() {
                        Some(
                            result["failed"].as_u64().unwrap_or(1) == 0
                                && result["ok"].as_u64().unwrap_or(0) > 0,
                        )
                    } else {
                        None
                    }
                })
                .or_else(|| result["kind"].as_str().map(|k| k != "error"))
                .unwrap_or(false);
            let status = if ok { "completed" } else { "failed" };
            // BUG-007: 슬래시 워크플로가 실패했는데 최종 summary 가 success: true 로 나가지 않게 한다.
            if !ok {
                stop_reason = "workflow-failed".to_string();
            }
            let fp = format!("{workflow}|{status}|{}", result.to_string());
            if plan_dedup.should_show(&fp) {
                renderer.event(&json!({
                    "type": "progress",
                    "event": {
                        "taskId": run_id,
                        "stage": workflow,
                        "title": format!("/{} 실행 결과", workflow),
                        "status": status,
                        "result": result,
                    },
                }));
            }
            journal.record(
                crate::journal::RULE,
                &format!("workflow /{}: {}", workflow, result["ok"]),
                iterations,
            );
            history.push(json!({
                "role": "assistant",
                "content": format!("/{}/ 실행 결과: {}", workflow, result.to_string())
            }));
            continue;
        }

        // 지연 MCP 초기화 전에 웹뷰에 즉시 streamStart 를 알려 UI가 대기 상태로 보이지 않게 한다.
        renderer.ensure_started();

        // 지연 MCP 초기화 — 슬래시 명령어 분기를 통과한 첫 실제 LLM 턴에서만 1회 연결한다.
        let mcp = mcp_opt.get_or_insert_with(|| {
            let mut m = McpManager::from_settings_and_workspace(&settings.raw, &cwd);
            let mcp_names: Vec<String> = m.configs().iter().map(|c| c.name.clone()).collect();
            for name in mcp_names {
                if let Ok(()) = m.connect(&name, &cwd) {
                    if let Some(lc) = m.lifecycles.get(&name) {
                        for t in &lc.tools {
                            mcp_defs.push(crate::mcp::bridge_definition(&name, t));
                        }
                        let _ = executor.register_mcp(&name, &lc.tools);
                    }
                }
            }
            m
        });

        // Claude Code 커스텀 슬래시 커맨드(.claude/commands/*.md · 플러그인 commands/*.md) 전개.
        let prompt = if let Some((cmd, expanded)) =
            crate::claude_compat::expand_claude_command(&prompt, &cwd, None)
        {
            journal.record(
                crate::journal::RULE,
                &format!("claude-command /{} ({})", cmd.name, cmd.source),
                iterations,
            );
            expanded
        } else {
            prompt
        };

        // G-08 (p9) — 회상 (원본 `TurnRecall.buildTurnRecall`): 압축이 있었던 세션의
        // 새 실제 사용자 턴에서만. 게이트 `contextStore.recall.onTurn` (기본 꺼짐).
        if let Some(block) =
            turn_recall_block(&journal, &settings, &prompt, &mut delivered_recall)
        {
            history.push(json!({ "role": "user", "content": block }));
        }

        // 멀티에이전트 관리 모드 — 메인 에이전트 커스터마이징(`role`·`skills`·`mcp_bindings`·`system_prompt`)
        // 및 활성 서브 에이전트 오케스트레이션을 주입. 비활성·미설정 시 기존 단일 에이전트 동작과 100% 동일(zero-regression).
        let existing_am_cfg = crate::agent_manager::load_existing_agents_config(&cwd);
        if let Some(ref cfg) = existing_am_cfg {
            if cfg.enabled && (cfg.has_active_sub_agents() || cfg.has_main_agent_customizations()) {
                let appendix = crate::agent_manager::build_main_agent_system_appendix(cfg, &cwd);
                if !appendix.is_empty() {
                    if let Some(sys) = history.first_mut().filter(|m| m["role"] == "system") {
                        let existing = sys["content"].as_str().unwrap_or("");
                        let marker = "[Main Agent Orchestrator Prompt]";
                        if !existing.contains(marker) {
                            sys["content"] = json!(format!("{existing}\n\n{marker}\n{appendix}"));
                        }
                    }
                }
            }
        }
        let am_cfg = existing_am_cfg.filter(|c| c.has_active_sub_agents());
        let am_scheduler = am_cfg
            .as_ref()
            .map(crate::agent_manager::HostExecutionScheduler::from_config);
        let mut am_parallel_handle: Option<
            tokio::task::JoinHandle<Vec<crate::agent_manager::SubAgentResult>>,
        > = None;
        let mut effective_prompt = prompt.clone();
        if let (Some(cfg), Some(sched)) = (&am_cfg, &am_scheduler) {
            // 메인 에이전트 개별 서버 설정이 지정돼 있고 스텁 테스트가 아니면 프로바이더에 반영.
            if !settings.base_url.starts_with("stub://")
                && !cfg.main_agent.server.base_url.trim().is_empty()
            {
                let mut ms = settings.clone();
                ms.base_url = cfg.main_agent.server.base_url.trim().to_string();
                if !cfg.main_agent.server.model_id.trim().is_empty() {
                    ms.model = cfg.main_agent.server.model_id.trim().to_string();
                }
                if let Some(k) = crate::agent_manager::resolve_api_key(&cfg.main_agent.server.api_key_ref, &cwd) {
                    ms.api_key = Some(k);
                }
                ms.temperature = cfg.main_agent.server.temperature;
                ms.top_p = Some(cfg.main_agent.server.top_p);
                ms.max_tokens = cfg.main_agent.server.max_tokens.max(128);
                ms.request_timeout_ms = cfg.main_agent.server.timeout_sec.max(5) * 1000;
                if cfg.main_agent.server.provider_type == "anthropic" {
                    ms.engine = crate::config::EngineId::Anthropic;
                } else {
                    ms.engine = crate::config::EngineId::OpenaiCompat;
                }
                provider = Provider::connect(&ms);
                provider.load_persisted_echo(&session::reasoning_echo_records(&session_file));
            }
            renderer.event(&json!({
                "type": "agentStatus",
                "agentId": cfg.main_agent.id,
                "name": cfg.main_agent.name,
                "stage": "ORCHESTRATE",
                "status": "running",
                "message": crate::i18n::tr("오케스트레이터 실행 시작", "Orchestration started"),
            }));
            // 1) ALWAYS_ON (PRE_PROCESS) — 메인 LLM 호출 전 선행 실행.
            let pre_results = crate::agent_manager::run_stage_sub_agents(
                crate::agent_manager::ExecutionStage::PreProcess,
                cfg,
                &prompt,
                "",
                None,
                &cwd,
                sched,
                |st| {
                    renderer.event(&json!({
                        "type": "agentStatus",
                        "agentId": st.agent_id,
                        "name": st.name,
                        "stage": st.stage,
                        "status": st.status,
                        "latencyMs": st.latency_ms,
                        "message": st.message,
                        "a2aTaskId": st.a2a_task_id,
                        "a2aState": st.a2a_state,
                        "protocol": st.protocol,
                    }));
                },
            )
            .await;
            // 폴백이 꺼진(`fallback_to_main_on_sub_error=false`) 필수 서브의 실패는 요청을 중단한다.
            if let Some(msg) = crate::agent_manager::required_failure(&pre_results) {
                renderer.event(&json!({
                    "type": "error",
                    "event": { "message": msg, "level": "error" },
                }));
                final_text = msg;
                stop_reason = "sub-agent-failed".to_string();
                break 'outer;
            }
            if !pre_results.is_empty() {
                let mut pre_blocks = Vec::new();
                for r in &pre_results {
                    if r.ok && !r.output.trim().is_empty() {
                        pre_blocks.push(format!(
                            "### [PRE_PROCESS] {} ({})\n{}",
                            r.name,
                            r.agent_id,
                            r.output.trim()
                        ));
                    } else if !r.ok {
                        let err_msg = r.error.clone().unwrap_or_else(|| crate::i18n::tr("오류", "Error"));
                        if r.fallback_used {
                            pre_blocks.push(format!(
                                "### [Sub-Agent Fallback Notice: {} ({}) failed — {err_msg}] The main agent must handle this part directly.",
                                r.name, r.agent_id
                            ));
                        } else {
                            pre_blocks.push(format!(
                                "### [PRE_PROCESS Error] {} ({}): {err_msg}",
                                r.name, r.agent_id
                            ));
                        }
                    }
                }
                if !pre_blocks.is_empty() {
                    effective_prompt = format!(
                        "{}\n\n[Sub-Agent Pre-Process Results]\n{}",
                        prompt,
                        pre_blocks.join("\n\n")
                    );
                }
            }
            // 2) ALWAYS_ON (PARALLEL) — 메인 턴과 동시 백그라운드 실행.
            let parallel_subs: Vec<&crate::agent_manager::SubAgentConfig> = cfg
                .sub_agents
                .iter()
                .filter(|s| {
                    s.execution_mode == crate::agent_manager::ExecutionMode::AlwaysOn
                        && s.execution_stage == crate::agent_manager::ExecutionStage::Parallel
                })
                .collect();
            if !parallel_subs.is_empty() {
                for sub in parallel_subs {
                    renderer.event(&json!({
                        "type": "agentStatus",
                        "agentId": sub.id,
                        "name": sub.name,
                        "stage": "PARALLEL",
                        "status": "running",
                        "message": crate::i18n::tr(&format!("병렬 실행 중 ({})", sub.server.model_id), &format!("Running in parallel ({})", sub.server.model_id)),
                    }));
                }
                let cfg_bg = cfg.clone();
                let prompt_bg = prompt.clone();
                let cwd_bg = cwd.clone();
                let sched_bg = sched.clone();
                am_parallel_handle = Some(tokio::spawn(async move {
                    crate::agent_manager::run_stage_sub_agents(
                        crate::agent_manager::ExecutionStage::Parallel,
                        &cfg_bg,
                        &prompt_bg,
                        "",
                        None,
                        &cwd_bg,
                        &sched_bg,
                        |_| {},
                    )
                    .await
                }));
            }
        }

        history.push(json!({ "role": "user", "content": effective_prompt }));

        // userPromptSubmit 훅 — 원본 `hooks` 의 라이프사이클.
        let hook_out = hooks.run(
            crate::hooks::USER_PROMPT_SUBMIT,
            &json!({ "prompt": prompt }),
            &cwd,
        );
        if !hook_out.is_empty() {
            journal.record(
                crate::journal::USER_DECISION,
                &format!("hooks: {} hook(s) ran for prompt", hook_out.len()),
                iterations,
            );
        }

        // 한 프롬프트의 턴 루프.
        let mut turn_text = String::new();
        let mut tool_fp_streak = 0u32;
        let mut last_tool_fp: Option<String> = None;
        loop {
            iterations += 1;
            if iterations > settings.max_iterations {
                stop_reason = "max-iterations".to_string();
                break 'outer;
            }
            if iterations > 1 && iteration_delay_ms > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(iteration_delay_ms)).await;
            }

            // 송신 전 컨텍스트 게이트 (Phase 4-1) — 원본 `ContextPreflight` 의 단일 진입점.
            // 창 학습(p11) → 아는 창 조회(p17) → 예산 판정(p9) → 안전 압축(p18+품질게이트).
            let configured_window = settings
                .raw_u64("contextWindow.maxTokens", crate::compact::DEFAULT_WINDOW_TOKENS as u64)
                .clamp(8_000, 2_000_000) as u32;
            let pre = crate::compact::preflight_gate(
                &compactor,
                &mut history,
                &mut window_registry,
                &window_key,
                now_ms(),
                configured_window,
                settings.max_tokens,
            );
            journal.record(
                crate::journal::RULE,
                &format!(
                    "preflight: {} window={}({}) tokens={} maxOutput={}{}",
                    pre.verdict, pre.window, pre.window_source, pre.total_tokens,
                    pre.max_output.map(|m| m.to_string()).unwrap_or_else(|| "-".into()),
                    if pre.note.is_empty() { String::new() } else { format!(" {}", pre.note) }
                ),
                iterations,
            );
            if pre.compacted {
                journal.record_compacted_out(iterations);
            }
            usage_estimate = pre.total_tokens as u64;
            renderer.event(&json!({
                "type": "contextWindow",
                "windowTokens": pre.window,
                "windowSource": pre.window_source,
                "usedTokens": pre.total_tokens,
                "verdict": pre.verdict,
                "compacted": pre.compacted,
            }));
            if pre.verdict == "block" {
                renderer.event(&json!({
                    "type": "userMessage",
                    "event": {
                        "message": format!(
                            "컨텍스트 창 초과 — 압축으로도 답할 자리가 없습니다 (창 {} / 요청 {} 토큰). 새 채팅을 시작하세요.",
                            pre.window, pre.total_tokens
                        ),
                        "level": "error",
                    },
                }));
                stop_reason = "context-blocked".to_string();
                break 'outer;
            }
            // 판정이 준 출력 상한을 요청에 반영한다 (창보다 크게 요청하지 않음).
            if let Some(cap) = pre.max_output {
                provider.set_max_tokens(cap);
            }
            renderer.set_window(pre.window);

            // 모드별 도구 노출 (L-13) — provider 요청 스키마만 좁힌다.
            // 원본 `ToolVisibilityPolicy.ts` 규칙: registry·executor 는 그대로 둔다
            // (스키마에서 빠지는 것과 실행 가능 여부는 별개).
            let visibility = match settings.permission_mode {
                crate::config::PermissionMode::ReadOnly => tools::VisibilityMode::ReadOnly,
                _ => tools::VisibilityMode::Full,
            };
            let mut tools_schema = tools::visible_definitions(visibility);
            tools_schema.extend(mcp_defs.iter().cloned());
            // 멀티에이전트 AUTO 1단계 로딩 — 요약 메타데이터(name/description/triggers)만 노출.
            if let Some(ref cfg) = am_cfg {
                if let Some(sub_tool) = crate::agent_manager::build_auto_routing_tool_def(cfg, &cwd) {
                    tools_schema.push(sub_tool);
                }
            }
            // 원본 `SmartRoutingProvider.select()` — 커밋된 선택이 이번 턴의 모델이다.
            let routed = smart_router_on
                .then(|| smart_router.select(&json!({ "messages": history, "tools": tools_schema })))
                .flatten();
            if let Some(d) = &routed {
                if !d.model.trim().is_empty() && d.model != "small" && d.model != "large" {
                    provider.set_model(&d.model);
                }
                trace.step("smart-router", &d.reason, iterations);
            }
            // provider.chat() — transient 에러는 재시도(RecoveryLedger).
            let mut attempt = 0u32;
            let (turn, turn_ttft, turn_elapsed) = loop {
                attempt += 1;
                match stream_turn(&provider, &history, &tools_schema, &cancel_rx, &mut renderer).await {
                    Ok(t) => break t,
                    Err(e) => {
                        if *cancel_rx.borrow() {
                            renderer.summary(&turn_text, false, "aborted");
                            if history.last().map(|m| m["role"] == "user").unwrap_or(false) {
                                history.pop();
                            }
                            if args.daemon {
                                stop_reason = "aborted".to_string();
                                break 'outer;
                            }
                            save_history_delta(&session_file, &run_id, &history, &mut saved_cursor, Some(&cwd))?;
                            exec_log.run_end("aborted", iterations);
                            journal.save();
                            return Ok(());
                        }
                        let msg = e.to_string();
                        // 창 크기 학습 (Phase 4-1) — 서버가 넘침 한계를 알려주면 그 창을 기억한다
                        // (원본 `parseContextOverflowLimit` → `ContextWindowRegistry.observe`).
                        // 이 경로가 없으면 게이트는 학습 창을 읽기만 하고 아무도 쓰지 않는다.
                        if let Some(w) = crate::p11_runtime::parse_context_overflow_limit(&msg) {
                            if window_registry.observe(&window_key, w, now_ms()) {
                                window_registry.save(&cwd);
                                journal.record(
                                    crate::journal::RULE,
                                    &format!("context window learned: {w}"),
                                    iterations,
                                );
                            }
                        }
                        let kind = crate::recovery::FailureKind::from_error(&msg);
                        recovery.record(&run_id, &msg, kind, attempt);
                        // 원본 `recordDriveRun` — 이번 run 에서 라우터가 후보를 넘겼으면
                        // 그 수를 원장에 남긴다 (consume 하면 카운터는 0 으로 돌아간다).
                        let failovers = smart_router.consume_router_failovers();
                        if smart_router_on && failovers > 0 {
                            provider_attempts += 1;
                            crate::p17_recovery::record_drive_run(
                                &mut drive_ledger,
                                provider_attempts,
                                0,
                                failovers,
                                kind.as_str(),
                            );
                        }
                        if recovery.can_retry(&run_id, &retry_policy) {
                            let delay = retry_policy.delay_for(attempt);
                            renderer.event(&json!({
                                "type": "retry",
                                "event": {
                                    "attempt": attempt,
                                    "total": retry_policy.max_attempts,
                                    "errorSummary": format!("{} ({:.1}s 후 재시도)", e, delay as f64 / 1000.0),
                                },
                            }));
                            let mut rx = cancel_rx.clone();
                            let cancelled = tokio::select! {
                                _ = tokio::time::sleep(Duration::from_millis(delay)) => false,
                                _ = rx.changed() => *rx.borrow(),
                            };
                            if cancelled {
                                renderer.summary(&turn_text, false, "aborted");
                                if history.last().map(|m| m["role"] == "user").unwrap_or(false) {
                                    history.pop();
                                }
                                if args.daemon {
                                    stop_reason = "aborted".to_string();
                                    break 'outer;
                                }
                                save_history_delta(&session_file, &run_id, &history, &mut saved_cursor, Some(&cwd))?;
                                exec_log.run_end("aborted", iterations);
                                journal.save();
                                return Ok(());
                            }
                            continue;
                        }
                        // 오류 종료 경로 통일 (L-09).
                        renderer.event(&json!({
                            "type": "error",
                            "event": { "message": e.to_string(), "level": "error" },
                        }));
                        // 답을 못 받은 질문은 이력에 남기지 않는다 — 남기면 다음 실행에
                        // `user,user` 로 쌓여 같은 실패를 되풀이한다 (QA BUG-001 연쇄).
                        if history.last().map(|m| m["role"] == "user").unwrap_or(false) {
                            history.pop();
                        }
                        if args.daemon {
                            stop_reason = "error".to_string();
                            break 'outer;
                        }
                        renderer.summary(&turn_text, false, "error");
                        save_history_delta(&session_file, &run_id, &history, &mut saved_cursor, Some(&cwd))?;
                        exec_log.run_end("error", iterations);
                        journal.save();
                        RUN_FAILED.store(true, std::sync::atomic::Ordering::SeqCst);
                        return Ok(());
                    }
                }
            };
            // 토큰 수 (L-08) — 입력은 **마지막 요청**의 크기(= 지금 창을 얼마나 썼나),
            // 출력은 이 실행의 합. 서버가 수를 주지 않으면 0 으로 남는다.
            if turn.input_tokens > 0 {
                usage_input = turn.input_tokens;
            }
            usage_output += turn.output_tokens;
            if run_ttft_ms.is_none() {
                run_ttft_ms = turn_ttft;
            }
            run_elapsed_ms = run_elapsed_ms.saturating_add(turn_elapsed);
            if !args.allow_unlisted_model && !settings.base_url.starts_with("stub://") {
                if let Some(served) = turn.served_model.as_deref() {
                    let req = provider.model();
                    if !models_equivalent(req, served) && model_substituted.is_none() {
                        model_substituted = Some((req.to_string(), served.to_string()));
                    }
                }
            }

            // 텍스트 답 — 이 프롬프트의 끝.
            // L-03: 조각은 스트리밍 중에 이미 나갔다 — 여기서 전체를 한 번 더 보내면 중복이다.
            if turn.tool_calls.is_empty() {
                turn_text.push_str(&turn.text);
                history.push(json!({ "role": "assistant", "content": turn.text }));
                break;
            }

            // 도구 호출 턴 — assistant 메시지(도구 호출 + 본문)를 이력에 push (L-01, L-11).
            let tool_calls_json: Vec<serde_json::Value> = turn
                .tool_calls
                .iter()
                .map(|tc| json!({ "id": tc.id, "type": "function", "function": { "name": tc.name, "arguments": tc.input.to_string() } }))
                .collect();
            history.push(json!({
                "role": "assistant",
                "content": if turn.text.is_empty() { serde_json::Value::Null } else { json!(turn.text) },
                "tool_calls": tool_calls_json,
            }));
            if !turn.text.is_empty() {
                turn_text.push_str(&turn.text);
            }

            // 툴 루프 가드 — 이번 턴의 도구 호출 지문을 센다.
            let fp: String = turn
                .tool_calls
                .iter()
                .map(|tc| {
                    use sha2::{Digest, Sha256};
                    let mut h = Sha256::new();
                    h.update(tc.name.as_bytes());
                    h.update(tc.input.to_string().as_bytes());
                    let digest = h.finalize();
                    let hex: String = digest.iter().take(8).map(|b| format!("{b:02x}")).collect();
                    let name = &tc.name;
                    format!("{name}:{hex}")
                })
                .collect::<Vec<_>>()
                .join("|");
            if Some(fp.clone()) == last_tool_fp {
                tool_fp_streak += 1;
            } else {
                tool_fp_streak = 1;
                last_tool_fp = Some(fp.clone());
            }
            if tool_fp_streak >= TOOL_LOOP_LIMIT {
                stop_reason = "tool-loop".to_string();
                renderer.event(&json!({
                    "type": "userMessage",
                    "event": { "message": format!("동일 도구 호출이 {tool_fp_streak}회 반복되어 중단했습니다. 지시를 바꿔 주세요."), "level": "warning" },
                }));
                break 'outer;
            }

            // 도구 호출 — 각각 권한 → 실행.
            for tc in &turn.tool_calls {
                let input = tc.input.clone();
                // 멀티에이전트 AUTO 2단계 로딩: 선택된 하위 에이전트를 독립 컨텍스트·전용 Skill 본문으로 실행.
                if tc.name == "call_sub_agent" {
                    renderer.event(&json!({
                        "type": "tool-call",
                        "toolCallId": tc.id,
                        "name": tc.name,
                        "input": input,
                    }));
                    let target_id = input["agent_id"].as_str().unwrap_or("");
                    let objective = input["objective"].as_str().unwrap_or("");
                    let ctx_summary = input["context_summary"].as_str().unwrap_or("");
                    let fmt = input["expected_output_format"].as_str().unwrap_or("markdown");
                    let tool_output = if let (Some(cfg), Some(sched)) = (&am_cfg, &am_scheduler) {
                        if let Some(sub) = cfg.sub_agents.iter().find(|s| {
                            s.id == target_id
                                && s.execution_mode != crate::agent_manager::ExecutionMode::Disabled
                        }) {
                            renderer.event(&json!({
                                "type": "agentStatus",
                                "agentId": sub.id,
                                "name": sub.name,
                                "stage": "AUTO",
                                "status": "running",
                                "message": crate::i18n::tr(&format!("AUTO 위임 실행 중 ({})", sub.server.model_id), &format!("Delegated (AUTO) run in progress ({})", sub.server.model_id)),
                            }));
                            let payload = crate::agent_manager::TaskPayload {
                                task_id: tc.id.clone(),
                                stage: "AUTO".to_string(),
                                objective: objective.to_string(),
                                context_summary: ctx_summary.to_string(),
                                expected_output_format: fmt.to_string(),
                                parent_draft: None,
                            };
                            let res =
                                crate::agent_manager::invoke_sub_agent(sub, &payload, cfg, &cwd, sched)
                                    .await;
                            let st_str = if res.ok {
                                "done"
                            } else if res.fallback_used {
                                "fallback"
                            } else {
                                "error"
                            };
                            renderer.event(&json!({
                                "type": "agentStatus",
                                "agentId": res.agent_id,
                                "name": res.name,
                                "stage": "AUTO",
                                "status": st_str,
                                "latencyMs": res.latency_ms,
                                "a2aTaskId": res.a2a_task_id,
                                "a2aState": res.a2a_state,
                                "protocol": res.protocol,
                                "message": if res.ok {
                                    crate::i18n::tr(&format!("완료 ({}ms)", res.latency_ms), &format!("Done ({}ms)", res.latency_ms))
                                } else {
                                    res.error.clone().unwrap_or_else(|| crate::i18n::tr("오류", "Error"))
                                },
                            }));
                            if res.ok {
                                Ok(json!({
                                    "ok": true,
                                    "agent_id": res.agent_id,
                                    "name": res.name,
                                    "latency_ms": res.latency_ms,
                                    "protocol": res.protocol,
                                    "a2a_task_id": res.a2a_task_id,
                                    "a2a_state": res.a2a_state,
                                    "mcp_tools_used": res.mcp_tools_used,
                                    "output": res.output,
                                }))
                            } else if res.fallback_used {
                                Ok(json!({
                                    "ok": false,
                                    "fallback_to_main": true,
                                    "agent_id": res.agent_id,
                                    "protocol": res.protocol,
                                    "a2a_task_id": res.a2a_task_id,
                                    "a2a_state": res.a2a_state,
                                    "error": res.error,
                                    "instruction": "[Sub-Agent Fallback Notice] The sub-agent call failed. The main agent must complete the task directly.",
                                }))
                            } else {
                                Err(res.error.unwrap_or_else(|| crate::i18n::tr("하위 에이전트 실행 실패", "Sub-agent run failed")))
                            }
                        } else {
                            Err(crate::i18n::tr(&format!("활성화된 하위 에이전트 '{target_id}'를 찾을 수 없습니다."), &format!("Active sub-agent '{target_id}' not found.")))
                        }
                    } else {
                        Err(crate::i18n::tr("멀티에이전트 관리 모드가 활성화되어 있지 않습니다.", "Multi-agent management mode is not enabled."))
                    };
                    match tool_output {
                        Ok(val) => {
                            history.push(json!({
                                "role": "tool",
                                "tool_call_id": tc.id,
                                "content": val.to_string(),
                            }));
                            renderer.event(&json!({
                                "type": "tool-result",
                                "toolCallId": tc.id,
                                "name": tc.name,
                                "result": val,
                            }));
                        }
                        Err(err_msg) => {
                            history.push(json!({
                                "role": "tool",
                                "tool_call_id": tc.id,
                                "content": json!({ "ok": false, "error": err_msg }).to_string(),
                            }));
                            renderer.event(&json!({
                                "type": "tool-error",
                                "toolCallId": tc.id,
                                "name": tc.name,
                                "message": err_msg,
                            }));
                        }
                    }
                    continue;
                }
                // 권한 확인.
                match check_permission(
                    &mut renderer,
                    &control_file,
                    &settings,
                    tc,
                    &input,
                    &mut trust,
                    &mut allow_for_run,
                    &cwd,
                    args.terminal,
                    args.yes,
                    args.output_format == "json",
                    // 원본 규약 (`ToolExecutor.ts:604`) — 권한 분류는 **실행기가 소유한
                    // 레지스트리 조회 결과**에서 온다 (플러그인·MCP 도구는 거기에만 등록된다).
                    &executor.registry().get(&tc.name).map(|s| s.permission.clone()),
                    args.interactive_control
                        && matches!(args.output_format.as_str(), "json" | "webview"),
                )
                .await? {
                    PermissionDecision::Aborted => {
                        // 승인 대기 중 중단 — 실행을 신속히 끝낸다(원본 ②-C).
                        stop_reason = "aborted".to_string();
                        renderer.summary(&turn_text, false, "aborted");
                        save_history_delta(&session_file, &run_id, &history, &mut saved_cursor, Some(&cwd))?;
                        return Ok(());
                    }
                    PermissionDecision::Denied => {
                        history.push(json!({
                            "role": "tool",
                            "tool_call_id": tc.id,
                            "content": "Permission denied by user."
                        }));
                        renderer.event(&json!({
                            "type": "tool-error",
                            "toolCallId": tc.id,
                            "name": tc.name,
                            "message": "Permission denied by user.",
                            "policyDenied": "user"
                        }));
                        continue;
                    }
                    PermissionDecision::Allowed => {}
                }
                // toolStart 이벤트 (L-07).
                renderer.event(&json!({
                    "type": "tool-call",
                    "toolCallId": tc.id,
                    "name": tc.name,
                    "input": input,
                }));

                // ask_user_question 은 질문 흐름.
                if tc.name == "ask_user_question" {
                    match ask_user(
                        &mut renderer,
                        &control_file,
                        &input,
                        args.terminal,
                        settings.interactive_control_timeout_ms,
                    )
                    .await? {
                        None => {
                            // 질문 대기 중 중단.
                            stop_reason = "aborted".to_string();
                            renderer.summary(&turn_text, false, "aborted");
                            save_history_delta(&session_file, &run_id, &history, &mut saved_cursor, Some(&cwd))?;
                            return Ok(());
                        }
                        Some(answer) => {
                            history.push(json!({
                                "role": "tool",
                                "tool_call_id": tc.id,
                                "content": answer
                            }));
                            renderer.event(&json!({
                                "type": "tool-result",
                                "toolCallId": tc.id,
                                "name": tc.name,
                                "result": answer
                            }));
                            continue;
                        }
                    }
                }
                // preToolUse 훅.
                hooks.run(
                    crate::hooks::PRE_TOOL_USE,
                    &json!({ "tool": tc.name, "input": input }),
                    &cwd,
                );
                // undo — 쓰기 도구는 before 스냅샷.
                if matches!(tc.name.as_str(), "write_file" | "edit_file" | "patch_file") {
                    if let Some(p) = input["path"].as_str() {
                        undo.record_before(p);
                    }
                }
                // 런당 도구별 호출 상한 (`runtime.max*CallsPerRun` / `maxToolCallsPerRunDefault`).
                let cap_key = match tc.name.as_str() {
                    "read_file" => "runtime.maxFileReadsPerRun",
                    "bash" => "runtime.maxBashCallsPerRun",
                    "shell" => "runtime.maxShellCallsPerRun",
                    "write_file" => "runtime.maxWriteFileCallsPerRun",
                    "edit_file" => "runtime.maxEditFileCallsPerRun",
                    "patch_file" => "runtime.maxPatchFileCallsPerRun",
                    "glob" => "runtime.maxGlobCallsPerRun",
                    "grep" => "runtime.maxGrepCallsPerRun",
                    "brain_query" => "runtime.maxBrainQueryCallsPerRun",
                    "brain_read" => "runtime.maxBrainReadCallsPerRun",
                    "brain_write" => "runtime.maxBrainWriteCallsPerRun",
                    _ => "runtime.maxToolCallsPerRunDefault",
                };
                let tool_cap = settings
                    .raw_u64(cap_key, settings.raw_u64("runtime.maxToolCallsPerRunDefault", 999))
                    .max(1) as u32;
                let cur_count = tool_call_counts.entry(tc.name.clone()).or_insert(0);
                *cur_count += 1;
                // 실행 — 상한 초과 시 오류 반환, 아니면 MCP/executor 실행.
                let outcome = if *cur_count > tool_cap {
                    tools::ToolOutcome::err(
                        format!("tool call limit exceeded for '{}' ({}/{tool_cap})", tc.name, *cur_count),
                        json!({ "limitExceeded": true, "limit": tool_cap }),
                    )
                } else if tc.name.starts_with("mcp_") {
                    // 서버 이름에 하이픈(`claude-live`)·언더바(`my_srv`)·대문자가 포함되면
                    // `bridge_tool_name` 이 `to_snake_case` 로 변환하므로 첫 `_` 분할 대신
                    // 등록된 lifecycle 및 도구 목록과 정확히 대조해 서버를 찾는다.
                    let matched_lc = mcp
                        .lifecycles
                        .values()
                        .find(|lc| {
                            lc.tools.iter().any(|t| {
                                let tn = t["name"].as_str().unwrap_or("");
                                crate::mcp::bridge_tool_name(&lc.name, tn) == tc.name
                            })
                        })
                        .or_else(|| {
                            mcp.lifecycles.values().find(|lc| {
                                let prefix = format!("mcp_{}_", crate::tools::to_snake_case(&lc.name));
                                tc.name.starts_with(&prefix)
                            })
                        });
                    match matched_lc {
                        Some(lc) => crate::mcp::execute_bridge_tool(&tc.name, &input, lc, &mut trace, iterations),
                        None => {
                            let server = tc.name[4..].split_once('_').map(|(s, _)| s).unwrap_or("");
                            tools::ToolOutcome::err(
                                format!("mcp server not ready: {server}"),
                                json!({}),
                            )
                        }
                    }
                } else {
                    executor.execute(&tc.name, &input, &cwd, settings.permission_mode)
                };
                // undo — after 스냅샷 (성공한 쓰기만 기록하고 실패한 쓰기는 열린 스냅샷을 버린다).
                if matches!(tc.name.as_str(), "write_file" | "edit_file" | "patch_file") {
                    if let Some(p) = input["path"].as_str() {
                        if outcome.ok {
                            undo.record_after(p);
                        } else {
                            undo.discard_file_if_unchanged(p);
                        }
                    }
                }
                // postToolUse 훅.
                hooks.run(
                    crate::hooks::POST_TOOL_USE,
                    &json!({ "tool": tc.name, "ok": outcome.ok }),
                    &cwd,
                );
                // 실행 로그 — 도구 호출(입력·결과는 마스킹).
                exec_log.tool(&tc.name, &input, outcome.ok, &outcome.message, iterations);
                // 도구 출력 게이트 — 큰 출력은 envelope (`toolOutput.gate.enabled` 반영).
                let display = if outcome.ok && gate_enabled {
                    let s = outcome.result.to_string();
                    if s.len() > gate.threshold_chars {
                        let gated = gate.process(&tc.name, &s);
                        gated.envelope
                    } else {
                        outcome.result.clone()
                    }
                } else {
                    outcome.result.clone()
                };
                history.push(json!({
                    "role": "tool",
                    "tool_call_id": tc.id,
                    "content": display.to_string()
                }));
                if outcome.ok {
                    renderer.event(&json!({
                        "type": "tool-result",
                        "toolCallId": tc.id,
                        "name": tc.name,
                        "result": display
                    }));
                } else {
                    renderer.event(&json!({
                        "type": "tool-error",
                        "toolCallId": tc.id,
                        "name": tc.name,
                        "message": outcome.message,
                        "result": outcome.result,
                        "policyDenied": outcome.policy_denied
                    }));
                }
                // 원본은 내장 훅을 설정 없이 항상 등록한다 (hooks/impls/index.ts) — 편집 실패 복구
                // 지시가 그중 하나. 주입은 도구 메시지 뒤에 붙이고 엔진이 지은 글이라 user 턴으로
                // 둔다 (BUG-K). 원본은 여기에 SyntheticTurn 표식을 붙이지만 Rust 에는 그 모듈이
                // 없다 — 복원 화면에서 사용자 말풍선으로 보이는 한계는 원본과 같다.
                if outcome.ok {
                    // G-02 — 원본 `ContextInjectionHook` (postToolUse): 파일 도구가 접근한
                    // 하위 폴더의 AGENTS.md (및 설정 시 README.md) 를 1회 주입한다.
                    let ci_enabled = settings.raw_bool("hooks.contextInjection.enabled", true);
                    if ci_enabled {
                        let ci_readme = settings.raw_bool("hooks.contextInjection.includeReadme", false);
                        let ci_max_chars = settings
                            .raw_u64("hooks.contextInjection.maxCharsPerFile", 4000)
                            .clamp(256, 32000) as usize;
                        let ci_max_depth = settings
                            .raw_u64("hooks.contextInjection.maxDepth", 3)
                            .clamp(1, 10) as usize;
                        for p in crate::p10_tools::extract_paths(&tc.name, &input, &outcome.result) {
                            let abs = if Path::new(&p).is_absolute() {
                                std::path::PathBuf::from(&p)
                            } else {
                                cwd.join(&p)
                            };
                            let dir = if abs.is_dir() {
                                abs
                            } else {
                                abs.parent().unwrap_or(&cwd).to_path_buf()
                            };
                            for ctx in crate::p10_tools::collect_context(&dir, ci_readme, ci_max_chars, ci_max_depth) {
                                if injected_context_paths.insert(ctx.path.clone()) {
                                    history.push(json!({
                                        "role": "user",
                                        "content": format!("[Context: {}]\n{}", ctx.path, ctx.content)
                                    }));
                                }
                            }
                        }
                    }
                } else {
                    if let Some(hint) = crate::hooks::edit_error_recovery(
                        &tc.name,
                        &json!({ "error": outcome.message }),
                    ) {
                        history.push(json!({ "role": "user", "content": hint }));
                    }
                }
            }
            // 도구 결과를 실어 다음 턴.
        }

        // 멀티에이전트 PARALLEL 결과 회수 + POST_PROCESS 실행 및 통합.
        if let (Some(cfg), Some(sched)) = (&am_cfg, &am_scheduler) {
            let mut extra_sections: Vec<String> = Vec::new();
            let mut required_fail: Option<String> = None;
            if let Some(handle) = am_parallel_handle.take() {
                if let Ok(par_results) = handle.await {
                    required_fail = crate::agent_manager::required_failure(&par_results);
                    for r in &par_results {
                        let st_str = if r.ok {
                            "done"
                        } else if r.fallback_used {
                            "fallback"
                        } else {
                            "error"
                        };
                        renderer.event(&json!({
                            "type": "agentStatus",
                            "agentId": r.agent_id,
                            "name": r.name,
                            "stage": "PARALLEL",
                            "status": st_str,
                            "latencyMs": r.latency_ms,
                            "a2aTaskId": r.a2a_task_id,
                            "a2aState": r.a2a_state,
                            "protocol": r.protocol,
                            "message": if r.ok {
                                crate::i18n::tr(&format!("완료 ({}ms)", r.latency_ms), &format!("Done ({}ms)", r.latency_ms))
                            } else {
                                r.error.clone().unwrap_or_else(|| crate::i18n::tr("오류", "Error"))
                            },
                        }));
                        if r.ok && !r.output.trim().is_empty() {
                            extra_sections.push(format!(
                                "### [{}: {}]\n{}",
                                crate::i18n::tr("병렬 서브 에이전트", "Parallel sub-agent"),
                                r.name,
                                r.output.trim()
                            ));
                        }
                    }
                }
            }
            let post_results = crate::agent_manager::run_stage_sub_agents(
                crate::agent_manager::ExecutionStage::PostProcess,
                cfg,
                &prompt,
                "",
                Some(turn_text.clone()),
                &cwd,
                sched,
                |st| {
                    renderer.event(&json!({
                        "type": "agentStatus",
                        "agentId": st.agent_id,
                        "name": st.name,
                        "stage": st.stage,
                        "status": st.status,
                        "latencyMs": st.latency_ms,
                        "a2aTaskId": st.a2a_task_id,
                        "a2aState": st.a2a_state,
                        "protocol": st.protocol,
                        "message": st.message,
                    }));
                },
            )
            .await;
            if required_fail.is_none() {
                required_fail = crate::agent_manager::required_failure(&post_results);
            }
            for r in &post_results {
                if r.ok && !r.output.trim().is_empty() {
                    extra_sections.push(format!(
                        "### [{}: {}]\n{}",
                        crate::i18n::tr("후처리 검증", "Post-process verification"),
                        r.name,
                        r.output.trim()
                    ));
                }
            }
            if !extra_sections.is_empty() {
                let suffix = format!("\n\n---\n{}", extra_sections.join("\n\n"));
                renderer.event(&json!({ "type": "text-delta", "text": suffix }));
                turn_text.push_str(&suffix);
                if let Some(last_msg) = history.last_mut().filter(|m| m["role"] == "assistant") {
                    last_msg["content"] = json!(turn_text);
                }
            }
            renderer.event(&json!({
                "type": "agentStatus",
                "agentId": cfg.main_agent.id,
                "name": cfg.main_agent.name,
                "stage": "ORCHESTRATE",
                "status": "done",
                "message": crate::i18n::tr("오케스트레이션 완료", "Orchestration finished"),
            }));
            if let Some(msg) = required_fail {
                renderer.event(&json!({
                    "type": "error",
                    "event": { "message": msg, "level": "error" },
                }));
                final_text = turn_text.clone();
                stop_reason = "sub-agent-failed".to_string();
                break 'outer;
            }
        }

        final_text = turn_text.clone();
        // stdin 중재 — 터미널 모드에서 후속 프롬프트 · 중단(원본 `StdinArbiter`).
        if args.terminal {
            if let Some(line) = crate::tty::read_steer(Duration::from_millis(200)) {
                match crate::tty::arbitrate_steer(&line) {
                    crate::tty::SteerAction::Abort => {
                        stop_reason = "aborted".to_string();
                        renderer.summary(&turn_text, false, "aborted");
                        save_history_delta(&session_file, &run_id, &history, &mut saved_cursor, Some(&cwd))?;
                        return Ok(());
                    }
                    crate::tty::SteerAction::Prompt(text) => {
                        if !text.trim().is_empty() {
                            queue.enqueue(
                                &text,
                                crate::p16_admission::QueuedPromptMode::Queue,
                                None,
                                false,
                            );
                        }
                    }
                    crate::tty::SteerAction::None => {}
                }
            }
        }
        // 조종 파일에서 후속 프롬프트 · 중지를 받는다.
        match drain_control(&control_file, &mut queue, &mut aborted_text, &mut aborted_ids, &cancel_tx).await {
            ControlDrain::Aborted(text) => {
                stop_reason = "aborted".to_string();
                // abort-redirect 의 텍스트가 있으면 큐 맨 앞에 넣어 즉시 다음 턴으로 실행한다.
                if text.trim().is_empty() {
                    break 'outer;
                }
                let redirect_ids = aborted_ids.take().unwrap_or_default();
                aborted_text = None;
                queue.enqueue_front_ids(
                    &text,
                    crate::p16_admission::QueuedPromptMode::Queue,
                    None,
                    false,
                    redirect_ids,
                );
                renderer.summary(&turn_text, false, "aborted");
                stop_reason = "completed".to_string();
                let _ = cancel_tx.send(false);
                continue;
            }
            ControlDrain::More => {
                if !queue.is_empty() {
                    // 이전 턴 스트림을 마감(streamEnd + started=false)해 다음 프롬프트가
                    // 자기 promptIds 로 새 streamStart 를 열어 말풍선 아래에 답을 그리게 한다.
                    renderer.summary(&turn_text, true, "completed");
                    continue;
                }
                break 'outer;
            }
            ControlDrain::None => {
                // 새 조종이 없어도 **큐에 남은 후속 프롬프트**가 있으면 그 턴을 돌린다.
                // 여기서 그냥 나가면 텍스트 답으로 끝난 턴 이후 큐에 쌓인 프롬프트가
                // 유실된다 (2026-11-15 실측 — inject 직후 queue 지시가 요청에 안 나갔다).
                if queue.is_empty() {
                    break 'outer;
                }
                renderer.summary(&turn_text, true, "completed");
                continue;
            }
        }
    }

    // 끝.
    let success = stop_reason == "completed";
    // 완료 검증 — 원본 `CompletionVerifier`. 설정된 검증 명령이 있으면 실행.
    if success && !verifier.is_empty() {
        let v = verifier.verify(&cwd);
        if !v.ok {
            renderer.event(&json!({
                "type": "userMessage",
                "event": { "message": format!("완료 검증 실패: {}", v.message), "level": "warning" },
            }));
            journal.record(crate::journal::ERROR, &format!("verification failed: {}", v.message), iterations);
        } else {
            journal.record(crate::journal::RULE, &v.message, iterations);
        }
    }
    // G-08 (p9) — 원본 규칙: run 경계에서 상태가 바뀌었을 때 체크포인트를 커밋한다.
    // 커밋 없이는 plan_restore 후보가 되지 못한다 (open 은 중단 판정용).
    undo.commit_open();
    // 세션 저널 — `contextStore.journal.enabled` 가 켜져 있을 때만 저장.
    if journal_enabled {
        journal.save();
    }
    // 원본 `mergeReasoningEcho` (finally) — 이 (origin, 모델) 이 `strict-reasoning-echo` 로
    // 기록됐을 때(배웠거나 영속 캐시에 항목이 있을 때) 만 배운 것을 세션 캐시에 남긴다.
    if let Some(scope) = provider.echo_scope_known() {
        let memory = provider.echo_memory();
        if !memory.is_empty() {
            let _ = session::merge_reasoning_echo(&session_file, scope, &memory);
        }
    }
    // usage 이벤트 (L-08 + C-5) — 턴 루프에서 수집한 토큰 수 및 성능 지표(TTFT · tok/s)를 보고.
    // 서버가 토큰 수를 주지 않았으면 송신 전 게이트의 추정치를 쓴다 — 0 을 내면
    // 게이지(W-06)가 늘 0% 다 (QA BUG-014). 렌더러는 `usage` 필드를 읽는다.
    let input_tokens = if usage_input > 0 { usage_input } else { usage_estimate };
    let eff_output = if usage_output > 0 {
        usage_output
    } else {
        ((final_text.chars().count() as u64) / 4).max(if final_text.is_empty() { 0 } else { 1 })
    };
    let tokens_per_sec = if run_elapsed_ms > 0 && eff_output > 0 {
        Some(((eff_output as f64) / (run_elapsed_ms as f64 / 1000.0) * 10.0).round() / 10.0)
    } else {
        None
    };
    renderer.event(&json!({
        "type": "usage",
        "usage": {
            "inputTokens": input_tokens,
            "outputTokens": usage_output,
            "totalTokens": input_tokens + usage_output,
            "ttftMs": run_ttft_ms,
            "elapsedMs": run_elapsed_ms,
            "tokensPerSec": tokens_per_sec,
            "model": provider.model(),
        },
    }));
    // G-24 (p11) — 원본 summary 경계 span + 실제 전송 (켄져 있을 때만, fire-and-forget:
    // 전송 실패로 run 을 멈추지 않는다).
    telemetry.record_span(
        "connect.runtime.summary",
        &json!({ "run_id": run_id, "stop_reason": stop_reason, "success": success }),
    );
    if telemetry.is_enabled() {
        let exporter = crate::p12_auth::OtlpExporter::new(&otlp_endpoint(&settings.raw));
        let _ = exporter.export(&telemetry.recorded_spans());
    }
    window_registry.save(&cwd);
    renderer.summary(&final_text, success, &stop_reason);
    if !success && stop_reason != "aborted" {
        renderer.offer_continue(&run_id, &stop_reason, "계속해 주세요");
    }
    save_history_delta(&session_file, &run_id, &history, &mut saved_cursor, Some(&cwd))?;
    // 되돌리기 영속 (Phase 4-4) — 엔진은 프롬프트마다 새로 뜨므로 체크포인트를
    // 디스크에 남기지 않으면 다음 실행의 `/undo` 가 되감을 것이 없다.
    let _ = undo.save(&cwd);
    // 실행 로그 — run-end 경계(예외를 던지지 않음) + RunHistory 영속(C-5).
    exec_log.run_end(&stop_reason, iterations);
    run_history.finish_with_metrics(
        &run_id,
        &stop_reason,
        &final_text,
        iterations,
        provider.model(),
        input_tokens,
        usage_output,
        run_ttft_ms,
        Some(run_elapsed_ms),
        tokens_per_sec,
    );

    if !args.daemon {
        if !success && stop_reason != "aborted" {
            RUN_FAILED.store(true, std::sync::atomic::Ordering::SeqCst);
        } else if let Some((req, served)) = model_substituted.take() {
            eprintln!(
                "[model] requested '{req}', but server answered as '{served}' (pass --allow-unlisted-model to allow)"
            );
            RUN_MODEL_MISMATCH.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        break 'daemon_session;
    }

    // D-2: 상주 데몬 모드 — 턴 완료 후 종료하지 않고 control.inbox 의 다음 프롬프트(또는 shutdown)를 대기한다.
    loop {
        tokio::time::sleep(Duration::from_millis(20)).await;
        let msgs = read_inbox(&control_file);
        if msgs.is_empty() {
            continue;
        }
        let mut should_exit = false;
        for msg in msgs {
            if msg["shutdown"].as_bool() == Some(true) || msg["command"].as_str() == Some("shutdown") {
                should_exit = true;
                break;
            }
            for p in crate::p16_admission::parse_control_prompts(&msg) {
                match p.mode {
                    crate::p16_admission::QueuedPromptMode::AbortRedirect => {
                        if p.text.trim().is_empty() {
                            should_exit = true;
                        } else {
                            queue.enqueue_ids(&p.text, crate::p16_admission::QueuedPromptMode::Queue, p.model, p.skip_keyword_gate, p.client_ids.clone());
                        }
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
        if should_exit {
            break 'daemon_session;
        }
        if !queue.is_empty() {
            // 설정 파일에서 model/mode/permissionMode 변경 사항을 핫 리로드한다.
            if let Ok(mut reloaded) = Settings::load(&args.config) {
                reloaded.apply_cli(args);
                if !reloaded.model.trim().is_empty() {
                    provider.set_model(&reloaded.model);
                }
                if reloaded.permission_mode != settings.permission_mode {
                    allow_for_run = false;
                }
                settings.mode = reloaded.mode;
                settings.permission_mode = reloaded.permission_mode;
                settings.raw = reloaded.raw;
            }
            // BUG-006: 유휴 중에 데스크톱 UI 가 디스크의 undo.json / trust.json 을 수정했을 수 있으므로 재로드한다.
            undo = UndoManager::load(&cwd);
            trust = crate::trust::TrustStore::load(&cwd);
            let _ = cancel_tx.send(false);
            iterations = 0;
            usage_output = 0;
            run_ttft_ms = None;
            run_elapsed_ms = 0;
            stop_reason = "completed".to_string();
            final_text.clear();
            model_substituted = None;
            aborted_text = None;
            aborted_ids = None;
            run_id = uuid::Uuid::new_v4().simple().to_string();
            break;
        }
    }
    } // end 'daemon_session
    Ok(())
}

/// C-2: 설정 `smartRouter` 섹션으로 실제 모델 후보군을 구성한다.
fn build_smart_router(settings: &Settings) -> crate::smart_routing::SmartRouter {
    let sr = if settings.raw["smartRouter"].is_object() {
        &settings.raw["smartRouter"]
    } else {
        &settings.raw["smartRouting"]
    };
    let light = sr["lightModel"]
        .as_str()
        .or_else(|| sr["smallModel"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let heavy = sr["heavyModel"]
        .as_str()
        .or_else(|| sr["largeModel"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let m = settings.model.trim();
            if m.is_empty() { None } else { Some(m) }
        });
    let threshold = sr["smallThreshold"].as_u64().unwrap_or(2_000).clamp(100, 100_000);
    match (light, heavy) {
        (Some(l), Some(h)) => crate::smart_routing::SmartRouter::new(
            vec![
                crate::smart_routing::ModelSpec {
                    id: l.to_string(),
                    window_tokens: 32_000,
                    cost_factor: 0.2,
                },
                crate::smart_routing::ModelSpec {
                    id: h.to_string(),
                    window_tokens: 200_000,
                    cost_factor: 1.0,
                },
            ],
            threshold,
        ),
        _ => crate::smart_routing::SmartRouter::default(),
    }
}

/// 한 턴 받기 + 조각 실시간 전달 (L-03) + TTFT/경과 시간 계측 (C-5).
///
/// 응답을 받는 **동안** 조각을 렌더러로 넘긴다 — provider 를 await 하는 동안
/// 채널을 함께 드레인하므로 `streamChunk` 가 응답 완료 전에 여러 번 나간다.
async fn stream_turn(
    provider: &crate::provider::Provider,
    history: &[Value],
    tools_schema: &[Value],
    cancel_rx: &tokio::sync::watch::Receiver<bool>,
    renderer: &mut WebviewRenderer,
) -> anyhow::Result<(crate::provider::Turn, Option<u64>, u64)> {
    let started = std::time::Instant::now();
    let mut first_token_ms: Option<u64> = None;
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<crate::provider::StreamEvent>();
    let fut = provider.chat_stream(history, tools_schema, cancel_rx, Some(&tx));
    // future 를 pinned 로 두고 &mut 으로 걸어야 한다 — select! 는 분기가 끝나면
    // 걸린 future 를 드롭하므로, 매 반복 새 future 를 만들면 요청이 끊긴다.
    tokio::pin!(fut);
    let mut done: Option<crate::provider::Turn> = None;
    loop {
        tokio::select! {
            res = &mut fut => {
                done = Some(res?);
                break;
            }
            Some(ev) = rx.recv() => {
                if first_token_ms.is_none() {
                    first_token_ms = Some(started.elapsed().as_millis() as u64);
                }
                match ev {
                    crate::provider::StreamEvent::TextDelta(d) => {
                        renderer.event(&json!({ "type": "text-delta", "text": d }));
                    }
                    crate::provider::StreamEvent::ReasoningDelta(d) => {
                        renderer.event(&json!({ "type": "reasoning-delta", "text": d }));
                    }
                }
            }
        }
    }
    let turn = done.expect("stream turn completes with a Turn");
    // 완결 직후 남은 조각을 전부 소진한다 (채널에 마지막 조각이 남을 수 있다).
    while let Ok(ev) = rx.try_recv() {
        if first_token_ms.is_none() {
            first_token_ms = Some(started.elapsed().as_millis() as u64);
        }
        match ev {
            crate::provider::StreamEvent::TextDelta(d) => {
                renderer.event(&json!({ "type": "text-delta", "text": d }));
            }
            crate::provider::StreamEvent::ReasoningDelta(d) => {
                renderer.event(&json!({ "type": "reasoning-delta", "text": d }));
            }
        }
    }
    let elapsed_ms = started.elapsed().as_millis() as u64;
    Ok((turn, first_token_ms, elapsed_ms))
}

enum ControlDrain {
    /// `abort-redirect` — 텍스트(빈 칸이면 순수 중단).
    Aborted(String),
    /// 후속 프롬프트가 큐에 쌓였다.
    More,
    /// 새 조종 없음.
    None,
}

/// 조종 파일 inbox 를 비운다 — 후속 프롬프트 · 중지를 처리 (L-05).
///
/// 분류는 `p16_admission::parse_control_prompts` 한 곳에서 한다.
/// `inject` 는 이번 턴 도구 실행 직후 소비되도록 큐 **앞쪽**에 넣는다 (원본 `enqueueFront`).
async fn drain_control(
    control_file: &Path,
    queue: &mut crate::p16_admission::PromptQueue,
    aborted_text: &mut Option<String>,
    aborted_ids: &mut Option<Vec<String>>,
    cancel_tx: &tokio::sync::watch::Sender<bool>,
) -> ControlDrain {
    use crate::p16_admission::QueuedPromptMode;
    let mut saw_prompt = false;
    let mut saw_abort = false;
    for msg in read_inbox(control_file) {
        for p in crate::p16_admission::parse_control_prompts(&msg) {
            match p.mode {
                QueuedPromptMode::AbortRedirect => {
                    *aborted_text = Some(p.text.clone());
                    *aborted_ids = Some(p.client_ids.clone());
                    let _ = cancel_tx.send(true);
                    saw_abort = true;
                }
                QueuedPromptMode::Inject => {
                    queue.enqueue_front_ids(&p.text, p.mode, p.model, p.skip_keyword_gate, p.client_ids.clone());
                    saw_prompt = true;
                }
                QueuedPromptMode::Queue => {
                    queue.enqueue_ids(&p.text, p.mode, p.model, p.skip_keyword_gate, p.client_ids.clone());
                    saw_prompt = true;
                }
            }
        }
        // responses 는 check_permission / ask_user 이 이미 소비했다(여기서 중복 처리 안 함).
    }
    if saw_abort {
        ControlDrain::Aborted(aborted_text.clone().unwrap_or_default())
    } else if saw_prompt {
        ControlDrain::More
    } else {
        ControlDrain::None
    }
}

/// 큐에서 다음 프롬프트를 꺼낸다 (L-05) — 원본 `drainQueuedPromptBatch`.
///
/// 같은 mode/model 의 queue 항목이 묶이면 **한 턴에 합성된 텍스트**로 소비하고,
/// 묶음 대상이 아니면(단건 · inject · slash) 그 항목만 꺼낸다.
fn next_prompt(queue: &mut crate::p16_admission::PromptQueue) -> Option<(String, Vec<String>)> {
    use crate::p16_admission::QueuedPromptMode;
    // 묶음 가능 여부 — queue 가 2건 이상이고 모두 같은 mode/model 이면 합성한다.
    // 묶음이 되면 그 항목들이 가진 화면 지시 id 를 모두 돌려준다 (원본 `drainedPromptIds`).
    if queue.len() >= 2 {
        let batch = crate::p16_admission::drain_queued_prompt_batch(queue);
        if let Some(b) = batch {
            let ids = b.items.iter().flat_map(|i| i.client_ids.iter().cloned()).collect();
            return Some((b.text, ids));
        }
    }
    let item = queue.dequeue()?;
    if item.mode == QueuedPromptMode::AbortRedirect {
        // abort-redirect 는 drain_control 에서 처리한다 — 여기까지 오면 순수 중단.
        return None;
    }
    Some((item.text, item.client_ids))
}

/// inbox 의 모든 메시지를 rename → read → delete 로 꺼낸다 — 원본 엔진의 폴링 규칙.
fn read_inbox(control_file: &Path) -> Vec<Value> {
    let inbox = control::inbox_for(control_file);
    let mut files: Vec<std::path::PathBuf> = match std::fs::read_dir(&inbox) {
        Ok(rd) => rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().map(|x| x == "json").unwrap_or(false))
            .collect(),
        Err(_) => return vec![],
    };
    files.sort();
    let mut out = Vec::new();
    for f in files {
        // 읽기 전에 rename — 원본과 같은 경합 회피.
        let reading = f.with_extension("json.reading");
        if std::fs::rename(&f, &reading).is_err() {
            continue;
        }
        match std::fs::read_to_string(&reading) {
            Ok(raw) => {
                if let Ok(v) = serde_json::from_str::<Value>(raw.trim_start_matches('\u{feff}')) {
                    out.push(v);
                }
            }
            Err(_) => {}
        }
        let _ = std::fs::remove_file(&reading);
    }
    out
}

/// 권한 결정 — `Aborted` 는 조종 파일에서 `abort-redirect` 가 온 것.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PermissionDecision {
    Allowed,
    Denied,
    Aborted,
}

/// 승인 응답을 상태(`allow_for_run` 메모리 플래그 · `trust.json` 영속 저장소)에 반영하고 판정을 돌려준다.
fn apply_permission_response(
    answer: &crate::p16_admission::InteractionAnswer,
    critical: bool,
    guarded: bool,
    scope: &str,
    cwd: &Path,
    trust: &mut crate::trust::TrustStore,
    allow_for_run: &mut bool,
) -> PermissionDecision {
    if !answer.approved.unwrap_or(false) {
        return PermissionDecision::Denied;
    }
    // `allowForRun` (`rememberForRun: true`) — 이번 실행 동안은 critical/외부 경로/민감 대상/guarded 를
    // 포함한 모든 후속 확인을 무조건 허용(force-all)한다 (`trust.json` 미저장, 메모리 전용).
    if answer.remember_for_run.unwrap_or(false) {
        *allow_for_run = true;
    }
    // `allowAlways` (`remember: true`) — non-critical · non-guarded 일 때만 `trust.json` 에 영구 기억한다 (BUG-023).
    if !critical && !guarded && answer.remember.unwrap_or(false) {
        trust.trust(scope);
        let _ = trust.save(cwd);
    }
    PermissionDecision::Allowed
}

/// 권한 확인 — 카드가 필요하면 웹뷰에 내고 조종 파일에서 응답을 기다린다.
async fn check_permission(
    renderer: &mut WebviewRenderer,
    control_file: &Path,
    settings: &Settings,
    tc: &ToolCall,
    input: &Value,
    trust: &mut crate::trust::TrustStore,
    allow_for_run: &mut bool,
    cwd: &Path,
    terminal: bool,
    yes: bool,
    json_output: bool,
    // 실행기 레지스트리의 분류 (`ToolExecutor::registry()`) — 없으면 "write" (기존 동작).
    registry_permission: &Option<String>,
    host_control: bool,
) -> anyhow::Result<PermissionDecision> {
    // 권한 정책 — 원본 `PermissionPolicy`(민감 경로 · critical 분류 · 비대화형).
    let policy = crate::permissions::PermissionPolicy::new_with(
        settings.permission_mode,
        settings.mode,
        // 원본 `detectNonInteractiveEnvironment(options)` 규약 — 감지 값을 호출자가 주입한다.
        terminal,
        json_output,
        &settings.default_action,
        // 원본 `CliHarness` L674 — 조종 채널은 플래그 + 호스트 주동 포맷(json|webview) 일 때 켜진다.
        host_control,
    );
    let spec_permission = registry_permission
        .clone()
        .unwrap_or_else(|| "write".to_string());
    match policy.evaluate(&tc.name, &spec_permission, input, cwd) {
        crate::permissions::PolicyDecision::Allow => return Ok(PermissionDecision::Allowed),
        crate::permissions::PolicyDecision::Deny => {
            // 원본 R11-6 — 막는 이유만 말하고 **길은 말하지 않았다**. `deny` 를 고른 사람에게
            // 필요한 것은 `--yes` 와 설정 이름이다 (설치 기본값은 auto — 원본 package.json L493).
            if !policy.non_interactive.interactive && settings.default_action == "deny" {
                eprintln!(
                    "Permission required in noninteractive ({}). Re-run with --yes to auto-approve non-critical actions, or set permissions.nonInteractive.defaultAction=auto (the installation default) to auto-approve them when no prompt is possible.",
                    policy.non_interactive.signals.join(", ")
                );
            }
            return Ok(PermissionDecision::Denied)
        }
        // 원본 `PermissionPolicy.ts` — `interactive` 는 권한이 아니라 질문이다.
        // 승인 카드를 소모하지 않고 `ask_user` 의 질문 카드로 보낸다.
        crate::permissions::PolicyDecision::Ask if spec_permission == "interactive" => {
            return Ok(PermissionDecision::Allowed)
        }
        crate::permissions::PolicyDecision::Ask => {}
    }
    // 이번 실행 동안 허용 (`allowForRun`) — ReadOnly 차단 및 interactive 질문 분기를 통과한 뒤에는
    // critical · 작업공간 밖 경로 · 민감 파일 · guarded 동작까지 전부 재확인 없이 force-all 허용한다.
    // (메모리 전용, 디스크 `trust.json` 미저장)
    if *allow_for_run {
        return Ok(PermissionDecision::Allowed);
    }
    // critical — 웹뷰 카드에 표시.
    let critical_cmd = if tc.name == "bash" {
        crate::permissions::classify_command(input["command"].as_str().unwrap_or("")).critical
    } else {
        false
    };
    // 신뢰된 scope 의 non-critical 도구는 카드를 건너뛴다(원본 `TrustStore`).
    let scope = crate::trust::tool_scope(
        &tc.name,
        input["path"].as_str(),
    );
    // 작업공간 밖 경로는 신뢰 지름길을 타지 않는다 (원본 `outside_workspace` lane).
    // `trust.rs` 규칙이 "경로 없는 규칙 = 이 작업공간에서 이 도구"로 넓어졌으므로,
    // 이 겹이 없으면 작업공간 밖 쓰기까지 그 규칙으로 통과한다.
    let outside = input["path"]
        .as_str()
        .map(|p| !crate::workspace_guard::is_within_workspace(cwd, std::path::Path::new(p)))
        .unwrap_or(false);
    let sensitive = matches!(spec_permission.as_str(), "write" | "execute")
        && crate::permissions::is_sensitive_write_target(input, cwd);
    let critical = critical_cmd || outside || sensitive;
    if outside {
        renderer.event(&json!({
            "type": "userMessage",
            "event": { "message": format!("작업공간 밖 경로 — {p}", p = input["path"].as_str().unwrap_or("")), "level": "warning" },
        }));
    }
    // 삭제 · 작업공간 밖 쓰기는 "항상 허용" 규칙으로 건너뛰지 않는다 — 매번 묻는다 (QA BUG-007).
    let guarded = crate::permissions::confirmation_reason(&spec_permission, input, cwd);
    if let Some(reason) = guarded {
        if !outside {
            renderer.event(&json!({
                "type": "userMessage",
                "event": { "message": format!("확인이 필요한 동작 — {reason}"), "level": "warning" },
            }));
        }
    }
    if !critical && guarded.is_none() && trust.is_trusted(&scope) {
        return Ok(PermissionDecision::Allowed);
    }
    // 원본 `CliPermissionPrompter` — `--yes` 는 non-critical 을 즉시 통과시킨다
    // (사람을 부르는 횟수를 최소로). critical 은 계속 기다린다.
    if yes && !critical {
        return Ok(PermissionDecision::Allowed);
    }
    // 터미널 모드 — stdin 에서 y/n(원본 `CliPermissionPrompter`).
    if terminal {
        let reason = format!("{} {}", tc.name, input.to_string());
        let mut read = crate::tty::stdin_lines();
        match crate::tty::prompt_permission(&mut read, &tc.name, &reason) {
            Some(true) => {
                if !critical && guarded.is_none() {
                    trust.trust(&scope);
                    let _ = trust.save(cwd);
                }
                return Ok(PermissionDecision::Allowed);
            }
            Some(false) | None => return Ok(PermissionDecision::Denied),
        }
    }
    // 카드.
    let request_id = uuid::Uuid::new_v4().simple().to_string();
    // 삭제 · 작업공간 밖 쓰기는 카드에 사유를 앞세운다 — 사용자는 "왜 묻는지" 를 카드에서 본다.
    let reason = match guarded {
        Some(why) => format!("[{why}] {} {}", tc.name, input),
        None => format!("{} {}", tc.name, input),
    };
    renderer.event(&json!({
        "type": "permission-request",
        "requestId": request_id,
        "tool": tc.name,
        "reason": reason,
        "input": input,
        "critical": critical,
        // 삭제 · 작업공간 밖 쓰기는 trust 지름길을 타지 않는다(위). 그런데 "항상 허용" 을 보이면
        // 누른 순간 `tool:bash` 같은 **도구 전체** 규칙이 저장되고, 정작 다음 삭제는 다시 묻는다 —
        // 이름과 효과가 둘 다 어긋나는 버튼이다 (QA 2026-11-21 BUG-023). 그래서 감춘다.
        "cannotRemember": critical || guarded.is_some(),
    }));
    // 조종 파일에서 응답을 기다린다. `abort-redirect` 가 오면 대기를 풀고 중단.
    let deadline = tokio::time::Instant::now() + Duration::from_millis(settings.interactive_control_timeout_ms);
    // 대기 등록 — 원본 `PendingInteractions`(L-05): 이 카드가 대기 중임을 한 곳에 기록한다.
    let mut pending = crate::p16_admission::PendingInteractions::new();
    pending.register(&request_id, crate::p16_admission::InteractionKind::Permission);
    loop {
        for msg in read_inbox(control_file) {
            // 중단 — 승인 대기를 풀어야 실행이 신속히 끝난다(원본 ②-C).
            // 조종 분류는 `parse_control_prompts` 한 곳을 쓴다.
            let aborted = crate::p16_admission::parse_control_prompts(&msg)
                .iter()
                .any(|p| p.mode == crate::p16_admission::QueuedPromptMode::AbortRedirect);
            if aborted {
                // 웹뷰 카드가 paused 로 남지 않게 결과를 내보낸다.
                pending.abort_all();
                renderer.event(&json!({
                    "type": "permission-result",
                    "requestId": request_id,
                    "approved": false,
                }));
                return Ok(PermissionDecision::Aborted);
            }
            // 응답 매칭 — 원본 `parseControlResponses`(L-05).
            for r in crate::p16_admission::parse_control_responses(&msg) {
                if r.id != request_id {
                    eprintln!("[control] response for unknown or already-settled id {}", r.id);
                    continue;
                }
                if !pending.settle(&r.id, &r.answer) {
                    eprintln!("[control] response for unknown or already-settled id {}", r.id);
                    continue;
                }
                let decision = apply_permission_response(
                    &r.answer,
                    critical,
                    guarded.is_some(),
                    &scope,
                    cwd,
                    trust,
                    allow_for_run,
                );
                renderer.event(&json!({
                    "type": "permission-result",
                    "requestId": request_id,
                    "approved": matches!(decision, PermissionDecision::Allowed),
                }));
                return Ok(decision);
            }
        }
        if tokio::time::Instant::now() > deadline {
            // 타임아웃 — 거부.
            renderer.event(&json!({
                "type": "permission-result",
                "requestId": request_id,
                "approved": false,
            }));
            return Ok(PermissionDecision::Denied);
        }
        tokio::time::sleep(Duration::from_millis(POLL_MS)).await;
    }
}

/// 질문 — 웹뷰에 내고 조종 파일에서 답을 기다린다.
/// `None` 은 중단 — 조종 파일에서 `abort-redirect` 가 왔다.
async fn ask_user(
    renderer: &mut WebviewRenderer,
    control_file: &Path,
    input: &Value,
    terminal: bool,
    card_wait_ms: u64,
) -> anyhow::Result<Option<String>> {
    // 터미널 모드 — stdin 에서 답변(원본 `CliQuestionHandler`).
    if terminal {
        let question = input["question"].as_str().unwrap_or("");
        let choices: Vec<String> = input["choices"]
            .as_array()
            .map(|a| a.iter().filter_map(|c| c.as_str().map(String::from)).collect())
            .unwrap_or_default();
        let default = input["defaultAnswer"].as_str().unwrap_or("");
        let mut read = crate::tty::stdin_lines();
        return Ok(Some(crate::tty::prompt_question(&mut read, question, &choices, default)));
    }
    let question_id = uuid::Uuid::new_v4().simple().to_string();
    renderer.event(&json!({
        "type": "user-question",
        "questionId": question_id,
        "question": input["question"].as_str().unwrap_or(""),
        "choices": input.get("choices").cloned().unwrap_or(json!([])),
        "defaultAnswer": input.get("defaultAnswer").cloned().unwrap_or(Value::Null),
    }));
    let deadline = tokio::time::Instant::now() + Duration::from_millis(card_wait_ms);
    let mut pending = crate::p16_admission::PendingInteractions::new();
    pending.register(&question_id, crate::p16_admission::InteractionKind::Question);
    loop {
        for msg in read_inbox(control_file) {
            // 조종 분류는 `parse_control_prompts` 한 곳 (L-05).
            let aborted = crate::p16_admission::parse_control_prompts(&msg)
                .iter()
                .any(|p| p.mode == crate::p16_admission::QueuedPromptMode::AbortRedirect);
            if aborted {
                // 웹뷰 질문 카드가 남지 않게 취소 결과를 내보낸다.
                pending.abort_all();
                renderer.event(&json!({
                    "type": "user-answer",
                    "questionId": question_id,
                    "answered": false,
                }));
                return Ok(None);
            }
            for r in crate::p16_admission::parse_control_responses(&msg) {
                if r.id != question_id || !pending.settle(&r.id, &r.answer) {
                    eprintln!("[control] response for unknown or already-settled id {}", r.id);
                    continue;
                }
                let answer = r.answer.answer.unwrap_or_default();
                renderer.event(&json!({
                    "type": "user-answer",
                    "questionId": question_id,
                    "answered": true,
                }));
                return Ok(Some(answer));
            }
        }
        if tokio::time::Instant::now() > deadline {
            let default = input["defaultAnswer"].as_str().unwrap_or("").to_string();
            renderer.event(&json!({
                "type": "user-answer",
                "questionId": question_id,
                "answered": !default.is_empty(),
            }));
            return Ok(Some(default));
        }
        tokio::time::sleep(Duration::from_millis(POLL_MS)).await;
    }
}

/// 단일 sub-agent 실행 — 원본 `SubagentRunner`(delegate_task).
///
/// `objective` 를 시스템 메시지로, 도구 없이 프로바이더 턴을 돌려 최종 텍스트를 반환한다.
/// (도구 없음 — sub-agent 은 읽기/분석 전용. max 5턴.)
pub async fn run_subagent(settings: &Settings, objective: &str) -> anyhow::Result<String> {
    let provider = Provider::connect(settings);
    let mut history: Vec<Value> = vec![
        json!({
            "role": "system",
            "content": "당신은 단일 작업을 수행하는 sub-agent 이다. 주어진 작업을 완결하고 최종 결과만 텍스트로 답한다. 도구를 사용할 수 없다."
        }),
        json!({ "role": "user", "content": objective }),
    ];
    let mut final_text = String::new();
    for _ in 0..5 {
        let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        let turn = provider.chat(&history, &[], &cancel_rx).await?;
        if turn.tool_calls.is_empty() {
            final_text = turn.text;
            break;
        }
        history.push(json!({ "role": "assistant", "content": turn.text }));
        for tc in &turn.tool_calls {
            history.push(json!({
                "role": "tool",
                "tool_call_id": tc.id,
                "content": "sub-agent 은 도구를 사용할 수 없다."
            }));
        }
    }
    Ok(final_text)
}

/// 위험 bash 인지 — 원본 `CriticalActionClassifier`(permissions.rs).
fn is_critical(name: &str, input: &Value) -> bool {
    if name != "bash" {
        return false;
    }
    crate::permissions::classify_command(input["command"].as_str().unwrap_or("")).critical
}



/// 세션 파일에서 이 작업공간의 대화 이력을 읽는다.
fn load_history(session_file: &Path) -> Vec<Value> {
    let raw = match std::fs::read_to_string(session_file) {
        Ok(r) => r,
        Err(_) => return vec![],
    };
    let v: Value = match serde_json::from_str(&raw) {
        Ok(v) => v,
        Err(_) => return vec![],
    };
    // **활성 대화**를 잇는다 — `ui-session new|load` 가 고른 것, 없으면 마지막.
    let mut msgs = crate::session::active_index(&v)
        .and_then(|i| v["conversations"][i]["messages"].as_array().cloned())
        .unwrap_or_default();
    // 맨 앞 system 은 매 실행 새로 만든다. 과거 판은 첫 저장 때 system 까지 써서
    // 다음 실행이 `system,system,…` 을 보내고 서버가 500 을 냈다 (QA BUG-001).
    // 읽을 때 걷어내므로 이미 그렇게 저장된 세션 파일도 그대로 다시 쓸 수 있다.
    let lead = leading_system_count(&msgs);
    msgs.drain(..lead);
    msgs
}

/// 맨 앞에 연속으로 놓인 system 메시지 수.
fn leading_system_count(msgs: &[Value]) -> usize {
    msgs.iter().take_while(|m| m["role"] == "system").count()
}

/// 읽을 수 없는 세션 파일을 덮어쓰기 전에 옆에 보관한다 (QA BUG-013).
fn backup_unreadable_session(session_file: &Path, raw: &str) {
    if raw.trim().is_empty() {
        return;
    }
    let name = format!(
        "{}.corrupted.{}",
        session_file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        now_ms()
    );
    let _ = std::fs::write(session_file.with_file_name(name), raw);
}

/// AGG-001: 크로스 프로세스 세션 파일 락 (RAII — Drop 시 자동 해제).
struct SessionFileLock(std::path::PathBuf);

impl SessionFileLock {
    fn acquire(session_file: &Path) -> Self {
        let lock_path = session_file.with_extension("json.lock");
        if let Some(parent) = lock_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&lock_path)
            {
                Ok(_) => return SessionFileLock(lock_path),
                Err(_) => {
                    // 15초 이상 오래된 stale 락은 회수한다.
                    if let Ok(meta) = std::fs::metadata(&lock_path) {
                        if let Ok(modified) = meta.modified() {
                            if modified.elapsed().unwrap_or_default() > Duration::from_secs(15) {
                                let _ = std::fs::remove_file(&lock_path);
                                continue;
                            }
                        }
                    }
                    if std::time::Instant::now() >= deadline {
                        return SessionFileLock(lock_path);
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
        }
    }
}

impl Drop for SessionFileLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// 대화 이력을 세션 파일에 쓴다 (락 + 델타 병합 + 쓰기 실패 시 명시적 오류 보고).
fn save_history_delta(
    session_file: &Path,
    run_id: &str,
    history: &[Value],
    saved_cursor: &mut usize,
    workspace: Option<&Path>,
) -> anyhow::Result<()> {
    if let Some(parent) = session_file.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _lock = SessionFileLock::acquire(session_file);
    let raw = std::fs::read_to_string(session_file).ok();
    let parsed: Option<Value> = raw.as_ref().and_then(|r| serde_json::from_str(r).ok());
    let mut v: Value = parsed.unwrap_or(Value::Null);
    if !v.is_object() {
        if let Some(r) = raw.as_ref() {
            backup_unreadable_session(session_file, r);
        }
        v = json!({ "conversations": [] });
    }
    let body = &history[leading_system_count(history)..];
    let delta: &[Value] = if body.len() > *saved_cursor {
        &body[*saved_cursor..]
    } else {
        &[]
    };
    let convs = v
        .as_object_mut()
        .unwrap()
        .entry("conversations")
        .or_insert_with(|| json!([]));
    if !convs.is_array() {
        *convs = json!([]);
    }
    let ws_str = workspace.map(|p| p.to_string_lossy().into_owned());
    let active = crate::session::active_index(&v);
    let convs = v["conversations"].as_array_mut().unwrap();
    if let Some(last) = active.and_then(|i| convs.get_mut(i)) {
        if last.is_object() {
            last["updatedAt"] = json!(chrono_now());
            // BUG-014: 커스텀 세션 파일에도 workspaceRoot 를 기록해 `sessions list --cwd` 필터가 동작하게 한다.
            if let Some(ref ws) = ws_str {
                if last.get("workspaceRoot").and_then(|x| x.as_str()).unwrap_or("").is_empty() {
                    last["workspaceRoot"] = json!(ws);
                }
            }
        }
        let msgs = last
            .as_object_mut()
            .and_then(|o| o.get_mut("messages"))
            .and_then(|m| m.as_array_mut());
        if let Some(msgs) = msgs {
            let lead = leading_system_count(msgs);
            msgs.drain(..lead);
            msgs.extend(delta.iter().cloned());
        }
    } else {
        let mut rec = json!({
            "id": run_id,
            "createdAt": chrono_now(),
            "updatedAt": chrono_now(),
            "messages": if delta.is_empty() { body } else { delta },
        });
        if let Some(ref ws) = ws_str {
            rec["workspaceRoot"] = json!(ws);
        }
        convs.push(rec);
    }
    let s = serde_json::to_string_pretty(&v)?;
    if let Err(e) = std::fs::write(session_file, s) {
        eprintln!("connect-engine: 세션 저장 실패 ({}): {e}", session_file.display());
        anyhow::bail!("세션 저장 실패 ({}): {e}", session_file.display());
    }
    *saved_cursor = body.len();
    // C-5: 원본 확장(C#/TS)이 읽는 `sessions/latest-<key>.json` 에도 미러한다.
    let _ = crate::session::mirror_to_original_for(session_file, workspace);
    Ok(())
}

/// 대화 이력을 세션 파일에 쓴다 (중간 저장 · 단위 테스트 호환 진입점).
#[allow(dead_code)]
fn save_history(session_file: &Path, run_id: &str, history: &[Value]) {
    let body = &history[leading_system_count(history)..];
    let existing = load_history(session_file).len();
    let mut cursor = existing.min(body.len());
    let _ = save_history_delta(session_file, run_id, history, &mut cursor, None);
}

/// G-08 (p9) — 회상 블록 (원본 `TurnRecall`): 압축이 있었던 세션의 새 실제 사용자
/// 턴에서 그 턴 글로 검색해 점수 기준 항목을 통째로 예산까지. 게이트는
/// `contextStore.recall.onTurn` (기본 꺼짐) — 꺼져 있으면 None (요청 본문이 수정 전과 동일).
fn turn_recall_block(
    journal: &crate::journal::EventJournal,
    settings: &Settings,
    prompt: &str,
    delivered: &mut std::collections::HashSet<(String, String)>,
) -> Option<String> {
    let cs = settings.raw.get("contextStore")?;
    if !cs.get("enabled").and_then(|v| v.as_bool()).unwrap_or(false) {
        return None;
    }
    if !cs
        .pointer("/recall/onTurn")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        return None;
    }
    if prompt.trim().is_empty() || !journal.has_compacted_out() {
        return None;
    }
    // 원본 maxBytes 기본 1,536 (256~16,384), minScore 0.5, 후보 12.
    let max_bytes = cs
        .pointer("/recall/maxBytes")
        .and_then(|v| v.as_u64())
        .unwrap_or(1536) as usize;
    let store = crate::context_store::ContextStore::open(&journal_workspace(journal)).ok()?;
    let hits = store
        .search(&[prompt.chars().take(1900).collect::<String>()], 12, true)
        .ok()?;
    let items: Vec<crate::p19_undo::RecallItem> = hits
        .iter()
        .map(|h| crate::p19_undo::RecallItem {
            source_type: "message".to_string(),
            source_id: h.id.clone(),
            // 원본은 0~1 정규화 점수 (RRF) — Rust 검색의 rank 는 FTS bm25 (음수, 작을수록 좋은 순).
            // 정렬 순서를 유지하도록 반전 부호로 정규화한다 (정렬 결과 동일, 게이트는 원본 기준).
            score: -h.rank,
            bytes: store.retrieve(&h.id).map(|c| c.len()).unwrap_or(0),
        })
        .collect();
    let sel = crate::p19_undo::select_recall_items(&items, max_bytes, 0.5, delivered);
    if sel.selected.is_empty() {
        return None;
    }
    for i in &sel.selected {
        delivered.insert((i.source_type.clone(), i.source_id.clone()));
    }
    let block = crate::p19_undo::render_recall_block(max_bytes, &sel.selected, &|i| {
        let text = store.retrieve(&i.source_id)?;
        Some((
            i.source_id.clone(),
            "assistant".to_string(),
            0,
            String::new(),
            text,
        ))
    });
    (!block.is_empty()).then_some(block)
}

/// 저널의 작업공간 — journal.rs 의 워크스페이스 경로를 꺼낸다 (p19 배선용 게터).
fn journal_workspace(journal: &crate::journal::EventJournal) -> std::path::PathBuf {
    journal.workspace_path()
}

/// G-24 (p11) — 설정의 OTLP 엔드포인트 (`optional.otel.endpoint`). 래퍼가 configured 라고
/// 판정한 경우에만 호출된다 (엔드포인트 없는 상태면 여기서도 빈 문자열 → 전송 안 함).
fn otlp_endpoint(settings: &Value) -> String {
    settings
        .pointer("/optional/otel/endpoint")
        .or_else(|| settings.pointer("/otel/endpoint"))
        .or_else(|| settings.pointer("/telemetry/endpoint"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string()
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or_default()
}

fn chrono_now() -> String {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs().to_string())
        .unwrap_or_default()
}

/// 세션 목록 — `ui-sessions`.
pub fn list_sessions(session_file: &Path) -> Vec<Value> {
    crate::session::list_conversations(session_file)
}

/// 시스템 프롬프트에 주입할 활성 스킬 카탈로그를 생성한다.
/// 엔트리 수(최대 24개)·총 바이트(최대 3,200B)·설명 길이(최대 80B, UTF-8 경계)를 제한해
/// 로컬 스킬이 많아도 초기 턴 토큰이 폭증하지 않도록 한다(전체 조회는 `skill_lookup` 사용).
pub(crate) fn format_active_skills_catalog(skills: &[crate::p11_runtime::SkillRecord]) -> String {
    const MAX_SKILLS: usize = 24;
    const MAX_BYTES: usize = 3_200;
    const MAX_DESC_BYTES: usize = 80;

    if skills.is_empty() {
        return String::new();
    }

    let total = skills.len();
    let mut out = String::from("\n\nActive Skills (use skill_lookup to read full instructions):");
    let mut included = 0usize;

    for sk in skills.iter().take(MAX_SKILLS) {
        let desc = sk.description.trim();
        let line = if desc.is_empty() {
            format!("\n- {}", sk.name)
        } else {
            let mut end = desc.len().min(MAX_DESC_BYTES);
            while end > 0 && !desc.is_char_boundary(end) {
                end -= 1;
            }
            let snippet = if end < desc.len() {
                format!("{}…", &desc[..end])
            } else {
                desc.to_string()
            };
            format!("\n- {}: {}", sk.name, snippet)
        };

        let next_remaining = total.saturating_sub(included + 1);
        let footer_reserve = if next_remaining > 0 {
            format!(
                "\n… (+{} more skills; call skill_lookup to search all {} skills)",
                next_remaining, total
            )
            .len()
        } else {
            0
        };

        if out.len() + line.len() + footer_reserve > MAX_BYTES {
            break;
        }
        out.push_str(&line);
        included += 1;
    }

    let remaining = total.saturating_sub(included);
    if remaining > 0 {
        out.push_str(&format!(
            "\n… (+{} more skills; call skill_lookup to search all {} skills)",
            remaining, total
        ));
    }

    out
}

/// slash command 워크플로 파싱 — 원본 `SlashCommandRegistry` (slash.rs).
/// 실행 경로는 `parse_with_objective`(목적 텍스트 포함)를 쓰므로 이건 시험 전용.
#[cfg(test)]
fn parse_workflow(prompt: &str) -> Option<&'static str> {
    crate::slash::SlashCommandRegistry::new().parse(prompt)
}

/// 워크플로 실행 — plan/goal/multi-edit 모듈을 쓴다 (기본 설정 위임).
#[allow(dead_code)]
async fn run_workflow(
    name: &str,
    objective: &str,
    cwd: &Path,
    verifier: &CompletionVerifier,
    provider: &Provider,
    undo: &mut UndoManager,
) -> Value {
    let default_settings = Settings::default();
    run_workflow_with_settings(name, objective, cwd, verifier, provider, undo, &default_settings).await
}

/// 워크플로 실행 — `goal.*` · `plan.*` · `multiEdit.*` 설정 반영.
async fn run_workflow_with_settings(
    name: &str,
    objective: &str,
    cwd: &Path,
    verifier: &CompletionVerifier,
    provider: &Provider,
    undo: &mut UndoManager,
    settings: &Settings,
) -> Value {
    // BUG-003: OMC 슬래시 4종은 인자(서브커맨드)가 비어 있을 때 명령 이름을 덮어쓰면 안 된다.
    let raw_args = objective.trim();
    // 목적 텍스트가 없으면 워크플로 이름을 쓴다 (plan-execute·goal 등 기동 동작 유지).
    let objective = if raw_args.is_empty() { name } else { raw_args };
    let max_phases = settings.raw_u64("plan.maxPhases", 8).clamp(1, 99) as usize;
    let llm_decomp = settings.raw_bool("plan.llmDecomposition", true);
    let goal_max_iter = settings.raw_u64("goal.maxIterations", 5).clamp(1, 999) as u32;
    let multi_agents = settings.raw_u64("multiEdit.maxAgents", 2).clamp(1, 16) as usize;
    match name {
        "plan-execute" => {
            let mut orch = crate::plan::PlanOrchestrator::new(cwd);
            let mut phases = if llm_decomp {
                crate::plan::decompose(objective, provider)
                    .await
                    .unwrap_or_else(|| vec!["분석".into(), "구현".into(), "검증".into()])
            } else {
                vec!["분석".into(), "구현".into(), "검증".into()]
            };
            phases.truncate(max_phases);
            let result = orch.execute(
                objective,
                phases,
                |phase| (true, format!("{phase} 완료")),
                Some(verifier),
            );
            result
        }
        // 되돌리기 (Phase 4-4) — 지난 실행의 체크포인트를 되감고 파일을 복원한다.
        "undo" => match undo.rewind_last(None) {
            Ok(restored) => {
                let _ = undo.save(cwd);
                json!({ "ok": !restored.is_empty(), "restored": restored, "rewind": true })
            }
            // 원본 buildRestorePlan/restorable — 충돌이면 되감지 않고 사유를 돌려준다.
            Err(blocked) => blocked,
        },
        "redo" => match undo.redo_last(None) {
            Ok(restored) => {
                let _ = undo.save(cwd);
                json!({ "ok": !restored.is_empty(), "restored": restored, "rewind": false })
            }
            Err(blocked) => blocked,
        },
        "goal" => {
            let mut rt = crate::goal::GoalRuntime::new(cwd, goal_max_iter);
            let result = rt.run("goal", |_g, i| (format!("iter {i}"), i >= 1));
            result
        }
        "ultrawork" => {
            let orch = crate::multiedit::MultiEditOrchestrator::new(cwd);
            let tasks: Vec<String> = (1..=multi_agents).map(|i| format!("task-{i}")).collect();
            let results = orch.execute(tasks, |_id, _wt| (true, "done".into()));
            orch.worktrees.cleanup();
            crate::multiedit::MultiEditOrchestrator::summarize(&results)
        }
        "autopilot" => {
            // 전체 자율 — plan + goal + verify.
            let mut orch = crate::plan::PlanOrchestrator::new(cwd);
            let mut phases = if llm_decomp {
                crate::plan::decompose(objective, provider)
                    .await
                    .unwrap_or_else(|| vec!["분석".into(), "구현".into(), "검증".into()])
            } else {
                vec!["분석".into(), "구현".into(), "검증".into()]
            };
            phases.truncate(max_phases);
            let plan = orch.execute(
                objective,
                phases,
                |phase| (true, format!("{phase} 완료")),
                Some(verifier),
            );
            let mut rt = crate::goal::GoalRuntime::new(cwd, goal_max_iter.min(50));
            let goal = rt.run("autopilot", |_g, i| (format!("iter {i}"), i >= 1));
            json!({ "ok": true, "plan": plan, "goal": goal })
        }
        "multi-edit" => {
            let orch = crate::multiedit::MultiEditOrchestrator::new(cwd);
            let tasks: Vec<String> = (1..=multi_agents).map(|i| format!("task-{i}")).collect();
            let results = orch.execute(tasks, |_id, _wt| (true, "done".into()));
            orch.worktrees.cleanup();
            crate::multiedit::MultiEditOrchestrator::summarize(&results)
        }
        // G-07 (p8) — OMC 카탈로그 4종 배선: 원본 SlashCommandRegistry 의 슬래시 커맨드 4종.
        // permission/설정 게이트는 원본처럼 live 설정에서 읽는다.
        "omc-agents" => crate::omc::slash_omc_agents(raw_args),
        "hooks" => {
            let s = crate::config::Settings::load(&None).unwrap_or_default();
            crate::omc::slash_hooks(cwd, s.permission_mode.as_str(), raw_args)
        }
        "ccg" => {
            let s = crate::config::Settings::load(&None).unwrap_or_default();
            crate::omc::slash_ccg(cwd, s.permission_mode.as_str(), &s.raw, raw_args)
        }
        "skill" => {
            let s = crate::config::Settings::load(&None).unwrap_or_default();
            crate::omc::slash_skill(cwd, s.permission_mode.as_str(), raw_args)
        }
        // 원본 v1.8.2~v1.8.5 추가 슬래시 명령 3종 (/rename · /storage · /addons).
        "rename" => {
            if raw_args.is_empty() {
                json!({
                    "ok": false,
                    "kind": "error",
                    "message": "Usage: /rename <title>",
                })
            } else {
                let sf = crate::session::default_session_file(&Some(cwd.to_path_buf()));
                let ok = crate::session::rename_active_conversation(&sf, raw_args).unwrap_or(false);
                json!({
                    "ok": ok,
                    "kind": "text",
                    "title": raw_args,
                    "text": if ok {
                        format!("Renamed active session to \"{raw_args}\".")
                    } else {
                        "No active session to rename.".to_string()
                    },
                })
            }
        }
        "storage" => slash_storage_report(cwd, raw_args),
        "addons" => slash_addons_report(cwd, raw_args),
        "plugin" => crate::claude_compat::slash_plugin(cwd, raw_args),
        "agent-manager" => crate::agent_manager::slash_agent_manager(cwd, raw_args),
        "ponytail" => {
            // Ponytail 모드 — 최소 코드(자율 실행은 plan 기반).
            let mut orch = crate::plan::PlanOrchestrator::new(cwd);
            let plan = orch.execute(
                "ponytail",
                vec!["최소 변경".into(), "검증".into()],
                |phase| (true, format!("{phase} 완료")),
                Some(verifier),
            );
            plan
        }
        _ => json!({ "ok": false, "error": "unknown workflow" }),
    }
}

/// 원본 `src/ui/slashCommands/storageCommand.ts` (`/storage [status|migrate]`).
fn slash_storage_report(cwd: &Path, sub: &str) -> Value {
    let sub = if sub.is_empty() { "status" } else { sub.split_whitespace().next().unwrap_or("status") };
    if !matches!(sub, "status" | "migrate") {
        return json!({
            "ok": false,
            "kind": "error",
            "message": format!("Unknown /storage subcommand \"{sub}\". Use: status | migrate."),
        });
    }
    fn measure_dir(dir: &Path, budget: &mut usize) -> (u64, usize) {
        if !dir.is_dir() || *budget == 0 {
            return (0, 0);
        }
        let mut bytes = 0u64;
        let mut files = 0usize;
        if let Ok(rd) = std::fs::read_dir(dir) {
            for entry in rd.flatten() {
                if *budget == 0 {
                    break;
                }
                *budget -= 1;
                if let Ok(ft) = entry.file_type() {
                    if ft.is_symlink() {
                        continue;
                    }
                    let p = entry.path();
                    if ft.is_file() {
                        bytes += entry.metadata().map(|m| m.len()).unwrap_or(0);
                        files += 1;
                    } else if ft.is_dir() {
                        let (b, f) = measure_dir(&p, budget);
                        bytes += b;
                        files += f;
                    }
                }
            }
        }
        (bytes, files)
    }
    let data_root = crate::session::data_root();
    let sess_file = crate::session::default_session_file(&Some(cwd.to_path_buf()));
    let ws_data_dir = sess_file.parent().unwrap_or(&data_root);
    let log_dir = crate::exec_log::resolve_logs_dir(cwd);
    let env_file = crate::session::shared_env_path();
    let mut budget = 5000usize;
    let (ws_bytes, ws_files) = measure_dir(ws_data_dir, &mut budget);
    let (log_bytes, log_files) = measure_dir(&log_dir, &mut budget);
    let (local_bytes, local_files) = measure_dir(&cwd.join(".connect-code"), &mut budget);
    let text = format!(
        "Storage ({sub}):\n- Shared folder: {}\n- Shared .env: {}\n- Shared logs ({}): {} B, {} file(s)\n- Workspace data: {} ({} B, {} file(s))\n- Workspace .connect-code: {} B, {} file(s)",
        data_root.display(),
        env_file.display(),
        log_dir.display(),
        log_bytes,
        log_files,
        ws_data_dir.display(),
        ws_bytes,
        ws_files,
        local_bytes,
        local_files
    );
    json!({
        "ok": true,
        "kind": "text",
        "dataRoot": data_root.to_string_lossy(),
        "sharedEnv": env_file.to_string_lossy(),
        "logsDir": log_dir.to_string_lossy(),
        "workspaceDataDir": ws_data_dir.to_string_lossy(),
        "workspaceBytes": ws_bytes,
        "workspaceFiles": ws_files,
        "text": text,
    })
}

/// 원본 `src/ui/slashCommands/addonsCommand.ts` + Claude Code 호환 계층 (`/addons [list|status|register|unregister|inspect]`).
fn slash_addons_report(cwd: &Path, sub: &str) -> Value {
    crate::claude_compat::slash_addons(cwd, sub)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agents_rules_found_in_cwd() {
        let dir = std::env::temp_dir().join("connect-agents-test");
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join("AGENTS.md");
        std::fs::write(&file, "rule one").unwrap();
        let msg = crate::hooks::RulesInjectorHook::inject(&dir);
        assert!(msg.is_some());
        assert!(msg.unwrap()["content"].as_str().unwrap().contains("rule one"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn agents_rules_none_when_absent() {
        let dir = std::env::temp_dir().join("connect-agents-test-none");
        let _ = std::fs::create_dir_all(&dir);
        // AGENTS.md 가 없으면 None.
        let msg = crate::hooks::RulesInjectorHook::inject(&dir);
        assert!(msg.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// BUG-001 회귀 — 세션 파일이 배열(객체 아님)이어도 저장 시 패닉하지 않는다.
    #[test]
    fn save_history_survives_non_object_session() {
        let dir = std::env::temp_dir().join(format!("connect-save-arr-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join("session.json");
        std::fs::write(&file, "[]").unwrap();
        let history = vec![json!({ "role": "user", "content": "hi" })];
        save_history(&file, "run-1", &history);
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert!(v.is_object());
        assert_eq!(v["conversations"].as_array().unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// BUG-001 회귀 — 세션 파일의 `conversations` 가 배열이 아니어도 패닉하지 않는다.
    #[test]
    fn save_history_survives_bad_conversations() {
        let dir = std::env::temp_dir().join(format!("connect-save-bad-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join("session.json");
        std::fs::write(&file, "{\"conversations\":\"nope\"}").unwrap();
        let history = vec![json!({ "role": "user", "content": "hi" })];
        save_history(&file, "run-1", &history);
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(v["conversations"].as_array().unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_workflow_matches() {
        assert_eq!(parse_workflow("/plan-execute do X"), Some("plan-execute"));
        assert_eq!(parse_workflow("/goal ship it"), Some("goal"));
        assert_eq!(parse_workflow("/ralph ship it"), Some("goal"));
        assert_eq!(parse_workflow("/ultrawork"), Some("ultrawork"));
        assert_eq!(parse_workflow("/autopilot"), Some("autopilot"));
        assert_eq!(parse_workflow("/multi-edit"), Some("multi-edit"));
        assert_eq!(parse_workflow("/ponytail"), Some("ponytail"));
        assert_eq!(parse_workflow("hello"), None);
        assert_eq!(parse_workflow("/unknown"), None);
    }

    fn stub_provider() -> Provider {
        let mut s = crate::config::Settings::default();
        s.base_url = "stub://default".into();
        s.model = "stub-model".into();
        Provider::connect(&s)
    }

    #[tokio::test]
    async fn run_workflow_plan() {
        let dir = std::env::temp_dir().join(format!("connect-wf-plan-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let v = CompletionVerifier::new(vec![]);
        let p = stub_provider();
        let mut undo = crate::undo::UndoManager::new(&dir);
        let r = run_workflow("plan-execute", "", &dir, &v, &p, &mut undo).await;
        assert_eq!(r["ok"], true);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn run_workflow_goal() {
        let dir = std::env::temp_dir().join(format!("connect-wf-goal-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let v = CompletionVerifier::new(vec![]);
        let p = stub_provider();
        let mut undo = crate::undo::UndoManager::new(&dir);
        let r = run_workflow("goal", "", &dir, &v, &p, &mut undo).await;
        assert_eq!(r["status"], "done");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn run_workflow_ultrawork() {
        let dir = std::env::temp_dir().join(format!("connect-wf-ultra-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let v = CompletionVerifier::new(vec![]);
        let p = stub_provider();
        let mut undo = crate::undo::UndoManager::new(&dir);
        let r = run_workflow("ultrawork", "", &dir, &v, &p, &mut undo).await;
        assert_eq!(r["ok"], 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn build_smart_router_uses_configured_light_and_heavy_models() {
        let mut s = Settings::default();
        s.model = "qwen_3.8".into();
        s.raw = json!({
            "smartRouter": {
                "enabled": true,
                "lightModel": "swift-1.5-iq3_xxs",
                "heavyModel": "qwen_3.8",
                "smallThreshold": 500
            }
        });
        let router = build_smart_router(&s);
        let small_dec = router.route("안녕", 0).unwrap();
        assert_eq!(small_dec.model, "swift-1.5-iq3_xxs");
        let heavy_dec = router.route("프로젝트 전체 리팩터링", 5).unwrap();
        assert_eq!(heavy_dec.model, "qwen_3.8");
    }

    #[test]
    fn active_skills_catalog_caps_entries_and_bytes() {
        use crate::p11_runtime::SkillRecord;

        assert!(format_active_skills_catalog(&[]).is_empty());

        let small = vec![SkillRecord {
            name: "utf8-skill".into(),
            description: "가나다라마바사아자차카타파하가나다라마바사아자차카타파하".repeat(2),
            ..Default::default()
        }];
        let small_out = format_active_skills_catalog(&small);
        assert!(small_out.contains("- utf8-skill: "));
        assert!(small_out.contains('…'));
        assert!(!small_out.contains("more skills"));

        let fifty: Vec<SkillRecord> = (0..50)
            .map(|i| SkillRecord {
                name: format!("skill-{i:02}"),
                description: "description text padded enough to test catalog truncation cleanly ".repeat(3),
                ..Default::default()
            })
            .collect();
        let capped = format_active_skills_catalog(&fifty);
        assert!(
            capped.len() <= 3_200,
            "catalog exceeded 3200 bytes: {}",
            capped.len()
        );
        let entry_lines = capped.lines().filter(|l| l.starts_with("- ")).count();
        assert!(entry_lines <= 24 && entry_lines > 0, "entry_lines={entry_lines}");
        assert!(capped.contains("more skills; call skill_lookup to search all 50 skills"));

        let wide_names: Vec<SkillRecord> = (0..30)
            .map(|i| SkillRecord {
                name: format!("very-long-skill-name-{i:02}-{}", "x".repeat(160)),
                description: "desc".into(),
                ..Default::default()
            })
            .collect();
        let byte_capped = format_active_skills_catalog(&wide_names);
        assert!(byte_capped.len() <= 3_200, "byte_capped len={}", byte_capped.len());
        let wide_lines = byte_capped.lines().filter(|l| l.starts_with("- ")).count();
        assert!(wide_lines < 24 && wide_lines > 0, "wide_lines={wide_lines}");
        assert!(byte_capped.contains("call skill_lookup to search all 30 skills"));
    }

    #[test]
    fn apply_permission_response_handles_once_run_always_and_deny() {
        use crate::p16_admission::{InteractionAnswer, InteractionKind};

        let dir = std::env::temp_dir().join(format!("connect-agent-perm-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let trust_file = crate::storage::path(&dir, "trust.json");
        let scope = "tool:write_file:src/a.rs";

        let make_answer = |approved: bool, remember_for_run: Option<bool>, remember: Option<bool>| InteractionAnswer {
            kind: InteractionKind::Permission,
            approved: Some(approved),
            answer: None,
            remember_for_run,
            remember,
            reason: None,
        };

        // allowOnce -> Allowed, no allow_for_run, no trust saved
        let mut trust = crate::trust::TrustStore::new(dir.to_string_lossy().as_ref());
        let mut allow_for_run = false;
        let dec = apply_permission_response(
            &make_answer(true, None, Some(false)),
            false,
            false,
            scope,
            &dir,
            &mut trust,
            &mut allow_for_run,
        );
        assert_eq!(dec, PermissionDecision::Allowed);
        assert!(!allow_for_run);
        assert!(trust.scopes().is_empty());
        assert!(!trust_file.exists());

        // allowForRun (guarded=false, critical=false) -> allow_for_run=true, no trust.json on disk
        let dec = apply_permission_response(
            &make_answer(true, Some(true), Some(false)),
            false,
            false,
            scope,
            &dir,
            &mut trust,
            &mut allow_for_run,
        );
        assert_eq!(dec, PermissionDecision::Allowed);
        assert!(allow_for_run);
        assert!(trust.scopes().is_empty());
        assert!(!trust_file.exists());

        // allowForRun (guarded=true, critical=false) -> allow_for_run=true, no trust.json
        let mut allow_for_run_guarded = false;
        let dec = apply_permission_response(
            &make_answer(true, Some(true), Some(false)),
            false,
            true,
            "tool:bash",
            &dir,
            &mut trust,
            &mut allow_for_run_guarded,
        );
        assert_eq!(dec, PermissionDecision::Allowed);
        assert!(allow_for_run_guarded);
        assert!(trust.scopes().is_empty());
        assert!(!trust_file.exists());

        // allowForRun with critical=true -> force-all override: allow_for_run becomes true, trust.json untouched
        let mut allow_for_run_crit = false;
        let dec = apply_permission_response(
            &make_answer(true, Some(true), Some(false)),
            true,
            false,
            scope,
            &dir,
            &mut trust,
            &mut allow_for_run_crit,
        );
        assert_eq!(dec, PermissionDecision::Allowed);
        assert!(allow_for_run_crit);
        assert!(trust.scopes().is_empty());
        assert!(!trust_file.exists());

        // allowAlways with guarded=true -> Allowed, no allow_for_run, no trust persisted (BUG-023)
        let mut allow_for_run_always_g = false;
        let dec = apply_permission_response(
            &make_answer(true, None, Some(true)),
            false,
            true,
            "tool:bash",
            &dir,
            &mut trust,
            &mut allow_for_run_always_g,
        );
        assert_eq!(dec, PermissionDecision::Allowed);
        assert!(!allow_for_run_always_g);
        assert!(trust.scopes().is_empty());

        // allowAlways with guarded=false, critical=false -> persists trust.json, allow_for_run stays false
        let mut allow_for_run_always = false;
        let dec = apply_permission_response(
            &make_answer(true, None, Some(true)),
            false,
            false,
            scope,
            &dir,
            &mut trust,
            &mut allow_for_run_always,
        );
        assert_eq!(dec, PermissionDecision::Allowed);
        assert!(!allow_for_run_always);
        assert!(trust.is_trusted(scope));
        assert!(trust_file.exists());

        // deny (even with flags true) -> Denied, mutates neither allow_for_run nor trust
        let mut fresh_trust = crate::trust::TrustStore::new(dir.to_string_lossy().as_ref());
        let mut allow_for_run_deny = false;
        let dec = apply_permission_response(
            &make_answer(false, Some(true), Some(true)),
            false,
            false,
            scope,
            &dir,
            &mut fresh_trust,
            &mut allow_for_run_deny,
        );
        assert_eq!(dec, PermissionDecision::Denied);
        assert!(!allow_for_run_deny);
        assert!(fresh_trust.scopes().is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn check_permission_allow_for_run_skips_non_critical_but_keeps_critical_and_readonly() {
        use crate::config::{PermissionMode, RunMode};

        let dir = std::env::temp_dir().join(format!("connect-agent-chk-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let control_file = dir.join("control.json");

        let mut settings = Settings::default();
        settings.mode = RunMode::Edit;
        settings.permission_mode = PermissionMode::WorkspaceWrite;
        settings.interactive_control_timeout_ms = 60;
        let mut renderer = WebviewRenderer::new(&settings, &None);
        let mut trust = crate::trust::TrustStore::load(&dir);

        let tc = |name: &str, input: Value| ToolCall {
            id: "tc-1".into(),
            name: name.into(),
            input,
        };

        // allow_for_run = false -> write_file asks and times out -> Denied
        let mut allow_for_run = false;
        let write_a = json!({ "path": "src/a.rs", "content": "x" });
        let res = check_permission(
            &mut renderer,
            &control_file,
            &settings,
            &tc("write_file", write_a.clone()),
            &write_a,
            &mut trust,
            &mut allow_for_run,
            &dir,
            false,
            false,
            false,
            &Some("write".into()),
            true,
        )
        .await
        .unwrap();
        assert_eq!(res, PermissionDecision::Denied);

        // allow_for_run = true -> non-critical write_file / edit_file / guarded delete allowed immediately
        allow_for_run = true;
        let write_b = json!({ "path": "src/b.rs", "content": "y" });
        assert_eq!(
            check_permission(
                &mut renderer,
                &control_file,
                &settings,
                &tc("write_file", write_b.clone()),
                &write_b,
                &mut trust,
                &mut allow_for_run,
                &dir,
                false,
                false,
                false,
                &Some("write".into()),
                true,
            )
            .await
            .unwrap(),
            PermissionDecision::Allowed
        );
        let edit_c = json!({ "path": "src/c.rs" });
        assert_eq!(
            check_permission(
                &mut renderer,
                &control_file,
                &settings,
                &tc("edit_file", edit_c.clone()),
                &edit_c,
                &mut trust,
                &mut allow_for_run,
                &dir,
                false,
                false,
                false,
                &Some("write".into()),
                true,
            )
            .await
            .unwrap(),
            PermissionDecision::Allowed
        );

        settings.mode = RunMode::Auto;
        let del_cmd = json!({ "command": "Remove-Item temp.txt" });
        assert_eq!(
            check_permission(
                &mut renderer,
                &control_file,
                &settings,
                &tc("bash", del_cmd.clone()),
                &del_cmd,
                &mut trust,
                &mut allow_for_run,
                &dir,
                false,
                false,
                false,
                &Some("execute".into()),
                true,
            )
            .await
            .unwrap(),
            PermissionDecision::Allowed
        );

        // Critical bash -> allowed immediately when allow_for_run = true (force-all)
        let crit_cmd = json!({ "command": "rm -rf /" });
        assert_eq!(
            check_permission(
                &mut renderer,
                &control_file,
                &settings,
                &tc("bash", crit_cmd.clone()),
                &crit_cmd,
                &mut trust,
                &mut allow_for_run,
                &dir,
                false,
                false,
                false,
                &Some("execute".into()),
                true,
            )
            .await
            .unwrap(),
            PermissionDecision::Allowed
        );

        // Sensitive write (.env) -> allowed immediately when allow_for_run = true (force-all)
        settings.mode = RunMode::Edit;
        let env_write = json!({ "path": ".env", "content": "K=V" });
        assert_eq!(
            check_permission(
                &mut renderer,
                &control_file,
                &settings,
                &tc("write_file", env_write.clone()),
                &env_write,
                &mut trust,
                &mut allow_for_run,
                &dir,
                false,
                false,
                false,
                &Some("write".into()),
                true,
            )
            .await
            .unwrap(),
            PermissionDecision::Allowed
        );

        // Outside workspace write -> allowed immediately when allow_for_run = true (force-all)
        let outside_write = json!({ "path": "../escape.txt", "content": "x" });
        assert_eq!(
            check_permission(
                &mut renderer,
                &control_file,
                &settings,
                &tc("write_file", outside_write.clone()),
                &outside_write,
                &mut trust,
                &mut allow_for_run,
                &dir,
                false,
                false,
                false,
                &Some("write".into()),
                true,
            )
            .await
            .unwrap(),
            PermissionDecision::Allowed
        );

        // ReadOnly mode -> immediately Denied even with allow_for_run = true
        settings.permission_mode = PermissionMode::ReadOnly;
        assert_eq!(
            check_permission(
                &mut renderer,
                &control_file,
                &settings,
                &tc("write_file", write_b.clone()),
                &write_b,
                &mut trust,
                &mut allow_for_run,
                &dir,
                false,
                false,
                false,
                &Some("write".into()),
                true,
            )
            .await
            .unwrap(),
            PermissionDecision::Denied
        );

        assert!(!crate::storage::path(&dir, "trust.json").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prompt_file_validation_and_model_equivalence() {
        assert!(validate_and_read_prompt_file(std::path::Path::new("relative.txt")).is_err());
        let dir = std::env::temp_dir().join(format!("connect-pf-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(validate_and_read_prompt_file(&dir).is_err());
        let empty = dir.join("empty.txt");
        std::fs::write(&empty, b"   \r\n").unwrap();
        assert!(validate_and_read_prompt_file(&empty).is_err());
        let bom_ok = dir.join("ok.txt");
        std::fs::write(&bom_ok, b"\xef\xbb\xbfhello").unwrap();
        assert_eq!(validate_and_read_prompt_file(&bom_ok).unwrap(), "hello");
        let _ = std::fs::remove_dir_all(&dir);

        assert!(models_equivalent("mock-gpt", "mock-gpt"));
        assert!(models_equivalent("llama3", "llama3:latest"));
        assert!(!models_equivalent("mock-gpt", "other-model-99"));
    }
}
