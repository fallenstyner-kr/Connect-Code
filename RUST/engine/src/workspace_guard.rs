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

/// 실제 위치 — 있으면 canonicalize, 없으면 `..` 를 접고 존재하는 가장 가까운 조상을
/// canonicalize 한 뒤 나머지를 붙인다. 조상까지만 풀면 새 폴더 아래의 절대 경로가
/// 접두사 표기 차이(`\\?\`) 때문에 "밖" 으로 판정된다.
fn real_path(p: &Path) -> PathBuf {
    if let Ok(found) = p.canonicalize() {
        return found;
    }
    let mut flat = PathBuf::new();
    for part in p.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                flat.pop();
            }
            other => flat.push(other.as_os_str()),
        }
    }
    let mut missing = Vec::new();
    let mut current = flat.as_path();
    loop {
        if let Ok(found) = current.canonicalize() {
            return missing.iter().rev().fold(found, |base, name| base.join(name));
        }
        match (current.parent(), current.file_name()) {
            (Some(parent), Some(name)) => {
                missing.push(name.to_os_string());
                current = parent;
            }
            _ => return flat,
        }
    }
}

/// R-13 (`BUG-033`): Windows 예약 장치 이름(`CON`, `PRN`, `AUX`, `NUL`, `COM1..9`, `LPT1..9`),
/// 끝 점/공백, 금지 문자를 모든 파일 쓰기 경로에서 차단한다.
pub fn validate_safe_write_path(path: &str) -> Result<(), String> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Err("target path is empty".to_string());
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