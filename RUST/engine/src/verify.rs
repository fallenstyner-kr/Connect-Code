//! 완료 검증 — 원본 `src/engine/runtime` 의 `CompletionVerifier` 핵심.
//!
//! "완료"라고 보고하기 전에 설정된 검증 명령을 실제로 실행해 확인한다.
//! (과거 false-COMPLETE 버그 방지.) 명령이 없으면 검증을 건너뛴다.

use serde_json::{json, Value};
use std::path::Path;

/// 검증 결과.
pub struct VerifyOutcome {
    /// 검증을 실행했는지(명령이 있으면 true).
    pub ran: bool,
    /// 성공 여부 — `ran=false` 면 `true`(검증 없음 = 통과).
    pub ok: bool,
    /// 사람용 문구.
    pub message: String,
    /// 구조화 결과.
    pub result: Value,
}

/// 완료 검증기 — 검증 명령을 갖고 실행한다.
#[derive(Debug, Clone)]
pub struct CompletionVerifier {
    /// 검증 명령 목록 — 비어 있으면 검증을 안 한다.
    pub commands: Vec<String>,
}

impl CompletionVerifier {
    pub fn new(commands: Vec<String>) -> Self {
        CompletionVerifier {
            commands: commands
                .into_iter()
                .map(|c| c.trim().to_string())
                .filter(|c| !c.is_empty())
                .collect(),
        }
    }

    /// 설정 JSON(`verification.commands` 또는 `completionVerification.commands`)에서 만든다.
    pub fn from_settings(settings: &Value) -> Self {
        let cmds: Vec<String> = settings["verification"]["commands"]
            .as_array()
            .or_else(|| settings["completionVerification"]["commands"].as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();
        CompletionVerifier::new(cmds)
    }

    pub fn is_empty(&self) -> bool {
        self.commands.is_empty()
    }

    /// 검증 명령을 전부 실행한다. 하나라도 실패하면 `ok=false`.
    pub fn verify(&self, workspace: &Path) -> VerifyOutcome {
        self.verify_cancellable(workspace, None, None)
    }

    /// `verify` + 중지. 중지 신호를 받으면 도는 명령을 끊고 남은 명령은 실행하지 않는다.
    pub fn verify_cancellable(
        &self,
        workspace: &Path,
        control_file: Option<&Path>,
        cancel: Option<&tokio::sync::watch::Receiver<bool>>,
    ) -> VerifyOutcome {
        if self.commands.is_empty() {
            return VerifyOutcome {
                ran: false,
                ok: true,
                message: "no verification commands configured".into(),
                result: json!({ "commands": 0 }),
            };
        }
        let mut all_ok = true;
        let mut results = Vec::new();
        for cmd in &self.commands {
            let (code, stdout, stderr, aborted) = run_cmd(cmd, workspace, control_file, cancel);
            if code != 0 || aborted {
                all_ok = false;
            }
            results.push(json!({
                "command": cmd,
                "exitCode": code,
                "stdout": stdout,
                "stderr": stderr,
            }));
            if aborted {
                break;
            }
        }
        VerifyOutcome {
            ran: true,
            ok: all_ok,
            message: if all_ok {
                format!("{} verification command(s) passed", self.commands.len())
            } else {
                "verification failed".into()
            },
            result: json!({ "commands": results }),
        }
    }
}

/// SH-07(코드감사 2026-12-01): 검증 명령에 상한이 없었다 — 대화형 입력을 기다리거나
/// 끝나지 않는 명령(`cargo watch`처럼 포그라운드에 계속 떠 있는 것 등)을 설정하면
/// 영원히 멈췄다. CI 스타일 검증 명령이 보통 끝나는 시간보다 넉넉하게 10분을 둔다.
const VERIFY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(600);

/// (종료 코드, stdout, stderr, 중지됨)
fn run_cmd(
    command: &str,
    workspace: &Path,
    control_file: Option<&Path>,
    cancel: Option<&tokio::sync::watch::Receiver<bool>>,
) -> (i32, String, String, bool) {
    // SH-07: `.output()`은 타임아웃·취소 감시·자식 트리 정리가 없고 stdin 도 상속해
    // 대화형 입력을 기다리면 영원히 멈췄다. `tools::run_bash_streamed_cancellable`
    // (stdin 격리 + 타임아웃 + `ChildJobGuard`/`kill_process_tree`)로 바꾼다.
    let stream = crate::tools::run_bash_streamed_cancellable(
        command,
        workspace,
        VERIFY_TIMEOUT,
        control_file,
        cancel,
        &mut |_which, _line| {},
    );
    let mut stderr = stream.stderr.join("\n");
    if stream.timed_out {
        if !stderr.is_empty() {
            stderr.push('\n');
        }
        stderr.push_str(&format!("verification command timed out after {}s", VERIFY_TIMEOUT.as_secs()));
    }
    (stream.exit_code, stream.stdout.join("\n"), stderr, stream.aborted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_commands_means_pass() {
        let v = CompletionVerifier::new(vec![]);
        let out = v.verify(&std::env::temp_dir());
        assert!(!out.ran);
        assert!(out.ok);
    }

    #[test]
    fn from_settings_reads_commands() {
        let s = json!({ "verification": { "commands": ["echo ok", ""] } });
        let v = CompletionVerifier::from_settings(&s);
        assert_eq!(v.commands, vec!["echo ok".to_string()]);
    }

    #[test]
    fn verify_runs_command() {
        let v = CompletionVerifier::new(vec![if cfg!(windows) {
            "Write-Output ok".into()
        } else {
            "echo ok".into()
        }]);
        let out = v.verify(&std::env::temp_dir());
        assert!(out.ran);
        assert!(out.ok, "{}", out.message);
    }

    /// LOOP-2: 중지하면 끝까지 기다리지 않고, 남은 명령도 돌리지 않는다.
    #[test]
    fn a_stop_ends_the_running_command_and_skips_the_rest() {
        let slow = if cfg!(windows) { "Start-Sleep -Seconds 60" } else { "sleep 60" };
        let dir = std::env::temp_dir().join(format!("connect-verify-stop-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let (tx, rx) = tokio::sync::watch::channel(false);
        let stopper = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(1_500));
            let _ = tx.send(true);
            tx
        });
        let v = CompletionVerifier::new(vec![slow.into(), slow.into()]);
        let started = std::time::Instant::now();
        let out = v.verify_cancellable(&dir, None, Some(&rx));
        assert!(started.elapsed() < std::time::Duration::from_secs(30), "{:?}", started.elapsed());
        assert!(!out.ok);
        assert_eq!(out.result["commands"].as_array().unwrap().len(), 1, "{}", out.result);
        drop(stopper.join());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn verify_fails_on_nonzero() {
        let v = CompletionVerifier::new(vec![if cfg!(windows) {
            "exit 3".into()
        } else {
            "exit 3".into()
        }]);
        let out = v.verify(&std::env::temp_dir());
        assert!(out.ran);
        assert!(!out.ok);
    }

    #[test]
    fn sh07_a_command_that_waits_on_stdin_does_not_hang_the_run() {
        // SH-07(코드감사 2026-12-01): 예전 `.output()`은 stdin 을 상속해, 대화형 입력을
        // 기다리는 검증 명령을 설정하면 영원히 멈췄다. stdin 을 격리하면 즉시 EOF 를
        // 받아 바로 끝난다 — `VERIFY_TIMEOUT`(10분) 까지 기다릴 필요가 없다는 것으로
        // 확인한다(시간 안에 끝나지 않으면 이 시험 자체가 그만큼 멈춰 실패를 드러낸다).
        let cmd = if cfg!(windows) {
            "[Console]::In.ReadLine() | Out-Null; Write-Output done"
        } else {
            "read line; echo done"
        };
        let v = CompletionVerifier::new(vec![cmd.to_string()]);
        let started = std::time::Instant::now();
        let out = v.verify(&std::env::temp_dir());
        let elapsed = started.elapsed();
        assert!(out.ran);
        assert!(elapsed < std::time::Duration::from_secs(10), "took {elapsed:?} — stdin must be isolated, not inherited");
    }
}
