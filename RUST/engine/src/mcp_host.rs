//! MCP 서버를 앱이 띄워 두고, 채팅 엔진은 도구 호출만 맡긴다.
//!
//! - 호스트(데스크톱): [`McpHost`] — 실행할 때와 설정이 바뀔 때만 연결하고, 상태를 알려 주며,
//!   요청 폴더에 들어온 도구 호출을 대신 처리한다.
//! - 엔진: [`use_host`] 뒤의 `McpManager::connect` 는 프로세스를 띄우지 않고 이 통로를 쓴다.
//!
//! 둘은 앱의 데이터 폴더 안 한 폴더로만 말한다: `catalog.json`(서버 상태 · 도구),
//! `requests/<id>.json`(호출), `responses/<id>.json`(결과). 네트워크 포트를 열지 않는다.

use crate::mcp::{McpError, McpManager, Transport};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

const CATALOG: &str = "catalog.json";
const REQUESTS: &str = "requests";
const RESPONSES: &str = "responses";
/// 설정에 제한이 없는 서버의 호출 제한(밀리초).
const DEFAULT_CALL_MS: u64 = 30_000;
/// 호스트가 응답 파일을 쓰는 데 주는 여유.
const REPLY_MARGIN: Duration = Duration::from_secs(5);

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

fn catalog_revision(dir: &Path) -> u64 {
    read_json(&dir.join(CATALOG)).and_then(|c| c["revision"].as_u64()).unwrap_or(0)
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
    let catalog = read_json(&dir.join(CATALOG)).unwrap_or(Value::Null);
    let server = &catalog["servers"][name];
    match server["state"].as_str() {
        Some("ready") => Link::Ready {
            tools: server["tools"].as_array().cloned().unwrap_or_default(),
            transport: Box::new(HostTransport {
                dir: dir.to_path_buf(),
                server: name.to_string(),
                timeout: Duration::from_millis(server["timeoutMs"].as_u64().unwrap_or(DEFAULT_CALL_MS)),
            }),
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

struct HostTransport {
    dir: PathBuf,
    server: String,
    timeout: Duration,
}

impl Transport for HostTransport {
    fn send(&self, msg: &Value, timeout: Duration) -> Result<Value, McpError> {
        if msg["method"] != "tools/call" {
            return Err(McpError::Protocol("only tool calls go through the host".into()));
        }
        let id = uuid::Uuid::new_v4().simple().to_string();
        let wait = self.timeout.max(timeout);
        let request = self.dir.join(REQUESTS).join(format!("{id}.json"));
        let response = self.dir.join(RESPONSES).join(format!("{id}.json"));
        write_atomic(
            &request,
            &json!({ "id": id, "server": self.server, "tool": msg["params"]["name"], "arguments": msg["params"]["arguments"] }),
        )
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
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn shutdown(&self) {}
}

// ---------------------------------------------------------------- 호스트 쪽

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Status {
    Connecting,
    Ready,
    Failed,
    Approval,
    Disabled,
}

impl Status {
    fn as_str(self) -> &'static str {
        match self {
            Status::Connecting => "connecting",
            Status::Ready => "ready",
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

#[derive(Clone)]
pub struct McpHost {
    dir: PathBuf,
    state: Arc<Mutex<State>>,
    changed: Notify,
    stop: Arc<AtomicBool>,
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(|e| e.into_inner())
}

impl McpHost {
    /// `dir` 을 비우고 요청 처리 스레드를 시작한다. `changed` 는 상태가 바뀔 때마다 부른다.
    pub fn start(dir: PathBuf, changed: impl Fn() + Send + Sync + 'static) -> std::io::Result<Self> {
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(REQUESTS))?;
        std::fs::create_dir_all(dir.join(RESPONSES))?;
        let host = McpHost { dir, state: Arc::default(), changed: Arc::new(changed), stop: Arc::default() };
        let pump = host.clone();
        std::thread::spawn(move || pump.serve());
        Ok(host)
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// 설정 · 작업 폴더에 맞춘다. 새로 생겼거나 정의가 바뀐 서버만 연결하고, 없어진 서버는 끊는다.
    pub fn sync(&self, settings: &Value, workspace: &Path) {
        self.apply(settings, workspace, &HashSet::new());
    }

    /// 마지막 설정 그대로 `name` 서버를 다시 연결한다.
    pub fn reconnect(&self, name: &str) {
        let (settings, workspace) = {
            let state = lock(&self.state);
            (state.settings.clone(), state.workspace.clone())
        };
        self.apply(&settings, &workspace, &HashSet::from([name.to_string()]));
    }

    /// 승인을 기다리는 서버가 실행하려는 것.
    pub fn approval_item(&self, name: &str) -> Option<crate::exec_trust::ExecItem> {
        lock(&self.state).servers.get(name).filter(|e| e.status == Status::Approval).and_then(|e| e.approval.clone())
    }

    /// 사용자가 확인한 `item` 을 승인 기록에 남기고 연결한다.
    pub fn approve(&self, item: &crate::exec_trust::ExecItem) -> std::io::Result<()> {
        let (settings, workspace) = {
            let state = lock(&self.state);
            (state.settings.clone(), state.workspace.clone())
        };
        let mut trust = crate::exec_trust::ExecTrust::load();
        trust.trust(&workspace, item);
        trust.save()?;
        // 강제로 다시 연결하지 않는다 — 승인 파일의 변화를 본 감시 쪽과 겹치면 두 번 띄운다.
        // 승인 대기에서 벗어나는 서버는 먼저 도착한 쪽이 한 번만 연결한다.
        self.apply(&settings, &workspace, &HashSet::new());
        Ok(())
    }

    fn apply(&self, settings: &Value, workspace: &Path, force: &HashSet<String>) {
        let manager = McpManager::from_settings_and_workspace(settings, workspace);
        let approvals: BTreeMap<String, crate::exec_trust::ExecItem> = manager.workspace_items().into_iter().collect();
        let trust = crate::exec_trust::ExecTrust::load();
        let mut dropped = Vec::new();
        let mut starting = Vec::new();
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
                let fingerprint = format!("{}|{}", serde_json::to_string(config).unwrap_or_default(), workspace.display());
                let same = state.servers.get(&name).is_some_and(|e| {
                    let live = matches!(e.status, Status::Connecting | Status::Ready | Status::Failed);
                    e.fingerprint == fingerprint && (e.status == wanted || (wanted == Status::Connecting && live))
                });
                if same && !force.contains(&name) {
                    continue;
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
                    status: wanted,
                    error: None,
                    tools: Vec::new(),
                    manager: None,
                    since: None,
                    elapsed_ms: 0,
                    transport: config.transport.clone(),
                    detail,
                    timeout_ms: config.request_timeout_ms.unwrap_or(DEFAULT_CALL_MS),
                    approval,
                };
                dropped.extend(state.servers.insert(name.clone(), entry));
                if wanted == Status::Connecting {
                    starting.push((name, epoch));
                }
                changed = true;
            }
            let gone: Vec<String> = state.servers.keys().filter(|n| !kept.contains(*n)).cloned().collect();
            for name in gone {
                dropped.extend(state.servers.remove(&name));
                changed = true;
            }
        }
        // 서버 종료는 오래 걸릴 수 있다 — 잠금 밖에서.
        drop(dropped);
        if changed || lock(&self.state).revision == 0 {
            self.publish();
        }
        for (name, epoch) in starting {
            self.connect(name, epoch, settings.clone(), workspace.to_path_buf());
        }
    }

    fn connect(&self, name: String, epoch: u64, settings: Value, workspace: PathBuf) {
        let host = self.clone();
        std::thread::spawn(move || {
            let started = Instant::now();
            let mut manager = McpManager::from_settings_and_workspace(&settings, &workspace);
            let result = manager.connect(&name, &workspace);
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
                        entry.tools = manager.lifecycles.get(&name).map(|l| l.tools.clone()).unwrap_or_default();
                        entry.manager = Some(Arc::new(Mutex::new(manager)));
                        entry.status = Status::Ready;
                        entry.since = Some(Instant::now());
                    }
                    Err(e) => {
                        entry.status = Status::Failed;
                        entry.error = Some(e.msg());
                    }
                }
            }
            if !host.stop.load(Ordering::SeqCst) {
                host.publish();
            }
        });
    }

    /// 엔진이 읽는 목록을 쓰고 화면에 알린다.
    fn publish(&self) {
        {
            let mut state = lock(&self.state);
            state.revision += 1;
            let servers: serde_json::Map<String, Value> = state
                .servers
                .iter()
                .map(|(name, e)| {
                    let body = json!({ "state": e.status.as_str(), "error": e.error, "tools": e.tools, "timeoutMs": e.timeout_ms });
                    (name.clone(), body)
                })
                .collect();
            // 잠금 안에서 써야 늦은 쓰기가 새 목록을 덮지 않는다.
            if let Err(e) = write_atomic(&self.dir.join(CATALOG), &json!({ "revision": state.revision, "servers": servers })) {
                eprintln!("[mcp] 서버 목록을 쓰지 못했습니다: {e}");
            }
        }
        (self.changed)();
    }

    /// 상태 창에 보일 서버 목록.
    pub fn snapshot(&self) -> Vec<Value> {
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
                })
            })
            .collect()
    }

    /// 모든 서버를 끊고 폴더를 지운다.
    pub fn shutdown(&self) {
        self.stop.store(true, Ordering::SeqCst);
        let servers = std::mem::take(&mut lock(&self.state).servers);
        drop(servers);
        let _ = std::fs::remove_dir_all(&self.dir);
    }

    fn serve(&self) {
        let mut checked = Instant::now();
        while !self.stop.load(Ordering::SeqCst) {
            if let Ok(entries) = std::fs::read_dir(self.dir.join(REQUESTS)) {
                for entry in entries.flatten() {
                    let path = entry.path();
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
                    let host = self.clone();
                    std::thread::spawn(move || {
                        let mut parsed = read_json(&taken);
                        for _ in 0..5 {
                            if parsed.is_some() {
                                break;
                            }
                            std::thread::sleep(Duration::from_millis(20));
                            parsed = read_json(&taken);
                        }
                        if let Some(request) = parsed {
                            host.answer(&request);
                        } else if !stem_id.is_empty() && stem_id.chars().all(|c| c.is_ascii_alphanumeric()) {
                            let reply = json!({
                                "ok": false,
                                "error": "invalid or unreadable MCP host request"
                            });
                            let _ = write_atomic(
                                &host.dir.join(RESPONSES).join(format!("{stem_id}.json")),
                                &reply,
                            );
                        }
                        let _ = std::fs::remove_file(taken);
                    });
                }
            }
            if checked.elapsed() >= Duration::from_secs(1) {
                checked = Instant::now();
                self.check_alive();
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn answer(&self, request: &Value) {
        let id = request["id"].as_str().unwrap_or("");
        // 요청 번호는 파일 이름이 된다.
        if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric()) {
            return;
        }
        let name = request["server"].as_str().unwrap_or("");
        let manager = lock(&self.state).servers.get(name).and_then(|e| e.manager.clone());
        let outcome = match &manager {
            Some(manager) => {
                // BUG-004(13차 QA): `manager.lock()`을 잡은 채 `server.call()`(블로킹 I/O)을 호출하면
                // 같은 서버의 병렬 호출·`check_alive()`·`shutdown()`이 모두 멈춘다. `Arc<McpClient>`만
                // 복사한 뒤 락을 먼저 해제하고 `client.call_tool()`을 호출한다.
                let client_res = {
                    let guard = manager.lock().unwrap_or_else(|e| e.into_inner());
                    match guard.lifecycles.get(name) {
                        Some(server) => server
                            .client_handle()
                            .ok_or_else(|| "MCP server not ready".to_string()),
                        None => Err(format!("no mcp server: {name}")),
                    }
                };
                match client_res {
                    Ok(client) => client
                        .call_tool(request["tool"].as_str().unwrap_or(""), &request["arguments"])
                        .map_err(|e| e.msg()),
                    Err(e) => Err(e),
                }
            }
            None => Err(crate::i18n::tr(&format!("MCP 서버 '{name}' 가 연결되어 있지 않습니다."), &format!("MCP server '{name}' is not connected."))),
        };
        let reply = match outcome {
            Ok(result) => json!({ "ok": true, "result": result }),
            Err(error) => json!({ "ok": false, "error": error }),
        };
        let _ = write_atomic(&self.dir.join(RESPONSES).join(format!("{id}.json")), &reply);
    }

    /// 연결됐던 서버 프로세스가 끝났으면 상태에 남긴다.
    fn check_alive(&self) {
        let mut ended = Vec::new();
        {
            let mut state = lock(&self.state);
            for (name, entry) in state.servers.iter_mut().filter(|(_, e)| e.status == Status::Ready) {
                let Some(manager) = &entry.manager else { continue };
                // 호출 중이면 다음 번에 본다.
                let Ok(guard) = manager.try_lock() else { continue };
                if guard.lifecycles.get(name).is_some_and(|server| server.alive()) {
                    continue;
                }
                drop(guard);
                entry.status = Status::Failed;
                entry.error = Some(crate::i18n::tr("서버 프로세스가 종료되었습니다.", "The server process has exited."));
                entry.tools.clear();
                entry.since = None;
                ended.extend(entry.manager.take());
            }
        }
        if !ended.is_empty() {
            drop(ended);
            self.publish();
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
        let transport = HostTransport { dir: host.dir().to_path_buf(), server: "ghost".into(), timeout: Duration::from_secs(5) };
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
}
