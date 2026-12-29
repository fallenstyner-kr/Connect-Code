//! Native Rust A2A (Agent2Agent v1, `lf.a2a.v1`) protocol implementation.
//!
//! Tailored for Connect Code (`D:\0.Github\A2A` reference):
//! - Spec-aligned data structures (`AgentCard`, `AgentInterface`, `AgentSkill`, `Task`, `TaskState`,
//!   `Message`, `Part`, `Artifact`, JSON-RPC 2.0 + HTTP+JSON bindings)
//! - Thread-safe `A2aTaskStore` & persistent audit log (`logs/a2a-tasks.jsonl`)
//! - Async `A2aClient` (`discover_agent_card`, `send_message`, `get_task`, `cancel_task`, `verify_endpoint`)
//! - Pure Tokio loopback `A2aHttpServer` (`/.well-known/agent-card.json`, JSON-RPC `POST /`,
//!   HTTP+JSON `/message:send`, `/tasks/{id}`, `/tasks/{id}:cancel`)

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::future::Future;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

pub const A2A_PROTOCOL_VERSION: &str = "1.0";
pub const WELL_KNOWN_AGENT_CARD_PATH: &str = "/.well-known/agent-card.json";
const MAX_HTTP_BODY_BYTES: usize = 4 * 1024 * 1024;
/// Z-05: 요청 헤더 상한 — 정상 요청은 수 KB 다. 헤더 끝을 못 찾은 채 이 크기를 넘으면 431 로 거절한다.
const MAX_HTTP_HEADER_BYTES: usize = 64 * 1024;
/// Agent Card 응답 본문 상한.
const MAX_CARD_BYTES: usize = 1024 * 1024;
const DEFAULT_LOG_READ_LIMIT: usize = 40;
/// D-10(plan/14): 작업 로그가 이 크기를 넘으면 한 번 `.1` 로 돌린다(최근 1개만 유지).
const A2A_LOG_MAX_BYTES: u64 = 5 * 1024 * 1024;
/// 최근 항목을 읽을 때 항목 하나에 잡는 바이트 상한(끝에서부터 이만큼×개수만 읽는다).
const A2A_LOG_BYTES_PER_ENTRY: u64 = 4096;
/// M-43(plan/49): 작업 로그 한 항목에 적는 실패 사유의 글자 수 상한.
const A2A_LOG_ERROR_CHARS: usize = 4000;
/// M-2(plan/17): 동시에 열 수 있는 연결 수와, 그중 느린 핸들러(`message/send`)가 붙잡을 수 있는 수.
/// 핸들러 몫을 연결 몫보다 작게 둬서 핸들러가 전부 묶여도 Agent Card 조회·상태 조회·취소는 항상 받을 수 있다.
const MAX_CONNECTIONS: usize = 64;
const MAX_HANDLERS: usize = 32;
/// 핸들러 한 번의 상한 — 서브 에이전트 호출의 최대 시간(600초)에 여유 60초.
const HANDLER_TIMEOUT_SECS: u64 = 660;
/// M-1(plan/17): A2A 호출이 서로를 다시 부르는 깊이 상한. 이를 넘으면 순환으로 보고 거절한다.
pub const MAX_A2A_HOPS: u32 = 4;
/// 호출 깊이를 실어 보내는 요청 헤더.
pub const A2A_HOPS_HEADER: &str = "X-Connect-A2A-Hops";

tokio::task_local! {
    /// 지금 처리 중인 A2A 요청의 호출 깊이 — 서버가 핸들러를 이 범위 안에서 실행하고, 클라이언트는 `+1` 을 헤더로 보낸다.
    pub static A2A_HOPS: u32;
}

/// M-10(plan/49): 답을 기다리는 호출자의 연결 상태.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum CallerState {
    #[default]
    Listening,
    /// 상대가 쓰기를 닫았다 — 떠났는지, 보낸 뒤 쓰기만 닫고 답을 기다리는지 구별할 수 없다.
    Closed,
    /// 연결이 강제로 끊겼다 — 답을 받을 길이 없다.
    Reset,
}

/// 답을 기다리는 호출자의 연결을 가리키는 손잡이(복제본은 같은 연결을 본다).
#[derive(Clone, Default)]
pub struct CallerLink(Arc<tokio::sync::watch::Sender<CallerState>>);

impl CallerLink {
    fn is_gone(&self) -> bool {
        *self.0.borrow() != CallerState::Listening
    }

    /// 연결이 강제로 끊길 때까지 기다린다(끊기지 않으면 끝나지 않는다).
    pub async fn reset(&self) {
        let _ = self.0.subscribe().wait_for(|s| *s == CallerState::Reset).await;
    }
}

tokio::task_local! {
    static A2A_CALLER: CallerLink;
}

/// 지금 처리 중인 요청의 호출자. 서버를 거치지 않은 호출은 늘 듣고 있는 것으로 본다.
pub fn current_caller() -> CallerLink {
    A2A_CALLER.try_with(Clone::clone).unwrap_or_default()
}

/// 핸들러가 도는 동안 호출자의 연결을 지켜본다. 요청 뒤에 더 온 바이트는 읽지 않는 값이라 버리고, 계속 보내면 그만 본다.
async fn watch_caller(stream: &TcpStream, caller: &CallerLink) -> std::convert::Infallible {
    let (mut buf, mut extra) = ([0u8; 1024], 0usize);
    while extra < MAX_HTTP_HEADER_BYTES && stream.readable().await.is_ok() {
        match stream.try_read(&mut buf) {
            Ok(0) => {
                caller.0.send_replace(CallerState::Closed);
                break;
            }
            Ok(n) => extra += n,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(_) => {
                caller.0.send_replace(CallerState::Reset);
                break;
            }
        }
    }
    std::future::pending().await
}

/// 클라이언트가 이번 요청에 실을 호출 깊이(바깥 요청 깊이 + 1, 바깥 요청이 없으면 1).
pub fn outgoing_hops() -> u32 {
    A2A_HOPS.try_with(|h| *h).unwrap_or(0).saturating_add(1)
}

/// Y-04: `returnImmediately` 로 응답한 뒤 뒤에서 마저 도는 작업의 동시 상한 — 응답이 나간 뒤에도 자리를 잡고 있는다
/// (동기 호출은 `call_handler` 의 `work_sem` 이 이 일을 한다).
static BACKGROUND_SEM: std::sync::OnceLock<Arc<tokio::sync::Semaphore>> = std::sync::OnceLock::new();

/// 뒤에서 도는 작업 한 자리를 잡는다. 가득 찼으면 `None`.
pub fn try_background_permit() -> Option<tokio::sync::OwnedSemaphorePermit> {
    BACKGROUND_SEM
        .get_or_init(|| Arc::new(tokio::sync::Semaphore::new(MAX_HANDLERS)))
        .clone()
        .try_acquire_owned()
        .ok()
}

/// 뒤에서 도는 작업을 호출한 요청의 홉 깊이 안에서, 핸들러 제한 시간과 함께 실행하는 퓨처로 감싼다. 시간이 넘으면 `None`.
/// `tokio::spawn` 은 task-local(`A2A_HOPS`)을 물려주지 않으므로 spawn 하기 **전에** 이 함수로 감싼다.
pub fn bounded_in_current_hops<F: Future>(fut: F) -> impl Future<Output = Option<F::Output>> {
    let hops = A2A_HOPS.try_with(|h| *h).unwrap_or(0);
    A2A_HOPS.scope(hops, async move { tokio::time::timeout(handler_timeout(), fut).await.ok() })
}

/// 시간 초과로 끝난 요청의 오류 앞에 붙는 표지 — 원격이 아직 처리 중일 수 있어 다시 보내지 않는다(`is_retryable_send_error`).
pub const TIMEOUT_MARK: &str = "[timeout] ";
/// 연결하지 못한 요청의 표지 — 원격이 받은 적이 없으므로 다시 보내도 같은 일이 겹치지 않는다.
pub const CONNECT_MARK: &str = "[connect] ";
/// 원격이 바빠서 일을 시작하지 않고 돌려보낸 요청(JSON-RPC `-32009`)의 표지 — 다시 보낸다.
pub const BUSY_MARK: &str = "[busy] ";
/// "바쁨"의 JSON-RPC 오류 번호.
const RPC_BUSY: i32 = -32009;

/// 경로 한 조각으로 쓸 값을 퍼센트 인코딩한다(영숫자와 `-_.~` 만 그대로). 원격이 돌려준 작업 id 에 `/`·`?` 가 있어도
/// 요청 경로가 바뀌지 않게 한다.
pub(crate) fn encode_path_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn send_error(what: &str, e: &reqwest::Error) -> String {
    if e.is_connect() {
        format!("{CONNECT_MARK}{what}: {e}")
    } else if e.is_timeout() {
        format!("{TIMEOUT_MARK}{what}: {e} (the remote agent may still be working on it)")
    } else {
        format!("{what}: {e}")
    }
}

/// 보내기 오류를 다시 시도해 볼 만한가 — 원격에 닿지 못했거나(연결 실패) 원격이 바쁨으로 돌려보낸 것(JSON-RPC 바쁨 · 429 · 503)만.
/// 보낸 뒤의 시간 초과 · 끊김 · 본문 읽기 실패와 그 밖의 5xx(500 · 중계 서버의 502 · 504)는 원격이 이미 그 일을 했거나 하고 있을 수
/// 있어 다시 보내면 작업이 겹치고, 4xx(인증 · 요청 오류) · 응답 해석 실패는 다시 보내도 같다.
pub fn is_retryable_send_error(e: &str) -> bool {
    matches!(http_status(e), Some(429 | 503)) || e.starts_with(CONNECT_MARK) || e.starts_with(BUSY_MARK)
}

/// `HTTP 503: …` 꼴 오류의 상태 코드.
fn http_status(e: &str) -> Option<u16> {
    e.strip_prefix("HTTP ")?.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()
}

/// 요청이 원격에 닿은 뒤 답을 받지 못한 오류인가(시간 초과 · 끊김 · 본문 읽기 실패 · 중계 서버의 502/504) — 원격이 아직 그 일을
/// 하고 있을 수 있다.
pub fn may_still_be_running(e: &str) -> bool {
    if matches!(http_status(e), Some(502 | 504)) {
        return true;
    }
    let e = e.strip_prefix(TIMEOUT_MARK).unwrap_or(e);
    ["A2A JSON-RPC", "A2A HTTP+JSON", "A2A response"]
        .iter()
        .filter_map(|p| e.strip_prefix(p))
        .any(|rest| rest.starts_with(" send failed") || rest.starts_with(" read error"))
}

#[cfg(test)]
thread_local! {
    /// 시험마다 따로다(시험의 서버는 그 시험의 스레드에서 돈다) — 함께 도는 다른 시험의 긴 요청을 끊지 않게.
    static TEST_HANDLER_TIMEOUT_MS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

fn handler_timeout() -> Duration {
    #[cfg(test)]
    {
        let ms = TEST_HANDLER_TIMEOUT_MS.get();
        if ms > 0 {
            return Duration::from_millis(ms);
        }
    }
    Duration::from_secs(HANDLER_TIMEOUT_SECS)
}

/// 동시 처리 한도에 걸렸을 때의 문구 — 핸들러가 이 문구로 거절하면 503 으로 바뀐다.
pub const A2A_BUSY_MESSAGE: &str = "A2A server is busy; retry later";

/// 핸들러를 부르지 못했거나 끝내지 못한 이유.
enum HandlerFailure {
    /// 동시 처리 한도 초과.
    Busy,
    /// 시간 제한 초과.
    Timeout,
    /// A2A 호출이 서로를 되부르는 순환.
    Loop,
    /// 핸들러가 오류를 돌려줌.
    Failed(String),
}

impl HandlerFailure {
    fn http(&self) -> (u16, &'static str) {
        match self {
            HandlerFailure::Busy => (503, "Service Unavailable"),
            HandlerFailure::Timeout => (504, "Gateway Timeout"),
            HandlerFailure::Loop => (508, "Loop Detected"),
            HandlerFailure::Failed(_) => (500, "Internal Server Error"),
        }
    }

    fn rpc_code(&self) -> i32 {
        match self {
            HandlerFailure::Busy => RPC_BUSY,
            HandlerFailure::Timeout => -32008,
            HandlerFailure::Loop => -32010,
            HandlerFailure::Failed(_) => -32000,
        }
    }

    fn message(&self) -> String {
        match self {
            HandlerFailure::Busy => A2A_BUSY_MESSAGE.to_string(),
            HandlerFailure::Timeout => "A2A handler timed out".to_string(),
            HandlerFailure::Loop => format!("A2A loop detected (more than {MAX_A2A_HOPS} nested calls)"),
            HandlerFailure::Failed(e) => e.clone(),
        }
    }
}

/// 핸들러를 한도·시간 제한·순환 검사와 함께 실행한다. 그동안 `stream` 에서 호출자가 떠나는지 지켜본다(`current_caller`).
async fn call_handler(
    stream: &TcpStream,
    handler: &A2aMessageHandler,
    work_sem: &Arc<tokio::sync::Semaphore>,
    hops: u32,
    agent_id: Option<String>,
    req: SendMessageRequest,
) -> Result<SendMessageResponse, HandlerFailure> {
    if hops > MAX_A2A_HOPS {
        return Err(HandlerFailure::Loop);
    }
    let Ok(_permit) = work_sem.clone().try_acquire_owned() else {
        return Err(HandlerFailure::Busy);
    };
    let caller = CallerLink::default();
    let fut = A2A_CALLER.scope(caller.clone(), A2A_HOPS.scope(hops, handler(agent_id, req)));
    let done = tokio::select! {
        done = tokio::time::timeout(handler_timeout(), fut) => done,
        never = watch_caller(stream, &caller) => match never {},
    };
    match done {
        Ok(Ok(resp)) => Ok(resp),
        // 핸들러가 "바쁨" 문구로 거절하면 503(다시 시도)으로 알린다 — 500 으로 보이면 호출자가 고장으로 오해한다.
        Ok(Err(e)) if e == A2A_BUSY_MESSAGE => Err(HandlerFailure::Busy),
        Ok(Err(e)) => Err(HandlerFailure::Failed(e)),
        Err(_) => Err(HandlerFailure::Timeout),
    }
}

fn failure_response(f: &HandlerFailure) -> (u16, &'static str, Value) {
    let (code, reason) = f.http();
    (code, reason, json!({ "error": f.message() }))
}

// ================================================================ Time & Utilities

/// Returns current UTC timestamp in RFC 3339 format (`YYYY-MM-DDTHH:MM:SSZ`).
pub fn now_rfc3339() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;
    let sec = rem % 60;
    // Civil date from days since 1970-01-01 (Howard Hinnant algorithm).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{min:02}:{sec:02}Z")
}

fn truncate_str_utf8(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut end = max_bytes.min(s.len());
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...", &s[..end])
}

// ================================================================ A2A v1 Data Model

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaskState {
    #[serde(rename = "TASK_STATE_UNSPECIFIED", alias = "unknown", alias = "unspecified")]
    Unspecified,
    #[serde(rename = "TASK_STATE_SUBMITTED", alias = "submitted")]
    Submitted,
    #[serde(rename = "TASK_STATE_WORKING", alias = "working")]
    Working,
    #[serde(rename = "TASK_STATE_COMPLETED", alias = "completed")]
    Completed,
    #[serde(rename = "TASK_STATE_FAILED", alias = "failed")]
    Failed,
    #[serde(rename = "TASK_STATE_CANCELED", alias = "canceled", alias = "cancelled", alias = "TASK_STATE_CANCELLED")]
    Canceled,
    #[serde(rename = "TASK_STATE_INPUT_REQUIRED", alias = "input-required", alias = "input_required")]
    InputRequired,
    #[serde(rename = "TASK_STATE_REJECTED", alias = "rejected")]
    Rejected,
    #[serde(rename = "TASK_STATE_AUTH_REQUIRED", alias = "auth-required", alias = "auth_required")]
    AuthRequired,
}

impl Default for TaskState {
    fn default() -> Self {
        TaskState::Unspecified
    }
}

impl TaskState {
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            TaskState::Completed | TaskState::Failed | TaskState::Canceled | TaskState::Rejected
        )
    }

    pub fn as_str(self) -> &'static str {
        match self {
            TaskState::Unspecified => "TASK_STATE_UNSPECIFIED",
            TaskState::Submitted => "TASK_STATE_SUBMITTED",
            TaskState::Working => "TASK_STATE_WORKING",
            TaskState::Completed => "TASK_STATE_COMPLETED",
            TaskState::Failed => "TASK_STATE_FAILED",
            TaskState::Canceled => "TASK_STATE_CANCELED",
            TaskState::InputRequired => "TASK_STATE_INPUT_REQUIRED",
            TaskState::Rejected => "TASK_STATE_REJECTED",
            TaskState::AuthRequired => "TASK_STATE_AUTH_REQUIRED",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            TaskState::Unspecified => "unspecified",
            TaskState::Submitted => "submitted",
            TaskState::Working => "working",
            TaskState::Completed => "completed",
            TaskState::Failed => "failed",
            TaskState::Canceled => "canceled",
            TaskState::InputRequired => "input_required",
            TaskState::Rejected => "rejected",
            TaskState::AuthRequired => "auth_required",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Role {
    #[serde(rename = "ROLE_UNSPECIFIED")]
    Unspecified,
    #[serde(rename = "ROLE_USER", alias = "user")]
    User,
    #[serde(rename = "ROLE_AGENT", alias = "agent")]
    Agent,
}

impl Default for Role {
    fn default() -> Self {
        Role::User
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Part {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
}

impl Part {
    /// 사람이 읽을 내용 — 글이 있으면 글, 없으면 구조화 데이터(`data`)의 JSON. 둘 다 없으면 `None`.
    fn readable(&self) -> Option<String> {
        match self.text.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(t) => Some(t.to_string()),
            None => self.data.as_ref().filter(|d| !d.is_null()).map(Value::to_string),
        }
    }

    pub fn text(text: impl Into<String>) -> Self {
        Part {
            text: Some(text.into()),
            media_type: Some("text/plain".to_string()),
            ..Default::default()
        }
    }

    pub fn data(data: Value) -> Self {
        Part {
            data: Some(data),
            media_type: Some("application/json".to_string()),
            ..Default::default()
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Message {
    pub message_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    pub role: Role,
    pub parts: Vec<Part>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extensions: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reference_task_ids: Vec<String>,
}

impl Message {
    pub fn user_text(text: impl Into<String>, context_id: Option<String>) -> Self {
        Message {
            message_id: uuid::Uuid::new_v4().to_string(),
            context_id,
            task_id: None,
            role: Role::User,
            parts: vec![Part::text(text)],
            metadata: None,
            extensions: Vec::new(),
            reference_task_ids: Vec::new(),
        }
    }

    pub fn agent_text(
        text: impl Into<String>,
        task_id: Option<String>,
        context_id: Option<String>,
    ) -> Self {
        Message {
            message_id: uuid::Uuid::new_v4().to_string(),
            context_id,
            task_id,
            role: Role::Agent,
            parts: vec![Part::text(text)],
            metadata: None,
            extensions: Vec::new(),
            reference_task_ids: Vec::new(),
        }
    }

    pub fn extract_text(&self) -> String {
        self.parts
            .iter()
            .filter_map(Part::readable)
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Artifact {
    pub artifact_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub parts: Vec<Part>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extensions: Vec<String>,
}

impl Artifact {
    pub fn text(name: impl Into<String>, text: impl Into<String>) -> Self {
        Artifact {
            artifact_id: uuid::Uuid::new_v4().to_string(),
            name: Some(name.into()),
            description: None,
            parts: vec![Part::text(text)],
            metadata: None,
            extensions: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TaskStatus {
    pub state: TaskState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<Message>,
    pub timestamp: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Task {
    pub id: String,
    pub context_id: String,
    pub status: TaskStatus,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifacts: Vec<Artifact>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub history: Vec<Message>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
}

impl Task {
    /// Extracts primary agent text from artifacts first, then status message, then last agent history message.
    pub fn extract_output_text(&self) -> String {
        let from_artifacts: Vec<String> = self
            .artifacts
            .iter()
            .flat_map(|a| a.parts.iter())
            .filter_map(Part::readable)
            .collect();
        if !from_artifacts.is_empty() {
            return from_artifacts.join("\n\n");
        }
        if let Some(ref msg) = self.status.message {
            let txt = msg.extract_text();
            if !txt.is_empty() {
                return txt;
            }
        }
        for msg in self.history.iter().rev() {
            if msg.role == Role::Agent {
                let txt = msg.extract_text();
                if !txt.is_empty() {
                    return txt;
                }
            }
        }
        String::new()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AgentInterface {
    pub url: String,
    pub protocol_binding: String, // "JSONRPC" | "HTTP+JSON" | "GRPC"
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tenant: Option<String>,
    pub protocol_version: String, // e.g. "1.0"
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AgentProvider {
    pub organization: String,
    pub url: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AgentCapabilities {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub streaming: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub push_notifications: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extended_agent_card: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AgentSkill {
    pub id: String,
    pub name: String,
    pub description: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub examples: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub input_modes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub output_modes: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AgentCard {
    pub name: String,
    pub description: String,
    #[serde(default)]
    pub supported_interfaces: Vec<AgentInterface>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<AgentProvider>,
    pub version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub documentation_url: Option<String>,
    pub capabilities: AgentCapabilities,
    #[serde(default)]
    pub default_input_modes: Vec<String>,
    #[serde(default)]
    pub default_output_modes: Vec<String>,
    #[serde(default)]
    pub skills: Vec<AgentSkill>,
    /// 인증 방식과 요구(v1.0 `securitySchemes` · `securityRequirements`). 버전마다 모양이 달라 값 그대로 둔다.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub security_schemes: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub security_requirements: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SendMessageConfiguration {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accepted_output_modes: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub history_length: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub return_immediately: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SendMessageRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tenant: Option<String>,
    pub message: Message,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub configuration: Option<SendMessageConfiguration>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SendMessageResponse {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task: Option<Task>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<Message>,
}

impl SendMessageResponse {
    pub fn from_task(task: Task) -> Self {
        SendMessageResponse {
            task: Some(task),
            message: None,
        }
    }

    pub fn from_message(msg: Message) -> Self {
        SendMessageResponse {
            task: None,
            message: Some(msg),
        }
    }

    pub fn task_id(&self) -> Option<&str> {
        self.task
            .as_ref()
            .map(|t| t.id.as_str())
            .or_else(|| self.message.as_ref().and_then(|m| m.task_id.as_deref()))
    }

    pub fn task_state(&self) -> TaskState {
        if let Some(ref t) = self.task {
            return t.status.state;
        }
        if self.message.is_some() {
            return TaskState::Completed;
        }
        TaskState::Unspecified
    }

    pub fn extract_output_text(&self) -> String {
        if let Some(ref t) = self.task {
            return t.extract_output_text();
        }
        if let Some(ref m) = self.message {
            return m.extract_text();
        }
        String::new()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct GetTaskRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tenant: Option<String>,
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub history_length: Option<i32>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ListTasksRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tenant: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<TaskState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_size: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub include_artifacts: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ListTasksResponse {
    pub tasks: Vec<Task>,
    pub next_page_token: String,
    pub page_size: i32,
    pub total_size: i32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CancelTaskRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tenant: Option<String>,
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcRequest {
    pub jsonrpc: String,
    /// 알림(`id` 없음)도 받아들이도록 기본값(null)을 둔다 — 알림인지는 원본 JSON 에서 따로 확인한다.
    #[serde(default)]
    pub id: Value,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcError {
    pub code: i32,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcResponse {
    pub jsonrpc: String,
    pub id: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<JsonRpcError>,
}

// ================================================================ Task Store & Audit Log

/// 외부에서 A2A 로 들어온 요청이 하위 에이전트를 부르는 동시 수 — **하나**(plan/44 S-11, 사용자 결정).
/// 로컬 LLM 서버 하나를 여러 외부 호출이 동시에 두드리거나 메인 에이전트의 호출을 줄 세우지 않게 한다.
pub const EXTERNAL_AGENT_CONCURRENCY: usize = 1;
/// M-10(plan/49): 호출자가 떠난 실행이 멈추기를 다음 호출자가 기다리는 시간. 넘으면 바쁨으로 답한다.
const SLOT_HANDOVER_WAIT: Duration = Duration::from_secs(3);

#[derive(Clone)]
pub struct A2aTaskStore {
    inner: Arc<Mutex<TaskStoreState>>,
    /// 외부 요청이 에이전트를 돌리는 자리(서버·저장소당 하나). 복제본은 같은 자리를 나눠 쓴다.
    external_agent: Arc<tokio::sync::Semaphore>,
    /// 지금 자리를 쓰는 작업.
    slot_holder: Arc<Mutex<Option<SlotHolder>>>,
}

struct SlotHolder {
    task_id: String,
    /// 답을 기다리는 호출자. `returnImmediately` 작업은 연결을 닫는 것이 정상이라 두지 않는다(`None`).
    caller: Option<CallerLink>,
}

/// 외부 요청이 에이전트를 돌리는 자리 — 놓으면(작업이 끝나거나 호출이 버려지면) 돌아간다.
pub struct ExternalSlot {
    permit: Option<tokio::sync::OwnedSemaphorePermit>,
    holder: Arc<Mutex<Option<SlotHolder>>>,
}

impl Drop for ExternalSlot {
    fn drop(&mut self) {
        // 자리 주인을 지우는 것과 자리를 내놓는 것을 한 잠금 안에서 — 그 사이에 온 호출자가 엇갈린 상태를 보지 않게.
        let mut holder = self.holder.lock().unwrap_or_else(|e| e.into_inner());
        *holder = None;
        drop(self.permit.take());
    }
}

/// 작업을 취소하지 못한 이유 — 없는 작업(404 · `-32001`)과 이미 끝난 작업(409 · `-32002`)을 구별한다(M-48).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CancelError {
    NotFound(String),
    NotCancelable(String),
}

impl CancelError {
    fn http(&self) -> (u16, &'static str) {
        match self {
            CancelError::NotFound(_) => (404, "Not Found"),
            CancelError::NotCancelable(_) => (409, "Conflict"),
        }
    }

    fn rpc_code(&self) -> i32 {
        match self {
            CancelError::NotFound(_) => -32001,
            CancelError::NotCancelable(_) => -32002,
        }
    }
}

impl std::fmt::Display for CancelError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (CancelError::NotFound(why) | CancelError::NotCancelable(why)) = self;
        f.write_str(why)
    }
}

impl Default for A2aTaskStore {
    fn default() -> Self {
        A2aTaskStore {
            inner: Arc::default(),
            external_agent: Arc::new(tokio::sync::Semaphore::new(EXTERNAL_AGENT_CONCURRENCY)),
            slot_holder: Arc::default(),
        }
    }
}

#[derive(Default)]
struct TaskStoreState {
    tasks: HashMap<String, Task>,
    order: Vec<String>,
    /// M-7: 작업별 취소 알림 — `cancel_task` 가 성공하면 켜져, 그 작업을 실제로 돌리는 쪽(서브 에이전트 호출)이 멈춘다.
    cancels: HashMap<String, tokio::sync::watch::Sender<bool>>,
    /// 서버를 닫았다 — 이미 받아 둔 연결이 뒤늦게 맡기는 작업도 시작하자마자 멈춘다(M-11).
    closed: bool,
}

impl A2aTaskStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// 외부 요청이 에이전트를 돌릴 자리 하나를 잡는다. 이미 다른 외부 요청이 돌고 있으면 `None`(호출자는 바쁨으로 답한다).
    /// 다만 그 요청의 호출자(`caller`)가 이미 떠났으면 그 작업을 멈추고 자리를 넘겨받는다(M-10).
    pub async fn take_external_slot(&self, task_id: &str, caller: Option<CallerLink>) -> Option<ExternalSlot> {
        let hold = |holder: &mut Option<SlotHolder>, permit| {
            *holder = Some(SlotHolder { task_id: task_id.to_string(), caller });
            ExternalSlot { permit: Some(permit), holder: self.slot_holder.clone() }
        };
        let abandoned = {
            let mut holder = self.slot_holder.lock().unwrap_or_else(|e| e.into_inner());
            if let Ok(permit) = self.external_agent.clone().try_acquire_owned() {
                return Some(hold(&mut holder, permit));
            }
            holder.as_ref().filter(|h| h.caller.as_ref().is_some_and(CallerLink::is_gone))?.task_id.clone()
        };
        let _ = self.cancel_task(&abandoned);
        let permit = tokio::time::timeout(SLOT_HANDOVER_WAIT, self.external_agent.clone().acquire_owned()).await.ok()?.ok()?;
        Some(hold(&mut self.slot_holder.lock().unwrap_or_else(|e| e.into_inner()), permit))
    }

    /// 서버를 닫을 때 — 끝나지 않은 작업을 모두 취소하고, 이미 받아 둔 연결이 새로 맡기는 작업도 돌리지 않는다.
    pub fn close(&self) {
        let running: Vec<String> = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.closed = true;
            guard.tasks.values().filter(|t| !t.status.state.is_terminal()).map(|t| t.id.clone()).collect()
        };
        for id in running {
            let _ = self.cancel_task(&id);
        }
    }

    pub fn create_task(
        &self,
        task_id: Option<&str>,
        context_id: Option<&str>,
        initial_msg: Message,
        metadata: Option<Value>,
    ) -> Task {
        let id = task_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let ctx_id = context_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .or_else(|| initial_msg.context_id.clone())
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let mut msg = initial_msg;
        msg.task_id = Some(id.clone());
        msg.context_id = Some(ctx_id.clone());

        let task = Task {
            id: id.clone(),
            context_id: ctx_id,
            status: TaskStatus {
                state: TaskState::Submitted,
                message: Some(msg.clone()),
                timestamp: now_rfc3339(),
            },
            artifacts: Vec::new(),
            history: vec![msg],
            metadata,
        };

        if let Ok(mut guard) = self.inner.lock() {
            const MAX_STORED_TASKS: usize = 500;
            if !guard.tasks.contains_key(&id) {
                guard.order.push(id.clone());
            }
            guard.tasks.insert(id, task.clone());
            // REL-M03: 장기 실행 중 A2aTaskStore 메모리 무한 증가를 막는다.
            while guard.order.len() > MAX_STORED_TASKS {
                // 끝난 작업부터 버린다 — 실행 중인 작업을 버리면 조회도 취소도 못 한다. 전부 실행 중일 때만 가장 오래된 것.
                let at = guard.order.iter().position(|i| guard.tasks.get(i).map_or(true, |t| t.status.state.is_terminal())).unwrap_or(0);
                let oldest = guard.order.remove(at);
                guard.tasks.remove(&oldest);
                guard.cancels.remove(&oldest);
            }
        }
        task
    }

    /// 이 작업의 취소 알림을 받는 쪽을 만든다. `cancel_task` 가 성공하면 값이 `true` 가 된다(작업이 없으면 항상 `false`).
    /// 작업이 끝나면(`update_status` 로 종단 상태) 알림은 정리되고, 받는 쪽은 "닫힘"이 된다.
    /// 알림을 걸기 전에 이미 취소됐거나(자리를 기다리던 중) 서버가 닫혔으면 처음부터 `true` 다.
    pub fn register_cancel(&self, task_id: &str) -> tokio::sync::watch::Receiver<bool> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let state = guard.tasks.get(task_id).map(|t| t.status.state);
        let (tx, rx) = tokio::sync::watch::channel(state == Some(TaskState::Canceled));
        if state.is_some() {
            guard.cancels.insert(task_id.to_string(), tx);
        }
        let closed = guard.closed;
        drop(guard);
        if closed {
            let _ = self.cancel_task(task_id);
        }
        rx
    }

    pub fn update_status(
        &self,
        task_id: &str,
        state: TaskState,
        agent_text: Option<&str>,
    ) -> Option<Task> {
        let mut guard = self.inner.lock().ok()?;
        let task = guard.tasks.get_mut(task_id)?;
        // REL-M03: 이미 사용자가 취소한 태스크를 늦은 완료 응답으로 덮어쓰지 않는다.
        if task.status.state == TaskState::Canceled && state != TaskState::Canceled {
            return Some(task.clone());
        }
        let status_msg = agent_text.map(|t| {
            let msg = Message::agent_text(t, Some(task.id.clone()), Some(task.context_id.clone()));
            task.history.push(msg.clone());
            msg
        });
        task.status = TaskStatus {
            state,
            message: status_msg,
            timestamp: now_rfc3339(),
        };
        let out = task.clone();
        if state.is_terminal() {
            guard.cancels.remove(task_id);
        }
        Some(out)
    }

    pub fn add_artifact(&self, task_id: &str, artifact: Artifact) -> Option<Task> {
        let mut guard = self.inner.lock().ok()?;
        let task = guard.tasks.get_mut(task_id)?;
        task.artifacts.push(artifact);
        Some(task.clone())
    }

    pub fn get_task(&self, task_id: &str, history_length: Option<i32>) -> Option<Task> {
        let guard = self.inner.lock().ok()?;
        let mut task = guard.tasks.get(task_id)?.clone();
        if let Some(limit) = history_length {
            let keep = limit.max(0) as usize;
            if task.history.len() > keep {
                let start = task.history.len() - keep;
                task.history = task.history.split_off(start);
            }
        }
        Some(task)
    }

    pub fn list_tasks(&self, req: &ListTasksRequest) -> ListTasksResponse {
        self.list_tasks_scoped(req, None)
    }

    /// Z-04: `agent` 가 있으면 그 에이전트의 작업(과 에이전트 표식이 없는 작업)만 센다 — 쪽 나누기·`total_size` 도 그 기준이다.
    pub fn list_tasks_scoped(&self, req: &ListTasksRequest, agent: Option<&str>) -> ListTasksResponse {
        let guard = match self.inner.lock() {
            Ok(g) => g,
            Err(_) => {
                return ListTasksResponse {
                    tasks: Vec::new(),
                    next_page_token: String::new(),
                    page_size: 50,
                    total_size: 0,
                }
            }
        };
        let include_artifacts = req.include_artifacts.unwrap_or(false);
        let page_size = req.page_size.unwrap_or(50).clamp(1, 100) as usize;
        let mut matched: Vec<Task> = guard
            .order
            .iter()
            .rev()
            .filter_map(|id| guard.tasks.get(id))
            .filter(|t| agent.map_or(true, |a| task_agent_matches(t, a)))
            .filter(|t| {
                req.context_id
                    .as_deref()
                    .filter(|c| !c.is_empty())
                    .map(|c| t.context_id == c)
                    .unwrap_or(true)
            })
            .filter(|t| {
                req.status
                    .filter(|s| *s != TaskState::Unspecified)
                    .map(|s| t.status.state == s)
                    .unwrap_or(true)
            })
            .cloned()
            .collect();
        let total_size = matched.len() as i32;
        // M-18(plan/17): `page_token` 은 건너뛸 개수(오프셋)다 — 첫 100개를 넘어서도 다음 쪽을 받을 수 있다.
        // 해석할 수 없는 토큰은 첫 쪽으로 본다(오류로 돌려 클라이언트를 막지 않는다).
        let offset = req
            .page_token
            .as_deref()
            .and_then(|t| t.trim().parse::<usize>().ok())
            .unwrap_or(0)
            .min(matched.len());
        let mut page: Vec<Task> = matched.drain(offset..).take(page_size).collect();
        let next_page_token = if offset + page.len() < total_size as usize {
            (offset + page.len()).to_string()
        } else {
            String::new()
        };
        if !include_artifacts {
            for t in &mut page {
                t.artifacts.clear();
            }
        }
        ListTasksResponse {
            tasks: page,
            next_page_token,
            page_size: page_size as i32,
            total_size,
        }
    }

    pub fn cancel_task(&self, task_id: &str) -> Result<Task, CancelError> {
        self.cancel_task_scoped(task_id, None)
    }

    /// Z-04 · M-48: `agent` 가 있으면 다른 에이전트의 작업은 없는 것으로 본다.
    pub fn cancel_task_scoped(&self, task_id: &str, agent: Option<&str>) -> Result<Task, CancelError> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let task = guard
            .tasks
            .get_mut(task_id)
            .filter(|t| agent.map_or(true, |a| task_agent_matches(t, a)))
            .ok_or_else(|| CancelError::NotFound(format!("Task '{task_id}' not found")))?;
        if task.status.state.is_terminal() {
            return Err(CancelError::NotCancelable(format!(
                "Task '{task_id}' is already in terminal state {}",
                task.status.state.as_str()
            )));
        }
        let msg = Message::agent_text(
            "Task canceled",
            Some(task.id.clone()),
            Some(task.context_id.clone()),
        );
        task.history.push(msg.clone());
        task.status = TaskStatus {
            state: TaskState::Canceled,
            message: Some(msg),
            timestamp: now_rfc3339(),
        };
        let out = task.clone();
        if let Some(tx) = guard.cancels.remove(task_id) {
            let _ = tx.send(true);
        }
        Ok(out)
    }
}

/// Z-04: 이 작업을 `agent_id` 경로에서 보여 줘도 되는가. 작업은 만들어질 때 `metadata.agentId` 를 기록한다 — 표식이 없는 작업
/// (이전 버전 · 에이전트를 지정하지 않은 경로로 만든 것)은 예전처럼 어느 경로에서나 보인다.
pub fn task_agent_matches(task: &Task, agent_id: &str) -> bool {
    match task.metadata.as_ref().and_then(|m| m.get("agentId")).and_then(Value::as_str) {
        Some(owner) => owner.eq_ignore_ascii_case(agent_id),
        None => true,
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct A2aTaskLogEntry {
    pub task_id: String,
    pub context_id: String,
    pub from_agent: String,
    pub to_agent: String,
    pub to_name: String,
    pub stage: String,
    pub transport: String, // "a2a_local" | "a2a_remote" | "verify" | "discover"
    pub state: String,
    pub ok: bool,
    pub latency_ms: u64,
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub timestamp: String,
}

fn default_a2a_log_path() -> Option<PathBuf> {
    if cfg!(test) {
        let has_log_override = std::env::var(crate::session::LOG_DIR_VAR)
            .ok()
            .map(|v| !v.trim().is_empty())
            .unwrap_or(false);
        let has_data_override = std::env::var(crate::session::DATA_DIR_VAR)
            .ok()
            .map(|v| !v.trim().is_empty())
            .unwrap_or(false);
        if !has_log_override && !has_data_override {
            return None;
        }
    }
    Some(crate::session::shared_logs_dir().join("a2a-tasks.jsonl"))
}

pub fn append_a2a_task_log_to(path: &Path, entry: &A2aTaskLogEntry) -> Result<(), String> {
    use std::io::Write;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create_dir_all failed: {e}"))?;
    }
    // M-43: 원격의 실패 본문은 수 MB 일 수 있다 — 통째로 적으면 기록 한 줄이 파일 상한을 넘어 다른 기록을 밀어낸다.
    let mut entry = entry.clone();
    if let Some(error) = entry.error.as_mut() {
        if let Some((at, _)) = error.char_indices().nth(A2A_LOG_ERROR_CHARS) {
            error.truncate(at);
        }
    }
    let mut line = serde_json::to_string(&entry).map_err(|e| format!("serialize error: {e}"))?;
    // M-14: 한 줄을 쓰기 한 번으로 — `writeln!` 은 본문과 줄바꿈을 따로 써서 동시 기록 때 줄이 섞일 수 있다.
    line.push('\n');
    rotate_a2a_log_if_large(path, A2A_LOG_MAX_BYTES);
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| format!("open a2a log failed: {e}"))?;
    f.write_all(line.as_bytes()).map_err(|e| format!("write a2a log failed: {e}"))
}

/// 로그가 `max_bytes` 를 넘었으면 `<이름>.jsonl.1` 로 옮긴다(이전 `.1` 은 대체). 실패해도 기록은 계속한다.
fn rotate_a2a_log_if_large(path: &Path, max_bytes: u64) {
    let too_big = std::fs::metadata(path).map(|m| m.len() > max_bytes).unwrap_or(false);
    if !too_big {
        return;
    }
    let mut rotated = path.as_os_str().to_owned();
    rotated.push(".1");
    let rotated = PathBuf::from(rotated);
    // M-14: 먼저 현재 파일을 임시 이름으로 옮겨 "내가 돌린다"를 확정한 뒤에만 `.1` 을 바꾼다 — 동시에 돌리려던 다른 쓰기가
    // 갓 만든 `.1` 을 지우지 않는다(옮기기에 진 쪽은 아무것도 하지 않는다).
    let mut moving = path.as_os_str().to_owned();
    moving.push(format!(".rot-{}-{}", std::process::id(), uuid::Uuid::new_v4().simple()));
    let moving = PathBuf::from(moving);
    if std::fs::rename(path, &moving).is_err() {
        return;
    }
    let _ = std::fs::remove_file(&rotated);
    if let Err(e) = std::fs::rename(&moving, &rotated) {
        eprintln!("[a2a] could not rotate the task log {}: {e}", path.display());
        let _ = std::fs::remove_file(&moving);
    }
}

/// 파일 끝에서 `want` 줄을 파싱할 만큼만 읽는다 — 로그가 커도 읽는 양은 일정하다. 모자라면 전체를 읽는다.
fn read_log_tail(path: &Path, want: usize) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let window = (want as u64).saturating_mul(A2A_LOG_BYTES_PER_ENTRY);
    if len <= window {
        let mut raw = String::new();
        f.read_to_string(&mut raw).ok()?;
        return Some(raw);
    }
    f.seek(SeekFrom::Start(len - window)).ok()?;
    let mut bytes = Vec::with_capacity(window as usize);
    f.read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    // 첫 줄은 중간에서 잘렸을 수 있다.
    Some(match text.find('\n') {
        Some(i) => text[i + 1..].to_string(),
        None => String::new(),
    })
}

pub fn append_a2a_task_log(entry: &A2aTaskLogEntry) {
    if let Some(path) = default_a2a_log_path() {
        let _ = append_a2a_task_log_to(&path, entry);
    }
}

pub fn read_recent_a2a_tasks_from(path: &Path, limit: usize) -> Vec<A2aTaskLogEntry> {
    let cap = if limit == 0 {
        DEFAULT_LOG_READ_LIMIT
    } else {
        limit.min(200)
    };
    let parse = |raw: &str| -> Vec<A2aTaskLogEntry> {
        raw.lines()
            .rev()
            .filter(|l| !l.trim().is_empty())
            .filter_map(|l| serde_json::from_str::<A2aTaskLogEntry>(l).ok())
            .take(cap)
            .collect()
    };
    let Some(tail) = read_log_tail(path, cap) else {
        return Vec::new();
    };
    let mut items = parse(&tail);
    if items.len() < cap {
        // 꼬리만으로 모자라면(긴 항목이 많을 때) 전체를 읽는다 — 결과는 예전과 같다.
        if let Ok(raw) = std::fs::read_to_string(path) {
            items = parse(&raw);
        }
    }
    // Return newest-first.
    if items.is_empty() {
        items.clear();
    }
    items
}

pub fn read_recent_a2a_tasks(limit: usize) -> Vec<A2aTaskLogEntry> {
    match default_a2a_log_path() {
        Some(path) => read_recent_a2a_tasks_from(&path, limit),
        None => Vec::new(),
    }
}

// ================================================================ Async A2A Client

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct A2aDiscoveryResult {
    pub ok: bool,
    pub card_url: String,
    pub latency_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub card: Option<AgentCard>,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct A2aVerifyResult {
    pub ok: bool,
    pub agent_id: String,
    pub protocol: String,
    pub protocol_binding: String,
    pub latency_ms: u64,
    pub skills_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub card: Option<AgentCard>,
    pub message: String,
}

// ================================================================ A2A 방언 협상 (plan/17 M-5 · M-15)

/// 상대 서버가 쓰는 A2A 방식. 보낼 때 메서드 이름·본문 모양이 다르다.
/// - `Legacy`: 상대를 모를 때(Agent Card 없음) — 예전 동작 그대로(`message/send` + v1 본문). 우리 서버끼리는 이대로 통한다.
/// - `V03`: 카드가 `0.x` — `message/send`·`tasks/get`·`tasks/cancel` + 소문자 역할·`kind` 파트.
/// - `V10`: 카드가 `1.x` — `SendMessage`·`GetTask`·`CancelTask` + `ROLE_*`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    Legacy,
    V03,
    V10,
}

impl Dialect {
    pub fn send_method(self) -> &'static str {
        if self == Dialect::V10 { "SendMessage" } else { "message/send" }
    }

    pub fn get_method(self) -> &'static str {
        if self == Dialect::V10 { "GetTask" } else { "tasks/get" }
    }

    pub fn cancel_method(self) -> &'static str {
        if self == Dialect::V10 { "CancelTask" } else { "tasks/cancel" }
    }

    pub fn list_method(self) -> &'static str {
        if self == Dialect::V10 { "ListTasks" } else { "tasks/list" }
    }

    pub fn label(self) -> &'static str {
        match self {
            Dialect::Legacy => "A2A (card unknown)",
            Dialect::V03 => "A2A v0.3",
            Dialect::V10 => "A2A v1.0",
        }
    }

    /// `protocolVersion` 문자열 → 방언. `0.x` 는 v0.3, `1.x` 이상은 v1.0, 해석할 수 없으면 `Legacy`.
    pub fn from_version(version: &str) -> Dialect {
        let v = version.trim().trim_start_matches(['v', 'V']);
        match v.split('.').next().and_then(|m| m.parse::<u32>().ok()) {
            Some(0) => Dialect::V03,
            Some(_) => Dialect::V10,
            None => Dialect::Legacy,
        }
    }
}

/// v1.0 요청은 `A2A-Version` 머리말이 있어야 한다 — 없으면 표준 서버가 0.3 으로 보고 거절한다.
fn with_version_header(req: reqwest::RequestBuilder, dialect: Dialect) -> reqwest::RequestBuilder {
    if dialect == Dialect::V10 { req.header("A2A-Version", "1.0") } else { req }
}

/// 협상 결과: 보낼 방언과(선택) 카드가 알려 준 실제 JSON-RPC 주소.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Negotiated {
    pub dialect: Dialect,
    pub url: Option<String>,
}

impl Negotiated {
    pub fn legacy() -> Self {
        Negotiated { dialect: Dialect::Legacy, url: None }
    }
}

fn same_origin(a: &str, b: &str) -> bool {
    // 로컬 서버의 카드는 `127.0.0.1` 을 광고한다 — 설정에 `localhost` 라고 적어도 같은 곳이다.
    fn host(u: &reqwest::Url) -> Option<&str> {
        u.host_str().map(|h| if h.eq_ignore_ascii_case("localhost") { "127.0.0.1" } else { h })
    }
    match (reqwest::Url::parse(a), reqwest::Url::parse(b)) {
        (Ok(x), Ok(y)) => {
            x.scheme() == y.scheme() && host(&x) == host(&y) && x.port_or_known_default() == y.port_or_known_default()
        }
        _ => false,
    }
}

/// Agent Card 로 방언과 주소를 정한다. 설정한 끝점이 카드 주소 자체(`….json` · `/.well-known/…`)일 때만 카드가 알려 준
/// 인터페이스 주소를 쓰며, **끝점과 같은 출처(스킴·호스트·포트)** 일 때만 따른다 — 카드가 비밀(Bearer)을 다른 곳으로
/// 보내게 만들 수 없게 한다.
pub fn negotiate_from_card(card: &AgentCard, binding: &str, endpoint: &str) -> Negotiated {
    let want = if binding.trim().is_empty() { "JSONRPC" } else { binding.trim() };
    let iface = card
        .supported_interfaces
        .iter()
        .find(|i| i.protocol_binding.eq_ignore_ascii_case(want))
        .or_else(|| card.supported_interfaces.first());
    let Some(iface) = iface else { return Negotiated::legacy() };
    let dialect = Dialect::from_version(&iface.protocol_version);
    let ep = endpoint.trim();
    let looks_like_card = ep.ends_with(".json") || ep.contains("/.well-known/");
    let url = (looks_like_card && !iface.url.trim().is_empty() && same_origin(ep, iface.url.trim()))
        .then(|| iface.url.trim().to_string());
    Negotiated { dialect, url }
}

const NEGOTIATE_OK_TTL: Duration = Duration::from_secs(600);
// 잠깐 내려가 있던 서버가 돌아온 뒤에도 예전 방식으로 보내면 v1.0 서버는 거절한다 — 실패는 짧게만 기억한다.
const NEGOTIATE_FAIL_TTL: Duration = Duration::from_secs(60);

fn negotiation_cache() -> &'static Mutex<HashMap<String, (Negotiated, bool, Instant)>> {
    static CACHE: OnceLock<Mutex<HashMap<String, (Negotiated, bool, Instant)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 시험용: 협상 결과를 미리 심는다(응답 없는 서버를 상대로 한 시간 초과 시험이 카드 조회를 기다리지 않게).
#[cfg(test)]
pub fn seed_negotiation(endpoint: &str, card_url_override: &str, binding: &str, n: Negotiated) {
    let key = format!("{}|{}|{}", endpoint.trim(), card_url_override.trim(), binding.trim().to_ascii_uppercase());
    if let Ok(mut g) = negotiation_cache().lock() {
        g.insert(key, (n, true, Instant::now()));
    }
}

/// 시험용: 이 주소의 협상 결과를 잊는다 — 전부 비우면 함께 도는 다른 시험이 심어 둔 결과까지 사라진다.
#[cfg(test)]
pub fn forget_negotiation(origin: &str) {
    if let Ok(mut g) = negotiation_cache().lock() {
        g.retain(|key, _| key.strip_prefix(origin).map_or(true, |rest| rest.starts_with(|c: char| c.is_ascii_digit())));
    }
}

/// v1.0 본문(`ROLE_USER` · 파트에 `kind` 없음)을 v0.3 모양으로 바꾼다.
pub fn to_v03_params(req: &SendMessageRequest) -> Value {
    let mut v = serde_json::to_value(req).unwrap_or_else(|_| json!({}));
    if let Some(m) = v.get_mut("message").and_then(Value::as_object_mut) {
        m.insert("kind".to_string(), json!("message"));
        let role = match m.get("role").and_then(Value::as_str) {
            Some("ROLE_USER") => Some("user"),
            Some("ROLE_AGENT") => Some("agent"),
            _ => None,
        };
        if let Some(r) = role {
            m.insert("role".to_string(), json!(r));
        }
        if let Some(parts) = m.get_mut("parts").and_then(Value::as_array_mut) {
            for p in parts {
                if let Some(o) = p.as_object_mut() {
                    let kind = if o.contains_key("text") {
                        "text"
                    } else if o.contains_key("data") {
                        "data"
                    } else {
                        "file"
                    };
                    o.insert("kind".to_string(), json!(kind));
                    o.remove("mediaType");
                }
            }
        }
    }
    if let Some(cfg) = v.get_mut("configuration").and_then(Value::as_object_mut) {
        if let Some(ri) = cfg.remove("returnImmediately").and_then(|x| x.as_bool()) {
            cfg.insert("blocking".to_string(), json!(!ri));
        }
    }
    if let Some(o) = v.as_object_mut() {
        o.remove("tenant");
    }
    v
}

pub struct A2aClient;

/// plan/06 §3.4(2026-12-05): 연결 단계 제한 시간 — 전체 `timeout_sec`와 별개로 항상 1~5초로 강제한다.
/// 전엔 `connect_timeout` 이 없어, 응답 없는 블랙홀 호스트를 상대로 `agents test`(Agent Card 조회)가
/// 전체 제한(최대 120초, 메시지 전송은 600초)까지 TCP 연결만 기다리며 멈춰 있었다.
pub(crate) fn a2a_connect_timeout(timeout_sec: u64) -> Duration {
    Duration::from_secs(timeout_sec.min(5).max(1))
}

/// 모든 `A2aClient` HTTP 호출이 쓰는 공용 풀 클라이언트 — 연결 제한은
/// [`a2a_connect_timeout`] 풀(1~5초)에서 재사용하고, 전체 요청 제한은 각 호출의
/// `RequestBuilder::timeout` 으로 건다 (plan/05 §3.2 + plan/06 §3.4).
pub(crate) fn a2a_http_client(timeout_sec: u64, _lo: u64, _hi: u64) -> Result<reqwest::Client, String> {
    let connect_secs = a2a_connect_timeout(timeout_sec).as_secs();
    Ok(crate::http_pool::shared_async_client_connect_secs(connect_secs).clone())
}

impl A2aClient {
    pub fn resolve_card_url(endpoint_or_card_url: &str, card_url_override: &str) -> String {
        let ov = card_url_override.trim();
        if !ov.is_empty() {
            return ov.to_string();
        }
        let base = endpoint_or_card_url.trim().trim_end_matches('/');
        if base.starts_with("a2a-stub://") || base.ends_with(".json") {
            return base.to_string();
        }
        format!("{base}{WELL_KNOWN_AGENT_CARD_PATH}")
    }

    /// 카드 주소 칸까지 반영한 (받을 주소, 보낼 Bearer). `/` 로 시작하는 칸은 끝점의 출처에 붙이고,
    /// 카드가 끝점과 다른 출처에 있으면 Bearer 를 보내지 않는다.
    fn card_request<'a>(endpoint: &str, card_url_override: &str, bearer: Option<&'a str>) -> (String, Option<&'a str>) {
        let (ep, ov) = (endpoint.trim(), card_url_override.trim());
        if ov.is_empty() {
            return (ep.to_string(), bearer);
        }
        let url = if ov.starts_with('/') {
            reqwest::Url::parse(ep).ok().and_then(|b| b.join(ov).ok()).map(String::from).unwrap_or_else(|| ov.to_string())
        } else {
            ov.to_string()
        };
        let keep = ep.is_empty() || same_origin(ep, &url);
        (url, bearer.filter(|_| keep))
    }

    pub async fn discover_agent_card(
        endpoint_or_card_url: &str,
        auth_bearer: Option<&str>,
        timeout_sec: u64,
    ) -> A2aDiscoveryResult {
        Self::discover_card_at(endpoint_or_card_url, "", auth_bearer, timeout_sec).await
    }

    pub async fn discover_card_at(
        endpoint_url: &str,
        card_url_override: &str,
        auth_bearer: Option<&str>,
        timeout_sec: u64,
    ) -> A2aDiscoveryResult {
        let started = Instant::now();
        let (target, auth_bearer) = Self::card_request(endpoint_url, card_url_override, auth_bearer);
        let trimmed = target.trim();
        if trimmed.is_empty() {
            return A2aDiscoveryResult {
                ok: false,
                card_url: String::new(),
                latency_ms: 0,
                card: None,
                message: crate::i18n::tr(
                    "A2A 엔드포인트 URL이 비어 있습니다.",
                    "A2A endpoint URL is empty.",
                ),
            };
        }

        if let Some(stub_name) = trimmed.strip_prefix("a2a-stub://") {
            if stub_name.starts_with("fail") {
                return A2aDiscoveryResult {
                    ok: false,
                    card_url: trimmed.to_string(),
                    latency_ms: started.elapsed().as_millis() as u64,
                    card: None,
                    message: format!("a2a-stub simulated discovery failure ({stub_name})"),
                };
            }
            let card = AgentCard {
                name: format!("Stub A2A Agent ({stub_name})"),
                description: "Deterministic offline A2A test agent".to_string(),
                supported_interfaces: vec![AgentInterface {
                    url: trimmed.to_string(),
                    protocol_binding: "JSONRPC".to_string(),
                    tenant: None,
                    protocol_version: A2A_PROTOCOL_VERSION.to_string(),
                }],
                version: "1.0.0".to_string(),
                capabilities: AgentCapabilities {
                    streaming: Some(false),
                    push_notifications: Some(false),
                    extended_agent_card: Some(false),
                },
                default_input_modes: vec!["text/plain".to_string()],
                default_output_modes: vec!["text/plain".to_string()],
                skills: vec![AgentSkill {
                    id: format!("stub_{stub_name}"),
                    name: format!("Stub Skill ({stub_name})"),
                    description: "Echoes & summarizes incoming A2A messages".to_string(),
                    tags: vec!["a2a".to_string(), "stub".to_string()],
                    ..Default::default()
                }],
                ..Default::default()
            };
            return A2aDiscoveryResult {
                ok: true,
                card_url: trimmed.to_string(),
                latency_ms: started.elapsed().as_millis() as u64,
                card: Some(card),
                message: crate::i18n::tr("A2A 스텁 Agent Card 확인", "A2A stub Agent Card verified"),
            };
        }

        // 카드 주소를 경로까지 적었으면 그대로 받는다 — well-known 경로를 덧붙이지 않는다.
        let exact = !card_url_override.trim().is_empty() && reqwest::Url::parse(trimmed).is_ok_and(|u| u.path() != "/");
        let card_url = if exact { trimmed.to_string() } else { Self::resolve_card_url(trimmed, "") };
        let client = match a2a_http_client(timeout_sec, 3, 120) {
            Ok(c) => c,
            Err(e) => {
                return A2aDiscoveryResult {
                    ok: false,
                    card_url,
                    latency_ms: started.elapsed().as_millis() as u64,
                    card: None,
                    message: e,
                };
            }
        };

        let req_timeout = Duration::from_secs(timeout_sec.clamp(3, 120));
        let mut req = client
            .get(&card_url)
            .timeout(req_timeout).header(A2A_HOPS_HEADER, outgoing_hops().to_string())
            .header("Accept", "application/json");
        if let Some(tok) = auth_bearer.map(str::trim).filter(|s| !s.is_empty()) {
            req = req.header("Authorization", format!("Bearer {tok}"));
        }

        match req.send().await {
            Ok(resp) => {
                let status = resp.status();
                let latency_ms = started.elapsed().as_millis() as u64;
                if !status.is_success() {
                    let body = crate::http_pool::read_bounded_text(resp, MAX_CARD_BYTES).await.unwrap_or_default();
                    return A2aDiscoveryResult {
                        ok: false,
                        card_url,
                        latency_ms,
                        card: None,
                        message: format!(
                            "HTTP {}: {}",
                            status.as_u16(),
                            truncate_str_utf8(body.trim(), 200)
                        ),
                    };
                }
                // M-15: 응답 크기에 상한을 둔다 — 거대한 응답이 메모리를 채우지 못하게(다른 호출은 8 MiB 상한이 이미 있다).
                let parsed = match crate::http_pool::read_bounded_text(resp, MAX_CARD_BYTES).await {
                    Ok(text) => serde_json::from_str::<Value>(&text).map_err(|e| e.to_string()),
                    Err(e) => Err(e),
                };
                match parsed {
                    Ok(raw) => match parse_agent_card_flexible(&raw, trimmed) {
                        Ok(card) => {
                            let skills_n = card.skills.len();
                            let name = card.name.clone();
                            A2aDiscoveryResult {
                                ok: true,
                                card_url,
                                latency_ms,
                                card: Some(card),
                                message: crate::i18n::tr(
                                    &format!("Agent Card 탐색 성공: {name} ({latency_ms}ms · 스킬 {skills_n}개)"),
                                    &format!("Agent Card discovered: {name} ({latency_ms}ms · {skills_n} skill(s))"),
                                ),
                            }
                        }
                        Err(e) => A2aDiscoveryResult {
                            ok: false,
                            card_url,
                            latency_ms,
                            card: None,
                            message: format!("Invalid Agent Card JSON: {e}"),
                        },
                    },
                    Err(e) => A2aDiscoveryResult {
                        ok: false,
                        card_url,
                        latency_ms,
                        card: None,
                        message: format!("Failed to parse JSON: {e}"),
                    },
                }
            }
            Err(e) => A2aDiscoveryResult {
                ok: false,
                card_url,
                latency_ms: started.elapsed().as_millis() as u64,
                card: None,
                message: crate::i18n::tr(
                    &format!("Agent Card 조회 실패: {e}"),
                    &format!("Failed to fetch Agent Card: {e}"),
                ),
            },
        }
    }

    pub async fn send_message(
        endpoint_url: &str,
        protocol_binding: &str,
        auth_bearer: Option<&str>,
        req: &SendMessageRequest,
        timeout_sec: u64,
    ) -> Result<SendMessageResponse, String> {
        Self::send_message_as(endpoint_url, protocol_binding, auth_bearer, req, timeout_sec, Dialect::Legacy).await
    }

    /// `send_message` 와 같되 상대의 방언(`Dialect`)에 맞춰 메서드 이름·본문을 만든다(plan/17 M-5).
    pub async fn send_message_as(
        endpoint_url: &str,
        protocol_binding: &str,
        auth_bearer: Option<&str>,
        req: &SendMessageRequest,
        timeout_sec: u64,
        dialect: Dialect,
    ) -> Result<SendMessageResponse, String> {
        let base = endpoint_url.trim().trim_end_matches('/');
        if base.is_empty() {
            return Err("A2A endpoint_url is empty".to_string());
        }

        if let Some(stub_name) = base.strip_prefix("a2a-stub://") {
            if stub_name.starts_with("fail") {
                return Err(format!("a2a-stub simulated error ({stub_name})"));
            }
            let txt = req.message.extract_text();
            let tid = uuid::Uuid::new_v4().to_string();
            let cid = req
                .message
                .context_id
                .clone()
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
            let reply = format!(
                "[a2a-stub:{stub_name}] completed: {}",
                txt.lines().take(3).collect::<Vec<_>>().join(" ")
            );
            let task = Task {
                id: tid.clone(),
                context_id: cid.clone(),
                status: TaskStatus {
                    state: TaskState::Completed,
                    message: Some(Message::agent_text(&reply, Some(tid), Some(cid))),
                    timestamp: now_rfc3339(),
                },
                artifacts: vec![Artifact::text("result", &reply)],
                history: vec![req.message.clone()],
                metadata: Some(json!({ "stub": stub_name, "protocol": "A2A/1.0" })),
            };
            return Ok(SendMessageResponse::from_task(task));
        }

        let client = a2a_http_client(timeout_sec, 5, 600)?;

        let req_timeout = Duration::from_secs(timeout_sec.clamp(5, 600));
        let binding = protocol_binding.trim().to_ascii_uppercase();
        if binding == "HTTP+JSON" || binding == "HTTP_JSON" || binding == "REST" {
            // Z-09(plan/33, 구현하지 않음): 이 분기는 방언과 무관하게 v1.0 본문을 `{base}/message:send` 로 보낸다(방언은 `A2A-Version` 헤더에만 반영).
            // JSON-RPC 와 달리 v0.3 서버용 본문 변환(`to_v03_params`)·경로를 적용하지 않는다 — v0.3 REST 의 경로·본문 규격을 문서로 확인하기 전에는
            // 추측해서 바꾸지 않는다. 확인되면 `dialect == Dialect::V03` 일 때만 변환을 적용한다(Legacy/V10 경로는 건드리지 않는다).
            let url = format!("{base}/message:send");
            let mut http_req = client.post(&url).timeout(req_timeout).header(A2A_HOPS_HEADER, outgoing_hops().to_string()).json(req);
            http_req = with_version_header(http_req, dialect);
            if let Some(tok) = auth_bearer.map(str::trim).filter(|s| !s.is_empty()) {
                http_req = http_req.header("Authorization", format!("Bearer {tok}"));
            }
            let resp = http_req
                .send()
                .await
                .map_err(|e| send_error("A2A HTTP+JSON send failed", &e))?;
            let status = resp.status();
            let raw_body = crate::http_pool::read_bounded_text(resp, 8 * 1024 * 1024)
                .await
                .map_err(|e| format!("A2A response read error: {e}"))?;
            if !status.is_success() {
                return Err(format!(
                    "HTTP {}: {}",
                    status.as_u16(),
                    truncate_str_utf8(raw_body.trim(), 300)
                ));
            }
            let val: Value = serde_json::from_str(&raw_body)
                .map_err(|e| format!("A2A response parse error: {e}"))?;
            return parse_send_message_response(&val);
        }

        // Default: JSON-RPC 2.0 (`method: "message/send"`)
        let rpc_req = JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: json!(uuid::Uuid::new_v4().to_string()),
            method: dialect.send_method().to_string(),
            params: if dialect == Dialect::V03 {
                to_v03_params(req)
            } else {
                serde_json::to_value(req).unwrap_or_else(|_| json!({}))
            },
        };
        let mut http_req = client.post(base).timeout(req_timeout).header(A2A_HOPS_HEADER, outgoing_hops().to_string()).json(&rpc_req);
        http_req = with_version_header(http_req, dialect);
        if let Some(tok) = auth_bearer.map(str::trim).filter(|s| !s.is_empty()) {
            http_req = http_req.header("Authorization", format!("Bearer {tok}"));
        }
        let resp = http_req
            .send()
            .await
            .map_err(|e| send_error("A2A JSON-RPC send failed", &e))?;
        let status = resp.status();
        let raw_body = crate::http_pool::read_bounded_text(resp, 8 * 1024 * 1024)
            .await
            .map_err(|e| format!("A2A JSON-RPC read error: {e}"))?;
        if !status.is_success() {
            return Err(format!(
                "HTTP {}: {}",
                status.as_u16(),
                truncate_str_utf8(raw_body.trim(), 300)
            ));
        }
        let rpc_resp: Value = serde_json::from_str(&raw_body)
            .map_err(|e| format!("A2A JSON-RPC parse error: {e}"))?;
        if let Some(err) = rpc_resp.get("error").filter(|e| !e.is_null()) {
            let msg = err
                .get("message")
                .and_then(|m| m.as_str())
                .unwrap_or("JSON-RPC error");
            let mark = if err.get("code").and_then(Value::as_i64) == Some(RPC_BUSY.into()) { BUSY_MARK } else { "" };
            return Err(format!("{mark}A2A JSON-RPC error: {}", truncate_str_utf8(msg, A2A_LOG_ERROR_CHARS)));
        }
        let result_val = rpc_resp.get("result").unwrap_or(&rpc_resp);
        parse_send_message_response(result_val)
    }

    pub async fn get_task(
        endpoint_url: &str,
        protocol_binding: &str,
        auth_bearer: Option<&str>,
        task_id: &str,
        timeout_sec: u64,
    ) -> Result<Task, String> {
        let client = a2a_http_client(timeout_sec, 5, 120)?;
        let req_timeout = Duration::from_secs(timeout_sec.clamp(5, 120));
        Self::get_task_with_client(&client, endpoint_url, protocol_binding, auth_bearer, task_id, req_timeout).await
    }

    /// plan/06 §3.4(2026-12-05): `get_task` 와 같되 호출부가 만든 클라이언트를 재사용한다 — 원격
    /// A2A 작업을 500ms마다 폴링하는 루프(`agent_manager.rs`)가 틱마다 `reqwest::Client`(커넥션 풀·
    /// TLS 설정 포함)를 새로 만들던 낭비를 없앤다.
    pub async fn get_task_with_client(
        client: &reqwest::Client,
        endpoint_url: &str,
        protocol_binding: &str,
        auth_bearer: Option<&str>,
        task_id: &str,
        req_timeout: Duration,
    ) -> Result<Task, String> {
        Self::get_task_with_client_as(client, endpoint_url, protocol_binding, auth_bearer, task_id, req_timeout, Dialect::Legacy).await
    }

    pub async fn get_task_with_client_as(
        client: &reqwest::Client,
        endpoint_url: &str,
        protocol_binding: &str,
        auth_bearer: Option<&str>,
        task_id: &str,
        req_timeout: Duration,
        dialect: Dialect,
    ) -> Result<Task, String> {
        let base = endpoint_url.trim().trim_end_matches('/');
        let binding = protocol_binding.trim().to_ascii_uppercase();
        if binding == "HTTP+JSON" || binding == "HTTP_JSON" || binding == "REST" {
            let url = format!("{base}/tasks/{}", encode_path_segment(task_id));
            let mut req = client.get(&url).timeout(req_timeout).header(A2A_HOPS_HEADER, outgoing_hops().to_string());
            req = with_version_header(req, dialect);
            if let Some(tok) = auth_bearer.map(str::trim).filter(|s| !s.is_empty()) {
                req = req.header("Authorization", format!("Bearer {tok}"));
            }
            let resp = req.send().await.map_err(|e| format!("HTTP error: {e}"))?;
            let status = resp.status();
            let raw_body = crate::http_pool::read_bounded_text(resp, 8 * 1024 * 1024)
                .await
                .map_err(|e| format!("HTTP read error: {e}"))?;
            if !status.is_success() {
                return Err(format!("HTTP {}: {}", status.as_u16(), truncate_str_utf8(raw_body.trim(), 240)));
            }
            return serde_json::from_str::<Task>(&raw_body)
                .map_err(|e| format!("Task parse error: {e}"));
        }

        let rpc_req = JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: json!(uuid::Uuid::new_v4().to_string()),
            method: dialect.get_method().to_string(),
            params: json!({ "id": task_id }),
        };
        let mut req = client.post(base).timeout(req_timeout).header(A2A_HOPS_HEADER, outgoing_hops().to_string()).json(&rpc_req);
        req = with_version_header(req, dialect);
        if let Some(tok) = auth_bearer.map(str::trim).filter(|s| !s.is_empty()) {
            req = req.header("Authorization", format!("Bearer {tok}"));
        }
        let resp = req.send().await.map_err(|e| format!("HTTP error: {e}"))?;
        let status = resp.status();
        let raw_body = crate::http_pool::read_bounded_text(resp, 8 * 1024 * 1024)
            .await
            .map_err(|e| format!("HTTP read error: {e}"))?;
        if !status.is_success() {
            return Err(format!("HTTP {}: {}", status.as_u16(), truncate_str_utf8(raw_body.trim(), 240)));
        }
        let val: Value = serde_json::from_str(&raw_body)
            .map_err(|e| format!("JSON-RPC parse error: {e}"))?;
        if let Some(err) = val.get("error").filter(|e| !e.is_null()) {
            return Err(err["message"]
                .as_str()
                .unwrap_or("tasks/get error")
                .to_string());
        }
        serde_json::from_value::<Task>(val["result"].clone())
            .map_err(|e| format!("Task deserialize error: {e}"))
    }

    pub async fn cancel_task(
        endpoint_url: &str,
        protocol_binding: &str,
        auth_bearer: Option<&str>,
        task_id: &str,
        timeout_sec: u64,
    ) -> Result<Task, String> {
        Self::cancel_task_as(endpoint_url, protocol_binding, auth_bearer, task_id, timeout_sec, Dialect::Legacy).await
    }

    pub async fn cancel_task_as(
        endpoint_url: &str,
        protocol_binding: &str,
        auth_bearer: Option<&str>,
        task_id: &str,
        timeout_sec: u64,
        dialect: Dialect,
    ) -> Result<Task, String> {
        let base = endpoint_url.trim().trim_end_matches('/');
        let client = a2a_http_client(timeout_sec, 5, 120)?;
        let req_timeout = Duration::from_secs(timeout_sec.clamp(5, 120));
        let binding = protocol_binding.trim().to_ascii_uppercase();
        if binding == "HTTP+JSON" || binding == "HTTP_JSON" || binding == "REST" {
            let url = format!("{base}/tasks/{}:cancel", encode_path_segment(task_id));
            let mut req = client.post(&url).timeout(req_timeout).header(A2A_HOPS_HEADER, outgoing_hops().to_string()).json(&json!({ "id": task_id }));
            req = with_version_header(req, dialect);
            if let Some(tok) = auth_bearer.map(str::trim).filter(|s| !s.is_empty()) {
                req = req.header("Authorization", format!("Bearer {tok}"));
            }
            let resp = req.send().await.map_err(|e| format!("HTTP error: {e}"))?;
            let status = resp.status();
            let raw_body = crate::http_pool::read_bounded_text(resp, 8 * 1024 * 1024)
                .await
                .map_err(|e| format!("HTTP read error: {e}"))?;
            if !status.is_success() {
                return Err(format!("HTTP {}: {}", status.as_u16(), truncate_str_utf8(raw_body.trim(), 240)));
            }
            return serde_json::from_str::<Task>(&raw_body)
                .map_err(|e| format!("Task parse error: {e}"));
        }

        let rpc_req = JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: json!(uuid::Uuid::new_v4().to_string()),
            method: dialect.cancel_method().to_string(),
            params: json!({ "id": task_id }),
        };
        let mut req = client.post(base).timeout(req_timeout).header(A2A_HOPS_HEADER, outgoing_hops().to_string()).json(&rpc_req);
        req = with_version_header(req, dialect);
        if let Some(tok) = auth_bearer.map(str::trim).filter(|s| !s.is_empty()) {
            req = req.header("Authorization", format!("Bearer {tok}"));
        }
        let resp = req.send().await.map_err(|e| format!("HTTP error: {e}"))?;
        let status = resp.status();
        let raw_body = crate::http_pool::read_bounded_text(resp, 8 * 1024 * 1024)
            .await
            .map_err(|e| format!("HTTP read error: {e}"))?;
        if !status.is_success() {
            return Err(format!("HTTP {}: {}", status.as_u16(), truncate_str_utf8(raw_body.trim(), 240)));
        }
        let val: Value = serde_json::from_str(&raw_body)
            .map_err(|e| format!("JSON-RPC parse error: {e}"))?;
        if let Some(err) = val.get("error").filter(|e| !e.is_null()) {
            return Err(err["message"]
                .as_str()
                .unwrap_or("tasks/cancel error")
                .to_string());
        }
        serde_json::from_value::<Task>(val["result"].clone())
            .map_err(|e| format!("Task deserialize error: {e}"))
    }

    /// M-10(plan/49): 보내다 만 요청이 원격에 남긴 작업을 취소한다. 작업 id 는 서버가 정해 답을 받기 전에는 모르므로 이번 호출의
    /// `contextId` 로 찾는다. 원격이 아직 작업을 만들지 않았을 수 있어 한 번 더 보고, 목록을 지원하지 않는 서버는 조용히 넘어간다.
    pub async fn cancel_tasks_in_context(
        endpoint_url: &str,
        protocol_binding: &str,
        auth_bearer: Option<&str>,
        context_id: &str,
        dialect: Dialect,
    ) {
        for wait_ms in [0, 800] {
            tokio::time::sleep(Duration::from_millis(wait_ms)).await;
            let Ok(found) = Self::unfinished_tasks_in_context(endpoint_url, protocol_binding, auth_bearer, context_id, dialect).await else {
                return;
            };
            for id in &found {
                let _ = Self::cancel_task_as(endpoint_url, protocol_binding, auth_bearer, id, 5, dialect).await;
            }
            if !found.is_empty() {
                return;
            }
        }
    }

    /// 이 대화의 끝나지 않은 작업 id 들. 필터를 무시하고 전부 돌려주는 서버도 있어 `contextId` 를 다시 확인한다 — 남의 작업을
    /// 취소하지 않는다.
    async fn unfinished_tasks_in_context(
        endpoint_url: &str,
        protocol_binding: &str,
        auth_bearer: Option<&str>,
        context_id: &str,
        dialect: Dialect,
    ) -> Result<Vec<String>, String> {
        let base = endpoint_url.trim().trim_end_matches('/');
        let client = a2a_http_client(5, 5, 5)?;
        let binding = protocol_binding.trim().to_ascii_uppercase();
        let req = if binding == "HTTP+JSON" || binding == "HTTP_JSON" || binding == "REST" {
            client.get(format!("{base}/tasks?contextId={}", encode_path_segment(context_id)))
        } else {
            client.post(base).json(&JsonRpcRequest {
                jsonrpc: "2.0".to_string(),
                id: json!(uuid::Uuid::new_v4().to_string()),
                method: dialect.list_method().to_string(),
                params: json!({ "contextId": context_id }),
            })
        };
        let mut req = with_version_header(req.timeout(Duration::from_secs(5)).header(A2A_HOPS_HEADER, outgoing_hops().to_string()), dialect);
        if let Some(tok) = auth_bearer.map(str::trim).filter(|s| !s.is_empty()) {
            req = req.header("Authorization", format!("Bearer {tok}"));
        }
        let resp = req.send().await.map_err(|e| e.to_string())?;
        if !resp.status().is_success() {
            return Err(format!("HTTP {}", resp.status().as_u16()));
        }
        let body = crate::http_pool::read_bounded_text(resp, 8 * 1024 * 1024).await?;
        let val: Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
        let tasks = val.get("result").unwrap_or(&val).get("tasks").and_then(Value::as_array).ok_or("no task list")?;
        let unfinished = |t: &&Value| {
            t["contextId"] == context_id
                && !serde_json::from_value::<TaskState>(t["status"]["state"].clone()).is_ok_and(|s| s.is_terminal())
        };
        Ok(tasks.iter().filter(unfinished).filter_map(|t| t["id"].as_str().map(str::to_string)).collect())
    }

    /// 보내기 전에 상대의 방언을 알아낸다 — Agent Card 한 번(가볍게 5초 안쪽)으로 정하고 결과를 기억한다(성공 10분 · 실패 1분).
    /// 카드를 못 받거나 해석하지 못하면 `Legacy`(예전 동작 그대로). 스텁 · 빈 주소는 조회하지 않는다. REST 도 조회한다 — v1.0 서버는 `A2A-Version` 없는 요청을 거절한다.
    pub async fn negotiate(
        endpoint_url: &str,
        card_url_override: &str,
        protocol_binding: &str,
        auth_bearer: Option<&str>,
        timeout_sec: u64,
    ) -> Negotiated {
        let ep = endpoint_url.trim();
        let binding = protocol_binding.trim().to_ascii_uppercase();
        if ep.is_empty() || ep.starts_with("a2a-stub://") {
            return Negotiated::legacy();
        }
        let mut key = format!("{ep}|{}|{binding}", card_url_override.trim());
        // 토큰을 바꾸면(예: 401 로 실패한 뒤 고치면) 옛 협상 결과를 쓰지 않는다.
        if let Some(tok) = auth_bearer {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            tok.hash(&mut h);
            key.push_str(&format!("|{:x}", h.finish()));
        }
        if let Ok(g) = negotiation_cache().lock() {
            if let Some((n, ok, at)) = g.get(&key) {
                let ttl = if *ok { NEGOTIATE_OK_TTL } else { NEGOTIATE_FAIL_TTL };
                if at.elapsed() < ttl {
                    return n.clone();
                }
            }
        }
        let disc = Self::discover_card_at(ep, card_url_override, auth_bearer, timeout_sec.min(5)).await;
        let (n, ok) = match disc.card {
            Some(card) if disc.ok => (negotiate_from_card(&card, &binding, ep), true),
            _ => (Negotiated::legacy(), false),
        };
        if let Ok(mut g) = negotiation_cache().lock() {
            if g.len() > 256 {
                g.clear();
            }
            g.insert(key, (n.clone(), ok, Instant::now()));
        }
        n
    }

    pub async fn verify_endpoint(
        agent_id: &str,
        endpoint_url: &str,
        card_url_override: &str,
        protocol_binding: &str,
        auth_bearer: Option<&str>,
        timeout_sec: u64,
    ) -> A2aVerifyResult {
        let disc = Self::discover_card_at(endpoint_url, card_url_override, auth_bearer, timeout_sec).await;
        let requested_binding = if protocol_binding.trim().is_empty() {
            "JSONRPC".to_string()
        } else {
            protocol_binding.trim().to_ascii_uppercase()
        };
        if !disc.ok {
            return A2aVerifyResult {
                ok: false,
                agent_id: agent_id.to_string(),
                protocol: format!("A2A/{A2A_PROTOCOL_VERSION}"),
                protocol_binding: requested_binding,
                latency_ms: disc.latency_ms,
                skills_count: 0,
                card: None,
                message: disc.message,
            };
        }
        let card = disc.card.unwrap();
        let skills_count = card.skills.len();
        let binding_supported = card.supported_interfaces.is_empty()
            || card
                .supported_interfaces
                .iter()
                .any(|iface| iface.protocol_binding.eq_ignore_ascii_case(&requested_binding));
        if !binding_supported {
            return A2aVerifyResult {
                ok: false,
                agent_id: agent_id.to_string(),
                protocol: format!("A2A/{A2A_PROTOCOL_VERSION}"),
                protocol_binding: requested_binding.clone(),
                latency_ms: disc.latency_ms,
                skills_count,
                card: Some(card),
                message: crate::i18n::tr(
                    &format!("Agent Card는 응답했으나 요청한 바인딩({requested_binding})이 supportedInterfaces에 없습니다."),
                    &format!("Agent Card fetched, but requested binding ({requested_binding}) is not in supportedInterfaces."),
                ),
            };
        }
        // M-5: 초록 불이 "실제로 통신된다"는 뜻이 되도록, 카드가 알려 주는 방식(v0.3/v1.0)을 안내에 싣는다.
        let negotiated = negotiate_from_card(&card, &requested_binding, endpoint_url);
        let message = match negotiated.dialect {
            Dialect::Legacy => disc.message,
            d => format!("{} [{}]", disc.message, d.label()),
        };
        A2aVerifyResult {
            ok: true,
            agent_id: agent_id.to_string(),
            protocol: format!("A2A/{A2A_PROTOCOL_VERSION}"),
            protocol_binding: requested_binding,
            latency_ms: disc.latency_ms,
            skills_count,
            card: Some(card),
            message,
        }
    }
}

fn parse_agent_card_flexible(raw: &Value, fallback_url: &str) -> Result<AgentCard, String> {
    let mut card: AgentCard =
        serde_json::from_value(raw.clone()).map_err(|e| format!("{e}"))?;
    // Compat with A2A pre-1.0 AgentCard (`url` at top level instead of `supportedInterfaces`).
    if card.supported_interfaces.is_empty() {
        let legacy_url = raw
            .get("url")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(fallback_url);
        if !legacy_url.is_empty() {
            let preferred = raw
                .get("preferredTransport")
                .and_then(|v| v.as_str())
                .unwrap_or("JSONRPC");
            card.supported_interfaces.push(AgentInterface {
                url: legacy_url.to_string(),
                protocol_binding: preferred.to_string(),
                tenant: None,
                // v0.x 카드의 `protocolVersion` 이 통신 방식을 정한다(`version` 은 에이전트 자신의 버전이다).
                protocol_version: raw
                    .get("protocolVersion")
                    .and_then(|v| v.as_str())
                    .filter(|v| !v.trim().is_empty())
                    .map(ToString::to_string)
                    .unwrap_or_else(|| "0.3".to_string()),
            });
        }
    }
    if card.name.trim().is_empty() {
        return Err("missing required field 'name'".to_string());
    }
    Ok(card)
}

trait StringExt {
    fn if_empty_then(self, fallback: String) -> String;
}
impl StringExt for String {
    fn if_empty_then(self, fallback: String) -> String {
        if self.trim().is_empty() {
            fallback
        } else {
            self
        }
    }
}

fn parse_send_message_response(val: &Value) -> Result<SendMessageResponse, String> {
    if val.get("task").is_some() || val.get("message").is_some() {
        return serde_json::from_value::<SendMessageResponse>(val.clone())
            .map_err(|e| format!("SendMessageResponse decode failed: {e}"));
    }
    if val.get("status").is_some() && val.get("id").is_some() {
        let task: Task = serde_json::from_value(val.clone())
            .map_err(|e| format!("Task decode failed: {e}"))?;
        return Ok(SendMessageResponse::from_task(task));
    }
    if val.get("parts").is_some() && val.get("messageId").is_some() {
        let msg: Message = serde_json::from_value(val.clone())
            .map_err(|e| format!("Message decode failed: {e}"))?;
        return Ok(SendMessageResponse::from_message(msg));
    }
    Err(format!(
        "Unrecognized A2A SendMessage response payload: {}",
        truncate_str_utf8(&val.to_string(), 240)
    ))
}

// ================================================================ Loopback A2A HTTP Server

pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;
pub type A2aMessageHandler = Arc<
    dyn Fn(Option<String>, SendMessageRequest) -> BoxFuture<Result<SendMessageResponse, String>>
        + Send
        + Sync,
>;

pub struct A2aHttpServer;

impl A2aHttpServer {
    /// Starts a pure Tokio loopback HTTP/1.1 A2A server serving AgentCards, JSON-RPC 2.0, and HTTP+JSON.
    pub async fn bind(
        bind_addr: &str,
        cards: Arc<Mutex<HashMap<String, AgentCard>>>,
        default_card: Arc<Mutex<AgentCard>>,
        store: A2aTaskStore,
        handler: A2aMessageHandler,
        required_token: Arc<Mutex<Option<String>>>,
    ) -> anyhow::Result<(SocketAddr, tokio::task::JoinHandle<()>)> {
        let listener = TcpListener::bind(bind_addr).await?;
        let addr = listener.local_addr()?;
        let bound_port = addr.port();
        // REL-M03: 동시 연결 수 상한으로 리소스 고갈(connection flood)을 막는다.
        let conn_sem = Arc::new(tokio::sync::Semaphore::new(MAX_CONNECTIONS));
        // M-2: 느린 핸들러가 붙잡는 몫은 따로 센다 — 수락 루프는 어떤 허가도 기다리지 않는다.
        let work_sem = Arc::new(tokio::sync::Semaphore::new(MAX_HANDLERS));
        let handle = tokio::spawn(async move {
            let mut backoff = Duration::from_millis(50);
            loop {
                let (mut stream, _) = match listener.accept().await {
                    Ok(pair) => {
                        backoff = Duration::from_millis(50);
                        pair
                    }
                    // M-3: 수락 중 일시적 오류(파일 핸들 부족 · 연결 중단 등)로 서버가 영구히 죽지 않게 한다.
                    Err(e) => {
                        eprintln!("[a2a] accept failed (retrying in {} ms): {e}", backoff.as_millis());
                        tokio::time::sleep(backoff).await;
                        backoff = (backoff * 2).min(Duration::from_secs(1));
                        continue;
                    }
                };
                let Ok(permit) = conn_sem.clone().try_acquire_owned() else {
                    // 연결 한도 초과 — 기다리지 않고 바로 거절하고 닫는다(수락 루프는 계속 돈다).
                    tokio::spawn(async move {
                        let _ = write_json_response(
                            &mut stream,
                            503,
                            "Service Unavailable",
                            &json!({ "error": "too many connections; retry later" }),
                        )
                        .await;
                    });
                    continue;
                };
                let cards_c = cards.clone();
                let def_c = default_card.clone();
                let store_c = store.clone();
                let handler_c = handler.clone();
                let token_c = required_token.clone();
                let work_c = work_sem.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    let _ = handle_http_conn(stream, bound_port, cards_c, def_c, store_c, handler_c, token_c, work_c).await;
                });
            }
        });
        Ok((addr, handle))
    }
}

/// HTTP `Transfer-Encoding: chunked` 본문을 디코딩한다.
/// - `Ok(Some(bytes))`: 종료 청크(`0\r\n\r\n`)까지 완결
/// - `Ok(None)`: 아직 더 읽어야 함
/// - `Err(())`: 형식 오류
#[cfg(test)]
fn decode_chunked_body(raw: &[u8]) -> Result<Option<Vec<u8>>, ()> {
    decode_chunked_step(raw, &mut ChunkProgress::default())
}

/// Z-05: 청크 해석이 어디까지 끝났는지 — 읽을 때마다 처음부터 다시 해석하지 않고 이어서 한다.
#[derive(Default)]
struct ChunkProgress {
    /// 아직 해석하지 않은 첫 청크의 시작 위치(완결된 청크 경계만 기록한다).
    pos: usize,
    /// 지금까지 완결된 청크의 내용.
    out: Vec<u8>,
}

/// `decode_chunked_body` 와 같되 `progress` 에 기록된 지점부터 이어서 해석한다. `raw` 는 앞 호출의 `raw` 에 이어 붙기만 해야 한다.
fn decode_chunked_step(raw: &[u8], progress: &mut ChunkProgress) -> Result<Option<Vec<u8>>, ()> {
    loop {
        let start = progress.pos;
        let mut pos = start;
        let Some(rel_end) = raw[pos..].windows(2).position(|w| w == b"\r\n") else {
            return Ok(None);
        };
        let size_line = std::str::from_utf8(&raw[pos..pos + rel_end]).map_err(|_| ())?;
        let hex_part = size_line.split(';').next().unwrap_or("").trim();
        let chunk_len = usize::from_str_radix(hex_part, 16).map_err(|_| ())?;
        pos += rel_end + 2;
        if chunk_len == 0 {
            // Optional trailers terminated by \r\n (or empty \r\n right after 0\r\n).
            if raw[pos..].starts_with(b"\r\n") || raw[pos..].windows(4).any(|w| w == b"\r\n\r\n") {
                return Ok(Some(std::mem::take(&mut progress.out)));
            }
            return Ok(None);
        }
        if progress.out.len().saturating_add(chunk_len) > MAX_HTTP_BODY_BYTES {
            return Err(());
        }
        if raw.len() < pos + chunk_len + 2 {
            return Ok(None);
        }
        if &raw[pos + chunk_len..pos + chunk_len + 2] != b"\r\n" {
            return Err(());
        }
        progress.out.extend_from_slice(&raw[pos..pos + chunk_len]);
        progress.pos = pos + chunk_len + 2;
    }
}

fn query_of(target: &str) -> Vec<(String, String)> {
    reqwest::Url::parse("http://localhost")
        .and_then(|base| base.join(target))
        .map(|url| url.query_pairs().into_owned().collect())
        .unwrap_or_default()
}

/// REST `GET …/tasks` 의 쿼리 — 버리면 `nextPageToken` 을 따라가는 상대가 첫 쪽만 끝없이 받는다. 못 읽는 값은 없는 것으로 본다.
fn list_request_from_target(target: &str) -> ListTasksRequest {
    let mut req = ListTasksRequest::default();
    for (key, value) in query_of(target) {
        match key.as_str() {
            "pageToken" => req.page_token = Some(value),
            "pageSize" => req.page_size = value.parse().ok(),
            "contextId" => req.context_id = Some(value),
            "status" => req.status = serde_json::from_value(Value::String(value)).ok(),
            "includeArtifacts" => req.include_artifacts = value.parse().ok(),
            _ => {}
        }
    }
    req
}

fn history_length_from_target(target: &str) -> Option<i32> {
    query_of(target).into_iter().find(|(k, _)| k == "historyLength").and_then(|(_, v)| v.parse().ok())
}

fn decode_path_segment(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(b) = u8::from_str_radix(hex, 16) {
                    out.push(b);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| raw.to_string())
}

async fn handle_http_conn(
    mut stream: TcpStream,
    bound_port: u16,
    cards: Arc<Mutex<HashMap<String, AgentCard>>>,
    default_card: Arc<Mutex<AgentCard>>,
    store: A2aTaskStore,
    handler: A2aMessageHandler,
    required_token: Arc<Mutex<Option<String>>>,
    work_sem: Arc<tokio::sync::Semaphore>,
) -> std::io::Result<()> {
    let mut buf = Vec::with_capacity(4096);
    let mut tmp = [0u8; 4096];
    let mut header_end: Option<usize> = None;
    let mut content_length: usize = 0;
    let mut is_chunked = false;
    let mut decoded_chunked: Option<Vec<u8>> = None;
    // Z-05: 헤더 끝 탐색과 청크 해석을 읽을 때마다 처음부터 다시 하지 않는다.
    let mut header_scanned = 0usize;
    let mut chunk_progress = ChunkProgress::default();

    let read_res = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        loop {
            let n = stream.read(&mut tmp).await?;
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
            if header_end.is_none() {
                // 지난번에 훑은 끝에서 3바이트 겹치게 새로 온 부분만 훑는다(구분자가 읽기 경계에 걸칠 수 있다).
                let from = header_scanned.saturating_sub(3);
                header_scanned = buf.len();
                if let Some(rel) = buf[from..].windows(4).position(|w| w == b"\r\n\r\n") {
                    let pos = from + rel;
                    header_end = Some(pos + 4);
                    let head_str = String::from_utf8_lossy(&buf[..pos]);
                    let raw_content_length = head_str
                        .lines()
                        .find_map(|line| {
                            let (k, v) = line.split_once(':')?;
                            if k.trim().eq_ignore_ascii_case("content-length") {
                                v.trim().parse::<usize>().ok()
                            } else {
                                None
                            }
                        })
                        .unwrap_or(0);
                    // REL-M03: Content-Length 가 상한을 넘으면 자르지 말고 즉시 413 으로 거절한다.
                    if raw_content_length > MAX_HTTP_BODY_BYTES {
                        return write_json_response(
                            &mut stream,
                            413,
                            "Payload Too Large",
                            &json!({ "error": "payload too large" }),
                        )
                        .await
                        .map(|()| false);
                    }
                    content_length = raw_content_length;
                    is_chunked = head_str.lines().any(|line| {
                        let Some((k, v)) = line.split_once(':') else {
                            return false;
                        };
                        k.trim().eq_ignore_ascii_case("transfer-encoding")
                            && v.to_ascii_lowercase().contains("chunked")
                    });
                }
            }
            if let Some(he) = header_end {
                if is_chunked {
                    match decode_chunked_step(&buf[he..], &mut chunk_progress) {
                        Ok(Some(decoded)) => {
                            decoded_chunked = Some(decoded);
                            break;
                        }
                        Ok(None) => {}
                        Err(()) => {
                            return write_json_response(
                                &mut stream,
                                400,
                                "Bad Request",
                                &json!({ "error": "invalid chunked body" }),
                            )
                            .await
                            .map(|()| false);
                        }
                    }
                } else if buf.len() >= he + content_length {
                    break;
                }
            }
            if header_end.is_none() && buf.len() > MAX_HTTP_HEADER_BYTES {
                return write_json_response(
                    &mut stream,
                    431,
                    "Request Header Fields Too Large",
                    &json!({ "error": "request headers too large" }),
                )
                .await
                .map(|()| false);
            }
            if buf.len() > MAX_HTTP_BODY_BYTES + 16_384 {
                return write_json_response(
                    &mut stream,
                    413,
                    "Payload Too Large",
                    &json!({ "error": "payload too large" }),
                )
                .await
                .map(|()| false);
            }
        }
        Ok::<bool, std::io::Error>(true)
    })
    .await;

    match read_res {
        Ok(Ok(true)) => {}
        Ok(Ok(false)) => return Ok(()),
        Ok(Err(e)) => return Err(e),
        Err(_) => {
            let _ = write_json_response(
                &mut stream,
                408,
                "Request Timeout",
                &json!({ "error": "request read timed out" }),
            )
            .await;
            return Ok(());
        }
    }

    let Some(he) = header_end else {
        return Ok(());
    };
    let head_str = String::from_utf8_lossy(&buf[..he]);
    let request_line = head_str.lines().next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("GET").to_ascii_uppercase();
    let raw_target = parts.next().unwrap_or("/");
    let path = raw_target.split('?').next().unwrap_or("/");
    let body_slice: &[u8] = match &decoded_chunked {
        Some(v) => v.as_slice(),
        None => &buf[he..buf.len().min(he + content_length)],
    };
    // M-1: 이 요청이 몇 번째로 겹친 A2A 호출인지(없으면 0 — 바깥 호출이 없는 일반 클라이언트).
    let hops = request_hops(&head_str);

    // SEC-M01: DNS 리바인딩 방어 — Host 헤더가 존재하면 루프백(127.0.0.1/localhost/[::1])이어야 한다.
    if !host_header_is_loopback_or_absent(&head_str) {
        return write_json_response(&mut stream, 403, "Forbidden", &json!({ "error": "invalid Host header" })).await;
    }

    // BUG-112 + SEC-M01: Origin 이 존재하면 이 루프백 서버 자신의 출처(호스트+포트)일 때만 허용한다.
    if !origin_is_same_loopback_server_or_absent_for_port(&head_str, Some(bound_port)) {
        return write_json_response(&mut stream, 403, "Forbidden", &json!({ "error": "cross-origin request blocked" })).await;
    }

    // BUG-112: Origin 검사는 브라우저발 요청만 막는다 — 같은 PC의 다른 "프로그램"(Origin 헤더를
    // 안 보냄)까지 막으려면 공유 비밀 토큰이 필요하다. 사용자가 설정에서 켰을 때만 요구하고,
    // discovery(`/.well-known/...`)는 A2A 스펙상 공개가 맞으므로 예외로 둔다.
    let is_discovery = method == "GET"
        && (path == WELL_KNOWN_AGENT_CARD_PATH
            || (path.starts_with("/agents/") && path.ends_with(WELL_KNOWN_AGENT_CARD_PATH)));
    if !is_discovery {
        let token_now = required_token.lock().ok().and_then(|g| g.clone());
        if let Some(token) = token_now {
            if !bearer_token_matches(&head_str, &token) {
                return write_json_response(&mut stream, 401, "Unauthorized", &json!({ "error": "missing or incorrect bearer token" })).await;
            }
        }
    }

    if method == "GET" && path == WELL_KNOWN_AGENT_CARD_PATH {
        let card = default_card.lock().map(|c| c.clone()).unwrap_or_default();
        return write_json_response(&mut stream, 200, "OK", &json!(card)).await;
    }

    if let Some(mid) = (method == "GET")
        .then(|| path.strip_prefix("/agents/")?.strip_suffix(WELL_KNOWN_AGENT_CARD_PATH))
        .flatten()
    {
        let mid = decode_path_segment(mid);
        let found = cards
            .lock()
            .ok()
            .and_then(|map| map.get(&mid).cloned());
        return match found {
            Some(card) => write_json_response(&mut stream, 200, "OK", &json!(card)).await,
            None => write_json_response(&mut stream, 404, "Not Found", &json!({ "error": "agent card not found" })).await,
        };
    }

    if method == "GET" && path == "/tasks" {
        let list = store.list_tasks(&list_request_from_target(raw_target));
        return write_json_response(&mut stream, 200, "OK", &json!(list)).await;
    }

    if let Some(raw_tid) = (method == "GET").then(|| path.strip_prefix("/tasks/")).flatten() {
        let tid = decode_path_segment(raw_tid);
        return match store.get_task(&tid, history_length_from_target(raw_target)) {
            Some(t) => write_json_response(&mut stream, 200, "OK", &json!(t)).await,
            None => write_json_response(&mut stream, 404, "Not Found", &json!({ "error": "task not found" })).await,
        };
    }

    if let Some(raw_tid) = (method == "POST")
        .then(|| path.strip_prefix("/tasks/")?.strip_suffix(":cancel"))
        .flatten()
    {
        let cancelled = store.cancel_task(&decode_path_segment(raw_tid));
        return write_cancel_response(&mut stream, cancelled).await;
    }

    // REL-H07: 에이전트별 하위 경로(`/agents/{id}/tasks...`) HTTP+JSON(REST) 라우팅 지원.
    // 전엔 `/agents/{id}/tasks/{tid}` GET 은 404, `:cancel` POST 는 JSON-RPC 폴백으로 떨어져 파싱 에러가 났다.
    if let Some(rest) = path.strip_prefix("/agents/") {
        if let Some((raw_aid, tail)) = rest.split_once('/') {
            // Z-04: 에이전트별 경로는 그 에이전트의 작업만 다룬다(다른 에이전트의 작업은 없는 것처럼 404).
            let scope = decode_path_segment(raw_aid);
            if method == "GET" && tail == "tasks" {
                let list = store.list_tasks_scoped(&list_request_from_target(raw_target), Some(&scope));
                return write_json_response(&mut stream, 200, "OK", &json!(list)).await;
            }
            if let Some(raw_tid) = (method == "GET").then(|| tail.strip_prefix("tasks/")).flatten() {
                let tid = decode_path_segment(raw_tid);
                return match store.get_task(&tid, history_length_from_target(raw_target)).filter(|t| task_agent_matches(t, &scope)) {
                    Some(t) => write_json_response(&mut stream, 200, "OK", &json!(t)).await,
                    None => write_json_response(&mut stream, 404, "Not Found", &json!({ "error": "task not found" })).await,
                };
            }
            if let Some(raw_tid) = (method == "POST")
                .then(|| tail.strip_prefix("tasks/")?.strip_suffix(":cancel"))
                .flatten()
            {
                let cancelled = store.cancel_task_scoped(&decode_path_segment(raw_tid), Some(&scope));
                return write_cancel_response(&mut stream, cancelled).await;
            }
        }
    }

    if method == "POST" && path == "/message:send" {
        let Ok(req) = serde_json::from_slice::<SendMessageRequest>(body_slice) else {
            return write_json_response(&mut stream, 400, "Bad Request", &json!({ "error": "invalid SendMessageRequest" })).await;
        };
        return match call_handler(&stream, &handler, &work_sem, hops, None, req).await {
            Ok(resp) => write_json_response(&mut stream, 200, "OK", &json!(resp)).await,
            Err(f) => {
                let (code, reason, body) = failure_response(&f);
                write_json_response(&mut stream, code, reason, &body).await
            }
        };
    }

    if let Some(raw_aid) = (method == "POST")
        .then(|| path.strip_prefix("/agents/")?.strip_suffix("/message:send"))
        .flatten()
    {
        let aid = decode_path_segment(raw_aid);
        let Ok(req) = serde_json::from_slice::<SendMessageRequest>(body_slice) else {
            return write_json_response(&mut stream, 400, "Bad Request", &json!({ "error": "invalid SendMessageRequest" })).await;
        };
        return match call_handler(&stream, &handler, &work_sem, hops, Some(aid), req).await {
            Ok(resp) => write_json_response(&mut stream, 200, "OK", &json!(resp)).await,
            Err(f) => {
                let (code, reason, body) = failure_response(&f);
                write_json_response(&mut stream, code, reason, &body).await
            }
        };
    }

    // `/agents/{id}` 아래의 모르는 REST 경로는 JSON-RPC 로 읽지 않고 404 로 넘긴다.
    let rpc_agent = path
        .strip_prefix("/agents/")
        .map(|r| r.strip_suffix('/').unwrap_or(r))
        .filter(|r| !r.is_empty() && !r.contains('/'));
    if method == "POST" && (path == "/" || rpc_agent.is_some()) {
        let agent_id = rpc_agent.map(decode_path_segment);
        // M-12: JSON-RPC 오류는 HTTP 200 + 오류 객체로 돌려주고, `id` 없는 요청(알림)은 본문 없이 204 로 답한다.
        let raw_json = serde_json::from_slice::<Value>(body_slice).ok();
        let is_notification = raw_json
            .as_ref()
            .and_then(Value::as_object)
            .is_some_and(|o| !o.contains_key("id"));
        let rpc_err = |id: Value, code: i32, message: &str| JsonRpcResponse {
            jsonrpc: "2.0".to_string(),
            id,
            result: None,
            error: Some(JsonRpcError { code, message: message.to_string(), data: None }),
        };
        let Some(raw_json) = raw_json else {
            return write_json_response(&mut stream, 200, "OK", &json!(rpc_err(Value::Null, -32700, "Parse error"))).await;
        };
        let Ok(rpc) = serde_json::from_value::<JsonRpcRequest>(raw_json.clone()) else {
            let id = raw_json.get("id").cloned().unwrap_or(Value::Null);
            return write_json_response(&mut stream, 200, "OK", &json!(rpc_err(id, -32600, "Invalid Request"))).await;
        };

        let resp = match rpc.method.as_str() {
            "message/send" | "SendMessage" => {
                match serde_json::from_value::<SendMessageRequest>(rpc.params.clone()) {
                    Ok(req) => match call_handler(&stream, &handler, &work_sem, hops, agent_id, req).await {
                        Ok(res) => JsonRpcResponse {
                            jsonrpc: "2.0".to_string(),
                            id: rpc.id,
                            result: Some(json!(res)),
                            error: None,
                        },
                        Err(f) => JsonRpcResponse {
                            jsonrpc: "2.0".to_string(),
                            id: rpc.id,
                            result: None,
                            error: Some(JsonRpcError {
                                code: f.rpc_code(),
                                message: f.message(),
                                data: None,
                            }),
                        },
                    },
                    Err(e) => JsonRpcResponse {
                        jsonrpc: "2.0".to_string(),
                        id: rpc.id,
                        result: None,
                        error: Some(JsonRpcError {
                            code: -32602,
                            message: format!("Invalid params: {e}"),
                            data: None,
                        }),
                    },
                }
            }
            "tasks/get" | "GetTask" => {
                match serde_json::from_value::<GetTaskRequest>(rpc.params.clone()) {
                    Ok(req) => match store
                        .get_task(&req.id, req.history_length)
                        .filter(|t| agent_id.as_deref().map_or(true, |a| task_agent_matches(t, a)))
                    {
                        Some(task) => JsonRpcResponse {
                            jsonrpc: "2.0".to_string(),
                            id: rpc.id,
                            result: Some(json!(task)),
                            error: None,
                        },
                        None => JsonRpcResponse {
                            jsonrpc: "2.0".to_string(),
                            id: rpc.id,
                            result: None,
                            error: Some(JsonRpcError {
                                code: -32001,
                                message: format!("Task '{}' not found", req.id),
                                data: None,
                            }),
                        },
                    },
                    Err(e) => JsonRpcResponse {
                        jsonrpc: "2.0".to_string(),
                        id: rpc.id,
                        result: None,
                        error: Some(JsonRpcError {
                            code: -32602,
                            message: format!("Invalid params: {e}"),
                            data: None,
                        }),
                    },
                }
            }
            "tasks/list" | "ListTasks" => {
                // `params` 를 아예 안 보내면 전체. 보냈는데 해석이 안 되면 필터 없는 목록을 돌려주지 않는다.
                let parsed = if rpc.params.is_null() {
                    Ok(ListTasksRequest::default())
                } else {
                    serde_json::from_value::<ListTasksRequest>(rpc.params.clone())
                };
                match parsed {
                    Ok(req) => JsonRpcResponse {
                        jsonrpc: "2.0".to_string(),
                        id: rpc.id,
                        result: Some(json!(store.list_tasks_scoped(&req, agent_id.as_deref()))),
                        error: None,
                    },
                    Err(e) => JsonRpcResponse {
                        jsonrpc: "2.0".to_string(),
                        id: rpc.id,
                        result: None,
                        error: Some(JsonRpcError { code: -32602, message: format!("Invalid params: {e}"), data: None }),
                    },
                }
            }
            "tasks/cancel" | "CancelTask" => {
                match serde_json::from_value::<CancelTaskRequest>(rpc.params.clone()) {
                    Ok(req) => match store.cancel_task_scoped(&req.id, agent_id.as_deref()) {
                        Ok(task) => JsonRpcResponse {
                            jsonrpc: "2.0".to_string(),
                            id: rpc.id,
                            result: Some(json!(task)),
                            error: None,
                        },
                        Err(e) => JsonRpcResponse {
                            jsonrpc: "2.0".to_string(),
                            id: rpc.id,
                            result: None,
                            error: Some(JsonRpcError {
                                code: e.rpc_code(),
                                message: e.to_string(),
                                data: None,
                            }),
                        },
                    },
                    Err(e) => JsonRpcResponse {
                        jsonrpc: "2.0".to_string(),
                        id: rpc.id,
                        result: None,
                        error: Some(JsonRpcError {
                            code: -32602,
                            message: format!("Invalid params: {e}"),
                            data: None,
                        }),
                    },
                }
            }
            "agent/getCard" | "GetExtendedAgentCard" => {
                let card = if let Some(aid) = agent_id.as_deref() {
                    cards.lock().ok().and_then(|m| m.get(aid).cloned())
                } else {
                    default_card.lock().ok().map(|c| c.clone())
                };
                match card {
                    Some(c) => JsonRpcResponse {
                        jsonrpc: "2.0".to_string(),
                        id: rpc.id,
                        result: Some(json!(c)),
                        error: None,
                    },
                    None => JsonRpcResponse {
                        jsonrpc: "2.0".to_string(),
                        id: rpc.id,
                        result: None,
                        error: Some(JsonRpcError {
                            code: -32001,
                            message: "Agent card not found".to_string(),
                            data: None,
                        }),
                    },
                }
            }
            other => JsonRpcResponse {
                jsonrpc: "2.0".to_string(),
                id: rpc.id,
                result: None,
                error: Some(JsonRpcError {
                    code: -32601,
                    message: format!("Method not found: {other}"),
                    data: None,
                }),
            },
        };
        if is_notification {
            return write_empty_response(&mut stream, 204, "No Content").await;
        }
        return write_json_response(&mut stream, 200, "OK", &json!(resp)).await;
    }

    write_json_response(
        &mut stream,
        404,
        "Not Found",
        &json!({ "error": format!("No route for {method} {path}") }),
    )
    .await
}

/// REST 취소 요청의 답.
async fn write_cancel_response(stream: &mut TcpStream, cancelled: Result<Task, CancelError>) -> std::io::Result<()> {
    match cancelled {
        Ok(t) => write_json_response(stream, 200, "OK", &json!(t)).await,
        Err(e) => {
            let (code, reason) = e.http();
            write_json_response(stream, code, reason, &json!({ "error": e.to_string() })).await
        }
    }
}

/// SEC-M01: DNS 리바인딩 방어 — `Host` 헤더가 있으면 루프백 호스트만 허용한다.
fn host_header_is_loopback_or_absent(head_str: &str) -> bool {
    let Some(host_val) = head_str.lines().find_map(|line| {
        let (k, v) = line.split_once(':')?;
        k.trim().eq_ignore_ascii_case("host").then(|| v.trim().to_string())
    }) else {
        return true;
    };
    let candidate = format!("http://{host_val}");
    let Ok(parsed) = reqwest::Url::parse(&candidate) else {
        return false;
    };
    matches!(parsed.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))
}

/// 요청의 `Origin` 헤더가 없으면(브라우저가 아닌 보통의 A2A 클라이언트) 통과시키고, 있으면 그 출처의
/// 호스트가 루프백(`127.0.0.1` · `localhost` · `[::1]`)이고 포트도 일치할 때만 통과시킨다(BUG-112 + SEC-M01).
#[cfg(test)]
fn origin_is_same_loopback_server_or_absent(head_str: &str) -> bool {
    origin_is_same_loopback_server_or_absent_for_port(head_str, None)
}

fn origin_is_same_loopback_server_or_absent_for_port(head_str: &str, expected_port: Option<u16>) -> bool {
    let Some(origin) = head_str.lines().find_map(|line| {
        let (k, v) = line.split_once(':')?;
        k.trim().eq_ignore_ascii_case("origin").then(|| v.trim().to_string())
    }) else {
        return true;
    };
    let Ok(parsed) = reqwest::Url::parse(&origin) else {
        return false;
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return false;
    }
    if !matches!(parsed.host_str(), Some("127.0.0.1" | "localhost" | "[::1]")) {
        return false;
    }
    if let Some(port) = expected_port {
        if parsed.port_or_known_default() != Some(port) {
            return false;
        }
    }
    true
}

/// 상수 시간 바이트 비교(타이밍 사이드채널 방지).
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let len_eq = a.len() == b.len();
    let max_len = a.len().max(b.len());
    let mut diff = 0u8;
    for i in 0..max_len {
        let ab = if i < a.len() { a[i] } else { 0 };
        let bb = if i < b.len() { b[i] } else { 0 };
        diff |= ab ^ bb;
    }
    len_eq && diff == 0
}

/// `Authorization: Bearer <token>` 헤더가 정확히 일치하는가(BUG-112 + SEC-M01).
fn bearer_token_matches(head_str: &str, token: &str) -> bool {
    head_str
        .lines()
        .find_map(|line| {
            let (k, v) = line.split_once(':')?;
            k.trim().eq_ignore_ascii_case("authorization").then(|| v.trim().to_string())
        })
        .and_then(|v| {
            // 스킴 이름은 대소문자를 가리지 않는다(RFC 9110) — 토큰 값은 그대로 비교한다.
            let (scheme, rest) = v.split_once(char::is_whitespace)?;
            scheme.eq_ignore_ascii_case("bearer").then(|| rest.trim().to_string())
        })
        .is_some_and(|got| constant_time_eq(got.as_bytes(), token.as_bytes()))
}

/// 요청 헤더의 A2A 호출 깊이(없거나 해석할 수 없으면 0).
fn request_hops(head_str: &str) -> u32 {
    head_str
        .lines()
        .find_map(|line| {
            let (k, v) = line.split_once(':')?;
            k.trim().eq_ignore_ascii_case(A2A_HOPS_HEADER).then(|| v.trim().parse::<u32>().ok())?
        })
        .unwrap_or(0)
}

/// 본문 없는 응답(204 등).
async fn write_empty_response(stream: &mut TcpStream, code: u16, reason: &str) -> std::io::Result<()> {
    let resp = format!("HTTP/1.1 {code} {reason}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    let _ = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        stream.write_all(resp.as_bytes()).await?;
        stream.shutdown().await
    })
    .await;
    Ok(())
}

async fn write_json_response(
    stream: &mut TcpStream,
    code: u16,
    reason: &str,
    payload: &Value,
) -> std::io::Result<()> {
    let body = serde_json::to_string(payload).unwrap_or_else(|_| "{}".to_string());
    let resp = format!(
        "HTTP/1.1 {code} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    // REL-M03: 느린 피어에 대한 응답 쓰기가 무기한 멈추지 않도록 10초 제한을 건다.
    let _ = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        stream.write_all(resp.as_bytes()).await?;
        stream.shutdown().await
    })
    .await
    .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "response write timed out"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn the_rest_binding_is_negotiated_too() {
        use super::{seed_negotiation, A2aClient, Dialect, Negotiated};
        let n = Negotiated { dialect: Dialect::V10, url: None };
        seed_negotiation("http://127.0.0.1:1/rest-peer", "", "HTTP+JSON", n.clone());
        assert_eq!(A2aClient::negotiate("http://127.0.0.1:1/rest-peer", "", "HTTP+JSON", None, 5).await, n);
    }

    use super::*;

    #[test]
    fn cross_origin_browser_requests_are_blocked_but_originless_clients_pass() {
        // 비브라우저 A2A 클라이언트(Origin 헤더 없음) — 통과.
        assert!(origin_is_same_loopback_server_or_absent("POST /message:send HTTP/1.1\r\nHost: 127.0.0.1:18790\r\n"));
        // 이 루프백 서버 자신에서 보낸(같은 포트의 페이지 등) Origin — 통과.
        assert!(origin_is_same_loopback_server_or_absent("POST /message:send HTTP/1.1\r\nOrigin: http://127.0.0.1:18790\r\n"));
        assert!(origin_is_same_loopback_server_or_absent("POST /message:send HTTP/1.1\r\nOrigin: http://localhost:18790\r\n"));
        // BUG-112: 공격자 페이지(다른 Origin)에서 보낸 드라이브-바이 요청 — 막는다.
        assert!(!origin_is_same_loopback_server_or_absent("POST /message:send HTTP/1.1\r\nOrigin: http://attacker.example\r\n"));
        assert!(!origin_is_same_loopback_server_or_absent("POST /message:send HTTP/1.1\r\nOrigin: null\r\n"));
    }

    #[test]
    fn agent_card_json_roundtrip_and_v1_camel_case() {
        let card = AgentCard {
            name: "Security Reviewer".to_string(),
            description: "Audits diffs and checks OWASP issues".to_string(),
            supported_interfaces: vec![AgentInterface {
                url: "http://127.0.0.1:18790/agents/sec".to_string(),
                protocol_binding: "JSONRPC".to_string(),
                tenant: None,
                protocol_version: A2A_PROTOCOL_VERSION.to_string(),
            }],
            version: "1.0.8".to_string(),
            capabilities: AgentCapabilities {
                streaming: Some(false),
                push_notifications: Some(false),
                extended_agent_card: Some(true),
            },
            default_input_modes: vec!["text/plain".to_string()],
            default_output_modes: vec!["text/plain".to_string()],
            skills: vec![AgentSkill {
                id: "sec_audit".to_string(),
                name: "Security Audit".to_string(),
                description: "Static security check".to_string(),
                tags: vec!["security".to_string()],
                ..Default::default()
            }],
            metadata: Some(json!({ "role": "보안 점검" })),
            ..Default::default()
        };
        let raw = serde_json::to_value(&card).unwrap();
        assert!(raw.get("supportedInterfaces").is_some());
        assert!(raw.get("defaultInputModes").is_some());
        let decoded: AgentCard = serde_json::from_value(raw).unwrap();
        assert_eq!(decoded, card);
    }

    #[test]
    fn task_store_lifecycle_and_cancel() {
        let store = A2aTaskStore::new();
        let t0 = store.create_task(
            Some("task_1"),
            Some("ctx_1"),
            Message::user_text("audit src/lib.rs", Some("ctx_1".into())),
            None,
        );
        assert_eq!(t0.status.state, TaskState::Submitted);

        let t1 = store
            .update_status("task_1", TaskState::Working, Some("scanning"))
            .unwrap();
        assert_eq!(t1.status.state, TaskState::Working);

        let canceled = store.cancel_task("task_1").unwrap();
        assert_eq!(canceled.status.state, TaskState::Canceled);
        assert!(store.cancel_task("task_1").is_err(), "cannot cancel terminal task twice");

        let t2 = store.create_task(
            Some("task_2"),
            Some("ctx_1"),
            Message::user_text("summarize", Some("ctx_1".into())),
            None,
        );
        assert_eq!(t2.id, "task_2");
        store.add_artifact("task_2", Artifact::text("summary", "All good."));
        store.update_status("task_2", TaskState::Completed, Some("done"));
        let fetched = store.get_task("task_2", Some(5)).unwrap();
        assert_eq!(fetched.extract_output_text(), "All good.");

        let listed = store.list_tasks(&ListTasksRequest {
            context_id: Some("ctx_1".into()),
            include_artifacts: Some(true),
            ..Default::default()
        });
        assert_eq!(listed.total_size, 2);
    }

    /// D-10(plan/14): 큰 로그도 끝에서부터 필요한 만큼만 읽고, 결과는 전체를 읽던 때와 같다(최신순).
    #[test]
    fn d10_reading_recent_tasks_from_a_large_log_matches_a_full_read() {
        let dir = std::env::temp_dir().join(format!("connect-a2a-log-tail-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a2a-tasks.jsonl");
        for i in 1..=300 {
            append_a2a_task_log_to(
                &file,
                &A2aTaskLogEntry { task_id: format!("t-{i}"), summary: "x".repeat(200), ..Default::default() },
            )
            .unwrap();
        }
        assert!(std::fs::metadata(&file).unwrap().len() > 5 * A2A_LOG_BYTES_PER_ENTRY, "the log must be larger than the tail window");
        let recent = read_recent_a2a_tasks_from(&file, 5);
        let ids: Vec<&str> = recent.iter().map(|e| e.task_id.as_str()).collect();
        assert_eq!(ids, ["t-300", "t-299", "t-298", "t-297", "t-296"]);
        // 한도보다 항목이 적은 작은 로그도 그대로 읽힌다.
        let small = dir.join("small.jsonl");
        append_a2a_task_log_to(&small, &A2aTaskLogEntry { task_id: "only".into(), ..Default::default() }).unwrap();
        assert_eq!(read_recent_a2a_tasks_from(&small, 10).len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D-10: 임계를 넘으면 `.1` 로 한 번 돌리고 새 파일에서 이어 쓴다(이전 `.1` 은 대체).
    #[test]
    fn d10_a2a_log_rotates_once_it_passes_the_size_limit() {
        let dir = std::env::temp_dir().join(format!("connect-a2a-log-rot-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a2a-tasks.jsonl");
        std::fs::write(&file, "x".repeat(300)).unwrap();
        rotate_a2a_log_if_large(&file, 1000);
        assert!(file.is_file(), "below the limit nothing moves");
        rotate_a2a_log_if_large(&file, 100);
        assert!(!file.exists());
        let rotated = dir.join("a2a-tasks.jsonl.1");
        assert_eq!(std::fs::metadata(&rotated).unwrap().len(), 300);
        std::fs::write(&file, "y".repeat(400)).unwrap();
        rotate_a2a_log_if_large(&file, 100);
        assert_eq!(std::fs::metadata(&rotated).unwrap().len(), 400, "the previous .1 is replaced");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a2a_task_log_jsonl_roundtrip() {
        let dir = std::env::temp_dir().join(format!("connect-a2a-log-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a2a-tasks.jsonl");
        for i in 1..=3 {
            append_a2a_task_log_to(
                &file,
                &A2aTaskLogEntry {
                    task_id: format!("t-{i}"),
                    context_id: "ctx".into(),
                    from_agent: "main_orchestrator".into(),
                    to_agent: "sub_sec".into(),
                    to_name: "Security".into(),
                    stage: "AUTO".into(),
                    transport: "a2a_local".into(),
                    state: "TASK_STATE_COMPLETED".into(),
                    ok: true,
                    latency_ms: 42 + i as u64,
                    summary: format!("item {i}"),
                    error: None,
                    timestamp: now_rfc3339(),
                },
            )
            .unwrap();
        }
        let recent = read_recent_a2a_tasks_from(&file, 2);
        assert_eq!(recent.len(), 2);
        assert_eq!(recent[0].task_id, "t-3");
        assert_eq!(recent[1].task_id, "t-2");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a2a_stub_discover_and_send() {
        let ok = A2aClient::discover_agent_card("a2a-stub://reviewer", None, 5).await;
        assert!(ok.ok);
        assert_eq!(ok.card.as_ref().unwrap().skills.len(), 1);

        let fail = A2aClient::discover_agent_card("a2a-stub://fail_down", None, 5).await;
        assert!(!fail.ok);

        let sent = A2aClient::send_message(
            "a2a-stub://reviewer",
            "JSONRPC",
            None,
            &SendMessageRequest {
                message: Message::user_text("review diff", None),
                ..Default::default()
            },
            5,
        )
        .await
        .unwrap();
        assert_eq!(sent.task_state(), TaskState::Completed);
        assert!(sent.extract_output_text().contains("[a2a-stub:reviewer]"));
    }

    #[tokio::test]
    async fn loopback_a2a_http_server_discover_and_jsonrpc_send_get_cancel() {
        let store = A2aTaskStore::new();
        let store_h = store.clone();
        let def_card = Arc::new(Mutex::new(AgentCard {
            name: "Local Peer Agent".to_string(),
            description: "Loopback A2A peer".to_string(),
            supported_interfaces: vec![
                AgentInterface {
                    url: "http://127.0.0.1".to_string(),
                    protocol_binding: "JSONRPC".to_string(),
                    tenant: None,
                    protocol_version: A2A_PROTOCOL_VERSION.to_string(),
                },
                AgentInterface {
                    url: "http://127.0.0.1".to_string(),
                    protocol_binding: "HTTP+JSON".to_string(),
                    tenant: None,
                    protocol_version: A2A_PROTOCOL_VERSION.to_string(),
                },
            ],
            version: "1.0.8".to_string(),
            skills: vec![AgentSkill {
                id: "echo_skill".to_string(),
                name: "Echo".to_string(),
                description: "Echoes prompt".to_string(),
                ..Default::default()
            }],
            ..Default::default()
        }));
        let cards = Arc::new(Mutex::new(HashMap::new()));
        let handler: A2aMessageHandler = Arc::new(move |_aid, req| {
            let store_c = store_h.clone();
            Box::pin(async move {
                let txt = req.message.extract_text();
                let stay_working = txt.contains("KEEP_WORKING");
                let ctx_id = req.message.context_id.clone();
                let t = store_c.create_task(None, ctx_id.as_deref(), req.message, None);
                if stay_working {
                    let t2 = store_c.update_status(&t.id, TaskState::Working, Some("in progress")).unwrap();
                    Ok(SendMessageResponse::from_task(t2))
                } else {
                    store_c.add_artifact(&t.id, Artifact::text("out", format!("echo:{txt}")));
                    let t2 = store_c.update_status(&t.id, TaskState::Completed, Some("done")).unwrap();
                    Ok(SendMessageResponse::from_task(t2))
                }
            })
        });

        let (addr, server_handle) =
            A2aHttpServer::bind("127.0.0.1:0", cards, def_card, store.clone(), handler, Arc::new(Mutex::new(None)))
                .await
                .unwrap();
        let base = format!("http://{addr}");

        let ver = A2aClient::verify_endpoint("peer_1", &base, "", "JSONRPC", None, 5).await;
        assert!(ver.ok, "verify failed: {}", ver.message);
        assert_eq!(ver.skills_count, 1);

        let sent = A2aClient::send_message(
            &base,
            "JSONRPC",
            None,
            &SendMessageRequest {
                message: Message::user_text("hello a2a", None),
                ..Default::default()
            },
            5,
        )
        .await
        .unwrap();
        assert_eq!(sent.task_state(), TaskState::Completed);
        assert_eq!(sent.extract_output_text(), "echo:hello a2a");
        let tid = sent.task_id().unwrap().to_string();

        let fetched = A2aClient::get_task(&base, "JSONRPC", None, &tid, 5).await.unwrap();
        assert_eq!(fetched.id, tid);

        let working = A2aClient::send_message(
            &base,
            "JSONRPC",
            None,
            &SendMessageRequest {
                message: Message::user_text("KEEP_WORKING please", None),
                ..Default::default()
            },
            5,
        )
        .await
        .unwrap();
        let wid = working.task_id().unwrap().to_string();
        let canceled = A2aClient::cancel_task(&base, "JSONRPC", None, &wid, 5).await.unwrap();
        assert_eq!(canceled.status.state, TaskState::Canceled);

        server_handle.abort();
    }

    #[tokio::test]
    async fn loopback_a2a_http_server_http_json_binding() {
        let store = A2aTaskStore::new();
        let store_h = store.clone();
        let def_card = Arc::new(Mutex::new(AgentCard {
            name: "HTTP+JSON Peer".to_string(),
            description: "REST A2A peer".to_string(),
            supported_interfaces: vec![AgentInterface {
                url: "http://127.0.0.1".to_string(),
                protocol_binding: "HTTP+JSON".to_string(),
                tenant: None,
                protocol_version: A2A_PROTOCOL_VERSION.to_string(),
            }],
            version: "1.0.8".to_string(),
            ..Default::default()
        }));
        let cards = Arc::new(Mutex::new(HashMap::new()));
        let handler: A2aMessageHandler = Arc::new(move |_aid, req| {
            let store_c = store_h.clone();
            Box::pin(async move {
                let txt = req.message.extract_text();
                let t = store_c.create_task(None, None, req.message, None);
                store_c.add_artifact(&t.id, Artifact::text("rest", format!("rest:{txt}")));
                let t2 = store_c.update_status(&t.id, TaskState::Completed, None).unwrap();
                Ok(SendMessageResponse::from_task(t2))
            })
        });

        let (addr, server_handle) =
            A2aHttpServer::bind("127.0.0.1:0", cards, def_card, store, handler, Arc::new(Mutex::new(None)))
                .await
                .unwrap();
        let base = format!("http://{addr}");
        let sent = A2aClient::send_message(
            &base,
            "HTTP+JSON",
            None,
            &SendMessageRequest {
                message: Message::user_text("ping rest", None),
                ..Default::default()
            },
            5,
        )
        .await
        .unwrap();
        assert_eq!(sent.extract_output_text(), "rest:ping rest");
        let tid = sent.task_id().unwrap().to_string();
        let got = A2aClient::get_task(&base, "HTTP+JSON", None, &tid, 5).await.unwrap();
        assert_eq!(got.status.state, TaskState::Completed);
        // plan/06 §3.4: 폴링 루프가 쓰는 "클라이언트 하나를 여러 번 재사용" 경로도 같은 결과를 낸다.
        let shared = a2a_http_client(5, 5, 120).unwrap();
        for _ in 0..3 {
            let again = A2aClient::get_task_with_client(&shared, &base, "HTTP+JSON", None, &tid, Duration::from_secs(10)).await.unwrap();
            assert_eq!(again.status.state, TaskState::Completed);
        }

        server_handle.abort();
    }

    #[test]
    fn connect_timeout_is_always_clamped_between_one_and_five_seconds() {
        // plan/06 §3.4: 전체 제한이 몇 초든 연결 단계는 최대 5초, 최소 1초.
        assert_eq!(a2a_connect_timeout(0), Duration::from_secs(1));
        assert_eq!(a2a_connect_timeout(3), Duration::from_secs(3));
        assert_eq!(a2a_connect_timeout(60), Duration::from_secs(5));
        assert_eq!(a2a_connect_timeout(600), Duration::from_secs(5));
    }

    #[tokio::test]
    async fn discovering_a_blackhole_host_fails_within_the_connect_timeout_not_the_full_timeout() {
        // plan/06 §3.4/§4-2: 라우팅되지 않는 TEST-NET-1 주소(192.0.2.1). 전엔 `connect_timeout` 이
        // 없어 전체 제한(여기선 60초) 동안 연결만 기다렸다. 네트워크에 따라 즉시 "unreachable" 로
        // 끝날 수도 있다 — 어느 쪽이든 5초 연결 제한 + 여유 안에 실패로 돌아와야 한다.
        let started = Instant::now();
        let res = A2aClient::discover_agent_card("http://192.0.2.1:9", None, 60).await;
        assert!(!res.ok, "{}", res.message);
        assert!(started.elapsed() < Duration::from_secs(9), "took {:?}: {}", started.elapsed(), res.message);
    }

    #[tokio::test]
    async fn real_loopback_server_rejects_a_cross_origin_browser_request_but_still_serves_a_normal_client() {
        // BUG-112: 실제로 떠 있는 로컬 A2A 서버에 (1) 공격자 페이지가 보냈을 법한 요청(Origin: 다른 출처,
        // 인증 헤더 없음)을 보내면 403 으로 막히고, (2) Origin 헤더가 없는 보통의 A2A 클라이언트는 그대로
        // 처리된다는 것을 실제 TCP 연결로 확인한다(순수 함수 단위 시험이 아니라 서버 자체로).
        let store = A2aTaskStore::new();
        let def_card = Arc::new(Mutex::new(AgentCard::default()));
        let cards = Arc::new(Mutex::new(HashMap::new()));
        let handler: A2aMessageHandler = Arc::new(move |_aid, req| {
            Box::pin(async move { Ok(SendMessageResponse::from_task(A2aTaskStore::new().create_task(None, None, req.message, None))) })
        });
        let (addr, server_handle) = A2aHttpServer::bind("127.0.0.1:0", cards, def_card, store, handler, Arc::new(Mutex::new(None))).await.unwrap();

        let raw_request = |extra_headers: &str| {
            format!(
                "GET /.well-known/agent-card.json HTTP/1.1\r\nHost: {addr}\r\n{extra_headers}Connection: close\r\n\r\n"
            )
        };
        let send_and_read_status = |req: String| async move {
            let mut stream = TcpStream::connect(addr).await.unwrap();
            stream.write_all(req.as_bytes()).await.unwrap();
            let mut buf = Vec::new();
            stream.read_to_end(&mut buf).await.unwrap();
            String::from_utf8_lossy(&buf).lines().next().unwrap_or("").to_string()
        };

        let blocked = send_and_read_status(raw_request("Origin: http://attacker.example\r\n")).await;
        assert!(blocked.contains("403"), "{blocked}");

        let allowed = send_and_read_status(raw_request("")).await;
        assert!(allowed.contains("200"), "{allowed}");

        server_handle.abort();
    }

    #[tokio::test]
    async fn real_loopback_server_with_a_required_token_blocks_non_browser_callers_without_it() {
        // BUG-112: Origin 검사는 브라우저만 막는다 — 같은 PC의 다른 "프로그램"(Origin 헤더 없음)은
        // 토큰을 요구해야 막힌다. discovery 는 토큰 없이도 통과해야 한다(A2A 스펙상 공개).
        let store = A2aTaskStore::new();
        let def_card = Arc::new(Mutex::new(AgentCard::default()));
        let cards = Arc::new(Mutex::new(HashMap::new()));
        let handler: A2aMessageHandler = Arc::new(move |_aid, req| {
            Box::pin(async move { Ok(SendMessageResponse::from_task(A2aTaskStore::new().create_task(None, None, req.message, None))) })
        });
        let token = Arc::new(Mutex::new(Some("s3cr3t".to_string())));
        let (addr, server_handle) = A2aHttpServer::bind("127.0.0.1:0", cards, def_card, store, handler, token.clone()).await.unwrap();

        let send = |req: String| async move {
            let mut stream = TcpStream::connect(addr).await.unwrap();
            stream.write_all(req.as_bytes()).await.unwrap();
            let mut buf = Vec::new();
            stream.read_to_end(&mut buf).await.unwrap();
            String::from_utf8_lossy(&buf).lines().next().unwrap_or("").to_string()
        };

        let no_header = send(format!("GET /tasks HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n")).await;
        assert!(no_header.contains("401"), "{no_header}");

        let wrong_token = send(format!("GET /tasks HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer nope\r\nConnection: close\r\n\r\n")).await;
        assert!(wrong_token.contains("401"), "{wrong_token}");

        let right_token = send(format!("GET /tasks HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer s3cr3t\r\nConnection: close\r\n\r\n")).await;
        assert!(right_token.contains("200"), "{right_token}");

        let discovery_without_token = send(format!("GET {WELL_KNOWN_AGENT_CARD_PATH} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n")).await;
        assert!(discovery_without_token.contains("200"), "discovery must stay public: {discovery_without_token}");

        // 재시작 없이 꺼질 수 있어야 한다(데스크톱이 사용자가 체크박스를 끌 때 쓰는 경로).
        *token.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let now_allowed = send(format!("GET /tasks HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n")).await;
        assert!(now_allowed.contains("200"), "{now_allowed}");

        server_handle.abort();
    }

    #[test]
    fn decode_chunked_body_decodes_chunks_and_rejects_malformed() {
        let raw = b"5\r\nhello\r\n1\r\n \r\n5\r\nworld\r\n0\r\n\r\n";
        assert_eq!(decode_chunked_body(raw).unwrap().unwrap(), b"hello world");
        assert!(decode_chunked_body(b"5\r\nhel").unwrap().is_none());
        assert!(decode_chunked_body(b"ZZZ\r\nbad\r\n0\r\n\r\n").is_err());
    }

    #[tokio::test]
    async fn sec_m01_and_rel_h07_host_rebinding_413_and_agent_scoped_rest_routes() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpStream;

        let store = A2aTaskStore::new();
        let created = store.create_task(Some("t-rest-1"), None, Message::user_text("hi", None), None);
        let def_card = Arc::new(Mutex::new(AgentCard::default()));
        let cards = Arc::new(Mutex::new(HashMap::new()));
        let handler: A2aMessageHandler = Arc::new(move |_aid, req| {
            Box::pin(async move { Ok(SendMessageResponse::from_task(A2aTaskStore::new().create_task(None, None, req.message, None))) })
        });
        let (addr, server_handle) = A2aHttpServer::bind(
            "127.0.0.1:0",
            cards,
            def_card,
            store.clone(),
            handler,
            Arc::new(Mutex::new(None)),
        )
        .await
        .unwrap();

        let send = |req: String| async move {
            let mut stream = TcpStream::connect(addr).await.unwrap();
            stream.write_all(req.as_bytes()).await.unwrap();
            let mut buf = Vec::new();
            stream.read_to_end(&mut buf).await.unwrap();
            String::from_utf8_lossy(&buf).to_string()
        };

        // SEC-M01: DNS rebinding Host 차단 (403)
        let rebind = send("GET /tasks HTTP/1.1\r\nHost: evil.rebind.example:18790\r\nConnection: close\r\n\r\n".to_string()).await;
        assert!(rebind.starts_with("HTTP/1.1 403"), "DNS rebinding Host must be blocked: {rebind}");

        // REL-M03: 초과 Content-Length 즉시 413 거절
        let huge = send(format!("POST /message:send HTTP/1.1\r\nHost: {addr}\r\nContent-Length: 99999999\r\nConnection: close\r\n\r\n")).await;
        assert!(huge.starts_with("HTTP/1.1 413"), "oversized Content-Length must return 413: {huge}");

        // REL-H07: /agents/{aid}/tasks/{tid} GET 및 :cancel POST 지원
        let got = send(format!("GET /agents/reviewer/tasks/{} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n", created.id)).await;
        assert!(got.starts_with("HTTP/1.1 200") && got.contains("t-rest-1"), "agent-scoped GET failed: {got}");
        let canceled = send(format!("POST /agents/reviewer/tasks/{}:cancel HTTP/1.1\r\nHost: {addr}\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}", created.id)).await;
        assert!(canceled.starts_with("HTTP/1.1 200") && canceled.contains("TASK_STATE_CANCELED"), "agent-scoped cancel failed: {canceled}");

        // REL-M03: 이미 취소된 태스크는 update_status(Completed) 로 덮어쓰지 않는다.
        let after = store.update_status(&created.id, TaskState::Completed, Some("late")).unwrap();
        assert_eq!(after.status.state, TaskState::Canceled);

        server_handle.abort();
    }

    // ───────────── plan/17 묶음 A·B ─────────────

    /// 원시 HTTP 요청 한 번을 보내고 응답 전체를 문자열로 돌려준다(`wait` 안에 안 끝나면 `"TIMEOUT"`).
    async fn raw_http(addr: SocketAddr, req: String, wait: Duration) -> String {
        let work = async {
            let mut stream = TcpStream::connect(addr).await.map_err(|e| e.to_string())?;
            stream.write_all(req.as_bytes()).await.map_err(|e| e.to_string())?;
            let mut buf = Vec::new();
            let _ = stream.read_to_end(&mut buf).await;
            Ok::<String, String>(String::from_utf8_lossy(&buf).to_string())
        };
        match tokio::time::timeout(wait, work).await {
            Ok(Ok(s)) => s,
            Ok(Err(e)) => format!("ERR {e}"),
            Err(_) => "TIMEOUT".to_string(),
        }
    }

    fn rpc_post(path: &str, extra: &str, body: &str) -> String {
        format!(
            "POST {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n{extra}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    const MSG_BODY: &str = r#"{"message":{"messageId":"m","role":"ROLE_USER","parts":[{"text":"x"}]}}"#;

    /// M-2 · M-3(plan/17): 느린 핸들러가 한도까지 묶여도 Agent Card·상태 조회는 계속 받고, 한도를 넘는 `message:send` 는 503,
    /// 핸들러가 끝나지 않으면 시간 제한(504)으로 풀린다. (제한 시간을 바꿔 두는 시험이라 한 시험 안에서 차례로 확인한다.)
    #[tokio::test]
    async fn m2_hung_handlers_never_block_discovery_and_the_handler_limit_answers_503_then_504() {
        TEST_HANDLER_TIMEOUT_MS.set(2500);
        let entered = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let entered_h = entered.clone();
        let handler: A2aMessageHandler = Arc::new(move |_a, _r| {
            let e = entered_h.clone();
            Box::pin(async move {
                e.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                tokio::time::sleep(Duration::from_secs(3600)).await;
                Err("never".to_string())
            })
        });
        let card = Arc::new(Mutex::new(AgentCard { name: "n".into(), ..Default::default() }));
        let (addr, server) = A2aHttpServer::bind(
            "127.0.0.1:0",
            Arc::new(Mutex::new(HashMap::new())),
            card,
            A2aTaskStore::new(),
            handler,
            Arc::new(Mutex::new(None)),
        )
        .await
        .unwrap();

        for _ in 0..MAX_HANDLERS {
            let req = rpc_post("/message:send", "", MSG_BODY);
            tokio::spawn(async move { raw_http(addr, req, Duration::from_secs(20)).await });
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        while entered.load(std::sync::atomic::Ordering::SeqCst) < MAX_HANDLERS && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(entered.load(std::sync::atomic::Ordering::SeqCst), MAX_HANDLERS, "all handler slots are held");

        // 핸들러가 전부 묶였어도 발견·조회는 즉시 처리된다.
        let started = Instant::now();
        let discovery = raw_http(addr, "GET /.well-known/agent-card.json HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n".into(), Duration::from_secs(2)).await;
        assert!(discovery.starts_with("HTTP/1.1 200"), "{discovery}");
        assert!(started.elapsed() < Duration::from_secs(1), "discovery waited {:?}", started.elapsed());
        let listing = raw_http(addr, "GET /tasks HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n".into(), Duration::from_secs(2)).await;
        assert!(listing.starts_with("HTTP/1.1 200"), "{listing}");

        // 한도를 넘는 보내기는 기다리지 않고 바로 503.
        let over = raw_http(addr, rpc_post("/message:send", "", MSG_BODY), Duration::from_secs(2)).await;
        assert!(over.starts_with("HTTP/1.1 503"), "{over}");
        // JSON-RPC 도 같은 한도 — 오류 코드 -32009.
        let over_rpc = raw_http(
            addr,
            rpc_post("/", "", r#"{"jsonrpc":"2.0","id":1,"method":"message/send","params":{"message":{"messageId":"m","role":"ROLE_USER","parts":[{"text":"x"}]}}}"#),
            Duration::from_secs(2),
        )
        .await;
        assert!(over_rpc.contains("-32009"), "{over_rpc}");

        // 시간 제한이 지나면 자리가 풀리고, 그 뒤 요청은 (다시 느려서) 504 로 끝난다.
        tokio::time::sleep(Duration::from_millis(2800)).await;
        let late = raw_http(addr, rpc_post("/message:send", "", MSG_BODY), Duration::from_secs(8)).await;
        assert!(late.starts_with("HTTP/1.1 504"), "{late}");

        TEST_HANDLER_TIMEOUT_MS.set(0);
        server.abort();
    }

    /// M-12: 스킴 이름은 대소문자를 가리지 않고, `id` 없는 JSON-RPC 요청은 204, 깨진 JSON 은 200 + -32700.
    #[tokio::test]
    async fn m12_bearer_scheme_is_case_insensitive_notifications_get_204_and_parse_errors_are_json_rpc() {
        let handler: A2aMessageHandler = Arc::new(|_a, _r| Box::pin(async { Err("unused".to_string()) }));
        let (addr, server) = A2aHttpServer::bind(
            "127.0.0.1:0",
            Arc::new(Mutex::new(HashMap::new())),
            Arc::new(Mutex::new(AgentCard::default())),
            A2aTaskStore::new(),
            handler,
            Arc::new(Mutex::new(Some("s3cr3t".to_string()))),
        )
        .await
        .unwrap();
        let list = r#"{"jsonrpc":"2.0","id":1,"method":"tasks/list","params":{}}"#;
        for scheme in ["Bearer", "bearer", "BEARER"] {
            let r = raw_http(addr, rpc_post("/", &format!("Authorization: {scheme} s3cr3t\r\n"), list), Duration::from_secs(3)).await;
            assert!(r.starts_with("HTTP/1.1 200"), "{scheme}: {r}");
        }
        let wrong = raw_http(addr, rpc_post("/", "Authorization: bearer nope\r\n", list), Duration::from_secs(3)).await;
        assert!(wrong.starts_with("HTTP/1.1 401"), "{wrong}");
        let basic = raw_http(addr, rpc_post("/", "Authorization: Basic s3cr3t\r\n", list), Duration::from_secs(3)).await;
        assert!(basic.starts_with("HTTP/1.1 401"), "{basic}");

        let auth = "Authorization: Bearer s3cr3t\r\n";
        let note = raw_http(addr, rpc_post("/", auth, r#"{"jsonrpc":"2.0","method":"tasks/list","params":{}}"#), Duration::from_secs(3)).await;
        assert!(note.starts_with("HTTP/1.1 204"), "{note}");
        let broken = raw_http(addr, rpc_post("/", auth, "{not json"), Duration::from_secs(3)).await;
        assert!(broken.starts_with("HTTP/1.1 200") && broken.contains("-32700"), "{broken}");
        let invalid = raw_http(addr, rpc_post("/", auth, r#"{"jsonrpc":"2.0","id":7,"params":{}}"#), Duration::from_secs(3)).await;
        assert!(invalid.contains("-32600") && invalid.contains("\"id\":7"), "{invalid}");
        // plan/36 N-15: 해석할 수 없는 필터는 버리지 않고 -32602, `params` 가 없으면 전체 목록.
        let bad = raw_http(addr, rpc_post("/", auth, r#"{"jsonrpc":"2.0","id":8,"method":"tasks/list","params":{"pageSize":"many"}}"#), Duration::from_secs(3)).await;
        assert!(bad.contains("-32602"), "{bad}");
        let bare = raw_http(addr, rpc_post("/", auth, r#"{"jsonrpc":"2.0","id":9,"method":"tasks/list"}"#), Duration::from_secs(3)).await;
        assert!(bare.contains("\"result\""), "{bare}");
        // plan/36 N-14: `/agents/{id}` 아래의 모르는 경로는 JSON-RPC 가 아니라 404, `/agents/{id}` 자체는 그대로.
        for path in ["/agents/x/message:stream", "/agents/x/tasks", "/agents/"] {
            let r = raw_http(addr, rpc_post(path, auth, list), Duration::from_secs(3)).await;
            assert!(r.starts_with("HTTP/1.1 404"), "{path}: {r}");
        }
        for path in ["/agents/x", "/agents/x/"] {
            let r = raw_http(addr, rpc_post(path, auth, list), Duration::from_secs(3)).await;
            assert!(r.starts_with("HTTP/1.1 200") && r.contains("\"result\""), "{path}: {r}");
        }
        server.abort();
    }

    /// plan/36 N-16: 로컬 카드는 `127.0.0.1` 을 광고한다 — `localhost` 로 적은 끝점과 같은 곳이다(포트·다른 호스트는 다르다).
    #[test]
    fn localhost_and_the_loopback_address_are_one_origin() {
        assert!(same_origin("http://localhost:9/x.json", "http://127.0.0.1:9/agents/a"));
        assert!(!same_origin("http://localhost:9/x", "http://127.0.0.1:10/x"));
        assert!(!same_origin("http://localhost:9/x", "http://192.168.0.2:9/x"));
    }

    /// M-1: 호출 깊이 — 핸들러 안에서는 깊이가 이어지고(클라이언트가 +1 을 실어 보낸다), 한도를 넘는 요청은 508 / -32010.
    #[tokio::test]
    async fn m1_nested_calls_carry_a_hop_count_and_beyond_the_limit_are_refused() {
        let seen = Arc::new(Mutex::new(Vec::<u32>::new()));
        let seen_h = seen.clone();
        let handler: A2aMessageHandler = Arc::new(move |_a, req| {
            let seen = seen_h.clone();
            Box::pin(async move {
                seen.lock().unwrap().push(outgoing_hops());
                Ok(SendMessageResponse::from_message(Message::agent_text("ok", None, req.message.context_id.clone())))
            })
        });
        let (addr, server) = A2aHttpServer::bind(
            "127.0.0.1:0",
            Arc::new(Mutex::new(HashMap::new())),
            Arc::new(Mutex::new(AgentCard::default())),
            A2aTaskStore::new(),
            handler,
            Arc::new(Mutex::new(None)),
        )
        .await
        .unwrap();
        // 헤더가 없으면 깊이 0 — 핸들러 안의 다음 호출은 1.
        let plain = raw_http(addr, rpc_post("/message:send", "", MSG_BODY), Duration::from_secs(3)).await;
        assert!(plain.starts_with("HTTP/1.1 200"), "{plain}");
        let at_limit = raw_http(addr, rpc_post("/message:send", &format!("{A2A_HOPS_HEADER}: {MAX_A2A_HOPS}\r\n"), MSG_BODY), Duration::from_secs(3)).await;
        assert!(at_limit.starts_with("HTTP/1.1 200"), "{at_limit}");
        let over = raw_http(addr, rpc_post("/message:send", &format!("{A2A_HOPS_HEADER}: {}\r\n", MAX_A2A_HOPS + 1), MSG_BODY), Duration::from_secs(3)).await;
        assert!(over.starts_with("HTTP/1.1 508"), "{over}");
        let over_rpc = raw_http(
            addr,
            rpc_post("/", &format!("{A2A_HOPS_HEADER}: 9\r\n"), r#"{"jsonrpc":"2.0","id":1,"method":"SendMessage","params":{"message":{"messageId":"m","role":"ROLE_USER","parts":[{"text":"x"}]}}}"#),
            Duration::from_secs(3),
        )
        .await;
        assert!(over_rpc.contains("-32010"), "{over_rpc}");
        assert_eq!(*seen.lock().unwrap(), vec![1, MAX_A2A_HOPS + 1], "the handler ran only for the two allowed requests");
        server.abort();
    }

    /// M-7: `cancel_task` 가 등록된 취소 알림을 켜고, 작업이 끝나면 알림이 정리된다.
    #[tokio::test]
    async fn m7_cancel_task_flips_the_registered_receiver_and_finishing_drops_it() {
        let store = A2aTaskStore::new();
        let t = store.create_task(Some("t1"), None, Message::user_text("x", None), None);
        let rx = store.register_cancel(&t.id);
        assert!(!*rx.borrow());
        store.cancel_task(&t.id).unwrap();
        assert!(*rx.borrow(), "canceling the task must reach whoever runs it");

        let t2 = store.create_task(Some("t2"), None, Message::user_text("x", None), None);
        let mut rx2 = store.register_cancel(&t2.id);
        store.update_status(&t2.id, TaskState::Completed, Some("done"));
        assert!(rx2.changed().await.is_err(), "a finished task's receiver is closed, not canceled");
        assert!(!*rx2.borrow());
        // 없는 작업의 알림은 켜지지 않는다.
        assert!(!*store.register_cancel("nope").borrow());
    }

    /// M-14: 여러 스레드가 동시에 써도 모든 줄이 온전한 JSON 이다.
    #[test]
    fn m14_a2a_log_lines_written_concurrently_stay_whole() {
        let dir = std::env::temp_dir().join(format!("connect-a2a-log-conc-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a2a-tasks.jsonl");
        let mut joins = Vec::new();
        for t in 0..8 {
            let f = file.clone();
            joins.push(std::thread::spawn(move || {
                for i in 0..60 {
                    append_a2a_task_log_to(
                        &f,
                        &A2aTaskLogEntry { task_id: format!("t{t}-{i}"), summary: "가나다".repeat(40), ..Default::default() },
                    )
                    .unwrap();
                }
            }));
        }
        for j in joins {
            j.join().unwrap();
        }
        let raw = std::fs::read_to_string(&file).unwrap();
        let lines: Vec<&str> = raw.lines().collect();
        assert_eq!(lines.len(), 8 * 60);
        assert!(lines.iter().all(|l| serde_json::from_str::<A2aTaskLogEntry>(l).is_ok()), "a line was torn");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ───────────── plan/17 묶음 D ─────────────

    #[test]
    fn m15_path_segments_are_percent_encoded_and_send_errors_are_classified() {
        assert_eq!(encode_path_segment("abc-DEF_1.2~x"), "abc-DEF_1.2~x");
        assert_eq!(encode_path_segment("a/b?c#d e"), "a%2Fb%3Fc%23d%20e");
        assert_eq!(encode_path_segment("../x"), "..%2Fx");
        assert!(is_retryable_send_error(&format!("{CONNECT_MARK}A2A JSON-RPC send failed: error sending request for url (http://x)")));
        assert!(is_retryable_send_error(&format!("{BUSY_MARK}A2A JSON-RPC error: {A2A_BUSY_MESSAGE}")));
        assert!(!is_retryable_send_error("A2A JSON-RPC send failed: error sending request for url (http://x)"), "it broke after it was sent");
        assert!(is_retryable_send_error("HTTP 503: busy"));
        assert!(is_retryable_send_error("HTTP 429: slow down"));
        for code in [500, 502, 504] {
            let e = format!("HTTP {code}: it may have run");
            assert_eq!((is_retryable_send_error(&e), may_still_be_running(&e)), (false, code != 500), "{e}");
        }
        assert!(!is_retryable_send_error("HTTP 401: nope"));
        assert!(!is_retryable_send_error("HTTP 400: bad"));
        assert!(!is_retryable_send_error(&format!("{TIMEOUT_MARK}A2A JSON-RPC send failed: timed out")));
        assert!(!is_retryable_send_error("A2A JSON-RPC parse error: eof"));
        assert!(!is_retryable_send_error("Task decode failed: x"));
    }

    /// M-15: 거대한 Agent Card 응답은 메모리를 채우지 않고 실패로 돌아온다.
    #[tokio::test]
    async fn m15_an_oversized_agent_card_is_refused_not_buffered() {
        let huge = AgentCard { name: "big".into(), description: "x".repeat(MAX_CARD_BYTES + 4096), ..Default::default() };
        let handler: A2aMessageHandler = Arc::new(|_a, _r| Box::pin(async { Err("unused".to_string()) }));
        let (addr, server) = A2aHttpServer::bind(
            "127.0.0.1:0",
            Arc::new(Mutex::new(HashMap::new())),
            Arc::new(Mutex::new(huge)),
            A2aTaskStore::new(),
            handler,
            Arc::new(Mutex::new(None)),
        )
        .await
        .unwrap();
        let res = A2aClient::discover_agent_card(&format!("http://{addr}"), None, 10).await;
        assert!(!res.ok, "an oversized card must not be accepted");
        assert!(res.message.contains("too large") || res.message.contains("exceeded"), "{}", res.message);
        server.abort();
    }

    // ───────────── plan/17 묶음 E ─────────────

    #[test]
    fn e1_task_state_accepts_v03_lowercase_and_hyphenated_names() {
        for (raw, want) in [
            ("completed", TaskState::Completed),
            ("working", TaskState::Working),
            ("submitted", TaskState::Submitted),
            ("failed", TaskState::Failed),
            ("canceled", TaskState::Canceled),
            ("cancelled", TaskState::Canceled),
            ("rejected", TaskState::Rejected),
            ("input-required", TaskState::InputRequired),
            ("auth-required", TaskState::AuthRequired),
            ("unknown", TaskState::Unspecified),
            ("TASK_STATE_COMPLETED", TaskState::Completed),
        ] {
            let got: TaskState = serde_json::from_str(&format!("\"{raw}\"")).unwrap();
            assert_eq!(got, want, "{raw}");
        }
        // 응답 전체도 읽힌다(kind 필드는 무시).
        let v: Value = serde_json::from_str(
            r#"{"kind":"task","id":"t","contextId":"c","status":{"state":"completed","message":{"kind":"message","messageId":"m","role":"agent","parts":[{"kind":"text","text":"hi"}]}}}"#,
        )
        .unwrap();
        let r = parse_send_message_response(&v).unwrap();
        assert_eq!(r.task_state(), TaskState::Completed);
        assert_eq!(r.extract_output_text(), "hi");
    }

    #[test]
    fn e2_dialect_follows_the_card_version_and_only_same_origin_urls_are_adopted() {
        assert_eq!(Dialect::from_version("0.3.0"), Dialect::V03);
        assert_eq!(Dialect::from_version("0.2"), Dialect::V03);
        assert_eq!(Dialect::from_version("1.0"), Dialect::V10);
        assert_eq!(Dialect::from_version("v1.2.3"), Dialect::V10);
        assert_eq!(Dialect::from_version(""), Dialect::Legacy);
        assert_eq!(Dialect::from_version("latest"), Dialect::Legacy);
        assert_eq!(Dialect::V10.send_method(), "SendMessage");
        assert_eq!(Dialect::V03.send_method(), "message/send");
        assert_eq!(Dialect::Legacy.get_method(), "tasks/get");

        let card = |url: &str, ver: &str| AgentCard {
            name: "x".into(),
            supported_interfaces: vec![AgentInterface {
                url: url.into(),
                protocol_binding: "JSONRPC".into(),
                tenant: None,
                protocol_version: ver.into(),
            }],
            ..Default::default()
        };
        // 끝점이 서버 주소이면 주소는 그대로 두고 방언만 정한다.
        let n = negotiate_from_card(&card("http://h:1/rpc", "0.3.0"), "JSONRPC", "http://h:1");
        assert_eq!(n, Negotiated { dialect: Dialect::V03, url: None });
        // 끝점이 카드 주소이면 같은 출처의 인터페이스 주소를 쓴다.
        let n = negotiate_from_card(&card("http://h:1/rpc", "1.0"), "JSONRPC", "http://h:1/.well-known/agent-card.json");
        assert_eq!(n, Negotiated { dialect: Dialect::V10, url: Some("http://h:1/rpc".into()) });
        // 다른 출처(호스트·포트)의 주소는 따르지 않는다 — 카드가 Bearer 를 다른 곳으로 보내게 하지 못한다.
        let n = negotiate_from_card(&card("http://evil:1/rpc", "1.0"), "JSONRPC", "http://h:1/.well-known/agent-card.json");
        assert_eq!(n.url, None);
        let n = negotiate_from_card(&card("http://h:2/rpc", "1.0"), "JSONRPC", "http://h:1/a.json");
        assert_eq!(n.url, None);
        // 인터페이스가 없으면 예전 동작.
        assert_eq!(negotiate_from_card(&AgentCard::default(), "JSONRPC", "http://h:1"), Negotiated::legacy());
    }

    #[test]
    fn e2_v03_params_use_lowercase_roles_kinds_and_blocking() {
        let req = SendMessageRequest {
            tenant: Some("t".into()),
            message: Message {
                message_id: "m1".into(),
                role: Role::User,
                parts: vec![Part::text("hello"), Part::data(json!({"k": 1}))],
                ..Default::default()
            },
            configuration: Some(SendMessageConfiguration {
                accepted_output_modes: vec!["text/plain".into()],
                history_length: None,
                return_immediately: Some(false),
            }),
            metadata: None,
        };
        let v = to_v03_params(&req);
        assert_eq!(v["message"]["role"], "user");
        assert_eq!(v["message"]["kind"], "message");
        assert_eq!(v["message"]["parts"][0]["kind"], "text");
        assert_eq!(v["message"]["parts"][1]["kind"], "data");
        assert!(v["message"]["parts"][0].get("mediaType").is_none());
        assert_eq!(v["configuration"]["blocking"], true);
        assert!(v["configuration"].get("returnImmediately").is_none());
        assert!(v.get("tenant").is_none());
        // 기본(Legacy/V10) 본문은 그대로 v1 모양.
        let plain = serde_json::to_value(&req).unwrap();
        assert_eq!(plain["message"]["role"], "ROLE_USER");
    }

    #[test]
    fn e2_a_v03_card_takes_its_protocol_version_from_protocolversion_not_the_agent_version() {
        let raw = json!({"name":"old","url":"http://h:1/rpc","protocolVersion":"0.3.0","version":"2.1.0"});
        let card = parse_agent_card_flexible(&raw, "http://h:1").unwrap();
        assert_eq!(card.supported_interfaces[0].protocol_version, "0.3.0");
        let raw = json!({"name":"older","url":"http://h:1/rpc","version":"1.9.9"});
        let card = parse_agent_card_flexible(&raw, "http://h:1").unwrap();
        assert_eq!(Dialect::from_version(&card.supported_interfaces[0].protocol_version), Dialect::V03);
    }

    #[test]
    fn g1_tasks_list_pages_through_page_token() {
        let store = A2aTaskStore::new();
        for i in 0..7 {
            let _ = store.create_task(None, Some(&format!("ctx{i}")), Message::user_text(format!("m{i}"), None), None);
        }
        let first = store.list_tasks(&ListTasksRequest { page_size: Some(3), ..Default::default() });
        assert_eq!(first.tasks.len(), 3);
        assert_eq!(first.total_size, 7);
        assert_eq!(first.next_page_token, "3");
        let second = store.list_tasks(&ListTasksRequest {
            page_size: Some(3),
            page_token: Some(first.next_page_token.clone()),
            ..Default::default()
        });
        assert_eq!(second.tasks.len(), 3);
        assert_eq!(second.next_page_token, "6");
        let third = store.list_tasks(&ListTasksRequest {
            page_size: Some(3),
            page_token: Some(second.next_page_token.clone()),
            ..Default::default()
        });
        assert_eq!(third.tasks.len(), 1);
        assert!(third.next_page_token.is_empty(), "the last page has no next token");
        let ids: std::collections::HashSet<String> =
            first.tasks.iter().chain(&second.tasks).chain(&third.tasks).map(|t| t.id.clone()).collect();
        assert_eq!(ids.len(), 7, "no task repeated or skipped");
        // 이상한 토큰은 첫 쪽.
        let bad = store.list_tasks(&ListTasksRequest { page_size: Some(3), page_token: Some("zz".into()), ..Default::default() });
        assert_eq!(bad.tasks.len(), 3);
        assert_eq!(bad.next_page_token, "3");
    }

    #[test]
    fn f09_decode_path_segment_preserves_affixes_and_percent_encodes() {
        assert_eq!(decode_path_segment("agent%20one"), "agent one");
        assert_eq!(decode_path_segment("tasks-123"), "tasks-123");
        assert_eq!(
            "/agents/agent%20one/tasks/tasks-1:cancel"
                .strip_prefix("/agents/")
                .and_then(|r| r.split_once('/'))
                .and_then(|(a, t)| Some((decode_path_segment(a), decode_path_segment(t.strip_prefix("tasks/")?.strip_suffix(":cancel")?)))),
            Some(("agent one".to_string(), "tasks-1".to_string()))
        );
    }

    // ───────────── plan/33 (Z-04 · Z-05) ─────────────

    /// Z-04: `/agents/{id}/…` 경로는 그 에이전트의 작업만 보여 주고 취소하게 한다. 표식 없는 작업과 에이전트 없는 경로는 예전 그대로.
    #[tokio::test]
    async fn z04_agent_scoped_task_routes_only_see_that_agents_tasks() {
        let store = A2aTaskStore::new();
        let mk = |id: &str, owner: Option<&str>| {
            store.create_task(Some(id), None, Message::user_text("x", None), owner.map(|o| json!({ "agentId": o })));
        };
        mk("tid-a", Some("a"));
        mk("tid-b", Some("b"));
        mk("tid-none", None);
        let handler: A2aMessageHandler = Arc::new(|_a, _r| Box::pin(async { Err("unused".to_string()) }));
        let card = Arc::new(Mutex::new(AgentCard { name: "n".into(), ..Default::default() }));
        let (addr, server) = A2aHttpServer::bind("127.0.0.1:0", Arc::new(Mutex::new(HashMap::new())), card, store.clone(), handler, Arc::new(Mutex::new(None)))
            .await
            .unwrap();
        let get = |path: &str| format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
        let w = Duration::from_secs(5);

        let list_a = raw_http(addr, get("/agents/a/tasks"), w).await;
        assert!(list_a.starts_with("HTTP/1.1 200") && list_a.contains("tid-a") && list_a.contains("tid-none") && !list_a.contains("tid-b"), "{list_a}");
        assert!(list_a.contains("\"totalSize\":2"), "the count must follow the scope: {list_a}");
        let other = raw_http(addr, get("/agents/a/tasks/tid-b"), w).await;
        assert!(other.starts_with("HTTP/1.1 404"), "{other}");
        assert!(raw_http(addr, get("/agents/b/tasks/tid-b"), w).await.starts_with("HTTP/1.1 200"));
        assert!(raw_http(addr, get("/agents/A/tasks/tid-a"), w).await.starts_with("HTTP/1.1 200"), "agent ids compare without case");
        assert!(raw_http(addr, get("/tasks/tid-b"), w).await.starts_with("HTTP/1.1 200"), "the unscoped route stays as it was");
        assert!(raw_http(addr, get("/agents/a/tasks/tid-none"), w).await.starts_with("HTTP/1.1 200"), "tasks without an owner stay visible");

        let cancel_wrong = raw_http(addr, rpc_post("/agents/a/tasks/tid-b:cancel", "", ""), w).await;
        assert!(cancel_wrong.starts_with("HTTP/1.1 404"), "{cancel_wrong}");
        assert!(!store.get_task("tid-b", None).unwrap().status.state.is_terminal(), "the other agent's task must not be canceled");
        assert!(raw_http(addr, rpc_post("/agents/b/tasks/tid-b:cancel", "", ""), w).await.starts_with("HTTP/1.1 200"));

        // JSON-RPC 도 같다.
        let rpc = |path: &str, method: &str, params: &str| {
            rpc_post(path, "", &format!(r#"{{"jsonrpc":"2.0","id":1,"method":"{method}","params":{params}}}"#))
        };
        let wrong = raw_http(addr, rpc("/agents/a", "tasks/get", r#"{"id":"tid-a2"}"#), w).await;
        assert!(wrong.contains("-32001"), "an unknown task is still not found: {wrong}");
        let blocked = raw_http(addr, rpc("/agents/b", "tasks/get", r#"{"id":"tid-a"}"#), w).await;
        assert!(blocked.contains("-32001") && !blocked.contains("\"status\""), "{blocked}");
        assert!(raw_http(addr, rpc("/", "tasks/get", r#"{"id":"tid-a"}"#), w).await.contains("TASK_STATE_SUBMITTED"));
        let list = raw_http(addr, rpc("/agents/b", "tasks/list", "{}"), w).await;
        assert!(list.contains("tid-b") && list.contains("tid-none") && !list.contains("tid-a\""), "{list}");
        let cancel = raw_http(addr, rpc("/agents/b", "tasks/cancel", r#"{"id":"tid-a"}"#), w).await;
        assert!(cancel.contains("-32001"), "{cancel}");
        assert!(!store.get_task("tid-a", None).unwrap().status.state.is_terminal());
        server.abort();
    }

    /// Z-05: 헤더 끝 표지(`\r\n\r\n`)가 읽기 경계에 걸쳐도 찾고, 끝 표지 없이 헤더가 상한을 넘으면 431 로 거절한다.
    #[tokio::test]
    async fn z05_split_header_terminator_is_found_and_oversized_headers_are_rejected() {
        let handler: A2aMessageHandler = Arc::new(|_a, _r| Box::pin(async { Err("unused".to_string()) }));
        let card = Arc::new(Mutex::new(AgentCard { name: "n".into(), ..Default::default() }));
        let (addr, server) = A2aHttpServer::bind("127.0.0.1:0", Arc::new(Mutex::new(HashMap::new())), card, A2aTaskStore::new(), handler, Arc::new(Mutex::new(None)))
            .await
            .unwrap();
        // 끝 표지를 세 조각으로 나눠 보낸다.
        let mut stream = TcpStream::connect(addr).await.unwrap();
        for part in ["GET /.well-known/agent-card.json HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r", "\n\r", "\n"] {
            stream.write_all(part.as_bytes()).await.unwrap();
            stream.flush().await.unwrap();
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
        let mut buf = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut buf)).await;
        assert!(String::from_utf8_lossy(&buf).starts_with("HTTP/1.1 200"), "{}", String::from_utf8_lossy(&buf));

        let huge = format!("GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Pad: {}", "a".repeat(MAX_HTTP_HEADER_BYTES + 100));
        let res = raw_http(addr, huge, Duration::from_secs(5)).await;
        assert!(res.starts_with("HTTP/1.1 431"), "{}", &res[..res.len().min(80)]);
        server.abort();
    }

    /// Z-05: 이어서 해석해도 결과가 한 번에 해석한 것과 같다(읽기 경계가 어디든).
    #[test]
    fn z05_resumable_chunk_decoder_matches_the_one_shot_decoder() {
        let raw = b"5\r\nhello\r\n6;ext=1\r\n world\r\n0\r\nTrailer: x\r\n\r\n";
        let one_shot = decode_chunked_body(raw).unwrap().unwrap();
        assert_eq!(one_shot, b"hello world");
        let mut progress = ChunkProgress::default();
        let mut got = None;
        for end in 1..=raw.len() {
            match decode_chunked_step(&raw[..end], &mut progress) {
                Ok(None) => assert!(end < raw.len(), "the complete input must decode"),
                Ok(Some(body)) => {
                    got = Some(body);
                    break;
                }
                Err(()) => panic!("valid input rejected at {end}"),
            }
        }
        assert_eq!(got.as_deref(), Some(&b"hello world"[..]));
        // 잘못된 청크는 이어서 해석해도 거절된다.
        let mut p = ChunkProgress::default();
        assert!(decode_chunked_step(b"zz\r\n", &mut p).is_err());
        let mut p = ChunkProgress::default();
        assert!(decode_chunked_step(b"3\r\nabcXX", &mut p).is_err());
    }

    #[test]
    fn z04_task_agent_matches_handles_missing_owner() {
        let mut t = A2aTaskStore::new().create_task(Some("t"), None, Message::user_text("x", None), None);
        assert!(task_agent_matches(&t, "anything"));
        t.metadata = Some(json!({ "agentId": "Reviewer" }));
        assert!(task_agent_matches(&t, "reviewer") && !task_agent_matches(&t, "other"));
        t.metadata = Some(json!({ "other": 1 }));
        assert!(task_agent_matches(&t, "x"));
    }

    // ───────────── plan/49 묶음 H ─────────────

    /// M-48: 없는 작업(과 다른 에이전트의 작업)을 취소하면 "없음"(404 · -32001), 끝난 작업이면 "취소할 수 없음"(409 · -32002).
    #[tokio::test]
    async fn m48_an_unknown_task_is_not_found_and_a_finished_one_is_not_cancelable() {
        let store = A2aTaskStore::new();
        for (id, owner) in [("done", "a"), ("live", "b")] {
            store.create_task(Some(id), None, Message::user_text("x", None), Some(json!({ "agentId": owner })));
        }
        store.update_status("done", TaskState::Completed, None);
        let handler: A2aMessageHandler = Arc::new(|_a, _r| Box::pin(async { Err("unused".to_string()) }));
        let (addr, server) =
            A2aHttpServer::bind("127.0.0.1:0", Default::default(), Default::default(), store.clone(), handler, Arc::new(Mutex::new(None))).await.unwrap();
        let w = Duration::from_secs(5);
        for (path, status) in [
            ("/tasks/nope:cancel", "404"),
            ("/agents/a/tasks/nope:cancel", "404"),
            ("/agents/a/tasks/live:cancel", "404"),
            ("/tasks/done:cancel", "409"),
            ("/agents/a/tasks/done:cancel", "409"),
        ] {
            let r = raw_http(addr, rpc_post(path, "", ""), w).await;
            assert!(r.starts_with(&format!("HTTP/1.1 {status}")), "{path}: {r}");
        }
        for (path, id, code) in [("/", "nope", "-32001"), ("/agents/a", "live", "-32001"), ("/", "done", "-32002"), ("/agents/a", "done", "-32002")] {
            let body = format!(r#"{{"jsonrpc":"2.0","id":1,"method":"CancelTask","params":{{"id":"{id}"}}}}"#);
            let r = raw_http(addr, rpc_post(path, "", &body), w).await;
            assert!(r.contains(code), "{path} {id}: {r}");
        }
        assert!(!store.get_task("live", None).unwrap().status.state.is_terminal(), "남의 작업은 건드리지 않는다");
        server.abort();
    }

    /// M-42 · M-50: 원격이 받지 못했거나(연결 실패) 바빠서 거절한 요청만 다시 보낸다 — 받은 뒤 끊긴 요청은 같은 일을 두 번 시킨다.
    #[tokio::test]
    async fn m42_m50_only_a_request_the_remote_never_ran_is_retryable() {
        let send = |url: String| async move {
            let req = SendMessageRequest { message: Message::user_text("x", None), ..Default::default() };
            A2aClient::send_message(&url, "JSONRPC", None, &req, 10).await.unwrap_err()
        };
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        let e = send(format!("http://{closed}")).await;
        assert!(is_retryable_send_error(&e), "연결하지 못한 요청은 다시 보낸다: {e}");

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let broken = listener.local_addr().unwrap();
        let hang_up = tokio::spawn(async move {
            while let Ok((mut st, _)) = listener.accept().await {
                let _ = st.read(&mut [0u8; 65536]).await;
            }
        });
        let e = send(format!("http://{broken}")).await;
        assert!(!is_retryable_send_error(&e), "보낸 뒤 끊긴 요청은 다시 보내지 않는다: {e}");
        hang_up.abort();

        for (reply, retry) in [(A2A_BUSY_MESSAGE, true), ("the agent failed", false)] {
            let handler: A2aMessageHandler = Arc::new(move |_a, _r| Box::pin(async move { Err(reply.to_string()) }));
            let (addr, server) =
                A2aHttpServer::bind("127.0.0.1:0", Default::default(), Default::default(), A2aTaskStore::new(), handler, Arc::new(Mutex::new(None))).await.unwrap();
            let e = send(format!("http://{addr}")).await;
            assert!(e.contains(reply), "{e}");
            assert_eq!(is_retryable_send_error(&e), retry, "{e}");
            server.abort();
        }
    }

    /// M-10: 호출자가 떠난 실행이 제때 멈추지 않으면 다음 호출자는 몇 초만 기다리고 바쁨을 받는다. 듣고 있는 호출자의 자리는 묻지도 않는다.
    #[tokio::test]
    async fn m10_a_run_that_does_not_stop_in_time_keeps_its_slot() {
        let store = A2aTaskStore::new();
        store.create_task(Some("old"), None, Message::user_text("x", None), None);
        let caller = CallerLink::default();
        let slot = store.take_external_slot("old", Some(caller.clone())).await.unwrap();
        let started = Instant::now();
        assert!(store.take_external_slot("new", None).await.is_none());
        assert!(started.elapsed() < Duration::from_millis(500) && !store.get_task("old", None).unwrap().status.state.is_terminal());

        caller.0.send_replace(CallerState::Closed);
        assert!(store.take_external_slot("new", None).await.is_none());
        let waited = started.elapsed();
        assert!(waited >= SLOT_HANDOVER_WAIT && waited < SLOT_HANDOVER_WAIT * 2, "{waited:?}");
        assert_eq!(store.get_task("old", None).unwrap().status.state, TaskState::Canceled);
        drop(slot);
        assert!(store.take_external_slot("new", None).await.is_some(), "놓은 자리는 바로 돌아온다");
    }

    /// 자리를 기다리는 사이 취소된 작업은 알림을 거는 순간부터 취소다 — 뒤늦게 돌지 않는다.
    #[test]
    fn m10_a_task_canceled_before_it_started_never_starts() {
        let store = A2aTaskStore::new();
        store.create_task(Some("t"), None, Message::user_text("x", None), None);
        assert!(!*store.register_cancel("t").borrow());
        store.cancel_task("t").unwrap();
        assert!(*store.register_cancel("t").borrow());
    }

    /// M-43: 원격의 실패 문구는 수 MB 일 수 있다 — 기록에는 앞 4,000자만 남긴다(글자 경계).
    #[test]
    fn m43_a_long_error_is_capped_in_the_task_log() {
        let dir = std::env::temp_dir().join(format!("connect-a2a-log-err-{}", uuid::Uuid::new_v4()));
        let file = dir.join("a2a-tasks.jsonl");
        for error in ["가나다".repeat(5000), "짧은 사유".to_string()] {
            append_a2a_task_log_to(&file, &A2aTaskLogEntry { error: Some(error), summary: "s".into(), ..Default::default() }).unwrap();
        }
        let logged = read_recent_a2a_tasks_from(&file, 5);
        assert_eq!(logged[0].error.as_deref(), Some("짧은 사유"));
        let long = logged[1].error.as_deref().unwrap();
        assert_eq!(long.chars().count(), 4000);
        assert!("가나다".repeat(5000).starts_with(long) && logged[1].summary == "s");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod background_hops_tests {
    use super::*;

    /// Y-04: `returnImmediately` 로 뒤에서 도는 작업도 호출한 쪽의 홉 깊이를 이어받는다 — `tokio::spawn` 만 쓰면 task-local 이
    /// 사라져 매 홉이 1 로 초기화되고 순환 차단(`MAX_A2A_HOPS`)이 뚫린다.
    #[tokio::test]
    async fn background_work_keeps_the_callers_hop_depth() {
        let seen = A2A_HOPS
            .scope(2, async {
                let bounded = bounded_in_current_hops(async { outgoing_hops() });
                tokio::spawn(bounded).await.unwrap()
            })
            .await;
        assert_eq!(seen, Some(3), "깊이 2 의 요청이 시작한 작업의 바깥 호출은 3 이어야 한다");
        // 요청 밖(깊이 없음)에서는 예전처럼 1.
        assert_eq!(tokio::spawn(bounded_in_current_hops(async { outgoing_hops() })).await.unwrap(), Some(1));
    }
}

#[cfg(test)]
mod plan35_tests {
    use super::*;

    #[test]
    fn rest_task_queries_cards_and_data_parts_are_read() {
        let req = list_request_from_target("/tasks?pageSize=2&pageToken=a%2Fb&contextId=c1&status=nonsense");
        assert_eq!((req.page_size, req.page_token.as_deref(), req.context_id.as_deref()), (Some(2), Some("a/b"), Some("c1")));
        assert_eq!(req.status, None, "an unreadable value drops only itself");
        assert_eq!(history_length_from_target("/tasks/t?historyLength=1"), Some(1));

        // 상대 경로는 끝점의 출처에 붙고, 다른 출처의 카드에는 토큰을 보내지 않는다.
        let (url, tok) = A2aClient::card_request("https://a.example/a2a", "/.well-known/agent-card.json", Some("t"));
        assert_eq!((url.as_str(), tok), ("https://a.example/.well-known/agent-card.json", Some("t")));
        let (_, tok) = A2aClient::card_request("https://a.example/a2a", "https://b.example/card", Some("t"));
        assert_eq!(tok, None);

        let task = Task { artifacts: vec![Artifact { parts: vec![Part::data(json!({ "ok": true }))], ..Default::default() }], ..Default::default() };
        assert_eq!(task.extract_output_text(), r#"{"ok":true}"#);
        assert!(!is_retryable_send_error("A2A JSON-RPC read error: operation timed out"), "the remote already has the request");
    }

    #[test]
    fn a_full_task_store_drops_finished_tasks_before_running_ones() {
        let store = A2aTaskStore::new();
        let user = || Message { role: Role::User, parts: vec![Part::text("x")], ..Default::default() };
        let running = store.create_task(None, None, user(), None).id;
        for _ in 0..600 {
            let done = store.create_task(None, None, user(), None).id;
            store.update_status(&done, TaskState::Completed, None);
        }
        assert!(store.get_task(&running, None).is_some(), "the oldest task is still running");
    }
}
