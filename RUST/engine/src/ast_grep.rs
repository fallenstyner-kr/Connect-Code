//! ast-grep 도구 — 원본 `src/engine/tools/impls/AstGrep/` 의 핵심.
//!
//! `ast-grep` CLI 바이너리를 통한 구조적(AST) 코드 검색/치환.
//! - `AstGrepRunner` — 바이너리 탐색(`find_binary`), `search`, `replace`.
//! - 도구 3종: `ast_grep_search` · `ast_grep_preview`(dry-run) · `ast_grep_replace`.
//! 바이너리가 없으면 graceful degradation(설치 안내, 실행은 막지 않는다).

use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

/// 한 매치 — 원본 `AstGrepMatch`.
#[derive(Debug, Clone)]
pub struct AstGrepMatch {
    pub file: String,
    pub text: String,
    pub range: Value,
}

/// 검색 결과 — 원본 `AstGrepResult`.
#[derive(Debug, Clone)]
pub struct AstGrepResult {
    pub matches: Vec<AstGrepMatch>,
    pub total_matches: usize,
    pub truncated: bool,
    pub error: Option<String>,
}

impl AstGrepResult {
    pub fn to_value(&self) -> Value {
        json!({
            "matches": self.matches.iter().map(|m| json!({
                "file": m.file,
                "text": m.text,
                "range": m.range,
            })).collect::<Vec<_>>(),
            "totalMatches": self.total_matches,
            "truncated": self.truncated,
            "error": self.error,
        })
    }
}

/// 실행 옵션 — 원본 `AstGrepRunOptions`.
#[derive(Debug, Clone, Default)]
pub struct AstGrepRunOptions {
    pub pattern: String,
    pub lang: Option<String>,
    pub paths: Vec<String>,
    pub cwd: Option<PathBuf>,
}

/// 작업 폴더에 설치된 ast-grep — 쓰려면 승인이 필요하다 (`workspace_exec`).
pub const WORKSPACE_BINARY: &str = "node_modules/.bin/ast-grep";

/// 작업 폴더에 설치된 ast-grep 실행 파일(X-03). Windows 의 npm 은 실행할 수 없는 POSIX 셸 심(`ast-grep` — Win32
/// 오류 193)과 `ast-grep.cmd` 를 함께 만들므로, Windows 에서는 `.cmd` · `.exe` 만 본다.
pub fn workspace_binary(workspace: &Path) -> Option<PathBuf> {
    let base = workspace.join(WORKSPACE_BINARY);
    if !cfg!(windows) {
        return base.exists().then_some(base);
    }
    ["cmd", "exe"]
        .iter()
        .map(|ext| PathBuf::from(format!("{}.{ext}", base.display())))
        .find(|candidate| candidate.exists())
}

/// ast-grep 러너 — 원본 `AstGrepRunner`.
pub struct AstGrepRunner {
    /// 설정된 바이너리 경로(원본 `configuredPath`).
    configured: Option<String>,
    /// 캐시된 바이너리 경로.
    cached: Option<String>,
}

impl AstGrepRunner {
    pub fn new(configured: Option<String>) -> Self {
        AstGrepRunner {
            configured,
            cached: None,
        }
    }

    /// 바이너리 탐색 — 원본 `findBinary`.
    ///
    /// 우선순위: `configured` → `<workspace>/node_modules/.bin/ast-grep` → PATH.
    pub fn find_binary(&mut self, workspace: &Path) -> Option<String> {
        if let Some(c) = &self.cached {
            return Some(c.clone());
        }
        let found = self
            .configured
            .clone()
            .filter(|p| Path::new(p).exists())
            .or_else(|| workspace_binary(workspace).map(|p| p.to_string_lossy().into_owned()))
            .or_else(|| which("ast-grep"));
        if let Some(f) = found {
            self.cached = Some(f.clone());
            return Some(f);
        }
        None
    }

    /// 검색 — 원본 `search`. `ast-grep run -p <pattern> --json=compact`.
    pub fn search(&mut self, workspace: &Path, opts: &AstGrepRunOptions) -> AstGrepResult {
        let binary = match self.find_binary(workspace) {
            Some(b) => b,
            None => {
                return AstGrepResult {
                    matches: vec![],
                    total_matches: 0,
                    truncated: false,
                    error: Some(
                        "ast-grep binary not found — install with `npm install -D @ast-grep/cli`"
                            .into(),
                    ),
                }
            }
        };
        if let Some(bad) = flag_like_path(&opts.paths) {
            return AstGrepResult {
                matches: vec![],
                total_matches: 0,
                truncated: false,
                error: Some(format!("path must not start with '-': {bad}")),
            };
        }
        let args = search_args(opts);
        let out = run(&binary, &args, opts.cwd.as_deref().unwrap_or(workspace), REQUEST_TIMEOUT);
        match out {
            Ok(stdout) => parse_search(&stdout),
            Err(e) => AstGrepResult {
                matches: vec![],
                total_matches: 0,
                truncated: false,
                error: Some(e),
            },
        }
    }

    /// 치환 — 원본 `replace`. `ast-grep run -p <pattern> -r <rewrite> --update-all`.
    pub fn replace(
        &mut self,
        workspace: &Path,
        opts: &AstGrepRunOptions,
        rewrite: &str,
    ) -> Result<(), String> {
        let binary = match self.find_binary(workspace) {
            Some(b) => b,
            None => {
                return Err(
                    "ast-grep binary not found — install with `npm install -D @ast-grep/cli`"
                        .into(),
                )
            }
        };
        if let Some(bad) = flag_like_path(&opts.paths) {
            return Err(format!("path must not start with '-': {bad}"));
        }
        let args = replace_args(opts, rewrite);
        run(&binary, &args, opts.cwd.as_deref().unwrap_or(workspace), REQUEST_TIMEOUT)
            .map(|_| ())
    }
}

/// `search` 인자 — `run -p <pattern> --json=compact [--lang] [paths]`.
pub fn search_args(opts: &AstGrepRunOptions) -> Vec<String> {
    let mut a = vec!["run".into()];
    push_value(&mut a, "-p", "--pattern", &opts.pattern);
    a.push("--json=compact".into());
    if let Some(l) = &opts.lang {
        push_value(&mut a, "--lang", "--lang", l);
    }
    a.extend(path_args(&opts.paths));
    a
}

/// `replace` 인자 — `run -p <pattern> -r <rewrite> --update-all [--lang] [paths]`.
pub fn replace_args(opts: &AstGrepRunOptions, rewrite: &str) -> Vec<String> {
    let mut a = vec!["run".into()];
    push_value(&mut a, "-p", "--pattern", &opts.pattern);
    push_value(&mut a, "-r", "--rewrite", rewrite);
    a.push("--update-all".into());
    if let Some(l) = &opts.lang {
        push_value(&mut a, "--lang", "--lang", l);
    }
    a.extend(path_args(&opts.paths));
    a
}

/// 플래그와 값. `-` 로 시작하는 값은 `--이름=값` 한 인자로 붙여 다른 플래그로 읽히지 않게 한다.
fn push_value(args: &mut Vec<String>, short: &str, long: &str, value: &str) {
    if value.starts_with('-') {
        args.push(format!("{long}={value}"));
    } else {
        args.push(short.into());
        args.push(value.to_string());
    }
}

/// `-` 로 시작하는 경로는 플래그로 읽힌다 — 받지 않는다.
fn flag_like_path(paths: &[String]) -> Option<&String> {
    paths.iter().find(|p| p.starts_with('-'))
}

/// 경로 인자 — 비어 있으면 `.`(작업공간 전체).
fn path_args(paths: &[String]) -> Vec<String> {
    if paths.is_empty() {
        vec![".".into()]
    } else {
        paths.to_vec()
    }
}

/// `--json=compact` 출력 파싱 — 매치 배열.
fn parse_search(stdout: &str) -> AstGrepResult {
    let v: Value = match serde_json::from_str(stdout) {
        Ok(v) => v,
        Err(_) => {
            return AstGrepResult {
                matches: vec![],
                total_matches: 0,
                truncated: false,
                error: Some(format!("ast-grep output not JSON: {}", stdout.chars().take(200).collect::<String>())),
            }
        }
    };
    let arr = v.as_array().cloned().unwrap_or_default();
    let matches: Vec<AstGrepMatch> = arr
        .iter()
        .filter_map(|m| {
            Some(AstGrepMatch {
                file: m["file"].as_str()?.to_string(),
                text: m["text"].as_str().unwrap_or("").to_string(),
                range: m["range"].clone(),
            })
        })
        .collect();
    AstGrepResult {
        total_matches: matches.len(),
        matches,
        truncated: false,
        error: None,
    }
}

/// 프로세스 실행 — stdout 반환.
///
/// SH-07(코드감사 2026-12-01): `let _ = timeout;`로 타임아웃이 버려져 있었고 stdin 도
/// 상속해, `ast-grep` 바이너리가 대화형 입력을 기다리거나 끝나지 않으면 영원히 멈췄다.
/// stdin 을 격리하고 `timeout`을 실제로 적용한다 — stdout/stderr 는 배경 스레드가
/// 안전하게 비우고, 여기서는 그 결과를 `recv_timeout`으로만 기다린다.
fn run(binary: &str, args: &[String], cwd: &Path, timeout: Duration) -> Result<String, String> {
    let mut child = Command::new(binary)
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("spawn failed: {e}"))?;
    let child_id = child.id();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });
    let out = match rx.recv_timeout(timeout) {
        Ok(result) => result.map_err(|e| format!("ast-grep failed: {e}"))?,
        Err(_) => {
            crate::tools::kill_process_tree(child_id);
            return Err(format!("ast-grep timed out after {}ms", timeout.as_millis()));
        }
    };
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "ast-grep exited {}: {}",
            out.status.code().unwrap_or(-1),
            stderr.trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// PATH 에서 바이너리 탐색.
pub(crate) fn which(name: &str) -> Option<String> {
    // Windows 의 전역 npm 설치는 `ast-grep.cmd` 로 노출된다(X-03).
    let exts: &[&str] = if cfg!(windows) { &[".exe", ".cmd"] } else { &[""] };
    // `split_paths` 가 운영체제의 구분자(`;` / `:`)를 쓴다 — 예전엔 `;` 만 봐서 macOS · Linux 에서는 못 찾았다.
    let path = std::env::var_os("PATH").unwrap_or_default();
    for dir in std::env::split_paths(&path).filter(|d| !d.as_os_str().is_empty()) {
        for ext in exts {
            let p = dir.join(format!("{name}{ext}"));
            if p.exists() {
                return Some(p.to_string_lossy().into_owned());
            }
        }
    }
    None
}

/// 이 작업 폴더에서 ast-grep 을 쓸 수 있는가 — 도구 노출 판정용 (plan/09 D-2).
/// 탐색 규칙은 [`AstGrepRunner::find_binary`] 와 같다(작업 폴더 `node_modules` → PATH).
pub fn binary_available(workspace: &Path) -> bool {
    AstGrepRunner::new(None).find_binary(workspace).is_some()
}

// ---------------------------------------------------------------- 도구

/// `ast_grep_search` — 구조적 검색.
pub fn ast_grep_search(input: &Value, cwd: &Path) -> (bool, Value) {
    let opts = opts_from_input(input);
    let mut runner = AstGrepRunner::new(None);
    let r = runner.search(cwd, &opts);
    let ok = !(r.matches.is_empty() && r.error.is_some());
    (ok, r.to_value())
}

/// `ast_grep_preview` — dry-run(검색만, 치환은 안 함).
pub fn ast_grep_preview(input: &Value, cwd: &Path) -> (bool, Value) {
    let opts = opts_from_input(input);
    let mut runner = AstGrepRunner::new(None);
    let r = runner.search(cwd, &opts);
    let mut v = r.to_value();
    v["dryRun"] = json!(true);
    let ok = !(r.matches.is_empty() && r.error.is_some());
    (ok, v)
}

/// 폴더를 찾은 결과에서 키 · 비밀번호 파일의 내용은 빼고 이름만 남긴다(`grep` 과 같은 규칙, 49차 BUG-018).
/// `paths` 로 그 파일을 지정한 호출은 이미 승인을 받은 것이라 그대로 둔다.
pub fn withhold_secret_files(result: &mut Value, input: &Value, cwd: &Path) {
    let named: Vec<PathBuf> =
        input["paths"].as_array().into_iter().flatten().filter_map(|p| p.as_str()).map(|p| crate::tools::resolve(cwd, p)).collect();
    let mut withheld = std::collections::BTreeSet::new();
    let Some(matches) = result["matches"].as_array_mut() else { return };
    matches.retain(|found| {
        let file = found["file"].as_str().unwrap_or("");
        let keep = named.contains(&crate::tools::resolve(cwd, file)) || !crate::permissions::names_secret_file(file, cwd, &[]);
        if !keep {
            withheld.insert(file.replace('\\', "/"));
        }
        keep
    });
    let left = matches.len();
    if withheld.is_empty() {
        return;
    }
    result["totalMatches"] = json!(left);
    let shown: Vec<&String> = withheld.iter().take(20).collect();
    result["warning"] = json!(format!(
        "matches in {} sensitive file(s) (keys, passwords) are NOT shown: {} — pass one in `paths` to search it (the user is asked first)",
        withheld.len(),
        shown.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")
    ));
    result["skippedSensitiveFiles"] = json!(shown);
}

/// `ast_grep_replace` — 치환 적용.
pub fn ast_grep_replace(input: &Value, cwd: &Path) -> (bool, Value) {
    let opts = opts_from_input(input);
    let rewrite = input["rewrite"].as_str().unwrap_or("");
    let mut runner = AstGrepRunner::new(None);
    match runner.replace(cwd, &opts, rewrite) {
        Ok(()) => (true, json!({ "message": "Replacement applied successfully." })),
        Err(e) => (false, json!({ "error": e })),
    }
}

/// 입력 → 옵션.
fn opts_from_input(input: &Value) -> AstGrepRunOptions {
    AstGrepRunOptions {
        pattern: input["pattern"].as_str().unwrap_or("").to_string(),
        lang: input["lang"].as_str().map(|s| s.to_string()),
        paths: input["paths"]
            .as_array()
            .map(|a| a.iter().filter_map(|v| v.as_str().map(|s| s.to_string())).collect())
            .unwrap_or_default(),
        cwd: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// X-03: Windows 에서 POSIX 셸 심이 아니라 `.cmd` 를 고르고, 그것이 실제로 실행된다.
    #[cfg(windows)]
    #[test]
    fn x03_windows_picks_the_cmd_shim_and_can_run_it() {
        let dir = std::env::temp_dir().join(format!("connect-x03-{}", uuid::Uuid::new_v4().simple()));
        let bin = dir.join("node_modules").join(".bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("ast-grep"), "#!/bin/sh\necho posix\n").unwrap();
        assert!(workspace_binary(&dir).is_none(), "셸 심만 있으면 쓸 수 없다");
        std::fs::write(bin.join("ast-grep.cmd"), "@echo off\r\necho cmd-shim\r\n").unwrap();
        let found = workspace_binary(&dir).unwrap();
        assert!(found.to_string_lossy().ends_with("ast-grep.cmd"), "{found:?}");
        assert!(AstGrepRunner::new(None).find_binary(&dir).unwrap().ends_with("ast-grep.cmd"));
        let out = run(&found.to_string_lossy(), &[], &dir, Duration::from_secs(10)).unwrap();
        assert_eq!(out.trim(), "cmd-shim");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 49차 BUG-018: 폴더 검색은 비밀값 파일의 내용을 싣지 않고 이름만 알린다. 지정한 파일은 승인을 받은 것이다.
    #[test]
    fn matches_in_secret_files_are_withheld_unless_the_file_was_named() {
        let dir = std::env::temp_dir();
        let found = || json!({ "matches": [{ "file": "src/a.json", "text": "1" }, { "file": "conf/secrets.json", "text": "\"dummy\"" }], "totalMatches": 2 });
        let mut whole = found();
        withhold_secret_files(&mut whole, &json!({ "pattern": "$A" }), &dir);
        assert_eq!(whole["totalMatches"], 1);
        assert!(!whole["matches"].to_string().contains("dummy"), "{whole}");
        assert_eq!(whole["skippedSensitiveFiles"], json!(["conf/secrets.json"]));
        let mut named = found();
        withhold_secret_files(&mut named, &json!({ "pattern": "$A", "paths": ["conf/secrets.json"] }), &dir);
        assert_eq!(named["matches"].as_array().unwrap().len(), 2, "{named}");
        assert!(named.get("warning").is_none());
    }

    #[test]
    fn model_values_are_never_read_as_flags() {
        let o = AstGrepRunOptions {
            pattern: "-U".into(),
            lang: Some("--config=x".into()),
            paths: vec![],
            cwd: None,
        };
        assert_eq!(
            search_args(&o),
            vec!["run", "--pattern=-U", "--json=compact", "--lang=--config=x", "."]
        );
        let bad = AstGrepRunOptions { pattern: "x".into(), lang: None, paths: vec!["-U".into()], cwd: None };
        let mut runner = AstGrepRunner::new(None);
        let dir = std::env::temp_dir();
        assert!(runner.replace(&dir, &bad, "y").is_err());
    }

    #[test]
    fn search_args_basic() {
        let o = AstGrepRunOptions {
            pattern: "console.log($A)".into(),
            lang: None,
            paths: vec![],
            cwd: None,
        };
        let a = search_args(&o);
        assert_eq!(a, vec!["run", "-p", "console.log($A)", "--json=compact", "."]);
    }

    #[test]
    fn search_args_with_lang_and_paths() {
        let o = AstGrepRunOptions {
            pattern: "x".into(),
            lang: Some("ts".into()),
            paths: vec!["src".into(), "lib".into()],
            cwd: None,
        };
        let a = search_args(&o);
        assert_eq!(a, vec!["run", "-p", "x", "--json=compact", "--lang", "ts", "src", "lib"]);
    }

    #[test]
    fn replace_args_has_update_all() {
        let o = AstGrepRunOptions {
            pattern: "x".into(),
            lang: None,
            paths: vec![],
            cwd: None,
        };
        let a = replace_args(&o, "y");
        assert!(a.contains(&"--update-all".to_string()));
        assert!(a.contains(&"y".to_string()));
    }

    #[test]
    fn parse_search_empty() {
        let r = parse_search("[]");
        assert_eq!(r.total_matches, 0);
        assert!(r.error.is_none());
    }

    #[test]
    fn parse_search_matches() {
        let r = parse_search(
            r#"[{"file":"a.ts","text":"console.log(1)","range":{"start":{"line":1,"column":1},"end":{"line":1,"column":15}}}]"#,
        );
        assert_eq!(r.total_matches, 1);
        assert_eq!(r.matches[0].file, "a.ts");
        assert_eq!(r.matches[0].text, "console.log(1)");
    }

    #[test]
    fn parse_search_bad_json() {
        let r = parse_search("not json");
        assert!(r.error.is_some());
    }

    #[test]
    fn sh07_run_still_captures_stdout_after_the_timeout_rewrite() {
        // SH-07(코드감사 2026-12-01): `.output()` → `.spawn()` + 배경 스레드로 바꾸면서
        // stdout 을 명시적으로 `Stdio::piped()` 하지 않으면 캡처가 조용히 비게 된다 —
        // 실제 명령으로 출력이 그대로 돌아오는지 직접 확인한다.
        let (bin, args): (&str, Vec<String>) = if cfg!(windows) {
            ("cmd", vec!["/C".into(), "echo hello-from-run".into()])
        } else {
            ("sh", vec!["-c".into(), "echo hello-from-run".into()])
        };
        let out = run(bin, &args, Path::new("."), Duration::from_secs(10)).unwrap();
        assert!(out.contains("hello-from-run"), "{out}");
    }

    #[test]
    fn sh07_run_times_out_instead_of_hanging_on_a_stdin_wait() {
        // SH-07: stdin 을 상속했다면 이 명령은 입력이 올 때까지 영원히 멈췄을 것이다 —
        // 격리돼 있으면 즉시 EOF 를 받아 끝나거나, 끝나지 않는다면 timeout 안에 끊긴다.
        let (bin, args): (&str, Vec<String>) = if cfg!(windows) {
            ("powershell", vec!["-NoProfile".into(), "-Command".into(), "[Console]::In.ReadLine() | Out-Null".into()])
        } else {
            ("sh", vec!["-c".into(), "read line".into()])
        };
        let started = std::time::Instant::now();
        let _ = run(bin, &args, Path::new("."), Duration::from_secs(5));
        let elapsed = started.elapsed();
        assert!(elapsed < Duration::from_secs(10), "took {elapsed:?} — must not hang waiting for stdin");
    }

    #[test]
    fn runner_missing_binary_graceful() {
        // 존재하지 않는 설정 경로 — graceful degradation(에러, 패닉 아님).
        let mut r = AstGrepRunner::new(Some("/nonexistent/ast-grep-xyz".into()));
        let o = AstGrepRunOptions {
            pattern: "x".into(),
            lang: None,
            paths: vec![],
            cwd: None,
        };
        let res = r.search(Path::new("/tmp"), &o);
        assert!(res.error.is_some());
        assert!(res.error.as_ref().unwrap().contains("not found"));
    }

    #[test]
    fn tools_graceful_without_binary() {
        // 바이너리 없는 환경 — 도구도 에러(패닉 아님).
        let (ok, v) = ast_grep_search(&json!({ "pattern": "x" }), Path::new("/tmp"));
        // ast-grep 이 설치되어 있으면 ok, 없으면 에러 — 둘 다 패닉 아님.
        let _ = (ok, v);
        let (ok2, v2) = ast_grep_preview(&json!({ "pattern": "x", "rewrite": "y" }), Path::new("/tmp"));
        assert_eq!(v2["dryRun"], true);
        let _ = (ok2, v2);
    }
}
