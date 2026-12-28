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

/// 전체점검 QA(2026-12-04, crash-hunt): 미짝 UTF-16 서로게이트(`0xD800`, 유효한 `OsString` 이지만
/// 유효한 UTF-8 `String` 은 아니다)가 들어간 인자를 주면, 예전엔 `main.rs` 의
/// `std::env::args().skip(1).collect::<Vec<String>>()` 가 `.into_string().unwrap()` 에서
/// panic(exit 101) 했다. `args_os()` + 손실 허용 변환(`cli_args_lossy`)으로 바꾼 뒤에는
/// panic 하지 않고(exit != 101), 대체 문자(U+FFFD)를 포함한 값으로 평소 파싱 경로를 탄다.
#[cfg(windows)]
#[test]
fn crash_hunt_a_lone_utf16_surrogate_argument_does_not_panic() {
    use std::os::windows::ffi::OsStringExt;

    let sb = Sandbox::new("surrogate");
    let (l, url) = listener();
    // 미짝 상위 서로게이트 하나짜리 인자 — Windows 커맨드라인은 UTF-16 그대로라 이런 값도
    // 실제로 전달될 수 있다(`OsString` 은 받아들이지만 `String::from`/`into_string` 은 거부).
    let bad_prompt = std::ffi::OsString::from_wide(&[0xD800]);
    // RC-11 과 같은 "`--session` 이 폴더면 요청 전에 exit 2" 경로를 같이 써서, 모델 서버에
    // 전혀 닿지 않고 인자 파싱 단계만으로 빠르게 끝나는지(= panic 없이) 확인한다.
    let session_dir = sb.root.join("session-is-a-folder");
    std::fs::create_dir_all(&session_dir).unwrap();
    let mut cmd = sb.engine();
    cmd.arg("run")
        .arg(&bad_prompt)
        .args(["--output-format", "json"])
        .args(["--cwd", &path_arg(&sb.ws()), "--config", &path_arg(&sb.config(&url))])
        .args(["--session", &path_arg(&session_dir)]);
    let (out, elapsed) = run_with_limit(cmd, Duration::from_secs(30));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_ne!(out.status.code(), Some(101), "must not panic on invalid-Unicode argv: stderr: {stderr}");
    assert_eq!(out.status.code(), Some(2), "stderr: {stderr}");
    assert!(elapsed < Duration::from_secs(15), "took {elapsed:?}");
    assert!(!was_contacted(&l), "the model server must not be contacted");
}

/// 17차 QA(2026-12-04, BUG-1): 대화창에서 `/rename <제목>` 을 치면 세션 파일은 즉시 바뀌지만,
/// 전엔 `progress` 결과 카드 안에만 새 제목이 실려 웹뷰 머리글(`#chatTitle`, `sessionTitle` 타입
/// 메시지만 본다)이 그 턴에서는 갱신되지 않았다. 지금은 `/rename` 성공 시 `sessionTitle` 이벤트도
/// 따로 낸다 — 모델을 부르지 않고도(이 시험은 모델 서버에 전혀 닿지 않는다) 그 줄이 보여야 한다.
#[test]
fn bug1_rename_slash_command_also_emits_a_session_title_event() {
    let sb = Sandbox::new("bug1-rename");
    let (l, url) = listener();
    let session_path = sb.root.join("session.json");

    // `/rename` 은 "활성 대화"가 있어야 한다 — 빈 세션 파일엔 아직 없으므로, 모델을 부르지
    // 않는 슬래시 명령(`/storage status`)을 먼저 한 번 실행해 활성 대화를 만든다(기존
    // `slash_storage_writes_paired_user_assistant_and_rename_honors_custom_session` 과 같은 순서).
    let mut seed = sb.engine();
    seed.args(["run", "/storage status", "--output-format", "json"])
        .args(["--cwd", &path_arg(&sb.ws()), "--config", &path_arg(&sb.config(&url))])
        .args(["--session", &path_arg(&session_path)]);
    let (seed_out, _) = run_with_limit(seed, Duration::from_secs(30));
    assert_eq!(seed_out.status.code(), Some(0), "seed stderr: {}", String::from_utf8_lossy(&seed_out.stderr));

    let mut cmd = sb.engine();
    cmd.args(["run", "/rename QA17-BUG1-Title", "--output-format", "json"])
        .args(["--cwd", &path_arg(&sb.ws()), "--config", &path_arg(&sb.config(&url))])
        .args(["--session", &path_arg(&session_path)]);
    let (out, elapsed) = run_with_limit(cmd, Duration::from_secs(30));
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "stdout: {stdout}\nstderr: {stderr}");
    assert!(elapsed < Duration::from_secs(15), "took {elapsed:?}");
    assert!(!was_contacted(&l), "a pure /rename must never contact the model server");
    let has_session_title_event = stdout.lines().any(|line| {
        serde_json::from_str::<serde_json::Value>(line)
            .ok()
            .filter(|v| v["type"] == "sessionTitle" && v["title"] == "QA17-BUG1-Title")
            .is_some()
    });
    assert!(has_session_title_event, "no sessionTitle event with the new title in stdout:\n{stdout}");
}

/// 26차 QA(2026-12-06, UX-02): `language: "ko"` 설정을 두고도 빈 프롬프트 조기 종료 메시지가
/// 영어로 나왔다 — `i18n::set_ui_language`가 아직 안 걸린 시점(`agent::run_command` 진입 전)에
/// 그 메시지가 나갔기 때문. 실제 바이너리로 재현: 설정을 먼저 읽어 언어를 고정한 뒤에 조기
/// 종료 메시지를 내도록 고쳤다.
#[test]
fn ux02_empty_prompt_message_honors_configured_korean_language() {
    let sb = Sandbox::new("ux02");
    let (l, url) = listener();
    let config_path = sb.root.join("config.json");
    std::fs::write(
        &config_path,
        format!(
            r#"{{"engine":"openai-compat","baseUrl":"{url}","model":"mock-model","mode":"auto","permissionMode":"workspaceWrite","language":"ko"}}"#
        ),
    )
    .unwrap();
    let mut cmd = sb.engine();
    cmd.args(["run", "", "--output-format", "json"])
        .args(["--cwd", &path_arg(&sb.ws()), "--config", &path_arg(&config_path)]);
    let (out, elapsed) = run_with_limit(cmd, Duration::from_secs(30));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "stderr: {stderr}");
    assert!(stderr.contains("보낼 내용이 없습니다"), "stderr: {stderr}");
    assert!(
        !stderr.contains("no prompt to send"),
        "language:ko 설정인데 영어 원문이 그대로 나왔다: {stderr}"
    );
    assert!(elapsed < Duration::from_secs(15), "took {elapsed:?}");
    assert!(!was_contacted(&l), "empty prompt must never reach the model server");
}

/// LOOP-4: 상주 실행에서 같은 슬래시 명령을 두 번 보내면 두 번 다 결과를 보인다.
#[test]
fn a_repeated_slash_command_shows_its_result_each_time() {
    use std::io::BufRead;
    let sb = Sandbox::new("slashtwice");
    let (_l, url) = listener();
    let control = sb.root.join("control.json");
    let mut cmd = sb.engine();
    cmd.args(["run", "/hooks list", "--daemon", "--output-format", "json"])
        .args(["--cwd", &path_arg(&sb.ws()), "--config", &path_arg(&sb.config(&url))])
        .args(["--session", &path_arg(&sb.root.join("session.json"))])
        .args(["--queue-control-file", &path_arg(&control)])
        .stderr(Stdio::null());
    let mut child = cmd.spawn().expect("spawn connect-engine");
    let pipe = child.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(pipe).lines().map_while(Result::ok) {
            let _ = tx.send(line);
        }
    });
    let next_result = || {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(line) if line.contains(r#""stage":"hooks""#) => break true,
                Ok(_) => {}
                Err(_) => break false,
            }
        }
    };
    let first = next_result();
    std::fs::write(&control, r#"{"prompts":["/hooks list"]}"#).unwrap();
    let second = first && next_result();
    std::fs::write(&control, r#"{"shutdown":true}"#).unwrap();
    std::thread::sleep(Duration::from_secs(2));
    let _ = child.kill();
    let _ = child.wait();
    assert!(first && second, "first={first} second={second}");
}

/// 49차 BUG-021: 깨진 훅 파일 경고는 실행에 한 번 — `/goal` 이 스스로 이어 가는 차례마다 되풀이하지 않는다.
#[test]
fn a_broken_hook_file_is_warned_once_in_a_goal_run() {
    let sandbox = Sandbox::new("hookwarn");
    let data = sandbox.root.join("home").join("Connect Code");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("hooks.json"), "{ not json").unwrap();
    let config = sandbox.config("stub://goal");
    let mut cmd = sandbox.engine();
    cmd.args(["run", "/goal finish it", "--output-format", "json", "--cwd"])
        .arg(sandbox.ws())
        .arg("--config")
        .arg(config)
        .env("CONNECT_STUB_GOAL", r#"{"text":"still working"}"#);
    let (out, _) = run_with_limit(cmd, Duration::from_secs(120));
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.matches("still working").count() >= 2, "the goal goes on by itself: {text}");
    assert_eq!(text.lines().filter(|l| l.contains("userMessage") && l.contains("hooks.json")).count(), 1, "{text}");
}
