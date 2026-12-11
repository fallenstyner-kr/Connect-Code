//! Connect Code Rust 하네스 — WebView2 버튼-클릭 검증 호스트.
//!
//! 원본 `vs2022/ConnectCode.Vs2022.Harness/Program.cs` 의 재구현.
//!
//! 화면 밖 WebView2 창(wry+tao)을 만들고, JS 스크립트로 버튼을 실제로 눌러
//! 시나리오를 검증한다:
//!   1. 보내기 버튼 — 입력 → 클릭 → prompt IPC → 엔진 실행
//!   2. 승인 버튼 — 카드 렌더 → Allow Once 클릭 → permissionDecision → 조종 파일 → 도구 실행
//!   3. 중지 버튼 — 새 카드 → 중지 클릭 → stopGeneration → 조종 파일 → 신속 종료
//!   4. 거부 버튼 — 카드 → Deny 클릭 → permissionDecision(deny) → 도구가 실행되지 않음
//!   5. 질문 버튼 — 질문 카드 → 선택지 클릭 → userQuestionDecision → 조종 파일
//!
//! ## 스레드 모델 — C# `Application.Run` + `DoEvents()` 에 대응
//!
//! WebView2(tao EventLoop) 는 메인 스레드에 머물러야 한다. 그래서:
//!   - **메인 스레드**: tao 이벤트 루프. `UserEvent(Cmd)` 로 웹뷰 작업을 실행한다
//!     (C# `Application.Run(form)` 의 역할).
//!   - **워커 스레드**: C# 하네스의 `Main` 로직처럼 시나리오를 지휘하고,
//!     `proxy.send_event` 로 메인 스레드에 커맨드를 보낸다(C# `DoEvents()` 의 역할).
//!   - **감시 스레드**: 전체 제한 시간(기본 600초, `CONNECT_HARNESS_TIMEOUT_SEC`)을 넘기면
//!     `TIMEOUT` 을 출력하고 종료한다 — 워커가 죽거나 멈춰도 하네스는 끝난다.
//!
//! 사용법: `connect-harness.exe <작업폴더> <설정파일> [질문설정파일]`
//! 종료 코드: 0 = 전부 통과 · 1~100 = 실패한 검사 수(100 상한) · 2 = 인자/입력 오류 ·
//! 101 = 하네스 자체 패닉 · 124 = 전체 제한 시간 초과.

use std::collections::VecDeque;
use std::io::{BufRead, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicI32, AtomicU32, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;
use tao::dpi::{PhysicalPosition, PhysicalSize, Position, Size};
use tao::event::Event;
use tao::event_loop::{ControlFlow, EventLoop, EventLoopBuilder, EventLoopProxy};
use tao::window::WindowBuilder;
use wry::http::Request;
use wry::WebViewBuilder;

/// 메인(UI) 스레드로 가는 커맨드.
enum Cmd {
    Eval(String, mpsc::Sender<String>),
    Exit,
}

/// 웹뷰→호스트 IPC 메시지 대기열.
type IpcQueue = Arc<Mutex<Vec<Value>>>;

/// 지금까지 판정한 검사 수 — 끝에 요약으로 찍는다(문서의 검사 수가 이 값을 인용한다).
static CHECKS: AtomicU32 = AtomicU32::new(0);
/// 워커가 정한 종료 코드 — 메인 스레드가 웹뷰를 닫은 뒤 이 코드로 끝낸다.
static EXIT_CODE: AtomicI32 = AtomicI32::new(0);
/// 지금 도는 시나리오 이름 — 시간 초과·패닉 보고에 쓴다.
static CURRENT_SCENARIO: Mutex<String> = Mutex::new(String::new());
/// 살아 있는 자식 엔진 pid — 감시·패닉 종료가 `Drop` 없이 끝나도 고아 프로세스를 남기지 않게 한다.
static LIVE_CHILDREN: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// 전체 제한 시간 기본값(초). 기준선 실행은 6초 안팎이다.
const DEFAULT_TIMEOUT_SEC: u64 = 600;
/// 시나리오 사이에 이전 엔진이 끝나길 기다리는 시간.
const RUN_EXIT_WAIT_MS: u64 = 15_000;
/// 오래된(이전 실행이 남긴) 웹뷰 데이터 폴더를 치우는 기준.
const STALE_WEBVIEW_DIR_AGE: Duration = Duration::from_secs(6 * 3600);

#[derive(Clone)]
struct Ctx {
    ipc: IpcQueue,
    engine_bin: PathBuf,
    workspace: String,
    config_file: String,
    question_config: Option<String>,
    /// 엔진을 띄울 때마다 1 씩 올라 실행별 조종·세션 파일 이름을 정한다(엔진끼리 inbox 를 나눠 갖지 않게).
    run_seq: Arc<AtomicUsize>,
}

impl Ctx {
    /// 현재(가장 최근 시작한) 실행의 조종 파일 — 응답·중지는 이 파일의 inbox 로 쓴다.
    fn control_file(&self) -> PathBuf {
        Path::new(&self.workspace).join(format!("control-{}.json", self.run_seq.load(Ordering::SeqCst)))
    }

    fn session_file(&self) -> PathBuf {
        Path::new(&self.workspace).join(format!("session-{}.json", self.run_seq.load(Ordering::SeqCst)))
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 2 {
        eprintln!("usage: connect-harness <workspace> <config.json> [question-config.json]");
        std::process::exit(2);
    }
    if !cfg!(windows) {
        // 화면 밖 WebView2 창과 `connect-engine.exe` 를 전제로 하는 Windows 전용 도구다.
        eprintln!("FAIL connect-harness runs on Windows only (WebView2)");
        std::process::exit(2);
    }
    let workspace = args[0].clone();
    let config_file = args[1].clone();
    let question_config = args.get(2).cloned();

    if let Err(why) = validate_inputs(&workspace, &config_file, question_config.as_deref()) {
        eprintln!("FAIL {why}");
        std::process::exit(2);
    }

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

    let ctx = Ctx {
        ipc: Arc::new(Mutex::new(Vec::new())),
        engine_bin,
        workspace,
        config_file,
        question_config,
        run_seq: Arc::new(AtomicUsize::new(0)),
    };

    run_harness(&ctx);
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

/// 환경 변수의 전체 제한 시간(초). 비었거나 0·숫자가 아니면 기본값.
fn watchdog_limit(raw: Option<&str>) -> Duration {
    let secs = raw
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|s| *s > 0)
        .unwrap_or(DEFAULT_TIMEOUT_SEC);
    Duration::from_secs(secs)
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    // 다른 스레드가 패닉하며 잠금을 쥐고 있었어도(오염) 데이터는 그대로 쓴다 — 하네스가 거기서 죽지 않게.
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn set_scenario(name: &str) {
    *lock(&CURRENT_SCENARIO) = name.to_string();
    println!("[{name}]");
}

fn panic_text(p: &(dyn std::any::Any + Send)) -> String {
    p.downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| p.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "(no message)".to_string())
}

/// 살아 있는 자식 엔진을 모두 정리한다(프로세스 트리 포함).
fn kill_live_children() {
    let pids: Vec<u32> = lock(&LIVE_CHILDREN).drain(..).collect();
    for pid in pids {
        connect_engine::tools::kill_process_tree(pid);
    }
}

/// 하네스를 끝낸다 — 자식 정리 + 웹뷰 데이터 폴더 정리를 한 뒤 종료 코드로 나간다.
fn finish(code: i32) -> ! {
    kill_live_children();
    remove_webview_data_dir();
    std::process::exit(code)
}

fn webview_data_dir() -> PathBuf {
    std::env::temp_dir().join(format!("connect-harness-wv-{}", std::process::id()))
}

/// WebView2 사용자 데이터 폴더를 exe 옆이 아닌 임시 폴더에 둔다(설치 폴더가 쓰기 불가여도, 동시 실행끼리도 안전).
/// 이미 `WEBVIEW2_USER_DATA_FOLDER` 가 있으면 그것을 존중한다.
fn prepare_webview_data_dir() {
    sweep_stale_webview_dirs(&std::env::temp_dir(), STALE_WEBVIEW_DIR_AGE);
    if std::env::var_os("WEBVIEW2_USER_DATA_FOLDER").is_none() {
        std::env::set_var("WEBVIEW2_USER_DATA_FOLDER", webview_data_dir());
    }
}

fn remove_webview_data_dir() {
    let dir = webview_data_dir();
    if std::env::var_os("WEBVIEW2_USER_DATA_FOLDER").map(PathBuf::from).as_deref() != Some(dir.as_path()) {
        return; // 우리가 만든 폴더가 아니다.
    }
    // 웹뷰를 닫은 직후에는 WebView2 프로세스가 아직 파일을 쥐고 있을 수 있다 — 잠깐 기다리며 다시 시도한다.
    for _ in 0..30 {
        if std::fs::remove_dir_all(&dir).is_ok() || !dir.exists() {
            return;
        }
        thread::sleep(Duration::from_millis(100));
    }
}

/// 이전 실행이 남긴 `connect-harness-wv-*` 폴더 중 `max_age` 이상 된 것을 지운다(지금 실행 중인 다른 하네스의 것은 건드리지 않는다).
fn sweep_stale_webview_dirs(temp: &Path, max_age: Duration) {
    let Ok(entries) = std::fs::read_dir(temp) else { return };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !name.starts_with("connect-harness-wv-") {
            continue;
        }
        let old = e
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age >= max_age);
        if old {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

/// 전체 — 메인 스레드(이벤트 루프) + 워커 스레드(시나리오 지휘) + 감시 스레드.
fn run_harness(ctx: &Ctx) {
    prepare_webview_data_dir();

    // 메인 스레드 — WebView2 가 요구하는 UI 스레드.
    let mut builder = EventLoopBuilder::<Cmd>::with_user_event();
    let event_loop: EventLoop<Cmd> = builder.build();
    let window = WindowBuilder::new()
        .with_title("Connect Harness")
        .with_inner_size(Size::Physical(PhysicalSize::new(900, 900)))
        .with_position(Position::Physical(PhysicalPosition::new(-32000, -32000)))
        .with_decorations(false)
        .with_resizable(false)
        .with_visible(true)
        .build(&event_loop)
        .expect("window creation failed");

    let ipc = ctx.ipc.clone();
    let proxy = event_loop.create_proxy();

    // 감시 스레드 — 워커가 죽거나 멈춰도 하네스가 영원히 매달리지 않게 한다(plan/15 H-1).
    let limit = watchdog_limit(std::env::var("CONNECT_HARNESS_TIMEOUT_SEC").ok().as_deref());
    thread::spawn(move || {
        thread::sleep(limit);
        let scenario = lock(&CURRENT_SCENARIO).clone();
        println!("\nTIMEOUT after {}s during: {}", limit.as_secs(), if scenario.is_empty() { "(start)" } else { &scenario });
        finish(124);
    });

    // 워커 스레드 — 시나리오 지휘(C# Main 의 역할).
    let ctx_w = ctx.clone();
    let proxy_w = proxy.clone();
    thread::spawn(move || {
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run_tests(&ctx_w, &proxy_w)));
        println!();
        match outcome {
            Err(p) => {
                let scenario = lock(&CURRENT_SCENARIO).clone();
                println!("FAIL harness crashed during '{scenario}': {}", panic_text(p.as_ref()));
                finish(101);
            }
            Ok(failed) => {
                println!("       검사 {}개", CHECKS.load(Ordering::SeqCst));
                if failed == 0 {
                    println!("ALL PASS");
                } else {
                    println!("{failed} FAILED");
                }
                // 종료 코드는 메인 스레드가 웹뷰를 닫은 뒤 `finish` 로 정한다(tao 의 `Exit` 는 항상 0 으로 끝낸다).
                let code = exit_code_for(failed);
                EXIT_CODE.store(code, Ordering::SeqCst);
                let _ = proxy_w.send_event(Cmd::Exit);
                // 메인 스레드가 응답하지 않으면 여기서 끝낸다.
                thread::sleep(Duration::from_secs(10));
                finish(code);
            }
        }
    });

    // 메인 스레드 — 웹뷰 + 이벤트 루프(C# Application.Run 의 역할).
    let mut webview = Some(WebViewBuilder::new()
        .with_ipc_handler(move |req: Request<String>| {
            let body = req.body().to_string();
            if let Ok(v) = serde_json::from_str::<Value>(&body) {
                lock(&ipc).push(v);
            }
        })
        .build(&window)
        .expect("webview creation failed"));

    // 데스크톱과 같은 페이지를 싣는다 — 원본 자산을 인라인한 page_html().
    // 화면 파일을 직접 싣으면 스크립트 없는 뼈대만 떠서 검사가 전부 실패한다.
    let html = connect_engine::webview::page_html(&None).expect("webview page html failed");
    webview
        .as_ref()
        .expect("webview alive")
        .load_html(&html)
        .expect("html load failed");

    event_loop.run(move |event, _el, cf| {
        // qwen-code 비교조사(2026-12-05, plan/07 §3.4) — `Poll`은 이벤트가 없어도 매 반복
        // 즉시 다시 깨워 CPU 1코어를 100% 점유하는 busy-spin이다. `WaitUntil`은 실제
        // 이벤트(IPC/Eval 응답 등)가 오면 그 즉시 깨어나고, 없으면 25ms마다만 깨어나
        // 시나리오 타이밍에 영향 없이 CPU 점유율만 낮춘다.
        // plan/18 E-5: `UserEvent`(프록시) 와 WebView2 메시지가 오면 깨어나므로 주기 깨움이 필요 없다.
        *cf = ControlFlow::Wait;
        match event {
            Event::UserEvent(Cmd::Eval(js, reply)) => {
                // 결과를 콜백에서 바로 보낸다. 여기서 블록하면 WebView2 메시지 루프가
                // 펌핑되지 않아 콜백 자체가 fire되지 않는다(C# DoEvents() 와 같은 함정).
                if let Some(wv) = webview.as_ref() {
                    let _ = wv.evaluate_script_with_callback(&js, move |r| {
                        let _ = reply.send(r);
                    });
                }
            }
            Event::UserEvent(Cmd::Exit) => {
                // 웹뷰를 먼저 닫아 WebView2 프로세스가 데이터 폴더를 놓게 한 뒤 폴더를 지우고 종료 코드로 끝낸다.
                drop(webview.take());
                finish(EXIT_CODE.load(Ordering::SeqCst));
            }
            _ => {}
        }
    });
    // `run` 은 `-> !` — Exit 후 메인 스레드가 끝난다.
    // (실제 종료 코드는 워커 스레드가 `finish` 로 정한다.)
}

/// 시나리오들 — 워커 스레드에서 실행. 돌려주는 값은 실패한 검사 수.
fn run_tests(ctx: &Ctx, proxy: &EventLoopProxy<Cmd>) -> u32 {
    let mut failed = 0u32;
    set_scenario("0 준비");
    if !wait_for_ipc(&ctx.ipc, "ready", 20_000) {
        check(&mut failed, "webview says ready", false, None);
        // 화면이 없으면 뒤 시나리오는 모두 각자의 대기 한도를 채우며 실패한다 — 바로 끝낸다.
        println!("       (화면이 준비되지 않아 나머지 시나리오를 건너뜁니다)");
        return failed;
    }
    check(&mut failed, "webview says ready", true, None);

    set_scenario("1 보내기 버튼");
    let (f, first) = test_send_button(ctx, proxy);
    failed += f;
    match first {
        Some(mut child) => {
            set_scenario("2 승인 버튼");
            failed += test_permission_button(ctx, proxy, &mut child);
            failed += finish_run("send run exited cleanly", &mut child, Some(0));
        }
        None => println!("       (엔진이 시작되지 않아 승인 시나리오를 건너뜁니다)"),
    }
    set_scenario("3 중지 버튼");
    failed += test_stop_button(ctx, proxy);
    set_scenario("4 거부 버튼");
    failed += test_deny_button(ctx, proxy);
    if let Some(qc) = &ctx.question_config {
        set_scenario("5 질문 버튼");
        failed += test_question_button(ctx, proxy, qc);
    } else {
        println!("       (질문 시나리오 건너뜀 — question-config.json 을 주지 않았다)");
    }
    // 헤더 select 는 엔진이 필요 없다 — 마지막에 돌린다(앞 시나리오의 타이밍을 건드리지 않게).
    set_scenario("6 헤더 select");
    failed += test_header_selects(ctx, proxy);
    set_scenario("7 렌더 디테일");
    failed += test_render_details(ctx, proxy);
    cleanup_run_files(&ctx.workspace);
    failed
}

/// 실행별 조종·세션 파일을 지운다(시험 작업 폴더에 남기지 않는다).
fn cleanup_run_files(workspace: &str) {
    let Ok(entries) = std::fs::read_dir(workspace) else { return };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let is_run_file = (name.starts_with("control-") && (name.ends_with(".json") || name.ends_with(".inbox")))
            || (name.starts_with("session-") && name.ends_with(".json"));
        if !is_run_file {
            continue;
        }
        let p = e.path();
        if p.is_dir() {
            let _ = std::fs::remove_dir_all(&p);
        } else {
            let _ = std::fs::remove_file(&p);
        }
    }
}

// ---------------------------------------------------------------- 지휘 도우미

fn check(failed: &mut u32, name: &str, ok: bool, detail: Option<String>) {
    CHECKS.fetch_add(1, Ordering::SeqCst);
    if ok {
        println!("  ok   {name}");
    } else {
        *failed += 1;
        println!(
            "  FAIL {name}{}",
            detail.map(|d| format!("  [{d}]")).unwrap_or_default()
        );
    }
}

/// JSON 으로 직렬화돼 돌아온 `eval` 결과를 푼다 — 문자열이면 따옴표·이스케이프(`\n` · `\"` · `\uXXXX`)를 풀고,
/// 그 밖의 값(`null` · 숫자 · 불리언)은 원문 그대로 돌려준다.
fn decode_eval(raw: &str) -> String {
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::String(s)) => s,
        _ => raw.to_string(),
    }
}

/// JS 소스에 넣을 문자열 리터럴 — JSON 문자열은 그대로 유효한 JS 리터럴이다(따옴표·역슬래시·제어 문자 모두 이스케이프).
fn js_literal(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string())
}

/// 메인 스레드에 eval 커맨드 보내고 결과 대기. 시간 초과·이벤트 루프 종료는 사유를 찍고 빈 문자열을 돌려준다.
fn eval(_ctx: &Ctx, proxy: &EventLoopProxy<Cmd>, js: &str) -> String {
    let (tx, rx) = mpsc::channel();
    if proxy.send_event(Cmd::Eval(js.to_string(), tx)).is_err() {
        println!("       (eval 실패: 이벤트 루프가 끝났다)");
        return String::new();
    }
    match rx.recv_timeout(Duration::from_secs(15)) {
        Ok(raw) => decode_eval(&raw),
        Err(mpsc::RecvTimeoutError::Timeout) => {
            let head: String = js.chars().take(60).collect();
            println!("       (eval 시간 초과 15초: {head}…)");
            String::new()
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            println!("       (eval 응답 채널이 끊겼다)");
            String::new()
        }
    }
}

/// IPC 큐에서 특정 type 의 메시지를 기다린다.
fn wait_for_ipc(ipc: &IpcQueue, type_name: &str, timeout_ms: u64) -> bool {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    while Instant::now() < deadline {
        {
            let q = lock(ipc);
            for m in q.iter() {
                if m["type"] == type_name {
                    return true;
                }
            }
        }
        thread::sleep(Duration::from_millis(50));
    }
    false
}

/// IPC 큐에서 특정 type 의 메시지를 꺼낸다.
fn take_ipc(ipc: &IpcQueue, type_name: &str) -> Option<Value> {
    let mut q = lock(ipc);
    let idx = q.iter().position(|m| m["type"] == type_name)?;
    Some(q.remove(idx))
}

/// IPC 큐 비우기.
fn clear_ipc(ipc: &IpcQueue) {
    lock(ipc).clear();
}

/// IPC 에서 특정 type 의 메시지를 기다린다 — 값 반환.
fn wait_for_ipc_type(
    ipc: &IpcQueue,
    type_name: &str,
    timeout_ms: u64,
) -> Option<Value> {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    while Instant::now() < deadline {
        if let Some(v) = take_ipc(ipc, type_name) {
            return Some(v);
        }
        thread::sleep(Duration::from_millis(50));
    }
    None
}

/// DOM 을 읽고, 비어 있지 않은 값이 올 때까지 기다린다.
fn wait_for_dom(
    ctx: &Ctx,
    proxy: &EventLoopProxy<Cmd>,
    script: &str,
    timeout_ms: u64,
) -> String {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    while Instant::now() < deadline {
        let v = eval(ctx, proxy, script);
        if !v.trim().is_empty() && v != "null" {
            return v;
        }
        thread::sleep(Duration::from_millis(100));
    }
    String::new()
}

/// `wait_for_dom` + 엔진 감시 — 엔진이 이미 끝났는데 화면이 안 바뀌면 한도를 다 채우지 않고 3초 뒤 포기한다
/// (그 사이 엔진 마지막 출력이 화면에 닿을 시간은 준다). 호출자는 빈 값이면 `child.diag()` 를 사유로 쓴다.
fn wait_for_dom_alive(
    ctx: &Ctx,
    proxy: &EventLoopProxy<Cmd>,
    script: &str,
    timeout_ms: u64,
    child: &mut ChildGuard,
) -> String {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let mut exited_at: Option<Instant> = None;
    while Instant::now() < deadline {
        let v = eval(ctx, proxy, script);
        if !v.trim().is_empty() && v != "null" {
            return v;
        }
        // 엔진이 끝났고 마지막 출력까지 화면에 닿았으면 더 기다려도 달라질 것이 없다 — 한 번 더 보고 포기한다.
        if child.exit_code().is_some() {
            if exited_at.is_some() {
                break;
            }
            // 호출자가 준 한도(`timeout_ms`)를 넘겨 기다리지 않는다.
            let left = deadline.saturating_duration_since(Instant::now()).min(Duration::from_secs(3));
            if child.wait_drained(left) {
                exited_at = Some(Instant::now());
                continue;
            }
            exited_at = Some(Instant::now());
        }
        if exited_at.is_some_and(|t| t.elapsed() > Duration::from_secs(3)) {
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    String::new()
}

/// 엔진 프로세스 시작 — stdout 을 웹뷰로 전파하고 stderr 의 끝부분을 모아 둔다.
/// 실행마다 고유한 조종·세션 파일을 쓴다(`Ctx::control_file`).
fn start_engine(
    ctx: &Ctx,
    proxy: &EventLoopProxy<Cmd>,
    prompt: &str,
    config_file: &str,
) -> Result<ChildGuard, String> {
    ctx.run_seq.fetch_add(1, Ordering::SeqCst);
    let session_file = ctx.session_file();
    let control_file = ctx.control_file();
    connect_engine::control::clear_stale(&control_file);
    // 이전 실행의 히스토리가 있으면 스텁이 has_tool_result 로 도구를 안 호출한다.
    let _ = std::fs::remove_file(&session_file);

    let mut child = Command::new(&ctx.engine_bin)
        .arg("run")
        .arg(prompt)
        .arg("--session")
        .arg(&session_file)
        .arg("--queue-control-file")
        .arg(&control_file)
        .arg("--cwd")
        .arg(&ctx.workspace)
        .arg("--config")
        .arg(config_file)
        .arg("--output-format")
        .arg("webview")
        .arg("--host-language")
        .arg("ko-KR")
        // 원본 harness(vs2022 CliProcess.cs) 가 넘기는 플래그 — 카드 대기는 이걸로 켜진다
        // (Plan 137 D-3 옵트인). 없으면 카드를 안 내고 기본값으로 진행한다.
        .arg("--interactive-control")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot start {}: {e}", ctx.engine_bin.display()))?;
    lock(&LIVE_CHILDREN).push(child.id());

    let stderr_tail: Arc<Mutex<VecDeque<String>>> = Arc::new(Mutex::new(VecDeque::new()));
    if let Some(mut stderr) = child.stderr.take() {
        let tail = stderr_tail.clone();
        thread::spawn(move || {
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                match stderr.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        buf.extend_from_slice(&chunk[..n]);
                        while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                            let line = String::from_utf8_lossy(&buf[..pos]).trim_end().to_string();
                            buf.drain(..=pos);
                            push_tail(&mut lock(&tail), line);
                        }
                    }
                }
            }
            if !buf.is_empty() {
                push_tail(&mut lock(&tail), String::from_utf8_lossy(&buf).trim_end().to_string());
            }
        });
    }

    let drained: Drained = Arc::new((Mutex::new(false), Condvar::new()));
    let stdout = child.stdout.take();
    if stdout.is_none() {
        // 읽을 파이프가 없으면 신호를 올릴 스레드도 없다 — 이미 다 읽은 것으로 둔다.
        *lock(&drained.0) = true;
    }
    if let Some(stdout) = stdout {
        let proxy = proxy.clone();
        let tail = stderr_tail.clone();
        let drained = drained.clone();
        thread::spawn(move || {
            // 끝(EOF·오류)에 이르면 — 마지막 줄이 화면에 반영된 뒤 — 신호를 올린다.
            let _signal = DrainSignal(drained);
            let mut reader = std::io::BufReader::new(stdout);
            let mut buf: Vec<u8> = Vec::new();
            loop {
                buf.clear();
                match reader.read_until(b'\n', &mut buf) {
                    Ok(0) => break,
                    Ok(_) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
                // 잘못된 UTF-8 한 줄이 전달을 멈추지 않게 깨진 글자만 바꾸고 계속 읽는다(안 읽으면 엔진이 파이프에서 멈춘다).
                let line = String::from_utf8_lossy(&buf);
                let line = line.trim_end_matches(['\n', '\r']);
                if line.is_empty() {
                    continue;
                }
                // 엔진은 시작 실패 사유를 stderr 가 아니라 `error` 이벤트(stdout)로 낸다 — 진단에 쓰도록 꼬리에도 남긴다.
                if line.contains("\"error\"") && serde_json::from_str::<Value>(line).map(|v| v["type"] == "error").unwrap_or(false) {
                    push_tail(&mut lock(&tail), format!("stdout: {line}"));
                }
                let js = format!("window.__onMessage && window.__onMessage({})", js_literal(line));
                let (tx, rx) = mpsc::channel();
                if proxy.send_event(Cmd::Eval(js, tx)).is_err() {
                    // 이벤트 루프가 끝났다 — 계속 비우기만 한다.
                    continue;
                }
                let _ = rx.recv_timeout(Duration::from_secs(5));
            }
        });
    }
    Ok(ChildGuard { child: Some(child), stderr_tail, drained })
}

/// stderr 꼬리 — 최근 20줄, 줄마다 300자까지.
fn push_tail(tail: &mut VecDeque<String>, line: String) {
    if line.trim().is_empty() {
        return;
    }
    tail.push_back(line.chars().take(300).collect());
    while tail.len() > 20 {
        tail.pop_front();
    }
}

/// 자식 엔진 프로세스 안전 래퍼 — Drop 시 남은 하위 프로세스 트리까지 정리(BUG-012).
struct ChildGuard {
    child: Option<std::process::Child>,
    stderr_tail: Arc<Mutex<VecDeque<String>>>,
    drained: Drained,
}

/// 엔진 stdout 을 끝까지 읽어 웹뷰에 반영했는가 — 고정 `sleep` 대신 이 신호를 기다린다.
type Drained = Arc<(Mutex<bool>, Condvar)>;

/// 리더 스레드가 어떤 경로로 끝나든(EOF·오류·패닉) 신호를 올린다.
struct DrainSignal(Drained);
impl Drop for DrainSignal {
    fn drop(&mut self) {
        *lock(&self.0 .0) = true;
        self.0 .1.notify_all();
    }
}

impl ChildGuard {
    fn as_mut(&mut self) -> Option<&mut std::process::Child> {
        self.child.as_mut()
    }

    /// 이미 끝났으면 종료 코드(신호로 끝났으면 -1), 아직 돌면 `None`.
    fn exit_code(&mut self) -> Option<i32> {
        match self.child.as_mut()?.try_wait() {
            Ok(Some(status)) => Some(status.code().unwrap_or(-1)),
            _ => None,
        }
    }

    /// 엔진 stdout 의 마지막 줄까지 웹뷰에 반영될 때까지 기다린다. 한도 안에 못 끝나면 `false`
    /// (엔진이 띄운 하위 프로세스가 파이프를 잡고 있을 때) — 호출자는 그래도 진행한다.
    fn wait_drained(&self, timeout: Duration) -> bool {
        let (flag, cv) = &*self.drained;
        let guard = lock(flag);
        let (guard, _) = cv.wait_timeout_while(guard, timeout, |done| !*done).unwrap_or_else(|e| e.into_inner());
        *guard
    }

    /// 실패 사유로 붙일 엔진 상태 — 종료 코드(또는 실행 중)와 stderr 끝부분.
    fn diag(&mut self) -> String {
        let state = match self.exit_code() {
            Some(code) => format!("engine exited with code {code}"),
            None => "engine still running".to_string(),
        };
        let tail: Vec<String> = lock(&self.stderr_tail).iter().rev().take(5).rev().cloned().collect();
        if tail.is_empty() {
            format!("{state}; no stderr output")
        } else {
            format!("{state}; stderr: {}", tail.join(" | "))
        }
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut c) = self.child.take() {
            lock(&LIVE_CHILDREN).retain(|p| *p != c.id());
            if matches!(c.try_wait(), Ok(None)) {
                connect_engine::tools::kill_process_tree(c.id());
                let _ = c.kill();
                let _ = c.wait();
            }
        }
    }
}

/// 자식 프로세스 대기 — timeout.
fn wait_child(child: &mut std::process::Child, timeout_ms: u64) -> Option<i32> {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.code(),
            Ok(None) => {
                if Instant::now() > deadline {
                    connect_engine::tools::kill_process_tree(child.id());
                    let _ = child.kill();
                    return None;
                }
                thread::sleep(Duration::from_millis(50));
            }
            Err(_) => return None,
        }
    }
}

/// 엔진이 스스로 끝나길 기다려 종료 코드를 검사한다. 끝나지 않으면(시간 초과로 강제 종료) 실패 —
/// 다음 시나리오가 같은 작업 폴더에서 죽지 않은 엔진과 겹치지 않게 하는 역할도 한다. 실패한 검사 수를 돌려준다.
fn finish_run(name: &str, child: &mut ChildGuard, expect: Option<i32>) -> u32 {
    let mut failed = 0u32;
    let code = child.as_mut().and_then(|c| wait_child(c, RUN_EXIT_WAIT_MS));
    let ok = code.is_some() && (expect.is_none() || code == expect);
    let detail = format!("exit code {:?}, expected {:?}; {}", code, expect, child.diag());
    check(&mut failed, name, ok, Some(detail));
    failed
}

/// 승인 결정 이름 → (허용 여부, 항상 기억, 이번 실행 동안 기억). 모르는 값은 이번만 허용으로 본다.
fn decision_flags(decision: &str) -> (bool, bool, bool) {
    match decision {
        "deny" => (false, false, false),
        "allowAlways" => (true, true, false),
        "allowForRun" => (true, false, true),
        _ => (true, false, false),
    }
}

// ---------------------------------------------------------------- 5. 헤더 select (G-04·G-05)

/// 헤더 select가 호스트로 메시지를 보내는지, 모델 목록이 옵션으로 잘 들어오는지 본다.
fn test_header_selects(ctx: &Ctx, proxy: &EventLoopProxy<Cmd>) -> u32 {
    let mut failed = 0u32;
    clear_ipc(&ctx.ipc);

    // 엔진이 실제로 내보내는 modelsList 모양(객체 목록)을 웹뷰에 흘려보낸다.
    let labels = eval(
        ctx,
        proxy,
        "(function(){window.__onMessage(JSON.stringify({type:'modelsList',\
         value:['model-a','model-b'],selected:'model-a'}));\
         var s=document.getElementById('modelSelect');\
         return Array.prototype.map.call(s.options,function(o){return o.textContent;}).join(',');})()",
    );
    check(
        &mut failed,
        "modelsList fills modelSelect with plain labels",
        labels == "model-a,model-b",
        Some(labels.clone()),
    );

    // G-05: 모델 선택 → modelSelected{model}
    let _ = eval(
        ctx,
        proxy,
        "(function(){var s=document.getElementById('modelSelect');s.value='model-b';\
         s.dispatchEvent(new Event('change',{bubbles:true}));return 'done';})()",
    );
    let model = wait_for_ipc_type(&ctx.ipc, "modelSelected", 5_000);
    check(&mut failed, "model change posts modelSelected", model.is_some(), None);
    if let Some(m) = &model {
        check(
            &mut failed,
            "modelSelected carries the model field",
            m["model"] == "model-b",
            Some(m["model"].as_str().unwrap_or("(none)").to_string()),
        );
    }

    // G-04: 모드 선택 → modeSelected{mode}. modeSelect 는 init 으로 채워진다.
    let _ = eval(
        ctx,
        proxy,
        "(function(){window.__onMessage(JSON.stringify({type:'init',mode:'edit',\
         modes:['plan','edit','auto'],engines:['openai-compat'],permissionModes:['ask'],\
         settings:{mode:'edit'}}));return 'done';})()",
    );
    let _ = eval(
        ctx,
        proxy,
        "(function(){var s=document.getElementById('modeSelect');s.value='plan';\
         s.dispatchEvent(new Event('change',{bubbles:true}));return 'done';})()",
    );
    let mode = wait_for_ipc_type(&ctx.ipc, "modeSelected", 5_000);
    check(&mut failed, "mode change posts modeSelected", mode.is_some(), None);
    if let Some(m) = &mode {
        check(
            &mut failed,
            "modeSelected carries the mode field",
            m["mode"] == "plan",
            Some(m["mode"].as_str().unwrap_or("(none)").to_string()),
        );
    }
    failed
}

// ---------------------------------------------------------------- 6. 렌더 세부 (W-05·W-06·W-07)

/// 사고 조각 누적 · 컨텍스트 게이지 · 승인 버튼 글자 — 엔진 없이 메시지로 직접 본다.
fn test_render_details(ctx: &Ctx, proxy: &EventLoopProxy<Cmd>) -> u32 {
    let mut failed = 0u32;

    // 아래 검사는 **원본 화면**(webview/main.js)의 DOM 을 본다.

    // W-05: reasoningChunk 3조각 → 사고 블록 하나에 누적 (원본은 접힌 <details> 에 글자 수를 적는다).
    let blocks = eval(
        ctx,
        proxy,
        "(function(){\
         window.__onMessage(JSON.stringify({type:'streamStart'}));\
         ['a','b','c'].forEach(function(t){window.__onMessage(\
           JSON.stringify({type:'reasoningChunk',value:t}));});\
         var b=document.querySelectorAll('.reasoning-block');\
         if(b.length!==1) return '블록 '+b.length+'개';\
         var s=b[0].querySelector('summary');\
         return s ? s.textContent : '(summary 없음)';})()",
    );
    check(
        &mut failed,
        "reasoning chunks accumulate into ONE block",
        blocks.contains("(3)"),
        Some(blocks.clone()),
    );

    // G-03: 마크다운 · 코드 블록 — 스트리밍이 끝나면 <pre><code> 로 렌더한다.
    let md = eval(
        ctx,
        proxy,
        "(function(){\
         window.__onMessage(JSON.stringify({type:'streamChunk',value:'**굵게** \\n```rust\\nfn main(){}\\n```'}));\
         window.__onMessage(JSON.stringify({type:'streamEnd'}));\
         var all=document.querySelectorAll('#chat .assistant-inline-output pre code');\
         var m=all[all.length-1];\
         var body=document.querySelector('.reasoning-block .reasoning-body');\
         return (m ? m.textContent : '(코드 블록 없음)')+'|'+(body?body.textContent:'');})()",
    );
    check(
        &mut failed,
        "markdown renders fenced code block",
        md.contains("fn main(){}") && md.ends_with("|abc"),
        Some(md.clone()),
    );

    // W-06: 게이지는 입력 토큰 / 창 크기 (원본 규칙 — 입력이 곧 창 사용량이다).
    // 앞선 시나리오의 실엔진이 `contextWindow` 로 `contextMaxFromRun` 을 켰으므로(main.js:4243),
    // 프로필 변경 `init` 으로 리셋해 `usage.maxTokens` 경로를 순수 검증한다.
    let gauge = eval(
        ctx,
        proxy,
        "(function(){window.__onMessage(JSON.stringify({type:'init',activeProfile:{id:'__harness-usage-reset__',model:'stub'}}));\
         window.__onMessage(JSON.stringify({type:'usage',\
         inputTokens:100,outputTokens:100,maxTokens:800}));\
         return document.getElementById('contextGaugeLabel').textContent;})()",
    );
    check(
        &mut failed,
        "gauge shows input tokens against the window",
        gauge == "13%",
        Some(gauge.clone()),
    );

    // G-07: 게이지가 원형(호)으로 채워진다 — 백분율 텍스트만 쓰지 않는다.
    // 둘레 50.265 에서 25% 를 채우면 남는 길이는 37.7.
    let arc = eval(
        ctx,
        proxy,
        "(function(){window.__onMessage(JSON.stringify({type:'usage',inputTokens:2000,outputTokens:0,maxTokens:8000}));\
         var a=document.getElementById('contextGaugeArc');\
         return a ? String(parseFloat(a.style.strokeDashoffset)) : '(링 없음)';})()",
    );
    check(
        &mut failed,
        "gauge draws a ring arc for the window usage",
        arc.starts_with("37.6") || arc.starts_with("37.7"),
        Some(arc.clone()),
    );

    // W-07: 승인 버튼 글자가 엔진 라벨(한국어)을 쓴다.
    let labels = eval(
        ctx,
        proxy,
        "(function(){window.__onMessage(JSON.stringify({type:'permissionRequest',\
         request:{requestId:'r-w07',reason:'bash',detail:'{}',\
         allowForRunLabel:'이번 실행만 허용',critical:false,\
         toolUse:{id:'t1',name:'bash',input:{}}}}));\
         var all=document.querySelectorAll('.permission-output');\
         var c=all[all.length-1];\
         if(!c) return '(카드 없음)';\
         return Array.prototype.map.call(c.querySelectorAll('.permission-actions button'),\
           function(b){return b.className.replace('permission-button ','')+'='+b.textContent;}).join('|');})()",
    );
    check(
        &mut failed,
        "permission buttons use the engine's Korean label",
        labels.contains("allow-run=이번 실행만 허용") && labels.contains("deny="),
        Some(labels.clone()),
    );

    // G-11: 도구 카드 — 명령 · 종료 코드 · stdout · stderr 를 갈라서 보인다.
    // 메시지 형태는 엔진이 실제로 내는 것(make_tool_end)과 같다.
    let shell = eval(
        ctx,
        proxy,
        "(function(){window.__onMessage(JSON.stringify({type:'toolStart',toolUse:{id:'g11',name:'bash',input:{command:'ls'}}}));\
         window.__onMessage(JSON.stringify({type:'toolEnd',toolUseId:'g11',toolUse:{id:'g11'},ok:false,\
           result:{ok:false,content:'',data:{command:'ls',stdout:'out.txt',stderr:'boom',exitCode:1,timedOut:false}}}));\
         var all=document.querySelectorAll('.tool-output');\
         var c=all[all.length-1];\
         return c ? c.textContent : '(카드 없음)';})()",
    );
    check(
        &mut failed,
        "tool card shows command / exit code / stdout / stderr",
        shell.contains("ls") && shell.contains("boom") && shell.contains("out.txt") && (shell.contains("Exit: 1") || shell.contains("종료 코드: 1")),
        Some(shell.clone()),
    );

    // G-10: 질문 카드 — 선택지 외에 자유 입력과 제한 시간 안내를 낸다.
    let qbox = eval(
        ctx,
        proxy,
        "(function(){window.__onMessage(JSON.stringify({type:'userQuestion',event:{requestId:'g10',\
         question:'무엇을',options:['a','b'],defaultAnswer:'a',timeoutMs:300000,status:'paused'}}));\
         var all=document.querySelectorAll('.question-output');\
         var c=all[all.length-1];\
         if(!c) return '(카드 없음)';\
         var i=c.querySelector('.question-input');\
         var t=c.querySelector('.question-countdown');\
         var s=c.querySelectorAll('.question-send').length;\
         var o=c.querySelectorAll('.question-actions .question-button').length;\
         return (i?'input':'-input')+'|'+(t?t.textContent:'-timer')+'|send='+s+'|buttons='+o;})()",
    );
    check(
        &mut failed,
        "question card offers a free-text answer and a countdown",
        qbox.starts_with("input|") && qbox.contains("300") && qbox.contains("send=1") && qbox.contains("buttons=3"),
        Some(qbox.clone()),
    );

    // G-15: 카드 수 상한 — 긴 실행에서 DOM 이 무한히 늘지 않는다.
    let cap = eval(
        ctx,
        proxy,
        "(function(){for(var i=0;i<460;i++){window.__onMessage(JSON.stringify({type:'userMessage',event:{message:'m'+i}}));}\
         return String(document.getElementById('chat').children.length);})()",
    );
    check(
        &mut failed,
        "card cap bounds the chat DOM",
        cap.parse::<u32>().map(|n| n <= 400).unwrap_or(false),
        Some(cap.clone()),
    );

    let _ = eval(
        ctx,
        proxy,
        "(function(){document.getElementById('chat').innerHTML='';\
         window.__onMessage(JSON.stringify({type:'permissionResolved',\
         requestId:'r-w07',decision:'allowOnce'}));\
         window.__onMessage(JSON.stringify({type:'streamEnd'}));return 'done';})()",
    );
    failed
}

// ---------------------------------------------------------------- 1. 보내기 버튼

/// 입력 → 보내기 클릭 → `prompt` IPC → 엔진 시작. 실패한 검사 수와 (시작됐다면) 엔진을 돌려준다.
fn test_send_button(ctx: &Ctx, proxy: &EventLoopProxy<Cmd>) -> (u32, Option<ChildGuard>) {
    let mut failed = 0u32;
    clear_ipc(&ctx.ipc);

    let _ = eval(
        ctx,
        proxy,
        "(function(){var i=document.getElementById('input');\
         i.value='임시 폴더를 정리해 주세요';\
         i.dispatchEvent(new Event('input',{bubbles:true}));\
         document.getElementById('sendButton').click();return 'done';})()",
    );

    let prompt = wait_for_ipc_type(&ctx.ipc, "prompt", 10_000);
    check(&mut failed, "send button posts prompt", prompt.is_some(), None);
    let Some(prompt) = prompt else {
        return (failed, None);
    };
    check(
        &mut failed,
        "prompt carries the typed text",
        prompt["value"] == "임시 폴더를 정리해 주세요",
        Some(prompt["value"].as_str().unwrap_or("").to_string()),
    );

    let prompt_text = prompt["value"].as_str().unwrap_or("").to_string();
    match start_engine(ctx, proxy, &prompt_text, &ctx.config_file) {
        Ok(child) => {
            check(&mut failed, "run started", true, None);
            (failed, Some(child))
        }
        Err(why) => {
            check(&mut failed, "run started", false, Some(why));
            (failed, None)
        }
    }
}

// ---------------------------------------------------------------- 2. 승인 버튼

fn test_permission_button(ctx: &Ctx, proxy: &EventLoopProxy<Cmd>, child: &mut ChildGuard) -> u32 {
    let mut failed = 0u32;
    let reason = wait_for_dom_alive(
        ctx,
        proxy,
        "(function(){var c=document.querySelector('.permission-output .permission-reason');\
         return c ? c.textContent : '';})()",
        60_000,
        child,
    );
    check(&mut failed,
        "permission card rendered",
        !reason.trim().is_empty(),
        Some(if reason.trim().is_empty() { child.diag() } else { reason.clone() }),
    );
    if reason.trim().is_empty() {
        return failed;
    }

    let buttons = eval(
        ctx,
        proxy,
        "(function(){return Array.prototype.map.call(\
         document.querySelectorAll('.permission-output .permission-actions button'),\
         function(b){return b.className;}).join(',');})()",
    );
    check(&mut failed,
        "allow-once present",
        buttons.contains("allow-once"),
        Some(buttons.clone()),
    );
    check(&mut failed, "deny present", buttons.contains("deny"), None);
    // G-09: 이 카드는 critical 이 아니다(stub 의 `echo hello`) → Allow Always 가 떠야 한다.
    check(&mut failed, "allow-always present for non-critical", buttons.contains("allow-always"), Some(buttons.clone()));
    // 원본 규칙: critical · cannotRemember 카드는 Allow Always 를 내지 않는다.
    // 카드를 못 찾으면 통과로 치던 약한 검사였다 — 보낸 뒤 DOM 에 카드가 나타날 때까지 기다리고, 승인 버튼이 있는 카드를 실제로 확인한다.
    let _ = eval(
        ctx,
        proxy,
        "(function(){window.__onMessage(JSON.stringify({type:'permissionRequest',request:{requestId:'r-crit',reason:'crit-probe',detail:'{}',critical:true,toolUse:{id:'t9',name:'bash',input:{}}}}));return 'sent';})()",
    );
    let crit = wait_for_dom(
        ctx,
        proxy,
        "(function(){var c=Array.prototype.filter.call(document.querySelectorAll('.permission-output'),function(x){var r=x.querySelector('.permission-reason');return r&&r.textContent==='crit-probe';})[0];if(!c) return '';return Array.prototype.map.call(c.querySelectorAll('.permission-actions button'),function(b){return b.className;}).join(',');})()",
        10_000,
    );
    check(&mut failed, "critical card rendered with its buttons", crit.contains("allow-once") && crit.contains("deny"), Some(crit.clone()));
    check(&mut failed, "allow-always hidden for critical", !crit.contains("allow-always"), Some(crit.clone()));
    let _ = eval(
        ctx,
        proxy,
        "(function(){var c=Array.prototype.filter.call(document.querySelectorAll('.permission-output'),function(x){var r=x.querySelector('.permission-reason');return r&&r.textContent==='crit-probe';})[0];if(c)c.remove();return 'done';})()",
    );

    // plan/09 N-6: 응답 대기 상한(`timeoutMs`)이 오면 카드가 남은 시간을 세고, 결정이 나면 표시를 지운다.
    // 메시지는 화면이 비동기로 처리하므로 보낸 뒤 DOM 이 바뀔 때까지 기다린다. 카드는 사유 글(`count-probe`)로 찾는다.
    let _ = eval(
        ctx,
        proxy,
        "(function(){window.__onMessage(JSON.stringify({type:'permissionRequest',request:{requestId:'r-count',reason:'count-probe',detail:'{}',critical:false,timeoutMs:120000,toolUse:{id:'t10',name:'bash',input:{}}}}));return 'sent';})()",
    );
    let counting = wait_for_dom(
        ctx,
        proxy,
        "(function(){var c=Array.prototype.filter.call(document.querySelectorAll('.permission-output'),function(x){var r=x.querySelector('.permission-reason');return r&&r.textContent==='count-probe';})[0];var el=c&&c.querySelector('.permission-countdown');return el ? el.textContent : '';})()",
        10_000,
    );
    check(&mut failed, "permission card counts down the wait limit", counting.chars().any(|c| c.is_ascii_digit()), Some(counting.clone()));
    let _ = eval(
        ctx,
        proxy,
        "(function(){window.__onMessage(JSON.stringify({type:'permissionResolved',requestId:'r-count',decision:'allowOnce'}));return 'sent';})()",
    );
    let after_resolved = wait_for_dom(
        ctx,
        proxy,
        "(function(){var c=Array.prototype.filter.call(document.querySelectorAll('.permission-output'),function(x){var r=x.querySelector('.permission-reason');return r&&r.textContent==='count-probe';})[0];if(!c||!c.classList.contains('completed')) return '';return c.querySelector('.permission-countdown') ? 'still-there' : 'gone';})()",
        10_000,
    );
    check(&mut failed, "countdown is removed once the request is decided", after_resolved == "gone", Some(after_resolved.clone()));
    let _ = eval(
        ctx,
        proxy,
        "(function(){var c=Array.prototype.filter.call(document.querySelectorAll('.permission-output'),function(x){var r=x.querySelector('.permission-reason');return r&&r.textContent==='count-probe';})[0];if(c)c.remove();return 'done';})()",
    );

    clear_ipc(&ctx.ipc);
    let clicked = eval(
        ctx,
        proxy,
        "(function(){var t=document.querySelector('.permission-output .permission-note');\
         if(t){t.value='작업 폴더 안에서만';t.dispatchEvent(new Event('input',{bubbles:true}));}\
         var b=document.querySelector('.permission-output .permission-button.allow-once');\
         if(b){b.click();return 'clicked';} return 'not-found';})()",
    );
    check(&mut failed, "allow-once clicked", clicked == "clicked", Some(clicked.clone()));

    let decision = wait_for_ipc_type(&ctx.ipc, "permissionDecision", 10_000);
    check(&mut failed, "click posts permissionDecision", decision.is_some(), None);
    if let Some(d) = &decision {
        check(&mut failed,
            "decision is allowOnce",
            d["decision"] == "allowOnce",
            Some(d["decision"].as_str().unwrap_or("").to_string()),
        );
        check(&mut failed,
            "requestId is carried",
            !d["requestId"].as_str().unwrap_or("").is_empty(),
            None,
        );
        check(&mut failed,
            "note travels with the click",
            d["note"] == "작업 폴더 안에서만",
            Some(d["note"].as_str().unwrap_or("(null)").to_string()),
        );
    }
    let Some(decision) = decision else {
        return failed;
    };

    answer_permission(ctx, &decision, &mut failed);

    // 승인한 도구가 실제로 실행돼 그 결과가 화면에 닿았는가 — 엔진이 응답을 무시해도 화면은 유휴가 되므로 따로 본다.
    let ran = wait_for_dom_alive(ctx, proxy, TOOL_RAN_SCRIPT, 15_000, child);
    check(&mut failed, "approved tool ran and its result reached the screen", ran == "ran", Some(child.diag()));

    let idle = wait_for_dom(
        ctx,
        proxy,
        "(function(){var s=document.getElementById('steerSelect');\
         return (s && (s.hidden || s.classList.contains('hidden'))) ? 'idle' : '';})()",
        10_000,
    );
    check(&mut failed, "webview left the running state", idle == "idle", Some(idle));
    failed
}

/// 도구 카드 중 종료 코드 0 을 보인 것이 있으면 `ran`, 종료 코드를 보인 카드가 하나도 없으면 빈 문자열.
const TOOL_RAN_SCRIPT: &str = "(function(){var all=document.querySelectorAll('.tool-output');\
     for(var i=0;i<all.length;i++){if(/(Exit: 0|종료 코드: 0)/.test(all[i].textContent)) return 'ran';}\
     return '';})()";

/// 도구 카드에 종료 코드가 하나라도 있으면 `ran`(도구가 실행된 흔적).
const ANY_TOOL_EXIT_SCRIPT: &str = "(function(){var all=document.querySelectorAll('.tool-output');\
     for(var i=0;i<all.length;i++){if(/(Exit: |종료 코드: )/.test(all[i].textContent)) return 'ran';}\
     return 'none';})()";

// ---------------------------------------------------------------- 3. 중지 버튼

fn test_stop_button(ctx: &Ctx, proxy: &EventLoopProxy<Cmd>) -> u32 {
    let mut failed = 0u32;
    clear_ipc(&ctx.ipc);

    let _ = eval(
        ctx,
        proxy,
        "(function(){var i=document.getElementById('input');\
         i.value='임시 폴더를 정리해 주세요';\
         i.dispatchEvent(new Event('input',{bubbles:true}));\
         document.getElementById('sendButton').click();return 'done';})()",
    );
    let prompt = wait_for_ipc_type(&ctx.ipc, "prompt", 10_000);
    check(&mut failed, "second run requested", prompt.is_some(), None);
    let Some(prompt) = prompt else {
        return failed;
    };
    let prompt_text = prompt["value"].as_str().unwrap_or("").to_string();
    let mut child = match start_engine(ctx, proxy, &prompt_text, &ctx.config_file) {
        Ok(c) => c,
        Err(why) => {
            check(&mut failed, "second run started", false, Some(why));
            return failed;
        }
    };

    let before: u32 = eval(
        ctx,
        proxy,
        "(function(){return String(document.querySelectorAll('.permission-output').length);})()",
    )
    .parse()
    .unwrap_or(0);
    let grew = wait_for_dom_alive(
        ctx,
        proxy,
        &format!(
            "(function(){{return document.querySelectorAll('.permission-output').length > {before} ? 'new' : '';}})()"
        ),
        60_000,
        &mut child,
    );
    check(&mut failed,
        "a NEW card appeared before stopping",
        grew == "new",
        Some(format!("카드 수가 {before} 에서 늘지 않았다; {}", child.diag())),
    );
    if grew != "new" {
        return failed;
    }

    clear_ipc(&ctx.ipc);
    let clicked = eval(
        ctx,
        proxy,
        "(function(){var b=document.getElementById('stopButton');\
         if(b){b.click();return 'clicked';} return 'not-found';})()",
    );
    check(&mut failed, "stop button clicked", clicked == "clicked", Some(clicked.clone()));

    let stop_msg = wait_for_ipc_type(&ctx.ipc, "stopGeneration", 5_000)
        .or_else(|| wait_for_ipc_type(&ctx.ipc, "cancelRun", 1_000));
    check(&mut failed, "stop posts a message", stop_msg.is_some(), None);
    if stop_msg.is_none() {
        return failed;
    }

    let started = Instant::now();
    if let Err(e) = connect_engine::control::write_abort(&ctx.control_file()) {
        check(&mut failed, "abort request written", false, Some(e.to_string()));
    }

    let code = child.as_mut().and_then(|c| wait_child(c, 30_000));
    let elapsed = started.elapsed().as_millis() as u64;
    check(&mut failed, "stop ended the run", code.is_some(), Some(format!("{elapsed}ms; {}", child.diag())));
    check(&mut failed,
        "stop was prompt, not a timeout",
        elapsed < 10_000,
        Some(format!("{elapsed}ms")),
    );
    println!("       중지 후 종료까지: {elapsed}ms");

    // 엔진 마지막 출력이 화면에 닿은 뒤(고정 대기 대신)에 본다.
    child.wait_drained(Duration::from_secs(2));
    let card_state = eval(
        ctx,
        proxy,
        "(function(){var all=document.querySelectorAll('.permission-output');\
         return all.length ? all[all.length-1].className : '(카드 없음)';})()",
    );
    check(&mut failed,
        "stopped run leaves no live permission card",
        !card_state.contains("paused"),
        Some(card_state),
    );
    failed
}

// ---------------------------------------------------------------- 4. 거부 버튼

/// 거부를 누르면 `permissionDecision{deny}` 가 가고, 엔진은 그 도구를 실행하지 않은 채 끝난다.
fn test_deny_button(ctx: &Ctx, proxy: &EventLoopProxy<Cmd>) -> u32 {
    let mut failed = 0u32;
    clear_ipc(&ctx.ipc);
    // 앞 시나리오의 카드(실행된 도구 카드 포함)가 판정에 섞이지 않게 비운다.
    let _ = eval(ctx, proxy, "(function(){document.getElementById('chat').innerHTML='';return 'done';})()");

    let _ = eval(
        ctx,
        proxy,
        "(function(){var i=document.getElementById('input');\
         i.value='임시 폴더를 정리해 주세요';\
         i.dispatchEvent(new Event('input',{bubbles:true}));\
         document.getElementById('sendButton').click();return 'done';})()",
    );
    let prompt = wait_for_ipc_type(&ctx.ipc, "prompt", 10_000);
    check(&mut failed, "deny run requested", prompt.is_some(), None);
    let Some(prompt) = prompt else {
        return failed;
    };
    let prompt_text = prompt["value"].as_str().unwrap_or("").to_string();
    let mut child = match start_engine(ctx, proxy, &prompt_text, &ctx.config_file) {
        Ok(c) => c,
        Err(why) => {
            check(&mut failed, "deny run started", false, Some(why));
            return failed;
        }
    };

    let reason = wait_for_dom_alive(
        ctx,
        proxy,
        "(function(){var c=document.querySelector('.permission-output .permission-reason');\
         return c ? c.textContent : '';})()",
        60_000,
        &mut child,
    );
    check(&mut failed, "permission card rendered for the deny run", !reason.trim().is_empty(), Some(child.diag()));
    if reason.trim().is_empty() {
        return failed;
    }

    clear_ipc(&ctx.ipc);
    let clicked = eval(
        ctx,
        proxy,
        "(function(){var b=document.querySelector('.permission-output .permission-button.deny');\
         if(b){b.click();return 'clicked';} return 'not-found';})()",
    );
    check(&mut failed, "deny clicked", clicked == "clicked", Some(clicked.clone()));

    let decision = wait_for_ipc_type(&ctx.ipc, "permissionDecision", 10_000);
    check(&mut failed, "deny posts permissionDecision", decision.is_some(), None);
    let Some(decision) = decision else {
        return failed;
    };
    check(&mut failed,
        "decision is deny",
        decision["decision"] == "deny",
        Some(decision["decision"].as_str().unwrap_or("").to_string()),
    );
    answer_permission(ctx, &decision, &mut failed);

    failed += finish_run("deny run exited cleanly", &mut child, Some(0));
    // 엔진 마지막 출력이 화면에 닿은 뒤 본다.
    child.wait_drained(Duration::from_secs(2));
    let ran = eval(ctx, proxy, ANY_TOOL_EXIT_SCRIPT);
    check(&mut failed, "denied tool did not run", ran == "none", Some(ran));
    failed
}

// ---------------------------------------------------------------- 5. 질문 버튼

fn test_question_button(
    ctx: &Ctx,
    proxy: &EventLoopProxy<Cmd>,
    question_config: &str,
) -> u32 {
    let mut failed = 0u32;
    clear_ipc(&ctx.ipc);
    // 앞 시나리오(거부 실행)의 답 "고르신 것은: …" 이 화면에 남아 있으면 그것을 이번 답으로 오인한다.
    let _ = eval(ctx, proxy, "(function(){document.getElementById('chat').innerHTML='';return 'done';})()");

    let _ = eval(
        ctx,
        proxy,
        "(function(){var i=document.getElementById('input');\
         i.value='폴더를 정리해 주세요';\
         i.dispatchEvent(new Event('input',{bubbles:true}));\
         document.getElementById('sendButton').click();return 'done';})()",
    );
    let prompt = wait_for_ipc_type(&ctx.ipc, "prompt", 10_000);
    check(&mut failed, "question run requested", prompt.is_some(), None);
    let Some(prompt) = prompt else {
        return failed;
    };
    let prompt_text = prompt["value"].as_str().unwrap_or("").to_string();
    let mut child = match start_engine(ctx, proxy, &prompt_text, question_config) {
        Ok(c) => c,
        Err(why) => {
            check(&mut failed, "question run started", false, Some(why));
            return failed;
        }
    };

    let text = wait_for_dom_alive(
        ctx,
        proxy,
        "(function(){var c=document.querySelector('.question-output');\
         return c ? c.textContent : '';})()",
        40_000,
        &mut child,
    );
    check(&mut failed,
        "question card rendered",
        text.contains("어느 폴더를 정리할까요"),
        Some(if text.is_empty() { child.diag() } else { text.clone() }),
    );
    if !text.contains("어느 폴더를 정리할까요") {
        return failed;
    }

    let labels = eval(
        ctx,
        proxy,
        "(function(){return Array.prototype.map.call(\
         document.querySelectorAll('.question-output .question-button'),\
         function(b){return b.textContent;}).join('|');})()",
    );
    check(&mut failed,
        "choices rendered as buttons",
        labels.contains("임시 폴더"),
        Some(labels.clone()),
    );

    clear_ipc(&ctx.ipc);
    let clicked = eval(
        ctx,
        proxy,
        "(function(){var all=Array.prototype.slice.call(\
         document.querySelectorAll('.question-output .question-button'));\
         var b=all.filter(function(x){return x.textContent==='임시 폴더';})[0];\
         if(b){b.click();return 'clicked';} return 'not-found';})()",
    );
    check(&mut failed, "choice clicked", clicked == "clicked", Some(clicked.clone()));

    let decision = wait_for_ipc_type(&ctx.ipc, "userQuestionDecision", 10_000);
    check(&mut failed,
        "click posts userQuestionDecision",
        decision.is_some(),
        None,
    );
    if let Some(d) = &decision {
        check(&mut failed,
            "answer is the chosen option",
            d["answer"] == "임시 폴더",
            Some(d["answer"].as_str().unwrap_or("").to_string()),
        );
        check(&mut failed,
            "requestId is carried",
            !d["requestId"].as_str().unwrap_or("").is_empty(),
            None,
        );
    }
    let Some(decision) = decision else {
        return failed;
    };

    let qid = decision["requestId"].as_str().unwrap_or("");
    let answer = decision["answer"].as_str().unwrap_or("");
    if let Err(e) = connect_engine::control::write_question_response(&ctx.control_file(), qid, answer) {
        check(&mut failed, "question response written", false, Some(e.to_string()));
    }

    let echoed = wait_for_dom_alive(
        ctx,
        proxy,
        "(function(){var m=document.querySelectorAll('#chat .assistant-inline-output');\
         for(var i=m.length-1;i>=0;i--){if(/고르신 것은/.test(m[i].textContent)) return m[i].textContent;}\
         return '';})()",
        30_000,
        &mut child,
    );
    check(&mut failed, "model answered", !echoed.trim().is_empty(), Some(child.diag()));
    check(&mut failed,
        "model received the choice",
        echoed.contains("임시 폴더"),
        Some(echoed.clone()),
    );
    check(&mut failed, "answer was not lost", !echoed.contains("받지 못함"), None);

    failed += finish_run("question run exited cleanly", &mut child, Some(0));
    failed
}

// ---------------------------------------------------------------- 조종 파일

/// 승인 카드 클릭(`permissionDecision`)에 대한 응답을 엔진 조종 inbox 에 쓴다.
/// 기록은 엔진의 원자 기록기(`control::write_permission_decision`)를 그대로 쓴다 — 하네스가 따로 갖던 사본은 없앴다.
fn answer_permission(ctx: &Ctx, decision: &Value, failed: &mut u32) {
    let request_id = decision["requestId"].as_str().unwrap_or("");
    let note = decision["note"].as_str().unwrap_or("");
    let (approved, remember, remember_for_run) = decision_flags(decision["decision"].as_str().unwrap_or(""));
    if let Err(e) = connect_engine::control::write_permission_decision(
        &ctx.control_file(),
        request_id,
        approved,
        note,
        remember,
        remember_for_run,
    ) {
        check(failed, "permission response written", false, Some(e.to_string()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wait_drained_returns_when_the_reader_signals_and_times_out_otherwise() {
        let drained: Drained = Arc::new((Mutex::new(false), Condvar::new()));
        let guard = ChildGuard { child: None, stderr_tail: Arc::new(Mutex::new(VecDeque::new())), drained: drained.clone() };
        assert!(!guard.wait_drained(Duration::from_millis(30)), "신호 전에는 한도까지 기다리고 false");
        let signal = DrainSignal(drained);
        let t = Instant::now();
        let h = thread::spawn(move || {
            thread::sleep(Duration::from_millis(20));
            drop(signal);
        });
        assert!(guard.wait_drained(Duration::from_secs(5)));
        assert!(t.elapsed() < Duration::from_secs(2), "신호 즉시 깨어난다");
        h.join().unwrap();
    }

    #[test]
    fn decode_eval_unescapes_json_strings_and_keeps_other_values() {
        assert_eq!(decode_eval("\"clicked\""), "clicked");
        assert_eq!(decode_eval("\"\""), "");
        assert_eq!(decode_eval("\"a\\nb\\\"c\\\"\""), "a\nb\"c\"");
        assert_eq!(decode_eval("\"\\uD55C\\uAE00\""), "한글");
        assert_eq!(decode_eval("null"), "null");
        assert_eq!(decode_eval("42"), "42");
        assert_eq!(decode_eval("true"), "true");
        assert_eq!(decode_eval(""), "");
    }

    #[test]
    fn js_literal_is_a_safe_javascript_string_for_any_engine_line() {
        let nasty = "a'b\"c\\d\r\n\u{2028}</script>한글";
        let lit = js_literal(nasty);
        assert!(lit.starts_with('"') && lit.ends_with('"'));
        assert!(!lit.contains('\n') && !lit.contains('\r'), "raw line breaks would break the JS source: {lit}");
        // JSON → JS 리터럴 왕복: 풀면 원문이 그대로다.
        assert_eq!(decode_eval(&lit), nasty);
    }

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
        assert_eq!(watchdog_limit(None), Duration::from_secs(DEFAULT_TIMEOUT_SEC));
        assert_eq!(watchdog_limit(Some("0")), Duration::from_secs(DEFAULT_TIMEOUT_SEC));
        assert_eq!(watchdog_limit(Some("abc")), Duration::from_secs(DEFAULT_TIMEOUT_SEC));
        assert_eq!(watchdog_limit(Some(" 45 ")), Duration::from_secs(45));
    }

    #[test]
    fn decision_flags_map_every_button_the_page_can_send() {
        assert_eq!(decision_flags("allowOnce"), (true, false, false));
        assert_eq!(decision_flags("allowForRun"), (true, false, true));
        assert_eq!(decision_flags("allowAlways"), (true, true, false));
        assert_eq!(decision_flags("deny"), (false, false, false));
        assert_eq!(decision_flags("unknown"), (true, false, false));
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
    fn stale_webview_dirs_are_swept_but_fresh_and_foreign_ones_are_kept() {
        let dir = std::env::temp_dir().join(format!("connect-harness-sweep-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mine = dir.join("connect-harness-wv-111");
        let other = dir.join("unrelated-folder");
        std::fs::create_dir_all(&mine).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        // 한도가 0 이면 방금 만든 것도 "오래된" 것 — 이름이 맞는 것만 지운다.
        sweep_stale_webview_dirs(&dir, Duration::from_secs(0));
        assert!(!mine.exists(), "a matching old folder is removed");
        assert!(other.exists(), "an unrelated folder is never touched");
        // 한도가 길면 아무것도 지우지 않는다.
        std::fs::create_dir_all(&mine).unwrap();
        sweep_stale_webview_dirs(&dir, Duration::from_secs(3600));
        assert!(mine.exists(), "a fresh folder is kept");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stderr_tail_keeps_only_the_latest_twenty_trimmed_lines() {
        let mut tail = VecDeque::new();
        push_tail(&mut tail, "   ".to_string());
        assert!(tail.is_empty(), "blank lines are not kept");
        for i in 0..30 {
            push_tail(&mut tail, format!("line {i}"));
        }
        assert_eq!(tail.len(), 20);
        assert_eq!(tail.front().unwrap(), "line 10");
        push_tail(&mut tail, "x".repeat(1000));
        assert_eq!(tail.back().unwrap().chars().count(), 300);
    }
}
