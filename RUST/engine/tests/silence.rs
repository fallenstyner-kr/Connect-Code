//! plan/09 Phase 0·1 — 무언정지 안전망: 모델이 늦게 답할 때 화면에 "기다리는 중" 안내가 나가는가.
//!
//! 실제 `connect-engine` 바이너리를 임시 폴더 안에서 띄우고, 이 시험이 연 로컬 소켓을 모델 서버로 쓴다.
//! 사용자 데이터 · 홈 · 로그는 전부 임시 폴더로 돌린다.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!("connect-silence-{tag}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(root.join("ws")).unwrap();
        std::fs::create_dir_all(root.join("home")).unwrap();
        Sandbox { root }
    }

    fn config(&self, base_url: &str, extra_ui: &str) -> PathBuf {
        let path = self.root.join("config.json");
        let cfg = format!(
            r#"{{"engine":"openai-compat","baseUrl":"{base_url}","model":"mock-model","mode":"auto","permissionMode":"workspaceWrite","ui":{{{extra_ui}}}}}"#
        );
        std::fs::write(&path, cfg).unwrap();
        path
    }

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

fn run_with_limit(mut cmd: Command, limit: Duration) -> Output {
    let started = Instant::now();
    let mut child = cmd.spawn().expect("spawn connect-engine");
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
    Output { status, stdout: out_t.join().unwrap(), stderr: err_t.join().unwrap() }
}

/// 요청 한 개를 끝까지 읽는다 (머리글 + Content-Length 만큼의 본문). 요청 전체 글을 돌려준다.
fn read_request(stream: &mut TcpStream) -> String {
    stream.set_read_timeout(Some(Duration::from_secs(10))).ok();
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let n = match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buf[..pos]).to_lowercase();
            let len = head
                .lines()
                .find_map(|l| l.strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap_or(0)))
                .unwrap_or(0);
            if buf.len() >= pos + 4 + len {
                break;
            }
        }
    }
    String::from_utf8_lossy(&buf).into_owned()
}

/// 요청 줄(`POST /v1/... HTTP/1.1`).
fn request_line(request: &str) -> &str {
    request.lines().next().unwrap_or("")
}

/// `/models` 에는 바로, `/chat/completions` 에는 `delay` 뒤에 한 줄 답을 SSE 로 준다.
fn spawn_slow_model(delay: Duration) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://127.0.0.1:{}/v1", listener.local_addr().unwrap().port());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            std::thread::spawn(move || {
                let request = read_request(&mut stream);
                if request_line(&request).contains("/models") {
                    let body = r#"{"data":[{"id":"mock-model"}]}"#;
                    let _ = write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    return;
                }
                std::thread::sleep(delay);
                let sse = concat!(
                    "data: {\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"done\"},\"finish_reason\":null}]}\n\n",
                    "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                    "data: [DONE]\n\n",
                );
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{sse}"
                );
                let _ = stream.flush();
            });
        }
    });
    url
}

/// 첫 요청에는 `bash` 도구 호출을, 그 다음 요청에는 최종 글을 주는 모델 — 도구 실행 대기 안내 시험용.
fn spawn_tool_then_answer_model(shell_command: &str) -> String {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://127.0.0.1:{}/v1", listener.local_addr().unwrap().port());
    let calls = Arc::new(AtomicUsize::new(0));
    let args = serde_json::json!({ "command": shell_command }).to_string();
    let tool_sse = format!(
        "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
        serde_json::json!({ "choices": [{ "index": 0, "delta": { "role": "assistant", "tool_calls": [
            { "index": 0, "id": "call_1", "type": "function", "function": { "name": "bash", "arguments": args } }
        ] }, "finish_reason": null }] }),
        serde_json::json!({ "choices": [{ "index": 0, "delta": {}, "finish_reason": "tool_calls" }] }),
    );
    let text_sse = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"all done\"},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n",
    )
    .to_string();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let (calls, tool_sse, text_sse) = (calls.clone(), tool_sse.clone(), text_sse.clone());
            std::thread::spawn(move || {
                let request = read_request(&mut stream);
                if request_line(&request).contains("/models") {
                    let body = r#"{"data":[{"id":"mock-model"}]}"#;
                    let _ = write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    return;
                }
                // 도구 결과가 아직 없는 도구 포함 요청에만 도구 호출을 준다 (그 밖의 요청은 최종 글).
                let wants_tool = request.contains("\"tools\"") && !request.contains("\"role\":\"tool\"");
                let body = if wants_tool && calls.fetch_add(1, Ordering::SeqCst) == 0 { tool_sse } else { text_sse };
                let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{body}");
                let _ = stream.flush();
            });
        }
    });
    url
}

/// 셸 명령이 3초 걸려도 — 도구 실행 중 "실행하는 중" 카드가 나가고, 끝나면 닫히며, 결과는 그대로 모델에 간다.
#[test]
fn a_slow_shell_command_shows_a_tool_waiting_card_and_the_run_still_finishes() {
    let sb = Sandbox::new("tool");
    let url = spawn_tool_then_answer_model("sleep 3");
    let (stdout, stderr, code) = run_prompt(&sb, &url, r#""waitHeartbeatIntervalMs":500"#);
    assert_eq!(code, Some(0), "stderr: {stderr}\nstdout: {stdout}");
    let waits: Vec<&str> = stdout.lines().filter(|l| l.contains("\"tool-wait\"")).collect();
    assert!(waits.iter().any(|l| l.contains("\"running\"")), "no running tool-wait card; stdout: {stdout}");
    assert!(waits.last().is_some_and(|l| l.contains("\"done\"")), "tool-wait card must be closed last; waits: {waits:?}");
    assert!(stdout.contains("all done"), "the final answer must still arrive; stdout: {stdout}");
    assert_display_only(&sb);
}

/// 첫 요청은 글 중간에서 `length` 로 잘리고, 두 번째 요청은 끊긴 줄을 처음부터 다시 쓰는 모델 (plan/09 E-4).
fn spawn_truncating_model(first: &'static str, second: &'static str) -> String {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://127.0.0.1:{}/v1", listener.local_addr().unwrap().port());
    let calls = Arc::new(AtomicUsize::new(0));
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let calls = calls.clone();
            std::thread::spawn(move || {
                let request = read_request(&mut stream);
                if request_line(&request).contains("/models") {
                    let body = r#"{"data":[{"id":"mock-model"}]}"#;
                    let _ = write!(
                        stream,
                        "HTTP/1.1 200 OK
Content-Type: application/json
Content-Length: {}
Connection: close

{body}",
                        body.len()
                    );
                    return;
                }
                // 도구 목록이 실린 본 요청만 센다 (제목 · 분류 같은 부수 요청은 둘째 글을 받는다).
                let main_turn = request.contains("\"tools\"") && calls.fetch_add(1, Ordering::SeqCst) == 0;
                let (text, finish) = if main_turn { (first, "length") } else { (second, "stop") };
                let sse = format!(
                    "data: {}

data: {}

data: [DONE]

",
                    serde_json::json!({ "choices": [{ "index": 0, "delta": { "role": "assistant", "content": text }, "finish_reason": null }] }),
                    serde_json::json!({ "choices": [{ "index": 0, "delta": {}, "finish_reason": finish }] }),
                );
                let _ = write!(stream, "HTTP/1.1 200 OK
Content-Type: text/event-stream
Connection: close

{sse}");
                let _ = stream.flush();
            });
        }
    });
    url
}

/// 이어 쓰기가 끊긴 줄을 다시 써도, 실시간으로 나간 글의 합이 최종 답과 같다 — 끊긴 줄이 두 번 보이지 않는다.
#[test]
fn a_continuation_that_rewrites_the_cut_line_streams_no_duplicate() {
    let sb = Sandbox::new("cont");
    let url = spawn_truncating_model(
        "The quick brown fox jumps over the lazy dog and keeps running far aw",
        "keeps running far away into the deep forest.",
    );
    let (stdout, stderr, code) = run_prompt(&sb, &url, "");
    assert_eq!(code, Some(0), "stderr: {stderr}
stdout: {stdout}");
    let mut streamed = String::new();
    let mut final_answer = String::new();
    for line in stdout.lines() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else { continue };
        match v["type"].as_str() {
            Some("streamChunk") => streamed.push_str(v["value"].as_str().unwrap_or("")),
            Some("finalAnswer") => final_answer = v["value"].as_str().unwrap_or("").to_string(),
            _ => {}
        }
    }
    assert_eq!(
        final_answer,
        "The quick brown fox jumps over the lazy dog and keeps running far away into the deep forest."
    );
    assert_eq!(streamed, final_answer, "the live stream must not repeat the cut line");
}

fn path_arg(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

fn run_prompt(sb: &Sandbox, url: &str, extra_ui: &str) -> (String, String, Option<i32>) {
    let mut cmd = sb.engine();
    cmd.args(["run", "hello", "--output-format", "json"])
        .args(["--cwd", &path_arg(&sb.root.join("ws")), "--config", &path_arg(&sb.config(url, extra_ui))])
        .args(["--session", &path_arg(&sb.root.join("session.json"))]);
    let out = run_with_limit(cmd, Duration::from_secs(60));
    (
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
        out.status.code(),
    )
}

/// 모델이 3초 늦게 답해도 — 0.5초 간격 설정에서 "기다리는 중" 카드가 나가고, 답이 오면 닫힌다.
#[test]
fn a_slow_model_shows_a_waiting_card_and_closes_it_when_the_answer_arrives() {
    let sb = Sandbox::new("slow");
    let url = spawn_slow_model(Duration::from_secs(3));
    let (stdout, stderr, code) = run_prompt(&sb, &url, r#""waitHeartbeatIntervalMs":500"#);
    assert_eq!(code, Some(0), "stderr: {stderr}\nstdout: {stdout}");
    let waits: Vec<&str> = stdout.lines().filter(|l| l.contains("\"model-wait\"")).collect();
    assert!(waits.iter().any(|l| l.contains("\"running\"")), "no running wait card; stdout: {stdout}");
    assert!(waits.last().is_some_and(|l| l.contains("\"done\"")), "wait card must be closed last; waits: {waits:?}");
    assert!(stdout.contains("done"), "the model answer must still arrive; stdout: {stdout}");
    assert_display_only(&sb);
}

/// 대기 안내는 표시 전용이다 — 세션 파일(대화 기록)에는 들어가지 않는다.
fn assert_display_only(sb: &Sandbox) {
    let session = std::fs::read_to_string(sb.root.join("session.json")).unwrap_or_default();
    assert!(!session.is_empty(), "the session file must exist after a run");
    assert!(
        !session.contains("model-wait") && !session.contains("tool-wait"),
        "the waiting card leaked into the saved session: {session}"
    );
}

/// `ui.waitHeartbeat=false` 면 안내는 나가지 않고 결과는 같다.
#[test]
fn the_waiting_card_can_be_turned_off() {
    let sb = Sandbox::new("off");
    let url = spawn_slow_model(Duration::from_secs(2));
    let (stdout, stderr, code) = run_prompt(&sb, &url, r#""waitHeartbeat":false,"waitHeartbeatIntervalMs":500"#);
    assert_eq!(code, Some(0), "stderr: {stderr}\nstdout: {stdout}");
    assert!(!stdout.contains("model-wait"), "heartbeat must stay silent when off; stdout: {stdout}");
    assert!(stdout.contains("done"), "stdout: {stdout}");
}

/// 즉답(대기 없음)에는 카드가 나가지 않는다 — 모든 턴에 안내가 뜨는 소음을 막는다.
#[test]
fn a_fast_model_never_shows_a_waiting_card() {
    let sb = Sandbox::new("fast");
    let url = spawn_slow_model(Duration::from_millis(50));
    let (stdout, stderr, code) = run_prompt(&sb, &url, r#""waitHeartbeatIntervalMs":2000"#);
    assert_eq!(code, Some(0), "stderr: {stderr}\nstdout: {stdout}");
    assert!(!stdout.contains("model-wait"), "stdout: {stdout}");
}
