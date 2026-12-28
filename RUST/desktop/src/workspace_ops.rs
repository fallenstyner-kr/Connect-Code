//! 데스크톱 작업 폴더 CRUD · Git 상태 · 전체 텍스트 검색 · 내장 터미널 · 변경 감시 스냅샷.
//!
//! 모든 파일 변경 연산은 `canonicalize` 기반 워크스페이스 경계 검증을 통과해야 한다.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// BUG-005: Windows `std::fs::canonicalize` 가 붙이는 `\\?\` · `\\?\UNC\` verbatim 접두사를 제거해
/// 사용자 UI(편집기 탭/헤더/경로)에 원시 UNC 접두사가 노출되지 않게 정규화한다.
pub fn strip_verbatim_prefix(p: &Path) -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        let s = p.to_string_lossy();
        if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            return PathBuf::from(rest);
        }
        p.to_path_buf()
    }
    #[cfg(not(target_os = "windows"))]
    {
        p.to_path_buf()
    }
}

/// BUG-010: Windows GUI 에서 자식 프로세스(git, powershell 등) 실행 시 콘솔 창 깜빡임을 막는다.
pub fn hide_console_window(cmd: &mut Command) -> &mut Command {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// 단기 자식 프로세스를 제한 시간 내에만 실행한다 (`QA14-04`).
/// stdout/stderr 를 별도 스레드에서 드레인해 파이프 교착을 막고, 초과 시 프로세스 트리를 정리한다.
pub fn run_command_with_timeout(
    cmd: &mut Command,
    timeout: Duration,
) -> std::io::Result<std::process::Output> {
    run_command_with_input_timeout(cmd, None, timeout)
}

/// `run_command_with_timeout` + 표준 입력으로 `input` 을 보낸다 (`H-6`). 입력은 별도 스레드에서 써 자식이 읽지
/// 않아도(파이프가 가득 차도) 제한 시간 검사가 막히지 않고, 쓰기가 끝나면 입력을 닫아 자식이 EOF 를 본다.
pub fn run_command_with_input_timeout(
    cmd: &mut Command,
    input: Option<&[u8]>,
    timeout: Duration,
) -> std::io::Result<std::process::Output> {
    use std::io::{Read, Write};
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    if input.is_some() {
        cmd.stdin(Stdio::piped());
    }
    let mut child = cmd.spawn()?;
    let stdin_handle = match (input, child.stdin.take()) {
        (Some(bytes), Some(mut stdin)) => {
            let bytes = bytes.to_vec();
            Some(std::thread::spawn(move || {
                let _ = stdin.write_all(&bytes);
                // `stdin` 은 여기서 닫힌다.
            }))
        }
        _ => None,
    };
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let out_handle = std::thread::spawn(move || -> Vec<u8> {
        let mut buf = Vec::new();
        if let Some(mut r) = stdout_pipe {
            let _ = r.read_to_end(&mut buf);
        }
        buf
    });
    let err_handle = std::thread::spawn(move || -> Vec<u8> {
        let mut buf = Vec::new();
        if let Some(mut r) = stderr_pipe {
            let _ = r.read_to_end(&mut buf);
        }
        buf
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait()? {
            Some(s) => break s,
            None if Instant::now() >= deadline => {
                connect_engine::tools::kill_process_tree(child.id());
                let _ = child.kill();
                let _ = child.wait();
                let _ = out_handle.join();
                let _ = err_handle.join();
                if let Some(h) = stdin_handle {
                    let _ = h.join();
                }
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    format!("command timed out after {}ms", timeout.as_millis()),
                ));
            }
            None => std::thread::sleep(Duration::from_millis(15)),
        }
    };
    let stdout = out_handle.join().unwrap_or_default();
    let stderr = err_handle.join().unwrap_or_default();
    if let Some(h) = stdin_handle {
        let _ = h.join();
    }
    Ok(std::process::Output {
        status,
        stdout,
        stderr,
    })
}

/// 작업 폴더 내부의 기존 파일 또는 폴더 경로를 검증해 돌려준다.
pub fn resolve_existing_inside(workspace: &str, target: &str) -> Result<PathBuf, String> {
    let ws_root = std::fs::canonicalize(workspace)
        .map_err(|e| tr!("작업 폴더를 확인할 수 없습니다: {e}", "Could not resolve the work folder: {e}"))?;
    let p = Path::new(target);
    let candidate = if p.is_absolute() {
        p.to_path_buf()
    } else {
        Path::new(workspace).join(p)
    };
    let canon = std::fs::canonicalize(&candidate)
        .map_err(|_| tr!("대상을 찾을 수 없습니다: {}", "Target not found: {}", strip_verbatim_prefix(&candidate).display()))?;
    if !canon.starts_with(&ws_root) {
        return Err(tr!("작업 폴더 밖의 경로는 조작할 수 없습니다.", "Paths outside the work folder cannot be changed."));
    }
    Ok(canon)
}

fn is_reserved_windows_name(name: &str) -> bool {
    let trimmed = name.trim_end_matches(['.', ' ']);
    if trimmed.is_empty() {
        return true;
    }
    let stem = trimmed.split('.').next().unwrap_or(trimmed).to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

/// 파일 · 폴더 이름 한 마디의 길이 한도 (NTFS · 대부분의 리눅스 파일 시스템 공통, UTF-16 단위).
const MAX_NAME_UNITS: usize = 255;

/// 새로 만들거나 바꿀 이름의 모든 마디를 검사한다 — 만들기와 이름 바꾸기가 같은 규칙을 쓴다.
///
/// 어긋난 이름(`NUL` · `a.` 등)의 파일은 탐색기와 대부분의 도구가 열거나 지우지 못한다(BUG-004).
fn validate_new_name(path: &str) -> Result<(), String> {
    for seg in path.split(['/', '\\']).filter(|s| !s.is_empty()) {
        let drive = seg.len() == 2 && seg.as_bytes()[0].is_ascii_alphabetic() && seg.as_bytes()[1] == b':';
        if drive {
            continue;
        }
        // 파일 시스템의 마디 길이 한도(UTF-16 255자). 넘으면 OS 가 "os error 123" 원문을 돌려줬다 (37차 QA BUG-1210-008).
        if seg.encode_utf16().count() > MAX_NAME_UNITS {
            let head: String = seg.chars().take(30).collect();
            return Err(tr!(
                "이름이 너무 깁니다 — 한 이름은 {MAX_NAME_UNITS}자까지 쓸 수 있습니다: {head}…",
                "The name is too long — a single name can have at most {MAX_NAME_UNITS} characters: {head}…"
            ));
        }
        // `:` 도 금지 문자로 알린다 — 예전엔 "잘못된 경로 구분자" 라고 해 무엇이 틀렸는지 알 수 없었다 (39차 QA BUG-009).
        let shown = forbidden_chars_of(seg);
        if !shown.is_empty() {
            return Err(tr!(
                "파일 이름에 쓸 수 없는 문자가 있습니다({shown}) — : * ? \" < > | 는 쓸 수 없습니다: {seg}",
                "The name contains characters that are not allowed ({shown}) — : * ? \" < > | cannot be used: {seg}"
            ));
        }
        if seg != "." && (seg.ends_with('.') || seg.ends_with(' ')) {
            return Err(tr!("파일/폴더 이름은 '.' 또는 공백으로 끝날 수 없습니다: {seg}", "A file or folder name cannot end with '.' or a space: {seg}"));
        }
        if is_reserved_windows_name(seg) {
            return Err(tr!("Windows 예약 장치 이름은 파일/폴더로 사용할 수 없습니다: {seg}", "Windows reserved device names cannot be used for files or folders: {seg}"));
        }
    }
    Ok(())
}

/// 이름 한 마디 안의 금지 문자들 — 겹치지 않게, 제어 문자는 `U+XXXX` 로 보인다. 없으면 빈 글.
fn forbidden_chars_of(seg: &str) -> String {
    let mut seen: Vec<char> = Vec::new();
    for c in seg.chars() {
        if (c < ' ' || matches!(c, '<' | '>' | '"' | '|' | '?' | '*' | ':')) && !seen.contains(&c) {
            seen.push(c);
        }
    }
    seen.iter()
        .map(|c| if *c < ' ' { format!("U+{:04X}", *c as u32) } else { c.to_string() })
        .collect::<Vec<_>>()
        .join(" ")
}

/// `..` 이 폴더 마디로 쓰였는가 — `v1..v2.diff` 같은 이름은 괜찮다. Windows 는 마디 끝의 점과 공백을
/// 버리므로 점 · 공백뿐인 마디(`.. ` · `...`)도 같은 것으로 본다.
pub(crate) fn climbs_up(path: &str) -> bool {
    path.split(['/', '\\']).any(|segment| segment.contains("..") && segment.trim_matches(['.', ' ']).is_empty())
}

/// 새로 생성될 파일/폴더의 대상 경로가 작업 폴더 내부인지 검증한다.
/// W-03: 이름 바꾸기·삭제용 경로 해석. 마지막 구성요소가 심볼릭 링크·정션이면 `canonicalize` 로 **목표**로 바꾸지 않고
/// (부모만 확인해) 링크 자체의 경로를 `true` 와 함께 돌려준다 — 안 그러면 링크를 지울 때 가리키는 실제 폴더가 지워진다.
/// 링크가 아니면 `resolve_existing_inside` 와 같다.
fn resolve_entry_inside(workspace: &str, target: &str) -> Result<(PathBuf, bool), String> {
    let p = Path::new(target);
    let candidate = if p.is_absolute() { p.to_path_buf() } else { Path::new(workspace).join(p) };
    let is_link = std::fs::symlink_metadata(&candidate).map(|m| m.file_type().is_symlink()).unwrap_or(false);
    if is_link {
        if let (Some(parent), Some(name)) = (candidate.parent(), candidate.file_name()) {
            let ws_root = std::fs::canonicalize(workspace)
                .map_err(|e| tr!("작업 폴더를 확인할 수 없습니다: {e}", "Could not resolve the work folder: {e}"))?;
            let canon_parent = std::fs::canonicalize(parent)
                .map_err(|_| tr!("대상을 찾을 수 없습니다: {}", "Target not found: {}", strip_verbatim_prefix(&candidate).display()))?;
            if !canon_parent.starts_with(&ws_root) {
                return Err(tr!("작업 폴더 밖의 경로는 조작할 수 없습니다.", "Paths outside the work folder cannot be changed."));
            }
            return Ok((canon_parent.join(name), true));
        }
    }
    resolve_existing_inside(workspace, target).map(|path| (path, false))
}

/// 링크 항목만 지운다(목표는 건드리지 않는다). 파일 링크는 `remove_file`, 폴더 링크·정션은 `remove_dir`.
fn remove_link(path: &Path) -> std::io::Result<()> {
    std::fs::remove_file(path).or_else(|first| std::fs::remove_dir(path).map_err(|_| first))
}

pub fn resolve_new_inside(workspace: &str, rel_or_abs: &str) -> Result<PathBuf, String> {
    let trimmed = rel_or_abs.trim();
    if trimmed.is_empty() {
        return Err(tr!("이름 또는 경로가 비어 있습니다.", "The name or path is empty."));
    }
    if climbs_up(trimmed) {
        return Err(tr!("상위 폴더(..) 경로는 허용되지 않습니다.", "Parent folder (..) paths are not allowed."));
    }
    validate_new_name(trimmed)?;
    let ws_root = std::fs::canonicalize(workspace)
        .map_err(|e| tr!("작업 폴더를 확인할 수 없습니다: {e}", "Could not resolve the work folder: {e}"))?;
    let p = Path::new(trimmed);
    let candidate = if p.is_absolute() {
        p.to_path_buf()
    } else {
        ws_root.join(trimmed.trim_start_matches(['/', '\\']))
    };
    // 가장 가까운 존재하는 조상을 canonicalize 해 작업 폴더 내부인지 확인한다.
    let mut probe = candidate.as_path();
    while !probe.exists() {
        match probe.parent() {
            Some(parent) => probe = parent,
            None => return Err(tr!("유효하지 않은 경로입니다.", "Invalid path.")),
        }
    }
    let canon_ancestor = std::fs::canonicalize(probe)
        .map_err(|e| tr!("상위 폴더를 확인할 수 없습니다: {e}", "Could not resolve the parent folder: {e}"))?;
    if !canon_ancestor.starts_with(&ws_root) {
        return Err(tr!("작업 폴더 밖에는 파일이나 폴더를 만들 수 없습니다.", "Files and folders cannot be created outside the work folder."));
    }
    Ok(candidate)
}

/// 새 파일 생성 (필요 시 중간 디렉터리 포함).
pub fn create_workspace_file(workspace: &str, rel_path: &str, initial_content: &str) -> Result<Value, String> {
    let target = resolve_new_inside(workspace, rel_path)?;
    let already_exists = || {
        // BUG-006: 긴 절대 경로 대신 사용자가 입력한 작업 폴더 기준 경로를 보여 준다.
        tr!("이미 같은 이름의 파일 또는 폴더가 있습니다: {}", "A file or folder with that name already exists: {}",
            rel_path.trim()
        )
    };
    // `exists()` 는 끊어진 링크를 "없음" 으로 보므로 링크 자체를 본다(`symlink_metadata`).
    if std::fs::symlink_metadata(&target).is_ok() {
        return Err(already_exists());
    }
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| tr!("상위 폴더를 생성하지 못했습니다: {e}", "Could not create the parent folder: {e}"))?;
    }
    // S-03: 확인과 쓰기 사이에 같은 이름이 생겨도 기존 파일을 자르지 않고, 링크를 따라 작업 폴더 밖에 만들지도 않는다(`create_new`).
    {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::AlreadyExists {
                    already_exists()
                } else {
                    tr!("파일을 생성하지 못했습니다: {e}", "Could not create the file: {e}")
                }
            })?;
        file.write_all(initial_content.as_bytes())
            .map_err(|e| tr!("파일을 생성하지 못했습니다: {e}", "Could not create the file: {e}"))?;
    }
    // 도는 셸 명령의 되돌리기에 사용자가 만든 것이 섞이지 않게 남긴다 (49차 BUG-017).
    connect_engine::user_changes::record_saved(Path::new(workspace), &target);
    let ws_root = std::fs::canonicalize(workspace).unwrap_or_else(|_| PathBuf::from(workspace));
    let clean_target = strip_verbatim_prefix(&target);
    let clean_ws = strip_verbatim_prefix(&ws_root);
    let rel = clean_target
        .strip_prefix(&clean_ws)
        .unwrap_or(&clean_target)
        .to_string_lossy()
        .replace('\\', "/");
    Ok(json!({
        "ok": true,
        "path": clean_target.to_string_lossy(),
        "relPath": rel,
    }))
}

/// 새 폴더 생성.
pub fn create_workspace_dir(workspace: &str, rel_path: &str) -> Result<Value, String> {
    let target = resolve_new_inside(workspace, rel_path)?;
    // `exists()` 는 끊어진 링크를 "없음" 으로 본다 — 링크 자체를 본다(X-07).
    if std::fs::symlink_metadata(&target).is_ok() {
        return Err(tr!("이미 존재하는 경로입니다: {}", "The path already exists: {}", rel_path.trim()));
    }
    std::fs::create_dir_all(&target)
        .map_err(|e| tr!("폴더를 생성하지 못했습니다: {e}", "Could not create the folder: {e}"))?;
    let ws_root = std::fs::canonicalize(workspace).unwrap_or_else(|_| PathBuf::from(workspace));
    let clean_target = strip_verbatim_prefix(&target);
    let clean_ws = strip_verbatim_prefix(&ws_root);
    let rel = clean_target
        .strip_prefix(&clean_ws)
        .unwrap_or(&clean_target)
        .to_string_lossy()
        .replace('\\', "/");
    Ok(json!({
        "ok": true,
        "path": clean_target.to_string_lossy(),
        "relPath": rel,
    }))
}

/// 파일 또는 폴더 이름 변경(같은 부모 내 또는 워크스페이스 내 이동).
pub fn rename_workspace_entry(workspace: &str, old_path: &str, new_name_or_rel: &str) -> Result<Value, String> {
    let ws_root = std::fs::canonicalize(workspace)
        .map_err(|e| tr!("작업 폴더를 확인할 수 없습니다: {e}", "Could not resolve the work folder: {e}"))?;
    let (src, is_link) = resolve_entry_inside(workspace, old_path)?;
    if src == ws_root {
        return Err(tr!("작업 폴더 루트 자체의 이름은 바꿀 수 없습니다.", "The work folder itself cannot be renamed."));
    }
    let trimmed = new_name_or_rel.trim();
    if trimmed.is_empty() || climbs_up(trimmed) {
        return Err(tr!("올바르지 않은 새 이름입니다.", "The new name is not valid."));
    }
    // `sub/` 를 그대로 받으면 파일이 `sub` 라는 이름의 파일이 된다.
    if trimmed.ends_with(['/', '\\']) {
        return Err(tr!(
            "이름이 / 로 끝납니다. 폴더 안으로 옮기려면 파일 이름까지 적어 주세요: {trimmed}",
            "The name ends with a slash. To move it into a folder, include the file name: {trimmed}"
        ));
    }
    let dst = if trimmed.contains('/') || trimmed.contains('\\') {
        // 경로를 적으면 **이 항목이 있는 폴더** 기준이다 — 작업 폴더 맨 위로 옮기지 않는다(49차 BUG-093).
        if trimmed.starts_with(['/', '\\']) || Path::new(trimmed).is_absolute() {
            return Err(tr!(
                "이름에는 이 항목이 있는 폴더 안의 경로만 쓸 수 있습니다. 앞의 / 나 드라이브 문자를 지워 주세요: {trimmed}",
                "A new name can only be a path inside this item's folder. Remove the leading / or drive letter: {trimmed}"
            ));
        }
        let folder = src.parent().and_then(|p| p.strip_prefix(&ws_root).ok()).unwrap_or(Path::new(""));
        resolve_new_inside(workspace, &folder.join(trimmed).to_string_lossy())?
    } else {
        let parent = src
            .parent()
            .ok_or_else(|| tr!("상위 폴더를 확인할 수 없습니다.", "Could not resolve the parent folder."))?;
        validate_new_name(trimmed)?;
        let cand = parent.join(trimmed);
        if !cand.starts_with(&ws_root) {
            return Err(tr!("작업 폴더 밖으로는 이동할 수 없습니다.", "Items cannot be moved outside the work folder."));
        }
        cand
    };
    // 대소문자만 바꾸는 것은 같은 파일이다.
    // 링크는 목표가 아니라 링크 이름으로 비교한다(대소문자만 바꾸는 이름 변경은 Windows 에서 같은 항목).
    let same_entry = if is_link {
        cfg!(windows) && dst.to_string_lossy().to_lowercase() == src.to_string_lossy().to_lowercase()
    } else {
        std::fs::canonicalize(&dst).ok().as_deref() == Some(src.as_path())
    };
    if dst.symlink_metadata().is_ok() && !same_entry {
        // BUG-006: 이름만 보여 준다 (전체 절대 경로는 길고 화면에서 잘린다).
        let shown = dst.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        return Err(tr!("이미 같은 이름이 존재합니다: {}", "That name already exists: {}", shown));
    }
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::rename(&src, &dst).map_err(|e| tr!("이름을 변경하지 못했습니다: {e}", "Could not rename: {e}"))?;
    connect_engine::user_changes::record_renamed(Path::new(workspace), &src, &dst);
    let clean_src = strip_verbatim_prefix(&src);
    let clean_dst = strip_verbatim_prefix(&dst);
    let clean_ws = strip_verbatim_prefix(&ws_root);
    let relative = |path: &Path| path.strip_prefix(&clean_ws).unwrap_or(path).to_string_lossy().replace('\\', "/");
    Ok(json!({
        "ok": true,
        "oldPath": clean_src.to_string_lossy(),
        "oldRelPath": relative(&clean_src),
        "path": clean_dst.to_string_lossy(),
        "relPath": relative(&clean_dst),
    }))
}

/// 작업 폴더 내부 파일 또는 폴더 삭제.
pub fn delete_workspace_entry(workspace: &str, target: &str) -> Result<Value, String> {
    let ws_root = std::fs::canonicalize(workspace)
        .map_err(|e| tr!("작업 폴더를 확인할 수 없습니다: {e}", "Could not resolve the work folder: {e}"))?;
    let (canon, is_link) = resolve_entry_inside(workspace, target)?;
    if canon == ws_root {
        return Err(tr!("작업 폴더 루트는 삭제할 수 없습니다.", "The work folder itself cannot be deleted."));
    }
    let shown = strip_verbatim_prefix(&canon);
    let inside = shown
        .strip_prefix(strip_verbatim_prefix(&ws_root))
        .unwrap_or(&shown)
        .to_string_lossy()
        .into_owned();
    // 어긋난 이름의 항목은 휴지통이 받지 못한다 — 앱에서 지울 수 있게 바로 지운다.
    // 링크는 지워도 잃는 내용이 없고 휴지통이 정션을 어떻게 다룰지도 보장되지 않아 바로 지운다.
    let permanent = is_link || cfg!(not(windows)) || validate_new_name(&inside).is_err();
    let folder = !is_link && canon.is_dir();
    if is_link {
        remove_link(&canon).map_err(|e| tr!("링크를 삭제하지 못했습니다: {e}", "Could not delete the link: {e}"))?;
    // 시험은 사용자의 휴지통에 파일을 쌓지 않는다.
    } else if permanent || cfg!(test) {
        if canon.is_dir() {
            std::fs::remove_dir_all(&canon).map_err(|e| tr!("폴더를 삭제하지 못했습니다: {e}", "Could not delete the folder: {e}"))?;
        } else {
            std::fs::remove_file(&canon).map_err(|e| tr!("파일을 삭제하지 못했습니다: {e}", "Could not delete the file: {e}"))?;
        }
    } else {
        move_to_recycle_bin(&shown)?;
    }
    connect_engine::user_changes::record_removed(Path::new(workspace), &canon, folder);
    Ok(json!({
        "ok": true,
        "deleted": shown.to_string_lossy(),
        "relPath": inside.replace('\\', "/"),
        "permanent": permanent,
        // BUG-003: 링크는 이름 문제가 아니라 "링크만 지움" 이라 화면 안내가 달라야 한다.
        "isLink": is_link,
    }))
}

/// 휴지통으로 옮긴다. 휴지통에 담을 수 없는 위치(네트워크 드라이브 · 너무 큰 항목)면 Windows 가
/// 영구 삭제를 묻는다.
#[cfg(windows)]
pub(crate) fn move_to_recycle_bin(path: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    #[repr(C)]
    struct FileOperation {
        window: isize,
        operation: u32,
        from: *const u16,
        to: *const u16,
        flags: u16,
        aborted: i32,
        mappings: *const std::ffi::c_void,
        title: *const u16,
    }
    #[link(name = "shell32")]
    extern "system" {
        fn SHFileOperationW(operation: *mut FileOperation) -> i32;
    }
    const DELETE: u32 = 3;
    const SILENT: u16 = 0x0004;
    const NO_CONFIRMATION: u16 = 0x0010;
    const ALLOW_UNDO: u16 = 0x0040;
    const NO_ERROR_UI: u16 = 0x0400;
    const WARN_IF_PERMANENT: u16 = 0x4000;
    // 목록은 빈 문자열로 끝난다.
    let from: Vec<u16> = path.as_os_str().encode_wide().chain([0, 0]).collect();
    let mut operation = FileOperation {
        window: 0,
        operation: DELETE,
        from: from.as_ptr(),
        to: std::ptr::null(),
        flags: ALLOW_UNDO | NO_CONFIRMATION | SILENT | NO_ERROR_UI | WARN_IF_PERMANENT,
        aborted: 0,
        mappings: std::ptr::null(),
        title: std::ptr::null(),
    };
    // SAFETY: 구조체와 경로 버퍼는 호출이 끝날 때까지 살아 있다.
    let code = unsafe { SHFileOperationW(&mut operation) };
    if code != 0 || operation.aborted != 0 || path.exists() {
        return Err(tr!("휴지통으로 옮기지 못했습니다 (코드 {code}).", "Could not move it to the recycle bin (code {code})."));
    }
    Ok(())
}

#[cfg(not(windows))]
pub(crate) fn move_to_recycle_bin(_path: &Path) -> Result<(), String> {
    Ok(())
}

/// `explorer.exe` 실행 명령. 탐색기는 Rust 의 인자 따옴표 규칙을 읽지 못한다 — 공백이 있는 경로에서 인자 전체가
/// `"/select,경로"` 로 감싸지면 대상 대신 문서 폴더를 연다(쉼표는 따옴표가 없어도 그렇다). 따옴표는 경로에만 붙인다
/// (Windows 경로에는 `"` 를 쓸 수 없다).
#[cfg(target_os = "windows")]
fn explorer_command(path: &str, select: bool) -> Command {
    use std::os::windows::process::CommandExt;
    let sys_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    let explorer = std::path::PathBuf::from(sys_root).join("explorer.exe");
    let mut cmd = Command::new(if explorer.is_file() { explorer } else { std::path::PathBuf::from("explorer.exe") });
    cmd.raw_arg(format!("{}\"{path}\"", if select { "/select," } else { "" }));
    cmd
}

/// OS 탐색기에서 대상 파일/폴더를 선택해 연다.
pub fn reveal_in_os_explorer(workspace: &str, target: &str) -> Result<(), String> {
    let canon = if target.trim().is_empty() {
        std::fs::canonicalize(workspace).map_err(|e| e.to_string())?
    } else {
        resolve_existing_inside(workspace, target)?
    };
    let clean = canon
        .to_string_lossy()
        .strip_prefix(r"\\?\")
        .map(String::from)
        .unwrap_or_else(|| canon.to_string_lossy().into_owned());
    #[cfg(target_os = "windows")]
    {
        explorer_command(&clean, canon.is_file()).spawn().map_err(|e| tr!("탐색기를 열지 못했습니다: {e}", "Could not open the file explorer: {e}"))?;
        Ok(())
    }
    #[cfg(not(target_os = "windows"))]
    {
        // R-10: macOS 는 Finder 에서 항목을 선택해 보여 주고(`open -R`), Linux 는 표준 방법이 없어 폴더(파일이면 부모)를 연다.
        #[cfg(target_os = "macos")]
        let spawned = Command::new("open").arg("-R").arg(&clean).spawn();
        #[cfg(not(target_os = "macos"))]
        let spawned = {
            let folder = if canon.is_file() {
                canon.parent().map(strip_verbatim_prefix).unwrap_or_else(|| canon.clone())
            } else {
                canon.clone()
            };
            Command::new("xdg-open").arg(folder).spawn()
        };
        let mut child = spawned.map_err(|e| tr!("탐색기를 열지 못했습니다: {e}", "Could not open the file explorer: {e}"))?;
        // 거둬 가지 않으면 열 때마다 좀비 프로세스가 남는다.
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(())
    }
}

/// 파일을 직접 실행하거나 스크립트 호스트가 돌려 버리는 확장자 — "프로그램으로 열기"가 곧 코드 실행이 되므로 막는다
/// (작업 폴더의 파일은 저장소가 가져온 것일 수 있다). 이런 파일은 편집기로 열거나 탐색기에서 직접 연다.
const OPEN_BLOCKED_EXTENSIONS: &[&str] = &[
    "exe", "com", "bat", "cmd", "ps1", "psm1", "vbs", "vbe", "js", "jse", "wsf", "wsh", "hta", "scr", "msi", "msp", "lnk", "url",
    "reg", "cpl", "dll", "jar", "pif", "gadget", "sh", "command", "app", "appimage", "desktop", "scf", "inf", "appref-ms",
    // 연결 프로그램이 코드를 실행하거나 불러오는 형식(스크립트 호스트·콘솔·도움말·원격 접속·매크로 문서).
    "py", "pyw", "ws", "wsc", "msc", "chm", "rdp", "xll", "docm", "xlsm", "pptm",
];

/// 확장자 때문에 "프로그램으로 열기"를 거절해야 하는 파일인가.
pub fn is_open_blocked(path: &Path) -> bool {
    path.extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .is_some_and(|e| OPEN_BLOCKED_EXTENSIONS.contains(&e.as_str()))
}

/// 파일을 운영체제에 연결된 기본 프로그램으로 연다(탐색기에서 더블클릭한 것과 같다). 작업 폴더 안의 실제 파일만, 실행 파일·스크립트는 제외.
pub fn open_with_default_program(workspace: &str, target: &str) -> Result<(), String> {
    if target.trim().is_empty() {
        return Err(tr!("열 파일을 지정하지 않았습니다.", "No file was specified."));
    }
    let canon = resolve_existing_inside(workspace, target)?;
    if !canon.is_file() {
        return Err(tr!("폴더는 이 방법으로 열 수 없습니다. \"OS 탐색기에서 열기\"를 사용하세요.", "A folder can't be opened this way. Use \"Reveal in Explorer\"."));
    }
    if is_open_blocked(&canon) {
        return Err(tr!(
            "실행 파일·스크립트는 원래 프로그램으로 열지 않습니다(코드가 실행될 수 있습니다). 편집 모드로 열거나 탐색기에서 직접 여세요.",
            "Executables and scripts are not opened with their default program (code could run). Open it in the editor or from the file explorer yourself."
        ));
    }
    let clean = strip_verbatim_prefix(&canon).to_string_lossy().into_owned();
    #[cfg(target_os = "windows")]
    let spawned = explorer_command(&clean, false).spawn();
    #[cfg(target_os = "macos")]
    let spawned = Command::new("open").arg(&clean).spawn();
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    let spawned = Command::new("xdg-open").arg(&clean).spawn();
    spawned
        .map(|child| {
            // 거둬 가지 않으면 macOS/Linux 에서 열 때마다 좀비 프로세스가 남는다. 창 하나의 대기 스레드는 가볍다.
            #[cfg(not(target_os = "windows"))]
            {
                let mut child = child;
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
            }
            #[cfg(target_os = "windows")]
            drop(child);
        })
        .map_err(|e| tr!("기본 프로그램으로 열지 못했습니다: {e}", "Could not open it with the default program: {e}"))
}

/// Git 저장소 루트 정규화 + 비-Git / `.gitignore` 하위 폴더 오탐 방지용 경로 비교.
fn norm_git_path(p: &str) -> String {
    let clean = p.trim().replace('\\', "/");
    let no_unc = clean.strip_prefix("//?/").unwrap_or(&clean);
    let trimmed = no_unc.trim_end_matches('/');
    if cfg!(windows) {
        trimmed.to_lowercase()
    } else {
        trimmed.to_string()
    }
}

/// 작업 폴더의 Git 브랜치 및 파일별 변경 상태(`M`/`A`/`D`/`?`)를 조회한다.
/// 상위 폴더가 Git 저장소이더라도 현재 폴더가 `.gitignore` 되어 있거나 홈 디렉터리 자체가 저장소인 경우에는
/// 오탐 배지(`🌿 main`)를 표시하지 않는다.
/// 현재 브랜치 이름. 커밋이 없는 새 저장소는 `rev-parse HEAD` 가 실패하므로(W-02) 이름만 읽는
/// `symbolic-ref` 를 먼저 쓰고, 분리된 HEAD 일 때만 `rev-parse` 로 되돌아간다.
fn git_branch_name(safe_git: &connect_engine::safe_git::SafeGit, timeout: Duration) -> Option<String> {
    let read = |args: &[&str]| {
        let mut cmd = safe_git.command();
        hide_console_window(&mut cmd).args(args);
        run_command_with_timeout(&mut cmd, timeout)
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|s| !s.is_empty())
    };
    read(&["symbolic-ref", "--short", "-q", "HEAD"]).or_else(|| read(&["rev-parse", "--abbrev-ref", "HEAD"]))
}

pub fn git_workspace_status(workspace: &str) -> (Option<String>, HashMap<String, String>) {
    const GIT_TIMEOUT: Duration = Duration::from_secs(5);
    let mut map = HashMap::new();
    let root = Path::new(workspace);
    if !root.is_dir() {
        return (None, map);
    }
    // QA14-04: 모든 git 조회를 SafeGit + 제한 시간(5초)으로 통일해 IPC 워커 정지를 막는다.
    let safe_git = connect_engine::safe_git::SafeGit::new(root);
    let mut cmd_top = safe_git.command();
    hide_console_window(&mut cmd_top).args(["rev-parse", "--show-toplevel"]);
    let Some(toplevel_raw) = run_command_with_timeout(&mut cmd_top, GIT_TIMEOUT)
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
    else {
        return (None, map);
    };

    // 사용자 홈 디렉터리 자체가 git 저장소로 잘못 초기화된 경우 다른 폴더에서의 오탐을 막는다.
    let toplevel_norm = norm_git_path(&toplevel_raw);
    for env_key in ["USERPROFILE", "HOME"] {
        if let Ok(home_val) = std::env::var(env_key) {
            if !home_val.trim().is_empty() && norm_git_path(&home_val) == toplevel_norm {
                return (None, map);
            }
        }
    }

    // 현재 폴더가 저장소 루트가 아닐 때 `.gitignore` 로 무시되는 하위 폴더면 Git 비소속으로 간주한다.
    let mut cmd_prefix = safe_git.command();
    hide_console_window(&mut cmd_prefix).args(["rev-parse", "--show-prefix"]);
    let rel_prefix = run_command_with_timeout(&mut cmd_prefix, GIT_TIMEOUT)
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().replace('\\', "/"))
        .unwrap_or_default();
    if !rel_prefix.is_empty() {
        let mut cmd_ign = safe_git.command();
        hide_console_window(&mut cmd_ign).args(["check-ignore", "-q", "."]);
        let is_ignored = run_command_with_timeout(&mut cmd_ign, GIT_TIMEOUT)
            .map(|o| o.status.success())
            .unwrap_or(false);
        if is_ignored {
            return (None, map);
        }
    }

    let branch = git_branch_name(&safe_git, GIT_TIMEOUT);
    if branch.is_none() {
        return (None, map);
    }
    let mut cmd_status = safe_git.command();
    // W-01: `-z` 로 받는다 — 없으면 한글 같은 비ASCII 이름이 `"\355\225..."` 로 이스케이프돼 키가 어긋난다.
    // 이름 바꾸기 레코드의 원본 경로 건너뛰기도 이 파서가 맡는다.
    hide_console_window(&mut cmd_status).args(["status", "--porcelain=v1", "-z", "-uall", "--ignore-submodules=all", "--", "."]);
    if let Ok(out) = run_command_with_timeout(&mut cmd_status, GIT_TIMEOUT) {
        if out.status.success() {
            for (full_rel, xy) in connect_engine::undo::parse_git_porcelain_z(&out.stdout) {
                let path_part = if rel_prefix.is_empty() {
                    full_rel
                } else if let Some(stripped) = full_rel.strip_prefix(&rel_prefix) {
                    stripped.to_string()
                } else {
                    continue;
                };
                let badge = if xy == *b"??" {
                    "?"
                } else if xy.contains(&b'D') {
                    "D"
                } else if xy.contains(&b'A') {
                    "A"
                } else {
                    "M"
                };
                map.insert(path_part, badge.to_string());
            }
        }
    }
    (branch, map)
}

fn is_ignored_dir(name: &str) -> bool {
    matches!(
        name,
        ".git"
            | "target"
            | "node_modules"
            | ".connect-code"
            | "control.inbox"
            | "LOG"
            | "dist"
            | "out"
            | ".vs"
            | ".idea"
            | "__pycache__"
            | ".next"
            | "build"
    )
}

/// W-04: 검색이 건너뛰는 폴더. 빌드 산출물 이름(`build`·`out`·`dist`·`LOG`)은 작업 폴더 **직속**일 때만 건너뛴다 —
/// `src/build/` 같은 소스 폴더가 탐색기에는 보이는데 검색에서 사라지지 않게. 나머지(`.git`·`node_modules` 등)는 어느 깊이든.
fn is_search_skipped_dir(name: &str, at_root: bool) -> bool {
    if matches!(name, "build" | "out" | "dist" | "LOG") {
        return at_root;
    }
    is_ignored_dir(name)
}

const MAX_INDEXED_FILES: usize = 200_000;
/// 글자를 칠 때마다 폴더를 다시 훑지 않는 시간.
const INDEX_TTL: Duration = Duration::from_secs(5);

struct FileIndex {
    workspace: String,
    built: Instant,
    /// `(작업 폴더 기준 경로, 그 소문자, 크기)`
    files: Arc<Vec<(String, String, u64)>>,
    complete: bool,
}

static FILE_INDEX: Mutex<Option<FileIndex>> = Mutex::new(None);
/// 한 번에 한 훑기만 돈다(연달아 친 글자들이 같은 결과를 나눠 쓴다). 캐시 잠금은 훑는 동안 쥐지 않는다.
static INDEX_WALK: Mutex<()> = Mutex::new(());
/// 훑기 상한(B-05) — 넘으면 거기까지의 결과를 `complete: false` 로 돌려준다.
const INDEX_WALK_BUDGET: Duration = Duration::from_secs(3);
const MAX_INDEXED_DIRS: usize = 50_000;

fn cached_index(workspace: &str) -> Option<(Arc<Vec<(String, String, u64)>>, bool)> {
    let cache = FILE_INDEX.lock().unwrap_or_else(|e| e.into_inner());
    cache
        .as_ref()
        .filter(|c| c.workspace == workspace && c.built.elapsed() < INDEX_TTL)
        .map(|hit| (hit.files.clone(), hit.complete))
}

/// 작업 폴더를 훑어 `(상대 경로, 소문자, 크기)` 목록을 만든다. `budget` 이나 `max_dirs` 를 넘으면 거기까지의
/// 결과와 `complete=false` 를 돌려준다 — 시간은 폴더를 시작할 때와 엔트리 256개마다 본다(N-01).
fn walk_files(root: &Path, budget: Duration, max_dirs: usize) -> (Vec<(String, String, u64)>, bool) {
    let started = Instant::now();
    let mut dirs_seen = 0usize;
    let mut files = Vec::new();
    let mut complete = true;
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        dirs_seen += 1;
        if dirs_seen > max_dirs || started.elapsed() > budget {
            complete = false;
            break;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for (n, entry) in rd.flatten().enumerate() {
            if n % 256 == 255 && started.elapsed() > budget {
                complete = false;
                pending.clear();
                break;
            }
            if files.len() >= MAX_INDEXED_FILES {
                complete = false;
                pending.clear();
                break;
            }
            let Ok(ft) = entry.file_type() else { continue };
            if ft.is_dir() {
                if !is_search_skipped_dir(&entry.file_name().to_string_lossy(), dir == root) {
                    pending.push(entry.path());
                }
            } else if ft.is_file() {
                let path = entry.path();
                let rel = path.strip_prefix(root).unwrap_or(&path).to_string_lossy().replace('\\', "/");
                // Windows 의 디렉터리 항목은 크기를 함께 주므로 파일을 다시 열지 않는다.
                let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
                let lower = rel.to_lowercase();
                files.push((rel, lower, size));
            }
        }
    }
    (files, complete)
}

fn index_files(workspace: &str) -> (Arc<Vec<(String, String, u64)>>, bool) {
    if let Some(hit) = cached_index(workspace) {
        return hit;
    }
    let _walking = INDEX_WALK.lock().unwrap_or_else(|e| e.into_inner());
    // 앞선 훑기가 막 끝났을 수 있다.
    if let Some(hit) = cached_index(workspace) {
        return hit;
    }
    let (files, complete) = walk_files(Path::new(workspace), INDEX_WALK_BUDGET, MAX_INDEXED_DIRS);
    let files = Arc::new(files);
    let mut cache = FILE_INDEX.lock().unwrap_or_else(|e| e.into_inner());
    *cache = Some(FileIndex {
        workspace: workspace.to_string(),
        built: Instant::now(),
        files: files.clone(),
        complete,
    });
    (files, complete)
}

/// 작업 폴더 전체에서 경로에 `query` 가 든 파일 — 이름이 맞는 것, 짧은 경로 순.
///
/// 화면의 파일 목록은 현재 폴더만 담는다. 그 목록만 거르면 있는 파일이 "없음" 이 된다.
/// 빈 검색어는 얕은 경로부터의 파일 목록이다 (`@` 자동완성 · 빠른 열기의 첫 화면).
pub fn find_files(workspace: &str, query: &str, limit: usize) -> Value {
    let needle = query.trim().replace('\\', "/").to_lowercase();
    let (files, complete) = index_files(workspace);
    let mut hits: Vec<(bool, &(String, String, u64))> = files
        .iter()
        .filter(|(_, lower, _)| lower.contains(&needle))
        .map(|file| (!file.1.rsplit('/').next().unwrap_or("").contains(&needle), file))
        .collect();
    let total = hits.len();
    hits.sort_by(|a, b| (a.0, a.1 .1.len(), &a.1 .1).cmp(&(b.0, b.1 .1.len(), &b.1 .1)));
    let entries: Vec<Value> = hits
        .into_iter()
        .take(limit)
        .map(|(_, (rel, _, size))| {
            json!({
                "name": rel.rsplit('/').next().unwrap_or(rel),
                "path": Path::new(workspace).join(rel).to_string_lossy(),
                "relPath": rel,
                "kind": "file",
                "size": size,
            })
        })
        .collect();
    json!({ "query": query, "entries": entries, "total": total, "complete": complete })
}

/// 내용 검색의 한도 — 넘으면 결과에 그 사실을 싣는다.
const MAX_SEARCHED_FILE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_SEARCHED_FILES: usize = 30_000;
const MAX_COUNTED_MATCHES: usize = 10_000;
const SHOWN_PER_FILE: usize = 25;
const SEARCH_BUDGET: Duration = Duration::from_secs(8);

/// BUG-004: `regex::Error` 의 여러 줄 표시(패턴·화살표 그림 포함)에서 사유 한 줄(`error: …`)만 꺼낸다.
fn short_regex_error(e: &regex::Error) -> String {
    let full = e.to_string();
    full.lines()
        .rev()
        .find_map(|l| l.trim().strip_prefix("error:").map(|r| r.trim().to_string()))
        .filter(|r| !r.is_empty())
        .unwrap_or(full)
}

/// 작업 폴더 전체 텍스트 파일 검색(대소문자 무시 또는 정규식).
pub fn search_in_workspace(
    workspace: &str,
    query: &str,
    use_regex: bool,
    case_sensitive: bool,
    max_results: usize,
) -> Value {
    let q = query.trim();
    if q.is_empty() {
        return json!({ "ok": true, "query": "", "totalMatches": 0, "files": [], "truncated": false });
    }
    let regex_compiled = if use_regex {
        let pattern = if case_sensitive {
            q.to_string()
        } else {
            format!("(?i){q}")
        };
        match regex::Regex::new(&pattern) {
            Ok(r) => Some(r),
            Err(e) => {
                return json!({
                    "ok": false,
                    "query": q,
                    "error": tr!("정규식 오류: {}", "Regular expression error: {}", short_regex_error(&e)),
                    "totalMatches": 0,
                    "files": [],
                });
            }
        }
    } else {
        None
    };
    let needle_lower = q.to_lowercase();
    let matches_line = |line: &str| -> Option<usize> {
        if let Some(re) = &regex_compiled {
            re.find(line).map(|m| m.start())
        } else if case_sensitive {
            line.find(q)
        } else {
            line.to_lowercase().find(&needle_lower)
        }
    };
    let root = Path::new(workspace);
    let shown_limit = max_results.clamp(10, 500);
    let mut files_out: Vec<Value> = Vec::new();
    let (mut total, mut shown, mut visited, mut skipped_large) = (0usize, 0usize, 0usize, 0usize);
    let mut complete = true;
    let started = Instant::now();
    // 이름 순으로 깊이 우선 — 뒤에 넣은 것부터 꺼내므로 거꾸로 쌓는다.
    let mut pending = vec![root.to_path_buf()];
    'walk: while let Some(path) = pending.pop() {
        if path.is_dir() {
            let Ok(rd) = std::fs::read_dir(&path) else { continue };
            let mut entries: Vec<_> = rd
                .flatten()
                .filter(|e| match e.file_type() {
                    Ok(t) if t.is_dir() => !is_search_skipped_dir(&e.file_name().to_string_lossy(), path == root),
                    Ok(t) => t.is_file(),
                    Err(_) => false,
                })
                .collect();
            entries.sort_by_key(|e| std::cmp::Reverse(e.file_name().to_string_lossy().to_lowercase()));
            pending.extend(entries.into_iter().map(|e| e.path()));
            continue;
        }
        if visited >= MAX_SEARCHED_FILES || total >= MAX_COUNTED_MATCHES || started.elapsed() >= SEARCH_BUDGET {
            complete = false;
            break 'walk;
        }
        visited += 1;
        let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        if size == 0 {
            continue;
        }
        if size > MAX_SEARCHED_FILE_BYTES {
            skipped_large += 1;
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else { continue };
        let utf16 = bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF]);
        if !utf16 && bytes[..bytes.len().min(4096)].contains(&0) {
            continue;
        }
        let Ok(text) = connect_engine::tools::decode_file_bytes(&bytes) else { continue };
        let mut matches = Vec::new();
        let mut in_file = 0usize;
        for (idx, line) in text.lines().enumerate() {
            let Some(col) = matches_line(line) else { continue };
            in_file += 1;
            if matches.len() < SHOWN_PER_FILE && shown < shown_limit {
                let snippet: String = line.chars().take(180).collect();
                matches.push(json!({ "line": idx + 1, "column": col + 1, "text": snippet }));
                shown += 1;
            }
        }
        total += in_file;
        if in_file > 0 {
            let rel = path.strip_prefix(root).unwrap_or(&path).to_string_lossy().replace('\\', "/");
            files_out.push(json!({
                "name": rel.rsplit('/').next().unwrap_or(&rel),
                "path": path.to_string_lossy(),
                "relPath": rel,
                "matches": matches,
                "matchCount": in_file,
            }));
        }
    }

    json!({
        "ok": true,
        "query": q,
        "totalMatches": total,
        "shownMatches": shown,
        "truncated": shown < total || !complete || skipped_large > 0,
        "complete": complete,
        "skippedLarge": skipped_large,
        "files": files_out,
    })
}

/// 파이프를 기다리는 동안 계속 비운다 — 비우지 않으면 출력이 파이프 버퍼를 넘는 순간 자식이 쓰기에서
/// 멈춘다 (QA 2026-11-21 BUG-022). 읽은 만큼은 파이프가 닫히지 않아도 꺼낼 수 있다.
fn drain(pipe: Option<impl std::io::Read + Send + 'static>) -> (Arc<Mutex<Vec<u8>>>, std::thread::JoinHandle<()>) {
    let collected = Arc::new(Mutex::new(Vec::new()));
    let sink = collected.clone();
    let reader = std::thread::spawn(move || {
        let Some(mut pipe) = pipe else { return };
        let mut chunk = [0u8; 8192];
        while let Ok(n) = std::io::Read::read(&mut pipe, &mut chunk) {
            if n == 0 {
                break;
            }
            let mut sink = sink.lock().unwrap_or_else(|e| e.into_inner());
            // 끝없이 쓰는 명령이 메모리를 다 쓰지 않게 앞부분을 버린다.
            if sink.len() > 8 * 1024 * 1024 {
                let half = sink.len() / 2;
                sink.drain(..half);
            }
            sink.extend_from_slice(&chunk[..n]);
        }
    });
    (collected, reader)
}

/// 긴 출력은 앞과 끝을 남긴다 — 오류는 대개 끝에 있다.
fn clip_output(text: &str) -> String {
    const HALF: usize = 16_000;
    let total = text.chars().count();
    if total <= HALF * 2 {
        return text.to_string();
    }
    let head: String = text.chars().take(HALF).collect();
    let tail: String = text.chars().skip(total - HALF).collect();
    let omitted = total - HALF * 2;
    format!("{head}\n{}\n{tail}", tr!("… (출력이 길어 가운데 {omitted}자를 생략했습니다) …", "… ({omitted} characters omitted from the middle) …"))
}

/// 내장 실행 터미널 드로어 명령 실행 (타임아웃 · 중지 보호, 출력 길이 제한).
///
/// 명령마다 새 셸이다. 끝난 위치를 `cwd` 로 돌려주어 다음 명령이 이어 쓴다.
pub fn run_terminal_command(directory: &str, command: &str, timeout_secs: u64, stop: &AtomicBool) -> Value {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return json!({ "ok": false, "error": tr!("실행할 명령을 입력하세요.", "Enter a command to run.") });
    }
    let started = Instant::now();
    let max_wait = Duration::from_secs(timeout_secs.clamp(5, 120));
    let cwd_file = std::env::temp_dir().join(format!("connect-term-{}.cwd", uuid::Uuid::new_v4().simple()));
    #[cfg(not(target_os = "windows"))]
    let quoted = cwd_file.to_string_lossy().replace('\'', "''");
    // `>` 로 쓴 기존 파일의 인코딩 · BOM · 줄 끝을 지킨다(엔진의 셸 도구와 같은 규칙).
    let formats = connect_engine::shell_text::FileFormats::watch(trimmed, Path::new(directory));

    #[cfg(target_os = "windows")]
    let spawn_res = {
        let sys_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
        let ps_exe = std::path::PathBuf::from(sys_root)
            .join("System32")
            .join("WindowsPowerShell")
            .join("v1.0")
            .join("powershell.exe");
        // SEC-H11: 위치 파일 경로는 환경변수로 넘긴다.
        let script = connect_engine::tools::powershell_script_then(
            trimmed,
            "try { [IO.File]::WriteAllText($env:CC_TERM_CWD_FILE, (Get-Location).ProviderPath) } catch {}",
        );
        let mut cmd = Command::new(if ps_exe.is_file() { ps_exe } else { std::path::PathBuf::from("powershell.exe") });
        hide_console_window(&mut cmd);
        connect_engine::tools::set_python_utf8(&mut cmd);
        cmd.env("CC_TERM_CWD_FILE", &cwd_file)
            .args(["-NoProfile", "-Command", &script])
            .current_dir(directory)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
    };
    #[cfg(not(target_os = "windows"))]
    let spawn_res = Command::new("sh")
        .args(["-lc", &format!("{trimmed}\n__cc=$?\npwd > '{quoted}'\nexit $__cc")])
        .current_dir(directory)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();

    let mut child = match spawn_res {
        Ok(c) => c,
        Err(e) => {
            return json!({
                "ok": false,
                "command": trimmed,
                "error": tr!("명령을 시작하지 못했습니다: {e}", "Could not start the command: {e}"),
                "exitCode": -1,
                "stdout": "",
                "stderr": "",
                "elapsedMs": started.elapsed().as_millis() as u64,
            });
        }
    };

    let (stdout, stdout_reader) = drain(child.stdout.take());
    let (stderr, stderr_reader) = drain(child.stderr.take());

    let mut timed_out = false;
    let mut stopped = false;
    let mut exited = None;
    let status = loop {
        if exited.is_none() {
            match child.try_wait() {
                Ok(found) => exited = found,
                Err(e) => break Err(e),
            }
        }
        // 셸이 끝나도 남은 자손이 파이프를 쥐고 있으면 출력은 끝나지 않은 것이다.
        if let Some(status) = exited {
            if stdout_reader.is_finished() && stderr_reader.is_finished() {
                break Ok(status);
            }
        }
        stopped = stop.load(Ordering::SeqCst);
        timed_out = !stopped && started.elapsed() >= max_wait;
        if stopped || timed_out {
            // 셸만 끝내면 자손(ping · 개발 서버 등)이 남아 결과가 계속 오지 않는다(BUG-012).
            connect_engine::tools::kill_process_tree(child.id());
            let _ = child.kill();
            let status = child.wait();
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline && !(stdout_reader.is_finished() && stderr_reader.is_finished()) {
                std::thread::sleep(Duration::from_millis(40));
            }
            break status;
        }
        std::thread::sleep(Duration::from_millis(40));
    };
    let cwd = std::fs::read_to_string(&cwd_file)
        .ok()
        .map(|s| s.trim_start_matches('\u{feff}').trim().to_string())
        .filter(|s| !s.is_empty() && Path::new(s).is_dir());
    let _ = std::fs::remove_file(&cwd_file);
    let take = |buffer: &Arc<Mutex<Vec<u8>>>| {
        // PowerShell 출력은 머리말로 UTF-8 이지만, 머리말이 적용되지 않은 경우를 위해
        // OEM 코드페이지(CP949) 대체 디코딩을 쓴다 — `from_utf8_lossy` 는 한글을 전부 깨뜨렸다.
        let bytes = buffer.lock().unwrap_or_else(|e| e.into_inner());
        connect_engine::tools::decode_console_bytes(&bytes)
    };
    // `Write-Error` 가 래퍼 스크립트 전체를 stderr 앞머리로 찍는다 — 잘라내기 전에 걷어낸다.
    let take_stderr = |buffer| clip_output(&connect_engine::tools::ScriptEchoFilter::apply(trimmed, &take(buffer)));

    match status {
        Ok(status) => {
            let code = status.code().unwrap_or(-1);
            let (out_text, mut err_text) = (take(&stdout), take_stderr(&stderr));
            let early_stop = !timed_out
                && !stopped
                && connect_engine::tools::stopped_by_select_first(trimmed, code, out_text.lines().count(), err_text.trim().is_empty());
            let code = if timed_out { 124 } else if stopped { 130 } else if early_stop { 0 } else { code };
            let ok = (status.success() || early_stop) && !timed_out && !stopped;
            for notice in formats.keep() {
                if !err_text.is_empty() && !err_text.ends_with('\n') {
                    err_text.push('\n');
                }
                err_text.push_str(&notice);
            }
            json!({
                "ok": ok,
                "command": trimmed,
                "exitCode": code,
                "timedOut": timed_out,
                "stopped": stopped,
                "cwd": cwd,
                "stdout": clip_output(&out_text),
                "stderr": err_text,
                "elapsedMs": started.elapsed().as_millis() as u64,
            })
        }
        Err(e) => json!({
            "ok": false,
            "command": trimmed,
            "exitCode": -1,
            "timedOut": timed_out,
            "stdout": "",
            "stderr": tr!("출력 수집 실패: {e}", "Could not collect the output: {e}"),
            "elapsedMs": started.elapsed().as_millis() as u64,
        }),
    }
}

const SNAPSHOT_LIMIT: usize = 600;

/// Phase D-3: 경량 작업 폴더 변경 감시용 스냅샷 맵 (`relPath -> (size, mtime_ms)`).
pub fn workspace_file_snapshot(workspace: &str) -> HashMap<String, (u64, u64)> {
    let mut snap = HashMap::new();
    let root = Path::new(workspace);
    if !root.is_dir() {
        return snap;
    }
    fn scan(root: &Path, dir: &Path, depth: usize, snap: &mut HashMap<String, (u64, u64)>) {
        if depth > 4 || snap.len() >= SNAPSHOT_LIMIT {
            return;
        }
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        // 이 폴더의 항목을 먼저 다 적고 하위로 내려간다 — 큰 하위 폴더가 상한을 먼저 써 버리면
        // 탐색기에 보이는 파일의 변경을 놓친다.
        let mut below = Vec::new();
        for entry in rd.flatten() {
            if snap.len() >= SNAPSHOT_LIMIT {
                break;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let Ok(ft) = entry.file_type() else { continue };
            let p = entry.path();
            if ft.is_dir() {
                if name != ".git" {
                    let rel = p
                        .strip_prefix(root)
                        .unwrap_or(&p)
                        .to_string_lossy()
                        .replace('\\', "/");
                    snap.insert(format!("d:{rel}"), (0, 0));
                    if !is_ignored_dir(&name) {
                        below.push(p);
                    }
                }
            } else if ft.is_file() {
                let rel = p
                    .strip_prefix(root)
                    .unwrap_or(&p)
                    .to_string_lossy()
                    .replace('\\', "/");
                let meta = entry.metadata().ok();
                let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
                let mtime = meta
                    .as_ref()
                    .and_then(|m| m.modified().ok())
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0);
                snap.insert(rel, (size, mtime));
            }
        }
        for p in below {
            scan(root, &p, depth + 1, snap);
        }
    }
    scan(root, root, 0, &mut snap);
    snap
}

/// OS 파일 이벤트 하나가 탐색기 갱신이 필요한 변경인가 — `.git/` · `.connect-code/` · `node_modules/` ·
/// `target/` 처럼 스냅샷이 보지 않는 폴더 아래의 이벤트는 버린다 (plan/07 §3.3). `git status` 가
/// `.git/index` 를 고치는 것 같은 우리 자신의 부수 효과가 다시 갱신을 부르지 않게 한다.
/// 작업 폴더 밖 경로(드물게 이름 대소문자가 다른 경우 등)는 놓치지 않도록 관련 있다고 본다.
pub fn is_watch_relevant(root: &Path, path: &Path) -> bool {
    let Ok(rel) = path.strip_prefix(root) else { return true };
    let parts: Vec<String> = rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    // `.git` 은 탐색기에 없다. 나머지 제외 폴더는 폴더 자체는 보이므로 그 *아래* 변경만 버린다.
    !parts.iter().any(|p| p == ".git") && !parts.iter().rev().skip(1).any(|p| is_ignored_dir(p))
}

/// 이벤트가 오면 이만큼 조용해질 때까지 기다렸다가 한 번만 다시 본다.
const WATCH_DEBOUNCE: Duration = Duration::from_millis(300);
/// 이벤트가 끊이지 않아도(빌드 · 설치 중) 이 간격으로는 다시 본다.
const WATCH_MAX_DELAY: Duration = Duration::from_secs(2);
/// OS 감시를 쓸 수 없는 폴더(일부 네트워크 드라이브 등)의 예전 방식 주기.
const WATCH_POLL_FALLBACK: Duration = Duration::from_millis(1500);
/// 유휴 중 폴더 전환 · 종료 신호를 확인하는 간격 — 메모리 값만 본다(디스크 · `git` 은 0회).
const WATCH_IDLE_CHECK: Duration = Duration::from_secs(1);

/// 작업 폴더 변경 감시 (plan/07 §3.3). 예전에는 1.5초마다 영원히 스냅샷(깊이 4 재귀 `metadata()`)을
/// 떠서 비교했다. 이제 OS 이벤트(`notify::RecommendedWatcher` — Windows 는 `ReadDirectoryChangesW`)가
/// 올 때만 300ms 디바운스 뒤 스냅샷을 한 번 떠 비교하고, 달라졌으면 `on_change(작업 폴더, 바뀐 파일)` 를
/// 부른다 — 유휴 중 디스크 I/O · `git` 실행은 0회. 감시를 걸 수 없으면 예전 1.5초 비교로 돌아간다.
/// `stop` 은 시험용 — 앱은 끝날 때까지 돈다.
pub fn run_workspace_watcher(
    workspace: Arc<Mutex<String>>,
    stop: Arc<AtomicBool>,
    mut on_change: impl FnMut(&str, Vec<Value>),
) {
    use notify::Watcher;
    let root: Arc<Mutex<PathBuf>> = Arc::default();
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let callback_root = root.clone();
    let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        let relevant = match res {
            // 감시 자체의 오류(버퍼 넘침 등)는 무엇이 바뀌었는지 모른다 — 다시 본다.
            Err(_) => true,
            Ok(event) if matches!(event.kind, notify::EventKind::Access(_)) => false,
            Ok(event) => {
                let root = callback_root.lock().unwrap_or_else(|e| e.into_inner()).clone();
                event.paths.is_empty() || event.paths.iter().any(|p| is_watch_relevant(&root, p))
            }
        };
        if relevant {
            let _ = tx.send(());
        }
    })
    .ok();
    let mut watched = String::new();
    let mut prev: HashMap<String, (u64, u64)> = HashMap::new();
    let mut polling = false;
    while !stop.load(Ordering::SeqCst) {
        let current = workspace.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if current != watched {
            if let Some(w) = watcher.as_mut() {
                if !watched.is_empty() {
                    let _ = w.unwatch(Path::new(&watched));
                }
            }
            *root.lock().unwrap_or_else(|e| e.into_inner()) = PathBuf::from(&current);
            polling = match watcher.as_mut() {
                Some(w) => w.watch(Path::new(&current), notify::RecursiveMode::Recursive).is_err(),
                None => true,
            };
            watched = current;
            prev = workspace_file_snapshot(&watched);
            // 앞 폴더의 남은 이벤트는 버린다.
            while rx.try_recv().is_ok() {}
            continue;
        }
        if polling {
            std::thread::sleep(WATCH_POLL_FALLBACK);
        } else {
            match rx.recv_timeout(WATCH_IDLE_CHECK) {
                Ok(()) => {
                    let first = Instant::now();
                    while first.elapsed() < WATCH_MAX_DELAY {
                        match rx.recv_timeout(WATCH_DEBOUNCE) {
                            Ok(()) => continue,
                            Err(_) => break,
                        }
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    polling = true;
                    continue;
                }
            }
        }
        // 기다리는 사이 폴더가 바뀌었으면 새 폴더 기준으로 처음부터.
        if *workspace.lock().unwrap_or_else(|e| e.into_inner()) != watched {
            continue;
        }
        let next = workspace_file_snapshot(&watched);
        if next != prev {
            let modified = modified_files(&prev, &next);
            prev = next;
            on_change(&watched, modified);
        }
    }
}

/// 두 스냅샷 사이에 내용이 바뀐 파일 목록(`{path, size, mtimeMs}`).
///
/// 이름만 알리면 편집기가 자기가 방금 저장한 파일까지 "외부 변경"으로 보게 된다 —
/// 바뀐 뒤의 크기·수정 시각을 함께 보내 화면이 이미 알고 있는 판인지 가리게 한다.
pub fn modified_files(prev: &HashMap<String, (u64, u64)>, next: &HashMap<String, (u64, u64)>) -> Vec<Value> {
    let changed = next
        .iter()
        .filter(|(rel, now)| !rel.starts_with("d:") && prev.get(*rel).is_some_and(|before| before != *now))
        .map(|(rel, (size, mtime_ms))| json!({ "path": rel, "size": size, "mtimeMs": mtime_ms }));
    // 파일 수 상한에 걸린 목록에서 빠진 것은 지워진 것이 아닐 수 있다.
    let capped = prev.len() >= SNAPSHOT_LIMIT || next.len() >= SNAPSHOT_LIMIT;
    let deleted = prev
        .keys()
        .filter(|rel| !capped && !rel.starts_with("d:") && !next.contains_key(*rel))
        .map(|rel| json!({ "path": rel, "deleted": true }));
    changed.chain(deleted).collect()
}

#[cfg(test)]
mod climb_tests {
    use super::climbs_up;

    #[test]
    fn only_a_dot_segment_climbs_up() {
        for path in ["..", "../x", "a\\..\\b", "a/ .. /b", "...", "x/.. "] {
            assert!(climbs_up(path), "{path:?}");
        }
        for path in ["v1..v2.diff", "notes..old.txt", "..hidden", "a/b..c/d", "./x"] {
            assert!(!climbs_up(path), "{path:?}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// N-01: 훑기 예산을 넘으면 거기까지의 결과와 `complete=false` 를 돌려주고, 넉넉하면 전부 찾는다.
    #[test]
    fn walk_files_stops_at_its_budget_and_reports_incomplete() {
        let dir = std::env::temp_dir().join(format!("connect-walk-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..600 {
            std::fs::write(dir.join(format!("f{i}.txt")), b"x").unwrap();
        }
        let (all, complete) = walk_files(&dir, Duration::from_secs(30), 1000);
        assert!(complete);
        assert_eq!(all.len(), 600);
        let (_, by_dirs) = walk_files(&dir, Duration::from_secs(30), 0);
        assert!(!by_dirs, "directory cap must mark the result incomplete");
        let (some, by_time) = walk_files(&dir, Duration::ZERO, 1000);
        assert!(!by_time, "an exhausted time budget must mark the result incomplete");
        assert!(some.len() < 600);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn explorer_arguments_quote_only_the_path() {
        let args = |select| explorer_command(r"C:\a b\f.txt", select).get_args().map(|a| a.to_string_lossy().into_owned()).collect::<Vec<_>>();
        assert_eq!(args(true), [r#"/select,"C:\a b\f.txt""#]);
        assert_eq!(args(false), [r#""C:\a b\f.txt""#]);
    }

    /// "프로그램으로 열기": 실행 파일·스크립트·폴더·작업 폴더 밖·없는 파일은 프로그램을 띄우기 전에 거절한다.
    #[test]
    fn open_with_default_program_refuses_executables_folders_and_outside_paths() {
        for name in ["a.exe", "b.BAT", "c.ps1", "d.js", "e.lnk", "f.msi", "g.vbs", "h.cmd", "i.py", "j.chm"] {
            assert!(is_open_blocked(Path::new(name)), "{name}");
        }
        for name in ["a.txt", "b.pdf", "c.xlsx", "d.png", "noext", "e.md"] {
            assert!(!is_open_blocked(Path::new(name)), "{name}");
        }
        let dir = std::env::temp_dir().join(format!("connect-open-default-{}", uuid::Uuid::new_v4()));
        let ws = dir.join("ws");
        std::fs::create_dir_all(ws.join("sub")).unwrap();
        std::fs::write(ws.join("run.bat"), "echo x").unwrap();
        std::fs::write(dir.join("outside.txt"), "x").unwrap();
        let w = ws.to_str().unwrap();
        assert!(open_with_default_program(w, "").is_err());
        assert!(open_with_default_program(w, "missing.txt").is_err());
        assert!(open_with_default_program(w, "sub").is_err(), "폴더는 이 방법으로 열지 않는다");
        assert!(open_with_default_program(w, "run.bat").is_err(), "스크립트는 열지 않는다");
        for blocked in ["a.py", "a.PYW", "a.chm", "a.docm"] {
            std::fs::write(ws.join(blocked), "x").unwrap();
            assert!(open_with_default_program(w, blocked).is_err(), "{blocked} 는 열지 않는다");
        }
        assert!(open_with_default_program(w, dir.join("outside.txt").to_str().unwrap()).is_err(), "작업 폴더 밖은 열지 않는다");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 39차 QA BUG-009 — 금지 문자는 "경로 구분자" 가 아니라 어떤 문자가 문제인지 알린다.
    /// 폴더 구분자(`/` · `\`)와 드라이브(`C:`)는 금지 문자가 아니다.
    #[test]
    fn forbidden_characters_are_named_in_the_error() {
        assert_eq!(forbidden_chars_of("a<b>:c?.txt"), "< > : ?");
        assert_eq!(forbidden_chars_of("a::b"), ":");
        assert_eq!(forbidden_chars_of("ok name.txt"), "");
        assert_eq!(forbidden_chars_of("tab\there"), "U+0009");
        let err = validate_new_name("sub/a<b>:c?.txt").unwrap_err();
        assert!(err.contains("< > : ?") && !err.contains("구분자") && !err.contains("separator"), "{err}");
        assert!(validate_new_name("C:/work/sub/new.txt").is_ok());
    }

    /// plan/07 §3.3: 스냅샷이 보지 않는 폴더 아래 이벤트는 버린다 — 작업 폴더 경로 자체에 `target`
    /// 같은 이름이 있어도 그 아래 모든 이벤트를 버리지 않는다(작업 폴더 기준 상대 경로로 본다).
    #[test]
    fn watch_events_under_ignored_folders_are_dropped_relative_to_the_workspace() {
        let root = Path::new("C:/work/target/proj");
        assert!(is_watch_relevant(root, &root.join("src/main.rs")));
        assert!(is_watch_relevant(root, &root.join("README.md")));
        for ignored in [".git/index", ".connect-code/pending_draft.json", "node_modules/a/b.js", "target/debug/x.exe", "sub/node_modules/x"] {
            assert!(!is_watch_relevant(root, &root.join(ignored)), "{ignored}");
        }
        assert!(is_watch_relevant(root, Path::new("D:/elsewhere/file.txt")), "작업 폴더 밖 경로는 놓치지 않는다");
    }

    /// plan/07 §3.3: OS 이벤트로 바뀐 파일을 알리고, `.git` 아래 변경 · 유휴 상태에서는 아무것도 부르지 않는다.
    #[test]
    fn workspace_watcher_reports_changes_from_os_events_and_stays_quiet_otherwise() {
        let base = std::env::temp_dir().join(format!("connect-watch-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(base.join(".git")).unwrap();
        std::fs::write(base.join("a.txt"), "1").unwrap();
        let ws = Arc::new(Mutex::new(base.to_string_lossy().to_string()));
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::channel::<Vec<Value>>();
        let watcher = {
            let ws = ws.clone();
            let stop = stop.clone();
            std::thread::spawn(move || run_workspace_watcher(ws, stop, move |_, modified| {
                let _ = tx.send(modified);
            }))
        };
        std::thread::sleep(Duration::from_millis(400));
        // 무시하는 폴더 아래의 변경 · 유휴: 부르지 않는다.
        std::fs::write(base.join(".git/index"), "x").unwrap();
        assert!(rx.recv_timeout(Duration::from_millis(1500)).is_err(), ".git 아래 변경은 갱신을 부르지 않는다");
        // 보통 파일의 내용 변경: 디바운스 뒤 한 번 알린다.
        std::fs::write(base.join("a.txt"), "22").unwrap();
        let modified = rx.recv_timeout(Duration::from_secs(5)).expect("a.txt 변경을 알려야 한다");
        assert_eq!(modified.len(), 1, "{modified:?}");
        assert_eq!(modified[0]["path"], "a.txt");
        assert_eq!(modified[0]["size"], 2);
        stop.store(true, Ordering::SeqCst);
        watcher.join().unwrap();
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn find_files_searches_the_whole_folder_and_puts_name_matches_first() {
        let base = std::env::temp_dir().join(format!("connect-find-{}", uuid::Uuid::new_v4().simple()));
        let deep = base.join("a/b/c/d/e/f/needle-dir");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::create_dir_all(base.join("node_modules")).unwrap();
        std::fs::write(deep.join("plain.txt"), "1").unwrap();
        std::fs::write(deep.join("Needle.md"), "22").unwrap();
        std::fs::write(base.join("node_modules/needle.js"), "3").unwrap();
        for i in 0..600 {
            std::fs::write(base.join(format!("f{i:04}.txt")), "").unwrap();
        }
        let ws = base.to_str().unwrap();

        let found = find_files(ws, "NEEDLE", 10);
        let paths: Vec<&str> = found["entries"].as_array().unwrap().iter().map(|e| e["relPath"].as_str().unwrap()).collect();
        assert_eq!(paths, ["a/b/c/d/e/f/needle-dir/Needle.md", "a/b/c/d/e/f/needle-dir/plain.txt"]);
        assert_eq!(found["entries"][0]["size"], 2);
        assert_eq!(found["total"], 2);
        assert_eq!(found["complete"], true);

        // 화면 목록의 상한(500개) 뒤에 있는 파일도 찾는다. 결과는 요청한 수까지만 보낸다.
        assert_eq!(find_files(ws, "f0599", 10)["total"], 1);
        let many = find_files(ws, ".txt", 5);
        assert_eq!(many["entries"].as_array().unwrap().len(), 5);
        assert_eq!(many["total"], 601);
        let all = find_files(ws, "  ", 5);
        assert_eq!(all["entries"].as_array().unwrap().len(), 5, "빈 검색어도 파일을 보여 준다");
        std::fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn modified_files_reports_the_new_size_and_time_of_changed_files_only() {
        let prev = HashMap::from([
            ("same.txt".to_string(), (1, 10)),
            ("edited.txt".to_string(), (2, 20)),
            ("removed.txt".to_string(), (3, 30)),
            ("d:sub".to_string(), (0, 0)),
        ]);
        let next = HashMap::from([
            ("same.txt".to_string(), (1, 10)),
            ("edited.txt".to_string(), (5, 50)),
            ("added.txt".to_string(), (4, 40)),
            ("d:sub".to_string(), (0, 0)),
        ]);
        let changes = modified_files(&prev, &next);
        assert_eq!(changes, vec![json!({ "path": "edited.txt", "size": 5, "mtimeMs": 50 }), json!({ "path": "removed.txt", "deleted": true })]);
    }

    fn temp_folder(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("connect-{tag}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn renaming_follows_the_same_name_rules_as_creating() {
        let dir = temp_folder("rename-rules");
        std::fs::write(dir.join("a.txt"), "1").unwrap();
        std::fs::create_dir_all(dir.join("folder")).unwrap();
        let ws = dir.to_str().unwrap();
        for bad in ["NUL", "con", "aux.txt", "COM1", "trailing.", "a:b.txt", "q?.txt", "sub/PRN", "sub\\lpt1.md"] {
            for source in ["a.txt", "folder"] {
                assert!(rename_workspace_entry(ws, source, bad).is_err(), "{source} -> {bad}");
                assert!(create_workspace_file(ws, bad, "").is_err(), "create {bad}");
            }
        }
        assert!(dir.join("a.txt").is_file() && dir.join("folder").is_dir());
        // 대소문자만 바꾸기와 보통 이름은 된다.
        rename_workspace_entry(ws, "a.txt", "A.txt").unwrap();
        assert!(std::fs::read_dir(&dir).unwrap().flatten().any(|e| e.file_name() == "A.txt"));
        rename_workspace_entry(ws, "A.txt", "console.txt").unwrap();
        assert!(dir.join("console.txt").is_file());
        std::fs::remove_dir_all(&dir).ok();
    }

    /// 37차 QA BUG-1210-008: 너무 긴 이름은 OS 원문 오류("os error 123") 대신 길이 한도를 말한다.
    #[test]
    fn a_too_long_name_is_explained_instead_of_an_os_error() {
        let dir = temp_folder("long-name");
        let ws = dir.to_str().unwrap();
        let long = format!("{}.txt", "가".repeat(260));
        let err = create_workspace_file(ws, &long, "").unwrap_err();
        assert!(!err.contains("os error"), "{err}");
        assert!(err.contains("255"), "{err}");
        assert!(create_workspace_dir(ws, &format!("sub/{}", "a".repeat(256))).is_err());
        // 한도 안의 긴 이름은 된다.
        create_workspace_file(ws, &format!("{}.txt", "b".repeat(200)), "").unwrap();
        std::fs::remove_dir_all(&dir).ok();
    }

    /// BUG-004 · BUG-006: 잘못된 정규식은 사유 한 줄만, 이름 중복 오류는 전체 절대 경로 없이 알린다.
    #[test]
    fn bug004_bug006_errors_are_short_and_do_not_leak_absolute_paths() {
        let dir = temp_folder("bug0046");
        let ws = dir.to_str().unwrap();
        let bad = search_in_workspace(ws, "[a-", true, false, 10);
        assert_eq!(bad["ok"], false);
        let msg = bad["error"].as_str().unwrap();
        assert!(!msg.contains('\n') && !msg.contains('^') && !msg.contains("(?i)"), "{msg}");
        create_workspace_file(ws, "sub/a.txt", "").unwrap();
        let dup = create_workspace_file(ws, "sub/a.txt", "").unwrap_err();
        assert!(dup.contains("sub/a.txt") && !dup.contains(ws), "{dup}");
        let dir_dup = create_workspace_dir(ws, "sub").unwrap_err();
        assert!(!dir_dup.contains(ws), "{dir_dup}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn content_search_covers_deep_folders_and_says_what_it_left_out() {
        let dir = temp_folder("search");
        let deep = dir.join("1/2/3/4/5/6/7/8/9");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(deep.join("deep.txt"), "needle\n").unwrap();
        std::fs::write(dir.join("many.txt"), "needle\n".repeat(100)).unwrap();
        std::fs::write(dir.join("mid.log"), format!("{}\nneedle\n", "x".repeat(700 * 1024))).unwrap();
        std::fs::write(dir.join("huge.log"), format!("{}\nneedle\n", "x".repeat(5 * 1024 * 1024))).unwrap();
        let found = search_in_workspace(dir.to_str().unwrap(), "needle", false, false, 200);
        assert_eq!(found["totalMatches"], 102, "{found}");
        assert_eq!(found["shownMatches"], 27);
        assert_eq!(found["skippedLarge"], 1);
        assert_eq!(found["truncated"], true);
        assert_eq!(found["complete"], true);
        let names: Vec<&str> = found["files"].as_array().unwrap().iter().map(|f| f["relPath"].as_str().unwrap()).collect();
        assert_eq!(names, ["1/2/3/4/5/6/7/8/9/deep.txt", "many.txt", "mid.log"]);
        assert_eq!(found["files"][1]["matchCount"], 100);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_terminal_limit_and_stop_end_child_processes_and_cd_is_reported() {
        let dir = temp_folder("terminal");
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let ws = dir.to_str().unwrap();
        let keep_going = AtomicBool::new(false);
        let moved = run_terminal_command(ws, "cd sub", 30, &keep_going);
        assert!(moved["cwd"].as_str().is_some_and(|c| c.ends_with("sub")), "{moved}");
        let failed = run_terminal_command(ws, "cmd /c exit 3", 30, &keep_going);
        assert_eq!((failed["exitCode"].as_i64(), failed["ok"].as_bool()), (Some(3), Some(false)), "{failed}");
        #[cfg(windows)]
        {
            let long = "cmd /c ping -n 60 127.0.0.1";
            let started = Instant::now();
            let timed = run_terminal_command(ws, long, 6, &keep_going);
            assert_eq!(timed["timedOut"], true, "{timed}");
            assert!(started.elapsed() < Duration::from_secs(20), "{:?}", started.elapsed());
            let stop = AtomicBool::new(false);
            let started = Instant::now();
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    std::thread::sleep(Duration::from_secs(3));
                    stop.store(true, Ordering::SeqCst);
                });
                let stopped = run_terminal_command(ws, long, 60, &stop);
                assert_eq!((stopped["stopped"].as_bool(), stopped["exitCode"].as_i64()), (Some(true), Some(130)), "{stopped}");
            });
            assert!(started.elapsed() < Duration::from_secs(20), "{:?}", started.elapsed());
            // `>` 로 다시 쓴 파일은 원래 형식을 지킨다.
            std::fs::write(dir.join("lf.txt"), "하나\n").unwrap();
            let rewritten = run_terminal_command(ws, "'둘' > lf.txt; '셋' >> lf.txt; cd sub", 60, &keep_going);
            assert_eq!(rewritten["ok"], true, "{rewritten}");
            assert_eq!(std::fs::read_to_string(dir.join("lf.txt")).unwrap(), "둘\n셋\n");
        }
        let long_output = "x".repeat(50_000);
        let clipped = clip_output(&format!("head{long_output}tail"));
        assert!(clipped.starts_with("head") && clipped.ends_with("tail") && clipped.len() < 34_000);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn git_workspace_status_distinguishes_repo_ignored_sub_and_non_git() {
        let base = std::env::temp_dir().join(format!("connect-git-stat-{}", uuid::Uuid::new_v4().simple()));
        let non_git = base.join("outside");
        let repo = base.join("repo");
        let ignored_sub = repo.join("temp").join("qa-run");
        let tracked_sub = repo.join("packages").join("app");
        std::fs::create_dir_all(&non_git).unwrap();
        std::fs::create_dir_all(&ignored_sub).unwrap();
        std::fs::create_dir_all(&tracked_sub).unwrap();

        // 1) 저장소 밖 일반 폴더 → None
        let (br_out, map_out) = git_workspace_status(non_git.to_str().unwrap());
        assert!(br_out.is_none(), "non-git dir must not have branch: {br_out:?}");
        assert!(map_out.is_empty());

        // 2) 실제 git repo + .gitignore 구성
        let init = Command::new("git").args(["init", "-b", "main"]).current_dir(&repo).output().unwrap();
        assert!(init.status.success());
        Command::new("git").args(["config", "user.email", "qa@example.com"]).current_dir(&repo).output().unwrap();
        Command::new("git").args(["config", "user.name", "QA"]).current_dir(&repo).output().unwrap();
        std::fs::write(repo.join(".gitignore"), "/temp/\n").unwrap();
        std::fs::write(tracked_sub.join("lib.rs"), "pub fn f() {}\n").unwrap();
        std::fs::write(ignored_sub.join("scratch.txt"), "tmp").unwrap();
        Command::new("git").args(["add", ".gitignore", "packages/app/lib.rs"]).current_dir(&repo).output().unwrap();
        Command::new("git").args(["commit", "-m", "init"]).current_dir(&repo).output().unwrap();
        std::fs::write(tracked_sub.join("lib.rs"), "pub fn f() { 1 }\n").unwrap();

        // 저장소 루트 → Some("main") + 상대 경로 배지
        let (br_repo, map_repo) = git_workspace_status(repo.to_str().unwrap());
        assert_eq!(br_repo.as_deref(), Some("main"));
        assert_eq!(map_repo.get("packages/app/lib.rs").map(String::as_str), Some("M"));

        // .gitignore 된 하위 폴더 → None (상위 저장소 main 오탐 방지)
        let (br_ign, map_ign) = git_workspace_status(ignored_sub.to_str().unwrap());
        assert!(br_ign.is_none(), "ignored subdir must not show branch: {br_ign:?}");
        assert!(map_ign.is_empty());

        // 추적되는 하위 폴더 → Some("main") + prefix 제거된 "lib.rs"
        let (br_sub, map_sub) = git_workspace_status(tracked_sub.to_str().unwrap());
        assert_eq!(br_sub.as_deref(), Some("main"));
        assert_eq!(map_sub.get("lib.rs").map(String::as_str), Some("M"));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn r22_workspace_create_error_strips_verbatim_prefix() {
        let base = std::env::temp_dir().join(format!("connect-ws-verbatim-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&base).unwrap();
        let ws = base.to_str().unwrap();
        std::fs::write(base.join("dup.txt"), "hello").unwrap();

        let err = create_workspace_file(ws, "dup.txt", "new").unwrap_err();
        assert!(!err.contains(r"\\?\"), "error message must strip Windows verbatim prefix: {err}");

        let _ = std::fs::remove_dir_all(&base);
    }

    /// S-03 — 이미 있는 파일은 내용을 지키고, 끊어진 링크 위에는 만들지 않는다(작업 폴더 밖에 파일이 생기지 않는다).
    #[test]
    fn s03_create_keeps_existing_content_and_refuses_dangling_links() {
        let base = std::env::temp_dir().join(format!("connect-ws-s03-{}", uuid::Uuid::new_v4().simple()));
        let ws_dir = base.join("ws");
        std::fs::create_dir_all(&ws_dir).unwrap();
        let ws = ws_dir.to_str().unwrap();
        std::fs::write(ws_dir.join("keep.txt"), "original").unwrap();
        assert!(create_workspace_file(ws, "keep.txt", "new").is_err());
        assert_eq!(std::fs::read_to_string(ws_dir.join("keep.txt")).unwrap(), "original");
        assert!(create_workspace_file(ws, "sub/fresh.txt", "hi").is_ok());
        assert_eq!(std::fs::read_to_string(ws_dir.join("sub/fresh.txt")).unwrap(), "hi");
        // 바깥을 가리키는 끊어진 링크(권한이 없어 못 만들면 이 부분은 건너뛴다).
        let outside = base.join("outside.txt");
        let link = ws_dir.join("link.txt");
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_file(&outside, &link).is_ok();
        #[cfg(not(windows))]
        let made = std::os::unix::fs::symlink(&outside, &link).is_ok();
        if made {
            assert!(create_workspace_file(ws, "link.txt", "x").is_err());
            assert!(!outside.exists(), "a dangling link must not let a file appear outside the work folder");
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn run_command_with_timeout_enforces_deadline() {
        let mut cmd = if cfg!(windows) {
            let mut c = Command::new("cmd");
            c.args(["/C", "ping -n 8 127.0.0.1"]);
            c
        } else {
            let mut c = Command::new("sh");
            c.args(["-c", "sleep 8"]);
            c
        };
        hide_console_window(&mut cmd);
        let t0 = Instant::now();
        let err = run_command_with_timeout(&mut cmd, Duration::from_millis(300)).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
        assert!(t0.elapsed() < Duration::from_secs(4), "timeout must return promptly: {:?}", t0.elapsed());
    }

    fn w_git(dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .args(["-c", "user.name=QA", "-c", "user.email=qa@example.com"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }

    /// W-01·W-02: 한글 이름과 커밋 없는 새 저장소에서도 브랜치와 배지가 나온다.
    #[test]
    fn w01_w02_git_badges_survive_korean_names_and_a_repo_without_commits() {
        let base = std::env::temp_dir().join(format!("connect-w01-{}", uuid::Uuid::new_v4().simple()));
        let repo = base.join("repo");
        let sub = repo.join("한글 폴더");
        std::fs::create_dir_all(&sub).unwrap();
        w_git(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("한글 파일.txt"), "a").unwrap();
        std::fs::write(repo.join("plain.txt"), "b").unwrap();
        std::fs::write(sub.join("안쪽.txt"), "c").unwrap();

        // 커밋이 없다 — 브랜치 이름과 배지가 모두 나와야 한다.
        let (branch, map) = git_workspace_status(repo.to_str().unwrap());
        assert_eq!(branch.as_deref(), Some("main"));
        assert_eq!(map.get("한글 파일.txt").map(String::as_str), Some("?"), "{map:?}");
        assert_eq!(map.get("plain.txt").map(String::as_str), Some("?"));
        assert_eq!(map.get("한글 폴더/안쪽.txt").map(String::as_str), Some("?"));

        // 한글 하위 폴더를 작업 폴더로 열면 접두가 벗겨진다.
        let (_, sub_map) = git_workspace_status(sub.to_str().unwrap());
        assert_eq!(sub_map.get("안쪽.txt").map(String::as_str), Some("?"), "{sub_map:?}");

        // 이름 바꾸기는 새 한글 이름 하나로 나온다(원본 경로 레코드는 건너뛴다).
        w_git(&repo, &["add", "plain.txt"]);
        w_git(&repo, &["commit", "-q", "-m", "init"]);
        w_git(&repo, &["mv", "plain.txt", "새이름.txt"]);
        let (_, renamed) = git_workspace_status(repo.to_str().unwrap());
        assert_eq!(renamed.get("새이름.txt").map(String::as_str), Some("M"), "{renamed:?}");
        assert!(!renamed.contains_key("plain.txt"), "{renamed:?}");

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 시험용 링크 — 이 환경에서 만들 수 없으면 `false`.
    fn w_make_link(target: &Path, link: &Path) -> bool {
        #[cfg(windows)]
        let made = if target.is_dir() {
            std::os::windows::fs::symlink_dir(target, link)
        } else {
            std::os::windows::fs::symlink_file(target, link)
        };
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(target, link);
        made.is_ok()
    }

    fn w_is_link(path: &Path) -> bool {
        std::fs::symlink_metadata(path).map(|m| m.file_type().is_symlink()).unwrap_or(false)
    }

    /// W-03: 링크를 지우거나 이름을 바꿔도 가리키는 실제 항목은 그대로다.
    #[test]
    fn w03_deleting_or_renaming_a_link_leaves_its_target_alone() {
        let base = std::env::temp_dir().join(format!("connect-w03-{}", uuid::Uuid::new_v4().simple()));
        let ws = base.join("ws");
        let outside = base.join("outside");
        std::fs::create_dir_all(ws.join("real")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(ws.join("real").join("f.txt"), "keep").unwrap();
        std::fs::write(outside.join("o.txt"), "keep").unwrap();
        let w = ws.to_str().unwrap();
        if !w_make_link(&ws.join("real"), &ws.join("dirlink")) {
            eprintln!("w03: cannot create links on this machine — skipped");
            let _ = std::fs::remove_dir_all(&base);
            return;
        }

        // 폴더 링크 삭제: 링크만 사라지고 실제 폴더와 내용은 남는다.
        let out = delete_workspace_entry(w, "dirlink").unwrap();
        assert_eq!(out["permanent"], true);
        assert_eq!(out["isLink"], true, "BUG-003: 화면이 링크 삭제를 알아볼 수 있어야 한다");
        assert!(!w_is_link(&ws.join("dirlink")) && !ws.join("dirlink").exists());
        assert!(ws.join("real").join("f.txt").exists(), "목표가 지워졌다");

        // 폴더 링크 이름 바꾸기: 링크가 새 이름이 되고 목표 폴더 이름은 그대로.
        assert!(w_make_link(&ws.join("real"), &ws.join("link2")));
        rename_workspace_entry(w, "link2", "link3").unwrap();
        assert!(w_is_link(&ws.join("link3")) && !w_is_link(&ws.join("link2")));
        assert!(ws.join("real").join("f.txt").exists());
        // 대소문자만 바꾸는 이름 변경도 막히지 않는다.
        rename_workspace_entry(w, "link3", "LINK3").unwrap();

        // 파일 링크, 끊어진 링크, 작업 폴더 밖을 가리키는 링크도 링크만 지운다.
        assert!(w_make_link(&ws.join("real").join("f.txt"), &ws.join("filelink")));
        delete_workspace_entry(w, "filelink").unwrap();
        assert!(ws.join("real").join("f.txt").exists());
        assert!(w_make_link(&outside, &ws.join("outlink")));
        delete_workspace_entry(w, "outlink").unwrap();
        assert!(outside.join("o.txt").exists(), "밖의 목표가 지워졌다");
        assert!(w_make_link(&ws.join("real"), &ws.join("gone")));
        std::fs::remove_dir_all(ws.join("real")).unwrap();
        delete_workspace_entry(w, "gone").unwrap();
        assert!(!w_is_link(&ws.join("gone")));

        // 링크가 아닌 항목은 그대로 지워진다.
        std::fs::write(ws.join("plain.txt"), "x").unwrap();
        delete_workspace_entry(w, "plain.txt").unwrap();
        assert!(!ws.join("plain.txt").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    /// X-02(검증): NTFS 디렉터리 정션도 링크로 다뤄져 가리키는 폴더가 남는다 — 경로 끝에 `\\` 가 붙어도.
    #[cfg(windows)]
    #[test]
    fn x02_deleting_or_renaming_a_junction_leaves_its_target_alone() {
        let base = std::env::temp_dir().join(format!("connect-x02-{}", uuid::Uuid::new_v4().simple()));
        let ws = base.join("ws");
        std::fs::create_dir_all(ws.join("real")).unwrap();
        std::fs::write(ws.join("real").join("f.txt"), "keep").unwrap();
        let junction = |name: &str| {
            Command::new("cmd")
                .args(["/C", "mklink", "/J", ws.join(name).to_str().unwrap(), ws.join("real").to_str().unwrap()])
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false)
        };
        let w = ws.to_str().unwrap();
        if !junction("junc") {
            eprintln!("x02: cannot create junctions here — skipped");
            let _ = std::fs::remove_dir_all(&base);
            return;
        }
        delete_workspace_entry(w, "junc").unwrap();
        assert!(!ws.join("junc").exists() && ws.join("real").join("f.txt").exists(), "정션 삭제가 목표를 지웠다");

        assert!(junction("junc"));
        rename_workspace_entry(w, "junc", "junc2").unwrap();
        assert!(ws.join("junc2").exists() && !ws.join("junc").exists());
        assert!(ws.join("real").join("f.txt").exists());
        // 끝 구분자가 붙은 경로로 지워도 링크만 지워진다.
        delete_workspace_entry(w, "junc2\\").unwrap();
        assert!(!ws.join("junc2").exists() && ws.join("real").join("f.txt").exists(), "끝 `\\` 경로가 목표를 지웠다");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// X-07: 끊어진 링크 이름으로 새 폴더를 만들려 하면 "이미 존재" 로 거절한다.
    #[test]
    fn x07_create_dir_refuses_a_dangling_link_name() {
        let base = std::env::temp_dir().join(format!("connect-x07-{}", uuid::Uuid::new_v4().simple()));
        let ws = base.join("ws");
        std::fs::create_dir_all(ws.join("gone")).unwrap();
        if !w_make_link(&ws.join("gone"), &ws.join("dangling")) {
            eprintln!("x07: cannot create links here — skipped");
            let _ = std::fs::remove_dir_all(&base);
            return;
        }
        std::fs::remove_dir_all(ws.join("gone")).unwrap();
        let err = create_workspace_dir(ws.to_str().unwrap(), "dangling").unwrap_err();
        assert!(err.contains("dangling"), "{err}");
        assert!(w_is_link(&ws.join("dangling")));
        let _ = std::fs::remove_dir_all(&base);
    }

    /// W-04: 빌드 산출물 이름은 작업 폴더 직속일 때만 검색에서 빠진다.
    #[test]
    fn w04_search_skips_build_output_only_at_the_workspace_root() {
        let base = std::env::temp_dir().join(format!("connect-w04-{}", uuid::Uuid::new_v4().simple()));
        for dir in ["src/build", "build", "node_modules", "src/node_modules"] {
            std::fs::create_dir_all(base.join(dir)).unwrap();
            std::fs::write(base.join(dir).join("hit.txt"), "needle").unwrap();
        }
        let (files, complete) = walk_files(&base, Duration::from_secs(5), 1000);
        assert!(complete);
        let names: Vec<&str> = files.iter().map(|f| f.0.as_str()).collect();
        assert_eq!(names, ["src/build/hit.txt"], "{names:?}");

        let found = search_in_workspace(base.to_str().unwrap(), "needle", false, false, 50);
        let rels: Vec<&str> = found["files"].as_array().unwrap().iter().filter_map(|f| f["relPath"].as_str()).collect();
        assert_eq!(rels, ["src/build/hit.txt"], "{rels:?}");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 이름에 경로를 적으면 그 항목이 있는 폴더 기준이다 — 작업 폴더 맨 위로 옮기지 않는다.
    #[test]
    fn a_new_name_with_a_slash_is_relative_to_the_items_own_folder() {
        let dir = std::env::temp_dir().join(format!("connect-rename-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("docs")).unwrap();
        std::fs::write(dir.join("docs").join("a.txt"), "a").unwrap();
        let ws = dir.to_str().unwrap();
        let moved = rename_workspace_entry(ws, "docs/a.txt", "old/b.txt").unwrap();
        assert_eq!(moved["relPath"], "docs/old/b.txt");
        assert!(dir.join("docs").join("old").join("b.txt").is_file() && !dir.join("old").exists());
        for outside in ["/c.txt", "\\c.txt", "C:\\c.txt", "../c.txt"] {
            assert!(rename_workspace_entry(ws, "docs/old/b.txt", outside).is_err(), "{outside}");
        }
        assert!(dir.join("docs").join("old").join("b.txt").is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
