//! Connect Code Rust 하네스 — WebView2 버튼-클릭 검증 호스트.
//!
//! 원본 `vs2022/ConnectCode.Vs2022.Harness/Program.cs` 의 재구현.
//!
//! 화면 밖 WebView2 창(wry+tao)을 만들고, JS 스크립트로 버튼을 실제로 눌러 시나리오를 검증한다
//! (`scenarios` — 보내기 · 승인 · 중지 · 거부 · 질문 · 헤더 select · 렌더, `--with-daemon` 이면 상주 엔진 둘).
//!
//! ## 스레드 모델 — C# `Application.Run` + `DoEvents()` 에 대응
//!
//! WebView2(tao EventLoop) 는 메인 스레드에 머물러야 한다. 그래서:
//!   - **메인 스레드**: tao 이벤트 루프. `UserEvent(Cmd)` 로 웹뷰 작업을 실행한다.
//!   - **워커 스레드**: 시나리오를 지휘하고 `proxy.send_event` 로 메인 스레드에 커맨드를 보낸다.
//!   - **감시 스레드**: 한 회차의 제한 시간(기본 600초, `CONNECT_HARNESS_TIMEOUT_SEC`)을 넘기면
//!     `TIMEOUT` 을 출력하고 종료한다 — 워커가 죽거나 멈춰도 하네스는 끝난다.
//!
//! 사용법: `cli::USAGE`.
//! 종료 코드: 0 = 전부 통과 · 1~100 = 실패한 검사 수(100 상한) · 2 = 인자/입력 오류 ·
//! 101 = 하네스 자체 패닉 · 124 = 전체 제한 시간 초과.

mod cli;
mod engine;
mod report;
mod scenarios;
mod webview;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use serde_json::Value;
use tao::dpi::{PhysicalPosition, PhysicalSize, Position, Size};
use tao::event::Event;
use tao::event_loop::{ControlFlow, EventLoop, EventLoopBuilder, EventLoopProxy};
use tao::window::WindowBuilder;
use wry::http::Request;
use wry::WebViewBuilder;

use cli::{Opts, Parsed};
use report::{log, Iteration, Scenario};
use scenarios::{cleanup_run_files, Ctx, Def};
use webview::{lock, Cmd, IpcBus};

/// 워커가 정한 종료 코드 — 메인 스레드가 웹뷰를 닫은 뒤 이 코드로 끝낸다.
static EXIT_CODE: AtomicI32 = AtomicI32::new(0);

/// 한 회차의 제한 시간 기본값(초). 기준선 실행은 몇 초다.
const DEFAULT_TIMEOUT_SEC: u64 = 600;

/// 감시 스레드가 보는 것: 마감(없으면 쉬는 중)과 지금 도는 시나리오.
#[derive(Default)]
struct Watch {
    deadline: Mutex<Option<Instant>>,
    current: Mutex<String>,
    /// 끝난 회차들과 지금 도는 회차의 지금까지 결과 — 감시가 끊을 때 부분 리포트를 쓰는 데 쓴다(plan/44 S-02).
    finished: Mutex<Vec<Iteration>>,
    running: Mutex<Iteration>,
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let known: Vec<&str> = scenarios::ALL.iter().map(|d| d.id).collect();
    let mut opts = match cli::parse(&args, &known) {
        Ok(Parsed::Run(opts)) => *opts,
        Ok(Parsed::List) => {
            for d in scenarios::ALL {
                println!("{:18} {}{}", d.id, d.name, if d.daemon { "  (--with-daemon)" } else { "" });
            }
            return;
        }
        Err(why) => {
            eprintln!("FAIL {why}\n{}", cli::USAGE);
            std::process::exit(2);
        }
    };
    if !cfg!(windows) {
        // 화면 밖 WebView2 창과 `connect-engine.exe` 를 전제로 하는 Windows 전용 도구다.
        eprintln!("FAIL connect-harness runs on Windows only (WebView2)");
        std::process::exit(2);
    }
    if let Err(why) = validate_inputs(&opts.workspace, &opts.config_file, opts.question_config.as_deref()) {
        eprintln!("FAIL {why}");
        std::process::exit(2);
    }
    // 작업 폴더는 절대 경로로 쓴다 — 여기서 만든 경로를 환경 변수로도 넘기는데, 엔진은 상대 경로의
    // `CONNECT_CODE_DATA_DIR` 을 무시한다(`agents` 시나리오가 상대 경로에서만 실패했다).
    if let Ok(absolute) = std::path::absolute(&opts.workspace) {
        opts.workspace = absolute.to_string_lossy().into_owned();
    }
    if let Some(why) = unrunnable_selection(&opts) {
        eprintln!("FAIL {why}");
        std::process::exit(2);
    }
    report::set_json_mode(opts.json);

    let engine_bin = match std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf())) {
        Some(dir) => dir.join(format!("connect-engine{}", std::env::consts::EXE_SUFFIX)),
        None => {
            eprintln!("FAIL cannot locate the harness executable's folder");
            std::process::exit(1);
        }
    };
    if !engine_bin.exists() {
        eprintln!("FAIL engine binary not found: {}", engine_bin.display());
        std::process::exit(1);
    }

    run_harness(opts, engine_bin);
}

// ---------------------------------------------------------------- 입력 검사 · 종료 도우미

/// 실행 전에 입력을 확인한다 — 잘못된 설정을 엔진에 넘기면 60초를 기다린 뒤 사유 없이 실패했다(plan/15 H-5).
fn validate_inputs(workspace: &str, config_file: &str, question_config: Option<&str>) -> Result<(), String> {
    std::fs::create_dir_all(workspace).map_err(|e| format!("cannot create the workspace folder {workspace}: {e}"))?;
    check_json_file("config", config_file)?;
    if let Some(q) = question_config {
        check_json_file("question config", q)?;
    }
    Ok(())
}

fn check_json_file(label: &str, path: &str) -> Result<(), String> {
    let raw = std::fs::read(path).map_err(|e| format!("cannot read the {label} file {path}: {e}"))?;
    if raw.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return Err(format!("the {label} file {path} starts with a UTF-8 BOM — the engine cannot parse it; save it without BOM"));
    }
    serde_json::from_slice::<Value>(&raw).map_err(|e| format!("the {label} file {path} is not valid JSON: {e}"))?;
    Ok(())
}

/// 실패한 검사 수 → 종료 코드. 0 은 통과뿐이며, 256 이상이 0 으로 감기지 않게 100 에서 멈춘다.
fn exit_code_for(failed: u32) -> i32 {
    failed.min(100) as i32
}

/// `--only` 로 직접 고른 시나리오가 질문 설정이 없어 실행될 수 없으면 사유(plan/44 S-01).
/// 직접 고른 시나리오를 조용히 건너뛰고 "통과"로 끝내면 아무것도 확인하지 않은 채 성공 종료 코드가 나온다.
fn unrunnable_selection(opts: &Opts) -> Option<String> {
    // 아무것도 돌지 않는 선택은 확인한 것 없이 "통과"가 된다(plan/46 K-19).
    let runs_something = |d: &&scenarios::Def| opts.question_config.is_some() || !d.needs_question;
    if opts.only.is_empty() && !scenarios::select(opts).iter().any(runs_something) {
        return Some("no scenario would run — --skip leaves nothing that can run with these arguments".to_string());
    }
    if !opts.only.is_empty() && scenarios::select(opts).is_empty() {
        return Some("no scenario would run — --only and --skip cancel each other out".to_string());
    }
    if opts.only.is_empty() || opts.question_config.is_some() {
        return None;
    }
    scenarios::select(opts)
        .iter()
        .find(|d| d.needs_question)
        .map(|d| format!("scenario '{}' needs the question config (3rd argument) — it would be skipped and the run would pass without checking it", d.id))
}

/// 한 회차의 전체 제한 시간. 환경 변수 값이 있으면 그대로, 없거나 0·숫자가 아니면
/// `max(기본 600초, 시나리오 수 × 시나리오 제한 + 60초)` — 시나리오 제한이 먼저 걸려 어느 시나리오가 느렸는지 남게 한다(plan/44 S-02).
fn watchdog_limit(raw: Option<&str>, scenarios: usize, scenario_timeout: u64) -> Duration {
    if let Some(secs) = raw.and_then(|v| v.trim().parse::<u64>().ok()).filter(|s| *s > 0) {
        return Duration::from_secs(secs);
    }
    let secs = if scenario_timeout == 0 {
        DEFAULT_TIMEOUT_SEC
    } else {
        (scenarios as u64).saturating_mul(scenario_timeout).saturating_add(60).max(DEFAULT_TIMEOUT_SEC)
    };
    Duration::from_secs(secs)
}

/// 감시가 회차를 끊을 때 남길 부분 결과 — 끝난 회차 + 지금까지의 현재 회차 + 멈춘 시나리오 한 줄.
fn timeout_iterations(watch: &Watch, current: &str) -> Vec<Iteration> {
    let mut all = lock(&watch.finished).clone();
    let mut running = lock(&watch.running).clone();
    if !current.is_empty() {
        let mut stuck = Scenario::new("watchdog", current);
        stuck.timed_out = true;
        stuck.check("finished within the overall time limit", false, Some(format!("TIMEOUT during: {current}")));
        running.scenarios.push(stuck);
    }
    all.push(running);
    all
}

/// 하네스를 끝낸다 — 자식 정리 + 웹뷰 데이터 폴더 정리를 한 뒤 종료 코드로 나간다.
fn finish(code: i32) -> ! {
    engine::kill_live_children();
    webview::remove_webview_data_dir();
    webview::remove_dir_retrying(&engine::data_dir());
    std::process::exit(code)
}

/// 어느 스레드에서든 끝내기 — 자식과 실행 파일을 치우고, 메인 스레드가 웹뷰를 닫은 뒤 `finish` 하게 한다
/// (웹뷰가 열린 채로는 데이터 폴더가 지워지지 않는다).
fn shutdown(workspace: &str, proxy: &EventLoopProxy<Cmd>, code: i32) -> ! {
    engine::kill_live_children();
    cleanup_run_files(workspace);
    EXIT_CODE.store(code, Ordering::SeqCst);
    let _ = proxy.send_event(Cmd::Exit);
    // 메인 스레드가 응답하지 않으면 여기서 끝낸다.
    thread::sleep(Duration::from_secs(10));
    finish(code)
}

/// 전체 — 메인 스레드(이벤트 루프) + 워커 스레드(시나리오 지휘) + 감시 스레드.
fn run_harness(opts: Opts, engine_bin: PathBuf) {
    webview::prepare_webview_data_dir();

    // 메인 스레드 — WebView2 가 요구하는 UI 스레드.
    let event_loop: EventLoop<Cmd> = EventLoopBuilder::<Cmd>::with_user_event().build();
    let window = WindowBuilder::new()
        .with_title("Connect Harness")
        .with_inner_size(Size::Physical(PhysicalSize::new(900, 900)))
        .with_position(Position::Physical(PhysicalPosition::new(-32000, -32000)))
        .with_decorations(false)
        .with_resizable(false)
        .with_visible(true)
        .build(&event_loop)
        .expect("window creation failed");

    let bus: Arc<IpcBus> = Arc::default();
    let proxy = event_loop.create_proxy();
    let ctx = Ctx::new(&opts, engine_bin, bus.clone(), proxy.clone());
    let watch: Arc<Watch> = Arc::default();

    // 감시 스레드 — 워커가 죽거나 멈춰도 하네스가 영원히 매달리지 않게 한다(plan/15 H-1).
    {
        let (watch, proxy, workspace, opts) = (watch.clone(), proxy.clone(), opts.workspace.clone(), opts.clone());
        thread::spawn(move || loop {
            thread::sleep(Duration::from_millis(200));
            if lock(&watch.deadline).is_some_and(|d| Instant::now() >= d) {
                let scenario = lock(&watch.current).clone();
                log(&format!("\nTIMEOUT during: {}", if scenario.is_empty() { "(start)" } else { &scenario }));
                publish_report(&opts, &timeout_iterations(&watch, &scenario));
                shutdown(&workspace, &proxy, 124);
            }
        });
    }

    // 워커 스레드 — 시나리오 지휘(C# Main 의 역할).
    {
        let proxy = proxy.clone();
        thread::spawn(move || {
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run_all(&ctx, &opts, &watch)));
            let code = outcome.unwrap_or_else(|p| {
                let what = p.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| p.downcast_ref::<String>().cloned());
                log(&format!("FAIL harness crashed during '{}': {}", lock(&watch.current), what.as_deref().unwrap_or("(no message)")));
                101
            });
            // 종료 코드는 메인 스레드가 웹뷰를 닫은 뒤 `finish` 로 정한다(tao 의 `Exit` 는 항상 0 으로 끝낸다).
            shutdown(&opts.workspace, &proxy, code);
        });
    }

    // 메인 스레드 — 웹뷰 + 이벤트 루프(C# Application.Run 의 역할).
    let mut webview = Some(
        WebViewBuilder::new()
            .with_ipc_handler(move |req: Request<String>| {
                if let Ok(v) = serde_json::from_str::<Value>(req.body()) {
                    if v["type"] == "__harnessJsError" {
                        log(&format!("       (화면 스크립트 오류: {})", v["error"].as_str().unwrap_or("")));
                        return;
                    }
                    bus.push(v);
                }
            })
            .build(&window)
            .expect("webview creation failed"),
    );

    // 데스크톱과 같은 페이지를 싣는다 — 원본 자산을 인라인한 page_html().
    // 화면 파일을 직접 싣으면 스크립트 없는 뼈대만 떠서 검사가 전부 실패한다.
    let html = connect_engine::webview::page_html(&None).expect("webview page html failed");
    webview.as_ref().expect("webview alive").load_html(&html).expect("html load failed");

    event_loop.run(move |event, _el, cf| {
        // `UserEvent`(프록시) 와 WebView2 메시지가 오면 깨어나므로 주기 깨움이 필요 없다.
        *cf = ControlFlow::Wait;
        let Event::UserEvent(cmd) = event else { return };
        if matches!(cmd, Cmd::Exit) {
            // 웹뷰를 먼저 닫아 WebView2 프로세스가 데이터 폴더를 놓게 한 뒤 폴더를 지우고 종료 코드로 끝낸다.
            drop(webview.take());
            finish(EXIT_CODE.load(Ordering::SeqCst));
        }
        let Some(wv) = webview.as_ref() else { return };
        match cmd {
            // 결과를 콜백에서 바로 보낸다. 여기서 블록하면 WebView2 메시지 루프가
            // 펌핑되지 않아 콜백 자체가 fire되지 않는다(C# DoEvents() 와 같은 함정).
            Cmd::Eval(js, reply) => {
                let _ = wv.evaluate_script_with_callback(&js, move |r| {
                    let _ = reply.send(r);
                });
            }
            Cmd::Fire(js) => {
                engine::fire_delivered();
                let _ = wv.evaluate_script(&js);
            }
            Cmd::Flush(ack) => {
                let _ = wv.evaluate_script_with_callback("void 0", move |_| {
                    let _ = ack.send(());
                });
            }
            Cmd::Reload(ack) => {
                if wv.load_html(&html).is_ok() {
                    let _ = ack.send(());
                }
            }
            Cmd::Exit => {}
        }
    });
}

// ---------------------------------------------------------------- 실행 순서

/// 회차 반복과 `--watch`. 돌려주는 값은 종료 코드.
fn run_all(ctx: &Ctx, opts: &Opts, watch: &Watch) -> i32 {
    let selected = scenarios::select(opts);
    let limit = watchdog_limit(std::env::var("CONNECT_HARNESS_TIMEOUT_SEC").ok().as_deref(), selected.len() + 1, opts.scenario_timeout);
    let quit = opts.watch.then(watch_for_quit);
    let mut first_load = true;
    loop {
        let stamps = file_stamps(ctx);
        if !first_load {
            if let Err(why) = validate_inputs(&ctx.workspace, &ctx.config_file, ctx.question_config.as_deref()) {
                log(&format!("FAIL {why}"));
                let Some(quit) = &quit else { return 2 };
                log("\n(--watch: 엔진·설정 파일이 바뀌면 다시 돌립니다. q 를 입력하면 끝납니다)");
                loop {
                    thread::sleep(Duration::from_millis(300));
                    if quit.load(Ordering::SeqCst) {
                        return 2;
                    }
                    if file_stamps(ctx) != stamps {
                        thread::sleep(Duration::from_millis(300));
                        break;
                    }
                }
                continue;
            }
        }
        let mut done: Vec<Iteration> = Vec::new();
        lock(&watch.finished).clear();
        for i in 0..opts.repeat {
            if opts.repeat > 1 {
                log(&format!("== 반복 {}/{} ==", i + 1, opts.repeat));
            }
            *lock(&watch.deadline) = Some(Instant::now() + limit);
            done.push(run_iteration(ctx, opts, watch, &selected, first_load));
            lock(&watch.finished).push(done.last().cloned().unwrap_or_default());
            *lock(&watch.running) = Iteration::default();
            first_load = false;
            if opts.fail_fast && done.last().is_some_and(|it| it.failed() > 0) {
                break;
            }
        }
        *lock(&watch.deadline) = None;
        let failed: u32 = done.iter().map(Iteration::failed).sum();
        log(&format!("\n       검사 {}개", done.iter().map(|it| it.passed() + it.failed()).sum::<u32>()));
        // 건너뜀은 검사 수에 안 들어가 통과처럼 보였다 — 숨기지 않고 보인다(plan/44 S-01). `--strict-skip` 면 실패로 센다.
        let skipped: Vec<String> = done.iter().flat_map(Iteration::skipped_ids).collect();
        let failed = failed + if opts.strict_skip { skipped.len() as u32 } else { 0 };
        if !skipped.is_empty() {
            let mut unique = skipped.clone();
            unique.dedup();
            log(&format!("       건너뜀 {}개 ({}) — 실행하지 않았다", skipped.len(), unique.join(", ")));
        }
        log(&match (failed, skipped.len()) {
            (0, 0) => "ALL PASS".to_string(),
            (0, n) => format!("ALL PASS (건너뜀 {n}개 제외)"),
            (n, _) => format!("{n} FAILED"),
        });
        publish_report(opts, &done);
        let code = exit_code_for(failed);
        let Some(quit) = &quit else { return code };
        log("\n(--watch: 엔진·설정 파일이 바뀌면 다시 돌립니다. q 를 입력하면 끝납니다)");
        loop {
            thread::sleep(Duration::from_millis(300));
            if quit.load(Ordering::SeqCst) {
                return code;
            }
            if file_stamps(ctx) != stamps {
                thread::sleep(Duration::from_millis(300)); // 쓰는 중일 수 있다.
                break;
            }
        }
    }
}

fn run_iteration(ctx: &Ctx, opts: &Opts, watch: &Watch, selected: &[&Def], first_load: bool) -> Iteration {
    let started = Instant::now();
    let mut it = Iteration::default();
    *lock(&watch.running) = Iteration::default();
    let mut prep = Scenario::new("ready", "0 준비");
    log("[0 준비]");
    *lock(&watch.current) = prep.name.clone();
    let ready = if first_load { ctx.wait_ipc("ready", 20_000).is_some() } else { ctx.reset_webview() };
    prep.check("webview says ready", ready, None);
    it.scenarios.push(prep);
    *lock(&watch.running) = it.clone();
    if !ready {
        // 화면이 없으면 뒤 시나리오는 모두 각자의 대기 한도를 채우며 실패한다 — 바로 끝낸다.
        log("       (화면이 준비되지 않아 나머지 시나리오를 건너뜁니다)");
    }
    // 방금 실린 화면은 다시 실을 필요가 없다.
    let mut fresh = true;
    for def in selected.iter().filter(|_| ready) {
        let mut scenario = Scenario::new(def.id, def.name);
        if def.needs_question && ctx.question_config.is_none() {
            log(&format!("       ({} 시나리오 건너뜀 — question-config.json 을 주지 않았다)", def.id));
            scenario.skipped = true;
            it.scenarios.push(scenario);
            *lock(&watch.running) = it.clone();
            continue;
        }
        log(&format!("[{}]", def.name));
        *lock(&watch.current) = def.name.to_string();
        let begun = Instant::now();
        if !fresh && !ctx.reset_webview() {
            scenario.check("webview reset", false, None);
        } else {
            *lock(&ctx.deadline) = (opts.scenario_timeout > 0).then(|| Instant::now() + Duration::from_secs(opts.scenario_timeout));
            (def.run)(ctx, &mut scenario);
            if ctx.expired() && scenario.failed > 0 {
                scenario.timed_out = true;
                log(&format!("       (시나리오 제한 시간 {}초를 넘겼습니다)", opts.scenario_timeout));
            }
            *lock(&ctx.deadline) = None;
        }
        fresh = false;
        scenario.elapsed_ms = begun.elapsed().as_millis() as u64;
        let failed = scenario.failed;
        it.scenarios.push(scenario);
        *lock(&watch.running) = it.clone();
        if opts.fail_fast && failed > 0 {
            break;
        }
    }
    cleanup_run_files(&ctx.workspace);
    it.elapsed_ms = started.elapsed().as_millis() as u64;
    it
}

fn publish_report(opts: &Opts, done: &[Iteration]) {
    if !opts.json && opts.report.is_none() {
        return;
    }
    let val = report::to_json(done);
    if opts.json {
        let out = if opts.watch {
            serde_json::to_string(&val)
        } else {
            serde_json::to_string_pretty(&val)
        }
        .unwrap_or_default();
        println!("{out}");
    }
    if let Some(path) = &opts.report {
        let text = serde_json::to_string_pretty(&val).unwrap_or_default();
        if let Err(e) = std::fs::write(path, &text) {
            eprintln!("FAIL cannot write the report {}: {e}", path.display());
        }
    }
}

/// `--watch` 가 지켜보는 파일의 (크기, 수정 시각).
fn file_stamps(ctx: &Ctx) -> Vec<Option<(u64, SystemTime)>> {
    [Some(ctx.engine_bin.as_path()), Some(Path::new(&ctx.config_file)), ctx.question_config.as_deref().map(Path::new)]
        .into_iter()
        .flatten()
        .map(|p| std::fs::metadata(p).ok().and_then(|m| Some((m.len(), m.modified().ok()?))))
        .collect()
}

fn watch_stdin_action(read: std::io::Result<usize>, line: &str) -> Option<bool> {
    match read {
        Ok(0) | Err(_) => Some(false),
        Ok(_) if line.trim() == "q" => Some(true),
        Ok(_) => None,
    }
}

/// 표준입력에서 `q` 를 읽으면 참이 된다. EOF/오류로 닫히면 종료 플래그를 세우지 않고 스레드만 끝낸다.
fn watch_for_quit() -> Arc<AtomicBool> {
    let quit = Arc::new(AtomicBool::new(false));
    let flag = quit.clone();
    thread::spawn(move || {
        let mut line = String::new();
        loop {
            line.clear();
            match watch_stdin_action(std::io::stdin().read_line(&mut line), &line) {
                Some(true) => {
                    flag.store(true, Ordering::SeqCst);
                    break;
                }
                Some(false) => break,
                None => continue,
            }
        }
    });
    quit
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_code_is_zero_only_for_no_failures_and_never_wraps() {
        assert_eq!(exit_code_for(0), 0);
        assert_eq!(exit_code_for(1), 1);
        assert_eq!(exit_code_for(99), 99);
        assert_eq!(exit_code_for(256), 100, "256 failures must not wrap to a passing 0");
        assert_eq!(exit_code_for(u32::MAX), 100);
    }

    #[test]
    fn watchdog_limit_falls_back_to_the_default_for_missing_zero_or_garbage() {
        assert_eq!(watchdog_limit(None, 1, 90), Duration::from_secs(DEFAULT_TIMEOUT_SEC));
        assert_eq!(watchdog_limit(Some("0"), 1, 90), Duration::from_secs(DEFAULT_TIMEOUT_SEC));
        assert_eq!(watchdog_limit(Some("abc"), 1, 90), Duration::from_secs(DEFAULT_TIMEOUT_SEC));
        assert_eq!(watchdog_limit(Some(" 45 "), 99, 90), Duration::from_secs(45), "명시한 값이 우선");
    }

    #[test]
    fn watchdog_limit_outlasts_every_scenario_limit_combined() {
        // 기본 7개(+준비 1) × 90초 = 720 + 60 → 600 을 넘으므로 시나리오 제한이 먼저 걸린다.
        assert_eq!(watchdog_limit(None, 8, 90), Duration::from_secs(780));
        assert_eq!(watchdog_limit(None, 10, 90), Duration::from_secs(960));
        assert_eq!(watchdog_limit(None, 2, 10), Duration::from_secs(DEFAULT_TIMEOUT_SEC), "짧으면 기본값 이하로 내려가지 않는다");
        assert_eq!(watchdog_limit(None, 8, 0), Duration::from_secs(DEFAULT_TIMEOUT_SEC), "시나리오 제한 없음 → 기본값");
    }

    #[test]
    fn an_explicit_only_that_would_be_skipped_is_refused() {
        let base = |only: &[&str], question: Option<&str>| Opts {
            workspace: "w".into(),
            config_file: "c".into(),
            question_config: question.map(String::from),
            only: only.iter().map(|s| s.to_string()).collect(),
            skip: Vec::new(),
            repeat: 1,
            fail_fast: false,
            scenario_timeout: 90,
            json: false,
            report: None,
            watch: false,
            with_daemon: false,
            strict_skip: false,
        };
        assert!(unrunnable_selection(&base(&["question"], None)).unwrap().contains("question"));
        assert!(unrunnable_selection(&base(&["send", "question"], None)).is_some());
        assert!(unrunnable_selection(&base(&["question"], Some("q.json"))).is_none(), "설정이 있으면 통과");
        assert!(unrunnable_selection(&base(&["send"], None)).is_none());
        assert!(unrunnable_selection(&base(&[], None)).is_none(), "기본 실행은 건너뛰고 요약에 보인다");
        // 고른 것이 하나도 남지 않으면 오류(plan/46 K-19).
        let mut emptied = base(&["send"], None);
        emptied.skip = vec!["send".to_string()];
        assert!(unrunnable_selection(&emptied).is_some());
        let mut only_question_left = base(&[], None);
        only_question_left.skip = scenarios::ALL.iter().filter(|d| d.id != "question").map(|d| d.id.to_string()).collect();
        assert!(unrunnable_selection(&only_question_left).is_some(), "질문 설정 없이는 남은 것이 돌지 않는다");
    }

    #[test]
    fn the_watchdog_leaves_a_partial_report() {
        let watch = Watch::default();
        let mut done = Iteration::default();
        done.scenarios.push(Scenario::new("send", "1"));
        lock(&watch.finished).push(done);
        let mut running = Iteration::default();
        running.scenarios.push(Scenario::new("stop", "3"));
        *lock(&watch.running) = running;
        let parts = timeout_iterations(&watch, "4 거부 버튼");
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].scenarios[0].id, "send");
        let last = parts[1].scenarios.last().unwrap();
        assert!(last.timed_out && last.failed == 1, "멈춘 시나리오가 실패로 남는다");
        assert_eq!(last.name, "4 거부 버튼");
    }

    #[test]
    fn input_validation_names_the_problem_instead_of_failing_a_minute_later() {
        let dir = std::env::temp_dir().join(format!("connect-harness-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ws = dir.join("ws");
        let good = dir.join("good.json");
        let bad = dir.join("bad.json");
        let bom = dir.join("bom.json");
        std::fs::write(&good, "{\"engine\":\"openai-compat\"}").unwrap();
        std::fs::write(&bad, "{bad json").unwrap();
        std::fs::write(&bom, b"\xEF\xBB\xBF{}").unwrap();
        let (ws_s, good_s, bad_s, bom_s) = (
            ws.to_string_lossy().into_owned(),
            good.to_string_lossy().into_owned(),
            bad.to_string_lossy().into_owned(),
            bom.to_string_lossy().into_owned(),
        );
        assert!(validate_inputs(&ws_s, &good_s, None).is_ok());
        assert!(validate_inputs(&ws_s, &good_s, Some(&good_s)).is_ok());
        assert!(validate_inputs(&ws_s, &bad_s, None).unwrap_err().contains("not valid JSON"));
        assert!(validate_inputs(&ws_s, &bom_s, None).unwrap_err().contains("BOM"));
        assert!(validate_inputs(&ws_s, &good_s, Some(&bad_s)).unwrap_err().contains("question config"));
        let missing = dir.join("nope.json").to_string_lossy().into_owned();
        assert!(validate_inputs(&ws_s, &missing, None).unwrap_err().contains("cannot read"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn watch_stdin_action_ignores_eof_and_only_quits_on_q() {
        assert_eq!(watch_stdin_action(Ok(0), ""), Some(false));
        assert_eq!(watch_stdin_action(Ok(4), "abc\n"), None);
        assert_eq!(watch_stdin_action(Ok(2), "q\n"), Some(true));
    }
}
