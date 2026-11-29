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
use std::io::{BufRead, BufReader, Write};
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
    // 경로·쿼리·포트 제거 → 호스트만.
    let host = rest
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .split(':')
        .next()
        .unwrap_or("")
        .to_lowercase();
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
}

impl McpError {
    pub fn msg(&self) -> String {
        match self {
            McpError::Timeout => "mcp timeout".into(),
            McpError::Transport(s) => format!("mcp transport: {s}"),
            McpError::Protocol(s) => format!("mcp protocol: {s}"),
            McpError::NotReady => "mcp server not ready".into(),
        }
    }
}

// ---------------------------------------------------------------- 클라이언트

/// MCP 프로토콜 클라이언트 — transport 위 RPC 래퍼.
pub struct McpClient {
    transport: Box<dyn Transport>,
    timeout: Duration,
}

/// 전송 — JSON-RPC 봉투를 주고받는다.
trait Transport: Send + Sync {
    /// 요청 전송 — 응답 `result` 반환.
    fn send(&self, msg: &Value, timeout: Duration) -> Result<Value, McpError>;
    fn shutdown(&self);
}

impl McpClient {
    pub fn new(transport: Box<dyn Transport>, timeout: Duration) -> Self {
        McpClient { transport, timeout }
    }

    /// `initialize` — 프로토콜 핸드셰이크.
    pub fn initialize(&self) -> Result<Value, McpError> {
        let result = self.transport.send(
            &json!({
                "jsonrpc": "2.0",
                "id": 1,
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

    /// `tools/list` — 도구 목록.
    pub fn list_tools(&self) -> Result<Vec<Value>, McpError> {
        let result = self.transport.send(
            &json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {} }),
            self.timeout,
        )?;
        Ok(result["tools"]
            .as_array()
            .cloned()
            .unwrap_or_default())
    }

    /// `tools/call` — 도구 호출. `isError` 면 프로토콜 오류.
    pub fn call_tool(&self, name: &str, args: &Value) -> Result<Value, McpError> {
        let result = self.transport.send(
            &json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": { "name": name, "arguments": args }
            }),
            self.timeout,
        )?;
        if result["isError"].as_bool().unwrap_or(false) {
            let text = result["content"][0]["text"]
                .as_str()
                .unwrap_or("unknown mcp error");
            return Err(McpError::Protocol(text.to_string()));
        }
        Ok(result)
    }

    pub fn shutdown(&self) {
        self.transport.shutdown();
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

/// stdio 전송 — 자식 프로세스의 stdin/stdout 으로 JSON Lines.
pub struct McpStdioTransport {
    child: Mutex<Option<Child>>,
    stdin: Mutex<Box<dyn Write + Send>>,
    pending: Arc<Mutex<HashMap<u64, mpsc::Sender<Result<Value, McpError>>>>>,
    shutdown_tx: Mutex<Option<mpsc::Sender<()>>>,
}

impl McpStdioTransport {
    /// `command` + `args` 로 프로세스를 시작한다.
    pub fn spawn(
        command: &str,
        args: &[String],
        cwd: &Path,
        env: &[(String, String)],
    ) -> Result<Self, McpError> {
        let mut cmd = Command::new(command);
        for a in args {
            cmd.arg(a);
        }
        cmd.current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // stderr 를 소비하는 리더가 없으므로 OS 파이프 버퍼 포화 데드락·핸들 누수를 막기 위해 null 로 연결한다.
            .stderr(Stdio::null());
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

        let pending: Arc<Mutex<HashMap<u64, mpsc::Sender<Result<Value, McpError>>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let (shutdown_tx, shutdown_rx) = mpsc::channel();
        let p2 = Arc::clone(&pending);
        std::thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines() {
                match line {
                    Ok(line) => {
                        let line = line.trim().to_string();
                        if line.is_empty() {
                            continue;
                        }
                        let v: Value = match serde_json::from_str(&line) {
                            Ok(v) => v,
                            Err(_) => continue,
                        };
                        if let Some(id) = v.get("id").and_then(|i| i.as_u64()) {
                            if let Some(tx) = p2.lock().unwrap().remove(&id) {
                                if let Some(err) = v.get("error") {
                                    let _ = tx.send(Err(McpError::Protocol(err.to_string())));
                                } else {
                                    let _ = tx.send(Ok(v["result"].clone()));
                                }
                            }
                        }
                    }
                    Err(_) => break,
                }
                if shutdown_rx.try_recv().is_ok() {
                    break;
                }
            }
        });

        Ok(McpStdioTransport {
            child: Mutex::new(Some(child)),
            stdin: Mutex::new(Box::new(stdin)),
            pending,
            shutdown_tx: Mutex::new(Some(shutdown_tx)),
        })
    }

    fn write_line(&self, msg: &Value) -> Result<(), McpError> {
        let mut stdin = self.stdin.lock().unwrap();
        let line = msg.to_string();
        stdin
            .write_all(line.as_bytes())
            .and_then(|_| stdin.write_all(b"\n"))
            .and_then(|_| stdin.flush())
            .map_err(|e| McpError::Transport(e.to_string()))
    }
}

impl Transport for McpStdioTransport {
    fn send(&self, msg: &Value, timeout: Duration) -> Result<Value, McpError> {
        // 알림(응답 없음) — id 없이.
        if msg.get("id").is_none() {
            return self.write_line(msg).map(|_| json!(null));
        }
        let id = msg["id"].as_u64().unwrap_or(0);
        let (tx, rx) = mpsc::channel();
        self.pending.lock().unwrap().insert(id, tx);
        self.write_line(msg)?;
        match rx.recv_timeout(timeout) {
            Ok(res) => res,
            Err(_) => {
                self.pending.lock().unwrap().remove(&id);
                Err(McpError::Timeout)
            }
        }
    }

    fn shutdown(&self) {
        if let Some(tx) = self.shutdown_tx.lock().unwrap().take() {
            let _ = tx.send(());
        }
        if let Some(mut child) = self.child.lock().unwrap().take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for McpStdioTransport {
    fn drop(&mut self) {
        self.shutdown();
    }
}

// ---------------------------------------------------------------- http

/// HTTP 전송 — POST JSON-RPC, localhost 한정(SSRF 방지).
pub struct McpHttpTransport {
    timeout: Duration,
    url: String,
    headers: Vec<(String, String)>,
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
        let host = parsed.host_str().unwrap_or("");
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
        })
    }
}

impl Transport for McpHttpTransport {
    fn send(&self, msg: &Value, timeout: Duration) -> Result<Value, McpError> {
        let effective_timeout = if timeout.is_zero() { self.timeout } else { timeout };
        std::thread::scope(|s| {
            s.spawn(|| {
                let client = reqwest::blocking::Client::builder()
                    .timeout(effective_timeout)
                    .build()
                    .map_err(|e| McpError::Transport(e.to_string()))?;
                let mut req = client.post(&self.url).json(msg);
                for (k, v) in &self.headers {
                    if !k.trim().is_empty() {
                        req = req.header(k.as_str(), v.as_str());
                    }
                }
                let resp = req
                    .send()
                    .map_err(|e| McpError::Transport(e.to_string()))?;
                let status = resp.status();
                let body: Value = resp.json().map_err(|e| McpError::Transport(e.to_string()))?;
                if !status.is_success() {
                    return Err(McpError::Protocol(format!("http {status}")));
                }
                if msg.get("id").is_none() {
                    return Ok(json!(null));
                }
                if let Some(err) = body.get("error") {
                    return Err(McpError::Protocol(err.to_string()));
                }
                Ok(body["result"].clone())
            })
            .join()
            .unwrap_or_else(|_| Err(McpError::Transport("mcp http worker thread panicked".into())))
        })
    }

    fn shutdown(&self) {}
}

// ---------------------------------------------------------------- 생명주기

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
    client: Option<McpClient>,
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
        let client = McpClient::new(transport, DEFAULT_TIMEOUT);
        client.initialize()?;
        let tools = client.list_tools()?;
        self.tools = tools;
        self.client = Some(client);
        self.state = McpState::Ready;
        self.connected_at = Some(std::time::Instant::now());
        Ok(())
    }

    /// `tools/call` — ready 상태에서만.
    pub fn call(&self, tool: &str, args: &Value) -> Result<Value, McpError> {
        match &self.client {
            Some(c) => c.call_tool(tool, args),
            None => Err(McpError::NotReady),
        }
    }

    pub fn close(&mut self) {
        if let Some(c) = self.client.take() {
            c.shutdown();
        }
        self.state = McpState::Configured;
        self.tools.clear();
        self.connected_at = None;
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
        let mcp_enabled = settings["integrations"]["mcp"]["enabled"]
            .as_bool()
            .or_else(|| settings["mcp"]["enabled"].as_bool())
            .unwrap_or(true);
        if !mcp_enabled {
            return McpManager {
                configs: Vec::new(),
                lifecycles: HashMap::new(),
                preflight: HashMap::new(),
                workspace_items: HashMap::new(),
            };
        }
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
        let mut mgr = McpManager {
            configs,
            lifecycles: HashMap::new(),
            preflight: HashMap::new(),
            workspace_items: HashMap::new(),
        };
        mgr.refresh_states();
        mgr
    }

    /// 설정 JSON + Claude Code 호환 계층(`.mcp.json`, `.claude/settings*.json`,
    /// `~/.claude.json`, 플러그인/등록 애드온)을 합쳐 `McpManager` 를 생성한다.
    /// 동일 이름 서버는 Connect Code 설정이 우선한다.
    pub fn from_settings_and_workspace(settings: &Value, cwd: &Path) -> Self {
        let mcp_enabled = settings["integrations"]["mcp"]["enabled"]
            .as_bool()
            .unwrap_or(true);
        let mut mgr = Self::from_settings(settings);
        if !mcp_enabled {
            return mgr;
        }
        let default_timeout = settings["integrations"]["mcp"]["defaultRequestTimeoutMs"].as_u64();
        let include_global = crate::claude_compat::auto_load_global_claude_plugins(settings);
        let claude_entries =
            crate::claude_compat::discover_claude_mcp_servers_scoped(cwd, None, include_global);
        // (설정, 정의 파일, 작업 폴더에서 왔는가)
        let mut extra: Vec<(McpServerConfig, String, bool)> = claude_entries
            .into_iter()
            .map(|mut e| {
                if e.config.request_timeout_ms.is_none() {
                    e.config.request_timeout_ms = default_timeout;
                }
                // 등록 목록(`registered*`)은 작업 폴더 안의 파일이 정한다.
                let from_workspace = e.source.starts_with("registered")
                    || crate::exec_trust::is_inside(cwd, Path::new(&e.source_path));
                (e.config, e.source_path, from_workspace)
            })
            .collect();
        // integrations.plugins.paths 에 등록된 플러그인/마켓플레이스의 `.mcp.json` / `mcpServers` 도 병합.
        let plugins_enabled = settings
            .pointer("/integrations/plugins/enabled")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        if plugins_enabled {
            if let Some(ppaths) = settings
                .pointer("/integrations/plugins/paths")
                .and_then(|v| v.as_array())
            {
                let resolved_paths: Vec<std::path::PathBuf> = ppaths
                    .iter()
                    .filter_map(|v| v.as_str())
                    .map(|p| crate::tools::resolve(cwd, p))
                    .collect();
                let mut loader = crate::plugin::PluginLoader::new();
                for plugin in loader.load(&resolved_paths).loaded {
                    let root = plugin.root_directory.as_deref().map(Path::new);
                    for mp in &plugin.mcp_config_paths {
                        let p = Path::new(mp);
                        if let Ok(raw) = std::fs::read_to_string(p) {
                            for mut e in crate::claude_compat::parse_claude_mcp_json(
                                &raw,
                                p.parent().or(root),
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
                lc.state = McpState::Disabled;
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
        let cfg = self
            .configs
            .iter()
            .find(|c| c.name == name)
            .ok_or_else(|| McpError::Protocol(format!("no mcp server: {name}")))?;
        if !cfg.enabled {
            return Err(McpError::Protocol(format!("mcp server disabled: {name}")));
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
        let lc = self.lifecycles.get_mut(name).unwrap();
        match launch {
            Some(l) => lc.connect(&launch_config(cfg, &l), cwd),
            None => lc.connect(cfg, cwd),
        }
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
}

// ---------------------------------------------------------------- 브리지

/// MCP 도구 이름 — `mcp_<server>_<tool>` (snake_case).
pub fn bridge_tool_name(server: &str, tool: &str) -> String {
    format!("mcp_{}_{}", crate::tools::to_snake_case(server), crate::tools::to_snake_case(tool))
}

/// MCP 도구의 provider 도구 정의 — `inputSchema` 를 `parameters` 로.
pub fn bridge_definition(server: &str, tool: &Value) -> Value {
    let name = tool["name"].as_str().unwrap_or("tool");
    let desc = tool["description"].as_str().unwrap_or("");
    let params = tool["inputSchema"].clone();
    json!({
        "type": "function",
        "function": {
            "name": bridge_tool_name(server, name),
            "description": format!("[mcp:{server}] {desc}"),
            "parameters": if params == Value::Null { json!({ "type": "object" }) } else { params },
        }
    })
}

/// MCP 도구를 브리지 스펙으로.
pub fn bridge_spec(server: &str, tool: &Value) -> ToolSpec {
    let name = tool["name"].as_str().unwrap_or("tool");
    let desc = tool["description"].as_str().unwrap_or("");
    ToolSpec {
        name: bridge_tool_name(server, name),
        description: format!("[mcp:{server}] {desc}"),
        permission: "mcp".into(),
        aliases: Vec::new(),
        required: Vec::new(),
    }
}

/// MCP 도구를 레지스트리에 등록한다.
pub fn register_bridge_tools(reg: &mut ToolRegistry, server: &str, tools: &[Value]) -> usize {
    let mut n = 0;
    for t in tools {
        let spec = bridge_spec(server, t);
        if reg.register(spec).is_ok() {
            n += 1;
        }
    }
    n
}

/// 브리지 도구 실행 — `mcp_<server>_<tool>` → `lifecycle.call`.
pub fn execute_bridge_tool(
    name: &str,
    args: &Value,
    lifecycle: &McpLifecycle,
    trace: &mut crate::trace::ExecutionTrace,
    turn: u32,
) -> ToolOutcome {
    // `mcp_<server>_<tool>` 에서 tool 이름 추출 — server 부분은 알 수 없으니
    // lifecycle.tools 에서 매칭한다.
    let suffix = name.strip_prefix("mcp_").unwrap_or(name);
    let tool_name = lifecycle
        .tools
        .iter()
        .find(|t| {
            let tn = t["name"].as_str().unwrap_or("");
            suffix == crate::tools::to_snake_case(tn)
                || suffix.ends_with(&crate::tools::to_snake_case(tn))
        })
        .and_then(|t| t["name"].as_str())
        .unwrap_or(suffix);
    // 원본 `McpBridgeTools` 의 계측 지점 — 서버 id · 도구 이름 · 결과 · 소요. 인자와
    // 결과 본문은 싣지 않는다 (MCP 인자에는 파일 내용과 자격증명이 실린다).
    let called_at = std::time::Instant::now();
    match lifecycle.call(tool_name, args) {
        Ok(result) => {
            let text: String = result["content"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|c| c["text"].as_str())
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .unwrap_or_else(|| result.to_string());
            trace.step(
                &lifecycle.name,
                &format!("{tool_name} ok {}ms", called_at.elapsed().as_millis()),
                turn,
            );
            ToolOutcome::ok(
                format!("mcp tool {} ok", tool_name),
                json!({ "tool": tool_name, "content": text, "raw": result }),
            )
        }
        Err(e) => {
            // 메시지만 — 원본과 같은 규율 (에러 메시지는 서버가 만든 문장이고 인자를 담지 않는다).
            trace.step(
                &lifecycle.name,
                &format!("{tool_name} error {}", e.msg()),
                turn,
            );
            ToolOutcome::err(e.msg(), json!({ "tool": tool_name }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(bridge_tool_name("my-server", "do_thing"), "mcp_my_server_do_thing");
        let spec = bridge_spec("s", &json!({ "name": "echo", "description": "d" }));
        assert_eq!(spec.name, "mcp_s_echo");
        assert_eq!(spec.permission, "mcp");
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
        let out = execute_bridge_tool("mcp_srv_echo", &json!({}), &lc, &mut trace, 1);
        assert!(!out.ok);
        assert!(out.message.contains("not ready"));
        // 배선 검증 — 실패 단계가 트레이스에 남는다 (계측이 도구를 깨뜨리지 않는다).
        assert_eq!(trace.steps().len(), 1);
        assert!(trace.steps()[0].detail.contains("not ready"));
        let _ = std::fs::remove_dir_all(&dir);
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
        .unwrap()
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
    let mut cache = MANIFEST_CACHE.lock().unwrap();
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
    *RESOURCE_ROOT_OVERRIDE.lock().unwrap() = Some(root.map(|r| r.to_string()));
    // 원본은 오버라이드가 움직일 때 캐시를 지운다.
    MANIFEST_CACHE.lock().unwrap().take();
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
}
