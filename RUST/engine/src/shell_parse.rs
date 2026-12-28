//! 셸 명령 분석 보조 — 따옴표를 이해하는 낱말 분리와, 다른 셸·인터프리터에 **문자열로 실려
//! 실행될 스크립트** 추출 (`N-02`).
//!
//! 권한 판정(`permissions.rs`)은 `cmd /c "del x"` 처럼 따옴표 안에 든 명령도 봐야 하고,
//! `Write-Output "cmd /c del x"` 처럼 글자일 뿐인 것은 보지 말아야 한다. 둘을 가르는 것은
//! "그 낱말이 실행 프로그램인가" 이므로, 부분 문자열이 아니라 낱말 단위로 본다.
//! 셸 문법 전체를 해석하지는 않는다(최선의 추정).

use regex::Regex;
use std::borrow::Cow;
use std::collections::HashMap;

/// 낱말 하나. `text` 는 따옴표를 벗긴 내용이다.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Token {
    pub text: String,
    /// 낱말의 전부나 일부가 따옴표 안이었다.
    pub quoted: bool,
}

/// PowerShell 의 `"""a b"""` 는 따옴표 글자까지 넘기고, 받는 프로그램이 그것을 벗긴다 — 한 쌍이 전체를 감쌌으면 벗긴 글.
pub(crate) fn unwrapped(text: &str) -> &str {
    text.strip_prefix('"').and_then(|t| t.strip_suffix('"')).filter(|t| !t.contains('"')).unwrap_or(text)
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
    /// 넘기는 동안 따옴표가 빠지거나 살아남아 실행될 수 있는 글. **명령**을 찾을 때만 본다 — 공백 든 경로가 쪼개져 있을 수
    /// 있어, 작업 폴더 밖인지는 `shell` 로만 따진다.
    pub live: Vec<String>,
    /// 인터프리터(python · node · ruby · perl) 코드.
    pub code: Vec<String>,
    /// 인코딩되었거나 표준 입력으로 받아 내용을 볼 수 없는 실행이 있다.
    pub opaque: bool,
    /// 넘긴 글 속의 셸을 들여다보는 중이다 — 그 안의 셸까지 다시 따라가지 않는다.
    inner: bool,
}

impl Nested {
    /// 실행될 수 있는 글 모두 — 삭제 · 종료 같은 명령을 찾을 때 쓴다.
    pub(crate) fn scripts(&self) -> impl Iterator<Item = &String> {
        self.shell.iter().chain(&self.live)
    }
}

/// 뒤에 실린 글을 실행하는 프로그램 — `nested` 는 이것들만 들여다본다.
const RUNNERS: &[&str] = &[
    "powershell", "pwsh", "cmd", "bash", "sh", "zsh", "dash", "ksh", "wsl", "forfiles", "python", "python3", "pythonw",
    "py", "node", "ruby", "perl", "php", "bun", "deno", "tsx", "ts-node", "start-process", "saps", "start", "eval",
];

fn runner_name(token: &Token) -> Option<String> {
    program_name(token)
        // `python3.11` · `python312w` 도 파이썬이다.
        .map(|name| match name.strip_prefix("python") {
            Some(version) if version.trim_end_matches('w').chars().all(|c| c.is_ascii_digit() || c == '.') => "python".to_string(),
            _ => name,
        })
        .filter(|name| RUNNERS.contains(&name.as_str()))
}

fn names_runner(script: &str) -> bool {
    segments(script).iter().any(|s| s.tokens.iter().any(|t| runner_name(t).is_some()))
}

/// PowerShell 이 셸인 플랫폼에서는 역슬래시가 이스케이프가 아니다 — `"C:\x\"` 는 거기서 닫힌다.
const BACKSLASH_ESCAPES: bool = !cfg!(windows);

/// PowerShell 이 따옴표로 읽는 글자면 그 종류 — 문서 편집기가 바꿔 놓은 둥근 따옴표도 같은 일을 한다.
pub(crate) fn quote_kind(ch: char) -> Option<char> {
    match ch {
        '\'' | '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}' => Some('\''),
        '"' | '\u{201C}' | '\u{201D}' | '\u{201E}' => Some('"'),
        _ => None,
    }
}

/// 둥근 따옴표를 뗀 글 — PowerShell 밖에서는 글자일 뿐인데, 남기면 [`plain`] 이 따옴표로 읽는다.
fn without_round_quotes(script: &str) -> String {
    script.chars().filter(|c| c.is_ascii() || quote_kind(*c).is_none()).collect()
}

/// 셸이 읽는 대로 앞에서부터 옮겨 적는 중인 글.
#[derive(Default)]
struct Reading {
    text: String,
    /// 열려 있는 따옴표.
    quote: Option<char>,
    /// 열린 것이 여러 줄 글(`@"` … `"@`)이다 — 안의 따옴표는 글자다.
    here: bool,
    /// 큰따옴표 안에서 열린 `$(` 마다 — 그 앞까지의 글, 아직 닫히지 않은 괄호 수, 그 글이 여러 줄 글이었는지. 그 안의 글은 다시 명령이다.
    outer: Vec<(String, usize, bool)>,
    /// 맨 바깥 `$( … )` 안의 글들.
    inside: Vec<String>,
    /// 그 글을 바깥 큰따옴표 안의 글자로 적을 때 쓰는 이스케이프 — 없으면 적힌 그대로 둔다.
    escape: Option<char>,
}

impl Reading {
    fn enter(&mut self) {
        self.outer.push((std::mem::take(&mut self.text), 1, std::mem::take(&mut self.here)));
        self.quote = None;
    }

    /// 따옴표 밖의 괄호 하나. `enter` 한 자리가 닫히면 다시 그 큰따옴표 안이다.
    fn paren(&mut self, ch: char) {
        if let Some((_, depth, _)) = self.outer.last_mut() {
            *depth = if ch == '(' { *depth + 1 } else { *depth - 1 };
        }
        let Some((before, _, here)) = self.outer.pop_if(|(_, depth, _)| *depth == 0) else {
            self.text.push(ch);
            return;
        };
        let code = std::mem::replace(&mut self.text, before);
        (self.quote, self.here) = (Some('"'), here);
        // 맨 바깥 것만 — 단계마다 하면 이스케이프가 두 배씩 불어난다.
        match self.escape.filter(|_| self.outer.is_empty()) {
            Some(escape) => {
                for ch in format!("$({code})").chars() {
                    let ch = quote_kind(ch).filter(|q| *q == '"').unwrap_or(ch);
                    self.text.extend((ch == '"' || ch == '$' || ch == escape).then_some(escape));
                    self.text.push(ch);
                }
            }
            None => self.text.extend(["$(", &code, ")"]),
        }
        if self.outer.is_empty() {
            self.inside.push(code);
        }
    }

    /// 닫히지 않은 `$(` 는 글자로 둔다.
    fn finish(self) -> String {
        let mut text: String = self.outer.iter().flat_map(|(before, ..)| [before.as_str(), "$("]).collect();
        text.push_str(&self.text);
        text
    }
}

/// 셸이 읽는 대로 주석을 지우고 여러 줄 글을 보통 따옴표 글로 바꾼다. 그대로 두면 주석이나 글 속의 `don't` 하나가 그 뒤의 따옴표
/// 짝을 모두 어긋나게 해, 뒤의 명령이 글로 보이거나 글이 명령으로 보인다. 큰따옴표 안의 `$(foo "it's")` 도 같은 까닭으로 글자로 적는다.
pub(crate) fn plain(command: &str) -> Cow<'_, str> {
    let marks = ["#", "@", "`", "--%", "$("];
    let round = |c: char| !c.is_ascii() && quote_kind(c).is_some();
    if cfg!(windows) && !command.contains(round) && !marks.iter().any(|mark| command.contains(mark)) {
        return Cow::Borrowed(command);
    }
    Cow::Owned(read(command).finish())
}

/// 큰따옴표 글(`@"` … `"@` 포함) 안의 맨 바깥 `$( … )` 에 든 글 — 문자열 안에서도 실행된다 (`"지움 $(rm x)"`). 따옴표 밖의 것은
/// [`segments`] 가 나눈다.
pub(crate) fn subexpressions(command: &str) -> Vec<String> {
    read(command).inside
}

fn read(command: &str) -> Reading {
    if cfg!(windows) {
        read_powershell(command)
    } else {
        read_posix(command, Some('\\'))
    }
}

/// PowerShell 의 글자 규칙 — PowerShell 5.1 의 분석기가 끊는 자리와 맞춰 보았다.
fn read_powershell(command: &str) -> Reading {
    let mut out = Reading { escape: Some('`'), ..Default::default() };
    // `word` 는 지금 낱말의 첫 글자다.
    let (mut rest, mut prev, mut word) = (command, '\n', '\n');
    // 닫는 표시가 마지막으로 나오는 자리(글 끝까지의 길이). 여는 표시마다 찾으면 닫히지 않은 것이 되풀이된 글에서 끝나지 않는다.
    let last = ['\'', '"'].map(|quote| last_closing(command, quote));
    let last_comment = command.rfind("#>").map_or(usize::MAX, |at| command.len() - at);
    while let Some(ch) = rest.chars().next() {
        let outside = out.quote.is_none();
        // 낱말이 시작하는 자리인가 — `C#` · `me@'x'` 의 표시는 낱말의 한 글자다. 따옴표로 시작한 낱말은 그 따옴표가 닫히면 끝난다.
        let fresh = prev.is_whitespace()
            || ";(){}|&,".contains(prev)
            || (outside && quote_kind(prev).is_some() && quote_kind(word).is_some());
        if outside && fresh {
            word = ch;
        }
        let mut taken = ch.len_utf8();
        match (out.quote, ch) {
            (None | Some('"'), '`') => {
                let next = rest[1..].chars().next();
                taken += next.map_or(0, char::len_utf8);
                // 따옴표 밖의 `` `' `` 는 글자다 — 남기면 뒤의 짝이 어긋난다.
                if !outside || !next.is_some_and(|c| c == '#' || quote_kind(c).is_some()) {
                    out.text.push_str(&rest[..taken]);
                }
                // 줄 끝의 백틱은 줄을 잇고, 그 밖에는 뒤의 글자까지 낱말의 한 글자다.
                (rest, prev) = (&rest[taken..], next.filter(|c| outside && matches!(c, '\r' | '\n')).unwrap_or('`'));
                continue;
            }
            (Some('"'), '$') if rest.starts_with("$(") => {
                out.enter();
                (rest, prev) = (&rest[2..], '(');
                continue;
            }
            (Some(open), _) if out.here => {
                // 여러 줄 글을 닫는 표시는 줄 맨 앞에 온다. 그 밖의 따옴표는 겹쳐 적어 글자로 남긴다 — 곧은 것으로 바꾸면 이 글을 받는
                // bash 에게는 글자일 뿐인 `don’t` 의 둥근 따옴표가 문자열을 연다.
                if let Some(len) = closing(rest, open).filter(|_| prev == '\n') {
                    out.text.extend(['@', ' ', open]);
                    (out.quote, out.here, rest, prev) = (None, false, &rest[len..], ' ');
                    continue;
                }
                if quote_kind(ch) == Some(open) {
                    out.text.extend([ch, ch]);
                    (rest, prev) = (&rest[taken..], ch);
                    continue;
                }
            }
            (Some(open), _) if quote_kind(ch) == Some(open) => {
                // 겹친 따옴표는 글자 하나다.
                if let Some(second) = rest[taken..].chars().next().filter(|c| quote_kind(*c) == Some(open)) {
                    out.text.extend([second, second]);
                    (rest, prev) = (&rest[taken + second.len_utf8()..], second);
                    continue;
                }
                out.quote = None;
            }
            // `--%` 뒤는 줄 끝이나 파이프까지 적힌 그대로 넘어간다.
            (None, '-') if fresh && rest.strip_prefix("--%").is_some_and(|after| after.chars().next().is_none_or(char::is_whitespace)) => {
                let mut quoted = false;
                let end = rest.find(|c| {
                    quoted ^= c == '"';
                    c == '\n' || (c == '|' && !quoted)
                });
                let end = end.unwrap_or(rest.len());
                out.text.push_str(&paired(&rest[..end]));
                (rest, prev) = (&rest[end..], ' ');
                continue;
            }
            (None, '#') if fresh => {
                (rest, prev) = (&rest[rest.find('\n').unwrap_or(rest.len())..], ' ');
                continue;
            }
            (None, '<') if fresh && rest.starts_with("<#") && rest.len() - 2 >= last_comment => {
                let end = rest[2..].find("#>").map_or(rest.len(), |end| end + 4);
                out.text.push(' ');
                (rest, prev) = (&rest[end..], ' ');
                continue;
            }
            // `[xml]@'` · `$a+@'` 처럼 붙여 써도 여러 줄 글이다.
            (None, '@') if fresh || "=:][+!".contains(prev) => {
                // 뒤에 닫는 표시가 없으면 글이 아니다.
                if let Some((quote, body)) = here_string(rest).filter(|(quote, body)| body.len() >= last[usize::from(*quote == '"')]) {
                    out.text.extend([quote, '@']);
                    (out.quote, out.here, rest, prev) = (Some(quote), true, body, ' ');
                    continue;
                }
            }
            // `${#a}` 는 변수 이름이다.
            (None, '$') if rest.starts_with("${") => {
                let end = rest.find('}').map_or(rest.len(), |end| end + 1);
                out.text.push_str(&rest[..end]);
                (rest, prev) = (&rest[end..], '$');
                continue;
            }
            (None, '(' | ')') => {
                out.paren(ch);
                (rest, prev) = (&rest[1..], ch);
                continue;
            }
            (None, _) => out.quote = quote_kind(ch),
            _ => {}
        }
        // 여닫는 따옴표는 곧은 것으로 적는다 — `“it's”` 의 `'` 가 따옴표로 보이지 않게.
        let turned = out.quote.is_none() != outside;
        out.text.push(quote_kind(ch).filter(|_| turned).unwrap_or(ch));
        (rest, prev) = (&rest[taken..], ch);
    }
    out
}

/// 따옴표가 글자일 뿐인 줄 — 짝이 맞지 않으면 뒤의 짝까지 어긋나므로 뗀다.
fn paired(line: &str) -> String {
    let paired = ['\'', '"'].iter().all(|q| line.matches(*q).count() % 2 == 0);
    line.chars().filter(|c| paired || !matches!(c, '\'' | '"')).collect()
}

/// `text` 가 여러 줄 글(`@'` 줄바꿈 … 줄바꿈 `'@`)을 열면 그 따옴표와, 첫 줄바꿈부터의 글.
fn here_string(text: &str) -> Option<(char, &str)> {
    let mark = text[1..].chars().next()?;
    let body = text[1 + mark.len_utf8()..].trim_start_matches(|c: char| c != '\n' && c.is_whitespace());
    quote_kind(mark).filter(|_| body.starts_with('\n')).map(|quote| (quote, body))
}

/// `line` 이 `quote` 로 연 여러 줄 글을 닫는 표시로 시작하면 그 길이.
fn closing(line: &str, quote: char) -> Option<usize> {
    let mark = line.chars().next().filter(|c| quote_kind(*c) == Some(quote))?;
    line[mark.len_utf8()..].starts_with('@').then_some(mark.len_utf8() + 1)
}

/// 여러 줄 글을 닫는 마지막 줄 — 그 앞의 줄바꿈부터 글 끝까지의 길이. 없으면 `usize::MAX`.
fn last_closing(text: &str, quote: char) -> usize {
    text.rmatch_indices('\n').find(|(at, _)| closing(&text[at + 1..], quote).is_some()).map_or(usize::MAX, |(at, _)| text.len() - at)
}

/// bash 의 글자 규칙. 글자일 뿐인 따옴표(`don\'t`)도 지우고, 백틱 실행은 `$( … )` 로 쓴다. heredoc 의 글은 실행될 수도
/// (`bash <<EOF`) 있어 남기되, 그 안에서 짝이 맞지 않는 따옴표는 뗀다.
fn read_posix(script: &str, escape: Option<char>) -> Reading {
    static HEREDOC: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let heredoc = HEREDOC.get_or_init(|| Regex::new(r#"^<<-?[ \t]*(?:'([^'\n]+)'|"([^"\n]+)"|\\?([A-Za-z_][\w.-]*))"#).expect("regex"));
    let script = without_round_quotes(script);
    let mut out = Reading { escape, ..Default::default() };
    // 기다리는 heredoc 의 끝 표시들과, 찾아도 없던 것들.
    let (mut ends, mut missing): (Vec<&str>, Vec<&str>) = Default::default();
    let (mut rest, mut prev, mut ticks) = (script.as_str(), '\n', false);
    while let Some(ch) = rest.chars().next() {
        let mut taken = ch.len_utf8();
        let next = rest[taken..].chars().next();
        let mut keep = true;
        match (out.quote, ch) {
            // `$'…'` 안에서는 `\'` 가 글자다 — 여는 자리를 `$` 로 적어 둔다.
            (Some('\'' | '$'), '\'') => out.quote = None,
            (Some('\''), _) => {}
            (_, '\\') => {
                taken += next.map_or(0, char::len_utf8);
                keep = !matches!(next, Some('\'' | '"' | '`' | '#'));
            }
            (Some('$'), _) => {}
            (open, '`') => {
                ticks = !ticks;
                keep = false;
                match (open, ticks) {
                    (Some(_), _) => out.enter(),
                    (None, true) => {
                        out.text.push('$');
                        out.paren('(');
                    }
                    (None, false) => out.paren(')'),
                }
            }
            (Some(_), '$') if next == Some('(') => {
                out.enter();
                (taken, keep) = (2, false);
            }
            (Some(_), _) => out.quote = out.quote.filter(|q| *q != ch),
            (None, '\'') => out.quote = Some(if prev == '$' { '$' } else { '\'' }),
            (None, '"') => out.quote = Some('"'),
            // 낱말 속의 `#` 는 글자다 — 남기면 PowerShell 의 주석으로 보일 수 있다 (`${#a}` · `'a'#b`).
            (None, '#') => {
                keep = false;
                if prev.is_whitespace() || ";|&()".contains(prev) {
                    taken = rest.find('\n').unwrap_or(rest.len());
                }
            }
            (None, '(' | ')') => {
                out.paren(ch);
                keep = false;
            }
            (None, '<') if next == Some('<') => {
                let end = heredoc.captures(rest).and_then(|c| c.iter().skip(1).flatten().next().map(|m| m.as_str()));
                ends.extend(end.filter(|end| !missing.contains(end)));
                taken = rest.find(|c| c != '<').unwrap_or(rest.len());
            }
            (None, '\n') if !ends.is_empty() => {
                for end in ends.drain(..) {
                    let Some(len) = heredoc_len(&rest[taken..], end) else {
                        missing.push(end);
                        break;
                    };
                    out.text.push('\n');
                    out.text.extend(rest[taken..taken + len].split_inclusive('\n').map(paired));
                    taken += len;
                    keep = false;
                }
            }
            _ => {}
        }
        if keep {
            out.text.push_str(&rest[..taken]);
        }
        (prev, rest) = (rest[..taken].chars().next_back().unwrap_or(ch), &rest[taken..]);
    }
    out
}

/// 다른 셸에 넘기는 bash 스크립트를 이 모듈이 읽는 꼴로.
fn plain_posix(script: &str) -> String {
    read_posix(script, if cfg!(windows) { None } else { Some('\\') }).finish()
}

/// heredoc 의 글 — 끝 표시 줄까지의 길이. 끝 표시가 없으면 `None`.
fn heredoc_len(text: &str, end: &str) -> Option<usize> {
    let mut len = 0;
    text.split_inclusive('\n').find_map(|line| {
        len += line.len();
        (line.trim_start_matches('\t').trim_end_matches(['\r', '\n']) == end).then_some(len)
    })
}

pub(crate) fn segments(command: &str) -> Vec<Segment> {
    let chars: Vec<char> = plain(command).chars().collect();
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
                    // PowerShell 의 `""` — 글자 `"` 하나. 그 밖의 셸에서는 닫았다가 다시 여는 것이다.
                    ('"', Some('"')) => !BACKSLASH_ESCAPES,
                    ('\\', Some('"' | '\\' | '$')) => BACKSLASH_ESCAPES,
                    // 겹쳐 적은 둥근 따옴표.
                    _ => !BACKSLASH_ESCAPES && quote_kind(ch) == Some('"') && next == Some(ch),
                };
                if escaped {
                    word.push(next.unwrap_or(ch));
                    i += 2;
                    continue;
                }
            } else if quote_kind(ch) == Some('\'') && next == Some(ch) {
                // PowerShell 의 `''` — 글자 `'` 하나.
                word.push(ch);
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
                i += match next {
                    Some('\n') => 1,
                    Some('\r') if !started && chars.get(i + 2) == Some(&'\n') => 2,
                    _ => 0,
                };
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
    // cmd 의 `@del x` — `@` 는 명령을 화면에 찍지 않는다는 표시다.
    let t = token.text.trim().trim_start_matches('@');
    let base = t.rsplit(['/', '\\']).next()?.to_ascii_lowercase();
    if base.is_empty() {
        return None;
    }
    let name = [".exe", ".com", ".cmd"]
        .iter()
        .find_map(|ext| base.strip_suffix(ext))
        .unwrap_or(&base)
        .to_string();
    if matches!(name.as_str(), "$env:comspec" | "%comspec%") {
        return Some("cmd".to_string());
    }
    if token.quoted && !base.ends_with(".exe") && !t.eq_ignore_ascii_case(&name) {
        return None;
    }
    Some(name)
}

/// 명령 앞에 붙어도 명령 자리를 유지하는 낱말.
const WRAPPERS: &[&str] = &[
    "&", ".", "sudo", "call", "exec", "command", "xargs", "time", "nohup", "env",
];

/// 뒤에 명령이 오는 셸 예약어 — `for … ; do rm x` · `if … ; then rm x` · cmd 의 `if not exist x del y`.
const KEYWORDS: &[&str] = &["do", "then", "else", "elif", "if", "not", "while", "until", "!"];

/// cmd 의 `if [/i] [not] <조건> <명령>` 에서 `tokens[i]` 부터 조건이 차지하는 낱말 수. 조건 자리가 아니면 0.
fn condition_len(tokens: &[Token], i: usize) -> usize {
    let is = |at: usize, words: &[&str]| {
        tokens.get(at).is_some_and(|t| words.iter().any(|w| t.text.eq_ignore_ascii_case(w)))
    };
    if i == 0 || !is(i - 1, &["if", "not", "/i"]) {
        0
    } else if is(i, &["exist", "defined", "errorlevel"]) {
        2
    } else if is(i + 1, &["==", "equ", "neq", "lss", "leq", "gtr", "geq"]) {
        3
    } else {
        usize::from(is(i, &["/i"]) || tokens[i].text.contains("=="))
    }
}

/// 명령 앞에 붙는 환경 변수 대입 — bash 의 `A=1 rm x`.
pub(crate) fn sets_variable(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

/// 토막에서 실행 프로그램이 놓이는 첫 자리 (`$x = cmd …` · `A=1 cmd …` · 앞붙임 낱말 · cmd 의 `if` 조건을 건너뛴다).
/// 실행할 것이 없으면 `tokens.len()`.
pub(crate) fn command_index(tokens: &[Token]) -> usize {
    let mut i = 0;
    if tokens.len() > 2 && tokens[0].text.starts_with('$') && tokens[1].text == "=" {
        i = 2;
    }
    while let Some(word) = tokens.get(i).map(|t| t.text.to_ascii_lowercase()) {
        i += match condition_len(tokens, i) {
            0 if WRAPPERS.contains(&word.as_str()) || KEYWORDS.contains(&word.as_str()) || sets_variable(&word) => 1,
            0 => break,
            condition => condition,
        };
    }
    i.min(tokens.len())
}

fn join(tokens: &[Token]) -> String {
    tokens
        .iter()
        .map(|t| t.text.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}

/// 프로그램에 넘어가는 낱말들 — 출력 돌리기(`2>&1` · `> out.txt`)는 셸이 처리한다.
fn without_redirections(words: &[Token]) -> Vec<Token> {
    let mut out = Vec::new();
    let mut words = words.iter();
    while let Some(word) = words.next() {
        let target = word.text.trim_start_matches(|c: char| c.is_ascii_digit() || c == '*').strip_prefix('>');
        match target.filter(|_| !word.quoted) {
            Some(file) if file.trim_start_matches('>').is_empty() => {
                words.next();
            }
            Some(_) => {}
            None => out.push(word.clone()),
        }
    }
    out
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

/// PowerShell 5.1 이 다른 프로그램의 명령줄에 적는 인자(실측) — 따옴표 밖에 공백이 있으면 `"…"` 로 감싸고, 안쪽 따옴표는
/// 이스케이프하지 않는다.
fn on_command_line(arg: &str) -> String {
    let wrap = arg.split('"').step_by(2).any(|outside| outside.contains(char::is_whitespace));
    let quote = if wrap { "\"" } else { "" };
    format!("{quote}{arg}{quote}")
}

/// 그 인자를 받는 프로그램이 읽는 낱말들. 안쪽 따옴표는 사라지고, 감싼 인자에서는 그 안의 글이 따옴표 밖이 되어 공백에서
/// 나뉜다. `\"` 와 따옴표 안의 `""` 만 따옴표 글자로 남는다. Git 의 bash 같은 `msys` 프로그램은 `'` 도 따옴표로 읽는다.
fn passed_words(arg: &str, msys: bool) -> Vec<String> {
    let line = on_command_line(arg);
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quote = None;
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        let escapes = match quote {
            None => ch == '\\' && !msys,
            Some(q) => q == '"' && matches!(ch, '\\' | '"'),
        };
        if escapes && chars.peek() == Some(&'"') {
            word.extend(chars.next());
        } else if quote == Some(ch) {
            quote = None;
        } else if quote.is_none() && (ch == '"' || (msys && ch == '\'')) {
            quote = Some(ch);
        } else if ch.is_whitespace() && quote.is_none() {
            words.push(std::mem::take(&mut word));
        } else {
            word.push(ch);
        }
    }
    words.push(word);
    words
}

/// 토막마다 명령 자리에 놓인 낱말. 없으면 빈 글.
fn programs(script: &str) -> Vec<String> {
    segments(script)
        .iter()
        .map(|s| s.tokens.get(command_index(&s.tokens)).map_or(String::new(), |t| t.text.clone()))
        .collect()
}

/// 다른 셸에 넘긴 스크립트를 싣는다. Windows 에서는 안쪽 따옴표가 사라져 실제로 실행되는 글(`passed`)도, 그래서 실행되는 명령이
/// 달라지면 함께 싣는다 — `bash -c 'grep -E "cp|rm" a.txt'` 는 `rm a.txt` 를 실행한다. 명령이 같으면 그 안에서 다시 시작하는 셸이
/// 받는 글만 싣는다: 통째로 실으면 찾을 글이었던 `"shutdown"` 이 따옴표 밖의 낱말로 보인다.
fn push_script(script: String, passed: impl IntoIterator<Item = String>, out: &mut Nested) {
    if cfg!(windows) {
        let written = programs(&script);
        for text in passed.into_iter().filter(|text| *text != script) {
            if programs(&text) != written {
                out.live.push(text);
            } else if !out.inner && names_runner(&text) {
                let found = nested_in(&text, true);
                out.live.extend(found.shell.into_iter().chain(found.live));
            }
        }
    }
    out.shell.push(script);
}

/// 실행할 글을 적지 않아 표준 입력에서 받으면 `true` — 아래 네 함수도 같다.
fn powershell(rest: &[Token], at_command: bool, out: &mut Nested) -> bool {
    // `-Command` 뒤의 낱말은 모두 이어 붙여 한 스크립트가 된다.
    let script = |words: &[Token], out: &mut Nested| {
        let passed: Vec<String> = words.iter().flat_map(|w| passed_words(&w.text, false)).collect();
        push_script(join(words), [passed.join(" ")], out);
    };
    let mut k = 0;
    while k < rest.len() {
        let Some(flag) = flag_name(&rest[k], true) else {
            // 위치 인자는 스크립트다 (명령 자리의 powershell 일 때만).
            let input = rest[k].text == "-";
            if at_command && !input {
                script(&rest[k..], out);
            }
            return input;
        };
        let input = matches!(&rest[k + 1..], [only] if only.text == "-");
        if "command".starts_with(&flag) {
            out.opaque |= input;
            if !input {
                script(&rest[k + 1..], out);
            }
            return input;
        }
        if flag == "ec" || (!flag.starts_with("ex") && "encodedcommand".starts_with(&flag)) {
            out.opaque = true;
            return false;
        }
        if "file".starts_with(&flag) {
            return input;
        }
        let takes_value = flag == "ep"
            || ["executionpolicy", "windowstyle", "version", "inputformat", "outputformat", "workingdirectory", "configurationname"]
                .iter()
                .any(|long| long.starts_with(&flag));
        k += if takes_value { 2 } else { 1 };
    }
    true
}

/// `verbatim` — `--%` 뒤는 PowerShell 이 적힌 그대로 넘긴다. 공백이 있어도 감싸지 않는다.
fn cmd(rest: &[Token], verbatim: bool, out: &mut Nested) -> bool {
    for (k, token) in rest.iter().enumerate() {
        let switch = token.text.trim_start_matches('/');
        if switch.len() == token.text.len() || !switch.starts_with(['c', 'C', 'k', 'K']) {
            continue;
        }
        // cmd 는 스위치 뒤의 줄을 통째로 읽는다 — `/c"mkdir "a b" & …"` 처럼 붙여 써서 감싸였으면 닫는 따옴표도 거기 든다.
        let (glued, words) = (&switch[1..], &rest[k + 1..]);
        let mut line = glued.to_string();
        line.extend((on_command_line(&token.text) != token.text).then_some('"'));
        for word in words {
            line.push(' ');
            line.push_str(&if verbatim { word.text.clone() } else { on_command_line(&word.text) });
        }
        let line = line.trim();
        let script = without_hashes(&cmd_script(line));
        // 안에서 다시 시작한 프로그램은 따옴표와 `^` 를 제 규칙대로 읽는다 — `cmd /c "bash -c 'a; b'"` · `cmd /c "cmd /c a ^& b"`.
        // 파이프의 양쪽은 cmd 가 새 cmd 로 실행해 `^&` 가 살아난다 — `cmd /c "echo a ^& del x | more"`. 그래서 적힌 그대로의 글도 본다.
        let written = without_hashes(&format!("{glued} {}", join(words)));
        let reread = names_runner(&written) || (written.contains('^') && segments(&script).iter().any(|s| s.piped));
        if reread && script != written.trim() {
            out.live.push(written);
        }
        // 따옴표가 한 쌍뿐이고 그 안이 실행 파일 이름이면 cmd 는 떼지 않는다 — `cmd /c "C:\Program Files\Git\bin\git.exe" clean -fd`.
        // 정말 있는 파일인지는 모르므로 뗀 글과 함께 본다.
        if matches!(line.split('"').collect::<Vec<_>>()[..], ["", program, _] if program.to_ascii_lowercase().ends_with(".exe")) {
            out.live.push(without_hashes(line));
        }
        out.shell.push(script);
        return false;
    }
    true
}

/// cmd 에서 `#` 는 글자다 — 낱말 앞의 것을 남기면 그 뒤의 명령이 주석으로 보인다 (`cmd /c "echo # & del x"`).
fn without_hashes(script: &str) -> String {
    let mut prev = ' ';
    let mut in_word = |ch: &char| {
        let keep = *ch != '#' || !(prev.is_whitespace() || ";(){}|&,".contains(prev));
        prev = if keep { *ch } else { prev };
        keep
    };
    script.chars().filter(|ch| in_word(ch)).collect()
}

/// `cmd /c` 뒤의 줄을 cmd 가 읽는 글로 (PowerShell 5.1 에서 실측). cmd 는 줄이 따옴표로 시작하면 첫 따옴표와 마지막 따옴표만
/// 뗀다. 그래서 `cmd /c "cd "my dir" & del x"` 의 `del` 은 명령이고, `cmd /c echo "a & del x"` 의 `del` 은 글자다.
fn cmd_script(line: &str) -> String {
    let Some(rest) = line.strip_prefix('"') else {
        return plain_cmd(line);
    };
    let (head, tail) = rest.rsplit_once('"').unwrap_or((rest, ""));
    plain_cmd(&format!("{head}{tail}"))
}

/// cmd 의 글자 규칙을 이 모듈이 읽는 꼴로 — 따옴표 밖에서 작은따옴표 · 백틱은 그냥 글자이고, `;` 는 명령을 나누지 않으며,
/// `^` 는 사라지고 다음 글자를 글자로 만든다. 그대로 두면 `echo it's & del x` 의 `del` 이 따옴표 안으로 보인다.
fn plain_cmd(script: &str) -> String {
    let script = without_round_quotes(script);
    let mut out = String::with_capacity(script.len());
    let mut quoted = false;
    let mut chars = script.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => {
                quoted = !quoted;
                out.push(ch);
            }
            '`' => {}
            '\'' if !quoted => {}
            ';' if !quoted => out.push(' '),
            '^' if !quoted => out.extend(chars.next().filter(|c| !"&|<>()\"'`".contains(*c))),
            _ => out.push(ch),
        }
    }
    out
}

fn posix_shell(rest: &[Token], out: &mut Nested) -> bool {
    // `-c` 는 옵션 뒤의 첫 낱말이, `-s` 는 표준 입력이 스크립트라는 뜻이다.
    let (mut inline, mut input) = (false, false);
    let mut k = 0;
    while let Some(flags) = rest.get(k).and_then(|t| t.text.strip_prefix(['-', '+'])) {
        k += 1;
        match flags.strip_prefix('-').unwrap_or(flags) {
            // 옵션의 끝.
            "" => break,
            // 긴 옵션은 한 줄표로도 적는다 (`bash -login -c`).
            "rcfile" | "init-file" => k += 1,
            "debug" | "debugger" | "dump-po-strings" | "dump-strings" | "help" | "login" | "noediting" | "noprofile" | "norc" | "posix"
            | "pretty-print" | "restricted" | "verbose" | "version" | "wordexp" => {}
            _ if flags.starts_with('-') => {}
            _ => {
                inline |= flags.contains('c');
                input |= flags.contains('s');
                // `-euo pipefail` · `-O extglob`
                k += usize::from(flags.contains(['o', 'O']));
            }
        }
    }
    let Some(script) = rest.get(k) else {
        return !inline;
    };
    if inline {
        let passed = [true, false].map(|msys| plain_posix(&passed_words(&script.text, msys).swap_remove(0)));
        // PowerShell 이 넘긴 `\"` 는 bash 에 `"` 로 닿는다.
        let written = if cfg!(windows) { script.text.replace("\\\"", "\"") } else { script.text.clone() };
        push_script(plain_posix(&written), passed, out);
    }
    input && !inline
}

fn wsl(rest: &[Token], out: &mut Nested) -> bool {
    let mut k = 0;
    while k < rest.len() {
        match rest[k].text.to_ascii_lowercase().as_str() {
            "-d" | "--distribution" | "-u" | "--user" | "--cd" => k += 2,
            "-e" | "--exec" | "--" => k += 1,
            t if t.starts_with('-') => k += 1,
            _ => {
                out.shell.push(join(&rest[k..]));
                return false;
            }
        }
    }
    true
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
        out.shell.push(without_hashes(&join(&parts)));
    }
}

fn interpreter(name: &str, rest: &[Token], out: &mut Nested) -> bool {
    // 짧은 옵션에서 코드를 받는 글자 · 다음 낱말까지 값으로 받는 글자 · 붙여 쓴 값만 받는 글자. 앞의 글자는 묶어 쓸 수 있다
    // (`-uc 코드` · `-lne 코드`).
    let known = out.code.len();
    // `deno eval 코드` — 코드는 옵션이 아니라 하위 명령 뒤에 온다.
    if name == "deno" {
        let mut words = rest.iter().skip_while(|t| t.text != "eval").skip(1).filter(|t| !t.text.starts_with('-'));
        out.code.extend(words.next().map(|t| t.text.clone()));
        return false;
    }
    let javascript = matches!(name, "node" | "bun" | "tsx" | "ts-node");
    let (code, next, glued) = match name {
        "node" | "bun" | "tsx" | "ts-node" => ("e", "rC", ""),
        "php" => ("rBRE", "cdfFz", ""),
        "perl" => ("eE", "I", "MmFxiCD"),
        "ruby" => ("e", "IrCE", "KFWxi"),
        _ => ("c", "XW", ""),
    };
    let mut k = 0;
    while let Some(flag) = rest.get(k).and_then(|t| t.text.strip_prefix('-')) {
        k += 1;
        let (value, runs) = if let Some(long) = flag.strip_prefix('-') {
            let (long, value) = long.split_once('=').map_or((long, ""), |(long, value)| (long, value));
            let runs = matches!(long, "eval" | "print");
            let takes_value = matches!(long, "require" | "import" | "loader" | "experimental-loader" | "input-type" | "conditions" | "env-file" | "encoding");
            if !runs && !takes_value {
                continue;
            }
            (value, runs)
        } else if flag.is_empty() {
            return true;
        } else if name.starts_with("py") && flag.starts_with('m') {
            return false;
        } else if name == "perl" && (flag.starts_with("d:") || flag.starts_with("dt:")) {
            // `-d:Trace` — 뒤의 글자는 모듈 이름이다.
            continue;
        } else {
            // node 의 `-p` 도 코드를 받는다.
            let flag = if javascript && flag == "p" { "e" } else { flag };
            match flag.char_indices().find(|(_, c)| [code, next, glued].iter().any(|set| set.contains(*c))) {
                Some((at, c)) if !glued.contains(c) => (&flag[at + 1..], code.contains(c)),
                _ => continue,
            }
        };
        // 붙여 쓴 값이 없으면 다음 낱말이 값이다. node 의 `-p` 는 값 없이도 쓴다 (`node -p -e 코드`).
        let value = if value.is_empty() && javascript && rest.get(k).is_some_and(|t| t.text.starts_with('-')) {
            continue;
        } else if value.is_empty() {
            k += 1;
            rest.get(k - 1).map_or("", |t| t.text.as_str())
        } else {
            value
        };
        if runs {
            out.code.push(value.to_string());
        }
    }
    k >= rest.len() && out.code.len() == known
}

/// 다른 프로그램을 안에서 시작하는 명령 — 파이프로 받은 글이 그 프로그램에 닿는다 (`… | docker exec -i c bash`). `… | findstr node` 의
/// `node` 는 찾을 글이다.
const STARTERS: &[&str] = &[
    "docker", "docker-compose", "podman", "nerdctl", "kubectl", "oc", "ssh", "wsl", "cmd", "sudo", "doas", "env", "nohup", "timeout", "nice",
    "uv", "uvx", "npx", "pnpm", "poetry", "pdm", "pipenv", "conda",
];

/// 한 명령이 싣는 스크립트가 이보다 많으면 들여다보지 않는다 — `cmd /c cmd /c …` 를 되풀이한 글은 따라갈 글이 겹칠 때마다
/// 불어나 판정이 끝나지 않는다.
const MAX_SCRIPTS: usize = 12;

/// `command` 안에서 한 단계 안쪽에 실린 스크립트를 찾는다.
pub(crate) fn nested(command: &str) -> Nested {
    nested_in(command, false)
}

fn nested_in(command: &str, inner: bool) -> Nested {
    let mut out = Nested { inner, ..Default::default() };
    let segs = segments(command);
    for (n, seg) in segs.iter().enumerate() {
        // `--%` 는 PowerShell 이 읽고 넘기지 않는 표시다. 그 뒤는 `>` 까지 적힌 그대로 넘어간다.
        let verbatim = seg.tokens.iter().any(|t| t.text == "--%");
        let tokens = if verbatim {
            seg.tokens.iter().filter(|t| t.text != "--%").cloned().collect()
        } else {
            without_redirections(&seg.tokens)
        };
        let start = command_index(&tokens);
        let found = (out.shell.len(), out.live.len());
        // 파이프로 받은 글을 안의 프로그램에 넘기는 명령이 있는 자리.
        let starter = tokens.iter().take(start + 1).position(|t| seg.piped && program_name(t).is_some_and(|p| STARTERS.contains(&p.as_str())));
        for (i, token) in tokens.iter().enumerate() {
            let Some(name) = runner_name(token) else {
                continue;
            };
            let rest = &tokens[i + 1..];
            let at_command = i == start;
            let reads_input = match name.as_str() {
                "powershell" | "pwsh" => powershell(rest, at_command, &mut out),
                "cmd" => cmd(rest, verbatim, &mut out),
                "bash" | "sh" | "zsh" | "dash" | "ksh" => posix_shell(rest, &mut out),
                "wsl" => wsl(rest, &mut out),
                "python" | "python3" | "pythonw" | "py" | "node" | "ruby" | "perl" | "php" | "bun" | "deno" | "tsx" | "ts-node" => {
                    interpreter(&name, rest, &mut out)
                }
                // `forfiles … /c "cmd /c del @path"` — `/c` 뒤의 한 인자가 실행할 명령이다.
                "forfiles" => {
                    cmd(rest, verbatim, &mut out);
                    false
                }
                "eval" if at_command => {
                    out.shell.push(join(rest));
                    false
                }
                "start-process" | "saps" | "start" if at_command => {
                    start_process(rest, &mut out);
                    false
                }
                _ => false,
            };
            // 파이프로 받은 글을 그대로 실행한다 — 앞 토막에 적힌 글은 보고, 셸이면 볼 수 없는 글도 있다고 친다.
            if seg.piped && reads_input && (at_command || starter.is_some_and(|at| at <= i)) {
                let written = segs[..n].last().into_iter().flat_map(|s| &s.tokens).filter(|t| t.quoted).map(|t| t.text.clone());
                match name.as_str() {
                    "python" | "python3" | "pythonw" | "py" | "node" | "ruby" | "perl" | "php" | "bun" | "deno" | "tsx" | "ts-node" => {
                        out.code.extend(written)
                    }
                    shell => {
                        out.opaque |= at_command;
                        let windows = matches!(shell, "powershell" | "pwsh" | "cmd");
                        out.shell.extend(written.map(|text| if windows { text } else { plain_posix(&text) }));
                    }
                }
            }
            if out.shell.len() - found.0 > MAX_SCRIPTS {
                out.shell.truncate(found.0);
                out.live.truncate(found.1);
                out.opaque = true;
                break;
            }
        }
    }
    // 문자열을 코드로 만드는 구문 — 따옴표 낱말을 스크립트로 본다.
    let lower = plain(command).to_ascii_lowercase();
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
    out.code.extend(heredoc_code(command));
    // `$code = @'…'@; python -c $code` — 글자 그대로 대입한 코드는 그 글로 본다.
    if out.code.iter().any(|code| code.starts_with('$')) {
        let assigned = assignments(&plain(command));
        for code in &mut out.code {
            let Some(name) = code.strip_prefix('$') else { continue };
            let value = assigned.get(&name.to_ascii_lowercase()).cloned().flatten().and_then(|mut values| values.pop());
            if let Some(value) = value.or_else(|| here_string_value(command, name)) {
                *code = value;
            }
        }
    }
    // 자기 자신을 다시 넣으면 끝나지 않는다.
    for scripts in [&mut out.shell, &mut out.live] {
        scripts.retain(|s| s.trim() != command.trim() && !s.trim().is_empty());
    }
    out
}

/// `$이름 = @'…'@` 으로 담은 글.
fn here_string_value(command: &str, name: &str) -> Option<String> {
    static HERE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let here = HERE.get_or_init(|| {
        Regex::new(r#"(?ms)\$([A-Za-z_]\w*)[ \t]*=[ \t]*@(?:'[ \t]*\r?\n(.*?)\r?\n'@|"[ \t]*\r?\n(.*?)\r?\n"@)"#).expect("regex")
    });
    let found = here.captures_iter(command).filter(|cap| cap[1].eq_ignore_ascii_case(name)).last()?;
    found.get(2).or_else(|| found.get(3)).map(|m| m.as_str().to_string())
}

/// heredoc 으로 인터프리터에 넣는 코드 — `python - <<'EOF' … EOF` · `cat <<EOF | node`.
fn heredoc_code(command: &str) -> Vec<String> {
    static OPENS: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    if !command.contains("<<") {
        return Vec::new();
    }
    const INTERPRETERS: &str = r"(?:python[\d.]*w?|py|node|ruby|perl|php|bun|tsx)";
    let opens = OPENS.get_or_init(|| {
        Regex::new(&format!(
            r#"(?m)(?:\b{INTERPRETERS}(?:\.exe)?\b[^\n|;&<]*<<-?[ \t]*\\?["']?([A-Za-z_]\w*)["']?[^\n]*\n|<<-?[ \t]*["']?([A-Za-z_]\w*)["']?[^\n]*\|[ \t]*{INTERPRETERS}\b[^\n]*\n)"#
        ))
        .expect("regex")
    });
    opens
        .captures_iter(command)
        .filter_map(|cap| {
            let tag = cap.get(1).or_else(|| cap.get(2))?.as_str();
            let body = &command[cap.get(0)?.end()..];
            let body = &body[..heredoc_len(body, tag)?];
            // 마지막 줄은 끝 표시다.
            Some(body.lines().take(body.lines().count().saturating_sub(1)).collect::<Vec<_>>().join("\n"))
        })
        .collect()
}

/// 코드가 셸을 부를 때, 그 코드 안의 문자열 낱말들(각각, 그리고 이어 붙인 것).
pub(crate) fn shell_strings_in_code(code: &str) -> Vec<String> {
    let lower = code.to_ascii_lowercase();
    const SHELLS_OUT: &[&str] = &["system(", "system ", "popen", "subprocess", "exec(", "execsync", "spawn", "child_process", "`"];
    if !SHELLS_OUT.iter().any(|m| lower.contains(m)) {
        return Vec::new();
    }
    let literals: Vec<Token> = segments(&without_round_quotes(code))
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
            (r#"& $env:ComSpec /c "del a.txt""#, "del a.txt"),
        ] {
            let found = nested(command).shell;
            assert!(found.iter().any(|s| s == inner), "{command} -> {found:?}");
        }
    }

    /// 로컬 모델이 같은 말을 되풀이할 때 나오는 글이다 — 끝까지 따라가지 않고 볼 수 없는 실행으로 친다.
    #[test]
    fn a_long_chain_of_shells_is_not_followed() {
        for runner in ["cmd /c ", "powershell -Command ", "wsl "] {
            let found = nested(&(runner.repeat(40) + "ls"));
            assert!(found.opaque && found.shell.is_empty() && found.live.is_empty(), "{runner}");
            let found = nested(&(runner.repeat(3) + "ls"));
            assert!(!found.opaque && found.shell.len() == 3, "{runner}");
        }
    }

    /// cmd 의 조건은 명령이 아니다 — 그 뒤의 낱말이 명령 자리다.
    #[test]
    fn a_cmd_condition_is_not_the_command() {
        for (command, program) in [
            ("if exist a del b", "del"),
            ("if not exist \"my dir\" md \"my dir\"", "md"),
            ("if defined X if errorlevel 1 del b", "del"),
            ("if /i not %A%==b del c", "del"),
            ("if %A% EQU 1 del c", "del"),
            ("exist a del b", "exist"),
            ("A=1 _B2='x y' del b", "del"),
            ("env A=1 del b", "del"),
            ("--a=1 del b", "--a=1"),
            ("$i=0", "$i=0"),
            ("if exist a", ""),
            ("if exist", ""),
            ("if", ""),
        ] {
            let tokens = &segments(command)[0].tokens;
            let found = tokens[command_index(tokens)..].first().map_or("", |t| t.text.as_str());
            assert_eq!(found, program, "{command}");
        }
    }

    /// `cmd /c` 뒤에서 cmd 가 실제로 실행하는 명령들 — 같은 꼴에 `echo` 만 넣어 PowerShell 5.1 에서 실행해 본 결과다.
    #[test]
    fn cmd_scripts_run_what_cmd_really_runs() {
        let run_by = |command: &str| {
            let scripts = nested(command).shell;
            assert_eq!(scripts.len(), 1, "{command} -> {scripts:?}");
            programs(&scripts[0])
        };
        for (command, runs) in [
            // 안쪽에 겹치지 않은 따옴표를 쓴 줄 — `&` 뒤도 명령이다.
            (r#"cmd /c "echo one "new dir" & del x""#, &["echo", "del"][..]),
            (r#"cmd /s /c "echo one "new dir" & del x""#, &["echo", "del"]),
            (r#"cmd /c "if exist "my dir" rd /s /q "my dir"""#, &["rd"]),
            (r#"cmd /c "echo "a b" | findstr a & del x""#, &["echo", "findstr", "del"]),
            (r#"cmd /c "echo one" "& del x""#, &["echo", "del"]),
            (r#"cmd /c "echo a" "b" "& del x" "c d""#, &["echo", "del"]),
            (r#"cmd /c echo 'a "b & del x" c'"#, &["echo", "del"]),
            // 스크립트 전체를 안쪽 따옴표로 한 번 더 감싼 줄.
            (r#"cmd /c '"del x"'"#, &["del"]),
            (r#"cmd /c '"echo one & del x"'"#, &["echo", "del"]),
            (r#"cmd /c '"del' x"#, &["del"]),
            // 작은따옴표는 cmd 의 따옴표가 아니고 `^` 는 사라진다.
            (r#"cmd /c "echo it's one & del x""#, &["echo", "del"]),
            (r#"cmd /c "echo 'one & del x'""#, &["echo", "del"]),
            (r#"cmd /c "echo it^'s one & del x""#, &["echo", "del"]),
            (r#"cmd /c "echo one & d^el x""#, &["echo", "del"]),
            // 낱말로 쓴 줄은 따옴표가 그대로 남는다.
            (r#"cmd /c if exist "my dir" rd /s /q "my dir""#, &["rd"]),
            (r#"cmd /c echo hi "x & del x""#, &["echo"]),
            (r#"cmd /c echo a "b & del x" "c & del x""#, &["echo"]),
            (r#"cmd /c echo hi "x | del x""#, &["echo"]),
            (r#"cmd /c echo '"a & del x"'"#, &["echo"]),
            (r#"cmd /c echo 'a "b" & del x'"#, &["echo"]),
            (r#"cmd /c "echo one ^& del x""#, &["echo"]),
            (r#"cmd /c 'echo "a^" & del x'"#, &["echo", "del"]),
            // `;` 는 cmd 에서 명령을 나누지 않는다.
            (r#"cmd /c "echo one; del x""#, &["echo"]),
            // `/c` 에 붙여 쓴 글도 실행한다.
            (r#"cmd /c"echo one & del x""#, &["echo", "del"]),
            (r#"cmd /c"echo "one two" & del x""#, &["echo", "del"]),
            // `--%` 뒤는 PowerShell 이 적힌 그대로 넘긴다.
            (r#"cmd /c --% echo "it's one & del x""#, &["echo"]),
            (r#"cmd --% /c rd /s /q "my dir""#, &["rd"]),
        ] {
            assert_eq!(run_by(command), runs, "{command} -> {:?}", nested(command).shell);
        }
        // PowerShell 만 `""` 를 따옴표 글자로 읽는다.
        if cfg!(windows) {
            assert_eq!(nested(r#"cmd /c "rd ""my dir""""#).shell, vec![r#"rd "my dir""#.to_string()]);
        }
        assert_eq!(nested(r#"forfiles /p logs /m *.log /d -30 /c "cmd /c del @path""#).shell, vec!["cmd /c del @path".to_string()]);
    }

    /// PowerShell 5.1 이 실행한 자식 프로그램에게 받은 인자를 찍게 해 본 결과다(무작위 글 158개와도 맞춰 보았다).
    #[test]
    fn passed_words_are_what_a_child_program_receives() {
        for (arg, received) in [
            (r#"echo "one|cat" f"#, &["echo one|cat f"][..]),
            (r#"echo ""one|cat"" f"#, &[r#"echo "one|cat" f"#]),
            (r#"echo \"one|cat\" f"#, &[r#"echo "one|cat" f"#]),
            (r#"echo" one|cat""#, &["echo one|cat"]),
            (r#""rm -rf x""#, &["rm -rf x"]),
            (r#"a "b c" d"#, &["a b", "c d"]),
            (r#"\"a b\""#, &[r#""a"#, r#"b""#]),
            (r#"grep -E "cp |rm" a"#, &["grep -E cp", "|rm a"]),
            (r#"x y';b""#, &[r#"x y';b""#]),
            (r#""|"' x y""#, &[r#"|' x y""#]),
            ("plain", &["plain"]),
        ] {
            assert_eq!(passed_words(arg, false), received, "{arg}");
        }
        // Git 의 `printf` 가 받은 것 — 작은따옴표도 따옴표다.
        for (arg, received) in [
            (r#"echo "it's one; cat a.txt""#, &[r#"echo its one; cat a.txt"""#][..]),
            (r#"echo "it's" 'one; cat a.txt'"#, &[r#"echo its" one;"#, "cat", r#"a.txt""#]),
            (r#"echo 'one|cat' a.txt"#, &["echo 'one|cat' a.txt"]),
            (r#"echo \"it's one; cat\" a.txt"#, &[r#"echo "it's one; cat" a.txt"#]),
            ("it's one", &["it's one"]),
        ] {
            assert_eq!(passed_words(arg, true), received, "{arg}");
        }
    }

    /// 안쪽 따옴표가 사라져 글이 명령이 되는 줄 — `echo` 와 `cat` 만으로 PowerShell 5.1 에서 실행해 본 결과다.
    #[cfg(windows)]
    #[test]
    fn quotes_inside_a_script_vanish_on_the_way_to_another_shell() {
        let runs_cat = |command: &str| nested(command).scripts().any(|s| programs(s).iter().any(|p| p == "cat"));
        for command in [
            r#"bash -c 'echo "one|cat" a.txt'"#,
            r#"bash -c "echo ""one|cat"" a.txt""#,
            r#"bash -c 'echo" one|cat"'"#,
            // Git 의 bash 는 `it's` 의 작은따옴표부터를 따옴표 안으로 읽어 공백에서 끊지 않는다.
            r#"bash -c 'echo "it''s one; cat a.txt"'"#,
            r#"powershell -NoProfile -Command 'echo "one;cat" a.txt'"#,
            r#"powershell -NoProfile 'echo "one; cat" a.txt'"#,
            r#"powershell -NoProfile -Command echo '"one;cat"' a.txt"#,
            r#"powershell -NoProfile -Command echo "one; cat" a.txt"#,
        ] {
            assert!(runs_cat(command), "{command} -> {:?}", nested(command));
        }
        for command in [
            // bash 는 `-c` 뒤의 한 인자만 스크립트로 읽는다 — 따옴표 안의 공백에서 인자가 끝난다.
            r#"bash -c 'echo "one |cat" a.txt'"#,
            r#"bash -c "echo 'one|cat' a.txt""#,
            r#"bash -c 'echo \"one|cat\" a.txt'"#,
            r#"bash -c 'echo \"it''s one; cat\" a.txt'"#,
            r#"powershell -NoProfile -Command 'echo \"one;cat\" a.txt'"#,
        ] {
            assert!(!runs_cat(command), "{command} -> {:?}", nested(command));
        }
        // 경로를 따지는 쪽에는 적힌 그대로만 준다 — 따옴표를 뗀 글에서는 공백 든 경로가 쪼개진다.
        let found = nested(r#"powershell -Command 'Get-Content "D:\my dir\a;b.txt"'"#);
        assert_eq!(found.shell, vec![r#"Get-Content "D:\my dir\a;b.txt""#.to_string()]);
        assert_eq!(found.live, vec![r"Get-Content D:\my dir\a;b.txt".to_string()]);
        // 실행되는 명령이 그대로면 뗀 글은 싣지 않는다 — 찾을 글이 따옴표 밖의 낱말로 보인다.
        for command in [r#"bash -lc 'cargo test "graceful_shutdown"'"#, r#"powershell -Command 'Get-Content a.log | Select-String "shutdown"'"#] {
            assert!(nested(command).live.is_empty(), "{command} -> {:?}", nested(command));
        }
    }

    /// 주석 · 이스케이프한 따옴표 · 문서 편집기의 둥근 따옴표 — PowerShell 5.1 의 분석기가 읽은 결과와 맞춰 보았다.
    #[cfg(windows)]
    #[test]
    fn comments_and_escaped_quotes_are_read_the_way_powershell_reads_them() {
        for (command, runs) in [
            ("# Let's go\ndel x", &["del"][..]),
            ("dir # what's here\r\ndel x", &["dir", "del"]),
            ("<# don't\ndel y #> del x", &["del"]),
            ("dir # del x", &["dir"]),
            ("dir;#it's\ndel x", &["dir", "del"]),
            // 낱말 속의 `#` 는 글자이고, 따옴표로 시작한 낱말은 닫는 따옴표에서 끝난다.
            ("echo C#; del x", &["echo", "del"]),
            ("echo \"a\"#it's\ndel x", &["echo", "del"]),
            ("echo a\"b\"#c; del x", &["echo", "del"]),
            ("echo '# a\n# b'; del x", &["echo", "del"]),
            ("echo it`'s `# a; del x", &["echo", "del"]),
            ("echo a` # b; del x", &["echo", "del"]),
            ("echo ${#a}; del x", &["echo", "#a", "del"]),
            ("echo “it's”; del x", &["echo", "del"]),
            ("cmd /c --% echo it's # a\ndel x", &["cmd", "del"]),
            ("echo --%x # it's\ndel x", &["echo", "del"]),
            // 줄 끝의 백틱은 다음 줄을 잇는다.
            ("git `\r\n  clean # it's\ndel x", &["git", "del"]),
            // 닫히지 않은 묶음 주석은 실행되지 않는 글이다 — 그대로 둔다.
            ("<# a\ndel x", &["<#", "del"]),
        ] {
            assert_eq!(programs(command), runs, "{command} -> {}", plain(command));
            let once = plain(command);
            assert_eq!(plain(&once), once, "{command}");
        }
    }

    /// bash 가 실제로 실행한 것과 맞춰 보았다. heredoc 의 글은 실행될 수도 있어 남는다.
    #[test]
    fn bash_scripts_are_read_the_way_bash_reads_them() {
        for (script, runs) in [
            ("# don't stop\nrm x", &["rm"][..]),
            ("ls # what's here\nrm x", &["ls", "rm"]),
            ("ls # rm x", &["ls"]),
            ("echo a#b don\\'t; rm x", &["echo", "rm"]),
            ("echo $'it\\'s'; rm x", &["echo", "rm"]),
            ("echo 'a\\'; rm x", &["echo", "rm"]),
            ("echo \"say \\\"it's\"; rm x", &["echo", "rm"]),
            ("echo don’t; rm x", &["echo", "rm"]),
            ("echo `rm x` # it's", &["echo", "rm"]),
            ("echo \"a `echo \"it's\"` b\"; rm x", &["echo", "rm"]),
            ("cat <<'EOF'\ndon't\nEOF\nrm x", &["cat", "dont", "EOF", "rm"]),
            ("cat <<-EOF # it's\n\tsay \"hi\n\tEOF\nrm x", &["cat", "say", "EOF", "rm"]),
            ("cat <<\"END OF\"\ndon't\nEND OF\nrm x", &["cat", "dont", "END", "rm"]),
            // 낱말 속의 `#` 를 남기면 PowerShell 의 주석으로 보인다.
            ("echo 'a'#b \"c\"#d ${#e}; rm x", &["echo", "e", "rm"]),
        ] {
            assert_eq!(programs(&plain_posix(script)), runs, "{script} -> {}", plain_posix(script));
        }
    }

    /// 파이프로 넘긴 글과 여러 줄 글은 받는 프로그램이 실행한다.
    #[cfg(windows)]
    #[test]
    fn text_piped_into_a_program_is_its_script() {
        let runs_rm = |found: &Nested| found.shell.iter().any(|s| programs(s).iter().any(|p| p == "rm"));
        for shell in [
            "bash",
            "bash -s -- a",
            "bash -euo pipefail",
            "bash 2>&1",
            "bash > out.txt 2>$null",
            "wsl -d Ubuntu",
            "cmd /q",
            "powershell -NoProfile -Command - *>&1",
            "pwsh -File -",
        ] {
            let found = nested(&format!("@'\n# it's\nrm x\n'@ | {shell}"));
            assert!(found.opaque && runs_rm(&found), "{shell} -> {found:?}");
        }
        let found = nested("@'\n# it's\nrm x\n'@ | docker exec -i c bash");
        assert!(runs_rm(&found), "{found:?}");
        for program in ["python -", "python - a b", "uv run python -u", "uvx python", "node --input-type module -"] {
            let found = nested(&format!("@'\nimport os\nos.system('rm x')\n'@ | {program}"));
            assert!(!found.opaque && found.code.iter().any(|c| c.contains("os.system('rm x')")), "{program} -> {found:?}");
        }
        // 파일이나 코드를 받아 도는 프로그램에게 파이프는 자료일 뿐이고, 글을 찾는 명령 뒤의 이름은 찾을 글이다.
        for command in ["'rm x' | python filter.py 2>&1", "'rm x' | bash run.sh", "'rm x' | bash -c cat", "'rm x' | wsl cat", "cat a | grep 'rm x' | findstr node"] {
            let found = nested(command);
            assert!(!found.shell.iter().chain(&found.code).any(|s| s.contains("rm x")), "{command} -> {found:?}");
        }
        // 이름마다 줄을 처음부터 다시 보지 않는다.
        let long = format!("{}{}", "A=1 ".repeat(3000), "node ".repeat(3000));
        let started = std::time::Instant::now();
        nested(&long);
        assert!(started.elapsed().as_secs() < 5, "{:?}", started.elapsed());
    }

    /// 값을 받는 옵션이나 묶어 쓴 옵션 뒤의 스크립트도 찾는다.
    #[test]
    fn scripts_behind_options_are_found() {
        for command in [
            "bash -euo pipefail -c 'rm x'",
            "bash -ceuo pipefail 'rm x' a",
            "bash --norc -O extglob -c 'rm x'",
            "bash --rcfile a -c 'rm x'",
            // 긴 옵션을 한 줄표로 적은 것 — `login` 의 `o` 는 값을 받는 `-o` 가 아니다.
            "bash -login -c 'rm x'",
            "bash -noprofile -norc -posix -c 'rm x'",
            "bash -rcfile a -c 'rm x'",
            "sh +x -c -e 'rm x'",
            "sh -c -- 'rm x'",
        ] {
            assert_eq!(nested(command).shell, ["rm x"], "{command}");
        }
        for command in [
            "python -uc a",
            "python -X utf8 -Wignore -c a",
            "perl -lne a b.txt",
            "perl -MSome -i.bak -pe a b.txt",
            "perl -d:Trace -e a",
            "ruby -rfile -I lib -e a",
            "node -p a",
            "node -pe a",
            "node -p -e a",
            "node --input-type module --eval=a",
        ] {
            assert_eq!(nested(command).code, ["a"], "{command}");
        }
        // 파일이나 모듈을 실행한다 — 그 뒤는 그것이 받는 인자다.
        for command in ["bash run.sh -c 'rm x'", "bash -o pipefail run.sh -c x", "python -m pytest -c a", "python a.py -c b", "perl -i.e a.pl -e b"] {
            let found = nested(command);
            assert!(found.shell.is_empty() && found.code.is_empty(), "{command} -> {found:?}");
        }
    }

    /// 여러 줄 글 안의 따옴표는 뒤의 명령을 가리지 않고, 그 안의 글은 명령으로 보이지 않는다.
    #[cfg(windows)]
    #[test]
    fn here_strings_are_one_word() {
        for (command, runs) in [
            ("@'\nit's\ndel y\n'@ | Set-Content a.txt; del x", &["@\nit's\ndel y\n@ ", "Set-Content", "del"][..]),
            ("$t = @\"\r\nsay \"hi\r\n\"@\r\ndel x", &["@\nsay \"hi\r\n@ ", "del"]),
            ("@'\n'@\ndel x", &["@\n@ ", "del"]),
            ("@\"\na `\" b \"\n\"@; del x", &["@\na \" b \"\n@ ", "del"]),
            // 닫는 표시가 줄 맨 앞에 없으면 아직 글 안이다. 백틱 뒤의 줄바꿈은 줄의 끝이 아니다.
            ("@'\na '@ b\n'@; del x", &["@\na '@ b\n@ ", "del"]),
            ("@\"\na `\n\"@ b\n\"@; del x", &["@\na `\n\"@ b\n@ ", "del"]),
            // 앞에 붙여 써도 여러 줄 글이다.
            ("$x = [xml]@'\nit's\n'@; del x", &["[xml]@\nit's\n@ ", "del"]),
            ("$x = $h+@\"\nit's\n\"@; del x", &["$h+@\nit's\n@ ", "del"]),
            // 둥근 따옴표는 고쳐 쓴 글을 다시 읽을 때도 글을 닫지 않는다.
            ("$b = @'\ndon’t ‘x\n'@; del x", &["@\ndon’t ‘x\n@ ", "del"]),
            ("$b = @\"\nsay “hi\n\"@; del x", &["@\nsay “hi\n@ ", "del"]),
        ] {
            assert_eq!(programs(command), runs, "{command}");
            let once = plain(command);
            assert_eq!(plain(&once), once, "{command}");
        }
        for command in ["echo a@'b'", "@'\nnot closed", "@' x\n'@", "Get-Date"] {
            assert_eq!(plain(command), command);
        }
    }

    /// cmd 가 다시 시작한 프로그램이 읽는 글 — `echo` 만으로 실행해 본 결과다. bash 는 작은따옴표를 따옴표로 읽고, 안쪽 cmd
    /// 에서는 `^&` 가 살아나며, 한 쌍뿐인 따옴표가 실행 파일을 감싸면 그대로 남는다.
    #[test]
    fn a_program_started_by_cmd_reads_the_line_its_own_way() {
        let found = nested(r#"cmd /c "bash -c 'echo one; del x'""#);
        assert!(found.live.iter().any(|s| nested(s).shell == ["echo one; del x"]), "{found:?}");
        let found = nested(r#"cmd /c "cmd /c echo one ^& del x""#);
        assert!(found.live.iter().any(|s| programs(s) == ["cmd", "del"]), "{found:?}");
        // 파이프의 양쪽은 cmd 가 새 cmd 로 실행한다.
        let found = nested(r#"cmd /c "echo one ^& del x | more""#);
        assert!(found.live.iter().any(|s| programs(s) == ["echo", "del", "more"]), "{found:?}");
        let echo = r"C:\Program Files\Git\usr\bin\echo.exe";
        assert_eq!(nested(&format!(r#"cmd /c "{echo}" a b"#)).live, [format!(r#""{echo}" a b"#)]);
        // 두 쌍이면 첫 따옴표와 마지막 따옴표를 떼어 실행되지 않는다.
        assert!(nested(&format!(r#"cmd /c "{echo}" "a b""#)).live.is_empty());
        // 다른 프로그램을 시작하지 않으면 cmd 가 읽는 글 하나뿐이다 — 글자를 명령으로 잘못 보지 않는다.
        for command in [
            r#"cmd /c echo "a & del x""#,
            r#"cmd /c "echo a ^& del x""#,
            r#"cmd /c "git commit -m 'a; del x'""#,
            r#"cmd /c "echo 'a; del x' | more""#,
        ] {
            assert!(nested(command).live.is_empty(), "{command} -> {:?}", nested(command));
        }
    }

    #[test]
    fn subexpressions_end_at_their_own_parenthesis() {
        for (command, inside) in [
            (r#""a $($x.Count()) b $(rm x) (c)""#, &["$x.Count()", "rm x"][..]),
            (r#""$(if (1) { rm x })""#, &["if (1) { rm x }"]),
            (r#""$(a "$(b)" c) d""#, &[r#"a "$(b)" c"#]),
            // 따옴표 안의 괄호는 세지 않고, 안쪽 따옴표가 바깥 따옴표를 닫지 않는다.
            (r#""$(cut -d'(' -f1) rm x""#, &["cut -d'(' -f1"]),
            (r#""x $(echo ")" "it's") y $(b)""#, &[r#"echo ")" "it's""#, "b"]),
            // 작은따옴표 안의 것은 글자이고, 따옴표 밖의 것은 토막으로 나뉜다. 닫히지 않은 것은 실행되지 않는다.
            ("echo '$(rm x)' $(b)", &[]),
            (r#""$(a "$(b)" c"#, &[]),
        ] {
            assert_eq!(subexpressions(command), inside, "{command}");
        }
        if cfg!(windows) {
            assert!(subexpressions("\"`$(rm x)\"").is_empty());
            assert!(subexpressions("@'\ndon't $(rm x)\n'@").is_empty());
            // 여러 줄 글 안의 것도 실행된다.
            assert_eq!(subexpressions("@\"\nsay \"hi\" $(rm \"it's\") it's $(b)\n\"@"), [r#"rm "it's""#, "b"]);
        }
        // 문자열 하나는 낱말 하나다 — 그 안의 따옴표가 뒤의 명령을 가리지 않는다.
        for text in [r#""x $(echo "it's" 'say "') y""#, r#""$(a "$(b "it's")" c)""#] {
            let command = format!("echo {text}; rm x");
            assert_eq!(words(&command), [vec!["echo", &text[1..text.len() - 1]], vec!["rm", "x"]], "{command}");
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
