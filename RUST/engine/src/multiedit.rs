//! 멀티-편집 오케스트레이터 — 원본 `src/engine/runtime` 의 `MultiEditOrchestrator` 핵심.
//!
//! `/ultrawork`: 여러 작업을 병렬 sub-agent(스레드)에 나눠 실행하고 결과를 합친다.
//! `WorktreeManager` 는 작업별 임시 디렉터리(워크트리)를 만든다.

use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;

/// 작업 결과 — `id` + 성공 + 출력.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct TaskResult {
    pub id: String,
    pub ok: bool,
    pub output: String,
}

/// `rev` 가 가리키는 커밋 — git 저장소가 아니거나 없으면 `None`.
pub(crate) fn rev_parse(dir: &Path, rev: &str) -> Option<String> {
    let spec = format!("{rev}^{{commit}}");
    let out = crate::safe_git::output_within(
        crate::safe_git::SafeGit::new(dir).command().args(["rev-parse", "--verify", "--quiet", spec.as_str()]),
        crate::safe_git::GIT_QUICK_TIMEOUT,
    )
    .ok()?;
    let id = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !id.is_empty()).then_some(id)
}

/// 커밋·병합에 붙이는 `-c` 인자 — 원본 `commitWorktreeChanges` 처럼 인라인 identity · gpgsign 덮어쓰기로
/// 전역 git 설정에 기대지 않는다. 사용자의 이름 · 이메일이 있으면 그대로 쓰고(작성자 보존), 없는 것만 채운다.
pub(crate) fn commit_config_args(dir: &Path) -> Vec<String> {
    let git = crate::safe_git::SafeGit::new(dir);
    let configured = |key: &str| {
        crate::safe_git::output_within(git.command().args(["config", "--get", key]), crate::safe_git::GIT_QUICK_TIMEOUT)
            .map(|o| o.status.success() && !String::from_utf8_lossy(&o.stdout).trim().is_empty())
            .unwrap_or(false)
    };
    let mut args: Vec<String> = vec!["-c".into(), "commit.gpgsign=false".into()];
    if !configured("user.name") {
        args.extend(["-c".into(), "user.name=Connect Code".into()]);
    }
    if !configured("user.email") {
        args.extend(["-c".into(), "user.email=connect-code@localhost".into()]);
    }
    args
}

/// 워크트리 관리자 — 작업별 임시 디렉터리.
pub struct WorktreeManager {
    workspace: std::path::PathBuf,
    root: std::path::PathBuf,
}

impl WorktreeManager {
    pub fn new(root: &Path) -> Self {
        // 워크트리는 사용자 폴더 안에 있다 — 거기서 도는 하위 에이전트가 원래 프로젝트를 찾도록 적어 둔다.
        crate::storage::record_workspace_root(root);
        WorktreeManager {
            workspace: root.to_path_buf(),
            root: crate::storage::root(&root).join("worktrees"),
        }
    }

    /// 작업 `id` 용 워크트리 디렉터리 생성.
    pub fn create(&self, id: &str) -> std::path::PathBuf {
        let dir = self.root.join(id);
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    /// git 격리 워크트리 생성 + 사용된 브랜치명 반환. `base` 는 시작점(없으면 HEAD). 실패하면 평범한 빈 폴더와 사유.
    pub fn create_git_checked(&self, id: &str, base: Option<&str>) -> (std::path::PathBuf, Result<String, String>) {
        let _ = std::fs::create_dir_all(&self.root);
        let dir = self.root.join(id);
        let branch = format!("connect-medit/{id}");
        let path = dir.to_string_lossy().to_string();
        // plan/11 N-4: 제한 시간 안에 못 끝나면 아래의 "평범한 폴더" 폴백으로 간다.
        let why = match crate::safe_git::output_within(
            crate::safe_git::SafeGit::new(&self.workspace)
                .command()
                .args(["worktree", "add", "-b", branch.as_str(), path.as_str()])
                .args(base),
            crate::safe_git::GIT_HEAVY_TIMEOUT,
        ) {
            Ok(out) if out.status.success() => return (dir, Ok(branch)),
            Ok(out) => String::from_utf8_lossy(&out.stderr).trim().chars().take(300).collect(),
            Err(e) => e.to_string(),
        };
        let _ = std::fs::create_dir_all(&dir);
        (dir, Err(why))
    }

    /// 워크트리 내부의 변경을 `git add -A` + `git commit` 으로 브랜치에 기록하고 변경 파일 목록을 반환한다.
    ///
    /// RC5-3(실행 QA 5차): 예전엔 `git commit` 결과를 버려(`let _ =`), 커밋이 실패해도(예: git 사용자
    /// 정보 없음) 변경 목록을 돌려줬고 호출자는 곧바로 워크트리를 강제 삭제했다 — 하위 에이전트의 작업이
    /// 사라진 채 "completed" 로 보고됐다. 이제 기록하지 못하면 `Err`(사유)를 돌려준다.
    pub fn commit_worktree(wt: &Path, message: &str) -> Result<Vec<String>, String> {
        let git = crate::safe_git::SafeGit::new(wt);
        let status = crate::safe_git::output_within(
            // `-z -uall`: 새 폴더도 파일 단위로, 한글 경로도 따옴표·이스케이프 없이 받는다(병합 충돌 판정에 쓴다).
            git.command().args(["status", "--porcelain", "-z", "-uall"]),
            crate::safe_git::GIT_HEAVY_TIMEOUT,
        );
        let st = status.map_err(|e| format!("git status failed: {e}"))?;
        if !st.status.success() {
            return Err(format!(
                "git status failed: {}",
                String::from_utf8_lossy(&st.stderr).trim()
            ));
        }
        let raw = String::from_utf8_lossy(&st.stdout);
        let mut files: Vec<String> = Vec::new();
        let mut entries = raw.split('\0');
        while let Some(entry) = entries.next() {
            let Some(path) = entry.get(3..).filter(|p| !p.is_empty()) else { continue };
            files.push(path.to_string());
            // 이름 바꾸기·복사는 원래 경로가 다음 항목으로 온다.
            if entry[..2].contains(['R', 'C']) {
                files.extend(entries.next().map(str::to_string));
            }
        }
        if files.is_empty() {
            return Ok(Vec::new());
        }
        let commit_cfg = commit_config_args(wt);
        let run = |args: &[&str]| -> Result<(), String> {
            let mut cmd = git.command();
            if args[0] == "commit" {
                cmd.args(&commit_cfg);
            }
            let out = crate::safe_git::output_within(cmd.args(args), crate::safe_git::GIT_HEAVY_TIMEOUT)
                .map_err(|e| format!("git {} failed: {e}", args[0]))?;
            if out.status.success() {
                return Ok(());
            }
            let detail = [out.stderr.as_slice(), out.stdout.as_slice()]
                .iter()
                .map(|b| String::from_utf8_lossy(b).trim().to_string())
                .find(|s| !s.is_empty())
                .unwrap_or_default();
            Err(format!("git {} failed: {detail}", args[0]))
        };
        run(&["add", "-A"])?;
        run(&["commit", "-m", message])?;
        Ok(files)
    }

    /// git 격리 워크트리 생성 — 원본 `WorktreeManager` 의 git 격리.
    /// git 저장소이면 `git worktree add` 로 격리 브랜치를 만들고,
    /// 실패(비 git 저장소 등) 하면 평범한 디렉터리로 폴백한다.
    pub fn create_git(&self, id: &str) -> std::path::PathBuf {
        self.create_git_checked(id, None).0
    }

    /// 단일 워크트리 정리 (`git worktree remove --force` + 디렉터리 제거, `QA14-10`).
    pub fn remove(&self, id: &str) {
        let dir = self.root.join(id);
        let path_str = dir.to_string_lossy().to_string();
        let git = crate::safe_git::SafeGit::new(&self.workspace);
        let _ = crate::safe_git::output_within(
            git.command().args(["worktree", "remove", "--force", path_str.as_str()]),
            crate::safe_git::GIT_HEAVY_TIMEOUT,
        );
        if dir.exists() {
            let _ = std::fs::remove_dir_all(&dir);
        }
        let _ = crate::safe_git::output_within(
            git.command().args(["worktree", "prune"]),
            crate::safe_git::GIT_QUICK_TIMEOUT,
        );
    }

    /// 모든 워크트리 삭제.
    pub fn cleanup(&self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }

    pub fn root(&self) -> &Path {
        &self.root
    }
}

/// 멀티-편집 오케스트레이터 — 작업을 병렬 실행하고 합친다.
pub struct MultiEditOrchestrator {
    pub worktrees: WorktreeManager,
}

impl MultiEditOrchestrator {
    pub fn new(workspace: &Path) -> Self {
        MultiEditOrchestrator {
            worktrees: WorktreeManager::new(workspace),
        }
    }

    /// `tasks` 를 병렬(스레드)로 실행한다.
    /// `run_task(task_id, worktree_dir) -> (ok, output)`.
    /// 결과를 `id` 순으로 합쳐 반환한다.
    pub fn execute<F>(&self, tasks: Vec<String>, run_task: F) -> Vec<TaskResult>
    where
        F: Fn(&str, &Path) -> (bool, String) + Send + Sync + 'static,
    {
        // B-5: `Fn + Sync` 이면 Arc 만으로 공유된다. 종전의 `Mutex` 는 작업을 한 번에 하나씩만 돌게 했다.
        let closure = Arc::new(run_task);
        let handles: Vec<_> = tasks
            .iter()
            .enumerate()
            .map(|(i, _title)| {
                let id = format!("t{}", i + 1);
                let wt = self.worktrees.create(&id);
                let c = Arc::clone(&closure);
                std::thread::spawn(move || {
                    let (ok, output) = c(&id, &wt);
                    TaskResult { id, ok, output }
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().unwrap_or(TaskResult {
                id: "?".into(),
                ok: false,
                output: "thread panicked".into(),
            }))
            .collect()
    }

    /// 결과 요약 JSON.
    pub fn summarize(results: &[TaskResult]) -> Value {
        json!({
            "total": results.len(),
            "ok": results.iter().filter(|r| r.ok).count(),
            "failed": results.iter().filter(|r| !r.ok).count(),
            "results": results,
        })
    }
}

/// 서브에이전트 리포트 — 원본 `SubAgentReport`.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SubAgentReport {
    pub status: String,
    pub summary: String,
    #[serde(default)]
    pub files_changed: Vec<String>,
    #[serde(default)]
    pub acceptance_results: Vec<AcceptanceResult>,
    #[serde(default)]
    pub self_check: String,
    #[serde(default)]
    pub diagnostics: String,
}

/// 수용 기준 결과.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AcceptanceResult {
    pub criterion: String,
    pub passed: bool,
    #[serde(default)]
    pub detail: String,
}

/// 단일 sub-agent 실행 결과 — 원본 `SubagentRunner.run` 의 반환.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SubagentResult {
    pub agent: String,
    pub task_id: String,
    /// `completed` · `failed`.
    pub status: String,
    pub worktree_path: String,
    pub message: String,
    pub error: Option<String>,
    /// 리뷰 라운드 수.
    #[serde(default)]
    pub rounds: u32,
    /// 서브에이전트 리포트.
    #[serde(default)]
    pub report: Option<SubAgentReport>,
}

/// 단일 sub-agent 러너 — 원본 `SubagentRunner` 핵심.
///
/// `MultiEditOrchestrator`(병렬)와 달리 단일 작업을 한 worktree에서 실행한다.
/// `run_fn(worktree) -> (ok, output)` 은 실제 워커 실행 seam — 에이전트 루프가
/// 프로바이더 backed 클로저를 준다(여기서는 objective 전달).
pub struct SubagentRunner {
    worktrees: WorktreeManager,
}

impl SubagentRunner {
    pub fn new(workspace: &Path) -> Self {
        SubagentRunner {
            worktrees: WorktreeManager::new(workspace),
        }
    }

    /// 단일 작업 실행 — worktree 생성, `run_fn` 호출, 결과.
    pub fn run<F>(&self, agent: &str, task_id: &str, run_fn: F) -> SubagentResult
    where
        F: FnOnce(&Path) -> (bool, String),
    {
        let wt = self.worktrees.create(task_id);
        let (ok, output) = run_fn(&wt);
        SubagentResult {
            agent: agent.to_string(),
            task_id: task_id.to_string(),
            status: if ok { "completed" } else { "failed" }.to_string(),
            worktree_path: wt.to_string_lossy().into_owned(),
            message: output.clone(),
            error: if ok { None } else { Some(output) },
            rounds: 1,
            report: None,
        }
    }

    /// 서브에이전트 리포트 읽기 — 원본 `readSubAgentReport`.
    /// worktree 의 `.connect-code/report.json` 을 읽어 리포트 반환 — 하위 에이전트가 자기 워크트리 안에 쓰는
    /// 일회성 결과 파일이라 설정 파일이 아니다(워크트리 자체가 사용자 폴더에 있다).
    /// 파일이 없거나 파싱 실패하면 `None`.
    pub fn read_report(&self, task_id: &str) -> Option<SubAgentReport> {
        let wt = self.worktrees.create(task_id);
        let path = crate::storage::legacy_root(&wt).join("report.json");
        if !path.exists() {
            return None;
        }
        let raw = std::fs::read_to_string(&path).ok()?;
        serde_json::from_str(&raw).ok()
    }

    /// 리포트 수용 판정 — 원본 `reportAcceptable`.
    /// 리포트가 없으면 수용(리포트 없이 완료).
    /// status 가 failed/incomplete 이면 불수용.
    /// acceptance_results 중 passed=false 가 있으면 불수용.
    pub fn report_acceptable(report: Option<&SubAgentReport>) -> bool {
        match report {
            None => true,
            Some(r) => {
                if r.status == "failed" || r.status == "incomplete" {
                    return false;
                }
                r.acceptance_results.iter().all(|a| a.passed)
            }
        }
    }

    /// 서브에이전트 리포트 지침 — 원본 `subAgentReportInstruction`.
    /// objective 에 덧붙여 서브에이전트가 리포트를 쓰도록 지시.
    pub fn report_instruction() -> String {
        "When you finish, write a JSON report to `.connect-code/report.json` with shape: { \"status\": \"completed|incomplete|failed\", \"summary\": \"...\", \"filesChanged\": [...], \"acceptanceResults\": [{ \"criterion\": \"...\", \"passed\": true }] }".to_string()
    }

    /// `delegate_task` 의 objective 문자열 — 원본 `buildDelegateObjective`.
    pub fn build_objective(
        title: &str,
        prompt: &str,
        depends_on: &[String],
        acceptance: &[String],
        verify_command: &str,
    ) -> String {
        let mut s = format!("[{title}]\n{prompt}");
        if !depends_on.is_empty() {
            s.push_str(&format!("\n\nDepends on: {}", depends_on.join(", ")));
        }
        if !acceptance.is_empty() {
            s.push_str(&format!("\n\nAcceptance:\n- {}", acceptance.join("\n- ")));
        }
        if !verify_command.is_empty() {
            s.push_str(&format!("\n\nVerify: {verify_command}"));
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worktree_create_and_cleanup() {
        let dir = std::env::temp_dir().join(format!("connect-wt-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let wm = WorktreeManager::new(&dir);
        let wt = wm.create("t1");
        assert!(wt.exists());
        wm.cleanup();
        assert!(!wm.root().exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn worktree_git_fallback_to_dir() {
        // 비 git 디렉터리 — git worktree add 실패 → 디렉터리 폴백.
        let dir = std::env::temp_dir().join(format!("connect-wtgit-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let wm = WorktreeManager::new(&dir);
        let wt = wm.create_git("t1");
        assert!(wt.exists());
        wm.cleanup();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn execute_runs_tasks() {
        let dir = std::env::temp_dir().join(format!("connect-me-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let orch = MultiEditOrchestrator::new(&dir);
        let results = orch.execute(vec!["a".into(), "b".into(), "c".into()], |id, _wt| {
            (true, format!("done {id}"))
        });
        assert_eq!(results.len(), 3);
        assert!(results.iter().all(|r| r.ok));
        let summary = MultiEditOrchestrator::summarize(&results);
        assert_eq!(summary["ok"], 3);
        orch.worktrees.cleanup();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn execute_reports_failure() {
        let dir = std::env::temp_dir().join(format!("connect-me2-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let orch = MultiEditOrchestrator::new(&dir);
        let results = orch.execute(vec!["a".into(), "b".into()], |id, _wt| {
            // id는 t1/t2 — t2 를 실패로.
            (id != "t2", "msg".into())
        });
        let summary = MultiEditOrchestrator::summarize(&results);
        assert_eq!(summary["ok"], 1);
        assert_eq!(summary["failed"], 1);
        orch.worktrees.cleanup();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn subagent_run_completed() {
        let dir = std::env::temp_dir().join(format!("connect-sa-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let runner = SubagentRunner::new(&dir);
        let r = runner.run("sisyphus", "task-1", |wt| {
            assert!(wt.exists());
            (true, "done".into())
        });
        assert_eq!(r.agent, "sisyphus");
        assert_eq!(r.task_id, "task-1");
        assert_eq!(r.status, "completed");
        assert_eq!(r.message, "done");
        assert!(r.error.is_none());
        assert!(Path::new(&r.worktree_path).exists());
        runner.worktrees.cleanup();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn subagent_run_failed() {
        let dir = std::env::temp_dir().join(format!("connect-sa2-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let runner = SubagentRunner::new(&dir);
        let r = runner.run("oracle", "task-2", |_wt| (false, "boom".into()));
        assert_eq!(r.status, "failed");
        assert_eq!(r.error.as_deref(), Some("boom"));
        runner.worktrees.cleanup();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn build_objective_includes_all() {
        let o = SubagentRunner::build_objective(
            "Fix bug",
            "Do the thing",
            &["t1".into(), "t2".into()],
            &["tests pass".into()],
            "cargo test",
        );
        assert!(o.contains("[Fix bug]"));
        assert!(o.contains("Do the thing"));
        assert!(o.contains("Depends on: t1, t2"));
        assert!(o.contains("Acceptance:\n- tests pass"));
        assert!(o.contains("Verify: cargo test"));
    }

    #[test]
    fn build_objective_minimal() {
        let o = SubagentRunner::build_objective("T", "P", &[], &[], "");
        assert_eq!(o, "[T]\nP");
    }

    #[test]
    fn subagent_report_read_and_acceptable() {
        let dir = std::env::temp_dir().join(format!("connect-sa3-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let runner = SubagentRunner::new(&dir);
        // No report → acceptable.
        assert!(SubagentRunner::report_acceptable(None));
        // Write a report.
        let wt = runner.worktrees.create("task-3");
        let report_dir = crate::storage::legacy_root(&wt);
        let _ = std::fs::create_dir_all(&report_dir);
        let report = SubAgentReport {
            status: "completed".into(),
            summary: "done".into(),
            files_changed: vec!["src/a.rs".into()],
            acceptance_results: vec![
                AcceptanceResult { criterion: "tests pass".into(), passed: true, detail: "".into() },
            ],
            self_check: "".into(),
            diagnostics: "".into(),
        };
        let raw = serde_json::to_string(&report).unwrap();
        std::fs::write(report_dir.join("report.json"), raw).unwrap();
        // Read back.
        let loaded = runner.read_report("task-3").unwrap();
        assert_eq!(loaded.status, "completed");
        assert!(SubagentRunner::report_acceptable(Some(&loaded)));
        // Failed status → not acceptable.
        let bad = SubAgentReport { status: "failed".into(), ..loaded.clone() };
        assert!(!SubagentRunner::report_acceptable(Some(&bad)));
        // Failed acceptance → not acceptable.
        let bad2 = SubAgentReport {
            acceptance_results: vec![AcceptanceResult { passed: false, ..bad.acceptance_results[0].clone() }],
            ..loaded.clone()
        };
        assert!(!SubagentRunner::report_acceptable(Some(&bad2)));
        runner.worktrees.cleanup();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn report_instruction_contains_shape() {
        let instr = SubagentRunner::report_instruction();
        assert!(instr.contains("report.json"));
        assert!(instr.contains("completed"));
    }
}
