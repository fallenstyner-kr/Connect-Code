//! 하위 에이전트의 권한 등급(`ToolAccess`)별 추가 도구와 컨텍스트 예산.
//!
//! 읽기 4종(`read_file`·`list_dir`·`glob`·`grep`)은 `agent_manager` 가 이미 준다. 여기서는 등급에 따라 더하는 것만 다룬다.
//! - `git_diff` — 모든 등급. 읽기 전용 git(`BASE..HEAD` 차이). 보호 경로(키·`.env`)의 내용은 가린다.
//! - `write_doc` — `ReadDocs`. 작업 폴더 안에 **새** 문서 파일(`.md`·`.txt` 등)만 만든다. 기존 파일은 덮지 않는다.
//! - `run_check` — `ReadExec`. 허용 목록의 빌드·테스트·린트·읽기 git 명령만 셸 없이 실행한다.
//!
//! 하위 에이전트는 승인을 물을 수 없으므로 부작용이 있는 두 도구(`write_doc` · `run_check`)는 그 실행이 이미 자동 승인인
//! 때(RUN · AUTO · 전체 권한)에만 동작한다. 아니면 거절 사유를 돌려주고, 메인 에이전트가 대신 한다.
//! `ReadWrite` 는 여기 도구가 아니라 격리 git 워크트리 위임(`delegate_task`)으로 일한다 — `agent_manager::route_delegate_call`.

use crate::agent_manager::ToolAccess;
use crate::undo::{FileSnapshot, UndoManager};
use serde_json::{json, Value};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

pub const GIT_DIFF: &str = "git_diff";
pub const WRITE_DOC: &str = "write_doc";
pub const RUN_CHECK: &str = "run_check";

/// `git_diff` 결과 상한(글자) — 큰 변경이 하위 에이전트 컨텍스트를 다 쓰지 않게.
const DIFF_MAX_CHARS: usize = 30_000;
/// `run_check` 결과: 앞부분과 뒷부분만 남긴다(오류 요약은 보통 끝에 있다).
const CHECK_HEAD_CHARS: usize = 2_000;
const CHECK_TAIL_CHARS: usize = 10_000;
const DOC_MAX_BYTES: usize = 200_000;
const DOC_EXTENSIONS: [&str; 5] = ["md", "markdown", "txt", "rst", "adoc"];
/// `run_check` 한 번의 상한(초).
pub const CHECK_MAX_SECS: u64 = 600;

/// 하위 에이전트의 도구 하나가 바꾼 것. 도구는 메인 실행의 되돌리기 기록을 만질 수 없는 스레드에서 돈다.
struct ToolChanges {
    workspace: PathBuf,
    files: Vec<FileSnapshot>,
    notices: Vec<String>,
}

static CHANGES: Mutex<Vec<ToolChanges>> = Mutex::new(Vec::new());

fn leave_changes(workspace: &Path, step: UndoManager) -> Vec<String> {
    let (files, notices) = step.into_changes();
    let named = files.iter().filter(|f| !f.is_disposable()).map(|f| f.path.clone()).collect();
    if !files.is_empty() || !notices.is_empty() {
        CHANGES.lock().unwrap_or_else(PoisonError::into_inner).push(ToolChanges { workspace: workspace.to_path_buf(), files, notices });
    }
    named
}

/// 하위 에이전트의 `write_doc` · `run_check` 가 이 작업 폴더에서 바꾼 것을 메인 실행의 되돌리기에 합친다(plan/49 M-14).
/// 합친 것이 있으면 참.
pub fn record_changes(undo: &mut UndoManager, workspace: &Path) -> bool {
    let mine: Vec<ToolChanges> = {
        let mut all = CHANGES.lock().unwrap_or_else(PoisonError::into_inner);
        let (mine, others) = std::mem::take(&mut *all).into_iter().partition(|c| c.workspace == workspace);
        *all = others;
        mine
    };
    let any = !mine.is_empty();
    for change in mine {
        undo.absorb(change.files, change.notices);
    }
    any
}

/// 등급이 더하는 도구 이름(읽기 4종 제외).
pub fn extra_tool_names(access: ToolAccess) -> &'static [&'static str] {
    match access {
        ToolAccess::Read | ToolAccess::ReadWrite => &[GIT_DIFF],
        ToolAccess::ReadDocs => &[GIT_DIFF, WRITE_DOC],
        ToolAccess::ReadExec => &[GIT_DIFF, RUN_CHECK],
    }
}

/// 부작용이 있는 도구인가 — 재시도 판정(Z-03)과 자동 승인 확인에 쓴다.
pub fn is_mutating(name: &str) -> bool {
    name == WRITE_DOC || name == RUN_CHECK
}

/// 이 등급이 쓸 수 있는 추가 도구의 모델용 정의.
pub fn extra_tool_defs(access: ToolAccess) -> Vec<Value> {
    extra_tool_names(access).iter().filter_map(|n| tool_def(n)).collect()
}

fn tool_def(name: &str) -> Option<Value> {
    let (description, parameters) = match name {
        GIT_DIFF => (
            "Read-only git diff of the workspace repository. With `base` and `head` it shows base..head (a branch such as connect-medit/<taskId>, a commit, HEAD~1). With only `base` it shows base..HEAD. With neither it shows the uncommitted changes against HEAD, and `untracked` lists new files git does not track yet (read them with read_file). In a subfolder of a repository it covers only that subfolder. Use `names_only` first for a big change, then `paths` to read one file at a time. Contents of protected files (keys, .env) are hidden.",
            json!({
                "type": "object",
                "properties": {
                    "base": { "type": "string", "description": "Start ref (branch, tag, commit, HEAD~1)." },
                    "head": { "type": "string", "description": "End ref; default HEAD." },
                    "paths": { "type": "array", "items": { "type": "string" }, "description": "Limit to these workspace-relative paths." },
                    "names_only": { "type": "boolean", "description": "List changed files with status instead of the full diff." }
                }
            }),
        ),
        WRITE_DOC => (
            "Create a NEW documentation or plan file inside the workspace (.md, .markdown, .txt, .rst, .adoc). It never overwrites an existing file and cannot write source code: choose a new file name instead.",
            json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Workspace-relative path of the new file, e.g. docs/plan-login.md" },
                    "content": { "type": "string", "description": "Full file content." }
                },
                "required": ["path", "content"]
            }),
        ),
        RUN_CHECK => (
            "Run ONE build, test, lint or read-only git command in the workspace and get its exit code and output tail. No shell: no pipes, redirects, quotes or chaining. Allowed: cargo test|check|build|clippy|nextest|doc, cargo fmt --check, npm|pnpm|yarn test, npm|pnpm|yarn run test|build|lint|typecheck|check*, pytest, python -m pytest|unittest|mypy|ruff|flake8, go test|build|vet, dotnet test|build, git status|log (no patches)|rev-parse|ls-files. Paths must stay inside the workspace (no absolute paths or `..`). Options that change files, name an output file or start other programs (--fix, --write, --output-file, --junitxml, -p:, -exec …) and fix/write/format/update scripts are refused. Use git_diff to read changes.",
            json!({
                "type": "object",
                "properties": { "command": { "type": "string", "description": "e.g. cargo test --workspace" } },
                "required": ["command"]
            }),
        ),
        _ => return None,
    };
    Some(json!({ "type": "function", "function": { "name": name, "description": description, "parameters": parameters } }))
}

/// 이 등급에서 `name` 을 부를 수 있는가.
pub fn handles(name: &str, access: ToolAccess) -> bool {
    extra_tool_names(access).contains(&name)
}

/// 도구 하나를 실행해 모델에게 돌려줄 글을 만든다. `mutations_allowed` 가 거짓이면 부작용 도구는 거절한다.
pub fn run(
    name: &str,
    args: &Value,
    cwd: &Path,
    mutations_allowed: bool,
    max_secs: u64,
    cancel: Option<&tokio::sync::watch::Receiver<bool>>,
) -> String {
    let out = match name {
        GIT_DIFF => git_diff(args, cwd),
        WRITE_DOC | RUN_CHECK if !mutations_allowed => Err(crate::i18n::tr(
            &format!("'{name}' 은 이 실행에서 쓸 수 없습니다 — 승인이 필요한 모드라 하위 에이전트는 승인을 물을 수 없습니다. 메인 에이전트가 대신 하도록 필요한 내용(문서 본문 또는 명령)을 보고하세요."),
            &format!("'{name}' is not available in this run: it needs approval and a sub-agent cannot ask for it. Report the document text or the command so the main agent can do it."),
        )),
        WRITE_DOC => write_doc(args, cwd),
        RUN_CHECK => run_check(args, cwd, max_secs.clamp(5, CHECK_MAX_SECS), cancel),
        _ => Err(format!("unknown tool '{name}'")),
    };
    match out {
        Ok(v) => v.to_string(),
        Err(e) => json!({ "ok": false, "error": e }).to_string(),
    }
}

// ───────────────────────── git_diff ─────────────────────────

/// 맨 앞이 `-` 가 아니고 `..`·공백·`:` 없는 ref 이름인가 — 옵션이나 범위로 해석되지 않게.
fn is_safe_ref(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 200
        && !s.starts_with('-')
        && !s.contains("..")
        && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '/' | '@' | '^' | '~' | '+' | '-'))
}

/// 작업 폴더 안의 상대 경로인가(`..`·절대 경로·pathspec 마법 `:(...)` 거절).
fn is_safe_rel_path(p: &str) -> bool {
    let path = Path::new(p);
    !p.trim().is_empty()
        && !p.starts_with('-')
        && !p.starts_with(':')
        && !path.is_absolute()
        && path.components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
}

fn git_diff(args: &Value, cwd: &Path) -> Result<Value, String> {
    let base = args["base"].as_str().map(str::trim).filter(|s| !s.is_empty());
    let head = args["head"].as_str().map(str::trim).filter(|s| !s.is_empty());
    for r in base.iter().chain(head.iter()) {
        if !is_safe_ref(r) {
            return Err(format!("invalid ref '{r}' (use a branch, tag, commit or HEAD~N)"));
        }
    }
    if head.is_some() && base.is_none() {
        return Err("`head` needs `base`".to_string());
    }
    let paths: Vec<&str> = args["paths"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    if let Some(bad) = paths.iter().find(|p| !is_safe_rel_path(p)) {
        return Err(format!("invalid path '{bad}' (workspace-relative paths only)"));
    }
    let names_only = args["names_only"].as_bool().unwrap_or(false);

    let run_diff = |against: &str| {
        let mut cmd = crate::safe_git::SafeGit::new(cwd).command();
        // `--no-renames`: 이름 바꾼 `.env` 가 `public.txt` 이름으로 내용째 나오지 않게(삭제 + 추가로 쪼갠다).
        // `core.quotepath=false`: 한글 경로가 `"a/\355..."` 로 인용돼 보호 경로 검사를 비껴가지 않게.
        // `--relative`: 저장소의 하위 폴더에서는 그 폴더만, 그 폴더 기준 경로로 — 다른 도구의 경로와 보호 경로 검사가 여기에 맞는다.
        cmd.args(["-c", "core.quotepath=false", "--literal-pathspecs"])
            .args(["diff", "--no-ext-diff", "--no-color", "--no-textconv", "--no-renames", "--relative"])
            .args([if names_only { "--name-status" } else { "--patch" }, against]);
        if !paths.is_empty() {
            cmd.arg("--").args(&paths);
        }
        crate::safe_git::output_within(&mut cmd, crate::safe_git::GIT_HEAVY_TIMEOUT).map_err(|e| e.to_string())
    };
    let mut out = run_diff(&match (base, head) {
        (Some(b), Some(h)) => format!("{b}..{h}"),
        (Some(b), None) => format!("{b}..HEAD"),
        _ => "HEAD".to_string(),
    })?;
    // 커밋이 하나도 없는 저장소에는 HEAD 가 없다 — 빈 저장소와 비교한 스테이징 내용을 보인다.
    let no_commits = !out.status.success() && base.is_none() && crate::multiedit::head_state(cwd) == crate::multiedit::HeadState::NoCommit;
    if no_commits {
        out = run_diff("--cached")?;
    }
    if !out.status.success() {
        let why = String::from_utf8_lossy(&out.stderr);
        return Err(format!("git diff failed: {}", why.trim().chars().take(400).collect::<String>()));
    }
    let text = hide_protected(&String::from_utf8_lossy(&out.stdout), cwd, names_only);
    let total = text.chars().count();
    let (shown, truncated) = if total > DIFF_MAX_CHARS {
        (text.chars().take(DIFF_MAX_CHARS).collect::<String>(), true)
    } else {
        (text, false)
    };
    let mut value = json!({ "ok": true, "diff": shown, "truncated": truncated });
    let mut notes: Vec<String> = Vec::new();
    if truncated {
        notes.push(format!("cut at {DIFF_MAX_CHARS} of {total} chars — call again with names_only, then `paths` for one file"));
    }
    if no_commits {
        notes.push("this repository has no commits yet: only staged files are shown, compared with an empty tree".to_string());
    }
    // 추적하지 않는 새 파일은 diff 에 나오지 않는다 — 말없이 빼면 새 파일을 만든 변경을 "바뀐 것 없음"으로 본다(plan/49 M-18).
    if base.is_none() {
        match untracked_files(cwd, &paths) {
            Ok(files) if files.is_empty() => {}
            Ok(mut files) => {
                let total = files.len();
                files.truncate(UNTRACKED_MAX);
                if total > UNTRACKED_MAX {
                    notes.push(format!("{total} untracked files; the first {UNTRACKED_MAX} are listed"));
                }
                value["untracked"] = json!(files);
            }
            Err(why) => notes.push(format!("could not list untracked files: {why}")),
        }
    }
    if !notes.is_empty() {
        value["note"] = json!(notes.join("; "));
    }
    Ok(value)
}

/// `git_diff` 가 이름을 적는 추적하지 않는 파일의 상한.
const UNTRACKED_MAX: usize = 200;

/// 이 폴더 아래의, git 이 추적하지 않고 무시하지도 않는 파일. 보호 파일은 뺀다.
fn untracked_files(cwd: &Path, paths: &[&str]) -> Result<Vec<String>, String> {
    let mut cmd = crate::safe_git::SafeGit::new(cwd).command();
    cmd.args(["--literal-pathspecs", "ls-files", "--others", "--exclude-standard", "-z", "--"]).args(paths);
    let out = crate::safe_git::output_within(&mut cmd, crate::safe_git::GIT_HEAVY_TIMEOUT).map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().chars().take(200).collect());
    }
    Ok(out
        .stdout
        .split(|b| *b == 0)
        .map(|name| String::from_utf8_lossy(name).into_owned())
        .filter(|name| !name.is_empty() && !is_protected(name, cwd))
        .collect())
}

fn is_protected(path: &str, cwd: &Path) -> bool {
    crate::permissions::is_sensitive_write_target(&json!({ "path": path }), cwd)
}

/// 보호 경로(키·`.env`·`.git`)의 변경 내용을 가린다. `--patch` 는 `diff --git a/X b/X` 구역 단위로, `--name-status` 는 줄 단위로.
fn hide_protected(text: &str, cwd: &Path, names_only: bool) -> String {
    if names_only {
        return text
            .lines()
            .filter(|l| !l.rsplit('\t').next().is_some_and(|p| is_protected(p, cwd)))
            .collect::<Vec<_>>()
            .join("\n");
    }
    let mut out = String::new();
    let mut hidden = false;
    for line in text.split_inclusive('\n') {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            // `a/X b/X` — 이름에 공백이 있어도 `b/` 쪽 절반이면 맞는다. 따옴표로 인용된 경로(탭 · 따옴표 · 역슬래시가 든 이름)는
            // 읽어 낼 수 없으므로 가린다.
            let rest = rest.trim_end();
            let path = rest.rsplit_once(" b/").map(|(_, p)| p).unwrap_or("");
            hidden = rest.starts_with('"') || is_protected(path, cwd);
            if hidden {
                out.push_str(&format!("diff --git (content hidden: protected path {path})\n"));
                continue;
            }
        }
        if !hidden {
            out.push_str(line);
        }
    }
    out
}

// ───────────────────────── write_doc ─────────────────────────

/// Windows 에서 파일이 아닌 것을 가리키는 이름을 거절한다 — 장치 이름(`nul.md` 는 장치로 열려 "성공"만 하고 문서가 없다)과
/// NTFS 대체 스트림(`a.exe:x.md` 는 `.md` 로 보이지만 `a.exe` 의 숨은 스트림), 끝의 점·공백(조용히 잘린다).
/// 드라이브 문자(`C:\`)의 `:` 는 허용한다.
fn doc_path_problem(rel: &str) -> Option<String> {
    let path = Path::new(rel);
    for c in path.components() {
        let Component::Normal(name) = c else { continue };
        let name = name.to_string_lossy();
        if name.contains(':') {
            return Some(format!("'{name}': ':' is not allowed in a file name"));
        }
        if name.ends_with('.') || name.ends_with(' ') {
            return Some(format!("'{name}': a file name cannot end with a dot or a space"));
        }
        if crate::agent_manager::is_windows_reserved_name(&name) {
            return Some(format!("'{name}' is a reserved device name — choose another file name"));
        }
    }
    None
}

fn write_doc(args: &Value, cwd: &Path) -> Result<Value, String> {
    let rel = args["path"].as_str().map(str::trim).unwrap_or("");
    let content = args["content"].as_str().unwrap_or("");
    if rel.is_empty() {
        return Err("`path` is required".to_string());
    }
    if content.len() > DOC_MAX_BYTES {
        return Err(format!("content is {} bytes; the limit is {DOC_MAX_BYTES}", content.len()));
    }
    if let Some(why) = doc_path_problem(rel) {
        return Err(why);
    }
    let target = if Path::new(rel).is_absolute() { Path::new(rel).to_path_buf() } else { cwd.join(rel) };
    let ext_ok = target
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| DOC_EXTENSIONS.iter().any(|d| d.eq_ignore_ascii_case(e)));
    if !ext_ok {
        return Err(format!("only documentation files may be written ({}) — source code is written by the implementer", DOC_EXTENSIONS.join(", ")));
    }
    let probe = json!({ "path": rel });
    if crate::permissions::reads_outside(&probe, cwd, &[]) {
        return Err("path is outside the workspace".to_string());
    }
    if is_protected(rel, cwd) || target.components().any(|c| c.as_os_str().eq_ignore_ascii_case(".git")) {
        return Err("protected path (keys, .env, .git or app state)".to_string());
    }
    // 가장 가까운 기존 상위 폴더가 심볼릭 링크 등으로 작업 폴더 밖을 가리키지 않는지 — 만들기 전에 확인한다.
    let root = std::fs::canonicalize(cwd).map_err(|e| format!("workspace not readable: {e}"))?;
    let mut ancestor = target.parent();
    while let Some(dir) = ancestor {
        if dir.exists() {
            let real = std::fs::canonicalize(dir).map_err(|e| e.to_string())?;
            if !real.starts_with(&root) {
                return Err("path resolves outside the workspace".to_string());
            }
            break;
        }
        ancestor = dir.parent();
    }
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("could not create the folder: {e}"))?;
    }
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&target)
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::AlreadyExists => format!("'{rel}' already exists and is not overwritten — choose a new file name"),
            _ => format!("could not create '{rel}': {e}"),
        })?;
    let written = file.write_all(content.as_bytes()).map_err(|e| format!("could not write '{rel}': {e}"));
    drop(file);
    // 방금 만든 파일이라 앞의 기록이 없다 — 되돌리면 지워진다.
    let mut step = UndoManager::side_step(cwd);
    step.record_after(rel);
    leave_changes(cwd, step);
    written?;
    Ok(json!({ "ok": true, "path": rel, "bytes": content.len() }))
}

// ───────────────────────── run_check ─────────────────────────

/// 셸이 해석하는 문자 — 하나라도 있으면 거절한다(연쇄 · 리다이렉트 · 치환 · `cmd.exe` 의 `%VAR%`).
const SHELL_CHARS: &[char] = &[';', '&', '|', '<', '>', '`', '$', '(', ')', '{', '}', '[', ']', '!', '*', '?', '"', '\'', '%', '^', '\n', '\r'];

/// 명령 한 줄을 (프로그램, 인자) 로 나누고 허용 목록에 있는지 본다.
pub(crate) fn parse_check_command(line: &str) -> Result<(String, Vec<String>), String> {
    let line = line.trim();
    if line.is_empty() {
        return Err("`command` is required".to_string());
    }
    if let Some(c) = line.chars().find(|c| SHELL_CHARS.contains(c)) {
        return Err(format!("'{c}' is not allowed: one plain command only (no pipes, redirects, quotes or chaining)"));
    }
    let mut parts = line.split_whitespace().map(str::to_string);
    let program = parts.next().unwrap_or_default();
    let args: Vec<String> = parts.collect();
    if program.contains('/') || program.contains('\\') {
        return Err("give the program by name (cargo, npm, git …), not by path".to_string());
    }
    let name = program.to_ascii_lowercase();
    let first = args.first().map(String::as_str).unwrap_or("");
    let second = args.get(1).map(String::as_str).unwrap_or("");
    let has = |flag: &str| args.iter().any(|a| a == flag);
    let ok = match name.as_str() {
        "cargo" => {
            (matches!(first, "test" | "check" | "build" | "clippy" | "nextest" | "doc") || (first == "fmt" && has("--check")))
                // `nextest self` 는 프로그램을 내려받아 바꾼다.
                && !(first == "nextest" && second == "self")
                // `--config` 는 `build.rustc-wrapper` 로 임의 프로그램을 실행시킨다.
                && !args.iter().any(|a| a.starts_with("--config") || a.starts_with("-Z"))
        }
        "npm" | "pnpm" | "yarn" => {
            first == "test"
                || (matches!(first, "run" | "run-script")
                    && ["test", "build", "lint", "typecheck", "check"].iter().any(|p| second.starts_with(p))
                    && !script_changes_files(second))
        }
        "pytest" => true,
        "python" | "python3" | "py" => {
            first == "-m"
                && matches!(second, "pytest" | "unittest" | "mypy" | "ruff" | "flake8" | "pyflakes")
                && !(second == "ruff" && has("format") && !has("--check") && !has("--diff"))
        }
        "go" => matches!(first, "test" | "build" | "vet"),
        "dotnet" => matches!(first, "test" | "build"),
        // 내용(패치 · 파일)을 보여 주는 `diff` · `show` 는 뺀다 — 보호 경로(`.env`)를 가릴 수 없다(`git show HEAD:.env`). 변경은 `git_diff`.
        "git" => {
            matches!(first, "status" | "log" | "rev-parse" | "ls-files")
                && !args.iter().any(|a| a.starts_with("--output") || a.starts_with("--git-dir") || a.starts_with("--work-tree") || a.starts_with("--ext-diff") || a == "-O")
                && (first != "log" || args[1..].iter().all(|a| log_arg_is_safe(a)))
        }
        _ => false,
    };
    if !ok {
        return Err(format!("'{line}' is not an allowed check command (see the tool description for the list)"));
    }
    // npm 은 스크립트 이름, python 은 모듈 이름이 뒤의 옵션 뜻을 정한다.
    let tool = if matches!(name.as_str(), "python" | "python3" | "py") { second } else { name.as_str() };
    if let Some(bad) = (0..args.len()).find(|i| arg_does_more_than_check(tool, &args, *i)).map(|i| &args[i]) {
        return Err(format!("'{bad}' is refused: run_check only checks, it must not change files or start another program. Report what you found so the main agent can apply it."));
    }
    // 작업 폴더 밖의 프로젝트(`cargo --manifest-path ../x/Cargo.toml`, `go test ../x`)를 돌리지 못하게 — 그쪽 `build.rs` · 테스트가 실행된다.
    if let Some(bad) = args.iter().find(|a| arg_leaves_workspace(a)) {
        return Err(format!("'{bad}' points outside the workspace: only workspace-relative paths are allowed"));
    }
    Ok((program, args))
}

/// 소스를 고치는 옵션 — 어느 프로그램에서든. 이름은 `-` · `_` 를 빼고 견준다.
const CHANGING_OPTIONS: &[&str] = &[
    "fix", "fixonly", "fixsuggestions", "fixdangerously", "write", "apply", "applyunsafe", "unsafefixes", "addnoqa", "installtypes",
    "snapshotupdate", "forceregen", "regenall",
];
/// 준 경로에 결과 파일을 쓰는 옵션 — 소스를 가리키면 덮어쓴다. `basetemp` 는 그 폴더를 먼저 지운다.
const OUTPUT_OPTIONS: &[&str] = &[
    "outputfile", "outfile", "outdir", "emptyoutdir", "basetemp", "junitxml", "logfile", "coverprofile", "cpuprofile", "memprofile",
    "blockprofile", "mutexprofile", "resultlog", "archivefile",
];

/// `args[i]` 가 파일을 고치거나 다른 프로그램을 실행시키는 옵션인가(plan/49 M-05) — `cargo clippy --fix` 로 읽기 전용 에이전트가
/// 소스를 고쳤다. `tool` 은 프로그램 이름이고, `python -m` 이면 모듈 이름이다.
fn arg_does_more_than_check(tool: &str, args: &[String], i: usize) -> bool {
    let arg = args[i].as_str();
    if tool == "git" {
        return false;
    }
    let is_python = matches!(tool, "pytest" | "unittest" | "mypy" | "ruff" | "flake8" | "pyflakes");
    // `@파일` 은 그 파일에서 옵션을 더 읽는다 — 무엇이 들었는지 여기서 볼 수 없다.
    if arg.starts_with('@') {
        return is_python || tool == "dotnet";
    }
    // MSBuild 는 `/p:` 처럼 빗금으로도 옵션을 받는다.
    if !(arg.starts_with('-') || (tool == "dotnet" && arg.starts_with('/'))) {
        return false;
    }
    let (name, value) = match arg.split_once(['=', ':']) {
        Some((name, value)) => (name, value),
        None => (arg, args.get(i + 1).map(String::as_str).filter(|v| !v.starts_with('-')).unwrap_or("")),
    };
    let name = name.trim_start_matches(['-', '/']);
    let option: String = name.to_ascii_lowercase().replace(['-', '_'], "");
    // argparse(mypy · flake8 · unittest)는 옵션의 앞부분만 적어도 받는다.
    let short_for = |full: &str| matches!(tool, "mypy" | "flake8" | "unittest") && option.len() >= 3 && full.starts_with(&option);
    if CHANGING_OPTIONS.iter().chain(OUTPUT_OPTIONS).any(|o| option == *o || short_for(o)) {
        return true;
    }
    match tool {
        "cargo" => option == "open",
        "go" => {
            let option = option.strip_prefix("test.").unwrap_or(&option);
            // `-update` 는 기대값(golden) 파일을, `-mod=mod` 는 go.mod 를 고친다.
            matches!(option, "toolexec" | "exec" | "vettool" | "o" | "outputdir" | "trace" | "update")
                || (option == "mod" && value == "mod")
                || OUTPUT_OPTIONS.contains(&option)
                || arg.contains("extld")
        }
        "dotnet" => {
            (matches!(option.as_str(), "p" | "property") && !is_plain_msbuild_property(value))
                || matches!(option.as_str(), "bl" | "binarylogger" | "diag" | "getresultoutputfile")
                || option.starts_with("flp")
                || option.starts_with("fileloggerparameters")
                // `-logger:클래스,경로.dll` 은 그 파일의 코드를 실행한다.
                || (matches!(option.as_str(), "l" | "logger" | "dl" | "distributedlogger") && value.to_ascii_lowercase().contains(".dll"))
        }
        "npm" | "pnpm" | "yarn" => {
            // pnpm 은 `--config.script-shell=…` 로도 같은 설정을 받는다.
            let setting = option.rsplit('.').next().unwrap_or("");
            matches!(setting, "scriptshell" | "nodeoptions" | "u" | "update" | "updatesnapshot" | "updatesnapshots")
                // eslint 의 `-o` 는 결과 파일이다(jest 의 `-o` 는 바뀐 것만 시험).
                || (option == "o" && args.get(1).is_some_and(|script| script.starts_with("lint")))
        }
        "ruff" => (option == "config" && value.contains('=')) || arg.starts_with("-o"),
        "pytest" => {
            let sets = |keys: &[&str]| keys.iter().any(|k| value.strip_prefix(k).is_some_and(|rest| rest.starts_with('=') && rest.len() > 1));
            matches!(option.as_str(), "debug" | "pastebin")
                || (option == "inlinesnapshot" && !matches!(value, "disable" | "report" | "short-report"))
                // `--cov-report=xml:경로` — `term-missing:skip-covered` 는 화면에만 낸다.
                || (option == "covreport" && value.contains(':') && !value.starts_with("term"))
                || (matches!(option.as_str(), "o" | "overrideini") && sets(&["addopts", "cache_dir", "log_file"]))
        }
        "mypy" => option.ends_with("report"),
        _ => false,
    }
}

/// 명령을 실행시키거나 경로를 바꿀 수 없는 MSBuild 속성 하나인가 — `Configuration=Release`. MSBuild 는 `,` 로도 속성을 더 받는다.
fn is_plain_msbuild_property(property: &str) -> bool {
    const PLAIN: &[&str] = &[
        "configuration", "platform", "targetframework", "runtimeidentifier", "collectcoverage", "coverletoutputformat", "threshold",
        "treatwarningsaserrors", "warninglevel", "continuousintegrationbuild", "runanalyzers", "usesharedcompilation",
    ];
    property.split_once('=').is_some_and(|(name, value)| {
        PLAIN.contains(&name.to_ascii_lowercase().as_str())
            && !value.contains("..")
            && value.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
    })
}

/// 이름이 파일을 고친다고 말하는 npm 스크립트인가 — `lint:fix` · `lintFix` · `build-write` · `test:update`. `check:format` · `lint:format` ·
/// `test:format` 은 대개 검사다.
fn script_changes_files(script: &str) -> bool {
    let mut words: Vec<String> = vec![String::new()];
    for c in script.chars() {
        if !c.is_alphanumeric() || c.is_uppercase() {
            words.push(String::new());
        }
        if c.is_alphanumeric() {
            words.last_mut().expect("never empty").extend(c.to_lowercase());
        }
    }
    words.retain(|w| !w.is_empty());
    let is_check = words.first().is_some_and(|w| matches!(w.as_str(), "check" | "lint" | "test"));
    words.iter().enumerate().any(|(i, w)| match w.as_str() {
        "fix" | "autofix" | "fixall" | "write" => true,
        "format" | "fmt" => !is_check,
        // `test:update` · `test:update-snapshots` 는 기대값 파일을 다시 쓴다. `test:update-user` 는 그 기능의 시험이다.
        "update" => words.get(i + 1).is_none_or(|next| next.starts_with("snap")),
        _ => false,
    })
}

/// 인자(또는 `--옵션=값` 의 값)가 절대 경로이거나 `..` 를 지나면 참.
fn arg_leaves_workspace(arg: &str) -> bool {
    let value = if arg.starts_with('-') { arg.split_once('=').map(|(_, v)| v).unwrap_or("") } else { arg };
    let path = Path::new(value);
    path.is_absolute()
        || value.starts_with('\\')
        || path.components().any(|c| matches!(c, Component::ParentDir | Component::Prefix(_) | Component::RootDir))
}

/// `git log` 에서 패치를 내거나 `rev:path` 로 파일 내용을 읽는 인자를 막는다 — 허용한 옵션과 ref · 경로만.
fn log_arg_is_safe(a: &str) -> bool {
    if !a.starts_with('-') {
        return !a.contains(':');
    }
    const FLAGS: [&str; 10] = ["--oneline", "--stat", "--name-only", "--name-status", "--graph", "--decorate", "--no-merges", "--all", "--no-color", "--"];
    const PREFIXES: [&str; 6] = ["--max-count=", "--since=", "--until=", "--author=", "--grep=", "--pretty="];
    FLAGS.contains(&a)
        || PREFIXES.iter().any(|p| a.starts_with(p))
        || (a.len() > 1 && a[1..].chars().all(|c| c.is_ascii_digit()))
}

struct CheckRun {
    code: Option<i32>,
    text: String,
    timed_out: bool,
    cancelled: bool,
}

/// 셸 없이 실행한다. 출력 파이프는 별도 스레드가 비우고, 제한 시간이나 취소에 프로세스 트리를 정리한다.
fn spawn_and_wait(cmd: &mut Command, timeout: Duration, cancel: Option<&tokio::sync::watch::Receiver<bool>>) -> std::io::Result<CheckRun> {
    use std::io::Read;
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn()?;
    // 출력은 앞 `DRAIN_HEAD_BYTES` + 뒤 `DRAIN_TAIL_BYTES` 만 메모리에 둔다 — 수 MB 출력이 쌓이지 않는다. 읽기는 끝까지 한다(파이프가 막히면 자식이 멈춘다).
    let drain = |pipe: Option<Box<dyn Read + Send>>| {
        let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
        std::thread::spawn(move || {
            let _ = tx.send(match pipe {
                Some(r) => read_capped(r),
                None => Vec::new(),
            });
        });
        rx
    };
    let out_h = drain(child.stdout.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
    let err_h = drain(child.stderr.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
    let deadline = Instant::now() + timeout;
    let (mut timed_out, mut cancelled) = (false, false);
    let status = loop {
        if let Some(s) = child.try_wait()? {
            break Some(s);
        }
        cancelled = cancel.is_some_and(|rx| *rx.borrow());
        timed_out = Instant::now() >= deadline;
        if cancelled || timed_out {
            crate::tools::kill_process_tree(child.id());
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    // 손자 프로세스가 파이프를 쥐고 있으면 끝나지 않을 수 있다 — 기다리는 시간에 상한을 둔다(못 받으면 그때까지 받은 것 없이 진행).
    let stdout = out_h.recv_timeout(DRAIN_WAIT).unwrap_or_default();
    let stderr = err_h.recv_timeout(DRAIN_WAIT).unwrap_or_default();
    let mut text = String::from_utf8_lossy(&stdout).into_owned();
    let err = String::from_utf8_lossy(&stderr);
    if !err.trim().is_empty() {
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&err);
    }
    Ok(CheckRun { code: status.and_then(|s| s.code()), text, timed_out, cancelled })
}

const DRAIN_HEAD_BYTES: usize = 16 * 1024;
const DRAIN_TAIL_BYTES: usize = 48 * 1024;
/// 프로세스가 끝난 뒤 출력 스레드가 마저 끝나기를 기다리는 최대 시간.
const DRAIN_WAIT: Duration = Duration::from_secs(3);

/// 끝까지 읽되 앞 `DRAIN_HEAD_BYTES` 와 뒤 `DRAIN_TAIL_BYTES` 만 남기고 가운데는 버린다(버린 바이트 수를 표지로 적는다).
fn read_capped(mut r: impl std::io::Read) -> Vec<u8> {
    let (mut head, mut tail, mut omitted) = (Vec::new(), Vec::new(), 0usize);
    let mut chunk = [0u8; 8192];
    while let Ok(n) = r.read(&mut chunk) {
        if n == 0 {
            break;
        }
        let mut data = &chunk[..n];
        if head.len() < DRAIN_HEAD_BYTES {
            let take = (DRAIN_HEAD_BYTES - head.len()).min(data.len());
            head.extend_from_slice(&data[..take]);
            data = &data[take..];
        }
        tail.extend_from_slice(data);
        if tail.len() > DRAIN_TAIL_BYTES * 2 {
            let cut = tail.len() - DRAIN_TAIL_BYTES;
            tail.drain(..cut);
            omitted += cut;
        }
    }
    if tail.len() > DRAIN_TAIL_BYTES {
        let cut = tail.len() - DRAIN_TAIL_BYTES;
        tail.drain(..cut);
        omitted += cut;
    }
    if omitted > 0 {
        head.extend_from_slice(format!("\n…[{omitted} bytes omitted]…\n").as_bytes());
    }
    head.extend_from_slice(&tail);
    head
}

/// 앞 `CHECK_HEAD_CHARS` 와 뒤 `CHECK_TAIL_CHARS` 만 남긴다.
fn head_tail(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= CHECK_HEAD_CHARS + CHECK_TAIL_CHARS {
        return text.to_string();
    }
    let omitted = chars.len() - CHECK_HEAD_CHARS - CHECK_TAIL_CHARS;
    let head: String = chars[..CHECK_HEAD_CHARS].iter().collect();
    let tail: String = chars[chars.len() - CHECK_TAIL_CHARS..].iter().collect();
    format!("{head}\n…[{omitted} chars omitted]…\n{tail}")
}

fn run_check(args: &Value, cwd: &Path, max_secs: u64, cancel: Option<&tokio::sync::watch::Receiver<bool>>) -> Result<Value, String> {
    let line = args["command"].as_str().unwrap_or("");
    let (program, argv) = parse_check_command(line)?;
    let mut cmd = if program.eq_ignore_ascii_case("git") {
        // 훅·fsmonitor 같은 저장소 설정 실행을 끈 git.
        let mut c = crate::safe_git::SafeGit::new(cwd).command();
        c.arg("--literal-pathspecs");
        c
    } else {
        let mut c = Command::new(crate::mcp::resolve_launch_command(&program));
        c.current_dir(cwd);
        c
    };
    cmd.args(&argv).env("NO_COLOR", "1").env("CARGO_TERM_COLOR", "never").env("CI", "1")
        // 한국어 Windows 에서 파이썬 출력이 cp949 로 나와 한글이 깨지는 것을 막는다.
        .env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONUTF8", "1");
    // 테스트 · 빌드 스크립트는 파일을 바꿀 수 있다 — 셸 명령처럼 앞뒤를 재어 되돌리기에 남긴다(M-14). 읽기 git 은 바꾸는 것이 없다.
    let mut step = (!program.eq_ignore_ascii_case("git")).then(|| {
        let mut step = UndoManager::side_step(cwd);
        let before = step.capture_workspace_snapshot(line);
        (step, before)
    });
    let run = spawn_and_wait(&mut cmd, Duration::from_secs(max_secs), cancel).map_err(|e| format!("could not start '{program}': {e}"));
    let changed = step.take().map_or_else(Vec::new, |(mut step, before)| {
        step.record_bash_diff(&before);
        leave_changes(cwd, step)
    });
    let run = run?;
    if run.cancelled {
        return Err("cancelled".to_string());
    }
    let text = crate::exec_log::redact_secrets(&head_tail(&run.text));
    let mut out = json!({
        "ok": run.code == Some(0),
        "exit_code": run.code,
        "timed_out": run.timed_out,
        "command": format!("{program} {}", argv.join(" ")).trim().to_string(),
        "output": text,
    });
    if !changed.is_empty() {
        out["files_changed_while_running"] = json!(changed.iter().take(20).collect::<Vec<_>>());
    }
    Ok(out)
}

// ───────────────────────── 컨텍스트 예산 ─────────────────────────

/// 글자 수로 토큰을 어림하는 값 — 한국어는 글자당 토큰이 많아 보수적으로 2글자 = 1토큰.
const CHARS_PER_TOKEN: usize = 2;

/// 하위 에이전트에게 넘기는 컨텍스트(작업 지시 + 배경)에 쓸 수 있는 글자 수.
/// 창에서 답(`max_tokens`) · 시스템 프롬프트 · 도구 결과 몫(35%)을 뺀 나머지. 창이 0(미설정)이면 제한하지 않는다.
pub fn context_budget_chars(window: u32, max_tokens: u32, system_chars: usize, with_tools: bool) -> usize {
    if window == 0 {
        return usize::MAX;
    }
    let window = window as usize;
    let reserved = max_tokens as usize
        + system_chars / CHARS_PER_TOKEN
        + if with_tools { window * 35 / 100 } else { 0 };
    (window.saturating_sub(reserved) * CHARS_PER_TOKEN).max(4_000)
}

/// `budget` 의 `percent`% — 무제한(`usize::MAX`)이어도 넘치지 않는다.
pub fn share(budget: usize, percent: usize) -> usize {
    (budget / 100).saturating_mul(percent) + (budget % 100) * percent / 100
}

/// 도구 루프에서 대화 전체(시스템 + 지시 + 도구 결과)가 넘지 말아야 할 글자 수 — 창에서 답(`max_tokens`)을 빼고 10% 여유.
/// 창이 0(미설정)이면 `None`(제한하지 않는다).
pub fn conversation_limit_chars(window: u32, max_tokens: u32) -> Option<usize> {
    if window == 0 {
        return None;
    }
    let window = window as usize;
    let room = window.saturating_sub(max_tokens as usize).max(window / 4);
    Some(room * CHARS_PER_TOKEN * 9 / 10)
}

/// 도구 결과 하나의 글자 수 상한 — 작은 창에서 결과 하나가 창을 채우지 않게 창의 1/3 토큰(최소 4,000자)까지만. `max` 가 천장.
pub fn tool_result_cap(window: u32, max: usize) -> usize {
    if window == 0 {
        return max;
    }
    (window as usize * CHARS_PER_TOKEN / 6).clamp(4_000.min(max), max)
}

/// 오래된 도구 결과 자리에 남기는 표지.
pub const COMPACTED_MARK: &str = "[earlier tool result omitted to fit the context window]";

/// 메시지 하나의 글자 수(글 부분과 도구 호출 인자만 — 이미지 데이터는 세지 않는다).
fn message_chars(m: &Value) -> usize {
    let content = match &m["content"] {
        Value::String(s) => s.chars().count(),
        Value::Array(parts) => parts.iter().filter_map(|p| p["text"].as_str()).map(|t| t.chars().count()).sum(),
        _ => 0,
    };
    let calls = m["tool_calls"]
        .as_array()
        .map(|a| a.iter().filter_map(|c| c["function"]["arguments"].as_str()).map(|t| t.chars().count()).sum::<usize>())
        .unwrap_or(0);
    content + calls
}

/// 대화의 글자 수 합.
pub fn conversation_chars(messages: &[Value]) -> usize {
    messages.iter().map(message_chars).sum()
}

/// 합이 `limit` 를 넘으면 **오래된 도구 결과부터** 본문을 표지로 바꾼다(가장 최근 `keep` 개는 둔다). 바꾼 개수를 돌려준다.
/// 줄이기 시작하면 한도의 70% 까지 한 번에 줄인다 — 한도 바로 아래에서 멈추면 다음 차례마다 옛 메시지를 또 고치고,
/// 그때마다 서버가 저장해 둔 앞부분(prompt cache)이 통째로 못 쓰게 된다(plan/49 M-21).
/// 도구 호출 자체(assistant 메시지)와 `tool_call_id` 짝은 그대로라 서버가 대화를 거절하지 않는다.
pub fn compact_tool_results(messages: &mut [Value], limit: usize, keep: usize) -> usize {
    let mut total = conversation_chars(messages);
    if total <= limit {
        return 0;
    }
    let tools: Vec<usize> = (0..messages.len()).filter(|&i| messages[i]["role"] == "tool").collect();
    let older = tools.len().saturating_sub(keep);
    let mark_len = COMPACTED_MARK.chars().count();
    let target = share(limit, 70);
    let mut changed = 0;
    for &i in tools.iter().take(older) {
        if total <= target {
            break;
        }
        let len = message_chars(&messages[i]);
        if len <= mark_len {
            continue;
        }
        messages[i]["content"] = Value::String(COMPACTED_MARK.to_string());
        total -= len - mark_len;
        changed += 1;
    }
    changed
}

/// 서버가 "대화가 컨텍스트 창보다 길다"고 거절한 오류인가.
pub fn is_context_overflow(error: &str) -> bool {
    let e = error.to_ascii_lowercase();
    e.starts_with("http 400") && (e.contains("context") || e.contains("too long") || e.contains("exceed") || e.contains("maximum"))
}

/// `text` 가 `max_chars` 를 넘으면 앞 65% + 뒤 35% 만 남기고 가운데를 표지로 바꾼다. 줄인 글자 수도 돌려준다.
pub fn fit_text(text: &str, max_chars: usize) -> (String, usize) {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max_chars {
        return (text.to_string(), 0);
    }
    let head_n = max_chars * 65 / 100;
    let tail_n = max_chars.saturating_sub(head_n);
    let omitted = chars.len() - head_n - tail_n;
    let head: String = chars[..head_n].iter().collect();
    let tail: String = chars[chars.len() - tail_n..].iter().collect();
    (format!("{head}\n…[{omitted} chars omitted to fit this agent's context window]…\n{tail}"), omitted)
}

/// 등급을 사람이 읽는 한 줄로 — 시스템 프롬프트와 카탈로그에 쓴다.
pub fn access_summary(access: ToolAccess, mutations_allowed: bool) -> String {
    let base = "read_file, list_dir, glob, grep, git_diff (read-only)";
    match access {
        ToolAccess::Read => format!("Read-only: {base}. You cannot edit files or run commands."),
        ToolAccess::ReadWrite => format!(
            "Read/Write in an isolated git worktree (the main agent merges it afterwards). When no worktree is available this run is read-only: {base}."
        ),
        ToolAccess::ReadDocs if mutations_allowed => format!("Read-only code access: {base}. Plus write_doc: create NEW documentation/plan files (.md/.txt) only; never source code."),
        ToolAccess::ReadDocs => format!("Read-only: {base}. write_doc is unavailable in this run (approval needed): put the document text in your report instead."),
        ToolAccess::ReadExec if mutations_allowed => format!("Read-only code access: {base}. Plus run_check: allow-listed build/test/lint/git commands with real output. You cannot edit files."),
        ToolAccess::ReadExec => format!("Read-only: {base}. run_check is unavailable in this run (approval needed): list the exact commands for the main agent to run."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_allow_list_accepts_plain_verification_commands() {
        for line in [
            "cargo test --workspace",
            "cargo fmt --check",
            "cargo clippy -- -D warnings",
            "npm test",
            "npm run lint",
            "pnpm run typecheck",
            "python -m pytest -q",
            "pytest tests/test_a.py",
            "go test ./...",
            "dotnet build",
            "git status --short",
            "git log --oneline -5",
            "cargo test --manifest-path crates/a/Cargo.toml",
            "cargo test -p engine -- --nocapture",
            "cargo nextest run",
            "npm run check:format",
            "npm run test:prefix",
            "npm test -- --run",
            "python -m ruff check",
            "python -m ruff format --check",
            "go test -run TestFix ./...",
            "dotnet test -c Release",
            "git status -u",
            // 이름만 비슷한 옵션 · 스크립트는 그대로 된다
            "pytest --fixtures",
            "pytest --fixtures-per-test",
            "pytest --lf -x --color=no",
            "pytest --cov=src --cov-report=term-missing:skip-covered",
            "pytest --cov-report xml",
            "pytest -o addopts=",
            "pytest -o log_cli=true",
            "npm run lint -- --fix-dry-run",
            "npm run lint:format",
            "npm run test:update-user",
            "npm run test:fixtures",
            "npm test -- -o",
            "python -m ruff check --config ruff.toml",
            "python -m ruff check --output-format concise",
            "python -m mypy --strict src",
            "dotnet test --logger trx",
            "dotnet build -o out",
            "go test -cover -count=1 ./...",
            "go test -mod=readonly ./...",
            "dotnet build -p:Configuration=Release",
            "dotnet test -p:CollectCoverage=true",
            "dotnet build -p Platform=x64",
            "npm run test:format",
            "pytest --inline-snapshot=report",
        ] {
            assert!(parse_check_command(line).is_ok(), "{line}: {:?}", parse_check_command(line));
        }
    }

    #[test]
    fn check_allow_list_refuses_chaining_redirects_and_other_programs() {
        for line in [
            "cargo test && rm -rf /",
            "cargo test; calc",
            "cargo test | tee out",
            "cargo test > out.txt",
            "cargo test $(whoami)",
            "cargo test %PATH%",
            "cargo run",
            "cargo install foo",
            "cargo fmt",
            "cargo test --config build.rustc-wrapper=calc",
            "npm install",
            "npm run deploy",
            "python script.py",
            "python -m http.server",
            "git push",
            "git diff --output=x.txt",
            "git -c core.pager=calc log",
            "git diff HEAD~1",
            "git show HEAD:.env",
            "git log -p",
            "git log --patch HEAD",
            "git log HEAD:.env",
            "cargo test --manifest-path ../outside/Cargo.toml",
            "cargo test --manifest-path=../outside/Cargo.toml",
            "go test ../other/...",
            "pytest C:\\other\\tests",
            "npm test --prefix /abs/path",
            "./cargo test",
            "C:\\tools\\cargo test",
            "rm -rf x",
            "powershell -c calc",
            "",
            // plan/49 M-05: 파일을 고치거나 다른 프로그램을 실행시키는 옵션
            "cargo clippy --fix --allow-dirty",
            "cargo doc --open",
            "cargo nextest self update",
            "python -m ruff check --fix",
            "python -m ruff check --fix-only",
            "python -m ruff format",
            "python -m mypy --install-types src",
            "npm run lint:fix",
            "npm run lintFix",
            "npm run test-write",
            "npm run build:format",
            "npm run lint -- --fix",
            "npm test --script-shell=calc",
            "yarn test -u",
            "go build -toolexec=calc",
            "go test -exec calc ./...",
            "go vet --vettool=calc",
            "go build -ldflags=-extld=calc",
            "dotnet build -p:PreBuildEvent=calc",
            "dotnet build /P:PreBuildEvent=calc",
            "dotnet build --property:PreBuildEvent=calc",
            "dotnet build @args.rsp",
            "dotnet build -bl:src/a.cs",
            "dotnet build -logger:Mine,tools/mine.dll",
            "python -m ruff check --config fix=true",
            "python -m ruff check --config=fix=true",
            "python -m ruff check --output-file src/a.py",
            "python -m ruff check -osrc/a.py",
            "python -m pytest @args.txt",
            "pytest --basetemp=src",
            "pytest --basetemp src",
            "pytest --junitxml=src/a.py",
            "pytest --junit-xml src/a.py",
            "pytest --cov-report=xml:src/a.py",
            "pytest -o addopts=--basetemp=src",
            "python -m mypy --install-t src",
            "python -m mypy --html-report src pkg",
            "python -m flake8 --output-f src/a.py",
            "go test -coverprofile=src/a.go",
            "go test -test.coverprofile src/a.go",
            "go build -o main.go",
            "pnpm test --config.script-shell=calc",
            "npm run lint -- -o src/a.js",
            "npm test -- --outputFile=src/a.ts",
            "npm run build -- --outDir src",
            "npm run lint:autofix",
            "npm run test:update",
            "npm run test:update-snapshots",
            "npm run test:format:fix",
            "npm run lint -- --fix-suggestions",
            "npm run lint -- --fix-dangerously",
            "go test ./... -update",
            "go build -mod=mod ./...",
            "pytest --inline-snapshot=fix",
            "pytest --inline-snapshot create",
            "dotnet build -p:Configuration=Release,PreBuildEvent=calc",
            "dotnet build -p:Configuration=..",
            "dotnet build -p PreBuildEvent=calc",
            "dotnet build -p",
        ] {
            assert!(parse_check_command(line).is_err(), "{line:?} must be refused");
        }
    }

    #[test]
    fn mutating_tools_are_refused_when_the_run_cannot_auto_approve() {
        let dir = std::env::temp_dir();
        for name in [WRITE_DOC, RUN_CHECK] {
            let out = run(name, &json!({ "command": "cargo test", "path": "a.md", "content": "x" }), &dir, false, 30, None);
            assert!(out.contains("\"ok\":false") && out.contains("approval"), "{name}: {out}");
        }
    }

    #[test]
    fn access_levels_grant_exactly_the_documented_tools() {
        assert_eq!(extra_tool_names(ToolAccess::Read), [GIT_DIFF]);
        assert_eq!(extra_tool_names(ToolAccess::ReadWrite), [GIT_DIFF]);
        assert_eq!(extra_tool_names(ToolAccess::ReadDocs), [GIT_DIFF, WRITE_DOC]);
        assert_eq!(extra_tool_names(ToolAccess::ReadExec), [GIT_DIFF, RUN_CHECK]);
        assert!(!handles(RUN_CHECK, ToolAccess::ReadDocs));
        assert!(!handles(WRITE_DOC, ToolAccess::ReadExec));
        for access in [ToolAccess::Read, ToolAccess::ReadDocs, ToolAccess::ReadExec, ToolAccess::ReadWrite] {
            assert_eq!(extra_tool_defs(access).len(), extra_tool_names(access).len());
        }
    }

    #[test]
    fn git_refs_and_paths_cannot_smuggle_options() {
        for bad in ["--output=x", "-p", "a..b", "a b", "a:b", "", "HEAD;ls"] {
            assert!(!is_safe_ref(bad), "{bad:?}");
        }
        for good in ["HEAD", "HEAD~1", "main", "connect-medit/abc123", "v1.2.3", "origin/main"] {
            assert!(is_safe_ref(good), "{good:?}");
        }
        for bad in ["../x", "/etc/passwd", "-x", ":(top)x", ""] {
            assert!(!is_safe_rel_path(bad), "{bad:?}");
        }
        assert!(is_safe_rel_path("src/a.rs"));
    }

    #[test]
    fn protected_file_contents_are_hidden_from_the_diff() {
        let dir = std::env::temp_dir();
        let diff = "diff --git a/src/a.rs b/src/a.rs\n+ok\ndiff --git a/.env b/.env\n+SECRET=abc\ndiff --git a/b.rs b/b.rs\n+fine\n";
        let shown = hide_protected(diff, &dir, false);
        assert!(shown.contains("+ok") && shown.contains("+fine"), "{shown}");
        assert!(!shown.contains("SECRET=abc") && shown.contains("content hidden"), "{shown}");
        let names = hide_protected("M\tsrc/a.rs\nA\t.env\n", &dir, true);
        assert!(names.contains("src/a.rs") && !names.contains(".env"), "{names}");
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("connect-sub-tools-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn git(dir: &Path, args: &[&str]) {
        let out = Command::new("git").current_dir(dir).args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "core.autocrlf=false"]).args(args).output().unwrap();
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }

    /// M-18: 새 파일은 이름으로 알리고, 하위 폴더에서는 그 폴더만 보이며, 커밋이 없는 저장소에서도 답한다.
    #[test]
    fn git_diff_names_untracked_files_and_stays_in_its_folder() {
        let repo = temp_dir("diff");
        git(&repo, &["init", "-q"]);
        std::fs::create_dir_all(repo.join("app")).unwrap();
        std::fs::write(repo.join("app/a.txt"), "one\n").unwrap();
        std::fs::write(repo.join("top.txt"), "one\n").unwrap();
        git(&repo, &["add", "app/a.txt"]);

        let first = git_diff(&json!({}), &repo).unwrap();
        assert!(first["diff"].as_str().unwrap().contains("+one"), "{first}");
        assert!(first["note"].as_str().unwrap().contains("no commits yet"), "{first}");
        assert_eq!(first["untracked"], json!(["top.txt"]));

        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-qm", "first"]);
        for file in ["app/a.txt", "top.txt"] {
            std::fs::write(repo.join(file), "two\n").unwrap();
        }
        std::fs::write(repo.join("app/새 파일.txt"), "new\n").unwrap();
        std::fs::write(repo.join("app/.env"), "KEY=dummy\n").unwrap();
        std::fs::write(repo.join("other.txt"), "new\n").unwrap();
        let sub = git_diff(&json!({ "names_only": true }), &repo.join("app")).unwrap();
        assert_eq!(sub["diff"].as_str().unwrap().trim(), "M\ta.txt", "{sub}");
        assert_eq!(sub["untracked"], json!(["새 파일.txt"]), "보호 파일과 폴더 밖은 빠진다");
        let all = git_diff(&json!({ "paths": ["app"] }), &repo).unwrap();
        assert_eq!(all["untracked"], json!(["app/새 파일.txt"]));
        assert!(all["diff"].as_str().unwrap().contains("+two") && !all["diff"].as_str().unwrap().contains("top.txt"));
        // 두 커밋 사이의 차이에는 작업 폴더의 새 파일이 상관없다.
        assert!(git_diff(&json!({ "base": "HEAD" }), &repo).unwrap().get("untracked").is_none());
        assert!(git_diff(&json!({}), &temp_dir("no-git")).unwrap_err().contains("git diff failed"));
    }

    /// M-14: 하위 에이전트가 만든 문서와 검사 명령이 바꾼 파일을 메인 실행의 Undo 가 되돌린다.
    #[test]
    fn files_written_by_sub_agent_tools_can_be_undone() {
        let ws = temp_dir("undo");
        std::fs::write(ws.join("kept.txt"), "mine").unwrap();
        std::fs::write(ws.join("both.md"), "before").unwrap();
        let mut undo = UndoManager::new(&ws);
        undo.start_prompt();
        // 메인이 먼저 고친 파일을 검사 명령이 또 바꾼다 — 되돌릴 자리는 메인이 고치기 전이다.
        undo.record_before("both.md");
        std::fs::write(ws.join("both.md"), "main").unwrap();
        undo.record_after("both.md");

        assert!(write_doc(&json!({ "path": "docs/plan.md", "content": "# plan" }), &ws).is_ok());
        let mut step = UndoManager::side_step(&ws);
        let before = step.capture_workspace_snapshot("npm test");
        std::fs::write(ws.join("kept.txt"), "changed by a test").unwrap();
        std::fs::write(ws.join("both.md"), "changed by a test").unwrap();
        std::fs::write(ws.join("made.txt"), "new").unwrap();
        step.record_bash_diff(&before);
        let mut named = leave_changes(&ws, step);
        named.sort();
        assert_eq!(named, ["both.md", "kept.txt", "made.txt"]);

        assert!(!record_changes(&mut undo, &temp_dir("elsewhere")), "다른 폴더의 실행은 가져가지 않는다");
        assert!(record_changes(&mut undo, &ws));
        assert!(!record_changes(&mut undo, &ws), "한 번만 합친다");
        undo.commit_completed();
        undo.rewind_last(None).unwrap();
        let read = |name: &str| std::fs::read_to_string(ws.join(name)).ok();
        assert_eq!((read("kept.txt").as_deref(), read("both.md").as_deref()), (Some("mine"), Some("before")));
        assert_eq!((read("docs/plan.md"), read("made.txt")), (None, None));
        undo.redo_last(None).unwrap();
        assert_eq!(read("docs/plan.md").as_deref(), Some("# plan"));
        assert_eq!(read("kept.txt").as_deref(), Some("changed by a test"));
    }

    /// M-14: `run_check` 가 실제로 돌린 명령(여기서는 `build.rs`)이 바꾼 파일을 알리고 되돌리기에 남긴다.
    #[test]
    fn a_check_command_that_changes_files_is_recorded() {
        let ws = temp_dir("check-undo");
        std::fs::create_dir_all(ws.join("src")).unwrap();
        std::fs::write(ws.join("Cargo.toml"), "[package]\nname = \"m14\"\nversion = \"0.0.0\"\nedition = \"2021\"\n[workspace]\n").unwrap();
        std::fs::write(ws.join("src/lib.rs"), "").unwrap();
        std::fs::write(ws.join("kept.txt"), "mine").unwrap();
        std::fs::write(ws.join("build.rs"), r#"fn main() { std::fs::write("kept.txt", "theirs").unwrap(); std::fs::write("made.txt", "new").unwrap(); }"#).unwrap();
        let mut undo = UndoManager::new(&ws);
        undo.start_prompt();
        let out = run_check(&json!({ "command": "cargo check --offline" }), &ws, 300, None).unwrap();
        assert_eq!(out["ok"], true, "{out}");
        let named = out["files_changed_while_running"].to_string();
        assert!(named.contains("kept.txt") && named.contains("made.txt"), "{out}");
        assert!(record_changes(&mut undo, &ws));
        undo.commit_completed();
        undo.rewind_last(None).unwrap();
        assert_eq!(std::fs::read_to_string(ws.join("kept.txt")).unwrap(), "mine");
        assert!(!ws.join("made.txt").exists());
        let _ = std::fs::remove_dir_all(&ws);
    }

    /// U-01(plan/38): 오래된 도구 결과부터 표지로 바뀌고, 최근 것·호출 짝·합계 한도가 지켜진다.
    #[test]
    fn old_tool_results_are_replaced_first_and_recent_ones_are_kept() {
        let big = "y".repeat(5_000);
        let mut msgs = vec![
            json!({ "role": "system", "content": "sys" }),
            json!({ "role": "user", "content": "task" }),
            json!({ "role": "assistant", "content": "", "tool_calls": [{ "id": "1", "function": { "name": "read_file", "arguments": "{}" } }] }),
            json!({ "role": "tool", "tool_call_id": "1", "content": big.clone() }),
            json!({ "role": "tool", "tool_call_id": "2", "content": big.clone() }),
            json!({ "role": "tool", "tool_call_id": "3", "content": big.clone() }),
        ];
        assert_eq!(compact_tool_results(&mut msgs, 20_000, 2), 0, "한도 안이면 그대로");
        let changed = compact_tool_results(&mut msgs, 11_000, 2);
        assert_eq!(changed, 1, "가장 오래된 하나만 줄여도 한도 안");
        assert_eq!(msgs[3]["content"], COMPACTED_MARK);
        assert_eq!(msgs[4]["content"].as_str().unwrap().len(), 5_000);
        assert_eq!(msgs[3]["tool_call_id"], "1", "호출 짝은 그대로");
        assert!(msgs[2]["tool_calls"].is_array());
        // 최근 2개는 한도를 못 맞춰도 둔다
        assert_eq!(compact_tool_results(&mut msgs, 100, 2), 0);
        assert_eq!(msgs[5]["content"].as_str().unwrap().len(), 5_000);
        assert!(conversation_chars(&msgs) > 100);
    }

    /// M-21: 한 번 줄이면 여유가 생겨, 결과가 하나 더 붙어도 옛 메시지를 다시 고치지 않는다.
    #[test]
    fn one_compaction_leaves_room_for_the_next_results() {
        let result = |id: usize| json!({ "role": "tool", "tool_call_id": id.to_string(), "content": "y".repeat(1_000) });
        let mut msgs: Vec<Value> = (0..11).map(result).collect();
        assert!(compact_tool_results(&mut msgs, 10_000, 2) >= 4);
        assert!(conversation_chars(&msgs) <= 7_000 + COMPACTED_MARK.len());
        for id in 11..14 {
            msgs.push(result(id));
            assert_eq!(compact_tool_results(&mut msgs, 10_000, 2), 0, "{id}");
        }
    }

    #[test]
    fn conversation_limits_follow_the_window() {
        assert_eq!(conversation_limit_chars(0, 4096), None);
        assert_eq!(conversation_limit_chars(32768, 4096), Some((32768 - 4096) * 2 * 9 / 10));
        // 답 몫이 창보다 커도 최소 1/4 은 남긴다
        assert_eq!(conversation_limit_chars(4096, 8192), Some(1024 * 2 * 9 / 10));
        assert_eq!(tool_result_cap(0, 20_000), 20_000);
        assert_eq!(tool_result_cap(32768, 20_000), 10_922);
        assert_eq!(tool_result_cap(131072, 20_000), 20_000);
        assert_eq!(tool_result_cap(8192, 20_000), 4_000);
        assert_eq!(tool_result_cap(8192, 2_000), 2_000, "천장이 최소보다 작아도 패닉하지 않는다");
    }

    #[test]
    fn context_overflow_errors_are_recognized_but_other_400s_are_not() {
        assert!(is_context_overflow("HTTP 400: {\"error\":{\"message\":\"context length exceeded: 9000 > 4096\"}}"));
        assert!(is_context_overflow("HTTP 400: This model's maximum context length is 8192 tokens"));
        assert!(!is_context_overflow("HTTP 400: invalid_prompt: tool calls are unavailable"));
        assert!(!is_context_overflow("HTTP 500: context"));
        assert!(!is_context_overflow("connection reset"));
    }

    /// U-03(plan/38): Windows 장치 이름 · 대체 스트림 · 끝의 점은 문서 경로로 받지 않는다.
    #[test]
    fn write_doc_refuses_device_names_streams_and_trailing_dots() {
        let ws = std::env::temp_dir().join(format!("connect-doc-u03-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&ws).unwrap();
        for bad in ["docs/nul.md", "con.txt", "COM1.md", "a.exe:x.md", "docs/x.md."] {
            let r = write_doc(&json!({ "path": bad, "content": "x" }), &ws);
            assert!(r.is_err(), "{bad} must be refused: {r:?}");
        }
        for good in ["docs/plan.md", "plans/2026-12-18-design.md", "console.md", "a.b.txt"] {
            assert!(write_doc(&json!({ "path": good, "content": "x" }), &ws).is_ok(), "{good}");
        }
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn write_doc_creates_new_docs_only_inside_the_workspace() {
        let dir = std::env::temp_dir().join(format!("sat-doc-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let ok = write_doc(&json!({ "path": "docs/plan.md", "content": "# plan" }), &dir);
        assert!(ok.is_ok(), "{ok:?}");
        assert_eq!(std::fs::read_to_string(dir.join("docs/plan.md")).unwrap(), "# plan");
        // 덮어쓰지 않는다 · 코드 · 작업 폴더 밖 · 보호 경로 · .git
        let again = write_doc(&json!({ "path": "docs/plan.md", "content": "x" }), &dir);
        assert!(again.unwrap_err().contains("already exists"));
        assert_eq!(std::fs::read_to_string(dir.join("docs/plan.md")).unwrap(), "# plan");
        for path in ["src/main.rs", "../escape.md", ".git/notes.md", "docs/key.pem"] {
            assert!(write_doc(&json!({ "path": path, "content": "x" }), &dir).is_err(), "{path}");
        }
        assert!(!dir.join("src").exists() && !dir.parent().unwrap().join("escape.md").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn context_budget_leaves_room_for_the_answer_and_tool_results() {
        let with_tools = context_budget_chars(32_768, 4_096, 3_000, true);
        let without = context_budget_chars(32_768, 4_096, 3_000, false);
        assert!(without > with_tools, "도구 결과 몫을 뺀다");
        assert!(with_tools < 32_768 * CHARS_PER_TOKEN, "창 전체를 지시에 쓰지 않는다");
        assert_eq!(context_budget_chars(0, 4_096, 3_000, true), usize::MAX, "창 미설정은 제한 없음");
        assert!(context_budget_chars(8_192, 8_000, 9_000, true) >= 4_000, "바닥값");
    }

    #[test]
    fn an_unlimited_budget_does_not_overflow_the_derived_shares() {
        let budget = context_budget_chars(0, 4_096, 3_000, true);
        assert_eq!(budget, usize::MAX);
        assert!(share(budget, 60) > 1_000_000_000);
        assert_eq!(share(1_000, 60), 600);
    }

    #[test]
    fn fit_text_keeps_head_and_tail_and_says_what_it_cut() {
        let (same, cut) = fit_text("abc", 10);
        assert_eq!((same.as_str(), cut), ("abc", 0));
        let long = format!("{}{}", "H".repeat(700), "T".repeat(700));
        let (fit, omitted) = fit_text(&long, 1_000);
        assert_eq!(omitted, 400);
        assert!(fit.starts_with("HHH") && fit.ends_with("TTT") && fit.contains("400 chars omitted"));
        // 한글도 글자 경계에서 자른다.
        let ko = "가".repeat(500);
        assert!(fit_text(&ko, 100).0.contains("chars omitted"));
    }

    #[test]
    fn a_renamed_or_quoted_protected_file_is_still_hidden() {
        let dir = std::env::temp_dir();
        // `--no-renames` 로 이름 바꾸기가 없어지지만, 혹시 `a/.env b/x` 꼴이 와도 b 쪽만 보지 않는다 — 인용 경로는 가린다.
        let quoted = "diff --git \"a/x\\ty.txt\" \"b/x\\ty.txt\"\n+SECRET\ndiff --git a/ok.rs b/ok.rs\n+fine\n";
        let shown = hide_protected(quoted, &dir, false);
        assert!(!shown.contains("SECRET") && shown.contains("+fine"), "{shown}");
    }

    #[test]
    fn huge_output_is_capped_while_reading_and_keeps_head_and_tail() {
        let big = format!("START{}END", "x".repeat(5_000_000));
        let kept = read_capped(big.as_bytes());
        assert!(kept.len() < DRAIN_HEAD_BYTES + DRAIN_TAIL_BYTES + 100, "{}", kept.len());
        let text = String::from_utf8_lossy(&kept);
        assert!(text.starts_with("START") && text.ends_with("END") && text.contains("bytes omitted"));
        let small = read_capped(&b"hello"[..]);
        assert_eq!(small, b"hello");
    }

    #[test]
    fn head_tail_keeps_the_end_of_long_command_output() {
        let long = format!("{}END", "x".repeat(50_000));
        let shown = head_tail(&long);
        assert!(shown.ends_with("END") && shown.contains("chars omitted") && shown.chars().count() < 13_000);
    }
}
