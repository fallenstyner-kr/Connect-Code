//! plan_skydive P2d — 데스크톱 입력 통합 시험.
//!
//! 실제 `connect-engine` 바이너리(디버그 빌드)를 임시 폴더 안에서 띄우고, 이 시험이 연 로컬 소켓을 모델 서버로 쓴다.
//! 화면·입력은 **가짜 드라이버**(`CONNECT_DESKTOP_FAKE`)가 대신한다 — 실제 마우스·키보드는 한 번도 움직이지 않는다.
//! 데이터 · 홈 · 로그는 전부 임시 폴더로 돌린다.
//!
//! 승인 카드에는 이 시험이 조종 파일로 직접 답한다. `--yes` 는 일부러 쓰지 않는다(데스크톱 입력은 `--yes` 로 건너뛰지 않는다).

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

// ───────────────────────── 샌드박스 ─────────────────────────

struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!("connect-deskctl-{tag}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(root.join("ws")).unwrap();
        std::fs::create_dir_all(root.join("home")).unwrap();
        Sandbox { root }
    }
    fn path(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn path_arg(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

// ───────────────────────── 모의 모델 서버 ─────────────────────────

/// 모델이 한 번에 내는 응답.
#[derive(Clone)]
enum Turn {
    /// 도구 호출 하나 이상(이름, 인자).
    Tools(Vec<(&'static str, Value)>),
    Text(&'static str),
}

struct Mock {
    url: String,
    /// 도구가 들어 있는 채팅 요청의 본문(JSON 글자)들 — 도착 순서.
    bodies: Arc<Mutex<Vec<String>>>,
}

fn read_request(stream: &mut TcpStream) -> String {
    stream.set_read_timeout(Some(Duration::from_secs(10))).ok();
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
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

fn sse_for(turn: &Turn) -> String {
    match turn {
        Turn::Text(text) => format!(
            "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
            json!({ "choices": [{ "index": 0, "delta": { "role": "assistant", "content": text }, "finish_reason": null }] }),
            json!({ "choices": [{ "index": 0, "delta": {}, "finish_reason": "stop" }] }),
        ),
        Turn::Tools(calls) => {
            let tool_calls: Vec<Value> = calls
                .iter()
                .enumerate()
                .map(|(i, (name, args))| {
                    json!({ "index": i, "id": format!("call_{i}"), "type": "function",
                            "function": { "name": name, "arguments": args.to_string() } })
                })
                .collect();
            format!(
                "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
                json!({ "choices": [{ "index": 0, "delta": { "role": "assistant", "tool_calls": tool_calls }, "finish_reason": null }] }),
                json!({ "choices": [{ "index": 0, "delta": {}, "finish_reason": "tool_calls" }] }),
            )
        }
    }
}

/// 도구가 든 채팅 요청마다 대본의 다음 응답을 준다. 대본이 끝나면 `done`.
fn spawn_mock(script: Vec<Turn>) -> Mock {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://127.0.0.1:{}/v1", listener.local_addr().unwrap().port());
    let bodies = Arc::new(Mutex::new(Vec::<String>::new()));
    let next = Arc::new(AtomicUsize::new(0));
    let script = Arc::new(script);
    let log = bodies.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let (script, next, log) = (script.clone(), next.clone(), log.clone());
            std::thread::spawn(move || {
                let request = read_request(&mut stream);
                let first_line = request.lines().next().unwrap_or("").to_string();
                if first_line.contains("/models") {
                    let body = r#"{"data":[{"id":"mock-model"}]}"#;
                    let _ = write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    return;
                }
                let body = request.split("\r\n\r\n").nth(1).unwrap_or("").to_string();
                let turn = if body.contains("\"tools\"") {
                    log.lock().unwrap().push(body);
                    let i = next.fetch_add(1, Ordering::SeqCst);
                    script.get(i).cloned().unwrap_or(Turn::Text("done"))
                } else {
                    Turn::Text("done")
                };
                let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{}", sse_for(&turn));
                let _ = stream.flush();
            });
        }
    });
    Mock { url, bodies }
}

// ───────────────────────── 시나리오 실행기 ─────────────────────────

/// 데스크톱 입력 카드에 대한 응답.
#[derive(Clone)]
enum Reply {
    /// 허용. `remember_run` 은 화면이 오래된 경로로 보내는 "이번 실행 허용" 플래그다 — 엔진은 무시해야 한다.
    Allow { remember_run: bool },
    Deny { note: &'static str },
    /// 응답하지 않는다.
    Silence,
    /// 중지 요청을 보낸다.
    Abort,
}

struct Scenario {
    turns: Vec<Turn>,
    /// 가짜 드라이버 대본(JSON).
    fake: String,
    /// n번째(0부터) 데스크톱 입력 카드에 대한 응답. 목록이 끝나면 마지막 것을 되풀이한다.
    replies: Vec<Reply>,
    args: Vec<&'static str>,
    /// (이름, 값) — 값 `None` 이면 환경 변수를 지운다.
    env: Vec<(&'static str, Option<&'static str>)>,
    /// `config.json` 의 `desktop` 에 덧붙일 값.
    desktop: Value,
    mode: Option<&'static str>,
}

impl Scenario {
    fn new(turns: Vec<Turn>, fake: &str, replies: Vec<Reply>) -> Self {
        Scenario { turns, fake: fake.to_string(), replies, args: Vec::new(), env: Vec::new(), desktop: json!({}), mode: None }
    }
}

struct Outcome {
    stdout: Vec<String>,
    stderr: String,
    code: Option<i32>,
    /// 가짜 드라이버가 기록한 호출 한 줄씩.
    calls: Vec<Value>,
    bodies: Vec<String>,
    /// 데스크톱 입력 카드(`desktop_act`)의 개수.
    desktop_cards: usize,
    elapsed: Duration,
    log_text: String,
}

impl Outcome {
    /// 입력을 실제로 보내는 호출(`display`·`capture`·`cursor` 제외)의 이름들.
    fn input_ops(&self) -> Vec<String> {
        self.calls
            .iter()
            .filter_map(|c| c["op"].as_str())
            .filter(|op| !matches!(*op, "display" | "capture" | "cursor"))
            .map(str::to_string)
            .collect()
    }

    /// 마지막 요청에서 `desktop_act` 가 돌려준 도구 결과(JSON).
    fn last_act_result(&self) -> Option<Value> {
        let body: Value = serde_json::from_str(self.bodies.last()?).ok()?;
        body["messages"]
            .as_array()?
            .iter()
            .rev()
            .filter(|m| m["role"] == "tool")
            .find_map(|m| m["content"].as_str().and_then(|c| serde_json::from_str::<Value>(c).ok()).filter(|v| v.get("stopped").is_some() || v.get("ran").is_some()))
    }

    fn last_tool_text(&self) -> String {
        let Some(body) = self.bodies.last().and_then(|b| serde_json::from_str::<Value>(b).ok()) else { return String::new() };
        body["messages"]
            .as_array()
            .and_then(|ms| ms.iter().rev().find(|m| m["role"] == "tool"))
            .map(|m| m["content"].to_string())
            .unwrap_or_default()
    }
}

fn run(tag: &str, sc: Scenario) -> Outcome {
    let sb = Sandbox::new(tag);
    let mock = spawn_mock(sc.turns.clone());
    let fake_path = sb.path("fake.json");
    std::fs::write(&fake_path, &sc.fake).unwrap();
    let mut desktop = json!({ "enabled": true, "approvalTimeoutMs": 5000 });
    if let (Some(base), Some(extra)) = (desktop.as_object_mut(), sc.desktop.as_object()) {
        for (k, v) in extra {
            base.insert(k.clone(), v.clone());
        }
    }
    let config = sb.path("config.json");
    std::fs::write(
        &config,
        json!({
            "engine": "openai-compat", "baseUrl": mock.url, "model": "mock-model",
            // plan/42: 기본 실행 모드는 RUN 이다 — AUTO 는 승인 카드를 모두 건너뛰므로 카드 시험은 RUN 으로 돌린다.
            "mode": sc.mode.unwrap_or("run"), "permissionMode": "workspaceWrite",
            "desktop": desktop,
        })
        .to_string(),
    )
    .unwrap();
    let control = sb.path("control.json");
    let home = sb.path("home");

    let mut cmd = Command::new(env!("CARGO_BIN_EXE_connect-engine"));
    cmd.args(["run", "write a greeting in the text area", "--output-format", "webview", "--interactive-control"])
        .args(["--queue-control-file", &path_arg(&control)])
        .args(["--cwd", &path_arg(&sb.path("ws")), "--config", &path_arg(&config)])
        .args(["--session", &path_arg(&sb.path("session.json"))])
        .args(&sc.args)
        .env("CONNECT_CODE_DATA_DIR", home.join("Connect Code"))
        .env("CONNECT_CODE_LOG_DIR", home.join("logs"))
        .env("CONNECT_CLAUDE_HOME", home.join(".claude"))
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("APPDATA", home.join("AppData").join("Roaming"))
        .env("LOCALAPPDATA", home.join("AppData").join("Local"))
        .env("CONNECT_DESKTOP_FAKE", &fake_path)
        .env("CONNECT_DESKTOP_EXPOSE_ACT", "1")
        .env("CONNECT_DESKTOP_HOST", "1")
        .env("CONNECT_DESKTOP_HOST_PID", "999999")
        .env_remove("CONNECT_DESKTOP_BRIDGE")
        .env_remove("CONNECT_CODE_ENGINE")
        .env_remove("CONNECT_CODE_BASE_URL")
        .env_remove("CONNECT_CODE_MODEL")
        .env_remove("CONNECT_CODE_PROFILE")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (name, value) in &sc.env {
        match value {
            Some(v) => {
                cmd.env(name, v);
            }
            None => {
                cmd.env_remove(name);
            }
        }
    }

    let started = Instant::now();
    let mut child = cmd.spawn().expect("spawn connect-engine");
    let stdout = child.stdout.take().unwrap();
    let mut err_pipe = child.stderr.take().unwrap();
    let err_t = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = err_pipe.read_to_end(&mut b);
        String::from_utf8_lossy(&b).into_owned()
    });
    // stdout 을 읽으며 카드가 보이는 대로 답한다.
    let (replies, control_for_reader) = (sc.replies.clone(), control.clone());
    let reader = std::thread::spawn(move || {
        let (mut lines, mut cards) = (Vec::<String>::new(), 0usize);
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            if line.contains("\"permissionRequest\"") {
                if let Ok(v) = serde_json::from_str::<Value>(&line) {
                    let id = v["request"]["requestId"].as_str().unwrap_or("").to_string();
                    let tool = v["request"]["toolUse"]["name"].as_str().unwrap_or("");
                    if v["request"].get("desktop").is_some() {
                        let reply = replies.get(cards).or(replies.last()).cloned().unwrap_or(Reply::Silence);
                        cards += 1;
                        match reply {
                            Reply::Allow { remember_run } => {
                                connect_engine::control::write_permission_decision(&control_for_reader, &id, true, "", false, remember_run).unwrap();
                            }
                            Reply::Deny { note } => {
                                connect_engine::control::write_permission_decision(&control_for_reader, &id, false, note, false, false).unwrap();
                            }
                            Reply::Abort => {
                                connect_engine::control::write_abort(&control_for_reader).unwrap();
                            }
                            Reply::Silence => {}
                        }
                    } else if tool == "desktop_screenshot" {
                        // 화면 전송 동의 — 이 시험의 관심사가 아니다.
                        connect_engine::control::write_permission_decision(&control_for_reader, &id, true, "", false, false).unwrap();
                    }
                }
            }
            lines.push(line);
        }
        (lines, cards)
    });
    let deadline = Duration::from_secs(90);
    let code = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status.code();
        }
        if started.elapsed() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("connect-engine did not finish within {deadline:?}");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let elapsed = started.elapsed();
    let (stdout_lines, desktop_cards) = reader.join().unwrap();
    let stderr = err_t.join().unwrap();

    let calls = std::fs::read_to_string(sb.path("fake.json.calls.jsonl"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .collect();
    // 실행 로그 폴더의 모든 글을 한 덩어리로.
    let mut log_text = String::new();
    let mut stack = vec![home.join("logs"), home.join("Connect Code")];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|e| e == "jsonl" || e == "log") {
                log_text.push_str(&std::fs::read_to_string(&p).unwrap_or_default());
            }
        }
    }
    let bodies = mock.bodies.lock().unwrap().clone();
    Outcome { stdout: stdout_lines, stderr, code, calls, bodies, desktop_cards, elapsed, log_text }
}

// ───────────────────────── 대본들 ─────────────────────────

/// 화면 64x32, 메모장 하나가 앞에 있고 입력 뒤 화면이 바뀐다(첫 "입력 뒤" 프레임은 대상 확인용이라 같은 색).
const FAKE_NOTEPAD: &str = r#"{
  "display": { "primary": [0, 0, 64, 32] },
  "frames": [{ "color": [10, 10, 10] }],
  "frames_after_input": [{ "color": [200, 10, 10] }],
  "windows": [{ "hwnd": 2, "pid": 4242, "exe": "notepad.exe", "title": "Untitled - Notepad", "rect": [0, 0, 64, 32] }],
  "foreground": [{ "at": 0, "value": 2 }]
}"#;

const TYPED: &str = "hello";

fn click_and_type() -> Value {
    json!({ "steps": [
        { "action": "click", "x": 500, "y": 500, "effect": "none" },
        { "action": "type", "text": TYPED, "effect": "none" },
    ] })
}

fn act_turns() -> Vec<Turn> {
    vec![
        Turn::Tools(vec![("desktop_screenshot", json!({}))]),
        Turn::Tools(vec![("desktop_act", click_and_type())]),
        Turn::Text("done"),
    ]
}

fn is_desktop_card(line: &str) -> bool {
    line.contains("\"permissionRequest\"") && line.contains("\"desktop\"") && line.contains("\"targetHwnd\"")
}

/// 실행 로그·결과 이벤트·도구 결과 어디에도 입력한 글자가 없다. 카드(`permissionRequest`)와 모델 자신의 도구 호출 표시는 제외한다.
fn assert_no_typed_text_leaked(out: &Outcome) {
    assert!(!out.log_text.contains(TYPED), "실행 로그에 입력한 글자가 남았다:\n{}", out.log_text);
    for line in &out.stdout {
        if line.contains("\"permissionRequest\"") || line.contains("\"toolStart\"") || line.contains("\"toolUse\"") {
            continue;
        }
        if line.contains("\"type\":\"toolEnd\"") || line.contains("\"type\":\"tool-result\"") || line.contains("\"result\"") {
            assert!(!line.contains(TYPED), "도구 결과 이벤트에 입력한 글자가 있다: {line}");
        }
    }
    // plan/41 Q-01: 도구 호출 표시(`tool-call`)·`tool-error`·훅 페이로드도 마찬가지다 — 승인 카드(사람이 확인하는 자리)를 뺀 모든 출력 줄에 글자가 없어야 한다.
    for line in &out.stdout {
        let is_card = line.contains("\"permissionRequest\"") || line.contains("\"permission-request\"");
        assert!(is_card || !line.contains(TYPED), "승인 카드 밖의 출력 줄에 입력한 글자가 있다: {line}");
    }
    let result = out.last_tool_text();
    assert!(!result.contains(TYPED), "모델에게 돌려준 결과에 입력한 글자가 있다: {result}");
}

// ───────────────────────── 시나리오 ─────────────────────────

/// 1. 승인하면 클릭하고 글자를 입력하며, 결과 화면이 다음 요청에 이미지로 실린다.
#[test]
fn click_and_type_after_approval() {
    let out = run("t1", Scenario::new(act_turns(), FAKE_NOTEPAD, vec![Reply::Allow { remember_run: false }]));
    assert_eq!(out.code, Some(0), "stderr: {}\nstdout: {:#?}", out.stderr, out.stdout);
    let ops = out.input_ops();
    assert!(ops.iter().any(|o| o == "click"), "{ops:?}");
    assert_eq!(ops.iter().filter(|o| *o == "type").count(), TYPED.chars().count(), "{ops:?}");
    let result = out.last_act_result().expect("desktop_act result in the last request");
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["ran"], 2);
    assert_eq!(result["typed"], json!([{ "step": 2, "chars": 5 }]));
    assert!(out.bodies.last().unwrap().contains("image_url"), "결과 화면이 이미지로 가야 한다");
    assert_eq!(out.desktop_cards, 1);
    assert_no_typed_text_leaked(&out);
}

/// plan/42 D-2: AUTO(모든 권한 허용)는 화면 전송 동의와 입력 승인 카드를 내지 않고 바로 실행한다. 글자는 여전히 길이만 남는다.
#[test]
fn auto_mode_runs_desktop_input_without_any_card() {
    let mut sc = Scenario::new(act_turns(), FAKE_NOTEPAD, vec![Reply::Silence]);
    sc.mode = Some("auto");
    let out = run("t1-auto", sc);
    assert_eq!(out.code, Some(0), "stderr: {}\nstdout: {:#?}", out.stderr, out.stdout);
    assert_eq!(out.desktop_cards, 0, "AUTO must not ask for the input: {:#?}", out.stdout);
    assert!(
        !out.stdout.iter().any(|l| l.contains("\"permissionRequest\"")),
        "AUTO must not ask for the screen consent either: {:#?}",
        out.stdout
    );
    let ops = out.input_ops();
    assert!(ops.iter().any(|o| o == "click"), "{ops:?}");
    assert_eq!(ops.iter().filter(|o| *o == "type").count(), TYPED.chars().count(), "{ops:?}");
    let result = out.last_act_result().expect("desktop_act result in the last request");
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["typed"], json!([{ "step": 2, "chars": 5 }]));
    assert_no_typed_text_leaked(&out);
}

/// P4-5: 둘째 모니터를 본 뒤의 클릭은 그 모니터 한가운데로 간다 — 화면 전체(첫 모니터)가 아니다.
#[test]
fn click_after_looking_at_the_second_display_lands_on_it() {
    const TWO_MONITORS: &str = r#"{
  "display": { "primary": [0, 0, 64, 32], "monitors": [
    { "rect": [0, 0, 64, 32], "primary": true, "color": [10, 10, 10] },
    { "rect": [64, 0, 32, 32], "color": [10, 10, 10] } ] },
  "frames_after_input": [{ "color": [200, 10, 10] }],
  "windows": [{ "hwnd": 2, "pid": 4242, "exe": "notepad.exe", "title": "Untitled - Notepad", "rect": [0, 0, 96, 32] }],
  "foreground": [{ "at": 0, "value": 2 }]
}"#;
    let turns = vec![
        Turn::Tools(vec![("desktop_screenshot", json!({ "display": 2 }))]),
        Turn::Tools(vec![("desktop_act", json!({ "steps": [{ "action": "click", "x": 500, "y": 500, "effect": "none" }] }))]),
        Turn::Text("done"),
    ];
    let out = run("t-monitor2", Scenario::new(turns, TWO_MONITORS, vec![Reply::Allow { remember_run: false }]));
    assert_eq!(out.code, Some(0), "stderr: {}\nstdout: {:#?}", out.stderr, out.stdout);
    let moves: Vec<(i64, i64)> = out
        .calls
        .iter()
        .filter(|c| c["op"] == "move")
        .map(|c| (c["to"]["x"].as_i64().unwrap_or(-1), c["to"]["y"].as_i64().unwrap_or(-1)))
        .collect();
    assert!(moves.contains(&(80, 16)), "둘째 모니터 중앙(80,16)이어야 한다: {moves:?}");
    assert!(!moves.contains(&(32, 16)), "첫 모니터로 가면 안 된다: {moves:?}");
    let result = out.last_act_result().expect("desktop_act result");
    assert_eq!(result["ok"], true, "{result}");
}

/// 2. 거부하면 입력이 한 번도 가지 않고, 메모가 모델에게 간다.
#[test]
fn deny_sends_nothing() {
    let out = run("t2", Scenario::new(act_turns(), FAKE_NOTEPAD, vec![Reply::Deny { note: "not this window" }]));
    assert!(out.input_ops().is_empty(), "{:?}", out.input_ops());
    let text = out.last_tool_text();
    assert!(text.contains("denied"), "{text}");
    assert!(text.contains("User note: not this window"), "{text}");
}

/// 3. `--yes` 로도 입력 카드는 건너뛰지 않는다.
#[test]
fn yes_flag_does_not_skip_desktop_card() {
    let mut sc = Scenario::new(act_turns(), FAKE_NOTEPAD, vec![Reply::Allow { remember_run: false }]);
    sc.args = vec!["--yes"];
    let out = run("t3", sc);
    assert_eq!(out.desktop_cards, 1, "stdout: {:#?}", out.stdout);
    assert!(out.stdout.iter().any(|l| is_desktop_card(l)));
    assert!(out.input_ops().iter().any(|o| o == "click"));
}

/// 4. 답이 없으면 거부다 — 입력 없음.
#[test]
fn timeout_is_no() {
    let out = run("t4", Scenario::new(act_turns(), FAKE_NOTEPAD, vec![Reply::Silence]));
    assert!(out.input_ops().is_empty());
    assert!(out.last_tool_text().contains("unanswered"), "{}", out.last_tool_text());
    assert!(out.elapsed >= Duration::from_secs(4), "5초 상한을 기다려야 한다: {:?}", out.elapsed);
}

/// 5. "이번 실행 허용" 으로 답해도 다음 묶음은 다시 묻는다.
#[test]
fn allow_for_run_answer_is_single_use() {
    let turns = vec![
        Turn::Tools(vec![("desktop_screenshot", json!({}))]),
        Turn::Tools(vec![("desktop_act", click_and_type())]),
        Turn::Tools(vec![("desktop_act", json!({ "steps": [{ "action": "press", "text": "tab", "effect": "none" }, { "action": "click", "x": 100, "y": 100, "effect": "none" }] }))]),
        Turn::Text("done"),
    ];
    let out = run("t5", Scenario::new(turns, FAKE_NOTEPAD, vec![Reply::Allow { remember_run: true }]));
    assert_eq!(out.desktop_cards, 2, "stdout: {:#?}", out.stdout);
}

/// 6. 승인 뒤 화면이 달라졌으면 아무것도 보내지 않는다.
#[test]
fn rematch_failure_sends_nothing() {
    // 첫 캡처(승인 때 기록)는 회색, 이후는 모두 다른 색 — 다시 일치하지 않는다.
    let fake = FAKE_NOTEPAD.replace(
        r#""frames": [{ "color": [10, 10, 10] }]"#,
        r#""frames": [{ "color": [10, 10, 10] }, { "color": [250, 250, 250] }]"#,
    );
    let turns = vec![Turn::Tools(vec![("desktop_act", click_and_type())]), Turn::Text("done")];
    let out = run("t6", Scenario::new(turns, &fake, vec![Reply::Allow { remember_run: false }]));
    assert!(out.input_ops().is_empty(), "{:?}", out.input_ops());
    let result = out.last_act_result().expect("result");
    assert_eq!(result["stopped"], "target-changed", "{result}");
}

/// 7. 사람이 마우스를 움직이면 멈춘다 — 글자는 보내지 않는다.
#[test]
fn user_takeover_stops_midway() {
    let fake = FAKE_NOTEPAD.replace(
        r#""foreground": [{ "at": 0, "value": 2 }]"#,
        r#""foreground": [{ "at": 0, "value": 2 }],
           "user": [{ "at_ms": 100, "kind": "cursor", "to": [3, 3] }]"#,
    );
    let turns = vec![Turn::Tools(vec![("desktop_act", click_and_type())]), Turn::Text("done")];
    let out = run("t7", Scenario::new(turns, &fake, vec![Reply::Allow { remember_run: false }]));
    let result = out.last_act_result().expect("result");
    assert_eq!(result["stopped"], "user-took-over", "{result}");
    assert!(!out.input_ops().iter().any(|o| o == "type"), "{:?}", out.input_ops());
}

/// 8·9. 카드를 기다리는 중 중지하면 실행이 끝나고, 같은 응답의 나머지 입력 호출은 카드를 띄우지 않는다.
#[test]
fn stop_during_card_ends_run_and_late_calls_are_ignored() {
    let turns = vec![
        Turn::Tools(vec![("desktop_screenshot", json!({}))]),
        Turn::Tools(vec![("desktop_act", click_and_type()), ("desktop_act", click_and_type())]),
        Turn::Text("done"),
    ];
    let out = run("t8", Scenario::new(turns, FAKE_NOTEPAD, vec![Reply::Abort]));
    assert!(out.input_ops().is_empty(), "{:?}", out.input_ops());
    assert_eq!(out.desktop_cards, 1, "두 번째 호출은 카드를 띄우지 않는다: {:#?}", out.stdout);
    assert!(out.stdout.iter().any(|l| l.contains("aborted")), "중지로 끝나야 한다: {:#?}", out.stdout);
}

/// 10. 자기 창을 누르려 하면 카드 전에 거부한다.
#[test]
fn own_window_is_refused() {
    let fake = FAKE_NOTEPAD.replace(r#""title": "Untitled - Notepad""#, r#""title": "Connect Code", "own": true"#);
    let turns = vec![Turn::Tools(vec![("desktop_act", click_and_type())]), Turn::Text("done")];
    let out = run("t10", Scenario::new(turns, &fake, vec![Reply::Allow { remember_run: false }]));
    assert_eq!(out.desktop_cards, 0);
    assert!(out.input_ops().is_empty());
    assert_eq!(out.last_act_result().expect("result")["stopped"], "own-window");
}

/// 11. 관리자 권한 창에는 입력을 보내지 않는다.
#[test]
fn elevated_window_is_refused() {
    let fake = FAKE_NOTEPAD.replace(r#""title": "Untitled - Notepad""#, r#""title": "Admin", "integrity": "higher""#);
    let turns = vec![Turn::Tools(vec![("desktop_act", click_and_type())]), Turn::Text("done")];
    let out = run("t11", Scenario::new(turns, &fake, vec![Reply::Allow { remember_run: false }]));
    assert_eq!(out.desktop_cards, 0);
    assert!(out.input_ops().is_empty());
    assert_eq!(out.last_act_result().expect("result")["stopped"], "elevated-window");
}

/// 12. 계획 모드·데스크톱 호스트가 아닐 때·IDE 브리지에서는 입력 도구가 보이지 않고, 억지로 불러도 거부된다.
#[test]
fn hidden_in_plan_mode_foreign_host_and_bridge() {
    let cases: Vec<(&str, Scenario)> = {
        let base = |_: &str| Scenario::new(
            vec![Turn::Tools(vec![("desktop_act", click_and_type())]), Turn::Text("done")],
            FAKE_NOTEPAD,
            vec![Reply::Allow { remember_run: false }],
        );
        let mut plan = base("plan");
        plan.mode = Some("plan");
        let mut foreign = base("foreign");
        foreign.env = vec![("CONNECT_DESKTOP_HOST", None)];
        let mut bridge = base("bridge");
        bridge.env = vec![("CONNECT_DESKTOP_BRIDGE", Some("vscode"))];
        vec![("plan", plan), ("foreign", foreign), ("bridge", bridge)]
    };
    for (tag, sc) in cases {
        let out = run(&format!("t12-{tag}"), sc);
        let first: Value = serde_json::from_str(out.bodies.first().expect("a chat request")).unwrap();
        let names: Vec<&str> = first["tools"]
            .as_array()
            .map(|t| t.iter().filter_map(|d| d["function"]["name"].as_str()).collect())
            .unwrap_or_default();
        assert!(!names.contains(&"desktop_act"), "{tag}: desktop_act must not be offered: {names:?}");
        assert_eq!(out.desktop_cards, 0, "{tag}");
        assert!(out.input_ops().is_empty(), "{tag}: {:?}", out.input_ops());
        // 억지로 불렀을 때 모델이 받는 답은 사유가 있는 거부다.
        let text = out.last_tool_text();
        assert!(text.contains("Desktop input") || text.contains("not available") || text.contains("plan"), "{tag}: {text}");
    }
}

/// 대조군 — 데스크톱 호스트에서 켜 두면 두 도구가 모두 보인다(위 "숨김" 시험이 헛돌지 않는다는 증거).
#[test]
fn both_tools_are_offered_in_the_desktop_host() {
    let out = run("on", Scenario::new(vec![Turn::Text("done")], FAKE_NOTEPAD, vec![]));
    let first: Value = serde_json::from_str(out.bodies.first().expect("a chat request")).unwrap();
    let names: Vec<&str> = first["tools"]
        .as_array()
        .map(|t| t.iter().filter_map(|d| d["function"]["name"].as_str()).collect())
        .unwrap_or_default();
    assert!(names.contains(&"desktop_screenshot"), "{names:?}");
    assert!(names.contains(&"desktop_act"), "{names:?}");
}

/// 기본 설정(데스크톱 기능 꺼짐)에서는 어느 도구도 보이지 않는다.
#[test]
fn nothing_is_offered_when_desktop_control_is_off() {
    let mut sc = Scenario::new(vec![Turn::Text("done")], FAKE_NOTEPAD, vec![]);
    sc.desktop = json!({ "enabled": false });
    let out = run("off", sc);
    let first: Value = serde_json::from_str(out.bodies.first().expect("a chat request")).unwrap();
    let names: Vec<&str> = first["tools"]
        .as_array()
        .map(|t| t.iter().filter_map(|d| d["function"]["name"].as_str()).collect())
        .unwrap_or_default();
    assert!(!names.iter().any(|n| n.starts_with("desktop_")), "{names:?}");
}
