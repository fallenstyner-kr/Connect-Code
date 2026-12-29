//! MCP 서버를 앱이 띄워 두고, 채팅 엔진은 도구 호출만 맡긴다.
//!
//! - 호스트(데스크톱): [`McpHost`] — 설정에 맞춰 연결하고, 상태를 알려 주며, 요청 폴더에 들어온 도구 호출을
//!   대신 처리한다. 도구 목록을 아는 서버는 켜지 않고 있다가 부를 때 켜고, 쓰지 않으면 끈다(메모리).
//! - 엔진: [`use_host`] 뒤의 `McpManager::connect` 는 프로세스를 띄우지 않고 이 통로를 쓴다.
//!
//! 둘은 앱의 데이터 폴더 안 한 폴더로만 말한다: `catalog.json`(서버 상태 · 도구),
//! `requests/<id>.json`(호출), `responses/<id>.json`(결과). 네트워크 포트를 열지 않는다.

use crate::mcp::{McpClient, McpError, McpManager, Transport};
use crate::mcp_tool_cache::ToolCache;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

const CATALOG: &str = "catalog.json";
const REQUESTS: &str = "requests";
const RESPONSES: &str = "responses";
/// 설정에 제한이 없는 서버의 호출 제한(밀리초).
const DEFAULT_CALL_MS: u64 = 30_000;
/// 호스트가 응답 파일을 쓰는 데 주는 여유.
const REPLY_MARGIN: Duration = Duration::from_secs(5);
/// 쉬게 할 서버가 스스로 끝내기를 기다리는 시간.
const GENTLE_STOP: Duration = Duration::from_secs(3);
/// 껐다 켠 서버의 첫 결과에 붙이는 안내(모델이 읽는다).
pub(crate) const RESTARTED_NOTE: &str = "[Connect Code] This MCP server was stopped while it was idle and has just been started again. Anything it kept in memory (open sessions, documents, pages) is gone; open it again if you need it.";

/// 꺼져 있던 서버를 켜는 데 주는 시간. 켜기는 요청 두 번(`initialize` · `tools/list`)이고 차례를 기다릴 수 있다.
fn start_allowance(call: Duration) -> Duration {
    call.max(Duration::from_secs(5)) * 2 + Duration::from_secs(30)
}

/// 서버를 부를 때만 켜는가 — 설정 `integrations.mcp.startOnDemand`.
pub fn start_on_demand(settings: &Value) -> bool {
    settings["integrations"]["mcp"]["startOnDemand"].as_bool().unwrap_or(true)
}

/// 쓰던 서버를 몇 분 쉬면 끄는가 — 설정 `integrations.mcp.idleMinutes`. 0 이면 끄지 않는다.
pub fn idle_minutes(settings: &Value) -> u64 {
    settings["integrations"]["mcp"]["idleMinutes"].as_u64().unwrap_or(10)
}

// ---------------------------------------------------------------- 공통

/// 읽는 쪽이 반쯤 쓴 파일을 보지 않게 임시 파일을 거쳐 쓴다.
fn write_atomic(path: &Path, body: &Value) -> std::io::Result<()> {
    let temp = path.with_extension("tmp");
    std::fs::write(&temp, body.to_string())?;
    std::fs::rename(&temp, path).or_else(|_| {
        // Windows 는 읽는 중인 파일 위로 바꾸지 못할 때가 있다.
        std::thread::sleep(Duration::from_millis(20));
        std::fs::rename(&temp, path)
    })
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

// ---------------------------------------------------------------- 엔진 쪽

static CLIENT: OnceLock<PathBuf> = OnceLock::new();

/// 이 프로세스의 MCP 는 `dir` 의 호스트가 맡는다.
pub fn use_host(dir: PathBuf) {
    let _ = CLIENT.set(dir);
}

pub fn hosted() -> bool {
    CLIENT.get().is_some()
}

/// 호스트의 서버 목록이 바뀔 때마다 커지는 번호. 호스트가 없으면 0.
pub fn revision() -> u64 {
    CLIENT.get().map_or(0, |dir| catalog_revision(dir))
}

/// plan/06 §3.2: `catalog.json` 을 `(경로, 크기, mtime)` 기준으로 캐시해 `revision()`/`link_in()`의
/// 반복 디스크 읽기·JSON 파싱을 생략한다.
fn read_catalog_cached(dir: &Path) -> Option<Value> {
    type CatalogEntry = (PathBuf, u64, u128, Value);
    static CACHE: OnceLock<Mutex<Option<CatalogEntry>>> = OnceLock::new();
    let path = dir.join(CATALOG);
    let meta = std::fs::metadata(&path).ok()?;
    let len = meta.len();
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let cell = CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = cell.lock() {
        if let Some((p, l, m, v)) = guard.as_ref() {
            if p == &path && *l == len && *m == mtime {
                return Some(v.clone());
            }
        }
    }
    let parsed = read_json(&path)?;
    if let Ok(mut guard) = cell.lock() {
        *guard = Some((path, len, mtime, parsed.clone()));
    }
    Some(parsed)
}

fn catalog_revision(dir: &Path) -> u64 {
    read_catalog_cached(dir).and_then(|c| c["revision"].as_u64()).unwrap_or(0)
}

pub(crate) enum Link {
    Ready { transport: Box<dyn Transport>, tools: Vec<Value> },
    Unavailable(String),
}

/// 호스트가 있으면 `name` 서버를 어떻게 쓸지. 없으면 `None`(직접 띄운다).
pub(crate) fn link(name: &str) -> Option<Link> {
    CLIENT.get().map(|dir| link_in(dir, name))
}

fn link_in(dir: &Path, name: &str) -> Link {
    let catalog = read_catalog_cached(dir).unwrap_or(Value::Null);
    let server = &catalog["servers"][name];
    match server["state"].as_str() {
        Some("ready") => Link::Ready {
            tools: server["tools"].as_array().cloned().unwrap_or_default(),
            transport: Box::new(HostTransport::new(
                dir,
                name,
                Duration::from_millis(server["timeoutMs"].as_u64().unwrap_or(DEFAULT_CALL_MS)),
            )),
        },
        Some("connecting") => Link::Unavailable(crate::i18n::tr("아직 연결하는 중입니다", "still connecting")),
        Some("approval") => Link::Unavailable(crate::i18n::tr(
            "작업 폴더가 정의한 서버라 승인이 필요합니다(🔗 MCP 창)",
            "defined by this folder; approve it in the 🔗 MCP window",
        )),
        Some("failed") => Link::Unavailable(server["error"].as_str().unwrap_or("failed").to_string()),
        _ => Link::Unavailable(crate::i18n::tr("앱이 이 서버를 연결하지 않았습니다", "the app has not connected this server")),
    }
}

/// 호스트가 이미 가져간 요청을 엔진이 포기했다는 표시 — `requests/<id>.cancel`.
const CANCEL_EXT: &str = "cancel";

struct HostTransport {
    dir: PathBuf,
    server: String,
    timeout: Duration,
    /// plan/06 §3.1(2026-12-05): 진행 중인 `send()` 별 중단 신호(요청 id → 송신자). 전엔 기본
    /// no-op `abort()`라, 호출부(`execute_bridge_tool_cancellable`의 `tokio::select!`)가 이미
    /// 포기한 뒤에도 떼어낸 `spawn_blocking` 스레드가 응답 파일을 20ms마다 폴링하며 최대
    /// `wait + 5s`(기본 35초)까지 남아 있었다.
    cancels: Mutex<std::collections::HashMap<String, std::sync::mpsc::Sender<()>>>,
    /// 마지막으로 본 호스트 목록 번호.
    seen_revision: AtomicU64,
}

impl HostTransport {
    fn new(dir: &Path, server: &str, timeout: Duration) -> Self {
        let seen_revision = AtomicU64::new(catalog_revision(dir));
        HostTransport { dir: dir.to_path_buf(), server: server.to_string(), timeout, cancels: Mutex::default(), seen_revision }
    }

    fn cancels(&self) -> MutexGuard<'_, std::collections::HashMap<String, std::sync::mpsc::Sender<()>>> {
        self.cancels.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 포기한 요청을 정리한다 — 호스트가 아직 안 가져갔으면 요청 파일만 지우면 끝이고, 이미
    /// 가져갔으면 취소 표시를 남겨 호스트가 그 호출을 끊고(가능하면) 응답을 쓰지 않게 한다.
    fn give_up(&self, id: &str, request: &Path, response: &Path) {
        if std::fs::remove_file(request).is_err() {
            let marker = self.dir.join(REQUESTS).join(format!("{id}.{CANCEL_EXT}"));
            let _ = std::fs::write(marker, b"");
        }
        let _ = std::fs::remove_file(response);
    }
}

impl Transport for HostTransport {
    fn send(&self, msg: &Value, timeout: Duration) -> Result<Value, McpError> {
        // 목록은 호스트가 써 둔 것을 그대로 돌려준다. 서버가 준비 상태가 아니면 오류 — 있던 목록을 남긴다.
        if msg["method"] == "tools/list" {
            let catalog = read_catalog_cached(&self.dir).unwrap_or(Value::Null);
            let server = &catalog["servers"][self.server.as_str()];
            return match server["state"].as_str() {
                Some("ready") => Ok(json!({ "tools": server["tools"] })),
                _ => Err(McpError::Protocol("the app has not connected this server".into())),
            };
        }
        if msg["method"] != "tools/call" {
            return Err(McpError::Protocol("only tool calls go through the host".into()));
        }
        let id = uuid::Uuid::new_v4().simple().to_string();
        // 호출 제한은 호스트가 지킨다. 여기서는 서버를 켜는 시간까지 넣어, 호스트가 답하지 못할 때만 포기한다.
        let wait = self.timeout.max(timeout) + start_allowance(self.timeout);
        let req_payload = json!({
            "id": id,
            "server": self.server,
            "tool": msg["params"]["name"],
            "arguments": msg["params"]["arguments"],
        });

        // plan/06 §3.2 Phase 2: `catalog.json`에 `ipcEndpoint`(Named Pipe / UDS)가 있으면
        // 파일 폴링(45ms+) 없이 직접 IPC 로 왕복한다. 연결이 실패하면 아래 파일 IPC 로 자동 폴백.
        let ipc_ep = read_catalog_cached(&self.dir)
            .and_then(|c| c["ipcEndpoint"].as_str().map(str::to_string))
            .filter(|s| !s.is_empty());
        if let Some(ep) = ipc_ep {
            let (abort_tx, abort_rx) = std::sync::mpsc::channel::<()>();
            self.cancels().insert(id.clone(), abort_tx);
            let ipc_res = send_via_ipc_endpoint(&ep, &req_payload, wait + REPLY_MARGIN, abort_rx);
            self.cancels().remove(&id);
            match ipc_res {
                IpcAttempt::Answered(res) => return res,
                IpcAttempt::Aborted => {
                    let marker = self.dir.join(REQUESTS).join(format!("{id}.{CANCEL_EXT}"));
                    let _ = std::fs::write(marker, b"");
                    return Err(McpError::Aborted);
                }
                IpcAttempt::Fallback => {}
            }
        }

        let request = self.dir.join(REQUESTS).join(format!("{id}.json"));
        let response = self.dir.join(RESPONSES).join(format!("{id}.json"));
        let (abort_tx, abort_rx) = std::sync::mpsc::channel::<()>();
        self.cancels().insert(id.clone(), abort_tx);
        let outcome = (|| {
            write_atomic(&request, &req_payload)
                .map_err(|e| McpError::Transport(e.to_string()))?;
            let started = Instant::now();
            loop {
                if let Some(reply) = read_json(&response) {
                    let _ = std::fs::remove_file(&response);
                    return match reply["ok"].as_bool() {
                        Some(true) => Ok(reply["result"].clone()),
                        _ => Err(McpError::Protocol(reply["error"].as_str().unwrap_or("mcp call failed").to_string())),
                    };
                }
                if started.elapsed() > wait + REPLY_MARGIN {
                    let _ = std::fs::remove_file(&request);
                    return Err(McpError::Timeout);
                }
                // 20ms 폴링 간격 그대로 — 다만 그 사이 `abort()`가 오면 바로 깨어나 끝낸다.
                match abort_rx.recv_timeout(Duration::from_millis(20)) {
                    Ok(()) => {
                        self.give_up(&id, &request, &response);
                        return Err(McpError::Aborted);
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                    // 송신자는 `cancels`에 있으므로 끊길 일이 없지만, 끊기면 폴링만 계속한다.
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => std::thread::sleep(Duration::from_millis(20)),
                }
            }
        })();
        self.cancels().remove(&id);
        outcome
    }

    fn shutdown(&self) {
        self.abort();
    }

    fn take_tools_changed(&self) -> bool {
        let now = catalog_revision(&self.dir);
        self.seen_revision.swap(now, Ordering::SeqCst) != now
    }

    fn abort(&self) {
        let senders: Vec<_> = self.cancels().drain().collect();
        for (_, tx) in senders {
            let _ = tx.send(());
        }
    }
}

enum IpcAttempt {
    Answered(Result<Value, McpError>),
    Aborted,
    Fallback,
}

fn send_via_ipc_endpoint(
    endpoint: &str,
    request: &Value,
    deadline_dur: Duration,
    abort_rx: std::sync::mpsc::Receiver<()>,
) -> IpcAttempt {
    let ep = endpoint.to_string();
    let mut line = request.to_string();
    line.push('\n');
    let line_bytes = line.into_bytes();

    // `std::sync::mpsc` 취소를 `tokio::sync::oneshot`으로 브리지하여 `select!`에서 즉시 깨운다.
    let (cancel_tx, cancel_rx) = tokio::sync::oneshot::channel::<()>();
    let bridge_stop = Arc::new(AtomicBool::new(false));
    let bridge_stop_c = Arc::clone(&bridge_stop);
    std::thread::spawn(move || {
        while !bridge_stop_c.load(Ordering::Relaxed) {
            match abort_rx.recv_timeout(Duration::from_millis(15)) {
                Ok(()) => {
                    let _ = cancel_tx.send(());
                    return;
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
            }
        }
    });

    let res = crate::http_pool::shared_http_runtime().block_on(async move {
        #[cfg(windows)]
        {
            use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
            use tokio::net::windows::named_pipe::ClientOptions;

            let mut client = None;
            for _ in 0..8 {
                match ClientOptions::new().open(&ep) {
                    Ok(c) => {
                        client = Some(c);
                        break;
                    }
                    Err(e) if e.raw_os_error() == Some(231) => {
                        // ERROR_PIPE_BUSY — 잠깐 대기 후 재시도
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                    Err(_) => return IpcAttempt::Fallback,
                }
            }
            let Some(mut pipe) = client else {
                return IpcAttempt::Fallback;
            };
            if pipe.write_all(&line_bytes).await.is_err() {
                return IpcAttempt::Fallback;
            }
            let _ = pipe.flush().await;
            let mut reader = BufReader::new(pipe);
            let mut resp_line = String::new();
            tokio::select! {
                _ = cancel_rx => IpcAttempt::Aborted,
                r = tokio::time::timeout(deadline_dur, reader.read_line(&mut resp_line)) => {
                    match r {
                        // REL-M06: 요청이 이미 파이프에 써진 뒤 응답 읽기 실패 시 파일 IPC 로 재전송하면
                        // 비멱등 MCP 도구가 이중 실행될 수 있으므로 전송 오류로 반환한다.
                        Ok(Ok(0)) => IpcAttempt::Answered(Err(McpError::Transport("mcp host pipe closed".into()))),
                        Ok(Err(e)) => IpcAttempt::Answered(Err(McpError::Transport(format!("mcp host pipe read: {e}")))),
                        Err(_) => IpcAttempt::Answered(Err(McpError::Timeout)),
                        Ok(Ok(_)) => match serde_json::from_str::<Value>(resp_line.trim()) {
                            Ok(reply) => match reply["ok"].as_bool() {
                                Some(true) => IpcAttempt::Answered(Ok(reply["result"].clone())),
                                _ => IpcAttempt::Answered(Err(McpError::Protocol(
                                    reply["error"].as_str().unwrap_or("mcp call failed").to_string(),
                                ))),
                            },
                            Err(e) => IpcAttempt::Answered(Err(McpError::Protocol(format!("mcp host bad reply: {e}")))),
                        }
                    }
                }
            }
        }
        #[cfg(unix)]
        {
            use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
            use tokio::net::UnixStream;

            let Ok(mut stream) = UnixStream::connect(&ep).await else {
                return IpcAttempt::Fallback;
            };
            if stream.write_all(&line_bytes).await.is_err() {
                return IpcAttempt::Fallback;
            }
            let _ = stream.flush().await;
            let mut reader = BufReader::new(stream);
            let mut resp_line = String::new();
            tokio::select! {
                _ = cancel_rx => IpcAttempt::Aborted,
                r = tokio::time::timeout(deadline_dur, reader.read_line(&mut resp_line)) => {
                    match r {
                        // REL-M06: 요청이 이미 파이프에 써진 뒤 응답 읽기 실패 시 파일 IPC 로 재전송하면
                        // 비멱등 MCP 도구가 이중 실행될 수 있으므로 전송 오류로 반환한다.
                        Ok(Ok(0)) => IpcAttempt::Answered(Err(McpError::Transport("mcp host pipe closed".into()))),
                        Ok(Err(e)) => IpcAttempt::Answered(Err(McpError::Transport(format!("mcp host pipe read: {e}")))),
                        Err(_) => IpcAttempt::Answered(Err(McpError::Timeout)),
                        Ok(Ok(_)) => match serde_json::from_str::<Value>(resp_line.trim()) {
                            Ok(reply) => match reply["ok"].as_bool() {
                                Some(true) => IpcAttempt::Answered(Ok(reply["result"].clone())),
                                _ => IpcAttempt::Answered(Err(McpError::Protocol(
                                    reply["error"].as_str().unwrap_or("mcp call failed").to_string(),
                                ))),
                            },
                            Err(e) => IpcAttempt::Answered(Err(McpError::Protocol(format!("mcp host bad reply: {e}")))),
                        }
                    }
                }
            }
        }
    });
    bridge_stop.store(true, Ordering::Relaxed);
    res
}

// ---------------------------------------------------------------- 호스트 쪽

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Status {
    Connecting,
    Ready,
    Failed,
    Approval,
    Disabled,
    /// 도구 목록만 알고 꺼져 있다 — 부르면 켠다.
    Standby,
    /// 부른 도구 때문에 켜는 중.
    Waking,
}

impl Status {
    /// 엔진이 이 서버의 도구를 부를 수 있는가. 셋을 오가도 엔진이 보는 목록은 그대로다.
    fn callable(self) -> bool {
        matches!(self, Status::Ready | Status::Standby | Status::Waking)
    }

    /// 엔진이 읽는 목록에 쓰는 이름.
    fn link_state(self) -> &'static str {
        if self.callable() {
            Status::Ready.as_str()
        } else {
            self.as_str()
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Status::Connecting => "connecting",
            Status::Ready => "ready",
            Status::Standby => "standby",
            Status::Waking => "waking",
            Status::Failed => "failed",
            Status::Approval => "approval",
            Status::Disabled => "disabled",
        }
    }
}

struct Entry {
    /// 정의 · 작업 폴더가 같으면 연결을 그대로 둔다.
    fingerprint: String,
    /// 늦게 끝난 옛 연결 시도를 버리기 위한 번호.
    epoch: u64,
    status: Status,
    error: Option<String>,
    tools: Vec<Value>,
    manager: Option<Arc<Mutex<McpManager>>>,
    since: Option<Instant>,
    elapsed_ms: u64,
    transport: String,
    /// 실행 명령 또는 주소 (환경 변수 · 헤더 값은 싣지 않는다).
    detail: String,
    timeout_ms: u64,
    approval: Option<crate::exec_trust::ExecItem>,
    /// 쓰지 않을 때 꺼도 되는 서버면 도구 목록을 기억하는 이름(`ToolCache::key`).
    sleeps: Option<String>,
    /// 지금 처리 중인 호출 수.
    active: usize,
    /// 켠 뒤로 부른 적이 있는가. 있으면 서버가 무언가 기억하고 있을 수 있다.
    used: bool,
    /// 마지막으로 쓴(또는 켠) 때.
    last_used: Instant,
    /// 켰을 때 서버가 이미 띄워 둔 프로세스 — 그 뒤에 늘었으면(브라우저 등) 끄지 않는다.
    children: Option<HashSet<u32>>,
    /// 쓰던 서버를 껐다 — 다시 켠 뒤 첫 결과에 알린다.
    lost_memory: bool,
}

/// 호스트를 띄우는 쪽이 정하는 것.
pub struct HostOptions {
    /// 도구 목록을 기억할 폴더. 없으면 앱을 켤 때 모든 서버를 켠다.
    pub tool_cache: Option<PathBuf>,
    /// 실행이 도는 중인가 — 그동안에는 쓰던 서버를 끄지 않는다.
    pub busy: Arc<AtomicBool>,
    /// "1분" 의 길이 — 시험에서 줄인다.
    pub minute: Duration,
}

impl Default for HostOptions {
    fn default() -> Self {
        HostOptions { tool_cache: None, busy: Arc::default(), minute: Duration::from_secs(60) }
    }
}

#[derive(Default)]
struct State {
    revision: u64,
    next_epoch: u64,
    settings: Value,
    workspace: PathBuf,
    servers: BTreeMap<String, Entry>,
}

type Notify = Arc<dyn Fn() + Send + Sync>;

/// plan/06 §3.1(2026-12-05): 호스트가 처리 중인 호출과, 엔진이 포기한 호출. 한 잠금 아래 두어
/// "시작 직전에 취소 표시가 도착" 경합에서도 둘 중 하나가 반드시 상대를 본다.
#[derive(Default)]
struct HostCalls {
    in_flight: std::collections::HashMap<String, Arc<crate::mcp::McpClient>>,
    cancelled: HashSet<String>,
    cancelled_order: std::collections::VecDeque<String>,
}

/// 도구 목록 갱신이 `in_flight` 에 거는 키의 머리. 갱신은 중지할 수 있는 "호출"이 아니다.
const RELIST_KEY: &str = "__relist_";

impl HostCalls {
    /// 같은 서버 클라이언트를 기다리는 **다른 호출**이 있는가 — 있으면 `abort()` 가 그 호출까지 깬다.
    fn shared_with_call(&self, id: &str, client: &Arc<crate::mcp::McpClient>) -> bool {
        self.in_flight.iter().any(|(other, c)| other != id && !other.starts_with(RELIST_KEY) && Arc::ptr_eq(c, client))
    }

    fn mark_cancelled(&mut self, id: String) {
        if self.cancelled.insert(id.clone()) {
            self.cancelled_order.push_back(id);
            while self.cancelled_order.len() > 1024 {
                if let Some(old) = self.cancelled_order.pop_front() {
                    self.cancelled.remove(&old);
                }
            }
        }
    }
}

const MCP_HOST_WORKERS: usize = 4;

enum HostJob {
    FileRequest { taken: PathBuf, stem_id: String },
    IpcRequest {
        request: Value,
        reply_tx: tokio::sync::oneshot::Sender<Option<Value>>,
        done: Arc<AtomicBool>,
    },
}

/// 동시에 띄우는 stdio 서버 수의 상한. 앱이 끝나면 기다림을 그만둔다.
struct StartSlot;

const START_SLOTS: usize = 3;
static STARTING: (Mutex<usize>, std::sync::Condvar) = (Mutex::new(0), std::sync::Condvar::new());

impl StartSlot {
    fn acquire(stop: &AtomicBool) -> StartSlot {
        let (count, freed) = &STARTING;
        let mut busy = count.lock().unwrap_or_else(|e| e.into_inner());
        while *busy >= START_SLOTS && !stop.load(Ordering::SeqCst) {
            busy = freed.wait_timeout(busy, Duration::from_millis(200)).unwrap_or_else(|e| e.into_inner()).0;
        }
        *busy += 1;
        StartSlot
    }
}

impl Drop for StartSlot {
    fn drop(&mut self) {
        let (count, freed) = &STARTING;
        let mut busy = count.lock().unwrap_or_else(|e| e.into_inner());
        *busy = busy.saturating_sub(1);
        freed.notify_one();
    }
}

#[derive(Clone)]
pub struct McpHost {
    dir: PathBuf,
    state: Arc<Mutex<State>>,
    changed: Notify,
    stop: Arc<AtomicBool>,
    calls: Arc<Mutex<HostCalls>>,
    /// plan/06 §3.2: 마지막으로 디스크에 쓴 목록 번호 — 잠금 밖에서 쓰므로 늦게 도착한 옛
    /// 목록이 새 목록을 덮지 않게 이 번호로 막는다(쓰기끼리만 이 잠금으로 줄 세운다).
    written: Arc<Mutex<u64>>,
    /// plan/06 §3.2 Phase 2: 고정 워커 풀(4스레드) 작업 큐 송신자.
    worker_tx: std::sync::mpsc::Sender<HostJob>,
    /// plan/06 §3.2 Phase 2: Named Pipe(Windows) / UDS(Unix) 고속 IPC 엔드포인트.
    ipc_endpoint: Option<String>,
    /// V-02: IPC 리스너가 죽으면 false — 목록에서 `ipcEndpoint` 를 빼 엔진이 곧바로 파일 IPC 를 쓰게 한다.
    ipc_alive: Arc<AtomicBool>,
    ipc_stop_tx: tokio::sync::watch::Sender<bool>,
    /// plan/16 SM-2: 연결에 실패했거나 도중에 죽은 서버의 (연속 실패 횟수, 다음 시도 시각).
    retry: Arc<Mutex<std::collections::HashMap<String, (u32, Instant)>>>,
    options: Arc<HostOptions>,
    /// 설정을 적용하는 일을 한 줄로 세운다 — 옛 설정을 복제해 둔 쪽이 새 설정을 되돌리지 않게.
    applying: Arc<Mutex<()>>,
    /// 끄는 중인 서버. 같은 서버를 다시 켜는 쪽은 끝나기를 기다린다(포트 · 잠긴 파일).
    stopping: Arc<Mutex<HashSet<String>>>,
    /// 화면에 알리는 차례와, 아직 시작하지 않은 알림이 있는가([`McpHost::tell`]).
    telling: Arc<(Mutex<()>, AtomicBool)>,
}

/// 부르는 동안 서버를 끄지 못하게 잡는다.
struct InUse {
    host: McpHost,
    name: String,
    epoch: u64,
    manager: Arc<Mutex<McpManager>>,
    /// 쓰던 서버를 껐다 켰고, 그 사실을 아직 모델에 알리지 않았다.
    untold: bool,
}

impl Drop for InUse {
    fn drop(&mut self) {
        if let Some(entry) = lock(&self.host.state).servers.get_mut(&self.name).filter(|e| e.epoch == self.epoch) {
            entry.active = entry.active.saturating_sub(1);
            entry.last_used = Instant::now();
            // 취소된 호출이면 다음 호출의 결과에 알린다.
            entry.lost_memory |= self.untold;
        }
    }
}

fn not_connected(name: &str) -> String {
    crate::i18n::tr(&format!("MCP 서버 '{name}' 가 연결되어 있지 않습니다."), &format!("MCP server '{name}' is not connected."))
}

/// 결과 글 끝에 서버를 다시 켰다는 안내를 붙인다.
fn with_restart_note(outcome: Result<Value, String>) -> Result<Value, String> {
    match outcome {
        Ok(mut result) => {
            if let Some(content) = result["content"].as_array_mut() {
                content.push(json!({ "type": "text", "text": RESTARTED_NOTE }));
            }
            Ok(result)
        }
        Err(error) => Err(format!("{error}\n\n{RESTARTED_NOTE}")),
    }
}

/// plan/16 SM-2: 실패한 서버를 다시 연결하기까지 기다리는 시간 — 5초, 30초, 60초, 2분, 4분, 이후 10분.
fn host_retry_wait(failures: u32) -> Duration {
    #[cfg(test)]
    {
        // 시험에서는 기다림을 줄인다(후퇴 단계가 늘어나는 것은 그대로).
        return Duration::from_millis(300 * u64::from(failures.max(1)));
    }
    #[cfg(not(test))]
    Duration::from_secs(match failures {
        0 | 1 => 5,
        2 => 30,
        3 => 60,
        4 => 120,
        5 => 240,
        _ => 600,
    })
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(|e| e.into_inner())
}

fn close_entries(entries: impl IntoIterator<Item = Entry>) {
    for entry in entries {
        if let Some(mgr) = entry.manager {
            mgr.lock().unwrap_or_else(|e| e.into_inner()).close_all();
        }
    }
}

/// V-02: 연결 뒤 요청 한 줄을 기다리는 최대 시간 — 아무것도 보내지 않는 클라이언트가 태스크와 핸들을 붙잡지 못하게 한다.
#[cfg(not(test))]
const IPC_READ_TIMEOUT: Duration = Duration::from_secs(10);
#[cfg(test)]
const IPC_READ_TIMEOUT: Duration = Duration::from_secs(1);

/// 리스너 태스크가 끝날 때 정지 요청이 아니었다면 `ipcEndpoint` 를 목록에서 뺀다.
struct IpcListenerGuard {
    host: McpHost,
    stop: tokio::sync::watch::Receiver<bool>,
}

impl Drop for IpcListenerGuard {
    fn drop(&mut self) {
        if !*self.stop.borrow() {
            self.host.ipc_alive.store(false, Ordering::SeqCst);
            self.host.publish();
        }
    }
}

impl McpHost {
    /// `dir` 을 비우고 요청 처리 스레드(고정 워커 풀 + Named Pipe/UDS IPC)를 시작한다.
    pub fn start(dir: PathBuf, changed: impl Fn() + Send + Sync + 'static) -> std::io::Result<Self> {
        Self::start_with(dir, HostOptions::default(), changed)
    }

    pub fn start_with(dir: PathBuf, options: HostOptions, changed: impl Fn() + Send + Sync + 'static) -> std::io::Result<Self> {
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(REQUESTS))?;
        std::fs::create_dir_all(dir.join(RESPONSES))?;
        let (worker_tx, worker_rx) = std::sync::mpsc::channel::<HostJob>();
        let worker_rx = Arc::new(Mutex::new(worker_rx));
        let (ipc_stop_tx, ipc_stop_rx) = tokio::sync::watch::channel(false);
        #[cfg(windows)]
        let ipc_endpoint = Some(format!(
            r"\\.\pipe\connect-code-mcp-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        #[cfg(unix)]
        let ipc_endpoint = Some(dir.join("host.sock").to_string_lossy().to_string());

        let host = McpHost {
            dir,
            state: Arc::default(),
            changed: Arc::new(changed),
            stop: Arc::default(),
            calls: Arc::default(),
            written: Arc::default(),
            worker_tx,
            ipc_endpoint,
            ipc_alive: Arc::new(AtomicBool::new(true)),
            ipc_stop_tx,
            retry: Arc::default(),
            options: Arc::new(options),
            applying: Arc::default(),
            stopping: Arc::default(),
            telling: Arc::default(),
        };

        // 고정 워커 풀(MCP_HOST_WORKERS 스레드) 기동 — 요청당 OS 스레드 스폰 제거.
        for idx in 0..MCP_HOST_WORKERS {
            let h = host.clone();
            let rx = Arc::clone(&worker_rx);
            let _ = std::thread::Builder::new()
                .name(format!("cc-mcp-worker-{idx}"))
                .spawn(move || loop {
                    if h.stop.load(Ordering::SeqCst) {
                        break;
                    }
                    let job = {
                        let guard = rx.lock().unwrap_or_else(|e| e.into_inner());
                        guard.recv_timeout(Duration::from_millis(100))
                    };
                    match job {
                        // 서버가 켜지기를 기다릴 호출이 워커를 붙잡으면 다른 서버의 호출까지 멈춘다.
                        Ok(job) if h.must_wait(&job) => {
                            let h = h.clone();
                            std::thread::spawn(move || h.handle(job));
                        }
                        Ok(job) => h.handle(job),
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                });
        }

        // Named Pipe / UDS IPC 리스너를 공용 Tokio 런타임에 기동.
        if let Some(ref ep) = host.ipc_endpoint {
            host.spawn_ipc_listener(ep.clone(), ipc_stop_rx);
        }

        let pump = host.clone();
        std::thread::spawn(move || pump.serve());
        Ok(host)
    }

    /// 부를 서버가 꺼져 있거나 켜지는 중인가.
    fn must_wait(&self, job: &HostJob) -> bool {
        let name = match job {
            HostJob::FileRequest { taken, .. } => read_json(taken).and_then(|r| r["server"].as_str().map(str::to_string)),
            HostJob::IpcRequest { request, .. } => request["server"].as_str().map(str::to_string),
        };
        name.is_some_and(|name| lock(&self.state).servers.get(&name).is_some_and(|e| matches!(e.status, Status::Standby | Status::Waking)))
    }

    fn handle(&self, job: HostJob) {
        match job {
            HostJob::FileRequest { taken, stem_id } => {
                let mut parsed = read_json(&taken);
                for _ in 0..5 {
                    if parsed.is_some() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                    parsed = read_json(&taken);
                }
                if let Some(request) = parsed {
                    self.answer(&request);
                } else if !stem_id.is_empty() && stem_id.chars().all(|c| c.is_ascii_alphanumeric()) {
                    let reply = json!({
                        "ok": false,
                        "error": "invalid or unreadable MCP host request"
                    });
                    let _ = write_atomic(
                        &self.dir.join(RESPONSES).join(format!("{stem_id}.json")),
                        &reply,
                    );
                }
                let _ = std::fs::remove_file(taken);
                self.calls().cancelled.remove(&stem_id);
            }
            HostJob::IpcRequest { request, reply_tx, done } => {
                let id = request["id"].as_str().unwrap_or("").to_string();
                let reply = self.answer_value(&request);
                {
                    let mut calls = self.calls();
                    done.store(true, Ordering::SeqCst);
                    if !id.is_empty() {
                        calls.cancelled.remove(&id);
                    }
                }
                let _ = reply_tx.send(reply);
            }
        }
    }

    pub fn ipc_endpoint(&self) -> Option<&str> {
        self.ipc_endpoint.as_deref()
    }

    fn cancel_call_by_id(&self, id: &str, done: Option<&Arc<AtomicBool>>) {
        if id.is_empty() {
            return;
        }
        // REL-H03: 다른 동시 호출이 같은 MCP 서버 클라이언트를 공유 중이면 `abort()` 로
        // 타 호출까지 깨지 않도록 파일 IPC `cancel_request` 와 동일한 `!shared` 검사를 적용한다.
        let client_to_abort = {
            let mut calls = self.calls();
            if done.is_some_and(|d| d.load(Ordering::SeqCst)) {
                return;
            }
            calls.mark_cancelled(id.to_string());
            calls.in_flight.get(id).cloned().filter(|c| !calls.shared_with_call(id, c))
        };
        if let Some(client) = client_to_abort {
            client.abort();
        }
    }

    fn spawn_ipc_listener(&self, ep: String, mut stop_rx: tokio::sync::watch::Receiver<bool>) {
        let host = self.clone();
        let rt = crate::http_pool::shared_http_runtime();
        rt.spawn(async move {
            // V-02: 정지 요청 없이 리스너가 끝나면(파이프 생성 실패 등) 죽은 엔드포인트를 목록에서 뺀다.
            let _alive = IpcListenerGuard { host: host.clone(), stop: stop_rx.clone() };
            #[cfg(windows)]
            {
                use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
                use tokio::net::windows::named_pipe::ServerOptions;
                const MAX_IPC_LINE_BYTES: u64 = 8 * 1024 * 1024;

                // SEC-M07: 원격 SMB 클라이언트 Named Pipe 접속 차단.
                let mut server = match ServerOptions::new()
                    .first_pipe_instance(true)
                    .reject_remote_clients(true)
                    .create(&ep)
                {
                    Ok(s) => s,
                    Err(_) => return,
                };
                loop {
                    tokio::select! {
                        _ = stop_rx.changed() => {
                            if *stop_rx.borrow() { break; }
                        }
                        res = server.connect() => {
                            if res.is_err() { break; }
                            let connected = server;
                            // 다음 클라이언트를 위해 즉시 새 파이프 인스턴스 준비.
                            server = match ServerOptions::new()
                                .reject_remote_clients(true)
                                .create(&ep)
                            {
                                Ok(s) => s,
                                Err(_) => break,
                            };
                            let h = host.clone();
                            tokio::spawn(async move {
                                let (r, mut w) = tokio::io::split(connected);
                                let mut reader = BufReader::new(r);
                                let mut line = String::new();
                                let n = tokio::time::timeout(IPC_READ_TIMEOUT, (&mut reader).take(MAX_IPC_LINE_BYTES).read_line(&mut line))
                                    .await
                                    .ok()
                                    .and_then(|r| r.ok())
                                    .unwrap_or(0);
                                if n == 0 || (n as u64 >= MAX_IPC_LINE_BYTES && !line.ends_with('\n')) {
                                    let _ = w.write_all(b"{\"ok\":false,\"error\":\"IPC payload too large or empty\"}\n").await;
                                    return;
                                }
                                let Ok(req) = serde_json::from_str::<Value>(line.trim()) else {
                                    let _ = w.write_all(b"{\"ok\":false,\"error\":\"invalid JSON\"}\n").await;
                                    return;
                                };
                                let id = req["id"].as_str().unwrap_or("").to_string();
                                let done = Arc::new(AtomicBool::new(false));
                                let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
                                if h.worker_tx.send(HostJob::IpcRequest { request: req, reply_tx, done: Arc::clone(&done) }).is_err() {
                                    return;
                                }
                                // 클라이언트가 연결을 먼저 끊으면(abort) 진행 중인 MCP 호출도 즉시 취소한다.
                                let mut eof_buf = [0u8; 1];
                                let mut reply_rx = reply_rx;
                                tokio::select! {
                                    reply = &mut reply_rx => {
                                        if let Ok(Some(val)) = reply {
                                            let mut out = val.to_string();
                                            out.push('\n');
                                            let _ = w.write_all(out.as_bytes()).await;
                                            let _ = w.flush().await;
                                        }
                                    }
                                    _ = tokio::io::AsyncReadExt::read(&mut reader, &mut eof_buf) => {
                                        // 이미 답이 나온 호출에 취소 표시를 남기면 지울 곳이 없어 쌓인다.
                                        if !done.load(Ordering::SeqCst) && reply_rx.try_recv().is_err() {
                                            h.cancel_call_by_id(&id, Some(&done));
                                        }
                                    }
                                }
                            });
                        }
                    }
                }
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
                use tokio::net::UnixListener;
                const MAX_IPC_LINE_BYTES: u64 = 8 * 1024 * 1024;

                // `ep` 는 `String` — `Path` 로 바꿔야 부모 폴더를 얻는다 (Windows 빌드는 이 블록을 컴파일하지 않는다).
                if let Some(parent) = std::path::Path::new(&ep).parent() {
                    let _ = std::fs::create_dir_all(parent);
                    let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
                }
                let _ = std::fs::remove_file(&ep);
                let Ok(listener) = UnixListener::bind(&ep) else { return };
                if std::fs::set_permissions(&ep, std::fs::Permissions::from_mode(0o600)).is_err() {
                    let _ = std::fs::remove_file(&ep);
                    return;
                }
                loop {
                    tokio::select! {
                        _ = stop_rx.changed() => {
                            if *stop_rx.borrow() { break; }
                        }
                        res = listener.accept() => {
                            let Ok((stream, _)) = res else { break };
                            let h = host.clone();
                            tokio::spawn(async move {
                                let (r, mut w) = stream.into_split();
                                let mut reader = BufReader::new(r);
                                let mut line = String::new();
                                let n = tokio::time::timeout(IPC_READ_TIMEOUT, (&mut reader).take(MAX_IPC_LINE_BYTES).read_line(&mut line))
                                    .await
                                    .ok()
                                    .and_then(|r| r.ok())
                                    .unwrap_or(0);
                                if n == 0 || (n as u64 >= MAX_IPC_LINE_BYTES && !line.ends_with('\n')) {
                                    let _ = w.write_all(b"{\"ok\":false,\"error\":\"IPC payload too large or empty\"}\n").await;
                                    return;
                                }
                                let Ok(req) = serde_json::from_str::<Value>(line.trim()) else {
                                    let _ = w.write_all(b"{\"ok\":false,\"error\":\"invalid JSON\"}\n").await;
                                    return;
                                };
                                let id = req["id"].as_str().unwrap_or("").to_string();
                                let done = Arc::new(AtomicBool::new(false));
                                let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
                                if h.worker_tx.send(HostJob::IpcRequest { request: req, reply_tx, done: Arc::clone(&done) }).is_err() {
                                    return;
                                }
                                let mut eof_buf = [0u8; 1];
                                let mut reply_rx = reply_rx;
                                tokio::select! {
                                    reply = &mut reply_rx => {
                                        if let Ok(Some(val)) = reply {
                                            let mut out = val.to_string();
                                            out.push('\n');
                                            let _ = w.write_all(out.as_bytes()).await;
                                            let _ = w.flush().await;
                                        }
                                    }
                                    _ = tokio::io::AsyncReadExt::read(&mut reader, &mut eof_buf) => {
                                        // 이미 답이 나온 호출에 취소 표시를 남기면 지울 곳이 없어 쌓인다.
                                        if !done.load(Ordering::SeqCst) && reply_rx.try_recv().is_err() {
                                            h.cancel_call_by_id(&id, Some(&done));
                                        }
                                    }
                                }
                            });
                        }
                    }
                }
                let _ = std::fs::remove_file(&ep);
            }
        });
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn tool_cache(&self) -> Option<ToolCache> {
        self.options.tool_cache.clone().map(ToolCache::new)
    }

    /// 설정 · 작업 폴더에 맞춘다. 새로 생겼거나 정의가 바뀐 서버만 연결하고, 없어진 서버는 끊는다.
    /// 도구 목록을 기억하는 서버는 연결하지 않고 `Standby` 로 둔다.
    pub fn sync(&self, settings: &Value, workspace: &Path) {
        let _turn = self.applying.lock().unwrap_or_else(|e| e.into_inner());
        // 앱을 닫는 중이면 다시 켜지 않는다.
        if !self.stop.load(Ordering::SeqCst) {
            self.apply(settings, workspace, &HashSet::new());
        }
    }

    /// 마지막에 받은 설정으로 다시 맞춘다. 차례가 온 뒤의 상태를 보고 `force` 가 다시 연결할 서버를 고른다.
    fn reapply(&self, force: impl FnOnce(&State) -> HashSet<String>) {
        let _turn = self.applying.lock().unwrap_or_else(|e| e.into_inner());
        if self.stop.load(Ordering::SeqCst) {
            return;
        }
        let (settings, workspace, force) = {
            let state = lock(&self.state);
            (state.settings.clone(), state.workspace.clone(), force(&state))
        };
        self.apply(&settings, &workspace, &force);
    }

    /// 마지막 설정 그대로 `name` 서버를 다시 연결한다.
    pub fn reconnect(&self, name: &str) {
        // 사용자가 직접 다시 연결하면 후퇴 단계를 처음부터 센다.
        self.retry.lock().unwrap_or_else(|e| e.into_inner()).remove(name);
        self.reapply(|_| HashSet::from([name.to_string()]));
    }

    /// 승인을 기다리는 서버가 실행하려는 것.
    pub fn approval_item(&self, name: &str) -> Option<crate::exec_trust::ExecItem> {
        lock(&self.state).servers.get(name).filter(|e| e.status == Status::Approval).and_then(|e| e.approval.clone())
    }

    /// 사용자가 확인한 `item` 을 승인 기록에 남기고 연결한다.
    pub fn approve(&self, item: &crate::exec_trust::ExecItem) -> std::io::Result<()> {
        let workspace = lock(&self.state).workspace.clone();
        let mut trust = crate::exec_trust::ExecTrust::load();
        trust.trust(&workspace, item);
        trust.save()?;
        // 강제로 다시 연결하지 않는다 — 승인 파일의 변화를 본 감시 쪽과 겹치면 두 번 띄운다.
        // 승인 대기에서 벗어나는 서버는 먼저 도착한 쪽이 한 번만 연결한다.
        self.reapply(|_| HashSet::new());
        Ok(())
    }

    fn apply(&self, settings: &Value, workspace: &Path, force: &HashSet<String>) {
        // R-04: 이 설정이 정한 승인 정책으로 판정한다(`Settings::load` 를 거치지 않는 경로도 있다).
        crate::exec_trust::sync_require_exec_approval(settings);
        let manager = McpManager::from_settings_and_workspace(settings, workspace);
        let approvals: BTreeMap<String, crate::exec_trust::ExecItem> = manager.workspace_items().into_iter().collect();
        let trust = crate::exec_trust::ExecTrust::load();
        // 쓰지 않을 때 꺼도 되는 서버와 그 도구 목록의 이름 — 파일을 보므로 잠금 밖에서 만든다.
        let may_sleep: BTreeMap<String, String> = manager
            .configs()
            .iter()
            .filter(|c| start_on_demand(settings) && c.enabled && c.transport == "stdio" && c.keep_running != Some(true))
            .map(|c| (c.name.clone(), ToolCache::key(c, workspace)))
            .collect();
        let cache = self.tool_cache();
        let mut dropped = Vec::new();
        let mut starting = Vec::new();
        let mut reset_retry = Vec::new();
        let mut changed = false;
        {
            let mut state = lock(&self.state);
            state.settings = settings.clone();
            state.workspace = workspace.to_path_buf();
            let mut kept = HashSet::new();
            for config in manager.configs() {
                let name = config.name.clone();
                kept.insert(name.clone());
                let approval = approvals.get(&name).filter(|item| !trust.is_trusted(workspace, item)).cloned();
                let wanted = if !config.enabled {
                    Status::Disabled
                } else if approval.is_some() {
                    Status::Approval
                } else {
                    Status::Connecting
                };
                // `keepRunning` 만 바꿨다고 쓰던 서버를 다시 켜지 않는다.
                let defined = crate::mcp::McpServerConfig { keep_running: None, ..config.clone() };
                let fingerprint = format!("{}|{}", serde_json::to_string(&defined).unwrap_or_default(), workspace.display());
                let sleeps = may_sleep.get(&name).cloned();
                let prev_fp_diff = state.servers.get(&name).is_some_and(|e| e.fingerprint != fingerprint);
                let same = state.servers.get(&name).is_some_and(|e| {
                    let live = e.status.callable() || matches!(e.status, Status::Connecting | Status::Failed);
                    // 꺼 둔 서버를 항상 켜 두기로 바꿨으면 켠다.
                    let must_start = e.status == Status::Standby && sleeps.is_none();
                    e.fingerprint == fingerprint && !must_start && (e.status == wanted || (wanted == Status::Connecting && live))
                });
                if same && !force.contains(&name) {
                    if let Some(entry) = state.servers.get_mut(&name) {
                        entry.sleeps = sleeps;
                    }
                    continue;
                }
                let known = sleeps
                    .as_ref()
                    .filter(|_| wanted == Status::Connecting && !force.contains(&name))
                    .and_then(|key| cache.as_ref()?.load(key));
                let status = if known.is_some() { Status::Standby } else { wanted };
                let lost_memory = state.servers.get(&name).is_some_and(|e| e.fingerprint == fingerprint && e.lost_memory);
                if prev_fp_diff {
                    reset_retry.push(name.clone());
                }
                state.next_epoch += 1;
                let epoch = state.next_epoch;
                let detail = if config.url.trim().is_empty() {
                    format!("{} {}", config.command, config.args.join(" ")).trim().to_string()
                } else {
                    config.url.clone()
                };
                let entry = Entry {
                    fingerprint,
                    epoch,
                    status,
                    error: None,
                    tools: known.unwrap_or_default(),
                    manager: None,
                    since: None,
                    elapsed_ms: 0,
                    transport: config.transport.clone(),
                    detail,
                    timeout_ms: config.request_timeout_ms.unwrap_or(DEFAULT_CALL_MS),
                    approval,
                    sleeps,
                    active: 0,
                    used: false,
                    last_used: Instant::now(),
                    children: None,
                    lost_memory,
                };
                dropped.extend(state.servers.insert(name.clone(), entry));
                if status == Status::Connecting {
                    starting.push((name, epoch));
                }
                changed = true;
            }
            let gone: Vec<String> = state.servers.keys().filter(|n| !kept.contains(*n)).cloned().collect();
            for name in gone {
                reset_retry.push(name.clone());
                dropped.extend(state.servers.remove(&name));
                changed = true;
            }
        }
        if !reset_retry.is_empty() {
            let mut book = self.retry.lock().unwrap_or_else(|e| e.into_inner());
            for name in reset_retry {
                book.remove(&name);
            }
        }
        // 서버 종료는 오래 걸릴 수 있다 — 잠금 밖에서 명시적으로 닫아 자식 누수를 막는다(P1-15).
        close_entries(dropped);
        if changed || lock(&self.state).revision == 0 {
            self.publish();
        }
        for (name, epoch) in starting {
            self.connect(name, epoch, settings.clone(), workspace.to_path_buf());
        }
    }

    /// `name` 이 지금 (같은 시도 번호로) 실패 상태인가 — 늦게 끝난 옛 시도의 실패는 세지 않는다.
    fn is_current_failure(&self, name: &str, epoch: u64) -> bool {
        lock(&self.state).servers.get(name).is_some_and(|e| e.epoch == epoch && e.status == Status::Failed)
    }

    /// 실패를 기록하고 다음 시도 시각을 정한다(연속 실패 횟수에 따라 후퇴).
    fn note_failure(&self, name: &str) {
        let mut book = self.retry.lock().unwrap_or_else(|e| e.into_inner());
        let failures = book.get(name).map_or(0, |(n, _)| *n) + 1;
        book.insert(name.to_string(), (failures, Instant::now() + host_retry_wait(failures)));
    }

    /// 다시 시도할 때가 된 `Failed` 서버를 다시 연결한다. 꺼진 서버·승인 대기 서버·없어진 서버는
    /// `Failed` 가 아니므로 건드리지 않는다.
    fn retry_failed(&self) {
        let now = Instant::now();
        let due: HashSet<String> = {
            let state = lock(&self.state);
            let mut book = self.retry.lock().unwrap_or_else(|e| e.into_inner());
            // 다시 연결하는 중(Connecting)에도 남겨야 후퇴 단계가 이어진다.
            book.retain(|name, _| state.servers.get(name).is_some_and(|e| matches!(e.status, Status::Failed | Status::Connecting)));
            let due: HashSet<String> = book
                .iter()
                .filter(|(name, (_, at))| now >= *at && state.servers.get(*name).is_some_and(|e| e.status == Status::Failed))
                .map(|(n, _)| n.clone())
                .collect();
            // 이번 시도의 결과가 오기 전까지 다시 뽑히지 않게 미룬다(결과가 오면 `note_failure`/성공이 덮는다).
            for name in &due {
                if let Some(entry) = book.get_mut(name) {
                    entry.1 = now + Duration::from_secs(3600);
                }
            }
            due
        };
        if due.is_empty() {
            return;
        }
        // 차례를 기다리는 동안 사용자가 다시 연결했으면 그대로 둔다.
        self.reapply(|state| due.into_iter().filter(|name| state.servers.get(name).is_some_and(|e| e.status == Status::Failed)).collect());
    }

    #[cfg(test)]
    fn retry_snapshot(&self, name: &str) -> Option<u32> {
        self.retry.lock().unwrap_or_else(|e| e.into_inner()).get(name).map(|(n, _)| *n)
    }

    /// 쉬던 서버를 켠다. 쉬는 동안 바뀐 정의나 거둔 승인이 있으면 먼저 그것을 따른다 — 승인하지 않은 명령을 켜지 않는다.
    fn wake(&self, name: String, epoch: u64) {
        let host = self.clone();
        std::thread::spawn(move || {
            host.reapply(|_| HashSet::new());
            let (settings, workspace) = {
                let state = lock(&host.state);
                // 정의가 바뀌었으면 `apply` 가 새 번호로 켰거나 승인을 기다린다.
                if state.servers.get(&name).is_none_or(|e| e.epoch != epoch) {
                    return;
                }
                (state.settings.clone(), state.workspace.clone())
            };
            host.connect(name, epoch, settings, workspace);
        });
    }

    fn connect(&self, name: String, epoch: u64, settings: Value, workspace: PathBuf) {
        let host = self.clone();
        std::thread::spawn(move || {
            // 끄는 중인 앞의 프로세스가 끝나기를 기다린다. 끝내지 못해도 영원히 기다리지는 않는다.
            let since = Instant::now();
            while host.stopping.lock().unwrap_or_else(|e| e.into_inner()).contains(&name)
                && since.elapsed() < GENTLE_STOP * 4
                && !host.stop.load(Ordering::SeqCst)
            {
                std::thread::sleep(Duration::from_millis(25));
            }
            let mut succeeded = false;
            let mut manager = McpManager::from_settings_and_workspace(&settings, &workspace);
            // `apply` 가 승인을 확인한 뒤에 작업 폴더의 정의가 바뀌었을 수 있다.
            crate::exec_trust::sync_require_exec_approval(&settings);
            manager.block_unapproved(&workspace, &crate::exec_trust::ExecTrust::load());
            // plan2 P2-32: 프로세스를 띄우는 서버는 동시에 3개까지만 — `npx`·`uvx` 가 한꺼번에 몰리지 않게.
            let _slot = manager
                .configs()
                .iter()
                .any(|c| c.name == name && c.url.trim().is_empty())
                .then(|| StartSlot::acquire(&host.stop));
            // 기다리는 동안 설정이 바뀌었으면(끔 · 승인 필요 · 다시 연결) 옛 설정으로 켜지 않는다.
            if lock(&host.state).servers.get(&name).is_none_or(|e| e.epoch != epoch) {
                return;
            }
            let started = Instant::now();
            // 앱이 끝나면 응답 없는 서버의 접속을 붙들지 않는다.
            let result = manager.connect_abortable(&name, &workspace, &host.stop);
            let children = manager.lifecycles.get(&name).and_then(|l| l.process_id()).and_then(crate::tools::child_processes);
            // 쉬던 서버가 같은 도구로 켜졌으면 엔진에 알릴 것이 없다.
            let mut same_link = false;
            let learned: Option<(String, Vec<Value>)>;
            {
                let mut state = lock(&host.state);
                let current = state.servers.get_mut(&name).filter(|e| e.epoch == epoch);
                let Some(entry) = current else {
                    drop(state);
                    manager.close_all();
                    return;
                };
                entry.elapsed_ms = started.elapsed().as_millis() as u64;
                match result {
                    Ok(()) => {
                        let tools = manager.lifecycles.get(&name).map(|l| l.tools.clone()).unwrap_or_default();
                        same_link = entry.status == Status::Waking && entry.tools == tools;
                        learned = entry.sleeps.clone().map(|key| (key, tools.clone()));
                        entry.tools = tools;
                        entry.children = children;
                        entry.used = false;
                        entry.last_used = Instant::now();
                        entry.manager = Some(Arc::new(Mutex::new(manager)));
                        entry.status = Status::Ready;
                        entry.since = Some(Instant::now());
                        succeeded = true;
                    }
                    Err(e) => {
                        // 다음에 앱을 켤 때는 기억한 목록을 믿지 않고 연결해 본다.
                        learned = entry.sleeps.clone().map(|key| (key, Vec::new()));
                        entry.tools.clear();
                        entry.status = Status::Failed;
                        entry.error = Some(e.msg());
                    }
                }
            }
            // 앱을 닫느라 끊긴 연결은 실패가 아니다 — 기억한 목록을 지우지 않는다.
            let learned = learned.filter(|_| !host.stop.load(Ordering::SeqCst));
            if let (Some(cache), Some((key, tools))) = (host.tool_cache(), learned) {
                cache.store(&key, &tools);
            }
            if succeeded {
                host.retry.lock().unwrap_or_else(|e| e.into_inner()).remove(&name);
            } else if host.is_current_failure(&name, epoch) {
                host.note_failure(&name);
            }
            if host.stop.load(Ordering::SeqCst) {
                return;
            }
            if same_link {
                host.tell();
            } else {
                host.publish();
            }
        });
    }

    /// 화면에 알린다. 화면이 바쁘면 몇 초 걸리므로 부른 쪽을 붙잡지 않게 따로 띄운다. 알림은 하나씩 나가고,
    /// 아직 시작하지 않은 알림이 있으면 그것이 지금 상태까지 싣는다.
    fn tell(&self) {
        if self.telling.1.swap(true, Ordering::SeqCst) {
            return;
        }
        let host = self.clone();
        std::thread::spawn(move || {
            let _turn = host.telling.0.lock().unwrap_or_else(|e| e.into_inner());
            host.telling.1.store(false, Ordering::SeqCst);
            if !host.stop.load(Ordering::SeqCst) {
                (host.changed)();
            }
        });
    }

    /// 호출에 쓸 서버. 꺼져 있으면 켜고 기다린다. `None` 은 기다리는 동안 취소됐다는 뜻이다.
    fn checkout(&self, name: &str, id: &str) -> Option<Result<InUse, String>> {
        let started = Instant::now();
        let mut waited = false;
        loop {
            if self.calls().cancelled.remove(id) {
                return None;
            }
            let mut wake = None;
            let limit;
            {
                let mut state = lock(&self.state);
                let State { servers, next_epoch, .. } = &mut *state;
                let Some(entry) = servers.get_mut(name) else { return Some(Err(not_connected(name))) };
                limit = start_allowance(Duration::from_millis(entry.timeout_ms));
                match (entry.status, &entry.manager) {
                    (Status::Ready, Some(manager)) => {
                        let manager = manager.clone();
                        entry.active += 1;
                        entry.used = true;
                        let untold = std::mem::take(&mut entry.lost_memory);
                        return Some(Ok(InUse { host: self.clone(), name: name.to_string(), epoch: entry.epoch, manager, untold }));
                    }
                    (Status::Standby, _) => {
                        *next_epoch += 1;
                        entry.epoch = *next_epoch;
                        entry.status = Status::Waking;
                        wake = Some(entry.epoch);
                    }
                    (Status::Waking, _) => {}
                    // 기다리는 동안 사용자가 다시 연결했다.
                    (Status::Connecting, _) if waited => {}
                    (Status::Failed, _) if waited => {
                        let why = entry.error.clone().unwrap_or_default();
                        return Some(Err(crate::i18n::tr(
                            &format!("MCP 서버 '{name}' 를 켜지 못했습니다: {why}"),
                            &format!("MCP server '{name}' could not be started: {why}"),
                        )));
                    }
                    (Status::Approval, _) => {
                        return Some(Err(crate::i18n::tr(
                            &format!("MCP 서버 '{name}' 는 작업 폴더가 정의한 서버라 승인이 필요합니다(🔗 MCP 창)."),
                            &format!("MCP server '{name}' is defined by this folder and needs approval in the 🔗 MCP window."),
                        )))
                    }
                    _ => return Some(Err(not_connected(name))),
                }
            }
            if let Some(epoch) = wake {
                self.wake(name.to_string(), epoch);
                self.tell();
            }
            waited = true;
            if self.stop.load(Ordering::SeqCst) || started.elapsed() > limit {
                return Some(Err(not_connected(name)));
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    /// 쓰지 않는 서버를 끈다 — 켠 뒤 부른 적이 없으면 1분, 쓰던 서버는 `idleMinutes` 뒤에.
    /// 실행이 도는 동안의 쓰던 서버와, 켠 뒤에 다른 프로그램(브라우저 등)을 띄운 서버는 끄지 않는다.
    fn rest_idle(&self) {
        // 다시 켤 때 보여 줄 목록을 기억하지 못하면 끄지 않는다.
        if self.options.tool_cache.is_none() {
            return;
        }
        let rested = |entry: &mut Entry, settings: &Value| {
            if entry.status != Status::Ready || entry.sleeps.is_none() || entry.active > 0 || entry.tools.is_empty() {
                return false;
            }
            if entry.used && self.options.busy.load(Ordering::SeqCst) {
                entry.last_used = Instant::now();
            }
            let minutes = if entry.used { u32::try_from(idle_minutes(settings)).unwrap_or(u32::MAX) } else { 1 };
            minutes > 0 && entry.last_used.elapsed() >= self.options.minute * minutes
        };
        let mut due = Vec::new();
        {
            let mut state = lock(&self.state);
            let State { servers, settings, .. } = &mut *state;
            for (name, entry) in servers.iter_mut() {
                if !rested(entry, settings) {
                    continue;
                }
                if let Some(manager) = &entry.manager {
                    due.push((name.clone(), entry.epoch, manager.clone(), entry.used, entry.children.clone()));
                }
            }
        }
        for (name, epoch, manager, used, before) in due {
            let now = {
                let Ok(guard) = manager.try_lock() else { continue };
                guard.lifecycles.get(&name).and_then(|l| l.process_id()).and_then(crate::tools::child_processes)
            };
            let holding = match (&before, &now) {
                (Some(before), Some(now)) => !now.is_subset(before),
                // 알 수 없으면 쓰던 서버는 그대로 둔다.
                _ => used,
            };
            {
                let mut state = lock(&self.state);
                let State { servers, settings, .. } = &mut *state;
                // 살펴보는 동안 불렸거나 설정이 바뀌었을 수 있다.
                let Some(entry) = servers.get_mut(&name).filter(|e| e.epoch == epoch && e.used == used) else { continue };
                if !rested(entry, settings) {
                    continue;
                }
                if holding {
                    entry.last_used = Instant::now();
                    continue;
                }
                entry.status = Status::Standby;
                entry.manager = None;
                entry.since = None;
                entry.lost_memory |= used;
                self.stopping.lock().unwrap_or_else(|e| e.into_inner()).insert(name.clone());
            }
            // 스스로 끝내기를 기다리는 동안 요청을 받는 스레드를 붙잡지 않는다.
            let stopping = self.stopping.clone();
            std::thread::spawn(move || {
                manager.lock().unwrap_or_else(|e| e.into_inner()).close_all_gently(GENTLE_STOP);
                stopping.lock().unwrap_or_else(|e| e.into_inner()).remove(&name);
            });
            self.tell();
        }
    }

    /// 엔진이 읽는 목록을 쓰고 화면에 알린다.
    fn publish(&self) {
        // plan/06 §3.2(2026-12-05): 목록 내용만 `state` 잠금 안에서 복제하고, 디스크 쓰기
        // (`write_atomic` — Windows 에선 20ms 재시도 sleep 포함)는 잠금을 놓은 뒤에 한다. 전엔
        // 쓰는 동안 `answer()`·`snapshot()`·`sync()`·`check_alive()`가 전부 이 잠금에서 기다렸다.
        let (revision, catalog) = {
            let mut state = lock(&self.state);
            state.revision += 1;
            let servers: serde_json::Map<String, Value> = state
                .servers
                .iter()
                .map(|(name, e)| {
                    let body = json!({ "state": e.status.link_state(), "error": e.error, "tools": e.tools, "timeoutMs": e.timeout_ms });
                    (name.clone(), body)
                })
                .collect();
            let mut cat = json!({ "revision": state.revision, "servers": servers });
            if let Some(ep) = self.ipc_endpoint.as_ref().filter(|_| self.ipc_alive.load(Ordering::SeqCst)) {
                cat["ipcEndpoint"] = json!(ep);
            }
            (state.revision, cat)
        };
        {
            // 늦은 쓰기가 새 목록을 덮지 않게 — 이미 더 새 번호를 썼으면 이 (옛) 목록은 버린다.
            let mut written = self.written.lock().unwrap_or_else(|e| e.into_inner());
            if *written < revision {
                match write_atomic(&self.dir.join(CATALOG), &catalog) {
                    Ok(()) => *written = revision,
                    Err(e) => eprintln!("[mcp] 서버 목록을 쓰지 못했습니다: {e}"),
                }
            }
        }
        self.tell();
    }

    /// 상태 창에 보일 서버 목록.
    pub fn snapshot(&self) -> Vec<Value> {
        let now = Instant::now();
        let waits: std::collections::HashMap<String, u64> = self
            .retry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|(_, (_, at))| at.saturating_duration_since(now) < Duration::from_secs(3600))
            .map(|(n, (_, at))| (n.clone(), at.saturating_duration_since(now).as_secs()))
            .collect();
        lock(&self.state)
            .servers
            .iter()
            .map(|(name, e)| {
                let tools: Vec<Value> = e.tools.iter().map(|t| json!({ "name": t["name"], "description": t["description"] })).collect();
                json!({
                    "name": name,
                    "state": e.status.as_str(),
                    "error": e.error,
                    "toolCount": tools.len(),
                    "tools": tools,
                    "connectedSeconds": e.since.map(|at| at.elapsed().as_secs()),
                    "elapsedMs": e.elapsed_ms,
                    "transport": e.transport,
                    "detail": e.detail,
                    "retryInSeconds": waits.get(name),
                })
            })
            .collect()
    }

    /// 모든 서버를 끊고 폴더를 지운다.
    pub fn shutdown(&self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = self.ipc_stop_tx.send(true);
        // 진행 중인 호출도 깨운다.
        let in_flight: Vec<_> = self.calls().in_flight.values().cloned().collect();
        for client in in_flight {
            client.abort();
        }
        let servers = std::mem::take(&mut lock(&self.state).servers);
        close_entries(servers.into_values());
        let _ = std::fs::remove_dir_all(&self.dir);
    }

    fn serve(&self) {
        let mut checked = Instant::now();
        while !self.stop.load(Ordering::SeqCst) {
            if let Ok(entries) = std::fs::read_dir(self.dir.join(REQUESTS)) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.extension().is_some_and(|x| x == CANCEL_EXT) {
                        self.cancel_request(&path);
                        continue;
                    }
                    if path.extension().is_none_or(|x| x != "json") {
                        continue;
                    }
                    let taken = path.with_extension("running");
                    if std::fs::rename(&path, &taken).is_err() {
                        continue;
                    }
                    let stem_id = taken
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("")
                        .to_string();
                    let _ = self.worker_tx.send(HostJob::FileRequest { taken, stem_id });
                }
            }
            if checked.elapsed() >= Duration::from_secs(1) {
                checked = Instant::now();
                self.check_alive();
                self.retry_failed();
                self.rest_idle();
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn answer(&self, request: &Value) {
        let id = request["id"].as_str().unwrap_or("");
        if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric()) {
            return;
        }
        if let Some(reply) = self.answer_value(request) {
            let _ = write_atomic(&self.dir.join(RESPONSES).join(format!("{id}.json")), &reply);
        }
    }

    fn answer_value(&self, request: &Value) -> Option<Value> {
        let id = request["id"].as_str().unwrap_or("");
        if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric()) {
            return None;
        }
        let name = request["server"].as_str().unwrap_or("");
        let outcome = match self.checkout(name, id)? {
            Ok(mut server) => {
                let client_res = {
                    let guard = server.manager.lock().unwrap_or_else(|e| e.into_inner());
                    match guard.lifecycles.get(name) {
                        Some(server) => server
                            .client_handle()
                            .ok_or_else(|| "MCP server not ready".to_string()),
                        None => Err(format!("no mcp server: {name}")),
                    }
                };
                match client_res {
                    Ok(client) => {
                        {
                            let mut calls = self.calls();
                            if calls.cancelled.remove(id) {
                                return None;
                            }
                            calls.in_flight.insert(id.to_string(), client.clone());
                        }
                        let result = client
                            .call_tool(request["tool"].as_str().unwrap_or(""), &request["arguments"])
                            .map_err(|e| e.msg());
                        let cancelled = {
                            let mut calls = self.calls();
                            calls.in_flight.remove(id);
                            calls.cancelled.remove(id)
                        };
                        if cancelled {
                            return None;
                        }
                        if std::mem::take(&mut server.untold) {
                            with_restart_note(result)
                        } else {
                            result
                        }
                    }
                    Err(e) => Err(e),
                }
            }
            Err(e) => Err(e),
        };
        let reply = match outcome {
            Ok(result) => json!({ "ok": true, "result": result }),
            Err(error) => json!({ "ok": false, "error": error }),
        };
        Some(reply)
    }

    /// 연결됐던 서버 프로세스가 끝났으면 상태에 남긴다. 도구 목록이 바뀐 서버는 다시 받아 알린다.
    fn check_alive(&self) {
        // plan/06 §3.2(2026-12-05): `state` 잠금 안에서는 살펴볼 (이름, 매니저) 목록만 복제하고,
        // 서버별 `try_lock` + 프로세스 생존 검사는 잠금 밖에서 한다. 상태를 바꾸는 것은 다시 잠근
        // 뒤 — 그 사이 같은 서버가 다시 연결됐으면(다른 매니저) 건드리지 않는다.
        let ready: Vec<(String, Arc<Mutex<McpManager>>)> = lock(&self.state)
            .servers
            .iter()
            .filter(|(_, e)| e.status == Status::Ready)
            .filter_map(|(name, e)| e.manager.clone().map(|m| (name.clone(), m)))
            .collect();
        for (name, manager) in &ready {
            let Ok(guard) = manager.try_lock() else { continue };
            let client = guard.lifecycles.get(name).and_then(|server| server.client_handle());
            drop(guard);
            let Some(client) = client.filter(|c| c.take_tools_changed()) else { continue };
            self.relist(name.clone(), manager.clone(), client);
        }
        let dead: Vec<(String, Arc<Mutex<McpManager>>)> = ready
            .into_iter()
            .filter(|(name, manager)| {
                // 호출 중이면 다음 번에 본다.
                let Ok(guard) = manager.try_lock() else { return false };
                !guard.lifecycles.get(name).is_some_and(|server| server.alive())
            })
            .collect();
        if dead.is_empty() {
            return;
        }
        let mut ended = Vec::new();
        let mut died_names = Vec::new();
        {
            let mut state = lock(&self.state);
            for (name, manager) in &dead {
                let Some(entry) = state.servers.get_mut(name) else { continue };
                let same = entry.status == Status::Ready && entry.manager.as_ref().is_some_and(|m| Arc::ptr_eq(m, manager));
                if !same {
                    continue;
                }
                entry.status = Status::Failed;
                entry.error = Some(crate::i18n::tr("서버 프로세스가 종료되었습니다.", "The server process has exited."));
                entry.tools.clear();
                entry.since = None;
                ended.extend(entry.manager.take());
                died_names.push(name.clone());
            }
        }
        // 도중에 죽은 서버도 자동으로 다시 연결한다(plan/16 SM-2).
        for name in &died_names {
            self.note_failure(name);
        }
        drop(dead);
        if !ended.is_empty() {
            drop(ended);
            self.publish();
        }
    }

    /// 바뀐 도구 목록을 따로 띄운 스레드에서 다시 받는다 — 응답 없는 서버의 `tools/list` 가 요청을
    /// 받는 `serve` 스레드를 붙잡지 않는다. 그 사이 서버가 다시 연결됐으면 버린다.
    fn relist(&self, name: String, manager: Arc<Mutex<McpManager>>, client: Arc<McpClient>) {
        let host = self.clone();
        std::thread::spawn(move || {
            let key = format!("{RELIST_KEY}{name}_{}", uuid::Uuid::new_v4().simple());
            struct InFlightRelist<'a> {
                host: &'a McpHost,
                key: String,
            }
            impl Drop for InFlightRelist<'_> {
                fn drop(&mut self) {
                    self.host.calls().in_flight.remove(&self.key);
                }
            }
            host.calls().in_flight.insert(key.clone(), client.clone());
            let _guard = InFlightRelist { host: &host, key };
            let Ok(tools) = client.list_changed_tools() else { return };
            let key = {
                let mut state = lock(&host.state);
                let Some(entry) = state.servers.get_mut(&name).filter(|e| {
                    e.tools != tools && e.manager.as_ref().is_some_and(|m| Arc::ptr_eq(m, &manager))
                }) else {
                    return;
                };
                entry.tools = tools.clone();
                entry.sleeps.clone()
            };
            if let (Some(cache), Some(key)) = (host.tool_cache(), key) {
                cache.store(&key, &tools);
            }
            if let Some(server) = manager.lock().unwrap_or_else(|e| e.into_inner()).lifecycles.get_mut(&name) {
                server.tools = tools;
            }
            if !host.stop.load(Ordering::SeqCst) {
                host.publish();
            }
        });
    }

    fn calls(&self) -> MutexGuard<'_, HostCalls> {
        self.calls.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// plan/06 §3.1(2026-12-05): 엔진이 남긴 `requests/<id>.cancel` 을 처리한다.
    /// - 처리 중인 호출이면 응답을 쓰지 않도록 표시하고, 그 서버에 다른 처리 중 호출이 없을 때만
    ///   `client.abort()`로 대기를 즉시 푼다 — stdio 전송의 `abort()`는 그 서버의 대기 호출 **전부**를
    ///   깨우므로, 다른 세션의 호출까지 끊지 않으려면 혼자일 때만 부를 수 있다(아니면 그 호출은
    ///   끝까지 돌고 결과만 버린다).
    /// - 아직 시작 전(`.running` 은 있는데 처리 중 등록 전)이면 표시만 — `answer()`가 보고 건너뛴다.
    /// - 이미 끝났거나 모르는 id 면 표시 파일만 지운다.
    fn cancel_request(&self, marker: &Path) {
        let _ = std::fs::remove_file(marker);
        let Some(id) = marker.file_stem().and_then(|s| s.to_str()).map(str::to_string) else { return };
        if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric()) {
            return;
        }
        let to_abort = {
            let mut calls = self.calls();
            if let Some(client) = calls.in_flight.get(&id).cloned() {
                let shared = calls.shared_with_call(&id, &client);
                calls.mark_cancelled(id.clone());
                (!shared).then_some(client)
            } else {
                if self.dir.join(REQUESTS).join(format!("{id}.running")).exists() {
                    calls.mark_cancelled(id.clone());
                }
                None
            }
        };
        if let Some(client) = to_abort {
            client.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("connect-mcphost-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn wait_for(host: &McpHost, name: &str, state: &str) -> Value {
        let started = Instant::now();
        loop {
            let found = host.snapshot().into_iter().find(|s| s["name"] == name);
            if found.as_ref().is_some_and(|s| s["state"] == state) {
                return found.unwrap();
            }
            assert!(started.elapsed() < Duration::from_secs(40), "{name} never became {state}: {:?}", host.snapshot());
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn states_are_published_and_unknown_or_unready_servers_are_not_started_by_the_engine() {
        let dir = tmp("states");
        let ws = tmp("states-ws");
        let host = McpHost::start(dir.join("host"), || {}).unwrap();
        let settings = json!({ "integrations": { "mcp": { "enabled": true, "servers": [
            { "name": "off", "transport": "stdio", "command": "x", "enabled": false },
            { "name": "broken", "transport": "stdio", "command": "connect-code-no-such-program-xyz" },
        ] } } });
        host.sync(&settings, &ws);
        let broken = wait_for(&host, "broken", "failed");
        assert!(broken["error"].as_str().is_some_and(|e| !e.is_empty()), "{broken}");
        wait_for(&host, "off", "disabled");
        let before = catalog_revision(host.dir());
        host.sync(&settings, &ws);
        assert_eq!(catalog_revision(host.dir()), before, "unchanged settings must not reconnect");
        for name in ["broken", "off", "never-heard-of"] {
            assert!(matches!(link_in(host.dir(), name), Link::Unavailable(_)), "{name}");
        }
        host.sync(&json!({ "integrations": { "mcp": { "enabled": false } } }), &ws);
        assert!(host.snapshot().is_empty());
        host.shutdown();
        assert!(!host.dir().exists());
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn a_call_goes_through_the_host_and_a_missing_server_answers_with_an_error() {
        let dir = tmp("calls");
        let host = McpHost::start(dir.join("host"), || {}).unwrap();
        let transport = HostTransport::new(host.dir(), "ghost", Duration::from_secs(5));
        let call = json!({ "method": "tools/call", "params": { "name": "t", "arguments": {} } });
        let error = transport.send(&call, Duration::from_secs(5)).unwrap_err();
        assert!(error.msg().contains("ghost"), "{}", error.msg());
        assert!(std::fs::read_dir(host.dir().join(RESPONSES)).unwrap().next().is_none());
        host.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_request_file_writes_error_response_using_stem_id() {
        let dir = tmp("corrupt-req");
        let host = McpHost::start(dir.join("host"), || {}).unwrap();
        std::fs::write(host.dir().join(REQUESTS).join("req12345.json"), b"{not valid json").unwrap();
        let resp_path = host.dir().join(RESPONSES).join("req12345.json");
        let started = Instant::now();
        while !resp_path.exists() && started.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(resp_path.exists(), "corrupt request must still emit an error response");
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&resp_path).unwrap()).unwrap();
        assert_eq!(v["ok"], json!(false));
        assert!(v["error"].as_str().unwrap_or("").contains("unreadable"));
        host.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn aborting_a_hosted_call_that_the_host_never_picked_up_returns_at_once_and_withdraws_the_request() {
        // plan/06 §3.1: 호스트가 없는(응답이 영영 안 오는) 폴더 — 전엔 `abort()`가 no-op 이라 이 스레드가
        // `wait + 5s`(여기선 35초) 동안 폴링했다. 이제 즉시 `Aborted` 로 끝나고 요청 파일도 거둔다.
        let dir = tmp("abort-unpicked");
        std::fs::create_dir_all(dir.join(REQUESTS)).unwrap();
        std::fs::create_dir_all(dir.join(RESPONSES)).unwrap();
        let transport = Arc::new(HostTransport::new(&dir, "nobody", Duration::from_secs(30)));
        let t = transport.clone();
        let call = json!({ "method": "tools/call", "params": { "name": "t", "arguments": {} } });
        let worker = std::thread::spawn(move || t.send(&call, Duration::from_secs(30)));
        let wait_start = Instant::now();
        while transport.cancels().is_empty() && wait_start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(Duration::from_millis(50));
        let started = Instant::now();
        transport.abort();
        let res = worker.join().unwrap();
        assert!(matches!(res, Err(McpError::Aborted)), "{res:?}");
        assert!(started.elapsed() < Duration::from_secs(1), "abort took {:?}", started.elapsed());
        assert!(transport.cancels().is_empty());
        let leftovers: Vec<_> = std::fs::read_dir(dir.join(REQUESTS)).unwrap().flatten().map(|e| e.path()).collect();
        assert!(leftovers.is_empty(), "an unpicked request must be withdrawn, not marked: {leftovers:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `tools/call` 을 `delay_secs` 초 뒤에야 답하는 stdio MCP 서버(PowerShell) 설정.
    fn slow_server_settings(name: &str, delay_secs: u64, script_dir: &Path) -> Value {
        let script = format!(
            r#"
$stdin = [System.Console]::OpenStandardInput()
$stdout = [System.Console]::OpenStandardOutput()
$reader = New-Object System.IO.StreamReader($stdin, [System.Text.Encoding]::UTF8)
while ($null -ne ($line = $reader.ReadLine())) {{
  if ([string]::IsNullOrEmpty($line)) {{ continue }}
  try {{ $req = $line | ConvertFrom-Json }} catch {{ continue }}
  $id = $req.id
  $result = $null
  switch ($req.method) {{
    'initialize' {{ $result = @{{ protocolVersion = '2025-03-26'; capabilities = @{{}}; serverInfo = @{{ name = 'slow'; version = '1' }} }} }}
    'tools/list' {{ $result = @{{ tools = @(@{{ name = 'echo'; description = 'echoes'; inputSchema = @{{ type = 'object' }} }}) }} }}
    'tools/call' {{ Start-Sleep -Seconds {delay_secs}; $result = @{{ content = @(@{{ type = 'text'; text = 'done' }}) }} }}
    default {{ $result = @{{}} }}
  }}
  if ($null -eq $id) {{ continue }}
  $out = @{{ jsonrpc = '2.0'; id = $id; result = $result }} | ConvertTo-Json -Compress -Depth 8
  $bytes = [System.Text.Encoding]::UTF8.GetBytes($out + "`n")
  $stdout.Write($bytes, 0, $bytes.Length)
  $stdout.Flush()
}}
"#
        );
        let path = script_dir.join(format!("{name}.ps1"));
        std::fs::write(&path, script).unwrap();
        json!({ "integrations": { "mcp": { "enabled": true, "servers": [
            { "name": name, "transport": "stdio", "command": "powershell",
              "args": ["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", path.to_string_lossy()] },
        ] } } })
    }

    #[test]
    fn a_cancel_marker_stops_the_hosts_in_flight_call_and_no_orphan_response_is_written() {
        // plan/06 §3.1: 엔진이 포기한 호출을 호스트도 바로 놓는다 — 전엔 호스트의 `answer` 스레드가
        // 서버 응답(여기선 20초)까지 묶여 있다가 아무도 읽지 않을 응답 파일을 썼다.
        let dir = tmp("cancel-host");
        let ws = tmp("cancel-host-ws");
        let host = McpHost::start(dir.join("host"), || {}).unwrap();
        host.sync(&slow_server_settings("slowsrv", 20, &ws), &ws);
        wait_for(&host, "slowsrv", "ready");
        let transport = Arc::new(HostTransport::new(host.dir(), "slowsrv", Duration::from_secs(60)));
        let t = transport.clone();
        let call = json!({ "method": "tools/call", "params": { "name": "echo", "arguments": {} } });
        let worker = std::thread::spawn(move || t.send(&call, Duration::from_secs(60)));
        let wait_start = Instant::now();
        while host.calls().in_flight.is_empty() && wait_start.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(host.calls().in_flight.len(), 1, "the host must have started the call");
        transport.abort();
        let res = worker.join().unwrap();
        assert!(matches!(res, Err(McpError::Aborted)), "{res:?}");
        // 호스트 쪽 호출도 20초를 기다리지 않고 풀린다.
        let release_start = Instant::now();
        while !host.calls().in_flight.is_empty() && release_start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(host.calls().in_flight.is_empty(), "the host call must be aborted, not left running for 20s");
        std::thread::sleep(Duration::from_millis(200));
        assert!(std::fs::read_dir(host.dir().join(RESPONSES)).unwrap().next().is_none(), "no orphan response file");
        assert!(host.calls().cancelled.is_empty(), "the cancel record must be cleared once the call is gone");
        // 연결은 그대로 — 서버를 죽이지 않았다.
        assert_eq!(host.snapshot().iter().find(|s| s["name"] == "slowsrv").unwrap()["state"], "ready");
        host.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn concurrent_publishes_never_leave_an_older_catalog_on_disk() {
        // plan/06 §3.2: 디스크 쓰기를 `state` 잠금 밖으로 뺐다 — 동시에 여러 번 알려도 마지막에 디스크에
        // 남는 목록은 언제나 가장 새 번호여야 한다(늦게 도착한 옛 쓰기가 덮지 않는다).
        let dir = tmp("publish-order");
        let host = McpHost::start(dir.join("host"), || {}).unwrap();
        let handles: Vec<_> = (0..8)
            .map(|_| {
                let h = host.clone();
                std::thread::spawn(move || {
                    for _ in 0..10 {
                        h.publish();
                    }
                })
            })
            .collect();
        for handle in handles {
            handle.join().unwrap();
        }
        let in_memory = lock(&host.state).revision;
        assert_eq!(in_memory, 80);
        assert_eq!(catalog_revision(host.dir()), in_memory);
        host.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mcp_host_exposes_ipc_endpoint_and_answers_over_pipe_without_request_files() {
        let dir = tmp("ipc-pipe");
        let host = McpHost::start(dir.join("host"), || {}).unwrap();
        host.publish();
        let cat = read_catalog_cached(host.dir()).expect("catalog written");
        let ep = cat["ipcEndpoint"].as_str().expect("ipcEndpoint present");
        assert!(!ep.is_empty());

        let t = HostTransport::new(host.dir(), "missing-srv", Duration::from_secs(5));
        let started = Instant::now();
        let res = t.send(
            &json!({ "method": "tools/call", "params": { "name": "ping", "arguments": {} } }),
            Duration::from_secs(5),
        );
        let elapsed = started.elapsed();
        assert!(matches!(res, Err(McpError::Protocol(_))), "expected fast error over pipe: {res:?}");
        assert!(elapsed < Duration::from_secs(2), "pipe round-trip must be fast, took {elapsed:?}");
        assert!(
            std::fs::read_dir(host.dir().join(REQUESTS)).unwrap().next().is_none(),
            "pipe IPC must not create files in requests/"
        );
        host.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// V-02: 요청을 보내지 않는 클라이언트는 제한 시간 뒤 오류 답과 함께 끊기고, 그동안·그 뒤의 정상 호출은 영향이 없다.
    #[cfg(windows)]
    #[test]
    fn a_silent_ipc_client_is_dropped_after_the_read_timeout() {
        use std::io::BufRead;
        let dir = tmp("ipc-silent");
        let host = McpHost::start(dir.join("host"), || {}).unwrap();
        host.publish();
        let ep = host.ipc_endpoint().unwrap().to_string();
        // 파이프는 뒤에서 만들어진다 — 생길 때까지 기다린다.
        let opening = Instant::now();
        let silent = loop {
            match std::fs::OpenOptions::new().read(true).write(true).open(&ep) {
                Ok(pipe) => break pipe,
                Err(e) => assert!(opening.elapsed() < Duration::from_secs(10), "{e}"),
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let started = Instant::now();
        let mut line = String::new();
        std::io::BufReader::new(&silent).read_line(&mut line).unwrap();
        assert!(line.contains("empty"), "{line}");
        assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
        let t = HostTransport::new(host.dir(), "missing-srv", Duration::from_secs(5));
        let res = t.send(&json!({ "method": "tools/call", "params": { "name": "ping", "arguments": {} } }), Duration::from_secs(5));
        assert!(matches!(res, Err(McpError::Protocol(_))), "{res:?}");
        host.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// V-02: 리스너가 죽었다고 표시되면 목록에서 `ipcEndpoint` 가 빠진다(엔진이 곧바로 파일 IPC 를 쓴다).
    #[test]
    fn a_dead_ipc_listener_is_removed_from_the_catalog() {
        let dir = tmp("ipc-dead");
        let host = McpHost::start(dir.join("host"), || {}).unwrap();
        host.publish();
        assert!(read_catalog_cached(host.dir()).unwrap()["ipcEndpoint"].is_string());
        host.ipc_alive.store(false, Ordering::SeqCst);
        host.publish();
        assert!(read_catalog_cached(host.dir()).unwrap().get("ipcEndpoint").is_none());
        host.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- plan/16 묶음 B (SM-2)

    fn echo_server_script(die_once_marker: Option<&Path>) -> String {
        let die = match die_once_marker {
            Some(m) => format!(
                "    'tools/list' {{ $result = @{{ tools = @(@{{ name = 'echo'; description = 'e'; inputSchema = @{{ type = 'object' }} }}) }}; if (-not (Test-Path '{0}')) {{ New-Item '{0}' -ItemType File | Out-Null; $dieSoon = $true }} }}",
                m.display()
            ),
            None => "    'tools/list' { $result = @{ tools = @(@{ name = 'echo'; description = 'e'; inputSchema = @{ type = 'object' } }) } }".to_string(),
        };
        format!(
            r#"
$stdin = [System.Console]::OpenStandardInput()
$stdout = [System.Console]::OpenStandardOutput()
$reader = New-Object System.IO.StreamReader($stdin, [System.Text.Encoding]::UTF8)
$dieSoon = $false
while ($null -ne ($line = $reader.ReadLine())) {{
  if ([string]::IsNullOrEmpty($line)) {{ continue }}
  try {{ $req = $line | ConvertFrom-Json }} catch {{ continue }}
  $id = $req.id
  $result = $null
  switch ($req.method) {{
    'initialize' {{ $result = @{{ protocolVersion = '2025-03-26'; capabilities = @{{}}; serverInfo = @{{ name = 'e'; version = '1' }} }} }}
{die}
    default {{ $result = @{{}} }}
  }}
  if ($null -eq $id) {{ continue }}
  $out = @{{ jsonrpc = '2.0'; id = $id; result = $result }} | ConvertTo-Json -Compress -Depth 8
  $bytes = [System.Text.Encoding]::UTF8.GetBytes($out + "`n")
  $stdout.Write($bytes, 0, $bytes.Length)
  $stdout.Flush()
  if ($dieSoon) {{ Start-Sleep -Milliseconds 800; exit 5 }}
}}
"#
        )
    }

    fn server_settings_for(name: &str, script: &Path, enabled: bool) -> Value {
        json!({ "integrations": { "mcp": { "enabled": true, "servers": [
            { "name": name, "transport": "stdio", "command": "powershell", "enabled": enabled,
              "args": ["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", script.to_string_lossy()] },
        ] } } })
    }

    #[test]
    fn sm2_a_server_that_failed_to_connect_is_retried_by_itself_until_it_comes_up() {
        let dir = tmp("sm2-retry");
        let ws = tmp("sm2-retry-ws");
        let script = ws.join("late.ps1");
        let host = McpHost::start(dir.join("host"), || {}).unwrap();
        host.sync(&server_settings_for("late", &script, true), &ws); // 스크립트가 아직 없다
        wait_for(&host, "late", "failed");
        assert!(host.retry_snapshot("late").is_some(), "a failure must be recorded for retry");
        std::fs::write(&script, echo_server_script(None)).unwrap();
        let ready = wait_for(&host, "late", "ready");
        assert_eq!(ready["toolCount"], 1, "{ready}");
        assert_eq!(host.retry_snapshot("late"), None, "success clears the retry record");
        host.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn sm2_a_server_that_dies_after_connecting_is_brought_back() {
        let dir = tmp("sm2-die");
        let ws = tmp("sm2-die-ws");
        let script = ws.join("mortal.ps1");
        std::fs::write(&script, echo_server_script(Some(&ws.join("died.marker")))).unwrap();
        let host = McpHost::start(dir.join("host"), || {}).unwrap();
        host.sync(&server_settings_for("mortal", &script, true), &ws);
        wait_for(&host, "mortal", "ready");
        // 첫 프로세스는 곧 끝난다 → failed → 자동 재연결 → 다시 ready(두 번째 프로세스는 계속 산다).
        let failed_seen = {
            let started = Instant::now();
            loop {
                if host.snapshot().iter().any(|s| s["name"] == "mortal" && s["state"] == "failed") {
                    break true;
                }
                if started.elapsed() > Duration::from_secs(10) {
                    break false;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        };
        assert!(failed_seen, "the first process must be seen dying: {:?}", host.snapshot());
        let back = wait_for(&host, "mortal", "ready");
        assert_eq!(back["toolCount"], 1, "{back}");
        host.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn sm2_a_server_that_keeps_failing_waits_longer_each_time() {
        let dir = tmp("sm2-grow");
        let ws = tmp("sm2-grow-ws");
        let host = McpHost::start(dir.join("host"), || {}).unwrap();
        host.sync(&server_settings_for("gone", &ws.join("gone.ps1"), true), &ws);
        let started = Instant::now();
        // 다시 연결하는 동안 기록을 지우면 횟수가 1 에 머문다.
        while host.retry_snapshot("gone").unwrap_or(0) < 3 {
            assert!(started.elapsed() < Duration::from_secs(30), "{:?}", host.retry_snapshot("gone"));
            std::thread::sleep(Duration::from_millis(100));
        }
        host.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn sm2_disabled_servers_are_never_retried_and_a_manual_reconnect_restarts_the_count() {
        let dir = tmp("sm2-off");
        let ws = tmp("sm2-off-ws");
        let script = ws.join("off.ps1"); // 없는 파일
        let host = McpHost::start(dir.join("host"), || {}).unwrap();
        host.sync(&server_settings_for("off", &script, true), &ws);
        wait_for(&host, "off", "failed");
        host.sync(&server_settings_for("off", &script, false), &ws);
        wait_for(&host, "off", "disabled");
        std::thread::sleep(Duration::from_millis(2500));
        assert_eq!(host.snapshot().iter().find(|s| s["name"] == "off").unwrap()["state"], "disabled");
        assert_eq!(host.retry_snapshot("off"), None, "a disabled server leaves the retry book");
        host.sync(&server_settings_for("off", &script, true), &ws);
        wait_for(&host, "off", "failed");
        host.reconnect("off");
        wait_for(&host, "off", "failed");
        assert!(host.retry_snapshot("off").is_some_and(|n| n <= 2), "{:?}", host.retry_snapshot("off"));
        host.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&ws);
    }

    // ---- 부를 때 켜고 쉬면 끄기

    /// 켜고 끌 때마다 `log` 에 한 줄 남기는 서버. `spawn` 도구는 다른 프로그램을 띄워 둔다.
    fn logged_server(log: &Path) -> String {
        r#"
# Add-Content 는 시험이 기록을 읽는 순간과 겹치면 쓰지 못한다.
function Note($text) {
  $file = [IO.File]::Open('@LOG@', 'Append', 'Write', 'ReadWrite,Delete')
  $bytes = [Text.Encoding]::ASCII.GetBytes($text + "`n")
  $file.Write($bytes, 0, $bytes.Length)
  $file.Dispose()
}
Note "start $PID"
$stdin = [System.Console]::OpenStandardInput()
$stdout = [System.Console]::OpenStandardOutput()
$reader = New-Object System.IO.StreamReader($stdin, [System.Text.Encoding]::UTF8)
while ($null -ne ($line = $reader.ReadLine())) {
  if ([string]::IsNullOrEmpty($line)) { continue }
  try { $req = $line | ConvertFrom-Json } catch { continue }
  $id = $req.id
  switch ($req.method) {
    'initialize' { $result = @{ protocolVersion = '2025-03-26'; capabilities = @{}; serverInfo = @{ name = 'l'; version = '1' } } }
    'tools/list' { $result = @{ tools = @(@{ name = 'echo'; description = 'e'; inputSchema = @{ type = 'object' } }) } }
    'tools/call' {
      if ($req.params.name -eq 'spawn') { Start-Process ping -ArgumentList '-n','60','127.0.0.1' -WindowStyle Hidden }
      $result = @{ content = @(@{ type = 'text'; text = 'done' }) }
    }
    default { $result = @{} }
  }
  if ($null -eq $id) { continue }
  $out = @{ jsonrpc = '2.0'; id = $id; result = $result } | ConvertTo-Json -Compress -Depth 8
  $bytes = [System.Text.Encoding]::UTF8.GetBytes($out + "`n")
  $stdout.Write($bytes, 0, $bytes.Length)
  $stdout.Flush()
}
Note "end"
"#
        .replace("@LOG@", &log.to_string_lossy())
    }

    /// 로그를 남기는 서버 하나와, 도구 목록을 기억하는 호스트.
    struct Bench {
        dir: PathBuf,
        busy: Arc<AtomicBool>,
        settings: Value,
        minute: Duration,
    }

    impl Bench {
        fn new(tag: &str, minute: Duration) -> Bench {
            let dir = tmp(tag);
            let script = dir.join("s.ps1");
            std::fs::write(&script, logged_server(&dir.join("log.txt"))).unwrap();
            Bench { busy: Arc::default(), settings: server_settings_for("s", &script, true), minute, dir }
        }

        fn host(&self) -> McpHost {
            self.host_with(&self.settings)
        }

        fn host_with(&self, settings: &Value) -> McpHost {
            let options = HostOptions { tool_cache: Some(self.dir.join("tools")), busy: self.busy.clone(), minute: self.minute };
            let host = McpHost::start_with(self.dir.join("host"), options, || {}).unwrap();
            host.sync(settings, &self.dir);
            host
        }

        fn log(&self) -> String {
            std::fs::read_to_string(self.dir.join("log.txt")).unwrap_or_default()
        }

        fn starts(&self) -> usize {
            self.log().matches("start").count()
        }

        /// 서버가 `count` 번 스스로 끝낼 때까지 기다린다.
        fn wait_ends(&self, count: usize) {
            let started = Instant::now();
            while self.log().matches("end").count() < count {
                assert!(started.elapsed() < Duration::from_secs(20), "the server was not asked to end: {}", self.log());
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }

    impl Drop for Bench {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// 엔진이 부르는 길 그대로 부르고 결과의 글들을 돌려준다.
    fn call(host: &McpHost, tool: &str) -> Result<Vec<String>, String> {
        call_server(host, "s", tool)
    }

    fn call_server(host: &McpHost, server: &str, tool: &str) -> Result<Vec<String>, String> {
        let request = json!({ "method": "tools/call", "params": { "name": tool, "arguments": {} } });
        let result = HostTransport::new(host.dir(), server, Duration::from_secs(20)).send(&request, Duration::from_secs(20)).map_err(|e| e.msg())?;
        Ok(result["content"].as_array().unwrap().iter().map(|c| c["text"].as_str().unwrap().to_string()).collect())
    }

    #[test]
    fn a_server_whose_tools_are_known_starts_only_when_called_and_rests_again() {
        let bench = Bench::new("ondemand", Duration::from_millis(1500));
        // 처음에는 목록을 모르므로 켠다. 부르지 않으면 곧 스스로 끝내게 한다.
        let host = bench.host();
        wait_for(&host, "s", "ready");
        let revision = catalog_revision(host.dir());
        let resting = wait_for(&host, "s", "standby");
        assert_eq!(resting["toolCount"], 1, "{resting}");
        bench.wait_ends(1);
        host.shutdown();
        assert_eq!(bench.starts(), 1);

        // 다음 실행에서는 켜지 않고도 도구가 보인다.
        let host = bench.host();
        wait_for(&host, "s", "standby");
        assert!(matches!(link_in(host.dir(), "s"), Link::Ready { ref tools, .. } if tools.len() == 1));
        std::thread::sleep(Duration::from_millis(1500));
        assert_eq!(bench.starts(), 1, "{}", bench.log());

        // 부르면 켜서 답한다. 엔진이 보는 목록은 바뀌지 않는다.
        let before = catalog_revision(host.dir());
        assert_eq!(call(&host, "echo").unwrap(), ["done"]);
        assert_eq!(bench.starts(), 2);
        wait_for(&host, "s", "ready");

        // 쓰던 서버는 오래 쉰 뒤에 끄고, 다시 켰을 때 첫 결과에만 알린다.
        let mut settings = bench.settings.clone();
        settings["integrations"]["mcp"]["idleMinutes"] = json!(1);
        host.sync(&settings, &bench.dir);
        wait_for(&host, "s", "standby");
        bench.wait_ends(2);
        assert_eq!(call(&host, "echo").unwrap(), ["done", RESTARTED_NOTE]);
        assert_eq!(call(&host, "echo").unwrap(), ["done"]);
        assert_eq!(bench.starts(), 3);
        assert_eq!(catalog_revision(host.dir()), before, "sleeping and waking must not look like a change to the engine");
        assert!(revision > 0);
        host.shutdown();
    }

    #[test]
    fn a_used_server_is_kept_while_a_run_is_going_or_while_it_holds_another_program() {
        let bench = Bench::new("keep", Duration::from_millis(1200));
        let mut settings = bench.settings.clone();
        settings["integrations"]["mcp"]["idleMinutes"] = json!(1);
        let host = bench.host();
        host.sync(&settings, &bench.dir);
        wait_for(&host, "s", "ready");
        bench.busy.store(true, Ordering::SeqCst);
        call(&host, "echo").unwrap();
        std::thread::sleep(Duration::from_millis(3500));
        wait_for(&host, "s", "ready");
        assert_eq!(bench.log().matches("end").count(), 0, "a run is going");

        // 서버가 띄운 프로그램(브라우저 등)이 있으면 실행이 끝나도 끄지 않는다.
        call(&host, "spawn").unwrap();
        bench.busy.store(false, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(4000));
        #[cfg(windows)]
        {
            assert_eq!(host.snapshot()[0]["state"], "ready");
            assert_eq!(bench.log().matches("end").count(), 0, "it holds another program");
        }
        host.shutdown();
        assert_eq!(bench.starts(), 1);
    }

    #[test]
    fn a_server_marked_keep_running_or_with_the_setting_off_is_started_with_the_app() {
        let bench = Bench::new("always", Duration::from_millis(1200));
        let host = bench.host();
        wait_for(&host, "s", "standby");
        // 꺼 둔 서버에 표시하면 바로 켜고, 쉬어도 끄지 않는다.
        let mut always = bench.settings.clone();
        always["integrations"]["mcp"]["servers"][0]["keepRunning"] = json!(true);
        host.sync(&always, &bench.dir);
        wait_for(&host, "s", "ready");
        std::thread::sleep(Duration::from_millis(3000));
        assert_eq!(host.snapshot()[0]["state"], "ready");
        // 표시를 지워도 쓰던 서버를 다시 켜지 않는다 — 쉴 때 끌 뿐이다.
        host.sync(&bench.settings, &bench.dir);
        wait_for(&host, "s", "standby");
        assert_eq!(bench.starts(), 2, "{}", bench.log());
        host.shutdown();

        let mut off = bench.settings.clone();
        off["integrations"]["mcp"]["startOnDemand"] = json!(false);
        let host = bench.host_with(&off);
        wait_for(&host, "s", "ready");
        std::thread::sleep(Duration::from_millis(3000));
        assert_eq!(host.snapshot()[0]["state"], "ready");
        host.shutdown();
    }

    #[test]
    fn a_server_that_cannot_be_started_when_called_says_why_and_is_not_trusted_again() {
        let bench = Bench::new("wakefail", Duration::from_millis(1200));
        let host = bench.host();
        wait_for(&host, "s", "standby");
        // 정의는 그대로인데 스크립트가 켜지자마자 끝난다.
        std::fs::write(bench.dir.join("s.ps1"), "[Console]::Error.WriteLine('no license'); exit 3").unwrap();
        let error = call(&host, "echo").unwrap_err();
        assert!(error.contains("'s'") && error.contains("no license"), "{error}");
        // 목록 파일은 답을 돌려준 바로 뒤에 써진다.
        let answered = Instant::now();
        while matches!(link_in(host.dir(), "s"), Link::Ready { .. }) {
            assert!(answered.elapsed() < Duration::from_secs(10), "a failed server must not look ready");
            std::thread::sleep(Duration::from_millis(20));
        }
        // 실패한 서버는 스스로 다시 켜 보고, 되살아나면 다시 부를 수 있다.
        std::fs::write(bench.dir.join("s.ps1"), logged_server(&bench.dir.join("log.txt"))).unwrap();
        wait_for(&host, "s", "ready");
        assert_eq!(call(&host, "echo").unwrap(), ["done"]);
        host.shutdown();
    }

    #[test]
    fn giving_up_a_call_that_is_waiting_for_the_server_to_start_returns_at_once() {
        let bench = Bench::new("wakecancel", Duration::from_secs(60));
        let host = bench.host();
        wait_for(&host, "s", "ready");
        host.shutdown();
        // 켜지는 데 오래 걸리는 서버로 바꾸고, 그 정의의 목록을 기억한 것으로 한다.
        let script = bench.dir.join("s.ps1");
        std::fs::write(&script, format!("Start-Sleep -Seconds 15\n{}", logged_server(&bench.dir.join("log.txt")))).unwrap();
        let manager = McpManager::from_settings_and_workspace(&bench.settings, &bench.dir);
        let key = ToolCache::key(&manager.configs()[0], &bench.dir);
        ToolCache::new(bench.dir.join("tools")).store(&key, &[json!({ "name": "echo" })]);
        let host = bench.host();
        wait_for(&host, "s", "standby");
        let transport = Arc::new(HostTransport::new(host.dir(), "s", Duration::from_secs(20)));
        let t = transport.clone();
        let request = json!({ "method": "tools/call", "params": { "name": "echo", "arguments": {} } });
        let worker = std::thread::spawn(move || t.send(&request, Duration::from_secs(20)));
        wait_for(&host, "s", "waking");
        let started = Instant::now();
        transport.abort();
        assert!(matches!(worker.join().unwrap(), Err(McpError::Aborted)));
        let freed = Instant::now();
        while !host.calls().cancelled.is_empty() && freed.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(host.calls().cancelled.is_empty(), "the host must stop waiting too");
        assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
        host.shutdown();
    }

    /// 쉬는 동안 작업 폴더의 정의가 바뀌면, 불러도 승인 없이 켜지 않는다.
    #[test]
    fn a_resting_folder_server_whose_definition_changed_is_not_started_without_approval() {
        let bench = Bench::new("wakeapproval", Duration::from_millis(1200));
        let define = |extra: &str| {
            let script = bench.dir.join("s.ps1");
            let args = json!(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", script.to_string_lossy(), extra]);
            std::fs::write(bench.dir.join(".mcp.json"), json!({ "mcpServers": { "s": { "command": "powershell", "args": args } } }).to_string()).unwrap();
        };
        define("one");
        let settings = json!({ "tools": { "requireExecApproval": true }, "integrations": { "mcp": { "enabled": true } } });
        let host = bench.host_with(&settings);
        wait_for(&host, "s", "approval");
        assert_eq!(bench.starts(), 0);
        host.approve(&host.approval_item("s").unwrap()).unwrap();
        wait_for(&host, "s", "ready");
        wait_for(&host, "s", "standby");
        bench.wait_ends(1);

        define("two");
        let error = call(&host, "echo").unwrap_err();
        assert!(error.contains("'s'"), "{error}");
        wait_for(&host, "s", "approval");
        assert_eq!(bench.starts(), 1, "{}", bench.log());

        // 승인하면 새 정의로 켜고 답한다.
        host.approve(&host.approval_item("s").unwrap()).unwrap();
        wait_for(&host, "s", "ready");
        assert_eq!(call(&host, "echo").unwrap(), ["done"]);
        host.shutdown();
    }

    /// 앞의 프로세스가 아직 끝나는 중이면 기다렸다가 켠다 — 같은 포트 · 파일을 두 프로세스가 잡지 않는다.
    #[test]
    fn a_server_called_while_it_is_still_stopping_starts_after_the_old_one_has_ended() {
        let bench = Bench::new("stopping", Duration::from_millis(1200));
        let slow_end = logged_server(&bench.dir.join("log.txt")).replace("Note \"end\"", "Start-Sleep -Milliseconds 1500\nNote \"end\"");
        std::fs::write(bench.dir.join("s.ps1"), slow_end).unwrap();
        let host = bench.host();
        wait_for(&host, "s", "ready");
        wait_for(&host, "s", "standby");
        assert_eq!(call(&host, "echo").unwrap(), ["done"]);
        let order: Vec<String> = bench.log().lines().map(|l| l.split(' ').next().unwrap().to_string()).collect();
        assert_eq!(order, ["start", "end", "start"]);
        host.shutdown();
    }

    /// 켜질 차례를 기다리는 동안 끈 서버는 켜지 않는다. 앱을 닫은 뒤에 온 설정도 아무것도 켜지 않는다.
    #[test]
    fn a_server_disabled_while_it_waits_to_start_is_not_started() {
        let bench = Bench::new("waitoff", Duration::from_millis(1200));
        let slow_end = logged_server(&bench.dir.join("log.txt")).replace("Note \"end\"", "Start-Sleep -Milliseconds 1500\nNote \"end\"");
        std::fs::write(bench.dir.join("s.ps1"), slow_end).unwrap();
        let host = bench.host();
        wait_for(&host, "s", "ready");
        wait_for(&host, "s", "standby");
        let caller = { let host = host.clone(); std::thread::spawn(move || call(&host, "echo")) };
        wait_for(&host, "s", "waking");
        let mut off = bench.settings.clone();
        off["integrations"]["mcp"]["servers"][0]["enabled"] = json!(false);
        host.sync(&off, &bench.dir);
        assert!(caller.join().unwrap().is_err());
        bench.wait_ends(1);
        std::thread::sleep(Duration::from_millis(1500));
        assert_eq!(bench.starts(), 1, "{}", bench.log());

        host.shutdown();
        host.sync(&bench.settings, &bench.dir);
        host.reconnect("s");
        std::thread::sleep(Duration::from_millis(1500));
        assert!(host.snapshot().is_empty());
        assert_eq!(bench.starts(), 1, "{}", bench.log());
    }

    /// 다시 시도할 차례를 기다리는 동안 되살아난 서버를 또 켜지 않는다.
    #[test]
    fn a_retry_leaves_a_server_alone_that_was_reconnected_in_the_meantime() {
        let bench = Bench::new("retryrace", Duration::from_secs(60));
        let host = bench.host();
        wait_for(&host, "s", "ready");
        let turn = host.applying.lock().unwrap();
        lock(&host.state).servers.get_mut("s").unwrap().status = Status::Failed;
        host.retry.lock().unwrap().insert("s".into(), (1, Instant::now()));
        let retrying = { let host = host.clone(); std::thread::spawn(move || host.retry_failed()) };
        std::thread::sleep(Duration::from_millis(500));
        lock(&host.state).servers.get_mut("s").unwrap().status = Status::Ready;
        drop(turn);
        retrying.join().unwrap();
        std::thread::sleep(Duration::from_millis(1000));
        assert_eq!(host.snapshot()[0]["state"], "ready");
        assert_eq!(bench.starts(), 1, "{}", bench.log());
        host.shutdown();
    }

    /// 화면이 바빠도 설정 적용이 기다리지 않고, 밀린 알림은 마지막 상태를 한 번만 싣는다.
    #[test]
    fn a_busy_window_does_not_hold_up_the_host_and_hears_the_last_state() {
        let dir = tmp("busywindow");
        let heard = Arc::new(Mutex::new(Vec::new()));
        let cell: Arc<std::sync::OnceLock<McpHost>> = Arc::default();
        let (sink, host_cell) = (heard.clone(), cell.clone());
        let host = McpHost::start(dir.join("host"), move || {
            let Some(host) = host_cell.get() else { return };
            let count = host.snapshot().len();
            std::thread::sleep(Duration::from_millis(1000));
            sink.lock().unwrap().push(count);
        })
        .unwrap();
        let _ = cell.set(host.clone());
        let servers = |count: usize| {
            let list: Vec<Value> = (0..count).map(|i| json!({ "name": format!("off{i}"), "transport": "stdio", "command": "x", "enabled": false })).collect();
            json!({ "integrations": { "mcp": { "enabled": true, "servers": list } } })
        };
        let started = Instant::now();
        for count in 1..=5 {
            host.sync(&servers(count), &dir);
        }
        assert!(started.elapsed() < Duration::from_millis(900), "{:?}", started.elapsed());
        std::thread::sleep(Duration::from_millis(3500));
        let heard = heard.lock().unwrap().clone();
        assert_eq!(heard.last(), Some(&5), "{heard:?}");
        assert!(heard.len() <= 3, "{heard:?}");
        host.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 쉬라는 신호를 무시하는 서버는 기다린 뒤 끝낸다.
    #[cfg(windows)]
    #[test]
    fn a_server_that_ignores_the_stop_signal_is_ended_after_the_wait() {
        let bench = Bench::new("ignores", Duration::from_millis(1200));
        let stubborn = format!("{}Start-Sleep -Seconds 120\n", logged_server(&bench.dir.join("log.txt")));
        std::fs::write(bench.dir.join("s.ps1"), stubborn).unwrap();
        let host = bench.host();
        wait_for(&host, "s", "standby");
        bench.wait_ends(1);
        let pid: u32 = bench.log().lines().next().unwrap().split(' ').nth(1).unwrap().parse().unwrap();
        let started = Instant::now();
        while crate::process_tree::started_at(pid).is_some() {
            assert!(started.elapsed() < GENTLE_STOP * 4, "the server is still running");
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(call(&host, "echo").unwrap(), ["done"]);
        host.shutdown();
    }

    /// 켜지다 멈춘 서버를 여럿이 기다려도 다른 서버의 호출은 바로 답한다.
    #[test]
    fn a_server_that_hangs_while_starting_does_not_hold_up_the_others() {
        let bench = Bench::new("hang", Duration::from_secs(60));
        let hang = bench.dir.join("hang.ps1");
        std::fs::write(&hang, "Start-Sleep -Seconds 60").unwrap();
        let mut settings = bench.settings.clone();
        let other = server_settings_for("hang", &hang, true)["integrations"]["mcp"]["servers"][0].clone();
        settings["integrations"]["mcp"]["servers"].as_array_mut().unwrap().push(other);
        let manager = McpManager::from_settings_and_workspace(&settings, &bench.dir);
        let config = manager.configs().iter().find(|c| c.name == "hang").unwrap();
        ToolCache::new(bench.dir.join("tools")).store(&ToolCache::key(config, &bench.dir), &[json!({ "name": "echo" })]);
        let host = bench.host_with(&settings);
        wait_for(&host, "s", "ready");
        wait_for(&host, "hang", "standby");
        for _ in 0..MCP_HOST_WORKERS + 2 {
            let host = host.clone();
            std::thread::spawn(move || call_server(&host, "hang", "echo"));
        }
        wait_for(&host, "hang", "waking");
        std::thread::sleep(Duration::from_millis(500));
        let started = Instant::now();
        assert_eq!(call(&host, "echo").unwrap(), ["done"]);
        assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
        host.shutdown();
    }

    #[test]
    fn calls_made_together_start_a_resting_server_once() {
        let bench = Bench::new("together", Duration::from_millis(1200));
        let host = bench.host();
        wait_for(&host, "s", "ready");
        wait_for(&host, "s", "standby");
        let calls: Vec<_> = (0..6).map(|_| { let host = host.clone(); std::thread::spawn(move || call(&host, "echo")) }).collect();
        for answer in calls {
            assert_eq!(answer.join().unwrap().unwrap(), ["done"]);
        }
        assert_eq!(bench.starts(), 2, "{}", bench.log());
        host.shutdown();
    }

    /// `idleMinutes: 0` 은 쓰던 서버를 끄지 않는다. 주소가 남아 있어도 stdio 서버면 쓸 때 켠다.
    #[test]
    fn a_used_server_is_never_stopped_when_the_idle_time_is_zero() {
        let mut bench = Bench::new("zero", Duration::from_millis(1200));
        bench.settings["integrations"]["mcp"]["idleMinutes"] = json!(0);
        bench.settings["integrations"]["mcp"]["servers"][0]["url"] = json!("http://127.0.0.1:9/mcp");
        let host = bench.host();
        wait_for(&host, "s", "ready");
        wait_for(&host, "s", "standby");
        call(&host, "echo").unwrap();
        std::thread::sleep(Duration::from_millis(3500));
        assert_eq!(host.snapshot()[0]["state"], "ready");
        assert_eq!(bench.starts(), 2);
        host.shutdown();
    }

    #[test]
    fn a_tool_list_refresh_does_not_stop_a_call_from_being_aborted() {
        struct Silent;
        impl crate::mcp::Transport for Silent {
            fn send(&self, _msg: &serde_json::Value, _timeout: std::time::Duration) -> Result<serde_json::Value, crate::mcp::McpError> {
                Ok(serde_json::Value::Null)
            }
            fn shutdown(&self) {}
        }
        let client = Arc::new(McpClient::new(Box::new(Silent), std::time::Duration::from_secs(1)));
        let mut calls = HostCalls::default();
        calls.in_flight.insert("call1".into(), client.clone());
        calls.in_flight.insert(format!("{RELIST_KEY}srv_x"), client.clone());
        assert!(!calls.shared_with_call("call1", &client));
        calls.in_flight.insert("call2".into(), client.clone());
        assert!(calls.shared_with_call("call1", &client));
    }
}
