//! Workspace path containment — 원본 `workspacePathContainment` 핵심.
//!
//! 경로가 작업공간 안에 있는지 판정. `..` 탈출 방지, 절대/상대 경로 처리.

use std::path::{Path, PathBuf};

/// `path` 가 `workspace` 안에 있는지 판정.
/// - 상대 경로: 작업공간 기준 절대 경로로 해석 후 포함 관계.
/// - 절대 경로: 직접 포함 관계.
/// - `..` 탈출: canonicalize 로 처리(파일 존재하지 않아도 디렉터리만 canonicalize).
pub fn is_within_workspace(workspace: &Path, path: &Path) -> bool {
    let ws = canonicalize_dir(workspace);
    let target = if path.is_absolute() {
        canonicalize_dir(path)
    } else {
        // 상대 경로: 작업공간 기준.
        canonicalize_dir(&ws.join(path))
    };
    target.starts_with(&ws)
}

/// 디렉터리 canonicalize — 파일이 없어도 디렉터리만 canonicalize.
/// 파일 경로라면 부모 디렉터리 canonicalize + 파일명 재부착.
fn canonicalize_dir(p: &Path) -> PathBuf {
    if p.is_dir() {
        return p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    }
    // 파일: 부모 디렉터리 canonicalize.
    if let Some(parent) = p.parent() {
        if parent.is_dir() {
            let canon_parent = parent.canonicalize().unwrap_or_else(|_| parent.to_path_buf());
            let file_name = p.file_name().unwrap_or_default();
            return canon_parent.join(file_name);
        }
    }
    p.to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;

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