//! 모델이 실행하는 셸 명령이 **자기를 돌리는 Connect Code 프로세스**를 끝내지 못하게 한다.
//!
//! 에이전트가 남은 테스트 프로세스를 정리하다 자기 엔진을 `Stop-Process` 로 끝내 작업이 끊긴 일이
//! 있었다. 모델은 자기 PID 를 모르고 `connect-engine.exe` 는 이름만으로는 남의 것과 구별되지 않는다.
//!
//! 막는 것은 세 가지다. (1) 자기 · 조상 Connect Code 프로세스의 PID 를 겨냥한 종료,
//! (2) `connect-engine` · `connect-desktop` 을 이름 · 와일드카드 · 설치 폴더로 고른 종료,
//! (3) 거르지 않고 모든 프로세스를 끝내는 종료. 다른 PID 를 적은 종료는 그대로 둔다.
//! 셸 문법을 다 해석하지는 않으므로 스크립트 파일 안의 종료, 계산해 만든 PID, 이름과 무관한 조건
//! (CPU 사용량 등)으로 거른 종료는 놓친다.

use crate::shell_parse::{self, Segment};
use regex::Regex;
use std::sync::OnceLock;

/// 안쪽에 실린 스크립트(`powershell -Command "…"`)를 따라가는 깊이.
const MAX_DEPTH: usize = 3;

/// 지금 프로세스와, 조상 중 Connect Code 실행 파일(데스크톱 · 하네스 · 바깥 엔진)의 PID.
pub(crate) fn protected_pids() -> &'static [u32] {
    static PIDS: OnceLock<Vec<u32>> = OnceLock::new();
    PIDS.get_or_init(|| {
        let mut pids = vec![std::process::id()];
        #[cfg(target_os = "windows")]
        pids.extend(crate::process_tree::ancestors_starting_with("connect-"));
        #[cfg(target_os = "linux")]
        {
            let parent = std::os::unix::process::parent_id();
            if std::fs::read_to_string(format!("/proc/{parent}/comm")).is_ok_and(|n| n.starts_with("connect-")) {
                pids.push(parent);
            }
        }
        pids
    })
}

/// 모델에게 돌려줄 거절 사유.
pub(crate) fn refusal(pids: &[u32]) -> String {
    let list = pids.iter().map(u32::to_string).collect::<Vec<_>>().join(", ");
    crate::i18n::tr(
        &format!("차단: 이 명령은 지금 이 작업을 실행 중인 Connect Code 프로세스를 종료하므로 실행하지 않았습니다(보호 PID: {list}). 다른 프로세스를 끝내려면 그 PID 만 지정하고, connect-engine · connect-desktop 을 이름이나 와일드카드로 고르지 마세요."),
        &format!("Blocked: this command would terminate the Connect Code process that is running this task, so it was not run (protected PIDs: {list}). To stop other processes, name only their PIDs; do not select connect-engine or connect-desktop by name or wildcard."),
    )
}

/// 명령이 보호 대상(`pids`)이나 Connect Code 를 이름으로 끝내려 하면 `true`.
pub(crate) fn targets_self(command: &str, pids: &[u32]) -> bool {
    check(command, pids, 0)
}

fn check(command: &str, pids: &[u32], depth: usize) -> bool {
    let text = shell_parse::plain(command);
    let mut tainted: Vec<String> = Vec::new();
    for statement in statements(&text) {
        let segments = shell_parse::segments(statement);
        if let Some(killer) = segments.iter().find_map(kill_program) {
            if ends_everything(statement) || selects_self(statement, &segments, &killer, pids) || tainted.iter().any(|v| uses_variable(statement, v)) {
                return true;
            }
        }
        tainted.extend(tainted_variables(statement, pids));
    }
    if depth >= MAX_DEPTH {
        return false;
    }
    let nested = shell_parse::nested(command);
    let from_code = nested.code.iter().flat_map(|code| shell_parse::shell_strings_in_code(code));
    let mut scripts = nested.scripts().cloned().chain(from_code).chain(shell_parse::subexpressions(command));
    scripts.any(|script| check(&script, pids, depth + 1))
}

/// 따옴표 · 괄호 밖의 `;` · 줄바꿈으로 나눈다. `{ … }` 블록과 `|` 로 이어진 줄은 한 문장으로 남는다.
fn statements(command: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut quote, mut depth, mut start, mut escaped) = (None, 0usize, 0, false);
    let escape = if cfg!(windows) { '`' } else { '\\' };
    for (at, ch) in command.char_indices() {
        if escaped {
            escaped = false;
        } else if ch == escape && quote != Some('\'') {
            escaped = true;
        } else if let Some(q) = quote {
            if ch == q {
                quote = None;
            }
        } else {
            match ch {
                '"' | '\'' => quote = Some(ch),
                '{' | '(' => depth += 1,
                '}' | ')' => depth = depth.saturating_sub(1),
                ';' | '\n' if depth == 0 => {
                    let part = command[start..at].trim();
                    let continues = ch == '\n' && (part.ends_with('|') || command[at + 1..].trim_start().starts_with('|'));
                    if !continues {
                        out.push(part);
                        start = at + 1;
                    }
                }
                _ => {}
            }
        }
    }
    out.push(command[start..].trim());
    out.retain(|s| !s.is_empty());
    out
}

/// 토막이 프로세스를 끝내는 호출이면 그 이름.
fn kill_program(segment: &Segment) -> Option<String> {
    let tokens = &segment.tokens;
    // `$_.Kill()` 은 괄호에서 잘려 `$_.Kill` 낱말로 남는다.
    let method = tokens.iter().any(|t| {
        let lower = t.text.to_ascii_lowercase();
        !t.quoted && (lower.ends_with(".kill") || lower.ends_with(".terminate"))
    });
    if method {
        return Some("method".into());
    }
    let start = shell_parse::command_index(tokens);
    let name = shell_parse::program_name(tokens.get(start)?)?;
    let has = |words: &[&str]| tokens[start + 1..].iter().any(|t| words.iter().any(|w| t.text.eq_ignore_ascii_case(w)));
    let kills = match name.as_str() {
        "stop-process" | "spps" | "kill" | "taskkill" | "tskill" | "pkill" | "killall" => true,
        "invoke-cimmethod" | "invoke-wmimethod" => has(&["terminate"]),
        "wmic" => has(&["delete", "terminate"]),
        "%" | "foreach-object" => has(&["kill"]),
        _ => false,
    };
    kills.then_some(name)
}

/// 종료 문장이 보호 대상을 직접 고르는가.
fn selects_self(statement: &str, segments: &[Segment], killer: &str, pids: &[u32]) -> bool {
    let tokens = || segments.iter().flat_map(|s| s.tokens.iter());
    // `pkill connect` 처럼 부분 이름으로 고르거나, `-match 'connect'` 로 거른 경우.
    let partial = matches!(killer, "pkill" | "killall" | "taskkill" | "tskill")
        || tokens().any(|t| !t.quoted && ["-match", "-like"].iter().any(|f| t.text.eq_ignore_ascii_case(f)));
    names_pid(statement, pids)
        || tokens().any(|t| names_connect(&t.text) || pattern_reaches_connect(&t.text) || (partial && bare_connect(&t.text)))
}

/// 거르지 않고 모든 프로세스를 끝내는 문장 — `Get-Process | Stop-Process`, `Stop-Process -Name *`.
fn ends_everything(statement: &str) -> bool {
    static ALL: OnceLock<Regex> = OnceLock::new();
    ALL.get_or_init(|| {
        Regex::new(r#"(?i)^\s*(get-process|gps|ps)(\s+-(ea|erroraction)\s+\w+)?\s*\|\s*(stop-process|spps|kill)\b|(stop-process|spps|taskkill)\b[^|;]*\s(-name|-processname|/im)\s+["']?\*["']?(\s|$)"#).expect("regex")
    })
    .is_match(statement)
}

/// `conn*` · `*engine*` 처럼 앱 실행 파일 이름에 맞는 와일드카드, 또는 설치 폴더를 고르는 경로.
/// 작업 폴더 이름에 `Connect Code` 가 든 경로(`…\Connect Code\target\*`)는 걸리지 않는다.
fn pattern_reaches_connect(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    if lower.contains(r"programs\connect code") || (lower.contains('*') && lower.trim_matches('*') == "connect code") {
        return true;
    }
    // 글자가 거의 없는 `*`(곱셈 등)는 보지 않는다.
    if !lower.contains('*') || lower.chars().filter(char::is_ascii_alphabetic).count() < 3 {
        return false;
    }
    let body = lower.split('*').map(regex::escape).collect::<Vec<_>>().join(".*");
    Regex::new(&format!("^{body}$"))
        .is_ok_and(|re| ["connect-engine", "connect-engine.exe", "connect-desktop", "connect-desktop.exe"].iter().any(|n| re.is_match(n)))
}

fn names_connect(text: &str) -> bool {
    static NAME: OnceLock<Regex> = OnceLock::new();
    NAME.get_or_init(|| {
        // `connect_engine-<hash>` 는 테스트 바이너리라 여기 걸리지 않아야 한다.
        Regex::new(r"(?i)(^|[^a-z0-9_-])\*?(connect-(engine|desktop)(\.exe)?($|[^a-z0-9_-])|connect(-[a-z]*)?\*)").expect("regex")
    })
    .is_match(text)
}

fn bare_connect(text: &str) -> bool {
    text.split('|').any(|part| {
        let part = part.trim_matches(|c| matches!(c, '^' | '$' | '*' | '.'));
        part.eq_ignore_ascii_case("connect") || part.eq_ignore_ascii_case("connect-")
    })
}

/// 보호 PID 가 낱말로 적혀 있는가 (`ProcessId=123` 은 맞고 `123.log` · `1234` 는 아니다).
fn names_pid(text: &str, pids: &[u32]) -> bool {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '.' || c == '_'))
        .any(|word| word.parse::<u32>().is_ok_and(|n| pids.contains(&n)))
}

/// 보호 대상을 담은 변수 — `$p = Get-Process connect-engine` 뒤의 `$p | Stop-Process` 를 잡는다.
/// 직접 띄운 사본(`$p = Start-Process …`)은 담지 않는다.
fn tainted_variables(statement: &str, pids: &[u32]) -> Vec<String> {
    static ASSIGN: OnceLock<Regex> = OnceLock::new();
    static QUERY: OnceLock<Regex> = OnceLock::new();
    static LITERAL: OnceLock<Regex> = OnceLock::new();
    // `$n = 'connect-engine'` — 경로(`'.\dist\connect-engine.exe'`)는 띄우는 데 쓰므로 뺀다.
    let literal = LITERAL.get_or_init(|| Regex::new(r#"(?i)^\s*@?\(?\s*["']\*?connect[-*a-z.]*["']"#).expect("regex"));
    let assign = ASSIGN.get_or_init(|| Regex::new(r"\$([A-Za-z_]\w*)\s*=").expect("regex"));
    let query = QUERY.get_or_init(|| {
        Regex::new(r"(?i)(^|[\s(|])(get-process|gps|ps|get-ciminstance|gcim|get-wmiobject|gwmi|pgrep|pidof|tasklist)($|[\s)|])").expect("regex")
    });
    assign
        .captures_iter(statement)
        .filter_map(|cap| {
            let value = &statement[cap.get(0)?.end()..];
            if value.starts_with('=') {
                return None;
            }
            let value = value.split([';', '\n']).next().unwrap_or(value);
            let by_name = query.is_match(value) && shell_parse::segments(value).iter().flat_map(|s| s.tokens.iter()).any(|t| names_connect(&t.text));
            let named = literal.is_match(value) && names_connect(value);
            (by_name || named || names_pid(value, pids)).then(|| cap[1].to_string())
        })
        .collect()
}

fn uses_variable(statement: &str, name: &str) -> bool {
    Regex::new(&format!(r"(?i)\${name}($|[^A-Za-z0-9_])")).is_ok_and(|re| re.is_match(statement))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ME: &[u32] = &[21612, 17828];

    #[test]
    fn commands_that_would_end_this_process_are_refused() {
        for command in [
            // 2026-12-22 에 실제로 작업을 끊은 두 명령의 모양.
            "Stop-Process -Id 21612 -Force -ErrorAction SilentlyContinue; Start-Sleep -Seconds 2; Get-CimInstance Win32_Process | Where-Object { $_.Name -match 'cargo|rustc|connect-engine' } | Format-Table",
            "Stop-Process -Id 16748 -Force; $p = Get-Process -Id 21612 -ErrorAction SilentlyContinue; if ($p) { \"not ours\"; Stop-Process -Id 21612 -Force; 'killed stray' }",
            "taskkill /F /PID 17828",
            "kill -9 21612",
            "Get-Process connect-desktop, connect-engine -ErrorAction SilentlyContinue | Stop-Process",
            "Stop-Process -Name connect-engine -Force",
            "Stop-Process -Name 'connect*'",
            "Get-Process connect-* |\n  Stop-Process -Force",
            "taskkill /IM connect-engine.exe /F",
            "taskkill /F /FI \"IMAGENAME eq connect-desktop.exe\"",
            "pkill -f connect",
            "Get-CimInstance Win32_Process | Where-Object { $_.Name -match 'connect' } | ForEach-Object { Stop-Process -Id $_.ProcessId }",
            "(Get-Process connect-engine).Kill()",
            "$p = Get-Process connect-engine; Start-Sleep 1; $p | Stop-Process",
            "$id = 21612; Stop-Process -Id $id",
            "foreach ($x in Get-Process connect-engine) { $x.Kill() }",
            "powershell -NoProfile -Command \"Stop-Process -Name connect-engine\"",
            "cmd /c taskkill /IM connect-engine.exe",
            "cmd /c \"cd \"my dir\" & taskkill /f /im connect-engine.exe\"",
            "cmd /c \"echo it's stuck & taskkill /f /im connect-engine.exe\"",
            "cmd /c \"bash -c 'taskkill //f //im connect-engine.exe'\"",
            "cmd /c \"start /b cmd /c timeout 2 ^& taskkill /f /im connect-engine.exe\"",
            "bash -c \"A=1 taskkill //f //im connect-engine.exe\"",
            "Write-Output \"done $(Stop-Process -Name connect-engine)\"",
            "# don't keep it\nStop-Process -Id 21612",
            "Get-ChildItem # it's stuck\r\nStop-Process -Name connect-engine",
            "bash -c \"# don't wait\ntaskkill //f //im connect-engine.exe\"",
            "@'\n# it's stuck\ntaskkill //f //im connect-engine.exe\n'@ | bash",
            "\"x $(Write-Output \"it's\")\"; Stop-Process -Name connect-engine",
            "bash -euo pipefail -c 'taskkill //f //im connect-engine.exe'",
            "bash -login -c 'taskkill //f //im connect-engine.exe'",
            "bash -c @'\necho it’s\ntaskkill //f //im connect-engine.exe\n'@",
            "if ($a) { $b = @'\nfix: don’t crash\n'@\nStop-Process -Name connect-engine }",
            "Get-Process | Stop-Process -Force",
            "Stop-Process -Name *",
            "Get-Process | Where-Object { $_.Path -like '*Programs\\Connect Code*' } | Stop-Process",
            "Get-Process | Where-Object { $_.Path -like '*Connect Code*' } | Stop-Process",
            "Get-Process | Where-Object { $_.ProcessName -like 'conn*' } | Stop-Process",
            "Stop-Process -Name conn* -Force",
            "Get-Process *engine* | Stop-Process",
            "$n = 'connect-engine'; Stop-Process -Name $n",
            "tskill connect-engine",
        ] {
            assert!(targets_self(command, ME), "should be refused: {command}");
        }
    }

    #[test]
    fn other_processes_and_mentions_stay_allowed() {
        for command in [
            "Stop-Process -Id 22992 -Force; Start-Sleep -Seconds 2; Get-CimInstance Win32_Process | Where-Object { $_.Name -match 'cargo|rustc|connect-engine' } | Select-Object ProcessId",
            "Get-Process connect-engine, connect-desktop | Select-Object Id, Path",
            "Stop-Process -Id 216120",
            "Stop-Process -Name cargo -Force",
            "Stop-Process -Name connect_engine-379455104e5d3ede",
            "$p = Start-Process .\\target\\debug\\connect-engine.exe -PassThru; Start-Sleep 1; Stop-Process -Id $p.Id",
            "docker kill kafka-connect",
            "adb connect 127.0.0.1",
            "git commit -m \"fix: taskkill no longer ends connect-engine\"",
            "Select-String -Path engine\\src\\*.rs -Pattern 'Stop-Process|taskkill|\\.Kill\\('",
            "cargo test -p connect-engine --lib",
            "Set-Content note.txt 'Stop-Process -Name connect-engine'",
            "# taskkill /f /im connect-engine.exe\nGet-ChildItem",
            "Get-ChildItem # then Stop-Process -Name connect-engine",
            "rg \"Stop-Process -Name connect-engine\" | Select-String powershell",
            "@'\nStop-Process -Name connect-engine\n'@ | Set-Content note.md",
            "$body = @'\nDon’t run this:\nStop-Process -Name connect-engine\n'@",
            "Get-Process | Where-Object { $_.Path -like 'D:\\0.Rust\\Connect Code\\RUST\\target\\*' } | Stop-Process",
            "Get-Process | Where-Object { $_.Name -like 'cargo*' } | Stop-Process",
            "Get-Process -Name node | Stop-Process",
            "Stop-Process -Name connect-harness -Force",
            "$exe = '.\\dist\\connect-desktop.exe'; $p = Start-Process $exe -PassThru; Stop-Process -Id $p.Id",
        ] {
            assert!(!targets_self(command, ME), "should be allowed: {command}");
        }
    }

    #[test]
    fn the_current_process_is_protected() {
        assert!(protected_pids().contains(&std::process::id()));
    }
}
