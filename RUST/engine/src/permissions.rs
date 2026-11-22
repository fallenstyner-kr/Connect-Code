//! 권한 정책 — 원본 `src/engine/permissions/` 의 핵심.
//!
//! - `SensitivePath` — 민감 경로 판정(`.git/`, `.env*`, 키 파일, `.pem`/`.key`/`.p12`/`.pfx`).
//! - `CriticalActionClassifier` — bash 커맨드 위험도 분류.
//! - `NonInteractiveEnvironment` — CI/CD · 비대화형 환경 감지.
//! - `PermissionPolicy` — 도구 호출마다 allow/deny/ask 판정.

use serde_json::Value;
use std::path::Path;

// ---------------------------------------------------------------- 민감 경로

/// 민감 경로 규칙 버전 — 원본 `SENSITIVE_PATH_RULES_VERSION`.
pub const SENSITIVE_PATH_RULES_VERSION: &str = "sensitive-path/1";

/// 민감 경로 옵션.
#[derive(Debug, Clone, Copy, Default)]
pub struct SensitivePathOptions {
    /// 대소문자 무시 — win32/macOS 파일시스템.
    pub case_insensitive: bool,
}

/// `rel`(작업공간 기준 `/` 구분 상대 경로) 이 민감한지.
///
/// 매치 규칙:
/// - `.git/` (`.github/` 제외)
/// - `.env*` (`.env.example` · `.env.sample` 제외)
/// - 키 파일: `id_rsa`, `id_ed25519`, `id_ecdsa`, `id_dsa`
/// - `.pem` · `.key` · `.p12` · `.pfx` 확장자
pub fn is_sensitive_relative_path(rel: &str, opts: SensitivePathOptions) -> bool {
    let p = if opts.case_insensitive {
        rel.to_lowercase()
    } else {
        rel.to_string()
    };
    let p = p.trim_start_matches("./");

    // `.git/` — `.github/` 제외.
    if p == ".git" || p.starts_with(".git/") {
        return true;
    }
    // `.env*` — `.env.example` · `.env.sample` 제외.
    if p.starts_with(".env") {
        let base = p.split('/').next().unwrap_or(&p);
        if base == ".env"
            || (base.starts_with(".env.")
                && !base.ends_with(".example")
                && !base.ends_with(".sample"))
        {
            return true;
        }
    }
    // 키 파일.
    let base = p.rsplit('/').next().unwrap_or(&p);
    if matches!(
        base,
        "id_rsa" | "id_ed25519" | "id_ecdsa" | "id_dsa" | "id_rsa.pub" | "id_ed25519.pub"
    ) {
        return true;
    }
    // 확장자.
    if p.ends_with(".pem")
        || p.ends_with(".key")
        || p.ends_with(".p12")
        || p.ends_with(".pfx")
    {
        return true;
    }
    false
}

/// 쓰기 대상 추출 — `path` · `from` · `to` · `paths` · patch 의 `+++ b/…`.
pub fn write_targets_of(input: &Value) -> Vec<String> {
    let mut out = Vec::new();
    for k in ["path", "from", "to"] {
        if let Some(s) = input.get(k).and_then(|v| v.as_str()) {
            out.push(s.to_string());
        }
    }
    if let Some(arr) = input.get("paths").and_then(|v| v.as_array()) {
        for v in arr {
            if let Some(s) = v.as_str() {
                out.push(s.to_string());
            }
        }
    }
    // patch_file — `+++ b/…` 줄.
    if let Some(patch) = input.get("patch").and_then(|v| v.as_str()) {
        for line in patch.lines() {
            if let Some(rest) = line.strip_prefix("+++ ") {
                let t = rest.trim().trim_start_matches("b/").to_string();
                if !t.is_empty() && t != "/dev/null" {
                    out.push(t);
                }
            }
        }
    }
    out
}

/// `input` 의 쓰기 대상 중 민감한 경로가 있는지.
pub fn is_sensitive_write_target(input: &Value, cwd: &Path) -> bool {
    for target in write_targets_of(input) {
        let rel = target
            .replace('\\', "/")
            .trim_start_matches('/')
            .to_string();
        if is_sensitive_relative_path(&rel, SensitivePathOptions::default()) {
            return true;
        }
    }
    false
}

// ---------------------------------------------------------------- 확인이 필요한 동작 (AUTO 에서도 묻는다)

/// 삭제 명령인가 — `rm` · `del` · `erase` · `rmdir` · `rd` · `Remove-Item`(`ri`) · `unlink` ·
/// `git clean` · `git rm` · 스크립트의 삭제 호출. 단어 경계로 본다(`format` 안의 `rm` 은 아니다).
pub fn is_delete_command(command: &str) -> bool {
    let cmd = command.to_lowercase();
    const CALLS: &[&str] = &[
        "git clean", "git rm", "rmtree", "os.remove", "os.unlink", "unlinksync", "rmsync",
        "::delete(", "remove-item", "clear-content", "clear-recyclebin",
    ];
    if CALLS.iter().any(|c| cmd.contains(c)) {
        return true;
    }
    const WORDS: &[&str] = &["rm", "del", "erase", "rmdir", "rd", "ri", "unlink", "shred"];
    let found = command_words(&cmd).any(|(word, at_start)| at_start && WORDS.contains(&word));
    found
}

/// 명령줄을 낱말로 — `(낱말, 명령 자리인가)`. 명령 자리는 줄 처음과 `;` `|` `&` `(` 뒤.
fn command_words(cmd: &str) -> impl Iterator<Item = (&str, bool)> {
    let mut at_start = true;
    cmd.split(|c: char| c.is_whitespace()).filter(|w| !w.is_empty()).flat_map(move |raw| {
        let mut out = Vec::new();
        for (i, piece) in raw.split(|c| matches!(c, ';' | '|' | '&' | '(')).enumerate() {
            if i > 0 {
                at_start = true;
            }
            if piece.is_empty() {
                continue;
            }
            // `sudo rm` · `cmd /c del` 처럼 앞에 붙는 낱말은 명령 자리를 유지한다.
            let keeps_start = matches!(piece, "sudo" | "cmd" | "/c" | "call" | "exec" | "command" | "xargs");
            out.push((piece, at_start));
            at_start = keeps_start && at_start;
        }
        out
    })
}

/// bash 명령이 작업공간 **밖**에 쓰는 것으로 보이는가 (최선의 추정).
/// 쓰기 · 삭제 명령일 때, 절대 경로 · `~` · `..` 로 시작하는 인자 중 작업공간 밖인 것이 있으면 참.
pub fn bash_touches_outside(command: &str, cwd: &Path) -> bool {
    let lane = classify_command(command).lane;
    if lane == "safe" && !is_delete_command(command) {
        return false;
    }
    command
        .split(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '>' | ';' | '|' | '&' | '(' | ')' | '='))
        .filter(|t| !t.is_empty())
        .any(|token| {
            let t = token.replace('\\', "/");
            let bytes = t.as_bytes();
            let drive = bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'/';
            if t.starts_with("~/") || t == "~" || t.starts_with("$home") || t.starts_with("$HOME") || t.starts_with("$env:") {
                return true;
            }
            // `/c` · `/f` 같은 cmd 스위치는 경로가 아니다.
            let unix_abs = t.starts_with('/') && t.len() > 3 && t[1..].contains('/');
            if drive || unix_abs || t.starts_with("../") || t == ".." || t.contains("/../") {
                return !crate::workspace_guard::is_within_workspace(cwd, Path::new(token));
            }
            false
        })
}

/// AUTO · RUN 모드에서도 **사람에게 묻는** 동작인가 — 삭제와 작업공간 밖 쓰기.
/// (2026-11-16 사용자 결정: AUTO 는 유지하되 이 둘만 묻는다.) 사유를 돌려준다.
pub fn confirmation_reason(spec_permission: &str, input: &Value, cwd: &Path) -> Option<&'static str> {
    match spec_permission {
        "execute" => {
            let cmd = input["command"].as_str().unwrap_or("");
            if is_delete_command(cmd) {
                Some("삭제 명령")
            } else if bash_touches_outside(cmd, cwd) {
                Some("작업공간 밖 경로에 쓰는 명령")
            } else {
                None
            }
        }
        "write" | "write-light" => write_targets_of(input)
            .iter()
            .any(|t| !crate::workspace_guard::is_within_workspace(cwd, Path::new(t)))
            .then_some("작업공간 밖 경로에 쓰기"),
        _ => None,
    }
}

// ---------------------------------------------------------------- bash 분류

/// bash 분류 결과.
#[derive(Debug, Clone)]
pub struct CriticalAction {
    pub critical: bool,
    pub lane: String,
    pub reason: String,
}

/// bash 커맨드를 위험도로 분류한다.
///
/// lane: `safe` · `write` · `execute` · `critical` · `outside_workspace`
pub fn classify_command(command: &str) -> CriticalAction {
    let cmd = command.to_lowercase();

    // critical — 시스템 파괴 · 포맷 · 부트.
    const CRITICAL: &[&str] = &[
        "rm -rf /", "rm -rf ~", "rm -rf $home", "rm -fr /", "rm -fr ~",
        "format c:", "format d:", "mkfs", "dd if=", ":(){", "shutdown", "reboot",
        "drop database", "drop table", "del /f /s /q c:\\", "rmdir /s /q c:\\",
        "del /", "rmdir /s",
    ];
    if CRITICAL.iter().any(|d| cmd.contains(d)) {
        return CriticalAction {
            critical: true,
            lane: "critical".into(),
            reason: "시스템 파괴 · 포맷 · 부트 명령".into(),
        };
    }

    // critical — 작업공간 밖 쓰기.
    const OUTSIDE: &[&str] = &[
        "rm -rf", "rm -fr", "del /f", "rmdir /s",
    ];
    if OUTSIDE.iter().any(|d| cmd.contains(d)) {
        return CriticalAction {
            critical: true,
            lane: "critical".into(),
            reason: "재귀 삭제 명령".into(),
        };
    }

    // execute — 셸 · 스크립트 실행.
    const EXECUTE: &[&str] = &[
        "powershell", "pwsh", "bash -c", "sh -c", "cmd /c",
        "node -e", "python -c", "python3 -c", "ruby -e",
        "iex", "invoke-expression",
    ];
    if EXECUTE.iter().any(|d| cmd.contains(d)) {
        return CriticalAction {
            critical: false,
            lane: "execute".into(),
            reason: "스크립트 · 셸 실행".into(),
        };
    }

    // write — 파일 쓰기.
    const WRITE: &[&str] = &[
        " > ", " >> ", "set-content", "add-content", "out-file",
        "tee ", "cp ", "move ", "mv ", "copy ",
    ];
    if WRITE.iter().any(|d| cmd.contains(d)) {
        return CriticalAction {
            critical: false,
            lane: "write".into(),
            reason: "파일 쓰기".into(),
        };
    }

    CriticalAction {
        critical: false,
        lane: "safe".into(),
        reason: String::new(),
    }
}

// ---------------------------------------------------------------- 비대화형 환경

/// 비대화형 환경 감지 결과.
#[derive(Debug, Clone)]
pub struct NonInteractiveEnvironment {
    pub interactive: bool,
    pub signals: Vec<String>,
}

/// CI/CD · 비대화형 환경 감지 — 원본 `NonInteractiveEnvironment.ts` 의 신호 4종.
///
/// 신호: CI 환경변수, `CONNECT_NON_INTERACTIVE=1`, `CONNECT_BACKGROUND_WORKER=1`, **stdin 이 터미널이
/// 아님**, JSON 출력 모드. `stdin_is_tty`·`json_output` 은 호출자가 주입한다 (원본 `options`
/// 과 같은 규약 — 원본 시험이 값을 주입해 고정하는 자리다, QA BUG-003).
pub fn detect_non_interactive(stdin_is_tty: bool, json_output: bool) -> NonInteractiveEnvironment {
    let mut signals = Vec::new();
    for var in ["CI", "GITHUB_ACTIONS", "GITLAB_CI", "JENKINS_HOME", "TF_BUILD"] {
        if std::env::var(var).is_ok() {
            signals.push(var.to_string());
        }
    }
    if std::env::var("CONNECT_NON_INTERACTIVE").is_ok() {
        signals.push("CONNECT_NON_INTERACTIVE".into());
    }
    if std::env::var("CONNECT_BACKGROUND_WORKER").is_ok() {
        signals.push("CONNECT_BACKGROUND_WORKER".into());
    }
    if !stdin_is_tty {
        signals.push("no-tty".into());
    }
    if json_output {
        signals.push("json-output".into());
    }
    NonInteractiveEnvironment {
        interactive: signals.is_empty(),
        signals,
    }
}

// ---------------------------------------------------------------- 정책

/// 권한 판정.
#[derive(Debug, Clone, PartialEq)]
pub enum PolicyDecision {
    Allow,
    Deny,
    Ask,
}

/// 권한 정책 — 원본 `PermissionPolicy` 의 핵심.
pub struct PermissionPolicy {
    /// 권한 모드.
    pub permission_mode: crate::config::PermissionMode,
    /// 실행 모드.
    pub run_mode: crate::config::RunMode,
    /// 비대화형 환경.
    pub non_interactive: NonInteractiveEnvironment,
    /// `permissions.nonInteractive.defaultAction` — 원본 설치 기본값은 `auto` 다.
    pub default_action: String,
    /// `--interactive-control` (host-driven 일 때) — 원본 `pending`. 켜져 있으면
    /// **답을 받을 수 있는 자리**이므로 카드를 내고 기다린다 (Plan 137 D-3).
    pub interactive_control: bool,
}

impl PermissionPolicy {
    /// 기존 호출자(시험 10곳 포함) 는 주입 없이 쓴다 — 원본도 주입 값이 없으면 interactive 다.
    pub fn new(
        permission_mode: crate::config::PermissionMode,
        run_mode: crate::config::RunMode,
    ) -> Self {
        PermissionPolicy {
            permission_mode,
            run_mode,
            non_interactive: detect_non_interactive(true, false),
            default_action: "auto".into(),
            interactive_control: false,
        }
    }

    /// 런타임용 — 주입 규약은 원본 `detectNonInteractiveEnvironment(options)` 와 같다
    /// (감지 값과 설정 값을 호출자가 넘긴다 — QA BUG-003).
    pub fn new_with(
        permission_mode: crate::config::PermissionMode,
        run_mode: crate::config::RunMode,
        stdin_is_tty: bool,
        json_output: bool,
        default_action: &str,
        interactive_control: bool,
    ) -> Self {
        PermissionPolicy {
            permission_mode,
            run_mode,
            non_interactive: detect_non_interactive(stdin_is_tty, json_output),
            default_action: default_action.to_string(),
            interactive_control,
        }
    }

    /// 도구 호출에 대한 판정.
    ///
    /// `spec_permission`: `read` · `write` · `execute` · `write-light` · `interactive` · `mcp`
    /// `input`: 도구 입력 JSON.
    /// `cwd`: 작업공간 루트.
    pub fn evaluate(
        &self,
        tool_name: &str,
        spec_permission: &str,
        input: &Value,
        cwd: &Path,
    ) -> PolicyDecision {
        // ① read · internal — 무조건 allow.
        if spec_permission == "read" || spec_permission == "internal" {
            return PolicyDecision::Allow;
        }
        // ② interactive — 항상 ask(권한이 아니라 질문).
        if spec_permission == "interactive" {
            return PolicyDecision::Ask;
        }
        // ③ readOnly 모드 — write/execute 는 deny, write-light 는 ask.
        if self.permission_mode == crate::config::PermissionMode::ReadOnly {
            return match spec_permission {
                "write-light" => PolicyDecision::Ask,
                _ => PolicyDecision::Deny,
            };
        }
        // ④ critical 분류 — bash execute.
        let action = if spec_permission == "execute" {
            let cmd = input["command"].as_str().unwrap_or("");
            Some(classify_command(cmd))
        } else {
            None
        };
        let critical = action.as_ref().map(|a| a.critical).unwrap_or(false);
        // ⑤ 민감 쓰기 대상 — write/execute.
        let sensitive = matches!(spec_permission, "write" | "execute")
            && is_sensitive_write_target(input, cwd);
        // ⑥ AUTO · RUN — non-critical · non-sensitive 는 allow.
        //    단, 삭제와 작업공간 밖 쓰기는 AUTO 에서도 묻는다 (QA BUG-007).
        let guarded = confirmation_reason(spec_permission, input, cwd).is_some();
        if self.run_mode.skips_non_critical_cards() && !critical && !sensitive && !guarded {
            return PolicyDecision::Allow;
        }
        // ⑦ dangerFullAccess — critical 만 ask (전체 권한을 고른 사용자에게는 삭제를 묻지 않는다).
        if self.permission_mode == crate::config::PermissionMode::DangerFullAccess {
            if critical || sensitive {
                return PolicyDecision::Ask;
            }
            return PolicyDecision::Allow;
        }
        // ⑧ 비대화형 — 원본 `CliPermissionPrompter`: critical 은 genuine approval 이 없어
        // 거부, non-critical 은 `defaultAction` 으로 결정한다 (설치 기본값 auto = 승인).
        if !self.non_interactive.interactive {
            // 조종 채널이 켜져 있으면 사람이 답을 받을 수 있다 — 원본은 여기서 카드를 낸다
            // (Plan 137 D-3). 꺼져 있을 때만 기본값(deny · auto · fail-fast) 으로 결정한다.
            if self.interactive_control {
                return PolicyDecision::Ask;
            }
            if critical {
                return PolicyDecision::Deny;
            }
            return match self.default_action.as_str() {
                "auto" => PolicyDecision::Allow,
                _ => PolicyDecision::Deny,
            };
        }
        // ⑨ 그 외 — ask.
        PolicyDecision::Ask
    }
}

// ---------------------------------------------------------------- 프롬프터

/// 권한 프롬프터 — 원본 `PermissionPrompter`.
/// `Ask` 판정 시 **카드 페이로드**를 구성한다(웹뷰 `permission-request` 이벤트 본문).
/// 실제 대기(조종 파일 폴링 · 터미널 stdin)은 `agent.rs::check_permission` 이 배선한다.
#[derive(Debug, Clone, Copy, Default)]
pub struct PermissionPrompter;

impl PermissionPrompter {
    /// 카드 페이로드 — `requestId` · 도구 · 이유 · critical.
    pub fn card_payload(
        request_id: &str,
        tool: &str,
        input: &Value,
        critical: bool,
    ) -> Value {
        let reason = format!("{tool} {input}");
        Value::Object({
            let mut m = serde_json::Map::new();
            m.insert("type".into(), Value::String("permission-request".into()));
            m.insert("requestId".into(), Value::String(request_id.into()));
            m.insert("tool".into(), Value::String(tool.into()));
            m.insert("reason".into(), Value::String(reason));
            m.insert("input".into(), input.clone());
            m.insert("critical".into(), Value::Bool(critical));
            m
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delete_commands_are_recognized() {
        for c in ["rm a.txt", "Remove-Item notes.txt", "del a.txt", "cd x; rm -r y", "ls | xargs rm",
                  "cmd /c del a.txt", "git clean -fd", "python -c \"import os; os.remove('a')\"", "rd /s tmp"] {
            assert!(is_delete_command(c), "{c}");
        }
        for c in ["echo hi > a.txt", "cargo fmt", "grep rm file.txt", "echo del", "ls", "git status", "npm run format"] {
            assert!(!is_delete_command(c), "{c}");
        }
    }

    #[test]
    fn auto_mode_asks_for_delete_and_outside_writes_only() {
        let dir = std::env::temp_dir().join(format!("connect-perm-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let outside = std::env::temp_dir().join("connect-outside.txt");
        let policy = PermissionPolicy::new(
            crate::config::PermissionMode::WorkspaceWrite,
            crate::config::RunMode::Auto,
        );
        let eval = |spec: &str, input: Value| policy.evaluate("t", spec, &input, &dir);
        // 평소 동작은 그대로 통과.
        assert_eq!(eval("execute", serde_json::json!({ "command": "echo hi > a.txt" })), PolicyDecision::Allow);
        assert_eq!(eval("write", serde_json::json!({ "path": "src/a.txt" })), PolicyDecision::Allow);
        // 삭제 · 작업공간 밖은 통과시키지 않는다 (사람이 있으면 ask, 없으면 deny).
        for (spec, input) in [
            ("execute", serde_json::json!({ "command": "Remove-Item notes.txt" })),
            ("write", serde_json::json!({ "path": outside.to_string_lossy() })),
            ("write", serde_json::json!({ "path": "../escape.txt" })),
            ("execute", serde_json::json!({ "command": format!("echo x > {}", outside.display()) })),
        ] {
            assert_ne!(eval(spec, input.clone()), PolicyDecision::Allow, "{input}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sensitive_git() {
        assert!(is_sensitive_relative_path(".git/config", SensitivePathOptions::default()));
        assert!(is_sensitive_relative_path(".git", SensitivePathOptions::default()));
        assert!(!is_sensitive_relative_path(".github/workflows/ci.yml", SensitivePathOptions::default()));
    }

    #[test]
    fn sensitive_env() {
        assert!(is_sensitive_relative_path(".env", SensitivePathOptions::default()));
        assert!(is_sensitive_relative_path(".env.local", SensitivePathOptions::default()));
        assert!(!is_sensitive_relative_path(".env.example", SensitivePathOptions::default()));
        assert!(!is_sensitive_relative_path(".env.sample", SensitivePathOptions::default()));
    }

    #[test]
    fn sensitive_key_files() {
        assert!(is_sensitive_relative_path("keys/id_rsa", SensitivePathOptions::default()));
        assert!(is_sensitive_relative_path("id_ed25519", SensitivePathOptions::default()));
        assert!(is_sensitive_relative_path("certs/server.pem", SensitivePathOptions::default()));
        assert!(is_sensitive_relative_path("certs/key.key", SensitivePathOptions::default()));
        assert!(is_sensitive_relative_path("certs/cert.p12", SensitivePathOptions::default()));
        assert!(is_sensitive_relative_path("certs/cert.pfx", SensitivePathOptions::default()));
        assert!(!is_sensitive_relative_path("src/main.rs", SensitivePathOptions::default()));
    }

    #[test]
    fn sensitive_case_insensitive() {
        assert!(is_sensitive_relative_path(".ENV", SensitivePathOptions { case_insensitive: true, ..Default::default() }));
        assert!(is_sensitive_relative_path("KEYS/ID_RSA", SensitivePathOptions { case_insensitive: true, ..Default::default() }));
        assert!(!is_sensitive_relative_path(".ENV", SensitivePathOptions::default()));
    }

    #[test]
    fn write_targets_of_patch() {
        let input = serde_json::json!({
            "patch": "--- a/src/main.rs\n+++ b/src/main.rs\n@@ -1 +1 @@\n-old\n+new\n"
        });
        let targets = write_targets_of(&input);
        assert!(targets.contains(&"src/main.rs".to_string()));
    }

    #[test]
    fn write_targets_of_path() {
        let input = serde_json::json!({ "path": ".env" });
        let targets = write_targets_of(&input);
        assert_eq!(targets, vec![".env".to_string()]);
    }

    #[test]
    fn is_sensitive_write_target_env() {
        let input = serde_json::json!({ "path": ".env" });
        assert!(is_sensitive_write_target(&input, Path::new("/tmp")));
    }

    #[test]
    fn is_sensitive_write_target_normal() {
        let input = serde_json::json!({ "path": "src/main.rs" });
        assert!(!is_sensitive_write_target(&input, Path::new("/tmp")));
    }

    #[test]
    fn classify_critical_rm_rf() {
        let a = classify_command("rm -rf /");
        assert!(a.critical);
        assert_eq!(a.lane, "critical");
    }

    #[test]
    fn classify_critical_format() {
        let a = classify_command("format c:");
        assert!(a.critical);
    }

    #[test]
    fn classify_execute() {
        let a = classify_command("powershell -Command 'Get-Process'");
        assert!(!a.critical);
        assert_eq!(a.lane, "execute");
    }

    #[test]
    fn classify_safe() {
        let a = classify_command("ls -la");
        assert!(!a.critical);
        assert_eq!(a.lane, "safe");
    }

    #[test]
    fn policy_read_always_allow() {
        let p = PermissionPolicy::new(
            crate::config::PermissionMode::ReadOnly,
            crate::config::RunMode::Auto,
        );
        assert_eq!(p.evaluate("read_file", "read", &serde_json::json!({}), Path::new("/tmp")), PolicyDecision::Allow);
    }

    #[test]
    fn policy_readonly_denies_write() {
        let p = PermissionPolicy::new(
            crate::config::PermissionMode::ReadOnly,
            crate::config::RunMode::Auto,
        );
        assert_eq!(p.evaluate("write_file", "write", &serde_json::json!({}), Path::new("/tmp")), PolicyDecision::Deny);
    }

    #[test]
    fn policy_auto_allows_non_critical() {
        let p = PermissionPolicy::new(
            crate::config::PermissionMode::WorkspaceWrite,
            crate::config::RunMode::Auto,
        );
        assert_eq!(p.evaluate("write_file", "write", &serde_json::json!({ "path": "a.txt" }), Path::new("/tmp")), PolicyDecision::Allow);
    }

    #[test]
    fn policy_auto_denies_critical() {
        let p = PermissionPolicy::new(
            crate::config::PermissionMode::WorkspaceWrite,
            crate::config::RunMode::Auto,
        );
        let input = serde_json::json!({ "command": "rm -rf /" });
        assert_eq!(p.evaluate("bash", "execute", &input, Path::new("/tmp")), PolicyDecision::Ask);
    }

    #[test]
    fn policy_auto_asks_sensitive_write() {
        let p = PermissionPolicy::new(
            crate::config::PermissionMode::WorkspaceWrite,
            crate::config::RunMode::Auto,
        );
        let input = serde_json::json!({ "path": ".env" });
        assert_eq!(p.evaluate("write_file", "write", &input, Path::new("/tmp")), PolicyDecision::Ask);
    }

    #[test]
    fn prompter_card_payload() {
        let input = serde_json::json!({ "command": "rm -rf /" });
        let card = PermissionPrompter::card_payload("req-1", "bash", &input, true);
        assert_eq!(card["type"], "permission-request");
        assert_eq!(card["requestId"], "req-1");
        assert_eq!(card["tool"], "bash");
        assert_eq!(card["critical"], true);
        assert!(card["reason"].as_str().unwrap().contains("bash"));
        // non-critical.
        let card2 = PermissionPrompter::card_payload("req-2", "write_file", &serde_json::json!({"path":"a.txt"}), false);
        assert_eq!(card2["critical"], false);
    }
}
