//! 권한 정책 — 원본 `src/engine/permissions/` 의 핵심.
//!
//! - `SensitivePath` — 민감 경로 판정(`.git/`, `.env*`, 키 파일, `.pem`/`.key`/`.p12`/`.pfx`).
//! - `CriticalActionClassifier` — bash 커맨드 위험도 분류.
//! - `NonInteractiveEnvironment` — CI/CD · 비대화형 환경 감지.
//! - `PermissionPolicy` — 도구 호출마다 allow/deny/ask 판정.

use serde_json::Value;
use std::path::{Path, PathBuf};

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

    // `.git/` — `.github/` 제외 (SEC-H07: 임의 깊이의 `.git` 세그먼트 및 `.connect-code`/`.claude`/`.mcp.json` 보호).
    if p == ".git"
        || p.starts_with(".git/")
        || p.split('/').any(|seg| seg == ".git" || seg == ".connect-code" || seg == ".claude")
        || p == ".mcp.json"
        || p.ends_with("/.mcp.json")
    {
        return true;
    }
    // `.env*` — `.env.example` · `.env.sample` 제외 (SEC-H07: 하위 디렉터리 포함 파일명 기준 검사).
    let base = p.rsplit('/').next().unwrap_or(&p);
    if base == ".env"
        || (base.starts_with(".env.")
            && !base.ends_with(".example")
            && !base.ends_with(".sample"))
    {
        return true;
    }
    // 키 파일.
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

/// 쓰기 대상 추출 — `path` · `from` · `to` · `paths` · `output` · `outputPath` · `dest` · patch 의 `+++ b/…`.
pub fn write_targets_of(input: &Value) -> Vec<String> {
    let mut out = Vec::new();
    for k in ["path", "from", "to", "output", "outputPath", "dest", "destination", "target", "targetPath"] {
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
    // patch_file — 적용기(`tools::patch_sections`)와 같은 해석으로 파일 이름을 뽑는다.
    if let Some(patch) = input.get("patch").and_then(|v| v.as_str()) {
        for section in crate::tools::patch_sections(patch) {
            if !section.target.is_empty() && section.target != "/dev/null" {
                out.push(section.target);
            }
        }
    }
    out
}

/// 사용자 폴더(데이터 루트)에 있는 상태 파일 이름 — 신뢰 규칙 · 에이전트 설정 · 훅 · 애드온 · 시크릿 · 설정 · 환경변수.
/// plan/12 로 `.connect-code/` 밖으로 나온 뒤에는 위의 `.connect-code` 세그먼트 규칙에 걸리지 않으므로 따로 지킨다(N-5).
/// 이름만으로 넓게 막지 않도록 **데이터 루트 아래** 의 이 이름들로 좁힌다.
const USER_STATE_FILES: &[&str] =
    &["trust.json", "exec-trust.json", "agents_config.json", "hooks.json", "claude-addons.json", "secrets.json", "config.json", ".env"];

fn is_user_state_file(real: &Path, opts: SensitivePathOptions) -> bool {
    let Some(name) = real.file_name().map(|n| n.to_string_lossy().into_owned()) else { return false };
    let name = if opts.case_insensitive { name.to_lowercase() } else { name };
    if !USER_STATE_FILES.contains(&name.as_str()) {
        return false;
    }
    let root = crate::workspace_guard::canonical_or_real(&crate::session::data_root());
    if opts.case_insensitive {
        real.to_string_lossy().to_lowercase().starts_with(&root.to_string_lossy().to_lowercase())
    } else {
        real.starts_with(&root)
    }
}

/// `input` 의 쓰기 대상 중 민감한 경로가 있는지 (SEC-H07: 정규화 + cwd 상대 변환 + Windows/macOS 대소문자 무시).
pub fn is_sensitive_write_target(input: &Value, cwd: &Path) -> bool {
    let opts = SensitivePathOptions {
        case_insensitive: cfg!(any(windows, target_os = "macos")),
    };
    let canon_cwd = crate::workspace_guard::canonical_or_real(cwd);
    for target in write_targets_of(input) {
        let target = if cfg!(windows) { without_stream_names(&target) } else { target };
        let resolved = crate::tools::resolve(cwd, &target);
        let real = crate::workspace_guard::canonical_or_real(&resolved);
        let rel_path = real
            .strip_prefix(&canon_cwd)
            .or_else(|_| resolved.strip_prefix(cwd))
            .unwrap_or(&real);
        let rel = rel_path
            .to_string_lossy()
            .replace('\\', "/")
            .trim_start_matches('/')
            .to_string();
        if is_sensitive_relative_path(&rel, opts) {
            return true;
        }
        if is_user_state_file(&real, opts) {
            return true;
        }
        // 상대 경로는 적은 그대로도 확인한다. 절대 경로는 작업 폴더 자체가 `.claude` 아래일 수 있어
        // 위의 작업 폴더 기준 판정만 쓴다.
        let raw_rel = target.replace('\\', "/");
        if Path::new(&target).is_relative() && is_sensitive_relative_path(raw_rel.trim_start_matches('/'), opts) {
            return true;
        }
    }
    false
}

/// NTFS 의 `이름:스트림`(`id_rsa::$DATA`)은 `이름` 을 연다 — 판정은 스트림 표기를 뗀 경로로 한다. 드라이브 `C:` 는 남긴다.
fn without_stream_names(target: &str) -> String {
    target
        .split_inclusive(['\\', '/'])
        .enumerate()
        .map(|(i, segment)| {
            let name = segment.trim_end_matches(['\\', '/']);
            let b = name.as_bytes();
            let drive = b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && (i == 0 || b.len() == 2);
            let (keep, rest) = name.split_at(if drive { 2 } else { 0 });
            format!("{keep}{}{}", rest.split(':').next().unwrap_or(rest), &segment[name.len()..])
        })
        .collect()
}

// ---------------------------------------------------------------- 확인이 필요한 동작 (AUTO 에서도 묻는다)

/// 따옴표 `q` 안에서 `ch` 가 이스케이프 문자인가 (Y-01).
/// POSIX 셸의 작은따옴표 안에서는 역슬래시도 그냥 글자다. `echo 'x\' ; rm -rf / ; echo ''` 에서 `\'` 를 이스케이프로
/// 보면 따옴표 짝이 뒤집혀 뒤의 위험 명령이 따옴표 속 리터럴로 가려져 안전으로 분류된다.
fn is_quote_escape(q: char, ch: char, windows: bool) -> bool {
    if windows {
        q == '"' && ch == '`'
    } else {
        q == '"' && ch == '\\'
    }
}

/// 따옴표(`'...'`, `"..."`) 내부 리터럴을 공백으로 치환하되 따옴표 기호는 남긴다 (`R-10`).
fn strip_quoted_literals(command: &str) -> String {
    let mut out = String::with_capacity(command.len());
    let chars: Vec<char> = crate::shell_parse::plain(command).chars().collect();
    let mut i = 0;
    let mut quote: Option<char> = None;
    while i < chars.len() {
        let ch = chars[i];
        if let Some(q) = quote {
            // PowerShell(Windows)은 `"` 안에서 백틱, 그 밖의 셸은 `"` 안에서 역슬래시가 이스케이프다. Windows 에서
            // 역슬래시를 이스케이프로 보면 `"C:\x\"; del y` 의 뒷부분이 따옴표 안으로 가려진다.
            let escape = is_quote_escape(q, ch, cfg!(windows));
            if escape && i + 1 < chars.len() {
                out.push(' ');
                out.push(' ');
                i += 2;
                continue;
            }
            if crate::shell_parse::quote_kind(ch) == Some(q) {
                quote = None;
                out.push(q);
            } else {
                out.push(' ');
            }
        } else if let Some(kind) = crate::shell_parse::quote_kind(ch) {
            quote = Some(kind);
            out.push(kind);
        } else if !(ch == '`' && cfg!(windows)) {
            // 낱말 속 백틱(`Re`move-Item`)은 PowerShell 이 지운다 — 분석에서도 지운다.
            out.push(ch);
        }
        i += 1;
    }
    out
}

fn has_inline_code_runner(stripped_lower: &str) -> bool {
    const RUNNERS: &[&str] = &[
        "python -c", "python3 -c", "py -c", "node -e", "ruby -e", "perl -e",
        "powershell -c", "powershell -command", "pwsh -c", "pwsh -command",
        "bash -c", "sh -c", "cmd /c",
    ];
    RUNNERS.iter().any(|r| stripped_lower.contains(r))
}

/// 중첩 셸을 따라 들어가는 최대 깊이. 더 깊으면 난독화로 보고 묻는다.
const MAX_NESTING: usize = 4;

/// 파이프/세미콜론/개행 단위로 나눈 각 git 세그먼트가 작업트리 삭제/덮어쓰기 동작인지 분석한다 (`R-05` · `R-10`).
fn is_destructive_git_segment(segment: &[crate::shell_parse::Token]) -> bool {
    // 명령 자리부터, 따옴표를 벗긴 낱말로 본다 — 예약어(`do` · `then`)와 cmd 의 `if` 조건은 `command_index` 가 건너뛴다.
    let at = crate::shell_parse::command_index(segment);
    let mut tokens: Vec<&str> = segment[at..].iter().map(|t| crate::shell_parse::unwrapped(&t.text)).collect();
    // 앞의 래퍼 (`sudo`, `cmd /c`, `call`, `exec`) 건너뜀
    while let Some(&first) = tokens.first() {
        let fl = first.trim_matches(|c| matches!(c, '(' | ')' | '"' | '\'')).to_ascii_lowercase();
        if matches!(fl.as_str(), "sudo" | "cmd" | "/c" | "call" | "exec" | "command") {
            tokens.remove(0);
        } else {
            break;
        }
    }
    let Some(&cmd0) = tokens.first() else {
        return false;
    };
    let c0 = cmd0.trim_matches(|c| matches!(c, '"' | '\'' | '(')).to_ascii_lowercase();
    let base0 = c0.rsplit(['/', '\\']).next().unwrap_or(&c0);
    if base0 != "git" && base0 != "git.exe" {
        return false;
    }
    // 글로벌 git 옵션(-C <dir>, -c <k=v>, --git-dir <p>, --work-tree <p> 등) 건너뛰기
    let mut idx = 1usize;
    while idx < tokens.len() {
        let t = tokens[idx];
        let tl = t.to_ascii_lowercase();
        if matches!(tl.as_str(), "-c" | "--git-dir" | "--work-tree" | "--namespace")
            || t == "-C"
        {
            idx += 2;
            continue;
        }
        if tl.starts_with("--git-dir=")
            || tl.starts_with("--work-tree=")
            || tl.starts_with("--namespace=")
            || tl == "--no-pager"
            || tl == "-p"
            || tl == "--bare"
        {
            idx += 1;
            continue;
        }
        if t.starts_with('-') {
            idx += 1;
            continue;
        }
        break;
    }
    let Some(&sub) = tokens.get(idx) else {
        return false;
    };
    let sub_l = sub.to_ascii_lowercase();
    let args = &tokens[idx + 1..];
    match sub_l.as_str() {
        "rm" => true,
        // 색인의 내용으로 작업 파일을 덮어쓴다.
        "read-tree" => args.iter().any(|a| *a == "-u" || a.eq_ignore_ascii_case("--reset")),
        "checkout-index" => args.iter().any(|a| *a == "--force" || (a.starts_with('-') && !a.starts_with("--") && a.contains('f'))),
        "clean" => {
            let dry = args.iter().any(|a| *a == "-n" || *a == "--dry-run");
            let force = args.iter().any(|a| *a == "-f" || *a == "--force" || (a.starts_with('-') && !a.starts_with("--") && a.contains('f')));
            !dry || force
        }
        "reset" => args.iter().any(|a| {
            let al = a.to_ascii_lowercase();
            al == "--hard" || al == "--merge"
        }),
        "switch" => args.iter().any(|a| {
            let al = a.to_ascii_lowercase();
            al == "-f" || al == "--force" || al == "--discard-changes"
        }),
        "branch" => args.iter().any(|a| {
            let al = a.to_ascii_lowercase();
            al == "-d" || al == "--delete" || al == "-f" || al == "--force"
                || (a.starts_with('-') && !a.starts_with("--") && (a.contains('D') || a.contains('d') || a.contains('f')))
        }),
        // 원격 기록을 덮어쓰거나(강제 push) 원격 브랜치를 지운다 — 되돌리기 어렵다(BUG-104).
        "push" => args.iter().any(|a| {
            let al = a.to_ascii_lowercase();
            al == "-f" || al == "--force" || al == "--delete"
                || al.starts_with("--force-with-lease")
                || (a.starts_with('-') && !a.starts_with("--") && a.contains('f'))
                || a.starts_with('+')
                || a.starts_with(':')
        }),
        "restore" => {
            let staged = args.iter().any(|a| *a == "--staged" || *a == "-S");
            let worktree = args.iter().any(|a| *a == "--worktree" || *a == "-W");
            !staged || worktree
        }
        "stash" => args.iter().any(|a| {
            let al = a.to_ascii_lowercase();
            al == "drop" || al == "clear"
        }),
        "checkout" => {
            let creates_branch = args.iter().any(|a| *a == "-b" || *a == "-B" || *a == "--orphan");
            let has_force_or_dashdash = args.iter().any(|a| {
                let al = a.to_ascii_lowercase();
                al == "--" || al == "-f" || al == "--force" || *a == "."
            });
            if has_force_or_dashdash {
                return true;
            }
            if creates_branch {
                return false;
            }
            let positionals: Vec<&str> = args
                .iter()
                .copied()
                .filter(|a| !a.starts_with('-'))
                .collect();
            if positionals.len() >= 2 {
                return true;
            }
            positionals.iter().any(|p| {
                let t = p.trim_matches(|c| matches!(c, '"' | '\''));
                t == "."
                    || t.starts_with("./")
                    || t.starts_with(".\\")
                    || t.starts_with("../")
                    || t.contains('\\')
                    || t.contains('.')
            })
        }
        _ => false,
    }
}

/// 삭제 호출로 보는 부분 문자열 (셸 · 인터프리터 공통).
const DELETE_CALLS: &[&str] = &[
    "rmtree", "os.remove", "os.unlink", "unlinksync", "rmsync",
    "::delete(", ".delete(", "remove-item", "clear-content", "clear-recyclebin",
];

/// 인터프리터 코드에서만 추가로 보는 삭제 호출.
const CODE_DELETE_CALLS: &[&str] = &[
    "os.rmdir", "os.removedirs", ".rmdir(", "rmdirsync", "fs.unlink", "fs.rm(",
    "unlink(", "unlink ", "file.delete", "fileutils.rm",
];

/// 명령 자리에 오면 삭제인 낱말.
const DELETE_WORDS: &[&str] = &["rm", "del", "erase", "rmdir", "rd", "ri", "unlink", "shred", "rimraf"];

/// 따옴표로 불러도(`& 'Remove-Item' x`) 삭제인 cmdlet. 따옴표 밖의 표기는 `DELETE_CALLS` 가 본다.
const DELETE_CMDLETS: &[&str] = &["remove-item", "clear-content", "clear-recyclebin"];

/// `robocopy` 에서 대상이나 원본의 파일을 지우는 스위치.
const ROBOCOPY_DELETES: &[&str] = &["/mir", "/purge", "/mov", "/move"];

/// 이 낱말이 삭제 cmdlet 인가 — 모듈을 붙인 이름(`Module\Remove-Item`)도 같다.
fn names_delete_cmdlet(token: &crate::shell_parse::Token) -> bool {
    let name = token.text.rsplit(['/', '\\']).next().unwrap_or("").to_ascii_lowercase();
    DELETE_CMDLETS.contains(&name.as_str())
}

/// `robocopy … /MIR` 처럼 복사 명령이 지우기까지 하는가. `Start-Process robocopy -ArgumentList` 도 본다.
fn mirrors_with_deletion(tokens: &[crate::shell_parse::Token], at: usize) -> bool {
    let Some(first) = tokens.get(at).and_then(crate::shell_parse::program_name) else {
        return false;
    };
    let rest = &tokens[at + 1..];
    let robocopy = match first.as_str() {
        "robocopy" => 0,
        "start-process" | "start" | "saps" => {
            match rest.iter().position(|t| crate::shell_parse::program_name(t).as_deref() == Some("robocopy")) {
                Some(found) => found,
                None => return false,
            }
        }
        _ => return false,
    };
    rest[robocopy..]
        .iter()
        .flat_map(|t| crate::shell_parse::unwrapped(&t.text).split_whitespace())
        .any(|arg| ROBOCOPY_DELETES.contains(&arg.to_ascii_lowercase().as_str()))
}

/// 프로그램 뒤의 플래그를 건너뛴 첫 낱말 자리. `takes_value` 플래그는 그 값까지, `skip` 낱말도 건너뛴다.
fn first_operand<'a>(
    rest: &'a [crate::shell_parse::Token],
    takes_value: &[&str],
    skip: &[&str],
) -> &'a [crate::shell_parse::Token] {
    let mut k = 0;
    while let Some(token) = rest.get(k) {
        let text = token.text.as_str();
        if takes_value.contains(&text) {
            k += 2;
        } else if text.starts_with('-') || skip.contains(&text) {
            k += 1;
        } else {
            break;
        }
    }
    rest.get(k..).unwrap_or(&[])
}

/// TOOL-04: 다른 명령을 거쳐 지우는가 — `find -delete` · `find -exec rm` · `xargs -0 rm` ·
/// `xargs -n 1 git branch -D` · `ForEach-Object Delete` · `npx rimraf`.
fn deletes_through(tokens: &[crate::shell_parse::Token], at: usize) -> bool {
    use crate::shell_parse::{command_index, program_name, Token};
    let deletes = |rest: &[Token]| {
        is_destructive_git_segment(rest)
            || rest.get(command_index(rest)).is_some_and(|c| {
                names_delete_cmdlet(c) || program_name(c).is_some_and(|n| DELETE_WORDS.contains(&n.as_str()))
            })
    };
    // `xargs` 는 앞붙임 낱말이라 `at` 이 그 뒤를 가리킨다 — 값이 붙는 플래그까지 건너뛰고 실행 프로그램을 본다.
    if let Some(i) = tokens.iter().take(at + 1).position(|t| program_name(t).as_deref() == Some("xargs")) {
        const VALUE_FLAGS: &[&str] = &[
            "-a", "-d", "-E", "-I", "-L", "-n", "-P", "-s", "--arg-file", "--delimiter", "--max-args",
            "--max-procs", "--max-lines", "--max-chars",
        ];
        if deletes(first_operand(&tokens[i + 1..], VALUE_FLAGS, &[])) {
            return true;
        }
    }
    let Some(command) = tokens.get(at).and_then(program_name) else {
        return false;
    };
    let rest = &tokens[at + 1..];
    let is = |t: &Token, name: &str| !t.quoted && t.text.eq_ignore_ascii_case(name);
    match command.as_str() {
        "find" => rest.iter().enumerate().any(|(k, t)| {
            // `-exec` 의 명령은 `\;` 나 `+` 까지다 — 끝 표시와 그 뒤의 낱말은 인자가 아니다.
            let inner = rest[k + 1..].split(|t| is(t, "\\") || is(t, "+")).next().unwrap_or(&[]);
            is(t, "-delete") || (["-exec", "-execdir", "-ok", "-okdir"].iter().any(|flag| is(t, flag)) && deletes(inner))
        }),
        "foreach-object" | "foreach" | "%" => {
            let member = match rest.first() {
                Some(flag) if flag.text.len() > 1 && "-membername".starts_with(&flag.text.to_ascii_lowercase()) => {
                    rest.get(1)
                }
                first => first,
            };
            member.is_some_and(|m| m.text.eq_ignore_ascii_case("delete"))
        }
        "npx" | "bunx" | "pnpx" | "npm" | "pnpm" | "yarn" | "bun" => {
            first_operand(rest, &["-p", "--package"], &["exec", "dlx", "x", "run"])
                .first()
                .and_then(program_name)
                .is_some_and(|n| n == "rimraf" || n.starts_with("rimraf@"))
        }
        _ => false,
    }
}

/// 삭제 명령인가 — `rm` · `del` · `erase` · `rmdir` · `rd` · `Remove-Item`(`ri`) · `unlink` ·
/// 위험한 `git` 작업트리 덮어쓰기/삭제 · 스크립트의 삭제 호출 (`R-05` · `R-10` · `N-02`).
/// 다른 셸·인터프리터에 문자열로 넘긴 스크립트까지 따라 들어간다.
pub fn is_delete_command(command: &str) -> bool {
    deletes_within(command, 0)
}

fn deletes_within(command: &str, depth: usize) -> bool {
    if deletes_here(command) {
        return true;
    }
    if depth >= MAX_NESTING {
        return false;
    }
    let nested = crate::shell_parse::nested(command);
    nested.scripts().any(|s| deletes_within(s, depth + 1))
        || crate::shell_parse::subexpressions(command).iter().any(|s| deletes_within(s, depth + 1))
        || nested.code.iter().any(|code| {
            let lower = code.to_lowercase();
            DELETE_CALLS.iter().chain(CODE_DELETE_CALLS).any(|c| lower.contains(c))
                || crate::shell_parse::shell_strings_in_code(code)
                    .iter()
                    .any(|s| deletes_within(s, depth + 1))
        })
}

/// 삭제가 아니라 **위험한 git 작업만**(`git push --force` · `git reset --hard` …) 때문에 삭제 명령으로 분류됐는가 —
/// 확인 카드의 사유를 "삭제 명령" 대신 정확히 쓰기 위한 것이다(48차 BUG-005).
pub fn is_destructive_git_only(command: &str) -> bool {
    let stripped = strip_quoted_literals(command).to_lowercase();
    if DELETE_CALLS.iter().any(|c| stripped.contains(c))
        || command_words(&stripped).any(|(word, at_start)| at_start && DELETE_WORDS.contains(&word))
    {
        return false;
    }
    let segments = crate::shell_parse::segments(command);
    segments.iter().any(|seg| is_destructive_git_segment(&seg.tokens))
        && !segments.iter().any(|seg| {
            let at = crate::shell_parse::command_index(&seg.tokens);
            seg.tokens.get(at).is_some_and(|c| {
                names_delete_cmdlet(c)
                    || crate::shell_parse::program_name(c).is_some_and(|n| DELETE_WORDS.contains(&n.as_str()))
            })
        })
}

/// `find` 의 묶음 `\( … \)` · 끝 표시 `\;`(`\` 만 남긴다) · 줄 잇기 · 파일 자리 `{}` — 인자인데 토크나이저가 거기서 명령을 자른다.
/// `{}` 는 낱말로 남긴다 — 없애면 `xargs -I{} docker rm {}` 의 `docker` 가 `-I` 의 값이 되어 `rm` 이 명령으로 보인다.
const FIND_PUNCTUATION: &[(&str, &str)] =
    &[("\\(", " "), ("\\)", " "), ("\\;", " \\ "), ("\\\r\n", " "), ("\\\n", " "), ("{}", "_")];

/// 이 단계의 글자만 본다 (따옴표 안 글은 제외).
fn deletes_here(command: &str) -> bool {
    // T2: 바꿔서 한 번 더 본다 — `find . -exec grep -q x {} \; -delete` 의 `-delete` 가 `find` 에 다시 붙는다.
    let joined = FIND_PUNCTUATION.iter().fold(command.to_string(), |text, (mark, plain)| text.replace(mark, plain));
    if joined != command && deletes_here(&joined) {
        return true;
    }
    let stripped = strip_quoted_literals(command).to_lowercase();
    if DELETE_CALLS.iter().any(|c| stripped.contains(c)) {
        return true;
    }
    if command_words(&stripped).any(|(word, at_start)| at_start && DELETE_WORDS.contains(&word)) {
        return true;
    }
    crate::shell_parse::segments(command).iter().any(|seg| {
        if is_destructive_git_segment(&seg.tokens) {
            return true;
        }
        // 괄호·중괄호 안의 명령 자리와 `& "del"`.
        let at = crate::shell_parse::command_index(&seg.tokens);
        let assigns = seg.tokens.get(at + 1).map(|t| t.text == "=").unwrap_or(false);
        if assigns {
            return false;
        }
        if deletes_through(&seg.tokens, at) {
            return true;
        }
        let Some(command) = seg.tokens.get(at) else {
            return false;
        };
        // `$name = 'Remove-Item'` 은 값이다 — 부르는 것(`& $name`)은 따로 검사한다.
        let value = command.quoted && at > 0 && seg.tokens[at - 1].text == "=";
        (!value && names_delete_cmdlet(command))
            ||crate::shell_parse::program_name(command).is_some_and(|name| DELETE_WORDS.contains(&name.as_str()))
            || mirrors_with_deletion(&seg.tokens, at)
    })
}

/// PowerShell `Invoke-Expression 'safe-literal'` 또는 `iex 'safe-literal'` 형태의 무해한 단일 리터럴 호출인지 판정 (`R-10`).
fn is_benign_single_quoted_iex(command: &str) -> bool {
    let trimmed = command.trim();
    let lower = trimmed.to_ascii_lowercase();
    let rest = if lower.starts_with("invoke-expression")
        && trimmed
            .get("invoke-expression".len()..)
            .and_then(|s| s.chars().next())
            .map(char::is_whitespace)
            .unwrap_or(false)
    {
        trimmed["invoke-expression".len()..].trim()
    } else if lower.starts_with("iex")
        && trimmed
            .get(3..)
            .and_then(|s| s.chars().next())
            .map(char::is_whitespace)
            .unwrap_or(false)
    {
        trimmed[3..].trim()
    } else {
        return false;
    };
    if !rest.starts_with('\'') || !rest.ends_with('\'') || rest.len() < 2 {
        return false;
    }
    let inner = &rest[1..rest.len() - 1];
    let inner_lower = inner.to_ascii_lowercase();
    if inner_lower.contains("''")
        || inner_lower.contains('$')
        || inner_lower.contains('>')
        || inner_lower.contains("iex")
        || inner_lower.contains("invoke-expression")
        || inner_lower.contains("-enc")
        || inner_lower.contains("frombase64")
        || is_delete_command(inner)
    {
        return false;
    }
    !inner_lower.split_whitespace().any(|tok| {
        tok.starts_with("..\\")
            || tok.starts_with("../")
            || tok == ".."
            || tok.starts_with("~/")
    })
}

/// 동적 난독화 / 인코딩 우회 셸 실행 패턴 탐지 (`BUG-010` · `R-10`).
fn has_dynamic_shell_obfuscation(command: &str) -> bool {
    obfuscated_within(command, 0)
}

fn obfuscated_within(command: &str, depth: usize) -> bool {
    if is_benign_single_quoted_iex(command) {
        return false;
    }
    if obfuscated_here(command) {
        return true;
    }
    if depth >= MAX_NESTING {
        return true;
    }
    let nested = crate::shell_parse::nested(command);
    nested.opaque || nested.scripts().any(|s| obfuscated_within(s, depth + 1))
}

fn obfuscated_here(command: &str) -> bool {
    let stripped_lower = strip_quoted_literals(command).to_lowercase();
    if stripped_lower.contains(" -enc ") || stripped_lower.contains(" -encodedcommand ") {
        return true;
    }
    if stripped_lower.contains("& (") || stripped_lower.contains("&(") {
        return true;
    }
    if stripped_lower.contains("iex ")
        || stripped_lower.contains("iex(")
        || stripped_lower.contains("|iex")
        || stripped_lower.contains("| iex")
        || stripped_lower.contains("invoke-expression")
    {
        return true;
    }
    if stripped_lower.contains("& $") {
        // 일반 실행(`& $py --version`)은 허용한다. 문자열 조합이 있거나, 부르는 변수를 같은 명령에서
        // 글자 그대로가 아닌 방식으로 대입했으면 의심한다. 글자 그대로의 값은 펼쳐서 따로 검사한다.
        if ["[char]", "-join", "frombase64", "+", "-replace"]
            .iter()
            .any(|m| stripped_lower.contains(m))
        {
            return true;
        }
        let assigned = crate::shell_parse::assignments(command);
        return crate::shell_parse::invoked_variables(command)
            .iter()
            .any(|name| matches!(assigned.get(name), Some(None)));
    }
    false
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
    touches_outside_within(command, cwd, 0, true)
}

fn touches_outside_within(command: &str, cwd: &Path, depth: usize, trust_env: bool) -> bool {
    if touches_outside_checked(command, cwd, trust_env) {
        return true;
    }
    let trust_env = trust_env && !rebinds_env(command);
    depth < MAX_NESTING
        && crate::shell_parse::nested(command)
            .shell
            .iter()
            .any(|s| touches_outside_within(s, cwd, depth + 1, trust_env))
}

/// `trust_env` 는 바깥 명령이 `HOME` · `USERPROFILE` 같은 변수를 바꾸지 않았다는 뜻이다 — 바꿨다면 `~` · `$HOME`
/// 이 어디를 가리키는지 알 수 없다.
fn touches_outside_checked(command: &str, cwd: &Path, trust_env: bool) -> bool {
    let lane = classify_command(command).lane;
    if lane == "safe" && !is_delete_command(command) {
        return false;
    }
    let trust_env = trust_env && !rebinds_env(command);
    // 따옴표를 지키는 토큰으로 본다 — 공백이 든 작업 폴더의 경로(`"C:\내 폴더\out"`)가 쪼개져 "밖"으로 오판되지 않게.
    // 프로그램 자리도 건너뛰지 않는다 — 괄호로 나뉜 토막(`[IO.File]::WriteAllText('../x')`)에서는 인자가 맨 앞에 온다.
    crate::shell_parse::segments(command).iter().any(|segment| {
        let program = crate::shell_parse::command_index(&segment.tokens);
        segment.tokens.iter().enumerate().any(|(i, token)| {
            // `$env:X = …` 의 왼쪽은 경로가 아니라 변수 이름이고, `& $env:ComSpec /c …` 는 cmd 를 부르는 것이다.
            let assigned = segment.tokens.get(i + 1).is_some_and(|next| next.text == "=");
            let runs_cmd = i == program && crate::shell_parse::program_name(token).as_deref() == Some("cmd");
            let names_variable = (assigned || runs_cmd) && token.text.to_ascii_lowercase().starts_with("$env:");
            !names_variable && word_writes_outside(&token.text, cwd, trust_env)
        })
    })
}

/// 낱말 하나에 작업 폴더 밖을 가리키는 경로가 있는가 — 쓰기 판정. 읽기 판정(`word_reaches_outside`)보다 엄격해서,
/// 알 수 없는 `$env:` 변수와 `/` 로 시작하는 절대 경로는 실제로 있는지 따지지 않고 밖으로 본다.
fn word_writes_outside(word: &str, cwd: &Path, trust_env: bool) -> bool {
    // 여러 줄 글은 경로가 아니다 — 파일에 쓸 내용 속의 `/dev/null` · `href="/a/b"` 를 쓰는 곳으로 보지 않는다.
    if word.contains('\n') {
        return false;
    }
    let mut word = crate::shell_parse::unwrapped(word).trim_start_matches(['<', '>']);
    if word.starts_with('-') {
        match word.split_once([':', '=']) {
            Some((_, value)) => word = crate::shell_parse::unwrapped(value),
            None => return false,
        }
    }
    let assigns = word.to_ascii_lowercase().starts_with("$env:") && word.contains('=');
    word.split([',', '=', '>', '<']).enumerate().any(|(n, piece)| {
        let piece = piece.trim();
        let t = piece.replace('\\', "/");
        let lower = t.to_ascii_lowercase();
        if matches!(lower.as_str(), "/dev/null" | "/dev/stdout" | "/dev/stderr") {
            return false;
        }
        if let Some(outside) = known_dir_outside(piece, cwd, &[], trust_env) {
            return outside;
        }
        // `$env:NAME=값` 의 NAME 은 쓰는 곳이 아니라 변수 이름이다. 그 밖의 `$env:` · `%VAR%/` 는 위치를 모른다.
        if lower.starts_with("$env:") {
            return !(assigns && n == 0);
        }
        if lower.starts_with('%') && lower.contains("%/") {
            return true;
        }
        let bytes = t.as_bytes();
        let drive = (bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'/') || drive_relative(&t);
        // `/c` · `/f` 같은 cmd 스위치는 경로가 아니다.
        let unix_abs = t.starts_with('/') && t.len() > 3 && t[1..].contains('/');
        if drive || unix_abs || t.starts_with("../") || t == ".." || t.contains("/../") {
            return !crate::workspace_guard::is_within_workspace(cwd, Path::new(piece));
        }
        false
    })
}

/// 홈 · 사용자 폴더 · 임시 폴더를 가리키는 낱말(`~/x` · `$HOME/x` · `$env:USERPROFILE\x` · `%APPDATA%\x`)이면, 실제 위치로
/// 풀어 작업 폴더(와 `allowed`) **밖인지** 돌려준다. 그런 낱말이 아니면 `None`. 풀 수 없으면(환경 변수가 없거나 같은
/// 명령이 바꾼다) 밖으로 본다 — 안전한 쪽이다.
fn known_dir_outside(piece: &str, cwd: &Path, allowed: &[PathBuf], trust_env: bool) -> Option<bool> {
    let normalized = piece.trim().replace('\\', "/");
    let lower = normalized.to_ascii_lowercase();
    // (환경 변수 이름들, 마커 길이) — 마커 뒤는 비었거나 `/` 로 시작해야 한다.
    let (vars, marker_len): (&[&str], usize) = if lower == "~" || lower.starts_with("~/") {
        (&["USERPROFILE", "HOME"], 1)
    } else if lower == "$home" || lower.starts_with("$home/") {
        (&["USERPROFILE", "HOME"], 5)
    } else if let Some(name) = lower.strip_prefix("$env:") {
        let end = name.find('/').unwrap_or(name.len());
        (known_dir_vars(&name[..end])?, 5 + end)
    } else if lower.starts_with('%') {
        let end = lower[1..].find('%')? + 1;
        (known_dir_vars(&lower[1..end])?, end + 1)
    } else {
        return None;
    };
    let rest = &normalized[marker_len..];
    if !rest.is_empty() && !rest.starts_with('/') {
        return None;
    }
    if !trust_env {
        return Some(true);
    }
    let base = vars.iter().find_map(|v| std::env::var_os(v).filter(|v| !v.is_empty()));
    let Some(base) = base else { return Some(true) };
    let full = Path::new(&base).join(rest.trim_start_matches('/'));
    let inside = crate::workspace_guard::is_within_workspace(cwd, &full)
        || allowed.iter().any(|root| crate::workspace_guard::is_within_workspace(root, &full));
    Some(!inside)
}

/// Windows 드라이브 상대 경로(`C:..\\x` · `D:secret.txt`) — 그 드라이브의 "현재 폴더" 기준이라 작업 폴더 밖을 가리킬 수 있다.
/// `.` 으로 시작하면 바로 경로로 보고, 그 밖의 `a:b` 꼴은 그 드라이브가 실제로 있을 때만 본다 — 검색어(`a:b`)를 경로로 오인하지 않게.
fn drive_relative(path: &str) -> bool {
    let bytes = path.as_bytes();
    if bytes.len() < 3 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' || bytes[2] == b'/' || bytes[2] == b'\\' {
        return false;
    }
    bytes[2] == b'.' || std::fs::metadata(format!("{}:/", bytes[0] as char)).is_ok()
}

/// 값이 폴더 경로인 환경 변수(이름은 소문자 비교) → 읽을 실제 변수 이름.
fn known_dir_vars(name: &str) -> Option<&'static [&'static str]> {
    Some(match name {
        "userprofile" | "home" => &["USERPROFILE", "HOME"],
        "appdata" => &["APPDATA"],
        "localappdata" => &["LOCALAPPDATA"],
        "temp" => &["TEMP"],
        "tmp" => &["TMP"],
        "programdata" => &["PROGRAMDATA"],
        "public" => &["PUBLIC"],
        // 값을 하나로 풀 수 없다 — 빈 목록이면 "알 수 없는 위치"로 밖이다.
        "homedrive" | "homepath" => &[],
        _ => return None,
    })
}

/// 명령이 홈 · 사용자 폴더 · 임시 폴더 변수를 바꾸는가 — 바꾸면 `~` · `$HOME` 의 뜻을 미리 알 수 없다.
/// 의심스러우면 바꾼 것으로 본다(그러면 예전처럼 밖으로 보고 묻는다).
fn rebinds_env(command: &str) -> bool {
    let lower = command.to_ascii_lowercase();
    if ["setenvironmentvariable", "setx ", "export ", "set-item", "set-variable"].iter().any(|m| lower.contains(m)) {
        return true;
    }
    // PowerShell 의 환경 변수 드라이브(`Env:\TEMP`) 를 쓰는 별칭·cmdlet(`si` · `sv` · `ni` · `sc` · `Set-Content`…)은
    // 이름이 많아 다 세지 않는다 — `$env:` 가 아닌 `env:` 가 보이면 바꿀 수 있다고 본다.
    if lower.match_indices("env:").any(|(i, _)| i == 0 || lower.as_bytes()[i - 1] != b'$') {
        return true;
    }
    const NAMES: &[&str] = &["home", "userprofile", "appdata", "localappdata", "temp", "tmp", "programdata", "public"];
    let assigned_after = |needle: &str| {
        lower.match_indices(needle).any(|(i, _)| {
            let after = lower[i + needle.len()..].trim_start();
            after.starts_with('=') && !after.starts_with("==")
        })
    };
    // `$env:HOME = …` · `$HOME = …` · `HOME=… cmd` · `set HOME=…`
    // `NAME=` 은 앞이 식별자 글자가 아닐 때만 대입이다(`my_home=1` · `http_tmp=x` 는 다른 이름).
    let bare_assign = |n: &str| {
        lower.match_indices(&format!("{n}=")).any(|(i, _)| i == 0 || !(lower.as_bytes()[i - 1].is_ascii_alphanumeric() || lower.as_bytes()[i - 1] == b'_'))
    };
    NAMES.iter().any(|n| assigned_after(&format!("$env:{n}")) || assigned_after(&format!("${n}")) || bare_assign(n))
}

/// AUTO · RUN 모드에서도 **사람에게 묻는** 동작인가 — 삭제 · 작업공간 밖 쓰기 · 동적 난독화.
/// (2026-11-16 사용자 결정: AUTO 는 유지하되 이 동작만 묻는다.) 사유를 돌려준다.
pub fn confirmation_reason(spec_permission: &str, input: &Value, cwd: &Path) -> Option<&'static str> {
    confirmation_reason_within(spec_permission, input, cwd, &[])
}

/// 확인 사유는 화면 언어를 따른다 (BUG-805).
fn pick(ko: &'static str, en: &'static str) -> &'static str {
    match crate::i18n::ui_language() {
        crate::config::Language::Ko => ko,
        _ => en,
    }
}

/// [`confirmation_reason`] 과 같되, 셸 명령이 `allowed` 폴더(첨부 · 스킬)를 읽는 것은 묻지 않는다.
pub fn confirmation_reason_within(
    spec_permission: &str,
    input: &Value,
    cwd: &Path,
    allowed: &[PathBuf],
) -> Option<&'static str> {
    match spec_permission {
        "execute" => {
            let cmd = input["command"].as_str().unwrap_or("");
            if is_delete_command(cmd) {
                if is_destructive_git_only(cmd) {
                    Some(pick("되돌리기 어려운 git 작업(강제 push · reset --hard 등)", "hard-to-undo git operation (force push, reset --hard, …)"))
                } else {
                    Some(pick("삭제 명령", "delete command"))
                }
            } else if bash_touches_outside(cmd, cwd) {
                Some(pick("작업공간 밖 경로에 쓰는 명령", "command that writes outside the workspace"))
            } else if has_dynamic_shell_obfuscation(cmd) {
                Some(pick("동적 셸 실행/난독화 의심 명령", "dynamic or obfuscated shell execution"))
            } else if shell_reads_outside(cmd, cwd, allowed) {
                Some(pick("작업공간 밖 경로를 읽는 명령", "command that reads a path outside the workspace"))
            } else {
                None
            }
        }
        // 파일을 지우는 패치도 삭제다 — AUTO 에서도 묻는다.
        "write" | "write-light" if input["patch"].as_str().is_some_and(|p| crate::tools::patch_sections(p).iter().any(|s| s.delete)) => {
            Some(pick("파일 삭제 패치", "patch that deletes a file"))
        }
        // 병합할 브랜치에 이름만으로는 알 수 없는 것이 있다(`tools::agent_merge_permission_input` 이 채운다).
        "write" | "write-light" if input["mergeRisks"].is_array() => Some(pick(
            "심볼릭 링크가 있거나 내용을 확인하지 못한 브랜치 병합",
            "merge with a symbolic link or a branch that could not be inspected",
        )),
        "write" | "write-light" => write_targets_of(input)
            .iter()
            .any(|t| !crate::workspace_guard::is_within_workspace(cwd, Path::new(t)))
            .then_some(pick("작업공간 밖 경로에 쓰기", "write outside the workspace")),
        "read" => reads_outside(input, cwd, &[])
            .then_some(pick("작업공간 밖 파일 읽기", "file read outside the workspace")),
        _ => None,
    }
}

/// 셸 명령의 인자에 작업 폴더(와 `allowed`) 밖 경로가 드러나는가.
///
/// 최선의 추정이다 — 변수나 스크립트 파일에 숨긴 경로는 보지 못한다. 실행 프로그램 자리의
/// 경로(`& "C:\\…\\tool.exe"`)는 읽는 대상이 아니므로 보지 않는다.
pub fn shell_reads_outside(command: &str, cwd: &Path, allowed: &[PathBuf]) -> bool {
    reads_outside_within(command, cwd, allowed, 0, true)
}

fn reads_outside_within(command: &str, cwd: &Path, allowed: &[PathBuf], depth: usize, trust_env: bool) -> bool {
    let trust_env = trust_env && !rebinds_env(command);
    let here = crate::shell_parse::segments(command).iter().any(|segment| {
        let program = crate::shell_parse::command_index(&segment.tokens);
        segment
            .tokens
            .iter()
            .enumerate()
            .filter(|(i, token)| *i != program && !(*i < program && crate::shell_parse::sets_variable(&token.text)))
            .any(|(_, token)| word_reaches_outside(&token.text, cwd, allowed, trust_env))
    });
    here || (depth < MAX_NESTING
        && crate::shell_parse::nested(command)
            .shell
            .iter()
            .any(|script| reads_outside_within(script, cwd, allowed, depth + 1, trust_env)))
}

/// 낱말 하나(`C:\\x` · `--file=../x` · `-Path:~/x` · `>..\\x`)에 작업 폴더 밖 경로가 있는가.
fn word_reaches_outside(word: &str, cwd: &Path, allowed: &[PathBuf], trust_env: bool) -> bool {
    if word.contains('\n') {
        return false;
    }
    let mut word = crate::shell_parse::unwrapped(word).trim_start_matches(['<', '>']);
    if word.starts_with('-') {
        match word.split_once([':', '=']) {
            Some((_, value)) => word = crate::shell_parse::unwrapped(value),
            None => return false,
        }
    }
    word.split([',', '=', '>', '<']).any(|piece| {
        let path = piece.trim().replace('\\', "/");
        let lower = path.to_ascii_lowercase();
        // 홈 · 사용자 폴더 · 임시 폴더는 실제 위치로 풀어 작업 폴더 안인지 본다. 그 밖의 `$env:X/…` · `%X%/…` 는 위치를 모른다.
        if let Some(outside) = known_dir_outside(piece, cwd, allowed, trust_env) {
            return outside;
        }
        if (lower.starts_with("$env:") && lower.contains('/')) || (lower.starts_with('%') && lower.contains("%/")) {
            return true;
        }
        let bytes = path.as_bytes();
        // 바이트 비교만 한다 — `&path[1..3]` 처럼 문자열을 바이트 범위로 자르면, 그 앞에 여러
        // 바이트짜리 문자(한글 등)가 있을 때 글자 경계를 벗어나 패닉한다(실사용 결함 — 한글이
        // 섞인 명령에서 'end byte index N is not a char boundary').
        let drive = bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && (bytes[2] == b'/' || bytes[2] == b'.');
        let drive = drive || drive_relative(&path);
        let share = path.len() > 2 && path.starts_with("//") && bytes[2].is_ascii_alphanumeric();
        // `/c` 같은 cmd 스위치와 버리는 곳은 읽는 경로가 아니다.
        // `/api/users` 같은 검색어는 경로가 아니다 — 첫 마디가 실제로 있을 때만 경로로 본다.
        let rooted = path.starts_with('/')
            && path.len() > 3
            && path[1..]
                .split_once('/')
                .is_some_and(|(first, _)| cwd.join(format!("/{first}")).exists());
        let parent = path == ".." || path.starts_with("../") || path.contains("/../");
        if !(drive || share || rooted || parent) || path == "/dev/null" {
            return false;
        }
        let full = Path::new(piece.trim());
        !crate::workspace_guard::is_within_workspace(cwd, full)
            && !allowed.iter().any(|root| {
                let full = crate::tools::resolve(cwd, piece.trim());
                crate::workspace_guard::is_within_workspace(root, &full)
            })
    })
}

/// 파일 읽기 도구가 작업 폴더와 허용 폴더(`allowed`) 밖을 읽으려 하는가 (BUG-608).
pub fn reads_outside(input: &Value, cwd: &Path, allowed: &[PathBuf]) -> bool {
    // 읽기 도구의 경로 인자(`path` · `paths`)는 쓰기 도구와 같은 이름이다.
    write_targets_of(input).iter().any(|target| {
        if target.is_empty()
            || crate::workspace_guard::is_within_workspace(cwd, Path::new(target))
        {
            return false;
        }
        // 허용 폴더와는 절대 경로로 비교한다 — 상대 경로는 허용 폴더가 아니라 작업 폴더 기준이다.
        let full = crate::tools::resolve(cwd, target);
        let full = std::path::absolute(&full).unwrap_or(full);
        !allowed
            .iter()
            .any(|root| crate::workspace_guard::is_within_workspace(root, &full))
    })
}

// ---------------------------------------------------------------- bash 분류

/// bash 분류 결과.
#[derive(Debug, Clone)]
pub struct CriticalAction {
    pub critical: bool,
    pub lane: String,
    pub reason: String,
}

fn has_unquoted_redirection(stripped: &str) -> bool {
    let b = stripped.as_bytes();
    for i in 0..b.len() {
        if b[i] == b'>' {
            // `->`, `=>` 는 리다이렉션이 아님
            if i > 0 && (b[i - 1] == b'-' || b[i - 1] == b'=') {
                continue;
            }
            // `>&2` / `>&1` 같은 파일 디스크립터 복제는 무시
            if b.get(i + 1) == Some(&b'&') {
                continue;
            }
            return true;
        }
    }
    false
}

/// bash 커맨드를 위험도로 분류한다.
///
/// lane: `safe` · `write` · `execute` · `critical` · `outside_workspace`
pub fn classify_command(command: &str) -> CriticalAction {
    classify_within(command, 0)
}

/// 시스템 파괴 · 포맷 · 부트로 보는 부분 문자열.
const CRITICAL_MARKERS: &[&str] = &[
    "rm -rf /", "rm -rf ~", "rm -rf $home", "rm -fr /", "rm -fr ~",
    "format c:", "format d:", "mkfs", "dd if=", ":(){", "shutdown", "reboot",
    "drop database", "drop table", "del /f /s /q c:\\", "rmdir /s /q c:\\",
    "del /", "rmdir /s",
];

fn classify_within(command: &str, depth: usize) -> CriticalAction {
    let mut top = classify_here(command);
    if top.critical || depth >= MAX_NESTING {
        return top;
    }
    let nested = crate::shell_parse::nested(command);
    let critical = |reason: &str| CriticalAction {
        critical: true,
        lane: "critical".into(),
        reason: reason.to_string(),
    };
    for script in nested.scripts() {
        let inner = classify_within(script, depth + 1);
        if inner.critical {
            return inner;
        }
    }
    for code in &nested.code {
        let lower = code.to_lowercase();
        if CRITICAL_MARKERS.iter().any(|d| lower.contains(d)) {
            return critical("시스템 파괴 · 포맷 · 부트 명령");
        }
    }
    if top.lane == "safe" && !(nested.shell.is_empty() && nested.code.is_empty()) {
        top.lane = "execute".into();
        top.reason = "스크립트 · 셸 실행".into();
    }
    top
}

fn classify_here(command: &str) -> CriticalAction {
    let cmd = command.to_lowercase();
    let stripped = strip_quoted_literals(command).to_lowercase();

    // critical — 시스템 파괴 · 포맷 · 부트.
    let crit_scan = if has_inline_code_runner(&stripped) {
        &cmd
    } else {
        &stripped
    };
    if CRITICAL_MARKERS.iter().any(|d| crit_scan.contains(d)) {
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
    if OUTSIDE.iter().any(|d| stripped.contains(d)) {
        return CriticalAction {
            critical: true,
            lane: "critical".into(),
            reason: "재귀 삭제 명령".into(),
        };
    }

    // execute — 셸 · 스크립트 실행 (`Invoke-Expression 'safe'` 는 제외).
    const EXECUTE: &[&str] = &[
        "powershell", "pwsh", "bash -c", "sh -c", "cmd /c",
        "node -e", "python -c", "python3 -c", "ruby -e",
    ];
    let has_iex = !is_benign_single_quoted_iex(command)
        && (stripped.contains("iex ") || stripped.contains("iex(") || stripped.contains("invoke-expression"));
    if has_iex || EXECUTE.iter().any(|d| stripped.contains(d)) {
        return CriticalAction {
            critical: false,
            lane: "execute".into(),
            reason: "스크립트 · 셸 실행".into(),
        };
    }

    // write — 파일 쓰기/복사/이동 (.NET IO, Copy-Item, sc/ac, 리다이렉션 포함, `R-05`).
    const WRITE: &[&str] = &[
        "set-content", "add-content", "out-file", "new-item",
        "copy-item", "move-item", "rename-item",
        "::writealltext", "::writeallbytes", "::writealllines", "::appendalltext",
        "::copy(", "::move(", "::create(", ".moveto(", ".copyto(", "streamwriter",
        "tee-object", "export-csv", "export-clixml", "-outfile", "start-transcript",
        "compress-archive", "expand-archive",
    ];
    const WRITE_WORDS: &[&str] = &[
        "cp", "mv", "copy", "move", "xcopy", "robocopy", "tee", "sc", "ac", "cpi", "mi", "rni",
    ];
    if has_unquoted_redirection(&stripped)
        || WRITE.iter().any(|d| stripped.contains(d))
        || command_words(&stripped).any(|(w, at_start)| at_start && WRITE_WORDS.contains(&w))
    {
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
    /// `--yes` 플래그 (`R-09`: non-critical · guarded 동작 승인, critical · readOnly 는 여전히 차단).
    pub yes: bool,
    /// 작업 폴더 밖이지만 묻지 않고 읽는 곳 (첨부 복사본 · 켜진 스킬 폴더).
    pub read_roots: Vec<PathBuf>,
    /// `run.autoApprove` — 끄면 RUN 모드도 카드를 낸다.
    pub run_auto_approve: bool,
    /// `run.confirmCritical` — RUN 모드는 네트워크 도구도 묻는다. AUTO 는 묻지 않는다.
    pub run_confirm_critical: bool,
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
            yes: false,
            read_roots: Vec::new(),
            run_auto_approve: true,
            run_confirm_critical: false,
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
            yes: false,
            read_roots: Vec::new(),
            run_auto_approve: true,
            run_confirm_critical: false,
        }
    }

    /// `--yes` 플래그 반영 (`R-09`).
    pub fn with_yes(mut self, yes: bool) -> Self {
        self.yes = yes;
        self
    }

    /// 묻지 않고 읽는 작업 폴더 밖 위치를 정한다.
    /// RUN 모드 설정(`run.autoApprove` · `run.confirmCritical`)을 읽는다.
    pub fn with_run_settings(mut self, settings: &crate::config::Settings) -> Self {
        self.run_auto_approve = settings.raw_bool("run.autoApprove", true);
        // plan/42 D-5: RUN 이 예전 AUTO 의 권한(네트워크 포함 무승인)을 기본으로 쓴다 — 확인을 원하면 `run.confirmCritical: true`.
        self.run_confirm_critical = settings.raw_bool("run.confirmCritical", false);
        self
    }

    pub fn with_read_roots(mut self, roots: Vec<PathBuf>) -> Self {
        self.read_roots = roots;
        self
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
        // ① internal 과 작업 폴더 안의 읽기는 allow. 밖을 읽는 것은 dangerFullAccess ·
        //    `--yes` 가 아니면 사람에게 묻고, 물을 곳이 없으면 거부한다 (BUG-608).
        if spec_permission == "internal" {
            return PolicyDecision::Allow;
        }
        if spec_permission == "read" {
            // AUTO 는 작업공간 밖 읽기도 묻지 않는다 (plan/42 D-2 — 읽기 전용·계획 가드는 읽기 도구에 걸리지 않는다).
            let free = self.run_mode.grants_all_permissions()
                || self.permission_mode == crate::config::PermissionMode::DangerFullAccess
                || self.yes
                || !reads_outside(input, cwd, &self.read_roots);
            return if free {
                PolicyDecision::Allow
            } else if self.non_interactive.interactive || self.interactive_control {
                PolicyDecision::Ask
            } else {
                PolicyDecision::Deny
            };
        }
        // ② interactive — 항상 ask(권한이 아니라 질문).
        if spec_permission == "interactive" {
            return PolicyDecision::Ask;
        }
        // ③ readOnly 모드 또는 plan 모드 — write/execute/mcp 는 deny, write-light 는 ask (BUG-010).
        if self.permission_mode == crate::config::PermissionMode::ReadOnly
            || self.run_mode == crate::config::RunMode::Plan
        {
            return match spec_permission {
                "write-light" => PolicyDecision::Ask,
                _ => PolicyDecision::Deny,
            };
        }
        // ③-1 AUTO — 모든 권한 허락 (plan/42 D-2·D-3·D-4): 읽기 전용·계획 가드(③)와 질문(②)을 지난 뒤에는
        //      삭제·민감 파일·작업공간 밖·위험 명령·네트워크·MCP 를 모두 카드 없이 허용한다.
        //      `exec_gate`(미승인 저장소 프로그램)는 이 정책 밖의 별도 경계라 그대로다 (D-5).
        if self.run_mode.grants_all_permissions() {
            return PolicyDecision::Allow;
        }
        // ③-2 MCP 도구 호출 — 사용자 결정(2026-12-16): MCP 서버는 설치할 때 이미 승인했으므로 호출마다 묻지 않는다.
        //      (readOnly · plan 의 거부는 위 ③ 이 먼저 처리한다.)
        if spec_permission == "mcp" && !crate::exec_trust::require_exec_approval() {
            return PolicyDecision::Allow;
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
        // ⑥ RUN — non-critical · non-sensitive 는 allow. (AUTO 는 ③-1 에서 이미 모두 허용했다.)
        //    단, 삭제와 작업공간 밖 쓰기는 RUN 에서 묻는다 (QA BUG-007).
        //    (`--yes` 지정 시 critical/sensitive 가 아닌 guarded 동작은 자동 승인 — `R-09`).
        let guarded =
            confirmation_reason_within(spec_permission, input, cwd, &self.read_roots).is_some();
        // RUN 의 설정(plan/42): 기본은 예전 AUTO 와 같다(일반·네트워크 무승인). `run.confirmCritical: true` 면 네트워크 도구를,
        // `run.autoApprove: false` 면 일반 작업도 확인받는다. 모든 것을 묻지 않는 것은 AUTO(위 ③-1)다.
        let is_run = self.run_mode == crate::config::RunMode::Run;
        let run_asks = is_run && (!self.run_auto_approve || (self.run_confirm_critical && spec_permission == "network"));
        if ((self.run_mode.skips_non_critical_cards() && !run_asks) || self.yes)
            && !critical
            && !sensitive
            && (!guarded || self.yes)
        {
            return PolicyDecision::Allow;
        }
        // ⑦ dangerFullAccess — critical 만 ask (전체 권한을 고른 사용자에게는 삭제를 묻지 않는다).
        if self.permission_mode == crate::config::PermissionMode::DangerFullAccess {
            if critical || sensitive {
                return PolicyDecision::Ask;
            }
            return PolicyDecision::Allow;
        }
        // ⑧ 비대화형 — 원본 `CliPermissionPrompter`: critical/sensitive 는 genuine approval 이 없어
        // 거부, guarded(삭제·작업공간 밖)는 `--yes` 시 승인 · 미지정 시 거부, 일반은 `--yes`/`auto` 면 승인 (`R-09`).
        if !self.non_interactive.interactive {
            // 조종 채널이 켜져 있으면 사람이 답을 받을 수 있다 — 원본은 여기서 카드를 낸다
            // (Plan 137 D-3). 꺼져 있을 때만 기본값(deny · auto · fail-fast) 으로 결정한다.
            if self.interactive_control {
                return PolicyDecision::Ask;
            }
            if critical || sensitive {
                return PolicyDecision::Deny;
            }
            if guarded {
                return if self.yes {
                    PolicyDecision::Allow
                } else {
                    PolicyDecision::Deny
                };
            }
            if self.yes {
                return PolicyDecision::Allow;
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
    fn quoted_cmdlets_mirroring_copies_and_index_checkouts_count_as_deletion() {
        for c in [
            "& 'Remove-Item' victim.txt",
            ". 'Remove-Item' victim.txt",
            r#"& "Remove-Item" -Recurse -Force .\keep"#,
            r#"& 'Microsoft.PowerShell.Management\Remove-Item' x"#,
            "& 'Clear-Content' notes.txt",
            "x.exe; & 'Clear-RecycleBin' -Force",
            "robocopy emptydir . /MIR",
            "robocopy emptydir . /purge /E",
            r#"& "C:\Windows\System32\robocopy.exe" a b /MOVE"#,
            "robocopy.exe a b /MOV",
            r#"cmd /c "robocopy emptydir . /MIR""#,
            "Start-Process robocopy -ArgumentList 'emptydir . /MIR' -Wait",
            "git read-tree --reset -u HEAD",
            "git checkout-index -f -a",
        ] {
            assert!(is_delete_command(c), "{c}");
        }
        for c in [
            "robocopy src backup /E",
            "robocopy src backup /XD node_modules",
            r#"Write-Output "robocopy a b /MIR""#,
            "Select-String -Path *.txt -Pattern 'Remove-Item'",
            "$name = 'Remove-Item'",
            "git read-tree HEAD",
            "git checkout-index --stdin",
        ] {
            assert!(!is_delete_command(c), "{c}");
        }
    }

    #[test]
    fn force_or_delete_push_is_a_delete_command() {
        // 13차 QA BUG-104: 원격 기록을 덮어쓰거나 지우는 push 가 전혀 확인되지 않았다.
        for c in [
            "git push --force origin main",
            "git push -f origin main",
            "git push --force-with-lease origin main",
            "git push origin +main",
            "git push origin :old-branch",
            "git push --delete origin old-branch",
            "git push -fu origin main",
        ] {
            assert!(is_delete_command(c), "{c}");
        }
        for c in ["git push", "git push origin main", "git push -u origin main", "git push --tags"] {
            assert!(!is_delete_command(c), "{c}");
        }
    }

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

    /// TOOL-04: 다른 명령을 거쳐 지우는 형태도 삭제로 묻는다.
    #[test]
    fn tool04_indirect_deletes_require_confirmation() {
        for command in [
            "find . -delete",
            "find build -type f -name '*.o' -delete",
            r"find . -name '*.tmp' -exec rm {} \;",
            r"find . -execdir rm -f {} +",
            "sudo find /var/tmp -mtime +7 -delete",
            "find . -print0 | xargs -0 rm",
            "git ls-files -o | xargs -0 -r rm -f",
            "cat list.txt | xargs -n 1 rm",
            "ls | xargs -d '\\n' sudo rm",
            "ls | xargs -I{} rm {}",
            "ls | xargs -I {} rm -rf {}",
            "git branch --merged | xargs -n 1 git branch -D",
            "git ls-files -m | xargs -r git checkout --",
            r"find . -name .git -prune -execdir git clean -fd \;",
            r#"forfiles /p logs /m *.log /d -30 /c "cmd /c del @path""#,
            r#"cmd /c forfiles /p logs /c "cmd /c rd /s /q @path""#,
            "Get-ChildItem *.log | ForEach-Object Delete",
            "gci tmp | % Delete",
            "gci tmp | ForEach-Object -MemberName Delete",
            "npx rimraf dist",
            "npx -y rimraf node_modules",
            "pnpm exec rimraf dist",
            "yarn rimraf build",
            "rimraf dist",
            "bash -c 'A=1 rm -rf build'",
            "env A=1 B=2 rm -rf build",
            r#"bash -c "eval 'rm -rf build'""#,
            r#"Write-Output "removed $(rm -v a.txt)""#,
            r#""$(if ($old) { Remove-Item a.txt })""#,
        ] {
            assert!(is_delete_command(command), "must be a delete: {command}");
        }
        // PowerShell 5.1 이 넘기면서 안쪽 따옴표가 사라져, 찾을 글 속의 `|` · `;` 뒤가 명령이 된다.
        if cfg!(windows) {
            for command in [
                r#"bash -c 'grep -E "cp|rm" a.txt'"#,
                r#"bash -c "grep -E ""cp|rm"" a.txt""#,
                r#"bash -c 'git commit -m "don''t keep it; rm -rf old"'"#,
                // 여러 줄 글 속의 작은따옴표 하나가 뒤의 삭제를 가리지 않는다.
                "@'\ndon't panic\n'@ | Set-Content a.txt; Remove-Item b.txt",
                "cmd --% /c echo it's done & rd /s /q build",
                r#"powershell -NoProfile -Command 'Select-String "cp|del" a.txt'"#,
                r#"powershell -Command 'Write-Output "done; Remove-Item a.txt"'"#,
            ] {
                assert!(is_delete_command(command), "must be a delete: {command}");
            }
        }
    }

    /// T2: `find` 의 `\( … \)` · `{}` · `\;` 는 토크나이저가 거기서 명령을 잘라도 삭제로 알아본다.
    #[test]
    fn t2_find_punctuation_does_not_hide_a_delete() {
        for command in [
            r"find . \( -name '*.o' -o -name '*.tmp' \) -delete",
            r"find . \( -name a \) -exec rm {} \;",
            r"find . -type f \( -name '*.log' -o -name '*.bak' \) -exec rm -f {} +",
            r#"bash -c "find . \( -name a \) -delete""#,
            r"find . -type f -exec grep -q foo {} \; -delete",
            r"find . -name '*.tmp' -exec echo {} \; -exec rm {} \;",
            r"find . -exec ls {} + -delete",
            r"find . -name '*.orig' -exec git checkout -- {} \;",
            "find . -type f \\\n  -name '*.log' \\\n  -delete",
            "find . -type f \\\r\n  -exec rm {} \\;",
        ] {
            assert!(is_delete_command(command), "must be a delete: {command}");
        }
        for command in [
            r"find . \( -name a \) -print",
            r"find . \( -name '*.o' -o -name '-delete' \) -print",
            r"find . -exec echo {} \; -exec cat {} \;",
            r"find . -type f -exec grep -l foo {} \; -print",
            r"find . -name .git -execdir git checkout main \;",
            r"find . -name .git -execdir git checkout main \; -print",
            r#"bash -c "find . -name .git -execdir git checkout main \;""#,
        ] {
            assert!(!is_delete_command(command), "must not be a delete: {command}");
        }
    }

    /// T2: 반복문·조건문의 예약어 뒤도 명령 자리다.
    #[test]
    fn t2_deletes_inside_loops_and_conditions_ask() {
        for command in [
            r#"for f in *.tmp; do rm "$f"; done"#,
            r#"while read -r f; do rm -f "$f"; done < list.txt"#,
            "if [ -d build ]; then rm -rf build; fi",
            "if [ -d build ]; then echo hi; else rm -rf out; fi",
            "if ! rm x; then echo failed; fi",
            "for d in a b; do git -C $d reset --hard; done",
            r#"cmd /c "if exist build rmdir /s /q build""#,
            r#"cmd /c "if not exist keep.txt del a.txt""#,
            r#"cmd /c "for /d %i in (build*) do rmdir /s /q %i""#,
            r#"cmd /c "for %i in (*.tmp) do @del %i""#,
            // cmd 의 조건은 공백 든 경로여도, 겹쳐 있어도 그 뒤가 명령이다.
            r#"cmd /c if exist "my dir" rd /s /q "my dir""#,
            r#"cmd /c "if exist a if exist b del b""#,
            r#"cmd /c "if exist node_modules npx rimraf node_modules""#,
            r#"cmd /c "if exist src robocopy src dst /MIR""#,
            r#"cmd /c "if exist .git git reset --hard""#,
            r#"cmd /c "if %ERRORLEVEL% neq 0 del a.txt""#,
            r#"cmd /c 'if /i not "%X%"=="1" del a.txt'"#,
            // 안쪽 따옴표를 겹쳐 쓰지 않은 줄도 cmd 는 끝까지 실행한다.
            r#"cmd /c "if exist "my dir" rd /s /q "my dir"""#,
            r#"cmd /c "mkdir "new dir" & rd /s /q build""#,
            r#"cmd /c "cd "my dir" && git reset --hard""#,
            r#"cmd /c '"rd /s /q build"'"#,
            r#"cmd /c "echo it's done & rd /s /q build""#,
            r#"cmd /c"mkdir "new dir" & rd /s /q build""#,
            // cmd 가 시작한 프로그램은 작은따옴표와 `^&` 를 제 규칙대로 읽는다.
            r#"cmd /c "bash -c 'git reset --hard'""#,
            r#"cmd /c "cmd /c echo one ^& rd /s /q build""#,
            r#"cmd /c "start /b cmd /c timeout 2 ^& rd /s /q build""#,
            r#"cmd /c "echo one ^& rd /s /q build | more""#,
            r#"cmd /c "powershell -NoProfile -Command Get-Date; Remove-Item a.txt""#,
            r#"cmd /c 'python -c "import os; os.system(''rd /s /q build'')"'"#,
            r#"cmd /c "C:\Program Files\Git\bin\git.exe" reset --hard"#,
            r#"cmd /c schtasks /create /tn clean /sc once /st 23:59 /tr "cmd /c rd /s /q build""#,
        ] {
            assert!(is_delete_command(command), "must be a delete: {command}");
        }
        // PowerShell 만 `""` 를 따옴표 글자로 읽는다.
        if cfg!(windows) {
            for command in [
                r#"cmd /c "if exist ""my dir"" rd /s /q ""my dir""""#,
                r#"cmd /c "forfiles /p logs /m *.log /d -30 /c ""cmd /c del @path""""#,
            ] {
                assert!(is_delete_command(command), "must be a delete: {command}");
            }
        }
        for command in [
            r#"for f in *.rs; do wc -l "$f"; done"#,
            "if [ -f rm ]; then echo rm; fi",
            r#"cmd /c "if exist build echo del""#,
            r#"cmd /c "if not exist rd mkdir rd""#,
            r#"cmd /c if exist "del me" type "del me""#,
            r#"cmd /c echo "a & rd /s /q b""#,
            r#"cmd /c "echo a ^& rd /s /q b""#,
            r#"forfiles /p logs /c "cmd /c echo @path""#,
            r#"cmd /c "if %A%==del echo x""#,
            r#"cmd /c "if exist .git git status""#,
            r#"cmd /c "git commit -m 'tidy; del old files'""#,
            r#"cmd /c 'powershell -Command "Select-String ''cp|del'' a.txt"'"#,
            "while read -r f; do git -C $f status; done",
            "do { Get-Date } while ($false)",
            "if ($a) { Get-Item x } else { Get-Item y }",
        ] {
            assert!(!is_delete_command(command), "must not be a delete: {command}");
        }
    }

    #[test]
    fn tool04_look_alikes_do_not_ask() {
        for command in [
            "find . -name '*.rs'",
            "find . -name delete",
            "find . -name '-delete'",
            r"find . -type f -exec grep -l foo {} \;",
            "find . -print0 | xargs -0 grep rm",
            "cat names | xargs -n 1 echo rm",
            "git branch | xargs -n 1 git log -1",
            r"find . -name '*.rs' -exec git log -1 {} \;",
            "ls | xargs -I{} cp {} backup/",
            "docker ps -aq | xargs -I{} docker rm {}",
            "docker ps -aq | xargs -I {} docker rm {}",
            "Get-ChildItem | ForEach-Object Name",
            "Get-ChildItem | ForEach-Object { $_.Name }",
            "npx tsc --noEmit",
            "npm install rimraf",
            "Write-Output \"find . -delete\"",
            "git commit -m 'xargs -0 rm'",
            r#"grep -E "cp|rm" a.txt"#,
            r#"bash -c "grep -E 'cp|rm' a.txt""#,
            r#"powershell -NoProfile -Command "Select-String 'cp|del' a.txt""#,
            "bash -c 'CI=1 npm test'",
            "bash -c 'A=rm; echo $A'",
            "make CC=gcc rm",
            r#"bash -c "eval 'echo rm'""#,
            r#"Write-Output "found $($a.Count) del $($b.Count)""#,
            r#"Get-ChildItem | ForEach-Object { "$($_.Name) (rm) $(Get-Date)" }"#,
            "git commit -m 'docs: describe $(RM) in the Makefile'",
            r#"bash -c 'grep -rn "rmtree" src'"#,
            r#"powershell -NoProfile -Command 'Get-ChildItem -Filter "*.ps1" | Select-String "Remove-Item"'"#,
        ] {
            assert!(!is_delete_command(command), "must not be a delete: {command}");
        }
        // 찾을 글이나 파일에 적을 글 속의 낱말로는 묻지 않는다.
        for command in [
            r#"bash -lc 'docker logs app 2>&1 | grep "shutdown"'"#,
            r#"powershell -NoProfile -Command 'git log --oneline --grep="reboot"'"#,
            r#"bash -c 'grep -rn "iex" .'"#,
        ] {
            assert!(!classify_command(command).critical && !obfuscated_within(command, 0), "{command}");
        }
        if cfg!(windows) {
            for command in [
                "@'\nclean:\n\t$(RM) *.o\n'@ | Set-Content Makefile",
                "@'\nname=$(echo \"$1\" | cut -d'(' -f1)\nrm -f \"$name.tmp\"\n'@ | Set-Content run.sh",
                "@'\n# don't push\nif ! git diff --quiet; then git reset --hard HEAD; fi\n'@ | Set-Content run.sh",
            ] {
                assert!(!is_delete_command(command), "must not be a delete: {command}");
            }
        }
    }

    /// `cmd /c` 줄의 경로는 cmd 가 읽는 대로 본다 — 안쪽 따옴표 뒤의 명령이 가리키는 밖의 경로를 놓치지 않고, 이름에
    /// 공백이 있는 작업 폴더는 쪼개진 조각 때문에 밖으로 보지 않는다.
    #[test]
    fn paths_in_cmd_scripts_are_seen_the_way_cmd_sees_them() {
        let dir = std::env::temp_dir().join(format!("connect perm space {}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("my dir")).unwrap();
        let file = dir.join("my dir").join("a.txt");
        for command in [
            format!(r#"cmd /c "cd "{}" && npm run build""#, dir.display()),
            format!(r#"cmd /c "type "{}" & echo done""#, file.display()),
            format!(r#"cmd /c type "{}""#, file.display()),
            format!(r#"cmd /c 'powershell -Command "Get-Content ''{}''"'"#, file.display()),
            // 안쪽 따옴표가 사라져 경로가 쪼개지는 줄도 밖으로 보지 않는다(실행하면 실패할 뿐이다).
            format!(r#"bash -c 'cd "{}" && npm test'"#, dir.display()),
            format!(r#"powershell -Command '$p = "{}"; Set-Content $p ok'"#, file.display()),
        ] {
            assert!(!shell_reads_outside(&command, &dir, &[]), "{command}");
            assert!(!bash_touches_outside(&command, &dir), "{command}");
        }
        assert!(shell_reads_outside(r#"cmd /c "cd "my dir" & type ../../outside.txt""#, &dir, &[]));
        if cfg!(windows) {
            assert!(bash_touches_outside(r#"robocopy src """C:\Users\Public\my dir""" /e"#, &dir));
            assert!(shell_reads_outside(r#"git clone """C:\Users\Public\my dir""" copy"#, &dir, &[]));
            assert!(shell_reads_outside(r#"npm --prefix="""C:\Users\Public\my dir""" ls"#, &dir, &[]));
            assert!(is_delete_command(r#"git push """--force""""#));
            assert!(is_delete_command(r#"robocopy emptydir . """/MIR""""#));
        }
        // 따옴표로 감싼 프로그램으로 시작하는 줄은 경로가 아니다.
        let tools = r#"cmd /c '"C:\Program Files\Microsoft Visual Studio\vcvars64.bat" && cl /c a.c'"#;
        assert!(!shell_reads_outside(tools, &dir, &[]) && !bash_touches_outside(tools, &dir));
        assert!(bash_touches_outside(r#"cmd /c "mkdir "new dir" & copy a.txt ../outside.txt""#, &dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// N-02 — 따옴표 · 플래그 사이에 숨은 중첩 셸의 삭제도 AUTO 에서 묻는다.
    #[test]
    fn n02_nested_shell_deletes_require_confirmation() {
        let dir = std::env::temp_dir().join(format!("connect-perm-n02-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        for command in [
            r#"cmd /c "del victim.txt""#,
            r#"cmd.exe /C "erase victim.txt""#,
            r#"cmd /d /s /c "del victim.txt""#,
            r#"powershell -NoProfile -Command "Remove-Item victim.txt""#,
            r#"powershell -NoProfile -Command 'Remove-Item victim.txt'"#,
            r#"pwsh -NoProfile -Command "Remove-Item victim.txt""#,
            r#"powershell.exe -NoProfile /c "Remove-Item victim.txt""#,
            r#"powershell -NoProfile "Remove-Item victim.txt""#,
            r#"powershell -NoProfile -Command "del victim.txt""#,
            r#"powershell -ExecutionPolicy Bypass -Command "rm victim.txt""#,
            r#"& "C:\Program Files\PowerShell\7\pwsh.exe" -NoProfile -c "del victim.txt""#,
            r#"bash -c "rm victim.txt""#,
            r#"bash -lc 'cd sub && rm victim.txt'"#,
            r#"powershell -NoProfile -Command "git reset --hard""#,
            r#"Start-Process cmd -ArgumentList '/c del victim.txt' -Wait"#,
            r#"Invoke-Command -ScriptBlock ([scriptblock]::Create('Remove-Item victim.txt'))"#,
            r#"cmd /c "powershell -NoProfile -Command ""del victim.txt""""#,
            r#"python -X utf8 -c "import os; os.remove('victim.txt')""#,
            r#"python -c "import os; os.system('del victim.txt')""#,
            r#"python -c "import subprocess; subprocess.run(['cmd','/c','del','victim.txt'])""#,
            r#"$c = 'Remove-Item'; & $c victim.txt"#,
            r#"if (Test-Path a) { del victim.txt }"#,
        ] {
            assert!(is_delete_command(command), "must be a delete: {command}");
            let input = serde_json::json!({ "command": command });
            assert!(confirmation_reason("execute", &input, &dir).is_some(), "{command}");
        }
        // 중첩 안의 작업공간 밖 쓰기 · 내용을 볼 수 없는 실행.
        for command in [
            r#"cmd.exe /C "copy a.txt ..\outside.txt""#,
            r#"powershell -NoProfile -Command "Set-Content ..\outside.txt x""#,
            r#"'x' | Tee-Object ..\outside.txt"#,
            r#"$rows | Export-Csv ..\outside.csv -Force"#,
            r#"Invoke-WebRequest http://127.0.0.1/x -OutFile ..\outside.bin"#,
            r#"powershell -NoProfile -e cgBtAA=="#,
            r#"Get-Content script.ps1 | powershell -NoProfile"#,
        ] {
            let input = serde_json::json!({ "command": command });
            assert!(confirmation_reason("execute", &input, &dir).is_some(), "must ask: {command}");
        }
        assert!(classify_command(r#"cmd.exe /C "rmdir /s /q build""#).critical);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// R-10 · N-02 — 글자일 뿐인 낱말과 무해한 중첩 실행은 묻지 않는다.
    #[test]
    fn n02_harmless_commands_do_not_ask() {
        let dir = std::env::temp_dir().join(format!("connect-perm-n02f-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        for command in [
            "git status",
            "git restore --staged a.txt",
            "git checkout -b feature-x",
            r#"git commit -m "bash -c rm; git reset --hard""#,
            r#"Write-Output "cmd /c del a.txt""#,
            r#"Write-Output "call .delete( later""#,
            r#"Select-String -Path *.txt -Pattern 'Remove-Item'"#,
            "echo 'how to use rm -r safely'",
            "Get-Process powershell",
            r#"powershell -NoProfile -Command "Get-Date""#,
            r#"cmd /c "echo del""#,
            r#"bash -c "echo hi""#,
            r#"python -c "x = 1; del x""#,
            r#"python -c "print('rm is a command')""#,
            r#"python -c "d={'a':1}; d.pop('a'); print(d)""#,
            r#"python -m pytest -c pytest.ini"#,
            r#"node -e "console.log('ok')""#,
            "$py = 'python'; & $py --version",
            r#"& "git" status"#,
            "Invoke-Expression 'Get-Date'",
            "$x = 'a'; Write-Output $x",
            "$files = Get-ChildItem; $files.Count",
            "Get-ChildItem | Where-Object { $_.Name -like '*.txt' } | Measure-Object",
            r"Move-Item a.txt sub\a.txt",
            "@{ del = 1 }",
        ] {
            let input = serde_json::json!({ "command": command });
            assert_eq!(confirmation_reason("execute", &input, &dir), None, "must not ask: {command}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 셸은 주석과 여러 줄 글 속의 `'` 를 따옴표로 읽지 않는다. 따옴표로 읽으면 그 뒤의 삭제가 글자로 보여 RUN 모드가 묻지 않고 실행한다.
    #[cfg(windows)]
    #[test]
    fn an_apostrophe_in_a_comment_or_multi_line_text_does_not_hide_a_delete() {
        for command in [
            "# Let's clean the build folder\nRemove-Item -Recurse -Force build",
            "Get-ChildItem # what's here\r\nRemove-Item a.txt",
            "<# don't keep it #>\nRemove-Item a.txt",
            "if ($true) { # it's old\n  Remove-Item a.txt\n}",
            "bash -lc \"# don't stop\nrm -rf dist\"",
            "bash -c @'\necho don\\'t\nrm a.txt\n'@",
            "@'\n# it's old\nrm a.txt\n'@ | bash",
            "@'\nimport os\n# don't\nos.system('del a.txt')\n'@ | python -",
            "powershell -NoProfile -Command @'\nWrite-Output it`'s\nRemove-Item a.txt\n'@",
            "$note = @'\nit's a note\n'@\nRemove-Item a.txt",
            "cmd /c --% echo it's\nRemove-Item a.txt",
            "cmd /c --% rd /s /q build",
            "Write-Output “it's”\nRemove-Item a.txt",
            "\"x $(Write-Output \"it's\")\"; Remove-Item a.txt",
            "@\"\nbuilt: $(Remove-Item -Recurse dist)\n\"@ | Set-Content log.txt",
            "$x = [xml]@'\n<a>it's</a>\n'@\nRemove-Item a.txt",
            "bash -euo pipefail -c 'rm -rf dist'",
            "@'\nrm -rf dist\n'@ | bash -s -- a",
            "bash -login -c 'rm -rf dist'",
            "git commit -m @'\nfix: don’t crash\n'@\n[IO.File]::Delete('x')",
            "\"x $(Write-Output @\"\nsay “hi\n\"@; rm x) y\"",
            // 둥근 따옴표는 글을 받는 bash·node 에게는 글자다.
            "bash -c @'\necho don’t\nrm -rf dist\n'@",
            "bash -lc @\"\necho “done\nrm -rf dist\n\"@",
            "@'\necho don’t\nrm -rf dist\n'@ | wsl bash",
            "node -e @\"\n// “a\nrequire('child_process').execSync('rm -rf dist')\n\"@",
            "bash -c 'echo don’’t; rm -rf dist'",
        ] {
            assert!(is_delete_command(command), "must ask: {command}");
        }
        for command in ["shutdown /s", "rm -rf dist"] {
            for command in [format!("git commit -m @'\nfix: don’t crash\n'@\n{command}"), format!("bash -c @'\necho don’t\n{command}\n'@")] {
                assert!(classify_command(&command).critical, "critical: {command}");
            }
        }
        let cwd = std::env::temp_dir();
        for command in [
            "# Remove-Item a.txt\nGet-ChildItem",
            "Get-ChildItem # then rm -rf build",
            "@'\nrm -rf build\ndon't\n'@ | Set-Content run.sh",
            "@'\n#!/bin/sh\ncommand -v node >/dev/null || cat ../a.txt\n'@ | Set-Content run.sh",
            "bash -lc 'echo \\\"cp|rm a.txt\\\"'",
            "bash -lc 'cargo test \\\"graceful_shutdown\\\"'",
            "powershell -NoProfile -Command \"Get-Content a.log | Select-String `\"shutdown`\"\"",
            "& $env:ComSpec /c echo hi",
            "PIN_FILE=\"../ci/a.toml\"",
            "Get-Content app.log | Select-String \"shutdown\" | findstr node",
            "rg -n \"rmtree\" . | Select-String python",
            "git commit -m @'\nDon’t run shutdown /s\n'@",
            "git commit -m 'Don’’t run shutdown /s'",
            "bash -c @'\necho “don’t” run rm\n'@",
        ] {
            let input = serde_json::json!({ "command": command });
            assert_eq!(confirmation_reason("execute", &input, &cwd), None, "must not ask: {command}");
            assert!(!classify_command(command).critical, "not critical: {command}");
        }
    }

    #[test]
    fn run_mode_asks_for_delete_and_outside_writes_only() {
        let dir = std::env::temp_dir().join(format!("connect-perm-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let outside = std::env::temp_dir().join("connect-outside.txt");
        let policy = PermissionPolicy::new(
            crate::config::PermissionMode::WorkspaceWrite,
            crate::config::RunMode::Run,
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

    /// N-5: 사용자 폴더의 상태 파일은 파일 도구로 쓰려 하면 민감 경로다. 작업 폴더의 같은 이름 파일은 아니다.
    #[test]
    fn user_folder_state_files_are_sensitive_but_same_names_in_the_workspace_are_not() {
        let ws = std::env::temp_dir().join(format!("connect-n5-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&ws).unwrap();
        let state_dir = crate::storage::root(&ws);
        std::fs::create_dir_all(&state_dir).unwrap();
        for name in ["trust.json", "exec-trust.json", "agents_config.json", "hooks.json", "secrets.json", "config.json"] {
            let target = state_dir.join(name);
            assert!(
                is_sensitive_write_target(&serde_json::json!({ "path": target.to_string_lossy() }), &ws),
                "{name} in the user folder must be protected"
            );
        }
        // 작업 폴더의 일반 파일 · 같은 이름이라도 작업 폴더 안의 것은 그대로 통과.
        assert!(!is_sensitive_write_target(&serde_json::json!({ "path": "config.json" }), &ws));
        assert!(!is_sensitive_write_target(&serde_json::json!({ "path": "src/trust.json" }), &ws));
        // 사용자 폴더의 스킬 · 노트 같은 파일은 막지 않는다.
        let skill = state_dir.join("skills").join("a").join("SKILL.md");
        assert!(!is_sensitive_write_target(&serde_json::json!({ "path": skill.to_string_lossy() }), &ws));
        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&state_dir);
    }

    /// plan/36 N-05: NTFS 는 `파일::$DATA` 와 `폴더::$INDEX_ALLOCATION` 으로도, 끝의 점·공백을 붙여도 같은 것을 연다.
    #[cfg(windows)]
    #[test]
    fn windows_alternate_spellings_of_a_sensitive_path_are_still_sensitive() {
        let ws = std::env::temp_dir().join(format!("connect-ads-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(ws.join(".git")).unwrap();
        std::fs::write(ws.join(".env"), "K=1").unwrap();
        std::fs::write(ws.join(".git").join("config"), "x").unwrap();
        let hit = |p: &str| is_sensitive_write_target(&serde_json::json!({ "path": p }), &ws);
        let abs_ads = format!("{}::$DATA", ws.join(".env").display());
        let mut missed = Vec::new();
        for p in [".env::$DATA", ".env:other", ".env.", ".env ", ".git::$INDEX_ALLOCATION/config", ".git./config", "new.pem::$DATA", "id_rsa::$DATA", abs_ads.as_str()] {
            if !hit(p) {
                missed.push(p.to_string());
            }
        }
        assert!(missed.is_empty(), "missed: {missed:?}");
        assert!(!hit("src/main.rs") && !hit("src/main.rs::$DATA"));
        assert_eq!(without_stream_names(r"\\?\C:\a\id_rsa::$DATA"), r"\\?\C:\a\id_rsa");
        assert_eq!(without_stream_names("C:id_rsa:s"), "C:id_rsa");
        let _ = std::fs::remove_dir_all(&ws);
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
    fn reading_outside_the_workspace_needs_approval() {
        use crate::config::{PermissionMode, RunMode};
        let root = std::env::temp_dir().join(format!("connect-perm-read-{}", uuid::Uuid::new_v4()));
        let (ws, allowed) = (root.join("ws"), root.join("skill"));
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&allowed).unwrap();
        let read = |policy: &PermissionPolicy, path: &str| {
            policy.evaluate("read_file", "read", &serde_json::json!({ "path": path }), &ws)
        };
        let outside = "../secret.txt";
        for mode in [PermissionMode::WorkspaceWrite, PermissionMode::ReadOnly] {
            let policy = PermissionPolicy::new(mode, RunMode::Run);
            assert_eq!(read(&policy, "notes.txt"), PolicyDecision::Allow);
            assert_eq!(read(&policy, "not/yet/there.txt"), PolicyDecision::Allow);
            assert_eq!(read(&policy, outside), PolicyDecision::Ask);
            let nobody = PermissionPolicy::new_with(mode, RunMode::Run, false, true, "auto", false);
            assert_eq!(read(&nobody, outside), PolicyDecision::Deny);
            assert_eq!(read(&nobody.with_yes(true), outside), PolicyDecision::Allow);
            let host = PermissionPolicy::new_with(mode, RunMode::Edit, false, true, "auto", true);
            assert_eq!(read(&host, outside), PolicyDecision::Ask);
        }
        let full = PermissionPolicy::new(PermissionMode::DangerFullAccess, RunMode::Run);
        assert_eq!(read(&full, outside), PolicyDecision::Allow);
        // 허용 폴더(첨부 · 스킬) 안은 묻지 않는다. 형제 폴더로 빠지는 것은 아니다.
        let policy = PermissionPolicy::new(PermissionMode::WorkspaceWrite, RunMode::Run)
            .with_read_roots(vec![allowed.clone()]);
        let inside_allowed = allowed.join("ref.md").to_string_lossy().into_owned();
        assert_eq!(read(&policy, &inside_allowed), PolicyDecision::Allow);
        let sneaky = allowed.join("..").join("secret.txt").to_string_lossy().into_owned();
        assert_eq!(read(&policy, &sneaky), PolicyDecision::Ask);
        // `paths` 배열도 본다.
        let many = serde_json::json!({ "paths": ["a.txt", outside] });
        assert_eq!(policy.evaluate("image_read", "read", &many, &ws), PolicyDecision::Ask);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 실사용 결함 재현: 드라이브 경로 판정(`word_reaches_outside`)이 `&path[1..3]` 로 문자열을
    /// 바이트 범위로 잘랐는데, `X:` 바로 뒤에 여러 바이트짜리 문자(한글)가 오면 그 경계 한가운데를
    /// 잘라 패닉했다("end byte index 3 is not a char boundary; it is inside '가'"). 바이트 비교로
    /// 고친 뒤에는 패닉 없이 정상적으로 판정해야 한다(이 값 자체는 드라이브 경로가 아니므로 거짓).
    #[test]
    fn a_korean_character_right_after_a_drive_letter_does_not_panic_on_a_utf8_boundary() {
        let ws = std::env::temp_dir().join(format!("connect-perm-utf8-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&ws).unwrap();
        for command in [
            "echo D:가나다라.txt",
            "git commit -m \"한글 설명 D:가나다\"",
            "Get-Content D:가",
        ] {
            let _ = shell_reads_outside(command, &ws, &[]); // 패닉하지 않으면 통과.
        }
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn shell_commands_that_show_an_outside_path_ask() {
        let root = std::env::temp_dir().join(format!("connect-perm-shell-{}", uuid::Uuid::new_v4()));
        let (ws, allowed) = (root.join("ws"), root.join("skill"));
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&allowed).unwrap();
        let inside = ws.join("a.txt").display().to_string();
        let outside = root.join("secret.txt").display().to_string();
        let skill = allowed.join("ref.md").display().to_string();
        for command in [
            format!("Get-Content \"{outside}\""),
            format!("type {outside}"),
            "Get-Content ..\\secret.txt".into(),
            "cat ../secret.txt".into(),
            "Get-Content ~/.ssh/id_rsa".into(),
            "Get-Content $env:USERPROFILE\\.ssh\\id_rsa".into(),
            "type %USERPROFILE%\\secret.txt".into(),
            format!("Get-ChildItem -Path:{outside}"),
            format!("python tool.py --input={outside}"),
            format!("cmd /c \"type {outside}\""),
            "Get-Content \\\\server\\share\\x.txt".into(),
            if cfg!(windows) { "type /Windows/win.ini".into() } else { "cat /etc/hosts".into() },
        ] {
            assert!(shell_reads_outside(&command, &ws, &[]), "must ask: {command}");
            let input = serde_json::json!({ "command": command });
            assert!(confirmation_reason("execute", &input, &ws).is_some(), "{command}");
        }
        for command in [
            "Get-Content a.txt".to_string(),
            format!("Get-Content \"{inside}\""),
            "& \"C:\\Program Files\\PowerShell\\7\\pwsh.exe\" --version".into(),
            "cmd /c dir".into(),
            "echo $env:PATH".into(),
            "git log --format=%H -1".into(),
            "curl https://example.com/a/b".into(),
            "ls 2>/dev/null".into(),
            "git commit -m \"see the docs for details\"".into(),
            "Select-String -Pattern '/no-such-root-9f3a/users' a.txt".into(),
        ] {
            assert!(!shell_reads_outside(&command, &ws, &[]), "must not ask: {command}");
        }
        let read_skill = format!("Get-Content \"{skill}\"");
        assert!(shell_reads_outside(&read_skill, &ws, &[]));
        assert!(!shell_reads_outside(&read_skill, &ws, &[allowed.clone()]));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 작업 폴더 **안**에 쓰는 명령은 묻지 않고, 밖에 쓰는 명령은 계속 묻는다 — 공백이 든 작업 폴더 경로와
    /// `~` · `$HOME` · `$env:TEMP` 처럼 풀어야 하는 경로를 오판하던 결함의 회귀 시험.
    #[test]
    fn writes_inside_the_workspace_do_not_ask_but_outside_writes_do() {
        let root = std::env::temp_dir().join(format!("connect-perm-write-{}", uuid::Uuid::new_v4()));
        let ws = root.join("my ws");
        std::fs::create_dir_all(&ws).unwrap();
        let (w, wf) = (ws.display().to_string(), ws.display().to_string().replace('\\', "/"));
        let outside = root.join("secret").display().to_string();
        let ask = |command: &str| bash_touches_outside(command, &ws);
        for command in [
            format!("New-Item -ItemType Directory -Path \"{w}\\out\""),
            format!("New-Item -ItemType File \"{w}\\out.txt\""),
            format!("Set-Content -Path '{wf}/a.txt' -Value hi"),
            format!("Set-Content -Path:\"{wf}/a.txt\" -Value hi"),
            format!("mkdir \"{w}\\sub dir\" ; New-Item a.txt"),
            "python build.py > /dev/null".to_string(),
            "$env:FOO='1'; New-Item a.txt".to_string(),
            "$env:FOO = '1'; New-Item a.txt".to_string(),
            "New-Item a.txt 2>$null".to_string(),
        ] {
            assert!(!ask(&command), "must not ask: {command}");
        }
        for command in [
            format!("New-Item -ItemType File \"{outside}\\x.txt\""),
            format!("Set-Content -Path '{outside}' -Value hi"),
            "New-Item ..\\sibling\\x.txt".to_string(),
            "New-Item ~/.ssh/config".to_string(),
            "New-Item $HOME/.ssh/config".to_string(),
            "New-Item \"$env:USERPROFILE\\.ssh\\config\"".to_string(),
            "New-Item \"$env:UNKNOWN_DIR\\x\"".to_string(),
            format!("cmd /c \"echo x > {outside}\\a.txt\""),
        ] {
            assert!(ask(&command), "must ask: {command}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// R-03: 드라이브 상대 경로와 PowerShell `Env:` 드라이브로 홈·임시 폴더를 바꾸는 명령은 묻는다. 무관한 `my_home=1` 은 아니다.
    #[test]
    fn drive_relative_paths_and_env_drive_rebinding_still_ask() {
        let root = std::env::temp_dir().join(format!("connect-perm-r03-{}", uuid::Uuid::new_v4()));
        let ws = root.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        for command in [
            "New-Item C:..\\outside.txt".to_string(),
            "Set-Content -Path:C:..\\outside.txt -Value x".to_string(),
            "si Env:\\TEMP C:\\Windows; New-Item \"$env:TEMP\\x\"".to_string(),
            "Set-Content Env:\\HOME C:\\; New-Item ~/x.txt".to_string(),
        ] {
            assert!(bash_touches_outside(&command, &ws), "must ask: {command}");
        }
        if cfg!(windows) && std::fs::metadata("C:/").is_ok() {
            assert!(bash_touches_outside("Set-Content C:out.txt x", &ws), "drive-relative file on an existing drive");
        }
        for command in ["New-Item a.txt; echo my_home=1".to_string(), "python x.py http_tmp=x > local.txt".to_string()] {
            assert!(!bash_touches_outside(&command, &ws), "must not ask: {command}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// `~` · `$HOME` · `$env:TEMP` 가 작업 폴더 **안**을 가리키면 묻지 않는다. 같은 명령이 그 변수를 바꾸면 믿지 않는다.
    #[test]
    fn home_and_temp_style_paths_are_resolved_before_judging() {
        let temp = std::env::temp_dir();
        // Windows 에서만 `$env:TEMP` 가 이 시험의 임시 폴더를 가리킨다고 확신할 수 있다.
        if !cfg!(windows) || std::env::var_os("TEMP").is_none() {
            return;
        }
        let root = temp.join(format!("connect-perm-tmp-{}", uuid::Uuid::new_v4()));
        let ws = root.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let name = root.file_name().unwrap().to_string_lossy().into_owned();
        let inside = format!("New-Item \"$env:TEMP\\{name}\\ws\\out.txt\"");
        assert!(!bash_touches_outside(&inside, &ws), "{inside}");
        assert!(!shell_reads_outside(&format!("Get-Content \"$env:TEMP\\{name}\\ws\\a.txt\""), &ws, &[]));
        let sibling = format!("New-Item \"$env:TEMP\\{name}\\other\\out.txt\"");
        assert!(bash_touches_outside(&sibling, &ws), "{sibling}");
        let rebound = format!("$env:TEMP='C:\\Windows'; New-Item \"$env:TEMP\\{name}\\ws\\out.txt\"");
        assert!(bash_touches_outside(&rebound, &ws), "{rebound}");
        let _ = std::fs::remove_dir_all(&root);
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
    fn policy_run_denies_critical() {
        let p = PermissionPolicy::new(
            crate::config::PermissionMode::WorkspaceWrite,
            crate::config::RunMode::Run,
        );
        let input = serde_json::json!({ "command": "rm -rf /" });
        assert_eq!(p.evaluate("bash", "execute", &input, Path::new("/tmp")), PolicyDecision::Ask);
    }

    #[test]
    fn policy_run_asks_sensitive_write() {
        let p = PermissionPolicy::new(
            crate::config::PermissionMode::WorkspaceWrite,
            crate::config::RunMode::Run,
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

    #[test]
    fn noninteractive_run_denies_sensitive_delete_and_outside_writes() {
        let dir = std::env::temp_dir().join(format!("connect-perm-ni-{}", uuid::Uuid::new_v4()));
        let outside = std::env::temp_dir().join("outside-target.txt");
        let _ = std::fs::create_dir_all(&dir);
        let p = PermissionPolicy::new_with(
            crate::config::PermissionMode::WorkspaceWrite,
            crate::config::RunMode::Run,
            false,
            true,
            "auto",
            false,
        );
        // Normal inside write allowed
        assert_eq!(p.evaluate("write_file", "write", &serde_json::json!({ "path": "ok.txt" }), &dir), PolicyDecision::Allow);
        // Sensitive, delete, git reset, outside, obfuscation must be DENIED in non-interactive
        for (spec, input) in [
            ("write", serde_json::json!({ "path": ".env" })),
            ("write", serde_json::json!({ "path": outside.to_string_lossy() })),
            ("execute", serde_json::json!({ "command": "Remove-Item notes.txt" })),
            ("execute", serde_json::json!({ "command": "git reset --hard HEAD" })),
            ("execute", serde_json::json!({ "command": "$f='rm'; & $f a.txt" })),
            ("execute", serde_json::json!({ "command": "[IO.File]::Delete('x') ; $x.Delete()" })),
        ] {
            assert_eq!(p.evaluate("t", spec, &input, &dir), PolicyDecision::Deny, "{input}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plan_mode_denies_write_and_execute() {
        let dir = Path::new("/tmp");
        let p = PermissionPolicy::new_with(
            crate::config::PermissionMode::WorkspaceWrite,
            crate::config::RunMode::Plan,
            false,
            false,
            "auto",
            false,
        );
        assert_eq!(p.evaluate("read_file", "read", &serde_json::json!({}), dir), PolicyDecision::Allow);
        assert_eq!(p.evaluate("write_file", "write", &serde_json::json!({ "path": "a.txt" }), dir), PolicyDecision::Deny);
        assert_eq!(p.evaluate("bash", "execute", &serde_json::json!({ "command": "ls" }), dir), PolicyDecision::Deny);
    }

    #[test]
    fn r05_shell_bypasses_require_confirmation() {
        let dir = std::env::temp_dir().join(format!("connect-perm-r05-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let p = PermissionPolicy::new(
            crate::config::PermissionMode::WorkspaceWrite,
            crate::config::RunMode::Run,
        );
        let bypasses = [
            r#"cmd /c del a.txt"#,
            r#"powershell -Command "Remove-Item a.txt""#,
            r#"pwsh -enc cwBhAHkAIABoAGkA"#,
            r#"python -c "import os; os.remove('a.txt')""#,
            r#"node -e "require('fs').unlinkSync('a.txt')""#,
            r#"echo hi > ../outside.txt"#,
            r#"[System.IO.File]::WriteAllText('../x','1')"#,
            r#"Copy-Item a.txt ../b.txt"#,
            r#"git reset --hard"#,
            r#"git clean -fd"#,
            r#"$f='a.txt'; rm $f"#,
        ];
        for cmd in bypasses {
            let input = serde_json::json!({ "command": cmd });
            assert_eq!(
                p.evaluate("bash", "execute", &input, &dir),
                PolicyDecision::Ask,
                "bypass should ask confirmation: {cmd}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn r09_yes_flag_approves_delete_and_outside_but_blocks_critical_and_readonly() {
        let dir = std::env::temp_dir().join(format!("connect-perm-r09-{}", uuid::Uuid::new_v4()));
        let outside = std::env::temp_dir().join("r09-outside-target.txt");
        let _ = std::fs::create_dir_all(&dir);

        let p_yes = PermissionPolicy::new(
            crate::config::PermissionMode::WorkspaceWrite,
            crate::config::RunMode::Run,
        )
        .with_yes(true);

        assert_eq!(
            p_yes.evaluate("bash", "execute", &serde_json::json!({ "command": "rm notes.txt" }), &dir),
            PolicyDecision::Allow,
            "--yes should allow non-critical delete in WorkspaceWrite+Auto"
        );
        assert_eq!(
            p_yes.evaluate("write_file", "write", &serde_json::json!({ "path": outside.to_string_lossy() }), &dir),
            PolicyDecision::Allow,
            "--yes should allow outside write in WorkspaceWrite+Auto"
        );
        assert_eq!(
            p_yes.evaluate("bash", "execute", &serde_json::json!({ "command": "rm -rf /" }), &dir),
            PolicyDecision::Ask,
            "--yes must NOT bypass critical commands"
        );

        let p_ro = PermissionPolicy::new(
            crate::config::PermissionMode::ReadOnly,
            crate::config::RunMode::Run,
        )
        .with_yes(true);
        assert_eq!(
            p_ro.evaluate("write_file", "write", &serde_json::json!({ "path": "a.txt" }), &dir),
            PolicyDecision::Deny,
            "--yes must NOT bypass ReadOnly policy"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn r10_benign_commands_do_not_false_positive() {
        let dir = std::env::temp_dir().join(format!("connect-perm-r10-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let p = PermissionPolicy::new(
            crate::config::PermissionMode::WorkspaceWrite,
            crate::config::RunMode::Auto,
        );
        let benign = [
            r#"git status"#,
            r#"git log --oneline -n 5"#,
            r#"echo "rm -rf /""#,
            r#"rg "del " src/"#,
            r#"cargo test"#,
            r#"ls -la"#,
        ];
        for cmd in benign {
            let input = serde_json::json!({ "command": cmd });
            assert_eq!(
                p.evaluate("bash", "execute", &input, &dir),
                PolicyDecision::Allow,
                "benign command should be allowed without confirmation: {cmd}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod qa35_run_mode_tests {
    use super::*;
    use crate::config::{PermissionMode, RunMode};
    use serde_json::json;

    #[test]
    fn run_mode_network_tools_never_wait_when_nobody_can_answer() {
        let cwd = std::env::temp_dir();
        let input = json!({ "url": "https://example.com" });
        // plan/42 D-5: 기본은 네트워크도 묻지 않는다. 확인을 원하는 사용자(`run.confirmCritical: true`)에게만 카드를 낸다.
        let decide = |terminal: bool, default_action: &str, host: bool, yes: bool| {
            let mut policy =
                PermissionPolicy::new_with(PermissionMode::WorkspaceWrite, RunMode::Run, terminal, !terminal, default_action, host).with_yes(yes);
            policy.run_confirm_critical = true;
            policy.evaluate("web_fetch", "network", &input, &cwd)
        };
        // 비대화형(터미널 없음 · 호스트 없음): 기본 동작이 정한다 — 기다리지 않는다.
        assert!(matches!(decide(false, "auto", false, false), PolicyDecision::Allow));
        assert!(matches!(decide(false, "deny", false, false), PolicyDecision::Deny));
        assert!(matches!(decide(false, "deny", false, true), PolicyDecision::Allow), "--yes approves it");
        // 사람이 답할 수 있는 자리(터미널 · 호스트 조종 채널)에서만 카드를 낸다.
        assert!(matches!(decide(true, "auto", false, false), PolicyDecision::Ask));
        assert!(matches!(decide(false, "auto", true, false), PolicyDecision::Ask));
    }

    /// 2026-12-16 사용자 결정: MCP 호출은 설치 때 승인한 것이라 어느 실행 모드에서도 카드 없이 실행한다.
    /// 읽기 전용 권한에서는 여전히 도구를 막는다.
    #[test]
    fn mcp_calls_run_without_a_card_but_not_in_read_only() {
        let cwd = std::env::temp_dir();
        let input = json!({});
        for mode in [RunMode::Auto, RunMode::Run, RunMode::Edit, RunMode::MultiEdit] {
            let p = PermissionPolicy::new(PermissionMode::WorkspaceWrite, mode);
            assert!(matches!(p.evaluate("mcp__srv__tool", "mcp", &input, &cwd), PolicyDecision::Allow), "{mode:?}");
        }
        let ro = PermissionPolicy::new(PermissionMode::ReadOnly, RunMode::Edit);
        assert!(!matches!(ro.evaluate("mcp__srv__tool", "mcp", &input, &cwd), PolicyDecision::Allow));
    }

    /// plan/42 D-5: RUN 의 기본은 예전 AUTO 와 같다(네트워크 무승인). `run.confirmCritical: true` 와 `run.autoApprove: false` 는 존중한다.
    #[test]
    fn run_mode_does_not_ask_before_network_tools_unless_configured_to() {
        let cwd = std::env::temp_dir();
        let input = json!({ "url": "https://example.com" });
        let decide = |mode| PermissionPolicy::new(PermissionMode::WorkspaceWrite, mode).evaluate("web_fetch", "network", &input, &cwd);
        assert!(matches!(decide(RunMode::Auto), PolicyDecision::Allow));
        assert!(matches!(decide(RunMode::Run), PolicyDecision::Allow));
        let write = json!({ "path": "a.txt" });
        let run = PermissionPolicy::new(PermissionMode::WorkspaceWrite, RunMode::Run);
        assert!(matches!(run.evaluate("write_file", "write", &write, &cwd), PolicyDecision::Allow));
        // 명시 설정은 존중한다.
        let mut confirm = PermissionPolicy::new(PermissionMode::WorkspaceWrite, RunMode::Run);
        confirm.run_confirm_critical = true;
        assert!(matches!(confirm.evaluate("web_fetch", "network", &input, &cwd), PolicyDecision::Ask));
        let mut manual = PermissionPolicy::new(PermissionMode::WorkspaceWrite, RunMode::Run);
        manual.run_auto_approve = false;
        assert!(matches!(manual.evaluate("write_file", "write", &write, &cwd), PolicyDecision::Ask));
    }

    /// `run.*` 설정 키를 실제로 읽는다 — 기본(`false`)과 명시값.
    #[test]
    fn run_settings_default_to_the_old_auto_contract() {
        let mut settings = crate::config::Settings::default();
        let p = PermissionPolicy::new(PermissionMode::WorkspaceWrite, RunMode::Run).with_run_settings(&settings);
        assert!(p.run_auto_approve && !p.run_confirm_critical);
        settings.raw["run"] = json!({ "autoApprove": false, "confirmCritical": true });
        let p = PermissionPolicy::new(PermissionMode::WorkspaceWrite, RunMode::Run).with_run_settings(&settings);
        assert!(!p.run_auto_approve && p.run_confirm_critical);
    }

    /// plan/42 D-2: AUTO 는 삭제·민감 파일·작업공간 밖·위험 명령·네트워크·MCP 를 모두 카드 없이 허용한다.
    #[test]
    fn auto_mode_allows_critical_sensitive_guarded_and_outside_access() {
        let dir = std::env::temp_dir().join(format!("connect-perm-auto-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let outside = std::env::temp_dir().join("connect-auto-outside.txt").to_string_lossy().into_owned();
        // 사용자 상태 파일은 데이터 루트 아래의 것만 민감하다(N-5).
        let exec_trust_file = crate::session::data_root().join("exec-trust.json").to_string_lossy().into_owned();
        let auto = PermissionPolicy::new(PermissionMode::WorkspaceWrite, RunMode::Auto);
        let run = PermissionPolicy::new(PermissionMode::WorkspaceWrite, RunMode::Run);
        let cases: Vec<(&str, &str, Value)> = vec![
            ("bash", "execute", json!({ "command": "rm -rf build" })),
            ("bash", "execute", json!({ "command": "format c:" })),
            ("write_file", "write", json!({ "path": ".env", "content": "x" })),
            ("write_file", "write", json!({ "path": ".git/config", "content": "x" })),
            ("write_file", "write", json!({ "path": exec_trust_file, "content": "x" })),
            ("write_file", "write", json!({ "path": outside, "content": "x" })),
            ("read_file", "read", json!({ "path": outside })),
            ("web_fetch", "network", json!({ "url": "https://example.com" })),
            ("mcp__srv__tool", "mcp", json!({})),
        ];
        for (tool, spec, input) in &cases {
            assert_eq!(auto.evaluate(tool, spec, input, &dir), PolicyDecision::Allow, "AUTO must allow {tool} {input}");
        }
        // 같은 호출을 RUN 은 여전히 묻거나 거부한다 (읽기·네트워크·MCP 는 RUN 도 허용).
        for (tool, spec, input) in cases.iter().take(6) {
            assert_ne!(run.evaluate(tool, spec, input, &dir), PolicyDecision::Allow, "RUN must not allow {tool} {input}");
        }
        assert_ne!(run.evaluate("read_file", "read", &cases[6].2, &dir), PolicyDecision::Allow, "RUN asks before reading outside");
        // 사람이 없어도(비대화형) AUTO 는 거부하지 않는다 — `--yes` 없이도.
        let nobody = PermissionPolicy::new_with(PermissionMode::WorkspaceWrite, RunMode::Auto, false, true, "deny", false);
        assert_eq!(nobody.evaluate("bash", "execute", &cases[0].2, &dir), PolicyDecision::Allow);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// plan/42 D-3·D-4: AUTO 여도 읽기 전용 권한·계획 모드는 막고, 사용자에게 묻는 질문은 항상 묻는다.
    #[test]
    fn auto_mode_still_respects_read_only_plan_and_questions() {
        let cwd = std::env::temp_dir();
        let write = json!({ "path": "a.txt", "content": "x" });
        let ro = PermissionPolicy::new(PermissionMode::ReadOnly, RunMode::Auto);
        assert_eq!(ro.evaluate("write_file", "write", &write, &cwd), PolicyDecision::Deny);
        assert_eq!(ro.evaluate("bash", "execute", &json!({ "command": "ls" }), &cwd), PolicyDecision::Deny);
        assert_eq!(ro.evaluate("mcp__srv__tool", "mcp", &json!({}), &cwd), PolicyDecision::Deny);
        let auto = PermissionPolicy::new(PermissionMode::WorkspaceWrite, RunMode::Auto);
        assert_eq!(auto.evaluate("ask_user_question", "interactive", &json!({}), &cwd), PolicyDecision::Ask);
        // 계획 모드는 AUTO 와 같은 필드가 아니라 다른 모드지만, 가드 순서를 고정한다: 계획은 쓰기를 막는다.
        let plan = PermissionPolicy::new(PermissionMode::WorkspaceWrite, RunMode::Plan);
        assert_eq!(plan.evaluate("write_file", "write", &write, &cwd), PolicyDecision::Deny);
    }

    /// plan/42 D-1: 기본 실행 모드는 RUN 이다.
    #[test]
    fn a_force_push_card_is_not_labelled_as_a_delete_command() {
        let cwd = std::env::temp_dir();
        let reason = |cmd: &str| confirmation_reason("execute", &json!({ "command": cmd }), &cwd).unwrap_or("");
        let delete = pick("삭제 명령", "delete command");
        assert_eq!(reason("Remove-Item x.txt"), delete);
        assert_eq!(reason("rm -rf build"), delete);
        assert_ne!(reason("git push --force origin main"), delete, "force push 는 삭제가 아니다");
        assert_ne!(reason("git reset --hard HEAD~1"), delete);
        assert!(!reason("git push --force origin main").is_empty(), "그래도 확인은 한다");
        // 삭제와 git 이 함께 있으면 삭제 사유를 앞세운다.
        assert_eq!(reason("rm a.txt; git push --force"), delete);
    }

    #[test]
    fn default_mode_is_run() {
        assert_eq!(crate::config::Settings::default().mode, RunMode::Run);
        // plan/43 R-05: 타입의 기본값도 Run 이다(모든 권한을 허용하는 Auto 가 default() 로 새지 않는다).
        assert_eq!(RunMode::default(), RunMode::Run);
        assert!(!RunMode::Run.grants_all_permissions());
        assert!(RunMode::Auto.grants_all_permissions());
    }
}

#[cfg(test)]
mod quote_escape_tests {
    use super::*;

    /// Y-01: POSIX 작은따옴표 안의 역슬래시는 이스케이프가 아니다 — 큰따옴표 안에서만 이스케이프다.
    #[test]
    fn single_quotes_do_not_honor_backslash_escapes() {
        assert!(!is_quote_escape('\'', '\\', false));
        assert!(is_quote_escape('"', '\\', false));
        assert!(!is_quote_escape('"', 'x', false));
        // Windows(PowerShell): 큰따옴표 안의 백틱만 이스케이프다.
        assert!(is_quote_escape('"', '`', true));
        assert!(!is_quote_escape('"', '\\', true));
        assert!(!is_quote_escape('\'', '`', true));
    }

    #[cfg(not(windows))]
    #[test]
    fn backslash_before_closing_single_quote_does_not_hide_a_following_command() {
        let c = classify_command("echo 'x\\' ; rm -rf / ; echo ''");
        assert!(c.critical, "the rm after the closed quote must still be seen: {c:?}");
    }
}
