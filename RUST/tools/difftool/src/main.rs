//! A-1 차분 시험 도구 — vsix_plan/05-Rust-구현상세 §1 (함수 단위 그대로).
//!
//! 하는 일: 원본 `out/cli.js` 와 `connect-engine.exe` 에 **같은 입력**을 넣고
//! stdout·stderr·종료코드를 **줄 단위**로 나란히 놓는다. A-2 이하 검증이 여기에 매여 있다.
//!
//! 시나리오 스키마 (05 §1): `{ name, args[], env{}, stdin?, controlFileWrites[], expect:{exitCode} }`
//! 양쪽 공통 조건 (05 §1): cwd = 워크스페이스 안, CONNECT_CODE_DATA_DIR = 워크스페이스 안,
//! NO_COLOR=1 (surface.json 가 이미 강제), stdin 은 파이프 (닫기), provider 는 `stub://` 만 (네트워크 0).
//!
//! 원본 좌측은 node 로 실행한다 — 원본 트리는 **읽기 전용 기준**이고 compile 되어 있어야 한다
//! (모르는 것 — 05 §1: "착수 첫 단계로 원본 compile 상태를 확인하고 보고한다"). 이 도구는
//! 실행 시 그 파일의 존재를 확인하고 표에 적는다.

use serde_json::Value;
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// run_side 의 결과 — 05 §1 시그니처의 반환형 그대로.
#[derive(Debug)]
struct Side {
    stdout_lines: Vec<String>,
    stderr_lines: Vec<String>,
    exit_code: Option<i32>,
}

/// compare 의 결과 — 05 §1: 표 행 (원본 / Rust / 일치 여부 / 차이 첫 줄).
#[derive(Debug)]
struct Row {
    name: String,
    orig: Side,
    rust: Side,
    /// 빈칸마다 사유를 적을 수 있는 칸 (plan/정리.md §Phase2 규율).
    notes: Vec<String>,
    /// (stdout 일치, stderr 일치, 종료코드 일치)
    match_stdout: bool,
    match_stderr: bool,
    match_exit: bool,
    first_diff: Option<String>,
    expect_exit: Option<i64>,
    /// 픽스처가 기대한 출력 앵커와 그 결손 (expect.stdoutContains).
    expect_anchors: Vec<String>,
    anchor_misses: Vec<String>,
    /// `expect.exitCode` 와 다른 Rust 종료 코드가 나왔으면 기대값.
    exit_expect_miss: Option<i64>,
}

/// 픽스처 앵커가 우측(Rust) 출력에 있나 — 없으면 이름대로 결손으로 남긴다.
/// 줄 단위 부분 일치 (원본 표 규약: 앵커는 정렬·타임스탬프 없는 안정적 조각만 쓴다).
fn anchors_missing(haystack: &[String], anchors: &[String]) -> Vec<String> {
    anchors
        .iter()
        .filter(|a| !haystack.iter().any(|l| l.contains(a.as_str())))
        .cloned()
        .collect()
}

/// 두 줄이 "같다" — 05 §1: JSON 파싱 가능 줄은 파싱 후 필드 단위 (키 정렬 후 비교),
/// 파싱 불가 줄은 문자열 비교. serde_json::Value 의 Map 은 BTreeMap 이라 비교가 곧 키 정렬이다.
fn line_eq(a: &str, b: &str) -> bool {
    match (serde_json::from_str::<Value>(a), serde_json::from_str::<Value>(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => a == b,
    }
}

/// 05 §1: run_side(bin, args, env, stdin, cwd).
/// bin = 실행 파일 (node 또는 엔진 exe), args 는 그대로 전달 (node 쪽은 인자 앞에 스크립트 경로).
fn run_side(
    bin: &Path,
    args: &[String],
    env: &BTreeMap<String, String>,
    stdin: Option<&str>,
    cwd: &Path,
) -> std::io::Result<Side> {
    let mut cmd = Command::new(bin);
    cmd.args(args).current_dir(cwd).envs(env);
    // 공통 조건 (05 §1) — 시나리오 env 가 우선하도록 위에 얹는다.
    cmd.env("NO_COLOR", "1");
    cmd.env("CONNECT_CODE_DATA_DIR", cwd.join("data"));
    // 바깥에서 물려받은 로그 폴더도 끊는다 — 시나리오가 지정한 것만 따른다.
    if !env.contains_key("CONNECT_CODE_LOG_DIR") {
        cmd.env_remove("CONNECT_CODE_LOG_DIR");
    }
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn()?;

    // stdin 은 파이프 (닫기) — 쓴 뒤 닫는다.
    if let Some(text) = stdin {
        use std::io::Write;
        if let Some(mut si) = child.stdin.take() {
            let _ = si.write_all(text.as_bytes());
        }
    }
    drop(child.stdin.take());

    // stderr 를 스레드에서 읽는다 — 자식이 stderr 를 많이 쓰면 파이프가 채여서
    // 한 쪽 스레드만 읽으면 데드락 (Windows 파이프 버퍼 ~4KB).
    let stderr_handle = child.stderr.take();
    let reader = std::thread::spawn(move || {
        let mut buf = String::new();
        if let Some(mut e) = stderr_handle {
            let _ = e.read_to_string(&mut buf);
        }
        buf
    });

    let mut stdout_buf = String::new();
    if let Some(mut o) = child.stdout.take() {
        let _ = o.read_to_string(&mut stdout_buf);
    }
    let stderr_buf = reader.join().unwrap_or_default();
    let status = child.wait()?;

    Ok(Side {
        stdout_lines: split_lines(&stdout_buf),
        stderr_lines: split_lines(&stderr_buf),
        exit_code: status.code(),
    })
}

/// 격리 폴더 안의 상대 경로인가 — 빈 값 · 절대 경로 · 드라이브 접두사 · `..` 는 아니다.
fn is_contained_relative(rel: &str) -> bool {
    use std::path::Component;
    let path = Path::new(rel);
    !rel.is_empty() && path.components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
}

fn split_lines(s: &str) -> Vec<String> {
    s.split('\n').map(|l| l.trim_end_matches('\r').to_string()).collect()
}

/// 05 §1: compare(a, b) -> Row — 줄 수·순서, 필드 단위 (line_eq), 종료코드 정확히.
fn compare(name: &str, orig: Side, rust: Side, expect_exit: Option<i64>) -> Row {
    let mut first_diff = None;
    let n = orig.stdout_lines.len().max(rust.stdout_lines.len());
    let mut match_stdout = true;
    for i in 0..n {
        let a = orig.stdout_lines.get(i).map(|s| s.as_str()).unwrap_or("<없음>");
        let b = rust.stdout_lines.get(i).map(|s| s.as_str()).unwrap_or("<없음>");
        if !line_eq(a, b) {
            match_stdout = false;
            if first_diff.is_none() {
                first_diff = Some(format!("stdout L{}: 원본 `{}` ≠ Rust `{}`", i + 1, a, b));
            }
            break;
        }
    }
    // stderr 는 형식 비교의 대상이지만 원본 형식(EngineStderr.cs) 규약은 아직 미확정
    // (06-계약표 §7 "표 6 전부: A-1 첫 결과물") — 여기서는 줄 정확히 비교하고 notes 에 적는다.
    let match_stderr = orig.stderr_lines == rust.stderr_lines;
    let match_exit = orig.exit_code == rust.exit_code;
    Row {
        name: name.to_string(),
        orig,
        rust,
        notes: vec![
            "stderr 는 줄 정확히 비교 — EngineStderr.cs 형식 규약은 A-1 첫 결과물에서 확정 (06-계약표 §7)".to_string(),
        ],
        match_stdout,
        match_stderr,
        match_exit,
        first_diff,
        expect_exit,
        // 픽스처 앵커는 호출자(main) 가 채운다 — compare 는 그 정보를 모른다.
        expect_anchors: vec![],
        anchor_misses: vec![],
        exit_expect_miss: None,
    }
}

fn report(rows: &[Row], path: &Path) -> std::io::Result<()> {
    use std::io::Write;
    let mut out = Vec::new();
    writeln!(out, "# A-1 차분표 (difftool 생성물 — 재실행 가능)")?;
    writeln!(out)?;
    writeln!(out, "생성: `cargo run -p connect-difftool` · 계획: 05-Rust-구현상세 §1 · 표 규율: 빈칸마다 사유 (plan/정리.md §Phase2)")?;
    writeln!(out)?;
    writeln!(
        out,
        "| 시나리오 | 원본 (줄/exit) | Rust (줄/exit) | stdout 일치 | stderr 일치 | 종료코드 일치 | expect.exit | 픽스처 앵커 (충족/전체) | 차이 첫 줄 |"
    )?;
    writeln!(out, "|---|---|---|---|---|---|---|---|---|")?;
    for r in rows {
        writeln!(
            out,
            "| {} | {}줄 / {} | {}줄 / {} | {} | {} | {} | {} | {}/{} | {}",
            r.name,
            r.orig.stdout_lines.len(),
            r.orig.exit_code.map(|c| c.to_string()).unwrap_or_else(|| "—".into()),
            r.rust.stdout_lines.len(),
            r.rust.exit_code.map(|c| c.to_string()).unwrap_or_else(|| "—".into()),
            r.match_stdout,
            r.match_stderr,
            r.match_exit,
            r.expect_exit.map(|c| c.to_string()).unwrap_or_else(|| "—".into()),
            r.expect_anchors.len() - r.anchor_misses.len(),
            r.expect_anchors.len(),
            r.first_diff.clone().unwrap_or_else(|| "".into()),
        )?;
    }
    writeln!(out)?;
    writeln!(out, "## 비고 (빈칸 사유 포함)")?;
    for r in rows {
        for n in &r.notes {
            writeln!(out, "- {}: {}", r.name, n)?;
        }
    }
    std::fs::write(path, out)?;
    Ok(())
}

const USAGE: &str = "usage: connect-difftool <scenario.json>… [--orig <원본 cli.js>] [--engine <connect-engine.exe>] [--report <md>]
  --help, -h   이 도움말";

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.iter().any(|a| a == "--help" || a == "-h") {
        println!("{USAGE}");
        return Ok(());
    }
    let mut scenarios: Vec<PathBuf> = Vec::new();
    let mut orig_cli: Option<PathBuf> = None;
    let mut engine: Option<PathBuf> = None;
    let mut report_path: Option<PathBuf> = None;
    let mut i = 0;
    while i < argv.len() {
        match argv[i].as_str() {
            flag @ ("--orig" | "--engine" | "--report") => {
                // 값이 없으면 패닉하지 않고 사용법을 보인다 (35차 QA BUG-047).
                i += 1;
                let Some(value) = argv.get(i) else {
                    eprintln!("connect-difftool: {flag} 에 값이 필요합니다.
{USAGE}");
                    std::process::exit(2);
                };
                let value = PathBuf::from(value);
                match flag {
                    "--orig" => orig_cli = Some(value),
                    "--engine" => engine = Some(value),
                    _ => report_path = Some(value),
                }
            }
            flag if flag.starts_with("--") => {
                eprintln!("connect-difftool: 알 수 없는 옵션 {flag}
{USAGE}");
                std::process::exit(2);
            }
            s => scenarios.push(PathBuf::from(s)),
        }
        i += 1;
    }
    if scenarios.is_empty() {
        eprintln!("{USAGE}");
        std::process::exit(2);
    }
    // 기본 엔진 경로: 워크스페이스 실측 경로 (RUST/target/debug/connect-engine.exe).
    let engine = engine.unwrap_or_else(|| {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/connect-engine.exe")
    });
    let report_path = report_path.unwrap_or_else(|| {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../vsix_plan/A1-차분표.md")
    });

    // 원본 좌측 확인 (05 §1 "모르는 것" — 착수 첫 단계로 확인하고 보고한다).
    let orig_available = orig_cli.as_ref().map(|p| p.is_file()).unwrap_or(false);
    if !orig_available {
        eprintln!(
            "[difftool] 원본 좌측 실행 불가 — --orig <원본 out/cli.js> 가 없고 확인 안 됨 (compile 상태 미확인). 우측만 돌리고 표에 사유를 남긴다."
        );
    }

    struct TempDirGuard(PathBuf);
    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    let mut rows: Vec<Row> = Vec::new();
    for (idx, sc) in scenarios.iter().enumerate() {
        let raw = std::fs::read_to_string(sc)?;
        let v: Value = serde_json::from_str(&raw)?;
        let name = v["name"].as_str().unwrap_or("(무명)").to_string();
        let args: Vec<String> = v["args"]
            .as_array()
            .map(|a| a.iter().filter_map(|x| x.as_str()).map(String::from).collect())
            .unwrap_or_default();
        let env: BTreeMap<String, String> = v["env"]
            .as_object()
            .map(|o| {
                o.iter()
                    .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                    .collect()
            })
            .unwrap_or_default();
        let stdin = v["stdin"].as_str().map(String::from);
        let expect_exit = v["expect"]["exitCode"].as_i64();

        // 격리 임시 cwd — 소스 트리(RUST/tools/difftool/scenarios/data)에 파일을 남기지 않는다 (R-23).
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let cwd = std::env::temp_dir().join(format!(
            "connect-difftool-run-{}-{}-{}",
            std::process::id(),
            idx,
            nanos
        ));
        let _cwd_guard = TempDirGuard(cwd.clone());
        std::fs::create_dir_all(cwd.join("data"))?;

        // controlFileWrites: 실행 전에 시나리오가 준 파일을 쓴다 (조종 파일 경로).
        if let Some(writes) = v["controlFileWrites"].as_array() {
            for w in writes {
                let rel = w["path"].as_str().unwrap_or("control.json");
                // plan/41 Q-49: 시나리오 파일이 격리 폴더 밖(`..` · 절대 경로)에 쓰지 못하게 한다.
                if !is_contained_relative(rel) {
                    return Err(format!("시나리오 {name}: controlFileWrites 경로가 격리 폴더 밖을 가리킵니다 ({rel})").into());
                }
                let p = cwd.join(rel);
                let content = w["content"].as_str().unwrap_or("{}");
                std::fs::write(&p, content)?;
            }
        }

        let rust_side = run_side(&engine, &args, &env, stdin.as_deref(), &cwd)?;

        let orig_side = if orig_available {
            let cli = orig_cli.clone().unwrap();
            // 원본은 node 로 부른다: node <cli.js> <args 그대로>
            let mut full = vec![cli.to_string_lossy().to_string()];
            full.extend(args.iter().cloned());
            run_side(Path::new("node"), &full, &env, stdin.as_deref(), &cwd)?
        } else {
            Side { stdout_lines: vec![], stderr_lines: vec![], exit_code: None }
        };

        let anchors: Vec<String> = v["expect"]["stdoutContains"]
            .as_array()
            .map(|a| a.iter().filter_map(|x| x.as_str()).map(String::from).collect())
            .unwrap_or_default();
        let anchor_misses = anchors_missing(&rust_side.stdout_lines, &anchors);
        let mut row = compare(&name, orig_side, rust_side, expect_exit);
        row.expect_anchors = anchors;
        row.anchor_misses = anchor_misses;
        for m in &row.anchor_misses {
            row.notes.push(format!("픽스처 앵커 누락: {m}"));
        }
        if !orig_available {
            row.match_stdout = false;
            row.match_stderr = false;
            row.match_exit = false;
            row.notes
                .push("원본 좌측 미실행 (--orig 없음/compile 미확인) — 우측 출력만 기록".to_string());
        }
        if let Some(e) = expect_exit {
            if row.rust.exit_code != Some(e as i32) {
                row.notes
                    .push(format!("Rust 종료코드가 expect.exitCode {} 와 다르다", e));
                // plan/43 R-30: 노트로만 남기면 종료 코드가 0 이라 CI 가 놓친다 — 아래에서 실패로 센다.
                row.exit_expect_miss = Some(e);
            }
        }
        rows.push(row);
    }

    report(&rows, &report_path)?;
    println!("difftool: {}행 → {}", rows.len(), report_path.display());
    let mut anchor_failures = 0;
    for r in &rows {
        println!(
            "  {} : stdout={} stderr={} exit={} anchors={} {}",
            r.name,
            r.match_stdout,
            r.match_stderr,
            r.match_exit,
            r.expect_anchors.len() - r.anchor_misses.len(),
            r.first_diff.as_deref().unwrap_or("")
        );
        for m in &r.anchor_misses {
            anchor_failures += 1;
            println!("    {} : 픽스처 앵커 누락 — {}", r.name, m);
        }
        if let Some(e) = r.exit_expect_miss {
            anchor_failures += 1;
            println!("    {} : 종료 코드가 expect.exitCode {} 와 다르다 ({:?})", r.name, e, r.rust.exit_code);
        }
    }
    // 종료 코드 — 픽스처가 기대한 앵커가 하나라도 없으면 1 (표가 아니라 코드가 잡는다).
    if anchor_failures > 0 {
        std::process::exit(1);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// plan/41 Q-49: 시나리오의 `controlFileWrites` 는 격리 폴더 밖으로 나가지 못한다.
    #[test]
    fn control_file_paths_must_stay_inside_the_isolated_folder() {
        assert!(is_contained_relative("control.json"));
        assert!(is_contained_relative("data/control.json"));
        assert!(!is_contained_relative(""));
        assert!(!is_contained_relative("../outside.txt"));
        assert!(!is_contained_relative("data/../../x"));
        assert!(!is_contained_relative("/etc/passwd"));
        assert!(!is_contained_relative("C:\\Windows\\x.txt") || cfg!(not(windows)));
    }

    #[test]
    fn json_lines_compare_by_fields_not_text() {
        // 키 순서가 달라도 같다 (serde_json Map = BTreeMap → 키 정렬 비교).
        assert!(line_eq(r#"{"a":1,"b":2}"#, r#"{"b":2,"a":1}"#));
        assert!(!line_eq(r#"{"a":1}"#, r#"{"a":2}"#));
    }

    #[test]
    fn fixture_anchors_are_checked_against_the_rust_side() {
        let hay = vec![
            r#"{"ok":true,"status":200}"#.to_string(),
            "plain line".to_string(),
        ];
        assert!(anchors_missing(&hay, &["\"ok\":true".to_string()]).is_empty());
        assert_eq!(
            anchors_missing(&hay, &["\"ok\":false".to_string()]),
            vec!["\"ok\":false".to_string()]
        );
        // 앵커가 없으면 검사할 것이 없는 것 — 실패가 아니다.
        assert!(anchors_missing(&hay, &[]).is_empty());
    }

    #[test]
    fn unparsable_lines_compare_as_text() {
        assert!(line_eq("plain text", "plain text"));
        assert!(!line_eq("plain", "plain "));
        // 한 쪽만 JSON 이면 문자열 비교로 떨어진다.
        assert!(!line_eq(r#"{"a":1}"#, "not json"));
    }

    #[test]
    fn compare_flags_first_diff_and_exit() {
        let a = Side { stdout_lines: vec!["x".into(), "y".into()], stderr_lines: vec![], exit_code: Some(0) };
        let b = Side { stdout_lines: vec!["x".into(), "z".into()], stderr_lines: vec![], exit_code: Some(1) };
        let row = compare("t", a, b, Some(0));
        assert!(!row.match_stdout);
        assert!(row.first_diff.unwrap().contains("L2"));
        assert!(!row.match_exit);
        assert!(row.match_stderr);
    }
}
