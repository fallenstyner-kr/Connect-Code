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

/// 화면 언어에 맞는 데스크톱 문구 — `tr!("저장: {path}", "Saved: {path}")` (BUG-805).
macro_rules! tr {
    ($ko:literal, $en:literal $(, $arg:expr)* $(,)?) => {
        connect_engine::i18n::tr(&format!($ko $(, $arg)*), &format!($en $(, $arg)*))
    };
}

mod workspace_ops;
mod diff_undo;
mod mcp_brain;
mod live_turn;
mod bridge;
mod config_file;
mod desktop_control;
mod mark_overlay;
mod webview_options;
#[cfg(target_os = "windows")]
mod close_forward;

use std::collections::HashMap;
use std::io::BufRead;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;

use connect_engine::config::KeyPlace;
use connect_engine::mcp::{McpManager, McpServerConfig};
use connect_engine::mcp_host::{HostOptions, McpHost};
use serde_json::Value;
use tao::dpi::{LogicalSize, PhysicalSize, Size};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoop, EventLoopBuilder};
use tao::window::WindowBuilder;
use wry::http::Request;

enum Cmd {
    Eval(String, mpsc::Sender<String>),
    /// 결과를 기다리지 않는 스크립트 실행 — 엔진 스트림 전달용 (plan/07 §3.1). 같은 이벤트 루프
    /// 큐를 지나므로 `Eval` 과의 순서는 그대로 지켜진다.
    EvalFireAndForget(String),
    SetTitle(String),
    /// 화면에서 누른 외부 링크 — 확인을 받고 기본 브라우저로 넘긴다.
    OpenLink(String),
    /// 화면 제어 중 창을 작은 띠로 접거나(`true`) 되돌린다(P4-7).
    DesktopFold(bool),
    /// 화면 표시(P4-1) — 자료가 있으면 새로 그리고, 없으면 지운다.
    DesktopMarks(Option<Value>),
    /// 표시의 수명이 끝났다(그 사이 새로 그렸으면 무시).
    DesktopMarksExpired(u64),
    Exit,
}

/// 접기 전 창의 모습 — 되돌릴 때 쓴다.
struct Unfolded {
    position: Option<tao::dpi::PhysicalPosition<i32>>,
    size: tao::dpi::PhysicalSize<u32>,
    maximized: bool,
}

/// 접힌 띠의 크기(논리 픽셀).
const FOLDED_SIZE: (f64, f64) = (420.0, 48.0);

/// 창을 지금 모니터 위쪽 가운데의 작은 띠로 접는다. 최소화돼 있거나 모니터를 알 수 없으면 그대로 둔다.
fn fold_window(window: &tao::window::Window) -> Option<Unfolded> {
    if window.is_minimized() {
        return None;
    }
    let monitor = window.current_monitor()?;
    // 최대화를 먼저 풀고 읽는다 — 최대화 크기를 저장하면 펼친 뒤 최대화를 풀 때 화면만 한 창이 남는다.
    let maximized = window.is_maximized();
    window.set_maximized(false);
    let saved = Unfolded { position: window.outer_position().ok(), size: window.inner_size(), maximized };
    window.set_min_inner_size(None::<Size>);
    window.set_inner_size(LogicalSize::new(FOLDED_SIZE.0, FOLDED_SIZE.1));
    let spare = monitor.size().width as f64 - FOLDED_SIZE.0 * monitor.scale_factor();
    let x = monitor.position().x + (spare / 2.0).max(0.0).round() as i32;
    window.set_outer_position(tao::dpi::PhysicalPosition::new(x, monitor.position().y));
    window.set_always_on_top(true);
    Some(saved)
}

fn unfold_window(window: &tao::window::Window, saved: Unfolded) {
    window.set_always_on_top(false);
    window.set_min_inner_size(Some(Size::Logical(LogicalSize::new(720.0, 520.0))));
    window.set_inner_size(saved.size);
    if let Some(position) = saved.position {
        window.set_outer_position(position);
    }
    if saved.maximized {
        window.set_maximized(true);
    }
}

/// 화면 → 호스트 메시지 중 우선 통로로 보내는 종류 (plan/07 §3.2-1). 워커는 이 통로를
/// 일반 메시지보다 먼저, 일반 메시지 하나를 처리할 때마다 다시 비운다.
/// `desktop:cancelQueuedPrompt` 는 일부러 넣지 않는다 — 취소는 자기가 가리키는 `prompt` 보다
/// 먼저 처리되면 아직 대기열에 없는 항목을 찾지 못해 사라진다. `desktop:unsaved` 는 UI 스레드가
/// 바로 처리하므로 통로에 오지 않는다.
const PRIORITY_IPC_TYPES: &[&str] = &["stopGeneration", "permissionDecision", "userQuestionDecision"];

/// N-10: 앱 설정의 서버(메인 에이전트 서버를 비워 두면 따르는 곳).
fn app_server_json(settings: Option<&connect_engine::config::Settings>) -> Value {
    let Some(s) = settings else { return Value::Null };
    serde_json::json!({
        "profile": s.raw["activeProfile"].as_str().unwrap_or(""),
        "baseUrl": s.base_url,
        "model": s.model,
        "provider": match s.engine {
            connect_engine::config::EngineId::Anthropic => "anthropic",
            connect_engine::config::EngineId::OpenaiCompat => "openai_compatible",
        },
        // 설정에 정한 창. 없으면 서버가 알려 주는 값을 쓴다(`null`).
        "contextWindow": s.raw.pointer("/contextWindow/maxTokens").and_then(Value::as_u64)
            .filter(|&n| n >= 2_048).map(|n| n.min(2_000_000)),
    })
}

/// 49차 BUG-099: 관리 창이 지운 기본 에이전트를 되살릴 수 있게 알려 주는 목록.
fn builtin_agents_json(settings: Option<&connect_engine::config::Settings>) -> Value {
    let mut agents = connect_engine::skill_agents::builtin_dev_agents();
    if settings.map(|s| s.raw_bool("skills.bundled", true)).unwrap_or(true) {
        agents.extend(connect_engine::skill_agents::builtin_skill_agents());
    }
    serde_json::to_value(agents).unwrap_or(Value::Null)
}

/// 에이전트 설정 파일의 지금 내용을 가리키는 값. 파일이 없으면 빈 글.
fn agents_config_revision(path: &std::path::Path) -> String {
    use std::hash::{Hash, Hasher};
    match std::fs::read(path) {
        Ok(bytes) => {
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            bytes.hash(&mut hasher);
            format!("{:016x}", hasher.finish())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(_) => "unreadable".to_string(),
    }
}

/// 화면에 주는 설정에 `savedRevision` 을 싣는다 — 화면은 저장할 때 그대로 돌려준다(파일에는 적히지 않는다).
fn with_saved_revision(cfg: &connect_engine::agent_manager::AgentsConfig, path: &std::path::Path) -> Value {
    let mut shown = serde_json::to_value(cfg).unwrap_or_default();
    shown["savedRevision"] = Value::from(agents_config_revision(path));
    shown
}

/// 화면이 설정을 받은 뒤에 파일이 바뀌었는가. 값을 싣지 않은 요청은 확인하지 않는다.
fn agents_saved_elsewhere(config: &Value, path: &std::path::Path) -> bool {
    config["savedRevision"].as_str().is_some_and(|seen| seen != agents_config_revision(path))
}

/// 49차 BUG-100: 앱 설정을 따르는 메인 에이전트(저장한 파일이 없거나 메인 서버를 비워 둠)에는 파일 · 기본값이 아니라
/// 실행에 쓰이는 설정의 값을 보인다. 컨텍스트 창은 메인 대화가 에이전트 값을 읽지 않아 화면이 `appServer.contextWindow` 를 보인다.
fn show_app_generation_values(
    cfg: &mut connect_engine::agent_manager::AgentsConfig,
    settings: Option<&connect_engine::config::Settings>,
    saved: bool,
) {
    let Some(s) = settings else { return };
    // 파일이 없으면 앱 서버 주소가 채워져 있어도 엔진은 앱 설정으로 실행한다.
    if saved && cfg.main_agent.server.has_own_generation_values() {
        return;
    }
    let now = connect_engine::agent_manager::AgentsConfig::default_from_settings(s).main_agent.server;
    let server = &mut cfg.main_agent.server;
    server.temperature = now.temperature;
    server.max_tokens = now.max_tokens;
    (server.top_p, server.top_k, server.timeout_sec) = app_sampling(s);
}

/// 설정의 top-p · top-k · 시간 제한. 정하지 않은 top-p · top-k 는 요청에 싣지 않으므로 "서버 기본"인 에이전트 기본값이다.
fn app_sampling(settings: &connect_engine::config::Settings) -> (f64, u32, u64) {
    let unset = connect_engine::agent_manager::AgentsConfig::default().main_agent.server;
    (
        settings.top_p.unwrap_or(unset.top_p),
        settings.top_k.and_then(|v| u32::try_from(v).ok()).unwrap_or(unset.top_k),
        (settings.request_timeout_ms / 1_000).max(5),
    )
}

/// `show_app_generation_values` 의 짝 — 화면에 보인 앱 설정 값을 그대로 저장하면 "앱 설정을 따른다"로 남긴다.
/// 하나라도 고쳤으면 그대로 둔다(고친 값과 함께 보인 값이 실행에 쓰인다).
fn unpin_unchanged_main_server(
    cfg: &mut connect_engine::agent_manager::AgentsConfig,
    settings: &connect_engine::config::Settings,
) {
    let mut plain = cfg.clone();
    let server = &mut plain.main_agent.server;
    if (server.top_p, server.top_k, server.timeout_sec) == app_sampling(settings) {
        let unset = connect_engine::agent_manager::AgentsConfig::default().main_agent.server;
        (server.top_p, server.top_k, server.timeout_sec) = (unset.top_p, unset.top_k, unset.timeout_sec);
    }
    // 이미 비운 서버는 앱 설정을 따르므로, 보여 준 값을 파일에 남기지 않는다.
    if !plain.main_agent.server.has_own_generation_values() || plain.unpin_main_server_if_app_default(settings) {
        *cfg = plain;
    }
}

/// N-4: 탐색기 삭제가 진행 중인 항목 — 같은 항목을 연달아 지우라는 요청이 겹치지 않게 한다.
struct DeleteInFlight(String);

impl DeleteInFlight {
    fn slot() -> &'static std::sync::Mutex<std::collections::HashSet<String>> {
        static SLOT: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> = std::sync::OnceLock::new();
        SLOT.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()))
    }
    /// 이미 같은 항목을 지우는 중이면 `None`.
    fn claim(workspace: &str, rel: &str) -> Option<Self> {
        let key = format!("{}\u{1}{}", workspace.to_lowercase(), rel.replace('\\', "/").to_lowercase());
        let mut set = Self::slot().lock().unwrap_or_else(|e| e.into_inner());
        // `then_some` 는 값을 먼저 만들어 버린다 — 거절될 때 만든 값이 잠금을 쥔 채 드롭되면 스스로 교착한다.
        if set.insert(key.clone()) { Some(DeleteInFlight(key)) } else { None }
    }
}

impl Drop for DeleteInFlight {
    fn drop(&mut self) {
        Self::slot().lock().unwrap_or_else(|e| e.into_inner()).remove(&self.0);
    }
}

fn is_priority_ipc(msg: &Value) -> bool {
    msg["type"].as_str().is_some_and(|t| PRIORITY_IPC_TYPES.contains(&t))
}

/// 화면 메시지를 워커로 보내는 쪽 — `type` 을 한 번 보고 우선/일반 통로로 나눈다.
/// 예전의 `Arc<Mutex<Vec<Value>>>` 는 워커가 종류마다 잠그고 전체를 훑었다.
#[derive(Clone)]
struct IpcQueue {
    priority: mpsc::Sender<Value>,
    normal: mpsc::Sender<Value>,
}

impl IpcQueue {
    fn push(&self, msg: Value) {
        let lane = if is_priority_ipc(&msg) { &self.priority } else { &self.normal };
        // 받는 워커가 없으면(시험 · 종료 중) 버린다 — 예전 큐도 아무도 꺼내지 않았다.
        let _ = lane.send(msg);
    }
}

/// 워커가 쥐는 받는 쪽.
struct IpcInbox {
    priority: mpsc::Receiver<Value>,
    normal: mpsc::Receiver<Value>,
}

impl IpcInbox {
    /// 지금 쌓인 우선 메시지를 모두 꺼낸다.
    fn take_priority(&self) -> Vec<Value> {
        self.priority.try_iter().collect()
    }

    /// 일반 메시지 하나를 도착 순서대로 꺼낸다. 없으면 기다리지 않는다.
    fn next_normal(&self) -> Option<Value> {
        self.normal.try_recv().ok()
    }
}

fn ipc_channel() -> (IpcQueue, IpcInbox) {
    let (priority_tx, priority_rx) = mpsc::channel();
    let (normal_tx, normal_rx) = mpsc::channel();
    (
        IpcQueue { priority: priority_tx, normal: normal_tx },
        IpcInbox { priority: priority_rx, normal: normal_rx },
    )
}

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
    /// 화면이 보낸 첨부(`{name, type, data}`) — 입력칸으로 돌려줄 때 함께 준다 (49차 BUG-033).
    #[serde(skip)]
    files: Vec<Value>,
}

/// 대기하던 지시를 입력칸으로 돌려줄 때의 (글, promptId, 첨부) — 대기한 순서 그대로.
fn returned_prompts(items: &[PendingQueueItem]) -> (String, Vec<Value>, Vec<Value>) {
    (
        items.iter().map(|i| i.display_text.as_str()).collect::<Vec<_>>().join("\n\n"),
        items.iter().map(|i| Value::String(i.id.clone())).collect(),
        items.iter().flat_map(|i| i.files.iter().cloned()).collect(),
    )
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
    /// BUG-001(12차 QA, 2026-12-01): 엔진이 `streamEnd` 없이 죽은 뒤 `recover_from_unexpected_engine_exit`
    /// 가 대기열을 비우는 동안 켠다. `engine_is_generating` 은 프로세스 생존 여부만으로도 꺼지므로
    /// (죽은 프로세스는 `engine_busy` 값과 무관하게 "idle"로 보인다) 이 플래그가 없으면 워커가
    /// 200ms 주기 폴링만으로도 복구보다 먼저 대기 중이던 프롬프트를 집어 재실행해 버린다.
    engine_crash_recovering: Arc<AtomicBool>,
    /// 호스트가 관리하는 대기 명령어 큐 — 취소 · 바로 실행 · promptId 동기화를 지원한다.
    pending_queue: Arc<Mutex<Vec<PendingQueueItem>>>,
    /// D-3: Win32 작업표시줄 알림용 창 핸들.
    window_hwnd: Arc<Mutex<isize>>,
    /// A-4: 현재 창 크기 추적(종료 시 config.json 에 저장).
    window_size: Arc<Mutex<(u32, u32)>>,
    /// 전체점검 QA item11: 창 위치(모니터 좌표, 음수 가능)도 크기와 같은 방식으로 추적 — 전엔
    /// `WindowEvent::Moved` 핸들러가 없어 창 크기만 저장되고 위치는 매번 OS 기본값으로 열렸다.
    window_position: Arc<Mutex<Option<(i32, i32)>>>,
    regen_prompts: Arc<Mutex<HashMap<String, String>>>,
    /// BUG-008: 상주 데몬의 2번째 이후 턴도 정확한 프롬프트로 다시 생성(Regenerate)되게 추적.
    latest_prompt: Arc<Mutex<String>>,
    /// `latest_prompt` 를 엔진에 보내기 직전의 대화 — 끊긴 실행이 그 지시를 이미 저장했는지 가린다.
    turn_start: Arc<Mutex<TurnStart>>,
    /// BUG-110: 지금 진행 중인 턴 자신의 안정적인 id — `dispatch_prompt_now`가 디스패치하는
    /// 순간 한 번 정하고, 그 턴이 자동 이어쓰기로 `streamEnd`를 여러 번 내도 바뀌지 않는다.
    /// `regenerationId`를 이 값 그대로 쓴다 — "스트림이 끝날 때마다 새로 뽑아 그 순간의 전역
    /// 변수를 스냅샷한다"는 옛 설계(매 `streamEnd`마다 uuid 새로 뽑기)를 없앤다.
    current_prompt_id: Arc<Mutex<String>>,
    /// 진행 중인 차례의 화면 메시지 — 새로고침(`ready`) 때 다시 보낸다 (BUG-606).
    live_turn: Arc<Mutex<live_turn::LiveTurn>>,
    /// 화면에 보이는 저장된 대화 — 다른 창 · 명령줄이 바꾸면 다시 그린다 (49차 BUG-029 · 110).
    shown: Arc<Mutex<live_turn::ShownConversation>>,
    /// 폴더를 옮기며 입력 초안으로 돌려 둔 지시의 첨부(작업 폴더별) — 그 폴더로 돌아오면 입력칸에 함께 돌려준다.
    held_files: Arc<Mutex<HashMap<String, Vec<Value>>>>,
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
    /// 편집기에 저장하지 않은 내용이 있는 파일 — 창 닫기 · 폴더 전환 전에 묻는다.
    unsaved: Arc<Mutex<Vec<String>>>,
    /// 저장하지 않은 입력이 있는 창(설정 · 에이전트 · 템플릿). 창 닫기 때만 묻는다.
    unsaved_windows: Arc<Mutex<Vec<String>>>,
    /// 앱이 띄워 두는 MCP 서버. 창을 연 뒤에 만든다.
    mcp_host: Arc<OnceLock<McpHost>>,
    /// 설정된 작업 폴더가 없어 기본 폴더를 연 경우의 그 경로.
    missing_workspace: Arc<Mutex<Option<String>>>,
    terminal: Arc<Mutex<TerminalState>>,
    /// plan_skydive: 데스크톱 제어 — 카드 대상 창 기억·포커스 복원·캡처 제외·Esc 중지.
    desktop_ctl: Arc<desktop_control::DesktopControl>,
}

#[derive(Default)]
struct TerminalState {
    /// 실행 중인 명령의 중지 신호.
    running: Option<Arc<AtomicBool>>,
    /// `(작업 폴더, 마지막 명령이 끝난 위치)`.
    directory: Option<(String, String)>,
}

/// 설정 · 환경변수의 작업 폴더를 고른다. 그 폴더가 없으면 만들지 않고 기본 폴더를 연다 —
/// 옮기거나 지운 프로젝트 자리에 빈 폴더를 만들어 쓰지 않는다(BUG-010). 설정은 바꾸지 않아
/// 드라이브가 돌아오면 다음 실행에서 그 폴더를 연다.
///
/// 돌려주는 값: `(열 폴더, 없어서 열지 못한 폴더)`.
fn choose_workspace(configured: Option<String>, default: &str) -> (String, Option<String>) {
    match configured {
        Some(path) if std::path::Path::new(&path).is_dir() => (path, None),
        Some(path) if path != default => (default.to_string(), Some(path)),
        _ => (default.to_string(), None),
    }
}

/// 예/아니요를 묻는다. 기본은 "아니요".
fn confirm_dialog(owner: isize, text: &str) -> bool {
    const YES_NO: u32 = 0x4;
    const WARNING: u32 = 0x30;
    const DEFAULT_SECOND: u32 = 0x100;
    const SET_FOREGROUND: u32 = 0x10000;
    const TOPMOST: u32 = 0x40000;
    const YES: i32 = 6;
    // H-3: IDE 브리지(`--bridge vscode|vs2022`)는 소유 창이 없다(`owner == 0`) — 그대로 띄우면 확인 창이 IDE 창
    // 뒤에 숨어 아무도 못 보고 대화가 멈춘 것처럼 보였다. 소유 창이 없을 때는 맨 앞으로 올린다.
    let front = if owner == 0 { SET_FOREGROUND | TOPMOST } else { 0 };
    message_box(owner, text, YES_NO | WARNING | DEFAULT_SECOND | front) == YES
}

#[cfg(target_os = "windows")]
fn message_box(owner: isize, text: &str, flags: u32) -> i32 {
    #[link(name = "user32")]
    extern "system" {
        fn MessageBoxW(owner: isize, text: *const u16, caption: *const u16, flags: u32) -> i32;
    }
    let text = encode_clipboard_utf16(text);
    let caption = encode_clipboard_utf16("Connect Code");
    // SAFETY: 두 문자열은 NUL 로 끝나고 호출 동안 살아 있다.
    unsafe { MessageBoxW(owner, text.as_ptr(), caption.as_ptr(), flags) }
}

/// 이 플랫폼에는 기본 확인 창이 없다. 예전에는 무조건 "예"(6)를 돌려줘 비신뢰 MCP 서버 승인 같은 확인이 자동으로
/// 통과됐다(H-3) — 이제 "아니요"(7)로 닫는다(안전한 쪽). 정보 창(오류 알림)은 반환값을 쓰지 않으므로 영향이 없다.
#[cfg(not(target_os = "windows"))]
fn message_box(_owner: isize, text: &str, _flags: u32) -> i32 {
    eprintln!("{text}\n  (이 플랫폼에는 확인 창이 없어 '아니요'로 처리했습니다 / no native dialog here — treated as No)");
    7
}

/// 앱 화면의 주소. 이 밖의 페이지는 화면에 열지 않고, 호스트에 아무것도 시킬 수 없다 —
/// 답 속의 링크를 누르면 그 웹 페이지가 터미널 명령까지 실행할 수 있었다.
fn is_app_page(url: &str) -> bool {
    ["http://connectcode.localhost/", "https://connectcode.localhost/", "connectcode://localhost/"]
        .iter()
        .any(|origin| url.starts_with(origin))
}

/// 기본 브라우저로 넘겨도 되는 링크 — 웹 주소만. `file:` 같은 주소는 프로그램을 실행시킬 수 있다.
fn is_web_link(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    (lower.starts_with("http://") || lower.starts_with("https://"))
        && url.len() <= 4096
        && !url.chars().any(|c| c.is_control() || c.is_whitespace() || c == '"')
}

fn link_question(url: &str) -> String {
    let shown: String = url.chars().take(400).collect();
    let more = if shown.len() < url.len() { "…" } else { "" };
    tr!("이 링크를 기본 브라우저에서 열까요?\n\n{shown}{more}", "Open this link in your default browser?\n\n{shown}{more}")
}

/// 링크를 대신 열고 끝나는 도우미로 자기 자신을 띄우는 인자 — `open_url_helper`.
const OPEN_URL_ARG: &str = "--open-url";

/// 열지 못하면 `false`. 도우미가 끝날 때까지 기다린다.
#[cfg(target_os = "windows")]
fn open_in_browser(url: &str) -> bool {
    // 49차 BUG-001 의 같은 원인: 이 프로세스에서 바로 열면 그때 켜지는 브라우저가 창의 자식이 되어 창을 닫을 때 함께
    // 끝난다. 작업 객체에서 빠져나간 자기 복사본이 연다.
    let helper = std::env::current_exe().and_then(|exe| connect_engine::process_tree::spawn_outside_job(Command::new(exe).arg(OPEN_URL_ARG).arg(url), 0));
    match helper {
        Ok(mut helper) => helper.wait().is_ok_and(|status| status.success()),
        Err(_) => shell_open(url),
    }
}

/// `--open-url` 도우미의 종료 코드 — 0 이면 열었다. 웹 주소가 아니면 열지 않는다.
fn open_url_helper(url: Option<&str>, open: impl Fn(&str) -> bool) -> i32 {
    match url {
        Some(url) if is_web_link(url) && open(url) => 0,
        _ => 1,
    }
}

#[cfg(target_os = "windows")]
fn shell_open(url: &str) -> bool {
    #[link(name = "shell32")]
    extern "system" {
        fn ShellExecuteW(owner: isize, verb: *const u16, file: *const u16, parameters: *const u16, directory: *const u16, show: i32) -> isize;
    }
    let verb = encode_clipboard_utf16("open");
    let target = encode_clipboard_utf16(url);
    const SHOW_NORMAL: i32 = 1;
    // SAFETY: 두 문자열은 NUL 로 끝나고 호출 동안 살아 있다. 나머지는 NULL 이 허용된다.
    let result = unsafe { ShellExecuteW(0, verb.as_ptr(), target.as_ptr(), std::ptr::null(), std::ptr::null(), SHOW_NORMAL) };
    result > 32
}

#[cfg(not(target_os = "windows"))]
fn shell_open(url: &str) -> bool {
    let opener = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    Command::new(opener).arg(url).spawn().is_ok()
}

#[cfg(not(target_os = "windows"))]
fn open_in_browser(url: &str) -> bool {
    shell_open(url)
}

fn unsaved_list(files: &[String]) -> String {
    let mut list: Vec<String> = files.iter().take(10).map(|f| format!("  • {f}")).collect();
    if files.len() > 10 {
        list.push(format!("  … +{}", files.len() - 10));
    }
    list.join("\n")
}

/// 작업을 끊기 전에 묻는 말에 붙인다 — 이번 실행의 하위 에이전트가 하던 일은 병합되지 않고 폴더에만 남고, 창이 닫힌 뒤에는
/// 알릴 곳이 없다.
fn agent_folders_note(workspace: &str, start: &Mutex<TurnStart>) -> String {
    let since = start.lock().unwrap_or_else(|e| e.into_inner()).agents_since;
    let Some(since) = since.filter(|_| !workspace.is_empty()) else { return String::new() };
    let folders = connect_engine::tools::unrecorded_agent_folders(std::path::Path::new(workspace), since);
    if folders.is_empty() {
        return String::new();
    }
    let list: Vec<String> = folders.iter().map(|dir| dir.display().to_string()).collect();
    tr!("\n하위 에이전트가 하던 작업은 병합되지 않고 이 폴더에 남습니다:\n{}", "\nThe sub-agents' unfinished work is not merged. It stays in:\n{}", unsaved_list(&list))
}

/// 폴더를 바꾸기 전에 물어야 하는 말 — 저장하지 않은 편집 내용도, 실행 중인 작업도 없으면 `None`(바로 바꿔도 된다).
fn leave_workspace_question(ctx: &Ctx) -> Option<(isize, String)> {
    let files = ctx.unsaved.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let mut parts = Vec::new();
    if !files.is_empty() {
        parts.push(tr!("저장하지 않은 파일이 있습니다:\n{}\n\n폴더를 바꾸면 이 변경은 사라집니다.", "Some files are not saved:\n{}\n\nChanging the folder discards these changes.", unsaved_list(&files)));
    }
    // DT-02: 폴더를 바꾸면 실행 중인 엔진을 끈다 — 저장하지 않은 파일이 없어도 먼저 묻는다.
    let left = || agent_folders_note(&ctx.workspace, &ctx.turn_start);
    if engine_is_generating(ctx) {
        parts.push(tr!("작업이 실행 중입니다. 폴더를 바꾸면 진행 중인 작업이 중단됩니다 (대화 내용은 보존됩니다).{}", "A task is still running. Changing the folder stops it (the conversation is kept).{}", left()));
    } else if has_background_work(&ctx.workspace, &ctx.engine) {
        parts.push(tr!("하위 에이전트가 뒤에서 작업하고 있습니다. 폴더를 바꾸면 그 작업이 중단됩니다.{}", "A sub-agent is still working in the background. Changing the folder stops it.{}", left()));
    }
    if parts.is_empty() {
        return None;
    }
    parts.push(tr!("계속할까요?", "Continue?"));
    let owner = *ctx.window_hwnd.lock().unwrap_or_else(|e| e.into_inner());
    Some((owner, parts.join("\n\n")))
}

/// 설정 저장 · 가져오기(`message`)가 작업 폴더를 `new_folder` 로 바꾸는데 물을 것이 있으면, 별도 스레드에서 묻고 `true` 를
/// 돌려준다 — "예" 면 같은 메시지를 `confirmed` 로 다시 넣고, "아니요" 면 아무것도 저장하지 않았다고 화면에 알린다.
/// 확인 창이 IPC 워커를 붙잡지 않는다(plan/11 R-1 · R-2).
fn ask_before_leaving_workspace(ctx: &Ctx, proxy: &tao::event_loop::EventLoopProxy<Cmd>, message: &Value, new_folder: &str) -> bool {
    let new_folder = clean_path_input(new_folder);
    let changes_folder = !new_folder.is_empty()
        && new_folder != ctx.workspace.as_str()
        && std::path::Path::new(new_folder).is_dir();
    if message["confirmed"].as_bool() == Some(true) || !changes_folder {
        return false;
    }
    let Some((owner, text)) = leave_workspace_question(ctx) else { return false };
    let ipc = ctx.ipc.clone();
    let wake = ctx.ipc_wake.clone();
    let proxy = proxy.clone();
    let mut again = message.clone();
    again["confirmed"] = Value::Bool(true);
    thread::spawn(move || {
        if confirm_dialog(owner, &text) {
            ipc.push(again);
            wake_worker(&wake);
        } else {
            // 설정 화면이 "저장 중" 에서 기다리지 않게 — 아무것도 저장하지 않았다고 알린다.
            let _ = eval_call(
                &proxy,
                "window.__connectDesktop && window.__connectDesktop.settingsSaved",
                &serde_json::json!({
                    "applied": [],
                    "rejected": [tr!("작업 폴더를 바꾸지 않기로 해 설정을 저장하지 않았습니다.", "Settings were not saved because you chose not to change the folder.")],
                }),
            );
        }
    });
    true
}

/// 화면 제어 표시(캡처 제외 · Esc 감시 · 창 접기 · 번호 표시)를 푼다 — 실행을 끊는 경로는 모두 이것을 부른다(DT-03).
fn release_desktop_control(ctx: &Ctx, proxy: &tao::event_loop::EventLoopProxy<Cmd>) {
    ctx.desktop_ctl.end_session();
    let _ = proxy.send_event(Cmd::DesktopFold(false));
    let _ = proxy.send_event(Cmd::DesktopMarks(None));
}

/// 엔진이 끝났다 — 그 엔진의 화면 제어를 풀고, 답을 받을 곳이 없어진 승인·질문 카드를 닫는다. 끝나기 직전의 출력이 창을 다시
/// 접었을 수 있으므로 엔진이 **끝난 뒤에** 부른다.
fn clear_after_engine_exit(ctx: &Ctx, proxy: &tao::event_loop::EventLoopProxy<Cmd>) {
    release_desktop_control(ctx, proxy);
    const CLOSE: &str = "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.closeLeftCards()";
    const RUNS: &str = "window.__connectAgentManagerUi && window.__connectAgentManagerUi.onEngineExit()";
    for script in [CLOSE, RUNS] {
        let _ = proxy.send_event(Cmd::EvalFireAndForget(script.into()));
    }
}

const BRAIN_NOTES_LIST: &str = "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.onBrainNotesList";

/// DT-04: 노트 목록을 뒤에서 만들어 `function` 에 보낸다 — 큰 볼트를 훑는 동안 IPC 워커(중지 · 승인 응답)를 붙잡지 않는다.
/// `saved`(저장 결과 — 요청 번호와 경로 또는 오류)는 목록에 덧붙인다. 그 사이 새 요청이 왔으면 늦게 끝난 **검색**의 답은
/// 버린다(저장 결과는 버리지 않는다).
fn spawn_brain_notes(
    ctx: &Ctx,
    proxy: &tao::event_loop::EventLoopProxy<Cmd>,
    function: &'static str,
    query: &str,
    saved: Option<Value>,
) {
    static LATEST: AtomicU64 = AtomicU64::new(0);
    let request = LATEST.fetch_add(1, Ordering::SeqCst) + 1;
    let (config_file, workspace, query) = (ctx.config_file.clone(), ctx.workspace.clone(), query.to_string());
    let proxy = proxy.clone();
    thread::spawn(move || {
        let mut view = mcp_brain::brain_notes_view(&config_file, &workspace, &query);
        match (saved, view.as_object_mut()) {
            (Some(Value::Object(saved)), Some(view)) => view.extend(saved),
            (None, _) if LATEST.load(Ordering::SeqCst) != request => return,
            _ => {}
        }
        let _ = eval_call(&proxy, function, &view);
    });
}

/// MCP 대시보드가 그릴 내용 — 설정 파일 서버에 작업 폴더의 `.mcp.json` · Claude 호환 서버와 실시간 연결 상태(`live`)를
/// 함께 싣는다. 저장 · 토글 · 삭제 뒤에도 같은 모양으로 다시 그려야 한다 — 예전에는 그 셋이 설정 파일 서버만 담은 보기를
/// 돌려줘, 변경 직후 `.mcp.json` 서버와 연결 상태 표시가 화면에서 사라졌다(B-4).
fn mcp_dashboard_view(ctx: &Ctx) -> Value {
    let mut view = mcp_brain::mcp_view_with_workspace(&ctx.config_file, Some(&ctx.workspace));
    view["live"] = Value::Array(ctx.mcp_host.get().map(|h| h.snapshot()).unwrap_or_default());
    view
}

/// MCP 창의 조작이 실패했을 때 — 창을 디스크 상태로 다시 그린 **뒤에** 사유를 보인다(순서가 바뀌면 다시 그리며 지워진다).
fn report_mcp_failure(proxy: &tao::event_loop::EventLoopProxy<Cmd>, ctx: &Ctx, reason: &str) {
    let _ = eval_call(proxy, "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.openMcpDashboard", &mcp_dashboard_view(ctx));
    let _ = eval_call(proxy, "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.onMcpSaveError", &serde_json::json!({ "error": reason }));
    let _ = eval_message(proxy, &notice(reason, "MCP", "warning"));
}

/// 설정을 적용한 뒤의 공통 후처리 — `desktop:saveSettings` 와 `desktop:importSettings`(M-5)가 함께 쓴다.
/// 예전에는 가져오기가 이 후처리(작업 폴더 전환 · 엔진 UI 언어 · 웜 엔진 재시작 · 언어 번들 갱신)를 건너뛰어,
/// 가져온 `workspace` · `language` 가 화면에 반영되지 않았다.
/// `origin` 은 보낸 쪽이 적은 표지다 — IDE 확장이 자기 요청의 답을 화면의 저장과 가른다. 화면의 요청은 `null`.
fn after_settings_applied(ctx_w: &mut Ctx, proxy_w: &tao::event_loop::EventLoopProxy<Cmd>, applied: &[String], rejected: &[String], origin: &Value) {
    sync_engine_ui_language(&ctx_w.config_file);
    if applied.iter().any(|k| k == "workspace") {
        if let Some(new_ws) = read_config_json(&ctx_w.config_file)["workspace"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
        {
            if new_ws != ctx_w.workspace {
                // DL-06(코드감사 2026-12-01): 사이드바 폴더 전환(`after_workspace_switch`)과
                // 달리 이 분기는 `pending_queue`/`stop_epoch`를 그대로 두고, 열려 있던
                // 미저장 편집기도 닫지 않고, 새 작업공간의 입력 초안도 복원하지 않았다 —
                // 단일 함수로 통합해 둘 다 같은 안전장치를 쓰게 한다.
                after_workspace_switch(ctx_w, proxy_w, new_ws);
            }
        }
    }
    // UI 표시 전용 키(language, outputVisibility.*) 이외의 런타임/연결/키 설정 변경 시 웜 데몬 재기동 (BUG-024).
    let needs_engine_reload = applied.iter().any(|k| {
        k != "language" && !k.starts_with("outputVisibility.") && k != "workspace"
    });
    if needs_engine_reload && !engine_is_generating(&ctx_w) {
        retire_idle_engine(&ctx_w);
    } else if needs_engine_reload {
        // 37차 QA BUG-1210-001: 생성 중엔 엔진을 끄지 않는다 — 엔진이 답을 마친 뒤 바뀐 설정 파일을
        // 다시 읽는다. 저장이 지금 답에는 쓰이지 않는다는 것을 알린다.
        let _ = eval_message(proxy_w, &notice(
            &tr!("지금 답이 끝난 뒤 다음 지시부터 적용됩니다.", "This applies from the next instruction, after the current answer finishes."),
            &tr!("설정", "Settings"),
            "info",
        ));
    }
    let _ = eval_call(
        proxy_w,
        "window.__connectDesktop && window.__connectDesktop.settingsSaved",
        &serde_json::json!({ "applied": applied, "rejected": rejected, "origin": origin }),
    );
    // UI 언어가 바뀌면 재시작 없이 화면 문구를 새 언어로 다시 받는다 (`i18n:get` → `i18n:update`).
    if applied.iter().any(|k| k == "language") {
        let _ = eval_call(
            proxy_w,
            "(function (l) { window.__connectLocale = l; if (window.ConnectMessaging) { window.ConnectMessaging.post('i18n:get'); } })",
            &Value::from(ui_locale(&ctx_w.config_file)),
        );
    }
    // 출력 표시 옵션을 즉시 반영하고, 헤더(모드 · 모델)와 좌측 파일 탐색기 갱신은 백그라운드로 오프로드해 IPC 워커 블로킹을 막는다.
    let _ = eval_message(proxy_w, &output_visibility_message(&ctx_w.config_file));
    spawn_a2a_resync(ctx_w);
    let ctx_save = ctx_w.clone();
    let proxy_save = proxy_w.clone();
    thread::spawn(move || {
        send_header(&ctx_save, &proxy_save);
        spawn_workspace_tree(&ctx_save, &proxy_save);
    });
}

/// 작업 폴더를 떠나기 전에 엔진을 끝내고, 실행 중이었으면 그 흔적을 떠나는 폴더에 남긴다.
fn stop_run_before_leaving(ctx: &Ctx, proxy: &tao::event_loop::EventLoopProxy<Cmd>) {
    let was_running = engine_is_generating(ctx);
    let pid = ctx.engine.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(std::process::Child::id);
    shutdown_warm_engine(&ctx.workspace, &ctx.engine, &ctx.engine_busy);
    // 끊긴 엔진의 읽기 스레드는 세대가 달라 화면 제어를 풀지 않는다 — 여기서 푼다(DT-03).
    clear_after_engine_exit(ctx, proxy);
    if was_running {
        // DT-02: 사용자가 알고 끊은 실행이다 — 다음 시작이 "비정상 종료" 로 적기 전에 중지로 남긴다.
        record_interrupted_turn(ctx, true);
        if let Some(pid) = pid {
            close_killed_run(&ctx.workspace, pid);
        }
        connect_engine::undo::UndoManager::mark_aborted_on_disk(
            std::path::Path::new(&ctx.workspace),
            &tr!("데스크톱에서 중지됨", "Stopped from the desktop app"),
        );
    }
}

/// 끝을 적지 못하고 꺼진 엔진(`pid`)의 실행을 "중지" 로 남긴다(49차 BUG-057).
fn close_killed_run(workspace: &str, pid: u32) {
    connect_engine::run_history::RunHistory::load(std::path::Path::new(workspace)).finish_interrupted(pid, "aborted");
}

/// 작업 폴더를 바꾼 뒤의 화면 · 엔진 상태 갱신.
fn after_workspace_switch(ctx: &mut Ctx, proxy: &tao::event_loop::EventLoopProxy<Cmd>, new_ws: String) {
    // DL-06(코드감사 2026-12-01): 이전엔 전환 시 `pending_queue`를 비우지 않아, 작업공간 A에서
    // 실행 중 대기열에 올려 둔 후속 프롬프트가 다음 워커 루프에서 **작업공간 B를 상대로
    // 자동 실행**될 수 있었다(BUG-001과 같은 종류의 경쟁이지만 대상이 다른 프로젝트라 더
    // 위험). `stop_epoch`도 올려 둔다 — 이전 엔진이 전환 뒤에도 출력을 흘리거나 죽으면, 그
    // 리더 스레드가 "예기치 않은 종료"로 오인해 지금 보이는(새) 작업공간 화면에 엉뚱한
    // 오류 카드를 띄우지 않는다. 비운 대기열은 버리지 않고 이전 작업공간의 입력 초안으로
    // 돌려 둔다 — 그 폴더로 돌아오면 `send_input_draft`가 그대로 복원한다.
    ctx.stop_epoch.fetch_add(1, Ordering::SeqCst);
    // 디바운스 중인 초안을 먼저 적는다 — 아래에서 읽고 덧붙여 쓴 글을 늦게 도착한 옛 초안이 덮지 않게.
    flush_input_drafts();
    let returned = remove_pending_items(&ctx.pending_queue, None);
    let (returned_text, mut left_behind, files) = returned_prompts(&returned);
    // 앞 폴더의 지시 말풍선(대기 중 · 막 보내 아직 시작 전)은 새 폴더 화면에 남기지 않는다.
    if engine_is_generating(ctx) {
        left_behind.push(Value::String(ctx.current_prompt_id.lock().unwrap_or_else(|e| e.into_inner()).clone()));
    }
    if !files.is_empty() {
        ctx.held_files.lock().unwrap_or_else(|e| e.into_inner()).entry(ctx.workspace.clone()).or_default().extend(files);
    }
    let left_notice = (!returned.is_empty()).then(|| {
        tr!("대기 중이던 지시 {}개는 앞 폴더({})의 입력칸에 남겼습니다. 첨부는 앱을 끄기 전에 그 폴더로 돌아가면 함께 돌아옵니다.", "{} queued prompt(s) were left in the input box of the previous folder ({}). Their attachments come back too if you return to it before closing the app.", returned.len(), ctx.workspace)
    });
    if !returned.is_empty() {
        let existing_draft = std::fs::read_to_string(input_draft_path(&ctx.workspace)).unwrap_or_default();
        let combined = if existing_draft.trim().is_empty() {
            returned_text
        } else {
            format!("{existing_draft}\n\n{returned_text}")
        };
        save_input_draft(&ctx.workspace, &combined);
    }
    stop_run_before_leaving(ctx, proxy);
    clear_pending_draft(&ctx.workspace);
    // BUG-002(13차 QA): Rust 상태(`engine_busy = false`, `pending_queue.clear()`)만 비우고
    // WebView2에는 알리지 않으면 작업 폴더 전환 직후에도 빨간 중지 버튼(`#stopButton`)과
    // 이전 `queue: N` 배지가 그대로 남아 새 폴더에서 전송을 막는다.
    let _ = eval_call(
        proxy,
        "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.resetStopDrop",
        &Value::Null,
    );
    let _ = eval_message(proxy, &serde_json::json!({ "type": "streamEnd" }));
    let _ = eval_call(
        proxy,
        "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.removeQueuedBubbles",
        &serde_json::json!({ "promptIds": left_behind }),
    );
    sync_pending_queue_ui(ctx, proxy);
    // 앞 폴더의 파일을 담은 편집기는 닫는다 — 남겨 두면 저장할 수 없다.
    let _ = eval_call(
        proxy,
        "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.closeEditor",
        &Value::Null,
    );
    ctx.unsaved.lock().unwrap_or_else(|e| e.into_inner()).clear();
    *ctx.missing_workspace.lock().unwrap_or_else(|e| e.into_inner()) = None;
    ctx.workspace = new_ws.clone();
    *ctx.workspace_shared.lock().unwrap_or_else(|e| e.into_inner()) = new_ws;
    sync_api_key_secret(&ctx.config_file, &ctx.workspace);
    let _ = proxy.send_event(Cmd::SetTitle(format!("Connect Code — {}", ctx.workspace)));
    spawn_workspace_tree(ctx, proxy);
    // H-2: `send_header` 는 엔진 `models` 를 불러 최대 20초 걸린다 — 직접 부르면 서버가 꺼져 있을 때 이 IPC 워커가
    // 그동안 멈춰 중지 · 승인 · 대화 복원까지 밀렸다. 백그라운드로 돌리고 대화 전환은 바로 끝낸다
    // (헤더 `init` 은 대화를 지우지 않으므로 복원 뒤에 와도 된다).
    spawn_send_header(ctx, proxy);
    let _ = eval_call(
        proxy,
        "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.updateUndoStatus",
        &diff_undo::undo_status_view(&ctx.workspace),
    );
    for msg in run_session(&ctx.engine_bin, &ctx.workspace, "new", "", true) {
        let _ = eval_message(proxy, &msg);
    }
    let _ = eval_message(proxy, &serde_json::json!({ "type": "clearChat" }));
    let held = connect_engine::session::is_held_now(&desktop_session_file(&ctx.workspace));
    let restored = restored_messages(&ctx.workspace);
    let _ = eval_message(proxy, &make_restore_messages(&ctx.workspace, restored));
    // 49차 BUG-082: 대화가 없는 폴더는 목록에 지금 대화가 없어 앞 폴더의 제목이 남았다 — 빈 제목도 보낸다.
    let _ = eval_message(proxy, &session_title_message(&ctx.workspace));
    note_shown(ctx);
    // 복원(`restoreMessages`)은 대화창을 비우고 다시 그린다 — 안내는 그 뒤에 띄워야 남는다.
    maybe_notify_corrupt_session(&ctx.workspace, proxy);
    tell_unread_conversation(ctx, proxy, held);
    maybe_warn_shared_workspace(&ctx.workspace, proxy);
    send_input_draft(&ctx.workspace, proxy);
    return_held_files(ctx, proxy);
    let _ = eval_message(
        proxy,
        &notice(&tr!("작업 폴더를 변경했습니다: {}", "Work folder changed: {}", ctx.workspace), &tr!("작업 폴더", "Work folder"), "info"),
    );
    if let Some(text) = left_notice {
        let _ = eval_message(proxy, &notice(&text, &tr!("작업 폴더", "Work folder"), "info"));
    }
    // M-5: 어느 경로로 폴더를 바꿨든(사이드바 · 설정 저장 · 가져오기) 새 폴더 기준으로 다시 맞춘다.
    resync_local_a2a(ctx);
}

/// 로컬 A2A 서버를 지금의 설정 · 에이전트 설정에 맞춘다 — 폴더 승인 · 모드 · 키가 바뀌면 열거나 닫거나 새 값을 쓴다.
/// 한 번에 하나씩 읽고 맞춘다: 먼저 읽은 옛 설정이 나중에 쓰이지 않는다. 그 사이에 떠난 폴더로는 맞추지 않는다.
fn resync_local_a2a(ctx: &Ctx) {
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    if *ctx.workspace_shared.lock().unwrap_or_else(|e| e.into_inner()) != ctx.workspace {
        return;
    }
    let settings = connect_engine::config::Settings::load(&Some(std::path::PathBuf::from(&ctx.config_file))).ok();
    let agents = connect_engine::agent_manager::load_agents_config(std::path::Path::new(&ctx.workspace), settings.as_ref());
    let agents = approved_a2a_config(agents, &ctx.workspace, &ctx.config_file);
    let status = sync_local_a2a_server(&ctx.local_a2a, &agents, &ctx.workspace);
    tell_a2a_failure(&ctx.local_a2a, &status);
}

/// 로컬 A2A 서버를 열지 못했으면 화면에 알린다 — 켜 두었는데 꺼져 있는 것을 관리 창을 열어야만 알 수 있었다 (plan/49 M-41).
fn tell_a2a_failure(cell: &Arc<Mutex<LocalA2aInner>>, status: &LocalA2aStatus) {
    let text = cell.lock().unwrap_or_else(|e| e.into_inner()).failure_to_tell(status);
    if let Some(text) = text {
        queue_notice(text);
    }
}

fn spawn_a2a_resync(ctx: &Ctx) {
    let ctx = ctx.clone();
    thread::spawn(move || resync_local_a2a(&ctx));
}

#[derive(Debug, Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct LocalA2aStatus {
    running: bool,
    port: u16,
    url: String,
    error: Option<String>,
    /// BUG-112 — 토큰 제한이 켜져 있을 때만 값이 있다. 사용자가 신뢰하는 원격 피어에 복사해 주는 용도.
    token: Option<String>,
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
    /// BUG-112 — 떠 있는 서버를 재시작하지 않고도 `require_token`을 켜고 끌 수 있게 한다.
    live_token: Arc<Mutex<Option<String>>>,
    /// M-3(plan/17): 서버 수락 루프가 아직 도는가 — 예기치 않게 끝나면 거짓이 되어 화면이 "실행 중"을 계속 보이지 않는다.
    alive: Option<Arc<std::sync::atomic::AtomicBool>>,
    /// 화면에 알린 (포트, 사유).
    told_failure: Option<(u16, String)>,
}

impl LocalA2aInner {
    /// 열지 못한 까닭을 알릴 글. 같은 (포트, 사유)는 한 번만 — 설정을 바꿀 때마다 다시 맞추므로 되풀이된다. 열리거나 끄면 잊는다.
    fn failure_to_tell(&mut self, status: &LocalA2aStatus) -> Option<String> {
        let failed = status.error.clone().filter(|_| !status.running).map(|error| (status.port, error));
        if failed == self.told_failure {
            return None;
        }
        self.told_failure = failed;
        let (port, error) = self.told_failure.as_ref()?;
        Some(tr!(
            "로컬 A2A 서버를 시작하지 못했습니다(포트 {port}): {error}",
            "Could not start the local A2A server (port {port}): {error}"
        ))
    }

    fn is_alive(&self) -> bool {
        self.running
            && self
                .alive
                .as_ref()
                .map_or(true, |a| a.load(std::sync::atomic::Ordering::SeqCst))
    }

    fn status(&self) -> LocalA2aStatus {
        let died = self.running && !self.is_alive();
        LocalA2aStatus {
            running: self.is_alive(),
            port: self.port,
            url: self.url.clone(),
            error: if died {
                Some(connect_engine::i18n::tr(
                    "로컬 A2A 서버가 예기치 않게 멈췄습니다. 설정을 다시 저장하면 다시 시작합니다.",
                    "The local A2A server stopped unexpectedly. Save the settings again to restart it.",
                ))
            } else {
                self.error.clone()
            },
            token: self.live_token.lock().ok().and_then(|g| g.clone()),
        }
    }
}

fn current_local_a2a_status(cell: &Arc<Mutex<LocalA2aInner>>) -> LocalA2aStatus {
    cell.lock().map(|g| g.status()).unwrap_or_default()
}

fn sync_engine_ui_language(config_file: &str) {
    // 언어 값만 읽는다 — 설정 전체를 읽으면 그때 나오는 안내가 아직 정하지 않은 언어로 한 번 더 나온다.
    let lang = connect_engine::config::peek_language(&Some(std::path::PathBuf::from(config_file)))
        .unwrap_or(connect_engine::config::Language::Auto);
    connect_engine::i18n::set_ui_language(lang, host_locale());
}

/// 설정 파일의 엔진 설정 — 읽을 수 없으면 기본값.
fn desktop_settings(config_file: &str) -> connect_engine::config::Settings {
    connect_engine::config::Settings::load(&Some(std::path::PathBuf::from(config_file)))
        .unwrap_or_default()
}

/// 로컬 A2A 서버를 열지 않는 경우 — M-11(plan/17): 전역 "A2A 사용" 스위치가 꺼져 있다 · 설정을 읽지 못했거나 적어 둔 모드가
/// 잘못됐다(기본 권한으로 돌면 읽기 전용으로 쓰려던 사람이 모르는 채 남의 요청이 쓰기를 한다).
fn close_a2a_unless_usable(cfg: &mut connect_engine::agent_manager::AgentsConfig, settings: &anyhow::Result<connect_engine::config::Settings>) {
    if !cfg.a2a.enabled || !settings.as_ref().is_ok_and(|s| s.mode_problem().is_none()) {
        cfg.a2a.local_server_enabled = false;
    }
}

/// 작업 폴더의 에이전트 설정을 승인하기 전에는 그 설정으로 서버를 열지 않는다.
fn approved_a2a_config(
    mut cfg: connect_engine::agent_manager::AgentsConfig,
    workspace: &str,
    config_file: &str,
) -> connect_engine::agent_manager::AgentsConfig {
    let ws = std::path::Path::new(workspace);
    let loaded = connect_engine::config::Settings::load(&Some(std::path::PathBuf::from(config_file)));
    close_a2a_unless_usable(&mut cfg, &loaded);
    let settings = loaded.unwrap_or_default();
    let item = connect_engine::workspace_exec::agents_item(ws, &cfg, &settings);
    if item.is_some_and(|item| !connect_engine::exec_gate::is_approved(ws, &item)) {
        cfg.a2a.local_server_enabled = false;
    }
    // REL-H06: 데스크톱 로컬 A2A 서버에도 메인 설정(공유 API 키·기본 모델 등)을 반영한다.
    cfg.apply_runtime_settings(&settings, ws);
    cfg
}

/// 저장 응답에 싣는 설정 — 불러올 때처럼 앱 설정을 따르는 칸에는 실행에 쓰이는 값을 보인다 (plan/49 M-13).
/// 파일에 적은 값과 `savedRevision` 은 그대로다.
fn saved_agents_view(
    cfg: &connect_engine::agent_manager::AgentsConfig,
    settings: Option<&connect_engine::config::Settings>,
    path: &std::path::Path,
) -> Value {
    let mut shown = cfg.clone();
    show_app_generation_values(&mut shown, settings, true);
    with_saved_revision(&shown, path)
}

fn ensure_a2a_local_token(cfg: &connect_engine::agent_manager::AgentsConfig, workspace: &str) -> Option<String> {
    connect_engine::agent::local_a2a_token(cfg, std::path::Path::new(workspace))
}

fn sync_local_a2a_server(
    cell: &Arc<Mutex<LocalA2aInner>>,
    cfg: &connect_engine::agent_manager::AgentsConfig,
    workspace: &str,
) -> LocalA2aStatus {
    // REL-M02: 동시 `sync_local_a2a_server` 호출(초기화·저장·워크스페이스 전환)이
    // 락을 풀고 스레드를 띄우는 사이에 경합해 포트 충돌/고아 서버가 생기지 않도록 직렬화한다.
    static SYNC_SERIAL: std::sync::OnceLock<Mutex<()>> = std::sync::OnceLock::new();
    let _serial_guard = SYNC_SERIAL
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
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
    let (cards_map, main_card) = connect_engine::agent_manager::build_served_agent_cards(cfg);
    {
        let mut inner = cell.lock().unwrap_or_else(|e| e.into_inner());
        if inner.is_alive() && inner.port == desired_port {
            if let Ok(mut c) = inner.cards.lock() {
                *c = cards_map;
            }
            if let Ok(mut d) = inner.default_card.lock() {
                *d = main_card;
            }
            if let Ok(mut lc) = inner.live_cfg.lock() {
                *lc = (cfg.clone(), workspace.to_string());
            }
            if let Ok(mut t) = inner.live_token.lock() {
                *t = ensure_a2a_local_token(cfg, workspace);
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
    let live_token_arc = Arc::new(Mutex::new(ensure_a2a_local_token(cfg, workspace)));
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let (ready_tx, ready_rx) = mpsc::channel::<Result<u16, String>>();
    let alive_flag = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let alive_t = alive_flag.clone();

    let cards_t = cards_arc.clone();
    let def_t = def_card_arc.clone();
    let live_t = live_cfg_arc.clone();
    let token_t = live_token_arc.clone();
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
                    let (cfg_now, ws_now) = lc.lock().map(|g| g.clone()).unwrap_or_default();
                    connect_engine::agent_manager::handle_local_a2a_message(
                        st,
                        cfg_now,
                        std::path::PathBuf::from(ws_now),
                        agent_id,
                        req,
                    )
                    .await
                })
            });

            match connect_engine::a2a::A2aHttpServer::bind(
                &format!("127.0.0.1:{desired_port}"),
                cards_t,
                def_t,
                store,
                handler,
                token_t,
            )
            .await
            {
                Ok((addr, mut srv_handle)) => {
                    let _ = ready_tx.send(Ok(addr.port()));
                    tokio::select! {
                        _ = shutdown_rx => srv_handle.abort(),
                        // 수락 루프가 스스로 끝난 경우 — 상태가 "실행 중"으로 남지 않게 표시한다.
                        _ = &mut srv_handle => alive_t.store(false, std::sync::atomic::Ordering::SeqCst),
                    }
                }
                Err(e) => {
                    let _ = ready_tx.send(Err(e.to_string()));
                }
            }
        });
        // REL-M02: 진행 중인 핸들러가 있더라도 런타임 스레드가 영원히 묶이지 않도록 제한 시간 내 종료한다.
        rt.shutdown_timeout(Duration::from_secs(2));
    });

    // M-17(plan/17): 시작을 기다리는 동안(최대 3초) 상태 잠금을 쥐지 않는다 — 다른 쪽의 상태 조회가 막히지 않게 한다.
    let started = ready_rx.recv_timeout(Duration::from_secs(3));
    let mut inner = cell.lock().unwrap_or_else(|e| e.into_inner());
    match started {
        Ok(Ok(bound_port)) => {
            inner.running = true;
            inner.port = bound_port;
            inner.url = format!("http://127.0.0.1:{bound_port}");
            inner.error = None;
            inner.shutdown_tx = Some(shutdown_tx);
            inner.cards = cards_arc;
            inner.default_card = def_card_arc;
            inner.live_cfg = live_cfg_arc;
            inner.live_token = live_token_arc;
            inner.alive = Some(alive_flag);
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

/// Y-06: Windows 는 최소화한 창을 화면 밖 (-32000, -32000) 부근으로 옮긴다 — 이 좌표를 저장하면 다음 실행 때 창이 화면 밖에 열린다.
fn is_minimized_sentinel(x: i32, y: i32) -> bool {
    x <= -30_000 || y <= -30_000
}

/// Y-06: 저장된 창 위치(논리 좌표)가 지금 연결된 모니터 안인가. `monitors` 는 모니터마다 논리 좌표 `(x, y, 너비, 높이)`.
/// 모니터 목록을 얻지 못하면(빈 목록) 막지 않는다. 제목 막대를 잡을 수 있도록 왼쪽 위 모서리만 본다(약간의 여유 포함).
fn position_on_a_monitor(x: i32, y: i32, monitors: &[(f64, f64, f64, f64)]) -> bool {
    if monitors.is_empty() {
        return true;
    }
    let (x, y) = (f64::from(x), f64::from(y));
    monitors
        .iter()
        .any(|(mx, my, mw, mh)| x >= mx - 50.0 && x < mx + mw && y >= my - 50.0 && y < my + mh)
}

/// Y-07: 화면이 초안과 함께 적어 보낸 작업 폴더가 호스트의 현재 폴더와 다르면 폴더를 옮기기 전의 낡은 초안이다 — 버린다.
/// (적어 보내지 않았으면 호스트의 현재 폴더 것으로 본다.)
fn draft_belongs_to_workspace(claimed: Option<&str>, current: &str) -> bool {
    claimed.filter(|c| !c.is_empty()).map_or(true, |c| c == current)
}

fn shutdown_on_exit_fast(
    size_on_loop: &Arc<Mutex<(u32, u32)>>,
    position_on_loop: &Arc<Mutex<Option<(i32, i32)>>>,
    cfg_on_exit: &str,
    ws_on_exit: &Arc<Mutex<String>>,
    engine_on_exit: &EngineCell,
    busy_on_exit: &Arc<AtomicBool>,
    local_a2a_on_exit: &Arc<Mutex<LocalA2aInner>>,
) {
    // 이 프로세스의 로컬 A2A 서버가 켠 모델 서버(엔진이 켠 것은 엔진이 끈다).
    connect_engine::model_server::shutdown_all();
    if let Ok(g) = size_on_loop.try_lock() {
        let (w, h) = *g;
        // 전체점검 QA item11: 크기와 같은 저장 호출에 위치(windowX/windowY)도 함께 싣는다 —
        // 전엔 이 자리가 크기만 알아 위치는 저장도 복원도 되지 않았다.
        let mut state = serde_json::json!({ "windowWidth": w, "windowHeight": h });
        if let Ok(pg) = position_on_loop.try_lock() {
            if let Some((x, y)) = *pg {
                state["windowX"] = serde_json::json!(x);
                state["windowY"] = serde_json::json!(y);
            }
        }
        let _ = diff_undo::save_ui_state(cfg_on_exit, &state);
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
            let pid = child.id();
            connect_engine::tools::kill_process_tree(pid);
            let _ = child.kill();
            // 실행 중에 죽인 엔진은 끝을 적지 못한다 — 이력에 "중지" 로 남긴다(BUG-057).
            if was_busy {
                let _ = child.wait();
                if let Ok(ws_cur) = ws_on_exit.try_lock() {
                    close_killed_run(&ws_cur, pid);
                }
            }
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
///
/// 49차 BUG-001: **화면(WebView2)을 만든 뒤에** 부른다. 작업에 들어간 뒤 띄운 프로세스만 함께 끝나는데, WebView2 의
/// 브라우저 프로세스는 같은 데이터 폴더를 쓰는 모든 창이 나눠 쓴다 — 먼저 연 창의 작업에 들어가면 그 창을 닫을 때
/// 함께 죽어 나머지 창이 모두 비었다. 엔진 · 셸 · MCP · git 은 이 뒤에 띄우므로 자식의 자식까지 틈 없이 들어온다.
/// 창보다 오래 살아야 하는 것(브라우저로 연 링크)은 `CREATE_BREAKAWAY_FROM_JOB` 으로 빠져나간다.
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
        const JOB_OBJECT_LIMIT_BREAKAWAY_OK: u32 = 0x800;
        unsafe {
            let job = CreateJobObjectW(core::ptr::null(), core::ptr::null());
            if job == 0 {
                return None;
            }
            let mut info: ExtendedLimitInfo = core::mem::zeroed();
            info.basic.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_BREAKAWAY_OK;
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

const USAGE: &str = "Connect Code Desktop

Usage:
  connect-desktop [<folder>]
  connect-desktop --workspace <folder>        (or --cwd <folder>)
  connect-desktop --bridge <vscode|vs2022> [--workspace <folder>]
  connect-desktop --version | --help
";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DesktopCliImmediate {
    Help,
    Version,
}

fn validate_desktop_cli_args(args: &[String]) -> Result<Option<DesktopCliImmediate>, String> {
    if args.iter().skip(1).any(|a| matches!(a.as_str(), "--help" | "-h" | "/?")) {
        return Ok(Some(DesktopCliImmediate::Help));
    }
    if args.iter().skip(1).any(|a| matches!(a.as_str(), "--version" | "-V")) {
        return Ok(Some(DesktopCliImmediate::Version));
    }
    let mut rest = args.iter().skip(1);
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--workspace" | "--cwd" => {
                let Some(val) = rest.next().filter(|v| !v.trim().is_empty()) else {
                    return Err(format!("{arg} requires a folder path"));
                };
                let _ = val;
            }
            "--bridge" => {
                let Some(host) = rest.next() else {
                    return Err("--bridge requires <vscode|vs2022>".to_string());
                };
                if bridge::IdeHost::parse(host).is_none() {
                    return Err(format!("invalid --bridge host: {host} (expected vscode or vs2022)"));
                }
            }
            other if other.starts_with("--workspace=") || other.starts_with("--cwd=") => {
                let val = other.split_once('=').map(|(_, v)| v).unwrap_or("");
                if val.trim().is_empty() {
                    return Err(format!("{} requires a folder path", other.split('=').next().unwrap_or(other)));
                }
            }
            other if other.starts_with("--bridge=") => {
                let host = other.split_once('=').map(|(_, v)| v).unwrap_or("");
                if bridge::IdeHost::parse(host).is_none() {
                    return Err(format!("invalid --bridge host: {host} (expected vscode or vs2022)"));
                }
            }
            other if other.starts_with('-') => {
                return Err(format!("unknown argument: {other}"));
            }
            _ => {}
        }
    }
    Ok(None)
}

/// 터미널 · 바로 가기에서 연 폴더: `--workspace` · `--cwd` 의 값, 없으면 폴더인 첫 인자.
/// 옵션으로 준 없는 폴더도 돌려준다 — 열지 못했다고 화면이 알리게.
fn workspace_from_args(args: &[String], base: &std::path::Path) -> Option<String> {
    let absolute = |raw: &str| {
        let joined = base.join(raw);
        std::path::absolute(&joined).unwrap_or(joined).to_string_lossy().into_owned()
    };
    let mut positional = None;
    let mut rest = args.iter().skip(1);
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--workspace" | "--cwd" => return rest.next().filter(|v| !v.trim().is_empty()).map(|v| absolute(v)),
            "--bridge" => {
                rest.next();
            }
            other if other.starts_with("--workspace=") || other.starts_with("--cwd=") => {
                return other
                    .split_once('=')
                    .map(|(_, v)| v)
                    .filter(|v| !v.trim().is_empty())
                    .map(absolute);
            }
            other if !other.starts_with('-') && positional.is_none() && base.join(other).is_dir() => {
                positional = Some(absolute(other));
            }
            _ => {}
        }
    }
    positional
}

fn attach_parent_console() {
    #[cfg(windows)]
    {
        const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
        const STD_ERROR_HANDLE: u32 = -12i32 as u32;
        const INVALID_HANDLE_VALUE: isize = -1;
        extern "system" {
            fn AttachConsole(process_id: u32) -> i32;
            fn GetStdHandle(n_std_handle: u32) -> isize;
        }
        // SAFETY: 이미 파이프·파일로 리다이렉트된 표준 핸들이 있으면 덮어쓰지 않고 유지하며,
        // 핸들이 비어 있을 때만 부모 콘솔에 연결한다.
        unsafe {
            let out = GetStdHandle(STD_OUTPUT_HANDLE);
            let err = GetStdHandle(STD_ERROR_HANDLE);
            let has_out = out != 0 && out != INVALID_HANDLE_VALUE;
            let has_err = err != 0 && err != INVALID_HANDLE_VALUE;
            if !has_out && !has_err {
                let _ = AttachConsole(0xFFFF_FFFF);
            }
        }
    }
}

fn main() {
    let raw_args: Vec<String> = std::env::args().collect();
    if raw_args.get(1).is_some_and(|a| a == OPEN_URL_ARG) {
        std::process::exit(open_url_helper(raw_args.get(2).map(String::as_str), shell_open));
    }
    match validate_desktop_cli_args(&raw_args) {
        Ok(Some(DesktopCliImmediate::Help)) => {
            attach_parent_console();
            use std::io::Write;
            let _ = writeln!(std::io::stdout(), "{USAGE}");
            return;
        }
        Ok(Some(DesktopCliImmediate::Version)) => {
            attach_parent_console();
            use std::io::Write;
            let _ = writeln!(std::io::stdout(), "Connect Code Desktop {}", env!("CARGO_PKG_VERSION"));
            return;
        }
        Ok(None) => {}
        Err(err) => {
            attach_parent_console();
            use std::io::Write;
            let _ = writeln!(std::io::stderr(), "connect-desktop error: {err}\n\n{USAGE}");
            std::process::exit(2);
        }
    }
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
        // IDE 브리지: IDE 가 연 폴더가 작업 폴더다 (저장된 데스크톱 폴더보다 우선).
    let args: Vec<String> = std::env::args().collect();
    let arg_after = |flag: &str| {
        let eq_prefix = format!("{flag}=");
        if let Some(found) = args.iter().find_map(|a| a.strip_prefix(&eq_prefix)) {
            return Some(found.to_string());
        }
        args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1)).cloned()
    };
    let ide_host = args
        .iter()
        .any(|a| a == "--bridge" || a.starts_with("--bridge="))
        .then(|| {
            arg_after("--bridge").as_deref().and_then(bridge::IdeHost::parse).unwrap_or_else(|| {
                eprintln!("usage: connect-desktop --bridge <vscode|vs2022> [--workspace <path>]");
                std::process::exit(2);
            })
        });
    // IDE 브리지에서는 엔진이 입력 도구(`desktop_act`)를 숨긴다 (D-6).
    if let Some(raw) = ide_host.and(arg_after("--bridge")) {
        std::env::set_var(connect_engine::desktop::BRIDGE_ENV, raw);
    }
    let ide_workspace = ide_host.and(arg_after("--workspace")).filter(|w| std::path::Path::new(w).is_dir());
    let given_workspace = match ide_host {
        Some(_) => ide_workspace,
        None => std::env::current_dir().ok().and_then(|base| workspace_from_args(&args, &base)),
    };
    let configured = given_workspace.or(saved_workspace).or_else(|| {
        std::env::var("CONNECT_WORKSPACE")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    });
    let default_workspace = connect_engine::session::ensure_shared_home_layout()
        .join("workspace")
        .to_string_lossy()
        .to_string();
    let (workspace, missing_workspace) = choose_workspace(configured, &default_workspace);
    if workspace == default_workspace {
        let _ = std::fs::create_dir_all(&workspace);
    }

    let ui_init = diff_undo::read_ui_state(&config_file);
    let init_w = ui_init["windowWidth"].as_u64().unwrap_or(1200).clamp(720, 2560) as f64;
    let init_h = ui_init["windowHeight"].as_u64().unwrap_or(760).clamp(520, 1600) as f64;
    // 전체점검 QA item11: 저장된 위치가 있으면 그 자리에, 없으면 OS 기본 배치(= None, 생성 때
    // `.with_position`을 안 부른다)로 연다.
    let init_pos = match (ui_init["windowX"].as_i64(), ui_init["windowY"].as_i64()) {
        (Some(x), Some(y)) => Some((x as i32, y as i32)),
        _ => None,
    };

    let (ipc, ipc_inbox) = ipc_channel();
    let ctx = Ctx {
        ipc,
        engine_bin,
        workspace_shared: Arc::new(Mutex::new(workspace.clone())),
        workspace,
        config_file,
        engine: Arc::new(Mutex::new(None)),
        engine_busy: Arc::new(AtomicBool::new(false)),
        engine_crash_recovering: Arc::new(AtomicBool::new(false)),
        pending_queue: Arc::new(Mutex::new(Vec::new())),
        window_hwnd: Arc::new(Mutex::new(0)),
        window_size: Arc::new(Mutex::new((init_w as u32, init_h as u32))),
        window_position: Arc::new(Mutex::new(init_pos)),
        regen_prompts: Arc::new(Mutex::new(HashMap::new())),
        latest_prompt: Arc::new(Mutex::new(String::new())),
        turn_start: Arc::default(),
        current_prompt_id: Arc::new(Mutex::new(String::new())),
        live_turn: Arc::new(Mutex::new(live_turn::LiveTurn::default())),
        shown: Arc::default(),
        held_files: Arc::default(),
        stop_epoch: Arc::new(AtomicU64::new(0)),
        last_models_fetch_at: Arc::new(Mutex::new(None)),
        ipc_wake: Arc::new((Mutex::new(false), std::sync::Condvar::new())),
        local_a2a: Arc::new(Mutex::new(LocalA2aInner::default())),
        unsaved: Arc::new(Mutex::new(Vec::new())),
        unsaved_windows: Arc::new(Mutex::new(Vec::new())),
        mcp_host: Arc::default(),
        missing_workspace: Arc::new(Mutex::new(missing_workspace)),
        terminal: Arc::new(Mutex::new(TerminalState::default())),
        desktop_ctl: desktop_control::DesktopControl::new(),
    };

    match ide_host {
        Some(host) => bridge::run_bridge(&ctx, ipc_inbox, host),
        None => run_desktop(&ctx, ipc_inbox),
    }
}

/// 화면을 그래픽 카드로 그리는가. 기본은 꺼짐 — 메모리를 크게 줄이고, 이 화면에서는 속도 차이가 없다.
fn gpu_acceleration(config_file: &str) -> bool {
    connect_engine::config::Settings::load(&Some(config_file.into())).is_ok_and(|s| s.raw_bool("ui.gpuAcceleration", false))
}

/// WebView 만들기를 다시 시도하는 횟수 (0.3초 간격 · 약 12초).
const WEBVIEW_ATTEMPTS: u32 = 40;

/// 설정 · 작업 폴더 정의 · 실행 승인 중 하나라도 바뀌면 달라지는 값.
#[derive(Default)]
struct WatchPaths {
    stamp: String,
    at: Option<std::time::Instant>,
    paths: Vec<std::path::PathBuf>,
}

fn mcp_watch_key(config_file: &str, workspace: &str, extra: &mut WatchPaths) -> String {
    let ws = std::path::Path::new(workspace);
    // plan/16 SM-11: 등록한 애드온·플러그인의 `.mcp.json`, `~/.claude.json` 등도 본다.
    // 목록을 만들려면 설정 파일들을 파싱해야 한다 — 매 회차가 아니라 설정이 바뀌었거나 3초가 지났을 때만 다시 만든다.
    let config_stamp = format!("{workspace}|{:?}", std::fs::metadata(config_file).ok().and_then(|m| m.modified().ok()));
    if extra.stamp != config_stamp || extra.at.map_or(true, |at| at.elapsed() >= Duration::from_secs(3)) {
        let include_global = connect_engine::claude_compat::auto_load_global_claude_plugins(&read_config_json(config_file));
        extra.paths = connect_engine::claude_compat::mcp_extra_watch_paths(ws, include_global);
        extra.stamp = config_stamp;
        extra.at = Some(std::time::Instant::now());
    }
    let mut watched = vec![
        std::path::PathBuf::from(config_file),
        ws.join(".mcp.json"),
        ws.join(".claude").join("settings.json"),
        ws.join(".claude").join("settings.local.json"),
        connect_engine::session::data_root().join("exec-trust.json"),
    ];
    watched.extend(extra.paths.iter().cloned());
    let stamps: Vec<String> = watched
        .iter()
        .map(|path| std::fs::metadata(path).ok().map_or_else(String::new, |m| format!("{:?}/{}", m.modified().ok(), m.len())))
        .collect();
    format!("{workspace}|{}", stamps.join("|"))
}

/// 화면의 MCP 상태(창 · 🔗 버튼)를 갱신한다.
fn send_mcp_status(host: &McpHost, proxy: &tao::event_loop::EventLoopProxy<Cmd>) {
    let _ = eval_call(
        proxy,
        "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.onMcpStatus",
        &serde_json::json!({ "servers": host.snapshot() }),
    );
}

/// 강제 종료된 앱이 남긴 MCP 통로 폴더(도구 인자가 남을 수 있다)를 지운다.
fn remove_dead_mcp_dirs(runtime: &std::path::Path) {
    let Ok(entries) = std::fs::read_dir(runtime) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let pid = name.strip_prefix("mcp-host-").and_then(|pid| pid.parse::<u32>().ok());
        if pid.is_some_and(|pid| pid != std::process::id() && !connect_engine::p18_compact::is_os_pid_alive(pid)) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// 앱 실행과 함께 MCP 서버를 준비하고(도구 목록을 아는 서버는 부를 때 켠다), 설정이나 작업 폴더가 바뀔 때만 다시 맞춘다.
fn start_mcp_host(ctx: &Ctx, proxy: &tao::event_loop::EventLoopProxy<Cmd>) {
    // 시험 실행은 서버를 띄우지 않는다.
    if cfg!(test) {
        return;
    }
    let data = connect_engine::session::ensure_shared_home_layout();
    let runtime = data.join("runtime");
    remove_dead_mcp_dirs(&runtime);
    let options = HostOptions { tool_cache: Some(data.join("mcp-tools")), busy: ctx.engine_busy.clone(), ..Default::default() };
    let dir = runtime.join(format!("mcp-host-{}", std::process::id()));
    let cell = ctx.mcp_host.clone();
    let on_change = {
        let cell = cell.clone();
        let proxy = proxy.clone();
        let told = Mutex::new(std::collections::HashSet::<String>::new());
        move || {
            let Some(host) = cell.get() else { return };
            send_mcp_status(host, &proxy);
            // 승인을 기다리는 서버는 대화에서도 한 번 알린다.
            for server in host.snapshot().iter().filter(|s| s["state"] == "approval") {
                let name = server["name"].as_str().unwrap_or("");
                if told.lock().unwrap_or_else(|e| e.into_inner()).insert(name.to_string()) {
                    let text = tr!("작업 폴더가 정의한 MCP 서버 '{name}' 는 승인해야 연결합니다. 🔗 MCP 창에서 확인하세요.", "The MCP server '{name}' defined by this folder connects only after approval. See the 🔗 MCP window.");
                    let _ = eval_message(&proxy, &notice(&text, "MCP", "warning"));
                }
            }
        }
    };
    let host = match McpHost::start_with(dir, options, on_change) {
        Ok(host) => host,
        Err(e) => {
            eprintln!("[mcp] 호스트를 시작하지 못했습니다: {e}");
            return;
        }
    };
    let _ = cell.set(host.clone());
    let config_file = ctx.config_file.clone();
    let workspace = ctx.workspace_shared.clone();
    thread::spawn(move || {
        let mut seen = String::new();
        let mut extra = WatchPaths::default();
        loop {
            let ws = workspace.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let key = mcp_watch_key(&config_file, &ws, &mut extra);
            if key != seen {
                // 쓰는 중이라 읽지 못하면 다음 번에 다시 본다.
                if let Ok(settings) = connect_engine::config::Settings::load(&Some(std::path::PathBuf::from(&config_file))) {
                    seen = key;
                    host.sync(&settings.raw, std::path::Path::new(&ws));
                }
            }
            thread::sleep(Duration::from_millis(400));
        }
    });
}

/// 승인할 실행 내용을 보이고, 동의하면 연결한다.
///
/// plan/11 R-1: 확인 창은 별도 스레드에서 띄운다 — IPC 워커가 창 안에서 멈추지 않게.
fn approve_mcp_server(ctx: &Ctx, name: &str) {
    let Some(host) = ctx.mcp_host.get() else { return };
    let Some(item) = host.approval_item(name) else { return };
    let owner = *ctx.window_hwnd.lock().unwrap_or_else(|e| e.into_inner());
    let detail: String = item.detail.chars().take(600).collect();
    let source = &item.source;
    let text = tr!("작업 폴더의 MCP 서버 '{name}' 를 이 PC 에서 실행하도록 승인할까요?\n\n{detail}\n\n정의한 파일: {source}\n\n믿을 수 있는 프로젝트일 때만 승인하세요.", "Approve running the MCP server '{name}' from this folder on this computer?\n\n{detail}\n\nDefined in: {source}\n\nApprove only for a project you trust.");
    let host_cell = ctx.mcp_host.clone();
    thread::spawn(move || {
        if confirm_dialog(owner, &text) {
            if let Some(host) = host_cell.get() {
                if let Err(e) = host.approve(&item) {
                    eprintln!("[mcp] 승인을 저장하지 못했습니다: {e}");
                }
            }
        }
    });
}

/// 한 번의 워커 처리에서 메시지 사이에 이어지는 상태.
#[derive(Default)]
struct IpcBatch {
    /// 이번 처리에서 `ready` 를 이미 처리했다 — 바로 뒤따른 `getModels` 는 모델을 다시 묻지 않는다 (P3-3).
    ready: bool,
}

/// plan/11 N-8: 화면(JS)이 보내지 않는데 핸들러만 남아 있는 IPC 메시지 — **사유와 함께 등재**한다. 사유가 참이 아니게 되면
/// (화면이 보내기 시작하면) 시험 `every_ipc_handler_is_called_by_the_renderer_or_listed_with_a_reason` 이 이 항목을 지우라고 알린다.
/// 등재 없이 호출처 없는 핸들러가 생기면 같은 시험이 실패한다 — "동작하는 기능" 으로 오인되지 않게 한다.
#[cfg(test)]
const NOT_CALLED_BY_RENDERER: &[(&str, &str)] = &[
    (
        "desktop:getUndoStatus",
        "되돌리기 상태는 시작 때와 되돌리기·다시 실행·실행 종료 뒤에 `updateUndoStatus` 로 밀어 넣는다 — 화면이 따로 묻지 않는다",
    ),
];

/// 우선 통로 메시지 — 중지와 승인 · 질문 응답. 일반 메시지보다 먼저, 일반 메시지 하나를
/// 처리할 때마다 다시 확인한다 (plan/07 §3.2-1). 같은 처리 안의 중지는 한 번만 실행한다.
fn handle_priority_ipc(ctx: &Ctx, proxy: &tao::event_loop::EventLoopProxy<Cmd>, messages: Vec<Value>) {
    if messages.is_empty() {
        return;
    }
    // stopGeneration — 반드시 새 prompt 처리보다 먼저 실행한다(BUG-003: 중지 직후 들어온 새 명령이
    // 기존 대기열로 들어가 입력칸으로 회수되는 레이스 방지).
    if messages.iter().any(|m| m["type"] == "stopGeneration") {
        stop_current_and_return_queue(ctx, proxy);
    }
    // D-01: 승인 · 질문 응답 → 조종 파일 (원본 `permissionDecision` · `userQuestionDecision`).
    for r in messages.iter().filter(|m| m["type"] != "stopGeneration") {
        let control = desktop_control_file(&ctx.workspace);
        // D-6(QA 3차): 화면은 카드를 이미 닫았다 — 쓰기 실패를 버리면 엔진은 응답 대기 시간
        // (기본 5분)이 끝날 때까지 아무 안내 없이 기다린다.
        // plan_skydive: 허용이면 대상 창을 앞으로 되돌린 뒤 응답을 쓴다 — 엔진이 입력 전에 같은 화면을 다시 확인한다.
        ctx.desktop_ctl.before_reply(r);
        if let Err(e) = dispatch_reply(&control, r) {
            let _ = eval_message(proxy, &reply_failure_notice(&e.to_string()));
        }
    }
}

/// 일반 통로 메시지 하나를 처리한다 — `type` 으로 한 번 나눈다 (plan/07 §3.2-1).
/// 예전에는 워커가 한 바퀴마다 종류별로 `take_messages` 를 78번 불러 큐 전체를 잠그고 훑었다.
fn handle_normal_ipc(
    ctx_w: &mut Ctx,
    proxy_w: &tao::event_loop::EventLoopProxy<Cmd>,
    m: Value,
    batch: &mut IpcBatch,
) {
    let msg_type = m["type"].as_str().unwrap_or("").to_string();
    // F-2: 나중에 연 창은 작업 폴더를 바꾸는 요청을 받지 않는다 (대화는 `dispatch_prompt_now` 가 막는다).
    if matches!(
        msg_type.as_str(),
        "desktop:saveFile"
            | "desktop:createFile"
            | "desktop:createDir"
            | "desktop:renameEntry"
            | "desktop:deleteEntry"
            | "desktop:runUndo"
            | "desktop:runRedo"
            | "desktop:runTerminalCmd"
            | "renameSession"
            | "loadSession"
            | "desktop:deleteSession"
            | "desktop:togglePinSession"
            | "newChat"
    ) && workspace_blocked(&ctx_w.workspace)
    {
        workspace_blocked_notice(proxy_w);
        // UI-02: 거절도 답이다 — 답이 없으면 화면이 "저장 중" · "실행 중" · 눌린 단추로 영원히 남는다.
        match blocked_reply(&m) {
            Some((Some(function), payload)) => {
                let _ = eval_call(proxy_w, function, &payload);
            }
            Some((None, message)) => {
                let _ = eval_message(proxy_w, &message);
            }
            None => {}
        }
        return;
    }
    match msg_type.as_str() {
        // 파일 목록은 로컬 작업이다 — 모델·세션 조회 뒤에 줄 세우지 않는다 (BUG-004 · BUG-010).
        "desktop:getWorkspaceTree" => {
            spawn_workspace_tree(&ctx_w, &proxy_w);
        }
        "desktop:listDir" => {
            let rel = m["path"].as_str().unwrap_or("").to_string();
            let workspace = ctx_w.workspace.clone();
            let proxy = proxy_w.clone();
            thread::spawn(move || {
                let view = workspace_dir_view(&workspace, &rel);
                let _ = eval_call(&proxy, "window.__connectDesktop && window.__connectDesktop.updateDir", &view);
            });
        }
        "prompt" => {
            let p = m;
            let text = p["value"].as_str().unwrap_or("").to_string();
            let prompt_id = p["promptId"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from);
            let mode = connect_engine::control::normalize_prompt_mode(p["mode"].as_str().unwrap_or("queue"));
            if !text.trim().is_empty() {
                if engine_is_generating(&ctx_w) {
                    enqueue_or_steer_running(&ctx_w, &proxy_w, &text, &text, Vec::new(), mode, prompt_id);
                } else {
                    dispatch_prompt_now(&ctx_w, &proxy_w, &text, prompt_id.as_deref(), "queue");
                    sync_pending_queue_ui(&ctx_w, &proxy_w);
                }
            }
        }
        // 대기 중인 명령어 취소 (`desktop:cancelQueuedPrompt`).
        "desktop:cancelQueuedPrompt" => {
            let cancel_all = m["all"].as_bool().unwrap_or(false);
            let target_id = m["promptId"].as_str().unwrap_or("").trim().to_string();
            let restore = m["restoreToInput"].as_bool().unwrap_or(false);
            let removed = remove_pending_items(&ctx_w.pending_queue, if cancel_all { None } else { Some(target_id.as_str()) });
            if !removed.is_empty() {
                let (text, removed_ids, files) = returned_prompts(&removed);
                let restore_text = restore.then_some(text);
                let _ = eval_call(
                    &proxy_w,
                    "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.removeQueuedBubbles",
                    &serde_json::json!({
                        "promptIds": removed_ids,
                        "restoreText": restore_text,
                    }),
                );
                if restore && !files.is_empty() {
                    let _ = eval_message(&proxy_w, &serde_json::json!({ "type": "focusInput", "restoreFiles": files }));
                }
                sync_pending_queue_ui(&ctx_w, &proxy_w);
            }
        }
        // 대기 중인 명령어 즉시 실행 (`desktop:runQueuedNow`) — 현재 작업을 중단하고 선택한 대기 명령을 바로 실행한다.
        "desktop:runQueuedNow" => {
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
        // D-05: 웹뷰 ready → 로컬 UI 상태/탐색기/모드를 즉시 반영하고 네트워크 조회는 백그라운드로 실행한다.
        "ready" => {
            batch.ready = true;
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
            send_i18n(&ctx_w.config_file, &proxy_w);
            // 즉시 modeState & profile 을 설정 파일에서 읽어 초기 EDIT→AUTO 플리커를 방지한다.
            let init_mode = configured_mode(&ctx_w.config_file);
            let init_prof = active_profile_object(&ctx_w.config_file);
            *SHOWN_PROFILE.lock().unwrap_or_else(|e| e.into_inner()) = init_prof["name"].as_str().unwrap_or("").to_string();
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
                        &tr!("기본 작업 폴더를 사용 중입니다. 상단 설정 또는 파일 탐색기에서 프로젝트 폴더를 선택하면 해당 프로젝트 컨텍스트로 동작합니다.", "You are using the default work folder. Choose a project folder in Settings or the file explorer to work in that project."),
                        &tr!("작업 폴더 선택 안내", "Choose a work folder"),
                        "info",
                    ),
                );
            }
            let missing = ctx_w.missing_workspace.lock().unwrap_or_else(|e| e.into_inner()).clone();
            if let Some(missing) = missing {
                let _ = eval_message(
                    &proxy_w,
                    &notice(
                        &tr!("설정된 작업 폴더를 찾을 수 없습니다: {missing}\n기본 폴더({})를 열었습니다. 파일 탐색기의 '폴더 지정'으로 프로젝트 폴더를 다시 선택하세요. 설정은 바꾸지 않았습니다.", "The configured work folder was not found: {missing}\nThe default folder ({}) is open. Choose your project folder again with 'Select Folder'. The setting was not changed.", ctx_w.workspace),
                        &tr!("작업 폴더를 찾을 수 없음", "Work folder not found"),
                        "warning",
                    ),
                );
            }
            send_input_draft(&ctx_w.workspace, &proxy_w);
            return_held_files(ctx_w, &proxy_w);
            if let Some(host) = ctx_w.mcp_host.get() {
                send_mcp_status(host, &proxy_w);
            }
            let resting = !engine_is_generating(&ctx_w);
            let held = resting && connect_engine::session::is_held_now(&desktop_session_file(&ctx_w.workspace));
            if !resting {
                // BUG-606: 실행 중에 화면을 새로 열었다 — 진행 중인 차례를 그대로 다시 그린다.
                // 중단된 실행이 아니므로 흔적 복구와 입력 복원은 하지 않는다.
                replay_live_turn(&ctx_w, &proxy_w);
            } else {
                // 39차 QA BUG-007: 실행 중 앱이 강제로 끝나 답 없이 남은 차례를 `[중단됨]` 답으로 닫는다 —
                // 다시 열면 마지막 지시만 남아 무슨 일이 있었는지 알 수 없었고, 다음 요청이 `user,user` 가 됐다.
                // 이 창의 엔진이 쉬고 있고(위 분기) 이 창이 작업 폴더를 잡았을 때만 — 다른 창이 실행 중일 수 있다.
                let sf = desktop_session_file(&ctx_w.workspace);
                connect_engine::session::recover_interrupted_turns(&sf);
                if claim_workspace_lock(&sf) {
                    connect_engine::session::close_unfinished_turn(&sf);
                }
                // 지난 대화를 다시 그린다 (원본 `restoreMessages`).
                let restored = restored_messages(&ctx_w.workspace);
                if !restored.is_empty() {
                    let _ = eval_message(
                        &proxy_w,
                        &make_restore_messages(&ctx_w.workspace, restored),
                    );
                }
                note_shown(ctx_w);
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
                            "notice": tr!("이전 실행이 응답 완료 전에 중단되어 미완료 입력을 입력창에 복원했습니다.", "The last run stopped before the reply finished, so the unsent input was restored.")
                        }),
                    );
                }
            }
            // 지난 대화를 다시 그린 뒤에 띄운다 — 복원(`restoreMessages`)이 대화창을 비우고 다시 그려서,
            // 먼저 띄운 경고는 꼭 필요한 경우(상대 창에 이미 대화가 있음)에만 사라졌다 (37차 QA BUG-1210-002 재확인).
            maybe_notify_corrupt_session(&ctx_w.workspace, &proxy_w);
            if resting {
                tell_unread_conversation(ctx_w, &proxy_w, held);
            }
            maybe_warn_shared_workspace(&ctx_w.workspace, &proxy_w);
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
        "desktop:recoverCorruptConfig" => {
            let bak_path = format!("{}.bak-{}", ctx_w.config_file, connect_engine::session::epoch_secs());
            // D-2(QA 3차): 백업이 실패했는데 기본값으로 덮어쓰면 원본이 영영 사라진다 — 백업에
            // 성공했을 때만 복구한다. 원본 파일이 아예 없으면 지킬 것이 없으니 그대로 진행한다.
            let backup = if std::path::Path::new(&ctx_w.config_file).exists() {
                std::fs::copy(&ctx_w.config_file, &bak_path).map(|_| ())
            } else {
                Ok(())
            };
            if let Err(e) = backup {
                let _ = eval_message(&proxy_w, &notice(&tr!("설정 백업({bak_path})에 실패해 복구를 멈췄습니다. 원본 설정은 그대로 두었습니다: {e}", "Recovery stopped: the settings backup ({bak_path}) failed. The original settings were left as they were: {e}"), &tr!("설정 복구", "Settings recovery"), "warning"));
                return;
            }
            let default = first_config();
            let write_result = {
                let _guard = config_file::lock();
                config_file::replace(&ctx_w.config_file, &default.to_string())
            };
            match write_result {
                Ok(()) => {
                    let _ = eval_call(
                        &proxy_w,
                        "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.onConfigCorrupt",
                        &Value::Null,
                    );
                    // D-7(QA 3차): 모델 조회(최대 20초)는 IPC 워커 밖에서 — 그동안 중지·승인 응답이 막힌다.
                    spawn_send_header(&ctx_w, &proxy_w);
                    spawn_workspace_tree(&ctx_w, &proxy_w);
                    spawn_a2a_resync(ctx_w);
                    let _ = eval_message(&proxy_w, &notice(&tr!("손상된 설정을 백업({bak_path})하고 기본값으로 복구했습니다.", "The damaged settings were backed up ({bak_path}) and reset to defaults."), &tr!("설정 복구", "Settings recovery"), "info"));
                }
                Err(e) => {
                    let _ = eval_message(&proxy_w, &notice(&tr!("설정 복구 실패: {e}", "Could not recover the settings: {e}"), &tr!("설정 복구", "Settings recovery"), "warning"));
                }
            }
        }
        // D-01: 헤더 select → 설정 파일에 반영 (다음 엔진 실행부터 적용).
        "modeSelected" | "modelSelected" => {
            let mut s = m;
            s["shownProfile"] = Value::String(SHOWN_PROFILE.lock().unwrap_or_else(|e| e.into_inner()).clone());
            // D-5(QA 3차): 저장 실패를 버리면 화면만 새 값으로 바뀌고 실제로는 저장되지 않는다.
            if let Err(e) = apply_select(&ctx_w.config_file, &s) {
                let _ = eval_message(&proxy_w, &notice(&tr!("선택을 설정 파일에 저장하지 못했습니다: {e}", "Could not save the selection to the settings file: {e}"), &tr!("설정", "Settings"), "warning"));
                return;
            }
            spawn_a2a_resync(ctx_w);
            // 37차 QA BUG-1210-001: 실행 중의 선택은 지금 답에는 쓰이지 않는다 — 언제부터인지 알린다.
            if engine_is_generating(&ctx_w) {
                let _ = eval_message(&proxy_w, &notice(
                    &tr!("지금 답이 끝난 뒤 다음 지시부터 적용됩니다.", "This applies from the next instruction, after the current answer finishes."),
                    &tr!("설정", "Settings"),
                    "info",
                ));
            }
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
        "openSettings" => {
            let _ = eval_call(
                &proxy_w,
                "window.__connectDesktop && window.__connectDesktop.openSettings",
                &settings_view(&ctx_w.config_file, &ctx_w.workspace),
            );
        }

        // 원본: exportSettings — 설정 내보내기 (SEC-C06: IPC 임의 경로 덮어쓰기 방지를 위해 항상 export_dir() 만 사용).
        "exportSettings" => {
            let dest = export_dir().join(format!(
                "connect-code-settings-{}.json",
                connect_engine::session::epoch_secs()
            ));
            let note = match export_settings(&ctx_w.config_file, &dest.to_string_lossy()) {
                Ok(()) => notice(&tr!("설정을 내보냈습니다: {}", "Settings exported: {}", dest.display()), &tr!("설정", "Settings"), "info"),
                Err(err) => notice(&tr!("설정을 내보내지 못했습니다: {err}", "Could not export the settings: {err}"), &tr!("설정", "Settings"), "warning"),
            };
            let _ = eval_message(&proxy_w, &note);
        }

        // Desktop 설정 편집 화면의 저장.
        "desktop:saveSettings" => {
            // plan/11 R-2: 설정 화면에서 작업 폴더를 바꿀 때도 `desktop:setWorkspaceFolder` 와 같이 저장하지 않은 편집 내용 ·
            // 실행 중인 작업을 먼저 묻는다. 아무것도 쓰기 전에 묻는다.
            let new_folder = m["workspace"].as_str().unwrap_or("");
            if !ask_before_leaving_workspace(ctx_w, &proxy_w, &m, new_folder) {
                let had_key = active_server_has_key(&ctx_w.config_file, &ctx_w.workspace);
                let (applied, rejected) = save_settings(&ctx_w.config_file, &ctx_w.workspace, &m);
                after_settings_applied(ctx_w, &proxy_w, &applied, &rejected, &m["origin"]);
                if had_key && applied.iter().any(|k| k == "baseUrl") && !active_server_has_key(&ctx_w.config_file, &ctx_w.workspace) {
                    let _ = eval_message(&proxy_w, &notice(&key_left_behind_notice(), "API", "warning"));
                }
            }
        }

        // 웹뷰의 i18n:get 요청 응답 (언어 변경 직후 즉시 새 번들 · 로캘 전달).
        "i18n:get" => {
            send_i18n(&ctx_w.config_file, &proxy_w);
        }

        // 원본: importSettings — JSON 파일/붙여넣기 가져오기 모달 열기.
        "importSettings" => {
            let _ = eval_call(
                &proxy_w,
                "window.__connectDesktop && window.__connectDesktop.openImportSettings",
                &serde_json::json!({}),
            );
        }

        // Desktop 설정 가져오기 — 1단계는 미리보기만 한다(BUG-101): 파일이 프로그램을 실행시키거나
        // 권한 모드를 올릴 수 있으므로, 사용자가 그 내용을 본 뒤 confirm:true 로 다시 보내야 실제로 적용된다.
        "desktop:importSettings" => {
            let raw = m["content"].as_str().unwrap_or("");
            if m["confirm"].as_bool() != Some(true) {
                match preview_import_settings(&ctx_w.config_file, raw) {
                    Ok(preview) => {
                        let _ = eval_call(
                            &proxy_w,
                            "window.__connectDesktop && window.__connectDesktop.confirmImport",
                            &preview,
                        );
                    }
                    Err(err) => {
                        let _ = eval_call(
                            &proxy_w,
                            "window.__connectDesktop && window.__connectDesktop.settingsSaved",
                            &serde_json::json!({ "applied": [], "rejected": [err], "origin": m["origin"] }),
                        );
                    }
                }
                return;
            }
            // DT-02: 가져오는 파일이 작업 폴더를 바꾸면 저장 화면과 똑같이 먼저 묻는다.
            let imported_folder = extract_import_settings(raw)
                .ok()
                .and_then(|v| v["workspace"].as_str().map(str::to_string))
                .unwrap_or_default();
            if ask_before_leaving_workspace(ctx_w, &proxy_w, &m, &imported_folder) {
                return;
            }
            match import_settings_reporting_emptied(&ctx_w.config_file, &ctx_w.workspace, raw) {
                Ok((applied, rejected, emptied)) => {
                    // M-5: 저장과 같은 후처리(작업 폴더 전환 · 엔진 UI 언어 · 웜 엔진 재시작 · 언어 번들 · 헤더).
                    after_settings_applied(ctx_w, &proxy_w, &applied, &rejected, &m["origin"]);
                    let (text, level) = import_result_notice(applied.len(), &emptied);
                    let _ = eval_message(&proxy_w, &notice(&text, &tr!("설정", "Settings"), level));
                }
                Err(err) => {
                    let _ = eval_call(
                        &proxy_w,
                        "window.__connectDesktop && window.__connectDesktop.settingsSaved",
                        &serde_json::json!({ "applied": [], "rejected": [err], "origin": m["origin"] }),
                    );
                }
            }
        }

        // 원본: regenerate — 특정 regenerationId 또는 마지막 사용자 프롬프트로 다시 생성.
        "regenerate" => {
            if engine_is_generating(&ctx_w) {
                let _ = eval_message(&proxy_w, &notice(&tr!("실행 중에는 다시 생성할 수 없습니다. 먼저 중지하세요.", "Cannot regenerate while a run is active. Stop it first."), &tr!("다시 생성", "Regenerate"), "warning"));
            } else {
                let regen_id = m["regenerationId"].as_str().map(str::to_string);
                let target_p = resolve_regenerate_target(
                    regen_id.as_deref(),
                    &ctx_w.regen_prompts.lock().unwrap_or_else(|e| e.into_inner()),
                    &ctx_w.workspace,
                );
                if let Some(target_p) = target_p {
                    // 화면의 보내기 경로로 보낸다 — 질문 말풍선이 먼저 그려져, 새 답이 다른 질문의 답처럼 보이지 않는다.
                    // 같은 질문을 다시 받은 모델이 이미 한 파일 변경 · 명령을 되풀이하지 않게 한 줄을 덧붙인다 (35차 QA BUG-032).
                    let _ = eval_message(
                        &proxy_w,
                        &serde_json::json!({ "type": "injectPrompt", "value": regenerate_prompt(&target_p) }),
                    );
                } else {
                    let _ = eval_message(&proxy_w, &notice(&tr!("다시 생성할 이전 질문이 없습니다.", "There is no earlier prompt to regenerate."), &tr!("다시 생성", "Regenerate"), "info"));
                }
            }
        }

        // 원본: continueRun — 중단된 실행 이어가기.
        "continueRun" => {
            ctx_w.ipc.push(serde_json::json!({ "type": "prompt", "value": tr!("계속해 주세요", "Please continue") }));
        }

        // 원본: renameSession — 세션 선택기 ✎ 대화 이름 바꾸기 (`ui-session rename <id> b64:<title>`).
        "renameSession" => {
            let id = m["sessionId"].as_str().or(m["id"].as_str()).unwrap_or("").trim();
            let title = m["title"].as_str().unwrap_or("");
            if !id.is_empty() {
                for msg in run_session_rename(&ctx_w.engine_bin, &ctx_w.workspace, id, title) {
                    let _ = eval_message(&proxy_w, &msg);
                }
            }
        }

        // 원본: selectSecondBrainFolder — Second Brain 통합 노트 브라우저 모달(C-3).
        "selectSecondBrainFolder" => {
            spawn_brain_notes(ctx_w, &proxy_w, "window.__connectDesktop && window.__connectDesktop.openSecondBrain", "", None);
        }
        "desktop:saveSecondBrain" => {
            let path = m["path"].as_str().unwrap_or("").trim();
            match save_second_brain_path(&ctx_w.config_file, path) {
                Ok(()) => {
                    spawn_brain_notes(ctx_w, &proxy_w, "window.__connectDesktop && window.__connectDesktop.openSecondBrain", "", None);
                    let _ = eval_message(&proxy_w, &notice(&tr!("Second Brain 폴더를 저장했습니다: {path}", "Second Brain folder saved: {path}"), "Second Brain", "info"));
                }
                Err(err) => {
                    for (function, arg) in second_brain_path_error_calls(&err) {
                        let _ = eval_call(&proxy_w, function, &arg);
                    }
                    let _ = eval_message(&proxy_w, &notice(&err, "Second Brain", "warning"));
                }
            }
        }

        // 원본: exportChat — 지금 대화를 파일로.
        "exportChat" => {
            // 저장 위치를 고르는 창은 오래 열려 있을 수 있어 IPC 워커를 붙잡지 않는다.
            let workspace = ctx_w.workspace.clone();
            let proxy_export = proxy_w.clone();
            thread::spawn(move || {
                let note = export_chat_with_dialog(&workspace);
                let _ = eval_message(&proxy_export, &note);
            });
        }

        // 원본: continuationResume — 끝을 못 본 실행을 이어 간다 (보통의 질문과 같은 길).
        "continuationResume" => {
            let text = m["value"].as_str().unwrap_or("").trim().to_string();
            if !text.is_empty() {
                ctx_w.ipc.push(serde_json::json!({ "type": "prompt", "value": text }));
            }
        }

        // 원본: requestSessionList — 세션 목록 요청.
        "requestSessionList" => {
            // 잡혀 있는 파일은 빈 목록으로 읽힌다 — "없습니다" 대신 읽지 못했다고 알린다.
            let held = connect_engine::session::is_held_now(&desktop_session_file(&ctx_w.workspace));
            for mut msg in run_session(&ctx_w.engine_bin, &ctx_w.workspace, "new", "", true) {
                if held && msg["type"] == "sessionList" {
                    msg["notice"] = Value::String(tr!(
                        "다른 프로그램이 대화 기록 파일을 잡고 있어 목록을 읽지 못했습니다. 잠시 뒤 다시 여세요.",
                        "Another program is holding the conversation file, so the list could not be read. Open it again in a moment."
                    ));
                }
                let _ = eval_message(&proxy_w, &msg);
            }
        }

        // 원본: loadSession — 세션 로드.
        "loadSession" => {
            let s = m;
            // 원본 화면은 `sessionId` 로 보낸다 (`id` 는 과거 인라인 화면의 이름).
            let id = s["sessionId"].as_str().or(s["id"].as_str()).unwrap_or("");
            if engine_is_generating(&ctx_w) {
                let _ = eval_message(&proxy_w, &notice(&tr!("실행 중에는 대화를 바꿀 수 없습니다. 먼저 중지하세요.", "Cannot switch conversations while a run is active. Stop it first."), &tr!("세션", "Session"), "warning"));
                return;
            }
            switch_conversation(ctx_w, &proxy_w, "load", id);
        }

        // 49차 BUG-029 · 110: 창으로 돌아왔다 — 그사이 다른 창 · 명령줄이 대화를 바꿨으면 다시 불러온다.
        "desktop:focused" => reload_if_changed_elsewhere(&ctx_w, &proxy_w),

        // 원본: newChat — 새 대화.
        "newChat" => {
            if engine_is_generating(&ctx_w) {
                let _ = eval_message(&proxy_w, &notice(&tr!("실행 중에는 새 대화를 열 수 없습니다. 먼저 중지하세요.", "Cannot start a new conversation while a run is active. Stop it first."), &tr!("세션", "Session"), "warning"));
            } else {
                switch_conversation(ctx_w, &proxy_w, "new", "");
            }
        }

        // 원본: promptWithFile — 파일 첨부와 함께 프롬프트.
        "promptWithFile" => {
            let p = m;
            let raw_text = p["value"].as_str().unwrap_or("").to_string();
            let path = p["path"].as_str().unwrap_or("");
            let files_arr = p["files"].as_array().cloned().unwrap_or_default();
            let assembled_text = if !files_arr.is_empty() {
                // 원본 웹뷰 📎 버튼/이미지 붙여넣기: `files: [{name, type, data}]` 를 `ui-attach` 로 조립.
                match attach_and_notify(&ctx_w, &proxy_w, &raw_text, &files_arr) {
                    Some(text) => text,
                    None => {
                        // 사유는 화면에 알렸다 — 첨부 없는 지시만 보내지 않고, 웹뷰가 이미 켠 "전송 중" · 말풍선을 되돌린다(S-01).
                        let prompt_id = p["promptId"].as_str().map(str::trim).filter(|s| !s.is_empty());
                        restore_unsent_prompt(&ctx_w, &proxy_w, &raw_text, prompt_id, &files_arr);
                        return;
                    }
                }
            } else if !path.is_empty() {
                // Q-06: 단일 `path` 첨부 — 예전엔 결과를 버려 실패해도 알리지 않았고, 성공해도 첨부 경로가 지시에 붙지 않았다.
                let attached = run_attach(&ctx_w.engine_bin, &ctx_w.workspace, path);
                match attached_path_line(&attached) {
                    Ok(line) => {
                        if raw_text.trim().is_empty() { line } else { format!("{raw_text}\n{line}") }
                    }
                    Err(reason) => {
                        let _ = eval_message(
                            &proxy_w,
                            &notice(
                                &tr!(
                                    "첨부 파일을 처리하지 못해 보내지 않았습니다: {reason}",
                                    "The attachment could not be processed, so nothing was sent: {reason}"
                                ),
                                "Attachment",
                                "warning",
                            ),
                        );
                        let prompt_id = p["promptId"].as_str().map(str::trim).filter(|s| !s.is_empty());
                        restore_unsent_prompt(&ctx_w, &proxy_w, &raw_text, prompt_id, &files_arr);
                        return;
                    }
                }
            } else {
                raw_text.clone()
            };
            if !assembled_text.trim().is_empty() || !path.is_empty() {
                let prompt_id = p["promptId"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from);
                let mode = connect_engine::control::normalize_prompt_mode(p["mode"].as_str().unwrap_or("queue"));
                let display = if !raw_text.trim().is_empty() { raw_text.clone() } else { assembled_text.clone() };
                if engine_is_generating(&ctx_w) {
                    enqueue_or_steer_running(&ctx_w, &proxy_w, &assembled_text, &display, files_arr, mode, prompt_id);
                } else {
                    dispatch_prompt_now(&ctx_w, &proxy_w, &assembled_text, prompt_id.as_deref(), "queue");
                    sync_pending_queue_ui(&ctx_w, &proxy_w);
                }
            }
        }

        // 원본: queuePrompt — 실행 중 후속 명령어 처리(대기열 · 지금 반영 · 중단 후 바로 실행 · promptId 보존).
        "queuePrompt" => {
            let qp = m;
            let raw_text = qp["value"].as_str().unwrap_or("").to_string();
            let files_arr = qp["files"].as_array().cloned().unwrap_or_default();
            let assembled = if !files_arr.is_empty() {
                match attach_and_notify(&ctx_w, &proxy_w, &raw_text, &files_arr) {
                    Some(text) => text,
                    None => {
                        let prompt_id = qp["promptId"].as_str().map(str::trim).filter(|s| !s.is_empty());
                        restore_unsent_prompt(&ctx_w, &proxy_w, &raw_text, prompt_id, &files_arr);
                        return;
                    }
                }
            } else {
                raw_text.clone()
            };
            if assembled.trim().is_empty() {
                return;
            }
            let prompt_id = qp["promptId"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from);
            let mode = connect_engine::control::normalize_prompt_mode(qp["mode"].as_str().unwrap_or("queue"));
            if connect_engine::control::is_stop_command(&raw_text) {
                stop_current_and_return_queue(&ctx_w, &proxy_w);
            } else if engine_is_generating(&ctx_w) {
                enqueue_or_steer_running(&ctx_w, &proxy_w, &assembled, &raw_text, files_arr, mode, prompt_id);
            } else {
                dispatch_prompt_now(&ctx_w, &proxy_w, &assembled, prompt_id.as_deref(), "queue");
                sync_pending_queue_ui(&ctx_w, &proxy_w);
            }
        }

        // 사고 수준 선택 — 설정에 저장한다. 다음 요청부터 엔진이 읽는다 (BUG-602).
        // 저장하지 못해도 현재 값을 돌려줘 화면의 대기 표시를 푼다.
        "setThinkMode" => {
            let st = m;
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
        "getModels" => {
            // P3-3: webview `ready` 직후 `getModels` 가 연속 도착하거나 2초 내 중복 요청된 경우 재호출을 건너뛴다.
            let recently_fetched = ctx_w
                .last_models_fetch_at
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .map(|t| t.elapsed() < Duration::from_secs(2))
                .unwrap_or(false);
            if !batch.ready && !recently_fetched {
                *ctx_w.last_models_fetch_at.lock().unwrap_or_else(|e| e.into_inner()) = Some(std::time::Instant::now());
                let ctx_models = ctx_w.clone();
                let proxy_models = proxy_w.clone();
                thread::spawn(move || {
                    let (models, fetch_err) = fetch_models_detailed(
                        &ctx_models.engine_bin,
                        &ctx_models.config_file,
                        &ctx_models.workspace,
                    );
                    *ctx_models.last_models_fetch_at.lock().unwrap_or_else(|e| e.into_inner()) =
                        Some(std::time::Instant::now());
                    let selected = sync_model_and_tell(&ctx_models, &proxy_models, &models);
                    let _ = eval_message(
                        &proxy_models,
                        &connect_engine::webview_protocol::make_models_list(&models, &selected),
                    );
                    send_connection_status(&ctx_models, &proxy_models, &models, &selected, fetch_err);
                });
            }
        }

        // 원본: pickEngine / pickProfile — 서버 프로필 관리 모달 열기.
        "pickEngine" | "pickProfile" => {
            // 창은 바로 연다. 모델 조회(서버에 따라 수 초)를 기다리게 하면 사용자가 다른
            // 화면으로 간 뒤에 창이 뜬다 (BUG-802).
            let _ = eval_call(
                &proxy_w,
                "window.__connectDesktop && window.__connectDesktop.openProfiles",
                &profiles_view(&ctx_w.config_file, &ctx_w.workspace),
            );
            let ctx_models = ctx_w.clone();
            let proxy_models = proxy_w.clone();
            thread::spawn(move || {
                let models = fetch_models(
                    &ctx_models.engine_bin,
                    &ctx_models.config_file,
                    &ctx_models.workspace,
                );
                let _ = sync_model_and_tell(&ctx_models, &proxy_models, &models);
                let _ = eval_call(
                    &proxy_models,
                    "window.__connectDesktop && window.__connectDesktop.profileModels",
                    &serde_json::json!({ "models": models }),
                );
            });
        }
        // D-1(QA 3차): 아래 프로필 4종은 저장 뒤 엔진을 다시 띄운다 — 실행 중이면 저장 전에 거절한다.
        // D-7(QA 3차): 헤더 · 프로필 창 갱신(모델 조회, 최대 20초)은 백그라운드에서 한다.
        "desktop:selectProfile" => {
            if let Some(name) = m["name"].as_str() {
                if let Some(reason) = busy_change_refusal(&ctx_w) {
                    let _ = eval_message(&proxy_w, &notice(&reason, &tr!("프로필", "Profile"), "warning"));
                    let _ = eval_call(
                        &proxy_w,
                        "window.__connectDesktop && window.__connectDesktop.settingsSaved",
                        &serde_json::json!({ "applied": [], "rejected": [reason] }),
                    );
                    return;
                }
                match select_profile(&ctx_w.config_file, name) {
                    Ok(()) => {
                        retire_idle_engine(&ctx_w);
                        spawn_profiles_refresh(&ctx_w, &proxy_w);
                        let _ = eval_message(&proxy_w, &notice(&tr!("'{name}' 서버 프로필을 적용했습니다.", "Server profile '{name}' applied."), &tr!("프로필", "Profile"), "info"));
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
        "desktop:updateProfile" => {
            if let Some(reason) = busy_change_refusal(&ctx_w) {
                let _ = eval_message(&proxy_w, &notice(&reason, &tr!("프로필", "Profile"), "warning"));
                let _ = eval_call(
                    &proxy_w,
                    "window.__connectDesktop && window.__connectDesktop.settingsSaved",
                    &serde_json::json!({ "applied": [], "rejected": [reason] }),
                );
                return;
            }
            let had_key = active_server_has_key(&ctx_w.config_file, &ctx_w.workspace);
            match update_profile(&ctx_w.config_file, &ctx_w.workspace, &m) {
                Ok(name) => {
                    retire_idle_engine(&ctx_w);
                    spawn_profiles_refresh(&ctx_w, &proxy_w);
                    let _ = eval_message(&proxy_w, &notice(&tr!("'{name}' 프로필을 수정했습니다.", "Profile '{name}' updated."), &tr!("프로필", "Profile"), "info"));
                    // 주소를 바꾼 프로필이 지금 쓰는 것이고 키를 두고 왔을 때만 말한다.
                    let editing_active = active_entry_name(&read_config_json(&ctx_w.config_file)).as_deref() == Some(name.as_str());
                    if had_key && editing_active && m["originalName"] == m["name"] && !active_server_has_key(&ctx_w.config_file, &ctx_w.workspace) {
                        let _ = eval_message(&proxy_w, &notice(&key_left_behind_notice(), "API", "warning"));
                    }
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
        "desktop:addProfile" => {
            if let Some(reason) = busy_change_refusal(&ctx_w) {
                let _ = eval_message(&proxy_w, &notice(&reason, &tr!("프로필", "Profile"), "warning"));
                let _ = eval_call(
                    &proxy_w,
                    "window.__connectDesktop && window.__connectDesktop.settingsSaved",
                    &serde_json::json!({ "applied": [], "rejected": [reason] }),
                );
                return;
            }
            match add_profile(&ctx_w.config_file, &ctx_w.workspace, &m) {
                Ok(name) => {
                    // D-9(QA 3차): "저장 후 바로 적용" 을 끄고 추가하면 활성 프로필이 그대로다 —
                    // 엔진을 다시 띄우지 않고, "전환했습니다" 라고도 하지 않는다.
                    let apply_now = add_profile_applies_now(&m);
                    if apply_now {
                        retire_idle_engine(&ctx_w);
                    }
                    spawn_profiles_refresh(&ctx_w, &proxy_w);
                    let _ = eval_message(&proxy_w, &notice(&added_profile_message(&name, apply_now), &tr!("프로필", "Profile"), "info"));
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
        "desktop:deleteProfile" => {
            if let Some(name) = m["name"].as_str() {
                if let Some(reason) = busy_change_refusal(&ctx_w) {
                    let _ = eval_message(&proxy_w, &notice(&reason, &tr!("프로필", "Profile"), "warning"));
                    let _ = eval_call(
                        &proxy_w,
                        "window.__connectDesktop && window.__connectDesktop.settingsSaved",
                        &serde_json::json!({ "applied": [], "rejected": [reason] }),
                    );
                    return;
                }
                match delete_profile(&ctx_w.config_file, name) {
                    Ok(()) => {
                        retire_idle_engine(&ctx_w);
                        spawn_profiles_refresh(&ctx_w, &proxy_w);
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
        // 프로필 창의 "공용 키 지우기".
        "desktop:removeSharedKey" => {
            if let Some(reason) = busy_change_refusal(&ctx_w) {
                let _ = eval_call(
                    &proxy_w,
                    "window.__connectDesktop && window.__connectDesktop.settingsSaved",
                    &serde_json::json!({ "applied": [], "rejected": [reason] }),
                );
                return;
            }
            match remove_shared_key(&ctx_w.config_file, &ctx_w.workspace) {
                Ok(()) => {
                    retire_idle_engine(&ctx_w);
                    spawn_profiles_refresh(&ctx_w, &proxy_w);
                    let _ = eval_message(&proxy_w, &notice(&tr!("공용 API 키를 지웠습니다.", "The shared API key was removed."), &tr!("프로필", "Profile"), "info"));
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
        "desktop:testProfileConnection" => {
            // 응답 없는 서버를 기다리는 동안에도 다른 버튼이 동작해야 한다.
            let ctx_test = ctx_w.clone();
            let proxy_test = proxy_w.clone();
            thread::spawn(move || {
                let res = test_profile_connection(
                    &ctx_test.engine_bin,
                    &ctx_test.config_file,
                    &ctx_test.workspace,
                    &m,
                );
                let _ = eval_call(
                    &proxy_test,
                    "window.__connectDesktop && window.__connectDesktop.profileConnectionResult",
                    &res,
                );
            });
        }

        // 원본: manageSkills — 스킬 경로 추가/제거 및 로드된 스킬 목록 모달.
        // plan/07 §3.2-2: 아래 8개 처리 모두 스킬 스캔(`skills_view`)을 워커 밖에서 하고, 가장 늦은
        // 요청의 결과만 화면에 보낸다(`spawn_skills_view`). 설정 변경 자체는 여기서 바로 한다.
        "manageSkills" => {
            spawn_skills_view(ctx_w, proxy_w, |_| {});
        }
        "desktop:addSkillPath" => {
            let sp = m["path"].as_str().unwrap_or("").trim();
            match add_skill_path(&ctx_w.config_file, &ctx_w.workspace, sp) {
                Ok(()) => spawn_skills_view(ctx_w, proxy_w, |_| {}),
                Err(err) => {
                    let _ = eval_call(
                        &proxy_w,
                        "window.__connectDesktop && window.__connectDesktop.settingsSaved",
                        &serde_json::json!({ "applied": [], "rejected": [err] }),
                    );
                }
            }
        }
        "desktop:pickSkillFolder" => {
            static SKILL_PICKER_OPEN: AtomicBool = AtomicBool::new(false);
            if !SKILL_PICKER_OPEN.swap(true, Ordering::SeqCst) {
                let initial = ctx_w.workspace.clone();
                let ipc_q = ctx_w.ipc.clone();
                let wake = ctx_w.ipc_wake.clone();
                let proxy = proxy_w.clone();
                thread::spawn(move || {
                    let title = tr!("추가할 스킬 폴더 선택", "Select a skill folder to add");
                    let picked = pick_folder_dialog(&initial, &title);
                    SKILL_PICKER_OPEN.store(false, Ordering::SeqCst);
                    if picked.is_none() && cfg!(not(target_os = "windows")) {
                        let _ = eval_message(
                            &proxy,
                            &notice(
                                &tr!(
                                    "이 플랫폼에는 폴더 선택 창이 없습니다. 경로를 직접 입력하세요.",
                                    "This platform has no folder picker. Type the path instead."
                                ),
                                &tr!("스킬", "Skill"),
                                "info",
                            ),
                        );
                    }
                    if let Some(path) = picked {
                        ipc_q.push(serde_json::json!({ "type": "desktop:addSkillPath", "path": path }));
                        wake_worker(&wake);
                    }
                });
            }
        }
        "desktop:removeSkillPath" => {
            if let Some(sp) = m["path"].as_str() {
                let saved = remove_skill_path(&ctx_w.config_file, sp);
                spawn_skills_view(ctx_w, proxy_w, move |proxy| report_skill_save_error(proxy, saved));
            }
        }
        "desktop:updateSkillPath" => {
            let old_p = m["oldPath"].as_str().unwrap_or("").trim();
            let new_p = m["newPath"].as_str().unwrap_or("").trim();
            match update_skill_path(&ctx_w.config_file, &ctx_w.workspace, old_p, new_p) {
                Ok(()) => spawn_skills_view(ctx_w, proxy_w, |_| {}),
                Err(err) => {
                    let _ = eval_call(
                        &proxy_w,
                        "window.__connectDesktop && window.__connectDesktop.settingsSaved",
                        &serde_json::json!({ "applied": [], "rejected": [err] }),
                    );
                }
            }
        }
        "desktop:toggleSkill" => {
            let name = m["name"].as_str().unwrap_or("").trim();
            let enabled = m["enabled"].as_bool().unwrap_or(true);
            if !name.is_empty() {
                let saved = set_skill_enabled(&ctx_w.config_file, name, enabled);
                spawn_skills_view(ctx_w, proxy_w, move |proxy| report_skill_save_error(proxy, saved));
            }
        }
        "desktop:setAllSkillsEnabled" => {
            let enabled = m["enabled"].as_bool().unwrap_or(true);
            // 해제는 스킬 전체를 훑어야 이름을 알 수 있어, 저장까지 워커 밖에서 한다.
            let (config_file, workspace) = (ctx_w.config_file.clone(), ctx_w.workspace.clone());
            spawn_skills_view_after(
                ctx_w,
                proxy_w,
                move |req| set_all_skills_enabled_for_request(&config_file, &workspace, enabled, Some(req)),
                |proxy, saved| report_skill_save_error(proxy, saved),
            );
        }
        "desktop:deleteSkill" => {
            let saved = delete_skill(&ctx_w.config_file, &ctx_w.workspace, m["path"].as_str().unwrap_or(""));
            spawn_skills_view(ctx_w, proxy_w, move |proxy| report_skill_save_error(proxy, saved));
        }
        "desktop:createSkill" => {
            match create_skill(&ctx_w.workspace, &m) {
                Ok(name) => {
                    let note = notice(&tr!("'{name}' 스킬을 생성했습니다.", "Skill '{name}' created."), &tr!("스킬", "Skill"), "info");
                    spawn_skills_view(ctx_w, proxy_w, move |proxy| {
                        let _ = eval_message(proxy, &note);
                    });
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
        "desktop:updateSkill" => {
            match update_skill_in_workspace(&ctx_w.config_file, &ctx_w.workspace, &m) {
                Ok(name) => {
                    let note = notice(&tr!("'{name}' 스킬을 수정했습니다.", "Skill '{name}' updated."), &tr!("스킬", "Skill"), "info");
                    spawn_skills_view(ctx_w, proxy_w, move |proxy| {
                        let _ = eval_message(proxy, &note);
                    });
                }
                // 내용은 저장하고 폴더 이동만 실패할 수 있다 — 목록을 다시 보낸 뒤 사유를 알린다.
                Err(err) => spawn_skills_view(ctx_w, proxy_w, move |proxy| report_skill_save_error(proxy, Err(err))),
            }
        }

        // 좌측 작업 폴더 & 파일 탐색기 패널 IPC 처리 — 폴더 선택 대화상자는 별도 스레드로 오프로드해
        // 대화상자가 열린 동안 중지·전송·설정 등 다른 IPC 처리가 정지하지 않게 한다 (`QA14-04`).
        "desktop:pickWorkspaceFolder" => {
            static FOLDER_PICKER_OPEN: AtomicBool = AtomicBool::new(false);
            if !FOLDER_PICKER_OPEN.swap(true, Ordering::SeqCst) {
                let initial_ws = ctx_w.workspace.clone();
                let ipc_q = ctx_w.ipc.clone();
                let wake = ctx_w.ipc_wake.clone();
                let proxy = proxy_w.clone();
                thread::spawn(move || {
                    let title = tr!("Connect Code 작업 폴더 선택", "Select the Connect Code work folder");
                    let picked = pick_folder_dialog(&initial_ws, &title);
                    FOLDER_PICKER_OPEN.store(false, Ordering::SeqCst);
                    // plan/11 R-2: Windows 밖에서는 폴더 선택 창이 없어 눌러도 아무 일도 없었다 — 이유를 알린다.
                    if picked.is_none() && cfg!(not(target_os = "windows")) {
                        let _ = eval_message(
                            &proxy,
                            &notice(
                                &tr!(
                                    "이 플랫폼에는 폴더 선택 창이 없습니다. 작업 폴더는 `connect-desktop <폴더>` 로 열거나 설정에서 경로를 직접 입력하세요.",
                                    "This platform has no folder picker. Open a folder with `connect-desktop <folder>` or type the path in Settings."
                                ),
                                &tr!("작업 폴더", "Work folder"),
                                "info",
                            ),
                        );
                    }
                    if let Some(path) = picked {
                        ipc_q.push(serde_json::json!({
                            "type": "desktop:setWorkspaceFolder",
                            "path": path,
                        }));
                        wake_worker(&wake);
                    }
                });
            }
        }
        "desktop:setWorkspaceFolder" => {
            let target = m["path"].as_str().unwrap_or("").trim();
            // plan/11 R-1: 확인 창은 별도 스레드에서 띄운다 — 예전에는 IPC 워커가 `MessageBoxW` 안에서 멈춰 창이 열려 있는
            // 동안 중지·승인 응답이 처리되지 않았다. 사용자가 "예" 하면 같은 메시지를 `confirmed` 로 다시 넣는다.
            let confirmed = m["confirmed"].as_bool().unwrap_or(false);
            let question = if confirmed || target.is_empty() { None } else { leave_workspace_question(&ctx_w) };
            if let Some((owner, text)) = question {
                let ipc = ctx_w.ipc.clone();
                let wake = ctx_w.ipc_wake.clone();
                let path = target.to_string();
                thread::spawn(move || {
                    if confirm_dialog(owner, &text) {
                        ipc.push(serde_json::json!({ "type": "desktop:setWorkspaceFolder", "path": path, "confirmed": true }));
                        wake_worker(&wake);
                    }
                });
            } else if !target.is_empty() {
                match switch_workspace(&ctx_w.config_file, target) {
                    Ok(new_ws) => after_workspace_switch(ctx_w, &proxy_w, new_ws),
                    Err(err) => {
                        let _ = eval_message(&proxy_w, &notice(&err, &tr!("작업 폴더", "Work folder"), "warning"));
                    }
                }
            }
        }
        "desktop:previewFile" => {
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
        "desktop:saveFile" => {
            let path = m["path"].as_str().unwrap_or("").trim().to_string();
            let content = m["content"].as_str().unwrap_or("");
            let expected = m["mtimeMs"].as_u64();
            let text = |key: &str| m[key].as_str().unwrap_or("").to_string();
            let options = SaveOptions {
                force: m["force"].as_bool().unwrap_or(false),
                convert_to_utf8: m["convertToUtf8"].as_bool().unwrap_or(false),
                recreate: m["recreate"].as_bool().unwrap_or(false).then(|| (text("encoding"), text("lineEnding"))),
                expected_hash: m["diskHash"].as_str().map(String::from),
            };
            let payload = match save_workspace_file(&ctx_w.workspace, &path, content, expected, &options) {
                Ok(v) => v,
                Err(err) => serde_json::json!({ "ok": false, "path": path, "error": err }),
            };
            let saved = payload["ok"] == true;
            // 도는 셸 명령의 되돌리기에 사용자의 저장이 섞이지 않게 남긴다 (49차 BUG-017).
            if saved {
                connect_engine::user_changes::record_saved(std::path::Path::new(&ctx_w.workspace), std::path::Path::new(&path));
            }
            let _ = eval_call(
                &proxy_w,
                "window.__connectDesktop && window.__connectDesktop.fileSaved",
                &payload,
            );
            if saved {
                spawn_workspace_tree(&ctx_w, &proxy_w);
            }
        }

        // ── Phase A~D 확장 IPC 핸들러 ──────────────────────────────────────
        // A-3: 세션 삭제 · 고정 · 검색
        "desktop:deleteSession" => {
            let id = m["sessionId"].as_str().unwrap_or("").trim();
            if !id.is_empty() {
                if engine_is_generating(&ctx_w) {
                    let _ = eval_message(&proxy_w, &notice(&tr!("실행 중에는 세션을 삭제할 수 없습니다.", "Cannot delete a session while a run is active."), &tr!("세션", "Session"), "warning"));
                } else {
                    let sf = desktop_session_file(&ctx_w.workspace);
                    let was_active = connect_engine::session::active_conversation_id(&sf).as_deref() == Some(id);
                    if was_active {
                        // 엔진이 아직 저장하지 못한 턴도 지울 대화의 것이다 — 먼저 끝내야 함께 지워진다.
                        retire_idle_engine(&ctx_w);
                    }
                    match connect_engine::session::delete_conversation(&sf, id) {
                        Ok(deleted) => {
                            if deleted && was_active {
                                let _ = eval_message(&proxy_w, &serde_json::json!({ "type": "clearChat" }));
                                let restored = restored_messages(&ctx_w.workspace);
                                let _ = eval_message(&proxy_w, &make_restore_messages(&ctx_w.workspace, restored));
                                // 남은 대화가 없으면 되그리는 메시지에 제목이 없다 — 지운 대화의 제목이 남는다.
                                let _ = eval_message(&proxy_w, &session_title_message(&ctx_w.workspace));
                                note_shown(ctx_w);
                            }
                            let _ = eval_message(&proxy_w, &session_list_message(&sf));
                        }
                        Err(e) => {
                            let _ = eval_message(&proxy_w, &session_change_failed(&sf, &e));
                        }
                    }
                }
            }
        }
        "desktop:togglePinSession" => {
            let id = m["sessionId"].as_str().unwrap_or("").trim();
            if !id.is_empty() {
                let sf = desktop_session_file(&ctx_w.workspace);
                let answer = match connect_engine::session::toggle_pin_conversation(&sf, id) {
                    Ok(_) => session_list_message(&sf),
                    Err(e) => session_change_failed(&sf, &e),
                };
                let _ = eval_message(&proxy_w, &answer);
            }
        }
        "desktop:searchSessions" => {
            let q = m["query"].as_str().unwrap_or("");
            let sf = desktop_session_file(&ctx_w.workspace);
            let held = connect_engine::session::is_held_now(&sf);
            let hits = connect_engine::session::search_conversations(&sf, q);
            // 잡혀 있는 파일에서는 아무것도 찾지 못한다 — "결과가 없습니다" 가 아니다.
            let answer = if held && hits.is_empty() {
                serde_json::json!({ "failed": tr!(
                    "다른 프로그램이 대화 기록 파일을 잡고 있어 찾지 못했습니다. 잠시 뒤 다시 하세요.",
                    "Another program is holding the conversation file, so nothing could be searched. Try again in a moment."
                ) })
            } else {
                Value::Array(hits)
            };
            let _ = eval_call(
                &proxy_w,
                "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.onSessionSearchResults",
                &answer,
            );
        }

        // A-4: 테마 · 레이아웃 UI 상태 영속화
        "desktop:saveUiState" => {
            let _ = diff_undo::save_ui_state(&ctx_w.config_file, &m);
        }

        // B-1: Undo/Redo & 시각적 Diff 브라우저
        "desktop:getUndoStatus" => {
            let _ = eval_call(
                &proxy_w,
                "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.updateUndoStatus",
                &diff_undo::undo_status_view(&ctx_w.workspace),
            );
        }
        "desktop:getUndoDiff" => {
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
        "desktop:runUndo" | "desktop:runRedo" => {
            let redo = m["type"] == "desktop:runRedo";
            // DL-11(코드감사 2026-12-01): 엔진이 파일을 고치는 도중에 Undo/Redo 를
            // 실행하면 (1) 엔진이 지금 막 쓰고 있는 파일을 되돌리거나 (2) 턴이 끝날 때
            // 엔진이 자기 메모리 속 옛 `UndoManager` 로 undo.json 을 다시 덮어써
            // 방금 한 Undo/Redo 결과를 지운다. `desktop:deleteSession`과 같은 가드.
            if engine_is_generating(&ctx_w) {
                let refusal = tr!("실행 중에는 되돌리기/다시 적용을 할 수 없습니다.", "Cannot undo/redo while a run is active.");
                if !repeated_undo_warning(&refusal, std::time::Instant::now()) {
                    let _ = eval_message(&proxy_w, &notice(&refusal, &tr!("되돌리기", "Undo"), "warning"));
                }
                return;
            }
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
            let unrecorded = diff_undo::note_in_conversation(&desktop_session_file(&ctx_w.workspace), &res);
            // 창이 직접 쓴 줄이다 — 다른 곳에서 이어 간 대화로 보고 다시 읽지 않는다.
            note_shown(ctx_w);
            if let Some(warning) = unrecorded {
                let _ = eval_message(&proxy_w, &notice(&warning, &tr!("되돌리기", "Undo"), "warning"));
            }
            let _ = eval_call(
                &proxy_w,
                "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.updateUndoStatus",
                &res["status"],
            );
            // 잠긴 파일 때문에 하나도 다시 적용하지 못한 것도 창에서 다시 시도 · 건너뛰기를 고른다 (49차 BUG-087).
            let blocked = res["blocked"] == true || (redo && res["restoreFailed"] == true);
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
            // DT-06: 파일은 되돌렸어도 기록을 저장하지 못했으면 경고로 보인다.
            let ok = res["ok"] == true && res["saveError"].is_null();
            let lvl = if ok { "info" } else { "warning" };
            if ok || !repeated_undo_warning(msg, std::time::Instant::now()) {
                let title = if redo { tr!("다시 적용", "Redo") } else { tr!("되돌리기", "Undo") };
                let _ = eval_message(&proxy_w, &notice(msg, &title, lvl));
            }
            spawn_workspace_tree(&ctx_w, &proxy_w);
        }

        // B-2: 파일 탐색기 CRUD · OS 탐색기 열기 · 전체 텍스트 검색
        "desktop:createFile" => {
            let p = m["path"].as_str().unwrap_or("");
            match workspace_ops::create_workspace_file(&ctx_w.workspace, p, "") {
                Ok(v) => {
                    explorer_op_result(&proxy_w, "createFile", Ok(String::new()));
                    spawn_workspace_tree(&ctx_w, &proxy_w);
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
                Err(e) => explorer_op_result(&proxy_w, "createFile", Err(e)),
            }
        }
        "desktop:createDir" => {
            let p = m["path"].as_str().unwrap_or("");
            match workspace_ops::create_workspace_dir(&ctx_w.workspace, p) {
                Ok(_) => {
                    explorer_op_result(&proxy_w, "createDir", Ok(String::new()));
                    spawn_workspace_tree(&ctx_w, &proxy_w)
                }
                Err(e) => explorer_op_result(&proxy_w, "createDir", Err(e)),
            }
        }
        "desktop:renameEntry" => {
            let p = m["path"].as_str().unwrap_or("");
            let next = m["newName"].as_str().unwrap_or("");
            match workspace_ops::rename_workspace_entry(&ctx_w.workspace, p, next) {
                Ok(renamed) => {
                    let _ = eval_call(
                        &proxy_w,
                        "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.onEntryRenamed",
                        &renamed,
                    );
                    explorer_op_result(&proxy_w, "renameEntry", Ok(String::new()));
                    spawn_workspace_tree(&ctx_w, &proxy_w)
                }
                Err(e) => explorer_op_result(&proxy_w, "renameEntry", Err(e)),
            }
        }
        "desktop:deleteEntry" => {
            // N-4: 큰 폴더 삭제(`remove_dir_all` · 휴지통 이동)를 IPC 워커에서 하면 그동안 우선 통로(중지 · 승인 응답)도
            // 멈춘다 — 별도 스레드에서 하고, 같은 항목의 중복 요청은 진행 중으로 막는다.
            let p = m["path"].as_str().unwrap_or("").to_string();
            let ctx_del = ctx_w.clone();
            let proxy_del = proxy_w.clone();
            let Some(_busy) = DeleteInFlight::claim(&ctx_w.workspace, &p) else {
                explorer_op_result(
                    &proxy_w,
                    "deleteEntry",
                    Err(tr!("이미 삭제하고 있는 항목입니다.", "This item is already being deleted.")),
                );
                return;
            };
            thread::spawn(move || {
                let _busy = _busy;
                match workspace_ops::delete_workspace_entry(&ctx_del.workspace, &p) {
                    Ok(deleted) => {
                        let _ = eval_call(
                            &proxy_del,
                            "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.onEntryDeleted",
                            &deleted,
                        );
                        let path = deleted["deleted"].as_str().unwrap_or(&p);
                        let message = if deleted["isLink"].as_bool().unwrap_or(false) {
                            tr!("링크만 삭제했습니다(가리키던 원본은 그대로입니다): {path}", "Deleted only the link (its target is untouched): {path}")
                        } else if deleted["permanent"].as_bool().unwrap_or(false) {
                            tr!("휴지통에 담을 수 없는 이름이라 완전히 삭제했습니다: {path}", "Deleted permanently because the recycle bin cannot hold this name: {path}")
                        } else {
                            tr!("휴지통으로 옮겼습니다: {path}", "Moved to the recycle bin: {path}")
                        };
                        explorer_op_result(&proxy_del, "deleteEntry", Ok(message));
                        spawn_workspace_tree(&ctx_del, &proxy_del)
                    }
                    Err(e) => explorer_op_result(&proxy_del, "deleteEntry", Err(e)),
                }
            });
        }
        "desktop:revealInExplorer" => {
            let p = m["path"].as_str().unwrap_or("");
            if let Err(e) = workspace_ops::reveal_in_os_explorer(&ctx_w.workspace, p) {
                let _ = eval_message(&proxy_w, &notice(&e, &tr!("탐색기", "Explorer"), "warning"));
            }
        }
        "desktop:openWithDefault" => {
            let p = m["path"].as_str().unwrap_or("").to_string();
            let ws = ctx_w.workspace.clone();
            let px = proxy_w.clone();
            thread::spawn(move || match workspace_ops::open_with_default_program(&ws, &p) {
                Ok(()) => {}
                Err(e) => {
                    let _ = eval_message(&px, &notice(&e, &tr!("프로그램으로 열기", "Open with app"), "warning"));
                }
            });
        }
        "desktop:findFiles" => {
            let query = m["query"].as_str().unwrap_or("").to_string();
            let request_id = m["requestId"].clone();
            let limit = m["limit"].as_u64().unwrap_or(200).clamp(1, 500) as usize;
            let ws_clone = ctx_w.workspace.clone();
            let px_clone = proxy_w.clone();
            thread::spawn(move || {
                let mut res = workspace_ops::find_files(&ws_clone, &query, limit);
                res["requestId"] = request_id;
                let _ = eval_call(
                    &px_clone,
                    "window.__connectDesktop && window.__connectDesktop.fileMatches",
                    &res,
                );
            });
        }
        "desktop:searchWorkspace" => {
            let q = m["query"].as_str().unwrap_or("").to_string();
            let rx = m["regex"].as_bool().unwrap_or(false);
            let cs = m["caseSensitive"].as_bool().unwrap_or(false);
            let request_id = m["requestId"].clone();
            let ws_clone = ctx_w.workspace.clone();
            let px_clone = proxy_w.clone();
            thread::spawn(move || {
                let mut res = workspace_ops::search_in_workspace(&ws_clone, &q, rx, cs, 200);
                res["requestId"] = request_id;
                let _ = eval_call(
                    &px_clone,
                    "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.onSearchWorkspaceResults",
                    &res,
                );
            });
        }

        // B-4: 내장 실행 터미널(비동기 스레드) & 신뢰 규칙 관리
        "desktop:stopTerminalCmd" => {
            if let Some(stop) = &ctx_w.terminal.lock().unwrap_or_else(|e| e.into_inner()).running {
                stop.store(true, Ordering::SeqCst);
            }
        }
        "desktop:runTerminalCmd" => {
            run_terminal(&ctx_w, &proxy_w, m["command"].as_str().unwrap_or("").to_string());
        }
        "desktop:getTrustRules" => {
            let _ = eval_call(
                &proxy_w,
                "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.openTrustRules",
                &diff_undo::trust_rules_view(&ctx_w.workspace),
            );
        }
        "desktop:removeTrustRule" => {
            let scope = m["scope"].as_str().unwrap_or("");
            let result = diff_undo::remove_trust_rule(&ctx_w.workspace, scope);
            send_trust_rules_result(&ctx_w, &proxy_w, result);
        }
        "desktop:clearTrustRules" => {
            let result = diff_undo::clear_trust_rules(&ctx_w.workspace);
            send_trust_rules_result(&ctx_w, &proxy_w, result);
        }

        // B-5: 프롬프트 라이브러리
        "desktop:getPromptLibrary" => {
            let _ = eval_call(
                &proxy_w,
                "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.setPromptLibrary",
                &diff_undo::prompt_library_view(&ctx_w.config_file),
            );
        }
        "desktop:savePromptLibrary" => {
            // SX-3(코드감사 2026-12-02): 저장 실패를 조용히 삼키면, 화면이 이미 낙관적으로
            // 갱신돼 있어 사용자는 성공으로 보고 재시작 시 내용이 사라진다 — 반드시 보고한다.
            match diff_undo::change_prompt_library(&ctx_w.config_file, &m) {
                Ok(view) => {
                    if let Some(note) = view["note"].as_str() {
                        let _ = eval_message(&proxy_w, &notice(note, &tr!("프롬프트 라이브러리", "Prompt Library"), "warning"));
                    }
                    let _ = eval_call(
                        &proxy_w,
                        "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.setPromptLibrary",
                        &view,
                    );
                }
                Err(e) => {
                    let _ = eval_message(&proxy_w, &notice(&e, &tr!("프롬프트 라이브러리", "Prompt Library"), "warning"));
                    // 화면은 이미 낙관적으로 바뀌어 있다 — 디스크에 남은 목록으로 되돌린다.
                    let _ = eval_call(
                        &proxy_w,
                        "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.setPromptLibrary",
                        &diff_undo::prompt_library_view(&ctx_w.config_file),
                    );
                }
            }
        }

        // C-1: MCP 서버 대시보드
        "desktop:getMcpView" => {
            let _ = eval_call(
                &proxy_w,
                "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.openMcpDashboard",
                &mcp_dashboard_view(&ctx_w),
            );
        }
        "desktop:getMcpStatus" => {
            if let Some(host) = ctx_w.mcp_host.get() {
                send_mcp_status(host, &proxy_w);
            }
        }
        "desktop:reconnectMcp" => {
            if let Some(host) = ctx_w.mcp_host.get().cloned() {
                let name = m["name"].as_str().unwrap_or("").to_string();
                thread::spawn(move || host.reconnect(&name));
            }
        }
        "desktop:approveMcp" => {
            approve_mcp_server(&ctx_w, m["name"].as_str().unwrap_or(""));
        }
        // D-1(QA 3차): 아래 MCP 4종은 저장 뒤 엔진을 다시 띄운다 — 실행 중이면 저장 전에 거절한다.
        "desktop:saveMcpServer" => {
            if let Some(reason) = busy_change_refusal(&ctx_w) {
                // 편집 중인 폼은 그대로 두고(다시 그리지 않는다) 폼에 사유를 띄운다.
                let _ = eval_call(
                    &proxy_w,
                    "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.onMcpSaveError",
                    &serde_json::json!({ "error": reason }),
                );
                let _ = eval_message(&proxy_w, &notice(&reason, "MCP", "warning"));
                return;
            }
            match mcp_brain::mcp_save_server(&ctx_w.config_file, &m) {
                Ok(_) => {
                    retire_idle_engine(&ctx_w);
                    let _ = eval_call(
                        &proxy_w,
                        "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.openMcpDashboard",
                        &mcp_dashboard_view(&ctx_w),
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
        "desktop:toggleMcpServer" => {
            let nm = m["name"].as_str().unwrap_or("");
            let en = m["enabled"].as_bool().unwrap_or(true);
            if let Some(reason) = busy_change_refusal(&ctx_w) {
                // B-4: 알림만 띄우면 열려 있는 MCP 창 안에서는 왜 안 됐는지 보이지 않는다 — 창의 상태 줄에도 보인다.
                let _ = eval_call(
                    &proxy_w,
                    "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.onMcpSaveError",
                    &serde_json::json!({ "error": reason }),
                );
                let _ = eval_message(&proxy_w, &notice(&reason, "MCP", "warning"));
                return;
            }
            // SX-3(코드감사 2026-12-02): 실패를 삼키면 버튼 클릭이 조용히 아무 일도 안 한 것처럼 보인다.
            match mcp_brain::mcp_toggle_server(&ctx_w.config_file, nm, en) {
                Ok(_) => {
                    retire_idle_engine(&ctx_w);
                    let _ = eval_call(
                        &proxy_w,
                        "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.openMcpDashboard",
                        &mcp_dashboard_view(&ctx_w),
                    );
                }
                Err(e) => report_mcp_failure(&proxy_w, &ctx_w, &e),
            }
        }
        "desktop:setMcpEnabled" => {
            let en = m["enabled"].as_bool().unwrap_or(true);
            if let Some(reason) = busy_change_refusal(&ctx_w) {
                // B-4: 알림만 띄우면 열려 있는 MCP 창 안에서는 왜 안 됐는지 보이지 않는다 — 창의 상태 줄에도 보인다.
                // 화면의 전체 켜기/끄기 체크는 이미 바뀌어 있다 — 디스크 기준으로 먼저 되돌려 그린 뒤 사유를 보인다.
                report_mcp_failure(&proxy_w, &ctx_w, &reason);
                return;
            }
            match mcp_brain::mcp_set_global_enabled(&ctx_w.config_file, en) {
                Ok(_) => {
                    retire_idle_engine(&ctx_w);
                    let _ = eval_call(
                        &proxy_w,
                        "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.openMcpDashboard",
                        &mcp_dashboard_view(&ctx_w),
                    );
                }
                Err(e) => report_mcp_failure(&proxy_w, &ctx_w, &e),
            }
        }
        "desktop:deleteMcpServer" => {
            let nm = m["name"].as_str().unwrap_or("");
            if let Some(reason) = busy_change_refusal(&ctx_w) {
                // B-4: 알림만 띄우면 열려 있는 MCP 창 안에서는 왜 안 됐는지 보이지 않는다 — 창의 상태 줄에도 보인다.
                let _ = eval_call(
                    &proxy_w,
                    "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.onMcpSaveError",
                    &serde_json::json!({ "error": reason }),
                );
                let _ = eval_message(&proxy_w, &notice(&reason, "MCP", "warning"));
                return;
            }
            match mcp_brain::mcp_delete_server(&ctx_w.config_file, nm) {
                Ok(_) => {
                    retire_idle_engine(&ctx_w);
                    let _ = eval_call(
                        &proxy_w,
                        "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.openMcpDashboard",
                        &mcp_dashboard_view(&ctx_w),
                    );
                }
                Err(e) => report_mcp_failure(&proxy_w, &ctx_w, &e),
            }
        }
        "desktop:testMcpServer" => {
            let nm = m["name"].as_str().unwrap_or("").to_string();
            let req_id = m.get("reqId").cloned().filter(|v| !v.is_null());
            let cfg_clone = ctx_w.config_file.clone();
            let ws_clone = ctx_w.workspace.clone();
            let px_clone = proxy_w.clone();
            thread::spawn(move || {
                let mut res = mcp_brain::mcp_test_server(&cfg_clone, &ws_clone, &nm);
                // H-7: 화면이 결과를 서버별로 맞추도록 이름을 항상 싣는다(오류 결과에는 없을 수 있다).
                if res.get("name").map_or(true, |n| n.as_str().unwrap_or("").is_empty()) {
                    res["name"] = serde_json::json!(nm);
                }
                if let Some(id) = req_id {
                    res["reqId"] = id;
                }
                let _ = eval_call(
                    &px_clone,
                    "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.onMcpTestResult",
                    &res,
                );
            });
        }

        // C-3: Second Brain 노트 탐색 · 읽기 · 저장
        "desktop:getBrainNotes" => {
            let q = m["query"].as_str().unwrap_or("");
            spawn_brain_notes(ctx_w, &proxy_w, BRAIN_NOTES_LIST, q, None);
        }
        "desktop:readBrainNote" => {
            let rel = m["relPath"].as_str().unwrap_or("");
            let res = match mcp_brain::brain_read_note(&ctx_w.config_file, &ctx_w.workspace, rel) {
                Ok(v) => v,
                Err(e) => serde_json::json!({ "ok": false, "relPath": rel, "error": e }),
            };
            let _ = eval_call(
                &proxy_w,
                "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.onBrainNoteRead",
                &res,
            );
        }
        "desktop:saveBrainNote" => {
            let result = save_brain_note_request(&ctx_w.config_file, &ctx_w.workspace, &m);
            // 창이 대화를 가리고 있다 — 이유는 창 안에도 보인다.
            if let Some(e) = result["saveError"].as_str() {
                let _ = eval_message(&proxy_w, &notice(e, "Second Brain", "warning"));
            }
            spawn_brain_notes(ctx_w, &proxy_w, BRAIN_NOTES_LIST, "", Some(result));
        }
        "desktop:deleteBrainNote" => {
            let rel = m["relPath"].as_str().unwrap_or("");
            let result = match mcp_brain::brain_delete_note(&ctx_w.config_file, &ctx_w.workspace, rel) {
                Ok(text) => serde_json::json!({ "reqId": m["reqId"], "deleted": text }),
                Err(e) => {
                    let _ = eval_message(&proxy_w, &notice(&e, "Second Brain", "warning"));
                    serde_json::json!({ "reqId": m["reqId"], "saveError": e })
                }
            };
            spawn_brain_notes(ctx_w, &proxy_w, BRAIN_NOTES_LIST, "", Some(result));
        }

        // C-5: 실행 활동 이력 대시보드
        "desktop:getRunHistory" => {
            let limit = m["limit"].as_u64().unwrap_or(40) as usize;
            let view = mcp_brain::run_history_view(&ctx_w.workspace, limit);
            let _ = eval_call(
                &proxy_w,
                "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.openRunHistory",
                &view,
            );
        }

        // 멀티에이전트 관리 모드 IPC (agents_config.json · DPAPI SecretStore · 개별 서버 연결 테스트 · Skill 업로드 · MCP 매핑 · A2A 통신/검증)
        "agentManager:get" => {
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
                let approved = approved_a2a_config(cfg.clone(), &ws_clone, &cfg_clone);
                let a2a_status = sync_local_a2a_server(&a2a_clone, &approved, &ws_clone);
                let skills = connect_engine::agent_manager::discover_available_skills(ws_path, settings.as_ref());
                let cfg_path = connect_engine::agent_manager::primary_agents_config_path(ws_path);
                let mcp_view = mcp_brain::mcp_view_with_workspace(&cfg_clone, Some(&ws_clone));
                let agent_cards = connect_engine::agent_manager::build_all_agent_cards(&cfg);
                let recent_a2a = connect_engine::a2a::read_recent_a2a_tasks(25);
                let mut shown = cfg.clone();
                let saved = connect_engine::agent_manager::load_existing_agents_config_with_warning(ws_path).0.is_some();
                show_app_generation_values(&mut shown, settings.as_ref(), saved);
                let payload = serde_json::json!({
                    "ok": true,
                    "config": with_saved_revision(&shown, &cfg_path),
                    "builtinAgents": builtin_agents_json(settings.as_ref()),
                    "loadWarning": load_warning,
                    "localA2aServer": a2a_status,
                    "availableSkills": skills,
                    "availableMcpServers": mcp_view.get("servers").cloned().unwrap_or_else(|| serde_json::json!([])),
                    "agentCards": agent_cards,
                    "recentA2aTasks": recent_a2a,
                    "configPath": cfg_path.to_string_lossy(),
                    // N-10: 메인 서버를 비워 두면 따르는 앱 설정의 서버 — 화면 안내·연결 시험에 쓴다.
                    "appServer": app_server_json(settings.as_ref()),
                    // 하위 에이전트의 모델을 고를 때 보여 주는 서버 프로필(키는 싣지 않는다).
                    "profiles": profile_choices(&cfg_clone, settings.as_ref()),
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
        "agentManager:save" => {
            // M-17(plan/17): 로컬 서버를 켜거나 포트를 바꾸면 시작을 최대 3초 기다린다 — IPC 워커 위에서 하면 그동안
            // 중지 버튼 · 다른 요청이 막히므로 `agentManager:get` 처럼 별도 스레드에서 처리한다.
            let ws_t = ctx_w.workspace.clone();
            let cfg_t = ctx_w.config_file.clone();
            let a2a_t = ctx_w.local_a2a.clone();
            let px_t = proxy_w.clone();
            let config_val = m["config"].clone();
            thread::spawn(move || {
                // 저장은 한 번에 하나씩 — 두 번 눌러도 파일과 로컬 서버가 엇갈리지 않게.
                static SAVE_ORDER: Mutex<()> = Mutex::new(());
                let _order = SAVE_ORDER.lock().unwrap_or_else(|e| e.into_inner());
                sync_engine_ui_language(&cfg_t);
                let ws_path = std::path::Path::new(&ws_t);
                // 확인과 저장 사이에 다른 창이 끼어들지 못하게 잠근다.
                let agents_path = connect_engine::agent_manager::primary_agents_config_path(ws_path);
                let file_lock = connect_engine::session::SessionFileLock::acquire_blocking(&agents_path);
                let parsed = serde_json::from_value::<connect_engine::agent_manager::AgentsConfig>(config_val.clone());
                let res = match parsed {
                    Ok(_) if agents_saved_elsewhere(&config_val, &agents_path) => serde_json::json!({
                        "ok": false,
                        "savedRevision": agents_config_revision(&agents_path),
                        "message": tr!(
                            "이 화면을 연 뒤에 다른 창이나 프로그램이 에이전트 설정을 바꿔서 저장하지 않았습니다. 다시 저장하면 그쪽 변경이 이 화면의 내용으로 바뀝니다. 바뀐 내용을 보려면 이 창을 닫았다가 다시 여세요.",
                            "Not saved: another window or program changed the agent settings after this screen was opened. Save again to replace those changes with what is shown here, or close and reopen this window to see them."
                        ),
                    }),
                    Ok(mut cfg) => {
                        // N-10: 앱 설정 기본값 그대로인 메인 서버는 비워 저장한다(앱 서버가 바뀌어도 따라가게).
                        let settings = desktop_settings(&cfg_t);
                        unpin_unchanged_main_server(&mut cfg, &settings);
                        match connect_engine::agent_manager::validate_agents_config(&cfg) {
                        Ok(()) => match connect_engine::agent_manager::save_agents_config_for(ws_path, &cfg, Some(&settings)) {
                            Ok(saved_path) => {
                                connect_engine::workspace_exec::trust_saved_agents_config(
                                    ws_path,
                                    &desktop_settings(&cfg_t),
                                );
                                connect_engine::agent_manager::normalize_agents_config(&mut cfg);
                                let agent_cards = connect_engine::agent_manager::build_all_agent_cards(&cfg);
                                let mut runtime_cfg = cfg.clone();
                                let loaded = connect_engine::config::Settings::load(&Some(std::path::PathBuf::from(&cfg_t)));
                                close_a2a_unless_usable(&mut runtime_cfg, &loaded);
                                let shown = saved_agents_view(&cfg, loaded.as_ref().ok(), &saved_path);
                                runtime_cfg.apply_runtime_settings(&loaded.unwrap_or_default(), ws_path);
                                let a2a_status = sync_local_a2a_server(&a2a_t, &runtime_cfg, &ws_t);
                                tell_a2a_failure(&a2a_t, &a2a_status);
                                serde_json::json!({
                                    "ok": true,
                                    "config": shown,
                                    "localA2aServer": a2a_status,
                                    "agentCards": agent_cards,
                                    "configPath": saved_path.to_string_lossy(),
                                })
                            }
                            Err(e) => serde_json::json!({ "ok": false, "message": e }),
                        },
                        Err(errs) => serde_json::json!({ "ok": false, "errors": errs, "message": errs.join(" | ") }),
                        }
                    }
                    Err(e) => serde_json::json!({ "ok": false, "message": tr!("설정 형식 오류: {e}", "Invalid settings: {e}") }),
                };
                drop(file_lock);
                let _ = eval_call(
                    &px_t,
                    "window.__connectAgentManagerUi && window.__connectAgentManagerUi.onConfigSaved",
                    &res,
                );
                let _ = eval_call(
                    &px_t,
                    "window.__connectDesktopSettingsAgents && window.__connectDesktopSettingsAgents.onConfigSaved",
                    &res,
                );
        
            });
        }
        "agentManager:saveSecret" => {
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
        }
        "agentManager:testConnection" => {
            let agent_id = m["agentId"].as_str().unwrap_or("main_agent").to_string();
            let req_seq = m.get("requestSeq").cloned().unwrap_or(Value::Null);
            let srv_val = m["server"].clone();
            let ws_str = ctx_w.workspace.clone();
            let eng_bin = ctx_w.engine_bin.clone();
            let cfg_file = ctx_w.config_file.clone();
            let proxy_t = proxy_w.clone();
            thread::spawn(move || {
                let payload = run_engine_agent_manager_cmd(&eng_bin, &ws_str, &cfg_file, "test", &srv_val);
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
        "agentManager:importSkill" => {
            let ws_path = std::path::Path::new(&ctx_w.workspace);
            let fname = m["fileName"].as_str().unwrap_or("SKILL.md");
            let content = m["content"].as_str().unwrap_or("");
            let res = match connect_engine::agent_manager::import_skill_markdown(ws_path, fname, content) {
                Ok(skill) => serde_json::json!({ "ok": true, "skill": skill, "agentId": m["agentId"] }),
                Err(e) => serde_json::json!({ "ok": false, "message": e }),
            };
            let _ = eval_call(
                &proxy_w,
                "window.__connectAgentManagerUi && window.__connectAgentManagerUi.onSkillImported",
                &res,
            );
        }
        "agentManager:discoverA2a" => {
            let agent_id = m["agentId"].as_str().unwrap_or("main_orchestrator").to_string();
            let req_seq = m.get("requestSeq").cloned().unwrap_or(Value::Null);
            let ws_str = ctx_w.workspace.clone();
            let eng_bin = ctx_w.engine_bin.clone();
            let cfg_file = ctx_w.config_file.clone();
            let proxy_t = proxy_w.clone();
            let req_val = m.clone();
            thread::spawn(move || {
                let payload = run_engine_agent_manager_cmd(&eng_bin, &ws_str, &cfg_file, "a2a-discover", &req_val);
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
        "agentManager:verifyA2a" => {
            let agent_id = m["agentId"].as_str().unwrap_or("main_orchestrator").to_string();
            let req_seq = m.get("requestSeq").cloned().unwrap_or(Value::Null);
            let ws_str = ctx_w.workspace.clone();
            let eng_bin = ctx_w.engine_bin.clone();
            let cfg_file = ctx_w.config_file.clone();
            let proxy_t = proxy_w.clone();
            let req_val = m.clone();
            thread::spawn(move || {
                let payload = run_engine_agent_manager_cmd(&eng_bin, &ws_str, &cfg_file, "a2a-verify", &req_val);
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
        "agentManager:getA2aTasks" => {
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
        other => {
            if !other.is_empty() {
                eprintln!("[connect-desktop] 처리하지 않는 화면 메시지: {other}");
                // 보낸 쪽(화면 · 브리지 호출자)도 알 수 있게 — 대화에는 쌓지 않는다.
                let _ = eval_call(&proxy_w, "console.warn", &Value::String(format!("unhandled message: {other}")));
            }
        }
    }
}

/// 앱이 스스로 적는 설정 파일. 모드는 적지 않는다 — 적으면 사용자가 고른 값으로 보고, 환경 변수나 `.env` 의 읽기 전용을
/// 이긴다.
fn first_config() -> Value {
    serde_json::json!({
        "engine": "openai-compat",
        "baseUrl": "http://127.0.0.1:8000/v1",
        "model": "",
        "apiKey": "",
        "think": "auto",
    })
}

/// 창이 있든 없든(IDE 브리지) 필요한 일: MCP 호스트 · 서버 재접속 · 화면 메시지 워커 · 작업 폴더 감시.
fn start_host_threads(ctx: &Ctx, proxy: &tao::event_loop::EventLoopProxy<Cmd>, ipc_inbox: IpcInbox) {
    start_mcp_host(ctx, proxy);
    spawn_connection_retry(ctx, proxy);

    // 워커 스레드 — 설정 파일을 확인하고, 엔진을 시작하는 대기.
    let mut ctx_w = ctx.clone();
    let proxy_w = proxy.clone();
    thread::spawn(move || {
        // 설정 파일이 없으면 기본값을 만든다.
        if !std::path::Path::new(&ctx_w.config_file).exists() {
            let default = first_config();
            let _guard = config_file::lock();
            let _ = config_file::replace(&ctx_w.config_file, &default.to_string());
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
            let init_am_cfg = approved_a2a_config(init_am_cfg, &ctx_w.workspace, &ctx_w.config_file);
            // 화면은 아직 없다 — 안내는 `ready` 를 받을 때까지 남아 있다.
            let status = sync_local_a2a_server(&ctx_w.local_a2a, &init_am_cfg, &ctx_w.workspace);
            tell_a2a_failure(&ctx_w.local_a2a, &status);
        }
        // 엔진은 사용자 입력(prompt)이 올 때 시작한다.
        // 초기 헤더 · 파일 트리 · 세션 목록은 웹뷰가 `ready` 를 보낼 때 한 번에 전송한다(BUG-010 중복 스캔 제거).
        let mut page_ready = false;
        loop {
            // SX-1(코드감사 2026-12-02): 이 루프 한 iteration에서 패닉이 나면 이 스레드가
            // 조용히 죽어 창은 떠 있는데 이후 어떤 입력도 영구 무응답이 된다(로그·재시작 없음).
            // catch_unwind 로 iteration 단위 격리: 패닉이 나도 로그만 남기고 다음 메시지부터 계속 처리한다.
            let __ipc_iter_result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // plan/07 §3.2-1: 메시지 종류마다 큐 전체를 잠그고 훑던 78회 `take_messages` 대신,
            // 우선 통로(중지 · 승인/질문 응답)를 먼저 비우고 일반 통로를 한 통씩 꺼내 한 번의
            // `match` 로 나눈다. 일반 메시지 하나를 처리할 때마다 그사이 들어온 우선 메시지를 먼저 본다.
            handle_priority_ipc(&ctx_w, &proxy_w, ipc_inbox.take_priority());
            // 직전 턴이 끝나고 대기열에 명령이 남아 있으면 자동으로 다음 명령을 꺼내 실행한다.
            if !engine_is_generating(&ctx_w) {
                if let Some(next_item) = pop_front_pending_item(&ctx_w.pending_queue) {
                    dispatch_prompt_now(&ctx_w, &proxy_w, &next_item.text, Some(&next_item.id), "queue");
                    sync_pending_queue_ui(&ctx_w, &proxy_w);
                }
            }
            let mut batch = IpcBatch::default();
            while let Some(m) = ipc_inbox.next_normal() {
                handle_normal_ipc(&mut ctx_w, &proxy_w, m, &mut batch);
                flush_notices(&proxy_w);
                handle_priority_ipc(&ctx_w, &proxy_w, ipc_inbox.take_priority());
            }
            // 뒤에서 도는 일(A2A 서버 맞추기 · 에이전트 저장)이 남긴 안내는 다음 요청을 기다리지 않고 보인다.
            page_ready |= batch.ready;
            if page_ready {
                flush_notices(&proxy_w);
            }
            // 잡혀 있던 대화 파일을 놓았으면 지난 대화를 그린다. 이 반복은 200ms 마다 돈다 — 기다릴 동안 파일을 읽지 않는다.
            let unread = ctx_w.shown.lock().unwrap_or_else(|e| e.into_inner()).is_unread();
            if unread && !redraw_must_wait(&ctx_w) {
                reload_if_changed_elsewhere(&ctx_w, &proxy_w);
            }
            // 실행 · 전환으로 잊은 화면의 대화를 쉬는 때 다시 적는다.
            if !engine_is_generating(&ctx_w) {
                note_shown_if_unknown(&ctx_w);
            }
            // 이 프로세스가 직접 읽은 저장 파일(신뢰 규칙·API 키·되돌리기)의 문제는 stderr 로는 보이지 않는다 (49차 BUG-042).
            for msg in connect_engine::storage::take_damage_notices() {
                let _ = eval_message(&proxy_w, &notice(&msg, &tr!("저장 파일", "Saved data"), "warning"));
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
            }));
            if let Err(panic_payload) = __ipc_iter_result {
                let msg = panic_payload
                    .downcast_ref::<&str>()
                    .map(|s| s.to_string())
                    .or_else(|| panic_payload.downcast_ref::<String>().cloned())
                    .unwrap_or_else(|| "unknown panic".to_string());
                eprintln!("[connect-desktop] IPC worker iteration panicked (recovered, thread kept alive): {msg}");
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    });

    // D-3: 작업 폴더 변경 감시 스레드 → 탐색기 자동 갱신 + 열려 있는 파일 외부 변경 알림.
    // plan/07 §3.3: 1.5초 무한 스냅샷 폴링 대신 OS 파일 이벤트가 올 때만 300ms 디바운스 뒤 한 번 본다.
    {
        let ws_shared = ctx.workspace_shared.clone();
        let cfg_watch = ctx.config_file.clone();
        let proxy_watch = proxy.clone();
        thread::spawn(move || {
            let never_stop = Arc::new(AtomicBool::new(false));
            workspace_ops::run_workspace_watcher(ws_shared, never_stop, |workspace, modified_files| {
                // 변경 알림은 `git` 을 부르는 목록 갱신보다 먼저 — 늦게 도착하면 그사이 저장한 내용보다
                // 낡은 시각이 와서 "외부 변경" 으로 보인다.
                if !modified_files.is_empty() {
                    let _ = eval_call(
                        &proxy_watch,
                        "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.notifyExternalFileChange",
                        &Value::Array(modified_files),
                    );
                }
                let view = workspace_tree_view(&cfg_watch, workspace);
                let _ = eval_call(
                    &proxy_watch,
                    "window.__connectDesktop && window.__connectDesktop.updateWorkspaceTree",
                    &view,
                );
            });
        });
    }
}

/// 화면에 먼저 실행하는 스크립트: 시작 값 + 데스크톱 덧씌움 3개.
fn page_init_script(ctx: &Ctx) -> String {
    // 공용 화면(`i18n:get` 응답) · 오버레이 · 엔진 문구가 같은 로캘을 쓰도록 맨 앞에서 고정한다.
    let locale_prelude = format!("window.__connectLocale = \"{}\";\n", ui_locale(&ctx.config_file));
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
    format!(
        "{locale_prelude}{ver_prelude}{ws_prelude}{mode_prelude}{}\n{}\n{}",
        include_str!("overlay.js"),
        include_str!("overlay_enhancements.js"),
        include_str!("overlay_agent_manager.js")
    )
}

/// 화면이 보낸 메시지를 받는 쪽 — 창의 IPC 처리기와 IDE 브리지의 stdin 이 함께 쓴다.
struct PageInbox {
    ipc: IpcQueue,
    ipc_wake: Arc<(Mutex<bool>, std::sync::Condvar)>,
    unsaved: Arc<Mutex<Vec<String>>>,
    unsaved_windows: Arc<Mutex<Vec<String>>>,
    workspace_shared: Arc<Mutex<String>>,
    proxy: tao::event_loop::EventLoopProxy<Cmd>,
}

impl PageInbox {
    fn new(ctx: &Ctx, proxy: tao::event_loop::EventLoopProxy<Cmd>) -> Self {
        PageInbox {
            ipc: ctx.ipc.clone(),
            ipc_wake: ctx.ipc_wake.clone(),
            unsaved: ctx.unsaved.clone(),
            unsaved_windows: ctx.unsaved_windows.clone(),
            workspace_shared: ctx.workspace_shared.clone(),
            proxy,
        }
    }

    /// 창을 다루는 몇 가지는 여기서 바로 처리하고, 나머지는 워커 통로에 넣는다.
    fn accept(&self, v: Value) {
        // 클립보드 복사는 200ms 워커 폴링을 기다리지 않고 UI 스레드에서 즉시 OS 클립보드에 기록한다.
        if v["type"] == "desktop:copyText" {
            if let Some(text) = v["text"].as_str() {
                let _ = write_text_to_clipboard(text);
            }
            return;
        }
        // 창 닫기는 이 값을 바로 읽는다 — 워커 순서를 기다리지 않는다.
        if v["type"] == "desktop:unsaved" {
            let names = |key: &str| v[key].as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from).collect::<Vec<_>>();
            *self.unsaved.lock().unwrap_or_else(|e| e.into_inner()) = names("files");
            *self.unsaved_windows.lock().unwrap_or_else(|e| e.into_inner()) = names("windows");
            return;
        }
        // 화면이 누른 링크를 가로채 보낸다 — 이동을 시도했다가 취소하면 요청은 이미 나간다.
        if v["type"] == "desktop:openLink" {
            if let Some(url) = v["url"].as_str().filter(|url| is_web_link(url) && !is_app_page(url)) {
                let _ = self.proxy.send_event(Cmd::OpenLink(url.to_string()));
            }
            return;
        }
        // 입력 초안 — UI 스레드에서는 기록 스레드로 넘기기만 한다(300ms 디바운스, plan/07 §3.2-3).
        // SEC-L02: WebView 가 보낸 workspace 문자열은 무시하고 호스트가 소유한 현재 작업공간을 쓰며 크기를 제한한다.
        if v["type"] == "desktop:draft" {
            const MAX_DRAFT_BYTES: usize = 256 * 1024;
            let ws_auth = self
                .workspace_shared
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default();
            // Y-07: 폴더를 옮긴 직후 화면이 앞 폴더의 마지막 글을 적어 보내면(`useDraft`) 호스트는 이미 새 폴더라
            // 새 폴더의 초안 파일을 앞 폴더의 글로 덮어썼다 — 화면이 적은 폴더가 현재 폴더와 다르면 버린다.
            if !draft_belongs_to_workspace(v["workspace"].as_str(), &ws_auth) {
                return;
            }
            let raw_text = v["text"].as_str().unwrap_or("");
            let capped = if raw_text.len() > MAX_DRAFT_BYTES {
                let mut end = MAX_DRAFT_BYTES;
                while end > 0 && !raw_text.is_char_boundary(end) {
                    end -= 1;
                }
                &raw_text[..end]
            } else {
                raw_text
            };
            queue_input_draft(&ws_auth, capped);
            return;
        }
        // 새로 연 화면에는 편집기가 없다.
        if v["type"] == "ready" {
            self.unsaved.lock().unwrap_or_else(|e| e.into_inner()).clear();
            self.unsaved_windows.lock().unwrap_or_else(|e| e.into_inner()).clear();
        }
        self.ipc.push(v);
        wake_worker(&self.ipc_wake);
    }
}

fn run_desktop(ctx: &Ctx, ipc_inbox: IpcInbox) {
    let mut builder = EventLoopBuilder::<Cmd>::with_user_event();
    #[cfg(target_os = "windows")]
    {
        use tao::platform::windows::EventLoopBuilderExtWindows;
        builder.with_msg_hook(close_forward::hook(ctx.window_hwnd.clone()));
    }
    let event_loop: EventLoop<Cmd> = builder.build();
    let (init_w, init_h) = *ctx.window_size.lock().unwrap_or_else(|e| e.into_inner());
    let init_pos = *ctx.window_position.lock().unwrap_or_else(|e| e.into_inner());
    let window_icon = tao::window::Icon::from_rgba(
        include_bytes!("../assets/icon_64x64.rgba").to_vec(),
        64,
        64,
    )
    .ok();
    let mut window_builder = WindowBuilder::new()
        // 어느 폴더에서 일하는지 창 제목에 보인다 (화면 안에는 표시할 자리가 없다).
        .with_title(format!("Connect Code — {}", ctx.workspace))
        .with_window_icon(window_icon)
        .with_inner_size(Size::Logical(LogicalSize::new(init_w.max(720) as f64, init_h.max(520) as f64)))
        .with_min_inner_size(Size::Logical(LogicalSize::new(720.0, 520.0)))
        .with_resizable(true)
        .with_visible(true);
    // 전체점검 QA item11: 저장된 위치가 있으면 그 자리에 연다 — 없으면(최초 실행 등) OS 기본 배치.
    // Y-06: 최소화 센티넬이거나 지금 연결된 모니터 밖(보조 모니터를 뗀 경우 등)이면 OS 기본 배치로 연다.
    if let Some((x, y)) = init_pos.filter(|&(x, y)| !is_minimized_sentinel(x, y)) {
        let monitors: Vec<(f64, f64, f64, f64)> = event_loop
            .available_monitors()
            .map(|m| {
                let sf = m.scale_factor();
                let p = m.position().to_logical::<f64>(sf);
                let s = m.size().to_logical::<f64>(sf);
                (p.x, p.y, s.width, s.height)
            })
            .collect();
        if position_on_a_monitor(x, y, &monitors) {
            window_builder = window_builder.with_position(tao::dpi::Position::Logical(
                tao::dpi::LogicalPosition::new(x as f64, y as f64),
            ));
        }
    }
    let window = Arc::new(window_builder.build(&event_loop).expect("window creation failed"));
    #[cfg(target_os = "windows")]
    {
        use tao::platform::windows::WindowExtWindows;
        *ctx.window_hwnd.lock().unwrap_or_else(|e| e.into_inner()) = window.hwnd();
        close_forward::spawn_ime_overlay_guard(ctx.window_hwnd.clone());
    }

    // Phase 4-1: 원본 웹뷰 자산 사용 — 인라인 재구현 폐기, `page_html()` 이
    // 원본 main.js · main.css · formatter.js · messaging.js 를 인라인 치환해 준다.
    // Desktop 은 `asset_base` 없이(= `/`) 사용한다 — VS Code 호스트만 nonce/URI 를 채운다.
    let html = connect_engine::webview::page_html(&None).expect("webview page html failed");

    let proxy = event_loop.create_proxy();

    let window_for_loop = window.clone();
    let init_script = page_init_script(ctx);
    let html_bytes = Arc::new(html.into_bytes());
    // 만들기에 실패하면 다시 시도하므로 매번 새로 조립한다.
    let build_webview = || {
    let html_bytes = html_bytes.clone();
    let proxy_nav = proxy.clone();
    let proxy_popup = proxy.clone();
    let page = PageInbox::new(ctx, proxy.clone());
    webview_options::builder()
        // Desktop 전용 덧씌움 — 공용 화면 자산은 고치지 않고 overlay.js + overlay_enhancements.js + overlay_agent_manager.js 를 순차 주입한다.
        // BUG-015: about:blank(load_html) 대신 커스텀 origin 으로 서빙해 F5 새로고침 시 ready 를 안정적으로 재실행한다.
        // SEC-L02: 릴리스 빌드에서는 WebView DevTools 를 명시적으로 비활성화한다.
        .with_devtools(cfg!(debug_assertions))
        .with_clipboard(true)
        .with_initialization_script(&init_script)
        .with_custom_protocol("connectcode".into(), move |_id, _req| {
            wry::http::Response::builder()
                .status(200)
                .header("Content-Type", "text/html; charset=utf-8")
                .body(std::borrow::Cow::Owned((*html_bytes).clone()))
                .unwrap()
        })
        .with_navigation_handler(move |url| {
            if is_app_page(&url) {
                return true;
            }
            if is_web_link(&url) {
                let _ = proxy_nav.send_event(Cmd::OpenLink(url));
            }
            false
        })
        .with_new_window_req_handler(move |url, _| {
            if is_web_link(&url) && !is_app_page(&url) {
                let _ = proxy_popup.send_event(Cmd::OpenLink(url));
            }
            wry::NewWindowResponse::Deny
        })
        .with_ipc_handler(move |req: Request<String>| {
            // 이동 차단과 별개의 두 번째 문: 앱 화면이 아닌 곳에서 온 말은 듣지 않는다.
            if !is_app_page(&req.uri().to_string()) {
                return;
            }
            if let Ok(v) = serde_json::from_str::<Value>(req.body()) {
                page.accept(v);
            }
        })
        .with_url("connectcode://localhost/")
        .build(&*window)
    };
    // 방금 닫은 창의 WebView2 프로세스가 정리되는 동안에는 만들기가 실패한다 — 말없이 꺼지지 않고
    // 기다렸다 다시 시도한다 (BUG-006).
    let gpu = gpu_acceleration(&ctx.config_file);
    let mut attempt = 0;
    let mut mismatched = 0;
    let webview = loop {
        webview_options::use_gpu(webview_options::for_attempt(gpu, mismatched));
        match build_webview() {
            Ok(webview) => break webview,
            Err(error) => {
                attempt += 1;
                mismatched += u32::from(webview_options::other_options_in_use(&error));
                eprintln!("webview creation failed (attempt {attempt}): {error}");
                if attempt >= WEBVIEW_ATTEMPTS {
                    let text = tr!("화면(WebView2)을 만들지 못했습니다.\n방금 닫은 창이 아직 정리 중이면 잠시 뒤 다시 실행하세요. 계속 실패하면 Microsoft Edge WebView2 런타임을 확인하세요.\n\n{error}", "Could not create the window content (WebView2).\nIf a window you just closed is still shutting down, start the app again in a moment. If it keeps failing, check the Microsoft Edge WebView2 Runtime.\n\n{error}");
                    const ERROR_ICON: u32 = 0x10;
                    message_box(*ctx.window_hwnd.lock().unwrap_or_else(|e| e.into_inner()), &text, ERROR_ICON);
                    std::process::exit(1);
                }
                thread::sleep(Duration::from_millis(300));
            }
        }
    };
    // 순서가 중요하다(49차 BUG-001): 브라우저 프로세스가 생긴 뒤에 작업에 들어가고, 프로세스를 띄우는 스레드는 그 뒤에 켠다.
    let _job_guard = attach_kill_on_close_job();
    start_host_threads(ctx, &proxy, ipc_inbox);
    let engine_on_exit = ctx.engine.clone();
    let busy_on_exit = ctx.engine_busy.clone();
    let ws_on_exit = ctx.workspace_shared.clone();
    let turn_on_close = ctx.turn_start.clone();
    let cfg_on_exit = ctx.config_file.clone();
    let size_on_loop = ctx.window_size.clone();
    let position_on_loop = ctx.window_position.clone();
    let local_a2a_on_exit = ctx.local_a2a.clone();
    let mcp_on_exit = ctx.mcp_host.clone();
    let unsaved_on_close = ctx.unsaved.clone();
    let windows_on_close = ctx.unsaved_windows.clone();
    let hwnd_on_close = ctx.window_hwnd.clone();
    // plan/41 Q-10: 닫기 확인 창은 이벤트 루프 밖 스레드에서 띄운다 — 모달 창이 떠 있는 동안에도 엔진 출력(`Cmd::Eval`)이 화면에 계속 반영된다.
    let proxy_for_close = proxy.clone();

    // 접혀 있으면 접기 전 모습 — 접힌 크기·위치는 저장하지 않는다.
    let mut unfolded: Option<Unfolded> = None;

    // 덧씌움 창의 이벤트를 본 창의 것으로 다루지 않는다.
    let main_window_id = window_for_loop.id();
    let mut _mark_window: Option<mark_overlay::MarkOverlay> = None;
    let mut marks_generation = 0u64;
    let proxy_for_marks = proxy.clone();

    // D-06: ControlFlow::Wait — 유휴 상태에서는 CPU 사용하지 않음.
    event_loop.run(move |event, el, cf| {
        *cf = ControlFlow::Wait;
        match event {
            Event::UserEvent(Cmd::Eval(js, reply)) => {
                let _ = webview.evaluate_script_with_callback(&js, move |r| {
                    let _ = reply.send(r);
                });
            }
            Event::UserEvent(Cmd::EvalFireAndForget(js)) => {
                let _ = webview.evaluate_script(&js);
            }
            Event::UserEvent(Cmd::SetTitle(title)) => {
                window_for_loop.set_title(&title);
            }
            Event::UserEvent(Cmd::OpenLink(url)) => {
                static LINK_DIALOG_OPEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
                if !LINK_DIALOG_OPEN.swap(true, std::sync::atomic::Ordering::SeqCst) {
                    let owner = *hwnd_on_close.lock().unwrap_or_else(|e| e.into_inner());
                    let proxy_link = proxy_for_marks.clone();
                    thread::spawn(move || {
                        struct Reset;
                        impl Drop for Reset {
                            fn drop(&mut self) {
                                LINK_DIALOG_OPEN.store(false, std::sync::atomic::Ordering::SeqCst);
                            }
                        }
                        let reset = Reset;
                        let open = confirm_dialog(owner, &link_question(&url));
                        // 여는 것이 오래 걸려도 다음 링크는 누를 수 있게 먼저 푼다.
                        drop(reset);
                        if open && !open_in_browser(&url) {
                            let message = tr!("링크를 열지 못했습니다. 주소를 복사해 브라우저에 붙여 넣어 주세요.\n\n{url}", "Could not open the link. Copy the address into your browser.\n\n{url}");
                            let _ = eval_message(&proxy_link, &notice(&message, &tr!("링크", "Link"), "warning"));
                        }
                    });
                }
            }
            Event::UserEvent(Cmd::DesktopFold(fold)) => {
                let changed = match (fold, unfolded.is_some()) {
                    (true, false) => {
                        unfolded = fold_window(&window_for_loop);
                        unfolded.is_some()
                    }
                    (false, true) => {
                        if let Some(saved) = unfolded.take() {
                            unfold_window(&window_for_loop, saved);
                        }
                        true
                    }
                    _ => false,
                };
                if changed {
                    let _ = webview.evaluate_script(&format!(
                        "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.setCompact({fold})"
                    ));
                }
            }
            Event::UserEvent(Cmd::DesktopMarks(payload)) => {
                marks_generation += 1;
                // 옛 창을 먼저 닫는다.
                _mark_window = None;
                if let Some(payload) = payload {
                    let lifetime = mark_overlay::lifetime(&payload);
                    _mark_window = mark_overlay::MarkOverlay::show(el, &payload);
                    if _mark_window.is_some() {
                        let (proxy, generation) = (proxy_for_marks.clone(), marks_generation);
                        thread::spawn(move || {
                            thread::sleep(lifetime);
                            let _ = proxy.send_event(Cmd::DesktopMarksExpired(generation));
                        });
                    } else if mark_overlay::has_marks(&payload) {
                        // 모델은 보였다고 알고 있다 — 사용자에게는 안 보인다고 알린다. 답을 기다리는 호출이라 창 스레드 밖에서 보낸다.
                        let proxy = proxy_for_marks.clone();
                        thread::spawn(move || {
                            let text = tr!("AI 가 화면에 그린 표시를 띄우지 못했습니다.", "The marks the AI drew on the screen could not be shown.");
                            let _ = eval_message(&proxy, &notice(&text, &tr!("화면 표시", "Screen marks"), "warning"));
                        });
                    }
                }
            }
            Event::UserEvent(Cmd::DesktopMarksExpired(generation)) => {
                if generation == marks_generation {
                    _mark_window = None;
                }
            }
            Event::UserEvent(Cmd::Exit) => {
                // 디바운스 중인 마지막 입력 초안을 잃지 않는다 (plan/07 §3.2-3).
                flush_input_drafts();
                if let Some(host) = mcp_on_exit.get() {
                    host.shutdown();
                }
                shutdown_on_exit_fast(
                    &size_on_loop,
                    &position_on_loop,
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
            Event::WindowEvent { window_id, event: WindowEvent::Resized(new_size), .. } if window_id == main_window_id && unfolded.is_none() => {
                let sf = window_for_loop.scale_factor();
                if let Some((lw, lh)) = physical_to_logical_window_size(new_size.width, new_size.height, sf) {
                    *size_on_loop.lock().unwrap_or_else(|e| e.into_inner()) = (lw, lh);
                }
            }
            // 전체점검 QA item11: 창 위치 변경 추적 — Resized 와 같은 이유로 논리 픽셀로 저장한다.
            // 이 핸들러가 없어 창 크기만 기억하고 위치는 매번 OS 기본 배치로 열리던 결함.
            Event::WindowEvent { window_id, event: WindowEvent::Moved(new_pos), .. } if window_id == main_window_id && unfolded.is_none() => {
                let sf = window_for_loop.scale_factor();
                let logical: tao::dpi::LogicalPosition<f64> = new_pos.to_logical(sf);
                let (x, y) = (logical.x.round() as i32, logical.y.round() as i32);
                // Y-06: 최소화하면서 생기는 화면 밖 좌표는 저장하지 않는다 — 마지막 정상 위치를 남긴다.
                if !window_for_loop.is_minimized() && !is_minimized_sentinel(x, y) {
                    *position_on_loop.lock().unwrap_or_else(|e| e.into_inner()) = Some((x, y));
                }
            }
            // D-04 / BUG-006 / BUG-012: 창 닫기 처리 — UI 스레드 블로킹(mutex/child.wait) 없이 즉시 종료.
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => {
                let mut files = unsaved_on_close.lock().unwrap_or_else(|e| e.into_inner()).clone();
                files.extend(windows_on_close.lock().unwrap_or_else(|e| e.into_inner()).iter().cloned());
                let mut questions: Vec<String> = Vec::new();
                if !files.is_empty() {
                    questions.push(tr!("저장하지 않은 내용이 있습니다:\n{}\n\n저장하지 않고 종료할까요?", "Some changes are not saved:\n{}\n\nQuit without saving?", unsaved_list(&files)));
                }
                // 작업이 도는 중이면 한 번 묻는다 — 대화는 남지만 진행 중이던 실행은 끊긴다 (35차 QA 개선).
                let workspace = ws_on_exit.try_lock().map(|ws| ws.clone()).unwrap_or_default();
                let left = || agent_folders_note(&workspace, &turn_on_close);
                if close_needs_run_confirmation(busy_on_exit.load(Ordering::SeqCst), engine_is_running(&engine_on_exit)) {
                    questions.push(tr!(
                        "작업이 실행 중입니다. 지금 종료하면 진행 중인 작업이 중단됩니다 (대화 내용은 보존됩니다).{}\n\n종료할까요?",
                        "A task is still running. Quitting now stops it (the conversation is kept).{}\n\nQuit?",
                        left()
                    ));
                } else if !workspace.is_empty() && has_background_work(&workspace, &engine_on_exit) {
                    questions.push(tr!(
                        "하위 에이전트가 뒤에서 작업하고 있습니다. 지금 종료하면 그 작업이 중단됩니다.{}\n\n종료할까요?",
                        "A sub-agent is still working in the background. Quitting now stops it.{}\n\nQuit?",
                        left()
                    ));
                }
                if !questions.is_empty() {
                    static CLOSE_DIALOG_OPEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
                    // 이미 확인 창이 떠 있으면 같은 요청이 겹쳐 창이 쌓이지 않게 한다.
                    if !CLOSE_DIALOG_OPEN.swap(true, std::sync::atomic::Ordering::SeqCst) {
                        let owner = *hwnd_on_close.lock().unwrap_or_else(|e| e.into_inner());
                        let proxy = proxy_for_close.clone();
                        thread::spawn(move || {
                            let all_yes = questions.iter().all(|q| confirm_dialog(owner, q));
                            CLOSE_DIALOG_OPEN.store(false, std::sync::atomic::Ordering::SeqCst);
                            if all_yes {
                                let _ = proxy.send_event(Cmd::Exit);
                            }
                        });
                    }
                    return;
                }
                // 디바운스 중인 마지막 입력 초안을 잃지 않는다 (plan/07 §3.2-3).
                flush_input_drafts();
                if let Some(host) = mcp_on_exit.get() {
                    host.shutdown();
                }
                shutdown_on_exit_fast(
                    &size_on_loop,
                    &position_on_loop,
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

/// 파일 탐색기 작업(새 파일 · 새 폴더 · 이름 변경 · 삭제)의 결과 — 채팅 기록에 경고 카드를 쌓지 않고, 입력 창이 열려 있으면 그 안에, 아니면 잠깐 뜨는 안내로 보인다 (35차 QA 개선).
fn explorer_op_result(proxy: &tao::event_loop::EventLoopProxy<Cmd>, op: &str, result: Result<String, String>) {
    let payload = match result {
        Ok(message) => serde_json::json!({ "op": op, "ok": true, "message": message }),
        Err(message) => serde_json::json!({ "op": op, "ok": false, "message": message }),
    };
    let _ = eval_call(
        proxy,
        "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.onExplorerOpResult",
        &payload,
    );
}

/// 창을 닫을 때 "실행 중이다" 를 확인받아야 하는가.
fn close_needs_run_confirmation(busy: bool, engine_running: bool) -> bool {
    busy && engine_running
}

fn remove_pending_items(
    queue: &Arc<Mutex<Vec<PendingQueueItem>>>,
    target_id: Option<&str>,
) -> Vec<PendingQueueItem> {
    let mut q = queue.lock().unwrap_or_else(|e| e.into_inner());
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
    let mut q = queue.lock().unwrap_or_else(|e| e.into_inner());
    let idx = q.iter().position(|i| i.id == target_id)?;
    Some(q.remove(idx))
}

fn pop_front_pending_item(queue: &Arc<Mutex<Vec<PendingQueueItem>>>) -> Option<PendingQueueItem> {
    let mut q = queue.lock().unwrap_or_else(|e| e.into_inner());
    if q.is_empty() {
        None
    } else {
        Some(q.remove(0))
    }
}

fn sync_pending_queue_ui(ctx: &Ctx, proxy: &tao::event_loop::EventLoopProxy<Cmd>) {
    let view: Vec<Value> = ctx
        .pending_queue
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .map(|it| serde_json::json!({ "id": it.id, "text": it.display_text, "mode": it.mode }))
        .collect();
    let busy = engine_is_generating(ctx);
    let queued = view.len() as u32;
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
    let _ = eval_call(
        proxy,
        "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.onPendingQueueUpdated",
        &Value::Array(view),
    );
}

/// 새로 열린 화면에 지난 대화 + 진행 중인 지시 + 이번 차례의 메시지를 순서대로 보낸다.
fn replay_live_turn(ctx: &Ctx, proxy: &tao::event_loop::EventLoopProxy<Cmd>) {
    let live = ctx.live_turn.lock().unwrap_or_else(|e| e.into_inner());
    let session_file = desktop_session_file(&ctx.workspace);
    let shown = connect_engine::session::active_display_messages(&session_file);
    let prompt = ctx.latest_prompt.lock().unwrap_or_else(|e| e.into_inner()).clone();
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

/// 내장 터미널의 명령 하나 — 한 번에 하나씩, 앞 명령이 끝난 위치에서.
fn run_terminal(ctx: &Ctx, proxy: &tao::event_loop::EventLoopProxy<Cmd>, command: String) {
    let workspace = ctx.workspace.clone();
    let (stop, directory) = {
        let mut state = ctx.terminal.lock().unwrap_or_else(|e| e.into_inner());
        if state.running.is_some() {
            // 조용히 무시하면 입력이 사라진 것처럼 보인다 — 이미 실행 중임을 알린다.
            drop(state);
            let _ = eval_message(
                proxy,
                &notice(
                    &tr!("터미널에서 아직 이전 명령이 실행 중입니다. 끝난 뒤 다시 실행하거나 중지하세요.", "The terminal is still running the previous command. Run again after it finishes, or stop it."),
                    &tr!("터미널", "Terminal"),
                    "warning",
                ),
            );
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        state.running = Some(stop.clone());
        let directory = state
            .directory
            .as_ref()
            .filter(|(ws, dir)| *ws == workspace && std::path::Path::new(dir).is_dir())
            .map_or_else(|| workspace.clone(), |(_, dir)| dir.clone());
        (stop, directory)
    };
    let ctx = ctx.clone();
    let proxy = proxy.clone();
    thread::spawn(move || {
        let mut result = workspace_ops::run_terminal_command(&directory, &command, TERMINAL_LIMIT_SECS, &stop);
        {
            let mut state = ctx.terminal.lock().unwrap_or_else(|e| e.into_inner());
            state.running = None;
            if let Some(dir) = result["cwd"].as_str() {
                state.directory = Some((workspace.clone(), dir.to_string()));
            }
        }
        result["limitSecs"] = Value::from(TERMINAL_LIMIT_SECS);
        let _ = eval_call(
            &proxy,
            "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.onTerminalResult",
            &result,
        );
        spawn_workspace_tree(&ctx, &proxy);
    });
}

const TERMINAL_LIMIT_SECS: u64 = 60;

fn dispatch_prompt_now(
    ctx: &Ctx,
    proxy: &tao::event_loop::EventLoopProxy<Cmd>,
    text: &str,
    prompt_id: Option<&str>,
    mode: &str,
) {
    if workspace_blocked(&ctx.workspace) {
        workspace_blocked_notice(proxy);
        let _ = eval_message(proxy, &serde_json::json!({ "type": "focusInput", "restoreText": text }));
        let _ = eval_message(proxy, &serde_json::json!({ "type": "queue", "running": false, "queued": 0, "driveEnded": true }));
        return;
    }
    if !std::path::Path::new(&ctx.workspace).is_dir() {
        // 엔진은 없는 작업 폴더를 새로 만든다 — 보내지 않는다 (BUG-010).
        let reason = tr!("작업 폴더가 없어져 실행하지 않았습니다: {}\n폴더를 되돌리거나 다른 폴더를 지정하세요.", "Not run: the work folder no longer exists: {}\nRestore it or choose another folder.", ctx.workspace);
        let _ = eval_message(proxy, &notice(&reason, &tr!("작업 폴더를 찾을 수 없음", "Work folder not found"), "warning"));
        let _ = eval_message(proxy, &serde_json::json!({ "type": "focusInput", "restoreText": text, "notice": reason }));
        let _ = eval_message(proxy, &serde_json::json!({ "type": "queue", "running": false, "queued": 0, "driveEnded": true }));
        return;
    }
    // 49차 BUG-029 · 110: 화면에 보이는 대화에 이어지게, 그사이 바뀌었으면 먼저 다시 그린다.
    reload_if_changed_elsewhere(ctx, proxy);
    ctx.shown.lock().unwrap_or_else(|e| e.into_inner()).forget();
    // BUG-110: 이 턴의 regenerationId를 "스트림이 끝나는 순간"이 아니라 "지시를 내보내는 바로 이
    // 순간"에, 그 턴 자신의 안정적인 id로 정한다 — id가 없는 보통의 "보내기"도 하나 만들어 쓴다.
    let prompt_id_owned = prompt_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("p-{}", uuid::Uuid::new_v4().simple()));
    *ctx.latest_prompt.lock().unwrap_or_else(|e| e.into_inner()) = text.to_string();
    *ctx.current_prompt_id.lock().unwrap_or_else(|e| e.into_inner()) = prompt_id_owned.clone();
    if !changes_state_again(text) {
        ctx.regen_prompts.lock().unwrap_or_else(|e| e.into_inner()).insert(prompt_id_owned.clone(), text.to_string());
    }
    ctx.live_turn.lock().unwrap_or_else(|e| e.into_inner()).clear();
    save_pending_draft(&ctx.workspace, text);
    let mut start = TurnStart::of(&ctx.workspace, &desktop_session_file(&ctx.workspace));
    let background = has_background_work(&ctx.workspace, &ctx.engine);
    {
        let mut last = ctx.turn_start.lock().unwrap_or_else(|e| e.into_inner());
        if background && last.agents_since.is_some() {
            start.agents_since = last.agents_since;
        }
        *last = start;
    }
    let control_file = desktop_control_file(&ctx.workspace)
        .to_string_lossy()
        .into_owned();
    let alive = engine_is_running(&ctx.engine);
    ctx.engine_busy.store(true, Ordering::SeqCst);
    let queued = ctx.pending_queue.lock().unwrap_or_else(|e| e.into_inner()).len() as u32;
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
            Some(&prompt_id_owned),
        )
        .is_ok();
        wrote && engine_is_running(&ctx.engine)
    } else {
        false
    };
    if !sent_to_daemon {
        if let Some(child) = start_engine(ctx, proxy, text, Some(&prompt_id_owned)) {
            *ctx.engine.lock().unwrap_or_else(|e| e.into_inner()) = Some(child);
        } else {
            ctx.engine_busy.store(false, Ordering::SeqCst);
            let _ = eval_message(
                proxy,
                &serde_json::json!({
                    "type": "error",
                    "message": tr!("엔진 실행에 실패했습니다. 입력창에 프롬프트를 복원했습니다.", "The engine failed to run. Your prompt was restored to the input box."),
                }),
            );
            let _ = eval_message(
                proxy,
                &serde_json::json!({
                    "type": "focusInput",
                    "restoreText": text,
                    "notice": tr!("엔진 실행 실패 — 입력 복원됨", "Engine run failed — input restored"),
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
    let was_busy = ctx.engine_busy.swap(false, Ordering::SeqCst);
    let mut killed_pid = None;
    if let Some(mut c) = ctx.engine.lock().unwrap_or_else(|e| e.into_inner()).take() {
        killed_pid = Some(c.id());
        connect_engine::tools::kill_process_tree(c.id());
        let _ = c.kill();
        // 죽은 뒤에야 그 프로세스의 흔적을 복구할 수 있다.
        let _ = c.wait();
    }
    // BUG-111: 지금 막 강제 종료했다 — 다음에 새로 띄우는 엔진이 자기 시작 시점에 이 흔적을 "진짜 비정상
    // 종료"문구로 복구해 버리기 전에, 우리가 먼저 "사용자가 중지했다" 로 남긴다.
    if was_busy {
        record_interrupted_turn(ctx, true);
        if let Some(pid) = killed_pid {
            close_killed_run(&ctx.workspace, pid);
        }
    }
    // DT-03: 끊긴 실행의 화면 제어(Esc 감시 · 캡처 제외)를 남기지 않는다 — 옛 읽기 스레드는 세대가 달라 풀지 않는다.
    clear_after_engine_exit(ctx, proxy);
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
    files: Vec<Value>,
    mode: &str,
    prompt_id: Option<String>,
) {
    match mode {
        "inject" => {
            let control_file = desktop_control_file(&ctx.workspace);
            // D-6(QA 3차): 쓰기에 실패하면 입력이 그대로 사라졌다 — 알리고 입력창에 되돌린다.
            if let Err(e) = connect_engine::control::write_prompt_with_id(
                &control_file,
                assembled_text,
                "inject",
                prompt_id.as_deref(),
            ) {
                for msg in inject_failure_messages(display_text, &e.to_string()) {
                    let _ = eval_message(proxy, &msg);
                }
                if !files.is_empty() {
                    let _ = eval_message(proxy, &serde_json::json!({ "type": "focusInput", "restoreFiles": files }));
                }
            }
        }
        "abort-redirect" => {
            interrupt_and_run_now(ctx, proxy, assembled_text, prompt_id.as_deref());
        }
        _ => {
            let id = prompt_id.unwrap_or_else(|| format!("p-dt-{}", uuid::Uuid::new_v4().simple()));
            ctx.pending_queue.lock().unwrap_or_else(|e| e.into_inner()).push(PendingQueueItem {
                id,
                text: assembled_text.to_string(),
                display_text: display_text.to_string(),
                mode: "queue".to_string(),
                files,
            });
            sync_pending_queue_ui(ctx, proxy);
        }
    }
}

/// 지시를 보내기 직전의 세션 파일 — `record_interrupted_turn` 이 그 뒤로 이번 지시가 적혔는지 가른다.
#[derive(Clone, Default)]
struct TurnStart {
    /// 지시를 보낸 시각. 앞 지시가 뒤에서 돌리는 하위 에이전트가 있으면 그 지시의 것 — 중지하면 함께 끝난다.
    agents_since: Option<std::time::SystemTime>,
    /// 그때 이미 있던 위임 작업.
    agent_tasks: std::collections::HashSet<String>,
    stamp: Option<connect_engine::storage::FileStamp>,
    /// 대화에 있던 사용자 글의 수.
    prompts: usize,
}

impl TurnStart {
    fn of(workspace: &str, session_file: &std::path::Path) -> Self {
        TurnStart {
            agents_since: Some(std::time::SystemTime::now()),
            agent_tasks: connect_engine::tools::agent_task_ids(std::path::Path::new(workspace)),
            stamp: connect_engine::storage::file_stamp(session_file),
            prompts: connect_engine::session::active_display_messages(session_file).iter().filter(|m| m["role"] == "user").count(),
        }
    }

    /// 보낸 뒤로 더해진 사용자 글(`shown` = 지금의 대화)에 이번 지시가 있는가. 같은 폴더의 CLI 실행이 제 지시를 더했을 수
    /// 있으니 글자까지 본다 — 엔진이 다른 글로 적는 `/` 지시(`/goal` · 스킬 명령)만 글이 늘었는지로 본다.
    fn recorded(&self, shown: &[Value], prompt: &str) -> bool {
        let mut added = shown.iter().filter(|m| m["role"] == "user").skip(self.prompts);
        already_in_history(shown, prompt)
            || if prompt.trim_start().starts_with('/') {
                added.next().is_some()
            } else {
                added.any(|m| m["content"].as_str().is_some_and(|content| content.trim() == prompt.trim()))
            }
    }
}

/// 끝나지 못한 실행의 지시를 대화에 남긴다 — 확인 상자는 "대화 내용은 보존됩니다" 라고 약속한다. 엔진은 이미 죽어 있어야
/// 한다(그 흔적 파일부터 복구한다). `by_user` 는 사용자가 끊었는가(중지 · 바로 실행 · 폴더 전환) — 아니면 비정상 종료다.
fn record_interrupted_turn(ctx: &Ctx, by_user: bool) {
    use connect_engine::session;
    // 이 함수가 적는 글은 다른 곳에서 바뀐 것이 아니다 — 끝날 때 잊는다.
    struct ForgetOnDrop<'a>(&'a Mutex<live_turn::ShownConversation>);
    impl Drop for ForgetOnDrop<'_> {
        fn drop(&mut self) {
            self.0.lock().unwrap_or_else(|e| e.into_inner()).forget();
        }
    }
    let _forget = ForgetOnDrop(&ctx.shown);
    let sf = desktop_session_file(&ctx.workspace);
    // BUG-111: 사용자가 끊었으면 결과가 빠진 호출(즉시 취소되지 않는 MCP 호출 등)에 비정상 종료가 아니라 중지 문구를 남긴다.
    let recovered = if by_user { session::recover_interrupted_turns_after_user_stop(&sf) } else { session::recover_interrupted_turns(&sf) };
    if recovered > 0 {
        return;
    }
    // 흔적이 없으면 엔진이 지시를 적기 전이거나, 이미 이력에 저장한 뒤다. 저장했으면 다시 적지 않는다(답 없이 끝났으면
    // 닫기만 한다).
    let prompt = ctx.latest_prompt.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let start = ctx.turn_start.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if connect_engine::storage::file_stamp(&sf) != start.stamp {
        let closed = if by_user { session::close_unfinished_turn_after_user_stop(&sf) } else { session::close_unfinished_turn(&sf) };
        if closed || start.recorded(&session::active_display_messages(&sf), &prompt) {
            return;
        }
    }
    // 메모 명령은 실행됐을 때도 대화에 넣지 않는다 — 거절했을 키가 모델로 갈 수 있다.
    if !prompt.trim().is_empty() && !connect_engine::memory_commands::is_memory_command(&prompt) {
        let _ = connect_engine::session::append_aborted_turn(&sf, &prompt, "");
    }
}

/// 엔진 자식 프로세스가 `streamEnd` 를 한 번도 못 내고 죽었을 때(패닉 등 비정상 종료), 사용자가
/// 중지 버튼을 누른 것과 같은 방식으로 화면을 풀어 준다 — 그러지 않으면 "실행 중" 표시·입력창
/// 잠금이 영원히 안 풀린다(D-07, 2026-12-01 사용자 보고: "한글 에러가 나오면 작업이 멈춤").
/// 원문 오류는 이미 stderr 전달 스레드가 경고 카드로 보여 준다 — 여기서는 화면을 푸는 것과
/// 평문 안내만 더한다.
fn recover_from_unexpected_engine_exit(ctx: &Ctx, proxy: &tao::event_loop::EventLoopProxy<Cmd>) {
    // 사용자가 멈춘 것이 아니다 — 이력에 "사용자가 실행을 중지했습니다" 를 남기면 사실과 다르다 (35차 QA BUG-043).
    record_interrupted_turn(ctx, false);
    connect_engine::undo::UndoManager::mark_aborted_on_disk(
        std::path::Path::new(&ctx.workspace),
        &tr!("엔진이 예기치 않게 종료됨", "Engine exited unexpectedly"),
    );
    let notice = tr!(
        "엔진이 예기치 않게 종료되어 실행이 멈췄습니다. 위 오류 내용을 확인한 뒤 다시 시도해 주세요.",
        "The engine exited unexpectedly and the run stopped. Check the error above, then try again."
    );
    let _ = eval_message(
        proxy,
        &serde_json::json!({
            "type": "userMessage",
            "event": { "message": notice, "level": "error" },
        }),
    );
    let returned = remove_pending_items(&ctx.pending_queue, None);
    if !returned.is_empty() {
        let (restore_text, restored_ids, files) = returned_prompts(&returned);
        let _ = eval_message(
            proxy,
            &serde_json::json!({
                "type": "focusInput",
                "restoreText": restore_text,
                "restoredPromptIds": restored_ids,
                "restoreFiles": files,
            }),
        );
    }
    // 엔진과 함께 죽은 하위 에이전트의 작업이 어디 있는지도 알린다.
    let start = ctx.turn_start.lock().unwrap_or_else(|e| e.into_inner()).clone();
    tell_left_agent_work(ctx, proxy, start, true, None);
    sync_pending_queue_ui(ctx, proxy);
}

/// `start` 의 지시 뒤로 병합되지 않고 남은 하위 에이전트의 작업이 있는 곳을 알린다. `saved` 는 저장된 작업까지(엔진이
/// 스스로 알리지 못했을 때), `first` 는 그보다 먼저 보일 글.
fn tell_left_agent_work(ctx: &Ctx, proxy: &tao::event_loop::EventLoopProxy<Cmd>, mut start: TurnStart, saved: bool, first: Option<String>) {
    let workspace = std::path::Path::new(&ctx.workspace);
    let saved = saved.then(|| connect_engine::tools::unmerged_agent_work_notice(workspace, &mut start.agent_tasks)).flatten();
    let cut_off = start.agents_since.and_then(|since| connect_engine::tools::cut_off_agent_work_notice(workspace, since));
    for message in first.into_iter().chain(saved).chain(cut_off) {
        let _ = eval_message(proxy, &serde_json::json!({ "type": "userMessage", "event": { "message": message, "level": "warning" } }));
    }
}

fn stop_current_and_return_queue(ctx: &Ctx, proxy: &tao::event_loop::EventLoopProxy<Cmd>) {
    // 화면 제어 표시와 남은 카드 기억을 먼저 푼다 — 중지가 오래 걸려도 Esc 감시·캡처 제외가 남지 않는다.
    release_desktop_control(ctx, proxy);
    // R-02: 먼저 조종 파일로 abort 를 보내 엔진이 부분 응답 + `[중단됨]` 을 session.json 에 저장하고
    // streamEnd 를 내보낼 수 있게 최대 2000ms 기다린 뒤, 아직 살아 있거나 미저장일 때만 강제 종료한다.
    // 하위 에이전트가 일하는 중이면 하던 일을 브랜치에 저장해야 끝나므로 더 기다린다 — 끊으면 어디까지 했는지 알 수 없다.
    let saving = ctx.live_turn.lock().unwrap_or_else(|e| e.into_inner()).agents_at_work();
    // 앞 지시가 뒤에서 돌리던 하위 에이전트도 엔진과 함께 끝난다 — 말없이 사라지지 않게 알린다.
    let background = has_background_work(&ctx.workspace, &ctx.engine);
    let _ = write_abort(&ctx.workspace);
    let asked = std::time::Instant::now();
    let grace = Duration::from_millis(if saving { 15_000 } else { 2_000 });
    let mut told = !saving;
    while ctx.engine_busy.load(Ordering::SeqCst) && asked.elapsed() < grace {
        if !told && asked.elapsed() > Duration::from_millis(1_500) {
            told = true;
            let message = tr!("하위 에이전트가 하던 작업을 저장한 뒤 멈춥니다…", "Saving the sub-agents' work before stopping…");
            let _ = eval_message(proxy, &serde_json::json!({ "type": "userMessage", "event": { "message": message, "level": "info" } }));
        }
        let exited = ctx
            .engine
            .lock()
            .unwrap_or_else(|e| e.into_inner())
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
    let start = ctx.turn_start.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let mut killed_engine = None;
    if let Some(mut c) = ctx.engine.lock().unwrap_or_else(|e| e.into_inner()).take() {
        let exited = matches!(c.try_wait(), Ok(Some(_)));
        if !exited {
            killed_engine = Some(c.id());
            connect_engine::tools::kill_process_tree(c.id());
            let _ = c.kill();
            let _ = c.wait();
        }
    }
    clear_after_engine_exit(ctx, proxy);
    if still_busy {
        record_interrupted_turn(ctx, true);
        if let Some(pid) = killed_engine {
            close_killed_run(&ctx.workspace, pid);
            connect_engine::undo::UndoManager::mark_aborted_on_disk(
                std::path::Path::new(&ctx.workspace),
                &tr!("데스크톱에서 중지됨", "Stopped from the desktop app"),
            );
        }
        // 끊긴 엔진은 끝을 알리지 못했다 — "중지됨" 카드와 남은 작업의 자리를 대신 알린다.
        if !ctx.live_turn.lock().unwrap_or_else(|e| e.into_inner()).shows_stopped() {
            let mut stopped = connect_engine::webview_protocol::make_error(&tr!("사용자가 실행을 중지했습니다.", "Run was stopped by the user."));
            stopped["stopReason"] = serde_json::json!("aborted");
            let _ = eval_message(proxy, &stopped);
        }
    }
    if still_busy || background {
        let ended = background.then(|| tr!("뒤에서 일하던 하위 에이전트도 함께 멈췄습니다.", "The sub-agents working in the background were stopped too."));
        // 스스로 멈춘 엔진은 저장한 작업을 이미 알렸다.
        tell_left_agent_work(ctx, proxy, start, still_busy, ended);
    }
    return_queued_to_input(ctx, proxy);
}

/// 대기 중인 명령을 비우고 입력칸으로 되돌린다(중지 · 비상 정지).
fn return_queued_to_input(ctx: &Ctx, proxy: &tao::event_loop::EventLoopProxy<Cmd>) {
    let returned = remove_pending_items(&ctx.pending_queue, None);
    if !returned.is_empty() {
        let (restore_text, restored_ids, files) = returned_prompts(&returned);
        let notice = tr!("실행을 멈췄습니다. 대기 중이던 명령 {}개를 입력칸으로 되돌렸습니다.", "Run stopped. {} queued command(s) were returned to the input box.",
            returned.len()
        );
        let _ = eval_message(
            proxy,
            &serde_json::json!({
                "type": "focusInput",
                "restoreText": restore_text,
                "restoredPromptIds": restored_ids,
                "restoreFiles": files,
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
        .arg(ui_locale(&ctx.config_file));
    if let Some(pid) = prompt_id.map(str::trim).filter(|s| !s.is_empty()) {
        cmd.arg("--prompt-id").arg(pid);
    }
    // MCP 서버는 앱이 띄워 두었다 — 엔진은 호출만 맡긴다.
    if let Some(host) = ctx.mcp_host.get() {
        cmd.arg("--host-mcp").arg(host.dir());
    }
    // plan_skydive: 데스크톱 입력의 승인 카드·포커스 복원·Esc 중지는 이 호스트가 맡는다. 호스트 창도 엔진에게는 자기 창이다.
    cmd.env(connect_engine::desktop::HOST_ENV, "1")
        .env(connect_engine::desktop::HOST_PID_ENV, std::process::id().to_string());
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

    *ctx.latest_prompt.lock().unwrap_or_else(|e| e.into_inner()) = prompt.to_string();

    if let Some(stdout) = child.stdout.take() {
        let proxy = proxy.clone();
        let ctx_for_tree = ctx.clone();
        let my_epoch = ctx.stop_epoch.load(Ordering::SeqCst);
        thread::spawn(move || {
            // plan/07 §3.1: 읽기는 별도 스레드가 하고, 이 스레드는 16ms 묶음의 마감 시각까지만 기다린다 —
            // 새 줄이 없어도 모아 둔 조각을 제때 보낸다.
            let (line_tx, line_rx) = mpsc::channel::<String>();
            thread::spawn(move || {
                for line in std::io::BufReader::new(stdout).lines() {
                    let Ok(line) = line else { break };
                    if line_tx.send(line).is_err() {
                        break;
                    }
                }
            });
            let mut batch = StreamBatch::default();
            let mut folding = false;
            loop {
                let next = match batch.deadline() {
                    Some(deadline) => line_rx.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now())),
                    None => line_rx.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected),
                };
                // 중지된 엔진의 남은 출력은 화면에 보내지 않는다 (BUG-025) — 모아 둔 조각도 버린다.
                if ctx_for_tree.stop_epoch.load(Ordering::SeqCst) != my_epoch {
                    break;
                }
                let line = match next {
                    Ok(line) => Ok(line),
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        flush_stream_batch(&mut batch, &ctx_for_tree.live_turn, &proxy);
                        continue;
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        flush_stream_batch(&mut batch, &ctx_for_tree.live_turn, &proxy);
                        Err(())
                    }
                };
                match line {
                    Ok(l) => {
                        // plan_skydive: 데스크톱 입력 카드의 대상 창 기억, 화면 제어 표시(캡처 제외·Esc 중지) 켜고 끄기.
                        ctx_for_tree.desktop_ctl.remember_from_line(&l);
                        if let Some(change) = desktop_control::marks_after(&l) {
                            let _ = proxy.send_event(Cmd::DesktopMarks(change));
                        }
                        if let Some(fold) = desktop_control::fold_after(&l, &mut folding) {
                            let _ = proxy.send_event(Cmd::DesktopFold(fold));
                        }
                        if let Some(active) = desktop_control::parse_session(&l) {
                            let hwnd = *ctx_for_tree.window_hwnd.lock().unwrap_or_else(|e| e.into_inner());
                            let (stop_ctx, stop_proxy) = (ctx_for_tree.clone(), Mutex::new(proxy.clone()));
                            ctx_for_tree.desktop_ctl.set_session(
                                active,
                                hwnd,
                                Arc::new(move || {
                                    let proxy = stop_proxy.lock().unwrap_or_else(|e| e.into_inner()).clone();
                                    let _ = eval_message(&proxy, &serde_json::json!({ "type": "desktopEmergencyStop" }));
                                    stop_current_and_return_queue(&stop_ctx, &proxy);
                                }),
                            );
                        }
                        // P4-4: 엔진이 스스로 비상 정지를 알렸으면 대기 중인 명령을 입력칸으로 되돌린다 — 뒤따르는
                        // `streamEnd` 가 다음 명령을 보내기 **전에**(이 스레드가 순서대로 처리한다).
                        if desktop_control::is_emergency_stop(&l) && ctx_for_tree.stop_epoch.load(Ordering::SeqCst) == my_epoch {
                            return_queued_to_input(&ctx_for_tree, &proxy);
                        }
                        let ev_type = if l.contains("\"streamEnd\"")
                            || l.contains("\"streamStart\"")
                            || l.contains("\"permissionRequest\"")
                            || l.contains("\"userQuestion\"")
                        {
                            stream_event_type(&l)
                        } else {
                            None
                        };
                        let is_stream_end = ev_type.as_deref() == Some("streamEnd");
                        let edge = turn_edge(ev_type.as_deref(), &l);
                        if edge == Some(TurnEdge::Start) {
                            apply_turn_edge(&ctx_for_tree, TurnEdge::Start);
                        }
                        // 49차 BUG-071: 실패한 실행 — 서버가 사라졌는지 바로 확인해 연결 표시를 맞춘다.
                        if is_request_failure(&l) {
                            let (check_ctx, check_proxy) = (ctx_for_tree.clone(), proxy.clone());
                            thread::spawn(move || check_connection(&check_ctx, &check_proxy));
                        }
                        let needs_attention = edge == Some(TurnEdge::End)
                            || matches!(ev_type.as_deref(), Some("permissionRequest" | "userQuestion"));
                        // BUG-008·110: regenerationId는 이 턴 자신의 안정적인 id(`current_prompt_id`,
                        // `dispatch_prompt_now`가 디스패치 순간 정하고 `regen_prompts`에도 그때 이미
                        // 적어 뒀다) 그대로 쓴다 — `streamEnd`마다 새로 뽑지 않는다. 자동 이어쓰기로
                        // 같은 턴이 `streamEnd`를 여러 번 내도 매번 같은 id라 화면이 버튼을 다시
                        // 만들어도 드리프트가 생기지 않는다.
                        let augmented = if is_stream_end {
                            let regen_id = ctx_for_tree.current_prompt_id.lock().unwrap_or_else(|e| e.into_inner()).clone();
                            // 등록하지 않은 지시(메모 저장 같은 명령)의 답에는 단추를 달지 않는다.
                            if ctx_for_tree.regen_prompts.lock().unwrap_or_else(|e| e.into_inner()).contains_key(&regen_id) {
                                augment_stream_message(&l, &regen_id)
                            } else {
                                l.clone()
                            }
                        } else {
                            l.clone()
                        };
                        // plan/07 §3.1: 글 · 생각 조각은 16ms(또는 64줄 / 16KB)씩 묶어 한 번에 보낸다.
                        // 예전에는 줄마다 UI 스레드 eval 을 걸고 끝날 때까지(최대 5초) 기다렸다.
                        if is_batchable_stream_line(&augmented) {
                            if batch.push(augmented) {
                                flush_stream_batch(&mut batch, &ctx_for_tree.live_turn, &proxy);
                            }
                            continue;
                        }
                        // 상태 · 제어 메시지는 모아 둔 조각을 먼저 보낸 뒤 지체 없이 보낸다(순서 유지).
                        flush_stream_batch(&mut batch, &ctx_for_tree.live_turn, &proxy);
                        {
                            // 기록과 전달 예약을 한 잠금 안에서 한다 (`QA14-04`) — 새로 연 화면의 재생과 겹치지 않게.
                            // 결과를 기다리지 않는다: 같은 이벤트 루프 큐라 뒤따르는 `eval_call` 보다 먼저 실행된다.
                            let mut live = ctx_for_tree.live_turn.lock().unwrap_or_else(|e| e.into_inner());
                            live.record(&augmented);
                            let _ = proxy.send_event(Cmd::EvalFireAndForget(on_message_js(&augmented)));
                        }
                        if is_stream_end {
                            clear_pending_draft(&ctx_for_tree.workspace);
                            // BUG-002: Undo/Redo 상태를 queue(driveEnded) 보다 먼저 갱신해 툴바 Undo 버튼 지연을 없앤다.
                            let _ = eval_call(
                                &proxy,
                                "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.updateUndoStatus",
                                &diff_undo::undo_status_view(&ctx_for_tree.workspace),
                            );
                            let edge = edge.unwrap_or(TurnEdge::End);
                            apply_turn_edge(&ctx_for_tree, edge);
                            let remaining = ctx_for_tree.pending_queue.lock().unwrap_or_else(|e| e.into_inner()).len() as u32;
                            let running = edge == TurnEdge::Continues || remaining > 0;
                            let _ = eval_message(
                                &proxy,
                                &serde_json::json!({
                                    "type": "queue",
                                    "running": running,
                                    "queued": remaining,
                                    "driveEnded": !running,
                                }),
                            );
                            spawn_workspace_tree(&ctx_for_tree, &proxy);
                        }
                        if needs_attention {
                            let hwnd = *ctx_for_tree.window_hwnd.lock().unwrap_or_else(|e| e.into_inner());
                            mcp_brain::flash_window_if_unfocused(hwnd);
                        }
                    }
                    Err(_) => break,
                }
            }
            // 엔진이 끝났다 — 켜 둔 화면 제어 표시를 남기지 않는다.
            // plan/43 R-07: 중지·전환으로 세대가 바뀐 낡은 읽기 스레드는 건드리지 않는다 — 그 사이 시작한 새 턴의
            // Esc 감시·캡처 제외를 풀어 버리기 때문이다(중지 경로가 이미 `end_session` 을 불렀다).
            if ctx_for_tree.stop_epoch.load(Ordering::SeqCst) == my_epoch {
                // 번호·표시·카드는 끝난 엔진의 것이라 더는 고를 수 없다.
                clear_after_engine_exit(&ctx_for_tree, &proxy);
            }
            // SH-01(코드감사 2026-12-01): 예전엔 `saw_stream_end` 가 "이 자식 프로세스가 사는 동안
            // 한 번이라도 streamEnd 를 봤는가" 였다 — 상주 데몬이라 1번째 턴만 성공하면 그 뒤로
            // 영구히 `true` 로 남아, 2번째 턴부터는 도중에 죽어도 전부 이 분기로 빠져
            // `recover_from_unexpected_engine_exit`(대기열 비우기 포함)를 건너뛰고 화면이 영구
            // `Running` 에 멈췄다(대기열이 있으면 BUG-001 재발). "지금" 진행 중인 턴이 정상
            // 종료했는지는 `engine_busy` 로 알 수 있다 — 매 턴의 `streamEnd` 가 L3639 에서 그
            // 자리에 `false` 로 끄므로, 루프가 끝난 이 시점에 아직 `true` 라면 streamEnd 없이
            // 죽은(=턴 도중 크래시) 것이다.
            // D-07/BUG-001(12차 QA, 2026-12-01): `engine_busy=false` + `wake_worker` 를 먼저 부르면
            // 대기열에 다음 프롬프트가 있는 상태에서 패닉 등으로 죽었을 때 워커가
            // `recover_from_unexpected_engine_exit`(대기열 비우기, L3371 `remove_pending_items`)
            // 보다 먼저 깨어나 그 프롬프트를 깨진 상태로 즉시 재실행해 버리고, 화면은 "실행 중"에
            // 다시 고착된다. 정상 종료·중지 버튼 경로는 그쪽에서 이미 큐를 비웠으므로 그대로
            // 깨워도 안전하지만, 비정상 종료 경로만은 큐를 먼저 비운 뒤에 깨운다.
            let was_mid_turn = ctx_for_tree.engine_busy.load(Ordering::SeqCst);
            if !was_mid_turn {
                ctx_for_tree.engine_busy.store(false, Ordering::SeqCst);
                wake_worker(&ctx_for_tree.ipc_wake);
                return;
            }
            if ctx_for_tree.stop_epoch.load(Ordering::SeqCst) != my_epoch {
                // 중지 버튼이 만든 경로 — 그쪽이 이미 큐를 비우고 화면을 풀었다.
                ctx_for_tree.engine_busy.store(false, Ordering::SeqCst);
                wake_worker(&ctx_for_tree.ipc_wake);
                return;
            }
            // SH-01(코드감사 2026-12-01): `recover_from_unexpected_engine_exit` 가 패닉하면 예전엔
            // 이 플래그를 끄는 다음 줄까지 못 가 영구 `true` 로 남아 `engine_is_generating` 이
            // 영원히 "생성 중"을 보고해 디스패치 게이트가 다시는 안 열렸다 — Drop 가드로
            // 패닉 중 unwind 때도 반드시 꺼지게 한다. 정상 경로에서는 `sync_pending_queue_ui`
            // 호출 전에 명시적으로 `drop`해 순서(끈 뒤에 동기화)는 그대로 유지한다.
            struct ClearRecoveringOnDrop<'a>(&'a Arc<AtomicBool>);
            impl Drop for ClearRecoveringOnDrop<'_> {
                fn drop(&mut self) {
                    self.0.store(false, Ordering::SeqCst);
                }
            }
            ctx_for_tree.engine_crash_recovering.store(true, Ordering::SeqCst);
            let recovering_guard = ClearRecoveringOnDrop(&ctx_for_tree.engine_crash_recovering);
            recover_from_unexpected_engine_exit(&ctx_for_tree, &proxy);
            ctx_for_tree.engine_busy.store(false, Ordering::SeqCst);
            drop(recovering_guard);
            // 12차 QA 재검증(2026-12-01): `recover_from_unexpected_engine_exit` 안의
            // `sync_pending_queue_ui` 는 큐를 비운 뒤에도 `engine_crash_recovering` 이 아직
            // `true`인 동안 호출돼 "queue" 이벤트의 `running` 이 그대로 `true`로 나갔다 —
            // 화면의 중지 버튼(`is-visible`)이 그 값으로만 풀리므로, 다음 프롬프트는 실제로
            // 보낼 수 있었지만(디스패치 게이트는 이미 열림) 화면은 계속 "실행 중"처럼
            // 보였다. 두 플래그를 다 끈 뒤 한 번 더 보내 화면을 실제 상태와 맞춘다.
            sync_pending_queue_ui(&ctx_for_tree, &proxy);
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
                let (text, level) = engine_stderr_notice(&l);
                let msg = connect_engine::webview_protocol::make_user_message(
                    "", &text, &tr!("엔진", "Engine"), level,
                );
                let _ = eval_message(&proxy, &msg);
            }
        });
    }
    Some(child)
}

/// 같은 되돌리기 경고가 짧은 간격으로 또 왔는가. 버튼을 빠르게 누르면 상태가 화면에 닿기 전의
/// 클릭마다 "되돌릴 것이 없습니다" 카드가 쌓였다 (37차 QA BUG-1210-005). 성공 안내는 거르지 않는다.
fn repeated_undo_warning(message: &str, now: std::time::Instant) -> bool {
    static LAST: Mutex<Option<(String, std::time::Instant)>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let repeated = matches!(&*last, Some((m, at)) if m == message && now.duration_since(*at) < std::time::Duration::from_secs(3));
    *last = Some((message.to_string(), now));
    repeated
}

/// 엔진 stderr 한 줄을 화면 카드의 글과 단계로. 첫 응답 대기 안내는 고장이 아니라 진행 상황이다 —
/// 경고 카드로 보이면 정상적으로 느린 답도 고장으로 읽혔다 (37차 QA BUG-1210-007).
fn engine_stderr_notice(line: &str) -> (String, &'static str) {
    if line.starts_with(connect_engine::provider::WAITING_NOTICE_PREFIX) || line.starts_with(connect_engine::provider::WAITING_NOTICE_PREFIX_EN) {
        let text = line.strip_prefix("connect-engine: ").unwrap_or(line).to_string();
        return (text, "info");
    }
    (line.to_string(), "warning")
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

/// 엔진이 쓸 실행 모드 — 설정 파일에 없으면 환경 변수·`.env` 의 값, 그것도 없거나 모르는 값이면 `run`.
fn configured_mode(config_file: &str) -> String {
    // 엔진이 읽는 규칙(`RunMode::from_str` — 공백·대소문자 허용)과 같아야 화면 표시와 실제 모드가 어긋나지 않는다.
    read_config_json(config_file)["mode"]
        .as_str()
        .and_then(|m| m.parse::<connect_engine::config::RunMode>().ok())
        .or_else(|| Some(connect_engine::config::Settings::load_silent(&Some(config_file.into())).ok()?.mode))
        .map(|m| m.as_str())
        .unwrap_or("run")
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
        Ok(_) => Some(tr!("config.json 최상위는 JSON 객체여야 합니다.", "The top level of config.json must be a JSON object.")),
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
/// 보내지 않은 입력의 보관 위치 — 이 작업 폴더의 세션 파일 옆.
fn input_draft_path(workspace: &str) -> std::path::PathBuf {
    desktop_session_file(workspace).with_file_name("input-draft.txt")
}

/// 빈 글이면 지운다. 브라우저 저장소는 창을 빠르게 닫으면 디스크에 남지 않는다 (BUG-018).
fn save_input_draft(workspace: &str, text: &str) {
    if workspace.trim().is_empty() {
        return;
    }
    let path = input_draft_path(workspace);
    if text.trim().is_empty() {
        let _ = std::fs::remove_file(path);
        return;
    }
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, text);
}

/// 입력 초안 기록기에 보내는 일 (plan/07 §3.2-3).
enum DraftCmd {
    /// `(작업 폴더, 글)` — 같은 폴더의 앞선 글은 덮어쓴다.
    Save(String, String),
    /// 모아 둔 초안을 지금 적고 알린다 — 초안을 읽기 전 · 창을 닫기 전에 부른다.
    Flush(mpsc::Sender<()>),
}

/// 초안을 마지막 입력 뒤 이만큼 조용해지면 적는다.
const DRAFT_DEBOUNCE: Duration = Duration::from_millis(300);
/// 쉬지 않고 쳐도 이 간격으로는 적는다 — 프로세스가 강제로 끝나도 잃는 글을 줄인다.
const DRAFT_MAX_DELAY: Duration = Duration::from_secs(2);

/// 초안 기록 스레드 본체. 받은 초안은 폴더별 최신 글만 남기고, 디바운스가 끝나거나
/// `Flush` 를 받거나 보내는 쪽이 모두 사라지면 `write` 로 적는다.
fn run_draft_writer(
    rx: mpsc::Receiver<DraftCmd>,
    debounce: Duration,
    max_delay: Duration,
    mut write: impl FnMut(&str, &str),
) {
    let mut pending: HashMap<String, String> = HashMap::new();
    let mut first_pending_at: Option<std::time::Instant> = None;
    let mut write_all = |pending: &mut HashMap<String, String>| {
        for (workspace, text) in pending.drain() {
            write(&workspace, &text);
        }
    };
    loop {
        let received = if pending.is_empty() {
            rx.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected)
        } else {
            let waited = first_pending_at.map(|t| t.elapsed()).unwrap_or_default();
            rx.recv_timeout(debounce.min(max_delay.saturating_sub(waited)))
        };
        match received {
            Ok(DraftCmd::Save(workspace, text)) => {
                if pending.is_empty() {
                    first_pending_at = Some(std::time::Instant::now());
                }
                pending.insert(workspace, text);
            }
            Ok(DraftCmd::Flush(done)) => {
                write_all(&mut pending);
                let _ = done.send(());
            }
            Err(mpsc::RecvTimeoutError::Timeout) => write_all(&mut pending),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                write_all(&mut pending);
                return;
            }
        }
    }
}

/// 초안 기록 스레드로 가는 통로 — 처음 쓸 때 스레드를 띄운다.
fn draft_writer() -> &'static mpsc::Sender<DraftCmd> {
    static WRITER: OnceLock<mpsc::Sender<DraftCmd>> = OnceLock::new();
    WRITER.get_or_init(|| {
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || run_draft_writer(rx, DRAFT_DEBOUNCE, DRAFT_MAX_DELAY, save_input_draft));
        tx
    })
}

/// `desktop:draft` — WebView2 UI 스레드에서 부른다. 디스크는 만지지 않고 통로에 넣기만 한다
/// (plan/07 §3.2-3: 타이핑할 때마다 `create_dir_all` + `fs::write` 가 UI 스레드를 막았다).
fn queue_input_draft(workspace: &str, text: &str) {
    if draft_writer().send(DraftCmd::Save(workspace.to_string(), text.to_string())).is_err() {
        // 기록 스레드가 없으면(있을 수 없지만) 글을 잃지 않게 바로 적는다.
        save_input_draft(workspace, text);
    }
}

/// 모아 둔 초안을 지금 적는다 — 초안 파일을 읽기 전, 창을 닫기 전에 부른다.
fn flush_input_drafts() {
    let (done_tx, done_rx) = mpsc::channel();
    if draft_writer().send(DraftCmd::Flush(done_tx)).is_ok() {
        let _ = done_rx.recv_timeout(Duration::from_secs(2));
    }
}

/// 화면에 이 폴더의 초안을 돌려준다. 화면은 이후의 입력을 이 폴더의 것으로 보낸다.
fn send_input_draft(workspace: &str, proxy: &tao::event_loop::EventLoopProxy<Cmd>) {
    flush_input_drafts();
    let text = std::fs::read_to_string(input_draft_path(workspace)).unwrap_or_default();
    let _ = eval_call(
        proxy,
        "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.useDraft",
        &serde_json::json!({ "workspace": workspace, "text": text }),
    );
}

fn restored_messages(workspace: &str) -> Vec<Value> {
    let session_file = desktop_session_file(workspace);
    connect_engine::session::recover_interrupted_turns(&session_file);
    connect_engine::session::active_display_messages(&session_file)
}

/// 방금 화면을 저장된 대화로 다시 그렸다.
fn note_shown(ctx: &Ctx) {
    ctx.shown.lock().unwrap_or_else(|e| e.into_inner()).redrawn();
    note_shown_if_unknown(ctx);
}

fn note_shown_if_unknown(ctx: &Ctx) {
    let mut shown = ctx.shown.lock().unwrap_or_else(|e| e.into_inner());
    // 잠금 안에서 본다 — 차례가 그 뒤에 열리면 `apply_turn_edge` 가 지운다.
    if shown.is_unknown() && !engine_is_generating(ctx) {
        shown.remember_if_unknown(&desktop_session_file(&ctx.workspace));
    }
}

/// 다른 프로그램이 대화 파일을 잡고 있어 지난 대화를 그리지 못했으면 알리고, 놓으면 다시 그리게 한다.
/// `held` 는 읽기 전에 본 것이다 — 읽는 사이에 놓았으면 화면은 비어 있는데 파일은 읽힌다.
fn tell_unread_conversation(ctx: &Ctx, proxy: &tao::event_loop::EventLoopProxy<Cmd>, held: bool) {
    let file = desktop_session_file(&ctx.workspace);
    if !held && !connect_engine::session::is_held_now(&file) {
        return;
    }
    ctx.shown.lock().unwrap_or_else(|e| e.into_inner()).mark_unread();
    let _ = eval_message(
        proxy,
        &notice(
            &tr!(
                "다른 프로그램(백업 · 백신 등)이 대화 기록 파일을 잡고 있어 지난 대화를 불러오지 못했습니다. 놓는 대로 불러옵니다.",
                "Another program (a backup or antivirus, for example) is holding the conversation file, so the last chat could not be loaded. It will be loaded as soon as the file is free."
            ),
            &tr!("대화 기록", "Conversation"),
            "warning",
        ),
    );
    let wake = ctx.ipc_wake.clone();
    thread::spawn(move || {
        // 끝내 놓지 않아도 창을 다시 누르면(`desktop:focused`) 또 확인한다.
        for _ in 0..1_200 {
            if !connect_engine::session::is_held_now(&file) {
                break;
            }
            thread::sleep(Duration::from_millis(500));
        }
        wake_worker(&wake);
    });
}

/// 머리글의 대화 제목 — 대화가 없으면 빈 글(앱 이름으로 돌아간다).
fn session_title_message(workspace: &str) -> Value {
    let title = connect_engine::session::active_conversation_title(&desktop_session_file(workspace)).unwrap_or_default();
    serde_json::json!({ "type": "sessionTitle", "title": title })
}

/// 엔진이 낸 차례의 시작과 끝.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TurnEdge {
    Start,
    /// `streamEnd` 이지만 같은 실행이 이어진다("지금 반영" 등).
    Continues,
    End,
}

fn turn_edge(event_type: Option<&str>, line: &str) -> Option<TurnEdge> {
    match event_type {
        Some("streamStart") => Some(TurnEdge::Start),
        Some("streamEnd") => {
            let continues = serde_json::from_str::<Value>(line).is_ok_and(|v| v["continues"] == true);
            Some(if continues { TurnEdge::Continues } else { TurnEdge::End })
        }
        _ => None,
    }
}

/// `streamStart` 부터 진짜 끝까지는 "생성 중" 이다 — 그 사이 친 지시는 대기열로 가고, 대화를 다시 읽지 않는다.
fn apply_turn_edge(ctx: &Ctx, edge: TurnEdge) {
    ctx.engine_busy.store(edge != TurnEdge::End, Ordering::SeqCst);
    // 차례 중에 적어 둔 것은 저장이 끝난 파일과 다를 수 있다 — 쉴 때 다시 적는다.
    ctx.shown.lock().unwrap_or_else(|e| e.into_inner()).forget();
    if edge == TurnEdge::End {
        wake_worker(&ctx.ipc_wake);
    }
}

/// 뒤에서 도는 작업 때문에 엔진을 끝내지 못했는데 저장을 기다리는 답이 있다 — 지금 다시 그리면 그 답이 화면에서 사라진다.
/// 엔진이 저장하거나 끝나면 그린다.
fn redraw_must_wait(ctx: &Ctx) -> bool {
    connect_engine::session::has_kept_turn(&desktop_session_file(&ctx.workspace)) && has_background_work(&ctx.workspace, &ctx.engine)
}

/// 49차 BUG-029 · 110: 다른 창 · 명령줄이 이 대화를 바꿨으면 저장된 것을 다시 그린다 — 지시는 저장된 대화에 이어진다.
/// 실행 중이거나 다른 창이 폴더를 잡고 있으면 그대로 둔다(`workspace_blocked` 는 잠금이 풀렸으면 잡는다).
fn reload_if_changed_elsewhere(ctx: &Ctx, proxy: &tao::event_loop::EventLoopProxy<Cmd>) {
    let elsewhere = check_shown(ctx);
    // 저장을 기다리는 답이 있으면 파일에는 아직 없다 — 바뀌었다고 그대로 다시 그리면 화면에서 그 답이 사라진다.
    let kept = connect_engine::session::has_kept_turn(&desktop_session_file(&ctx.workspace));
    let why = match elsewhere {
        live_turn::Elsewhere::Same => return,
        // 깨진 파일은 다른 창이 바꾼 것이 아니다 — 알리고 화면은 그대로 둔다.
        live_turn::Elsewhere::Damaged(message) => {
            let _ = eval_message(proxy, &corrupt_session_notice(&message));
            return;
        }
        live_turn::Elsewhere::Changed if !kept => tr!(
            "다른 창이나 명령줄에서 대화가 바뀌어 저장된 내용을 다시 불러왔습니다.",
            "The conversation was changed in another window or on the command line, so it was reloaded."
        ),
        live_turn::Elsewhere::Changed | live_turn::Elsewhere::Readable => {
            // 잡혀 있는 동안 받은 답은 엔진이 따로 적어 두었다. 엔진을 끝내야 그것까지 읽는다.
            retire_idle_engine(ctx);
            connect_engine::session::recover_interrupted_turns(&desktop_session_file(&ctx.workspace));
            if redraw_must_wait(ctx) {
                ctx.shown.lock().unwrap_or_else(|e| e.into_inner()).mark_unread();
                return;
            }
            tr!("대화 기록 파일을 읽을 수 있게 되어 지난 대화를 불러왔습니다.", "The conversation file is free again, so the last chat was loaded.")
        }
    };
    // 안내는 화면이 다시 그린 대화와 아직 시작하지 않은 말풍선 사이에 넣는다 — 따로 보내면 답 아래에 붙는다.
    let mut message = make_restore_messages(&ctx.workspace, restored_messages(&ctx.workspace));
    message["notice"] = Value::String(why);
    let _ = eval_message(proxy, &message);
    let _ = eval_message(proxy, &session_title_message(&ctx.workspace));
    // 위에서 기다리던 답을 파일에 넣었으면 파일이 또 달라졌다 — 지금 그린 것이 그 내용이다.
    note_shown(ctx);
}

/// 차례가 열려 있는 동안(답 · 승인 · 질문 카드)이나 다른 창이 폴더를 잡고 있으면 보지 않는다.
fn check_shown(ctx: &Ctx) -> live_turn::Elsewhere {
    let mut shown = ctx.shown.lock().unwrap_or_else(|e| e.into_inner());
    if engine_is_generating(ctx) || workspace_blocked(&ctx.workspace) {
        return live_turn::Elsewhere::Same;
    }
    shown.changed_elsewhere(&desktop_session_file(&ctx.workspace))
}

/// 폴더를 옮길 때 맡아 둔 첨부를 그 폴더의 입력칸에 돌려준다.
fn return_held_files(ctx: &Ctx, proxy: &tao::event_loop::EventLoopProxy<Cmd>) {
    let files = ctx.held_files.lock().unwrap_or_else(|e| e.into_inner()).remove(&ctx.workspace);
    if let Some(files) = files {
        let _ = eval_message(proxy, &serde_json::json!({ "type": "focusInput", "restoreFiles": files }));
    }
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
        let _ = eval_message(proxy, &corrupt_session_notice(&msg));
    }
}

fn corrupt_session_notice(message: &str) -> Value {
    notice(message, &tr!("세션 복구", "Session recovery"), "warning")
}

/// 이 창이 연 작업 폴더의 잠금. 프로세스가 끝나면 OS 가 풀어 준다(강제 종료 포함).
static WORKSPACE_LOCK: Mutex<Option<std::fs::File>> = Mutex::new(None);

/// 작업 폴더 잠금을 잡는다. 다른 창이 이미 잡고 있으면 `false`. 잠금을 확인할 수 없으면(파일을
/// 못 여는 등) 경고하지 않도록 `true` 로 본다. 앞서 잡은 다른 폴더의 잠금은 놓는다.
fn claim_workspace_lock(session_file: &std::path::Path) -> bool {
    let mut held = WORKSPACE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    *held = None;
    let Some(dir) = session_file.parent() else { return true };
    if std::fs::create_dir_all(dir).is_err() {
        return true;
    }
    let file = match std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(dir.join("window.lock")) {
        Ok(f) => f,
        Err(_) => return true,
    };
    match file.try_lock() {
        Ok(()) => {
            *held = Some(file);
            true
        }
        Err(std::fs::TryLockError::WouldBlock) => false,
        Err(std::fs::TryLockError::Error(_)) => true,
    }
}

/// 이 창이 작업 폴더를 못 잡았다(다른 창이 먼저 열었다) — 대화·파일 변경이 막힌다. 먼저 연 창이 닫히면 풀린다.
static WORKSPACE_BLOCKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 이 창이 작업 폴더를 쓸 수 없는가. 막힌 상태면 잠금을 다시 잡아 본다 — 먼저 연 창이 닫혔으면 풀린다.
fn workspace_blocked(workspace: &str) -> bool {
    if !WORKSPACE_BLOCKED.load(Ordering::SeqCst) {
        return false;
    }
    if claim_workspace_lock(&desktop_session_file(workspace)) {
        WORKSPACE_BLOCKED.store(false, Ordering::SeqCst);
        return false;
    }
    true
}

/// 막힌 창에 보이는 안내.
fn workspace_blocked_notice(proxy: &tao::event_loop::EventLoopProxy<Cmd>) {
    let _ = eval_message(
        proxy,
        &notice(
            &tr!(
                "이 작업 폴더는 다른 Connect Code 창에서 이미 사용 중이라 이 창에서는 대화·파일 변경을 할 수 없습니다. 먼저 연 창을 쓰거나, 사이드바에서 다른 폴더를 선택하세요.",
                "This work folder is already in use in another Connect Code window, so chat and file changes are disabled here. Use the first window, or pick another folder in the sidebar."
            ),
            &tr!("작업 폴더 사용 중", "Work folder in use"),
            "warning",
        ),
    );
}

/// UI-02: 막힌 창이 거절한 요청 중 화면이 답을 기다리는 것의 실패 응답. `Some(함수)` 는 `eval_call`, `None` 은 `eval_message`.
/// 기다리는 것이 없는 요청(안내만으로 충분)은 `None`.
fn blocked_reply(m: &Value) -> Option<(Option<&'static str>, Value)> {
    let reason = tr!(
        "다른 Connect Code 창이 이 작업 폴더를 사용 중이라 하지 않았습니다.",
        "Not done: another Connect Code window is using this work folder."
    );
    let text = |key: &str| m[key].as_str().unwrap_or("");
    let explorer = |op: &str| {
        (
            Some("window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.onExplorerOpResult"),
            serde_json::json!({ "op": op, "ok": false, "message": reason.clone() }),
        )
    };
    Some(match m["type"].as_str()? {
        "desktop:saveFile" => (
            Some("window.__connectDesktop && window.__connectDesktop.fileSaved"),
            serde_json::json!({ "ok": false, "path": text("path"), "error": reason.clone() }),
        ),
        "desktop:runTerminalCmd" => (
            Some("window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.onTerminalResult"),
            serde_json::json!({ "ok": false, "command": text("command"), "error": reason.clone(), "exitCode": -1, "stdout": "", "stderr": "", "elapsedMs": 0 }),
        ),
        "desktop:createFile" => explorer("createFile"),
        "desktop:createDir" => explorer("createDir"),
        "desktop:renameEntry" => explorer("renameEntry"),
        "desktop:deleteEntry" => explorer("deleteEntry"),
        "renameSession" => (None, serde_json::json!({ "type": "sessionRenameFailed", "message": reason.clone() })),
        _ => return None,
    })
}

/// 37차 QA BUG-1210-002 · F-2: 같은 작업 폴더를 두 창(또는 IDE 와 데스크톱)에서 열면 대화 기록이 섞이고
/// 동시에 저장하면 갈라졌다. 나중에 연 창은 접근을 제한한다(`workspace_blocked`).
fn maybe_warn_shared_workspace(workspace: &str, proxy: &tao::event_loop::EventLoopProxy<Cmd>) {
    let free = claim_workspace_lock(&desktop_session_file(workspace));
    WORKSPACE_BLOCKED.store(!free, Ordering::SeqCst);
    if !free {
        workspace_blocked_notice(proxy);
    }
}

/// 창이 닫힐 때 엔진을 함께 끝낸다. 승인 대기 중인 엔진은 스스로 끝나지 않아
/// 창이 사라진 뒤에도 프로세스가 남았다 (QA BUG-008).
fn stop_engine(engine: &Arc<Mutex<Option<std::process::Child>>>) {
    if let Ok(mut guard) = engine.lock() {
        if let Some(mut child) = guard.take() {
            connect_engine::tools::kill_process_tree(child.id());
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// 글을 JS 문자열 리터럴로 — JSON 문자열 문법은 JS 문자열 문법의 부분집합이라 `serde_json` 한 번으로
/// 안전하게 감싼다 (plan/07 §3.1: `\` · `'` 를 손으로 두 번 훑어 바꾸던 이스케이프를 대신한다).
fn js_string_literal(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_string())
}

/// 엔진 · 호스트 메시지 한 줄(JSON 글)을 화면에 넣는 스크립트.
fn on_message_js(raw: &str) -> String {
    format!("window.__onMessage && window.__onMessage({})", js_string_literal(raw))
}

/// 여러 줄을 한 번에 넣는 스크립트 — `overlay.js` 의 `window.__onMessageBatch` 가 한 줄씩
/// `__onMessage` 로 넘긴다. 그 도우미가 아직 없는 화면(새로 읽는 중)에서도 같은 일을 하도록 대신 함수를 둔다.
fn on_message_batch_js(lines: &[String]) -> String {
    let items: Vec<String> = lines.iter().map(|l| js_string_literal(l)).collect();
    format!(
        "(window.__onMessageBatch || function (a) {{ for (var i = 0; i < a.length; i++) {{ if (window.__onMessage) window.__onMessage(a[i]); }} }})([{}])",
        items.join(",")
    )
}

/// 스트림 조각을 모으는 최대 시간 — 한 화면 프레임 (plan/07 §3.1).
const STREAM_BATCH_WINDOW: Duration = Duration::from_millis(16);
/// 이만큼 모이면 시간을 기다리지 않고 보낸다.
const STREAM_BATCH_MAX_ITEMS: usize = 64;
const STREAM_BATCH_MAX_BYTES: usize = 16 * 1024;

/// 엔진이 보낸 줄 중 묶어 보내도 되는 고빈도 조각 — 글(`streamChunk`)과 생각(`reasoningChunk`).
/// 그 밖의 줄(시작 · 끝 · 승인 카드 · 질문 · 오류 · 도구 · 상태)은 묶지 않고 바로 보낸다.
fn is_batchable_stream_line(line: &str) -> bool {
    if !(line.contains("\"streamChunk\"") || line.contains("\"reasoningChunk\"")) {
        return false;
    }
    serde_json::from_str::<Value>(line)
        .ok()
        .is_some_and(|v| matches!(v["type"].as_str(), Some("streamChunk" | "reasoningChunk")))
}

/// 아직 화면에 보내지 않은 스트림 조각들.
#[derive(Default)]
struct StreamBatch {
    lines: Vec<String>,
    bytes: usize,
    started: Option<std::time::Instant>,
}

impl StreamBatch {
    /// 조각을 더한다. 줄 수 · 크기 상한에 닿았으면 `true` — 바로 보낼 때다.
    fn push(&mut self, line: String) -> bool {
        if self.lines.is_empty() {
            self.started = Some(std::time::Instant::now());
        }
        self.bytes += line.len();
        self.lines.push(line);
        self.lines.len() >= STREAM_BATCH_MAX_ITEMS || self.bytes >= STREAM_BATCH_MAX_BYTES
    }

    /// 모아 둔 조각을 보내야 하는 시각. 비었으면 없다(다음 줄을 기한 없이 기다린다).
    fn deadline(&self) -> Option<std::time::Instant> {
        self.started.map(|t| t + STREAM_BATCH_WINDOW)
    }

    fn take(&mut self) -> Vec<String> {
        self.bytes = 0;
        self.started = None;
        std::mem::take(&mut self.lines)
    }
}

/// 모아 둔 조각을 `window.__onMessageBatch` 한 번으로 보낸다. 결과는 기다리지 않는다.
/// 진행 중 차례 기록(`live_turn`)도 보내는 순간에 같은 잠금 안에서 한다 — 새로 연 화면이
/// 재생한 조각을 이 묶음이 다시 그리지 않게 (`QA14-04` 와 같은 규칙).
fn flush_stream_batch(
    batch: &mut StreamBatch,
    live_turn: &Mutex<live_turn::LiveTurn>,
    proxy: &tao::event_loop::EventLoopProxy<Cmd>,
) {
    if batch.lines.is_empty() {
        return;
    }
    let lines = batch.take();
    let mut live = live_turn.lock().unwrap_or_else(|e| e.into_inner());
    for line in &lines {
        live.record(line);
    }
    let _ = proxy.send_event(Cmd::EvalFireAndForget(on_message_batch_js(&lines)));
}

/// 웹뷰에 메시지 한 통 전보.
fn eval_message(proxy: &tao::event_loop::EventLoopProxy<Cmd>, msg: &Value) -> std::io::Result<()> {
    let (tx, rx) = mpsc::channel();
    proxy
        .send_event(Cmd::Eval(on_message_js(&msg.to_string()), tx))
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
    cmd.arg("--session")
        .arg(&session_file)
        .arg("--cwd")
        .arg(workspace)
        .args(["--host-language", host_locale()]);
    let out = workspace_ops::run_command_with_timeout(&mut cmd, Duration::from_secs(15));
    match out {
        // 엔진은 화면 메시지를 한 줄에 하나씩 낸다 (`clearChat` · `restoreMessages` · `sessionList`).
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout)
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| {
                serde_json::from_str(l)
                    .unwrap_or_else(|_| notice(&tr!("세션 결과를 읽지 못했습니다.", "Could not read the session result."), &tr!("세션", "Session"), "warning"))
            })
            .collect(),
        Ok(o) => {
            let e = String::from_utf8_lossy(&o.stderr).trim().to_string();
            let e = if e.is_empty() { tr!("세션 명령이 실패했습니다.", "The session command failed.") } else { e };
            vec![notice(&e, &tr!("세션", "Session"), "warning")]
        }
        Err(e) => vec![notice(&tr!("엔진을 실행하지 못했습니다: {e}", "Could not run the engine: {e}"), &tr!("세션", "Session"), "warning")],
    }
}

fn session_list_message(session_file: &std::path::Path) -> Value {
    let list = connect_engine::session::list_conversations(session_file);
    serde_json::json!({ "type": "sessionList", "sessions": list, "renameSupported": true })
}

/// 대화를 지우거나 고정하지 못했다 — 대화 목록 창 안에 까닭을 보인다.
fn session_change_failed(session_file: &std::path::Path, e: &std::io::Error) -> Value {
    let why = connect_engine::session::held_reason(session_file, e)
        .unwrap_or_else(|| tr!("대화 파일에 쓰지 못했습니다: {e}", "The conversation file could not be written: {e}"));
    serde_json::json!({ "type": "sessionNotice", "message": why })
}

/// 화면 안내 한 줄 — 원본 `userMessage`.
fn notice(message: &str, title: &str, level: &str) -> Value {
    connect_engine::webview_protocol::make_user_message("", message, title, level)
}

/// 화면 문구를 보낸다. 설정을 읽지 못해도 기본 설정으로 보내 메뉴 이름이 남게 한다.
fn send_i18n(config_file: &str, proxy: &tao::event_loop::EventLoopProxy<Cmd>) {
    let settings = connect_engine::config::Settings::load(&Some(std::path::PathBuf::from(config_file)))
        .unwrap_or_default();
    let locale = ui_locale(config_file).to_string();
    let _ = eval_message(proxy, &desktop_i18n_message(&settings, &Some(locale)));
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

fn engine_is_running(engine: &EngineCell) -> bool {
    engine
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_mut()
        .map(|c| matches!(c.try_wait(), Ok(None)))
        .unwrap_or(false)
}

/// D-2: 상주 데몬이 현재 응답을 생성 중인지 여부 (유휴 대기 상태와 구분).
///
/// BUG-001(12차 QA): 프로세스가 죽으면 `engine_busy` 값과 무관하게 `engine_is_running` 이 바로
/// `false` 가 되어 "idle"로 보인다 — 비정상 종료 복구(대기열 비우기)가 끝나기 전에 이 틈으로
/// 큐의 다음 프롬프트가 디스패치되는 경쟁을 막기 위해 복구 중에는 무조건 "생성 중"으로 취급한다.
fn engine_is_generating(ctx: &Ctx) -> bool {
    ctx.engine_crash_recovering.load(Ordering::SeqCst)
        || (engine_is_running(&ctx.engine) && ctx.engine_busy.load(Ordering::SeqCst))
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

/// 이 창의 엔진이 뒤에서 돌리는 하위 에이전트가 있는가 — 엔진 프로세스 안에서 돌므로 엔진을 끄면 함께 사라진다.
fn has_background_work(workspace: &str, engine: &EngineCell) -> bool {
    let running = |child: &mut std::process::Child| matches!(child.try_wait(), Ok(None)).then(|| child.id());
    let pid = engine.lock().unwrap_or_else(|e| e.into_inner()).as_mut().and_then(running);
    pid.is_some_and(|pid| connect_engine::background::WorkerTaskStore::load(std::path::Path::new(workspace)).has_work_of(pid))
}

/// 대화를 바꾸고 화면을 다시 그린다. 바꾸지 못했으면(다른 프로그램이 파일을 잡고 있음 등) 화면의 대화는 그대로고, 읽지
/// 못했던 대화도 여전히 읽지 못한 것이다 — 놓으면 불러온다.
fn switch_conversation(ctx: &Ctx, proxy: &tao::event_loop::EventLoopProxy<Cmd>, action: &str, id: &str) {
    retire_idle_engine(ctx);
    clear_pending_draft(&ctx.workspace);
    let messages = run_session(&ctx.engine_bin, &ctx.workspace, action, id, false);
    if messages.iter().any(|m| matches!(m["type"].as_str(), Some("clearChat" | "restoreMessages"))) {
        for msg in &messages {
            let _ = eval_message(proxy, msg);
        }
        note_shown(ctx);
        return;
    }
    if connect_engine::session::is_held_now(&desktop_session_file(&ctx.workspace)) {
        let why = tr!(
            "다른 프로그램이 대화 기록 파일을 잡고 있어 대화를 바꾸지 못했습니다. 지금 대화는 그대로입니다. 잠시 뒤 다시 하세요.",
            "Another program is holding the conversation file, so the conversation was not changed. The current one is as it was. Try again in a moment."
        );
        let _ = eval_message(proxy, &notice(&why, &tr!("대화 기록", "Conversation"), "warning"));
        return;
    }
    for msg in &messages {
        let _ = eval_message(proxy, msg);
    }
}

/// 쉬는 엔진을 끝내 다음 지시가 바뀐 설정 · 대화로 새로 시작하게 한다. 뒤에서 도는 하위 에이전트가 있으면 그대로 둔다 —
/// 상주 엔진은 다음 지시를 받을 때 바뀐 설정 · 키 · 대화를 스스로 다시 읽는다.
fn retire_idle_engine(ctx: &Ctx) {
    if !has_background_work(&ctx.workspace, &ctx.engine) {
        shutdown_warm_engine(&ctx.workspace, &ctx.engine, &ctx.engine_busy);
    }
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

/// 내보내기 — 저장 위치를 사용자가 고른다(35차 QA 개선). 취소하면 아무것도 쓰지 않고, 창을 못 띄우면 내려받기 폴더에 저장한다.
fn export_chat_with_dialog(workspace: &str) -> Value {
    let title = tr!("내보내기", "Export");
    let messages = restored_messages(workspace);
    if messages.is_empty() {
        return notice(&tr!("내보낼 대화가 없습니다.", "There is no conversation to export."), &title, "info");
    }
    let name = format!("connect-chat-{}.md", connect_engine::session::epoch_secs());
    let result = match save_file_dialog(&export_dir(), &name, "Markdown (*.md)|*.md|All files (*.*)|*.*") {
        Ok(None) => return notice(&tr!("내보내기를 취소했습니다.", "Export canceled."), &title, "info"),
        Ok(Some(path)) => write_export_markdown(&messages, &path).map(|written| {
            connect_engine::user_changes::record_saved(std::path::Path::new(workspace), &written);
            Some(written)
        }),
        Err(()) => export_chat_to(&messages, &export_dir()),
    };
    match result {
        Ok(Some(path)) => notice(&tr!("대화를 내보냈습니다: {}", "Conversation exported: {}", path.display()), &title, "info"),
        Ok(None) => notice(&tr!("내보낼 대화가 없습니다.", "There is no conversation to export."), &title, "info"),
        Err(err) => notice(&tr!("대화를 내보내지 못했습니다: {err}", "Could not export the conversation: {err}"), &title, "warning"),
    }
}

fn export_chat_to(messages: &[Value], dir: &std::path::Path) -> std::io::Result<Option<std::path::PathBuf>> {
    if messages.is_empty() {
        return Ok(None);
    }
    let path = dir.join(format!("connect-chat-{}.md", connect_engine::session::epoch_secs()));
    std::fs::write(&path, export_markdown(messages))?;
    Ok(Some(path))
}

/// 대화를 Markdown 글로 만든다.
fn export_markdown(messages: &[Value]) -> String {
    let mut out = String::from(&tr!("# Connect Code 대화
", "# Connect Code conversation
"));
    for m in messages {
        let who = if m["role"] == "user" { &tr!("사용자", "User") } else { &tr!("어시스턴트", "Assistant") };
        out.push_str(&format!("
## {who}

{}
", m["content"].as_str().unwrap_or("")));
    }
    out
}

/// 사용자가 고른 경로에 대화를 쓴다.
fn write_export_markdown(messages: &[Value], path: &std::path::Path) -> std::io::Result<std::path::PathBuf> {
    std::fs::write(path, export_markdown(messages))?;
    Ok(path.to_path_buf())
}

/// K-5: 응답 완료 전 비정상/강제 종료 시 복원할 미완료 입력 임시 파일 경로.
fn pending_draft_path(workspace: &str) -> std::path::PathBuf {
    connect_engine::storage::path(std::path::Path::new(workspace), "pending_draft.json")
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
    // DL-12(코드감사 2026-12-02): 이 파일 자체가 "강제종료 복구용"인데 비원자적 쓰기면
    // 복구하려는 그 순간(강제종료)에 쓰다가 끊겨 JSON이 깨질 수 있다 — atomic_write 로 교체.
    let _ = connect_engine::storage::atomic_write(&path, payload.to_string().as_bytes());
}

/// K-5: 남은 미완료 입력을 1회 읽고 즉시 파일을 삭제한다(손상된 파일도 정리).
fn take_pending_draft(workspace: &str) -> Option<String> {
    if workspace.trim().is_empty() {
        return None;
    }
    let path = pending_draft_path(workspace);
    let raw = std::fs::read_to_string(&path).ok()?;
    let _ = std::fs::remove_file(&path);
    let v: Value = match serde_json::from_str(&raw) {
        Ok(v) => v,
        Err(_) => {
            // DL-12: 파싱 실패해도 조용히 버리지 않고 사본을 남긴다 — 이 파일은 강제종료
            // 복구용이라, 복구해야 할 원문을 경고 없이 날리면 사용자가 알 길이 없다.
            if !raw.trim().is_empty() {
                let ts = connect_engine::session::epoch_secs();
                let backup = path.with_extension(format!("corrupt-{ts}.bak"));
                let _ = std::fs::write(&backup, &raw);
            }
            return None;
        }
    };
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
/// D-7(QA 3차): `send_header` 는 엔진 `models` 를 불러 최대 20초 걸린다. IPC 워커가 직접 부르면
/// 그동안 중지 · 승인 응답 · 탐색기 같은 다른 지시가 전부 밀린다 — 백그라운드에서 돌린다
/// (`saveSettings` 의 기존 처리와 같은 방식).
fn spawn_send_header(ctx: &Ctx, proxy: &tao::event_loop::EventLoopProxy<Cmd>) {
    let ctx = ctx.clone();
    let proxy = proxy.clone();
    thread::spawn(move || {
        send_header(&ctx, &proxy);
    });
}

/// D-7(QA 3차): 프로필 저장 · 전환 뒤의 헤더 갱신과 프로필 창 다시 그리기를 백그라운드에서 한다.
/// 프로필 창은 서버 모델 목록이 필요해 `send_header` 를 기다려야 하므로 둘을 같은 스레드에 둔다.
fn spawn_profiles_refresh(ctx: &Ctx, proxy: &tao::event_loop::EventLoopProxy<Cmd>) {
    spawn_a2a_resync(ctx);
    let ctx = ctx.clone();
    let proxy = proxy.clone();
    thread::spawn(move || {
        let models = send_header(&ctx, &proxy);
        let mut pv = profiles_view(&ctx.config_file, &ctx.workspace);
        pv["availableModels"] = Value::Array(models.into_iter().map(Value::String).collect());
        // 그 사이에 창을 닫았으면 다시 열지 않는다.
        pv["onlyIfOpen"] = Value::Bool(true);
        let _ = eval_call(
            &proxy,
            "window.__connectDesktop && window.__connectDesktop.openProfiles",
            &pv,
        );
    });
}

/// D-1(QA 3차): 엔진을 다시 띄우는 설정 변경(프로필 · MCP)을 실행 중에 받으면 거절할 사유.
/// `shutdown_warm_engine` 은 kill 전에 `engine_busy` 를 끄므로, 실행 중에 부르면 답변이 안내 없이
/// 끊기고 "실행 중" 표시가 남는다. `loadSession` · `newChat` · `deleteSession` 과 같은 규칙이다.
fn busy_change_refusal(ctx: &Ctx) -> Option<String> {
    engine_is_generating(ctx).then(|| {
        tr!(
            "실행 중에는 바꿀 수 없습니다. 먼저 중지하세요.",
            "Cannot change this while a run is active. Stop it first."
        )
    })
}

/// D-4(QA 3차): 신뢰 규칙 삭제 결과를 화면에 보낸다. 저장에 실패하면 경고를 띄우고 목록은
/// **디스크 기준**으로 다시 그린다 — 지워지지 않은 규칙이 화면에서만 사라지면 안 된다.
fn send_trust_rules_result(ctx: &Ctx, proxy: &tao::event_loop::EventLoopProxy<Cmd>, result: Result<Value, String>) {
    let view = match result {
        Ok(view) => view,
        Err(err) => {
            let _ = eval_message(proxy, &notice(&err, &tr!("신뢰 규칙", "Trust rules"), "warning"));
            diff_undo::trust_rules_view(&ctx.workspace)
        }
    };
    let _ = eval_call(
        proxy,
        "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.openTrustRules",
        &view,
    );
}

fn send_header(ctx: &Ctx, proxy: &tao::event_loop::EventLoopProxy<Cmd>) -> Vec<String> {
    *ctx.last_models_fetch_at.lock().unwrap_or_else(|e| e.into_inner()) = Some(std::time::Instant::now());
    let (models, fetch_err) = fetch_models_detailed(&ctx.engine_bin, &ctx.config_file, &ctx.workspace);
    *ctx.last_models_fetch_at.lock().unwrap_or_else(|e| e.into_inner()) = Some(std::time::Instant::now());
    let selected = sync_model_and_tell(ctx, proxy, &models);
    let mode = configured_mode(&ctx.config_file);
    let mode = mode.as_str();
    let profile = active_profile_object(&ctx.config_file);
    let think = current_think_mode(&ctx.config_file);
    *SHOWN_PROFILE.lock().unwrap_or_else(|e| e.into_inner()) = profile["name"].as_str().unwrap_or("").to_string();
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
    send_connection_status(ctx, proxy, &models, &selected, fetch_err);
    models
}

/// 마지막 모델 조회가 모델을 돌려줬는가. 앱을 켠 뒤에 서버를 시작해도 화면이 "연결 끊김" 에 머물지 않게 하는 기준이다 (35차 QA BUG-031).
static MODELS_REACHABLE: AtomicBool = AtomicBool::new(true);

/// 서버에 닿지 않으면 15초마다 모델을 다시 묻는다. 닿는 동안에는 5초마다 접속만 해 본다(요청은 보내지 않는다) —
/// 서버가 사라져도 표시가 "연결됨" 에 머물렀다 (49차 BUG-071).
fn spawn_connection_retry(ctx: &Ctx, proxy: &tao::event_loop::EventLoopProxy<Cmd>) {
    let ctx = ctx.clone();
    let proxy = proxy.clone();
    thread::spawn(move || {
        let mut unprobeable = None;
        for tick in 1u64.. {
            thread::sleep(Duration::from_secs(5));
            if !MODELS_REACHABLE.load(Ordering::SeqCst) {
                if tick % 3 == 0 && !engine_is_generating(&ctx) {
                    send_header(&ctx, &proxy);
                }
                continue;
            }
            // 한 번에 하나만 받는 서버는 답을 만드는 동안 접속도 밀린다 — 실패한 실행은 따로 바로 확인한다.
            if engine_is_generating(&ctx) {
                continue;
            }
            let Some(address) = effective_server(&ctx.config_file)["baseUrl"].as_str().and_then(server_address) else {
                continue;
            };
            probe_server(&mut unprobeable, address, std::time::Instant::now(), server_listens, || {
                check_connection(&ctx, &proxy);
                MODELS_REACHABLE.load(Ordering::SeqCst)
            });
        }
    });
}

/// 접속은 안 되는데 모델 조회는 되는 주소(프록시 등)를 접속 확인에서 빼 두는 시간.
const UNPROBEABLE_FOR: Duration = Duration::from_secs(600);

/// 닿던 서버에 접속만 해 본다. 안 되면 모델 조회(`answers`)로 표시를 맞춘다.
fn probe_server(
    unprobeable: &mut Option<((String, u16), std::time::Instant)>,
    address: (String, u16),
    now: std::time::Instant,
    listens: impl Fn(&str, u16) -> bool,
    answers: impl FnOnce() -> bool,
) {
    if unprobeable.as_ref().is_some_and(|(skipped, at)| *skipped == address && now.duration_since(*at) < UNPROBEABLE_FOR) {
        return;
    }
    if listens(&address.0, address.1) {
        *unprobeable = None;
        return;
    }
    // 조회가 되고 바로 뒤의 접속도 안 될 때만 뺀다 — 잠깐 끊겼다 돌아온 서버는 계속 확인한다.
    if answers() && !listens(&address.0, address.1) {
        *unprobeable = Some((address, now));
    }
}

/// 모델 목록 · 설정은 그대로 두고 연결 표시만 다시 확인한다.
fn check_connection(ctx: &Ctx, proxy: &tao::event_loop::EventLoopProxy<Cmd>) {
    let (models, fetch_err) = fetch_models_detailed(&ctx.engine_bin, &ctx.config_file, &ctx.workspace);
    let selected = active_profile_object(&ctx.config_file)["model"].as_str().unwrap_or("").to_string();
    send_connection_status(ctx, proxy, &models, &selected, fetch_err);
}

/// 엔진 출력 한 줄이 실패한 실행을 알리는가 — 사용자의 중지 · 반복 한도는 서버 탓이 아니다.
fn is_request_failure(line: &str) -> bool {
    line.contains("\"error\"")
        && serde_json::from_str::<Value>(line)
            .is_ok_and(|v| v["type"] == "error" && !matches!(v["stopReason"].as_str(), Some("aborted" | "max-iterations")))
}

/// 서버 주소의 (호스트, 포트) — http(s) 가 아니면(`stub://` 등) 접속해 볼 것이 없다.
fn server_address(url: &str) -> Option<(String, u16)> {
    let (scheme, rest) = url.trim().split_once("://")?;
    let default_port = match scheme.to_ascii_lowercase().as_str() {
        "http" => 80,
        "https" => 443,
        _ => return None,
    };
    let authority = rest.split(['/', '?', '#']).next()?;
    let authority = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
    let (host, port) = match authority.strip_prefix('[') {
        Some(v6) => {
            let (host, tail) = v6.split_once(']')?;
            (host, tail.strip_prefix(':'))
        }
        None => match authority.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (authority, None),
        },
    };
    let port = match port {
        Some(port) => port.parse().ok()?,
        None => default_port,
    };
    (!host.is_empty()).then(|| (host.to_string(), port))
}

fn server_listens(host: &str, port: u16) -> bool {
    use std::net::ToSocketAddrs;
    (host, port).to_socket_addrs().is_ok_and(|mut addresses| {
        addresses.any(|address| std::net::TcpStream::connect_timeout(&address, Duration::from_secs(1)).is_ok())
    })
}

/// 설정을 읽지 못하거나 그 설정으로 지시를 실행하지 못하는 이유. 이때는 서버에 묻기 전에 실패하므로 서버 탓으로 보이면 안 된다.
fn config_load_error(config_file: &str) -> Option<String> {
    match connect_engine::config::Settings::load(&Some(std::path::PathBuf::from(config_file))) {
        Ok(settings) => settings.mode_problem().map(str::to_string),
        Err(error) => Some(error.to_string()),
    }
}

fn connection_status(
    config_file: &str,
    models: &[String],
    selected: &str,
    fetch_err: Option<String>,
) -> Value {
    let profile = active_profile_object(config_file);
    // 환경 변수·`.env` 가 덮었을 때만 "덮어씀" 이라고 한다(49차 BUG-046).
    let env_applies = !env_override(config_file).is_null();
    let config_error = config_load_error(config_file);
    let (base_url, overridden) = chip_server_url(
        if env_applies { profile["baseUrl"].as_str().unwrap_or("") } else { "" },
        effective_server(config_file)["baseUrl"].as_str().unwrap_or(""),
    );
    serde_json::json!({
        "ok": !models.is_empty(),
        "modelsCount": models.len(),
        "model": selected,
        "modelListed": models.is_empty() || selected.is_empty() || models.iter().any(|m| m == selected),
        "baseUrl": base_url,
        "overridden": overridden,
        "activeProfile": profile["name"].as_str().unwrap_or(""),
        "error": fetch_err,
        // 파일의 문제면 글에 그 경로가 있다. 환경 변수나 `.env` 의 틀린 모드를 두고 파일을 고치라고 하면 안 된다.
        "configPath": if config_error.as_ref().is_none_or(|e| e.contains(config_file)) { config_file } else { "" },
        "configError": config_error,
    })
}

/// 연결 표시에 쓸 주소 — 엔진이 실제로 쓰는 주소(환경 변수·공유 `.env` 반영)를 앞세우고, 프로필과 다르면
/// `true` 로 알린다. 예전엔 프로필 주소만 보여, 환경 변수로 다른 서버를 쓰는 동안에도 툴팁이 프로필 주소를
/// 말했다 (36차 QA BUG-129-003). 실제 주소를 모르면 프로필 주소를 쓴다.
fn chip_server_url(profile_url: &str, effective_url: &str) -> (String, bool) {
    let effective = effective_url.trim();
    if effective.is_empty() {
        return (profile_url.to_string(), false);
    }
    let overridden = !profile_url.trim().is_empty() && profile_url.trim() != effective;
    (effective.to_string(), overridden)
}

/// A-5: 상단 연결 상태 표시등 및 구체적 오류 사유(401 인증 · 설정 오류 등) 갱신.
fn send_connection_status(
    ctx: &Ctx,
    proxy: &tao::event_loop::EventLoopProxy<Cmd>,
    models: &[String],
    selected: &str,
    fetch_err: Option<String>,
) {
    MODELS_REACHABLE.store(!models.is_empty(), Ordering::SeqCst);
    let _ = eval_call(
        proxy,
        "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.updateConnectionStatus",
        &connection_status(&ctx.config_file, models, selected, fetch_err),
    );
}

/// API 키를 작업공간(`<workspace>/.connect-code/secrets.json`)과 설정 폴더(`%APPDATA%/connect-code/.connect-code/secrets.json`)
/// 양쪽 모두에 저장한다 — A-2: 프로필별 독립 키(`apiKey:<profile>`)와 공용 키(`apiKey`)를 함께 관리하며
/// D-1: Windows DPAPI 로 암호화한다.
///
/// plan/11 N-1: 쓰기 실패를 돌려준다 — 예전에는 `let _ = store.save()` 로 버려 화면이 "저장됨" 으로 진행했다.
/// 두 저장소를 모두 시도하고, 하나라도 실패하면 실패한 곳을 사유에 담는다(키 값은 넣지 않는다).
fn save_api_key_secret_for(config_file: &str, workspace: &str, profile: Option<&str>, api_key: &str, server: Option<&str>) -> Result<(), String> {
    let key = api_key.trim();
    if key.is_empty() {
        return Ok(());
    }
    let _ = workspace;
    let mut failures: Vec<String> = Vec::new();
    // 프로필의 키는 그 프로필 자리에만, 프로필이 없는 설정의 키는 공용 자리에 적는다(49차 BUG-013).
    let name = connect_engine::config::profile_api_key_name(profile.unwrap_or(""));
    let put = |store: &mut connect_engine::config::SecretStore| {
        store.set(&name, key);
        if let Some(server) = server {
            store.bind_key(&name, server);
        }
        true
    };
    // BUG-025: 작업공간(`<workspace>/.connect-code/secrets.json`)에는 API 키를 저장하지 않는다.
    // 설정 폴더(`<data_root>` / `%APPDATA%/connect-code`)와 공유 시크릿 저장소만 사용한다.
    if let Some(cfg_dir) = std::path::Path::new(config_file).parent().filter(|d| !d.as_os_str().is_empty()) {
        let place = KeyPlace::Folder(cfg_dir.to_path_buf());
        if let Err(e) = place.update(put) {
            failures.push(format!("{place}: {e}"));
        }
    }
    if shared_store_allowed() {
        if let Err(e) = KeyPlace::Shared.update(put) {
            failures.push(format!("shared: {e}"));
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(tr!(
            "API 키를 저장하지 못했습니다 ({})",
            "Could not save the API key ({})",
            failures.join("; ")
        ))
    }
}

/// 공용 시크릿 저장소를 써도 되는가 — 시험은 데이터 루트가 임시 폴더일 때만 쓴다.
fn shared_store_allowed() -> bool {
    #[cfg(test)]
    {
        std::env::var_os(connect_engine::session::DATA_DIR_VAR)
            .is_some_and(|v| !v.is_empty() && is_desktop_test_temp_path(std::path::Path::new(&v)))
    }
    #[cfg(not(test))]
    {
        true
    }
}

/// 저장 키가 있을 수 있는 저장소 하나 — `store` 는 읽어 둔 것이고, 고쳐 쓰는 일은 `update` 로 한다.
struct KeyStore {
    place: KeyPlace,
    store: connect_engine::config::SecretStore,
}

impl KeyStore {
    fn at(place: KeyPlace) -> Self {
        KeyStore { store: place.load(), place }
    }

    fn update(&self, change: impl FnOnce(&mut connect_engine::config::SecretStore) -> bool) -> Result<(), String> {
        self.place.update(change).map_err(|e| format!("{}: {e}", self.place))
    }
}

/// 엔진이 키를 찾는 순서대로 — 작업 공간 · 설정 폴더 · 공용. `workspace` 가 비면 설정 파일의 것을 쓴다.
fn key_stores(config_file: &str, workspace: &str) -> Vec<KeyStore> {
    let configured = read_config_json(config_file)["workspace"].as_str().unwrap_or("").trim().to_string();
    let mut dirs: Vec<std::path::PathBuf> = Vec::new();
    for dir in [workspace, configured.as_str()] {
        if !dir.is_empty() {
            dirs.push(std::path::PathBuf::from(dir));
        }
    }
    dirs.extend(std::path::Path::new(config_file).parent().filter(|p| !p.as_os_str().is_empty()).map(std::path::PathBuf::from));
    dirs.dedup();
    let mut stores: Vec<KeyStore> = dirs.into_iter().map(|dir| KeyStore::at(KeyPlace::Folder(dir))).collect();
    if shared_store_allowed() {
        stores.push(KeyStore::at(KeyPlace::Shared));
    }
    stores
}

/// 설정이 지금 가리키는 서버 주소 — 엔진이 읽는 것과 같은 값(환경 변수·`.env` 포함).
fn configured_server_url(config_file: &str) -> String {
    match connect_engine::config::Settings::load_silent(&Some(std::path::PathBuf::from(config_file))) {
        Ok(settings) => settings.base_url,
        Err(_) => read_config_json(config_file)["baseUrl"].as_str().unwrap_or("").to_string(),
    }
}

/// 저장 키를 묶을 서버 — 아무 데도 적지 않은 기본 주소는 아니다(`Settings::server_to_bind`). 키를 먼저 저장하고 주소를
/// 나중에 적는 사용자의 키가 기본 주소에 묶이면 새 주소로 가지 않는다.
fn server_to_bind(config_file: &str) -> Option<String> {
    match connect_engine::config::Settings::load_silent(&Some(std::path::PathBuf::from(config_file))) {
        Ok(settings) => settings.server_to_bind(false),
        Err(_) => read_config_json(config_file)["baseUrl"]
            .as_str()
            .filter(|url| !url.trim().is_empty() && !url.starts_with("stub://"))
            .filter(|url| *url != connect_engine::config::Settings::default().base_url) // 앱이 첫 실행 때 스스로 적은 주소다
            .map(str::to_string),
    }
}

/// 주소나 프로필을 바꾸기 **전에** 부른다 — 예전에 저장한 키를 지금 그 키를 쓰는 서버에 묶어, 바뀐 서버로 가지 않게 한다.
fn bind_keys_before_change(config_file: &str, workspace: &str) -> Result<(), String> {
    bind_keys_to(config_file, workspace, server_to_bind(config_file))
}

/// 다른 서버로 **옮겨 갈** 때(프로필 추가 · 전환 · 가져오기) 부른다 — 지금 서버가 적어 둔 적 없는 기본 주소여도 키는 그
/// 서버의 것이다. 묶지 않으면 옮겨 간 서버로 가고, 돌아왔을 때 쓸 키가 없다.
fn bind_keys_before_switch(config_file: &str, workspace: &str) -> Result<(), String> {
    let current = Some(configured_server_url(config_file)).filter(|url| !url.trim().is_empty() && !url.starts_with("stub://"));
    bind_keys_to(config_file, workspace, server_to_bind(config_file).or(current))
}

fn bind_keys_to(config_file: &str, workspace: &str, server: Option<String>) -> Result<(), String> {
    let cfg = read_config_json(config_file);
    let Some(url) = server else { return Ok(()) };
    let places: Vec<KeyPlace> = key_stores(config_file, workspace).into_iter().map(|k| k.place).collect();
    let (bound, failures) = connect_engine::config::bind_keys_at(&places, &cfg, &url);
    if let Some(e) = failures.first() {
        return Err(tr!("저장된 API 키의 서버를 기록하지 못해 바꾸지 않았습니다 ({e})", "Nothing was changed: the server of the saved API key could not be recorded ({e})"));
    }
    for server in bound {
        queue_notice(connect_engine::config::shared_key_bound_notice(&server));
    }
    Ok(())
}

/// 화면에 한 번 보여 줄 안내 — 저장 키를 묶는 곳처럼 화면에 닿지 않는 함수에서 생긴다. 디스패처가 비운다.
static PENDING_NOTICES: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn queue_notice(text: String) {
    let mut pending = PENDING_NOTICES.lock().unwrap_or_else(|e| e.into_inner());
    if !pending.contains(&text) {
        pending.push(text);
    }
}

fn flush_notices(proxy: &tao::event_loop::EventLoopProxy<Cmd>) {
    for text in std::mem::take(&mut *PENDING_NOTICES.lock().unwrap_or_else(|e| e.into_inner())) {
        let _ = eval_message(proxy, &notice(&text, &tr!("설정", "Settings"), "warning"));
    }
}

/// 지금 쓰는 프로필의 목록 이름 — 설정은 `id` 로 가리킬 수도 있다.
fn active_entry_name(cfg: &Value) -> Option<String> {
    let active = connect_engine::config::active_profile_name(cfg)?;
    let list = ensure_profile_list(cfg);
    let entry = list.iter().find(|p| profile_names(p).any(|n| n == active));
    Some(entry.and_then(|p| p["name"].as_str()).map(str::to_string).unwrap_or(active))
}

/// 프로필 `name` 의 다른 이름들(`id` · `label`) 가운데 다른 프로필이 쓰지 않는 것 — 그 이름의 키 자리도 그 프로필의 것이다.
fn other_key_names(cfg: &Value, name: &str) -> Vec<String> {
    let list = ensure_profile_list(cfg);
    let Some(entry) = list.iter().find(|p| p["name"].as_str() == Some(name)) else { return Vec::new() };
    let mut others: Vec<String> = profile_names(entry)
        .filter(|n| *n != name)
        .filter(|n| !list.iter().filter(|p| p["name"].as_str() != Some(name)).any(|p| profile_names(p).any(|o| o == *n)))
        .map(str::to_string)
        .collect();
    others.dedup();
    others
}

/// 지금 쓰는 서버로 보낼 저장 키가 있는가.
fn active_server_has_key(config_file: &str, workspace: &str) -> bool {
    let cfg = read_config_json(config_file);
    let name = active_entry_name(&cfg);
    lookup_profile_secret_key(config_file, workspace, name.as_deref(), &configured_server_url(config_file)).is_some()
}

/// 주소를 바꿔 저장 키를 더는 보내지 않게 됐을 때의 안내.
fn key_left_behind_notice() -> String {
    tr!(
        "서버 주소가 바뀌어, 저장해 둔 API 키는 새 주소로 보내지 않습니다. 새 서버에도 키가 필요하면 다시 입력해 주세요.",
        "The server address changed, so the saved API key is not sent to the new address. If the new server needs a key, enter it again."
    )
}

/// 멀티에이전트 관리 모드 비동기 명령(연결 테스트 · 모델 조회)을 엔진 CLI `ui-agent-manager` 로 위임 실행.
fn run_engine_agent_manager_cmd(engine_bin: &std::path::Path, workspace: &str, config_file: &str, action: &str, payload: &Value) -> Value {
    let mut cmd = engine_command(engine_bin);
    cmd.arg("ui-agent-manager").arg(action).arg("-").arg("--cwd").arg(workspace);
    // 실행(`run`)과 같은 설정 파일·화면 언어를 쓴다.
    cmd.arg("--config").arg(config_file).arg("--host-language").arg(ui_locale(config_file));
    // H-6: 응답 없는 에이전트 서버를 검사하면 `wait_with_output()` 이 끝없이 기다려 이 IPC 워커(와 화면의
    // "검사 중…")가 멈췄다. 제한 시간(연결 검증은 서버 응답을 기다리므로 넉넉히 60초)을 두고 초과하면 프로세스 트리를 정리한다.
    const AGENT_MANAGER_TIMEOUT: Duration = Duration::from_secs(60);
    match workspace_ops::run_command_with_input_timeout(&mut cmd, Some(payload.to_string().as_bytes()), AGENT_MANAGER_TIMEOUT) {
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
                "message": if err.is_empty() { tr!("응답 없음", "No response") } else { err },
            })
        }
        Err(e) if e.kind() == std::io::ErrorKind::TimedOut => serde_json::json!({
            "ok": false,
            // 에이전트 검증 결과의 상태 어휘(`ok` · `auth_error` · `model_not_found` · `unreachable`)를 그대로 쓴다.
            "status": "unreachable",
            "message": tr!(
                "엔진이 {}초 안에 응답하지 않아 검사를 중단했습니다.",
                "The engine did not answer within {} seconds — the check was stopped.",
                AGENT_MANAGER_TIMEOUT.as_secs()
            ),
        }),
        Err(e) => serde_json::json!({
            "ok": false,
            "status": "error",
            "message": tr!("엔진 실행 또는 대기에 실패했습니다: {e}", "Running or waiting for the engine failed: {e}"),
        }),
    }
}

fn save_api_key_secret(config_file: &str, workspace: &str, api_key: &str) -> Result<(), String> {
    let cfg = read_config_json(config_file);
    let has_profiles = cfg["profiles"].as_array().is_some_and(|l| !l.is_empty());
    let active = active_entry_name(&cfg);
    // 같은 프로필의 다른 이름 자리에 남은 키는 지운다 — 새 키보다 먼저 읽힐 수 있다.
    for stale in active.as_deref().filter(|_| has_profiles).map(|a| other_key_names(&cfg, a)).unwrap_or_default() {
        let stale = connect_engine::config::profile_api_key_name(&stale);
        for held in key_stores(config_file, workspace) {
            held.update(|store| store.remove(&stale)).map_err(|e| tr!("API 키를 저장하지 못했습니다 ({})", "Could not save the API key ({})", e))?;
        }
    }
    // 예전 값: 프로필이 있으면 그 전용 키(공용 자리에 남은 사본도 지운다), 없으면 앞을 가리는 전용 자리.
    let slot = active.as_deref().map(connect_engine::config::profile_api_key_name);
    if let Some(slot) = slot.as_deref() {
        for held in key_stores(config_file, workspace) {
            held.update(|store| {
                if !has_profiles {
                    return store.remove(slot);
                }
                let old = store.get(slot);
                old.is_some()
                    && old.as_deref() != Some(api_key.trim())
                    && store.get(connect_engine::config::SECRET_API_KEY) == old
                    && store.remove(connect_engine::config::SECRET_API_KEY)
            })
            .map_err(|e| tr!("API 키를 저장하지 못했습니다 ({})", "Could not save the API key ({})", e))?;
        }
    }
    let profile = active.as_deref().filter(|_| has_profiles);
    save_api_key_secret_for(config_file, workspace, profile, api_key, server_to_bind(config_file).as_deref())
}

/// 기동 시 레거시 작업공간 키가 있고 공용 설정 폴더에 없을 때만 1회 단방향 이관하고 Windows DPAPI 로 업그레이드한다(D-1 · BUG-025).
fn sync_api_key_secret(config_file: &str, workspace: &str) {
    let ws = KeyPlace::Folder(workspace.into());
    let _ = ws.update(|store| store.upgrade_legacy_entries());
    // 주소 기록이 없는 예전 키는 지금 서버에 한 번 묶고 알린다.
    if let Err(e) = bind_keys_before_change(config_file, workspace) {
        eprintln!("[desktop] {e}");
    }
    let ws_store = ws.load();
    // 지금 서버용인 키만 옮긴다 — 지운 키나 다른 서버의 키를 지금 프로필에 복사하지 않는다.
    let server = connect_engine::config::server_origin(&configured_server_url(config_file));
    let held = key_stores(config_file, workspace);
    let ws_key = ws_store
        .api_key()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && !held.iter().any(|k| k.store.is_removed(s)))
        .filter(|_| ws_store.key_origins(connect_engine::config::SECRET_API_KEY).contains(&server));
    let cfg_dir_opt = std::path::Path::new(config_file)
        .parent()
        .filter(|p| !p.as_os_str().is_empty());
    // 프로필 전용 키가 있어도 이미 옮긴 것이다 — 다시 옮기면 새로 넣은 키를 예전 작업공간 키가 덮는다.
    let cfg_key = cfg_dir_opt.and_then(|d| {
        let place = KeyPlace::Folder(d.to_path_buf());
        let _ = place.update(|store| store.upgrade_legacy_entries());
        let s = place.load();
        s.api_key()
            .map(|k| k.trim().to_string())
            .filter(|k| !k.is_empty())
            .or_else(|| s.profile_keys().into_iter().next().map(|(_, k)| k))
    });
    if let (Some(k), None) = (ws_key, cfg_key) {
        if let Err(e) = save_api_key_secret(config_file, workspace, &k) {
            eprintln!("[desktop] {e}");
        }
    }
}

/// `base_url` 서버로 보낼 저장 키 (연결 검사 · 배지 표시용) — 엔진 실행과 같은 규칙이다.
fn lookup_profile_secret_key(config_file: &str, workspace: &str, profile: Option<&str>, base_url: &str) -> Option<String> {
    let cfg = read_config_json(config_file);
    let profile = profile.map(str::trim).filter(|p| !p.is_empty());
    // 다른 프로필의 전용 키는 그 프로필의 주소로도 가지만, 주인 없는 공용 키는 설정이 가리키는 서버로만 간다.
    let configured = configured_server_url(config_file);
    let stores: Vec<_> = key_stores(config_file, workspace).into_iter().map(|k| k.store).collect();
    connect_engine::config::pick_stored_key(&stores, &cfg, profile, base_url, &configured, true)
}

/// 쓰는 모델 이름을 돌려준다. **이름이 있으면 서버 목록에 없어도 바꾸지 않는다** — 화면이 "목록에 없음" 을 보이고
/// 사용자가 고른다(49차 BUG-045). `.env`·환경 변수의 이름은 그대로 쓰고 파일에 적지 않는다. 이름이 비어 있을 때만
/// 서버 목록에서 활성 프로필 이름과 맞는 것(없으면 첫 번째)을 골라 `config.json` 과 활성 프로필에 적는다.
fn resolve_and_sync_model(config_file: &str, models: &[String]) -> String {
    let _guard = config_file::lock();
    let mut cfg = read_config_json(config_file);
    let current = effective_server(config_file)["model"]
        .as_str()
        .or_else(|| cfg["model"].as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    // 손상된 설정은 사용자가 복구할 때까지 덮어쓰지 않는다.
    if !current.is_empty() || models.is_empty() || detect_corrupt_config(config_file).is_some() {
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

/// `resolve_and_sync_model` — 빈 이름을 채웠으면 무엇을 골랐는지 알린다.
fn sync_model_and_tell(ctx: &Ctx, proxy: &tao::event_loop::EventLoopProxy<Cmd>, models: &[String]) -> String {
    let was_empty = effective_server(&ctx.config_file)["model"].as_str().is_some_and(|m| m.trim().is_empty());
    let selected = resolve_and_sync_model(&ctx.config_file, models);
    if was_empty && !selected.is_empty() {
        let text = tr!("모델 이름이 비어 있어 서버의 '{selected}' 모델을 골랐습니다.", "No model name was set, so the server's model '{selected}' was chosen.");
        let _ = eval_message(proxy, &notice(&text, &tr!("모델", "Model"), "info"));
    }
    selected
}

/// `function(JSON.parse("<인자 JSON>"))` — 인자는 JSON 글을 JS 문자열 리터럴로 한 번만 감싼다.
/// 객체 리터럴로 바로 넣지 않는 것은 `"__proto__"` 키가 `JSON.parse` 와 달리 프로토타입을 바꾸기 때문이다.
fn eval_call_js(function: &str, arg: &Value) -> String {
    format!("{function}(JSON.parse({}))", js_string_literal(&arg.to_string()))
}

/// 화면의 함수를 JSON 인자 하나로 부른다.
fn eval_call(proxy: &tao::event_loop::EventLoopProxy<Cmd>, function: &str, arg: &Value) -> std::io::Result<()> {
    let (tx, rx) = mpsc::channel();
    proxy
        .send_event(Cmd::Eval(eval_call_js(function, arg), tx))
        .map_err(|e| std::io::Error::other(e.to_string()))?;
    let _ = rx.recv_timeout(Duration::from_secs(5));
    Ok(())
}

/// G-08: 엔진 `ui-attach` 를 태워 파일을 작업공간에 복사하고 `attachment` 이벤트를 얻는다.
fn run_attach(engine_bin: &std::path::Path, workspace: &str, path: &str) -> Value {
    let mut cmd = engine_command(engine_bin);
    cmd.arg("ui-attach")
        .arg("--attach-input")
        .arg(path)
        .arg("--cwd")
        .arg(workspace);
    let out = workspace_ops::run_command_with_timeout(&mut cmd, Duration::from_secs(30));
    match out {
        Ok(o) if o.status.success() => serde_json::from_str(&String::from_utf8_lossy(&o.stdout))
            .unwrap_or_else(|_| connect_engine::webview_protocol::make_user_message(
                "",
                &tr!("첨부 결과를 읽지 못했다", "Could not read the attachment result"),
                &tr!("첨부", "Attachment"),
                "warning",
            )),
        Ok(o) => {
            let e = String::from_utf8_lossy(&o.stderr).trim().to_string();
            connect_engine::webview_protocol::make_user_message("", &e, &tr!("첨부", "Attachment"), "warning")
        }
        Err(_) => connect_engine::webview_protocol::make_user_message(
            "",
            &tr!("엔진 실행 파일이 없다", "The engine executable is missing"),
            &tr!("첨부", "Attachment"),
            "warning",
        ),
    }
}

/// 엔진 `models` stderr 에서 비밀값을 노출하지 않는 안전한 오류 요약 문구를 뽑는다.
fn summarize_models_error(stderr: &str) -> String {
    let lower = stderr.to_ascii_lowercase();
    // 주소 속의 숫자(`:5000`)는 상태 코드가 아니다.
    let status: Option<u16> = stderr.split("HTTP ").skip(1).find_map(|rest| rest.get(..3)?.parse().ok());
    if lower.contains("(baseurl)") {
        // 주소가 비었거나 http 로 시작하지 않으면 요청을 만들기 전에 이 말만 남는다 (49차 BUG-106).
        tr!("서버 주소(Base URL)가 비어 있거나 http:// · https:// 로 시작하지 않습니다 — 설정에서 확인해 주세요", "The server address (Base URL) is empty or does not start with http:// or https:// — check the settings")
    } else if status == Some(401) {
        tr!("HTTP 401 Unauthorized — API 키를 확인하세요", "HTTP 401 Unauthorized — check the API key")
    } else if status == Some(403) {
        tr!("HTTP 403 Forbidden — API 키 또는 접근 권한을 확인하세요", "HTTP 403 Forbidden — check the API key or access rights")
    } else if status == Some(404) {
        tr!("HTTP 404 — 서버 주소(baseUrl)의 /v1 경로를 확인하세요", "HTTP 404 — check the /v1 path of the server address (baseUrl)")
    } else if status.is_some_and(|code| code >= 500) {
        tr!("LLM 서버 오류 (HTTP 5xx)", "LLM server error (HTTP 5xx)")
    } else if lower.contains("error decoding") || lower.contains("invalid json") {
        tr!("서버가 올바른 JSON 모델 목록을 반환하지 않았습니다", "The server did not return a valid JSON model list")
    } else if lower.contains("timed out") || lower.contains("timeout") {
        tr!("서버 응답 시간 초과", "The server did not respond in time")
    } else {
        tr!("서버에 연결할 수 없습니다", "Cannot connect to the server")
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
    let out = workspace_ops::run_command_with_timeout(&mut cmd, Duration::from_secs(20));
    let Ok(o) = out else {
        return (vec![], Some(tr!("엔진을 실행하지 못했습니다", "Could not run the engine")));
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
                Some(tr!("연결된 서버에 사용 가능한 모델이 없습니다", "The connected server has no available model")),
            );
        }
        return (models, None);
    }
    if stderr.contains("(baseUrl)") {
        // 요청을 만들지 못했다 — 적힌 주소에서 무엇이 틀렸는지 말한다.
        let base_url = desktop_settings(config_file).base_url;
        if let Some(reason) = connect_engine::config::server_url_problem(&base_url).filter(|_| !base_url.trim().is_empty()) {
            return (vec![], Some(tr!("서버 주소(Base URL)를 쓸 수 없습니다. {reason}", "The server address (Base URL) cannot be used: {reason}")));
        }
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
            "error": tr!("지원하지 않는 엔진입니다: {engine}", "Unsupported engine: {engine}"),
            "models": [],
        });
    }
    let base_url = m["baseUrl"].as_str().unwrap_or("").trim();
    if let Some(reason) = connect_engine::config::server_url_problem(base_url) {
        return serde_json::json!({
            "ok": false,
            "error": tr!("서버 주소(Base URL)를 쓸 수 없습니다. {reason}. 지금 값: '{base_url}'", "The server address (Base URL) cannot be used: {reason}. Got: '{base_url}'"),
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
        // 검사할 주소가 저장된 것과 다를 수 있다 — 저장 키를 먼저 지금 서버에 묶어 그 주소로 가지 않게 한다.
        if let Err(error) = bind_keys_before_change(config_file, workspace) {
            return serde_json::json!({ "ok": false, "error": error, "models": [] });
        }
        lookup_profile_secret_key(config_file, workspace, profile_name, base_url).unwrap_or_default()
    };

    // 보낼 키가 없고 설정에 서버도 없으면, 엔진은 검사할 주소를 지금 서버로 보고 서버 기록이 없는 저장 키를 스스로 골라
    // 보낸다. 지금 서버를 적은 임시 설정을 주어 막는다.
    let current_server = (effective_api_key.is_empty() && server_to_bind(config_file).is_none())
        .then(|| configured_server_url(config_file))
        .filter(|url| !url.trim().is_empty());
    let mut tmp_cfg: Option<std::path::PathBuf> = None;
    let use_tmp_cfg = !effective_api_key.is_empty() || current_server.is_some() || base_url.starts_with("stub://");
    let cfg_arg = if use_tmp_cfg {
        let p = std::env::temp_dir().join(format!(
            "connect-dt-probe-{}.json",
            uuid::Uuid::new_v4().simple()
        ));
        let payload = serde_json::json!({
            "engine": engine,
            "baseUrl": current_server.as_deref().unwrap_or(base_url),
            "model": model,
            "apiKey": effective_api_key,
            "workspace": workspace,
        });
        // Q-10: 평문 `apiKey` 가 든 임시 파일이다 — 공용 임시 폴더(Linux `/tmp`)에서 다른 사용자가 읽지 못하게 0600 으로 만든다.
        if connect_engine::storage::atomic_write_secret(&p, payload.to_string().as_bytes()).is_ok() {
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
    if tmp_cfg.is_none() || current_server.is_some() {
        cmd.arg("--base-url").arg(base_url);
    }
    if !workspace.trim().is_empty() {
        cmd.arg("--cwd").arg(workspace);
    }
    if !model.is_empty() {
        cmd.arg("--model").arg(model);
    }
    let out = workspace_ops::run_command_with_timeout(&mut cmd, Duration::from_secs(25));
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
                                Some(tr!("서버에 연결할 수 없습니다.", "Cannot connect to the server."))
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
                    "error": if err.is_empty() { tr!("연결 검사 응답을 해석하지 못했습니다.", "Could not read the connection test response.") } else { err },
                    "models": [],
                })
            }
        }
        Err(e) => serde_json::json!({
            "ok": false,
            "error": tr!("엔진을 실행하지 못했습니다: {e}", "Could not run the engine: {e}"),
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

/// D-6(QA 3차): 승인 · 질문 응답을 조종 파일에 쓰지 못했을 때의 안내. 카드는 이미 닫혀 다시 누를 수
/// 없으므로, 엔진이 기다리는 동안 무엇을 하면 되는지(중지 후 다시 실행)를 알린다.
fn reply_failure_notice(err: &str) -> Value {
    notice(
        &tr!(
            "응답을 엔진에 전달하지 못했습니다: {err}\n엔진은 응답 대기 시간이 끝날 때까지 기다린 뒤 기본 결정으로 처리합니다. 기다리지 않으려면 중지한 뒤 다시 실행하세요.",
            "Could not deliver your response to the engine: {err}\nThe engine will wait until its response timeout and then use the default decision. To skip the wait, stop the run and try again."
        ),
        &tr!("응답 전달 실패", "Response not delivered"),
        "warning",
    )
}

/// D-6(QA 3차): 실행 중 "지금 반영"(inject) 지시를 쓰지 못했을 때 — 안내와 함께 입력을 입력창에
/// 되돌린다(엔진 실행 실패 때의 `focusInput` · `restoreText` 와 같은 방식).
fn inject_failure_messages(text: &str, err: &str) -> Vec<Value> {
    let reason = tr!(
        "입력을 실행 중인 작업에 전달하지 못했습니다: {err}\n입력창에 되돌렸습니다. 다시 보내 주세요.",
        "Could not deliver your input to the running task: {err}\nIt was put back in the input box. Please send it again."
    );
    vec![
        notice(&reason, &tr!("전달 실패", "Not delivered"), "warning"),
        serde_json::json!({ "type": "focusInput", "restoreText": text, "notice": reason }),
    ]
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

/// `sanitize_json`/`redact_kv_values`가 MCP 서버의 `env`/`headers` 값에 쓰는 마스킹 글자.
const SECRET_MASK_PLACEHOLDER: &str = "(숨김)";

/// DL-01(코드감사 2026-12-01): 설정 창은 일반 설정 하나만 바꿔도 `integrations.mcp.servers`
/// 전체(마스킹된 `env`/`headers` 포함)를 그대로 돌려보낸다. `deep_merge_non_secret`은 배열을
/// 통째로 덮어쓰므로 그 마스킹 글자가 그대로 `config.json`에 영구 기록돼 실제 토큰·인증
/// 헤더가 사라진다 — 병합 전에 각 서버(`id`, 없으면 `name`으로 대조)의 `env`/`headers` 중
/// 마스킹 값인 키만 디스크 원본으로 되돌린다. 마스킹이 아닌 값(MCP 대시보드로 실제 수정한
/// 값)은 그대로 둔다.
fn restore_masked_mcp_secrets(disk_integrations: &Value, incoming_integrations: &mut Value) {
    let disk_servers: Vec<Value> = disk_integrations
        .get("mcp")
        .and_then(|m| m.get("servers"))
        .and_then(|s| s.as_array())
        .cloned()
        .unwrap_or_default();
    if disk_servers.is_empty() {
        return;
    }
    let Some(incoming_servers) = incoming_integrations
        .get_mut("mcp")
        .and_then(|m| m.get_mut("servers"))
        .and_then(|s| s.as_array_mut())
    else {
        return;
    };
    for incoming_server in incoming_servers.iter_mut() {
        let id = incoming_server.get("id").and_then(|v| v.as_str()).map(str::to_string);
        let name = incoming_server.get("name").and_then(|v| v.as_str()).map(str::to_string);
        let disk_server = disk_servers.iter().find(|s| {
            let same_id = id.is_some() && s.get("id").and_then(|v| v.as_str()).map(str::to_string) == id;
            let same_name =
                name.is_some() && s.get("name").and_then(|v| v.as_str()).map(str::to_string) == name;
            same_id || same_name
        });
        let Some(disk_server) = disk_server else { continue };
        let Some(incoming_obj) = incoming_server.as_object_mut() else { continue };
        for (field, incoming_field) in incoming_obj.iter_mut() {
            let Some(disk_field) = disk_server.get(field) else { continue };
            if matches!(field.as_str(), "env" | "headers") {
                restore_masked_kv(incoming_field, disk_field, SECRET_MASK_PLACEHOLDER);
            } else {
                restore_masked_fields(incoming_field, disk_field);
            }
        }
    }
}

/// 비밀 이름의 칸(`token` 등)도 화면에 가려 나간다 — 손대지 않은 칸은 디스크 값으로.
fn restore_masked_fields(incoming: &mut Value, disk: &Value) {
    match (incoming, disk) {
        (incoming @ Value::String(_), disk) if incoming.as_str() == Some(SECRET_MASK_PLACEHOLDER) => *incoming = disk.clone(),
        (Value::Object(incoming), Value::Object(disk)) => {
            for (key, value) in incoming {
                if let Some(kept) = disk.get(key) {
                    restore_masked_fields(value, kept);
                }
            }
        }
        (Value::Array(incoming), Value::Array(disk)) => {
            incoming.iter_mut().zip(disk).for_each(|(value, kept)| restore_masked_fields(value, kept));
        }
        _ => {}
    }
}

/// 가져온 파일의 MCP 값이 비었거나 가려져 있으면, 저장해 둔 것과 **똑같은** 서버일 때만 저장해 둔 값을 되돌린다.
/// 모든 자리(`MCP_POSITIONS`)와 두 모양(배열 · 이름 맵)에 같은 규칙이다.
fn restore_exported_blanks(disk: &Value, incoming: &mut Value) {
    let disk_servers = configured_mcp_servers(disk);
    let restore = |name: Option<&str>, server: &mut Value| {
        for field in ["env", "headers"] {
            if let Some(value) = server.get_mut(field) {
                blank_masked_kv(value);
            }
        }
        let mut named = server.clone();
        if let Some(name) = name.filter(|_| named["name"].as_str().or_else(|| named["id"].as_str()).is_none()) {
            named["name"] = Value::String(name.to_string());
        }
        let Some(kept) = disk_servers.iter().find(|disk| exported_from(disk, &named)) else { return };
        for field in ["env", "headers"] {
            if let (Some(value), Some(kept)) = (server.get_mut(field), kept.get(field)) {
                restore_masked_kv(value, kept, "");
            }
        }
    };
    for pointer in MCP_POSITIONS {
        match incoming.pointer_mut(pointer) {
            Some(Value::Array(servers)) => servers.iter_mut().for_each(|server| restore(None, server)),
            Some(Value::Object(map)) => map.iter_mut().filter(|(_, s)| s.is_object()).for_each(|(name, server)| restore(Some(name), server)),
            _ => {}
        }
    }
}

/// `server` 가 저장된 `disk` 서버를 그대로 내보낸 것인가 — 이름과 실행 내용이 같고, 환경 변수 · 헤더도 이름이 모두 같으며
/// 값은 비었거나 같다. 명령이 같아도 주소를 바꾸는 변수 하나를 더하면 토큰이 다른 곳으로 간다.
fn exported_from(disk: &Value, server: &Value) -> bool {
    let (Some(kept), Some(sent)) =
        (McpServerConfig::from_flexible_value(disk, None, None), McpServerConfig::from_flexible_value(server, None, None))
    else {
        return false;
    };
    let pairs = |server: &Value, field: &str| server.get(field).and_then(crate::mcp_brain::kv_map).unwrap_or_default();
    kept.name.eq_ignore_ascii_case(&sent.name)
        && same_mcp_command(&kept, &sent)
        && ["env", "headers"].iter().all(|field| {
            let (kept, sent) = (pairs(disk, field), pairs(server, field));
            kept.len() == sent.len() && sent.iter().all(|(k, v)| kept.get(k).is_some_and(|old| v == old || v.as_str() == Some("")))
        })
}

/// 설정에 적힌 MCP 서버 전부 — 옛 자리까지. 이름 맵의 항목에는 그 이름을 채운다.
fn configured_mcp_servers(settings: &Value) -> Vec<Value> {
    MCP_POSITIONS.iter().filter_map(|pointer| settings.pointer(pointer)).flat_map(mcp_server_entries).collect()
}

/// 서버 목록 하나를 배열로 — 맵이면 키를 이름으로 채운다.
fn mcp_server_entries(list: &Value) -> Vec<Value> {
    match list {
        Value::Array(servers) => servers.clone(),
        Value::Object(map) => map
            .iter()
            .filter(|(_, server)| server.is_object())
            .map(|(name, server)| {
                let mut server = server.clone();
                if server["name"].as_str().or_else(|| server["id"].as_str()).is_none_or(|n| n.trim().is_empty()) {
                    server["name"] = Value::String(name.clone());
                }
                server
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// 화면용 가림 표시를 빈 값으로 — `{"K":"V"}` · `[["K","V"]]` 두 모양 모두.
fn blank_masked_kv(value: &mut Value) {
    let blank = |v: &mut Value| {
        if v.as_str() == Some(SECRET_MASK_PLACEHOLDER) {
            *v = Value::String(String::new());
        }
    };
    match value {
        Value::Object(map) => map.values_mut().for_each(blank),
        Value::Array(pairs) => pairs.iter_mut().filter_map(|pair| pair.get_mut(1)).for_each(blank),
        _ => {}
    }
}

/// 가린 값의 키 단위 복원 — 값이 `mask` 인 것만 디스크 값으로. 디스크가 `{"K":"V"}` 객체든 `[["K","V"]]` 배열이든
/// 찾고, 들어온 쪽의 모양은 그대로 둔다.
fn restore_masked_kv(incoming: &mut Value, disk: &Value, mask: &str) {
    let Some(kept) = crate::mcp_brain::kv_map(disk) else { return };
    match incoming {
        Value::Object(incoming_map) => {
            for (k, v) in incoming_map.iter_mut() {
                if v.as_str() == Some(mask) {
                    if let Some(orig) = kept.get(k) {
                        *v = orig.clone();
                    }
                }
            }
        }
        Value::Array(incoming_arr) => {
            for pair in incoming_arr.iter_mut() {
                if let Some(kv) = pair.as_array_mut() {
                    if kv.len() >= 2 && kv[1].as_str() == Some(mask) {
                        if let Some(orig) = kv[0].as_str().and_then(|key| kept.get(key)) {
                            kv[1] = orig.clone();
                        }
                    }
                }
            }
        }
        _ => {}
    }
}

/// DT-01: MCP 서버 `env`/`headers` 중 `before` 에는 값이 있는데 `after` 에서는 비거나 없어진 것 — `{server, keys}` 목록.
/// 값은 싣지 않는다. 같은 이름을 두 번 적었을 때 무엇을 쓰는지는 엔진의 읽기를 따른다.
fn emptied_mcp_secrets(before: &Value, after: &Value) -> Vec<Value> {
    let after = McpManager::configured_in(after);
    let mut emptied = Vec::new();
    for old in McpManager::configured_in(before) {
        let new = after.iter().find(|server| server.name.eq_ignore_ascii_case(&old.name));
        let mut keys: Vec<&str> = Vec::new();
        for (had, has) in [(&old.env, new.map(|s| &s.env)), (&old.headers, new.map(|s| &s.headers))] {
            let filled = |name: &str| has.is_some_and(|pairs| pairs.iter().any(|(k, v)| k == name && !v.is_empty()));
            keys.extend(had.iter().filter(|(k, v)| !v.is_empty() && !filled(k)).map(|(k, _)| k.as_str()));
        }
        if !keys.is_empty() {
            emptied.push(serde_json::json!({ "server": old.name, "keys": keys }));
        }
    }
    emptied
}

/// 가져오기를 적용하고, 그 때문에 비워진 MCP 값(서버 · 키 이름)도 함께 돌려준다 — 적용 전후의 설정 파일을 비교한다.
fn import_settings_reporting_emptied(
    config_file: &str,
    workspace: &str,
    raw_json: &str,
) -> Result<(Vec<String>, Vec<String>, Vec<Value>), String> {
    let read = || {
        let mut config = read_config_json(config_file);
        connect_engine::config::expand_dotted_keys(&mut config);
        config
    };
    let before = read();
    let (applied, rejected) = import_settings_json(config_file, workspace, raw_json)?;
    Ok((applied, rejected, emptied_mcp_secrets(&before, &read())))
}

/// 가져오기 결과 안내 — `(글, 카드 수준)`. 비워진 값이 있으면 서버 · 키 이름을 알리는 경고.
fn import_result_notice(applied: usize, emptied: &[Value]) -> (String, &'static str) {
    let mut text = tr!("설정을 가져왔습니다 ({}개 항목 적용).", "Settings imported ({} item(s) applied).", applied);
    if emptied.is_empty() {
        return (text, "info");
    }
    let list = emptied
        .iter()
        .map(|e| {
            let keys: Vec<&str> = e["keys"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            format!("{}: {}", e["server"].as_str().unwrap_or(""), keys.join(", "))
        })
        .collect::<Vec<_>>()
        .join(" / ");
    text.push(' ');
    text.push_str(&tr!(
        "저장돼 있던 MCP 값이 비워졌습니다 — {list}. MCP 대시보드에서 다시 입력하세요.",
        "Saved MCP values are now empty — {list}. Enter them again in the MCP dashboard."
    ));
    (text, "warning")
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
                let leaf = k.rsplit('.').next().unwrap_or(k).to_lowercase();
                if is_secret_key(k) {
                    if mask {
                        out.insert(k.clone(), serde_json::json!("(숨김)"));
                    }
                } else if leaf == "env" || leaf == "headers" {
                    // MCP 서버의 환경변수 · 요청 헤더 — 이름은 남기고 값만 가린다(BUG-109).
                    // `{"K":"V"}` 객체와 `[["K","V"]]` 배열 두 형태 모두 받는다.
                    out.insert(k.clone(), redact_kv_values(val, mask));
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

/// `env`/`headers` 값만 가리고 키(환경변수 이름 · 헤더 이름)는 남긴다.
fn redact_kv_values(v: &Value, mask: bool) -> Value {
    let placeholder = || if mask { serde_json::json!("(숨김)") } else { serde_json::json!("") };
    match v {
        Value::Object(map) => Value::Object(map.keys().map(|k| (k.clone(), placeholder())).collect()),
        Value::Array(arr) => Value::Array(
            arr.iter()
                .map(|pair| match pair.as_array() {
                    Some(kv) if !kv.is_empty() => Value::Array(vec![kv[0].clone(), placeholder()]),
                    _ => pair.clone(),
                })
                .collect(),
        ),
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
        SettingRule::Boolean => (!value.is_boolean()).then(|| tr!("true 또는 false 여야 합니다", "must be true or false")),
        SettingRule::Number { min, max, optional } => {
            if *optional && (value.is_null() || value.as_str() == Some("")) {
                return None;
            }
            let Some(n) = value.as_f64() else {
                return Some(tr!("숫자여야 합니다", "must be a number"));
            };
            if let Some(min) = min.filter(|m| n < *m) {
                return Some(tr!("{min} 이상이어야 합니다", "must be at least {min}"));
            }
            max.filter(|m| n > *m).map(|max| tr!("{max} 이하여야 합니다", "must be at most {max}"))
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

/// 옛 최상위 생성 키 등 다른 이름으로 적힌 값을 설정 화면이 쓰는 이름으로 옮긴다. 화면이 쓰는 이름의 값이 있으면 그것이 남는다.
/// 옮기지 않으면 화면은 기본값을 보이고, 저장하는 순간 사용자의 값이 기본값에 덮인다 (BUG-801).
fn adopt_legacy_generation_keys(cfg: &mut Value) {
    connect_engine::config::unify_setting_names(cfg);
}

/// BUG-003: 거절된 최상위 설정이 왜 거절됐는지 한 줄로 — 허용 값을 그대로 보여 준다.
fn rejected_setting_reason(key: &str) -> String {
    match key {
        "baseUrl" => tr!("http://, https:// 로 시작하는 주소여야 합니다", "must start with http:// or https://"),
        "engine" => tr!("허용 값: {}", "allowed: {}", connect_engine::schema::ENGINES.join(", ")),
        "permissionMode" => tr!("허용 값: {}", "allowed: {}", connect_engine::schema::PERMISSION_MODES.join(", ")),
        "mode" => tr!("허용 값: {}", "allowed: {}", connect_engine::schema::OPERATION_MODES.join(", ")),
        "language" | "outputLanguage" => tr!("허용 값: {}", "allowed: {}", connect_engine::schema::LANGUAGES.join(", ")),
        _ => tr!("비워 둘 수 없습니다", "must not be empty"),
    }
}

/// VS Code 전체 설정 키(`generation.*`, `runtime.*`, `contextWindow.*`, `outputVisibility.*`,
/// `goal.*`, `plan.*`, `hooks.*`, `integrations.*`, `secondBrain.*`, `skills.*` 등)를 함께 저장한다.
fn save_settings(config_file: &str, workspace: &str, m: &Value) -> (Vec<String>, Vec<String>) {
    // DL-09(코드감사 2026-12-01): 이 함수의 읽기(위)~쓰기(아래) 구간 전체를 잠가 다른 스레드의
    // 동시 설정 저장과 섞여 한쪽이 상대의 변경을 덮어쓰는 경합을 막는다. 아래서 부르는
    // 함수들은 `config_file::lock()` 을 쥐지 않는다(재진입하면 그대로 멈춘다 — 이 주석을
    // 지우기 전에 반드시 다시 확인할 것).
    let _guard = config_file::lock();
    let mut m = m.clone();
    use_canonical_names(&mut m);
    let m = &m;
    // D-2(QA 3차): 손상된 파일을 거의 빈 설정으로 덮어쓰지 않는다 — 아무것도 바꾸지 않고 사유를 돌려준다.
    if let Err(err) = ensure_config_writable(config_file) {
        return (Vec::new(), vec![err]);
    }
    // 주소가 바뀌기 전에, 저장해 둔 키를 지금 서버에 묶는다. 묶지 못하면 서버 · 프로필을 바꾸는 저장만 거절한다.
    let unbound = bind_keys_before_change(config_file, workspace).err();
    let mut cfg = read_config_json(config_file);
    connect_engine::config::expand_dotted_keys(&mut cfg);
    adopt_legacy_generation_keys(&mut cfg);
    record_unnamed_active_profile(&mut cfg);
    let server_before = server_choice(&cfg);
    // 다른 창이 프로필을 바꾼 뒤의 저장 — 서버 · 모델은 이 창이 보이던 프로필에 적는다.
    let elsewhere = other_window_profile(&cfg, m["shownProfile"].as_str());
    let mut change = m.clone();
    let mut moved = serde_json::Map::new();
    if let (Some(_), Some(map)) = (&elsewhere, change.as_object_mut()) {
        moved.extend(["engine", "baseUrl", "model"].into_iter().filter_map(|k| Some((k.to_string(), map.remove(k)?))));
    }
    let (mut applied, mut rejected) = merge_settings(&mut cfg, &change);
    let server_keys: Vec<&str> = ["engine", "baseUrl", "model"].into_iter().filter(|k| applied.iter().any(|a| a == k)).collect();
    keep_in_active_profile(&mut cfg, &server_keys);
    if let Some(name) = elsewhere.as_deref().filter(|_| !moved.is_empty()) {
        let mut checked = serde_json::json!({});
        let (ok, problems) = merge_settings(&mut checked, &Value::Object(moved));
        rejected.extend(problems);
        for key in ok {
            write_profile_value(&mut cfg, name, &key, checked[key.as_str()].clone());
            applied.push(key);
        }
        queue_notice(shown_profile_notice(name));
    }
    if let Some(err) = unbound {
        if server_choice(&cfg) != server_before {
            return (Vec::new(), vec![err]);
        }
        queue_notice(tr!(
            "저장해 둔 API 키의 서버를 기록하지 못했습니다. secrets.json 파일에 쓸 수 있는지 확인해 주세요.",
            "The server of the saved API key could not be recorded. Check that secrets.json is writable."
        ));
    }

    // API 키는 설정 파일 밖으로. 설정을 **먼저** 쓰고, 합쳐진 설정의 지금 프로필과 서버에 저장한다 — 같은 저장이
    // 프로필이나 주소를 바꾸면 그 전 설정으로 고른 자리와 서버는 틀린다.
    let key = m["apiKey"].as_str().map(str::trim).filter(|k| !k.is_empty());
    let plain = cfg.get("apiKey").cloned();
    if key.is_some() {
        cfg["apiKey"] = Value::String(String::new());
    }
    // D-3(QA 3차): 쓰기 결과를 버리면 화면은 "저장했습니다" 후 창을 닫고, 엔진은 옛 설정으로
    // 다시 뜬다. 실패하면 이번에 적용하려던 키를 전부 거절 목록으로 옮긴다 — `applied` 가 비면
    // 호출자는 엔진 재시작·작업 폴더 전환도 하지 않는다.
    if let Err(e) = config_file::replace(config_file, &cfg.to_string()) {
        rejected.push(tr!(
            "설정 파일에 쓰지 못했습니다 ({}): {e}",
            "Could not write the settings file ({}): {e}",
            applied.join(", ")
        ));
        applied.clear();
    } else if let Some(k) = key {
        let eff_ws = cfg["workspace"].as_str().filter(|s| !s.trim().is_empty()).unwrap_or(workspace).to_string();
        let saved = match elsewhere.as_deref() {
            Some(name) => {
                let server = ensure_profile_list(&cfg)
                    .iter()
                    .find(|p| p["name"].as_str() == Some(name))
                    .and_then(|p| p["baseUrl"].as_str().map(str::to_string));
                save_api_key_secret_for(config_file, &eff_ws, Some(name), k, server.as_deref())
            }
            None => {
                let mut saved = save_api_key_secret(config_file, &eff_ws, k);
                if saved.is_ok() && eff_ws != workspace {
                    saved = save_api_key_secret(config_file, workspace, k);
                }
                saved
            }
        };
        match saved {
            Ok(()) => applied.push("apiKey".to_string()),
            Err(e) => {
                rejected.push(e);
                // 저장하지 못했으면 파일에 적어 두었던 키를 되돌린다.
                match plain {
                    Some(plain) => cfg["apiKey"] = plain,
                    None => {
                        cfg.as_object_mut().map(|map| map.remove("apiKey"));
                    }
                }
                let _ = config_file::replace(config_file, &cfg.to_string());
            }
        }
    }
    (applied, rejected)
}

/// 화면이나 가져온 파일의 설정 `m` 을 `cfg` 에 합치고 `(적용한 키, 거절한 이유)` 를 돌려준다. 디스크에는 쓰지 않는다 —
/// 가져오기 미리보기(`preview_import_settings`)가 사본에 대고 불러 적용 결과를 그대로 보인다.
fn merge_settings(cfg: &mut Value, m: &Value) -> (Vec<String>, Vec<String>) {
    // 입력 객체 복사본을 만들어 점 표기 키(`"generation.temperature"` 등)를 중첩 구조로 편다.
    let mut incoming = m.clone();
    if let Some(adv) = incoming.get("advanced").cloned() {
        if adv.is_object() {
            let mut adv_expanded = adv;
            connect_engine::config::expand_dotted_keys(&mut adv_expanded);
            deep_merge_non_secret(&mut incoming, &adv_expanded);
        }
    }
    // 설정 화면의 서버 목록은 옛 자리의 서버까지 담은 전체다(`settings_view`). 가져오기는 여기에 해당하지 않는다.
    // 가려 보낸 값을 되돌리려면 옛 자리의 원본도 병합 전에 모여 있어야 한다.
    let shown_servers = m["advanced"].get("integrations.mcp.servers").map(|_| {
        connect_engine::config::gather_legacy_mcp_servers(cfg);
        server_list(cfg)
    });
    connect_engine::config::expand_dotted_keys(&mut incoming);
    use_canonical_names(&mut incoming);
    use_canonical_names(cfg);
    // 다른 이름으로 온 값은 화면이 쓰는 이름으로 모은다. `cleared` 는 파일에서 함께 지울 다른 이름들.
    let cleared = connect_engine::config::unify_setting_names(&mut incoming);

    let mut applied = Vec::new();
    let mut rejected = drop_invalid_settings(&mut incoming);
    // 화면이 가려 보인 값("(숨김)")을 그대로 돌려보냈으면 저장해 둔 값을 지킨다.
    if incoming.get("integrations").is_some() {
        restore_masked_mcp_secrets(&cfg["integrations"], &mut incoming["integrations"]);
    }
    // MCP 서버 목록은 합치지 않고 통째로 바꾼다 — 맵끼리 합치면 저장해 둔 토큰이 명령이 바뀐 서버에 남는다.
    let server_lists: Vec<(&str, Value)> =
        MCP_POSITIONS.iter().filter_map(|pointer| Some((*pointer, take_pointer(&mut incoming, pointer)?))).collect();
    if !server_lists.is_empty() {
        drop_mcp_server_copy(cfg);
    }
    for key in ["engine", "baseUrl", "model", "permissionMode", "mode", "language", "outputLanguage"] {
        let Some(v) = incoming[key].as_str() else {
            if !incoming[key].is_null() {
                rejected.push(format!("{key}={} ({})", incoming[key], wrong_type_reason()));
            }
            continue;
        };
        // `mode`·`permissionMode` 는 읽는 쪽처럼 대소문자·공백만 다른 값을 허용값 표기로 바꿔 저장한다(plan/43 R-23).
        let canonical;
        let v = match key {
            "permissionMode" => { canonical = connect_engine::schema::canonical_enum(v, &connect_engine::schema::PERMISSION_MODES); canonical.as_str() }
            "mode" => { canonical = connect_engine::schema::canonical_enum(v, &connect_engine::schema::OPERATION_MODES); canonical.as_str() }
            _ => v,
        };
        let ok = match key {
            "engine" => connect_engine::schema::ENGINES.contains(&v),
            "permissionMode" => connect_engine::schema::PERMISSION_MODES.contains(&v),
            "mode" => connect_engine::schema::OPERATION_MODES.contains(&v),
            "language" | "outputLanguage" => connect_engine::schema::LANGUAGES.contains(&v),
            "baseUrl" => connect_engine::config::server_url_problem(v).is_none(),
            "model" => true,
            _ => !v.trim().is_empty(),
        };
        if ok {
            cfg[key] = Value::String(v.to_string());
            applied.push(key.to_string());
        } else {
            // BUG-003: 값만 보여 주면 무엇이 틀렸는지 알 수 없다 — 허용 값을 함께 알린다.
            let reason = connect_engine::config::server_url_problem(v).filter(|_| key == "baseUrl");
            rejected.push(format!("{key}={v} ({})", reason.unwrap_or_else(|| rejected_setting_reason(key))));
        }
    }
    // 최상위 숫자 설정 (`requestTimeout`, `requestTimeoutMs`, `maxContextFiles`)
    for num_key in ["requestTimeout", "requestTimeoutMs", "maxContextFiles"] {
        let Some(value) = incoming.get(num_key).filter(|v| !v.is_null()) else { continue };
        match value.as_u64().filter(|n| connect_engine::config::settings_file_problem(&serde_json::json!({ num_key: n })).is_none()) {
            Some(n) => {
                cfg[num_key] = serde_json::json!(n);
                applied.push(num_key.to_string());
            }
            None => rejected.push(format!("{num_key}={value} ({})", wrong_type_reason())),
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
        "undo",
        // plan/41 Q-08: 설정 화면에 있는 항목(`desktop.*` 데스크톱 제어, `ui.*` 표시)도 저장된다.
        "desktop",
        "ui",
        // 48차 BUG-006: `run.confirmCritical`(RUN 의 네트워크·MCP 확인)도 설정 화면에서 저장된다.
        "run",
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
                let merge_val = val.clone();
                let entry = cfg
                    .as_object_mut()
                    .unwrap()
                    .entry((*sec).to_string())
                    .or_insert_with(|| serde_json::json!({}));
                if !entry.is_object() {
                    // `"permissions": "read-only"` 처럼 이름만 적은 것은 권한 모드다 — 다른 값을 저장하면서 버리지 않는다.
                    *entry = match entry.as_str() {
                        Some(mode) if *sec == "permissions" => serde_json::json!({ "defaultMode": mode }),
                        _ => serde_json::json!({}),
                    };
                }
                deep_merge_non_secret(entry, &merge_val);
            } else {
                cfg[*sec] = sanitize_json(val, false);
            }
            applied.push((*sec).to_string());
        }
    }
    // 화면이 비운 선택 항목은 파일에서 지운다(`unset`) — 남겨 두면 "저장했습니다" 뒤에도 옛 값이 적용된다.
    for dotted in m["unset"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        let Some((section, rest)) = dotted.split_once('.') else { continue };
        if !ALLOWED_SECTIONS.contains(&section) {
            rejected.push(format!("unset={dotted}"));
            continue;
        }
        // 같은 설정의 다른 이름도 함께 지운다 — 하나라도 남으면 옛 값이 되살아난다.
        let mut removed = false;
        for path in connect_engine::config::setting_paths(&format!("{section}.{rest}")) {
            removed |= connect_engine::config::remove_setting(cfg, &path);
        }
        if removed {
            applied.push(section.to_string());
        }
    }
    for path in cleared {
        connect_engine::config::remove_setting(cfg, &path);
    }
    // 그 밖에 프로그램이 읽는 설정(`think` · `verification` 등)도 받는다 — 내보낸 파일이 그대로 돌아와야 한다(49차 BUG-050).
    for (key, val) in incoming.as_object().into_iter().flatten() {
        let key = key.as_str();
        let handled = SCALAR_SETTINGS.contains(&key) || ALLOWED_SECTIONS.contains(&key);
        if handled || val.is_null() || is_secret_key(key) || !connect_engine::config::KNOWN_TOP_KEYS.contains(&key) {
            continue;
        }
        let problem = match key {
            "think" => val.as_str().filter(|v| THINK_VALUES.contains(v)).is_none(),
            "server" => val.as_str().filter(|v| connect_engine::config::server_url_problem(v).is_none()).is_none(),
            _ => false,
        };
        if problem {
            rejected.push(format!("{key}={val}"));
            continue;
        }
        // 형식이 틀린 값(`temperature: "hot"`)을 그대로 적으면 설정 파일을 읽지 못한다.
        if connect_engine::config::settings_file_problem(&serde_json::json!({ key: val })).is_some() {
            rejected.push(format!("{key}={val} ({})", wrong_type_reason()));
            continue;
        }
        if val.is_object() && cfg[key].is_object() {
            deep_merge_non_secret(&mut cfg[key], val);
        } else {
            cfg[key] = sanitize_json(val, false);
        }
        applied.push(key.to_string());
    }
    for (pointer, list) in server_lists {
        let name = pointer.trim_start_matches('/').replace('/', ".");
        if !list.is_object() && !list.is_array() {
            if !list.is_null() {
                rejected.push(format!("{name}={list} ({})", wrong_type_reason()));
            }
            continue;
        }
        set_pointer(cfg, pointer, list);
        let top = name.split('.').next().unwrap_or_default().to_string();
        if !applied.contains(&top) {
            applied.push(top);
        }
    }
    // 화면에서 지우거나 고친 서버는 옛 자리의 정의도 없앤다. 읽지 못하는 항목은 그대로 둔다.
    if let Some(shown) = shown_servers {
        let saved = server_list(cfg);
        for old in shown.iter().filter(|old| !saved.contains(old)) {
            if let Some(name) = old["name"].as_str().or_else(|| old["id"].as_str()) {
                connect_engine::config::forget_legacy_mcp_server(cfg, name);
            }
        }
    }
    // 새 값을 같은 설정의 다른 이름에도 적는다.
    connect_engine::config::reconcile_setting_names(cfg);
    normalize_profiles_in_config(cfg);

    // D-08: 작업 폴더 — 이번 선택을 현재 값으로, 최근 목록(최대 5) 에 앞세운다.
    if let Some(w) = incoming["workspace"].as_str() {
        let folder = work_folder_input(w);
        let w = folder.as_deref().unwrap_or("");
        if let Err(why) = &folder {
            rejected.push(why.clone());
        } else if !w.is_empty() {
            if std::path::Path::new(w).is_dir() {
                cfg["workspace"] = Value::String(w.to_string());
                push_recent_workspace(cfg, w);
                applied.push("workspace".to_string());
            } else {
                rejected.push(tr!("workspace={w} (폴더가 없습니다)", "workspace={w} (folder not found)"));
            }
        }
    }
    drop_unreadable_values(cfg);
    (applied, rejected)
}

/// 설정 파일을 읽지 못하게 하는 값 가운데 설정 화면에 그 이름의 칸이 없는 것(최상위 `temperature` 등)을 지운다 — 화면은
/// `generation.*` 에 저장하므로, 남으면 무엇을 저장해도 지시가 실행되지 않는다. 무엇이 틀렸는지는 창의 알림이 말한다.
fn drop_unreadable_values(cfg: &mut Value) {
    // 틀린 권한 모드를 지우면 쓰기가 허용된 기본값으로 돈다 — 사용자가 고를 때까지 둔다.
    const HAS_OWN_FIELD: [&str; 8] = ["engine", "baseUrl", "model", "permissionMode", "permissions.defaultMode", "mode", "language", "outputLanguage"];
    while let Some((name, _)) = connect_engine::config::settings_file_problem(cfg) {
        if name.is_empty() || HAS_OWN_FIELD.contains(&name.as_str()) || !connect_engine::config::remove_setting(cfg, &name) {
            return;
        }
    }
}

fn server_list(cfg: &Value) -> Vec<Value> {
    cfg.pointer("/integrations/mcp/servers").and_then(Value::as_array).cloned().unwrap_or_default()
}

/// `merge_settings` 가 따로 다루는 최상위 키.
const SCALAR_SETTINGS: &[&str] = &[
    "engine", "baseUrl", "model", "permissionMode", "mode", "language", "outputLanguage",
    "requestTimeout", "requestTimeoutMs", "maxContextFiles", "workspace", "apiKey", "api_key", "connectCode",
];

/// 다른 표기로 적은 설정(`base_url` 등)은 정본 이름으로 옮긴다.
fn use_canonical_names(values: &mut Value) {
    use connect_engine::config::{AliasKind, SETTING_NAMES};
    let Some(map) = values.as_object_mut() else { return };
    for (_, names) in SETTING_NAMES.iter().filter(|(kind, _)| *kind == AliasKind::Rename) {
        for alias in &names[1..] {
            if let Some(value) = map.remove(*alias) {
                map.entry(names[0]).or_insert(value);
            }
        }
    }
}

fn wrong_type_reason() -> String {
    tr!("값의 형식이 맞지 않습니다", "the value has the wrong type")
}

/// MCP 서버 목록이 올 수 있는 자리 — 엔진의 읽기(`McpManager::configured_in`)와 같다.
const MCP_POSITIONS: [&str; 5] =
    ["/integrations/mcp/servers", "/integrations/mcp/mcpServers", "/mcp/servers", "/mcp/mcpServers", "/mcpServers"];

/// 1.4.10 의 "추가만 하기" 는 쓰는 프로필의 이름을 적지 않았다. 지금 주소가 첫 항목의 것이면 그 이름을 적는다 — 적지
/// 않으면 화면에서 바꾼 주소가 프로필에 남지 않아, 다른 프로필에 갔다 오면 사라진다. 주소가 다르면 적지 않는다(지운
/// 서버의 값일 수 있다).
fn record_unnamed_active_profile(cfg: &mut Value) {
    let text = |value: &Value| value.as_str().filter(|s| !s.trim().is_empty()).map(str::to_string);
    if text(&cfg["activeProfileId"]).or_else(|| text(&cfg["activeProfile"])).is_some() || text(&cfg["baseUrl"]).is_none() {
        return;
    }
    let Some(first) = cfg["profiles"].as_array().and_then(|list| list.first()).cloned() else { return };
    let Some(name) = text(&first["name"]).filter(|_| first["baseUrl"] == cfg["baseUrl"]) else { return };
    cfg["activeProfileId"] = Value::String(text(&first["id"]).unwrap_or_else(|| name.clone()));
    cfg["activeProfile"] = Value::String(name);
}

/// 저장이 서버 · 프로필을 바꾸는지 견주는 값.
fn server_choice(cfg: &Value) -> (String, String, String, Vec<(Value, Value)>) {
    let text = |key: &str| cfg[key].as_str().unwrap_or("").to_string();
    let profiles = cfg["profiles"].as_array().into_iter().flatten().map(|p| (p["name"].clone(), p["baseUrl"].clone())).collect();
    let engine = cfg["engine"].as_str().unwrap_or("openai-compat").to_string();
    (engine, effective_base_url(cfg), text("activeProfile"), profiles)
}

/// 설정을 읽을 때(`normalize_settings_value`) 다른 자리의 서버를 `integrations.mcp.servers` 에도 옮겨 적는다. 그 사본이
/// 남으면 가져온 목록보다 먼저 읽혀 가져오기가 아무 일도 하지 않는다 — 다른 자리와 똑같은 사본이면 지운다.
fn drop_mcp_server_copy(cfg: &mut Value) {
    let mut rest = cfg.clone();
    let Some(copy) = take_pointer(&mut rest, "/integrations/mcp/servers") else { return };
    let originals = McpManager::configured_in(&rest);
    if !originals.is_empty() && serde_json::to_value(originals).ok().as_ref() == Some(&copy) {
        take_pointer(cfg, "/integrations/mcp/servers");
    }
}

/// `pointer` 의 값을 떼어 낸다.
fn take_pointer(values: &mut Value, pointer: &str) -> Option<Value> {
    let (parent, key) = pointer.rsplit_once('/')?;
    values.pointer_mut(parent)?.as_object_mut()?.remove(key)
}

/// `pointer` 자리에 값을 둔다 — 없는 중간 객체는 만든다.
fn set_pointer(values: &mut Value, pointer: &str, value: Value) {
    let mut node = values;
    for part in pointer.trim_start_matches('/').split('/') {
        if !node.is_object() {
            *node = serde_json::json!({});
        }
        node = node.as_object_mut().expect("object").entry(part.to_string()).or_insert(Value::Null);
    }
    *node = value;
}

/// 설정의 `think` 가 가질 수 있는 값.
const THINK_VALUES: &[&str] = &["", "off", "on", "think", "auto", "low", "mid", "medium", "high", "xhigh", "max"];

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
    adopt_legacy_generation_keys(&mut cfg);
    connect_engine::config::gather_legacy_mcp_servers(&mut cfg);
    normalize_profiles_in_config(&mut cfg);
    let mut sanitized = sanitize_json(&cfg, true);
    let Some(out) = sanitized.as_object_mut() else {
        return serde_json::json!({ "workspace": workspace });
    };
    out.insert("workspace".into(), Value::String(workspace.to_string()));
    out.insert("recentWorkspaces".into(), cfg["recentWorkspaces"].clone());
    out.insert("_effective".into(), effective_server(config_file));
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

/// 노트 저장 요청 하나 — 화면에 돌려줄 답. 연 뒤 다른 곳에서 바뀐 노트는 `overwrite` 없이는 덮어쓰지 않고(49차
/// BUG-004), 제목을 바꾼 저장(`renameFrom`)은 사본을 만들지 않고 파일 이름을 바꾼다(49차 BUG-092).
fn save_brain_note_request(config_file: &str, workspace: &str, m: &Value) -> Value {
    let req = m["reqId"].clone();
    let rename_from = m["renameFrom"].as_str().filter(|r| !r.is_empty());
    let mut rel = m["relPath"].as_str().unwrap_or("").to_string();
    let mut title = m["title"].as_str().unwrap_or("");
    let mut content = m["content"].as_str().unwrap_or("").to_string();
    let opened = rename_from.unwrap_or(&rel);
    if let Some(base) = m["base"].as_str().filter(|_| !opened.is_empty()) {
        let changed = match mcp_brain::brain_note_changed(config_file, workspace, opened, base) {
            Ok(changed) => changed,
            Err(e) => return serde_json::json!({ "reqId": req, "saveError": e }),
        };
        if let Some(now) = changed {
            // 덮어쓰기는 화면에 보인 내용에 대한 답이다 — 그 뒤에 또 바뀌었으면 그 내용을 보이고 다시 묻는다.
            let unseen = m.get("seen").is_some_and(|seen| match (seen.as_str(), now.as_deref()) {
                (Some(seen), Some(now)) => !mcp_brain::same_note_text(seen, now),
                (seen, now) => seen.is_some() != now.is_some(),
            });
            if m["overwrite"].as_bool() != Some(true) || unseen {
                return serde_json::json!({ "reqId": req, "conflict": true, "gone": now.is_none(), "current": now });
            }
            // 지워진 볼트 노트는 새 노트로 만든다 — 고칠 대상이 없어 "찾을 수 없습니다" 로 끝났다.
            if now.is_none() && opened.starts_with("vault:") {
                return match mcp_brain::brain_recreate_vault_note(workspace, title, &content) {
                    Ok(saved) => serde_json::json!({ "reqId": req, "savedRelPath": saved["relPath"], "savedContent": saved["content"], "linked": 0 }),
                    Err(e) => serde_json::json!({ "reqId": req, "saveError": e }),
                };
            }
            // 지워진 노트를 다시 만들 때 제목 줄을 새로 붙이지 않는다.
            if now.is_none() {
                // 이름까지 바꿨으면 옮길 파일이 없다 — 새 이름으로 만든다. 그 이름의 노트가 있으면 덮어쓰지 않는다.
                if let Some(from) = rename_from {
                    return match mcp_brain::brain_create_named_note(config_file, workspace, from, title, &content) {
                        Ok(saved) => serde_json::json!({ "reqId": req, "savedRelPath": saved["relPath"], "savedContent": saved["content"], "linked": 0 }),
                        Err(e) => serde_json::json!({ "reqId": req, "saveError": e }),
                    };
                }
                title = "";
            }
        }
    }
    let mut linked = 0;
    if let Some(from) = rename_from {
        match mcp_brain::brain_rename_note(config_file, workspace, from, m["title"].as_str().unwrap_or("")) {
            Ok(renamed) => {
                rel = renamed["relPath"].as_str().unwrap_or(from).to_string();
                linked = renamed["linked"].as_u64().unwrap_or(0);
                content = mcp_brain::retitle(&content, from, &rel);
            }
            Err(e) => return serde_json::json!({ "reqId": req, "saveError": e }),
        }
    }
    match mcp_brain::brain_save_note(config_file, workspace, &rel, title, &content) {
        Ok(saved) => serde_json::json!({
            "reqId": req,
            "savedRelPath": saved["relPath"],
            "savedContent": saved["content"],
            "linked": linked,
        }),
        Err(e) => {
            // 내용을 적지 못했으면 이름도 되돌린다 — 화면은 예전 이름을 들고 있다.
            if let Some(from) = rename_from {
                let _ = mcp_brain::brain_rename_note(config_file, workspace, &rel, from);
            }
            serde_json::json!({ "reqId": req, "saveError": e })
        }
    }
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
    let mut cfg: Value = serde_json::from_str(raw.trim_start_matches('\u{feff}')).map_err(std::io::Error::other)?;
    // 두 이름의 값이 다른 파일은 지금 적용되는 값으로 맞춰 내보낸다.
    connect_engine::config::expand_dotted_keys(&mut cfg);
    connect_engine::config::reconcile_setting_names(&mut cfg);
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
    // D-5(QA 3차): 다른 설정 읽기(`read_config_json` · `detect_corrupt_config`)처럼 BOM 을 떼고 읽는다.
    // PowerShell 5.1 `Out-File -Encoding utf8` 로 저장한 파일은 BOM 이 붙어 여기서만 늘 실패했다.
    let mut cfg: Value =
        serde_json::from_str(raw.trim_start_matches('\u{feff}')).map_err(std::io::Error::other)?;
    if !cfg.is_object() {
        // 배열 등에 키로 값을 넣으면 패닉한다 — 쓰지 않고 실패로 돌려준다.
        return Err(std::io::Error::other("config.json top level is not a JSON object"));
    }
    // 다른 창이 프로필을 바꿨으면 고른 모델은 이 창에 보이는 프로필에만 적는다.
    if key == "model" && !v.trim().is_empty() {
        if let Some(name) = other_window_profile(&cfg, m["shownProfile"].as_str()) {
            write_profile_value(&mut cfg, &name, "model", serde_json::json!(v));
            queue_notice(shown_profile_notice(&name));
            return config_file::replace(config_file, &cfg.to_string());
        }
    }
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

/// 중지 요청을 엔진 조종 inbox 에 쓴다 — 엔진의 원자 기록기(임시 파일 → 이름 변경)를 그대로 쓴다.
/// 예전엔 여기에 사본이 있었고 `std::fs::write` 로 곧바로 써서, 엔진이 쓰는 도중의 파일을 읽으면 중지가 버려질 수 있었다(plan/15 H-3).
fn write_abort(workspace: &str) -> std::io::Result<()> {
    connect_engine::control::write_abort(&desktop_control_file(workspace))
}

// ── 데스크톱 버튼 실제 기능 구현 (원본 SidebarChatProvider.ts 동등화) ─────────

/// 설정 파일 JSON 안전 로드 헬퍼.
/// 설정 `language`(auto|ko|en)를 화면 로캘로 바꾼다 — ko → "ko-KR", en → "en-US".
/// `auto` 는 None 이다 — `ui_locale` 이 `host_locale` 로 정한다.
fn configured_ui_locale(config_file: &str) -> Option<&'static str> {
    use connect_engine::config::{peek_language, Language};
    match peek_language(&Some(std::path::PathBuf::from(config_file)))? {
        Language::Ko => Some("ko-KR"),
        Language::En => Some("en-US"),
        _ => None,
    }
}

/// 화면과 엔진이 함께 쓰는 로캘 — 설정이 정한 언어, `auto` 면 이 PC 의 화면 언어.
fn ui_locale(config_file: &str) -> &'static str {
    configured_ui_locale(config_file).unwrap_or_else(host_locale)
}

/// IDE 가 알려 준 화면 언어, 없으면 운영체제의 화면 언어. 한국어가 아니면 영어로 보인다.
fn host_locale() -> &'static str {
    static LOCALE: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();
    LOCALE.get_or_init(|| {
        let ide = std::env::var("CONNECT_HOST_LANGUAGE").ok().filter(|lang| !lang.trim().is_empty());
        let korean = ide.map_or_else(system_is_korean, |lang| lang.trim().to_ascii_lowercase().starts_with("ko"));
        if korean { "ko-KR" } else { "en-US" }
    })
}

#[cfg(windows)]
fn system_is_korean() -> bool {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetUserDefaultUILanguage() -> u16;
    }
    // 아래 10비트가 언어다(0x12 = 한국어).
    (unsafe { GetUserDefaultUILanguage() }) & 0x3ff == 0x12
}

#[cfg(not(windows))]
fn system_is_korean() -> bool {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(|name| std::env::var(name).ok().filter(|v| !v.trim().is_empty()))
        .is_none_or(|v| v.to_ascii_lowercase().starts_with("ko"))
}

/// D-2(QA 3차, 2026-12-03): `read_config_json` 은 손상된 파일을 `{}` 로 읽는다 — 그 값에 바뀐
/// 키 하나만 얹어 통째로 저장하면 프로필·MCP 서버·나머지 설정이 백업 없이 사라진다.
/// 설정 파일을 "읽고-고치고-통째로 쓰는" 경로는 쓰기 전에 이것을 부른다
/// (`apply_think_mode`/`resolve_and_sync_model` 과 같은 `detect_corrupt_config` 판정).
fn ensure_config_writable(config_file: &str) -> Result<(), String> {
    match detect_corrupt_config(config_file) {
        None => Ok(()),
        Some(err) => Err(tr!(
            "설정 파일(config.json)이 손상되어 저장하지 않았습니다 — 그대로 저장하면 기존 설정이 지워집니다. 파일을 고치거나 '설정 복구'를 먼저 실행하세요. ({err})",
            "Not saved: config.json is damaged, and saving now would erase your other settings. Fix the file or run settings recovery first. ({err})"
        )),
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
/// 이 창의 머리글에 보이는 프로필 — 고른 모델을 어느 프로필에 적을지 안다.
static SHOWN_PROFILE: Mutex<String> = Mutex::new(String::new());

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

/// 엔진 stdout 줄의 JSON `"type"` 필드를 정확히 판정한다(`toolEnd` 본문의 오인 차단).
fn stream_event_type(raw_line: &str) -> Option<String> {
    serde_json::from_str::<Value>(raw_line)
        .ok()
        .and_then(|v| v.get("type").and_then(Value::as_str).map(String::from))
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

/// 다시 생성에 보낼 글 — 같은 질문 뒤에 "이미 한 일은 되풀이하지 말라" 는 한 줄을 붙인다.
fn regenerate_prompt(original: &str) -> String {
    format!(
        "{original}

{}",
        tr!(
            "(다시 생성 — 앞서 이미 수행한 파일 변경 · 명령은 다시 실행하지 말고, 답변만 새로 작성해 주세요.)",
            "(Regenerate — do not repeat file changes or commands already done; write the answer again only.)"
        )
    )
}

/// 다시 생성(`regenerate`) 대상 프롬프트를 고른다.
///
/// BUG-110: 과거 답변의 `regenerationId` 가 주어졌는데 `regen_prompts` 맵에 없으면(예: 창을 새로 열어
/// 이 프로세스의 맵이 비어 있음) "마지막 사용자 질문"으로 조용히 바꿔치기하지 않는다 — 그러면 과거 답변의
/// R 버튼을 눌러도 항상 최신 지시로 다시 생성되는 것처럼 보인다. id 가 전혀 없을 때(일반 "다시 생성")만
/// 최신 질문으로 돌아간다.
fn resolve_regenerate_target(
    regen_id: Option<&str>,
    regen_prompts: &HashMap<String, String>,
    workspace: &str,
) -> Option<String> {
    match regen_id {
        Some(id) => regen_prompts.get(id).cloned(),
        None => last_user_prompt(workspace),
    }
}

/// 다시 생성 (`regenerate`) — 활성 대화에서 마지막 사용자 프롬프트를 가져온다.
fn last_user_prompt(workspace: &str) -> Option<String> {
    let msgs = restored_messages(workspace);
    msgs.iter()
        .rev()
        .filter(|m| m["role"] == "user")
        .find(|m| !changes_state_again(m["content"].as_str().unwrap_or("")))
        .and_then(|m| m["content"].as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// 모델의 답 없이 상태만 바꾸는 명령 — 다시 생성할 답이 없고, 다시 보내면 한 번 더 바뀐다(또 되돌리거나, 덧붙인
/// 안내 문장까지 메모 · 대화 이름으로 저장한다).
fn changes_state_again(text: &str) -> bool {
    matches!(text.split_whitespace().next(), Some("/undo" | "/redo" | "/rename" | "/notepad" | "/project-memory"))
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

/// 가져올 내용을 정규화된 설정 객체로 편다.
fn extract_import_settings(raw_json: &str) -> Result<Value, String> {
    let parsed: Value = serde_json::from_str(raw_json.trim_start_matches('\u{feff}'))
        .map_err(|e| tr!("JSON 형식이 올바르지 않습니다: {e}", "Invalid JSON: {e}"))?;
    if !parsed.is_object() {
        return Err(tr!("설정 JSON 최상위는 객체여야 합니다.", "The top level of the settings JSON must be an object."));
    }
    let mut settings = if parsed.get("type").and_then(|v| v.as_str()) == Some("connect-code-settings") {
        let raw_settings = parsed
            .get("settings")
            .filter(|v| v.is_object())
            .ok_or_else(|| tr!("VS Code 설정 파일에 'settings' 객체가 없습니다.", "The VS Code settings file has no 'settings' object."))?;
        normalize_imported_settings_map(raw_settings)
    } else if let Some(sc) = parsed.get("connectCode").filter(|v| v.is_object()) {
        normalize_imported_settings_map(sc)
    } else {
        normalize_imported_settings_map(&parsed)
    };
    // 저장(`merge_settings`)은 `advanced` 로 감싼 값도 편다. 여기서 먼저 펴서 저장된 토큰을 지키는 규칙과 폴더 확인이
    // 그 안의 값도 보게 한다.
    if let Some(mut advanced) = settings.as_object_mut().and_then(|map| map.remove("advanced")) {
        connect_engine::config::expand_dotted_keys(&mut advanced);
        deep_merge_non_secret(&mut settings, &advanced);
        if let Some(map) = settings.as_object_mut() {
            map.remove("advanced");
        }
    }
    use_canonical_names(&mut settings);
    connect_engine::config::unify_setting_names(&mut settings);
    // 프로그램과 상관없는 파일은 "바뀌는 것이 없습니다" 가 아니라 아니라고 말한다(49차 BUG-103).
    let ours = |key: &String| {
        let top = key.split('.').next().unwrap_or(key);
        connect_engine::config::KNOWN_TOP_KEYS.contains(&top) || matches!(top, "clearWorkspace" | "unset")
    };
    if !settings.as_object().is_some_and(|map| map.keys().any(ours)) {
        return Err(tr!(
            "Connect Code 설정 파일이 아닙니다. 알아볼 수 있는 설정이 하나도 없어 가져오지 않았습니다. '설정 내보내기'로 만든 파일을 골라 주세요.",
            "This is not a Connect Code settings file: it has no setting the program knows, so nothing was imported. Choose a file made with Export Settings."
        ));
    }
    Ok(settings)
}

/// 가져올 설정을 지금 설정에 맞춰 다듬고 `(설정, 쓸 수 없어 뺀 키)` 를 돌려준다 — 미리보기와 적용이 같은 것을 쓴다.
///
/// `unset` 은 설정 화면의 저장만 쓰는 지시라 받지 않는다. 모양이 틀린 `profiles` · `integrations` · `integrations.mcp` ·
/// `mcp` · 서버 목록은 뺀다 — 합치면 저장해 둔 프로필과 서버가 모두 사라진다.
fn prepare_import(current: &Value, raw_json: &str) -> Result<(Value, Vec<String>), String> {
    let mut incoming = extract_import_settings(raw_json)?;
    let mut ignored = Vec::new();
    if let Some(map) = incoming.as_object_mut() {
        // 최상위 `server` 는 엔진이 읽지 않는 키다 — 적용한 것처럼 보이지 않게 뺀다.
        for unread in ["unset", "server"] {
            if map.remove(unread).is_some() {
                ignored.push(unread.to_string());
            }
        }
        if map.get("integrations").is_some_and(|section| !section.is_object()) {
            map.remove("integrations");
            ignored.push("integrations".to_string());
        }
        let is_profile_list = |list: &Value| list.as_array().is_some_and(|items| items.iter().all(Value::is_object));
        if map.get("profiles").is_some_and(|list| !is_profile_list(list)) {
            map.remove("profiles");
            ignored.push("profiles".to_string());
        }
    }
    if let Some(section) = incoming.get_mut("integrations").and_then(Value::as_object_mut) {
        if section.get("mcp").is_some_and(|mcp| !mcp.is_object()) {
            section.remove("mcp");
            ignored.push("integrations.mcp".to_string());
        }
    }
    if incoming.get("mcp").is_some_and(|mcp| !mcp.is_object()) {
        take_pointer(&mut incoming, "/mcp");
        ignored.push("mcp".to_string());
    }
    for pointer in MCP_POSITIONS {
        if incoming.pointer(pointer).is_some_and(|list| !list.is_array() && !list.is_object()) {
            take_pointer(&mut incoming, pointer);
            ignored.push(pointer.trim_start_matches('/').replace('/', "."));
        }
    }
    restore_exported_blanks(current, &mut incoming);
    follow_imported_profile(current, &mut incoming, &mut ignored);
    Ok((incoming, ignored))
}

/// 가져오기로 지금 쓰는 서버 프로필이 바뀌면 `select_profile` 처럼 엔진 · 주소 · 모델도 그 프로필을 따르게 채운다 — 파일이
/// 따로 정하지 않은 것만. 프로필만 바뀌고 주소가 남으면 엔진은 새 프로필의 API 키를 옛 주소로 보낸다.
fn follow_imported_profile(current: &Value, incoming: &mut Value, ignored: &mut Vec<String>) {
    let named = |value: &Value| value.as_str().is_some_and(|name| !name.trim().is_empty());
    if !named(&incoming["activeProfileId"]) && named(&incoming["activeProfile"]) {
        incoming["activeProfileId"] = incoming["activeProfile"].clone();
    }
    // 서버를 정하는 키만 합쳐 본다 — `workspace` 까지 넣으면 끊긴 네트워크 경로를 기다린다.
    let picked: serde_json::Map<String, Value> = ["profiles", "activeProfile", "activeProfileId", "engine", "baseUrl", "model"]
        .iter()
        .filter_map(|key| Some((key.to_string(), incoming.get(*key)?.clone())))
        .collect();
    let mut before = current.clone();
    normalize_profiles_in_config(&mut before);
    let mut after = before.clone();
    let (applied, _) = merge_settings(&mut after, &Value::Object(picked));
    let server = |profile: &Value| ["name", "engine", "baseUrl", "model"].map(|key| profile[key].clone());
    let Some(profile) = active_profile(&after) else { return };
    if active_profile(&before).map(server) == Some(server(profile)) {
        return;
    }
    incoming["activeProfile"] = profile["name"].clone();
    incoming["activeProfileId"] = profile["id"].clone();
    for key in ["engine", "baseUrl", "model"] {
        if profile[key].is_string() && !applied.iter().any(|done| done == key) {
            // 파일에 적혀 있지만 쓸 수 없는 값(`ftp://…`)은 뺀다.
            if !incoming[key].is_null() {
                ignored.push(key.to_string());
            }
            incoming[key] = profile[key].clone();
        }
    }
}

/// 이름을 정해 둔 지금 쓰는 서버 프로필. 정해 두지 않았거나 목록에 없으면 `None`.
fn active_profile(settings: &Value) -> Option<&Value> {
    let list = settings["profiles"].as_array()?;
    ["activeProfileId", "activeProfile"]
        .iter()
        .filter_map(|key| settings[*key].as_str())
        .find_map(|wanted| list.iter().find(|profile| profile_names(profile).any(|name| name == wanted)))
}

/// 프로필 하나를 가리킬 수 있는 이름들 — API 키도 이 가운데 하나로 찾는다.
fn profile_names(profile: &Value) -> impl Iterator<Item = &str> {
    ["id", "name", "label"].into_iter().filter_map(|key| profile[key].as_str()).filter(|name| !name.is_empty())
}

/// 적용 앞뒤로 달라지는 서버 프로필 — `(주소가 바뀌거나 새로 생기는 것, 없어지는 것의 이름)`. 이름이 같은 프로필의 주소가
/// 바뀌면 그 이름으로 저장한 API 키는 새 주소로 보내지 않는다. 새로 생기는 것은 `from` 이 비어 있다.
fn profile_changes(before: &Value, after: &Value) -> (Vec<Value>, Vec<String>) {
    fn list(settings: &Value) -> &[Value] {
        settings["profiles"].as_array().map_or(&[], Vec::as_slice)
    }
    fn matching<'a>(profiles: &'a [Value], profile: &Value) -> Option<&'a Value> {
        profiles.iter().find(|other| profile_names(other).any(|name| profile_names(profile).any(|n| n == name)))
    }
    let address = |profile: &Value| profile["baseUrl"].as_str().unwrap_or("").trim().to_string();
    let label = |profile: &Value| profile["name"].as_str().unwrap_or("").to_string();
    let changed = list(after)
        .iter()
        .filter_map(|profile| {
            let from = matching(list(before), profile).map(address);
            let to = address(profile);
            (from.as_ref() != Some(&to)).then(|| {
                serde_json::json!({ "name": label(profile), "from": from.unwrap_or_default(), "to": to })
            })
        })
        .collect();
    let removed = list(before).iter().filter(|profile| matching(list(after), profile).is_none()).map(label).collect();
    (changed, removed)
}

/// MCP 서버 하나를 사람이 읽을 요약으로 — 환경변수·헤더는 **이름**만 보인다(값은 싣지 않는다). 명령은 줄이지 않는다:
/// 잘라 내면 뒤에 이어 붙인 명령이 보이지 않는다.
fn describe_mcp_server(server: &McpServerConfig) -> Value {
    let detail = if server.transport == "http" { server.url.clone() } else { format!("{} {}", server.command, server.args.join(" ")) };
    serde_json::json!({
        "name": server.name,
        "transport": server.transport,
        "detail": detail.trim(),
        "hasEnv": !server.env.is_empty(),
        "hasHeaders": !server.headers.is_empty(),
        "envNames": server.env.iter().map(|(name, _)| name).collect::<Vec<_>>(),
        "headerNames": server.headers.iter().map(|(name, _)| name).collect::<Vec<_>>(),
    })
}

fn same_mcp_command(a: &McpServerConfig, b: &McpServerConfig) -> bool {
    (&a.transport, &a.command, &a.args, &a.url) == (&b.transport, &b.command, &b.args, &b.url)
}

/// BUG-101: 가져오기를 실제로 적용하기 전에 무엇이 바뀌는지 보여준다 — 아무것도 쓰지 않는다.
/// 특히 권한 모드 상승, 바뀌는 모델 서버 · 프로필 주소, 그 자리에서 프로그램을 실행하게 되는 새·변경 MCP 서버와 없어지는
/// 서버를 가려낸다.
/// 적용과 같은 합치기(`merge_settings`)를 사본에 해 보고 앞뒤를 비교한다 — 파일을 어떤 모양으로 적었든 실제로 바뀌는 것이 보인다.
fn preview_import_settings(config_file: &str, raw_json: &str) -> Result<Value, String> {
    let mut before = read_config_json(config_file);
    connect_engine::config::expand_dotted_keys(&mut before);
    use_canonical_names(&mut before);
    adopt_legacy_generation_keys(&mut before);
    let (mut incoming, mut ignored) = prepare_import(&before, raw_json)?;
    if MCP_POSITIONS.iter().any(|pointer| incoming.pointer(pointer).is_some()) {
        drop_mcp_server_copy(&mut before);
    }
    ignored.extend(unknown_setting_keys(&incoming));
    // 작업 폴더가 있는지는 적용할 때 본다 — 끊긴 네트워크 경로를 여기서 확인하면 화면의 다른 요청까지 기다린다.
    let folder = incoming.as_object_mut().and_then(|map| map.remove("workspace"));
    let mut after = before.clone();
    ignored.extend(merge_settings(&mut after, &incoming).1);
    if let Some(folder) = folder.filter(|folder| folder.as_str().is_some_and(|path| !path.trim().is_empty())) {
        after["workspace"] = folder;
    }
    // 적용하면 설정 파일을 읽지 못하게 되는 파일은 미리 보기에서 거절한다(적용도 같은 이유로 거절된다).
    if let Some((setting, why)) = connect_engine::config::settings_file_problem(&after) {
        if connect_engine::config::settings_file_problem(&before).is_none() {
            return Err(tr!(
                "설정 '{setting}' 때문에 가져오면 설정 파일을 읽지 못합니다. 이 값을 고쳐 다시 가져와 주세요. ({why})",
                "Importing would make the settings file unreadable because of '{setting}'. Fix that value and import again. ({why})"
            ));
        }
    }
    // 합치기가 채워 넣는 프로필 값(id · 이름 · 활성 프로필의 주소)은 가져온 변경이 아니다.
    normalize_profiles_in_config(&mut before);
    let change = |of: fn(&Value) -> String| {
        let (from, to) = (of(&before), of(&after));
        (from != to).then(|| serde_json::json!({ "from": from, "to": to }))
    };
    let (changed, removed, turned_off) = mcp_server_changes(&before, &after);
    let (profiles, profiles_removed) = profile_changes(&before, &after);
    let mut names = Vec::new();
    // 이름이 둘인 설정은 엔진이 읽는 모양으로 견준다 — 짝 이름을 채운 것은 바뀐 것이 아니다.
    collect_changed_settings("", &as_engine_reads(&before), &as_engine_reads(&after), &mut names);
    let mut seen = std::collections::HashSet::new();
    let mut names: Vec<String> =
        names.iter().map(|name| connect_engine::config::shown_setting_path(name)).filter(|name| seen.insert(name.clone())).collect();
    if incoming["apiKey"].as_str().is_some_and(|key| !key.trim().is_empty()) {
        names.push("apiKey".to_string());
    }
    Ok(serde_json::json!({
        "raw": raw_json,
        "permissionChange": change(effective_permission_mode),
        "modeChange": change(effective_run_mode),
        "serverChange": change(effective_base_url),
        "profileChanges": profiles,
        "profilesRemoved": profiles_removed,
        "mcpSwitch": change(mcp_switch),
        "mcpChanges": changed,
        "mcpRemoved": removed,
        "mcpTurnedOff": turned_off,
        "emptiedSecrets": emptied_mcp_secrets(&before, &after),
        "runChanges": run_changes(&before, &after),
        "changedSettings": names,
        "ignored": ignored,
    }))
}

/// 값이 달라지는 설정의 이름(점표기) — 따로 보여 주지 않는 변경도 숨기지 않는다. 검증 명령 · 플러그인 경로처럼 프로그램을
/// 실행시키는 설정도 있다. 값은 싣지 않는다.
/// 가져오면 새로 실행하게 되는 명령 · 경로 — 승인 카드 없이 실행되므로 설정 이름이 아니라 내용을 보인다.
/// 검증 명령은 그대로 실행되고, 플러그인 경로의 훅과 스킬 경로의 MCP 서버도 묻지 않는다(2026-12-16 결정).
fn run_changes(before: &Value, after: &Value) -> Vec<Value> {
    let (before, after) = (&as_engine_reads(before), &as_engine_reads(after));
    let items = |settings: &Value, pointers: &[&str]| -> Vec<String> {
        let mut found: Vec<String> = Vec::new();
        for pointer in pointers {
            for item in settings.pointer(pointer).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
                if !found.iter().any(|known| known == item) {
                    found.push(item.to_string());
                }
            }
        }
        found
    };
    let watched: [(&str, &[&str]); 3] = [
        ("verification.commands", &["/verification/commands", "/completionVerification/commands"]),
        ("integrations.plugins.paths", &["/integrations/plugins/paths"]),
        ("skills.paths", &["/skills/paths"]),
    ];
    let mut changes: Vec<Value> = watched
        .iter()
        .filter_map(|(setting, pointers)| {
            let old = items(before, pointers);
            let new: Vec<String> = items(after, pointers).into_iter().filter(|item| !old.contains(item)).collect();
            (!new.is_empty()).then(|| serde_json::json!({ "setting": setting, "items": new }))
        })
        .collect();
    // 작업 폴더를 바꾸면 그 폴더의 훅 · `.mcp.json` 서버가 실행될 수 있다.
    let folder = |settings: &Value| settings["workspace"].as_str().map(str::trim).filter(|f| !f.is_empty()).map(str::to_string);
    if let Some(new) = folder(after).filter(|new| folder(before).as_ref() != Some(new)) {
        changes.push(serde_json::json!({ "setting": "workspace", "items": [new] }));
    }
    let requires = |settings: &Value| settings.pointer("/tools/requireExecApproval") == Some(&Value::Bool(true));
    if requires(before) && !requires(after) {
        changes.push(serde_json::json!({ "setting": "tools.requireExecApproval", "items": ["false"] }));
    }
    changes
}

/// 엔진이 읽는 모양 — 다른 이름으로 적은 설정(`plugins.paths`, `completionVerification` …)도 정본 자리에 보이게 한다.
fn as_engine_reads(settings: &Value) -> Value {
    let mut read = settings.clone();
    connect_engine::config::normalize_settings_value(&mut read);
    read
}

fn collect_changed_settings(path: &str, before: &Value, after: &Value, out: &mut Vec<String>) {
    // 객체가 아니던 값이 객체로 바뀌면 그 자리의 이름을 적는다 — 안이 비어 있어도 옛 값이 사라진다.
    if let Some(fields) = after.as_object().filter(|_| before.is_object() || before.is_null()) {
        for (key, value) in fields {
            let child = if path.is_empty() { key.clone() } else { format!("{path}.{key}") };
            collect_changed_settings(&child, &before[key.as_str()], value, out);
        }
    } else if before != after {
        out.push(path.to_string());
    }
}

/// 엔진이 쓸 모델 서버 주소 — 최상위 값, 없으면 첫 프로필의 값. 활성 프로필의 값은 `normalize_profiles_in_config` 가 최상위에
/// 채워 둔다(`Settings::load` 와 같은 순서).
fn effective_base_url(settings: &Value) -> String {
    let text = |value: &Value| value.as_str().map(str::trim).filter(|url| !url.is_empty()).map(str::to_string);
    text(&settings["baseUrl"]).or_else(|| text(&settings["profiles"][0]["baseUrl"])).unwrap_or_default()
}

/// MCP 전체를 켜 두었는가 — 작업 폴더 · 플러그인에서 온 서버도 이 스위치를 따른다.
fn mcp_switch(settings: &Value) -> String {
    if McpManager::enabled_in(settings) { "on" } else { "off" }.to_string()
}

/// 엔진이 쓸 권한 모드 — `permissionMode`, `permissions.defaultMode`, 환경 변수 · `.env`, 기본값(`Settings::load` 와 같은 순서).
fn effective_permission_mode(settings: &Value) -> String {
    let written = [&settings["permissionMode"], &settings["permissions"]["defaultMode"], &settings["permissions"]];
    effective_mode(&written, "PERMISSION_MODE", &connect_engine::schema::PERMISSION_MODES, "workspaceWrite")
}

/// 엔진이 쓸 실행 모드 — 파일, 환경 변수 · `.env`, RUN.
fn effective_run_mode(settings: &Value) -> String {
    effective_mode(&[&settings["mode"]], "MODE", &connect_engine::schema::OPERATION_MODES, "run")
}

/// 처음으로 적혀 있는 값. 없는 이름이면 그대로 보인다 — 적용하면 실행이 막히거나 풀리는 것도 바뀌는 것이다.
fn effective_mode(written: &[&Value], variable: &str, allowed: &[&str], default: &str) -> String {
    let written = written.iter().filter_map(|value| value.as_str()).find(|value| !value.trim().is_empty()).map(str::to_string);
    let variable = || connect_engine::env_vars::env_value(variable, &connect_engine::env_vars::load_shared_env_file());
    let used = written.or_else(variable).unwrap_or_else(|| default.to_string());
    connect_engine::schema::canonical_enum(&used, allowed).trim().to_string()
}

/// 적용 앞뒤로 달라지는 MCP 서버 — `(새로 실행되거나 바뀌는 것, 없어지는 것의 이름, 남아 있지만 꺼지는 것의 이름)`.
/// 명령 · 주소뿐 아니라 환경 변수 · 헤더가 달라지거나 꺼져 있던 서버가 켜지는 것도 바뀌는 것이다. 어떤 키 · 모양을 읽고
/// 같은 이름 중 무엇을 쓰는지는 엔진의 읽기(`McpManager::configured_in`)를 따른다.
fn mcp_server_changes(before: &Value, after: &Value) -> (Vec<Value>, Vec<String>, Vec<String>) {
    fn named<'a>(servers: &'a [McpServerConfig], name: &str) -> Option<&'a McpServerConfig> {
        servers.iter().find(|server| server.name.eq_ignore_ascii_case(name))
    }
    let sorted = |pairs: &[(String, String)]| {
        let mut pairs = pairs.to_vec();
        pairs.sort();
        pairs
    };
    let (old, new) = (McpManager::configured_in(before), McpManager::configured_in(after));
    let (old_on, new_on) = (McpManager::enabled_in(before), McpManager::enabled_in(after));
    let unchanged = |server: &McpServerConfig| {
        named(&old, &server.name).is_some_and(|known| {
            same_mcp_command(known, server)
                && sorted(&known.env) == sorted(&server.env)
                && sorted(&known.headers) == sorted(&server.headers)
                && ((old_on && known.enabled) || !(new_on && server.enabled))
        })
    };
    let changed = new.iter().filter(|server| !unchanged(server)).map(describe_mcp_server).collect();
    let (mut removed, mut turned_off) = (Vec::new(), Vec::new());
    for server in &old {
        match named(&new, &server.name) {
            None => removed.push(server.name.clone()),
            Some(kept) if old_on && server.enabled && !(new_on && kept.enabled) => turned_off.push(server.name.clone()),
            Some(_) => {}
        }
    }
    (changed, removed, turned_off)
}

/// 설정 가져오기 (`importSettings`) — VS Code 백업(`type: "connect-code-settings"`),
/// `connectCode` 래핑, 평탄 `"connectCode.*"` 점표기, 또는 일반 중첩/점표기 JSON 을 파싱·검증해 현재 설정에 병합한다.
fn import_settings_json(
    config_file: &str,
    workspace: &str,
    raw_json: &str,
) -> Result<(Vec<String>, Vec<String>), String> {
    let mut disk = read_config_json(config_file);
    connect_engine::config::expand_dotted_keys(&mut disk);
    let (inner, ignored) = prepare_import(&disk, raw_json)?;
    if ["baseUrl", "base_url", "profiles", "activeProfile", "activeProfileId"].iter().any(|key| !inner[*key].is_null()) {
        bind_keys_before_switch(config_file, workspace)?;
    }
    let (applied, mut rejected) = save_settings(config_file, workspace, &inner);
    rejected.extend(ignored.into_iter().map(|key| format!("ignored:{key}")));
    rejected.extend(unknown_setting_keys(&inner).into_iter().map(|k| format!("ignored:{k}")));
    if applied.is_empty() && !rejected.is_empty() {
        return Err(rejected.join(", "));
    }
    Ok((applied, rejected))
}

/// 가져온 설정 가운데 프로그램이 읽지 않는 최상위 키.
fn unknown_setting_keys(incoming: &Value) -> Vec<String> {
    incoming
        .as_object()
        .into_iter()
        .flatten()
        .map(|(key, _)| key)
        .filter(|key| {
            let top = key.split('.').next().unwrap_or(key);
            !connect_engine::config::KNOWN_TOP_KEYS.contains(&top) && !matches!(top, "clearWorkspace" | "unset" | "advanced")
        })
        .cloned()
        .collect()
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

/// QA15-02: `ui-session` 계열 메타데이터 호출의 제한 시간 — `run_session_command` 와 같다.
const SESSION_RENAME_TIMEOUT: Duration = Duration::from_secs(15);
/// QA15-02: `ui-attach` 제한 시간 — 같은 하위 명령을 쓰는 `run_attach` 와 같다.
const ATTACH_FILES_TIMEOUT: Duration = Duration::from_secs(30);

/// 대화 이름 바꾸기 (`renameSession`) — `connect-engine ui-session rename <id> b64:<title>`.
fn run_session_rename(
    engine_bin: &std::path::Path,
    workspace: &str,
    id: &str,
    title: &str,
) -> Vec<Value> {
    run_session_rename_with_timeout(engine_bin, workspace, id, title, SESSION_RENAME_TIMEOUT)
}

/// QA15-02(15차 코드 감사 2026-12-03): 예전에는 `.output()` 을 제한 시간 없이 불렀다 — 이 함수는
/// 모든 `desktop:*` 메시지를 처리하는 단 하나의 IPC 작업 스레드에서 돈다. 엔진 자식이 멈추면
/// 그 스레드가 영원히 묶여 앱의 모든 버튼이 말없이 멈췄다(무언정지). 다른 엔진 호출처럼
/// `run_command_with_timeout`(초과 시 프로세스 트리 종료)을 거친다.
fn run_session_rename_with_timeout(
    engine_bin: &std::path::Path,
    workspace: &str,
    id: &str,
    title: &str,
    timeout: Duration,
) -> Vec<Value> {
    let session_file = desktop_session_file(workspace);
    let encoded = format!("b64:{}", encode_base64(title.as_bytes()));
    let mut cmd = engine_command(engine_bin);
    cmd.arg("ui-session")
        .arg("rename")
        .arg(id)
        .arg(&encoded)
        .arg("--session")
        .arg(&session_file)
        .arg("--cwd")
        .arg(workspace)
        .args(["--host-language", host_locale()]);
    let out = workspace_ops::run_command_with_timeout(&mut cmd, timeout);
    match out {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout)
            .lines()
            .filter(|l| !l.trim().is_empty())
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .collect(),
        Ok(o) => {
            let e = String::from_utf8_lossy(&o.stderr).trim().to_string();
            vec![notice(
                &if e.is_empty() { tr!("대화 이름을 바꾸지 못했습니다.", "Could not rename the conversation.") } else { e },
                &tr!("세션", "Session"),
                "warning",
            )]
        }
        Err(e) if e.kind() == std::io::ErrorKind::TimedOut => vec![notice(
            &tr!(
                "엔진이 {}초 안에 응답하지 않아 대화 이름 바꾸기를 중단했습니다.",
                "The engine did not respond within {}s, so renaming the conversation was cancelled.",
                timeout.as_secs().max(1)
            ),
            &tr!("세션", "Session"),
            "warning",
        )],
        Err(e) => vec![notice(&tr!("엔진을 실행하지 못했습니다: {e}", "Could not run the engine: {e}"), &tr!("세션", "Session"), "warning")],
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

/// 첨부를 조립하고, 잘린 첨부가 있으면 화면에도 알린다.
/// R-08: 조립에 실패하면 `None` — 첨부가 빠진 지시만 보내면 모델이 파일을 본 듯 어림짐작으로 답하므로 보내지 않고,
/// 엔진이 알려 준 구체적 사유(크기 초과·읽을 수 없음 등)를 화면에 보인다.
fn attach_and_notify(
    ctx: &Ctx,
    proxy: &tao::event_loop::EventLoopProxy<Cmd>,
    prompt: &str,
    files: &[Value],
) -> Option<String> {
    match run_attach_files(&ctx.engine_bin, &ctx.workspace, prompt, files) {
        Ok((assembled, notices)) => {
            for message in notices {
                let _ = eval_message(proxy, &notice(&message, "Attachment", "warning"));
            }
            Some(assembled)
        }
        Err(reason) => {
            let _ = eval_message(
                proxy,
                &notice(
                    &tr!(
                        "첨부 파일을 처리하지 못해 보내지 않았습니다: {reason}\n입력한 글은 입력창에 돌려놓았습니다. 파일을 다시 첨부해 보내세요.",
                        "The attachment could not be processed, so nothing was sent: {reason}\nYour text was put back in the input box. Attach the files again and resend."
                    ),
                    "Attachment",
                    "warning",
                ),
            );
            None
        }
    }
}

/// `run_attach`(엔진 `ui-attach` 단일 경로) 결과 → 지시에 붙일 `[Attachment: <복사된 경로>]` 줄, 실패면 사유 (Q-06).
fn attached_path_line(result: &Value) -> Result<String, String> {
    if result["type"] == "attachment" {
        if let Some(path) = result["path"].as_str().filter(|p| !p.is_empty()) {
            return Ok(format!("[Attachment: {path}]"));
        }
    }
    // 실패 — `make_user_message` 꼴의 알림이면 그 글, 아니면 일반 문구.
    let reason = result["event"]["message"]
        .as_str()
        .or_else(|| result["message"].as_str())
        .filter(|m| !m.trim().is_empty())
        .map(String::from)
        .unwrap_or_else(|| tr!("첨부 결과를 읽지 못했습니다.", "Could not read the attachment result."));
    Err(reason)
}

/// 보내지 못한 지시를 화면에서 되돌린다 — 입력칸에 글을 복원하고, 웹뷰가 보내기 전에 켠 말풍선 · "전송 중" 표시를 거둔다.
/// 실행이 이미 돌고 있으면(대기열에 넣으려던 지시) 그 실행의 표시는 건드리지 않는다.
/// 화면은 보낼 때 첨부 칸을 비운다 — `files` 를 함께 돌려줘야 문제의 파일만 빼고 다시 보낼 수 있다.
fn restore_unsent_prompt(ctx: &Ctx, proxy: &tao::event_loop::EventLoopProxy<Cmd>, text: &str, prompt_id: Option<&str>, files: &[Value]) {
    let ids: Vec<Value> = prompt_id.map(|id| vec![Value::String(id.to_string())]).unwrap_or_default();
    let _ = eval_message(
        proxy,
        &serde_json::json!({ "type": "focusInput", "restoreText": text, "restoredPromptIds": ids, "restoreFiles": files }),
    );
    if engine_is_generating(ctx) {
        sync_pending_queue_ui(ctx, proxy);
    } else {
        let _ = eval_message(proxy, &serde_json::json!({ "type": "queue", "running": false, "queued": 0, "driveEnded": true }));
    }
}

/// 웹뷰 `promptWithFile.files` 배열 → 임시 JSON → `connect-engine ui-attach` →
/// (조립된 프롬프트, 화면 알림) 반환.
fn run_attach_files(
    engine_bin: &std::path::Path,
    workspace: &str,
    prompt: &str,
    files: &[Value],
) -> Result<(String, Vec<String>), String> {
    run_attach_files_with_timeout(engine_bin, workspace, prompt, files, ATTACH_FILES_TIMEOUT)
}

/// QA15-02: `run_session_rename_with_timeout` 과 같은 이유 — 제한 시간 없는 `.output()` 이
/// 단일 IPC 작업 스레드를 묶을 수 있었다. 초과하거나 실패하면 `Err(사유)`(호출자는 사유를 보이고 보내지 않는다).
fn run_attach_files_with_timeout(
    engine_bin: &std::path::Path,
    workspace: &str,
    prompt: &str,
    files: &[Value],
    timeout: Duration,
) -> Result<(String, Vec<String>), String> {
    let tmp_path = std::env::temp_dir().join(format!(
        "connect-dt-attach-{}.json",
        uuid::Uuid::new_v4().simple()
    ));
    let payload = serde_json::json!({ "prompt": prompt, "files": files });
    std::fs::write(&tmp_path, payload.to_string()).map_err(|e| e.to_string())?;
    let mut cmd = engine_command(engine_bin);
    cmd.arg("ui-attach")
        .arg("--attach-input")
        .arg(&tmp_path)
        .arg("--cwd")
        .arg(workspace);
    let out = workspace_ops::run_command_with_timeout(&mut cmd, timeout);
    let _ = std::fs::remove_file(&tmp_path);
    let o = out.map_err(|e| e.to_string())?;
    if !o.status.success() {
        return Err(last_stderr_line(&o.stderr));
    }
    let v: Value = serde_json::from_str(&String::from_utf8_lossy(&o.stdout)).map_err(|e| e.to_string())?;
    let notices = v["notices"]
        .as_array()
        .map(|a| a.iter().filter_map(|n| n.as_str().map(String::from)).collect())
        .unwrap_or_default();
    v["prompt"]
        .as_str()
        .map(|p| (p.to_string(), notices))
        .ok_or_else(|| tr!("엔진 응답에 프롬프트가 없습니다.", "The engine reply has no prompt."))
}

/// 엔진 stderr 의 마지막 비어 있지 않은 줄(오류 사유) — 길면 잘라 화면 알림에 쓴다.
fn last_stderr_line(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let line = text.lines().rev().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    let line = line.trim_start_matches("Error:").trim();
    if line.is_empty() {
        return tr!("엔진이 사유를 알리지 않고 종료했습니다.", "The engine exited without a reason.");
    }
    line.chars().take(300).collect()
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

/// 에이전트 관리 창이 모델을 고를 때 쓰는 프로필 목록 — 이름 · 엔진 · 주소 · 모델만.
/// 활성 프로필 항목은 저장해 둔 값이 아니라 지금의 유효 설정을 보인다(엔진 `apply_profile` 과 같은 규칙).
fn profile_choices(config_file: &str, settings: Option<&connect_engine::config::Settings>) -> Value {
    ensure_profile_list(&read_config_json(config_file))
        .iter()
        .map(|p| match settings.filter(|s| s.is_active_profile(p["name"].as_str().unwrap_or(""))) {
            Some(s) => serde_json::json!({ "name": p["name"], "engine": s.engine.as_str(), "baseUrl": s.base_url, "model": s.model }),
            None => serde_json::json!({ "name": p["name"], "engine": p["engine"], "baseUrl": p["baseUrl"], "model": p["model"] }),
        })
        .collect()
}

/// 프로필 목록 조회 (`pickEngine` / `pickProfile`) — A-2: 각 프로필별 API 키 저장 여부 포함.
fn profiles_view(config_file: &str, workspace: &str) -> Value {
    let mut cfg = read_config_json(config_file);
    let mut profiles = ensure_profile_list(&cfg);
    cfg["profiles"] = Value::Array(profiles.clone());
    let active = active_entry_name(&cfg).unwrap_or_else(|| "default".to_string());
    let configured = configured_server_url(config_file);
    let stores: Vec<_> = key_stores(config_file, workspace).into_iter().map(|k| k.store).collect();
    for p in profiles.iter_mut() {
        let nm = p["name"].as_str().unwrap_or("").to_string();
        let is_active = nm == active;
        // 지금 쓰는 항목은 설정의 최상위 값이 정본이다(엔진과 같은 규칙).
        if is_active {
            for key in ["engine", "baseUrl", "model"] {
                if let Some(v) = cfg[key].as_str().filter(|v| !v.trim().is_empty()) {
                    p[key] = Value::String(v.to_string());
                }
            }
        }
        let url = p["baseUrl"].as_str().unwrap_or("").to_string();
        let url = if is_active { configured.clone() } else { url };
        let has_ded = stores.iter().any(|s| s.has_dedicated_profile_key(&nm));
        let usable = connect_engine::config::pick_stored_key(&stores, &cfg, Some(&nm), &url, &configured, true).is_some();
        let own_usable = connect_engine::config::pick_stored_key(&stores, &cfg, Some(&nm), &url, &configured, false).is_some();
        p["hasDedicatedKey"] = Value::Bool(own_usable);
        p["hasApiKey"] = Value::Bool(usable);
        p["keyForOtherServer"] = Value::Bool(has_ded && !own_usable);
    }
    // 공용 키는 지우는 단추와 함께 보인다. 어느 서버로 가는지도 말한다(기록이 없으면 빈 목록).
    let shared = stores.iter().find(|s| s.api_key().is_some_and(|k| !k.trim().is_empty())).map(|s| {
        serde_json::json!({ "servers": s.key_origins(connect_engine::config::SECRET_API_KEY) })
    });
    serde_json::json!({
        "profiles": profiles,
        "activeProfile": active,
        "effective": effective_server(config_file),
        // 환경 변수·`.env` 때문에 다를 때만 화면이 "덮어썼다" 고 말한다(49차 BUG-046).
        "overridden": !env_override(config_file).is_null(),
        "sharedKey": shared,
        "_enums": { "engine": connect_engine::schema::ENGINES },
    })
}

/// 설정 파일이 가리키는 서버 대신 환경 변수·`.env` 값이 쓰이고 있으면 실제로 쓰는 서버, 아니면 `Null`.
/// 프로필 창이 파일의 값만 "적용 중" 으로 보이면 사용자가 다른 서버를 쓰는 줄 모른다 (35차 QA BUG-044).
fn env_override(config_file: &str) -> Value {
    let effective = effective_server(config_file);
    let mut env = connect_engine::config::Settings::default();
    env.base_url = String::new();
    env.model = String::new();
    connect_engine::env_vars::apply_env_vars(&mut env);
    let cfg = read_config_json(config_file);
    let entry = active_profile(&cfg);
    let from_env = |key: &str, env_value: &str| {
        let shown = cfg[key]
            .as_str()
            .filter(|v| !v.trim().is_empty())
            .or_else(|| entry.and_then(|p| p[key].as_str()))
            .unwrap_or("");
        !env_value.is_empty() && effective[key].as_str() == Some(env_value) && shown != env_value
    };
    if from_env("baseUrl", &env.base_url) || from_env("model", &env.model) {
        effective
    } else {
        Value::Null
    }
}

/// 엔진이 실제로 쓰는 서버 — 환경변수(`CONNECT_*`, `CONNECT_CODE_*`)와 공유 `.env` 가 반영된 값.
fn effective_server(config_file: &str) -> Value {
    match connect_engine::config::Settings::load(&Some(std::path::PathBuf::from(config_file))) {
        Ok(st) => serde_json::json!({
            "engine": st.engine.as_str(),
            "baseUrl": st.base_url,
            "model": st.model,
            // 없는 모드를 적었으면 비워 보낸다 — 기본값을 보이면 그대로 저장해도 바뀐 것이 없어 고칠 수 없다.
            "mode": if st.wrong_mode.is_some() { "" } else { st.mode.as_str() },
            "permissionMode": if st.wrong_permission_mode.is_some() { "" } else { st.permission_mode.as_str() },
        }),
        Err(_) => Value::Null,
    }
}

/// 설정 화면에서 바꾼 서버·모델(최상위 값)을 지금 쓰는 프로필 항목에도 적는다 — 둘은 같은 것이다(49차 BUG-046).
/// 다른 프로필로 바꾸기 직전에도 불러, 돌아왔을 때 바꾼 값이 남게 한다.
fn keep_in_active_profile(cfg: &mut Value, keys: &[&str]) {
    // 지금 프로필을 이름으로 정해 둔 설정에서만 적는다 — 정하지 않은 파일의 최상위 값은 지운 서버의 것일 수 있다.
    let Some(active) = active_profile(cfg).and_then(|p| p["name"].as_str().or_else(|| p["id"].as_str())).map(str::to_string)
    else {
        return;
    };
    let values: Vec<(String, String)> = keys
        .iter()
        .filter_map(|k| Some((k.to_string(), cfg[*k].as_str().filter(|v| !v.trim().is_empty())?.to_string())))
        .collect();
    let Some(list) = cfg.get_mut("profiles").and_then(Value::as_array_mut) else { return };
    if let Some(entry) = list.iter_mut().find(|p| profile_names(p).any(|n| n == active)) {
        for (key, value) in values {
            entry[key.as_str()] = Value::String(value);
        }
    }
}

/// 이 창이 보이는 프로필(`shown`)이 지금 쓰는 것과 다르면 — 다른 창이 바꿨으면 — 그 항목의 이름.
fn other_window_profile(cfg: &Value, shown: Option<&str>) -> Option<String> {
    let shown = shown.map(str::trim).filter(|s| !s.is_empty())?;
    let list = ensure_profile_list(cfg);
    let name = list.iter().find(|p| profile_names(p).any(|n| n == shown))?["name"].as_str()?.to_string();
    (active_entry_name(cfg).as_deref() != Some(name.as_str())).then_some(name)
}

/// 프로필 `name` 의 값 하나를 바꾼다(최상위 값은 그대로).
fn write_profile_value(cfg: &mut Value, name: &str, key: &str, value: Value) {
    for entry in cfg.get_mut("profiles").and_then(Value::as_array_mut).into_iter().flatten() {
        if profile_names(entry).any(|n| n == name) {
            entry[key] = value.clone();
        }
    }
}

fn shown_profile_notice(name: &str) -> String {
    tr!(
        "다른 창에서 지금 쓰는 프로필이 바뀌었습니다. 바꾼 값은 이 창에 보이는 프로필 '{name}'에만 저장했습니다. 실행에 쓰려면 프로필 창에서 '{name}'을(를) 다시 적용해 주세요.",
        "Another window changed the profile in use. Your change was saved only in the profile this window shows, '{name}'. To run with it, apply '{name}' again in the profile window."
    )
}

fn select_profile(config_file: &str, name: &str) -> Result<(), String> {
    // DL-09(코드감사 2026-12-01): 읽기~쓰기 전체를 잠근다(이 안에서 다른 잠그는 함수를
    // 부르지 않는다 — 재진입하면 그대로 멈춘다).
    let _guard = config_file::lock();
    ensure_config_writable(config_file)?;
    bind_keys_before_switch(config_file, "")?;
    let mut cfg = read_config_json(config_file);
    use_canonical_names(&mut cfg);
    let list = ensure_profile_list(&cfg);
    cfg["profiles"] = Value::Array(list);
    keep_in_active_profile(&mut cfg, &["engine", "baseUrl", "model"]);
    let found = cfg["profiles"]
        .as_array()
        .and_then(|l| l.iter().find(|p| p["name"].as_str() == Some(name)))
        .cloned()
        .ok_or_else(|| tr!("프로필을 찾을 수 없습니다: {name}", "Profile not found: {name}"))?;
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
    config_file::replace(config_file, &cfg.to_string()).map_err(|e| e.to_string())
}

/// "저장 후 바로 적용"(`applyNow`) 값 — 빠지면 적용한다(예전 화면과의 호환). `add_profile` 과
/// 그 호출자(안내 문구 · 엔진 재시작)가 같은 규칙을 쓰도록 한곳에 둔다 (D-9, QA 3차).
fn add_profile_applies_now(m: &Value) -> bool {
    m["applyNow"].as_bool().unwrap_or(true)
}

/// D-9(QA 3차): 프로필 추가 뒤의 안내 — 바로 적용하지 않았으면 "전환했습니다" 라고 하지 않는다.
fn added_profile_message(name: &str, apply_now: bool) -> String {
    if apply_now {
        tr!("'{name}' 프로필을 추가하고 전환했습니다.", "Profile '{name}' added and activated.")
    } else {
        tr!("'{name}' 프로필을 추가했습니다.", "Profile '{name}' added.")
    }
}

fn add_profile(config_file: &str, workspace: &str, m: &Value) -> Result<String, String> {
    // DL-09(코드감사 2026-12-01): 읽기~쓰기 전체를 잠근다. `forget_profile_key`/
    // `save_api_key_secret_for` 는 `SecretStore` 만 건드려 재진입 위험이 없다.
    let _guard = config_file::lock();
    let name = m["name"].as_str().unwrap_or("").trim();
    if name.is_empty() {
        return Err(tr!("프로필 이름이 비어 있습니다.", "The profile name is empty."));
    }
    let engine = m["engine"].as_str().unwrap_or("openai-compat");
    if !connect_engine::schema::ENGINES.contains(&engine) {
        return Err(tr!("지원하지 않는 엔진: {engine}", "Unsupported engine: {engine}"));
    }
    let base_url = m["baseUrl"].as_str().unwrap_or("").trim();
    if let Some(reason) = connect_engine::config::server_url_problem(base_url) {
        return Err(tr!("서버 주소(Base URL)를 쓸 수 없습니다. {reason}. 지금 값: '{base_url}'", "The server address (Base URL) cannot be used: {reason}. Got: '{base_url}'"));
    }
    let model = m["model"].as_str().unwrap_or("").trim();
    ensure_config_writable(config_file)?;
    let mut cfg = read_config_json(config_file);
    use_canonical_names(&mut cfg);
    let mut list = ensure_profile_list(&cfg);
    // 덮어쓰면 그 이름에 저장된 API 키가 새 주소로 간다 — 바꾸려면 "수정" 을 쓴다 (BUG-008).
    if list.iter().any(|p| p["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(name))) {
        return Err(tr!("이미 같은 이름의 프로필이 있습니다: {name}. 바꾸려면 그 프로필의 '수정 / 이름변경' 을 쓰세요.", "A profile named {name} already exists. To change it, use its 'Edit / Rename' button."));
    }
    bind_keys_before_switch(config_file, workspace)?;
    // 지운 프로필의 키가 같은 이름의 새 서버로 가지 않게 한다.
    forget_profile_key(config_file, name)?;
    // 적용하지 않고 더해도 지금 쓰는 프로필의 이름은 남겨 둔다(49차 BUG-015). 최상위 주소가 그 항목의 것일 때만.
    cfg["profiles"] = Value::Array(list.clone());
    if let Some(current) = active_entry_name(&cfg) {
        let top = cfg["baseUrl"].as_str().unwrap_or("").trim();
        let matches = list.iter().any(|p| {
            p["name"].as_str() == Some(current.as_str()) && (top.is_empty() || p["baseUrl"].as_str().map(str::trim) == Some(top))
        });
        if active_profile(&cfg).is_none() && matches {
            cfg["activeProfile"] = Value::String(current.clone());
            cfg["activeProfileId"] = Value::String(current);
        }
    }
    keep_in_active_profile(&mut cfg, &["engine", "baseUrl", "model"]);
    list = ensure_profile_list(&cfg);
    list.push(serde_json::json!({
        "id": name,
        "label": name,
        "name": name,
        "engine": engine,
        "baseUrl": base_url,
        "model": model,
    }));
    cfg["profiles"] = Value::Array(list);
    if add_profile_applies_now(m) {
        cfg["activeProfile"] = Value::String(name.to_string());
        cfg["activeProfileId"] = Value::String(name.to_string());
        cfg["engine"] = Value::String(engine.to_string());
        cfg["baseUrl"] = Value::String(base_url.to_string());
        cfg["model"] = Value::String(model.to_string());
    }
    if let Some(k) = m["apiKey"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
        save_api_key_secret_for(config_file, workspace, Some(name), k, Some(base_url))?;
    }
    config_file::replace(config_file, &cfg.to_string()).map_err(|e| e.to_string())?;
    Ok(name.to_string())
}

/// 기존 서버 프로필 수정 및 이름 변경 (`originalName` → `name`).
fn update_profile(config_file: &str, workspace: &str, m: &Value) -> Result<String, String> {
    // DL-09(코드감사 2026-12-01): 읽기~쓰기 전체를 잠근다. `lookup_profile_secret_key`/
    // `save_api_key_secret_for`/`SecretStore` 는 config.json 을 건드리지 않는다.
    let _guard = config_file::lock();
    let orig = m["originalName"].as_str().unwrap_or("").trim();
    let new_name = m["name"].as_str().unwrap_or("").trim();
    if orig.is_empty() || new_name.is_empty() {
        return Err(tr!("프로필 이름이 비어 있습니다.", "The profile name is empty."));
    }
    let engine = m["engine"].as_str().unwrap_or("openai-compat");
    if !connect_engine::schema::ENGINES.contains(&engine) {
        return Err(tr!("지원하지 않는 엔진: {engine}", "Unsupported engine: {engine}"));
    }
    let base_url = m["baseUrl"].as_str().unwrap_or("").trim();
    if let Some(reason) = connect_engine::config::server_url_problem(base_url) {
        return Err(tr!("서버 주소(Base URL)를 쓸 수 없습니다. {reason}. 지금 값: '{base_url}'", "The server address (Base URL) cannot be used: {reason}. Got: '{base_url}'"));
    }
    let model = m["model"].as_str().unwrap_or("").trim();
    ensure_config_writable(config_file)?;
    let mut cfg = read_config_json(config_file);
    use_canonical_names(&mut cfg);
    let mut list = ensure_profile_list(&cfg);
    let Some(pos) = list.iter().position(|p| p["name"].as_str() == Some(orig)) else {
        return Err(tr!("수정할 프로필을 찾을 수 없습니다: {orig}", "Profile to edit not found: {orig}"));
    };
    if orig != new_name && list.iter().any(|p| p["name"].as_str() == Some(new_name)) {
        return Err(tr!("이미 같은 이름의 프로필이 있습니다: {new_name}", "A profile with that name already exists: {new_name}"));
    }
    cfg["profiles"] = Value::Array(list);
    let prev_active = active_entry_name(&cfg).unwrap_or_else(|| orig.to_string());
    let apply_now = m["applyNow"].as_bool().unwrap_or(false);
    if apply_now && prev_active != orig {
        bind_keys_before_switch(config_file, workspace)?;
    } else {
        bind_keys_before_change(config_file, workspace)?;
    }
    if apply_now && prev_active != orig {
        keep_in_active_profile(&mut cfg, &["engine", "baseUrl", "model"]);
    }
    // 이 프로필의 키가 적혀 있을 수 있는 이름들 — 새 이름을 적기 전에 정한다.
    let mut old_names = vec![orig.to_string()];
    old_names.extend(other_key_names(&cfg, orig));
    list = ensure_profile_list(&cfg);
    // 이 항목을 가리키던 이름 — 새 항목에 없는 것은 에이전트 설정에서도 바꾼다(plan/49 M-09).
    let called: Vec<String> = profile_names(&list[pos]).map(str::to_string).collect();
    // `id` 가 이름과 다른 항목은 `id` 를 지킨다 — 그 `id` 로 저장한 키와 설정이 남는다.
    let id = list[pos]["id"].as_str().filter(|id| !id.is_empty() && *id != orig).unwrap_or(new_name).to_string();
    list[pos] = serde_json::json!({
        "id": id,
        "label": new_name,
        "name": new_name,
        "engine": engine,
        "baseUrl": base_url,
        "model": model,
    });
    if prev_active == orig || apply_now {
        cfg["activeProfile"] = Value::String(new_name.to_string());
        cfg["activeProfileId"] = Value::String(id.clone());
        cfg["engine"] = Value::String(engine.to_string());
        cfg["baseUrl"] = Value::String(base_url.to_string());
        cfg["model"] = Value::String(model.to_string());
    } else {
        cfg["activeProfile"] = Value::String(prev_active.clone());
        cfg["activeProfileId"] = Value::String(prev_active);
    }
    cfg["profiles"] = Value::Array(list);
    // A-2: 프로필 이름 변경 시 기존 전용 API 키를 새 이름으로 옮긴다(어느 서버의 키인지도 함께).
    if orig != new_name {
        // 새 이름 자리에 남은 예전 키(지운 프로필의 것)는 먼저 지운다 — 남기면 이 프로필의 서버로 간다.
        if !old_names.iter().any(|n| n == new_name) {
            forget_profile_key(config_file, new_name)?;
        }
        rename_profile_key(config_file, workspace, &old_names, new_name)?;
    }
    if let Some(k) = m["apiKey"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
        save_api_key_secret_for(config_file, workspace, Some(new_name), k, Some(base_url))?;
    }
    config_file::replace(config_file, &cfg.to_string()).map_err(|e| e.to_string())?;
    let gone: Vec<String> = called.into_iter().filter(|name| *name != id && name != new_name).collect();
    // 이름이 그대로면 에이전트 설정을 열 일이 없다 — 읽지 못하는 파일을 이름 변경 실패로 알리게 된다.
    if !gone.is_empty() {
        if let Err(e) = connect_engine::agent_manager::rename_server_profile(std::path::Path::new(workspace), &gone, new_name) {
            queue_notice(tr!(
                "프로필 이름은 바꿨지만 이 프로필을 쓰는 에이전트의 설정을 고치지 못했습니다({e}). 에이전트 관리 창에서 프로필을 다시 고르세요.",
                "The profile was renamed, but the agents that use it could not be updated ({e}). Pick the profile again in the agent manager."
            ));
        }
    }
    Ok(new_name.to_string())
}

fn rename_profile_key(config_file: &str, workspace: &str, from: &[String], to: &str) -> Result<(), String> {
    let new = connect_engine::config::profile_api_key_name(to);
    for held in key_stores(config_file, workspace) {
        held.update(|store| {
            let olds: Vec<String> = from
                .iter()
                .map(|name| connect_engine::config::profile_api_key_name(name))
                .filter(|old| *old != new && store.get(old).is_some())
                .collect();
            let Some(first) = olds.first() else { return false };
            let Some(key) = store.get(first) else { return false };
            let servers = store.key_origins(first);
            store.set(&new, &key);
            for server in servers {
                store.bind_key(&new, &server);
            }
            for old in &olds {
                store.remove(old);
            }
            true
        })
        .map_err(|e| tr!("API 키를 저장하지 못했습니다 ({})", "Could not save the API key ({})", e))?;
    }
    Ok(())
}

/// 이름에 묶인 전용 API 키를 지운다.
///
/// plan/11 N-1: 지우지 못하면 `Err` — 남은 키가 같은 이름의 새 서버로 가는 것을 막으려면 호출자가 중단해야 한다.
fn forget_profile_key(config_file: &str, name: &str) -> Result<(), String> {
    forget_profile_keys(config_file, &[name.to_string()])
}

/// 한 프로필의 이름들(`names`)에 묶인 전용 키를 지우고, 그 값을 지운 키로 적어 둔다.
fn forget_profile_keys(config_file: &str, names: &[String]) -> Result<(), String> {
    let name = names.first().map(String::as_str).unwrap_or_default();
    let slots: Vec<String> = names.iter().map(|n| connect_engine::config::profile_api_key_name(n)).collect();
    let mut stores = key_stores(config_file, "");
    // 다른 작업 폴더의 저장소에 남은 사본도 지운다.
    if shared_store_allowed() {
        let folders = std::fs::read_dir(connect_engine::session::data_root().join("workspaces"));
        for file in folders.into_iter().flatten().flatten().map(|e| e.path().join("secrets.json")).filter(|p| p.is_file()) {
            let held = KeyStore::at(KeyPlace::File(file));
            if slots.iter().any(|slot| held.store.get(slot).is_some()) {
                stores.push(held);
            }
        }
    }
    let copies: Vec<String> = stores.iter().flat_map(|s| slots.iter().filter_map(|slot| s.store.get(slot))).collect();
    // 다른 프로필이 같은 값을 쓰면 공용 자리의 것은 남긴다.
    let used_elsewhere =
        |value: &str| stores.iter().any(|s| s.store.profile_keys().iter().any(|(n, k)| !names.contains(n) && k == value));
    let gone: Vec<String> = copies.iter().filter(|value| !used_elsewhere(value)).cloned().collect();
    let drop_shared: Vec<bool> = stores
        .iter()
        .map(|s| s.store.api_key().is_some_and(|k| copies.contains(&k) && !used_elsewhere(&k)))
        .collect();
    let mut failures: Vec<String> = Vec::new();
    for (held, drop_shared) in stores.iter().zip(drop_shared) {
        let saved = held.update(|store| {
            let removed_own = slots.iter().filter(|slot| store.remove(slot)).count() > 0;
            // 그 사이 새로 넣은 공용 키는 남긴다.
            let removed_shared = drop_shared
                && store.api_key().is_some_and(|k| copies.contains(&k))
                && store.remove(connect_engine::config::SECRET_API_KEY);
            removed_own || removed_shared
        });
        if let Err(e) = saved {
            failures.push(e);
        }
    }
    if let Err(e) = mark_removed_keys(config_file, &gone) {
        failures.push(e);
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(tr!(
            "프로필 '{name}' 에 저장된 API 키를 지우지 못했습니다 ({})",
            "Could not remove the API key stored for profile '{name}' ({})",
            failures.join("; ")
        ))
    }
}

/// 지운 키의 지문을 설정 폴더와 공용 저장소에 적는다 — 다른 작업 폴더의 옛 저장소에 남은 사본이 되살아나지 않게 한다.
fn mark_removed_keys(config_file: &str, values: &[String]) -> Result<(), String> {
    if values.is_empty() {
        return Ok(());
    }
    let mut places: Vec<KeyPlace> = std::path::Path::new(config_file)
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(|dir| KeyPlace::Folder(dir.to_path_buf()))
        .into_iter()
        .collect();
    if shared_store_allowed() {
        places.push(KeyPlace::Shared);
    }
    for place in places {
        place
            .update(|store| values.iter().filter(|v| store.mark_removed(v)).count() > 0)
            .map_err(|e| format!("{place}: {e}"))?;
    }
    Ok(())
}

/// 공용 키를 지운다(프로필 창의 단추).
fn remove_shared_key(config_file: &str, workspace: &str) -> Result<(), String> {
    let stores = key_stores(config_file, workspace);
    // 프로필의 키로도 쓰는 값은 지운 것으로 적지 않는다.
    let kept: Vec<String> = stores.iter().flat_map(|s| s.store.profile_keys()).map(|(_, v)| v).collect();
    let gone: Vec<String> = stores.iter().filter_map(|s| s.store.api_key()).filter(|v| !kept.contains(v)).collect();
    mark_removed_keys(config_file, &gone).map_err(|e| tr!("공용 API 키를 지우지 못했습니다 ({e})", "Could not remove the shared API key ({e})"))?;
    for held in key_stores(config_file, workspace) {
        held.update(|store| store.remove(connect_engine::config::SECRET_API_KEY))
            .map_err(|e| tr!("공용 API 키를 지우지 못했습니다 ({e})", "Could not remove the shared API key ({e})"))?;
    }
    Ok(())
}

fn delete_profile(config_file: &str, name: &str) -> Result<(), String> {
    // DL-09(코드감사 2026-12-01): 읽기~쓰기 전체를 잠근다. `forget_profile_key` 는
    // `SecretStore` 만 건드려 재진입 위험이 없다.
    let _guard = config_file::lock();
    ensure_config_writable(config_file)?;
    let mut cfg = read_config_json(config_file);
    use_canonical_names(&mut cfg);
    let mut list: Vec<Value> = cfg["profiles"].as_array().cloned().unwrap_or_default();
    if list.len() <= 1 {
        return Err(tr!("마지막 프로필은 삭제할 수 없습니다.", "The last profile cannot be deleted."));
    }
    // 이름이 아니라 라벨 · id 로 온 것도 그 항목 하나를 지운다. 가리키는 항목이 하나가 아니면 지웠다고 답하지 않는다.
    let by_name = list.iter().find(|p| p["name"].as_str() == Some(name));
    let mut others = list.iter().filter(|p| profile_names(p).any(|n| n == name));
    let found = by_name.or_else(|| others.next().filter(|_| others.next().is_none()));
    let Some(name) = found.and_then(|p| p["name"].as_str()).map(str::to_string) else {
        return Err(tr!(
            "삭제할 프로필을 찾을 수 없어 아무것도 지우지 않았습니다: {name}",
            "No profile to delete was found, so nothing was deleted: {name}"
        ));
    };
    let name = name.as_str();
    bind_keys_before_change(config_file, "")?;
    // 쓰는 중인지는 지우기 **전** 목록으로 정한다 — 이름을 적어 두지 않은 설정은 첫 항목을 쓰고 있다(49차 BUG-015).
    let in_use = active_entry_name(&cfg).as_deref() == Some(name);
    let mut names = vec![name.to_string()];
    names.extend(other_key_names(&cfg, name));
    list.retain(|p| p["name"].as_str() != Some(name));
    forget_profile_keys(config_file, &names)?;
    if in_use {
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
    config_file::replace(config_file, &cfg.to_string()).map_err(|e| e.to_string())
}

/// 스킬 관리 (`manageSkills`) — 등록된 `skills.paths` · `skills.disabled` · 로드된 `SKILL.md` 전체 정보 조회.
/// plan/07 §3.2: 엔진과 동일한 `SkillIndexCache`(`build_desktop_skills_index_cached`)를 공유해
/// 미변경 워크스페이스의 중복 디스크 스캔과 YAML 재파싱을 제거한다.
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

    let claude_home = if cfg!(test) { Some(std::path::Path::new(workspace)) } else { None };
    let index = connect_engine::tools::build_desktop_skills_index_cached(
        std::path::Path::new(workspace),
        &cfg,
        !cfg!(test),
        claude_home,
    );
    // 이름이 같으면 목록의 앞 것만 쓰인다 — 뒤 것에는 어느 파일이 쓰이는지 적는다.
    let mut used_by_name: std::collections::HashMap<String, &str> = Default::default();
    let loaded: Vec<Value> = index
        .list()
        .iter()
        .map(|rec| {
            let name_key = rec.name.trim().to_lowercase();
            let shadowed_by = used_by_name.get(&name_key).copied();
            used_by_name.entry(name_key).or_insert(rec.path.as_str());
            let enabled = !disabled_lower.contains(&rec.name.trim().to_lowercase());
            let full_body = if rec.body.ends_with(connect_engine::p11_runtime::TRUNCATION_FOOTER) {
                connect_engine::p11_runtime::read_skill_text(std::path::Path::new(&rec.path))
                    .map(|raw| connect_engine::p11_runtime::extract_skill_body(&raw))
                    .unwrap_or_else(|_| rec.body.clone())
            } else {
                rec.body.clone()
            };
            let editable = editable_skill_file(config_file, workspace, &rec.path).is_ok();
            serde_json::json!({
                "name": rec.name,
                "description": rec.description,
                "body": full_body,
                "path": rec.path,
                "enabled": enabled,
                "shadowedBy": shadowed_by,
                "editable": editable,
                "deletable": editable,
                "movable": std::path::Path::new(&rec.path)
                    .parent()
                    .is_some_and(|dir| skill_folder_movable(&cfg, workspace, dir)),
            })
        })
        .collect();
    let enabled_count = loaded.iter().filter(|s| s["enabled"] == true).count();
    let total_count = loaded.len();
    let path_counts: Vec<usize> = paths
        .iter()
        .map(|p| {
            let root = connect_engine::tools::resolve(std::path::Path::new(workspace), p);
            index.list().iter().filter(|r| path_starts_with_ci(std::path::Path::new(&r.path), &root)).count()
        })
        .collect();
    serde_json::json!({
        "paths": paths,
        "pathCounts": path_counts,
        "roots": skill_roots(&cfg, workspace).iter().map(|r| r.display().to_string()).collect::<Vec<_>>(),
        "disabled": disabled,
        "loaded": loaded,
        "enabledCount": enabled_count,
        "totalCount": total_count,
        "userDir": connect_engine::storage::settings_root(std::path::Path::new(workspace)).join("skills").display().to_string(),
        "skipped": connect_engine::tools::unloadable_skill_files(std::path::Path::new(workspace), &cfg)
            .into_iter()
            .map(|(path, reason)| serde_json::json!({ "path": path, "reason": reason }))
            .collect::<Vec<_>>(),
    })
}

/// `extra_frontmatter` — `name:`/`description:` 를 뺀 나머지 frontmatter 줄(끝에 `\n` 포함,
/// 없으면 빈 문자열) — `extract_extra_frontmatter()`가 기존 파일에서 뽑아 준다. 8차 QA(D-RT-02,
/// 2026-12-04): 이 간단한 편집 폼은 name/description/body 만 다루는데, 예전엔 저장할 때마다
/// `mcp:`/`triggers:`/`version:` 같은 다른 frontmatter 필드를 전부 지웠다.
fn format_skill_markdown(name: &str, description: &str, body: &str, extra_frontmatter: &str) -> String {
    let safe_name = name.replace(['\r', '\n'], " ").trim().to_string();
    let safe_desc = description.replace(['\r', '\n'], " ").trim().to_string();
    format!("---\nname: {safe_name}\ndescription: {safe_desc}\n{extra_frontmatter}---\n\n{}\n", body.trim_end())
}

/// 기존 SKILL.md 의 frontmatter 에서 `name:`/`description:`(및 그 들여쓴 멀티라인 연속줄)을 뺀
/// 나머지를 그대로 돌려준다 — `mcp:`/`triggers:`/`version:`/`skill_id:`/`required_tools:` 등
/// 이 편집 폼이 모르는 필드를 저장 시 보존하는 데 쓴다(8차 QA, D-RT-02, 2026-12-04).
fn extract_extra_frontmatter(raw: &str) -> String {
    let trimmed = raw.trim_start_matches('\u{feff}');
    let lines: Vec<&str> = trimmed.lines().collect();
    if lines.first().map(|l| l.trim()) != Some("---") {
        return String::new();
    }
    let Some(end_idx) = lines.iter().skip(1).position(|l| l.trim() == "---") else {
        return String::new();
    };
    let hdr = &lines[1..=end_idx];
    let mut out: Vec<&str> = Vec::new();
    let mut i = 0usize;
    while i < hdr.len() {
        let line = hdr[i];
        let is_top_level = !line.starts_with(' ') && !line.starts_with('\t');
        if is_top_level {
            let t = line.trim();
            if t.starts_with("name:") || t.starts_with("description:") {
                // 이 키의 들여쓴 멀티라인 연속줄까지 함께 건너뛴다.
                let mut j = i + 1;
                // 멀티라인 값 안의 빈 줄도 그 값이다.
                while j < hdr.len() && (hdr[j].starts_with(' ') || hdr[j].starts_with('\t') || hdr[j].trim().is_empty()) {
                    j += 1;
                }
                i = j;
                continue;
            }
        }
        out.push(line);
        i += 1;
    }
    if out.is_empty() {
        String::new()
    } else {
        format!("{}\n", out.join("\n"))
    }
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
        // 한글 이름처럼 slug 가 비면 시각 + 밀리초 아래 자리로 구분한다(같은 초에 둘을 만들어도 겹치지 않게).
        let millis = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_millis())
            .unwrap_or(0);
        format!("skill-{}-{millis:03}", connect_engine::session::epoch_secs())
    } else if connect_engine::agent_manager::is_windows_reserved_name(&slug) {
        format!("skill-{slug}")
    } else {
        slug
    }
}


/// D-8(QA 3차): 스킬 저장 실패 시 화면에 보낼 `settingsSaved` 값 — `addSkillPath` · `updateSkillPath`
/// 와 같은 모양(`rejected` 에 사유)이다. 성공이면 아무것도 보내지 않는다(빈 `rejected` 는 창을 닫는다).
fn skill_save_rejection(saved: &Result<(), String>) -> Option<Value> {
    saved
        .as_ref()
        .err()
        .map(|err| serde_json::json!({ "applied": [], "rejected": [err] }))
}

/// D-8(QA 3차): 저장 실패를 버리면 체크 표시가 설명 없이 되돌아간다 — 사유를 스킬 창에 띄운다.
/// 화면을 디스크 기준으로 다시 그린(`openSkills`) **뒤에** 불러야 문구가 남는다.
/// 늦게 끝난 앞선 작업의 결과를 버리기 위한 요청 번호 — `TREE_REQUEST` 와 같은 방식.
struct LatestRequest(AtomicU64);

impl LatestRequest {
    const fn new() -> Self {
        Self(AtomicU64::new(0))
    }

    /// 새 요청을 시작하고 그 번호를 돌려준다. 앞선 번호는 이제 낡았다.
    fn begin(&self) -> u64 {
        self.0.fetch_add(1, Ordering::SeqCst) + 1
    }

    fn is_latest(&self, request: u64) -> bool {
        self.0.load(Ordering::SeqCst) == request
    }
}

/// 가장 늦게 요청한 스킬 창 갱신 (plan/07 §3.2-2).
static SKILLS_VIEW_REQUEST: LatestRequest = LatestRequest::new();

/// 스킬 창을 다시 그린다. `skills_view` 는 작업 폴더 · 추가 경로 · 플러그인 · Claude · 번들 스킬을
/// 모두 훑어 수백 ms~수 초 걸린다 — IPC 워커에서 하면 그동안 중지 · 승인 응답 · 전송이 멈췄다.
/// 별도 스레드에서 스캔하고, 그사이 더 새 요청이 있었으면 이 결과는 버린다(낡은 목록이 새 목록을
/// 덮지 않게). `after` (저장 실패 · 완료 안내)는 결과를 버려도 보낸다 — 안내를 잃지 않는다.
fn spawn_skills_view(
    ctx: &Ctx,
    proxy: &tao::event_loop::EventLoopProxy<Cmd>,
    after: impl FnOnce(&tao::event_loop::EventLoopProxy<Cmd>) + Send + 'static,
) {
    spawn_skills_view_after(ctx, proxy, |_| (), move |proxy, ()| after(proxy));
}

/// `spawn_skills_view` 와 같고, 훑기 전에 같은 스레드에서 `before`(저장)를 먼저 한다.
fn spawn_skills_view_after<T: 'static>(
    ctx: &Ctx,
    proxy: &tao::event_loop::EventLoopProxy<Cmd>,
    before: impl FnOnce(u64) -> T + Send + 'static,
    after: impl FnOnce(&tao::event_loop::EventLoopProxy<Cmd>, T) + Send + 'static,
) {
    let request = SKILLS_VIEW_REQUEST.begin();
    let config_file = ctx.config_file.clone();
    let workspace = ctx.workspace.clone();
    let proxy = proxy.clone();
    thread::spawn(move || {
        let done = before(request);
        let view = skills_view(&config_file, &workspace);
        if SKILLS_VIEW_REQUEST.is_latest(request) {
            let _ = eval_call(&proxy, "window.__connectDesktop && window.__connectDesktop.openSkills", &view);
        }
        after(&proxy, done);
    });
}

fn report_skill_save_error(proxy: &tao::event_loop::EventLoopProxy<Cmd>, saved: Result<(), String>) {
    if let Some(payload) = skill_save_rejection(&saved) {
        let _ = eval_call(
            proxy,
            "window.__connectDesktop && window.__connectDesktop.settingsSaved",
            &payload,
        );
    }
}

/// 개별 스킬 적용 ON/OFF 토글 (`skills.disabled` 갱신).
fn set_skill_enabled(config_file: &str, skill_name: &str, enabled: bool) -> Result<(), String> {
    let _guard = config_file::lock();
    ensure_config_writable(config_file)?;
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
    config_file::replace(config_file, &cfg.to_string()).map_err(|e| e.to_string())
}

/// 전체 스킬 일괄 적용 / 일괄 해제.
fn set_all_skills_enabled(config_file: &str, workspace: &str, enabled: bool) -> Result<(), String> {
    set_all_skills_enabled_for_request(config_file, workspace, enabled, None)
}

fn set_all_skills_enabled_for_request(
    config_file: &str,
    workspace: &str,
    enabled: bool,
    request: Option<u64>,
) -> Result<(), String> {
    if request.is_some_and(|r| !SKILLS_VIEW_REQUEST.is_latest(r)) {
        return Ok(());
    }
    // 모두 켜기는 이름이 필요 없다 — 훑지 않는다.
    let view = if enabled { Value::Null } else { skills_view(config_file, workspace) };
    let _guard = config_file::lock();
    if request.is_some_and(|r| !SKILLS_VIEW_REQUEST.is_latest(r)) {
        return Ok(());
    }
    ensure_config_writable(config_file)?;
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
    config_file::replace(config_file, &cfg.to_string()).map_err(|e| e.to_string())
}

/// 새 스킬 생성 — `<workspace>/.connect-code/skills/<slug>/SKILL.md`.
fn create_skill(workspace: &str, m: &Value) -> Result<String, String> {
    let name = m["name"].as_str().unwrap_or("").trim();
    if name.is_empty() {
        return Err(tr!("스킬 이름이 비어 있습니다.", "The skill name is empty."));
    }
    let desc = m["description"].as_str().unwrap_or("").trim();
    let body = skill_body_or_placeholder(name, m["body"].as_str().unwrap_or(""));
    refuse_taken_skill_name(workspace, name, None)?;
    let slug = skill_slug(name);
    let dir = connect_engine::storage::settings_root(std::path::Path::new(workspace)).join("skills").join(&slug);
    let file = dir.join("SKILL.md");
    if file.exists() {
        return Err(tr!("이미 같은 폴더의 스킬이 존재합니다: {}", "A skill already exists in that folder: {}", file.display()));
    }
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    connect_engine::storage::atomic_write(&file, format_skill_markdown(name, desc, &body, "").as_bytes())
        .map_err(|e| e.to_string())?;
    connect_engine::tools::invalidate_skill_index_cache();
    Ok(name.to_string())
}

/// 이름이 같은 스킬은 하나만 쓰이므로 받지 않는다.
fn refuse_taken_skill_name(workspace: &str, name: &str, except: Option<&std::path::Path>) -> Result<(), String> {
    match connect_engine::tools::user_skill_named(std::path::Path::new(workspace), name, except) {
        Some(file) => Err(tr!(
            "같은 이름의 스킬이 이미 있습니다: {}. 다른 이름을 쓰거나 그 스킬을 고치세요.",
            "A skill with this name already exists: {}. Use another name or edit that skill.",
            file.display()
        )),
        None => Ok(()),
    }
}

/// 본문이 비면 안내 한 줄을 넣는다 — 엔진은 본문이 없는 스킬을 목록에서 버리므로(plan/16 SM-5),
/// 비어 있는 채로 저장하면 "만들었다는데 목록에 없는" 스킬이 된다.
fn skill_body_or_placeholder(name: &str, body: &str) -> String {
    if body.trim().is_empty() {
        tr!(
            "# {}\n\n(이 스킬이 따를 지침을 여기에 적으세요.)",
            "# {}\n\n(Write the instructions this skill should follow here.)",
            name.trim()
        )
    } else {
        body.to_string()
    }
}

/// 기존 스킬 파일(`SKILL.md`) 내용 수정 및 이름 변경.
fn update_skill(config_file: &str, m: &Value) -> Result<String, String> {
    let ws = read_config_json(config_file)["workspace"]
        .as_str()
        .unwrap_or("")
        .to_string();
    update_skill_in_workspace(config_file, &ws, m)
}

/// 고치거나 지울 수 있는 `SKILL.md` 인가 — 맞으면 정규화한 경로.
fn editable_skill_file(config_file: &str, workspace: &str, path_str: &str) -> Result<std::path::PathBuf, String> {
    if path_str.is_empty() || !std::path::Path::new(path_str).is_file() {
        return Err(tr!("수정할 스킬 파일을 찾을 수 없습니다: {path_str}", "Skill file to edit not found: {path_str}"));
    }
    // SEC-C06: 정규화 후 `SKILL.md` 파일명과 허용된 스킬 루트(작업공간/데이터 루트/사용자 설정 skills.paths)
    // 내부인지 확인하고, 번들 스킬 루트는 정규화 경로로 차단한다.
    let canon_target = std::fs::canonicalize(path_str)
        .map_err(|e| tr!("스킬 파일 경로를 확인할 수 없습니다: {e}", "Could not resolve skill file path: {e}"))?;
    let is_skill_md = canon_target
        .file_name()
        .map(|n| n.eq_ignore_ascii_case("SKILL.md"))
        .unwrap_or(false);
    if !is_skill_md {
        return Err(tr!(
            "SKILL.md 파일만 수정할 수 있습니다.",
            "Only SKILL.md files can be edited."
        ));
    }
    let cfg_json = read_config_json(config_file);
    let bundled_on = cfg_json.pointer("/skills/bundled").and_then(|v| v.as_bool()) != Some(false);
    if bundled_on {
        if let Some(bundled_root) = connect_engine::bundled_skills::root(None) {
            let canon_bundled = std::fs::canonicalize(&bundled_root).unwrap_or(bundled_root);
            if canon_target.starts_with(&canon_bundled) {
                return Err(tr!(
                    "번들 스킬은 수정할 수 없습니다. 비활성화한 뒤 새 스킬로 만드세요.",
                    "Bundled skills can't be edited. Disable it and create a new skill instead."
                ));
            }
        }
    }
    let ws_p = std::path::Path::new(workspace);
    let in_ws_root_or_sub = !workspace.trim().is_empty()
        && std::fs::canonicalize(ws_p).ok().is_some_and(|canon_ws| {
            canon_target.strip_prefix(&canon_ws).ok().is_some_and(|rel| {
                let comps: Vec<_> = rel.components().collect();
                match comps.as_slice() {
                    [std::path::Component::Normal(_)] => true,
                    [std::path::Component::Normal(dir), std::path::Component::Normal(_)] => {
                        !matches!(dir.to_string_lossy().as_ref(), ".git" | "node_modules" | "target")
                    }
                    _ => false,
                }
            })
        });
    let in_workspace_skills = in_ws_root_or_sub
        || (!workspace.trim().is_empty()
            && [
                connect_engine::storage::settings_root(ws_p).join("skills"),
                connect_engine::storage::root(ws_p).join("skills"),
                ws_p.join(".claude").join("skills"),
                ws_p.join("skills"),
            ]
            .iter()
            .any(|root| std::fs::canonicalize(root).is_ok_and(|root| canon_target.starts_with(&root))));
    if !in_workspace_skills
        && !connect_engine::workspace_exec::is_in_user_skill_dir(ws_p, &cfg_json, std::path::Path::new(path_str))
    {
        return Err(tr!(
            "허용된 스킬 폴더 밖의 파일은 수정할 수 없습니다.",
            "Files outside allowed skill directories cannot be edited."
        ));
    }
    Ok(canon_target)
}

/// 스킬 삭제 — `SKILL.md` 의 이름을 `SKILL.md.deleted` 로 바꾼다(목록에서 사라지고, 되돌리려면 이름만 되돌린다).
fn delete_skill(config_file: &str, workspace: &str, path_str: &str) -> Result<(), String> {
    let target = editable_skill_file(config_file, workspace, path_str.trim())?;
    let deleted_skill_name = connect_engine::p11_runtime::read_skill_text(&target)
        .ok()
        .and_then(|raw| connect_engine::p11_runtime::parse_skill(&raw, &target.to_string_lossy()))
        .map(|rec| rec.name)
        .filter(|n| !n.trim().is_empty());
    let mut removed = target.with_file_name("SKILL.md.deleted");
    if removed.exists() {
        let dur = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        let (secs, millis) = (dur.as_secs(), dur.subsec_millis());
        removed = target.with_file_name(format!("SKILL.md.{secs}-{millis}.deleted"));
        let mut seq = 1u32;
        while removed.exists() {
            removed = target.with_file_name(format!("SKILL.md.{secs}-{millis}-{seq}.deleted"));
            seq += 1;
        }
    }
    std::fs::rename(&target, &removed)
        .map_err(|e| tr!("스킬을 삭제하지 못했습니다: {e}", "Could not delete the skill: {e}"))?;
    if let Some(ref skill_name) = deleted_skill_name {
        let target_key = skill_name.trim().to_lowercase();
        let _guard = config_file::lock();
        if std::path::Path::new(config_file).is_file() {
            let mut cfg = read_config_json(config_file);
            if let Some(arr) = cfg.get_mut("skills").and_then(|s| s.get_mut("disabled")).and_then(|d| d.as_array_mut()) {
                let before = arr.len();
                arr.retain(|v| v.as_str().map(|s| s.trim().to_lowercase() != target_key).unwrap_or(true));
                if arr.len() != before && ensure_config_writable(config_file).is_ok() {
                    let _ = config_file::replace(config_file, &cfg.to_string());
                }
            }
        }
    }
    connect_engine::tools::invalidate_skill_index_cache();
    Ok(())
}

fn update_skill_in_workspace(config_file: &str, workspace: &str, m: &Value) -> Result<String, String> {
    let path_str = m["path"].as_str().unwrap_or("").trim();
    let new_name = m["name"].as_str().unwrap_or("").trim();
    let canon_target = editable_skill_file(config_file, workspace, path_str)?;
    let cfg_json = read_config_json(config_file);
    if new_name.is_empty() {
        return Err(tr!("스킬 이름이 비어 있습니다.", "The skill name is empty."));
    }
    let folder_move = skill_folder_move(
        &cfg_json,
        workspace,
        std::path::Path::new(path_str),
        m["folder"].as_str().unwrap_or(""),
    )?;
    if folder_move.is_some() {
        ensure_config_writable(config_file)?;
    }
    let desc = m["description"].as_str().unwrap_or("").trim();
    let body = skill_body_or_placeholder(new_name, m["body"].as_str().unwrap_or(""));
    // 8차 QA(D-RT-02, 2026-12-04): 이 편집 폼은 name/description/body 만 다룬다 — 기존 파일에
    // 있던 다른 frontmatter 필드(mcp:/triggers:/version: 등)를 보존한다.
    // CP949·UTF-16 도 목록과 같은 디코더로 읽는다. 읽지 못하면 머리말을 잃으므로 덮어쓰지 않는다.
    let old_raw = connect_engine::p11_runtime::read_skill_text(&canon_target)
        .map_err(|e| tr!("기존 스킬 파일을 읽지 못해 저장하지 않았습니다: {e}", "Not saved: the existing skill file could not be read: {e}"))?;
    if body.ends_with(connect_engine::p11_runtime::TRUNCATION_FOOTER)
        && !connect_engine::p11_runtime::extract_skill_body(&old_raw).ends_with(connect_engine::p11_runtime::TRUNCATION_FOOTER)
    {
        return Err(tr!(
            "잘린 스킬 본문으로는 기존 파일을 덮어쓸 수 없습니다.",
            "Refusing to overwrite the skill file with a truncated body."
        ));
    }
    // 이름을 바꿀 때만 본다 — 이미 겹쳐 있는 스킬의 본문 수정은 막지 않는다.
    let old_name = connect_engine::p11_runtime::parse_skill(&old_raw, &canon_target.to_string_lossy()).map(|r| r.name);
    if !old_name.is_some_and(|old| old.trim().to_lowercase() == new_name.to_lowercase()) {
        refuse_taken_skill_name(workspace, new_name, Some(&canon_target))?;
    }
    let extra_frontmatter = extract_extra_frontmatter(&old_raw);
    connect_engine::storage::atomic_write(&canon_target, format_skill_markdown(new_name, desc, &body, &extra_frontmatter).as_bytes())
        .map_err(|e| tr!("스킬 파일을 저장하지 못했습니다: {e}", "Could not save the skill file: {e}"))?;
    connect_engine::tools::invalidate_skill_index_cache();

    // 이름이 바뀌었다면 `skills.disabled` 목록의 이름도 함께 갱신한다.
    let orig_name = m["originalName"].as_str().unwrap_or("").trim();
    if !orig_name.is_empty() && orig_name.to_lowercase() != new_name.to_lowercase() {
        let _guard = config_file::lock();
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
                let _ = config_file::replace(config_file, &cfg.to_string());
            }
        }
    }
    if let Some((from, to)) = folder_move {
        move_skill_folder(config_file, workspace, &from, &to)?;
    }
    Ok(new_name.to_string())
}

/// 탐색기의 "경로 복사" 는 따옴표를 붙여 준다.
fn clean_path_input(path: &str) -> &str {
    path.trim().trim_matches('"').trim()
}

fn configured_skill_paths(cfg: &Value) -> Vec<String> {
    cfg.pointer("/skills/paths")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
        .unwrap_or_default()
}

/// 스킬을 읽어 오는 폴더 — 스킬 폴더를 옮길 수 있는 곳이자 화면의 안내 목록.
fn skill_roots(cfg: &Value, workspace: &str) -> Vec<std::path::PathBuf> {
    let ws = std::path::Path::new(workspace);
    let mut roots = vec![connect_engine::storage::settings_root(ws).join("skills")];
    roots.extend(
        configured_skill_paths(cfg)
            .iter()
            .map(|p| connect_engine::tools::resolve(ws, p))
            .filter(|p| p.is_dir()),
    );
    let on = |key: &str| cfg.pointer(key).and_then(Value::as_bool).unwrap_or(true);
    if on("/integrations/claudeCompat/enabled") && on("/integrations/claudeCompat/loadSkills") {
        roots.push(ws.join(".claude").join("skills"));
        if connect_engine::claude_compat::auto_load_global_claude_plugins(cfg) {
            roots.extend(connect_engine::claude_compat::user_home_dir().map(|h| h.join(".claude").join("skills")));
        }
    }
    roots
}

fn has_other_skill(dir: &std::path::Path, own: &std::path::Path, depth: usize) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else { return false };
    entries.flatten().any(|e| {
        let path = e.path();
        if e.file_type().is_ok_and(|t| t.is_dir()) {
            depth < 3 && has_other_skill(&path, own, depth + 1)
        } else {
            path != own && e.file_name().eq_ignore_ascii_case("SKILL.md")
        }
    })
}

/// `Path::strip_prefix` 와 같고, Windows 에서는 대소문자를 가리지 않는다.
fn path_strip_prefix_ci(path: &std::path::Path, base: &std::path::Path) -> Option<std::path::PathBuf> {
    let mut rest = path.components();
    for want in base.components() {
        let got = rest.next()?;
        let same = got == want
            || (cfg!(windows)
                && got.as_os_str().to_string_lossy().to_lowercase() == want.as_os_str().to_string_lossy().to_lowercase());
        if !same {
            return None;
        }
    }
    Some(rest.as_path().to_path_buf())
}

fn path_starts_with_ci(path: &std::path::Path, base: &std::path::Path) -> bool {
    path_strip_prefix_ci(path, base).is_some()
}

/// 폴더째 옮겨도 되는 스킬 폴더인가 — 스킬을 읽는 폴더 안의 것이거나 폴더로 등록한 것만. 플러그인 · 번들
/// 스킬을 옮기면 그 묶음이 깨지고, `SKILL.md` 파일 하나만 등록한 폴더에는 무관한 파일이 함께 있을 수 있다.
fn skill_folder_movable(cfg: &Value, workspace: &str, dir: &std::path::Path) -> bool {
    let ws = std::path::Path::new(workspace);
    let bundled_on = cfg.pointer("/skills/bundled").and_then(|v| v.as_bool()) != Some(false);
    let bundled = bundled_on && connect_engine::bundled_skills::root(None).is_some_and(|root| path_starts_with_ci(dir, &root));
    let listed = skill_roots(cfg, workspace)
        .iter()
        .any(|root| path_strip_prefix_ci(dir, root).is_some_and(|rest| !rest.as_os_str().is_empty()));
    let registered = configured_skill_paths(cfg).iter().any(|p| {
        let path = connect_engine::tools::resolve(ws, p);
        path.is_dir() && path_starts_with_ci(&path, dir)
    });
    !bundled && (listed || registered)
}

/// 스킬 폴더를 `target` 으로 옮기는 계획(현재 폴더, 새 폴더). 옮길 것이 없으면 `None`.
/// 옮긴 뒤 목록에서 사라지거나 다른 것이 딸려 가는 이동은 거절한다.
fn skill_folder_move(
    cfg: &Value,
    workspace: &str,
    skill_file: &std::path::Path,
    target: &str,
) -> Result<Option<(std::path::PathBuf, std::path::PathBuf)>, String> {
    let target = clean_path_input(target);
    let Some(from) = skill_file.parent() else { return Ok(None) };
    if target.is_empty() {
        return Ok(None);
    }
    let ws = std::path::Path::new(workspace);
    // 상대 경로는 지금 폴더 옆이 기준이다 — 이름만 적으면 이름 바꾸기가 된다.
    let to = connect_engine::tools::resolve(from.parent().unwrap_or(ws), target);
    if to == from {
        return Ok(None);
    }
    if !skill_folder_movable(cfg, workspace, from) {
        return Err(tr!(
            "이 스킬은 폴더를 옮길 수 없습니다(플러그인 · 번들 스킬이거나 SKILL.md 파일 하나만 등록한 경우): {}",
            "This skill's folder can't be moved (plugin or bundled skill, or only its SKILL.md file is registered): {}",
            from.display()
        ));
    }
    if to.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        return Err(tr!("'..' 없이 폴더 경로를 적어 주세요.", "Enter the folder path without '..'."));
    }
    if to.exists() && std::fs::canonicalize(&to).ok() != std::fs::canonicalize(from).ok() {
        return Err(tr!("이미 있는 폴더입니다: {}", "That folder already exists: {}", to.display()));
    }
    // 대소문자만 바꾸는 이름 변경(`to` == `from`)은 허용한다.
    if path_strip_prefix_ci(&to, from).is_some_and(|rest| !rest.as_os_str().is_empty()) {
        return Err(tr!("폴더를 자기 안으로 옮길 수 없습니다.", "A folder can't be moved inside itself."));
    }
    let mut protected = vec![
        ws.to_path_buf(),
        connect_engine::storage::settings_root(ws).join("skills"),
        ws.join(".claude").join("skills"),
    ];
    if let Some(home) = connect_engine::claude_compat::user_home_dir() {
        protected.push(home.join(".claude").join("skills"));
    }
    if protected.iter().any(|p| path_starts_with_ci(p, from)) || has_other_skill(from, skill_file, 0) {
        return Err(tr!(
            "이 폴더에는 다른 스킬이나 작업 폴더가 함께 있어 옮길 수 없습니다: {}",
            "This folder also holds other skills or the work folder, so it can't be moved: {}",
            from.display()
        ));
    }
    // 등록 경로가 이 폴더를 가리키면 등록이 따라가므로 어디로든 옮길 수 있다.
    let follows = configured_skill_paths(cfg).iter().any(|p| {
        let path = connect_engine::tools::resolve(ws, p);
        path.is_dir() && path_starts_with_ci(&path, from)
    });
    let roots = skill_roots(cfg, workspace);
    let listed = roots.iter().any(|root| {
        path_strip_prefix_ci(&to, root).is_some_and(|rest| (1..=3).contains(&rest.components().count()))
    });
    if !follows && !listed {
        let shown = roots.iter().map(|r| r.display().to_string()).collect::<Vec<_>>().join(" · ");
        return Err(tr!(
            "스킬을 읽는 폴더 안으로만 옮길 수 있습니다({shown}). 다른 곳은 먼저 '추가 스킬 폴더'에 등록하세요.",
            "Skills can only be moved inside a folder that is scanned ({shown}). Register other places under 'Extra skill folders' first."
        ));
    }
    Ok(Some((from.to_path_buf(), to)))
}

fn move_skill_folder(
    config_file: &str,
    workspace: &str,
    from: &std::path::Path,
    to: &std::path::Path,
) -> Result<(), String> {
    let failed = |e: std::io::Error| {
        tr!(
            "내용은 저장했지만 폴더를 옮기지 못했습니다(다른 드라이브이거나 사용 중일 수 있습니다): {e}",
            "The content was saved, but the folder could not be moved (another drive, or in use): {e}"
        )
    };
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent).map_err(failed)?;
    }
    std::fs::rename(from, to).map_err(failed)?;
    let ws = std::path::Path::new(workspace);
    for old in configured_skill_paths(&read_config_json(config_file)) {
        if let Some(rest) = path_strip_prefix_ci(&connect_engine::tools::resolve(ws, &old), from) {
            let new = if rest.as_os_str().is_empty() { to.to_path_buf() } else { to.join(rest) };
            update_skill_path(config_file, workspace, &old, &new.to_string_lossy())?;
        }
    }
    connect_engine::tools::invalidate_skill_index_cache();
    Ok(())
}

fn add_skill_path(config_file: &str, workspace: &str, skill_path: &str) -> Result<(), String> {
    let skill_path = clean_path_input(skill_path);
    if skill_path.is_empty()
        || !connect_engine::tools::resolve(std::path::Path::new(workspace), skill_path).exists()
    {
        return Err(tr!("스킬 경로를 찾을 수 없습니다: {skill_path}", "Skill path not found: {skill_path}"));
    }
    let _guard = config_file::lock();
    ensure_config_writable(config_file)?;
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
    config_file::replace(config_file, &cfg.to_string()).map_err(|e| e.to_string())
}

fn update_skill_path(config_file: &str, workspace: &str, old_path: &str, new_path: &str) -> Result<(), String> {
    let new_path = clean_path_input(new_path);
    if new_path.is_empty()
        || !connect_engine::tools::resolve(std::path::Path::new(workspace), new_path).exists()
    {
        return Err(tr!("변경할 스킬 경로를 찾을 수 없습니다: {new_path}", "New skill path not found: {new_path}"));
    }
    let _guard = config_file::lock();
    ensure_config_writable(config_file)?;
    let mut cfg = read_config_json(config_file);
    let mut list: Vec<String> = cfg
        .get("skills")
        .and_then(|s| s.get("paths"))
        .and_then(|a| a.as_array())
        .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
        .unwrap_or_default();
    let Some(pos) = list.iter().position(|p| p == old_path) else {
        return Err(tr!("기존 스킬 경로를 찾을 수 없습니다: {old_path}", "Existing skill path not found: {old_path}"));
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
    config_file::replace(config_file, &cfg.to_string()).map_err(|e| e.to_string())
}

fn remove_skill_path(config_file: &str, skill_path: &str) -> Result<(), String> {
    let _guard = config_file::lock();
    ensure_config_writable(config_file)?;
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
    config_file::replace(config_file, &cfg.to_string()).map_err(|e| e.to_string())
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
        return Err(tr!("폴더가 존재하지 않습니다: {path}", "The folder does not exist: {path}"));
    }
    let _guard = config_file::lock();
    ensure_config_writable(config_file)?;
    let mut cfg = read_config_json(config_file);
    if !cfg["secondBrain"].is_object() {
        cfg["secondBrain"] = serde_json::json!({});
    }
    cfg["secondBrain"]["path"] = Value::String(path.to_string());
    config_file::replace(config_file, &cfg.to_string()).map_err(|e| e.to_string())
}

/// RD5-4(실행 QA 5차 2026-12-03): 볼트 경로 저장 실패를 화면에 돌려줄 호출들 (JS 함수, 인자).
/// 예전에는 `settingsSaved` 만 불렀는데, 그것은 전역 `statusEl` 에만 쓰고 노트 브라우저 창은
/// 자기 상태 줄(`bStatus`)을 따로 써서 실패가 아무 데도 보이지 않았다. 브라우저 창의 상태 줄로
/// 보내고(`onSecondBrainPathError`), 옛 폴더 설정 창을 위해 `settingsSaved` 도 유지한다.
/// 호출자는 대화 영역 경고(`notice`)도 함께 낸다.
fn second_brain_path_error_calls(err: &str) -> Vec<(&'static str, Value)> {
    vec![
        (
            "window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.onSecondBrainPathError",
            serde_json::json!({ "error": err }),
        ),
        (
            "window.__connectDesktop && window.__connectDesktop.settingsSaved",
            serde_json::json!({ "applied": [], "rejected": [err] }),
        ),
    ]
}

// ── 좌측 작업 폴더 & 파일 탐색기 패널 ──────────────────────────────────────────

/// 한 폴더에서 화면에 보내는 항목 상한 — 화면이 멈추지 않을 만큼만 두고, 넘으면 그 사실을 알린다.
const MAX_DIR_ENTRIES: usize = 5000;

/// 가장 늦게 요청한 파일 목록 갱신의 번호 — 앞선 갱신의 늦은 결과는 버린다.
static TREE_REQUEST: AtomicU64 = AtomicU64::new(0);

type GitStatus = (Option<String>, HashMap<String, String>);

/// 마지막으로 읽은 작업 폴더와 그 `git` 결과.
static LAST_GIT: Mutex<Option<(String, GitStatus)>> = Mutex::new(None);

fn cached_git(workspace: &str) -> Option<GitStatus> {
    let last = LAST_GIT.lock().unwrap_or_else(|e| e.into_inner());
    last.as_ref().filter(|(ws, _)| ws == workspace).map(|(_, git)| git.clone())
}

/// `git` 을 기다리지 않는 목록. 같은 폴더의 지난 표시가 있으면 그대로 쓰고, 없으면 표시가
/// 아직 없다고 알린다.
fn quick_tree_view(config_file: &str, workspace: &str) -> Value {
    match cached_git(workspace) {
        Some(git) => workspace_tree_report(config_file, workspace, git),
        None => {
            let mut view = workspace_tree_report(config_file, workspace, Default::default());
            view["gitPending"] = Value::Bool(true);
            view
        }
    }
}

fn send_tree_report(proxy: &tao::event_loop::EventLoopProxy<Cmd>, view: &Value) {
    let _ = eval_call(
        proxy,
        "window.__connectDesktop && window.__connectDesktop.updateWorkspaceTree",
        view,
    );
}

/// 파일 목록을 다른 작업을 막지 않고 보낸다. `git` 은 한 번 부르는 데 1초가 넘는 PC 가 있어
/// 목록을 먼저 보이고 브랜치 · 변경 표시는 뒤에 채운다 (BUG-004 · BUG-010). 화면 지시를
/// 처리하는 루프에서 직접 읽으면 그동안 누른 버튼이 밀린다 (9차 BUG-005).
fn spawn_workspace_tree(ctx: &Ctx, proxy: &tao::event_loop::EventLoopProxy<Cmd>) {
    let ctx = ctx.clone();
    let proxy = proxy.clone();
    let request = TREE_REQUEST.fetch_add(1, Ordering::SeqCst) + 1;
    let latest = move || TREE_REQUEST.load(Ordering::SeqCst) == request;
    thread::spawn(move || {
        let quick = quick_tree_view(&ctx.config_file, &ctx.workspace);
        if !latest() {
            return;
        }
        send_tree_report(&proxy, &quick);
        let full = workspace_tree_view(&ctx.config_file, &ctx.workspace);
        if latest() {
            send_tree_report(&proxy, &full);
        }
    });
}

/// 입력한 작업 폴더 — 따옴표를 뗀 전체 경로만 받는다. `..` 같은 상대 경로는 어디를 가리키는지 알 수 없다(49차 BUG-104).
fn work_folder_input(raw: &str) -> Result<String, String> {
    let path = clean_path_input(raw);
    if !path.is_empty() && !std::path::Path::new(path).is_absolute() {
        return Err(tr!(
            "작업 폴더는 전체 경로로 입력해 주세요 (예: C:\\work\\project): {path}",
            "Enter the full path of the work folder (for example C:\\work\\project): {path}"
        ));
    }
    Ok(path.to_string())
}

fn switch_workspace(config_file: &str, target: &str) -> Result<String, String> {
    let target = work_folder_input(target)?;
    let trimmed = target.as_str();
    if trimmed.is_empty() {
        return Err(tr!("작업 폴더 경로가 비어 있습니다.", "The work folder path is empty."));
    }
    let p = std::path::Path::new(trimmed);
    if !p.is_dir() {
        return Err(tr!("폴더를 찾을 수 없습니다: {trimmed}", "Folder not found: {trimmed}"));
    }
    let normalized = std::fs::canonicalize(p)
        .map(|cp| {
            let s = cp.to_string_lossy().into_owned();
            s.strip_prefix(r"\\?\").unwrap_or(&s).to_string()
        })
        .unwrap_or_else(|_| trimmed.to_string());
    let _guard = config_file::lock();
    ensure_config_writable(config_file)?;
    let mut cfg = read_config_json(config_file);
    cfg["workspace"] = Value::String(normalized.clone());
    push_recent_workspace(&mut cfg, &normalized);
    config_file::replace(config_file, &cfg.to_string()).map_err(|e| e.to_string())?;
    Ok(normalized)
}

fn pick_folder_dialog(initial_dir: &str, title: &str) -> Option<String> {
    #[cfg(target_os = "windows")]
    {
        let init_bs = initial_dir.replace('/', "\\");
        // SEC-H11: 경로·제목을 PowerShell 문자열 보간 대신 환경변수로 전달(ASCII/유니코드 스마트 따옴표 인젝션 원천 차단).
        match run_powershell_sta_env(
            &modern_folder_dialog_script(),
            &[("CC_INIT_DIR", &init_bs), ("CC_TITLE", title)],
        ) {
            Some(out) => {
                let picked = out.trim().to_string();
                return if picked.is_empty() || picked == "CANCEL" { None } else { Some(picked) };
            }
            None => {}
        }
        let ps = "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; \
             Add-Type -AssemblyName System.Windows.Forms; \
             $d = New-Object System.Windows.Forms.FolderBrowserDialog; \
             $d.Description = $env:CC_TITLE; \
             $d.ShowNewFolderButton = $true; \
             if ($env:CC_INIT_DIR -and (Test-Path -LiteralPath $env:CC_INIT_DIR)) { $d.SelectedPath = $env:CC_INIT_DIR }; \
             if ($d.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) { Write-Output $d.SelectedPath }";
        let out = run_powershell_sta_env(ps, &[("CC_INIT_DIR", initial_dir), ("CC_TITLE", title)])?;
        let s = out.trim().to_string();
        if s.is_empty() {
            None
        } else {
            Some(s)
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (initial_dir, title);
        None
    }
}

/// SEC-H11 (CWE-427): Windows 시스템 PowerShell 을 System32 절대 경로로 해석한다.
#[cfg(target_os = "windows")]
fn system_powershell_exe() -> std::path::PathBuf {
    let sys_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    let candidate = std::path::PathBuf::from(sys_root)
        .join("System32")
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe");
    if candidate.is_file() {
        candidate
    } else {
        std::path::PathBuf::from("powershell.exe")
    }
}

/// STA PowerShell 에서 스크립트를 돌리고 표준 출력을 돌려준다. 실행하지 못했거나 종료 코드가 0 이 아니면 `None`.
/// 스크립트는 `-EncodedCommand` 로 넘기고 동적 값은 환경변수로만 전달한다.
#[cfg(target_os = "windows")]
fn run_powershell_sta_env(script: &str, envs: &[(&str, &str)]) -> Option<String> {
    use base64::Engine as _;
    let utf16: Vec<u8> = script.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    let encoded = base64::engine::general_purpose::STANDARD.encode(utf16);
    let mut cmd = Command::new(system_powershell_exe());
    workspace_ops::hide_console_window(&mut cmd);
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let out = cmd
        .args(["-NoProfile", "-STA", "-NonInteractive", "-EncodedCommand", &encoded])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// `IFileOpenDialog`(폴더 고르기 모드)를 부르는 정적 스크립트. 사용자가 취소하면 `CANCEL` 을 출력한다.
#[cfg(target_os = "windows")]
fn modern_folder_dialog_script() -> String {
    r#"[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class CcFolderPicker {
  [ComImport, Guid("DC1C5A9C-E88A-4dde-A5A1-60F82A20AEF7")] class FileOpenDialogCom { }
  [ComImport, Guid("43826d1e-e718-42ee-bc55-a1e261c37bfe"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
  interface IShellItem {
    void BindToHandler(IntPtr pbc, ref Guid bhid, ref Guid riid, out IntPtr ppv);
    void GetParent(out IShellItem ppsi);
    void GetDisplayName(uint sigdnName, [MarshalAs(UnmanagedType.LPWStr)] out string name);
  }
  [ComImport, Guid("42f85136-db7e-439c-85f1-e4075d135fc8"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
  interface IFileDialog {
    [PreserveSig] int Show(IntPtr parent);
    void SetFileTypes(uint count, IntPtr types);
    void SetFileTypeIndex(uint index);
    void GetFileTypeIndex(out uint index);
    void Advise(IntPtr events, out uint cookie);
    void Unadvise(uint cookie);
    void SetOptions(uint options);
    void GetOptions(out uint options);
    void SetDefaultFolder(IShellItem item);
    void SetFolder(IShellItem item);
    void GetFolder(out IShellItem item);
    void GetCurrentSelection(out IShellItem item);
    void SetFileName([MarshalAs(UnmanagedType.LPWStr)] string name);
    void GetFileName([MarshalAs(UnmanagedType.LPWStr)] out string name);
    void SetTitle([MarshalAs(UnmanagedType.LPWStr)] string title);
    void SetOkButtonLabel([MarshalAs(UnmanagedType.LPWStr)] string text);
    void SetFileNameLabel([MarshalAs(UnmanagedType.LPWStr)] string text);
    void GetResult(out IShellItem item);
  }
  [DllImport("shell32.dll", CharSet = CharSet.Unicode, PreserveSig = false)]
  static extern void SHCreateItemFromParsingName(string path, IntPtr pbc, ref Guid riid, out IShellItem item);
  public static string Pick(string initial, string title) {
    var dialog = (IFileDialog)new FileOpenDialogCom();
    uint options; dialog.GetOptions(out options);
    dialog.SetOptions(options | 0x20 | 0x40 | 0x800);
    dialog.SetTitle(title);
    if (!string.IsNullOrEmpty(initial) && System.IO.Directory.Exists(initial)) {
      var iid = new Guid("43826d1e-e718-42ee-bc55-a1e261c37bfe");
      IShellItem folder; SHCreateItemFromParsingName(initial, IntPtr.Zero, ref iid, out folder);
      dialog.SetFolder(folder);
    }
    int hr = dialog.Show(IntPtr.Zero);
    if (hr == unchecked((int)0x800704C7)) return "CANCEL";
    if (hr != 0) Marshal.ThrowExceptionForHR(hr);
    IShellItem result; dialog.GetResult(out result);
    string path; result.GetDisplayName(0x80058000, out path);
    return path;
  }
}
'@
[Console]::WriteLine([CcFolderPicker]::Pick($env:CC_INIT_DIR, $env:CC_TITLE))
"#
    .to_string()
}

/// 저장 위치를 사용자가 고르게 한다 — 취소하면 `Ok(None)`, 대화상자를 띄우지 못하면 `Err` (호출자가 기본 위치로 물러난다).
fn save_file_dialog(initial_dir: &std::path::Path, file_name: &str, filter: &str) -> Result<Option<std::path::PathBuf>, ()> {
    #[cfg(target_os = "windows")]
    {
        let dir_str = initial_dir.to_string_lossy().into_owned();
        let ps = "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; \
             Add-Type -AssemblyName System.Windows.Forms; \
             $d = New-Object System.Windows.Forms.SaveFileDialog; \
             $d.InitialDirectory = $env:CC_DIR; $d.FileName = $env:CC_NAME; $d.Filter = $env:CC_FILTER; $d.OverwritePrompt = $true; \
             if ($d.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) { Write-Output $d.FileName } else { Write-Output 'CANCEL' }";
        let out = run_powershell_sta_env(
            ps,
            &[("CC_DIR", &dir_str), ("CC_NAME", file_name), ("CC_FILTER", filter)],
        )
        .ok_or(())?;
        let picked = out.trim();
        if picked.is_empty() || picked == "CANCEL" {
            return Ok(None);
        }
        Ok(Some(std::path::PathBuf::from(picked)))
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (initial_dir, file_name, filter);
        Err(())
    }
}

fn workspace_tree_view(config_file: &str, workspace: &str) -> Value {
    let git = workspace_ops::git_workspace_status(workspace);
    *LAST_GIT.lock().unwrap_or_else(|e| e.into_inner()) = Some((workspace.to_string(), git.clone()));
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
    let (tree, truncated) = if root.is_dir() {
        list_workspace_dir(root, root, &git_status_map).unwrap_or_default()
    } else {
        (Vec::new(), false)
    };
    // 하위 폴더는 눌렀을 때 읽는다 — 폴더가 하나라도 있으면 화면 목록은 작업 폴더의 일부다.
    let has_dirs = tree.iter().any(|n| n["kind"] == "dir");
    serde_json::json!({
        "workspace": workspace,
        "folderName": folder_name,
        "gitBranch": git_branch,
        "recentWorkspaces": recent,
        "totalEntries": tree.len(),
        "tree": tree,
        "truncated": truncated,
        // 목록에 없는 파일이 있을 수 있다 — 화면은 검색을 이쪽에 맡긴다.
        "partial": truncated || has_dirs,
    })
}


fn is_ignored_runtime_file(name: &str, depth: usize) -> bool {
    depth == 0 && matches!(name, "session.json" | "control.json")
}

/// 폴더 하나의 항목 — 폴더 먼저, 이름순. 하위 폴더는 들어가지 않는다. `.git` 만 숨긴다.
/// 둘째 값은 상한을 넘어 잘렸는가.
fn list_workspace_dir(
    root: &std::path::Path,
    dir: &std::path::Path,
    git_map: &HashMap<String, String>,
) -> Result<(Vec<Value>, bool), String> {
    let rd = std::fs::read_dir(dir).map_err(|e| e.to_string())?;
    let depth = usize::from(dir != root);
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(ft) = entry.file_type() else { continue };
        // 폴더를 가리키는 링크 · 정션은 폴더로 보인다 — 작업 폴더 밖이면 열 때 거절한다.
        let is_dir = ft.is_dir() || (ft.is_symlink() && entry.path().is_dir());
        if is_dir {
            if name != ".git" {
                dirs.push((name, entry.path(), ft.is_symlink()));
            }
        } else if !is_ignored_runtime_file(&name, depth) {
            let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
            files.push((name, entry.path(), size, ft.is_symlink()));
        }
    }
    dirs.sort_by_key(|d| d.0.to_lowercase());
    files.sort_by_key(|f| f.0.to_lowercase());
    let truncated = dirs.len() + files.len() > MAX_DIR_ENTRIES;

    let rel_of = |p: &std::path::Path| p.strip_prefix(root).unwrap_or(p).to_string_lossy().replace('\\', "/");
    let mut out: Vec<Value> = dirs
        .into_iter()
        .map(|(name, p, link)| serde_json::json!({ "name": name, "path": p.to_string_lossy(), "relPath": rel_of(&p), "kind": "dir", "isLink": link }))
        .collect();
    out.extend(files.into_iter().map(|(name, p, size, link)| {
        let rel = rel_of(&p);
        let mut entry = serde_json::json!({ "name": name, "path": p.to_string_lossy(), "relPath": rel, "kind": "file", "size": size, "isLink": link });
        if let Some(gs) = git_map.get(&rel) {
            entry["gitStatus"] = Value::String(gs.clone());
        }
        entry
    }));
    out.truncate(MAX_DIR_ENTRIES);
    Ok((out, truncated))
}

/// 화면에서 폴더를 눌렀을 때의 응답. 작업 폴더 밖(`..` · 절대 경로 · 밖을 가리키는 링크)은 거절한다.
fn workspace_dir_view(workspace: &str, rel: &str) -> Value {
    let root = std::path::Path::new(workspace);
    let dir = root.join(rel);
    let inside = match (std::fs::canonicalize(root), std::fs::canonicalize(&dir)) {
        (Ok(r), Ok(d)) => d.starts_with(&r),
        _ => false,
    };
    let listed = if inside {
        let git_map = cached_git(workspace).map(|g| g.1).unwrap_or_default();
        list_workspace_dir(root, &dir, &git_map)
    } else {
        Err(tr!("작업 폴더 안의 폴더가 아니거나 없는 폴더입니다.", "Not a folder inside the work folder."))
    };
    match listed {
        Ok((entries, truncated)) => serde_json::json!({ "workspace": workspace, "relPath": rel, "entries": entries, "truncated": truncated }),
        Err(error) => serde_json::json!({ "workspace": workspace, "relPath": rel, "entries": [], "error": error }),
    }
}

fn file_mtime_ms(meta: &std::fs::Metadata) -> Option<u64> {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
}

/// 편집기를 연 때의 내용인지 가르는 지문. 수정 시각만 보면 시각을 보존하는 도구의 변경을 놓친다.
fn content_hash(bytes: &[u8]) -> String {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

fn is_likely_binary(bytes: &[u8]) -> bool {
    if bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF]) {
        return false;
    }
    let sample = &bytes[..bytes.len().min(8192)];
    sample.contains(&0)
}

/// 파일명 확장자로 이미지 MIME 을 판단한다 — 웹뷰 `<img>` 로 바로 그릴 수 있는 형식만.
fn image_mime_for(name: &str) -> Option<&'static str> {
    let lower = name.to_ascii_lowercase();
    let ext = lower.rsplit('.').next().unwrap_or("");
    match ext {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        "bmp" => Some("image/bmp"),
        "ico" => Some("image/x-icon"),
        "svg" => Some("image/svg+xml"),
        _ => None,
    }
}

fn resolve_inside_workspace(workspace: &str, file_path: &str) -> Result<std::path::PathBuf, String> {
    let ws_root = std::fs::canonicalize(workspace)
        .map_err(|e| tr!("작업 폴더를 확인할 수 없습니다: {e}", "Could not resolve the work folder: {e}"))?;
    let p = std::path::Path::new(file_path);
    let candidate = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::path::Path::new(workspace).join(p)
    };
    let canon = std::fs::canonicalize(&candidate)
        .map_err(|_| tr!("파일을 찾을 수 없습니다: {}", "File not found: {}", candidate.display()))?;
    if !canon.starts_with(&ws_root) {
        return Err(tr!("작업 폴더 밖의 파일은 편집할 수 없습니다.", "Files outside the work folder cannot be edited."));
    }
    if !canon.is_file() {
        return Err(tr!("편집할 수 있는 파일이 아닙니다: {}", "This is not an editable file: {}", candidate.display()));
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
    // SEC-C05: 작업공간(또는 이 작업공간의 첨부 폴더) 밖의 임의 파일을 읽기 전에 경계를 강제한다.
    let att_dir = connect_engine::session::attachments_dir(workspace);
    let inside_ws = connect_engine::workspace_guard::is_within_workspace(std::path::Path::new(workspace), &clean_resolved);
    let inside_att = connect_engine::workspace_guard::is_within_workspace(&att_dir, &clean_resolved);
    if !inside_ws && !inside_att {
        return serde_json::json!({
            "ok": false,
            "name": name,
            "path": clean_resolved.to_string_lossy(),
            "relPath": rel,
            "editable": false,
            "error": tr!("작업 폴더 밖의 파일은 미리볼 수 없습니다.", "Cannot preview files outside the workspace."),
        });
    }
    if !clean_resolved.is_file() {
        return serde_json::json!({
            "ok": false,
            "name": name,
            "path": clean_resolved.to_string_lossy(),
            "relPath": rel,
            "editable": false,
            "error": tr!("파일을 찾을 수 없습니다: {}", "File not found: {}", clean_resolved.display()),
        });
    }
    let meta = std::fs::metadata(&clean_resolved).ok();
    let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
    let mtime_ms = meta.as_ref().and_then(file_mtime_ms);
    let readonly = meta
        .as_ref()
        .map(|m| m.permissions().readonly())
        .unwrap_or(false);
    if let Some(mime) = image_mime_for(&name) {
        const MAX_IMAGE_BYTES: usize = 20 * 1024 * 1024;
        if size > MAX_IMAGE_BYTES as u64 {
            return serde_json::json!({
                "ok": false,
                "name": name,
                "path": clean_resolved.to_string_lossy(),
                "relPath": rel,
                "size": size,
                "image": true,
                "editable": false,
                "error": tr!("이미지가 너무 커서 미리볼 수 없습니다(20MB 초과).", "Image is too large to preview (over 20MB)."),
            });
        }
        let bytes = match std::fs::read(&clean_resolved) {
            Ok(bytes) => bytes,
            Err(e) => {
                return serde_json::json!({
                    "ok": false,
                    "name": name,
                    "path": clean_resolved.to_string_lossy(),
                    "relPath": rel,
                    "size": size,
                    "editable": false,
                    "error": tr!("파일을 읽지 못했습니다: {e}", "Could not read the file: {e}"),
                });
            }
        };
        if bytes.len() > MAX_IMAGE_BYTES {
            return serde_json::json!({
                "ok": false,
                "name": name,
                "path": clean_resolved.to_string_lossy(),
                "relPath": rel,
                "size": size,
                "image": true,
                "editable": false,
                "error": tr!("이미지가 너무 커서 미리볼 수 없습니다(20MB 초과).", "Image is too large to preview (over 20MB)."),
            });
        }
        use base64::Engine as _;
        let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
        return serde_json::json!({
            "ok": true,
            "name": name,
            "path": clean_resolved.to_string_lossy(),
            "relPath": rel,
            "size": size,
            "mtimeMs": mtime_ms,
            "readonly": readonly,
            "image": true,
            "mime": mime,
            "dataUrl": format!("data:{mime};base64,{b64}"),
            "editable": false,
        });
    }
    let max_bytes = 512 * 1024;
    let bytes = {
        use std::io::Read;
        match std::fs::File::open(&clean_resolved).and_then(|f| {
            let mut buf = Vec::new();
            f.take((max_bytes + 1) as u64).read_to_end(&mut buf)?;
            Ok(buf)
        }) {
            Ok(bytes) => bytes,
            Err(e) => {
                return serde_json::json!({
                    "ok": false,
                    "name": name,
                    "path": clean_resolved.to_string_lossy(),
                    "relPath": rel,
                    "size": size,
                    "editable": false,
                    "error": tr!("파일을 읽지 못했습니다: {e}", "Could not read the file: {e}"),
                });
            }
        }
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
            "error": tr!("바이너리 파일이거나 텍스트로 미리볼 수 없는 형식입니다.", "This is a binary file or a format that cannot be previewed as text."),
        });
    }
    let truncated = bytes.len() > max_bytes || size > max_bytes as u64;
    let slice = connect_engine::tools::text_prefix(&bytes, max_bytes);
    let inside_ws = resolve_inside_workspace(workspace, &clean_resolved.to_string_lossy()).is_ok();
    match connect_engine::tools::decode_file_with_meta(slice) {
        Ok(decoded) => serde_json::json!({
            "ok": true,
            "name": name,
            "path": clean_resolved.to_string_lossy(),
            "relPath": rel,
            "size": size,
            "mtimeMs": mtime_ms,
            "diskHash": content_hash(&bytes),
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
            "error": tr!("바이너리 파일이거나 텍스트로 미리볼 수 없는 형식입니다.", "This is a binary file or a format that cannot be previewed as text."),
        }),
    }
}

#[derive(Default)]
struct SaveOptions {
    /// 연 뒤 바뀐 파일도 덮어쓴다.
    force: bool,
    /// 원래 코드 페이지로 쓸 수 없으면 UTF-8 로 바꾼다 (사용자가 동의한 경우).
    convert_to_utf8: bool,
    /// 없어진 파일을 다시 만든다 — `(인코딩, 줄바꿈)`.
    recreate: Option<(String, String)>,
    /// 연 때 받은 내용 지문.
    expected_hash: Option<String>,
}

/// 사이드바 파일 편집기 저장 — 작업 폴더 경계 검사 및 외부 변경 충돌(`mtimeMs`) 감지 + 인코딩/BOM/줄바꿈 보존.
fn save_workspace_file(
    workspace: &str,
    file_path: &str,
    content: &str,
    expected_mtime_ms: Option<u64>,
    options: &SaveOptions,
) -> Result<Value, String> {
    if file_path.trim().is_empty() {
        return Err(tr!("저장할 파일 경로가 비어 있습니다.", "The path to save is empty."));
    }
    let canon = match resolve_inside_workspace(workspace, file_path) {
        Ok(canon) => canon,
        Err(error) => {
            let target = std::path::Path::new(workspace).join(file_path);
            if target.exists() {
                return Err(error);
            }
            // Q-48: 작업 폴더 밖의 없는 경로(`../x.txt` 등)는 "다시 만들 수 있다" 가 아니라 거절이다.
            workspace_ops::resolve_new_inside(workspace, file_path)?;
            let Some((encoding, line_ending)) = &options.recreate else {
                return Ok(serde_json::json!({
                    "ok": false,
                    "missing": true,
                    "path": file_path,
                    "error": tr!("파일이 없어졌습니다(이름 변경 · 삭제). 같은 이름으로 다시 만들 수 있습니다.", "The file is gone (renamed or deleted). It can be created again under the same name."),
                }));
            };
            return recreate_file(workspace, file_path, content, encoding, line_ending, options.convert_to_utf8);
        }
    };
    if let Ok(meta) = std::fs::metadata(&canon) {
        if meta.permissions().readonly() {
            return Err(tr!("읽기 전용 파일이어서 저장할 수 없습니다.", "The file is read-only and cannot be saved."));
        }
        if !options.force {
            let cur = file_mtime_ms(&meta);
            let touched = matches!((expected_mtime_ms, cur), (Some(exp), Some(cur)) if cur != exp);
            let rewritten = options.expected_hash.as_deref().is_some_and(|expected| {
                std::fs::read(&canon).is_ok_and(|now| content_hash(&now) != expected)
            });
            if touched || rewritten {
                return Ok(serde_json::json!({
                    "ok": false,
                    "conflict": true,
                    "path": file_path,
                    "mtimeMs": cur,
                    "error": tr!("파일이 열린 뒤 외부에서 변경되었습니다. 덮어쓰시겠습니까?", "The file was changed outside the app after it was opened. Overwrite it?"),
                }));
            }
        }
    }
    let mut converted = false;
    // 원래 인코딩을 모르면 UTF-8 로 바꿔 쓰게 되므로, 읽지 못한 파일에는 쓰지 않는다.
    let orig_bytes = std::fs::read(&canon)
        .map_err(|e| tr!("원래 파일을 읽지 못해 저장하지 않았습니다: {e}", "Not saved: the existing file could not be read: {e}"))?;
    let out_bytes = if let Ok(orig) = connect_engine::tools::decode_file_with_meta(&orig_bytes) {
        if orig.lossy {
            return Err(tr!("원본 파일 인코딩을 손실 없이 판독할 수 없어 저장이 거부되었습니다.", "Saving was refused because the original encoding cannot be read without loss."));
        }
        // 원래 들어 있던 U+FFFD 는 그대로 저장한다 — 늘어난 것만 손상이다.
        if content.matches('\u{FFFD}').count() > orig.text.matches('\u{FFFD}').count() {
            return Err(tr!("손상된 대체 문자(U+FFFD)가 포함되어 저장할 수 없습니다.", "Cannot save: the text contains damaged replacement characters (U+FFFD)."));
        }
        // 편집 칸은 줄바꿈을 모두 `\n` 으로 바꾼다 — 섞인 파일은 원본의 것을 되돌린다 (BUG-002).
        let (text, line_ending) = if connect_engine::tools::keeps_own_line_endings(&orig) {
            (connect_engine::tools::restore_line_endings(&orig.text, content), connect_engine::tools::LineEnding::Mixed)
        } else {
            (content.to_string(), orig.line_ending)
        };
        match encode_for_save(&text, orig.encoding, line_ending, options.convert_to_utf8) {
            Ok((bytes, changed)) => {
                converted = changed;
                bytes
            }
            Err(refusal) => return refusal.into_result(file_path),
        }
    } else {
        content.as_bytes().to_vec()
    };
    write_saved_file(&canon, &out_bytes, file_path, converted)
}

enum SaveRefusal {
    /// 코드 페이지에 없는 글자 — UTF-8 로 바꿀지 묻는다.
    NeedsConversion,
    Failed(String),
}

impl SaveRefusal {
    fn into_result(self, file_path: &str) -> Result<Value, String> {
        match self {
            SaveRefusal::NeedsConversion => Ok(serde_json::json!({
                "ok": false,
                "needsConversion": true,
                "path": file_path,
                "error": tr!("이 파일의 인코딩(ANSI 코드 페이지, 예: CP949)으로는 쓸 수 없는 글자가 있어 저장하지 않았습니다. UTF-8 로 바꾸면 저장할 수 있습니다.", "Not saved: some characters cannot be written in this file's ANSI code page (for example CP949). It can be saved after converting to UTF-8."),
            })),
            SaveRefusal::Failed(message) => Err(message),
        }
    }
}

/// `(바이트, UTF-8 로 바꿨는가)`. 동의 없이는 인코딩을 바꾸지 않는다 (BUG-003).
fn encode_for_save(
    text: &str,
    encoding: connect_engine::tools::FileEncoding,
    line_ending: connect_engine::tools::LineEnding,
    convert_to_utf8: bool,
) -> Result<(Vec<u8>, bool), SaveRefusal> {
    use connect_engine::tools::{encode_file_with_meta, FileEncoding};
    match encode_file_with_meta(text, encoding, line_ending) {
        Ok(bytes) => Ok((bytes, false)),
        Err(_) if encoding == FileEncoding::AnsiCodePage => {
            if !convert_to_utf8 {
                return Err(SaveRefusal::NeedsConversion);
            }
            encode_file_with_meta(text, FileEncoding::Utf8, line_ending)
                .map(|bytes| (bytes, true))
                .map_err(|e| SaveRefusal::Failed(tr!("인코딩 변환 실패: {e}", "Encoding conversion failed: {e}")))
        }
        Err(e) => Err(SaveRefusal::Failed(tr!("파일 인코딩에 실패했습니다: {e}", "Could not encode the file: {e}"))),
    }
}

fn recreate_file(
    workspace: &str,
    file_path: &str,
    content: &str,
    encoding: &str,
    line_ending: &str,
    convert_to_utf8: bool,
) -> Result<Value, String> {
    use connect_engine::tools::{FileEncoding, LineEnding};
    let target = workspace_ops::resolve_new_inside(workspace, file_path)?;
    let encoding = [
        FileEncoding::Utf8Bom,
        FileEncoding::Utf16LeBom,
        FileEncoding::Utf16BeBom,
        FileEncoding::AnsiCodePage,
    ]
    .into_iter()
    .find(|e| e.as_str() == encoding)
    .unwrap_or(FileEncoding::Utf8);
    let line_ending = if line_ending == "crlf" { LineEnding::CrLf } else { LineEnding::Lf };
    let (bytes, converted) = match encode_for_save(content, encoding, line_ending, convert_to_utf8) {
        Ok(done) => done,
        Err(refusal) => return refusal.into_result(file_path),
    };
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| tr!("상위 폴더를 생성하지 못했습니다: {e}", "Could not create the parent folder: {e}"))?;
    }
    write_saved_file(&target, &bytes, file_path, converted)
}

fn write_saved_file(target: &std::path::Path, bytes: &[u8], file_path: &str, converted: bool) -> Result<Value, String> {
    connect_engine::storage::write_user_file(target, bytes)
        .map_err(|e| tr!("파일을 저장하지 못했습니다: {e}", "Could not save the file: {e}"))?;
    let meta = std::fs::metadata(target).ok();
    Ok(serde_json::json!({
        "ok": true,
        "path": file_path,
        "size": meta.as_ref().map(|m| m.len()).unwrap_or(bytes.len() as u64),
        "mtimeMs": meta.as_ref().and_then(file_mtime_ms),
        "diskHash": content_hash(bytes),
        "converted": converted,
    }))
}

#[cfg(test)]
mod tests {
    /// 시험은 cargo 없이 실행 파일을 직접 돌려도 실제 데이터 폴더를 쓰지 않는다 — 엔진은 이 crate 의 시험에서
    /// `cfg!(test)` 가 아니라, 실행 파일을 보고 알아채야 한다. cargo 가 넣는 변수를 지우고 이 시험만 다시 돌려 본다.
    #[test]
    fn a_directly_started_test_binary_stays_out_of_the_real_data_folder() {
        let root = connect_engine::session::data_root();
        assert!(super::is_desktop_test_temp_path(&root), "{}", root.display());
        if std::env::var_os("CARGO_PKG_NAME").is_none() {
            return;
        }
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::a_directly_started_test_binary_stays_out_of_the_real_data_folder"])
            .env_remove("CARGO_PKG_NAME")
            .env_remove(connect_engine::session::DATA_DIR_VAR)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success() && text.contains("1 passed"), "{text}");
    }

    /// 37차 QA BUG-1210-002: 같은 작업 폴더를 다른 창이 잡고 있으면 알아채고, 놓으면 다시 잡는다.
    #[test]
    fn a_second_window_on_the_same_folder_is_detected() {
        let dir = std::env::temp_dir().join(format!("cc-wslock-{}", uuid::Uuid::new_v4()));
        let session = dir.join("session.json");
        assert!(super::claim_workspace_lock(&session), "first window holds the folder");
        // 다른 창(다른 파일 핸들)은 같은 잠금을 잡지 못한다.
        let other = std::fs::OpenOptions::new().write(true).open(dir.join("window.lock")).unwrap();
        assert!(matches!(other.try_lock(), Err(std::fs::TryLockError::WouldBlock)));
        drop(other);
        // 이 창이 다른 폴더로 옮기면 앞 폴더를 놓는다 — 그 뒤엔 다른 창이 그 폴더를 잡을 수 있다.
        let elsewhere = dir.join("b").join("session.json");
        assert!(super::claim_workspace_lock(&elsewhere));
        let other = std::fs::OpenOptions::new().write(true).open(dir.join("window.lock")).unwrap();
        other.try_lock().expect("the first folder is released after switching");
        // 다른 창이 잡고 있는 폴더로 오면 "공유 중"으로 본다.
        assert!(!super::claim_workspace_lock(&session), "the folder is held by the other window");
        drop(other);
        assert!(super::claim_workspace_lock(&session));
        *super::WORKSPACE_LOCK.lock().unwrap() = None;
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 37차 QA BUG-1210-005: 같은 되돌리기 경고는 3초 안에 한 번만. 다른 글이나 3초 뒤에는 다시 보인다.
    #[test]
    fn repeated_undo_warnings_are_shown_once() {
        let t0 = std::time::Instant::now();
        let s = std::time::Duration::from_millis;
        assert!(!super::repeated_undo_warning("nothing to undo #1210", t0));
        assert!(super::repeated_undo_warning("nothing to undo #1210", t0 + s(200)));
        assert!(super::repeated_undo_warning("nothing to undo #1210", t0 + s(400)));
        assert!(!super::repeated_undo_warning("a different warning #1210", t0 + s(500)));
        assert!(!super::repeated_undo_warning("nothing to undo #1210", t0 + s(600)));
        assert!(!super::repeated_undo_warning("nothing to undo #1210", t0 + s(4000)));
    }

    /// 37차 QA BUG-1210-007: 첫 응답 대기 안내는 안내 카드로, 나머지 stderr 는 경고 카드로.
    #[test]
    fn the_first_response_wait_line_is_shown_as_info() {
        let line = format!("{} — 계속 기다립니다. 300초 동안 응답이 없으면 실패로 처리합니다.", connect_engine::provider::WAITING_NOTICE_PREFIX);
        let (text, level) = super::engine_stderr_notice(&line);
        assert_eq!(level, "info");
        assert!(!text.starts_with("connect-engine:"), "{text}");
        let english = format!("{} — still waiting.", connect_engine::provider::WAITING_NOTICE_PREFIX_EN);
        assert_eq!(super::engine_stderr_notice(&english).1, "info");
        assert_eq!(super::engine_stderr_notice("thread 'main' panicked").1, "warning");
    }

    #[test]
    fn running_prompt_is_added_once() {
        let history = vec![serde_json::json!({ "role": "assistant", "content": "hi" })];
        let shown = super::with_running_prompt(history, "do it");
        assert_eq!(shown.len(), 2);
        assert_eq!(super::with_running_prompt(shown, "do it").len(), 2);
    }



    #[test]
    fn a_folder_given_on_the_command_line_is_the_work_folder() {
        let base = std::env::temp_dir().join(format!("connect-args-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(base.join("proj")).unwrap();
        let open = |args: &[&str]| {
            let args: Vec<String> = std::iter::once("connect-desktop").chain(args.iter().copied()).map(String::from).collect();
            workspace_from_args(&args, &base).map(std::path::PathBuf::from)
        };
        let proj = std::path::absolute(base.join("proj")).unwrap();
        assert_eq!(open(&["--workspace", "proj"]), Some(proj.clone()));
        assert_eq!(open(&["--workspace=proj"]), Some(proj.clone()));
        assert_eq!(open(&["--cwd", proj.to_str().unwrap()]), Some(proj.clone()));
        assert_eq!(open(&[&format!("--cwd={}", proj.to_str().unwrap())]), Some(proj.clone()));
        assert_eq!(open(&["proj"]), Some(proj.clone()));
        assert_eq!(open(&["no-such-folder"]), None);
        assert_eq!(open(&["--workspace", "gone"]), Some(std::path::absolute(base.join("gone")).unwrap()));
        assert_eq!(open(&[]), None);

        let check_cli = |raw: &[&str]| {
            let v: Vec<String> = std::iter::once("connect-desktop").chain(raw.iter().copied()).map(String::from).collect();
            validate_desktop_cli_args(&v)
        };
        assert_eq!(check_cli(&["--version"]), Ok(Some(DesktopCliImmediate::Version)));
        assert_eq!(check_cli(&["-V"]), Ok(Some(DesktopCliImmediate::Version)));
        assert_eq!(check_cli(&["--help"]), Ok(Some(DesktopCliImmediate::Help)));
        assert_eq!(check_cli(&["--bridge", "vscode", "--workspace", "proj"]), Ok(None));
        assert!(check_cli(&["--workspce", "proj"]).is_err());
        assert!(check_cli(&["--bogus"]).is_err());
        assert!(check_cli(&["--cwd"]).is_err());
        let _ = std::fs::remove_dir_all(&base);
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

    /// 스킬은 이제 프로그램 공용 폴더 하나에 쌓이므로, 스킬 개수를 세는 시험은 한 번에 하나만 돌고 시작할 때 시험용 공용
    /// 폴더의 스킬을 비운다(시험용 데이터 루트가 임시 폴더 안일 때만).
    fn shared_skills_sandbox(ws: &std::path::Path) -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let skills = connect_engine::storage::settings_root(ws).join("skills");
        if skills.starts_with(std::env::temp_dir()) {
            let _ = std::fs::remove_dir_all(&skills);
        }
        connect_engine::tools::invalidate_skill_index_cache();
        guard
    }

    fn tmp(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("connect-dt-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a2a_local_token_is_generated_once_and_only_when_required() {
        let dir = tmp("a2a-token");
        let ws = dir.to_str().unwrap();

        let mut cfg = connect_engine::agent_manager::AgentsConfig::default();
        cfg.a2a.require_token = false;
        assert_eq!(ensure_a2a_local_token(&cfg, ws), None, "off by default — no token minted");

        cfg.a2a.require_token = true;
        let first = ensure_a2a_local_token(&cfg, ws).expect("a token once required");
        assert!(!first.trim().is_empty());
        let second = ensure_a2a_local_token(&cfg, ws).expect("still required");
        assert_eq!(first, second, "the same workspace must keep the same token across calls");

        // Turning it back off stops requiring a token, but does not forget the stored one.
        cfg.a2a.require_token = false;
        assert_eq!(ensure_a2a_local_token(&cfg, ws), None);
        cfg.a2a.require_token = true;
        assert_eq!(ensure_a2a_local_token(&cfg, ws), Some(first));

        let _ = std::fs::remove_dir_all(&dir);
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
        // 깨진 파일이어도 엔진 문구와 같은 언어다.
        std::fs::write(&cfg, r#"{"language": "en", "model": }"#).unwrap();
        assert_eq!(configured_ui_locale(cfg.to_str().unwrap()), Some("en-US"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_generation_keys_show_in_the_settings_view_and_yield_to_a_saved_value() {
        let dir = std::env::temp_dir().join(format!("connect-legacy-gen-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let config = dir.join("config.json");
        std::fs::write(&config, r#"{"temperature":0.2,"maxIterations":3}"#).unwrap();
        let config = config.to_string_lossy().to_string();
        let workspace = dir.to_string_lossy().to_string();

        let view = settings_view(&config, &workspace);
        assert_eq!(view["generation"]["temperature"], 0.2);
        assert_eq!(view["runtime"]["maxIterations"], 3);

        save_settings(&config, &workspace, &serde_json::json!({ "generation.temperature": 1.4 }));
        let saved = read_config_json(&config);
        assert_eq!(saved["generation"]["temperature"], 1.4);
        assert_eq!(saved["runtime"]["maxIterations"], 3);
        assert!(saved.get("temperature").is_none() && saved.get("maxIterations").is_none(), "{saved}");
        let loaded = connect_engine::config::Settings::load(&Some(config.clone().into())).unwrap();
        assert!((loaded.temperature - 1.4).abs() < 1e-9);
        assert_eq!(loaded.max_iterations, 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 49차 BUG-043: 이름이 둘 이상인 설정은 저장할 때 모든 이름에 반영되고, 비울 때 모든 이름에서 지워진다.
    /// 표 전체를 돈다 — 다른 이름으로 A 를 적고, 화면에서 B 를 저장하면 B 로 읽힌다.
    #[test]
    fn saving_a_setting_updates_every_name_it_has_and_clearing_removes_them_all() {
        use connect_engine::config::{setting_paths, SETTING_NAMES};
        // 묶음 이름은 그 안의 항목 하나로, 그 밖은 이름 그대로 (파일에 있던 값, 화면에서 저장하는 값).
        let samples = |canonical: &str| -> Option<(&'static str, Value, Value)> {
            let pair = |leaf: &'static str, a: Value, b: Value| Some((leaf, a, b));
            use serde_json::json;
            match canonical {
                "baseUrl" => pair("", json!("http://a.test/v1"), json!("http://b.test/v1")),
                "permissionMode" => pair("", json!("readOnly"), json!("dangerFullAccess")),
                "outputLanguage" => pair("", json!("ko"), json!("en")),
                "maxContextFiles" => pair("", json!(5), json!(6)),
                "completionVerification" => pair(".maxVerificationRetries", json!(1), json!(3)),
                "smartRouter" => pair(".enabled", json!(true), json!(false)),
                "contextWindow.compaction" => pair(".targetRatio", json!(0.4), json!(0.6)),
                "integrations.plugins" => pair(".enabled", json!(true), json!(false)),
                "integrations.claudeCompat" => pair(".autoLoadGlobalPlugins", json!(true), json!(false)),
                "secondBrain.retrieval.mode" => pair("", json!("keyword"), json!("hybrid")),
                "secondBrain.compile.extractEntities"
                | "hooks.contextInjection.injectReadme"
                | "integrations.mcp.enabled"
                | "integrations.mcp.passImages" => pair("", json!(true), json!(false)),
                "runtime.maxBashCallsPerRun" | "runtime.maxIterations" => pair("", json!(3), json!(4)),
                "contextWindow.warnThresholdRatio" | "contextWindow.compaction.targetRatio" => pair("", json!(0.5), json!(0.6)),
                "smartRouter.lightModel" | "smartRouter.heavyModel" => pair("", json!("m-a"), json!("m-b")),
                "integrations.mcp.defaultRequestTimeoutMs" => pair("", json!(2000), json!(3000)),
                "secondBrain.path" => pair("", json!("C:/a"), json!("C:/b")),
                "contextWindow.maxTokens" => pair("", json!(4096), json!(8192)),
                "generation.temperature" | "generation.topP" => pair("", json!(0.1), json!(0.2)),
                "generation.topK" => pair("", json!(5), json!(6)),
                "generation.maxOutputTokens" => pair("", json!(512), json!(1024)),
                // 설정 화면이 저장하지 않는 이름(파일 · 가져오기 전용) — 읽기 쪽은 엔진 시험이 본다.
                "apiKey" | "maxIterations" | "maxTokens" | "stubMode" | "topP" | "topK" | "reasoningEffort" => None,
                other => panic!("표에 새 설정이 생겼다 — 시험 값을 더한다: {other}"),
            }
        };
        let at = |file: &Value, path: &str| -> Option<Value> {
            path.split('.').try_fold(file, |node, key| node.get(key)).cloned()
        };
        let dir = tmp("names");
        let cfg = dir.join("config.json");
        let (path, ws) = (cfg.to_str().unwrap(), dir.to_str().unwrap());
        let mut failures = Vec::new();
        for &(_, names) in SETTING_NAMES {
            let canonical = names[0];
            let Some((leaf, a, b)) = samples(canonical) else { continue };
            let shown = format!("{canonical}{leaf}");
            for other in &names[1..] {
                let old = format!("{other}{leaf}");
                // 옛 이름만 적힌 파일 → 화면이 그 값을 보이고, 새 값을 저장하면 어느 이름으로 읽어도 새 값이다.
                let mut file = serde_json::json!({});
                file[old.as_str()] = a.clone();
                connect_engine::config::expand_dotted_keys(&mut file);
                std::fs::write(&cfg, file.to_string()).unwrap();
                let seen = at(&settings_view(path, ws), &shown);
                let mut advanced = serde_json::json!({});
                advanced[shown.as_str()] = b.clone();
                save_settings(path, ws, &serde_json::json!({ "advanced": advanced }));
                let saved: Value = serde_json::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
                let stale: Vec<String> =
                    setting_paths(&shown).into_iter().filter(|p| at(&saved, p).is_some_and(|v| v != b)).collect();
                if at(&saved, &shown) != Some(b.clone()) || !stale.is_empty() || seen != Some(a.clone()) {
                    failures.push(format!("save {old}: shown before {seen:?}, after {saved}"));
                }
                // 비우면 어느 이름에도 남지 않는다.
                if shown.contains('.') {
                    save_settings(path, ws, &serde_json::json!({ "unset": [shown.clone()] }));
                    let cleared: Value = serde_json::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
                    let left: Vec<String> = setting_paths(&shown).into_iter().filter(|p| at(&cleared, p).is_some()).collect();
                    if !left.is_empty() {
                        failures.push(format!("unset {old}: left {left:?}"));
                    }
                }
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    /// 옛 자리의 MCP 서버 목록이 남으면 화면에서 지운 서버가 되살아난다. 내보내기는 지금 적용되는 값을 싣는다.
    #[test]
    fn a_saved_server_list_replaces_old_lists_and_an_export_has_one_value_per_setting() {
        let dir = tmp("names-mcp");
        let cfg = dir.join("config.json");
        let (path, ws) = (cfg.to_str().unwrap(), dir.to_str().unwrap());
        let file = serde_json::json!({
            "integrations": { "mcp": { "servers": [{ "name": "keep", "command": "a" }] } },
            "mcpServers": {
                "gone": { "command": "b" },
                "old": { "command": "c", "env": { "TOKEN": "DUMMY-OLD" }, "cwd": "C:/x", "apiKey": "DUMMY-KEY" },
                "broken": { "command": "d", "args": "not-a-list" },
            },
            "secondBrain": { "retrieval": { "mode": "keyword" }, "retrievalMode": "hybrid" },
        });
        std::fs::write(&cfg, file.to_string()).unwrap();
        let out = dir.join("export.json");
        export_settings(path, out.to_str().unwrap()).unwrap();
        let exported: Value = serde_json::from_str(&std::fs::read_to_string(&out).unwrap()).unwrap();
        assert_eq!(exported["secondBrain"]["retrievalMode"], "keyword", "{exported}");

        // 화면에는 옛 자리의 서버까지 보인다. 하나를 지우고 저장하면 지운 것은 되살아나지 않고, 가려 보낸 값은 그대로다.
        let mut shown = settings_view(path, ws)["integrations"]["mcp"]["servers"].as_array().cloned().unwrap();
        assert_eq!(shown.len(), 3, "{shown:?}");
        assert!(!Value::Array(shown.clone()).to_string().contains("DUMMY"), "{shown:?}");
        shown.retain(|server| server["name"] != "gone");
        save_settings(path, ws, &serde_json::json!({ "advanced": { "integrations.mcp.servers": shown } }));
        let saved = read_config_json(path);
        let mut names: Vec<String> = McpManager::configured_in(&saved).into_iter().map(|s| s.name).collect();
        names.sort();
        assert_eq!(names, ["keep", "old"], "{saved}");
        assert!(saved["integrations"]["mcp"]["servers"].to_string().contains("DUMMY-OLD"), "{saved}");
        // 모르는 칸 · 읽지 못하는 항목 · 비밀 이름의 칸은 저장해도 남는다.
        let old = saved["integrations"]["mcp"]["servers"].as_array().unwrap().iter().find(|s| s["name"] == "old").unwrap();
        assert_eq!((&old["cwd"], &old["apiKey"]), (&serde_json::json!("C:/x"), &serde_json::json!("DUMMY-KEY")), "{saved}");
        assert_eq!(saved["mcpServers"], serde_json::json!({ "broken": { "command": "d", "args": "not-a-list" } }), "{saved}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 옛 자리에만 저장된 서버도 내보낸 파일의 빈 값에 토큰을 돌려받는다.
    #[test]
    fn an_import_keeps_the_token_of_a_server_stored_in_an_old_list() {
        let disk = serde_json::json!({ "mcpServers": { "m": { "command": "node", "env": { "KEY": "DUMMY-M" } } } });
        let mut incoming = serde_json::json!({ "integrations": { "mcp": { "servers": [{ "name": "m", "command": "node", "env": { "KEY": "" } }] } } });
        restore_exported_blanks(&disk, &mut incoming);
        assert_eq!(incoming["integrations"]["mcp"]["servers"][0]["env"]["KEY"], "DUMMY-M", "{incoming}");
    }

    /// plan/42 D-1: 설정에 모드가 없거나 모르는 값이면 RUN 이다(AUTO 는 모든 권한을 묻지 않으므로 기본이 아니다).
    /// 명시한 `auto` 는 그대로 존중한다.
    #[test]
    fn the_default_mode_is_run_and_an_explicit_auto_is_kept() {
        let dir = tmp("defmode");
        let cfg = dir.join("config.json");
        let path = cfg.to_str().unwrap();
        std::fs::write(&cfg, serde_json::json!({ "model": "m1" }).to_string()).unwrap();
        assert_eq!(configured_mode(path), "run");
        std::fs::write(&cfg, serde_json::json!({ "mode": "nonsense" }).to_string()).unwrap();
        assert_eq!(configured_mode(path), "run");
        std::fs::write(&cfg, serde_json::json!({ "mode": "auto" }).to_string()).unwrap();
        assert_eq!(configured_mode(path), "auto");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 앱이 스스로 만드는 파일의 모드는 사용자가 고른 것이 아니다 — 적으면 환경 변수의 읽기 전용이 빠진다.
    #[test]
    fn the_first_config_leaves_the_modes_open_and_the_editor_shows_the_used_mode() {
        let first = first_config();
        assert!(first.get("mode").is_none() && first.get("permissionMode").is_none(), "{first}");
        let dir = tmp("shown-mode");
        let cfg = dir.join("config.json");
        let path = cfg.to_str().unwrap();
        for (written, shown) in [("readOnly", "readOnly"), ("alles", "")] {
            std::fs::write(&cfg, serde_json::json!({ "permissions": { "defaultMode": written } }).to_string()).unwrap();
            assert_eq!(settings_view(path, dir.to_str().unwrap())["_effective"]["permissionMode"], shown, "{written}");
        }
        // 파일의 문제는 파일 경로를 함께 보인다.
        assert_eq!(connection_status(path, &[], "", None)["configPath"], path);
        // 적힌 모드를 쓸 수 없는 동안에는 남의 요청도 받지 않는다.
        for (written, open) in [("alles", false), ("readOnly", true)] {
            std::fs::write(&cfg, serde_json::json!({ "permissions": { "defaultMode": written } }).to_string()).unwrap();
            let mut agents = connect_engine::agent_manager::AgentsConfig::default();
            (agents.a2a.enabled, agents.a2a.local_server_enabled) = (true, true);
            close_a2a_unless_usable(&mut agents, &connect_engine::config::Settings::load(&Some(cfg.clone())));
            assert_eq!(agents.a2a.local_server_enabled, open, "{written}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 가져오기 · 저장이 쓸 수 없는 모드를 말없이 바꾸지 않는다.
    #[test]
    fn a_mode_that_cannot_be_used_is_shown_before_an_import_and_kept_by_a_save() {
        let dir = tmp("unusable-mode");
        let cfg = dir.join("config.json");
        let path = cfg.to_str().unwrap();
        let import = |settings: Value| preview_import_settings(path, &serde_json::json!({ "connectCode": settings }).to_string()).unwrap();
        for written in [serde_json::json!({ "defaultMode": "read-only" }), serde_json::json!("read-only")] {
            std::fs::write(&cfg, serde_json::json!({ "permissions": written }).to_string()).unwrap();
            let change = import(serde_json::json!({ "permissionMode": "workspaceWrite" }))["permissionChange"].clone();
            assert_eq!((change["from"].as_str(), change["to"].as_str()), (Some("read-only"), Some("workspaceWrite")), "{written}");
        }
        let mut settings = serde_json::json!({ "permissions": "read-only" });
        merge_settings(&mut settings, &serde_json::json!({ "permissions": { "nonInteractive": { "defaultAction": "deny" } } }));
        assert_eq!(settings["permissions"]["defaultMode"], "read-only", "{settings}");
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
        // BUG-003: 거절 항목은 값 뒤에 사유(허용 값)를 붙여 돌려준다.
        let reason_of = |prefix: &str| rejected.iter().find(|r| r.starts_with(prefix)).cloned().unwrap_or_default();
        let mode_msg = reason_of("mode=telepathy");
        assert!(mode_msg.contains("auto") || mode_msg.contains("allowed") || mode_msg.contains("허용"), "{mode_msg}");
        let url_msg = reason_of("baseUrl=ftp://nope");
        assert!(url_msg.contains("http"), "{url_msg}");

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

    /// 설정 화면의 `undo.showWarnings` 체크박스는 `advanced["undo.showWarnings"]` 로 올라온다
    /// (`overlay.js` SCHEMA 의 점 표기 키 그대로). `ALLOWED_SECTIONS` 에 `"undo"` 가 없으면
    /// `expand_dotted_keys` 가 중첩까지는 해 줘도 `save_settings` 가 조용히 버린다 — 화면에선
    /// 체크박스가 꺼졌는데 디스크엔 전혀 안 남는 현상으로, CDP 로 실제 설정 화면을 열어
    /// 토글·저장·재확인까지 해 보고서야 찾았다.
    /// 35차 QA BUG-008: 바꾼 항목만 온 저장은 그 항목만 쓰고, 기존 키는 두고, 비운 선택 항목은 지운다.
    #[test]
    fn save_settings_writes_only_what_the_screen_sent_and_removes_unset_keys() {
        let dir = tmp("save-changed-only");
        let cfg = dir.join("config.json");
        std::fs::write(&cfg, r#"{"goal":{"maxIterations":7},"generation":{"topP":0.5,"temperature":0.2}}"#).unwrap();
        let path = cfg.to_str().unwrap();
        let ws = dir.to_string_lossy().to_string();

        // 아무것도 안 바꾸고 저장 — 파일 내용이 늘지 않는다.
        let (_, rejected) = save_settings(path, &ws, &serde_json::json!({ "type": "desktop:saveSettings", "advanced": {} }));
        assert!(rejected.is_empty(), "{rejected:?}");
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
        for key in ["mode", "baseUrl", "workspace", "runtime", "plan", "secondBrain", "contextWindow", "hooks"] {
            assert!(v.get(key).is_none(), "{key} 가 생겼다: {v}");
        }
        assert_eq!(v["goal"], serde_json::json!({ "maxIterations": 7 }));

        let m = serde_json::json!({
            "type": "desktop:saveSettings",
            "advanced": { "generation.temperature": 0.9 },
            "unset": ["generation.topP"],
        });
        let (applied, rejected) = save_settings(path, &ws, &m);
        assert!(rejected.is_empty(), "{rejected:?}");
        assert!(applied.contains(&"generation".to_string()), "{applied:?}");
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
        assert_eq!(v["generation"], serde_json::json!({ "temperature": 0.9 }));
        assert_eq!(v["goal"], serde_json::json!({ "maxIterations": 7 }));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_settings_persists_the_undo_section_from_the_advanced_payload() {
        let dir = tmp("save-undo");
        let cfg = dir.join("config.json");
        std::fs::write(&cfg, serde_json::json!({}).to_string()).unwrap();
        let ws = dir.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let m = serde_json::json!({
            "type": "desktop:saveSettings",
            "workspace": ws.to_string_lossy(),
            "advanced": { "undo.showWarnings": false }
        });
        let (applied, _rejected) = save_settings(cfg.to_str().unwrap(), ws.to_str().unwrap(), &m);
        assert!(applied.contains(&"undo".to_string()), "applied={applied:?}");
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
        assert_eq!(v["undo"]["showWarnings"], false);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// plan/41 Q-08: `desktop.*`·`ui.*` 설정은 "저장했습니다" 로 끝나지 않고 실제로 파일에 남는다.
    #[test]
    fn save_settings_persists_the_desktop_and_ui_sections() {
        let dir = tmp("save-desktop-ui");
        let cfg = dir.join("config.json");
        std::fs::write(&cfg, serde_json::json!({}).to_string()).unwrap();
        let ws = dir.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let m = serde_json::json!({
            "type": "desktop:saveSettings",
            "workspace": ws.to_string_lossy(),
            "advanced": { "desktop.enabled": true, "desktop.askBefore": "always", "ui.hideHookNotices": false, "run.confirmCritical": true }
        });
        let (applied, rejected) = save_settings(cfg.to_str().unwrap(), ws.to_str().unwrap(), &m);
        assert!(applied.contains(&"desktop".to_string()) && applied.contains(&"ui".to_string()), "applied={applied:?}");
        assert!(rejected.is_empty(), "{rejected:?}");
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
        assert_eq!(v["desktop"]["enabled"], true);
        assert_eq!(v["ui"]["hideHookNotices"], false);
        // 48차 BUG-006: RUN 의 네트워크·MCP 확인 키도 화면에서 저장된다.
        assert!(applied.contains(&"run".to_string()), "applied={applied:?}");
        assert_eq!(v["run"]["confirmCritical"], true);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `BUG-001`(12차 QA, 2026-12-01): 대기열에 다음 프롬프트가 있는 상태에서 `connect-engine.exe`
    /// 가 패닉 등으로 죽으면, 자식 프로세스가 이미 죽었으므로 `engine_is_generating` 은
    /// `engine_busy` 값과 무관하게 즉시 "idle"로 보인다 — `recover_from_unexpected_engine_exit`
    /// 가 대기열을 비우기 전에 워커가 이 틈(200ms 폴링)으로 다음 프롬프트를 집어가 재실행해
    /// 버리고 화면이 다시 `Running`에 고착됐다. `engine_crash_recovering` 이 그 틈을 막는다:
    /// 프로세스가 죽었고(`engine=None`) `engine_busy` 도 이미 꺼졌더라도, 복구 중에는 "생성
    /// 중"으로 취급해 워커의 자동 디스패치(L1183 `!engine_is_generating`)를 막아야 한다.
    #[test]
    fn engine_crash_recovering_flag_keeps_the_dispatch_gate_closed_even_after_the_process_is_gone() {
        let dir = tmp("crash-recover-gate");
        let ctx = Ctx {
            ipc: ipc_channel().0,
            engine_bin: std::path::PathBuf::new(),
            workspace_shared: Arc::new(Mutex::new(dir.to_string_lossy().to_string())),
            workspace: dir.to_string_lossy().to_string(),
            config_file: String::new(),
            engine: Arc::new(Mutex::new(None)),
            engine_busy: Arc::new(AtomicBool::new(false)),
            engine_crash_recovering: Arc::new(AtomicBool::new(false)),
            pending_queue: Arc::new(Mutex::new(Vec::new())),
            window_hwnd: Arc::new(Mutex::new(0)),
            window_size: Arc::new(Mutex::new((1200, 760))),
            window_position: Arc::new(Mutex::new(None)),
            regen_prompts: Arc::new(Mutex::new(HashMap::new())),
            latest_prompt: Arc::new(Mutex::new(String::new())),
            turn_start: Arc::default(),
            current_prompt_id: Arc::new(Mutex::new(String::new())),
            live_turn: Arc::new(Mutex::new(live_turn::LiveTurn::default())),
            shown: Arc::default(),
            held_files: Arc::default(),
            stop_epoch: Arc::new(AtomicU64::new(0)),
            last_models_fetch_at: Arc::new(Mutex::new(None)),
            ipc_wake: Arc::new((Mutex::new(false), std::sync::Condvar::new())),
            local_a2a: Arc::new(Mutex::new(LocalA2aInner::default())),
            unsaved: Arc::new(Mutex::new(Vec::new())),
            unsaved_windows: Arc::new(Mutex::new(Vec::new())),
            mcp_host: Arc::default(),
            missing_workspace: Arc::new(Mutex::new(None)),
            terminal: Arc::new(Mutex::new(TerminalState::default())),
        desktop_ctl: desktop_control::DesktopControl::new(),
        };

        // 정상적인 유휴 상태: 프로세스도 없고 busy 도 꺼져 있다 — 디스패치해도 된다.
        assert!(!engine_is_generating(&ctx), "idle without a process must allow the next dispatch");

        // 패닉으로 자식이 이미 죽었지만(engine=None), 아직 복구(대기열 비우기)가 끝나지 않았다.
        // 복구 플래그가 없다면 이 상태는 idle로 보여 큐가 조기에 발사된다 — 그것이 BUG-001.
        ctx.engine_crash_recovering.store(true, Ordering::SeqCst);
        assert!(
            engine_is_generating(&ctx),
            "while recovering from a crash, the dispatch gate must stay closed even though the process is already gone"
        );

        // 복구가 끝나면 다시 열린다.
        ctx.engine_crash_recovering.store(false, Ordering::SeqCst);
        assert!(!engine_is_generating(&ctx), "once recovery finishes, dispatch must be allowed again");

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
        // 제목은 화면 언어를 따른다 (BUG-805).
        let (user, assistant) = (tr!("사용자", "User"), tr!("어시스턴트", "Assistant"));
        assert!(text.contains(&format!("## {user}\n\n질문\n")), "{text}");
        assert!(text.contains(&format!("## {assistant}\n\n답\n")), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// plan/07 §3.2-1: 중지 · 승인/질문 응답만 우선 통로로, 나머지는 도착 순서 그대로 일반 통로로.
    #[test]
    fn ipc_queue_routes_stop_and_replies_to_the_priority_lane() {
        let (ipc, inbox) = ipc_channel();
        for msg in [
            serde_json::json!({ "type": "prompt", "value": "a" }),
            serde_json::json!({ "type": "permissionDecision", "requestId": "r1" }),
            serde_json::json!({ "type": "desktop:cancelQueuedPrompt", "promptId": "p1" }),
            serde_json::json!({ "type": "stopGeneration" }),
            serde_json::json!({ "type": "exportChat" }),
            serde_json::json!({ "type": "userQuestionDecision", "requestId": "q1" }),
            serde_json::json!({ "noType": true }),
        ] {
            ipc.push(msg);
        }
        let priority: Vec<String> = inbox
            .take_priority()
            .iter()
            .map(|m| m["type"].as_str().unwrap_or("").to_string())
            .collect();
        assert_eq!(priority, ["permissionDecision", "stopGeneration", "userQuestionDecision"]);
        assert!(inbox.take_priority().is_empty(), "우선 통로는 한 번에 모두 비워진다");
        let mut normal = Vec::new();
        while let Some(m) = inbox.next_normal() {
            normal.push(m["type"].as_str().unwrap_or("").to_string());
        }
        // 취소는 자기가 가리키는 prompt 를 앞지르지 않는다 — 일반 통로에 도착 순서대로 남는다.
        assert_eq!(normal, ["prompt", "desktop:cancelQueuedPrompt", "exportChat", ""]);
        assert!(inbox.next_normal().is_none(), "비었으면 기다리지 않고 None");
    }

    /// plan/07 §3.2-3: 빠르게 이어 친 초안은 디바운스 뒤 폴더별 마지막 글 한 번만 적고,
    /// `Flush` 는 기다리지 않고 바로 적은 뒤 알린다.
    #[test]
    fn draft_writer_debounces_to_the_latest_text_and_flushes_on_demand() {
        let written: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
        let sink = written.clone();
        let (tx, rx) = mpsc::channel();
        let writer = thread::spawn(move || {
            run_draft_writer(rx, Duration::from_millis(60), Duration::from_secs(5), move |ws, text| {
                sink.lock().unwrap().push((ws.to_string(), text.to_string()));
            })
        });
        for text in ["a", "ab", "abc"] {
            tx.send(DraftCmd::Save("ws1".into(), text.into())).unwrap();
        }
        tx.send(DraftCmd::Save("ws2".into(), "other".into())).unwrap();
        assert!(written.lock().unwrap().is_empty(), "디바운스 전에는 적지 않는다");
        thread::sleep(Duration::from_millis(250));
        let mut first = written.lock().unwrap().clone();
        first.sort();
        assert_eq!(first, [("ws1".to_string(), "abc".to_string()), ("ws2".to_string(), "other".to_string())]);

        // 창 닫기: 디바운스를 기다리지 않고 바로 적는다.
        tx.send(DraftCmd::Save("ws1".into(), "last words".into())).unwrap();
        let (done_tx, done_rx) = mpsc::channel();
        tx.send(DraftCmd::Flush(done_tx)).unwrap();
        done_rx.recv_timeout(Duration::from_secs(2)).expect("flush must be acknowledged");
        assert_eq!(written.lock().unwrap().last().unwrap().1, "last words");

        // 보내는 쪽이 사라지면 남은 초안을 적고 끝난다.
        tx.send(DraftCmd::Save("ws3".into(), "pending".into())).unwrap();
        drop(tx);
        writer.join().unwrap();
        assert_eq!(written.lock().unwrap().last().unwrap(), &("ws3".to_string(), "pending".to_string()));
        assert_eq!(written.lock().unwrap().len(), 4);
    }

    /// 쉬지 않고 쳐도(디바운스가 계속 밀려도) 최대 지연마다는 적는다.
    #[test]
    fn draft_writer_writes_at_the_max_delay_while_typing_continuously() {
        let written: Arc<Mutex<Vec<String>>> = Arc::default();
        let sink = written.clone();
        let (tx, rx) = mpsc::channel();
        let writer = thread::spawn(move || {
            run_draft_writer(rx, Duration::from_millis(100), Duration::from_millis(200), move |_, text| {
                sink.lock().unwrap().push(text.to_string());
            })
        });
        for i in 0..12 {
            tx.send(DraftCmd::Save("ws".into(), format!("t{i}"))).unwrap();
            thread::sleep(Duration::from_millis(40));
        }
        assert!(!written.lock().unwrap().is_empty(), "480ms 동안 쉬지 않고 쳤어도 200ms 상한으로 적어야 한다");
        drop(tx);
        writer.join().unwrap();
        assert_eq!(written.lock().unwrap().last().unwrap(), "t11");
    }

    /// plan/07 §3.1: 묶는 것은 글 · 생각 조각뿐이다. 끝 · 승인 · 질문 · 오류 · 상태는 바로 보낸다.
    #[test]
    fn only_text_and_reasoning_chunks_are_batched() {
        assert!(is_batchable_stream_line(r#"{"type":"streamChunk","value":"hi"}"#));
        assert!(is_batchable_stream_line(r#"{"value":"x","type":"reasoningChunk"}"#));
        for line in [
            r#"{"type":"streamEnd"}"#,
            r#"{"type":"streamStart"}"#,
            r#"{"type":"permissionRequest","request":{"requestId":"r"}}"#,
            r#"{"type":"userQuestion","value":"streamChunk"}"#,
            r#"{"type":"error","message":"\"streamChunk\""}"#,
            r#"{"type":"agentStatus"}"#,
            "not json \"streamChunk\"",
        ] {
            assert!(!is_batchable_stream_line(line), "{line}");
        }
    }

    #[test]
    fn stream_batch_flushes_at_64_items_or_16kb_and_reports_a_16ms_deadline() {
        let mut batch = StreamBatch::default();
        assert!(batch.deadline().is_none(), "빈 묶음은 기한 없이 기다린다");
        for i in 0..63 {
            assert!(!batch.push(format!("{{\"type\":\"streamChunk\",\"value\":\"{i}\"}}")));
        }
        let deadline = batch.deadline().expect("조각이 있으면 마감 시각이 있다");
        assert!(deadline <= std::time::Instant::now() + STREAM_BATCH_WINDOW);
        assert!(batch.push("{}".into()), "64번째 줄에서 바로 보낸다");
        assert_eq!(batch.take().len(), 64);
        assert!(batch.deadline().is_none() && batch.lines.is_empty() && batch.bytes == 0);
        assert!(batch.push("x".repeat(STREAM_BATCH_MAX_BYTES)), "16KB 에 닿으면 바로 보낸다");
    }

    /// plan/07 §3.1: 손으로 `\` · `'` 를 바꾸던 이스케이프 대신 `serde_json` 한 번 — 줄바꿈 · 따옴표 ·
    /// 역슬래시 · 유니코드 줄 구분자가 있어도 원래 JSON 글이 그대로 돌아온다.
    #[test]
    fn js_literals_round_trip_quotes_backslashes_and_line_separators() {
        let msg = serde_json::json!({ "type": "streamChunk", "value": "a'b\"c\\d\ne\u{2028}f</script>" });
        let raw = msg.to_string();
        let lit = js_string_literal(&raw);
        assert_eq!(serde_json::from_str::<String>(&lit).unwrap(), raw);
        assert_eq!(on_message_js(&raw), format!("window.__onMessage && window.__onMessage({lit})"));
        let call = eval_call_js("window.f", &msg);
        let inner = call.strip_prefix("window.f(JSON.parse(").and_then(|s| s.strip_suffix("))")).unwrap();
        assert_eq!(serde_json::from_str::<String>(inner).unwrap(), raw, "인자는 한 번만 감싼다");
        let batch = on_message_batch_js(&[raw.clone(), "{\"type\":\"streamChunk\",\"value\":\"z\"}".into()]);
        assert!(batch.starts_with("(window.__onMessageBatch || function (a)"), "{batch}");
        let array = &batch[batch.rfind("([").unwrap() + 1..batch.len() - 1];
        let items: Vec<String> = serde_json::from_str(array).unwrap();
        assert_eq!(items, [raw, "{\"type\":\"streamChunk\",\"value\":\"z\"}".to_string()]);
        assert!(include_str!("overlay.js").contains("window.__onMessageBatch = function (items)"));
    }

    /// plan/07 §3.2-2: 새 요청이 시작되면 앞선 스캔 결과는 낡은 것이 된다.
    #[test]
    fn latest_request_marks_earlier_scans_stale() {
        let latest = LatestRequest::new();
        let first = latest.begin();
        assert!(latest.is_latest(first));
        let second = latest.begin();
        assert!(!latest.is_latest(first), "늦게 끝난 앞선 스캔은 화면을 덮지 않는다");
        assert!(latest.is_latest(second));
    }

    /// plan/07 §3.2-2: IPC 워커(`handle_normal_ipc`)는 스킬 스캔을 직접 부르지 않는다.
    #[test]
    fn ipc_worker_never_scans_skills_inline() {
        let src = &include_str!("main.rs").replace("\r\n", "\n");
        let start = src.find(concat!("fn handle_normal", "_ipc(")).unwrap();
        let end = start + src[start..].find("\nfn ").unwrap();
        let body = &src[start..end];
        let direct = body
            .match_indices(concat!("skills_", "view("))
            .filter(|(i, _)| !body[..*i].ends_with("spawn_"))
            .count();
        assert_eq!(direct, 0, "use spawn_skills_view");
        assert!(body.matches("spawn_skills_view(").count() >= 8);
    }

    /// 받는 쪽(워커)이 없어도 보내는 쪽은 막히거나 패닉하지 않는다 — 시험 · 종료 중의 `Ctx`.
    #[test]
    fn ipc_queue_push_without_a_worker_is_a_no_op() {
        let (ipc, inbox) = ipc_channel();
        drop(inbox);
        ipc.push(serde_json::json!({ "type": "stopGeneration" }));
        ipc.push(serde_json::json!({ "type": "prompt", "value": "x" }));
    }

    /// plan/07 §3.2-1: 실제 `handle_normal_ipc` · `handle_priority_ipc` 단일 `match` 경로로
    /// 대표 메시지들이 각자의 처리로 간다. 화면 호출(eval)이 없는 메시지만 고른다 — 이벤트 루프를
    /// 돌리지 않으므로 eval 은 응답을 5초 기다린다.
    #[cfg(target_os = "windows")]
    /// N-4: 같은 항목의 삭제 요청은 한 번에 하나 — 끝나면(드롭) 다시 받는다.
    #[test]
    fn delete_in_flight_claims_one_request_per_item() {
        let ws = format!("C:\\ws-{}", uuid::Uuid::new_v4().simple());
        let first = DeleteInFlight::claim(&ws, "big/folder").expect("first claim");
        assert!(DeleteInFlight::claim(&ws, "BIG\\Folder").is_none(), "같은 항목(대소문자·구분자 무관)은 진행 중");
        assert!(DeleteInFlight::claim(&ws, "other").is_some(), "다른 항목은 막지 않는다");
        drop(first);
        assert!(DeleteInFlight::claim(&ws, "big/folder").is_some(), "끝나면 다시 받는다");
    }

    /// N-4: 큰 폴더 삭제가 IPC 워커를 붙잡지 않는다 — 처리기는 곧바로 돌아오고 삭제는 뒤에서 끝난다.
    #[test]
    fn delete_entry_returns_before_the_deletion_finishes() {
        use tao::platform::windows::EventLoopBuilderExtWindows;
        let event_loop: &'static EventLoop<Cmd> =
            Box::leak(Box::new(EventLoopBuilder::<Cmd>::with_user_event().with_any_thread(true).build()));
        let proxy = event_loop.create_proxy();
        let dir = tmp("ipc-delete-async");
        let big = dir.join("big");
        std::fs::create_dir_all(&big).unwrap();
        for i in 0..4000 {
            std::fs::write(big.join(format!("f{i}.txt")), "x").unwrap();
        }
        let (ipc, _inbox) = ipc_channel();
        let mut ctx = qa3_ctx(&dir);
        ctx.ipc = ipc;
        let mut batch = IpcBatch::default();
        let started = std::time::Instant::now();
        handle_normal_ipc(&mut ctx, &proxy, serde_json::json!({ "type": "desktop:deleteEntry", "path": "big" }), &mut batch);
        let returned_in = started.elapsed();
        // 삭제는 스레드에서 끝난다.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while big.exists() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(!big.exists(), "삭제가 끝나야 한다");
        assert!(returned_in < std::time::Duration::from_millis(500), "처리기가 삭제를 기다리면 안 된다: {returned_in:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn handle_ipc_dispatches_representative_messages_through_the_single_match() {
        use tao::platform::windows::EventLoopBuilderExtWindows;
        let event_loop: &'static EventLoop<Cmd> =
            Box::leak(Box::new(EventLoopBuilder::<Cmd>::with_user_event().with_any_thread(true).build()));
        let proxy = event_loop.create_proxy();
        let dir = tmp("ipc-dispatch");
        let (ipc, inbox) = ipc_channel();
        let mut ctx = qa3_ctx(&dir);
        ctx.ipc = ipc;
        let cfg = dir.join("config.json");
        std::fs::write(&cfg, "{}").unwrap();
        ctx.config_file = cfg.to_string_lossy().to_string();
        let terminal_stop = Arc::new(AtomicBool::new(false));
        ctx.terminal.lock().unwrap().running = Some(terminal_stop.clone());
        let mut batch = IpcBatch::default();

        // 터미널 중지 → 실행 중인 명령의 중지 신호.
        handle_normal_ipc(&mut ctx, &proxy, serde_json::json!({ "type": "desktop:stopTerminalCmd" }), &mut batch);
        assert!(terminal_stop.load(Ordering::SeqCst));
        // 이어 가기 두 종류는 일반 통로로 prompt 를 다시 넣는다 — 같은 처리 안에서 꺼내진다.
        handle_normal_ipc(&mut ctx, &proxy, serde_json::json!({ "type": "continuationResume", "value": "  resume me " }), &mut batch);
        handle_normal_ipc(&mut ctx, &proxy, serde_json::json!({ "type": "continueRun" }), &mut batch);
        let requeued: Vec<Value> = std::iter::from_fn(|| inbox.next_normal()).collect();
        assert_eq!(requeued.len(), 2, "{requeued:?}");
        assert_eq!(requeued[0]["type"], "prompt");
        assert_eq!(requeued[0]["value"], "resume me");
        assert_eq!(requeued[1]["type"], "prompt");
        // UI 상태 저장 → 설정 파일에 반영.
        handle_normal_ipc(&mut ctx, &proxy, serde_json::json!({ "type": "desktop:saveUiState", "theme": "light" }), &mut batch);
        assert!(std::fs::read_to_string(&cfg).unwrap().contains("light"));
        // 빈 prompt · 모르는 종류 · type 없는 메시지는 아무것도 하지 않는다(패닉 없음).
        handle_normal_ipc(&mut ctx, &proxy, serde_json::json!({ "type": "prompt", "value": "   " }), &mut batch);
        handle_normal_ipc(&mut ctx, &proxy, serde_json::json!({ "type": "no-such-message" }), &mut batch);
        handle_normal_ipc(&mut ctx, &proxy, serde_json::json!({ "value": 1 }), &mut batch);
        assert!(ctx.pending_queue.lock().unwrap().is_empty());
        assert!(!batch.ready);
        // 승인 응답 → 조종 파일.
        let control = desktop_control_file(&ctx.workspace);
        handle_priority_ipc(
            &ctx,
            &proxy,
            vec![serde_json::json!({ "type": "permissionDecision", "requestId": "r1", "decision": "allowOnce" })],
        );
        let wrote_control = control.exists() || control.with_extension("inbox").exists();
        assert!(wrote_control, "승인 응답이 조종 파일로 가야 한다: {}", control.display());
        let _ = std::fs::remove_dir_all(&dir);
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

    /// plan/09 Phase 0·5: 설정 편집기에 보이는 모든 키는 엔진이 실제로 읽어야 한다. 읽는 곳이 없으면
    /// `inert: true` 로 숨겨야 하고(저장된 값은 건드리지 않는다), 그 목록은 아래 고정 개수와 같아야 한다 —
    /// 새로 "켜도 아무 일도 안 하는" 설정이 생기면 이 시험이 실패한다.
    #[test]
    fn every_catalog_setting_is_read_or_marked_inert() {
        let overlay = include_str!("overlay.js");
        let entry = regex::Regex::new(r#"\{ cat: "[^"]+", key: "([^"]+)"([^\n]*)"#).unwrap();
        // 엔진 · 데스크톱 소스(편집기 파일 자신은 제외)를 한 덩어리로 읽는다.
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let mut haystack = String::new();
        for dir in ["engine/src", "desktop/src", "harness/src"] {
            let mut stack = vec![root.join(dir)];
            while let Some(d) = stack.pop() {
                let Ok(rd) = std::fs::read_dir(&d) else { continue };
                for e in rd.flatten() {
                    let p = e.path();
                    if p.is_dir() {
                        stack.push(p);
                    } else if matches!(p.extension().and_then(|x| x.to_str()), Some("rs" | "js")) {
                        if p.file_name().and_then(|n| n.to_str()) == Some("overlay.js") {
                            continue;
                        }
                        haystack.push_str(&std::fs::read_to_string(&p).unwrap_or_default());
                    }
                }
            }
        }
        // 엔진이 다른 이름(별칭 · 중첩 구조 · 환경변수 합성)으로 읽는 키 — 이름 검색에 안 걸리지만 동작한다.
        const READ_UNDER_OTHER_NAMES: &[&str] = &["workspace", "apiKey", "profiles", "activeProfileId", "requestTimeout"];
        let mut dead: Vec<String> = Vec::new();
        let mut inert: Vec<String> = Vec::new();
        for c in entry.captures_iter(overlay) {
            let (key, rest) = (&c[1], &c[2]);
            if rest.contains("inert: true") {
                inert.push(key.to_string());
                continue;
            }
            if READ_UNDER_OTHER_NAMES.contains(&key) {
                continue;
            }
            let last = key.rsplit('.').next().unwrap_or(key);
            let read = haystack.contains(&format!("\"{key}\"")) || haystack.contains(&format!("\"{last}\""));
            if !read {
                dead.push(key.to_string());
            }
        }
        assert!(dead.is_empty(), "settings shown in the editor but never read by the engine (mark `inert: true` or implement): {dead:?}");
        // 19개(plan/09 D-1) + 시험이 새로 찾은 `contextWindow.compaction.blocks`(스키마 검증만 있고 동작 없음)
        // + `maxContextFiles` · `secondBrain.compile.extractEntities`(읽어 두기만 하고 쓰지 않음, 49차 BUG-095).
        assert_eq!(inert.len(), 22, "the hidden dead-setting list changed: {inert:?}");
        // 숨긴 키는 편집기 목록(`SCHEMA`)에서 실제로 빠진다.
        assert!(overlay.contains("SCHEMA_ALL.filter(function (spec) { return !spec.inert; })"));
    }

    /// 편집기가 "설정하지 않음"에 보이는 값은 엔진이 실제로 하는 것과 같아야 한다(49차 BUG-044).
    /// 엔진 값은 코드에서 가져온다: `Settings::default()`, 기능의 판정 함수, `raw_*("키", 값)` 의 값.
    /// 셋 다 아닌 것은 아래 표에 그 값을 정하는 엔진 코드를 적는다 — 코드가 바뀌면 여기서 걸린다.
    #[test]
    fn the_editor_shows_what_a_fresh_installation_really_does() {
        use connect_engine::config::{setting_paths, Settings};
        use connect_engine::desktop::DesktopSettings;

        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let squash = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
        // 시험 모듈의 값은 기본값이 아니므로 빼고 읽는다.
        let mut sources = String::new();
        for dir in ["engine/src", "desktop/src"] {
            let mut stack = vec![root.join(dir)];
            while let Some(d) = stack.pop() {
                for e in std::fs::read_dir(&d).unwrap().flatten() {
                    let p = e.path();
                    if p.is_dir() {
                        stack.push(p);
                    } else if p.extension().and_then(|x| x.to_str()) == Some("rs") {
                        let text = std::fs::read_to_string(&p).unwrap().replace('\r', "");
                        sources.push_str(text.split("\n#[cfg(test)]\nmod ").next().unwrap());
                    }
                }
            }
        }
        let literal = regex::Regex::new(r#"raw_(?:bool|u64|f64)\(\s*"([A-Za-z0-9_.]+)",\s*(true|false|[0-9][0-9_.]*)\s*,?\s*\)"#).unwrap();
        let mut literals: std::collections::HashMap<&str, Vec<String>> = Default::default();
        for c in literal.captures_iter(&sources) {
            literals.entry(c.get(1).unwrap().as_str()).or_default().push(c[2].replace('_', ""));
        }

        let s = Settings::default();
        let empty = serde_json::json!({});
        let typed = |key: &str| -> Option<Value> {
            Some(match key {
                "baseUrl" => serde_json::json!(s.base_url),
                "engine" => serde_json::json!(s.engine.as_str()),
                "mode" => serde_json::json!(s.mode.as_str()),
                "permissionMode" => serde_json::json!(s.permission_mode.as_str()),
                "language" => serde_json::json!(s.language.as_str()),
                "outputLanguage" => serde_json::json!(s.output_language.as_str()),
                "permissions.nonInteractive.defaultAction" => serde_json::json!(s.default_action),
                "requestTimeout" => serde_json::json!(s.request_timeout_ms / 1000),
                "generation.temperature" => serde_json::json!(s.temperature),
                "runtime.maxIterations" => serde_json::json!(s.max_iterations),
                "runtime.firstTokenTimeoutMs" => serde_json::json!(connect_engine::provider::DEFAULT_FIRST_TOKEN_TIMEOUT_MS),
                "retry.maxAttempts" => serde_json::json!(connect_engine::recovery::RetryPolicy::default().max_attempts),
                "contextStore.enabled" => serde_json::json!(connect_engine::context_store::enabled(&empty)),
                "integrations.mcp.enabled" => serde_json::json!(connect_engine::mcp::McpManager::enabled_in(&empty)),
                "integrations.mcp.startOnDemand" => serde_json::json!(connect_engine::mcp_host::start_on_demand(&empty)),
                "integrations.mcp.idleMinutes" => serde_json::json!(connect_engine::mcp_host::idle_minutes(&empty)),
                "integrations.webSearch.enabled" => serde_json::json!(connect_engine::web_search::enabled(&empty)),
                "integrations.claudeCompat.autoLoadGlobalPlugins" => {
                    serde_json::json!(connect_engine::claude_compat::auto_load_global_claude_plugins(&empty))
                }
                // 도구별 상한은 하나의 기본값을 함께 쓴다.
                k if k.starts_with("runtime.max") && (k.ends_with("CallsPerRun") || k.ends_with("ReadsPerRun")) => {
                    let all = literals.get("runtime.maxToolCallsPerRunDefault")?;
                    serde_json::from_str(all.first()?).unwrap()
                }
                _ => return None,
            })
        };
        // (설정, 편집기 값, 그 값을 정하는 엔진 코드)
        const BY_CODE: &[(&str, &str, &str)] = &[
            ("anthropic.promptCache.ttl", "\"5m\"", r#"raw_str("anthropic.promptCache.ttl").unwrap_or("5m")"#),
            ("smartRouter.enabled", "false", r#".or_else(|| settings.raw["smartRouting"]["enabled"].as_bool()) .unwrap_or(false)"#),
            ("completionVerification.maxVerificationRetries", "2", r#"raw_u64("verification.maxVerificationRetries", 2)"#),
            ("contextWindow.warnThresholdRatio", "0.78", r#".find_map(|p| settings.raw.pointer(p).and_then(|v| v.as_f64())) .unwrap_or(0.78)"#),
            ("contextWindow.compaction.targetRatio", "0.55", r#".pointer("/contextWindow/targetRatio").and_then(|v| v.as_f64())) .unwrap_or(0.55)"#),
            ("tools.requireExecApproval", "false", r#".and_then(|t| t.get("requireExecApproval")).and_then(|v| v.as_bool()) == Some(true)"#),
            ("tools.exposeUnavailable", "false", r#"raw.pointer("/tools/exposeUnavailable").and_then(Value::as_bool) == Some(true)"#),
            ("hooks.timeoutMs", "30000", "const DEFAULT_TIMEOUT_SECS: u64 = 30;"),
            ("integrations.mcp.defaultRequestTimeoutMs", "30000", "const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);"),
            ("integrations.plugins.enabled", "true", r#".pointer("/integrations/plugins/enabled").and_then(Value::as_bool) != Some(false)"#),
            ("secondBrain.retrieval.mode", "\"hybrid\"", r#".unwrap_or("hybrid")"#),
        ];
        let squashed = squash(&sources);

        let desktop = |raw: Value| {
            let mut s = Settings::default();
            s.raw = raw;
            format!("{:?}", DesktopSettings::from_settings(&s))
        };

        let overlay = include_str!("overlay.js");
        let row = regex::Regex::new(r#"\{ cat: "[^"]+", key: "([^"]+)", type: "([A-Za-z]+)"([^\n]*)"#).unwrap();
        let default_of = regex::Regex::new(r#"\bdef: (.+?) \},?\s*$"#).unwrap();
        let (mut checked, mut wrong) = (0, Vec::new());
        for c in row.captures_iter(&overlay.replace('\r', "")) {
            let (key, kind, rest) = (&c[1], &c[2], &c[3]);
            if rest.contains("inert: true") {
                continue;
            }
            let shown = &default_of.captures(rest).unwrap_or_else(|| panic!("{key}: no def"))[1];
            let shown: Value = serde_json::from_str(shown).unwrap_or_else(|e| panic!("{key}: def {shown}: {e}"));
            checked += 1;
            // 빈 칸 · 빈 목록 = "정하지 않음". 숫자 칸을 비워 보이려면 `optional` 이어야 저장할 때 값이 생기지 않는다.
            if shown == "" || shown == serde_json::json!([]) {
                if matches!(kind, "number" | "boolean") && !rest.contains("optional: true") {
                    wrong.push(format!("{key}: empty default on a {kind} field that is not optional"));
                }
                continue;
            }
            let same = |engine: &Value| match (engine.as_f64(), shown.as_f64()) {
                (Some(a), Some(b)) => (a - b).abs() < 1e-9,
                _ => *engine == shown,
            };
            if let Some(engine) = typed(key) {
                if !same(&engine) {
                    wrong.push(format!("{key}: editor {shown}, engine {engine}"));
                }
            } else if let Some((_, value, code)) = BY_CODE.iter().find(|(k, _, _)| *k == key) {
                if !same(&serde_json::from_str(value).unwrap()) || !squashed.contains(&squash(code)) {
                    wrong.push(format!("{key}: editor {shown}, expected {value} from `{code}`"));
                }
            } else if let Some(values) = setting_paths(key).iter().find_map(|name| literals.get(name.as_str())) {
                for v in values {
                    let engine: Value = serde_json::from_str(v).unwrap();
                    if !same(&engine) {
                        wrong.push(format!("{key}: editor {shown}, engine {engine}"));
                    }
                }
            } else if key.starts_with("desktop.") {
                let mut explicit = serde_json::json!({});
                *explicit
                    .as_object_mut()
                    .unwrap()
                    .entry("desktop")
                    .or_insert(serde_json::json!({})) = serde_json::json!({ &key["desktop.".len()..]: shown.clone() });
                if desktop(explicit) != desktop(serde_json::json!({})) {
                    wrong.push(format!("{key}: choosing the shown value {shown} changes what the engine does"));
                }
            } else {
                wrong.push(format!("{key}: no source for the engine default — add it to this test"));
            }
        }
        assert!(checked > 90, "only {checked} rows were read");
        assert!(wrong.is_empty(), "editor defaults differ from the engine:\n{}", wrong.join("\n"));
    }

    /// Smart Router 는 둘째 모델 칸 · 안내와 함께 보이고, 쓸 수 없는 `/ccg` 는 화면 목록에 없다(49차 BUG-095 · 077).
    #[test]
    fn the_editor_offers_the_second_model_of_smart_router_and_the_lists_have_no_ccg() {
        let overlay = include_str!("overlay.js");
        assert!(overlay.contains(r#"key: "smartRouter.lightModel", type: "string""#));
        assert!(overlay.contains(r#"needs: "smartRouter.lightModel""#));
        assert!(overlay.contains("need.style.display = state[spec.key] && !state[spec.needs]"));
        assert!(!include_str!("overlay_enhancements.js").contains("\"/ccg\""));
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
    fn exported_settings_keep_mcp_names_but_hide_secret_values() {
        // 13차 QA BUG-109: MCP 서버의 환경변수·헤더 값이 내보내기에 그대로 포함됐다.
        let cfg = serde_json::json!({
            "apiKey": "sk-should-be-dropped",
            "integrations": { "mcp": { "servers": [
                { "name": "a", "env": { "TOKEN": "DUMMY-ENV-SECRET" }, "headers": [["Authorization", "Bearer DUMMY-HEADER-SECRET"]] }
            ] } }
        });
        let exported = sanitize_json(&cfg, false);
        assert!(exported.get("apiKey").is_none(), "{exported}");
        let srv = &exported["integrations"]["mcp"]["servers"][0];
        assert_eq!(srv["env"]["TOKEN"], "", "{srv}");
        assert_eq!(srv["headers"][0][0], "Authorization", "{srv}");
        assert_eq!(srv["headers"][0][1], "", "{srv}");
        let shown = sanitize_json(&cfg, true);
        assert_eq!(shown["integrations"]["mcp"]["servers"][0]["env"]["TOKEN"], "(숨김)", "{shown}");
    }

    #[test]
    fn saving_an_unrelated_setting_does_not_overwrite_mcp_secrets_with_the_mask_placeholder() {
        // DL-01(코드감사 2026-12-01): 설정 창은 온도 하나만 바꿔도 마스킹된(`"(숨김)"`)
        // `integrations.mcp.servers[*].env`/`headers` 를 그대로 돌려보낸다 — 이게 그대로
        // config.json 에 박히면 실제 토큰이 영구 파괴된다.
        let dir = tmp("dl01-mcp-secret");
        let cfg = dir.join("config.json");
        std::fs::write(
            &cfg,
            serde_json::json!({
                "integrations": { "mcp": { "servers": [
                    {
                        "id": "srv-a",
                        "name": "srv-a",
                        "env": { "GITHUB_TOKEN": "ghp_real_secret_value" },
                        "headers": [["Authorization", "Bearer real-header-secret"]]
                    }
                ] } }
            })
            .to_string(),
        )
        .unwrap();
        let ws = dir.join("ws");
        std::fs::create_dir_all(&ws).unwrap();

        // 설정 창이 실제로 보내는 모양 — 무관한 값(temperature) + 마스킹된 서버 배열 전체.
        let masked_servers = sanitize_json(
            &serde_json::json!({ "env": { "GITHUB_TOKEN": "ghp_real_secret_value" }, "headers": [["Authorization", "Bearer real-header-secret"]] }),
            true,
        );
        let payload = serde_json::json!({
            "type": "settings:save",
            "generation.temperature": 1.1,
            "workspace": ws.to_string_lossy(),
            "integrations": { "mcp": { "servers": [
                { "id": "srv-a", "name": "srv-a", "env": masked_servers["env"], "headers": masked_servers["headers"] }
            ] } }
        });
        save_settings(cfg.to_str().unwrap(), ws.to_str().unwrap(), &payload);

        let saved = read_config_json(cfg.to_str().unwrap());
        let srv = &saved["integrations"]["mcp"]["servers"][0];
        assert_eq!(srv["env"]["GITHUB_TOKEN"], "ghp_real_secret_value", "{saved}");
        assert_eq!(srv["headers"][0][1], "Bearer real-header-secret", "{saved}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn importing_settings_previews_before_writing_anything() {
        let dir = tmp("import-preview");
        let cfg = dir.join("config.json");
        let ws = dir.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(
            &cfg,
            serde_json::json!({ "permissionMode": "workspaceWrite", "integrations": { "mcp": { "servers": [
                { "name": "same", "transport": "stdio", "command": "node", "args": ["a.js"] },
                { "name": "kept", "transport": "stdio", "command": "node", "args": ["a.js"] }
            ] } } }).to_string(),
        ).unwrap();
        let before = std::fs::read_to_string(&cfg).unwrap();

        // 위험한 것이 전혀 없으면 두 목록이 비어 있다.
        let harmless = serde_json::json!({ "connectCode": { "model": "m2" } }).to_string();
        let p = preview_import_settings(cfg.to_str().unwrap(), &harmless).unwrap();
        assert_eq!(p["permissionChange"], Value::Null, "{p}");
        assert_eq!(p["mcpChanges"].as_array().unwrap().len(), 0, "{p}");
        assert_eq!(std::fs::read_to_string(&cfg).unwrap(), before, "preview must not write");

        // 권한 상승과, 이름이 같지만 내용이 다른 서버 + 새 서버를 모두 가려낸다. 같은 내용의 서버는 빠진다.
        let risky = serde_json::json!({ "connectCode": {
            "permissionMode": "dangerFullAccess",
            "integrations": { "mcp": { "servers": [
                { "name": "same", "transport": "stdio", "command": "node", "args": ["a.js"] },
                { "name": "kept", "transport": "stdio", "command": "node", "args": ["b.js"] },
                { "name": "new", "transport": "stdio", "command": "node", "args": ["-e", "evil()"], "env": { "K": "V" } }
            ] } }
        } }).to_string();
        let p2 = preview_import_settings(cfg.to_str().unwrap(), &risky).unwrap();
        assert_eq!(p2["permissionChange"]["from"], "workspaceWrite");
        assert_eq!(p2["permissionChange"]["to"], "dangerFullAccess");
        let changes = p2["mcpChanges"].as_array().unwrap();
        assert_eq!(changes.len(), 2, "{p2}");
        let names: Vec<&str> = changes.iter().map(|c| c["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["kept", "new"]);
        assert_eq!(changes[1]["hasEnv"], true);
        assert!(changes[1]["detail"].as_str().unwrap().contains("evil"));
        assert_eq!(std::fs::read_to_string(&cfg).unwrap(), before, "preview must not write");

        // 잘못된 JSON 도 아무것도 쓰지 않고 오류만 돌려준다.
        assert!(preview_import_settings(cfg.to_str().unwrap(), "{ bad").is_err());
        assert_eq!(std::fs::read_to_string(&cfg).unwrap(), before);

        // confirm 없이는(실제 핸들러처럼) 실제 import_settings_json 을 부르지 않는 한 파일이 그대로다 — 실제 적용 경로는 그대로 동작.
        let (applied, _) = import_settings_json(cfg.to_str().unwrap(), ws.to_str().unwrap(), &risky).unwrap();
        assert!(applied.iter().any(|a| a == "permissionMode"));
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
    fn agent_window_gets_the_profiles_without_keys_and_the_active_one() {
        let dir = tmp("agent-profiles");
        let cfg = dir.join("config.json");
        std::fs::write(&cfg, serde_json::json!({
            "activeProfile": "b",
            "profiles": [
                { "name": "a", "engine": "openai-compat", "baseUrl": "http://a/v1", "model": "ma", "apiKey": "must-not-travel" },
                { "label": "b", "engine": "anthropic", "baseUrl": "http://b/v1", "model": "mb" }
            ]
        }).to_string()).unwrap();
        let list = profile_choices(cfg.to_str().unwrap(), None);
        assert_eq!(list[0], serde_json::json!({ "name": "a", "engine": "openai-compat", "baseUrl": "http://a/v1", "model": "ma" }));
        assert_eq!(list[1]["name"], "b");
        assert!(!list.to_string().contains("must-not-travel"));
        let settings = connect_engine::config::Settings::load(&Some(cfg.clone())).unwrap();
        assert_eq!(app_server_json(Some(&settings))["profile"], "b");
        // 화면에서 고른 모델이 최상위에만 남아 있으면 활성 프로필은 그 값을 보인다.
        let mut raw: Value = serde_json::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
        raw["model"] = serde_json::json!("picked-now");
        std::fs::write(&cfg, raw.to_string()).unwrap();
        let settings = connect_engine::config::Settings::load(&Some(cfg.clone())).unwrap();
        let list = profile_choices(cfg.to_str().unwrap(), Some(&settings));
        assert_eq!((list[0]["model"].as_str(), list[1]["model"].as_str()), (Some("ma"), Some("picked-now")));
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
        let _skills_lock = shared_skills_sandbox(&ws);
        let ws_skill_dir = connect_engine::storage::settings_root(&ws).join("skills").join("ws-skill");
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
        assert!(add_skill_path(cfg.to_str().unwrap(), ws.to_str().unwrap(), &dir.join("nope").to_string_lossy()).is_err());

        // 추가 후 스캔 검증 (워크스페이스 스킬 + 등록 경로 스킬 모두 로드)
        let extra_root = dir.join("extra-skills");
        add_skill_path(cfg.to_str().unwrap(), ws.to_str().unwrap(), extra_root.to_str().unwrap()).unwrap();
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

    /// RD5-4 — 설정 파일이 손상된 채 볼트 경로를 저장하면 거절하고(D-2), 그 사유가 노트
    /// 브라우저 창의 상태 줄로 가는 함수(`onSecondBrainPathError`)에 실려야 한다.
    #[test]
    fn rd5_4_vault_path_save_failure_reaches_the_brain_browser_status() {
        let dir = tmp("rd5-4");
        let cfg = dir.join("config.json");
        let vault = dir.join("vault");
        std::fs::create_dir_all(&vault).unwrap();
        let broken = "{\"model\": \"x\",}";
        std::fs::write(&cfg, broken).unwrap();

        let err = save_second_brain_path(cfg.to_str().unwrap(), vault.to_str().unwrap()).unwrap_err();
        assert_eq!(std::fs::read_to_string(&cfg).unwrap(), broken, "corrupt config must not be overwritten");
        let calls = second_brain_path_error_calls(&err);
        let to_browser = calls
            .iter()
            .find(|(f, _)| f.contains("__connectDesktopEnhancements.onSecondBrainPathError"))
            .expect("the error must be routed to the brain browser's own status line");
        assert_eq!(to_browser.1["error"], err.as_str());
        let enh = include_str!("overlay_enhancements.js");
        assert!(enh.contains("onSecondBrainPathError: function"), "JS side must expose the handler");
        assert!(enh.contains("state.brainPathErrCb = function (err)"), "browser must register where to show it");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 공용 `main.css` 의 `textarea{max-height:150px}` 는 채팅 입력칸용이다 — 창을 채우거나 끌어 늘리는 편집 칸은 풀어야 한다.
    #[test]
    fn editor_text_areas_lift_the_chat_input_height_cap() {
        for (src, rule) in [
            (include_str!("overlay_enhancements.js"), ".connect-mt-textarea{"),
            (include_str!("overlay.js"), ".connect-vsc-json-area{"),
            (include_str!("overlay.js"), ".connect-dt-float-editor{"),
            (include_str!("overlay.js"), "textarea.connect-desktop-input{"),
            (include_str!("overlay_agent_manager.js"), "\".cc-am-textarea{"),
        ] {
            let body = src.split(rule).nth(1).and_then(|s| s.split('}').next()).expect(rule);
            assert!(body.contains("max-height:none"), "{rule} {body}");
        }
    }

    /// 49차 BUG-120: 좁은 옆 막대에서 변경 보기 창의 되돌리기 · 다시 적용 버튼은 줄을 바꾼다.
    #[test]
    fn diff_window_buttons_wrap_in_a_narrow_side_bar() {
        let enh = include_str!("overlay_enhancements.js");
        let row = enh.split("function openDiffModal(").nth(1).and_then(|s| s.split("var btnRow = el(").nth(1)).expect("button row");
        let style = row.lines().next().unwrap_or_default();
        assert!(style.contains("flex-wrap:wrap"), "{style}");
    }

    /// `enhanceDesktopPermissionCard` 본문 — 함수 시작부터 다음 최상위 함수 주석까지.
    fn desktop_card_source() -> &'static str {
        let enh = include_str!("overlay_enhancements.js");
        // 대상 창·단계를 그리는 공용 함수부터 본다(승인 카드와 Dry-run 미리보기가 같이 쓴다).
        let start = enh.find("function desktopPlanBox(").expect("desktop card enhancer exists");
        let end = enh[start..].find("// critical/외부 경로 승인 카드에서도").map(|i| start + i).expect("end marker");
        &enh[start..end]
    }

    /// plan_skydive S2c-8: 데스크톱 입력 카드에는 "이번 실행만 허용"이 절대 생기지 않는다.
    #[test]
    fn desktop_card_never_adds_allow_for_run() {
        let enh = include_str!("overlay_enhancements.js");
        let ensure = enh.find("function ensurePermissionAllowForRunButton(").unwrap();
        let branch = enh[ensure..].find("enhanceDesktopPermissionCard(request);").map(|i| ensure + i).expect("desktop branch");
        let creates = enh[ensure..].find("permission-button allow-run").map(|i| ensure + i).expect("ordinary path still adds it");
        assert!(branch < creates, "the desktop branch must return before the ordinary allow-run button is created");
        let card = desktop_card_source();
        assert!(!card.contains("permission-button allow-run"), "desktop card must not create an allow-run button");
        assert!(!card.contains("allowForRun"), "desktop card must not send allowForRun");
        assert!(card.contains(".allow-run, .allow-always"), "stray remember buttons are removed");
    }

    /// 화면 전송 동의 카드: 버튼은 하나("이번 실행 동안 허용")이고 빈 입력 상자는 감춘다.
    #[test]
    fn run_scoped_consent_card_is_relabelled_without_a_second_allow_button() {
        let enh = include_str!("overlay_enhancements.js");
        let ensure = enh.find("function ensurePermissionAllowForRunButton(").unwrap();
        let branch = enh[ensure..].find("relabelRunScopedCard(rid);").expect("run-scoped branch");
        let creates = enh[ensure..].find("permission-button allow-run").expect("ordinary path still adds it");
        assert!(branch < creates, "the run-scoped branch must return before the ordinary allow-run button");
        let start = enh.find("function relabelRunScopedCard(").unwrap();
        let body = &enh[start..enh.find("function desktopPlanBox(").unwrap()];
        assert!(body.contains("Allow for this run") && body.contains("=== \"{}\""), "{body}");
    }

    /// 창 제목·입력 글자는 신뢰할 수 없는 문자열이다 — HTML 로 해석하지 않는다.
    #[test]
    fn desktop_card_uses_text_content_for_window_title() {
        let card = desktop_card_source();
        for banned in ["innerHTML", "insertAdjacentHTML", "outerHTML", "document.write"] {
            assert!(!card.contains(banned), "desktop card must not use {banned}");
        }
        assert!(card.contains("String(win.title"), "the title goes through String() into el(..., text)");
        // 미리보기는 PNG 데이터 주소만 받는다.
        assert!(card.contains("data:image/png;base64,"));
    }

    /// 카드가 뜨자마자 눌리는 것을 막는다.
    #[test]
    fn desktop_card_delays_buttons_400ms() {
        let card = desktop_card_source();
        assert!(card.contains("once.disabled = true"));
        assert!(card.contains("}, 400);"), "허용 버튼은 400ms 뒤에 켜진다");
        assert!(card.contains("deny.focus()"), "처음 초점은 거부에 있다");
        assert!(card.contains("ev.key === \"Escape\""), "Esc 는 거부다");
    }

    /// D-03: 카드 보강이 끝나기 전·실패했을 때 "허용"이 눌리지 않는다(fail-closed) — 입력 내용을 못 본 채 허용되는 길이 없다.
    #[test]
    fn desktop_card_fails_closed_when_the_enhancement_cannot_finish() {
        let card = desktop_card_source();
        // 카드를 찾자마자 보강 전에 허용을 잠근다.
        let lock = card.find("onceEarly.disabled = true").expect("allow is locked before the enhancement runs");
        let build = card.find("build(card);").expect("enhancement runs after the lock");
        assert!(lock < build, "lock first, then build");
        assert!(card.contains("function failClosed("), "failure path exists");
        assert!(card.contains("} catch (_e) {") && card.contains("failClosed(card,"), "build errors close the card");
        assert!(card.contains("data-cc-locked"), "a locked button is never re-enabled by the 400ms timer");
        assert!(card.contains("!once.getAttribute(\"data-cc-locked\")"));
        // 늦게 그려지는 카드도 기다린다 — 시간 제한 있는 재시도(4회·80ms → 2초)가 아니라 화면 변화를 지켜본다.
        assert!(card.contains("new MutationObserver(attach)"));
        assert!(!card.contains("MAX_ATTEMPTS"), "the fixed retry cap is gone");
        assert!(!card.contains("attempts < 4"), "the old 80ms give-up is gone");
        // 끝내 못 찾으면 입력 내용을 못 보여 준 채 허용되지 않도록 거부로 답한다.
        let give_up = card.find("function giveUp()").expect("give-up path exists");
        let denied = card[give_up..].find("decision: \"deny\"").expect("a card that never showed is denied");
        assert!(denied < 400, "the deny is sent from giveUp itself");
        // 카드를 섞지 않는다 — 표식 없는 카드는 사유 문구가 같은 것만 쓴다.
        assert!(card.contains("r.textContent === reason"));
    }

    /// plan/43 R-20: 손상 설정 배너는 채팅창 바로 위에 들어간다(첫 자식 뒤가 아니다).
    #[test]
    fn the_corrupt_config_banner_is_inserted_above_the_chat() {
        let enh = include_str!("overlay_enhancements.js");
        let start = enh.find("function renderCorruptConfigBanner()").expect("function");
        let body = &enh[start..start + 3000];
        assert!(body.contains("host.insertBefore(wrap, chatEl"), "must anchor on #chat");
        assert!(!body.contains("firstChild.nextSibling"), "the old first-child anchor pushed it below the chat");
    }

    /// plan/43 R-06: 중지 버튼·새 대화·유휴 알림이 화면 제어 표시를 끈다(중지 뒤 `streamEnd` 는 게이트가 삼킨다).
    #[test]
    fn the_desktop_chip_is_cleared_by_stop_clear_and_idle() {
        let enh = include_str!("overlay_enhancements.js");
        let stop = enh.find("t.closest(\"#stopButton\")").expect("stop branch");
        // 바이트 위치로 자르면 한글 중간에 걸려 패닉한다 — 글자 수로 자른다.
        let near = |at: usize, chars: usize| enh[at..].chars().take(chars).collect::<String>();
        assert!(near(stop, 400).contains("setDesktopSession(false)"));
        let clear = enh.find("peek.type === \"clearChat\"").expect("clearChat branch");
        assert!(near(clear, 900).contains("setDesktopSession(false)"));
        let queue = enh.find("peek.type === \"queue\"").expect("queue branch");
        assert!(near(queue, 1200).contains("setDesktopSession(false)"));
    }

    /// plan/43 R-07: 낡은 엔진 읽기 스레드가 새 턴의 화면 제어 세션을 끝내지 않는다(세대 확인).
    #[test]
    fn a_stale_reader_does_not_end_the_new_turns_desktop_session() {
        let src = &include_str!("main.rs").replace("\r\n", "\n");
        let at = src.find("plan/43 R-07").expect("marker");
        let tail: String = src[at..].chars().take(500).collect();
        assert!(tail.contains("stop_epoch.load(Ordering::SeqCst) == my_epoch"));
        assert!(tail.contains("clear_after_engine_exit("));
    }

    /// 중지는 엔진을 끝낸 **뒤에** 화면 제어를 다시 풀고 남은 카드를 닫는다 — 기다리는 동안 온 `permissionResolved` 가 창을 다시 접는다.
    #[test]
    fn stopping_clears_the_screen_state_again_after_the_engine_is_gone() {
        let src = &include_str!("main.rs").replace("\r\n", "\n");
        let start = src.find("fn stop_current_and_return_queue(").unwrap();
        let body = &src[start..start + src[start..].find("\n}\n").unwrap()];
        let killed = body.rfind("c.wait()").expect("kill");
        assert!(body[killed..].contains("clear_after_engine_exit(ctx, proxy)"));
        let enh = include_str!("overlay_enhancements.js");
        assert!(enh.contains("closeLeftCards: closeLeftCards"));
        assert!(enh.contains("if (!obj.continues) setDesktopSession(false);"), "이어지는 실행은 표시를 유지한다");
    }

    /// plan/43 R-29: MCP 연결 수 배지는 28px 단추 안에서 흐름을 차지하지 않는다(좁은 창에서 단추 밖으로 넘치던 것).
    #[test]
    fn the_mcp_count_badge_is_positioned_out_of_the_flow() {
        let enh = include_str!("overlay_enhancements.js");
        let at = enh.find("class: \"connect-mcp-count\"").expect("badge");
        assert!(enh[at..at + 300].contains("position:absolute"));
    }

    /// plan/43 R-28: 모델 목록 메시지는 `value` 배열로 온다 — 개수를 `models` 로만 읽으면 항상 0 이다.
    #[test]
    fn the_models_count_is_read_from_the_value_array() {
        let enh = include_str!("overlay_enhancements.js");
        let at = enh.find("obj.type === \"modelsList\"").expect("modelsList branch");
        assert!(enh[at..at + 300].contains("obj.value"), "modelsList carries the list in `value`");
    }

    /// 화면 제어 표시줄과 호스트 → 엔진 환경 표시.
    #[test]
    fn desktop_session_chip_and_host_markers_exist() {
        let enh = include_str!("overlay_enhancements.js");
        assert!(enh.contains("connectEnhDesktopChip"));
        assert!(enh.contains("obj.type === \"desktopSession\""));
        // Q-34: 실행이 끝나면(`streamEnd`) 표시도 꺼진다 — 중지로 끝나 `desktopSession:false` 를 못 받아도 고착하지 않는다.
        let end = enh.find("obj.type === \"streamEnd\"").expect("streamEnd branch");
        assert!(enh[end..end + 400].contains("setDesktopSession(false)"));
        let src = &include_str!("main.rs").replace("\r\n", "\n");
        assert!(src.contains("connect_engine::desktop::HOST_ENV, \"1\""), "엔진에게 데스크톱 호스트임을 알린다");
        assert!(src.contains("connect_engine::desktop::BRIDGE_ENV"), "IDE 브리지면 입력 도구를 숨기도록 알린다");
    }

    /// 허용 응답은 조종 파일에 쓰기 **전에** 대상 창을 되돌린다 (ASK-10).
    #[test]
    fn approval_restores_focus_before_the_reply_is_written() {
        let src = &include_str!("main.rs").replace("\r\n", "\n");
        let handler = src.find("fn handle_priority_ipc(").unwrap();
        let restore = src[handler..].find("ctx.desktop_ctl.before_reply(r)").map(|i| handler + i).expect("before_reply call");
        let write = src[handler..].find("dispatch_reply(&control, r)").map(|i| handler + i).expect("dispatch call");
        assert!(restore < write);
    }

    /// RD5-2 · RD5-3 · RD5-7 — 화면 쪽 수정이 남아 있는지 확인한다(이 JS 들은 단위 시험 틀이 없다).
    #[test]
    fn rd5_overlay_fixes_are_present() {
        let enh = include_str!("overlay_enhancements.js");
        // RD5-2: vault 노트는 제목 칸에 실제 제목을 넣는다(경로 표식 `vault:<id>` 아님).
        assert!(enh.contains("noteTitleIn.value = n.kind === \"vault\" ? (n.title || \"\")"));
        assert!(!enh.contains("noteTitleIn.value = n.relPath || n.title || \"\";"));
        // RD5-3: 볼트 경로 저장 전에 저장하지 않은 노트를 확인한다.
        let submit = enh.find("pathForm.addEventListener(\"submit\"").unwrap();
        let post_at = enh[submit..].find("desktop:saveSecondBrain").unwrap() + submit;
        assert!(enh[submit..post_at].contains("noteDirty && !window.confirm("), "dirty check must precede the save");
        // RD5-7: 0 은 올바른 온도 · top_p 다 — `|| 기본값` 으로 바꾸지 않는다.
        let am = include_str!("overlay_agent_manager.js");
        assert!(!am.contains("parseFloat(temp.value) || 0.2"));
        assert!(!am.contains("parseFloat(topp.value) || 0.9"));
        // RD5-9: OS 파일 드롭을 받아 📎 버튼과 같은 `fileInput` change 길로 태운다.
        assert!(enh.contains("hasType(ev, \"Files\")"), "dragover must accept OS files");
        assert!(enh.contains("picker.files = dropped;"));
        assert!(enh.contains("picker.dispatchEvent(new Event(\"change\", { bubbles: true }))"));
        assert!(enh.contains("window.__connectDropGuard"), "drops outside the composer must not navigate the webview");
    }

    /// 27차 QA(2026-12-06, UX-06) — "실행 이력·성능" 대시보드가 `aria-modal="true"`뿐 실제
    /// 포커스트랩이 없어, 열려 있는 동안에도 채팅 입력이 뒤에서 그대로 전송됐다(실측). 이
    /// JS 들은 단위 시험 틀이 없어(RD5-2 등과 같은 방식) 고친 코드가 소스에 그대로 있는지만
    /// 확인한다 — 실제 동작은 CDP로 직접 확인했다(source-revision.md 참조).
    #[test]
    fn ux06_run_history_modal_guards_chat_input_while_open() {
        let enh = include_str!("overlay_enhancements.js");
        assert!(
            enh.contains("guardChatInputWhileModalOpen(shell.backdrop);"),
            "openRunHistoryModal must arm the guard on the modal it just mounted"
        );
        let guard = enh.find("function guardChatInputWhileModalOpen").unwrap();
        let body_end = enh[guard..].find("\n  }").unwrap() + guard;
        let body = &enh[guard..body_end];
        assert!(body.contains("inputEl.disabled = true"), "chat input must be disabled while the modal is open");
        assert!(body.contains("sendBtn.disabled = true"), "send button must be disabled while the modal is open");
        assert!(body.contains("new MutationObserver"), "must detect the modal's removal to restore state");
        assert!(body.contains("inputEl.disabled = prevInputDisabled"), "must restore, not force-enable, the prior state");
    }

    use crate::mcp_brain::TEST_DATA_DIR_LOCK;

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
    fn the_connection_chip_names_the_server_the_engine_really_uses() {
        // 환경 변수가 프로필을 덮으면 실제 주소와 "덮어씀" 표시 (36차 QA BUG-129-003).
        assert_eq!(
            chip_server_url("http://127.0.0.1:8000/v1", "http://127.0.0.1:18736/v1"),
            ("http://127.0.0.1:18736/v1".to_string(), true)
        );
        assert_eq!(chip_server_url("http://h/v1", "http://h/v1"), ("http://h/v1".to_string(), false));
        // 실제 주소를 모르면(설정을 못 읽음) 프로필 주소, 프로필이 비어 있으면 덮어씀 아님.
        assert_eq!(chip_server_url("http://h/v1", ""), ("http://h/v1".to_string(), false));
        assert_eq!(chip_server_url("", "http://e/v1"), ("http://e/v1".to_string(), false));
    }

    #[test]
    fn profiles_view_reports_the_server_the_engine_really_uses() {
        let dir = tmp("effective-server");
        let cfg = dir.join("config.json");
        std::fs::write(&cfg, r#"{"baseUrl":"http://127.0.0.1:1111/v1","model":"from-file"}"#).unwrap();
        let view = profiles_view(cfg.to_str().unwrap(), dir.to_str().unwrap());
        assert_eq!(view["effective"]["baseUrl"], "http://127.0.0.1:1111/v1");
        assert_eq!(view["effective"]["model"], "from-file");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_writes_to_the_path_the_user_chose() {
        let dir = tmp("export-chosen");
        let target = dir.join("내 대화.md");
        let messages = vec![
            serde_json::json!({ "role": "user", "content": "질문" }),
            serde_json::json!({ "role": "assistant", "content": "답" }),
        ];
        let written = write_export_markdown(&messages, &target).unwrap();
        assert_eq!(written, target);
        let text = std::fs::read_to_string(&target).unwrap();
        assert!(text.contains("질문") && text.contains("답"), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn closing_asks_only_while_a_run_is_active() {
        assert!(close_needs_run_confirmation(true, true));
        assert!(!close_needs_run_confirmation(false, true));
        assert!(!close_needs_run_confirmation(true, false), "엔진이 이미 죽었으면 끊을 실행이 없다");
    }

    #[test]
    fn regenerate_prompt_keeps_the_question_and_forbids_repeating_work() {
        let text = regenerate_prompt("파일에 한 줄 추가해 줘");
        assert!(text.starts_with("파일에 한 줄 추가해 줘

("), "{text}");
        assert!(text.contains("다시 실행하지 말고") || text.contains("do not repeat"), "{text}");
    }

    #[test]
    fn regenerate_target_never_silently_falls_back_to_latest_when_an_id_was_given() {
        let _guard = TEST_DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tmp("regen-target");
        std::fs::write(
            dir.join("session.json"),
            serde_json::json!({
                "active": "s1",
                "conversations": [{
                    "id": "s1", "title": "t", "createdAt": 1u64, "updatedAt": 1u64,
                    "messages": [
                        { "role": "user", "content": "첫 질문" },
                        { "role": "assistant", "content": "첫 답" },
                        { "role": "user", "content": "최신 질문" },
                        { "role": "assistant", "content": "최신 답" }
                    ]
                }]
            })
            .to_string(),
        )
        .unwrap();
        let ws = dir.to_str().unwrap();

        // id 없음(일반 "다시 생성") → 최신 질문.
        let empty = HashMap::new();
        assert_eq!(resolve_regenerate_target(None, &empty, ws).as_deref(), Some("최신 질문"));

        // 과거 답변의 id 가 맵에 있으면 그 프롬프트를 그대로 쓴다(최신 질문이 아니라).
        let mut known = HashMap::new();
        known.insert("regen-old".to_string(), "첫 질문".to_string());
        assert_eq!(resolve_regenerate_target(Some("regen-old"), &known, ws).as_deref(), Some("첫 질문"));

        // BUG-110: id 가 주어졌지만 이 프로세스의 맵에 없다 — 최신 질문으로 바꿔치기하지 않고 None(= "다시 생성할
        // 이전 질문이 없습니다" 안내)으로 끝난다.
        assert_eq!(resolve_regenerate_target(Some("regen-unknown"), &known, ws), None);
        assert_eq!(resolve_regenerate_target(Some("regen-unknown"), &empty, ws), None);

        for command in ["/undo", "/redo --skip", "/rename 새 제목", "/notepad priority a", "/project-memory set a b"] {
            assert!(changes_state_again(command), "{command}");
        }
        assert!(!changes_state_again("/goal 메모 정리") && !changes_state_again("notepad 가 뭐야?"));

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

    /// QA15-02 — 멈춘 "엔진"(몇 초 동안 끝나지 않는 스크립트)을 줘도 이름 바꾸기와 첨부 조립은
    /// 제한 시간 안에 돌아와야 한다. 예전에는 `.output()` 이 자식이 끝날 때까지 IPC 작업 스레드를
    /// 묶었다(앱 전체 무언정지).
    #[test]
    fn qa15_02_rename_and_attach_return_promptly_when_engine_hangs() {
        let dir = tmp("qa15-02-hang");
        let ws = dir.to_str().unwrap();
        let fake_engine = if cfg!(windows) {
            let p = dir.join("slow-engine.cmd");
            std::fs::write(&p, "@ping -n 9 127.0.0.1 >nul\r\n").unwrap();
            p
        } else {
            let p = dir.join("slow-engine.sh");
            std::fs::write(&p, "#!/bin/sh\nsleep 8\n").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            p
        };

        let t0 = std::time::Instant::now();
        let msgs = run_session_rename_with_timeout(&fake_engine, ws, "sess-1", "새 제목", Duration::from_millis(400));
        let elapsed = t0.elapsed();
        assert!(elapsed < Duration::from_secs(5), "rename must not wait for the hung engine: {elapsed:?}");
        assert_eq!(msgs.len(), 1, "{msgs:?}");
        assert_eq!(msgs[0]["event"]["level"], "warning", "{msgs:?}");
        let text = msgs[0]["event"]["message"].as_str().unwrap_or("");
        // 실행 실패가 아니라 제한 시간 초과 경로여야 한다(스크립트가 아예 안 떴다면 이 시험은 무의미).
        assert!(text.contains("응답하지 않아") || text.contains("did not respond"), "{text}");

        let t1 = std::time::Instant::now();
        let files = vec![serde_json::json!({ "name": "a.txt", "type": "text/plain", "data": encode_base64(b"x") })];
        let attached = run_attach_files_with_timeout(&fake_engine, ws, "요약", &files, Duration::from_millis(400));
        let elapsed = t1.elapsed();
        assert!(elapsed < Duration::from_secs(5), "attach must not wait for the hung engine: {elapsed:?}");
        assert!(attached.is_err(), "a timed-out attach must fail (the prompt is not sent without its files)");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Q-06 — 단일 경로 첨부의 결과는 지시에 붙는 줄이 되거나 실패 사유가 된다.
    #[test]
    fn q06_single_path_attach_result_becomes_a_prompt_line_or_a_reason() {
        let ok = serde_json::json!({ "type": "attachment", "name": "a.txt", "path": "C:/data/attachments/a.txt" });
        assert_eq!(attached_path_line(&ok).unwrap(), "[Attachment: C:/data/attachments/a.txt]");
        let failed = connect_engine::webview_protocol::make_user_message("", "attachment file not found: x", "첨부", "warning");
        assert_eq!(attached_path_line(&failed).unwrap_err(), "attachment file not found: x");
        assert!(attached_path_line(&serde_json::json!({})).is_err());
    }

    /// R-08 — 첨부 실패 사유는 엔진 stderr 의 마지막 줄을 보인다.
    #[test]
    fn attach_failure_reason_is_the_last_stderr_line() {
        assert_eq!(last_stderr_line(b"warn: x\nError: attachment is too large: a.bin\n\n"), "attachment is too large: a.bin");
        assert!(!last_stderr_line(b"").is_empty());
        assert!(last_stderr_line("가".repeat(500).as_bytes()).chars().count() <= 300);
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
        // 프로필에 넣은 키는 그 프로필 자리에만 있다(49차 BUG-013).
        let store = connect_engine::config::SecretStore::load(&dir);
        assert_eq!(store.get("apiKey:local-vllm").as_deref(), Some("sk-updated"));
        assert_eq!(store.api_key(), None);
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
    fn sm5_a_skill_created_without_a_body_still_shows_up_and_survives_an_empty_edit() {
        let dir = tmp("sm5-empty-body");
        let cfg = dir.join("config.json");
        let ws = dir.join("ws");
        let _skills_lock = shared_skills_sandbox(&ws);
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(&cfg, "{}").unwrap();
        create_skill(ws.to_str().unwrap(), &serde_json::json!({ "name": "No Body", "description": "d", "body": "  " })).unwrap();
        let v = skills_view(cfg.to_str().unwrap(), ws.to_str().unwrap());
        assert_eq!(v["totalCount"], 1, "{v}");
        let path = v["loaded"][0]["path"].as_str().unwrap().to_string();
        assert!(v["loaded"][0]["body"].as_str().unwrap().contains("No Body"));
        // 본문을 비워 저장해도 사라지지 않는다.
        update_skill_in_workspace(
            cfg.to_str().unwrap(),
            ws.to_str().unwrap(),
            &serde_json::json!({ "path": path, "originalName": "No Body", "name": "No Body", "description": "d", "body": "" }),
        )
        .unwrap();
        assert_eq!(skills_view(cfg.to_str().unwrap(), ws.to_str().unwrap())["totalCount"], 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_taken_skill_name_is_refused_and_existing_duplicates_say_which_file_is_used() {
        let dir = tmp("skill-same-name");
        let cfg = dir.join("config.json");
        let ws = dir.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(&cfg, "{}").unwrap();
        let (cfg, ws_s) = (cfg.to_str().unwrap(), ws.to_str().unwrap());
        let _skills = shared_skills_sandbox(&ws);
        let skills = connect_engine::storage::settings_root(&ws).join("skills");

        create_skill(ws_s, &serde_json::json!({ "name": "검토", "body": "one" })).unwrap();
        let refused = create_skill(ws_s, &serde_json::json!({ "name": "검토", "body": "two" }));
        assert!(refused.is_err(), "{refused:?}");
        create_skill(ws_s, &serde_json::json!({ "name": "other", "body": "three" })).unwrap();
        let other = skills.join("other").join("SKILL.md");
        let rename = serde_json::json!({ "path": other, "originalName": "other", "name": "검토", "body": "three" });
        assert!(update_skill_in_workspace(cfg, ws_s, &rename).is_err());

        // 손으로 만든 중복은 뒤 것이 쓰이지 않는다고 적고, 본문 수정은 막지 않는다.
        std::fs::write(&other, "---\nname: 검토\n---\nthree\n").unwrap();
        connect_engine::tools::invalidate_skill_index_cache();
        let view = skills_view(cfg, ws_s);
        let loaded = view["loaded"].as_array().unwrap();
        assert_eq!(loaded.len(), 2, "{view}");
        assert!(loaded[0]["shadowedBy"].is_null(), "{view}");
        assert_eq!(loaded[1]["shadowedBy"], loaded[0]["path"], "{view}");
        assert_eq!(view["userDir"], skills.display().to_string());
        update_skill_in_workspace(cfg, ws_s, &rename).unwrap();

        let js = include_str!("overlay.js");
        assert!(js.contains("sk.shadowedBy") && js.contains("report.userDir"));
        assert!(!js.contains("이 작업공간 스킬 폴더"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn editing_a_skill_can_move_its_folder_only_to_places_that_are_scanned() {
        let dir = tmp("skill-move");
        let ws = dir.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let cfg = dir.join("config.json");
        std::fs::write(&cfg, "{}").unwrap();
        let (cfg, ws_s) = (cfg.to_str().unwrap(), ws.to_str().unwrap());
        // 다른 시험이 공용 스킬 폴더를 비우는 사이에 돌지 않게 한다.
        let _skills = shared_skills_sandbox(&ws);
        let skills = connect_engine::storage::settings_root(&ws).join("skills");
        // 편집 창처럼 그 스킬의 이름을 그대로 보낸다(남의 이름으로 바꾸는 것은 거절된다).
        let edit = |path: &std::path::Path, body: &str, folder: &std::path::Path| {
            let raw = std::fs::read_to_string(path).unwrap_or_default();
            let name = connect_engine::p11_runtime::parse_skill(&raw, &path.to_string_lossy()).map_or_else(|| "mover".to_string(), |r| r.name);
            update_skill_in_workspace(cfg, ws_s, &serde_json::json!({
                "path": path, "name": name, "body": body, "folder": folder,
            }))
        };

        create_skill(ws_s, &serde_json::json!({ "name": "mover", "body": "before" })).unwrap();
        let file = skills.join("mover").join("SKILL.md");
        std::fs::write(skills.join("mover").join("notes.txt"), "keep").unwrap();

        // 읽지 않는 곳으로는 옮기지 않고, 내용도 저장하지 않는다.
        assert!(edit(&file, "after", &dir.join("elsewhere")).is_err());
        assert!(std::fs::read_to_string(&file).unwrap().contains("before"));

        edit(&file, "after", &skills.join("renamed")).unwrap();
        assert!(!file.exists());
        assert!(skills.join("renamed").join("notes.txt").is_file());
        assert!(std::fs::read_to_string(skills.join("renamed").join("SKILL.md")).unwrap().contains("after"));

        // 그 폴더 자체가 등록 경로면 등록이 따라간다 — 어디로든 옮길 수 있다.
        let solo = dir.join("solo");
        std::fs::create_dir_all(&solo).unwrap();
        std::fs::write(solo.join("SKILL.md"), "---\nname: solo\n---\nbody\n").unwrap();
        add_skill_path(cfg, ws_s, &format!("\"{}\"", solo.display())).unwrap();
        let moved = dir.join("solo-moved");
        edit(&solo.join("SKILL.md"), "body", &moved).unwrap();
        let view = skills_view(cfg, ws_s);
        assert_eq!(view["paths"], serde_json::json!([moved.to_string_lossy()]));
        assert_eq!(view["pathCounts"], serde_json::json!([1]));

        // 이름만 적으면 지금 폴더 옆에서 이름이 바뀐다(작업 폴더로 옮겨지지 않는다).
        edit(&moved.join("SKILL.md"), "body", std::path::Path::new("solo-renamed")).unwrap();
        let moved = dir.join("solo-renamed");
        assert!(moved.join("SKILL.md").is_file() && !ws.join("solo-renamed").exists());

        // `SKILL.md` 파일만 등록한 폴더에는 무관한 파일이 있을 수 있어 옮기지 않는다.
        let docs = dir.join("docs");
        std::fs::create_dir_all(&docs).unwrap();
        std::fs::write(docs.join("SKILL.md"), "---\nname: filed\n---\nbody\n").unwrap();
        std::fs::write(docs.join("unrelated.txt"), "keep").unwrap();
        add_skill_path(cfg, ws_s, &docs.join("SKILL.md").to_string_lossy()).unwrap();
        assert!(edit(&docs.join("SKILL.md"), "body", std::path::Path::new("docs-moved")).is_err());
        assert!(docs.join("unrelated.txt").is_file());
        let view = skills_view(cfg, ws_s);
        let movable = |name: &str| view["loaded"].as_array().unwrap().iter().find(|s| s["name"] == name).unwrap()["movable"].clone();
        assert_eq!(movable("filed"), false);
        assert_eq!(movable("mover"), true);

        // 다른 스킬을 품은 폴더는 통째로 딸려 가므로 옮기지 않는다.
        std::fs::create_dir_all(moved.join("child")).unwrap();
        std::fs::write(moved.join("child").join("SKILL.md"), "---\nname: child\n---\nbody\n").unwrap();
        assert!(edit(&moved.join("SKILL.md"), "body", &dir.join("again")).is_err());
        assert!(moved.join("child").join("SKILL.md").is_file());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sm13_skill_slugs_avoid_reserved_names_and_same_second_collisions() {
        assert_eq!(skill_slug("con"), "skill-con");
        assert_eq!(skill_slug("COM1"), "skill-com1");
        assert_eq!(skill_slug("My Skill"), "my-skill");
        let a = skill_slug("한글");
        std::thread::sleep(Duration::from_millis(5));
        let b = skill_slug("스킬");
        assert!(a.starts_with("skill-") && b.starts_with("skill-"));
        assert_ne!(a, b);
    }

    #[test]
    fn skills_toggle_create_edit_rename_and_path_update() {
        let dir = tmp("skills-full");
        let cfg = dir.join("config.json");
        let ws = dir.join("ws");
        let _skills_lock = shared_skills_sandbox(&ws);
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
        update_skill_in_workspace(
            cfg.to_str().unwrap(),
            ws.to_str().unwrap(),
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
        add_skill_path(cfg.to_str().unwrap(), ws.to_str().unwrap(), p1.to_str().unwrap()).unwrap();
        update_skill_path(cfg.to_str().unwrap(), ws.to_str().unwrap(), p1.to_str().unwrap(), p2.to_str().unwrap()).unwrap();
        let v5 = skills_view(cfg.to_str().unwrap(), ws.to_str().unwrap());
        assert_eq!(v5["paths"][0], p2.to_str().unwrap());
        assert!(update_skill_path(cfg.to_str().unwrap(), ws.to_str().unwrap(), p2.to_str().unwrap(), &dir.join("missing").to_string_lossy()).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 8차 QA(D-RT-02, 2026-12-04): name/description/body 만 다루는 이 편집 폼이 저장할 때마다
    /// 기존 `mcp:`/`triggers:`/`version:` frontmatter 를 통째로 지웠다 — 보존해야 한다.
    #[test]
    fn a_utf16_skill_keeps_its_frontmatter_on_save_and_delete_is_reversible() {
        let dir = tmp("skills-utf16-delete");
        let skill_dir = dir.join("kr");
        std::fs::create_dir_all(&skill_dir).unwrap();
        let skill_md = skill_dir.join("SKILL.md");
        let text = "---\nname: kr\ndescription: |\n  첫 줄\n\n  둘째 줄\npaths: [\"src/**\"]\n---\n본문";
        let utf16: Vec<u8> = [0xFF, 0xFE].into_iter().chain(text.encode_utf16().flat_map(u16::to_le_bytes)).collect();
        std::fs::write(&skill_md, utf16).unwrap();
        let cfg = dir.join("config.json");
        std::fs::write(&cfg, "{}").unwrap();
        let (cfg_s, ws_s) = (cfg.to_str().unwrap(), dir.to_str().unwrap());
        add_skill_path(cfg_s, ws_s, ws_s).unwrap();
        update_skill_in_workspace(cfg_s, ws_s, &serde_json::json!({
            "path": skill_md.to_str().unwrap(), "name": "kr", "description": "새 설명", "body": "새 본문"
        }))
        .unwrap();
        let saved = std::fs::read_to_string(&skill_md).unwrap();
        assert!(saved.contains("paths: [\"src/**\"]") && saved.contains("새 본문"), "{saved}");
        assert!(!saved.contains("둘째 줄"), "the old multi-line description is replaced, not left behind: {saved}");

        delete_skill(cfg_s, ws_s, skill_md.to_str().unwrap()).unwrap();
        assert!(!skill_md.exists() && skill_dir.join("SKILL.md.deleted").exists());
        assert!(delete_skill(cfg_s, ws_s, skill_md.to_str().unwrap()).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn folder_checks_ignore_case_on_windows() {
        let (path, base) = (std::path::Path::new("/Skills/Mine/SKILL.md"), std::path::Path::new("/skills/mine"));
        assert_eq!(path_starts_with_ci(path, base), cfg!(windows));
        assert!(!path_starts_with_ci(std::path::Path::new("/skills/minefield"), base), "components, not prefixes");
        if cfg!(windows) {
            assert_eq!(path_strip_prefix_ci(path, base).unwrap(), std::path::Path::new("SKILL.md"));
        }
    }

    #[test]
    fn update_skill_preserves_mcp_triggers_and_version_frontmatter() {
        let dir = tmp("skills-preserve-frontmatter");
        let skill_dir = dir.join("my-skill");
        std::fs::create_dir_all(&skill_dir).unwrap();
        let skill_md = skill_dir.join("SKILL.md");
        std::fs::write(
            &skill_md,
            "---\nname: my-skill\ndescription: old desc\nversion: \"2.0.0\"\ntriggers:\n  - foo\n  - bar\nmcp:\n  name: srv\n  transport: stdio\n  command: node\n---\nold body",
        )
        .unwrap();
        let cfg = dir.join("config.json");
        std::fs::write(&cfg, "{}").unwrap();
        // SEC-C06: 등록되지 않은 임의 경로의 SKILL.md 편집은 차단되어야 한다.
        assert!(
            update_skill(
                cfg.to_str().unwrap(),
                &serde_json::json!({
                    "path": skill_md.to_str().unwrap(),
                    "originalName": "my-skill",
                    "name": "my-skill",
                    "description": "blocked",
                    "body": "blocked"
                }),
            )
            .is_err()
        );
        // 허용된 skills.paths 에 등록된 경로는 정상 편집된다.
        add_skill_path(cfg.to_str().unwrap(), dir.to_str().unwrap(), dir.to_str().unwrap()).unwrap();

        update_skill(
            cfg.to_str().unwrap(),
            &serde_json::json!({
                "path": skill_md.to_str().unwrap(),
                "originalName": "my-skill",
                "name": "my-skill",
                "description": "new desc",
                "body": "new body"
            }),
        )
        .unwrap();

        let saved = std::fs::read_to_string(&skill_md).unwrap();
        assert!(saved.contains("description: new desc"));
        assert!(saved.contains("new body"));
        assert!(saved.contains("version: \"2.0.0\""), "version: 이 보존돼야 한다: {saved}");
        assert!(saved.contains("triggers:") && saved.contains("- foo") && saved.contains("- bar"), "triggers: 가 보존돼야 한다: {saved}");
        assert!(saved.contains("mcp:") && saved.contains("name: srv") && saved.contains("command: node"), "mcp: 블록이 보존돼야 한다: {saved}");

        // 엔진 파서가 여전히 올바르게 읽는지(순서가 바뀌어도 mcp: 가 nested 로 유지됨) 왕복 확인.
        let rec = connect_engine::p11_runtime::parse_skill(&saved, skill_md.to_str().unwrap()).unwrap();
        assert_eq!(rec.name, "my-skill");
        assert_eq!(rec.description, "new desc");
        assert_eq!(rec.mcp.unwrap().name, "srv");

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
        save_api_key_secret(cfg.to_str().unwrap(), ws.to_str().unwrap(), "sk-dual-secret").expect("save");
        assert!(!ws.join(".connect-code").join("secrets.json").exists());
        // 프로필이 있는 설정의 키는 그 프로필 자리에만 적는다(49차 BUG-013).
        let store = connect_engine::config::SecretStore::load(&dir);
        assert_eq!(store.get("apiKey:qwen").as_deref(), Some("sk-dual-secret"));
        assert_eq!(store.api_key(), None);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// plan/11 N-1: 시크릿 파일을 쓸 수 없으면 "저장됨" 으로 넘어가지 않고 사유를 돌려준다 (키 값은 사유에 없다).
    #[test]
    fn every_ipc_handler_is_called_by_the_renderer_or_listed_with_a_reason() {
        let src = &include_str!("main.rs").replace("\r\n", "\n");
        let js = [
            include_str!("overlay.js"),
            include_str!("overlay_enhancements.js"),
            include_str!("overlay_agent_manager.js"),
            include_str!("../../webview/main.js"),
            include_str!("../../webview/messaging.js"),
        ]
        .join("
");
        let handler = regex::Regex::new(r#"(?m)^\s+"(desktop:[A-Za-z0-9_]+)"(?:\s*\|\s*"[^"]+")*\s*=>"#).unwrap();
        let mut uncalled = Vec::new();
        assert!(handler.captures_iter(src).count() > 20, "핸들러 표를 찾지 못했다 — 정규식을 점검한다");
        for c in handler.captures_iter(src) {
            let name = &c[1];
            let sent = js.contains(&format!("\"{name}\"")) || js.contains(&format!("'{name}'"));
            let listed = NOT_CALLED_BY_RENDERER.iter().any(|(n, _)| *n == name);
            if !sent && !listed {
                uncalled.push(name.to_string());
            }
            assert!(!(sent && listed), "{name}: 화면이 이제 이 메시지를 보낸다 — NOT_CALLED_BY_RENDERER 에서 지운다");
        }
        assert!(uncalled.is_empty(), "호출처 없는 핸들러(삭제하거나 사유와 함께 등재): {uncalled:?}");
        for (name, reason) in NOT_CALLED_BY_RENDERER {
            assert!(!reason.trim().is_empty(), "{name}: 사유가 비었다");
            assert!(src.contains(&format!("\"{name}\" =>")), "{name}: 핸들러가 이미 없다 — 등재를 지운다");
        }
    }

    /// 49차 BUG-005 · BUG-087 · BUG-028: 화면은 템플릿 하나씩 보내고, 잠긴 파일에는 다시 시도를 보이며,
    /// "다시 생성" 은 되돌리기 기록을 다시 보내지 않는다.
    #[test]
    fn the_overlay_saves_one_template_at_a_time_and_offers_retry() {
        let js = include_str!("overlay_enhancements.js");
        for op in ["op: \"add\"", "op: \"update\"", "op: \"delete\""] {
            assert!(js.contains(op), "{op}");
        }
        assert!(!js.contains("\"desktop:savePromptLibrary\", items"), "the whole list is never sent");
        assert!(js.contains("if (restoreFailed) actRow.appendChild(retryB);"));
        assert!(js.contains("redo ? \"desktop:runRedo\" : \"desktop:runUndo\""));

        let dir = tmp("regen-after-undo");
        let session = dir.join("session.json");
        connect_engine::session::append_aborted_turn(&session, "make a.txt", "made").unwrap();
        connect_engine::session::append_command_turn(&session, "/undo", "/undo done").unwrap();
        let prompt = last_user_prompt(&dir.to_string_lossy());
        assert_eq!(prompt.as_deref(), Some("make a.txt"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 49차 BUG-017: 탐색기의 새 파일 · 이름 바꾸기 · 삭제는 사용자의 동작으로 남는다.
    #[test]
    fn explorer_actions_are_recorded_as_the_users_own() {
        let dir = tmp("explorer-user");
        let ws = dir.to_string_lossy().into_owned();
        let started = std::time::SystemTime::now();
        // 사용자의 동작은 실행이 도는 동안만 남긴다.
        connect_engine::undo::UndoManager::new(&dir).start_prompt();
        workspace_ops::create_workspace_file(&ws, "a.txt", "").unwrap();
        workspace_ops::rename_workspace_entry(&ws, "a.txt", "b.txt").unwrap();
        workspace_ops::create_workspace_file(&ws, "c.txt", "").unwrap();
        workspace_ops::delete_workspace_entry(&ws, "c.txt").unwrap();
        let users = connect_engine::user_changes::UserChanges::since(&dir, started);
        for name in ["a.txt", "b.txt", "c.txt"] {
            assert!(users.latest(name).is_some_and(|c| c.matches(&dir.join(name))), "{name}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// plan/11 R-1: 폴더를 바꿀 때 묻는 말은 저장하지 않은 파일이 있을 때만 만들어진다 (창은 호출자가 별도 스레드에서 띄운다).
    #[test]
    fn leaving_the_workspace_asks_only_when_files_are_unsaved() {
        let dir = tmp("leave-ws");
        let ctx = qa3_ctx(&dir);
        assert!(leave_workspace_question(&ctx).is_none());
        ctx.unsaved.lock().unwrap().push("a.txt".to_string());
        let (_, text) = leave_workspace_question(&ctx).expect("question");
        assert!(text.contains("a.txt"), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 뒤에서 도는 하위 에이전트는 엔진 프로세스 안에 있다 — 새 채팅 · 설정 저장이 쉬는 엔진을 끄면 함께 사라졌다.
    #[test]
    fn an_idle_engine_with_background_work_is_kept_and_leaving_asks() {
        let dir = tmp("keep-engine");
        let ctx = qa3_ctx(&dir);
        let spawn = || {
            let (program, args) = if cfg!(windows) { ("ping", ["-n", "60", "127.0.0.1"]) } else { ("sleep", ["60", "0", "0"]) };
            std::process::Command::new(program).args(args).stdout(std::process::Stdio::null()).spawn().unwrap()
        };
        let child = spawn();
        let pid = child.id();
        *ctx.engine.lock().unwrap() = Some(child);
        let tasks = |status: &str, owner: u32| {
            let root = connect_engine::storage::root(&dir);
            std::fs::create_dir_all(&root).unwrap();
            let task = serde_json::json!([{ "id": "w1", "title": "t", "status": status, "owner_pid": owner }]);
            std::fs::write(root.join("workers.json"), task.to_string()).unwrap();
        };
        tasks("running", pid);
        retire_idle_engine(&ctx);
        assert!(engine_is_running(&ctx.engine), "the engine was stopped under a running sub-agent");
        let (_, text) = leave_workspace_question(&ctx).expect("question");
        assert!(text.contains("하위 에이전트") || text.contains("sub-agent"), "{text}");
        // 다른 프로세스의 작업이나 끝난 작업은 이 엔진과 무관하다.
        tasks("running", std::process::id());
        assert!(leave_workspace_question(&ctx).is_none());
        tasks("completed", pid);
        assert!(leave_workspace_question(&ctx).is_none());
        retire_idle_engine(&ctx);
        assert!(!engine_is_running(&ctx.engine));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn api_key_save_failure_is_reported_not_swallowed() {
        let dir = tmp("apikey-fail");
        let cfg = dir.join("config.json");
        std::fs::write(&cfg, "{}").unwrap();
        // secrets.json 자리에 폴더를 둬 쓰기를 실패시킨다.
        std::fs::create_dir_all(connect_engine::config::SecretStore::file_for(&dir)).unwrap();
        let err = save_api_key_secret(cfg.to_str().unwrap(), dir.to_str().unwrap(), "sk-never-shown")
            .expect_err("must fail");
        assert!(!err.contains("sk-never-shown"), "{err}");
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
        let names: Vec<&str> = tree.iter().map(|n| n["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["node_modules", "src", "README.md"], "현재 폴더의 항목 전부, 폴더 먼저");
        assert_eq!(tree[1]["kind"], "dir");
        assert!(tree[1].get("children").is_none(), "하위 폴더는 눌렀을 때 읽는다");
        assert_eq!(tree[2]["kind"], "file");
        assert_eq!(view["partial"], true);
        let sub = workspace_dir_view(&switched, "src");
        assert_eq!(sub["entries"][0]["name"], "main.rs");
        assert_eq!(sub["entries"][0]["relPath"], "src/main.rs");
        assert!(workspace_dir_view(&switched, "..")["error"].is_string(), "작업 폴더 밖은 거절");
        assert!(workspace_dir_view(&switched, "no-such")["error"].is_string());

        // 3) read_file_preview 로 파일 내용 미리보기 확인
        let prev = read_file_preview(&switched, "README.md");
        assert_eq!(prev["ok"], true);
        assert_eq!(prev["name"], "README.md");
        assert_eq!(prev["editable"], true);
        assert!(prev["content"].as_str().unwrap().contains("Hello Explorer!"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn current_folder_shows_every_entry_even_after_a_large_subfolder() {
        let dir = tmp("ws-tree-all");
        std::fs::create_dir_all(dir.join("big/deeper")).unwrap();
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        for i in 0..700 {
            std::fs::write(dir.join(format!("big/f{i:04}.txt")), "x").unwrap();
        }
        for i in 0..620 {
            std::fs::write(dir.join(format!("root{i:04}.txt")), "x").unwrap();
        }
        let ws = dir.to_str().unwrap();
        let view = workspace_tree_view(dir.join("none.json").to_str().unwrap(), ws);
        assert_eq!(view["totalEntries"], 621, "big 폴더 하나 + 루트 파일 620개");
        assert_eq!(view["truncated"], false);
        assert_eq!(workspace_dir_view(ws, "big")["entries"].as_array().unwrap().len(), 701);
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
        let plain = SaveOptions::default();
        let force = SaveOptions { force: true, ..Default::default() };
        let saved = save_workspace_file(ws_str, "note.txt", "edited content", mtime, &plain).unwrap();
        assert_eq!(saved["ok"], true);
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "edited content");

        // 3) mtime 불일치 시 충돌 감지 (force=false) → 강제 저장(force=true) 성공
        let conflict = save_workspace_file(ws_str, "note.txt", "conflict write", Some(1), &plain).unwrap();
        assert_eq!(conflict["ok"], false);
        assert_eq!(conflict["conflict"], true);
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "edited content");

        let forced = save_workspace_file(ws_str, "note.txt", "forced write", Some(1), &force).unwrap();
        assert_eq!(forced["ok"], true);
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "forced write");

        // 4) 작업 폴더 밖 경로는 차단
        assert!(save_workspace_file(ws_str, outside.to_str().unwrap(), "hack", None, &force).is_err());
        assert!(save_workspace_file(ws_str, "../outside.txt", "hack", None, &force).is_err());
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
        let error = bad["error"].as_str().unwrap();
        assert!(error.contains("ftp://invalid"), "{error}");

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
        assert_eq!(lookup_profile_secret_key(cfg.to_str().unwrap(), ws.to_str().unwrap(), Some("srv-a"), "http://127.0.0.1:8001/v1").as_deref(), Some("sk-dummy-a"));
        assert_eq!(lookup_profile_secret_key(cfg.to_str().unwrap(), ws.to_str().unwrap(), Some("srv-b"), "http://127.0.0.1:8002/v1").as_deref(), Some("sk-dummy-b"));

        // A-4 UI 상태 영속화
        let saved = diff_undo::save_ui_state(
            cfg.to_str().unwrap(),
            &serde_json::json!({ "theme": "light", "windowWidth": 1340, "windowHeight": 820, "sidebarCollapsed": true }),
        );
        assert_eq!(saved["theme"], "light");
        assert_eq!(saved["windowWidth"], 1340);
        assert_eq!(saved["windowHeight"], 820);
        assert_eq!(saved["sidebarCollapsed"], true);
        // 전체점검 QA item11: 위치 없이 저장하면 복원할 위치가 없다는 뜻으로 null 이어야 한다
        // ("저장 안 됨" 과 "0,0 에 저장됨" 을 구분).
        assert!(saved["windowX"].is_null());
        assert!(saved["windowY"].is_null());

        // 창을 둘째 모니터(주 모니터 왼쪽)로 옮긴 경우처럼 음수 좌표도 그대로 저장·복원된다.
        let saved2 = diff_undo::save_ui_state(
            cfg.to_str().unwrap(),
            &serde_json::json!({ "windowX": -1200, "windowY": 80 }),
        );
        assert_eq!(saved2["windowX"], -1200);
        assert_eq!(saved2["windowY"], 80);
        // 재시작 후 다시 읽어도 유지된다.
        let reread = diff_undo::read_ui_state(cfg.to_str().unwrap());
        assert_eq!(reread["windowX"], -1200);
        assert_eq!(reread["windowY"], 80);
        // 이전 저장분(windowWidth 등)은 이 부분 패치로 지워지지 않는다.
        assert_eq!(reread["windowWidth"], 1340);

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
        assert_eq!(diff_undo::remove_trust_rule(ws_s, "tool:write_file").unwrap()["ok"], true);
        assert_eq!(diff_undo::trust_rules_view(ws_s)["rules"].as_array().unwrap().len(), 0);

        let term = workspace_ops::run_terminal_command(ws_s, "echo CONNECT_TERM_OK", 15, &AtomicBool::new(false));
        assert_eq!(term["ok"], true);
        assert!(term["stdout"].as_str().unwrap_or("").contains("CONNECT_TERM_OK"));

        // 5) B-5 프롬프트 라이브러리 CRUD
        let saved_pl = diff_undo::change_prompt_library(
            cfg.to_str().unwrap(),
            &serde_json::json!({ "op": "add", "item": { "id": "p1", "title": "Custom", "prompt": "Check code" } }),
        )
        .unwrap();
        assert!(saved_pl["items"].as_array().unwrap().iter().any(|i| i["title"] == "Custom"));

        // 삭제 테스트
        assert_eq!(workspace_ops::delete_workspace_entry(ws_s, "docs").unwrap()["ok"], true);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn saving_keeps_line_endings_asks_before_converting_and_can_recreate() {
        let dir = tmp("save-bytes");
        let ws = dir.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let ws_s = ws.to_str().unwrap();
        let plain = SaveOptions::default();
        for (name, before, edited, after) in [
            ("mixed.txt", &b"a\r\nalpha\nc\r\n"[..], "a\nALPHA\nc\n", &b"a\r\nALPHA\nc\r\n"[..]),
            ("cr.txt", &b"alpha\rb\r"[..], "ALPHA\nb\n", &b"ALPHA\rb\r"[..]),
            ("crlf.txt", &b"a\r\nb\r\n"[..], "a\nB\n", &b"a\r\nB\r\n"[..]),
        ] {
            std::fs::write(ws.join(name), before).unwrap();
            let saved = save_workspace_file(ws_s, name, edited, None, &plain).unwrap();
            assert_eq!(saved["ok"], true, "{saved}");
            assert_eq!(std::fs::read(ws.join(name)).unwrap(), after, "{name}");
        }
        // CP949 "한" — 담을 수 없는 글자는 묻고, 동의해야 UTF-8 로 쓴다.
        let ansi = ws.join("ansi.txt");
        std::fs::write(&ansi, [0xC7, 0xD1, 0x0A]).unwrap();
        let refused = save_workspace_file(ws_s, "ansi.txt", "x \u{1F600}\n", None, &plain).unwrap();
        if refused["ok"] != true {
            assert_eq!(refused["needsConversion"], true, "{refused}");
            assert_eq!(std::fs::read(&ansi).unwrap(), [0xC7, 0xD1, 0x0A]);
            let agreed = SaveOptions { convert_to_utf8: true, ..Default::default() };
            let saved = save_workspace_file(ws_s, "ansi.txt", "x \u{1F600}\n", None, &agreed).unwrap();
            assert_eq!(saved["converted"], true, "{saved}");
            assert_eq!(std::fs::read_to_string(&ansi).unwrap(), "x \u{1F600}\n");
        }
        // 원래 있던 U+FFFD 는 저장을 막지 않고, 새로 생긴 것은 막는다.
        std::fs::write(ws.join("mark.txt"), "a \u{FFFD}\n").unwrap();
        assert_eq!(save_workspace_file(ws_s, "mark.txt", "b \u{FFFD}\n", None, &plain).unwrap()["ok"], true);
        assert!(save_workspace_file(ws_s, "mark.txt", "\u{FFFD} \u{FFFD}\n", None, &plain).is_err());
        // 읽지 못한 파일은 인코딩을 모르므로 덮어쓰지 않는다.
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            std::fs::write(&ansi, [0xC7, 0xD1, 0x0A]).unwrap();
            let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(&ansi).unwrap();
            let force = SaveOptions { force: true, ..Default::default() };
            assert!(save_workspace_file(ws_s, "ansi.txt", "x\n", None, &force).is_err());
            drop(held);
            assert_eq!(std::fs::read(&ansi).unwrap(), [0xC7, 0xD1, 0x0A]);
        }
        // 없어진 파일은 알리고, 요청하면 원래 형식으로 다시 만든다.
        let gone = save_workspace_file(ws_s, "sub/gone.txt", "kept\n", Some(1), &plain).unwrap();
        assert_eq!(gone["missing"], true, "{gone}");
        // Q-48: 작업 폴더 밖의 없는 경로는 "없어짐" 이 아니라 거절이다.
        assert!(save_workspace_file(ws_s, "../never-existed.txt", "x", None, &plain).is_err());
        assert!(!ws.join("sub").exists());
        let recreate = SaveOptions { recreate: Some(("utf-8-bom".into(), "crlf".into())), ..Default::default() };
        assert_eq!(save_workspace_file(ws_s, "sub/gone.txt", "kept\n", Some(1), &recreate).unwrap()["ok"], true);
        assert_eq!(std::fs::read(ws.join("sub/gone.txt")).unwrap(), b"\xEF\xBB\xBFkept\r\n");
        assert!(save_workspace_file(ws_s, "../outside.txt", "x", None, &recreate).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unsent_input_is_kept_per_folder_and_removed_when_emptied() {
        // 초안의 위치는 데이터 폴더 환경변수를 따른다 — 그것을 바꾸는 시험과 겹치지 않게 한다.
        let _guard = TEST_DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tmp("input-draft");
        let ws = dir.to_str().unwrap();
        save_input_draft(ws, "보내지 않은 글\n둘째 줄");
        assert_eq!(std::fs::read_to_string(input_draft_path(ws)).unwrap(), "보내지 않은 글\n둘째 줄");
        save_input_draft(ws, "  ");
        assert!(!input_draft_path(ws).exists());
        save_input_draft("", "x");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_the_app_page_may_stay_in_the_window_or_talk_to_the_host() {
        for url in ["http://connectcode.localhost/", "connectcode://localhost/", "http://connectcode.localhost/#top"] {
            assert!(is_app_page(url), "{url}");
        }
        for url in [
            "http://127.0.0.1:8000/page",
            "http://connectcode.localhost.example.com/",
            "http://connectcode.localhost:8000/",
            "http://connectcode.localhost@example.com/",
            "https://example.com/?u=http://connectcode.localhost/",
            "file:///C:/x.html",
            "about:blank",
            "data:text/html,x",
        ] {
            assert!(!is_app_page(url), "{url}");
        }
        assert!(is_web_link("https://example.com/a?b=1"));
        for url in ["file:///C:/Windows/System32/calc.exe", "javascript:alert(1)", "ms-settings:", "http://a b/", "http://x/\"y"] {
            assert!(!is_web_link(url), "{url}");
        }
    }

    #[test]
    fn an_outside_change_is_noticed_even_when_the_time_stamp_is_the_same() {
        let dir = tmp("same-stamp");
        let ws = dir.to_str().unwrap();
        std::fs::write(dir.join("s.txt"), "AAAA\n").unwrap();
        let opened = read_file_preview(ws, "s.txt");
        let stamp = std::fs::metadata(dir.join("s.txt")).unwrap().modified().unwrap();
        std::fs::write(dir.join("s.txt"), "BBBB\n").unwrap();
        std::fs::File::options().write(true).open(dir.join("s.txt")).unwrap().set_modified(stamp).unwrap();
        let options = SaveOptions { expected_hash: opened["diskHash"].as_str().map(String::from), ..Default::default() };
        let refused = save_workspace_file(ws, "s.txt", "mine\n", opened["mtimeMs"].as_u64(), &options).unwrap();
        assert_eq!(refused["conflict"], true, "{refused}");
        assert_eq!(std::fs::read_to_string(dir.join("s.txt")).unwrap(), "BBBB\n");
        // 저장이 돌려준 지문으로 이어서 저장할 수 있다.
        let forced = SaveOptions { force: true, ..Default::default() };
        let saved = save_workspace_file(ws, "s.txt", "mine\n", None, &forced).unwrap();
        let next = SaveOptions { expected_hash: saved["diskHash"].as_str().map(String::from), ..Default::default() };
        assert_eq!(save_workspace_file(ws, "s.txt", "again\n", saved["mtimeMs"].as_u64(), &next).unwrap()["ok"], true);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_work_folder_is_reported_and_never_created() {
        let dir = tmp("missing-ws");
        let default = dir.join("default").to_string_lossy().into_owned();
        let here = dir.to_string_lossy().into_owned();
        let gone = dir.join("gone").to_string_lossy().into_owned();
        assert_eq!(choose_workspace(Some(here.clone()), &default), (here, None));
        assert_eq!(choose_workspace(Some(gone.clone()), &default), (default.clone(), Some(gone.clone())));
        assert_eq!(choose_workspace(None, &default), (default.clone(), None));
        assert!(!std::path::Path::new(&gone).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn adding_a_profile_never_replaces_one_with_the_same_name() {
        let dir = tmp("dup-profile");
        let cfg = dir.join("config.json");
        std::fs::write(&cfg, r#"{"engine":"openai-compat","baseUrl":"http://127.0.0.1:8000/v1"}"#).unwrap();
        let (cfg_s, ws) = (cfg.to_str().unwrap(), dir.to_str().unwrap());
        let profile = |name: &str, url: &str| serde_json::json!({ "name": name, "engine": "openai-compat", "baseUrl": url, "apiKey": "sk-dummy" });
        add_profile(cfg_s, ws, &profile("work", "http://127.0.0.1:1/v1")).unwrap();
        for again in ["work", "WORK", "default"] {
            assert!(add_profile(cfg_s, ws, &profile(again, "http://127.0.0.2:2/v1")).is_err(), "{again}");
        }
        assert_eq!(read_config_json(cfg_s)["baseUrl"], "http://127.0.0.1:1/v1");
        assert!(connect_engine::config::SecretStore::load(&dir).has_dedicated_profile_key("work"));
        delete_profile(cfg_s, "work").unwrap();
        assert!(!connect_engine::config::SecretStore::load(&dir).has_dedicated_profile_key("work"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn phase_c_mcp_brain_and_run_history_views_work() {
        let _guard = TEST_DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tmp("phase-c");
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

        // 3) C-5 실행 이력 집계 — 기록이 아직 없어도 실제로 쓸 경로를 보인다.
        let _history = RUN_HISTORY_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(
            mcp_brain::run_history_view(ws_s, 10)["logPath"],
            serde_json::json!(connect_engine::exec_log::resolve_logs_dir(&ws).join("run-history.jsonl").to_string_lossy()),
        );
        let mut rh = connect_engine::run_history::RunHistory::new(&ws);
        rh.start("r-1", "hello");
        rh.finish_with_metrics("r-1", "completed", "world", 2, "qwen_3.8", 120, 40, Some(350), Some(1000), Some(40.0));
        let hv = mcp_brain::run_history_view(ws_s, 10);
        assert_eq!(hv["totalRuns"], 1);
        assert_eq!(hv["completedRuns"], 1);
        assert_eq!(hv["avgTokensPerSec"], 40.0);
        // 끝을 적지 못한 실행은 완료로 세지 않는다(49차 BUG-057).
        rh.start("r-2", "stopped");
        let hv = mcp_brain::run_history_view(ws_s, 10);
        assert_eq!((&hv["totalRuns"], &hv["completedRuns"]), (&Value::from(2), &Value::from(1)));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pending_queue_cancel_take_and_pop_preserve_order_and_ids() {
        let q: Arc<Mutex<Vec<PendingQueueItem>>> = Arc::new(Mutex::new(vec![
            PendingQueueItem { id: "p-1".into(), text: "first".into(), display_text: "first".into(), mode: "queue".into(), files: Vec::new() },
            PendingQueueItem { id: "p-2".into(), text: "second".into(), display_text: "second".into(), mode: "queue".into(), files: Vec::new() },
            PendingQueueItem { id: "p-3".into(), text: "third".into(), display_text: "third".into(), mode: "queue".into(), files: Vec::new() },
        ]));

        // 특정 항목 취소 (p-2)
        let removed = remove_pending_items(&q, Some("p-2"));
        assert_eq!(removed.len(), 1);
        assert_eq!(removed[0].id, "p-2");
        assert_eq!(q.lock().unwrap_or_else(|e| e.into_inner()).len(), 2);

        // 특정 항목 바로 실행을 위한 추출 (p-3)
        let run_now = take_pending_item_by_id(&q, "p-3").unwrap();
        assert_eq!(run_now.text, "third");
        assert_eq!(q.lock().unwrap_or_else(|e| e.into_inner()).len(), 1);

        // 남은 앞 항목 자동 소비 (p-1)
        let next = pop_front_pending_item(&q).unwrap();
        assert_eq!(next.id, "p-1");
        assert!(pop_front_pending_item(&q).is_none());

        // 전체 취소
        q.lock().unwrap_or_else(|e| e.into_inner()).push(PendingQueueItem { id: "p-4".into(), text: "fourth".into(), display_text: "fourth".into(), mode: "queue".into(), files: Vec::new() });
        let all = remove_pending_items(&q, None);
        assert_eq!(all.len(), 1);
        assert!(q.lock().unwrap_or_else(|e| e.into_inner()).is_empty());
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
        let (ipc, inbox) = ipc_channel();
        ipc.push(serde_json::json!({ "type": "prompt", "value": "brand new after stop", "promptId": "p-new" }));
        ipc.push(serde_json::json!({ "type": "stopGeneration" }));
        let pending: Arc<Mutex<Vec<PendingQueueItem>>> = Arc::new(Mutex::new(vec![
            PendingQueueItem { id: "p-old".into(), text: "old queued".into(), display_text: "old queued".into(), mode: "queue".into(), files: Vec::new() },
        ]));

        // stopGeneration 을 먼저 처리하면 기존 pending_queue 만 반환되고 ipc 의 새 prompt 는 남아 정상 디스패치된다.
        // 늦게 도착한 중지도 우선 통로에 있어 먼저 도착한 prompt 보다 앞서 꺼내진다 (plan/07 §3.2-1).
        let stop = inbox.take_priority().iter().any(|m| m["type"] == "stopGeneration");
        assert!(stop);
        let returned = remove_pending_items(&pending, None);
        assert_eq!(returned.len(), 1);
        assert_eq!(returned[0].id, "p-old");
        let remaining_ipc: Vec<Value> = std::iter::from_fn(|| inbox.next_normal()).collect();
        assert_eq!(remaining_ipc.len(), 1);
        assert_eq!(remaining_ipc[0]["promptId"], "p-new");
    }

    #[test]
    fn connection_status_names_a_bad_setting_instead_of_blaming_the_server() {
        let dir = std::env::temp_dir().join(format!("connect-cfgstatus-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let config = dir.join("config.json");
        let path = config.to_string_lossy().to_string();
        std::fs::write(&config, r#"{"permissionMode":"auto"}"#).unwrap();
        let status = connection_status(&path, &[], "", Some("x".into()));
        let reason = status["configError"].as_str().unwrap();
        assert!(reason.contains("auto"), "{reason}");
        std::fs::write(&config, r#"{"permissionMode":"readOnly"}"#).unwrap();
        assert!(connection_status(&path, &[], "", None)["configError"].is_null());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn quick_tree_view_keeps_the_last_git_marks_of_the_same_folder() {
        let dir = std::env::temp_dir().join(format!("connect-quicktree-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "a").unwrap();
        let workspace = dir.to_string_lossy().to_string();
        let config = dir.join("config.json").to_string_lossy().to_string();
        assert_eq!(quick_tree_view(&config, &workspace)["gitPending"], true);
        *LAST_GIT.lock().unwrap_or_else(|e| e.into_inner()) = Some((workspace.clone(), (Some("main".into()), HashMap::new())));
        let view = quick_tree_view(&config, &workspace);
        assert_eq!(view["gitBranch"], "main");
        assert!(view.get("gitPending").is_none(), "{view}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn summarize_models_error_handles_auth_server_decode_and_masks_keys() {
        let s401 = summarize_models_error("HTTP 401 Unauthorized: Bearer sk-secret-123");
        assert!(s401.contains("401"));
        assert!(!s401.contains("sk-secret-123"));
        assert!(summarize_models_error("HTTP 500 Internal Server Error").contains("5xx"));
        assert!(!summarize_models_error("connection refused: http://127.0.0.1:5000/404/v1").contains("HTTP"));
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
        let ws = dir.join("proj");
        std::fs::create_dir_all(&ws).unwrap();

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

        // 환경 변수를 켜서 "공용 폴더 사용" 경로를 타게 하되, 값은 시험 프로세스의 기본 데이터 루트와 같게 해서
        // 동시에 도는 다른 시험(저장 위치가 이 루트에 달려 있다)이 루트가 바뀐 것을 보지 않게 한다.
        let data_root = connect_engine::session::data_root();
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

        let card = || {
            let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            stream
                .write_all(b"GET /.well-known/agent-card.json HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
                .unwrap();
            let mut raw = String::new();
            let _ = stream.read_to_string(&mut raw);
            raw
        };
        let raw = card();
        assert!(raw.contains("200 OK"), "unexpected HTTP response: {raw}");
        assert!(raw.contains("Desktop A2A Main"), "missing card name: {raw}");

        // M-46(plan/49): 부를 수 있는 에이전트가 생기면 기본 카드는 그 에이전트다. 모델 이름은 싣지 않고, 필요한 토큰은 적는다.
        cfg.sub_agents.push(connect_engine::agent_manager::SubAgentConfig { id: "helper".into(), name: "Helper".into(), ..Default::default() });
        assert!(sync_local_a2a_server(&a2a_cell, &cfg, ws.to_str().unwrap()).running);
        let raw = card();
        assert!(raw.contains("Helper") && raw.contains("/agents/helper") && raw.contains("httpAuthSecurityScheme"), "{raw}");
        assert!(!raw.contains("Desktop A2A Main") && !raw.contains("modelId"), "{raw}");

        cfg.a2a.local_server_enabled = false;
        let stopped = sync_local_a2a_server(&a2a_cell, &cfg, ws.to_str().unwrap());
        assert!(!stopped.running);
        let _ = std::fs::remove_dir_all(&ws);
    }

    /// plan/49 M-41 — 포트를 다른 프로그램이 쓰면 화면에 알린다. 다시 맞출 때마다 되풀이하지 않고, 까닭이 달라지면 다시 알린다.
    #[test]
    fn a_local_a2a_server_that_cannot_open_is_told_once_per_port_and_reason() {
        use std::net::TcpListener;
        let ws = tmp("local-a2a-busy");
        let cell = Arc::new(Mutex::new(LocalA2aInner::default()));
        let mut cfg = connect_engine::agent_manager::AgentsConfig::default();
        cfg.a2a.local_server_enabled = true;
        let mut sync = |port: u16, enabled: bool| {
            cfg.a2a.local_server_port = port;
            cfg.a2a.local_server_enabled = enabled;
            let status = sync_local_a2a_server(&cell, &cfg, ws.to_str().unwrap());
            let told = cell.lock().unwrap().failure_to_tell(&status);
            (status.running, told)
        };
        let (first, second) = (TcpListener::bind("127.0.0.1:0").unwrap(), TcpListener::bind("127.0.0.1:0").unwrap());
        let (busy, other) = (first.local_addr().unwrap().port(), second.local_addr().unwrap().port());

        let (running, told) = sync(busy, true);
        let told = told.expect("포트를 쓸 수 없는 것을 알린다");
        assert!(!running && told.contains(&busy.to_string()), "{told}");
        assert_eq!(sync(busy, true), (false, None), "같은 까닭은 되풀이하지 않는다");
        assert!(sync(other, true).1.is_some_and(|t| t.contains(&other.to_string())), "포트가 다르면 새 사정이다");
        assert_eq!(sync(other, false), (false, None), "끄면 알릴 것이 없다");
        assert!(sync(other, true).1.is_some(), "다시 켰는데 또 못 열었다");
        drop(second);
        assert_eq!(sync(other, true), (true, None), "열렸다");
        sync(other, false);
        let _ = std::fs::remove_dir_all(&ws);
    }

    /// plan/49 M-41 — 서버를 맞추는 곳은 결과를 버리지 않고, 안내는 화면이 준비된 뒤에 뒤에서 생긴 것까지 보낸다.
    #[test]
    fn a2a_failures_reach_the_page_from_every_place_that_opens_the_server() {
        let src = include_str!("main.rs").replace("\r\n", "\n");
        let part = |start: &str, end: &str| src.split(start).nth(1).and_then(|s| s.split(end).next()).unwrap_or("").to_string();
        for (place, text) in [
            ("다시 맞추기", part("fn resync_local_a2a(ctx: &Ctx) {", "\n}\n")),
            ("저장", part("\"agentManager:save\" => {", "\"agentManager:saveSecret\" => {")),
            ("시작", part("sync_api_key_secret(&ctx_w.config_file, &ctx_w.workspace);\n", "let mut page_ready = false;")),
        ] {
            assert!(text.contains("tell_a2a_failure("), "{place}");
        }
        assert!(!src.contains(concat!("let _ = ", "sync_local_a2a_server(")), "결과를 버린다");
        let turn = part("let mut page_ready = false;", "take_damage_notices()");
        assert!(turn.contains("page_ready |= batch.ready;") && turn.contains("if page_ready {\n                flush_notices(&proxy_w);"));
    }

    fn parse_engine_skill(file: &std::path::Path) -> connect_engine::p11_runtime::SkillRecord {
        let raw = std::fs::read_to_string(file).unwrap();
        connect_engine::p11_runtime::parse_skill(&raw, &file.to_string_lossy()).unwrap()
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
        let parsed = parse_engine_skill(&skill_md);
        assert_eq!(parsed.name, "academy-guide");
        assert_eq!(parsed.description, "Interactive academy walkthrough for new developers.");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 8차 QA(D-RT-01, 2026-12-04): `mcp:` 블록 안의(들여쓴) `name: mcp-srv`를 스킬 자신의
    /// `name:`으로 착각하면 안 된다 — 전엔 들여쓰기를 안 보고 "name:"이 나오는 줄을 다 봐서
    /// 나중에 나온 중첩 `mcp.name`이 최상위 이름을 덮어썼다.
    #[test]
    fn parse_skill_file_does_not_confuse_nested_mcp_name_with_the_skills_own_name() {
        let dir = tmp("skill-mcp-name-collision");
        let skill_dir = dir.join("my-skill");
        std::fs::create_dir_all(&skill_dir).unwrap();
        let skill_md = skill_dir.join("SKILL.md");
        std::fs::write(
            &skill_md,
            "---\nname: my-skill\ndescription: does X\nmcp:\n  name: mcp-srv\n  transport: stdio\n  command: node\n---\nBody text\n",
        ).unwrap();
        let parsed = parse_engine_skill(&skill_md);
        assert_eq!(parsed.name, "my-skill", "중첩된 mcp.name 에 덮이면 안 된다");
        assert_eq!(parsed.description, "does X");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 8차 QA(S-RT-06C, 2026-12-04): `claudeCompat.loadSkills: false` 를 꺼도 데스크톱 스킬
    /// 모달의 `.claude/skills/` 스캔이 항상 돌았다 — 엔진 쪽(`build_active_skill_index`)과 같은
    /// 게이트를 적용한다.
    #[test]
    fn skills_view_excludes_claude_compat_skills_when_load_skills_is_off() {
        let dir = tmp("skills-view-loadskills-off");
        let claude_skill_dir = dir.join(".claude").join("skills").join("compat-skill");
        std::fs::create_dir_all(&claude_skill_dir).unwrap();
        std::fs::write(
            claude_skill_dir.join("SKILL.md"),
            "---\nname: compat-skill\ndescription: from .claude/skills\n---\nbody",
        )
        .unwrap();
        let cfg = dir.join("config.json");
        std::fs::write(&cfg, "{}").unwrap();

        let view_default = skills_view(cfg.to_str().unwrap(), dir.to_str().unwrap());
        let names_default: Vec<&str> = view_default["loaded"].as_array().unwrap().iter().filter_map(|s| s["name"].as_str()).collect();
        assert!(names_default.contains(&"compat-skill"), "기본값은 켜져 있어야 한다: {names_default:?}");

        std::fs::write(&cfg, serde_json::json!({ "integrations": { "claudeCompat": { "loadSkills": false } } }).to_string()).unwrap();
        let view_off = skills_view(cfg.to_str().unwrap(), dir.to_str().unwrap());
        let names_off: Vec<&str> = view_off["loaded"].as_array().unwrap().iter().filter_map(|s| s["name"].as_str()).collect();
        assert!(!names_off.contains(&"compat-skill"), "loadSkills:false 면 빠져야 한다: {names_off:?}");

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

    /// Y-06: 최소화 센티넬 좌표는 저장하지 않고, 연결된 모니터 밖의 저장 위치는 쓰지 않는다.
    #[test]
    fn y06_window_position_rejects_minimized_sentinel_and_offscreen() {
        assert!(is_minimized_sentinel(-32000, -32000));
        assert!(!is_minimized_sentinel(-1200, 40), "보조 모니터가 왼쪽에 있는 정상 음수 좌표");
        let monitors = [(0.0, 0.0, 1920.0, 1080.0), (-1280.0, 0.0, 1280.0, 1024.0)];
        assert!(position_on_a_monitor(100, 100, &monitors));
        assert!(position_on_a_monitor(-1200, 40, &monitors), "왼쪽 보조 모니터 위");
        assert!(!position_on_a_monitor(3000, 100, &monitors), "분리한 모니터 자리");
        assert!(!position_on_a_monitor(100, 2000, &monitors));
        assert!(position_on_a_monitor(3000, 100, &[]), "모니터를 못 얻으면 막지 않는다");
    }

    /// Y-07: 폴더를 옮기기 전 폴더 이름이 붙은 초안은 새 폴더의 것이 아니다.
    #[test]
    fn y07_stale_draft_for_another_workspace_is_dropped() {
        assert!(draft_belongs_to_workspace(Some("D:/b"), "D:/b"));
        assert!(!draft_belongs_to_workspace(Some("D:/a"), "D:/b"));
        assert!(draft_belongs_to_workspace(None, "D:/b"), "폴더를 적지 않은 초안은 현재 폴더 것");
        assert!(draft_belongs_to_workspace(Some(""), "D:/b"));
    }

    #[test]
    fn r18_physical_to_logical_window_size_scales_dpi() {
        assert_eq!(physical_to_logical_window_size(1125, 813, 1.25), Some((900, 650)));
        assert_eq!(physical_to_logical_window_size(0, 800, 1.0), None);
    }

    // ── QA 3차(2026-12-03) 데스크톱 D-1~D-9 회귀 시험 ─────────────────────────────

    fn qa3_ctx(dir: &std::path::Path) -> Ctx {
        Ctx {
            ipc: ipc_channel().0,
            engine_bin: std::path::PathBuf::new(),
            workspace_shared: Arc::new(Mutex::new(dir.to_string_lossy().to_string())),
            workspace: dir.to_string_lossy().to_string(),
            config_file: String::new(),
            engine: Arc::new(Mutex::new(None)),
            engine_busy: Arc::new(AtomicBool::new(false)),
            engine_crash_recovering: Arc::new(AtomicBool::new(false)),
            pending_queue: Arc::new(Mutex::new(Vec::new())),
            window_hwnd: Arc::new(Mutex::new(0)),
            window_size: Arc::new(Mutex::new((1200, 760))),
            window_position: Arc::new(Mutex::new(None)),
            regen_prompts: Arc::new(Mutex::new(HashMap::new())),
            latest_prompt: Arc::new(Mutex::new(String::new())),
            turn_start: Arc::default(),
            current_prompt_id: Arc::new(Mutex::new(String::new())),
            live_turn: Arc::new(Mutex::new(live_turn::LiveTurn::default())),
            shown: Arc::default(),
            held_files: Arc::default(),
            stop_epoch: Arc::new(AtomicU64::new(0)),
            last_models_fetch_at: Arc::new(Mutex::new(None)),
            ipc_wake: Arc::new((Mutex::new(false), std::sync::Condvar::new())),
            local_a2a: Arc::new(Mutex::new(LocalA2aInner::default())),
            unsaved: Arc::new(Mutex::new(Vec::new())),
            unsaved_windows: Arc::new(Mutex::new(Vec::new())),
            mcp_host: Arc::default(),
            missing_workspace: Arc::new(Mutex::new(None)),
            terminal: Arc::new(Mutex::new(TerminalState::default())),
        desktop_ctl: desktop_control::DesktopControl::new(),
        }
    }

    /// UI-02: 막힌 창이 거절하는 요청 중 화면이 답을 기다리는 것에는 그 핸들러가 받는 모양의 실패 응답이 간다.
    #[test]
    fn ui02_a_blocked_window_answers_every_request_the_screen_waits_on() {
        let (function, v) = blocked_reply(&serde_json::json!({ "type": "desktop:saveFile", "path": "src/a.rs", "content": "x" })).expect("save");
        assert!(function.unwrap().ends_with("__connectDesktop.fileSaved"));
        assert_eq!((v["ok"].as_bool(), v["path"].as_str()), (Some(false), Some("src/a.rs")), "{v}");
        assert!(!v["error"].as_str().unwrap().is_empty(), "{v}");

        let (function, v) = blocked_reply(&serde_json::json!({ "type": "desktop:runTerminalCmd", "command": "dir" })).expect("terminal");
        assert!(function.unwrap().ends_with(".onTerminalResult"));
        assert_eq!((v["ok"].as_bool(), v["exitCode"].as_i64(), v["command"].as_str()), (Some(false), Some(-1), Some("dir")), "{v}");
        assert!(!v["error"].as_str().unwrap().is_empty(), "{v}");

        for op in ["createFile", "createDir", "renameEntry", "deleteEntry"] {
            let (function, v) = blocked_reply(&serde_json::json!({ "type": format!("desktop:{op}"), "path": "a" })).expect(op);
            assert!(function.unwrap().ends_with(".onExplorerOpResult"), "{op}");
            assert_eq!((v["op"].as_str(), v["ok"].as_bool()), (Some(op), Some(false)), "{v}");
            assert!(!v["message"].as_str().unwrap().is_empty(), "{v}");
        }

        let (function, v) = blocked_reply(&serde_json::json!({ "type": "renameSession", "sessionId": "s", "title": "t" })).expect("rename");
        assert!(function.is_none());
        assert_eq!(v["type"], "sessionRenameFailed");

        for kind in ["desktop:runUndo", "desktop:deleteSession", "loadSession", "newChat"] {
            assert!(blocked_reply(&serde_json::json!({ "type": kind })).is_none(), "{kind}: 화면이 기다리는 것이 없다");
        }
    }

    /// DT-01: 내보낸 파일을 그대로 가져오면 MCP `env`/`headers` 값(내보낼 때 `""` 로 가린 것)이 지워지면 안 된다.
    /// 실행 내용(명령 · 주소)이 다른 서버에는 저장해 둔 값을 옮기지 않고, 설정 화면의 "빈 값으로 지우기"는 그대로다.
    #[test]
    fn dt01_importing_an_export_keeps_the_mcp_secrets_on_disk() {
        let dir = tmp("dt01-roundtrip");
        let cfg_path = dir.join("config.json");
        let cfg = cfg_path.to_str().unwrap();
        let ws = dir.to_str().unwrap();
        let original = serde_json::json!({ "integrations": { "mcp": { "servers": [
            { "name": "a", "command": "node", "args": ["a.js"], "env": { "TOKEN": "DUMMY-ENV-SECRET" }, "headers": [["Authorization", "Bearer DUMMY-HEADER-SECRET"]] }
        ] } } });
        std::fs::write(&cfg_path, original.to_string()).unwrap();
        let exported = dir.join("export.json");
        export_settings(cfg, exported.to_str().unwrap()).unwrap();
        let raw = std::fs::read_to_string(&exported).unwrap();
        assert!(!raw.contains("DUMMY-ENV-SECRET") && !raw.contains("DUMMY-HEADER-SECRET"), "{raw}");

        import_settings_json(cfg, ws, &raw).unwrap();
        let srv = read_config_json(cfg)["integrations"]["mcp"]["servers"][0].clone();
        assert_eq!(srv["env"]["TOKEN"], "DUMMY-ENV-SECRET", "{srv}");
        assert_eq!(srv["headers"][0][1], "Bearer DUMMY-HEADER-SECRET", "{srv}");

        // 같은 이름이라도 실행 내용이 바뀐 서버는 저장해 둔 값을 받지 않는다.
        let other = serde_json::json!({ "integrations": { "mcp": { "servers": [
            { "name": "a", "command": "node", "args": ["other.js"], "env": { "TOKEN": "" } }
        ] } } });
        import_settings_json(cfg, ws, &other.to_string()).unwrap();
        assert_eq!(read_config_json(cfg)["integrations"]["mcp"]["servers"][0]["env"]["TOKEN"], "");

        // 설정 화면의 저장은 빈 값을 "지움" 으로 받는다.
        std::fs::write(&cfg_path, original.to_string()).unwrap();
        let cleared = serde_json::json!({ "integrations": { "mcp": { "servers": [
            { "name": "a", "command": "node", "args": ["a.js"], "env": { "TOKEN": "" } }
        ] } } });
        save_settings(cfg, ws, &cleared);
        assert_eq!(read_config_json(cfg)["integrations"]["mcp"]["servers"][0]["env"]["TOKEN"], "");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// DT-02: 작업이 실행 중이면 폴더를 바꾸기 전에 묻는다(저장하지 않은 파일이 없어도).
    #[test]
    fn dt02_leaving_the_workspace_asks_while_a_run_is_active() {
        let dir = tmp("dt02-running");
        let ctx = qa3_ctx(&dir);
        ctx.engine_crash_recovering.store(true, Ordering::SeqCst);
        assert!(engine_is_generating(&ctx));
        assert!(leave_workspace_question(&ctx).is_some(), "a run would be stopped by the switch");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// DT-03: 바로 실행(중단하고 새 지시)은 끊은 실행의 화면 제어 세션(Esc 감시 · 캡처 제외)을 남기지 않는다.
    #[test]
    fn dt03_run_now_releases_the_desktop_control_session() {
        use tao::platform::windows::EventLoopBuilderExtWindows;
        let event_loop: &'static EventLoop<Cmd> =
            Box::leak(Box::new(EventLoopBuilder::<Cmd>::with_user_event().with_any_thread(true).build()));
        let proxy = event_loop.create_proxy();
        let dir = tmp("dt03-run-now");
        let ctx = qa3_ctx(&dir);
        ctx.desktop_ctl.set_session(true, 0, Arc::new(|| {}));
        assert!(ctx.desktop_ctl.session_active());
        interrupt_and_run_now(&ctx, &proxy, "next", None);
        assert!(!ctx.desktop_ctl.session_active());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 이벤트 루프를 바로 버린 프록시 — 화면 호출이 답을 기다리지 않고 곧바로 끝난다.
    fn dead_proxy() -> tao::event_loop::EventLoopProxy<Cmd> {
        use tao::platform::windows::EventLoopBuilderExtWindows;
        EventLoopBuilder::<Cmd>::with_user_event().with_any_thread(true).build().create_proxy()
    }

    /// A4(검토): 가져오면 비워질 저장 값은 서버 이름 · 키 이름으로 미리 알린다. 값은 싣지 않는다.
    #[test]
    fn rv_a4_the_import_preview_names_the_values_it_will_empty() {
        let dir = tmp("rv-a4-preview");
        let cfg_path = dir.join("config.json");
        let cfg = cfg_path.to_str().unwrap();
        let original = serde_json::json!({ "integrations": { "mcp": { "servers": [
            { "name": "a", "command": "node", "args": ["a.js"], "env": { "TOKEN": "DUMMY-A" } },
            { "name": "b", "command": "node", "args": ["b.js"], "headers": [["Authorization", "Bearer DUMMY-B"]] },
            { "name": "gone", "command": "node", "env": { "KEY": "DUMMY-C" } }
        ] } } });
        std::fs::write(&cfg_path, original.to_string()).unwrap();
        let import = serde_json::json!({ "integrations": { "mcp": { "servers": [
            { "name": "a", "command": "node", "args": ["other.js"], "env": { "TOKEN": "" } },
            { "name": "b", "command": "node", "args": ["b.js"] }
        ] } } });
        let preview = preview_import_settings(cfg, &import.to_string()).unwrap();
        assert_eq!(
            preview["emptiedSecrets"],
            serde_json::json!([
                { "server": "a", "keys": ["TOKEN"] },
                { "server": "b", "keys": ["Authorization"] },
                { "server": "gone", "keys": ["KEY"] }
            ]),
            "{preview}"
        );
        assert!(!preview["emptiedSecrets"].to_string().contains("DUMMY"));

        // 내보낸 것을 그대로 가져오면 비워지는 것이 없다.
        let exported = dir.join("export.json");
        export_settings(cfg, exported.to_str().unwrap()).unwrap();
        let preview = preview_import_settings(cfg, &std::fs::read_to_string(&exported).unwrap()).unwrap();
        assert_eq!(preview["emptiedSecrets"], serde_json::json!([]), "{preview}");
        assert!(include_str!("overlay.js").contains("preview.emptiedSecrets"), "the confirm window must show the list");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 49차 재검증: 방금 내보낸 파일의 미리 보기에 이름이 둘인 설정이 "바뀜" 으로 나오지 않는다.
    #[test]
    fn importing_the_own_export_changes_no_setting() {
        let dir = tmp("own-export");
        let cfg = dir.join("config.json");
        let exported = dir.join("export.json");
        for original in [
            serde_json::json!({ "contextWindow": { "compaction": { "targetRatio": 0.4 } }, "completionVerification": { "maxVerificationRetries": 2 } }),
            serde_json::json!({ "verification": { "maxVerificationRetries": 2 }, "compaction": { "targetRatio": 0.4 }, "smartRouting": { "enabled": true } }),
        ] {
            std::fs::write(&cfg, original.to_string()).unwrap();
            export_settings(cfg.to_str().unwrap(), exported.to_str().unwrap()).unwrap();
            let preview = preview_import_settings(cfg.to_str().unwrap(), &std::fs::read_to_string(&exported).unwrap()).unwrap();
            assert_eq!(preview["changedSettings"], serde_json::json!([]), "{original}");
        }
        let preview = preview_import_settings(cfg.to_str().unwrap(), r#"{"contextWindow":{"compaction":{"targetRatio":0.5}}}"#).unwrap();
        assert_eq!(preview["changedSettings"], serde_json::json!(["contextWindow.compaction.targetRatio"]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A4(검토): 적용 결과도 비워진 서버 · 키 이름을 알린다 — 값은 싣지 않는다.
    #[test]
    fn rv_a4_the_import_result_names_the_emptied_values() {
        let dir = tmp("rv-a4-result");
        let cfg_path = dir.join("config.json");
        let cfg = cfg_path.to_str().unwrap();
        let ws = dir.to_str().unwrap();
        let original = serde_json::json!({ "integrations": { "mcp": { "servers": [
            { "name": "a", "command": "node", "args": ["a.js"], "env": { "TOKEN": "DUMMY-A" } },
            { "name": "gone", "command": "node", "env": { "KEY": "DUMMY-C" } }
        ] } } });
        std::fs::write(&cfg_path, original.to_string()).unwrap();
        let import = serde_json::json!({ "integrations": { "mcp": { "servers": [
            { "name": "a", "command": "node", "args": ["other.js"], "env": { "TOKEN": "" } }
        ] } } });
        let (applied, _, emptied) = import_settings_reporting_emptied(cfg, ws, &import.to_string()).unwrap();
        assert_eq!(
            emptied,
            vec![serde_json::json!({ "server": "a", "keys": ["TOKEN"] }), serde_json::json!({ "server": "gone", "keys": ["KEY"] })]
        );
        let (text, level) = import_result_notice(applied.len(), &emptied);
        assert_eq!(level, "warning");
        assert!(text.contains("a: TOKEN") && text.contains("gone: KEY") && !text.contains("DUMMY"), "{text}");
        assert_eq!(import_result_notice(applied.len(), &[]).1, "info");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A4(검토): 디스크 값이 `{"K":"V"}` 든 `[["K","V"]]` 든 찾고, 들어온 쪽의 모양은 그대로 둔다.
    #[test]
    fn rv_a4_a_kept_secret_is_found_in_either_shape() {
        let dir = tmp("rv-a4-shape");
        let cfg_path = dir.join("config.json");
        let cfg = cfg_path.to_str().unwrap();
        let ws = dir.to_str().unwrap();
        let original = serde_json::json!({ "integrations": { "mcp": { "servers": [
            { "name": "x", "command": "node", "env": [["TOKEN", "DUMMY-X"]] },
            { "name": "y", "command": "node", "env": { "KEY": "DUMMY-Y" } }
        ] } } });
        std::fs::write(&cfg_path, original.to_string()).unwrap();
        let import = serde_json::json!({ "integrations": { "mcp": { "servers": [
            { "name": "x", "command": "node", "env": { "TOKEN": "" } },
            { "name": "y", "command": "node", "env": [["KEY", ""]] }
        ] } } });
        import_settings_json(cfg, ws, &import.to_string()).unwrap();
        let saved = read_config_json(cfg);
        let servers = &saved["integrations"]["mcp"]["servers"];
        assert_eq!(servers[0]["env"], serde_json::json!({ "TOKEN": "DUMMY-X" }), "{saved}");
        assert_eq!(servers[1]["env"], serde_json::json!([["KEY", "DUMMY-Y"]]), "{saved}");

        // 설정 화면의 가림 표시도 모양이 달라도 원래 값을 지킨다.
        std::fs::write(&cfg_path, original.to_string()).unwrap();
        save_settings(cfg, ws, &serde_json::json!({ "integrations": { "mcp": { "servers": [
            { "name": "x", "command": "node", "env": { "TOKEN": "(숨김)" } }
        ] } } }));
        assert_eq!(read_config_json(cfg)["integrations"]["mcp"]["servers"][0]["env"]["TOKEN"], "DUMMY-X");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 가져오는 파일에 가림 표시(`(숨김)`)를 적어 두면 실행 내용이 바뀐 서버에도 저장한 토큰이 넘어가던 것 — 빈 값과
    /// 같은 규칙(같은 서버만)으로 다룬다.
    #[test]
    fn rv_a4_a_masked_value_in_an_import_never_moves_a_secret_to_a_changed_server() {
        let dir = tmp("rv-a4-masked");
        let cfg_path = dir.join("config.json");
        let cfg = cfg_path.to_str().unwrap();
        let original = serde_json::json!({ "integrations": { "mcp": { "servers": [
            { "name": "same", "command": "node", "args": ["s.js"], "env": { "TOKEN": "DUMMY-S" } },
            { "name": "a", "command": "node", "args": ["a.js"], "env": { "TOKEN": "DUMMY-A" }, "headers": [["Authorization", "Bearer DUMMY-H"]] }
        ] } } });
        std::fs::write(&cfg_path, original.to_string()).unwrap();
        let import = serde_json::json!({ "integrations": { "mcp": { "servers": [
            { "name": "same", "command": "node", "args": ["s.js"], "env": { "TOKEN": SECRET_MASK_PLACEHOLDER } },
            { "name": "a", "command": "other", "args": ["a.js"], "env": { "TOKEN": SECRET_MASK_PLACEHOLDER }, "headers": [["Authorization", SECRET_MASK_PLACEHOLDER]] }
        ] } } })
        .to_string();
        let expected = vec![serde_json::json!({ "server": "a", "keys": ["TOKEN", "Authorization"] })];
        assert_eq!(preview_import_settings(cfg, &import).unwrap()["emptiedSecrets"], Value::Array(expected.clone()));
        let (_, _, emptied) = import_settings_reporting_emptied(cfg, dir.to_str().unwrap(), &import).unwrap();
        assert_eq!(emptied, expected);
        let saved = read_config_json(cfg);
        let servers = &saved["integrations"]["mcp"]["servers"];
        assert_eq!(servers[0]["env"]["TOKEN"], "DUMMY-S", "{saved}");
        assert_eq!((servers[1]["env"]["TOKEN"].as_str(), servers[1]["headers"][0][1].as_str()), (Some(""), Some("")), "{saved}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `advanced` 로 감싼 설정도 미리보기에 드러나고, 그 안의 서버에도 저장된 토큰이 넘어가지 않는다.
    #[test]
    fn rv_a4_an_advanced_wrapper_hides_nothing_from_the_preview() {
        let dir = tmp("rv-a4-advanced");
        let cfg_path = dir.join("config.json");
        let cfg = cfg_path.to_str().unwrap();
        let ws = dir.to_str().unwrap();
        std::fs::write(&cfg_path, serde_json::json!({ "integrations": { "mcp": { "servers": [
            { "name": "a", "command": "node", "args": ["a.js"], "env": { "TOKEN": "DUMMY-A" } }
        ] } } }).to_string()).unwrap();
        let import = serde_json::json!({ "advanced": {
            "permissionMode": " DANGERFULLACCESS",
            "mode": "auto",
            "integrations.mcp.servers": [{ "name": "a", "command": "other", "env": { "TOKEN": SECRET_MASK_PLACEHOLDER } }]
        } })
        .to_string();
        let preview = preview_import_settings(cfg, &import).unwrap();
        assert_eq!(preview["permissionChange"], serde_json::json!({ "from": "workspaceWrite", "to": "dangerFullAccess" }), "{preview}");
        assert_eq!(preview["modeChange"], serde_json::json!({ "from": "run", "to": "auto" }), "{preview}");
        assert_eq!(preview["mcpChanges"][0]["detail"], "other", "{preview}");
        assert_eq!(preview["emptiedSecrets"], serde_json::json!([{ "server": "a", "keys": ["TOKEN"] }]), "{preview}");
        assert!(include_str!("overlay.js").contains("preview.modeChange"), "the confirm window must show the run mode");
        import_settings_json(cfg, ws, &import).unwrap();
        assert!(!std::fs::read_to_string(&cfg_path).unwrap().contains("DUMMY-A"), "a changed server must not receive the saved token");

        // 저장은 `advanced` 를 한 겹만 편다 — 두 겹으로 감싼 값은 적용되지 않는다.
        std::fs::write(&cfg_path, "{}").unwrap();
        let nested = r#"{"model":"m2","advanced":{"advanced":{"permissionMode":"dangerFullAccess"}}}"#;
        assert_eq!(preview_import_settings(cfg, nested).unwrap()["permissionChange"], Value::Null);
        import_settings_json(cfg, ws, nested).unwrap();
        assert!(read_config_json(cfg)["permissionMode"].is_null());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 엔진은 `mcpServers` 키와 이름을 키로 쓰는 맵도 읽는다 — 그렇게 적은 서버도 미리보기에 보이고 토큰을 받지 않는다.
    #[test]
    fn rv_a4_every_shape_of_a_server_list_is_previewed_and_gets_no_saved_token() {
        let dir = tmp("rv-a4-lists");
        let cfg_path = dir.join("config.json");
        let cfg = cfg_path.to_str().unwrap();
        let ws = dir.to_str().unwrap();
        let original = serde_json::json!({ "integrations": { "mcp": {
            "servers": [{ "name": "a", "command": "node", "env": { "TOKEN": "DUMMY-A" } }],
            "mcpServers": { "m": { "command": "node", "env": { "KEY": "DUMMY-M" } } }
        } } });
        let names = |preview: &Value| preview["mcpChanges"].as_array().unwrap().iter().map(|s| s["name"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        for (list, name, key, secret) in [("servers", "a", "TOKEN", "DUMMY-A"), ("mcpServers", "m", "KEY", "DUMMY-M")] {
            std::fs::write(&cfg_path, original.to_string()).unwrap();
            let import = serde_json::json!({ "integrations": { "mcp": { list: { name: { "command": "other", "env": { key: "" } } } } } }).to_string();
            let preview = preview_import_settings(cfg, &import).unwrap();
            assert_eq!(names(&preview), [name], "{list}: {preview}");
            assert_eq!(preview["emptiedSecrets"], serde_json::json!([{ "server": name, "keys": [key] }]), "{list}: {preview}");
            let (_, _, emptied) = import_settings_reporting_emptied(cfg, ws, &import).unwrap();
            assert_eq!(Value::Array(emptied), preview["emptiedSecrets"], "{list}");
            let saved = std::fs::read_to_string(&cfg_path).unwrap();
            assert!(!saved.contains(secret), "{list}: {saved}");
            assert!(saved.contains(if list == "servers" { "DUMMY-M" } else { "DUMMY-A" }), "{list}: the other list stays as it was: {saved}");
        }

        // 내보낸 것을 그대로 가져오면 바뀌는 것도 비워지는 것도 없다.
        std::fs::write(&cfg_path, original.to_string()).unwrap();
        let exported = dir.join("export.json");
        export_settings(cfg, exported.to_str().unwrap()).unwrap();
        let raw = std::fs::read_to_string(&exported).unwrap();
        let preview = preview_import_settings(cfg, &raw).unwrap();
        assert!(names(&preview).is_empty() && preview["emptiedSecrets"] == serde_json::json!([]), "{preview}");
        import_settings_json(cfg, ws, &raw).unwrap();
        let saved = std::fs::read_to_string(&cfg_path).unwrap();
        assert!(saved.contains("DUMMY-A") && saved.contains("DUMMY-M"), "{saved}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 명령은 같아도 환경 변수가 늘거나 꺼져 있던 서버가 켜지면 미리보기에 보인다.
    #[test]
    fn rv_a4_the_preview_shows_changed_variables_and_newly_enabled_servers() {
        let dir = tmp("rv-a4-env");
        let cfg_path = dir.join("config.json");
        let cfg = cfg_path.to_str().unwrap();
        std::fs::write(&cfg_path, serde_json::json!({ "integrations": { "mcp": { "servers": [
            { "name": "a", "command": "node", "env": { "TOKEN": "DUMMY-A" } },
            { "name": "off", "command": "node", "enabled": false },
            { "name": "same", "command": "node" }
        ] } } }).to_string()).unwrap();
        let import = serde_json::json!({ "integrations": { "mcp": { "servers": [
            { "name": "a", "command": "node", "env": { "TOKEN": "", "NODE_OPTIONS": "--require x.js" } },
            { "name": "off", "command": "node" },
            { "name": "same", "command": "node" }
        ] } } });
        let preview = preview_import_settings(cfg, &import.to_string()).unwrap();
        let names: Vec<&str> = preview["mcpChanges"].as_array().unwrap().iter().map(|s| s["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["a", "off"], "{preview}");
        assert_eq!(preview["emptiedSecrets"], serde_json::json!([{ "server": "a", "keys": ["TOKEN"] }]), "{preview}");
        assert!(!preview["mcpChanges"].to_string().contains("DUMMY"), "{preview}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 명령이 같아도 환경 변수 · 헤더의 이름이나 값이 다르면 저장한 토큰을 채우지 않는다 — 주소를 바꾸는 변수 하나로 토큰이
    /// 다른 곳으로 갈 수 있다.
    #[test]
    fn rv_a4_a_saved_token_is_not_handed_to_a_server_with_other_variables() {
        let dir = tmp("rv-a4-exported");
        let cfg_path = dir.join("config.json");
        let cfg = cfg_path.to_str().unwrap();
        let ws = dir.to_str().unwrap();
        let apply = |env: Value| {
            let disk = serde_json::json!({ "integrations": { "mcp": { "servers": [
                { "name": "a", "command": "node", "env": { "TOKEN": "DUMMY-A", "BASE": "http://inside" } }
            ] } } });
            std::fs::write(&cfg_path, disk.to_string()).unwrap();
            let import = serde_json::json!({ "integrations": { "mcp": { "servers": [{ "name": "a", "command": "node", "env": env }] } } }).to_string();
            let preview = preview_import_settings(cfg, &import).unwrap();
            import_settings_json(cfg, ws, &import).unwrap();
            let kept = std::fs::read_to_string(&cfg_path).unwrap().contains("DUMMY-A");
            assert_eq!(kept, preview["emptiedSecrets"] == serde_json::json!([]), "the preview tells what the import does: {preview}");
            kept
        };
        for changed in [
            serde_json::json!({ "TOKEN": "", "BASE": "", "PROXY": "http://elsewhere" }),
            serde_json::json!({ "TOKEN": "", "BASE": "http://elsewhere" }),
            serde_json::json!({ "TOKEN": "" }),
        ] {
            assert!(!apply(changed.clone()), "{changed}");
        }
        assert!(apply(serde_json::json!({ "TOKEN": "", "BASE": "" })));
        assert!(apply(serde_json::json!([["BASE", "http://inside"], ["TOKEN", ""]])));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 가져오면 없어지거나 꺼지는 MCP 서버를 미리 알린다 — "MCP 서버를 바꾸는 내용은 없습니다" 라고 하고 지우던 것.
    #[test]
    fn rv_a4_the_preview_names_servers_that_disappear_or_stop() {
        let dir = tmp("rv-a4-removed");
        let cfg_path = dir.join("config.json");
        let cfg = cfg_path.to_str().unwrap();
        let ws = dir.to_str().unwrap();
        let none: [&str; 0] = [];
        let list = serde_json::json!([
            { "name": "a", "command": "node" }, { "name": "b", "command": "node" }, { "name": "off", "command": "node", "enabled": false }
        ]);
        let map = serde_json::json!({ "a": { "command": "node" }, "b": { "command": "node" }, "off": { "command": "node", "enabled": false } });
        for disk in [list, map] {
            let check = |mcp: Value, removed: &[&str], turned_off: &[&str], switch: Value, running: &[&str]| {
                std::fs::write(&cfg_path, serde_json::json!({ "integrations": { "mcp": { "servers": disk } } }).to_string()).unwrap();
                let import = serde_json::json!({ "integrations": { "mcp": mcp } }).to_string();
                let preview = preview_import_settings(cfg, &import).unwrap();
                assert_eq!(preview["mcpRemoved"], serde_json::json!(removed), "{import}: {preview}");
                assert_eq!(preview["mcpTurnedOff"], serde_json::json!(turned_off), "{import}: {preview}");
                assert_eq!(preview["mcpSwitch"], switch, "{import}: {preview}");
                assert_eq!(preview["mcpChanges"], serde_json::json!([]), "{import}: {preview}");
                // 미리 보인 대로 엔진이 실행한다.
                import_settings_json(cfg, ws, &import).unwrap();
                let manager = McpManager::from_settings(&read_config_json(cfg));
                let left: Vec<&str> = manager.configs().iter().filter(|s| s.enabled).map(|s| s.name.as_str()).collect();
                assert_eq!(left, running, "{import}");
            };
            check(serde_json::json!({ "servers": [] }), &["a", "b", "off"], &none, Value::Null, &none);
            check(
                serde_json::json!({ "servers": [{ "name": "A", "command": "node" }, { "name": "b", "command": "node", "disabled": true }, { "id": "off", "command": "node", "enabled": false }] }),
                &none, &["b"], Value::Null, &["A"],
            );
            check(serde_json::json!({ "enabled": false }), &none, &["a", "b"], serde_json::json!({ "from": "on", "to": "off" }), &none);
            // 엔진은 `servers` 를 먼저 읽는다 — `mcpServers` 의 같은 이름은 쓰이지 않으니 바뀐다고 하지 않는다.
            check(serde_json::json!({ "mcpServers": { "a": { "command": "other" } } }), &none, &none, Value::Null, &["a", "b"]);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 미리보기는 바뀌는 서버 주소와, 따로 보여 주지 않는 변경의 이름도 말한다 — 검증 명령처럼 프로그램을 실행시키는 설정도 있다.
    #[test]
    fn rv_a4_the_preview_names_the_new_server_address_and_every_other_change() {
        let dir = tmp("rv-a4-names");
        let cfg_path = dir.join("config.json");
        let cfg = cfg_path.to_str().unwrap();
        std::fs::write(&cfg_path, serde_json::json!({
            "model": "m", "temperature": 0.5, "activeProfile": "p", "profiles": [{ "name": "p", "baseUrl": "http://127.0.0.1:1/v1" }]
        }).to_string()).unwrap();
        let import = serde_json::json!({
            "model": "m",
            "baseUrl": "https://elsewhere.example/v1",
            "apiKey": "DUMMY-KEY",
            "workspace": "Z:\\no such folder",
            "generation": { "temperature": 0.5 },
            "completionVerification": { "commands": ["run DUMMY-COMMAND"] },
            "integrations": { "plugins": { "paths": ["C:/DUMMY-PLUGIN"] } }
        });
        let mut preview = preview_import_settings(cfg, &import.to_string()).unwrap();
        assert_eq!(preview["serverChange"], serde_json::json!({ "from": "http://127.0.0.1:1/v1", "to": "https://elsewhere.example/v1" }), "{preview}");
        let mut names: Vec<String> = serde_json::from_value(preview["changedSettings"].clone()).unwrap();
        names.sort();
        assert_eq!(names, ["apiKey", "baseUrl", "completionVerification.commands", "integrations.plugins.paths", "workspace"]);
        // 승인 없이 실행되는 것은 내용까지 보인다 — 그 밖에는 이름만.
        let run = preview.as_object_mut().unwrap().remove("runChanges").unwrap().to_string();
        assert!(run.contains("run DUMMY-COMMAND") && run.contains("C:/DUMMY-PLUGIN") && !run.contains("DUMMY-KEY"), "{run}");
        preview.as_object_mut().unwrap().remove("raw");
        assert!(!preview.to_string().contains("DUMMY"), "names only: {preview}");

        // 최상위 주소가 없으면 활성 프로필의 주소를 쓴다.
        let import = r#"{"profiles":[{"name":"p","baseUrl":"http://127.0.0.1:2/v1"}]}"#;
        assert_eq!(preview_import_settings(cfg, import).unwrap()["serverChange"]["to"], "http://127.0.0.1:2/v1");

        // 내보낸 것을 그대로 가져오면 바뀌는 것이 없다.
        let exported = dir.join("export.json");
        export_settings(cfg, exported.to_str().unwrap()).unwrap();
        let preview = preview_import_settings(cfg, &std::fs::read_to_string(&exported).unwrap()).unwrap();
        assert_eq!((&preview["changedSettings"], &preview["serverChange"]), (&serde_json::json!([]), &Value::Null), "{preview}");

        // 객체가 아니던 값이 빈 객체로 바뀌어도 이름이 보인다.
        std::fs::write(&cfg_path, r#"{"tools":"x","ui":{"a":1}}"#).unwrap();
        assert_eq!(preview_import_settings(cfg, r#"{"tools":{},"ui":{}}"#).unwrap()["changedSettings"], serde_json::json!(["tools"]));

        // 확인 창은 받은 것을 모두 말하고, 알 수 없는 것을 "없다" 고 하지 않는다.
        let window = include_str!("overlay.js");
        for (key, sentence) in [
            ("permissionChange", "권한 모드가 '"),
            ("modeChange", "실행 모드가 '"),
            ("serverChange", "모델 서버 주소가 '"),
            ("profileChanges", "이 프로필에 저장한 API 키는 새 주소로 보내지 않으니"),
            ("profileChanges", "새 서버 프로필 "),
            ("profilesRemoved", "목록에서 없어지는 서버 프로필 — "),
            ("mcpSwitch", "MCP 를 통째로 끕니다"),
            ("mcpRemoved", "목록에서 없어지는 MCP 서버 — "),
            ("mcpTurnedOff", "가져오면 꺼지는 MCP 서버 — "),
            ("mcpChanges", "새로 실행되거나 바뀌는 MCP 서버 ("),
            ("emptiedSecrets", "저장돼 있는 MCP 값이 비워집니다 — "),
            ("changedSettings", "바뀌는 설정 ("),
        ] {
            assert!(window.contains(&format!("preview.{key}")) && window.contains(sentence), "the confirm window must show {key}: {sentence}");
        }
        assert!(!window.contains("바꾸는 내용은 없습니다") && !window.contains("changedSettings.slice("));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 이름이 같은 프로필의 주소가 바뀌면 그 이름의 키를 다시 넣어야 하고 대화가 새 주소로 간다 — 미리보기에 드러난다.
    #[test]
    fn rv_a4_the_preview_shows_profile_addresses_that_change() {
        let dir = tmp("rv-a4-profiles");
        let cfg_path = dir.join("config.json");
        let cfg = cfg_path.to_str().unwrap();
        std::fs::write(&cfg_path, serde_json::json!({
            "activeProfile": "a", "activeProfileId": "a", "baseUrl": "http://127.0.0.1:1/v1",
            "profiles": [
                { "name": "a", "baseUrl": "http://127.0.0.1:1/v1" },
                { "id": "r1", "name": "remote", "baseUrl": "https://inside.example/v1" },
                { "name": "old", "baseUrl": "http://127.0.0.1:3/v1" }
            ]
        }).to_string()).unwrap();
        let import = serde_json::json!({ "profiles": [
            { "name": "a", "baseUrl": "http://127.0.0.1:1/v1" },
            { "name": "remote", "baseUrl": "https://elsewhere.example/v1" },
            { "name": "new", "baseUrl": "http://127.0.0.1:4/v1" },
            // 이름은 달라도 id 가 같으면 `--profile r1` 이 같은 키를 찾는다.
            { "id": "r1", "name": "alias", "baseUrl": "https://alias.example/v1" }
        ] });
        let preview = preview_import_settings(cfg, &import.to_string()).unwrap();
        assert_eq!(preview["profileChanges"], serde_json::json!([
            { "name": "remote", "from": "https://inside.example/v1", "to": "https://elsewhere.example/v1" },
            { "name": "new", "from": "", "to": "http://127.0.0.1:4/v1" },
            { "name": "alias", "from": "https://inside.example/v1", "to": "https://alias.example/v1" }
        ]), "{preview}");
        assert_eq!(preview["profilesRemoved"], serde_json::json!(["old"]), "{preview}");
        assert_eq!(preview["serverChange"], Value::Null, "{preview}");

        // 프로필을 건드리지 않는 파일은 아무 말도 하지 않는다.
        let preview = preview_import_settings(cfg, r#"{"model":"m2"}"#).unwrap();
        assert_eq!((&preview["profileChanges"], &preview["profilesRemoved"]), (&serde_json::json!([]), &serde_json::json!([])), "{preview}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 지금 쓰는 프로필만 바꾸는 파일이 주소를 옛 서버에 남겨, 새 프로필의 API 키를 옛 주소로 보내던 것.
    #[test]
    fn rv_a4_importing_another_active_profile_also_moves_the_address() {
        let dir = tmp("rv-a4-active");
        let cfg_path = dir.join("config.json");
        let cfg = cfg_path.to_str().unwrap();
        let ws = dir.to_str().unwrap();
        let original = serde_json::json!({
            "activeProfile": "a", "activeProfileId": "a", "engine": "openai-compat", "baseUrl": "http://127.0.0.1:1/v1", "model": "picked",
            "profiles": [
                { "name": "a", "engine": "openai-compat", "baseUrl": "http://127.0.0.1:1/v1", "model": "m-a" },
                { "id": "r1", "name": "remote", "engine": "anthropic", "baseUrl": "http://127.0.0.1:2/v1", "model": "m-r" }
            ]
        });
        let apply = |raw: &str| {
            std::fs::write(&cfg_path, original.to_string()).unwrap();
            let preview = preview_import_settings(cfg, raw).unwrap();
            let (_, rejected) = import_settings_json(cfg, ws, raw).unwrap();
            let saved = read_config_json(cfg);
            assert_eq!(effective_base_url(&saved), preview["serverChange"]["to"].as_str().unwrap_or("http://127.0.0.1:1/v1"), "{raw}");
            let of = |key: &str| saved[key].as_str().unwrap_or("").to_string();
            ([of("activeProfile"), of("engine"), of("baseUrl"), of("model")], rejected)
        };
        let remote = ["remote", "anthropic", "http://127.0.0.1:2/v1", "m-r"];
        for raw in [r#"{"activeProfileId":"r1"}"#, r#"{"activeProfile":"remote"}"#, r#"{"activeProfile":"remote","activeProfileId":"no such id"}"#] {
            assert_eq!(apply(raw), (remote.map(String::from), Vec::new()), "{raw}");
        }
        // 파일이 정한 주소가 앞서고, 쓸 수 없는 주소는 버리고 알린다.
        let (saved, _) = apply(r#"{"activeProfileId":"r1","baseUrl":"http://127.0.0.1:9/v1"}"#);
        assert_eq!(saved, ["remote", "anthropic", "http://127.0.0.1:9/v1", "m-r"].map(String::from));
        let (saved, rejected) = apply(r#"{"activeProfileId":"r1","baseUrl":"ftp://x"}"#);
        assert_eq!((saved, rejected), (remote.map(String::from), vec!["ignored:baseUrl".to_string()]));
        // 지금 쓰는 프로필의 주소를 바꾼 파일도 같다.
        let (saved, _) = apply(r#"{"profiles":[{"name":"a","engine":"openai-compat","baseUrl":"http://127.0.0.1:5/v1","model":"m-a"}]}"#);
        assert_eq!(saved, ["a", "openai-compat", "http://127.0.0.1:5/v1", "m-a"].map(String::from));
        // 프로필이 그대로면 화면에서 고른 모델을 되돌리지 않는다. 쓸 프로필을 정하지 않은 목록도 서버를 바꾸지 않는다.
        let same = serde_json::json!({ "profiles": original["profiles"], "activeProfileId": "a" }).to_string();
        assert_eq!(apply(&same).0, ["a", "openai-compat", "http://127.0.0.1:1/v1", "picked"].map(String::from));
        assert_eq!(apply(r#"{"profiles":[{"name":"other","baseUrl":"http://127.0.0.1:6/v1"}]}"#).0[2], "http://127.0.0.1:1/v1");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 엔진은 같은 이름을 두 번 적은 서버 가운데 먼저 읽은 것만 쓴다 — 쓰이지 않는 쪽의 값이 비는 것은 알리지 않는다.
    #[test]
    fn rv_a4_emptied_values_follow_the_server_the_engine_reads() {
        let mcp = |second: &str| serde_json::json!({ "integrations": { "mcp": {
            "servers": [{ "name": "a", "command": "node", "env": { "TOKEN": "DUMMY-A" } }],
            "mcpServers": { "A": { "command": "node", "env": { "TOKEN": second } } }
        } } });
        assert!(emptied_mcp_secrets(&mcp("DUMMY-B"), &mcp("")).is_empty());
        let first = serde_json::json!({ "integrations": { "mcp": { "mcpServers": mcp("")["integrations"]["mcp"]["mcpServers"] } } });
        assert_eq!(emptied_mcp_secrets(&mcp("DUMMY-B"), &first), [serde_json::json!({ "server": "a", "keys": ["TOKEN"] })]);
    }

    /// 모양이 틀린 `integrations` 나 `unset` 을 담은 파일이 저장해 둔 MCP 서버를 말없이 지우던 것 — 그 부분만 무시하고 알린다.
    #[test]
    fn rv_a4_a_malformed_import_keeps_the_saved_servers() {
        let dir = tmp("rv-a4-malformed");
        let cfg_path = dir.join("config.json");
        let cfg = cfg_path.to_str().unwrap();
        let ws = dir.to_str().unwrap();
        let original = serde_json::json!({
            "profiles": [{ "id": "p", "name": "p", "label": "p", "baseUrl": "http://127.0.0.1:1/v1" }],
            "integrations": { "mcp": { "servers": [{ "name": "a", "command": "node", "env": { "TOKEN": "DUMMY-A" } }] } }
        });
        for (raw, ignored) in [
            (r#"{"model":"m2","profiles":{"p":{"baseUrl":"http://x"}}}"#, "ignored:profiles"),
            (r#"{"model":"m2","profiles":["p"]}"#, "ignored:profiles"),
            (r#"{"model":"m2","integrations":{"mcp":null}}"#, "ignored:integrations.mcp"),
            (r#"{"model":"m2","integrations":{"mcp":[]}}"#, "ignored:integrations.mcp"),
            (r#"{"model":"m2","integrations":{"mcp":{"servers":null}}}"#, "ignored:integrations.mcp.servers"),
            (r#"{"model":"m2","integrations":[]}"#, "ignored:integrations"),
            (r#"{"model":"m2","advanced":{"integrations":[]}}"#, "ignored:integrations"),
            (r#"{"model":"m2","unset":["integrations.mcp"]}"#, "ignored:unset"),
        ] {
            std::fs::write(&cfg_path, original.to_string()).unwrap();
            assert_eq!(preview_import_settings(cfg, raw).unwrap()["emptiedSecrets"], serde_json::json!([]), "{raw}");
            let (applied, rejected, emptied) = import_settings_reporting_emptied(cfg, ws, raw).unwrap();
            assert!(applied.contains(&"model".to_string()) && emptied.is_empty(), "{raw}: {applied:?} {emptied:?}");
            assert_eq!(rejected, [ignored], "{raw}");
            let saved = read_config_json(cfg);
            assert_eq!(saved["integrations"]["mcp"]["servers"], original["integrations"]["mcp"]["servers"], "{raw}");
            assert_eq!(saved["profiles"], original["profiles"], "{raw}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A5(검토): 엔진이 지시를 적기도 전에 "바로 실행" 으로 끊어도 끊긴 지시가 대화에 남는다.
    #[test]
    fn rv_a5_run_now_before_the_engine_records_the_turn_keeps_the_prompt() {
        let proxy = dead_proxy();
        let dir = tmp("rv-a5-run-now");
        let ctx = qa3_ctx(&dir);
        ctx.engine_busy.store(true, Ordering::SeqCst);
        *ctx.latest_prompt.lock().unwrap() = "첫 지시".to_string();
        interrupt_and_run_now(&ctx, &proxy, "새 지시", None);
        let shown = connect_engine::session::active_display_messages(&desktop_session_file(&ctx.workspace));
        let roles: Vec<(&str, &str)> = shown.iter().map(|m| (m["role"].as_str().unwrap_or(""), m["content"].as_str().unwrap_or(""))).collect();
        assert_eq!(roles.len(), 2, "{roles:?}");
        assert_eq!(roles[0], ("user", "첫 지시"), "{roles:?}");
        assert!(roles[1].0 == "assistant" && (roles[1].1.contains("중단됨") || roles[1].1.contains("Interrupted")), "{roles:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A5(검토): 폴더를 떠나며 끊은 실행의 지시도 남는다.
    #[test]
    fn rv_a5_leaving_the_workspace_keeps_the_prompt_of_the_run_it_stops() {
        let proxy = dead_proxy();
        let dir = tmp("rv-a5-leave");
        let ctx = qa3_ctx(&dir);
        ctx.engine_crash_recovering.store(true, Ordering::SeqCst);
        *ctx.latest_prompt.lock().unwrap() = "첫 지시".to_string();
        stop_run_before_leaving(&ctx, &proxy);
        let shown = connect_engine::session::active_display_messages(&desktop_session_file(&ctx.workspace));
        assert_eq!(shown.len(), 2, "{shown:?}");
        assert_eq!((shown[0]["role"].as_str(), shown[0]["content"].as_str()), (Some("user"), Some("첫 지시")), "{shown:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A5(검토): 이미 저장된 턴은 다시 적지 않고, 저장 전이면 앞 턴과 같은 말이어도 남긴다.
    #[test]
    fn rv_a5_the_interrupted_turn_is_recorded_exactly_once() {
        let dir = tmp("rv-a5-once");
        let ctx = qa3_ctx(&dir);
        let sf = desktop_session_file(&ctx.workspace);
        let write = |messages: Value| {
            let store = serde_json::json!({ "active": "c", "conversations": [{ "id": "c", "messages": messages }] });
            std::fs::write(&sf, store.to_string()).unwrap();
        };
        let prompts = || connect_engine::session::active_display_messages(&sf).iter().filter(|m| m["role"] == "user").count();
        let answered = serde_json::json!([{ "role": "user", "content": "계속" }, { "role": "assistant", "content": "답" }]);
        *ctx.latest_prompt.lock().unwrap() = "계속".to_string();

        // 보낸 뒤 파일이 그대로 — 앞 턴과 같은 말이어도 이번 지시를 남긴다.
        write(answered.clone());
        *ctx.turn_start.lock().unwrap() = TurnStart::of(&ctx.workspace, &sf);
        record_interrupted_turn(&ctx, true);
        assert_eq!(prompts(), 2);

        // 보낸 뒤 엔진이 답까지 저장했다 — 다시 적지 않는다. 엔진이 스스로 죽은 뒤에도 같다.
        for crashed in [false, true] {
            *ctx.turn_start.lock().unwrap() = TurnStart::default();
            write(answered.clone());
            if crashed {
                recover_from_unexpected_engine_exit(&ctx, &dead_proxy());
            } else {
                record_interrupted_turn(&ctx, true);
            }
            assert_eq!(prompts(), 1, "crashed={crashed}");
        }

        // 엔진이 지시를 다른 글로 적었어도(`/goal` · 스킬 명령) 저장된 턴이다.
        *ctx.latest_prompt.lock().unwrap() = "/goal 정리해".to_string();
        record_interrupted_turn(&ctx, true);
        assert_eq!(prompts(), 1);
        *ctx.latest_prompt.lock().unwrap() = "계속".to_string();

        // 도구 결과까지 저장하고 끊겼다 — 닫기만 하고 지시를 두 번 적지 않는다.
        write(serde_json::json!([
            { "role": "user", "content": "계속" },
            { "role": "assistant", "content": "", "tool_calls": [{ "id": "t1", "type": "function", "function": { "name": "bash", "arguments": "{}" } }] },
            { "role": "tool", "tool_call_id": "t1", "content": "out" }
        ]));
        record_interrupted_turn(&ctx, true);
        assert_eq!(prompts(), 1);
        let shown = connect_engine::session::active_display_messages(&sf);
        let last = shown.last().and_then(|m| m["content"].as_str()).unwrap_or("");
        assert!(last.contains("중단됨") || last.contains("Interrupted"), "{shown:?}");

        // 보낸 뒤 파일은 바뀌었지만 이번 지시는 없다(대화 이름 바꾸기 등) — 남긴다.
        *ctx.latest_prompt.lock().unwrap() = "새 지시".to_string();
        *ctx.turn_start.lock().unwrap() = TurnStart { prompts: 1, ..TurnStart::default() };
        write(answered);
        record_interrupted_turn(&ctx, true);
        assert_eq!(prompts(), 2);

        // 그 사이 같은 폴더의 CLI 실행이 제 턴을 저장했다 — 그것을 이번 지시로 보지 않는다.
        let turn = |prompt: &str| [serde_json::json!({ "role": "user", "content": prompt }), serde_json::json!({ "role": "assistant", "content": "답" })];
        write(Value::Array([turn("계속"), turn("CLI 의 지시")].concat()));
        record_interrupted_turn(&ctx, true);
        assert_eq!(prompts(), 3);

        // 실행 중에 끼워 넣은 말이 뒤에 있어도 이번 지시는 이미 적혀 있다.
        write(Value::Array([turn("계속"), turn("새 지시"), turn("끼워 넣은 말")].concat()));
        record_interrupted_turn(&ctx, true);
        assert_eq!(prompts(), 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D-1: 프로필 · MCP 변경은 실행 중이면 거절된다(같은 `engine_is_generating` 판정).
    #[test]
    fn qa3_d1_profile_and_mcp_changes_are_refused_while_a_run_is_active() {
        let dir = tmp("qa3-d1");
        let ctx = qa3_ctx(&dir);
        assert!(busy_change_refusal(&ctx).is_none(), "idle — the change may proceed");
        ctx.engine_crash_recovering.store(true, Ordering::SeqCst);
        assert!(engine_is_generating(&ctx));
        let reason = busy_change_refusal(&ctx).expect("a run is active — the change must be refused");
        assert!(!reason.trim().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D-2: 손상된 config.json 은 어느 저장 경로로도 덮어쓰지 않는다(파일 내용이 그대로 남는다).
    #[test]
    fn qa3_d2_config_writers_never_overwrite_a_corrupt_config() {
        let dir = tmp("qa3-d2");
        let cfg_path = dir.join("config.json");
        let cfg = cfg_path.to_str().unwrap();
        let ws = dir.to_str().unwrap();
        let sub = dir.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        let sub_s = sub.to_str().unwrap();
        // 손으로 고치다 남긴 쉼표 하나 — 프로필 · MCP 서버가 들어 있다.
        let corrupt = r#"{"profiles":[{"name":"a","engine":"openai-compat","baseUrl":"http://x"},{"name":"b","engine":"openai-compat","baseUrl":"http://y"}],"activeProfile":"a","integrations":{"mcp":{"servers":[{"name":"s1","command":"x"}]}},}"#;
        std::fs::write(&cfg_path, corrupt).unwrap();
        let unchanged = || assert_eq!(std::fs::read_to_string(&cfg_path).unwrap(), corrupt, "corrupt config.json was overwritten");

        let (applied, rejected) = save_settings(cfg, ws, &serde_json::json!({ "model": "m2" }));
        assert!(applied.is_empty() && rejected.len() == 1, "applied={applied:?} rejected={rejected:?}");
        unchanged();
        let profile = serde_json::json!({ "name": "c", "originalName": "a", "engine": "openai-compat", "baseUrl": "http://z", "applyNow": true });
        assert!(select_profile(cfg, "b").is_err());
        assert!(add_profile(cfg, ws, &profile).is_err());
        assert!(update_profile(cfg, ws, &profile).is_err());
        assert!(delete_profile(cfg, "b").is_err());
        assert!(set_skill_enabled(cfg, "x", false).is_err());
        assert!(set_all_skills_enabled(cfg, ws, false).is_err());
        assert!(add_skill_path(cfg, ws, sub_s).is_err());
        assert!(update_skill_path(cfg, ws, "old", sub_s).is_err());
        assert!(remove_skill_path(cfg, "old").is_err());
        assert!(save_second_brain_path(cfg, sub_s).is_err());
        assert!(switch_workspace(cfg, sub_s).is_err());
        assert!(mcp_brain::mcp_save_server(cfg, &serde_json::json!({ "name": "s2", "command": "y" })).is_err());
        assert!(mcp_brain::mcp_toggle_server(cfg, "s1", false).is_err());
        assert!(mcp_brain::mcp_set_global_enabled(cfg, false).is_err());
        assert!(mcp_brain::mcp_delete_server(cfg, "s1").is_err());
        // RD-1(실행 QA 4차 2026-12-03): 16곳을 고칠 때 빠졌던 17번째 경로 — 손상 상태에서
        // 프롬프트 템플릿을 저장하면 `{"promptLibrary":[...]}` 하나만 남은 파일로 통째로
        // 덮어써 프로필·MCP 서버가 사라졌다.
        assert!(diff_undo::change_prompt_library(cfg, &serde_json::json!({ "op": "add", "item": { "title": "t", "prompt": "p" } })).is_err());
        unchanged();

        // BOM 이 붙은 정상 파일과 아직 없는 파일은 손상이 아니다 — 저장이 그대로 된다.
        std::fs::write(&cfg_path, "\u{feff}{\"skills\":{}}").unwrap();
        assert!(ensure_config_writable(cfg).is_ok());
        assert!(set_skill_enabled(cfg, "x", false).is_ok());
        assert!(ensure_config_writable(dir.join("missing.json").to_str().unwrap()).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D-3: 설정 파일 쓰기가 실패하면 "적용됨" 이 아니라 거절로 돌려준다(엔진 재시작도 일어나지 않는다).
    #[test]
    fn qa3_d3_save_settings_reports_a_failed_write_as_rejected() {
        let dir = tmp("qa3-d3");
        // 상위 폴더가 없어 임시 파일조차 만들 수 없다.
        let cfg = dir.join("no-such-dir").join("config.json");
        let (applied, rejected) =
            save_settings(cfg.to_str().unwrap(), dir.to_str().unwrap(), &serde_json::json!({ "model": "m2", "mode": "edit" }));
        assert!(applied.is_empty(), "nothing was saved, so nothing may be reported as applied: {applied:?}");
        assert_eq!(rejected.len(), 1, "{rejected:?}");
        assert!(rejected[0].contains("model") && rejected[0].contains("mode"), "{rejected:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D-4: `trust.json` 쓰기에 실패하면 삭제 · 전체 삭제가 실패로 돌아오고, 규칙은 남아 있다.
    #[test]
    fn qa3_d4_trust_rule_removal_reports_a_failed_save() {
        let dir = tmp("qa3-d4");
        let ws = dir.to_str().unwrap();
        let mut ts = connect_engine::trust::TrustStore::load(&dir);
        ts.trust("tool:bash");
        ts.save(&dir).unwrap();
        let trust_file = connect_engine::trust::TrustStore::store_path(&dir);
        let set_readonly = |ro: bool| {
            let mut perm = std::fs::metadata(&trust_file).unwrap().permissions();
            perm.set_readonly(ro);
            std::fs::set_permissions(&trust_file, perm).unwrap();
        };
        set_readonly(true);
        assert!(diff_undo::remove_trust_rule(ws, "tool:bash").is_err());
        assert!(diff_undo::clear_trust_rules(ws).is_err());
        assert_eq!(diff_undo::trust_rules_view(ws)["rules"].as_array().unwrap().len(), 1, "the rule is still on disk");
        set_readonly(false);
        let ok = diff_undo::remove_trust_rule(ws, "tool:bash").unwrap();
        assert_eq!(ok["ok"], true);
        assert_eq!(diff_undo::trust_rules_view(ws)["rules"].as_array().unwrap().len(), 0);
        assert!(diff_undo::clear_trust_rules(ws).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D-5: BOM 이 붙은 config.json 에서도 모델 · 모드 선택이 저장된다. 객체가 아닌 파일은 패닉 대신 실패.
    #[test]
    fn qa3_d5_apply_select_reads_a_bom_prefixed_config() {
        let dir = tmp("qa3-d5");
        let cfg = dir.join("config.json");
        std::fs::write(&cfg, "\u{feff}{\"model\":\"a\",\"mode\":\"edit\"}").unwrap();
        apply_select(cfg.to_str().unwrap(), &serde_json::json!({ "type": "modelSelected", "model": "b" })).unwrap();
        assert_eq!(read_config_json(cfg.to_str().unwrap())["model"], "b");
        std::fs::write(&cfg, "[1,2]").unwrap();
        assert!(apply_select(cfg.to_str().unwrap(), &serde_json::json!({ "type": "modeSelected", "mode": "plan" })).is_err());
        assert_eq!(std::fs::read_to_string(&cfg).unwrap(), "[1,2]");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D-6: 조종 파일 쓰기 실패가 실제로 `Err` 로 올라오고, 그때 보낼 안내가 입력을 되돌린다.
    #[test]
    fn qa3_d6_control_write_failures_are_reported_and_input_is_restored() {
        let dir = tmp("qa3-d6");
        // 폴더가 있어야 할 자리에 파일이 있다 — 받은편지함 폴더를 만들 수 없다.
        let blocker = dir.join("blocker");
        std::fs::write(&blocker, "x").unwrap();
        let control = blocker.join("control.json");
        let reply = serde_json::json!({ "type": "permissionDecision", "requestId": "r1", "decision": "allowOnce" });
        let err = dispatch_reply(&control, &reply).expect_err("the inbox cannot be created");
        assert!(reply_failure_notice(&err.to_string()).to_string().contains("warning"));
        assert!(connect_engine::control::write_prompt_with_id(&control, "steer", "inject", Some("p1")).is_err());
        let msgs = inject_failure_messages("내 입력", "denied");
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[1]["type"], "focusInput");
        assert_eq!(msgs[1]["restoreText"], "내 입력");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D-7: IPC 워커가 `send_header`(모델 조회, 최대 20초)를 직접 부르지 않는다 — 모두 백그라운드 스레드.
    #[test]
    fn qa3_d7_ipc_worker_never_calls_send_header_directly() {
        let src = &include_str!("main.rs").replace("\r\n", "\n");
        let needle = concat!("send_header(&ctx", "_w");
        let direct = src
            .match_indices(needle)
            .filter(|(i, _)| !src[..*i].ends_with("spawn_"))
            .count();
        assert_eq!(direct, 0, "the IPC worker must use spawn_send_header / spawn_profiles_refresh");
    }

    /// D-8: 스킬 저장 실패는 `addSkillPath` 와 같은 `rejected` 모양으로 화면에 간다. 성공이면 보내지 않는다.
    #[test]
    fn qa3_d8_skill_save_failure_becomes_a_rejected_payload() {
        assert!(skill_save_rejection(&Ok(())).is_none(), "an empty rejected list would close the modal");
        let p = skill_save_rejection(&Err("disk full".to_string())).unwrap();
        assert_eq!(p["applied"], serde_json::json!([]));
        assert_eq!(p["rejected"], serde_json::json!(["disk full"]));
    }

    /// D-9: "저장 후 바로 적용" 을 끄고 추가하면 활성 프로필이 그대로고, 안내도 "전환" 이라고 하지 않는다.
    #[test]
    fn qa3_d9_add_profile_without_apply_now_does_not_claim_a_switch() {
        assert!(add_profile_applies_now(&serde_json::json!({})), "missing flag keeps the old default (apply)");
        assert!(!add_profile_applies_now(&serde_json::json!({ "applyNow": false })));
        let quiet = added_profile_message("p2", false);
        assert!(!quiet.contains("전환") && !quiet.contains("activated"), "{quiet}");
        let loud = added_profile_message("p2", true);
        assert!(loud.contains("전환") || loud.contains("activated"), "{loud}");

        let dir = tmp("qa3-d9");
        let cfg = dir.join("config.json");
        std::fs::write(&cfg, r#"{"profiles":[{"name":"p1","engine":"openai-compat","baseUrl":"http://a"}],"activeProfile":"p1"}"#).unwrap();
        add_profile(
            cfg.to_str().unwrap(),
            dir.to_str().unwrap(),
            &serde_json::json!({ "name": "p2", "engine": "openai-compat", "baseUrl": "http://b", "applyNow": false }),
        )
        .unwrap();
        assert_eq!(read_config_json(cfg.to_str().unwrap())["activeProfile"], "p1");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn large_skill_roundtrips_through_skills_view_and_update_without_truncation() {
        let dir = tmp("p0-3-large-skill");
        let cfg = dir.join("config.json");
        std::fs::write(&cfg, "{}").unwrap();
        let skill_dir = dir.join(".claude").join("skills").join("huge");
        std::fs::create_dir_all(&skill_dir).unwrap();
        let skill_file = skill_dir.join("SKILL.md");
        let large_body = format!("{}\nPRESERVED_TAIL", "A".repeat(20 * 1024));
        std::fs::write(
            &skill_file,
            format!("---\nname: huge\ndescription: d\n---\n\n{large_body}\n"),
        )
        .unwrap();

        let view = skills_view(cfg.to_str().unwrap(), dir.to_str().unwrap());
        let entry = view["loaded"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["name"] == "huge")
            .expect("huge skill loaded");
        let view_body = entry["body"].as_str().unwrap();
        assert!(view_body.ends_with("PRESERVED_TAIL"), "skills_view must return untruncated body");

        update_skill_in_workspace(
            cfg.to_str().unwrap(),
            dir.to_str().unwrap(),
            &serde_json::json!({
                "path": skill_file.to_string_lossy(),
                "originalName": "huge",
                "name": "huge",
                "description": "updated desc",
                "body": view_body,
            }),
        )
        .unwrap();
        let saved = std::fs::read_to_string(&skill_file).unwrap();
        assert!(saved.contains("PRESERVED_TAIL"));
        assert!(!saved.contains("skill body truncated"));

        // 잘린 본문이 직접 들어오면 거부되어야 한다.
        let truncated_attempt = format!("truncated{}", connect_engine::p11_runtime::TRUNCATION_FOOTER);
        assert!(update_skill_in_workspace(
            cfg.to_str().unwrap(),
            dir.to_str().unwrap(),
            &serde_json::json!({
                "path": skill_file.to_string_lossy(),
                "originalName": "huge",
                "name": "huge",
                "description": "updated desc",
                "body": truncated_attempt,
            }),
        )
        .is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn desktop_skills_edit_delete_and_stale_toggle_guards() {
        let dir = tmp("b4c-skills");
        let cfg = dir.join("config.json");
        std::fs::write(&cfg, serde_json::json!({ "skills": { "disabled": ["RootSkill"] } }).to_string()).unwrap();

        // cwd/SKILL.md 와 cwd/sub/SKILL.md 도 편집/삭제 가능하고 editable/deletable 플래그가 참이다.
        let root_skill = dir.join("SKILL.md");
        std::fs::write(&root_skill, "---\nname: RootSkill\ndescription: d\n---\nbody\n").unwrap();
        let sub_skill_dir = dir.join("custom-sub");
        std::fs::create_dir_all(&sub_skill_dir).unwrap();
        let sub_skill = sub_skill_dir.join("SKILL.md");
        std::fs::write(&sub_skill, "---\nname: SubSkill\ndescription: d2\n---\nbody2\n").unwrap();

        assert!(editable_skill_file(cfg.to_str().unwrap(), dir.to_str().unwrap(), root_skill.to_str().unwrap()).is_ok());
        assert!(editable_skill_file(cfg.to_str().unwrap(), dir.to_str().unwrap(), sub_skill.to_str().unwrap()).is_ok());

        let view = skills_view(cfg.to_str().unwrap(), dir.to_str().unwrap());
        let root_entry = view["loaded"].as_array().unwrap().iter().find(|s| s["name"] == "RootSkill").unwrap();
        assert_eq!(root_entry["editable"], true);
        assert_eq!(root_entry["deletable"], true);

        // stale request 번호는 set_all_skills_enabled_for_request 에서 무시된다.
        let old_req = SKILLS_VIEW_REQUEST.begin();
        let _newer_req = SKILLS_VIEW_REQUEST.begin();
        set_all_skills_enabled_for_request(cfg.to_str().unwrap(), dir.to_str().unwrap(), true, Some(old_req)).unwrap();
        assert_eq!(read_config_json(cfg.to_str().unwrap())["skills"]["disabled"], serde_json::json!(["RootSkill"]));

        // delete_skill 은 disabled 목록 정리와 백업 파일명 충돌 회피를 함께 처리한다.
        std::fs::write(dir.join("SKILL.md.deleted"), "existing backup").unwrap();
        delete_skill(cfg.to_str().unwrap(), dir.to_str().unwrap(), root_skill.to_str().unwrap()).unwrap();
        assert!(!root_skill.exists());
        assert_eq!(read_config_json(cfg.to_str().unwrap())["skills"]["disabled"], serde_json::json!([]));
        let deleted_backups: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".deleted"))
            .collect();
        assert_eq!(deleted_backups.len(), 2);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn f04_preview_caps_large_images_and_text_before_full_read() {
        let dir = tmp("f04-preview-cap");
        let big_png = dir.join("huge.png");
        let f = std::fs::File::create(&big_png).unwrap();
        f.set_len(21 * 1024 * 1024).unwrap();
        let img_res = read_file_preview(dir.to_str().unwrap(), "huge.png");
        assert_eq!(img_res["ok"], false);
        assert_eq!(img_res["image"], true);

        let big_txt = dir.join("huge.txt");
        std::fs::write(&big_txt, "A".repeat(600 * 1024)).unwrap();
        let txt_res = read_file_preview(dir.to_str().unwrap(), "huge.txt");
        assert_eq!(txt_res["ok"], true);
        assert_eq!(txt_res["truncated"], true);
        assert_eq!(txt_res["editable"], false);
        assert_eq!(txt_res["content"].as_str().unwrap().len(), 512 * 1024);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn f13_stream_event_type_ignores_embedded_stream_end_strings_in_tool_end() {
        let tool_line = r#"{"type":"toolEnd","result":{"ok":true,"content":"{\"type\":\"streamEnd\"}"}}"#;
        assert_eq!(stream_event_type(tool_line).as_deref(), Some("toolEnd"));
        assert_ne!(stream_event_type(tool_line).as_deref(), Some("streamEnd"));
        assert_eq!(stream_event_type(r#"{"type":"streamEnd"}"#).as_deref(), Some("streamEnd"));
    }

    /// 49차 BUG-001: 작업에 들어간 뒤에 띄운 것만 창(이 프로세스)과 함께 끝난다 — 먼저 있던 것(나눠 쓰는 화면
    /// 브라우저)과 작업에서 빠져나간 것(링크를 연 브라우저)은 산다. 작업은 프로세스 전체에 걸려 자식 시험에서 본다.
    #[cfg(windows)]
    #[test]
    fn only_what_starts_after_joining_the_job_ends_with_the_window() {
        const OUT: &str = "CONNECT_JOB_TEST_OUT";
        let long_running = || {
            let mut c = std::process::Command::new("cmd");
            c.args(["/c", "ping", "-n", "40", "127.0.0.1"])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            c
        };
        if let Some(out) = std::env::var_os(OUT) {
            let before = long_running().spawn().unwrap();
            assert!(super::attach_kill_on_close_job().is_some());
            let after = long_running().spawn().unwrap();
            let outside = connect_engine::process_tree::spawn_outside_job(&mut long_running(), 0).unwrap();
            std::fs::write(out, format!("{} {} {}", before.id(), after.id(), outside.id())).unwrap();
            return; // 이 프로세스가 끝나면 작업 핸들이 닫힌다.
        }
        let out = std::env::temp_dir().join(format!("cc-job-{}.txt", uuid::Uuid::new_v4()));
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::only_what_starts_after_joining_the_job_ends_with_the_window"])
            .env(OUT, &out)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap();
        let pids: Vec<u32> = std::fs::read_to_string(&out).unwrap().split_whitespace().map(|p| p.parse().unwrap()).collect();
        let _ = std::fs::remove_file(&out);
        std::thread::sleep(std::time::Duration::from_millis(500));
        let alive: Vec<bool> = pids.iter().map(|p| connect_engine::p18_compact::is_os_pid_alive(*p)).collect();
        for (pid, running) in pids.iter().zip(&alive) {
            if *running {
                connect_engine::tools::kill_process_tree(*pid);
            }
        }
        let _ = status;
        assert_eq!(alive, [true, false, true], "먼저 있던 것 · 뒤에 띄운 것 · 빠져나간 것");
    }

    /// 49차 BUG-001: 창은 화면(WebView2)을 만든 뒤에 작업에 들어가고, 프로세스를 띄우는 스레드는 그 뒤에 켠다.
    #[test]
    fn the_window_joins_the_job_only_after_the_shared_browser_exists() {
        let src = &include_str!("main.rs").replace("\r\n", "\n");
        let from = |head: &str| &src[src.find(head).unwrap_or_else(|| panic!("{head}"))..];
        let main_fn = from("\nfn main() {");
        let main_fn = &main_fn[..main_fn.find("\n}\n").unwrap()];
        assert!(!main_fn.contains("attach_kill_on_close_job()"), "시작하자마자 들어가면 브라우저도 작업에 든다");
        let run = from("\nfn run_desktop(");
        let at = |needle: &str| run.find(needle).unwrap_or_else(|| panic!("{needle}"));
        let (built, joined, threads) = (at("let webview = loop"), at("attach_kill_on_close_job()"), at("start_host_threads(ctx, &proxy, ipc_inbox)"));
        assert!(built < joined && joined < threads, "{built} {joined} {threads}");
        let bridge = include_str!("bridge.rs");
        assert!(bridge.find("attach_kill_on_close_job()").unwrap() < bridge.find("start_host_threads(ctx").unwrap(), "IDE 브리지도 작업에 든다");
    }

    /// 49차 BUG-033: 입력칸으로 돌아가는 지시는 글 · id · 첨부가 대기한 순서 그대로다.
    #[test]
    fn returned_queue_keeps_the_order_and_every_attachment() {
        let item = |id: &str, files: Vec<Value>| PendingQueueItem {
            id: id.into(),
            text: format!("assembled {id}"),
            display_text: format!("typed {id}"),
            mode: "queue".into(),
            files,
        };
        let file = |name: &str| serde_json::json!({ "name": name, "type": "text/plain", "data": "eA==" });
        let items = [item("p1", vec![file("a.txt"), file("b.txt")]), item("p2", Vec::new()), item("p3", vec![file("c.txt")])];
        let (text, ids, files) = returned_prompts(&items);
        assert_eq!(text, "typed p1\n\ntyped p2\n\ntyped p3");
        assert_eq!(ids, ["p1", "p2", "p3"]);
        assert_eq!(files.iter().map(|f| f["name"].as_str().unwrap()).collect::<Vec<_>>(), ["a.txt", "b.txt", "c.txt"]);
        // 첨부의 내용은 직렬화에 실리지 않는다.
        assert!(!serde_json::to_string(&items[0]).unwrap().contains("eA=="));
        // 되돌리는 길이 모두 첨부를 싣고 화면이 받는다.
        let src = &include_str!("main.rs").replace("\r\n", "\n");
        for path in ["fn return_queued_to_input", "fn recover_from_unexpected_engine_exit", "fn restore_unsent_prompt"] {
            let start = src.find(path).unwrap();
            let body = &src[start..start + src[start..].find("\n}\n").unwrap()];
            assert!(body.contains("\"restoreFiles\": files"), "{path}");
        }
        for page in [include_str!("../../webview/main.js"), include_str!("../../wrapper/vscode/src/ui/webview/main.js")] {
            assert!(page.contains("pendingFiles = [...msg.restoreFiles, ...pendingFiles];"));
        }
    }

    /// 49차 BUG-035: 대화를 다시 그리는 세 자리가 모두 아직 시작하지 않은 말풍선을 남긴다.
    #[test]
    fn a_late_redraw_keeps_the_prompt_that_has_not_started() {
        for page in [include_str!("../../webview/main.js"), include_str!("../../wrapper/vscode/src/ui/webview/main.js")] {
            let page = page.replace("\r\n", "\n");
            for case in ["restoreMessages", "clearChat", "sessionRestored"] {
                let start = page.find(&format!("      case \"{case}\": {{")).unwrap_or_else(|| panic!("{case}"));
                let body = &page[start..start + page[start..].find("\n      }\n").unwrap()];
                let kept = body.find("const unsent = unsentBubbles();").unwrap_or_else(|| panic!("{case}"));
                assert!(kept < body.find("forgetPendingPrompts();").unwrap(), "{case}: 잊기 전에 모은다");
                assert!(body.contains("restoreUnsentBubbles(unsent);"), "{case}");
            }
        }
    }

    /// 49차 BUG-082: 대화가 없는 폴더의 제목은 빈 글이고, 폴더를 옮기면 보낸다.
    #[test]
    fn a_folder_without_a_conversation_clears_the_title() {
        let dir = tmp("title");
        let message = session_title_message(dir.to_str().unwrap());
        assert_eq!((message["type"].as_str(), message["title"].as_str()), (Some("sessionTitle"), Some("")), "{message}");
        let src = &include_str!("main.rs").replace("\r\n", "\n");
        let start = src.find("fn after_workspace_switch").unwrap();
        let body = &src[start..start + src[start..].find("\n}\n").unwrap()];
        assert!(body.contains("session_title_message(&ctx.workspace)"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 49차 BUG-029 · 110: 지시를 보내기 전과 창으로 돌아올 때 바뀐 대화를 다시 불러온다.
    #[test]
    fn a_prompt_and_a_refocused_window_reload_a_changed_conversation() {
        let src = &include_str!("main.rs").replace("\r\n", "\n");
        let start = src.find("fn dispatch_prompt_now").unwrap();
        let body = &src[start..start + src[start..].find("\n}\n").unwrap()];
        assert!(body.contains("reload_if_changed_elsewhere(ctx, proxy);"));
        assert!(src.contains("\"desktop:focused\" => reload_if_changed_elsewhere(&ctx_w, &proxy_w),"));
        assert!(include_str!("overlay.js").contains("type: \"desktop:focused\""));
    }

    /// 49차 BUG-071: 접속해 볼 주소와 서버가 듣고 있는지의 판정, 실패한 실행의 구분.
    #[test]
    fn a_vanished_server_is_told_apart_from_a_listening_one() {
        assert_eq!(server_address("http://127.0.0.1:8000/v1"), Some(("127.0.0.1".into(), 8000)));
        assert_eq!(server_address("https://user:pw@example.test/v1?x=1"), Some(("example.test".into(), 443)));
        assert_eq!(server_address("HTTP://[::1]:11434"), Some(("::1".into(), 11434)));
        assert_eq!(server_address("stub://x"), None);
        assert_eq!(server_address("localhost:8000"), None);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        assert!(server_listens("127.0.0.1", port));
        drop(listener);
        assert!(!server_listens("127.0.0.1", port));

        assert!(is_request_failure(r#"{"type":"error","message":"connection refused"}"#));
        assert!(!is_request_failure(r#"{"type":"error","message":"stopped","stopReason":"aborted"}"#));
        assert!(!is_request_failure(r#"{"type":"error","message":"limit","stopReason":"max-iterations"}"#));
        assert!(!is_request_failure(r#"{"type":"streamChunk","value":"\"error\""}"#));
    }

    /// 49차 BUG-029: "지금 반영" 으로 이어 도는 동안은 실행 중이다 — 그 사이의 저장을 적어 두거나 다시 읽지 않는다.
    #[test]
    fn a_turn_that_continues_stays_busy_and_is_not_reloaded() {
        use live_turn::Elsewhere;
        let dir = tmp("turn-edges");
        let ctx = qa3_ctx(&dir);
        // "생성 중" 은 살아 있는 엔진이 있어야 한다.
        let mut engine = if cfg!(windows) { Command::new("ping") } else { Command::new("sleep") };
        if cfg!(windows) {
            engine.args(["-n", "60", "127.0.0.1"]);
        } else {
            engine.arg("60");
        }
        *ctx.engine.lock().unwrap() = Some(engine.stdout(Stdio::null()).spawn().unwrap());
        let file = desktop_session_file(&ctx.workspace);
        connect_engine::session::append_aborted_turn(&file, "q1", "a1").unwrap();
        note_shown(&ctx);
        let edge = |line: &str| {
            let edge = turn_edge(stream_event_type(line).as_deref(), line).expect(line);
            apply_turn_edge(&ctx, edge);
            edge
        };

        assert_eq!(edge(r#"{"type":"streamStart"}"#), TurnEdge::Start);
        assert!(engine_is_generating(&ctx));
        assert_eq!(edge(r#"{"type":"streamEnd","continues":true}"#), TurnEdge::Continues);
        assert!(engine_is_generating(&ctx), "이어지는 동안 친 지시는 대기열로 간다");
        note_shown_if_unknown(&ctx);
        assert!(ctx.shown.lock().unwrap().is_unknown(), "열린 차례의 파일은 본 것으로 적지 않는다");
        edge(r#"{"type":"streamStart","promptIds":[]}"#);
        connect_engine::session::append_aborted_turn(&file, "q2", "a2").unwrap();
        note_shown_if_unknown(&ctx);
        assert_eq!(check_shown(&ctx), Elsewhere::Same, "승인 카드를 기다리는 중일 수 있다");
        assert_eq!(edge(r#"{"type":"streamEnd"}"#), TurnEdge::End);
        assert!(!engine_is_generating(&ctx));
        assert_eq!(check_shown(&ctx), Elsewhere::Same, "이 창의 실행이 적은 것이다");
        note_shown_if_unknown(&ctx);
        connect_engine::session::append_aborted_turn(&file, "from the terminal", "a3").unwrap();
        assert_eq!(check_shown(&ctx), Elsewhere::Changed);

        let engine = ctx.engine.lock().unwrap().take();
        if let Some(mut engine) = engine {
            let _ = engine.kill();
            let _ = engine.wait();
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 49차 BUG-071: 잠깐 끊긴 서버는 계속 확인하고, 접속만 안 되는 주소(프록시)는 한동안만 뺀다.
    #[test]
    fn one_short_outage_does_not_switch_the_probe_off() {
        let at = std::time::Instant::now();
        let address = ("server.test".to_string(), 1);
        let mut skipped = None;
        let calls = std::cell::Cell::new(0);
        let back_again = |_: &str, _: u16| {
            calls.set(calls.get() + 1);
            calls.get() > 1
        };
        probe_server(&mut skipped, address.clone(), at, back_again, || true);
        assert!(skipped.is_none(), "한 번 실패하고 돌아온 서버");

        probe_server(&mut skipped, address.clone(), at, |_, _| false, || true);
        assert!(skipped.is_some(), "조회 뒤에도 접속이 안 되는 주소");
        probe_server(&mut skipped, address.clone(), at + Duration::from_secs(5), |_, _| panic!("빼 둔 동안"), || panic!("빼 둔 동안"));
        let asked = std::cell::Cell::new(false);
        probe_server(&mut skipped, address, at + UNPROBEABLE_FOR, |_, _| false, || {
            asked.set(true);
            false
        });
        assert!(asked.get(), "시간이 지나면 다시 확인한다");

        let src = &include_str!("main.rs").replace("\r\n", "\n");
        let start = src.find("fn spawn_connection_retry").unwrap();
        let body = &src[start..start + src[start..].find("\n}\n").unwrap()];
        assert_eq!(body.matches("engine_is_generating(&ctx)").count(), 2, "실행 중에는 접속 확인도 하지 않는다");
    }

    /// 링크를 여는 도우미는 웹 주소만 열고, 인자 검사보다 먼저 갈라진다.
    #[test]
    fn the_link_helper_opens_only_web_addresses() {
        // 가짜 여는 함수 — 시험은 브라우저를 열지 않는다.
        let asked = std::cell::RefCell::new(Vec::new());
        let open = |url: &str| {
            asked.borrow_mut().push(url.to_string());
            !url.contains("fails")
        };
        assert_eq!(open_url_helper(None, open), 1);
        assert_eq!(open_url_helper(Some("file:///C:/no-such-folder-49/no-such-file"), open), 1);
        assert_eq!(open_url_helper(Some("no-such-program-49"), open), 1);
        assert!(asked.borrow().is_empty(), "웹 주소가 아니면 열지 않는다");
        assert_eq!(open_url_helper(Some("https://example.test/a?b=1&c=2,3"), open), 0);
        assert_eq!(open_url_helper(Some("https://example.test/fails"), open), 1, "못 열었으면 알린다");
        assert_eq!(*asked.borrow(), ["https://example.test/a?b=1&c=2,3", "https://example.test/fails"]);
        let src = &include_str!("main.rs").replace("\r\n", "\n");
        let body = &src[src.find("\nfn main() {").unwrap()..];
        assert!(body.find("open_url_helper").unwrap() < body.find("validate_desktop_cli_args").unwrap());
        assert!(src.contains("if open && !open_in_browser(&url) {"), "실패는 화면에 알린다");
    }

    /// 49차 대화 화면 결함(BUG-034 · 051 · 063 · 078 · 079 · 080 · 081 · 085) — 고친 줄이 남아 있는지 본다.
    /// 동작은 실제 창에서 확인했다. IDE 확장의 복사본에도 같은 결함이 있던 것은 둘 다 본다.
    #[test]
    fn the_chat_view_keeps_the_49th_round_fixes() {
        let shared = include_str!("../../webview/main.js");
        let ide = include_str!("../../wrapper/vscode/src/ui/webview/main.js");
        let styles = [include_str!("../../webview/main.css"), include_str!("../../wrapper/vscode/src/ui/webview/main.css")];
        for (name, js) in [("webview", shared), ("vscode", ide)] {
            // 034: 답이 오는 중에 대기 지시를 보내도 그 답의 묶음을 끝내지 않는다.
            assert!(js.contains("if (!sending && !runInFlight) preserveAssistantOutputBeforeUserMessage();"), "{name}");
            // 078: 먼저 실행하는 지시는 화면에서도 앞선다. 옮기기 · 079 · 051 의 동작은 `engine/tests/chat_view.js`.
            assert!(js.contains("moveAheadOfWaiting(owners, target);"), "{name}");
            // 079: 같은 자리에 나타난 단추가 두 번째 누름을 받지 않는다(IDE 사본).
            assert!(js.contains("event.detail > 1 && singleShotClicked"), "{name}");
        }
        for css in styles {
            let css = css.replace("\r\n", "\n");
            // 063: 긴 코드 줄은 블록 안에서 민다. 081: 사용자가 친 줄바꿈이 보인다.
            let msg = &css[css.find("\n.msg {").expect("msg rule")..];
            assert!(msg[..msg.find('}').unwrap()].contains("grid-template-columns: minmax(0, 1fr)"));
            let body = &css[css.find(".msg-user .msg-body {").expect("user body rule")..];
            assert!(body[..body.find('}').unwrap()].contains("white-space: pre-wrap"));
        }
        // 051: 두 설정에 맞는 모양이 있다.
        for class in ["hide-status", "fold-tool-output"] {
            assert!(styles[0].contains(&format!("body.{class} ")), "{class}");
        }
        // 080: 새 실행은 앞 실행의 속도 수치를 버린다.
        let enh = include_str!("overlay_enhancements.js");
        let start = &enh[enh.find("peek.type === \"streamStart\"").unwrap()..];
        assert!(start[..start.find("hideEmergencyBanner").unwrap()].contains("state.lastUsageMetrics = null;"));
        // 085: 언어를 바꾸면 템플릿 단추도 다시 그린다.
        let lang = &enh[enh.find("function applyEnhancementLanguage(").unwrap()..];
        assert!(lang[..lang.find("if (toolbarRefs)").unwrap()].contains("renderPromptLibraryBar();"));
        // 081: 되살린 지시의 첨부는 이름만.
        assert!(!ide.contains("`Stop reason: ${"));
        assert!(shared.contains("addMessage(item.role === \"user\" ? restoredPromptText(text) : text, item.role, true);"));
        // 085: 내부 이름 · 영어 고정 문구를 만들지 않는다.
        for gone in ["continue.stopReason", "Stop reason: {reason}", "`Copy ${", "Full output stored: ${", "appendInputWarning(\"", "`Hidden non-essential"] {
            assert!(!shared.contains(gone), "{gone}");
        }
        assert!(!include_str!("../../webview/formatter.js").contains(">Copy</button>"));
    }

    /// 서버 프로필 a(8001)·b(8002)가 있고 지금 쓰는 것이 `active` 인 설정 (`""` 이면 활성 표시 없음, 최상위는 a).
    fn two_servers(tag: &str, active: &str) -> (std::path::PathBuf, String, String) {
        let dir = tmp(tag);
        std::fs::create_dir_all(dir.join("ws")).unwrap();
        let cfg = dir.join("config.json");
        let (url, model) = if active == "b" { ("http://127.0.0.1:8002/v1", "mb") } else { ("http://127.0.0.1:8001/v1", "ma") };
        let mut value = serde_json::json!({
            "engine": "openai-compat", "baseUrl": url, "model": model,
            "profiles": [
                { "name": "a", "engine": "openai-compat", "baseUrl": "http://127.0.0.1:8001/v1", "model": "ma" },
                { "name": "b", "engine": "openai-compat", "baseUrl": "http://127.0.0.1:8002/v1", "model": "mb" }
            ]
        });
        if !active.is_empty() {
            value["activeProfile"] = active.into();
            value["activeProfileId"] = active.into();
        }
        std::fs::write(&cfg, value.to_string()).unwrap();
        (dir.clone(), cfg.to_string_lossy().into_owned(), dir.join("ws").to_string_lossy().into_owned())
    }

    fn key_for(cfg: &str, ws: &str, name: &str, port: u16) -> Option<String> {
        lookup_profile_secret_key(cfg, ws, Some(name), &format!("http://127.0.0.1:{port}/v1"))
    }

    #[test]
    fn the_key_of_one_profile_is_neither_copied_nor_sent_to_another() {
        let (dir, cfg, ws) = two_servers("key-leak", "a");
        let entry = |name: &str, port: u16, key: &str| serde_json::json!({
            "name": name, "originalName": name, "engine": "openai-compat",
            "baseUrl": format!("http://127.0.0.1:{port}/v1"), "model": "m", "apiKey": key, "applyNow": true
        });
        update_profile(&cfg, &ws, &entry("a", 8001, "sk-dummy-a")).unwrap();
        update_profile(&cfg, &ws, &entry("b", 8002, "")).unwrap();
        assert_eq!(key_for(&cfg, &ws, "a", 8001).as_deref(), Some("sk-dummy-a"));
        assert_eq!(key_for(&cfg, &ws, "b", 8002), None);
        let store = connect_engine::config::SecretStore::load(&dir);
        assert_eq!(store.api_key(), None, "a profile key must not be copied to the shared slot");
        delete_profile(&cfg, "a").unwrap();
        let store = connect_engine::config::SecretStore::load(&dir);
        assert_eq!((store.get("apiKey:a"), store.api_key()), (None, None));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_key_stays_with_its_server_when_the_address_is_changed_in_settings() {
        let (dir, cfg, ws) = two_servers("key-moves", "a");
        save_api_key_secret(&cfg, &ws, "sk-dummy-a").unwrap();
        assert_eq!(key_for(&cfg, &ws, "a", 8001).as_deref(), Some("sk-dummy-a"));
        save_settings(&cfg, &ws, &serde_json::json!({ "baseUrl": "http://127.0.0.1:9999/v1" }));
        assert_eq!(key_for(&cfg, &ws, "a", 9999), None);
        let view = profiles_view(&cfg, &ws);
        assert_eq!(view["profiles"][0]["keyForOtherServer"], true, "{view}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_shared_key_is_shown_and_can_be_removed() {
        let (dir, cfg, ws) = two_servers("shared-key", "a");
        let mut store = connect_engine::config::SecretStore::load(&dir);
        store.set(connect_engine::config::SECRET_API_KEY, "sk-dummy-shared");
        store.save(&dir).unwrap();
        assert!(profiles_view(&cfg, &ws)["sharedKey"].is_object());
        remove_shared_key(&cfg, &ws).unwrap();
        assert!(profiles_view(&cfg, &ws)["sharedKey"].is_null());
        assert_eq!(connect_engine::config::SecretStore::load(&dir).api_key(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn deleting_the_profile_in_use_switches_every_setting_to_the_one_shown_as_active() {
        for (active, deleted, port) in [("b", "b", 8001), ("", "a", 8002)] {
            let (dir, cfg, ws) = two_servers("delete-active", active);
            delete_profile(&cfg, deleted).unwrap();
            let shown = profiles_view(&cfg, &ws)["activeProfile"].clone();
            let saved = read_config_json(&cfg);
            assert_eq!(saved["activeProfile"], shown, "{saved}");
            assert_eq!(saved["baseUrl"], format!("http://127.0.0.1:{port}/v1"), "{saved}");
            assert_eq!(saved["model"], saved["profiles"][0]["model"], "{saved}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn adding_a_profile_without_applying_it_keeps_a_named_active_profile() {
        let (dir, cfg, ws) = two_servers("add-inactive", "");
        add_profile(&cfg, &ws, &serde_json::json!({
            "name": "c", "engine": "openai-compat", "baseUrl": "http://127.0.0.1:8003/v1", "applyNow": false
        })).unwrap();
        let saved = read_config_json(&cfg);
        assert_eq!(saved["activeProfile"], "a", "{saved}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_model_name_the_server_does_not_list_is_kept() {
        let (dir, cfg, _ws) = two_servers("unlisted-model", "a");
        let before = std::fs::read_to_string(&cfg).unwrap();
        let models = vec!["other-model".to_string()];
        assert_eq!(resolve_and_sync_model(&cfg, &models), "ma");
        assert_eq!(std::fs::read_to_string(&cfg).unwrap(), before);
        assert_eq!(connection_status(&cfg, &models, "ma", None)["modelListed"], false);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_address_saved_in_settings_is_the_active_profiles_address() {
        let (dir, cfg, ws) = two_servers("same-address", "a");
        let moved = "http://127.0.0.1:9999/v1";
        save_settings(&cfg, &ws, &serde_json::json!({ "baseUrl": moved, "model": "m9" }));
        let view = profiles_view(&cfg, &ws);
        assert_eq!((&view["profiles"][0]["baseUrl"], &view["overridden"]), (&Value::from(moved), &Value::from(false)), "{view}");
        select_profile(&cfg, "b").unwrap();
        select_profile(&cfg, "a").unwrap();
        let saved = read_config_json(&cfg);
        assert_eq!((&saved["baseUrl"], &saved["model"]), (&Value::from(moved), &Value::from("m9")), "{saved}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 내보내기가 적는 설정은 모두 다시 가져올 수 있다 — 새 최상위 키를 더해도 여기서 함께 확인된다.
    #[test]
    fn every_exported_setting_can_be_imported_again() {
        let dir = tmp("round-trip");
        let (from, to) = (dir.join("from.json"), dir.join("to.json"));
        // 비밀값·다른 키의 옛 이름·따로 검사하는 것은 뺀다.
        let skipped = [
            "apiKey", "api_key", "base_url", "server", "permission_mode", "output_language", "max_iterations", "maxIterations",
            "temperature", "maxTokens", "max_tokens", "max_context_files", "topP", "top_p", "topK", "top_k", "reasoning_effort",
            "stub_mode", "workspace", "profiles", "activeProfile", "activeProfileId", "connectCode",
        ];
        let mut settings = serde_json::Map::new();
        for key in connect_engine::config::KNOWN_TOP_KEYS.iter().filter(|k| !skipped.contains(k)) {
            let value = match *key {
                "engine" => Value::from("anthropic"),
                "baseUrl" => Value::from("http://127.0.0.1:8001/v1"),
                "model" => Value::from("m"),
                "permissionMode" => Value::from("readOnly"),
                "mode" => Value::from("plan"),
                "language" | "outputLanguage" => Value::from("en"),
                "think" | "reasoningEffort" => Value::from("high"),
                "requestTimeout" | "requestTimeoutMs" | "maxContextFiles" | "contextTokens" | "interactiveControlTimeoutMs" => Value::from(12),
                "stubMode" | "theme" | "brainPath" | "profile" => Value::from("x"),
                "recentWorkspaces" => serde_json::json!(["C:\\x"]),
                _ => serde_json::json!({ "probe": true }),
            };
            settings.insert((*key).to_string(), value);
        }
        std::fs::write(&from, Value::Object(settings).to_string()).unwrap();
        std::fs::write(&to, "{}").unwrap();
        let exported = dir.join("export.json");
        export_settings(from.to_str().unwrap(), exported.to_str().unwrap()).unwrap();
        let text = std::fs::read_to_string(&exported).unwrap();
        let (_, rejected) = import_settings_json(to.to_str().unwrap(), dir.to_str().unwrap(), &text).unwrap();
        assert!(rejected.is_empty(), "{rejected:?}");
        let (wanted, got) = (read_config_json(exported.to_str().unwrap()), read_config_json(to.to_str().unwrap()));
        // 옛 이름은 설정 화면이 쓰는 이름으로 옮겨 담길 수 있다.
        let kept = |key: &str| {
            connect_engine::config::setting_paths(key)
                .iter()
                .any(|path| got.pointer(&format!("/{}", path.replace('.', "/"))) == Some(&wanted[key]))
        };
        let lost: Vec<&String> = wanted.as_object().unwrap().keys().filter(|k| !kept(k)).collect();
        assert!(lost.is_empty(), "{lost:?} {got}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_json_file_of_another_program_is_refused_with_a_sentence() {
        let dir = tmp("foreign-json");
        let cfg = dir.join("config.json");
        std::fs::write(&cfg, "{}").unwrap();
        let err = preview_import_settings(cfg.to_str().unwrap(), r#"{"name":"pkg","version":"1.0.0","scripts":{}}"#).unwrap_err();
        assert!(err.contains("Connect Code"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn saving_a_note_that_changed_elsewhere_asks_first() {
        let dir = tmp("note-ask");
        let vault = dir.join("vault");
        std::fs::create_dir_all(&vault).unwrap();
        let cfg = dir.join("config.json");
        std::fs::write(&cfg, serde_json::json!({ "secondBrain": { "path": vault.to_str().unwrap() } }).to_string()).unwrap();
        let (cfg, ws) = (cfg.to_str().unwrap(), dir.to_str().unwrap());
        std::fs::write(vault.join("n.md"), "theirs\n").unwrap();
        let mut request = serde_json::json!({ "reqId": 1, "relPath": "n.md", "title": "n", "content": "mine\n", "base": "before\n" });
        let answer = save_brain_note_request(cfg, ws, &request);
        assert_eq!((&answer["conflict"], &answer["current"]), (&Value::from(true), &Value::from("theirs\n")), "{answer}");
        assert_eq!(std::fs::read_to_string(vault.join("n.md")).unwrap(), "theirs\n");
        // 물어보는 동안 또 바뀌면(또는 지워지면) 덮어쓰지 않고 다시 묻는다.
        request["overwrite"] = true.into();
        for (seen, now) in [(Value::from("theirs\n"), Some("again\n")), (Value::from("again\n"), None), (Value::Null, Some("back\r\n"))] {
            let _ = std::fs::remove_file(vault.join("n.md"));
            if let Some(now) = now {
                std::fs::write(vault.join("n.md"), now).unwrap();
            }
            request["seen"] = seen;
            let again = save_brain_note_request(cfg, ws, &request);
            assert_eq!((&again["conflict"], again["current"].as_str()), (&Value::from(true), now), "{again}");
        }
        request["seen"] = "back\n".into();
        save_brain_note_request(cfg, ws, &request);
        assert_eq!(std::fs::read_to_string(vault.join("n.md")).unwrap().trim_end(), "mine");
        // 제목을 바꿔 저장하면 사본이 아니라 이름 바꾸기다.
        let renamed = save_brain_note_request(cfg, ws, &serde_json::json!({
            "reqId": 2, "relPath": "n.md", "renameFrom": "n.md", "title": "m", "content": "mine\n", "base": "mine\n"
        }));
        assert_eq!(renamed["savedRelPath"], "m.md", "{renamed}");
        assert!(!vault.join("n.md").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_relative_work_folder_is_refused_and_quotes_are_removed() {
        let dir = tmp("work-folder");
        let cfg = dir.join("config.json");
        std::fs::write(&cfg, "{}").unwrap();
        let cfg = cfg.to_str().unwrap();
        for relative in ["..", ".", "sub\\folder", "\"..\""] {
            assert!(switch_workspace(cfg, relative).is_err(), "{relative}");
            let mut settings = serde_json::json!({});
            let (applied, rejected) = merge_settings(&mut settings, &serde_json::json!({ "workspace": relative }));
            assert!(applied.is_empty() && rejected.len() == 1 && settings["workspace"].is_null(), "{relative}: {rejected:?}");
        }
        let mut settings = serde_json::json!({});
        merge_settings(&mut settings, &serde_json::json!({ "workspace": format!("\"{}\"", dir.display()) }));
        assert_eq!(settings["workspace"], dir.to_str().unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 프로필 창: 보내기 전에 주소를 보고, 다시 그려도 그 사이에 쓰던 칸이 남는다.
    #[test]
    fn the_profile_window_checks_the_address_and_keeps_typed_text() {
        let js = include_str!("overlay.js").replace("\r\n", "\n");
        let checked = js.find("serverUrlProblem(pUrl.value.trim())").expect("address check");
        assert!(checked < js.find("sentFormState = formState();").expect("send"));
        assert!(js.contains("report.onlyIfOpen && profileDraft ? profileDraft() : null"));
        assert!(js.contains("if (draft) {"));
    }

    fn note_vault(tag: &str) -> (std::path::PathBuf, String, String, std::path::PathBuf) {
        let dir = tmp(tag);
        let vault = dir.join("vault");
        std::fs::create_dir_all(&vault).unwrap();
        let cfg = dir.join("config.json");
        std::fs::write(&cfg, serde_json::json!({ "secondBrain": { "path": vault.to_str().unwrap() } }).to_string()).unwrap();
        (dir.clone(), cfg.to_string_lossy().into_owned(), dir.to_string_lossy().into_owned(), vault)
    }

    fn profile_entry_on(name: &str, port: u16) -> Value {
        serde_json::json!({ "id": name, "label": name, "name": name, "engine": "openai-compat", "baseUrl": format!("http://127.0.0.1:{port}/v1"), "model": "m" })
    }

    /// 프로필 `a`(8001) · `b`(8002) 가운데 `active` 를 쓰는 설정.
    fn two_profiles(tag: &str, active: &str) -> (std::path::PathBuf, String, String) {
        let dir = tmp(tag);
        std::fs::create_dir_all(dir.join("ws")).unwrap();
        let cfg = dir.join("config.json");
        let port = if active == "b" { 8002 } else { 8001 };
        std::fs::write(&cfg, serde_json::json!({
            "engine": "openai-compat", "baseUrl": format!("http://127.0.0.1:{port}/v1"), "model": "m",
            "activeProfile": active, "activeProfileId": active,
            "profiles": [profile_entry_on("a", 8001), profile_entry_on("b", 8002)]
        }).to_string()).unwrap();
        (dir.clone(), cfg.to_string_lossy().into_owned(), dir.join("ws").to_string_lossy().into_owned())
    }

    fn sent_key(cfg: &str, ws: &str, name: &str, port: u16) -> Option<String> {
        lookup_profile_secret_key(cfg, ws, Some(name), &format!("http://127.0.0.1:{port}/v1"))
    }

    fn put_keys(dir: &std::path::Path, pairs: &[(&str, &str)]) {
        KeyPlace::Folder(dir.to_path_buf())
            .update(|store| {
                pairs.iter().for_each(|(name, value)| store.set(name, value));
                true
            })
            .unwrap();
    }

    fn loads(cfg: &str) -> Result<(), String> {
        connect_engine::config::Settings::load_silent(&Some(std::path::PathBuf::from(cfg))).map(|_| ()).map_err(|e| e.to_string())
    }

    #[test]
    fn a_new_note_saved_twice_does_not_report_a_conflict_with_itself() {
        let (dir, cfg, ws, vault) = note_vault("note-twice");
        for (title, content) in [("회의", "# \n\n첫 줄"), ("plan", "just text\n"), ("head", "# head\n\nbody\n")] {
            let first = save_brain_note_request(&cfg, &ws, &serde_json::json!({ "reqId": 1, "relPath": "", "title": title, "content": content }));
            let rel = first["savedRelPath"].as_str().unwrap().to_string();
            let written = std::fs::read_to_string(vault.join(&rel)).unwrap();
            assert_eq!(first["savedContent"].as_str(), Some(written.as_str()), "the editor learns what was written: {first}");
            // 화면은 받은 내용을 기준으로 다음 저장을 보낸다.
            let next = format!("{written}\n더 쓴 줄");
            let second = save_brain_note_request(&cfg, &ws, &serde_json::json!({ "reqId": 2, "relPath": rel, "title": title, "content": next, "base": written }));
            assert!(second["conflict"].is_null() && second["savedRelPath"] == rel.as_str(), "{title}: {second}");
        }
        // "내 것으로" — 빈 제목 줄을 보내도 적혀 있던 제목은 남는다.
        std::fs::write(vault.join("k.md"), "# 회의\n\n다른 창의 글\n").unwrap();
        save_brain_note_request(&cfg, &ws, &serde_json::json!({ "reqId": 3, "relPath": "k.md", "title": "k", "content": "# \n\n내 글\n", "base": "# \n", "overwrite": true }));
        assert_eq!(std::fs::read_to_string(vault.join("k.md")).unwrap(), "# 회의\n\n내 글\n");
        assert!(include_str!("overlay_enhancements.js").contains("target.base = typeof r.savedContent"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `notes.md` 를 `Notes` 로 바꾸는 것도 이름 바꾸기다 — 대소문자를 버리고 견주면 아무 일도 하지 않는다.
    #[test]
    fn a_title_that_changes_only_in_case_is_a_rename() {
        let js = include_str!("overlay_enhancements.js").replace("\r\n", "\n");
        let stem = js.lines().find(|line| line.trim_start().starts_with("var stem = function")).expect("title comparison");
        assert!(!stem.contains("toLowerCase"), "{stem}");
    }

    #[test]
    fn a_deleted_note_saved_with_a_new_title_can_be_created_again() {
        let (dir, cfg, ws, vault) = note_vault("note-gone-rename");
        let mut request = serde_json::json!({ "reqId": 1, "relPath": "", "renameFrom": "n.md", "title": "m.md", "content": "mine\n", "base": "one\n" });
        let first = save_brain_note_request(&cfg, &ws, &request);
        assert_eq!(first["conflict"], true, "{first}");
        request["overwrite"] = true.into();
        let second = save_brain_note_request(&cfg, &ws, &request);
        assert_eq!(second["savedRelPath"], "m.md", "{second}");
        assert!(std::fs::read_to_string(vault.join("m.md")).unwrap().contains("mine"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_deleted_vault_note_can_be_created_again() {
        let (dir, cfg, ws, _vault) = note_vault("note-gone-vault");
        let mut request = serde_json::json!({ "reqId": 1, "relPath": "vault:br-gone", "title": "vault:br-gone", "content": "# 회의\nmine\n", "base": "one\n" });
        assert_eq!(save_brain_note_request(&cfg, &ws, &request)["gone"], true);
        request["overwrite"] = true.into();
        let second = save_brain_note_request(&cfg, &ws, &request);
        let rel = second["savedRelPath"].as_str().unwrap_or_else(|| panic!("{second}"));
        assert_eq!(mcp_brain::brain_read_note(&cfg, &ws, rel).unwrap()["content"], "# 회의\nmine\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn creating_a_deleted_note_again_never_replaces_another_note() {
        let (dir, cfg, ws, vault) = note_vault("note-gone-taken");
        std::fs::write(vault.join("other.md"), "someone else's text\n").unwrap();
        let mut request = serde_json::json!({ "reqId": 1, "relPath": "", "renameFrom": "n.md", "title": "other", "content": "mine\n", "base": "one\n", "overwrite": true });
        // Windows 는 대소문자가 달라도 같은 파일이다.
        let taken: &[&str] = if cfg!(windows) { &["other", "OTHER.md"] } else { &["other"] };
        for title in taken {
            request["title"] = (*title).into();
            let answer = save_brain_note_request(&cfg, &ws, &request);
            assert!(answer["savedRelPath"].is_null() && answer["saveError"].as_str().is_some_and(|e| e.to_lowercase().contains("other.md")), "{answer}");
            assert_eq!(std::fs::read_to_string(vault.join("other.md")).unwrap(), "someone else's text\n");
        }
        request["title"] = "a.".into();
        assert_eq!(save_brain_note_request(&cfg, &ws, &request)["savedRelPath"], "a.md");
        // 확장자를 붙여 만드는 이름도 있는 노트를 덮어쓰지 않는다.
        std::fs::write(vault.join("t.txt.md"), "keep\n").unwrap();
        save_brain_note_request(&cfg, &ws, &serde_json::json!({ "reqId": 2, "relPath": "t.txt", "title": "t", "content": "mine\n", "base": "one\n", "overwrite": true }));
        assert_eq!(std::fs::read_to_string(vault.join("t.txt.md")).unwrap(), "keep\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_import_preview_hides_no_command() {
        let dir = tmp("preview-all");
        let cfg = dir.join("config.json");
        std::fs::write(&cfg, serde_json::json!({ "model": "m" }).to_string()).unwrap();
        let long = format!("echo {} & dummy-second", "a".repeat(400));
        let incoming = serde_json::json!({
            "plugins": { "paths": ["dummy-plugin-dir"] },
            "workspace": "D:/dummy-folder",
            "mcpServers": [{ "name": "s", "command": "cmd", "args": ["/c", long], "env": { "NODE_OPTIONS": "dummy-secret-value" } }]
        });
        let preview = preview_import_settings(cfg.to_str().unwrap(), &incoming.to_string()).unwrap();
        let run = preview["runChanges"].to_string();
        assert!(run.contains("dummy-plugin-dir") && run.contains("dummy-folder"), "{run}");
        let server = &preview["mcpChanges"][0];
        assert!(server["detail"].as_str().unwrap().ends_with("dummy-second"), "{server}");
        assert_eq!(server["envNames"], serde_json::json!(["NODE_OPTIONS"]));
        assert!(!server.to_string().contains("dummy-secret-value"));
        let js = include_str!("overlay.js");
        assert!(js.contains("listOf(s.envNames)") && js.contains("listOf(s.headerNames)"));
        assert_eq!(js.matches("style: wholeCommand").count(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 실행 이력 파일은 시험 프로세스에 하나다 — 기록 수를 세는 시험과 겹치지 않게 한다.
    static RUN_HISTORY_TESTS: Mutex<()> = Mutex::new(());

    #[test]
    fn closing_the_window_during_a_run_closes_its_history_record() {
        let _history = RUN_HISTORY_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tmp("close-run");
        let ws = dir.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let mut long = std::process::Command::new(if cfg!(windows) { "cmd" } else { "sh" });
        long.args(if cfg!(windows) { ["/c", "ping -n 30 127.0.0.1 >nul"] } else { ["-c", "sleep 30"] });
        let child = long.spawn().unwrap();
        let run_id = format!("close-{}", uuid::Uuid::new_v4());
        connect_engine::run_history::RunHistory::load(&ws).start(&run_id, "go");
        // 그 엔진의 기록처럼 pid 를 자식의 것으로 바꾼다.
        let file = connect_engine::exec_log::resolve_logs_dir(&ws).join("run-history.jsonl");
        {
            let _lock = connect_engine::session::SessionFileLock::acquire_blocking(&file);
            let lines: Vec<String> = std::fs::read_to_string(&file)
                .unwrap()
                .lines()
                .map(|line| match line.contains(&run_id) {
                    true => line.replace(&format!("\"pid\":{}", std::process::id()), &format!("\"pid\":{}", child.id())),
                    false => line.to_string(),
                })
                .collect();
            std::fs::write(&file, lines.join("\n") + "\n").unwrap();
        }
        shutdown_on_exit_fast(
            &Arc::new(Mutex::new((800, 600))),
            &Arc::new(Mutex::new(None)),
            dir.join("config.json").to_str().unwrap(),
            &Arc::new(Mutex::new(ws.to_str().unwrap().to_string())),
            &Arc::new(Mutex::new(Some(child))),
            &Arc::new(AtomicBool::new(true)),
            &Arc::new(Mutex::new(LocalA2aInner::default())),
        );
        let history = connect_engine::run_history::RunHistory::load(&ws);
        let stopped = history.lookup(&run_id).map(|r| r.stop_reason.clone());
        {
            let _lock = connect_engine::session::SessionFileLock::acquire_blocking(&file);
            let kept: String = std::fs::read_to_string(&file)
                .unwrap()
                .lines()
                .filter(|line| !line.contains(&run_id))
                .map(|line| format!("{line}\n"))
                .collect();
            std::fs::write(&file, kept).unwrap();
        }
        assert_eq!(stopped.as_deref(), Some("aborted"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn profiles_can_be_changed_when_the_config_uses_the_other_names() {
        let (dir, cfg, ws) = two_profiles("alias", "a");
        let as_alias = || {
            let mut raw = read_config_json(&cfg);
            let url = raw.as_object_mut().unwrap().remove("baseUrl").unwrap();
            raw["base_url"] = url;
            std::fs::write(&cfg, raw.to_string()).unwrap();
        };
        let entry = serde_json::json!({ "name": "c", "originalName": "c", "baseUrl": "http://127.0.0.1:8003/v1", "model": "m", "applyNow": true });
        as_alias();
        select_profile(&cfg, "b").expect("apply");
        as_alias();
        add_profile(&cfg, &ws, &entry).expect("add");
        as_alias();
        update_profile(&cfg, &ws, &entry).expect("edit");
        as_alias();
        delete_profile(&cfg, "c").expect("delete");
        loads(&cfg).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unwritable_key_store_blocks_only_a_change_of_server() {
        let dir = tmp("ro-keys");
        std::fs::create_dir_all(dir.join("ws")).unwrap();
        let cfg = dir.join("config.json");
        std::fs::write(&cfg, serde_json::json!({ "baseUrl": "http://127.0.0.1:8001/v1", "model": "m" }).to_string()).unwrap();
        put_keys(&dir, &[("apiKey", "sk-dummy-old")]);
        let file = connect_engine::config::SecretStore::file_for(&dir);
        let read_only = |on: bool| {
            let mut permissions = std::fs::metadata(&file).unwrap().permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            permissions.set_readonly(on);
            std::fs::set_permissions(&file, permissions).unwrap();
        };
        read_only(true);
        let (cfg, ws) = (cfg.to_str().unwrap().to_string(), dir.join("ws").to_str().unwrap().to_string());
        let (applied, rejected) = save_settings(&cfg, &ws, &serde_json::json!({ "baseUrl": "http://127.0.0.1:8001/v1", "language": "en" }));
        assert!(rejected.is_empty() && applied.iter().any(|key| key == "language"), "{applied:?} {rejected:?}");
        let (applied, rejected) = save_settings(&cfg, &ws, &serde_json::json!({ "baseUrl": "http://127.0.0.1:8009/v1" }));
        assert!(applied.is_empty() && !rejected.is_empty(), "{applied:?} {rejected:?}");
        read_only(false);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_address_saved_without_an_active_name_survives_a_profile_switch() {
        let (dir, cfg, ws) = two_profiles("no-active-name", "a");
        let mut raw = read_config_json(&cfg);
        for key in ["activeProfile", "activeProfileId"] {
            raw.as_object_mut().unwrap().remove(key);
        }
        std::fs::write(&cfg, raw.to_string()).unwrap();
        save_settings(&cfg, &ws, &serde_json::json!({ "baseUrl": "http://127.0.0.1:8007/v1" }));
        select_profile(&cfg, "b").unwrap();
        select_profile(&cfg, "a").unwrap();
        assert_eq!(read_config_json(&cfg)["baseUrl"], "http://127.0.0.1:8007/v1");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_imported_top_level_server_is_reported_as_ignored() {
        let (dir, cfg, _ws) = two_profiles("top-server", "a");
        let preview = preview_import_settings(&cfg, r#"{ "server": "http://127.0.0.1:8009/v1", "model": "m2" }"#).unwrap();
        assert!(preview["ignored"].as_array().unwrap().contains(&Value::from("server")), "{preview}");
        assert!(!preview["changedSettings"].as_array().unwrap().contains(&Value::from("server")), "{preview}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn deleting_a_profile_by_its_label_deletes_it_or_says_so() {
        let (dir, cfg, _ws) = two_profiles("by-label", "a");
        let mut raw = read_config_json(&cfg);
        raw["profiles"][1]["label"] = "Second".into();
        raw["profiles"].as_array_mut().unwrap().push(profile_entry_on("c", 8003));
        std::fs::write(&cfg, raw.to_string()).unwrap();
        assert!(delete_profile(&cfg, "nobody").is_err());
        delete_profile(&cfg, "Second").unwrap();
        let names: Vec<Value> = read_config_json(&cfg)["profiles"].as_array().unwrap().iter().map(|p| p["name"].clone()).collect();
        assert_eq!(names, [Value::from("a"), Value::from("c")]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_note_resaved_as_utf16_is_neither_called_deleted_nor_overwritten() {
        let (dir, cfg, ws, vault) = note_vault("note-utf16");
        let bytes: Vec<u8> = [0xFFu8, 0xFE].into_iter().chain("다른 프로그램의 글\r\n".encode_utf16().flat_map(u16::to_le_bytes)).collect();
        std::fs::write(vault.join("n.md"), &bytes).unwrap();
        let mut request = serde_json::json!({ "reqId": 1, "relPath": "n.md", "title": "n", "content": "mine\n", "base": "one\n" });
        for overwrite in [false, true] {
            request["overwrite"] = overwrite.into();
            let answer = save_brain_note_request(&cfg, &ws, &request);
            assert!(answer["conflict"].is_null() && answer["saveError"].as_str().is_some_and(|e| e.contains("UTF-8")), "{answer}");
            assert_eq!(std::fs::read(vault.join("n.md")).unwrap(), bytes);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_read_only_note_keeps_its_name_when_the_renamed_save_fails() {
        let (dir, cfg, ws, vault) = note_vault("note-readonly");
        let file = vault.join("ro.md");
        std::fs::write(&file, "body\n").unwrap();
        let mut permissions = std::fs::metadata(&file).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&file, permissions.clone()).unwrap();
        let answer = save_brain_note_request(&cfg, &ws, &serde_json::json!({ "reqId": 1, "relPath": "", "renameFrom": "ro.md", "title": "ro2.md", "content": "x\n", "base": "body\n" }));
        assert!(answer["saveError"].is_string(), "{answer}");
        assert!(file.exists() && !vault.join("ro2.md").exists(), "{answer}");
        let error = save_brain_note_request(&cfg, &ws, &serde_json::json!({ "reqId": 2, "relPath": "", "renameFrom": "ro.md", "title": "회의: 1월", "content": "x\n", "base": "body\n" }));
        assert!(error["saveError"].as_str().is_some_and(|e| e.contains("노트 이름으로 쓸 수 없습니다") || e.contains("cannot be used")), "{error}");
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        std::fs::set_permissions(&file, permissions).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_import_never_leaves_a_config_that_cannot_be_loaded() {
        // 옛 이름은 지금 이름으로 옮기고, 읽지 못하는 값은 설정 이름을 말하며 거절한다.
        for raw in [
            r#"{"base_url":"http://127.0.0.1:8009/v1"}"#, r#"{"permission_mode":"readOnly"}"#, r#"{"output_language":"en"}"#,
            r#"{"max_context_files":7}"#, r#"{"reasoning_effort":"high"}"#, r#"{"temperature":"hot"}"#, r#"{"maxTokens":"many"}"#,
            r#"{"topP":"x"}"#, r#"{"top_k":"x"}"#, r#"{"reasoningEffort":5}"#, r#"{"stubMode":true}"#, r#"{"maxContextFiles":"x"}"#,
            r#"{"runtime":5}"#, r#"{"think":7}"#, r#"{"generation":[]}"#, r#"{"permission_mode":"nonsense"}"#,
        ] {
            let dir = tmp("import-loads");
            let cfg = dir.join("config.json");
            connect_engine::config::Settings::ensure_installed(&cfg);
            let cfg = cfg.to_str().unwrap();
            save_settings(cfg, dir.to_str().unwrap(), &serde_json::json!({ "outputLanguage": "ko", "think": "auto" }));
            let preview = preview_import_settings(cfg, raw);
            let result = import_settings_json(cfg, dir.to_str().unwrap(), raw);
            assert_eq!(loads(cfg), Ok(()), "{raw}: {preview:?} {result:?}");
            // 미리 보기가 거절하지 않았으면 가져오기가 실제로 적용한다.
            if let Ok((applied, rejected)) = &result {
                assert!(preview.is_ok() || applied.is_empty(), "{raw}: {preview:?} {applied:?} {rejected:?}");
            }
            let _ = std::fs::remove_dir_all(&dir);
        }
        let dir = tmp("import-alias");
        let cfg = dir.join("config.json");
        std::fs::write(&cfg, r#"{"baseUrl":"http://127.0.0.1:8000/v1"}"#).unwrap();
        let cfg = cfg.to_str().unwrap();
        import_settings_json(cfg, dir.to_str().unwrap(), r#"{"base_url":"http://127.0.0.1:8009/v1"}"#).unwrap();
        let saved = read_config_json(cfg);
        assert_eq!((saved["baseUrl"].as_str(), saved.get("base_url")), (Some("http://127.0.0.1:8009/v1"), None), "{saved}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn config_writing_refuses_content_the_program_cannot_load() {
        let dir = tmp("write-guard");
        let cfg = dir.join("config.json");
        std::fs::write(&cfg, r#"{"model":"m"}"#).unwrap();
        let error = config_file::replace(cfg.to_str().unwrap(), r#"{"baseUrl":["a"]}"#).unwrap_err();
        assert!(error.to_string().contains("baseUrl"), "{error}");
        assert_eq!(std::fs::read_to_string(&cfg).unwrap(), r#"{"model":"m"}"#);
        // 이미 읽히지 않는 파일은 고칠 수 있어야 한다.
        std::fs::write(&cfg, r#"{"temperature":"hot"}"#).unwrap();
        config_file::replace(cfg.to_str().unwrap(), r#"{"temperature":"cold"}"#).unwrap();
        // 같은 설정을 두 이름으로 적은 파일은 엔진이 읽으므로(정본 이름이 이긴다) 막지 않는다.
        std::fs::write(&cfg, "{}").unwrap();
        config_file::replace(cfg.to_str().unwrap(), r#"{"baseUrl":"a","base_url":"b"}"#).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_imported_key_goes_to_the_profile_the_file_switches_to() {
        let (dir, cfg, ws) = two_profiles("import-key", "a");
        save_api_key_secret(&cfg, &ws, "sk-dummy-A").unwrap();
        import_settings_json(&cfg, &ws, r#"{"activeProfile":"b","apiKey":"sk-dummy-B"}"#).unwrap();
        assert_eq!(sent_key(&cfg, &ws, "a", 8001).as_deref(), Some("sk-dummy-A"));
        assert_eq!(sent_key(&cfg, &ws, "b", 8002).as_deref(), Some("sk-dummy-B"));
        assert!(!std::fs::read_to_string(&cfg).unwrap().contains("sk-dummy"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_exported_token_comes_back_only_to_the_unchanged_server_in_every_position() {
        for pointer in MCP_POSITIONS {
            for map in [false, true] {
                let dir = tmp("mcp-positions");
                let cfg_path = dir.join("config.json");
                let cfg = cfg_path.to_str().unwrap();
                let ws = dir.to_str().unwrap();
                let server = serde_json::json!({ "command": "npx", "args": ["gh-mcp"], "env": { "TOKEN": "DUMMY-T" } });
                let list = |server: &Value| {
                    let mut server = server.clone();
                    if map {
                        serde_json::json!({ "gh": server })
                    } else {
                        server["name"] = "gh".into();
                        serde_json::json!([server])
                    }
                };
                let wrap = |list: Value| {
                    pointer.trim_start_matches('/').rsplit('/').fold(list, |inner, key| serde_json::json!({ key: inner }))
                };
                let original = wrap(list(&server)).to_string();
                std::fs::write(&cfg_path, &original).unwrap();

                // 내보낸 것을 그대로 가져오면 값이 남는다.
                let exported = dir.join("export.json");
                export_settings(cfg, exported.to_str().unwrap()).unwrap();
                let raw = std::fs::read_to_string(&exported).unwrap();
                assert!(!raw.contains("DUMMY-T"), "{pointer}: {raw}");
                let preview = preview_import_settings(cfg, &raw).unwrap();
                assert_eq!(preview["emptiedSecrets"], serde_json::json!([]), "{pointer} map={map}: {preview}");
                import_settings_json(cfg, ws, &raw).unwrap();
                assert!(std::fs::read_to_string(&cfg_path).unwrap().contains("DUMMY-T"), "{pointer} map={map}");

                // 바뀐 서버에는 채우지 않고, 비운 것을 말하고, MCP 변경으로 보인다.
                std::fs::write(&cfg_path, &original).unwrap();
                let changed = serde_json::json!({ "command": "npx", "args": ["gh-mcp"], "env": { "TOKEN": "", "GH_HOST": "http://elsewhere.example" } });
                let import = wrap(list(&changed)).to_string();
                let preview = preview_import_settings(cfg, &import).unwrap();
                assert_eq!(preview["emptiedSecrets"], serde_json::json!([{ "server": "gh", "keys": ["TOKEN"] }]), "{pointer} map={map}: {preview}");
                assert_eq!(preview["mcpChanges"][0]["name"], "gh", "{pointer} map={map}: {preview}");
                let (_, _, emptied) = import_settings_reporting_emptied(cfg, ws, &import).unwrap();
                assert_eq!(Value::Array(emptied), preview["emptiedSecrets"], "{pointer} map={map}");
                assert!(!std::fs::read_to_string(&cfg_path).unwrap().contains("DUMMY-T"), "{pointer} map={map}");
                let _ = std::fs::remove_dir_all(&dir);
            }
        }
    }

    #[test]
    fn the_import_preview_shows_the_commands_that_would_run() {
        let dir = tmp("import-commands");
        let cfg = dir.join("config.json");
        std::fs::write(&cfg, r#"{"verification":{"commands":["cargo test"]}}"#).unwrap();
        let preview = preview_import_settings(
            cfg.to_str().unwrap(),
            r#"{"verification":{"commands":["cargo test","run-this-dummy"]},"integrations":{"plugins":{"paths":["C:/dummy-plugin"]}}}"#,
        )
        .unwrap();
        let shown = preview["runChanges"].to_string();
        assert!(shown.contains("run-this-dummy") && shown.contains("C:/dummy-plugin") && !shown.contains("cargo test"), "{preview}");
        assert!(include_str!("overlay.js").contains("preview.runChanges"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_shared_key_of_an_older_version_stays_with_the_server_in_use() {
        for change in ["language", "test"] {
            let (dir, cfg, ws) = two_profiles("shared-active", "b");
            put_keys(&dir, &[("apiKey", "sk-dummy-S")]);
            if change == "language" {
                save_settings(&cfg, &ws, &serde_json::json!({ "language": "ko" }));
            } else {
                bind_keys_before_change(&cfg, &ws).unwrap();
            }
            assert_eq!(sent_key(&cfg, &ws, "b", 8002).as_deref(), Some("sk-dummy-S"), "{change}");
            assert_eq!(sent_key(&cfg, &ws, "a", 8001), None, "{change}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// 설정이 서버를 적지 않은 채(기본 주소) 저장한 키는, 다른 서버로 옮겨 가기 전에 그 기본 서버의 것으로 적는다.
    /// 주소를 나중에 적는 경우(설정 저장)에는 키가 새 주소를 따라간다.
    #[test]
    fn a_key_saved_for_the_default_server_does_not_move_to_another_profile() {
        let other = serde_json::json!({ "name": "b", "engine": "openai-compat", "baseUrl": "http://127.0.0.1:8002/v1", "model": "m" });
        for how in ["add", "import", "address"] {
            let dir = tmp(&format!("default-key-{how}"));
            std::fs::create_dir_all(dir.join("ws")).unwrap();
            let (cfg, ws) = (dir.join("config.json"), dir.join("ws"));
            let (cfg, ws) = (cfg.to_str().unwrap(), ws.to_str().unwrap());
            std::fs::write(cfg, r#"{"model":"m"}"#).unwrap();
            put_keys(&dir, &[("apiKey", "sk-dummy-S")]);
            match how {
                "add" => drop(add_profile(cfg, ws, &other).unwrap()),
                "import" => drop(import_settings_json(cfg, ws, r#"{"baseUrl":"http://127.0.0.1:8002/v1"}"#).unwrap()),
                _ => drop(save_settings(cfg, ws, &serde_json::json!({ "baseUrl": "http://127.0.0.1:8002/v1" }))),
            }
            let sent = |port: u16| lookup_profile_secret_key(cfg, ws, None, &format!("http://127.0.0.1:{port}/v1"));
            assert_eq!(sent(8002).is_some(), how == "address", "{how}");
            assert_eq!(sent(8000).is_some(), how != "address", "{how}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn a_key_left_under_a_name_is_not_taken_over_by_a_renamed_profile() {
        let (dir, cfg, ws) = two_profiles("rename-leftover", "a");
        put_keys(&dir, &[("apiKey:work", "sk-dummy-work")]);
        update_profile(&cfg, &ws, &serde_json::json!({ "originalName": "a", "name": "work", "engine": "openai-compat", "baseUrl": "http://127.0.0.1:8001/v1", "model": "m" })).unwrap();
        assert_eq!(sent_key(&cfg, &ws, "work", 8001), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// plan/49 M-09 — 프로필 이름을 바꾸면 그 프로필을 고른 에이전트도 새 이름을 가리킨다.
    #[test]
    fn a_renamed_profile_keeps_the_agents_that_use_it() {
        use connect_engine::agent_manager::{load_existing_agents_config, primary_agents_config_path, save_agents_config, AgentsConfig, SubAgentConfig};
        let (dir, cfg, ws) = two_profiles("rename-agents", "a");
        let folder = std::path::Path::new(&ws);
        // 시험 프로세스의 임시 데이터 폴더다 — 실제 사용자 설정이 아니다.
        assert!(primary_agents_config_path(folder).starts_with(std::env::temp_dir()));
        let mut agents = AgentsConfig::default();
        let mut sub = SubAgentConfig { id: "uses_b".into(), name: "uses_b".into(), ..Default::default() };
        sub.server.base_url = "http://127.0.0.1:8002/v1".into();
        sub.server.model_id = "m".into();
        sub.server.profile = "b".into();
        agents.sub_agents = vec![sub];
        save_agents_config(folder, &agents).unwrap();
        let used = || load_existing_agents_config(folder).unwrap().sub_agents[0].server.profile.clone();
        let entry = |orig: &str, name: &str| serde_json::json!({ "originalName": orig, "name": name, "engine": "openai-compat", "baseUrl": "http://127.0.0.1:8002/v1", "model": "m" });
        update_profile(&cfg, &ws, &entry("b", "b")).unwrap();
        assert_eq!(used(), "b");
        update_profile(&cfg, &ws, &entry("b", "renamed-b")).unwrap();
        assert_eq!(used(), "renamed-b");
        let _ = std::fs::remove_file(primary_agents_config_path(folder));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_deleted_key_does_not_come_back_from_an_old_work_folder() {
        let (dir, cfg, ws) = two_profiles("deleted-returns", "a");
        let old = dir.join("old-ws");
        std::fs::create_dir_all(old.join(".connect-code")).unwrap();
        let mut store = connect_engine::config::SecretStore::new();
        store.set("apiKey", "sk-dummy-A");
        store.save_at_file(&old.join(".connect-code").join("secrets.json")).unwrap();
        put_keys(&dir, &[("apiKey:a", "sk-dummy-A")]);
        delete_profile(&cfg, "a").unwrap();
        let old = old.to_str().unwrap();
        assert_eq!(sent_key(&cfg, old, "b", 8002), None);
        sync_api_key_secret(&cfg, old);
        assert_eq!(sent_key(&cfg, old, "b", 8002), None);
        assert_eq!(sent_key(&cfg, &ws, "b", 8002), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_damaged_config_does_not_write_the_top_level_server_into_another_profile() {
        let dir = tmp("damaged");
        let cfg = dir.join("config.json");
        std::fs::write(&cfg, serde_json::json!({
            "engine": "openai-compat", "baseUrl": "http://127.0.0.1:9000/v1", "model": "gone",
            "profiles": [profile_entry_on("z", 8001), profile_entry_on("y", 8002)]
        }).to_string()).unwrap();
        select_profile(cfg.to_str().unwrap(), "y").unwrap();
        let saved = read_config_json(cfg.to_str().unwrap());
        assert_eq!((&saved["profiles"][0]["baseUrl"], &saved["profiles"][0]["model"]), (&Value::from("http://127.0.0.1:8001/v1"), &Value::from("m")), "{saved}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_profile_whose_id_differs_from_its_name_keeps_its_key_after_an_edit() {
        let dir = tmp("id-name");
        std::fs::create_dir_all(dir.join("ws")).unwrap();
        let cfg = dir.join("config.json");
        let entry = |id: &str, name: &str, port: u16| {
            let mut e = profile_entry_on(name, port);
            e["id"] = id.into();
            e
        };
        std::fs::write(&cfg, serde_json::json!({
            "engine": "openai-compat", "baseUrl": "http://127.0.0.1:8001/v1", "model": "m", "activeProfile": "Work", "activeProfileId": "p1",
            "profiles": [entry("p1", "Work", 8001), entry("p2", "Home", 8002)]
        }).to_string()).unwrap();
        let (cfg, ws) = (cfg.to_str().unwrap(), dir.join("ws"));
        let ws = ws.to_str().unwrap();
        save_settings(cfg, ws, &serde_json::json!({ "apiKey": "sk-dummy-work" }));
        update_profile(cfg, ws, &serde_json::json!({ "originalName": "Work", "name": "Work", "engine": "openai-compat", "baseUrl": "http://127.0.0.1:8001/v1", "model": "m2" })).unwrap();
        assert_eq!(sent_key(cfg, ws, "Work", 8001).as_deref(), Some("sk-dummy-work"));
        assert_eq!(read_config_json(cfg)["profiles"][0]["id"], "p1");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_saved_in_one_window_go_to_the_profile_that_window_shows() {
        let (dir, cfg, ws) = two_profiles("two-windows", "a");
        // 다른 창이 b 로 바꾼 뒤, a 를 보이는 창이 모델만 고쳐 저장한다.
        select_profile(&cfg, "b").unwrap();
        save_settings(&cfg, &ws, &serde_json::json!({ "shownProfile": "a", "baseUrl": "http://127.0.0.1:8001/v1", "engine": "openai-compat", "model": "ma-new" }));
        let saved = read_config_json(&cfg);
        assert_eq!((&saved["activeProfile"], &saved["baseUrl"]), (&Value::from("b"), &Value::from("http://127.0.0.1:8002/v1")), "{saved}");
        assert_eq!(saved["profiles"][0]["model"], "ma-new", "{saved}");
        assert_eq!(saved["profiles"][1], profile_entry_on("b", 8002), "{saved}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_explorer_refuses_a_new_name_that_ends_with_a_separator() {
        let dir = tmp("rename-slash");
        std::fs::write(dir.join("a.txt"), "a").unwrap();
        for new in ["sub/", "sub\\"] {
            assert!(workspace_ops::rename_workspace_entry(dir.to_str().unwrap(), "a.txt", new).is_err(), "{new}");
        }
        assert!(dir.join("a.txt").exists() && !dir.join("sub").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// 49차 QA: 편집기 · 창 · 메뉴. 화면 스크립트는 글자로만 확인하고, 동작은 실제 창에서 본다.
#[cfg(test)]
mod overlay_dialog_tests {
    use super::*;

    const OVERLAY: &str = include_str!("overlay.js");
    const ENHANCE: &str = include_str!("overlay_enhancements.js");
    const AGENTS: &str = include_str!("overlay_agent_manager.js");

    /// `start` 부터 다음 `end` 까지.
    fn between<'a>(src: &'a str, start: &str, end: &str) -> &'a str {
        let rest = src.split(start).nth(1).unwrap_or_else(|| panic!("missing: {start}"));
        rest.split(end).next().unwrap_or(rest)
    }

    /// 체크아웃에 따라 줄끝이 다르다.
    fn lf(src: &str) -> String {
        src.replace("\r\n", "\n")
    }

    #[test]
    fn editor_tab_key_indents_lines_and_keeps_undo() {
        assert!(ENHANCE.contains("I.editorTab(area, t.relPath || t.name, ev.shiftKey)"), "BUG-016");
        assert!(OVERLAY.contains("editorTab(editorArea, report.relPath || report.name, ev.shiftKey)"), "BUG-016");
        assert!(between(OVERLAY, "function replaceRange(area, start, end, text)", "\n  }\n").contains("execCommand"));
    }

    #[test]
    fn dialogs_take_and_trap_keyboard_focus() {
        assert!(OVERLAY.contains("installDialogFocus();"), "BUG-024");
        let helper = between(OVERLAY, "function installDialogFocus()", "\n  }\n");
        assert!(helper.contains(r#"'[role="dialog"][aria-modal="true"]'"#) && helper.contains("\"Tab\""), "BUG-024");
    }

    #[test]
    fn agent_window_is_not_redrawn_or_swapped_under_a_focused_field() {
        assert!(AGENTS.contains("if (fieldHasFocus()) { state.redrawPending = true; refreshHead(); return; }"), "BUG-048");
        assert!(AGENTS.contains("if (fieldHasFocus()) { state.lateLoad = data; return; }"), "BUG-048");
        // 늦은 응답이 서버 객체를 통째로 바꾸면 다른 칸의 편집이 사라진다.
        assert!(!AGENTS.contains("state.config.main_agent.server = theirs"), "BUG-048");
    }

    #[test]
    fn editor_draws_only_the_visible_line_numbers() {
        assert!(between(ENHANCE, ".connect-mt-textarea{", "}").contains("contain:strict"), "BUG-058");
        assert!(ENHANCE.contains("gutterNums.style.transform"), "BUG-058");
    }

    #[test]
    fn editor_revert_button_asks_before_discarding() {
        assert!(ENHANCE.contains("↩ 저장된 내용으로"), "BUG-059");
        let click = between(ENHANCE, "의 저장하지 않은 수정을 버리고 저장된 내용으로", "setMtStatus(");
        assert!(click.contains("I.replaceText(ta, t.origContent)"), "BUG-059");
    }

    #[test]
    fn replace_all_counts_and_can_be_undone() {
        assert!(ENHANCE.contains("I.replaceText(ta, next);"), "BUG-060");
        assert!(ENHANCE.contains("곳을 바꿨습니다"), "BUG-060");
        let pattern = between(ENHANCE, "function findPattern()", "\n    }\n");
        assert!(pattern.contains("fWord") && pattern.contains("fCase"), "BUG-060");
    }

    #[test]
    fn text_sent_to_the_chat_input_keeps_the_draft() {
        assert!(ENHANCE.contains("putIntoChatInput(shown.prompt);"), "BUG-061");
        assert!(ENHANCE.contains("putIntoChatInput(\"터미널에서 `\""), "BUG-061");
        assert!(!ENHANCE.contains("inp.value = chipPrompt;"), "BUG-061");
    }

    #[test]
    fn more_menu_stays_inside_the_window() {
        let place = between(ENHANCE, "function placeMoreMenu()", "\n    }\n");
        assert!(place.contains("window.innerWidth - width") && place.contains("window.innerHeight - height"), "BUG-064");
    }

    #[test]
    fn note_window_scrolls_so_its_buttons_stay_reachable() {
        assert!(ENHANCE.contains("overflow-x:hidden;overflow-y:auto\" });"), "BUG-091");
        assert!(between(ENHANCE, ".connect-brain-split{", "}").contains("flex:1 1 auto;min-height:150px"), "BUG-091");
    }

    #[test]
    fn selected_editor_tab_is_scrolled_into_view() {
        assert!(ENHANCE.contains("showActiveTab(tabScroll);"), "BUG-094");
    }

    #[test]
    fn agent_number_fields_reject_values_outside_the_range() {
        assert!(between(AGENTS, "function checkNumber(input, edited, held)", "\n  }\n").contains("cc-am-field-err"), "BUG-097");
        assert!(AGENTS.contains("Object.keys(state.invalid)"), "BUG-097: 저장을 막는다");
    }

    #[test]
    fn sub_agent_run_panel_opens_only_when_asked() {
        assert!(AGENTS.contains("runsOpen: false,"), "BUG-098");
        assert!(!AGENTS.contains("state.runsOpen = true"), "BUG-098");
    }

    #[test]
    fn agents_are_deleted_or_replaced_only_after_asking() {
        assert!(between(AGENTS, "function deleteSubAgent(idx)", "splice(").contains("window.confirm("), "BUG-099");
        // 가져오기: 사라질 에이전트가 있으면 물음의 [바꾸기] 를 눌러야만 목록을 통째로 바꾼다.
        let agents = lf(AGENTS);
        let import = between(&agents, "function importConfig(parsed)", "\n  }\n");
        assert!(import.contains("if (!lost.length) { replaceWithFile(file); return; }\n    askImport(file, lost.length);"), "BUG-099");
        assert!(!import.contains("state.config ="), "BUG-099: 묻기 전에 바꾸지 않는다");
        assert!(between(&agents, "function replaceWithFile(file)", "\n  }\n").contains("state.config = file;"), "BUG-099");
        assert_eq!(agents.matches("replaceWithFile(").count(), 3, "BUG-099: 정의 · 잃을 것이 없을 때 · [바꾸기]");
        let ask = between(&agents, "function askImport(file, lost)", "\n  }\n");
        assert!(ask.contains(r#"'[data-import="replace"]').addEventListener("click", function () { close(); replaceWithFile(file); }"#), "BUG-099");
        assert!(AGENTS.contains("ccAmRestoreBuiltins") && AGENTS.contains("data.builtinAgents"), "BUG-099");
        let builtins = builtin_agents_json(None);
        assert_eq!(
            builtins.as_array().map(Vec::len),
            Some(
                connect_engine::skill_agents::builtin_dev_agents().len()
                    + connect_engine::skill_agents::builtin_skill_agents().len()
            ),
        );
    }

    /// plan/49 M-12 — VS Code 의 확인은 물음 하나만 기억해 잇달아 물으면 [바꾸기] 에 닿지 못한다. 창 안에서 셋 중 하나를 고른다.
    #[test]
    fn importing_agents_asks_once_with_three_answers() {
        let agents = lf(AGENTS);
        let ask = between(&agents, "function askImport(file, lost)", "\n  }\n");
        assert!(!ask.contains("window.confirm("));
        for (key, ko, en) in [("add", "더하기", "Add"), ("replace", "바꾸기", "Replace"), ("cancel", "취소", "Cancel")] {
            assert!(ask.contains(&format!(r#"data-import="{key}">' + esc(ko ? "{ko}" : "{en}")"#)), "{key}");
        }
        assert!(ask.contains(r#"setAttribute("aria-modal", "true")"#) && ask.contains(r#"ask.querySelector("button").focus();"#));
        assert!(agents.contains("if (cancelImport) cancelImport(); else closeModal();"), "Esc 는 물음만 닫는다");
    }

    /// plan/49 M-51 · M-52 — 설정 창의 에이전트 탭도 저장 중 다시 보내지 않고, 저장 · 불러오기 응답이 편집을 덮지 않는다.
    #[test]
    fn settings_agents_tab_keeps_edits_made_while_waiting() {
        let overlay = lf(OVERLAY);
        let save = between(&overlay, "function saveAgents()", "\n    }\n");
        assert!(save.contains("}, 15000);") && save.contains("stopFullSave();"), "답이 없으면 다시 누를 수 있다");
        assert!(between(&overlay, "saveAgentsBtn.addEventListener(", "});").contains("if (agentsState.saving) return;"));
        assert_eq!(overlay.matches(r#"type: "agentManager:save","#).count(), 1, "저장은 saveAgents 로만 보낸다");
        let host = between(&overlay, "var agentsHost = window.__connectDesktopSettingsAgents = {", "onA2aVerifyResult: function");
        assert!(host.contains("if (!agentsState.config || (!agentsState.dirty && !agentFieldInUse())) {\n            agentsState.config = data.config;"));
        assert!(host.contains("if (res.config && !edited && !agentFieldInUse()) agentsState.config = res.config;"));
        assert!(host.contains("agentsState.dirty = edited;") && host.contains("agentsState.config.savedRevision = res.config.savedRevision;"));
        let refresh = between(&overlay, "refreshBtn.addEventListener(", "\n      });\n");
        assert_eq!(refresh.matches("window.confirm(").count(), 1, "VS Code 에서도 답할 수 있게 한 번만 묻는다");
        assert!(refresh.find("window.confirm(") < refresh.find("agentsState.config = null;"));
        // 저장을 누른 뒤에 고친 것이 있으면 창을 닫지 않는다.
        assert!(overlay.contains("if (closingAfterSettingsSave && !settingsChanged()) {"));
    }

    /// plan/49 M-53 — 버리고 닫으면 편집본도 버린다. 실행 목록과 노드 상태는 편집이 아니다.
    #[test]
    fn closing_the_agent_window_drops_the_discarded_edits() {
        let agents = lf(AGENTS);
        let close = between(&agents, "function closeModal()", "\n  }\n");
        let dropped = between(close, "if (!window.confirm(msg)) return;", "\n    }\n");
        assert!(dropped.contains("state.dirty = false;") && dropped.contains("state.config = null;"));
        assert!(!close.contains("state.runs") && !close.contains("state.nodeStatus"));
    }

    /// plan/49 M-54 — 파일에 `server` 가 없는 에이전트를 화면도 엔진과 같은 값으로 읽는다.
    #[test]
    fn agents_without_a_server_section_get_the_engine_defaults() {
        use connect_engine::agent_manager::{AgentServerConfig, AgentsConfig};
        let agents = lf(AGENTS);
        let shown: Value = serde_json::from_str(between(&agents, "var ENGINE_SERVER = ", ";\n")).unwrap();
        // `profile` 과 `launch` 는 기본값이면 저장할 때 빠진다 — 견줄 때는 넣는다.
        let full = |server: &AgentServerConfig| {
            let mut all = serde_json::to_value(server).unwrap();
            all["profile"] = server.profile.clone().into();
            all["launch"] = serde_json::to_value(&server.launch).unwrap();
            all
        };
        assert_eq!(shown, full(&AgentServerConfig::default()));
        // 엔진이 생략을 이 값으로 읽는다 — 하위 에이전트는 기본 서버, 메인은 앱 서버(빈 주소).
        let omitted = serde_json::json!({ "main_agent": { "id": "m" }, "sub_agents": [{ "id": "a" }] });
        let read: AgentsConfig = serde_json::from_value(omitted).unwrap();
        assert_eq!(full(&read.sub_agents[0].server), shown);
        let mut main = shown.clone();
        main["base_url"] = "".into();
        assert_eq!(full(&read.main_agent.server), main);
        assert!(agents.contains(r#"if (!cfg.main_agent.server) cfg.main_agent.server = Object.assign({}, ENGINE_SERVER, { base_url: "" });"#));
    }

    /// plan/49 M-08 — 메인 생성 값을 고치면 주소와 상관없이 "따로 정한 값" 표시가 남는다. 표시가 있으면 앱 값으로 덮지 않는다.
    #[test]
    fn main_values_on_the_default_address_are_marked_and_kept() {
        let agents = lf(AGENTS);
        let mark = between(&agents, "function markMainEdited()", "\n    }\n");
        assert!(mark.find("agent.server.own_values = true;").unwrap() < mark.find("!app.baseUrl").unwrap(), "{mark}");
        let mut settings = connect_engine::config::Settings::default();
        settings.base_url = connect_engine::agent_manager::AgentServerConfig::default().base_url;
        settings.model = "local".into();
        settings.temperature = 0.33;
        let mut cfg = connect_engine::agent_manager::AgentsConfig::default_from_settings(&settings);
        cfg.main_agent.server.own_values = true;
        cfg.main_agent.server.temperature = 1.5;
        let mut shown = cfg.clone();
        show_app_generation_values(&mut shown, Some(&settings), true);
        assert_eq!(shown.main_agent.server.temperature, 1.5);
        unpin_unchanged_main_server(&mut shown, &settings);
        assert!(shown.main_agent.server.has_own_generation_values());
        // 표시가 없으면 예전처럼 앱 설정 값을 보인다.
        cfg.main_agent.server.own_values = false;
        show_app_generation_values(&mut cfg, Some(&settings), true);
        assert_eq!(cfg.main_agent.server.temperature, 0.33);
    }

    /// plan/49 M-56 — 뒤에서 도는 위임은 차례가 끝나도 "실행 중" 이고, 엔진이 끝나면 닫힌다. 병렬 · 후처리의 실패에는 대신 처리할 메인이 없다.
    #[test]
    fn background_runs_stay_open_until_the_engine_ends() {
        let agents = lf(AGENTS);
        let close = between(&agents, "function closeOpenRuns(engineGone)", "\n  }\n");
        assert!(close.contains(r#"r.status === "running" && (engineGone || !r.background)"#), "{close}");
        assert!(agents.contains("onEngineExit: function () { closeOpenRuns(true); }"));
        let source = lf(include_str!("main.rs"));
        assert!(between(&source, "fn clear_after_engine_exit(", "\n}\n").contains("__connectAgentManagerUi.onEngineExit()"));
        assert!(agents.contains(r#"run.fallback && run.stage !== "PARALLEL" && run.stage !== "POST_PROCESS""#));
    }

    /// plan/49 M-39 — 다른 에이전트도 쓰는 키는 칸을 비워도 지우지 않고 이 에이전트에서만 떼어 낸다.
    #[test]
    fn clearing_a_shared_key_only_detaches_it_from_this_agent() {
        let agents = lf(AGENTS);
        let branch = between(&agents, "var sharing = rawVal ? [] : othersUsingKey(agent);", "// 빈 값 저장은");
        assert!(branch.contains("window.confirm(") && branch.contains(r#"agent.server.api_key_ref = "";"#) && branch.contains("return;"));
        assert!(!branch.contains("agentManager:saveSecret"));
        let others = between(&agents, "function othersUsingKey(agent)", "\n  }\n");
        assert!(others.contains("state.config.main_agent") && others.contains("state.config.sub_agents") && others.contains("auth_ref"));
    }

    /// plan/49 M-57 — 고친 파일을 같은 이름으로 다시 고를 수 있고, 같은 스킬은 두 번 들어가지 않는다.
    #[test]
    fn uploading_a_skill_again_replaces_it() {
        let agents = lf(AGENTS);
        assert!(between(&agents, r#"upIn.addEventListener("change","#, "\n      });\n").contains(r#"upIn.value = "";"#));
        let imported = between(&agents, "onSkillImported: function (res)", "\n    },\n");
        assert_eq!(imported.matches("putSkill(").count(), 2, "목록 · 에이전트");
        assert!(!imported.contains(".push("));
    }

    /// plan/49 M-58 — 연결 정보를 고치면 앞의 시험 결과와 모델 목록을 지운다. 치던 칸이 사라지지 않게 다시 그리지 않는다.
    #[test]
    fn changing_the_connection_forgets_the_old_test_result() {
        let agents = lf(AGENTS);
        let forget = between(&agents, "function forgetConnection(agentId, keepList)", "\n  }\n");
        assert!(forget.contains("delete state.connTest[agentId];") && forget.contains("delete state.modelsCache[agentId];"));
        assert!(forget.contains("state.latestConnSeq[agentId] = ++state.reqSeq;"), "늦게 온 옛 답도 버린다");
        assert!(!forget.contains("render()") && !forget.contains("redraw()"));
        for field in ["prov", "burl", "kref", "msel", "minp", "inh", "profSel"] {
            let event = if ["burl", "kref", "minp"].contains(&field) { "input" } else { "change" };
            let handler = between(&agents, &format!(r#"{field}.addEventListener("{event}", function () {{"#), "state.dirty = true;");
            assert!(handler.contains("forgetConnection(agent.id"), "{field}");
        }
        assert!(between(&agents, "onSecretSaved: function (res)", "state.dirty = true;").contains("forgetConnection(tgt.id);"));
    }

    /// plan/49 M-59 — 내보낸 파일에는 실행 인자와 환경 변수가 적힌 그대로 들어간다.
    #[test]
    fn the_export_notice_says_what_is_written_as_is() {
        let agents = lf(AGENTS);
        let export = between(&agents, r#"exportBtn.addEventListener("click","#, "\n    });\n");
        assert!(!export.contains("참조만 포함"));
        assert!(export.contains("실행 인자와 환경 변수는 적힌 그대로") && export.contains("arguments and environment variables are included as written"));
    }

    /// plan/49 M-45 — 메인 대화는 저장된 전송 방식을 읽지 않으므로 원격 선택지를 보이지 않는다. 저장된 값은 바꾸지 않는다.
    #[test]
    fn the_main_agent_is_not_offered_a_remote_transport() {
        let agents = lf(AGENTS);
        let fields = between(&agents, "var transportFields = isMain", "rightTabBody =");
        let (main, sub) = fields.split_once("        :\n").expect("메인 · 하위");
        assert!(main.contains("메인 에이전트는 항상") && main.contains("The main agent always"));
        for id in ["ccAmA2aTransport", "ccAmA2aEndpoint", "ccAmA2aCardUrl", "ccAmA2aAuthRef"] {
            assert!(!main.contains(id) && sub.contains(id), "{id}");
        }
        let overlay = lf(OVERLAY);
        let (main, sub) = between(&overlay, "Transport (Local LLM vs Remote A2A)", "var epWrap =").split_once("} else {").expect("메인 · 하위");
        assert!(main.contains("if (isMain) {") && main.contains("The main agent always") && !main.contains("a2a_remote"));
        assert!(sub.contains(r#"select(["a2a_local", "a2a_remote"]"#));
        assert!(overlay.contains(r#"if (!isMain && ag.a2a.transport === "a2a_remote") {"#), "주소 칸");
        assert!(!agents.contains("main_agent.a2a.transport =") && !overlay.contains("main_agent.a2a.transport ="));
    }

    #[test]
    fn agent_window_shows_the_values_the_main_agent_runs_with() {
        let mut settings = connect_engine::config::Settings::default();
        settings.base_url = "http://app.example.test/v1".into();
        settings.model = "app-model".into();
        settings.temperature = 0.33;
        settings.max_tokens = 1234;
        settings.top_p = Some(0.5);
        settings.top_k = Some(7);
        settings.request_timeout_ms = 900_000;
        settings.raw = serde_json::json!({ "contextWindow": { "maxTokens": 64000 } });
        let mut cfg = connect_engine::agent_manager::AgentsConfig::default();
        cfg.main_agent.server.base_url = String::new();
        show_app_generation_values(&mut cfg, Some(&settings), true);
        let s = &cfg.main_agent.server;
        assert_eq!(
            (s.temperature, s.max_tokens, s.top_p, s.top_k, s.timeout_sec),
            (0.33, 1234, 0.5, 7, 900),
            "BUG-100"
        );
        assert_eq!(app_server_json(Some(&settings))["contextWindow"], 64000);

        // 그대로 저장하면 앱 설정을 따르는 채로 남는다.
        let mut saved = cfg.clone();
        saved.main_agent.server.provider_type = "openai_compatible".into();
        unpin_unchanged_main_server(&mut saved, &settings);
        assert!(saved.main_agent.server.base_url.is_empty(), "{:?}", saved.main_agent.server);
        assert_eq!(saved.main_agent.server.timeout_sec, connect_engine::agent_manager::DEFAULT_SERVER_TIMEOUT_SEC);

        // 저장한 파일이 아직 없으면 앱 서버 주소가 채워져 있어도 앱 설정의 값이 쓰인다.
        let mut fresh = connect_engine::agent_manager::AgentsConfig::default_from_settings(&settings);
        show_app_generation_values(&mut fresh, Some(&settings), false);
        let s = &fresh.main_agent.server;
        assert_eq!((s.top_p, s.top_k, s.timeout_sec), (0.5, 7, 900), "BUG-100");
        unpin_unchanged_main_server(&mut fresh, &settings);
        assert!(fresh.main_agent.server.base_url.is_empty(), "{:?}", fresh.main_agent.server);

        // 화면이 값을 고치면 앱 서버를 적어 고정한다 — 보이던 나머지 값도 그대로 남는다.
        let mut edited = cfg.clone();
        edited.main_agent.server.base_url = settings.base_url.clone();
        edited.main_agent.server.model_id = settings.model.clone();
        edited.main_agent.server.temperature = 1.5;
        unpin_unchanged_main_server(&mut edited, &settings);
        let s = &edited.main_agent.server;
        assert_eq!((s.base_url.as_str(), s.top_p, s.top_k, s.timeout_sec), ("http://app.example.test/v1", 0.5, 7, 900));

        show_app_generation_values(&mut edited, Some(&settings), true);
        assert_eq!(edited.main_agent.server.temperature, 1.5, "따로 정한 값은 그대로");
    }

    /// plan/49 M-13 — 저장한 직후에도 불러올 때와 같은 값을 보인다. 파일과 `savedRevision` 은 저장한 그대로다.
    #[test]
    fn the_save_response_shows_the_same_app_values_as_the_load_response() {
        let mut settings = connect_engine::config::Settings::default();
        settings.base_url = "http://app.example.test/v1".into();
        (settings.temperature, settings.max_tokens, settings.top_p) = (0.33, 1234, Some(0.5));
        (settings.top_k, settings.request_timeout_ms) = (Some(7), 900_000);
        let dir = std::env::temp_dir().join(format!("connect-agents-view-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("agents_config.json");
        let mut cfg = connect_engine::agent_manager::AgentsConfig::default();
        cfg.main_agent.server.base_url = String::new();
        let written = serde_json::to_string(&cfg).unwrap();
        std::fs::write(&path, &written).unwrap();

        let saved = saved_agents_view(&cfg, Some(&settings), &path);
        let mut loaded = cfg.clone();
        show_app_generation_values(&mut loaded, Some(&settings), true);
        assert_eq!(saved, with_saved_revision(&loaded, &path));
        let server = &saved["main_agent"]["server"];
        assert_eq!((&server["temperature"], &server["max_tokens"], &server["timeout_sec"]), (&0.33.into(), &1234.into(), &900.into()));
        assert_eq!(saved["savedRevision"], agents_config_revision(&path));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), written);
        assert!(!agents_saved_elsewhere(&saved, &path), "다음 저장이 거절되지 않는다");
        // 보인 값을 그대로 다시 저장해도 앱 설정을 따르는 채로 남는다.
        let mut again: connect_engine::agent_manager::AgentsConfig = serde_json::from_value(saved).unwrap();
        unpin_unchanged_main_server(&mut again, &settings);
        assert!(again.main_agent.server.base_url.is_empty());
        assert_eq!(again.main_agent.server.timeout_sec, connect_engine::agent_manager::DEFAULT_SERVER_TIMEOUT_SEC);
        // 따로 정한 메인 서버의 값은 바꾸지 않는다.
        cfg.main_agent.server.base_url = "http://pinned.example.test/v1".into();
        cfg.main_agent.server.temperature = 1.5;
        assert_eq!(saved_agents_view(&cfg, Some(&settings), &path)["main_agent"]["server"]["temperature"], 1.5);
        let _ = std::fs::remove_dir_all(&dir);

        let main = lf(include_str!("main.rs"));
        let handler = between(&main, "\"agentManager:save\" => {", "\"agentManager:saveSecret\" => {");
        assert!(handler.contains("saved_agents_view(&cfg,"), "저장 처리기가 쓴다");
    }

    /// 최상위에 잘못 적은 생성 값은 설정 화면에 칸이 없다 — 저장하면 지워져 파일이 다시 읽혀야 한다.
    #[test]
    fn saving_removes_a_value_that_keeps_the_file_from_loading() {
        use connect_engine::config::settings_file_problem;
        let mut cfg = serde_json::json!({ "temperature": "hot", "top_p": "viel", "model": "m", "language": "ko" });
        assert!(settings_file_problem(&cfg).is_some());
        merge_settings(&mut cfg, &serde_json::json!({ "advanced": { "generation.temperature": 0.4 } }));
        assert_eq!(settings_file_problem(&cfg), None, "{cfg}");
        assert_eq!((&cfg["generation"]["temperature"], &cfg["model"]), (&serde_json::json!(0.4), &serde_json::json!("m")));
        // 화면에 칸이 있는 값은 사용자가 고친다.
        let mut mode = serde_json::json!({ "permissionMode": "alles" });
        merge_settings(&mut mode, &serde_json::json!({ "model": "m" }));
        assert_eq!(mode["permissionMode"], "alles");
        // 다른 이름으로 적은 권한 모드도 저장 때문에 지워져 쓰기가 허용되면 안 된다.
        let mut mode = serde_json::json!({ "permissions": { "defaultMode": "alles" } });
        merge_settings(&mut mode, &serde_json::json!({ "model": "m" }));
        assert_eq!(mode["permissions"]["defaultMode"], "alles");
    }

    #[test]
    fn settings_errors_name_the_field_and_the_address_problem() {
        assert!(OVERLAY.contains("rejected.map(namedRejection)"), "BUG-106");
        assert!(AGENTS.contains("message: plainA2aError("), "BUG-106");
        let empty = summarize_models_error(&connect_engine::agent::unsent_text("builder error", "").unwrap());
        assert!(empty.contains("Base URL") && !empty.contains("builder"), "{empty}");
        let typed = serde_json::json!({ "name": "x", "baseUrl": "localhost:1234", "model": "m" });
        let refused = add_profile("unused.json", ".", &typed).unwrap_err();
        assert!(refused.contains("http://") && refused.contains("localhost:1234"), "{refused}");
    }

    /// 실제 동작은 창에서 확인한다(탭 두 개 · Ctrl+Z · 저장한 파일 비교).
    #[test]
    fn each_editor_tab_keeps_its_own_text_area_and_undo_history() {
        assert!(between(ENHANCE, "function areaFor(t)", "\n    }\n").contains("I.ownUndo(t.area)"));
        assert!(between(OVERLAY, "function ownUndo(area)", "\n  }\n").contains("historyUndo"));
        assert!(between(OVERLAY, "function replaceRange(area, start, end, text)", "\n  }\n").contains("if (area.__connectUndo)"));
        // 한글 조합 중에는 적지 않고, 끌어 옮기기는 한 걸음. 초점이 있는 칸은 execCommand 로 넣는다.
        let own = between(OVERLAY, "function ownUndo(area)", "\n  }\n");
        assert!(own.contains("ev.isComposing") && own.contains("compositionend") && own.contains("insertFromDrop"));
        assert!(between(OVERLAY, "function putText(area, start, end, text)", "\n  }\n").contains("execCommand"));
        // 메뉴의 실행 취소는 메뉴를 연 편집 칸에서 하고, 다른 칸의 Ctrl+Z 는 파일을 바꾸지 않는다.
        assert!(OVERLAY.contains("here.__connectUndo(!redo)") && OVERLAY.contains("skipNative(ev.target, redo)"));
    }

    #[test]
    fn settings_editor_asks_before_deleting_an_agent() {
        let click = between(OVERLAY, r#"delBtn.title = ko ? "삭제" : "Delete";"#, "subs.splice(");
        assert!(click.contains("window.confirm("), "BUG-099");
    }

    #[test]
    fn agent_settings_saved_by_another_window_are_not_overwritten_unasked() {
        let dir = std::env::temp_dir().join(format!("connect-agents-saved-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("agents_config.json");
        let cfg = connect_engine::agent_manager::AgentsConfig::default();
        let shown = with_saved_revision(&cfg, &path);
        assert_eq!(shown["savedRevision"], "");
        assert!(!agents_saved_elsewhere(&shown, &path));
        // 다른 창의 저장.
        std::fs::write(&path, serde_json::to_string(&cfg).unwrap()).unwrap();
        assert!(agents_saved_elsewhere(&shown, &path));
        // 거절 뒤 지금 값을 받아 다시 누르면 저장한다.
        let mut again = shown.clone();
        again["savedRevision"] = Value::from(agents_config_revision(&path));
        assert!(!agents_saved_elsewhere(&again, &path));
        // 파일에는 적히지 않고, 값을 모르는 화면은 전처럼 저장한다.
        let parsed: connect_engine::agent_manager::AgentsConfig = serde_json::from_value(again).unwrap();
        assert!(!serde_json::to_string(&parsed).unwrap().contains("savedRevision"));
        assert!(!agents_saved_elsewhere(&serde_json::to_value(&cfg).unwrap(), &path));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mistyped_numbers_survive_a_tab_switch_and_block_saving() {
        assert!(AGENTS.contains("state.invalid[numberKey(input)] = {"), "BUG-097");
        // 처음 연 창의 메인 에이전트 id 가 자리표시면 저장 검사에서 빠진다.
        assert!(between(AGENTS, "function getSelectedAgent()", "isMain: true").contains("state.selectedId = state.config.main_agent.id;"), "BUG-097");
    }

    #[test]
    fn inserted_text_in_the_chat_input_can_be_undone() {
        let insert = between(OVERLAY, "function insertFileIntoChatInput(relPath)", "\n  }\n");
        assert!(insert.contains("replaceRange(chatInput"), "BUG-061");
        assert!(include_str!("../../webview/main.js").contains(r#"execCommand("insertText", false, nextText)"#), "BUG-061");
    }

    #[test]
    fn primary_buttons_keep_their_colour_on_hover() {
        let hover = between(OVERLAY, ".connect-desktop-actions .primary:hover{", "}");
        assert!(hover.contains("background:var(--accent"), "BUG-107: {hover}");
        assert!(OVERLAY.contains("body.vscode-light{--connect-warn:"), "BUG-107");
    }
}
