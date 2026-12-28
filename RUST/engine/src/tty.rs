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

fn permission_text(tool: &str, reason: &str, keys: &str) -> String {
    crate::i18n::tr(
        &format!("[권한] {tool} — {reason}\n  승인? {keys} "),
        &format!("[permission] {tool} — {reason}\n  Allow? {keys} "),
    )
}

/// 터미널 권한 질문 — 원본 `CliPermissionPrompter`.
/// `read_line` 로 한 줄 읽고 `arbitrate` 로 판정. `None` 은 중단/EOF.
pub fn prompt_permission(read_line: &mut dyn FnMut() -> Option<String>, tool: &str, reason: &str) -> Option<bool> {
    eprint!("{}", permission_text(tool, reason, "[y/N]"));
    let _ = std::io::Write::flush(&mut std::io::stderr());
    loop {
        let line = read_line()?;
        match arbitrate(&line) {
            StdinLine::Permission(b) => return Some(b),
            StdinLine::Steer(s) => {
                // /cancel — 거부로 처리.
                return Some(false);
            }
            _ => eprintln!("  {}", crate::i18n::tr("y 또는 n 으로 답해 주세요.", "Please answer y or n.")),
        }
    }
}

/// 도구 승인의 답 — `y` 는 이번 한 번, `a` 는 항상 허용(`trust.json` 에 남는다).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolApproval {
    Deny,
    Once,
    Always,
}

/// 터미널의 도구 승인. `a` 는 규칙을 남길 수 있는 호출(`can_remember`)에만 내고 받는다. `None` 은 중단/EOF.
pub fn prompt_tool_permission(
    read_line: &mut dyn FnMut() -> Option<String>,
    tool: &str,
    reason: &str,
    can_remember: bool,
) -> Option<ToolApproval> {
    let keys = if can_remember { crate::i18n::tr("[y=이번만 / a=항상 허용 / N]", "[y=this time / a=always / N]") } else { "[y/N]".to_string() };
    eprint!("{}", permission_text(tool, reason, &keys));
    let _ = std::io::Write::flush(&mut std::io::stderr());
    loop {
        let line = read_line()?;
        if can_remember && matches!(line.trim().to_lowercase().as_str(), "a" | "always") {
            return Some(ToolApproval::Always);
        }
        match arbitrate(&line) {
            StdinLine::Permission(true) => return Some(ToolApproval::Once),
            // `/cancel` — 거부로 처리.
            StdinLine::Permission(false) | StdinLine::Steer(_) => return Some(ToolApproval::Deny),
            _ if can_remember => eprintln!("  {}", crate::i18n::tr("y · a · n 중 하나로 답해 주세요.", "Please answer y, a or n.")),
            _ => eprintln!("  {}", crate::i18n::tr("y 또는 n 으로 답해 주세요.", "Please answer y or n.")),
        }
    }
}

/// 터미널 질문 문구 — 선택지는 한 줄에 하나씩 번호를 **한 번만** 붙인다.
///
/// RC-14(실행 QA 4차 2026-12-03): 예전 형식 문자열 `" {}\n  {}. {c}"` 가 번호를 두 번 찍어
/// `[질문] Q? 1 / 1. a 2 / 2. b` 처럼 보였다.
pub fn format_question_prompt(question: &str, choices: &[String], default: &str) -> String {
    let mut out = crate::i18n::tr(&format!("[질문] {question}"), &format!("[question] {question}"));
    let default = crate::i18n::tr(&format!("[기본: {default}]"), &format!("[default: {default}]"));
    for (i, c) in choices.iter().enumerate() {
        out.push_str(&format!("\n  {}. {c}", i + 1));
    }
    if choices.is_empty() {
        out.push_str(&format!(" {default} "));
    } else {
        out.push_str(&format!("\n  {default} "));
    }
    out
}

/// 터미널 질문 — 원본 `CliQuestionHandler`.
/// 선택지가 있으면 번호로, 없으면 자유 텍스트. 타임아웃 대신 EOF → `default`.
pub fn prompt_question(
    read_line: &mut dyn FnMut() -> Option<String>,
    question: &str,
    choices: &[String],
    default: &str,
) -> String {
    eprint!("{}", format_question_prompt(question, choices, default));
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
            out.push_str(&format!("  -EncodedCommand <{}>\n", crate::i18n::tr("가림", "hidden")));
        } else {
            out.push_str(&format!("  {line}\n"));
        }
    }
    if stderr.lines().count() > 8 {
        out.push_str(&crate::i18n::tr("  …(이하 생략)\n", "  …(rest omitted)\n"));
    }
    out
}

/// SH-03(코드감사 2026-12-01): 예전엔 `read_steer`와 `stdin_lines`가 각자 새
/// `BufReader::new(stdin())`로 **동기 블로킹** 읽기를 했다 — (1) `read_steer`는 `timeout`
/// 을 두고도 그 안의 `reader.read()` 자체가 입력이 없으면 영원히 멈춰(폴링 루프는
/// 호출 "사이"만 쟀다), 턴이 끝날 때마다 Enter 를 칠 때까지 영구 정지했다. (2) 한 번에
/// 여러 줄을 붙여넣으면 첫 줄 뒤의 버퍼가 그 호출의 지역 `buf`/`line`과 함께 버려졌다.
///
/// 프로세스당 단 하나의 상주 스레드가 stdin 을 줄 단위로 계속 읽어 채널에 적재하고,
/// 조향 폴링(`read_steer`)과 권한/질문 프롬프트(`stdin_lines`)는 **같은** 채널에서만
/// 받는다 — 그래야 실제 stdin 핸들을 두 번 열어 서로 입력을 빼앗지 않는다. 채널은
/// 무제한 버퍼라 여러 줄을 한꺼번에 붙여넣어도 하나도 사라지지 않고 순서대로 쌓인다.
static STEER_RX: std::sync::OnceLock<std::sync::Mutex<std::sync::mpsc::Receiver<String>>> = std::sync::OnceLock::new();

fn steer_channel() -> &'static std::sync::Mutex<std::sync::mpsc::Receiver<String>> {
    STEER_RX.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<String>();
        std::thread::spawn(move || {
            use std::io::BufRead;
            let stdin = std::io::stdin();
            for line in stdin.lock().lines() {
                match line {
                    Ok(l) => {
                        if tx.send(l).is_err() {
                            break; // 받는 쪽이 전부 사라졌다(프로세스 종료 중) — 끝낸다.
                        }
                    }
                    Err(_) => break,
                }
            }
        });
        std::sync::Mutex::new(rx)
    })
}

/// 질문이 보이기 전에 친 줄 (49차 BUG-023). 답으로 쓰지 않는다 — 지시였을 수 있어 턴 끝의 조향으로 남긴다.
static TYPED_AHEAD: std::sync::Mutex<std::collections::VecDeque<String>> = std::sync::Mutex::new(std::collections::VecDeque::new());

/// 질문 전에 친 줄들 — 턴이 끝날 때 모두 조향으로 읽는다.
pub fn take_typed_ahead() -> Vec<String> {
    TYPED_AHEAD.lock().unwrap_or_else(|e| e.into_inner()).drain(..).collect()
}

/// 먼저 친 줄을 `held` 로 옮긴다. 중지(`/cancel` · `/stop`)는 옮기지 않고 돌려준다 — 예전처럼 그 질문이 읽는다.
fn set_aside(
    typed: impl IntoIterator<Item = String>,
    held: &mut std::collections::VecDeque<String>,
) -> std::collections::VecDeque<String> {
    let (stops, rest): (Vec<String>, Vec<String>) =
        typed.into_iter().partition(|line| arbitrate_steer(line) == SteerAction::Abort);
    held.extend(rest);
    stops.into()
}

/// 질문을 내기 직전에 부른다 — 아직 안 보이는 질문에 대한 `y` 가 답이 되지 않게. 콘솔에서 치는 때만이다:
/// 파이프로 넣은 답은 그대로 쓴다. 돌려주는 줄은 질문이 먼저 읽는다.
fn discard_typed_ahead() -> std::collections::VecDeque<String> {
    if !is_terminal() {
        return Default::default();
    }
    let mut typed = Vec::new();
    // 첫 질문 전에는 읽기 스레드가 없다 — Enter 까지 친 줄은 여기서 읽는다(버리면 지시 · `/cancel` 이 사라진다).
    if STEER_RX.get().is_none() {
        read_complete_lines(&mut typed);
    }
    // Enter 를 치지 않은 입력은 버리고, 읽기 스레드가 방금 가져간 줄이 채널에 닿기를 잠깐 기다린다.
    flush_console_input();
    let rx = steer_channel().lock().unwrap_or_else(|e| e.into_inner());
    std::thread::sleep(std::time::Duration::from_millis(50));
    typed.extend(rx.try_iter());
    set_aside(typed, &mut TYPED_AHEAD.lock().unwrap_or_else(|e| e.into_inner()))
}

/// 콘솔에 Enter 까지 쳐 둔 줄을 읽는다 — 그만큼만 읽어 기다리지 않는다.
#[cfg(windows)]
fn read_complete_lines(out: &mut Vec<String>) {
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct InputRecord {
        kind: u16,
        // `KEY_EVENT_RECORD` — 다른 사건도 이 크기를 넘지 않는다.
        key_down: i32,
        repeat: u16,
        virtual_key: u16,
        scan: u16,
        character: u16,
        modifiers: u32,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetStdHandle(which: u32) -> *mut std::ffi::c_void;
        fn PeekConsoleInputW(handle: *mut std::ffi::c_void, buffer: *mut InputRecord, length: u32, read: *mut u32) -> i32;
    }
    const STD_INPUT_HANDLE: u32 = -10i32 as u32;
    const KEY_EVENT: u16 = 1;
    const VK_RETURN: u16 = 13;
    let mut records = vec![InputRecord::default(); 4096];
    let mut read = 0u32;
    // SAFETY: 버퍼 길이를 함께 넘기고, 돌려받은 개수까지만 읽는다. 콘솔이 아니면 실패만 돌려준다.
    let peeked = unsafe { PeekConsoleInputW(GetStdHandle(STD_INPUT_HANDLE), records.as_mut_ptr(), records.len() as u32, &mut read) };
    if peeked == 0 {
        return;
    }
    let lines = records[..read as usize]
        .iter()
        .filter(|r| r.kind == KEY_EVENT && r.key_down != 0 && r.virtual_key == VK_RETURN)
        .count();
    for _ in 0..lines {
        let mut line = String::new();
        if std::io::stdin().read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        out.push(line.trim_end_matches(['\r', '\n']).to_string());
    }
}

#[cfg(not(windows))]
fn read_complete_lines(_out: &mut Vec<String>) {}

#[cfg(windows)]
fn flush_console_input() {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetStdHandle(which: u32) -> *mut std::ffi::c_void;
        fn FlushConsoleInputBuffer(handle: *mut std::ffi::c_void) -> i32;
    }
    const STD_INPUT_HANDLE: u32 = -10i32 as u32;
    // SAFETY: 표준 입력 핸들을 받아 그대로 넘긴다. 콘솔이 아니면 실패만 돌려준다.
    unsafe {
        FlushConsoleInputBuffer(GetStdHandle(STD_INPUT_HANDLE));
    }
}

#[cfg(unix)]
fn flush_console_input() {
    extern "C" {
        fn tcflush(fd: i32, queue: i32) -> i32;
    }
    const TCIFLUSH: i32 = if cfg!(target_os = "linux") { 0 } else { 1 };
    // SAFETY: 파일 설명자 0 의 읽지 않은 입력을 버린다. 터미널이 아니면 실패만 돌려준다.
    unsafe {
        tcflush(0, TCIFLUSH);
    }
}

/// stdin 을 줄 단위로 읽는 클로저 — `prompt_permission`/`prompt_question` 가 받는 그대로.
/// 상주 리더 스레드의 공유 채널에서 받는다(새 `BufReader` 를 열지 않음) — `read_steer`
/// 와 같은 스트림을 보게 해 서로 입력을 빼앗지 않는다. 답이 올 때까지(또는 EOF 까지)
/// 그대로 블로킹한다 — 권한/질문 대기는 원래도 사용자 응답을 기다리는 자리다.
pub fn stdin_lines() -> impl FnMut() -> Option<String> {
    let mut first = discard_typed_ahead();
    move || {
        if let Some(line) = first.pop_front() {
            return Some(line);
        }
        let rx = steer_channel().lock().unwrap_or_else(|e| e.into_inner());
        rx.recv().ok()
    }
}

/// H-4: `stdin_lines` 와 같되 **끝이 있는** 읽기 — `is_cancelled()` 가 참이 되거나 `timeout` 이 지나면
/// `None`(입력 없음)을 돌려 호출자가 거부 · 기본 답으로 마무리하게 한다. 예전 `stdin_lines` 는 입력이
/// 올 때까지 영원히 블로킹해, 파이프가 끊기지 않은 채 아무도 답하지 않거나 Ctrl+C·제어 파일로 중지해도
/// 이 대기가 풀리지 않았다. 공유 채널의 잠금은 100ms 단위로만 쥐어 `read_steer` 를 굶기지 않는다.
pub fn stdin_lines_until(
    is_cancelled: impl Fn() -> bool,
    timeout: std::time::Duration,
) -> impl FnMut() -> Option<String> {
    let mut first = discard_typed_ahead();
    let deadline = std::time::Instant::now() + timeout;
    move || loop {
        if is_cancelled() || std::time::Instant::now() >= deadline {
            return None;
        }
        if let Some(line) = first.pop_front() {
            return Some(line);
        }
        let rx = steer_channel().lock().unwrap_or_else(|e| e.into_inner());
        match rx.recv_timeout(std::time::Duration::from_millis(100)) {
            Ok(line) => return Some(line),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return None,
        }
    }
}

/// stdin 에서 한 줄을 `timeout` 안에 읽는다 — 원본 `StdinArbiter` 의 루프 배선.
/// 시간 내 입력이 없으면 `None`(루프를 계속). 터미널이 아닌(파이프·테스트) 환경은
/// 즉시 `None` — stdin 을 가로막지 않는다.
pub fn read_steer(timeout: std::time::Duration) -> Option<String> {
    // 터미널이 아니면(파이프·테스트) 즉시 None — stdin 을 가로막지 않는다.
    if !is_terminal() {
        return None;
    }
    let rx = steer_channel().lock().unwrap_or_else(|e| e.into_inner());
    rx.recv_timeout(timeout).ok()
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

    /// H-4: 중지됐거나 대기 상한이 지난 읽기는 입력이 없어도 끝난다(영구 대기 금지).
    #[test]
    fn stdin_lines_until_ends_on_cancel_and_on_timeout() {
        let started = std::time::Instant::now();
        let mut read = stdin_lines_until(|| true, std::time::Duration::from_secs(30));
        assert_eq!(read(), None, "an already-cancelled read must return at once");
        assert!(started.elapsed() < std::time::Duration::from_secs(2));

        let started = std::time::Instant::now();
        let mut read = stdin_lines_until(|| false, std::time::Duration::from_millis(250));
        // 이 테스트 프로세스의 stdin 에는 줄이 없다 — 입력이 닫혔으면 즉시, 열려 있으면 상한이 지나 `None`.
        assert_eq!(read(), None);
        let took = started.elapsed();
        assert!(took < std::time::Duration::from_secs(3), "{took:?}");
    }

    /// 49차 BUG-023: 질문 전에 친 줄은 답이 아니라 조향 쪽으로 가고, 중지만 그 질문이 읽는다.
    #[test]
    fn lines_typed_before_a_question_are_not_its_answer_but_stop_words_are() {
        let typed = ["y", "use tabs", "/cancel", "/stop", "cancel the build"].map(String::from);
        let mut held = std::collections::VecDeque::new();
        let stops = set_aside(typed, &mut held);
        assert_eq!(stops, ["/cancel", "/stop"], "a stop typed early still answers the question");
        assert_eq!(held, ["y", "use tabs", "cancel the build"]);
    }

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

    /// LOOP-3: `y` 는 이번만, `a` 만 항상 허용. 남길 수 없는 호출에서는 `a` 를 받지 않는다.
    #[test]
    fn tool_approval_separates_once_from_always() {
        let ask = |lines: &[&str], can_remember: bool| {
            let mut lines = lines.iter().map(|s| s.to_string()).collect::<Vec<_>>().into_iter();
            prompt_tool_permission(&mut move || lines.next(), "bash", "echo hi", can_remember)
        };
        assert_eq!(ask(&["y"], true), Some(ToolApproval::Once));
        assert_eq!(ask(&["A"], true), Some(ToolApproval::Always));
        assert_eq!(ask(&["n"], true), Some(ToolApproval::Deny));
        assert_eq!(ask(&["/cancel"], true), Some(ToolApproval::Deny));
        assert_eq!(ask(&["a", "y"], false), Some(ToolApproval::Once));
        assert_eq!(ask(&["a"], false), None);
    }

    #[test]
    fn prompt_question_number_choice() {
        let mut lines = vec!["2".to_string()].into_iter();
        let mut read = move || lines.next();
        let ans = prompt_question(&mut read, "폴더?", &["임시".into(), "프로젝트".into()], "임시");
        assert_eq!(ans, "프로젝트");
    }

    /// RC-14(실행 QA 4차): 번호는 선택지마다 한 번만 — `1 / 1. a` 같은 이중 번호 없음.
    #[test]
    fn rc14_question_prompt_numbers_each_choice_once() {
        let s = format_question_prompt("Q?", &["a".into(), "b".into()], "a");
        // 이름표는 UI 언어를 따른다 — 어느 언어든 같은 모양이다.
        assert!(s.starts_with('[') && s.contains("] Q?\n  1. a\n  2. b\n  [") && s.ends_with(": a] "), "{s:?}");
        assert_eq!(s.matches("1.").count(), 1);
        assert!(!s.contains("1\n"), "a bare number must not precede the numbered line: {s:?}");
        let free = format_question_prompt("q?", &[], "x");
        assert!(free.contains("] q? [") && free.ends_with(": x] ") && !free.contains('\n'), "{free:?}");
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
        assert!(out.contains("-EncodedCommand <"), "{out}");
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
}
