//! 49차 BUG-029: "지금 반영" 으로 같은 실행이 이어질 때 중간 `streamEnd` 는 `continues` 를 싣고, 이어지는 차례는 바로
//! `streamStart` 를 낸다 — 데스크톱은 이것으로 실행 중인지 안다. 데이터 · 홈 · 로그는 전부 임시 폴더다.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

/// 요청 한 개를 끝까지 읽고 요청 줄을 돌려준다.
fn read_request(stream: &mut TcpStream) -> String {
    let mut reader = BufReader::new(stream);
    let (mut first, mut length) = (String::new(), 0usize);
    let mut line = String::new();
    while reader.read_line(&mut line).unwrap_or(0) > 0 && line != "\r\n" {
        if first.is_empty() {
            first = line.clone();
        }
        if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            length = value.trim().parse().unwrap_or(0);
        }
        line.clear();
    }
    let _ = reader.read_exact(&mut vec![0; length]);
    first
}

/// 답의 첫 조각을 바로 보내고 2초 뒤에 끝낸다 — 그 사이에 "지금 반영" 이 들어간다. 둘째 답은 시험이 `release` 로
/// 풀어 줄 때까지(20초 넘으면 `late`) 시작하지 않는다.
fn spawn_model(release: mpsc::Receiver<()>, late: Arc<AtomicBool>) -> String {
    let release = Arc::new(Mutex::new(release));
    let answers = Arc::new(AtomicUsize::new(0));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://127.0.0.1:{}/v1", listener.local_addr().unwrap().port());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let (release, late, answers) = (release.clone(), late.clone(), answers.clone());
            std::thread::spawn(move || {
                let request = read_request(&mut stream);
                if request.starts_with("POST") && answers.fetch_add(1, Ordering::SeqCst) > 0 && release.lock().unwrap().recv_timeout(Duration::from_secs(20)).is_err() {
                    late.store(true, Ordering::SeqCst);
                }
                if request.contains("/models") {
                    let body = r#"{"data":[{"id":"mock-model"}]}"#;
                    let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                    return;
                }
                let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {{\"choices\":[{{\"index\":0,\"delta\":{{\"role\":\"assistant\",\"content\":\"part \"}},\"finish_reason\":null}}]}}\n\n");
                let _ = stream.flush();
                std::thread::sleep(Duration::from_secs(2));
                let _ = write!(stream, "data: {{\"choices\":[{{\"index\":0,\"delta\":{{\"content\":\"done\"}},\"finish_reason\":\"stop\"}}]}}\n\ndata: [DONE]\n\n");
            });
        }
    });
    url
}

#[test]
fn an_injected_prompt_keeps_the_run_open_between_its_turns() {
    let root = std::env::temp_dir().join(format!("connect-continues-{}", uuid::Uuid::new_v4().simple()));
    let (ws, home) = (root.join("ws"), root.join("home"));
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    let (release, released) = mpsc::channel();
    let late = Arc::new(AtomicBool::new(false));
    let config = root.join("config.json");
    std::fs::write(&config, format!(r#"{{"engine":"openai-compat","baseUrl":"{}","model":"mock-model","mode":"auto","permissionMode":"workspaceWrite"}}"#, spawn_model(released, late.clone()))).unwrap();
    let control = root.join("control.json");

    let mut cmd = Command::new(env!("CARGO_BIN_EXE_connect-engine"));
    cmd.args(["run", "-", "--daemon", "--interactive-control", "--output-format", "webview", "--prompt-id", "p1"])
        .arg("--queue-control-file")
        .arg(&control)
        .arg("--cwd")
        .arg(&ws)
        .arg("--config")
        .arg(&config)
        .env("CONNECT_CODE_DATA_DIR", home.join("Connect Code"))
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
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = cmd.spawn().expect("spawn connect-engine");
    child.stdin.take().unwrap().write_all(b"first").unwrap();
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });

    let (mut edges, mut injected) = (Vec::new(), false);
    while let Ok(line) = rx.recv_timeout(Duration::from_secs(60)) {
        let Ok(message) = serde_json::from_str::<serde_json::Value>(&line) else { continue };
        match message["type"].as_str() {
            Some("streamChunk") if !injected => {
                injected = true;
                connect_engine::control::write_prompt_with_id(&control, "also this", "inject", None).unwrap();
            }
            Some("streamStart") => {
                edges.push("start");
                if injected {
                    let _ = release.send(());
                }
            }
            Some("streamEnd") if message["continues"] == true => edges.push("continues"),
            Some("streamEnd") => {
                edges.push("end");
                break;
            }
            _ => {}
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    let _ = std::fs::remove_dir_all(&root);
    assert_eq!(edges, ["start", "continues", "start", "end"]);
    assert!(!late.load(Ordering::SeqCst), "이어지는 차례의 streamStart 는 모델의 답을 기다리지 않고 나온다");
}

// ---------------------------------------------------------------- 중지와 대기 중인 "지금 반영"

/// 도구 호출 한 번짜리 답.
fn tool_answer(name: &str, args: serde_json::Value) -> String {
    let call = serde_json::json!({ "index": 0, "id": "call-1", "type": "function", "function": { "name": name, "arguments": args.to_string() } });
    let chunk = serde_json::json!({ "choices": [{ "index": 0, "delta": { "role": "assistant", "tool_calls": [call] }, "finish_reason": "tool_calls" }] });
    format!("data: {chunk}\n\ndata: [DONE]\n\n")
}

fn text_answer(text: &str) -> String {
    let chunk = serde_json::json!({ "choices": [{ "index": 0, "delta": { "role": "assistant", "content": text }, "finish_reason": "stop" }] });
    format!("data: {chunk}\n\ndata: [DONE]\n\n")
}

/// 받은 대화 요청을 `seen` 에 모으고 `script(번째)` 로 답하는 모의 서버. `None` 은 첫 조각만 보내고 5초 머문다.
fn spawn_scripted(seen: Arc<Mutex<Vec<String>>>, script: fn(usize) -> Option<String>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://127.0.0.1:{}/v1", listener.local_addr().unwrap().port());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let seen = seen.clone();
            std::thread::spawn(move || {
                let mut reader = BufReader::new(&mut stream);
                let (mut first, mut length, mut line) = (String::new(), 0usize, String::new());
                while reader.read_line(&mut line).unwrap_or(0) > 0 && line != "\r\n" {
                    if first.is_empty() {
                        first = line.clone();
                    }
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap_or(0);
                    }
                    line.clear();
                }
                let mut body = vec![0; length];
                let _ = reader.read_exact(&mut body);
                if first.contains("/models") || !first.starts_with("POST") {
                    let body = r#"{"data":[{"id":"mock-model"}]}"#;
                    let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                    return;
                }
                let index = {
                    let mut seen = seen.lock().unwrap();
                    seen.push(String::from_utf8_lossy(&body).into_owned());
                    seen.len() - 1
                };
                let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n");
                match script(index) {
                    Some(answer) => {
                        let _ = write!(stream, "{answer}");
                    }
                    None => {
                        let _ = write!(stream, "data: {{\"choices\":[{{\"index\":0,\"delta\":{{\"role\":\"assistant\",\"content\":\"part \"}},\"finish_reason\":null}}]}}\n\n");
                        let _ = stream.flush();
                        std::thread::sleep(Duration::from_secs(5));
                        let _ = write!(stream, "{}", text_answer("late"));
                    }
                }
            });
        }
    });
    url
}

struct Stopped {
    /// `start` · `continues` · `end`.
    edges: Vec<&'static str>,
    output: String,
    requests: Vec<String>,
    session: String,
    wrote_after_stop: bool,
}

/// `trigger` 종류의 첫 줄에서 "지금 반영" 을 보낸 뒤 `abort` 글로 멈춘다(빈 칸 = 중지 버튼). 실행이 끝나고 2초 동안
/// 더 일어나는 일까지 본다.
fn inject_then_stop(script: fn(usize) -> Option<String>, trigger: &str, abort: &str) -> Stopped {
    inject_then_stop_with_hook(script, None, trigger, abort)
}

/// `hook` 은 (이벤트, 명령). `trigger` 에 `훅:이벤트` 를 주면 그 훅이 돌기 시작할 때 멈춘다. 다른 때 멈췄는데 Stop 훅이
/// 돌기 시작하면 그 자리에서 엔진을 끝낸다 — 데스크톱은 중지 뒤 훅이 끝나기를 기다리지 않는다.
fn inject_then_stop_with_hook(script: fn(usize) -> Option<String>, hook: Option<(&str, &str)>, trigger: &str, abort: &str) -> Stopped {
    let root = std::env::temp_dir().join(format!("connect-stop-{}", uuid::Uuid::new_v4().simple()));
    let (ws, home) = (root.join("ws"), root.join("home"));
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let config = root.join("config.json");
    std::fs::write(&config, format!(r#"{{"engine":"openai-compat","baseUrl":"{}","model":"mock-model","mode":"run","permissionMode":"workspaceWrite","ui":{{"hideHookNotices":false}}}}"#, spawn_scripted(seen.clone(), script))).unwrap();
    if let Some((event, command)) = hook {
        let data = home.join("Connect Code");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("hooks.json"), serde_json::json!({ "hooks": { event: [{ "hooks": [{ "type": "command", "command": command }] }] } }).to_string()).unwrap();
    }
    let control = root.join("control.json");

    let mut cmd = Command::new(env!("CARGO_BIN_EXE_connect-engine"));
    cmd.args(["run", "-", "--daemon", "--interactive-control", "--output-format", "webview"])
        .arg("--queue-control-file")
        .arg(&control)
        .arg("--cwd")
        .arg(&ws)
        .arg("--config")
        .arg(&config)
        .env("CONNECT_CODE_DATA_DIR", home.join("Connect Code"))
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
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = cmd.spawn().expect("spawn connect-engine");
    child.stdin.take().unwrap().write_all(b"first").unwrap();
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });

    let (mut edges, mut output, mut stopped) = (Vec::new(), String::new(), false);
    let mut quiet = Duration::from_secs(60);
    while let Ok(line) = rx.recv_timeout(quiet) {
        output.push_str(&line);
        output.push('\n');
        let Ok(message) = serde_json::from_str::<serde_json::Value>(&line) else { continue };
        let hook_starts = |event: &str| message["type"] == "userMessage" && line.contains(&format!("({event})"));
        let now = trigger.strip_prefix("훅:").map_or(message["type"] == trigger, hook_starts);
        if stopped && hook.is_some() && hook_starts("stop") {
            break;
        }
        match message["type"].as_str() {
            Some(_) if now && !stopped => {
                stopped = true;
                connect_engine::control::write_prompt_with_id(&control, "also this", "inject", None).unwrap();
                // 승인 카드를 기다리는 읽기가 "지금 반영" 을 먼저 꺼내 가게 둔다.
                if trigger == "permissionRequest" {
                    std::thread::sleep(Duration::from_millis(800));
                }
                connect_engine::control::write_prompt_with_id(&control, abort, "abort-redirect", None).unwrap();
            }
            Some("streamStart") => edges.push("start"),
            Some("streamEnd") if message["continues"] == true => edges.push("continues"),
            Some("streamEnd") => {
                edges.push("end");
                quiet = Duration::from_secs(2);
            }
            _ => {}
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    let mut session = String::new();
    let mut folders = vec![home.join("Connect Code")];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            if entry.path().is_dir() {
                folders.push(entry.path());
            } else if entry.file_name() == "session.json" {
                session.push_str(&std::fs::read_to_string(entry.path()).unwrap_or_default());
            }
        }
    }
    let wrote_after_stop = ws.join("after-stop.txt").exists() || root.join("outside.txt").exists();
    let requests = seen.lock().unwrap().clone();
    let _ = std::fs::remove_dir_all(&root);
    Stopped { edges, output, requests, session, wrote_after_stop }
}

fn assert_nothing_ran(run: &Stopped) {
    assert_eq!(run.requests.len(), 1, "중지 뒤에는 모델을 다시 부르지 않는다: {:?}", run.edges);
    assert!(!run.wrote_after_stop, "중지 뒤에는 도구가 돌지 않는다");
    assert_eq!(run.edges, ["start", "end"], "{}", run.output);
    assert_eq!(run.session.matches("also this").count(), 1, "실행하지 않은 지시는 대화에 한 번 남는다: {}", run.session);
    assert!(run.session.contains("[중단됨]"), "{}", run.session);
    assert!(run.output.contains("대기 중이던 지시 1개") || run.output.contains("1 waiting instruction(s)"), "{}", run.output);
}

#[test]
fn stop_keeps_a_pending_injected_prompt_from_running() {
    let run = inject_then_stop(
        |n| match n {
            0 => None,
            1 => Some(tool_answer("write_file", serde_json::json!({ "path": "after-stop.txt", "content": "ran" }))),
            _ => Some(text_answer("done")),
        },
        "streamChunk",
        " ",
    );
    assert_nothing_ran(&run);
}

#[test]
fn stop_at_an_approval_card_does_not_run_the_injected_prompt() {
    let run = inject_then_stop(
        |n| match n {
            0 => Some(tool_answer("write_file", serde_json::json!({ "path": "../outside.txt", "content": "ran" }))),
            1 => Some(tool_answer("write_file", serde_json::json!({ "path": "after-stop.txt", "content": "ran" }))),
            _ => Some(text_answer("done")),
        },
        "permissionRequest",
        " ",
    );
    assert_nothing_ran(&run);
}

#[test]
fn a_stop_that_carries_a_new_instruction_still_runs_it() {
    for (trigger, script) in [
        ("streamChunk", (|n| if n == 0 { None } else { Some(text_answer("done")) }) as fn(usize) -> Option<String>),
        ("permissionRequest", |n| {
            if n == 0 {
                Some(tool_answer("write_file", serde_json::json!({ "path": "../outside.txt", "content": "ran" })))
            } else {
                Some(text_answer("done"))
            }
        }),
    ] {
        let run = inject_then_stop(script, trigger, "do this instead");
        assert!(run.requests.len() >= 2, "{trigger}: 새 지시가 실행돼야 한다 {:?} {}", run.edges, run.output);
        assert!(run.requests[1].contains("do this instead"), "{trigger}: {}", run.requests[1]);
        assert!(run.requests.iter().any(|r| r.contains("also this")), "{trigger}: 지금 반영한 지시도 그대로 실행한다");
        assert_eq!(run.edges.last(), Some(&"end"), "{trigger}: {}", run.output);
        assert!(!run.output.contains("대기 중이던 지시") && !run.output.contains("waiting instruction(s)"), "{trigger}");
    }
}

/// 49차 BUG-029 후속: 훅이 도는 동안의 중지도 기다리던 지시를 실행하지 않고, 대화에 남겼다는 말이 참이어야 한다.
#[test]
fn a_stop_around_hooks_neither_runs_nor_loses_the_injected_prompt() {
    let writes: fn(usize) -> Option<String> =
        |_| Some(tool_answer("write_file", serde_json::json!({ "path": "after-stop.txt", "content": "ran" })));
    let run = inject_then_stop_with_hook(writes, Some(("SessionStart", "sleep 5")), "훅:sessionStart", " ");
    assert!(run.requests.is_empty() && !run.wrote_after_stop, "시작 훅: {:?} {}", run.edges, run.output);
    assert_eq!(run.session.matches("also this").count(), 1, "시작 훅: {}", run.session);

    let answers: fn(usize) -> Option<String> = |n| match n {
        0 => Some(text_answer("answered")),
        _ => Some(tool_answer("write_file", serde_json::json!({ "path": "after-stop.txt", "content": "ran" }))),
    };
    let run = inject_then_stop_with_hook(answers, Some(("Stop", "sleep 5")), "훅:stop", " ");
    assert!(run.requests.len() == 1 && !run.wrote_after_stop, "끝 훅: {:?} {}", run.edges, run.output);
    assert_eq!(run.session.matches("also this").count(), 1, "끝 훅: {}", run.session);

    // 답이 오는 중에 멈추고, 끝 훅이 도는 사이 엔진이 끝난다.
    let run = inject_then_stop_with_hook(|_| None, Some(("Stop", "sleep 5")), "streamChunk", " ");
    assert_eq!(run.session.matches("also this").count(), 1, "훅 앞의 저장: {}", run.session);
    assert!(run.session.contains("[중단됨]"), "{}", run.session);
}

// ---------------------------------------------------------------- 실행 현황에 보이는 위임

/// plan/49 M-56: `delegate_task` 도 다른 하위 에이전트처럼 시작 · 진행 · 끝을 `agentRun` 으로 알린다 — 한 실행은 한 `runId` 다.
#[test]
fn a_delegation_is_reported_from_start_to_end() {
    let root = std::env::temp_dir().join(format!("connect-delegation-{}", uuid::Uuid::new_v4().simple()));
    let (ws, home) = (root.join("ws"), root.join("home"));
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(ws.join("note.txt"), "hello").unwrap();
    // 위임은 커밋이 있는 저장소에서만 된다.
    for args in [&["init", "-q"][..], &["add", "-A"], &["-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-qm", "init"]] {
        assert!(Command::new("git").arg("-C").arg(&ws).args(args).status().unwrap().success(), "{args:?}");
    }
    let seen = Arc::new(Mutex::new(Vec::new()));
    let url = spawn_scripted(seen.clone(), |n| match n {
        0 => Some(tool_answer("delegate_task", serde_json::json!({ "title": "look around", "agent_id": "explore", "prompt": "FIND THE NOTE" }))),
        1 => Some(tool_answer("glob", serde_json::json!({ "pattern": "*.txt" }))),
        2 => Some(text_answer("THE REPORT")),
        _ => Some(text_answer("done")),
    });
    let config = root.join("config.json");
    std::fs::write(&config, format!(r#"{{"engine":"openai-compat","baseUrl":"{url}","model":"mock-model","mode":"run","permissionMode":"workspaceWrite"}}"#)).unwrap();
    let run = |format: &str| {
        seen.lock().unwrap().clear();
        let out = Command::new(env!("CARGO_BIN_EXE_connect-engine"))
            .args(["run", "go", "--output-format", format])
            .arg("--cwd")
            .arg(&ws)
            .arg("--config")
            .arg(&config)
            .env("CONNECT_CODE_DATA_DIR", home.join("Connect Code"))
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
            .output()
            .expect("run connect-engine");
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let shown = run("webview");
    let runs: Vec<serde_json::Value> = shown.lines().filter_map(|l| serde_json::from_str(l).ok()).filter(|m: &serde_json::Value| m["type"] == "agentRun").collect();
    assert!(runs.len() >= 3, "{shown}");
    let (first, last) = (&runs[0], runs.last().unwrap());
    assert!(runs.iter().all(|r| r["runId"] == first["runId"] && r["name"] == "look around" && r["agentId"] == "explore"), "{runs:?}");
    assert_eq!((first["status"].as_str(), first["model"].as_str(), first["server"].as_str()), (Some("running"), Some("mock-model"), Some(url.as_str())));
    assert_eq!((first["objective"].as_str(), first["background"].as_bool()), (Some("FIND THE NOTE"), Some(false)));
    assert_eq!(last["status"], "done", "{last}");
    assert_eq!(last["tools"], serde_json::json!(["glob"]), "{last}");
    assert!(last["output"].as_str().unwrap().contains("THE REPORT"), "{last}");
    // 사람이 보는 터미널에는 내지 않는다.
    assert!(!run("tty").contains("agentRun"));
    let _ = std::fs::remove_dir_all(&root);
}
