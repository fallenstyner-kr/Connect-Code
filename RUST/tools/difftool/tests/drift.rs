//! C-10 드리프트 시험 — vsix_plan/03-Phase-C-VSCode.md §3 row 10 (언어: Rust, 계획 등재 그대로).
//!
//! "수정 허용 2곳(분기 1 + 프록시 1) 을 뺀 전 파일이 기준선 커밋과 같다."
//! 계획 §4 의 규칙은 **바이트 동일** 이다 — 그래서 사본을 원본 워킹 트리 파일과 바이트로 비교한다.
//! (git ls-tree blob 해시로 판정하면 안 된다: 원본 저장소는 .gitattributes 로 LF 정규화하고
//!  core.autocrlf=true 라서 저장 blob 해시가 워킹 바이트와 다르다 — 실측으로 확인.)
//! 기준선 커밋은 `RUST/source-revision.md` 에 적힌 값이고, 원본 워킹이 그 커밋과 같은지는
//! `git rev-parse`/`git status --porcelain` 으로 확인한다 (읽기 전용 — 원본에 쓰지 않는다).
//!
//! 허용 목록 (계획 §4 + 그 시험):
//!   - `src/engine/runtime/createRuntimeEnvironment.ts` — 분기 1곳
//!   - `src/engine/runtime/RustRuntimeProxy.ts` — 새 파일
//!   - `test/rust-runtime-proxy.test.ts` — 그 시험
//!   - `scripts/build-vsix.mjs` — wiring-03-04 분기 1곳 (stage3 엔트리포인트 → stage4 도구, 2026-11-19 — 계획 04 §2 "vsce 폴백 유지" 의 스위치 자리)
//!
//! 원본 저장소가 이 머신에 없으면 시험은 건너뛴다 (건너뜀을 실패로 꾸미지 않는다 — 사유를 적는다).

use std::path::{Path, PathBuf};
use std::process::Command;

const ORIGINAL: &str = match option_env!("CONNECT_ORIGINAL_REPO") {
    Some(p) => p,
    None => "D:/0.Mac_backup/CONNECT-Code_GUI",
};

/// 사본 루트 (crate 루트 `tools/difftool` 에서 두 단계 위 `wrapper/vscode`).
fn copy_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap() // tools/
        .parent() // RUST/
        .unwrap()
        .join("wrapper")
        .join("vscode")
}

fn git(args: &[&str], repo: &str) -> Option<String> {
    let out = Command::new("git").arg("-C").arg(repo).args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// `RUST/source-revision.md` 에 적힌 기준선 커밋 — 문서가 정본이라 문서에서 읽는다.
fn baseline_commit() -> Option<String> {
    let md = copy_root().parent()?.parent()?.join("source-revision.md");
    let text = std::fs::read_to_string(md).ok()?;
    let line = text.lines().find(|l| l.contains("**커밋**:"))?;
    let hash = line.split('`').nth(1)?;
    Some(hash.to_string())
}

fn walk(dir: &Path, skip: &[&str], out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if skip.contains(&name.as_str()) {
            continue;
        }
        let p = e.path();
        if p.is_dir() {
            walk(&p, skip, out);
        } else {
            out.push(p);
        }
    }
}

#[test]
fn copied_files_match_the_baseline_commit_except_the_allowed_two() {
    let root = copy_root();
    assert!(root.is_dir(), "사본 루트가 있어야 한다: {}", root.display());
    if !Path::new(ORIGINAL).is_dir() {
        eprintln!("건너뜀: 원본 저장소 없음 ({ORIGINAL}) — 이 머신에서는 드리프트 비교를 못 한다.");
        return;
    }
    let Some(commit) = baseline_commit() else {
        eprintln!("건너뜀: source-revision.md 에 기준선 커밋이 없다.");
        return;
    };

    // 허용 2곳 + 그 시험 (계획 §4).
    let allowed: &[&str] = &[
        "src/engine/runtime/createRuntimeEnvironment.ts",
        "src/engine/runtime/RustRuntimeProxy.ts",
        "test/rust-runtime-proxy.test.ts",
        "scripts/build-vsix.mjs", // wiring-03-04: stage3 엔트리포인트의 stage4 도구 분기 (connect-vsixpack)
    ];

    // 1) 원본 워킹 트리가 기준선 커밋과 같아야 비교가 성립한다 (읽기 전용 확인).
    let Some(head) = git(&["rev-parse", "HEAD"], ORIGINAL) else {
        eprintln!("건너뜀: git rev-parse 실패 — 원본이 git 저장소가 아니다.");
        return;
    };
    if !head.trim().starts_with(&commit) {
        eprintln!(
            "건너뜀: 원본 HEAD가 기준선 커밋({})이 아니다 ({}). 계획 §4 대로 사본을 통째로 다시 받고 2곳만 다시 얹어야 한다.",
            commit,
            head.trim()
        );
        return;
    }
    let status = git(&["status", "--porcelain"], ORIGINAL).expect("git status");
    let dirty: Vec<&str> = status
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .filter(|l| !allowed.iter().any(|a| l.ends_with(a)))
        .collect();
    assert!(dirty.is_empty(), "원본 워킹이 기준선 커밋과 다르다 (허용 2곳 밖): {dirty:?}");

    // 2) 사본 파일 하나하나를 원본 워킹 바이트와 비교한다 (계획 §4 의 "바이트 동일").
    let mut files = Vec::new();
    walk(&root, &["node_modules", "out", ".connect-code", "LOG"], &mut files);
    assert!(!files.is_empty(), "사본이 비어 있다");

    let mut drifted = Vec::new();
    let mut new_files = Vec::new();
    for f in &files {
        let relpath = f.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/");
        if allowed.contains(&relpath.as_str()) {
            continue;
        }
        let original_path = Path::new(ORIGINAL).join(&relpath);
        if !original_path.exists() {
            new_files.push(relpath);
            continue;
        }
        let a = std::fs::read(f).unwrap_or_default();
        let b = std::fs::read(&original_path).unwrap_or_default();
        if a != b {
            drifted.push(relpath);
        }
    }
    assert!(drifted.is_empty(), "원본과 바이트가 다른 파일 (허용 2곳 밖): {drifted:?}");
    assert!(new_files.is_empty(), "원본에 없는 파일이 사본에 있다 (허용 2곳 밖): {new_files:?}");
}
