//! 05 §6 시험 표 row 4 — "차분 도구: 시나리오 1개 이상 (end-to-end, stub provider) → cargo test".
//!
//! 단위 시험 4건(line_eq·anchors_missing·compare) 은 비교 로직만 본다. 이 시험은
//! **도구를 실제로 돌려서** 표 한 행을 만들어 낼 때 그 결과가 맞는지 본다 — stub:// 대본
//! (네트워크 0) 으로 엔진을 실행하고, 픽스처가 기대한 앵커·종료코드가 표에 그대로 찍히는가.
//!
//! 원본 좌측(node + 원본 out/cli.js) 은 이 머신에 있으면 함께 돌아 비교 행이 채워지고,
//! 없으면 도구가 그 사실을 표에 사유로 남긴다 (05 §1 — 원본 compile 상태 미확인 시).
//! 좌측 실행 여부와 무관하게 **우측(Rust) 의 expect 는 반드시 지켜야 한다** — 그게 이 시험의 판정.

use std::path::{Path, PathBuf};
use std::process::Command;

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent() // tools/
        .unwrap()
        .parent() // RUST/
        .unwrap()
        .to_path_buf()
}

/// 이 시험은 다른 크레이트의 실행 파일이 필요하다. 새로 받은 저장소에서도 `cargo test` 한 번으로
/// 돌도록, 같은 target 폴더 · 같은 프로파일로 엔진을 (다시) 빌드한다 — 낡은 실행 파일도 막는다.
fn build_engine(root: &Path) -> PathBuf {
    let bin_dir = Path::new(env!("CARGO_BIN_EXE_connect-difftool"))
        .parent()
        .expect("difftool 실행 파일 폴더")
        .to_path_buf();
    let target_dir = bin_dir.parent().expect("target 폴더");
    let mut cargo = Command::new(env!("CARGO"));
    cargo
        .current_dir(root)
        .args(["build", "-p", "connect-engine", "--bin", "connect-engine", "--target-dir"])
        .arg(target_dir);
    if bin_dir.file_name().is_some_and(|n| n == "release") {
        cargo.arg("--release");
    }
    let status = cargo.status().expect("cargo build 실행");
    assert!(status.success(), "엔진 빌드 실패: {status}");
    let engine = bin_dir.join(format!("connect-engine{}", std::env::consts::EXE_SUFFIX));
    assert!(engine.is_file(), "빌드한 엔진이 없다: {}", engine.display());
    engine
}

#[test]
fn running_the_tool_on_a_stub_scenario_produces_a_full_report_row() {
    let root = workspace_root();
    let scenario = root.join("tools").join("difftool").join("scenarios").join("run-stub.json");
    assert!(scenario.is_file(), "시나리오가 있어야 한다: {}", scenario.display());
    let engine = build_engine(&root);

    let out_dir = std::env::temp_dir().join("connect-difftool-e2e");
    let _ = std::fs::remove_dir_all(&out_dir);
    std::fs::create_dir_all(&out_dir).unwrap();
    let data_dir = out_dir.join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let report = out_dir.join("row.md");

    let orig = Path::new("D:/0.Mac_backup/Connect-Code_GUI/out/cli.js");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_connect-difftool"));
    cmd.env("CONNECT_CODE_DATA_DIR", &data_dir);
    cmd.env_remove("CONNECT_CODE_LOG_DIR");
    cmd.arg(&scenario).arg("--engine").arg(&engine).arg("--report").arg(&report);
    if orig.is_file() {
        cmd.arg("--orig").arg(orig);
    }
    let out = cmd.output().expect("도구 실행");
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    println!("{stdout}");
    if !stderr.is_empty() {
        println!("(stderr) {stderr}");
    }

    // 도구는 픽스처 앵커가 하나라도 없으면 exit 1 로 잡는다 (main.rs 의 그 자리).
    assert!(
        out.status.success(),
        "도구 exit {} — 앵커 누락이면 이 시험도 실패다. stdout={stdout} stderr={stderr}",
        out.status.code().unwrap_or(-1)
    );

    // 표 한 행이 만들어졌나 — 그리고 그 행이 시나리오의 expect 와 일치하나.
    let table = std::fs::read_to_string(&report).expect("표 파일");
    let row = table.lines().find(|l| l.starts_with("| run-stub")).unwrap_or_default();
    assert!(!row.is_empty(), "표에 시나리오 행이 없다:\n{table}");
    // 열 순서 (report 의 그 자리): 시나리오 | 원본 | Rust | stdout | stderr | exit | expect.exit | 앵커 | 차이
    let cells: Vec<&str> = row.split('|').map(|c| c.trim()).collect(); // [0] 는 빈칸
    // [0] 빈칸 + 9열 (마지막 "차이 첫 줄" 은 표 본문의 마지막 열 — 이 행에는 내용 있다).
    assert_eq!(cells.len(), 10, "행 열 개수: {row}");
    assert_eq!(cells[7], "0", "expect.exit 열 (우측이 지켜야 할 종료코드)");
    // usage 줄에 model · elapsedMs 가 더해져 앵커를 둘로 나눴다 (QA 2026-11-21) — 3 → 4.
    assert_eq!(cells[8], "4/4", "픽스처 앵커 충족/전체 열 — 우측 출력에 전부 찍혀야 한다");

    let _ = std::fs::remove_dir_all(&out_dir);
    println!("row4 통과 — 표 생성 + 앵커 반영 + 종료코드 일치 (원본 좌측 실행 여부: {})", orig.is_file());
}
