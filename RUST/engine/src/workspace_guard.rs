//! Workspace path containment — 원본 `workspacePathContainment` 핵심.
//!
//! 경로가 작업공간 안에 있는지 판정. `..` 탈출 방지, 절대/상대 경로 처리.

use std::path::{Component, Path, PathBuf};

/// `path` 가 `workspace` 안에 있는지 판정.
/// - 상대 경로: 작업공간 기준 절대 경로로 해석 후 포함 관계.
/// - 절대 경로: 직접 포함 관계.
/// - `..` · 링크: 실제 위치로 풀어 비교한다. 아직 없는 경로도 같은 규칙이다.
pub fn is_within_workspace(workspace: &Path, path: &Path) -> bool {
    let target = if path.is_absolute() {
        path.to_path_buf()
    } else {
        // 상대 경로: 작업공간 기준.
        workspace.join(path)
    };
    real_path(&target).starts_with(real_path(workspace))
}

/// 외부 모듈(민감 경로 정규화 등)용 공개 래퍼.
pub fn canonical_or_real(p: &Path) -> PathBuf {
    real_path(p)
}

/// 실제 위치 — SEC-H09: 심볼릭 링크를 정규화하기 전에 `..` 를 어휘적으로 접으면
/// `ws/symlink/../escape` 가 `ws/escape` 로 오판될 수 있으므로, 루트부터 컴포넌트 단위로
/// 존재하는 접두사를 매번 canonicalize 하면서 `..` 를 처리한다.
fn real_path(p: &Path) -> PathBuf {
    real_path_hops(p, 0)
}

/// Q-04: 링크를 따라가는 횟수의 상한 — 순환 링크(`a -> a`)가 끝없이 되풀이되지 않게 한다.
const MAX_LINK_HOPS: usize = 16;

/// 끊어진(가리키는 곳이 아직 없는) 심볼릭 링크라면 그 대상 경로. `canonicalize` 는 이런 링크를 풀지 못해,
/// 작업 폴더 안의 링크가 바깥의 아직 없는 경로를 가리켜도 "안" 으로 판정됐다(쓰면 링크를 따라 밖에 파일이 생긴다).
fn dangling_link_target(p: &Path) -> Option<PathBuf> {
    let meta = std::fs::symlink_metadata(p).ok()?;
    if !meta.file_type().is_symlink() {
        return None;
    }
    let target = std::fs::read_link(p).ok()?;
    Some(if target.is_absolute() { target } else { p.parent()?.join(target) })
}

fn real_path_hops(p: &Path, hops: usize) -> PathBuf {
    if let Ok(found) = p.canonicalize() {
        return found;
    }
    let mut cur = PathBuf::new();
    for part in p.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                if let Ok(c) = cur.canonicalize() {
                    cur = c;
                }
                cur.pop();
            }
            other => {
                cur.push(other.as_os_str());
                if let Ok(c) = cur.canonicalize() {
                    cur = c;
                } else if hops < MAX_LINK_HOPS {
                    if let Some(target) = dangling_link_target(&cur) {
                        cur = real_path_hops(&target, hops + 1);
                    }
                }
            }
        }
    }
    cur
}

/// R-13 (`BUG-033`): Windows 예약 장치 이름(`CON`, `PRN`, `AUX`, `NUL`, `COM1..9`, `LPT1..9`),
/// 끝 점/공백, 금지 문자를 모든 파일 쓰기 경로에서 차단한다.
pub fn validate_safe_write_path(path: &str) -> Result<(), String> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Err("target path is empty".to_string());
    }
    // 셸이 아니라서 `~` 는 풀리지 않는다 — 그대로 쓰면 작업 폴더에 `~` 라는 폴더가 생긴다(BUG-112).
    // `$HOME` · `$env:이름` · `%이름%` 도 같다.
    let head = trimmed.split(['/', '\\']).next().unwrap_or("");
    let variable = |name: &str| !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '(' | ')'));
    let lower = head.to_ascii_lowercase();
    if matches!(lower.as_str(), "~" | "$home" | "${home}")
        || lower.strip_prefix("$env:").is_some_and(variable)
        || lower.strip_prefix('%').and_then(|rest| rest.strip_suffix('%')).is_some_and(variable)
    {
        return Err(format!("`{head}` is not expanded here, so nothing was written: {trimmed}. Give a path inside the workspace, or the full path of the folder."));
    }
    for (idx, seg) in trimmed.split(['/', '\\']).enumerate() {
        if seg.is_empty() || seg == "." || seg == ".." {
            continue;
        }
        // Windows 드라이브 접두사 (`C:`) 는 첫 세그먼트에서만 허용.
        if idx == 0
            && seg.len() == 2
            && seg.as_bytes()[0].is_ascii_alphabetic()
            && seg.as_bytes()[1] == b':'
        {
            continue;
        }
        if seg.contains(':') {
            return Err(format!("invalid path segment containing ':': {seg}"));
        }
        if seg
            .chars()
            .any(|c| c < '\x20' || matches!(c, '<' | '>' | '"' | '|' | '?' | '*'))
        {
            return Err(format!("invalid character in file name: {seg}"));
        }
        // 원본 path 자체의 끝 공백도 잡기 위해 seg가 아닌 원문 세그먼트 기준으로도 검사.
        if seg.ends_with('.') || seg.ends_with(' ') {
            return Err(format!(
                "file or directory name must not end with '.' or space: {seg}"
            ));
        }
        let stem = seg.split('.').next().unwrap_or(seg).to_ascii_uppercase();
        if matches!(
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
        ) {
            return Err(format!("Windows reserved device name cannot be used: {seg}"));
        }
    }
    // path 끝(trim 전 원문)이 공백이나 '.' 로 끝나는 경우도 차단.
    if let Some(last_raw) = path.split(['/', '\\']).last() {
        if !last_raw.is_empty()
            && last_raw != "."
            && last_raw != ".."
            && (last_raw.ends_with(' ') || last_raw.ends_with('.'))
        {
            return Err(format!(
                "file or directory name must not end with '.' or space: '{last_raw}'"
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Q-04 — 끊어진 심볼릭 링크는 가리키는 곳으로 판정한다(링크를 만들 권한이 없으면 건너뛴다).
    #[test]
    fn q04_dangling_symlinks_are_judged_by_their_target() {
        let base = std::env::temp_dir().join(format!("connect-ws-q04-{}", uuid::Uuid::new_v4()));
        let ws = base.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let mk = |target: &Path, link: &Path| {
            #[cfg(windows)]
            let ok = std::os::windows::fs::symlink_file(target, link).is_ok();
            #[cfg(not(windows))]
            let ok = std::os::unix::fs::symlink(target, link).is_ok();
            ok
        };
        let out_link = ws.join("out.txt");
        let in_link = ws.join("in.txt");
        let loop_link = ws.join("loop.txt");
        let ok1 = mk(&base.join("outside-not-yet.txt"), &out_link);
        let ok2 = mk(&ws.join("inside-not-yet.txt"), &in_link);
        let ok3 = mk(&loop_link, &loop_link);
        if ok1 {
            assert!(!is_within_workspace(&ws, &out_link), "a dangling link to an outside path is outside");
        }
        if ok2 {
            assert!(is_within_workspace(&ws, &in_link), "a dangling link to an inside path stays inside");
        }
        if ok3 {
            let _ = is_within_workspace(&ws, &loop_link); // 순환 링크도 끝난다.
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn missing_paths_are_judged_by_where_they_would_be() {
        let dir = std::env::temp_dir().join(format!("connect-ws-missing-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(is_within_workspace(&dir, &dir.join("new").join("deeper").join("a.txt")));
        assert!(is_within_workspace(&dir, Path::new("new/deeper/a.txt")));
        assert!(!is_within_workspace(&dir, &dir.join("new").join("..").join("..").join("a.txt")));
        assert!(!is_within_workspace(&dir, Path::new("new/../../a.txt")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn relative_path_inside_workspace() {
        let dir = std::env::temp_dir().join(format!("connect-ws-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        assert!(is_within_workspace(&dir, Path::new("src/main.rs")));
        assert!(is_within_workspace(&dir, Path::new("a/b/c.txt")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dotdot_escape_detected() {
        let dir = std::env::temp_dir().join(format!("connect-ws2-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        assert!(!is_within_workspace(&dir, Path::new("../outside")));
        assert!(!is_within_workspace(&dir, Path::new("src/../../outside")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn absolute_path_inside_workspace() {
        let dir = std::env::temp_dir().join(format!("connect-ws3-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let abs = dir.join("file.txt");
        assert!(is_within_workspace(&dir, &abs));
        let outside = std::env::temp_dir().join("outside.txt");
        assert!(!is_within_workspace(&dir, &outside));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn same_directory() {
        let dir = std::env::temp_dir().join(format!("connect-ws4-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        assert!(is_within_workspace(&dir, Path::new(".")));
        let _ = std::fs::remove_dir_all(&dir);
    }
}