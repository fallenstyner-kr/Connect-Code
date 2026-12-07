//! skill_mcp_* — 원본 `src/features/SkillMcpManager` 의 핵심 + MCP 프로세스 시작 + 실제 통신.
//!
//! - **SkillMcpConfig** — 스킬에 내장된 MCP 서버 설정(transport·command·args·url).
//! - **SkillMcpEntry** — 스킬 + 설정 + 상태(stopped/running).
//! - **SkillMcpManager** — 설정 조회·목록·start/stop/call(실제 JSON-RPC 통신) + SSRF 체크.
//!
//! stdio transport는 `mcp.rs::McpLifecycle::connect`(== 일반 MCP 커넥터와 같은 경로) 로
//! 실제 프로세스를 띄우고 `initialize` 핸드셰이크까지 마친다. HTTP transport는 이미
//! 떠 있는 서버에 `attach`(핸드셰이크 생략 — 원래부터 "실제 연결은 외부에서 처리"가
//! 설계였다) 한 뒤 호출마다 그 URL 로 JSON-RPC POST 를 보낸다.
//!
//! `skill_mcp_call`(2026-12-04 신규) 이 실제로 동작하려면 `start` 가 단순 생명주기
//! 추적을 넘어 진짜 통신 채널을 쥐고 있어야 한다 — 그래서 stdio 의 "시작 성공"은
//! 이제 "핸드셰이크 성공"을 뜻한다(이전엔 프로세스가 떴는지만 봤다. 아래 테스트의
//! 가짜 MCP 서버 스크립트가 이 차이를 반영한다).

use crate::mcp::{McpLifecycle, McpServerConfig};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;

/// 스킬 내장 MCP 설정 — 원본 `SkillMcpConfig`.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct SkillMcpConfig {
    #[serde(default)]
    pub name: String,
    /// "stdio" | "http".
    #[serde(default = "default_transport")]
    pub transport: String,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub url: Option<String>,
}

fn default_transport() -> String {
    "stdio".to_string()
}

/// 스킬 MCP 엔트리 — 원본 `SkillMcpEntry`.
#[derive(Debug, Clone, serde::Serialize)]
pub struct SkillMcpEntry {
    pub skill_name: String,
    pub config: SkillMcpConfig,
    pub status: &'static str, // "stopped" | "running"
    /// running 일 때만 채워진다(이름+설명만) — 8차 QA(M-RT-04B, 2026-12-04): 전엔 running 이어도
    /// 모델이 뭘 호출할 수 있는지 `skill_mcp_list`로 전혀 알 수 없었다.
    pub tools: Vec<Value>,
}

/// 스킬 MCP 매니저 — 원본 `SkillMcpManager`(실제 프로세스 시작·종료·통신).
pub struct SkillMcpManager {
    configs: HashMap<String, SkillMcpConfig>,
    lifecycles: HashMap<String, McpLifecycle>,
}

impl Default for SkillMcpManager {
    fn default() -> Self {
        SkillMcpManager { configs: HashMap::new(), lifecycles: HashMap::new() }
    }
}

impl SkillMcpManager {
    pub fn new() -> Self {
        SkillMcpManager::default()
    }

    /// 원본 생성자 규약 — 매니저는 설정 사전을 받지 않고 `SkillIndex` 를 받는다
    /// (실행 경로: 도구 → 여기서 인덱스를 조회). 여기서도 같은 규칙으로,
    /// 인덱스의 레코드 중 `.mcp` 가 있는 것만 등록한다.
    pub fn from_skill_index(index: &crate::p11_runtime::SkillIndex) -> Self {
        let mut m = SkillMcpManager::default();
        m.sync_from_index(index);
        m
    }

    /// 인덱스의 `.mcp` 있는 레코드를 반영 — 이미 등록된 것은 건드리지 않는다
    /// (생명주기·running 상태는 호출 사이에 살아있어야 한다). 인덱스에서 사라진(=
    /// `skills.disabled` 로 꺼졌거나 삭제된) 스킬은 제거한다 — 8차 QA(S-RT-02, 2026-12-04):
    /// 전엔 추가만 하고 절대 지우지 않아, 스킬을 끈 뒤에도(시스템 프롬프트 카탈로그에선
    /// 빠졌지만) `skill_mcp_list`/`start` 는 예전에 등록된 설정으로 계속 성공했다 — 데몬
    /// 모드에서 매니저가 호출 사이에 살아있는 한(`shared_manager()`) 영원히 남는 상태였다.
    /// running 중인 서버는 안전하게 정지한 뒤 제거한다(끈 스킬을 켜 둔 채로 두지 않는다).
    pub fn sync_from_index(&mut self, index: &crate::p11_runtime::SkillIndex) {
        let present: std::collections::HashSet<&str> = index
            .list()
            .iter()
            .filter(|r| r.mcp.is_some())
            .map(|r| r.name.as_str())
            .collect();
        let stale: Vec<String> = self
            .configs
            .keys()
            .filter(|name| !present.contains(name.as_str()))
            .cloned()
            .collect();
        for name in stale {
            if let Some(mut lifecycle) = self.lifecycles.remove(&name) {
                lifecycle.close();
            }
            self.configs.remove(&name);
        }
        for r in index.list() {
            if let Some(cfg) = &r.mcp {
                if !self.configs.contains_key(&r.name) {
                    self.register(&r.name, cfg.clone());
                }
            }
        }
    }

    /// 스킬에 MCP 설정 등록.
    pub fn register(&mut self, skill_name: &str, config: SkillMcpConfig) {
        self.configs.insert(skill_name.to_string(), config);
    }

    /// 설정+생명주기 제거 — `shared_manager()`는 프로세스 전체에서 하나뿐이라(테스트도 같은
    /// 프로세스에서 돈다), `start_cancellable`/`call_cancellable` 테스트가 거기 등록한 임시
    /// 스킬을 남겨 두면 `skill_mcp_list` 의 전체 개수를 보는 다른 테스트가 깨진다 — 테스트
    /// 정리용으로 2026-12-04 추가.
    #[cfg(test)]
    pub fn unregister(&mut self, skill_name: &str) {
        if let Some(mut lifecycle) = self.lifecycles.remove(skill_name) {
            lifecycle.close();
        }
        self.configs.remove(skill_name);
    }

    /// 설정 조회 — 원본 `getConfig`.
    pub fn get_config(&self, skill_name: &str) -> Option<&SkillMcpConfig> {
        self.configs.get(skill_name)
    }

    /// 전체 목록 — 원본 `listAll`(MCP 설정 있는 스킬만 + 상태).
    pub fn list_all(&self) -> Vec<SkillMcpEntry> {
        let mut entries: Vec<SkillMcpEntry> = self
            .configs
            .iter()
            .map(|(name, config)| SkillMcpEntry {
                skill_name: name.clone(),
                config: config.clone(),
                status: if self.is_running(name) { "running" } else { "stopped" },
                tools: self.tools_for(name),
            })
            .collect();
        entries.sort_by(|a, b| a.skill_name.cmp(&b.skill_name));
        entries
    }

    /// 시작 — 원본 `start` + 2026-12-04 신규: 실제 MCP 클라이언트를 쥔다(`skill_mcp_call`
    /// 이 호출할 대상). 이미 running이면 ok. 설정 없으면 실패.
    ///
    /// - stdio: `McpLifecycle::connect`(일반 MCP 커넥터와 같은 경로 — `mcp.rs` 의
    ///   `McpStdioTransport`가 피드/프로세스 재시작/UTF-8 복원력을 전부 처리한다)로
    ///   실제 프로세스를 띄우고 핸드셰이크까지 마친다. 핸드셰이크가 실패하면(진짜
    ///   MCP 서버가 아니거나 즉시 죽으면) start 자체가 실패한다 — 통신 없이는
    ///   "시작"의 의미가 없어졌기 때문이다.
    /// - http: SSRF 체크(LAN/루프백 차단, 퍼블릭 허용 — 기존 정책 그대로) 후
    ///   `McpLifecycle::attach`로 핸드셰이크 없이 붙인다(원래 설계: "실제 연결은
    ///   외부에서 처리"). 서버가 실제로 없으면 첫 `skill_mcp_call` 에서 드러난다.
    pub fn start(&mut self, skill_name: &str, cwd: &Path) -> Result<String, String> {
        if self.is_running(skill_name) {
            return Ok(skill_name.to_string());
        }
        let config = self
            .configs
            .get(skill_name)
            .ok_or_else(|| format!("No MCP config found for skill '{skill_name}'"))?
            .clone();
        if config.transport == "http" {
            let url = config
                .url
                .clone()
                .ok_or_else(|| format!("http transport requires url for skill '{skill_name}'"))?;
            // SEC-H02: fail-closed URL 파싱(userinfo 거부, http/https 제한, IPv4-mapped/IPv6/DNS 차단).
            let parsed = crate::p10_tools::parse_safe_fetch_url(&url)
                .map_err(|reason| format!("SSRF blocked: invalid url ({reason})"))?;
            if crate::p10_tools::is_blocked_network_address(&parsed.host) {
                return Err(format!(
                    "SSRF blocked: {url} resolves to private/blocked address {}",
                    parsed.host
                ));
            }
            let port = parsed.port.unwrap_or(if parsed.scheme == "https" { 443 } else { 80 });
            if let Ok(addrs) = std::net::ToSocketAddrs::to_socket_addrs(&(parsed.host.as_str(), port)) {
                for sa in addrs {
                    if crate::p10_tools::is_blocked_ip(sa.ip()) {
                        return Err(format!(
                            "SSRF blocked: {url} resolves to private/blocked address {}",
                            sa.ip()
                        ));
                    }
                }
            }
            let transport =
                crate::mcp::McpHttpTransport::new_unchecked(&url, std::time::Duration::from_secs(30), &[]);
            let mut lifecycle = McpLifecycle::new(skill_name);
            lifecycle.attach(Box::new(transport), Vec::new());
            self.lifecycles.insert(skill_name.to_string(), lifecycle);
            return Ok(skill_name.to_string());
        }
        let Some(cmd) = &config.command else {
            return Err(format!("stdio transport requires command for skill '{}'", skill_name));
        };
        let mcp_cfg = McpServerConfig {
            name: config.name.clone(),
            transport: "stdio".into(),
            command: cmd.clone(),
            args: config.args.clone(),
            ..Default::default()
        };
        let mut lifecycle = McpLifecycle::new(skill_name);
        lifecycle
            .connect(&mcp_cfg, cwd)
            .map_err(|e| format!("Failed to start MCP server '{}': {}", cmd, e.msg()))?;
        self.lifecycles.insert(skill_name.to_string(), lifecycle);
        Ok(skill_name.to_string())
    }

    /// 정지 — 원본 `stop`(실제 프로세스 종료 — `McpLifecycle::close`가 트리까지 정리한다).
    pub fn stop(&mut self, skill_name: &str) -> Result<(), String> {
        if !self.is_running(skill_name) {
            return Err("not_running".to_string());
        }
        if let Some(mut lifecycle) = self.lifecycles.remove(skill_name) {
            lifecycle.close();
        }
        Ok(())
    }

    /// running 여부.
    pub fn is_running(&self, skill_name: &str) -> bool {
        self.lifecycles.get(skill_name).is_some_and(|l| l.is_ready())
    }

    /// running 서버의 도구 목록(이름+설명만, `inputSchema` 전체는 싣지 않는다 — 명령줄/인자/URL 을
    /// 로그에 안 남기는 것과 같은 절제). 8차 QA(M-RT-04B, 2026-12-04): `skill_mcp_start`/`list`가
    /// 성공해도 모델이 뭘 호출할 수 있는지 전혀 안 알려줘 `skill_mcp_call`을 쓸 길이 없었다.
    pub fn tools_for(&self, skill_name: &str) -> Vec<Value> {
        self.lifecycles
            .get(skill_name)
            .map(|l| {
                l.tools
                    .iter()
                    .map(|t| json!({
                        "name": t["name"].as_str().unwrap_or(""),
                        "description": t["description"].as_str().unwrap_or(""),
                    }))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// 2026-12-04 신규(`skill_mcp_call`) — 이미 시작된 스킬 내장 MCP 서버에 `tools/call`.
    /// running 이 아니면 (start 를 먼저 하라는) 분명한 에러.
    pub fn call(&self, skill_name: &str, tool_name: &str, args: &Value) -> Result<Value, String> {
        let lifecycle = self
            .lifecycles
            .get(skill_name)
            .filter(|l| l.is_ready())
            .ok_or_else(|| format!("MCP server for skill '{skill_name}' is not running — call skill_mcp_start first"))?;
        lifecycle.call(tool_name, args).map_err(|e| e.msg())
    }

    /// SH-08(코드감사 2026-12-01): 엔진 종료 시 떠 있는 스킬 MCP 자식을 전부 정리한다 —
    /// 이전엔 호출하는 곳이 없어 엔진이 끝나도 이 자식들이 계속 살아 있을 수 있었다
    /// (Windows 는 부모가 죽어도 자식을 자동으로 거두지 않는다).
    pub fn stop_all(&mut self) {
        for (_, mut lifecycle) in self.lifecycles.drain() {
            lifecycle.close();
        }
    }

    /// running 인 스킬의 클라이언트 핸들 — `call_cancellable`/`abort_call`이 전역 락을 짧게만
    /// 쥐려고 쓴다(2026-12-04, F-1 수정). `Arc` 복제라 저렴하다.
    pub fn client_handle(&self, skill_name: &str) -> Option<std::sync::Arc<crate::mcp::McpClient>> {
        self.lifecycles.get(skill_name).and_then(|l| l.client_handle())
    }

    /// 핸드셰이크까지 이미 전역 락 밖에서 끝낸 `Arc<McpClient>`를 등록 — `start_cancellable`이
    /// 블로킹 커넥트를 끝낸 뒤 결과만 넣을 때 쓴다(2026-12-04, F-1 수정).
    pub fn insert_ready(&mut self, skill_name: &str, client: std::sync::Arc<crate::mcp::McpClient>, tools: Vec<Value>) {
        let mut lifecycle = McpLifecycle::new(skill_name);
        lifecycle.attach_client(client, tools);
        self.lifecycles.insert(skill_name.to_string(), lifecycle);
    }
}

/// `skill_mcp_start`를 취소 가능하게 수행한다 — agent.rs 의 메인 턴 루프에서만 쓴다(동기
/// 테스트/다른 호출부는 `SkillMcpManager::start()`를 그대로 쓴다).
///
/// 8차 QA(F-1/M-RT-04C, 2026-12-04): 이전엔 `SkillMcpManager::start()`를 전역 Mutex 를
/// 쥔 채로 그 안에서 블로킹 핸드셰이크(스폰+`initialize`+`tools/list`)까지 통째로 돌렸다 —
/// 응답 없는 서버에 걸리면 (1) 그 락을 다른 모든 `skill_mcp_*` 호출도 같이 기다렸고, (2)
/// 사용자 중지 신호가 들어와도 블로킹 호출이 자력으로 끝나기 전까지(기본 30초) 반영되지
/// 않았다. 여기서는 설정 읽기/결과 등록에만 전역 락을 짧게 쓰고, 실제 핸드셰이크는 락
/// 밖에서 `tokio::task::spawn_blocking` 으로 돌려 `cancel_rx`와 경합시킨다 — 일반 MCP
/// 브리지 도구(`mcp.rs::execute_bridge_tool_cancellable`)와 같은 모양.
pub async fn start_cancellable(
    skill_name: &str,
    cwd: &Path,
    cancel_rx: &tokio::sync::watch::Receiver<bool>,
) -> Result<String, String> {
    if shared_manager().lock().unwrap_or_else(|e| e.into_inner()).is_running(skill_name) {
        return Ok(skill_name.to_string());
    }
    let config = {
        let mgr = shared_manager().lock().unwrap_or_else(|e| e.into_inner());
        mgr.get_config(skill_name).cloned()
    }
    .ok_or_else(|| format!("No MCP config found for skill '{skill_name}'"))?;

    if config.transport == "http" {
        // attach() 는 핸드셰이크를 생략한다 — 블로킹이 없으니 기존 동기 경로로도 충분하다.
        let mut mgr = shared_manager().lock().unwrap_or_else(|e| e.into_inner());
        return mgr.start(skill_name, cwd);
    }

    let Some(cmd) = config.command.clone() else {
        return Err(format!("stdio transport requires command for skill '{skill_name}'"));
    };
    let args = config.args.clone();
    let cwd_owned = cwd.to_path_buf();

    // 프로세스 스폰 자체는 빠르다(네트워크 대기 없음) — 전역 락 밖에서 바로 한다.
    let transport = match crate::mcp::McpStdioTransport::spawn(&cmd, &args, &cwd_owned, &[]) {
        Ok(t) => t,
        Err(e) => return Err(format!("Failed to start MCP server '{cmd}': {}", e.msg())),
    };
    let client = std::sync::Arc::new(crate::mcp::McpClient::new(
        Box::new(transport),
        std::time::Duration::from_secs(30),
    ));
    let client_for_task = client.clone();
    let handle = tokio::task::spawn_blocking(move || -> Result<Vec<Value>, crate::mcp::McpError> {
        client_for_task.initialize()?;
        client_for_task.list_tools()
    });

    let mut cancel_rx = cancel_rx.clone();
    if *cancel_rx.borrow_and_update() {
        // BUG-111 과 같은 패턴 — 진짜 드문 경합(이미 중지된 상태로 들어옴)이면 기다리지 않는다.
        client.abort();
        client.shutdown();
        return Err("Run was stopped by the user.".to_string());
    }
    tokio::select! {
        joined = handle => {
            match joined.unwrap_or_else(|e| Err(crate::mcp::McpError::Transport(format!("mcp worker panicked: {e}")))) {
                Ok(tools) => {
                    let mut mgr = shared_manager().lock().unwrap_or_else(|e| e.into_inner());
                    mgr.insert_ready(skill_name, client, tools);
                    Ok(skill_name.to_string())
                }
                Err(e) => Err(format!("Failed to start MCP server '{cmd}': {}", e.msg())),
            }
        }
        _ = async {
            if cancel_rx.wait_for(|v| *v).await.is_err() {
                std::future::pending::<()>().await;
            }
        } => {
            // stdio 전송은 `abort()`로 블로킹 중인 `recv_timeout`을 즉시 깨운다(연결은
            // 끊지 않아도 되지만, 어차피 쓰지 못한 연결이니 `shutdown()`으로 자식까지 정리한다
            // — 중단된 start 시도가 좀비 프로세스를 남기지 않게).
            client.abort();
            client.shutdown();
            Err("Run was stopped by the user.".to_string())
        }
    }
}

/// `skill_mcp_call`을 취소 가능하게 수행한다 — running 인 스킬의 클라이언트 핸들만 전역 락
/// 밖으로 꺼내 `tools/call` 을 보낸다. 일반 MCP 브리지의 `execute_bridge_tool_cancellable` 과
/// 같은 모양(2026-12-04, F-1 수정).
pub async fn call_cancellable(
    skill_name: &str,
    tool_name: &str,
    args: &Value,
    cancel_rx: &tokio::sync::watch::Receiver<bool>,
) -> Result<Value, String> {
    let client = {
        let mgr = shared_manager().lock().unwrap_or_else(|e| e.into_inner());
        mgr.client_handle(skill_name)
    };
    let Some(client) = client else {
        return Err(format!(
            "MCP server for skill '{skill_name}' is not running — call skill_mcp_start first"
        ));
    };
    let client_for_task = client.clone();
    let tool = tool_name.to_string();
    let args_owned = args.clone();
    let handle = tokio::task::spawn_blocking(move || client_for_task.call_tool(&tool, &args_owned));

    let mut cancel_rx = cancel_rx.clone();
    if *cancel_rx.borrow_and_update() {
        client.abort();
        return Err(crate::mcp::McpError::Aborted.msg());
    }
    tokio::select! {
        joined = handle => {
            match joined.unwrap_or_else(|e| Err(crate::mcp::McpError::Transport(format!("mcp worker panicked: {e}")))) {
                Ok(v) => Ok(v),
                Err(e) => Err(e.msg()),
            }
        }
        _ = async {
            if cancel_rx.wait_for(|v| *v).await.is_err() {
                std::future::pending::<()>().await;
            }
        } => {
            client.abort();
            Err(crate::mcp::McpError::Aborted.msg())
        }
    }
}

/// 원본은 매니저가 프로세스 생명주기 동안 살아있다 (`createSkillMcpTools` 가 매니저를
/// 클로저로 캡처). Rust 도구 디스패치는 정적 함수라 상태를 여기에만 둘 수 있다.
pub fn shared_manager() -> &'static std::sync::Mutex<SkillMcpManager> {
    static MGR: std::sync::OnceLock<std::sync::Mutex<SkillMcpManager>> = std::sync::OnceLock::new();
    MGR.get_or_init(|| std::sync::Mutex::new(SkillMcpManager::default()))
}

/// URL 에서 호스트 추출 — `scheme://host:port/path` 의 host.
fn extract_host(url: &str) -> Option<String> {
    let hostport = url.split("://").nth(1)?;
    let host = hostport.split(['/', '?', '#']).next()?.to_lowercase();
    // 포트 제거.
    let host = if let Some(stripped) = host.strip_prefix('[') {
        stripped.split(']').next()?.to_string()
    } else {
        host.split(':').next()?.to_string()
    };
    Some(host)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn stdio_cfg(command: &str, args: &[&str]) -> SkillMcpConfig {
        SkillMcpConfig {
            name: "srv".into(),
            transport: "stdio".into(),
            command: Some(command.into()),
            args: args.iter().map(|s| s.to_string()).collect(),
            url: None,
        }
    }

    fn http_cfg(url: &str) -> SkillMcpConfig {
        SkillMcpConfig {
            name: "srv".into(),
            transport: "http".into(),
            command: None,
            args: vec![],
            url: Some(url.into()),
        }
    }

    /// `mcp.rs` 의 가짜 stdio MCP 서버 테스트와 같은 패턴 — initialize/tools.list/tools.call 에
    /// 답하는 PowerShell 스크립트. start 가 이제 진짜 핸드셰이크를 요구하므로 더미 커맨드로는
    /// 더 이상 통과하지 않는다 — 실제로 말하는 상대가 있어야 한다.
    fn fake_mcp_server_cfg() -> (SkillMcpConfig, std::path::PathBuf) {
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
    'tools/call' { $result = @{ content = @(@{ type = 'text'; text = ("echo:" + $req.params.arguments.text) }) } }
    default { $result = @{} }
  }
  if ($null -ne $id) {
    $out = @{ jsonrpc = '2.0'; id = $id; result = $result } | ConvertTo-Json -Compress -Depth 8
    $bytes = [System.Text.Encoding]::UTF8.GetBytes($out + "`n")
    $stdout.Write($bytes, 0, $bytes.Length)
    $stdout.Flush()
  }
}
"#;
        let script_path = std::env::temp_dir().join(format!("connect-skill-mcp-fake-{}.ps1", uuid::Uuid::new_v4()));
        std::fs::write(&script_path, script).unwrap();
        let cfg = stdio_cfg(
            "powershell",
            &["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", script_path.to_str().unwrap()],
        );
        (cfg, script_path)
    }

    #[test]
    fn list_all_only_mcp_skills() {
        let mut m = SkillMcpManager::new();
        m.register("a", stdio_cfg("node", &["server.js"]));
        m.register("b", stdio_cfg("node", &["server.js"]));
        let entries = m.list_all();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].skill_name, "a");
        assert_eq!(entries[0].status, "stopped");
    }

    #[test]
    fn get_config() {
        let mut m = SkillMcpManager::new();
        m.register("a", stdio_cfg("node", &["server.js"]));
        assert!(m.get_config("a").is_some());
        assert!(m.get_config("nope").is_none());
    }

    /// 8차 QA(S-RT-02, 2026-12-04): 스킬을 끄면(인덱스에서 사라지면) `sync_from_index`가 예전
    /// 등록을 지워야 한다 — 전엔 추가만 하고 절대 안 지워서, 끈 뒤에도(시스템 프롬프트
    /// 카탈로그에선 빠졌지만) `skill_mcp_list`/`start`는 예전 설정으로 계속 성공했다. running
    /// 중이던 서버는 안전하게 정지돼야 한다(끈 스킬을 켜 둔 채로 두지 않는다).
    #[test]
    fn sync_from_index_removes_a_skill_that_disappeared_disabled_and_stops_it_if_running() {
        let (cfg, script_path) = fake_mcp_server_cfg();
        let cwd = std::env::temp_dir();
        let mut m = SkillMcpManager::new();

        let mut idx_enabled = crate::p11_runtime::SkillIndex::new();
        idx_enabled.add(crate::p11_runtime::SkillRecord {
            name: "a".into(),
            description: "d".into(),
            body: "b".into(),
            path: "p".into(),
            mcp: Some(cfg),
            ..Default::default()
        });
        m.sync_from_index(&idx_enabled);
        assert!(m.get_config("a").is_some());
        assert_eq!(m.start("a", &cwd).unwrap(), "a");
        assert!(m.is_running("a"));

        // 스킬이 꺼져(또는 지워져) 인덱스에서 사라짐 — 다음 조회가 바로 지워야 한다.
        let idx_disabled = crate::p11_runtime::SkillIndex::new();
        m.sync_from_index(&idx_disabled);
        assert!(m.get_config("a").is_none(), "사라진 스킬의 등록이 남아 있으면 안 된다");
        assert!(!m.is_running("a"), "끈 스킬의 서버는 계속 떠 있으면 안 된다");
        assert!(m.start("a", &cwd).is_err(), "등록이 지워졌으니 start 도 실패해야 한다");

        let _ = std::fs::remove_file(&script_path);
    }

    #[test]
    fn start_stop_call_lifecycle() {
        let (cfg, script_path) = fake_mcp_server_cfg();
        let cwd = std::env::temp_dir();
        let mut m = SkillMcpManager::new();
        m.register("a", cfg);
        // 시작 — 실제 핸드셰이크까지 성공해야 한다.
        assert_eq!(m.start("a", &cwd).unwrap(), "a");
        assert!(m.is_running("a"));
        assert_eq!(m.list_all()[0].status, "running");
        // 8차 QA(M-RT-04B, 2026-12-04): running 이면 모델이 호출할 수 있는 도구 이름이 보여야
        // skill_mcp_call 을 쓸 수 있다.
        assert_eq!(m.tools_for("a").iter().filter_map(|t| t["name"].as_str()).collect::<Vec<_>>(), vec!["echo"]);
        assert_eq!(m.list_all()[0].tools.iter().filter_map(|t| t["name"].as_str()).collect::<Vec<_>>(), vec!["echo"]);
        // 이미 running — ok.
        assert_eq!(m.start("a", &cwd).unwrap(), "a");
        // 실제 tools/call 왕복.
        let result = m.call("a", "echo", &json!({ "text": "hi" })).unwrap();
        assert_eq!(result["content"][0]["text"], "echo:hi");
        // 정지.
        assert!(m.stop("a").is_ok());
        assert!(!m.is_running("a"));
        // 이미 정지 — not_running.
        assert_eq!(m.stop("a").unwrap_err(), "not_running");
        // 정지된 뒤 call — 분명한 에러.
        assert!(m.call("a", "echo", &json!({})).unwrap_err().contains("not running"));
        let _ = std::fs::remove_file(&script_path);
    }

    #[test]
    fn start_stdio_without_real_mcp_server_fails() {
        // 2026-12-04: start 는 더 이상 "프로세스가 떴다"만 보지 않는다 — 진짜 MCP
        // 핸드셰이크가 필요하다. `node server.js`(존재하지 않는 스크립트)는 즉시
        // 종료하므로 start 가 실패해야 한다(이전엔 통과했다 — 의도된 동작 변경).
        let mut m = SkillMcpManager::new();
        m.register("a", stdio_cfg("node", &["server.js"]));
        assert!(m.start("a", &std::env::temp_dir()).is_err());
        assert!(!m.is_running("a"));
    }

    #[test]
    fn sh08_stop_all_clears_running_processes() {
        // SH-08(코드감사 2026-12-01): 엔진 종료 전 떠 있는 스킬 MCP 자식을 정리하는
        // 길이 전혀 없었다 — `stop_all`이 실제로 모두 멈추고 상태를 비우는지 확인한다.
        let (cfg_a, script_a) = fake_mcp_server_cfg();
        let (cfg_b, script_b) = fake_mcp_server_cfg();
        let cwd = std::env::temp_dir();
        let mut m = SkillMcpManager::new();
        m.register("a", cfg_a);
        m.register("b", cfg_b);
        assert_eq!(m.start("a", &cwd).unwrap(), "a");
        assert_eq!(m.start("b", &cwd).unwrap(), "b");
        assert!(m.is_running("a") && m.is_running("b"));
        m.stop_all();
        assert!(!m.is_running("a") && !m.is_running("b"));
        assert!(m.lifecycles.is_empty(), "stop_all must drain the lifecycle table too");
        let _ = std::fs::remove_file(&script_a);
        let _ = std::fs::remove_file(&script_b);
    }

    #[test]
    fn start_no_config_fails() {
        let mut m = SkillMcpManager::new();
        let err = m.start("nope", &std::env::temp_dir()).unwrap_err();
        assert!(err.contains("No MCP config"));
    }

    #[test]
    fn start_ssrf_blocked() {
        let mut m = SkillMcpManager::new();
        let cwd = std::env::temp_dir();
        m.register("local", http_cfg("http://127.0.0.1:8080/mcp"));
        let err = m.start("local", &cwd).unwrap_err();
        assert!(err.contains("SSRF blocked"));
        // 192.168 도 블록.
        m.register("lan", http_cfg("http://192.168.1.5:8080"));
        assert!(m.start("lan", &cwd).unwrap_err().contains("SSRF blocked"));
        // 퍼블릭 — ok(핸드셰이크는 생략 — attach 만).
        m.register("pub", http_cfg("http://8.8.8.8:8080"));
        assert!(m.start("pub", &cwd).is_ok());
        assert!(m.is_running("pub"));
    }

    #[test]
    fn extract_host_rules() {
        assert_eq!(extract_host("http://localhost:8080/x"), Some("localhost".into()));
        assert_eq!(extract_host("https://example.com:443/p"), Some("example.com".into()));
        assert_eq!(extract_host("http://[::1]:8080"), Some("::1".into()));
        assert_eq!(extract_host("no-scheme"), None);
    }

    #[test]
    fn config_default_transport() {
        let cfg: SkillMcpConfig = serde_json::from_str(r#"{"name":"x"}"#).unwrap();
        assert_eq!(cfg.transport, "stdio");
        assert!(cfg.url.is_none());
    }

    /// `tools/call`엔 응답하지 않고(영원히 침묵) initialize/tools.list 엔 정상 응답하는
    /// 가짜 서버 — `call_cancellable`의 중단 경로를 검증하는 데 쓴다.
    fn fake_mcp_server_that_hangs_on_call_cfg() -> (SkillMcpConfig, std::path::PathBuf) {
        let script = r#"
$stdin = [System.Console]::OpenStandardInput()
$stdout = [System.Console]::OpenStandardOutput()
$reader = New-Object System.IO.StreamReader($stdin, [System.Text.Encoding]::UTF8)
while ($null -ne ($line = $reader.ReadLine())) {
  if ([string]::IsNullOrEmpty($line)) { continue }
  try { $req = $line | ConvertFrom-Json } catch { continue }
  if ($req.method -eq 'tools/call') { continue }
  $id = $req.id
  $result = $null
  switch ($req.method) {
    'initialize' { $result = @{ protocolVersion = '2025-03-26'; capabilities = @{}; serverInfo = @{ name = 'fake'; version = '1' } } }
    'tools/list' { $result = @{ tools = @(@{ name = 'echo'; description = 'echoes'; inputSchema = @{ type = 'object' } }) } }
    default { $result = @{} }
  }
  if ($null -ne $id) {
    $out = @{ jsonrpc = '2.0'; id = $id; result = $result } | ConvertTo-Json -Compress -Depth 8
    $bytes = [System.Text.Encoding]::UTF8.GetBytes($out + "`n")
    $stdout.Write($bytes, 0, $bytes.Length)
    $stdout.Flush()
  }
}
"#;
        let script_path = std::env::temp_dir().join(format!("connect-skill-mcp-hang-{}.ps1", uuid::Uuid::new_v4()));
        std::fs::write(&script_path, script).unwrap();
        let cfg = stdio_cfg(
            "powershell",
            &["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", script_path.to_str().unwrap()],
        );
        (cfg, script_path)
    }

    /// 8차 QA(F-1, 2026-12-04): `skill_mcp_start`가 응답 없는 서버(핸드셰이크 자체가 멈춤)에
    /// 걸렸을 때, 취소 신호가 들어오면 기본 30초 타임아웃을 기다리지 않고 즉시 끝나야 한다.
    #[tokio::test(flavor = "multi_thread")]
    async fn f1_cancel_during_start_handshake_is_immediate() {
        let skill = format!("sleep-{}", uuid::Uuid::new_v4());
        let cfg = stdio_cfg("powershell", &["-NoProfile", "-Command", "Start-Sleep 30"]);
        shared_manager().lock().unwrap_or_else(|e| e.into_inner()).register(&skill, cfg);

        let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        let cwd = std::env::temp_dir();
        let skill_for_task = skill.clone();
        let started = std::time::Instant::now();
        let handle = tokio::spawn(async move { start_cancellable(&skill_for_task, &cwd, &cancel_rx).await });
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        cancel_tx.send(true).unwrap();
        let result = handle.await.unwrap();
        let elapsed = started.elapsed();
        assert!(result.is_err(), "cancelled start must fail, got: {result:?}");
        assert!(
            result.unwrap_err().contains("stopped by the user"),
            "expected the user-stop message"
        );
        assert!(
            elapsed < std::time::Duration::from_secs(5),
            "cancellation must be near-instant, took {elapsed:?} (bug would be ~30s)"
        );
        let mut mgr = shared_manager().lock().unwrap_or_else(|e| e.into_inner());
        assert!(!mgr.is_running(&skill));
        mgr.unregister(&skill); // shared_manager() 는 프로세스 전체에서 하나뿐이다 — 정리한다.
    }

    /// 8차 QA(F-1, 2026-12-04): `skill_mcp_call`이 응답 없는(핸들만 running, 실제 호출에는
    /// 침묵하는) 서버에 걸렸을 때도 취소 신호가 즉시 반영돼야 한다.
    #[tokio::test(flavor = "multi_thread")]
    async fn f1_cancel_during_call_is_immediate() {
        let skill = format!("hang-{}", uuid::Uuid::new_v4());
        let (cfg, script_path) = fake_mcp_server_that_hangs_on_call_cfg();
        let cwd = std::env::temp_dir();
        {
            let mut mgr = shared_manager().lock().unwrap_or_else(|e| e.into_inner());
            mgr.register(&skill, cfg);
            // start 는 멀쩡히 응답하니(initialize/tools.list) 정상적으로 빨리 끝난다.
            mgr.start(&skill, &cwd).unwrap();
        }

        let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        let skill_for_task = skill.clone();
        let started = std::time::Instant::now();
        let handle = tokio::spawn(async move {
            call_cancellable(&skill_for_task, "echo", &json!({}), &cancel_rx).await
        });
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        cancel_tx.send(true).unwrap();
        let result = handle.await.unwrap();
        let elapsed = started.elapsed();
        assert!(result.is_err(), "cancelled call must fail, got: {result:?}");
        assert!(elapsed < std::time::Duration::from_secs(5), "cancellation must be near-instant, took {elapsed:?}");

        let mut mgr = shared_manager().lock().unwrap_or_else(|e| e.into_inner());
        mgr.stop(&skill).ok();
        mgr.unregister(&skill); // shared_manager() 는 프로세스 전체에서 하나뿐이다 — 정리한다.
        drop(mgr);
        let _ = std::fs::remove_file(&script_path);
    }

    /// 8차 QA(M-RT-04C, 2026-12-04): `start_cancellable`이 블로킹 핸드셰이크 도중 전역
    /// 락을 쥐고 있으면, 다른(관련 없는) `skill_mcp_*` 호출도 같이 멈춰야 했다 — 이제는
    /// 락을 짧게만 쓰므로 핸드셰이크가 도는 동안에도 다른 조회가 즉시 끝나야 한다.
    #[tokio::test(flavor = "multi_thread")]
    async fn f1_global_lock_is_not_held_during_the_blocking_handshake() {
        let skill = format!("sleep-{}", uuid::Uuid::new_v4());
        let other = format!("other-{}", uuid::Uuid::new_v4());
        let cfg = stdio_cfg("powershell", &["-NoProfile", "-Command", "Start-Sleep 30"]);
        {
            let mut mgr = shared_manager().lock().unwrap_or_else(|e| e.into_inner());
            mgr.register(&skill, cfg);
            mgr.register(&other, stdio_cfg("node", &["server.js"]));
        }
        let (_cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        let cwd = std::env::temp_dir();
        let skill_for_task = skill.clone();
        let handle = tokio::spawn(async move { start_cancellable(&skill_for_task, &cwd, &cancel_rx).await });
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;

        // 핸드셰이크가 도는 중에도 다른 조회가 락을 오래 기다리지 않아야 한다.
        let probe = std::time::Instant::now();
        let is_running = shared_manager().lock().unwrap_or_else(|e| e.into_inner()).is_running(&other);
        assert!(!is_running);
        assert!(
            // 느슨한 한도 — 요점은 "30초 핸드셰이크를 기다리지 않는다"이고, 병렬로 도는 다른
            // 테스트의 프로세스 스폰 경합까지 흡수할 여유를 둔다.
            probe.elapsed() < std::time::Duration::from_secs(5),
            "a concurrent skill_mcp_* lookup must not wait on the lock held by another skill's handshake, took {:?}",
            probe.elapsed()
        );

        handle.abort();
        let mut mgr = shared_manager().lock().unwrap_or_else(|e| e.into_inner());
        mgr.unregister(&skill); // shared_manager() 는 프로세스 전체에서 하나뿐이다 — 정리한다.
        mgr.unregister(&other);
    }
}
