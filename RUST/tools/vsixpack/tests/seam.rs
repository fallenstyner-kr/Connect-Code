// wiring-03-04 시름 시험 — stage 3 문서 엔트리포인트 → stage 4 도구 실제 호출.
//
// 계획 04 §2: "Rust 도구가 .vsix 를 만들어 내고 ... vsce 폴백은 남긴다".
// 사본 `scripts/build-vsix.mjs` (drift 허용 목록에 등재 — source-revision.md) 의 분기가 그 자리다 —
// `CONNECT_CODE_RUST_VSIXPACK` 이 있으면 stage 4 도구(connect-vsixpack), 없으면 vsce 폴백 (C-6 방식).
//
// 시험이 하는 일: 엔트리포인트를 **스위치를 켜서 실제로 돌린다** (--skip-check, compile 은
// node_modules 로 동작 — 실측). 스크립트가 커맨드를 stdout 에 찍으므로 (`  $ ...`),
// connect-vsixpack 호출 줄이 그 자리에서 관찰된다. 폴백 경로는 실행하지 않고 텍스트로 고정
// (vsce 는 devDep 폴백 — 계획 §2 그대로).
//
// 산출물: 스크립트가 만든 .vsix 는 시험이 지운다 — D-6(패키징 실행) 은 AGENTS.md §12 게이트
// 그대로 미실행이어야 하므로 산출물을 남기지 않는다.

use std::path::PathBuf;
use std::process::Command;

fn copy_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent() // tools/
        .unwrap()
        .parent() // RUST/
        .unwrap()
        .join("wrapper")
        .join("vscode")
}

/// 무겁다 (tsc compile + 조립 ≈ 6분) — 기본 스위트에서는 #[ignore].
/// 2026-11-19 실측 통과 (cargo test -p connect-vsixpack --test seam -- --include-ignored, 384s).
#[test]
#[ignore = "엔트리포인트 실跑 (tsc + 조립 ≈ 6분) — --include-ignored 로 돌린다"]
fn stage3_entrypoint_invokes_the_stage4_tool_when_the_switch_is_on() {
    let root = copy_root();
    assert!(root.join("scripts").join("build-vsix.mjs").is_file(), "엔트리포인트 스크립트");

    let out = Command::new("node")
        .arg("scripts/build-vsix.mjs")
        .arg("--skip-check")
        .current_dir(&root)
        .env("CONNECT_CODE_RUST_VSIXPACK", env!("CARGO_BIN_EXE_connect-vsixpack"))
        .output()
        .expect("엔트리포인트 실행");
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        out.status.success(),
        "엔트리포인트 exit: {:?}\nstdout: {stdout}\nstderr: {}",
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
    );
    // 관찰: 스크립트가 실행 커맨드를 그대로 찍는다 — 그 줄에 stage 4 도구가 있어야 한다.
    assert!(
        stdout.contains("connect-vsixpack") || stdout.contains("connect_vsixpack"),
        "connect-vsixpack 호출이 관찰 안 됨:\n{stdout}"
    );
    assert!(!stdout.contains("$ npm run package"), "스위치 켠 경로에서 vsce 폴백이 함께 돌면 안 된다");

    // 산출물 정리 — D-6 는 게이트 그대로 (미실행). 스크립트가 만든 .vsix 는 여기서 지운다
    // (스크립트는 사본 루트에 쓰고 vsix/ 로 옮긴다 — 두 자리 모두).
    for p in [
        root.join("connect-code-1.8.4.vsix"), // 사본 package.json 실측값
        root.join("vsix").join("connect-code-1.8.4.vsix"),
    ] {
        if p.is_file() {
            let _ = std::fs::remove_file(&p);
        }
    }
}

#[test]
fn vsce_fallback_stays_the_default_when_the_switch_is_off() {
    // 계획 04 §2 — vsce 폴백은 남긴다. 분기 텍스트가 그 증거 (실행은 vsce 를 요구 — 여기선 부르지 않는다).
    let script = std::fs::read_to_string(copy_root().join("scripts").join("build-vsix.mjs")).unwrap();
    assert!(script.contains("npm run package"), "vsce 폴백 경로가 사라졌다");
    assert!(script.contains("CONNECT_CODE_RUST_VSIXPACK"), "스위치 분기가 사라졌다");
}
