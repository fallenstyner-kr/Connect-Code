//! 실행 QA 4차(2026-12-03) — 실제 `connect-engine` 바이너리를 띄워 확인하는 CLI 수준 회귀 시험.
//!
//! 사용자 데이터에 닿지 않도록 데이터 · 로그 · 홈 폴더를 전부 임시 폴더로 돌리고, 설정은
//! `--config` 로 임시 파일을 준다. 모델 서버는 이 시험이 띄운 로컬 소켓뿐이다.

use std::io::Read;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!("connect-qa4-cli-{tag}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(root.join("ws")).unwrap();
        std::fs::create_dir_all(root.join("home")).unwrap();
        Sandbox { root }
    }

    fn ws(&self) -> PathBuf {
        self.root.join("ws")
    }

    fn config(&self, base_url: &str) -> PathBuf {
        let path = self.root.join("config.json");
        let cfg = format!(
            r#"{{"engine":"openai-compat","baseUrl":"{base_url}","model":"mock-model","mode":"auto","permissionMode":"workspaceWrite"}}"#
        );
        std::fs::write(&path, cfg).unwrap();
        path
    }

    /// 사용자 데이터 · 홈을 임시 폴더로 돌린 엔진 명령.
    fn engine(&self) -> Command {
        let home = self.root.join("home");
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_connect-engine"));
        cmd.env("CONNECT_CODE_DATA_DIR", home.join("Connect Code"))
            .env("CONNECT_CODE_LOG_DIR", home.join("logs"))
            .env("CONNECT_CLAUDE_HOME", home.join(".claude"))
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .env("APPDATA", home.join("AppData").join("Roaming"))
            .env("LOCALAPPDATA", home.join("AppData").join("Local"))
            .env_remove("CONNECT_CODE_ENGINE")
            .env_remove("CONNECT_CODE_BASE_URL")
            .env_remove("CONNECT_CODE_MODEL")
            .env_remove("CONNECT_CODE_PROFILE")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        cmd
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// 상한 안에 끝나지 않으면 죽이고 실패시킨다 — 시험이 멈추지 않게.
fn run_with_limit(mut cmd: Command, limit: Duration) -> (Output, Duration) {
    let started = Instant::now();
    let mut child = cmd.spawn().expect("spawn connect-engine");
    // 파이프가 차서 막히지 않도록 읽기를 따로 돌린다.
    let mut out_pipe = child.stdout.take().unwrap();
    let mut err_pipe = child.stderr.take().unwrap();
    let out_t = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = out_pipe.read_to_end(&mut b);
        b
    });
    let err_t = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = err_pipe.read_to_end(&mut b);
        b
    });
    let status = loop {
        if let Some(s) = child.try_wait().unwrap() {
            break s;
        }
        if started.elapsed() > limit {
            let _ = child.kill();
            let _ = child.wait();
            panic!("connect-engine did not finish within {limit:?}");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let elapsed = started.elapsed();
    let output = Output {
        status,
        stdout: out_t.join().unwrap(),
        stderr: err_t.join().unwrap(),
    };
    (output, elapsed)
}

fn listener() -> (TcpListener, String) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://127.0.0.1:{}/v1", l.local_addr().unwrap().port());
    (l, url)
}

/// 이 리스너에 연결이 한 번이라도 들어왔는가(비차단으로 확인).
fn was_contacted(l: &TcpListener) -> bool {
    l.set_nonblocking(true).unwrap();
    l.accept().is_ok()
}

fn path_arg(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// RC-6: `--interactive-control` 에 `--queue-control-file` 이 없으면 카드에서 5분 멈추는 대신
/// 모델을 부르기 전에 exit 2 로 거절한다.
#[test]
fn rc6_interactive_control_without_a_control_file_exits_2_before_any_request() {
    let sb = Sandbox::new("rc6");
    let (l, url) = listener();
    let mut cmd = sb.engine();
    cmd.args(["run", "hello", "--output-format", "json", "--interactive-control"])
        .args(["--cwd", &path_arg(&sb.ws()), "--config", &path_arg(&sb.config(&url))])
        .args(["--session", &path_arg(&sb.root.join("session.json"))]);
    let (out, elapsed) = run_with_limit(cmd, Duration::from_secs(30));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "stderr: {stderr}");
    assert!(stderr.contains("--queue-control-file"), "stderr: {stderr}");
    assert!(elapsed < Duration::from_secs(15), "took {elapsed:?}");
    assert!(!was_contacted(&l), "the model server must not be contacted");
}

/// RC-11: `--session` 이 폴더면 답을 받은 뒤 저장에서 죽는 대신, 보내기 전에 exit 2.
#[test]
fn rc11_session_path_that_is_a_folder_exits_2_before_any_request() {
    let sb = Sandbox::new("rc11");
    let (l, url) = listener();
    let session_dir = sb.root.join("session-is-a-folder");
    std::fs::create_dir_all(&session_dir).unwrap();
    let mut cmd = sb.engine();
    cmd.args(["run", "hello", "--output-format", "json"])
        .args(["--cwd", &path_arg(&sb.ws()), "--config", &path_arg(&sb.config(&url))])
        .args(["--session", &path_arg(&session_dir)]);
    let (out, elapsed) = run_with_limit(cmd, Duration::from_secs(30));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "stderr: {stderr}");
    assert!(stderr.contains("--session"), "stderr: {stderr}");
    assert!(elapsed < Duration::from_secs(15), "took {elapsed:?}");
    assert!(!was_contacted(&l), "no model call may happen before the path check");
}

/// RC-12: 연결은 받고 답하지 않는 서버 — `models` 가 120초가 아니라 메타데이터 상한(20초)
/// 근처에서 exit 1 로 끝나고, 오류는 시간 초과라고 말한다.
#[test]
fn rc12_models_against_a_silent_server_ends_in_about_20s_and_says_timed_out() {
    let sb = Sandbox::new("rc12");
    let (l, url) = listener();
    // 연결을 받아 쥐고만 있는다(아무것도 보내지 않음).
    let holder = std::thread::spawn(move || {
        let mut held = Vec::new();
        let until = Instant::now() + Duration::from_secs(60);
        l.set_nonblocking(true).unwrap();
        while Instant::now() < until {
            if let Ok((s, _)) = l.accept() {
                held.push(s);
            }
            std::thread::sleep(Duration::from_millis(20));
            if held.len() >= 4 {
                break;
            }
        }
        std::thread::sleep(Duration::from_secs(40));
        drop(held);
    });
    let mut cmd = sb.engine();
    cmd.args(["models", "--config", &path_arg(&sb.config(&url))]);
    let (out, elapsed) = run_with_limit(cmd, Duration::from_secs(90));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "stderr: {stderr}");
    assert!(elapsed < Duration::from_secs(40), "took {elapsed:?} (was ~120s before RC-12)");
    assert!(stderr.contains("timed out"), "stderr: {stderr}");
    drop(holder);
}
