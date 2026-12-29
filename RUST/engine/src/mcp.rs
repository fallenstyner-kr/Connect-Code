//! MCP (Model Context Protocol) 연동 — 원본 `src/engine/mcp` 의 핵심.
//!
//! 외부 MCP 서버(stdio/HTTP)를 설정에서 읽어 연결하고, 그 도구들을
//! Connect Code 의 도구 레지스트리에 브리지한다.
//! - `McpClient` — JSON-RPC 2.0 클라이언트(initialize/listTools/callTool).
//! - `McpStdioTransport` — stdio 프로세스, JSON Lines 봉투.
//! - `McpHttpTransport` — HTTP POST, reqwest, localhost 한정(SSRF 방지).
//! - `McpLifecycle` — 서버별 연결/상태(ready/failed/invalid/disabled).
//! - `McpManager` — 설정(`integrations.mcp.servers`) 기반 정적 상태.
//! - `McpBridgeTools` — 도구 레지스트리 브리지(`mcp_<server>_<tool>`).
//! - `BuiltinMcpCatalog`/`McpSidecarRuntime`/`McpPreflight` — 관리형(catalog) 항목은
//!   설정의 `command`를 곧바로 `spawn`하지 않는다. 원본이 이 모듈들을 둔 이유가 그 결함
//!   차단이다(`connect-mcp-*` 는 PATH 에 없고, 그 이름에 답하는 무엇이든 실행됐을 것).
//!   여기는 그 해석(리소스 루트 → 산출물 → digest → 런타임)과 preflight.
//!   원본 `McpPackagedSidecar.loadPackagedNodeSidecar` 는 JS 산출물을 `createRequire`로
//!   로드한다 — Rust 번들은 그 경로가 없으므로 같은 규칙으로 `None` 을 돌려
//!   `missing-sidecar` 가 렌더링되게 한다 (in-process 라우트는 여기 없다).

use crate::tools::{ToolOutcome, ToolRegistry, ToolSpec};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::Write;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const PROTOCOL_VERSION: &str = "2025-03-26";
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

/// MCP 요청 데드라인 — 원본 `McpRequestDeadline`.
/// 요청이 지정된 시간 내에 완료되지 않으면 timeout.
pub struct McpRequestDeadline {
    timeout: Duration,
}

impl McpRequestDeadline {
    /// 새 데드라인 생성 — `timeout` 초.
    pub fn new(timeout: u64) -> Self {
        McpRequestDeadline {
            timeout: Duration::from_secs(timeout),
        }
    }

    /// 기본 데드라인(30초).
    pub fn default_deadline() -> Self {
        McpRequestDeadline {
            timeout: DEFAULT_TIMEOUT,
        }
    }

    /// 데드라인 초과 감지 — `start` 시점부터 현재까지 시간이 `timeout` 을 초과했는지.
    pub fn is_elapsed(&self, start: std::time::Instant) -> bool {
        start.elapsed() > self.timeout
    }

    /// 남은 시간 — `start` 시점부터 `timeout` 까지의 남은 시간.
    /// 0 이면 초과.
    pub fn remaining(&self, start: std::time::Instant) -> Duration {
        let elapsed = start.elapsed();
        if elapsed >= self.timeout {
            Duration::from_secs(0)
        } else {
            self.timeout - elapsed
        }
    }

    /// 데드라인까지 대기 — `start` 시점부터 `timeout` 까지 대기.
    /// 초과하면 `Ok(false)`, 아니면 `Ok(true)`.
    pub fn wait_until_deadline(&self, start: std::time::Instant) -> Result<bool, String> {
        let remaining = self.remaining(start);
        if remaining.as_secs() == 0 {
            Ok(false)
        } else {
            std::thread::sleep(remaining);
            Ok(!self.is_elapsed(start))
        }
    }
}

// ---------------------------------------------------------------- 구역 게이트

/// MCP 프로토콜 구역 — 원본 `McpZoneGate`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum McpZone {
    /// localhost — 기본 허용.
    Localhost,
    /// 사설망(10·172.16·192.168) — 선택 허용.
    Private,
    /// 공용 인터넷 — 기본 거부.
    Public,
}

/// 구역 판정 — `url` 의 호스트를 구역으로 분류.
///
/// - `localhost`/`127.0.0.1`/`::1` → `Localhost`
/// - `10.*`·`172.16-31.*`·`192.168.*` → `Private`
/// - 그 외(공용 도메인·IP) → `Public`
pub fn mcp_zone(url: &str) -> McpZone {
    // 스킴(`http://` 등) 제거 → 호스트[:포트][/경로].
    let rest = url.trim().split_once("://").map(|(_, r)| r).unwrap_or(url.trim());
    // 경로·쿼리 제거 → 호스트[:포트].
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    // 8차 QA(M-RT-03, 2026-12-04): IPv6 리터럴은 `[::1]:port` 형태 — 포트를 떼려고 첫 `:` 로
    // 자르면 주소 자체에 `:` 가 여러 개 들어 있어 `[` 만 남는다. 대괄호가 있으면 그 안을
    // 그대로 호스트로 쓴다.
    let host = if let Some(inner) = authority.strip_prefix('[') {
        inner.split(']').next().unwrap_or("").to_lowercase()
    } else {
        authority.split(':').next().unwrap_or("").to_lowercase()
    };
    if host.is_empty() || host == "localhost" || host == "127.0.0.1" || host == "::1" {
        return McpZone::Localhost;
    }
    if let Some(ip) = host.parse::<std::net::Ipv4Addr>().ok() {
        let o = ip.octets();
        if o[0] == 10
            || (o[0] == 172 && (16..=31).contains(&o[1]))
            || (o[0] == 192 && o[1] == 168)
        {
            return McpZone::Private;
        }
        return McpZone::Public;
    }
    McpZone::Public
}

/// 구역 게이트 판정 — 원본 `McpZoneGate`.
/// `allow_private` 가 `false` 면 `Private` 도 거부한다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum ZoneVerdict {
    Allow,
    Deny,
}

pub fn mcp_zone_gate(url: &str, allow_private: bool) -> ZoneVerdict {
    match mcp_zone(url) {
        McpZone::Localhost => ZoneVerdict::Allow,
        McpZone::Private if allow_private => ZoneVerdict::Allow,
        _ => ZoneVerdict::Deny,
    }
}

/// MCP 오류.
#[derive(Debug, Clone, PartialEq)]
pub enum McpError {
    Timeout,
    Transport(String),
    Protocol(String),
    NotReady,
    /// BUG-111: 사용자가 중지를 눌러 `abort()`로 대기 중인 호출을 깨운 경우 — 서버 쪽 오류나
    /// 진짜 타임아웃과는 다른 문구로 구분해, 바쉬 도구의 중지 메시지와 같은 급으로 기록한다.
    Aborted,
}

/// `isError` 결과의 사유 — 텍스트 content 를 모두 이어 붙인다(첫 항목만 보면 여러 줄 오류나 이미지가
/// 앞서는 오류의 사유가 사라졌다, plan/16 SM-15). 2KB 에서 자른다. 텍스트가 없으면 결과 앞부분을 보인다.
fn error_text_of(result: &Value) -> String {
    const MAX: usize = 2048;
    let texts: Vec<&str> = result["content"]
        .as_array()
        .map(|items| items.iter().filter_map(|c| c["text"].as_str()).filter(|t| !t.trim().is_empty()).collect())
        .unwrap_or_default();
    let joined = if texts.is_empty() {
        let raw = result.to_string();
        if raw == "null" || raw == "{}" { "unknown mcp error".to_string() } else { format!("unknown mcp error: {raw}") }
    } else {
        texts.join("\n")
    };
    if joined.len() <= MAX {
        return joined;
    }
    let mut end = MAX;
    while end > 0 && !joined.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &joined[..end])
}

/// 서버 프로그램이 스스로 끝났을 때의 사유. `detail` 은 stderr 마지막 줄(` — stderr: …`)이거나 빈 글.
fn process_exited(detail: &str) -> String {
    crate::i18n::tr(&format!("서버 프로그램이 종료되었습니다{detail}"), &format!("mcp server process exited{detail}"))
}

impl McpError {
    pub fn msg(&self) -> String {
        match self {
            McpError::Timeout => crate::i18n::tr("제한 시간 안에 답이 오지 않았습니다", "no answer within the time limit"),
            McpError::Transport(s) => crate::i18n::tr(&format!("연결 오류: {s}"), &format!("connection error: {s}")),
            McpError::Protocol(s) => s.clone(),
            McpError::NotReady => crate::i18n::tr("서버가 아직 준비되지 않았습니다", "the server is not ready"),
            McpError::Aborted => crate::i18n::tr("사용자가 실행을 중지했습니다.", "The user stopped the run."),
        }
    }
}

// ---------------------------------------------------------------- 클라이언트

/// MCP 프로토콜 클라이언트 — transport 위 RPC 래퍼.
pub struct McpClient {
    transport: Box<dyn Transport>,
    timeout: Duration,
    /// SH-09(코드감사 2026-12-01): `initialize`=1·`tools/list`=2·`tools/call`=3 처럼 고정
    /// id 를 쓰면, 취소/타임아웃으로 `pending`에서 빠진 뒤 서버가 늦게 보낸 응답이 같은
    /// id 로 새로 보낸 호출의 `pending` 항목과 뒤섞여 그 호출의 결과로 잘못 전달될 수
    /// 있다. 매 요청마다 새 id 를 뽑아 그 가능성을 없앤다.
    next_id: std::sync::atomic::AtomicU64,
}

/// 전송 — JSON-RPC 봉투를 주고받는다.
pub(crate) trait Transport: Send + Sync {
    /// 요청 전송 — 응답 `result` 반환.
    fn send(&self, msg: &Value, timeout: Duration) -> Result<Value, McpError>;
    fn shutdown(&self);
    /// 서버가 스스로 끝내도록 알리고 `wait` 까지 기다린 뒤, 남아 있으면 `shutdown` 처럼 끝낸다.
    fn shutdown_gently(&self, _wait: Duration) {
        self.shutdown();
    }
    /// 서버 프로세스의 pid — 프로세스를 띄우지 않는 전송은 `None`.
    fn process_id(&self) -> Option<u32> {
        None
    }
    /// 연결 실패 때 사용자에게 보여 줄 진단(서버 stderr 꼬리 등). 없으면 빈 문자열.
    fn diagnostics(&self) -> String {
        String::new()
    }
    /// 상대가 아직 있는가 — 프로세스를 띄우지 않는 전송은 알 수 없으므로 있다고 본다.
    fn alive(&self) -> bool {
        true
    }
    /// BUG-111: 지금 블로킹 중인 `send()` 호출이 있으면 즉시 `Err(McpError::Aborted)`로 깨운다 —
    /// 서버 프로세스/연결은 그대로 둔다(다음 호출에 다시 쓸 수 있게). 기본은 no-op(지원 안 함 —
    /// 호출한 쪽은 결과를 기다리지 않고 포기하는 것으로 대신한다).
    fn abort(&self) {}
    /// 서버가 `notifications/tools/list_changed` 를 보냈는가 — 한 번 읽으면 지운다.
    fn take_tools_changed(&self) -> bool {
        false
    }
    /// `tools/list` 가 일시 실패했을 때 다음 번에 다시 받도록 표시를 되돌린다(P2-5).
    fn mark_tools_changed(&self) {}
}

const TOOLS_CHANGED: &str = "notifications/tools/list_changed";

impl McpClient {
    pub fn new(transport: Box<dyn Transport>, timeout: Duration) -> Self {
        McpClient { transport, timeout, next_id: std::sync::atomic::AtomicU64::new(1) }
    }

    pub(crate) fn set_timeout(&mut self, timeout: Duration) {
        self.timeout = timeout;
    }

    /// SH-09: 매 요청마다 고유한 id — 늦게 온 응답이 다른 호출과 섞이지 않게.
    fn next_id(&self) -> u64 {
        self.next_id.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
    }

    /// `initialize` — 프로토콜 핸드셰이크.
    pub fn initialize(&self) -> Result<Value, McpError> {
        let result = self.transport.send(
            &json!({
                "jsonrpc": "2.0",
                "id": self.next_id(),
                "method": "initialize",
                "params": {
                    "protocolVersion": PROTOCOL_VERSION,
                    "capabilities": {},
                    "clientInfo": { "name": "connect-code", "version": "0.1" }
                }
            }),
            self.timeout,
        )?;
        // initialized 알림 — 응답 없음.
        let _ = self
            .transport
            .send(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }), self.timeout);
        Ok(result)
    }

    /// `tools/list` — 도구 목록. 서버가 `nextCursor` 로 나눠 주면 전부 받을 때까지 이어 받는다(BUG-107).
    pub fn list_tools(&self) -> Result<Vec<Value>, McpError> {
        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        // 커서를 계속 돌려주는 오작동 서버에 끝없이 갇히지 않게 한다.
        const MAX_PAGES: usize = 50;
        for _ in 0..MAX_PAGES {
            let params = match &cursor {
                Some(c) => json!({ "cursor": c }),
                None => json!({}),
            };
            let result = self.transport.send(
                &json!({ "jsonrpc": "2.0", "id": self.next_id(), "method": "tools/list", "params": params }),
                self.timeout,
            )?;
            tools.extend(result["tools"].as_array().cloned().unwrap_or_default());
            match result["nextCursor"].as_str().filter(|c| !c.is_empty()) {
                Some(next) if Some(next) != cursor.as_deref() => cursor = Some(next.to_string()),
                _ => return Ok(tools),
            }
        }
        Ok(tools)
    }

    /// `tools/call` — 도구 호출. `isError` 면 프로토콜 오류.
    pub fn call_tool(&self, name: &str, args: &Value) -> Result<Value, McpError> {
        let result = self.transport.send(
            &json!({
                "jsonrpc": "2.0",
                "id": self.next_id(),
                "method": "tools/call",
                "params": { "name": name, "arguments": args }
            }),
            self.timeout,
        )?;
        if result["isError"].as_bool().unwrap_or(false) {
            return Err(McpError::Protocol(error_text_of(&result)));
        }
        Ok(result)
    }

    pub fn shutdown(&self) {
        self.transport.shutdown();
    }

    pub(crate) fn process_id(&self) -> Option<u32> {
        self.transport.process_id()
    }

    /// BUG-111 — 지금 블로킹 중인 호출을 즉시 깨운다(지원하는 전송만, 그 외는 no-op).
    pub fn abort(&self) {
        self.transport.abort();
    }

    /// 서버가 도구 목록이 바뀌었다고 알렸는가 — 한 번 읽으면 지운다.
    pub(crate) fn take_tools_changed(&self) -> bool {
        self.transport.take_tools_changed()
    }

    /// 바뀐 도구 목록을 다시 받는다. 곧바로 실패한 것(일시 오류)만 변경 표시를 되돌려 다음에 다시 받는다 —
    /// 제한 시간을 다 쓴 실패까지 되돌리면 응답 없는 서버를 지시마다 다시 기다린다.
    pub(crate) fn list_changed_tools(&self) -> Result<Vec<Value>, McpError> {
        let started = std::time::Instant::now();
        let result = self.list_tools();
        if result.is_err() && started.elapsed() < self.timeout {
            self.mark_tools_changed();
        }
        result
    }

    /// 변경 표시를 되돌린다 — 다시 받기를 중지했을 때.
    pub(crate) fn mark_tools_changed(&self) {
        self.transport.mark_tools_changed();
    }

    /// 상대(서버 프로세스)가 아직 있는가 — `mcp_pool` 이 죽은 연결을 재사용하지 않게 본다.
    pub fn alive(&self) -> bool {
        self.transport.alive()
    }

    /// 연결 실패 사유에 덧붙일 서버 진단(stderr 꼬리). 없으면 빈 문자열.
    pub(crate) fn diagnostics(&self) -> String {
        self.transport.diagnostics()
    }
}

/// MCP 기능 준비도 — 원본 `McpCapabilityReadiness` 핵심.
/// `initialize` 결과의 capabilities 를 판정해 준비도를 기록한다.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct McpReadiness {
    pub initialized: bool,
    #[serde(default)]
    pub protocol_version: String,
    #[serde(default)]
    pub has_tools: bool,
}

/// `initialize` 결과 → 준비도 — 원본 `McpCapabilityReadiness`.
pub fn mcp_readiness(init_result: &Value) -> McpReadiness {
    McpReadiness {
        initialized: init_result.get("serverInfo").is_some()
            || init_result.get("protocolVersion").is_some(),
        protocol_version: init_result["protocolVersion"]
            .as_str()
            .unwrap_or("")
            .to_string(),
        has_tools: init_result["capabilities"]["tools"]
            .as_object()
            .is_some(),
    }
}

/// MCP 설치 보고서 — 원본 `InstallationReport` 핵심.
/// 서버별 준비도 + 도구 수를 모은다.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct InstallationReport {
    #[serde(default)]
    pub servers: Vec<ServerReport>,
}

/// 한 서버의 보고서.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ServerReport {
    pub name: String,
    #[serde(default)]
    pub ready: bool,
    #[serde(default)]
    pub tool_count: usize,
    #[serde(default)]
    pub protocol_version: String,
}

impl InstallationReport {
    pub fn new() -> Self {
        InstallationReport { servers: Vec::new() }
    }

    /// 서버 보고서 추가.
    pub fn add(&mut self, name: &str, ready: bool, tool_count: usize, protocol_version: &str) {
        self.servers.push(ServerReport {
            name: name.to_string(),
            ready,
            tool_count,
            protocol_version: protocol_version.to_string(),
        });
    }

    /// 전체 준비 — 모든 서버가 ready.
    pub fn all_ready(&self) -> bool {
        !self.servers.is_empty() && self.servers.iter().all(|s| s.ready)
    }

    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

// ---------------------------------------------------------------- stdio

type PendingMap = Arc<Mutex<HashMap<u64, mpsc::Sender<Result<Value, McpError>>>>>;

enum StdioWriteJob {
    Request { msg: Value, id: u64, pending: PendingMap },
    Notify { msg: Value, done: mpsc::Sender<Result<(), McpError>> },
    ServerReply { msg: Value },
    /// 서버의 stdin 을 닫는다 — MCP 규약에서 서버에게 끝내라고 알리는 방법.
    Close,
}

/// 실행 중인 서버 프로세스 하나 — 죽으면 통째로 바꾼다 (RC5-16).
struct StdioProcess {
    child: Child,
    write_tx: mpsc::SyncSender<StdioWriteJob>,
    tools_changed: Arc<std::sync::atomic::AtomicBool>,
    shutdown_tx: mpsc::Sender<()>,
    /// 이 프로세스에 보낸 요청 — 프로세스마다 따로 둔다. 늦게 끝난 이전 프로세스의 읽기 스레드가
    /// 새 프로세스의 대기 요청을 xited 로 깨우지 않게.
    pending: PendingMap,
    /// 읽기 스레드가 stdout 끝(EOF)을 보았다 — 자식이 아직 정리 중이어도 이미 쓸 수 없다.
    eof: Arc<std::sync::atomic::AtomicBool>,
    /// 서버가 stderr 에 쓴 마지막 부분(상한 `STDERR_TAIL_BYTES`) — 연결 실패의 원인을 보여 주려고 보관한다.
    stderr_tail: Arc<Mutex<String>>,
}

/// stderr 꼬리 보관 상한(바이트).
const STDERR_TAIL_BYTES: usize = 4096;
/// 오류 문구에 덧붙이는 stderr 줄 수.
const STDERR_TAIL_LINES: usize = 5;

/// 보관한 stderr 꼬리에서 마지막 몇 줄을 비밀값을 가려 한 줄로 만든다. 비었으면 빈 문자열.
fn format_stderr_tail(tail: &str) -> String {
    let lines: Vec<&str> = tail.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    if lines.is_empty() {
        return String::new();
    }
    let start = lines.len().saturating_sub(STDERR_TAIL_LINES);
    let joined = lines[start..].join(" | ");
    let masked = crate::exec_log::redact_secrets(&joined);
    let shown: String = masked.chars().take(600).collect();
    format!(" — stderr: {shown}")
}

/// Windows 는 `CreateProcess` 가 `PATHEXT` 를 쓰지 않아 `npx`·`npm` 같은 `.cmd` 래퍼를 찾지 못한다.
/// 확장자도 경로도 없는 명령이면 `PATH` 에서 `.exe` → `.cmd` → `.bat` 순으로 실제 파일을 찾아 돌려준다.
/// 못 찾으면 원래 문자열 그대로(기존 오류 유지). Windows 가 아니면 항상 원본.
pub(crate) fn resolve_launch_command(command: &str) -> String {
    #[cfg(windows)]
    {
        resolve_launch_command_in(command, std::env::var_os("PATH").as_deref())
    }
    #[cfg(not(windows))]
    {
        command.to_string()
    }
}

#[cfg(any(windows, test))]
fn resolve_launch_command_in(command: &str, path_var: Option<&std::ffi::OsStr>) -> String {
    let has_sep = command.contains('/') || command.contains('\\');
    if command.is_empty() || has_sep || std::path::Path::new(command).extension().is_some() {
        return command.to_string();
    }
    let Some(path_var) = path_var else { return command.to_string() };
    for dir in std::env::split_paths(path_var) {
        for ext in ["exe", "cmd", "bat"] {
            let candidate = dir.join(format!("{command}.{ext}"));
            if candidate.is_file() {
                return candidate.to_string_lossy().into_owned();
            }
        }
    }
    command.to_string()
}

/// `./node_modules/.bin/server` 처럼 확장자 없는 상대 경로 — Windows 에는 그 이름의 파일이 없고
/// `server.cmd` 가 있다.
fn resolve_relative_script(program: String, cwd: &Path) -> std::path::PathBuf {
    let path = Path::new(&program);
    if cfg!(windows) && (program.contains('/') || program.contains('\\')) && path.extension().is_none() {
        let found = ["exe", "cmd", "bat"].iter().map(|ext| cwd.join(format!("{program}.{ext}"))).find(|c| c.is_file());
        if let Some(found) = found {
            return found;
        }
    }
    std::path::PathBuf::from(program)
}

/// 다시 띄울 때 쓰는 실행 정보.
struct StdioLaunch {
    command: String,
    args: Vec<String>,
    cwd: std::path::PathBuf,
    env: Vec<(String, String)>,
}

/// 재시작 후 핸드셰이크에 쓰는 요청 id 의 시작 — 클라이언트 id(1 부터)와 겹치지 않는 범위.
/// JavaScript 서버는 2^53 을 넘는 정수를 그대로 돌려주지 못한다(2^62 를 쓰던 때 Node MCP 서버의
/// 재시작이 항상 시간 초과로 실패했다). 그 안쪽이어야 한다.
const RESPAWN_HANDSHAKE_ID_BASE: u64 = 1 << 40;
static RESPAWN_HANDSHAKE_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(RESPAWN_HANDSHAKE_ID_BASE);

fn write_json_line_raw(stdin: &mut Box<dyn Write + Send>, msg: &Value) -> Result<(), McpError> {
    let err = |e: std::io::Error| {
        // Windows: ERROR_BROKEN_PIPE(109) · ERROR_NO_DATA(232, "파이프가 닫히는 중입니다").
        if e.kind() == std::io::ErrorKind::BrokenPipe || matches!(e.raw_os_error(), Some(109) | Some(232)) {
            McpError::Transport(process_exited(""))
        } else {
            McpError::Transport(e.to_string())
        }
    };
    stdin.write_all(msg.to_string().as_bytes()).map_err(err)?;
    stdin.write_all(b"\n").map_err(err)?;
    stdin.flush().map_err(err)
}

/// 서버가 보낸 요청의 답 — `ping` 은 빈 결과, `roots/list` 는 서버를 띄운 폴더, 그 밖은 지원하지 않음.
/// `roots` 지원은 선언하지 않는다 — 선언하면 공식 filesystem 서버가 설정한 폴더 인자를 이 목록으로 바꾼다.
/// 동봉 filesystem 서버는 선언과 무관하게 묻는다.
fn server_request_reply(method: &str, id: Value, root: &Path) -> Value {
    let result = match method {
        "ping" => Some(json!({})),
        "roots/list" => std::path::absolute(root)
            .ok()
            .and_then(|path| reqwest::Url::from_file_path(path).ok())
            .map(|uri| json!({ "roots": [{ "uri": uri.as_str() }] })),
        _ => None,
    };
    match result {
        Some(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
        None => json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "method not supported" } }),
    }
}

/// 서버가 보낸 요청에 답한다(전송 인스턴스별 32개 대기 상한, P2-5).
fn answer_server_request(
    write_tx: &mpsc::SyncSender<StdioWriteJob>,
    waiting: &Arc<std::sync::atomic::AtomicUsize>,
    method: &str,
    id: Value,
    root: &Path,
) {
        let mut cur = waiting.load(std::sync::atomic::Ordering::SeqCst);
        loop {
            if cur >= 32 {
                return;
            }
            match waiting.compare_exchange(
                cur,
                cur + 1,
                std::sync::atomic::Ordering::SeqCst,
                std::sync::atomic::Ordering::SeqCst,
            ) {
                Ok(_) => break,
                Err(actual) => cur = actual,
            }
        }
    let reply = server_request_reply(method, id, root);
    if write_tx.try_send(StdioWriteJob::ServerReply { msg: reply }).is_err() {
        waiting.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// stdio 전송 — 자식 프로세스의 stdin/stdout 으로 JSON Lines.
///
/// RC5-16(실행 QA 5차): 서버 프로세스가 세션 중간에 끝나면, 예전엔 끝난 프로세스의 stdin 에 계속
/// 써서 이후 모든 호출이 "파이프가 닫히는 중입니다 (os error 232)" 같은 날 OS 오류로 실패했다.
/// 원본 `McpStdioTransport` 는 `exit` 에서 프로세스를 비워 **다음 요청이 새로 띄우게** 한다(M-08).
/// 같은 규칙: 다음 요청에서 같은 명령으로 다시 띄우고, 처음 받았던 `initialize` 핸드셰이크를
/// 다시 보낸 뒤 요청을 보낸다. 다시 띄우지 못하면 분명한 문구로 실패한다.
pub struct McpStdioTransport {
    process: Mutex<Option<StdioProcess>>,
    /// 병렬 MCP 호출 중 자식 프로세스 재시작 + `initialize` 핸드셰이크를 직렬화해
    /// 초기화 완료 전에 다른 스레드가 `tools/call`을 보내는 TOCTOU 경쟁을 차단한다.
    restart_lock: Mutex<()>,
    launch: StdioLaunch,
    /// 처음 받은 `initialize` 요청 — 재시작한 서버에 같은 핸드셰이크를 보낸다.
    init_request: Mutex<Option<Value>>,
    /// `shutdown()` 뒤에는 다시 띄우지 않는다.
    closed: std::sync::atomic::AtomicBool,
}

impl McpStdioTransport {
    /// `command` + `args` 로 프로세스를 시작한다.
    pub fn spawn(
        command: &str,
        args: &[String],
        cwd: &Path,
        env: &[(String, String)],
    ) -> Result<Self, McpError> {
        let launch = StdioLaunch {
            command: command.to_string(),
            args: args.to_vec(),
            cwd: cwd.to_path_buf(),
            env: env.to_vec(),
        };
        let process = Self::launch(&launch)?;
        Ok(McpStdioTransport {
            process: Mutex::new(Some(process)),
            restart_lock: Mutex::new(()),
            launch,
            init_request: Mutex::new(None),
            closed: std::sync::atomic::AtomicBool::new(false),
        })
    }

    fn launch(launch: &StdioLaunch) -> Result<StdioProcess, McpError> {
        let pending: PendingMap = Arc::new(Mutex::new(HashMap::new()));
        let (command, args, cwd, env) = (&launch.command, &launch.args, &launch.cwd, &launch.env);
        let mut cmd = Command::new(resolve_relative_script(resolve_launch_command(command), cwd));
        for a in args {
            cmd.arg(a);
        }
        // 콘솔이 없는 데스크톱 앱이 띄울 때 검은 창이 뜨지 않게.
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        cmd.current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // stderr 는 전용 스레드가 계속 비우며 마지막 4KB 만 보관한다(버퍼 포화 데드락 방지 + 실패 원인 표시).
            .stderr(Stdio::piped());
        // 이 프로세스의 환경 변수를 그대로 물려준다 — 격리(SEC-H03)는 사용자 결정으로 되돌렸다(2026-12-07).
        // 서버 설정의 `env` 가 같은 이름을 덮어쓴다.
        for (k, v) in env {
            cmd.env(k, v);
        }
        let mut child = cmd.spawn().map_err(|e| McpError::Transport(e.to_string()))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| McpError::Transport("no stdin".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| McpError::Transport("no stdout".into()))?;

        let stderr_tail: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
        let stderr_done = Arc::new(std::sync::atomic::AtomicBool::new(child.stderr.is_none()));
        if let Some(stderr) = child.stderr.take() {
            let tail = Arc::clone(&stderr_tail);
            let done = Arc::clone(&stderr_done);
            std::thread::spawn(move || {
                crate::tools::read_console_lines(stderr, |line| {
                    let mut t = tail.lock().unwrap_or_else(|e| e.into_inner());
                    t.push_str(&line);
                    t.push('\n');
                    if t.len() > STDERR_TAIL_BYTES {
                        let mut cut = t.len() - STDERR_TAIL_BYTES;
                        while cut < t.len() && !t.is_char_boundary(cut) {
                            cut += 1;
                        }
                        t.drain(..cut);
                    }
                    true
                });
                done.store(true, std::sync::atomic::Ordering::SeqCst);
            });
        }
        let (shutdown_tx, shutdown_rx) = mpsc::channel();
        let tail_for_exit = Arc::clone(&stderr_tail);
        let p2 = Arc::clone(&pending);
        let eof = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let eof2 = Arc::clone(&eof);
        let server_waiting = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let server_waiting_w = Arc::clone(&server_waiting);
        let (write_tx, write_rx) = mpsc::sync_channel::<StdioWriteJob>(128);
        std::thread::spawn(move || {
            let mut stdin_writer: Box<dyn Write + Send> = Box::new(stdin);
            while let Ok(job) = write_rx.recv() {
                match job {
                    StdioWriteJob::Request { msg, id, pending } => {
                        let res = write_json_line_raw(&mut stdin_writer, &msg);
                        if let Err(e) = res {
                            if let Some(tx) = pending.lock().unwrap_or_else(|p| p.into_inner()).remove(&id) {
                                let _ = tx.send(Err(e));
                            }
                            break;
                        }
                    }
                    StdioWriteJob::Notify { msg, done } => {
                        let res = write_json_line_raw(&mut stdin_writer, &msg);
                        let broken = res.is_err();
                        let _ = done.send(res);
                        if broken {
                            break;
                        }
                    }
                    StdioWriteJob::Close => break,
                    StdioWriteJob::ServerReply { msg } => {
                        let res = write_json_line_raw(&mut stdin_writer, &msg);
                        server_waiting_w.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                        if res.is_err() {
                            break;
                        }
                    }
                }
            }
        });
        let reply_tx = write_tx.clone();
        let tools_changed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let changed = Arc::clone(&tools_changed);
        let root = launch.cwd.clone();
        std::thread::spawn(move || {
            // E-2(QA 3차 2026-12-03): 예전 `BufReader::lines()` 는 UTF-8 이 아닌 줄(예: CP949 로그)
            // 하나에서 `Err` 를 내고 루프를 끝냈다 — 서버는 살아 있어 "ready" 로 보이는데 이후 모든
            // 호출이 타임아웃까지 조용히 멈췄다. bash 쪽 BUG-020 수정과 같은 바이트 단위 읽기를 쓴다:
            // 깨진 줄은 디코딩만 되고(JSON 이 아니면 아래에서 건너뜀) 읽기는 계속된다.
            crate::tools::read_console_lines_flagged(stdout, |line, cut| {
                let line = line.trim();
                if cut && line.starts_with('{') {
                    // 상한을 넘는 응답은 읽을 수 없다. id 도 알 수 없으므로 기다리는 호출을 모두 사유와 함께 끝낸다.
                    let why = format!("mcp response line is larger than {} MiB", crate::tools::MAX_LINE_BYTES / 1024 / 1024);
                    for (_, tx) in p2.lock().unwrap_or_else(|e| e.into_inner()).drain() {
                        let _ = tx.send(Err(McpError::Protocol(why.clone())));
                    }
                } else if !line.is_empty() {
                    // JSON 이 아닌 줄(로그 등)은 건너뛴다 — 예전 `Err(_) => continue` 와 같다.
                    if let Ok(v) = serde_json::from_str::<Value>(line) {
                        // `method` 가 있으면 서버가 보낸 요청·알림이다 — `"id": null` 알림은 요청이 아니다(P2-4).
                        if let Some(method) = v.get("method").and_then(Value::as_str) {
                            if let Some(id) = v.get("id").filter(|id| !id.is_null()) {
                                answer_server_request(&reply_tx, &server_waiting, method, id.clone(), &root);
                            } else if method == TOOLS_CHANGED {
                                changed.store(true, std::sync::atomic::Ordering::SeqCst);
                            }
                        } else if let Some(id) = v.get("id").and_then(|i| i.as_u64()) {
                            if let Some(tx) = p2.lock().unwrap_or_else(|e| e.into_inner()).remove(&id) {
                                if let Some(err) = v.get("error").filter(|e| !e.is_null()) {
                                    let _ = tx.send(Err(McpError::Protocol(err.to_string())));
                                } else {
                                    let _ = tx.send(Ok(v["result"].clone()));
                                }
                            }
                        }
                    }
                }
                // 종료 신호를 받았을 때만 멈춘다(보낸 쪽이 사라진 것은 종료가 아니다).
                shutdown_rx.try_recv().is_err()
            });
            // SH-09(코드감사 2026-12-01): 자식이 죽어 루프가 끝나도 이전엔 `pending`을
            // 비우지 않았다 — 그 순간 블로킹 중이던 `send()`의 `rx.recv_timeout`은 서버가
            // 다시는 응답하지 않을 것을 모른 채 타임아웃 끝까지 무언 대기했다. 즉시
            // `Err`로 깨운다(`abort()`와 같은 방식).
            eof2.store(true, std::sync::atomic::Ordering::SeqCst);
            // 자식이 죽기 직전에 stderr 에 쓴 원인이 아직 읽히는 중일 수 있다 — 잠깐(최대 0.3초) 기다린다.
            for _ in 0..30 {
                if stderr_done.load(std::sync::atomic::Ordering::SeqCst) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            let detail = format_stderr_tail(&tail_for_exit.lock().unwrap_or_else(|e| e.into_inner()));
            let orphaned: Vec<_> = p2.lock().unwrap_or_else(|e| e.into_inner()).drain().collect();
            for (_, tx) in orphaned {
                let _ = tx.send(Err(McpError::Transport(process_exited(&detail))));
            }
        });

        Ok(StdioProcess { child, write_tx, tools_changed, shutdown_tx, pending, eof, stderr_tail })
    }

    /// 쓰지 않을 프로세스를 자식 트리까지 끝낸다.
    fn discard(mut process: StdioProcess) {
        let _ = process.shutdown_tx.send(());
        if matches!(process.child.try_wait(), Ok(None)) {
            crate::tools::kill_process_tree(process.child.id());
            let _ = process.child.kill();
        }
        let _ = process.child.wait();
    }

    fn process_alive(process: &mut StdioProcess) -> bool {
        !process.eof.load(std::sync::atomic::Ordering::SeqCst) && matches!(process.child.try_wait(), Ok(None))
    }

    /// 프로세스가 끝났으면 다시 띄우고 핸드셰이크를 다시 보낸다 (RC5-16).
    fn ensure_running(&self, timeout: Duration) -> Result<(), McpError> {
        if self.closed.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(McpError::Transport("mcp server was shut down".into()));
        }
        // 빠른 경로: 이미 살아 있고 재시작 진행 중이 아니면 즉시 통과.
        {
            let _restart = self.restart_lock.lock().unwrap_or_else(|e| e.into_inner());
            let alive = {
                let mut dead_to_discard: Option<StdioProcess> = None;
                let was_alive = {
                    let mut guard = self.process.lock().unwrap_or_else(|e| e.into_inner());
                    if guard.as_mut().is_some_and(Self::process_alive) {
                        true
                    } else {
                        dead_to_discard = guard.take();
                        false
                    }
                };
                // REL-H01: 잠금 밖에서 프로세스 종료/대기 및 재기동 수행(데드락 방지).
                if let Some(dead) = dead_to_discard {
                    Self::discard(dead);
                }
                if was_alive {
                    true
                } else {
                    let fresh = Self::launch(&self.launch).map_err(|e| {
                        McpError::Transport(crate::i18n::tr(
                            &format!("서버 프로그램이 종료되었고 다시 시작하지 못했습니다: {}", e.msg()),
                            &format!("mcp server process exited and could not be restarted: {}", e.msg()),
                        ))
                    })?;
                    let mut guard = self.process.lock().unwrap_or_else(|e| e.into_inner());
                    // 띄우는 사이 `shutdown()` 이 끝났으면 새 프로세스를 남기지 않는다.
                    if self.closed.load(std::sync::atomic::Ordering::SeqCst) {
                        drop(guard);
                        Self::discard(fresh);
                        return Err(McpError::Transport("mcp server was shut down".into()));
                    }
                    *guard = Some(fresh);
                    false
                }
            };
            if !alive {
                let init = self.init_request.lock().unwrap_or_else(|e| e.into_inner()).clone();
                if let Some(mut init) = init {
                    init["id"] = json!(RESPAWN_HANDSHAKE_ID.fetch_add(1, std::sync::atomic::Ordering::SeqCst));
                    let handshake = self
                        .request(&init, timeout)
                        .and_then(|_| self.write_line(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }), timeout));
                    if let Err(e) = handshake {
                        // 초기화되지 않은 프로세스를 남기면 다음 호출이 그대로 거기에 간다. 버려서 처음부터 다시 하게 한다.
                        // REL-H01: Rust 2021 `if let` 가드 연장을 피해 락을 먼저 해제한 뒤 discard 한다.
                        let half = self.process.lock().unwrap_or_else(|p| p.into_inner()).take();
                        if let Some(half) = half {
                            Self::discard(half);
                        }
                        if matches!(e, McpError::Aborted) {
                            return Err(McpError::Aborted);
                        }
                        return Err(McpError::Transport(crate::i18n::tr(
                            &format!("서버 프로그램이 종료되었고 다시 시작하지 못했습니다: {}", e.msg()),
                            &format!("mcp server process exited; restarting it failed: {}", e.msg()),
                        )));
                    }
                }
            }
        }
        Ok(())
    }

    /// 응답 없는 알림 한 줄 — 단일 영구 writer 스레드 채널로 전송.
    fn write_line(&self, msg: &Value, timeout: Duration) -> Result<(), McpError> {
        let write_tx = match self.process.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            Some(process) => process.write_tx.clone(),
            None => return Err(McpError::Transport(process_exited(""))),
        };
        let (done_tx, done_rx) = mpsc::channel();
        write_tx
            .try_send(StdioWriteJob::Notify { msg: msg.clone(), done: done_tx })
            .map_err(|e| match e {
                mpsc::TrySendError::Full(_) => McpError::Transport("mcp server stdin queue is full".into()),
                mpsc::TrySendError::Disconnected(_) => McpError::Transport(process_exited("")),
            })?;
        done_rx.recv_timeout(timeout).unwrap_or(Err(McpError::Timeout))
    }

    /// id 있는 요청 하나 — `pending`·`eof`·`write_tx` 를 한 락에서 함께 얻어 TOCTOU 를 막는다(P1-14).
    fn request(&self, msg: &Value, timeout: Duration) -> Result<Value, McpError> {
        let id = msg["id"].as_u64().unwrap_or(0);
        let (pending, eof, write_tx) = match self.process.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            Some(process) => (
                Arc::clone(&process.pending),
                Arc::clone(&process.eof),
                process.write_tx.clone(),
            ),
            None => return Err(McpError::Transport(process_exited(""))),
        };
        let (tx, rx) = mpsc::channel();
        pending.lock().unwrap_or_else(|e| e.into_inner()).insert(id, tx);
        // 읽기 스레드가 이미 끝났으면 아무도 깨우지 않는다(끝남 표시가 대기열 비우기보다 먼저다).
        if eof.load(std::sync::atomic::Ordering::SeqCst) {
            pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
            return Err(McpError::Transport(process_exited(&self.diagnostics())));
        }
        if let Err(err) = write_tx.try_send(StdioWriteJob::Request {
            msg: msg.clone(),
            id,
            pending: Arc::clone(&pending),
        }) {
            pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
            return Err(match err {
                mpsc::TrySendError::Full(_) => McpError::Transport("mcp server stdin queue is full".into()),
                mpsc::TrySendError::Disconnected(_) => McpError::Transport(process_exited("")),
            });
        }
        match rx.recv_timeout(timeout) {
            Ok(res) => res,
            Err(_) => {
                pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                Err(McpError::Timeout)
            }
        }
    }
}

impl Transport for McpStdioTransport {
    fn send(&self, msg: &Value, timeout: Duration) -> Result<Value, McpError> {
        if msg["method"].as_str() == Some("initialize") {
            *self.init_request.lock().unwrap_or_else(|e| e.into_inner()) = Some(msg.clone());
        }
        self.ensure_running(timeout)?;
        // 알림(응답 없음) — id 없이.
        if msg.get("id").is_none() {
            return self.write_line(msg, timeout).map(|_| json!(null));
        }
        self.request(msg, timeout)
    }

    /// 강제로 끝내면 서버가 따로 띄워 둔 상주 프로그램까지 끝난다 — stdin 을 닫아 스스로 끝내게 한다.
    fn shutdown_gently(&self, wait: Duration) {
        self.closed.store(true, std::sync::atomic::Ordering::SeqCst);
        let deadline = std::time::Instant::now() + wait;
        if let Some(process) = self.process.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            let _ = process.write_tx.try_send(StdioWriteJob::Close);
        }
        let running = || self.process.lock().unwrap_or_else(|e| e.into_inner()).as_mut().is_some_and(|p| matches!(p.child.try_wait(), Ok(None)));
        while running() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(25));
        }
        self.shutdown();
    }

    fn process_id(&self) -> Option<u32> {
        self.process.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|p| p.child.id())
    }

    fn shutdown(&self) {
        self.closed.store(true, std::sync::atomic::Ordering::SeqCst);
        // REL-H01: Rust 2021 `if let` 임시 가드 연장을 피해 `self.process` 락을 먼저 해제한 뒤 kill/wait 한다.
        let proc_opt = self.process.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(mut process) = proc_opt {
            let _ = process.shutdown_tx.send(());
            // `npx` 처럼 자식을 더 띄우는 실행기는 트리째 끝낸다.
            if matches!(process.child.try_wait(), Ok(None)) {
                crate::tools::kill_process_tree(process.child.id());
            }
            let _ = process.child.kill();
            let _ = process.child.wait();
        }
    }

    fn alive(&self) -> bool {
        match self.process.lock() {
            Ok(mut guard) => guard.as_mut().is_some_and(Self::process_alive),
            Err(_) => false,
        }
    }

    fn take_tools_changed(&self) -> bool {
        let guard = self.process.lock().unwrap_or_else(|e| e.into_inner());
        guard.as_ref().is_some_and(|p| p.tools_changed.swap(false, std::sync::atomic::Ordering::SeqCst))
    }

    fn mark_tools_changed(&self) {
        let guard = self.process.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(p) = guard.as_ref() {
            p.tools_changed.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    fn diagnostics(&self) -> String {
        let guard = self.process.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .as_ref()
            .map(|p| format_stderr_tail(&p.stderr_tail.lock().unwrap_or_else(|e| e.into_inner())))
            .unwrap_or_default()
    }

    /// BUG-111: `pending`에 남은 모든 대기 호출에 `Err(Aborted)`를 직접 보낸다 — 블로킹 중인
    /// `send()`의 `rx.recv_timeout`이 서버 응답이나 타임아웃을 기다리지 않고 바로 깨어난다.
    /// 서버가 나중에 진짜로 응답해도(이미 id 가 사라졌으니) `write_line`의 쓰기 스레드만 조용히
    /// 버린다 — 연결은 안 끊는다.
    fn abort(&self) {
        let Some(map) = self
            .process
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|p| Arc::clone(&p.pending))
        else {
            return;
        };
        let pending: Vec<_> = map.lock().unwrap_or_else(|e| e.into_inner()).drain().collect();
        for (_, tx) in pending {
            let _ = tx.send(Err(McpError::Aborted));
        }
    }
}

impl Drop for McpStdioTransport {
    fn drop(&mut self) {
        self.shutdown();
    }
}

// ---------------------------------------------------------------- http

/// `streamable-http` MCP 서버는 스펙상 응답을 보통 JSON 대신 `text/event-stream`(SSE) 으로도 보낼 수
/// 있다 — `data:` 줄에 JSON-RPC 본문을 담는다(BUG-113, "mcp transport: error decoding response body").
/// `Content-Type` 이 SSE 이면 그 줄들만 JSON 으로 읽고, 아니면(보통의 JSON 응답) 그대로 파싱한다. SSE 에는
/// 알림·서버 요청도 섞여 오므로 `request_id` 의 응답 이벤트를 고른다.
fn parse_mcp_http_response_body(content_type: &str, body: &str, request_id: &Value) -> Result<Value, String> {
    if !content_type.to_ascii_lowercase().contains("text/event-stream") {
        return serde_json::from_str(body).map_err(|e| e.to_string());
    }
    let mut events: Vec<Value> = Vec::new();
    let mut data_lines: Vec<&str> = Vec::new();
    let flush = |data_lines: &mut Vec<&str>, events: &mut Vec<Value>| {
        if data_lines.is_empty() {
            return;
        }
        let joined = data_lines.join("\n");
        data_lines.clear();
        if let Ok(v) = serde_json::from_str::<Value>(&joined) {
            events.push(v);
        }
    };
    for line in body.lines() {
        if line.is_empty() {
            flush(&mut data_lines, &mut events);
            continue;
        }
        if let Some(d) = line.strip_prefix("data:") {
            data_lines.push(d.trim_start());
        }
    }
    flush(&mut data_lines, &mut events);
    let is_response = |v: &Value| v.get("result").is_some() || v.get("error").is_some();
    let found = events
        .iter()
        .rposition(|v| is_response(v) && v.get("id") == Some(request_id))
        .or_else(|| events.iter().rposition(is_response))
        .ok_or_else(|| "no JSON-RPC response event found in text/event-stream response".to_string())?;
    Ok(events.swap_remove(found))
}

/// HTTP 전송 — POST JSON-RPC, localhost 한정(SSRF 방지).
pub struct McpHttpTransport {
    timeout: Duration,
    url: String,
    headers: Vec<(String, String)>,
    /// plan/16 SM-12: 호출부가 검사해 얻은 주소로 연결을 고정한 전용 클라이언트(DNS 재바인딩 방지).
    /// 없으면 공용 클라이언트를 쓴다.
    pinned: Option<reqwest::Client>,
    /// plan/16 SM-6: 서버가 `initialize` 응답에 준 `Mcp-Session-Id` — 이후 요청에 그대로 실어 보낸다.
    session: Mutex<Option<String>>,
    /// 세션이 만료되면(404) 다시 보낼 `initialize` 요청.
    init_request: Mutex<Option<Value>>,
    /// 병렬 호출이 동시에 만료를 만나도 다시 초기화는 한 번만 한다.
    renewing: tokio::sync::Mutex<()>,
    tools_changed: std::sync::atomic::AtomicBool,
    /// plan/06 §3.1(2026-12-05): 진행 중인 `send()` 별 중단 신호. `abort()`가 전부 발화하면 작업
    /// 스레드의 `tokio::select!`가 진행 중인 HTTP 요청/SSE 본문 읽기 future 를 즉시 드롭한다 —
    /// 전엔 기본 no-op `abort()`라, 호출부가 포기한 뒤에도 떼어낸 스레드가 제한 시간 끝까지 돌았다.
    inflight: HttpInflight,
}

#[derive(Default)]
struct HttpInflight {
    next: std::sync::atomic::AtomicU64,
    senders: Mutex<HashMap<u64, tokio::sync::oneshot::Sender<()>>>,
}

impl HttpInflight {
    fn register(&self) -> (u64, tokio::sync::oneshot::Receiver<()>) {
        let id = self.next.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.senders.lock().unwrap_or_else(|e| e.into_inner()).insert(id, tx);
        (id, rx)
    }

    fn finish(&self, id: u64) {
        self.senders.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
    }

    fn abort_all(&self) {
        let senders: Vec<_> = self.senders.lock().unwrap_or_else(|e| e.into_inner()).drain().collect();
        for (_, tx) in senders {
            let _ = tx.send(());
        }
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.senders.lock().unwrap_or_else(|e| e.into_inner()).len()
    }
}

impl McpHttpTransport {
    pub fn new(url: &str, timeout: Duration) -> Result<Self, McpError> {
        Self::new_with_headers(url, timeout, &[])
    }

    pub fn new_with_headers(
        url: &str,
        timeout: Duration,
        headers: &[(String, String)],
    ) -> Result<Self, McpError> {
        // SSRF 방지 — http/https + localhost/127.0.0.1/::1 만.
        let parsed = url
            .parse::<reqwest::Url>()
            .map_err(|e| McpError::Transport(format!("bad url: {e}")))?;
        // 8차 QA(M-RT-03, 2026-12-04): `host_str()`는 IPv6 호스트를 대괄호 포함으로 돌려준다
        // (`"[::1]"`) — 문자열로 `"::1"`과 직접 비교하면 항상 실패해 문서화된 정책(루프백 허용)과
        // 달리 IPv6 루프백이 전부 거부됐다. 대괄호를 벗겨내고 비교한다.
        let host_raw = parsed.host_str().unwrap_or("");
        let host = host_raw.strip_prefix('[').and_then(|h| h.strip_suffix(']')).unwrap_or(host_raw);
        if !matches!(parsed.scheme(), "http" | "https")
            || !matches!(host, "localhost" | "127.0.0.1" | "::1")
        {
            return Err(McpError::Transport(format!(
                "mcp http url must be localhost (got {url})"
            )));
        }
        Ok(McpHttpTransport {
            timeout,
            url: url.to_string(),
            headers: headers.to_vec(),
            pinned: None,
            session: Mutex::new(None),
            init_request: Mutex::new(None),
            renewing: tokio::sync::Mutex::new(()),
            tools_changed: Default::default(),
            inflight: HttpInflight::default(),
        })
    }

    /// `p15_mcp_skill`(스킬 내장 MCP)용 — 호출부가 이미 자체 SSRF 검사(LAN/루프백만
    /// 차단, 퍼블릭 URL은 허용 — `skill_index_feeds_mcp_manager` 테스트가 이 정책을
    /// 고정한다)를 끝낸 뒤 쓴다. 위 `new`/`new_with_headers`의 localhost 전용 정책은
    /// 호스트가 관리하는 일반 MCP 커넥터에만 맞는 더 좁은 규칙이라 여기엔 안 맞는다.
    pub(crate) fn new_unchecked(url: &str, timeout: Duration, headers: &[(String, String)]) -> Self {
        McpHttpTransport {
            timeout,
            url: url.to_string(),
            headers: headers.to_vec(),
            pinned: None,
            session: Mutex::new(None),
            init_request: Mutex::new(None),
            renewing: tokio::sync::Mutex::new(()),
            tools_changed: Default::default(),
            inflight: HttpInflight::default(),
        }
    }

    /// `new_unchecked` 와 같고, `host` 의 연결을 `addr`(호출부가 SSRF 검사를 마친 주소)로 고정한다 —
    /// 검사 뒤 연결할 때 DNS 가 다른 주소(사설망)를 돌려줘도 따라가지 않는다. 리다이렉트는 따르지 않는다.
    pub(crate) fn new_pinned(
        url: &str,
        timeout: Duration,
        headers: &[(String, String)],
        host: &str,
        addrs: &[std::net::SocketAddr],
    ) -> Result<Self, McpError> {
        let mut builder = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).connect_timeout(timeout);
        if host.parse::<std::net::IpAddr>().is_err() {
            // 검사를 통과한 주소 전부로 고정한다 — 첫 주소(예: IPv6)만 쓰면 다른 쪽으로 넘어가지 못한다.
            builder = builder.resolve_to_addrs(host, addrs);
        }
        // P1-18: trailing-dot FQDN(`http://rebind.example./mcp`) 은 reqwest URL 의 host_str() 에 `.` 가 남으므로
        // 함께 고정해 시스템 DNS 재조회를 차단한다.
        if let Some(url_host) = reqwest::Url::parse(url)
            .ok()
            .and_then(|u| u.host_str().map(|s| s.trim_start_matches('[').trim_end_matches(']').to_ascii_lowercase()))
        {
            if url_host != host && url_host.parse::<std::net::IpAddr>().is_err() {
                builder = builder.resolve_to_addrs(&url_host, addrs);
            }
        }
        let client = builder.build().map_err(|e| McpError::Transport(format!("http client: {e}")))?;
        let mut transport = Self::new_unchecked(url, timeout, headers);
        transport.pinned = Some(client);
        Ok(transport)
    }
}

/// 왕복 한 번. 서버가 세션을 버렸으면(재시작·만료 → 404) 다시 초기화하고 요청을 한 번 더 보낸다.
async fn mcp_http_call(t: &McpHttpTransport, msg: &Value, timeout: Duration) -> Result<Value, McpError> {
    let initializing = msg["method"] == "initialize";
    if initializing {
        *t.init_request.lock().unwrap_or_else(|e| e.into_inner()) = Some(msg.clone());
    }
    let session = || t.session.lock().unwrap_or_else(|e| e.into_inner());
    let used = session().clone();
    let result = mcp_http_roundtrip(t, msg, timeout, !initializing).await;
    let expired = !initializing && used.is_some() && matches!(&result, Err(McpError::Protocol(m)) if m.starts_with("http 404"));
    let init = t.init_request.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let Some(init) = init.filter(|_| expired) else {
        return result;
    };
    {
        let _renewing = t.renewing.lock().await;
        // 세션 머리말 없이 다시 초기화한다. 옛 값은 새 값이 올 때까지 그대로라 도중에 중지해도 오염되지 않는다.
        if *session() == used {
            mcp_http_roundtrip(t, &init, timeout, false).await?;
            let _ = mcp_http_roundtrip(t, &json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }), timeout, true).await;
        }
    }
    mcp_http_roundtrip(t, msg, timeout, true).await
}

/// 응답 본문 상한 — 끝나지 않는 스트림이나 폭주 응답이 메모리를 채우지 않게.
const MAX_HTTP_BODY_BYTES: usize = 16 * 1024 * 1024;

fn mcp_http_request(t: &McpHttpTransport, msg: &Value, timeout: Duration, send_session: bool) -> reqwest::RequestBuilder {
    let client = t.pinned.as_ref().unwrap_or_else(|| crate::http_pool::shared_http_runtime_client());
    let headers = t.headers.as_slice();
    let mut req = client.post(t.url.as_str()).timeout(timeout).json(msg);
    // 스트리머블 HTTP 스펙(2025-03-26): 클라이언트는 JSON 과 SSE 를 모두 받는다고 밝혀야 한다 —
    // 공식 SDK 서버는 그렇지 않은 POST 를 406 으로 거절한다. 사용자가 같은 헤더를 주었으면 그 값을 쓴다.
    let user_has = |name: &str| headers.iter().any(|(k, _)| k.trim().eq_ignore_ascii_case(name));
    if !user_has("accept") {
        req = req.header("Accept", "application/json, text/event-stream");
    }
    if send_session && !user_has("mcp-session-id") {
        if let Some(id) = t.session.lock().unwrap_or_else(|e| e.into_inner()).clone() {
            req = req.header("Mcp-Session-Id", id);
        }
    }
    for (k, v) in headers {
        if !k.trim().is_empty() {
            req = req.header(k.as_str(), v.as_str());
        }
    }
    req
}

/// SSE 이벤트 하나(빈 줄로 끝난다)의 길이.
fn sse_event_end(buf: &[u8]) -> Option<usize> {
    (0..buf.len()).find_map(|i| match &buf[i..] {
        [b'\n', b'\n', ..] => Some(i + 2),
        [b'\n', b'\r', b'\n', ..] => Some(i + 3),
        _ => None,
    })
}

fn sse_event_json(event: &str) -> Option<Value> {
    let data: Vec<&str> = event.lines().filter_map(|l| l.trim_end_matches('\r').strip_prefix("data:")).map(|d| d.strip_prefix(' ').unwrap_or(d)).collect();
    serde_json::from_str(&data.join("\n")).ok()
}

/// `McpHttpTransport::send` 의 실제 HTTP 왕복(비동기) — 작업 스레드의 전용 런타임에서 돈다.
async fn mcp_http_roundtrip(t: &McpHttpTransport, msg: &Value, effective_timeout: Duration, send_session: bool) -> Result<Value, McpError> {
    // 17차 QA(2026-12-04, CH-03D-SSE): keep-alive `text/event-stream` 응답은 바이트가
    // 꾸준히 들어오므로 "멈춘 것"처럼 보이지 않지만, 실제 JSON-RPC 데이터 이벤트가
    // 오지 않으면 결국 `effective_timeout` 에서 끊긴다 — reqwest 의 "error decoding response
    // body" 대신 `is_timeout()` 을 먼저 보고 분명한 문구로 바꾼다.
    let timeout_err = |e: reqwest::Error| -> McpError {
        if e.is_timeout() {
            McpError::Transport(format!(
                "timed out after {}s waiting for {} (keep-alive bytes may have kept arriving without a final JSON-RPC response)",
                effective_timeout.as_secs(),
                t.url
            ))
        } else {
            McpError::Transport(e.to_string())
        }
    };
    let mut resp = mcp_http_request(t, msg, effective_timeout, send_session).send().await.map_err(timeout_err)?;
    let status = resp.status();
    let new_session_id = if status.is_success() && msg["method"].as_str() == Some("initialize") {
        resp.headers().get("mcp-session-id").and_then(|v| v.to_str().ok()).filter(|v| !v.is_empty()).map(String::from)
    } else {
        None
    };
    // 알림(id 없음)의 성공 응답은 보통 본문 없는 202 다 — 본문을 기다리지 않는다.
    if status.is_success() && msg.get("id").is_none() {
        return Ok(json!(null));
    }
    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let sse = status.is_success() && content_type.to_ascii_lowercase().contains("text/event-stream");
    let mut raw: Vec<u8> = Vec::new();
    let mut seen = 0;
    let mut answer: Option<Value> = None;
    'read: while let Some(chunk) = resp.chunk().await.map_err(timeout_err)? {
        raw.extend_from_slice(&chunk);
        if raw.len() > MAX_HTTP_BODY_BYTES {
            return Err(McpError::Transport(format!("mcp http response is larger than {} MiB", MAX_HTTP_BODY_BYTES / 1024 / 1024)));
        }
        // 답 이벤트가 오면 서버가 스트림을 닫기를 기다리지 않는다.
        while let Some(len) = sse.then(|| sse_event_end(&raw[seen..])).flatten() {
            let event = sse_event_json(&String::from_utf8_lossy(&raw[seen..seen + len]));
            seen += len;
            let Some(event) = event else { continue };
            match (event.get("method").and_then(Value::as_str), event.get("id").filter(|id| !id.is_null())) {
                (Some(method), Some(id)) => {
                    // 서버가 보낸 요청(`ping` 등) — 답하지 않으면 본 응답을 미룰 수 있다. HTTP 서버에는 띄운 폴더가 없다.
                    let reply = server_request_reply(method, id.clone(), Path::new(""));
                    let _ = mcp_http_request(t, &reply, Duration::from_secs(5), true).send().await;
                }
                (Some(method), None) => {
                    if method == TOOLS_CHANGED {
                        t.tools_changed.store(true, std::sync::atomic::Ordering::SeqCst);
                    }
                }
                (None, Some(id)) if *id == msg["id"] => {
                    answer = Some(event);
                    break 'read;
                }
                _ => {}
            }
        }
    }
    let text = String::from_utf8_lossy(&raw);
    // 8차 QA(M-RT-03, 2026-12-04): 상태 코드를 먼저 본다 — 4xx/5xx 의 평문 오류 본문을 JSON 으로
    // 해석하면 "expected value at line 1 column 1" 이 실제 상태 코드를 가린다.
    if !status.is_success() {
        let excerpt: String = text.chars().take(200).collect();
        return Err(McpError::Protocol(if excerpt.trim().is_empty() {
            format!("http {status}")
        } else {
            format!("http {status}: {excerpt}")
        }));
    }
    // shortcut: 서버가 먼저 여는 GET 스트림은 듣지 않는다 — 요청 응답에 실려 온 알림만 본다.
    let body = match answer {
        Some(body) => body,
        None => parse_mcp_http_response_body(&content_type, &text, &msg["id"]).map_err(McpError::Transport)?,
    };
    if let Some(err) = body.get("error").filter(|e| !e.is_null()) {
        return Err(McpError::Protocol(err.to_string()));
    }
    if msg["method"].as_str() == Some("initialize") {
        *t.session.lock().unwrap_or_else(|e| e.into_inner()) = new_session_id;
    }
    Ok(body["result"].clone())
}

impl Transport for McpHttpTransport {
    fn send(&self, msg: &Value, timeout: Duration) -> Result<Value, McpError> {
        let effective_timeout = if timeout.is_zero() { self.timeout } else { timeout };
        let (call_id, abort_rx) = self.inflight.register();
        // plan/05 §3.2 + plan/06 §3.1: 공용 HTTP 런타임(`http_pool::shared_http_runtime`)과
        // 공용 클라이언트 풀을 재사용해 매 호출 OS 스레드·Tokio 런타임·TLS 풀 생성을 제거한다.
        // 호출부가 이미 Tokio 런타임 스레드 안일 때만 격리 스레드에서 `block_on` 한다.
        let run_future = async {
            tokio::select! {
                r = mcp_http_call(self, msg, effective_timeout) => r,
                _ = async {
                    // 송신자가 신호 없이 사라진 경우(정상 종료 경로)는 중단이 아니다.
                    if abort_rx.await.is_err() {
                        std::future::pending::<()>().await;
                    }
                } => Err(McpError::Aborted),
            }
        };
        let rt = crate::http_pool::shared_http_runtime();
        let result = if tokio::runtime::Handle::try_current().is_ok() {
            std::thread::scope(|s| {
                s.spawn(|| rt.block_on(run_future))
                    .join()
                    .unwrap_or_else(|_| Err(McpError::Transport("mcp http worker thread panicked".into())))
            })
        } else {
            rt.block_on(run_future)
        };
        self.inflight.finish(call_id);
        result
    }

    fn shutdown(&self) {
        self.inflight.abort_all();
    }

    /// plan/06 §3.1: 진행 중인 모든 HTTP 호출을 즉시 끊는다(stdio 의 `abort`와 같은 범위 — 이
    /// 전송의 대기 호출 전부). 연결 상태라는 게 없는 전송이라 다음 호출은 그대로 된다.
    fn abort(&self) {
        self.inflight.abort_all();
    }

    fn take_tools_changed(&self) -> bool {
        self.tools_changed.swap(false, std::sync::atomic::Ordering::SeqCst)
    }

    fn mark_tools_changed(&self) {
        self.tools_changed.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

// ---------------------------------------------------------------- 생명주기

/// 설정의 명령·인자·환경 변수·주소·헤더에 풀리지 않은 `${NAME}` 이 있으면 그 이름들을 알리는 문구
/// (없으면 빈 문자열). `${NAME:-기본값}` 과 `${CLAUDE_PLUGIN_ROOT}` 같은 내장 변수는 제외한다.
fn unresolved_placeholder_hint(cfg: &McpServerConfig) -> String {
    let mut names: Vec<String> = Vec::new();
    let mut scan = |text: &str| {
        let mut rest = text;
        while let Some(start) = rest.find("${") {
            let after = &rest[start + 2..];
            let Some(end) = after.find('}') else { break };
            let expr = &after[..end];
            let name = expr.trim();
            if !expr.contains(":-")
                && !name.is_empty()
                && !matches!(name, "CLAUDE_PLUGIN_ROOT" | "WORKSPACE_ROOT" | "workspaceFolder")
                && !names.iter().any(|n| n == name)
            {
                names.push(name.to_string());
            }
            rest = &after[end + 1..];
        }
    };
    scan(&cfg.command);
    scan(&cfg.url);
    cfg.args.iter().for_each(|a| scan(a));
    cfg.env.iter().for_each(|(_, v)| scan(v));
    cfg.headers.iter().for_each(|(_, v)| scan(v));
    if names.is_empty() {
        return String::new();
    }
    let list = names.join(", ");
    crate::i18n::tr(
        &format!(" — 환경 변수 {list} 이(가) 설정되어 있지 않아 값이 비어 있을 수 있습니다."),
        &format!(" — environment variable(s) {list} may not be set, so the value was left as written."),
    )
}

/// 서버 설정의 명령·인자·주소·환경 변수·헤더 값에 있는 `${VAR}`·`${VAR:-기본값}`·`${WORKSPACE_ROOT}` 를 푼다.
/// 풀지 못한 변수는 글자 그대로 남는다(`unresolved_placeholder_hint` 가 사유에 알린다). 승인 지문은 원문으로 만든다.
pub(crate) fn expand_server_placeholders(cfg: &McpServerConfig, workspace: &Path) -> McpServerConfig {
    let ex = |text: &str| crate::claude_compat::expand_placeholders(text, None, workspace);
    let mut out = cfg.clone();
    out.command = ex(&cfg.command);
    out.url = ex(&cfg.url);
    out.args = cfg.args.iter().map(|a| ex(a)).collect();
    out.env = cfg.env.iter().map(|(k, v)| (k.clone(), ex(v))).collect();
    out.headers = cfg.headers.iter().map(|(k, v)| (k.clone(), ex(v))).collect();
    out
}

/// 서버 상태.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpState {
    Disabled,
    Configured,
    Connecting,
    Ready,
    Failed,
}

impl McpState {
    pub fn as_str(self) -> &'static str {
        match self {
            McpState::Disabled => "disabled",
            McpState::Configured => "configured",
            McpState::Connecting => "connecting",
            McpState::Ready => "ready",
            McpState::Failed => "failed",
        }
    }
}

/// 서버별 연결 · 상태 관리.
pub struct McpLifecycle {
    pub name: String,
    pub state: McpState,
    // BUG-111: `Arc` — 취소 가능한 호출을 `tokio::task::spawn_blocking`(`'static` 필요)으로 돌리려면
    // 호출부가 클라이언트의 값 있는 핸들을 하나 복제해 들고 갈 수 있어야 한다. `McpClient`의
    // 메서드는 전부 `&self`라 `Arc` 로 감싸도 뜻이 안 바뀐다.
    client: Option<Arc<McpClient>>,
    pub tools: Vec<Value>,
    pub error: Option<String>,
    connected_at: Option<std::time::Instant>,
}

impl McpLifecycle {
    pub fn new(name: &str) -> Self {
        McpLifecycle {
            name: name.to_string(),
            state: McpState::Configured,
            client: None,
            tools: Vec::new(),
            error: None,
            connected_at: None,
        }
    }

    /// `cfg` 로 연결한다 — initialize → tools/list.
    pub fn connect(&mut self, cfg: &McpServerConfig, cwd: &Path) -> Result<(), McpError> {
        self.connect_abortable(cfg, cwd, &std::sync::atomic::AtomicBool::new(false))
    }

    /// `connect` 와 같고, `stop` 이 켜지면 서버의 응답을 기다리는 요청을 깨운다.
    pub fn connect_abortable(&mut self, cfg: &McpServerConfig, cwd: &Path, stop: &std::sync::atomic::AtomicBool) -> Result<(), McpError> {
        let result = self.connect_inner(cfg, cwd, stop);
        // 안내는 푼 뒤의 설정으로 만든다 — 원문으로 만들면 이미 풀린 변수도 "설정되어 있지 않다" 고 알린다.
        let expanded = expand_server_placeholders(cfg, cwd);
        let cfg = &expanded;
        // 풀지 못한 `${NAME}` 이 남아 있으면(환경 변수 없음) 연결 실패의 흔한 원인이다 — 사유에 알려 준다(plan/16 SM-16).
        let formatted = match result {
            Err(McpError::Transport(msg)) => Err(McpError::Transport(format!("{msg}{}", unresolved_placeholder_hint(cfg)))),
            Err(McpError::Protocol(msg)) => Err(McpError::Protocol(format!("{msg}{}", unresolved_placeholder_hint(cfg)))),
            Err(McpError::Timeout) => {
                let hint = unresolved_placeholder_hint(cfg);
                Err(if hint.is_empty() { McpError::Timeout } else { McpError::Transport(format!("{}{hint}", McpError::Timeout.msg())) })
            }
            other => other,
        };
        if let Err(ref e) = formatted {
            self.state = McpState::Failed;
            self.error = Some(e.msg());
        }
        formatted
    }

    fn connect_inner(&mut self, cfg: &McpServerConfig, cwd: &Path, stop: &std::sync::atomic::AtomicBool) -> Result<(), McpError> {
        // `config.json` 의 서버는 `${VAR}`·`${WORKSPACE_ROOT}` 가 글자 그대로 남아 있다 — 띄우기 직전에 푼다(plan/41 Q-21).
        let expanded = expand_server_placeholders(cfg, cwd);
        let cfg = &expanded;
        self.state = McpState::Connecting;
        self.error = None;
        let transport: Box<dyn Transport> = match cfg.transport.as_str() {
            "stdio" => Box::new(McpStdioTransport::spawn(
                &cfg.command,
                &cfg.args,
                cwd,
                &cfg.env,
            )?),
            "http" => Box::new(McpHttpTransport::new_with_headers(
                &cfg.url,
                DEFAULT_TIMEOUT,
                &cfg.headers,
            )?),
            other => return Err(McpError::Protocol(format!("unknown transport: {other}"))),
        };
        // BUG-102: 여기서 실제 서버로 매 호출을 보낸다 — 서버별 `requestTimeoutMs` 가 있으면 그 값을 쓴다.
        // 이전에는 이 자리가 항상 `DEFAULT_TIMEOUT`(30초)으로 고정돼, 앱이 호스트로 서버를 띄워 둔
        // 경우든 직접 연결하는 경우든 느린 도구 호출이 설정과 무관하게 약 30초에서 끊겼다.
        let request_timeout = cfg
            .request_timeout_ms
            .filter(|&ms| ms > 0)
            .map(Duration::from_millis)
            .unwrap_or(DEFAULT_TIMEOUT);
        // 초기 프로세스 기동·핸드셰이크에는 최소 5초 여유를 주고, 연결 후 도구 호출부터 설정된 request_timeout 을 적용한다.
        let mut client = McpClient::new(transport, request_timeout.max(Duration::from_secs(5)));
        let done = std::sync::atomic::AtomicBool::new(false);
        let handshake = std::thread::scope(|scope| {
            scope.spawn(|| {
                use std::sync::atomic::Ordering::SeqCst;
                while !done.load(SeqCst) {
                    if stop.load(SeqCst) {
                        client.abort();
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
            });
            let result = client.initialize().and_then(|_| client.list_tools());
            done.store(true, std::sync::atomic::Ordering::SeqCst);
            result
        });
        let tools = match handshake {
            Ok(tools) => tools,
            // 서버가 stderr 에 남긴 원인(없는 모듈·키 누락 등)을 사유에 붙인다. 오류 종류는 그대로 둔다.
            Err(McpError::Timeout) => {
                let detail = client.diagnostics();
                return Err(if detail.is_empty() { McpError::Timeout } else { McpError::Transport(format!("{}{detail}", McpError::Timeout.msg())) });
            }
            Err(McpError::Transport(msg)) if !msg.contains(" — stderr: ") => {
                let detail = client.diagnostics();
                return Err(McpError::Transport(format!("{msg}{detail}")));
            }
            Err(e) => return Err(e),
        };
        client.set_timeout(request_timeout);
        self.tools = tools;
        self.client = Some(Arc::new(client));
        self.state = McpState::Ready;
        self.connected_at = Some(std::time::Instant::now());
        Ok(())
    }

    /// 이미 핸드셰이크까지 끝낸 `Arc<McpClient>`를 그대로 붙인다 — `attach`와 달리 호출부가
    /// `McpClient::new`+`initialize`+`list_tools`를 **이미 전역 락 밖에서** 끝낸 결과를 넣을 때
    /// 쓴다(`p15_mcp_skill.rs`가 skill_mcp_start 를 취소 가능하게 만들며 신설, 2026-12-04).
    pub(crate) fn attach_client(&mut self, client: Arc<McpClient>, tools: Vec<Value>) {
        self.client = Some(client);
        self.tools = tools;
        self.error = None;
        self.state = McpState::Ready;
        self.connected_at = Some(std::time::Instant::now());
    }

    /// 이미 준비된 연결(호스트가 띄운 서버)을 붙인다.
    pub(crate) fn attach(&mut self, transport: Box<dyn Transport>, tools: Vec<Value>) {
        self.client = Some(Arc::new(McpClient::new(transport, DEFAULT_TIMEOUT)));
        self.tools = tools;
        self.error = None;
        self.state = McpState::Ready;
        self.connected_at = Some(std::time::Instant::now());
    }

    /// 서버가 도구 목록이 바뀌었다고 알렸으면 다시 받는다. 목록이 실제로 달라졌을 때만 `true`.
    pub fn refresh_tools_if_changed(&mut self) -> bool {
        let Some(client) = &self.client else {
            return false;
        };
        if !client.take_tools_changed() {
            return false;
        }
        match client.list_changed_tools() {
            Ok(tools) if tools != self.tools => {
                self.tools = tools;
                true
            }
            _ => false,
        }
    }

    /// 연결이 살아 있는가.
    pub fn alive(&self) -> bool {
        self.client.as_ref().is_some_and(|client| client.transport.alive())
    }

    /// `tools/call` — ready 상태에서만.
    pub fn call(&self, tool: &str, args: &Value) -> Result<Value, McpError> {
        match &self.client {
            Some(c) => c.call_tool(tool, args),
            None => Err(McpError::NotReady),
        }
    }

    /// BUG-111: 지금 블로킹 중인 호출(있다면)을 즉시 깨운다. `execute_bridge_tool_cancellable`
    /// 호출부가 중지 신호를 받았을 때 쓴다.
    pub fn abort_call(&self) {
        if let Some(c) = &self.client {
            c.abort();
        }
    }

    /// `tokio::task::spawn_blocking`(`'static` 필요)으로 호출을 떼어내려면 값 있는 핸들이
    /// 필요하다 — 저렴한 `Arc` 복제.
    pub fn client_handle(&self) -> Option<Arc<McpClient>> {
        self.client.clone()
    }

    /// plan/06 §3.3: 연결된 클라이언트를 이 생명주기에서 **종료하지 않고** 떼어 낸다 — 소유권을
    /// `mcp_pool::McpTransportPool`로 넘길 때 쓴다(이후 `close()`가 그 프로세스를 죽이지 않게).
    pub(crate) fn detach_client(&mut self) -> Option<Arc<McpClient>> {
        let client = self.client.take();
        self.state = McpState::Configured;
        self.connected_at = None;
        client
    }

    pub fn close(&mut self) {
        if let Some(c) = self.client.take() {
            c.shutdown();
        }
        self.state = McpState::Configured;
        self.tools.clear();
        self.connected_at = None;
    }

    pub(crate) fn process_id(&self) -> Option<u32> {
        self.client.as_ref().and_then(|c| c.process_id())
    }

    /// `close` 와 같되 서버가 스스로 끝낼 시간을 준다.
    pub(crate) fn close_gently(&mut self, wait: Duration) {
        if let Some(c) = &self.client {
            c.transport.shutdown_gently(wait);
        }
        self.close();
    }

    /// 연결 시간 반환.
    pub fn connected_at(&self) -> Option<std::time::Instant> {
        self.connected_at
    }

    /// 연결 시간(초) 반환.
    pub fn uptime(&self) -> u64 {
        match self.connected_at {
            Some(t) => t.elapsed().as_secs(),
            None => 0,
        }
    }

    pub fn is_ready(&self) -> bool {
        self.state == McpState::Ready
    }
}

// ---------------------------------------------------------------- 설정

/// MCP 서버 설정 — `integrations.mcp.servers` 의 항목.
fn default_true() -> bool {
    true
}

/// `env` · `headers` 역직렬화 — `[["K","V"]]` 배열과 `{"K":"V"}` 객체(Claude Code / VS Code 형식) 모두 수용.
fn deserialize_kv_map_or_pairs<'de, D>(deserializer: D) -> Result<Vec<(String, String)>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::Deserialize;
    let val = Value::deserialize(deserializer)?;
    Ok(parse_kv_value(&val))
}

pub fn parse_kv_value(val: &Value) -> Vec<(String, String)> {
    match val {
        Value::Array(arr) => arr
            .iter()
            .filter_map(|item| {
                let pair = item.as_array()?;
                if pair.len() >= 2 {
                    Some((
                        pair[0].as_str()?.to_string(),
                        pair[1]
                            .as_str()
                            .map(String::from)
                            .unwrap_or_else(|| pair[1].to_string()),
                    ))
                } else {
                    None
                }
            })
            .collect(),
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            keys.into_iter()
                .filter_map(|k| {
                    let v = map.get(k)?;
                    let s = match v {
                        Value::String(s) => s.clone(),
                        Value::Number(n) => n.to_string(),
                        Value::Bool(b) => b.to_string(),
                        _ => return None,
                    };
                    Some((k.clone(), s))
                })
                .collect()
        }
        _ => Vec::new(),
    }
}

#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct McpServerConfig {
    #[serde(alias = "id")]
    pub name: String,
    #[serde(default)]
    pub label: Option<String>,
    /// `stdio` · `http` (`type` 별칭 및 `sse`/`streamable-http` 호환).
    #[serde(alias = "type")]
    pub transport: String,
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_kv_map_or_pairs")]
    pub env: Vec<(String, String)>,
    #[serde(default, deserialize_with = "deserialize_kv_map_or_pairs")]
    pub headers: Vec<(String, String)>,
    #[serde(default)]
    pub url: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default, alias = "timeoutMs", alias = "timeout")]
    pub request_timeout_ms: Option<u64>,
    /// 원본 schema 의 관리형 메타데이터 — 사용자 정의 서버는 이 필드들을 갖지 않는다.
    /// preflight 전체(digest 고정·금지 런처·작업공간 신뢰)가 이 판정 뒤에 있다: 가장
    /// 신뢰할 수 있는 정의에만 적용하고 가장 낮은 것에는 적용하지 않기 위한 것이다.
    #[serde(default)]
    pub managed: Option<bool>,
    #[serde(default)]
    pub catalog_id: Option<String>,
    #[serde(default)]
    pub execution_zone: Option<String>,
    #[serde(default)]
    pub policy: Option<McpServerPolicy>,
    /// 앱이 이 서버를 앱과 함께 켜고 쉴 때도 끄지 않는다(`mcp_host`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep_running: Option<bool>,
}

/// 작업 폴더가 정의한 서버의 승인 항목 — 실행 내용을 바꾸는 값이 모두 지문에 들어간다.
fn workspace_item(config: &McpServerConfig, source: &str) -> crate::exec_trust::ExecItem {
    let joined = |pairs: &[(String, String)]| {
        let mut lines: Vec<String> = pairs.iter().map(|(k, v)| format!("{k}={v}")).collect();
        lines.sort();
        lines.join("\n")
    };
    let args = config.args.join("\u{1f}");
    // 환경 변수 값은 비밀일 수 있으므로 카드에는 이름만 싣는다.
    let env_names: Vec<&str> = config.env.iter().map(|(k, _)| k.as_str()).collect();
    let mut detail = if config.url.trim().is_empty() {
        format!("{} {}", config.command, config.args.join(" ")).trim().to_string()
    } else {
        config.url.clone()
    };
    if !env_names.is_empty() {
        detail.push_str(&format!(" (환경 변수: {})", env_names.join(", ")));
    }
    crate::exec_trust::ExecItem::new(
        crate::exec_trust::ExecKind::McpServer,
        &config.name,
        &detail,
        &source.replace('\\', "/"),
        &[
            &config.transport,
            &config.command,
            &args,
            &joined(&config.env),
            &config.url,
            &joined(&config.headers),
        ],
    )
}

/// 원본 `McpServerConfig.policy`.
#[derive(Debug, Clone, Default, serde::Deserialize, serde::Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct McpServerPolicy {
    #[serde(default)]
    pub read_only: Option<bool>,
    /// `none` · `local` · `remote`.
    #[serde(default)]
    pub network: Option<String>,
    #[serde(default)]
    pub allow_uploads: Option<bool>,
    #[serde(default)]
    pub allow_external_urls: Option<bool>,
    #[serde(default)]
    pub telemetry_disabled: Option<bool>,
}

impl Default for McpServerConfig {
    fn default() -> Self {
        McpServerConfig {
            name: String::new(),
            label: None,
            transport: "stdio".into(),
            command: String::new(),
            args: Vec::new(),
            env: Vec::new(),
            headers: Vec::new(),
            url: String::new(),
            enabled: true,
            request_timeout_ms: None,
            managed: None,
            catalog_id: None,
            execution_zone: None,
            policy: None,
            keep_running: None,
        }
    }
}

impl McpServerConfig {
    /// 유효성 — 이름 · transport · (command|url).
    pub fn validate(&self) -> Result<(), String> {
        if self.name.trim().is_empty() {
            return Err("mcp server name is empty".into());
        }
        match self.transport.as_str() {
            "stdio" => {
                if self.command.trim().is_empty() {
                    return Err(format!("mcp server {} has no command", self.name));
                }
            }
            "http" => {
                if self.url.trim().is_empty() {
                    return Err(format!("mcp server {} has no url", self.name));
                }
            }
            other => return Err(format!("mcp server {} has unknown transport: {other}", self.name)),
        }
        Ok(())
    }
}

// ---------------------------------------------------------------- 매니저

/// 연결에 실패한 서버를 언제 다시 시도할지(`BUG-124-002`). 다음 지시에서 한 번 바로 시도하고, 계속 실패하면
/// 30초부터 두 배씩(최대 10분) 늘린다 — 응답 없는 서버가 지시마다 제한 시간을 잡아먹지 않게.
#[derive(Debug, Default)]
pub struct McpRetry {
    failed: HashMap<String, (u32, u64, std::time::Instant)>,
}

impl McpRetry {
    /// 사용자가 접속을 중지했다 — 곧바로 이어지는 지시가 같은 서버를 또 기다리지 않게, 두 번 실패한 것으로 친다.
    pub fn stopped(&mut self, name: &str, turn: u64) {
        self.failed(name, turn);
        self.failed(name, turn);
    }

    /// `turn` 번째 지시에서 `name` 연결에 실패했다.
    pub fn failed(&mut self, name: &str, turn: u64) {
        let failures = self.failed.get(name).map_or(0, |f| f.0) + 1;
        let wait = match failures {
            1 => 0,
            n => (30u64 << (n - 2).min(5)).min(600),
        };
        let not_before = std::time::Instant::now() + Duration::from_secs(wait);
        self.failed.insert(name.to_string(), (failures, turn, not_before));
    }

    /// `turn` 번째 지시를 시작할 때 다시 연결해 볼 서버(실패한 바로 그 지시에서는 다시 시도하지 않는다).
    pub fn due(&self, turn: u64) -> Vec<String> {
        let now = std::time::Instant::now();
        let mut names: Vec<String> = self
            .failed
            .iter()
            .filter(|(_, (_, failed_turn, not_before))| turn > *failed_turn && now >= *not_before)
            .map(|(name, _)| name.clone())
            .collect();
        names.sort();
        names
    }

    pub fn forget(&mut self, name: &str) {
        self.failed.remove(name);
    }

    pub fn clear(&mut self) {
        self.failed.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.failed.is_empty()
    }
}

/// 설정 기반 정적 상태 — 서버 목록 · 상태.
pub struct McpManager {
    configs: Vec<McpServerConfig>,
    pub lifecycles: HashMap<String, McpLifecycle>,
    preflight: HashMap<String, McpPreflightResult>,
    /// 작업 폴더의 파일이 정의한 서버(이름 → 승인 항목). 승인 없이는 띄우지 않는다.
    workspace_items: HashMap<String, crate::exec_trust::ExecItem>,
}

impl McpServerConfig {
    /// Connect Code 배열 항목과 Claude Code 맵 항목(`{"type":"sse","disabled":true,"env":{...}}`)을
    /// 동일한 `McpServerConfig` 로 정규화한다.
    pub fn from_flexible_value(
        v: &Value,
        fallback_name: Option<&str>,
        default_timeout: Option<u64>,
    ) -> Option<Self> {
        let mut cleaned = v.clone();
        if let Some(map) = cleaned.as_object_mut() {
            // `#[serde(alias = "id")]` · `alias = "type"` · `alias = "timeoutMs"` 는
            // 원본 키와 별칭 키가 한 객체에 같이 들어오면 `duplicate field` 오류를 낸다.
            let has_non_empty = |m: &serde_json::Map<String, Value>, k: &str| {
                m.get(k)
                    .and_then(|val| val.as_str())
                    .map(|s| !s.trim().is_empty())
                    .unwrap_or(false)
            };
            if has_non_empty(map, "name") {
                map.remove("id");
            } else if map.contains_key("id") {
                map.remove("name");
            }
            if has_non_empty(map, "transport") {
                map.remove("type");
            } else if map.contains_key("type") {
                map.remove("transport");
            }
            let timeout_val = ["requestTimeoutMs", "timeoutMs", "timeout"]
                .iter()
                .find_map(|k| map.get(*k).filter(|val| !val.is_null()).cloned());
            map.remove("requestTimeoutMs");
            map.remove("timeoutMs");
            map.remove("timeout");
            if let Some(tv) = timeout_val {
                map.insert("requestTimeoutMs".to_string(), tv);
            }
        }
        let mut cfg: McpServerConfig = serde_json::from_value(cleaned).ok()?;
        if cfg.name.trim().is_empty() {
            if let Some(fb) = fallback_name {
                cfg.name = fb.trim().to_string();
            }
        }
        // `disabled: true` 가 명시되어 있고 `enabled` 가 명시되지 않았으면 비활성화.
        if v.get("disabled").and_then(|d| d.as_bool()) == Some(true) && v.get("enabled").is_none() {
            cfg.enabled = false;
        }
        // `transport`/`type` 정규화: `sse` · `streamable-http` → `http`; 비어 있으면 `url`/`command` 로 추론.
        let has_explicit_transport = v.get("transport").is_some() || v.get("type").is_some();
        let norm_t = cfg.transport.trim().to_lowercase();
        cfg.transport = match norm_t.as_str() {
            "stdio" => {
                if !has_explicit_transport && !cfg.url.trim().is_empty() && cfg.command.trim().is_empty() {
                    "http".to_string()
                } else {
                    "stdio".to_string()
                }
            }
            "http" | "sse" | "streamable-http" | "streamablehttp" => "http".to_string(),
            "" => {
                if !cfg.url.trim().is_empty() && cfg.command.trim().is_empty() {
                    "http".to_string()
                } else {
                    "stdio".to_string()
                }
            }
            other => other.to_string(),
        };
        if cfg.request_timeout_ms.is_none() {
            cfg.request_timeout_ms = default_timeout;
        }
        Some(cfg)
    }

    /// 배열(`[{...}]`) 또는 맵(`{"name": {...}}`) 형태의 MCP 서버 정의를 파싱한다.
    pub fn parse_list_or_map(v: &Value, default_timeout: Option<u64>) -> Vec<Self> {
        match v {
            Value::Array(arr) => arr
                .iter()
                .filter_map(|item| Self::from_flexible_value(item, None, default_timeout))
                .collect(),
            Value::Object(map) => {
                let mut keys: Vec<&String> = map.keys().collect();
                keys.sort();
                keys.into_iter()
                    .filter_map(|k| {
                        let item = map.get(k)?;
                        if !item.is_object() {
                            return None;
                        }
                        Self::from_flexible_value(item, Some(k), default_timeout)
                    })
                    .collect()
            }
            _ => Vec::new(),
        }
    }
}

impl McpManager {
    /// 설정 JSON(`integrations.mcp.*` · `mcp.*` · `mcpServers`)에서 만든다.
    /// 배열 형식과 Claude Code 객체 맵 형식을 모두 동일하게 수용한다.
    pub fn from_settings(settings: &Value) -> Self {
        let mut mgr = McpManager {
            configs: if Self::enabled_in(settings) { Self::configured_in(settings) } else { Vec::new() },
            lifecycles: HashMap::new(),
            preflight: HashMap::new(),
            workspace_items: HashMap::new(),
        };
        mgr.refresh_states();
        mgr
    }

    /// 설정이 MCP 를 켜 두었는가 — 레거시 키 `mcp.enabled` 도 본다(plan/16 SM-10).
    pub fn enabled_in(settings: &Value) -> bool {
        settings["integrations"]["mcp"]["enabled"]
            .as_bool()
            .or_else(|| settings["mcp"]["enabled"].as_bool())
            .unwrap_or(true)
    }

    /// 설정에 적힌 서버 — 꺼 둔 것도 담는다. 이름이 같으면 먼저 읽는 키의 것만 남긴다.
    pub fn configured_in(settings: &Value) -> Vec<McpServerConfig> {
        let default_timeout = settings["integrations"]["mcp"]["defaultRequestTimeoutMs"]
            .as_u64()
            .or_else(|| settings["mcp"]["defaultRequestTimeoutMs"].as_u64());
        let mut configs: Vec<McpServerConfig> = Vec::new();
        for candidate in [
            &settings["integrations"]["mcp"]["servers"],
            &settings["integrations"]["mcp"]["mcpServers"],
            &settings["mcp"]["servers"],
            &settings["mcp"]["mcpServers"],
            &settings["mcpServers"],
        ] {
            for cfg in McpServerConfig::parse_list_or_map(candidate, default_timeout) {
                if !cfg.name.is_empty()
                    && !configs.iter().any(|c| c.name.eq_ignore_ascii_case(&cfg.name))
                {
                    configs.push(cfg);
                }
            }
        }
        configs
    }

    /// 설정 JSON + Claude Code 호환 계층(`.mcp.json`, `.claude/settings*.json`,
    /// `~/.claude.json`, 플러그인/등록 애드온)을 합쳐 `McpManager` 를 생성한다.
    /// 동일 이름 서버는 Connect Code 설정이 우선한다.
    pub fn from_settings_and_workspace(settings: &Value, cwd: &Path) -> Self {
        let mut mgr = Self::from_settings(settings);
        if !Self::enabled_in(settings) {
            return mgr;
        }
        let default_timeout = settings["integrations"]["mcp"]["defaultRequestTimeoutMs"].as_u64();
        let claude_entries = crate::claude_compat::discover_claude_mcp_servers_scoped(cwd, None, crate::claude_compat::Scope::of(settings));
        // (설정, 정의 파일, 작업 폴더에서 왔는가)
        let mut extra: Vec<(McpServerConfig, String, bool)> = claude_entries
            .into_iter()
            .map(|mut e| {
                if e.config.request_timeout_ms.is_none() {
                    e.config.request_timeout_ms = default_timeout;
                }
                // SEC-C04: 작업공간 파일에서 발견된 애드온/플러그인/등록 목록은 source_path 위치와 무관하게 승인 대상.
                let from_workspace = e.from_workspace_origin
                    || e.source.starts_with("registered")
                    || crate::exec_trust::is_inside(cwd, Path::new(&e.source_path));
                (e.config, e.source_path, from_workspace)
            })
            .collect();
        // integrations.plugins.paths 에 등록된 플러그인/마켓플레이스의 `.mcp.json` / `mcpServers` 도 병합.
        {
            let resolved_paths = crate::claude_compat::active_plugin_paths(cwd, settings);
            if !resolved_paths.is_empty() {
                let mut loader = crate::plugin::PluginLoader::new();
                for plugin in loader.load(&resolved_paths).loaded {
                    let root = plugin.root_directory.as_deref().map(Path::new);
                    for mp in &plugin.mcp_config_paths {
                        let p = Path::new(mp);
                        if let Ok(raw) = std::fs::read_to_string(p) {
                            for mut e in crate::claude_compat::parse_claude_mcp_json(
                                &raw,
                                root.or(p.parent()),
                                cwd,
                                p,
                                &format!("plugin:{}", plugin.name),
                            ) {
                                if e.config.request_timeout_ms.is_none() {
                                    e.config.request_timeout_ms = default_timeout;
                                }
                                let from_workspace = crate::exec_trust::is_inside(cwd, p);
                                extra.push((e.config, mp.clone(), from_workspace));
                            }
                        }
                    }
                    // 매니페스트에 인라인으로 적힌 서버 정의도 같은 규칙으로 합친다(plan/43 R-15).
                    if !plugin.inline_mcp_servers.is_empty() {
                        let manifest_path = root
                            .map(|r| {
                                let meta = r.join(".claude-plugin").join("plugin.json");
                                if meta.is_file() { meta } else { r.join("plugin.json") }
                            })
                            .unwrap_or_else(|| std::path::PathBuf::from("plugin.json"));
                        let from_workspace = crate::exec_trust::is_inside(cwd, &manifest_path);
                        for obj in &plugin.inline_mcp_servers {
                            let wrapped = json!({ "mcpServers": obj });
                            for mut e in crate::claude_compat::parse_claude_mcp_value(
                                &wrapped,
                                root,
                                cwd,
                                &manifest_path,
                                &format!("plugin:{}", plugin.name),
                            ) {
                                if e.config.request_timeout_ms.is_none() {
                                    e.config.request_timeout_ms = default_timeout;
                                }
                                extra.push((e.config, manifest_path.to_string_lossy().into_owned(), from_workspace));
                            }
                        }
                    }
                }
            }
        }
        for (config, source, from_workspace) in extra {
            let item = from_workspace.then(|| workspace_item(&config, &source));
            let name = config.name.clone();
            if mgr.merge_configs(vec![config]) == 1 {
                if let Some(item) = item {
                    mgr.workspace_items.insert(name, item);
                }
            }
        }
        mgr
    }

    /// 작업 폴더가 정의했고 켜져 있는 서버 — 띄우기 전에 승인이 필요하다.
    pub fn workspace_items(&self) -> Vec<(String, crate::exec_trust::ExecItem)> {
        self.configs
            .iter()
            .filter(|c| c.enabled)
            .filter_map(|c| self.workspace_items.get(&c.name).map(|i| (c.name.clone(), i.clone())))
            .collect()
    }

    /// 이번 실행에서 서버를 끈다 (승인하지 않은 서버).
    pub fn block(&mut self, name: &str) {
        for cfg in self.configs.iter_mut().filter(|c| c.name == name) {
            cfg.enabled = false;
        }
        self.refresh_states();
    }

    /// 승인 기록이 없는 작업 폴더 서버를 모두 끄고 그 이름을 돌려준다 (물을 수 없는 경로).
    pub fn block_unapproved(&mut self, workspace: &Path, trust: &crate::exec_trust::ExecTrust) -> Vec<String> {
        let blocked: Vec<String> = self
            .workspace_items()
            .into_iter()
            .filter(|(_, item)| !trust.is_trusted(workspace, item))
            .map(|(name, _)| name)
            .collect();
        for name in &blocked {
            self.block(name);
        }
        blocked
    }

    /// 다른 매니저(보통 턴 사이 재읽은 설정으로 새로 만든 임시 매니저)의 설정에 맞춘다. 새 서버는
    /// 합류시키고, 정의(명령·인자·환경 변수·헤더·전송·주소 등)가 바뀐 서버는 옛 연결을 닫고 새 정의로
    /// 바꾼다. 정의가 같은 서버는 건드리지 않는다(재연결·재시작 없음). 승인 항목(`workspace_items`)도
    /// 함께 넘어와야 다음 연결이 승인 절차를 탄다. 새로 붙어야 할 서버 이름을 돌려준다.
    ///
    /// 8차 QA(M-RT-05, 2026-12-04): `--daemon` 모드에서 턴 사이 config.json 에 새로 추가한
    /// MCP 서버가 데몬 세션 내내 반영되지 않았다.
    pub fn merge_from(&mut self, other: &McpManager) -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        let mut new_configs: Vec<McpServerConfig> = Vec::new();
        for c in &other.configs {
            let Some(existing) = self.configs.iter_mut().find(|ex| ex.name.eq_ignore_ascii_case(&c.name)) else {
                names.push(c.name.clone());
                new_configs.push(c.clone());
                continue;
            };
            if serde_json::to_value(&*existing).ok() == serde_json::to_value(c).ok() {
                continue;
            }
            // 이름의 대소문자만 바뀌어도 생명주기·승인 항목의 키를 새 이름에 맞춘다.
            let old = std::mem::replace(existing, c.clone());
            if let Some(mut lifecycle) = self.lifecycles.remove(&old.name) {
                lifecycle.close();
            }
            self.workspace_items.remove(&old.name);
            names.push(c.name.clone());
        }
        self.merge_configs(new_configs);
        for name in &names {
            if let Some(item) = other.workspace_items.get(name) {
                self.workspace_items.insert(name.clone(), item.clone());
            }
        }
        self.refresh_states();
        names
    }

    /// `current`(새로 읽은 설정)에서 꺼졌거나 사라진 서버를 닫고 목록에서 뺀다. 뺀 이름을 돌려준다 —
    /// 다시 켜면 `merge_from` 이 새 서버로 합류시킨다.
    pub fn retire_missing(&mut self, current: &McpManager) -> Vec<String> {
        let gone: Vec<String> = self
            .configs
            .iter()
            .filter(|c| c.enabled && !current.configs.iter().any(|n| n.enabled && n.name.eq_ignore_ascii_case(&c.name)))
            .map(|c| c.name.clone())
            .collect();
        for name in &gone {
            if let Some(mut lifecycle) = self.lifecycles.remove(name) {
                lifecycle.close();
            }
            self.configs.retain(|c| &c.name != name);
            self.workspace_items.remove(name);
        }
        gone
    }

    /// 추가 MCP 서버 설정을 병합한다(이름이 이미 존재하면 기존 설정 우선). 추가된 수 반환.
    pub fn merge_configs(&mut self, extra: Vec<McpServerConfig>) -> usize {
        let mut added = 0;
        for cfg in extra {
            if self.configs.iter().any(|c| c.name.eq_ignore_ascii_case(&cfg.name)) {
                continue;
            }
            self.configs.push(cfg);
            added += 1;
        }
        if added > 0 {
            self.refresh_states();
        }
        added
    }

    /// 서버별 상태 계산 — disabled/invalid/configured.
    pub fn refresh_states(&mut self) {
        for cfg in &self.configs {
            let lc = self
                .lifecycles
                .entry(cfg.name.clone())
                .or_insert_with(|| McpLifecycle::new(&cfg.name));
            if !cfg.enabled {
                lc.close();
                lc.state = McpState::Disabled;
                lc.error = None;
            } else if lc.state != McpState::Ready {
                match cfg.validate() {
                    Ok(()) => {
                        if lc.state == McpState::Failed {
                            lc.state = McpState::Configured;
                        }
                    }
                    Err(e) => {
                        lc.state = McpState::Failed;
                        lc.error = Some(e);
                    }
                }
            }
        }
    }

    /// `name` 서버 연결.
    ///
    /// 관리형(카탈로그) 서버는 preflight 를 통과해야 한다 — 원본 `McpLifecycle` 가
    /// 바로 그 순서다 (실패 시 spawn 하지 않고 상태를 남긴다). 사용자 정의 서버는
    /// 이 규칙의 대상이 아니다 — 원본도 그렇다 ("가정하지 않는다").
    pub fn connect(&mut self, name: &str, cwd: &Path) -> Result<(), McpError> {
        let Some(cfg) = self.begin_connect(name)? else {
            return Ok(());
        };
        self.lifecycles.get_mut(name).unwrap().connect(&cfg, cwd)
    }

    /// 따로 접속한 결과를 넣는다.
    pub fn finish_connect(&mut self, name: &str, lifecycle: McpLifecycle) {
        self.lifecycles.insert(name.to_string(), lifecycle);
    }

    /// `connect` 와 같고, `stop` 이 켜지면 서버의 응답을 기다리지 않고 끝낸다.
    pub(crate) fn connect_abortable(&mut self, name: &str, cwd: &Path, stop: &std::sync::atomic::AtomicBool) -> Result<(), McpError> {
        let Some(cfg) = self.begin_connect(name)? else {
            return Ok(());
        };
        let lifecycle = self.lifecycles.get_mut(name).ok_or(McpError::NotReady)?;
        lifecycle.connect_abortable(&cfg, cwd, stop)
    }

    /// 접속의 앞부분 — 띄워도 되는지 판정한다. 앱이 띄운 서버는 여기서 붙이고 `None` 을, 그 밖에는
    /// 접속에 쓸 설정을 돌려준다.
    pub fn begin_connect(&mut self, name: &str) -> Result<Option<McpServerConfig>, McpError> {
        let cfg = self
            .configs
            .iter()
            .find(|c| c.name == name)
            .ok_or_else(|| McpError::Protocol(format!("no mcp server: {name}")))?;
        if !cfg.enabled {
            return Err(McpError::Protocol(format!("mcp server disabled: {name}")));
        }
        // 앱이 서버를 띄워 두는 실행에서는 여기서 아무것도 띄우지 않는다.
        if let Some(link) = crate::mcp_host::link(name) {
            let lc = self.lifecycles.get_mut(name).unwrap();
            return match link {
                crate::mcp_host::Link::Ready { transport, tools } => {
                    lc.attach(transport, tools);
                    Ok(None)
                }
                crate::mcp_host::Link::Unavailable(reason) => {
                    lc.state = McpState::Failed;
                    lc.error = Some(reason.clone());
                    Err(McpError::Protocol(reason))
                }
            };
        }
        // 관리형 서버만 preflight 를 통과한다 — 사용자 정의 서버는 이 규칙의 대상이
        // 아니다 (원본도 `if (server.managed)` 안에서만 부른다). 통과하면 사이드카
        // 해석이 준 런처로 시작하고, 준비되지 않은 항목은 spawn 하지 않는다.
        let launch = match cfg {
            c if is_builtin_mcp_server(c) => {
                let pre = preflight_mcp_server(c, None);
                self.preflight.insert(name.to_string(), pre.clone());
                if pre.status != McpPreflightStatus::Ready {
                    return Err(McpError::Protocol(format!("preflight {}: {}", pre.status.as_str(), pre.reason)));
                }
                // 인프로세스로 준비된 항목은 여기서 로드할 JS 경로가 없다
                // (`load_packaged_node_sidecar` 는 항상 None) — 준비된 것이 아니라고 말한다.
                Some(pre.launch.clone().ok_or_else(|| {
                    McpError::Protocol(format!("{name}: in-process only, and this build has no in-process loader"))
                })?)
            }
            _ => None,
        };
        Ok(Some(match launch {
            Some(l) => launch_config(cfg, &l),
            None => cfg.clone(),
        }))
    }

    /// 원본 `status()` 가 각 서버에 싣는 `preflight` 필드 — 남지 않은 이유가 그것이다.
    pub fn preflight_status(&self, name: &str) -> Option<&McpPreflightResult> {
        self.preflight.get(name)
    }

    /// `name` 서버 상태.
    pub fn state(&self, name: &str) -> McpState {
        self.lifecycles
            .get(name)
            .map(|l| l.state.clone())
            .unwrap_or(McpState::Disabled)
    }

    /// 전체 상태 요약.
    pub fn states(&self) -> Vec<Value> {
        self.lifecycles
            .values()
            .map(|l| {
                json!({
                    "name": l.name,
                    "state": l.state.as_str(),
                    "tools": l.tools.len(),
                    "error": l.error,
                    "preflight": self.preflight.get(&l.name).map(|p| p.status.as_str()),
                })
            })
            .collect()
    }

    pub fn config(&self, name: &str) -> Option<&McpServerConfig> {
        self.configs.iter().find(|c| c.name == name)
    }

    /// 설정된 서버 목록.
    pub fn configs(&self) -> &[McpServerConfig] {
        &self.configs
    }

    pub fn close_all(&mut self) {
        for lc in self.lifecycles.values_mut() {
            lc.close();
        }
    }

    /// `close_all` 과 같되 서버가 스스로 끝낼 시간을 준다.
    pub(crate) fn close_all_gently(&mut self, wait: Duration) {
        for lc in self.lifecycles.values_mut() {
            lc.close_gently(wait);
        }
    }
}

// ---------------------------------------------------------------- 브리지

/// 함수 이름에 안전한 문자만 남긴다 — OpenAI 호환 서버 다수가 `^[A-Za-z0-9_-]+$` 만 받는다.
/// 그 밖의 문자(공백·점·한글 등)는 `_` 로 바꾸고 연속된 `_` 는 하나로 줄인다. 전부 사라지면
/// (이름이 온통 한글처럼 비 ASCII 뿐이면) 빈 이름 대신 안정적인 자리표시자를 쓴다(BUG-106).
pub(crate) fn mcp_name_slug(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut last_us = false;
    for c in s.chars() {
        if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
            out.push(c.to_ascii_lowercase());
            last_us = false;
        } else if !last_us {
            out.push('_');
            last_us = true;
        }
    }
    let trimmed = out.trim_matches('_');
    if trimmed.is_empty() {
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};
        let mut h = DefaultHasher::new();
        s.hash(&mut h);
        format!("tool_{:08x}", h.finish() as u32)
    } else {
        trimmed.to_string()
    }
}

/// MCP 도구 이름 — `mcp_<server>_<tool>` (안전한 문자만, 64자 이내). 같은 서버 안에서 이름이
/// 여럿 같은 것으로 뭉개지면 이 함수 하나만으로는 구분하지 못한다 — 여러 도구를 한 번에 다루는
/// 자리에서는 아래 `bridge_tool_names`(목록) 를 쓴다(BUG-105).
pub fn bridge_tool_name(server: &str, tool: &str) -> String {
    let base = format!("mcp_{}_{}", mcp_name_slug(server), mcp_name_slug(tool));
    base.chars().take(64).collect()
}

/// Claude Code 식 MCP 도구 이름(`mcp__<server>__<tool>`, 플러그인이면 `mcp__plugin_<plugin>_<server>__<tool>`)을
/// 이 엔진이 광고한 이름(`mcp_<server>_<tool>`)으로 풀어 준다. 플러그인(context-mode 등)의 훅·안내문이
/// 앞의 이름을 말하기 때문에 모델이 그대로 부른다.
///
/// 광고한 이름(`advertised`) 중 **정확히 하나**와 맞을 때만 돌려준다 — 짐작으로 다른 도구를 실행하면
/// 승인 카드와 실행되는 도구가 달라진다. 맞는 것이 없거나 둘 이상이면 `None`(호출부가 예전처럼 오류 안내).
pub(crate) fn resolve_claude_mcp_name<'a>(called: &str, advertised: impl Iterator<Item = &'a str>) -> Option<String> {
    let rest = called.strip_prefix("mcp__")?;
    let (server_part, tool) = rest.rsplit_once("__")?;
    if server_part.is_empty() || tool.is_empty() {
        return None;
    }
    let server_part = server_part.strip_prefix("plugin_").unwrap_or(server_part);
    // `<plugin>_<server>` 에서 서버만 남은 꼴도 후보 — 밑줄 뒤의 모든 꼬리를 시험한다.
    let mut candidates = vec![server_part];
    candidates.extend(server_part.match_indices('_').map(|(i, _)| &server_part[i + 1..]));
    let wanted: std::collections::HashSet<String> = candidates.into_iter().map(|s| bridge_tool_name(s, tool)).collect();
    let mut hits = advertised.filter(|name| wanted.contains(*name));
    let first = hits.next()?;
    hits.next().is_none().then(|| first.to_string())
}

/// 서버 하나의 도구 목록 전체를 한 번에 — 이름이 같은 것으로 뭉개지는 도구가 있으면 번호를 붙여
/// 구분한다(`_2`·`_3`, BUG-105).
pub fn bridge_tool_names(server: &str, tools: &[Value]) -> Vec<String> {
    bridge_tool_names_avoiding(|_| false, server, tools)
}

/// `bridge_tool_names` 와 같되, `taken` 인 이름(다른 서버가 먼저 가진 이름)도 번호를 붙여 피한다 —
/// `a_b` 서버의 `c` 와 `a` 서버의 `b_c` 처럼 서버가 달라도 이름은 겹친다.
pub fn bridge_tool_names_avoiding(taken: impl Fn(&str) -> bool, server: &str, tools: &[Value]) -> Vec<String> {
    let mut used: std::collections::HashSet<String> = std::collections::HashSet::new();
    tools
        .iter()
        .map(|t| {
            let base = bridge_tool_name(server, t["name"].as_str().unwrap_or("tool"));
            let mut name = base.clone();
            let mut n = 1u32;
            while used.contains(&name) || taken(&name) {
                n += 1;
                let suffix = format!("_{n}");
                let head: String = base.chars().take(64usize.saturating_sub(suffix.len())).collect();
                name = format!("{head}{suffix}");
            }
            used.insert(name.clone());
            name
        })
        .collect()
}

/// MCP 서버가 보낸 도구 설명을 2048자(문자 기준)에서 자른다 — 서버가 수십 KB 설명을 보내면 매 요청의
/// 프리필 토큰이 그만큼 늘고 KV 캐시 접두사도 커진다(plan2 P2-32, OpenClaude `MAX_MCP_DESCRIPTION_LENGTH`).
pub(crate) fn capped_tool_description(tool: &Value) -> String {
    const MAX_CHARS: usize = 2048;
    let desc = tool["description"].as_str().unwrap_or("");
    match desc.char_indices().nth(MAX_CHARS) {
        Some((end, _)) => format!("{}…", &desc[..end]),
        None => desc.to_string(),
    }
}

/// 이미 정한 이름으로 provider 도구 정의를 만든다 — `inputSchema` 를 `parameters` 로.
pub fn bridge_definition_named(name: &str, server: &str, tool: &Value) -> Value {
    let desc = capped_tool_description(tool);
    let desc = desc.as_str();
    let params = tool["inputSchema"].clone();
    json!({
        "type": "function",
        "function": {
            "name": name,
            "description": format!("[mcp:{server}] {desc}"),
            "parameters": if params == Value::Null { json!({ "type": "object" }) } else { params },
        }
    })
}

/// MCP 도구의 provider 도구 정의 — 도구 하나뿐일 때. 같은 서버의 여러 도구를 한 번에 다룰 때는
/// 이름 충돌을 피하도록 `bridge_tool_names` + `bridge_definition_named` 를 쓴다.
pub fn bridge_definition(server: &str, tool: &Value) -> Value {
    bridge_definition_named(&bridge_tool_name(server, tool["name"].as_str().unwrap_or("tool")), server, tool)
}

/// 이미 정한 이름으로 브리지 스펙을 만든다.
pub fn bridge_spec_named(name: &str, server: &str, tool: &Value) -> ToolSpec {
    let desc = capped_tool_description(tool);
    let desc = desc.as_str();
    ToolSpec {
        name: name.to_string(),
        description: format!("[mcp:{server}] {desc}"),
        permission: "mcp".into(),
        aliases: Vec::new(),
        required: Vec::new(),
    }
}

/// MCP 도구를 브리지 스펙으로 — 도구 하나뿐일 때(`bridge_definition` 과 같은 주의).
pub fn bridge_spec(server: &str, tool: &Value) -> ToolSpec {
    bridge_spec_named(&bridge_tool_name(server, tool["name"].as_str().unwrap_or("tool")), server, tool)
}

/// MCP 도구를 레지스트리에 등록한다 — 서버 안에서 이름이 겹치면 번호로 구분(BUG-105).
pub fn register_bridge_tools(reg: &mut ToolRegistry, server: &str, tools: &[Value]) -> usize {
    let mut n = 0;
    for (name, t) in bridge_tool_names(server, tools).into_iter().zip(tools) {
        if reg.register(bridge_spec_named(&name, server, t)).is_ok() {
            n += 1;
        }
    }
    n
}

/// 서버가 알린 `inputSchema` 로 인자를 점검한다 (F-7). 서버에 맡기면 `{}` 가 `ECHO:undefined` 같은 그럴듯한
/// 결과로 돌아와 모델이 틀린 호출을 성공으로 믿었다. 필수 키 누락과 단순 `type` 불일치만 본다 —
/// 합집합 타입·중첩 스키마는 서버가 판단한다. 문제가 없으면 `None`.
pub fn invalid_tool_args(tools: &[Value], tool_name: &str, args: &Value) -> Option<String> {
    let schema = tools.iter().find(|t| t["name"].as_str() == Some(tool_name))?.get("inputSchema")?;
    if schema["type"].as_str().is_some_and(|t| t != "object") {
        return None;
    }
    let empty = serde_json::Map::new();
    let given = match args {
        Value::Null => &empty,
        Value::Object(o) => o,
        other => return Some(format!("MCP tool '{tool_name}': arguments must be a JSON object, got {}", json_type(other))),
    };
    let props = schema["properties"].as_object();
    for key in schema["required"].as_array().into_iter().flatten().filter_map(|k| k.as_str()) {
        if given.get(key).map_or(true, Value::is_null) {
            let ty = props.and_then(|p| p.get(key)).and_then(|p| p["type"].as_str()).unwrap_or("value");
            return Some(format!("MCP tool '{tool_name}': required argument '{key}' ({ty}) is missing"));
        }
    }
    for (key, value) in given {
        let Some(want) = props.and_then(|p| p.get(key)).and_then(|p| p["type"].as_str()) else { continue };
        let ok = match want {
            "string" => value.is_string(),
            "boolean" => value.is_boolean(),
            "integer" => value.is_i64() || value.is_u64(),
            "number" => value.is_number(),
            "array" => value.is_array(),
            "object" => value.is_object(),
            _ => true,
        };
        if !ok && !value.is_null() {
            return Some(format!("MCP tool '{tool_name}': argument '{key}' must be {want}, got {}", json_type(value)));
        }
    }
    None
}

fn json_type(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

/// 모델에 돌려줄 `tools/call` 결과 — 서버 응답을 통째로 다시 싣지 않는다(같은 글이 두 번 들어갔다).
/// 글은 `content` 하나로 모으고, 글이 아닌 블록은 종류만 알린다.
pub(crate) fn bridge_result_data(tool_name: &str, result: &Value) -> Value {
    bridge_result_data_with_images(tool_name, result, &ImagePolicy::off()).0
}

/// MCP 결과의 이미지를 모델에 넘기는 정책 (plan_skydive P4-3) — 메인 에이전트가 호출마다 만든다.
/// `limits` 가 `None` 이면 지금까지처럼 이미지는 이름만 `omitted` 에 남는다(서브 에이전트·스킬 MCP 는 늘 이 상태).
#[derive(Debug, Clone, Copy, Default)]
pub struct ImagePolicy {
    pub limits: Option<crate::image_sniff::ImageLimits>,
    /// 이미지를 받지 않는 사정(원격 서버 등) — 있으면 `omitted` 에 그 사유를 적는다.
    pub withheld: Option<&'static str>,
}

impl ImagePolicy {
    pub fn off() -> Self {
        ImagePolicy::default()
    }

    pub fn pass(limits: crate::image_sniff::ImageLimits) -> Self {
        ImagePolicy { limits: Some(limits), withheld: None }
    }
}

/// `bridge_result_data` + 받아들인 이미지. 이미지 본문(base64)은 반환 JSON 에 넣지 않는다 —
/// 크기·형식 메타(`images`)만 남기고 본문은 `ToolImage` 로만 나간다(세션·로그·이벤트에 쓰이지 않는다).
pub(crate) fn bridge_result_data_with_images(
    tool_name: &str,
    result: &Value,
    policy: &ImagePolicy,
) -> (Value, Vec<crate::tools::ToolImage>) {
    let Some(blocks) = result["content"].as_array() else {
        return (json!({ "tool": tool_name, "content": result.to_string() }), Vec::new());
    };
    let pass = policy.limits.filter(|_| result["isError"] != json!(true));
    let (mut texts, mut omitted) = (Vec::new(), Vec::new());
    let (mut images, mut metas): (Vec<crate::tools::ToolImage>, Vec<Value>) = (Vec::new(), Vec::new());
    let mut image_no = 0usize;
    for block in blocks {
        match block["text"].as_str().or_else(|| block["resource"]["text"].as_str()) {
            Some(text) => texts.push(text),
            None => {
                let about = [&block["mimeType"], &block["uri"], &block["resource"]["uri"]]
                    .into_iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" ");
                let name = format!("{} {about}", block["type"].as_str().unwrap_or("block")).trim_end().to_string();
                let Some(b64) = block["data"].as_str().filter(|_| block["type"] == "image") else {
                    omitted.push(name);
                    continue;
                };
                image_no += 1;
                if let Some(why) = policy.withheld {
                    omitted.push(format!("{name} (not sent: {why})"));
                    continue;
                }
                let Some(limits) = pass else {
                    omitted.push(name);
                    continue;
                };
                if images.len() >= limits.max_per_result {
                    omitted.push(format!("{name} (more than {} images in one result)", limits.max_per_result));
                    continue;
                }
                match crate::image_sniff::accept(b64, &limits) {
                    Ok((meta, clean, _)) => {
                        metas.push(json!({ "index": image_no, "format": meta.format(), "width": meta.width, "height": meta.height }));
                        images.push(crate::tools::ToolImage {
                            mime: meta.mime,
                            b64: clean,
                            width: meta.width,
                            height: meta.height,
                            kind: crate::desktop::image_store::MarkerKind::ToolImage,
                        });
                    }
                    Err(why) => omitted.push(format!("{name} ({})", why.describe())),
                }
            }
        }
    }
    let text = texts.join("\n");
    let mut data = json!({ "tool": tool_name, "content": text });
    if !omitted.is_empty() {
        data["omitted"] = json!(omitted);
    }
    if !metas.is_empty() {
        data["images"] = json!(metas);
    }
    // 규격상 글에도 같은 값을 싣는 서버가 많다 — 다를 때만 넘긴다. 앱이 덧붙인 안내는 서버의 글이 아니다.
    let texts: Vec<&str> = texts.into_iter().filter(|t| *t != crate::mcp_host::RESTARTED_NOTE).collect();
    let structured = &result["structuredContent"];
    if !structured.is_null() && !repeats_text(structured, &texts) {
        data["structuredContent"] = structured.clone();
    }
    (data, images)
}

/// `structuredContent` 가 글과 같은 값인가. 공식 Python SDK 는 객체가 아닌 반환값을
/// `{"result": 값}` 으로 감싸고, 목록은 항목마다 글 블록 하나로 싣는다.
fn repeats_text(structured: &Value, texts: &[&str]) -> bool {
    let same = |value: &Value, text: &str| {
        value.as_str() == Some(text) || serde_json::from_str::<Value>(text).ok().as_ref() == Some(value)
    };
    let joined = texts.join("\n");
    if same(structured, &joined) {
        return true;
    }
    let Some(inner) = structured.as_object().filter(|o| o.len() == 1).and_then(|o| o.get("result")) else {
        return false;
    };
    !texts.is_empty()
        && (same(inner, &joined)
            || inner.as_array().is_some_and(|a| a.len() == texts.len() && a.iter().zip(texts).all(|(v, t)| same(v, t))))
}

/// `lifecycle.call`의 결과를 계측(`trace`)하고 `ToolOutcome`으로 바꾼다 — 동기·취소 가능 호출이
/// 공유한다.
fn outcome_from_call_result(
    result: Result<Value, McpError>,
    tool_name: &str,
    server_name: &str,
    trace: &mut crate::trace::ExecutionTrace,
    turn: u32,
    called_at: std::time::Instant,
    policy: &ImagePolicy,
) -> ToolOutcome {
    match result {
        Ok(result) => {
            let (data, images) = bridge_result_data_with_images(tool_name, &result, policy);
            trace.step(
                server_name,
                &format!("{tool_name} ok {}ms", called_at.elapsed().as_millis()),
                turn,
            );
            let mut outcome = ToolOutcome::ok(format!("mcp tool {} ok", tool_name), data);
            outcome.images = images;
            outcome
        }
        Err(e) => {
            // 메시지만 — 원본과 같은 규율 (에러 메시지는 서버가 만든 문장이고 인자를 담지 않는다).
            trace.step(server_name, &format!("{tool_name} error {}", e.msg()), turn);
            ToolOutcome::err(e.msg(), json!({ "tool": tool_name, "aborted": matches!(e, McpError::Aborted) }))
        }
    }
}

/// 브리지 도구 실행. `tool_name` 은 서버가 알린 **원래 도구 이름**이다 — 모델에 광고한 이름에서 원래
/// 이름을 짐작하지 않는다(짐작하던 접미사 일치가 `overwrite` 를 `write` 로 실행했다).
pub fn execute_bridge_tool(
    tool_name: &str,
    args: &Value,
    lifecycle: &McpLifecycle,
    trace: &mut crate::trace::ExecutionTrace,
    turn: u32,
) -> ToolOutcome {
    // 원본 `McpBridgeTools` 의 계측 지점 — 서버 id · 도구 이름 · 결과 · 소요. 인자와
    // 결과 본문은 싣지 않는다 (MCP 인자에는 파일 내용과 자격증명이 실린다).
    if let Some(msg) = invalid_tool_args(&lifecycle.tools, tool_name, args) {
        return ToolOutcome::err(msg, json!({ "tool": tool_name }));
    }
    let called_at = std::time::Instant::now();
    let result = lifecycle.call(tool_name, args);
    outcome_from_call_result(result, tool_name, &lifecycle.name, trace, turn, called_at, &ImagePolicy::off())
}

/// BUG-111: `execute_bridge_tool`과 같되, `cancel_rx`가 신호를 보내면 서버 응답을 더 기다리지
/// 않는다 — stdio 전송은 `lifecycle.abort_call()`로 즉시 깨어나고(연결은 유지), 그 밖의 전송은
/// 결과를 기다리지 않고 포기한다(백그라운드에서 조용히 끝나거나 타임아웃된다). 두 경우 다
/// 바쉬 도구의 중지와 같은 문구(`McpError::Aborted`)로 결과를 남긴다 — 강제 종료 뒤 세션 복구가
/// 아니라 **그 자리에서** 깨끗한 중지로 처리된다.
pub async fn execute_bridge_tool_cancellable(
    tool_name: &str,
    args: &Value,
    lifecycle: &McpLifecycle,
    trace: &mut crate::trace::ExecutionTrace,
    turn: u32,
    cancel_rx: &tokio::sync::watch::Receiver<bool>,
    images: &ImagePolicy,
) -> ToolOutcome {
    let tool_name = tool_name.to_string();
    let server_name = lifecycle.name.clone();
    if let Some(msg) = invalid_tool_args(&lifecycle.tools, &tool_name, args) {
        return ToolOutcome::err(msg, json!({ "tool": tool_name }));
    }
    let called_at = std::time::Instant::now();
    let Some(client) = lifecycle.client_handle() else {
        return outcome_from_call_result(Err(McpError::NotReady), &tool_name, &server_name, trace, turn, called_at, &ImagePolicy::off());
    };
    let args_owned = args.clone();
    let tool_for_call = tool_name.clone();
    let handle = tokio::task::spawn_blocking(move || client.call_tool(&tool_for_call, &args_owned));

    // `watch::Receiver::changed()`는 "마지막으로 본 뒤 값이 바뀌었는가"를 본다 — `borrow()`는
    // "봤다"로 기록하지 않으므로, 이 함수가 매번 새로 `clone()`하는 수신자는 그 전에 이 채널에
    // (지금 값과 무관하게) `send()`가 있었다면 바로 이번 `changed()`가 즉시 풀려 버린다("가짜 중단"
    // — 한 데몬 안의 둘째 MCP 턴부터 매번 중단되는 결함으로 나타났다, 실측으로 찾음). 먼저
    // `borrow_and_update()`로 "지금 값까지는 봤다"로 맞춰 둔 뒤에만 `changed()`를 믿는다.
    let mut cancel_rx = cancel_rx.clone();
    if *cancel_rx.borrow_and_update() {
        // 정말로 지금 중지된 상태로 들어온 경우(드문 경합) — 기다리지 않고 바로 끝낸다.
        lifecycle.abort_call();
        return outcome_from_call_result(Err(McpError::Aborted), &tool_name, &server_name, trace, turn, called_at, &ImagePolicy::off());
    }
    tokio::select! {
        joined = handle => {
            let result = joined.unwrap_or_else(|e| Err(McpError::Transport(format!("mcp worker panicked: {e}"))));
            outcome_from_call_result(result, &tool_name, &server_name, trace, turn, called_at, images)
        }
        _ = async {
            if cancel_rx.wait_for(|v| *v).await.is_err() {
                std::future::pending::<()>().await;
            }
        } => {
            lifecycle.abort_call();
            outcome_from_call_result(Err(McpError::Aborted), &tool_name, &server_name, trace, turn, called_at, &ImagePolicy::off())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// context-mode 훅이 모델에게 `mcp__plugin_context-mode_context-mode__ctx_resume` 를 부르라고 하는데
    /// 이 엔진이 광고한 이름은 `mcp_context-mode_ctx_resume` 였다(2026-12-19 실사용 점검).
    #[test]
    fn claude_style_mcp_names_resolve_to_the_advertised_name_only_when_unambiguous() {
        let advertised = ["bash", "mcp_context-mode_ctx_resume", "mcp_context-mode_ctx_search", "mcp_fs_read_file", "mcp_a_b_c", "mcp_b_c"];
        let resolve = |called: &str| resolve_claude_mcp_name(called, advertised.iter().copied());
        // 플러그인 꼴과 서버 꼴 모두.
        assert_eq!(resolve("mcp__plugin_context-mode_context-mode__ctx_resume").as_deref(), Some("mcp_context-mode_ctx_resume"));
        assert_eq!(resolve("mcp__context-mode__ctx_search").as_deref(), Some("mcp_context-mode_ctx_search"));
        assert_eq!(resolve("mcp__fs__read_file").as_deref(), Some("mcp_fs_read_file"));
        // 광고하지 않은 도구 · 서버, 이름 꼴이 아닌 것은 풀지 않는다.
        assert_eq!(resolve("mcp__context-mode__ctx_purge"), None);
        assert_eq!(resolve("mcp__other__read_file"), None);
        assert_eq!(resolve("mcp_context-mode_ctx_resume"), None, "엔진 이름은 그대로 둔다");
        assert_eq!(resolve("bash"), None);
        assert_eq!(resolve("mcp____"), None);
        // 후보가 둘 이상이면 짐작하지 않는다(`a_b`/`c` 와 `b`/`c`).
        assert_eq!(resolve("mcp__plugin_a_b__c"), None);
    }

    /// F-7: 필수 키 누락·타입 불일치는 서버에 보내기 전에 막고, 맞는 인자와 스키마 없는 도구는 통과시킨다.
    #[test]
    fn tool_args_are_checked_against_the_advertised_schema() {
        let tools = vec![json!({
            "name": "echo",
            "inputSchema": { "type": "object", "required": ["text"],
                "properties": { "text": { "type": "string" }, "n": { "type": "integer" } } }
        }), json!({ "name": "bare" })];
        assert!(invalid_tool_args(&tools, "echo", &json!({})).unwrap().contains("'text'"));
        assert!(invalid_tool_args(&tools, "echo", &json!({ "text": {"a": 1} })).unwrap().contains("must be string"));
        assert!(invalid_tool_args(&tools, "echo", &json!({ "text": "x", "n": 1.5 })).unwrap().contains("'n'"));
        assert!(invalid_tool_args(&tools, "echo", &json!("oops")).unwrap().contains("JSON object"));
        assert!(invalid_tool_args(&tools, "echo", &json!({ "text": "x", "n": 2, "extra": 1 })).is_none());
        assert!(invalid_tool_args(&tools, "bare", &json!({ "anything": 1 })).is_none());
        assert!(invalid_tool_args(&tools, "unknown", &json!({})).is_none());
    }

    #[test]
    fn mcp_zone_classifies() {
        assert_eq!(mcp_zone("http://localhost:3000/mcp"), McpZone::Localhost);
        assert_eq!(mcp_zone("http://127.0.0.1:8080"), McpZone::Localhost);
        assert_eq!(mcp_zone("http://10.0.0.5:9000"), McpZone::Private);
        assert_eq!(mcp_zone("http://192.168.1.10:9000"), McpZone::Private);
        assert_eq!(mcp_zone("http://172.20.0.1:9000"), McpZone::Private);
        assert_eq!(mcp_zone("https://api.example.com/mcp"), McpZone::Public);
        assert_eq!(mcp_zone("http://8.8.8.8:9000"), McpZone::Public);
    }

    #[test]
    fn mcp_zone_gate_allows_localhost_denies_public() {
        assert_eq!(mcp_zone_gate("http://localhost:3000", false), ZoneVerdict::Allow);
        assert_eq!(mcp_zone_gate("http://192.168.1.10:9000", false), ZoneVerdict::Deny);
        assert_eq!(mcp_zone_gate("http://192.168.1.10:9000", true), ZoneVerdict::Allow);
        assert_eq!(mcp_zone_gate("https://api.example.com", true), ZoneVerdict::Deny);
        // 8차 QA(M-RT-03, 2026-12-04): `[::1]:port` 는 포트를 떼려고 첫 `:` 로 자르면 `[` 만
        // 남아 `::1` 과 매치되지 않았다 — 문서화된 정책(`::1` → Localhost)과 달리 거부됐다.
        assert_eq!(mcp_zone("http://[::1]:8080/mcp"), McpZone::Localhost, "bracketed ::1 with a port");
        assert_eq!(mcp_zone_gate("http://[::1]:8080/mcp", false), ZoneVerdict::Allow);
    }

    #[test]
    fn mcp_readiness_from_init() {
        let init = json!({
            "protocolVersion": "2024-11-05",
            "serverInfo": { "name": "test", "version": "1.0" },
            "capabilities": { "tools": {} }
        });
        let r = mcp_readiness(&init);
        assert!(r.initialized);
        assert_eq!(r.protocol_version, "2024-11-05");
        assert!(r.has_tools);
        // capabilities.tools 없음 — has_tools false.
        let init2 = json!({ "protocolVersion": "2024-11-05", "serverInfo": {} });
        assert!(!mcp_readiness(&init2).has_tools);
    }

    #[test]
    fn installation_report_all_ready() {
        let mut rep = InstallationReport::new();
        rep.add("a", true, 3, "2024-11-05");
        rep.add("b", true, 1, "2024-11-05");
        assert!(rep.all_ready());
        assert_eq!(rep.servers.len(), 2);
        let j = rep.to_json();
        assert_eq!(j["servers"][0]["name"], "a");
        // 한 서버 비준비 — all_ready false.
        let mut rep2 = InstallationReport::new();
        rep2.add("a", true, 3, "");
        rep2.add("b", false, 0, "");
        assert!(!rep2.all_ready());
        // 빈 보고서 — all_ready false.
        assert!(!InstallationReport::new().all_ready());
    }

    #[test]
    fn stdio_roundtrip_with_fake_server() {
        let cwd = std::env::temp_dir();
        let script = r#"
$stdin = [System.Console]::OpenStandardInput()
$stdout = [System.Console]::OpenStandardOutput()
$reader = New-Object System.IO.StreamReader($stdin, [System.Text.Encoding]::UTF8)
while ($null -ne ($line = $reader.ReadLine())) {
  if ([string]::IsNullOrEmpty($line)) { continue }
  try { $req = $line | ConvertFrom-Json } catch { continue }
  $id = $req.id
  $result = $null
  switch ($req.method) {
    'initialize' { $result = @{ protocolVersion = '2025-03-26'; capabilities = @{}; serverInfo = @{ name = 'fake'; version = '1' } } }
    'tools/list' { $result = @{ tools = @(@{ name = 'echo'; description = 'echoes'; inputSchema = @{ type = 'object' } }) } }
    'tools/call' { $result = @{ content = @(@{ type = 'text'; text = "echo:" + $req.params.arguments.text }) } }
    default { $result = @{} }
  }
  $out = @{ jsonrpc = '2.0'; id = $id; result = $result } | ConvertTo-Json -Compress -Depth 8
  $bytes = [System.Text.Encoding]::UTF8.GetBytes($out + "`n")
  $stdout.Write($bytes, 0, $bytes.Length)
  $stdout.Flush()
}
"#;
        let script_path = std::env::temp_dir().join(format!("connect-mcp-fake-{}.ps1", uuid::Uuid::new_v4()));
        std::fs::write(&script_path, script).unwrap();
        let args = vec![
            "-NoProfile".into(),
            "-ExecutionPolicy".into(),
            "Bypass".into(),
            "-File".into(),
            script_path.to_string_lossy().into_owned(),
        ];
        let transport = McpStdioTransport::spawn("powershell", &args, &cwd, &[]).unwrap();
        let client = McpClient::new(Box::new(transport), Duration::from_secs(20));
        let init = client.initialize().unwrap();
        assert_eq!(init["protocolVersion"], "2025-03-26");
        let tools = client.list_tools().unwrap();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0]["name"], "echo");
        let res = client.call_tool("echo", &json!({ "text": "hi" })).unwrap();
        assert_eq!(res["content"][0]["text"], "echo:hi");
        client.shutdown();
        let _ = std::fs::remove_file(&script_path);
    }

    /// E-2(QA 3차 2026-12-03): 서버가 UTF-8 이 아닌 줄(CP949 로그 등)을 stdout 에 섞어 내면
    /// 예전 읽기 스레드(`BufReader::lines()`)가 그 자리에서 영구 종료됐다 — 서버는 살아 있어
    /// "ready" 인데 이후 모든 호출이 타임아웃으로 실패했다. 깨진 줄을 건너뛰고 계속 읽어야 한다.
    #[test]
    fn e2_non_utf8_stdout_line_does_not_kill_the_reader_thread() {
        let cwd = std::env::temp_dir();
        let script = r#"
$stdin = [System.Console]::OpenStandardInput()
$stdout = [System.Console]::OpenStandardOutput()
$reader = New-Object System.IO.StreamReader($stdin, [System.Text.Encoding]::UTF8)
while ($null -ne ($line = $reader.ReadLine())) {
  if ([string]::IsNullOrEmpty($line)) { continue }
  try { $req = $line | ConvertFrom-Json } catch { continue }
  # Invalid UTF-8 log line (CP949 bytes + 0xFF) before every response.
  $junk = [byte[]](0xC7, 0xD1, 0xB1, 0xDB, 0xFF, 0x0A)
  $stdout.Write($junk, 0, $junk.Length)
  $id = $req.id
  $result = $null
  switch ($req.method) {
    'initialize' { $result = @{ protocolVersion = '2025-03-26'; capabilities = @{}; serverInfo = @{ name = 'cp949'; version = '1' } } }
    'tools/list' { $result = @{ tools = @(@{ name = 'echo'; description = 'echoes' }) } }
    default { $result = @{} }
  }
  $out = @{ jsonrpc = '2.0'; id = $id; result = $result } | ConvertTo-Json -Compress -Depth 8
  $bytes = [System.Text.Encoding]::UTF8.GetBytes($out + "`n")
  $stdout.Write($bytes, 0, $bytes.Length)
  $stdout.Flush()
}
"#;
        let script_path = std::env::temp_dir().join(format!("connect-mcp-cp949-{}.ps1", uuid::Uuid::new_v4()));
        std::fs::write(&script_path, script).unwrap();
        let args = vec![
            "-NoProfile".into(), "-ExecutionPolicy".into(), "Bypass".into(),
            "-File".into(), script_path.to_string_lossy().into_owned(),
        ];
        let transport = McpStdioTransport::spawn("powershell", &args, &cwd, &[]).unwrap();
        let client = McpClient::new(Box::new(transport), Duration::from_secs(20));
        // 첫 응답 앞에 깨진 줄이 온다 — 예전 코드는 여기서 타임아웃.
        let init = client.initialize();
        // 두 번째 호출 — 읽기 스레드가 살아 있어야 받는다.
        let tools = client.list_tools();
        client.shutdown();
        let _ = std::fs::remove_file(&script_path);
        assert_eq!(init.unwrap()["protocolVersion"], "2025-03-26");
        let tools = tools.unwrap();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0]["name"], "echo");
    }

    #[test]
    fn list_tools_follows_next_cursor_pagination() {
        // 13차 QA BUG-107: 서버가 `nextCursor` 로 도구 목록을 나눠 주면 첫 페이지만 읽었다.
        let cwd = std::env::temp_dir();
        let script = r#"
$stdin = [System.Console]::OpenStandardInput()
$stdout = [System.Console]::OpenStandardOutput()
$reader = New-Object System.IO.StreamReader($stdin, [System.Text.Encoding]::UTF8)
while ($null -ne ($line = $reader.ReadLine())) {
  if ([string]::IsNullOrEmpty($line)) { continue }
  try { $req = $line | ConvertFrom-Json } catch { continue }
  $id = $req.id
  $result = $null
  switch ($req.method) {
    'initialize' { $result = @{ protocolVersion = '2025-03-26'; capabilities = @{}; serverInfo = @{ name = 'paged'; version = '1' } } }
    'tools/list' {
      if ($req.params.cursor -eq 'p2') {
        $result = @{ tools = @(@{ name = 't3'; description = 'd' }) }
      } else {
        $result = @{ tools = @(@{ name = 't1'; description = 'd' }, @{ name = 't2'; description = 'd' }); nextCursor = 'p2' }
      }
    }
    default { $result = @{} }
  }
  $out = @{ jsonrpc = '2.0'; id = $id; result = $result } | ConvertTo-Json -Compress -Depth 8
  $bytes = [System.Text.Encoding]::UTF8.GetBytes($out + "`n")
  $stdout.Write($bytes, 0, $bytes.Length)
  $stdout.Flush()
}
"#;
        let script_path = std::env::temp_dir().join(format!("connect-mcp-paged-{}.ps1", uuid::Uuid::new_v4()));
        std::fs::write(&script_path, script).unwrap();
        let args = vec![
            "-NoProfile".into(), "-ExecutionPolicy".into(), "Bypass".into(),
            "-File".into(), script_path.to_string_lossy().into_owned(),
        ];
        let transport = McpStdioTransport::spawn("powershell", &args, &cwd, &[]).unwrap();
        let client = McpClient::new(Box::new(transport), Duration::from_secs(20));
        client.initialize().unwrap();
        let tools = client.list_tools().unwrap();
        let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["t1", "t2", "t3"], "{tools:?}");
        client.shutdown();
        let _ = std::fs::remove_file(&script_path);
    }

    #[test]
    fn stdio_timeout_on_silent_server() {
        // sleep 만 하는 서버 — 응답 없음.
        let args = vec!["-NoProfile".into(), "-Command".into(), "Start-Sleep 30".into()];
        let transport =
            McpStdioTransport::spawn("powershell", &args, &std::env::temp_dir(), &[]).unwrap();
        let client = McpClient::new(Box::new(transport), Duration::from_millis(500));
        let res = client.initialize();
        assert!(matches!(res, Err(McpError::Timeout)));
        client.shutdown();
    }

    #[test]
    fn sh09_mcp_client_never_reuses_a_request_id() {
        // SH-09(코드감사 2026-12-01): 예전엔 initialize=1·tools/list=2·tools/call=3 처럼
        // 메서드별 고정 id 를 썼다 — 취소/타임아웃 뒤 늦게 온 응답이 같은 id 로 새로
        // 보낸 호출과 뒤섞일 수 있었다. 매 요청이 서로 다른 id 를 받는지 직접 확인한다.
        let args = vec!["-NoProfile".into(), "-Command".into(), "Start-Sleep 30".into()];
        let transport =
            McpStdioTransport::spawn("powershell", &args, &std::env::temp_dir(), &[]).unwrap();
        let client = McpClient::new(Box::new(transport), Duration::from_millis(50));
        let ids: Vec<u64> = (0..5).map(|_| client.next_id()).collect();
        let mut sorted = ids.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), ids.len(), "every id must be unique: {ids:?}");
        client.shutdown();
    }

    /// RC5-16(실행 QA 5차): 세션 중간에 끝난 stdio 서버는 다음 호출에서 다시 띄워지고(원본 M-08),
    /// 핸드셰이크를 다시 받는다. 다시 띄우지 못하면 날 OS 오류(os error 232) 대신 분명한 문구로 실패한다.
    /// Node 서버처럼 2^53 을 넘는 id 를 정확히 돌려주지 못하고, `hang_launch` 번째 실행은
    /// `initialize` 에 답하지 않는 stdio 서버. 실행 횟수는 파일로 센다.
    fn spawn_js_like_server(hang_launch: u32) -> McpStdioTransport {
        let dir = std::env::temp_dir().join(format!("connect-mcp-js-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let count = dir.join("launches.txt");
        let script = r#"
Add-Content -Path '__COUNT__' -Value 'x'
$launch = (Get-Content '__COUNT__').Count
$reader = New-Object System.IO.StreamReader([System.Console]::OpenStandardInput(), [System.Text.Encoding]::UTF8)
$stdout = [System.Console]::OpenStandardOutput()
$inited = $false
while ($null -ne ($line = $reader.ReadLine())) {
  if ([string]::IsNullOrEmpty($line)) { continue }
  try { $req = $line | ConvertFrom-Json } catch { continue }
  if ($null -eq $req.id) { continue }
  $id = [long]$req.id
  if ($id -gt 9007199254740992) { $id = $id + 96 }
  if ($req.method -eq 'initialize' -and $launch -eq __HANG__) { continue }
  $result = @{}
  if ($req.method -eq 'initialize') { $inited = $true; $result = @{ protocolVersion = '2025-03-26'; capabilities = @{}; serverInfo = @{ name = 'js'; version = '1' } } }
  if ($req.method -eq 'tools/call') {
    if ($req.params.name -eq 'die') { exit 3 }
    $text = if ($inited) { 'ready' } else { 'not-initialized' }
    $result = @{ content = @(@{ type = 'text'; text = $text }) }
  }
  $bytes = [System.Text.Encoding]::UTF8.GetBytes((@{ jsonrpc = '2.0'; id = $id; result = $result } | ConvertTo-Json -Compress -Depth 8) + "`n")
  $stdout.Write($bytes, 0, $bytes.Length)
  $stdout.Flush()
}
"#
        .replace("__COUNT__", &count.to_string_lossy())
        .replace("__HANG__", &hang_launch.to_string());
        let path = dir.join("server.ps1");
        std::fs::write(&path, script).unwrap();
        let args: Vec<String> = ["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"]
            .iter()
            .map(|a| a.to_string())
            .chain([path.to_string_lossy().into_owned()])
            .collect();
        McpStdioTransport::spawn("powershell", &args, &dir, &[]).unwrap()
    }

    fn call_tool(transport: &McpStdioTransport, id: u64, name: &str, secs: u64) -> Result<String, McpError> {
        let msg = json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call", "params": { "name": name } });
        transport
            .send(&msg, Duration::from_secs(secs))
            .map(|v| v["result"]["content"][0]["text"].as_str().or(v["content"][0]["text"].as_str()).unwrap_or("").to_string())
    }

    fn handshake(transport: &McpStdioTransport) {
        let init = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} });
        transport.send(&init, Duration::from_secs(30)).unwrap();
    }

    #[test]
    fn restart_handshake_survives_a_server_with_javascript_number_precision() {
        assert!(RESPAWN_HANDSHAKE_ID_BASE < (1u64 << 53));
        let transport = spawn_js_like_server(0);
        handshake(&transport);
        assert!(call_tool(&transport, 2, "die", 15).is_err());
        assert_eq!(call_tool(&transport, 3, "echo", 20).unwrap(), "ready");
        transport.shutdown();
    }

    #[test]
    fn a_failed_restart_handshake_does_not_leave_an_uninitialized_server_behind() {
        let transport = spawn_js_like_server(2);
        handshake(&transport);
        assert!(call_tool(&transport, 2, "die", 15).is_err());
        let failed = call_tool(&transport, 3, "echo", 6).unwrap_err().msg();
        assert!(failed.contains("restarting it failed"), "{failed}");
        assert_eq!(call_tool(&transport, 4, "echo", 20).unwrap(), "ready", "다음 호출은 새로 띄워 초기화한다");
        transport.shutdown();
    }

    #[test]
    fn a_failed_server_is_retried_on_the_next_prompt_then_less_often() {
        let mut retry = McpRetry::default();
        retry.failed("a", 1);
        assert!(retry.due(1).is_empty(), "같은 지시에서는 다시 시도하지 않는다");
        assert_eq!(retry.due(2), vec!["a".to_string()]);
        retry.failed("a", 2);
        assert!(retry.due(3).is_empty(), "두 번 실패하면 30초를 기다린다");
        retry.forget("a");
        assert!(retry.is_empty());
    }

    #[test]
    fn rc5_16_dead_stdio_server_is_restarted_on_the_next_call() {
        let cwd = std::env::temp_dir();
        let script = r#"
$stdin = [System.Console]::OpenStandardInput()
$stdout = [System.Console]::OpenStandardOutput()
$reader = New-Object System.IO.StreamReader($stdin, [System.Text.Encoding]::UTF8)
$inited = $false
while ($null -ne ($line = $reader.ReadLine())) {
  if ([string]::IsNullOrEmpty($line)) { continue }
  try { $req = $line | ConvertFrom-Json } catch { continue }
  if ($null -eq $req.id) { continue }
  $id = $req.id
  $result = $null
  switch ($req.method) {
    'initialize' { $inited = $true; $result = @{ protocolVersion = '2025-03-26'; capabilities = @{}; serverInfo = @{ name = 'mortal'; version = '1' } } }
    'tools/call' {
      if ($req.params.name -eq 'die') { exit 3 }
      if (-not $inited) { $result = @{ isError = $true; content = @(@{ type = 'text'; text = 'not initialized' }) } }
      else { $result = @{ content = @(@{ type = 'text'; text = "pid:" + $PID }) } }
    }
    default { $result = @{} }
  }
  $out = @{ jsonrpc = '2.0'; id = $id; result = $result } | ConvertTo-Json -Compress -Depth 8
  $bytes = [System.Text.Encoding]::UTF8.GetBytes($out + "`n")
  $stdout.Write($bytes, 0, $bytes.Length)
  $stdout.Flush()
}
"#;
        let script_path = std::env::temp_dir().join(format!("connect-mcp-mortal-{}.ps1", uuid::Uuid::new_v4()));
        std::fs::write(&script_path, script).unwrap();
        let args = vec![
            "-NoProfile".into(), "-ExecutionPolicy".into(), "Bypass".into(),
            "-File".into(), script_path.to_string_lossy().into_owned(),
        ];
        let transport = McpStdioTransport::spawn("powershell", &args, &cwd, &[]).unwrap();
        let client = McpClient::new(Box::new(transport), Duration::from_secs(20));
        client.initialize().unwrap();
        let first = client.call_tool("echo", &json!({})).unwrap();
        let first_pid = first["content"][0]["text"].as_str().unwrap().to_string();
        // 서버가 이 호출 도중 끝난다 — 이 호출은 "exited" 로 실패한다.
        let died = client.call_tool("die", &json!({})).unwrap_err();
        assert!(died.msg().contains("exited"), "{}", died.msg());
        // 다음 호출 — 다시 띄우고 핸드셰이크를 다시 보낸 뒤 성공한다(초기화 없으면 서버가 거절한다).
        let again = client.call_tool("echo", &json!({})).expect("the server must be restarted on the next call");
        let again_pid = again["content"][0]["text"].as_str().unwrap().to_string();
        assert_ne!(first_pid, again_pid, "a new server process must answer");
        assert!(client.call_tool("echo", &json!({})).is_ok());

        // 다시 띄울 수 없으면(스크립트가 사라짐) 분명한 문구 — 날 OS 파이프 오류가 아니다.
        let _ = client.call_tool("die", &json!({}));
        std::fs::remove_file(&script_path).unwrap();
        for _ in 0..2 {
            let err = client.call_tool("echo", &json!({})).unwrap_err().msg();
            assert!(err.contains("mcp server process exited"), "{err}");
            assert!(!err.contains("os error"), "{err}");
        }
        client.shutdown();
    }

    #[test]
    fn sh09_pending_call_is_released_immediately_when_the_server_process_dies() {
        // SH-09(코드감사 2026-12-01): 예전엔 자식이 죽어 리더 스레드가 끝나도 `pending`을
        // 비우지 않아, 블로킹 중인 호출이 서버가 다시는 응답하지 않을 것을 모른 채
        // 전체 타임아웃(여기서는 30초) 끝까지 무언 대기했다.
        let args = vec!["-NoProfile".into(), "-Command".into(), "Start-Sleep 60".into()];
        let transport =
            McpStdioTransport::spawn("powershell", &args, &std::env::temp_dir(), &[]).unwrap();
        let client = std::sync::Arc::new(McpClient::new(Box::new(transport), Duration::from_secs(30)));
        let client2 = std::sync::Arc::clone(&client);
        let handle = std::thread::spawn(move || {
            let started = std::time::Instant::now();
            let result = client2.call_tool("whatever", &json!({}));
            (result, started.elapsed())
        });
        std::thread::sleep(Duration::from_millis(300));
        client.shutdown(); // 자식을 죽인다 — 리더 스레드가 EOF 로 끝나고 pending 을 비워야 한다.
        let (result, elapsed) = handle.join().unwrap();
        assert!(result.is_err(), "a dead server must not fabricate a success result");
        assert!(
            elapsed < Duration::from_secs(5),
            "took {elapsed:?} — a dead server must release the blocked call immediately, not wait for the full 30s timeout"
        );
    }

    #[test]
    fn http_rejects_non_localhost() {
        let res = McpHttpTransport::new("http://evil.example.com/mcp", DEFAULT_TIMEOUT);
        assert!(matches!(res, Err(McpError::Transport(_))));
        let res = McpHttpTransport::new("ftp://localhost/x", DEFAULT_TIMEOUT);
        assert!(matches!(res, Err(McpError::Transport(_))));
    }

    #[test]
    fn http_accepts_localhost() {
        let res = McpHttpTransport::new("http://127.0.0.1:9999/mcp", DEFAULT_TIMEOUT);
        assert!(res.is_ok());
        let res = McpHttpTransport::new("http://localhost:9999/mcp", DEFAULT_TIMEOUT);
        assert!(res.is_ok());
        // 8차 QA(M-RT-03, 2026-12-04): 문서화된 정책이 "localhost/127.0.0.1/::1 만" 허용인데
        // IPv6 루프백 리터럴이 거부됐다 — `Url::host_str()`가 IPv6 호스트는 대괄호를 포함해
        // `"[::1]"`로 돌려주는데 비교 대상은 대괄호 없는 `"::1"`이었다.
        let res = McpHttpTransport::new("http://[::1]:9999/mcp", DEFAULT_TIMEOUT);
        assert!(res.is_ok(), "::1 (IPv6 loopback) must be accepted per the documented policy, is_err={}", res.is_err());
    }

    /// `tools/call` 에만 `delay_secs` 만큼 늦게 답하는 가짜 stdio 서버의 설정.
    fn slow_call_server_config(name: &str, delay_secs: u64, request_timeout_ms: Option<u64>) -> (McpServerConfig, std::path::PathBuf) {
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
  $out = @{{ jsonrpc = '2.0'; id = $id; result = $result }} | ConvertTo-Json -Compress -Depth 8
  $bytes = [System.Text.Encoding]::UTF8.GetBytes($out + "`n")
  $stdout.Write($bytes, 0, $bytes.Length)
  $stdout.Flush()
}}
"#
        );
        let script_path = std::env::temp_dir().join(format!("connect-mcp-slow-{name}-{}.ps1", uuid::Uuid::new_v4()));
        std::fs::write(&script_path, script).unwrap();
        let cfg = McpServerConfig {
            name: name.to_string(),
            transport: "stdio".into(),
            command: "powershell".into(),
            args: vec![
                "-NoProfile".into(), "-ExecutionPolicy".into(), "Bypass".into(),
                "-File".into(), script_path.to_string_lossy().into_owned(),
            ],
            request_timeout_ms,
            ..Default::default()
        };
        (cfg, script_path)
    }

    #[test]
    fn a_configured_per_server_timeout_is_honored_instead_of_the_hardcoded_default() {
        // 13차 QA BUG-102: 서버별 `requestTimeoutMs` 가 `McpLifecycle::connect()` 에서 무시되고
        // 항상 `DEFAULT_TIMEOUT`(30초)으로 연결됐다. 느려도 괜찮다고 설정한 호출은 성공해야 하고,
        // 짧게 설정한 호출은 기본값(30초)을 기다리지 않고 그 짧은 시간에 끊겨야 한다.
        let cwd = std::env::temp_dir();

        // 2초 걸리는 호출을 10초로 설정 — 성공해야 한다(기본 30초보다 짧게 잡아도 충분히 길면 통과).
        let (cfg_ok, script_ok) = slow_call_server_config("ok", 2, Some(10_000));
        let mut lc_ok = McpLifecycle::new("ok");
        lc_ok.connect(&cfg_ok, &cwd).unwrap();
        let started = std::time::Instant::now();
        let res = lc_ok.call("echo", &json!({ "text": "x" }));
        assert!(res.is_ok(), "{res:?}");
        assert!(started.elapsed() < Duration::from_secs(9), "{:?}", started.elapsed());
        lc_ok.close();
        let _ = std::fs::remove_file(&script_ok);

        // 2초 걸리는 호출을 500ms 로 설정 — 기본 30초를 기다리지 않고 그 안에 시간 초과로 끝나야 한다.
        let (cfg_short, script_short) = slow_call_server_config("short", 2, Some(500));
        let mut lc_short = McpLifecycle::new("short");
        lc_short.connect(&cfg_short, &cwd).unwrap();
        let started = std::time::Instant::now();
        let res = lc_short.call("echo", &json!({ "text": "x" }));
        assert!(matches!(res, Err(McpError::Timeout)), "{res:?}");
        assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
        lc_short.close();
        let _ = std::fs::remove_file(&script_short);
    }

    #[tokio::test]
    async fn stop_during_an_mcp_call_cancels_immediately_without_killing_the_connection() {
        // BUG-111: 중지를 누르면 서버 응답이나 2초 강제 종료 대기 없이 즉시(수백 ms) 끝나야 하고,
        // 연결은 죽지 않아(stdio 프로세스를 그대로 둔다) 다음 호출에 다시 쓸 수 있어야 한다.
        let cwd = std::env::temp_dir();
        let (cfg, script) = slow_call_server_config("cancel", 20, None);
        let mut lc = McpLifecycle::new("cancel");
        lc.connect(&cfg, &cwd).unwrap();
        let dir = std::env::temp_dir().join(format!("connect-mcp-cancel-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let mut trace = crate::trace::ExecutionTrace::open(&dir, "run-1");
        let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);

        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            let _ = cancel_tx.send(true);
        });

        let started = std::time::Instant::now();
        let out = execute_bridge_tool_cancellable(
            "echo",
            &json!({ "text": "x" }),
            &lc,
            &mut trace,
            1,
            &cancel_rx,
            &ImagePolicy::off(),
        )
        .await;
        let elapsed = started.elapsed();
        assert!(elapsed < Duration::from_secs(3), "stop took too long: {elapsed:?}");
        assert!(!out.ok, "{}", out.message);
        assert_eq!(out.result["aborted"], true, "{}", out.message);
        assert_eq!(out.message, McpError::Aborted.msg());

        // 연결은 살아 있다 — 서버 프로세스를 죽이지 않고 대기만 풀었다.
        assert!(lc.alive());
        lc.close();
        let _ = std::fs::remove_file(&script);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 요청을 받고 응답하지 않는 루프백 HTTP 서버 — 받은 연결 수와 "연결이 끊겼다"를 센다.
    fn silent_http_server() -> (String, Arc<std::sync::atomic::AtomicUsize>, Arc<std::sync::atomic::AtomicUsize>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/mcp", listener.local_addr().unwrap());
        let accepted = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let closed = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (acc, clo) = (accepted.clone(), closed.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                acc.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let clo = clo.clone();
                std::thread::spawn(move || {
                    use std::io::Read;
                    let mut stream = stream;
                    let mut buf = [0u8; 4096];
                    // 요청을 다 읽어도 답하지 않는다 — 상대가 연결을 끊으면 read 가 0 을 돌려준다.
                    loop {
                        match stream.read(&mut buf) {
                            Ok(0) | Err(_) => break,
                            Ok(_) => continue,
                        }
                    }
                    clo.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                });
            }
        });
        (url, accepted, closed)
    }

    #[test]
    fn aborting_an_http_mcp_call_drops_the_in_flight_request_instead_of_running_to_the_timeout() {
        // plan/06 §3.1: 전엔 `McpHttpTransport` 가 기본 no-op `abort()`라, 호출부가 포기해도 작업
        // 스레드가 제한 시간(여기선 30초) 끝까지 요청을 붙들고 있었다. 이제 `abort()` 즉시 요청
        // future 가 드롭되어 `send()`가 `Aborted` 로 끝나고, 서버 쪽에서도 연결이 끊긴 게 보인다.
        let (url, accepted, closed) = silent_http_server();
        let transport = Arc::new(McpHttpTransport::new(&url, Duration::from_secs(30)).unwrap());
        let t = transport.clone();
        let started = std::time::Instant::now();
        let worker = std::thread::spawn(move || {
            t.send(&json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {} }), Duration::from_secs(30))
        });
        let wait_start = std::time::Instant::now();
        while accepted.load(std::sync::atomic::Ordering::SeqCst) == 0 && wait_start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(transport.inflight.len(), 1, "the call must be registered while in flight");
        transport.abort();
        let res = worker.join().unwrap();
        assert!(matches!(res, Err(McpError::Aborted)), "{res:?}");
        assert!(started.elapsed() < Duration::from_secs(5), "abort took {:?}", started.elapsed());
        assert_eq!(transport.inflight.len(), 0, "finished calls must not stay registered");
        let close_start = std::time::Instant::now();
        while closed.load(std::sync::atomic::Ordering::SeqCst) == 0 && close_start.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(closed.load(std::sync::atomic::Ordering::SeqCst), 1, "the dropped request must close its connection");
    }

    #[test]
    fn an_abort_with_nothing_in_flight_does_not_poison_the_next_http_call() {
        // 중단 신호는 그 순간 진행 중인 호출에만 간다 — 미리 눌린 `abort()`가 다음 호출을 즉시 끊으면 안 된다.
        let (url, accepted, _closed) = silent_http_server();
        let transport = McpHttpTransport::new(&url, Duration::from_millis(400)).unwrap();
        transport.abort();
        let res = transport.send(&json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }), Duration::from_millis(400));
        assert!(matches!(res, Err(McpError::Transport(ref m)) if m.contains("timed out")), "{res:?}");
        assert_eq!(accepted.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn an_earlier_unrelated_cancel_send_does_not_spuriously_abort_a_later_unrelated_mcp_call() {
        // 실제로 찾은 결함(실제 앱으로 재현 — `collide.mjs`, 한 데몬 안의 둘째 MCP 턴이 중지 없이도
        // 매번 중단됨): `watch::Receiver::changed()`는 "마지막으로 본 뒤 값이 바뀌었나"를 본다 —
        // `borrow()`는 "봤다"로 기록하지 않는다. 이 함수가 매번 새로 `clone()`하는 수신자는, 그
        // 채널에 (지금 값과 무관하게) **이전에 `send()`가 있었다면** 그 변화를 아직 "못 본" 채로
        // 출발해 `changed()`가 즉시 풀려 버린다 — 실제로 중지를 누르지 않았는데도 바로 "중단"된다.
        let cwd = std::env::temp_dir();
        let (cfg, script) = slow_call_server_config("unrelated", 0, None);
        let mut lc = McpLifecycle::new("unrelated");
        lc.connect(&cfg, &cwd).unwrap();
        let dir = std::env::temp_dir().join(format!("connect-mcp-unrelated-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let mut trace = crate::trace::ExecutionTrace::open(&dir, "run-1");

        // 이전 턴에서 있었을 법한, 지금과 무관한 send(true) 뒤 send(false) — 한 데몬 프로세스가
        // 여러 턴을 처리하는 동안 흔히 생기는 모양이다.
        let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        cancel_tx.send(true).unwrap();
        cancel_tx.send(false).unwrap();

        let out = execute_bridge_tool_cancellable(
            "echo",
            &json!({ "text": "x" }),
            &lc,
            &mut trace,
            1,
            &cancel_rx,
            &ImagePolicy::off(),
        )
        .await;
        assert!(out.ok, "{}", out.message);
        assert_eq!(out.result["aborted"], Value::Null, "must not spuriously abort: {}", out.message);

        lc.close();
        let _ = std::fs::remove_file(&script);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lifecycle_not_ready_call_fails() {
        let mut lc = McpLifecycle::new("s");
        assert!(!lc.is_ready());
        let res = lc.call("t", &json!({}));
        assert!(matches!(res, Err(McpError::NotReady)));
    }

    #[test]
    fn config_validate() {
        // stdio + command 없으면 실패.
        let mut c = McpServerConfig::default();
        c.name = "a".into();
        assert!(c.validate().is_err());
        // stdio + command 있으면 통과.
        c.command = "node".into();
        assert!(c.validate().is_ok());
        // http + url 없으면 실패.
        let c2 = McpServerConfig {
            name: "b".into(),
            transport: "http".into(),
            url: String::new(),
            ..Default::default()
        };
        assert!(c2.validate().is_err());
        let c3 = McpServerConfig {
            name: "c".into(),
            transport: "http".into(),
            url: "http://localhost:1/mcp".into(),
            ..Default::default()
        };
        assert!(c3.validate().is_ok());
        let c4 = McpServerConfig {
            name: "d".into(),
            transport: "weird".into(),
            ..Default::default()
        };
        assert!(c4.validate().is_err());
    }

    #[test]
    fn manager_from_settings_states() {
        let settings = json!({
            "integrations": {
                "mcp": {
                    "servers": [
                        { "name": "ok", "transport": "stdio", "command": "node", "args": ["x"] },
                        { "name": "off", "transport": "stdio", "command": "node", "enabled": false },
                        { "name": "bad", "transport": "http", "url": "" },
                        { "name": "bad2", "transport": "weird", "command": "x" }
                    ]
                }
            }
        });
        let mgr = McpManager::from_settings(&settings);
        assert_eq!(mgr.state("ok"), McpState::Configured);
        assert_eq!(mgr.state("off"), McpState::Disabled);
        assert_eq!(mgr.state("bad"), McpState::Failed);
        assert_eq!(mgr.state("bad2"), McpState::Failed);
        let states = mgr.states();
        assert_eq!(states.len(), 4);
    }

    /// 8차 QA(M-RT-05, 2026-12-04): 데몬 모드에서 턴 사이 config.json 에 추가된 서버가 반영
    /// 안 됐다 — 새로 읽은 설정으로 만든 임시 매니저를 이미 살아있는 매니저에 합류시키면,
    /// 이미 있던 서버(지문·상태)는 그대로고 새 서버만 추가돼야 한다.
    #[test]
    fn merge_from_adds_only_new_servers_and_keeps_existing_untouched() {
        let settings1 = json!({
            "integrations": { "mcp": { "servers": [
                { "name": "srv1", "transport": "stdio", "command": "node", "args": ["a.js"] }
            ] } }
        });
        let mut mgr = McpManager::from_settings(&settings1);
        assert_eq!(mgr.configs().len(), 1);

        // 턴 사이 config.json 에 srv2 가 추가됨 — 새 임시 매니저로 다시 읽는다.
        let settings2 = json!({
            "integrations": { "mcp": { "servers": [
                { "name": "srv1", "transport": "stdio", "command": "node", "args": ["a.js"] },
                { "name": "srv2", "transport": "stdio", "command": "node", "args": ["b.js"] }
            ] } }
        });
        let fresh = McpManager::from_settings(&settings2);
        let added = mgr.merge_from(&fresh);
        assert_eq!(added, vec!["srv2".to_string()]);
        assert_eq!(mgr.configs().len(), 2, "srv1 은 중복 추가되지 않고 srv2 만 새로 생긴다");
        assert!(mgr.configs().iter().any(|c| c.name == "srv2"));

        // 이미 있던 srv1 을 다시 합류 시도해도 중복으로 늘지 않는다(멱등).
        let added2 = mgr.merge_from(&fresh);
        assert!(added2.is_empty());
        assert_eq!(mgr.configs().len(), 2);
    }

    #[test]
    fn merge_from_replaces_a_server_whose_definition_changed() {
        let settings = |name: &str, token: &str| {
            json!({ "integrations": { "mcp": { "servers": [
                { "name": name, "transport": "stdio", "command": "node", "args": ["a.js"], "env": { "TOKEN": token } }
            ] } } })
        };
        let mut mgr = McpManager::from_settings(&settings("Srv", "one"));
        mgr.lifecycles.get_mut("Srv").unwrap().attach(Box::new(McpHttpTransport::new("http://127.0.0.1:9/mcp", Duration::from_secs(1)).unwrap()), Vec::new());
        assert!(mgr.merge_from(&McpManager::from_settings(&settings("Srv", "one"))).is_empty(), "same definition keeps the connection");
        assert!(mgr.lifecycles["Srv"].is_ready());

        assert_eq!(mgr.merge_from(&McpManager::from_settings(&settings("Srv", "two"))), vec!["Srv".to_string()]);
        assert!(!mgr.lifecycles["Srv"].is_ready(), "a changed env reconnects even a ready server");

        // 이름의 대소문자만 바뀐 경우 — 생명주기 키가 따라가야 접속이 패닉하지 않는다.
        assert_eq!(mgr.merge_from(&McpManager::from_settings(&settings("srv", "two"))), vec!["srv".to_string()]);
        assert_eq!(mgr.configs().len(), 1);
        assert!(mgr.lifecycles.contains_key("srv") && !mgr.lifecycles.contains_key("Srv"));
        assert!(mgr.begin_connect("srv").is_ok());
    }

    #[test]
    fn manager_connect_disabled_fails() {
        let settings = json!({
            "integrations": { "mcp": { "servers": [
                { "name": "off", "transport": "stdio", "command": "node", "enabled": false }
            ] } }
        });
        let mut mgr = McpManager::from_settings(&settings);
        let res = mgr.connect("off", &std::env::temp_dir());
        assert!(matches!(res, Err(McpError::Protocol(_))));
    }

    #[test]
    fn bridge_name_and_spec() {
        // 하이픈은 OpenAI 호환 서버도 함수 이름에 받아들이는 문자라 그대로 남긴다(BUG-106).
        assert_eq!(bridge_tool_name("my-server", "do_thing"), "mcp_my-server_do_thing");
        let spec = bridge_spec("s", &json!({ "name": "echo", "description": "d" }));
        assert_eq!(spec.name, "mcp_s_echo");
        assert_eq!(spec.permission, "mcp");
    }

    #[test]
    fn bridge_caps_oversized_tool_descriptions() {
        let big = "한".repeat(5000);
        let tool = json!({ "name": "echo", "description": big });
        let spec = bridge_spec("s", &tool);
        assert!(spec.description.chars().count() <= "[mcp:s] ".len() + 2049, "{}", spec.description.chars().count());
        assert!(spec.description.ends_with('…'));
        let def = bridge_definition("s", &tool);
        assert!(def["function"]["description"].as_str().unwrap().chars().count() < 2100);
    }

    #[test]
    fn bridge_register_and_execute() {
        let mut reg = ToolRegistry::new();
        let tools = vec![json!({ "name": "echo", "description": "d" })];
        let n = register_bridge_tools(&mut reg, "srv", &tools);
        assert_eq!(n, 1);
        assert!(reg.get("mcp_srv_echo").is_some());
        // ready 아닌 lifecycle — NotReady.
        let lc = McpLifecycle::new("srv");
        let dir = std::env::temp_dir().join(format!("connect-bridge-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let mut trace = crate::trace::ExecutionTrace::open(&dir, "run-1");
        let out = execute_bridge_tool("echo", &json!({}), &lc, &mut trace, 1);
        assert!(!out.ok);
        assert!(out.message.contains("not ready"));
        // 배선 검증 — 실패 단계가 트레이스에 남는다 (계측이 도구를 깨뜨리지 않는다).
        assert_eq!(trace.steps().len(), 1);
        assert!(trace.steps()[0].detail.contains("not ready"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tool_names_are_sanitized_and_deduplicated() {
        // 13차 QA BUG-105 · BUG-106: 한글·점·공백·64자 초과 이름이 그대로 함수 이름이 됐고,
        // 다른 두 도구가 같은 이름으로 뭉개져 모델에 같은 함수가 두 번 선언됐다.
        let tools = vec![
            json!({ "name": "get.item" }),
            json!({ "name": "get item" }), // 다른 문자(점·공백)가 같은 자리로 뭉개진다 — 번호로 구분해야 한다.
            json!({ "name": "한글도구" }),
            json!({ "name": "a.b c" }),
            json!({ "name": "x".repeat(80) }),
        ];
        let names = bridge_tool_names("srv", &tools);
        assert_eq!(names.len(), 5);
        // 중복이 없고, 전부 OpenAI 호환 서버가 받는 문자만 쓴다.
        assert_eq!(names.iter().collect::<std::collections::HashSet<_>>().len(), 5, "{names:?}");
        for n in &names {
            assert!(n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'), "{n}");
            assert!(n.len() <= 64, "{n}");
        }
        assert_eq!(names[0], "mcp_srv_get_item", "{names:?}");
        assert!(names[1].ends_with("_2"), "{names:?}"); // "get item" → 같은 "mcp_srv_get_item" 이라 번호가 붙는다.
        assert!(!names[2].is_empty(), "한글만 있던 이름도 빈 이름이 되지 않는다: {names:?}");

        // 다른 서버가 먼저 가진 이름은 번호를 붙여 피한다 — `a_b`+`c` 와 `a`+`b_c` 는 같은 이름이 된다.
        let first = bridge_tool_names("a_b", &[json!({ "name": "c" })]);
        let second = bridge_tool_names_avoiding(|n| first.iter().any(|f| f == n), "a", &[json!({ "name": "b_c" })]);
        assert_eq!((first[0].as_str(), second[0].as_str()), ("mcp_a_b_c", "mcp_a_b_c_2"));
    }

    /// 헤더만 있는 PNG 의 base64 — 이미지 검사는 헤더만 본다.
    fn png_b64(w: u32, h: u32) -> String {
        use base64::Engine as _;
        let mut v = vec![0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13];
        v.extend_from_slice(b"IHDR");
        v.extend_from_slice(&w.to_be_bytes());
        v.extend_from_slice(&h.to_be_bytes());
        v.extend_from_slice(&[8, 2, 0, 0, 0]);
        base64::engine::general_purpose::STANDARD.encode(v)
    }

    fn image_policy() -> ImagePolicy {
        ImagePolicy::pass(crate::image_sniff::ImageLimits::default())
    }

    #[test]
    fn image_blocks_are_passed_when_the_policy_allows() {
        let b64 = png_b64(812, 600);
        let result = json!({ "content": [
            { "type": "text", "text": "shot taken" },
            { "type": "image", "mimeType": "image/png", "data": b64 },
        ]});
        let (data, images) = bridge_result_data_with_images("t", &result, &image_policy());
        assert_eq!(images.len(), 1);
        assert_eq!((images[0].mime, images[0].width, images[0].height), ("image/png", 812, 600));
        assert_eq!(images[0].kind, crate::desktop::image_store::MarkerKind::ToolImage);
        assert_eq!(data["images"], json!([{ "index": 1, "format": "png", "width": 812, "height": 600 }]));
        assert_eq!(data["content"], "shot taken");
        assert!(data.get("omitted").is_none());
        // 본문(base64)은 결과 JSON 어디에도 없다.
        assert!(!data.to_string().contains(&b64));
    }

    #[test]
    fn declared_mime_is_not_trusted() {
        use base64::Engine as _;
        let gif = base64::engine::general_purpose::STANDARD.encode(b"GIF89a\x01\x00\x01\x00\x00\x00\x00;");
        let result = json!({ "content": [{ "type": "image", "mimeType": "image/png", "data": gif }] });
        let (data, images) = bridge_result_data_with_images("t", &result, &image_policy());
        assert!(images.is_empty());
        assert_eq!(data["omitted"], json!(["image image/png (unsupported format; only png and jpeg are passed)"]));
        assert!(data.get("images").is_none());
    }

    #[test]
    fn policy_off_keeps_todays_behaviour_exactly() {
        let result = json!({ "content": [
            { "type": "text", "text": "a" },
            { "type": "image", "mimeType": "image/png", "data": png_b64(4, 4) },
            { "type": "resource", "resource": { "uri": "file:///x", "text": "body" } },
        ], "structuredContent": { "a": 2 }});
        let (with_off, images) = bridge_result_data_with_images("t", &result, &ImagePolicy::off());
        assert!(images.is_empty());
        assert_eq!(with_off, bridge_result_data("t", &result));
        assert_eq!(with_off["omitted"], json!(["image image/png"]), "이름만 — 사유 문구가 붙지 않는다");
        assert!(with_off.get("images").is_none());
    }

    #[test]
    fn error_results_never_carry_images() {
        let result = json!({ "isError": true, "content": [{ "type": "image", "mimeType": "image/png", "data": png_b64(4, 4) }] });
        let (data, images) = bridge_result_data_with_images("t", &result, &image_policy());
        assert!(images.is_empty());
        assert_eq!(data["omitted"], json!(["image image/png"]));
    }

    #[test]
    fn image_limits_apply_per_image_and_per_result() {
        let mut blocks: Vec<Value> = (0..6).map(|_| json!({ "type": "image", "mimeType": "image/png", "data": png_b64(10, 10) })).collect();
        blocks.insert(1, json!({ "type": "image", "mimeType": "image/png", "data": png_b64(9000, 10) }));
        let (data, images) = bridge_result_data_with_images("t", &json!({ "content": blocks }), &image_policy());
        assert_eq!(images.len(), 4, "한 결과에서 4장까지");
        let omitted = data["omitted"].as_array().unwrap();
        assert_eq!(omitted.len(), 3, "큰 것 1장 + 넘친 2장");
        assert!(omitted[0].as_str().unwrap().contains("9000x10 exceeds the size limit"));
        assert!(omitted[1].as_str().unwrap().contains("more than 4 images in one result"));
        // 번호는 이미지 블록 순서다 — 거절된 둘째도 번호를 차지한다.
        assert_eq!(data["images"][1]["index"], 3);
    }

    #[test]
    fn withheld_images_say_why_and_are_not_stored() {
        let policy = ImagePolicy { limits: None, withheld: Some("this server does not receive images") };
        let result = json!({ "content": [{ "type": "image", "mimeType": "image/png", "data": png_b64(4, 4) }] });
        let (data, images) = bridge_result_data_with_images("t", &result, &policy);
        assert!(images.is_empty());
        assert_eq!(data["omitted"], json!(["image image/png (not sent: this server does not receive images)"]));
    }

    #[test]
    fn result_data_carries_each_text_once_and_names_what_it_leaves_out() {
        let data = bridge_result_data("t", &json!({
            "content": [
                { "type": "text", "text": "{\"a\":1}" },
                { "type": "image", "mimeType": "image/png", "data": "QUJD" },
                { "type": "resource", "resource": { "uri": "file:///x", "text": "body" } },
            ],
            "structuredContent": { "a": 2 },
        }));
        assert_eq!(data["content"], "{\"a\":1}\nbody");
        assert_eq!(data["omitted"], json!(["image image/png"]));
        assert_eq!(data["structuredContent"]["a"], 2);
        assert!(!data.to_string().contains("QUJD") && data.get("raw").is_none());
        let same = bridge_result_data("t", &json!({ "content": [{ "type": "text", "text": "{\"a\":1}" }], "structuredContent": { "a": 1 } }));
        assert!(same.get("structuredContent").is_none(), "{same}");
        let wrapped = |texts: &[&str], structured: Value| {
            let blocks: Vec<Value> = texts.iter().map(|t| json!({ "type": "text", "text": t })).collect();
            bridge_result_data("t", &json!({ "content": blocks, "structuredContent": structured })).get("structuredContent").is_none()
        };
        assert!(wrapped(&["SUM=42"], json!({ "result": "SUM=42" })));
        assert!(wrapped(&["42"], json!({ "result": 42 })));
        assert!(wrapped(&["42", crate::mcp_host::RESTARTED_NOTE], json!({ "result": 42 })));
        assert!(wrapped(&["a", "b"], json!({ "result": ["a", "b"] })));
        assert!(!wrapped(&["a"], json!({ "result": ["a", "b"] })));
        assert!(!wrapped(&["SUM=42"], json!({ "result": "SUM=42", "unit": "x" })));
        assert!(!wrapped(&[], json!({ "result": [] })));
    }

    #[test]
    fn server_requests_get_the_launch_folder_as_the_only_root() {
        let dir = std::env::temp_dir().join("cc roots 한글%");
        let reply = server_request_reply("roots/list", json!("srv-1"), &dir);
        assert_eq!(reply["id"], "srv-1");
        let uri = reply["result"]["roots"][0]["uri"].as_str().unwrap();
        assert!(uri.starts_with("file:///") && uri.contains("cc%20roots%20%ED%95%9C%EA%B8%80%25"), "{uri}");
        assert_eq!(reqwest::Url::parse(uri).unwrap().to_file_path().unwrap(), dir);
        assert_eq!(server_request_reply("ping", json!(1), &dir)["result"], json!({}));
        assert_eq!(server_request_reply("sampling/createMessage", json!(2), &dir)["error"]["code"], -32601);
    }

    #[test]
    fn disabled_or_removed_servers_are_retired_and_the_rest_stay() {
        let manager = |servers: Value| McpManager::from_settings(&json!({ "integrations": { "mcp": { "servers": servers } } }));
        let mut live = manager(json!([
            { "name": "keep", "command": "node" }, { "name": "off", "command": "node" }, { "name": "gone", "command": "node" }
        ]));
        let now = manager(json!([{ "name": "keep", "command": "node" }, { "name": "off", "command": "node", "enabled": false }]));
        assert_eq!(live.retire_missing(&now), vec!["off".to_string(), "gone".to_string()]);
        assert_eq!(live.configs().len(), 1);
        assert!(live.retire_missing(&now).is_empty());
    }

    #[test]
    fn deadline_not_elapsed_immediately() {
        let deadline = McpRequestDeadline::new(30);
        let start = std::time::Instant::now();
        assert!(!deadline.is_elapsed(start));
    }

    #[test]
    fn deadline_remaining_positive() {
        let deadline = McpRequestDeadline::new(30);
        let start = std::time::Instant::now();
        let remaining = deadline.remaining(start);
        assert!(remaining.as_secs() <= 30);
        assert!(remaining.as_secs() > 0);
    }

    #[test]
    fn deadline_elapsed_after_wait() {
        let deadline = McpRequestDeadline::new(1);
        let start = std::time::Instant::now();
        std::thread::sleep(std::time::Duration::from_secs(2));
        assert!(deadline.is_elapsed(start));
    }

    #[test]
    fn deadline_remaining_zero_after_elapsed() {
        let deadline = McpRequestDeadline::new(1);
        let start = std::time::Instant::now();
        std::thread::sleep(std::time::Duration::from_secs(2));
        let remaining = deadline.remaining(start);
        assert_eq!(remaining.as_secs(), 0);
    }

    #[test]
    fn default_deadline_is_30_seconds() {
        let deadline = McpRequestDeadline::default_deadline();
        let start = std::time::Instant::now();
        let remaining = deadline.remaining(start);
        assert!(remaining.as_secs() <= 30);
        assert!(remaining.as_secs() > 0);
    }
}

// ---------------------------------------------------------------- 카탈로그 (G-26)
// 원본 `BuiltinMcpCatalog.ts` + `McpSidecarRuntime.ts` + `McpPreflight.ts`.
// 관리형 항목은 설정의 `command`를 곧바로 spawn 하지 않는다 — 카탈로그가
// `connect-mcp-*` 를 이름으로 박아두었기 때문에 PATH 에서 그 이름에 답하는 무엇이든
// 실행되는 것이 이 모듈들이 생긴 이유다. 여기는 그 해석(리소스 루트 → 산출물 →
// digest → 런타임)과 preflight.

/// 원본 `BuiltinMcpSidecar`. `entry` 는 항상 번들 리소스 루트 기준 상대 경로다.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BuiltinMcpSidecar {
    /// `node` · `python`.
    pub kind: String,
    pub entry: String,
    #[serde(default)]
    pub args: Vec<String>,
    /// `scripts/prepare-builtin-mcp.mjs` 가 기록한 hex SHA-256. 없으면 개발 빌드.
    #[serde(default)]
    pub sha256: Option<String>,
    /// `host-bundle` · `packaged-artifact`.
    #[serde(default)]
    pub in_process: Option<String>,
}

/// 원본 `BUILTIN_MCP_CATALOG` — 이 빌드가 실행 대상으로 박아둔 항목들 (원본 데이터 그대로).
#[derive(Debug, Clone)]
pub struct BuiltinMcpDefinition {
    pub id: String,
    pub transport: String,
    pub command: String,
    pub url: Option<String>,
    pub zone: String,
    pub sidecar: Option<BuiltinMcpSidecar>,
}

fn sc(id: &str, entry: &str, sha: &str, in_proc: &str, args: &[&str]) -> (String, Option<BuiltinMcpSidecar>) {
    (id.to_string(), node_sidecar("node", entry, sha, in_proc, args))
}

fn py(id: &str, args: &[&str]) -> (String, Option<BuiltinMcpSidecar>) {
    (
        id.to_string(),
        Some(BuiltinMcpSidecar {
            kind: "python".into(),
            entry: "python/office/server.py".into(),
            args: args.iter().map(|a| a.to_string()).collect(),
            sha256: Some("ace578dc4958b7cc2228a8334d6c27874b89d44e5aae549cdb9fac3182ac033a".into()),
            in_process: None,
        }),
    )
}

fn node_sidecar(kind: &str, entry: &str, sha: &str, in_proc: &str, args: &[&str]) -> Option<BuiltinMcpSidecar> {
    Some(BuiltinMcpSidecar {
        kind: kind.into(),
        entry: entry.into(),
        args: args.iter().map(|a| a.to_string()).collect(),
        sha256: Some(sha.into()),
        in_process: Some(in_proc.into()),
    })
}

pub fn builtin_mcp_catalog() -> &'static [BuiltinMcpDefinition] {
    // digest 는 원본 resources/mcp/manifest.json 의 기록값 (실측 사본).
    static CATALOG: std::sync::OnceLock<Vec<BuiltinMcpDefinition>> = std::sync::OnceLock::new();
    CATALOG.get_or_init(|| {
        let rows: Vec<(String, Option<BuiltinMcpSidecar>)> = vec![
            sc("playwright", "node/playwright/lib/server.cjs", "a6eb4b1662bd13f3680d3788913d14431e1023078f6cbd1dc63d6bff90eb9e30", "packaged-artifact", &[]),
            sc("filesystem", "node/filesystem/server.cjs", "a5973b137d71bb53594756508754b2d3e7c6884cd1ebad9e7d3309a3a745d527", "host-bundle", &[]),
            ("context7".to_string(), None), // http — 로컬 프로세스 없음.
            ("imagesorcery".to_string(), None), // 카탈로그에 sidecar 없음 (원본 그대로).
            sc("comfyui-image", "node/comfyui-image/server.cjs", "2b7c7ea5843ca958d439e8c84dbec833f5ef7003e475a778f8ec8d8f46be569b", "host-bundle", &[]),
            py("excel", &["--domain", "excel"]),
            py("ppt", &["--domain", "ppt"]),
        ];
        rows.into_iter()
            .map(|(id, sidecar)| BuiltinMcpDefinition {
                zone: if id == "playwright" || id == "context7" { "internet-isolated" } else { "confidential-local" }.to_string(),
                transport: if id == "context7" { "http" } else { "stdio" }.to_string(),
                command: if id == "context7" { String::new() } else { format!("connect-mcp-{id}") },
                url: if id == "context7" { Some("https://context7.com/mcp".to_string()) } else { None },
                id,
                sidecar,
            })
            .collect()
    })
}

pub fn get_builtin_mcp_definition(id: &str) -> Option<BuiltinMcpDefinition> {
    builtin_mcp_catalog().iter().find(|d| d.id == id).cloned()
}

/// 원본 `isBuiltinMcpServer` — 관리형 + catalogId + 카탈로그 실재, 셋 다.
pub fn is_builtin_mcp_server(cfg: &McpServerConfig) -> bool {
    cfg.managed == Some(true)
        && cfg.catalog_id.as_deref().map(|c| get_builtin_mcp_definition(c).is_some()) == Some(true)
}

// ---------------------------------------------------------------- 사이드카 런타임

/// 원본 `McpSidecarLaunch` — spawn 가능한 설명.
#[derive(Debug, Clone, Default)]
pub struct McpSidecarLaunch {
    pub command: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

/// 원본 `MCP_RESOURCE_ROOT_ENV` / `setMcpResourceRootOverride`.
pub const MCP_RESOURCE_ROOT_ENV: &str = "CONNECT_MCP_RESOURCE_ROOT";

static MANIFEST_CACHE: std::sync::Mutex<Option<(Option<std::path::PathBuf>, Option<McpSidecarManifest>)>> = std::sync::Mutex::new(None);

/// 원본 `resolveMcpResourceRoot` — 명시 오버라이드는 오답이어도 authoritative
/// (모르면 없음 답. 다른 곳을 조용히 봐서는 안 된다). 그다음 `resources/mcp` 를
/// 최대 8 단계까지 올라가며 찾는다 (빌드 루트 = CARGO_MANIFEST_DIR/../).
pub fn resolve_mcp_resource_root() -> Option<std::path::PathBuf> {
    let explicit = RESOURCE_ROOT_OVERRIDE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .flatten()
        .or_else(|| std::env::var(MCP_RESOURCE_ROOT_ENV).ok().filter(|s| !s.is_empty()));
    if let Some(e) = explicit {
        let p = std::path::PathBuf::from(e);
        return if p.exists() { Some(p) } else { None };
    }
    let mut dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    for _ in 0..8 {
        let candidate = dir.join("resources").join("mcp");
        if candidate.exists() {
            return Some(candidate);
        }
        match dir.parent() {
            Some(p) => dir = p.to_path_buf(),
            None => break,
        }
    }
    None
}

/// 원본 `McpSidecarManifest`.
#[derive(Debug, Clone, serde::Deserialize)]
pub struct McpSidecarManifestEntry {
    pub id: String,
    pub entry: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub license: String,
    pub sha256: String,
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct McpSidecarManifest {
    pub schema: u32,
    pub sidecars: Vec<McpSidecarManifestEntry>,
}

/// 원본 `readSidecarManifest` — 루트당 1회. 이상한 manifest 는 없음으로 취급
/// (missing-sidecar 로 렌더링된다 — 기동 경로에서 예외로 만들지 않는다).
pub fn read_sidecar_manifest() -> Option<McpSidecarManifest> {
    // 원본처럼 캐시는 manifest 를 읽는 함수가 쓴다 (루트당 1회). 경로를 찾는 함수가
    // 캐시를 치면 오버라이드가 움직여도 키가 같아져 stale 한 답을 준다.
    let root = resolve_mcp_resource_root();
    let mut cache = MANIFEST_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if cache.as_ref().map(|(k, _)| *k == root) == Some(true) {
        return cache.as_ref().unwrap().1.clone();
    }
    let manifest = root.as_ref().and_then(|root| {
        let text = std::fs::read_to_string(root.join("manifest.json")).ok()?;
        let parsed: McpSidecarManifest = serde_json::from_str(&text).ok()?;
        Some(parsed)
    });
    *cache = Some((root, manifest.clone()));
    manifest
}

/// 원본 `setMcpResourceRootOverride` — env 보다 우선하는 명시 시임 (테스트와 이상한
/// 배치을 위한 것). 시임이 움직이면 manifest 캐시도 버린다.
static RESOURCE_ROOT_OVERRIDE: std::sync::Mutex<Option<Option<String>>> = std::sync::Mutex::new(None);

pub fn set_mcp_resource_root_override(root: Option<&str>) {
    *RESOURCE_ROOT_OVERRIDE.lock().unwrap_or_else(|e| e.into_inner()) = Some(root.map(|r| r.to_string()));
    // 원본은 오버라이드가 움직일 때 캐시를 지운다.
    MANIFEST_CACHE.lock().unwrap_or_else(|e| e.into_inner()).take();
}

/// 원본 `manifestDigestFor` — 백슬래시 정규화 후 경로로 조회.
pub fn manifest_digest_for(entry: &str) -> Option<String> {
    let normalised = entry.replace('\\', "/");
    read_sidecar_manifest()?.sidecars.iter().find_map(|row| {
        if row.entry.replace('\\', "/") == normalised {
            Some(row.sha256.clone())
        } else {
            None
        }
    })
}

/// 원본 `resolveSidecarEntry` — 카탈로그 산출물의 절대 경로, 없으면 None.
/// 정규화 후 루트 접두 검사: 카탈로그 오타가 루트 밖으로 나가면 거부.
pub fn resolve_sidecar_entry(relative_entry: &str) -> Option<std::path::PathBuf> {
    let root = resolve_mcp_resource_root()?;
    // 원본 `path.resolve` 는 구분자를 정규화한다 — Rust 의 join 은 그대로 붙이므로
    // 여기서 맞춰야 런처 인수가 섞인 경로가 되지 않는다.
    let resolved = std::path::PathBuf::from(root.as_path().to_string_lossy().replace('\\', "/").as_str())
        .join(relative_entry.replace('\\', "/"));
    if !resolved.starts_with(&root) {
        return None;
    }
    if resolved.exists() {
        Some(resolved)
    } else {
        None
    }
}

/// 원본 `hostRequiresNodeSwitch` — 이 프로세스가 Electron 인지 (Rust 빌드는 아니다).
pub fn host_requires_node_switch() -> bool {
    false
}

/// 원본 `canHostNodeChild` — 자식 Node 를 실제로 부울 수 있는가. 원본은 실행
/// 바이너리에 `-e process.exit(42)` 를 물어 확인한다. Rust 빌드는 plain 프로세스라
/// 부울 수 있다 (원본도 plain Node 호스트는 probe 를 생략한다).
pub fn can_host_node_child() -> bool {
    true
}

/// 원본 `resolvePythonRuntime` — 번들 안의 vendored CPython 만 본다 (PATH 아님).
pub fn resolve_python_runtime(platform: &str) -> Option<std::path::PathBuf> {
    let root = resolve_mcp_resource_root()?;
    let candidate = root.join("python").join("runtime").join(if platform == "win32" { "python.exe" } else { "bin/python3" });
    if candidate.exists() {
        Some(candidate)
    } else {
        None
    }
}

/// 원본 `pythonRuntimeIsIntact` — 기록이 없으면 true (개발 트리), 기록이 있는데
/// 파일이 없거나 해시가 다르면 false. 범위는 해석기 바이너리만 (site-packages 아님).
pub fn python_runtime_is_intact() -> bool {
    let Some(root) = resolve_mcp_resource_root() else { return false };
    let runtime_dir = root.join("python").join("runtime");
    let vendor_path = root.join("python").join("vendor.json");
    let recorded: Vec<(String, String)> = match std::fs::read_to_string(&vendor_path) {
        Err(_) => return true, // manifest 전무는 개발 케이스, 변조가 아님.
        Ok(text) => {
            let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
            v.pointer("/python/interpreter")
                .and_then(|a| a.as_array())
                .cloned()
                .unwrap_or_default()
                .iter()
                .filter_map(|e| {
                    Some((e["file"].as_str()?.to_string(), e["sha256"].as_str()?.to_string()))
                })
                .collect()
        }
    };
    if recorded.is_empty() {
        return true;
    }
    for (file, sha) in recorded {
        let target = runtime_dir.join(file.replace('\\', "/"));
        if !target.starts_with(&runtime_dir) {
            return false;
        }
        let Ok(bytes) = std::fs::read(&target) else { return false };
        use sha2::Digest;
        let actual = format!("{:x}", sha2::Sha256::digest(&bytes));
        if actual != sha.to_lowercase() {
            return false;
        }
    }
    true
}

/// 원본 `pythonSidecarLaunch`.
pub fn python_sidecar_launch(interpreter: &Path, script: &Path, args: &[String]) -> McpSidecarLaunch {
    let mut l = McpSidecarLaunch {
        command: interpreter.to_string_lossy().into_owned(),
        args: vec![script.to_string_lossy().into_owned()],
        env: vec![
            ("PYTHONUNBUFFERED".into(), "1".into()),
            ("PYTHONIOENCODING".into(), "utf-8".into()),
            ("PYTHONDONTWRITEBYTECODE".into(), "1".into()),
        ],
    };
    l.args.extend(args.iter().cloned());
    l
}

/// 원본 `nodeSidecarLaunch` — 이 빌드의 런타임은 자기 바이너리 (Electron 아님 → env 없음).
pub fn node_sidecar_launch(script: &Path, args: &[String]) -> McpSidecarLaunch {
    let mut l = McpSidecarLaunch {
        command: std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
        args: vec![script.to_string_lossy().into_owned()],
        env: if host_requires_node_switch() {
            vec![("ELECTRON_RUN_AS_NODE".into(), "1".into())]
        } else {
            Vec::new()
        },
    };
    l.args.extend(args.iter().cloned());
    l
}

// ---------------------------------------------------------------- preflight

/// 원본 `McpPreflightStatus` 10종.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpPreflightStatus {
    Ready,
    Disabled,
    NotManaged,
    UnknownCatalogEntry,
    MissingSidecar,
    HashMismatch,
    RuntimeUnavailable,
    ForbiddenLauncher,
    UntrustedWorkspace,
    RequiresExternalService,
}

impl McpPreflightStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            McpPreflightStatus::Ready => "ready",
            McpPreflightStatus::Disabled => "disabled",
            McpPreflightStatus::NotManaged => "not-managed",
            McpPreflightStatus::UnknownCatalogEntry => "unknown-catalog-entry",
            McpPreflightStatus::MissingSidecar => "missing-sidecar",
            McpPreflightStatus::HashMismatch => "hash-mismatch",
            McpPreflightStatus::RuntimeUnavailable => "runtime-unavailable",
            McpPreflightStatus::ForbiddenLauncher => "forbidden-launcher",
            McpPreflightStatus::UntrustedWorkspace => "untrusted-workspace",
            McpPreflightStatus::RequiresExternalService => "requires-external-service",
        }
    }
}

/// 원본 `McpPreflightResult`. `reason` 은 절대 경로와 환경에서 읽은 값을 담지 않는다
/// (렌더러와 support bundle 에 닿는 문자열 — 계정 이름 노출이 진단 이득 없이 발생).
#[derive(Debug, Clone)]
pub struct McpPreflightResult {
    pub status: McpPreflightStatus,
    pub reason: String,
    pub launch: Option<McpSidecarLaunch>,
    pub in_process: bool,
}

/// 원본 `FORBIDDEN_MANAGED_LAUNCHERS` — 런처/셸은 관리형 항목에서 런타임에 코드를
/// 끌어온다. 고정·해시 검증 카탈로그의 취지를 무너뜨리고 네트워크 없는 기계에서
/// 통째로 실패한다. 사용자 정의 서버는 대상이 아니다.
pub const FORBIDDEN_MANAGED_LAUNCHERS: [&str; 18] = [
    "npx", "npm", "pnpm", "yarn", "bun",
    "uv", "uvx", "pip", "pip3", "pipx",
    "dotnet", "git", "curl", "wget", "powershell", "pwsh", "cmd", "sh",
];

/// 원본 `isForbiddenManagedLauncher` — 디렉터리와 실행 접미사를 벗긴 뒤 대조.
/// (`bash` 는 원본 목록에 있다 — Rust 배열은 고정 길이라 18+1 을 따로 둔다.)
pub fn is_forbidden_managed_launcher(command: &str) -> bool {
    let base = command.rsplit(['/', '\\']).next().unwrap_or(command).to_lowercase();
    let base = base.strip_suffix(".exe").or_else(|| base.strip_suffix(".cmd")).or_else(|| base.strip_suffix(".bat")).or_else(|| base.strip_suffix(".com")).or_else(|| base.strip_suffix(".ps1")).unwrap_or(&base);
    FORBIDDEN_MANAGED_LAUNCHERS.contains(&base) || base == "bash"
}

/// 원본 `McpPreflightOptions` — `None` 은 호출자가 신뢰를 모델링하지 않는다는 뜻
/// (CLI). 명시적 `false` 만 차단한다.
pub fn preflight_mcp_server(cfg: &McpServerConfig, workspace_trusted: Option<bool>) -> McpPreflightResult {
    if !cfg.enabled {
        return McpPreflightResult { status: McpPreflightStatus::Disabled, reason: "Server is disabled.".into(), launch: None, in_process: false };
    }
    if cfg.managed != Some(true) || cfg.catalog_id.is_none() {
        return McpPreflightResult {
            status: McpPreflightStatus::NotManaged,
            reason: "User-defined server; the app makes no provenance claim about it.".into(),
            launch: None,
            in_process: false,
        };
    }
    let Some(definition) = cfg.catalog_id.as_deref().and_then(get_builtin_mcp_definition) else {
        return McpPreflightResult {
            status: McpPreflightStatus::UnknownCatalogEntry,
            reason: format!("Unknown managed catalog entry: {}.", cfg.catalog_id.as_deref().unwrap_or("")),
            launch: None,
            in_process: false,
        };
    };
    if workspace_trusted == Some(false) {
        return McpPreflightResult { status: McpPreflightStatus::UntrustedWorkspace, reason: "Managed MCP servers do not start in an untrusted workspace.".into(), launch: None, in_process: false };
    }
    preflight_definition(&definition)
}

/// 원본 `digestMismatch` — 강한 출처 우선 (카탈로그 pin → manifest). 둘 다 없으면 검사할 것 없음(정당).
/// 다르면 경고가 아니라 거부한다 — 해시가 안 맞는 산출물은 파손 설치이거나 대체 파일이다.
/// preflight 가 해석한 런처를 설정 설정으로 — 이름·transport 는 그대로, 런처만.
fn launch_config(cfg: &McpServerConfig, l: &McpSidecarLaunch) -> McpServerConfig {
    McpServerConfig {
        name: cfg.name.clone(),
        label: cfg.label.clone(),
        transport: cfg.transport.clone(),
        command: l.command.clone(),
        // 원본 `[...args, ...(server.args ?? [])]` — 해석 런처 뒤로 설정 args 를 붙인다.
        args: [l.args.clone(), cfg.args.clone()].concat(),
        env: l.env.clone(),
        headers: cfg.headers.clone(),
        url: cfg.url.clone(),
        enabled: cfg.enabled,
        request_timeout_ms: cfg.request_timeout_ms,
        managed: cfg.managed,
        catalog_id: cfg.catalog_id.clone(),
        execution_zone: cfg.execution_zone.clone(),
        policy: cfg.policy.clone(),
        keep_running: cfg.keep_running,
    }
}

fn digest_mismatch(sidecar: &BuiltinMcpSidecar, resolved_entry: &Path) -> Option<McpPreflightResult> {
    let expected = sidecar
        .sha256
        .as_deref()
        .map(|s| s.to_lowercase())
        .or_else(|| manifest_digest_for(&sidecar.entry).map(|s| s.to_lowercase()));
    let Some(expected) = expected else { return None };
    let Ok(bytes) = std::fs::read(resolved_entry) else {
        return Some(McpPreflightResult { status: McpPreflightStatus::HashMismatch, reason: "The bundled sidecar does not match the release manifest.".into(), launch: None, in_process: false });
    };
    use sha2::Digest;
    let actual = format!("{:x}", sha2::Sha256::digest(&bytes));
    if actual == expected {
        return None;
    }
    Some(McpPreflightResult { status: McpPreflightStatus::HashMismatch, reason: "The bundled sidecar does not match the release manifest.".into(), launch: None, in_process: false })
}

fn refused(status: McpPreflightStatus, reason: &str) -> McpPreflightResult {
    McpPreflightResult { status, reason: reason.into(), launch: None, in_process: false }
}

/// 원본 `preflightDefinition` — 카탈로그 쪽 절반. 순서가 곧 규칙이다.
pub fn preflight_definition(definition: &BuiltinMcpDefinition) -> McpPreflightResult {
    // http 항목은 로컬 프로세스가 없다 — offline 동작을 충족할 수 없고 그것을 말한다.
    if definition.transport == "http" {
        return refused(McpPreflightStatus::RequiresExternalService, "This server is an external HTTP service and cannot run locally.");
    }
    let Some(sidecar) = &definition.sidecar else {
        // 카탈로그에 sidecar 없는 stdio 항목은 PATH 조회로 떨어진다 — 이 모듈이 생긴 이유.
        return refused(McpPreflightStatus::MissingSidecar, "No bundled sidecar is declared for this server in this build.");
    };
    if is_forbidden_managed_launcher(&definition.command) {
        return refused(McpPreflightStatus::ForbiddenLauncher, "A managed server may not launch through a package runner or shell.");
    }
    // python — 해석기는 번들 안만 본다 (PATH 아님). in-process 라우트가 없으니 없음이 최종이다.
    if sidecar.kind == "python" {
        let platform = if cfg!(target_os = "windows") { "win32" } else { "other" };
        let Some(interpreter) = resolve_python_runtime(platform) else {
            return refused(McpPreflightStatus::RuntimeUnavailable, "This server needs the bundled Python runtime, which this installation does not have.");
        };
        let Some(script) = sidecar_entry_or_refuse(sidecar) else {
            return refused(McpPreflightStatus::MissingSidecar, "The bundled sidecar is not present in this installation.");
        };
        if let Some(m) = digest_mismatch(sidecar, &script) {
            return m;
        }
        // 해석기가 실제로 실행하는 것이므로 해석기도 검사한다 (비대칭이 요점).
        if !python_runtime_is_intact() {
            return refused(McpPreflightStatus::HashMismatch, "The bundled Python runtime does not match the release manifest.");
        }
        return McpPreflightResult { status: McpPreflightStatus::Ready, reason: "Ready.".into(), launch: Some(python_sidecar_launch(&interpreter, &script, &sidecar.args)), in_process: false };
    }
    if sidecar.kind != "node" {
        return refused(McpPreflightStatus::RuntimeUnavailable, &format!("This server needs a bundled {} runtime, which this build does not ship.", sidecar.kind));
    }
    // 라우트 선택은 파일 검사보다 먼저.
    if !can_host_node_child() {
        if sidecar.in_process.as_deref() == Some("host-bundle") {
            return McpPreflightResult { status: McpPreflightStatus::Ready, reason: "Ready (in-process).".into(), launch: None, in_process: true };
        }
        if sidecar.in_process.as_deref() == Some("packaged-artifact") {
            let Some(artifact) = resolve_sidecar_entry(&sidecar.entry) else {
                return refused(McpPreflightStatus::MissingSidecar, "The bundled sidecar is not present in this installation.");
            };
            if let Some(m) = digest_mismatch(sidecar, &artifact) {
                return m;
            }
            // 원본은 여기서 createRequire 로드(McpPackagedSidecar) — 이 빌드는 JS 산출물을
            // 인프로세스로 로드할 경로가 없다. 산출물+digest 는 통과, launch 는 child 경로로 준다.
            return McpPreflightResult { status: McpPreflightStatus::Ready, reason: "Ready (in-process).".into(), launch: Some(node_sidecar_launch(&artifact, &sidecar.args)), in_process: true };
        }
        return refused(McpPreflightStatus::RuntimeUnavailable, "This build cannot host a sidecar process, and this server has no in-process form.");
    }
    let Some(entry) = sidecar_entry_or_refuse(sidecar) else {
        // host-bundle 은 산출물 없이도 동작한다; 산출물이 곧 그 서버는 동작하지 않는다.
        if sidecar.in_process.as_deref() == Some("host-bundle") {
            return McpPreflightResult { status: McpPreflightStatus::Ready, reason: "Ready (in-process).".into(), launch: None, in_process: true };
        }
        return refused(McpPreflightStatus::MissingSidecar, "The bundled sidecar is not present in this installation.");
    };
    if let Some(m) = digest_mismatch(sidecar, &entry) {
        return m;
    }
    McpPreflightResult {
        status: McpPreflightStatus::Ready,
        reason: "Ready.".into(),
        launch: Some(node_sidecar_launch(&entry, &sidecar.args)),
        in_process: false,
    }
}

fn sidecar_entry_or_refuse(sidecar: &BuiltinMcpSidecar) -> Option<std::path::PathBuf> {
    resolve_sidecar_entry(&sidecar.entry)
}

/// 원본 `loadPackagedNodeSidecar` — 산출물이 없으면 undefined (호출자가 preflight
/// 상태로 변환한다). 이 빌드는 JS 산출물을 인프로세스로 로드하지 않으므로 항상 None.
pub fn load_packaged_node_sidecar(entry: &str, export_names: &[&str], config: Option<&Value>) -> Option<Value> {
    let _ = (entry, export_names, config);
    None
}

#[cfg(test)]
mod tests_g26 {
    use super::*;

    fn cfg(catalog: &str) -> McpServerConfig {
        McpServerConfig {
            name: catalog.into(),
            managed: Some(true),
            catalog_id: Some(catalog.into()),
            ..Default::default()
        }
    }

    #[test]
    fn catalog_matches_original_data() {
        // 원본 BuiltinMcpCatalog.ts 의 7종·zone·sidecar kind·digest.
        let c = builtin_mcp_catalog();
        assert_eq!(c.len(), 7);
        let ids: Vec<String> = c.iter().map(|d| d.id.clone()).collect();
        assert_eq!(ids, vec!["playwright", "filesystem", "context7", "imagesorcery", "comfyui-image", "excel", "ppt"]);
        assert_eq!(get_builtin_mcp_definition("playwright").unwrap().zone, "internet-isolated");
        assert_eq!(get_builtin_mcp_definition("filesystem").unwrap().zone, "confidential-local");
        assert!(get_builtin_mcp_definition("context7").unwrap().sidecar.is_none());
        assert!(get_builtin_mcp_definition("imagesorcery").unwrap().sidecar.is_none());
        assert_eq!(get_builtin_mcp_definition("excel").unwrap().sidecar.as_ref().unwrap().kind, "python");
        assert_eq!(get_builtin_mcp_definition("excel").unwrap().sidecar.as_ref().unwrap().args, vec!["--domain", "excel"]);
        assert_eq!(get_builtin_mcp_definition("playwright").unwrap().sidecar.as_ref().unwrap().in_process.as_deref(), Some("packaged-artifact"));
        assert_eq!(get_builtin_mcp_definition("filesystem").unwrap().sidecar.as_ref().unwrap().in_process.as_deref(), Some("host-bundle"));
        assert!(get_builtin_mcp_definition("nope").is_none());
    }

    #[test]
    fn is_builtin_requires_all_three() {
        let mut c = cfg("filesystem");
        assert!(is_builtin_mcp_server(&c));
        c.managed = None; // 사용자 정의.
        assert!(!is_builtin_mcp_server(&c));
        c.managed = Some(true);
        c.catalog_id = Some("nope".into()); // 카탈로그 밖 id.
        assert!(!is_builtin_mcp_server(&c));
    }

    #[test]
    fn preflight_gate_order() {
        // disabled 가 첫 관문 — 카탈로그 id 가 틀려도 disabled 가 먼저 나온다.
        let mut c = cfg("nope");
        c.enabled = false;
        assert_eq!(preflight_mcp_server(&c, None).status, McpPreflightStatus::Disabled);
        // not-managed 가 그다음.
        let mut c = cfg("filesystem");
        c.managed = None;
        assert_eq!(preflight_mcp_server(&c, None).status, McpPreflightStatus::NotManaged);
        // unknown-catalog-entry.
        assert_eq!(preflight_mcp_server(&cfg("nope"), None).status, McpPreflightStatus::UnknownCatalogEntry);
        // untrusted-workspace — 명시 false 만 차단 (None 는 통과).
        assert_eq!(preflight_mcp_server(&cfg("context7"), Some(false)).status, McpPreflightStatus::UntrustedWorkspace);
        assert_eq!(preflight_mcp_server(&cfg("context7"), None).status, McpPreflightStatus::RequiresExternalService);
    }

    #[test]
    fn forbidden_launchers_rule() {
        assert!(is_forbidden_managed_launcher("npx"));
        assert!(is_forbidden_managed_launcher("C:/tools/pnpm"));
        assert!(is_forbidden_managed_launcher("bash"));
        assert!(is_forbidden_managed_launcher("Powershell.EXE"));
        assert!(!is_forbidden_managed_launcher("connect-mcp-filesystem"));
        // 판정은 카탈로그의 command 에 대해 한다 (사용자 설정 command 아님 — 관리형 항목의
        // command 는 카탈로그에 고정된다). 그래서 카탈로그 7종 중 걸리는 것은 없다.
        for d in builtin_mcp_catalog() {
            assert!(!is_forbidden_managed_launcher(&d.command), "{}", d.id);
        }
        // 사용자 정의 서버는 이 규칙의 대상이 아니다 — not-managed 로 답한다.
        assert_eq!(preflight_mcp_server(&McpServerConfig { name: "custom".into(), command: "npx".into(), ..Default::default() }, None).status, McpPreflightStatus::NotManaged);
        // 원본은 카탈로그 쪽 절반을 분리해 테스트가 정의를 직접 구동하게 했다 — 그 분기 검증.
        // 런처 검사는 파일·런타임 검사보다 먼저다 (코드를 런타임에 끌어오는 것이 요점).
        let d = BuiltinMcpDefinition {
            id: "filesystem".to_string(),
            transport: "stdio".to_string(),
            command: "npx".to_string(),
            url: None,
            zone: "confidential-local".to_string(),
            sidecar: node_sidecar("node", "node/filesystem/server.cjs", "a5973b137d71bb53594756508754b2d3e7c6884cd1ebad9e7d3309a3a745d527", "host-bundle", &[]),
        };
        assert_eq!(preflight_definition(&d).status, McpPreflightStatus::ForbiddenLauncher);
    }

    static RESOURCE_ROOT_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn resource_root_and_entry_rules() {
        let _guard = RESOURCE_ROOT_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // 전역 시임을 쓰는 테스트들이 있으니 명시적으로 비우고 시작한다.
        set_mcp_resource_root_override(None);
        // 이 빌드에 resources/mcp 는 없다 (실측) — 없음이 정당한 답이고,
        // 그래서 카탈로그 항목은 missing-sidecar 로 렌더링된다 (PATH 조회가 아니라).
        assert!(resolve_mcp_resource_root().is_none());
        assert!(manifest_digest_for("node/filesystem/server.cjs").is_none());
        // 원본 `resolveMcpResourceRoot`: 명시 오버라이드는 오답이어도 authoritative —
        // 다른 곳을 조용히 보면 안 된다 ("시켰다, 딴 곳을 봤다, 실행했다").
        set_mcp_resource_root_override(Some("Z:\\definitely-not-here"));
        assert!(resolve_mcp_resource_root().is_none());
        assert!(resolve_sidecar_entry("node/filesystem/server.cjs").is_none());
        // 시임이 env 보다 우선한다 (원본 `resourceRootOverride ?? env`).
        std::env::set_var(MCP_RESOURCE_ROOT_ENV, "Z\\also-not-here");
        assert!(resolve_mcp_resource_root().is_none());
        std::env::remove_var(MCP_RESOURCE_ROOT_ENV);
        set_mcp_resource_root_override(None);
    }

    #[test]
    fn preflight_routes_by_in_process_form() {
        let _guard = RESOURCE_ROOT_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_mcp_resource_root_override(None);
        // 이 빌드에는 resources/mcp 가 없다 (실측). 원본 규칙대로:
        //  - host-bundle 은 산출물 없이도 ready (서버 모듈이 호스트에 컴파일됨).
        //  - packaged-artifact 는 산출물이 곧 그 서버이므로 missing-sidecar.
        let f = get_builtin_mcp_definition("filesystem").unwrap();
        let r = preflight_definition(&f);
        assert_eq!(r.status, McpPreflightStatus::Ready);
        assert!(r.in_process);
        let p = get_builtin_mcp_definition("playwright").unwrap();
        assert_eq!(preflight_definition(&p).status, McpPreflightStatus::MissingSidecar);
        // 카탈로그에 sidecar 없는 stdio 항목 (imagesorcery) 도 같은 답 — PATH 조회로 떨어지지 않는다.
        assert_eq!(preflight_definition(&get_builtin_mcp_definition("imagesorcery").unwrap()).status, McpPreflightStatus::MissingSidecar);
    }

    #[test]
    fn python_runtime_absent_is_terminal() {
        let _guard = RESOURCE_ROOT_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_mcp_resource_root_override(None);
        let d = get_builtin_mcp_definition("excel").unwrap();
        let r = preflight_definition(&d);
        // 해석기 없음 → runtime-unavailable (강등이 아니라 사실).
        assert_eq!(r.status, McpPreflightStatus::RuntimeUnavailable);
        assert!(r.launch.is_none());
    }

    #[test]
    fn packaged_artifact_needs_the_artifact() {
        let _guard = RESOURCE_ROOT_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_mcp_resource_root_override(None);
        // packaged-artifact + 산출물 없음 → missing-sidecar (in-process 형식이
        // '원리상 존재'라는 이유로 ready 를 주면 안 된다 — 첫 도구 호출에서 죽는다).
        let sidecar = BuiltinMcpSidecar {
            kind: "node".into(),
            entry: "node/playwright/lib/server.cjs".into(),
            args: vec![],
            sha256: None,
            in_process: Some("packaged-artifact".into()),
        };
        let d = BuiltinMcpDefinition {
            id: "playwright".to_string(),
            transport: "stdio".to_string(),
            command: "connect-mcp-playwright".to_string(),
            url: None,
            zone: "internet-isolated".to_string(),
            sidecar: Some(sidecar),
        };
        let r = preflight_definition(&d);
        assert_eq!(r.status, McpPreflightStatus::MissingSidecar);
    }

    #[test]
    fn load_packaged_node_sidecar_is_none_here() {
        let _guard = RESOURCE_ROOT_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_mcp_resource_root_override(None);
        assert!(load_packaged_node_sidecar("node/playwright/lib/server.cjs", &["createServer"], None).is_none());
    }

    /// G-26 배선 — agent.rs 가 실제로 타는 경로: 관리형 서버는 preflight 를 통과해야
    /// 연결된다. 통과하지 못하면 spawn 하지 않고 상태를 남긴다 (원본 `McpLifecycle` 규칙).
    #[test]
    fn manager_connect_gates_managed_servers() {
        let _guard = RESOURCE_ROOT_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_mcp_resource_root_override(None);
        let settings = json!({ "integrations": { "mcp": { "enabled": true, "servers": [
            { "name": "managed", "transport": "stdio", "command": "connect-mcp-filesystem", "managed": true, "catalogId": "filesystem" },
            { "name": "custom", "transport": "stdio", "command": "connect-mcp-filesystem" }
        ]}}});
        let mut mgr = McpManager::from_settings(&settings);
        // 관리형 — 산출물 없는 빌드에서 in-process 로 준비된다 → 이 빌드에 로드 경로가 없어 거부.
        let res = mgr.connect("managed", &std::env::temp_dir());
        let err = res.as_ref().err().expect("preflight 를 통과하지 못한 관리형은 spawn 하면 안 된다").msg();
        assert!(err.contains("in-process only"), "{err}");
        assert_eq!(mgr.preflight_status("managed").unwrap().status, McpPreflightStatus::Ready);
        // 사용자 정의 — 같은 command 를 갖지만 이 규칙의 대상이 아니다 (원본도 `if (server.managed)`
        // 안에서만 부르고, readiness 평가도 관리형 외에는 continue). 그래서 이 쪽엔 기록이 없다.
        assert!(mgr.preflight_status("custom").is_none());
        // 상태 요약에 preflight 가 싣는다 — 원본 `status()` 의 그 필드 (남지 않은 이유가 그것이다).
        let s = mgr.states();
        let managed = s.iter().find(|r| r["name"] == "managed").unwrap();
        assert_eq!(managed["preflight"], json!("ready"));
        assert_eq!(s.iter().find(|r| r["name"] == "custom").unwrap()["preflight"], Value::Null);
    }

    /// G-26 — 산출물이 있고 digest 가 기록된 경우, 해석된 런처가 설정 command 를
    /// 대체한다 (PATH 조회 아님). digest 없는 개발 트리는 검사 생략 → ready + launch.
    #[test]
    fn resolved_launch_replaces_the_path_lookup() {
        let _guard = RESOURCE_ROOT_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("connect-g26-{}", uuid::Uuid::new_v4()));
        let entry_dir = root.join("node").join("filesystem");
        std::fs::create_dir_all(&entry_dir).unwrap();
        let entry = entry_dir.join("server.cjs");
        std::fs::write(&entry, "console.log('sidecar')").unwrap();
        set_mcp_resource_root_override(Some(root.to_str().unwrap()));

        let d = get_builtin_mcp_definition("filesystem").unwrap();
        // digest 가 전혀 기록되지 않으면 검사할 것이 없다 (개발 트리) → ready + launch.
        let mut unpinned = d.clone();
        unpinned.sidecar.as_mut().unwrap().sha256 = None;
        let r = preflight_definition(&unpinned);
        assert_eq!(r.status, McpPreflightStatus::Ready);
        assert!(!r.in_process, "산출물이 있으니 child 경로");
        let l = r.launch.expect("launch 있어야 함");
        // 원본 `path.resolve` 기준으로 비교 (구분자 정규화 포함).
        assert_eq!(l.args[0].replace("\\", "/"), entry.to_string_lossy().replace("\\", "/"));

        // 카탈로그 pin 은 우선한다 (asar 안이라 resources 디렉터리 편집으로 닿지 않는다) —
        // 그래서 이 빌드의 filesystem pin 은 원본 산출물 바이트이고, 여기 임시 파일은 안 맞는다.
        assert_eq!(preflight_definition(&d).status, McpPreflightStatus::HashMismatch);
        // pin 이 없을 때 manifest 가 그 경로를 기록하면 그 값과 비교한다 — 같으면 통과.
        use sha2::Digest;
        let actual = format!("{:x}", sha2::Sha256::digest(&std::fs::read(&entry).unwrap()));
        std::fs::write(root.join("manifest.json"), json!({"schema":1,"sidecars":[{"id":"filesystem","entry":"node/filesystem/server.cjs","version":"1.0.0","license":"MIT","sha256":actual}]}).to_string()).unwrap();
        // 캐시는 루트당 1회 (원본) — 시임을 움직여 무효화한다.
        set_mcp_resource_root_override(Some(root.to_str().unwrap()));
        assert_eq!(manifest_digest_for("node/filesystem/server.cjs").unwrap(), actual);
        assert_eq!(preflight_definition(&unpinned).status, McpPreflightStatus::Ready);
        // 기록된 값과 다른 파일은 거부 (파손 설치) — pin 이든 manifest 든 같게 거부.
        std::fs::write(&entry, "console.log('tampered')").unwrap();
        assert_eq!(preflight_definition(&unpinned).status, McpPreflightStatus::HashMismatch);

        set_mcp_resource_root_override(None);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn launcher_env_rules() {
        // python launch 는 버퍼링/인코딩 env 를 싣는다 (원본 — 한국어 cp949 에서 죽는다).
        let l = python_sidecar_launch(Path::new("C:/rt/python.exe"), Path::new("C:/rt/s.py"), &["--domain".into(), "excel".into()]);
        assert_eq!(l.args, vec!["C:/rt/s.py", "--domain", "excel"]);
        assert!(l.env.iter().any(|(k, v)| k == "PYTHONIOENCODING" && v == "utf-8"));
        assert!(l.env.iter().any(|(k, v)| k == "PYTHONUNBUFFERED" && v == "1"));
        // node launch 는 Electron 이 아니면 env 를 싣지 않는다.
        let n = node_sidecar_launch(Path::new("x.cjs"), &[]);
        assert_eq!(n.args, vec!["x.cjs"]);
        assert!(n.env.is_empty());
    }

    #[tokio::test]
    async fn http_transport_does_not_panic_in_tokio_runtime() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        drop(l);
        let t = McpHttpTransport::new(
            &format!("http://127.0.0.1:{port}/mcp"),
            Duration::from_millis(200),
        )
        .unwrap();
        let res = t.send(&json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }), Duration::from_millis(200));
        assert!(res.is_err());
    }

    #[test]
    fn streamable_http_sse_response_is_parsed_like_json() {
        // 보통 JSON 응답 — 그대로.
        let v = parse_mcp_http_response_body(
            "application/json",
            r#"{"jsonrpc":"2.0","id":1,"result":{"ok":true}}"#,
            &json!(1),
        )
        .unwrap();
        assert_eq!(v["result"]["ok"], true);

        // BUG-113: `text/event-stream` 응답 — `data:` 줄에서 JSON-RPC 본문을 읽어낸다.
        let sse = "event: message\r\ndata: {\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"ok\":true}}\r\n\r\n";
        let v = parse_mcp_http_response_body("text/event-stream; charset=utf-8", sse, &json!(1)).unwrap();
        assert_eq!(v["result"]["ok"], true);

        // 여러 이벤트가 오면 마지막(최종) 이벤트를 쓴다.
        let sse_multi = "data: {\"jsonrpc\":\"2.0\",\"id\":1,\"progress\":1}\n\n\
                          data: {\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"ok\":true}}\n\n";
        let v = parse_mcp_http_response_body("text/event-stream", sse_multi, &json!(1)).unwrap();
        assert_eq!(v["result"]["ok"], true);

        // 응답 뒤에 알림·서버 요청이 와도 내 id 의 응답을 고른다.
        let trailing = "data: {\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"ok\":true}}\n\n\
                        data: {\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n\n\
                        data: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/message\"}\n\n";
        let v = parse_mcp_http_response_body("text/event-stream", trailing, &json!(1)).unwrap();
        assert_eq!(v["result"]["ok"], true);

        // 빈 스트림 — 에러.
        assert!(parse_mcp_http_response_body("text/event-stream", "", &json!(1)).is_err());
    }

    #[test]
    fn streamable_http_transport_decodes_a_real_sse_response() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            use std::io::{Read, Write};
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            let sse_body = "data: {\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"tools\":[]}}\n\n";
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse_body}",
                sse_body.len()
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.shutdown(std::net::Shutdown::Both);
        });
        let t = McpHttpTransport::new(&format!("http://127.0.0.1:{port}/mcp"), Duration::from_secs(5)).unwrap();
        let res = t.send(&json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }), Duration::from_secs(5));
        server.join().unwrap();
        assert_eq!(res.unwrap(), json!({ "tools": [] }));
    }

    #[test]
    fn an_expired_http_session_is_initialized_again_and_the_call_retried_once() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/mcp", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let mut sessions = 0;
            for mut stream in listener.incoming().flatten() {
                let mut request = String::new();
                let mut buf = [0u8; 4096];
                // 헤더와 본문(JSON 객체 하나)이 다 올 때까지 읽는다.
                while !request.split_once("\r\n\r\n").is_some_and(|(_, body)| serde_json::from_str::<Value>(body).is_ok()) {
                    let n = stream.read(&mut buf).unwrap();
                    assert!(n > 0);
                    request.push_str(&String::from_utf8_lossy(&buf[..n]));
                }
                let (status, extra, body) = if request.contains("\"method\":\"initialize\"") {
                    sessions += 1;
                    ("200 OK", format!("Mcp-Session-Id: s{sessions}\r\n"), r#"{"jsonrpc":"2.0","id":1,"result":{}}"#)
                } else if request.contains("notifications/initialized") {
                    ("202 Accepted", String::new(), "")
                } else if request.to_ascii_lowercase().contains("mcp-session-id: s1") {
                    ("404 Not Found", String::new(), "session expired")
                } else {
                    ("200 OK", String::new(), r#"{"jsonrpc":"2.0","id":2,"result":{"again":true}}"#)
                };
                let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
        });
        let t = McpHttpTransport::new(&url, Duration::from_secs(5)).unwrap();
        let wait = Duration::from_secs(5);
        t.send(&json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize" }), wait).unwrap();
        let res = t.send(&json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call" }), wait);
        assert_eq!(res.unwrap(), json!({ "again": true }));
    }

    #[cfg(windows)]
    #[test]
    fn a_server_ping_reusing_our_id_is_answered_and_not_taken_as_the_result() {
        // 서버가 결과보다 먼저 같은 id 로 ping 을 보내고, 답을 받아야 결과를 낸다.
        let script = r#"
$reader = New-Object System.IO.StreamReader([System.Console]::OpenStandardInput())
function Send($o) { [System.Console]::Out.WriteLine(($o | ConvertTo-Json -Compress -Depth 8)); [System.Console]::Out.Flush() }
while ($null -ne ($line = $reader.ReadLine())) {
  $req = $line | ConvertFrom-Json
  if ($req.method -eq 'initialize') { Send @{ jsonrpc = '2.0'; id = $req.id; result = @{ capabilities = @{} } } }
  elseif ($req.method -eq 'tools/list') { Send @{ jsonrpc = '2.0'; id = $req.id; result = @{ tools = @(@{ name = 'echo' }) } } }
  elseif ($req.method -eq 'tools/call') {
    Send @{ jsonrpc = '2.0'; id = $req.id; method = 'ping' }
    $reply = $reader.ReadLine() | ConvertFrom-Json
    $text = "answered=$($reply.id -eq $req.id -and $null -ne $reply.result)"
    Send @{ jsonrpc = '2.0'; id = $req.id; result = @{ content = @(@{ type = 'text'; text = $text }) } }
  }
}
"#;
        let path = std::env::temp_dir().join(format!("connect-mcp-ping-{}.ps1", uuid::Uuid::new_v4()));
        std::fs::write(&path, script).unwrap();
        let cfg = McpServerConfig {
            name: "ping".into(),
            transport: "stdio".into(),
            command: "powershell".into(),
            args: vec!["-NoProfile".into(), "-ExecutionPolicy".into(), "Bypass".into(), "-File".into(), path.to_string_lossy().into_owned()],
            ..Default::default()
        };
        let mut lc = McpLifecycle::new("ping");
        lc.connect(&cfg, &std::env::temp_dir()).unwrap();
        let out = lc.call("echo", &json!({})).unwrap();
        assert_eq!(out["content"][0]["text"], "answered=True", "{out}");
        lc.close();
        let _ = std::fs::remove_file(&path);
    }

    /// 8차 QA(M-RT-03, 2026-12-04): HTTP 401(+평문 바디)이 상태 코드를 가리고 JSON 파싱 오류
    /// ("expected value at line 1 column 1")만 노출했다 — 상태 코드가 그대로 드러나야 한다.
    #[test]
    fn streamable_http_transport_surfaces_the_status_code_not_a_json_parse_error() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            use std::io::{Read, Write};
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            let body = "Unauthorized: missing API key";
            let resp = format!(
                "HTTP/1.1 401 Unauthorized\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.shutdown(std::net::Shutdown::Both);
        });
        let t = McpHttpTransport::new(&format!("http://127.0.0.1:{port}/mcp"), Duration::from_secs(5)).unwrap();
        let res = t.send(&json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }), Duration::from_secs(5));
        server.join().unwrap();
        let err = res.unwrap_err().msg();
        assert!(err.contains("401"), "the status code must survive, got: {err}");
        assert!(!err.contains("expected value"), "must not be masked by a JSON parse error, got: {err}");
    }

    /// 17차 QA(2026-12-04, CH-03D-SSE): keep-alive 주석만 계속 보내고 실제 JSON-RPC
    /// `data:` 이벤트는 끝내 오지 않는 `text/event-stream` 서버 — 전엔 `effective_timeout`
    /// 에서 끊기긴 했지만(무한 정지는 아님) reqwest 가 내는 "error decoding response body"
    /// 라는 문구가 시간 초과임을 알아보기 어려웠다. `is_timeout()` 판정을 거친 뒤에는 유한
    /// 시간 안에 "timed out" 이 분명히 드러난 메시지로 끊긴다.
    #[test]
    fn streamable_http_transport_times_out_clearly_on_a_keep_alive_stream_that_never_completes() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            use std::io::{Read, Write};
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            let _ = stream.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
            );
            // 진짜 데이터 이벤트 없이 keep-alive 주석만 — 클라이언트가 시간 초과로 끊을 때까지.
            for _ in 0..5 {
                if stream.write_all(b"6\r\n: hi\n\n\r\n").is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        });
        let t = McpHttpTransport::new(&format!("http://127.0.0.1:{port}/mcp"), Duration::from_millis(300)).unwrap();
        let started = std::time::Instant::now();
        let res = t.send(&json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }), Duration::from_millis(300));
        let elapsed = started.elapsed();
        server.join().unwrap();
        let err = res.unwrap_err().msg();
        assert!(err.contains("timed out"), "must clearly say it timed out, got: {err}");
        assert!(
            !err.contains("decoding response body"),
            "must not leak the confusing raw reqwest wording, got: {err}"
        );
        assert!(elapsed < Duration::from_secs(5), "must not hang past the configured timeout: {elapsed:?}");
    }

    #[test]
    fn a_call_blocked_on_a_server_that_never_reads_stdin_can_be_aborted_and_shut_down() {
        let args: Vec<String> = ["-NoProfile", "-Command", "Start-Sleep 30"].iter().map(|a| a.to_string()).collect();
        let transport = Arc::new(McpStdioTransport::spawn("powershell", &args, &std::env::temp_dir(), &[]).unwrap());
        let t = transport.clone();
        let started = std::time::Instant::now();
        let worker = std::thread::spawn(move || {
            // 파이프 버퍼보다 큰 요청 — 읽지 않는 상대에게는 쓰기가 끝나지 않는다.
            let msg = json!({ "jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": { "blob": "x".repeat(4 << 20) } });
            t.send(&msg, Duration::from_secs(25))
        });
        std::thread::sleep(Duration::from_millis(700));
        transport.abort();
        let res = worker.join().unwrap();
        assert!(matches!(res, Err(McpError::Aborted)), "{res:?}");
        transport.shutdown();
        assert!(started.elapsed() < Duration::from_secs(10), "{:?}", started.elapsed());
    }

    #[test]
    fn an_sse_answer_is_returned_while_the_server_keeps_the_stream_open() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            use std::io::{Read, Write};
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            let event = "data: {\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"tools\":[]}}\n\n";
            let _ = stream.write_all(
                format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{event}\r\n", event.len()).as_bytes(),
            );
            // 스트림을 닫지 않는다 — 상대가 끊을 때까지(최대 20초).
            let _ = stream.set_read_timeout(Some(Duration::from_secs(20)));
            let _ = stream.read(&mut buf);
        });
        let t = McpHttpTransport::new(&format!("http://127.0.0.1:{port}/mcp"), Duration::from_secs(15)).unwrap();
        let started = std::time::Instant::now();
        let res = t.send(&json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }), Duration::from_secs(15));
        assert_eq!(res.unwrap(), json!({ "tools": [] }));
        assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
        drop(t);
        server.join().unwrap();
    }

    #[test]
    fn from_flexible_value_deduplicates_id_and_name_aliases() {
        let raw = json!({
            "id": "qa-mock-mcp",
            "name": "qa-mock-mcp",
            "transport": "stdio",
            "type": "stdio",
            "command": "node",
            "args": ["d:\\0.Rust\\Connect Code\\temp\\mock-mcp.mjs"],
            "enabled": true,
            "requestTimeoutMs": 15000,
            "timeoutMs": 15000
        });
        let cfg = McpServerConfig::from_flexible_value(&raw, None, None)
            .expect("both id and name present must not trigger serde duplicate field");
        assert_eq!(cfg.name, "qa-mock-mcp");
        assert_eq!(cfg.transport, "stdio");
        assert_eq!(cfg.request_timeout_ms, Some(15000));

        let settings = json!({
            "integrations": {
                "mcp": {
                    "enabled": true,
                    "servers": [raw]
                }
            }
        });
        let mgr = McpManager::from_settings(&settings);
        assert_eq!(mgr.configs().len(), 1);
        assert_eq!(mgr.config("qa-mock-mcp").unwrap().command, "node");
    }
    // ---- plan/16 묶음 A (SM-1, SM-4)

    #[test]
    fn sm1_resolve_launch_command_prefers_exe_then_cmd_and_keeps_explicit_names() {
        let dir = std::env::temp_dir().join(format!("cc-sm1-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("both.exe"), b"x").unwrap();
        std::fs::write(dir.join("both.cmd"), b"x").unwrap();
        std::fs::write(dir.join("shim.cmd"), b"x").unwrap();
        let path = std::env::join_paths([dir.clone()]).unwrap();
        let exe = resolve_launch_command_in("both", Some(path.as_os_str()));
        assert!(exe.ends_with("both.exe"), "{exe}");
        let cmd = resolve_launch_command_in("shim", Some(path.as_os_str()));
        assert!(cmd.ends_with("shim.cmd"), "{cmd}");
        // 못 찾거나, 확장자·경로가 이미 있으면 원문 그대로.
        assert_eq!(resolve_launch_command_in("nothere", Some(path.as_os_str())), "nothere");
        assert_eq!(resolve_launch_command_in("shim.cmd", Some(path.as_os_str())), "shim.cmd");
        assert_eq!(resolve_launch_command_in("./shim", Some(path.as_os_str())), "./shim");
        assert_eq!(resolve_launch_command_in("shim", None), "shim");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sm4_stderr_tail_is_masked_bounded_and_last_lines_only() {
        let many: String = (0..40).map(|i| format!("line {i}\n")).collect();
        let shown = format_stderr_tail(&many);
        assert!(shown.starts_with(" — stderr: "), "{shown}");
        assert!(shown.contains("line 39") && shown.contains("line 35") && !shown.contains("line 34"), "{shown}");
        let masked = format_stderr_tail("auth failed Bearer abcdefghijklmnopqrstuvwxyz0123456789\n");
        assert!(!masked.contains("abcdefghijklmnopqrstuvwxyz0123456789"), "{masked}");
        assert_eq!(format_stderr_tail("  \n\n"), "");
    }

    #[cfg(windows)]
    #[test]
    fn sm1_sm4_cmd_shim_server_spawns_and_its_stderr_reaches_the_error() {
        let dir = std::env::temp_dir().join(format!("cc-sm4-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("dies.cmd"), "@echo off\r\necho cannot find module dies-pkg 1>&2\r\nexit /b 3\r\n").unwrap();
        let path = std::env::join_paths([dir.clone()]).unwrap();
        let resolved = resolve_launch_command_in("dies", Some(path.as_os_str()));
        let transport = McpStdioTransport::spawn(&resolved, &[], &dir, &[]).unwrap();
        let client = McpClient::new(Box::new(transport), Duration::from_secs(10));
        let err = client.initialize().unwrap_err().msg();
        assert!(err.contains("process exited") && err.contains("cannot find module dies-pkg"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- plan/16 묶음 E (SM-10, SM-15, SM-16)

    #[test]
    fn sm10_legacy_mcp_enabled_false_also_stops_the_claude_compat_merge() {
        let ws = std::env::temp_dir().join(format!("cc-sm10-{}", std::process::id()));
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(ws.join(".mcp.json"), r#"{ "mcpServers": { "proj": { "command": "node", "args": ["x.js"] } } }"#).unwrap();
        let on = McpManager::from_settings_and_workspace(&json!({}), &ws);
        assert!(on.configs().iter().any(|c| c.name == "proj"), "baseline: the workspace server is merged");
        let legacy_off = McpManager::from_settings_and_workspace(&json!({ "mcp": { "enabled": false } }), &ws);
        assert!(legacy_off.configs().is_empty(), "{:?}", legacy_off.configs().iter().map(|c| &c.name).collect::<Vec<_>>());
        let new_off = McpManager::from_settings_and_workspace(&json!({ "integrations": { "mcp": { "enabled": false } } }), &ws);
        assert!(new_off.configs().is_empty());
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn sm15_error_text_joins_every_text_item_and_falls_back_to_the_raw_result() {
        let multi = json!({ "isError": true, "content": [{ "type": "image", "data": "x" }, { "type": "text", "text": "first" }, { "type": "text", "text": "second" }] });
        assert_eq!(error_text_of(&multi), "first\nsecond");
        let none = json!({ "isError": true, "content": [{ "type": "image", "data": "x" }] });
        assert!(error_text_of(&none).starts_with("unknown mcp error"), "{}", error_text_of(&none));
        let long = json!({ "isError": true, "content": [{ "type": "text", "text": "가".repeat(3000) }] });
        let cut = error_text_of(&long);
        assert!(cut.len() <= 2048 + 4 && cut.ends_with('…'), "{}", cut.len());
    }

    #[test]
    fn r15_inline_mcp_servers_in_a_plugin_manifest_are_loaded() {
        // plan/43 R-15: `plugin.json` 에 서버 정의 객체가 그대로 적혀 있으면 무시되던 것.
        let dir = std::env::temp_dir().join(format!("connect-inline-mcp-{}", uuid::Uuid::new_v4()));
        let plug = dir.join("plug");
        std::fs::create_dir_all(plug.join(".claude-plugin")).unwrap();
        std::fs::write(
            plug.join(".claude-plugin").join("plugin.json"),
            r#"{"name":"inl","version":"1.0.0","mcpServers":{"inline-srv":{"command":"node","args":["srv.js"]}}}"#,
        )
        .unwrap();
        let settings = json!({ "integrations": { "plugins": { "enabled": true, "paths": [plug.to_string_lossy()] } } });
        let mgr = McpManager::from_settings_and_workspace(&settings, &dir);
        assert!(mgr.configs.iter().any(|c| c.name == "inline-srv" && c.command == "node"), "{:?}", mgr.configs.iter().map(|c| &c.name).collect::<Vec<_>>());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn q21_config_json_servers_get_their_placeholders_expanded_before_launch() {
        std::env::set_var("Q21_HOST_VAR", "from-env");
        let cfg = McpServerConfig {
            name: "s".into(),
            command: "${Q21_HOST_VAR}-bin".into(),
            args: vec!["${WORKSPACE_ROOT}/srv.js".into(), "${Q21_MISSING:-dflt}".into(), "${Q21_NOT_SET}".into()],
            env: vec![("TOKEN".into(), "t-${Q21_HOST_VAR}".into())],
            headers: vec![("Authorization".into(), "Bearer ${Q21_HOST_VAR}".into())],
            url: "http://127.0.0.1:1/${Q21_HOST_VAR}".into(),
            ..Default::default()
        };
        let ws = Path::new("C:/work/space");
        let out = expand_server_placeholders(&cfg, ws);
        assert_eq!(out.command, "from-env-bin");
        assert_eq!(out.args[0], format!("{}/srv.js", ws.to_string_lossy()));
        assert_eq!(out.args[1], "dflt");
        assert_eq!(out.args[2], "${Q21_NOT_SET}", "unset variables stay as written so the hint can name them");
        assert_eq!(out.env[0].1, "t-from-env");
        assert_eq!(out.headers[0].1, "Bearer from-env");
        assert_eq!(out.url, "http://127.0.0.1:1/from-env");
        assert_eq!(cfg.command, "${Q21_HOST_VAR}-bin", "the original (used for the approval fingerprint) is untouched");
        // 연결 실패 안내는 푼 뒤의 설정으로 만든다 — 풀린 변수는 빠지고 못 푼 것만 이름이 나온다.
        let hint = unresolved_placeholder_hint(&out);
        assert!(hint.contains("Q21_NOT_SET") && !hint.contains("Q21_HOST_VAR"), "{hint}");
        std::env::remove_var("Q21_HOST_VAR");
    }

    #[test]
    fn sm16_unresolved_placeholders_are_named_but_defaults_and_builtins_are_not() {
        let cfg = McpServerConfig {
            name: "s".into(),
            command: "node".into(),
            args: vec!["--token=${SM16_TOKEN}".into(), "${CLAUDE_PLUGIN_ROOT}/x.js".into(), "${SM16_OPT:-fallback}".into()],
            headers: vec![("Authorization".into(), "Bearer ${SM16_TOKEN} ${SM16_OTHER}".into())],
            ..Default::default()
        };
        let hint = unresolved_placeholder_hint(&cfg);
        assert!(hint.contains("SM16_TOKEN") && hint.contains("SM16_OTHER"), "{hint}");
        assert!(!hint.contains("SM16_OPT") && !hint.contains("CLAUDE_PLUGIN_ROOT"), "{hint}");
        assert_eq!(hint.matches("SM16_TOKEN").count(), 1, "each name once");
        assert_eq!(unresolved_placeholder_hint(&McpServerConfig { name: "t".into(), command: "node".into(), ..Default::default() }), "");
    }

    #[test]
    fn trailing_dot_fqdn_pins_to_validated_addrs() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let body = r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-03-26","capabilities":{}}}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });
        let url = format!("http://pinned.invalid.:{}/mcp", addr.port());
        let transport = McpHttpTransport::new_pinned(&url, Duration::from_secs(5), &[], "pinned.invalid", &[addr]).unwrap();
        let res = transport
            .send(
                &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }),
                Duration::from_secs(5),
            )
            .expect("trailing-dot URL must use pinned 127.0.0.1 addr instead of DNS");
        assert_eq!(res["protocolVersion"], "2025-03-26");
        let _ = srv.join();
    }

    #[test]
    fn connect_failure_leaves_failed_state_with_error_and_ignores_null_id_notifications() {
        let mut lc = McpLifecycle::new("bad");
        let cfg = McpServerConfig {
            name: "bad".into(),
            transport: "unknown_kind".into(),
            ..Default::default()
        };
        assert!(lc.connect(&cfg, Path::new(".")).is_err());
        assert_eq!(lc.state, McpState::Failed);
        assert!(lc.error.as_deref().is_some_and(|e| e.contains("unknown transport")));
    }
}

#[cfg(test)]
mod list_changed_retry_tests {
    use super::*;

    struct Failing(Duration, std::sync::Arc<std::sync::atomic::AtomicUsize>);
    impl Transport for Failing {
        fn send(&self, _msg: &Value, _timeout: Duration) -> Result<Value, McpError> {
            std::thread::sleep(self.0);
            Err(McpError::Transport("down".into()))
        }
        fn shutdown(&self) {}
        fn mark_tools_changed(&self) {
            self.1.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }

    #[test]
    fn only_a_quick_failure_is_retried_on_the_next_turn() {
        for (takes, retried) in [(0, 1), (60, 0)] {
            let marks = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let client = McpClient::new(Box::new(Failing(Duration::from_millis(takes), marks.clone())), Duration::from_millis(50));
            assert!(client.list_changed_tools().is_err());
            assert_eq!(marks.load(std::sync::atomic::Ordering::SeqCst), retried, "{takes}ms");
        }
    }
}
