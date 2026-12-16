//! gRPC headless 서버 — 원본 `src/grpc/GrpcHeadlessServer.ts` 핵심.
//!
//! 원본 이 파일에는 실제 리스너를 여는 코드가 없다(소켓 바인딩·`@grpc/grpc-js`
//! 서버 생성 없음) — `start()`/`stop()`은 인메모리 플래그만 토글하는 얇은 계층이고,
//! 이 클래스는 "설정 화면에 보여줄 상태"만 정직하게 계산한다. 원본 규칙 그대로:
//! 상태 4종(disabled → missing_dependency → stopped/running), 의존성 판정
//! (`require.resolve("@grpc/grpc-js")`, 테스트 주입 가능), 메시지 4종, `grpc_status` 편의 함수.
//!
//! 이 빌드만의 추가(사용자 결정 2026-11-16): 상태가 stopped 에서 start() 를 부르면
//! host:port 에 실제 TCP 리스너를 연다 (std::net, 새 의존성 없음). 한 줄 = 한 요청
//! (JSON `{"prompt": ...}`), 엔진으로의 전달은 house 경로 — 엔진이 250ms 마다 폴링하는
//! control inbox 파일에 쓴다(`control::inbox_for`). 원본의 의존성(`@grpc/grpc-js`)은
//! 이 빌드에 없다(실측) — 그래서 기본 의존성 판정은 false 이고, 리스너는 주입으로
//! 준비된 상태일 때만 열린다.

use serde_json::{json, Value};

const DEPENDENCY_NAME: &str = "@grpc/grpc-js";
const DEFAULT_HOST: &str = "127.0.0.1";
const DEFAULT_PORT: u16 = 50051;

/// 원본 `GrpcServerState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrpcServerState {
    Disabled,
    MissingDependency,
    Stopped,
    Running,
}

impl GrpcServerState {
    pub fn as_str(self) -> &'static str {
        match self {
            GrpcServerState::Disabled => "disabled",
            GrpcServerState::MissingDependency => "missing_dependency",
            GrpcServerState::Stopped => "stopped",
            GrpcServerState::Running => "running",
        }
    }
}

/// 원본 `GrpcServerStatus`.
#[derive(Debug, Clone, serde::Serialize)]
pub struct GrpcServerStatus {
    pub enabled: bool,
    pub state: &'static str,
    pub dependency: Value,
    pub host: String,
    pub port: u16,
    pub active_profile_id: String,
    pub engine: String,
    pub runtime: &'static str,
    pub message: String,
}

/// 원본 `GrpcHeadlessServerOptions` — 테스트에서 의존성 유무를 주입하기 위한 시드.
pub struct GrpcHeadlessServerOptions {
    pub dependency_available: Option<Box<dyn Fn() -> bool + Send + Sync>>,
}

/// 원본 `GrpcHeadlessServer`. `running` 은 내부 플래그일 뿐이다 (원본 그대로 —
/// 시작/중지가 실제 프로세스/소켓에 영향을 주지 않는다). 이 빌드의 리스너는
/// 아래 `serve` 뿐이고, 원본 규칙(플래그 토글)을 먼저 지킨다.
pub struct GrpcHeadlessServer {
    settings: Value,
    workspace: std::path::PathBuf,
    options: GrpcHeadlessServerOptions,
    running: bool,
    /// 실제로 연 리스너를 멈추는 장치 — `stop()` 이 플래그를 올리고 accept 를 깨운다(U-5).
    listener_stop: Option<(std::sync::Arc<std::sync::atomic::AtomicBool>, std::net::SocketAddr)>,
}

/// Q-08: `stop()` 없이 버려져도 accept 스레드와 바인딩된 포트가 남지 않게 한다.
impl Drop for GrpcHeadlessServer {
    fn drop(&mut self) {
        if let Some((flag, addr)) = self.listener_stop.take() {
            flag.store(true, std::sync::atomic::Ordering::SeqCst);
            let _ = std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(500));
        }
    }
}

impl GrpcHeadlessServer {
    pub fn new(settings: &Value, workspace: &std::path::Path) -> Self {
        GrpcHeadlessServer {
            settings: settings.clone(),
            workspace: workspace.to_path_buf(),
            options: GrpcHeadlessServerOptions { dependency_available: None },
            running: false,
            listener_stop: None,
        }
    }

    pub fn with_options(settings: &Value, workspace: &std::path::Path, options: GrpcHeadlessServerOptions) -> Self {
        let mut s = Self::new(settings, workspace);
        s.options = options;
        s
    }

    /// 원본 `status()`.
    pub fn status(&self) -> GrpcServerStatus {
        let grpc = self.settings.get("optional").and_then(|o| o.get("grpc"));
        let enabled = grpc.and_then(|g| g.get("enabled")).and_then(|v| v.as_bool()).unwrap_or(false);
        let dependency_available = self.dependency_available();
        let state = if !enabled {
            GrpcServerState::Disabled
        } else if !dependency_available {
            GrpcServerState::MissingDependency
        } else if self.running {
            GrpcServerState::Running
        } else {
            GrpcServerState::Stopped
        };
        GrpcServerStatus {
            enabled,
            state: state.as_str(),
            dependency: json!({ "name": DEPENDENCY_NAME, "available": dependency_available }),
            host: grpc
                .and_then(|g| g.get("host"))
                .and_then(|v| v.as_str())
                .unwrap_or(DEFAULT_HOST)
                .to_string(),
            port: grpc
                .and_then(|g| g.get("port"))
                .and_then(|v| v.as_u64())
                // Q-08: 범위를 넘는 포트(70000 등)를 `as u16` 으로 조용히 접어 엉뚱한 포트(4464)에 열지 않는다 — 기본 포트로.
                .and_then(|p| u16::try_from(p).ok())
                .unwrap_or(DEFAULT_PORT),
            active_profile_id: self
                .settings
                .get("activeProfileId")
                .and_then(|v| v.as_str())
                .unwrap_or("default-openai-compatible")
                .to_string(),
            engine: self
                .settings
                .get("engine")
                .and_then(|v| v.as_str())
                .unwrap_or("openai-compat")
                .to_string(),
            runtime: "ConversationRuntime",
            message: message_for(state).to_string(),
        }
    }

    /// 원본 `start()` — stopped 일 때만 토글, 그 외 상태에서는 안전한 no-op.
    /// 이 빌드의 추가: 토글이 실제로 일어나는 경우에만 리스너를 연다.
    pub fn start(&mut self) -> GrpcServerStatus {
        let status = self.status();
        if status.state == GrpcServerState::Stopped.as_str() {
            match self.serve(&status.host, status.port) {
                Ok(port) => {
                    self.running = true;
                    // 원본은 status 가 인메모리 플래그 기준 — 이 빌드는 실제로 연 포트를 답한다.
                    let mut s = self.status();
                    s.port = port;
                    return s;
                }
                Err(_) => return status,
            }
        }
        status
    }

    /// 원본 `stop()` — 무조건 running=false.
    pub fn stop(&mut self) -> GrpcServerStatus {
        self.running = false;
        // U-5: 플래그만 내리면 accept 스레드와 포트가 그대로 남아 같은 포트로 다시 시작할 수 없었다.
        if let Some((flag, addr)) = self.listener_stop.take() {
            flag.store(true, std::sync::atomic::Ordering::SeqCst);
            // 막힌 accept 를 깨운다 — 이 연결은 스레드가 플래그를 보고 바로 버린다.
            let _ = std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(500));
        }
        self.status()
    }

    fn dependency_available(&self) -> bool {
        match &self.options.dependency_available {
            Some(f) => f(),
            // 원본은 require.resolve — 이 빌드에는 그 패키지 경로가 없다(실측 false).
            None => false,
        }
    }

    /// 이 빌드의 추가 (사용자 결정): host:port 실제 바인딩 + 한 줄 JSON 요청 →
    /// control inbox 파일로 엔진에 전달 (엔진이 폴링한다). 스레드당 1 커넥션,
    /// accept 루프는 백그라운드 스레드.
    fn serve(&mut self, host: &str, port: u16) -> Result<u16, String> {
        let addr = format!("{host}:{port}");
        let listener = std::net::TcpListener::bind(&addr).map_err(|e| format!("bind {addr}: {e}"))?;
        let local = listener.local_addr().map_err(|e| e.to_string())?;
        let port = local.port();
        let stop_flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        // 와일드카드 주소(0.0.0.0)로 열렸으면 깨우는 연결은 loopback 으로 보낸다.
        let wake_addr = if local.ip().is_unspecified() {
            std::net::SocketAddr::new(std::net::Ipv4Addr::LOCALHOST.into(), port)
        } else {
            local
        };
        self.listener_stop = Some((stop_flag.clone(), wake_addr));
        // 엔진이 폴링하는 inbox — 워크스페이스 루트의 control.json 기준 (house 규칙).
        let inbox = crate::control::inbox_for(&self.workspace.join("control.json"));
        let active = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                if stop_flag.load(std::sync::atomic::Ordering::SeqCst) {
                    break; // listener 가 여기서 닫혀 포트가 풀린다.
                }
                let Ok(stream) = stream else { continue };
                // V-01: 한 연결이 accept 루프(와 stop() 의 깨우기)를 붙잡지 못하게 연결마다 스레드로 떼고, 동시 수를 제한한다.
                if active.fetch_add(1, std::sync::atomic::Ordering::SeqCst) >= GRPC_MAX_CONNECTIONS {
                    active.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                    continue; // 초과 연결은 바로 닫는다.
                }
                let (inbox, active) = (inbox.clone(), active.clone());
                std::thread::spawn(move || {
                    handle_connection(stream, &inbox);
                    active.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                });
            }
        });
        Ok(port)
    }
}

/// V-01: 연결당 읽기·쓰기 제한 시간과 요청 한 줄의 최대 크기, 동시 연결 수.
const GRPC_IO_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
const GRPC_MAX_LINE_BYTES: u64 = 64 * 1024;
const GRPC_MAX_CONNECTIONS: usize = 32;

/// 한 줄 JSON 요청을 읽어 inbox 파일로 넘기고 한 줄로 답한다. 개행 없이 멈춘 연결은 시간 제한으로 끝난다.
fn handle_connection(mut stream: std::net::TcpStream, inbox: &std::path::Path) {
    use std::io::{BufRead, BufReader, Read, Write};
    let _ = stream.set_read_timeout(Some(GRPC_IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(GRPC_IO_TIMEOUT));
    let mut line = String::new();
    let read = match stream.try_clone() {
        Ok(clone) => BufReader::new(clone.take(GRPC_MAX_LINE_BYTES)).read_line(&mut line),
        Err(_) => return,
    };
    if read.is_err() || line.trim().is_empty() {
        return;
    }
    let Ok(req) = serde_json::from_str::<Value>(&line) else { return };
    let Some(prompt) = req.get("prompt").and_then(|p| p.as_str()) else { return };
    let path = inbox.join(format!("connect-grpc-{}.json", uuid::Uuid::new_v4()));
    // 원본 inbox 형식 (control.rs 상단): { "prompts": [ { "text", "mode" } ] }.
    let payload = json!({ "prompts": [{ "text": prompt, "mode": "queue", "source": "grpc" }] });
    // Q-08: 엔진이 폴링하는 폴더에 반쪽 JSON 이 보이지 않게 원자적으로 쓴다.
    let ok = crate::storage::atomic_write(&path, payload.to_string().as_bytes()).is_ok();
    let resp = if ok { json!({ "ok": true, "path": path.to_string_lossy() }) } else { json!({ "ok": false }) };
    let _ = stream.write_all(format!("{}\n", resp).as_bytes());
    let _ = stream.flush();
}

/// 원본 `grpcStatus(settings)` 편의 함수.
pub fn grpc_status(settings: &Value) -> GrpcServerStatus {
    GrpcHeadlessServer::new(settings, std::path::Path::new(".")).status()
}

/// 원본 `messageFor`.
fn message_for(state: GrpcServerState) -> &'static str {
    match state {
        GrpcServerState::Disabled => "gRPC headless server is disabled.",
        GrpcServerState::MissingDependency => "gRPC headless server is enabled but optional dependency @grpc/grpc-js is not installed.",
        GrpcServerState::Running => "gRPC headless server is running.",
        GrpcServerState::Stopped => "gRPC headless server is enabled and ready to start.",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(enabled: bool, port: u16) -> Value {
        json!({ "optional": { "grpc": { "enabled": enabled, "port": port } } })
    }

    #[test]
    fn state_machine_matches_original_rules() {
        let ws = std::path::Path::new(".");
        // 꺼짐 → disabled (의존성 주입과 무관하게 첫 관문).
        let s = GrpcHeadlessServer::with_options(&settings(false, 0), ws, ready());
        assert_eq!(s.status().state, "disabled");
        assert_eq!(s.status().message, "gRPC headless server is disabled.");
        // 켜짐 + 의존성 없음 → missing_dependency (기본 판정 = 이 빌드의 실측 false).
        let s = GrpcHeadlessServer::new(&settings(true, 0), ws);
        assert_eq!(s.status().state, "missing_dependency");
        assert_eq!(s.status().dependency["available"], json!(false));
        // 켜짐 + 의존성 있음 → stopped/running 플래그 기준.
        let mut s = GrpcHeadlessServer::with_options(&settings(true, 0), ws, ready());
        assert_eq!(s.status().state, "stopped");
        // start: stopped 일 때만 토글 (이 빌드는 실제로 포트를 연다 — 사용자 결정).
        let st = s.start();
        assert_eq!(st.state, "running");
        assert!(st.port != 0, "실제 바인드 포트");
        // 그 외 상태의 start 는 안전한 no-op — 상태 재계산일 뿐이고, 재계산된 포트는
        // 원본 규칙대로 설정값이다 (실제 바인드 포트는 첫 start 가 답한 st.port).
        let st2 = s.start();
        assert_eq!(st2.state, "running");
        assert_eq!(st2.port, 0);
        // stop 은 무조건 false.
        assert_eq!(s.stop().state, "stopped");
        // U-5: stop 뒤에는 리스너가 닫혀 같은 포트로 다시 열 수 있다(스레드·포트 누수 없음).
        let bound = st.port;
        let mut reopened = false;
        for _ in 0..50 {
            if std::net::TcpListener::bind(("127.0.0.1", bound)).is_ok() {
                reopened = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(reopened, "stop 뒤에도 포트가 점유되어 있다");
    }

    #[test]
    fn status_shape_defaults() {
        let s = grpc_status(&json!({ "optional": { "grpc": { "enabled": true } } }));
        assert_eq!(s.host, "127.0.0.1");
        assert_eq!(s.port, 50051);
        assert_eq!(s.runtime, "ConversationRuntime");
        assert_eq!(s.dependency["name"], "@grpc/grpc-js");
        // 주입 없는 기본 판정 = 이 빌드의 실측 (@grpc/grpc-js 없음) → 원본 messageFor 그대로.
        assert_eq!(s.state, "missing_dependency");
        assert_eq!(s.message, "gRPC headless server is enabled but optional dependency @grpc/grpc-js is not installed.");
        // 의존성이 주입됐을 때의 답 (ready → stop/running 플래그 기준).
        let s2 = GrpcHeadlessServer::with_options(&json!({ "optional": { "grpc": { "enabled": true } } }), std::path::Path::new("."), GrpcHeadlessServerOptions { dependency_available: Some(Box::new(|| true)) });
        let s2 = s2.status();
        assert_eq!(s2.state, "stopped");
        assert_eq!(s2.message, "gRPC headless server is enabled and ready to start.");
    }

    /// 요청 → control inbox 파일로 엔진 전달 (house 경로) 실측: 실제 커넥션으로 한 줄 보내고 응답을 받는다.
    #[test]
    fn listener_delivers_request_to_engine_inbox() {
        let ws = std::env::temp_dir().join(format!("connect-grpc-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&ws).unwrap();
        let mut s = GrpcHeadlessServer::with_options(&settings(true, 0), &ws, ready());
        let st = s.start();
        assert_eq!(st.state, "running");
        use std::io::{BufRead, BufReader, Write};
        let mut c = std::net::TcpStream::connect(format!("127.0.0.1:{}", st.port)).unwrap();
        c.write_all("{\"prompt\":\"gRPC 로 들어온 프롬프트\"}\n".as_bytes()).unwrap();
        c.flush().unwrap();
        c.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
        let resp: Value = serde_json::from_str(&BufReader::new(&c).lines().next().unwrap().unwrap()).unwrap();
        assert_eq!(resp["ok"], json!(true));
        // 전달先은 워크스페이스 루트의 control.inbox (엔진이 폴링하는 자리).
        let landed = std::fs::read_dir(ws.join("control.inbox")).unwrap().filter_map(|e| e.ok()).map(|e| e.path()).find(|p| p.to_string_lossy() == resp["path"].as_str().unwrap());
        let landed = landed.expect("inbox 파일이 생성됐아야 함");
        let payload: Value = serde_json::from_str(&std::fs::read_to_string(&landed).unwrap()).unwrap();
        // 원본 inbox 형식으로 엔진에 전달된다.
        assert_eq!(payload["prompts"][0]["text"], "gRPC 로 들어온 프롬프트");
        s.stop();
        let _ = std::fs::remove_dir_all(&ws);
    }

    /// V-01: 개행 없이 멈춘 연결이 있어도 stop() 이 바로 끝나고 포트가 풀리며, 64KiB 를 넘는 한 줄은 거절된다.
    #[test]
    fn a_stalled_client_does_not_block_stop_and_oversized_lines_are_refused() {
        let ws = std::env::temp_dir().join(format!("connect-grpc-stall-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&ws).unwrap();
        let mut s = GrpcHeadlessServer::with_options(&settings(true, 0), &ws, ready());
        let st = s.start();
        use std::io::Write;
        let mut stalled = std::net::TcpStream::connect(format!("127.0.0.1:{}", st.port)).unwrap();
        stalled.write_all(b"{\"prompt\":\"no newline").unwrap();
        // 큰 줄: 상한을 넘으면 요청이 되지 않아 inbox 파일이 생기지 않는다.
        let mut big = std::net::TcpStream::connect(format!("127.0.0.1:{}", st.port)).unwrap();
        let huge = format!("{{\"prompt\":\"{}\"}}\n", "x".repeat(70 * 1024));
        let _ = big.write_all(huge.as_bytes());
        let started = std::time::Instant::now();
        s.stop();
        assert!(started.elapsed() < std::time::Duration::from_secs(2), "stop() must not wait for a stalled client");
        let mut reopened = false;
        for _ in 0..50 {
            if std::net::TcpListener::bind(("127.0.0.1", st.port)).is_ok() {
                reopened = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(reopened, "the port must be released while a client is stalled");
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(!ws.join("control.inbox").exists(), "an oversized line must not reach the inbox");
        drop(stalled);
        let _ = std::fs::remove_dir_all(&ws);
    }

    fn ready() -> GrpcHeadlessServerOptions {
        GrpcHeadlessServerOptions { dependency_available: Some(Box::new(|| true)) }
    }

    /// Q-08 — 범위 밖 포트는 접히지 않고 기본 포트가 되며, `stop()` 없이 버려도 포트가 풀린다.
    #[test]
    fn q08_out_of_range_port_falls_back_and_drop_releases_the_listener() {
        let st = GrpcHeadlessServer::new(&json!({ "optional": { "grpc": { "enabled": true, "port": 70000 } } }), std::path::Path::new(".")).status();
        assert_eq!(st.port, DEFAULT_PORT);
        let ws = std::env::temp_dir().join(format!("connect-grpc-drop-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&ws).unwrap();
        let port = {
            let mut s = GrpcHeadlessServer::with_options(&settings(true, 0), &ws, ready());
            s.start().port
        };
        let mut reopened = false;
        for _ in 0..50 {
            if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() {
                reopened = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(reopened, "dropping the server must release its port");
        let _ = std::fs::remove_dir_all(&ws);
    }
}
