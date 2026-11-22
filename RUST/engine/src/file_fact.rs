//! 파일 사실 추적 · 재개 계획 검사 — 원본 `src/engine/contextStore/` 의 `FileFactTracking`/`ResumePlanCheck` 핵심.
//!
//! - `FileFactTracker` — 파일별 **사실**(지문·크기·수정 시각)을 추적하고,
//!   읽은 뒤 **변경**됐는지 판정(원본 `FileFactTracking`). `tools.rs::WriteFreshnessMemory` 와
//!   같은 지문 규칙(`file_fingerprint`)을 재사용한다.
//! - `ResumePlanCheck` — 재개 시 **계획 상태**를 검사한다(원본 `ResumePlanCheck`):
//!   완료 단계 · 진행 중 단계 · 대기 단계 를 구분하고, 재개 지점(진행 중/대기) 을 준다.

use serde_json::Value;
use std::path::Path;

/// 한 파일의 사실 — 원본 `FileFactTracking`.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct FileFact {
    pub path: String,
    /// 지문 — `tools.rs::file_fingerprint`(mtime+size 해시).
    #[serde(default)]
    pub fingerprint: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub mtime: u64,
}

/// 파일 사실 추적기 — 원본 `FileFactTracking`.
#[derive(Debug, Clone, Default)]
pub struct FileFactTracker {
    facts: Vec<FileFact>,
}

impl FileFactTracker {
    pub fn new() -> Self {
        FileFactTracker { facts: Vec::new() }
    }

    /// 파일의 사실을 기록(같은 path 는 덮어쓴다).
    pub fn record(&mut self, cwd: &Path, path: &str) {
        let full = cwd.join(path);
        let meta = std::fs::metadata(&full);
        let (size, mtime) = meta
            .as_ref()
            .map(|m| {
                (
                    m.len(),
                    m.modified()
                        .ok()
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|d| d.as_secs())
                        .unwrap_or(0),
                )
            })
            .unwrap_or((0, 0));
        let fingerprint = crate::tools::file_fingerprint(cwd, path).unwrap_or_default();
        if let Some(f) = self.facts.iter_mut().find(|f| f.path == path) {
            *f = FileFact {
                path: path.to_string(),
                fingerprint,
                size,
                mtime,
            };
        } else {
            self.facts.push(FileFact {
                path: path.to_string(),
                fingerprint,
                size,
                mtime,
            });
        }
    }

    /// 기록한 사실과 현재 파일이 **변경**됐는지.
    /// - `None`(기록 없음) — `false`(변경 아님).
    /// - 지문 다름 — `true`(변경).
    pub fn is_changed(&self, cwd: &Path, path: &str) -> bool {
        let Some(f) = self.facts.iter().find(|f| f.path == path) else {
            return false;
        };
        let current = crate::tools::file_fingerprint(cwd, path).unwrap_or_default();
        f.fingerprint != current
    }

    pub fn get(&self, path: &str) -> Option<&FileFact> {
        self.facts.iter().find(|f| f.path == path)
    }

    pub fn all(&self) -> &[FileFact] {
        &self.facts
    }
}

/// 재개 계획 검사 — 원본 `ResumePlanCheck`.
/// 계획(단계 목록)을 검사해 재개 지점을 준다.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ResumePlan {
    /// 완료 단계 수.
    pub completed: usize,
    /// 진행 중 단계(재개 지점) — `None` 이면 없음.
    pub in_progress: Option<String>,
    /// 대기 단계 수.
    pub pending: usize,
}

impl ResumePlan {
    /// 재개 지점 — 진행 중 단계가 있으면 그 단계, 없으면 첫 대기 단계.
    pub fn resume_point(&self) -> Option<String> {
        self.in_progress.clone()
    }

    /// 계획이 모두 완료됐는지.
    pub fn is_done(&self) -> bool {
        self.in_progress.is_none() && self.pending == 0
    }
}

/// 계획 JSON 을 검사 — 원본 `ResumePlanCheck.check`.
///
/// `plan` 은 `{ "phases": [ { "id", "status" }, ... ] }` 형식.
/// `status` 는 `completed` · `in_progress` · `pending`(그 외는 `pending` 로).
pub fn check_resume_plan(plan: &Value) -> ResumePlan {
    let mut completed = 0;
    let mut in_progress: Option<String> = None;
    let mut pending = 0;
    if let Some(phases) = plan["phases"].as_array() {
        for p in phases {
            match p["status"].as_str().unwrap_or("pending") {
                "completed" => completed += 1,
                "in_progress" => {
                    if in_progress.is_none() {
                        in_progress = p["id"].as_str().map(|s| s.to_string());
                    }
                }
                _ => pending += 1,
            }
        }
    }
    ResumePlan {
        completed,
        in_progress,
        pending,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn file_fact_tracks_changes() {
        let dir = std::env::temp_dir().join(format!("connect-ff-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let path = "a.txt";
        let full = dir.join(path);
        std::fs::write(&full, "v1").unwrap();
        let mut t = FileFactTracker::new();
        t.record(&dir, path);
        // 변경 전 — false.
        assert!(!t.is_changed(&dir, path));
        // 내용 변경 — true.
        std::fs::write(&full, "v2-longer-content").unwrap();
        assert!(t.is_changed(&dir, path));
        // 미기록 파일 — false.
        assert!(!t.is_changed(&dir, "nope.txt"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resume_plan_check_states() {
        let plan = json!({
            "phases": [
                { "id": "a", "status": "completed" },
                { "id": "b", "status": "in_progress" },
                { "id": "c", "status": "pending" },
                { "id": "d", "status": "pending" }
            ]
        });
        let r = check_resume_plan(&plan);
        assert_eq!(r.completed, 1);
        assert_eq!(r.in_progress, Some("b".into()));
        assert_eq!(r.pending, 2);
        assert_eq!(r.resume_point(), Some("b".into()));
        assert!(!r.is_done());
        // 모두 완료 — done.
        let done = json!({ "phases": [ { "id": "a", "status": "completed" } ] });
        assert!(check_resume_plan(&done).is_done());
        // 빈 계획 — done(할 일 없음).
        assert!(check_resume_plan(&json!({})).is_done());
    }
}
