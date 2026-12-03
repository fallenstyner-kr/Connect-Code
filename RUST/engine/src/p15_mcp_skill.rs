//! skill_mcp_* — 원본 `src/features/SkillMcpManager` 의 핵심 + MCP 프로세스 시작.
//!
//! - **SkillMcpConfig** — 스킬에 내장된 MCP 서버 설정(transport·command·args·url).
//! - **SkillMcpEntry** — 스킬 + 설정 + 상태(stopped/running).
//! - **SkillMcpManager** — 설정 조회·목록·start/stop(실제 프로세스 시작·종료) + SSRF 체크.
//!
//! stdio transport는 `std::process::Command`로 실제 프로세스 시작.
//! HTTP transport는 URL만 검증(SSRF). `p10_tools::is_blocked_network_address` 재사용.

use serde_json::Value;
use std::collections::HashMap;
use std::process::{Child, Command};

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
    #[serde(skip)]
    pub pid: Option<u32>,
}

/// 스킬 MCP 매니저 — 원본 `SkillMcpManager`(실제 프로세스 시작·종료).
pub struct SkillMcpManager {
    configs: HashMap<String, SkillMcpConfig>,
    running: std::collections::HashSet<String>,
    processes: HashMap<String, Child>,
}

impl Default for SkillMcpManager {
    fn default() -> Self {
        SkillMcpManager {
            configs: HashMap::new(),
            running: std::collections::HashSet::new(),
            processes: HashMap::new(),
        }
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
    /// (생명주기·running 상태는 호출 사이에 살아있어야 한다).
    pub fn sync_from_index(&mut self, index: &crate::p11_runtime::SkillIndex) {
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

    /// 설정 조회 — 원본 `getConfig`.
    pub fn get_config(&self, skill_name: &str) -> Option<&SkillMcpConfig> {
        self.configs.get(skill_name)
    }

    /// 전체 목록 — 원본 `listAll`(MCP 설정 있는 스킬만 + 상태).
    pub fn list_all(&self) -> Vec<SkillMcpEntry> {
        let mut entries: Vec<SkillMcpEntry> = self
            .configs
            .iter()
            .map(|(name, config)| {
                let pid = self.processes.get(name).map(|c| c.id());
                SkillMcpEntry {
                    skill_name: name.clone(),
                    config: config.clone(),
                    status: if self.running.contains(name) {
                        "running"
                    } else {
                        "stopped"
                    },
                    pid,
                }
            })
            .collect();
        entries.sort_by(|a, b| a.skill_name.cmp(&b.skill_name));
        entries
    }

    /// 시작 — 원본 `start`(실제 프로세스 시작 + SSRF 체크).
    /// 이미 running이면 ok. 설정 없으면 실패. HTTP + URL 이면 SSRF 체크.
    /// stdio transport는 실제 프로세스 시작.
    pub fn start(&mut self, skill_name: &str) -> Result<String, String> {
        if self.running.contains(skill_name) {
            return Ok(skill_name.to_string());
        }
        let config = self
            .configs
            .get(skill_name)
            .ok_or_else(|| format!("No MCP config found for skill '{skill_name}'"))?;
        // SSRF 체크 — HTTP transport + URL.
        if config.transport == "http" {
            if let Some(url) = &config.url {
                if let Some(host) = extract_host(url) {
                    if crate::p10_tools::is_blocked_network_address(&host) {
                        return Err(format!(
                            "SSRF blocked: {url} resolves to private/blocked address {host}"
                        ));
                    }
                }
            }
            // HTTP transport — URL만 검증, 실제 연결은 외부에서 처리.
            self.running.insert(skill_name.to_string());
            return Ok(skill_name.to_string());
        }
        // stdio transport — 실제 프로세스 시작.
        if let Some(cmd) = &config.command {
            // SH-08(코드감사 2026-12-01): stdin/stdout/stderr 를 그대로 물려주면 이
            // 매니저는 자식 출력과 통신하지 않는데도(여기선 생명주기만 다룬다) 자식이
            // 엔진 자신의 JSONL stdout 에 직접 쓸 수 있어 호스트가 읽는 프로토콜을
            // 깨뜨린다. 더 심각한 건, 엔진이 `process::exit` 로 죽은 뒤에도 이 자식이
            // 같은 stdout 파이프 핸들을 쥐고 있으면 그 핸들의 OS 레벨 참조가 하나 더
            // 남아, EOF 를 기다리는 상위 호스트가 이 자식도 죽을 때까지 영원히 멈춘다.
            let mut cmd_builder = Command::new(cmd);
            cmd_builder
                .args(&config.args)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                cmd_builder.creation_flags(CREATE_NO_WINDOW);
            }
            let mut child = cmd_builder
                .spawn()
                .map_err(|e| format!("Failed to spawn MCP process '{}': {}", cmd, e))?;
            // 프로세스가 즉시 종료되었는지 확인.
            match child.try_wait() {
                Ok(Some(_)) => {
                    return Err(format!(
                        "MCP process '{}' exited immediately",
                        cmd
                    ));
                }
                Ok(None) => {
                    self.processes.insert(skill_name.to_string(), child);
                    self.running.insert(skill_name.to_string());
                    return Ok(skill_name.to_string());
                }
                Err(e) => {
                    return Err(format!(
                        "Failed to check MCP process '{}' status: {}",
                        cmd, e
                    ));
                }
            }
        } else {
            return Err(format!(
                "stdio transport requires command for skill '{}'",
                skill_name
            ));
        }
    }

    /// 정지 — 원본 `stop`(실제 프로세스 종료).
    pub fn stop(&mut self, skill_name: &str) -> Result<(), String> {
        if !self.running.contains(skill_name) {
            return Err("not_running".to_string());
        }
        // 실제 프로세스 종료.
        if let Some(mut child) = self.processes.remove(skill_name) {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.running.remove(skill_name);
        Ok(())
    }

    /// running 여부.
    pub fn is_running(&self, skill_name: &str) -> bool {
        self.running.contains(skill_name)
    }

    /// SH-08(코드감사 2026-12-01): 엔진 종료 시 떠 있는 스킬 MCP 자식을 전부 정리한다 —
    /// 이전엔 호출하는 곳이 없어 엔진이 끝나도 이 자식들이 계속 살아 있을 수 있었다
    /// (Windows 는 부모가 죽어도 자식을 자동으로 거두지 않는다).
    pub fn stop_all(&mut self) {
        for (_, mut child) in self.processes.drain() {
            crate::tools::kill_process_tree(child.id());
            let _ = child.kill();
            let _ = child.wait();
        }
        self.running.clear();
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

    fn stdio_cfg() -> SkillMcpConfig {
        SkillMcpConfig {
            name: "srv".into(),
            transport: "stdio".into(),
            command: Some("node".into()),
            args: vec!["server.js".into()],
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

    #[test]
    fn list_all_only_mcp_skills() {
        let mut m = SkillMcpManager::new();
        m.register("a", stdio_cfg());
        m.register("b", stdio_cfg());
        let entries = m.list_all();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].skill_name, "a");
        assert_eq!(entries[0].status, "stopped");
    }

    #[test]
    fn get_config() {
        let mut m = SkillMcpManager::new();
        m.register("a", stdio_cfg());
        assert!(m.get_config("a").is_some());
        assert!(m.get_config("nope").is_none());
    }

    #[test]
    fn start_stop_lifecycle() {
        let mut m = SkillMcpManager::new();
        m.register("a", stdio_cfg());
        // 시작.
        assert_eq!(m.start("a").unwrap(), "a");
        assert!(m.is_running("a"));
        assert_eq!(m.list_all()[0].status, "running");
        // 이미 running — ok.
        assert_eq!(m.start("a").unwrap(), "a");
        // 정지.
        assert!(m.stop("a").is_ok());
        assert!(!m.is_running("a"));
        // 이미 정지 — not_running.
        assert_eq!(m.stop("a").unwrap_err(), "not_running");
    }

    #[test]
    fn sh08_stop_all_clears_running_processes() {
        // SH-08(코드감사 2026-12-01): 엔진 종료 전 떠 있는 스킬 MCP 자식을 정리하는
        // 길이 전혀 없었다 — `stop_all`이 실제로 모두 멈추고 상태를 비우는지 확인한다.
        let mut m = SkillMcpManager::new();
        m.register("a", stdio_cfg());
        m.register("b", stdio_cfg());
        assert_eq!(m.start("a").unwrap(), "a");
        assert_eq!(m.start("b").unwrap(), "b");
        assert!(m.is_running("a") && m.is_running("b"));
        m.stop_all();
        assert!(!m.is_running("a") && !m.is_running("b"));
        assert!(m.processes.is_empty(), "stop_all must drain the process table too");
    }

    #[test]
    fn start_no_config_fails() {
        let mut m = SkillMcpManager::new();
        let err = m.start("nope").unwrap_err();
        assert!(err.contains("No MCP config"));
    }

    #[test]
    fn start_ssrf_blocked() {
        let mut m = SkillMcpManager::new();
        m.register("local", http_cfg("http://127.0.0.1:8080/mcp"));
        let err = m.start("local").unwrap_err();
        assert!(err.contains("SSRF blocked"));
        // 192.168 도 블록.
        m.register("lan", http_cfg("http://192.168.1.5:8080"));
        assert!(m.start("lan").unwrap_err().contains("SSRF blocked"));
        // 퍼블릭 — ok.
        m.register("pub", http_cfg("http://8.8.8.8:8080"));
        assert!(m.start("pub").is_ok());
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
}
