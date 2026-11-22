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
            let out = run_cmd(cmd, workspace);
            match out {
                Ok((code, stdout, stderr)) => {
                    if code != 0 {
                        all_ok = false;
                    }
                    results.push(json!({
                        "command": cmd,
                        "exitCode": code,
                        "stdout": stdout,
                        "stderr": stderr,
                    }));
                }
                Err(e) => {
                    all_ok = false;
                    results.push(json!({ "command": cmd, "error": e.to_string() }));
                }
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

fn run_cmd(command: &str, workspace: &Path) -> Result<(i32, String, String), std::io::Error> {
    let is_windows = cfg!(windows);
    let output = if is_windows {
        std::process::Command::new("powershell")
            .arg("-NoProfile")
            .arg("-Command")
            .arg(command)
            .current_dir(workspace)
            .output()?
    } else {
        std::process::Command::new("sh")
            .arg("-c")
            .arg(command)
            .current_dir(workspace)
            .output()?
    };
    Ok((
        output.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    ))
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
}
