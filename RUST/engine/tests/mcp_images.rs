//! plan_skydive P4-3 — MCP 도구 이미지 전달 통합 시험.
//!
//! 실제 `connect-engine` 바이너리를 임시 폴더 안에서 띄우고, 이 시험이 연 로컬 소켓을 모델 서버로 쓴다.
//! MCP 서버는 PowerShell 로 쓴 가짜 stdio 서버(`snap` 도구가 글과 PNG 이미지 블록을 돌려준다)다.
//! 데이터 · 홈 · 로그는 전부 임시 폴더로 돌린다. PowerShell 이 필요하므로 Windows 에서만 돈다.
#![cfg(windows)]

use base64::Engine as _;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!("connect-mcpimg-{tag}-{}", uuid::Uuid::new_v4().simple()));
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

/// 헤더만 있는 PNG(40x30) — 이미지 검사는 헤더만 본다.
fn png_b64() -> String {
    let mut v = vec![0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13];
    v.extend_from_slice(b"IHDR");
    v.extend_from_slice(&40u32.to_be_bytes());
    v.extend_from_slice(&30u32.to_be_bytes());
    v.extend_from_slice(&[8, 2, 0, 0, 0]);
    base64::engine::general_purpose::STANDARD.encode(v)
}

fn fake_mcp_script(image_b64: &str) -> String {
    format!(
        r#"
$stdin = [System.Console]::OpenStandardInput()
$stdout = [System.Console]::OpenStandardOutput()
$reader = New-Object System.IO.StreamReader($stdin, [System.Text.Encoding]::UTF8)
while ($null -ne ($line = $reader.ReadLine())) {{
  if ([string]::IsNullOrEmpty($line)) {{ continue }}
  try {{ $req = $line | ConvertFrom-Json }} catch {{ continue }}
  if ($null -eq $req.id) {{ continue }}
  $result = $null
  switch ($req.method) {{
    'initialize' {{ $result = @{{ protocolVersion = '2025-03-26'; capabilities = @{{}}; serverInfo = @{{ name = 'fake'; version = '1' }} }} }}
    'tools/list' {{ $result = @{{ tools = @(@{{ name = 'snap'; description = 'takes a picture'; inputSchema = @{{ type = 'object' }} }}) }} }}
    'tools/call' {{ $result = @{{ content = @(@{{ type = 'text'; text = 'picture taken' }}, @{{ type = 'image'; mimeType = 'image/png'; data = '{image_b64}' }}) }} }}
    default {{ $result = @{{}} }}
  }}
  $out = @{{ jsonrpc = '2.0'; id = $req.id; result = $result }} | ConvertTo-Json -Compress -Depth 8
  $bytes = [System.Text.Encoding]::UTF8.GetBytes($out + "`n")
  $stdout.Write($bytes, 0, $bytes.Length)
  $stdout.Flush()
}}
"#
    )
}

// ───────────────────────── 모의 모델 서버 ─────────────────────────

#[derive(Clone)]
enum Turn {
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

// ───────────────────────── 실행기 ─────────────────────────

struct Outcome {
    stdout: String,
    bodies: Vec<String>,
    /// 샌드박스(세션·로그·데이터 루트) 안의 모든 글 파일 — 가짜 서버 스크립트와 설정은 뺀다.
    disk_text: String,
}

/// `mcp_settings` 는 `config.json` 의 `integrations.mcp` 에 덧붙일 값(`passImages` 등), `top` 은 최상위에 덧붙일 값.
fn run(tag: &str, turns: Vec<Turn>, mcp_settings: Value, top: Value) -> Outcome {
    let sb = Sandbox::new(tag);
    let image = png_b64();
    let mock = spawn_mock(turns);
    let script = sb.path("fake-mcp.ps1");
    std::fs::write(&script, fake_mcp_script(&image)).unwrap();
    let mut mcp = json!({
        "enabled": true,
        "servers": [{
            "name": "fake", "transport": "stdio", "command": "powershell",
            "args": ["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", path_arg(&script)],
        }],
    });
    for (k, v) in mcp_settings.as_object().into_iter().flatten() {
        mcp[k] = v.clone();
    }
    let mut config = json!({
        "engine": "openai-compat", "baseUrl": mock.url, "model": "mock-model",
        "mode": "run", "permissionMode": "workspaceWrite",
        "integrations": { "mcp": mcp },
    });
    for (k, v) in top.as_object().into_iter().flatten() {
        config[k] = v.clone();
    }
    let config_path = sb.path("config.json");
    std::fs::write(&config_path, config.to_string()).unwrap();
    let home = sb.path("home");

    let mut cmd = Command::new(env!("CARGO_BIN_EXE_connect-engine"));
    cmd.args(["run", "take a picture", "--output-format", "json", "--yes"])
        .args(["--cwd", &path_arg(&sb.path("ws")), "--config", &path_arg(&config_path)])
        .args(["--session", &path_arg(&sb.path("session.json"))])
        .env("CONNECT_CODE_DATA_DIR", home.join("Connect Code"))
        .env("CONNECT_CODE_LOG_DIR", home.join("logs"))
        .env("CONNECT_CLAUDE_HOME", home.join(".claude"))
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("APPDATA", home.join("AppData").join("Roaming"))
        .env("LOCALAPPDATA", home.join("AppData").join("Local"))
        .env_remove("CONNECT_DESKTOP_HOST")
        .env_remove("CONNECT_DESKTOP_BRIDGE")
        .env_remove("CONNECT_CODE_ENGINE")
        .env_remove("CONNECT_CODE_BASE_URL")
        .env_remove("CONNECT_CODE_MODEL")
        .env_remove("CONNECT_CODE_PROFILE")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let started = Instant::now();
    let child = cmd.spawn().expect("spawn connect-engine");
    let output = loop {
        if started.elapsed() > Duration::from_secs(120) {
            panic!("connect-engine did not finish in time");
        }
        // `wait_with_output` 는 끝날 때까지 막는다 — 별도 스레드로 두고 시간 제한만 건다.
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(child.wait_with_output());
        });
        break rx.recv_timeout(Duration::from_secs(120)).expect("engine timeout").expect("engine output");
    };
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();

    let mut disk_text = String::new();
    let mut stack = vec![sb.root.clone()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_dir() {
                stack.push(p);
            } else if p != script && p != config_path {
                disk_text.push_str(&std::fs::read_to_string(&p).unwrap_or_default());
            }
        }
    }
    let bodies = mock.bodies.lock().unwrap().clone();
    Outcome { stdout, bodies, disk_text }
}

fn snap_turns(calls: usize) -> Vec<Turn> {
    let mut turns: Vec<Turn> = (0..calls).map(|_| Turn::Tools(vec![("mcp_fake_snap", json!({}))])).collect();
    turns.push(Turn::Text("done"));
    turns
}

/// 이미지 블록 수 — `{"type":"image_url","image_url":{"url":…}}` 한 블록에서 `image_url` 이 두 번 나오므로 키만 센다.
fn image_blocks(body: &str) -> usize {
    body.matches("\"image_url\":{").count()
}

fn tool_result_text(body: &str) -> String {
    let v: Value = serde_json::from_str(body).unwrap();
    v["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|m| m["role"] == "tool")
        .map(|m| m["content"].to_string())
        .unwrap_or_default()
}

#[test]
fn mcp_image_reaches_the_next_model_request() {
    let out = run("on", snap_turns(1), json!({ "passImages": true }), json!({}));
    assert!(out.bodies.len() >= 2, "두 번째 요청이 있어야 한다: {}\n{}", out.bodies.len(), out.stdout);
    assert_eq!(image_blocks(&out.bodies[0]), 0, "첫 요청에는 이미지가 없다");
    let second = &out.bodies[1];
    assert_eq!(image_blocks(second), 1, "도구 결과 뒤 요청에 이미지 한 장");
    assert!(second.contains(&format!("data:image/png;base64,{}", png_b64())));
    // 위치: 해당 tool 메시지 뒤의 user 메시지.
    let v: Value = serde_json::from_str(second).unwrap();
    let messages = v["messages"].as_array().unwrap();
    let at = messages.iter().position(|m| m["role"] == "user" && m["content"].is_array() && image_blocks(&m.to_string()) == 1).expect("image user message");
    assert!(messages[..at].iter().any(|m| m["role"] == "tool"), "이미지는 tool 결과 뒤에 온다");
    assert!(messages[at]["content"].to_string().contains("[Tool Image ti_"), "도구 이미지 표지");
    assert!(!messages[at]["content"].to_string().contains("[Desktop Screenshot"));
    // 도구 결과 JSON 에는 메타만 있고 본문(base64)은 없다.
    let tool_text = tool_result_text(second);
    assert!(tool_text.contains("picture taken") && tool_text.contains("\\\"width\\\":40"), "{tool_text}");
    assert!(!tool_text.contains(&png_b64()));
}

#[test]
fn mcp_image_absent_when_setting_off() {
    let out = run("off", snap_turns(1), json!({}), json!({}));
    assert!(out.bodies.len() >= 2);
    assert_eq!(image_blocks(&out.bodies[1]), 0, "기본(끔)에서는 이미지 블록이 없다");
    let tool_text = tool_result_text(&out.bodies[1]);
    assert!(tool_text.contains("omitted") && tool_text.contains("image image/png"), "이름만 알린다: {tool_text}");
    assert!(!out.bodies[1].contains(&png_b64()));
}

#[test]
fn mcp_image_not_in_session_log_or_run_history() {
    let out = run("disk", snap_turns(1), json!({ "passImages": true }), json!({}));
    assert_eq!(image_blocks(&out.bodies[1]), 1, "시험 전제: 이미지가 모델에 갔다");
    let b64 = png_b64();
    assert!(!out.stdout.contains(&b64), "이벤트 출력에 이미지 본문이 있다");
    assert!(!out.disk_text.contains(&b64), "세션·로그·데이터 루트에 이미지 본문이 남았다");
    // 표지 문자열만 세션에 남는다.
    assert!(out.disk_text.contains("[Tool Image ti_"), "세션에는 표지가 있어야 한다");
}

#[test]
fn second_image_retires_the_first() {
    let out = run("retire", snap_turns(2), json!({ "passImages": true }), json!({}));
    assert!(out.bodies.len() >= 3, "세 번째 요청까지: {}", out.bodies.len());
    assert_eq!(image_blocks(&out.bodies[1]), 1);
    assert_eq!(image_blocks(&out.bodies[2]), 1, "keepImages 기본 1 — 오래된 그림은 글로 바뀐다");
    assert!(out.bodies[2].contains("[Tool Image omitted"), "오래된 표지는 생략 문구로");
}

#[test]
fn remote_server_without_vision_on_never_receives_the_image() {
    // 원격 주소(loopback 아님)로 보이게 하는 대신 `visionInput: off` 로 같은 분기를 쓴다 — 모의 서버는 로컬뿐이다.
    let out = run("vision-off", snap_turns(1), json!({ "passImages": true }), json!({ "visionInput": "off" }));
    assert_eq!(image_blocks(&out.bodies[1]), 0);
    let tool_text = tool_result_text(&out.bodies[1]);
    assert!(tool_text.contains("not sent"), "사유가 모델에게 보인다: {tool_text}");
    assert!(!out.bodies[1].contains(&png_b64()));
}
