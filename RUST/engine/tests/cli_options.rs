//! 명령줄 규칙 — 실제 `connect-engine` 바이너리를 띄워 확인한다(49차 BUG-113 · 116 · 118).
//! 데이터 · 로그 · 홈 폴더는 모두 임시 폴더이고, 모델 서버는 없다(`stub://`).

use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!("connect-cli-opt-{tag}-{}", uuid::Uuid::new_v4().simple()));
        for dir in ["ws", "home", "data"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        std::fs::write(root.join("data/config.json"), r#"{"baseUrl":"stub://cli","model":"mock-model"}"#).unwrap();
        Sandbox { root }
    }

    fn run(&self, args: &[&str]) -> Output {
        let home = self.root.join("home");
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_connect-engine"));
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("CONNECT") {
                cmd.env_remove(key);
            }
        }
        cmd.args(args)
            .current_dir(self.root.join("ws"))
            .env("CONNECT_CODE_DATA_DIR", self.root.join("data"))
            .env("CONNECT_CLAUDE_HOME", home.join(".claude"))
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .env("APPDATA", home.join("roaming"))
            .env("LOCALAPPDATA", home.join("local"))
            .stdin(Stdio::null())
            .output()
            .expect("run connect-engine")
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn an_unknown_command_prints_one_line_and_exits_with_2() {
    let sb = Sandbox::new("unknown");
    for args in [&["nonsense"][..], &["help", "nonsense"], &["nonsense", "--help"]] {
        let out = sb.run(args);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {}", text(&out.stderr));
        assert!(out.stdout.is_empty(), "{args:?}: {}", text(&out.stdout));
        assert_eq!(text(&out.stderr).trim().lines().count(), 1, "{args:?}: {}", text(&out.stderr));
    }
    for args in [&["help"][..], &["help", "run"], &["help", "doctor"], &["-h"]] {
        assert_eq!(sb.run(args).status.code(), Some(0), "{args:?}");
    }
}

#[test]
fn a_prompt_file_with_a_prompt_text_is_refused_before_anything_is_sent() {
    let sb = Sandbox::new("twice");
    let file = sb.root.join("prompt.txt");
    std::fs::write(&file, "from the file").unwrap();
    let file = file.to_string_lossy().into_owned();
    for extra in ["from the argument", "-"] {
        let out = sb.run(&["run", extra, "--prompt-file", &file]);
        assert_eq!(out.status.code(), Some(2), "{extra}: {}", text(&out.stderr));
        assert!(out.stdout.is_empty(), "{}", text(&out.stdout));
        assert!(text(&out.stderr).contains("--prompt-file"), "{}", text(&out.stderr));
    }
}

#[test]
fn sessions_list_prints_json_when_it_is_asked_for() {
    let sb = Sandbox::new("sessions");
    assert_eq!(sb.run(&["run", "hello"]).status.code(), Some(0));
    let table = sb.run(&["sessions", "list"]);
    assert!(text(&table.stdout).contains('\t'), "{}", text(&table.stdout));
    let asked = sb.run(&["sessions", "list", "--output-format", "json"]);
    let rows: serde_json::Value = serde_json::from_slice(&asked.stdout)
        .unwrap_or_else(|e| panic!("{e}: {}", text(&asked.stdout)));
    assert_eq!(rows.as_array().map(Vec::len), Some(1), "{rows}");
    assert!(rows[0]["id"].is_string() && rows[0]["file"].is_string(), "{rows}");
}

#[test]
fn an_unreachable_sub_agent_is_reported_on_stderr() {
    let sb = Sandbox::new("subagent");
    let agents = serde_json::json!({
        "enabled": true,
        "sub_agents": [{
            "id": "helper", "name": "helper-agent", "execution_mode": "ALWAYS_ON", "execution_stage": "PRE_PROCESS",
            "max_retries": 0,
            "server": { "provider_type": "openai_compatible", "base_url": "http://127.0.0.1:1/v1", "model_id": "m",
                        "inherit_main": false, "timeout_sec": 5 }
        }]
    });
    std::fs::write(sb.root.join("data/agents_config.json"), agents.to_string()).unwrap();
    for format in ["json", "tty"] {
        let out = sb.run(&["run", "hello", "--output-format", format]);
        let errors = text(&out.stderr);
        assert!(errors.contains("helper-agent"), "{format}: {errors}");
    }
}

#[test]
fn models_says_in_the_chosen_language_that_the_server_refused_the_connection() {
    let sb = Sandbox::new("models-refused");
    for (language, wanted) in [("ko", ["모델 목록을 가져오지 못했습니다", "연결을 거부했습니다"]), ("en", ["Could not get the model list", "refused the connection"])] {
        let config = serde_json::json!({ "baseUrl": "http://127.0.0.1:1/v1", "model": "m", "language": language });
        std::fs::write(sb.root.join("data/config.json"), config.to_string()).unwrap();
        let out = sb.run(&["models"]);
        assert_ne!(out.status.code(), Some(0));
        let errors = text(&out.stderr);
        assert!(wanted.iter().all(|part| errors.contains(part)), "{language}: {errors}");
    }
}

#[test]
fn a_wrong_option_is_refused_in_the_chosen_language() {
    let sb = Sandbox::new("option-language");
    for (args, ko, en) in [
        (&["run", "hello", "--nonsense"][..], "알 수 없는 옵션입니다: --nonsense", "Unknown option: --nonsense"),
        (&["run", "hello", "--base-url", ""], "--base-url 에 값이 없습니다", "Missing value for --base-url"),
        (&["models", "--base-url", "localhost:1234"], "올바른 주소가 아닙니다: localhost:1234", "Invalid URL for --base-url: localhost:1234"),
        (&["run", "hello", "--temperature", "9"], "0~2 범위의 숫자여야 합니다", "expected a finite number in [0, 2]"),
    ] {
        for (language, wanted) in [("ko", ko), ("en", en)] {
            let config = serde_json::json!({ "baseUrl": "stub://cli", "model": "m", "language": language });
            std::fs::write(sb.root.join("data/config.json"), config.to_string()).unwrap();
            let out = sb.run(args);
            assert_eq!(out.status.code(), Some(2), "{args:?}");
            assert!(text(&out.stderr).contains(wanted), "{language} {args:?}: {}", text(&out.stderr));
        }
        // 설정이 "자동"이면 호스트가 알려 준 언어다.
        std::fs::write(sb.root.join("data/config.json"), r#"{"baseUrl":"stub://cli","model":"m"}"#).unwrap();
        let out = sb.run(&[args, &["--host-language", "ko-KR"]].concat());
        assert!(text(&out.stderr).contains(ko), "{args:?}: {}", text(&out.stderr));
    }
}
