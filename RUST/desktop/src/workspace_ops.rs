//! 데스크톱 작업 폴더 CRUD · Git 상태 · 전체 텍스트 검색 · 내장 터미널 · 변경 감시 스냅샷.
//!
//! 모든 파일 변경 연산은 `canonicalize` 기반 워크스페이스 경계 검증을 통과해야 한다.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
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

/// 작업 폴더 내부의 기존 파일 또는 폴더 경로를 검증해 돌려준다.
pub fn resolve_existing_inside(workspace: &str, target: &str) -> Result<PathBuf, String> {
    let ws_root = std::fs::canonicalize(workspace)
        .map_err(|e| format!("작업 폴더를 확인할 수 없습니다: {e}"))?;
    let p = Path::new(target);
    let candidate = if p.is_absolute() {
        p.to_path_buf()
    } else {
        Path::new(workspace).join(p)
    };
    let canon = std::fs::canonicalize(&candidate)
        .map_err(|_| format!("대상을 찾을 수 없습니다: {}", strip_verbatim_prefix(&candidate).display()))?;
    if !canon.starts_with(&ws_root) {
        return Err("작업 폴더 밖의 경로는 조작할 수 없습니다.".to_string());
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

/// 새로 생성될 파일/폴더의 대상 경로가 작업 폴더 내부인지 검증한다.
pub fn resolve_new_inside(workspace: &str, rel_or_abs: &str) -> Result<PathBuf, String> {
    let trimmed = rel_or_abs.trim();
    if trimmed.is_empty() {
        return Err("이름 또는 경로가 비어 있습니다.".to_string());
    }
    if trimmed.contains("..") {
        return Err("상위 폴더(..) 경로는 허용되지 않습니다.".to_string());
    }
    for seg in trimmed.split(['/', '\\']).filter(|s| !s.is_empty()) {
        if seg.contains(':') && !(seg.len() == 2 && seg.as_bytes()[0].is_ascii_alphabetic() && seg.as_bytes()[1] == b':') {
            return Err(format!("잘못된 경로 구분자가 포함되어 있습니다: {seg}"));
        }
        if seg.chars().any(|c| matches!(c, '<' | '>' | '"' | '|' | '?' | '*')) {
            return Err(format!("파일 이름에 사용할 수 없는 문자가 있습니다: {seg}"));
        }
        if seg != "." && (seg.ends_with('.') || seg.ends_with(' ')) {
            return Err(format!("파일/폴더 이름은 '.' 또는 공백으로 끝날 수 없습니다: {seg}"));
        }
        if !(seg.len() == 2 && seg.as_bytes()[1] == b':') && is_reserved_windows_name(seg) {
            return Err(format!("Windows 예약 장치 이름은 파일/폴더로 사용할 수 없습니다: {seg}"));
        }
    }
    let ws_root = std::fs::canonicalize(workspace)
        .map_err(|e| format!("작업 폴더를 확인할 수 없습니다: {e}"))?;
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
            None => return Err("유효하지 않은 경로입니다.".to_string()),
        }
    }
    let canon_ancestor = std::fs::canonicalize(probe)
        .map_err(|e| format!("상위 폴더를 확인할 수 없습니다: {e}"))?;
    if !canon_ancestor.starts_with(&ws_root) {
        return Err("작업 폴더 밖에는 파일이나 폴더를 만들 수 없습니다.".to_string());
    }
    Ok(candidate)
}

/// 새 파일 생성 (필요 시 중간 디렉터리 포함).
pub fn create_workspace_file(workspace: &str, rel_path: &str, initial_content: &str) -> Result<Value, String> {
    let target = resolve_new_inside(workspace, rel_path)?;
    if target.exists() {
        return Err(format!(
            "이미 같은 이름의 파일 또는 폴더가 있습니다: {}",
            strip_verbatim_prefix(&target).display()
        ));
    }
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("상위 폴더를 생성하지 못했습니다: {e}"))?;
    }
    std::fs::write(&target, initial_content.as_bytes())
        .map_err(|e| format!("파일을 생성하지 못했습니다: {e}"))?;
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
    if target.exists() {
        return Err(format!("이미 존재하는 경로입니다: {}", strip_verbatim_prefix(&target).display()));
    }
    std::fs::create_dir_all(&target)
        .map_err(|e| format!("폴더를 생성하지 못했습니다: {e}"))?;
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
        .map_err(|e| format!("작업 폴더를 확인할 수 없습니다: {e}"))?;
    let src = resolve_existing_inside(workspace, old_path)?;
    if src == ws_root {
        return Err("작업 폴더 루트 자체의 이름은 바꿀 수 없습니다.".to_string());
    }
    let trimmed = new_name_or_rel.trim();
    if trimmed.is_empty() || trimmed.contains("..") {
        return Err("올바르지 않은 새 이름입니다.".to_string());
    }
    let dst = if trimmed.contains('/') || trimmed.contains('\\') {
        resolve_new_inside(workspace, trimmed)?
    } else {
        let parent = src
            .parent()
            .ok_or_else(|| "상위 폴더를 확인할 수 없습니다.".to_string())?;
        let cand = parent.join(trimmed);
        if !cand.starts_with(&ws_root) {
            return Err("작업 폴더 밖으로는 이동할 수 없습니다.".to_string());
        }
        cand
    };
    if dst.exists() {
        return Err(format!("이미 같은 이름이 존재합니다: {}", strip_verbatim_prefix(&dst).display()));
    }
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::rename(&src, &dst).map_err(|e| format!("이름을 변경하지 못했습니다: {e}"))?;
    let clean_src = strip_verbatim_prefix(&src);
    let clean_dst = strip_verbatim_prefix(&dst);
    let clean_ws = strip_verbatim_prefix(&ws_root);
    let rel = clean_dst
        .strip_prefix(&clean_ws)
        .unwrap_or(&clean_dst)
        .to_string_lossy()
        .replace('\\', "/");
    Ok(json!({
        "ok": true,
        "oldPath": clean_src.to_string_lossy(),
        "path": clean_dst.to_string_lossy(),
        "relPath": rel,
    }))
}

/// 작업 폴더 내부 파일 또는 폴더 삭제.
pub fn delete_workspace_entry(workspace: &str, target: &str) -> Result<Value, String> {
    let ws_root = std::fs::canonicalize(workspace)
        .map_err(|e| format!("작업 폴더를 확인할 수 없습니다: {e}"))?;
    let canon = resolve_existing_inside(workspace, target)?;
    if canon == ws_root {
        return Err("작업 폴더 루트는 삭제할 수 없습니다.".to_string());
    }
    if canon.is_dir() {
        std::fs::remove_dir_all(&canon).map_err(|e| format!("폴더를 삭제하지 못했습니다: {e}"))?;
    } else {
        std::fs::remove_file(&canon).map_err(|e| format!("파일을 삭제하지 못했습니다: {e}"))?;
    }
    Ok(json!({
        "ok": true,
        "deleted": canon.to_string_lossy(),
    }))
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
        let mut cmd = Command::new("explorer.exe");
        if canon.is_file() {
            cmd.arg(format!("/select,{clean}"));
        } else {
            cmd.arg(&clean);
        }
        cmd.spawn().map_err(|e| format!("탐색기를 열지 못했습니다: {e}"))?;
        Ok(())
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = clean;
        Err("이 운영체제에서는 탐색기 열기가 지원되지 않습니다.".to_string())
    }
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
pub fn git_workspace_status(workspace: &str) -> (Option<String>, HashMap<String, String>) {
    let mut map = HashMap::new();
    let root = Path::new(workspace);
    if !root.is_dir() {
        return (None, map);
    }
    let Some(toplevel_raw) = hide_console_window(&mut Command::new("git"))
        .args(["rev-parse", "--show-toplevel"])
        .current_dir(root)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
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
    let rel_prefix = hide_console_window(&mut Command::new("git"))
        .args(["rev-parse", "--show-prefix"])
        .current_dir(root)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().replace('\\', "/"))
        .unwrap_or_default();
    if !rel_prefix.is_empty() {
        let is_ignored = hide_console_window(&mut Command::new("git"))
            .args(["check-ignore", "-q", "."])
            .current_dir(root)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if is_ignored {
            return (None, map);
        }
    }

    let branch = hide_console_window(&mut Command::new("git"))
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .current_dir(root)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty());
    if branch.is_none() {
        return (None, map);
    }
    if let Ok(out) = hide_console_window(&mut Command::new("git"))
        .args(["status", "--porcelain", "-uall", "--", "."])
        .current_dir(root)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
    {
        if out.status.success() {
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                if line.len() < 4 {
                    continue;
                }
                let xy = &line[..2];
                let raw_path = line[3..].trim();
                // rename 형식("a -> b")이면 새 경로 사용
                let full_rel = raw_path
                    .rsplit_once(" -> ")
                    .map(|(_, b)| b)
                    .unwrap_or(raw_path)
                    .trim_matches('"')
                    .replace('\\', "/");
                let path_part = if rel_prefix.is_empty() {
                    full_rel
                } else if let Some(stripped) = full_rel.strip_prefix(&rel_prefix) {
                    stripped.to_string()
                } else {
                    continue;
                };
                let badge = if xy == "??" {
                    "?"
                } else if xy.contains('D') {
                    "D"
                } else if xy.contains('A') {
                    "A"
                } else if xy.contains('M') || xy.contains('R') {
                    "M"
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
                    "error": format!("정규식 오류: {e}"),
                    "totalMatches": 0,
                    "files": [],
                });
            }
        }
    } else {
        None
    };
    let needle_lower = q.to_lowercase();
    let root = Path::new(workspace);
    let mut files_out: Vec<Value> = Vec::new();
    let mut total_matches = 0usize;
    let mut truncated = false;
    let limit = max_results.clamp(10, 500);

    fn walk(
        root: &Path,
        dir: &Path,
        depth: usize,
        q: &str,
        needle_lower: &str,
        regex_compiled: &Option<regex::Regex>,
        case_sensitive: bool,
        limit: usize,
        total_matches: &mut usize,
        truncated: &mut bool,
        files_out: &mut Vec<Value>,
    ) {
        if depth > 6 || *total_matches >= limit {
            return;
        }
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        let mut entries: Vec<_> = rd.flatten().collect();
        entries.sort_by_key(|e| e.file_name().to_string_lossy().to_lowercase());
        for entry in entries {
            if *total_matches >= limit {
                *truncated = true;
                return;
            }
            let p = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            let Ok(ft) = entry.file_type() else { continue };
            if ft.is_dir() {
                if !is_ignored_dir(&name) {
                    walk(
                        root,
                        &p,
                        depth + 1,
                        q,
                        needle_lower,
                        regex_compiled,
                        case_sensitive,
                        limit,
                        total_matches,
                        truncated,
                        files_out,
                    );
                }
            } else if ft.is_file() {
                let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
                if size == 0 || size > 512 * 1024 {
                    continue;
                }
                let Ok(bytes) = std::fs::read(&p) else { continue };
                if bytes[..bytes.len().min(4096)].contains(&0) {
                    continue;
                }
                let Ok(text) = connect_engine::tools::decode_file_bytes(&bytes) else { continue };
                let mut matches = Vec::new();
                for (idx, line) in text.lines().enumerate() {
                    let hit_col = if let Some(re) = regex_compiled {
                        re.find(line).map(|m| m.start())
                    } else if case_sensitive {
                        line.find(q)
                    } else {
                        line.to_lowercase().find(needle_lower)
                    };
                    if let Some(col) = hit_col {
                        let snippet: String = line.chars().take(180).collect();
                        matches.push(json!({
                            "line": idx + 1,
                            "column": col + 1,
                            "text": snippet,
                        }));
                        *total_matches += 1;
                        if matches.len() >= 25 || *total_matches >= limit {
                            if *total_matches >= limit {
                                *truncated = true;
                            }
                            break;
                        }
                    }
                }
                if !matches.is_empty() {
                    let rel = p
                        .strip_prefix(root)
                        .unwrap_or(&p)
                        .to_string_lossy()
                        .replace('\\', "/");
                    files_out.push(json!({
                        "name": name,
                        "path": p.to_string_lossy(),
                        "relPath": rel,
                        "matches": matches,
                    }));
                }
            }
        }
    }

    if root.is_dir() {
        walk(
            root,
            root,
            0,
            q,
            &needle_lower,
            &regex_compiled,
            case_sensitive,
            limit,
            &mut total_matches,
            &mut truncated,
            &mut files_out,
        );
    }

    json!({
        "ok": true,
        "query": q,
        "totalMatches": total_matches,
        "truncated": truncated,
        "files": files_out,
    })
}

/// 내장 실행 터미널 드로어 명령 실행 (타임아웃 보호, 출력 길이 제한).
pub fn run_terminal_command(workspace: &str, command: &str, timeout_secs: u64) -> Value {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return json!({ "ok": false, "error": "실행할 명령을 입력하세요." });
    }
    let started = Instant::now();
    let max_wait = Duration::from_secs(timeout_secs.clamp(5, 120));

    #[cfg(target_os = "windows")]
    let spawn_res = hide_console_window(&mut Command::new("powershell"))
        .args(["-NoProfile", "-Command", &connect_engine::tools::powershell_script(trimmed)])
        .current_dir(workspace)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    #[cfg(not(target_os = "windows"))]
    let spawn_res = Command::new("sh")
        .args(["-lc", trimmed])
        .current_dir(workspace)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();

    let mut child = match spawn_res {
        Ok(c) => c,
        Err(e) => {
            return json!({
                "ok": false,
                "command": trimmed,
                "error": format!("명령을 시작하지 못했습니다: {e}"),
                "exitCode": -1,
                "stdout": "",
                "stderr": "",
                "elapsedMs": started.elapsed().as_millis() as u64,
            });
        }
    };

    // 파이프는 기다리는 동안 계속 비워야 한다 — 비우지 않으면 출력이 파이프 버퍼를 넘는 순간
    // 자식이 쓰기에서 멈추고, 타임아웃까지 기다린 뒤 강제 종료된다 (QA 2026-11-21 BUG-022).
    fn drain(pipe: Option<impl std::io::Read + Send + 'static>) -> std::thread::JoinHandle<Vec<u8>> {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut p) = pipe {
                let _ = std::io::Read::read_to_end(&mut p, &mut buf);
            }
            buf
        })
    }
    let stdout_reader = drain(child.stdout.take());
    let stderr_reader = drain(child.stderr.take());

    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Ok(s),
            Ok(None) => {
                if started.elapsed() >= max_wait {
                    timed_out = true;
                    let _ = child.kill();
                    break child.wait();
                }
                std::thread::sleep(Duration::from_millis(40));
            }
            Err(e) => break Err(e),
        }
    };
    let stdout_bytes = stdout_reader.join().unwrap_or_default();
    let stderr_bytes = stderr_reader.join().unwrap_or_default();

    match status {
        Ok(status) => {
            // PowerShell 출력은 머리말로 UTF-8 이지만, 머리말이 적용되지 않은 경우를 위해
            // OEM 코드페이지(CP949) 대체 디코딩을 쓴다 — `from_utf8_lossy` 는 한글을 전부 깨뜨렸다.
            let stdout = connect_engine::tools::decode_console_bytes(&stdout_bytes);
            let stderr = connect_engine::tools::decode_console_bytes(&stderr_bytes);
            let clip = |s: &str| -> String {
                if s.len() > 64 * 1024 {
                    let mut cut: String = s.chars().take(32_000).collect();
                    cut.push_str("\n… (출력이 길어 일부 생략됨)");
                    cut
                } else {
                    s.to_string()
                }
            };
            let code = status.code().unwrap_or(if timed_out { 124 } else { -1 });
            json!({
                "ok": !timed_out && code == 0,
                "command": trimmed,
                "exitCode": code,
                "timedOut": timed_out,
                "stdout": clip(&stdout),
                "stderr": clip(&stderr),
                "elapsedMs": started.elapsed().as_millis() as u64,
            })
        }
        Err(e) => json!({
            "ok": false,
            "command": trimmed,
            "exitCode": -1,
            "timedOut": timed_out,
            "stdout": "",
            "stderr": format!("출력 수집 실패: {e}"),
            "elapsedMs": started.elapsed().as_millis() as u64,
        }),
    }
}

/// Phase D-3: 경량 작업 폴더 변경 감시용 스냅샷 맵 (`relPath -> (size, mtime_ms)`).
pub fn workspace_file_snapshot(workspace: &str) -> HashMap<String, (u64, u64)> {
    let mut snap = HashMap::new();
    let root = Path::new(workspace);
    if !root.is_dir() {
        return snap;
    }
    fn scan(root: &Path, dir: &Path, depth: usize, snap: &mut HashMap<String, (u64, u64)>) {
        if depth > 4 || snap.len() >= 600 {
            return;
        }
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for entry in rd.flatten() {
            if snap.len() >= 600 {
                return;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let Ok(ft) = entry.file_type() else { continue };
            let p = entry.path();
            if ft.is_dir() {
                if !is_ignored_dir(&name) {
                    let rel = p
                        .strip_prefix(root)
                        .unwrap_or(&p)
                        .to_string_lossy()
                        .replace('\\', "/");
                    snap.insert(format!("d:{rel}"), (0, 0));
                    scan(root, &p, depth + 1, snap);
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
    }
    scan(root, root, 0, &mut snap);
    snap
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
