//! 호스트 환경 — 원본 `src/engine/runtime/createRuntimeEnvironment.ts` 의 핵심.
//!
//! 세 호스트(VS Code extension · CLI · 데스크톱)가 공유하는 런타임 환경을
//! Rust 로 재구성한다. 원본의 VS Code C# 호스트는 Node/C# 기반이라 직접
//! 이식할 수 없으므로, **엔진 프로세스를 시작·관제하고 조종 파일로
//! 통신하는 호스트 계층**을 `host.rs` 로 구현한다.
//!
//! - `EngineHost` — `connect-engine run` 프로세스 스폰, stdout(웹뷰 JSONL) 읽기,
//!   조종 파일(prompts/responses) 쓰기, 중단.
//! - 원본 `EngineLocator`(엔진 바이너리 탐색) · `ControlFile`(조종) ·
//!   `EngineStderr`(stderr 수집) 에 대응.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};

/// 엔진 바이너리 이름 — 원본 `EngineLocator`.
pub const ENGINE_BIN: &str = "connect-engine";

/// 호스트가 만드는 파일 이름(워크스페이스 루트 기준).
pub const CONTROL_FILE: &str = "control.json";
pub const SESSION_FILE: &str = "session.json";

/// 엔진 프로세스 관제 — 원본 `createRuntimeEnvironment` + `EngineStderr`.
///
/// 현재(2026-12-03) 엔진·데스크톱 어디에서도 실제로 쓰지 않는다(테스트만) — 언젠가 연결될
/// 때 바로 쓸 수 있도록 E-7(QA 3차) 결함 두 개를 고쳐 두었다.
pub struct EngineHost {
    workspace: PathBuf,
    child: Option<Child>,
    /// stdout 줄 읽기 — **하나의** `BufReader` 를 계속 쓴다. E-7: 예전엔 `next_line` 마다 새로
    /// 만들어, 앞 호출의 버퍼에 이미 읽혀 있던 줄이 버려졌다.
    stdout: Option<BufReader<ChildStdout>>,
    /// stderr 수집 — 원본 `EngineStderr`. 백그라운드 스레드가 채운다.
    stderr: Arc<Mutex<String>>,
}

impl EngineHost {
    /// `workspace` 에서 엔진을 준비한다(아직 시작 안 함).
    pub fn new(workspace: impl Into<PathBuf>) -> Self {
        EngineHost {
            workspace: workspace.into(),
            child: None,
            stdout: None,
            stderr: Arc::new(Mutex::new(String::new())),
        }
    }

    /// 지금까지 모은 엔진 stderr.
    pub fn stderr(&self) -> String {
        self.stderr.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// 띄운 자식을 넘겨받는다 — stdout 리더를 만들고 stderr 는 스레드에서 모은다.
    /// E-7(QA 3차 2026-12-03): 예전 `start` 는 stderr 를 EOF 까지(=엔진이 끝날 때까지) 그 자리에서
    /// 읽어 돌아오지 않았고, 그 사이 stdout 파이프가 차면 엔진과 서로 기다리며 멈출 수 있었다.
    fn adopt(&mut self, mut child: Child) {
        self.stdout = child.stdout.take().map(BufReader::new);
        let buf = Arc::new(Mutex::new(String::new()));
        self.stderr = Arc::clone(&buf);
        if let Some(stderr) = child.stderr.take() {
            std::thread::spawn(move || {
                crate::tools::read_console_lines(stderr, |line| {
                    let mut b = buf.lock().unwrap_or_else(|e| e.into_inner());
                    b.push_str(&line);
                    b.push('\n');
                    true
                });
            });
        }
        self.child = Some(child);
    }

    fn control_file(&self) -> PathBuf {
        self.workspace.join(CONTROL_FILE)
    }

    fn session_file(&self) -> PathBuf {
        self.workspace.join(SESSION_FILE)
    }

    /// 엔진 바이너리 경로 — `engine_bin` 이 없으면 `PATH` 의 `connect-engine`.
    /// 원본 `EngineLocator.FindEngine`.
    pub fn engine_path(&self, engine_bin: Option<&Path>) -> PathBuf {
        match engine_bin {
            Some(p) if p.exists() => p.to_path_buf(),
            _ => PathBuf::from(ENGINE_BIN),
        }
    }

    /// `prompt` 로 엔진을 시작한다 — 원본 `startEngine`.
    /// stdout 은 웹뷰 JSONL(호스트가 전파). stderr 는 수집.
    pub fn start(
        &mut self,
        engine_bin: Option<&Path>,
        prompt: &str,
        config: Option<&Path>,
    ) -> std::io::Result<()> {
        // 실행 시작 직전에 낡은 조종/세션 정리 — 원본 `ClearStale`.
        crate::control::clear_stale(&self.control_file());
        let mut cmd = Command::new(self.engine_path(engine_bin));
        // 콘솔 서브시스템 엔진 바이너리를 띄울 때 창이 깜빡이지 않게 — `safe_git.rs`·
        // `lsp.rs`·`desktop/src/workspace_ops.rs::hide_console_window` 와 같은 관례.
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        if crate::session::is_cargo_test_process() {
            cmd.env(
                crate::session::DATA_DIR_VAR,
                crate::session::test_default_data_root(),
            );
            if crate::session::log_dir_override().is_none() {
                cmd.env_remove(crate::session::LOG_DIR_VAR);
            }
        }
        cmd.arg("run")
            .arg(prompt)
            .arg("--cwd")
            .arg(&self.workspace)
            .arg("--session")
            .arg(self.session_file())
            .arg("--queue-control-file")
            .arg(self.control_file())
            .arg("--output-format")
            .arg("webview")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(c) = config {
            cmd.arg("--config").arg(c);
        }
        let child = cmd.spawn()?;
        // stderr 수집 — 원본 `EngineStderr`. 스레드에서 모으고 여기서는 바로 돌아온다 (E-7).
        self.adopt(child);
        Ok(())
    }

    /// 후속 프롬프트 — 원본 `WritePrompt`(queue).
    pub fn prompt(&self, text: &str) -> std::io::Result<()> {
        crate::control::write_prompt(&self.control_file(), text, "queue")
    }

    /// 조향 — `inject` · `abort-redirect`.
    pub fn steer(&self, text: &str, mode: &str) -> std::io::Result<()> {
        crate::control::write_prompt(&self.control_file(), text, mode)
    }

    /// 중단 — 원본 `WriteAbort`.
    pub fn stop(&self) -> std::io::Result<()> {
        crate::control::write_abort(&self.control_file())
    }

    /// 승인 응답 — 원본 `WritePermissionResponse`.
    pub fn approve(&self, request_id: &str, approved: bool) -> std::io::Result<()> {
        crate::control::write_permission_response(&self.control_file(), request_id, approved, "", false)
    }

    /// 질문 응답 — 원본 `WriteQuestionResponse`.
    pub fn answer(&self, question_id: &str, answer: &str) -> std::io::Result<()> {
        crate::control::write_question_response(&self.control_file(), question_id, answer)
    }

    /// 엔진 종료(프로세스 kill).
    pub fn kill(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        self.stdout = None;
    }

    /// 실행 중인가.
    pub fn is_running(&mut self) -> bool {
        match &mut self.child {
            Some(c) => matches!(c.try_wait(), Ok(None)),
            None => false,
        }
    }

    /// stdout 한 줄(웹뷰 JSONL) — `None` 이면 스트림 끝.
    pub fn next_line(&mut self) -> Option<String> {
        let reader = self.stdout.as_mut()?;
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) => None,
            Ok(_) => Some(line),
            Err(_) => None,
        }
    }

    /// 상태 요약 — 진단용.
    pub fn status(&self) -> Value {
        json!({
            "workspace": self.workspace.to_string_lossy(),
            "running": self.child.is_some(),
            "stderr": crate::exec_log::redact_secrets(&self.stderr()),
        })
    }
}

impl Drop for EngineHost {
    fn drop(&mut self) {
        self.kill();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_paths_are_under_workspace() {
        let dir = std::env::temp_dir().join(format!("connect-host-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let h = EngineHost::new(&dir);
        assert_eq!(h.control_file(), dir.join(CONTROL_FILE));
        assert_eq!(h.session_file(), dir.join(SESSION_FILE));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn host_writes_prompt_to_inbox() {
        let dir = std::env::temp_dir().join(format!("connect-host2-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let mut h = EngineHost::new(&dir);
        h.prompt("hello").unwrap();
        let inbox = crate::control::inbox_for(&h.control_file());
        let files: Vec<_> = std::fs::read_dir(&inbox)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .collect();
        assert_eq!(files.len(), 1);
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&files[0]).unwrap()).unwrap();
        assert_eq!(v["prompts"][0]["text"], "hello");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn host_stop_writes_abort() {
        let dir = std::env::temp_dir().join(format!("connect-host3-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let mut h = EngineHost::new(&dir);
        h.stop().unwrap();
        let inbox = crate::control::inbox_for(&h.control_file());
        let files: Vec<_> = std::fs::read_dir(&inbox)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .collect();
        assert_eq!(files.len(), 1);
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&files[0]).unwrap()).unwrap();
        assert_eq!(v["prompts"][0]["mode"], "abort-redirect");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 테스트용 셸 자식 — stdout/stderr 파이프.
    fn spawn_shell(script: &str) -> Child {
        let mut cmd = if cfg!(windows) {
            let mut c = Command::new("powershell");
            c.arg("-NoProfile").arg("-Command").arg(script);
            c
        } else {
            let mut c = Command::new("sh");
            c.arg("-c").arg(script);
            c
        };
        cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        cmd.spawn().expect("spawn test shell")
    }

    /// E-7(QA 3차 2026-12-03): 두 줄이 한 번에 쓰이면 첫 `next_line` 의 버퍼에 둘 다 들어온다.
    /// 예전엔 호출마다 새 `BufReader` 를 만들어 두 번째 줄이 버려졌다.
    #[test]
    fn e7_next_line_keeps_buffered_lines_between_calls() {
        let dir = std::env::temp_dir().join(format!("connect-host-e7a-{}", uuid::Uuid::new_v4()));
        let mut h = EngineHost::new(&dir);
        let script = if cfg!(windows) {
            "[Console]::Out.Write(\"line1`nline2`n\"); [Console]::Out.Flush()"
        } else {
            "printf 'line1\\nline2\\n'"
        };
        h.adopt(spawn_shell(script));
        let first = h.next_line().map(|l| l.trim_end().to_string());
        let second = h.next_line().map(|l| l.trim_end().to_string());
        assert_eq!(first.as_deref(), Some("line1"));
        assert_eq!(second.as_deref(), Some("line2"), "the buffered second line was dropped");
        h.kill();
    }

    /// E-7: 시작은 엔진이 끝날 때까지 기다리지 않는다 — stderr 는 스레드가 모은다.
    /// 예전 `start` 는 stderr EOF(=자식 종료)까지 그 자리에서 막혔다.
    #[test]
    fn e7_adopt_returns_immediately_and_collects_stderr_in_background() {
        let dir = std::env::temp_dir().join(format!("connect-host-e7b-{}", uuid::Uuid::new_v4()));
        let mut h = EngineHost::new(&dir);
        let script = if cfg!(windows) {
            "[Console]::Error.WriteLine('engine-warning'); [Console]::Error.Flush(); Start-Sleep -Seconds 10"
        } else {
            "echo engine-warning 1>&2; sleep 10"
        };
        let started = std::time::Instant::now();
        h.adopt(spawn_shell(script));
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "adopt blocked for {:?}",
            started.elapsed()
        );
        assert!(h.is_running());
        let mut seen = false;
        for _ in 0..100 {
            if h.stderr().contains("engine-warning") {
                seen = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        h.kill();
        assert!(seen, "stderr was not collected: {:?}", h.stderr());
    }

    #[test]
    fn engine_path_falls_back_to_name() {
        let dir = std::env::temp_dir().join(format!("connect-host4-{}", uuid::Uuid::new_v4()));
        let h = EngineHost::new(&dir);
        assert_eq!(h.engine_path(None), PathBuf::from(ENGINE_BIN));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
