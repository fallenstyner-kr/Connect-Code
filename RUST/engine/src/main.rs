//! Connect Code Rust engine — 엔트리포인트.
//!
//! 원본 `src/cli/main.ts` 에 해당하는 진입점. 하위 명령:
//!   run        — 프롬프트를 실행(엔진 루프)
//!   doctor     — 프로바이더 연결 진단
//!   models     — 모델 목록
//!   ui-html    — 웹뷰 페이지 HTML 출력
//!   ui-init    — `init` + `modelsList` 웹뷰 메시지 출력
//!   ui-sessions — 세션 목록 웹뷰 메시지 출력
//!   ui-session — 세션 전환(새 대화 / 복원 / 열기)
//!
//! 출력은 stdout 에 JSON Lines. `--output-format webview` 면 웹뷰 프로토콜 메시지,
//! `json` 면 런타임 이벤트 원문. stderr 는 진단 전용.

use connect_engine::{agent, args, config, doctor, i18n, provider, session, startup_prof, webview};

fn main() {
    connect_engine::control::note_engine_start();
    #[cfg(windows)]
    if let Some(code) = connect_engine::desktop::windows::apps::run_open_helper() {
        std::process::exit(code);
    }
    startup_prof::begin();
    let rt = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            eprint!("runtime: {e}\n");
            std::process::exit(1);
        }
    };
    let result = rt.block_on(run(cli_args_lossy()));
    if let Err(e) = &result {
        eprintln!("{}", i18n::localize(&e.to_string()));
    }
    let code = exit_code_of(result.is_ok());
    if let Some(path) = startup_prof::finish() {
        eprintln!("connect-engine: startup profile: {}", path.display());
    }
    // 25차 QA(2026-12-06, TEST-M1): 그냥 `rt` 를 드롭하면(스코프를 벗어나며) tokio 기본 동작상
    // 블로킹 풀의 미완료 작업(`"async":true` 훅 — `exec_gate.rs` 참조)이 끝나길 **무기한** 기다려,
    // 느린 비동기 훅만큼 CLI 프로세스 종료 자체가 늦어졌다(실측: 15초 훅 → 종료까지 17초).
    // `shutdown_timeout` 으로 짧게만 기다린다 — 보통의 빠른 알림/로깅 훅(설계 의도상 이게
    // 맞는 쓰임)은 이 안에 끝난다. 실측 확인: 이 유예를 넘기면 그 훅의 자식 프로세스는(콘솔에
    // 붙어 있어 부모 종료와 함께 끊긴다 — 독립 생존을 보장하지 않는다) 끝까지 못 갈 수 있다 —
    // "완료를 보장"하진 않지만 원래 버그(무기한 대기)보다는 훨씬 낫다.
    rt.shutdown_timeout(std::time::Duration::from_secs(2));
    // SH-08(코드감사 2026-12-01): `--daemon`이 아니든 턴마다 재기동하는 데몬이든, 스킬이
    // 띄운 MCP 자식이 엔진 종료 뒤에도 떠 있을 수 있었다(Windows 는 부모가 죽어도 자식을
    // 자동으로 거두지 않는다) — 종료 전에 정리한다.
    // 서브 에이전트가 빌려 쓰던 풀의 MCP 서버도 함께 끝낸다.
    connect_engine::mcp_pool::shared_pool().shutdown_all();
    connect_engine::model_server::shutdown_all();
    // 스킬 MCP 호출이 락을 쥔 채 멈춰 있으면 종료까지 멈춘다 — 잠깐만 기다린다.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        match connect_engine::p15_mcp_skill::shared_manager().try_lock() {
            Ok(mut mgr) => break mgr.stop_all(),
            Err(std::sync::TryLockError::Poisoned(p)) => break p.into_inner().stop_all(),
            Err(std::sync::TryLockError::WouldBlock) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(20))
            }
            Err(std::sync::TryLockError::WouldBlock) => break,
        }
    }
    std::process::exit(code);
}

/// 전체점검 QA(2026-12-04, crash-hunt): `std::env::args()`는 인자 하나라도 잘못된 유니코드
/// (예: 미짝 UTF-16 서로게이트)면 그 자리에서 panic(exit 101)한다 — `args_os()` + 손실 허용
/// 변환으로 바꿔, 깨진 인자는 글자를 잃을 수 있어도 최소한 panic 없이 파싱 단계(`CliArgs::parse`)
/// 까지 넘어가 사람이 읽을 수 있는 에러로 처리되게 한다.
fn cli_args_lossy() -> Vec<String> {
    std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect()
}

/// 종료 코드 — Ctrl+C 가 우선(130)이고, 그 다음 오류 1 · 모델 치환 2 · 정상 0. 오류로 끝난 실행도 Ctrl+C 였으면 130 이다.
fn exit_code_of(finished_ok: bool) -> i32 {
    use std::sync::atomic::Ordering::SeqCst;
    if agent::RUN_INTERRUPTED.load(SeqCst) {
        130
    } else if !finished_ok || agent::RUN_FAILED.load(SeqCst) {
        1
    } else if agent::RUN_MODEL_MISMATCH.load(SeqCst) {
        2
    } else {
        0
    }
}

/// 설정 파일의 언어, `auto` 면 호스트가 알려 준 언어를 쓴다. 둘 다 없으면 그대로 둔다.
fn use_ui_language(config: &Option<std::path::PathBuf>, host: Option<&str>) {
    if let Some(language) = config::peek_language(config).or(host.map(|_| config::Language::Auto)) {
        i18n::set_ui_language(language, host.unwrap_or(""));
    }
}

async fn run(argv: Vec<String>) -> anyhow::Result<()> {
    let mut args = match args::CliArgs::parse(&argv) {
        Ok(a) => a,
        Err(e) => {
            let given = |name: &str| {
                let at = argv.iter().position(|a| a == name || a.strip_prefix(name).is_some_and(|rest| rest.starts_with('=')))?;
                argv[at].split_once('=').map(|(_, value)| value.to_string()).or_else(|| argv.get(at + 1).cloned())
            };
            use_ui_language(&given("--config").map(Into::into), given("--host-language").as_deref());
            // 원본: 파싱 실패는 stderr 에 내고 exit 2.
            eprintln!("{}", e.message());
            std::process::exit(2);
        }
    };
    // 설정을 읽다가 나오는 안내 · 오류도 사용자가 고른 언어로 — 파일의 언어 값만 먼저 읽는다.
    use_ui_language(&args.config, args.host_language.as_deref());
    // 사람이 터미널에서 직접 실행하면 JSON 이벤트 대신 읽을 수 있는 출력을 낸다(35차 BUG-035).
    // 파이프·리다이렉트(호스트·스크립트)나 `--output-format` 지정은 그대로 JSON 이다.
    {
        use std::io::IsTerminal;
        let explicit = argv.iter().any(|a| a == "--output-format" || a.starts_with("--output-format="));
        // `sessions list` 의 기본은 탭으로 나눈 표다 — JSON 은 달라고 할 때만.
        if !explicit && args.command == "sessions" {
            args.output_format = "tty".into();
        }
        if !explicit
            && matches!(args.command.as_str(), "run" | "doctor" | "models")
            && std::io::stdout().is_terminal()
            && std::io::stdin().is_terminal()
        {
            args.output_format = "tty".into();
            // M-3: 사람이 앉아 있는 `run` 은 승인·질문 카드를 터미널에서 직접 받는다(`--terminal` 자동).
            // 자동 승인(`--yes`)·호스트 제어·daemon 은 사람 입력을 기다리지 않으므로 제외한다.
            if args.command == "run" && !args.yes && !args.interactive_control && !args.daemon {
                args.terminal = true;
            }
        }
    }
    // 원본 main.ts: 버전 한 줄 · 서브커맨드 도움말 · 전체 도움말 (명령 실행 전에).
    let c = args.command.as_str();
    if args.version || matches!(c, "--version" | "-v" | "-V" | "version") {
        println!("connect-code-cli {}", args::VERSION);
        return Ok(());
    }
    // 모르는 명령은 모르는 옵션처럼 한 줄과 exit 2 — `help 오타` · `오타 --help` 도 같다.
    let named = if c == "help" { args.help_target.as_deref() } else { Some(c) };
    if let Some(name) = named.filter(|name| !name.is_empty() && !args::is_command(name)) {
        eprintln!(
            "{}",
            i18n::tr(
                &format!("알 수 없는 명령입니다: {name}. `connect-code-cli help` 로 명령 목록을 보세요."),
                &format!("Unknown command: {name}. Run `connect-code-cli help` to see the commands."),
            )
        );
        std::process::exit(2);
    }
    let help_target = if c == "help" {
        args.help_target.clone()
    } else {
        Some(c.to_string())
    };
    let wants_subcommand = if c == "help" {
        args.help_target.is_some()
    } else {
        args.help || (argv.len() == 2 && argv[1] == "-h")
    };
    if wants_subcommand {
        if let Some(h) = help_target.as_deref().and_then(args::subcommand_help) {
            print!("{h}");
            return Ok(());
        }
    }
    if c != "help" && args.help {
        print!("{}", args::print_help());
        return Ok(());
    }
    if c.is_empty() || matches!(c, "help" | "--help" | "-h") {
        print!("{}", args::print_help());
        return Ok(());
    }
    match args.command.as_str() {
        "run" => {
            // 26차 QA(2026-12-06, UX-02): 아래 "빈 프롬프트" 등 조기 종료 메시지들은 지금까지
            // `agent::run_command`(설정을 읽고 `i18n::set_ui_language`를 거는 곳, agent.rs:386)
            // 보다 먼저 실행돼, 설정에 `language: "ko"`를 둬도 늘 영어로 나왔다(실측: 같은 실행
            // 안의 다른 메시지는 한국어인데 이 조기 종료 메시지만 영어 — 번역 사전이 없어서가
            // 아니라 사전에 키가 이미 있는데도 이 시점엔 아직 안 걸려 있었다). 설정을 조기
            // 종료 검사보다 먼저 읽어 언어를 먼저 고정한다 — 실패하면 그냥 기본값(영어)으로
            // 둔다(기존 동작과 동일, 조기 종료 자체를 막지 않는다).
            if args.memory_log.is_some() {
                eprintln!("{}", i18n::localize("--memory-log is accepted for compatibility but has no effect in this build"));
            }
            // A-06: loading settings reads the process folder's state, which copies legacy files
            // (storage::migrate_legacy_once). A run that is about to fail on a missing `--cwd` must
            // not do that — the check below reports the error (message in the default language).
            let cwd_missing = args.cwd.as_ref().is_some_and(|c| !c.is_dir());
            let early_settings = if cwd_missing { None } else { config::Settings::load_silent(&args.config).ok() };
            if let Some(s) = &early_settings {
                i18n::set_ui_language(s.language, args.host_language.as_deref().unwrap_or(""));
            }
            // 원본 `main.ts:163` — 빈 프롬프트로는 실행하지 않는다 (exit 2) 그리고 **AUTO 경고보다
            // 먼저** 둔다 (원본 주석 실측: 하지 않을 실행에 먼저 겁을 주는 것이 이상하다).
            // help 가 이미 광고한 규칙("Empty input is refused (exit 2)") 이 여기다 — 종전 것은
            // agent.rs 의 bail (exit 1) 만 잡고 있었고 경고가 먼저 나왔다 (A-1 차분 실측).
            // 둘 다 주면 하나가 말없이 버려진다 — 보내기 전에 거절한다.
            if args.prompt_file.is_some() && !args.prompt.as_deref().unwrap_or("").trim().is_empty() {
                eprintln!(
                    "{}",
                    i18n::tr(
                        "--prompt-file 과 지시 글(또는 -)은 함께 줄 수 없습니다. 하나만 주세요. 아무것도 보내지 않았습니다.",
                        "--prompt-file cannot be combined with a prompt text or `-`. Give one of them. Nothing was sent.",
                    )
                );
                std::process::exit(2);
            }
            if args.prompt_file.is_none()
                && args.prompt.as_deref().unwrap_or("").trim().is_empty()
            {
                eprintln!(
                    "{}",
                    i18n::localize("no prompt to send — give one as an argument, or pipe it into `run -`")
                );
                std::process::exit(2);
            }
            // `--prompt-file` 인자 오류(상대경로 · 디렉터리 · 미존재 · 빈 파일)는 AUTO 경고 전에 exit 2 로 거부한다.
            if let Some(pf) = &args.prompt_file {
                if let Err(msg) = agent::validate_and_read_prompt_file(pf) {
                    eprintln!("{}", i18n::localize(&msg));
                    std::process::exit(2);
                }
            }
            // RC-6 · RC-11(실행 QA 4차): 답할 수 없는 조종 채널 · 폴더인 세션 경로는 보내기 전에 exit 2.
            if let Err(e) = args.validate_run_options() {
                eprintln!("{}", e.message());
                std::process::exit(2);
            }
            // QA-36 BUG-001: 명시된 `--cwd` 가 존재하지 않으면 AUTO 경고를 내기 전에 즉시 실패한다.
            if let Some(explicit_cwd) = &args.cwd {
                if !explicit_cwd.is_dir() {
                    anyhow::bail!(
                        "{}: {}",
                        i18n::tr("작업 폴더를 찾을 수 없습니다", "Work folder not found"),
                        explicit_cwd.display()
                    );
                }
            }
            // 원본 `cli/main.ts` 는 AUTO 실행을 **막지 않고 적기만 한다** (스크립트·CI 용이라
            // 확인을 기다리면 쓰임 자체가 깨진다). stdout 은 순수 JSON — stderr 로 낸다.
            if let Some(s) = &early_settings {
                // `--terminal` 은 stdin 으로 카드에 답한다 — "승인 카드 없이 실행" 안내는 틀린 말이다.
                let is_interactive = connect_engine::tty::is_terminal()
                    || args.terminal
                    || (args.interactive_control
                        && matches!(args.output_format.as_str(), "json" | "webview"));
                if args.output_format != "webview" {
                    let effective_mode = args
                        .mode
                        .as_deref()
                        .and_then(|m| m.parse::<config::RunMode>().ok())
                        .unwrap_or(s.mode);
                    if let Some(w) = connect_engine::webview_state::AutoModeWarning::evaluate(
                        effective_mode == config::RunMode::Auto,
                        // 원본 `nonInteractive` — 파이프·CI 는 터미널이 아니다 (`tty::is_terminal`).
                        !is_interactive,
                    )
                    .to_event()
                    {
                        eprintln!("[auto] {}", w["text"].as_str().unwrap_or(""));
                    }
                    if let Some(text) = connect_engine::webview_state::edit_mode_headless_notice(
                        matches!(effective_mode, config::RunMode::Edit | config::RunMode::MultiEdit),
                        !is_interactive,
                    ) {
                        eprintln!("[mode] {text}");
                    }
                }
            }
            agent::run_command(&args).await
        }
        "doctor" => doctor(&args).await,
        "set-api-key" => set_api_key(&args),
        "models" => models(&args).await,
        "ui-html" => ui_html(&args),
        // 원본 `main.ts:491` — help 가 이미 광고하는 커맨드이고 원본 C# 호스트(UiHtmlLoader.LoadI18n)가
        // 실제로 부른다. 종전 것은 unknown command 로 떨어졌다 (help 의 자기 목록과 모순).
        "ui-i18n" => {
            let settings = config::Settings::load(&args.config)?;
            println!("{}", webview::i18n_message(&settings, &args.host_language));
            Ok(())
        }
        "ui-init" => ui_init(&args).await,
        "ui-sessions" => ui_sessions(&args),
        "ui-session" => ui_session(&args),
        "ui-attach" => ui_attach(&args),
        "ui-agent-manager" => ui_agent_manager(&args).await,
        "agents" => agents_cli(&args).await,
        "sessions" => sessions(&args),
        // 위에서 걸렀다 — `args::COMMANDS` 에만 있고 여기 없는 이름이 생기면 알린다.
        other => anyhow::bail!("Unknown command: {other}"),
    }
}

async fn doctor(args: &args::CliArgs) -> anyhow::Result<()> {
    let mut settings = config::Settings::load(&args.config)?;
    // U-5: 이 명령의 안내 문구(`i18n::tr`)가 설정 언어를 따르게 한다.
    i18n::set_ui_language(settings.language, args.host_language.as_deref().unwrap_or(""));
    settings.select_profile(args)?;
    settings.apply_cli(args);
    if let Some(why) = settings.mode_problem() {
        eprintln!("connect-engine: {why}");
    }
    let provider = provider::Provider::connect(&settings);
    // 엔드포인트 도달 판정 — 원본 `probeProvider()`.
    let mut probe = provider.probe().await;
    if let Some(raw) = probe.error.as_deref().filter(|raw| raw.contains("builder error")) {
        probe.error = agent::unsent_text(raw, &settings.base_url);
    }
    if settings.model.trim().is_empty() && !probe.models.is_empty() {
        let active_prof = settings
            .raw
            .get("activeProfile")
            .or_else(|| settings.raw.get("activeProfileId"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_lowercase();
        let chosen = if !active_prof.is_empty() {
            probe
                .models
                .iter()
                .find(|m| {
                    let ml = m.to_lowercase();
                    ml == active_prof || ml.contains(&active_prof) || active_prof.contains(&ml)
                })
                .cloned()
                .unwrap_or_else(|| probe.models[0].clone())
        } else {
            probe.models[0].clone()
        };
        settings.model = chosen;
    }
    let mut out = doctor::doctor_report(&settings, &probe);
    // 원본 CLI doctor 는 컨텍스트 저장소 섹션을 별도로 받아 보고서에 얹는다 (CliHarness.ts).
    if let Some(obj) = out.as_object_mut() {
        obj.insert(
            "contextStore".into(),
            connect_engine::ledger::doctor_json(&settings.raw, &session::effective_cwd(&args.cwd)),
        );
        // plan/09 4-4: 모델에게 보이지 않는 도구와 그 이유(LSP · ast-grep · 웹 검색)를 보인다.
        obj.insert(
            "toolAvailability".into(),
            connect_engine::tools::tool_availability(&settings.raw, &session::effective_cwd(&args.cwd)),
        );
        // 공유 `.env` 에 적었지만 쓰이지 않는 값 — 도움말과 같은 말을 한다.
        let mut ignored = connect_engine::env_vars::shared_env_warnings(&connect_engine::env_vars::load_shared_env_file());
        ignored.extend(settings.mode_problem().map(str::to_string));
        if !ignored.is_empty() {
            obj.insert("envWarnings".into(), serde_json::json!(ignored));
        }
    }
    // 26차 QA(2026-12-06, UX-01): `--output-format tty` 를 줘도 doctor 는 그동안 그 값을
    // 무시하고 늘 raw JSON만 냈다 — `--help`가 이미 약속하는 "첫 줄 doctor: ok/attention" 은
    // 지금까지 이 경로로는 나온 적이 없었다(실측: 빈 CONNECT_CODE_DATA_DIR로 돌려도 한 줄짜리
    // JSON뿐). 스크립트/CI가 기대하는 기존 JSON 출력(기본값 `json`)은 그대로 둔다 — `tty`를
    // 명시한 사람에게만 사람이 읽을 요약을 낸다.
    if args.output_format == "tty" {
        // `.env` 경고는 설정을 읽을 때 stderr 로 이미 알렸다.
        print!("{}", doctor::doctor_text_summary(&out));
    } else {
        println!("{}", out);
    }
    // 원본: --strict 은 진단이 ok 가 아니면 exit 1 (스크립트·CI 용).
    if out["ok"] != serde_json::json!(true) {
        if args.strict {
            std::process::exit(1);
        }
        // 기본 종료 코드는 0 그대로다 — 스크립트가 성공으로 오인하지 않게 방법을 알린다 (36차 QA).
        eprintln!("{}", i18n::tr("진단에 문제가 있습니다. 스크립트에서 실패(exit 1)로 처리하려면 `doctor --strict` 를 쓰세요.", "The check found problems. Use `doctor --strict` to exit with 1 in scripts."));
    }
    Ok(())
}

/// `set-api-key [--profile <id>]` — 표준입력 한 줄을 공용 시크릿 저장소에 저장한다. 키는 인자·화면에 나오지 않는다.
fn set_api_key(args: &args::CliArgs) -> anyhow::Result<()> {
    use std::io::{BufRead, IsTerminal};
    let settings = config::Settings::load_silent(&args.config).ok();
    if let Some(s) = &settings {
        i18n::set_ui_language(s.language, args.host_language.as_deref().unwrap_or(""));
    }
    if std::io::stdin().is_terminal() {
        eprintln!("{}", i18n::localize("Pipe the key in so it is not shown on screen, e.g. `type key.txt | connect-code-cli set-api-key` (PowerShell: `Get-Content key.txt | connect-code-cli set-api-key`). The key is never printed or put on the command line."));
        std::process::exit(2);
    }
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    let key = line.trim().trim_start_matches('\u{feff}');
    if key.is_empty() {
        eprintln!("{}", i18n::localize("no key was received on standard input"));
        std::process::exit(2);
    }
    let name = config::profile_api_key_name(args.profile.as_deref().unwrap_or(""));
    // 어느 서버에 넣은 키인지 적어 다른 서버로 가지 않게 한다: `--base-url` > `--profile` 의 주소 > 설정의 서버.
    let flagged = args.base_url.clone().or_else(|| args.server.clone()).filter(|u| !u.trim().is_empty());
    let server = flagged.or_else(|| {
        let s = settings.as_ref()?;
        match args.profile.as_deref() {
            Some(wanted) => s.raw.get("profiles")?.as_array()?.iter()
                .find(|p| ["id", "name", "label"].iter().any(|k| p[*k].as_str() == Some(wanted)))?["baseUrl"]
                .as_str()
                .map(str::to_string),
            None => s.file_server.clone(),
        }
    });
    config::KeyPlace::Shared.update(|store| {
        store.set(&name, key);
        if let Some(server) = &server {
            store.bind_key(&name, server);
        }
        true
    })?;
    // 지운 적이 있는 키를 다시 넣었으면 설정 폴더의 지운 목록에서도 뺀다.
    if let Some(dir) = args.config.as_deref().and_then(std::path::Path::parent).filter(|d| !d.as_os_str().is_empty()) {
        config::KeyPlace::Folder(dir.to_path_buf()).update(|beside| beside.forget_removed(key))?;
    }
    let profile = args.profile.as_deref().unwrap_or("");
    println!(
        "{}",
        if profile.is_empty() {
            i18n::tr("API 키를 저장했습니다(값은 보이지 않습니다).", "API key saved (not displayed).")
        } else {
            i18n::tr(
                &format!("프로필 {profile} 의 API 키를 저장했습니다(값은 보이지 않습니다)."),
                &format!("API key saved for profile {profile} (not displayed)."),
            )
        }
    );
    if server.is_none() {
        println!(
            "{}",
            i18n::tr(
                "서버 주소를 적지 않고 저장했습니다. 이 키는 서버 주소를 정하고 처음 실행할 때 그 서버용으로 기록합니다. 지금 정하려면 `--base-url` 을 함께 주어 저장해 주세요.",
                "Saved without a server address. The key is recorded for the server of the first run after you choose one; pass `--base-url` to choose it now.",
            )
        );
    }
    if let Some(server) = &server {
        println!(
            "{}",
            i18n::tr(
                &format!("이 키는 {} 에만 보냅니다. 다른 서버의 키는 `--base-url` 을 함께 주어 저장해 주세요.", config::server_origin(server)),
                &format!("It is sent only to {}. Pass `--base-url` to save a key for another server.", config::server_origin(server)),
            )
        );
    }
    Ok(())
}

async fn models(args: &args::CliArgs) -> anyhow::Result<()> {
    let mut settings = config::Settings::load(&args.config)?;
    i18n::set_ui_language(settings.language, args.host_language.as_deref().unwrap_or(""));
    settings.select_profile(args)?;
    settings.apply_cli(args);
    let provider = provider::Provider::connect(&settings);
    let models = provider
        .list_models()
        .await
        .map_err(|e| {
            let raw = e.to_string();
            let why = match agent::unsent_text(&raw, &settings.base_url) {
                Some(text) if raw.contains("builder error") => text,
                Some(text) => format!("{text} ({raw})"),
                None => raw,
            };
            anyhow::anyhow!("{}: {why}", i18n::tr("모델 목록을 가져오지 못했습니다", "Could not get the model list"))
        })?;
    // U-4: `--output-format tty` 는 한 줄에 모델 하나(사람이 읽기용). 기본 JSON 은 스크립트 호환을 위해 그대로.
    if args.output_format == "tty" {
        for m in &models {
            println!("{m}");
        }
        return Ok(());
    }
    let out = serde_json::json!({ "models": models });
    println!("{}", out);
    Ok(())
}

fn ui_html(args: &args::CliArgs) -> anyhow::Result<()> {
    let html = webview::page_html(&args.asset_base)?;
    print!("{html}");
    Ok(())
}

async fn ui_init(args: &args::CliArgs) -> anyhow::Result<()> {
    // 화면에서 고른 값(--base-url · --model · --mode …)을 함께 적용한다 —
    // Plan 141 ②-D. 없으면 헤더가 방금 고른 값을 못 보고 되돌아간다.
    let mut settings = config::Settings::load(&args.config)?;
    settings.select_profile(args)?;
    settings.apply_cli(args);
    let provider = provider::Provider::connect(&settings);
    let server_models = provider.list_models().await.unwrap_or_default();
    if settings.model.trim().is_empty() && !server_models.is_empty() {
        let active_prof = settings
            .raw
            .get("activeProfile")
            .or_else(|| settings.raw.get("activeProfileId"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_lowercase();
        settings.model = if !active_prof.is_empty() {
            server_models
                .iter()
                .find(|m| {
                    let ml = m.to_lowercase();
                    ml == active_prof || ml.contains(&active_prof) || active_prof.contains(&ml)
                })
                .cloned()
                .unwrap_or_else(|| server_models[0].clone())
        } else {
            server_models[0].clone()
        };
    }
    let init = webview::init_message(&settings);
    println!("{}", init);
    let models = connect_engine::webview_protocol::make_models_list(&server_models, &settings.model);
    println!("{}", models);
    // 원본 src/cli/main.ts:280-282 — modeState · outputVisibility · optionalUi 3줄을 함께 낸다.
    println!(
        "{}",
        serde_json::json!({
            "type": "modeState",
            "mode": settings.mode.as_str(),
            "permissionMode": settings.permission_mode.as_str(),
        })
    );
    println!(
        "{}",
        serde_json::json!({
            "type": "outputVisibility",
            "showReasoning": true,
            "showToolCalls": settings.raw_bool("outputVisibility.showToolOutput", true),
            "value": {
                "showStatus": settings.raw_bool("outputVisibility.showStatus", true),
                "showToolOutput": settings.raw_bool("outputVisibility.showToolOutput", true),
                "hideNonEssentialTasks": settings.raw_bool("outputVisibility.hideNonEssentialTasks", false),
                "hideNonEssentialMessages": settings.raw_bool("outputVisibility.hideNonEssentialMessages", false),
                "showHiddenSummary": settings.raw_bool("outputVisibility.showHiddenSummary", false),
            }
        })
    );
    println!(
        "{}",
        serde_json::json!({
            "type": "optionalUi",
            "features": {
                "secondBrain": true,
                "voice": false,
                "cowork": false,
            }
        })
    );
    Ok(())
}

/// `sessions list|export` — 원본 `sessionsCommand`. stdout 은 사람의 표(탭 구분 4열),
/// stderr 는 진단. 종료 코드: 0 완료 · 1 대화 파일이 없거나 읽을 수 없음 · 2 잘못된 인자.
fn sessions(args: &args::CliArgs) -> anyhow::Result<()> {
    let file = args
        .session
        .clone()
        .unwrap_or_else(|| session::default_session_file(&args.cwd));
    match args.sessions_action.as_deref() {
        None | Some("list") => {
            // 원본 `--cwd` 는 이 목록의 **필터**다 (4차 QA). 이 저장소는 대화 목록을 파일마다
            // 하나씩 열거하지 않고 한 파일의 `conversations` 로 본다 (`list_conversations` 는 이미
            // updatedAt 내림차순). 작업공간을 모르는 옛 대화는 어느 쪽으로도 단정할 수 없어 뺀다 —
            // 몇 개를 뺐는지 stderr 로 알린다 (stdout 의 표는 그대로).
            // 이 저장소 경로가 `--cwd` 로 정해진 것이라면(= `--session` 을 받지 않았다) 그 파일의
            // 대화들은 그 작업공간 것이다 — 원본은 파일마다 하나씩 저장해 그 사실을 기록에 담지만,
            // 여기서는 한 파일의 대화 목록이므로 저장 위치에서 안다.
            let store_workspace = if args.session.is_some() {
                None
            } else {
                args.cwd
                    .as_ref()
                    .map(|c| session::normalized_workspace_path(&c.to_string_lossy()))
            };
            let rows = session::list_conversations(&file);
            // 까닭은 읽으면서 stderr 에 알렸다 — "No sessions." 는 사실이 아니다.
            if rows.is_empty() && !session::is_readable(&file) {
                std::process::exit(1);
            }
            let kept: Vec<&serde_json::Value> = match &args.cwd {
                Some(cwd) => {
                    let want = session::normalized_workspace_path(&cwd.to_string_lossy());
                    rows.iter()
                        .filter(|r| {
                            r.get("workspaceRoot")
                                .and_then(|v| v.as_str())
                                .or(store_workspace.as_deref())
                                .map(|w| session::normalized_workspace_path(w) == want)
                                .unwrap_or(false)
                        })
                        .collect()
                }
                None => rows.iter().collect(),
            };
            if kept.len() < rows.len() {
                eprintln!(
                    "--cwd kept {} of {} chats (the others have an unknown workspace).",
                    kept.len(),
                    rows.len()
                );
            }
            if args.output_format == "json" {
                let list: Vec<serde_json::Value> = kept
                    .iter()
                    .map(|r| {
                        let mut row = (*r).clone();
                        row["file"] = serde_json::json!(file.display().to_string());
                        if row.get("workspaceRoot").and_then(|v| v.as_str()).is_none() {
                            row["workspaceRoot"] = serde_json::json!(store_workspace);
                        }
                        row
                    })
                    .collect();
                println!("{}", serde_json::json!(list));
                return Ok(());
            }
            for r in &kept {
                println!(
                    "{}\t{}\t{}\t{}",
                    r.get("id").and_then(|v| v.as_str()).unwrap_or(""),
                    r.get("updatedAt").and_then(|v| v.as_str()).unwrap_or(""),
                    file.display(),
                    r.get("workspaceRoot")
                        .and_then(|v| v.as_str())
                        .or(store_workspace.as_deref())
                        .unwrap_or("(unknown workspace)")
                );
            }
            if kept.is_empty() {
                println!("{}", i18n::tr("대화가 없습니다.", "No sessions."));
            }
            tell_damaged_chat_file(&file);
            Ok(())
        }
        Some("new") => {
            let id = session::start_new_conversation(&file).map_err(|e| why_not_changed(&file, e))?;
            println!("{}", i18n::tr(&format!("새 대화를 시작했습니다: {id}"), &format!("Started a new conversation: {id}")));
            tell_damaged_chat_file(&file);
            Ok(())
        }
        Some("export") => {
            let Some(rec) = session::export_record(&file) else {
                // 원본은 읽지 못한 이유를 **사람의 말로** 말하고 그 이유(진단)를 뒤에 붙인다
                // (QA v47 BUG-006) — 파일이 없는 것과 형식이 깨진 것은 사용자가 찾는 것이 다르다.
                let detail = if !file.is_file() {
                    "ENOENT".to_string()
                } else {
                    match std::fs::read_to_string(&file) {
                        Ok(raw) => serde_json::from_str::<serde_json::Value>(&raw)
                            .map(|v| format!("no active conversation in {v}"))
                            .unwrap_or_else(|e| format!("{e}")),
                        Err(e) => format!("{e}"),
                    }
                };
                let first = if detail.starts_with("ENOENT") {
                    i18n::tr("대화 파일이 없습니다", "There is no conversation file")
                } else if session::is_held_now(&file) {
                    i18n::tr("다른 프로그램이 대화 파일을 잡고 있어 읽을 수 없습니다", "Another program is holding the conversation file, so it cannot be read")
                } else {
                    i18n::tr("대화 파일을 읽을 수 없습니다(형식이 깨졌을 수 있습니다)", "The conversation file cannot be read (it may be damaged)")
                };
                let shown_path = file.display().to_string();
                eprintln!("{}: {}", first, shown_path);
                eprintln!("{}", i18n::tr(
                    "내보낼 대화를 --session 으로 지정하거나, sessions list 로 있는 대화를 확인하세요.",
                    "Name the conversation to export with --session, or see which ones exist with `sessions list`.",
                ));
                eprintln!("({detail})");
                std::process::exit(1);
            };
            let mut rec = session::export_clean_record(&rec);
            // BUG-001(47차 QA): 영어를 고른 경우에만 내보내는 사본의 중단 표식을 바꾼다. `auto` 는 저장된 안내 글의
            // 언어를 알 수 없어 `--host-language` 가 영어일 때만 바꾼다.
            let language = config::Settings::load_silent(&args.config).map(|s| s.language).unwrap_or(config::Language::Auto);
            let host = args.host_language.as_deref().unwrap_or("");
            if language == config::Language::En || (language == config::Language::Auto && host.starts_with("en")) {
                session::localize_interrupt_markers(&mut rec);
            }
            match args.format.as_deref().unwrap_or("markdown") {
                "json" => println!("{}", serde_json::to_string_pretty(&rec)?),
                _ => print!("{}", session::export_markdown(&rec)),
            }
            Ok(())
        }
        _ => {
            eprintln!("{}", i18n::tr("없는 sessions 명령입니다. 쓸 수 있는 것: list, new, export", "Unknown sessions command. Use one of: list, new, export"));
            std::process::exit(1);
        }
    }
}

/// 대화를 바꾸지 못한 까닭 — 다른 프로그램이 파일을 잡고 있으면 Windows 의 오류 글 대신 그렇게 말한다.
fn why_not_changed(file: &std::path::Path, error: std::io::Error) -> anyhow::Error {
    session::held_reason(file, &error).map_or_else(|| error.into(), anyhow::Error::msg)
}

/// 비었거나 손상된 대화 파일을 읽었으면 터미널에도 알린다 — 말없이 빈 목록이 되면 안 된다.
fn tell_damaged_chat_file(file: &std::path::Path) {
    if let Some(message) = session::take_corrupt_notice(file) {
        eprintln!("[session] {message}");
    }
}

fn ui_sessions(args: &args::CliArgs) -> anyhow::Result<()> {
    let file = args
        .session
        .clone()
        .unwrap_or_else(|| session::default_session_file(&args.cwd));
    // 원본 `ui-sessions` 는 `SessionView.listSessions` 가 그린 한 줄이다.
    connect_engine::session_view::SessionView::new(&file).list_sessions();
    tell_damaged_chat_file(&file);
    Ok(())
}

fn ui_session(args: &args::CliArgs) -> anyhow::Result<()> {
    let file = args
        .session
        .clone()
        .unwrap_or_else(|| session::default_session_file(&args.cwd));
    let action = args.session_action.as_deref().unwrap_or("new");
    // 원본 `ui-session`: new · load 는 대화를 **실제로 바꾸고**(지금 것은 목록에 남는다),
    // restore 는 바꾸지 않고 다시 그리기만 한다. 출력은 화면이 그대로 받는 메시지 줄이다
    // (`clearChat` → `restoreMessages`).
    match action {
        "new" => {
            session::start_new_conversation(&file).map_err(|e| why_not_changed(&file, e))?;
        }
        "restore" => {}
        "load" => {
            let id = args.session_id.as_deref().unwrap_or("").trim();
            if id.is_empty() {
                eprintln!("ui-session load requires a session id");
                std::process::exit(2);
            }
            if !session::activate_conversation(&file, id).map_err(|e| why_not_changed(&file, e))? {
                anyhow::bail!("unknown session id: {id}");
            }
        }
        "rename" => {
            // 원본 src/cli/main.ts:417-455 — `ui-session rename <id> b64:<base64 title>`
            let id = args.session_id.as_deref().unwrap_or("").trim();
            let encoded = args.session_title.as_deref().unwrap_or("").trim();
            let valid_id = !id.is_empty()
                && id.chars().next().map(|c| c.is_ascii_alphanumeric()).unwrap_or(false)
                && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
            let b64_part = encoded.strip_prefix("b64:");
            let decoded_title = b64_part.and_then(decode_base64_utf8_strict);
            if !valid_id || decoded_title.is_none() {
                eprintln!("ui-session rename requires <id> b64:<base64 title>");
                std::process::exit(2);
            }
            let title = decoded_title.unwrap();
            let failed = match session::rename_conversation(&file, id, &title) {
                Ok(true) => None,
                Ok(false) => Some(i18n::tr("대화를 찾지 못해 이름을 바꾸지 못했습니다.", "The conversation was not found, so it was not renamed.")),
                Err(e) => Some(session::held_reason(&file, &e).unwrap_or_else(|| {
                    i18n::tr("대화 파일에 쓰지 못해 이름을 바꾸지 못했습니다.", "The conversation file could not be written, so the conversation was not renamed.")
                })),
            };
            // 읽지도 못하면 목록과 제목이 비어 보인다 — 화면에 있는 것을 그대로 둔다.
            if failed.is_none() || session::is_readable(&file) {
                connect_engine::session_view::SessionView::new(&file).list_sessions();
                let active_title = session::active_conversation_title(&file);
                let mut title_msg = serde_json::json!({ "type": "sessionTitle" });
                if let Some(t) = active_title {
                    title_msg["title"] = serde_json::json!(t);
                }
                println!("{}", title_msg);
            }
            // 새 목록을 그리면 앞의 안내가 지워진다 — 까닭은 맨 뒤에 보낸다.
            if let Some(message) = failed {
                println!("{}", serde_json::json!({ "type": "sessionRenameFailed", "message": message }));
            }
            return Ok(());
        }
        "delete" => {
            let id = args.session_id.as_deref().unwrap_or("").trim();
            if id.is_empty() {
                eprintln!("ui-session delete requires a session id");
                std::process::exit(2);
            }
            if !session::delete_conversation(&file, id).map_err(|e| why_not_changed(&file, e))? {
                anyhow::bail!("unknown session id: {id}");
            }
            connect_engine::session_view::SessionView::new(&file).list_sessions();
            for line in connect_engine::session_view::SessionView::new(&file).switch_messages("load") {
                println!("{line}");
            }
            return Ok(());
        }
        "pin" => {
            let id = args.session_id.as_deref().unwrap_or("").trim();
            if id.is_empty() {
                eprintln!("ui-session pin requires a session id");
                std::process::exit(2);
            }
            if session::toggle_pin_conversation(&file, id).map_err(|e| why_not_changed(&file, e))?.is_none() {
                anyhow::bail!("unknown session id: {id}");
            }
            connect_engine::session_view::SessionView::new(&file).list_sessions();
            return Ok(());
        }
        other => {
            eprintln!("ui-session requires `new`, `load <id>`, `rename <id> b64:<title>` or `restore` (got: {other})");
            std::process::exit(2);
        }
    }
    // 원본 `ui-session` 은 `SessionView.sessionSwitchMessages(record)` 를 그대로 stdout 에 쓴다.
    for line in connect_engine::session_view::SessionView::new(&file).switch_messages(action) {
        println!("{line}");
    }
    tell_damaged_chat_file(&file);
    Ok(())
}
fn ui_attach(args: &args::CliArgs) -> anyhow::Result<()> {
    let input = args
        .attach_input
        .as_deref()
        .ok_or_else(|| anyhow::anyhow!("--attach-input is required for ui-attach"))?;
    let path = std::path::Path::new(input);
    if !path.exists() {
        anyhow::bail!("attachment not found: {input}");
    }
    // M-04: 폴더는 "권한 거부" 가 아니라 폴더라고 알린다.
    if path.is_dir() {
        anyhow::bail!("attachment is a folder, not a file: {input}");
    }
    // 원본과 같은 규칙: 첨부는 작업공간 데이터 폴더 아래 `attachments/` 에 복사한다.
    let cwd_str = args
        .cwd
        .as_ref()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| std::env::current_dir().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default());
    let dir = session::attachments_dir(&cwd_str);
    std::fs::create_dir_all(&dir)?;

    // BUG-011: VS2022 `AttachmentBuilder.cs` 가 넘기는 JSON 페이로드(`{"prompt","files":[...]}`) 처리.
    let is_json = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("json"))
        .unwrap_or(false);
    if is_json {
        check_attachment_size(path, MAX_ATTACH_JSON_BYTES)?;
        let raw = std::fs::read_to_string(path)?;
        let raw = raw.trim_start_matches('\u{feff}');
        let payload: serde_json::Value = serde_json::from_str(raw)
            .map_err(|e| anyhow::anyhow!("invalid attach-input JSON ({input}): {e}"))?;
        let prompt = payload["prompt"].as_str().unwrap_or("").to_string();
        let files = payload["files"]
            .as_array()
            .ok_or_else(|| anyhow::anyhow!("attach-input JSON must contain a `files` array"))?;
        let mut attached = Vec::new();
        // 화면에 알릴 것 — 모델에만 적으면 사용자는 잘린 줄 모른다 (`BUG-009`).
        let mut notices: Vec<String> = Vec::new();
        let mut assembled = prompt.clone();
        for f in files {
            // 원본 PromptAttachments.ts 의 AttachedFile 객체(`{name, type, data}`)와 경로 문자열을 둘 다 수용한다.
            if let Some(obj) = f.as_object() {
                let raw_name = obj
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let fname = sanitize_attachment_filename(raw_name)?;
                let mime = obj
                    .get("type")
                    .and_then(|v| v.as_str())
                    .unwrap_or("application/octet-stream");
                let data_raw = obj.get("data").and_then(|v| v.as_str()).unwrap_or("");
                let b64 = match data_raw.find(";base64,") {
                    Some(idx) => &data_raw[idx + 8..],
                    None => data_raw,
                };
                // M-01: 깨진 base64 를 빈 파일로 바꿔 성공이라 답하지 않는다. 빈 `data` 는 빈 첨부로 알린다.
                let bytes = match decode_base64_bytes_strict(b64.trim()) {
                    Some(bytes) => bytes,
                    None => anyhow::bail!("attachment data is not valid base64: {fname}"),
                };
                if bytes.is_empty() {
                    notices.push(i18n::tr(
                        &format!("첨부 {fname}: 내용이 비어 있습니다."),
                        &format!("Attachment {fname}: the content is empty."),
                    ));
                }
                let target = session::attachment_target(&dir, &fname, &bytes);
                if target.parent() != Some(dir.as_path()) {
                    anyhow::bail!("invalid attachment path: {raw_name}");
                }
                std::fs::write(&target, &bytes)?;
                attached.push(serde_json::json!({
                    "name": fname,
                    "path": target.to_string_lossy(),
                }));
                if !assembled.is_empty() {
                    assembled.push_str("\n\n");
                }
                let is_utf16_bom = bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF]);
                let looks_binary = mime.starts_with("image/")
                    || bytes.starts_with(b"%PDF-")
                    || bytes.starts_with(b"PK\x03\x04")
                    || (!is_utf16_bom && bytes.iter().take(4096).any(|&b| b == 0));
                if !looks_binary {
                    if let Ok(decoded) = connect_engine::tools::decode_file_with_meta(&bytes) {
                        if !decoded.lossy {
                            let total_chars = decoded.text.chars().count();
                            const ATTACH_CHAR_LIMIT: usize = 65_536;
                            let mut body: String = decoded.text.chars().take(ATTACH_CHAR_LIMIT).collect();
                            if total_chars > ATTACH_CHAR_LIMIT {
                                let saved = target.to_string_lossy();
                                notices.push(i18n::tr(
                                    &format!("첨부 {fname}: {total_chars}자 중 앞 {ATTACH_CHAR_LIMIT}자만 모델에 보냅니다. 전체 파일은 {saved} 에 저장했습니다."),
                                    &format!("Attachment {fname}: only the first {ATTACH_CHAR_LIMIT} of {total_chars} characters are sent to the model. The full file is saved at {saved}."),
                                ));
                                body.push_str(&format!(
                                    "\n\n[Truncated: showing {} of {} characters; full file saved at {}]",
                                    ATTACH_CHAR_LIMIT,
                                    total_chars,
                                    target.to_string_lossy()
                                ));
                            }
                            assembled.push_str(&format!("### {fname} ({mime})\n\n```\n{body}\n```"));
                            continue;
                        }
                    }
                }
                assembled.push_str(&format!("[Attachment: {}]", target.to_string_lossy()));
                continue;
            }
            let fp = f
                .as_str()
                .ok_or_else(|| anyhow::anyhow!("attach-input `files` entries must be file path strings or AttachedFile objects"))?;
            let src = std::path::Path::new(fp);
            if !src.is_file() {
                anyhow::bail!("attachment file not found: {fp}");
            }
            let fname = src
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| fp.to_string());
            check_attachment_size(src, MAX_ATTACHMENT_BYTES)?;
            let target = session::attachment_target_for_file(&dir, &fname, src);
            copy_attachment_unless_present(src, &target)?;
            attached.push(serde_json::json!({
                "name": fname,
                "path": target.to_string_lossy(),
            }));
            if !assembled.is_empty() {
                assembled.push('\n');
            }
            assembled.push_str(&format!("[Attachment: {}]", target.to_string_lossy()));
        }
        // 원본 src/cli/main.ts:370 (`type: "attachedPrompt"`) + 기존 `attachments`/`ok` 호환.
        let out = serde_json::json!({
            "ok": true,
            "type": "attachedPrompt",
            "prompt": assembled,
            "attachments": attached,
            "notices": notices,
        });
        println!("{}", out);
        return Ok(());
    }

    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| input.to_string());
    check_attachment_size(path, MAX_ATTACHMENT_BYTES)?;
    let target = session::attachment_target_for_file(&dir, &name, path);
    copy_attachment_unless_present(path, &target)?;
    let out = serde_json::json!({
        "type": "attachment",
        "name": name,
        "path": target.to_string_lossy(),
    });
    println!("{}", out);
    Ok(())
}

/// 사람이 쓰는 CLI — `agents [list|test <id>|validate]` (계획서 Phase 3). 호스트용 JSON 브리지는 `ui-agent-manager`.
async fn agents_cli(args: &args::CliArgs) -> anyhow::Result<()> {
    use connect_engine::agent_manager;
    let loaded = config::Settings::load(&args.config);
    // 설정을 읽지 못한 채 기본 서버를 점검하면 엉뚱한 서버에 "정상" 이라고 한다.
    if args.agent_manager_action.as_deref().is_some_and(|action| action.trim().eq_ignore_ascii_case("test")) {
        if let Err(why) = loaded {
            return Err(why);
        }
    }
    let mut settings = loaded.ok();
    i18n::set_ui_language(
        settings.as_ref().map(|s| s.language).unwrap_or(config::Language::Auto),
        args.host_language.as_deref().unwrap_or(""),
    );
    // BUG-002(46차 QA): `--base-url` · `--model` 같은 명령줄 값이 설정 파일을 이긴다 — 다른 명령(run · doctor)과 같다.
    // 이를 빼면 `agents test <id> --base-url <다른 서버>` 가 설정 파일의 서버를 점검하고 `[ok]` 를 낸다.
    if let Some(s) = settings.as_mut() {
        let _ = s.select_profile(args);
        s.apply_cli(args);
    }
    let cwd = session::effective_cwd(&args.cwd);
    let action = args.agent_manager_action.as_deref().unwrap_or("list").trim().to_ascii_lowercase();
    match action.as_str() {
        "list" | "status" => {
            let v = agent_manager::slash_agent_manager(&cwd, &action);
            println!("{}", v["text"].as_str().unwrap_or(""));
            Ok(())
        }
        "validate" => {
            let v = agent_manager::slash_agent_manager(&cwd, "validate");
            if v["ok"].as_bool().unwrap_or(false) {
                println!("{}", v["text"].as_str().unwrap_or(""));
                Ok(())
            } else {
                eprintln!("{}", v["message"].as_str().unwrap_or(""));
                std::process::exit(1);
            }
        }
        "test" => {
            let id = args.agent_manager_payload.as_deref().unwrap_or("").trim();
            if id.is_empty() {
                eprintln!("{}", i18n::tr("사용법: agents test <agent_id>", "Usage: agents test <agent_id>"));
                std::process::exit(2);
            }
            let (mut cfg, load_warning) =
                agent_manager::load_agents_config_with_warning(&cwd, settings.as_ref());
            if let Some(warning) = load_warning {
                eprintln!("[warning] {warning}");
            }
            // 작업 폴더의 설정이 자격 증명을 다른 곳으로 보내면 승인 전에는 접속하지 않는다.
            let own = settings.clone().unwrap_or_default();
            if let Some(item) = connect_engine::workspace_exec::agents_item(&cwd, &cfg, &own) {
                if !connect_engine::exec_gate::is_approved(&cwd, &item) {
                    eprintln!("{}", connect_engine::exec_gate::refusal(&item));
                    std::process::exit(1);
                }
            }
            cfg.apply_runtime_settings(&own, &cwd);
            // RC5-15: 원격 A2A 에이전트는 실제 실행이 쓰는 A2A 끝점을 확인한다.
            let Some((ok, line)) = agent_manager::test_agent_connection(&cfg, id, &cwd, &own).await else {
                eprintln!("{}", i18n::tr(&format!("에이전트 '{id}' 를 찾을 수 없습니다."), &format!("Agent '{id}' not found.")));
                std::process::exit(1);
            };
            println!("{line}");
            if ok { Ok(()) } else { std::process::exit(1) }
        }
        other => {
            eprintln!(
                "{}",
                i18n::tr(
                    &format!("모르는 agents 동작: {other} (list | test <id> | validate 가운데 하나)"),
                    &format!("Unknown agents action: {other} (expected list|test <id>|validate)"),
                )
            );
            std::process::exit(2);
        }
    }
}

/// 멀티에이전트 관리 모드 CLI/호스트 브리지 (`ui-agent-manager <action> [json|-]`).
/// VS 2022 · CLI · 외부 호스트가 `agents_config.json` 및 개별 서버 테스트/스킬 업로드를
/// 단일 Rust 엔진 코어로 처리할 수 있게 한다.
async fn ui_agent_manager(args: &args::CliArgs) -> anyhow::Result<()> {
    use connect_engine::agent_manager;
    use std::io::Read;

    let settings = config::Settings::load(&args.config).ok();
    i18n::set_ui_language(
        settings.as_ref().map(|s| s.language).unwrap_or(config::Language::Auto),
        args.host_language.as_deref().unwrap_or(""),
    );
    let cwd = session::effective_cwd(&args.cwd);
    let action = args
        .agent_manager_action
        .as_deref()
        .unwrap_or("get")
        .trim()
        .to_ascii_lowercase();

    let read_payload = || -> anyhow::Result<String> {
        match args.agent_manager_payload.as_deref() {
            Some("-") | None => {
                let mut buf = String::new();
                std::io::stdin().read_to_string(&mut buf)?;
                Ok(buf)
            }
            Some(s) => Ok(s.to_string()),
        }
    };

    match action.as_str() {
        "get" => {
            let (cfg, load_warning) = agent_manager::load_agents_config_with_warning(&cwd, settings.as_ref());
            let skills = agent_manager::discover_available_skills(&cwd, settings.as_ref());
            let path = agent_manager::primary_agents_config_path(&cwd);
            let agent_cards = agent_manager::build_all_agent_cards(&cfg);
            let recent_a2a = connect_engine::a2a::read_recent_a2a_tasks(25);
            println!(
                "{}",
                serde_json::json!({
                    "ok": true,
                    "config": cfg,
                    "loadWarning": load_warning,
                    "availableSkills": skills,
                    "configPath": path.to_string_lossy(),
                    "agentCards": agent_cards,
                    "recentA2aTasks": recent_a2a,
                })
            );
            Ok(())
        }
        "save" => {
            let raw = read_payload()?;
            let mut cfg: agent_manager::AgentsConfig = serde_json::from_str(&raw)
                .map_err(|e| anyhow::anyhow!("agents_config JSON 파싱 실패: {e}"))?;
            // N-10: 앱 설정 기본값 그대로인 메인 서버는 비워 저장한다(앱 서버가 바뀌어도 따라가게).
            if let Some(own) = settings.as_ref() {
                cfg.unpin_main_server_if_app_default(own);
            }
            if let Err(errs) = agent_manager::validate_agents_config(&cfg) {
                println!(
                    "{}",
                    serde_json::json!({
                        "ok": false,
                        "errors": errs,
                        "message": errs.join(" | "),
                    })
                );
                return Ok(());
            }
            let saved_path = agent_manager::save_agents_config_for(&cwd, &cfg, settings.as_ref())
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            connect_engine::workspace_exec::trust_saved_agents_config(
                &cwd,
                &settings.clone().unwrap_or_default(),
            );
            agent_manager::normalize_agents_config(&mut cfg);
            let agent_cards = agent_manager::build_all_agent_cards(&cfg);
            println!(
                "{}",
                serde_json::json!({
                    "ok": true,
                    "config": cfg,
                    "agentCards": agent_cards,
                    "configPath": saved_path.to_string_lossy(),
                })
            );
            Ok(())
        }
        "save-secret" => {
            let raw = read_payload()?;
            let v: serde_json::Value = serde_json::from_str(&raw)
                .map_err(|e| anyhow::anyhow!("save-secret JSON 파싱 실패: {e}"))?;
            let agent_id = v["agentId"].as_str().unwrap_or("main_agent");
            let api_key = v["apiKey"].as_str().unwrap_or("");
            match agent_manager::save_agent_secret(&cwd, agent_id, api_key) {
                Ok(key_ref) => println!(
                    "{}",
                    serde_json::json!({ "ok": true, "apiKeyRef": key_ref })
                ),
                Err(e) => println!(
                    "{}",
                    serde_json::json!({ "ok": false, "message": e })
                ),
            }
            Ok(())
        }
        "test" | "models" => {
            let raw = read_payload()?;
            let v: serde_json::Value = serde_json::from_str(&raw)
                .map_err(|e| anyhow::anyhow!("server JSON 파싱 실패: {e}"))?;
            let srv_val = if v.get("server").is_some() {
                v["server"].clone()
            } else {
                v
            };
            let mut srv: agent_manager::AgentServerConfig = serde_json::from_value(srv_val)
                .map_err(|e| anyhow::anyhow!("AgentServerConfig 파싱 실패: {e}"))?;
            // 연결 테스트도 실행과 같은 서버·키를 쓴다 — 주소를 비워 둔 칸(메인 · 서버 상속)은 앱 서버를 따른다.
            if let Some(own) = settings.as_ref() {
                srv.apply_profile(own, &cwd);
                srv = srv.with_app_server_if_unset(own, false);
                srv.inherit_key_from(&own.base_url, own.api_key.as_deref());
            }
            let res = agent_manager::test_server_connection(&srv, &cwd).await;
            println!(
                "{}",
                serde_json::json!({
                    "ok": res.ok,
                    "result": res,
                    "models": res.models,
                    "latencyMs": res.latency_ms,
                    "status": res.status,
                    "message": res.message,
                })
            );
            Ok(())
        }
        "import-skill" => {
            let raw = read_payload()?;
            let v: serde_json::Value = serde_json::from_str(&raw)
                .map_err(|e| anyhow::anyhow!("import-skill JSON 파싱 실패: {e}"))?;
            let file_name = v["fileName"].as_str().unwrap_or("SKILL.md");
            let content = v["content"].as_str().unwrap_or("");
            match agent_manager::import_skill_markdown(&cwd, file_name, content) {
                Ok(skill) => println!(
                    "{}",
                    serde_json::json!({ "ok": true, "skill": skill })
                ),
                Err(e) => println!(
                    "{}",
                    serde_json::json!({ "ok": false, "message": e })
                ),
            }
            Ok(())
        }
        "validate" => {
            let mut load_warning = None;
            let cfg = match args.agent_manager_payload.as_deref() {
                Some(s) if !s.trim().is_empty() => {
                    let raw = if s.trim() == "-" {
                        read_payload()?
                    } else {
                        s.to_string()
                    };
                    serde_json::from_str(&raw)
                        .map_err(|e| anyhow::anyhow!("JSON 파싱 실패: {e}"))?
                }
                _ => {
                    let (cfg, warning) =
                        agent_manager::load_agents_config_with_warning(&cwd, settings.as_ref());
                    load_warning = warning;
                    cfg
                }
            };
            let result = match load_warning {
                Some(warning) => Err(vec![warning]),
                None => agent_manager::validate_agents_config(&cfg),
            };
            match result {
                Ok(()) => println!(
                    "{}",
                    serde_json::json!({ "ok": true, "errors": [] })
                ),
                Err(errs) => println!(
                    "{}",
                    serde_json::json!({ "ok": false, "errors": errs })
                ),
            }
            Ok(())
        }
        "export" => {
            let cfg = agent_manager::load_agents_config(&cwd, settings.as_ref());
            let safe = agent_manager::export_safe_config(&cfg);
            println!(
                "{}",
                serde_json::json!({ "ok": true, "config": safe })
            );
            Ok(())
        }
        "a2a-cards" => {
            let cfg = agent_manager::load_agents_config(&cwd, settings.as_ref());
            let cards = agent_manager::build_all_agent_cards(&cfg);
            println!(
                "{}",
                serde_json::json!({ "ok": true, "agentCards": cards })
            );
            Ok(())
        }
        "a2a-discover" => {
            let raw = read_payload()?;
            let v: serde_json::Value = serde_json::from_str(&raw)
                .map_err(|e| anyhow::anyhow!("a2a-discover JSON 파싱 실패: {e}"))?;
            let card_ov = v["agentCardUrl"].as_str().unwrap_or("").trim();
            let auth_ref = v["authRef"].as_str().unwrap_or("");
            let bearer = agent_manager::resolve_api_key(auth_ref, &cwd);
            let timeout = v["timeoutSec"].as_u64().unwrap_or(15);
            // 로컬 A2A 에이전트는 설정에서 합성한 Card 를 보인다(원격 탐색 대상이 아니다) — 끝점 · 카드 주소 칸에
            // 원격이던 때의 값이 남아 있어도 마찬가지다(`a2a_remote` 는 함수가 `None` 을 돌려준다).
            let endpoint = v["endpointUrl"].as_str().unwrap_or("").trim();
            let local = v["agentId"].as_str().and_then(|id| {
                // D-11(plan/14): 관리 창이 지금 편집 중인 설정(`config`)을 함께 보내면 저장 전의 에이전트도 탐색된다.
                let inline = v["config"]
                    .is_object()
                    .then(|| serde_json::from_value::<agent_manager::AgentsConfig>(v["config"].clone()).ok())
                    .flatten();
                let cfg = inline.unwrap_or_else(|| agent_manager::load_agents_config(&cwd, settings.as_ref()));
                agent_manager::discover_local_agent_card(&cfg, id)
            });
            let res = match local {
                Some(res) => res,
                None => {
                    connect_engine::a2a::A2aClient::discover_card_at(endpoint, card_ov, bearer.as_deref(), timeout).await
                }
            };
            println!(
                "{}",
                serde_json::json!({
                    "ok": res.ok,
                    "result": res,
                    "card": res.card,
                    "latencyMs": res.latency_ms,
                    "message": res.message,
                })
            );
            Ok(())
        }
        "a2a-verify" => {
            let raw = read_payload()?;
            let v: serde_json::Value = serde_json::from_str(&raw)
                .map_err(|e| anyhow::anyhow!("a2a-verify JSON 파싱 실패: {e}"))?;
            let agent_id = v["agentId"].as_str().unwrap_or("main_orchestrator");
            let from_inline = v.get("config").map(|c| c.is_object()).unwrap_or(false);
            // M-18(plan/17): 화면이 보낸 설정을 해석하지 못하면 저장된 설정으로 바꿔치지 않고 오류로 돌려준다 —
            // 다른 설정의 검증 결과를 사용자가 방금 편집한 설정의 결과로 오해하지 않게(승인 검사 생략 경로이기도 하다).
            let cfg: agent_manager::AgentsConfig = if from_inline {
                match serde_json::from_value(v["config"].clone()) {
                    Ok(c) => c,
                    Err(e) => {
                        println!(
                            "{}",
                            serde_json::json!({
                                "ok": false,
                                "agentId": agent_id,
                                "latencyMs": 0,
                                "message": format!("a2a-verify: 화면이 보낸 에이전트 설정을 해석하지 못했습니다 — {e}"),
                            })
                        );
                        return Ok(());
                    }
                }
            } else {
                agent_manager::load_agents_config(&cwd, settings.as_ref())
            };
            // SEC-H04: 작업공간 `agents_config.json` 을 직접 로드한 경우 미승인 원격 전송/자격증명 참조 차단.
            if !from_inline {
                if let Some(ref s) = settings {
                    if let Some(item) = connect_engine::workspace_exec::agents_item(&cwd, &cfg, s) {
                        if !connect_engine::exec_trust::ExecTrust::load().is_trusted(&cwd, &item) {
                            println!(
                                "{}",
                                serde_json::json!({
                                    "ok": false,
                                    "agentId": agent_id,
                                    "latencyMs": 0,
                                    "message": "승인되지 않은 작업 폴더 에이전트 설정입니다 (`/hooks trust` 로 승인 필요).",
                                })
                            );
                            return Ok(());
                        }
                    }
                }
            }
            let own = settings.clone().unwrap_or_default();
            let res = agent_manager::verify_agent_a2a(agent_id, &cfg, &cwd, &own).await;
            println!(
                "{}",
                serde_json::json!({
                    "ok": res.ok,
                    "agentId": agent_id,
                    "result": res,
                    "card": res.card,
                    "latencyMs": res.latency_ms,
                    "message": res.message,
                })
            );
            Ok(())
        }
        "a2a-tasks" => {
            let limit = args
                .agent_manager_payload
                .as_deref()
                .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok())
                .and_then(|v| v["limit"].as_u64())
                .unwrap_or(30) as usize;
            let tasks = connect_engine::a2a::read_recent_a2a_tasks(limit);
            println!(
                "{}",
                serde_json::json!({ "ok": true, "tasks": tasks })
            );
            Ok(())
        }
        other => anyhow::bail!(
            "Unknown ui-agent-manager action: {other} (expected get|save|save-secret|test|models|import-skill|validate|export|a2a-cards|a2a-discover|a2a-verify|a2a-tasks)"
        ),
    }
}

/// 엄격한 Base64 디코더 (원본 `ui-session rename` 규약: `^[A-Za-z0-9+/]*={0,2}$` 만 허용).
fn decode_base64_utf8_strict(s: &str) -> Option<String> {
    let bytes = decode_base64_bytes_strict(s)?;
    String::from_utf8(bytes).ok()
}

fn decode_base64_bytes_strict(s: &str) -> Option<Vec<u8>> {
    if s.is_empty() {
        return Some(Vec::new());
    }
    if s.len() % 4 != 0 {
        return None;
    }
    let eq_count = s.chars().rev().take_while(|&c| c == '=').count();
    if eq_count > 2 {
        return None;
    }
    if !s[..s.len() - eq_count]
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '/')
    {
        return None;
    }
    fn val(b: u8) -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let raw = s.as_bytes();
    for chunk in raw.chunks(4) {
        let a = val(chunk[0])?;
        let b = val(chunk[1])?;
        out.push((a << 2) | (b >> 4));
        if chunk[2] != b'=' {
            let c = val(chunk[2])?;
            out.push((b << 4) | (c >> 2));
            if chunk[3] != b'=' {
                let d = val(chunk[3])?;
                out.push((c << 6) | d);
            }
        } else if chunk[3] != b'=' {
            return None;
        }
    }
    Some(out)
}

/// 첨부 하나의 상한 — 2GiB(M-03). 넘으면 읽거나 복사하기 전에 거절한다.
const MAX_ATTACHMENT_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// 파일 내용이 base64 로 들어 있는 JSON 페이로드 자체의 상한 — 통째로 메모리에 읽으므로 더 작다. 큰 파일은 경로로 넘긴다.
const MAX_ATTACH_JSON_BYTES: u64 = 256 * 1024 * 1024;

/// R-02: 같은 내용의 첨부가 이미 있으면(`attachment_target_for_file` 이 그 경로를 돌려준다) 다시 복사하지 않는다.
/// 이미 `attachments/` 안에 있는 파일을 다시 첨부하면 원본과 대상이 같은 파일이라, `fs::copy(src, src)` 가 쓰기로
/// 열면서 **파일을 0바이트로 잘라 버렸다**.
fn copy_attachment_unless_present(src: &std::path::Path, target: &std::path::Path) -> std::io::Result<()> {
    if target.exists() {
        return Ok(());
    }
    std::fs::copy(src, target).map(|_| ())
}

fn check_attachment_size(path: &std::path::Path, limit: u64) -> anyhow::Result<()> {
    let len = std::fs::metadata(path)?.len();
    if len > limit {
        anyhow::bail!(
            "attachment is too large: {} is {len} bytes ({:.1} MiB), the limit is {limit} bytes ({:.0} MiB)",
            path.display(),
            len as f64 / (1024.0 * 1024.0),
            limit as f64 / (1024.0 * 1024.0)
        );
    }
    Ok(())
}

/// 첨부 JSON `name` 에서 경로 구분자 · `..` · 드라이브 문자를 차단해 `attachments/` 밖 쓰기를 막는다.
fn sanitize_attachment_filename(raw: &str) -> anyhow::Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok("attachment.bin".to_string());
    }
    if trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
        || trimmed.contains(':')
        || trimmed.contains('\0')
    {
        anyhow::bail!("invalid attachment filename (path traversal not allowed): {raw}");
    }
    // M-02: Windows 장치 이름(`CON`, `NUL.txt`…)과 끝 점·공백 이름은 일반 도구로 지울 수 없는 파일이 된다.
    if connect_engine::agent_manager::is_windows_reserved_name(trimmed) || trimmed.ends_with('.') || raw.ends_with(' ') {
        anyhow::bail!("invalid attachment filename (reserved or ends with a dot/space): {raw}");
    }
    let mut comps = std::path::Path::new(trimmed).components();
    match (comps.next(), comps.next()) {
        (Some(std::path::Component::Normal(_)), None) => Ok(trimmed.to_string()),
        _ => anyhow::bail!("invalid attachment filename: {raw}"),
    }
}

#[cfg(test)]
mod tests {
    use super::sanitize_attachment_filename;

    /// R-02 — `attachments/` 안의 파일을 다시 첨부해도(원본 == 대상) 내용이 잘려 나가지 않는다.
    #[test]
    fn copying_an_attachment_onto_itself_keeps_its_bytes() {
        let dir = std::env::temp_dir().join(format!("connect-att-self-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("a.txt");
        std::fs::write(&f, "keep me").unwrap();
        super::copy_attachment_unless_present(&f, &f).unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "keep me");
        let other = dir.join("b.txt");
        super::copy_attachment_unless_present(&f, &other).unwrap();
        assert_eq!(std::fs::read_to_string(&other).unwrap(), "keep me");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_interrupted_run_exits_130_even_when_it_returned_an_error() {
        use std::sync::atomic::Ordering::SeqCst;
        assert_eq!(super::exit_code_of(true), 0);
        assert_eq!(super::exit_code_of(false), 1);
        connect_engine::agent::RUN_INTERRUPTED.store(true, SeqCst);
        assert_eq!(super::exit_code_of(true), 130);
        assert_eq!(super::exit_code_of(false), 130);
        connect_engine::agent::RUN_INTERRUPTED.store(false, SeqCst);
    }

    /// M-03: 상한을 넘는 첨부는 읽기 전에 거절하고, 사유에 크기와 한도가 들어간다.
    #[test]
    fn attachment_size_check_refuses_files_over_the_limit() {
        let p = std::env::temp_dir().join(format!("connect-attach-size-{}", std::process::id()));
        std::fs::write(&p, vec![0u8; 3 * 1024 * 1024]).unwrap();
        assert!(super::check_attachment_size(&p, 4 * 1024 * 1024).is_ok());
        let err = super::check_attachment_size(&p, 2 * 1024 * 1024).unwrap_err().to_string();
        assert!(err.contains("too large") && err.contains("3.0 MiB") && err.contains("2 MiB"), "{err}");
        assert_eq!(super::MAX_ATTACHMENT_BYTES, 2 * 1024 * 1024 * 1024);
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn sanitize_attachment_filename_blocks_traversal_and_allows_plain_names() {
        assert_eq!(sanitize_attachment_filename("").unwrap(), "attachment.bin");
        assert_eq!(sanitize_attachment_filename("한글 파일.txt").unwrap(), "한글 파일.txt");
        assert!(sanitize_attachment_filename("../../evil.txt").is_err());
        assert!(sanitize_attachment_filename(r"..\evil.txt").is_err());
        assert!(sanitize_attachment_filename(r"C:\evil.txt").is_err());
        assert!(sanitize_attachment_filename("/etc/passwd").is_err());
        assert!(sanitize_attachment_filename("..").is_err());
        for bad in ["CON", "con.txt", "NUL.txt", "LPT1", "a.txt.", "a.txt "] {
            assert!(sanitize_attachment_filename(bad).is_err(), "{bad}");
        }
        for ok in ["console.txt", "한글.txt", ".gitignore", "com10.txt"] {
            assert_eq!(sanitize_attachment_filename(ok).unwrap(), ok);
        }
    }
}
