//! 래퍼 exe (B-2) — vsix_plan/05-Rust-구현상세 §2.2 의 함수 단위 그대로.
//!
//! 하는 일은 하나 — 받은 인자를 그대로 엔진에 넘기고 stdout·stderr·종료코드를 그대로 돌려준다.
//! 해석·재구성 없음 (바이트 그대로). 기존 JS 래퍼 (`out/cli.js` 673 B, 폴백으로 남긴다 — §2.1) 와
//! **계약이 같아야** 한다: 인자 패스스루 · 경로 규칙 · 종료코드 전달 · spawn 실패 시 stderr+exit 1.
//!
//! §2.4 권장안 A 의 절반이 여기 있다 — 래퍼가 엔진 stdout 를 **자기 throughput 간다**.
//! 래퍼가 죽으면 엔진의 다음 stdout 쓰기 가 실패하고 엔진이 스스로 끝난다 (엔진 측 절반은
//! `webview.rs::write_stdout_line` → `process::exit(1)`, 시험 `orphan_exit.rs`).
//!
//! 알려진 한계 (05 §2.4 그대로): 래퍼 사망 검출은 엔진이 stdout 을 쓸 때 일어난다. 런이 유휴면
//! 다음 이벤트까지 지연된다 — 지연이 문제면 B 안(PID 폴링, 신규 의존성) 으로 승격.
//!
//! 의존성 0 (std 만) — 05 §0 표 그대로.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};

/// 엔진 경로 — env 덮어쓰기(절대 경로 + `connect-engine` 바이너리명 검증), 기본은 exe 자리 기준 `../bin/connect-engine.exe`.
/// SEC-M03: `current_exe()` 실패 시 `.` 상대 경로로 폴백하지 않고 fail-closed 오류를 반환한다.
fn engine_path() -> Result<PathBuf, String> {
    if let Ok(v) = std::env::var("CONNECT_CODE_RUST_ENGINE") {
        let v = v.trim();
        if !v.is_empty() {
            let p = PathBuf::from(v);
            if !p.is_absolute() {
                return Err("CONNECT_CODE_RUST_ENGINE must be an absolute path".to_string());
            }
            let valid_name = p
                .file_name()
                .and_then(|n| n.to_str())
                .map(|n| {
                    n.eq_ignore_ascii_case("connect-engine.exe")
                        || n.eq_ignore_ascii_case("connect-engine")
                })
                .unwrap_or(false);
            if !valid_name {
                return Err("CONNECT_CODE_RUST_ENGINE must point to connect-engine binary".to_string());
            }
            return Ok(p);
        }
    }
    let exe = std::env::current_exe()
        .map_err(|e| format!("failed to locate wrapper executable: {e}"))?;
    let here = exe
        .parent()
        .ok_or_else(|| "wrapper executable has no parent directory".to_string())?;
    Ok(here.join("..").join("bin").join("connect-engine.exe"))
}

fn main() {
    // 패스스루 — 파싱 0줄 (05 §2.2 1단계).
    // 05 의 의사코드는 `args().skip(2)` 인데 그건 **JS 래퍼 기준** (`node out/cli.js [args...]`
    // 에서 argv.slice(2)) 이다. 이 래퍼는 exe 로 직접 실행되니 자기 경로가 argv[1] — skip(1).
    // 계약은 JS 와 같게 (패스스루), 의사코드의 숫자가 아니라 그 의도가 정본.
    // Q-11: `args()` 는 유효한 유니코드가 아닌 인자(Windows 의 짝 없는 서로게이트 등)에서 패닉한다 — 그대로 넘기는 래퍼는 `args_os()` 로 받는다.
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();

    let engine = match engine_path() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("Failed to resolve engine path: {e}");
            std::process::exit(1);
        }
    };
    let mut cmd = Command::new(engine);
    cmd.args(&args)
        // 05 §2.3 실측 제약 — 엔진은 stdin 을 터미널 모드에서만 읽는다 (조종 파일 방식).
        // 그래서 stdin 은 **상속** (JS 래퍼와 같게).
        .stdin(Stdio::inherit())
        // stdout·stderr 는 piped — 여기만 JS 와 다르다 (05 §2.2 4·5단계: 자기 throughput).
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // windowsHide: true — std 에는 플래그 설정이 std::os::windows::process::CommandExt 에 있다
    // (`windows` 크레이트 불필요 — 05 §0 "워크스페이스에 windows 크레이트 없음" 게이트 안 걸림).
    // windowsHide: true — std 의 std::os::windows::process::CommandExt (windows 크레이트 불필요).
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            // 05 §2.2 7단계 — spawn 실패 → stderr 에 한 줄 + exit 1 (JS 래퍼와 같은 동작).
            eprintln!("Failed to spawn engine: {e}");
            std::process::exit(1);
        }
    };

    // stderr 는 별도 스레드 — 한 쪽만 읽으면 파이프가 채여서 데드락 (Windows 버퍼 ~4KB).
    let stderr_handle = child.stderr.take();
    let stderr_join = std::thread::spawn(move || {
        let Some(mut pipe) = stderr_handle else { return };
        let mut sink = std::io::stderr();
        copy_bytes(&mut pipe, &mut sink);
    });
    let mut stdout_pipe = child.stdout.take();
    if let Some(mut pipe) = stdout_pipe.take() {
        let mut sink = std::io::stdout();
        copy_bytes(&mut pipe, &mut sink);
    }
    let _ = stderr_join.join();

    // 05 §2.2 6단계 — exit(child.wait()). JS 폴백은 코드가 없으면 0 (`code || 0`) — 같게.
    let code = child.wait().ok().and_then(|s| s.code()).unwrap_or(0);
    std::process::exit(code);
}

/// 바이트 그대로 복사 — 해석·재구성 없음 (05 §2.2 4·5단계).
fn copy_bytes<R: Read, W: Write>(src: &mut R, dst: &mut W) {
    let mut buf = [0u8; 8192];
    loop {
        let n = match src.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        if dst.write_all(&buf[..n]).is_err() || dst.flush().is_err() {
            break;
        }
    }
}

// 시험은 tests/wrapper.rs (통합) — 이 크레이트엔 [lib] 가 없어서 유닛 시험을 여기 두면
// 시험 바이너리가 곧 래퍼 exe 이고, main() 을 자식으로 돌리면 자기 자신을 띄워 무한 재귀한다.
// 통합 시험은 CARGO_BIN_EXE_connect-rust-wrapper 로 진짜 exe 를 돌린다.
