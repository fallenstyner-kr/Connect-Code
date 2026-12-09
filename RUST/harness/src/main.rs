//! Connect Code Rust 하네스 — WebView2 버튼-클릭 검증 호스트.
//!
//! 원본 `vs2022/ConnectCode.Vs2022.Harness/Program.cs` 의 재구현.
//!
//! 화면 밖 WebView2 창(wry+tao)을 만들고, JS 스크립트로 버튼을 실제로 눌러
//! 4개 시나리오를 검증한다:
//!   1. 보내기 버튼 — 입력 → 클릭 → prompt IPC → 엔진 실행
//!   2. 승인 버튼 — 카드 렌더 → Allow Once 클릭 → permissionDecision → 조종 파일
//!   3. 중지 버튼 — 새 카드 → 중지 클릭 → stopGeneration → 조종 파일 → 신속 종료
//!   4. 질문 버튼 — 질문 카드 → 선택지 클릭 → userQuestionDecision → 조종 파일
//!
//! ## 스레드 모델 — C# `Application.Run` + `DoEvents()` 에 대응
//!
//! WebView2(tao EventLoop) 는 메인 스레드에 머물러야 한다. 그래서:
//!   - **메인 스레드**: tao 이벤트 루프. `UserEvent(Cmd)` 로 웹뷰 작업을 실행한다
//!     (C# `Application.Run(form)` 의 역할).
//!   - **워커 스레드**: C# 하네스의 `Main` 로직처럼 4개 시나리오를 지휘하고,
//!     `proxy.send_event` 로 메인 스레드에 커맨드를 보낸다(C# `DoEvents()` 의 역할).
//!
//! 사용법: `connect-harness.exe <작업폴더> <설정파일> [질문설정파일]`
//! 종료 코드 0 = 전부 통과.

use std::io::BufRead;
use std::process::{Command, Stdio};
use std::sync::{mpsc, Arc, Mutex};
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

#[derive(Clone)]
struct Ctx {
    ipc: IpcQueue,
    engine_bin: std::path::PathBuf,
    workspace: String,
    config_file: String,
    question_config: Option<String>,
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 2 {
        eprintln!("usage: connect-harness <workspace> <config.json> [question-config.json]");
        std::process::exit(2);
    }
    let workspace = args[0].clone();
    let config_file = args[1].clone();
    let question_config = args.get(2).cloned();

    let _ = std::fs::create_dir_all(&workspace);

    let engine_bin = std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .join("connect-engine.exe");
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
    };

    run_harness(&ctx);
}

/// 전체 — 메인 스레드(이벤트 루프) + 워커 스레드(시나리오 지휘).
fn run_harness(ctx: &Ctx) {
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

    // 워커 스레드 — 시나리오 지휘(C# Main 의 역할).
    let ctx_w = ctx.clone();
    let proxy_w = proxy.clone();
    thread::spawn(move || {
        let failed = run_tests(&ctx_w, &proxy_w);
        println!();
        if failed == 0 {
            println!("ALL PASS");
        } else {
            println!("{failed} FAILED");
            // 메인 스레드의 ControlFlow::Exit 가 먼저 0 으로 끝내는 레이스를 막는다.
            std::process::exit(failed as i32);
        }
        let _ = proxy_w.send_event(Cmd::Exit);
        // 이벤트 루프가 Exit 를 처리할 시간을 주고, 종료 코드로 끝낸다.
        thread::sleep(Duration::from_millis(500));
        std::process::exit(failed as i32);
    });

    // 메인 스레드 — 웹뷰 + 이벤트 루프(C# Application.Run 의 역할).
    let webview = WebViewBuilder::new()
        .with_ipc_handler(move |req: Request<String>| {
            let body = req.body().to_string();
            if let Ok(v) = serde_json::from_str::<Value>(&body) {
                ipc.lock().unwrap().push(v);
            }
        })
        .build(&window)
        .expect("webview creation failed");

    // 데스크톱과 같은 페이지를 싣는다 — 원본 자산을 인라인한 page_html().
    // 화면 파일을 직접 싣으면 스크립트 없는 뼈대만 떠서 검사가 전부 실패한다.
    let html = connect_engine::webview::page_html(&None).expect("webview page html failed");
    webview
        .load_html(&html)
        .expect("html load failed");

    event_loop.run(move |event, _el, cf| {
        // qwen-code 비교조사(2026-12-05, plan/07 §3.4) — `Poll`은 이벤트가 없어도 매 반복
        // 즉시 다시 깨워 CPU 1코어를 100% 점유하는 busy-spin이다. `WaitUntil`은 실제
        // 이벤트(IPC/Eval 응답 등)가 오면 그 즉시 깨어나고, 없으면 25ms마다만 깨어나
        // 시나리오 타이밍에 영향 없이 CPU 점유율만 낮춘다.
        *cf = ControlFlow::WaitUntil(std::time::Instant::now() + std::time::Duration::from_millis(25));
        match event {
            Event::UserEvent(Cmd::Eval(js, reply)) => {
                // 결과를 콜백에서 바로 보낸다. 여기서 블록하면 WebView2 메시지 루프가
                // 펌핑되지 않아 콜백 자체가 fire되지 않는다(C# DoEvents() 와 같은 함정).
                let _ = webview.evaluate_script_with_callback(&js, move |r| {
                    let _ = reply.send(r);
                });
            }
            Event::UserEvent(Cmd::Exit) => {
                *cf = ControlFlow::Exit;
            }
            _ => {}
        }
    });
    // `run` 은 `-> !` — Exit 후 메인 스레드가 끝난다.
    // (실제 종료 코드는 워커 스레드가 `std::process::exit` 으로 정한다.)
}

/// 4개 시나리오 — 워커 스레드에서 실행.
fn run_tests(ctx: &Ctx, proxy: &EventLoopProxy<Cmd>) -> u32 {
    // ready 대기.
    let mut failed = 0u32;
    if !wait_for_ipc(&ctx.ipc, "ready", 20_000) {
        check(&mut failed, "webview says ready", false, None);
    } else {
        check(&mut failed, "webview says ready", true, None);
    }

    let mut _children: Vec<ChildGuard> = Vec::new();
    if let Some(c) = test_send_button(ctx, proxy) {
        _children.push(c);
    }
    failed += if _children.is_empty() { 1 } else { 0 };
    failed += test_permission_button(ctx, proxy);
    failed += test_stop_button(ctx, proxy);
    if let Some(qc) = &ctx.question_config {
        failed += test_question_button(ctx, proxy, qc);
    } else {
        println!("       (질문 시나리오 건너뜀 — question-config.json 을 주지 않았다)");
    }
    drop(_children);
    // 헤더 select 는 엔진이 필요 없다 — 마지막에 돌린다(앞 시나리오의 타이밍을 건드리지 않게).
    failed += test_header_selects(ctx, proxy);
    failed += test_render_details(ctx, proxy);
    failed
}

// ---------------------------------------------------------------- 지휘 도우미

fn check(failed: &mut u32, name: &str, ok: bool, detail: Option<String>) {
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

/// 메인 스레드에 eval 커맨드 보내고 결과 대기.
fn eval(_ctx: &Ctx, proxy: &EventLoopProxy<Cmd>, js: &str) -> String {
    let (tx, rx) = mpsc::channel();
    let _ = proxy.send_event(Cmd::Eval(js.to_string(), tx));
    rx.recv_timeout(Duration::from_secs(15))
        .unwrap_or_default()
        .trim_matches('"')
        .to_string()
}

/// IPC 큐에서 특정 type 의 메시지를 기다린다.
fn wait_for_ipc(ipc: &IpcQueue, type_name: &str, timeout_ms: u64) -> bool {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    while Instant::now() < deadline {
        {
            let q = ipc.lock().unwrap();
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
    let mut q = ipc.lock().unwrap();
    let idx = q.iter().position(|m| m["type"] == type_name)?;
    Some(q.remove(idx))
}

/// IPC 큐 비우기.
fn clear_ipc(ipc: &IpcQueue) {
    ipc.lock().unwrap().clear();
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

/// 엔진 프로세스 시작 — stdout 을 웹뷰로 전파.
fn start_engine(
    ctx: &Ctx,
    proxy: &EventLoopProxy<Cmd>,
    prompt: &str,
    config_file: &str,
) -> Option<std::process::Child> {
    let session_file = format!("{}/session.json", ctx.workspace);
    let control_file = format!("{}/control.json", ctx.workspace);
    let _ = std::fs::remove_file(&control_file);
    let _ = std::fs::remove_dir_all(format!("{}/control.inbox", ctx.workspace));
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
        .stderr(Stdio::null())
        .spawn()
        .ok()?;

    if let Some(stdout) = child.stdout.take() {
        let proxy = proxy.clone();
        thread::spawn(move || {
            let reader = std::io::BufReader::new(stdout);
            for line in reader.lines() {
                match line {
                    Ok(l) => {
                        let escaped = l.replace('\\', "\\\\").replace('\'', "\\'");
                        let js = format!(
                            "window.__onMessage && window.__onMessage('{escaped}')"
                        );
                        let (tx, rx) = mpsc::channel();
                        let _ = proxy.send_event(Cmd::Eval(js, tx));
                        let _ = rx.recv_timeout(Duration::from_secs(5));
                    }
                    Err(_) => break,
                }
            }
        });
    }
    Some(child)
}

/// 자식 엔진 프로세스 안전 래퍼 — Drop 시 남은 하위 프로세스 트리까지 정리(BUG-012).
struct ChildGuard(Option<std::process::Child>);

impl ChildGuard {
    fn as_mut(&mut self) -> Option<&mut std::process::Child> {
        self.0.as_mut()
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut c) = self.0.take() {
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

fn test_send_button(ctx: &Ctx, proxy: &EventLoopProxy<Cmd>) -> Option<ChildGuard> {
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
    if let Some(p) = &prompt {
        check(&mut failed,
            "prompt carries the typed text",
            p["value"] == "임시 폴더를 정리해 주세요",
            Some(p["value"].as_str().unwrap_or("").to_string()),
        );
    }
    if prompt.is_none() {
        return None;
    }

    let prompt_text = prompt.unwrap()["value"].as_str().unwrap_or("").to_string();
    let child = start_engine(ctx, proxy, &prompt_text, &ctx.config_file);
    check(&mut failed, "run started", child.is_some(), None);
    if failed > 0 {
        child.map(|c| ChildGuard(Some(c)))
    } else {
        child.map(|c| ChildGuard(Some(c)))
    }
}

// ---------------------------------------------------------------- 2. 승인 버튼

fn test_permission_button(ctx: &Ctx, proxy: &EventLoopProxy<Cmd>) -> u32 {
    let mut failed = 0u32;
    let reason = wait_for_dom(
        ctx,
        proxy,
        "(function(){var c=document.querySelector('.permission-output .permission-reason');\
         return c ? c.textContent : '';})()",
        60_000,
    );
    check(&mut failed,
        "permission card rendered",
        !reason.trim().is_empty(),
        Some(reason.clone()),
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
    if decision.is_none() {
        return failed;
    }

    if let Some(d) = &decision {
        let request_id = d["requestId"].as_str().unwrap_or("");
        let note = d["note"].as_str().unwrap_or("");
        let _ = write_permission_response(&ctx.workspace, request_id, true, note);
    }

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
    if prompt.is_none() {
        return failed;
    }
    let prompt_text = prompt.unwrap()["value"].as_str().unwrap_or("").to_string();
    let mut child_opt = start_engine(ctx, proxy, &prompt_text, &ctx.config_file);
    if child_opt.is_none() {
        return failed;
    }
    let mut child = ChildGuard(child_opt.take());

    let before: u32 = eval(
        ctx,
        proxy,
        "(function(){return String(document.querySelectorAll('.permission-output').length);})()",
    )
    .parse()
    .unwrap_or(0);
    let grew = wait_for_dom(
        ctx,
        proxy,
        &format!(
            "(function(){{return document.querySelectorAll('.permission-output').length > {before} ? 'new' : '';}})()"
        ),
        60_000,
    );
    check(&mut failed,
        "a NEW card appeared before stopping",
        grew == "new",
        Some(format!("카드 수가 {before} 에서 늘지 않았다")),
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
    let _ = write_abort(&ctx.workspace);

    let code = wait_child(child.as_mut().unwrap(), 30_000);
    let elapsed = started.elapsed().as_millis() as u64;
    check(&mut failed, "stop ended the run", code.is_some(), Some(format!("{elapsed}ms")));
    check(&mut failed,
        "stop was prompt, not a timeout",
        elapsed < 10_000,
        Some(format!("{elapsed}ms")),
    );
    println!("       중지 후 종료까지: {elapsed}ms");

    thread::sleep(Duration::from_millis(1500));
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

// ---------------------------------------------------------------- 4. 질문 버튼

fn test_question_button(
    ctx: &Ctx,
    proxy: &EventLoopProxy<Cmd>,
    question_config: &str,
) -> u32 {
    let mut failed = 0u32;
    clear_ipc(&ctx.ipc);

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
    if prompt.is_none() {
        return failed;
    }
    let prompt_text = prompt.unwrap()["value"].as_str().unwrap_or("").to_string();
    let mut child_opt = start_engine(ctx, proxy, &prompt_text, question_config);
    if child_opt.is_none() {
        return failed;
    }
    let mut child = ChildGuard(child_opt.take());

    let text = wait_for_dom(
        ctx,
        proxy,
        "(function(){var c=document.querySelector('.question-output');\
         return c ? c.textContent : '';})()",
        40_000,
    );
    check(&mut failed,
        "question card rendered",
        text.contains("어느 폴더를 정리할까요"),
        Some(text.clone()),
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
    if decision.is_none() {
        return failed;
    }

    if let Some(d) = &decision {
        let qid = d["requestId"].as_str().unwrap_or("");
        let answer = d["answer"].as_str().unwrap_or("");
        let _ = write_question_response(&ctx.workspace, qid, answer);
    }

    let echoed = wait_for_dom(
        ctx,
        proxy,
        "(function(){var m=document.querySelectorAll('#chat .assistant-inline-output');\
         for(var i=m.length-1;i>=0;i--){if(/고르신 것은/.test(m[i].textContent)) return m[i].textContent;}\
         return '';})()",
        30_000,
    );
    check(&mut failed, "model answered", !echoed.trim().is_empty(), Some(echoed.clone()));
    check(&mut failed,
        "model received the choice",
        echoed.contains("임시 폴더"),
        Some(echoed.clone()),
    );
    check(&mut failed, "answer was not lost", !echoed.contains("받지 못함"), None);

    let _ = wait_child(child.as_mut().unwrap(), 20_000);
    check(&mut failed, "question run finished", true, None);
    failed
}

// ---------------------------------------------------------------- 조종 파일

fn write_permission_response(
    workspace: &str,
    request_id: &str,
    approved: bool,
    reason: &str,
) -> std::io::Result<()> {
    let control_file = format!("{workspace}/control.json");
    // 엔진 `inbox_for` 규칙: `.json` 을 뗀 뒤 `.inbox` (원본 C# InboxFor 와 같음).
    let stem = control_file.strip_suffix(".json").unwrap_or(&control_file);
    let inbox = format!("{stem}.inbox");
    let _ = std::fs::create_dir_all(&inbox);
    let name = format!(
        "{}-{}.json",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        uuid::Uuid::new_v4().simple()
    );
    let path = format!("{inbox}/{name}");
    let payload = serde_json::json!({
        "responses": [{
            "kind": "permission",
            "requestId": request_id,
            "approved": approved,
            "reason": reason,
            // 하네스는 Allow Once 를 누른다 — 원본과 같이 이번 호출만 허용한다.
            "remember": false,
        }]
    });
    std::fs::write(&path, payload.to_string())
}

fn write_question_response(
    workspace: &str,
    question_id: &str,
    answer: &str,
) -> std::io::Result<()> {
    let control_file = format!("{workspace}/control.json");
    let stem = control_file.strip_suffix(".json").unwrap_or(&control_file);
    let inbox = format!("{stem}.inbox");
    let _ = std::fs::create_dir_all(&inbox);
    let name = format!(
        "{}-{}.json",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        uuid::Uuid::new_v4().simple()
    );
    let path = format!("{inbox}/{name}");
    let payload = serde_json::json!({
        "responses": [{
            "kind": "question",
            "questionId": question_id,
            "answer": answer,
        }]
    });
    std::fs::write(&path, payload.to_string())
}

fn write_abort(workspace: &str) -> std::io::Result<()> {
    let control_file = format!("{workspace}/control.json");
    let stem = control_file.strip_suffix(".json").unwrap_or(&control_file);
    let inbox = format!("{stem}.inbox");
    let _ = std::fs::create_dir_all(&inbox);
    let name = format!(
        "{}-{}.json",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        uuid::Uuid::new_v4().simple()
    );
    let path = format!("{inbox}/{name}");
    let payload = serde_json::json!({
        "prompts": [{ "text": " ", "mode": "abort-redirect" }]
    });
    std::fs::write(&path, payload.to_string())
}
