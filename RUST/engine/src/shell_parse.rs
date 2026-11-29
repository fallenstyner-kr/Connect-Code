//! 셸 명령 분석 보조 — 따옴표를 이해하는 낱말 분리와, 다른 셸·인터프리터에 **문자열로 실려
//! 실행될 스크립트** 추출 (`N-02`).
//!
//! 권한 판정(`permissions.rs`)은 `cmd /c "del x"` 처럼 따옴표 안에 든 명령도 봐야 하고,
//! `Write-Output "cmd /c del x"` 처럼 글자일 뿐인 것은 보지 말아야 한다. 둘을 가르는 것은
//! "그 낱말이 실행 프로그램인가" 이므로, 부분 문자열이 아니라 낱말 단위로 본다.
//! 셸 문법 전체를 해석하지는 않는다(최선의 추정).

use regex::Regex;
use std::collections::HashMap;

/// 낱말 하나. `text` 는 따옴표를 벗긴 내용이다.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Token {
    pub text: String,
    /// 낱말의 전부나 일부가 따옴표 안이었다.
    pub quoted: bool,
}

/// `;` `|` `&` 줄바꿈 괄호로 나뉜 한 토막.
#[derive(Debug, Clone, Default)]
pub(crate) struct Segment {
    pub tokens: Vec<Token>,
    /// 앞 토막의 출력을 파이프로 받는다.
    pub piped: bool,
}

/// 문자열에 실려 실행될 것들.
#[derive(Debug, Default)]
pub(crate) struct Nested {
    /// 셸이 해석할 스크립트.
    pub shell: Vec<String>,
    /// 인터프리터(python · node · ruby · perl) 코드.
    pub code: Vec<String>,
    /// 인코딩되었거나 표준 입력으로 받아 내용을 볼 수 없는 실행이 있다.
    pub opaque: bool,
}

/// PowerShell 이 셸인 플랫폼에서는 역슬래시가 이스케이프가 아니다 — `"C:\x\"` 는 거기서 닫힌다.
const BACKSLASH_ESCAPES: bool = !cfg!(windows);

pub(crate) fn segments(command: &str) -> Vec<Segment> {
    let chars: Vec<char> = command.chars().collect();
    let mut out: Vec<Segment> = Vec::new();
    let mut seg = Segment::default();
    let mut word = String::new();
    let mut started = false;
    let mut quoted = false;
    let mut quote: Option<char> = None;
    let mut i = 0;

    fn flush(seg: &mut Segment, word: &mut String, started: &mut bool, quoted: &mut bool) {
        if *started {
            seg.tokens.push(Token {
                text: std::mem::take(word),
                quoted: *quoted,
            });
        }
        *started = false;
        *quoted = false;
    }

    while i < chars.len() {
        let ch = chars[i];
        let next = chars.get(i + 1).copied();
        if let Some(q) = quote {
            if q == '"' {
                let escaped = match (ch, next) {
                    ('`', Some('"' | '`' | '$')) => true,
                    ('\\', Some('"' | '\\')) => BACKSLASH_ESCAPES,
                    _ => false,
                };
                if escaped {
                    word.push(next.unwrap_or(ch));
                    i += 2;
                    continue;
                }
            } else if ch == '\'' && next == Some('\'') {
                // PowerShell 의 `''` — 글자 `'` 하나.
                word.push('\'');
                i += 2;
                continue;
            }
            if ch == q {
                quote = None;
            } else {
                word.push(ch);
            }
            i += 1;
            continue;
        }
        match ch {
            '"' | '\'' => {
                quote = Some(ch);
                started = true;
                quoted = true;
            }
            // PowerShell 낱말 속 백틱은 사라진다 (`Re`move-Item`). 줄 끝 백틱은 줄 잇기.
            '`' if cfg!(windows) => {
                if next == Some('\n') {
                    i += 1;
                }
            }
            ' ' | '\t' | '\r' | ',' => flush(&mut seg, &mut word, &mut started, &mut quoted),
            '&' if word.ends_with('>') => {
                word.push(ch);
            }
            '\n' | ';' | '|' | '&' | '(' | ')' | '{' | '}' => {
                flush(&mut seg, &mut word, &mut started, &mut quoted);
                let pipe = ch == '|' && next != Some('|');
                if (ch == '|' || ch == '&') && next == Some(ch) {
                    i += 1;
                }
                if !seg.tokens.is_empty() {
                    out.push(std::mem::take(&mut seg));
                    seg.piped = pipe;
                } else {
                    seg.piped |= pipe;
                }
            }
            _ => {
                word.push(ch);
                started = true;
            }
        }
        i += 1;
    }
    flush(&mut seg, &mut word, &mut started, &mut quoted);
    if !seg.tokens.is_empty() {
        out.push(seg);
    }
    out
}

/// 낱말이 가리키는 프로그램 이름(소문자, 경로·실행 확장자 제거). 따옴표 낱말은 이름만이거나
/// `.exe` 경로일 때만 프로그램으로 본다 — `"cmd /c del x"` 라는 글은 프로그램이 아니다.
pub(crate) fn program_name(token: &Token) -> Option<String> {
    let t = token.text.trim();
    let base = t.rsplit(['/', '\\']).next()?.to_ascii_lowercase();
    if base.is_empty() {
        return None;
    }
    let name = [".exe", ".com", ".cmd"]
        .iter()
        .find_map(|ext| base.strip_suffix(ext))
        .unwrap_or(&base)
        .to_string();
    if token.quoted && !base.ends_with(".exe") && !t.eq_ignore_ascii_case(&name) {
        return None;
    }
    Some(name)
}

/// 명령 앞에 붙어도 명령 자리를 유지하는 낱말.
const WRAPPERS: &[&str] = &[
    "&", ".", "sudo", "call", "exec", "command", "xargs", "time", "nohup", "env",
];

/// 토막에서 실행 프로그램이 놓이는 첫 자리 (`$x = cmd …` 와 앞붙임 낱말을 건너뛴다).
pub(crate) fn command_index(tokens: &[Token]) -> usize {
    let mut i = 0;
    if tokens.len() > 2 && tokens[0].text.starts_with('$') && tokens[1].text == "=" {
        i = 2;
    }
    while i < tokens.len() && WRAPPERS.contains(&tokens[i].text.to_ascii_lowercase().as_str()) {
        i += 1;
    }
    i
}

fn join(tokens: &[Token]) -> String {
    tokens
        .iter()
        .map(|t| t.text.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}

/// `-name` / `/name` 플래그의 이름(소문자). 플래그가 아니면 `None`.
fn flag_name(token: &Token, slash: bool) -> Option<String> {
    if token.quoted {
        return None;
    }
    let t = token.text.as_str();
    let rest = t
        .strip_prefix('-')
        .or_else(|| if slash { t.strip_prefix('/') } else { None })?;
    let name = rest.trim_start_matches('-').to_ascii_lowercase();
    (!name.is_empty()).then_some(name)
}

fn powershell(rest: &[Token], at_command: bool, out: &mut Nested) {
    let mut k = 0;
    while k < rest.len() {
        let Some(flag) = flag_name(&rest[k], true) else {
            // 위치 인자는 스크립트다 (명령 자리의 powershell 일 때만).
            if at_command {
                out.shell.push(join(&rest[k..]));
            }
            return;
        };
        if "command".starts_with(&flag) {
            let script = join(&rest[k + 1..]);
            if script.trim() == "-" {
                out.opaque = true;
            }
            out.shell.push(script);
            return;
        }
        if flag == "ec" || (!flag.starts_with("ex") && "encodedcommand".starts_with(&flag)) {
            out.opaque = true;
            return;
        }
        if "file".starts_with(&flag) {
            return;
        }
        let takes_value = flag == "ep"
            || ["executionpolicy", "windowstyle", "version", "inputformat", "outputformat", "workingdirectory", "configurationname"]
                .iter()
                .any(|long| long.starts_with(&flag));
        k += if takes_value { 2 } else { 1 };
    }
}

fn cmd(rest: &[Token], out: &mut Nested) {
    for (k, token) in rest.iter().enumerate() {
        let lower = token.text.to_ascii_lowercase();
        let Some(switch) = lower.strip_prefix('/') else {
            continue;
        };
        let switch = switch.trim_start_matches('/');
        if switch.starts_with('c') || switch.starts_with('k') {
            let script = format!("{} {}", &switch[1..], join(&rest[k + 1..]));
            out.shell.push(script.trim().to_string());
            return;
        }
    }
}

fn posix_shell(rest: &[Token], out: &mut Nested) {
    for (k, token) in rest.iter().enumerate() {
        match flag_name(token, false) {
            Some(flag) if !token.text.starts_with("--") && flag.contains('c') => {
                if let Some(script) = rest.get(k + 1) {
                    out.shell.push(script.text.clone());
                }
                return;
            }
            Some(_) => {}
            None => return,
        }
    }
}

fn wsl(rest: &[Token], out: &mut Nested) {
    let mut k = 0;
    while k < rest.len() {
        match rest[k].text.to_ascii_lowercase().as_str() {
            "-d" | "--distribution" | "-u" | "--user" | "--cd" => k += 2,
            "-e" | "--exec" | "--" => k += 1,
            t if t.starts_with('-') => k += 1,
            _ => {
                out.shell.push(join(&rest[k..]));
                return;
            }
        }
    }
}

fn start_process(rest: &[Token], out: &mut Nested) {
    let mut parts: Vec<Token> = Vec::new();
    let mut k = 0;
    while k < rest.len() {
        match flag_name(&rest[k], false) {
            Some(f) if "argumentlist".starts_with(&f) || f == "args" || "filepath".starts_with(&f) => k += 1,
            Some(f) if ["wait", "passthru", "nonewwindow", "usenewenvironment", "loaduserprofile"].iter().any(|s| s.starts_with(&f)) => k += 1,
            Some(_) => k += 2,
            None => {
                parts.push(rest[k].clone());
                k += 1;
            }
        }
    }
    if !parts.is_empty() {
        out.shell.push(join(&parts));
    }
}

fn interpreter(rest: &[Token], code_flags: &[&str], value_flags: &[&str], out: &mut Nested) {
    let mut k = 0;
    while k < rest.len() {
        if rest[k].quoted || !rest[k].text.starts_with('-') {
            return;
        }
        let flag = rest[k].text.to_ascii_lowercase();
        if flag == "-m" {
            return;
        }
        if code_flags.contains(&flag.as_str()) {
            if let Some(code) = rest.get(k + 1) {
                out.code.push(code.text.clone());
            }
            k += 2;
            continue;
        }
        // 값을 받는 플래그는 대소문자를 가린다 (perl 의 `-I dir` 와 `-i`).
        k += if value_flags.contains(&rest[k].text.as_str()) { 2 } else { 1 };
    }
}

/// `command` 안에서 한 단계 안쪽에 실린 스크립트를 찾는다.
pub(crate) fn nested(command: &str) -> Nested {
    let mut out = Nested::default();
    let segs = segments(command);
    for seg in &segs {
        let start = command_index(&seg.tokens);
        for (i, token) in seg.tokens.iter().enumerate() {
            let Some(name) = program_name(token) else {
                continue;
            };
            let rest = &seg.tokens[i + 1..];
            let at_command = i == start;
            let before = (out.shell.len(), out.code.len(), out.opaque);
            let mut reads_stdin = false;
            match name.as_str() {
                "powershell" | "pwsh" => {
                    powershell(rest, at_command, &mut out);
                    reads_stdin = true;
                }
                "cmd" => {
                    cmd(rest, &mut out);
                    reads_stdin = true;
                }
                "bash" | "sh" | "zsh" | "dash" | "ksh" => {
                    posix_shell(rest, &mut out);
                    reads_stdin = true;
                }
                "wsl" => wsl(rest, &mut out),
                "python" | "python3" | "pythonw" | "py" => interpreter(rest, &["-c"], &["-X", "-W"], &mut out),
                "node" => interpreter(rest, &["-e", "--eval", "-p", "--print"], &["-r", "--require"], &mut out),
                "ruby" | "perl" => interpreter(rest, &["-e"], &["-I", "-r"], &mut out),
                "start-process" | "saps" | "start" if at_command => start_process(rest, &mut out),
                _ => {}
            }
            // 파이프로 받은 글을 그대로 실행하는 셸 — 내용을 볼 수 없다.
            if reads_stdin
                && at_command
                && seg.piped
                && before == (out.shell.len(), out.code.len(), out.opaque)
                && rest.iter().all(|t| t.text.starts_with('-') || t.text.starts_with('/'))
            {
                out.opaque = true;
            }
        }
    }
    // 문자열을 코드로 만드는 구문 — 따옴표 낱말을 스크립트로 본다.
    let lower = command.to_ascii_lowercase();
    if lower.contains("scriptblock]::create")
        || lower.contains("invoke-expression")
        || lower.split(|c: char| !c.is_ascii_alphanumeric() && c != '-').any(|w| w == "iex")
    {
        out.shell.extend(
            segs.iter()
                .flat_map(|s| s.tokens.iter())
                .filter(|t| t.quoted)
                .map(|t| t.text.clone()),
        );
    }
    if let Some(expanded) = expand_literal_invocations(command) {
        out.shell.push(expanded);
    }
    // 자기 자신을 다시 넣으면 끝나지 않는다.
    out.shell.retain(|s| s.trim() != command.trim() && !s.trim().is_empty());
    out
}

/// 코드가 셸을 부를 때, 그 코드 안의 문자열 낱말들(각각, 그리고 이어 붙인 것).
pub(crate) fn shell_strings_in_code(code: &str) -> Vec<String> {
    let lower = code.to_ascii_lowercase();
    const SHELLS_OUT: &[&str] = &["system(", "system ", "popen", "subprocess", "exec(", "execsync", "spawn", "child_process", "`"];
    if !SHELLS_OUT.iter().any(|m| lower.contains(m)) {
        return Vec::new();
    }
    let literals: Vec<Token> = segments(code)
        .into_iter()
        .flat_map(|s| s.tokens.into_iter())
        .filter(|t| t.quoted)
        .collect();
    if literals.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<String> = literals.iter().map(|t| t.text.clone()).collect();
    out.push(join(&literals));
    out
}

/// 같은 명령에서 `$이름 = …` 으로 대입한 값. 글자 그대로의 대입만 `Some`, 하나라도 다른 방식이면 `None`.
pub(crate) fn assignments(command: &str) -> HashMap<String, Option<Vec<String>>> {
    static ANY: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    static LITERAL: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let any = ANY.get_or_init(|| Regex::new(r"\$([A-Za-z_]\w*)\s*=").expect("regex"));
    let literal = LITERAL.get_or_init(|| {
        Regex::new(r#"^\s*(?:'([^']*)'|"([^"$`]*)"|([A-Za-z0-9_.\\/:-]+))[ \t\r]*(?:$|[;\n|&)}])"#).expect("regex")
    });
    let mut out: HashMap<String, Option<Vec<String>>> = HashMap::new();
    for cap in any.captures_iter(command) {
        let end = cap.get(0).map(|m| m.end()).unwrap_or(0);
        // `==` 비교는 대입이 아니다.
        if command[end..].starts_with('=') {
            continue;
        }
        let name = cap[1].to_ascii_lowercase();
        let value = literal.captures(&command[end..]).and_then(|c| {
            c.get(1).or_else(|| c.get(2)).or_else(|| c.get(3)).map(|m| m.as_str().to_string())
        });
        let slot = out.entry(name).or_insert_with(|| Some(Vec::new()));
        match (slot.as_mut(), value) {
            (Some(values), Some(v)) => values.push(v),
            _ => *slot = None,
        }
    }
    out
}

/// `& $이름` 으로 부르는 변수 이름들(`$env:…` 제외).
pub(crate) fn invoked_variables(command: &str) -> Vec<String> {
    static CALL: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let call = CALL.get_or_init(|| Regex::new(r"&\s*\$([A-Za-z_]\w*)(:?)").expect("regex"));
    call.captures_iter(command)
        .filter(|c| c.get(2).map(|m| m.as_str().is_empty()).unwrap_or(true))
        .map(|c| c[1].to_ascii_lowercase())
        .collect()
}

/// 글자 그대로 대입한 변수를 `& $이름` 자리에 펼친 명령. 펼칠 것이 없으면 `None`.
fn expand_literal_invocations(command: &str) -> Option<String> {
    let assigned = assignments(command);
    let mut expanded = command.to_string();
    let mut changed = false;
    for name in invoked_variables(command) {
        let Some(Some(values)) = assigned.get(&name) else {
            continue;
        };
        let Some(value) = values.last() else {
            continue;
        };
        let Ok(re) = Regex::new(&format!(r"(?i)&\s*\${name}\b")) else {
            continue;
        };
        // 공백이 있는 값(경로)만 따옴표로 감싼다 — 낱말 하나인 값은 그대로 두어야 명령으로 보인다.
        let replacement = if value.contains(char::is_whitespace) {
            format!("& \"{value}\"")
        } else {
            format!("& {value}")
        };
        expanded = re
            .replace_all(&expanded, regex::NoExpand(&replacement))
            .into_owned();
        changed = true;
    }
    changed.then_some(expanded)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(command: &str) -> Vec<Vec<String>> {
        segments(command)
            .iter()
            .map(|s| s.tokens.iter().map(|t| t.text.clone()).collect())
            .collect()
    }

    #[test]
    fn splits_outside_quotes_only() {
        assert_eq!(
            words(r#"echo "a; b | c" ; dir"#),
            vec![vec!["echo".to_string(), "a; b | c".to_string()], vec!["dir".to_string()]]
        );
        assert_eq!(words("x 2>&1 | y"), vec![vec!["x".to_string(), "2>&1".to_string()], vec!["y".to_string()]]);
    }

    #[test]
    fn nested_scripts_are_found_through_flags() {
        for (command, inner) in [
            (r#"cmd /c "del a.txt""#, "del a.txt"),
            (r#"cmd.exe /C erase a.txt"#, "erase a.txt"),
            (r#"powershell -NoProfile -ExecutionPolicy Bypass -Command "Remove-Item a""#, "Remove-Item a"),
            (r#"pwsh -NoProfile "Remove-Item a""#, "Remove-Item a"),
            (r#"bash -lc 'rm a'"#, "rm a"),
            (r#"Start-Process cmd -ArgumentList '/c del a' -Wait"#, "cmd /c del a"),
        ] {
            let found = nested(command).shell;
            assert!(found.iter().any(|s| s == inner), "{command} -> {found:?}");
        }
    }

    #[test]
    fn text_mentioning_a_shell_is_not_nested() {
        for command in [
            r#"Write-Output "cmd /c del a""#,
            r#"git commit -m "bash -c rm""#,
            r#"Select-String -Pattern 'powershell -Command Remove-Item' x.md"#,
            "Get-Process powershell",
        ] {
            assert!(nested(command).shell.is_empty(), "{command}");
        }
    }

    #[test]
    fn opaque_executions_are_marked() {
        for command in [
            "powershell -NoProfile -e cgBt",
            "powershell -ec cgBt",
            "Get-Content x.ps1 | powershell -NoProfile",
            "echo x | bash",
        ] {
            assert!(nested(command).opaque, "{command}");
        }
        assert!(!nested("powershell -ep Bypass -File x.ps1").opaque);
    }

    #[test]
    fn literal_assignments_only() {
        let a = assignments("$py = 'python'; $c = 'Re' + 'move'; if ($z == 1) { }");
        assert_eq!(a.get("py"), Some(&Some(vec!["python".to_string()])));
        assert_eq!(a.get("c"), Some(&None));
        assert!(!a.contains_key("z"));
    }
}
