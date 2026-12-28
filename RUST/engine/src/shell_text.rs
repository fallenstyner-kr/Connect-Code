//! 셸 명령이 쓴 파일의 글 형식(인코딩 · BOM · 줄 끝) 지키기.
//!
//! Windows PowerShell 5.1 의 `>` · `>>` · `Out-File` · `Tee-Object` 는 있던 파일의 형식을 보지 않고 쓴다 — 새로 쓰면
//! BOM 과 CRLF 가 붙고, 덧붙이면 CP949 · UTF-16 파일에 UTF-8 이 섞여 파일 전체를 읽을 수 없게 된다(BUG-037).
//! `Out-File` 은 함수로 감쌀 수 없어(감싸면 `>` 가 동작하지 않는다) 명령 앞뒤로 대상 파일을 본다.
//! `Set-Content` · `Add-Content` · `Export-Csv` 는 `ps_prelude.ps1` 이 쓰는 자리에서 지킨다.

use crate::shell_parse::quote_kind;
use crate::tools::{decode_file_with_meta, encode_code_page, encode_file_with_meta, FileEncoding, LineEnding};
use std::path::{Path, PathBuf};

const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];
/// 이보다 큰 파일은 메모리에 올리지 않는다.
const MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq)]
struct Word {
    text: String,
    /// 변수 · 이스케이프가 없어 적힌 그대로가 값이다.
    constant: bool,
    quoted: bool,
    /// `text` 에서 첫 따옴표가 있던 자리.
    quoted_at: Option<usize>,
}

impl Word {
    /// 따옴표로 시작했다 — `$x=1` 같은 대입이나 실행할 이름이 아니라 글이다.
    fn is_text(&self) -> bool {
        self.quoted_at == Some(0)
    }

    /// 대입 부호의 자리. `$h["k=1"]` 처럼 `[ … ]` 안에 든 `=` 는 이름이다.
    fn assigns(&self) -> Option<usize> {
        let mut depth = 0i32;
        self.text.char_indices().filter(|_| !self.is_text()).find_map(|(at, c)| {
            match c {
                '[' => depth += 1,
                ']' => depth -= 1,
                _ => {}
            }
            (c == '=' && depth <= 0).then_some(at)
        })
    }

    /// 변수나 와일드카드라 어느 파일인지 적힌 것만으로는 모른다. `@옵션` 도 그렇다.
    fn is_open(&self) -> bool {
        !self.constant || self.text.contains(['*', '?', '[']) || self.is_splat()
    }

    fn is_splat(&self) -> bool {
        self.quoted_at.is_none() && self.text.len() > 1 && self.text.starts_with('@')
    }
}

#[derive(Debug, PartialEq)]
enum Item {
    Word(Word),
    /// `>` · `>>`(참) · `2>` — 다음 낱말이 파일이다.
    Redirect(bool),
    /// `;` `|` `&` 줄바꿈 괄호.
    End,
    /// 다음 토막을 `&` 로 부른다.
    Call,
    /// 이 토막이 부르는 메서드나 글 안의 `$( … )` 가 무엇을 바꾸는지 알 수 없다.
    Acts,
}

struct Lexer {
    chars: Vec<char>,
    at: usize,
    word: Option<Word>,
    items: Vec<Item>,
    /// 큰따옴표 안 `$( … )` 의 깊이.
    level: usize,
    /// 줄 끝을 뜻하는 `` `r `` 이 있었다(작은따옴표 안의 것은 글자다).
    carriage_return: bool,
}

/// 이보다 깊은 `"$("$( … )")"` 는 따라가지 않는다(스택).
const MAX_LEVEL: usize = 16;

impl Lexer {
    fn new(chars: Vec<char>, level: usize) -> Self {
        Lexer { chars, at: 0, word: None, items: Vec::new(), level, carriage_return: false }
    }

    /// 명령의 토막들과, 명령이 `` `r `` 로 줄 끝을 직접 정했는가.
    fn read(command: &str) -> (Vec<Item>, bool) {
        let mut lexer = Lexer::new(command.replace("\r\n", "\n").chars().collect(), 0);
        while lexer.at < lexer.chars.len() {
            lexer.step();
        }
        lexer.finish_word();
        (lexer.items, lexer.carriage_return)
    }

    fn peek(&self, ahead: usize) -> Option<char> {
        self.chars.get(self.at + ahead).copied()
    }

    fn skip_to(&mut self, stop: impl Fn(&[char]) -> bool) {
        while self.at < self.chars.len() && !stop(&self.chars[self.at..]) {
            self.at += 1;
        }
    }

    fn word(&mut self) -> &mut Word {
        self.word.get_or_insert(Word { text: String::new(), constant: true, quoted: false, quoted_at: None })
    }

    fn finish_word(&mut self) {
        let Some(word) = self.word.take() else { return };
        // 그 뒤는 줄 끝이나 `|` 까지 글자 그대로 프로그램에 넘긴다.
        if word.text == "--%" && !word.quoted {
            self.skip_to(|rest| matches!(rest[0], '\n' | '|'));
        }
        self.items.push(Item::Word(word));
    }

    fn step(&mut self) {
        let ch = self.chars[self.at];
        let starts = self.word.is_none();
        match ch {
            '#' if starts => self.skip_to(|rest| rest[0] == '\n'),
            '<' if starts && self.peek(1) == Some('#') => {
                self.skip_to(|rest| rest.starts_with(&['#', '>']));
                self.at += 2;
            }
            '@' if starts && self.here_string() => {}
            '`' => {
                self.at += 2;
                match self.chars.get(self.at - 1).copied() {
                    Some('\n') | None => self.finish_word(),
                    Some(next) => {
                        self.carriage_return |= next == 'r';
                        let word = self.word();
                        word.text.push(next);
                        word.constant &= !next.is_alphanumeric();
                    }
                }
            }
            '>' => self.arrow(),
            '$' => {
                self.at += 1;
                let word = self.word();
                word.text.push('$');
                word.constant = false;
                if self.peek(0) == Some('{') {
                    let from = self.at;
                    self.skip_to(|rest| rest[0] == '}');
                    self.at += 1;
                    let name: String = self.chars[from..self.at.min(self.chars.len())].iter().collect();
                    self.word().text.push_str(&name);
                }
            }
            ';' | '\n' | '|' | '&' | '(' | ')' | '{' | '}' => {
                self.at += 1;
                let acts = ch == '(' && self.word.as_ref().is_some_and(|w| method_acts(&w.text));
                self.finish_word();
                self.items.extend(acts.then_some(Item::Acts));
                self.items.push(Item::End);
                if ch == '&' {
                    self.items.push(Item::Call);
                }
            }
            ',' => {
                self.at += 1;
                self.finish_word();
            }
            c if c.is_whitespace() => {
                self.at += 1;
                self.finish_word();
            }
            c => match quote_kind(c) {
                Some(quote) => self.quoted(quote),
                None => {
                    self.at += 1;
                    self.word().text.push(c);
                }
            },
        }
    }

    /// `@'` 또는 `@"` 뒤에 줄이 바뀌면 여러 줄 글이다. 값은 파일 이름으로 쓰일 일이 없어 버린다.
    fn here_string(&mut self) -> bool {
        let Some(quote) = self.peek(1).and_then(quote_kind) else { return false };
        let blank = self.chars[self.at + 2..].iter().take_while(|c| c.is_whitespace() && **c != '\n').count();
        if self.peek(2 + blank) != Some('\n') {
            return false;
        }
        self.at += 2 + blank;
        let from = self.at;
        self.skip_to(|rest| rest.len() >= 3 && rest[0] == '\n' && quote_kind(rest[1]) == Some(quote) && rest[2] == '@');
        if quote == '"' {
            let mut body = Lexer::new(self.chars[from..self.at].to_vec(), self.level);
            body.carriage_return = body.chars.windows(2).any(|two| two == ['`', 'r']);
            while self.level < MAX_LEVEL {
                body.skip_to(|rest| rest.starts_with(&['$', '(']));
                if body.at >= body.chars.len() {
                    break;
                }
                body.at += 1;
                body.subexpression();
            }
            self.carriage_return |= body.carriage_return;
            self.items.extend(body.items);
        }
        self.at += 3;
        let word = self.word();
        (word.constant, word.quoted) = (false, true);
        true
    }

    fn quoted(&mut self, quote: char) {
        self.at += 1;
        let word = self.word();
        word.quoted = true;
        word.quoted_at = word.quoted_at.or(Some(word.text.len()));
        while let Some(ch) = self.peek(0) {
            self.at += 1;
            if quote_kind(ch) == Some(quote) {
                if self.peek(0).and_then(quote_kind) != Some(quote) {
                    return;
                }
                self.at += 1;
                self.word().text.push(ch);
                continue;
            }
            if quote == '"' && (ch == '`' || ch == '$') {
                self.word().constant = false;
                if ch == '`' {
                    self.carriage_return |= self.peek(0) == Some('r');
                    self.at += 1;
                    continue;
                }
                if self.peek(0) == Some('(') && self.level < MAX_LEVEL {
                    self.subexpression();
                    continue;
                }
            }
            self.word().text.push(ch);
        }
    }

    /// 큰따옴표 안의 `$( … )` 를 건너뛴다 — 그 안의 따옴표는 바깥 글을 닫지 않는다. 그 안에서 무엇을 실행하는지는 남긴다.
    fn subexpression(&mut self) {
        let chars = self.chars[self.at + 1..].to_vec();
        let mut inner = Lexer::new(chars, self.level + 1);
        let mut depth = 1usize;
        while depth > 0 && inner.at < inner.chars.len() {
            match inner.chars[inner.at] {
                '(' => depth += 1,
                ')' => depth -= 1,
                _ => {}
            }
            inner.step();
        }
        inner.finish_word();
        self.at += 1 + inner.at;
        self.carriage_return |= inner.carriage_return;
        // `)` 를 넘은 마지막 토막은 비어 있다.
        if statements(inner.items).iter().any(|s| !s.redirects.is_empty() || !s.harmless("")) {
            self.items.push(Item::Acts);
        }
    }

    fn arrow(&mut self) {
        // 따옴표 없이 시작한 낱말 가운데의 `>` 는 글자다(`%h->%s`). `2>` · `*>` 는 어느 출력인지 고른 것이다.
        let stream = self.word.as_ref().is_some_and(|w| !w.quoted && matches!(w.text.as_str(), "1" | "2" | "3" | "4" | "5" | "6" | "*"));
        // 토막 맨 앞의 수(`1..3>a.txt`)는 식이라 `>` 에서 끝난다.
        let starts = matches!(self.items.last(), None | Some(Item::End));
        let number = |w: &Word| starts && w.text.chars().all(|c| c.is_ascii_digit() || c == '.');
        if self.word.as_ref().is_some_and(|w| !stream && !w.quoted && !w.text.starts_with('$') && !number(w)) {
            self.at += 1;
            self.word().text.push('>');
            return;
        }
        if stream {
            self.word = None;
        }
        self.finish_word();
        let appends = self.peek(1) == Some('>');
        self.at += if appends { 2 } else { 1 };
        if self.peek(0) == Some('&') {
            self.at += 2; // `2>&1` 은 다른 출력에 합칠 뿐이다
            return;
        }
        self.items.push(Item::Redirect(appends));
    }
}

/// `;` `|` 괄호로 나뉜 한 토막과, 그 토막이 `>` 로 쓰는 파일들.
#[derive(Debug, Default)]
struct Statement {
    words: Vec<Word>,
    /// (파일, `>>` 인가)
    redirects: Vec<(Word, bool)>,
    /// `& 이름 …` 으로 부른 것 — 무엇을 하는지 알 수 없다.
    called: bool,
    /// 읽기만 하는 것으로 아는 이름이 아닌 메서드(`.Save(` · `::WriteAllText(`)나 글 안의 `$(프로그램)` 을 부른다.
    acts: bool,
}

fn statements(items: Vec<Item>) -> Vec<Statement> {
    let mut all = vec![Statement::default()];
    let mut to_file = None;
    for item in items {
        let statement = all.last_mut().expect("starts with one");
        match item {
            Item::Redirect(appends) => to_file = Some(appends),
            Item::End => {
                to_file = None;
                all.push(Statement::default());
            }
            Item::Call => statement.called = true,
            Item::Acts => statement.acts = true,
            Item::Word(word) => match to_file.take() {
                Some(appends) => statement.redirects.push((word, appends)),
                None => statement.words.push(word),
            },
        }
    }
    all.retain(|s| !s.words.is_empty() || !s.redirects.is_empty());
    fill_in_variables(&mut all);
    all
}

/// 한 번만, 적힌 글 그대로 정한 변수(`$f='a.txt'; 'x' >> $f`)를 그 값으로 바꾼다. 나머지는 모르는 채로 둔다.
fn fill_in_variables(statements: &mut [Statement]) {
    let sign = |w: Option<&Word>| w.is_some_and(|w| !w.quoted && (w.text.ends_with('=') && w.text.len() <= 3 || w.text.eq_ignore_ascii_case("in")));
    let mut values: std::collections::HashMap<String, Option<String>> = std::collections::HashMap::new();
    for statement in statements.iter() {
        for (at, word) in statement.words.iter().enumerate().filter(|(_, w)| !w.is_text() && w.text.contains('$')) {
            // `$f='a'` 는 한 낱말, `$f = 'a'` 는 셋이다. `$f+=` · `[string]$f=` · `$f in …` 는 값을 모른다.
            let (name, value) = match word.assigns() {
                Some(to) => (&word.text[..to], Some(&word.text[to + 1..]).filter(|value| !value.is_empty())),
                None if sign(statement.words.get(at + 1)) => {
                    let plain = statement.words[at + 1].text == "=";
                    (word.text.as_str(), statement.words.get(at + 2).filter(|w| plain && w.constant).map(|w| w.text.as_str()))
                }
                None => continue,
            };
            let start = name.find('$').map_or(name.len(), |at| at + 1);
            let bare: String = name[start..].chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect::<String>().to_lowercase();
            let only = start == 1 && name.len() == 1 + bare.len() && statement.words.len() == at + if word.assigns().is_some() { 1 } else { 3 };
            let value = value.filter(|value| only && !value.contains(['$', '`'])).map(str::to_string);
            values.entry(bare).and_modify(|known| *known = None).or_insert(value);
        }
    }
    let known = |name: &str| values.get(&name.to_lowercase())?.clone();
    for statement in statements.iter_mut() {
        let targets: Vec<bool> = (0..statement.words.len()).map(|at| at == 0 || sign(statement.words.get(at + 1))).collect();
        let words = statement.words.iter_mut().zip(targets).filter(|(_, target)| !target).map(|(word, _)| word);
        for word in words.chain(statement.redirects.iter_mut().map(|(file, _)| file)) {
            if let Some(text) = Some(&*word).filter(|w| !w.constant && w.text.contains('$')).and_then(|w| filled_in(w, known)) {
                (word.text, word.constant) = (text, true);
            }
        }
    }
}

/// 변수를 모두 값으로 바꾼 글. 하나라도 모르거나 속성(`$f.Name`)·범위(`$env:X`)·식이면 `None`.
fn filled_in(word: &Word, known: impl Fn(&str) -> Option<String>) -> Option<String> {
    let mut parts = word.text.split('$');
    let mut text = parts.next()?.to_string();
    for part in parts {
        let braced = part.strip_prefix('{').and_then(|rest| rest.split_once('}'));
        let end = part.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(part.len());
        let (name, rest) = braced.unwrap_or_else(|| part.split_at(end));
        if rest.starts_with([':', '[', '(']) || rest.starts_with('.') && !word.is_text() {
            return None;
        }
        text.push_str(&known(name)?);
        text.push_str(rest);
    }
    Some(text)
}

/// `(` 앞의 낱말이 파일을 고칠 수 있는 메서드인가. `[IO.File]::Replace(` 는 글자 바꾸기가 아니다.
fn method_acts(word: &str) -> bool {
    let word = word.to_lowercase();
    let Some((_, name)) = word.rsplit_once(['.', ':']) else { return false };
    !HARMLESS_METHODS.contains(&name) || name == "replace" && word.contains("::") && !word.contains("regex")
}

/// 파일을 고치지 않는 메서드(소문자).
const HARMLESS_METHODS: &[&str] = &[
    "replace", "trim", "trimstart", "trimend", "split", "substring", "tolower", "toupper", "contains", "startswith", "endswith",
    "indexof", "lastindexof", "tostring", "join", "format", "padleft", "padright", "insert", "remove", "equals", "gettype",
    "exists", "readalltext", "readalllines", "readallbytes", "combine", "getfilename", "getdirectoryname", "getextension",
    "getfullpath", "round", "floor", "ceiling", "max", "min", "abs", "parse", "isnullorempty", "isnullorwhitespace", "match",
    "matches", "ismatch", "getenvironmentvariable", "getfolderpath", "getbytes", "getstring", "add", "count", "where", "foreach",
];

/// 파일을 고치지 않는 명령과 제어문(소문자).
const HARMLESS_PROGRAMS: &[&str] = &[
    "if", "elseif", "else", "foreach", "for", "while", "do", "until", "switch", "try", "catch", "finally", "return", "exit",
    "break", "continue", "throw", "param", "begin", "process", "end", "get-content", "gc", "cat", "type", "select-string", "sls",
    "findstr", "grep", "rg", "get-item", "gi", "get-itemproperty", "get-childitem", "gci", "ls", "dir", "test-path",
    "resolve-path", "get-location", "gl", "pwd", "get-date", "get-command", "gcm", "get-process", "get-acl", "get-random",
    "get-variable", "import-csv", "ipcsv", "get-filehash", "format-hex", "format-table", "ft", "format-list", "fl", "write-output",
    "write", "echo", "write-host", "write-error", "write-warning", "write-verbose", "write-information", "write-debug",
    "compare-object", "compare", "diff", "remove-item", "rm", "del", "ri", "rmdir", "mkdir", "md", "cd", "chdir", "set-location",
    "sl", "push-location", "pushd", "pop-location", "popd", "start-sleep", "sleep", "select-object", "select", "where-object",
    "where", "?", "foreach-object", "%", "sort-object", "sort", "measure-object", "measure", "group-object", "group", "out-null",
    "out-string", "out-host", "convertto-json", "convertfrom-json", "convertto-csv", "convertfrom-csv", "join-path", "split-path",
    "new-object", "clear-host", "cls", "clear",
];

/// 파일을 고치지 않는 git 부명령.
const HARMLESS_GIT: &[&str] = &[
    "add", "commit", "status", "diff", "log", "show", "rev-parse", "ls-files", "branch", "push", "fetch", "remote", "blame", "grep",
    "describe", "tag", "config", "init", "cat-file", "shortlog", "check-ignore",
];

impl Statement {
    /// 실행하는 부분의 낱말들 — `$x = 명령 …` · `[string]$x=명령 …` · `$a,$b = 명령 …` · `@{ 이름 = 명령 … }` ·
    /// `return 명령 …` · `foreach ($x in 명령 …)` 의 앞을 뗀다.
    fn command(&self) -> std::borrow::Cow<'_, [Word]> {
        let mut words: std::borrow::Cow<'_, [Word]> = self.words.as_slice().into();
        while let Some(first) = words.first().filter(|w| !w.is_text()) {
            let skip = if ["return", "throw", "exit"].iter().any(|name| first.text.eq_ignore_ascii_case(name)) {
                1
            } else if !first.text.starts_with(['$', '[']) && first.assigns().is_none() && !words.get(1).is_some_and(|w| !w.quoted && w.text == "=") {
                break;
            } else if words.get(1).is_some_and(|w| !w.quoted && w.text.eq_ignore_ascii_case("in")) {
                2
            } else {
                let Some((at, sign)) = words.iter().enumerate().find_map(|(at, w)| Some((at, w.assigns()? + 1))) else { break };
                if sign < words[at].text.len() {
                    let mut rest = words[at..].to_vec();
                    rest[0].text.drain(..sign);
                    rest[0].quoted_at = rest[0].quoted_at.and_then(|quote| quote.checked_sub(sign));
                    words = rest.into();
                    continue;
                }
                at + 1
            };
            words = words[skip..].to_vec().into();
        }
        words
    }

    /// 실행하는 이름(소문자). 모듈 이름(`Microsoft.PowerShell.Utility\Out-File`)과 `.exe` 는 뗀다. 실행이 아니라 식이면 빈 글.
    fn program(&self) -> String {
        let words = self.command();
        let Some(first) = words.first() else { return String::new() };
        let path = |w: &Word| w.text == "." || w.text.contains(['\\', '/']);
        // `@(…)` · `+ 'x'` · `!$ok` · `default { … }` 도 실행이 아니다.
        let value = first.is_text()
            || first.text.starts_with(['$', '-', '['])
            || first.text.starts_with("!$")
            || first.text.starts_with(|c: char| c.is_ascii_digit())
            || !first.text.contains(|c: char| c.is_alphanumeric()) && !matches!(first.text.as_str(), "." | "!" | "%" | "?")
            || first.text.eq_ignore_ascii_case("default") && words.len() == 1;
        if !self.called && (value || (first.text.starts_with('.') && !path(first))) {
            return String::new();
        }
        let name = first.text.to_ascii_lowercase();
        let name = name.rsplit(['\\', '/']).next().unwrap_or_default();
        // `sort.exe` · `tee.exe` 는 같은 이름의 cmdlet 별칭과 다른 프로그램이다.
        name.strip_suffix(".exe").filter(|name| !matches!(*name, "sort" | "tee" | "sc")).unwrap_or(name).to_string()
    }

    /// `Out-File` · `Tee-Object` 의 (파일, 정한 인코딩, 덧붙이는가). 줄여 쓴 이름(`-Enc`)도 받는다.
    fn written_file(&self) -> Option<(Word, Option<Word>, bool)> {
        const SWITCHES: [&str; 8] = ["append", "force", "noclobber", "nonewline", "whatif", "confirm", "verbose", "debug"];
        let program = self.program();
        if !matches!(program.as_str(), "out-file" | "tee-object" | "tee") {
            return None;
        }
        let (mut file, mut encoding, mut appends) = (None, None, false);
        let words = self.command();
        let mut words = words[1..].iter();
        while let Some(word) = words.next() {
            let name = word.text.strip_prefix('-').filter(|n| !word.quoted && n.starts_with(|c: char| c.is_ascii_alphabetic()));
            let Some(name) = name else {
                if file.is_none() {
                    file = Some(word.clone());
                } else if program == "out-file" {
                    encoding = encoding.or_else(|| Some(word.clone())); // 둘째 자리는 인코딩이다
                }
                continue;
            };
            let (name, inline) = match name.split_once(':') {
                Some((name, value)) if !value.is_empty() => (name, Some(Word { text: value.to_string(), ..word.clone() })),
                _ => (name.trim_end_matches(':'), None),
            };
            let name = name.to_ascii_lowercase();
            let means = |full: &str| name.len() >= 2 && full.starts_with(&name);
            if SWITCHES.iter().any(|s| means(s)) || name == "a" {
                appends |= means("append") || name == "a";
                continue;
            }
            let value = inline.or_else(|| words.next().cloned());
            if means("filepath") || means("literalpath") {
                file = value;
            } else if means("encoding") {
                encoding = value;
            } else if means("variable") || name == "v" {
                return None;
            }
        }
        file.map(|f| (f, encoding, appends))
    }

    fn mentions(&self, file_name: &str) -> bool {
        self.words.iter().any(|w| w.text.to_lowercase().contains(file_name))
    }

    /// 이 토막이 `file_name` 을 다른 형식으로 다시 쓸 수 없다고 **아는가**. 모르는 프로그램 · 스크립트 · 메서드면 거짓.
    fn harmless(&self, file_name: &str) -> bool {
        if self.called || self.acts {
            return false;
        }
        let words = self.command();
        match self.program().as_str() {
            "" => true,
            "git" => {
                let mut rest = words[1..].iter();
                let mut sub = None;
                while let Some(word) = rest.next() {
                    match word.text.as_str() {
                        "-C" | "-c" => drop(rest.next()),
                        option if option.starts_with('-') => {}
                        name => {
                            sub = Some(name);
                            break;
                        }
                    }
                }
                sub.is_none_or(|name| HARMLESS_GIT.contains(&name)) && !words.iter().any(|w| w.text.starts_with("--output"))
            }
            // 있던 형식을 지키며 쓴다(`ps_prelude.ps1` · 이 모듈). 인코딩을 정했으면 다른 파일에 쓰는 것이 분명해야 한다.
            "set-content" | "sc" | "add-content" | "ac" | "export-csv" | "epcsv" | "out-file" | "tee-object" | "tee" => {
                let encoding = match self.written_file() {
                    Some((_, encoding, _)) => encoding.is_some(),
                    None => words.iter().any(|w| w.text.to_ascii_lowercase().starts_with("-en")),
                };
                let encoding = encoding || words.iter().any(Word::is_splat);
                !encoding || (!self.mentions(file_name) && !words.iter().any(Word::is_open))
            }
            name => HARMLESS_PROGRAMS.contains(&name),
        }
    }

    /// 이 파일의 해시를 읽거나 시각을 **정한다** — 그 뒤에 고치면 어긋난다. 시각을 보기만 하는 것과 다른 파일의
    /// 해시는 상관없다.
    fn uses_hash_or_sets_time(&self, file_name: &str) -> bool {
        const PROGRAMS: [&str; 6] = ["get-filehash", "certutil", "sha256sum", "sha1sum", "md5sum", "touch"];
        let sets_time = self.words.iter().enumerate().any(|(at, w)| {
            let text = w.text.to_ascii_lowercase();
            let set = || w.assigns().is_some() || self.words.get(at + 1).is_some_and(|next| !next.quoted && next.text == "=");
            text.contains("lastwritetime") && !w.is_text() && set()
        });
        let program = self.program();
        if sets_time || matches!(program.as_str(), "set-itemproperty" | "sp") {
            return true;
        }
        let git = program == "git" && self.words.iter().any(|w| w.text.eq_ignore_ascii_case("hash-object"));
        if !git && !PROGRAMS.contains(&program.as_str()) {
            return false;
        }
        // 파일을 적지 않았으면(`… | Get-FileHash`) 이 파일일 수 있다.
        let words = self.command();
        let (mut rest, mut named) = (words[1..].iter(), false);
        while let Some(word) = rest.next() {
            let text = word.text.to_lowercase();
            if word.is_open() || text.contains(file_name) {
                return true;
            }
            if word.quoted || !text.starts_with('-') {
                named |= text != "hash-object";
            } else if text.starts_with("-al") {
                rest.next();
            }
        }
        !named
    }

    fn may_store_in_git(&self) -> bool {
        self.program() == "git" && self.words.iter().any(|w| matches!(w.text.as_str(), "add" | "commit"))
    }

    /// 뒤 토막의 상대 경로가 기준으로 삼을 폴더를 바꾼다. 알 수 없으면 `None` 이 된다.
    fn change_folder(&self, base: &mut Option<PathBuf>, pushed: &mut Vec<Option<PathBuf>>) {
        let program = self.program();
        match program.as_str() {
            "cd" | "chdir" | "set-location" | "sl" | "push-location" | "pushd" => {
                if program.starts_with("push") {
                    pushed.push(base.clone());
                }
                let words = self.command();
                let to = words[1..].iter().find(|w| w.quoted || !w.text.starts_with('-'));
                *base = to.and_then(|to| resolve(base.as_deref(), to));
            }
            "pop-location" | "popd" => *base = pushed.pop().flatten(),
            _ => {}
        }
    }
}

/// 적힌 그대로의 경로. 변수 · 와일드카드 · `~` · 다른 드라이브(`env:`) · 장치(`NUL`)면 `None`.
/// 다른 컴퓨터(`\\서버\…`)도 `None` — 꺼져 있으면 보는 것만으로 수십 초가 걸린다.
fn resolve(base: Option<&Path>, word: &Word) -> Option<PathBuf> {
    let text = word.text.as_str();
    let colon = text.match_indices(':').all(|(at, _)| at == 1 && text[2..].starts_with(['\\', '/']));
    let remote = ["\\\\", "//"].iter().any(|start| text.starts_with(start));
    if !word.constant || text.is_empty() || !colon || remote || text.starts_with('~') || text.contains(['*', '?', '[', ']']) {
        return None;
    }
    if ["nul", "con"].iter().any(|device| text.eq_ignore_ascii_case(device)) {
        return None;
    }
    let path = Path::new(text);
    let path = if path.is_absolute() { path.to_path_buf() } else { base?.join(path) };
    std::path::absolute(path).ok()
}

/// 명령이 쓰는 파일 하나.
#[derive(Debug, Clone, Default, PartialEq)]
struct Target {
    path: PathBuf,
    /// 명령 직전의 내용. 없던 파일이면 `None`.
    before: Option<Vec<u8>>,
    /// 명령이 인코딩을 정했다 — 새로 쓴 파일이면 그 인코딩은 그대로 두고 줄 끝만 지킨다.
    encoding_given: bool,
    /// 인코딩을 정하지 않고 덧붙이는 토막이 있다.
    appends: bool,
    /// 같은 명령의 다른 프로그램이 이 파일을 다시 썼을 수 없다. 아니면 통째로 바뀐 내용은 건드리지 않는다.
    certain: bool,
    /// 이 파일을 쓴 것은 셸의 명령들뿐이다.
    alone: bool,
    /// 뒤에 `git add` · `git commit` 이 있다.
    git_follows: bool,
    /// 뒤에서 파일의 해시나 시각을 쓴다.
    hash_follows: bool,
    /// `>>` 말고도 이 파일에 덧붙였을 수 있는 토막이 있다.
    other_writer: bool,
    /// 명령에 적힌 ASCII 밖의 글자들.
    said: String,
    /// 명령이 정한 줄 끝이 `[Environment]::NewLine` 뿐이다 — `>>` 가 붙인 CRLF 까지 일부러 정한 것은 아니다.
    os_line_end: bool,
}

/// 실행 전에 [`FileFormats::watch`], 셸이 끝난 뒤 [`FileFormats::keep`].
#[derive(Debug, Default)]
pub struct FileFormats {
    targets: Vec<Target>,
    /// 명령이 줄 끝을 직접 정했다(`` `r `` · `[Environment]::NewLine`).
    own_line_ends: bool,
}

/// 명령(소문자)이 CR 을 글자 번호나 이름으로 적었는가.
pub(crate) fn names_carriage_return(lower: &str) -> bool {
    lower.contains("environment]::newline") || numbers_carriage_return(lower)
}

fn numbers_carriage_return(lower: &str) -> bool {
    let plain: String = lower.chars().filter(|c| !c.is_whitespace() && !matches!(c, '(' | ')')).collect();
    ["[char]13", "[char]0x0d", "[char]0xd"].iter().any(|cr| plain.contains(cr))
}

/// 있고 읽을 수 있으면 `Some(Some(내용))`, 없으면 `Some(None)`, 볼 수 없으면 `None`.
fn contents(path: &Path) -> Option<Option<Vec<u8>>> {
    match std::fs::metadata(path) {
        Ok(meta) if meta.is_file() && meta.len() <= MAX_FILE_BYTES => std::fs::read(path).ok().map(Some),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(None),
        _ => None,
    }
}

impl FileFormats {
    /// 명령이 `>` 등으로 쓸 파일을 찾아 지금 내용을 기억한다. Windows 가 아니면 할 일이 없다.
    pub fn watch(command: &str, cwd: &Path) -> Self {
        let lower = command.to_ascii_lowercase();
        let writes = lower.contains('>') || lower.contains("out-file") || lower.contains("tee");
        if !cfg!(windows) || !writes || lower.contains("psdefaultparametervalues") {
            return Self::default();
        }
        let (items, carriage_return) = Lexer::read(command);
        let own_line_ends = carriage_return || names_carriage_return(&lower);
        let os_line_end = !carriage_return && !numbers_carriage_return(&lower);
        let said: String = command.chars().filter(|c| !c.is_ascii()).collect();
        let targets = written_files(&statements(items), cwd)
            .into_iter()
            .filter_map(|target| Some(Target { before: contents(&target.path)?, said: said.clone(), os_line_end, ..target }))
            .collect();
        Self { targets, own_line_ends }
    }

    /// 바뀐 형식을 되돌리고, 사용자 · 모델에게 알릴 것을 돌려준다.
    pub fn keep(self) -> Vec<String> {
        self.targets.iter().filter_map(|target| target.keep(self.own_line_ends)).collect()
    }
}

impl Target {
    fn keep(&self, own_line_ends: bool) -> Option<String> {
        /// 백신 · 다른 프로그램이 잠깐 열고 있으면 다시 해 본다.
        const TRIES: usize = 4;
        let name = self.path.file_name()?.to_string_lossy().into_owned();
        let mut unfixed = false;
        for attempt in 0..TRIES {
            if attempt > 0 {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            let after = contents(&self.path)??;
            let fix = match self.kept_format(&name, &after, own_line_ends) {
                Kept::Same => return None,
                Kept::OtherEncoding(chars) => {
                    return Some(crate::i18n::tr(
                        &format!("'{name}' 은(는) 이 PC 의 문자표(예: CP949)로 저장돼 있었는데, 새 내용에 거기 없는 글자가 있어 UTF-8 로 바뀌었습니다: {chars}"),
                        &format!("'{name}' was stored in this PC's code page and is UTF-8 now, because the new text has characters the code page lacks: {chars}"),
                    ))
                }
                Kept::Unsure => {
                    return Some(crate::i18n::tr(
                        &format!("'{name}': PowerShell 의 `>` 가 이 파일의 BOM · 줄 끝 · 인코딩을 바꿨을 수 있습니다. 같은 명령의 다른 프로그램이 일부러 그렇게 썼는지 알 수 없어 그대로 두었습니다. 원래 형식이 필요하면 write_file 로 다시 쓰세요."),
                        &format!("'{name}': PowerShell's `>` may have changed the BOM, line endings or encoding of this file. It was left as it is, because another program in the same command may have written it that way. If you need the old format, write the file again with write_file."),
                    ))
                }
                Kept::Fixed(_) if self.hash_follows => {
                    return Some(crate::i18n::tr(
                        &format!("'{name}': PowerShell 의 `>` 가 이 파일의 BOM · 줄 끝 · 인코딩을 바꿨지만, 같은 명령이 이 파일의 해시나 시각을 쓰므로 고치지 않았습니다. 원래 형식이 필요하면 write_file 로 다시 쓴 뒤 해시를 다시 구하세요."),
                        &format!("'{name}': PowerShell's `>` changed the BOM, line endings or encoding of this file. It was not corrected, because the same command uses the file's hash or time stamp. If you need the old format, write it again with write_file and compute the hash again."),
                    ))
                }
                Kept::Fixed(fix) => fix,
            };
            let stored = self.git_follows.then(|| stored_in_git(&self.path)).flatten();
            let in_git = stored.map_or(InGit::Other, |blob| InGit::of(&blob, &after, &[&after[..fix.from], &fix.bytes].concat()));
            if in_git == InGit::LineEndsConverted {
                return None;
            }
            if in_git == InGit::AsWritten {
                if fix.two_encodings {
                    return Some(crate::i18n::tr(
                        &format!("'{name}': 덧붙인 글이 UTF-8 이라 앞부분과 인코딩이 다르고, 같은 명령이 그대로 git 에 넣었습니다. 파일 전체를 write_file 로 다시 쓴 뒤 커밋하세요."),
                        &format!("'{name}': the appended text is UTF-8 while the rest of the file is not, and the same command stored it in git like that. Write the whole file again with write_file and commit again."),
                    ));
                }
                return Some(crate::i18n::tr(
                    &format!("'{name}': PowerShell 의 `>` 가 이 파일의 BOM 이나 줄 끝을 바꿨고, 같은 명령이 그대로 git 에 넣었습니다. write_file 이나 Set-Content 로 다시 쓴 뒤 커밋하세요."),
                    &format!("'{name}': PowerShell's `>` changed the BOM or the line endings of this file, and the same command stored it in git like that. Write it again with write_file or Set-Content and commit again."),
                ));
            }
            if rewrite(&self.path, &after, &fix) {
                return fix.replaced.map(|chars| {
                    crate::i18n::tr(
                        &format!("'{name}' 은(는) 이 PC 의 문자표(예: CP949)로 저장된 파일이라, 덧붙인 글에서 거기 없는 글자를 `?` 로 썼습니다: {chars}. 그 글자가 필요하면 파일 전체를 UTF-8 로 다시 저장한 뒤 덧붙이세요."),
                        &format!("'{name}' is stored in this PC's code page, so characters it lacks were appended as `?`: {chars}. If you need them, rewrite the whole file as UTF-8 first, then append."),
                    )
                });
            }
            unfixed = fix.two_encodings;
        }
        unfixed.then(|| {
            crate::i18n::tr(
                &format!("'{name}' 에 덧붙인 글이 UTF-8 이라 앞부분과 인코딩이 다릅니다. 다른 프로그램이 쓰고 있거나 읽기 전용이라 맞추지 못했습니다."),
                &format!("The text appended to '{name}' is UTF-8 while the rest of the file is not. It could not be converted: another program has the file open, or it is read-only."),
            )
        })
    }
}

/// `seen` 이던 파일을 **제자리에서** 고친다 — 새 파일로 바꿔치우면 권한 · 하드 링크 · 대체 스트림이 사라진다.
/// 그사이 내용이 달라졌거나 다른 프로그램이 쓰려고 열어 두었으면 그대로 두고 거짓.
fn rewrite(path: &Path, seen: &[u8], fix: &Fix) -> bool {
    use std::io::{Read, Seek, SeekFrom, Write};
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 1;
        options.share_mode(FILE_SHARE_READ);
    }
    let Ok(mut file) = options.open(path) else { return false };
    let mut now = Vec::with_capacity(seen.len());
    if file.read_to_end(&mut now).is_err() || now != seen {
        return false;
    }
    let mut put = |bytes: &[u8]| {
        file.seek(SeekFrom::Start(fix.from as u64))?;
        file.write_all(bytes)?;
        file.set_len((fix.from + bytes.len()) as u64)
    };
    let written = put(&fix.bytes).is_ok();
    if !written {
        let _ = put(&seen[fix.from..]); // 디스크가 찼다 — 명령이 쓴 대로 둔다
    }
    written
}

/// 같은 명령이 파일을 이미 git 에 넣었는가 — 그 뒤에 작업 폴더의 파일을 고치면 커밋과 어긋난다.
#[derive(Debug, PartialEq)]
enum InGit {
    /// 명령이 쓴 그대로 들어갔다.
    AsWritten,
    /// `core.autocrlf` 가 줄 끝을 이미 바꿔 넣었다 — 작업 폴더의 CRLF 는 그 설정이 바라는 모습이다.
    LineEndsConverted,
    /// 이 명령이 넣은 것이 아니다.
    Other,
}

impl InGit {
    fn of(blob: &[u8], after: &[u8], kept: &[u8]) -> Self {
        if blob == after {
            InGit::AsWritten
        } else if blob != without_cr(after) {
            InGit::Other
        } else if blob == kept {
            InGit::LineEndsConverted
        } else {
            InGit::AsWritten
        }
    }
}

/// 파일이 지금 모습 그대로 git 에 들어가 있는가(`core.autocrlf` 의 줄 끝 차이는 같은 것으로 본다).
pub(crate) fn is_stored_in_git(path: &Path, now: &[u8]) -> bool {
    stored_in_git(path).is_some_and(|blob| InGit::of(&blob, now, &[]) != InGit::Other)
}

fn stored_in_git(path: &Path) -> Option<Vec<u8>> {
    use crate::safe_git::{output_within, SafeGit, GIT_QUICK_TIMEOUT};
    let mut blob = SafeGit::new(path.parent()?).command();
    blob.args(["cat-file", "blob"]).arg(format!(":./{}", path.file_name()?.to_string_lossy()));
    let blob = output_within(&mut blob, GIT_QUICK_TIMEOUT).ok()?;
    blob.status.success().then_some(blob.stdout)
}

fn without_cr(bytes: &[u8]) -> Vec<u8> {
    let mut lf = Vec::with_capacity(bytes.len());
    for (at, byte) in bytes.iter().enumerate() {
        if *byte != b'\r' || bytes.get(at + 1) != Some(&b'\n') {
            lf.push(*byte);
        }
    }
    lf
}

/// 명령 어딘가가 `file_name` 의 해시를 읽거나 시각을 정하는가 — 그런 파일은 실행이 끝난 뒤 고치지 않는다.
pub(crate) fn hash_or_time_used(command: &str, file_name: &str) -> bool {
    let name = file_name.to_lowercase();
    statements(Lexer::read(command).0).iter().any(|s| s.uses_hash_or_sets_time(&name))
}

/// 명령이 `>` · `Out-File` · `Tee-Object` 로 쓰는 파일들(`before` 는 아직 비어 있다).
fn written_files(statements: &[Statement], cwd: &Path) -> Vec<Target> {
    let mut found: Vec<(Target, usize)> = Vec::new();
    let (mut base, mut pushed) = (Some(cwd.to_path_buf()), Vec::new());
    for (at, statement) in statements.iter().enumerate() {
        let cmdlet = statement.written_file();
        // 고른 인코딩으로 쓴 글을 다시 읽을 수 있는 것만 다룬다.
        let known = |e: &Word| matches!(e.text.to_ascii_lowercase().as_str(), "utf8" | "ascii" | "unicode" | "bigendianunicode");
        let cmdlet = cmdlet.filter(|(_, encoding, _)| encoding.as_ref().is_none_or(known)).map(|(f, e, appends)| (f, e.is_some(), appends));
        for (file, encoding_given, appends) in statement.redirects.iter().cloned().map(|(f, appends)| (f, false, appends)).chain(cmdlet) {
            let appends = appends && !encoding_given;
            let Some(path) = resolve(base.as_deref(), &file) else { continue };
            // `>> A.txt` 와 `>> a.txt` 는 Windows 에서 한 파일이다.
            let same = |seen: &Path| seen == path || cfg!(windows) && seen.to_string_lossy().to_lowercase() == path.to_string_lossy().to_lowercase();
            match found.iter_mut().find(|(seen, _)| same(&seen.path)) {
                Some((target, last)) => {
                    (target.encoding_given, target.appends, *last) = (target.encoding_given || encoding_given, target.appends || appends, at)
                }
                None => found.push((Target { path, encoding_given, appends, ..Target::default() }, at)),
            }
        }
        statement.change_folder(&mut base, &mut pushed);
    }
    for (target, at) in &mut found {
        let name = target.path.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
        let (earlier, later) = (&statements[..*at], &statements[*at + 1..]);
        // 앞에서 이 파일을 바꿔 두었으면 `before` 는 `>` 직전의 것이 아니다. `X::Write('a.txt', …)` 는 괄호에서
        // 토막이 나뉘므로, 이름과 모르는 프로그램이 한 토막에 있지 않아도 된다.
        let converted = earlier.iter().any(|s| s.mentions(&name)) && earlier.iter().any(|s| !s.harmless(&name));
        // JSON · 셸 · 소스 파일에 일부러 BOM 을 붙이는 프로그램은 없다 — 거기 있는 BOM 은 `>` 가 붙인 것이다.
        target.alone = !converted && later.iter().all(|s| s.harmless(&name));
        target.certain = target.alone || !target.encoding_given && crate::undo::bom_breaks_new_file(&name);
        target.git_follows = later.iter().any(Statement::may_store_in_git);
        target.hash_follows = later.iter().any(|s| s.uses_hash_or_sets_time(&name));
        // `Add-Content $f …` 처럼 파일이 변수로 적혔으면 이 파일인지 알 수 없다 — 있기만 하면 다른 토막으로 센다.
        target.other_writer = earlier.iter().chain(later).any(|s| {
            !s.harmless(&name) || matches!(s.program().as_str(), "add-content" | "ac" | "set-content" | "sc")
        });
    }
    found.into_iter().map(|(target, _)| target).collect()
}

#[derive(Debug, PartialEq)]
enum Kept {
    Same,
    Fixed(Fix),
    /// 문자표에 없는 글자가 있어 새 내용이 UTF-8 이 됐다(잃은 것은 없다).
    OtherEncoding(String),
    /// 형식이 달라졌지만 다른 프로그램이 일부러 쓴 것일 수 있다.
    Unsure,
}

/// 파일의 `from` 부터 끝까지를 `bytes` 로 바꾼다.
#[derive(Debug, Default, PartialEq)]
struct Fix {
    from: usize,
    bytes: Vec<u8>,
    /// 문자표에 없어 `?` 가 된 글자들.
    replaced: Option<String>,
    /// 고치지 못하면 한 파일에 두 인코딩이 남는다.
    two_encodings: bool,
}

impl Target {
    fn kept_format(&self, name: &str, after: &[u8], own_line_ends: bool) -> Kept {
        let binary = |b: &[u8]| b.contains(&0) && !b.starts_with(&[0xFF, 0xFE]) && !b.starts_with(&[0xFE, 0xFF]);
        let Some(before) = self.before.as_deref().filter(|b| !b.is_empty()) else {
            if let Some(kept) = self.appended_to_rewritten(&[], after, own_line_ends) {
                return kept;
            }
            // 새 파일은 BOM 이 깨뜨리는 형식만 고친다.
            let body = after.strip_prefix(UTF8_BOM).filter(|body| !self.encoding_given && !binary(body) && std::str::from_utf8(body).is_ok());
            return match body.filter(|_| crate::undo::bom_breaks_new_file(name)) {
                Some(body) => Kept::Fixed(Fix { bytes: body.to_vec(), ..Fix::default() }),
                None => Kept::Same,
            };
        };
        let read = |bytes: &[u8]| decode_file_with_meta(bytes).ok().filter(|file| !file.lossy);
        let Some(old) = read(before).filter(|_| !binary(before) && !binary(after)) else { return Kept::Same };
        let lf_only = old.text.contains('\n') && !old.text.contains('\r');
        let to_lf = !own_line_ends && lf_only;
        // 덧붙은 글에 NUL 이 있으면 `Add-Content` 가 UTF-16 으로 쓴 줄이 섞여 있다 — 아래에서 가려낸다.
        if let Some(tail) = after.strip_prefix(before).filter(|tail| !tail.contains(&0)) {
            return match self.appended(tail, old.encoding, to_lf || lf_only && self.os_line_end, self.other_writer) {
                Some((bytes, replaced)) if bytes != tail => Kept::Fixed(Fix {
                    from: before.len(),
                    two_encodings: !matches!(old.encoding, FileEncoding::Utf8 | FileEncoding::Utf8Bom) && !tail.is_ascii(),
                    bytes,
                    replaced,
                }),
                Some(_) => Kept::Same,
                None => self.appended_to_rewritten(before, after, own_line_ends).unwrap_or(Kept::Same),
            };
        }
        if let Some(kept) = self.appended_to_rewritten(before, after, own_line_ends) {
            return kept;
        }
        // PowerShell 이 새로 쓴 파일은 늘 BOM 으로 시작한다 — 아니면 `Set-Content` 뒤에 덧붙였거나 다른 프로그램이 쓴 것이다.
        if !(self.encoding_given || after.starts_with(UTF8_BOM) || self.appends && self.alone) {
            return Kept::Same;
        }
        let Some(new) = read(after) else { return Kept::Same };
        let text = if to_lf { new.text.replace("\r\n", "\n") } else { new.text };
        let encoding = if self.encoding_given { new.encoding } else { old.encoding };
        match encode_file_with_meta(&text, encoding, LineEnding::Mixed) {
            Ok(bytes) if bytes == after => Kept::Same,
            _ if !self.certain => if self.encoding_given { Kept::Same } else { Kept::Unsure },
            Ok(bytes) => Kept::Fixed(Fix { bytes, ..Fix::default() }),
            Err(e) => Kept::OtherEncoding(e.to_string()),
        }
    }
}

impl Target {
    /// 같은 명령이 파일을 만들거나 다시 쓴 **뒤에** 덧붙였다(`… | Set-Content a; 'x' >> a` · `Copy-Item a b; 'x' >> b`).
    /// 명령 직전의 내용이 앞부분이 아니므로, 지금 내용에서 앞부분의 형식과 덧붙은 줄을 가려낸다. 섞인 것이 없으면 `None`.
    fn appended_to_rewritten(&self, before: &[u8], after: &[u8], own_line_ends: bool) -> Option<Kept> {
        if !self.appends || self.encoding_given || after.starts_with(UTF8_BOM) {
            return None;
        }
        let own_line_ends = own_line_ends && !self.os_line_end;
        if let Some(wide) = [(&[0xFF, 0xFE], FileEncoding::Utf16LeBom, 1), (&[0xFE, 0xFF], FileEncoding::Utf16BeBom, 2)].iter().find(|w| after.starts_with(w.0)) {
            // UTF-16 글의 줄 끝에는 늘 NUL 이 있고, `>>` 가 덧붙인 UTF-8 에는 없다. 줄 끝 없이 끝난 글이면 그 줄 안에서 자리를 찾는다.
            let ascii_end = after.iter().rposition(|b| *b == 0)? + wide.2;
            let line_end = if wide.2 == 1 { [b'\n', 0] } else { [0, b'\n'] };
            // 줄이 바뀐 바로 뒤의 2바이트 글자는 UTF-16 한 글자(`계`)로도 읽힌다.
            let first = after.get(ascii_end..).and_then(|tail| std::str::from_utf8(tail).ok()?.chars().next());
            let certain = |c: char| c.is_ascii() || c >= '\u{800}' || self.said.contains(c);
            let from = match first {
                Some(c) if after[..ascii_end].ends_with(&line_end) && certain(c) => ascii_end,
                _ => self.joined_to_utf16(after, ascii_end)?,
            };
            let tail = after.get(from..).filter(|tail| tail.ends_with(b"\r\n"))?;
            let head = decode_file_with_meta(&after[..from]).ok().filter(|head| !head.lossy)?.text;
            let to_lf = !own_line_ends && head.contains('\n') && !head.contains('\r');
            let (bytes, _) = self.appended(tail, wide.1, to_lf, true)?;
            return Some(Kept::Fixed(Fix { from, bytes, replaced: None, two_encodings: true }));
        }
        if after.contains(&0) {
            return None;
        }
        let two_encodings = std::str::from_utf8(after).is_err();
        if !two_encodings && self.alone && !before.is_empty() {
            return None; // 셸이 쓴 것뿐이라 전체를 예전 형식으로 맞춘다
        }
        let (mut from, mut replaced) = (after.len(), None);
        let mut new = after.to_vec();
        if two_encodings {
            // 앞부분은 문자표다. 문자표 파일에 전부터 있던 줄은 우연히 UTF-8 로 읽혀도 문자표로 쓴 것이다.
            let legacy = if std::str::from_utf8(before).is_ok() { &[][..] } else { before };
            let known: std::collections::HashSet<&[u8]> = legacy.split(|b| *b == b'\n').map(<[u8]>::trim_ascii_end).collect();
            let mut parts: Vec<(&[u8], &[u8])> = Vec::new();
            let mut unsure = false;
            for line in after.split_inclusive(|b| *b == b'\n') {
                match if known.contains(line.trim_ascii_end()) { Ok(line.len()) } else { code_page_end(line, &self.said) } {
                    Ok(end) => parts.push(line.split_at(end)),
                    Err(_) => unsure = true,
                }
            }
            // 문자표 글에 덧붙인 것이면 문자표로 쓴 글이 먼저 나온다 — UTF-8 이 먼저면 글자 하나가 깨진 UTF-8 파일이다.
            let first = parts.iter().find(|(head, tail)| !head.is_ascii() || !tail.is_ascii());
            if first.is_none_or(|(head, _)| head.is_ascii()) || code_page_evidence(&parts) != Evidence::Sure {
                return None;
            }
            if unsure {
                return Some(Kept::Unsure);
            }
            let mut text = String::new();
            new.clear();
            for (head, tail) in parts {
                new.extend_from_slice(head);
                if !tail.is_empty() {
                    from = from.min(new.len());
                    let tail = std::str::from_utf8(tail).ok()?;
                    text.push_str(tail);
                    new.extend(encode_code_page(tail).ok()?.0);
                }
            }
            replaced = encode_code_page(&text).ok()?.1;
        }
        // `>>` 는 줄마다 CRLF 를 붙인다 — 앞의 줄이 모두 LF 면 끝에 이어진 CRLF 줄은 `>>` 가 쓴 것이다.
        let mut head = new.len();
        for line in new.split_inclusive(|b| *b == b'\n').rev() {
            if !line.ends_with(b"\r\n") {
                break;
            }
            head -= line.len();
        }
        let lf_only = new[..head].contains(&b'\n') && !new[..head].contains(&b'\r');
        let mixed_line_ends = !own_line_ends && lf_only && head < new.len();
        if mixed_line_ends {
            new = [&new[..head], &without_cr(&new[head..])].concat();
            from = from.min(head);
        }
        if from == after.len() {
            return None;
        }
        Some(Kept::Fixed(Fix { from, bytes: new.split_off(from), replaced, two_encodings }))
    }

    /// `>>` 가 UTF-8 로 덧붙인 글을 파일의 인코딩으로 바꾼 것과, 문자표에 없어 `?` 가 된 글자들. UTF-8 이 아니면 `None`.
    ///
    /// `other_writer` 면 `Add-Content` 나 다른 프로그램이 문자표로 덧붙인 줄이 섞여 있을 수 있다.
    fn appended(&self, tail: &[u8], encoding: FileEncoding, to_lf: bool, other_writer: bool) -> Option<(Vec<u8>, Option<String>)> {
        if tail.contains(&0) {
            return None; // 이미 UTF-16 으로 덧붙였다
        }
        let line_ends = |text: &str| if to_lf { text.replace("\r\n", "\n") } else { text.to_string() };
        let whole = std::str::from_utf8(tail).ok();
        match encoding {
            FileEncoding::Utf8 | FileEncoding::Utf8Bom => Some((line_ends(whole?).into_bytes(), None)),
            FileEncoding::Utf16LeBom | FileEncoding::Utf16BeBom => {
                let bytes = encode_file_with_meta(&line_ends(whole?), encoding, LineEnding::Mixed).ok()?;
                Some((bytes[2..].to_vec(), None))
            }
            FileEncoding::AnsiCodePage => {
                // 문자표로 쓴 `표` · `첫` · `침` 같은 한글 200여 자는 우연히 2바이트 UTF-8 로도 읽힌다. 문자표로 썼을 수 있는
                // 다른 토막이 있으면, 3바이트 글자가 없는 그런 줄은 명령에 적힌 글로 가리고, 그래도 모르면 그대로 둔다.
                let legacy = |line: &[u8]| other_writer && !line.is_ascii() && fits_code_page(line) && !said_in_utf8(line, &self.said);
                let utf8 = |line: &[u8]| {
                    line.iter().any(|b| *b >= 0xE0) && std::str::from_utf8(line).is_ok() || whole.is_some() && !legacy(line)
                };
                let mut text = String::new();
                let mut bytes = Vec::with_capacity(tail.len());
                for line in tail.split_inclusive(|b| *b == b'\n') {
                    let line = if to_lf { without_cr(line) } else { line.to_vec() };
                    match std::str::from_utf8(&line).ok().filter(|_| utf8(&line)) {
                        Some(line) => {
                            text.push_str(line);
                            bytes.extend(encode_code_page(line).ok()?.0);
                        }
                        None => bytes.extend(line),
                    }
                }
                Some((bytes, encode_code_page(&text).ok()?.1))
            }
        }
    }

    /// UTF-16 글에 UTF-8 글이 바로 이어졌을 때 그 경계. `ascii_end` 는 UTF-16 로 쓴 마지막 ASCII 글자의 뒤다.
    /// ASCII 두 바이트는 UTF-16 한 글자(`…` · 한자)일 수도 있어, 덧붙인 글이 ASCII 로 시작하면 그 자리가 분명할 때만 답한다.
    fn joined_to_utf16(&self, bytes: &[u8], ascii_end: usize) -> Option<usize> {
        let last = bytes.utf8_chunks().last().filter(|chunk| chunk.invalid().is_empty())?.valid();
        let (wide, _) = last.char_indices().find(|(_, c)| *c >= '\u{800}')?;
        let before = &last[..wide];
        let ascii = before.len() - before.trim_end_matches(|c: char| c.is_ascii()).len();
        let at = bytes.len() - last.len() + wide - ascii;
        let unsure = ascii > 0 && at > ascii_end || before.chars().next_back().is_some_and(|c| !c.is_ascii() && self.said.contains(c));
        let at = at.max(ascii_end);
        (at % 2 == 0 && !unsure).then_some(at)
    }

}

/// UTF-8 로 읽은 글자는 모두 명령에 적혀 있고(`said`) 문자표로 읽은 글자는 아닌가 — `'5 × 3' >> a.txt` 가 쓴 줄이다.
fn said_in_utf8(line: &[u8], said: &str) -> bool {
    let all_said = |text: &str| !text.is_ascii() && text.chars().all(|c| c.is_ascii() || said.contains(c));
    std::str::from_utf8(line).is_ok_and(all_said) && !all_said(&crate::tools::decode_acp_bytes(line).0)
}

fn fits_code_page(bytes: &[u8]) -> bool {
    !crate::tools::decode_acp_bytes(bytes).1
}

/// 한 줄에서 문자표로 쓴 앞부분이 끝나는 자리 — 줄 끝 없이 끝난 글에 덧붙이면 뒷부분이 UTF-8 이다. ASCII 는 어느 쪽으로
/// 보아도 같다. `표` · `침` 같은 한글과 `·` · `°` 같은 기호는 문자표로도 2바이트 UTF-8 로도 읽힌다(드물게 `二대강` 같은 줄도
/// UTF-8 이다): 명령에 적힌 글로 가리고, 경계 앞의 것이 어느 쪽인지 모르면 `Err`(그럴듯한 자리).
fn code_page_end(line: &[u8], said: &str) -> Result<usize, usize> {
    const TRIES: usize = 8;
    let clear = |text: &str| text.chars().all(|c| c.is_ascii() || said.contains(c));
    if let Ok(text) = std::str::from_utf8(line) {
        let Some(wide) = text.find(|c| c >= '\u{800}') else {
            return Ok(if said_in_utf8(line, said) { 0 } else { line.len() });
        };
        let sure = clear(text) || clear(&text[..wide]) && !(fits_code_page(line) && reads_as_korean(line));
        return if sure { Ok(0) } else { Err(0) };
    }
    let last = line.utf8_chunks().last().filter(|chunk| chunk.invalid().is_empty()).map_or("", |chunk| chunk.valid());
    let (start, fits) = (line.len() - last.len(), fits_code_page(line));
    let starts = last.char_indices().filter(|(at, c)| if *c >= '\u{800}' { !fits } else { said_in_utf8(&last.as_bytes()[*at..*at + c.len_utf8()], said) });
    match starts.map(|(at, _)| at).take(TRIES).find(|at| start + at > 0 && fits_code_page(&line[..start + at])) {
        Some(at) if clear(&last[..at]) => Ok(start + at),
        Some(at) => Err(start + at),
        None => Ok(line.len()),
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Evidence {
    None,
    /// 문자표 글일 수 있지만 글자가 깨진 UTF-8 과 가려지지 않는다 — 바꾸지 않고 알리기만 한다.
    Some,
    Sure,
}

/// 줄마다 나눈 (문자표, UTF-8) 의 앞부분이 정말 문자표로 쓴 글인가. 글자가 깨진 UTF-8 이면 아니다: 그 조각은 대부분 UTF-8 로
/// 읽히고, 줄 맨 앞에서 깨졌으면 한 글자뿐이거나 이어지는 바이트(0x80–0xBF)만 남으며, 문자표로 읽으면 한자와 드문 한글이 섞인다.
fn code_page_evidence(parts: &[(&[u8], &[u8])]) -> Evidence {
    let code_page: Vec<u8> = parts.iter().flat_map(|(head, _)| head.iter().copied()).collect();
    let whole_line = parts.iter().any(|(head, tail)| !head.is_ascii() && tail.is_empty());
    let several = code_page.iter().filter(|b| !b.is_ascii()).count() >= 4;
    let (good, broken) = crate::tools::utf8_evidence(&code_page);
    let korean = (whole_line || several) && (crate::tools::code_page_number() != 949 || reads_as_korean(&code_page));
    // UTF-8 로 읽어 성한 한글이나 가운뎃점이 나오면 깨진 UTF-8 이기 쉽다 — 한 글자가 깨져 생기는 조각은 셋까지다. 문자표로 쓴
    // 한글이 UTF-8 로도 읽히면(`답변` · `체크`) 그 밖의 드문 글자가 나온다.
    let hangul = code_page.utf8_chunks().any(|chunk| chunk.valid().chars().any(|c| c == '·' || ('가'..='힣').contains(&c)));
    let tie = || broken == good && !hangul && !code_page_pairs(&code_page).any(|pair| matches!(pair, [0xA1..=0xAC, _]));
    let clear = broken > good && (!hangul || broken > 3);
    match fits_code_page(&code_page) {
        true if korean && (clear || tie()) && code_page.iter().any(|b| *b >= 0xC0) => Evidence::Sure,
        true if several && clear || korean && !hangul => Evidence::Some,
        _ => Evidence::None,
    }
}

/// 문자표(CP949)로 읽은 2바이트 글자들.
fn code_page_pairs(code_page: &[u8]) -> impl Iterator<Item = [u8; 2]> + '_ {
    let mut at = 0;
    std::iter::from_fn(move || {
        at += code_page[at..].iter().take_while(|b| b.is_ascii()).count();
        let lead = *code_page.get(at)?;
        at += 2;
        Some([lead, code_page.get(at - 1).copied().unwrap_or(0)])
    })
}

/// CP949 로 쓴 글은 거의 모두 KS X 1001 의 한글(앞 바이트 0xB0–0xC8, 뒤 바이트 0xA1–0xFE)과 기호(앞 바이트 0xA1–0xAC)다.
/// UTF-8 한글을 CP949 로 잘못 읽으면 한자와 그 밖의 한글이 절반을 넘는다.
fn reads_as_korean(code_page: &[u8]) -> bool {
    let (mut hangul, mut others) = (0usize, 0usize);
    for pair in code_page_pairs(code_page) {
        match pair {
            [0xB0..=0xC8, 0xA1..=0xFE] => hangul += 1,
            [0xA1..=0xAC, 0xA1..=0xFE] => {}
            _ => others += 1,
        }
    }
    hangul > 0 && hangul >= others * 2
}

/// 한 파일에 UTF-8 과 다른 인코딩(문자표 · UTF-16)의 글이 섞여 있는가. 알리는 데만 쓴다 — 확실하지 않아도 그렇다고 답한다.
pub(crate) fn has_two_encodings(bytes: &[u8]) -> bool {
    if bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF]) {
        return bytes.windows(2).any(|two| two == b"\r\n"); // UTF-16 의 줄 끝에는 사이에 NUL 이 있다
    }
    if bytes.contains(&0) || std::str::from_utf8(bytes).is_ok() {
        return false;
    }
    let lines = bytes.split_inclusive(|b| *b == b'\n');
    let mut parts: Vec<(&[u8], &[u8])> = lines.map(|line| line.split_at(code_page_end(line, "").unwrap_or_else(|at| at))).collect();
    let two = parts.iter().any(|(_, tail)| !tail.is_ascii());
    parts.retain(|(head, _)| fits_code_page(head)); // 글자 하나가 깨진 줄은 빼고 본다
    two && code_page_evidence(&parts) != Evidence::None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bom(text: &str) -> Vec<u8> {
        [UTF8_BOM, text.as_bytes()].concat()
    }

    fn utf16(text: &str) -> Vec<u8> {
        [vec![0xFF, 0xFE], text.encode_utf16().flat_map(u16::to_le_bytes).collect()].concat()
    }

    fn found(command: &str) -> Vec<Target> {
        let cwd = std::path::absolute(if cfg!(windows) { r"C:\work" } else { "/work" }).unwrap();
        let mut targets = written_files(&statements(Lexer::read(command).0), &cwd);
        for target in &mut targets {
            let shown = target.path.strip_prefix(&cwd).unwrap_or(&target.path).to_string_lossy().replace('\\', "/");
            target.path = shown.into();
        }
        targets
    }

    fn names(command: &str) -> Vec<String> {
        found(command).iter().map(|t| t.path.to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn redirect_targets_are_read_the_way_powershell_reads_them() {
        for (command, expected) in [
            ("'x' > a.txt", "a.txt"),
            ("'x'>>a.txt", "a.txt"),
            ("1..3>a.txt", "a.txt"),
            ("npm test 2>&1 > \"my logs/a.txt\"", "my logs/a.txt"),
            ("npm test 2> err.txt", "err.txt"),
            ("npm test *> all.txt", "all.txt"),
            ("(Get-Content a.txt) -replace 'x','y' | Out-File -FilePath .\\src\\a.txt -Append", "src/a.txt"),
            ("npm test | Tee-Object a.txt", "a.txt"),
            ("npm test | tee -a a.txt", "a.txt"),
            ("'x' | Out-File -Force -Width 300 a.txt", "a.txt"),
            ("cd src; 'x' > a.txt", "src/a.txt"),
            ("pushd src; dir; popd; 'x' > a.txt", "a.txt"),
            ("Set-Location -Path src\\deep\ncd ..\n'x' > a.txt", "src/a.txt"),
            ("if (Test-Path b) { 'x' > 'it''s.txt' }", "it's.txt"),
            ("Write-Output \"a $(Get-Content \"b > c\") d\" > a.txt", "a.txt"),
            ("@'\n'z' > no.txt\n'@ > a.txt", "a.txt"),
            ("'x' > a.txt # > no.txt", "a.txt"),
        ] {
            assert_eq!(names(command), [expected], "{command}");
        }
        for command in [
            "git log --format=%h->%s",
            "npm test 2>&1",
            "'x' > $null",
            "'x' > NUL",
            "'x' > $out",
            "'x' > \"$dir\\a.txt\"",
            "'x' > ~/a.txt",
            "'x' > \\\\server\\share\\a.txt",
            "cd $dir; 'x' > a.txt",
            "cmd /c \"echo x > a.txt\"",
            "git --% log > a.txt",
            "Write-Output 'a > b.txt'",
            "npm test | Tee-Object -Variable out",
            "'x' | Out-File a.txt -Encoding default",
        ] {
            assert_eq!(names(command), Vec::<String>::new(), "{command}");
        }
        for command in ["'x' | Out-File a.txt -enc utf8", "'x' | Out-File a.txt utf8 -Append"] {
            assert!(found(command)[0].encoding_given, "{command}");
        }
        assert!(found("'x' > a.txt; git add -A; git commit -m x")[0].git_follows);
        assert!(!found("git add -A; git commit -m x; 'x' > a.txt; git status")[0].git_follows);
        assert_eq!(names("'x' > a.txt; 'y' > sub/a.txt; 'z' >> ./a.txt"), ["a.txt", "sub/a.txt"]);
        // `r 은 큰따옴표 안에서만 줄 끝이다.
        assert!(Lexer::read("\"a`r`n\" > a.txt").1 && Lexer::read("\"$(\"a`r`n\")\" > a.txt").1);
        assert!(!Lexer::read("'Use `run.sh`' > a.txt").1);
        // 깊은 중첩 · 닫히지 않은 따옴표에 멈추거나 죽지 않는다.
        for text in ["\"$(".repeat(20_000).as_str(), "'x' > \"a", "`", "@'", "@\"\n", "${a", "&", "$x.y("] {
            names(text);
        }
    }

    /// 통째로 바뀐 파일은 같은 명령의 다른 프로그램이 다시 썼을 수 없을 때만 고친다.
    /// `$f='a.txt'; … >> $f` — 값이 하나로 정해진 변수만 그 파일로 본다.
    #[test]
    fn a_file_named_by_a_variable_is_found_only_if_its_value_is_certain() {
        for (command, expected) in [
            ("$f='k.txt'; '감 1' >> $f", vec!["k.txt"]),
            ("$F = \"k.txt\"\n'감 1' | Out-File $f -Append", vec!["k.txt"]),
            ("$d='logs'; 'x' >> \"$d\\a.txt\"; 'x' >> $d/b.txt; 'x' >> \"${d}/c.txt\"", vec!["logs/a.txt", "logs/b.txt", "logs/c.txt"]),
            ("$f='k.txt'; 'x' >> k.txt; 'y' >> $f", vec!["k.txt"]),
            ("$f='a.txt'; if ($x) { $f='b.txt' }; 'x' >> $f", vec![]),
            ("$f='a'; $f+='.txt'; 'x' >> $f", vec![]),
            ("$f='a.txt'; foreach ($f in 'b.txt','c.txt') { 'x' >> $f }", vec![]),
            ("$f = 'a' + $n; 'x' >> $f", vec![]),
            ("$f = \"$n.txt\"; 'x' >> $f", vec![]),
            ("$f = Get-Item a.txt; 'x' >> $f", vec![]),
            ("$f='a.txt'; 'x' >> $f.bak; 'x' >> $env:f; 'x' >> '$f'", vec!["$f"]),
        ] {
            assert_eq!(names(command), expected, "{command}");
        }
        assert!(!found("$f='a.txt'; python fix.py $f; 'x' > $f")[0].certain);
        assert!(found("$f='a.txt'; 'x' > $f; (Get-FileHash $f).Hash")[0].hash_follows);
        assert!(found("$f='a.txt'; $t = Get-Content $f; $t > $f")[0].certain);
    }

    #[test]
    fn a_file_another_program_may_have_converted_is_left_alone() {
        for command in [
            "'x' > a.txt",
            "npm test > a.txt",
            "python make.py; 'x' > a.txt",
            "$n = 1; $n > a.txt; $t = Get-Content a.txt; \"a.txt has $t\"",
            "'x' > a.txt; Get-Content a.txt | Select-String x | ForEach-Object { $_.Line.Trim() }; Add-Content a.txt 'y'",
            "'x' > a.txt; git add a.txt; git -C . commit -m 'python fix.py a.txt'",
            "'x' > a.txt; 'y' | Set-Content b.txt -Encoding utf8",
            "if (Test-Path b) { 'x' > a.txt } else { Write-Host 'none' }",
            // BOM 이 깨뜨리는 형식에 일부러 BOM 을 붙이는 프로그램은 없다.
            "'{}' > a.json; npm run build",
            "'x' > a.txt; $t = [regex]::Replace($s, 'a', 'b').Trim(); \"$($t.Length) $(Get-Date)\"",
            "'x' > a.txt; [string]$t = Get-Content a.txt; $a, $b = $t.Split('='); $env:MODE='x=1'; return $a",
            "'x' > a.txt; $x='python fix.py'; $h['a'] = 1; $n=1; $n += 2; $y = \"$n\"",
            "'x' > a.txt; foreach ($line in Get-Content a.txt) { \"$line=1\" }",
            "'x' > a.txt; $list=@('a','b'); $n=@($t).Count; $h = @{ Name = 'x'; n=1 }; if(!$ok) { $h.Name }",
            "'x' > a.txt; 'lines: ' + $t.Count.ToString() + ' ok'; foreach ($l in $t) { $l.Trim() + '!' }",
            "'x' > a.txt; $t | Select-Object Name, @{Name='Size';Expression={$_.Length}}; [pscustomobject]@{ a = 1 }",
            "'x' > a.txt; switch ($n) { 1 { 'one' } default { 'many' } }",
        ] {
            assert!(found(command)[0].certain, "{command}");
        }
        for command in [
            "'x' > a.txt; python fix.py a.txt",
            "'x' > a.txt; python all.py",
            "'x' > a.txt; & 'python' fix.py",
            "'x' > a.txt; & { python fix.py }",
            "'x' > a.txt; .\\conv.ps1",
            "'x' > a.txt; . .\\conv.ps1",
            "'x' > a.txt; Convert-All",
            "'x' > a.txt; Copy-Item new\\* . -Force",
            "'x' > a.txt; git checkout other",
            "'x' > a.txt; [IO.File]::WriteAllText('a.txt', $t, [Text.Encoding]::UTF8)",
            "'x' > a.txt; $doc.Save($path)",
            "'x' > a.txt; Set-Content a.txt 'y' -Encoding utf8",
            "'x' > a.txt; (gc $f) | Out-File $f utf8",
            "'x' > a.txt; $o=python fix.py a.txt",
            "'x' > a.txt; $o= python fix.py a.txt",
            "'x' > a.txt; $h['o']=python fix.py a.txt",
            "'x' > a.txt; $h[\"k=1\"] = python fix.py a.txt",
            "'x' > a.txt; $h = @{ r = python fix.py a.txt }",
            "'x' > a.txt; $h = @{ r=python fix.py a.txt }",
            "'x' > a.txt; $list = @(python fix.py a.txt)",
            "'x' > a.txt; 'n: ' + (python fix.py a.txt)",
            "'x' > a.txt; Set-Content @options",
            "'x' > a.txt; [string]$o = python fix.py a.txt",
            "'x' > a.txt; $a,$b = python fix.py a.txt",
            "'x' > a.txt; return python fix.py a.txt",
            "'x' > a.txt; foreach ($l in python fix.py a.txt) { $l }",
            "'x' > a.txt; \"result: $(python fix.py a.txt)\"",
            "'x' > a.txt; \"$('a' + \"$(python fix.py a.txt)\")\"",
            "'x' > a.txt; @\"\nresult: $(python fix.py a.txt)\n\"@",
            "'x' > a.txt; [IO.File]::Replace('b.txt', 'a.txt', $null)",
            "'x' > a.txt; (gc a.txt) | Set-Content *.txt -Encoding utf8",
            "'x' > a.txt; sort.exe a.txt /o a.txt",
            "'x' > a.txt; git diff --output=a.txt",
            "python conv.py a.txt; 'x' > a.txt",
            "[IO.File]::WriteAllText(\"$pwd\\a.txt\", $t, [Text.Encoding]::UTF8); 'x' > a.txt",
            "'{}' | Out-File a.json -Encoding ascii; npm run format",
        ] {
            assert!(!found(command)[0].certain, "{command}");
        }
    }

    fn target(before: Option<&[u8]>) -> Target {
        Target { before: before.map(<[u8]>::to_vec), certain: true, ..Target::default() }
    }

    /// 고친 뒤 파일 전체의 내용. 고치지 않으면 `None`.
    fn fixed(target: &Target, name: &str, after: &[u8]) -> Option<Vec<u8>> {
        match target.kept_format(name, after, false) {
            Kept::Fixed(fix) => Some([&after[..fix.from], &fix.bytes].concat()),
            _ => None,
        }
    }

    #[test]
    fn a_rewritten_or_extended_file_keeps_its_text_format() {
        let kept = |before: &[u8], after: Vec<u8>| fixed(&target(Some(before)), "data.csv", &after);
        // 다시 쓰기
        assert_eq!(kept("가\n나\n".as_bytes(), bom("다\r\n라\r\n")), Some("다\n라\n".into()));
        assert_eq!(kept("가\r\n".as_bytes(), bom("다\r\n")), Some("다\r\n".into()));
        assert_eq!(kept(&utf16("가\r\n"), bom("다\r\n")), Some(utf16("다\r\n")));
        assert_eq!(kept(&bom("가\n"), bom("다\r\n")), Some(bom("다\n")));
        // 덧붙이기
        assert_eq!(kept("가\n".as_bytes(), "가\n다\r\n".into()), Some("가\n다\n".into()));
        assert_eq!(kept(&utf16("가\r\n"), [utf16("가\r\n"), "다\r\n".into()].concat()), Some(utf16("가\r\n다\r\n")));
        // 그대로 두는 것: 바뀌지 않은 파일, 이미 맞는 형식, 다른 프로그램이 쓴 파일, 이진 파일, UTF-16 으로 덧붙인 글
        assert_eq!(kept(b"a\n", b"a\n".to_vec()), None);
        assert_eq!(kept(&bom("가\r\n"), bom("다\r\n")), None);
        assert_eq!(kept("가\n".as_bytes(), "다\r\n".into()), None);
        assert_eq!(kept(b"a\n\0", bom("x\r\n")), None);
        assert_eq!(kept(b"a\n", vec![0xEF, 0xBB, 0xBF, 0, 1, 13, 10]), None);
        assert_eq!(kept(&utf16("a\r\n"), utf16("a\r\nb\r\n")), None);
        // 명령이 줄 끝을 정했으면 줄 끝은, 인코딩을 정했으면 인코딩은 그대로 둔다.
        let line_ends = target(Some(b"a\n")).kept_format("a", &bom("b\r\n"), true);
        assert_eq!(line_ends, Kept::Fixed(Fix { bytes: b"b\r\n".to_vec(), ..Fix::default() }));
        let given = Target { encoding_given: true, ..target(Some(b"a\n")) };
        assert_eq!(fixed(&given, "a", &bom("b\r\n")), Some(bom("b\n")));
        assert_eq!(fixed(&given, "a", &utf16("b\r\n")), Some(utf16("b\n")));
        // 다른 프로그램이 다시 썼을 수 있으면 덧붙인 뒷부분만 고친다.
        let unsure = Target { certain: false, ..target(Some(b"a\n")) };
        assert_eq!(unsure.kept_format("a", &bom("b\r\n"), false), Kept::Unsure);
        assert_eq!(unsure.kept_format("a", b"b\n", false), Kept::Same);
        assert_eq!(fixed(&unsure, "a", b"a\nb\r\n"), Some(b"a\nb\n".to_vec()));
        // 새 파일은 BOM 이 깨뜨리는 형식에서만 BOM 을 뺀다.
        for empty in [None, Some(&b""[..])] {
            assert_eq!(fixed(&target(empty), "new.json", &bom("{}\r\n")), Some(b"{}\r\n".to_vec()));
            assert_eq!(fixed(&target(empty), "new.csv", &bom("a\r\n")), None);
        }
        assert_eq!(fixed(&Target { encoding_given: true, ..target(None) }, "new.json", &bom("{}\r\n")), None);
        // 같은 명령이 파일을 다시 쓴 뒤에 `>>` 로 덧붙였다.
        let twice = |before: &[u8], after: &[u8], alone| fixed(&Target { appends: true, alone, ..target(Some(before)) }, "a.txt", after);
        for alone in [true, false] {
            assert_eq!(twice(b"a\n", "가\n나\r\n다\r\n".as_bytes(), alone), Some("가\n나\n다\n".into()));
            assert_eq!(twice(b"a\r\n", "가\r\n나\r\n".as_bytes(), alone), None);
            let mixed = [utf16("가\r\nb\r\n"), "나\r\n".into()].concat();
            assert_eq!(twice(&utf16("가\r\n"), &mixed, alone), Some(utf16("가\r\nb\r\n나\r\n")));
            assert_eq!(twice(&utf16("가\r\n"), &utf16("나\r\n다\r\n"), alone), None);
            // 줄 끝 없이 끝난 글(`계` 의 두 바이트는 UTF-8 로도 읽힌다)에 이어졌다. 어디서 이어졌는지 모르면 그대로 둔다.
            let joined = |tail: &str| [utf16("가\r\n한계"), format!("{tail}\r\n").into()].concat();
            assert_eq!(twice(&utf16("가\r\n"), &joined("나 1"), alone), Some(utf16("가\r\n한계나 1\r\n")));
            for unsure in ["1", "- 나", "x나", "& 나"] {
                assert_eq!(twice(&utf16("가\r\n"), &joined(unsure), alone), None, "{unsure}");
            }
            for (head, tail) in [("가\r\n끝 1", "- 나"), ("가\r\n계", "나"), ("가\r\n", "- 나"), ("가\r\n", "1")] {
                let after = [utf16(head), format!("{tail}\r\n").into()].concat();
                assert_eq!(twice(&utf16("나\r\n"), &after, alone), Some(utf16(&format!("{head}{tail}\r\n"))), "{head}{tail}");
            }
            assert!(has_two_encodings(&joined("1")) && !has_two_encodings(&utf16("가\r\n한계\r\n")));
        }
        // 다른 프로그램이 CRLF 로 바꾼 파일은 그대로 둔다. 셸이 쓴 것뿐이면 예전 줄 끝으로 맞춘다.
        assert_eq!(twice(b"a\n", b"x\r\ny\r\n", false), None);
        assert_eq!(twice(b"a\n", b"x\r\ny\r\n", true), Some(b"x\ny\n".to_vec()));
        // 베껴 온 새 파일에 덧붙였다.
        assert_eq!(fixed(&Target { appends: true, ..target(None) }, "a.txt", b"x\ny\r\n"), Some(b"x\ny\n".to_vec()));
        assert_eq!(fixed(&target(None), "a.txt", b"x\ny\r\n"), None);
        let own = Target { appends: true, ..target(None) }.kept_format("a.txt", b"x\ny\r\n", true);
        assert_eq!(own, Kept::Same);
        // `[Environment]::NewLine` 은 `>>` 가 붙인 줄 끝을 정한 것이 아니다. 통째로 바꾼 것은 그대로 둔다.
        let os = Target { os_line_end: true, appends: true, ..target(Some(b"a\n")) };
        assert!(matches!(os.kept_format("a.txt", b"a\nb\r\n", true), Kept::Fixed(fix) if fix.bytes == b"b\n"));
        assert!(matches!(os.kept_format("a.txt", b"x\ny\r\n", true), Kept::Fixed(fix) if fix.bytes == b"y\n"));
        let os = Target { appends: false, ..os };
        assert_eq!(os.kept_format("a.txt", &bom("a\r\nb\r\n"), true), Kept::Fixed(Fix { bytes: b"a\r\nb\r\n".to_vec(), ..Fix::default() }));
    }

    /// 시스템 코드 페이지로 저장한 `text`. 그 코드 페이지가 UTF-8 이면 `None`.
    #[cfg(windows)]
    fn code_page(text: &str) -> Option<Vec<u8>> {
        let bytes = encode_file_with_meta(text, FileEncoding::AnsiCodePage, LineEnding::Mixed).ok()?;
        std::str::from_utf8(&bytes).is_err().then_some(bytes)
    }

    #[cfg(windows)]
    #[test]
    fn a_code_page_file_never_gets_a_second_encoding() {
        let Some(before) = code_page("이름\r\n") else { return };
        let file = target(Some(&before));
        let append = |tail: &[u8]| match file.kept_format("a.csv", &[&before, tail].concat(), false) {
            Kept::Fixed(fix) => (fix.bytes, fix.replaced),
            other => panic!("{other:?}"),
        };
        assert_eq!(append("나이\r\n".as_bytes()), (code_page("나이\r\n").unwrap(), None));
        // 없는 글자는 `?` 로 쓰고 알린다 — 덧붙인 나머지 글은 잃지 않는다.
        let (bytes, replaced) = append("é 나이\r\n".as_bytes());
        assert_eq!(bytes, code_page("? 나이\r\n").unwrap());
        assert!(replaced.is_some_and(|chars| chars.contains("U+00E9")));
        // `Add-Content` 가 문자표로 쓴 줄은 두고 UTF-8 줄만 바꾼다. `천` 은 2바이트 UTF-8 로도 읽힌다.
        let mixed = [&code_page("천\r\n책 이름\r\n").unwrap(), "나이\r\n".as_bytes()].concat();
        assert_eq!(append(&mixed).0, code_page("천\r\n책 이름\r\n나이\r\n").unwrap());
        // 글 전체가 우연히 UTF-8 로도 읽힐 때: 문자표로 썼을 수 있는 다른 토막이 있으면 `표` 를 지킨다.
        let ansi = |text: &str| encode_code_page(text).unwrap().0;
        let both = [&ansi("표 1\r\n천\r\n"), "1,2\r\né 나이\r\n".as_bytes()].concat();
        let shared = Target { other_writer: true, ..target(Some(&before)) };
        match shared.kept_format("a.csv", &[&before[..], &both].concat(), false) {
            Kept::Fixed(fix) => assert_eq!(fix.bytes, ansi("표 1\r\n천\r\n1,2\r\n? 나이\r\n")),
            other => panic!("{other:?}"),
        }
        // `침` 은 문자표에도 있는 글자(ħ)로 읽힌다.
        for only in ["침 5\r\n-----\r\n", "1 째\r\nend\r\n"] {
            assert_eq!(shared.kept_format("a.csv", &[&before[..], &ansi(only)].concat(), false), Kept::Same, "{only}");
        }
        let only = ansi("첫 표\r\n");
        assert_eq!(shared.kept_format("a.csv", &[&before[..], &only].concat(), false), Kept::Same);
        assert_eq!(append("é\r\n".as_bytes()).0, b"?\r\n");
        for (command, other_writer) in [
            ("Add-Content a.csv '표 1'; python s.py >> a.csv", true),
            ("python w.py a.csv; 'end' >> a.csv", true),
            ("$f = 'a.csv'; Add-Content $f '표 1'; 'end' >> a.csv", true),
            ("Get-Item a.* | Add-Content -Value '표 1'; 'end' >> a.csv", true),
            ("'é' >> a.csv; Get-Content a.csv", false),
            ("'천' >> A.csv; 'end' >> a.csv", false),
        ] {
            let found = found(command);
            assert_eq!((found.len(), found[0].other_writer), (1, other_writer), "{command}");
        }
        // `… | Set-Content a.csv; '나이' >> a.csv` · `Copy-Item a.csv b.csv; '나이' >> b.csv`
        for before in [Some(&before[..]), None] {
            let twice = Target { appends: true, ..target(before) };
            let after = [&ansi("성명 첫 표\r\n"), "나이 é\r\n".as_bytes(), &ansi("주소\r\n")].concat();
            assert_eq!(fixed(&twice, "a.csv", &after), Some(ansi("성명 첫 표\r\n나이 ?\r\n주소\r\n")));
            assert_eq!(fixed(&twice, "a.csv", &ansi("성명\r\n")), None);
            let after = [&ansi("성명\n"), "abc\r\n나이\r\n".as_bytes()].concat();
            assert_eq!(fixed(&twice, "a.csv", &after), Some(ansi("성명\nabc\n나이\n")));
            // 문자표도 UTF-8 도 아닌 파일은 건드리지 않는다.
            assert_eq!(fixed(&twice, "a.csv", &[&[0xFF, 0xFF, 0xFF, b'\r', b'\n'][..], "나이\r\n".as_bytes()].concat()), None);
        }
        // 앞의 글이 줄 끝 없이 끝나 덧붙인 글이 같은 줄에 이어졌다.
        for (head, tail) in [("성명\r\n첫 표 값", "더 1"), ("가격", "거나 말거나"), ("주소: ", "감 é"), ("가격: ", "100×3")] {
            let twice = Target { appends: true, said: "×".into(), ..target(None) };
            let after = [&ansi(head), tail.as_bytes(), b"\r\n"].concat();
            assert!(has_two_encodings(&after) || tail.contains('×'), "{head}{tail}");
            assert_eq!(fixed(&twice, "a.csv", &after), Some(ansi(&format!("{head}{tail}\r\n"))));
        }
        for (one, two) in [(ansi("성명 첫 표\r\n침 1\r\n"), false), ([&ansi("성명\r\n"), "나이\r\n".as_bytes()].concat(), true)] {
            assert_eq!(has_two_encodings(&one), two);
        }
        // 어디까지가 문자표인지 알 수 없으면 두고 알린다.
        let twice = Target { appends: true, ..target(None) };
        assert_eq!(twice.kept_format("a.csv", &[&ansi("이름\r\n표 첫"), "감 사과\r\n".as_bytes()].concat(), false), Kept::Unsure);
        // 덧붙인 글이 `·` · `°` 로 시작하면 그 바이트는 한글로도 읽힌다(`가격쨌 항목`).
        for tail in ["· 항목 하나\r\n", "°C 이하\r\n"] {
            let after = [&ansi("이름\r\n가격"), tail.as_bytes()].concat();
            assert_eq!(twice.kept_format("a.csv", &after, false), Kept::Unsure, "{tail}");
            assert!(has_two_encodings(&[&ansi("가격"), tail.as_bytes()].concat()), "{tail}");
        }
        // 성한 UTF-8 파일에 다른 프로그램이 문자표로 덧붙였다 — 원래 글을 문자표로 바꾸지 않는다.
        let memo = "# 메모\n".as_bytes();
        let after = [memo, &ansi("주소 목록 정리 완료\r\n"), "나이 é\r\n".as_bytes()].concat();
        let shared = Target { appends: true, other_writer: true, ..target(Some(memo)) };
        assert_eq!(fixed(&shared, "a.txt", &after), None);
        assert!(has_two_encodings(&after));
        // 선이 많거나 한 토막은 UTF-8 로도 읽히는(`답변`) 짧은 글도 문자표 글이다.
        for head in ["┌──┬──┐\r\n│ 메뉴 │\r\n└──┴──┘\r\n", "@echo off\r\nrem ────────\r\necho 시작\r\n", "답변 100\r\n"] {
            let after = [&ansi(head), "나이\r\n".as_bytes()].concat();
            assert_eq!(fixed(&twice, "a.bat", &after), Some(ansi(&format!("{head}나이\r\n"))), "{head}");
        }
        // 한자가 많은 문자표 글 · 글자 하나가 깨진 문자표 글 · UTF-8 로도 읽히는 토막이 더 많은 짧은 글은 바꾸지 않지만, 섞였다고는 알린다.
        let broken = [&ansi("성명 주소\r\n값 "), &[0xFF][..], b"\r\n"].concat();
        let short = ["체크,답변\r\n", "# 회의록 첫\r\n", "금액\r\n체크\r\n", "x = 1\r\n# 값\r\n"].map(ansi);
        for head in [ansi("大韓民國 政府 文書\r\n"), broken].into_iter().chain(short) {
            let after = [&head[..], "나이\r\n".as_bytes()].concat();
            assert_eq!(fixed(&twice, "a.txt", &after), None);
            assert!(has_two_encodings(&after));
        }
        // CP949 로 쓴 `二대강` 은 UTF-8 `죴밭` 이기도 하다.
        let after = [&ansi("사업 이름\r\n二대강\r\n"), "나이\r\n".as_bytes()].concat();
        assert_eq!(twice.kept_format("a.csv", &after, false), Kept::Unsure);
        // 바이트 하나가 빠지거나 바뀐 UTF-8 파일은 문자표 파일이 아니다 — 덧붙였다고 전체를 바꾸면 안 된다.
        for memo in [
            "# 메모\n- 첫째 할 일: 회의록 정리\n- 둘째: 기구 보고서 (금요일)\n",
            "값\n",
            "회의 é 요약",
            "가 나 다\r\n\r\n표\r\n",
            "# 배 1\n설명 문장이 여기 있습니다\n",
            "보고서\n· 항목 하나\n",
            "# 문의\n",
            "사과\n이름\n",
            "/* 체크 */\nlet x = 1;\n",
            "· 방 다음 차\n",
        ] {
            for at in (0..memo.len()).filter(|at| !memo.as_bytes()[*at].is_ascii()) {
                for byte in [None, Some(b'?'), Some(0xB0), Some(0xB4), Some(0xC8)] {
                    let damaged = [&memo.as_bytes()[..at], byte.as_slice(), &memo.as_bytes()[at + 1..]].concat();
                    let after = [&damaged, "- 추가 항목\r\n".as_bytes()].concat();
                    let kept = fixed(&twice, "memo.md", &after).unwrap_or_else(|| after.clone());
                    assert!(kept.starts_with(&damaged), "{memo:?} {at} {byte:?}: {:?}", String::from_utf8_lossy(&kept));
                    assert_ne!(twice.kept_format("memo.md", &after, false), Kept::Unsure, "{memo:?} {at} {byte:?}");
                    // 명령 앞뒤를 견주어 알린다 — 전부터 섞여 보이던 파일은 이 명령 탓이 아니다.
                    assert!(has_two_encodings(&damaged) || !has_two_encodings(&after), "{memo:?} {at} {byte:?}");
                }
            }
        }
        // 3바이트 글자가 없는 줄은 명령에 적힌 글로 가린다.
        let rewritten = [&ansi("성명\r\n"), "5 × 3 ± 1\r\n".as_bytes()].concat();
        let twice = Target { appends: true, ..target(None) };
        assert_eq!(fixed(&Target { said: "성명×±".into(), ..twice.clone() }, "a.csv", &rewritten), Some(ansi("성명\r\n5 × 3 ± 1\r\n")));
        assert_eq!(fixed(&twice, "a.csv", &rewritten), None);
        assert_eq!(fixed(&Target { said: "표나이".into(), ..twice }, "a.csv", &ansi("성명\r\n표 1\r\n")), None);
        let ascii = Target { appends: true, alone: true, ..target(Some(&before)) };
        assert_eq!(fixed(&ascii, "a.csv", "abc\r\n나이\r\n".as_bytes()), code_page("abc\r\n나이\r\n"));
        assert_eq!(fixed(&file, "a.csv", &bom("나이\r\n")), code_page("나이\r\n"));
        assert!(matches!(file.kept_format("a.csv", &bom("é\r\n"), false), Kept::OtherEncoding(_)));
    }

    #[test]
    fn a_file_is_only_changed_in_place_and_only_if_nobody_else_wrote_to_it() {
        let dir = std::env::temp_dir().join(format!("cc-shell-text-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let (path, link) = (dir.join("a.log"), dir.join("link.log"));
        std::fs::write(&path, b"a\nb\r\n").unwrap();
        std::fs::hard_link(&path, &link).unwrap();
        let fix = Fix { from: 2, bytes: b"b\n".to_vec(), ..Fix::default() };
        assert!(!rewrite(&path, b"a\n", &fix), "다른 프로그램이 덧붙인 줄이 있다");
        assert!(rewrite(&path, b"a\nb\r\n", &fix));
        assert_eq!((std::fs::read(&path).unwrap(), std::fs::read(&link).unwrap()), (b"a\nb\n".to_vec(), b"a\nb\n".to_vec()));
        #[cfg(windows)]
        {
            let writer = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
            assert!(!rewrite(&path, b"a\nb\n", &fix), "쓰는 중인 파일");
            drop(writer);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 형식을 되돌리면 어긋나는 것(해시 · 시각)을 같은 명령이 쓰면 그대로 두고 알린다. 확실하지 않을 때도 알린다.
    #[cfg(windows)]
    #[test]
    fn a_file_left_in_another_format_is_announced() {
        let dir = std::env::temp_dir().join(format!("cc-shell-text-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        for (command, after, hashed) in [
            ("'v2' >> a.md; (Get-FileHash a.md).Hash | Set-Content a.sha256", b"v1\nv2\r\n".to_vec(), true),
            ("'v2' >> a.md; (Get-Item a.md).LastWriteTime = '2020-01-01'", b"v1\nv2\r\n".to_vec(), true),
            ("'v2' > a.md; Copy-Item a.md b.md", bom("v2\r\n"), false),
        ] {
            std::fs::write(dir.join("a.md"), b"v1\n").unwrap();
            let formats = FileFormats::watch(command, &dir);
            std::fs::write(dir.join("a.md"), &after).unwrap();
            let notices = formats.keep();
            assert_eq!(std::fs::read(dir.join("a.md")).unwrap(), after, "{command}");
            assert!(notices.len() == 1 && notices[0].contains("hash") == hashed, "{command}: {notices:?}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 시각을 보거나 다른 파일의 해시를 구하는 것으로는 고치기를 그만두지 않는다.
    #[test]
    fn only_a_hash_of_this_file_or_a_time_that_is_set_counts() {
        for command in [
            "Get-FileHash a.md",
            "$h = (Get-FileHash .\\a.md -Algorithm SHA256).Hash",
            "Get-ChildItem *.md | Get-FileHash -Algorithm MD5",
            "Get-FileHash $f",
            "certutil -hashfile a.md SHA256",
            "git hash-object a.md",
            "(Get-Item a.md).LastWriteTime = '2020-01-01'",
            "$f.LastWriteTimeUtc=$t",
            "Set-ItemProperty a.md -Name LastWriteTime -Value $t",
            "touch -r b.md a.md",
        ] {
            assert!(hash_or_time_used(command, "a.md"), "{command}");
        }
        for command in [
            "Get-ChildItem | Sort-Object LastWriteTime -Descending | Select-Object -First 1 Name",
            "Get-Item a.md | Select-Object Name,Length,LastWriteTime",
            "(Get-Item a.md).LastWriteTime",
            "Get-ChildItem | Where-Object { $_.LastWriteTime -gt (Get-Date).AddDays(-1) }",
            "(Get-FileHash sig.py).Hash.Length",
            "certutil -hashfile other.bin SHA256",
            "Write-Host 'LastWriteTime = now'",
        ] {
            assert!(!hash_or_time_used(command, "a.md"), "{command}");
        }
    }

    /// 실제 셸: 되돌리는 기준은 **그 명령 직전**이고, 다른 프로그램이 쓴 파일은 건드리지 않는다.
    #[cfg(windows)]
    #[test]
    fn shell_redirects_keep_the_format_of_existing_files() {
        let dir = std::env::temp_dir().join(format!("cc-shell-text-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let read = |name: &str| std::fs::read(dir.join(name)).unwrap();
        let run = |command: &str| crate::tools::run_bash_with_cancel(command, &dir, std::time::Duration::from_secs(120), None, None).0;
        for name in ["lf.txt", "sub/lf.txt", "raw.txt", "both.txt", "git.txt", ".env"] {
            std::fs::write(dir.join(name), "가\n나\n").unwrap();
        }
        let out = run(concat!(
            "'다' > lf.txt; '라' >> lf.txt; Get-Content lf.txt | Out-Null\n",
            "cd sub; '다' | Out-File lf.txt; cd ..\n",
            "'{}' > new.json; 'x' > new.csv",
        ));
        assert!(out.ok, "{}", out.result);
        assert_eq!(read("lf.txt"), "다\n라\n".as_bytes());
        assert_eq!(read("sub/lf.txt"), "다\n".as_bytes());
        assert_eq!((read("new.json"), read("new.csv")), (b"{}\r\n".to_vec(), bom("x\r\n")));
        let out = run(concat!(
            "'{}' > both.txt; python -c \"open('both.txt','wb').write(b'\\xef\\xbb\\xbfz\\r\\n')\"\n",
            "cmd /c \"echo raw> raw.txt\"\n",
            "cmd /c \"exit 0\"",
        ));
        assert!(out.ok, "{}", out.result);
        assert_eq!(read("raw.txt"), b"raw\r\n");
        // git 에 넣은 파일은 고치지 않고 알린다(고치면 커밋과 어긋난다). 넣지 않은 파일은 고친다.
        std::fs::write(dir.join(".gitignore"), ".env\n").unwrap();
        let out = run("git init -q; 'A=1' > .env; '다' > git.txt; git add -A 2>$null; exit 0");
        assert_eq!((read(".env"), read("git.txt")), (b"A=1\n".to_vec(), bom("다\r\n")));
        let warning = out.result["warning"].as_str().unwrap_or_default();
        assert!(warning.contains("git.txt") && !warning.contains(".env"), "{}", out.result);
        // 한 명령이 같은 파일을 두 가지 방법으로 쓴다.
        std::fs::write(dir.join("lf.txt"), "가\n나\n").unwrap();
        let out = run("(Get-Content lf.txt) -replace '나','다' | Set-Content lf.txt; '라' >> lf.txt; Copy-Item lf.txt copy.txt; '마' >> copy.txt");
        assert!(out.ok, "{}", out.result);
        assert_eq!((read("lf.txt"), read("copy.txt")), ("가\n다\n라\n".into(), "가\n다\n라\n마\n".into()));
        if let Some(before) = code_page("이름\r\n감\r\n") {
            std::fs::write(dir.join("twice.txt"), &before).unwrap();
            let out = run("(Get-Content twice.txt) -replace '이름','성명' | Set-Content twice.txt; '주소' >> twice.txt; 1..2 | ForEach-Object { \"줄 $_\" | Out-File twice.txt -Append }; Copy-Item twice.txt copy2.txt; '끝' >> copy2.txt");
            assert!(out.ok, "{}", out.result);
            assert_eq!(read("twice.txt"), code_page("성명\r\n감\r\n주소\r\n줄 1\r\n줄 2\r\n").unwrap());
            assert_eq!(read("copy2.txt"), code_page("성명\r\n감\r\n주소\r\n줄 1\r\n줄 2\r\n끝\r\n").unwrap());
        }
        // 문자표에 없는 글자가 있어도 덧붙인 글은 남고 명령은 성공이다.
        if let Some(before) = code_page("이름\r\n") {
            std::fs::write(dir.join("ansi.csv"), &before).unwrap();
            let out = run("('나이 ' + [char]0xe9) >> ansi.csv");
            assert_eq!(read("ansi.csv"), code_page("이름\r\n나이 ?\r\n").unwrap());
            assert!(out.ok && out.result["warning"].as_str().is_some_and(|n| n.contains("U+00E9")), "{}", out.result);
        }
        let _ = std::process::Command::new("cmd").args(["/c", "attrib -r /s /d"]).current_dir(&dir).status();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn what_the_same_command_stored_in_git_is_left_alone() {
        let (after, kept) = (b"a\nb\r\n".as_slice(), b"a\nb\n".as_slice());
        assert_eq!(InGit::of(after, after, kept), InGit::AsWritten);
        assert_eq!(InGit::of(b"a\nb\n", after, kept), InGit::LineEndsConverted);
        assert_eq!(InGit::of(b"\xef\xbb\xbfb\n", b"\xef\xbb\xbfb\r\n", b"b\n"), InGit::AsWritten);
        assert_eq!(InGit::of(b"a\n", after, kept), InGit::Other);
    }
}
