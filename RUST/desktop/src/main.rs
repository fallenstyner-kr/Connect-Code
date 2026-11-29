//! Connect Code Rust 데스크톱 — WebView2 창 + 설정 + 인프로세스 엔진.
//!
//! 하네스(`connect-harness`)와 같은 스레드 모델:
//!   - **메인 스레드**: tao 이벤트 루프 + WebView2.
//!   - **워커 스레드**: 엔진 프로세스를 시작하고 stdout 을 웹뷰로 전파.
//!
//! 하네스와 다른 점:
//!   - 창이 **화면에 보인다** (비공개 창이 아님).
//!   - **설정 패널** — base URL · model · API 키를 저장.
//!   - **사용자 입력** — 채팅 입력 → 엔진 실행.
//!   - **탭 인터페이스** — Code · Cowork · Chat 탭 전환.
//!
//! 사용법: `connect-desktop.exe`
//! 설정 파일: `%APPDATA%/connect-code/config.json` (자동 생성).

#![cfg_attr(not(test), windows_subsystem = "windows")]

mod workspace_ops;
mod diff_undo;
mod mcp_brain;
mod live_turn;
mod config_file;
#[cfg(target_os = "windows")]
mod close_forward;

use std::collections::HashMap;
use std::io::BufRead;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::Value;
use tao::dpi::{LogicalSize, PhysicalSize, Size};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoop, EventLoopBuilder};
use tao::window::WindowBuilder;
use wry::http::Request;
use wry::WebViewBuilder;

enum Cmd {
    Eval(String, mpsc::Sender<String>),
    SetTitle(String),
    Exit,
}

type IpcQueue = Arc<Mutex<Vec<Value>>>;

/// 엔진 자식 핸들 — 중지 버튼이 프로세스를 끝낼 수 있게 공유한다.
type EngineCell = Arc<Mutex<Option<std::process::Child>>>;

/// 실행 중 대기열에 쌓인 사용자 명령 — 취소 · 바로 실행 · 정확한 promptId 매핑에 사용한다.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct PendingQueueItem {
    id: String,
    text: String,
    display_text: String,
    mode: String,
}

#[derive(Clone)]
struct Ctx {
    ipc: IpcQueue,
    engine_bin: std::path::PathBuf,
    workspace: String,
    workspace_shared: Arc<Mutex<String>>,
    config_file: String,
    engine: EngineCell,
    /// D-2: 상주 데몬 엔진이 현재 응답을 생성 중인지 여부 (idle 상태와 구분).
    engine_busy: Arc<AtomicBool>,
    /// 호스트가 관리하는 대기 명령어 큐 — 취소 · 바로 실행 · promptId 동기화를 지원한다.
    pending_queue: Arc<Mutex<Vec<PendingQueueItem>>>,
    /// D-3: Win32 작업표시줄 알림용 창 핸들.
    window_hwnd: Arc<Mutex<isize>>,
    /// A-4: 현재 창 크기 추적(종료 시 config.json 에 저장).
    window_size: Arc<Mutex<(u32, u32)>>,
    regen_prompts: Arc<Mutex<HashMap<String, String>>>,
    /// BUG-008: 상주 데몬의 2번째 이후 턴도 정확한 프롬프트로 다시 생성(Regenerate)되게 추적.
    latest_prompt: Arc<Mutex<String>>,
    /// 진행 중인 차례의 화면 메시지 — 새로고침(`ready`) 때 다시 보낸다 (BUG-606).
    live_turn: Arc<Mutex<live_turn::LiveTurn>>,
    /// 중지 세대 — 중지할 때마다 1 늘린다. 엔진 출력 전달 스레드는 자기가 시작한 세대와 다르면
    /// 남은 줄을 버린다. kill 뒤에도 파이프에 밀려 있던 조각이 화면에 새 "응답" 블록으로
    /// 그려지던 결함 (QA 2026-11-21 BUG-025).
    stop_epoch: Arc<AtomicU64>,
    /// P3-3: 최근 `fetch_models_detailed` 호출 시각 — 초기 실행 시 webview 의 `ready` + `getModels`
    /// 연속 발송으로 `GET /v1/models` 가 2회 호출되는 중복을 제거한다.
    last_models_fetch_at: Arc<Mutex<Option<std::time::Instant>>>,
    /// 웹뷰 IPC · 엔진 종료 이벤트 발생 시 워커 루프를 200ms 슬립 없이 즉시 깨운다.
    ipc_wake: Arc<(Mutex<bool>, std::sync::Condvar)>,
    /// BUG-004: 내장 로컬 A2A HTTP 서버(`127.0.0.1:<port>`) 런타임 상태 · 종료 채널.
    local_a2a: Arc<Mutex<LocalA2aInner>>,
}

#[derive(Debug, Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct LocalA2aStatus {
    running: bool,
    port: u16,
    url: String,
    error: Option<String>,
}

#[derive(Default)]
struct LocalA2aInner {
    running: bool,
    port: u16,
    url: String,
    error: Option<String>,
    shutdown_tx: Option<tokio::sync::oneshot::Sender<()>>,
    cards: Arc<Mutex<HashMap<String, connect_engine::a2a::AgentCard>>>,
    default_card: Arc<Mutex<connect_engine::a2a::AgentCard>>,
    live_cfg: Arc<Mutex<(connect_engine::agent_manager::AgentsConfig, String)>>,
}

impl LocalA2aInner {
    fn status(&self) -> LocalA2aStatus {
        LocalA2aStatus {
            running: self.running,
            port: self.port,
            url: self.url.clone(),
            error: self.error.clone(),
        }
    }
}

fn current_local_a2a_status(cell: &Arc<Mutex<LocalA2aInner>>) -> LocalA2aStatus {
    cell.lock().map(|g| g.status()).unwrap_or_default()
}

fn sync_engine_ui_language(config_file: &str) {
    let settings = connect_engine::config::Settings::load(&Some(std::path::PathBuf::from(config_file))).ok();
    let lang = settings
        .as_ref()
        .map(|s| s.language)
        .unwrap_or(connect_engine::config::Language::Auto);
    let host_lang = configured_ui_locale(config_file).unwrap_or("ko-KR");
    connect_engine::i18n::set_ui_language(lang, host_lang);
}

fn build_cards_hashmap(
    cfg: &connect_engine::agent_manager::AgentsConfig,
) -> (
    HashMap<String, connect_engine::a2a::AgentCard>,
    connect_engine::a2a::AgentCard,
) {
    let cards_val = connect_engine::agent_manager::build_all_agent_cards(cfg);
    let cards_map: HashMap<String, connect_engine::a2a::AgentCard> =
        serde_json::from_value(cards_val).unwrap_or_default();
    let main_card = cards_map
        .get(&cfg.main_agent.id)
        .cloned()
        .unwrap_or_default();
    (cards_map, main_card)
}

fn sync_local_a2a_server(
    cell: &Arc<Mutex<LocalA2aInner>>,
    cfg: &connect_engine::agent_manager::AgentsConfig,
    workspace: &str,
) -> LocalA2aStatus {
    let (cards_map, main_card) = build_cards_hashmap(cfg);

    if !cfg.a2a.local_server_enabled {
        if let Ok(mut inner) = cell.lock() {
            if let Some(tx) = inner.shutdown_tx.take() {
                let _ = tx.send(());
            }
            inner.running = false;
            inner.port = cfg.a2a.local_server_port;
            inner.url.clear();
            inner.error = None;
            return inner.status();
        }
        return LocalA2aStatus::default();
    }

    let desired_port = cfg.a2a.local_server_port.clamp(1024, 65535);
    {
        let mut inner = cell.lock().unwrap();
        if inner.running && inner.port == desired_port {
            if let Ok(mut c) = inner.cards.lock() {
                *c = cards_map;
            }
            if let Ok(mut d) = inner.default_card.lock() {
                *d = main_card;
            }
            if let Ok(mut lc) = inner.live_cfg.lock() {
                *lc = (cfg.clone(), workspace.to_string());
            }
            return inner.status();
        }
        if let Some(tx) = inner.shutdown_tx.take() {
            let _ = tx.send(());
        }
        inner.running = false;
        inner.url.clear();
    }

    let cards_arc = Arc::new(Mutex::new(cards_map));
    let def_card_arc = Arc::new(Mutex::new(main_card));
    let live_cfg_arc = Arc::new(Mutex::new((cfg.clone(), workspace.to_string())));
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let (ready_tx, ready_rx) = mpsc::channel::<Result<u16, String>>();

    let cards_t = cards_arc.clone();
    let def_t = def_card_arc.clone();
    let live_t = live_cfg_arc.clone();
    thread::spawn(move || {
        let rt = match tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
        {
            Ok(r) => r,
            Err(e) => {
                let _ = ready_tx.send(Err(format!("Tokio runtime error: {e}")));
                return;
            }
        };
        rt.block_on(async move {
            let store = connect_engine::a2a::A2aTaskStore::new();
            let store_h = store.clone();
            let live_h = live_t.clone();
            let handler: connect_engine::a2a::A2aMessageHandler = Arc::new(move |agent_id, req| {
                let st = store_h.clone();
                let lc = live_h.clone();
                Box::pin(async move {
                    let prompt_text = req.message.extract_text();
                    let ctx_id = req.message.context_id.clone();
                    let task = st.create_task(None, ctx_id.as_deref(), req.message.clone(), None);
                    let (cfg_now, ws_now) = lc
                        .lock()
                        .map(|g| g.clone())
                        .unwrap_or_default();

                    let target_sub = agent_id.as_deref().and_then(|aid| {
                        cfg_now
                            .sub_agents
                            .iter()
                            .find(|s| {
                                s.id.eq_ignore_ascii_case(aid)
                                    && s.execution_mode != connect_engine::agent_manager::ExecutionMode::Disabled
                            })
                            .cloned()
                    });

                    if let Some(sub) = target_sub {
                        let payload = connect_engine::agent_manager::TaskPayload {
                            task_id: task.id.clone(),
                            stage: "A2A_HTTP".to_string(),
                            objective: prompt_text,
                            context_summary: String::new(),
                            expected_output_format: "markdown".to_string(),
                            parent_draft: None,
                        };
                        let sched = connect_engine::agent_manager::HostExecutionScheduler::from_config(&cfg_now);
                        let res = connect_engine::agent_manager::invoke_sub_agent(
                            &sub,
                            &payload,
                            &cfg_now,
                            std::path::Path::new(&ws_now),
                            &sched,
                        )
                        .await;
                        if res.ok {
                            st.add_artifact(
                                &task.id,
                                connect_engine::a2a::Artifact::text("result", &res.output),
                            );
                            let done = st
                                .update_status(
                                    &task.id,
                                    connect_engine::a2a::TaskState::Completed,
                                    Some(&res.output),
                                )
                                .unwrap_or(task);
                            return Ok(connect_engine::a2a::SendMessageResponse::from_task(done));
                        } else {
                            let err_msg = res.error.unwrap_or_else(|| "Sub-agent execution failed".to_string());
                            let failed = st
                                .update_status(
                                    &task.id,
                                    connect_engine::a2a::TaskState::Failed,
                                    Some(&err_msg),
                                )
                                .unwrap_or(task);
                            return Ok(connect_engine::a2a::SendMessageResponse::from_task(failed));
                        }
                    }

                    let reply = format!(
                        "[{}] received: {}",
                        cfg_now.main_agent.name,
                        prompt_text.trim()
                    );
                    st.add_artifact(
                        &task.id,
                        connect_engine::a2a::Artifact::text("response", &reply),
                    );
                    let done = st
                        .update_status(
                            &task.id,
                            connect_engine::a2a::TaskState::Completed,
                            Some(&reply),
                        )
                        .unwrap_or(task);
                    Ok(connect_engine::a2a::SendMessageResponse::from_task(done))
                })
            });

            match connect_engine::a2a::A2aHttpServer::bind(
                &format!("127.0.0.1:{desired_port}"),
                cards_t,
                def_t,
                store,
                handler,
            )
            .await
            {
                Ok((addr, srv_handle)) => {
                    let _ = ready_tx.send(Ok(addr.port()));
                    let _ = shutdown_rx.await;
                    srv_handle.abort();
                }
                Err(e) => {
                    let _ = ready_tx.send(Err(e.to_string()));
                }
            }
        });
    });

    let mut inner = cell.lock().unwrap();
    match ready_rx.recv_timeout(Duration::from_secs(3)) {
        Ok(Ok(bound_port)) => {
            inner.running = true;
            inner.port = bound_port;
            inner.url = format!("http://127.0.0.1:{bound_port}");
            inner.error = None;
            inner.shutdown_tx = Some(shutdown_tx);
            inner.cards = cards_arc;
            inner.default_card = def_card_arc;
            inner.live_cfg = live_cfg_arc;
        }
        Ok(Err(err)) => {
            inner.running = false;
            inner.port = desired_port;
            inner.url.clear();
            inner.error = Some(err);
        }
        Err(_) => {
            inner.running = false;
            inner.port = desired_port;
            inner.url.clear();
            inner.error = Some(connect_engine::i18n::tr(
                "로컬 A2A 서버 시작 시간 초과",
                "Local A2A server startup timed out",
            ));
        }
    }
    inner.status()
}

fn physical_to_logical_window_size(width: u32, height: u32, scale_factor: f64) -> Option<(u32, u32)> {
    let sf = if scale_factor.is_finite() && scale_factor > 0.25 {
        scale_factor
    } else {
        1.0
    };
    let lw = (width as f64 / sf).round() as u32;
    let lh = (height as f64 / sf).round() as u32;
    if lw >= 400 && lh >= 300 {
        Some((lw, lh))
    } else {
        None
    }
}

fn shutdown_on_exit_fast(
    size_on_loop: &Arc<Mutex<(u32, u32)>>,
    cfg_on_exit: &str,
    ws_on_exit: &Arc<Mutex<String>>,
    engine_on_exit: &EngineCell,
    busy_on_exit: &Arc<AtomicBool>,
    local_a2a_on_exit: &Arc<Mutex<LocalA2aInner>>,
) {
    if let Ok(g) = size_on_loop.try_lock() {
        let (w, h) = *g;
        let _ = diff_undo::save_ui_state(
            cfg_on_exit,
            &serde_json::json!({ "windowWidth": w, "windowHeight": h }),
        );
    }
    let was_busy = busy_on_exit.load(Ordering::SeqCst);
    if let Ok(ws_cur) = ws_on_exit.try_lock() {
        if was_busy {
            // R-02/R-03: 종료 전 실행 중인 엔진에 abort 신호를 보내 짧은 유예 시간 동안 세션/Undo 저장 기회를 준다.
            let _ = write_abort(&ws_cur);
        } else {
            clear_pending_draft(&ws_cur);
        }
    }
    if was_busy {
        let deadline = std::time::Instant::now() + Duration::from_millis(350);
        while busy_on_exit.load(Ordering::SeqCst) && std::time::Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
    }
    busy_on_exit.store(false, Ordering::SeqCst);
    if let Ok(ws_cur) = ws_on_exit.try_lock() {
        let ctrl = desktop_control_file(&ws_cur);
        let _ = std::fs::remove_file(&ctrl);
        let _ = std::fs::remove_dir_all(ctrl.with_extension("inbox"));
    }
    if let Ok(mut a2a) = local_a2a_on_exit.try_lock() {
        if let Some(tx) = a2a.shutdown_tx.take() {
            let _ = tx.send(());
        }
        a2a.running = false;
    }
    if let Ok(mut guard) = engine_on_exit.try_lock() {
        if let Some(mut child) = guard.take() {
            connect_engine::tools::kill_process_tree(child.id());
            let _ = child.kill();
        }
    }
}

fn wake_worker(wake: &Arc<(Mutex<bool>, std::sync::Condvar)>) {
    if let Ok(mut guard) = wake.0.lock() {
        *guard = true;
        wake.1.notify_all();
    }
}

/// BUG-014: Windows Job Object (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) 에 현재 프로세스를 귀속시켜
/// 앱이 강제 종료·크래시될 때도 모든 자식 프로세스(`connect-engine --daemon`)가 고아로 남지 않게 보장한다.
fn attach_kill_on_close_job() -> Option<usize> {
    #[cfg(target_os = "windows")]
    {
        #[repr(C)]
        struct BasicLimitInfo {
            per_process_user_time_limit: i64,
            per_job_user_time_limit: i64,
            limit_flags: u32,
            minimum_working_set_size: usize,
            maximum_working_set_size: usize,
            active_process_limit: u32,
            affinity: usize,
            priority_class: u32,
            scheduling_class: u32,
        }
        #[repr(C)]
        struct IoCounters {
            read_operation_count: u64,
            write_operation_count: u64,
            other_operation_count: u64,
            read_transfer_count: u64,
            write_transfer_count: u64,
            other_transfer_count: u64,
        }
        #[repr(C)]
        struct ExtendedLimitInfo {
            basic: BasicLimitInfo,
            io: IoCounters,
            process_memory_limit: usize,
            job_memory_limit: usize,
            peak_process_memory_used: usize,
            peak_job_memory_used: usize,
        }
        extern "system" {
            fn CreateJobObjectW(attrs: *const core::ffi::c_void, name: *const u16) -> isize;
            fn SetInformationJobObject(
                job: isize,
                class: u32,
                info: *const core::ffi::c_void,
                len: u32,
            ) -> i32;
            fn AssignProcessToJobObject(job: isize, process: isize) -> i32;
            fn GetCurrentProcess() -> isize;
        }
        const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION: u32 = 9;
        const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x2000;
        unsafe {
            let job = CreateJobObjectW(core::ptr::null(), core::ptr::null());
            if job == 0 {
                return None;
            }
            let mut info: ExtendedLimitInfo = core::mem::zeroed();
            info.basic.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok_set = SetInformationJobObject(
                job,
                JOB_OBJECT_EXTENDED_LIMIT_INFORMATION,
                &info as *const _ as *const core::ffi::c_void,
                core::mem::size_of::<ExtendedLimitInfo>() as u32,
            );
            if ok_set != 0 {
                let _ = AssignProcessToJobObject(job, GetCurrentProcess());
            }
            // 프로세스 수명 동안 핸들을 유지(종료 시 OS 가 핸들을 닫으며 자식 일괄 정리).
            return Some(job as usize);
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        None
    }
}

/// Win32 CF_UNICODETEXT 용 UTF-16 + NUL 종단 버퍼를 만든다.
fn encode_clipboard_utf16(text: &str) -> Vec<u16> {
    let mut buf: Vec<u16> = text.encode_utf16().collect();
    buf.push(0);
    buf
}

/// OS 시스템 클립보드에 UTF-8 문자열을 즉시 쓴다.
/// WebView2 `load_html`(`about:blank`) 에서는 `navigator.clipboard` 가 비보안 컨텍스트로
/// 차단되거나 `undefined` 이므로, 데스크톱 호스트가 Win32 클립보드에 직접 기록한다.
fn write_text_to_clipboard(text: &str) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        const CF_UNICODETEXT: u32 = 13;
        const GMEM_MOVEABLE: u32 = 0x0002;
        extern "system" {
            fn OpenClipboard(hwnd: isize) -> i32;
            fn CloseClipboard() -> i32;
            fn EmptyClipboard() -> i32;
            fn SetClipboardData(format: u32, hmem: *mut core::ffi::c_void) -> *mut core::ffi::c_void;
            fn GlobalAlloc(flags: u32, bytes: usize) -> *mut core::ffi::c_void;
            fn GlobalLock(hmem: *mut core::ffi::c_void) -> *mut core::ffi::c_void;
            fn GlobalUnlock(hmem: *mut core::ffi::c_void) -> i32;
            fn GlobalFree(hmem: *mut core::ffi::c_void) -> *mut core::ffi::c_void;
        }
        let utf16 = encode_clipboard_utf16(text);
        let byte_len = utf16.len() * std::mem::size_of::<u16>();
        unsafe {
            let mut opened = false;
            for _ in 0..8 {
                if OpenClipboard(0) != 0 {
                    opened = true;
                    break;
                }
                thread::sleep(Duration::from_millis(8));
            }
            if !opened {
                return Err("OpenClipboard failed".into());
            }
            if EmptyClipboard() == 0 {
                CloseClipboard();
                return Err("EmptyClipboard failed".into());
            }
            let hmem = GlobalAlloc(GMEM_MOVEABLE, byte_len);
            if hmem.is_null() {
                CloseClipboard();
                return Err("GlobalAlloc failed".into());
            }
            let dst = GlobalLock(hmem) as *mut u16;
            if dst.is_null() {
                GlobalFree(hmem);
                CloseClipboard();
                return Err("GlobalLock failed".into());
            }
            std::ptr::copy_nonoverlapping(utf16.as_ptr(), dst, utf16.len());
            GlobalUnlock(hmem);
            let res = SetClipboardData(CF_UNICODETEXT, hmem);
            CloseClipboard();
            if res.is_null() {
                GlobalFree(hmem);
                return Err("SetClipboardData failed".into());
            }
            Ok(())
        }
    }
    #[cfg(target_os = "macos")]
    {
        use std::io::Write;
        let mut child = Command::new("pbcopy")
            .stdin(Stdio::piped())
            .spawn()
            .map_err(|e| format!("pbcopy spawn failed: {e}"))?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(text.as_bytes()).map_err(|e| format!("pbcopy write failed: {e}"))?;
        }
        let _ = child.wait();
        Ok(())
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        use std::io::Write;
        let try_tool = |cmd: &str, args: &[&str]| -> bool {
            if let Ok(mut child) = Command::new(cmd).args(args).stdin(Stdio::piped()).spawn() {
                if let Some(mut stdin) = child.stdin.take() {
                    let _ = stdin.write_all(text.as_bytes());
                }
                if let Ok(st) = child.wait() {
                    return st.success();
                }
            }
            false
        };
        if try_tool("wl-copy", &[]) || try_tool("xclip", &["-selection", "clipboard"]) || try_tool("xsel", &["--clipboard", "--input"]) {
            Ok(())
        } else {
            Err("no clipboard utility available".into())
        }
    }
}

fn main() {
    // BUG-014: Windows Job Object (KILL_ON_JOB_CLOSE) — 데스크톱 앱이 어떤 방식으로 종료·크래시되더라도
    // 상주 데몬(connect-engine --daemon)을 포함한 모든 자식 프로세스를 OS 커널이 자동 정리해 고아 프로세스를 방지한다.
    let _job_guard = attach_kill_on_close_job();

    let engine_bin = std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .join("connect-engine.exe");
    if !engine_bin.exists() {
        eprintln!("engine binary not found: {}", engine_bin.display());
        std::process::exit(1);
    }

    let shared_root = connect_engine::session::ensure_shared_home_layout();
    let config_file = shared_root
        .join("config.json")
        .to_string_lossy()
        .into_owned();
    sync_engine_ui_language(&config_file);

    // D-08: 작업 폴더 — 설정 파일의 `workspace` 키가 최우선, 그다음 `CONNECT_WORKSPACE`,
    // 최초 실행 기본값은 임시 폴더가 아닌 전용 데이터 루트 아래 `workspace/` (`BUG-036`).
    let saved_workspace = std::fs::read_to_string(&config_file)
        .ok()
        .and_then(|r| serde_json::from_str::<Value>(r.trim_start_matches('\u{feff}')).ok())
        .and_then(|c| c["workspace"].as_str().map(|s| s.trim().to_string()))
        .filter(|s| !s.is_empty());
    let workspace = saved_workspace.unwrap_or_else(|| {
        std::env::var("CONNECT_WORKSPACE")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                connect_engine::session::ensure_shared_home_layout()
                    .join("workspace")
                    .to_string_lossy()
                    .to_string()
            })
    });
    let _ = std::fs::create_dir_all(&workspace);

    let ui_init = diff_undo::read_ui_state(&config_file);
    let init_w = ui_init["windowWidth"].as_u64().unwrap_or(1200).clamp(720, 2560) as f64;
    let init_h = ui_init["windowHeight"].as_u64().unwrap_or(760).clamp(520, 1600) as f64;

    let ctx = Ctx {
        ipc: Arc::new(Mutex::new(Vec::new())),
        engine_bin,
        workspace_shared: Arc::new(Mutex::new(workspace.clone())),
        workspace,
        config_file,
        engine: Arc::new(Mutex::new(None)),
        engine_busy: Arc::new(AtomicBool::new(false)),
        pending_queue: Arc::new(Mutex::new(Vec::new())),
        window_hwnd: Arc::new(Mutex::new(0)),
        window_size: Arc::new(Mutex::new((init_w as u32, init_h as u32))),
        regen_prompts: Arc::new(Mutex::new(HashMap::new())),
        latest_prompt: Arc::new(Mutex::new(String::new())),
        live_turn: Arc::new(Mutex::new(live_turn::LiveTurn::default())),
        stop_epoch: Arc::new(AtomicU64::new(0)),
        last_models_fetch_at: Arc::new(Mutex::new(None)),
        ipc_wake: Arc::new((Mutex::new(false), std::sync::Condvar::new())),
        local_a2a: Arc::new(Mutex::new(LocalA2aInner::default())),
    };

    run_desktop(&ctx);
}

fn run_desktop(ctx: &Ctx) {
    let mut builder = EventLoopBuilder::<Cmd>::with_user_event();
    #[cfg(target_os = "windows")]
    {
        use tao::platform::windows::EventLoopBuilderExtWindows;
        builder.with_msg_hook(close_forward::hook(ctx.window_hwnd.clone()));
    }
    let event_loop: EventLoop<Cmd> = builder.build();
    let (init_w, init_h) = *ctx.window_size.lock().unwrap();
    let window_icon = tao::window::Icon::from_rgba(
        include_bytes!("../assets/icon_64x64.rgba").to_vec(),
        64,
        64,
    )
    .ok();
    let window = Arc::new(
        WindowBuilder::new()
            // 어느 폴더에서 일하는지 창 제목에 보인다 (화면 안에는 표시할 자리가 없다).
            .with_title(format!("Connect Code — {}", ctx.workspace))
            .with_window_icon(window_icon)
            .with_inner_size(Size::Logical(LogicalSize::new(init_w.max(720) as f64, init_h.max(520) as f64)))
            .with_min_inner_size(Size::Logical(LogicalSize::new(720.0, 520.0)))
            .with_resizable(true)
            .with_visible(true)
            .build(&event_loop)
            .expect("window creation failed"),
    );
    #[cfg(target_os = "windows")]
    {
        use tao::platform::windows::WindowExtWindows;
        *ctx.window_hwnd.lock().unwrap() = window.hwnd();
    }

    // Phase 4-1: 원본 웹뷰 자산 사용 — 인라인 재구현 폐기, `page_html()` 이
    // 원본 main.js · main.css · formatter.js · messaging.js 를 인라인 치환해 준다.
    // Desktop 은 `asset_base` 없이(= `/`) 사용한다 — VS Code 호스트만 nonce/URI 를 채운다.
    let html = connect_engine::webview::page_html(&None).expect("webview page html failed");

    let ipc = ctx.ipc.clone();
    let ipc_wake = ctx.ipc_wake.clone();
    let proxy = event_loop.create_proxy();

    // 워커 스레드 — 설정 파일을 확인하고, 엔진을 시작하는 대기.
    let mut ctx_w = ctx.clone();
    let proxy_w = proxy.clone();
    thread::spawn(move || {
        // 설정 파일이 없으면 기본값을 만든다.
        if !std::path::Path::new(&ctx_w.config_file).exists() {
            let default = serde_json::json!({
                "engine": "openai-compat",
                "baseUrl": "http://127.0.0.1:8000/v1",
                "model": "",
                "apiKey": "",
                "mode": "auto",
                "permissionMode": "workspaceWrite",
                "think": "auto",
            });
            let _ = std::fs::write(&ctx_w.config_file, default.to_string());
        }
        seed_think_mode(&ctx_w.config_file);
        // 시크릿 저장소 동기화 — 작업공간과 설정 폴더 양쪽에 API 키가 일치하도록 맞춘다.
        sync_api_key_secret(&ctx_w.config_file, &ctx_w.workspace);
        // 로컬 A2A HTTP 서버 동기화 (`agents_config.json` 의 `a2a.local_server_enabled` 반영).
        {
            let st = connect_engine::config::Settings::load(&Some(std::path::PathBuf::from(&ctx_w.config_file))).ok();
            let init_am_cfg = connect_engine::agent_manager::load_agents_config(
                std::path::Path::new(&ctx_w.workspace),
                st.as_ref(),
            );
            let _ = sync_local_a2a_server(&ctx_w.local_a2a, &init_am_cfg, &ctx_w.workspace);
        }
        // 엔진은 사용자 입력(prompt)이 올 때 시작한다.
        // 초기 헤더 · 파일 트리 · 세션 목록은 웹뷰가 `ready` 를 보낼 때 한 번에 전송한다(BUG-010 중복 스캔 제거).
        loop {
            // stopGeneration — 반드시 새 prompt 처리보다 먼저 실행한다(BUG-003: 중지 직후 200ms 창에 들어온 새 명령이
            // 기존 대기열로 들어가 입력칸으로 회수되는 레이스 방지).
            let stop = {
                let q = ctx_w.ipc.lock().unwrap();
                q.iter().any(|m| m["type"] == "stopGeneration")
            };
            if stop {
                let mut q = ctx_w.ipc.lock().unwrap();
                q.retain(|m| m["type"] != "stopGeneration");
                drop(q);
                stop_current_and_return_queue(&ctx_w, &proxy_w);
            }
            // 파일 목록은 로컬 작업이다 — 모델·세션 조회 뒤에 줄 세우지 않는다 (BUG-004 · BUG-010).
            if !take_messages(&ctx_w.ipc, &["desktop:getWorkspaceTree"]).is_empty() {
                spawn_workspace_tree(&ctx_w, &proxy_w);
            }
            let prompt = {
                let q = ctx_w.ipc.lock().unwrap();
                q.iter()
                    .find(|m| m["type"] == "prompt")
                    .cloned()
            };
            if let Some(p) = prompt {
                let text = p["value"].as_str().unwrap_or("").to_string();
                let prompt_id = p["promptId"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from);
                let mode = connect_engine::control::normalize_prompt_mode(p["mode"].as_str().unwrap_or("queue"));
                // prompt 메시지 제거.
                {
                    let mut q = ctx_w.ipc.lock().unwrap();
                    if let Some(idx) = q.iter().position(|m| m["type"] == "prompt") {
                        q.remove(idx);
                    }
                }
                if !text.trim().is_empty() {
                    if engine_is_generating(&ctx_w) {
                        enqueue_or_steer_running(&ctx_w, &proxy_w, &text, &text, mode, prompt_id);
                    } else {
                        dispatch_prompt_now(&ctx_w, &proxy_w, &text, prompt_id.as_deref(), "queue");
                        sync_pending_queue_ui(&ctx_w, &proxy_w);
                    }
                }
            }
            // 대기 중인 명령어 취소 (`desktop:cancelQueuedPrompt`).
            for m in take_messages(&ctx_w.ipc, &["desktop:cancelQueuedPrompt"]) {
                let cancel_all = m["all"].as_bool().unwrap_or(false);
                let target_id = m["promptId"].as_str().unwrap_or("").trim().to_string();
                let restore = m["restoreToInput"].as_bool().unwrap_or(false);
                let removed = remove_pending_items(&ctx_w.pending_queue, if cancel_all { None } else { Some(target_id.as_str()) });
                if !removed.is_empty() {
                    let removed_ids: Vec<Value> = removed.iter().map(|i| Value::String(i.id.clone())).collect();
                    let restore_text = if restore {
                        Some(removed.iter().map(|i| i.display_text.as_str()).collect::<Vec<_>>().join("\n\n"))
                    } else {
                        None
                    };
                    let _ = eval_call(
                        &proxy_w,
                        "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.removeQueuedBubbles",
                        &serde_json::json!({
                            "promptIds": removed_ids,
                            "restoreText": restore_text,
                        }),
                    );
                    sync_pending_queue_ui(&ctx_w, &proxy_w);
                }
            }
            // 대기 중인 명령어 즉시 실행 (`desktop:runQueuedNow`) — 현재 작업을 중단하고 선택한 대기 명령을 바로 실행한다.
            for m in take_messages(&ctx_w.ipc, &["desktop:runQueuedNow"]) {
                let target_id = m["promptId"].as_str().unwrap_or("").trim().to_string();
                if let Some(item) = take_pending_item_by_id(&ctx_w.pending_queue, &target_id) {
                    if engine_is_generating(&ctx_w) {
                        interrupt_and_run_now(&ctx_w, &proxy_w, &item.text, Some(&item.id));
                    } else {
                        dispatch_prompt_now(&ctx_w, &proxy_w, &item.text, Some(&item.id), "queue");
                        sync_pending_queue_ui(&ctx_w, &proxy_w);
                    }
                }
            }
            // 직전 턴이 끝나고 대기열에 명령이 남아 있으면 자동으로 다음 명령을 꺼내 실행한다.
            if !engine_is_generating(&ctx_w) {
                if let Some(next_item) = pop_front_pending_item(&ctx_w.pending_queue) {
                    dispatch_prompt_now(&ctx_w, &proxy_w, &next_item.text, Some(&next_item.id), "queue");
                    sync_pending_queue_ui(&ctx_w, &proxy_w);
                }
            }
            // D-01: 승인 · 질문 응답 → 조종 파일 (원본 `permissionDecision` · `userQuestionDecision`).
            let replies: Vec<Value> = {
                let mut q = ctx_w.ipc.lock().unwrap();
                let found: Vec<Value> = q
                    .iter()
                    .filter(|m| {
                        m["type"] == "permissionDecision" || m["type"] == "userQuestionDecision"
                    })
                    .cloned()
                    .collect();
                q.retain(|m| {
                    m["type"] != "permissionDecision" && m["type"] != "userQuestionDecision"
                });
                found
            };
            for r in replies {
                let control = desktop_control_file(&ctx_w.workspace);
                let _ = dispatch_reply(&control, &r);
            }
            // D-05: 웹뷰 ready → 로컬 UI 상태/탐색기/모드를 즉시 반영하고 네트워크 조회는 백그라운드로 실행한다.
            let ready = {
                let mut q = ctx_w.ipc.lock().unwrap();
                let hit = q.iter().any(|m| m["type"] == "ready");
                if hit {
                    q.retain(|m| m["type"] != "ready");
                }
                hit
            };
            if ready {
                spawn_workspace_tree(&ctx_w, &proxy_w);
                if let Some(corrupt_err) = detect_corrupt_config(&ctx_w.config_file) {
                    let _ = eval_call(
                        &proxy_w,
                        "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.onConfigCorrupt",
                        &serde_json::json!({
                            "path": ctx_w.config_file,
                            "error": corrupt_err,
                        }),
                    );
                }
                // BUG-015 & BUG-004: 한국어/영문 i18n 번들에 데스크톱 전용 메뉴 오버라이드("설정 편집" 등)를 병합해 전달.
                if let Ok(st) = connect_engine::config::Settings::load(&Some(std::path::PathBuf::from(&ctx_w.config_file))) {
                    let loc = configured_ui_locale(&ctx_w.config_file).unwrap_or("ko-KR").to_string();
                    let _ = eval_message(&proxy_w, &desktop_i18n_message(&st, &Some(loc)));
                }
                // 즉시 modeState & profile 을 설정 파일에서 읽어 초기 EDIT→AUTO 플리커를 방지한다.
                let init_mode = configured_mode(&ctx_w.config_file);
                let init_prof = active_profile_object(&ctx_w.config_file);
                let _ = eval_message(
                    &proxy_w,
                    &make_desktop_init_with_ctx(
                        &init_prof,
                        &init_mode,
                        configured_context_max_tokens(&ctx_w.config_file),
                        &current_think_mode(&ctx_w.config_file),
                    ),
                );

                // VIM 입력 · 이미지 붙여넣기(D-4) 활성화. 음성 입력은 WebView2 미검증으로 꺼 둔다.
                let _ = eval_message(
                    &proxy_w,
                    &serde_json::json!({ "type": "optionalUi", "value": { "vimModeEnabled": true, "voiceEnabled": false, "imagePasteEnabled": true } }),
                );
                let _ = eval_message(&proxy_w, &output_visibility_message(&ctx_w.config_file));
                // Phase A~B 초기 UI 상태 · 슬래시 명령어 · 프롬프트 라이브러리 · Undo 상태 · 탐색기 · 복원 메시지를 즉시 전송.
                let _ = eval_call(
                    &proxy_w,
                    "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.applyUiState",
                    &diff_undo::read_ui_state(&ctx_w.config_file),
                );
                let slash_cmds = connect_engine::slash::SlashCommandRegistry::new().quickpicks();
                let _ = eval_call(
                    &proxy_w,
                    "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.setSlashCommands",
                    &slash_cmds,
                );
                let _ = eval_call(
                    &proxy_w,
                    "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.setPromptLibrary",
                    &diff_undo::prompt_library_view(&ctx_w.config_file),
                );
                let _ = eval_call(
                    &proxy_w,
                    "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.updateUndoStatus",
                    &diff_undo::undo_status_view(&ctx_w.workspace),
                );
                let default_ws = connect_engine::session::ensure_shared_home_layout()
                    .join("workspace")
                    .to_string_lossy()
                    .to_string();
                let cfg_has_ws = read_config_json(&ctx_w.config_file)["workspace"]
                    .as_str()
                    .map(|s| !s.trim().is_empty())
                    .unwrap_or(false);
                if !cfg_has_ws && ctx_w.workspace == default_ws {
                    let _ = eval_message(
                        &proxy_w,
                        &notice(
                            "기본 작업 폴더를 사용 중입니다. 상단 설정 또는 파일 탐색기에서 프로젝트 폴더를 선택하면 해당 프로젝트 컨텍스트로 동작합니다.",
                            "작업 폴더 선택 안내",
                            "info",
                        ),
                    );
                }
                maybe_notify_corrupt_session(&ctx_w.workspace, &proxy_w);
                if engine_is_generating(&ctx_w) {
                    // BUG-606: 실행 중에 화면을 새로 열었다 — 진행 중인 차례를 그대로 다시 그린다.
                    // 중단된 실행이 아니므로 흔적 복구와 입력 복원은 하지 않는다.
                    replay_live_turn(&ctx_w, &proxy_w);
                } else {
                    // 지난 대화를 다시 그린다 (원본 `restoreMessages`).
                    let restored = restored_messages(&ctx_w.workspace);
                    if !restored.is_empty() {
                        let _ = eval_message(
                            &proxy_w,
                            &make_restore_messages(&ctx_w.workspace, restored),
                        );
                    }
                    // K-5: 직전 실행이 응답 완료 전 비정상/강제 종료됐다면 미완료 입력을 #input 에 1회 복원.
                    // 그 지시가 이미 대화에 남았으면 복원하지 않는다 — 같은 지시를 두 번 보내게 된다.
                    let saved_history = restored_messages(&ctx_w.workspace);
                    if let Some(draft) = take_pending_draft(&ctx_w.workspace)
                        .filter(|draft| !already_in_history(&saved_history, draft))
                    {
                        let _ = eval_call(
                            &proxy_w,
                            "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.restoreInterruptedDraft",
                            &serde_json::json!({
                                "text": draft,
                                "notice": "이전 실행이 응답 완료 전에 중단되어 미완료 입력을 입력창에 복원했습니다."
                            }),
                        );
                    }
                }
                // 모델 목록 조회 · 세션 목록 조회가 시작 직후 prompt 처리를 막지 않도록 백그라운드 스레드에서 실행.
                let ctx_init = ctx_w.clone();
                let proxy_init = proxy_w.clone();
                thread::spawn(move || {
                    send_header(&ctx_init, &proxy_init);
                    for msg in run_session(&ctx_init.engine_bin, &ctx_init.workspace, "new", "", true) {
                        let _ = eval_message(&proxy_init, &msg);
                    }
                });
            }
            // BUG-008: 손상된 config.json 원클릭 백업(.bak) 후 기본값 복구.
            for _ in take_messages(&ctx_w.ipc, &["desktop:recoverCorruptConfig"]) {
                let bak_path = format!("{}.bak-{}", ctx_w.config_file, connect_engine::session::epoch_secs());
                let _ = std::fs::copy(&ctx_w.config_file, &bak_path);
                let default = serde_json::json!({
                    "engine": "openai-compat",
                    "baseUrl": "http://127.0.0.1:8000/v1",
                    "model": "",
                    "apiKey": "",
                    "mode": "auto",
                    "permissionMode": "workspaceWrite",
                    "think": "auto",
                });
                match std::fs::write(&ctx_w.config_file, default.to_string()) {
                    Ok(()) => {
                        let _ = eval_call(
                            &proxy_w,
                            "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.onConfigCorrupt",
                            &Value::Null,
                        );
                        send_header(&ctx_w, &proxy_w);
                        send_workspace_tree(&ctx_w, &proxy_w);
                        let _ = eval_message(&proxy_w, &notice(&format!("손상된 설정을 백업({bak_path})하고 기본값으로 복구했습니다."), "설정 복구", "info"));
                    }
                    Err(e) => {
                        let _ = eval_message(&proxy_w, &notice(&format!("설정 복구 실패: {e}"), "설정 복구", "warning"));
                    }
                }
            }
            // D-01: 헤더 select → 설정 파일에 반영 (다음 엔진 실행부터 적용).
            let selects: Vec<Value> = {
                let mut q = ctx_w.ipc.lock().unwrap();
                let found: Vec<Value> = q
                    .iter()
                    .filter(|m| m["type"] == "modeSelected" || m["type"] == "modelSelected")
                    .cloned()
                    .collect();
                q.retain(|m| m["type"] != "modeSelected" && m["type"] != "modelSelected");
                found
            };
            for s in selects {
                let _ = apply_select(&ctx_w.config_file, &s);
                // BUG-016: 모델 드롭다운 변경 시 상단 연결 상태 칩에도 새 모델명을 즉시 반영한다.
                if s["type"] == "modelSelected" {
                    if let Some(m) = s["model"].as_str().filter(|v| !v.trim().is_empty()) {
                        let _ = eval_call(
                            &proxy_w,
                            "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.updateConnectionStatus",
                            &serde_json::json!({ "model": m }),
                        );
                    }
                }
            }
            // Phase 4-1: 원본 메시지 계약으로 디스패처 교체.
            // 인라인 재구현이 지어낸 메시지(settings:get/save/export, session, attach)를
            // 원본 이름(openSettings, exportSettings, requestSessionList, loadSession, promptWithFile)으로 교체.

            // 원본: openSettings — Desktop 은 자체 설정 모달을 띄운다.
            let open_settings = {
                let mut q = ctx_w.ipc.lock().unwrap();
                let hit = q.iter().any(|m| m["type"] == "openSettings");
                if hit {
                    q.retain(|m| m["type"] != "openSettings");
                }
                hit
            };
            if open_settings {
                let _ = eval_call(
                    &proxy_w,
                    "window.__connectDesktop && window.__connectDesktop.openSettings",
                    &settings_view(&ctx_w.config_file, &ctx_w.workspace),
                );
            }

            // 원본: exportSettings — 설정 내보내기.
            let export_reqs: Vec<Value> = {
                let mut q = ctx_w.ipc.lock().unwrap();
                let found: Vec<Value> = q
                    .iter()
                    .filter(|m| m["type"] == "exportSettings")
                    .cloned()
                    .collect();
                q.retain(|m| m["type"] != "exportSettings");
                found
            };
            for e in export_reqs {
                // 원본 메뉴는 경로 없이 보낸다(VS Code 는 저장 대화상자를 띄운다). 데스크톱은
                // 내려받기 폴더에 쓰고 **어디에 썼는지** 알린다.
                let dest = match e["path"].as_str().map(str::trim).filter(|p| !p.is_empty()) {
                    Some(p) => std::path::PathBuf::from(p),
                    None => export_dir().join(format!("connect-code-settings-{}.json", connect_engine::session::epoch_secs())),
                };
                let note = match export_settings(&ctx_w.config_file, &dest.to_string_lossy()) {
                    Ok(()) => notice(&format!("설정을 내보냈습니다: {}", dest.display()), "설정", "info"),
                    Err(err) => notice(&format!("설정을 내보내지 못했습니다: {err}"), "설정", "warning"),
                };
                let _ = eval_message(&proxy_w, &note);
            }

            // Desktop 설정 편집 화면의 저장.
            for m in take_messages(&ctx_w.ipc, &["desktop:saveSettings"]) {
                let (applied, rejected) = save_settings(&ctx_w.config_file, &ctx_w.workspace, &m);
                sync_engine_ui_language(&ctx_w.config_file);
                if applied.iter().any(|k| k == "workspace") {
                    if let Some(new_ws) = read_config_json(&ctx_w.config_file)["workspace"]
                        .as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(String::from)
                    {
                        if new_ws != ctx_w.workspace {
                            shutdown_warm_engine(&ctx_w.workspace, &ctx_w.engine, &ctx_w.engine_busy);
                            clear_pending_draft(&ctx_w.workspace);
                            ctx_w.workspace = new_ws.clone();
                            *ctx_w.workspace_shared.lock().unwrap() = new_ws;
                            sync_api_key_secret(&ctx_w.config_file, &ctx_w.workspace);
                            let st = connect_engine::config::Settings::load(&Some(std::path::PathBuf::from(&ctx_w.config_file))).ok();
                            let am_cfg = connect_engine::agent_manager::load_agents_config(
                                std::path::Path::new(&ctx_w.workspace),
                                st.as_ref(),
                            );
                            let _ = sync_local_a2a_server(&ctx_w.local_a2a, &am_cfg, &ctx_w.workspace);
                            let _ = proxy_w.send_event(Cmd::SetTitle(format!("Connect Code — {}", ctx_w.workspace)));
                            let _ = eval_call(
                                &proxy_w,
                                "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.updateUndoStatus",
                                &diff_undo::undo_status_view(&ctx_w.workspace),
                            );
                            let _ = eval_message(&proxy_w, &serde_json::json!({ "type": "clearChat" }));
                            let restored = restored_messages(&ctx_w.workspace);
                            maybe_notify_corrupt_session(&ctx_w.workspace, &proxy_w);
                            let _ = eval_message(&proxy_w, &make_restore_messages(&ctx_w.workspace, restored));
                        }
                    }
                }
                // UI 표시 전용 키(language, outputVisibility.*) 이외의 런타임/연결/키 설정 변경 시 웜 데몬 재기동 (BUG-024).
                let needs_engine_reload = applied.iter().any(|k| {
                    k != "language" && !k.starts_with("outputVisibility.") && k != "workspace"
                });
                if needs_engine_reload && !engine_is_generating(&ctx_w) {
                    shutdown_warm_engine(&ctx_w.workspace, &ctx_w.engine, &ctx_w.engine_busy);
                }
                let _ = eval_call(
                    &proxy_w,
                    "window.__connectDesktop && window.__connectDesktop.settingsSaved",
                    &serde_json::json!({ "applied": applied, "rejected": rejected }),
                );
                // UI 언어가 바뀌면 재시작 없이 화면 문구를 새 언어로 다시 받는다 (`i18n:get` → `i18n:update`).
                if applied.iter().any(|k| k == "language") {
                    let _ = eval_call(
                        &proxy_w,
                        "(function (l) { if (l) { window.__connectLocale = l; } else { delete window.__connectLocale; } if (window.ConnectMessaging) { window.ConnectMessaging.post('i18n:get'); } })",
                        &configured_ui_locale(&ctx_w.config_file).map(Value::from).unwrap_or(Value::Null),
                    );
                }
                // 출력 표시 옵션을 즉시 반영하고, 헤더(모드 · 모델)와 좌측 파일 탐색기 갱신은 백그라운드로 오프로드해 IPC 워커 블로킹을 막는다.
                let _ = eval_message(&proxy_w, &output_visibility_message(&ctx_w.config_file));
                let ctx_save = ctx_w.clone();
                let proxy_save = proxy_w.clone();
                thread::spawn(move || {
                    send_header(&ctx_save, &proxy_save);
                    send_workspace_tree(&ctx_save, &proxy_save);
                });
            }

            // 웹뷰의 i18n:get 요청 응답 (언어 변경 직후 즉시 새 번들 · 로캘 전달).
            for _ in take_messages(&ctx_w.ipc, &["i18n:get"]) {
                if let Ok(st) = connect_engine::config::Settings::load(&Some(std::path::PathBuf::from(&ctx_w.config_file))) {
                    let loc = configured_ui_locale(&ctx_w.config_file).unwrap_or("ko-KR").to_string();
                    let _ = eval_message(&proxy_w, &desktop_i18n_message(&st, &Some(loc)));
                }
            }

            // 원본: importSettings — JSON 파일/붙여넣기 가져오기 모달 열기.
            for _ in take_messages(&ctx_w.ipc, &["importSettings"]) {
                let _ = eval_call(
                    &proxy_w,
                    "window.__connectDesktop && window.__connectDesktop.openImportSettings",
                    &serde_json::json!({}),
                );
            }

            // Desktop 설정 가져오기 제출 처리.
            for m in take_messages(&ctx_w.ipc, &["desktop:importSettings"]) {
                let raw = m["content"].as_str().unwrap_or("");
                match import_settings_json(&ctx_w.config_file, &ctx_w.workspace, raw) {
                    Ok((applied, rejected)) => {
                        let _ = eval_call(
                            &proxy_w,
                            "window.__connectDesktop && window.__connectDesktop.settingsSaved",
                            &serde_json::json!({ "applied": applied, "rejected": rejected }),
                        );
                        send_header(&ctx_w, &proxy_w);
                        let _ = eval_message(&proxy_w, &output_visibility_message(&ctx_w.config_file));
                        let _ = eval_message(
                            &proxy_w,
                            &notice(&format!("설정을 가져왔습니다 ({}개 항목 적용).", applied.len()), "설정", "info"),
                        );
                    }
                    Err(err) => {
                        let _ = eval_call(
                            &proxy_w,
                            "window.__connectDesktop && window.__connectDesktop.settingsSaved",
                            &serde_json::json!({ "applied": [], "rejected": [err] }),
                        );
                    }
                }
            }

            // 원본: regenerate — 특정 regenerationId 또는 마지막 사용자 프롬프트로 다시 생성.
            for m in take_messages(&ctx_w.ipc, &["regenerate"]) {
                if engine_is_generating(&ctx_w) {
                    let _ = eval_message(&proxy_w, &notice("실행 중에는 다시 생성할 수 없습니다. 먼저 중지하세요.", "다시 생성", "warning"));
                } else {
                    let by_id = m["regenerationId"]
                        .as_str()
                        .and_then(|id| ctx_w.regen_prompts.lock().unwrap().get(id).cloned());
                    if let Some(target_p) = by_id.or_else(|| last_user_prompt(&ctx_w.workspace)) {
                        ctx_w.ipc.lock().unwrap().push(serde_json::json!({ "type": "prompt", "value": target_p }));
                    } else {
                        let _ = eval_message(&proxy_w, &notice("다시 생성할 이전 질문이 없습니다.", "다시 생성", "info"));
                    }
                }
            }

            // 원본: continueRun — 중단된 실행 이어가기.
            for _ in take_messages(&ctx_w.ipc, &["continueRun"]) {
                ctx_w.ipc.lock().unwrap().push(serde_json::json!({ "type": "prompt", "value": "계속해 주세요" }));
            }

            // 원본: renameSession — 세션 선택기 ✎ 대화 이름 바꾸기 (`ui-session rename <id> b64:<title>`).
            for m in take_messages(&ctx_w.ipc, &["renameSession"]) {
                let id = m["sessionId"].as_str().or(m["id"].as_str()).unwrap_or("").trim();
                let title = m["title"].as_str().unwrap_or("");
                if !id.is_empty() {
                    for msg in run_session_rename(&ctx_w.engine_bin, &ctx_w.workspace, id, title) {
                        let _ = eval_message(&proxy_w, &msg);
                    }
                }
            }

            // 원본: selectSecondBrainFolder — Second Brain 통합 노트 브라우저 모달(C-3).
            for _ in take_messages(&ctx_w.ipc, &["selectSecondBrainFolder"]) {
                let _ = eval_call(
                    &proxy_w,
                    "window.__connectDesktop && window.__connectDesktop.openSecondBrain",
                    &mcp_brain::brain_notes_view(&ctx_w.config_file, &ctx_w.workspace, ""),
                );
            }
            for m in take_messages(&ctx_w.ipc, &["desktop:saveSecondBrain"]) {
                let path = m["path"].as_str().unwrap_or("").trim();
                match save_second_brain_path(&ctx_w.config_file, path) {
                    Ok(()) => {
                        let _ = eval_call(
                            &proxy_w,
                            "window.__connectDesktop && window.__connectDesktop.openSecondBrain",
                            &mcp_brain::brain_notes_view(&ctx_w.config_file, &ctx_w.workspace, ""),
                        );
                        let _ = eval_message(&proxy_w, &notice(&format!("Second Brain 폴더를 저장했습니다: {path}"), "Second Brain", "info"));
                    }
                    Err(err) => {
                        let _ = eval_call(
                            &proxy_w,
                            "window.__connectDesktop && window.__connectDesktop.settingsSaved",
                            &serde_json::json!({ "applied": [], "rejected": [err] }),
                        );
                    }
                }
            }

            // 원본: exportChat — 지금 대화를 파일로.
            for _ in take_messages(&ctx_w.ipc, &["exportChat"]) {
                let note = match export_chat(&ctx_w.workspace) {
                    Ok(Some(path)) => notice(&format!("대화를 내보냈습니다: {}", path.display()), "내보내기", "info"),
                    Ok(None) => notice("내보낼 대화가 없습니다.", "내보내기", "info"),
                    Err(err) => notice(&format!("대화를 내보내지 못했습니다: {err}"), "내보내기", "warning"),
                };
                let _ = eval_message(&proxy_w, &note);
            }

            // 원본: continuationResume — 끝을 못 본 실행을 이어 간다 (보통의 질문과 같은 길).
            for m in take_messages(&ctx_w.ipc, &["continuationResume"]) {
                let text = m["value"].as_str().unwrap_or("").trim().to_string();
                if !text.is_empty() {
                    ctx_w.ipc.lock().unwrap().push(serde_json::json!({ "type": "prompt", "value": text }));
                }
            }

            // 원본: requestSessionList — 세션 목록 요청.
            let request_session_list = {
                let mut q = ctx_w.ipc.lock().unwrap();
                let hit = q.iter().any(|m| m["type"] == "requestSessionList");
                if hit {
                    q.retain(|m| m["type"] != "requestSessionList");
                }
                hit
            };
            if request_session_list {
                for msg in run_session(&ctx_w.engine_bin, &ctx_w.workspace, "new", "", true) {
                    let _ = eval_message(&proxy_w, &msg);
                }
            }

            // 원본: loadSession — 세션 로드.
            let load_sessions: Vec<Value> = {
                let mut q = ctx_w.ipc.lock().unwrap();
                let found: Vec<Value> = q
                    .iter()
                    .filter(|m| m["type"] == "loadSession")
                    .cloned()
                    .collect();
                q.retain(|m| m["type"] != "loadSession");
                found
            };
            for s in load_sessions {
                // 원본 화면은 `sessionId` 로 보낸다 (`id` 는 과거 인라인 화면의 이름).
                let id = s["sessionId"].as_str().or(s["id"].as_str()).unwrap_or("");
                if engine_is_generating(&ctx_w) {
                    let _ = eval_message(&proxy_w, &notice("실행 중에는 대화를 바꿀 수 없습니다. 먼저 중지하세요.", "세션", "warning"));
                    continue;
                }
                shutdown_warm_engine(&ctx_w.workspace, &ctx_w.engine, &ctx_w.engine_busy);
                clear_pending_draft(&ctx_w.workspace);
                for msg in run_session(&ctx_w.engine_bin, &ctx_w.workspace, "load", id, false) {
                    let _ = eval_message(&proxy_w, &msg);
                }
            }

            // 원본: newChat — 새 대화.
            let new_chat = {
                let mut q = ctx_w.ipc.lock().unwrap();
                let hit = q.iter().any(|m| m["type"] == "newChat");
                if hit {
                    q.retain(|m| m["type"] != "newChat");
                }
                hit
            };
            if new_chat {
                if engine_is_generating(&ctx_w) {
                    let _ = eval_message(&proxy_w, &notice("실행 중에는 새 대화를 열 수 없습니다. 먼저 중지하세요.", "세션", "warning"));
                } else {
                    shutdown_warm_engine(&ctx_w.workspace, &ctx_w.engine, &ctx_w.engine_busy);
                    clear_pending_draft(&ctx_w.workspace);
                    for msg in run_session(&ctx_w.engine_bin, &ctx_w.workspace, "new", "", false) {
                        let _ = eval_message(&proxy_w, &msg);
                    }
                }
            }

            // 원본: promptWithFile — 파일 첨부와 함께 프롬프트.
            let prompt_with_file: Vec<Value> = {
                let mut q = ctx_w.ipc.lock().unwrap();
                let found: Vec<Value> = q
                    .iter()
                    .filter(|m| m["type"] == "promptWithFile")
                    .cloned()
                    .collect();
                q.retain(|m| m["type"] != "promptWithFile");
                found
            };
            for p in prompt_with_file {
                let raw_text = p["value"].as_str().unwrap_or("").to_string();
                let path = p["path"].as_str().unwrap_or("");
                let files_arr = p["files"].as_array().cloned().unwrap_or_default();
                let assembled_text = if !files_arr.is_empty() {
                    // 원본 웹뷰 📎 버튼/이미지 붙여넣기: `files: [{name, type, data}]` 를 `ui-attach` 로 조립.
                    attach_and_notify(&ctx_w, &proxy_w, &raw_text, &files_arr)
                } else {
                    if !path.is_empty() {
                        let _ = run_attach(&ctx_w.engine_bin, &ctx_w.workspace, path);
                    }
                    raw_text.clone()
                };
                if !assembled_text.trim().is_empty() || !path.is_empty() {
                    let prompt_id = p["promptId"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from);
                    let mode = connect_engine::control::normalize_prompt_mode(p["mode"].as_str().unwrap_or("queue"));
                    let display = if !raw_text.trim().is_empty() { raw_text.clone() } else { assembled_text.clone() };
                    if engine_is_generating(&ctx_w) {
                        enqueue_or_steer_running(&ctx_w, &proxy_w, &assembled_text, &display, mode, prompt_id);
                    } else {
                        dispatch_prompt_now(&ctx_w, &proxy_w, &assembled_text, prompt_id.as_deref(), "queue");
                        sync_pending_queue_ui(&ctx_w, &proxy_w);
                    }
                }
            }

            // 원본: queuePrompt — 실행 중 후속 명령어 처리(대기열 · 지금 반영 · 중단 후 바로 실행 · promptId 보존).
            let queue_prompts: Vec<Value> = {
                let mut q = ctx_w.ipc.lock().unwrap();
                let found: Vec<Value> = q
                    .iter()
                    .filter(|m| m["type"] == "queuePrompt")
                    .cloned()
                    .collect();
                q.retain(|m| m["type"] != "queuePrompt");
                found
            };
            for qp in queue_prompts {
                let raw_text = qp["value"].as_str().unwrap_or("").to_string();
                let files_arr = qp["files"].as_array().cloned().unwrap_or_default();
                let assembled = if !files_arr.is_empty() {
                    attach_and_notify(&ctx_w, &proxy_w, &raw_text, &files_arr)
                } else {
                    raw_text.clone()
                };
                if assembled.trim().is_empty() {
                    continue;
                }
                let prompt_id = qp["promptId"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from);
                let mode = connect_engine::control::normalize_prompt_mode(qp["mode"].as_str().unwrap_or("queue"));
                if connect_engine::control::is_stop_command(&raw_text) {
                    stop_current_and_return_queue(&ctx_w, &proxy_w);
                } else if engine_is_generating(&ctx_w) {
                    enqueue_or_steer_running(&ctx_w, &proxy_w, &assembled, &raw_text, mode, prompt_id);
                } else {
                    dispatch_prompt_now(&ctx_w, &proxy_w, &assembled, prompt_id.as_deref(), "queue");
                    sync_pending_queue_ui(&ctx_w, &proxy_w);
                }
            }

            // 사고 수준 선택 — 설정에 저장한다. 다음 요청부터 엔진이 읽는다 (BUG-602).
            // 저장하지 못해도 현재 값을 돌려줘 화면의 대기 표시를 푼다.
            for st in take_messages(&ctx_w.ipc, &["setThinkMode"]) {
                let mode = apply_think_mode(&ctx_w.config_file, st["mode"].as_str().unwrap_or(""));
                let _ = eval_message(
                    &proxy_w,
                    &serde_json::json!({
                        "type": "settingsChanged",
                        "thinkMode": desktop_think_mode_state(&mode),
                    }),
                );
            }

            // 원본: getModels — 모델 목록 요청.
            let get_models = {
                let mut q = ctx_w.ipc.lock().unwrap();
                let hit = q.iter().any(|m| m["type"] == "getModels");
                if hit {
                    q.retain(|m| m["type"] != "getModels");
                }
                hit
            };
            if get_models {
                // P3-3: webview `ready` 직후 `getModels` 가 연속 도착하거나 2초 내 중복 요청된 경우 재호출을 건너뛴다.
                let recently_fetched = ctx_w
                    .last_models_fetch_at
                    .lock()
                    .unwrap()
                    .map(|t| t.elapsed() < Duration::from_secs(2))
                    .unwrap_or(false);
                if !ready && !recently_fetched {
                    let (models, fetch_err) =
                        fetch_models_detailed(&ctx_w.engine_bin, &ctx_w.config_file, &ctx_w.workspace);
                    *ctx_w.last_models_fetch_at.lock().unwrap() = Some(std::time::Instant::now());
                    let selected = resolve_and_sync_model(&ctx_w.config_file, &models);
                    let _ = eval_message(&proxy_w, &connect_engine::webview_protocol::make_models_list(&models, &selected));
                    let profile = active_profile_object(&ctx_w.config_file);
                    let _ = eval_call(
                        &proxy_w,
                        "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.updateConnectionStatus",
                        &serde_json::json!({
                            "ok": !models.is_empty(),
                            "modelsCount": models.len(),
                            "model": selected,
                            "baseUrl": profile["baseUrl"].as_str().unwrap_or(""),
                            "activeProfile": profile["name"].as_str().unwrap_or(""),
                            "error": fetch_err,
                        }),
                    );
                }
            }

            // 원본: pickEngine / pickProfile — 서버 프로필 관리 모달 열기.
            for _ in take_messages(&ctx_w.ipc, &["pickEngine", "pickProfile"]) {
                let models = fetch_models(&ctx_w.engine_bin, &ctx_w.config_file, &ctx_w.workspace);
                let _ = resolve_and_sync_model(&ctx_w.config_file, &models);
                let mut pv = profiles_view(&ctx_w.config_file, &ctx_w.workspace);
                pv["availableModels"] = Value::Array(models.into_iter().map(Value::String).collect());
                let _ = eval_call(
                    &proxy_w,
                    "window.__connectDesktop && window.__connectDesktop.openProfiles",
                    &pv,
                );
            }
            for m in take_messages(&ctx_w.ipc, &["desktop:selectProfile"]) {
                if let Some(name) = m["name"].as_str() {
                    match select_profile(&ctx_w.config_file, name) {
                        Ok(()) => {
                            shutdown_warm_engine(&ctx_w.workspace, &ctx_w.engine, &ctx_w.engine_busy);
                            let models = send_header(&ctx_w, &proxy_w);
                            let mut pv = profiles_view(&ctx_w.config_file, &ctx_w.workspace);
                            pv["availableModels"] = Value::Array(models.into_iter().map(Value::String).collect());
                            let _ = eval_call(
                                &proxy_w,
                                "window.__connectDesktop && window.__connectDesktop.openProfiles",
                                &pv,
                            );
                            let _ = eval_message(&proxy_w, &notice(&format!("서버 프로필 '{name}'을(를) 적용했습니다."), "프로필", "info"));
                        }
                        Err(err) => {
                            let _ = eval_call(
                                &proxy_w,
                                "window.__connectDesktop && window.__connectDesktop.settingsSaved",
                                &serde_json::json!({ "applied": [], "rejected": [err] }),
                            );
                        }
                    }
                }
            }
            for m in take_messages(&ctx_w.ipc, &["desktop:updateProfile"]) {
                match update_profile(&ctx_w.config_file, &ctx_w.workspace, &m) {
                    Ok(name) => {
                        shutdown_warm_engine(&ctx_w.workspace, &ctx_w.engine, &ctx_w.engine_busy);
                        let models = send_header(&ctx_w, &proxy_w);
                        let mut pv = profiles_view(&ctx_w.config_file, &ctx_w.workspace);
                        pv["availableModels"] = Value::Array(models.into_iter().map(Value::String).collect());
                        let _ = eval_call(
                            &proxy_w,
                            "window.__connectDesktop && window.__connectDesktop.openProfiles",
                            &pv,
                        );
                        let _ = eval_message(&proxy_w, &notice(&format!("프로필 '{name}'을(를) 수정했습니다."), "프로필", "info"));
                    }
                    Err(err) => {
                        let _ = eval_call(
                            &proxy_w,
                            "window.__connectDesktop && window.__connectDesktop.settingsSaved",
                            &serde_json::json!({ "applied": [], "rejected": [err] }),
                        );
                    }
                }
            }
            for m in take_messages(&ctx_w.ipc, &["desktop:addProfile"]) {
                match add_profile(&ctx_w.config_file, &ctx_w.workspace, &m) {
                    Ok(name) => {
                        shutdown_warm_engine(&ctx_w.workspace, &ctx_w.engine, &ctx_w.engine_busy);
                        let models = send_header(&ctx_w, &proxy_w);
                        let mut pv = profiles_view(&ctx_w.config_file, &ctx_w.workspace);
                        pv["availableModels"] = Value::Array(models.into_iter().map(Value::String).collect());
                        let _ = eval_call(
                            &proxy_w,
                            "window.__connectDesktop && window.__connectDesktop.openProfiles",
                            &pv,
                        );
                        let _ = eval_message(&proxy_w, &notice(&format!("프로필 '{name}'을(를) 추가하고 전환했습니다."), "프로필", "info"));
                    }
                    Err(err) => {
                        let _ = eval_call(
                            &proxy_w,
                            "window.__connectDesktop && window.__connectDesktop.settingsSaved",
                            &serde_json::json!({ "applied": [], "rejected": [err] }),
                        );
                    }
                }
            }
            for m in take_messages(&ctx_w.ipc, &["desktop:deleteProfile"]) {
                if let Some(name) = m["name"].as_str() {
                    match delete_profile(&ctx_w.config_file, name) {
                        Ok(()) => {
                            shutdown_warm_engine(&ctx_w.workspace, &ctx_w.engine, &ctx_w.engine_busy);
                            let models = send_header(&ctx_w, &proxy_w);
                            let mut pv = profiles_view(&ctx_w.config_file, &ctx_w.workspace);
                            pv["availableModels"] = Value::Array(models.into_iter().map(Value::String).collect());
                            let _ = eval_call(
                                &proxy_w,
                                "window.__connectDesktop && window.__connectDesktop.openProfiles",
                                &pv,
                            );
                        }
                        Err(err) => {
                            let _ = eval_call(
                                &proxy_w,
                                "window.__connectDesktop && window.__connectDesktop.settingsSaved",
                                &serde_json::json!({ "applied": [], "rejected": [err] }),
                            );
                        }
                    }
                }
            }
            for m in take_messages(&ctx_w.ipc, &["desktop:testProfileConnection"]) {
                let res = test_profile_connection(
                    &ctx_w.engine_bin,
                    &ctx_w.config_file,
                    &ctx_w.workspace,
                    &m,
                );
                let _ = eval_call(
                    &proxy_w,
                    "window.__connectDesktop && window.__connectDesktop.profileConnectionResult",
                    &res,
                );
            }

            // 원본: manageSkills — 스킬 경로 추가/제거 및 로드된 스킬 목록 모달.
            for _ in take_messages(&ctx_w.ipc, &["manageSkills"]) {
                let cfg_clone = ctx_w.config_file.clone();
                let ws_clone = ctx_w.workspace.clone();
                let px_clone = proxy_w.clone();
                thread::spawn(move || {
                    let payload = skills_view(&cfg_clone, &ws_clone);
                    let _ = eval_call(
                        &px_clone,
                        "window.__connectDesktop && window.__connectDesktop.openSkills",
                        &payload,
                    );
                });
            }
            for m in take_messages(&ctx_w.ipc, &["desktop:addSkillPath"]) {
                let sp = m["path"].as_str().unwrap_or("").trim();
                match add_skill_path(&ctx_w.config_file, sp) {
                    Ok(()) => {
                        let _ = eval_call(
                            &proxy_w,
                            "window.__connectDesktop && window.__connectDesktop.openSkills",
                            &skills_view(&ctx_w.config_file, &ctx_w.workspace),
                        );
                    }
                    Err(err) => {
                        let _ = eval_call(
                            &proxy_w,
                            "window.__connectDesktop && window.__connectDesktop.settingsSaved",
                            &serde_json::json!({ "applied": [], "rejected": [err] }),
                        );
                    }
                }
            }
            for m in take_messages(&ctx_w.ipc, &["desktop:removeSkillPath"]) {
                if let Some(sp) = m["path"].as_str() {
                    let _ = remove_skill_path(&ctx_w.config_file, sp);
                    let _ = eval_call(
                        &proxy_w,
                        "window.__connectDesktop && window.__connectDesktop.openSkills",
                        &skills_view(&ctx_w.config_file, &ctx_w.workspace),
                    );
                }
            }
            for m in take_messages(&ctx_w.ipc, &["desktop:updateSkillPath"]) {
                let old_p = m["oldPath"].as_str().unwrap_or("").trim();
                let new_p = m["newPath"].as_str().unwrap_or("").trim();
                match update_skill_path(&ctx_w.config_file, old_p, new_p) {
                    Ok(()) => {
                        let _ = eval_call(
                            &proxy_w,
                            "window.__connectDesktop && window.__connectDesktop.openSkills",
                            &skills_view(&ctx_w.config_file, &ctx_w.workspace),
                        );
                    }
                    Err(err) => {
                        let _ = eval_call(
                            &proxy_w,
                            "window.__connectDesktop && window.__connectDesktop.settingsSaved",
                            &serde_json::json!({ "applied": [], "rejected": [err] }),
                        );
                    }
                }
            }
            for m in take_messages(&ctx_w.ipc, &["desktop:toggleSkill"]) {
                let name = m["name"].as_str().unwrap_or("").trim();
                let enabled = m["enabled"].as_bool().unwrap_or(true);
                if !name.is_empty() {
                    let _ = set_skill_enabled(&ctx_w.config_file, name, enabled);
                    let _ = eval_call(
                        &proxy_w,
                        "window.__connectDesktop && window.__connectDesktop.openSkills",
                        &skills_view(&ctx_w.config_file, &ctx_w.workspace),
                    );
                }
            }
            for m in take_messages(&ctx_w.ipc, &["desktop:setAllSkillsEnabled"]) {
                let enabled = m["enabled"].as_bool().unwrap_or(true);
                let _ = set_all_skills_enabled(&ctx_w.config_file, &ctx_w.workspace, enabled);
                let _ = eval_call(
                    &proxy_w,
                    "window.__connectDesktop && window.__connectDesktop.openSkills",
                    &skills_view(&ctx_w.config_file, &ctx_w.workspace),
                );
            }
            for m in take_messages(&ctx_w.ipc, &["desktop:createSkill"]) {
                match create_skill(&ctx_w.workspace, &m) {
                    Ok(name) => {
                        let _ = eval_call(
                            &proxy_w,
                            "window.__connectDesktop && window.__connectDesktop.openSkills",
                            &skills_view(&ctx_w.config_file, &ctx_w.workspace),
                        );
                        let _ = eval_message(&proxy_w, &notice(&format!("스킬 '{name}'을(를) 생성했습니다."), "스킬", "info"));
                    }
                    Err(err) => {
                        let _ = eval_call(
                            &proxy_w,
                            "window.__connectDesktop && window.__connectDesktop.settingsSaved",
                            &serde_json::json!({ "applied": [], "rejected": [err] }),
                        );
                    }
                }
            }
            for m in take_messages(&ctx_w.ipc, &["desktop:updateSkill"]) {
                match update_skill(&ctx_w.config_file, &m) {
                    Ok(name) => {
                        let _ = eval_call(
                            &proxy_w,
                            "window.__connectDesktop && window.__connectDesktop.openSkills",
                            &skills_view(&ctx_w.config_file, &ctx_w.workspace),
                        );
                        let _ = eval_message(&proxy_w, &notice(&format!("스킬 '{name}'을(를) 수정했습니다."), "스킬", "info"));
                    }
                    Err(err) => {
                        let _ = eval_call(
                            &proxy_w,
                            "window.__connectDesktop && window.__connectDesktop.settingsSaved",
                            &serde_json::json!({ "applied": [], "rejected": [err] }),
                        );
                    }
                }
            }

            // 좌측 작업 폴더 & 파일 탐색기 패널 IPC 처리.
            if !take_messages(&ctx_w.ipc, &["desktop:pickWorkspaceFolder"]).is_empty() {
                if let Some(picked) = pick_folder_dialog(&ctx_w.workspace) {
                    if let Ok(new_ws) = switch_workspace(&ctx_w.config_file, &picked) {
                        shutdown_warm_engine(&ctx_w.workspace, &ctx_w.engine, &ctx_w.engine_busy);
                        clear_pending_draft(&ctx_w.workspace);
                        ctx_w.workspace = new_ws.clone();
                        *ctx_w.workspace_shared.lock().unwrap() = new_ws;
                        sync_api_key_secret(&ctx_w.config_file, &ctx_w.workspace);
                        let _ = proxy_w.send_event(Cmd::SetTitle(format!("Connect Code — {}", ctx_w.workspace)));
                        send_workspace_tree(&ctx_w, &proxy_w);
                        send_header(&ctx_w, &proxy_w);
                        let _ = eval_call(
                            &proxy_w,
                            "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.updateUndoStatus",
                            &diff_undo::undo_status_view(&ctx_w.workspace),
                        );
                        for msg in run_session(&ctx_w.engine_bin, &ctx_w.workspace, "new", "", true) {
                            let _ = eval_message(&proxy_w, &msg);
                        }
                        let _ = eval_message(&proxy_w, &serde_json::json!({ "type": "clearChat" }));
                        let restored = restored_messages(&ctx_w.workspace);
                        maybe_notify_corrupt_session(&ctx_w.workspace, &proxy_w);
                        let _ = eval_message(
                            &proxy_w,
                            &make_restore_messages(&ctx_w.workspace, restored),
                        );
                        let _ = eval_message(
                            &proxy_w,
                            &notice(&format!("작업 폴더를 변경했습니다: {}", ctx_w.workspace), "작업 폴더", "info"),
                        );
                    }
                }
            }
            for m in take_messages(&ctx_w.ipc, &["desktop:setWorkspaceFolder"]) {
                let target = m["path"].as_str().unwrap_or("").trim();
                if !target.is_empty() {
                    match switch_workspace(&ctx_w.config_file, target) {
                        Ok(new_ws) => {
                            shutdown_warm_engine(&ctx_w.workspace, &ctx_w.engine, &ctx_w.engine_busy);
                            clear_pending_draft(&ctx_w.workspace);
                            ctx_w.workspace = new_ws.clone();
                            *ctx_w.workspace_shared.lock().unwrap() = new_ws;
                            sync_api_key_secret(&ctx_w.config_file, &ctx_w.workspace);
                            let _ = proxy_w.send_event(Cmd::SetTitle(format!("Connect Code — {}", ctx_w.workspace)));
                            send_workspace_tree(&ctx_w, &proxy_w);
                            send_header(&ctx_w, &proxy_w);
                            let _ = eval_call(
                                &proxy_w,
                                "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.updateUndoStatus",
                                &diff_undo::undo_status_view(&ctx_w.workspace),
                            );
                            for msg in run_session(&ctx_w.engine_bin, &ctx_w.workspace, "new", "", true) {
                                let _ = eval_message(&proxy_w, &msg);
                            }
                            let _ = eval_message(&proxy_w, &serde_json::json!({ "type": "clearChat" }));
                            let restored = restored_messages(&ctx_w.workspace);
                            maybe_notify_corrupt_session(&ctx_w.workspace, &proxy_w);
                            let _ = eval_message(
                                &proxy_w,
                                &make_restore_messages(&ctx_w.workspace, restored),
                            );
                            let _ = eval_message(
                                &proxy_w,
                                &notice(&format!("작업 폴더를 변경했습니다: {}", ctx_w.workspace), "작업 폴더", "info"),
                            );
                        }
                        Err(err) => {
                            let _ = eval_message(&proxy_w, &notice(&err, "작업 폴더", "warning"));
                        }
                    }
                }
            }
            for m in take_messages(&ctx_w.ipc, &["desktop:previewFile"]) {
                let path = m["path"].as_str().unwrap_or("").trim();
                if !path.is_empty() {
                    let mut preview = read_file_preview(&ctx_w.workspace, path);
                    // 우클릭 메뉴의 "편집" 으로 열었으면 화면이 바로 편집 모드로 들어간다.
                    preview["startEdit"] = Value::Bool(m["edit"].as_bool().unwrap_or(false));
                    let _ = eval_call(
                        &proxy_w,
                        "window.__connectDesktop && window.__connectDesktop.showFilePreview",
                        &preview,
                    );
                }
            }
            // 사이드바 편집기 저장 — 작업 폴더 안의 파일만, 연 뒤 바뀌었으면 덮어쓰기 전에 묻는다.
            for m in take_messages(&ctx_w.ipc, &["desktop:saveFile"]) {
                let path = m["path"].as_str().unwrap_or("").trim().to_string();
                let content = m["content"].as_str().unwrap_or("");
                let expected = m["mtimeMs"].as_u64();
                let force = m["force"].as_bool().unwrap_or(false);
                let payload = match save_workspace_file(&ctx_w.workspace, &path, content, expected, force) {
                    Ok(v) => v,
                    Err(err) => serde_json::json!({ "ok": false, "path": path, "error": err }),
                };
                let saved = payload["ok"] == true;
                let _ = eval_call(
                    &proxy_w,
                    "window.__connectDesktop && window.__connectDesktop.fileSaved",
                    &payload,
                );
                if saved {
                    send_workspace_tree(&ctx_w, &proxy_w);
                }
            }

            // ── Phase A~D 확장 IPC 핸들러 ──────────────────────────────────────
            // A-3: 세션 삭제 · 고정 · 검색
            for m in take_messages(&ctx_w.ipc, &["desktop:deleteSession"]) {
                let id = m["sessionId"].as_str().unwrap_or("").trim();
                if !id.is_empty() {
                    if engine_is_generating(&ctx_w) {
                        let _ = eval_message(&proxy_w, &notice("실행 중에는 세션을 삭제할 수 없습니다.", "세션", "warning"));
                    } else {
                        let sf = desktop_session_file(&ctx_w.workspace);
                        let was_active = connect_engine::session::active_conversation_id(&sf).as_deref() == Some(id);
                        if connect_engine::session::delete_conversation(&sf, id).unwrap_or(false) {
                            if was_active {
                                shutdown_warm_engine(&ctx_w.workspace, &ctx_w.engine, &ctx_w.engine_busy);
                                let _ = eval_message(&proxy_w, &serde_json::json!({ "type": "clearChat" }));
                                let restored = restored_messages(&ctx_w.workspace);
                                let _ = eval_message(&proxy_w, &make_restore_messages(&ctx_w.workspace, restored));
                            }
                            let list = connect_engine::session::list_conversations(&sf);
                            let _ = eval_message(&proxy_w, &serde_json::json!({ "type": "sessionList", "sessions": list, "renameSupported": true }));
                        }
                    }
                }
            }
            for m in take_messages(&ctx_w.ipc, &["desktop:togglePinSession"]) {
                let id = m["sessionId"].as_str().unwrap_or("").trim();
                if !id.is_empty() {
                    let sf = desktop_session_file(&ctx_w.workspace);
                    if connect_engine::session::toggle_pin_conversation(&sf, id).ok().flatten().is_some() {
                        let list = connect_engine::session::list_conversations(&sf);
                        let _ = eval_message(&proxy_w, &serde_json::json!({ "type": "sessionList", "sessions": list, "renameSupported": true }));
                    }
                }
            }
            for m in take_messages(&ctx_w.ipc, &["desktop:searchSessions"]) {
                let q = m["query"].as_str().unwrap_or("");
                let sf = desktop_session_file(&ctx_w.workspace);
                let hits = connect_engine::session::search_conversations(&sf, q);
                let _ = eval_call(
                    &proxy_w,
                    "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.onSessionSearchResults",
                    &Value::Array(hits),
                );
            }

            // A-4: 테마 · 레이아웃 UI 상태 영속화
            for m in take_messages(&ctx_w.ipc, &["desktop:saveUiState"]) {
                let _ = diff_undo::save_ui_state(&ctx_w.config_file, &m);
            }

            // B-1: Undo/Redo & 시각적 Diff 브라우저
            if !take_messages(&ctx_w.ipc, &["desktop:getUndoStatus"]).is_empty() {
                let _ = eval_call(
                    &proxy_w,
                    "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.updateUndoStatus",
                    &diff_undo::undo_status_view(&ctx_w.workspace),
                );
            }
            for m in take_messages(&ctx_w.ipc, &["desktop:getUndoDiff"]) {
                let cp_id = m["checkpointId"].as_str().unwrap_or("");
                let _ = eval_call(
                    &proxy_w,
                    "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.updateUndoStatus",
                    &diff_undo::undo_status_view(&ctx_w.workspace),
                );
                let _ = eval_call(
                    &proxy_w,
                    "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.openDiffModal",
                    &diff_undo::undo_diff_view(&ctx_w.workspace, cp_id),
                );
            }
            for m in take_messages(&ctx_w.ipc, &["desktop:runUndo", "desktop:runRedo"]) {
                let redo = m["type"] == "desktop:runRedo";
                let keep_diff_open = m["keepDiffOpen"].as_bool() == Some(true);
                let cp_id = m["checkpointId"].as_str();
                let force = m["force"].as_bool() == Some(true);
                let skip = m["skip"].as_bool() == Some(true);
                let res = diff_undo::run_undo_action_with_options(
                    &ctx_w.workspace,
                    redo,
                    cp_id,
                    force,
                    skip,
                );
                let _ = eval_call(
                    &proxy_w,
                    "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.updateUndoStatus",
                    &res["status"],
                );
                let blocked = res["blocked"] == true;
                if keep_diff_open || blocked {
                    let target_cp = res["checkpointId"]
                        .as_str()
                        .or(cp_id)
                        .unwrap_or("");
                    let mut diff = diff_undo::undo_diff_view(&ctx_w.workspace, target_cp);
                    if blocked {
                        diff["blockedInfo"] = res.clone();
                    } else if keep_diff_open {
                        // 결과 안내가 창 뒤 채팅에만 남지 않게 Diff 창에도 싣는다 (N-04).
                        diff["actionMessage"] = res["message"].clone();
                    }
                    let _ = eval_call(
                        &proxy_w,
                        "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.openDiffModal",
                        &diff,
                    );
                }
                let msg = res["message"].as_str().unwrap_or("");
                let lvl = if res["ok"] == true { "info" } else { "warning" };
                let _ = eval_message(&proxy_w, &notice(msg, if redo { "Redo" } else { "Undo" }, lvl));
                send_workspace_tree(&ctx_w, &proxy_w);
            }

            // B-2: 파일 탐색기 CRUD · OS 탐색기 열기 · 전체 텍스트 검색
            for m in take_messages(&ctx_w.ipc, &["desktop:createFile"]) {
                let p = m["path"].as_str().unwrap_or("");
                match workspace_ops::create_workspace_file(&ctx_w.workspace, p, "") {
                    Ok(v) => {
                        send_workspace_tree(&ctx_w, &proxy_w);
                        if m["openAfter"].as_bool().unwrap_or(true) {
                            if let Some(fp) = v["path"].as_str() {
                                let mut preview = read_file_preview(&ctx_w.workspace, fp);
                                preview["startEdit"] = Value::Bool(true);
                                let _ = eval_call(
                                    &proxy_w,
                                    "window.__connectDesktop && window.__connectDesktop.showFilePreview",
                                    &preview,
                                );
                            }
                        }
                    }
                    Err(e) => { let _ = eval_message(&proxy_w, &notice(&e, "새 파일", "warning")); }
                }
            }
            for m in take_messages(&ctx_w.ipc, &["desktop:createDir"]) {
                let p = m["path"].as_str().unwrap_or("");
                match workspace_ops::create_workspace_dir(&ctx_w.workspace, p) {
                    Ok(_) => send_workspace_tree(&ctx_w, &proxy_w),
                    Err(e) => { let _ = eval_message(&proxy_w, &notice(&e, "새 폴더", "warning")); }
                }
            }
            for m in take_messages(&ctx_w.ipc, &["desktop:renameEntry"]) {
                let p = m["path"].as_str().unwrap_or("");
                let next = m["newName"].as_str().unwrap_or("");
                match workspace_ops::rename_workspace_entry(&ctx_w.workspace, p, next) {
                    Ok(_) => send_workspace_tree(&ctx_w, &proxy_w),
                    Err(e) => { let _ = eval_message(&proxy_w, &notice(&e, "이름 변경", "warning")); }
                }
            }
            for m in take_messages(&ctx_w.ipc, &["desktop:deleteEntry"]) {
                let p = m["path"].as_str().unwrap_or("");
                match workspace_ops::delete_workspace_entry(&ctx_w.workspace, p) {
                    Ok(_) => send_workspace_tree(&ctx_w, &proxy_w),
                    Err(e) => { let _ = eval_message(&proxy_w, &notice(&e, "삭제", "warning")); }
                }
            }
            for m in take_messages(&ctx_w.ipc, &["desktop:revealInExplorer"]) {
                let p = m["path"].as_str().unwrap_or("");
                if let Err(e) = workspace_ops::reveal_in_os_explorer(&ctx_w.workspace, p) {
                    let _ = eval_message(&proxy_w, &notice(&e, "탐색기", "warning"));
                }
            }
            for m in take_messages(&ctx_w.ipc, &["desktop:searchWorkspace"]) {
                let q = m["query"].as_str().unwrap_or("").to_string();
                let rx = m["regex"].as_bool().unwrap_or(false);
                let cs = m["caseSensitive"].as_bool().unwrap_or(false);
                let ws_clone = ctx_w.workspace.clone();
                let px_clone = proxy_w.clone();
                thread::spawn(move || {
                    let res = workspace_ops::search_in_workspace(&ws_clone, &q, rx, cs, 200);
                    let _ = eval_call(
                        &px_clone,
                        "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.onSearchWorkspaceResults",
                        &res,
                    );
                });
            }

            // B-4: 내장 실행 터미널(비동기 스레드) & 신뢰 규칙 관리
            for m in take_messages(&ctx_w.ipc, &["desktop:runTerminalCmd"]) {
                let cmd_str = m["command"].as_str().unwrap_or("").to_string();
                let ws_clone = ctx_w.workspace.clone();
                let px_clone = proxy_w.clone();
                let ctx_clone = ctx_w.clone();
                thread::spawn(move || {
                    let res = workspace_ops::run_terminal_command(&ws_clone, &cmd_str, 60);
                    let _ = eval_call(
                        &px_clone,
                        "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.onTerminalResult",
                        &res,
                    );
                    send_workspace_tree(&ctx_clone, &px_clone);
                });
            }
            if !take_messages(&ctx_w.ipc, &["desktop:getTrustRules"]).is_empty() {
                let _ = eval_call(
                    &proxy_w,
                    "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.openTrustRules",
                    &diff_undo::trust_rules_view(&ctx_w.workspace),
                );
            }
            for m in take_messages(&ctx_w.ipc, &["desktop:removeTrustRule"]) {
                let scope = m["scope"].as_str().unwrap_or("");
                let view = diff_undo::remove_trust_rule(&ctx_w.workspace, scope);
                let _ = eval_call(
                    &proxy_w,
                    "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.openTrustRules",
                    &view,
                );
            }
            if !take_messages(&ctx_w.ipc, &["desktop:clearTrustRules"]).is_empty() {
                let view = diff_undo::clear_trust_rules(&ctx_w.workspace);
                let _ = eval_call(
                    &proxy_w,
                    "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.openTrustRules",
                    &view,
                );
            }

            // B-5: 프롬프트 라이브러리
            if !take_messages(&ctx_w.ipc, &["desktop:getPromptLibrary"]).is_empty() {
                let _ = eval_call(
                    &proxy_w,
                    "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.setPromptLibrary",
                    &diff_undo::prompt_library_view(&ctx_w.config_file),
                );
            }
            for m in take_messages(&ctx_w.ipc, &["desktop:savePromptLibrary"]) {
                if let Ok(view) = diff_undo::save_prompt_library(&ctx_w.config_file, &m["items"]) {
                    let _ = eval_call(
                        &proxy_w,
                        "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.setPromptLibrary",
                        &view,
                    );
                }
            }

            // C-1: MCP 서버 대시보드
            if !take_messages(&ctx_w.ipc, &["desktop:getMcpView"]).is_empty() {
                let _ = eval_call(
                    &proxy_w,
                    "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.openMcpDashboard",
                    &mcp_brain::mcp_view_with_workspace(&ctx_w.config_file, Some(&ctx_w.workspace)),
                );
            }
            for m in take_messages(&ctx_w.ipc, &["desktop:saveMcpServer"]) {
                match mcp_brain::mcp_save_server(&ctx_w.config_file, &m) {
                    Ok(view) => {
                        shutdown_warm_engine(&ctx_w.workspace, &ctx_w.engine, &ctx_w.engine_busy);
                        let _ = eval_call(
                            &proxy_w,
                            "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.openMcpDashboard",
                            &view,
                        );
                    }
                    Err(e) => {
                        let _ = eval_call(
                            &proxy_w,
                            "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.onMcpSaveError",
                            &serde_json::json!({ "error": e }),
                        );
                        let _ = eval_message(&proxy_w, &notice(&e, "MCP", "warning"));
                    }
                }
            }
            for m in take_messages(&ctx_w.ipc, &["desktop:toggleMcpServer"]) {
                let nm = m["name"].as_str().unwrap_or("");
                let en = m["enabled"].as_bool().unwrap_or(true);
                if let Ok(view) = mcp_brain::mcp_toggle_server(&ctx_w.config_file, nm, en) {
                    shutdown_warm_engine(&ctx_w.workspace, &ctx_w.engine, &ctx_w.engine_busy);
                    let _ = eval_call(
                        &proxy_w,
                        "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.openMcpDashboard",
                        &view,
                    );
                }
            }
            for m in take_messages(&ctx_w.ipc, &["desktop:setMcpEnabled"]) {
                let en = m["enabled"].as_bool().unwrap_or(true);
                if let Ok(view) = mcp_brain::mcp_set_global_enabled(&ctx_w.config_file, en) {
                    shutdown_warm_engine(&ctx_w.workspace, &ctx_w.engine, &ctx_w.engine_busy);
                    let _ = eval_call(
                        &proxy_w,
                        "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.openMcpDashboard",
                        &view,
                    );
                }
            }
            for m in take_messages(&ctx_w.ipc, &["desktop:deleteMcpServer"]) {
                let nm = m["name"].as_str().unwrap_or("");
                if let Ok(view) = mcp_brain::mcp_delete_server(&ctx_w.config_file, nm) {
                    shutdown_warm_engine(&ctx_w.workspace, &ctx_w.engine, &ctx_w.engine_busy);
                    let _ = eval_call(
                        &proxy_w,
                        "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.openMcpDashboard",
                        &view,
                    );
                }
            }
            for m in take_messages(&ctx_w.ipc, &["desktop:testMcpServer"]) {
                let nm = m["name"].as_str().unwrap_or("").to_string();
                let cfg_clone = ctx_w.config_file.clone();
                let ws_clone = ctx_w.workspace.clone();
                let px_clone = proxy_w.clone();
                thread::spawn(move || {
                    let res = mcp_brain::mcp_test_server(&cfg_clone, &ws_clone, &nm);
                    let _ = eval_call(
                        &px_clone,
                        "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.onMcpTestResult",
                        &res,
                    );
                });
            }

            // C-3: Second Brain 노트 탐색 · 읽기 · 저장
            for m in take_messages(&ctx_w.ipc, &["desktop:getBrainNotes"]) {
                let q = m["query"].as_str().unwrap_or("");
                let view = mcp_brain::brain_notes_view(&ctx_w.config_file, &ctx_w.workspace, q);
                let _ = eval_call(
                    &proxy_w,
                    "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.onBrainNotesList",
                    &view,
                );
            }
            for m in take_messages(&ctx_w.ipc, &["desktop:readBrainNote"]) {
                let rel = m["relPath"].as_str().unwrap_or("");
                let res = match mcp_brain::brain_read_note(&ctx_w.config_file, &ctx_w.workspace, rel) {
                    Ok(v) => v,
                    Err(e) => serde_json::json!({ "ok": false, "error": e }),
                };
                let _ = eval_call(
                    &proxy_w,
                    "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.onBrainNoteRead",
                    &res,
                );
            }
            for m in take_messages(&ctx_w.ipc, &["desktop:saveBrainNote"]) {
                let rel = m["relPath"].as_str().unwrap_or("");
                let title = m["title"].as_str().unwrap_or("");
                let body = m["content"].as_str().unwrap_or("");
                match mcp_brain::brain_save_note(&ctx_w.config_file, &ctx_w.workspace, rel, title, body) {
                    Ok(saved) => {
                        let mut view = mcp_brain::brain_notes_view(&ctx_w.config_file, &ctx_w.workspace, "");
                        view["savedRelPath"] = saved["relPath"].clone();
                        let _ = eval_call(
                            &proxy_w,
                            "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.onBrainNotesList",
                            &view,
                        );
                    }
                    Err(e) => { let _ = eval_message(&proxy_w, &notice(&e, "Second Brain", "warning")); }
                }
            }

            // C-5: 실행 활동 이력 대시보드
            for m in take_messages(&ctx_w.ipc, &["desktop:getRunHistory"]) {
                let limit = m["limit"].as_u64().unwrap_or(40) as usize;
                let view = mcp_brain::run_history_view(&ctx_w.workspace, limit);
                let _ = eval_call(
                    &proxy_w,
                    "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.openRunHistory",
                    &view,
                );
            }

            // 멀티에이전트 관리 모드 IPC (agents_config.json · DPAPI SecretStore · 개별 서버 연결 테스트 · Skill 업로드 · MCP 매핑 · A2A 통신/검증)
            for _ in take_messages(&ctx_w.ipc, &["agentManager:get"]) {
                let ws_clone = ctx_w.workspace.clone();
                let cfg_clone = ctx_w.config_file.clone();
                let px_clone = proxy_w.clone();
                let a2a_clone = ctx_w.local_a2a.clone();
                thread::spawn(move || {
                    sync_engine_ui_language(&cfg_clone);
                    let ws_path = std::path::Path::new(&ws_clone);
                    let settings = connect_engine::config::Settings::load(&Some(std::path::PathBuf::from(&cfg_clone))).ok();
                    let (cfg, load_warning) =
                        connect_engine::agent_manager::load_agents_config_with_warning(ws_path, settings.as_ref());
                    let a2a_status = sync_local_a2a_server(&a2a_clone, &cfg, &ws_clone);
                    let skills = connect_engine::agent_manager::discover_available_skills(ws_path, settings.as_ref());
                    let conflicts = connect_engine::agent_manager::detect_vram_conflicts(&cfg);
                    let cfg_path = connect_engine::agent_manager::workspace_agents_config_path(ws_path);
                    let mcp_view = mcp_brain::mcp_view_with_workspace(&cfg_clone, Some(&ws_clone));
                    let agent_cards = connect_engine::agent_manager::build_all_agent_cards(&cfg);
                    let recent_a2a = connect_engine::a2a::read_recent_a2a_tasks(25);
                    let payload = serde_json::json!({
                        "ok": true,
                        "config": cfg,
                        "loadWarning": load_warning,
                        "localA2aServer": a2a_status,
                        "availableSkills": skills,
                        "availableMcpServers": mcp_view.get("servers").cloned().unwrap_or_else(|| serde_json::json!([])),
                        "vramConflicts": conflicts,
                        "agentCards": agent_cards,
                        "recentA2aTasks": recent_a2a,
                        "configPath": cfg_path.to_string_lossy(),
                    });
                    let _ = eval_call(
                        &px_clone,
                        "window.__connectAgentManagerUi && window.__connectAgentManagerUi.onConfigLoaded",
                        &payload,
                    );
                    let _ = eval_call(
                        &px_clone,
                        "window.__connectDesktopSettingsAgents && window.__connectDesktopSettingsAgents.onConfigLoaded",
                        &payload,
                    );
                });
            }
            for m in take_messages(&ctx_w.ipc, &["agentManager:save"]) {
                sync_engine_ui_language(&ctx_w.config_file);
                let ws_path = std::path::Path::new(&ctx_w.workspace);
                let res = match serde_json::from_value::<connect_engine::agent_manager::AgentsConfig>(m["config"].clone()) {
                    Ok(mut cfg) => match connect_engine::agent_manager::validate_agents_config(&cfg) {
                        Ok(()) => match connect_engine::agent_manager::save_agents_config(ws_path, &cfg) {
                            Ok(saved_path) => {
                                connect_engine::agent_manager::normalize_agents_config(&mut cfg);
                                let conflicts = connect_engine::agent_manager::detect_vram_conflicts(&cfg);
                                let agent_cards = connect_engine::agent_manager::build_all_agent_cards(&cfg);
                                let a2a_status = sync_local_a2a_server(&ctx_w.local_a2a, &cfg, &ctx_w.workspace);
                                serde_json::json!({
                                    "ok": true,
                                    "config": cfg,
                                    "localA2aServer": a2a_status,
                                    "vramConflicts": conflicts,
                                    "agentCards": agent_cards,
                                    "configPath": saved_path.to_string_lossy(),
                                })
                            }
                            Err(e) => serde_json::json!({ "ok": false, "message": e }),
                        },
                        Err(errs) => serde_json::json!({ "ok": false, "errors": errs, "message": errs.join(" | ") }),
                    },
                    Err(e) => serde_json::json!({ "ok": false, "message": format!("설정 형식 오류: {e}") }),
                };
                let _ = eval_call(
                    &proxy_w,
                    "window.__connectAgentManagerUi && window.__connectAgentManagerUi.onConfigSaved",
                    &res,
                );
                let _ = eval_call(
                    &proxy_w,
                    "window.__connectDesktopSettingsAgents && window.__connectDesktopSettingsAgents.onConfigSaved",
                    &res,
                );
            }
            for m in take_messages(&ctx_w.ipc, &["agentManager:saveSecret"]) {
                let ws_path = std::path::Path::new(&ctx_w.workspace);
                let agent_id = m["agentId"].as_str().unwrap_or("main_agent").to_string();
                let api_key = m["apiKey"].as_str().unwrap_or("");
                let res = match connect_engine::agent_manager::save_agent_secret(ws_path, &agent_id, api_key) {
                    Ok(api_key_ref) => serde_json::json!({ "ok": true, "agentId": agent_id, "apiKeyRef": api_key_ref }),
                    Err(e) => serde_json::json!({ "ok": false, "agentId": agent_id, "message": e }),
                };
                let _ = eval_call(
                    &proxy_w,
                    "window.__connectAgentManagerUi && window.__connectAgentManagerUi.onSecretSaved",
                    &res,
                );
                let _ = eval_call(
                    &proxy_w,
                    "window.__connectDesktopSettingsAgents && window.__connectDesktopSettingsAgents.onSecretSaved",
                    &res,
                );
            }
            for m in take_messages(&ctx_w.ipc, &["agentManager:testConnection"]) {
                let agent_id = m["agentId"].as_str().unwrap_or("main_agent").to_string();
                let req_seq = m.get("requestSeq").cloned().unwrap_or(Value::Null);
                let srv_val = m["server"].clone();
                let ws_str = ctx_w.workspace.clone();
                let eng_bin = ctx_w.engine_bin.clone();
                let proxy_t = proxy_w.clone();
                thread::spawn(move || {
                    let payload = run_engine_agent_manager_cmd(&eng_bin, &ws_str, "test", &srv_val);
                    let wrapped = serde_json::json!({
                        "agentId": agent_id,
                        "requestSeq": req_seq,
                        "ok": payload["ok"].as_bool().unwrap_or(false),
                        "result": payload.get("result").cloned().unwrap_or(payload),
                    });
                    let _ = eval_call(
                        &proxy_t,
                        "window.__connectAgentManagerUi && window.__connectAgentManagerUi.onTestConnectionResult",
                        &wrapped,
                    );
                });
            }
            for m in take_messages(&ctx_w.ipc, &["agentManager:importSkill"]) {
                let ws_path = std::path::Path::new(&ctx_w.workspace);
                let fname = m["fileName"].as_str().unwrap_or("SKILL.md");
                let content = m["content"].as_str().unwrap_or("");
                let res = match connect_engine::agent_manager::import_skill_markdown(ws_path, fname, content) {
                    Ok(skill) => serde_json::json!({ "ok": true, "skill": skill }),
                    Err(e) => serde_json::json!({ "ok": false, "message": e }),
                };
                let _ = eval_call(
                    &proxy_w,
                    "window.__connectAgentManagerUi && window.__connectAgentManagerUi.onSkillImported",
                    &res,
                );
            }
            for m in take_messages(&ctx_w.ipc, &["agentManager:discoverA2a"]) {
                let agent_id = m["agentId"].as_str().unwrap_or("main_orchestrator").to_string();
                let req_seq = m.get("requestSeq").cloned().unwrap_or(Value::Null);
                let ws_str = ctx_w.workspace.clone();
                let eng_bin = ctx_w.engine_bin.clone();
                let proxy_t = proxy_w.clone();
                let req_val = m.clone();
                thread::spawn(move || {
                    let payload = run_engine_agent_manager_cmd(&eng_bin, &ws_str, "a2a-discover", &req_val);
                    let wrapped = serde_json::json!({
                        "agentId": agent_id,
                        "requestSeq": req_seq,
                        "ok": payload["ok"].as_bool().unwrap_or(false),
                        "result": payload.get("result").cloned().unwrap_or(payload),
                    });
                    let _ = eval_call(
                        &proxy_t,
                        "window.__connectAgentManagerUi && window.__connectAgentManagerUi.onA2aDiscoverResult",
                        &wrapped,
                    );
                    let _ = eval_call(
                        &proxy_t,
                        "window.__connectDesktopSettingsAgents && window.__connectDesktopSettingsAgents.onA2aDiscoverResult",
                        &wrapped,
                    );
                });
            }
            for m in take_messages(&ctx_w.ipc, &["agentManager:verifyA2a"]) {
                let agent_id = m["agentId"].as_str().unwrap_or("main_orchestrator").to_string();
                let req_seq = m.get("requestSeq").cloned().unwrap_or(Value::Null);
                let ws_str = ctx_w.workspace.clone();
                let eng_bin = ctx_w.engine_bin.clone();
                let proxy_t = proxy_w.clone();
                let req_val = m.clone();
                thread::spawn(move || {
                    let payload = run_engine_agent_manager_cmd(&eng_bin, &ws_str, "a2a-verify", &req_val);
                    let recent_tasks = connect_engine::a2a::read_recent_a2a_tasks(25);
                    let wrapped = serde_json::json!({
                        "agentId": agent_id,
                        "requestSeq": req_seq,
                        "ok": payload["ok"].as_bool().unwrap_or(false),
                        "result": payload.get("result").cloned().unwrap_or(payload),
                        "recentA2aTasks": recent_tasks,
                    });
                    let _ = eval_call(
                        &proxy_t,
                        "window.__connectAgentManagerUi && window.__connectAgentManagerUi.onA2aVerifyResult",
                        &wrapped,
                    );
                    let _ = eval_call(
                        &proxy_t,
                        "window.__connectDesktopSettingsAgents && window.__connectDesktopSettingsAgents.onA2aVerifyResult",
                        &wrapped,
                    );
                });
            }
            for m in take_messages(&ctx_w.ipc, &["agentManager:getA2aTasks"]) {
                let limit = m["limit"].as_u64().unwrap_or(30) as usize;
                let tasks = connect_engine::a2a::read_recent_a2a_tasks(limit);
                let payload = serde_json::json!({ "ok": true, "tasks": tasks });
                let _ = eval_call(
                    &proxy_w,
                    "window.__connectAgentManagerUi && window.__connectAgentManagerUi.onA2aTasksLoaded",
                    &payload,
                );
                let _ = eval_call(
                    &proxy_w,
                    "window.__connectDesktopSettingsAgents && window.__connectDesktopSettingsAgents.onA2aTasksLoaded",
                    &payload,
                );
            }

            // D-05: 1시간 자동 종료 제거 — 유휴 시 대기하되 IPC/엔진 종료 신호 시 0ms 즉시 깨어난다.
            let (lock, cvar) = &*ctx_w.ipc_wake;
            if let Ok(mut woken) = lock.lock() {
                if !*woken {
                    let (g, _) = cvar.wait_timeout(woken, Duration::from_millis(200)).unwrap_or_else(|e| e.into_inner());
                    woken = g;
                }
                *woken = false;
            }
        }
    });

    // D-3: 경량 작업 폴더 변경 감시 스레드 (1.5초 주기 스냅샷 비교 → 탐색기 자동 갱신 + 열려 있는 파일 외부 변경 알림).
    {
        let ws_shared = ctx.workspace_shared.clone();
        let cfg_watch = ctx.config_file.clone();
        let proxy_watch = proxy.clone();
        thread::spawn(move || {
            let mut last_ws = ws_shared.lock().unwrap().clone();
            let mut prev_snap = workspace_ops::workspace_file_snapshot(&last_ws);
            loop {
                thread::sleep(Duration::from_millis(1500));
                let cur_ws = ws_shared.lock().unwrap().clone();
                if cur_ws != last_ws {
                    last_ws = cur_ws;
                    prev_snap = workspace_ops::workspace_file_snapshot(&last_ws);
                    continue;
                }
                let next_snap = workspace_ops::workspace_file_snapshot(&last_ws);
                if next_snap != prev_snap {
                    let mut modified_files: Vec<Value> = Vec::new();
                    for (k, v) in &next_snap {
                        if k.starts_with("d:") {
                            continue;
                        }
                        if let Some(old_v) = prev_snap.get(k) {
                            if old_v != v {
                                modified_files.push(Value::String(k.clone()));
                            }
                        }
                    }
                    prev_snap = next_snap;
                    let view = workspace_tree_view(&cfg_watch, &last_ws);
                    let _ = eval_call(
                        &proxy_watch,
                        "window.__connectDesktop && window.__connectDesktop.updateWorkspaceTree",
                        &view,
                    );
                    if !modified_files.is_empty() {
                        let _ = eval_call(
                            &proxy_watch,
                            "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.notifyExternalFileChange",
                            &Value::Array(modified_files),
                        );
                    }
                }
            }
        });
    }

    let window_for_loop = window.clone();
    // 설정 `language` 가 ko/en 이면 공용 화면(`i18n:get` 응답)과 오버레이가 같은 로캘을 쓰도록 맨 앞에서 고정한다.
    // auto 는 비워 두어 웹뷰가 OS 로캘을 따른다.
    let locale_prelude = match configured_ui_locale(&ctx.config_file) {
        Some(l) => format!("window.__connectLocale = \"{l}\";\n"),
        None => String::new(),
    };
    let ver_prelude = format!("window.__connectAppVersion = \"{}\";\n", env!("CARGO_PKG_VERSION"));
    let ws_name_init = std::path::Path::new(&ctx.workspace)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| ctx.workspace.clone());
    let ws_prelude = format!(
        "window.__connectWorkspaceName = {};\n",
        serde_json::to_string(&ws_name_init).unwrap_or_else(|_| "\"\"".into())
    );
    let mode_prelude = format!(
        "window.__connectBootMode = \"{}\";\nwindow.__connectBootThinkMode = \"{}\";\n",
        configured_mode(&ctx.config_file),
        current_think_mode(&ctx.config_file)
    );
    let init_script = format!(
        "{locale_prelude}{ver_prelude}{ws_prelude}{mode_prelude}{}\n{}\n{}",
        include_str!("overlay.js"),
        include_str!("overlay_enhancements.js"),
        include_str!("overlay_agent_manager.js")
    );
    let html_bytes = Arc::new(html.into_bytes());
    let webview = WebViewBuilder::new()
        // Desktop 전용 덧씌움 — 공용 화면 자산은 고치지 않고 overlay.js + overlay_enhancements.js + overlay_agent_manager.js 를 순차 주입한다.
        // BUG-015: about:blank(load_html) 대신 커스텀 origin 으로 서빙해 F5 새로고침 시 ready 를 안정적으로 재실행한다.
        .with_clipboard(true)
        .with_initialization_script(&init_script)
        .with_custom_protocol("connectcode".into(), move |_id, _req| {
            wry::http::Response::builder()
                .status(200)
                .header("Content-Type", "text/html; charset=utf-8")
                .body(std::borrow::Cow::Owned((*html_bytes).clone()))
                .unwrap()
        })
        .with_ipc_handler(move |req: Request<String>| {
            let body = req.body().to_string();
            if let Ok(v) = serde_json::from_str::<Value>(&body) {
                // 클립보드 복사는 200ms 워커 폴링을 기다리지 않고 UI 스레드에서 즉시 OS 클립보드에 기록한다.
                if v["type"] == "desktop:copyText" {
                    if let Some(text) = v["text"].as_str() {
                        let _ = write_text_to_clipboard(text);
                    }
                    return;
                }
                ipc.lock().unwrap().push(v);
                wake_worker(&ipc_wake);
            }
        })
        .with_url("connectcode://localhost/")
        .build(&*window)
        .expect("webview creation failed");
    let _ = &webview;
    let engine_on_exit = ctx.engine.clone();
    let busy_on_exit = ctx.engine_busy.clone();
    let ws_on_exit = ctx.workspace_shared.clone();
    let cfg_on_exit = ctx.config_file.clone();
    let size_on_loop = ctx.window_size.clone();
    let local_a2a_on_exit = ctx.local_a2a.clone();

    // D-06: ControlFlow::Wait — 유휴 상태에서는 CPU 사용하지 않음.
    event_loop.run(move |event, _el, cf| {
        *cf = ControlFlow::Wait;
        match event {
            Event::UserEvent(Cmd::Eval(js, reply)) => {
                let _ = webview.evaluate_script_with_callback(&js, move |r| {
                    let _ = reply.send(r);
                });
            }
            Event::UserEvent(Cmd::SetTitle(title)) => {
                window_for_loop.set_title(&title);
            }
            Event::UserEvent(Cmd::Exit) => {
                shutdown_on_exit_fast(
                    &size_on_loop,
                    &cfg_on_exit,
                    &ws_on_exit,
                    &engine_on_exit,
                    &busy_on_exit,
                    &local_a2a_on_exit,
                );
                *cf = ControlFlow::Exit;
                std::process::exit(0);
            }
            // A-4 / R-18: 창 크기 변경 추적 — 물리 픽셀이 아닌 논리 픽셀로 저장해 고DPI(125% 등)에서 배율 증폭을 막는다.
            Event::WindowEvent { event: WindowEvent::Resized(new_size), .. } => {
                let sf = window_for_loop.scale_factor();
                if let Some((lw, lh)) = physical_to_logical_window_size(new_size.width, new_size.height, sf) {
                    *size_on_loop.lock().unwrap() = (lw, lh);
                }
            }
            // D-04 / BUG-006 / BUG-012: 창 닫기 처리 — UI 스레드 블로킹(mutex/child.wait) 없이 즉시 종료.
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => {
                shutdown_on_exit_fast(
                    &size_on_loop,
                    &cfg_on_exit,
                    &ws_on_exit,
                    &engine_on_exit,
                    &busy_on_exit,
                    &local_a2a_on_exit,
                );
                *cf = ControlFlow::Exit;
                std::process::exit(0);
            }
            _ => {}
        }
    });
}

fn remove_pending_items(
    queue: &Arc<Mutex<Vec<PendingQueueItem>>>,
    target_id: Option<&str>,
) -> Vec<PendingQueueItem> {
    let mut q = queue.lock().unwrap();
    match target_id {
        None => std::mem::take(&mut *q),
        Some(id) => {
            let mut removed = Vec::new();
            let mut keep = Vec::with_capacity(q.len());
            for item in q.drain(..) {
                if item.id == id {
                    removed.push(item);
                } else {
                    keep.push(item);
                }
            }
            *q = keep;
            removed
        }
    }
}

fn take_pending_item_by_id(
    queue: &Arc<Mutex<Vec<PendingQueueItem>>>,
    target_id: &str,
) -> Option<PendingQueueItem> {
    let mut q = queue.lock().unwrap();
    let idx = q.iter().position(|i| i.id == target_id)?;
    Some(q.remove(idx))
}

fn pop_front_pending_item(queue: &Arc<Mutex<Vec<PendingQueueItem>>>) -> Option<PendingQueueItem> {
    let mut q = queue.lock().unwrap();
    if q.is_empty() {
        None
    } else {
        Some(q.remove(0))
    }
}

fn sync_pending_queue_ui(ctx: &Ctx, proxy: &tao::event_loop::EventLoopProxy<Cmd>) {
    let items: Vec<PendingQueueItem> = ctx.pending_queue.lock().unwrap().clone();
    let busy = engine_is_generating(ctx);
    let queued = items.len() as u32;
    let drive_ended = !busy && queued == 0;
    let _ = eval_message(
        proxy,
        &serde_json::json!({
            "type": "queue",
            "running": busy,
            "queued": queued,
            "driveEnded": drive_ended,
        }),
    );
    let view: Vec<Value> = items
        .iter()
        .map(|it| {
            serde_json::json!({
                "id": it.id,
                "text": it.display_text,
                "mode": it.mode,
            })
        })
        .collect();
    let _ = eval_call(
        proxy,
        "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.onPendingQueueUpdated",
        &Value::Array(view),
    );
}

/// 새로 열린 화면에 지난 대화 + 진행 중인 지시 + 이번 차례의 메시지를 순서대로 보낸다.
fn replay_live_turn(ctx: &Ctx, proxy: &tao::event_loop::EventLoopProxy<Cmd>) {
    let live = ctx.live_turn.lock().unwrap();
    let session_file = desktop_session_file(&ctx.workspace);
    let shown = connect_engine::session::active_display_messages(&session_file);
    let prompt = ctx.latest_prompt.lock().unwrap().clone();
    let shown = with_running_prompt(shown, &prompt);
    let _ = eval_message(proxy, &make_restore_messages(&ctx.workspace, shown));
    for message in live.messages() {
        let _ = eval_message(proxy, message);
    }
    drop(live);
    sync_pending_queue_ui(ctx, proxy);
}

/// 진행 중인 지시는 아직 세션 기록에 없을 수 있다 — 없으면 끝에 붙인다.
fn with_running_prompt(mut shown: Vec<Value>, prompt: &str) -> Vec<Value> {
    if !prompt.trim().is_empty() && !already_in_history(&shown, prompt) {
        shown.push(serde_json::json!({ "role": "user", "content": prompt }));
    }
    shown
}

fn dispatch_prompt_now(
    ctx: &Ctx,
    proxy: &tao::event_loop::EventLoopProxy<Cmd>,
    text: &str,
    prompt_id: Option<&str>,
    mode: &str,
) {
    *ctx.latest_prompt.lock().unwrap() = text.to_string();
    ctx.live_turn.lock().unwrap().clear();
    save_pending_draft(&ctx.workspace, text);
    let control_file = desktop_control_file(&ctx.workspace)
        .to_string_lossy()
        .into_owned();
    let alive = engine_is_running(&ctx.engine);
    ctx.engine_busy.store(true, Ordering::SeqCst);
    let queued = ctx.pending_queue.lock().unwrap().len() as u32;
    let _ = eval_message(
        proxy,
        &serde_json::json!({
            "type": "queue",
            "running": true,
            "queued": queued,
            "driveEnded": false,
        }),
    );
    let sent_to_daemon = if alive {
        let wrote = connect_engine::control::write_prompt_with_id(
            std::path::Path::new(&control_file),
            text,
            mode,
            prompt_id,
        )
        .is_ok();
        wrote && engine_is_running(&ctx.engine)
    } else {
        false
    };
    if !sent_to_daemon {
        if let Some(child) = start_engine(ctx, proxy, text, prompt_id) {
            *ctx.engine.lock().unwrap() = Some(child);
        } else {
            ctx.engine_busy.store(false, Ordering::SeqCst);
            let _ = eval_message(
                proxy,
                &serde_json::json!({
                    "type": "error",
                    "message": "엔진 실행에 실패했습니다. 입력창에 프롬프트를 복원했습니다.",
                }),
            );
            let _ = eval_message(
                proxy,
                &serde_json::json!({
                    "type": "focusInput",
                    "restoreText": text,
                    "notice": "엔진 실행 실패 — 입력 복원됨",
                }),
            );
            let _ = eval_message(
                proxy,
                &serde_json::json!({
                    "type": "queue",
                    "running": false,
                    "queued": queued,
                    "driveEnded": true,
                }),
            );
        }
    }
}

fn interrupt_and_run_now(
    ctx: &Ctx,
    proxy: &tao::event_loop::EventLoopProxy<Cmd>,
    text: &str,
    prompt_id: Option<&str>,
) {
    ctx.stop_epoch.fetch_add(1, Ordering::SeqCst);
    let _ = write_abort(&ctx.workspace);
    ctx.engine_busy.store(false, Ordering::SeqCst);
    if let Some(mut c) = ctx.engine.lock().unwrap().take() {
        connect_engine::tools::kill_process_tree(c.id());
        let _ = c.kill();
    }
    // 이전 턴 스트림을 깨끗이 닫고 새 실행이 dropStreamAfterStop 에 걸리지 않게 해제한다.
    let _ = eval_call(
        proxy,
        "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.resetStopDrop",
        &Value::Null,
    );
    let _ = eval_message(proxy, &serde_json::json!({ "type": "streamEnd" }));
    dispatch_prompt_now(ctx, proxy, text, prompt_id, "queue");
    sync_pending_queue_ui(ctx, proxy);
}

fn enqueue_or_steer_running(
    ctx: &Ctx,
    proxy: &tao::event_loop::EventLoopProxy<Cmd>,
    assembled_text: &str,
    display_text: &str,
    mode: &str,
    prompt_id: Option<String>,
) {
    match mode {
        "inject" => {
            let control_file = desktop_control_file(&ctx.workspace);
            let _ = connect_engine::control::write_prompt_with_id(
                &control_file,
                assembled_text,
                "inject",
                prompt_id.as_deref(),
            );
        }
        "abort-redirect" => {
            interrupt_and_run_now(ctx, proxy, assembled_text, prompt_id.as_deref());
        }
        _ => {
            let id = prompt_id.unwrap_or_else(|| format!("p-dt-{}", uuid::Uuid::new_v4().simple()));
            ctx.pending_queue.lock().unwrap().push(PendingQueueItem {
                id,
                text: assembled_text.to_string(),
                display_text: display_text.to_string(),
                mode: "queue".to_string(),
            });
            sync_pending_queue_ui(ctx, proxy);
        }
    }
}

fn stop_current_and_return_queue(ctx: &Ctx, proxy: &tao::event_loop::EventLoopProxy<Cmd>) {
    // R-02: 먼저 조종 파일로 abort 를 보내 엔진이 부분 응답 + `[중단됨]` 을 session.json 에 저장하고
    // streamEnd 를 내보낼 수 있게 최대 2000ms 기다린 뒤, 아직 살아 있거나 미저장일 때만 강제 종료한다.
    let _ = write_abort(&ctx.workspace);
    let wait_deadline = std::time::Instant::now() + Duration::from_millis(2_000);
    while ctx.engine_busy.load(Ordering::SeqCst) && std::time::Instant::now() < wait_deadline {
        let exited = ctx
            .engine
            .lock()
            .unwrap()
            .as_mut()
            .map(|c| !matches!(c.try_wait(), Ok(None)))
            .unwrap_or(true);
        if exited {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    let still_busy = ctx.engine_busy.swap(false, Ordering::SeqCst);
    ctx.stop_epoch.fetch_add(1, Ordering::SeqCst);
    clear_pending_draft(&ctx.workspace);
    let mut killed_engine = false;
    if let Some(mut c) = ctx.engine.lock().unwrap().take() {
        let exited = matches!(c.try_wait(), Ok(Some(_)));
        if !exited {
            killed_engine = true;
            connect_engine::tools::kill_process_tree(c.id());
            let _ = c.kill();
            let _ = c.wait();
        }
    }
    if still_busy {
        let sf = desktop_session_file(&ctx.workspace);
        // 엔진이 저장 전에 끝났으면 그 흔적(보낸 그대로의 지시)이 우선이다. 흔적이 없을 때만 보완한다.
        if connect_engine::session::recover_interrupted_turns(&sf) == 0 {
            let last_p = ctx.latest_prompt.lock().unwrap().clone();
            if !last_p.trim().is_empty() {
                let _ = connect_engine::session::append_aborted_turn(&sf, &last_p, "");
            }
        }
        if killed_engine {
            connect_engine::undo::UndoManager::mark_aborted_on_disk(
                std::path::Path::new(&ctx.workspace),
                "데스크톱에서 중지됨",
            );
        }
    }
    let returned = remove_pending_items(&ctx.pending_queue, None);
    if !returned.is_empty() {
        let restore_text = returned
            .iter()
            .map(|i| i.display_text.as_str())
            .collect::<Vec<_>>()
            .join("\n\n");
        let restored_ids: Vec<Value> = returned.iter().map(|i| Value::String(i.id.clone())).collect();
        let notice = format!(
            "실행을 멈췄습니다. 대기 중이던 명령 {}개를 입력칸으로 되돌렸습니다.",
            returned.len()
        );
        let _ = eval_message(
            proxy,
            &serde_json::json!({
                "type": "focusInput",
                "restoreText": restore_text,
                "restoredPromptIds": restored_ids,
                "notice": notice,
            }),
        );
    }
    sync_pending_queue_ui(ctx, proxy);
}

#[cfg(test)]
fn is_desktop_test_temp_path(p: &std::path::Path) -> bool {
    let norm = |path: &std::path::Path| -> String {
        let abs = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let s = abs.to_string_lossy().replace('/', "\\");
        let s = s.strip_prefix(r"\\?\").unwrap_or(&s).to_string();
        if cfg!(windows) { s.to_ascii_lowercase() } else { s }
    };
    let tmp = norm(&std::env::temp_dir());
    let cand = norm(p);
    cand == tmp || cand.starts_with(&format!("{tmp}\\")) || cand.starts_with(&format!("{tmp}/"))
}

#[cfg(test)]
fn test_isolated_desktop_data_root() -> &'static std::path::PathBuf {
    static ROOT: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    ROOT.get_or_init(|| {
        let p = std::env::temp_dir().join(format!("connect-desktop-test-data-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&p);
        p
    })
}

/// 모든 엔진 자식 프로세스 생성을 일원화한다(테스트에서는 실제 `%USERPROFILE%\Connect Code` 접근을 원천 차단).
fn engine_command(engine_bin: &std::path::Path) -> Command {
    let mut cmd = Command::new(engine_bin);
    workspace_ops::hide_console_window(&mut cmd);
    #[cfg(test)]
    {
        let valid_override = std::env::var_os(connect_engine::session::DATA_DIR_VAR)
            .filter(|v| !v.is_empty())
            .map(|v| is_desktop_test_temp_path(std::path::Path::new(&v)))
            .unwrap_or(false);
        if !valid_override {
            cmd.env(
                connect_engine::session::DATA_DIR_VAR,
                test_isolated_desktop_data_root(),
            );
        }
        let outside_log_dir = std::env::var_os(connect_engine::session::LOG_DIR_VAR)
            .map(|v| !is_desktop_test_temp_path(std::path::Path::new(&v)))
            .unwrap_or(false);
        if outside_log_dir {
            cmd.env_remove(connect_engine::session::LOG_DIR_VAR);
        }
    }
    cmd
}

fn start_engine(
    ctx: &Ctx,
    proxy: &tao::event_loop::EventLoopProxy<Cmd>,
    prompt: &str,
    prompt_id: Option<&str>,
) -> Option<std::process::Child> {
    let session_file = desktop_session_file(&ctx.workspace)
        .to_string_lossy()
        .into_owned();
    let control_path = desktop_control_file(&ctx.workspace);
    let control_file = control_path.to_string_lossy().into_owned();
    let _ = std::fs::remove_file(&control_path);
    let _ = std::fs::remove_dir_all(control_path.with_extension("inbox"));
    // 레거시 <workspace>/control.inbox 가 남아 있다면 정리한다.
    let _ = std::fs::remove_file(std::path::Path::new(&ctx.workspace).join("control.json"));
    let _ = std::fs::remove_dir_all(std::path::Path::new(&ctx.workspace).join("control.inbox"));
    // D-02: 세션 파일 유지 — 두 번째 질문도 앞 대화를 기억함.

    let mut cmd = engine_command(&ctx.engine_bin);
    cmd.arg("run")
        .arg("-")
        .arg("--session")
        .arg(&session_file)
        .arg("--queue-control-file")
        .arg(&control_file)
        .arg("--interactive-control")
        .arg("--cwd")
        .arg(&ctx.workspace)
        .arg("--config")
        .arg(&ctx.config_file)
        .arg("--daemon")
        .arg("--output-format")
        .arg("webview")
        .arg("--host-language")
        .arg(configured_ui_locale(&ctx.config_file).unwrap_or("ko-KR"));
    if let Some(pid) = prompt_id.map(str::trim).filter(|s| !s.is_empty()) {
        cmd.arg("--prompt-id").arg(pid);
    }
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;
    if let Some(mut stdin) = child.stdin.take() {
        use std::io::Write;
        if stdin.write_all(prompt.as_bytes()).is_err() || stdin.flush().is_err() {
            connect_engine::tools::kill_process_tree(child.id());
            let _ = child.kill();
            return None;
        }
    } else {
        connect_engine::tools::kill_process_tree(child.id());
        let _ = child.kill();
        return None;
    }

    *ctx.latest_prompt.lock().unwrap() = prompt.to_string();

    if let Some(stdout) = child.stdout.take() {
        let proxy = proxy.clone();
        let ctx_for_tree = ctx.clone();
        let my_epoch = ctx.stop_epoch.load(Ordering::SeqCst);
        thread::spawn(move || {
            let reader = std::io::BufReader::new(stdout);
            for line in reader.lines() {
                // 중지된 엔진의 남은 출력은 화면에 보내지 않는다 (BUG-025).
                if ctx_for_tree.stop_epoch.load(Ordering::SeqCst) != my_epoch {
                    break;
                }
                match line {
                    Ok(l) => {
                        let is_stream_end = l.contains("\"streamEnd\"");
                        let needs_attention = is_stream_end
                            || l.contains("\"permissionRequest\"")
                            || l.contains("\"userQuestion\"");
                        // BUG-008: 상주 데몬의 모든 턴마다 새 regenerationId 를 발급해 해당 턴의 프롬프트에 매핑한다.
                        let augmented = if is_stream_end {
                            let regen_id = format!("regen-{}", uuid::Uuid::new_v4().simple());
                            let cur_p = ctx_for_tree.latest_prompt.lock().unwrap().clone();
                            if !cur_p.trim().is_empty() {
                                ctx_for_tree
                                    .regen_prompts
                                    .lock()
                                    .unwrap()
                                    .insert(regen_id.clone(), cur_p);
                            }
                            augment_stream_message(&l, &regen_id)
                        } else {
                            l.clone()
                        };
                        let escaped = augmented.replace('\\', "\\\\").replace('\'', "\\'");
                        let js = format!(
                            "window.__onMessage && window.__onMessage('{escaped}')"
                        );
                        {
                            // 기록과 전달을 한 잠금 안에서 한다 — 새로고침의 재전송과 섞이면
                            // 같은 줄이 두 번 그려진다 (BUG-606).
                            let mut live = ctx_for_tree.live_turn.lock().unwrap();
                            live.record(&augmented);
                            let (tx, rx) = mpsc::channel();
                            let _ = proxy.send_event(Cmd::Eval(js, tx));
                            let _ = rx.recv_timeout(Duration::from_secs(5));
                        }
                        if is_stream_end {
                            clear_pending_draft(&ctx_for_tree.workspace);
                            // BUG-002: Undo/Redo 상태를 queue(driveEnded) 보다 먼저 갱신해 툴바 Undo 버튼 지연을 없앤다.
                            let _ = eval_call(
                                &proxy,
                                "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.updateUndoStatus",
                                &diff_undo::undo_status_view(&ctx_for_tree.workspace),
                            );
                            ctx_for_tree.engine_busy.store(false, Ordering::SeqCst);
                            wake_worker(&ctx_for_tree.ipc_wake);
                            let remaining = ctx_for_tree.pending_queue.lock().unwrap().len() as u32;
                            let _ = eval_message(
                                &proxy,
                                &serde_json::json!({
                                    "type": "queue",
                                    "running": remaining > 0,
                                    "queued": remaining,
                                    "driveEnded": remaining == 0,
                                }),
                            );
                            send_workspace_tree(&ctx_for_tree, &proxy);
                        }
                        if needs_attention {
                            let hwnd = *ctx_for_tree.window_hwnd.lock().unwrap();
                            mcp_brain::flash_window_if_unfocused(hwnd);
                        }
                    }
                    Err(_) => break,
                }
            }
            ctx_for_tree.engine_busy.store(false, Ordering::SeqCst);
            wake_worker(&ctx_for_tree.ipc_wake);
        });
    }
    // D-06: 엔진 stderr 를 화면에 알린다 — 조용히 죽는 일을 막는다.
    if let Some(stderr) = child.stderr.take() {
        let proxy = proxy.clone();
        thread::spawn(move || {
            let reader = std::io::BufReader::new(stderr);
            for line in reader.lines() {
                let Ok(l) = line else { break };
                if l.trim().is_empty() {
                    continue;
                }
                let msg = connect_engine::webview_protocol::make_user_message(
                    "", &l, "엔진", "warning",
                );
                let _ = eval_message(&proxy, &msg);
            }
        });
    }
    Some(child)
}

/// 작업공간의 공용 세션 파일 경로 (`<Connect Code>/workspaces/<slug>-<key>/session.json`).
/// `cfg!(test)` 환경에서 `CONNECT_CODE_DATA_DIR` 가 비어 있으면 기존 단위 테스트 격리를 위해
/// `<workspace>/session.json` 을 그대로 사용한다.
/// 공용 경로에 아직 파일이 없고 레거시 위치(`<workspace>/session.json` 또는
/// `%USERPROFILE%/.connect-code/workspaces/<slug>-<key>/session.json`)에 기존 대화가 있으면
/// 1회 비파괴 복사로 이어받는다.
fn desktop_control_file(workspace: &str) -> std::path::PathBuf {
    let ws = std::path::PathBuf::from(workspace);
    let data_dir_set = std::env::var_os(connect_engine::session::DATA_DIR_VAR)
        .is_some_and(|v| !v.is_empty());
    if cfg!(test) && !data_dir_set {
        return ws.join("control.json");
    }
    let session_path = connect_engine::session::session_file_for(&Some(ws));
    let dir = session_path
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| connect_engine::session::ensure_shared_home_layout().join("runtime"));
    let _ = std::fs::create_dir_all(&dir);
    dir.join(format!("control-{}.json", std::process::id()))
}

/// 설정의 실행 모드 — 없거나 모르는 값이면 `auto`.
fn configured_mode(config_file: &str) -> String {
    read_config_json(config_file)["mode"]
        .as_str()
        .filter(|m| connect_engine::schema::OPERATION_MODES.contains(m))
        .unwrap_or("auto")
        .to_string()
}

fn detect_corrupt_config(config_file: &str) -> Option<String> {
    let raw = std::fs::read_to_string(config_file).ok()?;
    let trimmed = raw.trim_start_matches('\u{feff}').trim();
    if trimmed.is_empty() {
        return None;
    }
    match serde_json::from_str::<Value>(trimmed) {
        Ok(v) if v.is_object() => None,
        Ok(_) => Some("config.json 최상위는 JSON 객체여야 합니다.".to_string()),
        Err(e) => Some(e.to_string()),
    }
}

fn desktop_session_file(workspace: &str) -> std::path::PathBuf {
    let ws = std::path::PathBuf::from(workspace);
    let data_dir_set = std::env::var_os(connect_engine::session::DATA_DIR_VAR)
        .is_some_and(|v| !v.is_empty());
    if cfg!(test) && !data_dir_set {
        return ws.join("session.json");
    }
    let target = connect_engine::session::session_file_for(&Some(ws.clone()));
    if !target.exists() {
        let mut candidates = vec![ws.join("session.json")];
        if let Some(legacy_root) = connect_engine::session::legacy_data_root() {
            let slug = connect_engine::session::workspace_slug(workspace);
            let key = connect_engine::session::workspace_key(workspace);
            candidates.push(
                legacy_root
                    .join("workspaces")
                    .join(format!("{slug}-{key}"))
                    .join("session.json"),
            );
        }
        for src in candidates {
            if src.exists() {
                if let Some(parent) = target.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                if std::fs::copy(&src, &target).is_ok() {
                    break;
                }
            }
        }
    }
    target
}

/// 세션 파일의 마지막 대화를 화면용 목록으로 — 원본 `restoreMessages` 의 `value`.
/// 사용자 글과 비서의 답만 싣는다. system 과 도구 원문은 화면에 그리지 않는다.
fn restored_messages(workspace: &str) -> Vec<Value> {
    let session_file = desktop_session_file(workspace);
    connect_engine::session::recover_interrupted_turns(&session_file);
    connect_engine::session::active_display_messages(&session_file)
}

/// 미완료 입력이 대화의 마지막 사용자 지시로 이미 남아 있는가.
fn already_in_history(messages: &[Value], draft: &str) -> bool {
    messages
        .iter()
        .rev()
        .find(|m| m["role"] == "user")
        .and_then(|m| m["content"].as_str())
        .is_some_and(|content| content.trim() == draft.trim())
}

fn maybe_notify_corrupt_session(workspace: &str, proxy: &tao::event_loop::EventLoopProxy<Cmd>) {
    let sf = desktop_session_file(workspace);
    if let Some(msg) = connect_engine::session::take_corrupt_notice(&sf) {
        let _ = eval_message(proxy, &notice(&msg, "세션 복구", "warning"));
    }
}

/// 창이 닫힐 때 엔진을 함께 끝낸다. 승인 대기 중인 엔진은 스스로 끝나지 않아
/// 창이 사라진 뒤에도 프로세스가 남았다 (QA BUG-008).
fn stop_engine(engine: &Arc<Mutex<Option<std::process::Child>>>) {
    if let Ok(mut guard) = engine.lock() {
        if let Some(mut child) = guard.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// 웹뷰에 메시지 한 통 전보.
fn eval_message(proxy: &tao::event_loop::EventLoopProxy<Cmd>, msg: &Value) -> std::io::Result<()> {
    let raw = msg.to_string();
    let escaped = raw.replace('\\', "\\\\").replace('\'', "\\'");
    let (tx, rx) = mpsc::channel();
    proxy
        .send_event(Cmd::Eval(
            format!("window.__onMessage && window.__onMessage('{escaped}')"),
            tx,
        ))
        .map_err(|e| std::io::Error::other(e.to_string()))?;
    let _ = rx.recv_timeout(Duration::from_secs(5));
    Ok(())
}

/// 세션 전환 · 목록 — 엔진 `ui-session`/`ui-sessions` 를 태워 웹뷰 메시지를 얻는다.
/// 엔진은 프롬프트 없이도 이 명령을 수행하므로 desktop 이 직접 태운다 (재사용: desktop 은
/// 이미 엔진 바이너리를 갖고 있다). 실패 시 조용히 죽이지 않고 warning 카드로 알린다.
fn run_session(
    engine_bin: &std::path::Path,
    workspace: &str,
    action: &str,
    id: &str,
    list: bool,
) -> Vec<Value> {
    let session_file = desktop_session_file(workspace);
    let mut cmd = engine_command(engine_bin);
    if list {
        cmd.arg("ui-sessions");
    } else {
        cmd.arg("ui-session").arg(action);
        if action == "load" && !id.is_empty() {
            cmd.arg(id);
        }
    }
    let out = cmd
        .arg("--session")
        .arg(&session_file)
        .arg("--cwd")
        .arg(workspace)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output();
    match out {
        // 엔진은 화면 메시지를 한 줄에 하나씩 낸다 (`clearChat` · `restoreMessages` · `sessionList`).
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout)
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| {
                serde_json::from_str(l)
                    .unwrap_or_else(|_| notice("세션 결과를 읽지 못했습니다.", "세션", "warning"))
            })
            .collect(),
        Ok(o) => {
            let e = String::from_utf8_lossy(&o.stderr).trim().to_string();
            vec![notice(if e.is_empty() { "세션 명령이 실패했습니다." } else { &e }, "세션", "warning")]
        }
        Err(e) => vec![notice(&format!("엔진을 실행하지 못했습니다: {e}"), "세션", "warning")],
    }
}

/// 화면 안내 한 줄 — 원본 `userMessage`.
fn notice(message: &str, title: &str, level: &str) -> Value {
    connect_engine::webview_protocol::make_user_message("", message, title, level)
}

/// 데스크톱용 i18n 번들 — 엔진 기본 번들에 데스크톱 전용 문구(`설정 편집` 등)를 덮어쓴다.
fn desktop_i18n_message(
    settings: &connect_engine::config::Settings,
    host_language: &Option<String>,
) -> Value {
    let mut msg = connect_engine::webview::i18n_message(settings, host_language);
    let is_ko = msg["locale"]
        .as_str()
        .unwrap_or("")
        .to_ascii_lowercase()
        .starts_with("ko");
    if let Some(bundle) = msg.get_mut("bundle").and_then(|v| v.as_object_mut()) {
        if is_ko {
            bundle.insert("settings.openVscode".into(), Value::String("설정 편집".into()));
            bundle.insert("settings.export".into(), Value::String("설정 내보내기 (파일로 저장)".into()));
            bundle.insert("settings.import".into(), Value::String("설정 가져오기 (JSON 파일)".into()));
        } else {
            bundle.insert("settings.openVscode".into(), Value::String("Edit settings".into()));
            bundle.insert("settings.export".into(), Value::String("Export settings (saved to a file)".into()));
            bundle.insert("settings.import".into(), Value::String("Import settings (from JSON file)".into()));
        }
    }
    msg
}

/// 큐에서 해당 종류의 메시지를 꺼낸다.
fn take_messages(ipc: &IpcQueue, types: &[&str]) -> Vec<Value> {
    let mut q = ipc.lock().unwrap();
    let is_hit = |m: &Value| m["type"].as_str().map(|t| types.contains(&t)).unwrap_or(false);
    let found: Vec<Value> = q.iter().filter(|m| is_hit(m)).cloned().collect();
    q.retain(|m| !is_hit(m));
    found
}

fn engine_is_running(engine: &EngineCell) -> bool {
    engine
        .lock()
        .unwrap()
        .as_mut()
        .map(|c| matches!(c.try_wait(), Ok(None)))
        .unwrap_or(false)
}

/// D-2: 상주 데몬이 현재 응답을 생성 중인지 여부 (유휴 대기 상태와 구분).
fn engine_is_generating(ctx: &Ctx) -> bool {
    engine_is_running(&ctx.engine) && ctx.engine_busy.load(Ordering::SeqCst)
}

/// D-2: 상주 데몬 엔진에 shutdown 제어 메시지를 보내고 깔끔하게 종료한다.
fn shutdown_warm_engine(workspace: &str, engine: &EngineCell, busy: &Arc<AtomicBool>) {
    busy.store(false, Ordering::SeqCst);
    let control_file = desktop_control_file(workspace);
    let inbox = control_file.with_extension("inbox");
    if std::fs::create_dir_all(&inbox).is_ok() {
        let path = inbox.join(format!("shutdown-{}.json", uuid::Uuid::new_v4().simple()));
        let _ = std::fs::write(&path, r#"{"shutdown":true}"#);
    }
    stop_engine(engine);
}

/// 내보내기 파일을 둘 곳 — 내려받기 폴더, 없으면 임시 폴더.
fn export_dir() -> std::path::PathBuf {
    std::env::var("USERPROFILE")
        .ok()
        .map(|h| std::path::Path::new(&h).join("Downloads"))
        .filter(|p| p.is_dir())
        .unwrap_or_else(std::env::temp_dir)
}

/// 지금 대화를 Markdown 파일로 내보낸다. 대화가 비어 있으면 파일을 만들지 않는다.
fn export_chat(workspace: &str) -> std::io::Result<Option<std::path::PathBuf>> {
    let messages = restored_messages(workspace);
    export_chat_to(&messages, &export_dir())
}

fn export_chat_to(messages: &[Value], dir: &std::path::Path) -> std::io::Result<Option<std::path::PathBuf>> {
    if messages.is_empty() {
        return Ok(None);
    }
    let mut out = String::from("# Connect Code 대화\n");
    for m in messages {
        let who = if m["role"] == "user" { "사용자" } else { "어시스턴트" };
        out.push_str(&format!("\n## {who}\n\n{}\n", m["content"].as_str().unwrap_or("")));
    }
    let path = dir.join(format!("connect-chat-{}.md", connect_engine::session::epoch_secs()));
    std::fs::write(&path, out)?;
    Ok(Some(path))
}

/// K-5: 응답 완료 전 비정상/강제 종료 시 복원할 미완료 입력 임시 파일 경로.
fn pending_draft_path(workspace: &str) -> std::path::PathBuf {
    std::path::Path::new(workspace).join(".connect-code").join("pending_draft.json")
}

/// K-5: 현재 실행 중인 프롬프트 원문을 `<workspace>/.connect-code/pending_draft.json` 에 기록한다.
fn save_pending_draft(workspace: &str, text: &str) {
    if workspace.trim().is_empty() || text.trim().is_empty() {
        return;
    }
    let path = pending_draft_path(workspace);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let payload = serde_json::json!({
        "prompt": text,
        "savedAt": connect_engine::session::epoch_secs(),
    });
    let _ = std::fs::write(&path, payload.to_string());
}

/// K-5: 남은 미완료 입력을 1회 읽고 즉시 파일을 삭제한다(손상된 파일도 정리).
fn take_pending_draft(workspace: &str) -> Option<String> {
    if workspace.trim().is_empty() {
        return None;
    }
    let path = pending_draft_path(workspace);
    let raw = std::fs::read_to_string(&path).ok()?;
    let _ = std::fs::remove_file(&path);
    let v: Value = serde_json::from_str(&raw).ok()?;
    v["prompt"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .map(String::from)
}

/// K-5: 정상 완료·중지·새 대화·세션 전환 시 미완료 입력 파일을 삭제한다.
fn clear_pending_draft(workspace: &str) {
    if workspace.trim().is_empty() {
        return;
    }
    let _ = std::fs::remove_file(pending_draft_path(workspace));
}

/// 헤더(모드 · 모델 목록)를 서버의 모델 목록과 설정 파일의 현재 값으로 채운다.
/// 먼저 `fetch_models` + `resolve_and_sync_model` 을 실행해 모델이 비어 있으면 자동 선택한 뒤
/// `init` 과 `modelsList` 를 순서대로 보내 `#modelSelect` 가 빈 값으로 덮어써지지 않게 한다.
fn send_header(ctx: &Ctx, proxy: &tao::event_loop::EventLoopProxy<Cmd>) -> Vec<String> {
    *ctx.last_models_fetch_at.lock().unwrap() = Some(std::time::Instant::now());
    let (models, fetch_err) = fetch_models_detailed(&ctx.engine_bin, &ctx.config_file, &ctx.workspace);
    *ctx.last_models_fetch_at.lock().unwrap() = Some(std::time::Instant::now());
    let selected = resolve_and_sync_model(&ctx.config_file, &models);
    let cfg: Value = std::fs::read_to_string(&ctx.config_file)
        .ok()
        .and_then(|r| serde_json::from_str(&r).ok())
        .unwrap_or(Value::Null);
    let mode = cfg["mode"]
        .as_str()
        .filter(|m| connect_engine::schema::OPERATION_MODES.contains(m))
        .unwrap_or("auto");
    let profile = active_profile_object(&ctx.config_file);
    let think = current_think_mode(&ctx.config_file);
    let _ = eval_message(
        proxy,
        &make_desktop_init_with_ctx(
            &profile,
            mode,
            configured_context_max_tokens(&ctx.config_file),
            &think,
        ),
    );
    // 위 메시지를 만드는 사이에 사용자가 사고 수준을 바꿨으면 화면을 다시 맞춘다 (BUG-006).
    let think_now = current_think_mode(&ctx.config_file);
    if think_now != think {
        let _ = eval_message(
            proxy,
            &serde_json::json!({
                "type": "settingsChanged",
                "thinkMode": desktop_think_mode_state(&think_now),
            }),
        );
    }
    let _ = eval_message(
        proxy,
        &connect_engine::webview_protocol::make_models_list(&models, &selected),
    );
    // A-5: 상단 연결 상태 표시등 및 구체적 오류 사유(401 인증 등) 갱신.
    let _ = eval_call(
        proxy,
        "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.updateConnectionStatus",
        &serde_json::json!({
            "ok": !models.is_empty(),
            "modelsCount": models.len(),
            "model": selected,
            "baseUrl": profile["baseUrl"].as_str().unwrap_or(""),
            "activeProfile": profile["name"].as_str().unwrap_or(""),
            "error": fetch_err,
        }),
    );
    models
}

/// API 키를 작업공간(`<workspace>/.connect-code/secrets.json`)과 설정 폴더(`%APPDATA%/connect-code/.connect-code/secrets.json`)
/// 양쪽 모두에 저장한다 — A-2: 프로필별 독립 키(`apiKey:<profile>`)와 공용 키(`apiKey`)를 함께 관리하며
/// D-1: Windows DPAPI 로 암호화한다.
fn save_api_key_secret_for(config_file: &str, workspace: &str, profile: Option<&str>, api_key: &str) {
    let key = api_key.trim();
    if key.is_empty() {
        return;
    }
    let _ = workspace;
    let write_to = |dir: &std::path::Path| {
        let mut store = connect_engine::config::SecretStore::load(dir);
        if let Some(p) = profile.map(str::trim).filter(|s| !s.is_empty()) {
            store.set_profile_api_key(p, key);
        }
        // 활성 프로필이거나 프로필 미지정이면 공용 키도 하위 호환용으로 업데이트.
        if profile.is_none() {
            store.set(connect_engine::config::SECRET_API_KEY, key);
        }
        let _ = store.save(dir);
    };
    // BUG-025: 작업공간(`<workspace>/.connect-code/secrets.json`)에는 API 키를 저장하지 않는다.
    // 설정 폴더(`<data_root>` / `%APPDATA%/connect-code`)와 공유 시크릿 저장소만 사용한다.
    if let Some(cfg_dir) = std::path::Path::new(config_file).parent() {
        if !cfg_dir.as_os_str().is_empty() {
            write_to(cfg_dir);
        }
    }
    let data_dir_valid = std::env::var_os(connect_engine::session::DATA_DIR_VAR)
        .filter(|v| !v.is_empty())
        .map(|v| {
            #[cfg(test)]
            { is_desktop_test_temp_path(std::path::Path::new(&v)) }
            #[cfg(not(test))]
            {
                let _ = v;
                true
            }
        })
        .unwrap_or(false);
    if !cfg!(test) || data_dir_valid {
        let mut shared = connect_engine::config::SecretStore::load_shared();
        if let Some(p) = profile.map(str::trim).filter(|s| !s.is_empty()) {
            shared.set_profile_api_key(p, key);
        }
        if profile.is_none() {
            shared.set(connect_engine::config::SECRET_API_KEY, key);
        }
        let _ = shared.save_shared();
    }
}

/// 멀티에이전트 관리 모드 비동기 명령(연결 테스트 · 모델 조회)을 엔진 CLI `ui-agent-manager` 로 위임 실행.
fn run_engine_agent_manager_cmd(engine_bin: &std::path::Path, workspace: &str, action: &str, payload: &Value) -> Value {
    use std::io::Write;
    let mut cmd = engine_command(engine_bin);
    let mut child = match cmd
        .arg("ui-agent-manager")
        .arg(action)
        .arg("-")
        .arg("--cwd")
        .arg(workspace)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            return serde_json::json!({
                "ok": false,
                "status": "unreachable",
                "message": format!("엔진 실행 실패: {e}"),
            });
        }
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(payload.to_string().as_bytes());
    }
    match child.wait_with_output() {
        Ok(out) => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            for line in stdout.lines().rev() {
                let t = line.trim();
                if t.starts_with('{') {
                    if let Ok(v) = serde_json::from_str::<Value>(t) {
                        return v;
                    }
                }
            }
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            serde_json::json!({
                "ok": false,
                "status": "error",
                "message": if err.is_empty() { "응답 없음".to_string() } else { err },
            })
        }
        Err(e) => serde_json::json!({
            "ok": false,
            "status": "error",
            "message": format!("엔진 대기 실패: {e}"),
        }),
    }
}

fn save_api_key_secret(config_file: &str, workspace: &str, api_key: &str) {
    let cfg = read_config_json(config_file);
    let active = cfg["activeProfile"]
        .as_str()
        .or_else(|| cfg["activeProfileId"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from);
    save_api_key_secret_for(config_file, workspace, None, api_key);
    if let Some(prof) = active.as_deref() {
        save_api_key_secret_for(config_file, workspace, Some(prof), api_key);
    }
}

/// 기동 시 레거시 작업공간 키가 있고 공용 설정 폴더에 없을 때만 1회 단방향 이관하고 Windows DPAPI 로 업그레이드한다(D-1 · BUG-025).
fn sync_api_key_secret(config_file: &str, workspace: &str) {
    let ws = std::path::Path::new(workspace);
    let mut ws_store = connect_engine::config::SecretStore::load(ws);
    if ws_store.upgrade_legacy_entries() {
        let _ = ws_store.save(ws);
    }
    let ws_key = ws_store
        .api_key()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let cfg_dir_opt = std::path::Path::new(config_file)
        .parent()
        .filter(|p| !p.as_os_str().is_empty());
    let cfg_key = cfg_dir_opt.and_then(|d| {
        let mut s = connect_engine::config::SecretStore::load(d);
        if s.upgrade_legacy_entries() {
            let _ = s.save(d);
        }
        s.api_key()
            .map(|k| k.trim().to_string())
            .filter(|k| !k.is_empty())
    });
    if let (Some(k), None) = (ws_key, cfg_key) {
        save_api_key_secret(config_file, workspace, &k);
    }
}

/// 프로필별 또는 공용 저장된 API 키 조회 (연결 검사 · 배지 표시용).
fn lookup_profile_secret_key(config_file: &str, workspace: &str, profile: Option<&str>) -> Option<String> {
    let dirs: Vec<&std::path::Path> = [
        Some(std::path::Path::new(workspace)),
        std::path::Path::new(config_file).parent().filter(|p| !p.as_os_str().is_empty()),
    ]
    .into_iter()
    .flatten()
    .collect();
    if let Some(p) = profile.map(str::trim).filter(|s| !s.is_empty()) {
        for d in &dirs {
            let store = connect_engine::config::SecretStore::load(d);
            if store.has_dedicated_profile_key(p) {
                if let Some(k) = store.api_key_for_profile(Some(p)).filter(|s| !s.trim().is_empty()) {
                    return Some(k);
                }
            }
        }
    }
    for d in &dirs {
        if let Some(k) = connect_engine::config::SecretStore::load(d)
            .api_key()
            .filter(|s| !s.trim().is_empty())
        {
            return Some(k);
        }
    }
    None
}

/// 서버에서 가져온 `models` 목록을 기준으로 현재 설정 파일의 `model` 을 확인하고,
/// 설정된 모델이 비어 있거나 서버 목록에 없으면 활성 프로필 이름과 일치하는 모델(또는 첫 번째 모델)을
/// 자동 선택하여 `config.json` 최상위 `"model"` 및 활성 프로필의 `"model"` 에 동기화한다.
fn resolve_and_sync_model(config_file: &str, models: &[String]) -> String {
    let _guard = config_file::lock();
    let mut cfg = read_config_json(config_file);
    let current = cfg["model"]
        .as_str()
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    // 손상된 설정은 사용자가 복구할 때까지 덮어쓰지 않는다.
    if models.is_empty() || detect_corrupt_config(config_file).is_some() {
        return current;
    }
    if !current.is_empty() && models.iter().any(|m| m == &current) {
        return current;
    }
    let active_prof = cfg["activeProfile"]
        .as_str()
        .or_else(|| cfg["activeProfileId"].as_str())
        .unwrap_or("")
        .trim()
        .to_lowercase();
    let chosen = if !active_prof.is_empty() {
        models
            .iter()
            .find(|m| {
                let ml = m.to_lowercase();
                ml == active_prof || ml.contains(&active_prof) || active_prof.contains(&ml)
            })
            .cloned()
            .unwrap_or_else(|| models[0].clone())
    } else {
        models[0].clone()
    };
    cfg["model"] = Value::String(chosen.clone());
    if let Some(arr) = cfg.get_mut("profiles").and_then(|v| v.as_array_mut()) {
        for p in arr.iter_mut() {
            let pname = p["name"]
                .as_str()
                .or_else(|| p["id"].as_str())
                .unwrap_or("")
                .trim()
                .to_lowercase();
            let pmodel = p["model"].as_str().unwrap_or("").trim();
            if pmodel.is_empty() && (!active_prof.is_empty() && pname == active_prof) {
                p["model"] = Value::String(chosen.clone());
            }
        }
    }
    let _ = config_file::replace(config_file, &cfg.to_string());
    chosen
}

/// 화면의 함수를 JSON 인자 하나로 부른다.
fn eval_call(proxy: &tao::event_loop::EventLoopProxy<Cmd>, function: &str, arg: &Value) -> std::io::Result<()> {
    let escaped = arg.to_string().replace('\\', "\\\\").replace('\'', "\\'");
    let (tx, rx) = mpsc::channel();
    proxy
        .send_event(Cmd::Eval(format!("{function}(JSON.parse('{escaped}'))"), tx))
        .map_err(|e| std::io::Error::other(e.to_string()))?;
    let _ = rx.recv_timeout(Duration::from_secs(5));
    Ok(())
}

/// G-08: 엔진 `ui-attach` 를 태워 파일을 작업공간에 복사하고 `attachment` 이벤트를 얻는다.
fn run_attach(engine_bin: &std::path::Path, workspace: &str, path: &str) -> Value {
    let out = engine_command(engine_bin)
        .arg("ui-attach")
        .arg("--attach-input")
        .arg(path)
        .arg("--cwd")
        .arg(workspace)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output();
    match out {
        Ok(o) if o.status.success() => serde_json::from_str(&String::from_utf8_lossy(&o.stdout))
            .unwrap_or_else(|_| connect_engine::webview_protocol::make_user_message(
                "",
                "첨부 결과를 읽지 못했다",
                "첨부",
                "warning",
            )),
        Ok(o) => {
            let e = String::from_utf8_lossy(&o.stderr).trim().to_string();
            connect_engine::webview_protocol::make_user_message("", &e, "첨부", "warning")
        }
        Err(_) => connect_engine::webview_protocol::make_user_message(
            "",
            "엔진 실행 파일이 없다",
            "첨부",
            "warning",
        ),
    }
}

/// 엔진 `models` stderr 에서 비밀값을 노출하지 않는 안전한 오류 요약 문구를 뽑는다.
fn summarize_models_error(stderr: &str) -> String {
    let lower = stderr.to_ascii_lowercase();
    if lower.contains("401") || lower.contains("unauthorized") {
        "HTTP 401 Unauthorized — API 키를 확인하세요".to_string()
    } else if lower.contains("403") || lower.contains("forbidden") {
        "HTTP 403 Forbidden — API 키 또는 접근 권한을 확인하세요".to_string()
    } else if lower.contains("404") {
        "HTTP 404 — 서버 주소(baseUrl)의 /v1 경로를 확인하세요".to_string()
    } else if lower.contains("500") || lower.contains("502") || lower.contains("503") {
        "LLM 서버 오류 (HTTP 5xx)".to_string()
    } else if lower.contains("error decoding") || lower.contains("invalid json") {
        "서버가 올바른 JSON 모델 목록을 반환하지 않았습니다".to_string()
    } else if lower.contains("timed out") || lower.contains("timeout") {
        "서버 응답 시간 초과".to_string()
    } else {
        "서버에 연결할 수 없습니다".to_string()
    }
}

/// 모델 목록과 실패 사유 — 엔진 `models` 명령을 태워 stdout(목록) · stderr(인증/네트워크 오류)를 함께 읽는다.
fn fetch_models_detailed(
    engine_bin: &std::path::Path,
    config_file: &str,
    workspace: &str,
) -> (Vec<String>, Option<String>) {
    let mut cmd = engine_command(engine_bin);
    cmd.arg("models").arg("--config").arg(config_file);
    if !workspace.trim().is_empty() {
        cmd.arg("--cwd").arg(workspace);
    }
    let out = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output();
    let Ok(o) = out else {
        return (vec![], Some("엔진을 실행하지 못했습니다".to_string()));
    };
    let stdout = String::from_utf8_lossy(&o.stdout);
    let stderr = String::from_utf8_lossy(&o.stderr);
    if o.status.success() {
        let models: Vec<String> = serde_json::from_str::<Value>(&stdout)
            .ok()
            .and_then(|v| {
                v["models"]
                    .as_array()
                    .map(|a| a.iter().filter_map(|m| m.as_str().map(String::from)).collect())
            })
            .unwrap_or_default();
        if models.is_empty() {
            return (
                models,
                Some("연결된 서버에 사용 가능한 모델이 없습니다".to_string()),
            );
        }
        return (models, None);
    }
    (vec![], Some(summarize_models_error(&stderr)))
}

/// 모델 목록 — 엔진 `models` 명령을 한 번 태워 읽는다 (`--config` 와 `--cwd` 를 함께 전달해 시크릿 저장소를 찾게 한다).
fn fetch_models(engine_bin: &std::path::Path, config_file: &str, workspace: &str) -> Vec<String> {
    fetch_models_detailed(engine_bin, config_file, workspace).0
}

/// 서버 프로필 관리창의 [연결 검사] — 엔진 `doctor` 를 태워 도달 여부·HTTP 상태·응답 시간·모델 목록을 확인한다.
/// 폼에 새 API 키를 입력한 경우 임시 설정 파일을 사용해 즉시 검증하고 실행 직후 삭제한다(비밀값 로그 출력 금지).
fn test_profile_connection(
    engine_bin: &std::path::Path,
    config_file: &str,
    workspace: &str,
    m: &Value,
) -> Value {
    let engine = m["engine"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("openai-compat");
    if !connect_engine::schema::ENGINES.contains(&engine) {
        return serde_json::json!({
            "ok": false,
            "error": format!("지원하지 않는 엔진입니다: {engine}"),
            "models": [],
        });
    }
    let base_url = m["baseUrl"].as_str().unwrap_or("").trim();
    if !["http://", "https://", "stub://"]
        .iter()
        .any(|s| base_url.starts_with(s))
    {
        return serde_json::json!({
            "ok": false,
            "error": format!("올바른 서버 주소가 아닙니다: {base_url}"),
            "models": [],
        });
    }
    let model = m["model"].as_str().unwrap_or("").trim();
    let profile_name = m["profileName"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let typed_api_key = m["apiKey"].as_str().unwrap_or("").trim();
    let effective_api_key = if !typed_api_key.is_empty() {
        typed_api_key.to_string()
    } else {
        lookup_profile_secret_key(config_file, workspace, profile_name).unwrap_or_default()
    };

    let mut tmp_cfg: Option<std::path::PathBuf> = None;
    let use_tmp_cfg = !effective_api_key.is_empty() || base_url.starts_with("stub://");
    let cfg_arg = if use_tmp_cfg {
        let p = std::env::temp_dir().join(format!(
            "connect-dt-probe-{}.json",
            uuid::Uuid::new_v4().simple()
        ));
        let payload = serde_json::json!({
            "engine": engine,
            "baseUrl": base_url,
            "model": model,
            "apiKey": effective_api_key,
            "workspace": workspace,
        });
        if std::fs::write(&p, payload.to_string()).is_ok() {
            tmp_cfg = Some(p.clone());
            p.to_string_lossy().into_owned()
        } else {
            config_file.to_string()
        }
    } else {
        config_file.to_string()
    };

    let mut cmd = engine_command(engine_bin);
    cmd.arg("doctor")
        .arg("--config")
        .arg(&cfg_arg)
        .arg("--engine")
        .arg(engine);
    if tmp_cfg.is_none() {
        cmd.arg("--base-url").arg(base_url);
    }
    if !workspace.trim().is_empty() {
        cmd.arg("--cwd").arg(workspace);
    }
    if !model.is_empty() {
        cmd.arg("--model").arg(model);
    }
    let out = cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).output();
    if let Some(p) = tmp_cfg {
        let _ = std::fs::remove_file(p);
    }

    match out {
        Ok(o) => {
            let stdout_str = String::from_utf8_lossy(&o.stdout);
            if let Ok(v) = serde_json::from_str::<Value>(&stdout_str) {
                let reachable = v["serverProbe"].as_str() == Some("reachable")
                    || v["ok"].as_bool() == Some(true);
                let models = v["models"].as_array().cloned().unwrap_or_default();
                let status = v.get("status").cloned().unwrap_or(Value::Null);
                let elapsed_ms = v.get("elapsedMs").cloned().unwrap_or(Value::Null);
                let err = v["error"]
                    .as_str()
                    .map(String::from)
                    .or_else(|| {
                        if reachable {
                            None
                        } else {
                            let s = String::from_utf8_lossy(&o.stderr).trim().to_string();
                            if s.is_empty() {
                                Some("서버에 연결할 수 없습니다.".to_string())
                            } else {
                                Some(s)
                            }
                        }
                    });
                serde_json::json!({
                    "ok": reachable,
                    "status": status,
                    "elapsedMs": elapsed_ms,
                    "models": models,
                    "error": err,
                })
            } else {
                let err = String::from_utf8_lossy(&o.stderr).trim().to_string();
                serde_json::json!({
                    "ok": false,
                    "error": if err.is_empty() { "연결 검사 응답을 해석하지 못했습니다.".to_string() } else { err },
                    "models": [],
                })
            }
        }
        Err(e) => serde_json::json!({
            "ok": false,
            "error": format!("엔진을 실행하지 못했습니다: {e}"),
            "models": [],
        }),
    }
}

/// 웹뷰 승인 · 질문 응답 → 조종 파일. 원본 `permissionDecision.decision` 4종을
/// `remember`(allowAlways) · `rememberForRun`(allowForRun) 로 옮긴다 — allowOnce 는 이번 호출만 허용한다.
fn dispatch_reply(control: &std::path::Path, m: &Value) -> std::io::Result<()> {
    match m["type"].as_str() {
        Some("permissionDecision") => {
            let id = m["requestId"].as_str().unwrap_or("");
            if id.is_empty() {
                return Ok(());
            }
            let decision = m["decision"].as_str().unwrap_or("deny");
            let approved = matches!(decision, "allowOnce" | "allowForRun" | "allowAlways");
            connect_engine::control::write_permission_decision(
                control,
                id,
                approved,
                m["note"].as_str().unwrap_or(""),
                decision == "allowAlways",
                decision == "allowForRun",
            )
        }
        Some("userQuestionDecision") => {
            let id = m["requestId"].as_str().unwrap_or("");
            if id.is_empty() {
                return Ok(());
            }
            connect_engine::control::write_question_response(
                control,
                id,
                m["answer"].as_str().unwrap_or(""),
            )
        }
        _ => Ok(()),
    }
}

/// 민감한 비밀 키 판정 — `maxTokens`/`tokenBudget`/`apiKeyRef` 같은 일반 설정은 가리지 않는다.
fn is_secret_key(key: &str) -> bool {
    let leaf = key.rsplit('.').next().unwrap_or(key).to_lowercase();
    matches!(
        leaf.as_str(),
        "apikey"
            | "api_key"
            | "token"
            | "accesstoken"
            | "access_token"
            | "refreshtoken"
            | "refresh_token"
            | "secret"
            | "password"
            | "credential"
            | "credentials"
    )
}

/// JSON 객체를 재귀적으로 병합한다 (단, 배열·원시값은 덮어쓰고 비밀 키는 건너뛴다).
fn deep_merge_non_secret(dst: &mut Value, src: &Value) {
    let (Some(d_obj), Some(s_obj)) = (dst.as_object_mut(), src.as_object()) else {
        return;
    };
    for (k, v) in s_obj {
        if is_secret_key(k) {
            continue;
        }
        if v.is_object() {
            let entry = d_obj.entry(k.clone()).or_insert_with(|| serde_json::json!({}));
            if !entry.is_object() {
                *entry = serde_json::json!({});
            }
            deep_merge_non_secret(entry, v);
        } else {
            d_obj.insert(k.clone(), v.clone());
        }
    }
}

/// 재귀적으로 민감 키를 마스킹(view)하거나 제거(export)한다.
fn sanitize_json(v: &Value, mask: bool) -> Value {
    match v {
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (k, val) in map {
                if is_secret_key(k) {
                    if mask {
                        out.insert(k.clone(), serde_json::json!("(숨김)"));
                    }
                } else {
                    out.insert(k.clone(), sanitize_json(val, mask));
                }
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(|x| sanitize_json(x, mask)).collect()),
        other => other.clone(),
    }
}

/// VS Code `profiles`(`id`/`label`/`activeProfileId`) 와 데스크톱(`name`/`activeProfile`) 양방향 정규화.
fn normalize_profiles_in_config(cfg: &mut Value) {
    if let Some(arr) = cfg.get_mut("profiles").and_then(|v| v.as_array_mut()) {
        for p in arr.iter_mut() {
            let label_or_id = p["name"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| p["label"].as_str().filter(|s| !s.trim().is_empty()))
                .or_else(|| p["id"].as_str().filter(|s| !s.trim().is_empty()))
                .map(String::from);
            if let Some(nm) = label_or_id {
                if p.get("name").and_then(|v| v.as_str()).unwrap_or("").is_empty() {
                    p["name"] = Value::String(nm.clone());
                }
                if p.get("id").and_then(|v| v.as_str()).unwrap_or("").is_empty() {
                    p["id"] = Value::String(nm.clone());
                }
                if p.get("label").and_then(|v| v.as_str()).unwrap_or("").is_empty() {
                    p["label"] = Value::String(nm);
                }
            }
        }
    }
    let active_id = cfg
        .get("activeProfileId")
        .or_else(|| cfg.get("activeProfile"))
        .and_then(|v| v.as_str())
        .map(String::from);
    if let Some(aid) = active_id {
        if let Some(arr) = cfg.get("profiles").and_then(|v| v.as_array()) {
            if let Some(found) = arr.iter().find(|p| {
                p["id"].as_str() == Some(aid.as_str())
                    || p["name"].as_str() == Some(aid.as_str())
                    || p["label"].as_str() == Some(aid.as_str())
            }) {
                let nm = found["name"].as_str().unwrap_or(&aid).to_string();
                let id = found["id"].as_str().unwrap_or(&nm).to_string();
                let e = found["engine"].as_str().map(String::from);
                let u = found["baseUrl"].as_str().map(String::from);
                let m = found["model"].as_str().map(String::from);
                cfg["activeProfile"] = Value::String(nm);
                cfg["activeProfileId"] = Value::String(id);
                if cfg.get("engine").and_then(|v| v.as_str()).unwrap_or("").is_empty() {
                    if let Some(e) = e { cfg["engine"] = Value::String(e); }
                }
                if cfg.get("baseUrl").and_then(|v| v.as_str()).unwrap_or("").is_empty() {
                    if let Some(u) = u { cfg["baseUrl"] = Value::String(u); }
                }
                if cfg.get("model").and_then(|v| v.as_str()).unwrap_or("").is_empty() {
                    if let Some(m) = m { cfg["model"] = Value::String(m); }
                }
            }
        }
    }
}

/// 웹뷰 `outputVisibility` 메시지 생성 — 설정 파일의 `outputVisibility.*` 값을 그대로 전달.
fn output_visibility_message(config_file: &str) -> Value {
    let mut cfg = read_config_json(config_file);
    connect_engine::config::expand_dotted_keys(&mut cfg);
    let ov = &cfg["outputVisibility"];
    serde_json::json!({
        "type": "outputVisibility",
        "value": {
            "showStatus": ov["showStatus"].as_bool().unwrap_or(true),
            "showToolOutput": ov["showToolOutput"].as_bool().unwrap_or(true),
            "hideNonEssentialTasks": ov["hideNonEssentialTasks"].as_bool().unwrap_or(false),
            "hideNonEssentialMessages": ov["hideNonEssentialMessages"].as_bool().unwrap_or(false),
            "showHiddenSummary": ov["showHiddenSummary"].as_bool().unwrap_or(false),
        }
    })
}

/// 전체 설정 저장 — 핵심 키(열거·스킴 검증 + API 키 SecretStore 분리)와
/// 설정 화면 스키마 한 항목의 형식·범위.
#[derive(Debug, Clone, PartialEq)]
enum SettingRule {
    Boolean,
    Number { min: Option<f64>, max: Option<f64>, optional: bool },
}

/// 설정 화면(`overlay.js` 의 `SCHEMA`)에서 읽은 규칙 — 형식·범위의 출처를 하나로 둔다.
fn setting_rules() -> &'static std::collections::BTreeMap<String, SettingRule> {
    static RULES: std::sync::OnceLock<std::collections::BTreeMap<String, SettingRule>> =
        std::sync::OnceLock::new();
    RULES.get_or_init(|| {
        let line = regex::Regex::new(r#"\{ cat: "[^"]+", key: "([^"]+)", type: "(number|boolean)"([^\n]*)"#)
            .expect("고정 정규식");
        let bound = |rest: &str, name: &str| -> Option<f64> {
            regex::Regex::new(&format!(r"\b{name}: (-?[0-9.]+)"))
                .ok()?
                .captures(rest)?
                .get(1)?
                .as_str()
                .parse()
                .ok()
        };
        line.captures_iter(include_str!("overlay.js"))
            .map(|c| {
                let rest = &c[3];
                let rule = if &c[2] == "boolean" {
                    SettingRule::Boolean
                } else {
                    SettingRule::Number {
                        min: bound(rest, "min"),
                        max: bound(rest, "max"),
                        optional: rest.contains("optional: true"),
                    }
                };
                (c[1].to_string(), rule)
            })
            .collect()
    })
}

fn setting_problem(rule: &SettingRule, value: &Value) -> Option<String> {
    match rule {
        SettingRule::Boolean => (!value.is_boolean()).then(|| "true 또는 false 여야 합니다".to_string()),
        SettingRule::Number { min, max, optional } => {
            if *optional && (value.is_null() || value.as_str() == Some("")) {
                return None;
            }
            let Some(n) = value.as_f64() else {
                return Some("숫자여야 합니다".to_string());
            };
            if let Some(min) = min.filter(|m| n < *m) {
                return Some(format!("{min} 이상이어야 합니다"));
            }
            max.filter(|m| n > *m).map(|max| format!("{max} 이하여야 합니다"))
        }
    }
}

/// `path` 의 값을 지우고, 비게 된 상위 객체도 지운다.
fn remove_setting(root: &mut Value, path: &[&str]) {
    let Some((head, tail)) = path.split_first() else { return };
    let Some(map) = root.as_object_mut() else { return };
    if tail.is_empty() {
        map.remove(*head);
        return;
    }
    if let Some(child) = map.get_mut(*head) {
        remove_setting(child, tail);
        if child.as_object().map(|o| o.is_empty()).unwrap_or(false) {
            map.remove(*head);
        }
    }
}

/// 스키마에 어긋나는 값을 빼고 그 이유를 돌려준다 — 저장하면 같은 설정 파일을 쓰는
/// CLI 가 읽지 못하거나, 조용히 기본값으로 돌아간다 (`BUG-007`).
fn drop_invalid_settings(values: &mut Value) -> Vec<String> {
    let mut problems = Vec::new();
    for (key, rule) in setting_rules() {
        let path: Vec<&str> = key.split('.').collect();
        let found = path.iter().try_fold(&*values, |node, part| node.get(*part));
        let Some(value) = found else { continue };
        if let Some(problem) = setting_problem(rule, value) {
            problems.push(format!("{key}={value} ({problem})"));
            remove_setting(values, &path);
        }
    }
    problems
}

/// VS Code 전체 설정 키(`generation.*`, `runtime.*`, `contextWindow.*`, `outputVisibility.*`,
/// `goal.*`, `plan.*`, `hooks.*`, `integrations.*`, `secondBrain.*`, `skills.*` 등)를 함께 저장한다.
fn save_settings(config_file: &str, workspace: &str, m: &Value) -> (Vec<String>, Vec<String>) {
    use std::path::Path;
    let mut cfg = read_config_json(config_file);
    connect_engine::config::expand_dotted_keys(&mut cfg);

    // 입력 객체 복사본을 만들어 점 표기 키(`"generation.temperature"` 등)를 중첩 구조로 편다.
    let mut incoming = m.clone();
    if let Some(adv) = incoming.get("advanced").cloned() {
        if adv.is_object() {
            let mut adv_expanded = adv;
            connect_engine::config::expand_dotted_keys(&mut adv_expanded);
            deep_merge_non_secret(&mut incoming, &adv_expanded);
        }
    }
    connect_engine::config::expand_dotted_keys(&mut incoming);

    let mut applied = Vec::new();
    let mut rejected = drop_invalid_settings(&mut incoming);
    for key in ["engine", "baseUrl", "model", "permissionMode", "mode", "language", "outputLanguage"] {
        let Some(v) = incoming[key].as_str() else { continue };
        let ok = match key {
            "engine" => connect_engine::schema::ENGINES.contains(&v),
            "permissionMode" => connect_engine::schema::PERMISSION_MODES.contains(&v),
            "mode" => connect_engine::schema::OPERATION_MODES.contains(&v),
            "language" | "outputLanguage" => connect_engine::schema::LANGUAGES.contains(&v),
            "baseUrl" => ["http://", "https://", "stub://"].iter().any(|s| v.starts_with(s)),
            "model" => true,
            _ => !v.trim().is_empty(),
        };
        if ok {
            cfg[key] = Value::String(v.to_string());
            applied.push(key.to_string());
        } else {
            rejected.push(format!("{key}={v}"));
        }
    }
    // 최상위 숫자 설정 (`requestTimeout`, `requestTimeoutMs`, `maxContextFiles`)
    for num_key in ["requestTimeout", "requestTimeoutMs", "maxContextFiles"] {
        if let Some(n) = incoming.get(num_key).and_then(|v| v.as_u64()) {
            cfg[num_key] = serde_json::json!(n);
            applied.push(num_key.to_string());
        }
    }
    // 전체 VS Code 중첩 설정 그룹 병합 (비밀 키 제외 + 열거값/범위 기본 검증)
    const ALLOWED_SECTIONS: &[&str] = &[
        "profiles",
        "activeProfile",
        "activeProfileId",
        "generation",
        "anthropic",
        "smartRouter",
        "permissions",
        "memory",
        "runtime",
        "completionVerification",
        "ambiguityGate",
        "contextWindow",
        "contextStore",
        "toolOutput",
        "retry",
        "compaction",
        "outputVisibility",
        "goal",
        "plan",
        "planFirst",
        "backgroundTasks",
        "parallelAgents",
        "multiEdit",
        "hooks",
        "integrations",
        "secondBrain",
        "skills",
        "tools",
    ];
    for sec in ALLOWED_SECTIONS {
        if let Some(val) = incoming.get(*sec) {
            if val.is_null() {
                continue;
            }
            if *sec == "permissions" {
                if let Some(act) = val
                    .get("nonInteractive")
                    .and_then(|n| n.get("defaultAction"))
                    .and_then(|v| v.as_str())
                {
                    if !matches!(act, "deny" | "auto" | "fail-fast") {
                        rejected.push(format!("permissions.nonInteractive.defaultAction={act}"));
                        continue;
                    }
                }
            }
            if val.is_object() {
                let entry = cfg
                    .as_object_mut()
                    .unwrap()
                    .entry((*sec).to_string())
                    .or_insert_with(|| serde_json::json!({}));
                if !entry.is_object() {
                    *entry = serde_json::json!({});
                }
                deep_merge_non_secret(entry, val);
            } else {
                cfg[*sec] = sanitize_json(val, false);
            }
            applied.push((*sec).to_string());
        }
    }
    normalize_profiles_in_config(&mut cfg);

    // D-08: 작업 폴더 — 이번 선택을 현재 값으로, 최근 목록(최대 5) 에 앞세운다.
    if let Some(w) = incoming["workspace"].as_str().map(|s| s.trim()) {
        if !w.is_empty() {
            if Path::new(w).is_dir() {
                cfg["workspace"] = Value::String(w.to_string());
                push_recent_workspace(&mut cfg, w);
                applied.push("workspace".to_string());
            } else {
                rejected.push(format!("workspace={w} (폴더가 없습니다)"));
            }
        }
    }
    // API 키는 설정 파일 밖으로 (작업공간과 설정 폴더 양쪽 시크릿 저장소에 기록하고 평문 잔여는 지운다).
    if let Some(k) = incoming["apiKey"].as_str().map(|s| s.trim()) {
        if !k.is_empty() {
            let eff_ws = cfg["workspace"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(workspace);
            save_api_key_secret(config_file, eff_ws, k);
            if eff_ws != workspace {
                save_api_key_secret(config_file, workspace, k);
            }
            cfg["apiKey"] = Value::String(String::new());
            applied.push("apiKey".to_string());
        }
    }
    let _ = std::fs::write(config_file, cfg.to_string());
    (applied, rejected)
}

/// 최근 작업 폴더 목록 — 최신 앞, 최대 5, 중복 없음.
fn push_recent_workspace(cfg: &mut Value, path: &str) {
    let mut list: Vec<String> = cfg["recentWorkspaces"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
        .unwrap_or_default();
    list.retain(|p| p != path);
    list.insert(0, path.to_string());
    list.truncate(5);
    cfg["recentWorkspaces"] = Value::Array(list.into_iter().map(Value::String).collect());
}

#[allow(dead_code)]
fn settings_report(config_file: &str, workspace: &str) -> Value {
    connect_engine::webview_protocol::make_settings_changed(&settings_view(config_file, workspace))
}

/// 설정 편집 화면에 보낼 값 — 점표기 키를 중첩 정규화하고 민감한 키만 가린다.
fn settings_view(config_file: &str, workspace: &str) -> Value {
    let mut cfg = read_config_json(config_file);
    connect_engine::config::expand_dotted_keys(&mut cfg);
    normalize_profiles_in_config(&mut cfg);
    let mut sanitized = sanitize_json(&cfg, true);
    let Some(out) = sanitized.as_object_mut() else {
        return serde_json::json!({ "workspace": workspace });
    };
    out.insert("workspace".into(), Value::String(workspace.to_string()));
    out.insert("recentWorkspaces".into(), cfg["recentWorkspaces"].clone());
    out.insert(
        "_enums".into(),
        serde_json::json!({
            "engine": connect_engine::schema::ENGINES,
            "permissionMode": connect_engine::schema::PERMISSION_MODES,
            "mode": connect_engine::schema::OPERATION_MODES,
            "language": connect_engine::schema::LANGUAGES,
            "outputLanguage": connect_engine::schema::LANGUAGES,
            "nonInteractiveAction": ["auto", "deny", "fail-fast"],
            "promptCacheTtl": ["5m", "1h"],
            "compactionBlocks": ["off", "auto"],
            "planDecisionPolicy": ["auto", "ask", "always"],
            "secondBrainRetrievalMode": ["vectorless", "vector", "hybrid"],
        }),
    );
    sanitized
}

/// G-14: 설정 내보내기 — 민감 키를 재귀적으로 뺀 사본만 쓴다 (평문 API 키를 복제하지 않는다).
fn export_settings(config_file: &str, dest: &str) -> std::io::Result<()> {
    if dest.trim().is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "export path is required",
        ));
    }
    let raw = std::fs::read_to_string(config_file)?;
    let cfg: Value = serde_json::from_str(&raw).map_err(std::io::Error::other)?;
    let clean = sanitize_json(&cfg, false);
    std::fs::write(dest, serde_json::to_string_pretty(&clean).unwrap_or_else(|_| clean.to_string()))
}

/// 헤더 select → 설정 파일(및 활성 프로필의 model)에 반영 (다음 엔진 실행부터 적용).
fn apply_select(config_file: &str, m: &Value) -> std::io::Result<()> {
    let key = match m["type"].as_str() {
        Some("modeSelected") => "mode",
        Some("modelSelected") => "model",
        _ => return Ok(()),
    };
    let Some(v) = m[key].as_str() else { return Ok(()) };
    let _guard = config_file::lock();
    let raw = std::fs::read_to_string(config_file)?;
    let mut cfg: Value = serde_json::from_str(&raw).map_err(std::io::Error::other)?;
    cfg[key] = serde_json::json!(v);
    if key == "model" && !v.trim().is_empty() {
        let active_name = cfg["activeProfile"]
            .as_str()
            .or_else(|| cfg["activeProfileId"].as_str())
            .unwrap_or("")
            .to_string();
        if !active_name.is_empty() {
            if let Some(arr) = cfg.get_mut("profiles").and_then(|a| a.as_array_mut()) {
                for p in arr.iter_mut() {
                    if p["name"].as_str() == Some(active_name.as_str())
                        || p["id"].as_str() == Some(active_name.as_str())
                    {
                        p["model"] = serde_json::json!(v);
                    }
                }
            }
        }
    }
    config_file::replace(config_file, &cfg.to_string())
}

fn write_abort(workspace: &str) -> std::io::Result<()> {
    let control_file = desktop_control_file(workspace);
    let inbox = control_file.with_extension("inbox");
    let _ = std::fs::create_dir_all(&inbox);
    let name = format!(
        "{}-{}.json",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        uuid::Uuid::new_v4().simple()
    );
    let path = inbox.join(name);
    let payload = serde_json::json!({
        "prompts": [{ "text": " ", "mode": "abort-redirect" }]
    });
    std::fs::write(&path, payload.to_string())
}

// ── 데스크톱 버튼 실제 기능 구현 (원본 SidebarChatProvider.ts 동등화) ─────────

/// 설정 파일 JSON 안전 로드 헬퍼.
/// 설정 `language`(auto|ko|en)를 화면 로캘로 바꾼다 — ko → "ko-KR", en → "en-US".
/// `auto` 는 None: 웹뷰가 OS 로캘(`navigator.language`)로 정한다 (엔진 `resolve_language` 와 같은 규칙).
fn configured_ui_locale(config_file: &str) -> Option<&'static str> {
    match read_config_json(config_file)["language"].as_str() {
        Some("ko") => Some("ko-KR"),
        Some("en") => Some("en-US"),
        _ => None,
    }
}

fn read_config_json(config_file: &str) -> Value {
    let mut cfg = std::fs::read_to_string(config_file)
        .ok()
        .and_then(|r| serde_json::from_str::<Value>(r.trim_start_matches('\u{feff}')).ok())
        .filter(|v| v.is_object())
        .unwrap_or_else(|| serde_json::json!({}));
    connect_engine::config::normalize_settings_value(&mut cfg);
    cfg
}

/// 헤더 init 용 활성 프로필 객체 — 설정 파일의 `activeProfile` · `engine` · `baseUrl` · `model` 반영.
fn active_profile_object(config_file: &str) -> Value {
    let cfg = read_config_json(config_file);
    let name = cfg["activeProfile"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("local");
    serde_json::json!({
        "id": name,
        "label": name,
        "name": name,
        "engine": cfg["engine"].as_str().unwrap_or("openai-compat"),
        "baseUrl": cfg["baseUrl"].as_str().unwrap_or(""),
        "model": cfg["model"].as_str().unwrap_or(""),
    })
}

/// 엔진 stdout 의 `streamEnd` 이벤트에 `regenerationId` 를 주입해 웹뷰의 "R" 다시 생성 버튼을 활성화한다.
fn augment_stream_message(raw_line: &str, regen_id: &str) -> String {
    let Ok(mut v) = serde_json::from_str::<Value>(raw_line) else {
        return raw_line.to_string();
    };
    if v["type"] == "streamEnd" && v.get("regenerationId").and_then(|r| r.as_str()).unwrap_or("").is_empty() {
        v["regenerationId"] = Value::String(regen_id.to_string());
        return v.to_string();
    }
    raw_line.to_string()
}

/// 다시 생성 (`regenerate`) — 활성 대화에서 마지막 사용자 프롬프트를 가져온다.
fn last_user_prompt(workspace: &str) -> Option<String> {
    let msgs = restored_messages(workspace);
    msgs.iter()
        .rev()
        .find(|m| m["role"] == "user")
        .and_then(|m| m["content"].as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// VS Code 평탄 점표기(`connectCode.model`, `connectCode.permissions.defaultMode` 등)를 중첩 JSON 으로 정규화한다 (`BUG-016`).
fn normalize_imported_settings_map(raw: &Value) -> Value {
    let mut flat = serde_json::Map::new();
    if let Some(obj) = raw.as_object() {
        for (k, v) in obj {
            let stripped = k.strip_prefix("connectCode.").unwrap_or(k.as_str());
            if stripped == "permissions.defaultMode" && !obj.contains_key("permissionMode") && !obj.contains_key("connectCode.permissionMode") {
                flat.insert("permissionMode".to_string(), v.clone());
            } else {
                flat.insert(stripped.to_string(), v.clone());
            }
        }
    }
    let mut val = Value::Object(flat);
    connect_engine::config::expand_dotted_keys(&mut val);
    if val.get("permissionMode").is_none() {
        if let Some(dm) = val.pointer("/permissions/defaultMode").cloned() {
            val["permissionMode"] = dm;
        }
    }
    val
}

/// 설정 가져오기 (`importSettings`) — VS Code 백업(`type: "connect-code-settings"`),
/// `connectCode` 래핑, 평탄 `"connectCode.*"` 점표기, 또는 일반 중첩/점표기 JSON 을 파싱·검증해 현재 설정에 병합한다.
fn import_settings_json(
    config_file: &str,
    workspace: &str,
    raw_json: &str,
) -> Result<(Vec<String>, Vec<String>), String> {
    let parsed: Value = serde_json::from_str(raw_json.trim_start_matches('\u{feff}'))
        .map_err(|e| format!("JSON 형식이 올바르지 않습니다: {e}"))?;
    if !parsed.is_object() {
        return Err("설정 JSON 최상위는 객체여야 합니다.".to_string());
    }
    let inner = if parsed.get("type").and_then(|v| v.as_str()) == Some("connect-code-settings") {
        let raw_settings = parsed
            .get("settings")
            .filter(|v| v.is_object())
            .ok_or_else(|| "VS Code 설정 파일에 'settings' 객체가 없습니다.".to_string())?;
        normalize_imported_settings_map(raw_settings)
    } else if let Some(sc) = parsed.get("connectCode").filter(|v| v.is_object()) {
        normalize_imported_settings_map(sc)
    } else {
        normalize_imported_settings_map(&parsed)
    };
    let (applied, mut rejected) = save_settings(config_file, workspace, &inner);
    if let Some(obj) = inner.as_object() {
        const KNOWN_TOP: &[&str] = &[
            "engine", "baseUrl", "model", "permissionMode", "mode", "language", "outputLanguage",
            "apiKey", "workspace", "clearWorkspace", "advanced",
            "requestTimeout", "requestTimeoutMs", "maxContextFiles",
            "profiles", "activeProfile", "activeProfileId", "generation", "anthropic",
            "smartRouter", "permissions", "memory", "runtime", "completionVerification",
            "ambiguityGate", "contextWindow", "contextStore", "toolOutput", "retry",
            "compaction", "outputVisibility", "goal", "plan", "planFirst", "backgroundTasks",
            "parallelAgents", "multiEdit", "hooks", "integrations", "secondBrain", "skills", "tools",
        ];
        for k in obj.keys() {
            let top = k.split('.').next().unwrap_or(k.as_str());
            if !KNOWN_TOP.contains(&top) && !applied.iter().any(|a| a == top) {
                rejected.push(format!("ignored:{k}"));
            }
        }
    }
    if applied.is_empty() && !rejected.is_empty() {
        return Err(rejected.join(", "));
    }
    Ok((applied, rejected))
}

/// 데스크톱 모드 Think 상태 — 웹뷰(`main.js::renderThinkMode`) 계약에 맞춰 항상 `"auto"` 를 돌려준다.
fn desktop_think_mode_state(configured: &str) -> Value {
    serde_json::json!({
        "configuredMode": configured,
        "alwaysBudget": 32768,
        "availability": "supported",
        "reason": "configured",
        "appliesTo": "next-run",
    })
}

fn configured_context_max_tokens(config_file: &str) -> Option<u64> {
    let mut cfg = read_config_json(config_file);
    connect_engine::config::expand_dotted_keys(&mut cfg);
    cfg["contextWindow"]["maxTokens"]
        .as_u64()
        .or_else(|| cfg["contextTokens"].as_u64())
        .filter(|&n| n > 0)
}

/// 데스크톱 `init` 메시지 — 설정된 사고 수준과 `contextMaxTokens` 를 함께 싣는다.
fn make_desktop_init_with_ctx(
    profile: &Value,
    mode: &str,
    context_max_tokens: Option<u64>,
    think: &str,
) -> Value {
    let mut msg = connect_engine::webview_protocol::make_init(
        profile,
        mode,
        env!("CARGO_PKG_VERSION"),
        context_max_tokens,
        None,
    );
    msg["thinkMode"] = desktop_think_mode_state(think);
    msg
}

#[cfg(test)]
fn make_desktop_init(profile: &Value, mode: &str) -> Value {
    make_desktop_init_with_ctx(profile, mode, None, "auto")
}

fn make_restore_messages(workspace: &str, restored: Vec<Value>) -> Value {
    let estimated_tokens = if restored.is_empty() {
        0
    } else {
        let session_file = desktop_session_file(workspace);
        let full_history = connect_engine::session::export_record(&session_file)
            .and_then(|rec| rec["messages"].as_array().cloned())
            .unwrap_or_default();
        let msgs = if full_history.is_empty() {
            &restored
        } else {
            &full_history
        };
        connect_engine::compact::ContextCompactor::new(Default::default()).total_tokens(msgs)
    };
    serde_json::json!({
        "type": "restoreMessages",
        "value": restored,
        "estimatedTokens": estimated_tokens,
    })
}

/// 화면의 사고 수준 선택지.
const THINK_MODES: [&str; 5] = ["off", "auto", "low", "medium", "xhigh"];

/// 설정의 사고 수준을 화면 선택지로 — 없거나 모르는 값이면 `auto`.
fn current_think_mode(config_file: &str) -> String {
    let configured = read_config_json(config_file)["think"].as_str().unwrap_or("").to_string();
    match configured.as_str() {
        "max" | "high" => "xhigh".to_string(),
        "mid" => "medium".to_string(),
        other if THINK_MODES.contains(&other) => other.to_string(),
        _ => "auto".to_string(),
    }
}

/// 설정에 사고 수준이 없으면 화면이 보이는 값(`auto`)을 적는다 — 적지 않으면 엔진은
/// 사고를 요청하지 않아 화면과 달라진다.
fn seed_think_mode(config_file: &str) {
    if read_config_json(config_file)["think"].as_str().is_none() {
        apply_think_mode(config_file, "auto");
    }
}

/// 고른 사고 수준을 설정에 저장하고 저장된 값을 돌려준다. 선택지가 아니거나 설정이
/// 손상됐으면 아무것도 쓰지 않는다.
fn apply_think_mode(config_file: &str, requested: &str) -> String {
    if THINK_MODES.contains(&requested) && detect_corrupt_config(config_file).is_none() {
        let _guard = config_file::lock();
        let mut cfg = read_config_json(config_file);
        cfg["think"] = Value::String(requested.to_string());
        let _ = config_file::replace(config_file, &cfg.to_string());
    }
    current_think_mode(config_file)
}

/// 대화 이름 바꾸기 (`renameSession`) — `connect-engine ui-session rename <id> b64:<title>`.
fn run_session_rename(
    engine_bin: &std::path::Path,
    workspace: &str,
    id: &str,
    title: &str,
) -> Vec<Value> {
    let session_file = desktop_session_file(workspace);
    let encoded = format!("b64:{}", encode_base64(title.as_bytes()));
    let out = engine_command(engine_bin)
        .arg("ui-session")
        .arg("rename")
        .arg(id)
        .arg(&encoded)
        .arg("--session")
        .arg(&session_file)
        .arg("--cwd")
        .arg(workspace)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output();
    match out {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout)
            .lines()
            .filter(|l| !l.trim().is_empty())
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .collect(),
        Ok(o) => {
            let e = String::from_utf8_lossy(&o.stderr).trim().to_string();
            vec![notice(
                if e.is_empty() { "대화 이름을 바꾸지 못했습니다." } else { &e },
                "세션",
                "warning",
            )]
        }
        Err(e) => vec![notice(&format!("엔진을 실행하지 못했습니다: {e}"), "세션", "warning")],
    }
}

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((input.len() + 2) / 3 * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0];
        let b1 = *chunk.get(1).unwrap_or(&0);
        let b2 = *chunk.get(2).unwrap_or(&0);
        out.push(TABLE[(b0 >> 2) as usize] as char);
        out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(b2 & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// 첨부를 조립하고, 잘린 첨부가 있으면 화면에도 알린다. 조립에 실패하면 지시만 보낸다.
fn attach_and_notify(
    ctx: &Ctx,
    proxy: &tao::event_loop::EventLoopProxy<Cmd>,
    prompt: &str,
    files: &[Value],
) -> String {
    match run_attach_files(&ctx.engine_bin, &ctx.workspace, prompt, files) {
        Some((assembled, notices)) => {
            for message in notices {
                let _ = eval_message(proxy, &notice(&message, "Attachment", "warning"));
            }
            assembled
        }
        None => {
            let _ = eval_message(
                proxy,
                &notice("첨부 파일을 처리하지 못해 지시만 보냅니다.", "Attachment", "warning"),
            );
            prompt.to_string()
        }
    }
}

/// 웹뷰 `promptWithFile.files` 배열 → 임시 JSON → `connect-engine ui-attach` →
/// (조립된 프롬프트, 화면 알림) 반환.
fn run_attach_files(
    engine_bin: &std::path::Path,
    workspace: &str,
    prompt: &str,
    files: &[Value],
) -> Option<(String, Vec<String>)> {
    let tmp_path = std::env::temp_dir().join(format!(
        "connect-dt-attach-{}.json",
        uuid::Uuid::new_v4().simple()
    ));
    let payload = serde_json::json!({ "prompt": prompt, "files": files });
    std::fs::write(&tmp_path, payload.to_string()).ok()?;
    let out = engine_command(engine_bin)
        .arg("ui-attach")
        .arg("--attach-input")
        .arg(&tmp_path)
        .arg("--cwd")
        .arg(workspace)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output();
    let _ = std::fs::remove_file(&tmp_path);
    let o = out.ok()?;
    if !o.status.success() {
        return None;
    }
    let v: Value = serde_json::from_str(&String::from_utf8_lossy(&o.stdout)).ok()?;
    let notices = v["notices"]
        .as_array()
        .map(|a| a.iter().filter_map(|n| n.as_str().map(String::from)).collect())
        .unwrap_or_default();
    v["prompt"].as_str().map(|p| (p.to_string(), notices))
}

/// 설정 파일에 `profiles` 배열이 비어 있으면 현재 최상위 설정으로 기본 항목 1개를 생성한다.
/// VS Code 프로필(`id`/`label`)도 `name` 필드로 정규화해 양방향 호환을 유지한다.
fn ensure_profile_list(cfg: &Value) -> Vec<Value> {
    let mut list: Vec<Value> = cfg["profiles"].as_array().cloned().unwrap_or_default();
    if list.is_empty() {
        let nm = cfg["activeProfile"]
            .as_str()
            .or_else(|| cfg["activeProfileId"].as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("default");
        return vec![serde_json::json!({
            "id": nm,
            "label": nm,
            "name": nm,
            "engine": cfg["engine"].as_str().unwrap_or("openai-compat"),
            "baseUrl": cfg["baseUrl"].as_str().unwrap_or("http://127.0.0.1:8000/v1"),
            "model": cfg["model"].as_str().unwrap_or(""),
        })];
    }
    for p in list.iter_mut() {
        let nm = p["name"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| p["label"].as_str().filter(|s| !s.trim().is_empty()))
            .or_else(|| p["id"].as_str().filter(|s| !s.trim().is_empty()))
            .unwrap_or("default")
            .to_string();
        if p.get("name").and_then(|v| v.as_str()).unwrap_or("").is_empty() {
            p["name"] = Value::String(nm.clone());
        }
        if p.get("id").and_then(|v| v.as_str()).unwrap_or("").is_empty() {
            p["id"] = Value::String(nm);
        }
    }
    list
}

/// 프로필 목록 조회 (`pickEngine` / `pickProfile`) — A-2: 각 프로필별 API 키 저장 여부 포함.
fn profiles_view(config_file: &str, workspace: &str) -> Value {
    let cfg = read_config_json(config_file);
    let mut profiles = ensure_profile_list(&cfg);
    let ws_store = connect_engine::config::SecretStore::load(std::path::Path::new(workspace));
    let cfg_store = std::path::Path::new(config_file)
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(connect_engine::config::SecretStore::load);
    let has_shared = ws_store.api_key().filter(|s| !s.trim().is_empty()).is_some()
        || cfg_store
            .as_ref()
            .and_then(|s| s.api_key())
            .filter(|s| !s.trim().is_empty())
            .is_some();
    for p in profiles.iter_mut() {
        let nm = p["name"].as_str().unwrap_or("");
        let has_ded = ws_store.has_dedicated_profile_key(nm)
            || cfg_store.as_ref().map(|s| s.has_dedicated_profile_key(nm)).unwrap_or(false);
        p["hasDedicatedKey"] = Value::Bool(has_ded);
        p["hasApiKey"] = Value::Bool(has_ded || has_shared);
    }
    let active = cfg["activeProfile"]
        .as_str()
        .filter(|s| !s.is_empty() && profiles.iter().any(|p| p["name"].as_str() == Some(*s)))
        .or_else(|| profiles.first().and_then(|p| p["name"].as_str()))
        .unwrap_or("default")
        .to_string();
    serde_json::json!({
        "profiles": profiles,
        "activeProfile": active,
        "_enums": { "engine": connect_engine::schema::ENGINES },
    })
}

fn select_profile(config_file: &str, name: &str) -> Result<(), String> {
    let mut cfg = read_config_json(config_file);
    let list = ensure_profile_list(&cfg);
    let found = list
        .iter()
        .find(|p| p["name"].as_str() == Some(name))
        .cloned()
        .ok_or_else(|| format!("프로필을 찾을 수 없습니다: {name}"))?;
    cfg["profiles"] = Value::Array(list);
    cfg["activeProfile"] = Value::String(name.to_string());
    cfg["activeProfileId"] = Value::String(name.to_string());
    if let Some(e) = found["engine"].as_str() {
        cfg["engine"] = Value::String(e.to_string());
    }
    if let Some(u) = found["baseUrl"].as_str() {
        cfg["baseUrl"] = Value::String(u.to_string());
    }
    if let Some(m) = found["model"].as_str() {
        cfg["model"] = Value::String(m.to_string());
    }
    std::fs::write(config_file, cfg.to_string()).map_err(|e| e.to_string())
}

fn add_profile(config_file: &str, workspace: &str, m: &Value) -> Result<String, String> {
    let name = m["name"].as_str().unwrap_or("").trim();
    if name.is_empty() {
        return Err("프로필 이름이 비어 있습니다.".to_string());
    }
    let engine = m["engine"].as_str().unwrap_or("openai-compat");
    if !connect_engine::schema::ENGINES.contains(&engine) {
        return Err(format!("지원하지 않는 엔진: {engine}"));
    }
    let base_url = m["baseUrl"].as_str().unwrap_or("").trim();
    if !["http://", "https://", "stub://"].iter().any(|s| base_url.starts_with(s)) {
        return Err(format!("올바른 서버 주소가 아닙니다: {base_url}"));
    }
    let model = m["model"].as_str().unwrap_or("").trim();
    let mut cfg = read_config_json(config_file);
    let mut list = ensure_profile_list(&cfg);
    list.retain(|p| p["name"].as_str() != Some(name));
    list.push(serde_json::json!({
        "id": name,
        "label": name,
        "name": name,
        "engine": engine,
        "baseUrl": base_url,
        "model": model,
    }));
    cfg["profiles"] = Value::Array(list);
    if m["applyNow"].as_bool().unwrap_or(true) {
        cfg["activeProfile"] = Value::String(name.to_string());
        cfg["activeProfileId"] = Value::String(name.to_string());
        cfg["engine"] = Value::String(engine.to_string());
        cfg["baseUrl"] = Value::String(base_url.to_string());
        cfg["model"] = Value::String(model.to_string());
    }
    if let Some(k) = m["apiKey"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
        save_api_key_secret_for(config_file, workspace, Some(name), k);
        if m["applyNow"].as_bool().unwrap_or(true) {
            save_api_key_secret_for(config_file, workspace, None, k);
        }
    }
    std::fs::write(config_file, cfg.to_string()).map_err(|e| e.to_string())?;
    Ok(name.to_string())
}

/// 기존 서버 프로필 수정 및 이름 변경 (`originalName` → `name`).
fn update_profile(config_file: &str, workspace: &str, m: &Value) -> Result<String, String> {
    let orig = m["originalName"].as_str().unwrap_or("").trim();
    let new_name = m["name"].as_str().unwrap_or("").trim();
    if orig.is_empty() || new_name.is_empty() {
        return Err("프로필 이름이 비어 있습니다.".to_string());
    }
    let engine = m["engine"].as_str().unwrap_or("openai-compat");
    if !connect_engine::schema::ENGINES.contains(&engine) {
        return Err(format!("지원하지 않는 엔진: {engine}"));
    }
    let base_url = m["baseUrl"].as_str().unwrap_or("").trim();
    if !["http://", "https://", "stub://"].iter().any(|s| base_url.starts_with(s)) {
        return Err(format!("올바른 서버 주소가 아닙니다: {base_url}"));
    }
    let model = m["model"].as_str().unwrap_or("").trim();
    let mut cfg = read_config_json(config_file);
    let mut list = ensure_profile_list(&cfg);
    let Some(pos) = list.iter().position(|p| p["name"].as_str() == Some(orig)) else {
        return Err(format!("수정할 프로필을 찾을 수 없습니다: {orig}"));
    };
    if orig != new_name && list.iter().any(|p| p["name"].as_str() == Some(new_name)) {
        return Err(format!("이미 같은 이름의 프로필이 있습니다: {new_name}"));
    }
    list[pos] = serde_json::json!({
        "id": new_name,
        "label": new_name,
        "name": new_name,
        "engine": engine,
        "baseUrl": base_url,
        "model": model,
    });
    let prev_active = cfg["activeProfile"]
        .as_str()
        .or_else(|| cfg["activeProfileId"].as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(orig)
        .to_string();
    let apply_now = m["applyNow"].as_bool().unwrap_or(false);
    if prev_active == orig || apply_now {
        cfg["activeProfile"] = Value::String(new_name.to_string());
        cfg["activeProfileId"] = Value::String(new_name.to_string());
        cfg["engine"] = Value::String(engine.to_string());
        cfg["baseUrl"] = Value::String(base_url.to_string());
        cfg["model"] = Value::String(model.to_string());
    }
    cfg["profiles"] = Value::Array(list);
    // A-2: 프로필 이름 변경 시 기존 전용 API 키를 새 이름으로 이관한다.
    if orig != new_name {
        if let Some(existing_key) = lookup_profile_secret_key(config_file, workspace, Some(orig)) {
            let ws_store = connect_engine::config::SecretStore::load(std::path::Path::new(workspace));
            let cfg_has = std::path::Path::new(config_file)
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .map(|d| connect_engine::config::SecretStore::load(d).has_dedicated_profile_key(orig))
                .unwrap_or(false);
            if ws_store.has_dedicated_profile_key(orig) || cfg_has {
                save_api_key_secret_for(config_file, workspace, Some(new_name), &existing_key);
            }
        }
    }
    if let Some(k) = m["apiKey"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
        save_api_key_secret_for(config_file, workspace, Some(new_name), k);
        if prev_active == orig || apply_now {
            save_api_key_secret_for(config_file, workspace, None, k);
        }
    }
    std::fs::write(config_file, cfg.to_string()).map_err(|e| e.to_string())?;
    Ok(new_name.to_string())
}

fn delete_profile(config_file: &str, name: &str) -> Result<(), String> {
    let mut cfg = read_config_json(config_file);
    let mut list: Vec<Value> = cfg["profiles"].as_array().cloned().unwrap_or_default();
    if list.len() <= 1 {
        return Err("마지막 프로필은 삭제할 수 없습니다.".to_string());
    }
    list.retain(|p| p["name"].as_str() != Some(name));
    if cfg["activeProfile"].as_str() == Some(name) || cfg["activeProfileId"].as_str() == Some(name) {
        if let Some(first) = list.first() {
            if let Some(n) = first["name"].as_str().or_else(|| first["id"].as_str()) {
                cfg["activeProfile"] = Value::String(n.to_string());
                cfg["activeProfileId"] = Value::String(n.to_string());
            }
            if let Some(e) = first["engine"].as_str() {
                cfg["engine"] = Value::String(e.to_string());
            }
            if let Some(u) = first["baseUrl"].as_str() {
                cfg["baseUrl"] = Value::String(u.to_string());
            }
            if let Some(m) = first["model"].as_str() {
                cfg["model"] = Value::String(m.to_string());
            }
        }
    }
    cfg["profiles"] = Value::Array(list);
    std::fs::write(config_file, cfg.to_string()).map_err(|e| e.to_string())
}

/// 스킬 관리 (`manageSkills`) — 등록된 `skills.paths` · `skills.disabled` · 로드된 `SKILL.md` 전체 정보 조회.
fn skills_view(config_file: &str, workspace: &str) -> Value {
    let cfg = read_config_json(config_file);
    let paths: Vec<String> = cfg
        .get("skills")
        .and_then(|s| s.get("paths"))
        .and_then(|a| a.as_array())
        .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
        .unwrap_or_default();
    let disabled: Vec<String> = cfg
        .get("skills")
        .and_then(|s| s.get("disabled"))
        .and_then(|a| a.as_array())
        .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
        .unwrap_or_default();
    let disabled_lower: std::collections::HashSet<String> = disabled
        .iter()
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty())
        .collect();

    let mut roots: Vec<std::path::PathBuf> = vec![std::path::Path::new(workspace).join(".connect-code").join("skills")];
    for p in &paths {
        roots.push(std::path::PathBuf::from(p));
    }
    // integrations.plugins.paths 에 등록된 플러그인/마켓플레이스(.claude-plugin/marketplace.json 등)의 스킬 경로도 합류.
    let plugins_enabled = cfg
        .pointer("/integrations/plugins/enabled")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    if plugins_enabled {
        if let Some(ppaths) = cfg
            .pointer("/integrations/plugins/paths")
            .and_then(|a| a.as_array())
        {
            let ws_path = std::path::Path::new(workspace);
            let resolved_paths: Vec<std::path::PathBuf> = ppaths
                .iter()
                .filter_map(|v| v.as_str())
                .map(|p| {
                    let pb = std::path::PathBuf::from(p);
                    if pb.is_absolute() { pb } else { ws_path.join(pb) }
                })
                .collect();
            let mut loader = connect_engine::plugin::PluginLoader::new();
            for plugin in loader.load(&resolved_paths).loaded {
                if !plugin.skill_paths.is_empty() {
                    for sp in plugin.skill_paths {
                        roots.push(std::path::PathBuf::from(sp));
                    }
                } else if let Some(root) = plugin.root_directory {
                    roots.push(std::path::Path::new(&root).join("skills"));
                }
            }
        }
    }
    let mut loaded = Vec::new();
    let mut seen_paths = std::collections::HashSet::new();
    for root in roots {
        if root.is_file() {
            push_skill_detail(&root, &disabled_lower, &mut seen_paths, &mut loaded);
        } else if root.is_dir() {
            collect_skills_in_dir(&root, &disabled_lower, &mut seen_paths, &mut loaded, 0);
        }
    }
    let claude_home = if cfg!(test) { Some(std::path::Path::new(workspace)) } else { None };
    let include_global = connect_engine::claude_compat::auto_load_global_claude_plugins(&cfg);
    for rec in connect_engine::claude_compat::discover_claude_skills_scoped(
        std::path::Path::new(workspace),
        claude_home,
        include_global,
    ) {
        push_skill_detail(std::path::Path::new(&rec.path), &disabled_lower, &mut seen_paths, &mut loaded);
    }
    // 번들 기본 스킬 (바이너리에 내장 · 추출) — 같은 이름의 사용자 스킬이 있으면 그쪽이 우선.
    // (cfg!(test): 단위 시험이 실제 사용자 폴더에 추출하지 않도록 끈다 — `claude_home` 과 같은 규칙.)
    if !cfg!(test) && cfg.pointer("/skills/bundled").and_then(|v| v.as_bool()) != Some(false) {
        if let Some(root) = connect_engine::bundled_skills::root(None) {
            let known: std::collections::HashSet<String> = loaded
                .iter()
                .filter_map(|s| s["name"].as_str().map(|n| n.to_lowercase()))
                .collect();
            let mut bundled = Vec::new();
            collect_skills_in_dir(&root, &disabled_lower, &mut seen_paths, &mut bundled, 0);
            loaded.extend(
                bundled
                    .into_iter()
                    .filter(|s| !s["name"].as_str().map(|n| known.contains(&n.to_lowercase())).unwrap_or(false)),
            );
        }
    }
    let enabled_count = loaded.iter().filter(|s| s["enabled"] == true).count();
    let total_count = loaded.len();
    serde_json::json!({
        "paths": paths,
        "disabled": disabled,
        "loaded": loaded,
        "enabledCount": enabled_count,
        "totalCount": total_count,
    })
}

fn push_skill_detail(
    path: &std::path::Path,
    disabled_lower: &std::collections::HashSet<String>,
    seen_paths: &mut std::collections::HashSet<String>,
    out: &mut Vec<Value>,
) {
    let key = std::fs::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .to_lowercase();
    if !seen_paths.insert(key) {
        return;
    }
    if let Some(sk) = parse_skill_detail(path, disabled_lower) {
        out.push(sk);
    }
}

fn collect_skills_in_dir(
    dir: &std::path::Path,
    disabled_lower: &std::collections::HashSet<String>,
    seen_paths: &mut std::collections::HashSet<String>,
    out: &mut Vec<Value>,
    depth: usize,
) {
    if depth > 3 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_file()
            && p.file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.eq_ignore_ascii_case("SKILL.md"))
                .unwrap_or(false)
        {
            push_skill_detail(&p, disabled_lower, seen_paths, out);
        } else if p.is_dir() {
            collect_skills_in_dir(&p, disabled_lower, seen_paths, out, depth + 1);
        }
    }
}

fn parse_skill_detail(
    path: &std::path::Path,
    disabled_lower: &std::collections::HashSet<String>,
) -> Option<Value> {
    let raw = std::fs::read_to_string(path).ok()?;
    let trimmed = raw.trim_start_matches('\u{feff}');
    let mut name = path
        .parent()
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "skill".to_string());
    let mut desc = String::new();
    let body: String;

    let lines: Vec<&str> = trimmed.lines().collect();
    let parse_yaml_header = |hdr_lines: &[&str]| -> (Option<String>, Option<String>) {
        let mut parsed_name = None;
        let mut parsed_desc = None;
        let mut i = 0usize;
        while i < hdr_lines.len() {
            let line = hdr_lines[i];
            let t = line.trim();
            if let Some(v) = t.strip_prefix("name:") {
                let v = v.trim().trim_matches('"').trim_matches('\'');
                if !v.is_empty() {
                    parsed_name = Some(v.to_string());
                }
            } else if let Some(v) = t.strip_prefix("description:") {
                let val = v.trim();
                if matches!(val, ">" | ">-" | ">+" | "|" | "|-" | "|+") {
                    let fold = val.starts_with('>');
                    let mut collected = Vec::new();
                    let mut j = i + 1;
                    while j < hdr_lines.len() {
                        let next_raw = hdr_lines[j];
                        if next_raw.trim().is_empty() {
                            if !fold && !collected.is_empty() {
                                collected.push(String::new());
                            }
                            j += 1;
                            continue;
                        }
                        if next_raw.starts_with(' ') || next_raw.starts_with('\t') {
                            collected.push(next_raw.trim().to_string());
                            j += 1;
                        } else {
                            break;
                        }
                    }
                    let joined = if fold {
                        collected.join(" ")
                    } else {
                        collected.join("\n")
                    };
                    parsed_desc = Some(joined.trim().to_string());
                    i = j;
                    continue;
                } else {
                    parsed_desc = Some(val.trim_matches('"').trim_matches('\'').to_string());
                }
            }
            i += 1;
        }
        (parsed_name, parsed_desc)
    };
    if lines.first().map(|l| l.trim()) == Some("---") {
        if let Some(end_idx) = lines.iter().skip(1).position(|l| l.trim() == "---") {
            let (n_opt, d_opt) = parse_yaml_header(&lines[1..=end_idx]);
            if let Some(n) = n_opt { name = n; }
            if let Some(d) = d_opt { desc = d; }
            body = lines[(end_idx + 2)..].join("\n").trim_start_matches('\n').to_string();
        } else {
            body = trimmed.to_string();
        }
    } else {
        let (n_opt, d_opt) = parse_yaml_header(&lines[..lines.len().min(20)]);
        if let Some(n) = n_opt { name = n; }
        if let Some(d) = d_opt { desc = d; }
        body = trimmed.to_string();
    }
    let enabled = !disabled_lower.contains(&name.trim().to_lowercase());
    Some(serde_json::json!({
        "name": name,
        "description": desc,
        "body": body,
        "path": path.to_string_lossy(),
        "enabled": enabled,
    }))
}

fn format_skill_markdown(name: &str, description: &str, body: &str) -> String {
    let safe_name = name.replace(['\r', '\n'], " ").trim().to_string();
    let safe_desc = description.replace(['\r', '\n'], " ").trim().to_string();
    format!("---\nname: {safe_name}\ndescription: {safe_desc}\n---\n\n{}\n", body.trim_end())
}

fn skill_slug(name: &str) -> String {
    let mut slug = String::new();
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            slug.push(ch.to_ascii_lowercase());
        } else if ch.is_whitespace() {
            if !slug.ends_with('-') {
                slug.push('-');
            }
        }
    }
    let slug = slug.trim_matches('-').to_string();
    if slug.is_empty() {
        format!("skill-{}", connect_engine::session::epoch_secs())
    } else {
        slug
    }
}

/// 개별 스킬 적용 ON/OFF 토글 (`skills.disabled` 갱신).
fn set_skill_enabled(config_file: &str, skill_name: &str, enabled: bool) -> Result<(), String> {
    let mut cfg = read_config_json(config_file);
    let mut disabled: Vec<String> = cfg
        .get("skills")
        .and_then(|s| s.get("disabled"))
        .and_then(|a| a.as_array())
        .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
        .unwrap_or_default();
    let target = skill_name.trim().to_lowercase();
    disabled.retain(|n| n.trim().to_lowercase() != target);
    if !enabled {
        disabled.push(skill_name.trim().to_string());
    }
    if !cfg["skills"].is_object() {
        cfg["skills"] = serde_json::json!({});
    }
    cfg["skills"]["disabled"] = Value::Array(disabled.into_iter().map(Value::String).collect());
    std::fs::write(config_file, cfg.to_string()).map_err(|e| e.to_string())
}

/// 전체 스킬 일괄 적용 / 일괄 해제.
fn set_all_skills_enabled(config_file: &str, workspace: &str, enabled: bool) -> Result<(), String> {
    let view = skills_view(config_file, workspace);
    let mut cfg = read_config_json(config_file);
    if !cfg["skills"].is_object() {
        cfg["skills"] = serde_json::json!({});
    }
    if enabled {
        cfg["skills"]["disabled"] = Value::Array(Vec::new());
    } else {
        let all_names: Vec<Value> = view["loaded"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|s| s["name"].as_str().map(|n| Value::String(n.to_string())))
                    .collect()
            })
            .unwrap_or_default();
        cfg["skills"]["disabled"] = Value::Array(all_names);
    }
    std::fs::write(config_file, cfg.to_string()).map_err(|e| e.to_string())
}

/// 새 스킬 생성 — `<workspace>/.connect-code/skills/<slug>/SKILL.md`.
fn create_skill(workspace: &str, m: &Value) -> Result<String, String> {
    let name = m["name"].as_str().unwrap_or("").trim();
    if name.is_empty() {
        return Err("스킬 이름이 비어 있습니다.".to_string());
    }
    let desc = m["description"].as_str().unwrap_or("").trim();
    let body = m["body"].as_str().unwrap_or("");
    let slug = skill_slug(name);
    let dir = std::path::Path::new(workspace)
        .join(".connect-code")
        .join("skills")
        .join(&slug);
    let file = dir.join("SKILL.md");
    if file.exists() {
        return Err(format!("이미 같은 폴더의 스킬이 존재합니다: {}", file.display()));
    }
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    std::fs::write(&file, format_skill_markdown(name, desc, body)).map_err(|e| e.to_string())?;
    Ok(name.to_string())
}

/// 기존 스킬 파일(`SKILL.md`) 내용 수정 및 이름 변경.
fn update_skill(config_file: &str, m: &Value) -> Result<String, String> {
    let path_str = m["path"].as_str().unwrap_or("").trim();
    let new_name = m["name"].as_str().unwrap_or("").trim();
    if path_str.is_empty() || !std::path::Path::new(path_str).is_file() {
        return Err(format!("수정할 스킬 파일을 찾을 수 없습니다: {path_str}"));
    }
    if new_name.is_empty() {
        return Err("스킬 이름이 비어 있습니다.".to_string());
    }
    let desc = m["description"].as_str().unwrap_or("").trim();
    let body = m["body"].as_str().unwrap_or("");
    std::fs::write(path_str, format_skill_markdown(new_name, desc, body))
        .map_err(|e| format!("스킬 파일을 저장하지 못했습니다: {e}"))?;

    // 이름이 바뀌었다면 `skills.disabled` 목록의 이름도 함께 갱신한다.
    let orig_name = m["originalName"].as_str().unwrap_or("").trim();
    if !orig_name.is_empty() && orig_name.to_lowercase() != new_name.to_lowercase() {
        let mut cfg = read_config_json(config_file);
        if let Some(arr) = cfg
            .get_mut("skills")
            .and_then(|s| s.get_mut("disabled"))
            .and_then(|d| d.as_array_mut())
        {
            let mut changed = false;
            for item in arr.iter_mut() {
                if item.as_str().map(|s| s.eq_ignore_ascii_case(orig_name)).unwrap_or(false) {
                    *item = Value::String(new_name.to_string());
                    changed = true;
                }
            }
            if changed {
                let _ = std::fs::write(config_file, cfg.to_string());
            }
        }
    }
    Ok(new_name.to_string())
}

fn add_skill_path(config_file: &str, skill_path: &str) -> Result<(), String> {
    if skill_path.is_empty() || !std::path::Path::new(skill_path).exists() {
        return Err(format!("스킬 경로를 찾을 수 없습니다: {skill_path}"));
    }
    let mut cfg = read_config_json(config_file);
    let mut list: Vec<String> = cfg
        .get("skills")
        .and_then(|s| s.get("paths"))
        .and_then(|a| a.as_array())
        .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
        .unwrap_or_default();
    if !list.iter().any(|p| p == skill_path) {
        list.push(skill_path.to_string());
    }
    if !cfg["skills"].is_object() {
        cfg["skills"] = serde_json::json!({});
    }
    cfg["skills"]["paths"] = Value::Array(list.into_iter().map(Value::String).collect());
    std::fs::write(config_file, cfg.to_string()).map_err(|e| e.to_string())
}

fn update_skill_path(config_file: &str, old_path: &str, new_path: &str) -> Result<(), String> {
    if new_path.is_empty() || !std::path::Path::new(new_path).exists() {
        return Err(format!("변경할 스킬 경로를 찾을 수 없습니다: {new_path}"));
    }
    let mut cfg = read_config_json(config_file);
    let mut list: Vec<String> = cfg
        .get("skills")
        .and_then(|s| s.get("paths"))
        .and_then(|a| a.as_array())
        .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
        .unwrap_or_default();
    let Some(pos) = list.iter().position(|p| p == old_path) else {
        return Err(format!("기존 스킬 경로를 찾을 수 없습니다: {old_path}"));
    };
    list[pos] = new_path.to_string();
    // 중복 제거(순서 유지)
    let mut dedup = Vec::new();
    for p in list {
        if !dedup.contains(&p) {
            dedup.push(p);
        }
    }
    if !cfg["skills"].is_object() {
        cfg["skills"] = serde_json::json!({});
    }
    cfg["skills"]["paths"] = Value::Array(dedup.into_iter().map(Value::String).collect());
    std::fs::write(config_file, cfg.to_string()).map_err(|e| e.to_string())
}

fn remove_skill_path(config_file: &str, skill_path: &str) -> Result<(), String> {
    let mut cfg = read_config_json(config_file);
    let mut list: Vec<String> = cfg
        .get("skills")
        .and_then(|s| s.get("paths"))
        .and_then(|a| a.as_array())
        .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
        .unwrap_or_default();
    list.retain(|p| p != skill_path);
    if !cfg["skills"].is_object() {
        cfg["skills"] = serde_json::json!({});
    }
    cfg["skills"]["paths"] = Value::Array(list.into_iter().map(Value::String).collect());
    std::fs::write(config_file, cfg.to_string()).map_err(|e| e.to_string())
}

/// Second Brain 폴더 조회/저장 (`selectSecondBrainFolder`).
fn second_brain_view(config_file: &str) -> Value {
    let cfg = read_config_json(config_file);
    let p = cfg
        .get("secondBrain")
        .and_then(|s| s.get("path"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    serde_json::json!({ "path": p })
}

fn save_second_brain_path(config_file: &str, path: &str) -> Result<(), String> {
    if !path.is_empty() && !std::path::Path::new(path).is_dir() {
        return Err(format!("폴더가 존재하지 않습니다: {path}"));
    }
    let mut cfg = read_config_json(config_file);
    if !cfg["secondBrain"].is_object() {
        cfg["secondBrain"] = serde_json::json!({});
    }
    cfg["secondBrain"]["path"] = Value::String(path.to_string());
    std::fs::write(config_file, cfg.to_string()).map_err(|e| e.to_string())
}

// ── 좌측 작업 폴더 & 파일 탐색기 패널 ──────────────────────────────────────────

const MAX_WORKSPACE_ENTRIES: usize = 500;
const MAX_WORKSPACE_DEPTH: usize = 4;

fn send_workspace_tree(ctx: &Ctx, proxy: &tao::event_loop::EventLoopProxy<Cmd>) {
    send_tree_report(proxy, &workspace_tree_view(&ctx.config_file, &ctx.workspace));
}

fn send_tree_report(proxy: &tao::event_loop::EventLoopProxy<Cmd>, view: &Value) {
    let _ = eval_call(
        proxy,
        "window.__connectDesktop && window.__connectDesktop.updateWorkspaceTree",
        view,
    );
}

/// 파일 목록을 다른 작업을 막지 않고 보낸다. `git` 은 한 번 부르는 데 1초가 넘는 PC 가 있어
/// 목록을 먼저 보이고 브랜치 · 변경 표시는 뒤에 채운다 (BUG-004 · BUG-010).
fn spawn_workspace_tree(ctx: &Ctx, proxy: &tao::event_loop::EventLoopProxy<Cmd>) {
    let ctx = ctx.clone();
    let proxy = proxy.clone();
    thread::spawn(move || {
        let mut quick = workspace_tree_report(&ctx.config_file, &ctx.workspace, Default::default());
        quick["gitPending"] = Value::Bool(true);
        send_tree_report(&proxy, &quick);
        send_workspace_tree(&ctx, &proxy);
    });
}

fn switch_workspace(config_file: &str, target: &str) -> Result<String, String> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return Err("작업 폴더 경로가 비어 있습니다.".to_string());
    }
    let p = std::path::Path::new(trimmed);
    if !p.is_dir() {
        return Err(format!("폴더를 찾을 수 없습니다: {trimmed}"));
    }
    let normalized = std::fs::canonicalize(p)
        .map(|cp| {
            let s = cp.to_string_lossy().into_owned();
            s.strip_prefix(r"\\?\").unwrap_or(&s).to_string()
        })
        .unwrap_or_else(|_| trimmed.to_string());
    let _guard = config_file::lock();
    let mut cfg = read_config_json(config_file);
    cfg["workspace"] = Value::String(normalized.clone());
    push_recent_workspace(&mut cfg, &normalized);
    config_file::replace(config_file, &cfg.to_string()).map_err(|e| e.to_string())?;
    Ok(normalized)
}

fn pick_folder_dialog(initial_dir: &str) -> Option<String> {
    #[cfg(target_os = "windows")]
    {
        let escaped_dir = initial_dir.replace('\'', "''");
        let ps = format!(
            "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; \
             Add-Type -AssemblyName System.Windows.Forms; \
             $d = New-Object System.Windows.Forms.FolderBrowserDialog; \
             $d.Description = 'Connect Code 작업 폴더 선택'; \
             $d.ShowNewFolderButton = $true; \
             if (Test-Path -LiteralPath '{escaped_dir}') {{ $d.SelectedPath = '{escaped_dir}' }}; \
             if ($d.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) {{ Write-Output $d.SelectedPath }}"
        );
        let out = workspace_ops::hide_console_window(&mut Command::new("powershell"))
            .args(["-NoProfile", "-STA", "-Command", &ps])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if s.is_empty() {
            None
        } else {
            Some(s)
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = initial_dir;
        None
    }
}

fn workspace_tree_view(config_file: &str, workspace: &str) -> Value {
    let git = workspace_ops::git_workspace_status(workspace);
    workspace_tree_report(config_file, workspace, git)
}

fn workspace_tree_report(
    config_file: &str,
    workspace: &str,
    (git_branch, git_status_map): (Option<String>, HashMap<String, String>),
) -> Value {
    let cfg = read_config_json(config_file);
    let recent: Vec<String> = cfg["recentWorkspaces"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
        .unwrap_or_default();
    let root = std::path::Path::new(workspace);
    let folder_name = root
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| workspace.to_string());
    let mut count = 0usize;
    let mut truncated = false;
    let tree = if root.is_dir() {
        scan_workspace_dir(root, root, 0, &mut count, &mut truncated, &git_status_map)
    } else {
        Vec::new()
    };
    serde_json::json!({
        "workspace": workspace,
        "folderName": folder_name,
        "gitBranch": git_branch,
        "recentWorkspaces": recent,
        "tree": tree,
        "totalEntries": count,
        "truncated": truncated,
    })
}

fn is_ignored_dir(name: &str) -> bool {
    matches!(
        name,
        ".git"
            | "target"
            | "node_modules"
            | ".connect-code"
            | "control.inbox"
            | "LOG"
            | "dist"
            | "out"
            | ".vs"
            | ".idea"
            | "__pycache__"
            | ".next"
            | "build"
    )
}

fn is_ignored_runtime_file(name: &str, depth: usize) -> bool {
    depth == 0 && matches!(name, "session.json" | "control.json")
}

fn scan_workspace_dir(
    root: &std::path::Path,
    dir: &std::path::Path,
    depth: usize,
    count: &mut usize,
    truncated: &mut bool,
    git_map: &HashMap<String, String>,
) -> Vec<Value> {
    if depth >= MAX_WORKSPACE_DEPTH || *count >= MAX_WORKSPACE_ENTRIES {
        if *count >= MAX_WORKSPACE_ENTRIES {
            *truncated = true;
        }
        return Vec::new();
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    for entry in rd.flatten() {
        let p = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.is_empty() {
            continue;
        }
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_dir() {
            if is_ignored_dir(&name) {
                continue;
            }
            dirs.push((name, p));
        } else if ft.is_file() {
            if is_ignored_runtime_file(&name, depth) {
                continue;
            }
            let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
            files.push((name, p, size));
        }
    }
    dirs.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
    files.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));

    let mut out = Vec::new();
    for (name, p) in dirs {
        if *count >= MAX_WORKSPACE_ENTRIES {
            *truncated = true;
            break;
        }
        *count += 1;
        let rel = p
            .strip_prefix(root)
            .unwrap_or(&p)
            .to_string_lossy()
            .replace('\\', "/");
        let children = scan_workspace_dir(root, &p, depth + 1, count, truncated, git_map);
        out.push(serde_json::json!({
            "name": name,
            "path": p.to_string_lossy(),
            "relPath": rel,
            "kind": "dir",
            "children": children,
        }));
    }
    for (name, p, size) in files {
        if *count >= MAX_WORKSPACE_ENTRIES {
            *truncated = true;
            break;
        }
        *count += 1;
        let rel = p
            .strip_prefix(root)
            .unwrap_or(&p)
            .to_string_lossy()
            .replace('\\', "/");
        let mut entry = serde_json::json!({
            "name": name,
            "path": p.to_string_lossy(),
            "relPath": rel,
            "kind": "file",
            "size": size,
        });
        if let Some(gs) = git_map.get(&rel) {
            entry["gitStatus"] = Value::String(gs.clone());
        }
        out.push(entry);
    }
    out
}

fn file_mtime_ms(meta: &std::fs::Metadata) -> Option<u64> {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
}

fn is_likely_binary(bytes: &[u8]) -> bool {
    if bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF]) {
        return false;
    }
    let sample = &bytes[..bytes.len().min(8192)];
    sample.contains(&0)
}

fn resolve_inside_workspace(workspace: &str, file_path: &str) -> Result<std::path::PathBuf, String> {
    let ws_root = std::fs::canonicalize(workspace)
        .map_err(|e| format!("작업 폴더를 확인할 수 없습니다: {e}"))?;
    let p = std::path::Path::new(file_path);
    let candidate = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::path::Path::new(workspace).join(p)
    };
    let canon = std::fs::canonicalize(&candidate)
        .map_err(|_| format!("파일을 찾을 수 없습니다: {}", candidate.display()))?;
    if !canon.starts_with(&ws_root) {
        return Err("작업 폴더 밖의 파일은 편집할 수 없습니다.".to_string());
    }
    if !canon.is_file() {
        return Err(format!("편집할 수 있는 파일이 아닙니다: {}", candidate.display()));
    }
    Ok(canon)
}

fn read_file_preview(workspace: &str, file_path: &str) -> Value {
    let p = std::path::Path::new(file_path);
    let resolved = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::path::Path::new(workspace).join(p)
    };
    let clean_resolved = workspace_ops::strip_verbatim_prefix(&resolved);
    let clean_ws = workspace_ops::strip_verbatim_prefix(std::path::Path::new(workspace));
    let name = clean_resolved
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| file_path.to_string());
    let rel = clean_resolved
        .strip_prefix(&clean_ws)
        .or_else(|_| clean_resolved.strip_prefix(workspace))
        .unwrap_or(&clean_resolved)
        .to_string_lossy()
        .replace('\\', "/");
    if !clean_resolved.is_file() {
        return serde_json::json!({
            "ok": false,
            "name": name,
            "path": clean_resolved.to_string_lossy(),
            "relPath": rel,
            "editable": false,
            "error": format!("파일을 찾을 수 없습니다: {}", clean_resolved.display()),
        });
    }
    let meta = std::fs::metadata(&clean_resolved).ok();
    let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
    let mtime_ms = meta.as_ref().and_then(file_mtime_ms);
    let readonly = meta
        .as_ref()
        .map(|m| m.permissions().readonly())
        .unwrap_or(false);
    let Ok(bytes) = std::fs::read(&clean_resolved) else {
        return serde_json::json!({
            "ok": false,
            "name": name,
            "path": clean_resolved.to_string_lossy(),
            "relPath": rel,
            "size": size,
            "editable": false,
            "error": "파일을 읽지 못했습니다.",
        });
    };
    if is_likely_binary(&bytes) {
        return serde_json::json!({
            "ok": false,
            "name": name,
            "path": clean_resolved.to_string_lossy(),
            "relPath": rel,
            "size": size,
            "binary": true,
            "editable": false,
            "error": "바이너리 파일이거나 텍스트로 미리볼 수 없는 형식입니다.",
        });
    }
    let max_bytes = 512 * 1024;
    let truncated = bytes.len() > max_bytes;
    let slice = if truncated { &bytes[..max_bytes] } else { &bytes[..] };
    let inside_ws = resolve_inside_workspace(workspace, &clean_resolved.to_string_lossy()).is_ok();
    match connect_engine::tools::decode_file_with_meta(slice) {
        Ok(decoded) => serde_json::json!({
            "ok": true,
            "name": name,
            "path": clean_resolved.to_string_lossy(),
            "relPath": rel,
            "size": size,
            "mtimeMs": mtime_ms,
            "truncated": truncated,
            "maxPreviewBytes": max_bytes,
            "readonly": readonly,
            "encoding": decoded.encoding.as_str(),
            "lineEnding": decoded.line_ending.as_str(),
            "lossy": decoded.lossy,
            "editable": !truncated && !readonly && inside_ws && !decoded.lossy,
            "content": decoded.text,
        }),
        Err(_) => serde_json::json!({
            "ok": false,
            "name": name,
            "path": clean_resolved.to_string_lossy(),
            "relPath": rel,
            "size": size,
            "binary": true,
            "editable": false,
            "error": "바이너리 파일이거나 텍스트로 미리볼 수 없는 형식입니다.",
        }),
    }
}

/// 사이드바 파일 편집기 저장 — 작업 폴더 경계 검사 및 외부 변경 충돌(`mtimeMs`) 감지 + 인코딩/BOM/줄바꿈 보존.
fn save_workspace_file(
    workspace: &str,
    file_path: &str,
    content: &str,
    expected_mtime_ms: Option<u64>,
    force: bool,
) -> Result<Value, String> {
    if file_path.trim().is_empty() {
        return Err("저장할 파일 경로가 비어 있습니다.".to_string());
    }
    let canon = resolve_inside_workspace(workspace, file_path)?;
    if let Ok(meta) = std::fs::metadata(&canon) {
        if meta.permissions().readonly() {
            return Err("읽기 전용 파일이어서 저장할 수 없습니다.".to_string());
        }
        if !force {
            if let (Some(exp), Some(cur)) = (expected_mtime_ms, file_mtime_ms(&meta)) {
                if cur != exp {
                    return Ok(serde_json::json!({
                        "ok": false,
                        "conflict": true,
                        "path": file_path,
                        "mtimeMs": cur,
                        "error": "파일이 열린 뒤 외부에서 변경되었습니다. 덮어쓰시겠습니까?",
                    }));
                }
            }
        }
    }
    let out_bytes = if let Ok(orig_bytes) = std::fs::read(&canon) {
        if let Ok(orig) = connect_engine::tools::decode_file_with_meta(&orig_bytes) {
            if orig.lossy {
                return Err("원본 파일 인코딩을 손실 없이 판독할 수 없어 저장이 거부되었습니다.".to_string());
            }
            if content.contains('\u{FFFD}') {
                return Err("손상된 대체 문자(U+FFFD)가 포함되어 저장할 수 없습니다.".to_string());
            }
            match connect_engine::tools::encode_file_with_meta(content, orig.encoding, orig.line_ending) {
                Ok(b) => b,
                Err(_) if orig.encoding == connect_engine::tools::FileEncoding::AnsiCodePage => {
                    connect_engine::tools::encode_file_with_meta(
                        content,
                        connect_engine::tools::FileEncoding::Utf8,
                        orig.line_ending,
                    )
                    .map_err(|e| format!("인코딩 변환 실패: {e}"))?
                }
                Err(e) => return Err(format!("파일 인코딩에 실패했습니다: {e}")),
            }
        } else {
            content.as_bytes().to_vec()
        }
    } else {
        content.as_bytes().to_vec()
    };
    std::fs::write(&canon, &out_bytes)
        .map_err(|e| format!("파일을 저장하지 못했습니다: {e}"))?;
    let new_meta = std::fs::metadata(&canon).ok();
    let new_size = new_meta.as_ref().map(|m| m.len()).unwrap_or(out_bytes.len() as u64);
    let new_mtime = new_meta.as_ref().and_then(file_mtime_ms);
    Ok(serde_json::json!({
        "ok": true,
        "path": file_path,
        "size": new_size,
        "mtimeMs": new_mtime,
    }))
}

#[cfg(test)]
mod tests {
    #[test]
    fn running_prompt_is_added_once() {
        let history = vec![serde_json::json!({ "role": "assistant", "content": "hi" })];
        let shown = super::with_running_prompt(history, "do it");
        assert_eq!(shown.len(), 2);
        assert_eq!(super::with_running_prompt(shown, "do it").len(), 2);
    }

    use super::*;
    #[path = "../tests/gui_equivalence.rs"]
    mod gui_equivalence;

    fn read_inbox_one(control: &std::path::Path) -> Value {
        let binding = control.to_string_lossy();
        let stem = binding.strip_suffix(".json").unwrap_or(&binding);
        let inbox = format!("{stem}.inbox");
        let file = std::fs::read_dir(&inbox)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .next()
            .unwrap();
        serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap()
    }

    fn tmp(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("connect-dt-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn permission_allow_once_is_not_remembered() {
        let dir = tmp("once");
        let control = dir.join("control.json");
        let m = serde_json::json!({ "type": "permissionDecision", "requestId": "r1", "decision": "allowOnce" });
        dispatch_reply(&control, &m).unwrap();
        let v = read_inbox_one(&control);
        assert_eq!(v["responses"][0]["approved"], true);
        assert_eq!(v["responses"][0]["remember"], false);
        assert!(v["responses"][0]["rememberForRun"].is_null());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn permission_allow_for_run_sets_remember_for_run_only() {
        let dir = tmp("forrun");
        let control = dir.join("control.json");
        let m = serde_json::json!({ "type": "permissionDecision", "requestId": "r-run", "decision": "allowForRun" });
        dispatch_reply(&control, &m).unwrap();
        let v = read_inbox_one(&control);
        assert_eq!(v["responses"][0]["approved"], true);
        assert_eq!(v["responses"][0]["remember"], false);
        assert_eq!(v["responses"][0]["rememberForRun"], true);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn permission_allow_always_is_remembered() {
        let dir = tmp("always");
        let control = dir.join("control.json");
        let m = serde_json::json!({ "type": "permissionDecision", "requestId": "r2", "decision": "allowAlways" });
        dispatch_reply(&control, &m).unwrap();
        let v = read_inbox_one(&control);
        assert_eq!(v["responses"][0]["remember"], true);
        assert!(v["responses"][0]["rememberForRun"].is_null());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn permission_deny_is_not_approved() {
        let dir = tmp("deny");
        let control = dir.join("control.json");
        let m = serde_json::json!({ "type": "permissionDecision", "requestId": "r3", "decision": "deny" });
        dispatch_reply(&control, &m).unwrap();
        let v = read_inbox_one(&control);
        assert_eq!(v["responses"][0]["approved"], false);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reply_without_request_id_writes_nothing() {
        let dir = tmp("noid");
        let control = dir.join("control.json");
        let m = serde_json::json!({ "type": "permissionDecision", "requestId": "", "decision": "allowOnce" });
        dispatch_reply(&control, &m).unwrap();
        let stem = control.to_string_lossy().replace(".json", ".inbox");
        let count = std::fs::read_dir(&stem).map(|d| d.count()).unwrap_or(0);
        assert_eq!(count, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn question_answer_reaches_control() {
        let dir = tmp("q");
        let control = dir.join("control.json");
        let m = serde_json::json!({ "type": "userQuestionDecision", "requestId": "q1", "answer": "임시 폴더" });
        dispatch_reply(&control, &m).unwrap();
        let v = read_inbox_one(&control);
        assert_eq!(v["responses"][0]["answer"], "임시 폴더");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn configured_ui_locale_follows_language_setting() {
        let dir = tmp("loc1");
        let cfg = dir.join("config.json");
        for (lang, want) in [("ko", Some("ko-KR")), ("en", Some("en-US")), ("auto", None)] {
            std::fs::write(&cfg, serde_json::json!({ "language": lang }).to_string()).unwrap();
            assert_eq!(configured_ui_locale(cfg.to_str().unwrap()), want, "language={lang}");
        }
        std::fs::write(&cfg, "{}").unwrap();
        assert_eq!(configured_ui_locale(cfg.to_str().unwrap()), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_settings_rejects_unknown_enum_and_keeps_api_key_out_of_config() {
        let dir = tmp("save1");
        let cfg = dir.join("config.json");
        std::fs::write(&cfg, serde_json::json!({ "model": "m1", "mode": "auto" }).to_string()).unwrap();
        let ws = dir.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let m = serde_json::json!({
            "type": "settings:save",
            "model": "m2",
            "mode": "telepathy",
            "permissionMode": "workspaceWrite",
            "baseUrl": "ftp://nope",
            "apiKey": "sk-plain-999",
            "workspace": ws.to_string_lossy()
        });
        let (applied, rejected) = save_settings(cfg.to_str().unwrap(), ws.to_str().unwrap(), &m);
        assert!(applied.contains(&"model".to_string()));
        assert!(applied.contains(&"permissionMode".to_string()));
        assert!(applied.contains(&"workspace".to_string()));
        assert!(applied.contains(&"apiKey".to_string()));
        // 거부 순서는 키 순회를 따라간다 — 집합으로 검증한다.
        assert_eq!(rejected.len(), 2);
        assert!(rejected.contains(&"mode=telepathy".to_string()));
        assert!(rejected.contains(&"baseUrl=ftp://nope".to_string()));

        let raw = std::fs::read_to_string(&cfg).unwrap();
        let v: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(v["model"], "m2");
        assert_eq!(v["permissionMode"], "workspaceWrite");
        assert_eq!(v["mode"], "auto", "거부된 값은 기존 값을 유지");
        assert_eq!(v["baseUrl"], Value::Null, "거부된 baseUrl 은 새로 생기지 않음");
        assert!(!raw.contains("sk-plain-999"), "API 키는 설정 파일에 평문으로 남지 않는다");
        assert_eq!(v["apiKey"], "");

        // 시크릿 저장소에 들어 있는지 (설정 폴더에만 저장, 작업공간 secrets.json 미생성 BUG-025).
        let store = connect_engine::config::SecretStore::load(&dir);
        assert_eq!(store.api_key().as_deref(), Some("sk-plain-999"));
        assert!(!ws.join(".connect-code").join("secrets.json").exists());

        // D-08: 최근 목록에 이번 폴더가 앞쪽에 있다.
        assert_eq!(v["recentWorkspaces"][0], ws.to_string_lossy().to_string());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_settings_rejects_missing_workspace_and_allows_empty_model() {
        let dir = tmp("save2");
        let cfg = dir.join("config.json");
        std::fs::write(&cfg, serde_json::json!({ "model": "m1", "workspace": "keep" }).to_string()).unwrap();
        let missing = dir.join("no-such-folder");
        let m = serde_json::json!({
            "type": "desktop:saveSettings",
            "model": "",
            "workspace": missing.to_string_lossy()
        });
        let (applied, rejected) = save_settings(cfg.to_str().unwrap(), dir.to_str().unwrap(), &m);
        assert!(applied.contains(&"model".to_string()));
        assert_eq!(rejected.len(), 1);
        assert!(rejected[0].starts_with("workspace="));
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
        assert_eq!(v["model"], "");
        assert_eq!(v["workspace"], "keep", "없는 폴더는 기존 값을 바꾸지 않는다");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_view_never_carries_the_api_key() {
        let dir = tmp("view");
        let cfg = dir.join("config.json");
        std::fs::write(&cfg, serde_json::json!({ "apiKey": "sk-dummy-000", "mode": "edit" }).to_string()).unwrap();
        let v = settings_view(cfg.to_str().unwrap(), "C:/ws");
        assert!(!v.to_string().contains("sk-dummy-000"));
        assert_eq!(v["mode"], "edit");
        assert_eq!(v["workspace"], "C:/ws");
        assert!(v["_enums"]["mode"].as_array().unwrap().iter().any(|m| m == "edit"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_chat_writes_markdown_and_skips_empty_conversations() {
        let dir = tmp("chat");
        assert!(export_chat_to(&[], &dir).unwrap().is_none());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "빈 대화는 파일을 만들지 않는다");
        let msgs = vec![
            serde_json::json!({ "role": "user", "content": "질문" }),
            serde_json::json!({ "role": "assistant", "content": "답" }),
        ];
        let path = export_chat_to(&msgs, &dir).unwrap().unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("## 사용자\n\n질문\n"));
        assert!(text.contains("## 어시스턴트\n\n답\n"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn take_messages_removes_only_the_requested_types() {
        let ipc: IpcQueue = Arc::new(Mutex::new(vec![
            serde_json::json!({ "type": "exportChat" }),
            serde_json::json!({ "type": "prompt", "value": "x" }),
            serde_json::json!({ "type": "importSettings" }),
        ]));
        let got = take_messages(&ipc, &["exportChat", "importSettings"]);
        assert_eq!(got.len(), 2);
        let left = ipc.lock().unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0]["type"], "prompt");
    }

    #[test]
    fn recent_workspace_list_keeps_five_newest_without_duplicates() {
        let mut cfg = serde_json::json!({});
        for i in 0..7 {
            push_recent_workspace(&mut cfg, &format!("C:/ws{i}"));
            push_recent_workspace(&mut cfg, &format!("C:/ws{i}"));
        }
        let list = cfg["recentWorkspaces"].as_array().unwrap();
        assert_eq!(list.len(), 5);
        assert_eq!(list[0], "C:/ws6");
        assert_eq!(list[4], "C:/ws2");
    }

    #[test]
    fn settings_report_hides_secret_values() {
        let dir = tmp("sec");
        let cfg = dir.join("config.json");
        std::fs::write(
            &cfg,
            serde_json::json!({ "model": "m1", "apiKey": "sk-secret-value", "mode": "edit" }).to_string(),
        )
        .unwrap();
        let msg = settings_report(cfg.to_str().unwrap(), "C:/ws");
        let ev = &msg["event"];
        assert_eq!(ev["model"], "m1");
        assert_eq!(ev["apiKey"], "(숨김)");
        assert!(!msg.to_string().contains("sk-secret-value"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_drops_secret_keys() {
        let dir = tmp("exp");
        let cfg = dir.join("config.json");
        let out = dir.join("out.json");
        std::fs::write(
            &cfg,
            serde_json::json!({ "model": "m1", "apiKey": "sk-x", "token": "t", "mode": "plan" }).to_string(),
        )
        .unwrap();
        export_settings(cfg.to_str().unwrap(), out.to_str().unwrap()).unwrap();
        let raw = std::fs::read_to_string(&out).unwrap();
        let v: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(v["model"], "m1");
        assert_eq!(v["mode"], "plan");
        assert!(v.get("apiKey").is_none());
        assert!(v.get("token").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_without_path_is_an_error() {
        let dir = tmp("nopath");
        let cfg = dir.join("config.json");
        std::fs::write(&cfg, serde_json::json!({ "model": "m1" }).to_string()).unwrap();
        assert!(export_settings(cfg.to_str().unwrap(), "").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn select_updates_config_only_the_chosen_key() {
        let dir = tmp("sel");
        let cfg = dir.join("config.json");
        std::fs::write(&cfg, serde_json::json!({ "model": "a", "mode": "edit" }).to_string()).unwrap();
        apply_select(
            cfg.to_str().unwrap(),
            &serde_json::json!({ "type": "modelSelected", "model": "b" }),
        )
        .unwrap();
        apply_select(
            cfg.to_str().unwrap(),
            &serde_json::json!({ "type": "modeSelected", "mode": "plan" }),
        )
        .unwrap();
        let v: Value =
            serde_json::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
        assert_eq!(v["model"], "b");
        assert_eq!(v["mode"], "plan");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn locate_engine_bin() -> Option<std::path::PathBuf> {
        let candidate = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()?
            .join("target")
            .join("debug")
            .join(if cfg!(windows) { "connect-engine.exe" } else { "connect-engine" });
        candidate.exists().then_some(candidate)
    }

    #[test]
    fn setting_rules_come_from_the_settings_screen() {
        let rules = setting_rules();
        assert!(rules.len() > 60, "{}", rules.len());
        assert_eq!(rules["outputVisibility.showStatus"], SettingRule::Boolean);
        assert_eq!(
            rules["generation.temperature"],
            SettingRule::Number { min: Some(0.0), max: Some(2.0), optional: false }
        );
        assert!(matches!(rules["generation.topP"], SettingRule::Number { optional: true, .. }));
        assert!(matches!(rules["runtime.maxIterations"], SettingRule::Number { min: Some(min), .. } if min == 1.0));
    }

    #[test]
    fn import_rejects_wrong_types_and_ranges_and_keeps_valid_values() {
        let dir = tmp("import-invalid");
        let cfg = dir.join("config.json");
        let ws = dir.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(&cfg, "{}").unwrap();
        let (cfg_s, ws_s) = (cfg.to_str().unwrap(), ws.to_str().unwrap());
        let only_bad = serde_json::json!({ "connectCode.generation.temperature": "hot", "connectCode.runtime.maxIterations": -5 });
        let err = import_settings_json(cfg_s, ws_s, &only_bad.to_string()).unwrap_err();
        assert!(err.contains("generation.temperature") && err.contains("runtime.maxIterations"), "{err}");
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
        assert!(saved.get("generation").is_none() && saved.get("runtime").is_none(), "{saved}");

        let mixed = serde_json::json!({ "generation": { "temperature": 0.4, "maxOutputTokens": 1 }, "outputVisibility": { "showStatus": "yes" } });
        let (applied, rejected) = import_settings_json(cfg_s, ws_s, &mixed.to_string()).unwrap();
        assert_eq!(applied, vec!["generation".to_string()]);
        assert_eq!(rejected.len(), 2, "{rejected:?}");
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
        assert_eq!(saved["generation"]["temperature"], 0.4);
        assert!(saved["generation"].get("maxOutputTokens").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn import_settings_json_supports_plain_and_wrapped_and_rejects_bad_input() {
        let dir = tmp("import");
        let cfg = dir.join("config.json");
        let ws = dir.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(&cfg, "{}").unwrap();

        // 1) connectCode 래핑 JSON + API 키 분리 저장
        let wrapped = serde_json::json!({
            "connectCode": {
                "engine": "anthropic",
                "baseUrl": "https://api.example.com",
                "model": "claude-test",
                "mode": "plan",
                "apiKey": "sk-import-secret"
            }
        });
        let (applied, rejected) =
            import_settings_json(cfg.to_str().unwrap(), ws.to_str().unwrap(), &wrapped.to_string())
                .unwrap();
        assert!(rejected.is_empty());
        assert!(applied.contains(&"engine".to_string()));
        assert!(applied.contains(&"apiKey".to_string()));
        let raw = std::fs::read_to_string(&cfg).unwrap();
        assert!(!raw.contains("sk-import-secret"));
        let store = connect_engine::config::SecretStore::load(&dir);
        assert_eq!(store.api_key().as_deref(), Some("sk-import-secret"));
        assert!(!ws.join(".connect-code").join("secrets.json").exists());

        // 2) UTF-8 BOM 포함 평면 JSON
        let plain = "\u{feff}{\"mode\":\"edit\",\"model\":\"m-bom\"}";
        let (applied2, _) =
            import_settings_json(cfg.to_str().unwrap(), ws.to_str().unwrap(), plain).unwrap();
        assert!(applied2.contains(&"mode".to_string()));
        assert_eq!(read_config_json(cfg.to_str().unwrap())["model"], "m-bom");

        // 3) 깨진 JSON · 배열 최상위 거부
        assert!(import_settings_json(cfg.to_str().unwrap(), ws.to_str().unwrap(), "{bad").is_err());
        assert!(import_settings_json(cfg.to_str().unwrap(), ws.to_str().unwrap(), "[1,2]").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn think_mode_is_saved_and_read_back() {
        let dir = tmp("think");
        let cfg = dir.join("config.json");
        let path = cfg.to_str().unwrap();
        std::fs::write(&cfg, serde_json::json!({ "think": "off", "model": "m" }).to_string()).unwrap();
        assert_eq!(current_think_mode(path), "off");
        for mode in THINK_MODES {
            assert_eq!(apply_think_mode(path, mode), mode);
            assert_eq!(read_config_json(path)["think"], mode);
        }
        // 선택지가 아닌 값은 저장하지 않는다. 다른 설정은 그대로다.
        assert_eq!(apply_think_mode(path, "turbo"), "xhigh");
        assert_eq!(read_config_json(path)["model"], "m");
        // 손상된 설정은 덮어쓰지 않는다.
        std::fs::write(&cfg, "{ broken").unwrap();
        assert_eq!(apply_think_mode(path, "low"), "auto");
        assert_eq!(std::fs::read_to_string(&cfg).unwrap(), "{ broken");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn think_mode_is_seeded_only_when_missing() {
        let dir = tmp("think-seed");
        let cfg = dir.join("config.json");
        let path = cfg.to_str().unwrap();
        std::fs::write(&cfg, "{}").unwrap();
        seed_think_mode(path);
        assert_eq!(read_config_json(path)["think"], "auto");
        std::fs::write(&cfg, r#"{"think":"off"}"#).unwrap();
        seed_think_mode(path);
        assert_eq!(read_config_json(path)["think"], "off");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn init_and_restore_messages_carry_state() {
        let dir = tmp("init-state");
        let profile = serde_json::json!({ "name": "local" });
        let init = make_desktop_init_with_ctx(&profile, "auto", Some(32768), "low");
        assert_eq!(init["thinkMode"]["configuredMode"], "low");
        assert_eq!(init["thinkMode"]["availability"], "supported");
        assert_eq!(init["contextMaxTokens"], 32768);
        assert_eq!(make_desktop_init(&profile, "auto")["thinkMode"]["configuredMode"], "auto");
        let ws = dir.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let restored = vec![serde_json::json!({ "role": "user", "content": "hello world context gauge" })];
        let msg = make_restore_messages(ws.to_str().unwrap(), restored);
        assert_eq!(msg["type"], "restoreMessages");
        assert!(msg["estimatedTokens"].as_u64().unwrap_or(0) > 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn profiles_crud_updates_active_profile_and_protects_last_one() {
        let dir = tmp("prof");
        let cfg = dir.join("config.json");
        let ws = dir.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(
            &cfg,
            serde_json::json!({
                "engine": "openai-compat",
                "baseUrl": "http://127.0.0.1:8000/v1",
                "model": "m-local"
            })
            .to_string(),
        )
        .unwrap();

        let v0 = profiles_view(cfg.to_str().unwrap(), ws.to_str().unwrap());
        assert_eq!(v0["profiles"].as_array().unwrap().len(), 1);
        assert_eq!(v0["activeProfile"], "default");

        // 새 프로필 추가 및 자동 전환
        let added = add_profile(
            cfg.to_str().unwrap(),
            ws.to_str().unwrap(),
            &serde_json::json!({
                "name": "work",
                "engine": "anthropic",
                "baseUrl": "https://api.work.local/v1",
                "model": "claude-3",
                "apiKey": "sk-work-key"
            }),
        )
        .unwrap();
        assert_eq!(added, "work");
        assert_eq!(active_profile_object(cfg.to_str().unwrap())["name"], "work");
        assert_eq!(read_config_json(cfg.to_str().unwrap())["engine"], "anthropic");

        // 프로필 전환
        select_profile(cfg.to_str().unwrap(), "default").unwrap();
        assert_eq!(active_profile_object(cfg.to_str().unwrap())["name"], "default");
        assert_eq!(read_config_json(cfg.to_str().unwrap())["model"], "m-local");

        // 활성 프로필 삭제 시 남은 첫 프로필로 자동 전환
        delete_profile(cfg.to_str().unwrap(), "default").unwrap();
        assert_eq!(active_profile_object(cfg.to_str().unwrap())["name"], "work");
        assert_eq!(read_config_json(cfg.to_str().unwrap())["model"], "claude-3");

        // 마지막 남은 프로필 삭제는 거부
        assert!(delete_profile(cfg.to_str().unwrap(), "work").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn skills_add_scan_and_remove_works() {
        let dir = tmp("skills");
        let cfg = dir.join("config.json");
        let ws = dir.join("ws");
        let ws_skill_dir = ws.join(".connect-code").join("skills").join("ws-skill");
        let extra_skill_dir = dir.join("extra-skills").join("my-custom");
        std::fs::create_dir_all(&ws_skill_dir).unwrap();
        std::fs::create_dir_all(&extra_skill_dir).unwrap();
        std::fs::write(&cfg, "{}").unwrap();
        std::fs::write(
            ws_skill_dir.join("SKILL.md"),
            "---\nname: workspace-helper\ndescription: Auto workspace skill\n---\n# Body\n",
        )
        .unwrap();
        std::fs::write(
            extra_skill_dir.join("SKILL.md"),
            "---\nname: custom-reviewer\ndescription: Code review helper\n---\n# Body\n",
        )
        .unwrap();

        // 없는 경로는 거부
        assert!(add_skill_path(cfg.to_str().unwrap(), &dir.join("nope").to_string_lossy()).is_err());

        // 추가 후 스캔 검증 (워크스페이스 스킬 + 등록 경로 스킬 모두 로드)
        let extra_root = dir.join("extra-skills");
        add_skill_path(cfg.to_str().unwrap(), extra_root.to_str().unwrap()).unwrap();
        let view = skills_view(cfg.to_str().unwrap(), ws.to_str().unwrap());
        assert_eq!(view["paths"].as_array().unwrap().len(), 1);
        let names: Vec<&str> = view["loaded"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|s| s["name"].as_str())
            .collect();
        assert!(names.contains(&"workspace-helper"));
        assert!(names.contains(&"custom-reviewer"));

        // 제거 후에는 등록 경로 0개
        remove_skill_path(cfg.to_str().unwrap(), extra_root.to_str().unwrap()).unwrap();
        let view2 = skills_view(cfg.to_str().unwrap(), ws.to_str().unwrap());
        assert_eq!(view2["paths"].as_array().unwrap().len(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn second_brain_path_validates_and_saves() {
        let dir = tmp("brain");
        let cfg = dir.join("config.json");
        let vault = dir.join("vault");
        std::fs::create_dir_all(&vault).unwrap();
        std::fs::write(&cfg, "{}").unwrap();

        assert!(save_second_brain_path(cfg.to_str().unwrap(), &dir.join("missing").to_string_lossy()).is_err());
        save_second_brain_path(cfg.to_str().unwrap(), vault.to_str().unwrap()).unwrap();
        assert_eq!(second_brain_view(cfg.to_str().unwrap())["path"], vault.to_str().unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    static TEST_DATA_DIR_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn regenerate_extracts_last_user_prompt_and_augments_stream_end() {
        let _guard = TEST_DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tmp("regen");
        let session_path = dir.join("session.json");
        std::fs::write(
            &session_path,
            serde_json::json!({
                "active": "s1",
                "conversations": [
                    {
                        "id": "s1",
                        "title": "첫 대화",
                        "createdAt": 1700000000u64,
                        "updatedAt": 1700000000u64,
                        "messages": [
                            { "role": "user", "content": "첫 번째 질문" },
                            { "role": "assistant", "content": "첫 답" },
                            { "role": "user", "content": "두 번째 질문" },
                            { "role": "assistant", "content": "둘째 답" }
                        ]
                    }
                ]
            })
            .to_string(),
        )
        .unwrap();
        assert_eq!(last_user_prompt(dir.to_str().unwrap()).as_deref(), Some("두 번째 질문"));

        // streamEnd 에 regenerationId 자동 주입
        let out = augment_stream_message(r#"{"type":"streamEnd"}"#, "regen-abc");
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["regenerationId"], "regen-abc");
        // 다른 메시지는 원형 유지
        let untouched = augment_stream_message(r#"{"type":"streamChunk","value":"hi"}"#, "regen-abc");
        assert_eq!(untouched, r#"{"type":"streamChunk","value":"hi"}"#);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn encode_base64_handles_ascii_and_utf8() {
        assert_eq!(encode_base64(b"hello"), "aGVsbG8=");
        assert_eq!(encode_base64("새 대화 제목".as_bytes()), "7IOIIOuMgO2ZlCDsoJzrqqk=");
    }

    #[test]
    fn engine_roundtrip_rename_session_and_attach_files() {
        let _guard = TEST_DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let Some(engine_bin) = locate_engine_bin() else {
            eprintln!("skipping engine roundtrip test: connect-engine binary not built yet");
            return;
        };
        let dir = tmp("engine-rt");
        let ws = dir.to_str().unwrap();

        // 1) 세션 생성 후 이름 변경 (UTF-8 한글 Base64 전달)
        let session_path = dir.join("session.json");
        std::fs::write(
            &session_path,
            serde_json::json!({
                "active": "sess-1",
                "conversations": [
                    {
                        "id": "sess-1",
                        "title": "기존 제목",
                        "createdAt": 1700000000u64,
                        "updatedAt": 1700000000u64,
                        "messages": [{ "role": "user", "content": "안녕" }]
                    }
                ]
            })
            .to_string(),
        )
        .unwrap();
        let rename_msgs = run_session_rename(&engine_bin, ws, "sess-1", "데스크톱 수정 제목");
        assert!(
            rename_msgs.iter().any(|m| m["type"] == "sessionTitle" && m["title"] == "데스크톱 수정 제목"),
            "expected sessionTitle update, got: {rename_msgs:?}"
        );
        assert!(
            rename_msgs.iter().any(|m| m["type"] == "sessionList" && m["renameSupported"] == true),
            "expected sessionList with renameSupported: true, got: {rename_msgs:?}"
        );

        // 2) promptWithFile.files 배열 → ui-attach 조립 확인
        let files = vec![serde_json::json!({
            "name": "note.txt",
            "type": "text/plain",
            "data": encode_base64(b"hello desktop attach")
        })];
        let (assembled, _) = run_attach_files(&engine_bin, ws, "이 파일 요약해줘", &files)
            .expect("ui-attach should assemble prompt");
        assert!(assembled.contains("note.txt"), "assembled prompt should mention note.txt: {assembled}");
        assert!(assembled.contains("이 파일 요약해줘"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_profile_renames_edits_and_syncs_active() {
        let dir = tmp("prof-upd");
        let cfg = dir.join("config.json");
        let ws = dir.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(
            &cfg,
            serde_json::json!({
                "engine": "openai-compat",
                "baseUrl": "http://127.0.0.1:8000/v1",
                "model": "old-model"
            })
            .to_string(),
        )
        .unwrap();

        // 초기 암묵적 "default" 프로필 이름 변경 + 내용 수정 → active 자동 동기화
        let renamed = update_profile(
            cfg.to_str().unwrap(),
            ws.to_str().unwrap(),
            &serde_json::json!({
                "originalName": "default",
                "name": "local-vllm",
                "engine": "openai-compat",
                "baseUrl": "http://127.0.0.1:9000/v1",
                "model": "qwen-coder",
                "apiKey": "sk-updated"
            }),
        )
        .unwrap();
        assert_eq!(renamed, "local-vllm");
        let c = read_config_json(cfg.to_str().unwrap());
        assert_eq!(c["activeProfile"], "local-vllm");
        assert_eq!(c["baseUrl"], "http://127.0.0.1:9000/v1");
        assert_eq!(c["model"], "qwen-coder");
        let store = connect_engine::config::SecretStore::load(&dir);
        assert_eq!(store.api_key().as_deref(), Some("sk-updated"));
        assert!(!ws.join(".connect-code").join("secrets.json").exists());

        // 두 번째 프로필 추가 (applyNow=false) 후 기존 이름과 중복 변경 시도 → 거부
        add_profile(
            cfg.to_str().unwrap(),
            ws.to_str().unwrap(),
            &serde_json::json!({
                "name": "staging",
                "engine": "anthropic",
                "baseUrl": "https://staging.example.com",
                "model": "claude-staging",
                "applyNow": false
            }),
        )
        .unwrap();
        assert_eq!(read_config_json(cfg.to_str().unwrap())["activeProfile"], "local-vllm");
        assert!(update_profile(
            cfg.to_str().unwrap(),
            ws.to_str().unwrap(),
            &serde_json::json!({
                "originalName": "staging",
                "name": "local-vllm",
                "engine": "anthropic",
                "baseUrl": "https://staging.example.com",
                "model": "claude-staging"
            }),
        )
        .is_err());

        // 비활성 프로필 수정 + applyNow=true → 즉시 적용
        update_profile(
            cfg.to_str().unwrap(),
            ws.to_str().unwrap(),
            &serde_json::json!({
                "originalName": "staging",
                "name": "prod",
                "engine": "anthropic",
                "baseUrl": "https://prod.example.com",
                "model": "claude-prod",
                "applyNow": true
            }),
        )
        .unwrap();
        let c2 = read_config_json(cfg.to_str().unwrap());
        assert_eq!(c2["activeProfile"], "prod");
        assert_eq!(c2["baseUrl"], "https://prod.example.com");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn skills_toggle_create_edit_rename_and_path_update() {
        let dir = tmp("skills-full");
        let cfg = dir.join("config.json");
        let ws = dir.join("ws");
        let p1 = dir.join("ext1");
        let p2 = dir.join("ext2");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&p1).unwrap();
        std::fs::create_dir_all(&p2).unwrap();
        std::fs::write(&cfg, "{}").unwrap();

        // 1) 새 스킬 생성
        let created = create_skill(
            ws.to_str().unwrap(),
            &serde_json::json!({
                "name": "Code Reviewer",
                "description": "Review Rust code",
                "body": "# Checklist\n- Check error handling"
            }),
        )
        .unwrap();
        assert_eq!(created, "Code Reviewer");

        let v1 = skills_view(cfg.to_str().unwrap(), ws.to_str().unwrap());
        assert_eq!(v1["totalCount"], 1);
        assert_eq!(v1["enabledCount"], 1);
        let sk_path = v1["loaded"][0]["path"].as_str().unwrap().to_string();
        assert!(v1["loaded"][0]["body"].as_str().unwrap().contains("Check error handling"));

        // 2) 개별 비활성화
        set_skill_enabled(cfg.to_str().unwrap(), "Code Reviewer", false).unwrap();
        let v2 = skills_view(cfg.to_str().unwrap(), ws.to_str().unwrap());
        assert_eq!(v2["enabledCount"], 0);
        assert_eq!(v2["loaded"][0]["enabled"], false);

        // 3) 스킬 이름 변경 + 내용 수정 → disabled 이름도 함께 마이그레이션
        update_skill(
            cfg.to_str().unwrap(),
            &serde_json::json!({
                "path": sk_path,
                "originalName": "Code Reviewer",
                "name": "Rust Auditor",
                "description": "Strict Rust audit",
                "body": "# Audit\n- Check unsafe blocks"
            }),
        )
        .unwrap();
        let v3 = skills_view(cfg.to_str().unwrap(), ws.to_str().unwrap());
        assert_eq!(v3["loaded"][0]["name"], "Rust Auditor");
        assert_eq!(v3["loaded"][0]["description"], "Strict Rust audit");
        assert!(v3["loaded"][0]["body"].as_str().unwrap().contains("Check unsafe blocks"));
        assert_eq!(v3["loaded"][0]["enabled"], false, "이름 변경 후에도 비활성 상태가 유지되어야 한다");

        // 4) 전체 활성화
        set_all_skills_enabled(cfg.to_str().unwrap(), ws.to_str().unwrap(), true).unwrap();
        let v4 = skills_view(cfg.to_str().unwrap(), ws.to_str().unwrap());
        assert_eq!(v4["enabledCount"], 1);

        // 5) 등록 경로 수정
        add_skill_path(cfg.to_str().unwrap(), p1.to_str().unwrap()).unwrap();
        update_skill_path(cfg.to_str().unwrap(), p1.to_str().unwrap(), p2.to_str().unwrap()).unwrap();
        let v5 = skills_view(cfg.to_str().unwrap(), ws.to_str().unwrap());
        assert_eq!(v5["paths"][0], p2.to_str().unwrap());
        assert!(update_skill_path(cfg.to_str().unwrap(), p2.to_str().unwrap(), &dir.join("missing").to_string_lossy()).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn import_full_vscode_settings_file_roundtrips_into_desktop_and_engine() {
        let dir = tmp("vsc-full");
        let cfg = dir.join("config.json");
        let ws = dir.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(&cfg, "{}").unwrap();

        // 실제 워크스페이스에 있는 VS Code 전체 설정 파일이 있으면 그대로 읽어 검증.
        let sample_path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("connect-code-settings-2026-10-26T12-51-05.json");
        let raw_json = if sample_path.is_file() {
            std::fs::read_to_string(&sample_path).unwrap()
        } else {
            serde_json::json!({
                "type": "connect-code-settings",
                "version": "1.7.2",
                "settings": {
                    "mode": "auto",
                    "language": "ko",
                    "outputLanguage": "ko",
                    "requestTimeout": 900,
                    "maxContextFiles": 256,
                    "profiles": [{
                        "id": "default-openai-compatible",
                        "label": "OpenAI-compatible",
                        "engine": "openai-compat",
                        "baseUrl": "http://127.0.0.1:8000/v1",
                        "model": "qwen_3.8"
                    }],
                    "activeProfileId": "default-openai-compatible",
                    "generation.temperature": 0.65,
                    "generation.topK": 20,
                    "generation.maxOutputTokens": 65536,
                    "runtime.maxIterations": 999,
                    "contextWindow.maxTokens": 300000,
                    "outputVisibility.hideNonEssentialTasks": true,
                    "goal.tokenBudget": 2000000,
                    "integrations.mcp.enabled": true,
                    "integrations.mcp.servers": [
                        { "id": "playwright", "transport": "stdio", "command": "npx", "enabled": true }
                    ]
                }
            })
            .to_string()
        };

        let (applied, rejected) =
            import_settings_json(cfg.to_str().unwrap(), ws.to_str().unwrap(), &raw_json).unwrap();
        assert!(rejected.is_empty(), "unexpected rejections: {rejected:?}");
        assert!(applied.len() >= 10, "expected full settings import, got: {applied:?}");

        // 1) settings_view 가 tokenBudget / maxTokens 등을 비밀로 오판하지 않아야 한다.
        let view = settings_view(cfg.to_str().unwrap(), ws.to_str().unwrap());
        assert_eq!(view["contextWindow"]["maxTokens"], 300000);
        assert_eq!(view["goal"]["tokenBudget"], 2000000);
        assert_eq!(view["generation"]["maxOutputTokens"], 65536);

        // 2) output_visibility_message 가 가져온 값을 반영해야 한다.
        let ov = output_visibility_message(cfg.to_str().unwrap());
        assert_eq!(ov["type"], "outputVisibility");
        assert_eq!(ov["value"]["hideNonEssentialTasks"], true);

        // 3) profiles_view 가 VS Code 프로필을 정상 노출해야 한다.
        let pv = profiles_view(cfg.to_str().unwrap(), ws.to_str().unwrap());
        assert_eq!(pv["profiles"][0]["name"], "OpenAI-compatible");

        // 4) 저장된 config.json 을 connect_engine::config::Settings::load 로 바로 읽을 수 있어야 한다.
        let loaded = connect_engine::config::Settings::load(&Some(cfg.clone())).unwrap();
        assert_eq!(loaded.request_timeout_ms, 900_000);
        assert_eq!(loaded.max_context_files, 256);
        assert_eq!(loaded.max_iterations, 999);
        assert_eq!(loaded.max_tokens, 65536);
        assert_eq!(loaded.top_k, Some(20));
        assert!((loaded.temperature - 0.65).abs() < 1e-6);
        assert_eq!(loaded.model, "qwen_3.8");
        assert!(loaded.raw_bool("integrations.mcp.enabled", false));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_and_sync_model_auto_picks_matching_profile_or_first_model() {
        let dir = tmp("auto-model");
        let cfg = dir.join("config.json");
        let ws = dir.join("ws");
        std::fs::create_dir_all(&ws).unwrap();

        // 1) activeProfile 이 "qwen" 이고 model 이 "" 일 때 서버 모델 ["swift-1.5-iq3_xxs", "qwen_3.8"] 중 "qwen_3.8" 을 자동 선택
        std::fs::write(
            &cfg,
            serde_json::json!({
                "engine": "openai-compat",
                "baseUrl": "http://127.0.0.1:8000/v1",
                "model": "",
                "activeProfile": "qwen",
                "profiles": [
                    { "name": "qwen", "engine": "openai-compat", "baseUrl": "http://127.0.0.1:8000/v1", "model": "" }
                ]
            })
            .to_string(),
        )
        .unwrap();

        let models = vec!["swift-1.5-iq3_xxs".to_string(), "qwen_3.8".to_string()];
        let chosen = resolve_and_sync_model(cfg.to_str().unwrap(), &models);
        assert_eq!(chosen, "qwen_3.8");

        let saved = read_config_json(cfg.to_str().unwrap());
        assert_eq!(saved["model"], "qwen_3.8");
        assert_eq!(saved["profiles"][0]["model"], "qwen_3.8");

        // 2) save_api_key_secret 이 설정 폴더에만 저장하고 작업공간에는 남기지 않는지 검증 (BUG-025)
        save_api_key_secret(cfg.to_str().unwrap(), ws.to_str().unwrap(), "sk-dual-secret");
        assert!(!ws.join(".connect-code").join("secrets.json").exists());
        assert_eq!(
            connect_engine::config::SecretStore::load(&dir).api_key().as_deref(),
            Some("sk-dual-secret")
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn workspace_tree_switch_and_file_preview_works() {
        let dir = tmp("ws-explorer");
        let cfg = dir.join("config.json");
        let ws = dir.join("my-project");
        let sub = ws.join("src");
        let ignored = ws.join("node_modules");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::create_dir_all(&ignored).unwrap();
        std::fs::write(&cfg, "{}").unwrap();
        std::fs::write(ws.join("README.md"), "# My Project\nHello Explorer!").unwrap();
        std::fs::write(sub.join("main.rs"), "fn main() {}").unwrap();
        std::fs::write(ignored.join("pkg.js"), "// should be ignored").unwrap();

        // 1) switch_workspace 로 폴더 지정 및 recentWorkspaces 기록 확인
        let switched = switch_workspace(cfg.to_str().unwrap(), ws.to_str().unwrap()).unwrap();
        assert!(switched.ends_with("my-project"));
        let saved_cfg = read_config_json(cfg.to_str().unwrap());
        assert_eq!(saved_cfg["workspace"].as_str().unwrap(), switched);
        assert_eq!(saved_cfg["recentWorkspaces"][0].as_str().unwrap(), switched);

        // 2) workspace_tree_view 로 폴더 이름 및 트리 구조(폴더 우선, node_modules 제외) 확인
        let view = workspace_tree_view(cfg.to_str().unwrap(), &switched);
        assert_eq!(view["folderName"], "my-project");
        let tree = view["tree"].as_array().unwrap();
        assert_eq!(tree.len(), 2, "src dir + README.md file (node_modules ignored)");
        assert_eq!(tree[0]["name"], "src");
        assert_eq!(tree[0]["kind"], "dir");
        assert_eq!(tree[0]["children"][0]["name"], "main.rs");
        assert_eq!(tree[0]["children"][0]["relPath"], "src/main.rs");
        assert_eq!(tree[1]["name"], "README.md");
        assert_eq!(tree[1]["kind"], "file");

        // 3) read_file_preview 로 파일 내용 미리보기 확인
        let prev = read_file_preview(&switched, "README.md");
        assert_eq!(prev["ok"], true);
        assert_eq!(prev["name"], "README.md");
        assert_eq!(prev["editable"], true);
        assert!(prev["content"].as_str().unwrap().contains("Hello Explorer!"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_workspace_file_edits_detects_conflict_and_blocks_outside_workspace() {
        let dir = tmp("ws-file-edit");
        let ws = dir.join("proj");
        let outside = dir.join("outside.txt");
        std::fs::create_dir_all(&ws).unwrap();
        let target = ws.join("note.txt");
        std::fs::write(&target, "original line").unwrap();
        std::fs::write(&outside, "secret outside").unwrap();
        let bin_file = ws.join("data.bin");
        std::fs::write(&bin_file, &[0x89, 0x50, 0x4E, 0x47, 0x00, 0x01]).unwrap();

        let ws_str = ws.to_str().unwrap();

        // 1) 바이너리 파일은 editable=false 로 거절
        let bin_prev = read_file_preview(ws_str, "data.bin");
        assert_eq!(bin_prev["ok"], false);
        assert_eq!(bin_prev["binary"], true);
        assert_eq!(bin_prev["editable"], false);

        // 2) 정상 편집 저장
        let prev = read_file_preview(ws_str, "note.txt");
        assert_eq!(prev["ok"], true);
        assert_eq!(prev["editable"], true);
        let mtime = prev["mtimeMs"].as_u64();
        let saved = save_workspace_file(ws_str, "note.txt", "edited content", mtime, false).unwrap();
        assert_eq!(saved["ok"], true);
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "edited content");

        // 3) mtime 불일치 시 충돌 감지 (force=false) → 강제 저장(force=true) 성공
        let conflict = save_workspace_file(ws_str, "note.txt", "conflict write", Some(1), false).unwrap();
        assert_eq!(conflict["ok"], false);
        assert_eq!(conflict["conflict"], true);
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "edited content");

        let forced = save_workspace_file(ws_str, "note.txt", "forced write", Some(1), true).unwrap();
        assert_eq!(forced["ok"], true);
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "forced write");

        // 4) 작업 폴더 밖 경로는 차단
        assert!(save_workspace_file(ws_str, outside.to_str().unwrap(), "hack", None, true).is_err());
        assert!(save_workspace_file(ws_str, "../outside.txt", "hack", None, true).is_err());
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "secret outside");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_profile_connection_validates_url_and_probes_stub() {
        let dir = tmp("prof-conn");
        let cfg = dir.join("config.json");
        std::fs::write(&cfg, "{}").unwrap();
        let ws = dir.to_str().unwrap();

        // 1) 잘못된 URL 은 엔진 실행 전에 거절
        let bad = test_profile_connection(
            std::path::Path::new("connect-engine.exe"),
            cfg.to_str().unwrap(),
            ws,
            &serde_json::json!({
                "engine": "openai-compat",
                "baseUrl": "ftp://invalid",
            }),
        );
        assert_eq!(bad["ok"], false);
        assert!(bad["error"].as_str().unwrap().contains("올바른 서버 주소"));

        // 2) stub:// 서버는 doctor 경로로 reachable + stub-model 반환 확인
        if let Some(engine_bin) = locate_engine_bin() {
            let ok = test_profile_connection(
                &engine_bin,
                cfg.to_str().unwrap(),
                ws,
                &serde_json::json!({
                    "engine": "openai-compat",
                    "baseUrl": "stub://default",
                    "model": "",
                    "apiKey": "sk-dummy-test-only",
                }),
            );
            assert_eq!(ok["ok"], true, "stub probe failed: {ok}");
            assert_eq!(ok["models"][0], "stub-model");
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn phase_a_profile_keys_and_ui_state_persist() {
        let _guard = TEST_DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tmp("phase-a");
        let cfg = dir.join("config.json");
        let ws = dir.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(&cfg, r#"{"engine":"openai-compat","baseUrl":"http://127.0.0.1:8000/v1"}"#).unwrap();

        add_profile(
            cfg.to_str().unwrap(),
            ws.to_str().unwrap(),
            &serde_json::json!({
                "name": "srv-a",
                "engine": "openai-compat",
                "baseUrl": "http://127.0.0.1:8001/v1",
                "model": "m1",
                "apiKey": "sk-dummy-a",
                "applyNow": true
            }),
        )
        .unwrap();
        add_profile(
            cfg.to_str().unwrap(),
            ws.to_str().unwrap(),
            &serde_json::json!({
                "name": "srv-b",
                "engine": "openai-compat",
                "baseUrl": "http://127.0.0.1:8002/v1",
                "model": "m2",
                "apiKey": "sk-dummy-b",
                "applyNow": false
            }),
        )
        .unwrap();

        let pv = profiles_view(cfg.to_str().unwrap(), ws.to_str().unwrap());
        let pa = pv["profiles"].as_array().unwrap().iter().find(|p| p["name"] == "srv-a").unwrap();
        let pb = pv["profiles"].as_array().unwrap().iter().find(|p| p["name"] == "srv-b").unwrap();
        assert_eq!(pa["hasDedicatedKey"], true);
        assert_eq!(pb["hasDedicatedKey"], true);
        assert_eq!(lookup_profile_secret_key(cfg.to_str().unwrap(), ws.to_str().unwrap(), Some("srv-a")).as_deref(), Some("sk-dummy-a"));
        assert_eq!(lookup_profile_secret_key(cfg.to_str().unwrap(), ws.to_str().unwrap(), Some("srv-b")).as_deref(), Some("sk-dummy-b"));

        // A-4 UI 상태 영속화
        let saved = diff_undo::save_ui_state(
            cfg.to_str().unwrap(),
            &serde_json::json!({ "theme": "light", "windowWidth": 1340, "windowHeight": 820, "sidebarCollapsed": true }),
        );
        assert_eq!(saved["theme"], "light");
        assert_eq!(saved["windowWidth"], 1340);
        assert_eq!(saved["windowHeight"], 820);
        assert_eq!(saved["sidebarCollapsed"], true);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn phase_b_workspace_crud_search_terminal_diff_undo_trust() {
        let dir = tmp("phase-b");
        let ws = dir.join("ws");
        let cfg = dir.join("config.json");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(&cfg, "{}").unwrap();
        let ws_s = ws.to_str().unwrap();

        // 1) B-2 CRUD + 작업 폴더 경계 보호
        let created = workspace_ops::create_workspace_file(ws_s, "src/demo.rs", "fn main() {\n  let x = 42;\n}\n").unwrap();
        assert_eq!(created["ok"], true);
        assert!(workspace_ops::create_workspace_file(ws_s, "../escape.txt", "x").is_err());

        workspace_ops::create_workspace_dir(ws_s, "docs").unwrap();
        let renamed = workspace_ops::rename_workspace_entry(ws_s, "src/demo.rs", "app.rs").unwrap();
        assert_eq!(renamed["relPath"], "src/app.rs");

        // 2) B-2 전체 텍스트 검색
        let sr = workspace_ops::search_in_workspace(ws_s, "let x = 42", false, false, 50);
        assert_eq!(sr["ok"], true);
        assert_eq!(sr["totalMatches"], 1);
        assert_eq!(sr["files"][0]["relPath"], "src/app.rs");
        assert_eq!(sr["files"][0]["matches"][0]["line"], 2);

        // 3) B-1 LCS Diff + Undo/Redo
        let diff_lines = diff_undo::compute_line_diff("a\nb\nc", "a\nB\nc\nd");
        assert!(diff_lines.iter().any(|l| l["op"] == "del" && l["text"] == "b"));
        assert!(diff_lines.iter().any(|l| l["op"] == "add" && l["text"] == "B"));
        assert!(diff_lines.iter().any(|l| l["op"] == "add" && l["text"] == "d"));

        let mut um = connect_engine::undo::UndoManager::new(&ws);
        let cp_id = um.start_prompt();
        um.record_before("src/app.rs");
        std::fs::write(ws.join("src/app.rs"), "fn main() { /* updated */ }\n").unwrap();
        um.record_after("src/app.rs");
        um.commit(&cp_id);
        um.save(&ws).unwrap();

        let status = diff_undo::undo_status_view(ws_s);
        assert_eq!(status["undoCount"], 1);
        let dv = diff_undo::undo_diff_view(ws_s, &cp_id);
        assert_eq!(dv["ok"], true);
        assert_eq!(dv["files"][0]["path"], "src/app.rs");

        let undone = diff_undo::run_undo_action(ws_s, false);
        assert_eq!(undone["ok"], true);
        assert!(std::fs::read_to_string(ws.join("src/app.rs")).unwrap().contains("let x = 42"));
        let redone = diff_undo::run_undo_action(ws_s, true);
        assert_eq!(redone["ok"], true);
        assert!(std::fs::read_to_string(ws.join("src/app.rs")).unwrap().contains("updated"));

        // 4) B-4 TrustStore 관리 + 내장 터미널 실행
        let mut ts = connect_engine::trust::TrustStore::load(&ws);
        ts.trust("tool:write_file");
        ts.save(&ws).unwrap();
        assert_eq!(diff_undo::trust_rules_view(ws_s)["rules"].as_array().unwrap().len(), 1);
        assert_eq!(diff_undo::remove_trust_rule(ws_s, "tool:write_file")["ok"], true);
        assert_eq!(diff_undo::trust_rules_view(ws_s)["rules"].as_array().unwrap().len(), 0);

        let term = workspace_ops::run_terminal_command(ws_s, "echo CONNECT_TERM_OK", 15);
        assert_eq!(term["ok"], true);
        assert!(term["stdout"].as_str().unwrap_or("").contains("CONNECT_TERM_OK"));

        // 5) B-5 프롬프트 라이브러리 CRUD
        let saved_pl = diff_undo::save_prompt_library(
            cfg.to_str().unwrap(),
            &serde_json::json!([{ "id": "p1", "title": "Custom", "prompt": "Check code" }]),
        )
        .unwrap();
        assert_eq!(saved_pl["items"][0]["title"], "Custom");

        // 삭제 테스트
        assert_eq!(workspace_ops::delete_workspace_entry(ws_s, "docs").unwrap()["ok"], true);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn phase_c_mcp_brain_and_run_history_views_work() {
        struct EnvReset {
            data: Option<std::ffi::OsString>,
            log: Option<std::ffi::OsString>,
        }
        impl Drop for EnvReset {
            fn drop(&mut self) {
                match self.data.take() {
                    Some(v) => std::env::set_var(connect_engine::session::DATA_DIR_VAR, v),
                    None => std::env::remove_var(connect_engine::session::DATA_DIR_VAR),
                }
                match self.log.take() {
                    Some(v) => std::env::set_var(connect_engine::session::LOG_DIR_VAR, v),
                    None => std::env::remove_var(connect_engine::session::LOG_DIR_VAR),
                }
            }
        }
        let _guard = TEST_DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tmp("phase-c");
        let data_root = dir.join("data-root");
        std::fs::create_dir_all(&data_root).unwrap();
        let _env_reset = EnvReset {
            data: std::env::var_os(connect_engine::session::DATA_DIR_VAR),
            log: std::env::var_os(connect_engine::session::LOG_DIR_VAR),
        };
        std::env::set_var(connect_engine::session::DATA_DIR_VAR, &data_root);
        std::env::remove_var(connect_engine::session::LOG_DIR_VAR);
        let cfg = dir.join("config.json");
        let ws = dir.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(&cfg, "{}").unwrap();
        let cfg_s = cfg.to_str().unwrap();
        let ws_s = ws.to_str().unwrap();

        // 1) C-1 MCP 서버 추가 · 토글 · 삭제
        let v1 = mcp_brain::mcp_save_server(
            cfg_s,
            &serde_json::json!({
                "name": "local-mcp",
                "transport": "stdio",
                "command": "node",
                "argsText": "server.js --port 9000",
                "enabled": true
            }),
        )
        .unwrap();
        assert_eq!(v1["servers"].as_array().unwrap().len(), 1);
        let v2 = mcp_brain::mcp_toggle_server(cfg_s, "local-mcp", false).unwrap();
        assert_eq!(v2["servers"][0]["enabled"], false);
        let v3 = mcp_brain::mcp_delete_server(cfg_s, "local-mcp").unwrap();
        assert_eq!(v3["servers"].as_array().unwrap().len(), 0);

        // 2) C-3 Second Brain 노트 저장 · 목록 · 읽기 · 검색
        let saved_note = mcp_brain::brain_save_note(cfg_s, ws_s, "arch.md", "Architecture", "Rust tao + wry desktop").unwrap();
        assert_eq!(saved_note["ok"], true);
        let notes = mcp_brain::brain_notes_view(cfg_s, ws_s, "tao");
        assert_eq!(notes["notes"].as_array().unwrap().len(), 1);
        let read_back = mcp_brain::brain_read_note(cfg_s, ws_s, "arch.md").unwrap();
        assert!(read_back["content"].as_str().unwrap().contains("Rust tao + wry"));

        // 3) C-5 실행 이력 집계
        let mut rh = connect_engine::run_history::RunHistory::new(&ws);
        rh.start("r-1", "hello");
        rh.finish_with_metrics("r-1", "completed", "world", 2, "qwen_3.8", 120, 40, Some(350), Some(1000), Some(40.0));
        let hv = mcp_brain::run_history_view(ws_s, 10);
        assert_eq!(hv["totalRuns"], 1);
        assert_eq!(hv["completedRuns"], 1);
        assert_eq!(hv["avgTokensPerSec"], 40.0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pending_queue_cancel_take_and_pop_preserve_order_and_ids() {
        let q: Arc<Mutex<Vec<PendingQueueItem>>> = Arc::new(Mutex::new(vec![
            PendingQueueItem { id: "p-1".into(), text: "first".into(), display_text: "first".into(), mode: "queue".into() },
            PendingQueueItem { id: "p-2".into(), text: "second".into(), display_text: "second".into(), mode: "queue".into() },
            PendingQueueItem { id: "p-3".into(), text: "third".into(), display_text: "third".into(), mode: "queue".into() },
        ]));

        // 특정 항목 취소 (p-2)
        let removed = remove_pending_items(&q, Some("p-2"));
        assert_eq!(removed.len(), 1);
        assert_eq!(removed[0].id, "p-2");
        assert_eq!(q.lock().unwrap().len(), 2);

        // 특정 항목 바로 실행을 위한 추출 (p-3)
        let run_now = take_pending_item_by_id(&q, "p-3").unwrap();
        assert_eq!(run_now.text, "third");
        assert_eq!(q.lock().unwrap().len(), 1);

        // 남은 앞 항목 자동 소비 (p-1)
        let next = pop_front_pending_item(&q).unwrap();
        assert_eq!(next.id, "p-1");
        assert!(pop_front_pending_item(&q).is_none());

        // 전체 취소
        q.lock().unwrap().push(PendingQueueItem { id: "p-4".into(), text: "fourth".into(), display_text: "fourth".into(), mode: "queue".into() });
        let all = remove_pending_items(&q, None);
        assert_eq!(all.len(), 1);
        assert!(q.lock().unwrap().is_empty());
    }

    #[test]
    fn encode_clipboard_utf16_handles_unicode_paths_and_nul() {
        let sample = r"D:\0.Rust\Connect Code\한글 폴더\main.rs";
        let utf16 = encode_clipboard_utf16(sample);
        assert_eq!(*utf16.last().unwrap(), 0u16);
        let decoded = String::from_utf16(&utf16[..utf16.len() - 1]).unwrap();
        assert_eq!(decoded, sample);

        let empty = encode_clipboard_utf16("");
        assert_eq!(empty, vec![0u16]);
    }

    #[test]
    fn desktop_i18n_message_overrides_open_vscode_label() {
        let mut st_ko = connect_engine::config::Settings::default();
        st_ko.language = connect_engine::config::Language::Ko;
        let msg_ko = desktop_i18n_message(&st_ko, &Some("ko-KR".to_string()));
        assert_eq!(msg_ko["bundle"]["settings.openVscode"], "설정 편집");

        let mut st_en = connect_engine::config::Settings::default();
        st_en.language = connect_engine::config::Language::En;
        let msg_en = desktop_i18n_message(&st_en, &Some("en-US".to_string()));
        assert_eq!(msg_en["bundle"]["settings.openVscode"], "Edit settings");
    }

    #[test]
    fn stop_drains_old_queue_without_touching_new_prompts_in_ipc() {
        let ipc: IpcQueue = Arc::new(Mutex::new(vec![
            serde_json::json!({ "type": "prompt", "value": "brand new after stop", "promptId": "p-new" }),
            serde_json::json!({ "type": "stopGeneration" }),
        ]));
        let pending: Arc<Mutex<Vec<PendingQueueItem>>> = Arc::new(Mutex::new(vec![
            PendingQueueItem { id: "p-old".into(), text: "old queued".into(), display_text: "old queued".into(), mode: "queue".into() },
        ]));

        // stopGeneration 을 먼저 처리하면 기존 pending_queue 만 반환되고 ipc 의 새 prompt 는 남아 정상 디스패치된다.
        let stop = {
            let mut q = ipc.lock().unwrap();
            let hit = q.iter().any(|m| m["type"] == "stopGeneration");
            if hit {
                q.retain(|m| m["type"] != "stopGeneration");
            }
            hit
        };
        assert!(stop);
        let returned = remove_pending_items(&pending, None);
        assert_eq!(returned.len(), 1);
        assert_eq!(returned[0].id, "p-old");
        let remaining_ipc = ipc.lock().unwrap().clone();
        assert_eq!(remaining_ipc.len(), 1);
        assert_eq!(remaining_ipc[0]["promptId"], "p-new");
    }

    #[test]
    fn summarize_models_error_handles_auth_server_decode_and_masks_keys() {
        let s401 = summarize_models_error("HTTP 401 Unauthorized: Bearer sk-secret-123");
        assert!(s401.contains("401"));
        assert!(!s401.contains("sk-secret-123"));
        assert!(summarize_models_error("HTTP 500 Internal Server Error").contains("5xx"));
        assert!(summarize_models_error("error decoding response body").contains("JSON"));
        assert!(!summarize_models_error("connection refused").is_empty());
    }

    #[test]
    fn draft_already_saved_in_history_is_not_restored() {
        let history = vec![
            serde_json::json!({ "role": "user", "content": "첫 지시" }),
            serde_json::json!({ "role": "assistant", "content": "답" }),
            serde_json::json!({ "role": "user", "content": "중단된 지시\n" }),
            serde_json::json!({ "role": "assistant", "content": "[중단됨]" }),
        ];
        assert!(already_in_history(&history, "중단된 지시"));
        assert!(!already_in_history(&history, "첫 지시"), "마지막 지시만 본다");
        assert!(!already_in_history(&history, "저장되지 않은 지시"));
        assert!(!already_in_history(&[], "무엇이든"));
    }

    #[test]
    fn pending_draft_save_take_clear_roundtrip() {
        let ws = tmp("draft-rt");
        assert!(take_pending_draft(ws.to_str().unwrap()).is_none());
        save_pending_draft(ws.to_str().unwrap(), "  ");
        assert!(!pending_draft_path(ws.to_str().unwrap()).exists());

        save_pending_draft(ws.to_str().unwrap(), "크래시 전 작성하던 프롬프트");
        assert!(pending_draft_path(ws.to_str().unwrap()).exists());
        assert_eq!(
            take_pending_draft(ws.to_str().unwrap()).as_deref(),
            Some("크래시 전 작성하던 프롬프트")
        );
        // take_pending_draft 는 1회 소비 후 즉시 파일을 삭제해야 한다.
        assert!(!pending_draft_path(ws.to_str().unwrap()).exists());
        assert!(take_pending_draft(ws.to_str().unwrap()).is_none());

        save_pending_draft(ws.to_str().unwrap(), "완료되면 지워질 입력");
        clear_pending_draft(ws.to_str().unwrap());
        assert!(!pending_draft_path(ws.to_str().unwrap()).exists());
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn save_settings_persists_auto_load_global_claude_plugins() {
        let dir = tmp("save-claude-optin");
        let cfg = dir.join("config.json");
        std::fs::write(&cfg, "{}").unwrap();
        let ws = dir.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let m = serde_json::json!({
            "type": "desktop:saveSettings",
            "workspace": ws.to_string_lossy(),
            "advanced": {
                "integrations.claudeCompat.autoLoadGlobalPlugins": true
            }
        });
        let (applied, rejected) = save_settings(cfg.to_str().unwrap(), ws.to_str().unwrap(), &m);
        assert!(rejected.is_empty());
        assert!(applied.contains(&"integrations".to_string()));
        let view = settings_view(cfg.to_str().unwrap(), ws.to_str().unwrap());
        assert_eq!(
            view.pointer("/integrations/claudeCompat/autoLoadGlobalPlugins").and_then(|v| v.as_bool()),
            Some(true)
        );
        assert!(connect_engine::claude_compat::auto_load_global_claude_plugins(&view));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn desktop_session_file_uses_shared_data_root_and_migrates_legacy() {
        let _guard = TEST_DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tmp("shared-session");
        let data_root = dir.join("Connect Code");
        let ws = dir.join("proj");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&data_root).unwrap();

        // 기존 <workspace>/session.json 이 있으면 공용 <data_root>/workspaces/<slug>-<key>/session.json 으로 비파괴 마이그레이션.
        let legacy_ws_session = ws.join("session.json");
        std::fs::write(
            &legacy_ws_session,
            serde_json::json!({
                "active": "legacy-1",
                "conversations": [{
                    "id": "legacy-1",
                    "title": "CLI 대화",
                    "createdAt": 1700000000u64,
                    "updatedAt": 1700000000u64,
                    "messages": [{ "role": "user", "content": "공유 세션 확인" }]
                }]
            })
            .to_string(),
        )
        .unwrap();

        let prev = std::env::var_os(connect_engine::session::DATA_DIR_VAR);
        std::env::set_var(connect_engine::session::DATA_DIR_VAR, &data_root);
        let resolved = desktop_session_file(ws.to_str().unwrap());
        let restored = restored_messages(ws.to_str().unwrap());
        if let Some(p) = prev {
            std::env::set_var(connect_engine::session::DATA_DIR_VAR, p);
        } else {
            std::env::remove_var(connect_engine::session::DATA_DIR_VAR);
        }

        assert!(resolved.starts_with(&data_root));
        assert!(resolved.is_file());
        assert!(legacy_ws_session.is_file());
        assert_eq!(restored.len(), 1);
        assert_eq!(restored[0]["content"], "공유 세션 확인");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn local_a2a_server_binds_serves_agent_card_and_shuts_down() {
        use std::io::{Read, Write};
        use std::net::{TcpListener, TcpStream};

        let probe = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = probe.local_addr().unwrap().port();
        drop(probe);

        let ws = tmp("local-a2a");
        let a2a_cell = Arc::new(Mutex::new(LocalA2aInner::default()));
        let mut cfg = connect_engine::agent_manager::AgentsConfig::default();
        cfg.enabled = true;
        cfg.main_agent.name = "Desktop A2A Main".into();
        cfg.a2a.local_server_enabled = true;
        cfg.a2a.local_server_port = port;

        let st = sync_local_a2a_server(&a2a_cell, &cfg, ws.to_str().unwrap());
        assert!(st.running, "expected local A2A server running: {:?}", st.error);
        assert_eq!(st.port, port);

        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        stream
            .write_all(b"GET /.well-known/agent-card.json HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
            .unwrap();
        let mut raw = String::new();
        let _ = stream.read_to_string(&mut raw);
        assert!(raw.contains("200 OK"), "unexpected HTTP response: {raw}");
        assert!(raw.contains("Desktop A2A Main"), "missing card name: {raw}");

        cfg.a2a.local_server_enabled = false;
        let stopped = sync_local_a2a_server(&a2a_cell, &cfg, ws.to_str().unwrap());
        assert!(!stopped.running);
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn parse_skill_file_reads_multiline_yaml_folded_description() {
        let dir = tmp("skill-yaml");
        let skill_dir = dir.join("academy-guide");
        std::fs::create_dir_all(&skill_dir).unwrap();
        let skill_md = skill_dir.join("SKILL.md");
        std::fs::write(
            &skill_md,
            "---\nname: academy-guide\ndescription: >\n  Interactive academy walkthrough\n  for new developers.\n---\nBody text\n",
        ).unwrap();
        let parsed = parse_skill_detail(&skill_md, &std::collections::HashSet::new()).unwrap();
        assert_eq!(parsed["name"], "academy-guide");
        assert_eq!(parsed["description"], "Interactive academy walkthrough for new developers.");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn detect_corrupt_config_catches_invalid_json() {
        let dir = tmp("corrupt-cfg-detect");
        let cfg = dir.join("config.json");
        std::fs::write(&cfg, "{\"baseUrl\": \"http://127.0.0.1").unwrap();
        assert!(detect_corrupt_config(cfg.to_str().unwrap()).is_some());
        std::fs::write(&cfg, "{\"baseUrl\":\"http://127.0.0.1:8000/v1\"}").unwrap();
        assert!(detect_corrupt_config(cfg.to_str().unwrap()).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn r18_physical_to_logical_window_size_scales_dpi() {
        assert_eq!(physical_to_logical_window_size(1125, 813, 1.25), Some((900, 650)));
        assert_eq!(physical_to_logical_window_size(0, 800, 1.0), None);
    }
}
