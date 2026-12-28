//! CLI 인자 파싱 — 원본 `src/cli/CliArgs.ts` 의 핵심.
//!
//! 플래그 우선순위: **명시 플래그 > 설정 파일 > 환경변수 > 기본값**.
//! 빈 값은 **전혀 넘기지 않는다** — 빈 문자열이 기본값을 덮어쓰면 안 된다.

use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct CliArgs {
    pub command: String,
    pub prompt: Option<String>,
    pub prompt_file: Option<PathBuf>,
    pub output_format: String,
    pub host_language: Option<String>,
    pub session: Option<PathBuf>,
    pub control_file: Option<PathBuf>,
    pub interactive_control: bool,
    pub terminal: bool,
    pub yes: bool,
    /// D-2: 상주 데몬 모드 — 턴 완료 후 종료하지 않고 control.inbox 의 다음 프롬프트를 대기한다.
    pub daemon: bool,
    /// 앱이 띄워 둔 MCP 서버를 쓰는 통로 폴더 (`mcp_host`).
    pub host_mcp: Option<PathBuf>,
    pub cwd: Option<PathBuf>,
    pub config: Option<PathBuf>,
    pub client_instance: Option<String>,
    /// `--prompt-id a[,b…]` — 호스트 화면이 첫 지시에 붙인 id (원본 R183-07). 웹뷰 `streamStart.promptIds` 로 돌려준다.
    pub prompt_ids: Vec<String>,
    pub context_store_disabled: bool,
    /// 원본에서 실행 기록(`memory.md`)을 끄는 옵션. 이 엔진은 그 기록을 만들지 않아 받기만 한다.
    pub memory_log_disabled: bool,
    pub engine: Option<String>,
    pub base_url: Option<String>,
    pub model: Option<String>,
    pub think: Option<String>,
    pub top_p: Option<String>,
    pub top_k: Option<String>,
    pub reasoning_effort: Option<String>,
    pub permission_mode: Option<String>,
    pub mode: Option<String>,
    pub output_language: Option<String>,
    pub asset_base: Option<String>,
    pub session_action: Option<String>,
    pub session_id: Option<String>,
    pub session_title: Option<String>,
    pub attach_input: Option<String>,
    pub agent_manager_action: Option<String>,
    pub agent_manager_payload: Option<String>,
    // 원본 CliArgs.ts 가 받는 플래그 — 파싱 실패(모르는 플래그·잘못된 값)는 exit 2.
    pub profile: Option<String>,
    pub server: Option<String>,
    pub format: Option<String>,
    pub answer: Option<String>,
    pub memory_log: Option<String>,
    pub interrupt_mode: Option<String>,
    pub tool_os: Option<String>,
    pub strict: bool,
    /// 기동 단계별 시간을 로그 폴더에 남긴다(plan2 P2-7). `--profile` 과는 다르다.
    pub profile_startup: bool,
    pub allow_unlisted_model: bool,
    pub help: bool,
    pub version: bool,
    pub help_target: Option<String>,
    /// `sessions list|export` — 원본 positional[1].
    pub sessions_action: Option<String>,
    // help 가 광고하는 플래그 — 원본 파서도 받기만 하는 것들이 있다 (CliOptions 필드).
    // 파싱 실패(exit 2) 를 막는 것이 이 자리의 몫이다 (QA BUG-001). 아래 두 개는
    // 이 저장소에 소비처가 이미 있다 (Settings.max_iterations · Settings.temperature).
    pub max_iterations: Option<String>,
    pub temperature: Option<String>,
    // 그 밖의 것은 파서만 통과시킨다 — 이 저장소에 그 값을 읽는 곳이 없다.
    pub timeout: Option<String>,
    pub context_tokens: Option<String>,
    pub phase_max_iterations: Option<String>,
    pub auto_continue_until_complete: Option<String>,
    pub max_auto_continues: Option<String>,
    pub memory_rollup_after: Option<String>,
    pub interactive_control_timeout: Option<String>,
}

/// 원본 `CONNECT_CODE_VERSION` — 이 워크스페이스 버전.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// 원본 `CliArgumentError` — 파싱 실패는 exit 2 로 끝난다. 앞이 영어, 뒤가 한국어 글이다.
#[derive(Debug)]
pub struct CliArgumentError(pub String, String);

impl CliArgumentError {
    /// 지금 쓰는 언어의 글.
    pub fn message(&self) -> String {
        crate::i18n::tr(&self.1, &self.0)
    }
}

/// 원본 `enumValue` — 목록에 없는 값은 큰 소리로 거부한다.
fn enum_value(name: &str, value: &str, allowed: &[&str], shown: Option<&[&str]>) -> Result<String, CliArgumentError> {
    if allowed.contains(&value) {
        return Ok(value.to_string());
    }
    // `--mode`·`--permission-mode` 는 설정 파일과 같이 대소문자·앞뒤 공백을 받아들인다(plan/43 R-23). 다른 값은 원본대로 엄격하다.
    if matches!(name, "mode" | "permission-mode") {
        let canonical = crate::schema::canonical_enum(value, allowed);
        if allowed.contains(&canonical.as_str()) {
            return Ok(canonical);
        }
    }
    let options = shown.unwrap_or(allowed).join(", ");
    Err(CliArgumentError(
        format!("Invalid value for --{name}: {value} (expected one of: {options})"),
        format!("--{name} 값이 올바르지 않습니다: {value} — 가능한 값: {options}"),
    ))
}

/// 원본 `numberValue` — 유한하지 않거나 범위 밖이면 거부 (BUG-013: 상한 f64::MAX 는 읽기 쉽게 표기).
fn number_value(name: &str, raw: &str, min: f64, max: f64) -> Result<f64, CliArgumentError> {
    let (range, range_ko) = if max >= f64::MAX / 2.0 {
        (format!(">= {min}"), format!("{min} 이상의"))
    } else {
        (format!("in [{min}, {max}]"), format!("{min}~{max} 범위의"))
    };
    match raw.parse::<f64>() {
        Ok(value) if value.is_finite() && value >= min && value <= max => Ok(value),
        _ => Err(CliArgumentError(
            format!("Invalid value for --{name}: expected a finite number {range}."),
            format!("--{name} 값이 올바르지 않습니다: {range_ko} 숫자여야 합니다."),
        )),
    }
}

/// `main` 이 처리하는 명령 이름.
pub const COMMANDS: &[&str] = &[
    "run", "doctor", "set-api-key", "models", "agents", "sessions", "help", "version", "ui-html", "ui-i18n", "ui-init",
    "ui-sessions", "ui-session", "ui-attach", "ui-agent-manager",
];

/// 도움말·버전 표시 옵션이 명령 자리에 온 것도 명령으로 본다.
pub fn is_command(name: &str) -> bool {
    COMMANDS.contains(&name) || matches!(name, "--help" | "-h" | "--version" | "-v" | "-V")
}

/// `--think` 와 `CONNECT_CODE_THINK_MODE` 가 받는 값.
pub const THINK_VALUES: &[&str] = &["off", "auto", "xhigh", "medium", "low", "always", "mid"];

/// `--context-tokens` 상한 — 이보다 큰 값은 오타로 본다 (BUG-008).
const MAX_CONTEXT_TOKENS: f64 = 10_000_000.0;

/// 원본 `assertHttpUrl` — http(s) 주소 모양만 본다(연결 여부는 여기서 보지 않는다).
fn assert_http_url(label: &str, raw: &str) -> Result<String, CliArgumentError> {
    if raw.trim().is_empty() {
        return Ok(raw.to_string());
    }
    let v = raw.trim();
    // 원본 `/^https?:\/\/[^\s/?#]/i` + hostname 존재.
    let lower = v.to_ascii_lowercase();
    let after = match lower.strip_prefix("http://").or_else(|| lower.strip_prefix("https://")) {
        Some(rest) => rest,
        None => return Err(url_err(label, raw)),
    };
    let host: String = after
        .chars()
        .take_while(|c| !matches!(c, '/' | '?' | '#'))
        .collect();
    let ok = !host.is_empty() && !host.chars().next().map_or(true, |c| c.is_whitespace());
    if !ok {
        return Err(url_err(label, raw));
    }
    Ok(raw.to_string())
}

fn url_err(label: &str, raw: &str) -> CliArgumentError {
    CliArgumentError(
        format!("Invalid URL for {label}: {raw} (expected an http:// or https:// address such as http://127.0.0.1:8000/v1 — add the http:// prefix if it is missing)"),
        format!("{label} 값이 올바른 주소가 아닙니다: {raw} — http:// 또는 https:// 로 시작해야 합니다(예: http://127.0.0.1:8000/v1). http:// 가 빠졌다면 앞에 붙이세요."),
    )
}

/// 원본 `sessionPathValue` — Windows 파일 이름에 허용하지 않는 문자 검사.
fn session_path_value(raw: &str) -> Result<String, CliArgumentError> {
    if !cfg!(windows) {
        return Ok(raw.to_string());
    }
    // 원본 순서: \\?\ → UNC 프리픽스 → 드라이브 문자. 이걸 빼면 정상 경로가 거부된다.
    let mut rest = raw;
    rest = rest
        .strip_prefix("\\\\?\\")
        .or_else(|| rest.strip_prefix("\\\\?\\"))
        .unwrap_or(rest);
    if let Some(after) = rest.strip_prefix("\\\\") {
        let seg1: String = after.chars().take_while(|c| *c != '\\' && *c != '/').collect();
        if let Some(r3) = after[seg1.len()..].strip_prefix('\\').or_else(|| after[seg1.len()..].strip_prefix('/')) {
            let seg2: String = r3.chars().take_while(|c| *c != '\\' && *c != '/').collect();
            rest = &r3[seg2.len()..];
        }
    }
    if rest.len() >= 2 && rest.as_bytes()[0].is_ascii_alphabetic() && rest.as_bytes()[1] == b':' {
        rest = &rest[2..];
    }
    let bad = rest
        .chars()
        .find(|c| matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*' | '\0'..='\u{1f}'));
    if let Some(c) = bad {
        let shown = if c <= '\u{1f}' { "control character".to_string() } else { c.to_string() };
        return Err(CliArgumentError(
            format!("--session path contains a character Windows does not allow in file names ({shown}): {raw}"),
            format!("--session 경로에 Windows 가 파일 이름에 허용하지 않는 문자가 있습니다({shown}): {raw}"),
        ));
    }
    Ok(raw.to_string())
}

/// 원본 `printHelp` 텍스트 — 기준선 커밋의 것 그대로(Quick start 블록만 26차 QA UX-04로 추가).
pub fn print_help() -> String {
    let auto_note = "\n                                    (default: run = 일반 작업·네트워크는 승인 없이 실행하고 삭제 명령·민감 파일·작업공간 밖 읽기/쓰기·위험 명령은 확인 ·\n                                    runs ordinary edits, commands and network tools without asking, while delete commands, sensitive files,\n                                    reads or writes outside the folder and risky commands still ask unless --yes or dangerFullAccess is set.\n                                    auto = ALL permissions without asking, including those (⚠ use it only where that is acceptable;\n                                    readOnly and plan still block, and questions to you are still asked).\n                                    plan/edit/multi-edit ask in interactive mode.\n                                    Use --permission-mode readOnly when nothing may change)";
    // 26차 QA(2026-12-06, UX-04): 원본에도 없던 블록이다 — 전체 `--help`가 파워유저에겐
    // 충분해도 처음 쓰는 사람에겐 압도적이라는 실측(§3 첫 사용자 경험 6/10)에 대한 최소 추가.
    // 아래 명령 전체 목록·순서는 원본 그대로 바꾸지 않는다.
    let quick_start = "Quick start:\n  connect-code-cli run \"<prompt>\" --base-url <http://host:port/v1> --model <id>\n                              (sends one prompt, prints the answer, exits — see \"run --help\")\n  connect-code-cli doctor --output-format tty\n                              (checks whether that server answers before running anything)\n\n";
    format!(
        "connect-code-cli\n\n{quick_start}Commands:\n  help [command]             (usage of one command: run | doctor | models | sessions;\n                              \"<command> --help\" does the same)\n  run <prompt>\n  run -                      (read the prompt from standard input — for prompts longer than the\n                              command line allows; see \"run --help\")\n  run --prompt-file <absolute path>   (read the prompt from a file; same limits as \"run -\")\n  models\n  set-api-key [--profile <id>] [--base-url <url>]   (read the API key from standard input and store it for that server\n                              (default: the configured one); never shown or put on the command line. Or set CONNECT_CODE_API_KEY)\n  doctor [--strict]          (--strict: exit 1 when the diagnosis is not \"ok\", e.g. the server\n                              is unreachable; without it doctor prints the report and exits 0)\n  sessions list              (id, updated, file, workspace — tab separated;\n                              add --session <path> to list the chats stored beside that file;\n                              add --cwd <path> to keep only the chats of that workspace)\n  sessions export --session <path> --format markdown|json\n  --version | -v | -V | version   (print the version)
  agents [list|test <id>|validate]   (multi-agent management mode: show, probe or validate agents_config.json)\n\nHost integration (used by the editor extensions, not needed by hand):\n  ui-html --asset-base <url> (chat webview page; assets are served by the host)\n  ui-i18n                    (i18n:update payload for the chat webview)\n  ui-init                    (init + modelsList + modeState payloads for the chat webview)\n  ui-sessions                (sessionList payload for the chat webview)\n  ui-session new|load <id>   (switch chats; emits clearChat + restoreMessages + sessionRestored)\n  ui-session restore         (redraw the ACTIVE chat without switching — what a host calls on\n                              startup so a restored window is not blank while the model still\n                              has the context)\n\nGlobal options:\n  --profile <id-or-label>\n  --engine <openai-compat|anthropic>\n  --base-url <url>\n  --server <url>            (alias of --base-url)\n  --model <id>\n  --permission-mode <readOnly|workspaceWrite|dangerFullAccess>\n                                 (readOnly blocks writes, shell and network in every mode. workspaceWrite\n                                 keeps file tools inside the folder: reading outside it asks first\n                                 (readOnly too; attachments and skill folders stay open) and is refused\n                                 when nobody can answer, unless --yes. Shell commands are not confined,\n                                 but one that shows a path outside the folder asks first and is refused when\n                                 nobody can answer, unless --yes. That check is best-effort static inspection:\n                                 variables, scripts and programs can hide a path, so use readOnly for strict\n                                 guarantees)\n  --output-format <tty|json|webview>   (webview is for editor hosts; json|webview also\n                                 enable the control file below)\n  --mode <plan|edit|multi-edit|run|auto>{auto_note}\n                                 (run skips the cards for ordinary edits, commands and network tools; auto skips every card, including deletions, sensitive files, outside-folder paths, risky commands and screen control.\n                                 Set run.confirmCritical=true to make run ask before network tools. Without anyone to answer (no terminal, no host) it never waits: the request\n                                 follows permissions.nonInteractive.defaultAction - auto approves, deny refuses with a clear message - so\n                                 unattended /goal and /autopilot runs always finish; --yes approves it too)\n  --cwd <path>\n  --timeout <seconds>        (one model request, including its retries)\n  --context-tokens <n>       (declared model context window, at most 10000000; also CONNECT_CODE_CONTEXT_TOKENS)\n  --max-iterations <n>       (total for this run, including auto-continue)\n  --phase-max-iterations <n>  (per-phase turn cap for /plan-execute and /autopilot — the whole plan gets n × phases turns; default 40)\n  --auto-continue-until-complete <true|false>\n  --max-auto-continues <n>\n  --think <off|auto|low|medium|xhigh>  (thinking level, weakest to strongest; also\n                                 CONNECT_CODE_THINK_MODE; default off)\n  --temperature <0-2>\n  --top-p <0-1>\n  --top-k <n>\n  --session <path>\n  --answer <value>\n  --memory-log <path>            (accepted for compatibility; has no effect in this build)\n  --memory-log-disabled          (accepted for compatibility; this build keeps no memory log. Notes saved with\n                                 /notepad and /project-memory are still sent)\n  --context-store-disabled       (do not use the context store for this run; parallel\n                                 workers pass it)\n  --client-instance <kind:id>    (accepted for compatibility; this build does not use it, so it has no effect)\n  --prompt-id <id[,id…]>         (host-assigned ids of the first instruction; echoed back as\n                                 streamStart.promptIds with --output-format webview)\n  --memory-rollup-after <days>   (accepted for compatibility; this build has no memory roll-up, so it has no effect)\n  --tool-os <windows|mac|linux>  (accepted for compatibility; tools always run in the host shell — PowerShell on Windows, sh elsewhere)\n  --interrupt-mode <queue|inject|abort-redirect>  (accepted for compatibility; each follow-up prompt carries its own mode)\n  --config <path>                (settings file: VS Code settings.json, dotted keys, or\n                                 nested JSON, also {{\"connectCode\":{{…}}}}. Order of precedence: options >\n                                 this file (and the saved key) > environment variables\n                                 CONNECT_* / CONNECT_CODE_* > the shared .env file > defaults.\n                                 CONNECT_CODE_PROFILE picks the profile. In .env the data folder\n                                 cannot be moved; CONNECT_CODE_LOG_DIR works there. Unread top-level keys are reported\n                                 on stderr)\n  --queue-control-file <path>    (queue/steer/stop a running turn by writing to this file;\n                                 read ONLY with --output-format json|webview)\n  --terminal                     (ask permission and question cards on this terminal; turned on
                                 automatically when run is started from a terminal without --yes,
                                 --interactive-control or --daemon)
  --interactive-control          (with --output-format json: answer permission/question\n                                 requests by writing {{\"responses\":[…]}} to the control file;\n                                 the entry format is in \"run --help\")\n  --interactive-control-timeout <ms>  (default 300000, min 1000; falls back to the usual\n                                 non-interactive behavior when no answer arrives)\n  --yes                          (approve permission requests automatically, including delete\n                                 and outside-workspace confirmations; critical system commands stay blocked;\n                                 use --mode run or edit without --yes to keep confirmations.\n                                 Does NOT cover workspace execution items — plugin adapters, local programs,\n                                 language servers, agent server settings: those\n                                 always need a one-time `run \"/hooks trust\"` or an interactive/host approval\n                                 screen, with or without --yes, by design)\n  --profile-startup              (write startup phase timings to the logs folder; also CONNECT_CODE_PROFILE_STARTUP=1)\n  --allow-unlisted-model         (do not fail when the server answers as a different model\n                                 than --model asked for; without it such a run still prints\n                                 its answer but exits 2, so scripts notice the substitution)\n"
    )
}

/// 원본 `subcommandHelp` — run/doctor/models/sessions 네 개.
pub fn subcommand_help(command: &str) -> Option<&'static str> {
    match command {
        "run" => Some("Usage: connect-code-cli run <prompt> [options]\n       connect-code-cli run - [options]                         (read the prompt from standard input)\n       connect-code-cli run --prompt-file <absolute path> [options]\n\nSends one prompt (or a slash command such as \"/help\") to the configured model, prints the answer, and exits.\n\nWhere the prompt can come from (use exactly one):\n  <prompt>                   an argument. The operating system limits it (about 32,000 characters on Windows).\n  -                          standard input, until it ends: type prompt.txt | connect-code-cli run -\n                             UTF-8 (a BOM is removed) or UTF-16 with a BOM; at most 64 MB; not a terminal.\n  --prompt-file <path>       a regular file (not a link) given as an ABSOLUTE path; same encoding and size rules.\nEmpty input is refused (exit 2) before anything is sent.\n\nExit codes: 0 done · 1 the run or the slash command failed · 2 bad argument or the server answered as another model ·\n            130 interrupted (Ctrl+C).\n\nOutput: --output-format json (default; one JSON event per line, always ending with a \"summary\" line) | webview (messages for editor hosts) | tty (answer on stdout, progress on stderr).\n\nAnswering permission and question cards without a terminal (--output-format json|webview, with --interactive-control):\n  Write a JSON file to the path given by --queue-control-file. It is read once and then removed. A host that writes\n  many messages should put one file per message in \"<that path without .json>.inbox/\".\n    { \"prompts\":   [ \"text\", { \"text\": \"…\", \"mode\": \"queue|inject|abort-redirect\", \"model\": \"id\" } ],\n      \"responses\": [\n        { \"kind\": \"permission\", \"requestId\": \"<request.requestId of permissionRequest event>\",\n          \"approved\": true, \"reason\": \"optional\", \"rememberForRun\": true },\n        { \"kind\": \"question\", \"questionId\": \"<event.requestId of userQuestion event>\", \"answer\": \"text\" }\n      ] }\n  \"approved\" must be a real boolean (a string is ignored); \"rememberForRun\" counts only when it is exactly true;\n  \"answer\" must not be empty. \"remember\": true on a permission response\n  is \"allow always\" for this folder.\n  To stop the running turn send { \"prompts\": [ { \"text\": \" \", \"mode\": \"abort-redirect\" } ] }; with --daemon,\n  { \"shutdown\": true } ends the process. Entries that do not match this shape are ignored; an id that is unknown or already\n  answered is reported on stderr as \"[control] response for unknown or already-settled id …\".\n  \"prompts\" alone also works without --interactive-control. Without an answer within\n  --interactive-control-timeout (default 300000 ms, min 1000) the usual non-interactive behavior applies.\n\nGlobal options (--config, --base-url/--server, --model, --cwd, --mode, …) are listed by `connect-code-cli help`.\n"),
        "doctor" => Some("Usage: connect-code-cli doctor [--strict] [options]\n\nPrints a diagnostic report: the active profile and server (reachable or not, whether the configured model is served),\nthe context window probe, the data folder, the memory log, optional integrations and skills. Nothing is written\ninto the workspace.\n\nOutput: --output-format json (default; one JSON object) | tty (a short human report; the first line, \"doctor: ok\" or\n\"doctor: attention - …\", carries the verdict).\n\nExit codes: 0 after printing the report, even when the server is off (with --output-format tty, that first line carries\nthe verdict). With --strict the exit code is 1 when the report is not ok (\"ok\":true in json, \"doctor: ok\" in tty) — for\nscripts and CI that must stop on a failed diagnosis. 2 for a bad argument.\n\nGlobal options (--config, --base-url/--server, --model, --cwd, --mode, …) are listed by `connect-code-cli help`.\n"),
        "models" => Some("Usage: connect-code-cli models [options]\n\nAsks the active server which models it serves and prints one id per line.\n\nExit codes: 0 listed · 1 the server did not answer (the message names the address) · 2 bad argument.\n\nGlobal options (--config, --base-url/--server, --model, --cwd, --mode, …) are listed by `connect-code-cli help`.\n"),
        "sessions" => Some("Usage: connect-code-cli sessions list [--session <path>] [--cwd <path>]\n       connect-code-cli sessions export --session <path> --format markdown|json\n\n  list     one chat per line, tab separated: id, updated, file, workspace. Without --session it lists the chats stored\n           beside the default chat file (chats of every workspace share that folder); with --session <path> it lists the\n           chats stored beside that file. --cwd <path> keeps only the chats whose workspace is that folder (chats whose\n           workspace is unknown are left out; a note on stderr says how many).\n  export   prints the chat in --session <path> (default: the active chat) as Markdown or JSON.\n\nExit codes: 0 done · 1 the chat file is missing or unreadable · 2 bad argument.\n\nGlobal options (--config, --base-url/--server, --model, --cwd, --mode, …) are listed by `connect-code-cli help`.\n"),
        _ => None,
    }
}

impl CliArgs {
    /// 파싱 실패는 `CliArgumentError` (exit 2). help/version 은 플래그로 표시하고 호출자가 처리한다.
    pub fn parse(argv: &[String]) -> Result<Self, CliArgumentError> {
        let mut a = CliArgs {
            command: String::new(),
            prompt: None,
            prompt_file: None,
            output_format: "json".into(),
            host_language: None,
            session: None,
            control_file: None,
            interactive_control: false,
            terminal: false,
            yes: false,
            daemon: false,
            host_mcp: None,
            cwd: None,
            config: None,
            client_instance: None,
            prompt_ids: Vec::new(),
            context_store_disabled: false,
            memory_log_disabled: false,
            engine: None,
            base_url: None,
            model: None,
            think: None,
            top_p: None,
            top_k: None,
            reasoning_effort: None,
            permission_mode: None,
            mode: None,
            output_language: None,
            asset_base: None,
            session_action: None,
            session_id: None,
            session_title: None,
            attach_input: None,
            agent_manager_action: None,
            agent_manager_payload: None,
            profile: None,
            server: None,
            format: None,
            answer: None,
            memory_log: None,
            interrupt_mode: None,
            tool_os: None,
            strict: false,
            profile_startup: false,
            allow_unlisted_model: false,
            help: false,
            version: false,
            help_target: None,
            sessions_action: None,
            max_iterations: None,
            temperature: None,
            timeout: None,
            context_tokens: None,
            phase_max_iterations: None,
            auto_continue_until_complete: None,
            max_auto_continues: None,
            memory_rollup_after: None,
            interactive_control_timeout: None,
        };
        let mut i = 0;
        let mut positional: Vec<String> = Vec::new();
        while i < argv.len() {
            let arg = &argv[i];
            match arg.as_str() {
                "--prompt-file" => {
                    i += 1;
                    a.prompt_file = Some(PathBuf::from(required_value("--prompt-file", argv.get(i))?));
                }

                "--host-language" => {
                    i += 1;
                    a.host_language = Some(argv.get(i).cloned().unwrap_or_default());
                }

                "--queue-control-file" => {
                    i += 1;
                    a.control_file = Some(PathBuf::from(argv.get(i).cloned().unwrap_or_default()));
                }
                "--interactive-control" => a.interactive_control = true,
                "--terminal" => a.terminal = true,
                "--yes" => a.yes = true,
                "--daemon" | "--keep-alive" => a.daemon = true,
                "--host-mcp" => {
                    i += 1;
                    a.host_mcp = Some(PathBuf::from(required_value("--host-mcp", argv.get(i))?));
                }
                "--cwd" => {
                    i += 1;
                    a.cwd = Some(PathBuf::from(required_value("--cwd", argv.get(i))?));
                }
                "--config" => {
                    i += 1;
                    a.config = Some(PathBuf::from(required_value("--config", argv.get(i))?));
                }
                // 표시를 위한 값이라 실행을 막지 않는다 — 값이 없거나 `--` 로 시작하면(다음 플래그) 먹지 않고,
                // 먹은 값 중 모양이 틀린 id 는 버린다 (원본 CliArgs `prompt-id`).
                "--prompt-id" => {
                    if let Some(next) = argv.get(i + 1) {
                        if !next.starts_with("--") {
                            i += 1;
                            a.prompt_ids = next
                                .split(',')
                                .filter(|s| crate::p16_admission::is_prompt_client_id(s))
                                .map(String::from)
                                .collect();
                        }
                    }
                }
                "--client-instance" => {
                    i += 1;
                    a.client_instance = Some(argv.get(i).cloned().unwrap_or_default());
                }
                "--context-store-disabled" => a.context_store_disabled = true,
                "--memory-log-disabled" => a.memory_log_disabled = true,


                "--model" => {
                    i += 1;
                    a.model = Some(required_value("--model", argv.get(i))?);
                }



                "--reasoning-effort" => {
                    i += 1;
                    a.reasoning_effort = Some(argv.get(i).cloned().unwrap_or_default());
                }



                "--asset-base" => {
                    i += 1;
                    a.asset_base = Some(argv.get(i).cloned().unwrap_or_default());
                }
                "--attach-input" => {
                    i += 1;
                    a.attach_input = Some(argv.get(i).cloned().unwrap_or_default());
                }
                "--session" => {
                    i += 1;
                    a.session = Some(PathBuf::from(session_path_value(&required_value(
                        "--session",
                        argv.get(i),
                    )?)?));
                }
                "--base-url" => {
                    i += 1;
                    a.base_url = Some(assert_http_url("--base-url", &required_value("--base-url", argv.get(i))?)?);
                }
                "--server" => {
                    i += 1;
                    a.server = Some(assert_http_url("--server", &required_value("--server", argv.get(i))?)?);
                }
                "--engine" => {
                    i += 1;
                    a.engine = Some(enum_value(
                        "engine",
                        &argv.get(i).cloned().unwrap_or_default(),
                        &["openai-compat", "anthropic"],
                        None,
                    )?);
                }
                "--mode" => {
                    i += 1;
                    a.mode = Some(enum_value(
                        "mode",
                        &argv.get(i).cloned().unwrap_or_default(),
                        &["plan", "edit", "multi-edit", "run", "auto"],
                        None,
                    )?);
                }
                "--permission-mode" => {
                    i += 1;
                    a.permission_mode = Some(enum_value(
                        "permission-mode",
                        &argv.get(i).cloned().unwrap_or_default(),
                        &["readOnly", "workspaceWrite", "dangerFullAccess"],
                        None,
                    )?);
                }
                "--output-language" => {
                    i += 1;
                    a.output_language = Some(enum_value(
                        "output-language",
                        &argv.get(i).cloned().unwrap_or_default(),
                        &["auto", "ko", "en"],
                        None,
                    )?);
                }
                "--output-format" => {
                    i += 1;
                    a.output_format = enum_value(
                        "output-format",
                        &argv.get(i).cloned().unwrap_or_default(),
                        &["tty", "json", "webview"],
                        None,
                    )?;
                }
                "--think" => {
                    i += 1;
                    a.think = Some(enum_value(
                        "think",
                        &argv.get(i).cloned().unwrap_or_default(),
                        THINK_VALUES,
                        Some(&["off", "auto", "low", "medium", "xhigh"]),
                    )?);
                }
                "--top-p" => {
                    i += 1;
                    number_value("top-p", &argv.get(i).cloned().unwrap_or_default(), 0.0, 1.0)?;
                    a.top_p = argv.get(i).cloned();
                }
                "--top-k" => {
                    i += 1;
                    number_value("top-k", &argv.get(i).cloned().unwrap_or_default(), 0.0, 100000.0)?;
                    a.top_k = argv.get(i).cloned();
                }
                "--format" => {
                    i += 1;
                    a.format = Some(enum_value(
                        "format",
                        &argv.get(i).cloned().unwrap_or_default(),
                        &["markdown", "json"],
                        None,
                    )?);
                }
                "--interrupt-mode" => {
                    i += 1;
                    a.interrupt_mode = Some(enum_value(
                        "interrupt-mode",
                        &argv.get(i).cloned().unwrap_or_default(),
                        &["queue", "inject", "abort-redirect"],
                        None,
                    )?);
                }
                "--tool-os" => {
                    i += 1;
                    a.tool_os = Some(enum_value(
                        "tool-os",
                        &argv.get(i).cloned().unwrap_or_default(),
                        &["windows", "mac", "linux"],
                        None,
                    )?);
                }
                "--profile" => {
                    i += 1;
                    a.profile = Some(required_value("--profile", argv.get(i))?);
                }
                "--answer" => {
                    i += 1;
                    a.answer = Some(argv.get(i).cloned().unwrap_or_default());
                }
                "--memory-log" => {
                    i += 1;
                    a.memory_log = Some(argv.get(i).cloned().unwrap_or_default());
                }
                // help 가 광고하는 플래그 9종 — 원본은 받는다 (모르는 플래그는 exit 2).
                // 값 검증은 원본 `numberValue`/`enumValue` 와 같은 자리에서 한다.
                "--timeout" => {
                    i += 1;
                    let v = argv.get(i).cloned().unwrap_or_default();
                    number_value("timeout", &v, 0.001, f64::MAX)?;
                    a.timeout = Some(v);
                }
                "--context-tokens" => {
                    i += 1;
                    let v = argv.get(i).cloned().unwrap_or_default();
                    number_value("context-tokens", &v, 1.0, MAX_CONTEXT_TOKENS)?;
                    a.context_tokens = Some(v);
                }
                "--max-iterations" => {
                    i += 1;
                    let v = argv.get(i).cloned().unwrap_or_default();
                    number_value("max-iterations", &v, 1.0, 999.0)?;
                    a.max_iterations = Some(v);
                }
                "--phase-max-iterations" => {
                    i += 1;
                    let v = argv.get(i).cloned().unwrap_or_default();
                    number_value("phase-max-iterations", &v, 1.0, 999.0)?;
                    a.phase_max_iterations = Some(v);
                }
                "--auto-continue-until-complete" => {
                    i += 1;
                    let v = argv.get(i).cloned().unwrap_or_default();
                    if v != "true" && v != "false" {
                        return Err(CliArgumentError(
                            format!("Invalid value for --auto-continue-until-complete: expected true or false, got {v}"),
                            format!("--auto-continue-until-complete 값이 올바르지 않습니다: {v} — 가능한 값: true, false"),
                        ));
                    }
                    a.auto_continue_until_complete = Some(v);
                }
                "--max-auto-continues" => {
                    i += 1;
                    let v = argv.get(i).cloned().unwrap_or_default();
                    number_value("max-auto-continues", &v, 0.0, 1000.0)?;
                    a.max_auto_continues = Some(v);
                }
                "--temperature" => {
                    i += 1;
                    let v = argv.get(i).cloned().unwrap_or_default();
                    number_value("temperature", &v, 0.0, 2.0)?;
                    a.temperature = Some(v);
                }
                "--memory-rollup-after" => {
                    i += 1;
                    let v = argv.get(i).cloned().unwrap_or_default();
                    number_value("memory-rollup-after", &v, 0.0, f64::MAX)?;
                    a.memory_rollup_after = Some(v);
                }
                "--interactive-control-timeout" => {
                    i += 1;
                    let v = argv.get(i).cloned().unwrap_or_default();
                    number_value("interactive-control-timeout", &v, 1000.0, f64::MAX)?;
                    a.interactive_control_timeout = Some(v);
                }
                "--strict" => a.strict = true,
                "--profile-startup" => a.profile_startup = true,
                "--help" => a.help = true,
                "--version" => a.version = true,
                "--allow-unlisted-model" => a.allow_unlisted_model = true,
                "--auto-answer-default" => {}
                s if s.starts_with("--") => {
                    // 원본은 모르는 플래그를 큰 소리로 거부한다 (exit 2).
                    return Err(CliArgumentError(format!("Unknown option: {s}"), format!("알 수 없는 옵션입니다: {s}")));
                }
                _ => positional.push(arg.clone()),
            }
            i += 1;
        }
        if !positional.is_empty() {
            a.command = positional[0].clone();
            if a.command == "run" && positional.len() > 1 {
                a.prompt = Some(positional[1..].join(" "));
            }
            if a.command == "help" && positional.len() > 1 {
                a.help_target = Some(positional[1].clone());
            }
            if a.command == "sessions" && positional.len() > 1 {
                a.sessions_action = Some(positional[1].clone());
            }
            if a.command == "ui-i18n" && positional.len() > 1 && a.host_language.is_none() {
                a.host_language = Some(positional[1].clone());
            }
            if a.command == "ui-session" {
                // ui-session new|restore|load <id>
                if positional.len() > 1 {
                    a.session_action = Some(positional[1].clone());
                }
                if positional.len() > 2 {
                    a.session_id = Some(positional[2].clone());
                }
                if positional.len() > 3 {
                    a.session_title = Some(positional[3].clone());
                }
            }
            if a.command == "ui-agent-manager" || a.command == "agents" {
                // ui-agent-manager get|save|save-secret|test|models|import-skill|validate|export [json]
                if positional.len() > 1 {
                    a.agent_manager_action = Some(positional[1].clone());
                }
                if positional.len() > 2 {
                    a.agent_manager_payload = Some(positional[2..].join(" "));
                }
            }
        }
        if a.command.is_empty() {
            // 원본: 인자 없으면 전체 도움말 (exit 0).
            a.help = true;
        }
        Ok(a)
    }
}

impl CliArgs {
    /// `run` 전에 하는 옵션 조합 · 경로 검사 (실패는 exit 2 — 모델 호출 전에).
    ///
    /// - RC-6(실행 QA 4차 2026-12-03): `--interactive-control` 은 답을 `--queue-control-file` 로
    ///   받는다. 그 경로 없이 켜면 카드에 답할 방법이 없어 상한(기본 300초) 동안 그냥 멈췄다.
    /// - RC-11: `--session` 이 폴더면 모델 답을 받은 **뒤** 저장에서 "액세스 거부" 로 죽어 답과
    ///   json 의 summary 줄이 사라졌다. 보내기 전에 거절한다.
    pub fn validate_run_options(&self) -> Result<(), CliArgumentError> {
        if self.interactive_control && self.control_file.is_none() {
            return Err(CliArgumentError(
                "--interactive-control needs --queue-control-file <path>: answers to permission and question cards are read from that file (see \"run --help\")."
                    .to_string(),
                "--interactive-control 에는 --queue-control-file <경로> 가 필요합니다: 승인 · 질문 카드의 답을 그 파일에서 읽습니다(\"run --help\" 참조)."
                    .to_string(),
            ));
        }
        if let Some(session) = &self.session {
            if session.is_dir() {
                let shown = session.display();
                return Err(CliArgumentError(
                    format!("--session must be a file path, but this is a folder: {shown}"),
                    format!("--session 은 파일 경로여야 하는데 폴더입니다: {shown}"),
                ));
            }
        }
        Ok(())
    }
}

/// 값이 필요한 옵션 — 값이 없거나, 비었거나, 다음 옵션이면 거절한다.
///
/// 받아들이면 스크립트의 빈 변수가 기본 설정(다른 모델 · 서버 · 폴더)의 실행이 된다(BUG-013).
fn required_value(flag: &str, value: Option<&String>) -> Result<String, CliArgumentError> {
    match value {
        Some(v) if !v.trim().is_empty() && !v.starts_with("--") => Ok(v.clone()),
        _ => Err(CliArgumentError(format!("Missing value for {flag}."), format!("{flag} 에 값이 없습니다."))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_option_that_needs_a_value_refuses_none_empty_or_the_next_option() {
        for flag in ["--model", "--base-url", "--server", "--profile", "--session", "--cwd", "--config", "--prompt-file"] {
            for tail in [vec![flag], vec![flag, ""], vec![flag, "  "], vec![flag, "--yes"]] {
                let mut argv = vec!["run", "hi"];
                argv.extend(tail);
                let error = CliArgs::parse(&s(&argv)).err().unwrap_or_else(|| panic!("{argv:?} was accepted"));
                assert!(error.0.contains(flag), "{argv:?}: {}", error.0);
            }
        }
        let a = CliArgs::parse(&s(&["run", "hi", "--model", "m", "--profile", "p", "--cwd", "."])).unwrap();
        assert_eq!((a.model.as_deref(), a.profile.as_deref()), (Some("m"), Some("p")));
    }

    #[test]
    fn context_tokens_has_an_upper_bound() {
        let run = |value: &str| CliArgs::parse(&s(&["run", "hi", "--context-tokens", value]));
        assert!(run("8192").is_ok());
        assert!(run("10000000").is_ok());
        for bad in ["10000001", "999999999999", "0"] {
            assert!(run(bad).is_err(), "{bad}");
        }
    }

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn prompt_id_keeps_valid_ids_and_never_eats_the_next_flag() {
        // VS 2022 호스트가 첫 지시에 붙이는 `--prompt-id a[,b…]` (원본 CliArgs `prompt-id`).
        let a = CliArgs::parse(&s(&["run", "hi", "--prompt-id", "a1,-bad,b_2,x y", "--yes"])).unwrap();
        assert_eq!(a.prompt_ids, vec!["a1".to_string(), "b_2".to_string()]);
        assert!(a.yes, "id 목록 뒤의 플래그는 그대로 읽힌다");
        // 다음 토큰이 플래그면 먹지 않는다.
        let b = CliArgs::parse(&s(&["run", "hi", "--prompt-id", "--yes"])).unwrap();
        assert!(b.prompt_ids.is_empty());
        assert!(b.yes);
        assert!(CliArgs::parse(&s(&["run", "hi"])).unwrap().prompt_ids.is_empty());
    }

    #[test]
    fn parses_run_with_prompt() {
        let a = CliArgs::parse(&s(&[
            "run",
            "hello",
            "--output-format",
            "webview",
            "--session",
            "/tmp/s.json",
            "--queue-control-file",
            "/tmp/c.json",
            "--interactive-control",
            "--cwd",
            "/tmp/ws",
        ]))
        .unwrap();
        assert_eq!(a.command, "run");
        assert_eq!(a.prompt.as_deref(), Some("hello"));
        assert_eq!(a.output_format, "webview");
        assert!(a.interactive_control);
        assert_eq!(a.cwd.as_ref().unwrap(), std::path::Path::new("/tmp/ws"));
    }

    /// RC-6 · RC-11(실행 QA 4차): 조종 파일 없는 `--interactive-control`, 폴더인 `--session` 은
    /// 모델을 부르기 전에 거절한다.
    #[test]
    fn rc6_rc11_run_option_combinations_are_validated_up_front() {
        let ok = CliArgs::parse(&s(&["run", "hi", "--interactive-control", "--queue-control-file", "/tmp/c.json"])).unwrap();
        assert!(ok.validate_run_options().is_ok());
        let missing = CliArgs::parse(&s(&["run", "hi", "--interactive-control"])).unwrap();
        let e = missing.validate_run_options().unwrap_err();
        assert!(e.0.contains("--queue-control-file"), "{}", e.0);

        let dir = std::env::temp_dir().join(format!("connect-args-sessdir-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let d = dir.to_string_lossy().into_owned();
        let as_dir = CliArgs::parse(&s(&["run", "hi", "--session", &d])).unwrap();
        let e = as_dir.validate_run_options().unwrap_err();
        assert!(e.0.contains("folder"), "{}", e.0);
        let f = dir.join("session.json").to_string_lossy().into_owned();
        assert!(CliArgs::parse(&s(&["run", "hi", "--session", &f])).unwrap().validate_run_options().is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unknown_flags_are_rejected() {
        // 원본은 모르는 플래그를 큰 소리로 거부한다 (exit 2).
        let e = CliArgs::parse(&s(&["run", "hi", "--bogus-flag", "x"])).unwrap_err();
        assert!(e.0.contains("Unknown option: --bogus-flag"));
    }

    #[test]
    fn bad_enum_value_is_rejected() {
        let e = CliArgs::parse(&s(&["run", "hi", "--mode", "banana"])).unwrap_err();
        assert!(e.0.contains("Invalid value for --mode: banana"));
    }

    #[test]
    fn mode_flags_accept_case_and_spacing_like_the_config_file_does() {
        // plan/43 R-23: 설정 파일은 "AUTO"·" Run " 을 받는데 명령줄만 거부하던 것.
        let a = CliArgs::parse(&s(&["run", "hi", "--mode", "AUTO", "--permission-mode", "ReadOnly"])).unwrap();
        assert_eq!(a.mode.as_deref(), Some("auto"));
        assert_eq!(a.permission_mode.as_deref(), Some("readOnly"));
        // 다른 열거 옵션은 그대로 엄격하다.
        assert!(CliArgs::parse(&s(&["run", "hi", "--engine", "OPENAI-COMPAT"])).is_err());
    }

    #[test]
    fn bad_number_value_is_rejected() {
        let e = CliArgs::parse(&s(&["run", "hi", "--top-p", "abc"])).unwrap_err();
        assert!(e.0.contains("Invalid value for --top-p"));
    }

    #[test]
    fn help_and_version_are_flags() {
        let a = CliArgs::parse(&s(&["--version"])).unwrap();
        assert!(a.version);
        let a = CliArgs::parse(&s(&["--help"])).unwrap();
        assert!(a.help);
        let a = CliArgs::parse(&s(&["help", "run"])).unwrap();
        assert_eq!(a.help_target.as_deref(), Some("run"));
        let a = CliArgs::parse(&s(&[])).unwrap();
        assert!(a.help);
    }

    #[test]
    fn good_values_still_parse() {
        let a = CliArgs::parse(&s(&[
            "run", "hi", "--mode", "auto", "--top-p", "0.5", "--top-k", "64",
            "--permission-mode", "readOnly", "--engine", "anthropic", "--think", "low",
            "--output-format", "json", "--output-language", "ko", "--format", "markdown",
            "--interrupt-mode", "inject", "--tool-os", "windows", "--strict",
            "--allow-unlisted-model", "--answer", "yes", "--profile", "p1",
        ]))
        .unwrap();
        assert_eq!(a.mode.as_deref(), Some("auto"));
        assert_eq!(a.top_p.as_deref(), Some("0.5"));
        assert!(a.strict);
        assert!(a.allow_unlisted_model);

        let b = CliArgs::parse(&s(&["run", "hi"])).unwrap();
        assert!(!b.allow_unlisted_model);
    }

    #[test]
    fn ui_session_action() {
        let a = CliArgs::parse(&s(&["ui-session", "load", "abc-123"])).unwrap();
        assert_eq!(a.session_action.as_deref(), Some("load"));
        assert_eq!(a.session_id.as_deref(), Some("abc-123"));
    }
}
