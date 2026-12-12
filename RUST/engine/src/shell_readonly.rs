//! qwen-code 비교조사(2026-12-05, plan/01 §3.1) — bash/shell 명령이 읽기 전용인지 보수적으로
//! (fail-closed) 판별한다. "병렬 실행해도 안전한가"(plan/01, 도구 동시성 분류용)와
//! "undo 스냅샷이 필요 없는가"(plan/02 §3 A.1, bash 전후 워크스페이스 스캔 스킵용) 양쪽에서
//! 같은 판별기를 재사용한다 — 중복 로직을 두면 한쪽만 고치고 다른 쪽을 잊는 사고가 난다.
//!
//! 판정 기준이 애매하면 항상 `false`(= 쓰기 가능하다고 간주)로 떨어진다 — 이 함수가 잘못
//! "읽기 전용"이라고 답하면 데이터가 날아갈 수 있고, 잘못 "쓰기 가능"이라고 답하면 그냥
//! 최적화 기회(병렬 실행/스냅샷 스킵) 하나를 놓치는 것뿐이다.

/// 따옴표로 감싼 리터럴 안의 구문 문자(`> < ( ) { } | ; & $` 와 개행)를 `_` 로 바꾸고 따옴표 자체는 걷어낸다
/// (plan2 P2-21) — `rg 'fn foo()' src/`·`git log --format='%h %s'` 가 변이 명령으로 오판되지 않게 하되,
/// 따옴표를 걷어내므로 `find . '-delete'` 같은 따옴표 친 플래그는 플래그 검사에 그대로 걸린다.
/// 판별이 애매하면 `None`(= 쓰기 가능으로 간주): 닫히지 않은 따옴표, 따옴표 앞 백슬래시, 큰따옴표 안의
/// `$(`·`${`·백틱, 닫는 큰따옴표 직전의 백슬래시(POSIX 와 PowerShell 의 이스케이프 규칙이 달라 같은 문자열이 다르게
/// 읽힌다). 큰따옴표 안의 그 밖의 백슬래시(`"C:\a b\f.txt"`)는 두 셸이 같게 읽으므로 허용한다.
fn mask_quoted_literals(cmd: &str) -> Option<String> {
    let mut out = String::with_capacity(cmd.len());
    let mut chars = cmd.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\'' | '"' => {
                loop {
                    let Some(n) = chars.next() else { return None };
                    if n == c {
                        // 닫는 큰따옴표 바로 앞의 백슬래시: POSIX 는 이스케이프, PowerShell 은 일반 문자라 해석이 갈린다.
                        if c == '"' && out.ends_with('\\') {
                            return None;
                        }
                        break;
                    }
                    if c == '"' && (n == '`' || (n == '$' && matches!(chars.peek(), Some('(' | '{')))) {
                        return None;
                    }
                    out.push(if "<>(){}|;&$\n\r".contains(n) { '_' } else { n });
                }
            }
            '\\' if matches!(chars.peek(), Some('\'' | '"')) => return None,
            _ => out.push(c),
        }
    }
    Some(out)
}

/// 리다이렉션/명령치환/서브셸처럼 명령 문자열만 봐서는 안전을 보장할 수 없는 구문이 있는가.
fn has_unsafe_syntax(cmd: &str) -> bool {
    // 작은따옴표로 감싼 리터럴 안의 특수문자는(예: `grep '>' file.txt`) 오탐을 부르지만,
    // fail-closed 원칙상 "혹시 모르니 쓰기 가능으로 본다"가 더 안전한 쪽이라 괜찮다.
    cmd.contains('>')
        || cmd.contains('<')
        || cmd.contains('`')
        || cmd.contains("$(")
        || cmd.contains('(')
        || cmd.contains('{')
        || cmd.contains('}')
        || cmd.contains('\r')
}

/// `|`, `&&`, `||`, `;`, 개행으로 명령을 세그먼트로 나눈다(각 세그먼트를 독립적으로 검사).
fn split_segments(cmd: &str) -> Vec<&str> {
    let mut segs = Vec::new();
    let mut start = 0usize;
    let bytes = cmd.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        // 바이트로만 비교한다 — `&cmd[i..i + 2]` 는 한글 같은 여러 바이트 글자 중간에서 패닉한다(BUG-001).
        if matches!(bytes.get(i..i + 2), Some(b"&&") | Some(b"||")) {
            segs.push(&cmd[start..i]);
            i += 2;
            start = i;
            continue;
        }
        match bytes[i] {
            b'|' | b';' | b'\n' => {
                segs.push(&cmd[start..i]);
                i += 1;
                start = i;
            }
            _ => i += 1,
        }
    }
    segs.push(&cmd[start..]);
    segs
}

/// `-o`, `-no`, `-ofile` 처럼 짧은 플래그 묶음(`--` 아님)에 `o` 가 들어 있는가.
fn has_short_o(token: &str) -> bool {
    token.starts_with('-') && !token.starts_with("--") && token.contains('o')
}

/// 세그먼트 1개(명령어 + 인자) 안에서 쓰기/변이 의도가 있는 플래그를 차단한다.
fn has_mutating_flag(tokens: &[&str]) -> bool {
    const MUTATING_FLAGS: &[&str] = &[
        "-i", "--in-place", "-exec", "-delete", "--delete", "--fix", "-w", "--write",
        "--force", "-f", "--hard", "--prune",
    ];
    tokens
        .iter()
        .skip(1)
        .any(|t| MUTATING_FLAGS.contains(t))
}

/// 세그먼트 하나가 허용 목록의 읽기 전용 명령인지 판별한다.
fn is_segment_readonly(seg: &str) -> bool {
    // SEC-H08: `&&` 로 분할된 뒤에도 남은 단일 `&` 는 백그라운드 실행/호출 연산자이므로 즉시 차단.
    if seg.contains('&') {
        return false;
    }
    let tokens: Vec<&str> = seg.split_whitespace().collect();
    let Some(cmd) = tokens.first().copied() else {
        return false;
    };
    // UNC 경로(`\\server\share`)는 읽기만 해도 원격 서버로 인증 정보가 나간다.
    if tokens.iter().skip(1).any(|t| t.starts_with("\\\\")) {
        return false;
    }
    // 경로가 섞인 호출(`./rg`, `/usr/bin/cat`)은 마지막 구성요소만 본다.
    let base = cmd.rsplit(['/', '\\']).next().unwrap_or(cmd);
    let base_lower = base.to_ascii_lowercase();
    match base_lower.as_str() {
        "ls" | "dir" | "pwd" | "cat" | "head" | "tail" | "wc" | "which" | "where" | "type"
        | "echo" | "printenv" | "basename" | "dirname" | "stat" | "file" | "whoami" | "hostname" => true,
        // `env <cmd>` 는 임의 명령 실행기 — 인자 없이 환경 출력만 허용.
        "env" => tokens.len() == 1,
        // `rg --pre CMD` 는 파일마다, `--hostname-bin CMD` 는 호스트 이름을 알아내려고 임의 명령을 실행한다.
        "rg" => {
            !has_mutating_flag(&tokens)
                && !tokens.iter().any(|t| matches!(*t, "--pre" | "--hostname-bin") || t.starts_with("--pre=") || t.starts_with("--hostname-bin="))
        }
        "grep" | "findstr" => !has_mutating_flag(&tokens),
        // plan2 P2-21: 파이프에서 흔한 읽기 전용 필터·조회 명령. 출력 파일을 받는 형태는 거른다.
        "cut" | "tr" | "diff" | "jq" | "du" => true,
        // `--compress-program=PROG` 는 임시 파일을 압축하려고 임의 프로그램을 실행한다.
        // `-o 파일` 은 `-no 파일`·`-ro 파일` 처럼 다른 짧은 플래그와 붙여 쓸 수 있다 — `o` 가 든 짧은 플래그 묶음은 모두 거절한다.
        "sort" => !tokens.iter().skip(1).any(|t| has_short_o(t) || t.starts_with("--output") || t.starts_with("--compress-program")),
        "tree" => !tokens.iter().skip(1).any(|t| has_short_o(t)),
        // `uniq [입력 [출력]]` — 위치 인자가 둘이면 두 번째가 출력 파일이다.
        "uniq" => tokens.iter().skip(1).filter(|t| !t.starts_with('-')).count() <= 1,
        // PowerShell 읽기 전용 cmdlet(별칭 포함). 스크립트 블록·호출 연산자·치환은 위에서 이미 걸러진다.
        "get-childitem" | "gci" | "get-content" | "gc" | "select-string" | "sls" | "select-object" | "select"
        | "measure-object" | "measure" | "test-path" | "get-location" | "gl" | "sort-object" | "format-table"
        | "ft" | "format-list" | "fl" | "get-item" | "get-itemproperty" | "where-object" | "where" => true,
        "find" => !tokens.iter().any(|t| {
            matches!(
                *t,
                "-delete" | "-exec" | "-execdir" | "-ok" | "-okdir" | "-fprintf" | "-fprint" | "-fprint0" | "-fls"
            )
        }),
        "git" => {
            let sub = tokens.get(1).copied().unwrap_or("");
            let has_write_git_opt = tokens.iter().skip(1).any(|t| {
                *t == "-c"
                    || *t == "--ext-diff"
                    || t.starts_with("--output")
                    || *t == "-o"
            });
            matches!(
                sub,
                "status" | "diff" | "log" | "show" | "branch" | "rev-parse" | "describe" | "remote" | "config" | "blame"
                    | "ls-files" | "ls-tree" | "rev-list" | "merge-base" | "tag" | "stash"
            )
                && !has_mutating_flag(&tokens)
                && !has_write_git_opt
                // `git branch` 는 `--list` 만 허용하고 변이 플래그(`-m`/`-M`/`-c`/`-C`/`-d`/`-D`) 차단.
                && (sub != "branch"
                    || (tokens.iter().any(|t| *t == "--list")
                        && !tokens.iter().any(|t| matches!(*t, "-m" | "-M" | "-c" | "-C" | "-d" | "-D"))))
                // `git remote` 는 add/remove/set-url 등 변이 하위 명령 차단.
                && (sub != "remote"
                    || tokens.get(2).copied().map(|a| matches!(a, "-v" | "--verbose" | "show")).unwrap_or(true))
                // `git config`은 값 설정도 하므로 `--get`/`--list`가 있을 때만 읽기 전용.
                // `git tag` 는 `-l/--list` 만, `git stash` 는 `list` 만(그 외는 태그·스태시를 만든다).
                && (sub != "tag" || (tokens.iter().any(|t| matches!(*t, "-l" | "--list")) && !tokens.iter().any(|t| matches!(*t, "-d" | "-a" | "-s" | "-m" | "-u"))))
                && (sub != "stash" || tokens.get(2).copied() == Some("list"))
                && (sub != "config" || tokens.iter().any(|t| matches!(*t, "--get" | "--list" | "--get-all")))
        }
        // `cargo check` 는 build.rs/proc-macro 를 실행하고 target/ 을 변경하므로 읽기 전용에서 제외.
        "cargo" => matches!(tokens.get(1).copied(), Some("--version") | Some("version"))
            && !has_mutating_flag(&tokens),
        "node" | "python" | "python3" | "go" | "rustc" | "npm" | "pnpm" | "yarn" => {
            matches!(
                tokens.get(1).copied(),
                Some("--version") | Some("-v") | Some("version")
            ) || (base_lower == "npm" && tokens.get(1).copied() == Some("ls"))
                || (base_lower == "go" && tokens.get(1).copied() == Some("version"))
        }
        _ => false,
    }
}

/// `cmd`가 전부 읽기 전용 명령(들)로만 구성돼 있는지 보수적으로 판정한다.
pub fn is_shell_command_readonly(cmd: &str) -> bool {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return false;
    }
    let Some(masked) = mask_quoted_literals(trimmed) else {
        return false;
    };
    let trimmed = masked.as_str();
    if has_unsafe_syntax(trimmed) {
        return false;
    }
    split_segments(trimmed)
        .iter()
        .all(|seg| is_segment_readonly(seg.trim()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_and_whitespace_are_not_readonly() {
        assert!(!is_shell_command_readonly(""));
        assert!(!is_shell_command_readonly("   "));
    }

    #[test]
    fn plain_read_commands_are_readonly() {
        assert!(is_shell_command_readonly("ls -la"));
        assert!(is_shell_command_readonly("cat foo.txt"));
        assert!(is_shell_command_readonly("pwd"));
        assert!(is_shell_command_readonly("git status"));
        assert!(is_shell_command_readonly("git diff"));
        assert!(is_shell_command_readonly("git status && git diff"));
        assert!(is_shell_command_readonly("git log | head -20"));
        assert!(!is_shell_command_readonly("cargo check"));
        assert!(is_shell_command_readonly("cargo --version"));
        assert!(is_shell_command_readonly("git branch --list"));
        assert!(!is_shell_command_readonly("ls & rm -rf foo"));
        assert!(!is_shell_command_readonly("env rm -rf ."));
        assert!(!is_shell_command_readonly("find . -execdir rm {} +"));
        assert!(!is_shell_command_readonly("git diff --output=leak.txt"));
        assert!(!is_shell_command_readonly("git remote add evil https://example.com"));
    }

    #[test]
    fn redirection_and_subshells_are_never_readonly() {
        assert!(!is_shell_command_readonly("git status > out.txt"));
        assert!(!is_shell_command_readonly("cat a | rm b"));
        assert!(!is_shell_command_readonly("echo $(rm -rf /)"));
        assert!(!is_shell_command_readonly("echo `whoami`"));
        assert!(!is_shell_command_readonly("(cd /tmp && rm -rf *)"));
    }

    #[test]
    fn mutating_flags_and_commands_are_rejected() {
        assert!(!is_shell_command_readonly("sed -i 's/a/b/' f.txt"));
        assert!(!is_shell_command_readonly("find . -delete"));
        assert!(!is_shell_command_readonly("find . -name '*.tmp' -exec rm {} \\;"));
        assert!(!is_shell_command_readonly("rm -rf node_modules"));
        assert!(!is_shell_command_readonly("git branch")); // --list 없으면 새 브랜치 생성 가능
        assert!(!is_shell_command_readonly("git config user.name bob"));
        assert!(is_shell_command_readonly("git config --get user.name"));
    }

    #[test]
    fn quoted_literals_do_not_trip_the_syntax_guard() {
        assert!(is_shell_command_readonly("rg 'fn foo()' src/"));
        assert!(is_shell_command_readonly("git log --format='%h (%s)' -n 5"));
        assert!(is_shell_command_readonly("Select-String \"a > b\" notes.txt"));
        assert!(is_shell_command_readonly("grep \"a|b;c\" f.txt | wc -l"));
        // 따옴표 밖의 구문은 여전히 막는다.
        assert!(!is_shell_command_readonly("rg 'x' > out.txt"));
        assert!(!is_shell_command_readonly("echo 'a' ; rm b"));
        // 따옴표를 친 위험 플래그도 걸린다.
        assert!(!is_shell_command_readonly("find . '-delete'"));
        assert!(!is_shell_command_readonly("rg --pre 'sh' x"));
        assert!(!is_shell_command_readonly("rg x --hostname-bin=foo"));
        assert!(!is_shell_command_readonly("rg x --hostname-bin foo"));
        assert!(!is_shell_command_readonly("sort --compress-program=sh f.txt"));
        // 짧은 플래그를 붙여 쓴 출력 파일 지정(`-no`)도 막는다 — 실제 GNU sort 는 이것으로 파일을 만든다.
        for cmd in ["sort -no out.txt in.txt", "sort -ro out in", "sort -oout.txt in", "sort -uo out in", "tree -ao out.txt"] {
            assert!(!is_shell_command_readonly(cmd), "{cmd}");
        }
        assert!(is_shell_command_readonly("sort -nr in.txt"));
        assert!(is_shell_command_readonly("sort -t, -k2,2n in.txt"));
        assert!(is_shell_command_readonly("tree -a src"));
        assert!(is_shell_command_readonly("rg x src"));
        assert!(is_shell_command_readonly("sort -n f.txt"));
        // 판별이 애매하면 거절한다.
        assert!(!is_shell_command_readonly("echo 'unterminated"));
        assert!(!is_shell_command_readonly("echo \"$(rm -rf x)\""));
        assert!(!is_shell_command_readonly("echo \"`rm x`\""));
        assert!(!is_shell_command_readonly("echo \"a\\\" ; rm x ; echo \" "));
        assert!(!is_shell_command_readonly("echo \\'a ; rm x ; echo b\\'"));
    }

    #[test]
    fn backslashes_in_double_quotes_only_matter_before_the_closing_quote() {
        // 윈도우 경로는 큰따옴표 안에서 흔하다 — 따옴표 직전이 아니면 두 셸이 같게 읽는다.
        assert!(is_shell_command_readonly("Get-Content \"C:\\a b\\f.txt\""));
        assert!(is_shell_command_readonly("Get-ChildItem \"src\\sub\" | Select-Object -First 3"));
        // 닫는 따옴표 앞의 백슬래시(개수와 무관)는 POSIX 는 이스케이프, PowerShell 은 문자라 갈린다.
        assert!(!is_shell_command_readonly("Get-Content \"C:\\a\\\""));
        assert!(!is_shell_command_readonly("echo \"a\\\\\" ; rm x ; echo \""));
        assert!(!is_shell_command_readonly("echo \"a\\\\\\\" ; rm x ; echo \""));
        // 백슬래시 뒤 `$(` 는 PowerShell 에서 그대로 실행된다.
        assert!(!is_shell_command_readonly("echo \"\\$(rm x)\""));
        // UNC 는 따옴표 안에서도 거절한다.
        assert!(!is_shell_command_readonly("Get-Content \"\\\\host\\share\\f.txt\""));
    }

    #[test]
    fn powershell_and_extra_posix_readers() {
        assert!(is_shell_command_readonly("Get-ChildItem -Recurse RUST | Select-Object -First 10"));
        assert!(is_shell_command_readonly("Get-Content a.txt | Measure-Object -Line"));
        assert!(is_shell_command_readonly("gci . | Where-Object Name -like '*.rs' | Sort-Object Length"));
        assert!(!is_shell_command_readonly("Get-Content a | Set-Content b"));
        assert!(!is_shell_command_readonly("Get-Content a | Out-File b"));
        assert!(!is_shell_command_readonly("Get-ChildItem | Where-Object { rm $_ }"));
        assert!(!is_shell_command_readonly("Get-Content \\\\host\\share\\f.txt"));
        assert!(is_shell_command_readonly("git ls-files | sort | uniq -c"));
        assert!(!is_shell_command_readonly("sort -o out.txt in.txt"));
        assert!(!is_shell_command_readonly("uniq in.txt out.txt"));
        assert!(is_shell_command_readonly("git blame src/main.rs"));
        assert!(is_shell_command_readonly("git stash list"));
        assert!(!is_shell_command_readonly("git stash"));
        assert!(is_shell_command_readonly("git tag --list"));
        assert!(!is_shell_command_readonly("git tag v1"));
        assert!(!is_shell_command_readonly("git tag -d v1 -l"));
    }

    #[test]
    fn mixed_chain_is_readonly_only_if_every_segment_is() {
        assert!(is_shell_command_readonly("ls && pwd && cat a.txt"));
        assert!(!is_shell_command_readonly("ls && echo hi >> out.txt"));
        assert!(!is_shell_command_readonly("git status; rm a.txt"));
    }
}

#[cfg(test)]
mod non_ascii_tests {
    use super::*;

    #[test]
    fn non_ascii_commands_are_classified_without_panicking() {
        for cmd in ["echo 안녕", "git commit -m \"수정\"", "python 분석.py", "echo café", "echo 🚀", "echo hi # 주석", "한", "ls 폴더 && cat 파일 || echo 끝"] {
            let _ = split_segments(cmd);
            let _ = is_shell_command_readonly(cmd);
        }
        assert_eq!(split_segments("ls 가&&cat 나||pwd"), vec!["ls 가", "cat 나", "pwd"]);
    }
}
