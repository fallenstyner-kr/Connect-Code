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

/// 시험 전용 — 마지막 실행 요약(`success`, 멈춘 이유).
#[cfg(test)]
static LAST_SUMMARY: std::sync::Mutex<Option<(bool, String)>> = std::sync::Mutex::new(None);

/// 실행이 오류로 끝났는가 — `main` 이 종료 코드를 정할 때 읽는다 (QA BUG-004).
/// 사유는 이미 stdout 이벤트로 나갔으므로 stderr 에 다시 쓰지 않는다.
pub static RUN_FAILED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// 서버가 `--model` 과 다른 모델로 응답했고 `--allow-unlisted-model` 이 꺼져 있으면 exit 2 (QA).
/// 사용자가 Ctrl+C 로 실행을 끊었는가 — `main` 이 종료 코드 130 을 낸다(35차 BUG-036).
pub static RUN_INTERRUPTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// LLM 요약 진행 카드를 닫는 이벤트 — 성공 · 실패 · 취소 어느 쪽이든 낸다.
fn compact_summary_closing(ok: bool, cancelled: bool, elapsed: Duration) -> Value {
    let what = if ok {
        crate::i18n::tr("완료", "finished")
    } else if cancelled {
        crate::i18n::tr("취소됨", "cancelled")
    } else {
        crate::i18n::tr("실패 — 추출 방식으로 대체", "failed — used extraction instead")
    };
    crate::webview_protocol::make_progress(
        "compact-summary",
        "compact-summary",
        &crate::i18n::tr(&format!("컨텍스트 요약 {what} ({}초)", elapsed.as_secs()), &format!("Context summary {what} ({}s)", elapsed.as_secs())),
        if ok { "done" } else { "failed" },
        Some("compact-summary"),
    )
}

/// 스냅샷 진행 카드를 닫는 이벤트. 시작을 알렸으면 빨리 끝나도 **반드시** 낸다(안 닫으면 카드가 계속 "진행 중"),
/// 알리지 않았으면 느렸을 때만 낸다.
fn undo_snapshot_closing(announced: bool, elapsed: Duration) -> Option<Value> {
    let slow = elapsed > Duration::from_millis(1_500);
    if !announced && !slow {
        return None;
    }
    let title = if slow {
        crate::i18n::tr(&format!("되돌리기용 상태 저장에 {}초 걸렸습니다", elapsed.as_secs()), &format!("Saving the undo snapshot took {}s", elapsed.as_secs()))
    } else {
        crate::i18n::tr("되돌리기용 상태 저장 완료", "Undo snapshot saved")
    };
    Some(crate::webview_protocol::make_progress("undo-snapshot", "undo-snapshot", &title, "done", Some("undo-snapshot")))
}

/// 셸 실행 전 되돌리기용 스냅샷이 느렸던 적이 있는가 — 다음부터 시작 전에 진행 표시를 낸다.
static SLOW_UNDO_SNAPSHOT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub static RUN_MODEL_MISMATCH: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

const POLL_MS: u64 = 250;
/// 모델 없이 끝난 슬래시 명령의 실패.
const COMMAND_FAILED: &str = "command-failed";
/// RC5-6: `/plan-execute` · `/autopilot` 이 도구를 하나도 실행하지 않고 끝났다.
const PLAN_NOT_EXECUTED: &str = "plan-not-executed";

/// RC5-7: `/plan-execute` · `/autopilot` 단계당 턴 상한 — `--phase-max-iterations` →
/// `CONNECT_CODE_PLAN_PHASE_MAX_ITERATIONS` → 설정 `plan.phaseMaxIterations` → 40 (1..=999, 원본 `buildCliSettings`).
fn phase_max_iterations(args: &crate::args::CliArgs, settings: &Settings) -> u32 {
    args.phase_max_iterations
        .clone()
        .or_else(|| std::env::var("CONNECT_CODE_PLAN_PHASE_MAX_ITERATIONS").ok())
        .and_then(|v| v.trim().parse::<f64>().ok())
        .map(|v| v as u64)
        .unwrap_or_else(|| settings.raw_u64("plan.phaseMaxIterations", 40))
        .clamp(1, 999) as u32
}

/// "이어서 실행" 을 권할 수 있는 중단인가 — 사용자가 멈췄거나 명령 자체가 거절된 것은
/// 이어 갈 대화가 없다 (BUG-610).
fn offers_continue(stop_reason: &str) -> bool {
    // "context-blocked" 는 압축해도 줄일 대화 이력이 없는 영구 차단 — 이미 "새 채팅을
    // 시작하세요" 전용 안내(verdict:"block" 분기)를 띄운 뒤라, 상충하는 일반
    // continuation 제안("계속해 주세요")을 뒤이어 띄우면 안 된다(QA 20차 F-01).
    !matches!(stop_reason, "aborted" | "unknown-command" | "context-blocked" | COMMAND_FAILED)
}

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
    let text = decode_prompt_bytes(&bytes)
        .map_err(|e| format!("cannot read prompt file {}: {e}", p.display()))?;
    if text.contains('\0') {
        return Err(format!(
            "--prompt-file appears to be a binary file (contains NUL bytes): {}",
            p.display()
        ));
    }
    if text.trim().is_empty() {
        return Err(format!("no prompt to send — prompt file was empty: {}", p.display()));
    }
    Ok(text)
}

/// 프롬프트 바이트 → 글. 파일과 표준입력이 같은 규칙을 쓴다 (BOM 제거 · UTF-16 BOM · ACP).
fn decode_prompt_bytes(bytes: &[u8]) -> Result<String, std::io::Error> {
    crate::tools::decode_file_bytes(bytes).map(|s| s.trim_start_matches('\u{feff}').to_string())
}

/// `run -` 의 표준입력을 끝까지 읽어 디코딩한다 (BUG-603). 64MB 를 넘거나 비어 있으면 거절한다.
pub fn read_stdin_prompt(input: impl std::io::Read) -> Result<String, String> {
    use std::io::Read;
    const LIMIT: u64 = 64 * 1024 * 1024;
    let mut bytes = Vec::new();
    input
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("cannot read prompt from stdin: {e}"))?;
    if bytes.len() as u64 > LIMIT {
        return Err("standard input exceeds 64 MB limit".to_string());
    }
    let text = decode_prompt_bytes(&bytes)
        .map_err(|e| format!("cannot read prompt from stdin: {e}"))?;
    if text.contains('\0') {
        return Err("standard input appears to contain binary data (NUL bytes)".to_string());
    }
    if text.trim().is_empty() {
        return Err("no prompt to send — standard input was empty".to_string());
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

/// plan/03 §3.1: 불변 시스템 프리픽스(`static_system`)와 턴별 동적 리마인더(`SecondBrain` 검색 결과 등)를 분리한다.
/// `history[0]` (`role: "system"`)에는 프롬프트에 의존하지 않는 `static_system`만 넣어
/// 다중 턴 및 `--daemon` 후속 턴에서 로컬 LLM KV-캐시와 Anthropic Prompt Cache가 깨지지 않게 유지한다.
fn build_static_system_prompt(
    cwd: &Path,
    settings: &Settings,
    args: &crate::args::CliArgs,
) -> String {
    let mut system_prompt = format!(
        "You are Connect Code, a private AI coding agent. You have access to tools for file operations, bash commands, web search, and more. Use them as needed to help the user.\n\
         Complete the user's entire request thoroughly before finishing. Do not stop with a partial progress update or plan when more tool calls or edits are needed; keep invoking tools until all requested steps are done and verified.\n\n\
         Mode: {}\n\
         Permission mode: {}\n\
         Working directory: {}\n\
         Output language: {}",
        settings.mode.as_str(),
        settings.permission_mode.as_str(),
        cwd.display(),
        settings.output_language.as_str()
    );
    let ctx_max_file = settings.raw_u64("hooks.contextInjection.maxCharsPerFile", 20_000) as usize;
    let ctx_max_total = settings.raw_u64("hooks.contextInjection.maxTotalChars", 80_000) as usize;
    let mut ctx_injected_chars = 0usize;
    if let Some(rules_msg) = crate::hooks::RulesInjectorHook::inject(cwd) {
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
    if !args.memory_log_disabled {
        let max_bytes = settings.raw_u64("memory.recall.maxInjectBytes", 16_000) as usize;
        if let Some(mem_msg) = crate::hooks::MemoryContextHook::inject(cwd, max_bytes) {
            if let Some(mem) = mem_msg["content"].as_str() {
                system_prompt.push_str("\n\n");
                system_prompt.push_str(mem);
            }
        }
    }
    let active_skills = crate::tools::build_active_skill_index_cached(cwd, Some(settings));
    let skills_catalog = format_active_skills_catalog(active_skills.list());
    if !skills_catalog.is_empty() {
        system_prompt.push_str(&skills_catalog);
    }
    system_prompt
}

/// plan/03 §3.1: 사용자 프롬프트에 따라 매 턴 달라지는 동적 컨텍스트(`SecondBrain` 검색 결과 등)는
/// `history[0]`(system)가 아니라 해당 `user` 메시지 직전 `<system-reminder>` 로 주입한다.
fn build_dynamic_turn_reminders(
    cwd: &Path,
    settings: &Settings,
    prompt_for_brain: &str,
) -> Vec<String> {
    let mut reminders = Vec::new();
    if !prompt_for_brain.trim().is_empty()
        && settings.raw_bool("secondBrain.enabled", false)
        && settings.raw_bool("secondBrain.contextInjectEnabled", false)
    {
        if let Some(brain_msg) = crate::hooks::SecondBrainHooks::query_and_inject_with(
            cwd,
            prompt_for_brain,
            settings.raw_str("secondBrain.path"),
        ) {
            if let Some(btxt) = brain_msg["content"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
                reminders.push(btxt.to_string());
            }
        }
    }
    reminders
}

fn attach_turn_reminders_to_user_prompt(effective_prompt: &str, reminders: &[String]) -> String {
    if reminders.is_empty() {
        return effective_prompt.to_string();
    }
    let body = reminders.join("\n\n");
    format!("<system-reminder>\n{body}\n</system-reminder>\n\n{effective_prompt}")
}

/// 모델에 실을 도구 목록을 창에 맞춘다. 창이 작거나 도구가 창의 45% 를 넘으면 경량 목록으로, 그보다 넉넉해도
/// MCP·플러그인 도구만으로 창의 `toolSearch.autoThresholdPercent`(10)% 를 넘으면 그것들만 `tool_search` 뒤로
/// 미룬다(plan2 P2-4). 이미 찾은 도구(`unlocked`)는 계속 싣는다.
fn fit_tool_schemas(
    mut defs: Vec<Value>,
    external: &std::collections::HashSet<&str>,
    unlocked: impl Fn(&str) -> bool,
    settings: &Settings,
    window: u32,
    visibility: tools::VisibilityMode,
) -> (Vec<Value>, u64) {
    let name_of = |d: &Value| d["function"]["name"].as_str().unwrap_or("").to_string();
    let tokens = crate::compact::estimate_tools_tokens(&defs);
    if window <= 16_384 || tokens > u64::from(window) * 45 / 100 {
        let full_catalog = std::mem::replace(&mut defs, tools::visible_definitions_compact(visibility));
        defs.push(tools::tool_search_definition());
        let have: std::collections::HashSet<String> = defs.iter().map(name_of).collect();
        defs.extend(full_catalog.into_iter().filter(|d| unlocked(&name_of(d)) && !have.contains(&name_of(d))));
        let tokens = crate::compact::estimate_tools_tokens(&defs);
        return (defs, tokens);
    }
    let mode = settings.raw_str("toolSearch.enabled").unwrap_or("auto");
    let is_hidden = |d: &Value| external.contains(name_of(d).as_str()) && !unlocked(&name_of(d));
    let hidden: Vec<Value> = defs.iter().filter(|d| is_hidden(d)).cloned().collect();
    // 넘침 판정은 찾은 것까지 포함해서 — 하나를 찾았다고 나머지가 도로 실리면 안 된다.
    let all_external: Vec<Value> = defs.iter().filter(|d| external.contains(name_of(d).as_str())).cloned().collect();
    let percent = settings.raw_u64("toolSearch.autoThresholdPercent", 10).clamp(1, 100);
    let over = crate::compact::estimate_tools_tokens(&all_external) > u64::from(window) * percent / 100;
    if hidden.is_empty() || mode == "never" || !(mode == "always" || over) {
        return (defs, tokens);
    }
    defs.retain(|d| !is_hidden(d));
    // 이름을 적어 두지 않으면 모델은 그런 도구가 있는지 모른다.
    let names: Vec<String> = hidden.iter().map(name_of).collect();
    let mut search = tools::tool_search_definition();
    let description = format!("{} Hidden external tools: {}.", search["function"]["description"].as_str().unwrap_or(""), names.join(", "));
    search["function"]["description"] = json!(description);
    defs.push(search);
    let tokens = crate::compact::estimate_tools_tokens(&defs);
    (defs, tokens)
}

/// plan2 P2-15 — 대화 도중에는 `history[0]` 를 덮어쓰지 않는다(서버의 대화 캐시가 통째로 버려진다).
/// 바뀐 문단만 다음 user 메시지의 `<system-reminder>` 로 알린다. `before` 는 모델이 지금 알고 있는 글.
fn system_prompt_delta(before: &str, after: &str) -> Option<String> {
    const MAX_CHARS: usize = 20_000;
    let blocks = |s: &str| s.split("\n\n").map(str::trim).filter(|b| !b.is_empty()).map(str::to_string).collect::<Vec<_>>();
    let (old, new) = (blocks(before), blocks(after));
    let added: Vec<&str> = new.iter().filter(|b| !old.contains(b)).map(String::as_str).collect();
    let removed: Vec<String> = old
        .iter()
        .filter(|b| !new.contains(b))
        .map(|b| format!("- {}", b.lines().next().unwrap_or("").chars().take(120).collect::<String>()))
        .collect();
    if added.is_empty() && removed.is_empty() {
        return None;
    }
    let mut out = String::from("[Session context update] The instructions in the system prompt changed after this conversation started. Where they differ, follow the newer ones below.");
    if !added.is_empty() {
        out.push_str("\n\n");
        out.extend(added.join("\n\n").chars().take(MAX_CHARS));
    }
    if !removed.is_empty() {
        out.push_str("\n\nReplaced or no longer in effect (first line of each section):\n");
        out.push_str(&removed.join("\n"));
    }
    Some(out)
}

/// 창에 맞춰 자른 시스템 메시지의 끝 표시.
const SYSTEM_CUT_MARK: &str = "...[system rules truncated to fit context window]";

/// 압축 뒤 시스템 메시지를 모델이 알고 있는 최신 지시로 바꾼다. 창에 맞춰 잘라 둔 것은 그대로 둔다.
fn refresh_system_message(history: &mut [Value], latest: Option<&str>) {
    let Some(latest) = latest else { return };
    if let Some(system) = history.first_mut().filter(|m| m["role"] == "system") {
        let current = system["content"].as_str().unwrap_or("");
        if current != latest && !current.ends_with(SYSTEM_CUT_MARK) {
            system["content"] = json!(latest);
        }
    }
}

/// 시스템 메시지를 창의 35% 안에 맞춘다. 한 번 자른 것은 다시 자르지 않는다(plan/03 §3.1 — 앞부분을 덜 고친다).
/// 작은 창(대체 모델)에 맞춰 자른 것은 전체(`full`)가 들어가는 창으로 돌아오면 되돌린다 — 되돌렸으면 true.
fn fit_system_message(history: &mut [Value], full: Option<&str>, compactor: &ContextCompactor, window: u32) -> bool {
    let count = leading_system_count(history);
    if count == 0 {
        return false;
    }
    let limit = u64::from(window) * 35 / 100;
    let current = history[0]["content"].as_str().unwrap_or("");
    if current.ends_with(SYSTEM_CUT_MARK) {
        let Some(full) = full else { return false };
        let mut whole = history[..count].to_vec();
        whole[0]["content"] = json!(full);
        let fits = compactor.total_tokens(&whole) <= limit;
        if fits {
            history[0] = whole.swap_remove(0);
        }
        return fits;
    }
    let keep = (u64::from(window) * 25 / 100).saturating_mul(3).max(400) as usize;
    if compactor.total_tokens(&history[..count]) > limit && current.chars().count() > keep {
        let cut: String = current.chars().take(keep).collect();
        history[0]["content"] = json!(format!("{cut}\n{SYSTEM_CUT_MARK}"));
    }
    false
}

/// plan2 P2-33 — 8K 상한을 켰을 때 첫 요청이 예약하는 출력 토큰.
const ADAPTIVE_FIRST_MAX_TOKENS: u32 = 8_000;

/// 잘린 답 뒤에 쓸 출력 상한. 올릴 것이 없으면 None.
fn escalated_output_limit(base: u32, explicit: bool, adaptive: bool) -> Option<u32> {
    if adaptive && base > ADAPTIVE_FIRST_MAX_TOKENS {
        return Some(base);
    }
    if explicit {
        return None;
    }
    let doubled = base.saturating_mul(2).clamp(base, 32_768.max(base));
    (doubled > base).then_some(doubled)
}

/// 서버가 지금 바빠서 거절한 오류(429 · 503 · 529 · overloaded). 상태 코드는 `provider `·`http `·`status `
/// 뒤의 것만 본다(`recovery.rs` 와 같다) — 문장 속 숫자(`15429 tokens`)는 상태가 아니다.
fn is_overload_error(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    let status = |code: &str| ["provider ", "http ", "status "].iter().any(|prefix| lower.contains(&format!("{prefix}{code}")));
    lower.contains("overloaded") || lower.contains("rate limit") || ["429", "503", "529"].iter().any(|code| status(code))
}

/// plan2 P2-9 — 이어 온 대화에서 이미 쓴(또는 `tool_search` 로 찾은) 도구 이름. 다시 찾는 턴을 아낀다.
fn discovered_tools_in(history: &[Value]) -> std::collections::HashSet<String> {
    let mut search_calls = std::collections::HashSet::new();
    let mut found = std::collections::HashSet::new();
    for msg in history {
        for tc in msg["tool_calls"].as_array().into_iter().flatten() {
            let name = tc["function"]["name"].as_str().unwrap_or("");
            if name == "tool_search" {
                search_calls.insert(tc["id"].as_str().unwrap_or("").to_string());
            } else if !name.is_empty() {
                found.insert(name.to_string());
            }
        }
        if msg["role"] == "tool" && search_calls.contains(msg["tool_call_id"].as_str().unwrap_or("")) {
            let result: Value = msg["content"].as_str().and_then(|c| serde_json::from_str(c).ok()).unwrap_or(Value::Null);
            for m in result["matches"].as_array().into_iter().flatten() {
                if let Some(name) = m["name"].as_str() {
                    found.insert(name.to_string());
                }
            }
        }
    }
    found
}

/// plan2 P2-16 — MCP 도구 목록의 바이트를 붙잡는다: 이름순(서버가 다시 붙어도 순서가 같게)이고,
/// 인자 정의가 그대로면 처음 본 설명을 계속 쓴다.
fn freeze_tool_schemas(seen: &mut std::collections::HashMap<String, Value>, defs: &mut [Value]) {
    defs.sort_by(|a, b| a["function"]["name"].as_str().cmp(&b["function"]["name"].as_str()));
    for def in defs.iter_mut() {
        let Some(name) = def["function"]["name"].as_str().map(str::to_string) else { continue };
        match seen.get(&name) {
            Some(first) if first["function"]["parameters"] == def["function"]["parameters"] => *def = first.clone(),
            _ => {
                seen.insert(name, def.clone());
            }
        }
    }
}

/// 시스템 프롬프트 조립 — 초기 실행과 `--daemon` 2턴차+ 경계가 공유한다 (`QA14-01`, plan/03 §3.1).
fn build_system_prompt(
    cwd: &Path,
    settings: &Settings,
    args: &crate::args::CliArgs,
    _prompt_for_brain: &str,
) -> String {
    build_static_system_prompt(cwd, settings, args)
}

/// 저장 대화를 맞추는 주 모델 — 스마트 라우팅이 켜져 있으면 무거운 모델, 아니면 설정의 모델.
fn primary_model(settings: &Settings) -> String {
    if smart_router_enabled(settings) {
        let router = build_smart_router(settings);
        if let Some(heavy) = router.models().iter().max_by_key(|m| m.window_tokens).filter(|m| m.id != "large") {
            return heavy.id.clone();
        }
    }
    settings.model.clone()
}

fn build_window_key(settings: &Settings) -> crate::p11_runtime::WindowKey {
    build_window_key_for(settings, &primary_model(settings))
}

/// 학습한 창은 실제로 부른 모델의 것이다 — 가벼운·대체 모델의 넘침을 주 모델에 적지 않는다(CTX-02).
fn build_window_key_for(settings: &Settings, model: &str) -> crate::p11_runtime::WindowKey {
    crate::p11_runtime::WindowKey {
        profile_id: settings
            .raw_str("activeProfileId")
            .or_else(|| settings.raw_str("activeProfile"))
            .or_else(|| settings.raw_str("profile"))
            .unwrap_or("")
            .to_string(),
        engine: settings.engine.as_str().to_string(),
        effective_model: model.to_string(),
        provider_config_digest: crate::p11_runtime::provider_config_digest(
            settings.engine.as_str(),
            &settings.base_url,
            model,
        ),
    }
}

/// `/goal` 실행 중 조기 오류·한도·중단으로 루프를 벗어날 때 `goals.json` 이 `"running"` 으로 남지 않게 마감한다 (`QA14-02`).
#[allow(clippy::too_many_arguments)]
fn finalize_running_goal_if_any(
    cwd: &Path,
    goal_session_id: &Option<String>,
    goal_iter: u32,
    stop_reason: &str,
    final_text: &str,
    run_id: &str,
    workflow_objective: &str,
    renderer: &mut WebviewRenderer,
) {
    let Some(ref gid) = goal_session_id else {
        return;
    };
    let mut goal_store = crate::goal::GoalStore::load(cwd);
    let still_running = goal_store
        .get(gid)
        .map(|g| g.status == "running")
        .unwrap_or(false);
    if !still_running {
        return;
    }
    let final_st = match stop_reason {
        "aborted" => "aborted",
        "max-iterations" => "max-iterations",
        "completed" if final_text.contains("GOAL_COMPLETE") => "done",
        _ => "failed",
    };
    goal_store.update(gid, final_st, goal_iter, stop_reason);
    let wf_ok = final_st == "done";
    renderer.event(&json!({
        "type": "progress",
        "event": {
            "taskId": run_id,
            "stage": "goal",
            "title": if wf_ok { crate::i18n::tr("/goal 실행 완료", "/goal finished") } else { crate::i18n::tr("/goal 실행 실패", "/goal failed") },
            "status": if wf_ok { "completed" } else { "failed" },
            "detail": workflow_objective,
        },
    }));
}

/// `run` 명령.
pub async fn run_command(args: &crate::args::CliArgs) -> anyhow::Result<()> {
    // LSP 서버 프로브(최대 3초)를 시작 작업과 겹쳐 돌린다 — 첫 도구 목록이 그 시간을 처음부터 기다리지 않게 (plan/43 R-02).
    crate::lsp::warm_up();
    RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
    RUN_MODEL_MISMATCH.store(false, std::sync::atomic::Ordering::SeqCst);
    let mut settings = Settings::load(&args.config)?;
    settings.select_profile(args)?;
    settings.apply_cli(args);
    crate::startup_prof::enable(args.profile_startup);
    crate::startup_prof::mark("config_loaded");
    // plan2 P2-1: 원격 서버면 TCP·TLS 연결을 디스크 작업과 겹쳐 미리 연다.
    crate::http_pool::preconnect(&settings.base_url);

    // BUG-009: 명시된 --cwd 경로가 실제로 존재하지 않으면 즉시 오류로 알린다.
    if let Some(explicit_cwd) = &args.cwd {
        if !explicit_cwd.is_dir() {
            anyhow::bail!(
                "{}: {}",
                crate::i18n::tr("작업 폴더를 찾을 수 없습니다", "Work folder not found"),
                explicit_cwd.display()
            );
        }
    }
    let cwd = session::effective_cwd(&args.cwd);
    let _ = std::fs::create_dir_all(&cwd);
    // B-09: 설정·세션·로그가 놓일 사용자 폴더를 쓸 수 없으면 도구를 하나라도 실행하기 전에 알리고 끝낸다.
    if let Err(detail) = session::check_data_root_writable() {
        anyhow::bail!(
            "{}: {detail}",
            crate::i18n::tr(
                "사용자 데이터 폴더에 쓸 수 없어 실행하지 않았습니다 (CONNECT_CODE_DATA_DIR 를 확인하세요)",
                "Cannot write to the user data folder, so nothing was run (check CONNECT_CODE_DATA_DIR)"
            )
        );
    }

    let session_file = args
        .session
        .clone()
        .unwrap_or_else(|| session::default_session_file(&args.cwd));
    crate::hooks::set_session_file(&session_file);
    let control_file = args
        .control_file
        .clone()
        .unwrap_or_else(|| session_file.with_file_name("control.json"));

    // 실행 시작 직전에 낡은 조종을 지운다 — 원본 `ClearStale`.
    control::clear_stale(&control_file);
    // plan/05 §3.3: `notify` OS 파일시스템 이벤트 워처 등록 (드롭 시 자동 해제).
    let _control_watcher_guard = control::register_watcher(&control_file);

    // 초기 프롬프트 (BUG-008/AGG-004: UTF-8/UTF-16LE/BE BOM 디코딩, BUG-010: `run -` 표준입력 파이프).
    // 모델 프로브와 무관해 먼저 계산해 둔다 — 시스템 프롬프트 조립(Second Brain 질의 등)에 쓴다.
    let initial_prompt = match &args.prompt_file {
        Some(p) => validate_and_read_prompt_file(p).map_err(|e| anyhow::anyhow!("{e}"))?,
        None => match args.prompt.as_deref() {
            Some("-") => {
                let read = if crate::tty::is_terminal() {
                    Err("`run -` reads a pipe or a redirected file, not a terminal".to_string())
                } else {
                    read_stdin_prompt(std::io::stdin().lock())
                };
                match read {
                    Ok(text) => text,
                    // 보낼 내용이 없는 것은 인자 오류다 (exit 2).
                    Err(message) => {
                        eprintln!("{message}");
                        std::process::exit(2);
                    }
                }
            }
            Some(s) => s.to_string(),
            None => String::new(),
        },
    };
    if initial_prompt.trim().is_empty() {
        anyhow::bail!("empty prompt");
    }

    // QA21-추가조사(2026-12-05, plan/05 §1.6/§3.6): 모델 프로브(네트워크, 최대 20초)와 시스템
    // 프롬프트 조립(디스크 I/O — AGENTS.md·스킬 카탈로그 재스캔)은 서로 독립적인데도 직렬 실행돼
    // 왔다. `build_system_prompt`는 `settings.model`을 쓰지 않으므로, 프로브가 `settings.model`을
    // 확정하기 전의 스냅샷으로 동시에 조립해도 결과가 같다 — 블로킹 스레드로 띄워 동시에 기다린다.
    let system_prompt_task = {
        let cwd_snapshot = cwd.clone();
        let settings_snapshot = settings.clone();
        let args_snapshot = args.clone();
        let initial_prompt_snapshot = initial_prompt.clone();
        tokio::task::spawn_blocking(move || {
            build_system_prompt(&cwd_snapshot, &settings_snapshot, &args_snapshot, &initial_prompt_snapshot)
        })
    };

    // plan/15 H-14: `stub://` 는 시험용 가짜 모델이다 — 제품에서 실수로 쓰면 진짜 답처럼 보이므로 stderr 한 줄로 알린다(이벤트 목록은 건드리지 않는다).
    if settings.base_url.starts_with("stub://") {
        eprintln!(
            "{}",
            crate::i18n::tr(
                "[warn] 서버 주소가 stub:// 입니다 — 시험용 가짜 모델이 응답합니다(실제 모델이 아닙니다).",
                "[warn] The server address is stub:// — a fake test model is answering (not a real model)."
            )
        );
    }

    // 모델이 비어 있는 상태로 실행되면 서버의 `/models` 목록을 조회해 프로필과 일치하거나 첫 번째 모델을 자동 선택한다.
    // plan/05 §3.6: 콜드스타트 자동 탐색은 짧은 상한(`PROBE_TIMEOUT_MS` = 5s)으로 제한한다.
    if settings.model.trim().is_empty() && !settings.base_url.starts_with("stub://") {
        let probe_provider = Provider::connect(&settings);
        if let Ok(models) = probe_provider
            .list_models_with_timeout(crate::provider::PROBE_TIMEOUT_MS)
            .await
        {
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

    let system_prompt = match system_prompt_task.await {
        Ok(s) => s,
        Err(e) => {
            if e.is_panic() {
                std::panic::resume_unwind(e.into_panic());
            }
            anyhow::bail!("system prompt assembly task was cancelled unexpectedly");
        }
    };
    crate::startup_prof::mark("system_prompt_built");

    crate::i18n::set_ui_language(settings.language, args.host_language.as_deref().unwrap_or(""));
    let mut renderer = WebviewRenderer::new(&settings, &args.host_language);
    // 원본 ttyRenderer — tty 모드에서 답은 stdout, 진행은 stderr.
    renderer.set_tty(args.output_format == "tty");
    renderer.set_json_mode(args.output_format == "json");
    crate::agent_manager::enable_run_events(args.output_format != "tty");
    let ids_aware = args.output_format == "webview";
    // 웹뷰 출력이면 첫 차례도 `streamStart.promptIds` 를 싣는다 (`--prompt-id` 없이 뜬 실행은 빈 배열).
    renderer.set_turn_prompt_ids(if ids_aware { Some(args.prompt_ids.clone()) } else { None });
    let mut provider = Provider::connect(&settings);
    // 원본 `persistedReasoning` — 세션 캐시의 이 (origin, 모델) 항목을 요청 조립 전에 로드한다.
    provider.load_persisted_echo(&session::reasoning_echo_records(&session_file));

    let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
    // Ctrl+C — 처리기가 없으면 프로세스가 0xC000013A 로 즉사해 요약·세션 저장이 없었다. 첫 번째는 중지로
    // 바꿔 정리하게 하고, 두 번째는 즉시 끝낸다.
    {
        let ctrl_tx = cancel_tx.clone();
        let daemon = args.daemon;
        tokio::spawn(async move {
            // 상주 데몬은 여러 번 중지될 수 있다 — 두 번째 누름이 3초 안에 오지 않으면 그 중지는 끝난 것으로 보고
            // 다음 Ctrl+C 를 다시 첫 번째로 받는다 (plan/41 Q-13). 한 번 쓰고 끝나는 CLI 는 예전 그대로다.
            while tokio::signal::ctrl_c().await.is_ok() {
                RUN_INTERRUPTED.store(true, std::sync::atomic::Ordering::SeqCst);
                let _ = ctrl_tx.send(true);
                let second = if daemon {
                    matches!(tokio::time::timeout(Duration::from_secs(3), tokio::signal::ctrl_c()).await, Ok(Ok(())))
                } else {
                    tokio::signal::ctrl_c().await.is_ok()
                };
                if second {
                    // 두 번째 Ctrl+C — 세션 파일 쓰기는 임시 파일 + 이름 바꾸기(원자적)라 어느 시점에 끊어도
                    // 이전 내용 아니면 새 내용이다. 자식 프로세스(MCP)는 남기지 않고 끝낸다.
                    force_exit_after_interrupt();
                }
                if !daemon {
                    break;
                }
            }
        });
    }

    // plan2 P2-3: 이 대화를 마지막으로 쓴 시각 — 아래 복구가 저장 시각을 바꾸기 전에 읽는다.
    let mut last_assistant_at = crate::session::active_updated_at(&session_file);
    // 강제 종료로 저장되지 못한 턴이 있으면 먼저 이력에 넣는다.
    crate::session::recover_interrupted_turns(&session_file);
    crate::session::repair_unanswered_tool_calls(&session_file);
    // 대화 이력 — 세션 파일에서 이 작업공간의 대화를 계속한다.
    let mut history: Vec<Value> = load_history(&session_file);
    // 셸 시간 초과의 기억은 요청 하나 동안만이다.
    crate::shell_timeouts::new_run(&cwd);
    // plan_skydive P0: 이전 실행의 스크린샷은 이어 가기 전에 모두 "생략됨"으로 — 화면부터 다시 본다.
    crate::desktop::image_store::retire_older_markers(&mut history, 0);
    // 이전 대화의 화면은 어떤 표지도 가리키지 않는다 — 메모리에서도 내려놓는다.
    crate::desktop::image_store::release_all();
    let mut corrupt_session_notice = crate::session::take_corrupt_notice(&session_file);
    let mut unsupported_integration_notice_shown = false;
    // AGG-001: 동시 실행 프로세스 간 덮어쓰기 방지를 위해 이번 런에서 새로 추가된 메시지 시작점 추적.
    let mut saved_cursor = history.len();
    // qwen-code 비교조사(2026-12-05, plan/03 §3.3 2번) — 이 데몬 세션 전체의 프롬프트 캐시
    // 적중 누적 통계(턴 경계마다 리셋되지 않는다, `--daemon` 재시작 루프 전체에 걸쳐 유지).
    let mut session_cache_stats = crate::provider::PromptCacheStats::new();
    let mut cache_break = crate::cache_break::PromptCacheBreakDetector::new();

    // 시스템 프롬프트 (L-12 · QA14-01 · plan/03 §3.1) — 정적 프리픽스를 한 번만 조립해
    // 세션 도중 `history[0]` 변이 없이 KV-캐시 안정성을 유지한다.
    let mut cached_static_system_prompt = system_prompt.clone();
    let mut last_main_server_fp: Option<String> = None;
    history.insert(0, json!({ "role": "system", "content": system_prompt }));
    let mut run_id = uuid::Uuid::new_v4().simple().to_string();

    // 실행 로그 — 원본 `RunExecutionLog`. `LOG/` (워크스페이스 루트) 에 JSONL.
    let mut exec_log = crate::exec_log::RunExecutionLog::open(&cwd, &run_id);
    exec_log.run_start("cli", &log_start_settings(&settings));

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
    let mut hooks = HookExecutor::load_with_settings(&cwd, &settings);
    let skipped = crate::storage::take_skipped_settings(&cwd);
    if !skipped.is_empty() {
        let items = skipped.join(", ");
        let (from, to) = (crate::storage::legacy_root(&cwd), crate::session::data_root());
        let (from, to) = (from.display(), to.display());
        renderer.ensure_started();
        renderer.event(&json!({
            "type": "userMessage",
            "event": { "message": crate::i18n::tr(
                &format!("작업 폴더에서 온 항목은 보안을 위해 공용 설정으로 옮기지 않았습니다: {items}. 직접 만든 것이 맞으면 {from} 에서 {to} 로 같은 위치에 복사하세요(등록 목록 claude-addons.json 은 덮어쓰지 말고 다시 등록하세요)."),
                &format!("For safety these items from the working folder were not moved to the shared settings: {items}. If you made them yourself, copy them from {from} to the same place under {to} (do not overwrite claude-addons.json; register again instead)."),
            ), "level": "warning" },
        }));
    }
    // 27차 QA(2026-12-06, UX-05): 손상된 hooks.json 을 그대로 두고 실행해도 지금까지
    // 아무 경고가 없었다 — 훅이 하나도 안 돌아도 사용자가 알 길이 없는 Silent Failure였다.
    // `corrupt_session_notice`와 같은 방식으로 한 번만 경고한다(매 턴 재로드되는
    // 2차 호출부에서는 반복 경고하지 않는다 — 깨진 파일을 고치지 않는 한 매 턴 반복돼 소음이 된다).
    for err in hooks.parse_errors() {
        renderer.ensure_started();
        eprintln!("[hooks] {err}");
        renderer.event(&json!({
            "type": "userMessage",
            "event": { "message": crate::i18n::tr(&format!("훅 설정을 읽지 못했습니다 — 문법 오류로 무시됩니다: {err}"), &format!("Could not read the hook settings — ignored because of a syntax error: {err}")), "level": "warning" },
        }));
    }
    if !hooks.unsupported_events().is_empty() {
        let events = hooks.unsupported_events().join(", ");
        renderer.ensure_started();
        renderer.event(&json!({
            "type": "userMessage",
            "event": { "message": crate::i18n::tr(&format!("지원하지 않는 훅 이벤트라 실행되지 않습니다: {events}"), &format!("These hook events are not supported and will not run: {events}")), "level": "info" },
        }));
    }
    // AG-05: gRPC 는 이 빌드에 없다 — 켠 사용자에게 아무것도 시작되지 않는다고 알린다.
    if crate::grpc_server::grpc_status(&settings.raw).enabled {
        renderer.event(&json!({
            "type": "userMessage",
            "event": { "message": crate::i18n::tr("이 빌드는 gRPC 를 지원하지 않습니다. `optional.grpc.enabled` 를 켜도 서버는 시작되지 않습니다.", "This build does not support gRPC. No server is started although `optional.grpc.enabled` is on."), "level": "warning" },
        }));
    }
    // 작업 폴더가 가져온 실행 항목(훅 · MCP 서버)은 승인한 것만 돌린다 (`BUG-002`).
    let mut exec_gate = crate::exec_gate::ExecGate::new();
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
    let mut compactor = build_compactor(&settings, gate_threshold, None);
    // 창 크기 학습 (Phase 4-1) — 넘침에서 배운 창을 워크스페이스에 쌓는다.
    let mut window_registry = crate::p11_runtime::ContextWindowRegistry::load(&cwd);
    let mut token_calibration = crate::compact::TokenCalibration::load(&cwd);
    let mut server_window: Option<u32> = None;
    let mut server_window_probed = false;
    let mut learned_window_notice_shown = false;
    let mut last_window: u32 = crate::compact::DEFAULT_WINDOW_TOKENS;
    let mut window_key = build_window_key(&settings);
    // 플러그인 — 원본 createRuntimeEnvironment: 설정 경로에서 manifest 를 읽고
    // 도구를 레지스트리에 등록한다 (실행은 샌드박스로 라우팅).
    executor.register_plugin_tools(&cwd);

    let verifier = CompletionVerifier::from_settings(&settings.raw);
    let mut recovery = crate::recovery::RecoveryLedger::new();
    let mut retry_policy = retry_policy_from(&settings);
    let iteration_delay_ms = settings.raw_u64("runtime.iterationDelayMs", 0).min(60_000);
    let mut tool_call_counts: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
    // 스마트 라우팅 — 원본 `ProviderFactory.create` 의 게이트 (`smartRouter.enabled`) 와 같다:
    // 꺼져 있으면 라우터는 모델을 정하지 않는다 (그 밖에는 본문 바이트가 동일해야 한다).
    let mut smart_router_on = smart_router_enabled(&settings);
    let mut smart_router = build_smart_router(&settings);
    let mut run_history = crate::run_history::RunHistory::load(&cwd);
    // 원본 `DriveRecoveryLedger` — 라우터가 후보를 넘긴 수를 여기에 남긴다
    // (원본 `ConversationRuntime.ts:3856` → `recordDriveRun`).
    let mut drive_ledger = crate::p17_recovery::DriveRecoveryLedger::new();
    let mut provider_attempts = 0u64;
    let mut trust = crate::trust::TrustStore::load(&cwd);
    // 이번 실행 동안 허용(`allowForRun`) — 프로세스 메모리에만 유지하며 디스크 `trust.json` 에 쓰지 않는다.
    let mut allow_for_run = false;
    // plan_skydive P1: 이번 실행 동안만 사는 데스크톱 상태(화면 전송 동의 등) — 디스크에 저장하지 않는다.
    let mut desktop_state = crate::desktop::RunState::default();
    // 마지막 실행이 저장한 대화 — 바깥에서 대화가 바뀌면 백그라운드 연결(P4-8)을 푼다.
    let mut own_session: Option<String> = None;
    // MCP — 지연 초기화: /undo · /redo · /plan-execute 등 슬래시 명령 전용 턴에서는 외부 MCP 서버를 기동하지 않고
    // 첫 실제 LLM 턴 진입 시에만 1회 연결해 도구 브리지를 등록한다.
    let mut mcp_opt: Option<McpManager> = None;
    let mut mcp_defs: Vec<Value> = Vec::new();
    // 모델에 광고한 MCP 함수 이름 → (서버, 서버가 알린 도구). 호출은 이 표에 있는 이름만 받는다.
    let mut mcp_routes = McpRoutes::new();
    // 앱이 서버를 띄워 두는 실행: 목록이 바뀌면 다시 읽고, 못 쓰는 이유는 한 번씩만 알린다.
    if let Some(dir) = &args.host_mcp {
        crate::mcp_host::use_host(dir.clone());
    }
    let mut mcp_revision = 0u64;
    // 연결에 실패한 서버는 이후 지시에서 다시 시도한다(`mcp::McpRetry`).
    let mut mcp_retry = crate::mcp::McpRetry::default();
    let mut mcp_turn = 0u64;
    let mut mcp_told: std::collections::HashSet<(String, String)> = std::collections::HashSet::new();
    // 전체점검 QA(2026-12-04): `agents_config.json`의 `a2a.localServerEnabled`/포트/`requireToken`
    // 은 승인 카드까지는 뜨지만(`workspace_exec::agents_item`), 실제로 서버를 띄우는 코드가
    // 데스크톱(별도 프로세스에서 자체 구동)에만 있고 이 CLI/데몬 경로엔 전혀 없어 승인해도
    // 조용히 아무 일도 안 일어났다. 데스크톱이 관리하는 실행(`--host-mcp`)이면 데스크톱이
    // 이미 자기 프로세스에서 띄우므로 중복으로 띄우지 않는다.
    let mut local_a2a_server: Option<DaemonA2aServer> = None;
    // Z-02: 마지막으로 알린 서버 시작 실패(포트, 사유) — 같은 실패를 프롬프트마다 되풀이해 알리지 않는다.
    let mut local_a2a_failed: Option<(u16, String)> = None;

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
    // G-02 — ContextInjectionHook: 파일 도구 경로의 AGENTS.md 중복 주입 방지 및 총량 상한 추적.
    let mut injected_context_paths: std::collections::HashSet<String> =
        std::collections::HashSet::new();
    let mut injected_context_chars: usize = 0;

    let mut iterations = 0u32;
    // 한도 사전 경고는 실행(반복 횟수를 0 으로 되돌리기 전까지)당 한 번 — 큐·`/goal` 이어가기마다 되풀이하지 않는다.
    let mut limit_warned = false;
    let mut usage_input = 0u64;
    let mut usage_output = 0u64;
    // qwen-code 비교조사(2026-12-05, plan/03 §3.3) — 프롬프트 캐시 적중·생성 토큰 계측.
    let mut usage_cached_input_tokens = 0u64;
    let mut usage_cache_creation_tokens = 0u64;
    let mut usage_estimate = 0u64;
    let mut run_ttft_ms: Option<u64> = None;
    let mut run_elapsed_ms: u64 = 0;
    let mut stop_reason = "completed".to_string();
    // 이 실행에서 슬래시 명령이 아닌 실제 요청이 돌았는가 — Undo 의 중지 안내를 지울지 정한다.
    let mut model_request_ran = false;
    let mut verified_in_loop = false;
    let mut final_text = String::new();
    let mut model_substituted: Option<(String, String)> = None;
    let mut aborted_text: Option<String> = None;
    let mut aborted_ids: Option<Vec<String>> = None;
    let mut active_workflow: Option<String> = None;
    let mut workflow_objective = String::new();
    let mut goal_session_id: Option<String> = None;
    // 엔진이 큐에 넣은 `/goal` 반복 — 중지하면 이것만 뺀다(사용자가 넣은 지시는 남긴다).
    let mut goal_queued: Vec<String> = Vec::new();
    let mut goal_iter: u32 = 0;
    let mut goal_target_iters: u32 = 0;
    let mut goal_auto_continues: u32 = 0;
    let mut goal_consecutive_failures: u32 = 0;
    let mut goal_token_start: u64 = 0;
    let mut goal_prev_text = String::new();
    let mut next_is_goal_continuation = false;
    let mut active_plan_id: Option<(String, Vec<String>)> = None;
    // RC5-6(실행 QA 5차): `/plan-execute` · `/autopilot` 실행 중 실제로 실행된 도구 호출 수 — 0 이면
    // 단계를 "done" 으로 일괄 표시하지 않는다.
    let mut plan_tool_calls: u32 = 0;
    // RC5-7: `--phase-max-iterations` — (계획 시작 시 iterations, 계획 전체 턴 상한 = 단계당 상한 × 단계 수).
    let mut plan_iteration_cap: Option<(u32, u32)> = None;
    let mut warned_large_undo: std::collections::HashSet<String> = std::collections::HashSet::new();
    // plan(진행) 이벤트 중복 제거 — 원본 `ttyRenderer`(터미널 렌더러).
    // 작은 창에서 `tool_search` 로 찾아 "풀어 준" 도구 이름 — 이번 실행 내내 유지된다
    // (사용자 지시, 2026-12-03: 창이 작아 도구를 줄였다는 안내를 매번 띄우는 대신,
    // 모델이 필요할 때 `tool_search` 로 찾아 쓰게 한다).
    let mut unlocked_tools: std::collections::HashSet<String> = discovered_tools_in(&history);
    let mut frozen_mcp_schemas: std::collections::HashMap<String, Value> = std::collections::HashMap::new();
    // plan2 P2-15: 모델이 지금 알고 있는 시스템 지시(`history[0]` + 이후 알린 변경). 아직 보낸 것이 없으면 None.
    let mut announced_system: Option<String> = None;
    let mut system_delta: Option<String> = None;
    // plan/03 §3.5-2: 요약 압축 3연속 실패 서킷 브레이커.
    let mut compact_breaker = crate::compact::CompactCircuitBreaker::default();
    // plan/03 §3.4: 직전 프로바이더 실측(`input_tokens + output_tokens`) 앵커 — O(1) 증분 토큰 체크.
    let mut token_anchor: Option<(usize, u64)> = None;
    // plan/04 §3.3-4: `paths:` 조건부 스킬 세션당 1회 지연 활성화 레지스트리.
    let mut activation_index = tools::build_active_skill_index_cached(&cwd, Some(&settings));
    let mut skill_activation = crate::p11_runtime::SkillActivationRegistry::from_skills(activation_index.list());
    // plan/05 §3.3: `--daemon` 턴 경계 증분 리로드용 파일 `(mtime_nanos, len)` + `mcp_revision` 스탬프.
    // 설정을 읽은 직후의 상태를 기준으로 잡는다 — 첫 실행 중에 바뀐 설정도 다음 턴에 보이도록
    // (37차 QA BUG-1210-001).
    let mut daemon_stamp: Option<DaemonReloadStamp> =
        Some(DaemonReloadStamp::capture(&args.config, &cwd, &session_file));

    // RC5-10(실행 QA 5차): `SessionStart` 훅 — 예전엔 등록·승인만 되고 어디서도 실행되지 않았다.
    // 실행(세션) 시작에 한 번 돈다. 승인 · 읽기 전용 규칙은 다른 훅과 같다(`exec_gate::run_hooks`).
    let mut session_start_aborted = false;
    {
        let gate_ctx = gate_context(&settings, args, &cwd, &control_file);
        let held = about_to_run(&queue);
        let start_run = crate::exec_gate::run_hooks(
            &mut exec_gate,
            &mut renderer,
            &gate_ctx,
            &hooks,
            crate::hooks::SESSION_START,
            None,
            &json!({ "cwd": cwd.to_string_lossy(), "sessionFile": session_file.to_string_lossy(), "runId": run_id }),
            &cancel_rx,
            &mut queue,
            &cancel_tx,
        )
        .await;
        if start_run.aborted {
            let _ = consume_abort(&control_file, &mut queue, &mut aborted_text, &mut aborted_ids, &cancel_tx).await;
            for stopped in queue.take_matching(|p| held.contains(&p.id)) {
                record_unanswered_turn(&mut history, &stopped.text, "[중단됨]");
            }
            // 새 지시가 딸려 왔으면 그것을 이어서 돌리고, 빈 중지면 아무것도 돌리지 않는다.
            session_start_aborted = queue.is_empty();
            if session_start_aborted {
                stop_reason = "aborted".to_string();
            } else {
                let _ = cancel_tx.send(false);
            }
        }
    }

    'daemon_session: loop {
    // 대체 모델로 바꿨으면 원래 모델 — 그 지시에만 쓴다(provider 는 상주 엔진에서 계속 쓴다). 되돌리는 곳은
    // 둘: 다음 지시 시작, 그리고 `'outer` 를 중간에 나온 경우까지 거치는 실행 기록 뒤.
    let mut fallback_from: Option<String> = None;
    // 종료 요청이 와 있으면 대기열의 다음 지시를 시작하지 않는다 — 지금 답은 마치고 유휴 루프에서
    // 끝난다 (37차 QA BUG-1210-003).
    'outer: while let Some((prompt, prompt_ids)) = if session_start_aborted {
        session_start_aborted = false;
        renderer.ensure_started();
        None
    } else if args.daemon && control::shutdown_requested(&control_file) {
        None
    } else if desktop_state.monitor.as_ref().is_some_and(|m| m.bus.killed()) {
        // 비상 정지(Esc 두 번) 뒤에는 남은 지시를 시작하지 않는다(P4-4).
        None
    } else {
        next_prompt(&mut queue)
    } {
        stop_reason = "completed".to_string();
        if let Some(model) = fallback_from.take() {
            provider.set_model(&model);
        }
        if ids_aware {
            renderer.set_turn_prompt_ids(Some(prompt_ids));
        }
        // 되돌리기 체크포인트 (Phase 4-4) — 프롬프트 단위로 연다. 이게 없으면
        // `record_before` 이 기록할 체크포인트를 못 찾아서 `/undo` 가 되감을 것이 없다.
        let checkpoint_id = undo.start_prompt();
        // abort-redirect 로 온 텍스트는 다음 턴의 맨 앞.
        let mut prompt = match aborted_text.take() {
            Some(t) if !t.trim().is_empty() => format!("{t}\n{prompt}"),
            _ => prompt,
        };
        // `/desktop dry-run <요청>` — 이번 지시만 입력 없이 계획만 만든다(P4-9).
        desktop_state.start_prompt();
        if let Some(rest) = crate::desktop::dry_run_command(&prompt).map(str::to_string) {
            desktop_state.force_dry_run = true;
            prompt = rest;
        }
        run_history.start(&run_id, &prompt);
        let is_goal_cont = std::mem::take(&mut next_is_goal_continuation);
        if is_goal_cont {
            active_workflow = Some("goal".to_string());
        } else {
            active_workflow = None;
            workflow_objective.clear();
            goal_session_id = None;
            goal_iter = 0;
            goal_target_iters = 0;
            goal_auto_continues = 0;
            goal_consecutive_failures = 0;
            goal_prev_text.clear();
            active_plan_id = None;
            plan_tool_calls = 0;
            plan_iteration_cap = None;
        }

        if let Some(msg) = corrupt_session_notice.take() {
            renderer.ensure_started();
            eprintln!("[session] {msg}");
            renderer.event(&json!({
                "type": "userMessage",
                "event": { "message": msg, "level": "warning" },
            }));
        }

        // 켜 두면 동작할 것처럼 보이지만 이 빌드에는 없는 연동 — 말없이 무시하지 않는다(35차 BUG-045). 실행마다 한 번.
        if !unsupported_integration_notice_shown {
            unsupported_integration_notice_shown = true;
            let enabled = |state: &Value| state["state"].as_str().is_some_and(|s| s != "disabled");
            let mut names = Vec::new();
            if enabled(&crate::integrations::telegram_config_status(&settings.raw)) {
                names.push(crate::i18n::tr("텔레그램", "Telegram"));
            }
            if enabled(&crate::p12_auth::oauth_config_status(&settings.raw)) {
                names.push("OAuth".to_string());
            }
            if !names.is_empty() {
                renderer.ensure_started();
                // V-12: UI 언어에 맞춰 낸다.
                let msg = crate::i18n::tr(
                    "{} 연동이 설정에서 켜져 있지만 이 버전은 지원하지 않아 동작하지 않습니다. 설정에서 끄거나 무시하세요.",
                    "The {} integration is turned on in settings but this version does not support it, so it does nothing. Turn it off in settings or ignore this.",
                )
                .replacen("{}", &names.join("·"), 1);
                eprintln!("[integrations] {msg}");
                renderer.event(&json!({ "type": "userMessage", "event": { "message": msg, "level": "warning" } }));
            }
        }

        // `/numbers` · `/click N` (P4-2) — 모델을 거치지 않는다.
        if let Some(command) = crate::desktop::numbers::command(&prompt) {
            undo.drop_last_checkpoint();
            renderer.ensure_started();
            let ctx = DesktopCallCtx {
                renderer: &mut renderer,
                control_file: &control_file,
                settings: &settings,
                terminal: args.terminal,
                yes: args.yes,
                host_control: has_host_control(args),
                queue: &mut queue,
                cancel_tx: &cancel_tx,
                cancel_rx: cancel_rx.clone(),
            };
            let reply = desktop_numbers(ctx, &mut desktop_state, command).await;
            renderer.command_reply(&reply, false);
            final_text = reply;
            continue;
        }

        // slash command 워크플로 — /plan-execute · /goal · /ultrawork · /help · /version.
        // 자율 루프 7종은 가짜 완료 클로저 대신 실제 LLM + 도구 루프로 진입한다 (BUG-003).
        if let Some((workflow, objective)) =
            crate::slash::SlashCommandRegistry::new().parse_with_objective(&prompt)
        {
            if workflow == "compact" {
                undo.drop_last_checkpoint();
                renderer.ensure_started();
                let vis = match settings.permission_mode {
                    crate::config::PermissionMode::ReadOnly => tools::VisibilityMode::ReadOnly,
                    _ => tools::VisibilityMode::Full,
                };
                let mut compact_tools = tools::visible_definitions_for_workspace(vis, &settings.raw, &cwd);
                compact_tools.extend(mcp_defs.iter().cloned());
                let tools_tokens = crate::compact::estimate_tools_tokens(&compact_tools);
                let (did_compact, before_tok, after_tok, note) =
                    crate::compact::manual_compact_with_budget(
                        &compactor,
                        &mut history,
                        tools_tokens,
                        token_calibration.ratio,
                    );
                if did_compact {
                    compact_breaker.record_success();
                    token_anchor = None;
                    cache_break.notify_compaction();
                    refresh_system_message(&mut history, announced_system.as_deref());
                    executor.mark_all_files_evicted();
                    journal.record_compacted_out(iterations);
                    let _ = compact_session_history(
                        &session_file,
                        &run_id,
                        &history,
                        &mut saved_cursor,
                        Some(&cwd),
                    )
                    .await;
                }
                let configured_window = settings
                    .raw_u64("contextWindow.maxTokens", crate::compact::DEFAULT_WINDOW_TOKENS as u64)
                    .clamp(2_048, 2_000_000) as u32;
                last_window = server_window.map(|s| configured_window.min(s)).unwrap_or(configured_window);
                renderer.set_window(last_window);
                renderer.event(&json!({
                    "type": "contextWindow",
                    "maxTokens": last_window,
                    "estimatedTokens": after_tok,
                    "windowTokens": last_window,
                    "usedTokens": after_tok,
                    "windowSource": "default",
                    "windowState": "known",
                    "verdict": "send",
                    "status": if did_compact { "compacted" } else { "ok" },
                    "compacted": did_compact,
                    "detail": note,
                }));
                renderer.event(&json!({
                    "type": "usage",
                    "usage": {
                        "inputTokens": after_tok,
                        "outputTokens": 0,
                        "totalTokens": after_tok,
                        "maxTokens": last_window,
                        "model": provider.model(),
                    },
                }));
                let msg = if did_compact {
                    crate::i18n::tr(&format!("컨텍스트 메모리 압축 완료: {before_tok} → {after_tok} 토큰 ({note})"), &format!("Context compacted: {before_tok} → {after_tok} tokens ({note})"))
                } else {
                    crate::i18n::tr(&format!("압축할 이전 대화가 충분하지 않습니다 (현재 {after_tok} 토큰 · {note})."), &format!("Nothing to compact yet (now {after_tok} tokens · {note})"))
                };
                renderer.command_reply(&msg, false);
                usage_estimate = after_tok;
                usage_input = after_tok;
                final_text = msg;
                continue;
            }
            // `/undo` · `/redo` 는 이 턴에서 파일을 바꾸지 않는다 — 방금 연 **빈**
            // 체크포인트가 되돌림 대상에 끼지 않게 먼저 지운다 (순서 중요:
            // `rewind_last` 는 마지막 체크포인트를 pop하므로 여기에 빈 것이 있으면
            // 되돌릴 것이 없는 상태로 끝난다).
            if matches!(workflow, "undo" | "redo" | "help" | "version") {
                undo.drop_last_checkpoint();
            }
            if workflow == "help" {
                renderer.ensure_started();
                let reg = crate::slash::SlashCommandRegistry::new();
                let mut lines = vec![crate::i18n::tr("사용 가능한 슬래시 명령어:", "Available slash commands:")];
                for c in &reg.commands {
                    lines.push(format!("  {} — {}", c.name, c.description));
                }
                for (name, description) in crate::slash::DIRECT_COMMANDS {
                    lines.push(format!("  {name} — {description}"));
                }
                let msg = lines.join("\n");
                renderer.command_reply(&msg, false);
                final_text = msg;
                continue;
            }
            if workflow == "version" {
                renderer.ensure_started();
                let msg = format!("connect-engine v{}", env!("CARGO_PKG_VERSION"));
                renderer.command_reply(&msg, false);
                final_text = msg;
                continue;
            }
            if matches!(
                workflow,
                "plan-execute" | "goal" | "autopilot" | "ultrawork" | "multi-edit" | "ponytail"
            ) {
                let obj = objective.trim();
                if obj.is_empty() {
                    undo.drop_last_checkpoint();
                    renderer.ensure_started();
                    stop_reason = COMMAND_FAILED.to_string();
                    let err_msg = crate::i18n::tr(
                        &format!("Usage: /{workflow} <objective> — 실행할 목표를 입력하세요."),
                        &format!("Usage: /{workflow} <objective> — enter the goal to run."),
                    );
                    renderer.command_reply(&err_msg, true);
                    final_text = err_msg;
                    continue;
                }
                active_workflow = Some(workflow.to_string());
                workflow_objective = obj.to_string();
                if matches!(workflow, "plan-execute" | "autopilot") {
                    let max_phases = settings.raw_u64("plan.maxPhases", 8).clamp(1, 99) as usize;
                    let llm_decomp = settings.raw_bool("plan.llmDecomposition", true);
                    let mut phases = if llm_decomp {
                        let poll_ctl = control_file.clone();
                        let poll_tx = cancel_tx.clone();
                        let abort_poller = tokio::spawn(async move {
                            loop {
                                if control::has_pending_abort(&poll_ctl) {
                                    let _ = poll_tx.send(true);
                                    break;
                                }
                                tokio::time::sleep(Duration::from_millis(50)).await;
                            }
                        });
                        // H-7: 계획 분해는 모델 호출 한 번이라 느린 서버에서는 오래 걸린다 — 대기 안내를 낸다.
                        let decomp = with_wait_beat(
                            crate::plan::decompose(obj, &provider, &cancel_rx),
                            &settings,
                            &mut renderer,
                            "계획을 분해하는 중".to_string(),
                            "Decomposing the plan".to_string(),
                        )
                        .await;
                        abort_poller.abort();
                        if *cancel_rx.borrow() || control::has_pending_abort(&control_file) {
                            let _ = cancel_tx.send(true);
                            let _ = consume_abort(
                                &control_file,
                                &mut queue,
                                &mut aborted_text,
                                &mut aborted_ids,
                                &cancel_tx,
                            )
                            .await;
                            undo.drop_last_checkpoint();
                            renderer.ensure_started();
                            stop_reason = "aborted".to_string();
                            record_unanswered_turn(&mut history, &prompt, "[중단됨]");
                            break 'outer;
                        }
                        decomp.unwrap_or_else(|| vec!["분석".into(), "구현".into(), "검증".into()])
                    } else {
                        vec!["분석".into(), "구현".into(), "검증".into()]
                    };
                    phases.truncate(max_phases);
                    let phases_str = phases.join(" → ");
                    if settings.raw_bool("plan.confirmDecomposition", true)
                        && !args.yes
                        && (args.terminal || args.interactive_control)
                    {
                        renderer.ensure_started();
                        // E-1(plan/09): 선택지는 화면 언어로 보이되, 아래 응답 해석은 두 언어를 모두 받는다 —
                        // 답이 고른 글자 그대로 돌아오므로 한쪽만 받으면 영어 화면의 "Abort" 가 무시된다.
                        let (proceed_label, abort_label) = plan_confirm_choices();
                        let confirm_q = json!({
                            "question": crate::i18n::tr(
                                &format!("/{workflow} 단계 분해 결과:\n{phases_str}\n\n이 계획대로 실행할까요?"),
                                &format!("/{workflow} step breakdown:\n{phases_str}\n\nRun this plan?"),
                            ),
                            "choices": [proceed_label, abort_label],
                            "defaultAnswer": proceed_label,
                        });
                        match ask_user(
                            &mut renderer,
                            &control_file,
                            &confirm_q,
                            args.terminal,
                            has_host_control(args),
                            args.answer.as_deref(),
                            settings.interactive_control_timeout_ms,
                            &mut queue,
                            &cancel_tx,
                        )
                        .await
                        {
                            Ok(Some(ans)) if is_plan_abort_answer(&ans) => {
                                undo.drop_last_checkpoint();
                                renderer.ensure_started();
                                stop_reason = "aborted".to_string();
                                let cancelled = crate::i18n::tr("계획 실행을 취소했습니다.", "Plan execution cancelled.");
                                renderer.command_reply(&cancelled, false);
                                record_unanswered_turn(&mut history, &prompt, &cancelled);
                                final_text = cancelled;
                                break 'outer;
                            }
                            Ok(None) => {
                                undo.drop_last_checkpoint();
                                stop_reason = "aborted".to_string();
                                record_unanswered_turn(&mut history, &prompt, "[중단됨]");
                                break 'outer;
                            }
                            _ => {}
                        }
                    }
                    let mut plan_store = crate::plan::PlanStore::load(&cwd);
                    let plan_id = plan_store.create(obj, phases.clone());
                    if !phases.is_empty() {
                        plan_store.set_phase(&plan_id, "p1", "running", "executing");
                    }
                    plan_tool_calls = 0;
                    // RC5-7: 단계들은 한 번의 프롬프트로 이어서 실행되므로, 단계당 상한을 단계 수만큼 곱한
                    // 값을 이 계획 전체의 턴 상한으로 쓴다(전역 `--max-iterations` 도 그대로 적용된다).
                    let per_phase = phase_max_iterations(args, &settings);
                    plan_iteration_cap = Some((iterations, per_phase.saturating_mul(phases.len().max(1) as u32)));
                    active_plan_id = Some((plan_id, phases.clone()));
                    renderer.event(&json!({
                        "type": "progress",
                        "event": {
                            "taskId": run_id,
                            "stage": workflow,
                            "title": crate::i18n::tr(&format!("/{workflow} 단계 분해"), &format!("/{workflow} phase breakdown")),
                            "status": "running",
                            "detail": crate::i18n::tr(&format!("단계 계획: {phases_str}"), &format!("Phase plan: {phases_str}")),
                        },
                    }));
                    prompt = format!(
                        "[워크플로 /{workflow}] 목표: {obj}\n실행 단계: {phases_str}\n위 단계를 순서대로 실제 도구로 수행·검증하고 최종 결과만 보고하세요."
                    );
                } else {
                    if workflow == "goal" {
                        goal_target_iters = goal_max_iterations(&settings);
                        let mut goal_store = crate::goal::GoalStore::load(&cwd);
                        let gid = goal_store.create(obj);
                        goal_store.update(&gid, "running", 1, "started");
                        goal_session_id = Some(gid);
                        goal_iter = 1;
                        goal_auto_continues = 0;
                        goal_consecutive_failures = 0;
                        goal_token_start = usage_input.saturating_add(usage_output);
                        goal_prev_text.clear();
                    }
                    renderer.event(&json!({
                        "type": "progress",
                        "event": {
                            "taskId": run_id,
                            "stage": workflow,
                            "title": crate::i18n::tr(&format!("/{workflow} 실행 시작"), &format!("/{workflow} started")),
                            "status": "running",
                            "detail": obj,
                        },
                    }));
                    if workflow == "ponytail" {
                        prompt = format!(
                            "[워크플로 /ponytail] 목표: {obj}\n불필요한 변경을 피하고 최소 범위 코드만 도구로 수정한 뒤 검증하세요."
                        );
                    } else if matches!(workflow, "multi-edit" | "ultrawork") {
                        let max_agents = settings.raw_u64("multiEdit.maxAgents", 2).clamp(1, 16);
                        prompt = format!(
                            "[워크플로 /{workflow}] 목표: {obj}\n최대 병렬 에이전트 상한: {max_agents}개 (delegate_task 동시 위임 시 준수)\n도구를 사용해 작업을 실행하고 테스트/검증으로 목표 완결을 확인하세요."
                        );
                    } else if workflow == "goal" {
                        prompt = format!(
                            "[워크플로 /goal] 목표: {obj}\n도구를 사용해 작업을 실행하고 테스트/검증으로 목표 완결을 확인하세요. 목표가 완전히 끝나면 마지막에 GOAL_COMPLETE 를 포함하세요."
                        );
                    } else {
                        prompt = format!(
                            "[워크플로 /{workflow}] 목표: {obj}\n도구를 사용해 작업을 실행하고 테스트/검증으로 목표 완결을 확인하세요."
                        );
                    }
                }
            } else {
                let result = run_workflow_with_settings(workflow, &objective, &cwd, Some(&session_file), &verifier, &provider, &mut undo, &settings).await;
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
                if !ok {
                    stop_reason = COMMAND_FAILED.to_string();
                }
                // 17차 QA(2026-12-04, BUG-1): 대화창 `/rename` 은 `progress` 결과 카드 안에만
                // 새 제목을 담아 보냈다 — 웹뷰 머리글(`#chatTitle`)은 `sessionTitle` 타입 메시지
                // 만 보고 갱신하므로(`renderChatTitle`), 세션 목록(`✎`)으로 바꾼 이름과 달리
                // 대화창 안의 `/rename` 뒤에는 머리글이 즉시 갱신되지 않았다.
                if workflow == "rename" && ok {
                    renderer.event(&json!({
                        "type": "sessionTitle",
                        "title": result["title"].as_str().unwrap_or(""),
                    }));
                }
                if let Some(notice) = result["notice"].as_str() {
                    renderer.ensure_started();
                    renderer.event(&json!({
                        "type": "userMessage",
                        "event": { "message": notice, "level": "warning" },
                    }));
                }
                let detail_str = result["text"]
                    .as_str()
                    .or_else(|| result["message"].as_str())
                    .or_else(|| result["error"].as_str())
                    .map(String::from)
                    .unwrap_or_else(|| result.to_string());
                final_text = detail_str.clone();
                renderer.reply_shown(&detail_str, !ok);
                renderer.event(&json!({
                    "type": "progress",
                    "event": {
                        "taskId": run_id,
                        "stage": workflow,
                        "title": crate::i18n::tr(
                            &format!("/{workflow} 실행 결과"),
                            &format!("/{workflow} result"),
                        ),
                        "status": status,
                        "detail": detail_str,
                        "result": result,
                    },
                }));
                journal.record(
                    crate::journal::RULE,
                    &format!("workflow /{}: {}", workflow, result["ok"]),
                    iterations,
                );
                // B-2: `/new` 는 디스크의 활성 대화만 바꿨다 — `--daemon` 의 메모리 이력·저장 커서가 그대로면
                // 다음 지시가 이전 대화를 이어받고, 새 대화에는 일부만 저장된다. 시스템 프롬프트만 남기고 비운다.
                if workflow == "new" && ok {
                    desktop_state.bound = None;
                    let keep = leading_system_count(&history).max(1).min(history.len());
                    history.truncate(keep);
                    saved_cursor = 0;
                    token_anchor = None;
                    announced_system = None;
                    unlocked_tools.clear();
                    frozen_mcp_schemas.clear();
                    skill_activation = crate::p11_runtime::SkillActivationRegistry::from_skills(activation_index.list());
                    continue;
                }
                // BUG-005(13차 QA): `role: "assistant"` 만 history에 추가하면 `system -> assistant` 또는
                // `assistant -> assistant` 구조가 되어 엄격한 Jinja chat template 서버에서 다음 턴
                // HTTP 400 이 발생한다. 짝이 되는 `user` 발화를 먼저 넣는다.
                if history.last().is_none_or(|m| m["role"] != "user") {
                    history.push(json!({
                        "role": "user",
                        "content": prompt.clone(),
                    }));
                }
                history.push(json!({
                    "role": "assistant",
                    "content": crate::session::command_result_text(workflow, &result, ok),
                }));
                continue;
            }
        }

        // 미등록 슬래시 명령 거부 (단, POSIX 절대경로 `/usr/bin/foo` 처럼 두 번째 `/` 가 있으면 일반 프롬프트).
        let trimmed_p = prompt.trim();
        if trimmed_p.starts_with('/')
            && crate::claude_compat::expand_claude_command(&prompt, &cwd, None, &settings.raw).is_none()
            && crate::slash::SlashCommandRegistry::new().parse_with_objective(&prompt).is_none()
            && expand_skill_command(&prompt, &cwd, &settings).is_none()
        {
            let first_tok = trimmed_p.split_whitespace().next().unwrap_or("");
            if first_tok.len() > 1 && !first_tok[1..].contains('/') {
                undo.drop_last_checkpoint();
                renderer.ensure_started();
                stop_reason = "unknown-command".to_string();
                let valid_cmds: Vec<&str> = crate::slash::SlashCommandRegistry::new()
                    .commands
                    .iter()
                    .map(|c| c.name)
                    .chain(crate::slash::DIRECT_COMMANDS.iter().map(|(name, _)| *name))
                    .collect();
                let list = valid_cmds.join(", ");
                let msg = crate::i18n::tr(
                    &format!("알 수 없는 슬래시 명령어입니다: {first_tok}\n사용 가능: {list}"),
                    &format!("Unknown slash command: {first_tok}\nAvailable: {list}"),
                );
                renderer.command_reply(&msg, true);
                final_text = msg;
                continue;
            }
        }

        // 지연 MCP 초기화 전에 웹뷰에 즉시 streamStart 를 알려 UI가 대기 상태로 보이지 않게 한다.
        renderer.ensure_started();
        // 슬래시 명령이 아닌 실제 요청이 이 실행에서 시작됐다 — 끝나면 "직전 요청"이 된다 (39차 BUG-003).
        model_request_ran = true;

        // 지연 MCP 초기화 — 슬래시 명령어 분기를 통과한 첫 실제 LLM 턴에서만 1회 연결한다.
        // 응답 없는 서버는 시간 초과까지 기다리게 되므로, 무엇을 기다리는지와 실패를 알린다.
        let hosted = crate::mcp_host::hosted();
        let revision = crate::mcp_host::revision();
        mcp_turn += 1;
        let mut connect_stopped = false;
        if mcp_opt.is_none() || revision != mcp_revision {
            mcp_revision = revision;
            mcp_defs.clear();
            mcp_routes.clear();
            mcp_retry.clear();
            let mut manager = McpManager::from_settings_and_workspace(&settings.raw, &cwd);
            // 작업 폴더가 정의한 서버는 띄우기 전에 승인을 받는다. 앱이 띄우는 실행에서는 앱이 받는다.
            let gate_ctx = gate_context(&settings, args, &cwd, &control_file);
            let mut stopped = false;
            for (name, item) in manager.workspace_items().into_iter().filter(|_| !hosted) {
                match exec_gate.approve(&mut renderer, &gate_ctx, &item, &mut queue, &cancel_tx).await {
                    crate::exec_gate::Approval::Run => {}
                    crate::exec_gate::Approval::Skip => manager.block(&name),
                    crate::exec_gate::Approval::Aborted => {
                        stopped = true;
                        break;
                    }
                }
            }
            if stopped {
                record_unanswered_turn(&mut history, &prompt, "[중단됨]");
                if consume_abort(&control_file, &mut queue, &mut aborted_text, &mut aborted_ids, &cancel_tx).await {
                    undo.commit_open();
                    renderer.summary("", false, "aborted");
                    continue 'outer;
                }
                stop_reason = "aborted".to_string();
                break 'outer;
            }
            let mcp_names: Vec<(String, bool)> =
                manager.configs().iter().map(|c| (c.name.clone(), c.enabled)).collect();
            for (name, enabled) in &mcp_names {
                if *enabled && !hosted {
                    renderer.event(&json!({
                        "type": "userMessage",
                        "event": { "message": crate::i18n::tr(&format!("MCP 서버 '{name}' 에 연결하는 중입니다…"), &format!("Connecting to MCP server '{name}'…")), "level": "info" },
                    }));
                }
            }
            // plan2 P2-32: 서버들을 함께 접속한다 — 기다리는 시간이 합이 아니라 가장 느린 것 하나가 된다.
            let names: Vec<String> = mcp_names.iter().map(|(name, _)| name.clone()).collect();
            let (manager_back, connected) = connect_mcp_many(manager, &names, &cwd, &control_file, &cancel_tx).await;
            manager = manager_back;
            for ((name, conn_res, elapsed), enabled) in connected.into_iter().zip(mcp_names.iter().map(|(_, on)| *on)) {
                if matches!(conn_res, Err(crate::mcp::McpError::Aborted)) {
                    // 중지로 끝내지 못한 서버는 다음 지시에서 접속한다.
                    if connect_stopped {
                        if enabled {
                            mcp_retry.failed(&name, mcp_turn);
                        }
                    } else {
                        connect_stopped = true;
                        mcp_retry.stopped(&name, mcp_turn);
                    }
                    continue;
                }
                if enabled && !hosted && conn_res.is_err() {
                    mcp_retry.failed(&name, mcp_turn);
                }
                match conn_res {
                    Ok(()) => {
                        if let Some(lc) = manager.lifecycles.get(&name) {
                            add_mcp_server_tools(&mut executor, &mut mcp_defs, &mut mcp_routes, &name, &lc.tools);
                        }
                    }
                    Err(e) if enabled && hosted => {
                        if mcp_told.insert((name.clone(), e.msg())) {
                            renderer.event(&json!({
                                "type": "userMessage",
                                "event": {
                                    "message": crate::i18n::tr(
                                        &format!("MCP 서버 '{name}': {} — 이번 요청에는 이 서버의 도구가 없습니다. 상태는 🔗 MCP 창에서 확인하세요.", e.msg()),
                                        &format!("MCP server '{name}': {} — its tools are not available for this request. See the 🔗 MCP window.", e.msg()),
                                    ),
                                    "level": "warning",
                                },
                            }));
                        }
                    }
                    Err(e) if enabled => {
                        renderer.event(&json!({
                            "type": "userMessage",
                            "event": {
                                "message": crate::i18n::tr(
                                    &format!(
                                        "MCP 서버 '{name}' 연결 실패({}초): {} — 이 서버의 도구 없이 계속합니다. 쓰지 않는 서버는 MCP 설정에서 끄세요.",
                                        elapsed.as_secs(),
                                        e.msg()
                                    ),
                                    &format!(
                                        "MCP server '{name}' failed to connect ({}s): {} — continuing without this server's tools. Turn off servers you do not use in the MCP settings.",
                                        elapsed.as_secs(),
                                        e.msg()
                                    ),
                                ),
                                "level": "warning",
                            },
                        }));
                    }
                    Err(_) => {}
                }
            }
            mcp_opt = Some(manager);
        } else if !hosted && !mcp_retry.is_empty() {
            let due = mcp_retry.due(mcp_turn);
            if !due.is_empty() {
                let mut manager = mcp_opt.take().expect("재시도 대상이 있으면 관리자도 있다");
                // 그 사이 설정에서 끄거나 지운 서버는 다시 띄우지 않는다.
                let current = McpManager::from_settings_and_workspace(&settings.raw, &cwd);
                for name in due {
                    let wanted = current.configs().iter().any(|c| c.name == name && c.enabled)
                        && manager.configs().iter().any(|c| c.name == name && c.enabled);
                    if !wanted {
                        mcp_retry.forget(&name);
                        continue;
                    }
                    renderer.event(&json!({
                        "type": "userMessage",
                        "event": { "message": crate::i18n::tr(&format!("MCP 서버 '{name}' 에 다시 연결하는 중입니다…"), &format!("Reconnecting to MCP server '{name}'…")), "level": "info" },
                    }));
                    let (manager_back, conn_res) = connect_mcp(manager, &name, &cwd, &control_file, &cancel_tx).await;
                    manager = manager_back;
                    if matches!(conn_res, Err(crate::mcp::McpError::Aborted)) {
                        connect_stopped = true;
                        mcp_retry.stopped(&name, mcp_turn);
                        break;
                    }
                    match conn_res {
                        Ok(()) => {
                            mcp_retry.forget(&name);
                            if let Some(lc) = manager.lifecycles.get(&name) {
                                add_mcp_server_tools(&mut executor, &mut mcp_defs, &mut mcp_routes, &name, &lc.tools);
                            }
                        }
                        Err(e) => {
                            mcp_retry.failed(&name, mcp_turn);
                            renderer.event(&json!({
                                "type": "userMessage",
                                "event": { "message": crate::i18n::tr(&format!("MCP 서버 '{name}' 에 아직 연결하지 못했습니다: {}", e.msg()), &format!("Still cannot connect to MCP server '{name}': {}", e.msg())), "level": "warning" },
                            }));
                        }
                    }
                }
                mcp_opt = Some(manager);
            }
        }
        if connect_stopped {
            record_unanswered_turn(&mut history, &prompt, "[중단됨]");
            if consume_abort(&control_file, &mut queue, &mut aborted_text, &mut aborted_ids, &cancel_tx).await {
                undo.commit_open();
                renderer.summary("", false, "aborted");
                continue 'outer;
            }
            stop_reason = "aborted".to_string();
            break 'outer;
        }
        let mcp = mcp_opt.as_mut().expect("MCP 관리자는 바로 위에서 만든다");

        // Claude Code 커스텀 슬래시 커맨드(.claude/commands/*.md · 플러그인 commands/*.md) 전개.
        let prompt = if let Some((cmd, expanded)) =
            crate::claude_compat::expand_claude_command(&prompt, &cwd, None, &settings.raw)
        {
            journal.record(
                crate::journal::RULE,
                &format!("claude-command /{} ({})", cmd.name, cmd.source),
                iterations,
            );
            expanded
        } else if let Some((name, expanded)) = expand_skill_command(&prompt, &cwd, &settings) {
            journal.record(crate::journal::RULE, &format!("skill-command /{name}"), iterations);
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
        // QA-36 BUG-002: `agents_config.json` 이 존재하지만 JSON 문법 오류로 파싱 실패 시 경고 카드로 알린다.
        let (mut existing_am_cfg, am_cfg_warn) =
            crate::agent_manager::load_existing_agents_config_with_warning(&cwd);
        if let Some(warn) = am_cfg_warn {
            renderer.ensure_started();
            eprintln!("[agents] {warn}");
            renderer.event(&json!({
                "type": "userMessage",
                "event": {
                    "message": crate::i18n::tr(&format!("멀티에이전트 설정(agents_config.json)을 읽지 못해 기본 단일 모드로 동작합니다: {warn}"), &format!("Could not read the multi-agent settings (agents_config.json); running in single-agent mode: {warn}")),
                    "level": "warning",
                },
            }));
        }
        // 작업 폴더의 설정이 대화 · 자격 증명을 다른 곳으로 보내면 승인한 경우에만 쓴다.
        let redirect = existing_am_cfg
            .as_ref()
            .and_then(|c| crate::workspace_exec::agents_item(&cwd, c, &settings));
        if let Some(item) = redirect {
            let gate_ctx = gate_context(&settings, args, &cwd, &control_file);
            match exec_gate.approve(&mut renderer, &gate_ctx, &item, &mut queue, &cancel_tx).await {
                crate::exec_gate::Approval::Run => {}
                crate::exec_gate::Approval::Skip => existing_am_cfg = None,
                crate::exec_gate::Approval::Aborted => {
                    let _ = consume_abort(&control_file, &mut queue, &mut aborted_text, &mut aborted_ids, &cancel_tx).await;
                    stop_reason = "aborted".to_string();
                    record_unanswered_turn(&mut history, &prompt, "[중단됨]");
                    break 'outer;
                }
            }
        }
        // 하위 에이전트가 필요할 때 켜는 모델 서버 — 부르는 곳은 화면이 없는 태스크라 여기서 미리 한 번 묻는다.
        // 거절하면 그 에이전트를 부를 때 사유와 함께 실패한다(`model_server`).
        if let Some(cfg) = existing_am_cfg.as_ref() {
            let mut cfg = cfg.clone();
            cfg.apply_runtime_settings(&settings, &cwd);
            let scope = crate::model_server::trust_scope();
            for item in crate::model_server::exec_items(&cfg) {
                let gate_ctx = crate::exec_gate::GateContext { workspace: &scope, ..gate_context(&settings, args, &cwd, &control_file) };
                if exec_gate.approve(&mut renderer, &gate_ctx, &item, &mut queue, &cancel_tx).await == crate::exec_gate::Approval::Aborted {
                    let _ = consume_abort(&control_file, &mut queue, &mut aborted_text, &mut aborted_ids, &cancel_tx).await;
                    stop_reason = "aborted".to_string();
                    record_unanswered_turn(&mut history, &prompt, "[중단됨]");
                    break 'outer;
                }
            }
        }
        // 전체점검 QA(2026-12-04): 승인된(또는 승인이 필요 없는) `agents_config.json`이 로컬 A2A
        // 서버를 요청하면 실제로 띄운다 — 위 승인 절차를 통과(`existing_am_cfg`가 `Some`으로
        // 남아 있음)했을 때만, 데스크톱이 관리하는 실행(`--host-mcp`, 데스크톱이 자기 프로세스
        // 에서 이미 띄운다)이 아닐 때만. Z-02: 프롬프트마다 현재 설정에 맞춘다 — 설정을 고치면 카드·핸들러·토큰이
        // 바뀌고, 서버 사용을 끄면 닫힌다.
        if !crate::mcp_host::hosted() {
            let wanted = existing_am_cfg.as_ref().filter(|c| c.a2a.local_server_enabled && c.a2a.enabled);
            match sync_daemon_a2a_server(&mut local_a2a_server, &mut local_a2a_failed, wanted, &settings, &cwd).await {
                DaemonA2aSync::Started(addr) => {
                    renderer.event(&json!({
                        "type": "userMessage",
                        "event": {
                            "message": crate::i18n::tr(
                                &format!("로컬 A2A 서버가 http://{addr} 에서 시작됐습니다."),
                                &format!("Local A2A server started at http://{addr}."),
                            ),
                            "level": "info",
                        },
                    }));
                }
                DaemonA2aSync::Failed { error, notify: true } => {
                    renderer.event(&json!({
                        "type": "userMessage",
                        "event": {
                            "message": crate::i18n::tr(
                                &format!("로컬 A2A 서버를 시작하지 못했습니다: {error}"),
                                &format!("Could not start the local A2A server: {error}"),
                            ),
                            "level": "warning",
                        },
                    }));
                }
                DaemonA2aSync::Failed { .. } | DaemonA2aSync::Quiet => {}
            }
        }
        // 큐에 적재된 후속 프롬프트 진입 시(`continue 'outer`), 앞 프롬프트에서
        // AGENTS.md·SKILL.md·agents_config.json 이 바뀌었으면 정적 시스템 프리픽스를 갱신한다.
        // 변경이 없으면 캐시 히트(O(1) stat)로 `history[0]` 바이트 동일성을 그대로 유지한다.
        {
            let latest_static = build_static_system_prompt(&cwd, &settings, args);
            let mut desired_sys = latest_static.clone();
            if let Some(ref cfg) = existing_am_cfg {
                if cfg.enabled && (cfg.has_active_sub_agents() || cfg.has_main_agent_customizations()) {
                    let appendix = crate::agent_manager::build_main_agent_system_appendix(cfg, &cwd, &settings.raw);
                    if !appendix.is_empty() {
                        desired_sys = format!("{desired_sys}\n\n[Main Agent Orchestrator Prompt]\n{appendix}");
                    }
                }
            }
            cached_static_system_prompt = latest_static;
            // plan2 P2-15: 대화 도중이면 시스템 메시지는 두고 바뀐 것만 알린다.
            let answered = history.iter().any(|m| m["role"] == "assistant");
            match announced_system.as_deref() {
                Some(before) if answered => {
                    if let Some(delta) = system_prompt_delta(before, &desired_sys) {
                        system_delta = Some(delta);
                    }
                }
                _ => {
                    system_delta = None;
                    if let Some(sys) = history.first_mut().filter(|m| m["role"] == "system") {
                        let existing = sys["content"].as_str().unwrap_or("");
                        if existing != desired_sys
                            && !existing.ends_with(SYSTEM_CUT_MARK)
                        {
                            sys["content"] = json!(desired_sys);
                        }
                    }
                }
            }
            announced_system = Some(desired_sys);
        }
        // Y-15(검토 결과: 의도된 설계 — 바꾸지 않는다): 하위 에이전트가 하나도 켜져 있지 않으면 오케스트레이션(ORCHESTRATE 상태 카드,
        // 단계별 실행, 위임 도구)을 아예 돌리지 않는다. `main_agent.server` 는 그 오케스트레이션의 일부로 적용되므로 같은 조건을 따른다.
        // (시스템 프롬프트 덧붙임만 위의 `has_main_agent_customizations` 로 따로 판단한다.) 메인 서버만 바꾸려면 앱 설정의 서버를 쓴다.
        // 메인 에이전트의 생성 값(온도 · 최대 토큰 등)을 따로 정했는가 — 저장해 둔 서버 주소가 그 표시다.
        // `apply_runtime_settings` 가 연결 칸을 앱 서버로 바꾸므로 그 전에 본다.
        let main_params_set = existing_am_cfg.as_ref().is_some_and(|c| c.main_agent.server.is_base_url_configured());
        let am_cfg = existing_am_cfg.filter(|c| c.has_active_sub_agents()).map(|mut c| {
            c.apply_runtime_settings(&settings_for_delegate(&settings, args.yes), &cwd);
            c
        });
        // plan/03 §3.2(2026-12-05): `am_cfg`는 이 턴 루프가 끝날 때까지 바뀌지 않으므로(위에서
        // 1회만 만들어짐), `build_auto_routing_tool_def`(스킬 디스크 재스캔 포함)도 루프 밖에서
        // 딱 1번만 계산해 둔다 — 전엔 매 반복(`:1480` 자리) + `tool_search` 호출마다(`:2916` 자리)
        // 똑같은 디스크 I/O를 다시 했다.
        let auto_routing_tool_def: Option<Value> =
            am_cfg.as_ref().and_then(|cfg| crate::agent_manager::build_auto_routing_tool_def(cfg, &cwd));
        struct AbortOnDrop<T>(Option<tokio::task::JoinHandle<T>>);
        impl<T> Drop for AbortOnDrop<T> {
            fn drop(&mut self) {
                if let Some(h) = self.0.take() {
                    h.abort();
                }
            }
        }
        let mut am_parallel_handle: AbortOnDrop<Vec<crate::agent_manager::SubAgentResult>> =
            AbortOnDrop(None);
        let mut effective_prompt = prompt.clone();
        let mut base_max_tokens = settings.max_tokens;
        let mut main_server_applied = false;
        // 위임(`delegate_task`·`worker_task`)도 메인 에이전트 서버로 보낸다 — 지정이 없으면 `None`(앱 설정).
        let mut delegate_settings: Option<Settings> = None;
        if let Some(cfg) = &am_cfg {
            // 메인 에이전트의 연결(프로바이더 · 주소 · 키 · 모델)은 앱의 활성 프로필 그대로다. 생성 값을 따로
            // 정해 둔 설정이면 그 값만 얹는다.
            if !settings.base_url.starts_with("stub://") && main_params_set {
                main_server_applied = true;
                let mut ms = settings.clone();
                ms.temperature = cfg.main_agent.server.temperature;
                ms.top_p = Some(cfg.main_agent.server.top_p);
                // Y-15: 메인 에이전트 서버에 top_k 를 지정했다면 요청에 싣는다(0 = 서버 기본값이라 앱 설정을 그대로 둔다).
                if cfg.main_agent.server.top_k > 0 {
                    ms.top_k = Some(u64::from(cfg.main_agent.server.top_k));
                }
                // 참고(Y-15 검토): `max_tokens_explicit` 는 일부러 올리지 않는다 — 에이전트 서버의 max_tokens 는 항상 값이 있는(기본값
                // 포함) 필드라, 켜면 컨텍스트 창에 맞춘 자동 조정이 항상 꺼진다.
                ms.max_tokens = cfg.main_agent.server.max_tokens.max(128);
                base_max_tokens = ms.max_tokens;
                ms.request_timeout_ms = cfg.main_agent.server.timeout_sec.max(5) * 1000;
                let ms_fp = format!(
                    "{}|{}|{}|{}|{}|{}|{}|{}|{}|{:?}|{:?}|{}|{}|{}|{}|{}",
                    ms.engine.as_str(),
                    ms.base_url,
                    ms.model,
                    ms.api_key.as_deref().unwrap_or(""),
                    ms.temperature,
                    ms.top_p.unwrap_or(1.0),
                    ms.max_tokens,
                    ms.request_timeout_ms,
                    ms.think,
                    ms.reasoning_effort,
                    ms.top_k,
                    ms.max_tokens_explicit,
                    ms.raw.get("runtime").map(|v| v.to_string()).unwrap_or_default(),
                    ms.raw.get("anthropic").map(|v| v.to_string()).unwrap_or_default(),
                    ms.raw.get("visionInput").map(|v| v.to_string()).unwrap_or_default(),
                    ms.raw.pointer("/hooks/thinkMode").map(|v| v.to_string()).unwrap_or_default(),
                );
                if last_main_server_fp.as_deref() != Some(ms_fp.as_str()) {
                    provider = Provider::connect(&ms);
                    provider.load_persisted_echo(&session::reasoning_echo_records(&session_file));
                    last_main_server_fp = Some(ms_fp);
                }
                delegate_settings = Some(ms);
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
            let pre_watch = AbortWatch::spawn(&control_file, &cancel_tx);
            let pre_results = crate::agent_manager::run_stage_sub_agents_with_cancel(
                crate::agent_manager::ExecutionStage::PreProcess,
                cfg,
                &prompt,
                "",
                None,
                &cwd,
                Some(cancel_rx.clone()),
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
            drop(pre_watch);
            if *cancel_rx.borrow() {
                // B-1: 선행 서브 에이전트 중단도 조종 파일의 중단 신호를 소비한다(잔존하면 다음 요청이 즉시 중단된다).
                let _ = consume_abort(&control_file, &mut queue, &mut aborted_text, &mut aborted_ids, &cancel_tx).await;
                stop_reason = "aborted".to_string();
                record_unanswered_turn(&mut history, &prompt, "[중단됨]");
                break 'outer;
            }
            // 폴백이 꺼진(`fallback_to_main_on_sub_error=false`) 필수 서브의 실패는 요청을 중단한다.
            if let Some(msg) = crate::agent_manager::required_failure(&pre_results) {
                renderer.event(&json!({
                    "type": "error",
                    "event": { "message": msg, "level": "error" },
                }));
                record_unanswered_turn(&mut history, &prompt, &msg);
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
                            crate::agent_manager::merged_output_text(r)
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
                let cancel_bg = cancel_rx.clone();
                am_parallel_handle = AbortOnDrop(Some(tokio::spawn(async move {
                    crate::agent_manager::run_stage_sub_agents_with_cancel(
                        crate::agent_manager::ExecutionStage::Parallel,
                        &cfg_bg,
                        &prompt_bg,
                        "",
                        None,
                        &cwd_bg,
                        Some(cancel_bg),
                        |_| {},
                    )
                    .await
                })));
            }
        }
        if !main_server_applied && last_main_server_fp.is_some() {
            // 직전 턴에서 agents_config.json 메인 서버를 썼다가 이번 턴에 비활성화·제거된 경우 기본 설정으로 복구.
            provider = Provider::connect(&settings);
            provider.load_persisted_echo(&session::reasoning_echo_records(&session_file));
            last_main_server_fp = None;
        }

        // 열린 체크포인트를 먼저 디스크에 남긴다 — 승인 대기 중에 창을 닫아도 "이 요청이 있었고
        // 아무것도 바꾸지 않았다"를 알 수 있어, 다음 Undo 가 이전 작업을 지우지 않는다 (`BUG-003`).
        save_undo_or_warn(&undo, &cwd);
        crate::session::mark_turn_in_flight(&session_file, &prompt);
        // plan/03 §3.1: 턴마다 바뀌는 SecondBrain 검색 결과 등은 `history[0]`(system)가 아니라
        // 해당 `user` 메시지 직전 `<system-reminder>` 로 배치해 KV-캐시 프리픽스를 보존한다.
        let mut dynamic_reminders = build_dynamic_turn_reminders(&cwd, &settings, &prompt);
        dynamic_reminders.extend(system_delta.take());
        let user_msg_content = attach_turn_reminders_to_user_prompt(&effective_prompt, &dynamic_reminders);
        history.push(json!({ "role": "user", "content": user_msg_content }));

        // userPromptSubmit 훅 — 원본 `hooks` 의 라이프사이클.
        let gate_ctx = gate_context(&settings, args, &cwd, &control_file);
        let prompt_hooks = crate::exec_gate::run_hooks(
            &mut exec_gate,
            &mut renderer,
            &gate_ctx,
            &hooks,
            crate::hooks::USER_PROMPT_SUBMIT,
            None,
            &json!({ "prompt": prompt }),
            &cancel_rx,
            &mut queue,
            &cancel_tx,
        )
        .await;
        if prompt_hooks.ran > 0 {
            journal.record(
                crate::journal::USER_DECISION,
                &format!("hooks: {} hook(s) ran for prompt", prompt_hooks.ran),
                iterations,
            );
        }
        if prompt_hooks.aborted {
            history.push(json!({ "role": "assistant", "content": "[중단됨]" }));
            if consume_abort(&control_file, &mut queue, &mut aborted_text, &mut aborted_ids, &cancel_tx).await {
                undo.commit_open();
                renderer.summary("", false, "aborted");
                continue 'outer;
            }
            stop_reason = "aborted".to_string();
            break 'outer;
        }

        // 이번 지시가 잘려 보내졌다는 알림은 한 번만.
        let mut prompt_cut_reported = false;
        // 한 프롬프트의 턴 루프.
        let mut turn_text = String::new();
        // 도구 호출 앞의 말 다음에 오는 글은 빈 줄로 나눈다 — 길이 이어쓰기 조각은 그대로 붙인다.
        let mut segment_break = false;
        // 가벼운 모델은 사용자 지시의 첫 답에만 쓴다 — 작업 중 안내 뒤의 호출은 주 모델이다(CTX-03).
        let mut model_answered = false;
        // 툴 루프 가드 — 원본 `ConversationRuntime` 의 동일 fingerprint 반복 감지(`tool_loop.rs`).
        let mut loop_guard = crate::tool_loop::ToolLoopGuard::default();
        let auto_continue_enabled = settings.raw_bool("runtime.autoContinueUntilComplete", true);
        let max_auto_continues = settings
            .raw_u64("runtime.maxAutoContinues", 99)
            .min(1000) as u32;
        let empty_recovery_on = settings.raw_bool(
            "hooks.sessionRecovery.emptyResponseRecovery.enabled",
            true,
        );
        let incomplete_recovery_on = settings.raw_bool(
            "hooks.sessionRecovery.incompleteResponseRecovery.enabled",
            true,
        );
        let todo_cont_on = settings.raw_bool(
            "hooks.sessionRecovery.todoContinuation.enabled",
            true,
        );
        let max_verify_retries = settings
            .raw_u64(
                "completionVerification.maxVerificationRetries",
                settings.raw_u64("verification.maxVerificationRetries", 2),
            )
            .min(10) as u32;
        let mut auto_continues = 0u32;
        let mut incomplete_attempts = 0u32;
        let mut escalated_max_tokens: Option<u32> = None;
        let adaptive_cap = settings.raw_bool("runtime.adaptiveMaxTokensCap", false);
        let mut empty_attempts = 0u32;
        let mut todo_attempts = 0u32;
        let mut promise_attempts = 0u32;
        let mut verify_retries = 0u32;
        let mut overload_streak = 0u32;
        // 앞 지시가 실패로 끝났어도 그 재시도 방식(새 연결·스트리밍 없음)은 넘기지 않는다(plan/45 F-07).
        provider.prepare_retry("");
        let mut invalid_args_recoveries = 0u32;
        let mut no_progress_attempts = 0usize;
        let mut last_auto_text = String::new();
        let mut overflow_retries = 0u32;
        // plan2 P2-5: 입력은 들어가고 출력 상한만 넘칠 때의 상한(실행당 1회, 압축하면 푼다).
        let mut overflow_output_cap: Option<u32> = None;
        let mut overflow_output_capped = false;
        // 창이 넘친 가벼운·대체 모델 — 이 지시에는 다시 고르지 않는다.
        let mut overflowed_models: std::collections::HashSet<String> = Default::default();
        // plan2 P2-11: 지시에 적은 출력 토큰 예산 — 다 쓰기 전에 끝내면 이어서 시킨다.
        let token_budget = crate::p11_runtime::parse_prompt_token_budget(&prompt);
        let budget_output_start = usage_output;
        let (mut budget_checks, mut budget_last_used, mut budget_last_delta) = (0u32, 0u64, 0u64);
        let mut had_tool_calls_in_prompt = false;
        let mut latest_todos: Vec<Value> = Vec::new();
        verified_in_loop = false;
        let mut pre_drained: Option<ControlDrain> = None;
        // plan/03 §3.2: 동일 프롬프트 내 다중 `'turn_loop` 반복에서 매 턴 50+개 도구 스키마를
        // 재조립하고 토큰 수를 재계산하지 않도록 키 기반 캐시를 유지한다.
        let mut cached_tools_entry: Option<(ToolsSchemaKey, Vec<Value>, u64)> = None;
        // 떠 있는 스킬 MCP 서버의 도구 — 실행 중에 시작·정지되므로 매 요청 다시 본다.
        let mut skill_defs: Vec<Value> = Vec::new();
        'turn_loop: loop {
            iterations += 1;
            if iterations > settings.max_iterations {
                final_text = turn_text.clone();
                // 한도에 닿아도 그냥 끊지 않는다 — 도구 없이 한 번만 더 불러 "한 일 / 남은 일 / 다음 할 일"을
                // 정리하게 한다. 다음 "계속" 이 이 요약에서 이어 가므로 처음부터 다시 훑지 않는다.
                if !*cancel_rx.borrow() && settings.raw_bool("runtime.wrapUpAtIterationLimit", true) {
                    if let Some((summary_text, out_tokens)) = iteration_limit_wrap_up(
                        &provider,
                        &mut history,
                        &cancel_rx,
                        &cancel_tx,
                        &control_file,
                        &mut renderer,
                        &session_file,
                        settings.max_iterations,
                        request_budget(args.timeout.as_deref()),
                    )
                    .await
                    {
                        usage_output = usage_output.saturating_add(out_tokens);
                        final_text = summary_text;
                    }
                }
                stop_reason = if *cancel_rx.borrow() { "aborted" } else { "max-iterations" }.to_string();
                break 'outer;
            }
            // 한도가 가까우면 사용자에게 미리 알린다(한 번만) — 갑자기 멈춘 것처럼 보이지 않게.
            if !limit_warned
                && settings.max_iterations >= 30
                && iterations + ITERATION_WARN_REMAINING >= settings.max_iterations
            {
                limit_warned = true;
                renderer.event(&json!({
                    "type": "userMessage",
                    "event": {
                        "message": crate::i18n::tr(
                            &format!(
                                "반복 한도({})에 가까워졌습니다(남은 모델 응답 약 {}회). 한도에 닿으면 지금까지의 진행 상황을 정리하고 멈춥니다.",
                                settings.max_iterations,
                                settings.max_iterations.saturating_sub(iterations) + 1
                            ),
                            &format!(
                                "Approaching the iteration limit ({}; about {} model replies left). At the limit the run summarizes its progress and pauses.",
                                settings.max_iterations,
                                settings.max_iterations.saturating_sub(iterations) + 1
                            ),
                        ),
                        "level": "warning",
                    },
                }));
            }
            if let Some((start, cap)) = plan_iteration_cap {
                if iterations.saturating_sub(start) > cap {
                    stop_reason = "max-iterations".to_string();
                    final_text = turn_text.clone();
                    renderer.event(&json!({
                        "type": "userMessage",
                        "event": {
                            "message": crate::i18n::tr(
                                &format!("계획 실행이 턴 상한({cap}회 = 단계당 상한 × 단계 수)에 도달해 멈췄습니다."),
                                &format!("The plan stopped at its turn cap ({cap} = per-phase cap × phases)."),
                            ),
                            "level": "warning",
                        },
                    }));
                    break 'outer;
                }
            }
            if iterations > 1 && iteration_delay_ms > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(iteration_delay_ms)).await;
            }

            let explicit_ctx_opt = settings
                .raw
                .get("contextWindow")
                .and_then(|c| c.get("maxTokens"))
                .and_then(|v| v.as_u64())
                .filter(|&n| n >= 2_048)
                .map(|n| n.clamp(2_048, 2_000_000) as u32);
            // 압축·요약·창 확인은 주 모델로 한다 — 직전 턴에 라우터가 바꾼 모델(창 확인은 설정의 가벼운 모델일 수 있다)은
            // 아래에서 다시 고른다. 주 모델이 과부하였던 지시만 대체 모델에 머문다.
            let left_main = fallback_from.as_ref() == Some(&window_key.effective_model);
            if smart_router_on && !left_main {
                provider.set_model(&window_key.effective_model);
            }
            // 배운 창은 이번에 부를 모델의 것이다 — 대체 모델의 창이 더 작으면 보내기 전에 줄인다.
            let turn_window_key = build_window_key_for(&settings, provider.model());
            // 서버의 실제 구동 컨텍스트 창(`n_ctx` 등)을 첫 턴에 1회 탐색한다(명시 설정이 없을 때, 테스트 mock 연결 보호).
            if !server_window_probed
                && explicit_ctx_opt.is_none()
                && !settings.base_url.starts_with("stub://")
                && (!cfg!(test) || settings.raw_bool("contextWindow.probeServer", false))
            {
                server_window_probed = true;
                server_window = provider.probe_context_window().await;
                compactor = build_compactor(&settings, gate_threshold, server_window);
            }
            let configured_window = match (explicit_ctx_opt, server_window) {
                (Some(c), Some(s)) => c.min(s),
                (Some(c), None) => c,
                (None, Some(s)) => s,
                (None, None) => crate::compact::DEFAULT_WINDOW_TOKENS,
            };
            let effective_window = window_registry
                .lookup(&turn_window_key, now_ms())
                .map(|w| w.min(configured_window))
                .unwrap_or(configured_window);
            // 이전 실행에서 학습한 창이 선언한 창보다 작으면 조용히 따르지 않고 알린다 — 도구가 줄고 압축이
            // 잦아지는 까닭이 보여야 한다(35차 BUG-037).
            if !learned_window_notice_shown && effective_window < configured_window && explicit_ctx_opt.is_some() {
                learned_window_notice_shown = true;
                renderer.event(&json!({
                    "type": "userMessage",
                    "event": {
                        "message": format!(
                            "이전 실행에서 학습한 컨텍스트 창({effective_window} 토큰)이 설정한 값({configured_window})보다 작아 학습한 값을 씁니다. 되돌리려면 사용자 폴더(작업공간별 저장소)의 context-windows.json 을 지우세요."
                        ),
                        "level": "warning",
                    },
                }));
            }

            // 모드별 도구 노출 (L-13) — 8K 이하 소형 창에서는 경량 코어 도구 + 시스템 프롬프트 상한을 적용(BUG-001).
            let visibility = match settings.permission_mode {
                crate::config::PermissionMode::ReadOnly => tools::VisibilityMode::ReadOnly,
                _ => tools::VisibilityMode::Full,
            };
            let vis_tag: u8 = match visibility {
                tools::VisibilityMode::ReadOnly => 1,
                tools::VisibilityMode::Full => 2,
            };
            // 서버가 `tools/list_changed` 를 보냈으면 블로킹 호출을 워커 풀로 분리해 도구를 갱신한다(P1-16).
            let changed_mcp: Vec<(String, std::sync::Arc<crate::mcp::McpClient>)> = mcp
                .lifecycles
                .iter()
                .filter_map(|(name, lc)| {
                    let c = lc.client_handle()?;
                    c.take_tools_changed().then(|| (name.clone(), c))
                })
                .collect();
            if !changed_mcp.is_empty() {
                let pending: Vec<_> = changed_mcp.iter().map(|(_, c)| c.clone()).collect();
                // 조종 파일을 읽는 감시가 있어야 아래 중지 갈래가 실제로 탄다.
                let _watch = AbortWatch::spawn(&control_file, &cancel_tx);
                let job = tokio::task::spawn_blocking(move || {
                    changed_mcp
                        .into_iter()
                        .map(|(name, client)| {
                            let res = client.list_changed_tools();
                            (name, res)
                        })
                        .collect::<Vec<_>>()
                });
                let mut rx = cancel_rx.clone();
                let relisted = tokio::select! {
                    joined = job => joined.unwrap_or_default(),
                    _ = async {
                        if rx.wait_for(|v| *v).await.is_err() {
                            std::future::pending::<()>().await;
                        }
                    } => {
                        // 지운 표시를 되돌린다 — 안 그러면 서버가 다시 알릴 때까지 옛 목록을 쓴다.
                        pending.iter().for_each(|c| c.mark_tools_changed());
                        Vec::new()
                    }
                };
                for (server, res) in relisted {
                    let Ok(tools) = res else { continue };
                    if let Some(lc) = mcp.lifecycles.get_mut(&server) {
                        if lc.tools != tools {
                            lc.tools = tools.clone();
                            remove_mcp_server_tools(&mut executor, &mut mcp_defs, &mut mcp_routes, &server);
                            add_mcp_server_tools(&mut executor, &mut mcp_defs, &mut mcp_routes, &server, &tools);
                            cached_tools_entry = None;
                        }
                    }
                }
            }
            let (now_defs, now_routes) = {
                let _watch = AbortWatch::spawn(&control_file, &cancel_tx);
                skill_mcp_bridge_async(&mut executor, &cwd, &settings, &mcp_defs, &cancel_rx).await
            };
            if now_defs != skill_defs {
                // compact 모드에서 이미 해금된 스킬 MCP 서버가 tools/list_changed 로 새 도구를 광고하면 함께 해금한다(P2-6).
                if !unlocked_tools.is_empty() {
                    let unlocked_skills: std::collections::HashSet<String> = unlocked_tools
                        .iter()
                        .filter_map(|tool_name| now_routes.get(tool_name).map(|(sk, _)| sk.clone()))
                        .collect();
                    if !unlocked_skills.is_empty() {
                        for (tool_name, (sk, _)) in &now_routes {
                            if unlocked_skills.contains(sk) {
                                unlocked_tools.insert(tool_name.clone());
                            }
                        }
                    }
                }
                skill_defs = now_defs;
                cached_tools_entry = None;
            }
            let skill_routes = now_routes;
            // plan_skydive P1: 데스크톱 도구는 메인 에이전트에만, 조건이 맞을 때만 노출한다.
            // 소형 창 경량 목록(`visible_definitions_compact`)에는 넣지 않는다 — `availability` 가 이미 비운다.
            let desktop_defs = crate::desktop::definitions(
                &settings,
                effective_window,
                visibility,
                args.terminal,
                args.interactive_control && matches!(args.output_format.as_str(), "json" | "webview"),
            );
            let plugin_defs = executor.plugin_definitions(visibility);
            freeze_tool_schemas(&mut frozen_mcp_schemas, &mut mcp_defs);
            let schema_cache_key = tools_schema_key(
                vis_tag,
                effective_window,
                names_digest(mcp_defs.iter().chain(plugin_defs.iter()).map(|d| d.to_string())),
                auto_routing_tool_def.is_some(),
                names_digest(unlocked_tools.iter().cloned()),
                desktop_defs.len(),
            );
            let cached = cached_tools_entry.as_ref().filter(|(k, _, _)| *k == schema_cache_key).map(|(_, defs, toks)| (defs.clone(), *toks));
            let (tools_schema, tools_tokens) = cached.unwrap_or_else(|| {
                let mut defs = tools::visible_definitions_for_workspace(visibility, &settings.raw, &cwd);
                defs.extend(desktop_defs.iter().cloned());
                defs.extend(mcp_defs.iter().cloned());
                defs.extend(plugin_defs.iter().cloned());
                defs.extend(skill_defs.iter().cloned());
                if let Some(ref sub_tool) = auto_routing_tool_def {
                    defs.push(sub_tool.clone());
                }
                let external: std::collections::HashSet<&str> =
                    mcp_defs.iter().chain(plugin_defs.iter()).filter_map(|d| d["function"]["name"].as_str()).collect();
                let (defs, toks) = fit_tool_schemas(defs, &external, |name| unlocked_tools.contains(name), &settings, effective_window, visibility);
                cached_tools_entry = Some((schema_cache_key, defs.clone(), toks));
                (defs, toks)
            });
            if fit_system_message(&mut history, announced_system.as_deref(), &compactor, effective_window) {
                token_anchor = None;
            }
            let preflight_opts = crate::compact::PreflightOptions {
                tools_tokens,
                calibration_ratio: token_calibration.ratio,
                window_configured: explicit_ctx_opt.is_some() || server_window.is_some(),
                window_from_server: explicit_ctx_opt.is_none() && server_window.is_some(),
                compaction_enabled: settings.raw_bool(
                    "compaction.enabled",
                    settings.raw_bool("contextWindow.autoCompact", true),
                ),
                trigger_ratio: settings
                    .raw
                    .pointer("/compaction/triggerRatio")
                    .and_then(|v| v.as_f64())
                    .or_else(|| settings.raw.pointer("/contextWindow/warnThresholdRatio").and_then(|v| v.as_f64()))
                    .or_else(|| settings.raw.pointer("/contextWindow/warningRatio").and_then(|v| v.as_f64()))
                    .unwrap_or(0.78),
                target_ratio: settings
                    .raw
                    .pointer("/compaction/targetRatio")
                    .and_then(|v| v.as_f64())
                    .or_else(|| settings.raw.pointer("/contextWindow/targetRatio").and_then(|v| v.as_f64()))
                    .unwrap_or(0.55),
                summary_circuit_open: compact_breaker.is_open(),
            };
            // plan2 P2-3: 오래 쉬었다 이어 가면 서버 캐시는 이미 없다 — 옛 도구 결과를 비워 다시 보내는
            // 양을 줄인다(원본은 보관해 `context_restore` 로 되살린다).
            let now_secs = crate::session::epoch_secs();
            if settings.raw_bool("compaction.timeBased.enabled", true)
                && crate::compact::evaluate_time_based_trigger(
                    last_assistant_at,
                    now_secs,
                    settings.raw_u64("compaction.timeBased.gapMinutes", 60),
                )
            {
                last_assistant_at = now_secs;
                if history.len().saturating_sub(leading_system_count(&history)) > saved_cursor {
                    let _ = save_history_delta(&session_file, &run_id, &history, &mut saved_cursor, Some(&cwd)).await;
                }
                let repo = crate::gate::ArtifactRepository::open(&cwd);
                let keep = settings.raw_u64("compaction.timeBased.keepRecent", 5).min(100) as usize;
                let (changed, evicted) = crate::compact::time_based_microcompact(&mut history, keep, &mut |tool, text| {
                    let id = format!("art-{tool}-{}", uuid::Uuid::new_v4().simple());
                    repo.put(&id, text).ok().map(|_| id)
                });
                if changed {
                    for path in &evicted {
                        executor.mark_file_evicted(path);
                    }
                    token_anchor = None;
                    cache_break.notify_compaction();
                    journal.record(crate::journal::RULE, "time-based microcompaction: old tool results cleared", iterations);
                    let _ = compact_session_history(&session_file, &run_id, &history, &mut saved_cursor, Some(&cwd)).await;
                }
            }
            // plan/03 §3.4: 직전 프로바이더 실측 앵커가 유효하면 새로 추가된 tail 만 O(1) 합산한다.
            let est_now = if let Some((anchor_len, anchor_tok)) = token_anchor {
                if history.len() >= anchor_len {
                    let tail_tok = ((compactor.total_tokens(&history[anchor_len..]) as f64)
                        * token_calibration.ratio)
                        .ceil() as u64;
                    anchor_tok.saturating_add(tail_tok)
                } else {
                    ((compactor.total_tokens(&history) as f64) * token_calibration.ratio).ceil() as u64
                        + tools_tokens
                }
            } else {
                ((compactor.total_tokens(&history) as f64) * token_calibration.ratio).ceil() as u64
                    + tools_tokens
            };
            // 압축으로 in-memory `history` 길이가 줄기 전에 새 메시지를 세션에 먼저 커밋해 `saved_cursor` 불일치 유실을 막는다.
            // 압축이 옛 메시지를 보관하려면 압축 전에 전부 디스크에 있어야 한다 — 기준을 넉넉히 잡는다.
            if (compactor.over_budget(&history)
                || est_now.saturating_mul(2) >= compactor.config.budget_tokens
                || est_now.saturating_mul(2) >= effective_window as u64)
                && history.len().saturating_sub(leading_system_count(&history)) > saved_cursor
            {
                let _ = save_history_delta(&session_file, &run_id, &history, &mut saved_cursor, Some(&cwd)).await;
            }
            // plan/03 §3.5-2: 전체 대화 압축이 일어날 경우 복원할 최근 작업 파일 5개를 압축 전 스냅샷에서 추출.
            let recent_files_before_compact = crate::compact::collect_recent_touched_files(&history, 5);
            let carry_before_compact = crate::compact::collect_carry_state(&history);
            // plan/03 §3.5-2: Stage 2 는 LLM 요약을 먼저 시도한다(`compaction.llmSummary`, 기본 켜짐).
            let mut llm_summarizer = settings.raw_bool("compaction.llmSummary", true).then(|| {
                let cal = token_calibration.ratio.clamp(0.5, 6.0);
                let target_words = ((compactor.summary_max_tokens as usize) / 2).clamp(150, 1_500);
                // plan2 P2-13: 곧 압축할 만하고 지시를 덧붙일 자리가 있으면 지금 대화를 그대로 떠 둔다.
                // 압축은 문자 예산과 서버 창 중 먼저 닿는 쪽에서 일어난다 — 절반을 넘으면 떠 둔다.
                let near_budget = compactor.over_budget(&history)
                    || est_now.saturating_mul(2) >= compactor.config.budget_tokens.min(effective_window as u64);
                let fork = (near_budget
                    && settings.raw_bool("compaction.forkSummary", true)
                    && est_now + (target_words as u64) * 2 + 1_000 < effective_window as u64)
                    .then(|| (history.clone(), tools_schema.clone()));
                ProviderCompactSummarizer {
                    fork,
                    provider: &provider,
                    renderer: &mut renderer,
                    cancel: cancel_rx.clone(),
                    timeout: Duration::from_millis(
                        settings.raw_u64("contextWindow.compaction.timeoutMs", 120_000).clamp(5_000, 600_000),
                    ),
                    max_input_chars: ((effective_window as f64) * 0.45 * 4.0 / cal) as usize,
                    target_words,
                }
            });
            let pre = crate::compact::preflight_gate_async(
                &compactor,
                &mut history,
                &mut window_registry,
                &turn_window_key,
                now_ms(),
                configured_window,
                base_max_tokens,
                &preflight_opts,
                llm_summarizer.as_mut().map(|s| s as &mut dyn crate::compact::CompactSummarizer),
            )
            .await;
            drop(llm_summarizer);
            if pre.summary_attempted {
                if pre.summary_succeeded {
                    compact_breaker.record_success();
                } else {
                    let was_open = compact_breaker.is_open();
                    compact_breaker.record_failure();
                    if !was_open && compact_breaker.is_open() {
                        renderer.event(&json!({
                            "type": "userMessage",
                            "event": {
                                "message": format!(
                                    "컨텍스트 요약 모델 호출이 {}회 연속 실패해 자동 압축을 추출 방식으로 전환합니다. `/compact` 가 성공하면 다시 모델 요약을 시도합니다.",
                                    compact_breaker.consecutive_failures
                                ),
                                "level": "warning",
                            },
                        }));
                    }
                }
            }
            // plan2 P2-17: 남겨 둔 구간에 전체 내용이 그대로 있는 파일은 다시 싣지 않는다.
            let mut recent_files_before_compact = recent_files_before_compact;
            if pre.full_compacted {
                let kept = crate::compact::intact_full_read_paths(&history);
                recent_files_before_compact.retain(|p| !kept.contains(&p.replace('\\', "/").to_lowercase()));
            }
            if pre.full_compacted {
                let (per_file_budget, mut total_budget) =
                    crate::compact::post_compact_restore_budget(pre.window, pre.max_output, pre.total_tokens);
                // 상태(할 일·맡긴 작업·스킬)는 복원 예산의 절반까지만 쓴다.
                let workers = crate::background::WorkerTaskStore::load(&cwd);
                let worker_line = |id: &str| workers.get(id).map(|t| format!("- {} [{}] {}", t.id, t.status, t.title));
                if let Some(state_txt) = crate::compact::carry_state_text(
                    &carry_before_compact,
                    &history,
                    &latest_todos,
                    worker_line,
                    (total_budget * 2).min(25_000) as usize,
                ) {
                    total_budget = total_budget.saturating_sub(crate::compact::estimate_tokens(&state_txt));
                    let _ = crate::compact::inject_post_compact_files_into_history(&mut history, &state_txt);
                }
                if let Some(restore_txt) = crate::compact::build_post_compact_file_restore_text(
                    &cwd,
                    &recent_files_before_compact,
                    per_file_budget,
                    total_budget,
                ) {
                    let _ = crate::compact::inject_post_compact_files_into_history(&mut history, &restore_txt);
                }
            }
            if pre.compacted {
                token_anchor = None;
                cache_break.notify_compaction();
                // plan2 P2-15: 캐시가 어차피 새로 시작하고 변경 알림이 요약에 묻힐 수 있다 — 시스템 지시를 최신으로.
                refresh_system_message(&mut history, announced_system.as_deref());
            }
            // plan/02 §B.3(2026-12-06): 압축이 지운 `read_file` 결과는 캐시에서도 퇴거해야
            // 한다 — 안 하면 모델이 다시 읽으려 할 때 디스크 대신 캐시가 거짓으로 "안 바뀜"을
            // 돌려줘 내용을 잘못 숨기게 된다.
            for path in &pre.evicted_read_paths {
                executor.mark_file_evicted(path);
            }
            last_window = pre.window;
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
                let _ = compact_session_history(
                    &session_file,
                    &run_id,
                    &history,
                    &mut saved_cursor,
                    Some(&cwd),
                )
                .await;
                journal.record_compacted_out(iterations);
                renderer.event(&json!({
                    "type": "userMessage",
                    "event": {
                        "message": crate::i18n::tr(&format!("컨텍스트 메모리 자동 압축 완료: {}", pre.note), &format!("Context compacted automatically: {}", pre.note)),
                        "level": "info",
                    },
                }));
                // 화면에는 전문이 보이므로, 모델이 일부만 받았다는 것을 따로 알린다 (`BUG-009`).
                if !prompt_cut_reported {
                    if let Some((total, sent)) = crate::compact::prompt_cut(&history, &effective_prompt) {
                        prompt_cut_reported = true;
                        renderer.event(&json!({
                            "type": "userMessage",
                            "event": {
                                "message": format!(
                                    "이번에 보낸 입력은 컨텍스트 창(약 {} 토큰)에 맞지 않아, {total}자 중 {sent}자(앞과 끝)만 모델에 보냈습니다. 큰 자료는 파일로 저장해 나눠 읽게 하세요.",
                                    pre.window
                                ),
                                "level": "warning",
                            },
                        }));
                    }
                }
            }
            usage_estimate = pre.total_tokens as u64;
            let cw_status = if pre.verdict == "block" {
                "blocked"
            } else if pre.compacted {
                "compacted"
            } else {
                "ok"
            };
            renderer.event(&json!({
                "type": "contextWindow",
                "maxTokens": pre.window,
                "estimatedTokens": pre.total_tokens,
                "windowTokens": pre.window,
                "usedTokens": pre.total_tokens,
                "windowSource": pre.window_source,
                "windowState": "known",
                "verdict": pre.verdict,
                "status": cw_status,
                "compacted": pre.compacted,
                "detail": pre.note,
            }));
            if pre.verdict == "block" {
                renderer.event(&json!({
                    "type": "userMessage",
                    "event": {
                        "message": format!(
                            "컨텍스트 창 초과 — 압축으로도 답할 자리가 없습니다 (창 {} / 요청 {} 토큰). 새 대화을 시작하세요.",
                            pre.window, pre.total_tokens
                        ),
                        "level": "error",
                    },
                }));
                // DL-10(코드감사 2026-12-01): 바로 위 `preflight_gate_with_options` 호출보다
                // *먼저*(L1203-1210) 이번 턴의 user 메시지를 압축 전 상태로 세션에 선제
                // 커밋해 뒀다 — 차단으로 끝나면 그 메시지는 영원히 응답을 못 받은 채
                // 세션에 남아, 다음에 짧은 질문을 보내도 같은 거대 메시지가 계속 끼어
                // 세션이 영구 차단되거나 user→user 연속 역할로 HTTP 400/500 이 반복됐다.
                // 메모리와 디스크 양쪽에서 지운다(그 메시지는 언제나 `history`의 마지막
                // 항목이다 — 이 턴 시작 시 `effective_prompt`를 push한 뒤로 그 사이에
                // user 메시지를 더 넣는 코드가 없다).
                if history.last().map(|m| m["role"] == "user").unwrap_or(false) {
                    history.pop();
                    let _ = replace_session_history(&session_file, &run_id, &history, &mut saved_cursor, Some(&cwd)).await;
                    // 차단 직전 압축이 보관분에 옮겼을 수 있다 — 거기서도 뺀다.
                    drop_archived_prompt_locked(&session_file, &effective_prompt).await;
                }
                stop_reason = "context-blocked".to_string();
                break 'outer;
            }
            // 판정이 준 출력 상한을 요청에 반영하되, 이전 턴에서 일시 축소된 상한이
            // 영구 고착되지 않도록 기본 설정(`base_max_tokens`)에서 매 턴 복원한다.
            let mut turn_max_tokens = pre.max_output.unwrap_or(base_max_tokens).max(128);
            // 잘린 답을 잇는 동안은 올린 상한을 쓴다 — 창에 맞춰 이미 줄인 경우는 그대로.
            match escalated_max_tokens {
                Some(escalated) if turn_max_tokens >= base_max_tokens => turn_max_tokens = escalated,
                Some(_) => {}
                // plan2 P2-33: 처음에는 8K 만 예약하고, 잘리면 설정값까지 올린다(`runtime.adaptiveMaxTokensCap`).
                None if adaptive_cap => turn_max_tokens = turn_max_tokens.min(ADAPTIVE_FIRST_MAX_TOKENS),
                None => {}
            }
            if let Some(cap) = overflow_output_cap {
                turn_max_tokens = turn_max_tokens.min(cap);
                // 기본값 8192 는 요청에 싣지 않는다(서버 기본값이 더 크면 또 넘친다).
                if turn_max_tokens == 8_192 {
                    turn_max_tokens -= 1;
                }
            }
            provider.set_max_tokens(turn_max_tokens);
            renderer.set_window(pre.window);
            let raw_req_est = compactor.total_tokens(&history).saturating_add(tools_tokens);

            // 원본 `SmartRoutingProvider.select()` — 커밋된 선택이 이번 턴의 모델이다.
            // U-4: 모든 턴이 도구 스키마를 달고 가므로 `tool_count == 0` 조건이 영원히 거짓이라
            // `lightModel` 이 선택되지 않았다. 사용자 프롬프트 뒤에 도구 결과가 아직 없는 첫 호출은
            // 도구 없는 단순 질의로 라우팅한다(짧은 프롬프트만 가벼운 모델로 간다 — 임계값은 라우터가 판정).
            // 답이 한 번 나온 뒤 · `/goal` 반복 · 인자 복구 안내는 사용자 지시가 아니다.
            // 주 모델의 과부하로 대체 모델에 넘어간 지시는 다시 고르지 않는다 — 고르면 과부하인 모델로 되돌아간다.
            let routed = (smart_router_on && !left_main)
                .then(|| {
                    let fresh = !model_answered && !is_goal_cont && invalid_args_recoveries == 0;
                    let tools_for_route = if fresh { json!([]) } else { json!(tools_schema) };
                    smart_router.select(&json!({ "messages": history, "tools": tools_for_route }))
                })
                .flatten();
            if let Some(d) = &routed {
                if !d.model.trim().is_empty() && d.model != "small" && d.model != "large" {
                    let main = window_key.effective_model.as_str();
                    // 창이 넘친 적이 있거나 배운 창에 요청이 안 들어가는 모델은 주 모델로 바꾼다.
                    let fits = !overflowed_models.contains(&d.model)
                        && window_registry
                            .lookup(&build_window_key_for(&settings, &d.model), now_ms())
                            .map_or(true, |w| raw_req_est < w as u64);
                    let chosen = if d.model == main || fits { d.model.as_str() } else { main };
                    // 과부하였던 가벼운 모델을 또 고르면 위에서 정한 주 모델로 보낸다.
                    if fallback_from.as_deref() != Some(chosen) {
                        provider.set_model(chosen);
                    }
                }
                trace.step("smart-router", &d.reason, iterations);
            }
            cache_break.record(&history, &tools_schema, provider.model());
            // provider.chat() — transient 에러는 재시도(RecoveryLedger).
            let mut attempt = 0u32;
            note_progress(&session_file, &history, saved_cursor);
            // `--timeout` 은 한 번의 모델 요청 전체(재시도 · 대기 포함)의 한도다.
            let request_deadline = request_budget(args.timeout.as_deref()).map(|budget| tokio::time::Instant::now() + budget);
            // QA21-CLI-001: provider 쪽 "응답 대기 중" 알림이 `--timeout`을 모른 채 내부 기본값
            // (firstTokenTimeoutMs, 보통 300초)만 보여줬다 — 표시 숫자만 바로잡는다(대기 동작은 그대로).
            provider.set_external_deadline(request_deadline);
            // RC-13(실행 QA 4차 2026-12-03): 직전 시도가 응답 헤더를 한 바이트도 받지 못했으면 다음
            // 시도의 헤더 대기를 줄인다 (`provider::header_wait_limit_ms`). 매 턴 첫 시도는 전체 대기.
            let mut retry_after_silence = false;
            // plan/01 §3.4 (M-6): 응답 스트림 도중 인자가 확정된 로컬 읽기 전용 도구를 미리 실행한다.
            // 시도가 실패·시간 초과·중단되면 그 시도에서 시작한 작업은 `StreamPrefetch` 와 함께 버려진다.
            let stream_prefetch_on = settings.raw_bool("runtime.streamingToolPrefetch", true);
            let stream_prefetch_concurrency =
                settings.raw_u64("runtime.maxToolConcurrency", 8).clamp(1, 32) as usize;
            let ((mut turn, turn_ttft, turn_elapsed), mut stream_prefetched) = loop {
                attempt += 1;
                provider.set_retry_after_silence(retry_after_silence);
                let call = async {
                    let mut pf = stream_prefetch_on.then(|| {
                        StreamPrefetch::new(
                            &executor,
                            &hooks,
                            &settings,
                            args,
                            &cwd,
                            &cancel_rx,
                            &tool_call_counts,
                            stream_prefetch_concurrency,
                        )
                    });
                    let res = stream_turn(
                        &provider,
                        &history,
                        &tools_schema,
                        &cancel_rx,
                        Some(&cancel_tx),
                        Some(&control_file),
                        &mut renderer,
                        PartialAnswer::new(&session_file),
                        pf.as_mut(),
                        WaitBeat::from_settings(
                            &settings,
                            "model-wait",
                            "모델 응답을 기다리는 중",
                            "Waiting for the model",
                        )
                        .map(|beat| beat.reading_prompt(pre.total_tokens as u64, pre.compacted)),
                        overlap_source(&turn_text, segment_break),
                    )
                    .await;
                    res.map(|t| (t, pf.map(StreamPrefetch::finish).unwrap_or_default()))
                };
                let outcome = match request_deadline {
                    Some(deadline) => tokio::time::timeout_at(deadline, call).await.unwrap_or_else(|_| {
                        Err(anyhow::anyhow!("model request exceeded --timeout {}s", args.timeout.as_deref().unwrap_or("")))
                    }),
                    None => call.await,
                };
                match outcome {
                    Ok((t, prefetched)) => {
                        provider.set_retry_after_silence(false);
                        provider.prepare_retry("");
                        overload_streak = 0;
                        break (t, prefetched);
                    }
                    Err(e) => {
                        provider.set_retry_after_silence(false);
                        if *cancel_rx.borrow() {
                            stop_reason = "aborted".to_string();
                            final_text = turn_text.clone();
                            let partial = if turn_text.trim().is_empty() {
                                "[중단됨]".to_string()
                            } else {
                                format!("{turn_text}\n\n[중단됨]")
                            };
                            history.push(json!({ "role": "assistant", "content": partial }));
                            break 'outer;
                        }
                        let msg = e.to_string();
                        retry_after_silence = msg.contains(crate::provider::NO_RESPONSE_HEADERS);
                        if msg.contains("invalid tool call arguments JSON") && invalid_args_recoveries < 2 {
                            invalid_args_recoveries += 1;
                            auto_continues += 1;
                            if history.last().map(|m| m["role"] == "user").unwrap_or(false) {
                                history.push(json!({ "role": "assistant", "content": "" }));
                            }
                            history.push(json!({
                                "role": "user",
                                "content": format!(
                                    "[Tool Arguments Recovery] attempt {invalid_args_recoveries}/2: Previous tool call had malformed JSON arguments ({msg}). Emit strictly valid JSON tool arguments and retry."
                                ),
                            }));
                            renderer.discard_attempt();
                            renderer.event(&json!({
                                "type": "status",
                                "message": crate::i18n::tr(&format!("도구 인자 JSON 오류 복구 재시도 ({invalid_args_recoveries}/2)"), &format!("Retrying after malformed tool arguments ({invalid_args_recoveries}/2)")),
                            }));
                            journal.record(
                                crate::journal::RULE,
                                &format!("tool-args recovery {invalid_args_recoveries}/2"),
                                iterations,
                            );
                            continue 'turn_loop;
                        }
                        // 창 크기 학습 (Phase 4-1) — 서버가 넘침 한계를 알려주면 그 창을 기억한다
                        // (원본 `parseContextOverflowLimit` → `ContextWindowRegistry.observe`).
                        let components = crate::p11_runtime::parse_context_overflow_components(&msg);
                        let overflow_limit = components
                            .map(|(_, limit)| limit)
                            .or_else(|| crate::p11_runtime::parse_context_overflow_limit(&msg));
                        let called = provider.model().to_string();
                        if let Some(w) = overflow_limit {
                            if window_registry.observe(&build_window_key_for(&settings, &called), w, now_ms()) {
                                window_registry.save(&cwd);
                                journal.record(
                                    crate::journal::RULE,
                                    &format!("context window learned: {w}"),
                                    iterations,
                                );
                            }
                        }
                        // 다른 모델의 넘침은 저장 대화를 줄이지 않고 주 모델로 다시 보낸다(CTX-02). 주 모델이 과부하라 넘어온
                        // 대체 모델은 빼고 — 돌아가면 그 과부하로 실패한다. 아래의 압축·출력 상한으로 간다.
                        if called != window_key.effective_model
                            && fallback_from.as_ref() != Some(&window_key.effective_model)
                            && (overflow_limit.is_some() || crate::p11_runtime::is_context_overflow_error(&msg))
                            && overflowed_models.insert(called.clone())
                        {
                            provider.set_model(&window_key.effective_model);
                            renderer.discard_attempt();
                            renderer.event(&json!({
                                "type": "status",
                                "message": crate::i18n::tr(&format!("'{called}' 의 컨텍스트 창을 넘어 '{}' 로 다시 보냅니다.", window_key.effective_model), &format!("The request exceeds the context window of '{called}' — retrying with '{}'.", window_key.effective_model)),
                            }));
                            journal.record(crate::journal::RULE, &format!("overflow model={called}"), iterations);
                            continue 'turn_loop;
                        }
                        let room = components.and_then(|(input, limit)| crate::p11_runtime::output_room(input, limit));
                        if let Some(room) = room.filter(|_| !overflow_output_capped) {
                            overflow_output_capped = true;
                            overflow_output_cap = Some(room);
                            renderer.discard_attempt();
                            renderer.event(&json!({
                                "type": "status",
                                "message": crate::i18n::tr(&format!("출력 상한이 창을 넘어 {room} 토큰으로 줄여 다시 보냅니다."), &format!("The output limit overflowed the window — retrying with {room} tokens.")),
                            }));
                            journal.record(crate::journal::RULE, &format!("overflow max_tokens={room}"), iterations);
                            continue 'turn_loop;
                        }
                        if overflow_retries < 2 && crate::p11_runtime::is_context_overflow_error(&msg) {
                            overflow_retries += 1;
                            let target_w = overflow_limit
                                .or(server_window)
                                .unwrap_or_else(|| (last_window.saturating_mul(7) / 10).max(2_048));
                            let tight_compactor = ContextCompactor::new(crate::compact::CompactConfig {
                                budget_tokens: ((target_w as u64) * 55 / 100).max(1_024),
                                max_tool_result_chars: compactor.config.max_tool_result_chars.min(2_000),
                            });
                            if history.len().saturating_sub(leading_system_count(&history)) > saved_cursor {
                                let _ = save_history_delta(&session_file, &run_id, &history, &mut saved_cursor, Some(&cwd)).await;
                            }
                            let (did_shrink, before_t, after_t, _) =
                                crate::compact::manual_compact_with_budget(
                                    &tight_compactor,
                                    &mut history,
                                    tools_tokens,
                                    token_calibration.ratio,
                                );
                            if did_shrink || overflow_limit.is_some() {
                                if did_shrink {
                                    overflow_output_cap = None;
                                    compact_breaker.record_success();
                                    token_anchor = None;
                                    cache_break.notify_compaction();
                                    executor.mark_all_files_evicted();
                                }
                                let _ = compact_session_history(
                                    &session_file,
                                    &run_id,
                                    &history,
                                    &mut saved_cursor,
                                    Some(&cwd),
                                )
                                .await;
                                renderer.discard_attempt();
                                renderer.event(&json!({
                                    "type": "status",
                                    "message": crate::i18n::tr(&format!("컨텍스트 한계 초과 감지 → 자동 압축 후 재시도 ({before_t}→{after_t} tok)"), &format!("Context limit exceeded → compacted and retrying ({before_t}→{after_t} tok)")),
                                }));
                                journal.record(
                                    crate::journal::RULE,
                                    &format!("overflow compact+retry {overflow_retries}/2 ({before_t}->{after_t})"),
                                    iterations,
                                );
                                continue 'turn_loop;
                            }
                        }
                        // 스트림은 끝까지 왔는데 도구 인자가 JSON 이 아니다 — 모델의 출력 문제이고, 위의 인자
                        // 복구(힌트를 붙여 2번)를 이미 다 썼다. 같은 요청을 전송 재시도로 또 보내면 화면에
                        // "1/2" 다음 "n/3" 두 카운터가 이어 보였다 (37차 QA BUG-1210-009). 여기서 끝낸다.
                        let kind = if msg.contains("invalid tool call arguments JSON") {
                            crate::recovery::FailureKind::Permanent
                        } else {
                            crate::recovery::FailureKind::from_error(&msg)
                        };
                        recovery.record(&run_id, &msg, kind, attempt);
                        provider.prepare_retry(&msg);
                        // plan2 P2-34: 같은 모델이 과부하로 3번 연속 실패하면 `runtime.fallbackModel` 로 바꾼다. 가벼운 모델에
                        // 이어 주 모델도 과부하면 한 번 더 바꾼다 — 그 뒤로는 대체 모델에 머문다(`left_main`).
                        overload_streak = if is_overload_error(&msg) { overload_streak + 1 } else { 0 };
                        let fallback = settings.raw_str("runtime.fallbackModel").map(|m| m.trim().to_string()).filter(|m| !m.is_empty() && m != provider.model());
                        if let Some(fallback) = fallback.filter(|_| overload_streak >= 3) {
                            overload_streak = 0;
                            fallback_from = Some(provider.model().to_string());
                            renderer.discard_attempt();
                            renderer.event(&json!({
                                "type": "userMessage",
                                "event": { "message": crate::i18n::tr(&format!("모델 '{}' 이 계속 과부하라 '{fallback}' 로 바꿔 이어 갑니다.", provider.model()), &format!("Model '{}' stays overloaded — switching to '{fallback}'.", provider.model())), "level": "warning" },
                            }));
                            journal.record(crate::journal::RULE, &format!("fallback model: {fallback}"), iterations);
                            provider.set_model(&fallback);
                            continue;
                        }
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
                        // QA21-추가조사(2026-12-05, plan/05 §1.5/§3.5): 서버의 `Retry-After`를
                        // 존중하고(`provider.rs`가 꼬리표로 실어 보낸다) ±30% 지터를 더한다 —
                        // 동시 실패한 여러 호출이 같은 타이밍에 몰려 재시도하지 않게 한다.
                        let retry_after = crate::recovery::parse_retry_after_secs(&msg)
                            .or_else(|| crate::recovery::parse_retry_after_ms_tag(&msg).map(|ms| ms.div_ceil(1000)));
                        let delay = retry_policy.jittered_delay_ms_for(attempt, kind, retry_after);
                        let in_time = request_deadline
                            .map_or(true, |deadline| tokio::time::Instant::now() + Duration::from_millis(delay) < deadline);
                        // 연결된 서버가 첫 토큰을 못 낸 요청은 다시 보내도 대화를 처음부터 다시 읽는다 — 한 번만 더 해 본다.
                        let max_attempts = match retry_policy.max_attempts_for(kind) {
                            max if msg.contains(crate::provider::SERVER_CONNECTED) => max.min(2),
                            max => max,
                        };
                        if in_time && attempt < max_attempts && recovery.can_retry(&run_id, &retry_policy) {
                            // 재시도 안내도 UI 언어를 따른다 (39차 QA BUG-005).
                            let retry_secs = delay as f64 / 1000.0;
                            let error_summary = crate::i18n::tr(
                                &format!("{} ({retry_secs:.1}s 후 재시도)", first_token_timeout_text(&msg).unwrap_or_else(|| msg.clone())),
                                &format!("{} (retrying in {retry_secs:.1}s)", first_token_timeout_text(&msg).unwrap_or_else(|| msg.clone())),
                            );
                            renderer.discard_attempt();
                            renderer.event(&json!({
                                "type": "retry",
                                "event": {
                                    "attempt": attempt,
                                    "total": max_attempts,
                                    "errorSummary": error_summary,
                                },
                            }));
                            let _retry_watch = AbortWatch::spawn(&control_file, &cancel_tx);
                            let mut rx = cancel_rx.clone();
                            let cancelled = if *rx.borrow_and_update() {
                                true
                            } else {
                                tokio::select! {
                                    _ = tokio::time::sleep(Duration::from_millis(delay)) => false,
                                    res = rx.wait_for(|v| *v) => res.is_ok(),
                                }
                            };
                            if cancelled {
                                stop_reason = "aborted".to_string();
                                final_text = turn_text.clone();
                                let partial = if turn_text.trim().is_empty() {
                                    "[중단됨]".to_string()
                                } else {
                                    format!("{turn_text}\n\n[중단됨]")
                                };
                                history.push(json!({ "role": "assistant", "content": partial }));
                                break 'outer;
                            }
                            continue;
                        }
                        // 오류 종료 경로 통일 (L-09, P1-8): 데몬/비데몬 모두 공용 마무리(Stop/SessionEnd 훅,
                        // Plan/Goal/Undo/백그라운드 작업/메트릭 정리)로 합류한다.
                        renderer.event(&json!({
                            "type": "error",
                            "event": { "message": friendly_run_error(&e.to_string()), "level": "error" },
                        }));
                        note_unanswered_request(&mut history, &turn_text, &e.to_string());
                        stop_reason = "error".to_string();
                        final_text = turn_text.clone();
                        break 'outer;
                    }
                }
            };
            model_answered = true;
            // 토큰 수 (L-08) — 입력은 **마지막 요청**의 크기(= 지금 창을 얼마나 썼나),
            // 출력은 이 실행의 합. 서버가 수를 주지 않으면 0 으로 남는다.
            if turn.input_tokens > 0 {
                usage_input = turn.input_tokens;
                usage_cached_input_tokens = turn.cached_input_tokens;
                usage_cache_creation_tokens = turn.cache_creation_input_tokens;
                session_cache_stats.record(turn.input_tokens, turn.cached_input_tokens);
                if let Some(reason) = cache_break.check(turn.cached_input_tokens, std::time::Instant::now()) {
                    // plan2 P2-14: 캐시 적중이 갑자기 줄면 원인을 추적 기록에 남긴다(화면 경고는 디버그 때만).
                    trace.step("cache-break", &reason, iterations);
                    if std::env::var_os("CONNECT_CODE_DEBUG_CACHE").is_some() {
                        renderer.event(&json!({ "type": "userMessage", "event": { "message": format!("prompt cache break: {reason}"), "level": "warning" } }));
                    }
                }
                token_anchor = Some((history.len(), turn.input_tokens.saturating_add(turn.output_tokens)));
                token_calibration.observe(
                    raw_req_est,
                    turn.input_tokens,
                    &window_key.provider_config_digest,
                );
                // plan/05 §3.3: 보정 비율 변화 >= 0.05 일 때만 턴 도중 디스크에 기록(세션 끝엔 즉시 flush).
                let _ = token_calibration.save_if_shifted(&cwd, 0.05);
            }
            usage_output += turn.output_tokens;
            last_assistant_at = crate::session::epoch_secs();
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

            // 텍스트 답 — 완결 여부 판정 후 자동 이어가기(원본 `autoContinueUntilComplete` + 정지 훅).
            // L-03: 조각은 스트리밍 중에 이미 나갔다 — 여기서 전체를 한 번 더 보내면 중복이다.
            if turn.tool_calls.is_empty() {
                if *cancel_rx.borrow() {
                    break_segment(&mut turn_text, &mut segment_break, &turn.text);
                    append_dedup_overlap(&mut turn_text, &turn.text);
                    let partial = if turn_text.trim().is_empty() {
                        "[중단됨]".to_string()
                    } else {
                        format!("{turn_text}\n\n[중단됨]")
                    };
                    history.push(json!({ "role": "assistant", "content": partial }));
                    stop_reason = "aborted".to_string();
                    break;
                }
                let can_continue = auto_continue_enabled
                    && auto_continues < max_auto_continues
                    && iterations < settings.max_iterations;

                // 1) 길이/토큰 상한으로 중간에 잘린 응답 (`finish_reason == "length" | "max_tokens"`).
                if turn.is_truncated() {
                    // plan2 P2-33: 8K 안에서 보이는 글이 하나도 안 나왔으면(사고만) 기록 없이 올려서 다시 보낸다.
                    if adaptive_cap && escalated_max_tokens.is_none() && turn.text.trim().is_empty() && base_max_tokens > ADAPTIVE_FIRST_MAX_TOKENS {
                        escalated_max_tokens = Some(base_max_tokens);
                        journal.record(crate::journal::RULE, "adaptive max_tokens: empty at the first limit, retrying", iterations);
                        continue;
                    }
                    break_segment(&mut turn_text, &mut segment_break, &turn.text);
                    append_dedup_overlap(&mut turn_text, &turn.text);
                    history.push(json!({ "role": "assistant", "content": turn.text }));
                    if can_continue && incomplete_recovery_on && incomplete_attempts < 3 {
                        match drain_control(&control_file, &mut queue, &mut aborted_text, &mut aborted_ids, &cancel_tx).await {
                            ControlDrain::None => {}
                            other => {
                                pre_drained = Some(other);
                                break;
                            }
                        }
                        // plan/05 §3.1: 첫 잘림 시 상한을 올린다. 8K 로 시작했으면 설정값까지, 아니면 사용자가
                        // 고정하지 않았을 때만 2배(최대 32,768).
                        if escalated_max_tokens.is_none() {
                            escalated_max_tokens = escalated_output_limit(base_max_tokens, settings.max_tokens_explicit, adaptive_cap);
                        }
                        incomplete_attempts += 1;
                        auto_continues += 1;
                        journal.record(
                            crate::journal::RULE,
                            &format!("incomplete response recovery {incomplete_attempts}/3"),
                            iterations,
                        );
                        renderer.event(&json!({
                            "type": "status",
                            "message": crate::i18n::tr(&format!("응답 길이 제한으로 자동 이어쓰기 ({incomplete_attempts}/3)"), &format!("Answer hit the length limit; continuing ({incomplete_attempts}/3)")),
                        }));
                        history.push(json!({
                            "role": "user",
                            "content": format!(
                                "[Incomplete Response Recovery] attempt {incomplete_attempts}/3: Your previous response was cut off by the token limit before finishing. Do NOT repeat what you already wrote; continue seamlessly from where you stopped and complete the remaining work."
                            ),
                        }));
                        continue;
                    }
                    stop_reason = "incomplete".to_string();
                    break;
                }

                // 2) 도구 호출도 텍스트도 없는 빈 응답.
                if turn.text.trim().is_empty() {
                    if can_continue
                        && empty_recovery_on
                        && empty_attempts < 3
                        && crate::hooks::empty_response_recovery(&turn.text, false).is_some()
                    {
                        match drain_control(&control_file, &mut queue, &mut aborted_text, &mut aborted_ids, &cancel_tx).await {
                            ControlDrain::None => {}
                            other => {
                                pre_drained = Some(other);
                                break;
                            }
                        }
                        empty_attempts += 1;
                        auto_continues += 1;
                        // 엄격한 역할 교대를 유지하기 위해 마지막이 assistant 가 아니면 빈 assistant 를 먼저 둔다.
                        if history.last().and_then(|m| m["role"].as_str()) != Some("assistant") {
                            history.push(json!({ "role": "assistant", "content": "" }));
                        }
                        history.push(json!({
                            "role": "user",
                            "content": format!(
                                "[Empty Response Recovery] attempt {empty_attempts}/3: Your last response was empty. Continue and complete the user's request with tool calls or a complete final answer."
                            ),
                        }));
                        journal.record(
                            crate::journal::RULE,
                            &format!("empty response recovery {empty_attempts}/3"),
                            iterations,
                        );
                        continue;
                    }
                    history.push(json!({ "role": "assistant", "content": turn.text }));
                    if empty_attempts > 0 {
                        stop_reason = "empty-response".to_string();
                    }
                    break;
                }

                // 3) 일반 비-빈 텍스트 응답 — Todo 잔여 / 미완결 약속 / 완료 검증기 순으로 확인.
                break_segment(&mut turn_text, &mut segment_break, &turn.text);
                append_dedup_overlap(&mut turn_text, &turn.text);
                history.push(json!({ "role": "assistant", "content": turn.text }));
                let repeated = auto_continues > 0
                    && !last_auto_text.is_empty()
                    && turn.text.trim() == last_auto_text.trim();

                if todo_cont_on && can_continue && todo_attempts < 3 {
                    if let Some(todo_msg) = crate::hooks::todo_continuation(&latest_todos) {
                        match drain_control(&control_file, &mut queue, &mut aborted_text, &mut aborted_ids, &cancel_tx).await {
                            ControlDrain::None => {}
                            other => {
                                pre_drained = Some(other);
                                break;
                            }
                        }
                        let next_prompt_text = if repeated {
                            if no_progress_attempts < 2 {
                                let hint = crate::p17_recovery::no_progress_recovery_hint(no_progress_attempts).to_string();
                                no_progress_attempts += 1;
                                hint
                            } else {
                                break;
                            }
                        } else {
                            no_progress_attempts = 0;
                            todo_attempts += 1;
                            format!(
                                "[Todo Continuation] attempt {todo_attempts}/3: {todo_msg}. Continue executing the remaining tasks using tools until all items are completed."
                            )
                        };
                        last_auto_text = turn.text.clone();
                        auto_continues += 1;
                        history.push(json!({ "role": "user", "content": next_prompt_text }));
                        renderer.event(&json!({ "type": "text-delta", "text": "\n\n" }));
                        turn_text.push_str("\n\n");
                        journal.record(
                            crate::journal::RULE,
                            &format!("todo continuation {todo_attempts}/3"),
                            iterations,
                        );
                        continue;
                    }
                }

                if had_tool_calls_in_prompt
                    && can_continue
                    && promise_attempts < 2
                    && detect_unfinished_promise(&turn.text)
                {
                    match drain_control(&control_file, &mut queue, &mut aborted_text, &mut aborted_ids, &cancel_tx).await {
                        ControlDrain::None => {}
                        other => {
                            pre_drained = Some(other);
                            break;
                        }
                    }
                    let next_prompt_text = if repeated {
                        if no_progress_attempts < 2 {
                            let hint = crate::p17_recovery::no_progress_recovery_hint(no_progress_attempts).to_string();
                            no_progress_attempts += 1;
                            hint
                        } else {
                            break;
                        }
                    } else {
                        no_progress_attempts = 0;
                        promise_attempts += 1;
                        format!(
                            "[Auto Continue] attempt {promise_attempts}/2: You described the next step without executing it. Call the required tools now and finish all remaining steps before giving your final summary."
                        )
                    };
                    last_auto_text = turn.text.clone();
                    auto_continues += 1;
                    history.push(json!({ "role": "user", "content": next_prompt_text }));
                    renderer.event(&json!({ "type": "text-delta", "text": "\n\n" }));
                    turn_text.push_str("\n\n");
                    journal.record(
                        crate::journal::RULE,
                        &format!("unfinished promise auto-continue {promise_attempts}/2"),
                        iterations,
                    );
                    continue;
                }

                if !verifier.is_empty() {
                    let v = verify_listening(&verifier, &cwd, &control_file, &cancel_tx).await;
                    verified_in_loop = true;
                    if *cancel_rx.borrow() {
                        stop_reason = "aborted".to_string();
                        break;
                    }
                    if !v.ok {
                        if can_continue && verify_retries < max_verify_retries {
                            match drain_control(&control_file, &mut queue, &mut aborted_text, &mut aborted_ids, &cancel_tx).await {
                                ControlDrain::None => {}
                                other => {
                                    pre_drained = Some(other);
                                    break;
                                }
                            }
                            verify_retries += 1;
                            auto_continues += 1;
                            let detail = format_verification_failure(&v);
                            renderer.event(&json!({
                                "type": "userMessage",
                                "event": { "message": crate::i18n::tr(&format!("완료 검증 실패 — 자동 수정 재시도 ({verify_retries}/{max_verify_retries}): {}", v.message), &format!("Completion check failed — fixing and retrying ({verify_retries}/{max_verify_retries}): {}", v.message)), "level": "warning" },
                            }));
                            history.push(json!({
                                "role": "user",
                                "content": format!(
                                    "[Completion Verification Failed] attempt {verify_retries}/{max_verify_retries}: Verification failed:\n{detail}\nFix the issue and re-verify before finishing."
                                ),
                            }));
                            renderer.event(&json!({ "type": "text-delta", "text": "\n\n" }));
                            turn_text.push_str("\n\n");
                            journal.record(
                                crate::journal::ERROR,
                                &format!("verification retry {verify_retries}/{max_verify_retries}: {}", v.message),
                                iterations,
                            );
                            continue;
                        } else {
                            renderer.event(&json!({
                                "type": "userMessage",
                                "event": { "message": crate::i18n::tr(&format!("완료 검증 실패: {}", v.message), &format!("Completion check failed: {}", v.message)), "level": "warning" },
                            }));
                            journal.record(crate::journal::ERROR, &format!("verification failed: {}", v.message), iterations);
                            break;
                        }
                    } else {
                        journal.record(crate::journal::RULE, &v.message, iterations);
                        break;
                    }
                }

                if let Some(budget) = token_budget.filter(|_| can_continue) {
                    let used = usage_output.saturating_sub(budget_output_start);
                    let delta = used.saturating_sub(budget_last_used);
                    if crate::p11_runtime::token_budget_continues(budget, used, budget_checks, delta, budget_last_delta) {
                        match drain_control(&control_file, &mut queue, &mut aborted_text, &mut aborted_ids, &cancel_tx).await {
                            ControlDrain::None => {}
                            other => {
                                pre_drained = Some(other);
                                break;
                            }
                        }
                        budget_checks += 1;
                        budget_last_used = used;
                        budget_last_delta = delta;
                        auto_continues += 1;
                        history.push(json!({
                            "role": "user",
                            "content": format!(
                                "[Token Budget] {used} of {budget} output tokens used ({}%). Keep working on the request with the remaining budget: deepen or verify the work. Do not repeat what you already wrote.",
                                used.saturating_mul(100) / budget.max(1)
                            ),
                        }));
                        renderer.event(&json!({ "type": "text-delta", "text": "\n\n" }));
                        turn_text.push_str("\n\n");
                        journal.record(crate::journal::RULE, &format!("token budget continue {used}/{budget}"), iterations);
                        continue;
                    }
                }

                break;
            }

            had_tool_calls_in_prompt = true;

            if let Some(cfg) = &am_cfg {
                for tc in turn.tool_calls.iter_mut() {
                    crate::agent_manager::route_delegate_call(cfg, &mut tc.name, &mut tc.input, &cwd);
                }
            }

            // 도구 호출 턴 — assistant 메시지(도구 호출 + 본문)를 이력에 push (L-01, L-11).
            let tool_calls_json: Vec<serde_json::Value> = turn
                .tool_calls
                .iter()
                .map(|tc| {
                    // 역할 프롬프트(수천 자)는 실행할 때만 붙는다 — 이력 · 세션 파일에 호출마다 쌓이지 않게 뺀다.
                    let mut input = tc.input.clone();
                    if let Some(obj) = input.as_object_mut() {
                        obj.remove(crate::agent_manager::ROLE_PROMPT_KEY);
                        obj.remove(crate::agent_manager::GENERATION_KEY);
                    }
                    json!({ "id": tc.id, "type": "function", "function": { "name": tc.name, "arguments": input.to_string() } })
                })
                .collect();
            history.push(json!({
                "role": "assistant",
                "content": if turn.text.is_empty() { serde_json::Value::Null } else { json!(turn.text) },
                "tool_calls": tool_calls_json,
            }));
            if !turn.text.is_empty() {
                break_segment(&mut turn_text, &mut segment_break, &turn.text);
                turn_text.push_str(&turn.text);
                segment_break = true;
            }
            note_progress(&session_file, &history, saved_cursor);

            // 툴 루프 가드 — 같은 호출 묶음이 이어지면 실행하지 않는다.
            match loop_guard.observe(&turn.tool_calls, auto_continue_enabled && auto_continues < max_auto_continues) {
                crate::tool_loop::Verdict::Run => {}
                crate::tool_loop::Verdict::Recover(attempt) => {
                    auto_continues += 1;
                    let results = crate::tool_loop::recovery_results(&history, &turn.tool_calls, attempt);
                    let turn_start = history.len();
                    for (tc, result) in turn.tool_calls.iter().zip(results) {
                        history.push(json!({ "role": "tool", "tool_call_id": tc.id, "content": result.to_string() }));
                    }
                    crate::tool_loop::log_unlogged_calls(&mut exec_log, &turn.tool_calls, &Default::default(), &history[turn_start..], iterations);
                    let limit = crate::tool_loop::MAX_RECOVERIES;
                    renderer.event(&json!({
                        "type": "status",
                        "message": crate::i18n::tr(&format!("동일 도구 반복 감지로 다른 접근 유도 ({attempt}/{limit})"), &format!("Same tool call repeated; asking for another approach ({attempt}/{limit})")),
                    }));
                    journal.record(
                        crate::journal::RULE,
                        &format!("tool-loop recovery {attempt}/{limit}"),
                        iterations,
                    );
                    continue;
                }
                crate::tool_loop::Verdict::Stop(times) => {
                    // 응답 없는 호출을 남기면 이 대화의 다음 요청을 서버가 거절한다.
                    let stopped = "[Tool Loop] Stopped: this identical call was repeated too many times and was not run.";
                    let turn_start = history.len();
                    for tc in &turn.tool_calls {
                        history.push(json!({
                            "role": "tool",
                            "tool_call_id": tc.id,
                            "content": json!({ "ok": false, "error": stopped }).to_string(),
                        }));
                    }
                    crate::tool_loop::log_unlogged_calls(&mut exec_log, &turn.tool_calls, &Default::default(), &history[turn_start..], iterations);
                    // 이어 가는 지시가 "바뀌지 않음" 만 돌려받고 곧바로 다시 멈추지 않게 한다.
                    executor.mark_all_files_evicted();
                    stop_reason = "tool-loop".to_string();
                    renderer.event(&json!({
                        "type": "userMessage",
                        "event": { "message": crate::i18n::tr(&format!("동일 도구 호출이 {times}회 반복되어 중단했습니다. 지시를 바꿔 주세요."), &format!("Stopped: the same tool call repeated {times} times. Try rephrasing the request.")), "level": "warning" },
                    }));
                    break 'outer;
                }
            }

            // 도구 호출 — plan/01 §3.2: 연속된 순수 읽기 전용 호출은 `partition_tool_calls`로
            // 묶어 `JoinSet` + `Semaphore(maxToolConcurrency)`로 병렬 선실행하고, 권한·훅·
            // 이벤트·히스토리 반영은 원래 호출 순서(`tc_idx`)대로 결정론적으로 수행한다.
            let tc_pairs: Vec<(String, Value)> = turn
                .tool_calls
                .iter()
                .map(|tc| (tc.name.clone(), tc.input.clone()))
                .collect();
            let tool_batches = tools::partition_tool_calls(&tc_pairs);
            // 이 턴의 승인 카드 메모 (도구 이름, 메모) — 모든 도구 결과 뒤에 싣는다.
            let mut permission_notes: Vec<(String, String)> = Vec::new();
            // 도구 결과 사이에 끼우면 tool_call 짝이 깨지는 안내(폴더 컨텍스트 · 편집 복구) — 턴 끝에 싣는다.
            let mut deferred_context: Vec<String> = Vec::new();
            let max_tool_concurrency = settings
                .raw_u64("runtime.maxToolConcurrency", 8)
                .clamp(1, 32) as usize;
            // plan/01 §3.4 (M-6): 스트림 도중 시작한 조기 실행을 최종 호출과 대조해 거둔다.
            let mut stream_outcomes: std::collections::HashMap<usize, tools::ToolOutcome> =
                std::collections::HashMap::new();
            if !stream_prefetched.is_empty() {
                let (map, stream_aborted) = std::mem::take(&mut stream_prefetched)
                    .collect(&turn.tool_calls, &control_file, &cancel_tx, &cancel_rx)
                    .await;
                if stream_aborted {
                    let _ = consume_abort(
                        &control_file,
                        &mut queue,
                        &mut aborted_text,
                        &mut aborted_ids,
                        &cancel_tx,
                    )
                    .await;
                    fill_missing_aborted_tool_responses(
                        &mut history,
                        &turn.tool_calls,
                        "사용자가 실행을 중지했습니다.",
                    );
                    stop_reason = "aborted".to_string();
                    final_text = turn_text.clone();
                    history.push(json!({ "role": "assistant", "content": aborted_partial(&turn_text) }));
                    break 'outer;
                }
                stream_outcomes = map;
            }
            let turn_tools_start = history.len();
            // 실행 로그에 적은 호출의 순번 — 실행 전에 막힌 나머지는 턴 끝에 한 번에 적는다.
            let mut logged_calls: std::collections::HashSet<usize> = std::collections::HashSet::new();
            for batch in tool_batches {
                let batch_indices: Vec<usize> = match batch {
                    tools::ExecutionBatch::Parallel(idxs) => idxs,
                    tools::ExecutionBatch::Sequential(idx) => vec![idx],
                };
                // 스트림 조기 실행분은 배치의 앞쪽 접두사다 — 나머지만 병렬 선실행에 넘기고,
                // 호출 상한 계산에는 앞쪽 조기 실행분도 센다.
                let stream_hits: Vec<usize> = batch_indices
                    .iter()
                    .copied()
                    .filter(|i| stream_outcomes.contains_key(i))
                    .collect();
                let rest_indices: Vec<usize> = batch_indices
                    .iter()
                    .copied()
                    .filter(|i| !stream_outcomes.contains_key(i))
                    .collect();
                let rest_counts = (!stream_hits.is_empty()).then(|| {
                    let mut counts = tool_call_counts.clone();
                    for &i in &stream_hits {
                        *counts.entry(turn.tool_calls[i].name.clone()).or_insert(0) += 1;
                    }
                    counts
                });
                let mut prefetched_outcomes = if rest_indices.len() >= 2 && !*cancel_rx.borrow() {
                    let (map, batch_aborted) = prefetch_readonly_batch(
                        &turn.tool_calls,
                        &rest_indices,
                        &executor,
                        &hooks,
                        &settings,
                        args,
                        &cwd,
                        &control_file,
                        &cancel_tx,
                        &cancel_rx,
                        rest_counts.as_ref().unwrap_or(&tool_call_counts),
                        max_tool_concurrency,
                    )
                    .await;
                    if batch_aborted {
                        let _ = consume_abort(
                            &control_file,
                            &mut queue,
                            &mut aborted_text,
                            &mut aborted_ids,
                            &cancel_tx,
                        )
                        .await;
                        fill_missing_aborted_tool_responses(
                            &mut history,
                            &turn.tool_calls,
                            "사용자가 실행을 중지했습니다.",
                        );
                        stop_reason = "aborted".to_string();
                        final_text = turn_text.clone();
                        history.push(json!({ "role": "assistant", "content": aborted_partial(&turn_text) }));
                        break 'outer;
                    }
                    map
                } else {
                    std::collections::HashMap::new()
                };
                for i in stream_hits {
                    if let Some(out) = stream_outcomes.remove(&i) {
                        prefetched_outcomes.insert(i, (out, false));
                    }
                }
                // 병렬 미리 실행은 아래 훅 지점보다 앞이므로, 설정한 에이전트 호출의 preToolUse 를 먼저 돌린다.
                let mut sub_agent_hooks: std::collections::HashMap<usize, crate::exec_gate::HookRun> = std::collections::HashMap::new();
                let parallel: Vec<usize> = batch_indices.iter().copied().filter(|&i| turn.tool_calls[i].name == "call_sub_agent").collect();
                if parallel.len() >= 2 && am_cfg.is_some() && !*cancel_rx.borrow() {
                    let gate_ctx = gate_context(&settings, args, &cwd, &control_file);
                    for idx in parallel {
                        let run = sub_agent_pre_hooks(&mut exec_gate, &mut renderer, &gate_ctx, &hooks, &turn.tool_calls[idx].input, &cancel_rx, &mut queue, &cancel_tx).await;
                        let aborted = run.aborted;
                        sub_agent_hooks.insert(idx, run);
                        if aborted {
                            break;
                        }
                    }
                }
                let mut prefetched_sub_agents = if batch_indices.len() >= 2 && !*cancel_rx.borrow() && !sub_agent_hooks.values().any(|r| r.aborted) {
                    if let Some(cfg) = &am_cfg {
                        let sub_targets: Vec<(usize, &crate::agent_manager::SubAgentConfig, crate::agent_manager::TaskPayload)> =
                            batch_indices
                                .iter()
                                .filter_map(|&idx| {
                                    let tc = &turn.tool_calls[idx];
                                    if tc.name != "call_sub_agent" || tc.input["objective"].as_str().map_or(true, |s| s.trim().is_empty()) || sub_agent_hooks.get(&idx).is_some_and(|r| r.blocked.is_some()) {
                                        return None;
                                    }
                                    let target_id = tc.input["agent_id"].as_str().unwrap_or("");
                                    let sub = cfg.sub_agents.iter().find(|s| {
                                        s.id == target_id
                                            && s.execution_mode != crate::agent_manager::ExecutionMode::Disabled
                                    })?;
                                    // 쓸 수 없는 입력 그림이 있는 이미지 서버 호출은 미리 실행하지 않는다 — 아래 순차 경로가 사유와 함께 실패시킨다.
                                    if image_request_rejected(sub, &history, &tc.input, &cwd, &settings).is_some() {
                                        return None;
                                    }
                                    let payload = crate::agent_manager::TaskPayload {
                                        task_id: tc.id.clone(),
                                        stage: "AUTO".to_string(),
                                        objective: tc.input["objective"].as_str().unwrap_or("").to_string(),
                                        context_summary: tc.input["context_summary"].as_str().unwrap_or("").to_string(),
                                        expected_output_format: tc.input["expected_output_format"]
                                            .as_str()
                                            .unwrap_or("markdown")
                                            .to_string(),
                                        parent_draft: None,
                                        image_paths: sub_agent_images(&history, &tc.input, &cwd, &settings),
                                    };
                                    Some((idx, sub, payload))
                                })
                                .collect();
                        if sub_targets.len() >= 2 {
                            for &(idx, sub, _) in &sub_targets {
                                let tc = &turn.tool_calls[idx];
                                renderer.event(&json!({
                                    "type": "tool-call",
                                    "toolCallId": tc.id,
                                    "name": tc.name,
                                    "input": tc.input,
                                }));
                                renderer.event(&json!({
                                    "type": "agentStatus",
                                    "agentId": sub.id,
                                    "name": sub.name,
                                    "stage": "AUTO",
                                    "status": "running",
                                    "message": crate::i18n::tr(&format!("AUTO 위임 병렬 실행 중 ({})", sub.server.model_id), &format!("Delegated (AUTO) parallel run in progress ({})", sub.server.model_id)),
                                }));
                            }
                            let sub_watch = AbortWatch::spawn(&control_file, &cancel_tx);
                            // 에이전트 설정의 "최대 병렬" — 모델이 한 번에 더 불러도 이만큼씩만 실행한다.
                            let slots = tokio::sync::Semaphore::new(cfg.routing_policy.max_parallel_sub_agents.clamp(1, 16));
                            let futs = sub_targets.iter().map(|(idx, sub, payload)| {
                                let idx = *idx;
                                let sub = *sub;
                                let cwd_ref = &cwd;
                                let cancel_ref = &cancel_rx;
                                let slots = &slots;
                                async move {
                                    // 중지되면 앞 실행이 바로 자리를 내고, 기다리던 호출은 시작하자마자 취소로 끝난다.
                                    let _slot = slots.acquire().await.ok();
                                    let res = crate::agent_manager::invoke_sub_agent_with_cancel(
                                        sub,
                                        payload,
                                        cfg,
                                        cwd_ref,
                                        Some(cancel_ref),
                                    )
                                    .await;
                                    (idx, res)
                                }
                            });
                            let joined = futures_util::future::join_all(futs).await;
                            drop(sub_watch);
                            let mut map = std::collections::HashMap::with_capacity(joined.len());
                            for (idx, res) in joined {
                                map.insert(idx, res);
                            }
                            map
                        } else {
                            std::collections::HashMap::new()
                        }
                    } else {
                        std::collections::HashMap::new()
                    }
                } else {
                    std::collections::HashMap::new()
                };
                for tc_idx in batch_indices {
                    // plan/03 §3.2: 고정 스키마 브리지(`call_deferred_tool` 또는 `tool_search`의 `call` 인자)로
                    // 지연 도구를 호출한 경우, 실제 대상 도구와 인자로 풀어 기존 권한 게이트·실행·훅 경로를
                    // 그대로 통과시킨다(루트 `tools_schema` 변이 없이 KV-캐시 보존).
                    let bridged_tc = bridged_call(&turn.tool_calls[tc_idx]);
                    // 지연 도구 브리지로 부른 `delegate_task` 도 같은 규칙을 따른다.
                    let bridged_tc = bridged_tc.map(|mut tc| {
                        if let Some(cfg) = am_cfg.as_ref() {
                            crate::agent_manager::route_delegate_call(cfg, &mut tc.name, &mut tc.input, &cwd);
                        }
                        tc
                    });
                    let tc = bridged_tc.as_ref().unwrap_or(&turn.tool_calls[tc_idx]);
                let input = tc.input.clone();
                // 데스크톱 입력은 입력한 글자를 이벤트·훅·오류 어디로도 내보내지 않는다 — 길이만 (plan/41 Q-01).
                let masked_event_input;
                let event_input: &Value = if crate::desktop::is_desktop_tool(&tc.name) {
                    masked_event_input = crate::desktop::report::masked_input(&input);
                    &masked_event_input
                } else {
                    &input
                };
                // 멀티에이전트 AUTO 2단계 로딩: 선택된 하위 에이전트를 독립 컨텍스트·전용 Skill 본문으로 실행.
                if tc.name == "call_sub_agent" {
                    let prefetched_sub = prefetched_sub_agents.remove(&tc_idx);
                    if prefetched_sub.is_none() {
                        renderer.event(&json!({
                            "type": "tool-call",
                            "toolCallId": tc.id,
                            "name": tc.name,
                            "input": event_input,
                        }));
                    }
                    let pre = match sub_agent_hooks.remove(&tc_idx) {
                        Some(run) => run,
                        None if prefetched_sub.is_none() => {
                            let gate_ctx = gate_context(&settings, args, &cwd, &control_file);
                            sub_agent_pre_hooks(&mut exec_gate, &mut renderer, &gate_ctx, &hooks, &input, &cancel_rx, &mut queue, &cancel_tx).await
                        }
                        None => Default::default(),
                    };
                    if pre.aborted || sub_agent_hooks.values().any(|r| r.aborted) {
                        close_remaining_subagent_cards(prefetched_sub_agents, &mut renderer);
                        let _ = consume_abort(&control_file, &mut queue, &mut aborted_text, &mut aborted_ids, &cancel_tx).await;
                        fill_missing_aborted_tool_responses(&mut history, &turn.tool_calls, "사용자가 실행을 중지했습니다.");
                        stop_reason = "aborted".to_string();
                        final_text = turn_text.clone();
                        history.push(json!({ "role": "assistant", "content": aborted_partial(&turn_text) }));
                        break 'outer;
                    }
                    if let Some(reason) = pre.blocked {
                        let catalog = [mcp_defs.as_slice(), &skill_defs, &plugin_defs].concat();
                        let msg = hook_block_for_call(&reason, &tc.name, &input, &tools_schema, &catalog);
                        history.push(json!({
                            "role": "tool",
                            "tool_call_id": tc.id,
                            "content": json!({ "ok": false, "error": msg }).to_string(),
                        }));
                        renderer.event(&json!({
                            "type": "tool-error",
                            "toolCallId": tc.id,
                            "name": tc.name,
                            "input": event_input,
                            "message": msg,
                            "policyDenied": "hook",
                        }));
                        continue;
                    }
                    let target_id = input["agent_id"].as_str().unwrap_or("");
                    let objective = input["objective"].as_str().unwrap_or("");
                    let ctx_summary = input["context_summary"].as_str().unwrap_or("");
                    let fmt = input["expected_output_format"].as_str().unwrap_or("markdown");
                    let tool_output = if let Some(res) = prefetched_sub {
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
                                "output": with_rejected_images(res.output, &rejected_image_paths(&history, &input, &cwd, &settings)),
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
                    } else if objective.trim().is_empty() {
                        Err(crate::i18n::tr(
                            "call_sub_agent 에는 비어 있지 않은 objective 가 필요합니다 — 하위 에이전트에게 시킬 일을 objective 에 적어 다시 부르세요.",
                            "call_sub_agent needs a non-empty 'objective' — put the task for the sub-agent in 'objective' and call it again.",
                        ))
                    } else if let Some(bad) = am_cfg.as_ref().and_then(|cfg| cfg.sub_agents.iter().find(|s| s.id == target_id && s.execution_mode != crate::agent_manager::ExecutionMode::Disabled)).and_then(|sub| image_request_rejected(sub, &history, &input, &cwd, &settings)) {
                        Err(crate::i18n::tr(
                            &format!("입력 이미지를 쓸 수 없어 이미지 서버를 부르지 않았습니다 — 없는 파일이거나 작업 폴더 밖입니다: {}. 글자만으로 새로 그리지 않았습니다. 경로를 확인해 다시 부르세요.", bad.join(", ")),
                            &format!("The image server was not called because an input image cannot be used (missing file or outside the workspace): {}. Nothing was drawn from the text alone. Check the path and call again.", bad.join(", ")),
                        ))
                    } else if let Some(cfg) = &am_cfg {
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
                                image_paths: sub_agent_images(&history, &input, &cwd, &settings),
                            };
                            let single_watch = AbortWatch::spawn(&control_file, &cancel_tx);
                            let res =
                                crate::agent_manager::invoke_sub_agent_with_cancel(
                                    sub,
                                    &payload,
                                    cfg,
                                    &cwd,
                                    Some(&cancel_rx),
                                )
                                .await;
                            drop(single_watch);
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
                                    "output": with_rejected_images(res.output, &rejected_image_paths(&history, &input, &cwd, &settings)),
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
                    let tool_output = tool_output.map(|mut val| {
                        if !input["ignored_delegate_options"].is_null() {
                            val["ignored_delegate_options"] = input["ignored_delegate_options"].clone();
                        }
                        val
                    });
                    plan_tool_calls = plan_tool_calls.saturating_add(1);
                    logged_calls.insert(tc_idx);
                    match &tool_output {
                        Ok(val) => exec_log.tool(&tc.name, &input, val["ok"] != false, "", iterations),
                        Err(msg) => exec_log.tool(&tc.name, &input, false, msg, iterations),
                    }
                    // postToolUse 훅 — 중단 중에는 후처리 훅을 실행하지 않는다(P2-2).
                    let mut post_aborted = false;
                    if !*cancel_rx.borrow() && hooks.has_event(crate::hooks::POST_TOOL_USE) {
                        let (ok, response) = match &tool_output {
                            Ok(val) => (true, val.clone()),
                            Err(msg) => (false, json!(msg)),
                        };
                        let vars = json!({ "tool": "delegate_task", "ok": ok, "input": input, "tool_response": response });
                        let gate_ctx = gate_context(&settings, args, &cwd, &control_file);
                        post_aborted = crate::exec_gate::run_hooks(&mut exec_gate, &mut renderer, &gate_ctx, &hooks, crate::hooks::POST_TOOL_USE, Some("delegate_task"), &vars, &cancel_rx, &mut queue, &cancel_tx)
                            .await
                            .aborted;
                    }
                    match tool_output {
                        Ok(val) => {
                            let val = gated_display(&tc.name, &val, &mut gate, gate_enabled, &cwd);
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
                                "input": event_input,
                                "message": err_msg,
                            }));
                        }
                    }
                    // REL-H05: call_sub_agent 실행 도중 사용자가 중지했으면 같은 턴의 후속
                    // 도구 호출을 계속 실행하지 않고 즉시 중단한다.
                    if post_aborted || *cancel_rx.borrow() {
                        close_remaining_subagent_cards(prefetched_sub_agents, &mut renderer);
                        let _ = consume_abort(&control_file, &mut queue, &mut aborted_text, &mut aborted_ids, &cancel_tx).await;
                        fill_missing_aborted_tool_responses(&mut history, &turn.tool_calls, "사용자가 실행을 중지했습니다.");
                        stop_reason = "aborted".to_string();
                        final_text = turn_text.clone();
                        history.push(json!({ "role": "assistant", "content": aborted_partial(&turn_text) }));
                        break 'outer;
                    }
                    continue;
                }
                // 권한 확인.
                // 병합은 승인을 묻기 전에 끝나 있던 작업만 "확인받은 것" 으로 친다.
                let merge_reviewed = (tc.name == "apply_agent_merge").then(|| tools::completed_agent_task_ids(&cwd));
                let mut permission_note: Option<String> = None;
                // plan_skydive: 데스크톱 도구는 일반 승인 경로를 지나지 않는다 — 화면 동의·입력 승인은 desktop
                // 실행 경로가 직접 묻는다(ASK-4·ASK-10). 여기서는 통과시키고 실행 분기에서 처리한다.
                let permission_decision = if crate::desktop::is_desktop_tool(&tc.name) {
                    PermissionDecision::Allowed
                } else {
                    check_permission_with_note(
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
                    // RC5-8(실행 QA 5차): `tool_search` 는 레지스트리 밖의 메타 도구라 분류가 없어
                    // 기본값 "write" 로 읽혀 readOnly 에서 거절됐다. 다른 도구의 스키마를 보여 줄 뿐
                    // 아무것도 실행하지 않으므로 `read_file` · `glob` 과 같은 "read" 로 분류한다.
                    &executor
                        .registry()
                        .get(&tc.name)
                        .map(|s| s.permission.clone())
                        .or_else(|| (tc.name == "tool_search").then(|| "read".to_string())),
                    args.interactive_control
                        && matches!(args.output_format.as_str(), "json" | "webview"),
                    &mut queue,
                    &cancel_tx,
                    &mut permission_note,
                )
                .await?
                };
                match permission_decision {
                    PermissionDecision::Aborted => {
                        // 승인 대기 중 중단 — 미소비 abort 정리 + 미응답 tool_calls 채움 + `[중단됨]` 표식 (`R-02`).
                        let _ = consume_abort(&control_file, &mut queue, &mut aborted_text, &mut aborted_ids, &cancel_tx).await;
                        fill_missing_aborted_tool_responses(&mut history, &turn.tool_calls, "사용자가 실행을 중지했습니다.");
                        stop_reason = "aborted".to_string();
                        final_text = turn_text.clone();
                        let partial = if turn_text.trim().is_empty() {
                            "[중단됨]".to_string()
                        } else {
                            format!("{turn_text}\n\n[중단됨]")
                        };
                        history.push(json!({ "role": "assistant", "content": partial }));
                        break 'outer;
                    }
                    PermissionDecision::Denied => {
                        history.push(json!({
                            "role": "tool",
                            "tool_call_id": tc.id,
                            "content": denied_tool_content(permission_note.as_deref())
                        }));
                        // 모델에게는 위 영어 원문, 화면에는 UI 언어 문구 (37차 QA 재확인 — 거부 카드에 영어가 남았다).
                        renderer.event(&json!({
                            "type": "tool-error",
                            "toolCallId": tc.id,
                            "name": tc.name,
                            "input": event_input,
                            "message": crate::i18n::tr("사용자가 거부했습니다.", "Permission denied by user."),
                            "policyDenied": "user"
                        }));
                        continue;
                    }
                    PermissionDecision::Unanswered(why) => {
                        let (for_model, for_user) = if why == "timeout" {
                            (
                                "Permission was not granted: nobody answered the approval request in time. Do not retry the same action; ask the user instead.",
                                crate::i18n::tr(
                                    "승인 요청에 시간 안에 답이 없어 실행하지 않았습니다.",
                                    "Not run: nobody answered the approval request in time.",
                                ),
                            )
                        } else {
                            (
                                "Permission was not granted: this run cannot ask anyone (non-interactive). It runs only with --yes or in an interactive session.",
                                crate::i18n::tr(
                                    "승인을 물어볼 수 없는 실행(비대화형)이라 실행하지 않았습니다. 허용하려면 --yes 를 쓰거나 대화형으로 실행하세요.",
                                    "Not run: this run cannot ask for approval (non-interactive). Use --yes or run interactively.",
                                ),
                            )
                        };
                        history.push(json!({ "role": "tool", "tool_call_id": tc.id, "content": for_model }));
                        renderer.event(&json!({
                            "type": "tool-error",
                            "toolCallId": tc.id,
                            "name": tc.name,
                            "input": event_input,
                            "message": for_user,
                            "policyDenied": "unanswered"
                        }));
                        continue;
                    }
                    PermissionDecision::PolicyDenied(why) => {
                        let msg = match why {
                            "readOnly" => "Permission denied by readOnly mode.",
                            "plan" => "Permission denied in plan mode.",
                            "outsideRead" => "Permission denied: reading outside the workspace needs approval.",
                            _ => "Permission denied by non-interactive safety policy. This action needs approval and nobody can answer; it runs only with --yes, in AUTO mode, or in an interactive session.",
                        };
                        history.push(json!({
                            "role": "tool",
                            "tool_call_id": tc.id,
                            "content": msg
                        }));
                        // 모델에게는 위 영어 원문, 화면에는 UI 언어 문구 (48차 BUG-007).
                        let for_user = match why {
                            "readOnly" => crate::i18n::tr("읽기 전용 모드라 실행하지 않았습니다.", "Not run: read-only mode blocks this."),
                            "plan" => crate::i18n::tr("PLAN 모드라 실행하지 않았습니다.", "Not run: plan mode blocks this."),
                            "outsideRead" => crate::i18n::tr(
                                "작업 폴더 밖을 읽으려면 승인이 필요해 실행하지 않았습니다.",
                                "Not run: reading outside the workspace needs approval.",
                            ),
                            _ => crate::i18n::tr(
                                "승인이 필요한 작업인데 물어볼 수 없는 실행이라 실행하지 않았습니다. 허용하려면 --yes 를 쓰거나 AUTO 모드·대화형으로 실행하세요.",
                                "Not run: this needs approval and nobody can answer. Use --yes, AUTO mode, or run interactively.",
                            ),
                        };
                        renderer.event(&json!({
                            "type": "tool-error",
                            "toolCallId": tc.id,
                            "name": tc.name,
                            "input": event_input,
                            "message": for_user,
                            "policyDenied": why
                        }));
                        continue;
                    }
                    PermissionDecision::Allowed => {
                        // 승인 카드에 적은 메모는 사용자의 지시다 — 이 턴의 도구
                        // 결과 뒤에 한 번에 실어 모델에게 전달한다 (BUG-001).
                        if let Some(note) = permission_note.take() {
                            permission_notes.push((tc.name.clone(), note));
                        }
                    }
                }
                // toolStart 이벤트 (L-07).
                renderer.event(&json!({
                    "type": "tool-call",
                    "toolCallId": tc.id,
                    "name": tc.name,
                    "input": event_input,
                }));

                // ask_user_question 은 질문 흐름.
                if tc.name == "ask_user_question" {
                    // A-05: a blank question would raise an empty card and wait out the full timeout.
                    if input["question"].as_str().map_or(true, |q| q.trim().is_empty()) {
                        let msg = "question is required";
                        history.push(json!({
                            "role": "tool",
                            "tool_call_id": tc.id,
                            "content": json!({ "ok": false, "error": msg }).to_string(),
                        }));
                        renderer.event(&json!({
                            "type": "tool-error",
                            "toolCallId": tc.id,
                            "name": tc.name,
                            "input": event_input,
                            "message": msg,
                        }));
                        continue;
                    }
                    match ask_user(
                        &mut renderer,
                        &control_file,
                        &input,
                        args.terminal,
                        has_host_control(args),
                        args.answer.as_deref(),
                        settings.interactive_control_timeout_ms,
                        &mut queue,
                        &cancel_tx,
                    )
                    .await? {
                        None => {
                            // 질문 대기 중 중단 (`R-02`).
                            let _ = consume_abort(&control_file, &mut queue, &mut aborted_text, &mut aborted_ids, &cancel_tx).await;
                            fill_missing_aborted_tool_responses(&mut history, &turn.tool_calls, "사용자가 실행을 중지했습니다.");
                            stop_reason = "aborted".to_string();
                            final_text = turn_text.clone();
                            let partial = if turn_text.trim().is_empty() {
                                "[중단됨]".to_string()
                            } else {
                                format!("{turn_text}\n\n[중단됨]")
                            };
                            history.push(json!({ "role": "assistant", "content": partial }));
                            break 'outer;
                        }
                        Some(answer) => {
                            // W-2(plan/09): 답할 사람도 기본 답도 없으면 빈 문자열이 돌아가 모델이 "사람이
                            // 없었다" 는 사실을 모른 채 임의로 이어 갔다 — 사실을 알려 가정을 말하게 한다.
                            let answer = if answer.trim().is_empty() {
                                NO_ANSWER_NOTICE.to_string()
                            } else {
                                answer
                            };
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
                let gate_ctx = gate_context(&settings, args, &cwd, &control_file);
                // 작업 폴더의 프로그램을 실행하게 되는 호출은 훅 · MCP 서버와 같이 승인받는다.
                let approval = match executor.exec_item(&tc.name, &input, &cwd) {
                    Some(item) => exec_gate.approve(&mut renderer, &gate_ctx, &item, &mut queue, &cancel_tx).await,
                    None => crate::exec_gate::Approval::Run,
                };
                if approval == crate::exec_gate::Approval::Skip {
                    // BUG-004(46차 QA): 모델에게는 영어 원문, 화면·이벤트에는 UI 언어 문구 (사용자 거부 카드와 같은 규칙).
                    let model_msg = "The workspace program was not approved, so the tool was not run. Do not retry it; ask the user to approve it first.";
                    let msg = crate::i18n::tr(
                        "작업 폴더의 실행 항목을 승인하지 않아 도구를 실행하지 않았습니다.",
                        "The workspace program was not approved, so the tool was not run.",
                    );
                    history.push(json!({
                        "role": "tool",
                        "tool_call_id": tc.id,
                        "content": json!({ "ok": false, "error": model_msg }).to_string(),
                    }));
                    renderer.event(&json!({
                        "type": "tool-error",
                        "toolCallId": tc.id,
                        "name": tc.name,
                        "input": event_input,
                        "message": msg,
                        "policyDenied": "workspaceExec",
                    }));
                    continue;
                }
                // preToolUse 훅.
                let pre_hooks = if approval == crate::exec_gate::Approval::Aborted {
                    crate::exec_gate::HookRun { aborted: true, ..Default::default() }
                } else {
                    crate::exec_gate::run_hooks(
                        &mut exec_gate,
                        &mut renderer,
                        &gate_ctx,
                        &hooks,
                        crate::hooks::PRE_TOOL_USE,
                        Some(&tc.name),
                        // 훅이 없으면 큰 도구 입력(write_file 본문 등)을 복제하지 않는다.
                        &if hooks.has_event(crate::hooks::PRE_TOOL_USE) { json!({ "tool": tc.name, "input": event_input }) } else { Value::Null },
                        &cancel_rx,
                        &mut queue,
                        &cancel_tx,
                    )
                    .await
                };
                if pre_hooks.aborted {
                    let _ = consume_abort(&control_file, &mut queue, &mut aborted_text, &mut aborted_ids, &cancel_tx).await;
                    history.push(json!({
                        "role": "tool",
                        "tool_call_id": tc.id,
                        "content": json!({ "ok": false, "aborted": true, "error": "사용자가 실행을 중지했습니다." }).to_string(),
                    }));
                    fill_missing_aborted_tool_responses(&mut history, &turn.tool_calls, "사용자가 실행을 중지했습니다.");
                    renderer.event(&json!({
                        "type": "tool-error",
                        "toolCallId": tc.id,
                        "name": tc.name,
                        "input": event_input,
                        "message": crate::i18n::tr("사용자가 실행을 중지했습니다.", "You stopped the run."),
                    }));
                    stop_reason = "aborted".to_string();
                    final_text = turn_text.clone();
                    history.push(json!({ "role": "assistant", "content": aborted_partial(&turn_text) }));
                    break 'outer;
                }
                if let Some(reason) = pre_hooks.blocked {
                    let catalog = [mcp_defs.as_slice(), &skill_defs, &plugin_defs].concat();
                    let msg = hook_block_for_call(&reason, &tc.name, &input, &tools_schema, &catalog);
                    history.push(json!({
                        "role": "tool",
                        "tool_call_id": tc.id,
                        "content": json!({ "ok": false, "error": msg }).to_string(),
                    }));
                    renderer.event(&json!({
                        "type": "tool-error",
                        "toolCallId": tc.id,
                        "name": tc.name,
                        "input": event_input,
                        "message": msg,
                        "notice": oversized_read_notice(&reason, &tc.name, &input),
                        "policyDenied": "hook",
                    }));
                    continue;
                }
                // undo — 쓰기/패치/오피스/변환 도구의 모든 대상 경로에 before 스냅샷 (BUG-007).
                let undo_targets: Vec<String> = undo_target_paths(&tc.name, &input);
                for p in &undo_targets {
                    undo.record_before(p);
                }
                if !undo_targets.is_empty() {
                    // R-03: 도구 실행 중 강제 종료되더라도 open 체크포인트에 before 스냅샷을 남겨 Undo 가능하게 한다.
                    save_undo_or_warn(&undo, &cwd);
                }
                let mut bash_inflight: Option<std::path::PathBuf> = None;
                // qwen-code 비교조사(2026-12-05, plan/02 §3 A.1): `git status`/`ls`/`cat` 처럼
                // 읽기 전용인 게 확실한 bash 호출은 워크스페이스 전체 스냅샷(최대 100,000개
                // 파일 순회 + 3,000개/32MiB RAM 적재 + 디스크 inflight 기록)을 완전히 건너뛴다
                // — 바꿀 게 없다고 이미 알고 있으니 찍어둘 "실행 전 상태"도 필요 없다.
                let bash_cmd_str = input["command"].as_str().unwrap_or("");
                let bash_is_readonly =
                    tools::normalize_tool_name(&tc.name) == "bash" && crate::shell_readonly::is_shell_command_readonly(bash_cmd_str);
                let bash_pre_snap = if (tools::normalize_tool_name(&tc.name) == "bash" && !bash_is_readonly)
                    || undo_uses_workspace_snapshot(&tc.name)
                {
                    save_undo_or_warn(&undo, &cwd);
                    // 큰 작업 폴더에서는 이 단계가 수십 초 걸린다 — 한 번 느렸으면 다음부터 시작 전에 알린다(35차 BUG-015).
                    let announced_snapshot = SLOW_UNDO_SNAPSHOT.load(std::sync::atomic::Ordering::Relaxed);
                    if announced_snapshot {
                        renderer.event(&crate::webview_protocol::make_progress(
                            "undo-snapshot", "undo-snapshot", &crate::i18n::tr("되돌리기용 작업 폴더 상태를 저장하는 중…", "Saving the workspace state for undo…"), "running", Some("undo-snapshot"),
                        ));
                    }
                    let snapshot_started = std::time::Instant::now();
                    let pre = undo.capture_workspace_snapshot(bash_cmd_str);
                    if snapshot_started.elapsed() > Duration::from_millis(1_500) {
                        SLOW_UNDO_SNAPSHOT.store(true, std::sync::atomic::Ordering::Relaxed);
                    }
                    if let Some(closing) = undo_snapshot_closing(announced_snapshot, snapshot_started.elapsed()) {
                        renderer.event(&closing);
                    }
                    // 복구 기준 시각은 실제로 허용하는 한도를 따른다 — 요청값(1200초까지)을 `admit` 이 600초로 낮추는데
                    // 요청값을 적으면 그 사이 사용자가 만든 파일까지 명령이 만든 것으로 본다.
                    let requested = std::time::Duration::from_secs(tools::clamp_timeout(input["timeout"].as_u64()));
                    let limit = match tools::normalize_tool_name(&tc.name).as_str() {
                        "bash" => crate::shell_timeouts::admit(&cwd, bash_cmd_str, requested).unwrap_or(requested),
                        _ => requested,
                    };
                    match undo.persist_bash_inflight(&pre, limit) {
                        Ok(path) => bash_inflight = path,
                        Err(e) => eprintln!("[undo] 실행 전 상태를 남기지 못했습니다: {e}"),
                    }
                    Some(pre)
                } else {
                    None
                };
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
                plan_tool_calls = plan_tool_calls.saturating_add(1);
                // 실행 — 상한 초과 시 오류 반환, 아니면 MCP/executor 실행.
                // RC-10(실행 QA 4차 2026-12-03): `bash` · `delegate_task` 는 `executor.execute` 를 거치지
                // 않고 아래에서 따로 실행돼 그 안의 필수 파라미터 검사(`read_file {}` 이 받는 것)를
                // 건너뛰었다 — `bash {}` 가 빈 명령으로 ok, `delegate_task {}` 가 "[]" 제목의 하위
                // 에이전트를 실제로 돌렸다. 같은 검사를 먼저 한다.
                let missing_required = if matches!(tools::normalize_tool_name(&tc.name).as_str(), "bash" | "delegate_task") {
                    tools::validate_tool_input(&tc.name, &input)
                } else {
                    None
                };
                let mut outcome = if *cur_count > tool_cap {
                    tools::ToolOutcome::err(
                        format!("tool call limit exceeded for '{}' ({}/{tool_cap})", tc.name, *cur_count),
                        json!({ "limitExceeded": true, "limit": tool_cap }),
                    )
                } else if let Some(err) = missing_required {
                    tools::ToolOutcome::err(err, json!({}))
                } else if let Some((prefetched, prefetched_aborted)) = prefetched_outcomes.remove(&tc_idx) {
                    if prefetched_aborted {
                        let _ = consume_abort(
                            &control_file,
                            &mut queue,
                            &mut aborted_text,
                            &mut aborted_ids,
                            &cancel_tx,
                        )
                        .await;
                        history.push(json!({
                            "role": "tool",
                            "tool_call_id": tc.id,
                            "content": json!({ "ok": false, "aborted": true, "error": prefetched.message }).to_string(),
                        }));
                        fill_missing_aborted_tool_responses(
                            &mut history,
                            &turn.tool_calls,
                            &prefetched.message,
                        );
                        renderer.event(&json!({
                            "type": "tool-error",
                            "toolCallId": tc.id,
                            "name": tc.name,
                            "input": event_input,
                            "message": prefetched.message,
                            "result": prefetched.result,
                        }));
                        stop_reason = "aborted".to_string();
                        final_text = turn_text.clone();
                        history.push(json!({ "role": "assistant", "content": aborted_partial(&turn_text) }));
                        break 'outer;
                    }
                    if tools::normalize_tool_name(&tc.name) == "read_file" {
                        executor.record_read_file_outcome(&cwd, &input, &prefetched);
                    }
                    prefetched
                } else if tc.name.starts_with("mcp_") && !skill_routes.contains_key(&tc.name) {
                    // 광고한 이름과 정확히 같은 것만 실행한다 — 접두사·접미사로 짐작하면 승인 카드와
                    // 다른 도구가 실행된다.
                    let matched = mcp_routes.get(&tc.name).and_then(|(server, tool)| {
                        Some((mcp.lifecycles.get(server)?, tool["name"].as_str().unwrap_or("tool").to_string()))
                    });
                    match matched {
                        Some((lc, tool_name)) => {
                            // BUG-111: 바쉬와 같은 모양 — 호출이 사용자 중지로 깨어났으면(아래
                            // "aborted" 결과 필드) 강제 종료 뒤 세션 복구를 기다리지 않고 그 자리에서
                            // 바로 "사용자가 실행을 중지했습니다" 로 턴을 닫는다.
                            //
                            // 8차 QA(M-RT-01, 2026-12-04): `execute_bridge_tool_cancellable`가
                            // `cancel_rx`를 보긴 하지만, 이 호출이 도는 동안 조종 파일(.inbox
                            // abort-redirect)을 실제로 읽어 `cancel_tx`를 켜는 쪽이 아무도 없었다
                            // — `plan::decompose`/`delegate_task`처럼 호출 전에 "옆 스레드" 가
                            // 폴링하지 않으면 `cancel_rx`는 그 호출 도중엔 영원히 안 바뀐다. 같은
                            // 패턴으로 짧은 주기 폴러를 붙인다.
                            let poll_ctl = control_file.clone();
                            let poll_tx = cancel_tx.clone();
                            let abort_poller = tokio::spawn(async move {
                                loop {
                                    if control::has_pending_abort(&poll_ctl) {
                                        let _ = poll_tx.send(true);
                                        break;
                                    }
                                    tokio::time::sleep(Duration::from_millis(50)).await;
                                }
                            });
                            let out = with_wait_beat(
                                crate::mcp::execute_bridge_tool_cancellable(&tool_name, &input, lc, &mut trace, iterations, &cancel_rx, &mcp_image_policy(&settings)),
                                &settings,
                                &mut renderer,
                                format!("MCP 도구 {} 응답을 기다리는 중", tc.name),
                                format!("Waiting for MCP tool {}", tc.name),
                            )
                            .await;
                            abort_poller.abort();
                            if out.result["aborted"].as_bool().unwrap_or(false) {
                                let _ = consume_abort(&control_file, &mut queue, &mut aborted_text, &mut aborted_ids, &cancel_tx).await;
                                history.push(json!({
                                    "role": "tool",
                                    "tool_call_id": tc.id,
                                    "content": json!({ "ok": false, "aborted": true, "error": out.message }).to_string(),
                                }));
                                fill_missing_aborted_tool_responses(&mut history, &turn.tool_calls, &out.message);
                                renderer.event(&json!({
                                    "type": "tool-error",
                                    "toolCallId": tc.id,
                                    "name": tc.name,
                                    "input": event_input,
                                    "message": out.message,
                                    "result": out.result,
                                }));
                                stop_reason = "aborted".to_string();
                                final_text = turn_text.clone();
                                let partial = if turn_text.trim().is_empty() {
                                    "[중단됨]".to_string()
                                } else {
                                    format!("{turn_text}\n\n[중단됨]")
                                };
                                history.push(json!({ "role": "assistant", "content": partial }));
                                break 'outer;
                            }
                            out
                        }
                        None => tools::ToolOutcome::err(
                            missing_mcp_tool(
                                &tc.name,
                                // 연결된 서버의 틀린 도구 이름은 "not ready" 가 아니라 이름 오류다.
                                mcp.configs().iter().map(|c| c.name.as_str()).filter(|n| !mcp.lifecycles.get(*n).is_some_and(|lc| lc.is_ready())),
                                &[mcp_defs.as_slice(), &skill_defs].concat(),
                            ),
                            json!({}),
                        ),
                    }
                } else if skill_routes.contains_key(&tc.name) || matches!(tools::normalize_tool_name(&tc.name).as_str(), "skill_mcp_start" | "skill_mcp_call") {
                    // 8차 QA(F-1/M-RT-04C, 2026-12-04): `skill_mcp_start`/`skill_mcp_call`는
                    // 전에 `executor.execute()`(동기, 전역 Mutex 를 쥔 채 블로킹 I/O)로만 갔다 —
                    // 응답 없는 MCP 서버에 걸리면 사용자 중지가 최대 ~30초 동안 반영되지 않았고,
                    // 그 락을 쥔 동안 다른 skill_mcp_* 호출도 같이 막혔다. `mcp_*` 브리지 도구와
                    // 같은 모양(취소 가능 래퍼 + 폴러)으로 바꾼다 — 실제 커넥트/호출은
                    // `p15_mcp_skill::{start_cancellable, call_cancellable}` 가 전역 락 밖에서
                    // 수행한다.
                    // 도구 목록에서 바로 부른 `mcp_skill_*` 은 입력 전체가 인자인 skill_mcp_call 이다.
                    let route = skill_routes.get(&tc.name).cloned();
                    let skill = match &route {
                        Some((skill, _)) => skill.clone(),
                        None => input["skill_name"].as_str().or_else(|| input["skillName"].as_str()).unwrap_or("").to_string(),
                    };
                    if skill.is_empty() {
                        tools::ToolOutcome::err("skillName is required", json!({}))
                    } else {
                        let normalized = if route.is_some() { "skill_mcp_call".to_string() } else { tools::normalize_tool_name(&tc.name) };
                        // 원본: 매니저는 스킬 인덱스를 "본다" — start 시점엔 지금 스킬 파일의
                        // 설정을 다시 등록한다(승인한 내용과 실행하는 내용이 같아야 한다).
                        {
                            let index = tools::build_active_skill_index_cached(&cwd, Some(&settings));
                            let mut mgr = crate::p15_mcp_skill::shared_manager().lock().unwrap_or_else(|e| e.into_inner());
                            mgr.sync_from_index(&index);
                            if normalized == "skill_mcp_start" {
                                if let Some(config) = index.list().iter().find(|r| r.name == skill).and_then(|r| r.model_mcp().cloned()) {
                                    mgr.register(&skill, config);
                                }
                            }
                        }
                        let poll_ctl = control_file.clone();
                        let poll_tx = cancel_tx.clone();
                        let abort_poller = tokio::spawn(async move {
                            loop {
                                if control::has_pending_abort(&poll_ctl) {
                                    let _ = poll_tx.send(true);
                                    break;
                                }
                                tokio::time::sleep(Duration::from_millis(50)).await;
                            }
                        });
                        // H-7: MCP 서버 기동 · 호출은 응답이 늦을 수 있다 — 10초마다 대기 안내를 낸다.
                        let outcome_result = with_wait_beat(async { if normalized == "skill_mcp_start" {
                            crate::p15_mcp_skill::start_cancellable(&skill, &cwd, &cancel_rx)
                                .await
                                .map(|id| {
                                    // M-RT-04B(8차 QA, 2026-12-04): 시작 성공 결과에도 도구 목록을
                                    // 실어 바로 skill_mcp_call 을 쓸 수 있게 한다.
                                    let mut tools = crate::p15_mcp_skill::shared_manager()
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner())
                                        .tools_for(&skill);
                                    // 모델이 받는 것은 이 데이터뿐이다 — 도구 목록에 오른 이름(등록과 같은 계산)을 함께 알려 준다.
                                    let index = tools::build_active_skill_index_cached(&cwd, Some(&settings));
                                    let (listed, targets) = crate::p15_mcp_skill::shared_manager()
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner())
                                        .bridge_tools(&index);
                                    let names = skill_bridge_names(&mcp_defs, &listed);
                                    for t in &mut tools {
                                        if let Some(at) = targets.iter().position(|(s, original)| *s == skill && t["name"] == original.as_str()) {
                                            t["callAs"] = json!(names[at]);
                                        }
                                    }
                                    (format!("MCP server for '{skill}' started."), json!({ "serverId": id, "tools": tools }))
                                })
                        } else {
                            let (tool_name, call_args) = match &route {
                                Some((_, tool)) => (tool.clone(), input.clone()),
                                None => (
                                    input["tool_name"].as_str().or_else(|| input["toolName"].as_str()).unwrap_or("").to_string(),
                                    input.get("arguments").cloned().unwrap_or_else(|| json!({})),
                                ),
                            };
                            if tool_name.is_empty() {
                                Err("toolName is required".to_string())
                            } else {
                                crate::p15_mcp_skill::call_cancellable(&skill, &tool_name, &call_args, &cancel_rx)
                                    .await
                                    .map(|result| (format!("MCP tool '{tool_name}' on '{skill}' called."), json!({ "result": result })))
                            }
                        } },
                            &settings,
                            &mut renderer,
                            format!("스킬 MCP 서버 작업 중: {skill}"),
                            format!("Working with the skill MCP server: {skill}"),
                        )
                        .await;
                        abort_poller.abort();
                        match outcome_result {
                            Ok((msg, data)) => {
                                // 창이 작아 도구를 줄였어도 방금 띄운 서버의 도구는 다음 턴에 보인다.
                                if let Some(list) = data["tools"].as_array() {
                                    unlocked_tools.extend(list.iter().filter_map(|t| t["callAs"].as_str().map(str::to_string)));
                                }
                                tools::ToolOutcome::ok(msg, data)
                            }
                            Err(reason) if reason == crate::mcp::McpError::Aborted.msg() || reason.contains("Run was stopped by the user") => {
                                let _ = consume_abort(&control_file, &mut queue, &mut aborted_text, &mut aborted_ids, &cancel_tx).await;
                                history.push(json!({
                                    "role": "tool",
                                    "tool_call_id": tc.id,
                                    "content": json!({ "ok": false, "aborted": true, "error": reason }).to_string(),
                                }));
                                fill_missing_aborted_tool_responses(&mut history, &turn.tool_calls, &reason);
                                renderer.event(&json!({
                                    "type": "tool-error",
                                    "toolCallId": tc.id,
                                    "name": tc.name,
                                    "input": event_input,
                                    "message": reason,
                                    "result": json!({ "aborted": true }),
                                }));
                                stop_reason = "aborted".to_string();
                                final_text = turn_text.clone();
                                let partial = if turn_text.trim().is_empty() {
                                    "[중단됨]".to_string()
                                } else {
                                    format!("{turn_text}\n\n[중단됨]")
                                };
                                history.push(json!({ "role": "assistant", "content": partial }));
                                break 'outer;
                            }
                            Err(reason) => tools::ToolOutcome::err(&reason, json!({ "reason": reason })),
                        }
                    }
                } else if tools::normalize_tool_name(&tc.name) == "bash" {
                    if settings.permission_mode == crate::config::PermissionMode::ReadOnly {
                        tools::ToolOutcome::denied("readOnly mode: bash is disabled")
                    } else {
                        let bash_cmd = input["command"].as_str().unwrap_or("").to_string();
                        let bash_timeout = std::time::Duration::from_secs(tools::clamp_timeout(input["timeout"].as_u64()));
                        let cwd_c = cwd.clone();
                        let ctrl_c = control_file.clone();
                        let rx_c = cancel_rx.clone();
                        let inflight_c = bash_inflight.clone();
                        let (out, bash_aborted) = with_wait_beat(
                            tokio::task::spawn_blocking(move || {
                                tools::run_bash_with_cancel_extending(&bash_cmd, &cwd_c, bash_timeout, Some(&ctrl_c), Some(&rx_c), &mut |allowed| {
                                    if let Some(path) = inflight_c.as_deref() {
                                        if let Err(e) = crate::undo::extend_bash_inflight(path, allowed) {
                                            eprintln!("[undo] 연장한 실행 시간을 남기지 못했습니다: {e}");
                                        }
                                    }
                                })
                            }),
                            &settings,
                            &mut renderer,
                            "셸 명령을 실행하는 중".to_string(),
                            "Running the shell command".to_string(),
                        )
                        .await
                        .unwrap_or_else(|e| {
                            (
                                tools::ToolOutcome::err(format!("bash worker panicked: {e}"), json!({})),
                                false,
                            )
                        });
                        if bash_aborted {
                            if let Some(ref pre) = bash_pre_snap {
                                let changed = undo.record_bash_diff(pre);
                                undo.refresh_after_for_open_files(pre);
                                if changed == 0 {
                                    undo.mark_aborted_without_changes(&crate::i18n::tr("실행 중 중지됨", "stopped while running"));
                                }
                            } else {
                                undo.mark_aborted_without_changes(&crate::i18n::tr("실행 중 중지됨", "stopped while running"));
                            }
                            undo.commit_open();
                            if undo.save(&cwd).is_ok() {
                                if let Some(path) = bash_inflight.take() {
                                    let _ = std::fs::remove_file(path);
                                }
                            }
                            let _ = consume_abort(&control_file, &mut queue, &mut aborted_text, &mut aborted_ids, &cancel_tx).await;
                            history.push(json!({
                                "role": "tool",
                                "tool_call_id": tc.id,
                                "content": json!({ "ok": false, "aborted": true, "error": out.message }).to_string(),
                            }));
                            fill_missing_aborted_tool_responses(&mut history, &turn.tool_calls, &out.message);
                            renderer.event(&json!({
                                "type": "tool-error",
                                "toolCallId": tc.id,
                                "name": tc.name,
                                "input": event_input,
                                "message": out.message,
                                "result": out.result,
                            }));
                            stop_reason = "aborted".to_string();
                            final_text = turn_text.clone();
                            let partial = if turn_text.trim().is_empty() {
                                "[중단됨]".to_string()
                            } else {
                                format!("{turn_text}\n\n[중단됨]")
                            };
                            history.push(json!({ "role": "assistant", "content": partial }));
                            break 'outer;
                        }
                        out
                    }
                } else if tc.name == "lsp_rename" {
                    // DL-07(코드감사 2026-12-01): 어떤 파일이 바뀔지는 LSP 서버가
                    // `WorkspaceEdit`를 계산해야 알 수 있어(입력은 위치 하나뿐) `write_file`
                    // 류처럼 호출 전에 `write_targets_of(&input)`로 미리 알 수 없다 —
                    // `lsp_rename`/`apply_workspace_edit` 안에서 직접 before/after를 남기게
                    // `undo`를 그대로 넘긴다.
                    // plan/01 §3.3: Tokio 워커 블로킹 방지를 위해 `spawn_blocking` 으로 격리한다.
                    if settings.permission_mode == crate::config::PermissionMode::ReadOnly {
                        tools::ToolOutcome::denied("readOnly mode: writes are disabled")
                    } else {
                        save_undo_or_warn(&undo, &cwd);
                        let input_c = input.clone();
                        let cwd_c = cwd.clone();
                        let mut undo_owned = std::mem::replace(&mut undo, crate::undo::UndoManager::new(&cwd));
                        let (undo_back, result) = tokio::task::spawn_blocking(move || {
                            let res = crate::lsp::lsp_rename(&input_c, &cwd_c, Some(&mut undo_owned));
                            (undo_owned, res)
                        })
                        .await
                        .unwrap_or_else(|e| (crate::undo::UndoManager::new(&cwd), Err(format!("lsp_rename worker panicked: {e}"))));
                        undo = undo_back;
                        save_undo_or_warn(&undo, &cwd);
                        match result {
                            Ok(v) => tools::ToolOutcome::ok("rename applied", v),
                            Err(e) => tools::ToolOutcome::err(e, json!({})),
                        }
                    }
                } else if tc.name == "apply_agent_merge" {
                    // plan/01 §3.3: `apply_agent_merge`의 최대 20초 백그라운드 위임 대기(300ms 폴링)와
                    // git 병합 실행을 `spawn_blocking` 으로 오프로드하고 abort 신호에 즉시 반응한다.
                    let input_c = input.clone();
                    let cwd_c = cwd.clone();
                    let rx_c = cancel_rx.clone();
                    let poll_ctl = control_file.clone();
                    let poll_tx = cancel_tx.clone();
                    let merge_abort_poller = tokio::spawn(async move {
                        loop {
                            if control::has_pending_abort(&poll_ctl) {
                                let _ = poll_tx.send(true);
                                break;
                            }
                            tokio::time::sleep(Duration::from_millis(50)).await;
                        }
                    });
                    let out = with_wait_beat(
                        tokio::task::spawn_blocking(move || {
                            tools::dispatch_apply_agent_merge_with_cancel(&input_c, &cwd_c, Some(&rx_c), merge_reviewed.as_deref())
                        }),
                        &settings,
                        &mut renderer,
                        "에이전트 브랜치를 병합하는 중".to_string(),
                        "Merging agent branches".to_string(),
                    )
                    .await
                    .unwrap_or_else(|e| tools::ToolOutcome::err(format!("apply_agent_merge worker panicked: {e}"), json!({})));
                    merge_abort_poller.abort();
                    if *cancel_rx.borrow() && out.result["aborted"].as_bool() == Some(true) {
                        let _ = consume_abort(
                            &control_file,
                            &mut queue,
                            &mut aborted_text,
                            &mut aborted_ids,
                            &cancel_tx,
                        )
                        .await;
                        let message = "사용자가 실행을 중지했습니다.";
                        history.push(json!({
                            "role": "tool",
                            "tool_call_id": tc.id,
                            "content": json!({ "ok": false, "aborted": true, "error": message }).to_string(),
                        }));
                        fill_missing_aborted_tool_responses(&mut history, &turn.tool_calls, message);
                        renderer.event(&json!({
                            "type": "tool-error",
                            "toolCallId": tc.id,
                            "name": tc.name,
                            "input": event_input,
                            "message": message,
                            "result": out.result,
                        }));
                        stop_reason = "aborted".to_string();
                        final_text = turn_text.clone();
                        history.push(json!({ "role": "assistant", "content": aborted_partial(&turn_text) }));
                        break 'outer;
                    }
                    out
                } else if tc.name == "delegate_task" {
                    // SH-10(코드감사 2026-12-01): `execute()`를 거치면 이 호출은 취소를
                    // 전혀 모른다 — 포그라운드 위임(배경이 아닌)이 Stop 을 눌러도 하위
                    // 에이전트의 LLM 호출·재시도가 그대로 계속됐다. 이 턴의 실제
                    // `cancel_rx`를 직접 넘긴다(배경 위임 분기는 이 값을 쓰지 않는다 —
                    // 설계대로 메인 턴의 중지에 영향받지 않는다).
                    //
                    // RC-2(실행 QA 4차 2026-12-03): 위임이 도는 동안 조종 파일을 폴링하다 Stop 이 오면
                    // `cancel_tx` 를 켠다 — 하위 에이전트의 모델 호출 · bash 가 그 신호로 즉시 끝난다.
                    //
                    // plan/08 P-8: 예전에는 `thread::scope` 로 폴링 OS 스레드를 열고 동기 위임이 이 Tokio
                    // 워커를 하위 에이전트 전체 기간 동안 묶었다. 이제 위임은 이 런타임 위에서 `.await` 하고,
                    // 폴링은 plan-execute 분해와 같은 비동기 태스크로 돈다.
                    let poll_ctl = control_file.clone();
                    let poll_tx = cancel_tx.clone();
                    let poll_rx = cancel_rx.clone();
                    let abort_poller = tokio::spawn(async move {
                        loop {
                            if *poll_rx.borrow() {
                                break;
                            }
                            if control::has_pending_abort(&poll_ctl) {
                                let _ = poll_tx.send(true);
                                break;
                            }
                            tokio::time::sleep(Duration::from_millis(50)).await;
                        }
                    });
                    // 하위 에이전트에는 승인 화면이 없어 승인 안 된 작업 폴더 훅을 건너뛴다 — 위임 전에 여기서 묻는다.
                    if gate_ctx.restricted.is_none() {
                        let mut wanted = hooks.matching(crate::hooks::PRE_TOOL_USE, None);
                        wanted.extend(hooks.matching(crate::hooks::POST_TOOL_USE, None));
                        for item in wanted.iter().filter_map(HookExecutor::exec_item) {
                            if exec_gate.approve(&mut renderer, &gate_ctx, &item, &mut queue, &cancel_tx).await == crate::exec_gate::Approval::Aborted {
                                let _ = cancel_tx.send(true);
                                break;
                            }
                        }
                    }
                    let delegate_with = settings_for_delegate(delegate_settings.as_ref().unwrap_or(&settings), args.yes);
                    let delegated = with_wait_beat(
                        async {
                            // 승인 카드에서 중지했으면 위임하지 않는다 — 아래의 중지 마감이 받는다.
                            if *cancel_rx.borrow() {
                                return tools::ToolOutcome::err("aborted", json!({ "aborted": true }));
                            }
                            tools::dispatch_delegate_task_async(&input, &cwd, Some(&delegate_with), Some(cancel_rx.clone())).await
                        },
                        &settings,
                        &mut renderer,
                        "하위 에이전트가 작업하는 중".to_string(),
                        "The sub-agent is working".to_string(),
                    )
                    .await;
                    abort_poller.abort();
                    if *cancel_rx.borrow() {
                        // bash 중지와 같은 마감 — 하위 에이전트가 중단됐다.
                        // B-1: 중단 신호를 소비하고, 같은 턴의 나머지 도구 호출에도 짝 응답을 채워
                        // 다음 턴이 `tool_call_id` 짝 불일치(HTTP 400/500)로 깨지지 않게 한다.
                        let _ = consume_abort(&control_file, &mut queue, &mut aborted_text, &mut aborted_ids, &cancel_tx).await;
                        let message = "사용자가 실행을 중지했습니다.";
                        history.push(json!({
                            "role": "tool",
                            "tool_call_id": tc.id,
                            "content": json!({ "ok": false, "aborted": true, "error": message }).to_string(),
                        }));
                        fill_missing_aborted_tool_responses(&mut history, &turn.tool_calls, message);
                        renderer.event(&json!({
                            "type": "tool-error",
                            "toolCallId": tc.id,
                            "name": tc.name,
                            "input": event_input,
                            "message": message,
                            "result": delegated.result,
                        }));
                        stop_reason = "aborted".to_string();
                        final_text = turn_text.clone();
                        history.push(json!({ "role": "assistant", "content": aborted_partial(&turn_text) }));
                        break 'outer;
                    }
                    delegated
                } else if tc.name == "tool_search" {
                    // 사용자 지시(2026-12-03): 창이 작아 도구를 줄였을 때 매번 안내 문구를
                    // 띄우는 대신, 모델이 필요하다고 판단하면 직접 찾아 쓰게 한다. 찾은 도구
                    // 이름은 `unlocked_tools` 에 적어 두고, 다음 턴의 스키마 구성(이 루프
                    // 위쪽)에서 그 전체 정의를 다시 섞어 넣는다 — MCP·서브에이전트 위임
                    // 도구까지 포함해 검색 대상으로 삼으려면 이 자리(전체 맥락을 쥔 agent.rs)
                    // 에서 직접 전체 카탈로그를 다시 모아야 한다(`tools.rs::execute` 는
                    // mcp_defs·am_cfg 를 모른다).
                    let query = input["query"].as_str().unwrap_or("").trim().to_lowercase();
                    let mut full_catalog = tools::visible_definitions_for_workspace(visibility, &settings.raw, &cwd);
                    full_catalog.extend(mcp_defs.iter().cloned());
                    full_catalog.extend(executor.plugin_definitions(visibility));
                    full_catalog.extend(skill_defs.iter().cloned());
                    if let Some(ref sub_tool) = auto_routing_tool_def {
                        full_catalog.push(sub_tool.clone());
                    }
                    let already_visible: std::collections::HashSet<&str> = tools_schema
                        .iter()
                        .filter_map(|d| d["function"]["name"].as_str())
                        .collect();
                    let (matches, available) = search_tools(&full_catalog, &already_visible, &query);
                    for m in &matches {
                        if let Some(n) = m["name"].as_str() {
                            unlocked_tools.insert(n.to_string());
                        }
                    }
                    tool_search_outcome(matches, available)
                } else if let Some(job) = executor.detach_slow_readonly(&tc.name, &input, &cwd, settings.permission_mode) {
                    // H-1: 네트워크 · 언어 서버를 기다리는 읽기 전용 도구는 이 Tokio 워커를 묶지 않고 별도
                    // 스레드로 돌리며, 중지 신호(조종 파일 50ms 폴링)와 경주하고 10초마다 대기 안내를 낸다.
                    // 중지하면 작업 스레드는 스스로 끝날 때까지(도구별 제한 시간 안) 돌다 결과가 버려진다.
                    let poll_ctl = control_file.clone();
                    let poll_tx = cancel_tx.clone();
                    let poll_rx = cancel_rx.clone();
                    let abort_poller = tokio::spawn(async move {
                        loop {
                            if *poll_rx.borrow() {
                                break;
                            }
                            if control::has_pending_abort(&poll_ctl) {
                                let _ = poll_tx.send(true);
                                break;
                            }
                            tokio::time::sleep(Duration::from_millis(50)).await;
                        }
                    });
                    let mut worker = tokio::task::spawn_blocking(job);
                    let mut stop_watch = cancel_rx.clone();
                    let raced = with_wait_beat(
                        async {
                            tokio::select! {
                                joined = &mut worker => Some(joined),
                                _ = stop_watch.wait_for(|stopped| *stopped) => None,
                            }
                        },
                        &settings,
                        &mut renderer,
                        format!("도구 실행 중: {}", tc.name),
                        format!("Running tool: {}", tc.name),
                    )
                    .await;
                    abort_poller.abort();
                    match raced {
                        Some(joined) => joined.unwrap_or_else(|e| {
                            tools::ToolOutcome::err(format!("{} worker panicked: {e}", tc.name), json!({}))
                        }),
                        None => {
                            let _ = consume_abort(&control_file, &mut queue, &mut aborted_text, &mut aborted_ids, &cancel_tx).await;
                            let message = "사용자가 실행을 중지했습니다.";
                            history.push(json!({
                                "role": "tool",
                                "tool_call_id": tc.id,
                                "content": json!({ "ok": false, "aborted": true, "error": message }).to_string(),
                            }));
                            fill_missing_aborted_tool_responses(&mut history, &turn.tool_calls, message);
                            renderer.event(&json!({
                                "type": "tool-error",
                                "toolCallId": tc.id,
                                "name": tc.name,
                                "input": event_input,
                                "message": message,
                                "result": json!({ "aborted": true }),
                            }));
                            stop_reason = "aborted".to_string();
                            final_text = turn_text.clone();
                            history.push(json!({ "role": "assistant", "content": aborted_partial(&turn_text) }));
                            break 'outer;
                        }
                    }
                } else if crate::desktop::is_desktop_tool(&tc.name) {
                    // plan_skydive P1: 화면 읽기(`desktop_screenshot`). 입력 도구는 P2c 전까지 항상 거부한다.
                    let desktop_ctx = DesktopCallCtx {
                        renderer: &mut renderer,
                        control_file: &control_file,
                        settings: &settings,
                        terminal: args.terminal,
                        yes: args.yes,
                        host_control: args.interactive_control
                            && matches!(args.output_format.as_str(), "json" | "webview"),
                        queue: &mut queue,
                        cancel_tx: &cancel_tx,
                        cancel_rx: cancel_rx.clone(),
                    };
                    match run_desktop_tool(desktop_ctx, &mut desktop_state, tc, &input).await {
                        DesktopRun::Done(outcome) => outcome,
                        DesktopRun::Aborted => {
                            // 승인 대기·캡처 중 중지 — 위 느린 읽기 도구의 중지 처리와 같다.
                            let _ = consume_abort(&control_file, &mut queue, &mut aborted_text, &mut aborted_ids, &cancel_tx).await;
                            let message = "사용자가 실행을 중지했습니다.";
                            history.push(json!({
                                "role": "tool",
                                "tool_call_id": tc.id,
                                "content": json!({ "ok": false, "aborted": true, "error": message }).to_string(),
                            }));
                            fill_missing_aborted_tool_responses(&mut history, &turn.tool_calls, message);
                            renderer.event(&json!({
                                "type": "tool-error",
                                "toolCallId": tc.id,
                                "name": tc.name,
                                "input": event_input,
                                "message": message,
                                "result": json!({ "aborted": true }),
                            }));
                            stop_reason = "aborted".to_string();
                            final_text = turn_text.clone();
                            history.push(json!({ "role": "assistant", "content": aborted_partial(&turn_text) }));
                            break 'outer;
                        }
                    }
                } else if tools::normalize_tool_name(&tc.name) == "worker_task" {
                    let ds = settings_for_delegate(delegate_settings.as_ref().unwrap_or(&settings), args.yes);
                    catch_tool_panic(&tc.name, || run_blocking_safe(|| tools::execute(&tc.name, &input, &cwd, settings.permission_mode, Some(&ds))))
                } else {
                    catch_tool_panic(&tc.name, || run_blocking_safe(|| executor.execute(&tc.name, &input, &cwd, settings.permission_mode)))
                };
                if tc.name == "todo_write" && outcome.ok {
                    latest_todos = tools::todo_items(&input).unwrap_or_default();
                }
                if outcome.ok && changes_files(&tc.name) {
                    crate::shell_timeouts::files_changed(&cwd);
                }
                // undo — after 스냅샷 + 즉시 디스크 반영 (BUG-007 · BUG-016 · BUG-015).
                if is_undo_tracked_tool(&tc.name) && !undo_targets.is_empty() {
                    for p in &undo_targets {
                        // 실패해도 일부를 썼을 수 있다 — 지금 내용을 읽고, 그대로면 기록을 지운다.
                        undo.record_after(p);
                        if !outcome.ok {
                            undo.discard_file_if_unchanged(p);
                        }
                    }
                    // 실행 전에 적어 둔 기록이 디스크에 남아 있으므로 실패했을 때도 저장한다.
                    save_undo_or_warn(&undo, &cwd);
                } else if let Some(ref pre) = bash_pre_snap {
                    let recorded = undo.record_bash_diff(pre);
                    undo.refresh_after_for_open_files(pre);
                    let save_res = if recorded > 0 || undo.is_dirty() {
                        undo.save_if_dirty(&cwd).map(|_| ())
                    } else {
                        Ok(())
                    };
                    if save_res.is_ok() {
                        if let Some(path) = bash_inflight.take() {
                            let _ = std::fs::remove_file(path);
                        }
                    }
                }
                let mut undo_warnings = undo.take_notices();
                let newly_unreadable: Vec<(String, String)> = undo
                    .open_unreadable_files()
                    .into_iter()
                    .filter(|(path, _)| warned_large_undo.insert(path.clone()))
                    .collect();
                // 셸이 많은 파일을 바꾸면 파일마다 알리지 않고 한 번에 묶는다.
                for (u_path, u_reason) in newly_unreadable.iter().take(5) {
                    undo_warnings.push(crate::i18n::tr(&format!("Undo 안내: '{u_path}' ({u_reason}) — 이 파일은 Undo 대상에서 제외됩니다."), &format!("Undo note: '{u_path}' ({u_reason}) — this file cannot be undone.")));
                }
                if newly_unreadable.len() > 5 {
                    undo_warnings.push(crate::i18n::tr(&format!("Undo 안내: 같은 이유로 {}개 파일이 더 Undo 대상에서 제외됩니다.", newly_unreadable.len() - 5), &format!("Undo note: {} more file(s) cannot be undone for the same reason.", newly_unreadable.len() - 5)));
                }
                if settings.raw_bool("undo.showWarnings", true) {
                    for message in undo_warnings {
                        renderer.event(&json!({
                            "type": "userMessage",
                            "event": { "message": message, "level": "warning" },
                        }));
                    }
                }
                // RC5-4(실행 QA 5차): 위임 · 병합 결과가 작업 폴더에 적용되지 않았으면(비-git) 사용자에게도
                // 경고로 보인다 — 전체 요약이 "성공" 이어도 변경이 워크트리에 남았다는 것을 알 수 있게.
                if matches!(tc.name.as_str(), "delegate_task" | "apply_agent_merge" | "worker_task") {
                    if let Some(warning) = outcome.result["warning"].as_str() {
                        renderer.event(&json!({
                            "type": "userMessage",
                            "event": { "message": warning, "level": "warning" },
                        }));
                    }
                }
                // postToolUse 훅.
                let gate_ctx = gate_context(&settings, args, &cwd, &control_file);
                let post_hooks = crate::exec_gate::run_hooks(
                    &mut exec_gate,
                    &mut renderer,
                    &gate_ctx,
                    &hooks,
                    crate::hooks::POST_TOOL_USE,
                    Some(&tc.name),
                    // 훅이 없으면 큰 입력·결과를 복제하지 않는다.
                    &if hooks.has_event(crate::hooks::POST_TOOL_USE) { json!({ "tool": tc.name, "ok": outcome.ok, "input": event_input, "tool_response": outcome.result }) } else { Value::Null },
                    &cancel_rx,
                    &mut queue,
                    &cancel_tx,
                )
                .await;
                // 실행 로그 — 도구 호출(입력·결과는 마스킹).
                // 데스크톱 입력은 입력한 글자를 로그에 남기지 않는다 — 길이만.
                let masked_log_input;
                let log_input: &Value = if crate::desktop::is_desktop_tool(&tc.name) {
                    masked_log_input = crate::desktop::report::masked_input(&input);
                    &masked_log_input
                } else {
                    &input
                };
                exec_log.tool(&tc.name, log_input, outcome.ok, &outcome.message, iterations);
                logged_calls.insert(tc_idx);
                // 도구 출력 게이트 — 성공/실패/타임아웃 구분 없이 과대 출력을 보관함으로 격리한다 (`BUG-006` · `BUG-014`).
                // 복원 결과(`context_restore`)는 게이트에 다시 걸지 않는다 (`N-05`).
                let restores = tools::normalize_tool_name(&tc.name) == "context_restore";
                let display = if restores { outcome.result.clone() } else { gated_display(&tc.name, &outcome.result, &mut gate, gate_enabled, &cwd) };
                // 게이트가 `read_file` 결과의 가운데를 잘랐으면 그 내용은 "대화에 남아 있다"고 할 수 없다 —
                // 재읽기 단축 캐시를 퇴거해 다음 읽기가 실제로 일어나게 한다(같은 호출 반복 방지).
                if outcome.ok && tools::normalize_tool_name(&tc.name) == "read_file" && gate_truncated(&display) {
                    if let Some(p) = input["path"].as_str() {
                        executor.mark_file_evicted(p);
                    }
                }
                // 실패 시 `outcome.message` 가 모델에 반드시 전달되게 보장 (`BUG-005`).
                let tool_content = if outcome.ok {
                    display.clone()
                } else {
                    let mut err_val = match &display {
                        Value::Object(map) => {
                            let mut cloned = map.clone();
                            cloned.entry("ok".to_string()).or_insert_with(|| json!(false));
                            if !cloned.contains_key("error") && !outcome.message.trim().is_empty() {
                                cloned.insert("error".to_string(), json!(outcome.message));
                            }
                            Value::Object(cloned)
                        }
                        other => json!({
                            "ok": false,
                            "error": outcome.message,
                            "detail": other,
                        }),
                    };
                    if err_val["error"].as_str().unwrap_or("").is_empty() && !outcome.message.is_empty() {
                        err_val["error"] = json!(outcome.message);
                    }
                    err_val
                };
                // plan/04 §3.3-4: 파일 도구 접근 경로와 일치하는 `paths:` 조건부 스킬을 세션당 1회 지연 주입.
                let mut tool_content_str = tool_content.to_string();
                let norm_tc_name = tools::normalize_tool_name(&tc.name);
                if outcome.ok && matches!(norm_tc_name.as_str(), "read_file" | "edit_file" | "write_file" | "patch_file") {
                    let mut touched = Vec::new();
                    if let Some(p) = input["path"].as_str() {
                        touched.push(p.to_string());
                    }
                    // `patch_file` 은 경로가 패치 본문에 있다.
                    if let Some(patch) = input["patch"].as_str() {
                        touched.extend(tools::patch_sections(patch).into_iter().map(|section| section.target));
                    }
                    let newly_activated = skill_activation.activate_for_paths(&cwd, &touched);
                    if let Some(reminder) = crate::p11_runtime::SkillActivationRegistry::format_activation_reminder(&newly_activated) {
                        tool_content_str.push_str("\n\n");
                        tool_content_str.push_str(&reminder);
                    }
                }
                history.push(json!({
                    "role": "tool",
                    "tool_call_id": tc.id,
                    "content": tool_content_str
                }));
                note_progress(&session_file, &history, saved_cursor);
                // plan_skydive P0: 도구가 낸 이미지는 메모리 보관소에 두고, 이 턴의 도구 결과를 다 쌓은 뒤
                // 붙는 user 메시지(deferred_context)에 표지만 넣는다 — tool 메시지 사이에 끼우지 않는다.
                stage_tool_images(std::mem::take(&mut outcome.images), &mut deferred_context);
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
                        "input": event_input,
                        "message": outcome.message,
                        "result": display,
                        "policyDenied": outcome.policy_denied
                    }));
                }
                // 도구 결과를 남긴 뒤에 멈춘다 — 호출에 대한 응답이 빠지면 다음 요청이 깨진다.
                if post_hooks.aborted {
                    let _ = consume_abort(&control_file, &mut queue, &mut aborted_text, &mut aborted_ids, &cancel_tx).await;
                    fill_missing_aborted_tool_responses(&mut history, &turn.tool_calls, "사용자가 실행을 중지했습니다.");
                    stop_reason = "aborted".to_string();
                    final_text = turn_text.clone();
                    history.push(json!({ "role": "assistant", "content": aborted_partial(&turn_text) }));
                    break 'outer;
                }
                // 원본은 내장 훅을 설정 없이 항상 등록한다 (hooks/impls/index.ts) — 편집 실패 복구
                // 지시가 그중 하나. 주입은 도구 메시지 뒤에 붙이고 엔진이 지은 글이라 user 턴으로
                // 둔다 (BUG-K). 원본은 여기에 SyntheticTurn 표식을 붙이지만 Rust 에는 그 모듈이
                // 없다 — 복원 화면에서 사용자 말풍선으로 보이는 한계는 원본과 같다.
                let normalized_tool = tools::normalize_tool_name(&tc.name);
                // plan/02 §B.2: `read_file`은 `ToolExecutor::execute`가 이미 캐시된
                // `ContextStore` 커넥션으로 정확한 SHA-256과 함께 1회 색인을 끝냈다(또는
                // `unchanged: true`로 건너뛰었다). 여기서 다시 디스크를 읽어 FTS5를
                // 재작성하는 중복을 제거하고, 쓰기/편집 도구 또는 `read_file`이
                // `contextStore.enabled=false`로 색인을 생략한 경우에만 반영한다.
                let read_offset = input["offset"].as_u64().unwrap_or(1);
                let read_already_indexed = normalized_tool == "read_file"
                    && (outcome.result.get("unchanged").and_then(|v| v.as_bool()) == Some(true)
                        || (read_offset <= 1
                            && outcome.result.get("fingerprint").is_some()
                            && outcome.result.get("truncated").and_then(|v| v.as_bool()) == Some(false)));
                if outcome.ok
                    && !read_already_indexed
                    && !args.context_store_disabled
                    && matches!(normalized_tool.as_str(), "read_file" | "write_file" | "edit_file" | "patch_file")
                    && settings.raw_bool("secondBrain.autoIndexUsedFiles", true)
                {
                    if let Some(rel_p) = input["path"]
                        .as_str()
                        .or_else(|| input["file_path"].as_str())
                        .filter(|p| !p.trim().is_empty())
                    {
                        let target_p = cwd.join(rel_p);
                        if target_p.starts_with(&cwd) && target_p.is_file() {
                            if let Ok(content) = std::fs::read_to_string(&target_p) {
                                // qwen-code 비교조사(2026-12-05, plan/02 §3 B.2) — 버그 수정:
                                // 여기서 항상 `""`를 지문으로 넘겨, 바로 위에서 read_file/
                                // write_file/edit_file/patch_file 이 정확히 저장해 둔 SHA-256을
                                // 빈 문자열로 덮어썼다. `context_store.rs`의 staleness 판정은
                                // `file_sha256`이 비어 있으면 항상 "최신"으로 보기 때문에,
                                // 이후 이 파일에 대한 Second Brain 검색 결과의 변경 감지가
                                // 조용히 무력화됐다. 실제 내용으로 지문을 다시 계산해 넘긴다.
                                let fp = tools::file_fingerprint_from_bytes(content.as_bytes())
                                    .unwrap_or_default();
                                // plan/02 §B.2(2026-12-06 잔여): 매 호출마다 새 SQLite WAL
                                // 커넥션을 열지 않고 이 세션의 `executor`가 들고 있는 걸 재사용한다.
                                executor.store_file_fact(&cwd, rel_p, &fp, &content);
                            }
                        }
                    }
                }
                if outcome.ok {
                    // G-02 — 원본 `ContextInjectionHook` (postToolUse): 파일 도구가 접근한
                    // 하위 폴더의 AGENTS.md (및 설정 시 README.md) 를 1회 주입한다.
                    let ci_enabled = settings.raw_bool("hooks.contextInjection.enabled", true);
                    if ci_enabled {
                        let ci_readme = settings.raw_bool("hooks.contextInjection.includeReadme", false);
                        let ci_max_chars = settings
                            .raw_u64("hooks.contextInjection.maxCharsPerFile", 4000)
                            .clamp(256, 32000) as usize;
                        let ci_max_total = settings
                            .raw_u64("hooks.contextInjection.maxTotalChars", 80_000)
                            .clamp(512, 500_000) as usize;
                        let ci_max_depth = settings
                            .raw_u64("hooks.contextInjection.maxDepth", 3)
                            .clamp(1, 10) as usize;
                        for p in crate::p10_tools::extract_paths(&tc.name, &input, &outcome.result) {
                            if injected_context_chars >= ci_max_total {
                                break;
                            }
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
                                if injected_context_chars >= ci_max_total {
                                    break;
                                }
                                if injected_context_paths.insert(ctx.path.clone()) {
                                    let remain = ci_max_total.saturating_sub(injected_context_chars);
                                    let body: String = ctx.content.chars().take(remain).collect();
                                    let len = body.chars().count();
                                    if len == 0 {
                                        break;
                                    }
                                    injected_context_chars += len;
                                    deferred_context.push(format!("[Context: {}]\n{}", ctx.path, body));
                                }
                            }
                        }
                    }
                } else {
                    if let Some(hint) = crate::hooks::edit_error_recovery(
                        &tc.name,
                        &json!({ "error": outcome.message }),
                    ) {
                        deferred_context.push(hint);
                    }
                }
                }
            }
            crate::tool_loop::log_unlogged_calls(&mut exec_log, &turn.tool_calls, &logged_calls, &history[turn_tools_start..], iterations);
            // plan2 P2-2: 하나씩은 작아도 한 턴의 도구 결과 합이 창을 크게 차지하면 큰 것부터 줄인다.
            if gate_enabled && turn_tools_start < history.len() {
                let repo = crate::gate::ArtifactRepository::open(&cwd);
                let budget = crate::gate::turn_budget_chars(effective_window, gate.threshold_chars);
                let call_of = |id: &str| turn.tool_calls.iter().find(|tc| tc.id == id);
                let turn_messages = &mut history[turn_tools_start..];
                let shrunk = gate.fit_turn_results(
                    turn_messages,
                    budget,
                    &|id| call_of(id).map(|tc| tools::normalize_tool_name(&tc.name)).filter(|n| n != "context_restore"),
                    &|id, text| repo.put(id, text).is_ok(),
                );
                for &i in &shrunk {
                    let call = turn_messages[i]["tool_call_id"].as_str().and_then(call_of);
                    if let Some(tc) = call.filter(|tc| tools::normalize_tool_name(&tc.name) == "read_file") {
                        if let Some(p) = tc.input["path"].as_str() {
                            executor.mark_file_evicted(p);
                        }
                    }
                }
                if !shrunk.is_empty() {
                    journal.record(
                        crate::journal::RULE,
                        &format!("turn tool budget {budget}: shrunk {} result(s)", shrunk.len()),
                        iterations,
                    );
                }
            }
            // tool 메시지 사이에 user 메시지를 끼우면 tool_call 짝이 깨지며,
            // 연속 user 메시지는 엄격한 템플릿에서 거부되므로 하나로 병합해 싣는다(P1-1).
            let mut combined_user_notes = deferred_context;
            if !permission_notes.is_empty() {
                combined_user_notes.push(permission_notes_message(&permission_notes));
            }
            if !combined_user_notes.is_empty() {
                push_or_merge_user_message(&mut history, combined_user_notes.join("\n\n"));
            }
            // plan_skydive P0: 살아 있는 스크린샷은 최근 N장만 — 오래된 표지는 기록에서 "생략됨"으로 바꾼다.
            let keep_images = settings.raw_u64("desktop.keepImages", 1).clamp(1, 3) as usize;
            crate::desktop::image_store::retire_older_markers(&mut history, keep_images);
            // 도구 결과를 실어 다음 턴.
        }

        // 멀티에이전트 PARALLEL 결과 회수 + POST_PROCESS 실행 및 통합.
        if let Some(cfg) = &am_cfg {
            let mut extra_sections: Vec<String> = Vec::new();
            let mut required_fail: Option<String> = None;
            // PARALLEL 결과 회수와 POST_PROCESS 실행 동안에도 중지를 듣는다.
            let _stage_watch = AbortWatch::spawn(&control_file, &cancel_tx);
            if let Some(handle) = am_parallel_handle.0.take() {
                let abort_handle = handle.abort_handle();
                let mut rx = cancel_rx.clone();
                let par_joined = if *rx.borrow_and_update() {
                    abort_handle.abort();
                    None
                } else {
                    tokio::select! {
                        r = handle => match r {
                            Ok(results) => Some(results),
                            Err(e) => {
                                // 단계 작업 자체가 패닉했다 — 상태 카드와 필수 에이전트 실패를 남긴다(plan/46 K-15). 취소는 조용히 끝난다.
                                if e.is_panic() {
                                    Some(failed_stage_results(cfg, crate::agent_manager::ExecutionStage::Parallel))
                                } else {
                                    None
                                }
                            }
                        },
                        res = rx.wait_for(|v| *v) => {
                            if res.is_ok() {
                                abort_handle.abort();
                                None
                            } else {
                                None
                            }
                        }
                    }
                };
                if let Some(par_results) = par_joined {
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
                                crate::agent_manager::merged_output_text(r)
                            ));
                        }
                    }
                }
            }
            let post_results = crate::agent_manager::run_stage_sub_agents_with_cancel(
                crate::agent_manager::ExecutionStage::PostProcess,
                cfg,
                &prompt,
                "",
                Some(turn_text.clone()),
                &cwd,
                Some(cancel_rx.clone()),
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
            // 사용자가 중지한 실행은 "필수 에이전트 실패" 가 아니다.
            if required_fail.is_none() && !*cancel_rx.borrow() {
                required_fail = crate::agent_manager::required_failure(&post_results);
            }
            for r in &post_results {
                if r.ok && !r.output.trim().is_empty() {
                    extra_sections.push(format!(
                        "### [{}: {}]\n{}",
                        crate::i18n::tr("후처리 검증", "Post-process verification"),
                        r.name,
                        crate::agent_manager::merged_output_text(r)
                    ));
                }
            }
            if !extra_sections.is_empty() {
                let suffix = format!("\n\n---\n{}", extra_sections.join("\n\n"));
                renderer.event(&json!({ "type": "text-delta", "text": suffix }));
                turn_text.push_str(&suffix);
                if let Some(last_msg) = history.last_mut().filter(|m| m["role"] == "assistant") {
                    // `turn_text` 는 도구 호출 앞 문장까지 모은 것이라 통째로 넣으면 이력에 두 번 남는다.
                    let merged = format!("{}{suffix}", last_msg["content"].as_str().unwrap_or(""));
                    last_msg["content"] = json!(merged);
                }
            }
            // REL-M05: PARALLEL / POST_PROCESS 도중 사용자가 중지했으면 "오케스트레이션 완료"나
            // PlanStore "done" 으로 기록하지 않고 즉시 aborted 로 마무리한다.
            if *cancel_rx.borrow() {
                let _ = consume_abort(&control_file, &mut queue, &mut aborted_text, &mut aborted_ids, &cancel_tx).await;
                renderer.event(&json!({
                    "type": "agentStatus",
                    "agentId": cfg.main_agent.id,
                    "name": cfg.main_agent.name,
                    "stage": "ORCHESTRATE",
                    "status": "cancelled",
                    "message": crate::i18n::tr("오케스트레이션이 중단되었습니다", "Orchestration aborted"),
                }));
                stop_reason = "aborted".to_string();
                final_text = turn_text.clone();
                break 'outer;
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
                if let Some(ref wf) = active_workflow {
                    renderer.event(&json!({
                        "type": "progress",
                        "event": {
                            "taskId": run_id,
                            "stage": wf,
                            "title": crate::i18n::tr(&format!("/{wf} 실행 실패"), &format!("/{wf} failed")),
                            "status": "failed",
                            "detail": msg,
                        },
                    }));
                }
                break 'outer;
            }
        }

        final_text = turn_text.clone();
        // R-15: 워크플로 턴인데 도구를 한 번도 쓰지 않고 거절/빈 응답으로 끝났으면 실패로 판정한다.
        if active_workflow.is_some()
            && !had_tool_calls_in_prompt
            && stop_reason == "completed"
            && is_workflow_refusal(&final_text)
        {
            stop_reason = "workflow-failed".to_string();
        }
        // GoalStore 영속화 + `goal.*` 정책에 따른 반복 continuation (`/goal` · QA14-02).
        // progress 종결 이벤트보다 먼저 평가해야 중간 반복에서 "실행 완료"를 조기 방출하지 않는다.
        let mut goal_continuing_iter = false;
        let mut goal_final_status: Option<&'static str> = None;
        if let Some(ref gid) = goal_session_id.clone() {
            let max_auto = goal_max_auto_continues(&settings);
            let token_budget = settings.raw_u64("goal.tokenBudget", 0);
            let max_consec_fail = goal_max_consecutive_failures(&settings);
            let tokens_spent = usage_input
                .saturating_add(usage_output)
                .saturating_sub(goal_token_start);
            let is_complete_marker = final_text.contains("GOAL_COMPLETE");
            let is_stagnated = !goal_prev_text.is_empty() && final_text.trim() == goal_prev_text.trim();
            goal_prev_text = final_text.clone();
            let mut goal_store = crate::goal::GoalStore::load(&cwd);
            if stop_reason == "aborted" {
                goal_store.update(gid, "aborted", goal_iter, "aborted");
                goal_final_status = Some("aborted");
            } else if stop_reason != "completed" {
                goal_consecutive_failures += 1;
                if goal_consecutive_failures < max_consec_fail
                    && goal_iter < goal_target_iters
                    && goal_auto_continues < max_auto
                    && (token_budget == 0 || tokens_spent < token_budget)
                    && !*cancel_rx.borrow()
                    && !control::has_pending_abort(&control_file)
                {
                    goal_iter += 1;
                    goal_auto_continues += 1;
                    goal_store.update(gid, "running", goal_iter, &format!("retry after {stop_reason}"));
                    next_is_goal_continuation = true;
                    goal_continuing_iter = true;
                    let queued = queue.enqueue_front_ids(
                        &format!("[/goal 반복 {goal_iter}/{goal_target_iters}] 직전 시도가 '{stop_reason}'로 끝났습니다. 남은 작업을 이어서 완료하고 마지막에 GOAL_COMPLETE 를 포함하세요."),
                        crate::p16_admission::QueuedPromptMode::Inject,
                        None,
                        true,
                        Vec::new(),
                    );
                    goal_queued.push(queued.id);
                } else {
                    goal_store.update(gid, "failed", goal_iter, &stop_reason);
                    goal_final_status = Some("failed");
                }
            } else if is_complete_marker || is_stagnated || goal_iter >= goal_target_iters || goal_auto_continues >= max_auto {
                let st = if is_complete_marker {
                    "done"
                } else if is_stagnated {
                    "stagnated"
                } else {
                    "max-iterations"
                };
                let note = if is_complete_marker { "completed" } else { st };
                goal_store.update(gid, st, goal_iter, note);
                goal_final_status = Some(st);
                // RC-7(실행 QA 4차 2026-12-03): 목표에 닿지 못하고 끝났는데(정체 · 반복 한도) 턴이
                // 정상 종료라 stopReason 이 "completed" 로 남아 summary 가 success:true · exit 0 이었다
                // (진행 이벤트는 이미 "/goal 실행 실패"). 실행 결과도 같은 판정을 따른다.
                if st != "done" {
                    stop_reason = st.to_string();
                }
            } else if token_budget > 0 && tokens_spent >= token_budget {
                goal_store.update(gid, "budget-exceeded", goal_iter, "token budget reached");
                goal_final_status = Some("budget-exceeded");
                stop_reason = "budget-exceeded".to_string();
            } else if !*cancel_rx.borrow() && !control::has_pending_abort(&control_file) {
                goal_iter += 1;
                goal_auto_continues += 1;
                goal_consecutive_failures = 0;
                goal_store.update(gid, "running", goal_iter, "continuing");
                next_is_goal_continuation = true;
                goal_continuing_iter = true;
                let queued = queue.enqueue_front_ids(
                    &format!("[/goal 반복 {goal_iter}/{goal_target_iters}] 목표가 아직 완료 표식(GOAL_COMPLETE)에 도달하지 않았습니다. 검증·남은 수정을 계속 진행하고 완료되면 마지막에 GOAL_COMPLETE 를 포함하세요."),
                    crate::p16_admission::QueuedPromptMode::Inject,
                    None,
                    true,
                    Vec::new(),
                );
                goal_queued.push(queued.id);
            }
        }
        // RC5-6(실행 QA 5차): 계획은 단계마다 따로 도는 루프가 아니라 한 프롬프트로 실행된다 — 예전엔 그
        // 프롬프트가 "completed" 로 끝나면 도구를 한 번도 쓰지 않았어도 모든 단계를 done 으로 표시했다.
        // 도구 실행이 하나도 없으면 계획이 수행된 증거가 없으므로 실패로 알린다.
        if active_plan_id.is_some() && stop_reason == "completed" && plan_tool_calls == 0 {
            stop_reason = PLAN_NOT_EXECUTED.to_string();
            renderer.event(&json!({
                "type": "userMessage",
                "event": {
                    "message": crate::i18n::tr(
                        "계획의 어떤 단계도 도구를 실행하지 않았습니다 — 단계를 완료로 표시하지 않습니다.",
                        "No tool was run for any phase of the plan — the phases are not marked done.",
                    ),
                    "level": "warning",
                },
            }));
        }
        // R-15 · QA14-02: 워크플로 진행 상태가 `running` 에서 멈추지 않도록 완료/실패 종결 이벤트를 내보내되,
        // `/goal` 중간 반복 중에는 아직 실행 중이므로 `"completed"`를 방출하지 않는다.
        if let Some(ref wf) = active_workflow {
            if wf == "goal" && goal_continuing_iter {
                renderer.event(&json!({
                    "type": "progress",
                    "event": {
                        "taskId": run_id,
                        "stage": wf,
                        "title": crate::i18n::tr(&format!("/goal 반복 {goal_iter}/{goal_target_iters}"), &format!("/goal iteration {goal_iter}/{goal_target_iters}")),
                        "status": "running",
                        "detail": workflow_objective,
                    },
                }));
            } else {
                let wf_ok = if wf == "goal" {
                    goal_final_status == Some("done")
                } else {
                    stop_reason == "completed"
                };
                renderer.event(&json!({
                    "type": "progress",
                    "event": {
                        "taskId": run_id,
                        "stage": wf,
                        "title": if wf_ok { crate::i18n::tr(&format!("/{wf} 실행 완료"), &format!("/{wf} finished")) } else { crate::i18n::tr(&format!("/{wf} 실행 실패"), &format!("/{wf} failed")) },
                        "status": if wf_ok { "completed" } else { "failed" },
                        "detail": workflow_objective,
                    },
                }));
            }
        }
        // PlanStore 완료/실패 영속화 (`plan-execute` · `autopilot`).
        if let Some((ref pid, ref phases)) = active_plan_id {
            let mut plan_store = crate::plan::PlanStore::load(&cwd);
            let st = if stop_reason == "completed" { "done" } else { "failed" };
            let note = if stop_reason == "completed" { "completed" } else { stop_reason.as_str() };
            for i in 0..phases.len() {
                plan_store.set_phase(pid, &format!("p{}", i + 1), st, note);
            }
        }
        // stdin 중재 — 터미널 모드에서 후속 프롬프트 · 중단(원본 `StdinArbiter`).
        if args.terminal {
            if let Some(line) = read_terminal_steer() {
                match crate::tty::arbitrate_steer(&line) {
                    crate::tty::SteerAction::Abort => {
                        // 넣어 둔 반복 지시를 버리므로 표시도 거둔다 — 남기면 다음 사용자 지시가 `/goal` 반복이 된다.
                        next_is_goal_continuation = false;
                        queue.take_matching(|q| goal_queued.contains(&q.id));
                        stop_reason = "aborted".to_string();
                        final_text = turn_text.clone();
                        if !history.last().map(|m| m["role"] == "assistant" && m["content"].as_str().unwrap_or("").contains("[중단됨]")).unwrap_or(false) {
                            let partial = if turn_text.trim().is_empty() {
                                "[중단됨]".to_string()
                            } else {
                                format!("{turn_text}\n\n[중단됨]")
                            };
                            history.push(json!({ "role": "assistant", "content": partial }));
                        }
                        break 'outer;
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
        let control_drain = match pre_drained.take() {
            Some(d) => d,
            None => drain_control(&control_file, &mut queue, &mut aborted_text, &mut aborted_ids, &cancel_tx).await,
        };
        match control_drain {
            ControlDrain::Aborted(text) => {
                stop_reason = "aborted".to_string();
                next_is_goal_continuation = false;
                queue.take_matching(|q| goal_queued.contains(&q.id));
                if let Some(ref gid) = goal_session_id {
                    let mut goal_store = crate::goal::GoalStore::load(&cwd);
                    goal_store.update(gid, "aborted", goal_iter, "aborted");
                }
                // abort-redirect 의 텍스트가 있으면 큐 맨 앞에 넣어 즉시 다음 턴으로 실행한다.
                if text.trim().is_empty() {
                    if final_text.is_empty() {
                        final_text = turn_text.clone();
                    }
                    let has_aborted_asst = history
                        .last()
                        .map(|m| m["role"] == "assistant" && m["content"].as_str().unwrap_or("").contains("[중단됨]"))
                        .unwrap_or(false);
                    if !has_aborted_asst {
                        if history.last().map(|m| m["role"] == "assistant").unwrap_or(false) {
                            if let Some(last) = history.last_mut() {
                                let prev = last["content"].as_str().unwrap_or("");
                                let updated = if prev.trim().is_empty() {
                                    "[중단됨]".to_string()
                                } else {
                                    format!("{prev}\n\n[중단됨]")
                                };
                                last["content"] = json!(updated);
                            }
                        } else {
                            let partial = if turn_text.trim().is_empty() {
                                "[중단됨]".to_string()
                            } else {
                                format!("{turn_text}\n\n[중단됨]")
                            };
                            history.push(json!({ "role": "assistant", "content": partial }));
                        }
                    }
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
                    undo.commit_completed();
                    save_undo_or_warn(&undo, &cwd);
                    if !next_is_goal_continuation {
                        // 이전 턴 스트림을 마감(streamEnd + started=false)해 다음 프롬프트가
                        // 자기 promptIds 로 새 streamStart 를 열어 말풍선 아래에 답을 그리게 한다.
                        renderer.summary(&turn_text, true, "completed");
                    }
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
                undo.commit_completed();
                save_undo_or_warn(&undo, &cwd);
                if !next_is_goal_continuation {
                    renderer.summary(&turn_text, true, "completed");
                }
                continue;
            }
        }
    }

    // 긴급 중단 감시를 끝낸다 — 다음 사용자 메시지의 실행은 새로 시작한다(결정 E-5).
    let mut emergency_stopped = false;
    if let Some(monitor) = desktop_state.monitor.take() {
        if monitor.bus.killed() {
            let lost = monitor.bus.stop_reason(0) == Some(crate::desktop::Stop::HooksLost);
            renderer.event(&json!({ "type": "desktop-emergency-stop", "hooksLost": lost }));
            // 비상 정지는 대기 중인 지시까지 끊는다(E-5) — 남겨 두면 곧바로 이어서 실행된다.
            emergency_stopped = true;
            while queue.dequeue().is_some() {}
        }
    }
    crate::desktop::close_capture();
    // 메뉴 때문에 앞에 둔 앱이 있으면 사용자의 창을 돌려준다(P4-8).
    desktop_state.release_front();
    // 화면 제어 표시를 끈다(실행이 어떻게 끝났든 한 번).
    if desktop_state.session_started {
        desktop_state.session_started = false;
        renderer.event(&json!({ "type": "desktop-session", "active": false }));
    }
    // REL-C01: 승인/질문/exec_gate/도구 중단 시 이미 consume_abort 가 inbox 에서 꺼내 `queue` 에 넣은
    // 프롬프트도 누락·무한 대기하지 않도록 `!queue.is_empty()` 를 함께 확인한다.
    // 종료 요청이 와 있으면 남은 지시로 이어 가지 않는다 — 이어 가면 위 `'outer` 가 지시를 꺼내지 않아
    // 빈 실행이 끝없이 돌았다(37차 QA BUG-1210-003 수정 중 발견). 유휴 루프가 종료를 처리한다.
    let redirected = !emergency_stopped
        && (take_leftover_abort(&control_file, &mut queue) || !queue.is_empty())
        && !RUN_INTERRUPTED.load(std::sync::atomic::Ordering::SeqCst)
        && !(args.daemon && control::shutdown_requested(&control_file));
    if redirected {
        let _ = cancel_tx.send(false);
    }

    // 끝.
    // RC5-10(실행 QA 5차): `Stop` 훅 — 완료 · 중지 · 오류 어느 쪽으로 끝나도 한 번 돈다. 이미 받은
    // 중지 신호로 곧바로 죽지 않도록 이 훅 전용의 취소 채널을 쓴다(조종 파일의 새 중지는 여전히 지킨다).
    {
        let (stop_cancel_tx, stop_cancel_rx) = tokio::sync::watch::channel(false);
        let _stop_watch = AbortWatch::spawn(&control_file, &stop_cancel_tx);
        let gate_ctx = gate_context(&settings, args, &cwd, &control_file);
        let _ = crate::exec_gate::run_hooks(
            &mut exec_gate,
            &mut renderer,
            &gate_ctx,
            &hooks,
            crate::hooks::STOP,
            None,
            &json!({ "stopReason": stop_reason, "text": final_text, "runId": run_id }),
            &stop_cancel_rx,
            &mut queue,
            &stop_cancel_tx,
        )
        .await;
        if !args.daemon && !redirected {
            let _ = crate::exec_gate::run_hooks(
                &mut exec_gate,
                &mut renderer,
                &gate_ctx,
                &hooks,
                crate::hooks::SESSION_END,
                None,
                &json!({ "cwd": cwd.to_string_lossy(), "stopReason": stop_reason, "runId": run_id }),
                &stop_cancel_rx,
                &mut queue,
                &stop_cancel_tx,
            )
            .await;
        }
    }
    // RC5-7: 턴 상한 등으로 루프를 조기 탈출하면 위의 PlanStore 기록을 건너뛴다 — 단계가 "running" 에
    // 고착되지 않게 여기서 실패로 닫는다.
    if let Some((ref pid, ref phases)) = active_plan_id {
        if stop_reason != "completed" {
            let mut plan_store = crate::plan::PlanStore::load(&cwd);
            for i in 0..phases.len() {
                plan_store.set_phase(pid, &format!("p{}", i + 1), "failed", stop_reason.as_str());
            }
        }
    }
    // QA14-02: 도구 한도(`--max-iterations`)나 프로바이더 오류 등으로 루프를 조기 탈출한 경우에도
    // `GoalStore` 가 `"running"` 으로 영구 고착되지 않게 최종 상태를 기록한다.
    finalize_running_goal_if_any(
        &cwd,
        &goal_session_id,
        goal_iter,
        &stop_reason,
        &final_text,
        &run_id,
        &workflow_objective,
        &mut renderer,
    );
    // 상주하지 않는 실행은 끝나면 백그라운드 스레드가 함께 죽는다 — 맡긴 일을 마치고 끝낸다 (`BUG-010`).
    if !args.daemon && !redirected {
        let running = tools::running_background_jobs();
        if running > 0 && stop_reason != "aborted" {
            renderer.event(&json!({
                "type": "userMessage",
                "event": { "message": crate::i18n::tr(&format!("백그라운드 작업 {running}개가 끝나기를 기다립니다…"), &format!("Waiting for {running} background task(s)…")), "level": "info" },
            }));
        }
        let limit = if stop_reason == "aborted" {
            0
        } else {
            settings.raw_u64("backgroundTasks.maxWaitMs", 600_000)
        };
        let control_path = control_file.clone();
        let unfinished = tokio::task::spawn_blocking(move || {
            tools::finish_background_jobs(std::time::Duration::from_millis(limit), &|| {
                control::has_pending_abort(&control_path)
            })
        })
        .await
        .unwrap_or(0);
        if unfinished > 0 {
            renderer.event(&json!({
                "type": "userMessage",
                "event": { "message": crate::i18n::tr(&format!("백그라운드 작업 {unfinished}개를 마치지 못하고 중단했습니다."), &format!("Stopped with {unfinished} background task(s) unfinished.")), "level": "warning" },
            }));
        }
    }
    let mut success = stop_reason == "completed";
    // 완료 검증 — 원본 `CompletionVerifier`. 설정된 검증 명령이 있으면 실행 (루프 내부에서 이미 검증하지 않은 경우).
    if success && !verifier.is_empty() && !verified_in_loop {
        let v = verify_listening(&verifier, &cwd, &control_file, &cancel_tx).await;
        if *cancel_tx.borrow() {
            // 검증 중에 중지했다 — 신호를 꺼내 두지 않으면 다음 실행이 곧바로 멈춘다.
            let _ = consume_abort(&control_file, &mut queue, &mut aborted_text, &mut aborted_ids, &cancel_tx).await;
            stop_reason = "aborted".to_string();
            success = false;
            // 상주하지 않는 실행은 여기서 이어 갈 수 없다(세션 종료 훅까지 돌았다) — 중지와 함께 온 지시는
            // 실행하지 않은 턴으로 남긴다. 상주 실행은 대기열에 둔 채 유휴 루프가 이어 돌린다.
            if !args.daemon && !redirected && !queue.is_empty() {
                while let Some(left) = queue.dequeue() {
                    record_unanswered_turn(&mut history, &left.text, "[중단됨]");
                }
                renderer.event(&json!({
                    "type": "userMessage",
                    "event": {
                        "message": crate::i18n::tr(
                            "중지와 함께 보낸 지시는 실행하지 않았습니다. 대화에 남겼으니 다시 보내 주세요.",
                            "The instruction sent with the stop was not run. It is kept in the conversation — send it again.",
                        ),
                        "level": "warning",
                    },
                }));
            }
        } else if !v.ok {
            renderer.event(&json!({
                "type": "userMessage",
                "event": { "message": crate::i18n::tr(&format!("완료 검증 실패: {}", v.message), &format!("Completion check failed: {}", v.message)), "level": "warning" },
            }));
            journal.record(crate::journal::ERROR, &format!("verification failed: {}", v.message), iterations);
        } else {
            journal.record(crate::journal::RULE, &v.message, iterations);
        }
    }
    // G-08 (p9) — 원본 규칙: run 경계에서 상태가 바뀌었을 때 체크포인트를 커밋한다.
    // 커밋 없이는 plan_restore 후보가 되지 못한다 (open 은 중단 판정용).
    // 중지된 실행이 아무것도 바꾸지 않았으면(승인 대기 중 중지 등) 다음 Undo 를 보호한다 (`BUG-003`).
    // 중지되지 않고 끝난 실제 요청은 앞선 중지의 보호 안내를 지운다 (39차 BUG-003).
    // `/status` 같은 슬래시 명령만 돈 실행은 "직전 요청"을 바꾸지 않으므로 안내를 남긴다.
    if stop_reason == "aborted" {
        undo.mark_aborted_if_unchanged(&crate::i18n::tr("실행 중 중지됨", "stopped while running"));
        undo.commit_open();
    } else if model_request_ran {
        undo.commit_completed();
    } else {
        undo.commit_open();
    }
    // 세션 저널 — `contextStore.journal.enabled` 가 켜져 있을 때만 저장.
    if journal_enabled {
        journal.save_or_warn();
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
            "maxTokens": last_window,
            "ttftMs": run_ttft_ms,
            "elapsedMs": run_elapsed_ms,
            "tokensPerSec": tokens_per_sec,
            "model": provider.model(),
            // qwen-code 비교조사(2026-12-05, plan/03 §3.3) — 프롬프트 캐시 적중 토큰·비율
            // (서버가 안 보고하면 0 — 기능이 꺼져 있거나 미지원 서버인 것과 구분하지 않음,
            // 이번 패스에서는 "효과가 있을 때 수치로 보인다"만 보장한다).
            "cachedInputTokens": usage_cached_input_tokens,
            "cacheCreationInputTokens": usage_cache_creation_tokens,
            "cacheHitRatio": if input_tokens > 0 { (usage_cached_input_tokens as f64 / input_tokens as f64 * 1000.0).round() / 1000.0 } else { 0.0 },
            // 이 턴 하나가 아니라, 이 데몬 세션 전체(재시작 루프 포함)에 걸친 누적 캐시 적중률.
            "sessionCacheHitRatio": (session_cache_stats.cache_ratio() * 1000.0).round() / 1000.0,
            "sessionCacheRequests": session_cache_stats.requests,
        },
    }));
    // G-24 (p11) — 원본 summary 경계 span + 실제 전송 (켄져 있을 때만, fire-and-forget:
    // 전송 실패로 run 을 멈추지 않는다). Tokio 워커 스레드를 막지 않도록 `spawn_blocking`으로 보낸다.
    telemetry.record_span(
        "connect.runtime.summary",
        &json!({ "run_id": run_id, "stop_reason": stop_reason, "success": success }),
    );
    if telemetry.is_enabled() {
        let endpoint = otlp_endpoint(&settings.raw);
        let spans = telemetry.recorded_spans();
        telemetry.clear_spans();
        let _ = tokio::task::spawn_blocking(move || {
            let exporter = crate::p12_auth::OtlpExporter::new(&endpoint);
            let _ = exporter.export(&spans);
        })
        .await;
    }
    window_registry.save(&cwd);
    let _ = token_calibration.save_if_shifted(&cwd, 0.001);
    // 되돌리기·세션 영속 (Phase 4-4 + BUG-002) — `streamEnd` (`renderer.summary`) 보다 먼저
    // 디스크에 반영해야 호스트가 `streamEnd` 직후 `undo_status_view` 로 툴바 Undo 버튼을 즉시 켤 수 있다.
    save_history_delta(&session_file, &run_id, &history, &mut saved_cursor, Some(&cwd)).await?;
    own_session = crate::session::active_id(&session_file);
    save_undo_or_warn(&undo, &cwd);
    // 자신의 방금 쓰기(세션·저널·되돌리기·실행 이력)가 다음 데몬 턴에서 불필요한 재로드를 유발하지
    // 않도록 그 항목만 갱신한다. 설정·훅·신뢰·MCP 는 실행 전 값을 유지한다 — 예전엔 스탬프 전체를
    // 다시 찍어, 실행 중에 데스크톱이 저장한 설정·모델이 "이미 본 것"이 되어 다음 실행에 적용되지
    // 않았다 (37차 QA BUG-1210-001).
    let fresh_stamp = DaemonReloadStamp::capture(&args.config, &cwd, &session_file);
    daemon_stamp = Some(match daemon_stamp.take() {
        Some(prev) => prev.with_own_writes_from(fresh_stamp),
        None => fresh_stamp,
    });
    #[cfg(test)]
    {
        *LAST_SUMMARY.lock().unwrap_or_else(|e| e.into_inner()) = Some((success, stop_reason.clone()));
    }
    renderer.summary(&final_text, success, &stop_reason);
    if !success && offers_continue(&stop_reason) {
        renderer.offer_continue(&run_id, &stop_reason, &crate::i18n::tr("계속해 주세요", "Please continue"));
    }
    // 실행 로그 — run-end 경계(예외를 던지지 않음) + RunHistory 영속(C-5).
    exec_log.run_end(&stop_reason, iterations);
    run_history.add_tools(&run_id, exec_log.take_recent_tools());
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
    // 위의 사용량·이력은 실제로 답한 모델로 남긴 뒤에 되돌린다.
    if let Some(model) = fallback_from.take() {
        provider.set_model(&model);
    }
    run_history.record_cache_metrics(
        &run_id,
        usage_cached_input_tokens,
        usage_cache_creation_tokens,
    );

    if redirected {
        // REL-C01: redirected 다음 턴으로 이전 턴의 반복 횟수·승인·통계 상태가 누수되지 않도록 초기화한다.
        allow_for_run = false;
        exec_gate.revoke_run_approval();
        tool_call_counts.clear();
        let _ = cancel_tx.send(false);
        iterations = 0;
        limit_warned = false;
        usage_output = 0;
        usage_cached_input_tokens = 0;
        usage_cache_creation_tokens = 0;
        run_ttft_ms = None;
        run_elapsed_ms = 0;
        stop_reason = "completed".to_string();
        verified_in_loop = false;
        final_text.clear();
        model_substituted = None;
        aborted_text = None;
        aborted_ids = None;
        run_id = uuid::Uuid::new_v4().simple().to_string();
        exec_log = crate::exec_log::RunExecutionLog::open(&cwd, &run_id);
        exec_log.run_start("cli", &log_start_settings(&settings));
        trace = crate::trace::ExecutionTrace::open(&cwd, &run_id);
        telemetry.clear_spans();
        telemetry.record_span(
            "connect.runtime.run",
            &json!({
                "run_id": run_id,
                "mode": settings.mode.as_str(),
                "max_iterations": settings.max_iterations,
            }),
        );
        continue 'daemon_session;
    }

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

    // 이제 다음 지시를 기다린다 — 실행하는 동안 늘어난 빈 힙을 돌려준다(대기 중인 지시가 있으면 곧 다시 쓴다).
    if queue.is_empty() {
        crate::heap_trim::release_unused();
    }
    // D-2 + plan/05 §3.3: 상주 데몬 모드 — OS `notify` 이벤트 대기로 유휴 CPU/디스크 폴링 제거.
    loop {
        let msgs = read_inbox(&control_file);
        // 실행 중에 다른 읽기 경로가 꺼낸 종료 요청도 여기서 본다 — 비어 있는지 보기 전에 확인해야
        // 대기로 빠지지 않는다 (37차 QA BUG-1210-003).
        if control::take_shutdown_request(&control_file) {
            tools::cancel_all_background_jobs();
            break 'daemon_session;
        }
        if msgs.is_empty() && queue.is_empty() {
            let _ = control::wait_inbox_event(&control_file, Duration::from_millis(250)).await;
            continue;
        }
        for msg in msgs {
            for p in crate::p16_admission::parse_control_prompts(&msg) {
                match p.mode {
                    crate::p16_admission::QueuedPromptMode::AbortRedirect => {
                        // 쉬는 중의 빈 중지는 멈출 것이 없다 — 버리고 계속 기다린다. 프로세스를 끝내는 것은
                        // `{"shutdown":true}` 뿐이다(도움말 그대로). 예전엔 여기서 상주 세션을 끝내, 답이 끝나는
                        // 순간 누른 중지 한 번에 엔진이 사라지고 이후 지시가 실행되지 않았다 (36차 QA BUG-129-001).
                        if p.text.trim().is_empty() {
                            continue;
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
        if !queue.is_empty() {
            // 직전 턴에서 멈춘 cancel_tx 나 미설정 turn_prompt_ids 가 데몬 리로드 승인/MCP 연결에 남지 않게 초기화(P1-6).
            let _ = cancel_tx.send(false);
            // 이전 턴의 Ctrl+C 표시를 지운다 — 남아 있으면 이후 큐 리다이렉트가 모두 무시되고 정상 종료도 130 이 된다 (plan/41 Q-13).
            RUN_INTERRUPTED.store(false, std::sync::atomic::Ordering::SeqCst);
            // Q-16: 화면 전송 동의는 "실행당 1회" 다 — 상주 엔진의 다음 실행은 새로 묻는다 (동의는 저장하지 않는다).
            if args.daemon {
                desktop_state.screen_consented = false;
                desktop_state.titles_consented = false;
                desktop_state.seen = None;
            }
            if ids_aware {
                let next_ids = queue.pending().first().map(|p| p.client_ids.clone());
                renderer.set_turn_prompt_ids(next_ids);
            }
            tools::prune_finished_background_jobs();
            // plan/05 §3.3: `DaemonReloadStamp` 비교로 실제 디스크 변경이 있는 리소스만 증분 리로드한다.
            let next_stamp = DaemonReloadStamp::capture(&args.config, &cwd, &session_file);
            let prev_stamp = daemon_stamp.as_ref();
            // 훅·MCP 정의 파일이 바뀐 것도 설정 변경이다.
            let config_changed = prev_stamp.map(|s| next_stamp.config != s.config || next_stamp.sources != s.sources).unwrap_or(true);
            let hooks_changed = prev_stamp.map(|s| next_stamp.hooks != s.hooks || next_stamp.shared_hooks != s.shared_hooks).unwrap_or(true);
            let undo_changed = prev_stamp.map(|s| next_stamp.undo != s.undo).unwrap_or(true);
            let trust_changed = prev_stamp.map(|s| next_stamp.trust != s.trust).unwrap_or(true);
            let exec_trust_changed = prev_stamp.map(|s| next_stamp.exec_trust != s.exec_trust).unwrap_or(true);
            let session_changed = prev_stamp.map(|s| next_stamp.session != s.session).unwrap_or(true);
            let journal_changed = prev_stamp.map(|s| next_stamp.journal != s.journal).unwrap_or(true);
            let run_history_changed = prev_stamp.map(|s| next_stamp.run_history != s.run_history).unwrap_or(true);
            let mcp_rev_changed = prev_stamp.map(|s| next_stamp.mcp_revision != s.mcp_revision).unwrap_or(true);
            // MCP 승인 대기 중의 중지로 버린 지시 — 아래 재로드 뒤 대화에 남긴다.
            let mut stopped_prompts = None;
            if config_changed {
                if let Ok(mut reloaded) = Settings::load(&args.config) {
                    if reloaded.select_profile(args).is_err() {
                        reloaded = settings.clone();
                    }
                    reloaded.apply_cli(args);
                    let prev_model = settings.model.clone();
                    if reloaded.model.trim().is_empty() {
                        reloaded.model = prev_model.clone();
                    }
                    // Provider 는 설정의 사본을 들고 있다 — 생성 값이 바뀌어도 새로 만든다.
                    let reconnect_needed = reloaded.base_url != settings.base_url
                        || reloaded.api_key != settings.api_key
                        || reloaded.engine != settings.engine
                        || reloaded.temperature != settings.temperature
                        || reloaded.top_p != settings.top_p
                        || reloaded.top_k != settings.top_k
                        || reloaded.reasoning_effort != settings.reasoning_effort
                        || reloaded.request_timeout_ms != settings.request_timeout_ms;
                    let model_changed = reloaded.model != prev_model;
                    settings = reloaded;
                    // 상주 엔진은 시작할 때 한 번만 언어를 고정했다 — 설정에서 언어를 바꾸면
                    // `/status`·진행 카드 제목이 이전 언어로 남았다(39차 QA). 재로드마다 다시 적용한다.
                    crate::i18n::set_ui_language(settings.language, args.host_language.as_deref().unwrap_or(""));
                    // 화면 카드 문구의 언어·토큰 한도도 새 설정을 따른다 — 갱신하지 않으면 혼합 언어가 된다(plan/43 R-10).
                    renderer.refresh_settings(&settings, &args.host_language);
                    last_main_server_fp = None;
                    if reconnect_needed {
                        provider = Provider::connect(&settings);
                        provider.load_persisted_echo(&session::reasoning_echo_records(&session_file));
                    } else {
                        if !settings.model.trim().is_empty() {
                            provider.set_model(&settings.model);
                        }
                        provider.set_think(&settings.think);
                        provider.set_max_tokens(settings.max_tokens);
                    }
                    if reconnect_needed || model_changed {
                        server_window = None;
                        server_window_probed = false;
                    }
                    window_key = build_window_key(&settings);
                    compactor = build_compactor(&settings, gate_threshold, server_window);
                    retry_policy = retry_policy_from(&settings);
                    smart_router_on = smart_router_enabled(&settings);
                    smart_router = build_smart_router(&settings);
                    hooks = HookExecutor::load_with_settings(&cwd, &settings);
                    // 설정에서 끈 스킬의 MCP 서버를 내린다(다음 스킬 MCP 호출까지 떠 있었다).
                    {
                        let index = tools::build_active_skill_index_cached(&cwd, Some(&settings));
                        crate::p15_mcp_skill::shared_manager().lock().unwrap_or_else(|e| e.into_inner()).sync_from_index(&index);
                    }
                    // 서브 에이전트가 쓰던 유휴 풀 연결을 정리해 설정/작업공간 변경이 남지 않게 한다(P2-5).
                    crate::mcp_pool::shared_pool().shutdown_idle();
                    let hosted_rev_changed = crate::mcp_host::hosted() && crate::mcp_host::revision() != mcp_revision;
                    if hosted_rev_changed {
                        // 호스트 개정 번호가 바뀌었으면 L1223 경로에서 한 번에 재연결한다(이중 연결 방지, P2-6).
                        if let Some(mut old_mgr) = mcp_opt.take() {
                            old_mgr.close_all();
                        }
                        mcp_defs.clear();
                        mcp_routes.clear();
                        mcp_retry.clear();
                    } else if let Some(mut mgr) = mcp_opt.take() {
                        let fresh = McpManager::from_settings_and_workspace(&settings.raw, &cwd);
                        for name in mgr.retire_missing(&fresh) {
                            remove_mcp_server_tools(&mut executor, &mut mcp_defs, &mut mcp_routes, &name);
                            mcp_retry.forget(&name);
                        }
                        let added = mgr.merge_from(&fresh);
                        // 다시 붙을 서버와 이름이 바뀐 서버의 옛 도구는 먼저 뺀다.
                        let stale: Vec<String> = mcp_routes
                            .values()
                            .map(|(owner, _)| owner.clone())
                            .filter(|owner| added.contains(owner) || !mgr.configs().iter().any(|c| &c.name == owner))
                            .collect();
                        for name in &stale {
                            remove_mcp_server_tools(&mut executor, &mut mcp_defs, &mut mcp_routes, name);
                        }
                        let mut approval_stopped = false;
                        let held = about_to_run(&queue);
                        if !added.is_empty() {
                            let hosted = crate::mcp_host::hosted();
                            let gate_ctx = gate_context(&settings, args, &cwd, &control_file);
                            for name in &added {
                                mcp_retry.forget(name);
                                if !hosted {
                                    let item = mgr.workspace_items().into_iter().find(|(n, _)| n == name).map(|(_, i)| i);
                                    if let Some(item) = item {
                                        match exec_gate.approve(&mut renderer, &gate_ctx, &item, &mut queue, &cancel_tx).await {
                                            crate::exec_gate::Approval::Run => {}
                                            crate::exec_gate::Approval::Skip => {
                                                mgr.block(name);
                                                continue;
                                            }
                                            // 중지는 "거절"이 아니다 — 다음 지시에서 처음부터 다시 묻는다.
                                            crate::exec_gate::Approval::Aborted => {
                                                approval_stopped = true;
                                                let _ = cancel_tx.send(false);
                                                break;
                                            }
                                        }
                                    }
                                }
                                let enabled = mgr.configs().iter().any(|c| &c.name == name && c.enabled);
                                if enabled {
                                    let (mgr_back, conn_res) = connect_mcp(mgr, name, &cwd, &control_file, &cancel_tx).await;
                                    mgr = mgr_back;
                                    // 중지 신호는 남아 있어 곧 시작할 지시가 받는다.
                                    if matches!(conn_res, Err(crate::mcp::McpError::Aborted)) {
                                        mcp_retry.stopped(name, mcp_turn + 1);
                                        let _ = cancel_tx.send(false);
                                    }
                                    if conn_res.is_err() && !hosted && !matches!(conn_res, Err(crate::mcp::McpError::Aborted)) {
                                        // 곧 시작할 지시에서 연이어 두 번 기다리지 않는다.
                                        mcp_retry.failed(name, mcp_turn + 1);
                                    } else if conn_res.is_ok() {
                                        if let Some(lc) = mgr.lifecycles.get(name) {
                                            add_mcp_server_tools(&mut executor, &mut mcp_defs, &mut mcp_routes, name, &lc.tools);
                                        }
                                    }
                                }
                            }
                        }
                        if approval_stopped {
                            stopped_prompts = Some(queue.take_matching(|p| held.contains(&p.id)));
                        }
                        // Y-18: 매니저를 되돌려 놓고 넘어간다 — 버리면 이미 붙어 있던 서버까지 모두 끊긴다.
                        mcp_opt = Some(mgr);
                    }
                }
            } else if hooks_changed {
                hooks = HookExecutor::load_with_settings(&cwd, &settings);
            }
            // BUG-006 + plan/05 §3.3: 외부에서 디스크 파일이 바뀐 경우에만 재로드.
            if undo_changed {
                undo = UndoManager::load(&cwd);
            }
            if trust_changed {
                trust = crate::trust::TrustStore::load(&cwd);
            }
            if exec_trust_changed {
                exec_gate.reload();
            }
            if session_changed {
                if desktop_state.bound.is_some() && crate::session::active_id(&session_file) != own_session {
                    desktop_state.bound = None;
                }
                last_assistant_at = crate::session::active_updated_at(&session_file);
                crate::session::repair_unanswered_tool_calls(&session_file);
                history = load_history(&session_file);
                crate::desktop::image_store::retire_older_markers(&mut history, 0);
                crate::desktop::image_store::release_all();
                saved_cursor = history.len();
                let refreshed_static = build_static_system_prompt(&cwd, &settings, args);
                if refreshed_static != cached_static_system_prompt {
                    cached_static_system_prompt = refreshed_static;
                }
                history.insert(0, json!({ "role": "system", "content": cached_static_system_prompt.clone() }));
                token_anchor = None;
                announced_system = None;
                unlocked_tools = discovered_tools_in(&history);
                skill_activation = crate::p11_runtime::SkillActivationRegistry::from_skills(activation_index.list());
            }
            // 버린 지시를 지금 대화에 남긴다(LOOP-5). 스탬프는 갱신하지 않는다 — 다음 지시에서 승인을 처음부터 다시 묻는다.
            if let Some(stopped) = stopped_prompts.take() {
                for prompt in stopped {
                    record_unanswered_turn(&mut history, &prompt.text, "[중단됨]");
                }
                if let Err(e) = save_history_delta(&session_file, &run_id, &history, &mut saved_cursor, Some(&cwd)).await {
                    eprintln!("[session] 중지한 지시를 저장하지 못했습니다: {e}");
                }
                own_session = crate::session::active_id(&session_file);
                let _ = cancel_tx.send(false);
                undo.commit_open();
                renderer.ensure_started();
                renderer.summary("", false, "aborted");
                continue;
            }
            // 설정·스킬이 바뀐 시스템 지시는 다음 지시에 들어설 때 반영한다(P2-15) — 여기서 덮어쓰지 않는다.
            if journal_changed {
                journal = EventJournal::load(&cwd);
            }
            if run_history_changed {
                run_history = crate::run_history::RunHistory::load(&cwd);
            }
            // 방금 반영한 디스크 상태를 기준으로 삼는다 — 실행 끝에서 설정 항목을 더는 갱신하지 않으므로
            // 여기서 갱신하지 않으면 매 턴 같은 변경을 다시 읽는다.
            daemon_stamp = Some(next_stamp);
            allow_for_run = false;
            exec_gate.revoke_run_approval();
            tool_call_counts.clear();
            let _ = cancel_tx.send(false);
            iterations = 0;
            limit_warned = false;
            usage_output = 0;
            usage_cached_input_tokens = 0;
            usage_cache_creation_tokens = 0;
            run_ttft_ms = None;
            run_elapsed_ms = 0;
            stop_reason = "completed".to_string();
            verified_in_loop = false;
            final_text.clear();
            model_substituted = None;
            aborted_text = None;
            aborted_ids = None;
            run_id = uuid::Uuid::new_v4().simple().to_string();
            exec_log = crate::exec_log::RunExecutionLog::open(&cwd, &run_id);
            exec_log.run_start("cli", &log_start_settings(&settings));
            trace = crate::trace::ExecutionTrace::open(&cwd, &run_id);
            telemetry.clear_spans();
            telemetry.record_span(
                "connect.runtime.run",
                &json!({
                    "run_id": run_id,
                    "mode": settings.mode.as_str(),
                    "max_iterations": settings.max_iterations,
                }),
            );
            if config_changed || mcp_rev_changed {
                // 새 설정·도구 등록으로 다시 만들되, 이 대화가 쌓은 읽기 기억은 넘겨받는다(plan/43 R-10).
                let mut fresh = ToolExecutor::new(format!("session:{run_id}")).with_settings(settings.clone());
                fresh.register_plugin_tools(&cwd);
                for (name, (server, tool)) in &mcp_routes {
                    fresh.register_mcp_tool(name, server, tool);
                }
                fresh.carry_over_session_state(std::mem::replace(&mut executor, ToolExecutor::new("session:replaced")));
                executor = fresh;
            }
            // 상주 중에 스킬 파일을 고치면 조건부 목록과 정적 시스템 프롬프트(스킬 카탈로그)도 따라간다(P1-11).
            let active_skills = tools::build_active_skill_index_cached(&cwd, Some(&settings));
            if !std::sync::Arc::ptr_eq(&active_skills, &activation_index) {
                skill_activation.refresh(active_skills.list());
                activation_index = active_skills;
            }
            break;
        }
    }
    } // end 'daemon_session
    // RC5-10: `SessionEnd` 훅 — 상주(데몬) 세션이 끝날 때 한 번. 한 번 실행하고 끝나는 실행은
    // 위 `Stop` 바로 뒤(요약 전)에서 낸다.
    if args.daemon {
        let (end_cancel_tx, end_cancel_rx) = tokio::sync::watch::channel(false);
        let _end_watch = AbortWatch::spawn(&control_file, &end_cancel_tx);
        let gate_ctx = gate_context(&settings, args, &cwd, &control_file);
        let _ = crate::exec_gate::run_hooks(
            &mut exec_gate,
            &mut renderer,
            &gate_ctx,
            &hooks,
            crate::hooks::SESSION_END,
            None,
            &json!({ "cwd": cwd.to_string_lossy(), "stopReason": stop_reason, "runId": run_id }),
            &end_cancel_rx,
            &mut queue,
            &end_cancel_tx,
        )
        .await;
    }
    // 전체점검 QA(2026-12-04): 떠 있다면 로컬 A2A 서버를 정리한다 — 프로세스가 곧바로 끝나는 1회성
    // 실행은 어차피 OS 가 정리하지만, 데몬은 이 지점을 지나 상위 호출부로 계속 돌아갈 수 있다.
    if let Some(server) = local_a2a_server.take() {
        server.handle.abort();
    }
    Ok(())
}

fn retry_policy_from(settings: &Settings) -> crate::recovery::RetryPolicy {
    let mut policy = crate::recovery::RetryPolicy::default();
    policy.max_attempts = settings.raw_u64("retry.maxAttempts", policy.max_attempts as u64).clamp(1, 99) as u32;
    policy.rate_limit_max_attempts = settings.raw_u64("retry.rateLimitMaxAttempts", policy.rate_limit_max_attempts as u64).clamp(1, 99) as u32;
    policy
}

fn smart_router_enabled(settings: &Settings) -> bool {
    settings.raw["smartRouter"]["enabled"]
        .as_bool()
        .or_else(|| settings.raw["smartRouting"]["enabled"].as_bool())
        .unwrap_or(false)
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

/// R-15: 워크플로 턴이 도구 실행 없이 거절/불능 답변으로 끝났는지 판정한다.
fn is_workflow_refusal(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    const KO_REFUSALS: &[&str] = &[
        "못 하겠", "할 수 없", "수행할 수 없", "진행할 수 없", "불가능", "처리할 수 없",
    ];
    const EN_REFUSALS: &[&str] = &[
        "i cannot ", "i can't ", "cannot complete", "can't complete",
        "unable to complete", "unable to perform", "i refuse", "not possible to",
    ];
    KO_REFUSALS.iter().any(|p| trimmed.contains(p))
        || EN_REFUSALS.iter().any(|p| lower.contains(p))
}

/// 사람이 읽을 오류 문장 — 내부 문구(`stream truncated`)만 보이면 서버 탓인지 모델 탓인지 알 수 없다(35차 BUG-039).
fn friendly_run_error(msg: &str) -> String {
    if msg.contains("invalid tool call arguments JSON") {
        let text = crate::i18n::tr(
            "모델이 도구 호출의 인자를 올바른 JSON 으로 보내지 못했습니다(응답이 중간에 잘렸거나 모델이 형식을 어겼습니다). 두 번 다시 요청했지만 같았습니다. 다시 시도하거나 더 작은 단위로 나눠 요청하세요.",
            "The model did not send valid JSON tool arguments (the reply was cut off or malformed). Two retries ended the same way. Try again, or split the request into smaller steps.",
        );
        return format!("{text}\n({msg})");
    }
    if let Some(text) = first_token_timeout_text(msg) {
        if !msg.contains(crate::provider::SERVER_CONNECTED) {
            let advice = crate::i18n::tr("모델을 올리는 중이거나 멈췄는지 서버를 확인하세요.", "Check whether the server is still loading the model or has stopped.");
            return format!("{text} {advice}\n({msg})");
        }
        let advice = crate::i18n::tr(
            "같은 모델 서버를 쓰는 다른 앱을 멈추거나, `/compact` 로 대화를 줄이거나, 설정의 '첫 토큰 타임아웃'을 늘린 뒤 다시 시도하세요.",
            "Stop other apps using the same model server, shorten the conversation with `/compact`, or raise 'First Token Timeout' in settings, then try again.",
        );
        return format!("{text} {advice}\n({msg})");
    }
    msg.to_string()
}

/// 첫 토큰 시간 초과(`provider::StreamWait`)를 사람이 읽는 이유로. 다른 오류면 `None`.
fn first_token_timeout_text(msg: &str) -> Option<String> {
    let number_after = |marker: &str| -> Option<u64> {
        let rest = &msg[msg.find(marker)? + marker.len()..];
        rest[..rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len())].parse().ok()
    };
    let secs = number_after("first token timeout after ")? / 1_000;
    if !msg.contains(crate::provider::SERVER_CONNECTED) {
        return Some(crate::i18n::tr(
            &format!("모델 서버가 {secs}초 동안 응답하지 않았습니다."),
            &format!("The model server did not respond for {secs}s."),
        ));
    }
    let prompt = number_after("prompt ~").unwrap_or(0);
    let tokens = approx_tokens(prompt);
    Some(if msg.contains("no data") {
        crate::i18n::tr(
            &format!("모델 서버가 요청을 받은 뒤 {secs}초 동안 아무 신호도 보내지 않았습니다(대화 약 {tokens} 토큰)."),
            &format!("The model server accepted the request but sent nothing for {secs}s (conversation about {tokens} tokens)."),
        )
    } else if prompt < LONG_PROMPT_TOKENS {
        crate::i18n::tr(
            &format!("모델 서버가 {secs}초 안에 답을 시작하지 못했습니다. 서버는 살아 있고, 다른 앱의 요청과 겹쳐 느려졌을 수 있습니다."),
            &format!("The model server did not start answering within {secs}s. It is alive — another app's request may be slowing it down."),
        )
    } else {
        crate::i18n::tr(
            &format!("모델 서버가 {secs}초 안에 답을 시작하지 못했습니다. 서버는 살아 있고, 긴 대화(약 {tokens} 토큰)를 다시 읽고 있거나 다른 앱의 요청과 겹쳐 느려진 것으로 보입니다."),
            &format!("The model server did not start answering within {secs}s. It is alive — probably re-reading the long conversation (about {tokens} tokens) or slowed down by another app's request."),
        )
    })
}

/// 토큰 수를 천 단위로 어림해 쉼표를 넣는다 (`188238` → `188,000`). 천보다 작으면 그대로.
fn approx_tokens(tokens: u64) -> String {
    match (tokens + 500) / 1_000 {
        0 => tokens.to_string(),
        k if k < 1_000 => format!("{k},000"),
        k => format!("{},{:03},000", k / 1_000, k % 1_000),
    }
}

/// 보관분에서 막힌 입력을 뺀다 — 다른 프로세스와 겹치지 않게 세션 파일 잠금을 잡고.
async fn drop_archived_prompt_locked(session_file: &Path, prompt: &str) {
    let _lock = crate::session::SessionFileLock::acquire(session_file).await;
    let _ = crate::session::drop_archived_prompt(session_file, prompt);
    session_read_cache().lock().unwrap_or_else(|e| e.into_inner()).remove(session_file);
}

/// 두 번째 Ctrl+C — MCP 자식을 멈추고(잠금이 잡혀 있으면 기다리지 않는다) 종료 코드 130 으로 끝낸다.
fn force_exit_after_interrupt() -> ! {
    if let Ok(mut manager) = crate::p15_mcp_skill::shared_manager().try_lock() {
        manager.stop_all();
    }
    crate::mcp_pool::shared_pool().shutdown_all();
    std::process::exit(130)
}

/// 답을 못 받은 질문도 이력에 남긴다 — 지우면 사용자의 요청이 사라지고 "계속" 이 엉뚱한 작업을
/// 잇는다(35차 BUG-011). `user,user` 로 쌓이면 서버가 거절하므로(QA BUG-001) 실패를 적은 답을 붙인다.
fn note_unanswered_request(history: &mut Vec<Value>, partial: &str, error: &str) {
    if !history.last().is_some_and(|m| m["role"] == "user") {
        return;
    }
    let reason: String = error.chars().take(200).collect();
    let note = format!("[응답을 받지 못했습니다: {reason}]\n위 요청은 처리되지 않았습니다.");
    let content = match partial.trim_end() {
        "" => note,
        partial => format!("{partial}\n\n{note}"),
    };
    history.push(json!({ "role": "assistant", "content": content }));
}

/// `--timeout <seconds>` 의 길이. 1초보다 짧은 값은 1초로 본다(HTTP 요청 한도와 같다).
fn request_budget(flag: Option<&str>) -> Option<Duration> {
    let seconds: f64 = flag?.trim().parse().ok()?;
    Duration::try_from_secs_f64(seconds.max(1.0)).ok()
}

/// 지연 도구 브리지의 대상 이름 — 내장 도구는 별칭을 받지만 MCP 이름은 글자 그대로여야 찾는다.
fn deferred_target_name(target: &str) -> String {
    if target.starts_with("mcp_") { target.to_string() } else { tools::normalize_tool_name(target) }
}

/// 지연 도구 브리지(`call_deferred_tool`, `tool_search` 의 `call`)로 부른 호출을 실제 대상으로 푼다.
pub(crate) fn bridged_call(orig: &crate::provider::ToolCall) -> Option<crate::provider::ToolCall> {
    let target = match orig.name.as_str() {
        "call_deferred_tool" => &orig.input["name"],
        "tool_search" => &orig.input["call"],
        _ => return None,
    };
    let target = target.as_str().unwrap_or("").trim();
    (!target.is_empty()).then(|| crate::provider::ToolCall {
        id: orig.id.clone(),
        name: deferred_target_name(target),
        input: orig.input.get("arguments").cloned().unwrap_or_else(|| json!({})),
    })
}

/// 과대한 도구 결과는 보관함에 넣고 머리·꼬리만 돌려준다.
/// 게이트가 원본을 보관함으로 보내고 앞·뒤 일부만 남긴 결과인가.
fn gate_truncated(display: &Value) -> bool {
    display.get("truncated").and_then(Value::as_bool) == Some(true) && display.get("artifactId").is_some()
}

fn gated_display(tool: &str, result: &Value, gate: &mut ToolOutputGate, enabled: bool, cwd: &Path) -> Value {
    let s = result.to_string();
    let limit = if enabled { gate.threshold_chars } else { 32_000 };
    // 한도는 문자 수 — 한글 같은 다바이트 글자가 바이트로 재어 잘리지 않게 한다 (plan/41 Q-02).
    if s.len() <= limit || s.chars().count() <= limit {
        return result.clone();
    }
    let gated = if enabled { gate.process(tool, &s) } else { ToolOutputGate::new(32_000).process(tool, &s) };
    if let Some(ref aid) = gated.artifact_id {
        let _ = crate::gate::ArtifactRepository::open(cwd).put(aid, &s);
    }
    gated.envelope
}

/// 아직 세션에 넣지 않은 메시지를 세션 옆에 적는다 — 강제 종료 뒤에도 실행한 도구가 이력에 남는다.
fn note_progress(session_file: &Path, history: &[Value], saved_cursor: usize) {
    let body = &history[leading_system_count(history)..];
    if body.len() > saved_cursor {
        crate::session::save_turn_progress(session_file, &body[saved_cursor..]);
    }
}

/// 흘러오는 답을 0.5초에 한 번 세션 옆에 적는다 (BUG-018).
struct PartialAnswer<'a> {
    session_file: &'a Path,
    text: String,
    written: Option<std::time::Instant>,
}

impl<'a> PartialAnswer<'a> {
    fn new(session_file: &'a Path) -> Self {
        PartialAnswer { session_file, text: String::new(), written: None }
    }

    fn push(&mut self, delta: &str) {
        self.text.push_str(delta);
        if self.written.map_or(true, |at| at.elapsed() >= Duration::from_millis(500)) {
            self.written = Some(std::time::Instant::now());
            crate::session::save_turn_partial(self.session_file, &self.text);
        }
    }
}

/// 기다리는 동안 보이는 진행 안내(하트비트) — plan/09 Phase 1.
///
/// **표시 전용**이다: 화면의 제자리 갱신 카드(`updateKey`)로만 나가고 history · journal · 세션 ·
/// 압축 · 되돌리기에는 들어가지 않으며, 타임아웃 값도 바꾸지 않는다. 첫 활동(조각·도구 출력)이
/// 오면 카드를 "완료"로 닫는다. 설정 `ui.waitHeartbeat`(기본 켬)로 끌 수 있다.
pub(crate) struct WaitBeat {
    interval: Duration,
    since: std::time::Instant,
    shown: bool,
    key: &'static str,
    label_ko: String,
    label_en: String,
    /// 첫 활동 뒤에 쓸 이름표 — 첫 토큰 전에만 맞는 설명(`reading_prompt`)을 답을 쓰는 동안까지 끌고 가지 않는다.
    after_first: Option<(String, String)>,
}

/// 이보다 긴 대화면 첫 토큰을 기다리는 이유(서버가 대화를 읽는 중)를 적는다.
const LONG_PROMPT_TOKENS: u64 = 30_000;

/// 기다리는 비동기 작업(도구 실행 등)에 대기 안내를 붙인다 — `fut` 가 끝날 때까지 `tick` 으로
/// 카드를 갱신하고, 끝나면 닫는다. 꺼져 있으면 `fut` 만 기다린다. 결과·타임아웃·중지에는 영향이 없다.
async fn with_wait_beat<F: std::future::Future>(
    fut: F,
    settings: &Settings,
    renderer: &mut WebviewRenderer,
    label_ko: String,
    label_en: String,
) -> F::Output {
    let Some(mut beat) = WaitBeat::from_settings(settings, "tool-wait", &label_ko, &label_en) else {
        return fut.await;
    };
    tokio::pin!(fut);
    let mut tick = tokio::time::interval(beat.tick_period());
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            out = &mut fut => {
                beat.activity(renderer);
                return out;
            }
            _ = tick.tick() => beat.tick(renderer),
        }
    }
}

impl WaitBeat {
    /// `key`: 카드 키(`model-wait` · `tool-wait`). 꺼져 있으면 `None`.
    pub(crate) fn from_settings(
        settings: &Settings,
        key: &'static str,
        label_ko: &str,
        label_en: &str,
    ) -> Option<Self> {
        if !settings.raw_bool("ui.waitHeartbeat", true) {
            return None;
        }
        let ms = settings.raw_u64("ui.waitHeartbeatIntervalMs", 10_000).clamp(100, 600_000);
        Some(WaitBeat {
            interval: Duration::from_millis(ms),
            since: std::time::Instant::now(),
            shown: false,
            key,
            label_ko: label_ko.to_string(),
            label_en: label_en.to_string(),
            after_first: None,
        })
    }

    /// 긴 대화를 보냈으면 첫 토큰까지는 "서버가 대화를 읽는 중" 이라고 말한다.
    fn reading_prompt(mut self, prompt_tokens: u64, compacted: bool) -> Self {
        if prompt_tokens < LONG_PROMPT_TOKENS {
            return self;
        }
        let tokens = approx_tokens(prompt_tokens);
        let (ko, en) = if compacted {
            (
                format!("대화를 압축해 서버가 처음부터 다시 읽는 중(약 {tokens} 토큰)"),
                format!("The conversation was compacted — the server is re-reading it (about {tokens} tokens)"),
            )
        } else {
            (format!("서버가 긴 대화(약 {tokens} 토큰)를 읽는 중"), format!("The server is reading a long conversation (about {tokens} tokens)"))
        };
        self.after_first = Some((std::mem::replace(&mut self.label_ko, ko), std::mem::replace(&mut self.label_en, en)));
        self
    }

    /// 검사 주기 — 간격보다 촘촘하게(최대 1초) 본다.
    pub(crate) fn tick_period(&self) -> Duration {
        self.interval.min(Duration::from_secs(1))
    }

    /// 대기가 `interval` 을 넘었으면 카드를 낸다/갱신한다.
    pub(crate) fn tick(&mut self, renderer: &mut WebviewRenderer) {
        let waited = self.since.elapsed();
        if waited < self.interval {
            return;
        }
        let secs = waited.as_secs();
        let title = crate::i18n::tr(
            &format!("{} — {secs}초 경과. 중지하려면 ■ 를 누르세요.", self.label_ko),
            &format!("{} — {secs}s elapsed. Press ■ to stop.", self.label_en),
        );
        self.shown = true;
        renderer.event(&crate::webview_protocol::make_progress(self.key, self.key, &title, "running", Some(self.key)));
    }

    /// 활동이 있었다 — 대기 시간을 다시 센다. 카드를 냈었다면 닫는다.
    pub(crate) fn activity(&mut self, renderer: &mut WebviewRenderer) {
        if self.shown {
            let secs = self.since.elapsed().as_secs();
            let title = crate::i18n::tr(
                &format!("{} — {secs}초 만에 이어졌습니다", self.label_ko),
                &format!("{} — resumed after {secs}s", self.label_en),
            );
            renderer.event(&crate::webview_protocol::make_progress(self.key, self.key, &title, "done", Some(self.key)));
            self.shown = false;
        }
        if let Some((ko, en)) = self.after_first.take() {
            self.label_ko = ko;
            self.label_en = en;
        }
        self.since = std::time::Instant::now();
    }
}

/// 이어 쓰기 응답의 머리가 직전 글의 꼬리와 겹치면(모델이 끊긴 줄을 처음부터 다시 쓴다) 겹친 부분을
/// **내보내기 전에** 걸러 낸다 — 최종 병합(`append_dedup_overlap`)과 같은 규칙(16~400자)이다.
/// 예전에는 조각이 그대로 나가 터미널 · 화면에 끊긴 줄이 두 번 보이고 최종 답만 정확했다 (plan/09 E-4).
///
/// 겹칠 가능성이 있는 동안만 머리 조각을 붙잡는다(대개 첫 몇 글자 안에 가능성이 사라진다).
struct OverlapHold {
    tail: Vec<char>,
    buf: Vec<char>,
    settled: bool,
}

impl OverlapHold {
    const MIN: usize = 16;
    const MAX: usize = 400;

    /// `acc`: 지금까지 쌓인 글. 겹칠 수 없을 만큼 짧으면 `None`.
    fn new(acc: &str) -> Option<Self> {
        let chars: Vec<char> = acc.chars().collect();
        if chars.len() < Self::MIN {
            return None;
        }
        let from = chars.len().saturating_sub(Self::MAX);
        Some(OverlapHold { tail: chars[from..].to_vec(), buf: Vec::new(), settled: false })
    }

    /// 조각을 받아 지금 내보낼 글을 돌려준다.
    fn feed(&mut self, delta: &str) -> String {
        if self.settled {
            return delta.to_string();
        }
        self.buf.extend(delta.chars());
        self.decide(false)
    }

    /// 응답이 끝났다 — 붙잡은 글을 정리해 내보낸다.
    fn finish(&mut self) -> String {
        if self.settled {
            return String::new();
        }
        self.decide(true)
    }

    fn decide(&mut self, last: bool) -> String {
        let (m, n) = (self.buf.len(), self.tail.len());
        // 이미 완결된 겹침 중 가장 긴 것.
        let best = (Self::MIN..=m.min(n)).rev().find(|&k| self.tail[n - k..] == self.buf[..k]).unwrap_or(0);
        // 더 긴 겹침이 될 여지: 꼬리의 어떤 접미 k(> m)가 지금까지 받은 글로 시작하는가.
        let alive = !last
            && m < Self::MAX
            && (m.max(Self::MIN - 1) + 1..=n).any(|k| self.tail[n - k..n - k + m] == self.buf[..m]);
        if alive {
            return String::new();
        }
        self.settled = true;
        self.buf.drain(..best);
        std::mem::take(&mut self.buf).into_iter().collect()
    }
}

/// 이어 쓰기 겹침 판정에 쓸 직전 글 — 도구 호출 앞의 말 뒤에는 병합이 빈 줄을 끼우므로 겹침이 없다.
fn overlap_source(turn_text: &str, segment_break: bool) -> Option<OverlapHold> {
    if segment_break {
        None
    } else {
        OverlapHold::new(turn_text)
    }
}

/// 글 조각 하나를 (겹침 판정을 거쳐) 부분 답 저장과 화면에 낸다.
fn emit_text_delta(
    overlap: &mut Option<OverlapHold>,
    delta: String,
    partial: Option<&mut PartialAnswer<'_>>,
    renderer: &mut WebviewRenderer,
) {
    let out = match overlap.as_mut() {
        Some(hold) => hold.feed(&delta),
        None => delta,
    };
    if out.is_empty() {
        return;
    }
    if let Some(p) = partial {
        p.push(&out);
    }
    renderer.event(&json!({ "type": "text-delta", "text": out }));
}

/// 붙잡아 둔 머리 글이 남아 있으면 정리해 낸다.
fn flush_text_hold(
    overlap: &mut Option<OverlapHold>,
    partial: Option<&mut PartialAnswer<'_>>,
    renderer: &mut WebviewRenderer,
) {
    let Some(hold) = overlap.as_mut() else { return };
    let out = hold.finish();
    if out.is_empty() {
        return;
    }
    if let Some(p) = partial {
        p.push(&out);
    }
    renderer.event(&json!({ "type": "text-delta", "text": out }));
}

/// 한 턴 받기 + 조각 실시간 전달 (L-03) + TTFT/경과 시간 계측 (C-5) + 스트리밍 중 조종 파일 중단 감시 (`R-02`).
///
/// 응답을 받는 **동안** 조각을 렌더러로 넘긴다 — provider 를 await 하는 동안
/// 채널을 함께 드레인하므로 `streamChunk` 가 응답 완료 전에 여러 번 나간다.
/// 반복 한도에 닿기 ITERATION_WARN_REMAINING 회 전에 사용자에게 알린다.
const ITERATION_WARN_REMAINING: u32 = 10;

/// 반복 한도에 닿았을 때의 마무리 한 턴 — 도구 없이 지금까지의 진행 상황을 정리하게 한다.
/// 실패하면(서버 오류·빈 답) `None` — 호출자는 기존처럼 그냥 멈춘다. 도구 호출은 모두 버린다.
async fn iteration_limit_wrap_up(
    provider: &crate::provider::Provider,
    history: &mut Vec<Value>,
    cancel_rx: &tokio::sync::watch::Receiver<bool>,
    cancel_tx: &tokio::sync::watch::Sender<bool>,
    control_file: &Path,
    renderer: &mut WebviewRenderer,
    session_file: &Path,
    limit: u32,
    budget: Option<Duration>,
) -> Option<(String, u64)> {
    // 안내문은 **이 요청에만** 싣는다 — 대화(`history`)와 세션에는 남기지 않는다. 남기면 "도구를 더 부를 수
    // 없다"는 지시가 다음 "이어서 진행"에도 따라붙고, 대화를 다시 열 때 사용자가 쓰지 않은 말풍선으로 보인다.
    let mut request = history.clone();
    if request.last().map(|m| m["role"] == "user").unwrap_or(false) {
        // user 가 연달아 가지 않게(엄격한 채팅 템플릿 서버) 빈 assistant 를 사이에 둔다 — 요청에만.
        request.push(json!({ "role": "assistant", "content": "" }));
    }
    request.push(json!({
        "role": "user",
        "content": format!(
            "[Iteration limit reached] This run used all {limit} allowed model replies, so no more tools can be called. \
Without calling any tool, write a short hand-off in the same language the user used: \
(1) what is done, (2) what remains, (3) the exact next step to take. \
The user will press Continue and the next run must resume from your summary instead of re-exploring."
        ),
    }));
    let call = stream_turn(
        provider,
        &request,
        &[],
        cancel_rx,
        Some(cancel_tx),
        Some(control_file),
        renderer,
        PartialAnswer::new(session_file),
        None,
        None,
        None,
    );
    let res = match budget {
        Some(limit) => tokio::time::timeout(limit, call).await.unwrap_or_else(|_| Err(anyhow::anyhow!("wrap-up exceeded --timeout"))),
        None => call.await,
    };
    match res {
        Ok((turn, _, _)) if !turn.text.trim().is_empty() => {
            history.push(json!({ "role": "assistant", "content": turn.text }));
            Some((turn.text.clone(), turn.output_tokens))
        }
        // 요청이 실패하거나 빈 답이면 대화는 그대로다.
        _ => None,
    }
}

async fn stream_turn(
    provider: &crate::provider::Provider,
    history: &[Value],
    tools_schema: &[Value],
    cancel_rx: &tokio::sync::watch::Receiver<bool>,
    cancel_tx: Option<&tokio::sync::watch::Sender<bool>>,
    control_file: Option<&Path>,
    renderer: &mut WebviewRenderer,
    mut partial: PartialAnswer<'_>,
    mut prefetch: Option<&mut StreamPrefetch<'_>>,
    mut beat: Option<WaitBeat>,
    mut overlap: Option<OverlapHold>,
) -> anyhow::Result<(crate::provider::Turn, Option<u64>, u64)> {
    let started = std::time::Instant::now();
    let mut first_token_ms: Option<u64> = None;
    renderer.begin_attempt();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<crate::provider::StreamEvent>();
    let fut = provider.chat_stream(history, tools_schema, cancel_rx, Some(&tx));
    // future 를 pinned 로 두고 &mut 으로 걸어야 한다 — select! 는 분기가 끝나면
    // 걸린 future 를 드롭하므로, 매 반복 새 future 를 만들면 요청이 끊긴다.
    tokio::pin!(fut);
    let mut abort_tick = tokio::time::interval(Duration::from_millis(250));
    abort_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let inbox_notify = control_file.and_then(crate::control::watcher_notify);
    let mut done: Option<crate::provider::Turn> = None;
    let mut beat_tick = tokio::time::interval(beat.as_ref().map_or(Duration::from_secs(1), WaitBeat::tick_period));
    beat_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            res = &mut fut => {
                if let Some(b) = beat.as_mut() {
                    b.activity(renderer);
                }
                match res {
                    Ok(turn) => done = Some(turn),
                    Err(e) => {
                        // 오류가 먼저 도착해도 이미 받은 글은 화면에 낸다 — 예전엔 마지막 조각이 버려져
                        // 끝까지 실패한 요청의 부분 답이 중간에서 잘려 보였다 (43차 QA).
                        while let Ok(ev) = rx.try_recv() {
                            if let crate::provider::StreamEvent::TextDelta(d) = ev {
                                emit_text_delta(&mut overlap, d, Some(&mut partial), renderer);
                            }
                        }
                        // 붙잡아 둔 머리 글도 화면에 낸다 (겹침 판정은 끝났다).
                        flush_text_hold(&mut overlap, Some(&mut partial), renderer);
                        return Err(e);
                    }
                }
                break;
            }
            _ = beat_tick.tick(), if beat.is_some() => {
                if let Some(b) = beat.as_mut() {
                    b.tick(renderer);
                }
            }
            Some(ev) = rx.recv() => {
                crate::startup_prof::mark("first_token");
                if first_token_ms.is_none() {
                    first_token_ms = Some(started.elapsed().as_millis() as u64);
                }
                if let Some(b) = beat.as_mut() {
                    b.activity(renderer);
                }
                match ev {
                    crate::provider::StreamEvent::TextDelta(d) => {
                        emit_text_delta(&mut overlap, d, Some(&mut partial), renderer);
                    }
                    crate::provider::StreamEvent::ReasoningDelta(d) => {
                        renderer.event(&json!({ "type": "reasoning-delta", "text": d }));
                    }
                    crate::provider::StreamEvent::ToolCallReady { index, call } => {
                        if let Some(pf) = prefetch.as_deref_mut() {
                            pf.offer(index, call);
                        }
                    }
                }
            }
            _ = async {
                if let Some(ref n) = inbox_notify {
                    n.notified().await;
                } else {
                    std::future::pending::<()>().await;
                }
            }, if control_file.is_some() && cancel_tx.is_some() && inbox_notify.is_some() => {
                if let (Some(cf), Some(ctx)) = (control_file, cancel_tx) {
                    if !*cancel_rx.borrow() && crate::control::has_pending_abort(cf) {
                        let _ = ctx.send(true);
                    }
                }
            }
            _ = abort_tick.tick(), if control_file.is_some() && cancel_tx.is_some() => {
                if let (Some(cf), Some(ctx)) = (control_file, cancel_tx) {
                    if !*cancel_rx.borrow() && crate::control::has_pending_abort(cf) {
                        let _ = ctx.send(true);
                    }
                }
            }
        }
    }
    let turn = done.expect("stream turn completes with a Turn");
    // 완결 직후 남은 조각을 전부 소진한다 (채널에 마지막 조각이 남을 수 있다).
    while let Ok(ev) = rx.try_recv() {
        crate::startup_prof::mark("first_token");
        if first_token_ms.is_none() {
            first_token_ms = Some(started.elapsed().as_millis() as u64);
        }
        match ev {
            crate::provider::StreamEvent::TextDelta(d) => {
                emit_text_delta(&mut overlap, d, None, renderer);
            }
            crate::provider::StreamEvent::ReasoningDelta(d) => {
                renderer.event(&json!({ "type": "reasoning-delta", "text": d }));
            }
            // 응답이 이미 끝났다 — 남은 호출은 기존 배치 경로가 실행한다.
            crate::provider::StreamEvent::ToolCallReady { .. } => {}
        }
    }
    flush_text_hold(&mut overlap, None, renderer);
    let elapsed_ms = started.elapsed().as_millis() as u64;
    Ok((turn, first_token_ms, elapsed_ms))
}

/// 모델이 직전 턴에서 도구 호출 없이 "다음 작업을 하겠다"고만 예고하고 멈췄는지 판정한다.
fn detect_unfinished_promise(text: &str) -> bool {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let Some(&last_line) = lines.last() else {
        return false;
    };
    let tail_window = if lines.len() >= 2 {
        format!("{} {}", lines[lines.len() - 2], last_line)
    } else {
        last_line.to_string()
    };
    let tail_lower = tail_window.to_ascii_lowercase();
    const DONE_MARKERS: &[&str] = &[
        "완료",
        "마쳤",
        "끝났",
        "말씀해 주세요",
        "말씀해주세요",
        "알려주세요",
        "done",
        "completed",
        "finished",
        "let me know",
        "feel free",
    ];
    if DONE_MARKERS
        .iter()
        .any(|m| tail_window.contains(m) || tail_lower.contains(m))
    {
        return false;
    }

    let cleaned_ko = last_line.trim_end_matches(|c: char| {
        matches!(c, '.' | ':' | '…' | '!') || c.is_whitespace()
    });
    const KO_PROMISE_SUFFIXES: &[&str] = &[
        "하겠습니다",
        "진행하겠습니다",
        "수정하겠습니다",
        "확인하겠습니다",
        "실행하겠습니다",
        "작성하겠습니다",
        "적용하겠습니다",
        "검증하겠습니다",
        "살펴보겠습니다",
        "분석하겠습니다",
        "처리하겠습니다",
        "구현하겠습니다",
        "보겠습니다",
    ];
    if KO_PROMISE_SUFFIXES.iter().any(|s| cleaned_ko.ends_with(s)) {
        return true;
    }

    let cleaned_en = last_line
        .trim_start_matches(|c: char| matches!(c, '-' | '*' | '•') || c.is_whitespace())
        .to_ascii_lowercase();
    const EN_PROMISE_PREFIXES: &[&str] = &[
        "let me ",
        "i will now ",
        "i'll now ",
        "next, i will ",
        "next, i'll ",
        "now i will ",
        "now i'll ",
        "i'm going to ",
    ];
    EN_PROMISE_PREFIXES
        .iter()
        .any(|p| cleaned_en.starts_with(p))
}

/// 완료 검증 실패 결과를 재시도 프롬프트에 넣기 쉽게 요약한다.
fn format_verification_failure(v: &crate::verify::VerifyOutcome) -> String {
    let mut parts = Vec::new();
    if let Some(cmds) = v.result["commands"].as_array() {
        for c in cmds {
            let exit = c["exitCode"].as_i64();
            let err = c["error"].as_str();
            if exit == Some(0) && err.is_none() {
                continue;
            }
            let cmd = c["command"].as_str().unwrap_or("?");
            let stdout: String = c["stdout"].as_str().unwrap_or("").chars().take(600).collect();
            let stderr: String = c["stderr"].as_str().unwrap_or("").chars().take(600).collect();
            let err_s = err.unwrap_or("");
            parts.push(format!(
                "$ {cmd} (exit={:?})\n{}{}{}",
                exit,
                if err_s.is_empty() { String::new() } else { format!("error: {err_s}\n") },
                if stderr.is_empty() { String::new() } else { format!("stderr: {stderr}\n") },
                if stdout.is_empty() { String::new() } else { format!("stdout: {stdout}") },
            ));
        }
    }
    if parts.is_empty() {
        v.message.clone()
    } else {
        parts.join("\n---\n")
    }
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

/// 훅·승인을 기다리는 동안 온 중지를 조종 inbox 에서 꺼낸다. 새 지시가 딸려 왔으면
/// 대기열 맨 앞에 넣고 `true` 를 돌려준다.
async fn consume_abort(
    control_file: &Path,
    queue: &mut crate::p16_admission::PromptQueue,
    aborted_text: &mut Option<String>,
    aborted_ids: &mut Option<Vec<String>>,
    cancel_tx: &tokio::sync::watch::Sender<bool>,
) -> bool {
    match drain_control(control_file, queue, aborted_text, aborted_ids, cancel_tx).await {
        ControlDrain::Aborted(text) if !text.trim().is_empty() => {
            let ids = aborted_ids.take().unwrap_or_default();
            *aborted_text = None;
            queue.enqueue_front_ids(&text, crate::p16_admission::QueuedPromptMode::Queue, None, false, ids);
            let _ = cancel_tx.send(false);
            true
        }
        _ => false,
    }
}

/// 시험 전용 — 터미널 조종 줄의 대본(표준 입력이 터미널이 아니면 실제 읽기는 늘 `None` 이다).
#[cfg(test)]
static TEST_STEER_LINES: std::sync::Mutex<Option<std::collections::VecDeque<String>>> = std::sync::Mutex::new(None);

/// 터미널 모드의 조종 한 줄 — 없으면 `None`.
fn read_terminal_steer() -> Option<String> {
    #[cfg(test)]
    if let Some(lines) = TEST_STEER_LINES.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        return lines.pop_front();
    }
    crate::tty::read_steer(Duration::from_millis(200))
}

/// 모델을 부르기 전에 끝난 지시도 대화에 남긴다(LOOP-5) — 남기지 않으면 다음 "계속"이 무엇을 잇는지 알 수 없다.
/// 지시와 답을 짝으로 넣어 역할이 번갈아 나온다.
fn record_unanswered_turn(history: &mut Vec<Value>, prompt: &str, reply: &str) {
    history.push(json!({ "role": "user", "content": prompt }));
    history.push(json!({ "role": "assistant", "content": reply }));
}

/// 완료 검증 — 명령 하나가 최대 10분이라 중지(조종 파일 · `cancel`)를 들으며 돌린다(LOOP-2).
async fn verify_listening(
    verifier: &crate::verify::CompletionVerifier,
    cwd: &Path,
    control_file: &Path,
    cancel_tx: &tokio::sync::watch::Sender<bool>,
) -> crate::verify::VerifyOutcome {
    let _watch = AbortWatch::spawn(control_file, cancel_tx);
    let (verifier, cwd, file, cancel) = (verifier.clone(), cwd.to_path_buf(), control_file.to_path_buf(), cancel_tx.subscribe());
    let outcome = tokio::task::spawn_blocking(move || verifier.verify_cancellable(&cwd, Some(&file), Some(&cancel)))
        .await
        .unwrap_or_else(|e| crate::verify::VerifyOutcome {
            ran: true,
            ok: false,
            message: format!("verification worker panicked: {e}"),
            result: json!({}),
        });
    // 명령 실행기도 조종 파일을 본다 — 감시보다 먼저 중지를 보고 명령을 끊으면 신호가 안 켜진 채 끝난다.
    if control::has_pending_abort(control_file) {
        let _ = cancel_tx.send(true);
    }
    outcome
}

/// 턴이 끝난 뒤 남은 **중지 신호 파일만** 조종 inbox 에서 꺼낸다 — 후속 지시 · 종료 메시지는 그대로 두어
/// 유휴 루프가 읽는다. 중지에 새 지시가 딸려 왔으면 대기열 맨 앞에 넣고 `true`.
fn take_leftover_abort(control_file: &Path, queue: &mut crate::p16_admission::PromptQueue) -> bool {
    use crate::p16_admission::{parse_control_prompts, QueuedPromptMode};
    let mut follow_up = false;
    for file in control::pending_message_files(control_file) {
        let is_abort = std::fs::read_to_string(&file)
            .ok()
            .and_then(|raw| serde_json::from_str::<Value>(raw.trim_start_matches('\u{feff}')).ok())
            .is_some_and(|v| parse_control_prompts(&v).iter().any(|p| p.mode == QueuedPromptMode::AbortRedirect));
        if !is_abort {
            continue;
        }
        let Some(msg) = take_message(&file) else { continue };
        for p in parse_control_prompts(&msg).into_iter().filter(|p| !p.text.trim().is_empty()) {
            if p.mode == QueuedPromptMode::AbortRedirect {
                queue.enqueue_front_ids(&p.text, QueuedPromptMode::Queue, p.model, p.skip_keyword_gate, p.client_ids);
            } else {
                queue.enqueue_ids(&p.text, p.mode, p.model, p.skip_keyword_gate, p.client_ids);
            }
            follow_up = true;
        }
    }
    follow_up
}

/// 떠 있는 스킬 MCP 서버의 도구를 일반 MCP 도구처럼 등록한다 — 삭제된 스킬은 정리하고
/// `tools/list_changed` 재조회는 전역 락 밖(`spawn_blocking`)에서 중지 신호와 경합한다(P1-16).
async fn skill_mcp_bridge_async(
    executor: &mut tools::ToolExecutor,
    cwd: &Path,
    settings: &Settings,
    mcp_defs: &[Value],
    cancel_rx: &tokio::sync::watch::Receiver<bool>,
) -> (Vec<Value>, std::collections::HashMap<String, (String, String)>) {
    use crate::p15_mcp_skill::{shared_manager, BRIDGE_SERVER};
    let (mut defs, mut routes) = (Vec::new(), std::collections::HashMap::new());
    // 떠 있는 서버가 없으면 스킬 파일을 읽지 않는다.
    if !shared_manager().lock().unwrap_or_else(|e| e.into_inner()).any_running() {
        return (defs, routes);
    }
    let index = tools::build_active_skill_index_cached(cwd, Some(settings));
    let changed = {
        let mut mgr = shared_manager().lock().unwrap_or_else(|e| e.into_inner());
        mgr.sync_from_index(&index);
        mgr.take_tools_changed_clients()
    };
    if !changed.is_empty() {
        let pending: Vec<_> = changed.iter().map(|(_, c)| c.clone()).collect();
        let job = tokio::task::spawn_blocking(move || {
            changed
                .into_iter()
                .map(|(skill, client)| {
                    let res = client.list_changed_tools();
                    (skill, client, res)
                })
                .collect::<Vec<_>>()
        });
        let mut rx = cancel_rx.clone();
        let results = tokio::select! {
            joined = job => joined.unwrap_or_default(),
            _ = async {
                if rx.wait_for(|v| *v).await.is_err() {
                    std::future::pending::<()>().await;
                }
            } => {
                // 지운 표시를 되돌린다 — 안 그러면 서버가 다시 알릴 때까지 옛 목록을 쓴다.
                pending.iter().for_each(|c| c.mark_tools_changed());
                Vec::new()
            }
        };
        if !results.is_empty() {
            let mut mgr = shared_manager().lock().unwrap_or_else(|e| e.into_inner());
            for (skill, client, res) in results {
                if let Ok(tools) = res {
                    mgr.apply_refreshed_tools(&skill, &client, tools);
                }
            }
        }
    }
    let (tools, targets) = {
        let mgr = shared_manager().lock().unwrap_or_else(|e| e.into_inner());
        mgr.bridge_tools(&index)
    };
    for ((name, tool), target) in skill_bridge_names(mcp_defs, &tools).into_iter().zip(&tools).zip(targets) {
        executor.register_mcp_tool(&name, BRIDGE_SERVER, tool);
        defs.push(crate::mcp::bridge_definition_named(&name, &format!("skill:{}", target.0), tool));
        routes.insert(name, target);
    }
    (defs, routes)
}

/// 스킬 MCP 도구를 모델에 광고할 이름 — 설정한 MCP 서버의 도구와 겹치면 번호를 붙인다.
/// 도구 등록과 `skill_mcp_start` 결과의 `callAs` 가 같은 계산을 쓴다.
fn skill_bridge_names(mcp_defs: &[Value], tools: &[Value]) -> Vec<String> {
    let taken = |n: &str| mcp_defs.iter().any(|d| d["function"]["name"] == n);
    crate::mcp::bridge_tool_names_avoiding(taken, crate::p15_mcp_skill::BRIDGE_SERVER, tools)
}

type McpRoutes = std::collections::HashMap<String, (String, Value)>;

fn add_mcp_server_tools(executor: &mut tools::ToolExecutor, defs: &mut Vec<Value>, routes: &mut McpRoutes, server: &str, tools: &[Value]) {
    // 같은 서버 안이든 서버 사이든 이름이 겹치면 번호로 구분한다(BUG-105).
    let names = crate::mcp::bridge_tool_names_avoiding(|n| routes.contains_key(n), server, tools);
    for (name, tool) in names.into_iter().zip(tools) {
        defs.push(crate::mcp::bridge_definition_named(&name, server, tool));
        executor.register_mcp_tool(&name, server, tool);
        routes.insert(name, (server.to_string(), tool.clone()));
    }
}

fn remove_mcp_server_tools(executor: &mut tools::ToolExecutor, defs: &mut Vec<Value>, routes: &mut McpRoutes, server: &str) {
    let removed: Vec<String> = routes
        .iter()
        .filter(|(_, (owner, _))| owner == server)
        .map(|(k, _)| k.clone())
        .collect();
    for name in &removed {
        executor.unregister_mcp_tool(name);
    }
    routes.retain(|_, (owner, _)| owner != server);
    defs.retain(|d| d["function"]["name"].as_str().is_some_and(|name| routes.contains_key(name)));
}

/// `/<스킬 이름> 인자` — 내장 명령·사용자 명령이 아니면 같은 이름의 스킬 본문으로 전개한다.
fn expand_skill_command(prompt: &str, cwd: &Path, settings: &Settings) -> Option<(String, String)> {
    let rest = prompt.trim().strip_prefix('/')?;
    let (token, args) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    if token.is_empty() || crate::slash::SlashCommandRegistry::new().parse_with_objective(prompt).is_some() {
        return None;
    }
    let index = tools::build_active_skill_index_cached(cwd, Some(settings));
    let skill = index.list().iter().find(|s| s.name.eq_ignore_ascii_case(token))?;
    let body = crate::claude_compat::fill_command_arguments(&skill.body, args.trim());
    let folder = Path::new(&skill.path).parent().filter(|_| Path::new(&skill.path).is_file());
    let expanded = match folder {
        Some(folder) => format!("Base directory for this skill: {}\n\n{body}", folder.display()),
        None => body,
    };
    Some((skill.name.clone(), expanded))
}

/// MCP 서버 하나에 접속한다. 중지를 누르면 서버의 응답을 기다리지 않고 `McpError::Aborted` 를 돌려준다.
async fn connect_mcp(
    mut manager: McpManager,
    name: &str,
    cwd: &Path,
    control_file: &Path,
    cancel_tx: &tokio::sync::watch::Sender<bool>,
) -> (McpManager, Result<(), crate::mcp::McpError>) {
    let cfg = match manager.begin_connect(name) {
        Ok(Some(cfg)) => cfg,
        Ok(None) => return (manager, Ok(())),
        Err(e) => return (manager, Err(e)),
    };
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (tx, mut rx) = tokio::sync::oneshot::channel();
    // 런타임의 블로킹 작업이 아니라 따로 띄운 스레드다 — 중지한 뒤 프로세스가 끝날 때 기다리지 않는다.
    std::thread::spawn({
        let (name, cwd, stop) = (name.to_string(), cwd.to_path_buf(), stop.clone());
        move || {
            let mut lifecycle = crate::mcp::McpLifecycle::new(&name);
            let result = lifecycle.connect_abortable(&cfg, &cwd, &stop);
            let _ = tx.send((lifecycle, result));
        }
    });
    let _watch = AbortWatch::spawn(control_file, cancel_tx);
    let mut cancelled = cancel_tx.subscribe();
    tokio::select! {
        done = &mut rx => {
            let result = match done {
                Ok((lifecycle, result)) => {
                    manager.finish_connect(name, lifecycle);
                    result
                }
                Err(_) => Err(crate::mcp::McpError::Transport("mcp connect thread ended without a result".into())),
            };
            (manager, result)
        }
        _ = cancelled.wait_for(|stopped| *stopped) => {
            stop.store(true, std::sync::atomic::Ordering::SeqCst);
            // 깨울 수 있는 전송(stdio)은 곧 끝난다 — 서버 프로세스를 정리할 틈만 준다.
            let _ = tokio::time::timeout(Duration::from_millis(500), &mut rx).await;
            (manager, Err(crate::mcp::McpError::Aborted))
        }
    }
}

/// 한꺼번에 접속할 때의 상한 — 프로세스를 띄우는 서버는 몰아 띄우지 않는다.
const MCP_PARALLEL_STDIO: usize = 3;
const MCP_PARALLEL_HTTP: usize = 16;

/// 여러 MCP 서버를 함께 접속한다. 결과는 요청한 순서이고, 중지하면 끝나지 않은 서버는 `Aborted`.
async fn connect_mcp_many(
    mut manager: McpManager,
    names: &[String],
    cwd: &Path,
    control_file: &Path,
    cancel_tx: &tokio::sync::watch::Sender<bool>,
) -> (McpManager, Vec<(String, Result<(), crate::mcp::McpError>, Duration)>) {
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stdio = std::sync::Arc::new(tokio::sync::Semaphore::new(MCP_PARALLEL_STDIO));
    let http = std::sync::Arc::new(tokio::sync::Semaphore::new(MCP_PARALLEL_HTTP));
    let mut results: Vec<Option<(Result<(), crate::mcp::McpError>, Duration)>> = names.iter().map(|_| None).collect();
    let mut tasks = tokio::task::JoinSet::new();
    for (at, name) in names.iter().enumerate() {
        let cfg = match manager.begin_connect(name) {
            Ok(Some(cfg)) => cfg,
            Ok(None) => {
                results[at] = Some((Ok(()), Duration::ZERO));
                continue;
            }
            Err(e) => {
                results[at] = Some((Err(e), Duration::ZERO));
                continue;
            }
        };
        let slots = if cfg.url.trim().is_empty() { stdio.clone() } else { http.clone() };
        let (name, cwd, stop) = (name.clone(), cwd.to_path_buf(), stop.clone());
        tasks.spawn(async move {
            let _slot = slots.acquire_owned().await.ok();
            let started = std::time::Instant::now();
            let (tx, rx) = tokio::sync::oneshot::channel();
            // 런타임의 블로킹 작업이 아니라 따로 띄운 스레드다 — 중지한 뒤 프로세스가 끝날 때 기다리지 않는다.
            std::thread::spawn(move || {
                let mut lifecycle = crate::mcp::McpLifecycle::new(&name);
                let result = lifecycle.connect_abortable(&cfg, &cwd, &stop);
                let _ = tx.send((lifecycle, result));
            });
            (at, rx.await.ok(), started.elapsed())
        });
    }
    let _watch = AbortWatch::spawn(control_file, cancel_tx);
    let mut cancelled = cancel_tx.subscribe();
    let mut finish = |manager: &mut McpManager, done: (usize, Option<(crate::mcp::McpLifecycle, Result<(), crate::mcp::McpError>)>, Duration)| {
        let (at, outcome, elapsed) = done;
        let result = match outcome {
            Some((lifecycle, result)) => {
                manager.finish_connect(&names[at], lifecycle);
                result
            }
            None => Err(crate::mcp::McpError::Transport("mcp connect thread ended without a result".into())),
        };
        results[at] = Some((result, elapsed));
    };
    loop {
        tokio::select! {
            done = tasks.join_next() => match done {
                Some(Ok(done)) => finish(&mut manager, done),
                Some(Err(_)) => {}
                None => break,
            },
            _ = cancelled.wait_for(|stopped| *stopped) => {
                stop.store(true, std::sync::atomic::Ordering::SeqCst);
                // 깨울 수 있는 전송(stdio)은 곧 끝난다 — 서버 프로세스를 정리할 틈만 준다.
                let _ = tokio::time::timeout(Duration::from_millis(500), async {
                    while tasks.join_next().await.is_some() {}
                })
                .await;
                break;
            }
        }
    }
    let results = names
        .iter()
        .cloned()
        .zip(results)
        .map(|(name, done)| {
            let (result, elapsed) = done.unwrap_or((Err(crate::mcp::McpError::Aborted), Duration::ZERO));
            (name, result, elapsed)
        })
        .collect();
    (manager, results)
}

/// 부를 수 없는 MCP 도구 — 설정한 서버의 이름 꼴이면 그 서버가 준비되지 않은 것이고, 아니면 이름이
/// 틀린 것이라 쓸 수 있는 이름을 알려 준다.
fn missing_mcp_tool<'a>(called: &str, servers: impl Iterator<Item = &'a str>, definitions: &[Value]) -> String {
    for server in servers {
        if called.starts_with(&format!("mcp_{}_", crate::mcp::mcp_name_slug(server))) {
            return format!("mcp server not ready: {server}");
        }
    }
    let known: Vec<&str> = definitions
        .iter()
        .filter_map(|d| d["function"]["name"].as_str().or_else(|| d["name"].as_str()))
        .collect();
    if known.is_empty() {
        format!("unknown MCP tool '{called}': no MCP tools are available")
    } else {
        format!("unknown MCP tool '{called}'. Available MCP tools: {}", known.join(", "))
    }
}

fn log_start_settings(settings: &Settings) -> Value {
    json!({
        "engine": settings.engine.as_str(),
        "model": settings.model,
        "mode": settings.mode.as_str(),
        "permissionMode": settings.permission_mode.as_str(),
        "maxIterations": settings.max_iterations,
    })
}

fn push_or_merge_user_message(history: &mut Vec<Value>, text: String) {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return;
    }
    if let Some(last) = history.last_mut().filter(|m| m["role"] == "user") {
        if let Some(arr) = last["content"].as_array_mut() {
            arr.push(json!({ "type": "text", "text": format!("\n\n{trimmed}") }));
            return;
        }
        let prev = last["content"].as_str().unwrap_or("").trim_end();
        let merged = if prev.is_empty() {
            trimmed.to_string()
        } else {
            format!("{prev}\n\n{trimmed}")
        };
        last["content"] = json!(merged);
    } else {
        history.push(json!({ "role": "user", "content": trimmed }));
    }
}

/// 순서와 무관한 지문 — 개수가 같아도 내용이 바뀌면 달라진다(plan2 P2-9).
fn names_digest(items: impl Iterator<Item = String>) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut items: Vec<String> = items.collect();
    items.sort();
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    items.hash(&mut hasher);
    hasher.finish()
}

/// 도구 스키마 캐시 키 — 이 중 하나라도 바뀌면 도구 목록을 다시 만든다.
/// (가시성, 유효 창, MCP·플러그인 도구 지문, 자동 라우팅 도구 유무, 해금한 도구 지문, 데스크톱 도구 수)
type ToolsSchemaKey = (u8, u32, u64, bool, u64, usize);

fn tools_schema_key(
    vis_tag: u8,
    effective_window: u32,
    mcp_digest: u64,
    auto_routing: bool,
    unlocked_digest: u64,
    desktop_len: usize,
) -> ToolsSchemaKey {
    (vis_tag, effective_window, mcp_digest, auto_routing, unlocked_digest, desktop_len)
}

/// MCP 도구가 돌려준 이미지를 모델에 보일지 (plan_skydive P4-3).
///
/// 기본은 꺼짐(`mcp.passImages`) — 켜는 것이 곧 "이 도구의 그림을 모델 서버로 보낸다"는 동의다
/// (RUN 모드에서는 MCP 호출에 승인 카드가 없다). 켜도 비전 전송 판정(`visionInput`)을 통과하지 못하면
/// 이미지를 보관소에 넣지 않는다 — 원격 서버로 표지 문자열이 글자 그대로 나가는 것도 막는다.
fn mcp_image_policy(settings: &Settings) -> crate::mcp::ImagePolicy {
    // 설정 편집기가 저장하는 이름(`integrations.mcp.*`)이 정본이고, 짧은 `mcp.passImages` 도 받는다.
    if !settings.raw_bool("integrations.mcp.passImages", settings.raw_bool("mcp.passImages", false)) {
        return crate::mcp::ImagePolicy::off();
    }
    if !crate::p12_auth::should_send_images(&settings.raw["visionInput"], &settings.base_url) {
        return crate::mcp::ImagePolicy {
            limits: None,
            withheld: Some("this server does not receive images; see the visionInput setting"),
        };
    }
    crate::mcp::ImagePolicy::pass(crate::image_sniff::ImageLimits::default())
}

/// 도구 이미지 → 보관소 + 표지 (plan_skydive P0). 표지는 그 턴의 도구 결과가 모두 쌓인 뒤
/// 하나의 user 메시지로 병합된다(`deferred_context`).
fn stage_tool_images(images: Vec<tools::ToolImage>, deferred: &mut Vec<String>) {
    for image in images {
        let (w, h) = (image.width, image.height);
        let id = crate::desktop::image_store::put(image.mime, image.b64, w, h);
        use crate::desktop::image_store::{marker, tool_marker, MarkerKind};
        match (image.kind, deferred.last_mut()) {
            // 연속 화면은 앞 장에 `+` 로 잇는다.
            (MarkerKind::Sequence, Some(last)) => {
                last.push('+');
                last.push_str(&marker(&id, w, h));
            }
            (MarkerKind::Screenshot | MarkerKind::Sequence, _) => deferred.push(marker(&id, w, h)),
            (MarkerKind::ToolImage, _) => deferred.push(tool_marker(&id, w, h)),
        }
    }
}

/// 대상 파일을 미리 알 수 없는 쓰기 도구 — 셸처럼 작업 폴더 상태를 찍어 두고 실행 뒤 달라진 파일을 기록한다(Q-17).
/// `ast_grep_replace` 는 `paths` 를 생략하면 작업 폴더 전체를, 폴더를 주면 그 아래 모든 파일을 바꾼다.
/// 입력의 경로를 파일 하나씩의 스냅샷으로 쓰면 빈 목록이거나 폴더를 읽다 `unreadable` 로 남아 `/undo` 가 막혔다.
fn undo_uses_workspace_snapshot(name: &str) -> bool {
    tools::normalize_tool_name(name) == "ast_grep_replace"
}

/// 실행 전에 파일 단위로 before 스냅샷을 남길 경로 — 작업 폴더 스냅샷을 쓰는 도구는 비운다.
fn undo_target_paths(name: &str, input: &Value) -> Vec<String> {
    if is_undo_tracked_tool(name) && !undo_uses_workspace_snapshot(name) {
        crate::permissions::write_targets_of(input)
    } else {
        Vec::new()
    }
}

fn is_undo_tracked_tool(name: &str) -> bool {
    matches!(
        tools::normalize_tool_name(name).as_str(),
        "write_file"
            | "edit_file"
            | "patch_file"
            | "excel_create"
            | "excel_edit_cells"
            | "ppt_create"
            | "docx_create"
            | "pdf_create"
            | "image_create"
            | "ast_grep_replace"
    )
}

/// 파일을 바꿨을 수 있는 도구인가 — 시간 초과로 막았던 셸 명령을 다시 실행할 수 있게 한다.
fn changes_files(name: &str) -> bool {
    is_undo_tracked_tool(name) || tools::normalize_tool_name(name) == "apply_agent_merge"
}

fn close_remaining_subagent_cards(
    prefetched: std::collections::HashMap<usize, crate::agent_manager::SubAgentResult>,
    renderer: &mut WebviewRenderer,
) {
    let msg = crate::i18n::tr("사용자가 실행을 중지했습니다.", "Run was stopped by the user.");
    for (_, res) in prefetched {
        renderer.event(&json!({
            "type": "agentStatus",
            "agentId": res.agent_id,
            "name": res.name,
            "stage": "AUTO",
            "status": "error",
            "message": msg,
        }));
    }
}

/// 중단된 응답으로 기록에 남길 글.
fn aborted_partial(turn_text: &str) -> String {
    if turn_text.trim().is_empty() {
        "[중단됨]".to_string()
    } else {
        format!("{turn_text}\n\n[중단됨]")
    }
}

/// 데몬/CLI 가 띄운 로컬 A2A 서버와, 설정이 바뀌었을 때 그 자리에서 바꿔 끼울 수 있는 공유 값들(Z-02).
/// 데스크톱의 `LocalA2aInner`(`live_cfg`/`live_token`/`cards`)와 같은 구조다.
struct DaemonA2aServer {
    addr: std::net::SocketAddr,
    handle: tokio::task::JoinHandle<()>,
    /// 요청 때마다 읽는 현재 설정(런타임 설정이 반영된 것).
    live_cfg: std::sync::Arc<std::sync::Mutex<crate::agent_manager::AgentsConfig>>,
    cards: std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, crate::a2a::AgentCard>>>,
    default_card: std::sync::Arc<std::sync::Mutex<crate::a2a::AgentCard>>,
    token: std::sync::Arc<std::sync::Mutex<Option<String>>>,
}

/// 서버 안내 · 경고를 낼 때 쓰는 동기화 결과.
enum DaemonA2aSync {
    /// 새로 띄웠다.
    Started(std::net::SocketAddr),
    /// 띄우려다 실패했다 — 같은 (포트, 사유)로 이미 알렸으면 `notify=false`.
    Failed { error: String, notify: bool },
    /// 바뀐 것 없음 · 설정만 바꿔 끼움 · 껐음.
    Quiet,
}

/// Agent Card 와 기본 카드를 만든다 — 카드 변환이 실패하면 빈 카드 맵으로 서버를 띄우지 않는다(M-13).
fn build_local_a2a_cards(
    cfg: &crate::agent_manager::AgentsConfig,
) -> anyhow::Result<(std::collections::HashMap<String, crate::a2a::AgentCard>, crate::a2a::AgentCard)> {
    let cards_val = crate::agent_manager::build_all_agent_cards(cfg);
    // M-13(plan/17): 카드 변환이 실패하면 빈 카드 맵으로 서버를 띄우지 않는다 — 모든 `/agents/<id>/…` 가 원인 모를 404 가 된다.
    let cards_map: std::collections::HashMap<String, crate::a2a::AgentCard> = serde_json::from_value(cards_val)
        .map_err(|e| anyhow::anyhow!("local A2A server not started: could not build the Agent Cards ({e})"))?;
    let main_card = cards_map.get(&cfg.main_agent.id).cloned().unwrap_or_default();
    Ok((cards_map, main_card))
}

/// `require_token` 이 켜져 있을 때 쓸 토큰 — 저장된 값이 있으면 그것, 없으면 새로 만들어 저장한다. 꺼져 있으면 `None`.
fn local_a2a_token(cfg: &crate::agent_manager::AgentsConfig, cwd: &Path) -> Option<String> {
    if !cfg.a2a.require_token {
        return None;
    }
    let mut store = crate::config::SecretStore::load(cwd);
    const A2A_LOCAL_TOKEN_KEY: &str = "a2a-local-token";
    match store.get(A2A_LOCAL_TOKEN_KEY).filter(|s| !s.trim().is_empty()) {
        Some(existing) => Some(existing),
        None => {
            let fresh = uuid::Uuid::new_v4().simple().to_string();
            store.set(A2A_LOCAL_TOKEN_KEY, &fresh);
            // M-13: 저장에 실패해도 이번 실행은 이 토큰으로 간다(화면에 알린 값과 같다) — 다만 다시 켜면 토큰이 바뀐다는 것을 알린다.
            if let Err(e) = store.save(cwd) {
                eprintln!("[a2a] could not save the local A2A token ({e}); it will change the next time the server starts");
            }
            Some(fresh)
        }
    }
}

/// 전체점검 QA(2026-12-04): CLI/데몬 경로에서 `agents_config.json`의 로컬 A2A 서버를 실제로
/// 띄운다 — 데스크톱의 `sync_local_a2a_server`(desktop/src/main.rs)와 같은 핸들러 로직
/// (서브에이전트로 위임, 아니면 메인 에이전트 이름으로 에코)을 쓴다. 토큰은 데스크톱과 같은
/// `SecretStore` 키(`a2a-local-token`)를 공유 — 어느 호스트로 켜든 같은 토큰이 유지된다.
async fn start_local_a2a_server(
    cfg: &crate::agent_manager::AgentsConfig,
    settings: &Settings,
    cwd: &Path,
) -> anyhow::Result<DaemonA2aServer> {
    // REL-H06: 로컬 A2A 핸들러도 런타임 설정(공유 API 키·기본 모델 등)을 반영한 설정을 사용한다.
    let mut cfg_owned = cfg.clone();
    cfg_owned.apply_runtime_settings(settings, cwd);
    let (cards_map, main_card) = build_local_a2a_cards(&cfg_owned)?;
    let token = local_a2a_token(&cfg_owned, cwd);

    let store = crate::a2a::A2aTaskStore::new();
    let store_h = store.clone();
    let cwd_owned = cwd.to_path_buf();
    let desired_port = cfg.a2a.local_server_port.clamp(1024, 65535);
    let live_cfg = std::sync::Arc::new(std::sync::Mutex::new(cfg_owned));
    let live_h = live_cfg.clone();
    // Z-02: 요청마다 현재 설정을 읽는다 — 설정을 바꿔도 서버를 다시 띄우지 않고 반영된다.
    let handler: crate::a2a::A2aMessageHandler = std::sync::Arc::new(move |agent_id, req| {
        let st = store_h.clone();
        let cfg_now = live_h.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let ws_now = cwd_owned.clone();
        Box::pin(crate::agent_manager::handle_local_a2a_message(st, cfg_now, ws_now, agent_id, req))
    });

    let cards = std::sync::Arc::new(std::sync::Mutex::new(cards_map));
    let default_card = std::sync::Arc::new(std::sync::Mutex::new(main_card));
    let token = std::sync::Arc::new(std::sync::Mutex::new(token));
    let (addr, handle) = crate::a2a::A2aHttpServer::bind(
        &format!("127.0.0.1:{desired_port}"),
        cards.clone(),
        default_card.clone(),
        store,
        handler,
        token.clone(),
    )
    .await?;
    Ok(DaemonA2aServer { addr, handle, live_cfg, cards, default_card, token })
}

/// Z-02: 프롬프트마다 로컬 A2A 서버를 현재 설정에 맞춘다 — 꺼졌으면 닫고, 같은 포트면 설정·카드·토큰만 바꿔 끼우고, 포트가 달라졌거나
/// 없으면 띄운다. `wanted` 는 승인을 통과했고 서버 사용이 켜진 설정(없으면 서버가 있어선 안 된다).
/// 띄우기에 실패하면 같은 (포트, 사유)로는 한 번만 알린다(`failed_memo`) — 포트가 계속 점유돼 있어도 프롬프트마다 경고하지 않는다.
async fn sync_daemon_a2a_server(
    server: &mut Option<DaemonA2aServer>,
    failed_memo: &mut Option<(u16, String)>,
    wanted: Option<&crate::agent_manager::AgentsConfig>,
    settings: &Settings,
    cwd: &Path,
) -> DaemonA2aSync {
    let Some(cfg) = wanted else {
        if let Some(old) = server.take() {
            old.handle.abort();
        }
        *failed_memo = None;
        return DaemonA2aSync::Quiet;
    };
    let desired_port = cfg.a2a.local_server_port.clamp(1024, 65535);
    if let Some(cur) = server.as_ref() {
        if cur.addr.port() == desired_port && !cur.handle.is_finished() {
            let mut cfg_owned = cfg.clone();
            cfg_owned.apply_runtime_settings(settings, cwd);
            // 카드를 못 만들면 낡은 카드를 그대로 두고 경고만 남긴다(서버를 닫지 않는다).
            match build_local_a2a_cards(&cfg_owned) {
                Ok((cards_map, main_card)) => {
                    *cur.cards.lock().unwrap_or_else(|e| e.into_inner()) = cards_map;
                    *cur.default_card.lock().unwrap_or_else(|e| e.into_inner()) = main_card;
                    *cur.token.lock().unwrap_or_else(|e| e.into_inner()) = local_a2a_token(&cfg_owned, cwd);
                    *cur.live_cfg.lock().unwrap_or_else(|e| e.into_inner()) = cfg_owned;
                }
                Err(e) => eprintln!("[a2a] local A2A server keeps its previous settings: {e}"),
            }
            return DaemonA2aSync::Quiet;
        }
    }
    // 포트가 바뀌었거나 서버가 스스로 끝났다 — 닫고 새로 띄운다.
    if let Some(old) = server.take() {
        old.handle.abort();
    }
    match start_local_a2a_server(cfg, settings, cwd).await {
        Ok(new) => {
            let addr = new.addr;
            *server = Some(new);
            *failed_memo = None;
            DaemonA2aSync::Started(addr)
        }
        Err(e) => {
            let error = e.to_string();
            let notify = failed_memo.as_ref() != Some(&(desired_port, error.clone()));
            *failed_memo = Some((desired_port, error.clone()));
            DaemonA2aSync::Failed { error, notify }
        }
    }
}

/// 훅 · 작업 폴더 MCP 서버의 승인에 쓰는 실행 환경.
fn gate_context<'a>(
    settings: &Settings,
    args: &crate::args::CliArgs,
    cwd: &'a Path,
    control_file: &'a Path,
) -> crate::exec_gate::GateContext<'a> {
    let en = crate::i18n::tr("k", "e") == "e";
    let restricted = if settings.permission_mode == crate::config::PermissionMode::ReadOnly {
        Some(if en { "read-only mode" } else { "읽기 전용 모드" })
    } else if settings.mode == crate::config::RunMode::Plan {
        Some(if en { "plan mode" } else { "계획 모드" })
    } else {
        None
    };
    crate::exec_gate::GateContext {
        workspace: cwd,
        control_file,
        terminal: args.terminal,
        host_control: has_host_control(args),
        timeout_ms: settings.interactive_control_timeout_ms,
        restricted,
        hide_hook_notices: settings.raw_bool("ui.hideHookNotices", true),
    }
}

/// 지금 시작하려던 지시(다음 `next_prompt` 가 꺼낼 것)의 대기열 id. 승인 대기 중에 중지되면 이것만 버려야
/// 그 사이 온 새 지시가 남는다 — 중지 뒤에 `next_prompt` 를 부르면 새 지시까지 묶여 함께 버려진다.
fn about_to_run(queue: &crate::p16_admission::PromptQueue) -> Vec<String> {
    let mut rest = queue.clone();
    let _ = next_prompt(&mut rest);
    queue.pending().iter().filter(|p| rest.pending().iter().all(|r| r.id != p.id)).map(|p| p.id.clone()).collect()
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
/// RC-3: inbox 다음에 `--queue-control-file` 경로 자체도 같은 규칙으로 한 번 읽고 지운다.
pub(crate) fn read_inbox(control_file: &Path) -> Vec<Value> {
    let files = control::pending_message_files(control_file);
    let mut out = Vec::new();
    for f in files {
        if let Some(msg) = take_message(&f) {
            // 어느 읽기 경로가 꺼내든 종료 요청은 남긴다 (37차 QA BUG-1210-003).
            if control::is_shutdown_message(&msg) {
                control::note_shutdown_request(control_file);
            }
            out.push(msg);
        }
    }
    out
}

/// plan/11 N-3: 되돌리기 기록 저장 실패를 삼키지 않는다 — 저장이 안 되면 `/undo` 가 나중에 "되돌릴 것 없음" 으로만 보여
/// 원인이 가려졌다. 프로세스당 한 번 stderr 로 알린다(데스크톱은 엔진 stderr 를 경고 카드로 보인다).
fn save_undo_or_warn(undo: &UndoManager, cwd: &Path) {
    if let Err(e) = undo.save(cwd) {
        crate::storage::warn_save_failed_once("undo history", &e.to_string());
    }
}

/// 충돌이 없는 `/undo --skip` — 되돌릴 수 있는 파일은 되돌리고 잠긴 파일은 기록에서 뺀다(뺀 파일의 이름은 `undo` 의
/// 안내가 싣는다). 모두 되돌렸으면 건너뛴 것이 없다.
fn undo_skipping_locked(undo: &mut UndoManager, cwd: &Path) -> Value {
    let total = undo.next_undo().map_or(0, |c| c.files.len());
    let redo_before = undo.redo_stack().len();
    match undo.rewind_with_override_detail(None, false, true) {
        Ok((restored, _)) => {
            save_undo_or_warn(undo, cwd);
            // 뺀 파일은 redo 로 넘어간 몫에 없다. 되돌린 수로 세면 이미 원래 내용이던 파일도 건너뛴 것이 된다.
            let kept = undo.redo_stack().get(redo_before).map_or(0, |c| c.files.len());
            let skipped = kept < total;
            let count = restored.len();
            let mut outcome = json!({ "ok": true, "restored": restored, "rewind": true, "skipped": skipped });
            if skipped {
                let done = if count == 0 {
                    String::new()
                } else {
                    crate::i18n::tr(&format!("{count}개 파일을 되돌렸습니다. "), &format!("Restored {count} file(s). "))
                };
                let message = crate::i18n::tr(
                    "되돌리지 못한 변경은 건너뛰었습니다(되돌리기 기록에서 뺐습니다). 이전 변경을 되돌리려면 `/undo` 를 다시 실행하세요.",
                    "Skipped what could not be restored (removed from the undo history). Run `/undo` again to undo the change before it.",
                );
                outcome["message"] = json!(format!("{done}{message}"));
            }
            outcome
        }
        Err(blocked) => blocked,
    }
}

/// 터미널 승인 중 `a`(항상 허용)만 `trust.json` 에 남긴다 — `y` 는 이번 한 번이다(LOOP-3).
fn remember_if_always(answer: crate::tty::ToolApproval, trust: &mut crate::trust::TrustStore, scope: &str, cwd: &Path) {
    if answer == crate::tty::ToolApproval::Always {
        trust.trust(scope);
        save_trust_or_warn(trust, cwd);
    }
}

/// plan/11 N-3: "항상 허용" 규칙이 저장되지 않았음을 알린다 — 다음 실행에서 다시 묻는 이유가 보이게.
fn save_trust_or_warn(trust: &crate::trust::TrustStore, cwd: &Path) {
    if let Err(e) = trust.save(cwd) {
        crate::storage::warn_save_failed_once("trust rules", &e.to_string());
    }
}

/// 조종 메시지 파일 하나를 꺼낸다(rename → read → delete).
fn take_message(file: &Path) -> Option<Value> {
    // 읽기 전에 rename — 원본과 같은 경합 회피.
    let reading = file.with_extension("json.reading");
    std::fs::rename(file, &reading).ok()?;
    let value = std::fs::read_to_string(&reading)
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(raw.trim_start_matches('\u{feff}')).ok());
    let _ = std::fs::remove_file(&reading);
    value
}

/// 권한 결정 — `Aborted` 는 조종 파일에서 `abort-redirect` 가 온 것.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PermissionDecision {
    Allowed,
    Denied,
    /// 사람이 거부한 것이 아니라 답할 사람이 없거나 시간이 지났다 (`"nobody"` · `"timeout"`) — 35차 BUG-048.
    Unanswered(&'static str),
    PolicyDenied(&'static str),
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
        save_trust_or_warn(&trust, cwd);
    }
    PermissionDecision::Allowed
}

/// 권한 확인 — 카드가 필요하면 웹뷰에 내고 조종 파일에서 응답을 기다린다.
/// 카드에 적은 메모는 버린다 — 메모가 필요한 실행 경로는 [`check_permission_with_note`] 를 쓴다.
#[allow(clippy::too_many_arguments)]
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
    registry_permission: &Option<String>,
    host_control: bool,
    queue: &mut crate::p16_admission::PromptQueue,
    cancel_tx: &tokio::sync::watch::Sender<bool>,
) -> anyhow::Result<PermissionDecision> {
    let mut note = None;
    check_permission_with_note(
        renderer, control_file, settings, tc, input, trust, allow_for_run, cwd, terminal, yes, json_output,
        registry_permission, host_control, queue, cancel_tx, &mut note,
    )
    .await
}

/// 승인 카드에 사용자가 덧붙인 메모(`permissionDecision.note` → 조종 응답 `reason`)를 꺼낸다.
/// 빈 글은 메모가 아니다.
fn permission_note_of(answer: &crate::p16_admission::InteractionAnswer) -> Option<String> {
    answer
        .reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// 거부된 도구의 결과 — 모델에게는 영어 원문. 카드에 메모를 적었으면 함께 싣는다 (39차 QA BUG-001).
fn denied_tool_content(note: Option<&str>) -> String {
    match note {
        Some(note) => format!("Permission denied by user.\nUser note: {note}"),
        None => "Permission denied by user.".to_string(),
    }
}

/// 승인 카드 메모를 모델에게 전하는 사용자 메시지 — 이 턴의 도구 결과가 모두 붙은 뒤에 한 번 넣는다
/// (도구 결과 사이에 user 를 끼우면 엄격한 서버가 거절한다). 화면 복원에서는 사용자가 쓴 글로 보인다.
fn permission_notes_message(notes: &[(String, String)]) -> String {
    let lines: Vec<String> = notes
        .iter()
        .map(|(tool, note)| format!("- {tool}: {note}"))
        .collect();
    format!(
        "{}\n{}",
        crate::session::PERMISSION_NOTE_PREFIX,
        lines.join("\n")
    )
}

/// [`check_permission`] 과 같고, 사용자가 카드에 적은 메모를 `note_out` 에 돌려준다 (39차 QA BUG-001 —
/// 예전엔 메모가 엔진까지 와서 버려졌다).
#[allow(clippy::too_many_arguments)]
async fn check_permission_with_note(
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
    // DL-03(코드감사 2026-12-01): 승인 대기 중 도착한 `queue`/`inject` 프롬프트와
    // `abort-redirect`의 새 지시문을 버리지 않고 여기 적재한다.
    queue: &mut crate::p16_admission::PromptQueue,
    cancel_tx: &tokio::sync::watch::Sender<bool>,
    note_out: &mut Option<String>,
) -> anyhow::Result<PermissionDecision> {
    // `apply_agent_merge` 는 입력에 파일이 없다 — 병합될 삭제·민감 파일을 채워야 확인 규칙이 걸린다.
    let merge_input;
    let input = if tools::normalize_tool_name(&tc.name) == "apply_agent_merge" {
        merge_input = tools::agent_merge_permission_input(input, cwd);
        &merge_input
    } else {
        input
    };
    *note_out = None;
    // 권한 정책 — 원본 `PermissionPolicy`(민감 경로 · critical 분류 · 비대화형 · `--yes`).
    let policy = crate::permissions::PermissionPolicy::new_with(
        settings.permission_mode,
        settings.mode,
        // 원본 `detectNonInteractiveEnvironment(options)` 규약 — 감지 값을 호출자가 주입한다.
        terminal,
        json_output,
        &settings.default_action,
        // 원본 `CliHarness` L674 — 조종 채널은 플래그 + 호스트 주동 포맷(json|webview) 일 때 켜진다.
        host_control,
    )
    .with_yes(yes)
    .with_run_settings(settings);
    let spec_permission = registry_permission
        .clone()
        .unwrap_or_else(|| "write".to_string());
    // 작업 폴더 밖을 읽을 때만 허용 폴더를 모은다 (스킬 폴더를 훑으므로).
    let outside_read = (spec_permission == "read"
        && crate::permissions::reads_outside(input, cwd, &[]))
        || (spec_permission == "execute"
            && crate::permissions::shell_reads_outside(input["command"].as_str().unwrap_or(""), cwd, &[]));
    let policy = if outside_read {
        policy.with_read_roots(tools::outside_read_roots(cwd, settings))
    } else {
        policy
    };
    // 26차 QA(2026-12-06, UX-03): 작업공간 밖 경로를 쓰는데 `--yes`가 걸려 있으면
    // `policy.evaluate()`가 바로 몇 줄 아래에서 `Allow`를 돌려줘(위 confirmation_reason_within
    // 의 `guarded` 분기), 이 함수 더 아래쪽에 있던 "작업공간 밖 경로 — …" 경고가 **그 경로에선
    // 아예 실행되지 않았다**(실측: `--permission-mode workspaceWrite --yes`로 `write_file`을
    // 작업공간 밖에 쓰면 `ok:true`만 나오고 경고 이벤트가 하나도 없음). 그래서 판정 전에
    // 먼저 계산해 Allow/Deny/Ask 어느 쪽으로 가든 사용자가 항상 이 경고를 보게 한다.
    let outside = input["path"]
        .as_str()
        .map(|p| !crate::workspace_guard::is_within_workspace(cwd, std::path::Path::new(p)))
        .unwrap_or(false);
    if outside {
        let p = input["path"].as_str().unwrap_or("");
        let message = crate::i18n::tr(&format!("작업공간 밖 경로 — {p}"), &format!("Path outside the workspace — {p}"));
        renderer.event(&json!({
            "type": "userMessage",
            "event": { "message": message, "level": "warning" },
        }));
    }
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
            let tag = if spec_permission == "read" {
                "outsideRead"
            } else if settings.permission_mode == crate::config::PermissionMode::ReadOnly {
                "readOnly"
            } else if settings.mode == crate::config::RunMode::Plan {
                "plan"
            } else {
                "policy"
            };
            return Ok(PermissionDecision::PolicyDenied(tag))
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
    // critical — 웹뷰 카드에 표시. 도구 별칭(`shell`/`Bash`)도 정규화해 판정한다(P0-1).
    let canonical_tool = tools::normalize_tool_name(&tc.name);
    let critical_cmd = if canonical_tool == "bash" {
        crate::permissions::classify_command(input["command"].as_str().unwrap_or("")).critical
    } else {
        false
    };
    // 신뢰된 scope 의 non-critical 도구는 카드를 건너뛴다(원본 `TrustStore`, BUG-012 명령 접두사 범위).
    let scope = crate::trust::tool_scope_for_input(&canonical_tool, input);
    let bash_unbounded = canonical_tool == "bash"
        && crate::trust::bash_command_prefix(input["command"].as_str().unwrap_or("")).is_none();
    // 작업공간 밖 경로는 신뢰 지름길을 타지 않는다 (원본 `outside_workspace` lane).
    // `trust.rs` 규칙이 "경로 없는 규칙 = 이 작업공간에서 이 도구"로 넓어졌으므로,
    // 이 겹이 없으면 작업공간 밖 쓰기까지 그 규칙으로 통과한다. (`outside`는 위에서 이미 계산·경고했다.)
    let sensitive = matches!(spec_permission.as_str(), "write" | "execute")
        && crate::permissions::is_sensitive_write_target(input, cwd);
    let critical = critical_cmd || sensitive;
    // 삭제 · 작업공간 밖 쓰기는 "항상 허용" 규칙으로 건너뛰지 않는다 — 매번 묻는다 (QA BUG-007).
    let guarded = crate::permissions::confirmation_reason_within(
        &spec_permission,
        input,
        cwd,
        &policy.read_roots,
    );
    if let Some(reason) = guarded {
        if !outside {
            renderer.event(&json!({
                "type": "userMessage",
                "event": { "message": crate::i18n::tr(&format!("확인이 필요한 동작 — {reason}"), &format!("This action needs confirmation — {reason}")), "level": "warning" },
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
        // H-4: 중지(Ctrl+C · 조종 파일)나 대기 상한이 지나면 읽기를 끝내 거부로 마무리한다(예전엔 영구 대기).
        let stop_rx = cancel_tx.subscribe();
        let mut read = crate::tty::stdin_lines_until(
            move || *stop_rx.borrow(),
            Duration::from_millis(settings.interactive_control_timeout_ms),
        );
        // 카드의 `cannotRemember` 와 같은 조건 — 남길 수 없는 호출에는 "항상 허용"(`a`)을 내지 않는다.
        let can_remember = !(critical || guarded.is_some() || bash_unbounded);
        match run_blocking_safe(|| crate::tty::prompt_tool_permission(&mut read, &tc.name, &reason, can_remember)) {
            Some(answer @ (crate::tty::ToolApproval::Once | crate::tty::ToolApproval::Always)) => {
                remember_if_always(answer, trust, &scope, cwd);
                return Ok(PermissionDecision::Allowed);
            }
            Some(crate::tty::ToolApproval::Deny) => return Ok(PermissionDecision::Denied),
            None => {
                if *cancel_tx.borrow() {
                    return Ok(PermissionDecision::Aborted);
                }
                return Ok(PermissionDecision::Denied);
            }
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
        "allowAlwaysScope": scope,
        // 삭제 · 작업공간 밖 쓰기 · 연쇄 bash 명령은 넓은 trust 규칙 저장을 허용하지 않는다.
        "cannotRemember": critical || guarded.is_some() || bash_unbounded,
        // 화면이 남은 시간을 보이게 한다 — 상한이 지나면 거부로 처리된다 (N-6, 표시 전용).
        "timeoutMs": settings.interactive_control_timeout_ms,
    }));
    // 18차 QA(2026-12-04, E-03): 비대화형(조종 채널 없음) — 아무도 이 카드에 답할 수 없으므로
    // 상한(기본 5분)을 기다리지 않고 바로 결정한다. `ask_user`(RC-1)와 같은 단축 경로 —
    // 결과는 예전의 "상한 경과" 갈래와 정확히 같다(거부, 아래 타임아웃 분기 참고). 시작 배너
    // ("승인 카드 없이 실행됩니다")가 critical/삭제류에는 거짓이었던 비대칭을 없앤다.
    if !host_control {
        renderer.event(&json!({
            "type": "permission-result",
            "requestId": request_id,
            "approved": false,
        }));
        return Ok(PermissionDecision::Unanswered("nobody"));
    }
    // 조종 파일에서 응답을 기다린다. `abort-redirect` 가 오면 대기를 풀고 중단.
    match await_card_answer(
        control_file,
        &request_id,
        Duration::from_millis(settings.interactive_control_timeout_ms),
        queue,
        cancel_tx,
    )
    .await
    {
        CardWait::Aborted => {
            // 웹뷰 카드가 paused 로 남지 않게 결과를 내보낸다.
            renderer.event(&json!({
                "type": "permission-result",
                "requestId": request_id,
                "approved": false,
            }));
            Ok(PermissionDecision::Aborted)
        }
        CardWait::TimedOut => {
            // 타임아웃 — 거부.
            renderer.event(&json!({
                "type": "permission-result",
                "requestId": request_id,
                "approved": false,
            }));
            Ok(PermissionDecision::Unanswered("timeout"))
        }
        CardWait::Answered(answer) => {
            let decision = apply_permission_response(
                &answer,
                critical,
                guarded.is_some(),
                &scope,
                cwd,
                trust,
                allow_for_run,
            );
            *note_out = permission_note_of(&answer);
            renderer.event(&json!({
                "type": "permission-result",
                "requestId": request_id,
                "approved": matches!(decision, PermissionDecision::Allowed),
            }));
            Ok(decision)
        }
    }
}

/// 카드 응답 대기 결과 (plan_skydive P1 — 화면 동의와 입력 승인이 같은 대기를 쓴다).
enum CardWait {
    Answered(crate::p16_admission::InteractionAnswer),
    Aborted,
    TimedOut,
}

/// 승인 카드 하나의 응답을 조종 파일에서 기다린다 — 중지·종료 요청·큐 적재·알 수 없는 id 무시까지
/// 원래 `check_permission_with_note` 의 규칙 그대로다. `permission-result` 이벤트는 내지 않는다
/// (호출자가 판정 뒤에 낸다).
async fn await_card_answer(
    control_file: &Path,
    request_id: &str,
    timeout: Duration,
    queue: &mut crate::p16_admission::PromptQueue,
    cancel_tx: &tokio::sync::watch::Sender<bool>,
) -> CardWait {
    let deadline = tokio::time::Instant::now() + timeout;
    // 대기 등록 — 원본 `PendingInteractions`(L-05): 이 카드가 대기 중임을 한 곳에 기록한다.
    let mut pending = crate::p16_admission::PendingInteractions::new();
    pending.register(request_id, crate::p16_admission::InteractionKind::Permission);
    loop {
        let msgs = read_inbox(control_file);
        // DL-03(코드감사 2026-12-01): 이전엔 이 inbox 배치에서 `AbortRedirect` 여부만 보고
        // 나머지(`queue`/`inject` 프롬프트, abort-redirect 가 데려온 새 지시문 텍스트)는
        // 디스크에서 지워진 채로 완전히 버렸다 — `drain_control`과 같은 분류를 여기서도
        // 적용해 큐에 적재한다. abort 는 배치 전체를 먼저 훑어 판정한다(원본 두 단계 그대로).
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
        if abort_found.is_none() && (*cancel_tx.borrow() || control::shutdown_requested(control_file)) {
            abort_found = Some((String::new(), Vec::new()));
        }
        if let Some((text, ids)) = abort_found {
            // 중단 — 승인 대기를 풀어야 실행이 신속히 끝난다(원본 ②-C).
            pending.abort_all();
            if !text.trim().is_empty() {
                // 새 지시문이 딸려 왔으면 큐 맨 앞에 넣어 다음 턴이 그대로 집어가게 한다
                // (`consume_abort`와 같은 규칙).
                queue.enqueue_front_ids(&text, crate::p16_admission::QueuedPromptMode::Queue, None, false, ids);
            }
            let _ = cancel_tx.send(true);
            return CardWait::Aborted;
        }
        for msg in &msgs {
            // 응답 매칭 — 원본 `parseControlResponses`(L-05).
            for r in crate::p16_admission::parse_control_responses(msg) {
                if r.id != request_id {
                    eprintln!("[control] response for unknown or already-settled id {}", r.id);
                    continue;
                }
                if !pending.settle(&r.id, &r.answer) {
                    eprintln!("[control] response for unknown or already-settled id {}", r.id);
                    continue;
                }
                return CardWait::Answered(r.answer);
            }
        }
        if tokio::time::Instant::now() > deadline {
            return CardWait::TimedOut;
        }
        let _ = control::wait_inbox_event(control_file, Duration::from_millis(POLL_MS)).await;
    }
}

/// 데스크톱 도구 호출 하나가 쓰는 실행 환경 — `agent.rs` 의 지역 변수를 묶어 넘긴다.
struct DesktopCallCtx<'a> {
    renderer: &'a mut WebviewRenderer,
    control_file: &'a Path,
    settings: &'a Settings,
    terminal: bool,
    yes: bool,
    host_control: bool,
    queue: &'a mut crate::p16_admission::PromptQueue,
    cancel_tx: &'a tokio::sync::watch::Sender<bool>,
    cancel_rx: tokio::sync::watch::Receiver<bool>,
}

enum DesktopRun {
    Done(tools::ToolOutcome),
    /// 승인 대기·실행 중 중지 — 호출자가 기존 중지 처리를 한다.
    Aborted,
}

/// 화면 동의 카드 대기 상한 — 입력 승인(24초)과 달리 실행당 한 번이라 짧게 끊을 이유가 없다.
const SCREEN_CONSENT_WAIT: Duration = Duration::from_secs(60);

/// 데스크톱 도구 실행 — 화면 동의(P1), 입력 승인·실행(P2c).
async fn run_desktop_tool(
    ctx: DesktopCallCtx<'_>,
    state: &mut crate::desktop::RunState,
    tc: &ToolCall,
    input: &Value,
) -> DesktopRun {
    // 꺼져 있거나(기본) 쓸 수 없는 환경이면 모델이 이름을 불러도 실행하지 않는다 — 노출 목록은 요청마다 걸러질 뿐 호출을 막지 못한다.
    if let Err(why) = crate::desktop::execution_allowed(ctx.settings) {
        return DesktopRun::Done(tools::ToolOutcome::denied(why.message()));
    }
    match tools::normalize_tool_name(&tc.name).as_str() {
        crate::desktop::SCREENSHOT => desktop_screenshot(ctx, state, input).await,
        crate::desktop::BIND => desktop_bind(ctx, state, input).await,
        crate::desktop::WATCH => desktop_watch(ctx, state, input).await,
        // 노출 상수가 꺼져 있으면 모델이 이름을 불러도 거부한다 (plan_skydive 00 §3 규칙 4).
        crate::desktop::ACT => desktop_act(ctx, state, input, crate::desktop::act_exposed()).await,
        _ => DesktopRun::Done(tools::ToolOutcome::denied("Unknown desktop tool.")),
    }
}

/// `/numbers` · `/click N` (P4-2) — 모델을 거치지 않는다. 사용자에게 답할 글을 돌려준다.
async fn desktop_numbers(
    mut ctx: DesktopCallCtx<'_>,
    state: &mut crate::desktop::RunState,
    command: crate::desktop::numbers::Command,
) -> String {
    use crate::desktop::numbers::{Command, Shown};
    let tr = |ko: &str, en: &str| crate::i18n::tr(ko, en);
    if command == Command::Usage {
        return tr("사용법: /numbers · /numbers off · /click <번호>", "Usage: /numbers · /numbers off · /click <number>");
    }
    let unavailable = |why: String| tr(&format!("화면 제어를 쓸 수 없습니다: {why}"), &format!("Desktop control is not available: {why}"));
    if let Err(why) = crate::desktop::execution_allowed(ctx.settings) {
        // 꺼져 있을 때는 어디서 켜는지 함께 알린다.
        return match why {
            crate::desktop::Unavailable::Disabled => tr("화면 제어가 설정에서 꺼져 있습니다(desktop.enabled).", "Desktop control is turned off in settings (desktop.enabled)."),
            other => unavailable(other.label()),
        };
    }
    if let Err(why) = crate::desktop::act_availability(ctx.settings, ctx.terminal, ctx.host_control) {
        return unavailable(why.label());
    }
    // 번호는 화면에 그려야 고를 수 있다 — 그릴 곳이 없으면 표시했다고 말하지 않는다(dry-run 도 마찬가지, plan/46 K-25).
    if !ctx.host_control || ctx.terminal {
        return unavailable(crate::desktop::ActUnavailable::NoDesktopHost.label());
    }
    match command {
        Command::Usage => unreachable!("위에서 처리했다"),
        Command::Off => {
            state.numbers = None;
            tr("번호를 지웠습니다.", "Numbers cleared.")
        }
        Command::Show => {
            state.numbers = None;
            match desktop_blocking(read_numbers).await {
                Ok(Ok((shown, placed, screen))) => {
                    let count = placed.len();
                    let title = crate::desktop::review::visible_title(&shown.window.title);
                    emit_desktop_marks_for(&mut ctx, crate::desktop::numbers::marks(&placed), screen, Some(crate::desktop::numbers::LIFETIME));
                    state.numbers = Some(Shown { at: std::time::Instant::now(), ..shown });
                    numbers_shown_message(&title, count)
                }
                Ok(Err(why)) | Err(why) => why,
            }
        }
        Command::Click(number) => {
            let Some(shown) = state.numbers.clone() else {
                return tr("표시한 번호가 없습니다. 먼저 /numbers 를 입력하세요.", "No numbers are showing. Type /numbers first.");
            };
            if shown.expired(std::time::Instant::now()) {
                state.numbers = None;
                return tr("번호가 만료됐습니다. /numbers 를 다시 입력하세요.", "The numbers expired. Type /numbers again.");
            }
            let Some(target) = shown.target(number) else {
                return tr(
                    &format!("{number}번은 없습니다(1~{}). 아무것도 누르지 않았습니다.", shown.targets.len()),
                    &format!("There is no number {number} (1-{}). Nothing was clicked.", shown.targets.len()),
                );
            };
            // 한 번 고르면 화면이 바뀐다 — 번호는 다시 쓰지 않는다.
            state.numbers = None;
            let (window, grid) = (shown.window.clone(), shown.grid);
            let prepared = desktop_blocking(move || prepare_number_click(&window, grid, target)).await;
            let (x, y, host) = match prepared {
                Ok(Ok(ready)) => ready,
                Ok(Err(why)) | Err(why) => return why,
            };
            let input = json!({ "steps": [{ "action": "click", "x": x, "y": y, "effect": "none" }] });
            // 화면을 모델에 보내지 않으므로 전송 동의는 묻지 않는다.
            let consented = std::mem::replace(&mut state.screen_consented, true);
            let kept_grid = std::mem::replace(&mut state.grid, shown.grid);
            state.user_click = Some(crate::desktop::UserClick { card_window: host });
            let exposed = crate::desktop::act_exposed();
            let run = desktop_act(ctx, state, &input, exposed).await;
            state.user_click = None;
            state.screen_consented = consented;
            state.grid = kept_grid;
            match run {
                DesktopRun::Aborted => tr("중지했습니다.", "Stopped."),
                DesktopRun::Done(outcome) if outcome.ok && outcome.result["dryRun"] == true => {
                    tr(&format!("Dry-run: {number}번을 누르지 않았습니다."), &format!("Dry run: number {number} was not clicked."))
                }
                DesktopRun::Done(outcome) if outcome.ok => tr(&format!("{number}번을 눌렀습니다."), &format!("Clicked number {number}.")),
                DesktopRun::Done(outcome) => number_click_failure(number, &outcome),
            }
        }
    }
}

/// `/numbers` 가 번호를 띄운 뒤의 안내. 상한에 닿았으면 일부가 빠졌을 수 있다고 함께 알린다(plan/47 D-08).
fn numbers_shown_message(title: &str, count: usize) -> String {
    let max = crate::desktop::numbers::MAX_NUMBERS;
    let (ko_more, en_more) = if count >= max {
        (
            format!(" 번호는 {max}개까지라 일부 컨트롤에는 붙지 않았을 수 있습니다."),
            format!(" Only {max} numbers can be shown, so some controls may have none."),
        )
    } else {
        Default::default()
    };
    crate::i18n::tr(
        &format!("‘{title}’ 에 번호 {count}개를 표시했습니다. 20초 안에 /click <번호> 로 고르세요.{ko_more}"),
        &format!("Showing {count} number(s) on '{title}'. Choose one with /click <number> within 20 seconds.{en_more}"),
    )
}

/// 끝내지 못한 누르기를 사용자에게 할 말로 — 도구 결과의 영어 설명은 모델용이다.
fn number_click_failure(number: impl std::fmt::Display, outcome: &tools::ToolOutcome) -> String {
    let tr = |ko: &str, en: &str| crate::i18n::tr(ko, en);
    match outcome.result["stopped"].as_str() {
        Some("denied") => tr(&format!("승인하지 않아 {number}번을 누르지 않았습니다."), &format!("Not approved, so number {number} was not clicked.")),
        // 보낸 뒤의 확인 실패다 — "누르지 않았다"고 말하면 안 된다.
        Some("uncertain") => tr(&format!("{number}번을 눌렀지만 바뀐 것을 확인하지 못했습니다. 화면을 확인하세요."), &format!("Number {number} was clicked, but no change was confirmed. Check the screen.")),
        Some("target-changed" | "display-changed") => tr("화면이 바뀌어 누르지 않았습니다. /numbers 를 다시 입력하세요.", "The screen changed, so nothing was clicked. Type /numbers again."),
        Some("elevated-window") => tr("이 창은 조작할 수 없습니다(관리자 권한으로 실행 중).", "This window cannot be controlled (it runs as administrator)."),
        Some("cancelled" | "emergency-stop") => tr("중지했습니다.", "Stopped."),
        Some(code) => tr(&format!("{number}번 누르기를 끝내지 못했습니다({code}). 화면을 확인하세요."), &format!("Clicking number {number} did not finish ({code}). Check the screen.")),
        None => tr(&format!("{number}번을 누르지 못했습니다: {}", outcome.message), &format!("Number {number} was not clicked: {}", outcome.message)),
    }
}

type NumberScreen = (crate::desktop::numbers::Shown, Vec<crate::desktop::numbers::Placed>, crate::desktop::driver::Rect);

/// 앞 앱 창을 앞으로 올리고 그 컨트롤에 번호 자리를 정한다(블로킹).
fn read_numbers() -> Result<NumberScreen, String> {
    use crate::desktop::{driver, guard, monitors, numbers};
    let tr = |ko: &str, en: &str| crate::i18n::tr(ko, en);
    let first = driver::current_with(None).map_err(|e| e.to_string())?;
    let window = first.front_app_window().ok_or_else(|| tr("번호를 표시할 앱 창이 없습니다.", "There is no app window to number."))?;
    if guard::check_window(&*first, &window).is_err() {
        return Err(tr("이 창은 조작할 수 없습니다(관리자 권한으로 실행 중).", "This window cannot be controlled (it runs as administrator)."));
    }
    first.activate(&window);
    let controls = first
        .controls_in(&window)
        .ok_or_else(|| tr("이 앱의 컨트롤을 읽을 수 없습니다.", "The controls of this app cannot be read."))?;
    // 다른 창에 가려진 것은 뺀다.
    let visible: Vec<driver::Rect> = controls
        .into_iter()
        .filter(|r| {
            let p = driver::Point { x: r.x + r.width / 2, y: r.y + r.height / 2 };
            first.window_at(p).is_some_and(|w| w.hwnd == window.hwnd)
        })
        .collect();
    // 첫 컨트롤이 있는 모니터에서 고른다(모니터가 여럿일 때).
    let list = first.monitors().map_err(|e| e.to_string())?;
    let grid = visible.first().and_then(|r| {
        let (x, y) = (r.x + r.width / 2, r.y + r.height / 2);
        let on = list.iter().find(|m| x >= m.rect.x && y >= m.rect.y && x < m.rect.x + m.rect.width && y < m.rect.y + m.rect.height)?;
        monitors::select(&list, on.index)
    });
    let screen = driver::current_with(grid).and_then(|d| d.display()).map_err(|e| e.to_string())?.grid;
    let placed = numbers::layout(&visible, &screen);
    if placed.is_empty() {
        return Err(tr("누를 수 있는 컨트롤을 찾지 못했습니다.", "No clickable controls were found."));
    }
    let shown = numbers::Shown { window, targets: placed.iter().map(|p| p.target).collect(), grid, at: std::time::Instant::now() };
    Ok((shown, placed, screen))
}

/// 고른 컨트롤이 그대로 있는지 확인하고 (격자 x, y, 카드를 볼 창)을 돌려준다(블로킹).
fn prepare_number_click(
    window: &crate::desktop::driver::WindowRef,
    grid: Option<crate::desktop::driver::GridSel>,
    target: crate::desktop::driver::Rect,
) -> Result<(f64, f64, Option<crate::desktop::driver::WindowRef>), String> {
    use crate::desktop::{driver, geometry};
    let tr = |ko: &str, en: &str| crate::i18n::tr(ko, en);
    let driver = driver::current_with(grid).map_err(|e| e.to_string())?;
    let screen = driver.display().map_err(|e| e.to_string())?.grid;
    let host = driver.foreground().filter(|w| driver.is_own_window(w));
    let changed = || tr("화면이 바뀌어 누르지 않았습니다. /numbers 를 다시 입력하세요.", "The screen changed, so nothing was clicked. Type /numbers again.");
    let center = driver::Point { x: target.x + target.width / 2, y: target.y + target.height / 2 };
    driver.activate(window);
    if !driver.controls_in(window).is_some_and(|c| c.contains(&target)) || driver.window_at(center).map(|w| w.hwnd) != Some(window.hwnd) {
        return Err(changed());
    }
    let (x, y) = geometry::to_grid(&screen, center).ok_or_else(changed)?;
    Ok((x, y, host))
}

fn in_background(settings: &Settings) -> bool {
    crate::desktop::DesktopSettings::from_settings(settings).execution_mode == crate::desktop::ExecutionMode::Background
}

/// 중지 버튼·종료 요청을 블로킹 작업이 볼 수 있는 플래그로.
fn watch_stop(ctx: &DesktopCallCtx<'_>) -> (std::sync::Arc<std::sync::atomic::AtomicBool>, AbortOnDrop) {
    use std::sync::atomic::{AtomicBool, Ordering};
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let poller = {
        let stop = stop.clone();
        let rx = ctx.cancel_rx.clone();
        let tx = ctx.cancel_tx.clone();
        let control_file = ctx.control_file.to_path_buf();
        AbortOnDrop(tokio::spawn(async move {
            loop {
                if *rx.borrow() {
                    stop.store(true, Ordering::SeqCst);
                    break;
                }
                if control::has_pending_abort(&control_file) || control::shutdown_requested(&control_file) {
                    stop.store(true, Ordering::SeqCst);
                    let _ = tx.send(true);
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }))
    };
    (stop, poller)
}

/// 긴급 중단 감시 — 볼 수 없으면 아무것도 보내지 않는다(결정 E-4). 실행이 끝날 때까지 하나를 쓴다.
fn input_monitor(
    ctx: &DesktopCallCtx<'_>,
    state: &mut crate::desktop::RunState,
    driver: &dyn crate::desktop::driver::DesktopDriver,
) -> Result<std::sync::Arc<crate::desktop::interrupt::InterruptBus>, tools::ToolOutcome> {
    if let Some(monitor) = &state.monitor {
        return Ok(monitor.bus.clone());
    }
    let control_file = ctx.control_file.to_path_buf();
    let bus = crate::desktop::interrupt::InterruptBus::new(move || {
        let _ = control::write_abort(&control_file);
    });
    match driver.start_input_monitor(bus.clone()) {
        Ok(guard) => {
            state.monitor = Some(crate::desktop::InputMonitor { bus: bus.clone(), guard });
            Ok(bus)
        }
        Err(e) => Err(desktop_act_failure(
            "hooks-unavailable",
            format!("The emergency stop (Esc twice) cannot be watched, so nothing was sent: {e}"),
        )),
    }
}

/// `desktop_bind` (P4-8) — 백그라운드에서 볼 수 있는 앱을 하나 정한다. 연결은 사용자가 승인해야 한다.
async fn desktop_bind(mut ctx: DesktopCallCtx<'_>, state: &mut crate::desktop::RunState, input: &Value) -> DesktopRun {
    use crate::desktop::background::{self, ChooseError};
    let done = |outcome| DesktopRun::Done(outcome);
    if !in_background(ctx.settings) || crate::desktop::act_availability(ctx.settings, ctx.terminal, ctx.host_control).is_err() {
        return done(tools::ToolOutcome::denied("desktop_bind works only in background mode in the desktop app."));
    }
    let action = input["action"].as_str().unwrap_or_default();
    if action == "unbind" {
        state.release_front();
        state.bound = None;
        return done(tools::ToolOutcome::ok("Released the bound app.", json!({ "bound": Value::Null })));
    }
    if action != "list" && action != "bind" {
        return done(tools::ToolOutcome::err("`action` must be list, bind or unbind.", json!({ "reason": "invalid" })));
    }
    let found = desktop_blocking(|| {
        crate::desktop::driver::current().map(|d| {
            // 관리자 권한 창은 메시지도 UI Automation 도 막힌다.
            d.bg_candidates()
                .into_iter()
                .filter(|c| !d.is_own_window(&c.window) && d.integrity(&c.window) != crate::desktop::driver::Integrity::Higher)
                .collect::<Vec<_>>()
        })
    })
    .await;
    let candidates = match found {
        Ok(Ok(list)) => list,
        Ok(Err(e)) => return done(tools::ToolOutcome::err(format!("Could not list the windows: {e}"), json!({ "reason": "os-error" }))),
        Err(why) => return done(tools::ToolOutcome::err(why, json!({ "reason": "os-error" }))),
    };
    if action == "list" {
        let mut apps: Vec<Value> = Vec::new();
        for c in candidates.iter().filter(|c| background::refused_exe(&c.window.exe).is_none()).take(20) {
            let title: String = crate::desktop::review::visible_title(&c.window.title).chars().take(60).collect();
            apps.push(json!({ "app": c.window.exe, "title": title }));
        }
        // 창 제목은 화면 내용이다 — 목록을 모델에 보내기 전에 동의를 받는다(실행당 1회). 백그라운드의 화면 동의는
        // 연결한 앱 하나의 것이라 다른 앱의 제목까지 허락하지 않는다(L8).
        if !state.titles_consented && !screen_consent_waived(ctx.settings, ctx.yes) {
            let app_screen = state.screen_consented;
            let reason = crate::i18n::tr(
                &format!("열려 있는 앱 이름과 창 제목이 {} 로 전송됩니다", ctx.settings.base_url),
                &format!("The names and window titles of your open apps will be sent to {}", ctx.settings.base_url),
            );
            let request_id = uuid::Uuid::new_v4().simple().to_string();
            #[cfg(test)]
            let request_id = FORCED_CARD_ID.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or(request_id);
            match ask_screen_card_with(&mut ctx, state, &request_id, SCREEN_CONSENT_WAIT, reason).await {
                PermissionDecision::Allowed => {}
                PermissionDecision::Aborted => return DesktopRun::Aborted,
                _ => return done(tools::ToolOutcome::denied("Sharing the app list was not approved.")),
            }
            // 이 카드는 앱 이름·창 제목에 대한 것이다 — 화면 캡처의 동의로 남기지 않는다(SCR-04).
            state.screen_consented = app_screen;
            state.titles_consented = true;
        }
        return done(tools::ToolOutcome::ok(format!("{} app window(s).", apps.len()), json!({ "apps": apps })));
    }
    let name = input["app"].as_str().unwrap_or_default();
    let target = match background::choose(name, &candidates) {
        Ok(target) => target,
        Err(ChooseError::NotFound) => {
            return done(tools::ToolOutcome::err("No open app window matches that name. Use `list` to see them.", json!({ "reason": "not-found" })))
        }
        // 창 제목은 `list` 와 같은 동의를 받았을 때만 모델에 보낸다(SCR-04).
        Err(ChooseError::Ambiguous(titles)) if state.titles_consented || screen_consent_waived(ctx.settings, ctx.yes) => {
            return done(tools::ToolOutcome::err("Several different processes match. Give a more specific title.", json!({ "reason": "ambiguous", "titles": titles })))
        }
        Err(ChooseError::Ambiguous(_)) => {
            return done(tools::ToolOutcome::err(
                "Several different processes match. Use `list` to see the window titles, then give a more specific one.",
                json!({ "reason": "ambiguous" }),
            ))
        }
        Err(ChooseError::Refused(why)) => return done(tools::ToolOutcome::err(why, json!({ "reason": "refused" }))),
    };
    let app = format!("{} ({})", crate::desktop::review::visible_title(&target.window.title), target.window.exe);
    let ask = !(ctx.yes || ctx.settings.mode.grants_all_permissions());
    if ask {
        let reason = crate::i18n::tr(
            &format!("‘{app}’ 창을 백그라운드 제어 대상으로 연결합니다 — 이 앱의 화면만 {} 로 전송되고, AI 가 그 창에 입력할 수 있습니다", ctx.settings.base_url),
            &format!("Connect '{app}' for background control — only this app's screen is sent to {}, and the AI can send input to it", ctx.settings.base_url),
        );
        let request_id = uuid::Uuid::new_v4().simple().to_string();
        #[cfg(test)]
        let request_id = FORCED_CARD_ID.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or(request_id);
        match ask_screen_card_with(&mut ctx, state, &request_id, SCREEN_CONSENT_WAIT, reason).await {
            PermissionDecision::Allowed => {}
            PermissionDecision::Aborted => return DesktopRun::Aborted,
            _ => return done(tools::ToolOutcome::denied("The user did not approve connecting that app.")),
        }
    }
    state.screen_consented = true;
    state.release_front();
    state.bound = Some(background::Bound { window: target.window, start: target.start, region: None });
    done(tools::ToolOutcome::ok(format!("Connected to {app}. Take a screenshot to see it."), json!({ "bound": app })))
}

/// 화면을 바꾸는 첫 단계가 클릭인데 그 자리가 모델이 마지막으로 본 화면과 크게 다른가. 그 앞의 기다림·표시·이동은
/// 화면을 바꾸지 않는다. `own`(Connect Code 창)은 양쪽에 똑같이 가린다 — 본 화면에는 검게 칠해져 있었다(plan/46 K-22·K-23).
fn screen_moved_since_seen(
    state: &crate::desktop::RunState,
    batch: &crate::desktop::contract::Batch,
    binding: &crate::desktop::guard::Binding,
    own: &[crate::desktop::driver::Rect],
) -> bool {
    use crate::desktop::contract::Action;
    let Some((rect, frame)) = &state.seen else { return false };
    if *rect != binding.display.grid {
        return false;
    }
    let first = batch.steps.iter().position(|s| !matches!(s.action, Action::Wait | Action::Label | Action::Box | Action::Line | Action::Move));
    let Some(first) = first.filter(|&i| matches!(batch.steps[i].action, Action::Click | Action::DoubleClick | Action::RightClick)) else {
        return false;
    };
    binding.targets.iter().find(|t| t.step == first).is_some_and(|t| {
        let hide = |bgra: Vec<u8>| {
            let mut patch = crate::desktop::driver::Frame { width: t.patch.width.max(0) as u32, height: t.patch.height.max(0) as u32, bgra };
            crate::desktop::scale::mask_rects(&mut patch, (t.patch.x, t.patch.y), own);
            patch.bgra
        };
        crate::desktop::watch::looks_different(&hide(crate::desktop::background::crop(frame, *rect, t.patch)), &hide(t.pixels.clone()))
    })
}

/// `desktop_watch` (P4-10) — 잠깐 지켜보고 바뀐 화면을 시간순으로 돌려준다. 읽기 전용.
async fn desktop_watch(mut ctx: DesktopCallCtx<'_>, state: &mut crate::desktop::RunState, input: &Value) -> DesktopRun {
    use crate::desktop::watch;
    let background = in_background(ctx.settings);
    let bound = state.bound.clone();
    if background && bound.is_none() {
        return DesktopRun::Done(not_bound());
    }
    match ensure_screen_consent(&mut ctx, state, SCREEN_CONSENT_WAIT).await {
        PermissionDecision::Allowed => {}
        PermissionDecision::Aborted => return DesktopRun::Aborted,
        _ => return DesktopRun::Done(tools::ToolOutcome::denied("Screen sharing was not approved.")),
    }
    let desk = crate::desktop::DesktopSettings::from_settings(ctx.settings);
    let delta_crop = ctx.settings.raw_bool("desktop.deltaCrop", true);
    let params = watch::Params::from_input(input);
    let grid = state.grid;
    let (stop, _poller) = watch_stop(&ctx);
    let job_stop = stop.clone();
    let bound_target = bound.filter(|_| background).map(|b| (b.window.pid, b.start));
    let watched = desktop_blocking_or_stop(&ctx.cancel_rx, move || {
        use std::sync::atomic::Ordering;
        let driver = crate::desktop::driver::current_with(grid)?;
        let origin = match bound_target {
            Some(_) => (0, 0),
            None => {
                let d = driver.display()?;
                (d.grid.x, d.grid.y)
            }
        };
        let capture = || match bound_target {
            // 백그라운드는 연결한 앱의 창만. 창이 바뀌어 크기가 달라지면 그대로 변화로 잡힌다.
            Some((pid, start)) => driver.bg_capture(pid, start).map(|(frame, _)| frame),
            None => {
                let mut frame = driver.capture(None)?;
                crate::desktop::scale::mask_rects(&mut frame, origin, &driver.own_window_rects());
                Ok(frame)
            }
        };
        let shots = watch::collect(params, capture, |ms| driver.pause(ms), || driver.now_ms(), || job_stop.load(Ordering::SeqCst))?;
        let display = driver.display()?;
        // 여러 장이라 전체 화면도 1280px 를 넘기지 않는다.
        let edge = desk.max_image_edge.min(1280);
        let mut images = Vec::new();
        let mut frames = Vec::new();
        for (i, shot) in shots.iter().enumerate() {
            let (w, h) = (shot.frame.width, shot.frame.height);
            let (sent_w, sent_h) = crate::desktop::scale::fit_size(w, h, edge);
            let scale = f64::from(sent_w) / f64::from(w.max(1));
            let at = (shot.at_ms as f64 / 1000.0 * 100.0).round() / 100.0;
            let scaled = |v: i32| (f64::from(v) * scale).round() as i64;
            let (picture, info) = match watch::crop_of(&shots, i, delta_crop) {
                Some(r) => (
                    desktop_image(watch::cut(&shot.frame, r), &[], (0, 0), (f64::from(r.width.max(r.height)) * scale).ceil() as u32, desk.jpeg_quality),
                    json!({ "frame": i + 1, "t": at, "kind": "crop", "x": scaled(r.x), "y": scaled(r.y), "width": scaled(r.width), "height": scaled(r.height), "of": [sent_w, sent_h] }),
                ),
                None => (
                    desktop_image(shot.frame.clone(), &[], (0, 0), edge, desk.jpeg_quality),
                    json!({ "frame": i + 1, "t": at, "kind": "full" }),
                ),
            };
            let Some((mut image, _)) = picture else { continue };
            if !images.is_empty() {
                image.kind = crate::desktop::image_store::MarkerKind::Sequence;
            }
            images.push(image);
            frames.push(info);
        }
        let last = shots.into_iter().next_back().map(|s| (display.grid, s.frame));
        Ok::<_, crate::desktop::driver::DesktopError>((images, frames, last))
    })
    .await;
    let Some(watched) = watched else { return DesktopRun::Aborted };
    if *ctx.cancel_rx.borrow() {
        return DesktopRun::Aborted;
    }
    let (images, frames, last) = match watched {
        Ok(Ok(done)) if !done.0.is_empty() => done,
        Ok(Ok(_)) => return DesktopRun::Done(screenshot_failure("no image could be made".into())),
        Ok(Err(e)) => return DesktopRun::Done(screenshot_failure(e.to_string())),
        Err(why) => return DesktopRun::Done(screenshot_failure(why)),
    };
    if !background {
        state.seen = last;
    }
    let count = images.len();
    let mut outcome = tools::ToolOutcome::ok(
        format!("Watched for up to {} ms: {count} image(s), in order.", params.duration_ms),
        json!({
            "frames": frames,
            "changed": count > 1,
            "coordinates": "Positions in desktop actions use 0-1000 on each axis of a full image, not of a crop."
        }),
    );
    for image in images {
        outcome = outcome.with_image(image);
    }
    DesktopRun::Done(outcome)
}

fn not_bound() -> tools::ToolOutcome {
    desktop_act_failure("no-target-app", "No app is connected. Use desktop_bind (list, then bind) first.")
}

/// 백그라운드의 화면 읽기 — 연결한 앱의 창만. 화면 전체로 물러서지 않는다.
async fn background_screenshot(mut ctx: DesktopCallCtx<'_>, state: &mut crate::desktop::RunState) -> DesktopRun {
    let Some(bound) = state.bound.clone() else { return DesktopRun::Done(not_bound()) };
    match ensure_screen_consent(&mut ctx, state, SCREEN_CONSENT_WAIT).await {
        PermissionDecision::Allowed => {}
        PermissionDecision::Aborted => return DesktopRun::Aborted,
        _ => return DesktopRun::Done(tools::ToolOutcome::denied("Screen sharing was not approved.")),
    }
    let desk = crate::desktop::DesktopSettings::from_settings(ctx.settings);
    let (max_edge, quality) = (desk.max_image_edge, desk.jpeg_quality);
    let (pid, start) = (bound.window.pid, bound.start);
    // 연결한 앱이 답하지 않으면 캡처가 늦어진다 — 기다리는 동안에도 중지를 듣는다.
    let (_stop, _poller) = watch_stop(&ctx);
    let shot = desktop_blocking_or_stop(&ctx.cancel_rx, move || {
        let driver = crate::desktop::driver::current()?;
        if driver.bg_windows(pid, start).is_empty() {
            return Ok(None);
        }
        let (frame, region) = driver.bg_capture(pid, start)?;
        Ok::<_, crate::desktop::driver::DesktopError>(desktop_image(frame, &[], (region.x, region.y), max_edge, quality).map(|(image, _)| (image, region)))
    })
    .await;
    let Some(shot) = shot else { return DesktopRun::Aborted };
    DesktopRun::Done(match shot {
        Ok(Ok(Some((image, region)))) => {
            if let Some(bound) = state.bound.as_mut() {
                bound.region = Some(region);
            }
            let (w, h) = (image.width, image.height);
            tools::ToolOutcome::ok(
                format!("The bound app's window, {}x{} (sent as {w}x{h}).", region.width, region.height),
                json!({
                    "app": bound.window.exe,
                    "image": { "width": w, "height": h },
                    "coordinates": "Positions in desktop actions use 0-1000 on each axis of this image."
                }),
            )
            .with_image(image)
        }
        Ok(Ok(None)) => screenshot_failure("the bound app has no window on screen (closed, minimized or on another virtual desktop)".into()),
        Ok(Err(e)) => screenshot_failure(e.to_string()),
        Err(why) => screenshot_failure(why),
    })
}

/// 백그라운드 실행의 준비 결과 — 카드를 만들 대상과 지금 화면.
struct BgPlan {
    binding: crate::desktop::guard::Binding,
    frame: crate::desktop::driver::Frame,
}

/// 포인터 단계마다 화면 좌표·대상 창·컨트롤·주변 화면을 기록한다(블로킹). 아무것도 보내지 않는다.
fn plan_background(
    driver: &dyn crate::desktop::driver::DesktopDriver,
    batch: &crate::desktop::contract::Batch,
    bound: &crate::desktop::background::Bound,
) -> Result<BgPlan, crate::desktop::Stop> {
    use crate::desktop::contract::Action;
    use crate::desktop::driver::{Display, Point};
    use crate::desktop::{background, geometry, guard, Stop};
    let windows = driver.bg_windows(bound.window.pid, bound.start);
    let Some((top, _)) = windows.first().cloned() else { return Err(Stop::TargetGone) };
    let (frame, region) = driver.bg_capture(bound.window.pid, bound.start)?;
    // 좌표는 마지막 스크린샷 기준이다 — 창이 움직였으면 다시 봐야 한다.
    if bound.region != Some(region) {
        return Err(Stop::TargetChanged);
    }
    let mut targets = Vec::new();
    for (i, step) in batch.steps.iter().enumerate() {
        if !matches!(step.action, Action::Click | Action::DoubleClick | Action::RightClick | Action::Scroll) {
            continue;
        }
        let point = step.at.map_or(Point { x: region.x + region.width / 2, y: region.y + region.height / 2 }, |(x, y)| geometry::to_screen(&region, x, y));
        let window = windows
            .iter()
            .find(|(_, r)| point.x >= r.x && point.y >= r.y && point.x < r.x + r.width && point.y < r.y + r.height)
            .map(|(w, _)| w.clone())
            .ok_or(Stop::OffTargetWindow)?;
        let control = matches!(step.action, Action::Click | Action::DoubleClick).then(|| driver.bg_control(&window, point)).flatten();
        let patch = geometry::patch_around(&region, point);
        let pixels = background::crop(&frame, region, patch);
        targets.push(guard::BoundTarget { step: i, point, patch, pixels, window: Some(window), control, inactive: false });
    }
    let display = Display { primary: region, grid: region, virtual_desk: region, dpi: 96, layout: 0 };
    let binding = guard::Binding {
        display,
        from: 0,
        first_change: None,
        foreground: Some(top),
        focus: None,
        field: None,
        targets,
        cursor: Point { x: region.x, y: region.y },
    };
    Ok(BgPlan { binding, frame })
}

/// 승인한 묶음을 대상 창에만 보낸다(블로킹). 매 메시지 직전에 중지를 확인하고, 실패해도 다른 방법으로 다시 누르지 않는다.
fn run_background(
    driver: &dyn crate::desktop::driver::DesktopDriver,
    batch: &crate::desktop::contract::Batch,
    bound: &crate::desktop::background::Bound,
    binding: &crate::desktop::guard::Binding,
    cancel: &dyn Fn() -> bool,
    held: &mut Option<(crate::desktop::driver::WindowRef, usize)>,
) -> crate::desktop::runner::RunReport {
    use crate::desktop::background::{self, BgMsg, Invoked};
    use crate::desktop::contract::Action;
    use crate::desktop::Stop;
    let of = batch.steps.len();
    let (pid, start) = (bound.window.pid, bound.start);
    // 사용자가 보던 창. UI Automation 실행처럼 대상 앱이 스스로 앞으로 나오면 되돌린다 — 앞 창을 뺏지 않는 것이 이 모드의 약속이다.
    // 예외: 동작이 메뉴·펼침 목록을 열었으면 앞 창을 바꾸는 순간 닫히므로, 닫힐 때까지 앱을 앞에 둔다(`held`).
    let front = driver.foreground();
    if !front.as_ref().is_some_and(|w| w.pid == pid) {
        *held = None;
    }
    let (user_front, open_before) = match held.clone() {
        Some((user, popups)) => (Some(user), popups),
        None => {
            let user = front.filter(|w| w.pid != pid);
            let popups = if user.is_some() { driver.bg_popups(pid, start) } else { 0 };
            (user, popups)
        }
    };
    let restored = std::cell::Cell::new(false);
    let kept = std::cell::Cell::new(false);
    let mut give_back = || {
        // 앱이 처리할 틈.
        driver.pause(120);
        let Some(user) = &user_front else { return };
        kept.set(false);
        if driver.foreground().is_some_and(|w| w.pid == pid) {
            // 메뉴는 조금 늦게 나타나고, 닫히는 데도 조금 걸린다.
            driver.pause(250);
            if driver.bg_popups(pid, start) > open_before {
                kept.set(true);
                restored.set(false);
            } else if driver.activate(user) {
                restored.set(true);
            }
        }
        *held = kept.get().then(|| (user.clone(), open_before));
    };
    // 글자를 치던 중 멈춘 단계에서 이미 보낸 글자 수.
    let typed = std::cell::Cell::new(None);
    // 승인 때의 화면과 달라졌을 수 있는가(입력을 보냈거나 기다렸다) — 그 뒤의 클릭·자리 있는 scroll 은 화면을 다시 본다.
    let mut may_have_changed = false;
    let report = |ran: usize, stopped: Option<Stop>| {
        let mut notes = Vec::new();
        if restored.get() {
            notes.push("The app brought itself to the front; the window the user was in was put back.".to_string());
        }
        if kept.get() {
            notes.push("A menu or list is open, so the app was left in front (switching back would close it). The user's window is put back when it closes or this run ends.".to_string());
        }
        let partial = if stopped.is_some() { typed.get() } else { None };
        crate::desktop::runner::RunReport { ran, of, stopped, notes, partial }
    };
    // 승인하는 동안 바뀌었으면 보내지 않는다.
    match driver.bg_capture(pid, start) {
        Ok((frame, region)) => {
            let same = region == binding.display.grid && binding.targets.iter().all(|t| background::crop(&frame, region, t.patch) == t.pixels);
            if !same {
                return report(0, Some(Stop::TargetChanged));
            }
        }
        Err(e) => return report(0, Some(e.into())),
    }
    for (i, step) in batch.steps.iter().enumerate() {
        if cancel() {
            return report(i, Some(Stop::Cancelled));
        }
        let windows = driver.bg_windows(pid, start);
        let Some((top, _)) = windows.first() else { return report(i, Some(Stop::TargetGone)) };
        if step.action == Action::Wait {
            let mut left = (step.seconds.unwrap_or(0.0) * 1000.0) as u64;
            while left > 0 {
                if cancel() {
                    return report(i, Some(Stop::Cancelled));
                }
                let slice = left.min(50);
                driver.pause(slice);
                left -= slice;
            }
            may_have_changed = true;
            continue;
        }
        let target = binding.targets.iter().find(|t| t.step == i);
        // 앞에 화면을 바꾸는 단계가 있었는가 — 없으면 키 입력은 승인한 창에만 간다(그 사이에 뜬 대화 상자로 보내지 않는다).
        let screen_changed = batch.steps[..i].iter().any(|s| matches!(s.action, Action::Click | Action::DoubleClick | Action::RightClick));
        let window = match target.and_then(|t| t.window.as_ref()) {
            Some(w) if windows.iter().any(|(live, _)| live.hwnd == w.hwnd) => w,
            Some(_) => return report(i, Some(Stop::TargetChanged)),
            None if !screen_changed && binding.foreground.as_ref().map(|w| w.hwnd) != Some(top.hwnd) => {
                return report(i, Some(Stop::TargetChanged))
            }
            None => top,
        };
        let at = target.map_or(crate::desktop::driver::Point { x: 0, y: 0 }, |t| t.point);
        // 바로 앞의 입력이 같은 자리의 scroll 이면 화면이 달라진 까닭이 그것이다 — 다시 보면 이어지는 scroll 이 늘 막힌다.
        let rescroll = batch.steps[..i].iter().rev().find(|s| s.action != Action::Wait).is_some_and(|s| s.action == Action::Scroll && s.at == step.at);
        let pointed = matches!(step.action, Action::Click | Action::DoubleClick | Action::RightClick)
            || (step.action == Action::Scroll && step.at.is_some() && !rescroll);
        if let Some(target) = target.filter(|_| may_have_changed && pointed) {
            if let Err(stop) = bg_target_unchanged(driver, (pid, start), binding.display.grid, window, target, cancel) {
                return report(i, Some(stop));
            }
        }
        if step.action == Action::Click {
            match driver.bg_invoke(window, at) {
                Invoked::Done => {
                    may_have_changed = true;
                    give_back();
                    continue;
                }
                Invoked::Unknown => {
                    give_back();
                    return report(i, Some(Stop::Uncertain));
                }
                // 창 메시지로 대신 누르지 않는다 — 앞 요청이 뒤늦게 눌리면 두 번이 된다(plan/45 F-08).
                Invoked::NotSent => return report(i, Some(Stop::Busy)),
                Invoked::Unsupported => {}
            }
        }
        // 좌표 메시지는 그 지점이 드러나 있을 때만 보낸다 — 가려진 자리의 자식 창을 짐작하지 않는다.
        if target.is_some() && driver.window_at(at).map(|w| w.hwnd) != Some(window.hwnd) {
            return report(i, Some(Stop::OffTargetWindow));
        }
        if background::enters_text(step) && !driver.bg_typing_safe(window) {
            return report(i, Some(Stop::SecretField));
        }
        let messages = background::messages(step, at);
        let chars = messages.iter().filter(|m| matches!(m, BgMsg::Char { .. })).count();
        let mut sent = 0;
        // Tab·Enter 는 칸을 옮길 수 있다 — 그 뒤 첫 글자 앞에서 비밀번호 칸을 다시 확인한다.
        let mut moved_focus = false;
        for message in messages {
            if cancel() {
                return report(i, Some(Stop::Cancelled));
            }
            if moved_focus && matches!(message, BgMsg::Char { .. }) {
                // 앱이 키를 처리할 틈.
                driver.pause(80);
                if !driver.bg_typing_safe(window) {
                    give_back();
                    return report(i, Some(Stop::SecretField));
                }
                moved_focus = false;
            }
            if let Err(e) = driver.bg_post(window, &message) {
                give_back();
                return report(i, Some(e.into()));
            }
            may_have_changed = true;
            match message {
                BgMsg::Char { .. } => {
                    sent += 1;
                    typed.set(Some(crate::desktop::runner::Partial { step: i + 1, sent, of: chars }));
                    driver.pause(15);
                }
                BgMsg::Key { .. } => moved_focus = true,
                _ => {}
            }
        }
        typed.set(None);
        give_back();
    }
    report(of, None)
}

/// 앞 단계가 입력을 보냈거나 기다린 뒤의 클릭·scroll — 카드를 낼지의 판정은 승인 때의 화면에 대한 것이라 다시 본다.
/// UI Automation 컨트롤이 있던 자리는 같은 컨트롤이고 그 사각형의 픽셀이 같으면 된다(둘레의 계산기 표시 줄은 바뀌어도 된다).
/// 그 밖의 자리는 주변 화면 전체가 같아야 한다. 눌림 효과가 가실 때까지 1.2초 기다린다.
fn bg_target_unchanged(
    driver: &dyn crate::desktop::driver::DesktopDriver,
    (pid, start): (u32, u64),
    grid: crate::desktop::driver::Rect,
    window: &crate::desktop::driver::WindowRef,
    target: &crate::desktop::guard::BoundTarget,
    cancel: &dyn Fn() -> bool,
) -> Result<(), crate::desktop::Stop> {
    use crate::desktop::driver::{Frame, Rect};
    use crate::desktop::{background, Stop};
    let patch = target.patch;
    let area = target.control.as_ref().map_or(patch, |c| {
        let (x, y) = (patch.x.max(c.rect.x), patch.y.max(c.rect.y));
        let width = (patch.x + patch.width).min(c.rect.x + c.rect.width) - x;
        let height = (patch.y + patch.height).min(c.rect.y + c.rect.height) - y;
        if width > 0 && height > 0 { Rect { x, y, width, height } } else { patch }
    });
    let approved = Frame { width: patch.width.max(0) as u32, height: patch.height.max(0) as u32, bgra: target.pixels.clone() };
    let expected = background::crop(&approved, patch, area);
    let began = driver.now_ms();
    loop {
        let (frame, region) = driver.bg_capture(pid, start)?;
        let same_control = target.control.as_ref().is_none_or(|c| {
            driver.bg_control(window, target.point).is_some_and(|now| now.id == c.id && now.role == c.role && now.name == c.name && now.rect == c.rect)
        });
        if region == grid && same_control && background::crop(&frame, region, area) == expected {
            return Ok(());
        }
        if cancel() {
            return Err(Stop::Cancelled);
        }
        if driver.now_ms().saturating_sub(began) >= 1_200 {
            return Err(Stop::TargetChanged);
        }
        driver.pause(60);
    }
}

/// 백그라운드 모드의 `desktop_act` — 계획 → 승인 카드 → 대상 창에만 실행 → 대상 창만 다시 읽기.
async fn desktop_bg_act(
    ctx: &mut DesktopCallCtx<'_>,
    state: &mut crate::desktop::RunState,
    desk: &crate::desktop::DesktopSettings,
    batch: std::sync::Arc<crate::desktop::contract::Batch>,
    input: &Value,
) -> DesktopRun {
    use crate::desktop::{background, driver::DesktopDriver, report, review, Stop};
    use std::sync::atomic::Ordering;
    use std::sync::Arc;
    let of = batch.steps.len();
    let refuse = |stop: Stop| {
        let detail = report::stopped_detail(&stop, 0);
        DesktopRun::Done(desktop_act_failure(stop.code(), detail))
    };
    let Some(bound) = state.bound.clone() else { return DesktopRun::Done(not_bound()) };
    // 할 수 없는 행동이 하나라도 있으면 아무것도 보내기 전에 돌려보낸다.
    if let Err(stop) = background::check(&batch) {
        return refuse(stop);
    }
    if bound.region.is_none() {
        return DesktopRun::Done(desktop_act_failure("invalid", "Take a desktop_screenshot of the bound app first; positions refer to it."));
    }
    match ensure_screen_consent(ctx, state, SCREEN_CONSENT_WAIT).await {
        PermissionDecision::Allowed => {}
        PermissionDecision::Aborted => return DesktopRun::Aborted,
        _ => return DesktopRun::Done(tools::ToolOutcome::denied("Screen sharing was not approved.")),
    }
    let driver: Arc<dyn DesktopDriver> = match desktop_blocking(|| crate::desktop::driver::current()).await {
        Ok(Ok(driver)) => Arc::from(driver),
        Ok(Err(e)) => return DesktopRun::Done(desktop_act_failure("os-error", format!("Desktop input is unavailable: {e}"))),
        Err(why) => return DesktopRun::Done(desktop_act_failure("os-error", why)),
    };
    let planned = {
        let (d, b, t) = (driver.clone(), batch.clone(), bound.clone());
        desktop_blocking(move || plan_background(&*d, &b, &t)).await
    };
    let BgPlan { binding, frame: before } = match planned {
        Ok(Ok(plan)) => plan,
        Ok(Err(stop)) => {
            if stop == Stop::TargetGone {
                state.bound = None;
            }
            return refuse(stop);
        }
        Err(why) => return DesktopRun::Done(desktop_act_failure("os-error", why)),
    };
    let lang = crate::i18n::ui_language();
    let kinds = review::classify_batch(&batch, &binding);
    if state.force_dry_run || input["dry_run"].as_bool() == Some(true) {
        if let Some(repeated) = dry_run_repeated(state, input, of) {
            return repeated;
        }
        let mut card = review::build_card(&batch, &kinds, &binding, 0, lang, desk.approval_timeout_ms);
        // 허용해도 대상 창을 앞으로 가져오지 않는다.
        card.target_hwnd = None;
        let binding = Arc::new(binding);
        let planned = {
            let (d, b, bind, k, ask) = (driver.clone(), batch.clone(), binding.clone(), kinds.clone(), desk.ask_before);
            desktop_blocking(move || simulate_background(&*d, &b, &bind, &k, ask)).await
        };
        let steps = match planned {
            Ok(steps) => steps,
            Err(why) => return DesktopRun::Done(desktop_act_failure("os-error", why)),
        };
        // 덧씌움 고리는 그리지 않는다 — 대상 창이 다른 창 뒤에 있을 수 있다.
        return finish_dry_run(ctx, state, desk, input, card, steps, None).await;
    }
    let pairs: Vec<_> = batch
        .steps
        .iter()
        .cloned()
        .zip(kinds.iter().copied())
        .enumerate()
        .map(|(i, (step, kind))| {
            let click_safe = review::click_is_safe(&step, &binding, i);
            (step, kind, click_safe)
        })
        .collect();
    if !ctx.settings.mode.grants_all_permissions() && review::batch_needs_review(&pairs, desk.ask_before) {
        let mut card = review::build_card(&batch, &kinds, &binding, 0, lang, desk.approval_timeout_ms);
        // 허용해도 대상 창을 앞으로 가져오지 않는다.
        card.target_hwnd = None;
        match ask_input_approval(ctx, card, lang).await {
            CardWait::Aborted => return DesktopRun::Aborted,
            CardWait::Answered(answer) if review::decide(&answer) => {}
            CardWait::Answered(_) => {
                return DesktopRun::Done(tools::ToolOutcome::err(
                    "The user declined. Nothing was sent.",
                    report::not_sent_result(&batch, "denied", "The user declined. Nothing was sent.".into()),
                ))
            }
            CardWait::TimedOut => {
                return DesktopRun::Done(tools::ToolOutcome::err(
                    "No answer in time, so nothing was sent.",
                    report::not_sent_result(&batch, "unanswered", "No answer in time, so nothing was sent.".into()),
                ))
            }
        }
    }
    let (stop, _poller) = watch_stop(ctx);
    let bus = match input_monitor(ctx, state, &*driver) {
        Ok(bus) => bus,
        Err(outcome) => return DesktopRun::Done(outcome),
    };
    driver.attach_interrupts(&bus);
    if bus.killed() {
        return DesktopRun::Aborted;
    }
    if !state.session_started {
        state.session_started = true;
        ctx.renderer.event(&json!({ "type": "desktop-session", "active": true, "background": bound.window.exe }));
    }
    let (max_edge, quality) = (desk.max_image_edge, desk.jpeg_quality);
    let mut held = state.bg_held.take().map(|h| (h.user, h.popups));
    let worker = {
        let (d, b, t, stop, bus) = (driver.clone(), batch.clone(), bound.clone(), stop.clone(), bus.clone());
        desktop_blocking(move || {
            // 백그라운드에서는 사용자의 키·마우스는 개입이 아니다 — Esc 두 번과 중지만 본다(`busy` 를 켜지 않는다).
            let cancel = || stop.load(Ordering::SeqCst) || bus.killed();
            let report = run_background(&*d, &b, &t, &binding, &cancel, &mut held);
            let after = d.bg_capture(t.window.pid, t.start).ok();
            (report, after, held)
        })
        .await
    };
    let (mut run, after, held) = match worker {
        Ok(done) => done,
        Err(why) => return DesktopRun::Done(desktop_act_failure("os-error", why)),
    };
    state.bg_held = held.map(|(user, popups)| crate::desktop::HeldFront { user, pid: bound.window.pid, popups, driver: driver.clone() });
    if run.stopped == Some(Stop::Cancelled) || bus.killed() {
        return DesktopRun::Aborted;
    }
    if run.stopped == Some(Stop::TargetGone) {
        state.bound = None;
    }
    let changed = after.as_ref().map(|(frame, _)| crate::desktop::runner::screen_changed(&before, frame));
    if changed == Some(false) && run.ran > 0 {
        run.notes.push("No clear change was detected in the bound app (a few characters may not register). Check the image; some apps ignore background input, and typing needs the text box to be clicked first.".into());
    }
    let image = after.and_then(|(frame, region)| {
        if let Some(bound) = state.bound.as_mut() {
            bound.region = Some(region);
        }
        desktop_image(frame, &[], (region.x, region.y), max_edge, quality)
    });
    let result = report::result_json_compared(&batch, &run, changed, 0);
    let summary = report::summary(&run);
    let outcome = if run.stopped.is_none() { tools::ToolOutcome::ok(summary, result) } else { tools::ToolOutcome::err(summary, result) };
    DesktopRun::Done(match image {
        Some((image, _)) => outcome.with_image(image),
        None => outcome,
    })
}

/// `--yes`/`dangerFullAccess`/AUTO — 화면을 보내기 전에 묻지 않는다(화면 읽기는 입력이 아니다. 설계서 §7.1).
/// plan/42 D-2: AUTO(모든 권한 허용) 모드도 묻지 않는다. 대상 고정·Esc 중지는 그대로다.
fn screen_consent_waived(settings: &Settings, yes: bool) -> bool {
    yes || settings.permission_mode == crate::config::PermissionMode::DangerFullAccess || settings.mode.grants_all_permissions()
}

/// 화면 동의의 지름길 판정 — 이미 동의했거나 묻지 않는 모드면 허용. 질문이 필요하면 `None`.
fn screen_consent_shortcut(
    state: &mut crate::desktop::RunState,
    settings: &Settings,
    yes: bool,
) -> Option<PermissionDecision> {
    if state.screen_consented {
        return Some(PermissionDecision::Allowed);
    }
    if screen_consent_waived(settings, yes) {
        state.screen_consented = true;
        return Some(PermissionDecision::Allowed);
    }
    None
}

/// `desktop_screenshot` 의 화면 전송 동의 — 실행당 한 번. 기억(항상 허용)은 없다.
async fn ensure_screen_consent(
    ctx: &mut DesktopCallCtx<'_>,
    state: &mut crate::desktop::RunState,
    wait: Duration,
) -> PermissionDecision {
    if let Some(decision) = screen_consent_shortcut(state, ctx.settings, ctx.yes) {
        return decision;
    }
    let message = screen_consent_reason(ctx.settings, state);
    // 터미널 모드 — stdin 에서 y/n.
    if ctx.terminal {
        let stop_rx = ctx.cancel_tx.subscribe();
        let mut read = crate::tty::stdin_lines_until(move || *stop_rx.borrow(), wait);
        return match run_blocking_safe(|| crate::tty::prompt_permission(&mut read, crate::desktop::SCREENSHOT, &message)) {
            Some(true) => {
                state.screen_consented = true;
                PermissionDecision::Allowed
            }
            Some(false) => PermissionDecision::Denied,
            None if *ctx.cancel_tx.borrow() => PermissionDecision::Aborted,
            None => PermissionDecision::Denied,
        };
    }
    if !ctx.host_control {
        return PermissionDecision::Unanswered("nobody");
    }
    let request_id = uuid::Uuid::new_v4().simple().to_string();
    ask_screen_consent_card(ctx, state, &request_id, wait).await
}

/// 화면 동의 카드를 내고 응답을 기다린다. 승인이면 결정 종류(once/run/always)와 관계없이 **이번 실행 동안만**
/// 동의로 기록하고 `trust.json` 에는 쓰지 않는다.
async fn ask_screen_consent_card(
    ctx: &mut DesktopCallCtx<'_>,
    state: &mut crate::desktop::RunState,
    request_id: &str,
    wait: Duration,
) -> PermissionDecision {
    let reason = screen_consent_reason(ctx.settings, state);
    ask_screen_card_with(ctx, state, request_id, wait, reason).await
}

/// 화면 전송 동의의 문구 — 백그라운드에서 앱을 연결했으면 그 앱만 보낸다고 말한다.
fn screen_consent_reason(settings: &Settings, state: &crate::desktop::RunState) -> String {
    match state.bound.as_ref().filter(|_| in_background(settings)) {
        Some(bound) => {
            let app = format!("{} ({})", crate::desktop::review::visible_title(&bound.window.title), bound.window.exe);
            crate::i18n::tr(
                &format!("‘{app}’ 창의 화면이 {} 로 전송됩니다 — 이번 실행 동안 다시 묻지 않습니다", settings.base_url),
                &format!("The window of '{app}' will be sent to {} — you will not be asked again during this run", settings.base_url),
            )
        }
        None => crate::i18n::tr(
            &format!("화면 전체가 {} 로 전송됩니다 — 이번 실행 동안 다시 묻지 않습니다", settings.base_url),
            &format!("Your whole screen will be sent to {} — you will not be asked again during this run", settings.base_url),
        ),
    }
}

async fn ask_screen_card_with(
    ctx: &mut DesktopCallCtx<'_>,
    state: &mut crate::desktop::RunState,
    request_id: &str,
    wait: Duration,
    reason: String,
) -> PermissionDecision {
    ctx.renderer.event(&json!({
        "type": "permission-request",
        "requestId": request_id,
        "tool": crate::desktop::SCREENSHOT,
        "reason": reason,
        "input": {},
        "critical": false,
        "cannotRemember": true,
        // 승인은 이번 실행 동안 유지된다 — 화면이 "한 번 허용" 대신 그렇게 적는다.
        "runScoped": true,
        "timeoutMs": wait.as_millis() as u64,
    }));
    let result = |renderer: &mut WebviewRenderer, approved: bool| {
        renderer.event(&json!({ "type": "permission-result", "requestId": request_id, "approved": approved }));
    };
    match await_card_answer(ctx.control_file, request_id, wait, ctx.queue, ctx.cancel_tx).await {
        CardWait::Aborted => {
            result(ctx.renderer, false);
            PermissionDecision::Aborted
        }
        CardWait::TimedOut => {
            result(ctx.renderer, false);
            PermissionDecision::Unanswered("timeout")
        }
        CardWait::Answered(answer) => {
            let approved = answer.approved.unwrap_or(false);
            result(ctx.renderer, approved);
            if approved {
                state.screen_consented = true;
                PermissionDecision::Allowed
            } else {
                PermissionDecision::Denied
            }
        }
    }
}

/// 모니터 목록의 JSON — 번호·주 모니터 여부·크기만(이름·모델명·장치 경로는 넣지 않는다).
fn displays_json(list: &[crate::desktop::driver::MonitorInfo], current: Option<u32>) -> Value {
    Value::Array(
        list.iter()
            .map(|m| {
                let mut e = json!({ "index": m.index, "primary": m.primary, "width": m.rect.width, "height": m.rect.height });
                if current == Some(m.index) {
                    e["current"] = json!(true);
                }
                e
            })
            .collect(),
    )
}

/// `desktop_screenshot` — 고른 모니터(기본: 마지막으로 본 모니터, 처음엔 주 모니터)를 캡처해 줄이고 PNG 로 P0 이미지 채널에 싣는다.
async fn desktop_screenshot(mut ctx: DesktopCallCtx<'_>, state: &mut crate::desktop::RunState, input: &Value) -> DesktopRun {
    use base64::Engine as _;
    use crate::desktop::monitors::{self, Choice};
    if in_background(ctx.settings) {
        return background_screenshot(ctx, state).await;
    }
    // 모니터 목록은 화면 내용이 아니므로 동의 전에 읽는다 — 잘못된 `display` 는 동의 질문도 캡처도 하기 전에 돌려보낸다.
    let list = match desktop_blocking(|| crate::desktop::driver::current().and_then(|d| d.monitors())).await {
        Ok(Ok(list)) => list,
        Ok(Err(e)) => return DesktopRun::Done(screenshot_failure(e.to_string())),
        Err(e) => return DesktopRun::Done(screenshot_failure(e)),
    };
    let (sel, index) = match monitors::choose(&list, input.get("display"), state.grid) {
        Choice::Picked(sel, index) => (sel, index),
        Choice::InvalidArg => {
            let n = list.len();
            return DesktopRun::Done(tools::ToolOutcome::err(
                format!("`display` must be a whole number from 1 to {n}."),
                json!({ "reason": "invalid-display", "displays": displays_json(&list, None) }),
            ));
        }
        Choice::Stale => {
            return DesktopRun::Done(tools::ToolOutcome::err(
                "The display setup changed (a display was added, removed or rearranged). Choose a display again.",
                json!({ "reason": "display-changed", "displays": displays_json(&list, None) }),
            ));
        }
    };
    match ensure_screen_consent(&mut ctx, state, SCREEN_CONSENT_WAIT).await {
        PermissionDecision::Allowed => {}
        PermissionDecision::Aborted => return DesktopRun::Aborted,
        _ => return DesktopRun::Done(tools::ToolOutcome::denied("Screen sharing was not approved.")),
    }
    if *ctx.cancel_rx.borrow() {
        return DesktopRun::Aborted;
    }
    let desk = crate::desktop::DesktopSettings::from_settings(ctx.settings);
    let (max_edge, quality) = (desk.max_image_edge, desk.jpeg_quality);
    // 캡처는 수십~수백 ms 다 — 기다리는 동안에도 중지를 듣는다.
    let mut work = tokio::task::spawn_blocking(move || {
        let driver = crate::desktop::driver::current_with(Some(sel))?;
        let mut frame = driver.capture(None)?;
        let display = driver.display()?;
        // 화면에 찍힌 Connect Code 자기 창은 모델에 보내지 않는다 — 검게 칠한다. 캡처 원점은 고른 모니터의 왼쪽 위다.
        let masked = crate::desktop::scale::mask_rects(&mut frame, (display.grid.x, display.grid.y), &driver.own_window_rects());
        crate::desktop::scale::encode(&frame, max_edge, quality).map(|(mime, bytes, w, h)| (mime, bytes, w, h, display, masked, frame))
    });
    let mut stop = ctx.cancel_rx.clone();
    let joined = tokio::select! {
        joined = &mut work => joined,
        _ = stop.wait_for(|stopped| *stopped) => return DesktopRun::Aborted,
    };
    let fail = |why: String| DesktopRun::Done(screenshot_failure(why));
    match joined {
        Err(e) => fail(format!("capture worker panicked: {e}")),
        Ok(Err(e)) => fail(e.to_string()),
        Ok(Ok((mime, bytes, w, h, display, masked, frame))) => {
            state.seen = Some((display.grid, frame));
            let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
            // 이 모니터를 이번 실행의 기본으로 기억한다 — 다음 스크린샷과 `desktop_act` 가 같은 모니터를 쓴다.
            state.grid = Some(sel);
            let primary = list.iter().any(|m| m.index == index && m.primary);
            let mut result = json!({
                "display": { "index": index, "primary": primary, "width": display.grid.width, "height": display.grid.height },
                "image": { "width": w, "height": h },
                "coordinates": "Positions in desktop actions use 0-1000 on each axis of this image."
            });
            if list.len() > 1 {
                result["displays"] = displays_json(&list, Some(index));
            }
            if masked {
                result["maskedOwnWindow"] = json!(true);
                result["note"] = json!(crate::desktop::report::MASKED_NOTE);
            }
            DesktopRun::Done(
                tools::ToolOutcome::ok(
                    format!("Display {index} of {}, {}x{} (sent as {w}x{h}).", list.len(), display.grid.width, display.grid.height),
                    result,
                )
                .with_image(tools::ToolImage { mime, b64, width: w, height: h, kind: crate::desktop::image_store::MarkerKind::Screenshot }),
            )
        }
    }
}

/// 화면을 찍지 못했다는 오류 결과.
fn screenshot_failure(why: String) -> tools::ToolOutcome {
    tools::ToolOutcome::err(format!("Screen capture failed: {why}"), json!({ "reason": "capture-unavailable", "detail": why }))
}

/// 시험 전용 — 다음 입력 카드의 id (응답을 미리 쓰려고).
#[cfg(test)]
static FORCED_CARD_ID: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// 중지 감시 태스크를 드롭 때 끝낸다.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// 블로킹 작업을 돌리고 패닉을 문구로 바꾼다.
async fn desktop_blocking<T: Send + 'static>(job: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(job).await.map_err(|e| format!("desktop worker panicked: {e}"))
}

/// `desktop_blocking` 이되 기다리는 동안에도 중지를 듣는다 — `None` 이면 중지(작업은 버린다). 읽기 작업에만 쓴다.
async fn desktop_blocking_or_stop<T: Send + 'static>(
    cancel_rx: &tokio::sync::watch::Receiver<bool>,
    job: impl FnOnce() -> T + Send + 'static,
) -> Option<Result<T, String>> {
    let mut stop = cancel_rx.clone();
    tokio::select! {
        done = desktop_blocking(job) => Some(done),
        stopped = stop.wait_for(|v| *v) => {
            if stopped.is_ok() {
                None
            } else {
                Some(Err("desktop run was closed".into()))
            }
        }
    }
}

/// 입력을 보내기 전에 끝난 실패 — 화면은 바뀌지 않았다.
fn desktop_act_failure(stopped: &str, detail: impl Into<String>) -> tools::ToolOutcome {
    let detail = detail.into();
    tools::ToolOutcome::err(
        detail.clone(),
        json!({ "ok": false, "ran": 0, "stopped": stopped, "detail": detail, "screenChanged": false, "typed": [], "notes": [] }),
    )
}

/// 화면을 모델에 보낼 이미지로 — 호출 쪽이 블로킹에서 돌린다.
fn desktop_image(
    mut frame: crate::desktop::driver::Frame,
    masks: &[crate::desktop::driver::Rect],
    origin: (i32, i32),
    max_edge: u32,
    quality: Option<f32>,
) -> Option<(tools::ToolImage, bool)> {
    use base64::Engine as _;
    let masked = crate::desktop::scale::mask_rects(&mut frame, origin, masks);
    let (mime, bytes, width, height) = crate::desktop::scale::encode(&frame, max_edge, quality).ok()?;
    let image = tools::ToolImage {
        mime,
        b64: base64::engine::general_purpose::STANDARD.encode(&bytes),
        width,
        height,
        kind: crate::desktop::image_store::MarkerKind::Screenshot,
    };
    Some((image, masked))
}

/// 화면 표시를 호스트의 덧씌움 창으로 보낸다. 터미널·비대화형에는 그릴 곳이 없어 내지 않는다.
fn emit_desktop_marks(ctx: &mut DesktopCallCtx<'_>, marks: Vec<Value>, display: crate::desktop::driver::Rect) {
    emit_desktop_marks_for(ctx, marks, display, None);
}

/// `lifetime` 이 있으면 그만큼만 띄운다(없으면 호스트 기본값).
fn emit_desktop_marks_for(
    ctx: &mut DesktopCallCtx<'_>,
    marks: Vec<Value>,
    display: crate::desktop::driver::Rect,
    lifetime: Option<Duration>,
) {
    if ctx.host_control && !ctx.terminal {
        ctx.renderer.event(&json!({
            "type": "desktop-mark",
            "marks": marks,
            "display": { "x": display.x, "y": display.y, "width": display.width, "height": display.height },
            "ttlMs": lifetime.map(|d| d.as_millis() as u64),
        }));
    }
}

/// 입력 승인 카드를 띄우고 답을 기다린다. 카드의 결과 표시까지 낸다.
async fn ask_input_approval(
    ctx: &mut DesktopCallCtx<'_>,
    #[allow(unused_mut)] mut card: crate::desktop::review::Card,
    lang: crate::config::Language,
) -> CardWait {
    // 시험이 응답을 미리 써 둘 수 있게 카드 id 를 고정한다.
    #[cfg(test)]
    if let Some(id) = FORCED_CARD_ID.lock().unwrap_or_else(|e| e.into_inner()).take() {
        card.request_id = id;
    }
    ctx.renderer.event(&crate::desktop::review::card_event(&card, lang));
    let wait = Duration::from_millis(card.timeout_ms);
    let answer = await_card_answer(ctx.control_file, &card.request_id, wait, ctx.queue, ctx.cancel_tx).await;
    let approved = matches!(&answer, CardWait::Answered(a) if crate::desktop::review::decide(a));
    ctx.renderer.event(&json!({ "type": "permission-result", "requestId": card.request_id, "approved": approved }));
    answer
}

/// Dry-run(P4-9) — 대상 고정과 위험 판정까지는 실제와 같고, 입력 대신 계획을 돌려준다. `driver` 는 `DryRunDriver` 다.
async fn desktop_dry_run(
    ctx: &mut DesktopCallCtx<'_>,
    state: &mut crate::desktop::RunState,
    desk: &crate::desktop::DesktopSettings,
    batch: std::sync::Arc<crate::desktop::contract::Batch>,
    driver: std::sync::Arc<dyn crate::desktop::driver::DesktopDriver>,
    input: &Value,
) -> DesktopRun {
    use crate::desktop::{guard, review, runner};
    let of = batch.steps.len();
    let failure = |stopped: &str, detail: String| dry_run_failure(of, stopped, detail);
    if let Some(repeated) = dry_run_repeated(state, input, of) {
        return repeated;
    }
    let lang = crate::i18n::ui_language();
    let (b, d, ask) = (batch.clone(), driver.clone(), desk.ask_before);
    let planned = desktop_blocking(move || {
        guard::bind_from(&b, &*d, 0).map(|binding| {
            let kinds = review::classify_batch(&b, &binding);
            let steps = runner::simulate(&b, &binding, &kinds, ask, &*d);
            (binding, kinds, steps)
        })
    })
    .await;
    let (binding, kinds, steps) = match planned {
        Ok(Ok(planned)) => planned,
        Ok(Err(stopped)) => return failure(stopped.code(), format!("Dry-run: a real run would stop here ({}).", stopped.code())),
        Err(why) => return failure("os-error", why),
    };
    let card = review::build_card(&batch, &kinds, &binding, 0, lang, desk.approval_timeout_ms);
    // 덧씌움 창에 누를 자리를 고리로 보인다(P4-9 미리보기).
    let mut marks = crate::desktop::marks::of(&batch, &binding.display.grid);
    marks.extend(steps.iter().filter(|s| s["action"].as_str().is_some_and(|a| a.ends_with("click"))).filter_map(|s| {
        Some(json!({ "kind": "pointer", "x": s["at"][0].as_i64()?, "y": s["at"][1].as_i64()? }))
    }));
    finish_dry_run(ctx, state, desk, input, card, steps, Some((marks, binding.display.grid))).await
}

fn dry_run_failure(of: usize, stopped: &str, detail: String) -> DesktopRun {
    DesktopRun::Done(tools::ToolOutcome::err(
        detail.clone(),
        json!({ "ok": false, "dryRun": true, "ran": 0, "of": of, "stopped": stopped, "detail": detail, "screenChanged": false }),
    ))
}

/// 같은 묶음을 또 Dry-run 하면 멈춘다 — 결과가 달라지지 않는다.
fn dry_run_repeated(state: &crate::desktop::RunState, input: &Value, of: usize) -> Option<DesktopRun> {
    let repeated = state.last_dry_run.as_deref() == Some(input["steps"].to_string().as_str());
    repeated.then(|| dry_run_failure(of, "dry-run-loop", "This exact batch was already dry-run. Do not repeat it; tell the user the plan.".into()))
}

/// 백그라운드의 Dry-run 단계 목록. 포인터를 옮기지 않고, 대상은 연결한 앱의 창이며, 막히는 사유는 비밀번호 칸이다
/// (다른 창에 가려졌는지는 `UI Automation` 으로 눌리는지에 달려 있어 미리 말하지 않는다).
fn simulate_background(
    driver: &dyn crate::desktop::driver::DesktopDriver,
    batch: &crate::desktop::contract::Batch,
    binding: &crate::desktop::guard::Binding,
    kinds: &[Option<crate::desktop::effect::Kind>],
    ask: crate::desktop::review::AskBefore,
) -> Vec<Value> {
    let mut steps = crate::desktop::runner::simulate(batch, binding, kinds, ask, driver);
    for (i, (step, shown)) in batch.steps.iter().zip(steps.iter_mut()).enumerate() {
        let target = binding.targets.iter().find(|t| t.step == i);
        let window = target.and_then(|t| t.window.as_ref()).or(binding.foreground.as_ref());
        let secret = crate::desktop::background::enters_text(step) && window.is_some_and(|w| !driver.bg_typing_safe(w));
        shown["window"] = json!(window.map(|w| w.exe.as_str()));
        shown["blockedBy"] = json!(secret.then(|| crate::desktop::Stop::SecretField.code()));
        if let Some(events) = shown["events"].as_array_mut() {
            events.retain(|e| e["op"] != "mouse_move");
        }
    }
    steps
}

/// Dry-run 의 뒷부분 — 연습 카드나 미리보기를 내고 결과를 만든다. 일반·백그라운드가 같이 쓴다.
/// `overlay` 는 화면에 그릴 표시와 그 모니터.
async fn finish_dry_run(
    ctx: &mut DesktopCallCtx<'_>,
    state: &mut crate::desktop::RunState,
    desk: &crate::desktop::DesktopSettings,
    input: &Value,
    card: crate::desktop::review::Card,
    steps: Vec<Value>,
    overlay: Option<(Vec<Value>, crate::desktop::driver::Rect)>,
) -> DesktopRun {
    use crate::desktop::review;
    let of = steps.len();
    let lang = crate::i18n::ui_language();
    let would_ask = steps.iter().any(|s| s["needsApproval"] == true);
    if desk.dry_run_ask_card && ctx.host_control && !ctx.terminal {
        match ask_input_approval(ctx, card, lang).await {
            CardWait::Aborted => return DesktopRun::Aborted,
            CardWait::Answered(answer) if review::decide(&answer) => {}
            _ => return dry_run_failure(of, "denied", "Dry-run: the user did not approve the preview card. Nothing was sent.".into()),
        }
    } else if ctx.host_control && !ctx.terminal {
        if let Some((marks, grid)) = overlay.filter(|(marks, _)| !marks.is_empty()) {
            emit_desktop_marks(ctx, marks, grid);
        }
        // 화면 전용 미리보기 — 입력할 글이 들어 있으므로 표준 출력이 기록이 되는 터미널·비대화형에는 내지 않는다.
        let mut preview = review::card_event(&card, lang);
        ctx.renderer.event(&json!({
            "type": "desktop-dry-run-preview",
            "desktop": preview["desktop"].take(),
            "wouldNeedApproval": would_ask,
        }));
    }
    state.last_dry_run = Some(input["steps"].to_string());
    let blocked = steps.iter().find(|s| !s["blockedBy"].is_null()).map(|s| (s["index"].clone(), s["blockedBy"].clone()));
    let mut result = json!({
        "ok": blocked.is_none(),
        "dryRun": true,
        "ran": 0,
        "simulated": of,
        "of": of,
        "screenChanged": false,
        "wouldNeedApproval": would_ask,
        "wouldSkipCardInAuto": would_ask && ctx.settings.mode.grants_all_permissions(),
        "steps": steps,
        "note": "Dry-run: planned and checked only. No input was sent and the screen did not change. Do not repeat this batch; tell the user the plan.",
    });
    let message = match &blocked {
        Some((index, why)) => {
            result["firstBlockedStep"] = index.clone();
            result["stopped"] = why.clone();
            format!("Dry-run: a real run would be blocked at step {index}. Nothing was sent.")
        }
        None => format!("Dry-run: {of} step(s) planned, nothing was sent."),
    };
    DesktopRun::Done(match blocked {
        Some(_) => tools::ToolOutcome::err(message, result),
        None => tools::ToolOutcome::ok(message, result),
    })
}

/// `desktop_act` — 검증 → 승인 → 입력 → 결과. `exposed` 가 꺼져 있으면 아무것도 하지 않는다.
///
/// 입력 승인은 `--yes`·`dangerFullAccess`·`allowForRun`·신뢰 규칙으로 건너뛰지 않는다(ASK-3, 설계서 §7.2).
/// 단 AUTO(모든 권한 허용) 모드는 카드를 내지 않는다(plan/42 D-2) — 대상 고정(`guard`)·`desktop-session` 표시·물리 Esc 중지는 AUTO 에서도 유지된다.
async fn desktop_act(
    mut ctx: DesktopCallCtx<'_>,
    state: &mut crate::desktop::RunState,
    input: &Value,
    exposed: bool,
) -> DesktopRun {
    // 화면 제어 표시와 긴급 중단 감시는 첫 입력부터 **실행이 끝날 때까지** 유지한다(P4-4) — `Esc` 한 번은 입력을 보내는 동안에만
    // 듣고 두 번만 실행을 끊으므로, 모델이 생각하는 동안에도 켜 둘 수 있다.
    desktop_act_inner(&mut ctx, state, input, exposed).await
}

async fn desktop_act_inner(
    ctx: &mut DesktopCallCtx<'_>,
    state: &mut crate::desktop::RunState,
    input: &Value,
    exposed: bool,
) -> DesktopRun {
    use crate::desktop::{contract, driver::DesktopDriver, guard, report, review, runner, Stop};
    use std::sync::atomic::Ordering;
    use std::sync::Arc;

    let desk = crate::desktop::DesktopSettings::from_settings(ctx.settings);
    if !exposed || !desk.enabled {
        return DesktopRun::Done(tools::ToolOutcome::denied("desktop_act is not available."));
    }
    if let Err(why) = crate::desktop::act_availability(ctx.settings, ctx.terminal, ctx.host_control) {
        return DesktopRun::Done(tools::ToolOutcome::denied(why.message()));
    }
    // 형식이 틀린 호출이 화면 전송 동의 카드부터 띄우지 않게 검증을 먼저 한다.
    let batch = match contract::parse(input) {
        Ok(batch) => Arc::new(batch),
        Err(e) => return DesktopRun::Done(desktop_act_failure("invalid", e.to_string())),
    };
    // `/click N` 은 사용자가 화면에서 고른 것이라 백그라운드 설정과 관계없이 일반 경로로 누른다.
    if desk.execution_mode == crate::desktop::ExecutionMode::Background && state.user_click.is_none() {
        return desktop_bg_act(ctx, state, &desk, batch, input).await;
    }
    // 표시만 하는 묶음(P4-1)은 입력이 없다 — 동의·대상 고정·승인 없이 그린다.
    if batch.steps.iter().all(|s| crate::desktop::marks::is_mark(s.action)) {
        let grid = state.grid;
        let shown = desktop_blocking(move || {
            crate::desktop::driver::current_with(grid)
                .and_then(|d| d.display())
                .map(|display| (crate::desktop::marks::of(&batch, &display.grid), display.grid))
        })
        .await;
        return DesktopRun::Done(match shown {
            Ok(Ok((marks, rect))) => {
                let count = marks.len();
                emit_desktop_marks(ctx, marks, rect);
                tools::ToolOutcome::ok(
                    format!("Showed {count} mark(s) on the user's screen. Nothing was clicked."),
                    json!({ "ok": true, "ran": 0, "shown": count, "screenChanged": false }),
                )
            }
            Ok(Err(e)) => desktop_act_failure("os-error", format!("Could not read the display: {e}")),
            Err(why) => desktop_act_failure("os-error", why),
        });
    }
    match ensure_screen_consent(ctx, state, SCREEN_CONSENT_WAIT).await {
        PermissionDecision::Allowed => {}
        PermissionDecision::Aborted => return DesktopRun::Aborted,
        _ => return DesktopRun::Done(tools::ToolOutcome::denied("Screen sharing was not approved.")),
    }
    if *ctx.cancel_rx.borrow() {
        return DesktopRun::Aborted;
    }
    // Dry-run 은 설정 · 도구 인자 · 슬래시 명령 가운데 하나만 켜도 적용된다 — 모델 인자로 끌 수는 없다(결정 R-1).
    let dry_run = desk.execution_mode == crate::desktop::ExecutionMode::DryRun
        || state.force_dry_run
        || input["dry_run"].as_bool() == Some(true);
    if !dry_run && !state.session_started {
        state.session_started = true;
        ctx.renderer.event(&json!({ "type": "desktop-session", "active": true, "fold": desk.fold_host_window }));
    }

    // 중지 감시 — 블로킹 작업은 이 플래그를 취소 함수로 받아 다음 입력 직전에 스스로 멈춘다 (STOP-1).
    let (stop, _poller) = watch_stop(ctx);

    // 드라이버는 한 번만 만든다(가짜 드라이버는 만들 때마다 대본을 처음부터 읽는다).
    // 마지막으로 본 모니터(없으면 주 모니터)를 대상으로 한다 — 캡처·좌표·대상 고정이 모두 그 모니터 기준이다.
    let grid = state.grid;
    let origin = grid.map_or((0, 0), |g| (g.rect.x, g.rect.y));
    let driver: Arc<dyn DesktopDriver> = match desktop_blocking(move || crate::desktop::driver::current_with(grid)).await {
        Ok(Ok(driver)) => Arc::from(driver),
        Ok(Err(e)) => return DesktopRun::Done(desktop_act_failure("os-error", format!("Desktop input is unavailable: {e}"))),
        Err(why) => return DesktopRun::Done(desktop_act_failure("os-error", why)),
    };
    if dry_run {
        let driver: Arc<dyn DesktopDriver> = Arc::new(crate::desktop::driver::DryRunDriver(driver));
        return desktop_dry_run(ctx, state, &desk, batch, driver, input).await;
    }
    let bus = match input_monitor(ctx, state, &*driver) {
        Ok(bus) => bus,
        Err(outcome) => return DesktopRun::Done(outcome),
    };
    driver.attach_interrupts(&bus);
    if bus.killed() {
        return DesktopRun::Aborted;
    }
    let lang = crate::i18n::ui_language();
    let of = batch.steps.len();
    let mut from = 0usize;
    let mut rounds = 0usize;
    let mut changed_any = false;
    // 앞뒤 화면을 한 번이라도 비교하지 못했는가 — "변화 없음"이라고 거짓으로 말하지 않기 위해.
    let mut compare_failed = false;
    let mut notes: Vec<String> = Vec::new();
    let mut last_after: Option<(crate::desktop::driver::Frame, Vec<crate::desktop::driver::Rect>)> = None;
    // 가장 최근 라운드의 실행 뒤 화면을 찍었는가 — 못 찍었으면 `last_after` 는 앞 라운드의 옛 화면이다.
    let mut last_round_after_ok = true;

    // 클릭한 컨트롤의 (단계 번호, 종류, 이름) — `desktop.shareControlNames` 가 켜졌을 때만 결과에 싣는다.
    let mut seen_controls: Vec<(usize, crate::desktop::driver::Role, String)> = Vec::new();
    let report = loop {
        rounds += 1;
        let halt = |stopped: Stop, notes: &Vec<String>| runner::RunReport { ran: from, of, stopped: Some(stopped), notes: notes.clone(), partial: None };

        // 5. 대상 고정
        let mut binding = {
            let (b, d) = (batch.clone(), driver.clone());
            match desktop_blocking(move || guard::bind_from(&b, &*d, from)).await {
                Ok(Ok(binding)) => Arc::new(binding),
                Ok(Err(stopped)) => break halt(stopped, &notes),
                Err(why) => return DesktopRun::Done(desktop_act_failure("os-error", why)),
            }
        };

        // 모델이 본 화면과 지금 첫 클릭 자리가 다르면 누르지 않는다(P4-10). 승인 카드를 내기 전에 본다 — 허용받은 뒤 거절하지 않는다.
        if from == 0 && screen_moved_since_seen(state, &batch, &binding, &driver.own_window_rects()) {
            let frame = driver.clone();
            let (max_edge, quality) = (desk.max_image_edge, desk.jpeg_quality);
            let shot = desktop_blocking(move || {
                frame.capture(None).ok().map(|f| (desktop_image(f.clone(), &frame.own_window_rects(), origin, max_edge, quality), f))
            })
            .await
            .ok()
            .flatten();
            let outcome = desktop_act_failure(
                "screen-changed-since-screenshot",
                "The place you were about to click looks different from the last image you saw, so nothing was sent. Look at the new image and plan again.",
            );
            return DesktopRun::Done(match shot {
                Some((Some((image, _)), raw)) => {
                    state.seen = Some((binding.display.grid, raw));
                    outcome.with_image(image)
                }
                _ => outcome,
            });
        }
        // 6~9. 위험 판정과 승인 카드
        let kinds = review::classify_batch(&batch, &binding);
        for target in &binding.targets {
            if let Some(control) = &target.control {
                seen_controls.retain(|(step, _, _)| *step != target.step + 1);
                seen_controls.push((target.step + 1, control.role, control.name.clone()));
            }
        }
        let pairs: Vec<_> = batch
            .steps
            .iter()
            .cloned()
            .zip(kinds.iter().copied())
            .enumerate()
            .filter(|(i, _)| *i >= from)
            .map(|(i, (step, kind))| {
                let click_safe = review::click_is_safe(&step, &binding, i);
                (step, kind, click_safe)
            })
            .collect();
        // plan/42 D-2: AUTO(모든 권한 허용)는 승인 카드를 내지 않는다. 대상 고정(`guard`)·`desktop-session` 표시·
        // 물리 Esc 중지는 안전 장치라 이 분기와 무관하게 그대로 동작한다.
        let asked = !ctx.settings.mode.grants_all_permissions()
            && (state.user_click.is_some() || review::batch_needs_review(&pairs, desk.ask_before));
        if asked {
            // `/click N`: 대상 창을 기록한 뒤 카드를 볼 수 있게 Connect Code 를 다시 앞으로. 허용하면 호스트가 대상 창을 되돌린다.
            if let Some(window) = state.user_click.as_ref().and_then(|c| c.card_window.clone()) {
                let d = driver.clone();
                let _ = desktop_blocking(move || d.activate(&window)).await;
            }
            let card = review::build_card(&batch, &kinds, &binding, from, lang, desk.approval_timeout_ms);
            match ask_input_approval(ctx, card, lang).await {
                CardWait::Aborted => return DesktopRun::Aborted,
                CardWait::TimedOut => {
                    let secs = desk.approval_timeout_ms / 1000;
                    return DesktopRun::Done(tools::ToolOutcome::err(
                        format!("No answer within {secs} seconds, so nothing was sent."),
                        report::not_sent_result_after(
                            &batch,
                            from,
                            "unanswered",
                            format!("No answer within {secs} seconds, so nothing {}was sent.", if from == 0 { "" } else { "more " }),
                            changed_any,
                            &notes,
                        ),
                    ));
                }
                CardWait::Answered(answer) => {
                    if !review::decide(&answer) {
                        let mut detail = "The user declined. Nothing was sent.".to_string();
                        if let Some(note) = answer.reason.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
                            let note: String = note.chars().take(500).collect();
                            detail.push_str(&format!(" User note: {note}"));
                        }
                        return DesktopRun::Done(tools::ToolOutcome::err(
                            detail.clone(),
                            report::not_sent_result_after(&batch, from, "denied", detail, changed_any, &notes),
                        ));
                    }
                }
            }
            // 10. 호스트가 포커스를 되돌린 화면이 기록과 같아질 때까지 기다린다 (ASK-10).
            let upto = binding.first_change.unwrap_or(usize::MAX);
            let (b, d, s, k) = (binding.clone(), driver.clone(), stop.clone(), bus.clone());
            match desktop_blocking(move || guard::rematch(&b, upto, &*d, &|| s.load(Ordering::SeqCst) || k.killed())).await {
                Ok(Ok(fresh)) => binding = Arc::new(fresh),
                Ok(Err(stopped)) => break halt(stopped, &notes),
                Err(why) => return DesktopRun::Done(desktop_act_failure("os-error", why)),
            }
        }

        // 11. 실행 — 앞뒤 화면을 비교한다.
        if from == 0 {
            let marks = crate::desktop::marks::of(&batch, &binding.display.grid);
            if !marks.is_empty() {
                emit_desktop_marks(ctx, marks, binding.display.grid);
            }
        }
        let (b, bind, d, s, from_now, k) = (batch.clone(), binding.clone(), driver.clone(), stop.clone(), from, bus.clone());
        let job = move || {
            let before = d.capture(None).ok();
            let report = runner::run_with(&b, &bind, from_now, &*d, &|| s.load(Ordering::SeqCst), Some(&k));
            let cancel = || s.load(Ordering::SeqCst);
            let after = crate::desktop::watch::settled(before.as_ref(), || d.capture(None).ok(), |ms| d.pause(ms), cancel);
            let masks = d.own_window_rects();
            (report, before, after, masks)
        };
        let (round, before, after, masks) = match desktop_blocking(job).await {
            Ok(done) => done,
            Err(why) => return DesktopRun::Done(desktop_act_failure("os-error", why)),
        };
        match (&before, &after) {
            (Some(b), Some(a)) => changed_any |= runner::screen_changed(b, a),
            _ => compare_failed = true,
        }
        notes.extend(round.notes.iter().cloned());
        last_round_after_ok = after.is_some();
        if after.is_some() {
            last_after = after.map(|frame| (frame, masks));
        }
        // 12. 앞 단계가 화면을 바꿨다 — 그 뒤 단계를 새 기록으로 다시 승인받는다. 라운드 수는 단계 수가 상한이다.
        if let Some(Stop::NeedsApproval { from: next }) = round.stopped {
            if next >= from && rounds <= of {
                from = next;
                continue;
            }
        }
        break runner::RunReport { notes: notes.clone(), ..round };
    };

    if bus.killed() {
        // 감시 스레드의 중지 기록을 기다리지 않는다 — 지금 여기서도 남겨 두면 호출자의 중지 처리가 바로 읽는다.
        let _ = control::write_abort(ctx.control_file);
        return DesktopRun::Aborted;
    }
    if matches!(report.stopped, Some(Stop::Cancelled)) {
        return DesktopRun::Aborted;
    }

    // 13. 결과 — 멈췄더라도 지금 화면을 보낸다 (STOP-5).
    let (max_edge, quality) = (desk.max_image_edge, desk.jpeg_quality);
    let image_is_old = report::image_is_stale(last_after.is_some(), last_round_after_ok);
    let frame = match last_after {
        Some(pair) => Some(pair),
        None => {
            let d = driver.clone();
            desktop_blocking(move || d.capture(None).ok().map(|frame| (frame, d.own_window_rects())))
                .await
                .ok()
                .flatten()
        }
    };
    // 다음 묶음이 이 화면을 기준으로 한다. 스크린샷 없이 시작하면 `state.grid` 가 비어 있으므로 사각형은 드라이버에서
    // 읽는다 — 그러지 않으면 결과 이미지를 보내고도 "본 화면과 달라졌는가" 검사가 꺼진다(plan/47 D-02).
    let shown = {
        let d = driver.clone();
        desktop_blocking(move || d.display().ok().map(|display| display.grid)).await.ok().flatten()
    };
    state.seen = frame.as_ref().and_then(|(f, _)| shown.map(|rect| (rect, f.clone())));
    let image = match frame {
        Some((frame, masks)) => desktop_blocking(move || desktop_image(frame, &masks, origin, max_edge, quality)).await.ok().flatten(),
        None => None,
    };
    let masked = image.as_ref().is_some_and(|(_, masked)| *masked);
    let image = image.map(|(image, _)| image);
    let mut report = report;
    if image.is_none() {
        report.notes.push(report::NO_IMAGE_NOTE.to_string());
    } else if image_is_old {
        report.notes.push(report::STALE_IMAGE_NOTE.to_string());
    }
    // 변화가 보였다면 비교는 성공한 것이다. 못 봤고 비교도 한 번 실패했다면 "변화 없음"이 아니라 "모름"이다.
    let compared = if changed_any || !compare_failed { Some(changed_any) } else { None };
    let mut result = report::result_json_compared(&batch, &report, compared, 0);
    if desk.share_control_names {
        result["controls"] = report::controls_json(&seen_controls, report.ran);
    }
    if masked {
        result["maskedOwnWindow"] = json!(true);
        if let Some(notes) = result["notes"].as_array_mut() {
            notes.push(json!(report::MASKED_NOTE));
        }
    }
    let message = report::summary(&report);
    let outcome = if report.stopped.is_none() { tools::ToolOutcome::ok(message, result) } else { tools::ToolOutcome::err(message, result) };
    DesktopRun::Done(match image {
        Some(image) => outcome.with_image(image),
        None => outcome,
    })
}

/// 질문 — 웹뷰에 내고 조종 파일에서 답을 기다린다.
/// `None` 은 중단 — 조종 파일에서 `abort-redirect` 가 왔다.
#[allow(clippy::too_many_arguments)]
async fn ask_user(
    renderer: &mut WebviewRenderer,
    control_file: &Path,
    input: &Value,
    terminal: bool,
    // RC-1(실행 QA 4차 2026-12-03): 답을 받을 통로(조종 채널 — `--interactive-control` +
    // json|webview)가 있는가. 없으면 카드를 기다릴 이유가 없다.
    host_control: bool,
    // RC-5: `--answer <value>` — 실행 전에 사용자가 명시한 답. 원본 `CliQuestionHandler` 처럼
    // 다른 모든 갈래보다 먼저 쓴다(명시 지정이 채널보다 우선하는 저장소 규칙).
    cli_answer: Option<&str>,
    card_wait_ms: u64,
    // DL-03(코드감사 2026-12-01): 질문 대기 중 도착한 `queue`/`inject` 프롬프트와
    // `abort-redirect`의 새 지시문을 버리지 않고 여기 적재한다.
    queue: &mut crate::p16_admission::PromptQueue,
    cancel_tx: &tokio::sync::watch::Sender<bool>,
) -> anyhow::Result<Option<String>> {
    if let Some(answer) = cli_answer {
        return Ok(Some(answer.to_string()));
    }
    // 터미널 모드 — stdin 에서 답변(원본 `CliQuestionHandler`).
    if terminal {
        let question = input["question"].as_str().unwrap_or("");
        let choices: Vec<String> = question_choices(input);
        let default = question_default_answer(input);
        // H-4: 중지나 대기 상한(`card_wait_ms`)이 지나면 기본 답으로 마무리한다(예전엔 영구 대기).
        // 단 Ctrl+C(`cancel_tx`)로 끊겼을 때는 기본 답(`"진행"` 등)을 고르지 않고 중지(`None`)를 돌려준다(P1-2).
        let stop_rx = cancel_tx.subscribe();
        let mut read = crate::tty::stdin_lines_until(move || *stop_rx.borrow(), Duration::from_millis(card_wait_ms));
        let answer = run_blocking_safe(|| crate::tty::prompt_question(&mut read, question, &choices, &default));
        if *cancel_tx.borrow() {
            return Ok(None);
        }
        return Ok(Some(answer));
    }
    let question_id = uuid::Uuid::new_v4().simple().to_string();
    renderer.event(&json!({
        "type": "user-question",
        "questionId": question_id,
        "question": input["question"].as_str().unwrap_or(""),
        "choices": question_choices(input),
        "defaultAnswer": input.get("defaultAnswer").cloned().unwrap_or(Value::Null),
        "timeoutMs": card_wait_ms,
    }));
    // RC-1: 비대화형(조종 채널 없음 · 터미널 아님) — 아무도 답할 수 없으므로 상한(기본 300초)을
    // 기다리지 않고 바로 기본 답으로 진행한다. 승인 카드가 비대화형에서 즉시 결정되는 것과 같다.
    // 결과는 예전의 "상한 경과" 갈래와 같다(기본 답, 없으면 빈 답 — answered:false).
    if !host_control {
        let default = question_default_answer(input);
        renderer.event(&json!({
            "type": "user-answer",
            "questionId": question_id,
            "answered": !default.is_empty(),
        }));
        return Ok(Some(default));
    }
    let deadline = tokio::time::Instant::now() + Duration::from_millis(card_wait_ms);
    let mut pending = crate::p16_admission::PendingInteractions::new();
    pending.register(&question_id, crate::p16_admission::InteractionKind::Question);
    loop {
        let msgs = read_inbox(control_file);
        // DL-03(코드감사 2026-12-01): 질문 카드 대기 중에도 check_permission 과 같은 분류를
        // 적용한다 — `queue`/`inject` 는 큐에 적재하고, abort-redirect 의 새 지시문은
        // 카드를 취소하며 큐 맨 앞에 넣는다(둘 다 이전엔 조용히 사라졌다).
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
        // 다른 곳(병렬 하위 에이전트의 중지 등)에서 이미 중지됐으면 이 카드도 거둔다.
        if abort_found.is_none() && (*cancel_tx.borrow() || control::shutdown_requested(control_file)) {
            abort_found = Some((String::new(), Vec::new()));
        }
        if let Some((text, ids)) = abort_found {
            // 웹뷰 질문 카드가 남지 않게 취소 결과를 내보낸다.
            pending.abort_all();
            if !text.trim().is_empty() {
                queue.enqueue_front_ids(&text, crate::p16_admission::QueuedPromptMode::Queue, None, false, ids);
            }
            let _ = cancel_tx.send(true);
            renderer.event(&json!({
                "type": "user-answer",
                "questionId": question_id,
                "answered": false,
            }));
            return Ok(None);
        }
        for msg in &msgs {
            for r in crate::p16_admission::parse_control_responses(msg) {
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
            let default = question_default_answer(input);
            renderer.event(&json!({
                "type": "user-answer",
                "questionId": question_id,
                "answered": !default.is_empty(),
            }));
            return Ok(Some(default));
        }
        let _ = control::wait_inbox_event(control_file, Duration::from_millis(POLL_MS)).await;
    }
}

/// 계획 확인 카드의 선택지 — 화면 언어로 (진행, 중단).
fn plan_confirm_choices() -> (String, String) {
    (crate::i18n::tr("진행", "Proceed"), crate::i18n::tr("중단", "Abort"))
}

/// 계획 확인 답이 "중단" 인가 — 한·영 선택지와 흔한 입력(터미널 직접 입력)을 모두 받는다 (E-1).
fn is_plan_abort_answer(answer: &str) -> bool {
    let a = answer.trim();
    ["중단", "취소", "abort", "cancel", "no", "n", "stop"]
        .iter()
        .any(|w| a.eq_ignore_ascii_case(w))
}

/// 질문에 답이 없을 때(비대화형 · 대기 상한 경과 · 기본 답 없음) 모델에게 돌려주는 말 (W-2).
const NO_ANSWER_NOTICE: &str =
    "No one could answer (non-interactive or the wait expired). Decide with your best assumption and state it.";

/// 질문 도구 입력의 기본 답 — `defaultAnswer` 또는 `default_answer`, 없으면 빈 문자열.
fn question_default_answer(input: &Value) -> String {
    input["defaultAnswer"]
        .as_str()
        .or_else(|| input["default_answer"].as_str())
        .unwrap_or("")
        .to_string()
}

/// 질문 도구 입력의 선택지 — 스키마 이름 `choices` 를 우선하고, 모델이 흔히 쓰는 `options` 도 받는다 (BUG-008:
/// 이름이 달라 선택지가 조용히 사라지면 카드가 자유 입력칸만 보였다). 항목은 문자열이거나 `label`/`value`/`text` 를 가진 객체.
fn question_choices(input: &Value) -> Vec<String> {
    let list = ["choices", "options"]
        .iter()
        .find_map(|k| input.get(*k).and_then(Value::as_array).filter(|a| !a.is_empty()));
    list.map(|a| {
        a.iter()
            .filter_map(|c| {
                c.as_str()
                    .or_else(|| ["label", "value", "text"].iter().find_map(|k| c.get(*k).and_then(Value::as_str)))
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from)
            })
            .collect()
    })
    .unwrap_or_default()
}

/// `/rename` 인자의 제목 — 앞뒤 공백과 한 쌍의 바깥 따옴표(`"…"` · `'…'` · `“…”`)를 걷어 낸다.
fn rename_title(raw: &str) -> &str {
    let t = raw.trim();
    let inner = [('"', '"'), ('\'', '\''), ('\u{201c}', '\u{201d}')]
        .iter()
        .find_map(|(open, close)| t.strip_prefix(*open).and_then(|r| r.strip_suffix(*close)));
    inner.unwrap_or(t).trim()
}

/// 이 실행에 질문 · 승인 카드를 받을 조종 채널이 있는가 — `gate_context` 의 `host_control` 과 같은 판정.
fn has_host_control(args: &crate::args::CliArgs) -> bool {
    args.interactive_control && matches!(args.output_format.as_str(), "json" | "webview")
}

/// 앞이 도구 호출 앞의 말이었으면(`pending`) 새 글 앞에 빈 줄을 넣는다. 예전엔 "확인하겠습니다.add 함수는"
/// 처럼 붙어 CLI 요약·다시 그리기에 그대로 나갔다 (43차 QA).
fn break_segment(acc: &mut String, pending: &mut bool, piece: &str) {
    if *pending && !piece.is_empty() {
        if !acc.is_empty() && !acc.ends_with('\n') {
            acc.push_str("\n\n");
        }
        *pending = false;
    }
}

/// 중단/잘림 이어쓰기 시 이전 응답 꼬리와 새 응답 머리 간 중복 구간(16~400자)을 제거해 병합 (`BUG-048`).
pub(crate) fn append_dedup_overlap(acc: &mut String, piece: &str) {
    if acc.is_empty() {
        acc.push_str(piece);
        return;
    }
    if piece.is_empty() {
        return;
    }
    let acc_chars: Vec<char> = acc.chars().collect();
    let piece_chars: Vec<char> = piece.chars().collect();
    let max_k = acc_chars.len().min(piece_chars.len()).min(400);
    let mut overlap = 0usize;
    for k in (16..=max_k).rev() {
        if acc_chars[acc_chars.len() - k..] == piece_chars[..k] {
            overlap = k;
            break;
        }
    }
    for ch in &piece_chars[overlap..] {
        acc.push(*ch);
    }
}

/// plan/05 §3.3: `--daemon` 턴 경계 증분 리로드용 파일 `(mtime_nanos, len)` + `mcp_revision` 스탬프.
#[derive(Debug, Clone, PartialEq, Eq)]
struct DaemonReloadStamp {
    config: (Option<u128>, u64),
    hooks: (Option<u128>, u64),
    shared_hooks: (Option<u128>, u64),
    undo: (Option<u128>, u64),
    trust: (Option<u128>, u64),
    exec_trust: (Option<u128>, u64),
    session: (Option<u128>, u64),
    journal: (Option<u128>, u64),
    run_history: (Option<u128>, u64),
    mcp_revision: u64,
    /// 훅·MCP 서버를 정의하는 그 밖의 파일들.
    sources: [(Option<u128>, u64); 5],
}

impl DaemonReloadStamp {
    fn file_stamp(path: &Path) -> (Option<u128>, u64) {
        match std::fs::metadata(path) {
            Ok(m) => {
                let mt = m
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_nanos());
                (mt, m.len())
            }
            Err(_) => (None, 0),
        }
    }

    fn capture(config_arg: &Option<std::path::PathBuf>, cwd: &Path, session_file: &Path) -> Self {
        let cfg_path = config_arg
            .clone()
            .unwrap_or_else(crate::session::shared_config_path);
        let ws_root = crate::storage::root(cwd);
        let data_root = crate::session::data_root();
        DaemonReloadStamp {
            config: Self::file_stamp(&cfg_path),
            hooks: Self::file_stamp(&crate::storage::root(&cwd).join("hooks.json")),
            shared_hooks: Self::file_stamp(&crate::storage::settings_root(cwd).join("hooks.json")),
            undo: Self::file_stamp(&ws_root.join("undo.json")),
            trust: Self::file_stamp(&crate::trust::TrustStore::store_path(cwd)),
            exec_trust: Self::file_stamp(&data_root.join("exec-trust.json")),
            session: Self::file_stamp(session_file),
            journal: Self::file_stamp(&ws_root.join("journal.json")),
            run_history: Self::file_stamp(&data_root.join("logs").join("run-history.jsonl")),
            mcp_revision: crate::mcp_host::revision(),
            sources: [
                cwd.join(".mcp.json"),
                cwd.join(".claude").join("hooks.json"),
                cwd.join(".claude").join("settings.json"),
                cwd.join(".claude").join("settings.local.json"),
                crate::claude_compat::registry_file_path(cwd),
            ]
            .map(|path| Self::file_stamp(&path)),
        }
    }

    /// 엔진이 실행 중에 스스로 쓰는 항목(되돌리기·세션·저널·실행 이력)만 `fresh` 값으로 바꾼다.
    /// 다른 프로세스(데스크톱·사용자)가 쓰는 설정·훅·신뢰·MCP 항목은 그대로 둬, 실행 중의 외부
    /// 변경이 다음 턴 비교에서 드러나게 한다. 신뢰 파일은 엔진도 쓰지만("항상 허용") 다시 읽어도
    /// 같은 내용이라 무해하고, 놓치는 쪽이 결함이다.
    fn with_own_writes_from(self, fresh: DaemonReloadStamp) -> DaemonReloadStamp {
        DaemonReloadStamp {
            undo: fresh.undo,
            session: fresh.session,
            journal: fresh.journal,
            run_history: fresh.run_history,
            ..self
        }
    }
}

/// plan/03 §3.5-2: Stage 2 LLM 요약기 — 현재 프로바이더로 압축 구간을 요약한다. 요약 중임을
/// 화면에 먼저 알린다(모델이 느리면 이 시간이 무언 정지처럼 보이므로).
struct ProviderCompactSummarizer<'a> {
    provider: &'a Provider,
    renderer: &'a mut WebviewRenderer,
    cancel: tokio::sync::watch::Receiver<bool>,
    timeout: Duration,
    max_input_chars: usize,
    target_words: usize,
    /// plan2 P2-13: 직전 요청의 `(메시지, 도구)` — 있으면 이 앞부분을 재사용해 요약한다.
    fork: Option<(Vec<Value>, Vec<Value>)>,
}

impl crate::compact::CompactSummarizer for ProviderCompactSummarizer<'_> {
    fn summarize<'b>(
        &'b mut self,
        dropped: &'b [Value],
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<String, crate::compact::SummaryError>> + 'b>>
    {
        use crate::compact::SummaryError;
        Box::pin(async move {
            if *self.cancel.borrow() {
                return Err(SummaryError::Cancelled);
            }
            self.renderer.event(&json!({
                "type": "userMessage",
                "event": {
                    "message": crate::i18n::tr(&format!("컨텍스트 압축: 이전 대화 {}건을 모델로 요약하는 중…", dropped.len()), &format!("Compacting: summarising {} earlier message(s) with the model…", dropped.len())),
                    "level": "info",
                },
            }));
            let mut max_input_chars = self.max_input_chars;
            let fork = self.fork.take();
            // 요약은 실서버에서 1~2분 걸린다 — 그동안 화면이 멈춘 것처럼 보이지 않게 진행 상태를 낸다.
            self.renderer.event(&crate::webview_protocol::make_progress(
                "compact-summary", "compact-summary", &crate::i18n::tr("컨텍스트 요약 중… (모델 응답을 기다리는 중입니다)", "Summarising the context… (waiting for the model)"), "running", Some("compact-summary"),
            ));
            let started = std::time::Instant::now();
            // plan2 P2-13: 먼저 앞부분을 공유하는 요청을 쓰고, 거절되거나 도구만 부르면 따로 요약한다.
            let mut forked = None;
            if let Some((history, tools)) = fork {
                let request = crate::compact::fork_summary_request(&history, self.target_words);
                let first = tokio::time::timeout(self.timeout, self.provider.chat(&request, &tools, &self.cancel)).await;
                let usable = match &first {
                    Err(_) => true, // 시간 초과 — 한 번 더 기다리게 하지 않는다.
                    Ok(Ok(turn)) => turn.tool_calls.is_empty() && !turn.text.trim().is_empty(),
                    Ok(Err(_)) => *self.cancel.borrow(),
                };
                if usable {
                    forked = Some(first);
                }
            }
            let used_fork = forked.is_some();
            let mut msgs = crate::compact::llm_summary_request(dropped, max_input_chars, self.target_words);
            let mut outcome = match forked {
                Some(outcome) => outcome,
                None => tokio::time::timeout(self.timeout, self.provider.chat(&msgs, &[], &self.cancel)).await,
            };
            // plan2 P2-17: 요약 요청 자체가 창을 넘으면 대본을 절반으로 줄여 두 번까지 다시 묻는다.
            for _ in 0..2 {
                let too_long = matches!(&outcome, Ok(Err(e)) if crate::p11_runtime::is_context_overflow_error(&e.to_string()));
                if used_fork || !too_long || *self.cancel.borrow() {
                    break;
                }
                max_input_chars /= 2;
                msgs = crate::compact::llm_summary_request(dropped, max_input_chars, self.target_words);
                outcome = tokio::time::timeout(self.timeout, self.provider.chat(&msgs, &[], &self.cancel)).await;
            }
            let ok = matches!(&outcome, Ok(Ok(turn)) if !turn.text.trim().is_empty());
            let cancelled = *self.cancel.borrow();
            self.renderer.event(&compact_summary_closing(ok, cancelled, started.elapsed()));
            match outcome {
                Err(_) => Err(SummaryError::Failed(format!("{}ms 시간 초과", self.timeout.as_millis()))),
                Ok(Err(_)) if *self.cancel.borrow() => Err(SummaryError::Cancelled),
                Ok(Err(e)) => Err(SummaryError::Failed(crate::provider::truncate(&e.to_string(), 200))),
                Ok(Ok(turn)) if turn.text.trim().is_empty() && !turn.tool_calls.is_empty() => {
                    Err(SummaryError::Failed("요약 대신 도구 호출".to_string()))
                }
                Ok(Ok(turn)) => Ok(turn.text),
            }
        })
    }
}

/// A-02: a tool that panics on the sequential path used to unwind the whole agent task. Turn the
/// panic into an error result the model can read (the read-only worker path already does this).
fn catch_tool_panic(name: &str, f: impl FnOnce() -> tools::ToolOutcome) -> tools::ToolOutcome {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or_else(|payload| {
        let detail = payload
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_default();
        tools::ToolOutcome::err(format!("{name} panicked: {detail}"), json!({}))
    })
}

/// 멀티스레드 Tokio 런타임에서는 `block_in_place`로 워커 기아를 막고,
/// 단일스레드 테스트 런타임(`current_thread`)에서는 패닉 없이 직접 실행한다.
pub(crate) fn run_blocking_safe<F, R>(f: F) -> R
where
    F: FnOnce() -> R,
{
    let is_multi_thread = tokio::runtime::Handle::try_current()
        .map(|h| h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread)
        .unwrap_or(false);
    if is_multi_thread {
        tokio::task::block_in_place(f)
    } else {
        f()
    }
}

/// plan/01 §3.2: `ToolExecutor`의 가변 상태를 건드리지 않고 워커 스레드에서 안전하게
/// 병렬 선실행할 수 있는 순수 읽기 전용 도구인지 판별한다.
fn is_parallel_stateless_readonly_tool(
    raw_name: &str,
    input: &Value,
    perm_mode: crate::config::PermissionMode,
) -> bool {
    let norm = tools::normalize_tool_name(raw_name);
    match norm.as_str() {
        "read_file"
        | "list_dir"
        | "glob"
        | "grep"
        | "web_fetch"
        | "web_search"
        | "brain_query"
        | "brain_read"
        | "skill_lookup"
        | "lsp_diagnostics"
        | "lsp_symbols"
        | "lsp_goto_definition"
        | "lsp_find_references"
        | "lsp_definition"
        | "lsp_references"
        | "lsp_hover"
        | "context_restore" => true,
        "bash" => {
            perm_mode != crate::config::PermissionMode::ReadOnly
                && crate::shell_readonly::is_shell_command_readonly(
                    input["command"].as_str().unwrap_or(""),
                )
                && tools::validate_tool_input(raw_name, input).is_none()
        }
        _ => false,
    }
}

fn tool_cap_for_name(settings: &crate::config::Settings, tool_name: &str) -> u32 {
    let cap_key = match tool_name {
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
    settings
        .raw_u64(cap_key, settings.raw_u64("runtime.maxToolCallsPerRunDefault", 999))
        .max(1) as u32
}

/// 읽기 전용 선실행 판정 — 병렬 배치(§3.2)와 스트림 조기 실행(§3.4)이 같은 규칙을 쓴다.
enum ReadonlyPrefetchGate {
    Spawn,
    Cached(tools::ToolOutcome),
    Stop,
}

/// 호출 상한·상태 없는 읽기 전용 도구·작업공간 실행 승인·`PRE_TOOL_USE` 훅·정책 즉시 `Allow`
/// 를 모두 통과해야 `Spawn`. `projected_counts` 는 이 호출만큼 늘어난다.
fn readonly_prefetch_gate(
    tc: &crate::provider::ToolCall,
    executor: &tools::ToolExecutor,
    hooks: &crate::hooks::HookExecutor,
    settings: &crate::config::Settings,
    args: &crate::args::CliArgs,
    cwd: &Path,
    projected_counts: &mut std::collections::HashMap<String, u32>,
) -> ReadonlyPrefetchGate {
    let count = projected_counts.entry(tc.name.clone()).or_insert(0);
    *count += 1;
    if *count > tool_cap_for_name(settings, &tc.name) {
        return ReadonlyPrefetchGate::Stop;
    }
    if !is_parallel_stateless_readonly_tool(&tc.name, &tc.input, settings.permission_mode) {
        return ReadonlyPrefetchGate::Stop;
    }
    if executor.exec_item(&tc.name, &tc.input, cwd).is_some() {
        return ReadonlyPrefetchGate::Stop;
    }
    if !hooks.matching(crate::hooks::PRE_TOOL_USE, Some(&tc.name)).is_empty() {
        return ReadonlyPrefetchGate::Stop;
    }
    let host_control = args.interactive_control
        && matches!(args.output_format.as_str(), "json" | "webview");
    let spec_permission = executor
        .registry()
        .get(&tc.name)
        .map(|s| s.permission.as_str())
        .unwrap_or("write");
    let base_policy = crate::permissions::PermissionPolicy::new_with(
        settings.permission_mode,
        settings.mode,
        args.terminal,
        args.output_format == "json",
        &settings.default_action,
        host_control,
    )
    .with_yes(args.yes)
    .with_run_settings(settings);
    let outside_read = (spec_permission == "read"
        && crate::permissions::reads_outside(&tc.input, cwd, &[]))
        || (spec_permission == "execute"
            && crate::permissions::shell_reads_outside(
                tc.input["command"].as_str().unwrap_or(""),
                cwd,
                &[],
            ));
    let policy = if outside_read {
        base_policy.with_read_roots(tools::outside_read_roots(cwd, settings))
    } else {
        base_policy
    };
    if policy.evaluate(&tc.name, spec_permission, &tc.input, cwd)
        != crate::permissions::PolicyDecision::Allow
    {
        return ReadonlyPrefetchGate::Stop;
    }
    if tools::normalize_tool_name(&tc.name) == "read_file" {
        if let Some(hit) = executor.try_read_file_cached(cwd, &tc.input) {
            return ReadonlyPrefetchGate::Cached(hit);
        }
    }
    ReadonlyPrefetchGate::Spawn
}

/// plan/01 §3.4 (M-6): 스트림 조기 실행 대상 — 상태 없는 읽기 전용 도구 중 **프로세스 안에서
/// 끝나는 로컬 읽기**만. `bash`(셸 실행)와 `web_fetch`·`web_search`(외부 네트워크)는 응답이 다
/// 끝난 뒤 기존 경로로만 실행한다 — 스트림이 실패해 재시도되면 조기 실행분은 버려지는데,
/// 그 사이 외부로 나간 요청·프로세스는 되돌릴 수 없기 때문이다.
fn is_stream_prefetch_tool(name: &str) -> bool {
    !matches!(
        tools::normalize_tool_name(name).as_str(),
        "bash" | "shell" | "powershell" | "web_fetch" | "web_search"
    )
}

/// plan/01 §3.4 (M-6): 응답 스트림 도중 인자가 확정된 읽기 전용 도구를 미리 실행한다.
///
/// 앞에서부터 **끊김 없이** 조기 실행 가능한 호출만 시작한다(대기 중인 변이 도구 뒤의 읽기를
/// 앞당기지 않는다). 시작한 작업은 스트림 시도가 실패·중단되면 이 값과 함께 버려지고(`JoinSet`
/// drop = abort), 성공하면 [`StreamPrefetched`] 로 넘어가 최종 호출과 대조된다.
struct StreamPrefetch<'a> {
    executor: &'a tools::ToolExecutor,
    hooks: &'a crate::hooks::HookExecutor,
    settings: &'a crate::config::Settings,
    args: &'a crate::args::CliArgs,
    cwd: &'a Path,
    cancel_rx: tokio::sync::watch::Receiver<bool>,
    projected_counts: std::collections::HashMap<String, u32>,
    next_index: usize,
    blocked: bool,
    shared_settings: Option<std::sync::Arc<crate::config::Settings>>,
    sem: std::sync::Arc<tokio::sync::Semaphore>,
    pending: StreamPrefetched,
}

/// 스트림 도중 시작된 조기 실행 — `index → 그때의 호출` 과 실행 중인 작업.
#[derive(Default)]
struct StreamPrefetched {
    started: std::collections::HashMap<usize, (crate::provider::ToolCall, tokio::task::AbortHandle)>,
    join_set: tokio::task::JoinSet<(usize, tools::ToolOutcome)>,
}

impl<'a> StreamPrefetch<'a> {
    #[allow(clippy::too_many_arguments)]
    fn new(
        executor: &'a tools::ToolExecutor,
        hooks: &'a crate::hooks::HookExecutor,
        settings: &'a crate::config::Settings,
        args: &'a crate::args::CliArgs,
        cwd: &'a Path,
        cancel_rx: &tokio::sync::watch::Receiver<bool>,
        existing_counts: &std::collections::HashMap<String, u32>,
        max_concurrency: usize,
    ) -> Self {
        StreamPrefetch {
            executor,
            hooks,
            settings,
            args,
            cwd,
            cancel_rx: cancel_rx.clone(),
            projected_counts: existing_counts.clone(),
            next_index: 0,
            blocked: false,
            shared_settings: None,
            sem: std::sync::Arc::new(tokio::sync::Semaphore::new(max_concurrency.max(1))),
            pending: StreamPrefetched::default(),
        }
    }

    /// `ToolCallReady` 하나 — 조건이 맞으면 실행을 시작하고, 아니면 이후 호출은 모두 기존 경로로.
    fn offer(&mut self, index: usize, call: crate::provider::ToolCall) {
        if self.blocked || index != self.next_index || *self.cancel_rx.borrow() {
            self.blocked = true;
            return;
        }
        self.next_index += 1;
        if !is_stream_prefetch_tool(&call.name)
            || tools::classify_tool_concurrency(&call.name, &call.input)
                != tools::ToolConcurrency::SafeReadOnly
        {
            self.blocked = true;
            return;
        }
        match readonly_prefetch_gate(
            &call,
            self.executor,
            self.hooks,
            self.settings,
            self.args,
            self.cwd,
            &mut self.projected_counts,
        ) {
            ReadonlyPrefetchGate::Stop => self.blocked = true,
            // 캐시로 바로 답할 수 있는 읽기는 기존 경로가 같은 캐시로 처리한다.
            ReadonlyPrefetchGate::Cached(_) => {}
            ReadonlyPrefetchGate::Spawn => self.spawn(index, call),
        }
    }

    fn spawn(&mut self, index: usize, call: crate::provider::ToolCall) {
        let settings = std::sync::Arc::clone(
            self.shared_settings
                .get_or_insert_with(|| std::sync::Arc::new(self.settings.clone())),
        );
        let name = call.name.clone();
        let input = call.input.clone();
        let cwd = self.cwd.to_path_buf();
        let perm = self.settings.permission_mode;
        let sem = std::sync::Arc::clone(&self.sem);
        let handle = self.pending.join_set.spawn(async move {
            let Ok(_permit) = sem.acquire_owned().await else {
                return (index, tools::ToolOutcome::err("stream prefetch semaphore closed", json!({})));
            };
            let out = tokio::task::spawn_blocking(move || {
                tools::execute_stateless_readonly(&name, &input, &cwd, perm, Some(&settings))
            })
            .await
            .unwrap_or_else(|e| tools::ToolOutcome::err(format!("tool worker panicked: {e}"), json!({})));
            (index, out)
        });
        self.pending.started.insert(index, (call, handle));
    }

    fn finish(self) -> StreamPrefetched {
        self.pending
    }
}

impl StreamPrefetched {
    fn is_empty(&self) -> bool {
        self.started.is_empty()
    }

    /// 최종 호출과 대조해 결과를 모은다. 같은 자리의 호출이 id·이름·입력까지 **똑같을 때만**
    /// 쓰고, 다르면 그 작업을 취소하고 버린다(기존 경로가 최종 호출로 다시 실행한다).
    /// 반환: `(index → 결과, 대기 중 사용자 중단 여부)`.
    async fn collect(
        self,
        final_calls: &[crate::provider::ToolCall],
        control_file: &Path,
        cancel_tx: &tokio::sync::watch::Sender<bool>,
        cancel_rx: &tokio::sync::watch::Receiver<bool>,
    ) -> (std::collections::HashMap<usize, tools::ToolOutcome>, bool) {
        // 대기 중에도 조종 파일의 중단 요청을 본다 (병렬 배치 선실행과 같은 방식).
        let poll_ctl = control_file.to_path_buf();
        let poll_tx = cancel_tx.clone();
        let abort_poller = tokio::spawn(async move {
            loop {
                if control::has_pending_abort(&poll_ctl) {
                    let _ = poll_tx.send(true);
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        });
        let res = self.collect_inner(final_calls, cancel_rx).await;
        abort_poller.abort();
        res
    }

    async fn collect_inner(
        mut self,
        final_calls: &[crate::provider::ToolCall],
        cancel_rx: &tokio::sync::watch::Receiver<bool>,
    ) -> (std::collections::HashMap<usize, tools::ToolOutcome>, bool) {
        let mut keep = std::collections::HashSet::new();
        for (index, (call, handle)) in &self.started {
            let same = final_calls.get(*index).is_some_and(|f| {
                f.id == call.id && f.name == call.name && f.input == call.input
            });
            if same {
                keep.insert(*index);
            } else {
                handle.abort();
            }
        }
        let mut results = std::collections::HashMap::new();
        let mut rx = cancel_rx.clone();
        loop {
            if *rx.borrow_and_update() {
                self.join_set.abort_all();
                return (results, true);
            }
            tokio::select! {
                next = self.join_set.join_next() => match next {
                    Some(Ok((index, out))) => {
                        if keep.contains(&index) {
                            results.insert(index, out);
                        }
                    }
                    Some(Err(_)) => {}
                    None => break,
                },
                _ = async {
                    if rx.wait_for(|v| *v).await.is_err() {
                        std::future::pending::<()>().await;
                    }
                } => {
                    self.join_set.abort_all();
                    return (results, true);
                }
            }
        }
        (results, false)
    }
}

/// plan/01 §3.2: 연속된 `ExecutionBatch::Parallel` 구간 중 정책이 즉시 `Allow`이고
/// `PRE_TOOL_USE` 훅·작업공간 실행 승인·호출 상한에 걸리지 않는 순수 읽기 전용 도구들을
/// `tokio::task::JoinSet` + `Semaphore(max_concurrency)`로 병렬 선실행한다.
/// 반환: `(tc_idx -> (ToolOutcome, aborted), aborted_during_batch)`.
#[allow(clippy::too_many_arguments)]
async fn prefetch_readonly_batch(
    tool_calls: &[crate::provider::ToolCall],
    batch_indices: &[usize],
    executor: &tools::ToolExecutor,
    hooks: &crate::hooks::HookExecutor,
    settings: &crate::config::Settings,
    args: &crate::args::CliArgs,
    cwd: &Path,
    control_file: &Path,
    cancel_tx: &tokio::sync::watch::Sender<bool>,
    cancel_rx: &tokio::sync::watch::Receiver<bool>,
    existing_counts: &std::collections::HashMap<String, u32>,
    max_concurrency: usize,
) -> (std::collections::HashMap<usize, (tools::ToolOutcome, bool)>, bool) {
    let mut results = std::collections::HashMap::new();
    let mut projected_counts = existing_counts.clone();
    let mut cached_hits: Vec<(usize, tools::ToolOutcome)> = Vec::new();
    let mut to_spawn: Vec<usize> = Vec::new();

    // 선행 호출이 승인/훅/상한에 걸리면 그 뒤의 외부 네트워크·셸 호출을 미리 실행하면 안 되므로
    // 중단 없이 즉시 허용되는 앞쪽 접두사만 병렬 선실행한다.
    for &idx in batch_indices {
        match readonly_prefetch_gate(&tool_calls[idx], executor, hooks, settings, args, cwd, &mut projected_counts) {
            ReadonlyPrefetchGate::Stop => break,
            ReadonlyPrefetchGate::Cached(hit) => cached_hits.push((idx, hit)),
            ReadonlyPrefetchGate::Spawn => to_spawn.push(idx),
        }
    }

    // 실제 병렬 스폰 대상이 2건 미만이면 오버헤드 없이 기존 순차 경로를 그대로 탄다(단, 캐시 히트는 활용 가능).
    if to_spawn.len() + cached_hits.len() < 2 || to_spawn.is_empty() {
        return (results, false);
    }
    for (idx, hit) in cached_hits {
        results.insert(idx, (hit, false));
    }

    let poll_ctl = control_file.to_path_buf();
    let poll_tx = cancel_tx.clone();
    let abort_poller = tokio::spawn(async move {
        loop {
            if control::has_pending_abort(&poll_ctl) {
                let _ = poll_tx.send(true);
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    });

    let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(max_concurrency.max(1)));
    let shared_settings = std::sync::Arc::new(settings.clone());
    let mut join_set: tokio::task::JoinSet<(usize, tools::ToolOutcome, bool)> =
        tokio::task::JoinSet::new();

    for idx in to_spawn {
        let tc = &tool_calls[idx];
        let name = tc.name.clone();
        let input = tc.input.clone();
        let cwd_c = cwd.to_path_buf();
        let perm = settings.permission_mode;
        let settings_c = std::sync::Arc::clone(&shared_settings);
        let ctrl_c = control_file.to_path_buf();
        let rx_c = cancel_rx.clone();
        let sem_c = std::sync::Arc::clone(&sem);
        join_set.spawn(async move {
            let Ok(_permit) = sem_c.acquire_owned().await else {
                return (
                    idx,
                    tools::ToolOutcome::err("parallel tool semaphore closed", json!({})),
                    false,
                );
            };
            if *rx_c.borrow() {
                return (
                    idx,
                    tools::ToolOutcome::err("사용자가 실행을 중지했습니다.", json!({ "aborted": true })),
                    true,
                );
            }
            if tools::normalize_tool_name(&name) == "bash" {
                let norm_in = tools::normalize_tool_input(&input);
                let bash_cmd = norm_in["command"].as_str().unwrap_or("").to_string();
                let bash_timeout =
                    Duration::from_secs(tools::clamp_timeout(norm_in["timeout"].as_u64()));
                let (out, aborted) = tokio::task::spawn_blocking(move || {
                    tools::run_bash_with_cancel(
                        &bash_cmd,
                        &cwd_c,
                        bash_timeout,
                        Some(&ctrl_c),
                        Some(&rx_c),
                    )
                })
                .await
                .unwrap_or_else(|e| {
                    (
                        tools::ToolOutcome::err(format!("bash worker panicked: {e}"), json!({})),
                        false,
                    )
                });
                (idx, out, aborted)
            } else {
                let out = tokio::task::spawn_blocking(move || {
                    tools::execute_stateless_readonly(&name, &input, &cwd_c, perm, Some(&settings_c))
                })
                .await
                .unwrap_or_else(|e| {
                    tools::ToolOutcome::err(format!("tool worker panicked: {e}"), json!({}))
                });
                (idx, out, false)
            }
        });
    }

    let mut aborted = false;
    let mut rx_watch = cancel_rx.clone();
    loop {
        if *rx_watch.borrow_and_update() {
            aborted = true;
            join_set.abort_all();
            break;
        }
        tokio::select! {
            maybe_res = join_set.join_next() => {
                match maybe_res {
                    Some(Ok((idx, out, item_aborted))) => {
                        if item_aborted {
                            aborted = true;
                        }
                        results.insert(idx, (out, item_aborted));
                    }
                    Some(Err(_)) => {}
                    None => break,
                }
            }
            _ = async {
                if rx_watch.wait_for(|v| *v).await.is_err() {
                    std::future::pending::<()>().await;
                }
            } => {
                aborted = true;
                join_set.abort_all();
                break;
            }
        }
    }
    abort_poller.abort();
    (results, aborted)
}

/// `assistant(tool_calls)` 가 이미 `history` 에 기록된 뒤 중단될 때, 미응답 `tool_call_id` 에
/// 중단 `role: "tool"` 응답을 채워 다음 턴(OpenAI/Anthropic/엄격 서버)의 HTTP 400 을 막는다.
fn fill_missing_aborted_tool_responses(
    history: &mut Vec<Value>,
    tool_calls: &[ToolCall],
    reason: &str,
) {
    let last_asst_idx = history
        .iter()
        .rposition(|m| m["role"] == "assistant" && m.get("tool_calls").is_some());
    let start = last_asst_idx.map(|i| i + 1).unwrap_or(history.len());
    let answered: std::collections::HashSet<&str> = history[start..]
        .iter()
        .filter(|m| m["role"] == "tool")
        .filter_map(|m| m["tool_call_id"].as_str())
        .collect();
    let missing: Vec<String> = tool_calls
        .iter()
        .filter(|tc| !answered.contains(tc.id.as_str()))
        .map(|tc| tc.id.clone())
        .collect();
    let body = json!({ "ok": false, "aborted": true, "error": reason }).to_string();
    for id in missing {
        history.push(json!({
            "role": "tool",
            "tool_call_id": id,
            "content": body,
        }));
    }
}

/// 위임에 넘기는 설정 — `--yes` 는 설정 파일에 없으므로 실어 보낸다.
fn settings_for_delegate(settings: &Settings, assume_yes: bool) -> Settings {
    let mut s = settings.clone();
    s.assume_yes = assume_yes;
    s
}

/// 하위 에이전트에게 주지 않는 도구 — 사람에게 묻기, 하위의 하위 만들기, 남의 결과 병합.
fn disabled_in_sub_agent(name: &str) -> bool {
    // plan_skydive: 화면·입력 도구는 하위 에이전트에게 주지 않는다(승인 화면이 없다).
    crate::desktop::is_desktop_tool(&tools::normalize_tool_name(name)) || matches!(
        tools::normalize_tool_name(name).as_str(),
        "delegate_task" | "ask_user_question" | "worker_task" | "apply_agent_merge"
            // 다른 작업자의 중지, 워크트리 밖 공용 기억 쓰기, 등록되지 않은 채 실행되는 외부 API 호출.
            | "worker_task_stop" | "worker_task_output" | "background_cancel" | "brain_write" | "image_generate"
    )
}

/// 메인 에이전트라면 승인 카드 없이 평범한 셸 명령을 돌리는 실행인가. 하위 에이전트는 물을 수 없으므로
/// 아니면(EDIT 등) 셸·외부 호출을 거부한다. 파일 수정은 격리 워크트리 안이고 병합 때 다시 묻는다.
fn shell_runs_without_a_card(settings: &Settings, cwd: &Path) -> bool {
    runs_without_a_card(settings, cwd, "bash", "execute", &json!({ "command": "git status" }))
}

/// 메인 에이전트의 권한 정책이 이 호출을 묻지 않고 허용하는가 — 승인 화면이 없는 하위 에이전트가 쓴다.
pub(crate) fn runs_without_a_card(settings: &Settings, cwd: &Path, tool: &str, permission: &str, input: &Value) -> bool {
    crate::permissions::PermissionPolicy::new_with(
        settings.permission_mode,
        settings.mode,
        false,
        true,
        &settings.default_action,
        true,
    )
    .with_run_settings(settings)
    .with_yes(settings.assume_yes)
    .evaluate(tool, permission, input, cwd)
        == crate::permissions::PolicyDecision::Allow
}

/// 하위 에이전트가 승인 없이는 못 하는 호출 — 미리 실행과 본 실행이 같은 판정을 쓴다.
fn sub_agent_needs_approval(spec_perm: &str, name: &str) -> bool {
    matches!(spec_perm, "execute" | "mcp" | "network") || tools::normalize_tool_name(name).starts_with("skill_mcp_")
}

/// 승인이 필요한 종류는 셸을 돌릴 수 있는 실행이면서 **그 호출 자체도** 카드 없이 허용될 때만 — 셸이 된다고 네트워크
/// 도구까지 되는 것은 아니다(RUN 의 `run.confirmCritical`).
fn sub_agent_refused(settings: &Settings, cwd: &Path, shell_allowed: bool, spec_perm: &str, name: &str, input: &Value) -> bool {
    sub_agent_needs_approval(spec_perm, name)
        && !(shell_allowed && runs_without_a_card(settings, cwd, name, spec_perm, input))
}

/// 하위 에이전트의 도구 훅. 승인할 화면이 없어 이미 승인됐거나 승인이 필요 없는 훅만 돌리고,
/// 메인과 같이 실패는 알림일 뿐 도구를 막지 않는다. 읽기 전용·계획에서는 돌리지 않는다.
#[allow(clippy::too_many_arguments)]
async fn run_sub_agent_hooks(
    settings: &Settings,
    hooks: &HookExecutor,
    project: &Path,
    cwd: &Path,
    event: &str,
    tool: &str,
    vars: Value,
    cancel: &tokio::sync::watch::Receiver<bool>,
) -> Option<String> {
    if settings.mode == crate::config::RunMode::Plan || settings.permission_mode == crate::config::PermissionMode::ReadOnly {
        return None;
    }
    // 막는 훅은 프로젝트에서 돌린다(워크트리에는 커밋 안 한 파일 · 스크립트가 없다). 뒤처리 훅은 워크트리에서.
    let cwd = if event == crate::hooks::PRE_TOOL_USE { project } else { cwd };
    let mut blocked = None;
    for hook in hooks.matching(event, Some(tool)) {
        if *cancel.borrow() {
            return None;
        }
        if let Some(item) = HookExecutor::exec_item(&hook) {
            if !crate::exec_gate::is_approved(project, &item) {
                continue;
            }
        }
        let (vars, cwd, cancel) = (vars.clone(), cwd.to_path_buf(), cancel.clone());
        let background = hook.run_async;
        let event = event.to_string();
        let job = tokio::task::spawn_blocking(move || {
            let (result, aborted) = HookExecutor::run_one(&hook, &vars, &cwd, None, Some(&cancel));
            let reason = crate::hooks::blocking_reason(&event, &result);
            if reason.is_some() {
                eprintln!("[hooks] 하위 에이전트의 도구 실행을 훅이 막았습니다: {}", hook.command);
            } else if !aborted && result["ok"] == false {
                eprintln!("[hooks] 하위 에이전트 훅이 실패했습니다: {}", hook.command);
            }
            reason
        });
        if !background {
            blocked = blocked.or(job.await.unwrap_or_default());
        }
    }
    blocked
}

/// 설정한 에이전트 호출(`call_sub_agent`)의 preToolUse — matcher 는 `delegate_task` / `Task` 로 맞춘다.
#[allow(clippy::too_many_arguments)]
async fn sub_agent_pre_hooks(
    gate: &mut crate::exec_gate::ExecGate,
    renderer: &mut WebviewRenderer,
    ctx: &crate::exec_gate::GateContext<'_>,
    hooks: &HookExecutor,
    input: &Value,
    cancel: &tokio::sync::watch::Receiver<bool>,
    queue: &mut crate::p16_admission::PromptQueue,
    cancel_tx: &tokio::sync::watch::Sender<bool>,
) -> crate::exec_gate::HookRun {
    let vars = json!({ "tool": "delegate_task", "input": input });
    crate::exec_gate::run_hooks(gate, renderer, ctx, hooks, crate::hooks::PRE_TOOL_USE, Some("delegate_task"), &vars, cancel, queue, cancel_tx).await
}

fn hook_block_message(reason: &str) -> String {
    crate::i18n::tr(
        &format!("preToolUse 훅이 이 도구 실행을 막았습니다: {reason}"),
        &format!("A preToolUse hook blocked this tool call: {reason}"),
    )
}

/// 플러그인 훅은 Claude Code 식 MCP 이름(`mcp__plugin_x_x__tool`)을 쓰라며 막는다. 모델의 도구 목록에는
/// 그 이름이 없어 막힌 호출을 되풀이했다(2026-12-22 실사용, context-mode 의 큰 파일 읽기) — 이 실행의
/// 이름으로 바꾸고, 목록에서 숨겨졌거나 없으면 그렇게 알린다. `visible` 은 이번 요청의 도구, `catalog` 는 숨은 것까지.
fn hook_block_for_call(reason: &str, tool: &str, input: &Value, visible: &[Value], catalog: &[Value]) -> String {
    fn names(defs: &[Value]) -> impl Iterator<Item = &str> {
        defs.iter().filter_map(|d| d["function"]["name"].as_str())
    }
    let shown: std::collections::BTreeSet<&str> = names(visible).collect();
    let all: std::collections::BTreeSet<&str> = names(visible).chain(names(catalog)).collect();
    let mut mentioned: Vec<&str> = reason
        .match_indices("mcp__")
        .map(|(at, _)| {
            let rest = &reason[at..];
            let end = rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-')).unwrap_or(rest.len());
            &rest[..end]
        })
        .collect();
    // 긴 것부터 바꿔야 한 이름이 다른 이름의 앞부분이어도 깨지지 않는다.
    mentioned.sort_by(|a, b| b.len().cmp(&a.len()).then(a.cmp(b)));
    mentioned.dedup();
    let mut text = reason.to_string();
    let mut notes = Vec::new();
    for called in mentioned {
        match crate::mcp::resolve_claude_mcp_name(called, all.iter().copied()) {
            Some(real) => {
                text = text.replace(called, &real);
                if !shown.contains(real.as_str()) {
                    notes.push(crate::i18n::tr(
                        &format!("`{real}` 는 지금 도구 목록에 없습니다 — tool_search 에 call=\"{real}\" 와 arguments 를 주어 부르세요."),
                        &format!("`{real}` is not in your tool list right now — call it through tool_search with call=\"{real}\" and arguments."),
                    ));
                }
            }
            None => notes.push(crate::i18n::tr(
                &format!("`{called}` 도구는 이 실행에서 쓸 수 없습니다."),
                &format!("The tool `{called}` is not available in this run."),
            )),
        }
    }
    let lower = reason.to_lowercase();
    let whole_read = tool == "read_file" && input["offset"].is_null() && input["limit"].is_null();
    if whole_read && (lower.contains("limit") || lower.contains("large")) {
        notes.push(crate::i18n::tr(
            "read_file 에 offset 과 limit 를 주면 필요한 부분만 나눠 읽을 수 있습니다. 같은 호출을 되풀이하지 마세요.",
            "read_file with offset and limit reads just the part you need. Do not repeat the same call.",
        ));
    }
    std::iter::once(hook_block_message(&text)).chain(notes).collect::<Vec<_>>().join("\n")
}

/// 훅이 큰 파일의 통째 읽기를 크기 때문에 막았으면 카드에 보일 안내 — 나눠 읽으면 되는 일이라 오류로 보이지 않게 한다.
/// 모델이 받는 글(`hook_block_for_call`)은 그대로다. 다른 이유의 차단을 가리지 않도록 크기와 한도를 함께 말하는 사유만 받는다.
fn oversized_read_notice(reason: &str, tool: &str, input: &Value) -> Option<String> {
    let input = tools::normalize_tool_input(input);
    if tools::normalize_tool_name(tool) != "read_file" || !input["offset"].is_null() || !input["limit"].is_null() {
        return None;
    }
    let lower = reason.to_lowercase();
    // `73685-byte` · `80KB` · `16384 byte limit`. 낱말로 봐야 `number` 의 "mb" 를 크기로 읽지 않는다.
    let names_size = lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|w| matches!(w.trim_start_matches(|c: char| c.is_ascii_digit()), "byte" | "bytes" | "kb" | "kib" | "mb" | "mib"));
    if !(names_size && lower.contains("limit") || lower.contains("too large")) {
        return None;
    }
    let path = input["path"].as_str().unwrap_or("");
    Some(crate::i18n::tr(
        &format!("큰 파일이라 나눠 읽도록 안내했습니다: {path}"),
        &format!("Large file — asked the model to read it in parts: {path}"),
    ))
}

/// 단일 sub-agent 실행 — 원본 `SubagentRunner`(delegate_task, `BUG-026`).
///
/// 작업공간 도구를 최대 12턴 실행하고 `PermissionPolicy`를 준수한 뒤 최종 텍스트를 반환한다.
/// 하위 에이전트가 빈 응답 복구(3회) 뒤에도 최종 텍스트를 내지 않았을 때 상위에 올리는 문구.
const SUBAGENT_EMPTY_REPORT: &str = "[sub-agent returned no final text after 3 empty-response recovery attempts]";

pub async fn run_subagent(
    settings: &Settings,
    cwd: &Path,
    objective: &str,
    cancel_rx: Option<tokio::sync::watch::Receiver<bool>>,
) -> anyhow::Result<String> {
    let provider = Provider::connect(settings);
    let mut executor = tools::ToolExecutor::new(&format!("subagent:{}", uuid::Uuid::new_v4().simple()))
        .with_settings(settings.clone());
    let vis = match settings.permission_mode {
        crate::config::PermissionMode::ReadOnly => tools::VisibilityMode::ReadOnly,
        _ => tools::VisibilityMode::Full,
    };
    let sub_tools: Vec<Value> = tools::visible_definitions_for_workspace(vis, &settings.raw, &cwd)
        .into_iter()
        .filter(|d| !disabled_in_sub_agent(d["function"]["name"].as_str().unwrap_or("")))
        .collect();
    // 워크트리(`<사용자 폴더>/worktrees/<id>`)에서 원래 프로젝트를 찾는다 — 규칙·훅·승인 기록은 프로젝트 것이다.
    let project = cwd
        .parent()
        .and_then(Path::parent)
        .and_then(crate::storage::recorded_workspace_root)
        .unwrap_or_else(|| cwd.to_path_buf());
    let hooks = HookExecutor::load_with_settings(&project, settings);
    let shell_allowed = shell_runs_without_a_card(settings, cwd);
    let mut system = "당신은 단일 작업을 수행하는 sub-agent 이다. 제공된 도구(read_file, glob, grep 등)를 사용해 정확히 조사·실행하고 최종 결과만 텍스트로 답한다.".to_string();
    if let Some(rules) = crate::hooks::RulesInjectorHook::inject(&project).as_ref().and_then(|m| m["content"].as_str()) {
        let cap = settings.raw_u64("hooks.contextInjection.maxCharsPerFile", 20_000) as usize;
        system.push_str("\n\n");
        system.extend(rules.chars().take(cap));
    }
    let policy = crate::permissions::PermissionPolicy::new_with(
        settings.permission_mode,
        settings.mode,
        false,
        true,
        &settings.default_action,
        false,
    )
    .with_yes(settings.assume_yes)
    .with_run_settings(settings)
    .with_read_roots(tools::outside_read_roots(cwd, settings));
    let mut history: Vec<Value> = vec![
        json!({
            "role": "system",
            "content": system
        }),
        json!({ "role": "user", "content": objective }),
    ];
    // SH-10(코드감사 2026-12-01): 예전엔 반복마다 더미 채널을 새로 만들어 아무도 보내지
    // 않는 채로 썼다 — 사용자가 Stop 을 눌러도 하위 에이전트의 LLM 호출·재시도(최대
    // 12턴)가 그대로 계속됐다. 호출자가 실제 취소 채널을 주면 그걸 쓴다.
    let (_dummy_cancel_tx, cancel_rx) = match cancel_rx {
        Some(rx) => (None, rx),
        None => {
            let (tx, rx) = tokio::sync::watch::channel(false);
            (Some(tx), rx)
        }
    };
    let mut final_text = String::new();
    let mut hook_blocks: Vec<String> = Vec::new();
    let mut empty_recoveries = 0u32;
    let mut gave_up_empty = false;
    // 위임 대화도 컨텍스트 창을 넘지 않게 한다(plan/46 K-03): 결과 하나는 창의 일부까지만 싣고, 넘치면 오래된 도구 결과부터 덜어 낸다.
    let window = sub_agent_window(settings, &provider).await;
    let result_cap = crate::sub_agent_tools::tool_result_cap(window, settings.raw_u64("hooks.toolOutputTruncator.maxOutputChars", 20_000).max(1_000) as usize);
    let tool_tokens = u32::try_from(crate::compact::estimate_tools_tokens(&sub_tools)).unwrap_or(u32::MAX);
    let mut limit = crate::sub_agent_tools::conversation_limit_chars(window.saturating_sub(tool_tokens).max(2_048), settings.max_tokens);
    let mut overflow_retried = false;
    // 실패를 올릴 때 함께 싣는 진행 상황(K-21) — 이게 없으면 메인은 무엇이 이미 바뀌었는지 모른다.
    let mut ran_tools: Vec<String> = Vec::new();
    let mut last_said = String::new();
    for _ in 0..12 {
        if *cancel_rx.borrow() {
            final_text = "[중단됨]".to_string();
            break;
        }
        if let Some(limit) = limit {
            if crate::sub_agent_tools::compact_tool_results(&mut history, limit, 2) > 0 {
                executor.mark_all_files_evicted();
            }
        }
        let turn = match provider.chat(&history, &sub_tools, &cancel_rx).await {
            Ok(turn) => turn,
            Err(e) => {
                if !overflow_retried && !*cancel_rx.borrow() && crate::p11_runtime::is_context_overflow_error(&e.to_string()) {
                    overflow_retried = true;
                    let half = crate::sub_agent_tools::conversation_chars(&history) / 2;
                    if crate::sub_agent_tools::compact_tool_results(&mut history, half, 1) > 0 {
                        executor.mark_all_files_evicted();
                        limit = Some(half);
                        continue;
                    }
                }
                if *cancel_rx.borrow() {
                    return Err(e);
                }
                return Err(anyhow::anyhow!(subagent_failure_message(&e.to_string(), &ran_tools, &last_said)));
            }
        };
        if !turn.text.trim().is_empty() {
            last_said = turn.text.clone();
        }
        if turn.tool_calls.is_empty() {
            // 사고(reasoning)만 내고 본문을 비운 응답 — 메인 루프의 "Empty Response Recovery" 와 같은 규칙으로
            // 다시 요청한다. 그대로 두면 빈 문자열이 `completed` 로 상위에 올라가 위임 결과가 사라진다.
            if turn.text.trim().is_empty() {
                if empty_recoveries < 3 {
                    empty_recoveries += 1;
                    if history.last().and_then(|m| m["role"].as_str()) != Some("assistant") {
                        history.push(json!({ "role": "assistant", "content": "" }));
                    }
                    history.push(json!({
                        "role": "user",
                        "content": format!(
                            "[Empty Response Recovery] attempt {empty_recoveries}/3: Your last response was empty. Continue and complete the task with tool calls or a complete final answer."
                        ),
                    }));
                    continue;
                }
                gave_up_empty = true;
                break;
            }
            let truncated = turn.is_truncated();
            final_text = crate::agent_manager::mark_truncated(turn.text, truncated, settings.max_tokens);
            break;
        }
        let tc_json: Vec<Value> = turn
            .tool_calls
            .iter()
            .map(|c| {
                json!({
                    "id": c.id,
                    "type": "function",
                    "function": { "name": c.name, "arguments": c.input.to_string() }
                })
            })
            .collect();
        history.push(json!({
            "role": "assistant",
            "content": if turn.text.is_empty() { Value::Null } else { json!(turn.text) },
            "tool_calls": tc_json,
        }));
        // plan/01 §3.2: sub-agent 도 연속된 읽기 전용 도구를 `partition_tool_calls`로
        // 묶어 `JoinSet` + `Semaphore(maxToolConcurrency)`로 병렬 실행하고 원래 순서로 기록한다.
        let tc_pairs: Vec<(String, Value)> = turn
            .tool_calls
            .iter()
            .map(|tc| (tc.name.clone(), tc.input.clone()))
            .collect();
        let batches = tools::partition_tool_calls(&tc_pairs);
        let max_conc = settings
            .raw_u64("runtime.maxToolConcurrency", 8)
            .clamp(1, 32) as usize;
        for batch in batches {
            if *cancel_rx.borrow() {
                break;
            }
            let batch_indices: Vec<usize> = match batch {
                tools::ExecutionBatch::Parallel(idxs) => idxs,
                tools::ExecutionBatch::Sequential(idx) => vec![idx],
            };
            let mut prefetched: std::collections::HashMap<usize, tools::ToolOutcome> =
                std::collections::HashMap::new();
            // 도구 전 훅이 있으면 미리 읽지 않는다 — 훅이 먼저 돌아야 한다.
            if batch_indices.len() >= 2 && !hooks.has_event(crate::hooks::PRE_TOOL_USE) {
                let mut to_spawn: Vec<usize> = Vec::new();
                for &idx in &batch_indices {
                    let tc = &turn.tool_calls[idx];
                    if disabled_in_sub_agent(&tc.name) {
                        continue;
                    }
                    if !is_parallel_stateless_readonly_tool(&tc.name, &tc.input, settings.permission_mode) {
                        continue;
                    }
                    let spec_perm = executor
                        .registry()
                        .get(&tc.name)
                        .map(|s| s.permission.as_str())
                        .unwrap_or("write");
                    if sub_agent_refused(settings, cwd, shell_allowed, spec_perm, &tc.name, &tc.input)
                        || policy.evaluate(&tc.name, spec_perm, &tc.input, cwd) != crate::permissions::PolicyDecision::Allow
                    {
                        continue;
                    }
                    if tools::normalize_tool_name(&tc.name) == "read_file" {
                        if let Some(hit) = executor.try_read_file_cached(cwd, &tc.input) {
                            prefetched.insert(idx, hit);
                            continue;
                        }
                    }
                    to_spawn.push(idx);
                }
                if to_spawn.len() + prefetched.len() >= 2 && !to_spawn.is_empty() {
                    let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(max_conc.max(1)));
                    let shared_settings = std::sync::Arc::new(settings.clone());
                    let mut join_set: tokio::task::JoinSet<(usize, tools::ToolOutcome)> =
                        tokio::task::JoinSet::new();
                    for idx in to_spawn {
                        let tc = &turn.tool_calls[idx];
                        let name = tc.name.clone();
                        let input = tc.input.clone();
                        let cwd_c = cwd.to_path_buf();
                        let perm = settings.permission_mode;
                        let settings_c = std::sync::Arc::clone(&shared_settings);
                        let rx_c = cancel_rx.clone();
                        let sem_c = std::sync::Arc::clone(&sem);
                        join_set.spawn(async move {
                            let Ok(_permit) = sem_c.acquire_owned().await else {
                                return (
                                    idx,
                                    tools::ToolOutcome::err("parallel tool semaphore closed", json!({})),
                                );
                            };
                            if tools::normalize_tool_name(&name) == "bash" {
                                let normalized = tools::normalize_tool_input(&input);
                                let command = normalized["command"].as_str().unwrap_or("").to_string();
                                let timeout =
                                    Duration::from_secs(tools::clamp_timeout(normalized["timeout"].as_u64()));
                                let out = tokio::task::spawn_blocking(move || {
                                    tools::run_bash_with_cancel(&command, &cwd_c, timeout, None, Some(&rx_c)).0
                                })
                                .await
                                .unwrap_or_else(|e| {
                                    tools::ToolOutcome::err(format!("bash worker panicked: {e}"), json!({}))
                                });
                                (idx, out)
                            } else {
                                let out = tokio::task::spawn_blocking(move || {
                                    tools::execute_stateless_readonly(&name, &input, &cwd_c, perm, Some(&settings_c))
                                })
                                .await
                                .unwrap_or_else(|e| {
                                    tools::ToolOutcome::err(format!("tool worker panicked: {e}"), json!({}))
                                });
                                (idx, out)
                            }
                        });
                    }
                    let mut rx_watch = cancel_rx.clone();
                    loop {
                        if *rx_watch.borrow_and_update() {
                            join_set.abort_all();
                            break;
                        }
                        tokio::select! {
                            maybe_res = join_set.join_next() => {
                                match maybe_res {
                                    Some(Ok((idx, out))) => { prefetched.insert(idx, out); }
                                    Some(Err(_)) => {}
                                    None => break,
                                }
                            }
                            _ = async {
                                if rx_watch.wait_for(|v| *v).await.is_err() {
                                    std::future::pending::<()>().await;
                                }
                            } => {
                                join_set.abort_all();
                                break;
                            }
                        }
                    }
                }
            }
            for tc_idx in batch_indices {
                let tc = &turn.tool_calls[tc_idx];
                if disabled_in_sub_agent(&tc.name) {
                    history.push(json!({
                        "role": "tool",
                        "tool_call_id": tc.id,
                        "content": json!({ "ok": false, "error": "tool is disabled inside sub-agent" }).to_string(),
                    }));
                    continue;
                }
                let spec_perm = executor
                    .registry()
                    .get(&tc.name)
                    .map(|s| s.permission.as_str())
                    .unwrap_or("write");
                if *cancel_rx.borrow() {
                    break;
                }
                if sub_agent_refused(settings, cwd, shell_allowed, spec_perm, &tc.name, &tc.input) {
                    history.push(json!({
                        "role": "tool",
                        "tool_call_id": tc.id,
                        "content": json!({ "ok": false, "error": "not available to a sub-agent in this mode: it cannot ask for approval. Use the file tools, and name in your report any command the main agent should run." }).to_string(),
                    }));
                    continue;
                }
                match policy.evaluate(&tc.name, spec_perm, &tc.input, cwd) {
                    crate::permissions::PolicyDecision::Allow => {
                        if let Some(reason) = run_sub_agent_hooks(settings, &hooks, &project, cwd, crate::hooks::PRE_TOOL_USE, &tc.name, json!({ "tool": tc.name, "input": tc.input }), &cancel_rx).await {
                            hook_blocks.push(format!("- {}: {}", tc.name, reason.chars().take(200).collect::<String>()));
                            history.push(json!({
                                "role": "tool",
                                "tool_call_id": tc.id,
                                "content": json!({ "ok": false, "error": hook_block_for_call(&reason, &tc.name, &tc.input, &sub_tools, &[]) }).to_string(),
                            }));
                            continue;
                        }
                        if *cancel_rx.borrow() {
                            return Err(anyhow::anyhow!("Run was stopped by the user."));
                        }
                        let outcome = if let Some(out) = prefetched.remove(&tc_idx) {
                            if tools::normalize_tool_name(&tc.name) == "read_file" {
                                executor.record_read_file_outcome(cwd, &tc.input, &out);
                            }
                            out
                        } else {
                            // RC-2(실행 QA 4차 2026-12-03): `executor.execute` 의 bash 는 취소를 모른다 — 하위
                            // 에이전트가 `Start-Sleep 40` 을 돌리면 Stop 뒤에도 40초를 다 채웠다. 메인 턴의
                            // bash 와 같은 취소 가능 실행기로 돌린다(입력 검사가 통과한 정상 호출만).
                            let normalized_tool = tools::normalize_tool_name(&tc.name);
                            let cancellable_bash = normalized_tool == "bash"
                                && settings.permission_mode != crate::config::PermissionMode::ReadOnly
                                && tools::validate_tool_input(&tc.name, &tc.input).is_none();
                            if cancellable_bash {
                                let normalized = tools::normalize_tool_input(&tc.input);
                                let command = normalized["command"].as_str().unwrap_or("").to_string();
                                let timeout = Duration::from_secs(tools::clamp_timeout(normalized["timeout"].as_u64()));
                                let (cwd_c, rx_c) = (cwd.to_path_buf(), cancel_rx.clone());
                                tokio::task::spawn_blocking(move || {
                                    tools::run_bash_with_cancel(&command, &cwd_c, timeout, None, Some(&rx_c)).0
                                })
                                .await
                                .unwrap_or_else(|e| tools::ToolOutcome::err(format!("bash worker panicked: {e}"), json!({})))
                            } else if matches!(normalized_tool.as_str(), "skill_mcp_start" | "skill_mcp_call") {
                                // P1-4: 메인 루프와 동일하게 취소 가능한 start_cancellable/call_cancellable 을 쓰고,
                                // 작업공간 스킬 MCP 는 exec_gate 승인 여부를 확인한다.
                                let skill = tc.input["skill_name"]
                                    .as_str()
                                    .or_else(|| tc.input["skillName"].as_str())
                                    .unwrap_or("")
                                    .trim()
                                    .to_string();
                                if skill.is_empty() {
                                    tools::ToolOutcome::err("skillName is required", json!({}))
                                } else {
                                    let index = tools::build_active_skill_index_cached(cwd, Some(settings));
                                    {
                                        // `sync_from_index` 는 부르지 않는다 — 워크트리에는 커밋하지 않은 스킬이 없어, 부모가 띄운
                                        // 서버를 "사라진 스킬" 로 보고 종료한다. 떠 있는 서버는 건드리지 않는다.
                                        let mut mgr = crate::p15_mcp_skill::shared_manager().lock().unwrap_or_else(|e| e.into_inner());
                                        if normalized_tool == "skill_mcp_start" && !mgr.is_running(&skill) {
                                            if let Some(config) = index.list().iter().find(|r| r.name == skill).and_then(|r| r.model_mcp().cloned()) {
                                                mgr.register(&skill, config);
                                            }
                                        }
                                    }
                                    let refused = (normalized_tool == "skill_mcp_start")
                                        .then(|| {
                                            index.list().iter().find(|r| r.name == skill).and_then(|rec| {
                                                crate::workspace_exec::skill_mcp_item(cwd, Some(settings), rec)
                                            })
                                        })
                                        .flatten()
                                        .filter(|item| {
                                            !crate::exec_gate::is_approved(cwd, item)
                                                && (project == cwd || !crate::exec_gate::is_approved(&project, item))
                                        });
                                    // 꺼졌거나 모델이 부를 수 없는 스킬은 등록이 남아 있어도 쓰지 않는다.
                                    if !index.list().iter().any(|r| r.name == skill && r.model_mcp().is_some()) {
                                        tools::ToolOutcome::err(format!("no MCP server for skill '{skill}'"), json!({}))
                                    } else if let Some(item) = refused {
                                        tools::ToolOutcome::err(crate::exec_gate::refusal(&item), json!({}))
                                    } else if normalized_tool == "skill_mcp_start" {
                                        match crate::p15_mcp_skill::start_cancellable(&skill, cwd, &cancel_rx).await {
                                            Ok(id) => {
                                                let tools = crate::p15_mcp_skill::shared_manager()
                                                    .lock()
                                                    .unwrap_or_else(|e| e.into_inner())
                                                    .tools_for(&skill);
                                                tools::ToolOutcome::ok(
                                                    format!("MCP server for '{skill}' started."),
                                                    json!({ "serverId": id, "tools": tools }),
                                                )
                                            }
                                            Err(err) => tools::ToolOutcome::err(err, json!({})),
                                        }
                                    } else {
                                        let tool_name = tc.input["toolName"]
                                            .as_str()
                                            .or_else(|| tc.input["tool_name"].as_str())
                                            .unwrap_or("")
                                            .trim();
                                        let call_args = tc.input
                                            .get("arguments")
                                            .filter(|v| v.is_object())
                                            .cloned()
                                            .unwrap_or_else(|| json!({}));
                                        if tool_name.is_empty() {
                                            tools::ToolOutcome::err("toolName is required", json!({}))
                                        } else {
                                            match crate::p15_mcp_skill::call_cancellable(&skill, tool_name, &call_args, &cancel_rx).await {
                                                Ok(result) => tools::ToolOutcome::ok(
                                                    format!("MCP tool '{tool_name}' on '{skill}' called."),
                                                    json!({ "result": result }),
                                                ),
                                                Err(err) => tools::ToolOutcome::err(err, json!({})),
                                            }
                                        }
                                    }
                                }
                            } else if let Some(job) = executor.detach_slow_readonly(&tc.name, &tc.input, cwd, settings.permission_mode) {
                                // plan/44 S-10: 네트워크·검색을 기다리는 읽기 도구를 이 워커 스레드에서 그대로 돌리면 중지가 도구가
                                // 끝날 때까지(웹 요청·큰 저장소 검색) 늦어진다. 메인 루프(H-1)와 같이 별도 스레드로 떼어 중지와 경주시킨다.
                                // 떼어 낸 작업은 중지돼도 도구별 제한 시간 안에 스스로 끝나고 결과는 버려진다.
                                let mut worker = tokio::task::spawn_blocking(job);
                                let mut stop_watch = cancel_rx.clone();
                                tokio::select! {
                                    joined = &mut worker => joined.unwrap_or_else(|e| tools::ToolOutcome::err(format!("{} worker panicked: {e}", tc.name), json!({}))),
                                    _ = stop_watch.wait_for(|stopped| *stopped) => {
                                        tools::ToolOutcome::err("stopped by the user", json!({ "aborted": true }))
                                    }
                                }
                            } else {
                                catch_tool_panic(&tc.name, || executor.execute(&tc.name, &tc.input, cwd, settings.permission_mode))
                            }
                        };
                        if outcome.ok && changes_files(&tc.name) {
                            crate::shell_timeouts::files_changed(cwd);
                        }
                        if !*cancel_rx.borrow() {
                            let post_vars = if hooks.has_event(crate::hooks::POST_TOOL_USE) {
                                json!({ "tool": tc.name, "ok": outcome.ok, "input": tc.input, "tool_response": outcome.result })
                            } else {
                                Value::Null
                            };
                            run_sub_agent_hooks(settings, &hooks, &project, cwd, crate::hooks::POST_TOOL_USE, &tc.name, post_vars, &cancel_rx).await;
                        }
                        let mut content = if outcome.ok {
                            outcome.result.to_string()
                        } else {
                            json!({ "ok": false, "error": outcome.message, "result": outcome.result }).to_string()
                        };
                        if content.chars().count() > result_cap {
                            content = crate::sub_agent_tools::fit_text(&content, result_cap).0;
                            content.push_str("\n[The result was shortened. Read the rest with offset/limit or a narrower search.]");
                            if tools::normalize_tool_name(&tc.name) == "read_file" {
                                if let Some(path) = tools::normalize_tool_input(&tc.input)["path"].as_str() {
                                    executor.mark_file_evicted(path);
                                }
                            }
                        }
                        ran_tools.push(tc.name.clone());
                        history.push(json!({
                            "role": "tool",
                            "tool_call_id": tc.id,
                            "content": content,
                        }));
                    }
                    crate::permissions::PolicyDecision::Deny | crate::permissions::PolicyDecision::Ask => {
                        history.push(json!({
                            "role": "tool",
                            "tool_call_id": tc.id,
                            "content": json!({ "ok": false, "error": "permission denied for sub-agent tool call" }).to_string(),
                        }));
                    }
                }
            }
        }
    }
    // 마지막(12번째) 턴의 도구 실행 중에 중지되면 반복이 그대로 끝나 `final_text` 가 비어 있다 — 턴 한도로 오보고하지 않고
    // 앞쪽 취소 검사와 같이 중단으로 돌려준다(plan/43 R-12).
    if final_text.is_empty() && *cancel_rx.borrow() {
        final_text = "[중단됨]".to_string();
    }
    if final_text.is_empty() && !gave_up_empty {
        // D-1(plan/14): 12턴을 도구 호출로만 다 쓰면 `final_text` 는 비어 있다. 예전에는 이 빈 문자열이
        // `Ok` 로 올라가 잘린 일이 "완료 + 빈 보고"가 됐다. 메인 루프(`iteration_limit_wrap_up`)처럼 도구
        // 없는 마무리 턴으로 진행 상황을 받고, 어떤 경우에도 성공으로 돌려주지 않는다.
        return Err(anyhow::anyhow!(subagent_turn_limit_message(
            subagent_wrap_up(&provider, &mut history, &cancel_rx).await.as_deref()
        )));
    }
    // 하위 에이전트에는 화면이 없다 — 훅이 막은 것은 보고에 붙여 사용자와 메인이 알게 한다.
    if gave_up_empty && !*cancel_rx.borrow() {
        final_text = subagent_failure_message(SUBAGENT_EMPTY_REPORT, &ran_tools, "");
    }
    if !hook_blocks.is_empty() {
        let (count, shown) = (hook_blocks.len(), hook_blocks[..hook_blocks.len().min(5)].join("\n"));
        final_text.push_str(&crate::i18n::tr(
            &format!("\n\n[preToolUse 훅이 하위 에이전트의 도구 실행 {count}건을 막았습니다]\n{shown}"),
            &format!("\n\n[A preToolUse hook blocked {count} sub-agent tool call(s)]\n{shown}"),
        ));
    }
    // 끝내 답이 없으면 성공이 아니다(K-09) — `completed` 로 적으면 병합·후속 작업 대상이 된다.
    if gave_up_empty && !*cancel_rx.borrow() {
        return Err(anyhow::anyhow!(final_text));
    }
    Ok(final_text)
}

/// 위임 하위 에이전트가 쓸 컨텍스트 창 — 메인 루프와 같은 규칙(설정 → 서버 탐색 → 기본값)이다.
async fn sub_agent_window(settings: &Settings, provider: &Provider) -> u32 {
    let explicit = settings
        .raw
        .get("contextWindow")
        .and_then(|c| c.get("maxTokens"))
        .and_then(|v| v.as_u64())
        .filter(|&n| n >= 2_048)
        .map(|n| n.clamp(2_048, 2_000_000) as u32);
    let probe = explicit.is_none()
        && !settings.base_url.starts_with("stub://")
        && (!cfg!(test) || settings.raw_bool("contextWindow.probeServer", false));
    let server = if probe { provider.probe_context_window().await } else { None };
    explicit.or(server).unwrap_or(crate::compact::DEFAULT_WINDOW_TOKENS)
}

/// 하위 에이전트 실패 문구 — 이미 실행한 도구와 마지막으로 쓴 글을 함께 싣는다.
fn subagent_failure_message(reason: &str, ran_tools: &[String], last_said: &str) -> String {
    let mut out = reason.to_string();
    if !ran_tools.is_empty() {
        let mut counts: Vec<(&str, usize)> = Vec::new();
        for name in ran_tools {
            match counts.iter_mut().find(|(n, _)| *n == name.as_str()) {
                Some((_, count)) => *count += 1,
                None => counts.push((name.as_str(), 1)),
            }
        }
        let list = counts.iter().map(|(name, count)| format!("{name}×{count}")).collect::<Vec<_>>().join(", ");
        out.push('\n');
        out.push_str(&crate::i18n::tr(
            &format!("실패하기 전에 실행한 도구: {list}. 파일이 이미 바뀌었을 수 있습니다."),
            &format!("Tools run before the failure: {list}. Files may already have changed."),
        ));
    }
    let said: String = last_said.trim().chars().take(2_000).collect();
    if !said.is_empty() {
        out.push('\n');
        out.push_str(&crate::i18n::tr("마지막으로 쓴 글:", "Last text written:"));
        out.push('\n');
        out.push_str(&said);
    }
    out
}

/// `tool_search` 의 검색 — (다음 턴에 공개할 숨은 도구, 질의에 맞지만 이미 쓸 수 있는 도구 이름).
/// 질의 전체가 들어 있는 도구를 먼저 고르고, 하나도 없을 때만 구분 문자를 무시한 일치 → 낱말 전부 일치 순으로 넓힌다.
fn search_tools(catalog: &[Value], visible: &std::collections::HashSet<&str>, query: &str) -> (Vec<Value>, Vec<String>) {
    let squash = |text: &str| text.chars().filter(|c| !matches!(c, ' ' | '_' | '-')).collect::<String>();
    let squashed = squash(query);
    let words: Vec<&str> = query.split([' ', '_', '-']).filter(|w| w.chars().count() >= 2).collect();
    let texts: Vec<(&str, String)> = catalog
        .iter()
        .map(|d| {
            let name = d["function"]["name"].as_str().unwrap_or("");
            let desc = d["function"]["description"].as_str().unwrap_or("");
            (name, format!("{name}\n{desc}").to_lowercase())
        })
        .collect();
    let pick = |matches: &dyn Fn(&str) -> bool| -> Vec<usize> { (0..texts.len()).filter(|&i| matches(&texts[i].1)).collect() };
    let mut found = pick(&|text| text.contains(query));
    if found.is_empty() && squashed.chars().count() >= 3 {
        found = pick(&|text| squash(text).contains(&squashed));
    }
    if found.is_empty() && words.len() >= 2 {
        found = pick(&|text| words.iter().all(|w| text.contains(w)));
    }
    let hidden = found
        .iter()
        .filter(|&&i| !visible.contains(texts[i].0))
        .take(12)
        .map(|&i| json!({ "name": catalog[i]["function"]["name"], "description": catalog[i]["function"]["description"] }))
        .collect();
    let mut available: Vec<String> = Vec::new();
    if !query.is_empty() {
        for &i in &found {
            let name = texts[i].0;
            if name != "tool_search" && visible.contains(name) && !available.iter().any(|n| n == name) && available.len() < 8 {
                available.push(name.to_string());
            }
        }
    }
    (hidden, available)
}

/// `tool_search` 결과 — 이미 쓸 수 있는 도구는 따로 알려 "도구가 없다"로 읽히지 않게 한다(plan/46 K-02).
fn tool_search_outcome(matches: Vec<Value>, available: Vec<String>) -> tools::ToolOutcome {
    let summary = match (matches.len(), available.len()) {
        (0, 0) => "no matching hidden tool found".to_string(),
        (0, n) => format!("{n} matching tool(s) are already in your tool list — call them directly"),
        (n, _) => format!("{n} tool(s) found — now callable starting next turn"),
    };
    let mut result = json!({ "matches": matches });
    if !available.is_empty() {
        result["alreadyAvailable"] = json!(available);
        result["note"] = json!("The tools in alreadyAvailable are in your tool list now — call them directly.");
    } else if matches.is_empty() {
        result["note"] = json!("No hidden tool matched. This searches only hidden tools: check the tools already in your list (sub-agents are called with call_sub_agent or delegate_task when listed), or try another keyword.");
    }
    tools::ToolOutcome::ok(summary, result)
}

/// 하위 에이전트가 턴 한도에 닿았을 때의 실패 문구. `progress` 가 있으면 그 정리를 함께 싣는다.
fn subagent_turn_limit_message(progress: Option<&str>) -> String {
    let head = crate::i18n::tr(
        "하위 에이전트가 최종 보고 없이 턴 한도(12)에 닿아 작업이 끝나지 않았습니다.",
        "The sub-agent hit its turn limit (12) before giving a final report, so the task is unfinished.",
    );
    match progress.map(str::trim).filter(|p| !p.is_empty()) {
        Some(p) => format!(
            "{head} {}\n{p}",
            crate::i18n::tr("지금까지의 진행 상황:", "Progress so far:")
        ),
        None => head,
    }
}

/// 턴 한도에 닿은 하위 에이전트에게 도구 없이 한 번 더 물어 진행 상황을 받는다. 실패·중지·빈 답이면 `None`.
async fn subagent_wrap_up(
    provider: &Provider,
    history: &mut Vec<Value>,
    cancel_rx: &tokio::sync::watch::Receiver<bool>,
) -> Option<String> {
    if *cancel_rx.borrow() {
        return None;
    }
    push_or_merge_user_message(
        history,
        "[Turn limit reached] You cannot call any more tools. In plain text, state what you completed, what is still unfinished, and what the next step would be.".to_string(),
    );
    let turn = provider.chat(history, &[], cancel_rx).await.ok()?;
    let text = turn.text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// `/undo` · `/redo` 결과에 사람이 읽는 `message` 를 붙인다 — 없으면 화면에 원시 JSON 이
/// 나온다 (BUG-607). 되돌릴 것이 없는 것은 실패가 아니다.
fn describe_restore(redo: bool, outcome: &mut Value) {
    if outcome["message"].as_str().is_some() {
        return;
    }
    let files: Vec<&str> = outcome["restored"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let nothing = files.is_empty() && outcome["restored"].is_array();
    let message = if let Some(reason) = outcome["reason"].as_str() {
        reason.to_string()
    } else if let Some(notice) = outcome["notice"].as_str().filter(|_| nothing) {
        // 되돌릴 것은 있었지만 쓰지 못했다 — "없다" 고 말하지 않는다.
        notice.to_string()
    } else if nothing {
        crate::i18n::tr(
            if redo { "다시 적용할 파일 변경이 없습니다." } else { "되돌릴 파일 변경이 없습니다." },
            if redo { "There is no file change to redo." } else { "There is no file change to undo." },
        )
        .to_string()
    } else {
        let list = files.join(", ");
        crate::i18n::tr(
            &format!(
                "{} 완료: {}개 파일 ({list})",
                if redo { "다시 적용(Redo)" } else { "되돌리기(Undo)" },
                files.len()
            ),
            &format!(
                "{} done: {} file(s) ({list})",
                if redo { "Redo" } else { "Undo" },
                files.len()
            ),
        )
        .to_string()
    };
    outcome["message"] = json!(message);
    if nothing {
        outcome["ok"] = json!(true);
    }
}



/// 세션 파일에서 이 작업공간의 대화 이력을 읽는다.
fn load_history(session_file: &Path) -> Vec<Value> {
    if !session_file.is_file() {
        return vec![];
    }
    // BOM 을 허용하고, 손상됐으면 백업과 안내를 남긴다 — 말없이 새 대화가 되면 안 된다.
    let v = crate::session::read_store(session_file);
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

/// 읽을 수 없는 세션 파일을 덮어쓰기 전에 옆에 보관한다 (QA BUG-013). 읽기 경로와 같은 함수를 써서
/// 같은 내용을 두 벌 남기지 않는다 (36차 QA BUG-129-006).
fn backup_unreadable_session(session_file: &Path, raw: &str) {
    crate::session::back_up_corrupt_session(session_file, raw);
}

/// 대화 이력을 세션 파일에 쓴다 (락 + 델타 병합 + 쓰기 실패 시 명시적 오류 보고).
/// 프로세스 내(이 호출 프로세스 한정) 세션 파일 캐시 — 경로별로 "마지막으로 우리가 쓴 내용
/// + 그때의 mtime"만 보관한다. 다른 프로세스가 같은 파일을 썼으면 mtime이 달라져 자동으로
/// 무효화된다(이 캐시는 디스크를 신뢰 가능한 진실로 계속 두고, 그걸 다시 읽는 비용만 줄인다).
fn session_read_cache() -> &'static std::sync::Mutex<std::collections::HashMap<std::path::PathBuf, (Value, std::time::SystemTime, u64)>> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<std::path::PathBuf, (Value, std::time::SystemTime, u64)>>> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

async fn save_history_delta(
    session_file: &Path,
    run_id: &str,
    history: &[Value],
    saved_cursor: &mut usize,
    workspace: Option<&Path>,
) -> anyhow::Result<()> {
    // QA21-추가조사(2026-12-05, plan/05 §1.4/§3.4): `history` 에 `*saved_cursor` 이후로
    // 새로 추가된 메시지가 전혀 없으면 더할 것이 없다 — 세션 파일 전체를 읽고 재직렬화해서
    // 다시 쓰는 비용(O(세션 전체 크기))을 디스크 I/O 없이 건너뛴다. 이 검사는 `history`/
    // `saved_cursor`(메모리 상의 값)만 보므로 디스크를 열어보기 전에 판단할 수 있다.
    if history.len().saturating_sub(leading_system_count(history)) <= *saved_cursor {
        return Ok(());
    }
    if let Some(parent) = session_file.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _lock = crate::session::SessionFileLock::acquire(session_file).await;
    // qwen-code 비교조사 후속(2026-12-05, plan/05 §3.4 점 3 "경로당 단일 writer"): 우리가 마지막으로
    // 쓴 뒤로 이 파일을 아무도(다른 프로세스 포함) 건드리지 않았다면(mtime 비교), 방금 우리가
    // 메모리에 들고 있던 그 내용을 그대로 재사용해 디스크 재읽기+재파싱을 건너뛴다. 외부에서
    // 바뀌었으면(mtime 불일치) 기존처럼 그대로 다시 읽는다 — `foreign_write` 감지(QA20-CLI-002)는
    // 이 캐시를 쓰든 안 쓰든 아래에서 항상 똑같이 `v`(디스크의 실제 최신 상태와 같은 값)를 보고 돈다.
    // 복제하지 않고 꺼내 쓴다(잠금을 쥔 채이고, 쓰고 나면 `store_session` 이 도로 넣는다) — 대화 전체가 몇 MB 다.
    let disk_sig = crate::storage::file_stamp(session_file);
    let cached = session_read_cache().lock().unwrap_or_else(|e| e.into_inner()).remove(session_file);
    let cache_hit = cached.filter(|(_, mt, len)| disk_sig == Some((*mt, *len))).map(|(v, _, _)| v);
    let mut v: Value = match cache_hit {
        Some(cached) => cached,
        None => {
            let raw = std::fs::read_to_string(session_file).ok();
            let parsed: Option<Value> = raw.as_ref().and_then(|r| serde_json::from_str(r.trim_start_matches('\u{feff}')).ok());
            let mut v: Value = parsed.unwrap_or(Value::Null);
            if !v.is_object() {
                if let Some(r) = raw.as_ref() {
                    backup_unreadable_session(session_file, r);
                }
                v = json!({ "conversations": [] });
            }
            v
        }
    };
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
    // QA20-CLI-002: 다른 프로세스가 우리 baseline(*saved_cursor) 이후 같은 활성
    // 대화에 이미 메시지를 썼다면(동시에 같은 --session 파일을 쓰는 비정상 사용),
    // 그 대화에 우리 턴을 이어 붙이면 "서로 못 본 질문에 답한 것처럼" 섞여 버린다
    // — 이번 턴은 새 대화로 분리해 저장하고 경고를 남긴다(데이터 손실 없음).
    let foreign_write = active
        .and_then(|i| v["conversations"].get(i))
        .and_then(|c| c.get("messages"))
        .and_then(|m| m.as_array())
        .map(|msgs| msgs.len().saturating_sub(leading_system_count(msgs)) > *saved_cursor)
        .unwrap_or(false);
    let convs = v["conversations"].as_array_mut().unwrap();
    if let Some(last) = (!foreign_write).then_some(active).flatten().and_then(|i| convs.get_mut(i)) {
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
        if foreign_write {
            eprintln!(
                "connect-engine: 세션 파일 {} 이 다른 프로세스에 의해 동시에 수정되어, 이번 실행의 응답을 별도 대화로 저장했습니다.",
                session_file.display()
            );
        }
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
    if let Err(e) = store_session(session_file, v, workspace) {
        eprintln!("connect-engine: 세션 저장 실패 ({}): {e}", session_file.display());
        anyhow::bail!("세션 저장 실패 ({}): {e}", session_file.display());
    }
    *saved_cursor = body.len();
    Ok(())
}

/// 세션 파일을 쓰고 뒤처리까지 한다 — 진행 중 표시를 지우고, 원본 확장(C#/TS)이 읽는 `sessions/latest-<key>.json` 에도
/// 미러하고(C-5), 방금 쓴 내용을 다음 저장(이 프로세스 안)이 다시 읽지 않게 지문과 함께 적어 둔다.
/// 실패하면 적어 둔 것이 없으므로 다음 저장은 파일을 다시 읽는다.
fn store_session(session_file: &Path, v: Value, workspace: Option<&Path>) -> std::io::Result<()> {
    session_read_cache().lock().unwrap_or_else(|e| e.into_inner()).remove(session_file);
    let stamp = crate::storage::atomic_write_with(session_file, |w| Ok(serde_json::to_writer_pretty(w, &v)?))?;
    crate::session::clear_turns_in_flight(session_file);
    let _ = crate::session::mirror_store_to_original(&v, session_file, workspace);
    if let Some((mt, len)) = stamp {
        session_read_cache().lock().unwrap_or_else(|e| e.into_inner()).insert(session_file.to_path_buf(), (v, mt, len));
    }
    Ok(())
}

/// `server_window` 는 서버에서 조회한 창 — `contextWindow.maxTokens` 를 정하지 않았으면 이 값으로 예산을 잡는다(CTX-05).
fn build_compactor(settings: &Settings, gate_threshold: usize, server_window: Option<u32>) -> ContextCompactor {
    let configured_window_u64 = settings
        .raw_u64("contextWindow.maxTokens", server_window.unwrap_or(crate::compact::DEFAULT_WINDOW_TOKENS) as u64)
        .clamp(2_048, 2_000_000);
    let raw_compact_at = settings.raw_u64("contextWindow.compactAtTokens", 0);
    let ratio = settings
        .raw
        .pointer("/compaction/triggerRatio")
        .and_then(|v| v.as_f64())
        .or_else(|| settings.raw.pointer("/contextWindow/warnThresholdRatio").and_then(|v| v.as_f64()))
        .or_else(|| settings.raw.pointer("/contextWindow/warningRatio").and_then(|v| v.as_f64()))
        .unwrap_or(0.78)
        .clamp(0.30, 0.95);
    let compact_budget = if raw_compact_at > 0 {
        raw_compact_at.min(configured_window_u64).max(1_024)
    } else {
        ((configured_window_u64 as f64) * ratio) as u64
    }
    .max(1_024);
    let summary_max_tokens = settings
        .raw_u64("contextWindow.compaction.summaryMaxTokens", 20_000)
        .clamp(500, 100_000);
    ContextCompactor::new(crate::compact::CompactConfig {
        budget_tokens: compact_budget,
        max_tool_result_chars: (gate_threshold / 4).clamp(1_000, 16_000),
    })
    .with_summary_max_tokens(summary_max_tokens)
}

/// 압축 후 `history` 를 세션 파일의 활성 대화 `messages` 로 통째로 교체해 영속화한다.
/// 하위 에이전트를 기다리는 동안 중지(`abort-redirect`)가 오면 취소를 건다. 버리면 감시도 끝난다.
///
/// 이 감시가 병렬 묶음에만 있어, 하나만 부르거나 단계 실행일 때는 중지가 에이전트가 끝날 때까지
/// 무시됐다(답을 계속 쓰는 에이전트는 수십 분).
struct AbortWatch(tokio::task::JoinHandle<()>);

impl AbortWatch {
    fn spawn(control_file: &Path, cancel_tx: &tokio::sync::watch::Sender<bool>) -> Self {
        let (file, tx) = (control_file.to_path_buf(), cancel_tx.clone());
        AbortWatch(tokio::spawn(async move {
            loop {
                if control::has_pending_abort(&file) {
                    let _ = tx.send(true);
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }))
    }
}

impl Drop for AbortWatch {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// 엔진이 `role: user` 로 대화에 끼워 넣은 글인가 — 사용자가 쓴 요청이 아니다.
fn is_engine_added_user_text(text: &str) -> bool {
    let t = text.trim_start();
    t.starts_with(crate::session::PERMISSION_NOTE_PREFIX)
        || t.starts_with("<system-reminder>")
        || crate::desktop::image_store::starts_with_marker(t)
        || crate::session::is_internal_synthetic_prompt(t)
}

/// `call_sub_agent` 에 함께 보낼 이미지: 사용자가 이번 요청에 붙인 것 + 모델이 지정한 `image_paths`.
/// 모델이 고른 경로는 작업 폴더(와 첨부 · 스킬 폴더) 안만 허용한다 — 임의의 파일이 다른 서버로 나가면 안 된다.
fn sub_agent_images(history: &[Value], input: &Value, cwd: &std::path::Path, settings: &Settings) -> Vec<String> {
    // 사용자가 쓴 마지막 요청 — 엔진이 도구 결과 뒤에 붙이는 안내(`[Context: …]` · 승인 메모 · 화면 표지 · `<system-reminder>`)는
    // 사용자 글이 아니므로 건너뛴다. 건너뛰지 않으면 같은 턴에서 그런 안내가 붙은 뒤 부른 `call_sub_agent` 에서 첨부 이미지가 빠진다 (plan/41 Q-24).
    let mut out = history
        .iter()
        .rev()
        .filter(|m| m["role"] == "user")
        .filter_map(|m| m["content"].as_str())
        .find(|text| !is_engine_added_user_text(text))
        .map(crate::provider::attached_image_paths)
        .unwrap_or_default();
    let roots: Vec<std::path::PathBuf> = std::iter::once(cwd.to_path_buf())
        .chain(tools::outside_read_roots(cwd, settings))
        .filter_map(|r| std::fs::canonicalize(r).ok())
        .collect();
    for raw in input["image_paths"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        let path = cwd.join(raw);
        let Ok(real) = std::fs::canonicalize(&path) else { continue };
        let shown = path.to_string_lossy().into_owned();
        if roots.iter().any(|r| real.starts_with(r)) && !out.contains(&shown) {
            out.push(shown);
        }
    }
    out
}

/// 비정상 종료한 단계의 `ALWAYS_ON` 에이전트를 모두 실패 결과로 만든다.
fn failed_stage_results(cfg: &crate::agent_manager::AgentsConfig, stage: crate::agent_manager::ExecutionStage) -> Vec<crate::agent_manager::SubAgentResult> {
    cfg.sub_agents
        .iter()
        .filter(|s| s.execution_mode == crate::agent_manager::ExecutionMode::AlwaysOn && s.execution_stage == stage)
        .map(|s| crate::agent_manager::SubAgentResult {
            agent_id: s.id.clone(),
            name: s.name.clone(),
            stage: "PARALLEL".to_string(),
            ok: false,
            output: String::new(),
            latency_ms: 0,
            model_id: s.server.model_id.clone(),
            error: Some(crate::i18n::tr("하위 에이전트 실행이 비정상 종료했습니다.", "The sub-agent run ended abnormally.")),
            fallback_used: cfg.routing_policy.fallback_to_main_on_sub_error,
            a2a_task_id: None,
            a2a_state: None,
            protocol: s.a2a.transport.clone(),
            mcp_tools_used: Vec::new(),
        })
        .collect()
}

/// 걸러 낸 `image_paths` 를 보고 앞에 적는다 — 없는 파일이나 작업 폴더 밖 그림은 하위 에이전트가 보지 못했다(plan/46 K-13).
fn with_rejected_images(output: String, rejected: &[String]) -> String {
    if rejected.is_empty() {
        return output;
    }
    let list = rejected.join(", ");
    let note = crate::i18n::tr(
        &format!("[알림] 보내지 않은 이미지(없는 파일이거나 작업 폴더 밖): {list}"),
        &format!("[Notice] Images not sent (missing file or outside the workspace): {list}"),
    );
    format!("{note}\n\n{output}")
}

/// 모델이 `image_paths` 로 지정했는데 `sub_agent_images` 가 걸러 낸 경로(없는 파일 · 작업 폴더 밖).
fn rejected_image_paths(history: &[Value], input: &Value, cwd: &std::path::Path, settings: &Settings) -> Vec<String> {
    let kept = sub_agent_images(history, input, cwd, settings);
    input["image_paths"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|raw| !kept.contains(&cwd.join(raw).to_string_lossy().into_owned()))
        .map(String::from)
        .collect()
}

/// 이미지 서버에 "이 그림을 고쳐 줘"를 보냈는데 그림이 걸러졌다면 호출하지 않는다 — 글자만으로 새로 그린 그림이 성공처럼 돌아온다.
/// 걸러진 경로가 있고 대상이 이미지 서버 에이전트일 때 그 경로 목록.
fn image_request_rejected(sub: &crate::agent_manager::SubAgentConfig, history: &[Value], input: &Value, cwd: &std::path::Path, settings: &Settings) -> Option<Vec<String>> {
    if sub.server.provider_type != crate::sub_agent_image::PROVIDER {
        return None;
    }
    Some(rejected_image_paths(history, input, cwd, settings)).filter(|v| !v.is_empty())
}

/// `/status` — 지금 실행에 실제로 적용되는 값. 키는 있고 없음만, 서버 주소의 계정 정보는 뺀다.
/// 문구는 UI 언어를 따른다 (39차 QA BUG-005 — 영문 UI 에서도 한국어였다).
fn status_text(cwd: &Path, settings: &Settings, session_file: &Path) -> String {
    status_text_in(crate::i18n::ui_language(), cwd, settings, session_file)
}

fn status_text_in(lang: crate::config::Language, cwd: &Path, settings: &Settings, session_file: &Path) -> String {
    let t = |ko: &str, en: &str| crate::i18n::pick(lang, ko, en);
    let server = match reqwest::Url::parse(&settings.base_url) {
        Ok(mut url) => {
            let _ = url.set_username("");
            let _ = url.set_password(None);
            url.set_query(None);
            url.to_string()
        }
        Err(_) => settings.base_url.clone(),
    };
    let key = if settings.api_key.as_deref().is_some_and(|k| !k.trim().is_empty()) {
        t("설정됨", "set")
    } else {
        t("없음", "not set")
    };
    let messages = load_history(session_file).len();
    let model = if settings.model.trim().is_empty() { t("(미지정)", "(not set)") } else { settings.model.clone() };
    let version = env!("CARGO_PKG_VERSION");
    let mode = settings.mode.as_str();
    let permission = settings.permission_mode.as_str();
    let folder = cwd.display();
    let mut tools_line = tools::tool_availability_line(lang, &settings.raw, cwd);
    // plan_skydive: 데스크톱 제어는 켠 사람에게만 상태를 보인다(꺼져 있으면 기존 출력과 같다).
    if crate::desktop::DesktopSettings::from_settings(settings).enabled {
        let window = settings
            .raw
            .get("contextWindow")
            .and_then(|c| c.get("maxTokens"))
            .and_then(|v| v.as_u64())
            .filter(|&n| n >= 2_048)
            .map(|n| n.clamp(2_048, 2_000_000) as u32)
            .unwrap_or(crate::compact::DEFAULT_WINDOW_TOKENS);
        tools_line.push_str("\n- ");
        tools_line.push_str(&crate::desktop::status_line(settings, window));
    }
    // 데스크톱 사용자는 CLI 를 쓰지 않으므로 앱 안의 경로를 함께 안내한다 (39차 F-3).
    match lang {
        crate::config::Language::Ko => format!(
            "Connect Code {version}
- 모델: {model}
- 서버: {server}
- API 키: {key}
- 모드: {mode} (권한: {permission})
- 작업 폴더: {folder}
- 이 대화의 메시지: {messages}개
- {tools_line}
서버 연결 확인: 앱에서는 프로필 편집의 [연결 검사], 터미널에서는 `connect-engine doctor`."
        ),
        _ => format!(
            "Connect Code {version}
- Model: {model}
- Server: {server}
- API key: {key}
- Mode: {mode} (permissions: {permission})
- Work folder: {folder}
- Messages in this conversation: {messages}
- {tools_line}
To check the server connection: [Test Connection] in the profile editor (app), or `connect-engine doctor` (terminal)."
        ),
    }
}

async fn replace_session_history(
    session_file: &Path,
    run_id: &str,
    history: &[Value],
    saved_cursor: &mut usize,
    workspace: Option<&Path>,
) -> anyhow::Result<()> {
    write_session_history(session_file, run_id, history, saved_cursor, workspace, false).await
}

/// 압축 결과를 저장한다 — 모델에 보낼 `messages` 만 줄이고, 지금까지의 대화는 `archived` 에 남긴다
/// (35차 BUG-005: 예전에는 덮어써서 재시작하면 옛 대화가 영구히 사라졌다).
async fn compact_session_history(
    session_file: &Path,
    run_id: &str,
    history: &[Value],
    saved_cursor: &mut usize,
    workspace: Option<&Path>,
) -> anyhow::Result<()> {
    write_session_history(session_file, run_id, history, saved_cursor, workspace, true).await
}

async fn write_session_history(
    session_file: &Path,
    run_id: &str,
    history: &[Value],
    saved_cursor: &mut usize,
    workspace: Option<&Path>,
    compacted: bool,
) -> anyhow::Result<()> {
    if let Some(parent) = session_file.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _lock = crate::session::SessionFileLock::acquire(session_file).await;
    // 통째로 다시 읽어 바꿔 쓰므로, 들고 있던 옛 사본은 먼저 놓는다.
    session_read_cache().lock().unwrap_or_else(|e| e.into_inner()).remove(session_file);
    let parsed: Option<Value> =
        std::fs::read_to_string(session_file).ok().and_then(|r| serde_json::from_str(r.trim_start_matches('\u{feff}')).ok());
    let mut v: Value = parsed.filter(|x| x.is_object()).unwrap_or_else(|| json!({ "conversations": [] }));
    let body = &history[leading_system_count(history)..];
    let ws_str = workspace.map(|p| p.to_string_lossy().into_owned());
    let active = crate::session::active_index(&v);
    if !v["conversations"].is_array() {
        v["conversations"] = json!([]);
    }
    let convs = v["conversations"].as_array_mut().unwrap();
    if let Some(last) = active.and_then(|i| convs.get_mut(i)) {
        if last.is_object() {
            last["updatedAt"] = json!(chrono_now());
            if compacted {
                crate::session::archive_before_compaction(last, body.len());
            } else {
                crate::session::clamp_archive_coverage(last, body.len());
            }
            last["messages"] = Value::Array(body.to_vec());
            if let Some(ref ws) = ws_str {
                if last.get("workspaceRoot").and_then(|x| x.as_str()).unwrap_or("").is_empty() {
                    last["workspaceRoot"] = json!(ws);
                }
            }
        }
    } else {
        let mut rec = json!({
            "id": run_id,
            "createdAt": chrono_now(),
            "updatedAt": chrono_now(),
            "messages": body,
        });
        if let Some(ref ws) = ws_str {
            rec["workspaceRoot"] = json!(ws);
        }
        convs.push(rec);
    }
    store_session(session_file, v, workspace)?;
    *saved_cursor = body.len();
    Ok(())
}

/// 대화 이력을 세션 파일에 쓴다 (중간 저장 · 단위 테스트 호환 진입점).
/// plan/01 §3.3(2026-12-06): 이 진입점만 동기 호출부(테스트)를 가지므로, 자체
/// 1회용 current-thread 런타임으로 비동기 `save_history_delta`를 감싼다
/// (`tools.rs::delegate_run_with_meta`/`mcp.rs`/`web_search.rs`의 기존 관례와 동일).
#[allow(dead_code)]
fn save_history(session_file: &Path, run_id: &str, history: &[Value]) {
    let body = &history[leading_system_count(history)..];
    let existing = load_history(session_file).len();
    let mut cursor = existing.min(body.len());
    if let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() {
        let _ = rt.block_on(save_history_delta(session_file, run_id, history, &mut cursor, None));
    }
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

    // plan/04 §3.3-4: `paths:` 조건부 스킬은 정적 시스템 프롬프트에서 제외하고 해당 파일 접근 시 지연 주입한다.
    let unscoped: Vec<&crate::p11_runtime::SkillRecord> =
        skills.iter().filter(|sk| sk.paths.is_empty() && !sk.disable_model_invocation).collect();
    if unscoped.is_empty() {
        return String::new();
    }

    let total = unscoped.len();
    let mut out = String::from("\n\nActive Skills (use skill_lookup to read full instructions):");
    let mut included = 0usize;

    for sk in unscoped.iter().take(MAX_SKILLS) {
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

/// `goal.*` 반복 설정의 상한 — 원본 `Settings.ts`(`clampNumber(..., 1, 999, ...)`)·VS Code 설정
/// 레지스트리·데스크톱 설정 화면이 모두 999 다. E-4(QA 3차 2026-12-03): `/goal` 실행 경로만
/// 50 으로 조용히 줄여, 화면에서 고른 값이 경고 없이 무시됐다. 상한을 이 하나로 모은다.
pub(crate) const GOAL_SETTING_MAX: u64 = 999;

/// `goal.maxIterations` (기본 5, 1..=999).
pub(crate) fn goal_max_iterations(settings: &Settings) -> u32 {
    settings.raw_u64("goal.maxIterations", 5).clamp(1, GOAL_SETTING_MAX) as u32
}

/// `goal.maxAutoContinues` (기본 5, 0..=999).
pub(crate) fn goal_max_auto_continues(settings: &Settings) -> u32 {
    settings.raw_u64("goal.maxAutoContinues", 5).clamp(0, GOAL_SETTING_MAX) as u32
}

/// `goal.maxConsecutiveFailures` (기본 3, 1..=999).
pub(crate) fn goal_max_consecutive_failures(settings: &Settings) -> u32 {
    settings.raw_u64("goal.maxConsecutiveFailures", 3).clamp(1, GOAL_SETTING_MAX) as u32
}

/// 워크플로 실행 — `goal.*` · `plan.*` · `multiEdit.*` 설정 반영.
async fn run_workflow_with_settings(
    name: &str,
    objective: &str,
    cwd: &Path,
    session_file: Option<&Path>,
    verifier: &CompletionVerifier,
    _provider: &Provider,
    undo: &mut UndoManager,
    settings: &Settings,
) -> Value {
    // BUG-003: OMC 슬래시 4종은 인자(서브커맨드)가 비어 있을 때 명령 이름을 덮어쓰면 안 된다.
    let raw_args = objective.trim();
    match name {
        // 되돌리기 (Phase 4-4 · R-04) — 지난 실행의 체크포인트를 되감고 파일을 복원한다 (`--skip` / `--force` 지원).
        "undo" => {
            let tokens: Vec<&str> = raw_args.split_whitespace().collect();
            let force = tokens.contains(&"--force");
            // RC5-11(실행 QA 5차): 충돌이 없으면 `--skip` 은 건너뛸 것이 없다 — 일반 `/undo` 로 처리한다
            // (예전엔 멀쩡한 체크포인트를 버리고 "건너뛰었습니다" 라고 답했다).
            let skip_requested = tokens.contains(&"--skip");
            // 중단된 실행의 보호 안내가 남아 있으면 건너뛰기도 그것부터 알린다 — 그 전 실행의 변경을 말없이 버리지 않는다.
            let skip_requested = skip_requested && !undo.has_aborted_note();
            let skip = skip_requested && undo.target_is_blocked(None);
            let mut outcome = if force || skip {
                match undo.rewind_with_override_detail(None, force, skip) {
                    Ok((restored, backup_dir)) => {
                        save_undo_or_warn(&undo, cwd);
                        let nothing_restored = restored.is_empty();
                        let mut o = json!({
                            "ok": !restored.is_empty() || skip,
                            "restored": restored,
                            "rewind": true,
                            "skipped": skip,
                            "forced": force,
                            "backupDir": backup_dir,
                        });
                        // RC-9(실행 QA 4차 2026-12-03): 되돌릴 것이 없는 `--force` 도 "강제 되돌리기를
                        // 완료했습니다" 를 붙이고 ok:false(exit 1)였다 — 하지 않은 일을 했다고 말하면서
                        // 오류로 끝났다. 그 경우는 문구를 비워 아래 `describe_restore` 가 `/undo` 와 같은
                        // "되돌릴 파일 변경이 없습니다"(실패 아님) 로 채운다.
                        if skip {
                            o["message"] = json!("충돌 체크포인트를 건너뛰었습니다. 이전 체크포인트를 되돌리려면 `/undo` 를 다시 실행하세요.");
                        } else if !nothing_restored {
                            o["message"] = json!("강제 되돌리기를 완료했습니다(사용자 수정본은 백업됨).");
                        }
                        o
                    }
                    Err(blocked) => blocked,
                }
            } else if skip_requested {
                // 잠긴 파일은 충돌이 아니라 위에서 걸리지 않는다.
                undo_skipping_locked(undo, cwd)
            } else {
                match undo.rewind_last(None) {
                    Ok(restored) => {
                        save_undo_or_warn(&undo, cwd);
                        json!({ "ok": !restored.is_empty(), "restored": restored, "rewind": true })
                    }
                    // 원본 buildRestorePlan/restorable — 충돌이면 되감지 않고 사유 + CLI 안내를 돌려준다.
                    Err(mut blocked) => {
                        // 중단 보호 안내에는 충돌 파일용 선택지(--skip · --force)가 해당하지 않는다.
                        // 복원 실패(TOOL-03)도 충돌이 아니다 — --skip · --force 안내를 붙이지 않는다.
                        let guard = blocked["abortedTurnGuard"].as_bool().unwrap_or(false)
                            || blocked["restoreFailed"].as_bool().unwrap_or(false);
                        if guard {
                            blocked["ok"] = json!(false);
                        } else if let Some(obj) = blocked.as_object_mut() {
                            let base = obj
                                .get("reason")
                                .and_then(|v| v.as_str())
                                .unwrap_or("외부 변경으로 차단되었습니다.")
                                .to_string();
                            obj.insert(
                                "reason".into(),
                                json!(format!(
                                    "{base} (CLI: `/undo --skip` 으로 건너뛰기 또는 `/undo --force` 로 사용자 수정 백업 후 강제 되돌리기)"
                                )),
                            );
                            obj.insert("ok".into(), json!(false));
                        }
                        blocked
                    }
                }
            };
            // 잠긴 파일 때문에 막힌 것은 건너뛸 수 있다는 것을 알린다(`--force` 는 권하지 않는다).
            if outcome["restoreFailed"].as_bool().unwrap_or(false) {
                let hint = crate::i18n::tr(
                    "(CLI: `/undo --skip` 으로 이 변경을 건너뛸 수 있습니다)",
                    "(CLI: `/undo --skip` skips this change)",
                );
                let reason = format!("{} {hint}", outcome["reason"].as_str().unwrap_or_default());
                outcome["reason"] = json!(reason);
            }
            // 셸에서 관찰한 변경을 되돌렸다면 백업 위치를 결과에 싣는다 (`N-03`).
            if let (Some(notice), Some(obj)) = (undo.take_undo_notice(), outcome.as_object_mut()) {
                obj.insert("notice".into(), json!(notice));
            }
            describe_restore(false, &mut outcome);
            outcome
        }
        "redo" => {
            let mut outcome = match undo.redo_last(None) {
                Ok(restored) => {
                    save_undo_or_warn(&undo, cwd);
                    json!({ "ok": !restored.is_empty(), "restored": restored, "rewind": false })
                }
                Err(blocked) => blocked,
            };
            if let (Some(notice), Some(obj)) = (undo.take_undo_notice(), outcome.as_object_mut()) {
                obj.insert("notice".into(), json!(notice));
            }
            describe_restore(true, &mut outcome);
            outcome
        }
        // G-07 (p8) — OMC 카탈로그 4종 배선: 원본 SlashCommandRegistry 의 슬래시 커맨드 4종.
        // permission/설정 게이트는 원본처럼 live 설정에서 읽는다.
        "omc-agents" => crate::omc::slash_omc_agents(raw_args),
        // RC5-5(실행 QA 5차 2026-12-03): 예전엔 여기서 `Settings::load(&None)` 으로 기본 설정 파일만
        // 다시 읽어 `--permission-mode` · `--config` 재정의가 사라졌다(readOnly 인데 쓰기 허용).
        // 이번 실행에 실제로 적용된 `settings` 를 그대로 쓴다.
        "hooks" => crate::omc::slash_hooks(cwd, settings.permission_mode.as_str(), settings, raw_args),
        "ccg" => crate::omc::slash_ccg(cwd, settings.permission_mode.as_str(), &settings.raw, raw_args),
        "skill" => crate::omc::slash_skill(cwd, settings.permission_mode.as_str(), raw_args),
        // 원본 v1.8.2~v1.8.5 추가 슬래시 명령 3종 (/rename · /storage · /addons).
        "status" => {
            let sf = session_file
                .map(Path::to_path_buf)
                .unwrap_or_else(|| crate::session::default_session_file(&Some(cwd.to_path_buf())));
            json!({ "ok": true, "kind": "text", "text": status_text(cwd, settings, &sf) })
        }
        "new" => {
            let sf = session_file
                .map(Path::to_path_buf)
                .unwrap_or_else(|| crate::session::default_session_file(&Some(cwd.to_path_buf())));
            match crate::session::start_new_conversation(&sf) {
                Ok(id) => json!({ "ok": true, "kind": "text", "conversationId": id, "text": crate::i18n::tr("새 대화를 시작했습니다. 이전 대화는 목록(`sessions list`)에 남아 있습니다.", "Started a new chat. The previous chat stays in the list (`sessions list`).") }),
                Err(e) => json!({ "ok": false, "kind": "error", "message": crate::i18n::tr(&format!("새 대화를 시작하지 못했습니다: {e}"), &format!("Could not start a new chat: {e}")) }),
            }
        }
        "rename" => {
            // BUG-006(46차 QA): 셸 습관의 `/rename "내 대화"` 가 따옴표째 제목이 되고 `/rename ""` 이 통과했다.
            let title = rename_title(raw_args);
            let raw_args = title;
            if raw_args.is_empty() {
                json!({
                    "ok": false,
                    "kind": "error",
                    "message": crate::i18n::tr("사용법: /rename <새 제목>", "Usage: /rename <title>"),
                })
            } else {
                let sf = session_file
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| crate::session::default_session_file(&Some(cwd.to_path_buf())));
                let ok = crate::session::rename_active_conversation(&sf, raw_args).unwrap_or(false);
                json!({
                    "ok": ok,
                    "kind": "text",
                    "title": raw_args,
                    "text": if ok {
                        if crate::i18n::ui_language() == crate::config::Language::Ko {
                            format!("현재 대화 이름을 \"{raw_args}\"(으)로 변경했습니다.")
                        } else {
                            format!("Renamed active session to \"{raw_args}\".")
                        }
                    } else {
                        crate::i18n::tr("이름을 바꿀 활성 대화가 없습니다.", "No active session to rename.").to_string()
                    },
                })
            }
        }
        "storage" => slash_storage_report(cwd, raw_args),
        "addons" | "plugin" => crate::claude_compat::slash_plugin_scoped(
            cwd,
            raw_args,
            crate::claude_compat::auto_load_global_claude_plugins(&settings.raw),
        ),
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
    let (local_bytes, local_files) = measure_dir(&crate::storage::root(&cwd), &mut budget);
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
#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// 전체점검 QA(2026-12-04): `agents_config.json`의 로컬 A2A 서버가 CLI/데몬 경로에서도 실제로
    /// 뜨는지 — 전엔 승인 카드까지는 떴지만 실제로 띄우는 코드가 데스크톱에만 있어 조용히
    /// 아무 일도 안 일어났다. 직접 `start_local_a2a_server`를 불러 실제 TCP 로 discovery
    /// 엔드포인트가 응답하는지 확인한다.
    #[tokio::test]
    async fn start_local_a2a_server_actually_binds_and_serves_discovery() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let ws = std::env::temp_dir().join(format!("connect-local-a2a-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&ws).unwrap();
        // 빈 포트를 하나 골라서 쓴다 — `local_server_port`는 `clamp(1024, 65535)`를 거치므로
        // 0 을 그대로 "OS 가 골라라"로 못 쓴다(그러면 1024 로 밀려 충돌할 수 있다).
        let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let free_port = probe.local_addr().unwrap().port();
        drop(probe);
        let mut cfg = crate::agent_manager::AgentsConfig::default();
        cfg.enabled = true;
        cfg.a2a.local_server_enabled = true;
        cfg.a2a.local_server_port = free_port;

        let server = start_local_a2a_server(&cfg, &Settings::default(), &ws)
            .await
            .expect("로컬 A2A 서버가 떠야 한다");
        let (addr, handle) = (server.addr, server.handle);

        let req = format!("GET /.well-known/agent-card.json HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        stream.write_all(req.as_bytes()).await.unwrap();
        let mut buf = Vec::new();
        stream.read_to_end(&mut buf).await.unwrap();
        let resp = String::from_utf8_lossy(&buf);
        assert!(resp.starts_with("HTTP/1.1 200"), "실제로 응답해야 한다: {resp}");
        assert!(resp.contains(&cfg.main_agent.name), "discovery 응답에 에이전트 카드가 실려야 한다: {resp}");

        handle.abort();
        let _ = std::fs::remove_dir_all(&ws);
    }

    /// Z-02: 데몬의 로컬 A2A 서버는 프롬프트마다 현재 설정을 따른다 — 설정을 고치면 카드가 바뀌고, 끄면 닫히며,
    /// 같은 이유의 시작 실패는 한 번만 알린다.
    #[tokio::test]
    async fn z02_daemon_local_a2a_server_follows_the_current_settings() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let ws = std::env::temp_dir().join(format!("connect-z02-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&ws).unwrap();
        let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let free_port = probe.local_addr().unwrap().port();
        drop(probe);
        let mut cfg = crate::agent_manager::AgentsConfig::default();
        cfg.enabled = true;
        cfg.a2a.local_server_enabled = true;
        cfg.a2a.local_server_port = free_port;
        let settings = Settings::default();
        let (mut server, mut memo) = (None, None);

        async fn card_text(addr: std::net::SocketAddr) -> String {
            let req = format!("GET /.well-known/agent-card.json HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
            let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
            stream.write_all(req.as_bytes()).await.unwrap();
            let mut buf = Vec::new();
            stream.read_to_end(&mut buf).await.unwrap();
            String::from_utf8_lossy(&buf).to_string()
        }

        assert!(matches!(
            sync_daemon_a2a_server(&mut server, &mut memo, Some(&cfg), &settings, &ws).await,
            DaemonA2aSync::Started(_)
        ));
        let addr = server.as_ref().unwrap().addr;
        assert!(card_text(addr).await.contains(&cfg.main_agent.name));

        // 설정을 고치면 같은 서버가 새 카드를 낸다(다시 띄우지 않는다).
        cfg.main_agent.name = "Renamed Z02 Boss".into();
        assert!(matches!(sync_daemon_a2a_server(&mut server, &mut memo, Some(&cfg), &settings, &ws).await, DaemonA2aSync::Quiet));
        assert_eq!(server.as_ref().unwrap().addr, addr);
        assert!(card_text(addr).await.contains("Renamed Z02 Boss"));

        // 끄면 닫힌다.
        assert!(matches!(sync_daemon_a2a_server(&mut server, &mut memo, None, &settings, &ws).await, DaemonA2aSync::Quiet));
        assert!(server.is_none());
        let mut closed = false;
        for _ in 0..50 {
            if tokio::net::TcpStream::connect(addr).await.is_err() {
                closed = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(40)).await;
        }
        assert!(closed, "the server must stop accepting after it is turned off");

        // 포트가 점유돼 있으면 처음 한 번만 알린다.
        let blocker = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        cfg.a2a.local_server_port = blocker.local_addr().unwrap().port();
        match sync_daemon_a2a_server(&mut server, &mut memo, Some(&cfg), &settings, &ws).await {
            DaemonA2aSync::Failed { notify, .. } => assert!(notify, "the first failure is reported"),
            _ => panic!("a busy port must fail"),
        }
        match sync_daemon_a2a_server(&mut server, &mut memo, Some(&cfg), &settings, &ws).await {
            DaemonA2aSync::Failed { notify, .. } => assert!(!notify, "the same failure is not repeated"),
            _ => panic!("a busy port must still fail"),
        }
        drop(blocker);
        let _ = std::fs::remove_dir_all(&ws);
    }

    /// QA 20차 F-01: `context-blocked`(contextWindow.maxTokens 영구 차단)는 이미
    /// "새 채팅을 시작하세요" 전용 안내가 뜬 뒤라, 상충하는 일반 continuation 제안을
    /// 또 띄우면 안 된다. 다른 중단 사유는 그대로 제안이 뜬다(회귀 방지).
    #[test]
    fn offers_continue_excludes_context_blocked_but_keeps_other_reasons() {
        assert!(!offers_continue("context-blocked"));
        assert!(!offers_continue("aborted"));
        assert!(!offers_continue("unknown-command"));
        assert!(offers_continue("max-iterations"));
        assert!(offers_continue("stop"));
    }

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

    /// 36차 QA BUG-129-006 — 깨진 세션을 읽고(읽기 경로) 저장해도(저장 경로) 백업은 한 벌만 남는다.
    #[test]
    fn a_corrupt_session_is_backed_up_once_across_read_and_save() {
        let dir = std::env::temp_dir().join(format!("connect-save-corrupt-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join("session.json");
        std::fs::write(&file, r#"{"messages": [ {"role":"user", "content": "잘"#).unwrap();
        let _ = load_history(&file);
        save_history(&file, "run-1", &[json!({ "role": "user", "content": "hi" })]);
        let backups: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains("corrupt"))
            .collect();
        assert_eq!(backups.len(), 1, "{backups:?}");
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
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

    /// QA 20차 QA20-CLI-002 — 서로 다른 run_id(독립된 history/saved_cursor, 둘 다 "파일이
    /// 비어 있다"고 믿는 baseline)가 같은 세션 파일에 겹쳐 쓰면, 나중에 쓰는 쪽은 상대가
    /// 쓴 걸 자기 턴 뒤에 이어 붙이지 않고 별도 대화로 분리해야 한다(서로 못 본 질문에
    /// 답한 것처럼 한 대화로 섞이면 안 됨 — 데이터 손실은 없어야 함).
    #[tokio::test]
    async fn concurrent_session_writers_do_not_interleave_into_one_conversation() {
        let dir = std::env::temp_dir().join(format!("connect-concurrent-session-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join("session.json");

        let history_a = vec![
            json!({ "role": "user", "content": "A question" }),
            json!({ "role": "assistant", "content": "A answer" }),
        ];
        let history_b = vec![
            json!({ "role": "user", "content": "B question" }),
            json!({ "role": "assistant", "content": "B answer" }),
        ];
        let mut cursor_a = 0usize;
        let mut cursor_b = 0usize;

        save_history_delta(&file, "run-a", &history_a, &mut cursor_a, None).await.unwrap();
        // B 는 A 의 쓰기를 모른 채(자신의 stale baseline 그대로) 나중에 쓴다 — 실제
        // 동시성 재현(파일 락은 쓰기 자체만 보호하고, 두 run 의 baseline 계산은 각자 독립).
        save_history_delta(&file, "run-b", &history_b, &mut cursor_b, None).await.unwrap();

        let v: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        let convs = v["conversations"].as_array().unwrap();
        assert_eq!(convs.len(), 2, "서로 다른 run 의 턴이 하나의 대화로 섞이면 안 된다: {v}");
        assert_eq!(convs[0]["messages"][0]["content"], json!("A question"));
        assert_eq!(convs[0]["messages"][1]["content"], json!("A answer"));
        assert_eq!(convs[1]["messages"][0]["content"], json!("B question"));
        assert_eq!(convs[1]["messages"][1]["content"], json!("B answer"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// QA21-추가조사(2026-12-05, plan/05 §1.4/§3.4) — `saved_cursor` 이후로 새 메시지가
    /// 없으면 세션 파일을 전혀 건드리지 않아야 한다(디스크 읽기/쓰기 둘 다 생략).
    #[tokio::test]
    async fn save_history_delta_skips_disk_io_when_nothing_new_to_persist() {
        let dir = std::env::temp_dir().join(format!("connect-nochange-session-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join("session.json");

        let history = vec![json!({ "role": "user", "content": "hi" })];
        let mut cursor = 0usize;
        save_history_delta(&file, "run-1", &history, &mut cursor, None).await.unwrap();
        assert!(file.is_file(), "첫 저장은 파일을 만들어야 한다");
        let mtime_after_first_save = std::fs::metadata(&file).unwrap().modified().unwrap();

        std::thread::sleep(std::time::Duration::from_millis(20));
        // 같은 history/cursor 로 다시 호출 — 새로 추가된 메시지가 없다.
        save_history_delta(&file, "run-1", &history, &mut cursor, None).await.unwrap();
        let mtime_after_noop_save = std::fs::metadata(&file).unwrap().modified().unwrap();
        assert_eq!(
            mtime_after_first_save, mtime_after_noop_save,
            "추가된 메시지가 없는데 파일이 다시 쓰였다(불필요한 전체 재작성)"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// qwen-code 비교조사 후속(2026-12-05, plan/05 §3.4 점 3) — 프로세스 내 세션 캐시이 mtime이
    /// 바뀐(= 우리 모르게 파일이 바뀐) 경우를 맹신하지 않고 반드시 디스크를 다시 읽어야 한다.
    #[tokio::test]
    async fn save_history_delta_falls_back_to_disk_when_the_file_changed_behind_the_cache() {
        let dir = std::env::temp_dir().join(format!("connect-cache-fallback-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join("session.json");

        let history_a = vec![json!({ "role": "user", "content": "first" })];
        let mut cursor_a = 0usize;
        save_history_delta(&file, "run-1", &history_a, &mut cursor_a, None).await.unwrap();

        // 캐시가 우리 쓰기를 기억한 "직후", 다른 무언가가(여기선 테스트가 직접) 파일을 건드린다 —
        // mtime이 바뀌므로 다음 호출은 캐시를 못 믿고 디스크를 다시 읽어야 한다.
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(&file, "{\"conversations\":[{\"id\":\"external\",\"messages\":[{\"role\":\"user\",\"content\":\"EXTERNAL_WRITE\"}]}]}").unwrap();

        let history_b = vec![
            json!({ "role": "user", "content": "first" }),
            json!({ "role": "assistant", "content": "second" }),
        ];
        save_history_delta(&file, "run-1", &history_b, &mut cursor_a, None).await.unwrap();

        let v: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        let convs = v["conversations"].as_array().unwrap();
        // 외부에서 바뀐 내용("EXTERNAL_WRITE")이 캐시에 가려 사라지면 안 된다.
        let has_external_content = convs
            .iter()
            .any(|c| c["messages"].as_array().into_iter().flatten().any(|m| m["content"] == json!("EXTERNAL_WRITE")));
        assert!(has_external_content, "캐시가 외부 변경을 덮어써서 날렸다: {v}");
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
        let trust_file = crate::trust::TrustStore::store_path(&dir);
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

    /// 26차 QA(2026-12-06, UX-03): `--yes`로 작업공간 밖 쓰기가 자동 승인되면(`policy.evaluate()`가
    /// Allow를 바로 돌려줌) "작업공간 밖 경로 — …" 경고가 그동안 전혀 나가지 않았다 — 판정 전에
    /// 먼저 계산·경고하도록 고쳤으니 Allowed로 끝나도 캡처된 이벤트에 그 경고가 있어야 한다.
    #[tokio::test]
    async fn check_permission_yes_auto_approves_outside_workspace_write_but_still_warns() {
        use crate::config::{PermissionMode, RunMode};

        let dir = std::env::temp_dir().join(format!("connect-agent-ux03-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let control_file = dir.join("control.json");

        let mut settings = Settings::default();
        settings.mode = RunMode::Edit;
        settings.permission_mode = PermissionMode::WorkspaceWrite;
        settings.interactive_control_timeout_ms = 60;
        let mut renderer = WebviewRenderer::new_capturing(&settings);
        let mut trust = crate::trust::TrustStore::load(&dir);
        let mut queue = crate::p16_admission::PromptQueue::new();
        let (cancel_tx, _cancel_rx) = tokio::sync::watch::channel(false);
        let mut allow_for_run = false;

        let tc = ToolCall {
            id: "tc-ux03".into(),
            name: "write_file".into(),
            input: json!({ "path": "../outside.txt", "content": "leaked" }),
        };
        let input = json!({ "path": "../outside.txt", "content": "leaked" });
        let res = check_permission(
            &mut renderer,
            &control_file,
            &settings,
            &tc,
            &input,
            &mut trust,
            &mut allow_for_run,
            &dir,
            false,
            true, // --yes
            false,
            &Some("write".into()),
            true,
            &mut queue,
            &cancel_tx,
        )
        .await
        .unwrap();
        assert_eq!(res, PermissionDecision::Allowed, "--yes must still auto-approve a non-critical outside-workspace write");

        let out = renderer.captured.expect("capture enabled");
        let warned = out.iter().any(|m| {
            m["type"] == "userMessage"
                && m["event"]["message"]
                    .as_str()
                    .unwrap_or("")
                    .contains("outside.txt")
        });
        assert!(warned, "no outside-workspace warning emitted, captured events: {out:?}");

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
        let mut queue = crate::p16_admission::PromptQueue::new();
        let (cancel_tx, _cancel_rx) = tokio::sync::watch::channel(false);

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
            &mut queue,
            &cancel_tx,
        )
        .await
        .unwrap();
        assert_eq!(res, PermissionDecision::Unanswered("timeout"));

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
                &mut queue,
                &cancel_tx,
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
                &mut queue,
                &cancel_tx,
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
                &mut queue,
                &cancel_tx,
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
                &mut queue,
                &cancel_tx,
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
                &mut queue,
                &cancel_tx,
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
                &mut queue,
                &cancel_tx,
            )
            .await
            .unwrap(),
            PermissionDecision::Allowed
        );

        // ReadOnly mode -> immediately PolicyDenied("readOnly") even with allow_for_run = true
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
                &mut queue,
                &cancel_tx,
            )
            .await
            .unwrap(),
            PermissionDecision::PolicyDenied("readOnly")
        );

        assert!(!crate::trust::TrustStore::store_path(&dir).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 18차 QA(2026-12-04, E-03): 비대화형(`host_control: false`) 이고 아무도 답할 수 없을 때,
    /// `ask_user`(RC-1)엔 있던 "상한을 기다리지 않고 바로 결정" 단축 경로가 `check_permission`
    /// 에는 없어서, critical/삭제류 명령이 항상 5분(여기선 테스트용으로 짧게 둔 상한) 가득 대기
    /// 했다 — 시작 배너("승인 카드 없이 실행됩니다")와 실제 동작이 달랐다. 이제는 그 상한을
    /// 기다리지 않고 즉시 거부(= 상한 경과 시의 기존 결과와 동일)로 끝나야 한다.
    #[tokio::test]
    async fn check_permission_decides_immediately_without_host_control_instead_of_waiting_the_full_timeout() {
        use crate::config::{PermissionMode, RunMode};
        let dir = std::env::temp_dir().join(format!("connect-e03-chk-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let control_file = dir.join("control.json");
        let mut settings = Settings::default();
        // plan/42: AUTO 는 위험 명령도 묻지 않고 허용한다 — "물을 사람이 없으면 즉시 결정" 은 RUN 의 계약이다.
        settings.mode = RunMode::Run;
        settings.permission_mode = PermissionMode::DangerFullAccess;
        // 상한을 길게 둔다 — 수정 전이었다면 반드시 이 상한을 다 기다렸을 것, 수정 후에는
        // 상한과 무관하게 거의 즉시 끝나야 한다(시간으로 "대기 생략"과 "대기함"을 구분).
        settings.interactive_control_timeout_ms = 20_000;
        let mut renderer = WebviewRenderer::new(&settings, &None);
        let mut trust = crate::trust::TrustStore::load(&dir);
        let mut allow_for_run = false;
        let mut queue = crate::p16_admission::PromptQueue::new();
        let (cancel_tx, _cancel_rx) = tokio::sync::watch::channel(false);
        let tc = ToolCall { id: "tc-1".into(), name: "bash".into(), input: json!({}) };
        let crit_cmd = json!({ "command": "rm -rf /" });

        let started = std::time::Instant::now();
        let decision = tokio::time::timeout(
            Duration::from_secs(10),
            check_permission(
                &mut renderer,
                &control_file,
                &settings,
                &tc,
                &crit_cmd,
                &mut trust,
                &mut allow_for_run,
                &dir,
                false, // terminal
                false, // yes
                false, // json_output
                &Some("execute".into()),
                false, // host_control — 아무도 답할 수 없다
                &mut queue,
                &cancel_tx,
            ),
        )
        .await
        .expect("must not block for the full 20s timeout")
        .unwrap();
        let elapsed = started.elapsed();
        assert_eq!(decision, PermissionDecision::Unanswered("nobody"));
        assert!(
            elapsed < Duration::from_secs(5),
            "20초 상한을 기다리지 않고 바로 결정했어야 한다 — 실제: {elapsed:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn dl03_check_permission_wait_preserves_queued_prompts_and_abort_redirect_text() {
        // DL-03(코드감사 2026-12-01): 승인 카드 대기 중 도착한 `queue` 프롬프트와
        // abort-redirect 가 데려온 새 지시문이 예전엔 inbox 에서 지워진 채로 완전히
        // 사라졌다 — 이제는 `queue`(호출자가 넘긴 PromptQueue)에 들어가 있어야 한다.
        use crate::config::{PermissionMode, RunMode};
        let dir = std::env::temp_dir().join(format!("connect-dl03-chk-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let control_file = dir.join("control.json");
        let mut settings = Settings::default();
        settings.mode = RunMode::Edit;
        settings.permission_mode = PermissionMode::WorkspaceWrite;
        settings.interactive_control_timeout_ms = 3_000;
        let mut renderer = WebviewRenderer::new(&settings, &None);
        let mut trust = crate::trust::TrustStore::load(&dir);
        let mut allow_for_run = false;
        let mut queue = crate::p16_admission::PromptQueue::new();
        let (cancel_tx, _cancel_rx) = tokio::sync::watch::channel(false);
        let tc = ToolCall { id: "tc-1".into(), name: "write_file".into(), input: json!({}) };
        let write = json!({ "path": "src/a.rs", "content": "x" });

        crate::control::write_prompt(&control_file, "queued while waiting", "queue").unwrap();
        crate::control::write_prompt(&control_file, "steer now", "inject").unwrap();
        crate::control::write_prompt(&control_file, "new direction", "abort-redirect").unwrap();

        let decision = check_permission(
            &mut renderer,
            &control_file,
            &settings,
            &tc,
            &write,
            &mut trust,
            &mut allow_for_run,
            &dir,
            false,
            false,
            false,
            &Some("write".into()),
            true,
            &mut queue,
            &cancel_tx,
        )
        .await
        .unwrap();
        assert_eq!(decision, PermissionDecision::Aborted);
        let texts: Vec<&str> = queue.pending().iter().map(|p| p.text.as_str()).collect();
        assert!(texts.contains(&"queued while waiting"), "{texts:?}");
        assert!(texts.contains(&"steer now"), "{texts:?}");
        assert!(texts.contains(&"new direction"), "{texts:?}");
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

    #[test]
    fn stdin_prompt_uses_the_prompt_file_decoder() {
        let utf16 = |be: bool| -> Vec<u8> {
            let mut bytes = if be { vec![0xFE, 0xFF] } else { vec![0xFF, 0xFE] };
            for unit in "UTF16 표준입력".encode_utf16() {
                bytes.extend_from_slice(&if be { unit.to_be_bytes() } else { unit.to_le_bytes() });
            }
            bytes
        };
        for be in [false, true] {
            assert_eq!(read_stdin_prompt(utf16(be).as_slice()).unwrap(), "UTF16 표준입력");
        }
        assert_eq!(read_stdin_prompt(&b"\xef\xbb\xbfhello"[..]).unwrap(), "hello");
        assert!(read_stdin_prompt(&b" \r\n"[..]).unwrap_err().contains("empty"));
        assert!(read_stdin_prompt(&b""[..]).is_err());
    }

    #[test]
    fn detect_unfinished_promise_matches_only_pending_next_step() {
        assert!(detect_unfinished_promise("먼저 파일을 읽었습니다.\n이제 `agent.rs` 파일을 수정하겠습니다."));
        assert!(detect_unfinished_promise("Step 1 checked.\nLet me edit the config file next:"));
        assert!(detect_unfinished_promise("- I will now run cargo test"));
        assert!(!detect_unfinished_promise("모든 작업을 완료했습니다. 추가로 필요한 게 있으면 말씀해 주세요."));
        assert!(!detect_unfinished_promise("Let me know if you need anything else."));
        assert!(!detect_unfinished_promise("The bug is fixed and verified. Done."));
        assert!(!detect_unfinished_promise(""));
    }

    pub(crate) static AGENT_RUN_MUTEX: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    async fn spawn_scripted_sse_server(
        responses: Vec<String>,
    ) -> (String, std::sync::Arc<tokio::sync::Mutex<Vec<Value>>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let recorded = std::sync::Arc::new(tokio::sync::Mutex::new(Vec::<Value>::new()));
        let rec_clone = recorded.clone();
        let queue = std::sync::Arc::new(tokio::sync::Mutex::new(std::collections::VecDeque::from(responses)));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else { break };
                let rec = rec_clone.clone();
                let q = queue.clone();
                tokio::spawn(async move {
                    let mut raw = Vec::new();
                    let mut buf = [0u8; 4096];
                    let header_end = loop {
                        let Ok(n) = sock.read(&mut buf).await else { return };
                        if n == 0 { return; }
                        raw.extend_from_slice(&buf[..n]);
                        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                            break pos + 4;
                        }
                    };
                    let headers = String::from_utf8_lossy(&raw[..header_end]);
                    let content_len: usize = headers
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            if k.trim().eq_ignore_ascii_case("content-length") {
                                v.trim().parse().ok()
                            } else {
                                None
                            }
                        })
                        .unwrap_or(0);
                    while raw.len() < header_end + content_len {
                        let Ok(n) = sock.read(&mut buf).await else { return };
                        if n == 0 { break; }
                        raw.extend_from_slice(&buf[..n]);
                    }
                    let body_bytes = &raw[header_end..(header_end + content_len).min(raw.len())];
                    if let Ok(req_json) = serde_json::from_slice::<Value>(body_bytes) {
                        rec.lock().await.push(req_json);
                    }
                    let sse = q.lock().await.pop_front().unwrap_or_else(|| {
                        concat!(
                            "data: {\"id\":\"x\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"fallback\"}}]}\n\n",
                            "data: {\"id\":\"x\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                            "data: [DONE]\n\n"
                        ).to_string()
                    });
                    // `DELAY_MS:<n>\n<본문>` — 그만큼 기다렸다가 답한다(느린 모델 흉내, RC-2 시험).
                    let sse = match sse.strip_prefix("DELAY_MS:").and_then(|rest| rest.split_once('\n')) {
                        Some((ms, body)) => {
                            tokio::time::sleep(Duration::from_millis(ms.trim().parse().unwrap_or(0))).await;
                            body.to_string()
                        }
                        None => sse,
                    };
                    // `HTTP_400:<본문>` — 요청 거절(창 넘침 등)을 흉내 낸다.
                    let (status, sse) = match sse.strip_prefix("HTTP_400:") {
                        Some(body) => ("400 Bad Request", body.to_string()),
                        None => ("200 OK", sse),
                    };
                    let resp = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
                        sse.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                    let _ = sock.shutdown().await;
                });
            }
        });
        (format!("http://127.0.0.1:{}/v1", addr.port()), recorded)
    }

    /// QA21-추가조사(2026-12-05, plan/05 §1.6/§3.6): `GET .../models`(모델 프로브)와
    /// `POST .../chat/completions`(생성 요청)를 요청 줄의 메서드로 구분해 응답하는 서버 —
    /// `run_command`의 모델 자동선택 + 시스템 프롬프트 동시 조립 경로를 실제로 검증한다.
    async fn spawn_model_probe_and_chat_server(
        models_json: Value,
        chat_sse: String,
    ) -> (String, std::sync::Arc<tokio::sync::Mutex<Vec<Value>>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let recorded = std::sync::Arc::new(tokio::sync::Mutex::new(Vec::<Value>::new()));
        let rec_clone = recorded.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else { break };
                let rec = rec_clone.clone();
                let models_body = models_json.to_string();
                let chat_body = chat_sse.clone();
                tokio::spawn(async move {
                    let mut raw = Vec::new();
                    let mut buf = [0u8; 4096];
                    let header_end = loop {
                        let Ok(n) = sock.read(&mut buf).await else { return };
                        if n == 0 { return; }
                        raw.extend_from_slice(&buf[..n]);
                        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                            break pos + 4;
                        }
                    };
                    let headers = String::from_utf8_lossy(&raw[..header_end]);
                    let is_models = headers.lines().next().unwrap_or("").contains("/models");
                    let content_len: usize = headers
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            if k.trim().eq_ignore_ascii_case("content-length") {
                                v.trim().parse().ok()
                            } else {
                                None
                            }
                        })
                        .unwrap_or(0);
                    while raw.len() < header_end + content_len {
                        let Ok(n) = sock.read(&mut buf).await else { return };
                        if n == 0 { break; }
                        raw.extend_from_slice(&buf[..n]);
                    }
                    if !is_models {
                        let body_bytes = &raw[header_end..(header_end + content_len).min(raw.len())];
                        if let Ok(req_json) = serde_json::from_slice::<Value>(body_bytes) {
                            rec.lock().await.push(req_json);
                        }
                    }
                    let resp = if is_models {
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{models_body}",
                            models_body.len()
                        )
                    } else {
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{chat_body}",
                            chat_body.len()
                        )
                    };
                    let _ = sock.write_all(resp.as_bytes()).await;
                    let _ = sock.shutdown().await;
                });
            }
        });
        (format!("http://127.0.0.1:{}/v1", addr.port()), recorded)
    }

    #[tokio::test]
    async fn run_command_auto_selects_model_from_probe_while_assembling_system_prompt_concurrently() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("connect-coldstart-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("AGENTS.md"), "RULE: QA21_COLDSTART_MARKER").unwrap();
        let (base_url, reqs) = spawn_model_probe_and_chat_server(
            json!({ "data": [{ "id": "mock-auto-model" }] }),
            sse_text_turn("done", "stop"),
        )
        .await;
        // `model: ""` 로 프로브 경로를 강제한다 — `make_test_args` 기본값 "mock-gpt" 를 덮어쓴다.
        let args = make_test_args(&dir, "hello", &base_url, json!({ "model": "" }));
        run_command(&args).await.unwrap();

        let captured = reqs.lock().await;
        assert_eq!(captured.len(), 1, "probe must not count as a chat request");
        // 프로브가 고른 모델이 실제 채팅 요청에 반영됐는가(동시 실행이 settings.model 확정을 깨지 않았는가).
        assert_eq!(captured[0]["model"].as_str(), Some("mock-auto-model"));
        // 동시에 조립된 시스템 프롬프트(AGENTS.md 주입)가 그대로 history[0] 에 들어갔는가.
        let sys_content = captured[0]["messages"][0]["content"].as_str().unwrap_or("");
        assert!(sys_content.contains("QA21_COLDSTART_MARKER"), "got: {sys_content}");
        assert!(!RUN_FAILED.load(std::sync::atomic::Ordering::SeqCst));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// qwen-code 비교조사(2026-12-05, plan/02 §3 B.2) — SecondBrain 자동 색인(매 read_file/
    /// write_file/edit_file/patch_file 뒤, `autoIndexUsedFiles` 기본 켜짐)이 더는 `file_sha256`을
    /// `""`로 덮어쓰지 않아, 그 뒤로도 ContextStore의 노후(stale) 감지가 계속 정확해야 한다.
    #[tokio::test]
    async fn second_brain_auto_index_after_read_file_does_not_break_staleness_detection() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("connect-ctxfix-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("target.txt"), "needle in the file").unwrap();

        let (base_url, _reqs) = spawn_scripted_sse_server(vec![
            sse_tool_turn("tc1", "read_file", json!({ "path": "target.txt" })),
            sse_text_turn("read it", "stop"),
        ])
        .await;
        let args = make_test_args(&dir, "read target.txt", &base_url, json!({}));
        run_command(&args).await.unwrap();
        assert!(!RUN_FAILED.load(std::sync::atomic::Ordering::SeqCst));

        let store = crate::context_store::ContextStore::open(&dir).unwrap();
        let hits = store.search(&["needle".to_string()], 5, true).unwrap();
        assert_eq!(hits.len(), 1, "run_command 전체 경로(SecondBrain 자동 색인 포함)를 거친 뒤에도 색인돼 있어야 한다");
        assert!(!hits[0].stale, "아직 안 바뀜 — 버그라면 run_command 뒤 fingerprint가 \"\"로 덮여 있어도 우연히 stale=false 로 보일 수 있다");

        // 디스크에서 실제로 바뀌면 — fingerprint가 ""로 깨져 있었다면 이 단계에서 stale 감지가
        // 실패한다(빈 지문은 항상 "최신"으로 간주되므로).
        std::fs::write(dir.join("target.txt"), "needle in the file, edited").unwrap();
        let hits = store.search(&["needle".to_string()], 5, true).unwrap();
        assert_eq!(hits.len(), 1);
        assert!(hits[0].stale, "SecondBrain 자동 색인이 fingerprint를 \"\"로 덮어썼다면 여기서 stale 감지가 실패한다");

        let _ = std::fs::remove_dir_all(&dir);
    }

    fn sse_text_turn(text: &str, finish_reason: &str) -> String {
        let chunk1 = json!({
            "id": "1",
            "choices": [{ "index": 0, "delta": { "content": text } }]
        });
        let chunk2 = json!({
            "id": "1",
            "choices": [{ "index": 0, "delta": {}, "finish_reason": finish_reason }]
        });
        format!("data: {chunk1}\n\ndata: {chunk2}\n\ndata: [DONE]\n\n")
    }

    fn sse_tool_turn(id: &str, name: &str, input: Value) -> String {
        let chunk1 = json!({
            "id": "1",
            "choices": [{
                "index": 0,
                "delta": {
                    "role": "assistant",
                    "tool_calls": [{
                        "index": 0,
                        "id": id,
                        "type": "function",
                        "function": { "name": name, "arguments": input.to_string() }
                    }]
                }
            }]
        });
        let chunk2 = json!({
            "id": "1",
            "choices": [{ "index": 0, "delta": {}, "finish_reason": "tool_calls" }]
        });
        format!("data: {chunk1}\n\ndata: {chunk2}\n\ndata: [DONE]\n\n")
    }

    #[tokio::test]
    async fn sh10_run_subagent_honors_a_real_cancel_signal_instead_of_a_dummy_channel() {
        // SH-10(코드감사 2026-12-01): 예전엔 반복마다 더미 채널을 새로 만들어 아무도
        // 보내지 않았다 — 실제 취소 채널을 넘기면 첫 반복에서부터 즉시 멈춰야 한다
        // (LLM 호출 자체에 닿지 않아야 한다).
        let _guard = AGENT_RUN_MUTEX.lock().await;
        let dir = std::env::temp_dir().join(format!("connect-subagent-cancel-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (base_url, reqs) = spawn_scripted_sse_server(vec![]).await;
        let mut settings = Settings::default();
        settings.engine = crate::config::EngineId::OpenaiCompat;
        settings.base_url = base_url;
        settings.model = "mock-gpt".into();
        let (tx, rx) = tokio::sync::watch::channel(false);
        tx.send(true).unwrap();
        let started = std::time::Instant::now();
        let result = run_subagent(&settings, &dir, "do something", Some(rx)).await.unwrap();
        let elapsed = started.elapsed();
        assert_eq!(result, "[중단됨]");
        assert_eq!(reqs.lock().await.len(), 0, "cancelled before the first turn must never reach the LLM");
        assert!(elapsed < std::time::Duration::from_secs(2), "took {elapsed:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// plan/44 S-10: 하위 에이전트의 느린 읽기 도구(grep·web_fetch 등)는 별도 스레드로 떼어 돌리되 결과는 그대로 모델에 돌아간다.
    #[tokio::test]
    async fn s10_a_sub_agent_runs_slow_read_tools_detached_and_still_gets_the_result() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        let dir = std::env::temp_dir().join(format!("connect-subagent-s10-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("note.txt"), "alpha\nneedle-in-the-haystack\nomega\n").unwrap();
        let (base_url, reqs) = spawn_scripted_sse_server(vec![
            sse_tool_turn("g", "grep", json!({ "pattern": "needle-in", "path": "." })),
            sse_text_turn("found it", "stop"),
        ])
        .await;
        let mut settings = Settings::default();
        settings.engine = crate::config::EngineId::OpenaiCompat;
        settings.base_url = base_url;
        settings.model = "mock-gpt".into();
        assert_eq!(run_subagent(&settings, &dir, "find the needle", None).await.unwrap(), "found it");
        let reqs = reqs.lock().await;
        assert_eq!(reqs.len(), 2);
        let second = reqs[1]["messages"].to_string();
        assert!(second.contains("needle-in-the-haystack"), "grep 결과가 모델에 전달돼야 한다: {second}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn qa34_run_subagent_recovers_from_an_empty_final_response() {
        // 실서버(34차): 사고만 내고 본문을 비운 응답이 그대로 `completed` + 빈 message 로 올라갔다.
        let _guard = AGENT_RUN_MUTEX.lock().await;
        let dir = std::env::temp_dir().join(format!("connect-subagent-empty-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (base_url, reqs) = spawn_scripted_sse_server(vec![
            sse_text_turn("", "stop"),
            sse_text_turn("note first line: delegate-target-line-1", "stop"),
        ])
        .await;
        let mut settings = Settings::default();
        settings.engine = crate::config::EngineId::OpenaiCompat;
        settings.base_url = base_url;
        settings.model = "mock-gpt".into();
        let result = run_subagent(&settings, &dir, "read note.txt", None).await.unwrap();
        assert_eq!(result, "note first line: delegate-target-line-1");
        let reqs = reqs.lock().await;
        assert_eq!(reqs.len(), 2, "one empty answer must trigger exactly one recovery request");
        let last_user = reqs[1]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .rev()
            .find(|m| m["role"] == "user")
            .map(|m| m["content"].as_str().unwrap_or("").to_string())
            .unwrap_or_default();
        assert!(last_user.contains("[Empty Response Recovery] attempt 1/3"), "{last_user}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D-1(plan/14): 12턴을 도구 호출로만 쓰면 빈 `Ok("")` 가 아니라 실패 + 마무리 정리가 올라간다.
    /// MA-04·12·13: EDIT 모드의 하위 에이전트는 셸을 못 돌리고(파일 수정은 됨), 병합 도구가 없고, 프로젝트 규칙을 받는다.
    #[tokio::test]
    async fn a_sub_agent_in_edit_mode_gets_no_shell_no_merge_and_the_project_rules() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        for (mode, shell_runs) in [(crate::config::RunMode::Edit, false), (crate::config::RunMode::Auto, true)] {
            let dir = std::env::temp_dir().join(format!("connect-ma-sub-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("AGENTS.md"), "RULE-MARKER-42").unwrap();
            let (base_url, reqs) = spawn_scripted_sse_server(vec![
                sse_tool_turn("b", "bash", json!({ "command": "echo hi > shell.txt" })),
                sse_tool_turn("w", "write_file", json!({ "path": "w.txt", "content": "x" })),
                sse_tool_turn("m", "apply_agent_merge", json!({ "all": true })),
                sse_text_turn("done", "stop"),
            ])
            .await;
            let mut settings = Settings::default();
            settings.engine = crate::config::EngineId::OpenaiCompat;
            settings.base_url = base_url;
            settings.model = "mock-gpt".into();
            settings.mode = mode;
            assert_eq!(run_subagent(&settings, &dir, "go", None).await.unwrap(), "done");
            assert!(dir.join("w.txt").is_file(), "{mode:?}");
            assert_eq!(dir.join("shell.txt").is_file(), shell_runs, "{mode:?}");
            let reqs = reqs.lock().await;
            assert!(reqs[0]["messages"][0]["content"].as_str().unwrap().contains("RULE-MARKER-42"));
            let offered: Vec<&str> = reqs[0]["tools"].as_array().unwrap().iter().filter_map(|t| t["function"]["name"].as_str()).collect();
            assert!(!offered.contains(&"apply_agent_merge") && !offered.contains(&"worker_task"), "{offered:?}");
            let last = reqs[3]["messages"].to_string();
            assert!(last.contains("tool is disabled inside sub-agent"));
            assert_eq!(last.contains("it cannot ask for approval"), !shell_runs, "{mode:?}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// plan/41 Q-05 검증 결과: 하위 에이전트의 `ToolExecutor::execute`(tools.rs `exec_item` 검사)가 이미 미승인 작업 폴더
    /// 프로그램(ast-grep 사용자 설정)을 거절한다 — 계획서의 "우회" 주장은 사실이 아니었고, 이 시험은 그 거절을 고정해 둔다.
    #[tokio::test]
    async fn a_sub_agent_does_not_run_an_unapproved_workspace_program() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        let dir = std::env::temp_dir().join(format!("connect-sub-exec-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("sgconfig.yml"), "ruleDirs: []\ncustomLanguages:\n  x: {}\n").unwrap();
        let item = crate::workspace_exec::ast_grep_item(&dir).expect("customLanguages 가 있으면 승인 대상이다");
        assert!(!crate::exec_gate::is_approved(&dir, &item), "시험 전제: 미승인");
        let (base_url, reqs) = spawn_scripted_sse_server(vec![
            sse_tool_turn("a", "ast_grep_search", json!({ "pattern": "foo($A)", "language": "rust" })),
            sse_text_turn("done", "stop"),
        ])
        .await;
        let mut settings = Settings::default();
        settings.engine = crate::config::EngineId::OpenaiCompat;
        settings.base_url = base_url;
        settings.model = "mock-gpt".into();
        assert_eq!(run_subagent(&settings, &dir, "go", None).await.unwrap(), "done");
        let reqs = reqs.lock().await;
        let tool_result = reqs[1]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .rev()
            .find(|m| m["role"] == "tool")
            .map(|m| m["content"].to_string())
            .unwrap_or_default();
        assert!(tool_result.contains("unapproved") || tool_result.contains("승인하지 않은"), "승인 거절 문구가 아니다: {tool_result}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_sub_agent_shell_follows_whether_the_main_agent_would_ask() {
        let mut s = Settings::default();
        let dir = std::env::temp_dir();
        for (mode, expected) in [(crate::config::RunMode::Auto, true), (crate::config::RunMode::Run, true), (crate::config::RunMode::Edit, false), (crate::config::RunMode::MultiEdit, false)] {
            s.mode = mode;
            assert_eq!(shell_runs_without_a_card(&s, &dir), expected, "{mode:?}");
            // MCP 호출은 설치 때 승인한 것으로 보고 모드와 무관하게 카드 없이 실행한다(2026-12-16 사용자 결정).
            assert!(runs_without_a_card(&s, &dir, "mcp", "mcp", &json!({})), "mcp {mode:?}");
        }
        assert!(shell_runs_without_a_card(&settings_for_delegate(&s, true), &dir), "--yes");
        assert!(runs_without_a_card(&settings_for_delegate(&s, true), &dir, "mcp", "mcp", &json!({})), "--yes mcp");
        s.permission_mode = crate::config::PermissionMode::DangerFullAccess;
        assert!(shell_runs_without_a_card(&s, &dir));
    }

    #[tokio::test]
    async fn d1_run_subagent_that_spends_every_turn_on_tools_fails_with_a_wrap_up() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        let dir = std::env::temp_dir().join(format!("connect-subagent-limit-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut turns: Vec<String> = (0..12)
            .map(|i| sse_tool_turn(&format!("c{i}"), "glob", json!({ "pattern": "*.nothing" })))
            .collect();
        turns.push(sse_text_turn("done: scanned files; left: the report", "stop"));
        let (base_url, reqs) = spawn_scripted_sse_server(turns).await;
        let mut settings = Settings::default();
        settings.engine = crate::config::EngineId::OpenaiCompat;
        settings.base_url = base_url;
        settings.model = "mock-gpt".into();
        let err = run_subagent(&settings, &dir, "scan", None).await.expect_err("a truncated run must not be Ok");
        let msg = err.to_string();
        assert!(msg.contains("done: scanned files; left: the report"), "{msg}");
        let reqs = reqs.lock().await;
        assert_eq!(reqs.len(), 13, "12 tool turns + exactly one wrap-up");
        let wrap = &reqs[12];
        assert!(wrap["tools"].as_array().map_or(true, |t| t.is_empty()), "the wrap-up turn must carry no tools");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D-1: 마무리 턴까지 비어도 성공이 아니라 한도 문구만 있는 실패다.
    #[tokio::test]
    async fn d1_run_subagent_turn_limit_without_a_wrap_up_still_fails() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        let dir = std::env::temp_dir().join(format!("connect-subagent-limit2-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut turns: Vec<String> = (0..12)
            .map(|i| sse_tool_turn(&format!("c{i}"), "glob", json!({ "pattern": "*.nothing" })))
            .collect();
        turns.push(sse_text_turn("", "stop"));
        let (base_url, _reqs) = spawn_scripted_sse_server(turns).await;
        let mut settings = Settings::default();
        settings.engine = crate::config::EngineId::OpenaiCompat;
        settings.base_url = base_url;
        settings.model = "mock-gpt".into();
        let err = run_subagent(&settings, &dir, "scan", None).await.expect_err("must fail");
        assert!(err.to_string().contains("12"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// plan/46 K-03·K-04·K-21: 작은 창에서는 결과를 줄여 싣고, 잘린 답은 표시하고, 실패에는 한 일을 싣는다.
    #[tokio::test]
    async fn a_delegated_run_stays_inside_its_window_and_says_what_was_cut_or_done() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        let dir = std::env::temp_dir().join(format!("connect-subagent-window-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("big.txt"), "0123456789\n".repeat(4_000)).unwrap();
        let mut settings = Settings::default();
        settings.engine = crate::config::EngineId::OpenaiCompat;
        settings.model = "mock-gpt".into();
        settings.max_tokens = 1_000;
        settings.raw = json!({ "contextWindow": { "maxTokens": 8_192 } });

        let (base_url, reqs) = spawn_scripted_sse_server(vec![
            sse_tool_turn("a", "read_file", json!({ "path": "big.txt" })),
            sse_text_turn("half an answer", "length"),
        ])
        .await;
        settings.base_url = base_url;
        let out = run_subagent(&settings, &dir, "read it", None).await.unwrap();
        assert!(out.starts_with("half an answer") && out.contains("Max Tokens"), "{out}");
        let sent = reqs.lock().await[1]["messages"].as_array().unwrap().iter().find(|m| m["role"] == "tool").unwrap()["content"].as_str().unwrap().len();
        let cap = crate::sub_agent_tools::tool_result_cap(8_192, 20_000);
        assert!(sent < cap + 300, "{sent} > {cap}");

        // 도구를 돌린 뒤 서버가 죽으면 실패에 무엇을 했는지 남는다.
        let cut = "data: {\"choices\":[{\"delta\":{\"content\":\"x\"}}]}\n\n".to_string();
        let mut script = vec![sse_tool_turn("w", "write_file", json!({ "path": "w.txt", "content": "x" }))];
        script.extend(std::iter::repeat(cut).take(6));
        let (base_url, _reqs) = spawn_scripted_sse_server(script).await;
        settings.base_url = base_url;
        settings.mode = crate::config::RunMode::Auto;
        let err = run_subagent(&settings, &dir, "write", None).await.expect_err("no second answer");
        assert!(err.to_string().contains("write_file×1"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// plan/46 K-02: 이미 쓸 수 있는 도구를 "없다"고 답하지 않고, 여러 낱말·붙여 쓴 질의도 찾는다.
    #[test]
    fn tool_search_names_visible_tools_and_loosens_only_when_nothing_matches() {
        let def = |name: &str, desc: &str| json!({ "type": "function", "function": { "name": name, "description": desc } });
        let catalog = [
            def("call_sub_agent", "Delegate a task to a specialised sub-agent. Available: dev_architect"),
            def("excel_read", "Read cells from a spreadsheet file"),
            def("pdf_read", "Read text from a PDF file"),
        ];
        let visible: std::collections::HashSet<&str> = ["call_sub_agent"].into();
        for query in ["subagent", "sub agent delegate", "call_sub_agent", "dev_architect", "delegate sub task"] {
            let (hidden, available) = search_tools(&catalog, &visible, query);
            assert!(hidden.is_empty(), "{query}");
            assert_eq!(available, ["call_sub_agent"], "{query}");
        }
        let names = |q: &str| -> Vec<String> { search_tools(&catalog, &visible, q).0.iter().map(|m| m["name"].as_str().unwrap().to_string()).collect() };
        assert_eq!(names("spreadsheet"), ["excel_read"]);
        assert_eq!(names("read pdf"), ["pdf_read"]);
        assert_eq!(names(""), ["excel_read", "pdf_read"]);
        assert!(names("telegram").is_empty());
        let none = tool_search_outcome(Vec::new(), Vec::new()).result.to_string();
        assert!(none.contains("call_sub_agent"), "{none}");
    }

    #[tokio::test]
    async fn qa34_run_subagent_reports_an_explicit_marker_when_every_recovery_stays_empty() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        let dir = std::env::temp_dir().join(format!("connect-subagent-empty-all-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (base_url, reqs) = spawn_scripted_sse_server(vec![
            sse_text_turn("", "stop"),
            sse_text_turn("", "stop"),
            sse_text_turn("", "stop"),
            sse_text_turn("", "stop"),
        ])
        .await;
        let mut settings = Settings::default();
        settings.engine = crate::config::EngineId::OpenaiCompat;
        settings.base_url = base_url;
        settings.model = "mock-gpt".into();
        let err = run_subagent(&settings, &dir, "read note.txt", None).await.expect_err("an empty report is not a success");
        assert!(err.to_string().starts_with(SUBAGENT_EMPTY_REPORT), "{err}");
        assert_eq!(reqs.lock().await.len(), 4, "1 original request + 3 recoveries, never more");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn make_test_args(dir: &std::path::Path, prompt: &str, base_url: &str, extra_cfg: Value) -> crate::args::CliArgs {
        let cfg_path = dir.join("config.json");
        let mut cfg = json!({
            "engine": "openai-compat",
            "baseUrl": base_url,
            "model": "mock-gpt",
            "mode": "auto",
            "permissionMode": "workspaceWrite",
            "maxTokens": 4096
        });
        if let Some(obj) = extra_cfg.as_object() {
            for (k, v) in obj {
                cfg[k] = v.clone();
            }
        }
        std::fs::write(&cfg_path, cfg.to_string()).unwrap();
        let mut args = crate::args::CliArgs::parse(&["run".into(), prompt.into()]).unwrap();
        args.cwd = Some(dir.to_path_buf());
        args.config = Some(cfg_path);
        args.session = Some(dir.join("session.json"));
        args.control_file = Some(dir.join("control.json"));
        args.output_format = "json".to_string();
        args.yes = true;
        args.memory_log_disabled = true;
        args.allow_unlisted_model = true;
        args
    }

    /// M-6 시험용 — 응답 조각을 시간 간격을 두고 보내는 SSE 서버. 요청마다 다음 대본을 쓴다.
    #[derive(Clone)]
    enum PacedStep {
        Send(String),
        Sleep(u64),
        /// 응답 도중 작업 폴더 파일을 바꾼다 — 읽기가 "언제" 실행됐는지를 결과로 드러낸다.
        Write(std::path::PathBuf, String),
        /// `[DONE]` 없이 연결을 끊는다(스트림 중간 실패).
        Close,
    }

    async fn spawn_paced_sse_server(
        scripts: Vec<Vec<PacedStep>>,
    ) -> (String, std::sync::Arc<tokio::sync::Mutex<Vec<Value>>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let recorded = std::sync::Arc::new(tokio::sync::Mutex::new(Vec::<Value>::new()));
        let rec_clone = recorded.clone();
        let queue = std::sync::Arc::new(tokio::sync::Mutex::new(std::collections::VecDeque::from(scripts)));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else { break };
                let rec = rec_clone.clone();
                let q = queue.clone();
                tokio::spawn(async move {
                    let mut raw = Vec::new();
                    let mut buf = [0u8; 4096];
                    let header_end = loop {
                        let Ok(n) = sock.read(&mut buf).await else { return };
                        if n == 0 { return; }
                        raw.extend_from_slice(&buf[..n]);
                        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                            break pos + 4;
                        }
                    };
                    let headers = String::from_utf8_lossy(&raw[..header_end]).to_string();
                    let content_len: usize = headers
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            k.trim().eq_ignore_ascii_case("content-length").then(|| v.trim().parse().ok())?
                        })
                        .unwrap_or(0);
                    while raw.len() < header_end + content_len {
                        let Ok(n) = sock.read(&mut buf).await else { return };
                        if n == 0 { break; }
                        raw.extend_from_slice(&buf[..n]);
                    }
                    let body = &raw[header_end..(header_end + content_len).min(raw.len())];
                    let Ok(req_json) = serde_json::from_slice::<Value>(body) else {
                        let _ = sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}").await;
                        return;
                    };
                    rec.lock().await.push(req_json);
                    let steps = q.lock().await.pop_front().unwrap_or_else(|| {
                        vec![PacedStep::Send(sse_text_turn("fallback", "stop"))]
                    });
                    let _ = sock
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n")
                        .await;
                    for step in steps {
                        match step {
                            PacedStep::Send(s) => {
                                let _ = sock.write_all(s.as_bytes()).await;
                                let _ = sock.flush().await;
                            }
                            PacedStep::Sleep(ms) => tokio::time::sleep(Duration::from_millis(ms)).await,
                            PacedStep::Write(p, c) => std::fs::write(p, c).unwrap(),
                            PacedStep::Close => break,
                        }
                    }
                    let _ = sock.shutdown().await;
                });
            }
        });
        (format!("http://127.0.0.1:{}/v1", addr.port()), recorded)
    }

    /// OpenAI 스트림 조각 — `index` 번째 도구 호출(인자 통째로).
    fn sse_tool_call_chunk(index: usize, id: &str, name: &str, input: Value) -> String {
        let chunk = json!({
            "id": "1",
            "choices": [{
                "index": 0,
                "delta": {
                    "role": "assistant",
                    "tool_calls": [{
                        "index": index,
                        "id": id,
                        "type": "function",
                        "function": { "name": name, "arguments": input.to_string() }
                    }]
                }
            }]
        });
        format!("data: {chunk}\n\n")
    }

    fn sse_tool_calls_end() -> String {
        let chunk = json!({ "id": "1", "choices": [{ "index": 0, "delta": {}, "finish_reason": "tool_calls" }] });
        format!("data: {chunk}\n\ndata: [DONE]\n\n")
    }

    /// 두 번째 요청에 실린 `tool_call_id → 내용` (호출 순서 그대로).
    fn tool_results_in(req: &Value) -> Vec<(String, String)> {
        req["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["role"] == "tool")
            .map(|m| {
                (
                    m["tool_call_id"].as_str().unwrap_or("").to_string(),
                    m["content"].as_str().unwrap_or("").to_string(),
                )
            })
            .collect()
    }

    /// 첫 호출 a.txt 의 인자가 확정된 뒤(둘째 호출 시작) 응답이 끝나기 **전에** 서버가 a.txt 를
    /// 바꾼다 — 조기 실행이면 바뀌기 전 내용, 기존 경로면 바뀐 뒤 내용이 모델로 돌아간다.
    fn m6_two_reads_with_midstream_rewrite(dir: &std::path::Path) -> Vec<PacedStep> {
        vec![
            PacedStep::Send(sse_tool_call_chunk(0, "c1", "read_file", json!({ "path": "a.txt" }))),
            PacedStep::Send(sse_tool_call_chunk(1, "c2", "read_file", json!({ "path": "b.txt" }))),
            PacedStep::Sleep(400),
            PacedStep::Write(dir.join("a.txt"), "AFTER-A".into()),
            PacedStep::Sleep(200),
            PacedStep::Send(sse_tool_calls_end()),
        ]
    }

    /// M-6 (a)(c): 응답 스트림 도중 확정된 읽기 전용 호출은 응답이 끝나기 전에 실행되고,
    /// 모델로 돌아가는 tool 결과는 원래 호출 순서를 지킨다.
    #[tokio::test]
    async fn m6_a_streamed_read_starts_before_the_response_ends_and_keeps_call_order() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("connect-m6-a-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "BEFORE-A").unwrap();
        std::fs::write(dir.join("b.txt"), "CONTENT-B").unwrap();
        let (base_url, reqs) = spawn_paced_sse_server(vec![
            m6_two_reads_with_midstream_rewrite(&dir),
            vec![PacedStep::Send(sse_text_turn("done", "stop"))],
        ])
        .await;
        let args = make_test_args(
            &dir,
            "read both",
            &base_url,
            json!({ "contextTokens": 32768, "compaction": { "llmSummary": false } }),
        );
        run_command(&args).await.unwrap();
        let captured = reqs.lock().await;
        assert_eq!(captured.len(), 2, "one tool turn + one answer turn");
        let results = tool_results_in(&captured[1]);
        assert_eq!(
            results.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
            vec!["c1", "c2"],
            "tool results must follow the model's call order"
        );
        assert!(
            results[0].1.contains("BEFORE-A") && !results[0].1.contains("AFTER-A"),
            "a.txt must have been read while the response was still streaming: {}",
            results[0].1
        );
        assert!(results[1].1.contains("CONTENT-B"), "second read intact: {}", results[1].1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// M-6 (g): `runtime.streamingToolPrefetch: false` 면 예전처럼 응답이 끝난 뒤에 실행한다.
    #[tokio::test]
    async fn m6_g_disabling_streaming_prefetch_keeps_the_old_after_stream_timing() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("connect-m6-g-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "BEFORE-A").unwrap();
        std::fs::write(dir.join("b.txt"), "CONTENT-B").unwrap();
        let (base_url, reqs) = spawn_paced_sse_server(vec![
            m6_two_reads_with_midstream_rewrite(&dir),
            vec![PacedStep::Send(sse_text_turn("done", "stop"))],
        ])
        .await;
        let args = make_test_args(
            &dir,
            "read both",
            &base_url,
            json!({
                "contextTokens": 32768,
                "compaction": { "llmSummary": false },
                "runtime": { "streamingToolPrefetch": false },
            }),
        );
        run_command(&args).await.unwrap();
        let captured = reqs.lock().await;
        let results = tool_results_in(&captured[1]);
        assert_eq!(results.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(), vec!["c1", "c2"]);
        assert!(results[0].1.contains("AFTER-A"), "disabled: read runs after the stream ends: {}", results[0].1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// M-6 (b): 변이 도구가 앞에 있으면 그 뒤의 읽기는 앞당기지 않는다(쓰기 결과를 봐야 한다).
    #[tokio::test]
    async fn m6_b_a_write_before_a_read_keeps_the_read_after_the_stream() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("connect-m6-b-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "BEFORE-A").unwrap();
        std::fs::write(dir.join("b.txt"), "CONTENT-B").unwrap();
        let (base_url, reqs) = spawn_paced_sse_server(vec![
            vec![
                PacedStep::Send(sse_tool_call_chunk(
                    0,
                    "w1",
                    "write_file",
                    json!({ "path": "c.txt", "content": "WRITTEN" }),
                )),
                PacedStep::Send(sse_tool_call_chunk(1, "c1", "read_file", json!({ "path": "a.txt" }))),
                PacedStep::Send(sse_tool_call_chunk(2, "c2", "read_file", json!({ "path": "b.txt" }))),
                PacedStep::Sleep(400),
                PacedStep::Write(dir.join("a.txt"), "AFTER-A".into()),
                PacedStep::Sleep(200),
                PacedStep::Send(sse_tool_calls_end()),
            ],
            vec![PacedStep::Send(sse_text_turn("done", "stop"))],
        ])
        .await;
        let args = make_test_args(
            &dir,
            "write then read",
            &base_url,
            json!({ "contextTokens": 32768, "compaction": { "llmSummary": false } }),
        );
        run_command(&args).await.unwrap();
        let captured = reqs.lock().await;
        let results = tool_results_in(&captured[1]);
        assert_eq!(results.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(), vec!["w1", "c1", "c2"]);
        assert!(results[1].1.contains("AFTER-A"), "a read behind a write must not be prefetched: {}", results[1].1);
        assert_eq!(std::fs::read_to_string(dir.join("c.txt")).unwrap(), "WRITTEN");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// M-6 (d): 스트림이 중간에 끊겨 재시도되면 그 시도에서 앞당긴 결과는 버리고, 히스토리에는
    /// 재시도 응답의 호출에 대한 결과만 한 번씩 남는다.
    #[tokio::test]
    async fn m6_d_a_broken_stream_discards_its_prefetch_and_the_retry_answers_once() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("connect-m6-d-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "BEFORE-A").unwrap();
        std::fs::write(dir.join("b.txt"), "CONTENT-B").unwrap();
        let (base_url, reqs) = spawn_paced_sse_server(vec![
            // 시도 1: a.txt 를 앞당겨 읽은 뒤(BEFORE) 파일을 바꾸고 [DONE] 없이 끊는다.
            vec![
                PacedStep::Send(sse_tool_call_chunk(0, "c1", "read_file", json!({ "path": "a.txt" }))),
                PacedStep::Send(sse_tool_call_chunk(1, "c2", "read_file", json!({ "path": "b.txt" }))),
                PacedStep::Sleep(300),
                PacedStep::Write(dir.join("a.txt"), "AFTER-A".into()),
                PacedStep::Close,
            ],
            // 시도 2: 같은 호출을 온전히 보낸다.
            vec![
                PacedStep::Send(sse_tool_call_chunk(0, "c1", "read_file", json!({ "path": "a.txt" }))),
                PacedStep::Send(sse_tool_call_chunk(1, "c2", "read_file", json!({ "path": "b.txt" }))),
                PacedStep::Send(sse_tool_calls_end()),
            ],
            vec![PacedStep::Send(sse_text_turn("done", "stop"))],
        ])
        .await;
        let args = make_test_args(
            &dir,
            "read both",
            &base_url,
            json!({ "contextTokens": 32768, "compaction": { "llmSummary": false } }),
        );
        run_command(&args).await.unwrap();
        let captured = reqs.lock().await;
        assert_eq!(captured.len(), 3, "broken attempt + retry + answer");
        let results = tool_results_in(&captured[2]);
        assert_eq!(
            results.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
            vec!["c1", "c2"],
            "each call answered exactly once, in order"
        );
        assert!(
            results[0].1.contains("AFTER-A"),
            "the broken attempt's early read must be discarded: {}",
            results[0].1
        );
        let asst_with_calls = captured[2]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["role"] == "assistant" && m.get("tool_calls").is_some())
            .count();
        assert_eq!(asst_with_calls, 1, "no leftover assistant tool_calls from the broken attempt");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn m6_prefetch_fixture(
        dir: &std::path::Path,
    ) -> (tools::ToolExecutor, crate::hooks::HookExecutor, crate::config::Settings, crate::args::CliArgs) {
        let settings = crate::config::Settings::default();
        let executor = tools::ToolExecutor::new("m6-test").with_settings(settings.clone());
        let hooks = crate::hooks::HookExecutor::load_with_settings(dir, &settings);
        let mut args = crate::args::CliArgs::parse(&["run".into(), "x".into()]).unwrap();
        args.yes = true;
        args.output_format = "json".into();
        (executor, hooks, settings, args)
    }

    fn m6_call(id: &str, name: &str, input: Value) -> crate::provider::ToolCall {
        crate::provider::ToolCall { id: id.into(), name: name.into(), input }
    }

    /// M-6 (b)(d): 조기 실행 판정 — 앞에서부터 끊김 없이만 시작하고, 최종 호출과 다르면 버린다.
    #[tokio::test]
    async fn m6_stream_prefetch_starts_only_an_unbroken_prefix_and_discards_mismatches() {
        let dir = std::env::temp_dir().join(format!("connect-m6-unit-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "AAA").unwrap();
        std::fs::write(dir.join("b.txt"), "BBB").unwrap();
        let (executor, hooks, settings, args) = m6_prefetch_fixture(&dir);
        let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        let counts = std::collections::HashMap::new();
        let mut pf = StreamPrefetch::new(&executor, &hooks, &settings, &args, &dir, &cancel_rx, &counts, 4);
        let a = m6_call("c1", "read_file", json!({ "path": "a.txt" }));
        let w = m6_call("w1", "write_file", json!({ "path": "x.txt", "content": "x" }));
        let b = m6_call("c2", "read_file", json!({ "path": "b.txt" }));
        pf.offer(0, a.clone());
        pf.offer(1, w.clone());
        pf.offer(2, b.clone());
        let pending = pf.finish();
        let mut started: Vec<usize> = pending.started.keys().copied().collect();
        started.sort();
        assert_eq!(started, vec![0], "only the read before the write may start early");
        let control = dir.join("control.json");
        let (results, aborted) = pending.collect(&[a.clone(), w, b], &control, &cancel_tx, &cancel_rx).await;
        assert!(!aborted);
        assert!(results[&0].ok && results[&0].result.to_string().contains("AAA"), "{:?}", results[&0].result);

        // 최종 호출의 입력이 달라졌으면 조기 실행 결과는 쓰지 않는다.
        let mut pf = StreamPrefetch::new(&executor, &hooks, &settings, &args, &dir, &cancel_rx, &counts, 4);
        pf.offer(0, a);
        let changed = m6_call("c1", "read_file", json!({ "path": "b.txt" }));
        let (results, _) = pf.finish().collect(&[changed], &control, &cancel_tx, &cancel_rx).await;
        assert!(results.is_empty(), "a mismatched final call must not reuse the early result");

        // 순서가 건너뛰면(앞 호출의 신호가 없으면) 아무것도 앞당기지 않는다.
        let mut pf = StreamPrefetch::new(&executor, &hooks, &settings, &args, &dir, &cancel_rx, &counts, 4);
        pf.offer(1, m6_call("c2", "read_file", json!({ "path": "b.txt" })));
        assert!(pf.finish().is_empty());

        // bash · 외부 네트워크 도구는 스트림 도중 실행하지 않는다.
        let mut pf = StreamPrefetch::new(&executor, &hooks, &settings, &args, &dir, &cancel_rx, &counts, 4);
        pf.offer(0, m6_call("s1", "bash", json!({ "command": "git status" })));
        assert!(pf.finish().is_empty(), "bash stays on the after-stream path");
        let mut pf = StreamPrefetch::new(&executor, &hooks, &settings, &args, &dir, &cancel_rx, &counts, 4);
        pf.offer(0, m6_call("f1", "web_fetch", json!({ "url": "https://example.invalid/" })));
        assert!(pf.finish().is_empty(), "network tools stay on the after-stream path");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// M-6 (e): 사용자 중단 — 중단 뒤에는 새로 시작하지 않고, 거두는 중이면 즉시 중단으로 끝난다.
    #[tokio::test]
    async fn m6_e_abort_stops_new_prefetch_and_collect_returns_promptly() {
        let dir = std::env::temp_dir().join(format!("connect-m6-e-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "AAA").unwrap();
        let (executor, hooks, settings, args) = m6_prefetch_fixture(&dir);
        let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        let counts = std::collections::HashMap::new();
        let a = m6_call("c1", "read_file", json!({ "path": "a.txt" }));
        let mut pf = StreamPrefetch::new(&executor, &hooks, &settings, &args, &dir, &cancel_rx, &counts, 4);
        pf.offer(0, a.clone());
        let _ = cancel_tx.send(true);
        pf.offer(1, m6_call("c2", "read_file", json!({ "path": "a.txt" })));
        let pending = pf.finish();
        assert!(!pending.started.contains_key(&1), "nothing new starts after an abort");
        let control = dir.join("control.json");
        let started = std::time::Instant::now();
        let (results, aborted) =
            pending.collect(&[a, m6_call("c2", "read_file", json!({ "path": "a.txt" }))], &control, &cancel_tx, &cancel_rx).await;
        assert!(aborted, "collect must report the abort");
        assert!(results.is_empty());
        assert!(started.elapsed() < Duration::from_secs(1), "abort must not wait for the tools");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// P0-2(plan/20): 폴더 컨텍스트가 도구 결과 사이에 끼면 tool_call 짝이 깨져 서버가 400 을 낸다.
    #[tokio::test]
    async fn context_notes_follow_every_tool_result_of_the_turn() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        let dir = std::env::temp_dir().join(format!("connect-ctx-order-{}", uuid::Uuid::new_v4()));
        for sub in ["one", "two"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
            std::fs::write(dir.join(sub).join("AGENTS.md"), format!("RULE-{sub}")).unwrap();
            std::fs::write(dir.join(sub).join("a.txt"), "x").unwrap();
        }
        let call = |index: usize, id: &str, path: &str| {
            json!({ "index": index, "id": id, "type": "function",
                    "function": { "name": "read_file", "arguments": json!({ "path": path }).to_string() } })
        };
        let turn = format!(
            "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
            json!({ "id": "1", "choices": [{ "index": 0, "delta": { "role": "assistant", "tool_calls": [call(0, "r1", "one/a.txt"), call(1, "r2", "two/a.txt")] } }] }),
            json!({ "id": "1", "choices": [{ "index": 0, "delta": {}, "finish_reason": "tool_calls" }] }),
        );
        let (base_url, reqs) = spawn_scripted_sse_server(vec![turn, sse_text_turn("done", "stop")]).await;
        run_command(&make_test_args(&dir, "read both", &base_url, json!({}))).await.unwrap();

        let captured = reqs.lock().await;
        let msgs = captured[1]["messages"].as_array().unwrap();
        let first = msgs.iter().position(|m| m["role"] == "tool").unwrap();
        assert_eq!(msgs[first + 1]["role"], "tool", "{msgs:?}");
        let notes: Vec<&str> = msgs[first + 2..].iter().filter_map(|m| m["content"].as_str()).filter(|c| c.starts_with("[Context:")).collect();
        assert_eq!(notes.len(), 1, "{msgs:?}");
        assert!(notes[0].contains("RULE-one") && notes[0].contains("RULE-two"), "{msgs:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_sub_agent_cannot_reach_outside_tools_through_aliases() {
        for name in ["skill_mcp_start", "skillMcpStart", "skillMcpCall"] {
            assert!(sub_agent_needs_approval("write", name), "{name}");
        }
        assert!(sub_agent_needs_approval("network", "web_fetch") && sub_agent_needs_approval("execute", "bash"));
        assert!(!sub_agent_needs_approval("read", "readFile") && !sub_agent_needs_approval("write", "write_file"));
    }

    #[tokio::test]
    async fn auto_continue_recovers_truncated_and_empty_responses() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        let dir = std::env::temp_dir().join(format!("connect-ac-trunc-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();

        let (base_url, reqs) = spawn_scripted_sse_server(vec![
            sse_text_turn("Part one ", "length"),
            sse_text_turn("", "stop"),
            sse_text_turn("Part two completed.", "stop"),
        ])
        .await;
        let args = make_test_args(&dir, "Write full answer", &base_url, json!({}));
        run_command(&args).await.unwrap();

        let captured = reqs.lock().await;
        assert_eq!(captured.len(), 3, "should auto-continue on both truncated and empty turns");
        // Verify strict role alternation on the 3rd request (no consecutive user messages).
        let msgs = captured[2]["messages"].as_array().unwrap();
        for pair in msgs.windows(2) {
            assert!(
                !(pair[0]["role"] == "user" && pair[1]["role"] == "user"),
                "consecutive user roles in recovery history: {msgs:?}"
            );
        }
        assert!(!RUN_FAILED.load(std::sync::atomic::Ordering::SeqCst));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// plan/45 F-02: 과부하로 바꾼 대체 모델은 그 지시에만 쓴다 — 다음 지시는 원래 모델이다.
    #[tokio::test]
    async fn the_fallback_model_is_used_for_that_prompt_only() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        let dir = std::env::temp_dir().join(format!("connect-fallback-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let busy = || vec![PacedStep::Send("data: {\"error\":{\"message\":\"Overloaded\"}}\n\n".into())];
        let queued = r#"{"prompts":[{"text":"Second","mode":"queue"}]}"#;
        let (base_url, reqs) = spawn_paced_sse_server(vec![
            busy(),
            busy(),
            busy(),
            vec![PacedStep::Write(dir.join("control.json"), queued.into()), PacedStep::Send(sse_text_turn("first done.", "stop"))],
            vec![PacedStep::Send(sse_text_turn("second done.", "stop"))],
        ])
        .await;
        let args = make_test_args(&dir, "First", &base_url, json!({ "runtime": { "fallbackModel": "backup-model" } }));
        run_command(&args).await.unwrap();

        let models: Vec<String> = reqs.lock().await.iter().map(|r| r["model"].as_str().unwrap_or("").to_string()).collect();
        assert_eq!(models, ["mock-gpt", "mock-gpt", "mock-gpt", "backup-model", "mock-gpt"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 상주 엔진에서 첫 지시가 끝나길 기다려 "Second" 를 넣고 종료한다. 첫 지시가 보낸 요청 수를 돌려준다.
    async fn run_two_daemon_prompts(
        args: &crate::args::CliArgs,
        ctl_path: &std::path::Path,
        reqs: &std::sync::Arc<tokio::sync::Mutex<Vec<Value>>>,
        at_least: usize,
    ) -> usize {
        let (ctl, seen) = (ctl_path.to_path_buf(), reqs.clone());
        let driver = tokio::spawn(async move {
            // 요청이 3초 동안 늘지 않으면 앞 지시가 끝난 것이다(재시도 간격보다 길다).
            let quiet = |seen: std::sync::Arc<tokio::sync::Mutex<Vec<Value>>>, at_least: usize| async move {
                let (mut last, mut still) = (0usize, 0u32);
                while still < 30 {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    let now = seen.lock().await.len();
                    still = if now >= at_least && now == last { still + 1 } else { 0 };
                    last = now;
                }
                last
            };
            let first = quiet(seen.clone(), at_least).await;
            std::fs::write(&ctl, r#"{"prompts":["Second"]}"#).unwrap();
            quiet(seen.clone(), first + 1).await;
            std::fs::write(&ctl, r#"{"shutdown":true}"#).unwrap();
            first
        });
        tokio::time::timeout(Duration::from_secs(90), run_command(args)).await.expect("daemon ends").unwrap();
        driver.await.unwrap()
    }

    /// plan/45 F-07: 스트림이 끊겨 끝난 지시의 "스트리밍 없이" 재시도 방식은 다음 지시에 남지 않는다.
    #[tokio::test]
    async fn a_failed_run_does_not_leave_the_next_prompt_without_streaming() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        let dir = std::env::temp_dir().join(format!("connect-plain-reset-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let cut = || vec![PacedStep::Send("data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"cut\"}}]}\n\n".into())];
        let (base_url, reqs) = spawn_paced_sse_server((0..12).map(|_| cut()).collect()).await;
        let ctl_path = dir.join("ctl.json");
        let mut args = make_test_args(&dir, "First", &base_url, json!({}));
        args.daemon = true;
        args.control_file = Some(ctl_path.clone());
        let first = run_two_daemon_prompts(&args, &ctl_path, &reqs, 2).await;

        let streams: Vec<bool> = reqs.lock().await.iter().map(|r| r["stream"].as_bool().unwrap_or(false)).collect();
        assert!(streams[..first].contains(&false), "첫 지시는 스트리밍 없이 다시 시도했어야 한다: {streams:?}");
        assert!(streams[first], "{streams:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// plan/45 F-02: 대체 모델까지 실패해 지시가 중간에 끝나도, 상주 엔진의 다음 지시는 원래 모델이다.
    #[tokio::test]
    async fn a_failed_run_on_the_fallback_model_does_not_keep_it() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        let dir = std::env::temp_dir().join(format!("connect-fallback-fail-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let error = |message: &str| vec![PacedStep::Send(format!("data: {{\"error\":{{\"message\":\"{message}\"}}}}\n\n"))];
        let (base_url, reqs) = spawn_paced_sse_server(vec![
            error("Overloaded"),
            error("Overloaded"),
            error("Overloaded"),
            error("provider 401: invalid api key"),
        ])
        .await;
        let ctl_path = dir.join("ctl.json");
        let mut args = make_test_args(&dir, "First", &base_url, json!({ "runtime": { "fallbackModel": "backup-model" } }));
        args.daemon = true;
        args.control_file = Some(ctl_path.clone());
        let first = run_two_daemon_prompts(&args, &ctl_path, &reqs, 4).await;

        let models: Vec<String> = reqs.lock().await.iter().map(|r| r["model"].as_str().unwrap_or("").to_string()).collect();
        assert_eq!(models[first - 1], "backup-model", "{models:?}");
        assert_eq!(models[first], "mock-gpt", "{models:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// plan/45 F-03: 출력 토큰 예산은 턴의 출력을 한 번만 센다.
    #[tokio::test]
    async fn the_output_token_budget_counts_each_turn_once() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        let dir = std::env::temp_dir().join(format!("connect-budget-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let turn = |text: &str| {
            let usage = json!({ "id": "1", "choices": [], "usage": { "prompt_tokens": 100, "completion_tokens": 5000 } });
            sse_text_turn(text, "stop").replace("data: [DONE]", &format!("data: {usage}\n\ndata: [DONE]"))
        };
        let (base_url, reqs) = spawn_scripted_sse_server(vec![turn("part one."), turn("part two."), turn("part three.")]).await;
        let args = make_test_args(&dir, "+10k Review everything", &base_url, json!({}));
        run_command(&args).await.unwrap();

        let captured = reqs.lock().await;
        assert_eq!(captured.len(), 2, "5,000 토큰 뒤에는 이어 가고 10,000 토큰에서 멈춘다");
        let note = captured[1]["messages"].as_array().unwrap().last().unwrap()["content"].as_str().unwrap().to_string();
        assert!(note.starts_with("[Token Budget] 5000 of 10000"), "{note}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn auto_continue_triggers_on_pending_todos_and_unfinished_promise() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        let dir = std::env::temp_dir().join(format!("connect-ac-todo-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();

        let (base_url, reqs) = spawn_scripted_sse_server(vec![
            // Turn 1: create pending todo
            sse_tool_turn("tc1", "todo_write", json!({ "items": [{ "id": "1", "title": "write marker", "status": "in_progress" }] })),
            // Turn 2: model emits intermediate status text instead of continuing -> TodoContinuation triggers
            sse_text_turn("계획을 등록했습니다.", "stop"),
            // Turn 3: model marks todo completed
            sse_tool_turn("tc2", "todo_write", json!({ "items": [{ "id": "1", "title": "write marker", "status": "completed" }] })),
            // Turn 4: model emits unfinished promise after tool call -> Auto Continue triggers
            sse_text_turn("이제 최종 파일을 작성하겠습니다.", "stop"),
            // Turn 5: model actually writes file
            sse_tool_turn("tc3", "write_file", json!({ "path": "done.txt", "content": "ok" })),
            // Turn 6: final answer
            sse_text_turn("작업을 완료했습니다.", "stop"),
        ])
        .await;
        let args = make_test_args(&dir, "Complete all steps", &base_url, json!({}));
        run_command(&args).await.unwrap();

        let captured = reqs.lock().await;
        assert_eq!(captured.len(), 6, "should complete all 6 turns including todo & promise auto-continues");
        assert_eq!(std::fs::read_to_string(dir.join("done.txt")).unwrap(), "ok");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn max_tokens_restored_after_tight_turn_and_tool_loop_recovers() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        let dir = std::env::temp_dir().join(format!("connect-ac-cap-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("note.txt"), "hello world").unwrap();

        let big_prompt = format!("Goal: verify cleanup. {}", "x ".repeat(4_500));
        let (base_url, reqs) = spawn_scripted_sse_server(vec![
            // Turn 1..3: identical read_file calls hitting TOOL_LOOP_LIMIT=3 -> tool-loop recovery nudge
            sse_tool_turn("l1", "read_file", json!({ "path": "note.txt" })),
            sse_tool_turn("l2", "read_file", json!({ "path": "note.txt" })),
            sse_tool_turn("l3", "read_file", json!({ "path": "note.txt" })),
            // Turn 4: after nudge, finishes cleanly
            sse_text_turn("완료했습니다.", "stop"),
        ])
        .await;
        // window 12_000, safety_reserve 1_200 -> capacity 10_800. big_prompt ~ 2_255 tok -> pre.max_output capped
        // Only test max_tokens restoration across compaction or tight window by shrinking window to 8_000
        let args = make_test_args(
            &dir,
            &big_prompt,
            &base_url,
            // 이 시험은 도구 루프 복구가 대상 — 압축용 LLM 요약 요청이 스크립트 턴을 먹지 않게 끈다.
            json!({
                "contextWindow": { "maxTokens": 8000, "compactAtTokens": 1500 },
                "compaction": { "llmSummary": false },
                "maxTokens": 4096
            }),
        );
        run_command(&args).await.unwrap();

        let captured = reqs.lock().await;
        assert_eq!(captured.len(), 4, "tool-loop recovery should allow model to finish instead of hard stopping");
        // Check last request has paired tool result for l3 and valid role sequence
        let last_msgs = captured[3]["messages"].as_array().unwrap();
        assert!(
            last_msgs.iter().any(|m| m["role"] == "tool" && m["tool_call_id"] == "l3"),
            "tool-loop recovery must pair tool_call_id l3"
        );
        let recovered = last_msgs.iter().find(|m| m["tool_call_id"] == "l3").unwrap()["content"].as_str().unwrap();
        assert!(recovered.contains("`read_file`") && recovered.contains("hello world"), "반복된 호출과 그 결과를 알려야 한다: {recovered}");
        for pair in last_msgs.windows(2) {
            assert!(
                !(pair[0]["role"] == "user" && pair[1]["role"] == "user"),
                "consecutive user roles after tool-loop recovery: {last_msgs:?}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 진행이 있으면 안내 횟수가 다시 차서, 띄엄띄엄 생긴 반복 세 번으로 긴 실행이 멈추지 않는다.
    /// 짧은 "바뀌지 않음" 답은 한 번만 나가고, 그 뒤 같은 읽기에는 내용이 온다.
    #[tokio::test]
    async fn separate_loops_in_a_long_run_do_not_stop_it() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        let dir = std::env::temp_dir().join(format!("connect-loop-refill-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("note.txt"), "hello world").unwrap();
        let mut turns = Vec::new();
        for lap in 0..4 {
            for i in 0..3 {
                turns.push(sse_tool_turn(&format!("l{lap}-{i}"), "read_file", json!({ "path": "note.txt" })));
            }
            for i in 0..10 {
                std::fs::write(dir.join(format!("f{lap}-{i}.txt")), "other").unwrap();
                turns.push(sse_tool_turn(&format!("f{lap}-{i}"), "read_file", json!({ "path": format!("f{lap}-{i}.txt") })));
            }
        }
        let expected = turns.len() + 1;
        turns.push(sse_text_turn("완료했습니다.", "stop"));
        let (base_url, reqs) = spawn_scripted_sse_server(turns).await;
        run_command(&make_test_args(&dir, "read the notes", &base_url, json!({}))).await.unwrap();

        let captured = reqs.lock().await;
        assert_eq!(captured.len(), expected, "네 번째 반복까지 멈추지 않아야 한다");
        let sent = captured.last().unwrap()["messages"].to_string();
        assert_eq!(sent.matches("[Tool Loop Recovery] attempt 1/2").count(), 4);
        assert!(!sent.contains("attempt 2/2"));
        assert_eq!(sent.matches("file_unchanged").count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn anthropic_truncated_max_tokens_auto_continues_and_restores_cap() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        let dir = std::env::temp_dir().join(format!("connect-ac-ant-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        // Seed a learned small context window (4000) so large prompt caps turn 1 max_tokens,
        // and verify max_tokens restores when room opens or across turns, AND stop_reason=max_tokens triggers recovery.
        let ant_trunc = concat!(
            "data: {\"type\":\"message_start\",\"message\":{\"model\":\"claude-mock\",\"usage\":{\"input_tokens\":50}}}\n\n",
            "data: {\"type\":\"content_block_delta\",\"delta\":{\"text\":\"First half \"}}\n\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"max_tokens\"},\"usage\":{\"output_tokens\":20}}\n\n",
            "data: {\"type\":\"message_stop\"}\n\n"
        ).to_string();
        let ant_done = concat!(
            "data: {\"type\":\"message_start\",\"message\":{\"model\":\"claude-mock\",\"usage\":{\"input_tokens\":60}}}\n\n",
            "data: {\"type\":\"content_block_delta\",\"delta\":{\"text\":\"Second half.\"}}\n\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":10}}\n\n",
            "data: {\"type\":\"message_stop\"}\n\n"
        ).to_string();
        let (base_url, reqs) = spawn_scripted_sse_server(vec![ant_trunc, ant_done]).await;
        let args = make_test_args(
            &dir,
            "Explain everything completely",
            &base_url,
            json!({
                "engine": "anthropic",
                "model": "claude-mock",
                "maxTokens": 4096
            }),
        );
        run_command(&args).await.unwrap();

        let captured = reqs.lock().await;
        assert_eq!(captured.len(), 2, "Anthropic stop_reason=max_tokens must trigger incomplete response recovery");
        assert_eq!(captured[0]["max_tokens"].as_u64(), Some(4096));
        assert_eq!(captured[1]["max_tokens"].as_u64(), Some(4096));
        assert!(!RUN_FAILED.load(std::sync::atomic::Ordering::SeqCst));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn dl10_a_context_blocked_turn_does_not_leave_the_oversized_prompt_stuck_in_the_session() {
        // DL-10(코드감사 2026-12-01): preflight 가 압축 전에 이번 턴의 user 메시지를 먼저
        // session.json 에 커밋해 둔다 — 그 턴이 "창 초과"로 막히면 그 메시지가 응답 없이
        // 영원히 남아, 다음 턴도 같은 거대 메시지 때문에 계속 막혔다. 막힌 뒤 새(짧은)
        // 프롬프트가 정상적으로 LLM 에 도달하는지로 확인한다.
        let _guard = AGENT_RUN_MUTEX.lock().await;
        RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("connect-ac-ctxblock-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let huge_prompt = "X".repeat(200_000);
        let (base_url, reqs) = spawn_scripted_sse_server(vec![]).await;
        let args1 = make_test_args(
            &dir,
            &huge_prompt,
            &base_url,
            json!({ "contextTokens": 2048 }),
        );
        run_command(&args1).await.unwrap();
        assert_eq!(reqs.lock().await.len(), 0, "an oversized prompt must block before ever reaching the LLM");
        assert!(RUN_FAILED.load(std::sync::atomic::Ordering::SeqCst), "a context-blocked turn must be reported as failed");

        let session_file = dir.join("session.json");
        let raw = std::fs::read_to_string(&session_file).unwrap_or_default();
        assert!(!raw.contains("XXXXXXXXXX"), "the oversized blocked prompt must not remain stuck in the session: {}", raw.chars().take(400).collect::<String>().replace("XXXXXXXX", "X…"));

        RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
        let ok_sse = "data: {\"id\":\"1\",\"model\":\"mock-gpt\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi there\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n".to_string();
        // 되돌아올 때는 평범한(충분히 큰) 창을 쓴다 — 이 시험이 확인하려는 것은 끼어
        // 있던 거대 메시지가 세션에서 사라졌는가이고, 위 raw.contains 확인이 그걸 직접
        // 본다. 여기서는 그 메시지가 없으면 정상적인 설정에서 실행이 실제로 이어지는지를
        // 한 번 더 확인한다.
        let (base_url2, reqs2) = spawn_scripted_sse_server(vec![ok_sse]).await;
        let mut args2 = make_test_args(&dir, "hello again", &base_url2, json!({ "contextTokens": 128_000 }));
        args2.session = Some(session_file.clone());
        run_command(&args2).await.unwrap();
        assert_eq!(reqs2.lock().await.len(), 1, "a short follow-up prompt must reach the LLM instead of being blocked again by the stuck message");
        assert!(!RUN_FAILED.load(std::sync::atomic::Ordering::SeqCst));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn small_8k_server_window_slims_tools_and_succeeds() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        let dir = std::env::temp_dir().join(format!("connect-ac-8k-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        // Large AGENTS.md (> 8K chars) + 8K server context window (/v1/models or explicit 8192).
        std::fs::write(dir.join("AGENTS.md"), "R".repeat(12_000)).unwrap();
        let ok_sse = "data: {\"id\":\"1\",\"model\":\"mock-8k\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"OK_8K\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n".to_string();
        let (base_url, reqs) = spawn_scripted_sse_server(vec![ok_sse]).await;
        let args = make_test_args(
            &dir,
            "hello",
            &base_url,
            json!({
                "engine": "openai-compat",
                "model": "mock-8k",
                "contextTokens": 8192
            }),
        );
        run_command(&args).await.unwrap();
        let captured = reqs.lock().await;
        assert_eq!(captured.len(), 1, "8K model turn 1 must reach LLM instead of preflight block");
        let sent_tools = captured[0]["tools"].as_array().unwrap().len();
        // 10 CORE_TOOLS + `tool_search`(사용자 지시, 2026-12-03 — 줄어든 도구를 모델이 직접
        // 찾아 쓸 수 있게 하는 메타 도구).
        assert!(sent_tools <= 11, "expected compact tools for 8K window, got {sent_tools}");
        assert!(!RUN_FAILED.load(std::sync::atomic::Ordering::SeqCst));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 사용자 지시(2026-12-03): 창이 작아 도구를 줄였다는 안내를 매번 띄우는 대신, 모델이
    /// `tool_search` 로 찾으면 그 도구가 다음 턴부터 바로 보이는지 확인한다.
    #[tokio::test]
    async fn tool_search_unlocks_a_hidden_tool_for_the_next_turn_under_a_small_window() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        let dir = std::env::temp_dir().join(format!("connect-ac-toolsearch-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (base_url, reqs) = spawn_scripted_sse_server(vec![
            sse_tool_turn("s1", "tool_search", json!({ "query": "skill" })),
            sse_text_turn("done", "stop"),
        ])
        .await;
        let args = make_test_args(
            &dir,
            "hello",
            &base_url,
            json!({
                "engine": "openai-compat",
                "model": "mock-8k",
                "contextTokens": 8192
            }),
        );
        run_command(&args).await.unwrap();

        let captured = reqs.lock().await;
        assert_eq!(captured.len(), 2);
        let turn1_tools: Vec<&str> = captured[0]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|d| d["function"]["name"].as_str().unwrap())
            .collect();
        assert!(turn1_tools.contains(&"tool_search"), "tool_search itself must be visible under a small window: {turn1_tools:?}");
        assert!(!turn1_tools.contains(&"skill_lookup"), "skill_lookup must be hidden before it is searched: {turn1_tools:?}");

        let turn2_tools: Vec<&str> = captured[1]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|d| d["function"]["name"].as_str().unwrap())
            .collect();
        assert!(turn2_tools.contains(&"skill_lookup"), "tool_search('skill') must unlock skill_lookup for the next turn: {turn2_tools:?}");
        // 코어 도구 노출은 계속 유지된다 — 찾은 도구는 "더하는" 것이지 코어를 대체하지 않는다.
        assert!(turn2_tools.contains(&"read_file"));
        assert!(!RUN_FAILED.load(std::sync::atomic::Ordering::SeqCst));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn build_compactor_reads_warn_threshold_ratio_and_summary_max_tokens() {
        let mut s = Settings::default();
        s.raw["contextWindow"]["maxTokens"] = json!(100_000);
        s.raw["contextWindow"]["warnThresholdRatio"] = json!(0.50);
        s.raw["contextWindow"]["compaction"]["summaryMaxTokens"] = json!(4_000);
        let c = build_compactor(&s, 20_000, Some(400_000));
        assert_eq!(c.config.budget_tokens, 50_000);
        assert_eq!(c.summary_max_tokens, 4_000);
        let unset = build_compactor(&Settings::default(), 20_000, Some(400_000));
        assert_eq!(unset.config.budget_tokens, 312_000, "설정이 없으면 서버 창으로 예산을 잡는다");
    }

    #[tokio::test]
    async fn slash_storage_writes_paired_user_assistant_and_rename_honors_custom_session() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("connect-ac-slash-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let custom_sess = dir.join("custom-session.json");
        let ok_sse = "data: {\"id\":\"1\",\"model\":\"mock-gpt\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"AFTER_SLASH\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n".to_string();
        let (base_url, reqs) = spawn_scripted_sse_server(vec![ok_sse]).await;

        let mut args1 = make_test_args(&dir, "/storage status", &base_url, json!({}));
        args1.session = Some(custom_sess.clone());
        run_command(&args1).await.unwrap();
        assert_eq!(reqs.lock().await.len(), 0);

        let mut args2 = make_test_args(&dir, "/rename Custom Title", &base_url, json!({}));
        args2.session = Some(custom_sess.clone());
        run_command(&args2).await.unwrap();

        let mut args3 = make_test_args(&dir, "follow up", &base_url, json!({}));
        args3.session = Some(custom_sess.clone());
        run_command(&args3).await.unwrap();

        let captured = reqs.lock().await;
        assert_eq!(captured.len(), 1);
        let msgs = captured[0]["messages"].as_array().unwrap();
        // Skip optional leading system messages and verify strict user -> assistant alternation.
        let non_sys: Vec<&str> = msgs
            .iter()
            .filter_map(|m| m["role"].as_str())
            .filter(|r| *r != "system")
            .collect();
        for pair in non_sys.windows(2) {
            assert_ne!(pair[0], pair[1], "adjacent duplicate roles in history: {non_sys:?}");
        }
        assert_eq!(non_sys.first().copied(), Some("user"), "must start with user role: {non_sys:?}");
        let raw_sess = std::fs::read_to_string(&custom_sess).unwrap();
        assert!(raw_sess.contains("Custom Title"), "custom session must be renamed: {raw_sess}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn goal_workflow_persists_goal_store_and_finishes_on_goal_complete() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("connect-ac-goal-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let ok_sse = "data: {\"id\":\"1\",\"model\":\"mock-gpt\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Finished task. GOAL_COMPLETE\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n".to_string();
        let (base_url, reqs) = spawn_scripted_sse_server(vec![ok_sse]).await;
        let args = make_test_args(&dir, "/goal finish sample", &base_url, json!({}));
        run_command(&args).await.unwrap();
        assert_eq!(reqs.lock().await.len(), 1);
        let gs = crate::goal::GoalStore::load(&dir);
        let last = gs.last().expect("GoalStore must persist goal");
        assert_eq!(last.title, "finish sample");
        assert_eq!(last.status, "done");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// E-4(QA 3차 2026-12-03): `/goal` 실행 경로가 화면 · 원본 상한(999)을 무시하고 50 으로 줄였다.
    /// 세 설정 모두 같은 상한 999 를 쓰고, 기본값 · 하한은 그대로다.
    #[test]
    fn e4_goal_settings_share_the_999_upper_bound() {
        let mut s = Settings::default();
        assert_eq!(goal_max_iterations(&s), 5);
        assert_eq!(goal_max_auto_continues(&s), 5);
        assert_eq!(goal_max_consecutive_failures(&s), 3);

        s.raw["goal"]["maxIterations"] = json!(999);
        s.raw["goal"]["maxAutoContinues"] = json!(999);
        s.raw["goal"]["maxConsecutiveFailures"] = json!(100);
        assert_eq!(goal_max_iterations(&s), 999, "999 from the settings screen must not shrink to 50");
        assert_eq!(goal_max_auto_continues(&s), 999);
        assert_eq!(goal_max_consecutive_failures(&s), 100);

        s.raw["goal"]["maxIterations"] = json!(5000);
        s.raw["goal"]["maxAutoContinues"] = json!(5000);
        s.raw["goal"]["maxConsecutiveFailures"] = json!(5000);
        assert_eq!(goal_max_iterations(&s), GOAL_SETTING_MAX as u32);
        assert_eq!(goal_max_auto_continues(&s), GOAL_SETTING_MAX as u32);
        assert_eq!(goal_max_consecutive_failures(&s), GOAL_SETTING_MAX as u32);

        s.raw["goal"]["maxIterations"] = json!(0);
        s.raw["goal"]["maxAutoContinues"] = json!(0);
        s.raw["goal"]["maxConsecutiveFailures"] = json!(0);
        assert_eq!(goal_max_iterations(&s), 1);
        assert_eq!(goal_max_auto_continues(&s), 0);
        assert_eq!(goal_max_consecutive_failures(&s), 1);
    }

    #[tokio::test]
    async fn qa14_goal_max_iterations_finalizes_goal_store_without_running_stuck() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("connect-ac-goalmax-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let s1 = "data: {\"id\":\"1\",\"model\":\"mock-gpt\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Step one progress\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n".to_string();
        let s2 = "data: {\"id\":\"2\",\"model\":\"mock-gpt\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Step two progress\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n".to_string();
        let (base_url, reqs) = spawn_scripted_sse_server(vec![s1, s2]).await;
        let args = make_test_args(&dir, "/goal incomplete target", &base_url, json!({ "goal": { "maxIterations": 2 } }));
        run_command(&args).await.unwrap();
        assert_eq!(reqs.lock().await.len(), 2);
        let gs = crate::goal::GoalStore::load(&dir);
        let last = gs.last().expect("GoalStore must persist goal");
        assert_eq!(last.status, "max-iterations", "must not report done or remain running: {last:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// LOOP-1: 감시가 없는 틈에 도착한 중지 뒤에는 엔진이 다음 `/goal` 반복을 넣지 않는다.
    #[tokio::test]
    async fn a_stop_between_goal_iterations_does_not_start_the_next_one() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("connect-ac-goalstop-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (base_url, reqs) = spawn_scripted_sse_server(vec![sse_text_turn("progress", "stop"), sse_text_turn("more", "stop")]).await;
        // 완료 검증 명령이 중지 지시를 쓰고 곧바로 끝난다 — 반복 사이에 도착한 중지와 같다.
        let stop = r#"{"prompts":[{"mode":"abort-redirect"}]}"#;
        let command = if cfg!(windows) {
            format!("Set-Content -LiteralPath control.json -Value '{stop}'")
        } else {
            format!("printf '%s' '{stop}' > control.json")
        };
        let args = make_test_args(&dir, "/goal endless", &base_url, json!({ "verification": { "commands": [command] } }));
        run_command(&args).await.unwrap();
        assert_eq!(reqs.lock().await.len(), 1, "중지 뒤에는 반복하지 않는다");
        assert_eq!(crate::goal::GoalStore::load(&dir).last().expect("goal persisted").status, "aborted");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// CTX-02: 가벼운 모델의 창 넘침은 그 모델의 창으로만 배우고, 주 모델로 다시 보낸다.
    #[tokio::test]
    async fn a_light_model_overflow_is_not_learned_as_the_main_window() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("connect-ac-lightwindow-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let overflow = r#"HTTP_400:{"error":{"message":"This model's maximum context length is 4096 tokens. However, you requested 9000 tokens."}}"#;
        let (base_url, reqs) = spawn_scripted_sse_server(vec![overflow.to_string(), sse_text_turn("done", "stop")]).await;
        let router = json!({ "smartRouter": { "enabled": true, "lightModel": "light-m", "heavyModel": "mock-gpt" } });
        let args = make_test_args(&dir, "hi", &base_url, router);
        run_command(&args).await.unwrap();
        let models: Vec<Value> = reqs.lock().await.iter().map(|r| r["model"].clone()).collect();
        assert_eq!(models, vec![json!("light-m"), json!("mock-gpt")]);
        let settings = Settings::load(&args.config).unwrap();
        let registry = crate::p11_runtime::ContextWindowRegistry::load(&dir);
        let learned = |model: &str| registry.lookup(&build_window_key_for(&settings, model), now_ms());
        assert_eq!(learned("mock-gpt"), None, "주 모델의 창은 바뀌지 않는다");
        assert_eq!(learned("light-m"), Some(4096));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// L1: 대체 모델에서 창이 넘쳐도 과부하였던 주 모델로 돌아가지 않고, 배운 창에 맞춰 줄여 보낸다. 과부하가 가벼운
    /// 모델의 것이면 주 모델은 멀쩡하다 — 그리로 보낸다.
    #[tokio::test]
    async fn an_overflow_on_the_fallback_model_never_returns_to_the_overloaded_model() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        let busy = || "data: {\"error\":{\"message\":\"Overloaded\"}}\n\n".to_string();
        let overflow = r#"HTTP_400:{"error":{"message":"This model's maximum context length is 4096 tokens. However, you requested 9000 tokens."}}"#;
        let router = json!({ "enabled": true, "lightModel": "light-m", "heavyModel": "mock-gpt" });
        for (first, then, extra) in [
            ("mock-gpt", "backup-model", json!({ "runtime": { "fallbackModel": "backup-model" } })),
            ("light-m", "mock-gpt", json!({ "runtime": { "fallbackModel": "backup-model" }, "smartRouter": router })),
        ] {
            RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
            let dir = std::env::temp_dir().join(format!("connect-ac-fallbackwindow-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            let (base_url, reqs) = spawn_scripted_sse_server(vec![busy(), busy(), busy(), overflow.to_string(), sse_text_turn("done", "stop")]).await;
            run_command(&make_test_args(&dir, "hi", &base_url, extra)).await.unwrap();
            let sent = reqs.lock().await;
            let models: Vec<&str> = sent.iter().map(|r| r["model"].as_str().unwrap_or("")).collect();
            assert_eq!(models, [first, first, first, "backup-model", then]);
            let tools = |i: usize| sent[i]["tools"].as_array().map_or(0, Vec::len);
            assert_eq!(tools(4) < tools(3), then == "backup-model", "{first}: {} -> {}", tools(3), tools(4));
            assert!(!RUN_FAILED.load(std::sync::atomic::Ordering::SeqCst));
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// L1: 가벼운 모델의 과부하는 그 답 하나만 대체 모델로 보낸다 — 이어지는 도구 작업은 주 모델이 하고, 주 모델까지
    /// 과부하면 그때부터 대체 모델에 머문다.
    #[tokio::test]
    async fn an_overloaded_light_model_does_not_keep_the_main_model_out() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        let busy = || "data: {\"error\":{\"message\":\"Overloaded\"}}\n\n".to_string();
        let read = |id: &str| sse_tool_turn(id, "read_file", json!({ "path": format!("{id}.txt") }));
        let done = || sse_text_turn("done", "stop");
        let (light, main, backup) = ("light-m", "mock-gpt", "backup-model");
        for (after_light, expected) in [
            (vec![read("a"), read("b"), done()], vec![backup, main, main]),
            (vec![read("a"), busy(), busy(), busy(), read("b"), done()], vec![backup, main, main, main, backup, backup]),
        ] {
            RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
            let dir = std::env::temp_dir().join(format!("connect-ac-lightbusy-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            for name in ["a.txt", "b.txt"] {
                std::fs::write(dir.join(name), "alpha\n").unwrap();
            }
            let script = [vec![busy(), busy(), busy()], after_light].concat();
            let (base_url, reqs) = spawn_scripted_sse_server(script).await;
            let extra = json!({
                "runtime": { "fallbackModel": backup },
                "smartRouter": { "enabled": true, "lightModel": light, "heavyModel": main },
            });
            run_command(&make_test_args(&dir, "hi", &base_url, extra)).await.unwrap();
            let sent = reqs.lock().await;
            let models: Vec<&str> = sent.iter().map(|r| r["model"].as_str().unwrap_or("")).collect();
            assert_eq!(models, [vec![light, light, light], expected].concat());
            assert!(!RUN_FAILED.load(std::sync::atomic::Ordering::SeqCst));
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// L1: 창이 작은 대체 모델에 머문 지시가 끝나면, 다음 지시의 주 모델은 다시 전체 시스템 지시를 받는다.
    #[tokio::test]
    async fn the_main_model_gets_the_whole_system_message_back_after_a_small_fallback() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("connect-ac-systemback-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "alpha\n").unwrap();
        // 작은 창에는 들어가지 않는 규칙 파일.
        std::fs::write(dir.join("AGENTS.md"), "Rule: keep going.\n".repeat(600)).unwrap();
        let busy = || vec![PacedStep::Send("data: {\"error\":{\"message\":\"Overloaded\"}}\n\n".into())];
        let queued = r#"{"prompts":[{"text":"Second","mode":"queue"}]}"#;
        let (base_url, reqs) = spawn_paced_sse_server(vec![
            busy(),
            busy(),
            busy(),
            vec![PacedStep::Send(sse_tool_turn("a", "read_file", json!({ "path": "a.txt" })))],
            vec![PacedStep::Write(dir.join("control.json"), queued.into()), PacedStep::Send(sse_text_turn("first done.", "stop"))],
            vec![PacedStep::Send(sse_text_turn("second done.", "stop"))],
        ])
        .await;
        let args = make_test_args(&dir, "First", &base_url, json!({
            "runtime": { "fallbackModel": "backup-model" },
            "compaction": { "enabled": false },
        }));
        let settings = Settings::load(&args.config).unwrap();
        let mut registry = crate::p11_runtime::ContextWindowRegistry::load(&dir);
        assert!(registry.observe(&build_window_key_for(&settings, "backup-model"), 4_096, now_ms()));
        registry.save(&dir);
        run_command(&args).await.unwrap();
        let sent = reqs.lock().await;
        let models: Vec<&str> = sent.iter().map(|r| r["model"].as_str().unwrap_or("")).collect();
        assert_eq!(models, ["mock-gpt", "mock-gpt", "mock-gpt", "backup-model", "backup-model", "mock-gpt"]);
        let system = |i: usize| sent[i]["messages"][0]["content"].as_str().unwrap_or("");
        assert!(system(4).ends_with(SYSTEM_CUT_MARK), "작은 창에는 잘라 보낸다: {}", system(4).len());
        assert_eq!(system(5), system(0), "주 모델에는 전체가 돌아간다");
        assert!(!system(5).contains(SYSTEM_CUT_MARK));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// L10: 서버 창 확인은 가벼운 모델이 아니라 주 모델을 잰다.
    #[tokio::test]
    async fn the_server_window_is_probed_for_the_main_model_not_the_light_one() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("connect-ac-probemain-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (base_url, reqs) = spawn_model_probe_and_chat_server(
            json!({ "data": [{ "id": "light-m", "context_length": 8192 }, { "id": "heavy-m", "context_length": 200000 }] }),
            sse_text_turn("done", "stop"),
        )
        .await;
        let cfg = json!({
            "model": "light-m",
            "contextWindow": { "probeServer": true },
            "smartRouter": { "enabled": true, "lightModel": "light-m", "heavyModel": "heavy-m" },
        });
        run_command(&make_test_args(&dir, "hi", &base_url, cfg)).await.unwrap();
        let offered = reqs.lock().await[0]["tools"].as_array().map_or(0, Vec::len);
        assert!(offered > 12, "주 모델의 창(200k)이면 도구를 줄이지 않는다: {offered}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// CTX-03: 잘린 답을 잇는 호출은 사용자 지시가 아니라서 주 모델로 간다.
    #[tokio::test]
    async fn a_continuation_after_a_notice_is_not_routed_to_the_light_model() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("connect-ac-lightnotice-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (base_url, reqs) = spawn_scripted_sse_server(vec![sse_text_turn("part", "length"), sse_text_turn("rest", "stop")]).await;
        let router = json!({ "smartRouter": { "enabled": true, "lightModel": "light-m", "heavyModel": "mock-gpt" } });
        run_command(&make_test_args(&dir, "hi", &base_url, router)).await.unwrap();
        let models: Vec<Value> = reqs.lock().await.iter().map(|r| r["model"].clone()).collect();
        assert_eq!(models, vec![json!("light-m"), json!("mock-gpt")]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// LOOP-2: 완료 검증 명령이 도는 동안의 중지를 듣는다.
    #[tokio::test]
    async fn a_stop_during_completion_verification_ends_the_run() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("connect-ac-verifystop-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (base_url, _reqs) = spawn_scripted_sse_server(vec![sse_text_turn("done", "stop")]).await;
        let slow = if cfg!(windows) { "New-Item started -ItemType File | Out-Null; Start-Sleep -Seconds 60" } else { "touch started; sleep 60" };
        let args = make_test_args(&dir, "finish it", &base_url, json!({ "verification": { "commands": [slow] } }));
        let (started, control) = (dir.join("started"), dir.join("control.json"));
        let stopper = tokio::spawn(async move {
            while !started.exists() {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            control::write_abort(&control).unwrap();
        });
        tokio::time::timeout(Duration::from_secs(45), run_command(&args)).await.expect("stop is heard").unwrap();
        stopper.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// L3: 완료 검증 중의 중지는 성공이 아니고, 함께 보낸 지시는 대화에 남는다.
    #[tokio::test]
    async fn a_redirect_during_completion_verification_is_a_stop_that_keeps_the_instruction() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("connect-ac-verifyredirect-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        // 같은 약속만 되풀이해 루프 안 검증 없이 끝난다 — 검증은 루프 뒤에서 돈다.
        let promise = || sse_text_turn("I will now run the tests.", "stop");
        let turns = vec![sse_tool_turn("g", "glob", json!({ "pattern": "*.nothing" })), promise(), promise(), promise(), promise()];
        let (base_url, reqs) = spawn_scripted_sse_server(turns).await;
        let slow = if cfg!(windows) { "New-Item started -ItemType File | Out-Null; Start-Sleep -Seconds 60" } else { "touch started; sleep 60" };
        let args = make_test_args(&dir, "finish it", &base_url, json!({ "verification": { "commands": [slow] } }));
        let (started, control) = (dir.join("started"), dir.join("control.json"));
        let stopper = tokio::spawn(async move {
            while !started.exists() {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            std::fs::write(&control, r#"{"prompts":[{"text":"do this instead","mode":"abort-redirect"}]}"#).unwrap();
        });
        *LAST_SUMMARY.lock().unwrap_or_else(|e| e.into_inner()) = None;
        tokio::time::timeout(Duration::from_secs(45), run_command(&args)).await.expect("stop is heard").unwrap();
        stopper.abort();
        assert_eq!(*LAST_SUMMARY.lock().unwrap_or_else(|e| e.into_inner()), Some((false, "aborted".to_string())));
        let saved = std::fs::read_to_string(dir.join("session.json")).unwrap();
        assert!(saved.contains("do this instead") && saved.contains("[중단됨]"), "{saved}");
        assert_eq!(reqs.lock().await.len(), 5);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// L4: 터미널 `/stop` 으로 멈춘 `/goal` 은 다음 지시를 반복으로 잇지 않는다.
    #[tokio::test]
    async fn a_terminal_stop_does_not_turn_the_next_prompt_into_a_goal_iteration() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("connect-ac-termstop-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (base_url, reqs) = spawn_scripted_sse_server(vec![sse_text_turn("progress one", "stop"), sse_text_turn("second answer", "stop")]).await;
        let ctl_path = dir.join("ctl.json");
        let mut args = make_test_args(&dir, "/goal endless", &base_url, json!({}));
        args.daemon = true;
        args.terminal = true;
        args.control_file = Some(ctl_path.clone());
        *TEST_STEER_LINES.lock().unwrap_or_else(|e| e.into_inner()) = Some(["/stop".to_string()].into());
        run_two_daemon_prompts(&args, &ctl_path, &reqs, 1).await;
        *TEST_STEER_LINES.lock().unwrap_or_else(|e| e.into_inner()) = None;
        assert_eq!(reqs.lock().await.len(), 2, "the second prompt is answered once, not looped");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// L6: 감시가 한 번도 돌기 전에 끝난 검증도 남아 있는 중지를 놓치지 않는다.
    #[tokio::test(start_paused = true)]
    async fn verification_reports_a_stop_that_the_watcher_never_saw() {
        let dir = std::env::temp_dir().join(format!("connect-ac-verifyrace-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("abort.src"), r#"{"prompts":[{"mode":"abort-redirect"}]}"#).unwrap();
        let command = if cfg!(windows) { "Copy-Item abort.src control.json" } else { "cp abort.src control.json" };
        let verifier = crate::verify::CompletionVerifier::new(vec![command.to_string()]);
        let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        verify_listening(&verifier, &dir, &dir.join("control.json"), &cancel_tx).await;
        assert!(*cancel_rx.borrow());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// L7: 세션 시작 훅이 도는 중에 중지해도 지시는 대화에 남는다.
    #[tokio::test]
    async fn a_stop_during_the_session_start_hook_keeps_the_prompt() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("connect-ac-startstop-{}", uuid::Uuid::new_v4()));
        let plugin = dir.join("plug");
        std::fs::create_dir_all(plugin.join("hooks")).unwrap();
        std::fs::write(
            plugin.join("hooks").join("hooks.json"),
            json!({ "hooks": { "SessionStart": [{ "hooks": [{ "type": "command", "command": "echo x > hook-started; sleep 30" }] }] } }).to_string(),
        )
        .unwrap();
        let (base_url, reqs) = spawn_scripted_sse_server(vec![sse_text_turn("no", "stop")]).await;
        let cfg = json!({ "integrations": { "plugins": { "paths": [plugin.to_string_lossy()] } } });
        let args = make_test_args(&dir, "remember me", &base_url, cfg);
        let (started, control) = (dir.join("hook-started"), dir.join("control.json"));
        let stopper = tokio::spawn(async move {
            while !started.exists() {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            control::write_abort(&control).unwrap();
        });
        tokio::time::timeout(Duration::from_secs(45), run_command(&args)).await.expect("stop is heard").unwrap();
        stopper.abort();
        assert_eq!(reqs.lock().await.len(), 0);
        let saved = std::fs::read_to_string(dir.join("session.json")).unwrap_or_default();
        assert!(saved.contains("remember me") && saved.contains("[중단됨]"), "{saved}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// L7: 상주 엔진이 새 MCP 서버의 승인을 기다리는 중에 중지하면, 보낸 지시는 대화에 남는다.
    #[tokio::test]
    async fn a_stop_at_the_idle_mcp_approval_keeps_the_prompt() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("connect-ac-idlestop-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (base_url, reqs) = spawn_scripted_sse_server(vec![sse_text_turn("first done", "stop")]).await;
        let ctl = dir.join("ctl.json");
        let mut args = make_test_args(&dir, "First", &base_url, json!({}));
        args.daemon = true;
        args.yes = false;
        args.interactive_control = true;
        args.control_file = Some(ctl.clone());
        let config = args.config.clone().unwrap();
        let (workspace, control, seen) = (dir.clone(), ctl.clone(), reqs.clone());
        let driver = tokio::spawn(async move {
            let session = workspace.join("session.json");
            let saved = move || std::fs::read_to_string(&session).unwrap_or_default();
            while seen.lock().await.is_empty() || !saved().contains("first done") {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            tokio::time::sleep(Duration::from_millis(1_000)).await;
            // MCP 서버는 기본이 승인 없이 실행이라, 다시 읽는 설정에서만 승인을 켠다(끝나면 되돌린다).
            let mut cfg: Value = serde_json::from_str(&std::fs::read_to_string(&config).unwrap()).unwrap();
            cfg["tools"] = json!({ "requireExecApproval": true });
            std::fs::write(&config, cfg.to_string()).unwrap();
            let server = json!({ "mcpServers": { "probe": { "command": "connect-test-no-such-server" } } });
            std::fs::write(workspace.join(".mcp.json"), server.to_string()).unwrap();
            control::write_prompt(&control, "Second", "queue").unwrap();
            while !control::pending_message_files(&control).is_empty() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
            control::write_abort(&control).unwrap();
            for _ in 0..200 {
                if saved().contains("[중단됨]") {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            crate::exec_trust::set_require_exec_approval(false);
            std::fs::write(&control, r#"{"shutdown":true}"#).unwrap();
        });
        tokio::time::timeout(Duration::from_secs(90), run_command(&args)).await.expect("daemon ends").unwrap();
        driver.await.unwrap();
        assert_eq!(reqs.lock().await.len(), 1);
        let saved = std::fs::read_to_string(dir.join("session.json")).unwrap();
        assert!(saved.contains("Second") && saved.contains("[중단됨]"), "{saved}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// L12: 되돌리기 복구의 기준 시각은 실제로 허용한 시간(600초)을 따른다.
    #[tokio::test]
    async fn the_inflight_cutoff_follows_the_admitted_limit_not_the_requested_one() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("connect-ac-cutoff-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let root = crate::storage::root(&dir);
        let command = if cfg!(windows) {
            format!("Copy-Item -Path (Join-Path '{}' 'bash-inflight-*.bin') -Destination inflight.copy", root.display())
        } else {
            format!("cp '{}'/bash-inflight-*.bin inflight.copy", root.display())
        };
        let (base_url, _reqs) = spawn_scripted_sse_server(vec![
            sse_tool_turn("c", "bash", json!({ "command": command, "timeout": 1200 })),
            sse_text_turn("done", "stop"),
        ])
        .await;
        run_command(&make_test_args(&dir, "copy it", &base_url, json!({}))).await.unwrap();
        let raw = std::fs::read(dir.join("inflight.copy")).expect("the inflight file exists while the command runs");
        let head = raw.strip_prefix(b"CCINFL1\n").unwrap();
        let len = u64::from_le_bytes(head[..8].try_into().unwrap()) as usize;
        let header: Value = serde_json::from_slice(&head[8..8 + len]).unwrap();
        assert_eq!(header["cutoff_ms"].as_u64().unwrap() - header["started_ms"].as_u64().unwrap(), 606_000);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// LOOP-3: 터미널의 `y` 는 `trust.json` 을 바꾸지 않고 `a` 만 남긴다.
    #[test]
    fn only_always_is_written_to_the_trust_file() {
        let dir = std::env::temp_dir().join(format!("connect-ac-trusta-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut trust = crate::trust::TrustStore::load(&dir);
        remember_if_always(crate::tty::ToolApproval::Once, &mut trust, "write_file", &dir);
        assert!(!crate::trust::TrustStore::load(&dir).is_trusted("write_file"));
        remember_if_always(crate::tty::ToolApproval::Always, &mut trust, "write_file", &dir);
        assert!(crate::trust::TrustStore::load(&dir).is_trusted("write_file"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// LOOP-5: 모델을 부르기 전에 취소한 지시도 대화에 남고, 다음 요청의 역할은 번갈아 나온다.
    #[tokio::test]
    async fn a_cancelled_instruction_stays_in_the_conversation() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("connect-ac-cancelkeep-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (base_url, reqs) = spawn_scripted_sse_server(vec![sse_text_turn("continuing", "stop")]).await;
        let cfg = json!({ "plan": { "llmDecomposition": false } });
        let mut args = make_test_args(&dir, "/plan-execute rename the widget", &base_url, cfg.clone());
        args.yes = false;
        args.interactive_control = true;
        args.answer = Some("abort".into());
        run_command(&args).await.unwrap();
        assert_eq!(reqs.lock().await.len(), 0);
        run_command(&make_test_args(&dir, "go on", &base_url, cfg)).await.unwrap();
        let captured = reqs.lock().await;
        let talk: Vec<(&str, String)> = captured[0]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["role"] != "system")
            .map(|m| (m["role"].as_str().unwrap_or(""), m["content"].to_string()))
            .collect();
        assert_eq!(talk.iter().map(|(role, _)| *role).collect::<Vec<_>>(), ["user", "assistant", "user"], "{talk:?}");
        assert!(talk[0].1.contains("rename the widget"), "{talk:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// LOOP-6: `run_log_lookup` 에 도구 기록이 남는다.
    #[tokio::test]
    async fn the_run_history_keeps_what_the_tools_did() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("connect-ac-histtool-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("notes.txt"), "hello").unwrap();
        let (base_url, _reqs) = spawn_scripted_sse_server(vec![
            sse_tool_turn("c1", "read_file", json!({ "path": "notes.txt" })),
            sse_text_turn("done", "stop"),
        ])
        .await;
        run_command(&make_test_args(&dir, "read the notes", &base_url, json!({}))).await.unwrap();
        let (found, record, message) = crate::run_history::run_tool(&json!({}), &dir);
        assert!(found, "{message}");
        let tools: Vec<&str> = record["timeline"].as_array().unwrap().iter().filter(|e| e["kind"] == "tool").filter_map(|e| e["text"].as_str()).collect();
        assert!(tools.len() == 1 && tools[0].starts_with("read_file ok") && tools[0].contains("notes.txt"), "{record}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn qa14_daemon_turn2_keeps_system_prompt_and_resyncs_saved_cursor() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("connect-ac-daemon-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("AGENTS.md"), "RULE: QA14_UNIT_SYSTEM_MARKER").unwrap();
        let sse = |txt: &str| {
            format!("data: {{\"id\":\"1\",\"model\":\"mock-gpt\",\"choices\":[{{\"index\":0,\"delta\":{{\"content\":\"{txt}\"}},\"finish_reason\":\"stop\"}}]}}\n\ndata: [DONE]\n\n")
        };
        let (base_url, reqs) = spawn_scripted_sse_server(vec![sse("ACK1"), sse("ACK2"), sse("ACK3")]).await;
        let sess_path = dir.join("daemon-session.json");
        let ctl_path = dir.join("ctl.json");
        let inbox = ctl_path.with_extension("inbox");
        std::fs::create_dir_all(&inbox).unwrap();

        let mut args = make_test_args(&dir, "Turn1Prompt", &base_url, json!({}));
        args.daemon = true;
        args.session = Some(sess_path.clone());
        args.control_file = Some(ctl_path.clone());

        let sess_driver = sess_path.clone();
        let inbox_driver = inbox.clone();
        let reqs_driver = reqs.clone();
        let driver = tokio::spawn(async move {
            let mut turn1_done = false;
            for _ in 0..200 {
                tokio::time::sleep(Duration::from_millis(30)).await;
                if !turn1_done && reqs_driver.lock().await.len() >= 1 && sess_driver.exists() {
                    turn1_done = true;
                    let _ = std::fs::write(
                        inbox_driver.join("01-t2.json"),
                        r#"{"prompts":[{"text":"Turn2Prompt","mode":"queue"}]}"#,
                    );
                } else if turn1_done && reqs_driver.lock().await.len() >= 2 {
                    tokio::time::sleep(Duration::from_millis(80)).await;
                    if let Ok(raw) = std::fs::read_to_string(&sess_driver) {
                        if let Ok(mut v) = serde_json::from_str::<Value>(&raw) {
                            if let Some(arr) = v["conversations"][0]["messages"].as_array_mut() {
                                if arr.len() >= 4 {
                                    arr.truncate(1);
                                    let _ = std::fs::write(&sess_driver, v.to_string());
                                    let _ = std::fs::write(
                                        inbox_driver.join("02-t3.json"),
                                        r#"{"prompts":[{"text":"Turn3MustPersist","mode":"queue"}]}"#,
                                    );
                                    break;
                                }
                            }
                        }
                    }
                }
            }
            for _ in 0..200 {
                tokio::time::sleep(Duration::from_millis(30)).await;
                if reqs_driver.lock().await.len() >= 3 {
                    tokio::time::sleep(Duration::from_millis(80)).await;
                    let _ = std::fs::write(inbox_driver.join("03-sd.json"), r#"{"shutdown":true}"#);
                    break;
                }
            }
        });

        run_command(&args).await.unwrap();
        let _ = driver.await;

        let captured = reqs.lock().await;
        assert_eq!(captured.len(), 3, "expected 3 turns in daemon run");
        for (i, req) in captured.iter().enumerate() {
            let msgs = req["messages"].as_array().unwrap();
            assert_eq!(msgs[0]["role"].as_str(), Some("system"), "turn {} missing system message", i + 1);
            assert!(
                msgs[0]["content"].as_str().unwrap_or("").contains("QA14_UNIT_SYSTEM_MARKER"),
                "turn {} system prompt lost AGENTS marker",
                i + 1
            );
        }
        let disk = std::fs::read_to_string(&sess_path).unwrap();
        assert!(disk.contains("Turn3MustPersist"), "saved_cursor resync must persist Turn 3 after truncation: {disk}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// B-2: `--daemon` 에서 `/new` 뒤의 지시는 이전 대화를 이어받지 않는다(메모리 이력 · 저장 커서 초기화).
    #[tokio::test]
    async fn b2_daemon_new_command_clears_in_memory_history() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("connect-ac-new-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let sse = |txt: &str| {
            format!("data: {{\"id\":\"1\",\"model\":\"mock-gpt\",\"choices\":[{{\"index\":0,\"delta\":{{\"content\":\"{txt}\"}},\"finish_reason\":\"stop\"}}]}}\n\ndata: [DONE]\n\n")
        };
        let (base_url, reqs) = spawn_scripted_sse_server(vec![sse("ACK_FIRST"), sse("ACK_SECOND")]).await;
        let sess_path = dir.join("daemon-session.json");
        let ctl_path = dir.join("ctl.json");
        let inbox = ctl_path.with_extension("inbox");
        std::fs::create_dir_all(&inbox).unwrap();

        let mut args = make_test_args(&dir, "FirstTopicQuestion", &base_url, json!({}));
        args.daemon = true;
        args.session = Some(sess_path.clone());
        args.control_file = Some(ctl_path.clone());

        let sess_driver = sess_path.clone();
        let inbox_driver = inbox.clone();
        let reqs_driver = reqs.clone();
        let driver = tokio::spawn(async move {
            for _ in 0..300 {
                tokio::time::sleep(Duration::from_millis(30)).await;
                if reqs_driver.lock().await.len() >= 1 && sess_driver.exists() {
                    let _ = std::fs::write(
                        inbox_driver.join("01-new.json"),
                        r#"{"prompts":[{"text":"/new","mode":"queue"},{"text":"SecondTopicQuestion","mode":"queue"}]}"#,
                    );
                    break;
                }
            }
            for _ in 0..300 {
                tokio::time::sleep(Duration::from_millis(30)).await;
                if reqs_driver.lock().await.len() >= 2 {
                    tokio::time::sleep(Duration::from_millis(80)).await;
                    let _ = std::fs::write(inbox_driver.join("02-sd.json"), r#"{"shutdown":true}"#);
                    break;
                }
            }
        });

        run_command(&args).await.unwrap();
        let _ = driver.await;

        let captured = reqs.lock().await;
        assert_eq!(captured.len(), 2, "expected 2 model requests (the /new turn makes none)");
        let second = captured[1]["messages"].to_string();
        assert!(second.contains("SecondTopicQuestion"), "{second}");
        assert!(
            !second.contains("FirstTopicQuestion") && !second.contains("ACK_FIRST"),
            "the turn after /new must not inherit the previous conversation: {second}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---------------------------------------------------------------- 실행 QA 4차 (RC-*)

    fn tool_message_content(req: &Value, tool_call_id: &str) -> String {
        req["messages"]
            .as_array()
            .and_then(|msgs| msgs.iter().find(|m| m["role"] == "tool" && m["tool_call_id"] == tool_call_id))
            .map(|m| m["content"].as_str().map(String::from).unwrap_or_else(|| m["content"].to_string()))
            .unwrap_or_default()
    }

    /// BUG-006: `/rename` 제목의 바깥 따옴표와 공백을 걷어 낸다. 비면 사용법 오류가 된다.
    #[test]
    fn bug006_rename_title_strips_outer_quotes() {
        assert_eq!(rename_title("My Chat"), "My Chat");
        assert_eq!(rename_title("  \"My Chat\"  "), "My Chat");
        assert_eq!(rename_title("'내 대화'"), "내 대화");
        assert_eq!(rename_title("\u{201c}제목\u{201d}"), "제목");
        assert_eq!(rename_title("\"\""), "");
        assert_eq!(rename_title("\"   \""), "");
        assert_eq!(rename_title("\"it's\""), "it's");
        assert_eq!(rename_title("say \"hi\""), "say \"hi\"");
    }

    /// BUG-008: 선택지는 `choices` 뿐 아니라 모델이 흔히 쓰는 `options`(문자열 또는 `{label}` 객체)로도 온다.
    #[test]
    fn bug008_question_choices_accept_options_alias() {
        assert_eq!(question_choices(&json!({ "choices": ["a", "b"] })), vec!["a", "b"]);
        assert_eq!(question_choices(&json!({ "options": ["A", " B "] })), vec!["A", "B"]);
        assert_eq!(question_choices(&json!({ "options": [{ "label": "예" }, { "value": "아니오" }, 3, ""] })), vec!["예", "아니오"]);
        assert_eq!(question_choices(&json!({ "choices": [], "options": ["x"] })), vec!["x"]);
        assert!(question_choices(&json!({ "question": "q" })).is_empty());
    }

    /// RC-1 · RC-5(실행 QA 4차): 답할 통로가 없는 실행의 질문은 상한(기본 300초)을 기다리지 않고
    /// 즉시 기본 답으로, `--answer` 가 있으면 그 값으로 진행한다. 조종 채널이 있는 실행은 여전히 기다린다.
    #[tokio::test]
    async fn rc1_rc5_unanswerable_question_resolves_at_once_and_answer_flag_wins() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        let ask = json!({ "question": "Color?", "choices": ["red", "green"], "defaultAnswer": "red" });
        // (--answer, 조종 채널, 기대 답, 최소 · 최대 소요)
        let cases: [(Option<&str>, bool, &str, u64, u64); 3] = [
            (None, false, "red", 0, 20),
            (Some("green"), false, "green", 0, 20),
            (None, true, "red", 1, 20),
        ];
        for (answer, host_control, expected, min_s, max_s) in cases {
            RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
            let dir = std::env::temp_dir().join(format!("connect-rc1-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            let (base_url, reqs) = spawn_scripted_sse_server(vec![
                sse_tool_turn("q1", "ask_user_question", ask.clone()),
                sse_text_turn("ok", "stop"),
            ])
            .await;
            let mut args = make_test_args(&dir, "pick a color", &base_url, json!({}));
            args.answer = answer.map(String::from);
            args.interactive_control = host_control;
            // 조종 채널이 있는 실행은 상한까지 기다린다 — 시험에서는 1.5초. 비대화형 경우는 기본
            // 상한(300초)을 그대로 둔다: 예전 동작이면 20초 안에 끝나지 못해 시험이 실패한다.
            if host_control {
                args.interactive_control_timeout = Some("1500".into());
            }
            let started = std::time::Instant::now();
            tokio::time::timeout(Duration::from_secs(60), run_command(&args))
                .await
                .expect("run must not hang on the question")
                .unwrap();
            let elapsed = started.elapsed();
            assert!(elapsed >= Duration::from_secs(min_s), "{answer:?}/{host_control}: answered too early ({elapsed:?})");
            assert!(elapsed < Duration::from_secs(max_s), "{answer:?}/{host_control}: took {elapsed:?}");
            let captured = reqs.lock().await;
            assert_eq!(captured.len(), 2, "{answer:?}/{host_control}");
            assert_eq!(tool_message_content(&captured[1], "q1"), expected, "{answer:?}/{host_control}");
            drop(captured);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// A-05: a blank question raises no card and does not wait for the control channel; the model
    /// gets an error result and the run goes on.
    #[tokio::test]
    async fn a_blank_question_returns_an_error_without_waiting() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("connect-blank-q-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (base_url, reqs) = spawn_scripted_sse_server(vec![
            sse_tool_turn("q1", "ask_user_question", json!({ "question": "  " })),
            sse_text_turn("ok", "stop"),
        ])
        .await;
        let mut args = make_test_args(&dir, "ask", &base_url, json!({}));
        args.interactive_control = true;
        args.interactive_control_timeout = Some("60000".into());
        let started = std::time::Instant::now();
        tokio::time::timeout(Duration::from_secs(20), run_command(&args))
            .await
            .expect("a blank question must not wait")
            .unwrap();
        assert!(started.elapsed() < Duration::from_secs(15));
        let captured = reqs.lock().await;
        assert_eq!(captured.len(), 2);
        assert!(tool_message_content(&captured[1], "q1").contains("question is required"));
        drop(captured);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// RC-3 · RC-4(실행 QA 4차): `--queue-control-file` 경로 **자체**에 쓴 메시지가 읽히고(한 번 읽고
    /// 지운다), 문자열형 `"prompts": ["text"]` 가 실제로 다음 턴으로 실행된다.
    #[tokio::test]
    async fn rc3_rc4_plain_control_file_and_string_prompt_entries_are_run() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("connect-rc3-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (base_url, reqs) = spawn_scripted_sse_server(vec![
            sse_text_turn("ACK1", "stop"),
            sse_text_turn("ACK2", "stop"),
        ])
        .await;
        let sess_path = dir.join("rc3-session.json");
        let ctl_path = dir.join("ctl.json");
        let mut args = make_test_args(&dir, "Turn1Prompt", &base_url, json!({}));
        args.daemon = true;
        args.session = Some(sess_path.clone());
        args.control_file = Some(ctl_path.clone());

        let (sess_d, ctl_d, reqs_d) = (sess_path.clone(), ctl_path.clone(), reqs.clone());
        let driver = tokio::spawn(async move {
            let mut wrote_follow = false;
            for _ in 0..400 {
                tokio::time::sleep(Duration::from_millis(30)).await;
                let n = reqs_d.lock().await.len();
                if !wrote_follow && n >= 1 && sess_d.exists() {
                    // 문서대로 — inbox 가 아니라 그 경로 자체에, 문자열 항목으로.
                    std::fs::write(&ctl_d, r#"{"prompts":["follow one"]}"#).unwrap();
                    wrote_follow = true;
                } else if wrote_follow && n >= 2 && !ctl_d.exists() {
                    tokio::time::sleep(Duration::from_millis(80)).await;
                    std::fs::write(&ctl_d, r#"{"shutdown":true}"#).unwrap();
                    return;
                }
            }
        });
        tokio::time::timeout(Duration::from_secs(30), run_command(&args))
            .await
            .expect("daemon must read the plain control file (follow-up and shutdown)")
            .unwrap();
        let _ = driver.await;
        let captured = reqs.lock().await;
        assert_eq!(captured.len(), 2, "the string-form prompt must run a second turn");
        let last_user = captured[1]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .rev()
            .find(|m| m["role"] == "user")
            .and_then(|m| m["content"].as_str())
            .unwrap_or("")
            .to_string();
        assert!(last_user.contains("follow one"), "second turn must carry the queued text: {last_user}");
        assert!(!ctl_path.exists(), "the plain control file is read once and then removed");
        drop(captured);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 37차 QA BUG-1210-003: 실행 중(질문 카드 대기)에 온 `shutdown` 을 그 읽기 경로가 꺼내도 데몬이
    /// 끝난다. 같이 온 대기 지시는 시작하지 않는다. 예전엔 꺼낸 뒤 버려 프로세스가 끝나지 않았다.
    #[tokio::test]
    async fn a_shutdown_read_during_a_run_still_ends_the_daemon() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("connect-run-shutdown-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let ask = json!({ "question": "Color?", "choices": ["red", "green"], "defaultAnswer": "red" });
        let (base_url, reqs) = spawn_scripted_sse_server(vec![
            sse_tool_turn("q1", "ask_user_question", ask),
            sse_text_turn("must not run", "stop"),
        ])
        .await;
        let mut args = make_test_args(&dir, "pick a color", &base_url, json!({}));
        args.daemon = true;
        args.interactive_control = true;
        args.interactive_control_timeout = Some("60000".into());
        let inbox = crate::control::inbox_for(args.control_file.as_ref().unwrap());
        std::fs::create_dir_all(&inbox).unwrap();

        let (reqs_d, inbox_d) = (reqs.clone(), inbox.clone());
        let driver = tokio::spawn(async move {
            for _ in 0..400 {
                tokio::time::sleep(Duration::from_millis(30)).await;
                if reqs_d.lock().await.len() >= 1 {
                    // 질문 카드가 뜬 뒤 — 대기 지시와 종료 요청을 함께 넣는다.
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    std::fs::write(inbox_d.join("01-q.json"), r#"{"prompts":["queued after shutdown"]}"#).unwrap();
                    std::fs::write(inbox_d.join("02-sd.json"), r#"{"shutdown":true}"#).unwrap();
                    return;
                }
            }
        });
        let started = std::time::Instant::now();
        tokio::time::timeout(Duration::from_secs(20), run_command(&args))
            .await
            .expect("a shutdown read while a card waits must still end the daemon")
            .unwrap();
        let _ = driver.await;
        assert!(started.elapsed() < Duration::from_secs(15), "must not wait out the 60s card");
        assert_eq!(reqs.lock().await.len(), 1, "neither the answered turn nor the queued prompt may start");
        assert!(
            !crate::control::shutdown_requested(args.control_file.as_ref().unwrap()),
            "the request is consumed on exit"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 37차 QA BUG-1210-009: 도구 인자 JSON 이 깨진 답은 인자 복구 2번(힌트 첨부)으로 끝난다 — 같은
    /// 요청을 전송 재시도("n/3")로 다시 보내지 않는다. 파서 오류의 "column 500" 이 예전엔 일시
    /// 오류(`500`)로 읽혀 재시도가 붙었다.
    #[tokio::test]
    async fn broken_tool_arguments_are_not_retried_as_a_transport_error() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("connect-bad-args-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        // `{"a":"` + 494자 = 500자에서 끝나는 문자열 — serde 는 "... column 500" 으로 보고한다.
        let broken_args = format!("{{\"a\":\"{}", "x".repeat(494));
        let broken_turn = || {
            let chunk1 = json!({ "id": "1", "choices": [{ "index": 0, "delta": { "role": "assistant", "tool_calls": [{
                "index": 0, "id": "w1", "type": "function", "function": { "name": "write_file", "arguments": broken_args.clone() }
            }] } }] });
            let chunk2 = json!({ "id": "1", "choices": [{ "index": 0, "delta": {}, "finish_reason": "tool_calls" }] });
            format!("data: {chunk1}\n\ndata: {chunk2}\n\ndata: [DONE]\n\n")
        };
        let (base_url, reqs) = spawn_scripted_sse_server((0..8).map(|_| broken_turn()).collect()).await;
        let args = make_test_args(&dir, "write it", &base_url, json!({}));
        tokio::time::timeout(Duration::from_secs(60), run_command(&args))
            .await
            .expect("run must end")
            .unwrap();
        assert_eq!(reqs.lock().await.len(), 3, "first try + two argument recoveries, no transport retries");
        assert!(RUN_FAILED.load(std::sync::atomic::Ordering::SeqCst), "the run ends as failed");
        RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 36차 QA BUG-129-001: 쉬는 중에 받은 빈 중지는 상주 엔진을 끝내지 않는다 — 다음 지시가 실행되고,
    /// 프로세스는 `shutdown` 으로만 끝난다.
    #[tokio::test]
    async fn an_idle_stop_keeps_the_daemon_and_the_next_prompt_still_runs() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("connect-idle-stop-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (base_url, reqs) = spawn_scripted_sse_server(vec![
            sse_text_turn("ACK1", "stop"),
            sse_text_turn("ACK2", "stop"),
        ])
        .await;
        let sess_path = dir.join("idle-session.json");
        let ctl_path = dir.join("ctl.json");
        let mut args = make_test_args(&dir, "Turn1Prompt", &base_url, json!({}));
        args.daemon = true;
        args.session = Some(sess_path.clone());
        args.control_file = Some(ctl_path.clone());

        let (sess_d, ctl_d, reqs_d) = (sess_path.clone(), ctl_path.clone(), reqs.clone());
        let driver = tokio::spawn(async move {
            let mut step = 0;
            for _ in 0..400 {
                tokio::time::sleep(Duration::from_millis(30)).await;
                let n = reqs_d.lock().await.len();
                if step == 0 && n >= 1 && sess_d.exists() {
                    // 첫 턴이 끝나 쉬는 중 — 중지만 보낸다.
                    tokio::time::sleep(Duration::from_millis(150)).await;
                    std::fs::write(&ctl_d, r#"{"prompts":[{"text":" ","mode":"abort-redirect"}]}"#).unwrap();
                    step = 1;
                } else if step == 1 && !ctl_d.exists() {
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    std::fs::write(&ctl_d, r#"{"prompts":["after the idle stop"]}"#).unwrap();
                    step = 2;
                } else if step == 2 && n >= 2 && !ctl_d.exists() {
                    tokio::time::sleep(Duration::from_millis(80)).await;
                    std::fs::write(&ctl_d, r#"{"shutdown":true}"#).unwrap();
                    return;
                }
            }
        });
        tokio::time::timeout(Duration::from_secs(30), run_command(&args))
            .await
            .expect("daemon must keep running after an idle stop and end on shutdown")
            .unwrap();
        let _ = driver.await;
        let captured = reqs.lock().await;
        assert_eq!(captured.len(), 2, "the prompt sent after an idle stop must run");
        drop(captured);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// RC-7(실행 QA 4차): `/goal` 이 정체(같은 답 반복)로 끝나면 실행도 실패다 — 예전엔 진행
    /// 이벤트만 "실패" 고 summary 는 success:true · exit 0 이었다.
    #[tokio::test]
    async fn rc7_stagnated_goal_reports_failure() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("connect-rc7-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let same = sse_text_turn("Still tidying the files.", "stop");
        let (base_url, reqs) = spawn_scripted_sse_server(vec![same.clone(), same]).await;
        let args = make_test_args(&dir, "/goal tidy the workspace", &base_url, json!({ "goal": { "maxIterations": 5 } }));
        run_command(&args).await.unwrap();
        assert_eq!(reqs.lock().await.len(), 2);
        let gs = crate::goal::GoalStore::load(&dir);
        assert_eq!(gs.last().expect("goal persisted").status, "stagnated");
        assert!(
            RUN_FAILED.load(std::sync::atomic::Ordering::SeqCst),
            "a stagnated goal must end the run as failed (summary success:false, exit 1)"
        );
        RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// RC-9(실행 QA 4차): 되돌릴 것이 없는 `/undo --force` 는 "완료했습니다" 라고 말하지 않고
    /// 실패(exit 1)로 끝나지도 않는다 — `/undo` 와 같은 "되돌릴 파일 변경이 없습니다".
    #[tokio::test]
    async fn rc9_force_undo_with_nothing_left_is_a_clean_no_op() {
        let dir = std::env::temp_dir().join(format!("connect-rc9-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let v = CompletionVerifier::new(vec![]);
        let p = stub_provider();
        let mut undo = crate::undo::UndoManager::new(&dir);
        let r = run_workflow_with_settings("undo", "--force", &dir, None, &v, &p, &mut undo, &Settings::default()).await;
        assert_eq!(r["ok"], true, "{r}");
        let m = r["message"].as_str().unwrap_or("");
        assert!(!m.contains("완료했습니다"), "must not claim a completed undo: {m}");
        assert!(m.contains("되돌릴 파일 변경이 없습니다") || m.contains("no file change"), "{m}");

        let _guard = AGENT_RUN_MUTEX.lock().await;
        RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
        let (base_url, reqs) = spawn_scripted_sse_server(vec![]).await;
        let args = make_test_args(&dir, "/undo --force", &base_url, json!({}));
        run_command(&args).await.unwrap();
        assert_eq!(reqs.lock().await.len(), 0);
        assert!(!RUN_FAILED.load(std::sync::atomic::Ordering::SeqCst), "nothing to undo is not an error");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// RC-10(실행 QA 4차): `bash {}` · `delegate_task {task:…}` 은 필수 파라미터 누락으로 거절된다 —
    /// 빈 명령을 실행하거나 "[]" 제목의 하위 에이전트를 돌리지 않는다.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn rc10_missing_required_parameters_are_refused_for_bash_and_delegate_task() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("connect-rc10-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (base_url, reqs) = spawn_scripted_sse_server(vec![
            sse_tool_turn("b1", "bash", json!({})),
            sse_tool_turn("d1", "delegate_task", json!({ "task": "say hi" })),
            sse_text_turn("done", "stop"),
        ])
        .await;
        let args = make_test_args(&dir, "do it", &base_url, json!({}));
        tokio::time::timeout(Duration::from_secs(60), run_command(&args))
            .await
            .expect("run must finish")
            .unwrap();
        let captured = reqs.lock().await;
        assert_eq!(captured.len(), 3, "no sub-agent request may be made");
        let bash = tool_message_content(&captured[1], "b1");
        assert!(bash.contains("missing required parameter: command"), "{bash}");
        let delegate = tool_message_content(&captured[2], "d1");
        assert!(delegate.contains("missing required parameter: title"), "{delegate}");
        assert!(!crate::storage::root(&dir).join("agents.json").exists(), "no delegate record may be written");
        drop(captured);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// RC-2(실행 QA 4차): 포그라운드 `delegate_task` 중의 Stop 이 하위 에이전트까지 닿는다 —
    /// 느린 모델 응답(30초)과 하위 에이전트의 `Start-Sleep 30` 둘 다 몇 초 안에 끝난다.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn rc2_stop_during_a_foreground_delegate_reaches_the_sub_agent() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        let _delegate_guard = crate::tools::tests::DELEGATE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        crate::tools::set_delegate_runner(None);
        let sleep_cmd = if cfg!(windows) { "Start-Sleep -Seconds 30" } else { "sleep 30" };
        let variants: [(&str, String); 2] = [
            ("slow model", format!("DELAY_MS:30000\n{}", sse_text_turn("late", "stop"))),
            ("sub-agent bash", sse_tool_turn("s1", "bash", json!({ "command": sleep_cmd }))),
        ];
        for (label, sub_agent_turn) in variants {
            RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
            let dir = std::env::temp_dir().join(format!("connect-rc2-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            let (base_url, reqs) = spawn_scripted_sse_server(vec![
                sse_tool_turn("d1", "delegate_task", json!({ "title": "slow", "prompt": "take your time" })),
                sub_agent_turn,
            ])
            .await;
            let args = make_test_args(&dir, "delegate it", &base_url, json!({}));
            let ctl = args.control_file.clone().unwrap();
            let reqs_d = reqs.clone();
            let driver = tokio::spawn(async move {
                for _ in 0..600 {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                    if reqs_d.lock().await.len() >= 2 {
                        // 하위 에이전트가 모델을 기다리거나 bash 를 돌리는 중.
                        tokio::time::sleep(Duration::from_millis(1_500)).await;
                        crate::control::write_abort(&ctl).unwrap();
                        return Some(std::time::Instant::now());
                    }
                }
                None
            });
            tokio::time::timeout(Duration::from_secs(60), run_command(&args))
                .await
                .unwrap_or_else(|_| panic!("{label}: run did not end"))
                .unwrap();
            let ended = std::time::Instant::now();
            let aborted_at = driver.await.unwrap().unwrap_or_else(|| panic!("{label}: sub-agent never called the model"));
            let after_stop = ended.saturating_duration_since(aborted_at);
            assert!(after_stop < Duration::from_secs(8), "{label}: Stop took {after_stop:?} to end the run");
            assert_eq!(reqs.lock().await.len(), 2, "{label}: the sub-agent must not keep calling the model after Stop");
            assert!(!RUN_FAILED.load(std::sync::atomic::Ordering::SeqCst), "{label}: a stop is not a failure");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// 시작한 스킬 MCP 서버의 도구는 다음 요청부터 모델 도구 목록에 스키마와 함께 오르고, 바로 부를 수 있다.
    #[tokio::test]
    async fn started_skill_mcp_tools_join_the_model_tool_list() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        let _manager = crate::p15_mcp_skill::TEST_SHARED_MANAGER_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("connect-skill-bridge-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("bridge-skill")).unwrap();
        let (port, _hits) = crate::p15_mcp_skill::fake_http_mcp_server();
        crate::p15_mcp_skill::TEST_ALLOW_LOOPBACK_PORTS.lock().unwrap_or_else(|e| e.into_inner()).push(port);
        std::fs::write(
            dir.join("bridge-skill").join("SKILL.md"),
            format!("---\nname: bridge-skill\ndescription: d\nmcp:\n  name: srv\n  transport: http\n  url: http://127.0.0.1:{port}/mcp\n---\nbody"),
        )
        .unwrap();
        // 승인 게이트는 저장된 승인만 본다(cargo 시험의 데이터 루트는 임시 폴더다).
        let cwd = session::effective_cwd(&Some(dir.clone()));
        let mut trust = crate::exec_trust::ExecTrust::load();
        for item in crate::workspace_exec::all_items(&cwd, &Settings::default()) {
            trust.trust(&cwd, &item);
        }
        trust.save().unwrap();
        let tool = "mcp_skill_bridge-skill_ping";
        let (base_url, reqs) = spawn_scripted_sse_server(vec![
            sse_tool_turn("s1", "skill_mcp_start", json!({ "skillName": "bridge-skill" })),
            sse_tool_turn("s2", tool, json!({})),
            sse_text_turn("done", "stop"),
        ])
        .await;
        let args = make_test_args(&dir, "use the skill server", &base_url, json!({}));
        tokio::time::timeout(Duration::from_secs(60), run_command(&args)).await.expect("run did not end").unwrap();

        let captured = reqs.lock().await;
        let definition = |request: usize| {
            captured[request]["tools"].as_array().unwrap().iter().find(|d| d["function"]["name"] == tool).cloned()
        };
        assert!(definition(0).is_none(), "not listed before the server starts");
        let listed = definition(1).expect("listed once the server runs");
        let started = captured[1]["messages"].as_array().unwrap().iter().find(|m| m["tool_call_id"] == "s1").cloned().unwrap();
        assert!(started["content"].as_str().unwrap().contains(tool), "the start result names the listed tool: {started}");
        assert_eq!(listed["function"]["parameters"]["type"], "object");
        let reply = captured[2]["messages"].as_array().unwrap().iter().find(|m| m["tool_call_id"] == "s2").cloned().unwrap();
        assert!(reply["content"].as_str().unwrap().contains("pong"), "{reply}");
        let _ = crate::p15_mcp_skill::shared_manager().lock().unwrap_or_else(|e| e.into_inner()).stop("bridge-skill");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// B-1: 한 턴의 여러 도구 호출 중 `delegate_task` 를 중지하면, 아직 실행 못 한 나머지 도구 호출에도
    /// 짝 응답을 채워 이력이 깨지지 않고 중단 신호가 남지 않아 **다음 지시가 정상 실행된다**.
    #[tokio::test]
    async fn b1_stopped_delegate_leaves_a_paired_history_and_no_stale_abort() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        let _delegate_guard = crate::tools::tests::DELEGATE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        crate::tools::set_delegate_runner(None);
        RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("connect-b1-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("hello.txt"), "hi").unwrap();
        let two_calls = {
            let chunk1 = json!({
                "id": "1",
                "choices": [{ "index": 0, "delta": { "role": "assistant", "tool_calls": [
                    { "index": 0, "id": "d1", "type": "function",
                      "function": { "name": "delegate_task", "arguments": json!({ "title": "slow", "prompt": "take your time" }).to_string() } },
                    { "index": 1, "id": "r1", "type": "function",
                      "function": { "name": "read_file", "arguments": json!({ "path": "hello.txt" }).to_string() } }
                ] } }]
            });
            let chunk2 = json!({ "id": "1", "choices": [{ "index": 0, "delta": {}, "finish_reason": "tool_calls" }] });
            format!("data: {chunk1}\n\ndata: {chunk2}\n\ndata: [DONE]\n\n")
        };
        let (base_url, reqs) = spawn_scripted_sse_server(vec![
            two_calls,
            format!("DELAY_MS:30000\n{}", sse_text_turn("late", "stop")), // 하위 에이전트의 느린 모델
            sse_text_turn("AFTER_STOP_OK", "stop"),                      // 중지 뒤 데몬이 받는 다음 지시
        ])
        .await;
        let sess_path = dir.join("daemon-session.json");
        let mut args = make_test_args(&dir, "delegate it", &base_url, json!({}));
        args.daemon = true;
        args.session = Some(sess_path.clone());
        let ctl = args.control_file.clone().unwrap();
        let inbox = ctl.with_extension("inbox");
        std::fs::create_dir_all(&inbox).unwrap();
        let reqs_d = reqs.clone();
        let (ctl_d, inbox_d) = (ctl.clone(), inbox.clone());
        let driver = tokio::spawn(async move {
            for _ in 0..600 {
                tokio::time::sleep(Duration::from_millis(25)).await;
                if reqs_d.lock().await.len() >= 2 {
                    tokio::time::sleep(Duration::from_millis(1_000)).await;
                    crate::control::write_abort(&ctl_d).unwrap();
                    break;
                }
            }
            // 중지 뒤 후속 지시 — 남은 중단 신호가 있으면 이 지시가 즉시 중단된다.
            tokio::time::sleep(Duration::from_millis(1_500)).await;
            let _ = std::fs::write(inbox_d.join("10-next.json"), r#"{"prompts":[{"text":"NextAfterStop","mode":"queue"}]}"#);
            for _ in 0..600 {
                tokio::time::sleep(Duration::from_millis(25)).await;
                if reqs_d.lock().await.len() >= 3 {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    let _ = std::fs::write(inbox_d.join("20-sd.json"), r#"{"shutdown":true}"#);
                    break;
                }
            }
        });
        tokio::time::timeout(Duration::from_secs(60), run_command(&args))
            .await
            .expect("run did not end")
            .unwrap();
        let _ = driver.await;
        let captured = reqs.lock().await;
        assert_eq!(captured.len(), 3, "the follow-up after Stop must reach the model (no stale abort)");
        let third = &captured[2]["messages"];
        let msgs = third.as_array().unwrap();
        let tool_ids: Vec<&str> = msgs
            .iter()
            .filter(|m| m["role"] == "tool")
            .filter_map(|m| m["tool_call_id"].as_str())
            .collect();
        assert!(tool_ids.contains(&"d1") && tool_ids.contains(&"r1"), "every tool call needs a reply: {third}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// plan/08 P-8: 포그라운드 위임은 호출한 Tokio 워커를 점유하지 않고(워커 1개에서도 다른 태스크가
    /// 계속 돈다), 하위 에이전트가 모델을 기다리는 중 취소하면 즉시 실패 결과로 끝난다.
    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn p8_delegate_awaits_on_the_runtime_without_pinning_the_worker_and_cancels_promptly() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        let _delegate_guard = crate::tools::tests::DELEGATE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        crate::tools::set_delegate_runner(None);
        let dir = std::env::temp_dir().join(format!("connect-p8-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (base_url, reqs) =
            spawn_scripted_sse_server(vec![format!("DELAY_MS:30000\n{}", sse_text_turn("late", "stop"))]).await;
        let mut settings = Settings::default();
        settings.base_url = base_url;
        settings.model = "mock-model".into();
        settings.raw["parallelAgents"]["allowNonGit"] = json!(true); // 시험 폴더는 git 저장소가 아니다.

        let ticks = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let ticks_c = ticks.clone();
        let ticker = tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_millis(20)).await;
                ticks_c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
        });
        let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        let reqs_c = reqs.clone();
        let canceller = tokio::spawn(async move {
            for _ in 0..400 {
                tokio::time::sleep(Duration::from_millis(25)).await;
                if !reqs_c.lock().await.is_empty() {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(800)).await;
            let _ = cancel_tx.send(true);
            std::time::Instant::now()
        });
        let input = json!({ "title": "slow", "prompt": "take your time" });
        let out = tokio::time::timeout(
            Duration::from_secs(30),
            tools::dispatch_delegate_task_async(&input, &dir, Some(&settings), Some(cancel_rx)),
        )
        .await
        .expect("delegate must end after cancel");
        let ended = std::time::Instant::now();
        let cancelled_at = canceller.await.unwrap();
        ticker.abort();

        assert!(!reqs.lock().await.is_empty(), "the sub-agent must have called the model");
        assert!(ended.saturating_duration_since(cancelled_at) < Duration::from_secs(5), "cancel must end the delegate promptly");
        assert!(!out.ok, "a cancelled delegate is not a success: {}", out.message);
        assert!(
            ticks.load(std::sync::atomic::Ordering::SeqCst) >= 20,
            "the single runtime worker must stay free while the sub-agent waits (ticks={})",
            ticks.load(std::sync::atomic::Ordering::SeqCst)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// RC5-5(실행 QA 5차): `/skill` · `/hooks` 는 이번 실행의 권한 모드(`--permission-mode` ·
    /// `--config`)를 따른다 — 기본 설정 파일을 다시 읽어 readOnly 를 놓치지 않는다.
    #[tokio::test]
    async fn rc5_5_slash_commands_honor_the_effective_permission_mode() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        let dir = std::env::temp_dir().join(format!("connect-rc5-5-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (base_url, reqs) = spawn_scripted_sse_server(vec![]).await;

        let mut args = make_test_args(&dir, "/skill add viaflag does things", &base_url, json!({}));
        args.permission_mode = Some("readOnly".into());
        run_command(&args).await.unwrap();
        let args = make_test_args(&dir, "/skill add viaconfig does things", &base_url, json!({ "permissionMode": "readOnly" }));
        run_command(&args).await.unwrap();
        assert!(
            crate::p6_stores::GeneratedSkillStore::load(&dir).entries.is_empty(),
            "readOnly (flag or --config) must refuse /skill add"
        );
        // 대조: 쓰기 모드면 기록된다.
        let args = make_test_args(&dir, "/skill add allowed does things", &base_url, json!({}));
        run_command(&args).await.unwrap();
        assert_eq!(crate::p6_stores::GeneratedSkillStore::load(&dir).entries.len(), 1);
        assert_eq!(reqs.lock().await.len(), 0);

        let v = CompletionVerifier::new(vec![]);
        let p = stub_provider();
        let mut undo = crate::undo::UndoManager::new(&dir);
        let mut ro = Settings::default();
        ro.permission_mode = crate::config::PermissionMode::ReadOnly;
        let r = run_workflow_with_settings("hooks", "fire SessionEnd", &dir, None, &v, &p, &mut undo, &ro).await;
        assert_eq!(r["kind"], "error", "{r}");
        RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// RC5-8(실행 QA 5차): `tool_search` 는 다른 도구의 스키마를 보여 줄 뿐이라 readOnly 에서도 허용된다.
    #[tokio::test]
    async fn rc5_8_tool_search_is_allowed_in_read_only_mode() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("connect-rc5-8-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (base_url, reqs) = spawn_scripted_sse_server(vec![
            sse_tool_turn("s1", "tool_search", json!({ "query": "excel" })),
            sse_text_turn("done", "stop"),
        ])
        .await;
        let args = make_test_args(
            &dir,
            "hello",
            &base_url,
            json!({ "model": "mock-8k", "contextTokens": 8192, "permissionMode": "readOnly" }),
        );
        run_command(&args).await.unwrap();
        let captured = reqs.lock().await;
        assert_eq!(captured.len(), 2);
        let msgs = captured[1]["messages"].as_array().unwrap();
        let tool_msg = msgs.iter().rev().find(|m| m["role"] == "tool").expect("tool result sent back");
        let content = tool_msg["content"].as_str().unwrap_or("");
        assert!(!content.contains("Permission denied"), "tool_search must not be refused in readOnly: {content}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// RC5-10(실행 QA 5차): Claude 호환 `SessionStart` · `Stop` 훅이 실제로 실행된다.
    #[tokio::test]
    async fn rc5_10_session_start_and_stop_hooks_actually_run() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
        let base = std::env::temp_dir().join(format!("connect-rc5-10-{}", uuid::Uuid::new_v4()));
        let ws = base.join("ws");
        let plugin = base.join("plugin");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(plugin.join("hooks")).unwrap();
        let touch = |name: &str| {
            if cfg!(windows) {
                format!("Set-Content -Path {name}.txt -Value x")
            } else {
                format!("touch {name}.txt")
            }
        };
        std::fs::write(
            plugin.join("hooks").join("hooks.json"),
            json!({ "hooks": {
                "SessionStart": [{ "hooks": [{ "type": "command", "command": touch("session_started") }] }],
                "Stop": [{ "hooks": [{ "type": "command", "command": touch("stopped") }] }],
            }})
            .to_string(),
        )
        .unwrap();
        let (base_url, _reqs) = spawn_scripted_sse_server(vec![sse_text_turn("hi", "stop")]).await;
        // 작업 폴더 밖의 플러그인(사용자 설정) — 승인 대상이 아니다.
        let args = make_test_args(
            &ws,
            "hello",
            &base_url,
            json!({ "integrations": { "plugins": { "paths": [plugin.to_string_lossy()] } } }),
        );
        run_command(&args).await.unwrap();
        assert!(ws.join("session_started.txt").exists(), "SessionStart hook must run at the start of a run");
        assert!(ws.join("stopped.txt").exists(), "Stop hook must run at the end of a run");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// RC5-6(실행 QA 5차): 도구를 하나도 실행하지 않은 `/plan-execute` 는 단계를 done 으로 표시하지
    /// 않고 실패로 끝난다. 도구를 실행했으면 예전처럼 done.
    #[tokio::test]
    async fn rc5_6_plan_execute_without_any_tool_call_is_not_marked_done() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("connect-rc5-6-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (base_url, _reqs) = spawn_scripted_sse_server(vec![
            sse_text_turn("1. create file\n2. verify file\n3. report", "stop"),
            sse_text_turn("I created the file and verified it.", "stop"),
        ])
        .await;
        let args = make_test_args(&dir, "/plan-execute make a file RC56MARK", &base_url, json!({}));
        run_command(&args).await.unwrap();
        let store = crate::plan::PlanStore::load(&dir);
        let plan = store.last().expect("plan persisted");
        assert!(!plan.phases.is_empty());
        assert!(plan.phases.iter().all(|p| p.status != "done"), "{:?}", plan.phases);
        assert!(RUN_FAILED.load(std::sync::atomic::Ordering::SeqCst), "a plan with zero tool calls must not end as success");
        RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);

        // 대조: 도구를 실제로 실행하면 done.
        let (base_url, _reqs) = spawn_scripted_sse_server(vec![
            sse_text_turn("1. look\n2. report", "stop"),
            sse_tool_turn("l1", "list_dir", json!({ "path": "." })),
            sse_text_turn("Listed and reported.", "stop"),
        ])
        .await;
        let args = make_test_args(&dir, "/plan-execute look at the folder", &base_url, json!({}));
        run_command(&args).await.unwrap();
        let store = crate::plan::PlanStore::load(&dir);
        let plan = store.last().expect("plan persisted");
        assert!(plan.phases.iter().all(|p| p.status == "done"), "{:?}", plan.phases);
        assert!(!RUN_FAILED.load(std::sync::atomic::Ordering::SeqCst));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// RC5-7(실행 QA 5차): `--phase-max-iterations` 가 실제로 계획의 턴 수를 제한한다.
    #[tokio::test]
    async fn rc5_7_phase_max_iterations_caps_the_plan_turns() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("connect-rc5-7-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (base_url, reqs) = spawn_scripted_sse_server(vec![
            sse_text_turn("1. only step", "stop"),
            sse_tool_turn("l1", "list_dir", json!({ "path": "." })),
            sse_tool_turn("l2", "glob", json!({ "pattern": "*" })),
            sse_text_turn("done", "stop"),
        ])
        .await;
        let mut args = make_test_args(&dir, "/plan-execute look around", &base_url, json!({}));
        args.phase_max_iterations = Some("1".into());
        run_command(&args).await.unwrap();
        // 분해 1회 + 계획 턴 1회 — 두 번째 턴은 상한(1 × 1단계)으로 막힌다.
        assert_eq!(reqs.lock().await.len(), 2);
        let store = crate::plan::PlanStore::load(&dir);
        let plan = store.last().expect("plan persisted");
        assert!(plan.phases.iter().all(|p| p.status == "failed"), "{:?}", plan.phases);
        RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 반복 한도에 닿으면 도구 없이 한 번 더 불러 진행 상황을 정리시키고, 그 뒤 멈춘다(stop_reason 은 그대로).
    #[tokio::test]
    async fn iteration_limit_runs_a_tool_less_wrap_up_turn() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("connect-wrapup-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (base_url, reqs) = spawn_scripted_sse_server(vec![
            sse_tool_turn("l1", "list_dir", json!({ "path": "." })),
            sse_tool_turn("l2", "glob", json!({ "pattern": "*" })),
            sse_text_turn("DONE: listed. REMAINING: report. NEXT: write the report.", "stop"),
        ])
        .await;
        let mut args = make_test_args(&dir, "look around and report", &base_url, json!({}));
        args.max_iterations = Some("2".into());
        run_command(&args).await.unwrap();
        let bodies = reqs.lock().await;
        assert_eq!(bodies.len(), 3, "two tool turns + one wrap-up turn");
        let last = &bodies[2];
        assert!(
            last.get("tools").map(|t| t.as_array().map(|a| a.is_empty()).unwrap_or(true)).unwrap_or(true),
            "the wrap-up request must not offer tools: {last}"
        );
        let msgs = last["messages"].as_array().unwrap();
        let tail = msgs.last().unwrap()["content"].as_str().unwrap_or("");
        assert!(tail.contains("[Iteration limit reached]"), "wrap-up instruction missing: {tail}");
        assert!(RUN_FAILED.load(std::sync::atomic::Ordering::SeqCst), "a limit stop is still an unfinished run");
        RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
        // N-1: 안내문은 요청에만 실리고 저장되지 않는다 — 요약(assistant)만 대화에 남는다.
        let store = crate::session::read_store(&dir.join("session.json"));
        let saved = store.to_string();
        assert!(!saved.contains("Iteration limit reached"), "the wrap-up instruction must not be persisted: {saved}");
        assert!(saved.contains("DONE: listed. REMAINING: report."), "the summary itself is kept: {saved}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// N-1: 이미 저장된 (1.2.23 이 남긴) 마무리 안내는 복원·제목·검색에서 숨긴다.
    #[test]
    fn stored_wrap_up_instruction_is_hidden_as_internal() {
        assert!(crate::session::is_internal_synthetic_prompt_for_tests(
            "[Iteration limit reached] This run used all 198 allowed model replies"
        ));
    }

    /// `runtime.wrapUpAtIterationLimit=false` 면 예전처럼 곧바로 멈춘다 — 추가 요청이 없다.
    #[tokio::test]
    async fn iteration_limit_wrap_up_can_be_turned_off() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("connect-wrapup-off-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (base_url, reqs) = spawn_scripted_sse_server(vec![
            sse_tool_turn("l1", "list_dir", json!({ "path": "." })),
            sse_tool_turn("l2", "glob", json!({ "pattern": "*" })),
            sse_text_turn("should never be requested", "stop"),
        ])
        .await;
        let mut args = make_test_args(&dir, "look around", &base_url, json!({ "runtime": { "wrapUpAtIterationLimit": false } }));
        args.max_iterations = Some("2".into());
        run_command(&args).await.unwrap();
        assert_eq!(reqs.lock().await.len(), 2);
        RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// RC5-11(실행 QA 5차): 충돌이 없는 `/undo --skip` 은 체크포인트를 버리지 않고 일반 Undo 처럼 되돌린다.
    #[tokio::test]
    async fn rc5_11_undo_skip_without_a_conflict_restores_instead_of_discarding() {
        let dir = std::env::temp_dir().join(format!("connect-rc5-11-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut undo = crate::undo::UndoManager::new(&dir);
        let id = undo.start_prompt();
        undo.record_before("u.txt");
        std::fs::write(dir.join("u.txt"), "made by the model").unwrap();
        undo.record_after("u.txt");
        undo.commit(&id);
        let v = CompletionVerifier::new(vec![]);
        let p = stub_provider();
        let r = run_workflow_with_settings("undo", "--skip", &dir, None, &v, &p, &mut undo, &Settings::default()).await;
        assert_eq!(r["ok"], true, "{r}");
        assert!(!dir.join("u.txt").exists(), "the file written by the turn must be undone: {r}");
        let m = r["message"].as_str().unwrap_or("");
        assert!(!m.contains("건너뛰었습니다"), "nothing was skipped: {m}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 잠긴 파일 때문에 막힌 되돌리기는 `/undo --skip` 으로 건너뛴다 — 앞 실행의 되돌리기가 다시 열린다.
    #[tokio::test]
    async fn undo_skip_gets_past_a_checkpoint_whose_file_cannot_be_written() {
        let dir = std::env::temp_dir().join(format!("connect-undo-skip-locked-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut undo = crate::undo::UndoManager::new(&dir);
        for (name, before, after) in [("x.txt", "x0", "x1"), ("b.txt", "b0", "b1")] {
            std::fs::write(dir.join(name), before).unwrap();
            let id = undo.start_prompt();
            undo.record_before(name);
            std::fs::write(dir.join(name), after).unwrap();
            undo.record_after(name);
            undo.commit(&id);
        }
        let set_readonly = |on: bool| {
            let mut perm = std::fs::metadata(dir.join("b.txt")).unwrap().permissions();
            perm.set_readonly(on);
            std::fs::set_permissions(dir.join("b.txt"), perm).unwrap();
        };
        let (v, p, settings) = (CompletionVerifier::new(vec![]), stub_provider(), Settings::default());
        set_readonly(true);
        let blocked = run_workflow_with_settings("undo", "", &dir, None, &v, &p, &mut undo, &settings).await;
        assert_eq!(blocked["ok"], false, "{blocked}");
        let message = blocked["message"].as_str().unwrap_or("");
        assert!(message.contains("/undo --skip") && !message.contains("--force"), "{blocked}");
        let skipped = run_workflow_with_settings("undo", "--skip", &dir, None, &v, &p, &mut undo, &settings).await;
        assert_eq!((skipped["ok"].as_bool(), skipped["skipped"].as_bool()), (Some(true), Some(true)), "{skipped}");
        assert!(skipped["notice"].as_str().unwrap_or("").contains("b.txt"), "{skipped}");
        let earlier = run_workflow_with_settings("undo", "", &dir, None, &v, &p, &mut undo, &settings).await;
        assert_eq!(earlier["ok"], true, "{earlier}");
        let read = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap();
        assert_eq!((read("x.txt"), read("b.txt")), ("x0".to_string(), "b1".to_string()));
        set_readonly(false);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 일부 파일만 잠겼어도 `/undo --skip` 한 번으로 넘어간다 — 나머지는 되돌리고, 잠긴 파일은 기록에서 뺀다.
    #[tokio::test]
    async fn undo_skip_passes_a_partly_locked_checkpoint_in_one_step() {
        let dir = std::env::temp_dir().join(format!("connect-undo-skip-part-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut undo = crate::undo::UndoManager::new(&dir);
        for turn in [vec![("x.txt", "x0", "x1"), ("c.txt", "c0", "c1")], vec![("a.txt", "a0", "a1"), ("b.txt", "b0", "b1")]] {
            for (name, before, _) in &turn {
                std::fs::write(dir.join(name), before).unwrap();
            }
            let id = undo.start_prompt();
            for (name, _, after) in &turn {
                undo.record_before(name);
                std::fs::write(dir.join(name), after).unwrap();
                undo.record_after(name);
            }
            undo.commit(&id);
        }
        let set_readonly = |on: bool| {
            let mut perm = std::fs::metadata(dir.join("b.txt")).unwrap().permissions();
            perm.set_readonly(on);
            std::fs::set_permissions(dir.join("b.txt"), perm).unwrap();
        };
        let (v, p, settings) = (CompletionVerifier::new(vec![]), stub_provider(), Settings::default());
        set_readonly(true);
        let skipped = run_workflow_with_settings("undo", "--skip", &dir, None, &v, &p, &mut undo, &settings).await;
        assert_eq!((&skipped["skipped"], &skipped["restored"]), (&json!(true), &json!(["a.txt"])), "{skipped}");
        assert!(skipped["notice"].as_str().unwrap_or("").contains("b.txt"), "{skipped}");
        // 잠긴 것이 없으면 건너뛰었다고 말하지 않는다 — c 는 이미 원래 내용이라 되돌릴 것이 없을 뿐이다.
        std::fs::write(dir.join("c.txt"), "c0").unwrap();
        let earlier = run_workflow_with_settings("undo", "--skip", &dir, None, &v, &p, &mut undo, &settings).await;
        assert_eq!((&earlier["skipped"], &earlier["restored"]), (&json!(false), &json!(["x.txt"])), "{earlier}");
        let read = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap();
        assert_eq!([read("x.txt"), read("a.txt"), read("b.txt"), read("c.txt")], ["x0", "a0", "b1", "c0"]);
        set_readonly(false);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// L4: 중단된 실행 뒤의 `/undo --skip` 도 보호 안내부터 알린다 — 그 전 실행의 충돌한 변경을 말없이 버리지 않는다.
    #[tokio::test]
    async fn undo_skip_after_a_stopped_run_tells_the_protection_note_first() {
        let dir = std::env::temp_dir().join(format!("connect-undo-skip-note-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut undo = crate::undo::UndoManager::new(&dir);
        std::fs::write(dir.join("x.txt"), "x0").unwrap();
        let id = undo.start_prompt();
        undo.record_before("x.txt");
        std::fs::write(dir.join("x.txt"), "x1").unwrap();
        undo.record_after("x.txt");
        undo.commit(&id);
        std::fs::write(dir.join("x.txt"), "edited by the user").unwrap();
        undo.start_prompt();
        undo.mark_aborted_if_unchanged("stopped");
        undo.drop_last_checkpoint();
        let (v, p, settings) = (CompletionVerifier::new(vec![]), stub_provider(), Settings::default());
        let first = run_workflow_with_settings("undo", "--skip", &dir, None, &v, &p, &mut undo, &settings).await;
        assert_eq!((&first["ok"], &first["abortedTurnGuard"]), (&json!(false), &json!(true)), "{first}");
        assert_eq!(undo.next_undo().map(|c| c.id.clone()), Some(id), "앞 실행의 기록은 남는다");
        let second = run_workflow_with_settings("undo", "--skip", &dir, None, &v, &p, &mut undo, &settings).await;
        assert_eq!((&second["ok"], &second["skipped"]), (&json!(true), &json!(true)), "{second}");
        assert!(undo.next_undo().is_none());
        assert_eq!(std::fs::read_to_string(dir.join("x.txt")).unwrap(), "edited by the user");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn static_system_prompt_is_prompt_independent_and_reminders_attach_to_user_turn() {
        let dir = std::env::temp_dir().join(format!("connect-static-sys-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let settings = Settings::default();
        let args = make_test_args(&dir, "p1", "http://127.0.0.1:1/v1", json!({}));
        let s1 = build_static_system_prompt(&dir, &settings, &args);
        let s2 = build_static_system_prompt(&dir, &settings, &args);
        assert_eq!(s1, s2, "static system prompt must stay byte-identical across turns");

        let rems = vec!["[SecondBrain] note about main.rs".to_string()];
        let with_rem = attach_turn_reminders_to_user_prompt("fix bug in main.rs", &rems);
        assert!(with_rem.starts_with("<system-reminder>\n[SecondBrain]"));
        assert!(with_rem.ends_with("fix bug in main.rs"));

        let without_rem = attach_turn_reminders_to_user_prompt("plain prompt", &[]);
        assert_eq!(without_rem, "plain prompt");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn parallel_readonly_tool_batch_runs_and_preserves_call_order() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        RUN_FAILED.store(false, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("connect-par-batch-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "ALPHA_CONTENT\n").unwrap();
        std::fs::write(dir.join("b.txt"), "BETA_CONTENT\n").unwrap();
        std::fs::write(dir.join("c.txt"), "GAMMA_CONTENT\n").unwrap();

        // 1턴에 읽기 전용 도구 3개를 동시에 호출 → 병렬 실행 후 a, b, c 순서로 tool 결과 전달 확인.
        let multi_read_turn = format!(
            "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
            json!({
                "choices": [{
                    "delta": {
                        "tool_calls": [
                            { "index": 0, "id": "tc_a", "type": "function", "function": { "name": "read_file", "arguments": "{\"path\":\"a.txt\"}" } },
                            { "index": 1, "id": "tc_b", "type": "function", "function": { "name": "read_file", "arguments": "{\"path\":\"b.txt\"}" } },
                            { "index": 2, "id": "tc_c", "type": "function", "function": { "name": "read_file", "arguments": "{\"path\":\"c.txt\"}" } }
                        ]
                    },
                    "finish_reason": Value::Null
                }]
            }),
            json!({ "choices": [{ "delta": {}, "finish_reason": "tool_calls" }] })
        );
        let (base_url, reqs) = spawn_scripted_sse_server(vec![
            multi_read_turn,
            sse_text_turn("all three read in order", "stop"),
        ])
        .await;
        let args = make_test_args(&dir, "read a, b, c", &base_url, json!({}));
        run_command(&args).await.unwrap();
        let captured = reqs.lock().await;
        assert_eq!(captured.len(), 2);
        let second_msgs = captured[1]["messages"].as_array().unwrap();
        let tool_ids: Vec<&str> = second_msgs
            .iter()
            .filter(|m| m["role"] == "tool")
            .filter_map(|m| m["tool_call_id"].as_str())
            .collect();
        assert_eq!(tool_ids, vec!["tc_a", "tc_b", "tc_c"], "parallel batch must preserve deterministic order");
        let tool_bodies: Vec<&str> = second_msgs
            .iter()
            .filter(|m| m["role"] == "tool")
            .filter_map(|m| m["content"].as_str())
            .collect();
        assert!(tool_bodies[0].contains("ALPHA_CONTENT"));
        assert!(tool_bodies[1].contains("BETA_CONTENT"));
        assert!(tool_bodies[2].contains("GAMMA_CONTENT"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fill_missing_aborted_tool_responses_closes_all_dangling_tool_calls() {
        let tool_calls = vec![
            ToolCall { id: "tc_1".into(), name: "read_file".into(), input: json!({}) },
            ToolCall { id: "tc_2".into(), name: "grep".into(), input: json!({}) },
            ToolCall { id: "tc_3".into(), name: "glob".into(), input: json!({}) },
        ];
        let mut history = vec![
            json!({ "role": "user", "content": "check" }),
            json!({
                "role": "assistant",
                "content": Value::Null,
                "tool_calls": [
                    { "id": "tc_1", "type": "function", "function": { "name": "read_file", "arguments": "{}" } },
                    { "id": "tc_2", "type": "function", "function": { "name": "grep", "arguments": "{}" } },
                    { "id": "tc_3", "type": "function", "function": { "name": "glob", "arguments": "{}" } },
                ]
            }),
            json!({ "role": "tool", "tool_call_id": "tc_1", "content": "{\"ok\":true}" }),
        ];
        fill_missing_aborted_tool_responses(&mut history, &tool_calls, "aborted by user");
        let ids: Vec<&str> = history
            .iter()
            .filter(|m| m["role"] == "tool")
            .filter_map(|m| m["tool_call_id"].as_str())
            .collect();
        assert_eq!(ids, vec!["tc_1", "tc_2", "tc_3"]);
        assert!(history.last().unwrap()["content"].as_str().unwrap().contains("aborted"));
    }

    #[tokio::test]
    async fn replace_session_history_keeps_session_read_cache_coherent() {
        let dir = std::env::temp_dir().join(format!("connect-sess-cache-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let sess = dir.join("session.json");
        let mut cursor = 0usize;
        let h1 = vec![
            json!({ "role": "system", "content": "sys" }),
            json!({ "role": "user", "content": "msg1" }),
            json!({ "role": "assistant", "content": "ans1" }),
        ];
        save_history_delta(&sess, "r1", &h1, &mut cursor, Some(&dir)).await.unwrap();
        let compacted = vec![
            json!({ "role": "system", "content": "sys" }),
            json!({ "role": "user", "content": "[summary]" }),
        ];
        replace_session_history(&sess, "r1", &compacted, &mut cursor, Some(&dir)).await.unwrap();
        let mut h2 = compacted.clone();
        h2.push(json!({ "role": "assistant", "content": "after compact" }));
        save_history_delta(&sess, "r1", &h2, &mut cursor, Some(&dir)).await.unwrap();
        let loaded = load_history(&sess);
        assert_eq!(loaded.len(), 2, "must not resurrect pre-compaction messages: {loaded:?}");
        assert_eq!(loaded[0]["content"], "[summary]");
        assert_eq!(loaded[1]["content"], "after compact");

        // 원본 확장용 미러는 방금 저장한 활성 대화와 같다.
        let read = |p: &Path| serde_json::from_str::<Value>(&std::fs::read_to_string(p).unwrap()).unwrap();
        let mirror = crate::session::original_session_file(&dir.to_string_lossy());
        let (m, saved) = (read(&mirror), read(&sess));
        let conv = &saved["conversations"][0];
        for key in ["id", "createdAt", "updatedAt", "messages"] {
            assert_eq!(m[key], conv[key], "{key}");
        }
        assert_eq!(m["workspaceRoot"], json!(dir.to_string_lossy()));

        // 저장과 저장 사이에 다른 프로세스가 제목을 바꿨다 — 들고 있던 내용으로 덮지 않는다.
        let mut edited = saved.clone();
        edited["conversations"][0]["title"] = json!("renamed elsewhere");
        std::fs::write(&sess, edited.to_string()).unwrap();
        h2.push(json!({ "role": "user", "content": "next" }));
        save_history_delta(&sess, "r1", &h2, &mut cursor, Some(&dir)).await.unwrap();
        let after = read(&sess);
        assert_eq!(after["conversations"][0]["title"], "renamed elsewhere");
        assert_eq!(after["conversations"][0]["messages"].as_array().unwrap().len(), 3);
        let _ = std::fs::remove_file(&mirror);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn tool_search_fixed_bridge_invokes_hidden_tool_without_mutating_schema() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        let dir = std::env::temp_dir().join(format!("connect-ac-bridge-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (base_url, reqs) = spawn_scripted_sse_server(vec![
            sse_tool_turn(
                "b1",
                "tool_search",
                json!({ "call": "skill_lookup", "arguments": { "query": "nonexistent" } }),
            ),
            sse_text_turn("bridge ok", "stop"),
        ])
        .await;
        let args = make_test_args(
            &dir,
            "use hidden skill lookup",
            &base_url,
            json!({
                "engine": "openai-compat",
                "model": "mock-8k",
                "contextTokens": 8192
            }),
        );
        run_command(&args).await.unwrap();
        let captured = reqs.lock().await;
        assert_eq!(captured.len(), 2);
        // 루트 tools 스키마가 변이되지 않아야 KV-캐시가 보존된다.
        assert_eq!(captured[0]["tools"], captured[1]["tools"], "fixed bridge call must not mutate tools_schema");
        let tool_msg = captured[1]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["role"] == "tool" && m["tool_call_id"] == "b1")
            .expect("tool result for b1");
        assert!(
            tool_msg["content"].as_str().unwrap_or("").contains("total"),
            "bridged skill_lookup result must be returned: {:?}",
            tool_msg["content"]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn conditional_paths_skill_excluded_from_system_prompt_and_injected_once_on_read() {
        let _guard = AGENT_RUN_MUTEX.lock().await;
        let dir = std::env::temp_dir().join(format!("connect-ac-pathskill-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(crate::storage::root(&dir).join("skills").join("rs-guard")).unwrap();
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            crate::storage::root(&dir).join("skills").join("rs-guard").join("SKILL.md"),
            "---\nname: rs-guard\ndescription: Rust specific rules\npaths:\n  - \"src/**/*.rs\"\n---\nALWAYS_USE_THISERROR_RULE",
        )
        .unwrap();
        std::fs::write(dir.join("src").join("lib.rs"), "pub fn hi() {}\n").unwrap();

        let (base_url, reqs) = spawn_scripted_sse_server(vec![
            sse_tool_turn("r1", "read_file", json!({ "path": "src/lib.rs" })),
            sse_text_turn("checked", "stop"),
        ])
        .await;
        let args = make_test_args(
            &dir,
            "inspect lib.rs",
            &base_url,
            json!({ "engine": "openai-compat", "model": "mock-m" }),
        );
        run_command(&args).await.unwrap();
        let captured = reqs.lock().await;
        assert_eq!(captured.len(), 2);
        let sys_content = captured[0]["messages"][0]["content"].as_str().unwrap_or("");
        assert!(!sys_content.contains("rs-guard"), "paths-scoped skill must not pollute static system prompt");
        let tool_msg = captured[1]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["role"] == "tool" && m["tool_call_id"] == "r1")
            .expect("tool result for r1");
        assert!(
            tool_msg["content"].as_str().unwrap_or("").contains("ALWAYS_USE_THISERROR_RULE"),
            "matching file tool must lazily inject conditional skill body: {:?}",
            tool_msg["content"]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod qa35_history_tests {
    use super::*;

    #[test]
    fn a_failed_request_stays_in_history_without_stacking_user_turns() {
        let mut history = vec![
            json!({ "role": "system", "content": "s" }),
            json!({ "role": "user", "content": "원래 요청" }),
        ];
        note_unanswered_request(&mut history, "", "HTTP 500");
        assert_eq!(history.len(), 3);
        assert_eq!(history[1]["content"], "원래 요청");
        assert_eq!(history[2]["role"], "assistant");
        assert!(history[2]["content"].as_str().unwrap().contains("HTTP 500"));
        // 이미 답이 달린 이력에는 아무것도 더하지 않는다.
        note_unanswered_request(&mut history, "", "again");
        assert_eq!(history.len(), 3);
    }

    #[test]
    fn the_summary_card_is_closed_for_success_failure_and_cancel() {
        let secs = Duration::from_secs(3);
        assert_eq!(compact_summary_closing(true, false, secs)["event"]["status"], "done");
        let cancelled = compact_summary_closing(false, true, secs);
        assert_eq!(cancelled["event"]["status"], "failed");
        let title = cancelled["event"]["title"].as_str().unwrap();
        assert!(title.contains("취소") || title.contains("cancelled"), "{title}");
        let failed = compact_summary_closing(false, false, secs);
        let title = failed["event"]["title"].as_str().unwrap();
        assert!(title.contains("실패") || title.contains("failed"), "{title}");
    }

    #[tokio::test]
    async fn a_run_mode_network_request_with_nobody_to_answer_is_refused_at_once() {
        let dir = std::env::temp_dir().join(format!("cc-qa35-net-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut settings = Settings::default();
        settings.mode = crate::config::RunMode::Run;
        // plan/42 D-5: 기본 RUN 은 네트워크를 묻지 않는다 — 확인을 켠 사용자(`run.confirmCritical`)에게만 이 계약이 적용된다.
        settings.raw["run"] = json!({ "confirmCritical": true });
        settings.default_action = "deny".into();
        let mut renderer = WebviewRenderer::new(&settings, &None);
        let tc = ToolCall { id: "n1".into(), name: "web_fetch".into(), input: json!({ "url": "https://example.com" }) };
        let mut trust = crate::trust::TrustStore::load(&dir);
        let mut allow = false;
        let mut queue = crate::p16_admission::PromptQueue::new();
        let (cancel_tx, _rx) = tokio::sync::watch::channel(false);
        let started = std::time::Instant::now();
        let decision = tokio::time::timeout(
            Duration::from_secs(5),
            check_permission(
                &mut renderer, &dir.join("control.json"), &settings, &tc, &tc.input, &mut trust, &mut allow, &dir,
                false, false, true, &Some("network".into()), false, &mut queue, &cancel_tx,
            ),
        )
        .await
        .expect("must not wait for an answer nobody can give")
        .unwrap();
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(matches!(decision, PermissionDecision::PolicyDenied(_) | PermissionDecision::Unanswered(_) | PermissionDecision::Denied), "{decision:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_announced_snapshot_card_is_always_closed() {
        let fast = Duration::from_millis(20);
        assert!(undo_snapshot_closing(false, fast).is_none());
        let closing = undo_snapshot_closing(true, fast).expect("announced card must be closed even when fast");
        assert_eq!(closing["event"]["status"], "done");
        assert_eq!(closing["event"]["updateKey"], "undo-snapshot");
        assert!(undo_snapshot_closing(false, Duration::from_secs(3)).is_some());
    }

    /// E-1(plan/09): 영어 화면의 "Abort" 도, 한국어 화면의 "중단" 도 중단으로 읽는다. 진행·빈 답은 중단이 아니다.
    #[test]
    fn plan_confirmation_understands_both_languages() {
        for abort in ["중단", "Abort", "abort", " ABORT ", "cancel", "No", "취소"] {
            assert!(is_plan_abort_answer(abort), "{abort:?} must abort the plan");
        }
        for go in ["진행", "Proceed", "proceed", "", "yes"] {
            assert!(!is_plan_abort_answer(go), "{go:?} must not abort the plan");
        }
        let (proceed, abort) = plan_confirm_choices();
        assert!(!is_plan_abort_answer(&proceed), "the displayed Proceed label must not abort");
        assert!(is_plan_abort_answer(&abort), "the displayed Abort label must abort");
    }

    /// E-4(plan/09): 이어 쓰기 응답이 끊긴 줄을 처음부터 다시 써도, 내보내는 글의 합은 병합 결과와 같다.
    #[test]
    fn overlap_hold_streams_the_same_text_the_final_merge_keeps() {
        let acc = "The quick brown fox jumps over the lazy dog and keeps running far aw";
        let piece = "keeps running far away into the deep forest.";
        // 한 글자씩 도착해도, 한 번에 도착해도 같다.
        for chunk in [1usize, 3, 7, 1000] {
            let mut hold = OverlapHold::new(acc).expect("long enough to overlap");
            let mut out = String::new();
            let chars: Vec<char> = piece.chars().collect();
            for part in chars.chunks(chunk) {
                out.push_str(&hold.feed(&part.iter().collect::<String>()));
            }
            out.push_str(&hold.finish());
            let mut merged = acc.to_string();
            append_dedup_overlap(&mut merged, piece);
            assert_eq!(format!("{acc}{out}"), merged, "chunk={chunk}");
        }
    }

    /// 겹침이 없으면 한 글자도 잃지 않고, 첫 글자가 꼬리와 우연히 같아도 곧 풀린다.
    #[test]
    fn overlap_hold_passes_unrelated_text_through_untouched() {
        let acc = "Result: the build finished and all of the tests passed";
        for piece in ["Now let me look at the next file.", "Rest of it is fine", "t", ""] {
            let mut hold = OverlapHold::new(acc).unwrap();
            let mut out = hold.feed(piece);
            out.push_str(&hold.finish());
            assert_eq!(out, piece);
        }
        // 짧은 글에는 만들지도 않는다.
        assert!(OverlapHold::new("short").is_none());
        assert!(overlap_source(acc, true).is_none(), "a segment break means the merge inserts a blank line — no overlap");
    }

    #[test]
    fn a_waiting_card_appears_only_after_the_interval_and_closes_once() {
        let mut settings = Settings::default();
        settings.raw = json!({ "ui": { "waitHeartbeatIntervalMs": 100 } });
        let mut beat = WaitBeat::from_settings(&settings, "model-wait", "기다리는 중", "Waiting").expect("on by default");
        assert!(!beat.shown);
        std::thread::sleep(Duration::from_millis(120));
        let mut renderer = WebviewRenderer::new(&settings, &None);
        beat.tick(&mut renderer);
        assert!(beat.shown, "the card must open once the wait passes the interval");
        beat.activity(&mut renderer);
        assert!(!beat.shown, "activity closes the card");
        settings.raw = json!({ "ui": { "waitHeartbeat": false } });
        assert!(WaitBeat::from_settings(&settings, "model-wait", "a", "b").is_none(), "ui.waitHeartbeat=false turns it off");
    }

    #[test]
    fn words_before_a_tool_call_are_separated_but_continuations_are_not() {
        let (mut text, mut pending) = (String::from("확인하겠습니다."), true);
        break_segment(&mut text, &mut pending, "");
        assert!(pending, "빈 조각은 나눔을 쓰지 않는다");
        break_segment(&mut text, &mut pending, "add 함수");
        assert_eq!((text.as_str(), pending), ("확인하겠습니다.\n\n", false));
        break_segment(&mut text, &mut pending, "이어서");
        assert_eq!(text, "확인하겠습니다.\n\n");
    }

    #[test]
    fn broken_tool_arguments_get_a_plain_explanation() {
        let shown = friendly_run_error("provider stream truncated: invalid tool call arguments JSON for 'write_file': EOF");
        // 문구는 UI 언어를 따른다(42차 QA) — 어느 언어든 풀어 쓴 설명과 원문 사유가 함께 있어야 한다.
        assert!(shown.contains("올바른 JSON") || shown.contains("valid JSON"), "{shown}");
        assert!(shown.contains("invalid tool call arguments JSON for 'write_file'"), "{shown}");
        assert_eq!(friendly_run_error("HTTP 500"), "HTTP 500");
        // 첫 토큰 시간 초과는 이유·대화 크기·할 일을 말하고, 원문은 괄호에 남긴다.
        let slow = friendly_run_error("first token timeout after 1548000ms (server connected, prompt ~188238 tokens)");
        assert!(slow.contains("1548") && slow.contains("188,000") && slow.contains("/compact") && slow.contains("first token timeout"), "{slow}");
        let short = friendly_run_error("first token timeout after 60000ms (server connected, prompt ~900 tokens)");
        assert!(short.contains("60") && !short.contains("900 토큰") && !short.contains("900 tokens)."), "{short}");
        let hung = friendly_run_error("first token timeout after 300000ms (server connected, no data, prompt ~900 tokens)");
        assert!(hung.contains("300") && hung.contains("900") && !hung.contains("188"), "{hung}");
        let silent = friendly_run_error("first token timeout after 300000ms (no response headers)");
        assert!(silent.contains("300") && !silent.contains("/compact"), "{silent}");
    }

    #[test]
    fn approx_tokens_rounds_to_thousands() {
        let shown: Vec<String> = [0, 499, 500, 30_400, 188_238, 1_048_576].into_iter().map(approx_tokens).collect();
        assert_eq!(shown, ["0", "499", "1,000", "30,000", "188,000", "1,049,000"]);
    }

    /// 긴 대화의 대기 이름표는 첫 토큰 전까지만 쓴다 — 답을 쓰는 동안 "읽는 중" 이라고 하지 않는다.
    #[test]
    fn the_reading_label_is_only_used_until_the_first_activity() {
        let beat = |tokens, compacted| WaitBeat::from_settings(&Settings::default(), "model-wait", "기다리는 중", "Waiting").unwrap().reading_prompt(tokens, compacted);
        assert_eq!(beat(29_999, true).label_ko, "기다리는 중");
        assert!(beat(188_238, false).label_ko.contains("188,000"));
        let mut long = beat(188_238, true);
        assert!(long.label_ko.contains("압축") && long.label_en.contains("188,000"));
        long.activity(&mut WebviewRenderer::new(&Settings::default(), &None));
        assert_eq!((long.label_ko.as_str(), long.label_en.as_str()), ("기다리는 중", "Waiting"));
    }
}

/// 39차 QA BUG-001 — 승인 카드 메모가 모델에게 전달된다.
#[cfg(test)]
mod permission_note_tests {
    use super::*;
    use crate::p16_admission::{InteractionAnswer, InteractionKind};

    fn answer(reason: Option<&str>) -> InteractionAnswer {
        InteractionAnswer {
            kind: InteractionKind::Permission,
            approved: Some(true),
            answer: None,
            remember_for_run: None,
            remember: None,
            reason: reason.map(str::to_string),
        }
    }

    #[test]
    fn blank_notes_are_ignored_and_real_notes_are_trimmed() {
        assert_eq!(permission_note_of(&answer(None)), None);
        assert_eq!(permission_note_of(&answer(Some("   "))), None);
        assert_eq!(permission_note_of(&answer(Some("  logs 폴더는 제외 \n"))).as_deref(), Some("logs 폴더는 제외"));
    }

    #[test]
    fn denied_result_carries_the_note_and_approved_notes_become_one_message() {
        assert_eq!(denied_tool_content(None), "Permission denied by user.");
        let denied = denied_tool_content(Some("rm 대신 휴지통으로 옮겨"));
        assert!(denied.starts_with("Permission denied by user."));
        assert!(denied.contains("rm 대신 휴지통으로 옮겨"));
        let msg = permission_notes_message(&[
            ("bash".to_string(), "logs 는 건드리지 마".to_string()),
            ("write_file".to_string(), "UTF-8 로".to_string()),
        ]);
        assert!(msg.starts_with(crate::session::PERMISSION_NOTE_PREFIX));
        assert!(msg.contains("- bash: logs 는 건드리지 마"));
        assert!(msg.contains("- write_file: UTF-8 로"));
    }
}

#[cfg(test)]
mod sub_agent_image_tests {
    use super::*;

    #[test]
    fn sub_agent_images_come_from_the_request_and_stay_inside_the_workspace() {
        let base = std::env::temp_dir().join(format!("cc-subimg-{}", uuid::Uuid::new_v4()));
        let ws = base.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(ws.join("in.png"), b"x").unwrap();
        std::fs::write(base.join("outside.png"), b"x").unwrap();
        let history = vec![
            json!({ "role": "user", "content": "[Attachment: C:/old/turn.png]" }),
            json!({ "role": "user", "content": "look [Attachment: C:/a/shot.png] [Attachment: C:/a/note.txt]" }),
            json!({ "role": "assistant", "content": null }),
        ];
        let input = json!({ "image_paths": ["in.png", "../outside.png", "missing.png"] });
        let got = sub_agent_images(&history, &input, &ws, &Settings::default());
        assert_eq!(rejected_image_paths(&history, &input, &ws, &Settings::default()), vec!["../outside.png".to_string(), "missing.png".to_string()]);
        assert_eq!(got.len(), 2, "{got:?}");
        assert_eq!(got[0], "C:/a/shot.png");
        assert!(got[1].ends_with("in.png"));
        let _ = std::fs::remove_dir_all(&base);
    }

    /// plan/41 Q-24: 요청 뒤에 엔진이 붙인 안내(승인 메모·문맥·화면 표지)가 있어도 사용자가 붙인 이미지는 남는다.
    #[test]
    fn engine_added_user_messages_do_not_hide_the_attached_image() {
        let ws = std::env::temp_dir();
        let history = vec![
            json!({ "role": "user", "content": "look [Attachment: C:/a/shot.png]" }),
            json!({ "role": "assistant", "content": null }),
            json!({ "role": "tool", "tool_call_id": "t", "content": "{}" }),
            json!({ "role": "user", "content": format!("[Context: src/a.rs]\nfn a(){{}}\n\n{}\n- bash: x", crate::session::PERMISSION_NOTE_PREFIX) }),
            json!({ "role": "user", "content": crate::desktop::image_store::marker("abc", 10, 10) }),
            json!({ "role": "user", "content": "<system-reminder>\nnote\n</system-reminder>" }),
        ];
        let got = sub_agent_images(&history, &json!({}), &ws, &Settings::default());
        assert_eq!(got, vec!["C:/a/shot.png".to_string()], "{got:?}");
        // 진짜 새 요청이 있으면 그쪽이 이긴다.
        let mut later = history.clone();
        later.push(json!({ "role": "user", "content": "now [Attachment: C:/b/new.png]" }));
        assert_eq!(sub_agent_images(&later, &json!({}), &ws, &Settings::default()), vec!["C:/b/new.png".to_string()]);
    }

    /// plan/41 Q-23: 이미지 서버가 만든 그림(`<저장소>/generated-images/`)은 작업 폴더 밖이어도 다시 보낼 수 있다.
    #[test]
    fn a_generated_image_can_be_sent_back_for_a_follow_up_edit() {
        let base = std::env::temp_dir().join(format!("cc-genimg-{}", uuid::Uuid::new_v4()));
        let ws = base.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let gen_dir = crate::storage::root(&ws).join("generated-images");
        std::fs::create_dir_all(&gen_dir).unwrap();
        let png = gen_dir.join("made.png");
        std::fs::write(&png, b"x").unwrap();
        let other = crate::storage::root(&ws).join("secrets-not-images.png");
        std::fs::write(&other, b"x").unwrap();
        let input = json!({ "image_paths": [png.to_string_lossy(), other.to_string_lossy()] });
        let got = sub_agent_images(&[], &input, &ws, &Settings::default());
        assert_eq!(got.len(), 1, "생성 이미지 폴더 밖의 저장소 파일은 여전히 거절: {got:?}");
        assert!(got[0].ends_with("made.png"));
        let _ = std::fs::remove_dir_all(crate::storage::root(&ws));
        let _ = std::fs::remove_dir_all(&base);
    }
}

#[cfg(test)]
mod catch_tool_panic_tests {
    use super::*;

    /// A-02: a panicking tool becomes an error result instead of unwinding the agent task.
    #[test]
    fn a_panicking_tool_becomes_an_error_outcome() {
        let out = catch_tool_panic("glob", || panic!("boom {}", 7));
        assert!(!out.ok);
        assert!(out.message.contains("glob panicked: boom 7"), "{}", out.message);
        let fine = catch_tool_panic("glob", || tools::ToolOutcome::ok("fine", json!({})));
        assert!(fine.ok);
    }
}

#[cfg(test)]
mod daemon_stamp_tests {
    use super::*;

    fn stamp(n: u128) -> DaemonReloadStamp {
        let f = (Some(n), n as u64);
        DaemonReloadStamp {
            config: f,
            hooks: f,
            shared_hooks: f,
            undo: f,
            trust: f,
            exec_trust: f,
            session: f,
            journal: f,
            run_history: f,
            mcp_revision: n as u64,
            sources: [f; 5],
        }
    }

    /// 37차 QA BUG-1210-001: 실행이 끝날 때 엔진 자신의 쓰기만 흡수하고, 실행 중 외부에서 바뀐
    /// 설정·훅·신뢰·MCP 는 다음 턴 비교에서 "바뀜"으로 남아야 한다.
    #[test]
    fn run_end_keeps_external_items_from_before_the_run() {
        let before = stamp(1);
        let after_run = stamp(2);
        let merged = before.with_own_writes_from(after_run.clone());
        for (own, name) in [
            (merged.undo, "undo"),
            (merged.session, "session"),
            (merged.journal, "journal"),
            (merged.run_history, "run_history"),
        ] {
            assert_eq!(own, after_run.session, "{name} 은 실행 끝 값이어야 한다");
        }
        for (ext, name) in [
            (merged.config, "config"),
            (merged.hooks, "hooks"),
            (merged.trust, "trust"),
            (merged.exec_trust, "exec_trust"),
        ] {
            assert_ne!(ext, after_run.config, "{name} 변경이 흡수되면 다음 실행에 적용되지 않는다");
        }
        assert_ne!(merged.mcp_revision, after_run.mcp_revision);
    }
}

#[cfg(test)]
mod status_command_tests {
    use super::*;

    #[test]
    fn status_shows_the_applied_values_without_secrets() {
        let mut settings = Settings::default();
        settings.model = "qwen_3.8".into();
        settings.base_url = "http://user:pw-secret@127.0.0.1:8000/v1?key=url-secret".into();
        settings.api_key = Some("sk-top-secret".into());
        let ws = std::env::temp_dir().join(format!("cc-status-{}", uuid::Uuid::new_v4()));
        let text = status_text_in(crate::config::Language::Ko, &ws, &settings, &ws.join("session.json"));
        assert!(text.contains("qwen_3.8") && text.contains("127.0.0.1:8000/v1") && text.contains("설정됨"), "{text}");
        for secret in ["pw-secret", "url-secret", "sk-top-secret"] {
            assert!(!text.contains(secret), "{text}");
        }
    }

    /// 39차 QA BUG-005 — 영문 UI 의 `/status` 에 한국어가 남지 않는다.
    #[test]
    fn status_follows_the_ui_language() {
        let mut settings = Settings::default();
        settings.model = "m".into();
        let ws = std::env::temp_dir().join(format!("cc-status-en-{}", uuid::Uuid::new_v4()));
        let text = status_text_in(crate::config::Language::En, &ws, &settings, &ws.join("session.json"));
        assert!(text.contains("Model: m") && text.contains("API key: not set"), "{text}");
        assert!(!text.chars().any(|c| ('\u{AC00}'..='\u{D7A3}').contains(&c)), "Korean left in: {text}");
    }
}

#[cfg(test)]
mod abort_watch_tests {
    #[test]
    fn a_wrong_mcp_tool_name_lists_the_real_ones() {
        let defs = vec![serde_json::json!({ "type": "function", "function": { "name": "mcp_s_probe" } })];
        let message = |called: &str| super::missing_mcp_tool(called, ["s", "my_srv"].into_iter(), &defs);
        assert_eq!(message("mcp__s__probe"), "unknown MCP tool 'mcp__s__probe'. Available MCP tools: mcp_s_probe");
        assert_eq!(message("mcp_my_srv_read"), "mcp server not ready: my_srv");
    }

    use super::*;

    #[test]
    fn a_skill_the_model_may_not_call_stays_hidden_from_it_but_runs_as_a_slash_command() {
        let dir = std::env::temp_dir().join(format!("cc-skill-cmd-{}", uuid::Uuid::new_v4()));
        let skill = dir.join(".claude").join("skills").join("zz-ship-it");
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(skill.join("SKILL.md"), "---\nname: zz-ship-it\ndisable-model-invocation: true\n---\nShip $1 now.").unwrap();
        let settings = Settings::default();

        let mut index = tools::build_active_skill_index(&dir, Some(&settings));
        assert!(!format_active_skills_catalog(index.list()).contains("zz-ship-it"));
        index.retain_model_invocable();
        assert!(!index.list().iter().any(|s| s.name == "zz-ship-it"));

        let (name, text) = expand_skill_command("/ZZ-ship-it prod", &dir, &settings).expect("slash command");
        assert_eq!(name, "zz-ship-it");
        assert!(text.starts_with("Base directory for this skill: ") && text.ends_with("Ship prod now."), "{text}");
        assert!(expand_skill_command("/status", &dir, &settings).is_none(), "내장 명령이 먼저다");
        assert!(expand_skill_command("/zz-none", &dir, &settings).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn leftover_stop_signals_are_removed_and_other_messages_stay() {
        let dir = std::env::temp_dir().join(format!("cc-leftover-{}", uuid::Uuid::new_v4()));
        let control_file = dir.join("control.json");
        let inbox = dir.join("control.inbox");
        std::fs::create_dir_all(&inbox).unwrap();
        std::fs::write(inbox.join("1.json"), r#"{"prompts":[{"text":" ","mode":"abort-redirect"}]}"#).unwrap();
        std::fs::write(inbox.join("2.json"), r#"{"prompts":[{"text":"next","mode":"queue"}]}"#).unwrap();
        std::fs::write(inbox.join("3.json"), r#"{"shutdown":true}"#).unwrap();

        let mut queue = crate::p16_admission::PromptQueue::default();
        assert!(!take_leftover_abort(&control_file, &mut queue), "빈 중지에는 이어 할 일이 없다");
        assert!(!inbox.join("1.json").exists(), "중지 신호는 꺼낸다");
        assert!(inbox.join("2.json").exists() && inbox.join("3.json").exists(), "나머지는 유휴 루프 몫");

        std::fs::write(inbox.join("4.json"), r#"{"prompts":[{"text":"instead","mode":"abort-redirect"}]}"#).unwrap();
        assert!(take_leftover_abort(&control_file, &mut queue));
        assert_eq!(queue.dequeue().unwrap().text, "instead");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn the_watch_cancels_on_a_stop_signal_and_stops_watching_when_dropped() {
        let dir = std::env::temp_dir().join(format!("cc-abortwatch-{}", uuid::Uuid::new_v4()));
        let control_file = dir.join("control.json");
        let inbox = dir.join("control.inbox");
        std::fs::create_dir_all(&inbox).unwrap();
        let signal = r#"{"prompts":[{"text":"stop","mode":"abort-redirect"}]}"#;

        let (tx, mut rx) = tokio::sync::watch::channel(false);
        let watch = AbortWatch::spawn(&control_file, &tx);
        std::fs::write(inbox.join("1.json"), signal).unwrap();
        tokio::time::timeout(Duration::from_secs(3), rx.wait_for(|v| *v)).await.expect("cancel").unwrap();
        drop(watch);

        std::fs::remove_file(inbox.join("1.json")).unwrap();
        tx.send(false).unwrap();
        drop(AbortWatch::spawn(&control_file, &tx));
        std::fs::write(inbox.join("2.json"), signal).unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!*tx.borrow(), "버린 감시는 더 이상 취소를 걸지 않는다");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn undo_tracked_tool_and_user_message_merge_work() {
        for alias in ["write_file", "writeFile", "edit", "editFile", "patchfile", "ast_grep_replace"] {
            assert!(super::is_undo_tracked_tool(alias), "{alias}");
        }
        assert!(!super::is_undo_tracked_tool("read_file"));
        // Q-17: ast_grep_replace 는 폴더·생략 경로로 여러 파일을 바꾼다 — 파일 단위 목록 대신 작업 폴더 스냅샷을 쓴다.
        assert!(super::undo_uses_workspace_snapshot("ast_grep_replace"));
        assert!(super::undo_target_paths("ast_grep_replace", &json!({ "paths": ["src"] })).is_empty());
        assert!(!super::undo_uses_workspace_snapshot("write_file"));
        assert_eq!(super::undo_target_paths("write_file", &json!({ "path": "a.txt" })), vec!["a.txt".to_string()]);

        let mut h = vec![json!({ "role": "user", "content": "first" })];
        super::push_or_merge_user_message(&mut h, "second".into());
        assert_eq!(h.len(), 1);
        assert_eq!(h[0]["content"], "first\n\nsecond");

        let mut multi = vec![json!({ "role": "user", "content": [{ "type": "text", "text": "hi" }] })];
        super::push_or_merge_user_message(&mut multi, "note".into());
        assert_eq!(multi.len(), 1);
        assert_eq!(multi[0]["content"].as_array().unwrap().len(), 2);
    }

    // ── plan_skydive P4-3: MCP 이미지 정책 ──
    fn policy_settings(raw: Value, base_url: &str) -> Settings {
        let mut s = Settings::default();
        s.raw = raw;
        s.base_url = base_url.to_string();
        s
    }

    #[test]
    fn pass_images_defaults_to_off() {
        let s = policy_settings(json!({}), "http://127.0.0.1:8000/v1");
        let p = super::mcp_image_policy(&s);
        assert!(p.limits.is_none() && p.withheld.is_none(), "설정이 없으면 예전 동작(이름만 omitted)");
        let off = policy_settings(json!({ "mcp": { "passImages": false } }), "http://127.0.0.1:8000/v1");
        assert!(super::mcp_image_policy(&off).limits.is_none());
        // 설정 편집기가 저장하는 이름도 같은 효과다.
        let editor = policy_settings(json!({ "integrations": { "mcp": { "passImages": true } } }), "http://127.0.0.1:8000/v1");
        assert!(super::mcp_image_policy(&editor).limits.is_some());
    }

    #[test]
    fn pass_images_on_a_local_server_passes_with_default_limits() {
        let s = policy_settings(json!({ "mcp": { "passImages": true } }), "http://127.0.0.1:8000/v1");
        let p = super::mcp_image_policy(&s);
        assert_eq!(p.limits, Some(crate::image_sniff::ImageLimits::default()));
        assert!(p.withheld.is_none());
    }

    #[test]
    fn remote_server_with_auto_vision_never_stores_the_image() {
        let s = policy_settings(json!({ "mcp": { "passImages": true } }), "https://api.example.com/v1");
        let p = super::mcp_image_policy(&s);
        assert!(p.limits.is_none() && p.withheld.is_some());
        let result = json!({ "content": [{ "type": "image", "mimeType": "image/png", "data": "QUJD" }] });
        let (data, images) = crate::mcp::bridge_result_data_with_images("t", &result, &p);
        assert!(images.is_empty(), "보관소에 넣을 이미지가 없다");
        assert!(data["omitted"][0].as_str().unwrap().contains("not sent: this server does not receive images"));
        // 사용자가 `visionInput: on` 으로 허용하면 원격이어도 통과한다.
        let on = policy_settings(json!({ "mcp": { "passImages": true }, "visionInput": "on" }), "https://api.example.com/v1");
        assert!(super::mcp_image_policy(&on).limits.is_some());
        let off = policy_settings(json!({ "mcp": { "passImages": true }, "visionInput": "off" }), "http://127.0.0.1:8000/v1");
        assert!(super::mcp_image_policy(&off).withheld.is_some());
    }

    // ── plan_skydive P0: 도구 이미지 → 표지 ──
    fn fake_image(tag: &str) -> tools::ToolImage {
        tools::ToolImage { mime: "image/png", b64: tag.to_string(), width: 4, height: 2, kind: crate::desktop::image_store::MarkerKind::Screenshot }
    }

    /// 한 턴의 흐름: assistant(tool_calls 2) + tool 2 → 표지 병합.
    fn one_turn(history: &mut Vec<Value>, tag: &str, calls: usize) {
        let ids: Vec<String> = (0..calls).map(|i| format!("{tag}{i}")).collect();
        history.push(json!({
            "role": "assistant", "content": null,
            "tool_calls": ids.iter().map(|id| json!({"id": id, "type": "function",
                "function": {"name": "desktop_screenshot", "arguments": "{}"}})).collect::<Vec<_>>()
        }));
        let mut deferred: Vec<String> = Vec::new();
        for id in &ids {
            history.push(json!({"role": "tool", "tool_call_id": id, "content": "{\"ok\":true}"}));
            super::stage_tool_images(vec![fake_image(id)], &mut deferred);
        }
        super::push_or_merge_user_message(history, deferred.join("\n\n"));
        crate::desktop::image_store::retire_older_markers(history, 1);
    }

    #[test]
    fn tool_images_become_one_marker_each_in_deferred_context() {
        let mut deferred: Vec<String> = Vec::new();
        super::stage_tool_images(vec![fake_image("a"), fake_image("b")], &mut deferred);
        assert_eq!(deferred.len(), 2);
        for d in &deferred {
            assert_eq!(crate::desktop::image_store::live_ids(d).len(), 1);
        }
        super::stage_tool_images(Vec::new(), &mut deferred);
        assert_eq!(deferred.len(), 2, "이미지가 없으면 아무것도 붙지 않는다");
    }

    #[test]
    fn marker_message_comes_after_all_tool_results() {
        let mut h = vec![json!({"role": "user", "content": "look"})];
        one_turn(&mut h, "t", 2);
        let n = h.len();
        assert_eq!(h[n - 1]["role"], "user");
        assert_eq!(h[n - 2]["role"], "tool");
        assert_eq!(h[n - 3]["role"], "tool");
        assert_eq!(h[n - 4]["role"], "assistant");
    }

    #[test]
    fn new_run_retires_all_previous_markers() {
        let dir = std::env::temp_dir().join(format!("cc-skydive-run-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("session.json");
        let marker = crate::desktop::image_store::marker("ffeeddccbbaa", 4, 2);
        let store = json!({ "active": "c1", "conversations": [{
            "id": "c1", "createdAt": "1", "updatedAt": "2",
            "messages": [ { "role": "user", "content": "look" }, { "role": "user", "content": marker } ]
        }] });
        std::fs::write(&file, store.to_string()).unwrap();
        // 모델 컨텍스트(load_history)에는 표지가 남아 있고, 새 실행 진입에서 모두 생략된다.
        let mut h = super::load_history(&file);
        assert_eq!(crate::desktop::image_store::live_count(h[1]["content"].as_str().unwrap()), 1);
        assert_eq!(crate::desktop::image_store::retire_older_markers(&mut h, 0), 1);
        assert_eq!(h[1]["content"], crate::desktop::image_store::RETIRED);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_latest_marker_stays_live_across_turns() {
        let mut h = vec![json!({"role": "user", "content": "look"})];
        one_turn(&mut h, "a", 1);
        one_turn(&mut h, "b", 1);
        let live: usize = h
            .iter()
            .filter(|m| m["role"] == "user")
            .filter_map(|m| m["content"].as_str())
            .map(crate::desktop::image_store::live_count)
            .sum();
        assert_eq!(live, 1);
    }
}

#[cfg(test)]
mod about_to_run_tests {
    use super::*;
    use crate::p16_admission::{PromptQueue, QueuedPromptMode};

    #[test]
    fn stopping_an_approval_drops_the_waiting_prompts_but_keeps_the_new_instruction() {
        let mut queue = PromptQueue::default();
        queue.enqueue_ids("original", QueuedPromptMode::Queue, None, false, Vec::new());
        queue.enqueue_ids("follow-up", QueuedPromptMode::Queue, None, false, Vec::new());
        let held = about_to_run(&queue);
        // 승인 카드가 떠 있는 동안 온 "중지하고 다시 지시".
        queue.enqueue_front_ids("new", QueuedPromptMode::Queue, None, false, Vec::new());
        queue.take_matching(|p| held.contains(&p.id));
        assert_eq!(queue.pending().iter().map(|p| p.text.as_str()).collect::<Vec<_>>(), ["new"]);
    }
}

#[cfg(test)]
mod plan35_tests {
    use super::*;

    /// MA-02: `bash git status` 가 카드 없이 된다고 네트워크 도구까지 되는 것은 아니다 — 네트워크 확인(`run.confirmCritical`)을 켠 RUN 에서.
    /// plan/42 D-5: 기본 RUN 은 예전 AUTO 와 같아 하위 에이전트의 네트워크 도구도 막지 않는다.
    #[test]
    fn a_sub_agent_checks_each_call_not_only_the_shell() {
        let cwd = std::env::temp_dir();
        let mut settings = Settings::default();
        settings.mode = crate::config::RunMode::Run;
        assert!(shell_runs_without_a_card(&settings, &cwd));
        let url = json!({ "url": "https://example.com" });
        assert!(!sub_agent_refused(&settings, &cwd, true, "network", "web_fetch", &url), "default RUN allows network");
        settings.raw["run"] = json!({ "confirmCritical": true });
        assert!(sub_agent_refused(&settings, &cwd, true, "network", "web_fetch", &url));
        settings.mode = crate::config::RunMode::Auto;
        assert!(!sub_agent_refused(&settings, &cwd, true, "network", "web_fetch", &url));
        assert!(sub_agent_refused(&settings, &cwd, false, "network", "web_fetch", &url), "never looser than before");
        for name in ["worker_task_stop", "worker_task_output", "background_cancel", "brain_write", "image_generate"] {
            assert!(disabled_in_sub_agent(name), "{name}");
        }
    }
}

/// plan/42 D-2 — 화면 전송 동의의 지름길은 `--yes`·`dangerFullAccess`·AUTO 일 때만 묻지 않는다.
#[cfg(test)]
mod screen_consent_shortcut_tests {
    use super::*;

    #[test]
    fn only_yes_danger_full_access_and_auto_skip_the_screen_consent_question() {
        let ask = |mode: crate::config::RunMode, permission: crate::config::PermissionMode, yes: bool| {
            let mut settings = Settings::default();
            settings.mode = mode;
            settings.permission_mode = permission;
            let mut state = crate::desktop::RunState::default();
            let decision = screen_consent_shortcut(&mut state, &settings, yes);
            (decision.is_none(), state.screen_consented)
        };
        use crate::config::{PermissionMode::*, RunMode::*};
        assert_eq!(ask(Run, WorkspaceWrite, false), (true, false), "RUN asks once");
        assert_eq!(ask(Edit, WorkspaceWrite, false), (true, false));
        assert_eq!(ask(Auto, WorkspaceWrite, false), (false, true), "AUTO does not ask");
        assert_eq!(ask(Run, WorkspaceWrite, true), (false, true), "--yes");
        assert_eq!(ask(Run, DangerFullAccess, false), (false, true), "dangerFullAccess");
    }
}

/// plan_skydive P1 — 화면 동의와 `desktop_screenshot` 실행 경로.
#[cfg(test)]
mod desktop_tool_tests {
    use super::*;
    use crate::config::PermissionMode;
    use std::path::PathBuf;

    /// `CONNECT_DESKTOP_FAKE` 는 프로세스 전역이라 이 모듈의 시험은 한 번에 하나씩 돈다.
    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    struct Fixture {
        dir: PathBuf,
        control_file: PathBuf,
        settings: Settings,
        renderer: WebviewRenderer,
        queue: crate::p16_admission::PromptQueue,
        cancel_tx: tokio::sync::watch::Sender<bool>,
        cancel_rx: tokio::sync::watch::Receiver<bool>,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("connect-desktop-tool-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            let mut settings = Settings::default();
            settings.permission_mode = PermissionMode::WorkspaceWrite;
            settings.interactive_control_timeout_ms = 60;
            let renderer = WebviewRenderer::new_capturing(&settings);
            let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
            Fixture {
                control_file: dir.join("control.json"),
                dir,
                settings,
                renderer,
                queue: crate::p16_admission::PromptQueue::new(),
                cancel_tx,
                cancel_rx,
            }
        }

        fn ctx(&mut self, yes: bool, host_control: bool) -> DesktopCallCtx<'_> {
            DesktopCallCtx {
                renderer: &mut self.renderer,
                control_file: &self.control_file,
                settings: &self.settings,
                terminal: false,
                yes,
                host_control,
                queue: &mut self.queue,
                cancel_tx: &self.cancel_tx,
                cancel_rx: self.cancel_rx.clone(),
            }
        }

        fn events(&self) -> Vec<String> {
            self.renderer
                .captured
                .clone()
                .unwrap_or_default()
                .iter()
                .map(|m| m.to_string())
                .collect()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn count(events: &[String], needle: &str) -> usize {
        events.iter().filter(|e| e.contains(needle)).count()
    }

    #[test]
    fn a_hook_block_names_the_tools_the_model_actually_has() {
        let def = |name: &str| serde_json::json!({ "function": { "name": name } });
        let shown = [def("read_file"), def("tool_search")];
        let hidden = [def("mcp_context-mode_ctx_execute")];
        let reason = "context-mode: 170280-byte file, over the one-read limit. Run mcp__plugin_context-mode_context-mode__ctx_execute(language, code)";
        let block = |input, catalog: &[serde_json::Value]| super::hook_block_for_call(reason, "read_file", &input, &shown, catalog);

        let msg = block(serde_json::json!({ "path": "a.rs" }), &hidden);
        assert!(msg.contains("mcp_context-mode_ctx_execute(language") && !msg.contains("mcp__plugin"), "{msg}");
        assert!(msg.contains("call=\"mcp_context-mode_ctx_execute\"") && msg.contains("offset"), "{msg}");

        // 이 실행에 없는 도구는 없다고 알리고, 나눠 읽는 호출에는 읽기 안내를 붙이지 않는다.
        let msg = block(serde_json::json!({ "path": "a.rs", "offset": 1, "limit": 50 }), &[]);
        assert!(msg.contains("mcp__plugin_context-mode_context-mode__ctx_execute"), "{msg}");
        assert_eq!(msg.lines().count(), 2, "{msg}");

        // 목록에 보이면 이름만 바꾼다. 이름이 없는 사유는 그대로다.
        let both = [def("mcp_context-mode_ctx_execute")];
        let visible = super::hook_block_for_call(reason, "bash", &serde_json::json!({}), &both, &both);
        assert_eq!(visible.lines().count(), 1, "{visible}");
        let plain = super::hook_block_for_call("no", "bash", &serde_json::json!({}), &shown, &[]);
        assert_eq!(plain, super::hook_block_message("no"));
    }

    /// 크기 때문에 막힌 통째 읽기만 안내로 보인다 — 진짜 차단을 "나눠 읽기" 로 가리면 안 된다.
    #[test]
    fn only_a_size_blocked_whole_read_is_shown_as_guidance() {
        let whole = serde_json::json!({ "path": "PLAN.md" });
        let notice = |reason: &str, tool: &str, input: &serde_json::Value| super::oversized_read_notice(reason, tool, input);
        let size = "context-mode: 73685-byte file, over the one-read limit. Run ctx_execute(language, code)";
        for reason in [size, "16384 byte limit", "file is 80KB (limit 32KB)", "File too large to read at once"] {
            assert!(notice(reason, "read_file", &whole).is_some_and(|n| n.contains("PLAN.md")), "{reason}");
        }
        for reason in ["secrets are off limits", "too many reads: the number of calls is over the limit", "blocked: binary file with NUL bytes", "no"] {
            assert_eq!(notice(reason, "read_file", &whole), None, "{reason}");
        }
        assert_eq!(notice(size, "write_file", &whole), None);
        assert_eq!(notice(size, "bash", &serde_json::json!({ "command": "cat PLAN.md" })), None);
        assert_eq!(notice(size, "read_file", &serde_json::json!({ "path": "PLAN.md", "offset": 1, "limit": 50 })), None);
    }

    #[test]
    fn sub_agent_tools_never_include_desktop() {
        assert!(disabled_in_sub_agent("desktop_screenshot"));
        assert!(disabled_in_sub_agent("desktop_act"));
        assert!(!disabled_in_sub_agent("read_file"));
    }

    #[test]
    fn a_cut_answer_raises_the_output_limit_only_where_it_may() {
        assert_eq!(escalated_output_limit(8_192, false, false), Some(16_384));
        assert_eq!(escalated_output_limit(8_192, true, false), None, "사용자가 고정한 값은 올리지 않는다");
        assert_eq!(escalated_output_limit(64_000, true, true), Some(64_000), "8K 로 시작했으면 설정값까지");
        assert_eq!(escalated_output_limit(4_000, true, true), None);
        assert_eq!(escalated_output_limit(40_000, false, false), None);
    }

    #[test]
    fn overload_errors_are_told_apart_from_other_failures() {
        for yes in ["HTTP 429 Too Many Requests", "HTTP 503 Service Unavailable", "529 overloaded", "rate limit reached", "Overloaded"] {
            assert!(is_overload_error(yes), "{yes}");
        }
        for yes in ["provider 429: slow down", "provider 529 (overloaded_error): busy"] {
            assert!(is_overload_error(yes), "{yes}");
        }
        // plan/45 F-04: 문장 속 숫자는 상태 코드가 아니다.
        for no in ["provider 400: this request has 15429 tokens", "limit is 503 tokens per message", "HTTP 400 bad request", "connection reset by peer", "provider stream truncated: connection closed"] {
            assert!(!is_overload_error(no), "{no}");
        }
    }

    /// L1: 작은 창에 맞춰 자른 시스템 지시는 전체가 들어가는 창으로 돌아오면 되살아난다. 같은 창에서는 다시 건드리지 않는다.
    #[test]
    fn a_system_message_cut_for_a_small_window_comes_back_in_a_larger_one() {
        let compactor = build_compactor(&Settings::default(), 20_000, None);
        let full = "Rule: keep going.\n".repeat(1_000);
        let mut history = vec![json!({ "role": "system", "content": full }), json!({ "role": "user", "content": "hi" })];
        let system = |history: &[Value]| history[0]["content"].as_str().unwrap().to_string();
        assert!(!fit_system_message(&mut history, Some(&full), &compactor, 128_000));
        assert_eq!(system(&history), full);
        assert!(!fit_system_message(&mut history, Some(&full), &compactor, 4_096));
        let cut = system(&history);
        assert!(cut.ends_with(SYSTEM_CUT_MARK) && cut.len() < full.len() / 2, "{}", cut.len());
        assert!(!fit_system_message(&mut history, Some(&full), &compactor, 4_096));
        assert!(!fit_system_message(&mut history, None, &compactor, 128_000), "전체를 모르면 그대로 둔다");
        assert_eq!(system(&history), cut);
        assert!(fit_system_message(&mut history, Some(&full), &compactor, 128_000));
        assert_eq!(system(&history), full);
        assert_eq!(history.len(), 2);
    }

    #[test]
    fn a_changed_system_prompt_is_told_as_only_what_changed() {
        let before = "You are an agent.\n\nMode: run\n\nRule A\nmore\n\nRule B";
        assert_eq!(system_prompt_delta(before, before), None);
        let delta = system_prompt_delta(before, "You are an agent.\n\nMode: plan\n\nRule B\n\nRule C").unwrap();
        assert!(delta.contains("Mode: plan") && delta.contains("Rule C"), "{delta}");
        assert!(!delta.contains("You are an agent.") && !delta.contains("Rule B"), "그대로인 문단은 보내지 않는다: {delta}");
        assert!(delta.contains("- Mode: run") && delta.contains("- Rule A"), "{delta}");
    }

    #[test]
    fn tools_used_or_found_earlier_in_a_conversation_are_restored() {
        let history = vec![
            json!({ "role": "assistant", "tool_calls": [ { "id": "1", "function": { "name": "tool_search", "arguments": "{}" } }, { "id": "2", "function": { "name": "mcp_a_b", "arguments": "{}" } } ] }),
            json!({ "role": "tool", "tool_call_id": "1", "content": "{\"matches\":[{\"name\":\"skill_lookup\"}]}" }),
            json!({ "role": "tool", "tool_call_id": "2", "content": "{\"matches\":[{\"name\":\"not_from_search\"}]}" }),
        ];
        let mut found: Vec<String> = discovered_tools_in(&history).into_iter().collect();
        found.sort();
        assert_eq!(found, vec!["mcp_a_b", "skill_lookup"]);
    }

    #[test]
    fn mcp_schemas_keep_their_order_and_wording_until_the_arguments_change() {
        let def = |name: &str, desc: &str, params: &str| json!({ "type": "function", "function": { "name": name, "description": desc, "parameters": { "type": params } } });
        let mut seen = std::collections::HashMap::new();
        let mut first = vec![def("b", "B", "object"), def("a", "A", "object")];
        freeze_tool_schemas(&mut seen, &mut first);
        assert_eq!(first[0]["function"]["name"], "a");
        let mut again = vec![def("a", "A changed", "object"), def("b", "B new args", "string")];
        freeze_tool_schemas(&mut seen, &mut again);
        assert_eq!(again[0], first[0], "설명만 바뀌면 처음 것을 쓴다");
        assert_eq!(again[1]["function"]["description"], "B new args");
        assert_ne!(names_digest(first.iter().map(Value::to_string)), names_digest(again.iter().map(Value::to_string)));
    }

    #[test]
    fn schema_cache_key_changes_when_desktop_toggles() {
        let off = tools_schema_key(1, 8192, 0, false, 0, 0);
        let on = tools_schema_key(1, 8192, 0, false, 0, 1);
        assert_ne!(off, on);
    }

    #[test]
    fn desktop_tools_hidden_unless_enabled_and_vision_possible() {
        let mut s = Settings::default();
        let vis = tools::VisibilityMode::Full;
        assert!(crate::desktop::definitions(&s, 65_536, vis, false, true).is_empty(), "off by default");
        s.raw["desktop"] = json!({ "enabled": true });
        let on = crate::desktop::definitions(&s, 65_536, vis, false, true);
        // 플랫폼·비전 설정에 따라 비어 있을 수 있다 — 보이는 경우는 화면 읽기 둘(스크린샷·지켜보기)과 입력뿐이다.
        assert!(on.len() <= 3);
        assert!(crate::desktop::definitions(&s, 4_096, vis, false, true).is_empty(), "small window hides it");
    }

    #[tokio::test]
    async fn screen_consent_asks_once_per_run() {
        let mut fx = Fixture::new();
        let mut state = crate::desktop::RunState::default();
        crate::control::write_permission_decision(&fx.control_file, "req-1", true, "", false, false).unwrap();
        let first = {
            let mut ctx = fx.ctx(false, true);
            ask_screen_consent_card(&mut ctx, &mut state, "req-1", Duration::from_millis(500)).await
        };
        assert_eq!(first, PermissionDecision::Allowed);
        assert!(state.screen_consented);
        // 같은 실행의 두 번째 호출은 묻지 않는다.
        let second = {
            let mut ctx = fx.ctx(false, true);
            ensure_screen_consent(&mut ctx, &mut state, Duration::from_millis(50)).await
        };
        assert_eq!(second, PermissionDecision::Allowed);
        let events = fx.events();
        assert_eq!(count(&events, "\"permissionRequest\""), 1, "{events:?}");
        let request = events.iter().find(|e| e.contains("\"permissionRequest\"")).unwrap();
        assert!(request.contains("\"cannotRemember\":true"), "{request}");
        assert!(request.contains("desktop_screenshot"), "{request}");
    }

    #[tokio::test]
    async fn screen_consent_denied_without_host_control() {
        let mut fx = Fixture::new();
        let mut state = crate::desktop::RunState::default();
        let decision = {
            let mut ctx = fx.ctx(false, false);
            ensure_screen_consent(&mut ctx, &mut state, Duration::from_millis(50)).await
        };
        assert_eq!(decision, PermissionDecision::Unanswered("nobody"));
        assert!(!state.screen_consented);
        assert_eq!(count(&fx.events(), "\"permissionRequest\""), 0);
    }

    #[tokio::test]
    async fn screen_consent_denied_card_answer_keeps_it_unconsented() {
        let mut fx = Fixture::new();
        let mut state = crate::desktop::RunState::default();
        crate::control::write_permission_decision(&fx.control_file, "req-2", false, "no", false, false).unwrap();
        let decision = {
            let mut ctx = fx.ctx(false, true);
            ask_screen_consent_card(&mut ctx, &mut state, "req-2", Duration::from_millis(500)).await
        };
        assert_eq!(decision, PermissionDecision::Denied);
        assert!(!state.screen_consented);
    }

    #[tokio::test]
    async fn screen_consent_timeout_is_unanswered() {
        let mut fx = Fixture::new();
        let mut state = crate::desktop::RunState::default();
        let decision = {
            let mut ctx = fx.ctx(false, true);
            ask_screen_consent_card(&mut ctx, &mut state, "req-3", Duration::from_millis(60)).await
        };
        assert_eq!(decision, PermissionDecision::Unanswered("timeout"));
        assert!(!state.screen_consented);
    }

    #[tokio::test]
    async fn screen_consent_never_writes_trust() {
        let mut fx = Fixture::new();
        let mut state = crate::desktop::RunState::default();
        // "항상 허용" 으로 답해도 신뢰 규칙은 만들어지지 않는다 — 동의는 이번 실행에만 산다.
        crate::control::write_permission_decision(&fx.control_file, "req-4", true, "", true, true).unwrap();
        {
            let mut ctx = fx.ctx(false, true);
            let d = ask_screen_consent_card(&mut ctx, &mut state, "req-4", Duration::from_millis(500)).await;
            assert_eq!(d, PermissionDecision::Allowed);
        }
        assert!(!fx.dir.join("trust.json").exists());
        let trust = crate::trust::TrustStore::load(&fx.dir);
        let probe = ToolCall { id: "t".into(), name: "desktop_screenshot".into(), input: json!({}) };
        let _ = probe;
        assert_eq!(std::fs::read_dir(&fx.dir).unwrap().count(), 1, "only the control file may exist");
        drop(trust);
    }

    #[tokio::test]
    async fn screen_consent_skipped_with_yes_or_danger_full_access() {
        let mut fx = Fixture::new();
        let mut state = crate::desktop::RunState::default();
        let decision = {
            let mut ctx = fx.ctx(true, true);
            ensure_screen_consent(&mut ctx, &mut state, Duration::from_millis(50)).await
        };
        assert_eq!(decision, PermissionDecision::Allowed);
        assert!(state.screen_consented);

        let mut fx = Fixture::new();
        fx.settings.permission_mode = PermissionMode::DangerFullAccess;
        let mut state = crate::desktop::RunState::default();
        let decision = {
            let mut ctx = fx.ctx(false, true);
            ensure_screen_consent(&mut ctx, &mut state, Duration::from_millis(50)).await
        };
        assert_eq!(decision, PermissionDecision::Allowed);
        assert_eq!(count(&fx.events(), "\"permissionRequest\""), 0);
    }

    /// 데스크톱 입력 시험의 공통 준비 — 가짜 드라이버·호스트 환경 변수·설정.
    struct ActEnv {
        script: PathBuf,
    }

    impl ActEnv {
        fn new(fx: &mut Fixture) -> Self {
            fx.settings.raw["desktop"] = json!({ "enabled": true });
            fx.settings.base_url = "http://127.0.0.1:8000/v1".into();
            let script = fx.dir.join("fake.json");
            std::fs::write(
                &script,
                r#"{"display":{"primary":[0,0,64,32]},"frames":[{"color":[10,10,10]}],
                    "frames_after_input":[{"color":[200,10,10]}],
                    "windows":[{"hwnd":2,"pid":4242,"exe":"notepad.exe","title":"Untitled","rect":[0,0,64,32]}],
                    "foreground":[{"at":0,"value":2}]}"#,
            )
            .unwrap();
            std::env::set_var("CONNECT_DESKTOP_FAKE", &script);
            std::env::set_var(crate::desktop::HOST_ENV, "1");
            std::env::remove_var(crate::desktop::BRIDGE_ENV);
            ActEnv { script }
        }

        /// 입력 호출(`Display`·`Capture`·`Cursor` 제외)의 `op` 이름들.
        fn input_ops(&self) -> Vec<String> {
            let mut log = self.script.as_os_str().to_owned();
            log.push(".calls.jsonl");
            std::fs::read_to_string(PathBuf::from(log))
                .unwrap_or_default()
                .lines()
                .filter_map(|l| serde_json::from_str::<Value>(l).ok())
                .filter_map(|v| v["op"].as_str().map(str::to_string))
                .filter(|op| !matches!(op.as_str(), "display" | "capture" | "cursor"))
                .collect()
        }
    }

    impl Drop for ActEnv {
        fn drop(&mut self) {
            std::env::remove_var("CONNECT_DESKTOP_FAKE");
            std::env::remove_var(crate::desktop::HOST_ENV);
        }
    }

    fn force_card_id(id: &str) {
        *FORCED_CARD_ID.lock().unwrap_or_else(|e| e.into_inner()) = Some(id.to_string());
    }

    fn done(run: DesktopRun) -> tools::ToolOutcome {
        match run {
            DesktopRun::Done(outcome) => outcome,
            DesktopRun::Aborted => panic!("aborted"),
        }
    }

    /// 가짜 훅 입력이 섞인 입력 시나리오 — 카드 없이 돌도록 AUTO 로 둔다. 타이핑은 가짜 시각 130ms 부터 15ms 간격이다.
    fn hook_env(fx: &mut Fixture, extra: &str) -> ActEnv {
        let env = ActEnv::new(fx);
        fx.settings.mode = crate::config::RunMode::Auto;
        std::fs::write(
            &env.script,
            format!(
                r#"{{"display":{{"primary":[0,0,64,32]}},"frames":[{{"color":[10,10,10]}}],
                    "windows":[{{"hwnd":2,"pid":4242,"exe":"notepad.exe","title":"Untitled","rect":[0,0,64,32]}}],
                    "foreground":[{{"at":0,"value":2}}],{extra}}}"#
            ),
        )
        .unwrap();
        env
    }

    fn typed(env: &ActEnv) -> usize {
        env.input_ops().iter().filter(|o| *o == "type").count()
    }

    #[tokio::test]
    async fn double_escape_mid_typing_stops_the_run_and_blocks_a_late_call() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut fx = Fixture::new();
        let env = hook_env(&mut fx, r#""hook":[{"at_ms":170,"kind":"esc"},{"at_ms":175,"kind":"esc"}]"#);
        let input: Value = serde_json::from_str(CLICK_TYPE).unwrap();
        let mut state = crate::desktop::RunState::default();
        let run = desktop_act(fx.ctx(true, true), &mut state, &input, true).await;
        assert!(matches!(run, DesktopRun::Aborted), "비상 정지는 실행을 중지한다");
        let sent = typed(&env);
        assert!((1..11).contains(&sent), "타이핑 도중에 멈춘다: {sent}");
        assert!(crate::control::has_pending_abort(&fx.control_file), "중지 요청이 남아야 호출자가 실행을 끝낸다");
        let before = env.input_ops().len();
        let late = desktop_act(fx.ctx(true, true), &mut state, &input, true).await;
        assert!(matches!(late, DesktopRun::Aborted), "같은 실행의 늦은 호출은 거절");
        assert_eq!(env.input_ops().len(), before, "늦은 호출은 아무것도 보내지 않는다");
    }

    #[tokio::test]
    async fn one_escape_mid_typing_stops_only_that_batch() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut fx = Fixture::new();
        let env = hook_env(&mut fx, r#""hook":[{"at_ms":170,"kind":"esc"}]"#);
        let input: Value = serde_json::from_str(CLICK_TYPE).unwrap();
        let mut state = crate::desktop::RunState::default();
        let outcome = done(desktop_act(fx.ctx(true, true), &mut state, &input, true).await);
        assert_eq!(outcome.result["stopped"], "user-took-over", "{}", outcome.result);
        assert!((1..11).contains(&typed(&env)));
        assert!(!crate::control::has_pending_abort(&fx.control_file), "한 번은 실행을 끊지 않는다");
    }

    #[tokio::test]
    async fn without_the_emergency_stop_watcher_nothing_is_sent() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut fx = Fixture::new();
        let env = hook_env(&mut fx, r#""hook_install_fails":true"#);
        let input: Value = serde_json::from_str(CLICK_TYPE).unwrap();
        let mut state = crate::desktop::RunState::default();
        let outcome = done(desktop_act(fx.ctx(true, true), &mut state, &input, true).await);
        assert_eq!(outcome.result["stopped"], "hooks-unavailable", "{}", outcome.result);
        assert!(env.input_ops().is_empty());
        assert!(state.monitor.is_none());
    }

    #[tokio::test]
    async fn lost_hooks_stop_the_run() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut fx = Fixture::new();
        let env = hook_env(&mut fx, r#""hook":[{"at_ms":170,"kind":"lost"}]"#);
        let input: Value = serde_json::from_str(CLICK_TYPE).unwrap();
        let mut state = crate::desktop::RunState::default();
        let run = desktop_act(fx.ctx(true, true), &mut state, &input, true).await;
        assert!(matches!(run, DesktopRun::Aborted));
        assert!(typed(&env) < 11);
    }

    const CLICK_TYPE: &str = r#"{"steps":[
        {"action":"click","x":500,"y":500,"effect":"none"},
        {"action":"type","text":"secret-text","effect":"none"}]}"#;

    #[tokio::test]
    async fn dry_run_setting_plans_everything_and_sends_nothing_even_in_auto() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut fx = Fixture::new();
        let env = hook_env(&mut fx, r#""hook":[]"#);
        fx.settings.raw["desktop"]["executionMode"] = json!("dry-run");
        let input: Value = serde_json::from_str(CLICK_TYPE).unwrap();
        let mut state = crate::desktop::RunState::default();
        let outcome = done(desktop_act(fx.ctx(true, true), &mut state, &input, true).await);
        assert!(outcome.ok, "{}", outcome.message);
        assert_eq!(outcome.result["dryRun"], true);
        assert_eq!(outcome.result["ran"], 0);
        assert_eq!(outcome.result["simulated"], 2);
        assert_eq!(outcome.result["wouldNeedApproval"], true, "{}", outcome.result);
        assert_eq!(outcome.result["wouldSkipCardInAuto"], true);
        assert_eq!(outcome.result["steps"][1]["events"][0]["chars"], 11);
        assert!(!outcome.result.to_string().contains("secret-text"), "입력할 글은 결과에 없다");
        assert!(env.input_ops().is_empty(), "아무것도 보내지 않는다: {:?}", env.input_ops());
        assert!(state.monitor.is_none() && !state.session_started);
        let again = done(desktop_act(fx.ctx(true, true), &mut state, &input, true).await);
        assert_eq!(again.result["stopped"], "dry-run-loop");
        state.start_prompt();
        let next = done(desktop_act(fx.ctx(true, true), &mut state, &input, true).await);
        assert_eq!(next.result["dryRun"], true, "새 지시에서는 다시 시뮬레이션한다");
        assert!(next.ok);
    }

    #[tokio::test]
    async fn the_dry_run_argument_and_slash_flag_send_nothing_and_cannot_be_turned_off() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut fx = Fixture::new();
        let env = hook_env(&mut fx, r#""hook":[]"#);
        let mut input: Value = serde_json::from_str(CLICK_TYPE).unwrap();
        input["dry_run"] = json!(true);
        let mut state = crate::desktop::RunState::default();
        let outcome = done(desktop_act(fx.ctx(true, true), &mut state, &input, true).await);
        assert_eq!(outcome.result["dryRun"], true);
        input["dry_run"] = json!(false);
        state.start_prompt();
        state.force_dry_run = true;
        let forced = done(desktop_act(fx.ctx(true, true), &mut state, &input, true).await);
        assert_eq!(forced.result["dryRun"], true, "인자로는 끌 수 없다");
        assert!(env.input_ops().is_empty(), "{:?}", env.input_ops());
    }

    #[tokio::test]
    async fn marks_alone_are_drawn_without_a_card_or_any_input() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut fx = Fixture::new();
        let env = ActEnv::new(&mut fx);
        let input = json!({ "steps": [
            { "action": "label", "x": 500, "y": 500, "text": "여기", "effect": "none" },
            { "action": "box", "x": 100, "y": 100, "size": [200, 100], "effect": "none" }
        ]});
        let mut state = crate::desktop::RunState::default();
        let outcome = done(desktop_act(fx.ctx(false, true), &mut state, &input, true).await);
        assert!(outcome.ok, "{}", outcome.message);
        assert!(env.input_ops().is_empty(), "표시는 입력이 아니다: {:?}", env.input_ops());
        assert!(state.monitor.is_none() && !state.session_started);
        let events = fx.events();
        assert!(events.iter().any(|e| e.contains("desktopMark")), "{events:?}");
        assert!(!events.iter().any(|e| e.contains("permissionRequest")), "{events:?}");
    }

    /// 앞에는 Connect Code(입력 중), 뒤에는 버튼 하나가 있는 메모장.
    const NUMBER_SCREEN: &str = r#"{"display":{"primary":[0,0,640,320]},"frames":[{"color":[10,10,10]}],
        "frames_after_input":[{"color":[200,10,10]}],
        "windows":[{"hwnd":2,"pid":4242,"exe":"notepad.exe","title":"Untitled","rect":[0,0,640,320]},
                   {"hwnd":9,"pid":1,"exe":"connect-desktop.exe","title":"Connect Code","own":true}],
        "foreground":[{"at":0,"value":9}],
        "controls":[{"id":"b","rect":[100,100,80,30],"role":"button","name":"OK"}]}"#;

    fn clicks(env: &ActEnv) -> usize {
        env.input_ops().iter().filter(|o| *o == "click").count()
    }

    #[tokio::test]
    async fn numbers_are_shown_then_a_chosen_number_always_asks_before_clicking() {
        use crate::desktop::numbers::Command;
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut fx = Fixture::new();
        let env = ActEnv::new(&mut fx);
        std::fs::write(&env.script, NUMBER_SCREEN).unwrap();
        // 일반 버튼 정중앙 — 모델의 클릭이라면 `matters` 에서 카드를 건너뛰는 경우다.
        fx.settings.raw["desktop"] = json!({ "enabled": true, "askBefore": "matters" });
        let mut state = crate::desktop::RunState::default();
        let shown = desktop_numbers(fx.ctx(false, true), &mut state, Command::Show).await;
        assert!(shown.contains('1') && state.numbers.is_some(), "{shown}");
        assert!(fx.events().iter().any(|e| e.contains("desktopMark") && e.contains("20000")), "{:?}", fx.events());
        assert_eq!(clicks(&env), 0, "표시만으로는 누르지 않는다");

        let wrong = desktop_numbers(fx.ctx(false, true), &mut state, Command::Click(7)).await;
        assert!(state.numbers.is_some() && clicks(&env) == 0, "없는 번호는 추측하지 않는다: {wrong}");

        force_card_id("card-num");
        crate::control::write_permission_decision(&fx.control_file, "card-num", true, "", false, false).unwrap();
        let done = desktop_numbers(fx.ctx(false, true), &mut state, Command::Click(1)).await;
        assert!(fx.events().iter().any(|e| e.contains("permissionRequest")), "{:?}", fx.events());
        assert_eq!(clicks(&env), 1, "{done}");
        assert!(state.numbers.is_none() && state.user_click.is_none() && !state.screen_consented);
        let again = desktop_numbers(fx.ctx(false, true), &mut state, Command::Click(1)).await;
        assert_eq!(clicks(&env), 1, "번호는 한 번만: {again}");
    }

    #[tokio::test]
    async fn expired_numbers_and_unavailable_hosts_click_nothing() {
        use crate::desktop::numbers::Command;
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut fx = Fixture::new();
        let env = ActEnv::new(&mut fx);
        std::fs::write(&env.script, NUMBER_SCREEN).unwrap();
        let mut state = crate::desktop::RunState::default();
        desktop_numbers(fx.ctx(false, true), &mut state, Command::Show).await;
        let old = std::time::Instant::now().checked_sub(Duration::from_secs(30)).expect("부팅 30초 뒤");
        state.numbers.as_mut().unwrap().at = old;
        desktop_numbers(fx.ctx(false, true), &mut state, Command::Click(1)).await;
        assert!(state.numbers.is_none() && clicks(&env) == 0);
        // 조종할 수 없는 호스트(터미널 등)에서는 띄우지도 않는다.
        desktop_numbers(fx.ctx(false, false), &mut state, Command::Show).await;
        assert!(state.numbers.is_none());
    }

    /// `/numbers`·`/click` 의 답은 사용자가 읽는다 — 모델용 영어 설명을 그대로 내지 않는다.
    #[tokio::test]
    async fn number_command_replies_are_written_for_the_user() {
        use crate::desktop::numbers::Command;
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut fx = Fixture::new();
        let env = ActEnv::new(&mut fx);
        std::fs::write(&env.script, NUMBER_SCREEN).unwrap();
        let mut state = crate::desktop::RunState::default();
        desktop_numbers(fx.ctx(false, true), &mut state, Command::Show).await;
        force_card_id("card-declined");
        crate::control::write_permission_decision(&fx.control_file, "card-declined", false, "", false, false).unwrap();
        let declined = desktop_numbers(fx.ctx(false, true), &mut state, Command::Click(1)).await;
        assert_eq!(clicks(&env), 0);
        assert!(declined.contains('1') && !declined.contains("Nothing was sent"), "{declined}");

        let no_host = desktop_numbers(fx.ctx(false, false), &mut state, Command::Show).await;
        assert!(!no_host.contains("Desktop input needs"), "{no_host}");
        fx.settings.raw["desktop"] = json!({ "enabled": false });
        let off = desktop_numbers(fx.ctx(false, true), &mut state, Command::Show).await;
        assert!(off.contains("desktop.enabled"), "{off}");
    }

    #[tokio::test]
    async fn desktop_act_is_denied_while_not_exposed() {
        let mut fx = Fixture::new();
        let mut state = crate::desktop::RunState::default();
        let tc = ToolCall { id: "a".into(), name: "desktop_act".into(), input: json!({}) };
        let run = run_desktop_tool(fx.ctx(true, true), &mut state, &tc, &json!({})).await;
        let outcome = done(run);
        assert!(!outcome.ok && outcome.policy_denied.is_some());
    }

    #[tokio::test]
    async fn desktop_act_refuses_terminal_bridge_and_foreign_hosts() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut fx = Fixture::new();
        let env = ActEnv::new(&mut fx);
        let input: Value = serde_json::from_str(CLICK_TYPE).unwrap();
        let mut state = crate::desktop::RunState::default();
        // 터미널
        let mut ctx = fx.ctx(true, true);
        ctx.terminal = true;
        let o = done(DesktopRun::Done(match desktop_act(ctx, &mut state, &input, true).await {
            DesktopRun::Done(o) => o,
            DesktopRun::Aborted => panic!(),
        }));
        assert!(o.policy_denied.as_deref().unwrap_or("").contains("terminal"), "{}", o.message);
        // IDE 브리지
        std::env::set_var(crate::desktop::BRIDGE_ENV, "vscode");
        let o = done(desktop_act(fx.ctx(true, true), &mut state, &input, true).await);
        std::env::remove_var(crate::desktop::BRIDGE_ENV);
        assert!(o.policy_denied.as_deref().unwrap_or("").contains("IDE"), "{}", o.message);
        // 데스크톱 호스트가 아님
        std::env::remove_var(crate::desktop::HOST_ENV);
        let o = done(desktop_act(fx.ctx(true, true), &mut state, &input, true).await);
        assert!(o.policy_denied.as_deref().unwrap_or("").contains("desktop app"), "{}", o.message);
        assert!(env.input_ops().is_empty());
    }

    #[tokio::test]
    async fn desktop_act_runs_after_approval_and_never_returns_typed_text() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut fx = Fixture::new();
        let env = ActEnv::new(&mut fx);
        let input: Value = serde_json::from_str(CLICK_TYPE).unwrap();
        force_card_id("card-run");
        crate::control::write_permission_decision(&fx.control_file, "card-run", true, "", false, false).unwrap();
        let mut state = crate::desktop::RunState::default();
        let outcome = done(desktop_act(fx.ctx(true, true), &mut state, &input, true).await);
        assert!(outcome.ok, "{} {}", outcome.message, outcome.result);
        assert_eq!(outcome.result["ran"], 2);
        assert_eq!(outcome.result["screenChanged"], true);
        assert_eq!(outcome.result["typed"], json!([{ "step": 2, "chars": 11 }]));
        assert_eq!(outcome.images.len(), 1, "실행 뒤 화면이 따라온다");
        // 사람이 승인하려면 카드에는 글자가 보여야 한다 — 단 `desktop.steps` 한 곳에만. 그 밖에는 어디에도 없다.
        let events = fx.events();
        let other: Vec<&String> = events.iter().filter(|e| !e.contains("\"permissionRequest\"")).collect();
        let shown = format!("{} {} {:?}", outcome.message, outcome.result, other);
        assert!(!shown.contains("secret-text"), "입력한 글자는 결과·이벤트 어디에도 없다 — {shown}");
        let card = events.iter().find(|e| e.contains("\"permissionRequest\"")).expect("card");
        assert_eq!(card.matches("secret-text").count(), 1, "카드에도 desktop.steps 의 한 곳뿐이다 — {card}");
        let ops = env.input_ops();
        assert!(ops.iter().any(|o| o == "click"), "{ops:?}");
        assert!(ops.iter().filter(|o| *o == "type").count() == 11, "{ops:?}");
        // 화면 제어 표시와 긴급 중단 감시는 실행이 끝날 때까지 유지된다 — `Esc` 두 번만 실행을 끊는다.
        assert!(state.session_started, "표시는 실행이 끝날 때까지 유지한다(P4-4)");
        assert!(state.monitor.is_some(), "긴급 중단 감시도 유지한다");
        let sessions: Vec<String> = fx.events().into_iter().filter(|e| e.contains("\"desktopSession\"")).collect();
        assert_eq!(sessions.len(), 1, "끄는 것은 실행이 끝날 때다 — {sessions:?}");
        assert!(sessions[0].contains("\"active\":true"), "{sessions:?}");
    }

    /// D-07: 새 스크린샷을 못 만들면 이미지가 조용히 빠지지 않고 알린다. 비교도 못 했으니 "변화 없음"이라 말하지 않는다.
    #[tokio::test]
    async fn a_missing_new_screenshot_is_reported_and_not_called_no_change() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut fx = Fixture::new();
        let env = ActEnv::new(&mut fx);
        std::fs::write(
            &env.script,
            r#"{"display":{"primary":[0,0,64,32]},"frames":[{"color":[10,10,10]}],
                "capture_error_after_input":"the screen is locked",
                "windows":[{"hwnd":2,"pid":4242,"exe":"notepad.exe","title":"Untitled","rect":[0,0,64,32]}],
                "foreground":[{"at":0,"value":2}]}"#,
        )
        .unwrap();
        let input = json!({ "steps": [{ "action": "scroll", "dy": 3, "effect": "none" }] });
        let mut state = crate::desktop::RunState::default();
        let outcome = done(desktop_act(fx.ctx(true, true), &mut state, &input, true).await);
        assert!(outcome.ok, "{} {}", outcome.message, outcome.result);
        assert!(outcome.images.is_empty(), "새 화면을 못 만들었다");
        let notes = outcome.result["notes"].to_string();
        assert!(notes.contains("could not be captured"), "{notes}");
        let detail = outcome.result["detail"].as_str().unwrap_or("");
        assert!(!detail.contains("No visible change"), "비교하지 못했는데 변화 없음이라 말했다: {detail}");
        assert!(detail.contains("unknown"), "{detail}");
        assert_eq!(outcome.result["screenChanged"], false);
    }

    /// D-11②: 형식이 틀린 호출은 화면 전송 동의 카드를 띄우지 않는다.
    #[tokio::test]
    async fn an_invalid_batch_never_asks_for_screen_consent() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut fx = Fixture::new();
        let env = ActEnv::new(&mut fx);
        let mut state = crate::desktop::RunState::default();
        let outcome = done(desktop_act(fx.ctx(false, true), &mut state, &json!({ "steps": [] }), true).await);
        assert_eq!(outcome.result["stopped"], "invalid");
        assert!(fx.events().iter().all(|e| !e.contains("permissionRequest")), "동의 카드가 뜨면 안 된다: {:?}", fx.events());
        assert!(!state.screen_consented);
        assert!(env.input_ops().is_empty());
    }

    #[tokio::test]
    async fn desktop_act_denied_card_sends_nothing_and_passes_the_note() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut fx = Fixture::new();
        let env = ActEnv::new(&mut fx);
        let input: Value = serde_json::from_str(CLICK_TYPE).unwrap();
        force_card_id("card-no");
        crate::control::write_permission_decision(&fx.control_file, "card-no", false, "wrong button", false, false).unwrap();
        let mut state = crate::desktop::RunState::default();
        let outcome = done(desktop_act(fx.ctx(true, true), &mut state, &input, true).await);
        assert!(!outcome.ok);
        assert_eq!(outcome.result["stopped"], "denied");
        assert!(outcome.message.contains("User note: wrong button"), "{}", outcome.message);
        assert!(env.input_ops().is_empty(), "{:?}", env.input_ops());
    }

    #[tokio::test]
    async fn remember_flags_do_not_skip_the_next_input_card() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut fx = Fixture::new();
        let env = ActEnv::new(&mut fx);
        let input: Value = serde_json::from_str(CLICK_TYPE).unwrap();
        let mut state = crate::desktop::RunState::default();
        for id in ["card-a", "card-b"] {
            force_card_id(id);
            // "이번 실행 허용"·"항상 허용" 으로 답해도 이번 묶음 하나만 허용한다.
            crate::control::write_permission_decision(&fx.control_file, id, true, "", true, true).unwrap();
            // 가짜 드라이버는 호출마다 첫 화면으로 돌아간다 — 이 시험은 카드만 본다.
            state.seen = None;
            let outcome = done(desktop_act(fx.ctx(true, true), &mut state, &input, true).await);
            assert!(outcome.ok, "{} {}", outcome.message, outcome.result);
        }
        let cards = fx.events().iter().filter(|e| e.contains("\"permissionRequest\"") && e.contains("desktop_act")).count();
        assert_eq!(cards, 2, "묶음마다 카드가 뜬다");
        assert!(!fx.dir.join("trust.json").exists(), "신뢰 규칙은 만들어지지 않는다");
        assert_eq!(env.input_ops().iter().filter(|o| *o == "click").count(), 2);
    }

    #[tokio::test]
    async fn yes_flag_does_not_skip_the_input_card_and_abort_sends_nothing() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut fx = Fixture::new();
        let env = ActEnv::new(&mut fx);
        let input: Value = serde_json::from_str(CLICK_TYPE).unwrap();
        let mut state = crate::desktop::RunState::default();
        let stopper = fx.cancel_tx.clone();
        let stop_later = async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            let _ = stopper.send(true);
        };
        let (run, _) = tokio::join!(desktop_act(fx.ctx(true, true), &mut state, &input, true), stop_later);
        assert!(matches!(run, DesktopRun::Aborted));
        let cards = fx.events().iter().filter(|e| e.contains("\"permissionRequest\"") && e.contains("desktop_act")).count();
        assert_eq!(cards, 1, "--yes 여도 입력 카드는 뜬다");
        assert!(env.input_ops().is_empty());
    }

    #[tokio::test]
    async fn scroll_and_wait_only_batches_run_without_a_card() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut fx = Fixture::new();
        let _env = ActEnv::new(&mut fx);
        let input = json!({ "steps": [
            { "action": "scroll", "x": 500, "y": 500, "dy": 300, "effect": "none" },
            { "action": "wait", "seconds": 0.1, "effect": "none" },
        ] });
        let mut state = crate::desktop::RunState::default();
        let outcome = done(desktop_act(fx.ctx(true, true), &mut state, &input, true).await);
        assert!(outcome.ok, "{} {}", outcome.message, outcome.result);
        assert_eq!(count(&fx.events(), "\"permissionRequest\""), 0);
    }

    /// 가짜 대본을 컨트롤 하나(`Button "<name>"`, 화면 중앙)가 읽히는 것으로 바꾼다 (P3).
    fn script_with_control(env: &ActEnv, name: &str) {
        std::fs::write(
            &env.script,
            format!(
                r#"{{"display":{{"primary":[0,0,64,32]}},"frames":[{{"color":[10,10,10]}}],
                    "frames_after_input":[{{"color":[200,10,10]}}],
                    "windows":[{{"hwnd":2,"pid":4242,"exe":"notepad.exe","title":"Untitled","rect":[0,0,64,32]}}],
                    "foreground":[{{"at":0,"value":2}}],
                    "controls":[{{"id":"c1","rect":[20,10,24,12],"role":"button","name":"{name}"}}]}}"#
            ),
        )
        .unwrap();
    }

    #[tokio::test]
    async fn readable_harmless_button_click_runs_without_a_card_and_names_stay_local() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut fx = Fixture::new();
        let env = ActEnv::new(&mut fx);
        script_with_control(&env, "Save");
        let input = json!({ "steps": [{ "action": "click", "x": 500, "y": 500, "effect": "none" }] });
        let mut state = crate::desktop::RunState::default();
        let outcome = done(desktop_act(fx.ctx(true, true), &mut state, &input, true).await);
        assert!(outcome.ok, "{} {}", outcome.message, outcome.result);
        assert_eq!(count(&fx.events(), "\"permissionRequest\""), 0, "읽힌 무해한 버튼 중심 클릭은 카드 없이 실행된다");
        assert_eq!(env.input_ops().iter().filter(|op| *op == "click").count(), 1);
        assert!(outcome.result.get("controls").is_none(), "이름 공유가 꺼져 있으면 결과에 컨트롤이 없다");
        assert!(!outcome.result.to_string().contains("Save"));
    }

    #[tokio::test]
    async fn control_names_reach_the_model_only_when_shared() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut fx = Fixture::new();
        let env = ActEnv::new(&mut fx);
        script_with_control(&env, "Save");
        fx.settings.raw["desktop"] = json!({ "enabled": true, "shareControlNames": true });
        let input = json!({ "steps": [{ "action": "click", "x": 500, "y": 500, "effect": "none" }] });
        let mut state = crate::desktop::RunState::default();
        let outcome = done(desktop_act(fx.ctx(true, true), &mut state, &input, true).await);
        assert!(outcome.ok, "{} {}", outcome.message, outcome.result);
        assert_eq!(outcome.result["controls"], json!([{ "step": 1, "role": "button", "name": "Save" }]));
    }

    #[tokio::test]
    async fn readable_button_with_a_dangerous_name_asks_and_the_card_shows_the_name() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut fx = Fixture::new();
        let env = ActEnv::new(&mut fx);
        script_with_control(&env, "Delete");
        force_card_id("card-delete");
        crate::control::write_permission_decision(&fx.control_file, "card-delete", false, "", false, false).unwrap();
        let input = json!({ "steps": [{ "action": "click", "x": 500, "y": 500, "effect": "none" }] });
        let mut state = crate::desktop::RunState::default();
        let outcome = done(desktop_act(fx.ctx(true, true), &mut state, &input, true).await);
        assert!(!outcome.ok);
        assert_eq!(outcome.result["stopped"], "denied");
        let card = fx.events().into_iter().find(|l| l.contains("card-delete") && l.contains("\"permissionRequest\"")).unwrap_or_default();
        assert!(card.contains("‘Delete’"), "{card}");
        assert!(card.contains("delete") || card.contains("삭제"), "위험 칩: {card}");
        assert!(env.input_ops().is_empty(), "거부하면 입력 0건");
    }

    #[tokio::test]
    async fn invalid_batches_are_rejected_before_anything_happens() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut fx = Fixture::new();
        let env = ActEnv::new(&mut fx);
        let mut state = crate::desktop::RunState::default();
        let outcome = done(desktop_act(fx.ctx(true, true), &mut state, &json!({ "steps": [] }), true).await);
        assert!(!outcome.ok);
        assert_eq!(outcome.result["stopped"], "invalid");
        assert!(env.input_ops().is_empty());
        assert!(!state.session_started, "검증 실패는 화면 제어 표시를 켜지 않는다");
    }

    #[tokio::test]
    async fn screenshot_result_carries_image_but_no_base64_in_result_json() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut fx = Fixture::new();
        fx.settings.raw["desktop"] = json!({ "enabled": true });
        fx.settings.base_url = "http://127.0.0.1:8000/v1".into();
        let script = fx.dir.join("fake.json");
        std::fs::write(&script, r#"{"display":{"primary":[0,0,64,32]},"frames":[{"color":[10,200,30]}]}"#).unwrap();
        std::env::set_var("CONNECT_DESKTOP_FAKE", &script);
        let mut state = crate::desktop::RunState::default();
        let tc = ToolCall { id: "s".into(), name: "desktop_screenshot".into(), input: json!({}) };
        let run = run_desktop_tool(fx.ctx(true, true), &mut state, &tc, &json!({})).await;
        std::env::remove_var("CONNECT_DESKTOP_FAKE");
        let DesktopRun::Done(outcome) = run else { panic!("aborted") };
        assert!(outcome.ok, "{}", outcome.message);
        assert_eq!(outcome.images.len(), 1);
        let b64 = &outcome.images[0].b64;
        assert!(!b64.is_empty());
        assert!(!outcome.result.to_string().contains(b64.as_str()));
        assert!(!outcome.message.contains(b64.as_str()));
        // 기본은 JPEG — Windows 가 아니면 PNG.
        assert_eq!(outcome.images[0].mime, if cfg!(windows) { "image/jpeg" } else { "image/png" });
    }

    #[tokio::test]
    async fn screenshot_hides_connect_codes_own_window_and_says_so() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut fx = Fixture::new();
        fx.settings.raw["desktop"] = json!({ "enabled": true, "imageFormat": "png" });
        fx.settings.base_url = "http://127.0.0.1:8000/v1".into();
        let script = fx.dir.join("fake.json");
        std::fs::write(
            &script,
            r#"{"display":{"primary":[0,0,64,32]},"frames":[{"color":[250,250,250]}],"own_rects":[[0,0,64,32]]}"#,
        )
        .unwrap();
        std::env::set_var("CONNECT_DESKTOP_FAKE", &script);
        let mut state = crate::desktop::RunState::default();
        let tc = ToolCall { id: "s".into(), name: "desktop_screenshot".into(), input: json!({}) };
        let run = run_desktop_tool(fx.ctx(true, true), &mut state, &tc, &json!({})).await;
        std::env::remove_var("CONNECT_DESKTOP_FAKE");
        let outcome = done(run);
        assert!(outcome.ok, "{}", outcome.message);
        assert_eq!(outcome.result["maskedOwnWindow"], true);
        assert!(outcome.result["note"].as_str().unwrap_or("").contains("own window"));
        // 화면 전체가 자기 창이면 검은 한 장이 간다 — 흰 화면이 새지 않는다.
        use base64::Engine as _;
        let png = base64::engine::general_purpose::STANDARD.decode(&outcome.images[0].b64).unwrap();
        let decoded = image_is_all_black(&png);
        assert!(decoded, "자기 창 영역은 검게 칠해져야 한다");
    }

    /// PNG 를 풀어 모든 픽셀이 검은지 본다(시험 전용 최소 디코더 — 이 크레이트의 인코더 출력 형식만 읽는다).
    fn image_is_all_black(png: &[u8]) -> bool {
        // IDAT 를 모아 zlib 로 푼 뒤 Sub 필터를 되돌린다.
        use std::io::Read;
        let mut pos = 8;
        let (mut width, mut height) = (0usize, 0usize);
        let mut idat = Vec::new();
        while pos + 8 <= png.len() {
            let len = u32::from_be_bytes(png[pos..pos + 4].try_into().unwrap()) as usize;
            let kind = &png[pos + 4..pos + 8];
            let body = &png[pos + 8..pos + 8 + len];
            match kind {
                b"IHDR" => {
                    width = u32::from_be_bytes(body[0..4].try_into().unwrap()) as usize;
                    height = u32::from_be_bytes(body[4..8].try_into().unwrap()) as usize;
                }
                b"IDAT" => idat.extend_from_slice(body),
                _ => {}
            }
            pos += 12 + len;
        }
        let mut raw = Vec::new();
        flate2::read::ZlibDecoder::new(&idat[..]).read_to_end(&mut raw).unwrap();
        let stride = width * 3 + 1;
        (0..height).all(|y| {
            let row = &raw[y * stride..(y + 1) * stride];
            // Sub 필터: 첫 픽셀은 원값이고 뒤는 앞 픽셀과의 차이다 — 검정이면 전부 0 이다.
            row[1..].iter().all(|b| *b == 0)
        })
    }

    #[tokio::test]
    async fn screenshot_capture_failure_is_reported_not_panicked() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut fx = Fixture::new();
        fx.settings.raw["desktop"] = json!({ "enabled": true });
        fx.settings.base_url = "http://127.0.0.1:8000/v1".into();
        let script = fx.dir.join("fake.json");
        std::fs::write(&script, r#"{"display":{"primary":[0,0,8,8]},"capture_error":"locked"}"#).unwrap();
        std::env::set_var("CONNECT_DESKTOP_FAKE", &script);
        let mut state = crate::desktop::RunState::default();
        let tc = ToolCall { id: "s".into(), name: "desktop_screenshot".into(), input: json!({}) };
        let run = run_desktop_tool(fx.ctx(true, true), &mut state, &tc, &json!({})).await;
        std::env::remove_var("CONNECT_DESKTOP_FAKE");
        let DesktopRun::Done(outcome) = run else { panic!("aborted") };
        assert!(!outcome.ok);
        assert!(outcome.images.is_empty());
        assert_eq!(outcome.result["reason"], "capture-unavailable");
    }

    #[tokio::test]
    async fn screenshot_without_consent_is_denied_and_never_captures() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut fx = Fixture::new();
        fx.settings.raw["desktop"] = json!({ "enabled": true });
        fx.settings.base_url = "http://127.0.0.1:8000/v1".into();
        let script = fx.dir.join("fake.json");
        std::fs::write(&script, r#"{"display":{"primary":[0,0,8,8]}}"#).unwrap();
        std::env::set_var("CONNECT_DESKTOP_FAKE", &script);
        let mut state = crate::desktop::RunState::default();
        let tc = ToolCall { id: "s".into(), name: "desktop_screenshot".into(), input: json!({}) };
        let run = run_desktop_tool(fx.ctx(false, false), &mut state, &tc, &json!({})).await;
        std::env::remove_var("CONNECT_DESKTOP_FAKE");
        let DesktopRun::Done(outcome) = run else { panic!("aborted") };
        assert!(!outcome.ok && outcome.images.is_empty());
        assert!(!fx.dir.join("fake.json.calls.jsonl").exists(), "capture must not run without consent");
    }

    // ---- P4-5 다중 모니터 ----

    const TWO_DISPLAYS: &str = r#"{"display":{"primary":[0,0,64,32],"monitors":[
        {"rect":[0,0,64,32],"primary":true,"color":[200,0,0]},
        {"rect":[64,0,32,32],"color":[0,200,0]}]}}"#;

    /// 가짜 드라이버 대본으로 `desktop_screenshot` 을 한 번 부른다.
    async fn shoot(fx: &mut Fixture, state: &mut crate::desktop::RunState, script: &str, input: Value, yes: bool) -> tools::ToolOutcome {
        fx.settings.raw["desktop"] = json!({ "enabled": true, "imageFormat": "png" });
        fx.settings.base_url = "http://127.0.0.1:8000/v1".into();
        let path = fx.dir.join("fake.json");
        std::fs::write(&path, script).unwrap();
        std::env::set_var("CONNECT_DESKTOP_FAKE", &path);
        let tc = ToolCall { id: "s".into(), name: "desktop_screenshot".into(), input: input.clone() };
        let run = run_desktop_tool(fx.ctx(yes, yes), state, &tc, &input).await;
        std::env::remove_var("CONNECT_DESKTOP_FAKE");
        done(run)
    }

    #[tokio::test]
    async fn screenshot_without_display_uses_the_primary_first_and_remembers_the_last_one() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut fx = Fixture::new();
        let mut state = crate::desktop::RunState::default();
        let first = shoot(&mut fx, &mut state, TWO_DISPLAYS, json!({}), true).await;
        assert!(first.ok, "{}", first.message);
        assert_eq!(first.result["display"]["index"], 1);
        assert_eq!(first.result["display"]["primary"], true);
        assert_eq!(first.result["display"]["width"], 64);
        let second = shoot(&mut fx, &mut state, TWO_DISPLAYS, json!({ "display": 2 }), true).await;
        assert!(second.ok, "{}", second.message);
        assert_eq!(second.result["display"]["index"], 2);
        assert_eq!(second.result["display"]["primary"], false);
        assert_eq!(second.result["display"]["width"], 32);
        assert!(second.message.starts_with("Display 2 of 2, 32x32"), "{}", second.message);
        // `display` 를 생략하면 마지막으로 본 모니터다.
        let third = shoot(&mut fx, &mut state, TWO_DISPLAYS, json!({}), true).await;
        assert_eq!(third.result["display"]["index"], 2, "{}", third.result);
        assert!(state.grid.is_some());
    }

    #[tokio::test]
    async fn screenshot_rejects_out_of_range_display_before_capture_or_consent() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        for bad in [json!({ "display": 3 }), json!({ "display": 0 }), json!({ "display": "2" }), json!({ "display": 1.5 }), json!({ "display": -1 })] {
            let mut fx = Fixture::new();
            let mut state = crate::desktop::RunState::default();
            // yes=false·host 없음 — 질문이 필요한 길로 들어가면 "동의 거부" 로 끝나므로 사유가 다르게 나온다.
            let out = shoot(&mut fx, &mut state, TWO_DISPLAYS, bad.clone(), false).await;
            assert!(!out.ok, "{bad}");
            assert_eq!(out.result["reason"], "invalid-display", "{bad}: {}", out.result);
            assert_eq!(out.result["displays"].as_array().map(|a| a.len()), Some(2));
            assert!(out.images.is_empty());
            assert!(!state.screen_consented, "{bad}");
            let log = std::fs::read_to_string(fx.dir.join("fake.json.calls.jsonl")).unwrap_or_default();
            assert!(!log.contains("capture") && !log.contains("Capture"), "캡처가 일어났다: {log}");
        }
    }

    #[tokio::test]
    async fn result_lists_displays_only_when_there_are_several_and_never_names_them() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut fx = Fixture::new();
        let mut state = crate::desktop::RunState::default();
        let single = shoot(&mut fx, &mut state, r#"{"display":{"primary":[0,0,64,32]}}"#, json!({}), true).await;
        assert!(single.ok, "{}", single.message);
        assert!(single.result.get("displays").is_none(), "한 대일 때는 목록 키가 없다: {}", single.result);
        assert_eq!(single.result["display"]["index"], 1);
        assert!(single.message.starts_with("Display 1 of 1, 64x32"), "{}", single.message);

        let mut state = crate::desktop::RunState::default();
        let many = shoot(&mut fx, &mut state, TWO_DISPLAYS, json!({}), true).await;
        let list = many.result["displays"].as_array().expect("목록");
        assert_eq!(list.len(), 2);
        assert_eq!(list[0]["current"], true);
        assert!(list[1].get("current").is_none());
        for entry in list {
            let mut keys: Vec<&str> = entry.as_object().unwrap().keys().map(|k| k.as_str()).collect();
            keys.sort();
            assert!(keys == ["current", "height", "index", "primary", "width"] || keys == ["height", "index", "primary", "width"], "{keys:?}");
        }
        let text = many.result.to_string().to_lowercase();
        assert!(!text.contains("\\\\.\\display") && !text.contains("name") && !text.contains("model"), "{text}");
    }

    #[tokio::test]
    async fn consent_is_asked_once_across_displays() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut fx = Fixture::new();
        let mut state = crate::desktop::RunState::default();
        let first = shoot(&mut fx, &mut state, TWO_DISPLAYS, json!({}), true).await;
        assert!(first.ok);
        assert!(state.screen_consented);
        // 질문할 방법이 없는 환경(yes=false, host 없음)이어도 이미 한 동의가 이어진다.
        let other = shoot(&mut fx, &mut state, TWO_DISPLAYS, json!({ "display": 2 }), false).await;
        assert!(other.ok, "{}", other.message);
        assert_eq!(other.result["display"]["index"], 2);
    }

    #[tokio::test]
    async fn a_remembered_display_that_disappeared_is_an_error_not_a_silent_fallback() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut fx = Fixture::new();
        let mut state = crate::desktop::RunState::default();
        let ok = shoot(&mut fx, &mut state, TWO_DISPLAYS, json!({ "display": 2 }), true).await;
        assert!(ok.ok);
        // 보조 모니터가 빠졌다 — 주 모니터로 몰래 돌아가지 않고 새 목록과 함께 오류를 준다.
        let gone = shoot(&mut fx, &mut state, r#"{"display":{"primary":[0,0,64,32]}}"#, json!({}), true).await;
        assert!(!gone.ok);
        assert_eq!(gone.result["reason"], "display-changed", "{}", gone.result);
        assert!(gone.images.is_empty());
        // 모델이 번호를 다시 고르면 복구된다.
        let again = shoot(&mut fx, &mut state, r#"{"display":{"primary":[0,0,64,32]}}"#, json!({ "display": 1 }), true).await;
        assert!(again.ok, "{}", again.message);
    }

    #[tokio::test]
    async fn own_window_mask_uses_the_monitor_origin() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // 자기 창은 화면 좌표 [64,0,32,32] — 둘째 모니터 전체다.
        let script = r#"{"display":{"primary":[0,0,64,32],"monitors":[
            {"rect":[0,0,64,32],"primary":true,"color":[250,250,250]},
            {"rect":[64,0,32,32],"color":[250,250,250]}]},"own_rects":[[64,0,32,32]]}"#;
        let mut fx = Fixture::new();
        let mut state = crate::desktop::RunState::default();
        let second = shoot(&mut fx, &mut state, script, json!({ "display": 2 }), true).await;
        assert_eq!(second.result["maskedOwnWindow"], true, "{}", second.result);
        use base64::Engine as _;
        let png = base64::engine::general_purpose::STANDARD.decode(&second.images[0].b64).unwrap();
        assert!(image_is_all_black(&png), "둘째 모니터의 자기 창이 가려져야 한다");
        let first = shoot(&mut fx, &mut state, script, json!({ "display": 1 }), true).await;
        assert!(first.result.get("maskedOwnWindow").is_none(), "첫 모니터에는 자기 창이 없다: {}", first.result);
    }

    /// 입력 시험용 두 모니터 대본 — 창 하나가 두 모니터에 걸쳐 있다.
    const TWO_DISPLAYS_WITH_WINDOW: &str = r#"{"display":{"primary":[0,0,64,32],"monitors":[
        {"rect":[0,0,64,32],"primary":true,"color":[10,10,10]},
        {"rect":[64,0,32,32],"color":[10,10,10]}]},
        "frames_after_input":[{"color":[200,10,10]}],
        "windows":[{"hwnd":2,"pid":4242,"exe":"notepad.exe","title":"Untitled","rect":[0,0,96,32]}],
        "foreground":[{"at":0,"value":2}]}"#;

    fn move_targets(env: &ActEnv) -> Vec<(i64, i64)> {
        let mut log = env.script.as_os_str().to_owned();
        log.push(".calls.jsonl");
        std::fs::read_to_string(PathBuf::from(log))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .filter(|v| v["op"] == "move")
            .map(|v| (v["to"]["x"].as_i64().unwrap_or(-1), v["to"]["y"].as_i64().unwrap_or(-1)))
            .collect()
    }

    #[tokio::test]
    async fn act_clicks_land_on_the_selected_monitor() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut fx = Fixture::new();
        let env = ActEnv::new(&mut fx);
        std::fs::write(&env.script, TWO_DISPLAYS_WITH_WINDOW).unwrap();
        let input = json!({ "steps": [{ "action": "click", "x": 500, "y": 500, "effect": "none" }] });
        // 스크린샷으로 둘째 모니터를 본다 → 이어지는 클릭은 그 모니터의 정중앙(64+16, 16)이다.
        let mut state = crate::desktop::RunState::default();
        let shot = shoot(&mut fx, &mut state, TWO_DISPLAYS_WITH_WINDOW, json!({ "display": 2 }), true).await;
        assert!(shot.ok, "{}", shot.message);
        force_card_id("card-mon");
        crate::control::write_permission_decision(&fx.control_file, "card-mon", true, "", false, false).unwrap();
        std::env::set_var("CONNECT_DESKTOP_FAKE", &env.script);
        std::env::set_var(crate::desktop::HOST_ENV, "1");
        let outcome = done(desktop_act(fx.ctx(true, true), &mut state, &input, true).await);
        assert!(outcome.ok, "{} {}", outcome.message, outcome.result);
        let targets = move_targets(&env);
        assert!(targets.contains(&(80, 16)), "둘째 모니터 중앙이어야 한다: {targets:?}");
    }

    #[tokio::test]
    async fn act_without_a_screenshot_uses_the_primary_display_as_before() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut fx = Fixture::new();
        let env = ActEnv::new(&mut fx);
        std::fs::write(&env.script, TWO_DISPLAYS_WITH_WINDOW).unwrap();
        let input = json!({ "steps": [{ "action": "click", "x": 500, "y": 500, "effect": "none" }] });
        force_card_id("card-prim");
        crate::control::write_permission_decision(&fx.control_file, "card-prim", true, "", false, false).unwrap();
        let mut state = crate::desktop::RunState::default();
        let outcome = done(desktop_act(fx.ctx(true, true), &mut state, &input, true).await);
        assert!(outcome.ok, "{} {}", outcome.message, outcome.result);
        let targets = move_targets(&env);
        assert!(targets.contains(&(32, 16)), "주 모니터 중앙이어야 한다: {targets:?}");
    }

    #[tokio::test]
    async fn watch_returns_the_changed_frames_in_order_as_one_group() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut fx = Fixture::new();
        let mut state = crate::desktop::RunState::default();
        fx.settings.raw["desktop"] = json!({ "enabled": true });
        fx.settings.base_url = "http://127.0.0.1:8000/v1".into();
        let path = fx.dir.join("fake.json");
        std::fs::write(&path, r#"{"display":{"primary":[0,0,64,32]},
            "frames":[{"color":[10,10,10]},{"color":[200,10,10]},{"color":[10,200,10]}]}"#).unwrap();
        std::env::set_var("CONNECT_DESKTOP_FAKE", &path);
        let tc = ToolCall { id: "w".into(), name: "desktop_watch".into(), input: json!({}) };
        let outcome = done(run_desktop_tool(fx.ctx(true, true), &mut state, &tc, &json!({ "duration_ms": 2000, "fps": 2 })).await);
        std::env::remove_var("CONNECT_DESKTOP_FAKE");
        assert!(outcome.ok, "{}", outcome.message);
        assert_eq!(outcome.images.len(), 3, "{}", outcome.result);
        assert_eq!(outcome.result["frames"][2]["t"], 1.0, "{}", outcome.result);
        let mut deferred = Vec::new();
        stage_tool_images(outcome.images, &mut deferred);
        assert_eq!(deferred.len(), 1, "{deferred:?}");
        assert_eq!(crate::desktop::image_store::live_count(&deferred[0]), 3);
        assert!(state.seen.is_some());
    }

    #[tokio::test]
    async fn a_click_is_not_sent_when_its_target_changed_since_the_model_saw_it() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut fx = Fixture::new();
        let env = ActEnv::new(&mut fx);
        fx.settings.mode = crate::config::RunMode::Auto;
        let mut state = crate::desktop::RunState::default();
        let tc = ToolCall { id: "s".into(), name: "desktop_screenshot".into(), input: json!({}) };
        assert!(done(run_desktop_tool(fx.ctx(false, true), &mut state, &tc, &json!({})).await).ok);
        // 모델이 답을 만드는 사이에 화면이 통째로 바뀌었다.
        let script = std::fs::read_to_string(&env.script).unwrap().replace("[10,10,10]", "[240,240,240]");
        std::fs::write(&env.script, script).unwrap();
        let input = json!({ "steps": [{ "action": "click", "x": 500, "y": 500, "effect": "none" }] });
        // plan/46 K-22: 기다림 뒤의 첫 클릭도 비교한다.
        let waited = json!({ "steps": [{ "action": "wait", "seconds": 0.1, "effect": "none" }, { "action": "click", "x": 500, "y": 500, "effect": "none" }] });
        let outcome = done(desktop_act(fx.ctx(false, true), &mut state, &waited, true).await);
        assert_eq!(outcome.result["stopped"], "screen-changed-since-screenshot", "{}", outcome.result);
        assert!(env.input_ops().is_empty(), "{:?}", env.input_ops());
        std::fs::write(&env.script, std::fs::read_to_string(&env.script).unwrap().replace("[240,240,240]", "[90,90,90]")).unwrap();
        let outcome = done(desktop_act(fx.ctx(false, true), &mut state, &input, true).await);
        assert_eq!(outcome.result["stopped"], "screen-changed-since-screenshot", "{}", outcome.result);
        assert!(env.input_ops().is_empty() && outcome.images.len() == 1, "{:?}", env.input_ops());
        // 새 화면을 본 뒤에는 누른다.
        let outcome = done(desktop_act(fx.ctx(false, true), &mut state, &input, true).await);
        assert!(outcome.ok, "{} {}", outcome.message, outcome.result);
    }

    #[test]
    fn the_numbers_notice_says_when_the_limit_was_reached() {
        let max = crate::desktop::numbers::MAX_NUMBERS;
        assert!(!numbers_shown_message("t", max - 1).contains(&format!("{max}")));
        assert!(numbers_shown_message("t", max).matches(&format!("{max}")).count() >= 2);
    }

    /// plan/47 D-02: 스크린샷 없이 시작해도 결과 화면이 다음 묶음의 기준이 된다.
    #[tokio::test]
    async fn the_result_image_of_a_first_action_is_what_the_next_click_is_checked_against() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut fx = Fixture::new();
        let env = ActEnv::new(&mut fx);
        fx.settings.mode = crate::config::RunMode::Auto;
        let mut state = crate::desktop::RunState::default();
        let typed = json!({ "steps": [{ "action": "type", "text": "a", "effect": "none" }] });
        let first = done(desktop_act(fx.ctx(false, true), &mut state, &typed, true).await);
        assert!(first.ok && first.images.len() == 1 && state.seen.is_some(), "{} {}", first.message, first.result);
        // 가짜 드라이버는 만들 때마다 처음 화면이다 — 방금 본 결과 화면과 다르다.
        let sent = env.input_ops();
        let click = json!({ "steps": [{ "action": "click", "x": 500, "y": 500, "effect": "none" }] });
        let second = done(desktop_act(fx.ctx(false, true), &mut state, &click, true).await);
        assert_eq!(second.result["stopped"], "screen-changed-since-screenshot", "{}", second.result);
        assert_eq!(env.input_ops(), sent, "클릭은 보내지 않는다");
    }

    // ── 백그라운드 모드(P4-8) ────────────────────────────────────────────

    /// 앞에는 다른 앱(`cover` 가 있으면 메모장 왼쪽 위를 덮는다), 대상 메모장에는 버튼 하나.
    fn background_screen(env: &ActEnv, start: u64, password: bool, cover: bool) {
        let cover = if cover { r#"{"hwnd":5,"pid":7,"exe":"other.exe","title":"Other","rect":[0,0,200,100]},"# } else { "" };
        std::fs::write(
            &env.script,
            format!(
                r#"{{"display":{{"primary":[0,0,640,320]}},"frames":[{{"color":[10,10,10]}}],
                    "frames_after_input":[{{"color":[200,10,10]}}],
                    "windows":[{cover}{{"hwnd":2,"pid":4242,"exe":"notepad.exe","title":"Untitled","rect":[0,0,640,320],"start":{start},"password":{password}}},
                               {{"hwnd":9,"pid":1,"exe":"connect-desktop.exe","title":"Connect Code","own":true}}],
                    "foreground":[{{"at":0,"value":9}}],
                    "controls":[{{"id":"b","rect":[100,40,80,30],"role":"button","name":"OK"}}]}}"#
            ),
        )
        .unwrap();
    }

    fn background_env(fx: &mut Fixture, mode: crate::config::RunMode) -> ActEnv {
        let env = ActEnv::new(fx);
        fx.settings.mode = mode;
        fx.settings.raw["desktop"] = json!({ "enabled": true, "executionMode": "background" });
        background_screen(&env, 1, false, false);
        env
    }

    async fn tool(fx: &mut Fixture, state: &mut crate::desktop::RunState, name: &str, input: Value) -> tools::ToolOutcome {
        let tc = ToolCall { id: "t".into(), name: name.into(), input: input.clone() };
        done(run_desktop_tool(fx.ctx(false, true), state, &tc, &input).await)
    }

    async fn bound_and_seen(fx: &mut Fixture, state: &mut crate::desktop::RunState) {
        let bound = tool(fx, state, "desktop_bind", json!({ "action": "bind", "app": "notepad" })).await;
        assert!(bound.ok, "{}", bound.message);
        let shot = tool(fx, state, "desktop_screenshot", json!({})).await;
        assert!(shot.ok && shot.images.len() == 1, "{}", shot.message);
    }

    /// 버튼 정중앙(140,55) 클릭 — 0-1000 좌표.
    fn button_click(action: &str) -> Value {
        json!({ "steps": [{ "action": action, "x": 219, "y": 172, "effect": "none" }] })
    }

    #[tokio::test]
    async fn background_click_invokes_the_control_without_the_pointer_or_focus() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut fx = Fixture::new();
        let env = background_env(&mut fx, crate::config::RunMode::Auto);
        let mut state = crate::desktop::RunState::default();
        bound_and_seen(&mut fx, &mut state).await;
        let outcome = tool(&mut fx, &mut state, "desktop_act", button_click("click")).await;
        assert!(outcome.ok && outcome.images.len() == 1, "{} {}", outcome.message, outcome.result);
        assert_eq!(env.input_ops(), ["invoke"], "포인터·활성화 없이 UI Automation 한 번");
        assert_eq!(outcome.result["screenChanged"], true, "{}", outcome.result);
        let typed = tool(&mut fx, &mut state, "desktop_act", json!({ "steps": [{ "action": "type", "text": "ab", "effect": "none" }] })).await;
        assert!(typed.ok, "{} {}", typed.message, typed.result);
        assert_eq!(env.input_ops(), ["invoke", "post", "post"], "글자는 창 메시지");
        assert!(fx.events().iter().any(|e| e.contains("desktopSession") && e.contains("notepad.exe")), "{:?}", fx.events());
    }

    #[tokio::test]
    async fn the_users_window_is_put_back_when_the_app_comes_to_the_front() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut fx = Fixture::new();
        let env = background_env(&mut fx, crate::config::RunMode::Auto);
        let script = std::fs::read_to_string(&env.script).unwrap().replacen('{', r#"{"invoke_takes_focus":true,"#, 1);
        std::fs::write(&env.script, script).unwrap();
        let mut state = crate::desktop::RunState::default();
        bound_and_seen(&mut fx, &mut state).await;
        let outcome = tool(&mut fx, &mut state, "desktop_act", button_click("click")).await;
        assert!(outcome.ok && outcome.result["notes"].to_string().contains("put back"), "{}", outcome.result);
        let mut log = env.script.as_os_str().to_owned();
        log.push(".calls.jsonl");
        let log = std::fs::read_to_string(PathBuf::from(log)).unwrap();
        assert!(log.contains(r#""op":"activate","hwnd":9"#), "원래 창(9)을 되돌린다: {log}");
    }

    /// 동작이 메뉴를 열었으면 앞 창을 바로 되돌리지 않고(되돌리면 닫힌다), 닫힌 뒤에 되돌린다.
    #[test]
    fn a_menu_the_action_opened_keeps_the_app_in_front_until_it_closes() {
        use crate::desktop::driver::{DesktopDriver, WindowRef};
        let script = serde_json::from_str(
            r#"{"display":{"primary":[0,0,640,320]},"frames":[{"color":[10,10,10]}],
                "invoke_takes_focus":true,"invoke_opens_menu":true,
                "windows":[{"hwnd":2,"pid":4242,"exe":"notepad.exe","title":"Untitled","rect":[0,0,640,320],"start":1},
                           {"hwnd":9,"pid":1,"exe":"other.exe","title":"Other"}],
                "foreground":[{"at":0,"value":9}],
                "controls":[{"id":"file","rect":[0,0,80,30],"role":"menu","name":"File"},
                            {"id":"ok","rect":[100,40,80,30],"role":"button","name":"OK"}]}"#,
        )
        .unwrap();
        let driver = crate::desktop::driver::fake::FakeDriver::new(script);
        let window = WindowRef { hwnd: 2, pid: 4242, exe: "notepad.exe".into(), title: "Untitled".into() };
        let region = driver.bg_capture(4242, 1).unwrap().1;
        let bound = crate::desktop::background::Bound { window, start: 1, region: Some(region) };
        let mut held = None;
        let mut click = |x: f64, y: f64| {
            let batch = crate::desktop::contract::parse(&json!({ "steps": [{ "action": "click", "x": x, "y": y, "effect": "none" }] })).unwrap();
            let plan = plan_background(&driver, &batch, &bound).unwrap();
            let report = run_background(&driver, &batch, &bound, &plan.binding, &|| false, &mut held);
            (report, held.clone(), driver.foreground().map(|w| w.hwnd))
        };
        // 메뉴(40,15)를 연다 — 앱이 앞에 남는다.
        let (opened, kept, front) = click(62.0, 47.0);
        assert!(opened.stopped.is_none() && opened.notes.join(" ").contains("left in front"), "{:?}", opened.notes);
        assert_eq!((kept.map(|(w, n)| (w.hwnd, n)), front), (Some((9, 0)), Some(2)));
        // 항목(140,55)을 눌러 닫는다 — 처음 사용자의 창으로 되돌린다.
        let (closed, kept, front) = click(219.0, 172.0);
        assert!(closed.notes.join(" ").contains("put back"), "{:?}", closed.notes);
        assert_eq!((kept, front), (None, Some(9)));
    }

    /// 백그라운드 실행기를 직접 돌리는 시험의 대본과 연결한 창(메모장 hwnd 2).
    fn bg_driver(windows: &str, extra: &str) -> (crate::desktop::driver::fake::FakeDriver, crate::desktop::background::Bound) {
        use crate::desktop::driver::{DesktopDriver, WindowRef};
        let script = serde_json::from_str(&format!(
            r#"{{"display":{{"primary":[0,0,640,320]}},"frames":[{{"color":[10,10,10]}}],{extra}
                "windows":[{windows}],"foreground":[{{"at":0,"value":9}}],
                "controls":[{{"id":"b","rect":[100,40,80,30],"role":"button","name":"OK"}}]}}"#
        ))
        .unwrap();
        let driver = crate::desktop::driver::fake::FakeDriver::new(script);
        let region = driver.bg_capture(4242, 1).unwrap().1;
        let window = WindowRef { hwnd: 2, pid: 4242, exe: "notepad.exe".into(), title: "Untitled".into() };
        (driver, crate::desktop::background::Bound { window, start: 1, region: Some(region) })
    }

    const BG_APP: &str = r#"{"hwnd":2,"pid":4242,"exe":"notepad.exe","title":"Untitled","rect":[0,0,640,320],"start":1}"#;

    fn run_bg(
        driver: &crate::desktop::driver::fake::FakeDriver,
        bound: &crate::desktop::background::Bound,
        binding: Option<&crate::desktop::guard::Binding>,
        steps: Value,
    ) -> crate::desktop::runner::RunReport {
        let batch = crate::desktop::contract::parse(&json!({ "steps": steps })).unwrap();
        let planned;
        let binding = match binding {
            Some(binding) => binding,
            None => {
                planned = plan_background(driver, &batch, bound).unwrap();
                &planned.binding
            }
        };
        run_background(driver, &batch, bound, binding, &|| false, &mut None)
    }

    /// SCR-01: Tab·Enter 로 비밀번호 칸에 옮겨 간 뒤에는 글자를 더 보내지 않는다.
    #[test]
    fn background_typing_stops_when_a_key_moves_focus_to_a_password_field() {
        use crate::desktop::driver::fake::FakeCall;
        let chars = |d: &crate::desktop::driver::fake::FakeDriver| d.count(|c| matches!(c, FakeCall::Post { message, .. } if message.starts_with("Char")));
        let typed = json!([{ "action": "type", "text": "admin\tsecret", "effect": "none" }]);
        let app = BG_APP.replace(r#""start":1"#, r#""start":1,"password_after_key":true"#);
        let (driver, bound) = bg_driver(&app, "");
        let report = run_bg(&driver, &bound, None, typed.clone());
        assert_eq!(report.stopped, Some(crate::desktop::Stop::SecretField));
        assert_eq!(chars(&driver), 5, "Tab 앞의 글자만");
        assert_eq!(report.partial.map(|p| (p.sent, p.of)), Some((5, 11)));

        let (driver, bound) = bg_driver(BG_APP, "");
        assert_eq!(run_bg(&driver, &bound, None, typed).stopped, None);
        assert_eq!(chars(&driver), 11);
    }

    /// SCR-02: 앞에 화면을 바꾸는 단계가 없는 키 입력은 승인한 창에만 간다.
    #[test]
    fn background_keys_do_not_follow_a_window_that_appeared_after_approval() {
        let enter = json!([{ "action": "press", "text": "enter", "effect": "none" }]);
        let (planned_on, bound) = bg_driver(BG_APP, "");
        let batch = crate::desktop::contract::parse(&json!({ "steps": enter })).unwrap();
        let plan = plan_background(&planned_on, &batch, &bound).unwrap();
        // 승인하는 사이에 같은 앱의 대화 상자가 맨 앞에 떴다.
        let dialog = r#"{"hwnd":3,"pid":4242,"exe":"notepad.exe","title":"Delete?","rect":[100,100,200,100],"start":1},"#;
        let (now, _) = bg_driver(&format!("{dialog}{BG_APP}"), "");
        let report = run_bg(&now, &bound, Some(&plan.binding), enter.clone());
        assert_eq!(report.stopped, Some(crate::desktop::Stop::TargetChanged));
        assert_eq!(now.input_calls(), 0);
        let report = run_bg(&planned_on, &bound, Some(&plan.binding), enter);
        assert_eq!((report.stopped, planned_on.input_calls()), (None, 2));
    }

    /// SCR-03: 둘째 클릭 전에는 화면을 다시 본다. 화면이 그대로면(계산기) 이어서 누른다.
    #[test]
    fn a_second_background_click_is_rechecked_against_the_screen() {
        let click = json!({ "action": "click", "x": 219, "y": 172, "effect": "none" });
        let twice = json!([click, click]);
        let (driver, bound) = bg_driver(BG_APP, "");
        let report = run_bg(&driver, &bound, None, twice.clone());
        assert_eq!((report.stopped, report.ran, driver.input_calls()), (None, 2, 2));

        let (driver, bound) = bg_driver(BG_APP, r#""frames_after_input":[{"color":[200,10,10]}],"#);
        let report = run_bg(&driver, &bound, None, twice);
        assert_eq!((report.stopped, report.ran, driver.input_calls()), (Some(crate::desktop::Stop::TargetChanged), 1, 1));
    }

    /// L2: 기다린 뒤의 클릭, 자리를 정한 scroll 도 화면을 다시 보고 보낸다.
    #[test]
    fn background_wait_and_positioned_scroll_are_rechecked_against_the_screen() {
        let click = json!({ "action": "click", "x": 219, "y": 172, "effect": "none" });
        let waited = json!([{ "action": "wait", "seconds": 1, "effect": "none" }, click]);
        let (driver, bound) = bg_driver(BG_APP, "");
        let report = run_bg(&driver, &bound, None, waited.clone());
        assert_eq!((report.stopped, report.ran, driver.input_calls()), (None, 2, 1));
        // 승인한 뒤, 기다리는 사이에 화면이 바뀌었다.
        let (driver, bound) = bg_driver(BG_APP, r#""bg_frames_at":[{"at_ms":500,"color":[200,10,10]}],"#);
        let report = run_bg(&driver, &bound, None, waited);
        assert_eq!((report.stopped, report.ran, driver.input_calls()), (Some(crate::desktop::Stop::TargetChanged), 1, 0));

        let scrolled = json!([click, { "action": "scroll", "x": 500, "y": 500, "dy": 120, "effect": "none" }]);
        let (driver, bound) = bg_driver(BG_APP, "");
        let report = run_bg(&driver, &bound, None, scrolled.clone());
        assert_eq!((report.stopped, report.ran, driver.input_calls()), (None, 2, 2));
        let (driver, bound) = bg_driver(BG_APP, r#""frames_after_input":[{"color":[200,10,10]}],"#);
        let report = run_bg(&driver, &bound, None, scrolled);
        assert_eq!((report.stopped, report.ran, driver.input_calls()), (Some(crate::desktop::Stop::TargetChanged), 1, 1));
        // 같은 자리를 이어서 scroll 하는 것은 앞 scroll 이 바꾼 화면 때문에 멈추지 않는다.
        let scroll = json!({ "action": "scroll", "x": 500, "y": 500, "dy": 120, "effect": "none" });
        let (driver, bound) = bg_driver(BG_APP, r#""frames_after_input":[{"color":[200,10,10]}],"#);
        let report = run_bg(&driver, &bound, None, json!([scroll, { "action": "wait", "seconds": 0.2, "effect": "none" }, scroll]));
        assert_eq!((report.stopped, report.ran, driver.input_calls()), (None, 3, 2));
    }

    /// SCR-03: 컨트롤이 있던 자리는 그 컨트롤의 사각형만 본다 — 둘레(계산기의 표시 줄)는 바뀌어도 된다.
    #[test]
    fn a_rechecked_control_ignores_changes_around_it() {
        use crate::desktop::driver::Point;
        let (driver, bound) = bg_driver(BG_APP, "");
        let batch = crate::desktop::contract::parse(&json!({ "steps": [{ "action": "click", "x": 219, "y": 172, "effect": "none" }] })).unwrap();
        let plan = plan_background(&driver, &batch, &bound).unwrap();
        let (grid, window) = (plan.binding.display.grid, plan.binding.foreground.clone().unwrap());
        let check = |target: &crate::desktop::guard::BoundTarget| {
            bg_target_unchanged(&driver, (4242, 1), grid, &window, target, &|| false)
        };
        let target = plan.binding.targets[0].clone();
        assert!(target.control.is_some() && check(&target).is_ok());
        let at = |p: Point| ((p.y - target.patch.y) * target.patch.width + (p.x - target.patch.x)) as usize * 4;
        let mut around = target.clone();
        around.pixels[at(Point { x: target.patch.x, y: target.patch.y })] ^= 0xFF;
        assert!(check(&around).is_ok(), "컨트롤 밖의 변화");
        let mut inside = target.clone();
        inside.pixels[at(Point { x: 140, y: 55 })] ^= 0xFF;
        assert_eq!(check(&inside), Err(crate::desktop::Stop::TargetChanged));
        let mut renamed = target.clone();
        renamed.control.as_mut().unwrap().name = "Delete".into();
        assert_eq!(check(&renamed), Err(crate::desktop::Stop::TargetChanged));
    }

    /// SCR-04: 앱 목록(창 제목)을 보낸 동의가 화면 캡처의 동의가 되지 않는다.
    #[tokio::test]
    async fn consenting_to_the_app_list_is_not_consenting_to_screenshots() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut fx = Fixture::new();
        let _env = background_env(&mut fx, crate::config::RunMode::Run);
        fx.settings.interactive_control_timeout_ms = 5_000;
        let mut state = crate::desktop::RunState::default();
        force_card_id("list-ok");
        crate::control::write_permission_decision(&fx.control_file, "list-ok", true, "", false, false).unwrap();
        let listed = tool(&mut fx, &mut state, "desktop_bind", json!({ "action": "list" })).await;
        assert!(listed.ok, "{}", listed.message);
        assert!(!state.screen_consented);
    }

    /// L8: 앱 목록 동의는 이번 실행에 다시 묻지 않는다 — 화면 동의가 되지는 않는다.
    #[tokio::test]
    async fn the_app_list_is_asked_about_once_per_run() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut fx = Fixture::new();
        let _env = background_env(&mut fx, crate::config::RunMode::Run);
        fx.settings.interactive_control_timeout_ms = 1_000;
        let mut state = crate::desktop::RunState::default();
        force_card_id("list-once");
        crate::control::write_permission_decision(&fx.control_file, "list-once", true, "", false, false).unwrap();
        for _ in 0..2 {
            let listed = tool(&mut fx, &mut state, "desktop_bind", json!({ "action": "list" })).await;
            assert!(listed.ok, "{}", listed.message);
        }
        assert_eq!(count(&fx.events(), "\"permissionRequest\""), 1);
        assert!(!state.screen_consented);
    }

    /// L8: 앱 하나를 연결했다고 다른 앱의 이름·제목까지 보내지 않는다 — 목록은 따로 묻고, 연결한 앱의 화면 동의는 남는다.
    #[tokio::test]
    async fn binding_one_app_is_not_consent_to_share_the_app_list() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut fx = Fixture::new();
        let _env = background_env(&mut fx, crate::config::RunMode::Run);
        fx.settings.interactive_control_timeout_ms = 5_000;
        let mut state = crate::desktop::RunState::default();
        for (card, allow, input) in [
            ("bind-ok", true, json!({ "action": "bind", "app": "notepad" })),
            ("list-no", false, json!({ "action": "list" })),
            ("list-ok", true, json!({ "action": "list" })),
        ] {
            force_card_id(card);
            crate::control::write_permission_decision(&fx.control_file, card, allow, "", false, false).unwrap();
            let outcome = tool(&mut fx, &mut state, "desktop_bind", input).await;
            assert_eq!(outcome.ok, allow, "{card}: {}", outcome.message);
            assert!(state.screen_consented, "{card}: 연결한 앱의 화면 동의는 남는다");
        }
        assert_eq!(count(&fx.events(), "\"permissionRequest\""), 3);
    }

    /// L6: 이름이 여러 앱에 맞아도 창 제목은 목록 전송에 동의한 뒤에만 알려 준다.
    #[tokio::test]
    async fn an_ambiguous_app_name_does_not_leak_window_titles() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut fx = Fixture::new();
        let env = background_env(&mut fx, crate::config::RunMode::Run);
        fx.settings.interactive_control_timeout_ms = 5_000;
        let script = std::fs::read_to_string(&env.script).unwrap().replacen(
            r#""windows":["#,
            r#""windows":[{"hwnd":5,"pid":7,"exe":"notepad.exe","title":"Private diary","rect":[0,0,200,100]},"#,
            1,
        );
        std::fs::write(&env.script, script).unwrap();
        let mut state = crate::desktop::RunState::default();
        let bind = json!({ "action": "bind", "app": "notepad" });
        let refused = tool(&mut fx, &mut state, "desktop_bind", bind.clone()).await;
        assert_eq!(refused.result["reason"], "ambiguous", "{}", refused.result);
        assert!(!format!("{} {}", refused.message, refused.result).contains("Private diary"), "{}", refused.result);
        force_card_id("list-ok");
        crate::control::write_permission_decision(&fx.control_file, "list-ok", true, "", false, false).unwrap();
        assert!(tool(&mut fx, &mut state, "desktop_bind", json!({ "action": "list" })).await.ok);
        let told = tool(&mut fx, &mut state, "desktop_bind", bind).await;
        assert!(told.result["titles"].to_string().contains("Private diary"), "{}", told.result);
    }

    /// plan/45 F-08: 앞 요청이 끝나지 않아 보내지 않은 것을 "눌렸는지 모름"으로 알리지 않는다.
    #[tokio::test]
    async fn a_busy_ui_automation_reports_that_nothing_was_sent() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut fx = Fixture::new();
        let env = background_env(&mut fx, crate::config::RunMode::Auto);
        let script = std::fs::read_to_string(&env.script).unwrap().replacen('{', r#"{"invoke_busy":true,"#, 1);
        std::fs::write(&env.script, script).unwrap();
        let mut state = crate::desktop::RunState::default();
        bound_and_seen(&mut fx, &mut state).await;
        let outcome = tool(&mut fx, &mut state, "desktop_act", button_click("click")).await;
        assert_eq!(outcome.result["stopped"], "busy", "{}", outcome.result);
        assert!(env.input_ops().is_empty(), "창 메시지로 대신 누르지도 않는다: {:?}", env.input_ops());
    }

    #[tokio::test]
    async fn a_declined_binding_shares_and_sends_nothing() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut fx = Fixture::new();
        let env = background_env(&mut fx, crate::config::RunMode::Run);
        fx.settings.interactive_control_timeout_ms = 5_000;
        let mut state = crate::desktop::RunState::default();
        force_card_id("bind-no");
        crate::control::write_permission_decision(&fx.control_file, "bind-no", false, "", false, false).unwrap();
        let bound = tool(&mut fx, &mut state, "desktop_bind", json!({ "action": "bind", "app": "notepad" })).await;
        assert!(!bound.ok && state.bound.is_none() && !state.screen_consented, "{}", bound.message);
        let shot = tool(&mut fx, &mut state, "desktop_screenshot", json!({})).await;
        assert!(!shot.ok && shot.images.is_empty() && shot.result["stopped"] == "no-target-app", "{} {}", shot.message, shot.result);
        let act = tool(&mut fx, &mut state, "desktop_act", button_click("click")).await;
        assert!(!act.ok && env.input_ops().is_empty(), "{}", act.message);
    }

    #[tokio::test]
    async fn background_refuses_what_it_cannot_do_and_stops_on_covered_password_or_replaced_targets() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut fx = Fixture::new();
        let env = background_env(&mut fx, crate::config::RunMode::Auto);
        let mut state = crate::desktop::RunState::default();
        assert!(tool(&mut fx, &mut state, "desktop_bind", json!({ "action": "bind", "app": "notepad" })).await.ok);
        let early = tool(&mut fx, &mut state, "desktop_act", button_click("click")).await;
        assert!(!early.ok && early.message.contains("desktop_screenshot"), "{}", early.message);
        assert!(tool(&mut fx, &mut state, "desktop_screenshot", json!({})).await.ok);

        for (input, code) in [
            (json!({ "steps": [{ "action": "press", "text": "ctrl+s", "effect": "none" }] }), "modifier-needs-drive"),
            (json!({ "steps": [{ "action": "move", "x": 1, "y": 1, "effect": "none" }] }), "not-in-background"),
        ] {
            let outcome = tool(&mut fx, &mut state, "desktop_act", input).await;
            assert_eq!(outcome.result["stopped"], code, "{} {}", outcome.message, outcome.result);
        }
        assert!(env.input_ops().is_empty(), "{:?}", env.input_ops());

        // 비밀번호 칸이 있는 창에는 글을 넣지 않는다.
        background_screen(&env, 1, true, false);
        let typed = tool(&mut fx, &mut state, "desktop_act", json!({ "steps": [{ "action": "type", "text": "ab", "effect": "none" }] })).await;
        assert_eq!(typed.result["stopped"], "secret-field", "{}", typed.result);
        // plan/47 D-04: 글자 하나짜리 `press` 로도 넣지 않는다. `enter` 는 제출이라 보낸다.
        for key in ["a", "1", "space", "."] {
            let pressed = tool(&mut fx, &mut state, "desktop_act", json!({ "steps": [{ "action": "press", "text": key, "effect": "none" }] })).await;
            assert_eq!(pressed.result["stopped"], "secret-field", "{key}: {}", pressed.result);
        }
        assert!(env.input_ops().is_empty(), "{:?}", env.input_ops());
        let entered = tool(&mut fx, &mut state, "desktop_act", json!({ "steps": [{ "action": "press", "text": "enter", "effect": "none" }] })).await;
        assert!(entered.ok, "{} {}", entered.message, entered.result);
        assert_eq!(env.input_ops(), ["post", "post"]);
        let mut log = env.script.as_os_str().to_owned();
        log.push(".calls.jsonl");
        std::fs::remove_file(PathBuf::from(log)).unwrap();
        // 가려진 지점에는 좌표 메시지를 보내지 않는다.
        background_screen(&env, 1, false, true);
        let covered = tool(&mut fx, &mut state, "desktop_act", button_click("right_click")).await;
        assert_eq!(covered.result["stopped"], "off-target-window", "{}", covered.result);
        assert!(env.input_ops().is_empty(), "{:?}", env.input_ops());
        // 같은 PID 라도 다른 프로세스면 연결을 푼다.
        background_screen(&env, 2, false, false);
        let gone = tool(&mut fx, &mut state, "desktop_act", button_click("click")).await;
        assert_eq!(gone.result["stopped"], "target-gone", "{}", gone.result);
        assert!(state.bound.is_none() && env.input_ops().is_empty());
    }

    #[tokio::test]
    async fn background_dry_run_sends_nothing() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut fx = Fixture::new();
        let env = background_env(&mut fx, crate::config::RunMode::Auto);
        let mut state = crate::desktop::RunState::default();
        bound_and_seen(&mut fx, &mut state).await;
        state.force_dry_run = true;
        let outcome = tool(&mut fx, &mut state, "desktop_act", button_click("click")).await;
        assert!(outcome.ok && outcome.result["dryRun"] == true, "{} {}", outcome.message, outcome.result);
        assert!(env.input_ops().is_empty() && !state.session_started);
        // plan/47 D-03: 단계 목록과 미리보기가 나오고, 같은 묶음을 되풀이하면 멈춘다.
        let step = &outcome.result["steps"][0];
        assert_eq!((step["action"].as_str(), step["window"].as_str()), (Some("click"), Some("notepad.exe")), "{}", outcome.result);
        assert!(!step["events"].to_string().contains("mouse_move"), "{}", outcome.result);
        assert!(outcome.result["wouldNeedApproval"].is_boolean(), "{}", outcome.result);
        assert!(fx.events().iter().any(|e| e.contains("desktopDryRunPreview")), "{:?}", fx.events());
        let again = tool(&mut fx, &mut state, "desktop_act", button_click("click")).await;
        assert_eq!(again.result["stopped"], "dry-run-loop", "{}", again.result);
        assert!(env.input_ops().is_empty());
    }

    /// D-02: 꺼져 있는(기본) 기능은 모델이 이름을 불러도 실행되지 않는다 — `--yes` 여도 동의 카드·캡처가 없다.
    #[tokio::test]
    async fn a_disabled_desktop_never_captures_even_with_yes() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut fx = Fixture::new();
        assert!(!crate::desktop::DesktopSettings::from_settings(&fx.settings).enabled, "기본은 꺼짐");
        let script = fx.dir.join("fake.json");
        std::fs::write(&script, r#"{"display":{"primary":[0,0,8,8]},"frames":[{"color":[10,200,30]}]}"#).unwrap();
        std::env::set_var("CONNECT_DESKTOP_FAKE", &script);
        let mut state = crate::desktop::RunState::default();
        for name in ["desktop_screenshot", "desktop_act"] {
            let tc = ToolCall { id: "s".into(), name: name.into(), input: json!({}) };
            let run = run_desktop_tool(fx.ctx(true, true), &mut state, &tc, &json!({ "steps": [] })).await;
            let DesktopRun::Done(outcome) = run else { panic!("aborted") };
            assert!(!outcome.ok && outcome.images.is_empty(), "{name}: {}", outcome.message);
            assert!(outcome.message.contains("turned off"), "{name}: {}", outcome.message);
        }
        std::env::remove_var("CONNECT_DESKTOP_FAKE");
        assert!(!fx.dir.join("fake.json.calls.jsonl").exists(), "꺼져 있으면 캡처 호출이 0회");
        assert!(!state.screen_consented && !state.session_started);
        assert!(fx.events().is_empty(), "동의 카드도 화면 제어 표시도 없다: {:?}", fx.events());
    }

    /// D-02: 원격 서버 + 이미지 자동이면 화면이 가지 않으므로 캡처도 하지 않는다.
    #[tokio::test]
    async fn a_remote_server_with_auto_vision_never_captures() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut fx = Fixture::new();
        fx.settings.raw["desktop"] = json!({ "enabled": true });
        fx.settings.base_url = "https://api.example.com/v1".into();
        let script = fx.dir.join("fake.json");
        std::fs::write(&script, r#"{"display":{"primary":[0,0,8,8]},"frames":[{"color":[10,200,30]}]}"#).unwrap();
        std::env::set_var("CONNECT_DESKTOP_FAKE", &script);
        let mut state = crate::desktop::RunState::default();
        let tc = ToolCall { id: "s".into(), name: "desktop_screenshot".into(), input: json!({}) };
        let run = run_desktop_tool(fx.ctx(true, true), &mut state, &tc, &json!({})).await;
        std::env::remove_var("CONNECT_DESKTOP_FAKE");
        let DesktopRun::Done(outcome) = run else { panic!("aborted") };
        assert!(!outcome.ok && outcome.images.is_empty(), "{}", outcome.message);
        assert!(!fx.dir.join("fake.json.calls.jsonl").exists());
    }

    #[test]
    fn bulky_external_tools_move_behind_tool_search() {
        let def = |name: &str, size: usize| json!({ "type": "function", "function": { "name": name, "description": "d".repeat(size), "parameters": {} } });
        let external: std::collections::HashSet<&str> = ["mcp_a", "mcp_b"].into_iter().collect();
        let defs = vec![def("read_file", 100), def("mcp_a", 40_000), def("mcp_b", 40_000)];
        let mut settings = Settings::default();
        let fit = |settings: &Settings, unlocked: &str| {
            let (defs, _) = fit_tool_schemas(defs.clone(), &external, |n| n == unlocked, settings, 128_000, tools::VisibilityMode::Full);
            defs.iter().map(|d| d["function"]["name"].as_str().unwrap().to_string()).collect::<Vec<_>>()
        };
        assert_eq!(fit(&settings, ""), ["read_file", "tool_search"]);
        assert_eq!(fit(&settings, "mcp_b"), ["read_file", "mcp_b", "tool_search"]);
        settings.raw = json!({ "toolSearch": { "enabled": "never" } });
        assert_eq!(fit(&settings, ""), ["read_file", "mcp_a", "mcp_b"]);
    }

    #[test]
    fn only_a_gate_envelope_counts_as_truncated() {
        let mut gate = ToolOutputGate::new(100);
        // `gated_display` 는 원본을 공용 데이터 폴더에도 적으므로 시험에서는 게이트만 직접 쓴다.
        let big = json!({ "content": "y".repeat(2000), "truncated": false }).to_string();
        let shown = gate.process("read_file", &big).envelope;
        assert!(gate_truncated(&shown), "게이트가 자른 결과는 잘린 것으로 본다");
        // read_file 자신의 `truncated` 필드(줄 수 한도)는 게이트 봉투가 아니다.
        assert!(!gate_truncated(&json!({ "content": "z", "truncated": true, "nextOffset": 5 })));
        assert!(!gate_truncated(&json!({ "content": "z", "truncated": false })));
    }
}
