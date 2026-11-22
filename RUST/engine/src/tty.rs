//! CLI 터미널 인터랙션 — 원본 `src/cli` 의 `StdinArbiter`/`CliPermissionPrompter`/`CliQuestionHandler`/`ttyRenderer` 핵심.
//!
//! 웹뷰가 없는 터미널에서:
//! - `StdinArbiter` — stdin 줄을 **권한 응답 · 질문 응답 · 조향** 으로 중재.
//! - `prompt_permission` — y/n 승인 질문(터미널).
//! - `prompt_question` — 질문 + 선택지, 기본값.
//! - `format_tool_error` — shell 모양 tool-error 를 접어 표시(원본 `ttyRenderer`).
//!
//! 조종 파일과 같은 규칙: `y`/`yes`/`n`/`no` 로 판정, `/cancel` 은 중단.

use serde_json::{json, Value};

/// stdin 줄의 분류 — 원본 `StdinArbiter`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StdinLine {
    /// 권한 승인 — `y` · `yes`(true) / `n` · `no`(false).
    Permission(bool),
    /// 질문 답변 — 일반 텍스트.
    Answer(String),
    /// 조향 — `/cancel` · `/stop` 은 중단, 그 외는 후속 프롬프트.
    Steer(String),
    /// 무시 — 빈 줄.
    Ignore,
}

/// 한 줄을 분류한다 — 원본 `StdinArbiter.arbitrate`.
pub fn arbitrate(line: &str) -> StdinLine {
    let t = line.trim();
    if t.is_empty() {
        return StdinLine::Ignore;
    }
    // 조향 — `/` 로 시작.
    if let Some(word) = t.strip_prefix('/') {
        let w = word.trim().to_lowercase();
        return StdinLine::Steer(t.to_string());
    }
    // 권한 응답 — y/n.
    match t.to_lowercase().as_str() {
        "y" | "yes" => return StdinLine::Permission(true),
        "n" | "no" => return StdinLine::Permission(false),
        _ => {}
    }
    StdinLine::Answer(t.to_string())
}

/// stdin 조향 동작 — 원본 `StdinArbiter` 의 루프 배선 결과.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SteerAction {
    /// 중단 — `/cancel` · `/stop`.
    Abort,
    /// 후속 프롬프트 — 조향 텍스트 또는 질문 답변.
    Prompt(String),
    /// 무시 — 빈 줄 · 권한 응답(별도 경로).
    None,
}

/// 한 stdin 줄을 조향 동작으로 분류 — 원본 `StdinArbiter` 루프 배선.
/// 권한/질문은 `prompt_permission`/`prompt_question` 이 이미 소비하므로,
/// 여기서는 **조향**(후속 프롬프트·중단)만 판정한다.
pub fn arbitrate_steer(line: &str) -> SteerAction {
    match arbitrate(line) {
        StdinLine::Steer(s) => {
            let w = s.trim().trim_start_matches('/').trim().to_lowercase();
            if w == "cancel" || w == "stop" {
                SteerAction::Abort
            } else {
                SteerAction::Prompt(s.trim().to_string())
            }
        }
        StdinLine::Answer(t) => SteerAction::Prompt(t),
        StdinLine::Ignore | StdinLine::Permission(_) => SteerAction::None,
    }
}

/// 터미널 권한 질문 — 원본 `CliPermissionPrompter`.
/// `read_line` 로 한 줄 읽고 `arbitrate` 로 판정. `None` 은 중단/EOF.
pub fn prompt_permission(read_line: &mut dyn FnMut() -> Option<String>, tool: &str, reason: &str) -> Option<bool> {
    eprint!("[권한] {tool} — {reason}\n  승인? [y/N] ");
    let _ = std::io::Write::flush(&mut std::io::stderr());
    loop {
        let line = read_line()?;
        match arbitrate(&line) {
            StdinLine::Permission(b) => return Some(b),
            StdinLine::Steer(s) => {
                // /cancel — 거부로 처리.
                return Some(false);
            }
            _ => eprintln!("  y 또는 n 으로 답해 주세요."),
        }
    }
}

/// 터미널 질문 — 원본 `CliQuestionHandler`.
/// 선택지가 있으면 번호로, 없으면 자유 텍스트. 타임아웃 대신 EOF → `default`.
pub fn prompt_question(
    read_line: &mut dyn FnMut() -> Option<String>,
    question: &str,
    choices: &[String],
    default: &str,
) -> String {
    eprint!("[질문] {question}");
    if !choices.is_empty() {
        for (i, c) in choices.iter().enumerate() {
            eprint!(" {}\n  {}. {c}", i + 1, i + 1);
        }
        eprint!(" [기본: {default}] ");
    } else {
        eprint!(" [기본: {default}] ");
    }
    let _ = std::io::Write::flush(&mut std::io::stderr());
    loop {
        let line = match read_line() {
            Some(l) => l,
            None => return default.to_string(),
        };
        let t = line.trim();
        if t.is_empty() {
            return default.to_string();
        }
        // 번호 선택.
        if !choices.is_empty() {
            if let Ok(n) = t.parse::<usize>() {
                if (1..=choices.len()).contains(&n) {
                    return choices[n - 1].clone();
                }
            }
        }
        // 조향은 무시하고 다시.
        if t.starts_with('/') {
            continue;
        }
        return t.to_string();
    }
}

/// shell 모양 tool-error 를 접어 표시 — 원본 `ttyRenderer.formatToolErrorMessage`.
/// `exit N — 명령` + 출력 앞 8줄. `-EncodedCommand` 는 가린다(표시 전용).
pub fn format_tool_error(message: &str, result: &Value) -> String {
    let command = result["command"].as_str().unwrap_or("");
    let exit = result["exitCode"].as_i64();
    let stderr = result["stderr"].as_str().unwrap_or("");
    let mut out = String::new();
    if let Some(code) = exit {
        out.push_str(&format!("exit {code} — {command}\n"));
    } else {
        out.push_str(&format!("{message}\n"));
    }
    // 앞 8줄.
    for line in stderr.lines().take(8) {
        // -EncodedCommand <base64> 가림.
        if line.contains("-EncodedCommand") {
            out.push_str("  -EncodedCommand <가림>\n");
        } else {
            out.push_str(&format!("  {line}\n"));
        }
    }
    if stderr.lines().count() > 8 {
        out.push_str("  …(이하 생략)\n");
    }
    out
}

/// plan 이벤트 중복 제거 — 원본 `ttyRenderer` 의 plan 중복 방지.
/// 같은 plan 상태(지문)가 연속되면 한 번만 표시한다.
#[derive(Debug, Clone, Default)]
pub struct PlanDeduper {
    last: Option<String>,
}

impl PlanDeduper {
    pub fn new() -> Self {
        PlanDeduper { last: None }
    }

    /// `fingerprint` 가 마지막과 같으면 `false`(중복 — 표시 안 함), 다르면 `true`.
    pub fn should_show(&mut self, fingerprint: &str) -> bool {
        if self.last.as_deref() == Some(fingerprint) {
            return false;
        }
        self.last = Some(fingerprint.to_string());
        true
    }
}

/// stdin 을 줄 단위로 읽는 클로저 — 테스트 주입용.
pub fn stdin_lines() -> impl FnMut() -> Option<String> {
    use std::io::BufRead;
    let mut lines = std::io::BufReader::new(std::io::stdin()).lines();
    move || lines.next().map(|l| l.unwrap_or_default())
}

/// stdin 에서 한 줄을 `timeout` 안에 읽는다 — 원본 `StdinArbiter` 의 루프 배선.
/// 시간 내 입력이 없으면 `None`(루프를 계속). 터미널이 아닌(파이프·테스트) 환경은
/// 즉시 `None` — stdin 을 가로막지 않는다.
pub fn read_steer(timeout: std::time::Duration) -> Option<String> {
    use std::io::Read;
    // 터미널이 아니면(파이프·테스트) 즉시 None — stdin 을 가로막지 않는다.
    if !is_terminal() {
        return None;
    }
    let mut reader = std::io::BufReader::new(std::io::stdin());
    let mut buf = [0u8; 4096];
    let mut line = Vec::new();
    let deadline = std::time::Instant::now() + timeout;
    loop {
        // 남은 시간.
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            return None;
        }
        // 짧은 대기 후 읽기 시도 — 비동기 stdin 은 없으므로 폴링.
        std::thread::sleep(std::time::Duration::from_millis(20));
        match reader.read(&mut buf) {
            Ok(0) => return None, // EOF.
            Ok(n) => {
                for &b in &buf[..n] {
                    if b == b'\n' {
                        return Some(String::from_utf8_lossy(&line).into_owned());
                    }
                    if b == b'\r' {
                        continue;
                    }
                    line.push(b);
                }
            }
            Err(_) => return None,
        }
    }
}

/// stdin 이 터미널인가 — 원본 `process.stdin.isTTY` 판정.
pub fn is_terminal() -> bool {
    // 원본은 `process.stdin.isTTY`. 표준 라이브러리의 `IsTerminal` 이 같은 판정이다
    // (파이프·파일 리다이렉트 = 터미널 아님). 기존 구현은 `TERM` 환경변수만 봤고,
    // 그 때문에 파이프 실행을 터미널로 오판했다 (QA BUG-003 — AUTO+삭제가 45초를
    // 쓰고 아무것도 하지 않고 끝난 자리).
    use std::io::IsTerminal;
    std::io::stdin().is_terminal()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arbitrate_permission() {
        assert_eq!(arbitrate("y"), StdinLine::Permission(true));
        assert_eq!(arbitrate("YES"), StdinLine::Permission(true));
        assert_eq!(arbitrate("n"), StdinLine::Permission(false));
        assert_eq!(arbitrate(" no "), StdinLine::Permission(false));
    }

    #[test]
    fn arbitrate_steer_and_answer() {
        assert!(matches!(arbitrate("/cancel"), StdinLine::Steer(_)));
        assert_eq!(arbitrate("임시 폴더"), StdinLine::Answer("임시 폴더".into()));
        assert_eq!(arbitrate("   "), StdinLine::Ignore);
    }

    #[test]
    fn prompt_permission_reads_y() {
        let mut lines = vec!["maybe".to_string(), "y".to_string()].into_iter();
        let mut read = move || lines.next();
        assert_eq!(prompt_permission(&mut read, "bash", "echo hi"), Some(true));
    }

    #[test]
    fn prompt_permission_eof_is_none() {
        let mut lines = std::iter::empty::<String>();
        let mut read = move || lines.next();
        assert_eq!(prompt_permission(&mut read, "bash", "x"), None);
    }

    #[test]
    fn prompt_question_number_choice() {
        let mut lines = vec!["2".to_string()].into_iter();
        let mut read = move || lines.next();
        let ans = prompt_question(&mut read, "폴더?", &["임시".into(), "프로젝트".into()], "임시");
        assert_eq!(ans, "프로젝트");
    }

    #[test]
    fn prompt_question_eof_returns_default() {
        let mut lines = std::iter::empty::<String>();
        let mut read = move || lines.next();
        let ans = prompt_question(&mut read, "q?", &[], "기본값");
        assert_eq!(ans, "기본값");
    }

    #[test]
    fn format_tool_error_masks_encoded_command() {
        let r = json!({ "command": "Get-Item", "exitCode": 1, "stderr": "line1\n-EncodedCommand ABC123\nline2" });
        let out = format_tool_error("err", &r);
        assert!(out.contains("exit 1 — Get-Item"));
        assert!(out.contains("-EncodedCommand <가림>"));
        assert!(!out.contains("ABC123"));
    }

    #[test]
    fn arbitrate_steer_actions() {
        // /cancel · /stop — 중단.
        assert_eq!(arbitrate_steer("/cancel"), SteerAction::Abort);
        assert_eq!(arbitrate_steer("/stop"), SteerAction::Abort);
        // 다른 조향 — 후속 프롬프트.
        assert_eq!(arbitrate_steer("/plan-execute"), SteerAction::Prompt("/plan-execute".into()));
        // 일반 텍스트 — 후속 프롬프트.
        assert_eq!(arbitrate_steer("계속해"), SteerAction::Prompt("계속해".into()));
        // 빈 줄 · 권한 응답 — 무시.
        assert_eq!(arbitrate_steer("   "), SteerAction::None);
        assert_eq!(arbitrate_steer("y"), SteerAction::None);
        assert_eq!(arbitrate_steer("n"), SteerAction::None);
    }

    #[test]
    fn plan_deduper_suppresses_repeats() {
        let mut d = PlanDeduper::new();
        assert!(d.should_show("plan-a"));
        // 같은 지문 — 중복 억제.
        assert!(!d.should_show("plan-a"));
        assert!(!d.should_show("plan-a"));
        // 다른 지문 — 표시.
        assert!(d.should_show("plan-b"));
    }
}
