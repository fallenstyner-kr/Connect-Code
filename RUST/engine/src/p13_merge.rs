//! apply_agent_merge — 안전 게이트 + 병합 계획 + 실제 git 프로세스 실행.
//!
//! - **MergePlan** — 병합할 브랜치 목록 + 파일 오버랩(충돌) 감지.
//! - **check_clean_tree** — 작업 트리 깨끗한지(변경 파일 수).
//! - **detect_conflicts** — 브랜치 간 파일 오버랩.
//! - **build_merge_plan** — 병합 계획 생성(순서 + 파일 + 충돌).
//! - **execute_git_merge** — 실제 git merge 명령어 실행.
//!
//! `std::process::Command`로 실제 git 명령어 실행.
//! git 상태(변경 파일, 브랜치별 파일)는 호출자가 넘기고, 이 모듈은 판정+실행.

use serde_json::Value;
use std::path::Path;
use std::collections::HashMap;
use std::process::Command;

/// 브랜치 변경 파일 — 원본 agent task 의 변경 파일 목록.
#[derive(Debug, Clone, serde::Serialize)]
pub struct BranchChanges {
    pub branch: String,
    pub task_id: String,
    pub files: Vec<String>,
    /// 의존하는 task id — 원본 `MergeCoordinator().plan().mergeOrder`.
    #[serde(default)]
    pub depends_on: Vec<String>,
}

/// 병합 계획 — 원본 `apply_agent_merge` 의 계획.
#[derive(Debug, Clone, serde::Serialize)]
pub struct MergePlan {
    pub branches: Vec<String>,
    pub files: Vec<String>,
    pub conflicts: Vec<String>, // 오버랩 파일.
    pub safe: bool, // 충돌 0 + 클린 트리.
    /// 병합 순서 (task id) — 의존성 순서.
    #[serde(default)]
    pub merge_order: Vec<String>,
}

impl MergePlan {
    /// 계획 요약 — JSON.
    pub fn to_json(&self) -> Value {
        serde_json::json!({
            "branches": self.branches,
            "files": self.files,
            "conflicts": self.conflicts,
            "safe": self.safe,
            // 원본 MergePlan 은 mergeOrder 도 함께 지닌다.
            "merge_order": self.merge_order,
        })
    }
}

/// 작업 트리 상태 — git status 의 변경 파일.
#[derive(Debug, Clone)]
pub struct TreeStatus {
    /// 변경된 파일(추가·수정·삭제).
    pub modified_files: Vec<String>,
}

impl TreeStatus {
    pub fn is_clean(&self) -> bool {
        self.modified_files.is_empty()
    }
}

/// 브랜치 간 파일 오버랩(충돌) 감지 — 원본 `apply_agent_merge` 의 conflict-free 판정.
/// 두 브랜치가 같은 파일을 수정하면 충돌. 단 한쪽이 다른 쪽에 의존하면(이어서 한 작업) 겹치는 게 정상이라
/// 순서대로 병합하고 실제 충돌은 git 이 판정한다.
pub fn detect_conflicts(branches: &[BranchChanges]) -> Vec<String> {
    let mut file_owners: HashMap<&str, Vec<&BranchChanges>> = HashMap::new();
    for b in branches {
        for f in &b.files {
            file_owners.entry(f.as_str()).or_default().push(b);
        }
    }
    let mut conflicts: Vec<String> = file_owners
        .iter()
        .filter(|(_, owners)| {
            owners.iter().enumerate().any(|(i, a)| {
                owners[i + 1..]
                    .iter()
                    .any(|b| !builds_on(branches, a, &b.task_id) && !builds_on(branches, b, &a.task_id))
            })
        })
        .map(|(file, _)| file.to_string())
        .collect();
    conflicts.sort();
    conflicts
}

/// `task` 가 (직접·간접으로) `dependency` 에 의존하는가.
fn builds_on(branches: &[BranchChanges], task: &BranchChanges, dependency: &str) -> bool {
    let mut seen = std::collections::HashSet::new();
    let mut stack: Vec<&str> = task.depends_on.iter().map(String::as_str).collect();
    while let Some(id) = stack.pop() {
        if id == dependency {
            return true;
        }
        if seen.insert(id) {
            if let Some(b) = branches.iter().find(|b| b.task_id == id) {
                stack.extend(b.depends_on.iter().map(String::as_str));
            }
        }
    }
    false
}

/// 병합 전 브랜치 상태 — git 이 아는 사실로 판정한다(기록이 낡았거나 하위 에이전트가 직접 커밋했어도 맞다).
pub enum BranchState {
    /// 브랜치가 없다.
    Missing,
    /// 이미 HEAD 에 들어가 있다.
    Merged,
    /// 병합할 변경이 있다 — HEAD 와 갈라진 뒤 바꾼 파일(알 수 없으면 `None`).
    Open(Option<Vec<String>>),
}

pub fn branch_state(cwd: &Path, branch: &str) -> BranchState {
    if !ref_exists_in(Some(cwd), branch) {
        return BranchState::Missing;
    }
    let run = |args: &[&str]| crate::safe_git::output_within(git(Some(cwd)).args(args), GIT_TIMEOUT);
    if run(&["merge-base", "--is-ancestor", branch, "HEAD"]).is_ok_and(|o| o.status.success()) {
        return BranchState::Merged;
    }
    BranchState::Open(changed_files(cwd, &format!("HEAD...{branch}")))
}

/// `range`(`A...B` · `A..B`) 에서 바뀐 파일. git 이 답하지 못하면 `None`.
pub fn changed_files(cwd: &Path, range: &str) -> Option<Vec<String>> {
    let out = crate::safe_git::output_within(
        git(Some(cwd)).args(["diff", "--name-only", "--no-renames", "-z", range]),
        GIT_TIMEOUT,
    )
    .ok()
    .filter(|o| o.status.success())?;
    Some(String::from_utf8_lossy(&out.stdout).split('\0').filter(|p| !p.is_empty()).map(str::to_string).collect())
}

/// 병합이 끝난 브랜치를 지운다 — `-d` 는 HEAD 에 들어간 것만 지운다.
pub fn delete_merged_branch(cwd: &Path, branch: &str) {
    let _ = crate::safe_git::output_within(git(Some(cwd)).args(["branch", "-d", branch]), GIT_TIMEOUT);
}

/// 병합 계획 생성 — 원본 `apply_agent_merge`.
/// `tree` 클린 + 충돌 0 이면 `safe: true`.
pub fn build_merge_plan(tree: &TreeStatus, branches: &[BranchChanges]) -> MergePlan {
    let conflicts = detect_conflicts(branches);
    let merge_order = topological_task_order(branches);
    let branches_list: Vec<String> = merge_order
        .iter()
        .filter_map(|id| branches.iter().find(|b| &b.task_id == id).map(|b| b.branch.clone()))
        .collect();
    let mut files: Vec<String> = Vec::new();
    for b in branches {
        for f in &b.files {
            if !files.contains(f) {
                files.push(f.clone());
            }
        }
    }
    files.sort();
    let safe = !branches_list.is_empty() && tree.is_clean() && conflicts.is_empty();
    MergePlan {
        branches: branches_list,
        files,
        conflicts,
        safe,
        merge_order,
    }
}

/// 의존성 순서 — 원본 `MergeCoordinator.plan().mergeOrder`. 의존 대상이 먼저,
/// 그 외에는 입력 순서. 순환이 있으면 남은 것을 입력 순서로 끝까지 붙인다
/// (실행은 게이트에서 이미 거부된 뒤라 여기서는 멈추지 않는다).
fn topological_task_order(branches: &[BranchChanges]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut done: std::collections::HashSet<String> = std::collections::HashSet::new();
    // Q-01: 같은 `task_id` 가 둘 이상 들어와도 끝나도록 종료 조건은 슬라이스 길이가 아니라 고유 id 수다
    // (`done` 은 id 집합이라 길이를 기준으로 하면 `out.len()` 이 영영 못 닿아 무한 루프였다).
    let unique = branches.iter().map(|b| b.task_id.as_str()).collect::<std::collections::HashSet<_>>().len();
    while out.len() < unique {
        let mut progressed = false;
        for b in branches {
            if done.contains(&b.task_id) {
                continue;
            }
            let ready = b
                .depends_on
                .iter()
                .filter(|d| branches.iter().any(|b2| &b2.task_id == *d))
                .all(|d| done.contains(d));
            if ready {
                done.insert(b.task_id.clone());
                out.push(b.task_id.clone());
                progressed = true;
            }
        }
        if !progressed {
            // 순환 — 남은 것을 입력 순서로 다 붙인다.
            for b in branches {
                if !done.contains(&b.task_id) {
                    done.insert(b.task_id.clone());
                    out.push(b.task_id.clone());
                }
            }
        }
    }
    out
}

/// apply_agent_merge — 원본 규칙: 계획 → 게이트 → 순서대로 병합. 게이트가
/// 막으면 병합하지 않고 거절 사유를 돌려준다 (`skipped` · `blocked:true`).
pub fn apply_agent_merge(
    tree: &TreeStatus,
    branches: &[BranchChanges],
    task_ids: &[String],
    all: bool,
) -> Value {
    apply_agent_merge_in(None, tree, branches, task_ids, all)
}

/// 작업 폴더(`cwd`)를 명시한 `apply_agent_merge`.
pub fn apply_agent_merge_in(
    cwd: Option<&Path>,
    tree: &TreeStatus,
    branches: &[BranchChanges],
    task_ids: &[String],
    all: bool,
) -> Value {
    let selected: Vec<&BranchChanges> = if all {
        branches.iter().collect()
    } else {
        branches
            .iter()
            .filter(|b| task_ids.iter().any(|t| t == &b.task_id))
            .collect()
    };
    let owned: Vec<BranchChanges> = selected.into_iter().cloned().collect();
    let plan = build_merge_plan(tree, &owned);
    match approve_merge(&plan) {
        Err(reason) => serde_json::json!({
            "ok": false,
            "skipped": true,
            "blocked": true,
            "reason": reason,
            "plan": plan.to_json(),
        }),
        Ok(()) => {
            // 원본 applyAgentBranchMerges: 저장소 확인 → 브랜치별로 ref 검증 →
            // merge → 충돌 시 abort. 의존 순서(mergeOrder)대로 적용하므로
            // 의존 대상이 먼저 착지한다.
            let in_repo = match cwd {
                Some(dir) => is_git_repo_in(dir),
                None => is_git_repo(),
            };
            if !in_repo {
                // B-5: 병합이 하나도 일어나지 않았는데 성공(true)으로 보고하면 모델이 "합쳤다"고 믿는다.
                return serde_json::json!({
                    "ok": false,
                    "merged": [],
                    "failed": plan.branches,
                    "skipped": "workspace is not a git repo",
                    "plan": plan.to_json(),
                });
            }
            let mut merged: Vec<String> = Vec::new();
            let mut failed: Vec<String> = Vec::new();
            let mut missing: Vec<String> = Vec::new();
            let mut errors: Vec<String> = Vec::new();
            for task_id in &plan.merge_order {
                let branch = owned.iter().find(|b| &b.task_id == task_id).unwrap();
                // 브랜치가 실재하지 않으면 (worktree 폴백으로 지어졌을 수 있다)
                // git 의 불투명한 "not something we can merge" 대신 명확히 보고.
                if !ref_exists_in(cwd, &branch.branch) {
                    missing.push(branch.branch.clone());
                    continue;
                }
                match execute_git_merge_in(cwd, &branch.branch) {
                    Ok(()) => merged.push(branch.branch.clone()),
                    Err(why) => {
                        errors.push(format!("{}: {why}", branch.branch));
                        failed.push(branch.branch.clone());
                    }
                }
            }
            // B-5: 병합된 것이 없고 실패·누락만 있으면 실패다. 일부라도 합쳐졌으면 true 로 두고 failed/missing 으로 알린다.
            let nothing_landed = merged.is_empty() && (!failed.is_empty() || !missing.is_empty());
            let mut out = serde_json::json!({
                "ok": !nothing_landed,
                "merged": merged,
                "failed": failed,
                "plan": plan.to_json(),
            });
            if !errors.is_empty() {
                out["reason"] = serde_json::json!(errors.join("; "));
                out["errors"] = serde_json::json!(errors);
            }
            if !missing.is_empty() {
                out["missing"] = serde_json::json!(missing);
            }
            out
        }
    }
}

/// H-6: git 호출의 제한 시간 — 응답 없는 git(잠금 · 느린 디스크)이 병합 도구를 영원히 붙잡지 않게 한다.
const GIT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// 작업 폴더의 git 설정이 명령을 실행하지 못하게 한 `git`.
fn git(cwd: Option<&Path>) -> Command {
    crate::safe_git::SafeGit::new(cwd.unwrap_or_else(|| Path::new("."))).command()
}

/// git 저장소 여부 — 원본 `rev-parse --is-inside-work-tree`.
pub fn is_git_repo() -> bool {
    crate::safe_git::output_within(git(None).args(["rev-parse", "--is-inside-work-tree"]), GIT_TIMEOUT)
        .map(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).trim() == "true")
        .unwrap_or(false)
}

/// 지정 폴더 기준 git 저장소 여부.
pub fn is_git_repo_in(cwd: &Path) -> bool {
    crate::safe_git::output_within(git(Some(cwd)).args(["rev-parse", "--is-inside-work-tree"]), GIT_TIMEOUT)
        .map(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).trim() == "true")
        .unwrap_or(false)
}

/// 브랜치 ref 실재 여부 — 원본 `rev-parse --verify --quiet refs/heads/<branch>`.
fn ref_exists(branch: &str) -> bool {
    ref_exists_in(None, branch)
}

fn ref_exists_in(cwd: Option<&Path>, branch: &str) -> bool {
    crate::safe_git::output_within(
        git(cwd).args(["rev-parse", "--verify", "--quiet", format!("refs/heads/{branch}").as_str()]),
        GIT_TIMEOUT,
    )
        .map(|o| o.status.success() && !String::from_utf8_lossy(&o.stdout).trim().is_empty())
        .unwrap_or(false)
}

/// 병합 승인 판정 — 원본 `apply_agent_merge` 의 안전 게이트.
/// `safe` 이면 승인, 아니면 거부 사유.
pub fn approve_merge(plan: &MergePlan) -> Result<(), String> {
    if !plan.branches.is_empty() && plan.safe {
        Ok(())
    } else if !plan.branches.is_empty() && !plan.safe {
        if !plan.conflicts.is_empty() {
            Err(format!(
                "conflicts: {}",
                plan.conflicts.join(", ")
            ))
        } else {
            Err("working tree not clean".to_string())
        }
    } else {
        Err("no branches to merge".to_string())
    }
}

/// 실제 git merge 명령어 실행 — 원본 `apply_agent_merge` 의 git 프로세스.
/// `branch` 브랜치를 현재 브랜치에 병합. 실패하면 병합을 취소하고 git 이 말한 사유를 `Err` 로 돌려준다.
pub fn execute_git_merge(branch: &str) -> Result<(), String> {
    execute_git_merge_in(None, branch)
}

pub fn execute_git_merge_in(cwd: Option<&Path>, branch: &str) -> Result<(), String> {
    // 사용자가 하던 병합이 있으면 손대지 않는다 — 아래의 `merge --abort` 가 그것을 취소해 버린다.
    let in_progress = crate::safe_git::output_within(git(cwd).args(["rev-parse", "-q", "--verify", "MERGE_HEAD"]), GIT_TIMEOUT)
        .is_ok_and(|o| o.status.success());
    if in_progress {
        return Err("another merge is already in progress (finish or abort it first)".to_string());
    }
    let identity = crate::multiedit::commit_config_args(cwd.unwrap_or_else(|| Path::new(".")));
    let why = match crate::safe_git::output_within(
        git(cwd).args(identity).args(["merge", branch, "--no-ff", "-m"]).arg(format!("merge: {}", branch)),
        GIT_TIMEOUT,
    ) {
        Ok(o) if o.status.success() => return Ok(()),
        // 충돌 안내는 stdout, 그 밖의 거절 사유는 stderr 에 나온다.
        Ok(o) => format!("{} {}", String::from_utf8_lossy(&o.stdout).trim(), String::from_utf8_lossy(&o.stderr).trim())
            .trim()
            .chars()
            .take(500)
            .collect(),
        Err(e) => format!("git merge did not finish: {e}"),
    };
    let _ = execute_git_merge_abort_in(cwd);
    Err(why)
}

/// git merge abort — 충돌 시 현재 merge 상태 취소.
pub fn execute_git_merge_abort() -> Result<(), String> {
    execute_git_merge_abort_in(None)
}

pub fn execute_git_merge_abort_in(cwd: Option<&Path>) -> Result<(), String> {
    let output = crate::safe_git::output_within(git(cwd).args(["merge", "--abort"]), GIT_TIMEOUT)
        .map_err(|e| format!("Failed to execute git merge --abort: {}", e))?;

    if output.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(format!("git merge --abort failed: {}", stderr))
    }
}

/// git status — 변경 파일 목록.
pub fn execute_git_status() -> Result<Vec<String>, String> {
    execute_git_status_in(None)
}

/// Connect Code 자체 실행 상태 폴더(`.connect-code/`)는 git clean 여부 판정에서 제외한다.
fn is_connect_runtime_status_line(line: &str) -> bool {
    let trimmed = line.trim_end();
    if trimmed.trim().is_empty() {
        return false;
    }
    let bytes = trimmed.as_bytes();
    let rest = if bytes.len() > 3 && bytes[2] == b' ' {
        trimmed[3..].trim()
    } else if trimmed.trim_start().starts_with("?? ") {
        trimmed.trim_start()[3..].trim()
    } else {
        trimmed.trim()
    };
    let path_part = rest.split(" -> ").last().unwrap_or(rest).trim();
    let unquoted = path_part.trim_matches('"').replace('\\', "/");
    let clean = unquoted.trim_start_matches("./");
    clean == ".connect-code" || clean.starts_with(".connect-code/")
}

pub fn execute_git_status_in(cwd: Option<&Path>) -> Result<Vec<String>, String> {
    let output = crate::safe_git::output_within(git(cwd).args(["status", "--porcelain"]), GIT_TIMEOUT)
        .map_err(|e| format!("Failed to execute git status: {}", e))?;

    if output.status.success() {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let files: Vec<String> = stdout
            .lines()
            .map(|line| line.trim_end().to_string())
            .filter(|line| !line.trim().is_empty() && !is_connect_runtime_status_line(line))
            .collect();
        Ok(files)
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(format!("git status failed: {}", stderr))
    }
}

/// git branch 이름 목록.
pub fn execute_git_branches() -> Result<Vec<String>, String> {
    let output = crate::safe_git::output_within(git(None).args(["branch", "--list"]), GIT_TIMEOUT)
        .map_err(|e| format!("Failed to execute git branch --list: {}", e))?;

    if output.status.success() {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let branches: Vec<String> = stdout
            .lines()
            .map(|line| line.trim().trim_start_matches("* ").to_string())
            .filter(|line| !line.is_empty())
            .collect();
        Ok(branches)
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(format!("git branch --list failed: {}", stderr))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Q-01 — 같은 task_id 가 둘 이상이어도 (순환이 있어도) 끝난다.
    #[test]
    fn q01_topological_order_terminates_with_duplicate_task_ids() {
        let a1 = branch("b1", "A", &["x"]);
        let a2 = branch("b2", "A", &["y"]);
        let mut b = branch("b3", "B", &["z"]);
        b.depends_on = vec!["A".into()];
        assert_eq!(topological_task_order(&[a1.clone(), a2.clone(), b.clone()]), vec!["A", "B"]);
        let mut cyc_a = branch("c1", "A", &["x"]);
        cyc_a.depends_on = vec!["B".into()];
        let mut cyc_b = branch("c2", "B", &["y"]);
        cyc_b.depends_on = vec!["A".into()];
        assert_eq!(topological_task_order(&[cyc_a, cyc_b, a1]).len(), 2);
    }

    fn branch(branch: &str, task_id: &str, files: &[&str]) -> BranchChanges {
        BranchChanges {
            branch: branch.to_string(),
            task_id: task_id.to_string(),
            files: files.iter().map(|s| s.to_string()).collect(),
            depends_on: vec![],
        }
    }

    #[test]
    fn clean_tree_detection() {
        let clean = TreeStatus {
            modified_files: vec![],
        };
        assert!(clean.is_clean());
        let dirty = TreeStatus {
            modified_files: vec!["a.rs".into()],
        };
        assert!(!dirty.is_clean());
    }

    #[test]
    fn no_conflict_when_disjoint() {
        let branches = vec![
            branch("b1", "t1", &["a.rs", "b.rs"]),
            branch("b2", "t2", &["c.rs", "d.rs"]),
        ];
        assert!(detect_conflicts(&branches).is_empty());
    }

    #[test]
    fn conflict_when_overlapping() {
        let branches = vec![
            branch("b1", "t1", &["a.rs", "b.rs"]),
            branch("b2", "t2", &["b.rs", "c.rs"]), // b.rs 오버랩.
        ];
        let conflicts = detect_conflicts(&branches);
        assert_eq!(conflicts, vec!["b.rs"]);
    }

    /// 이어서 한 작업(의존 관계)은 같은 파일을 고쳐도 선충돌이 아니다.
    #[test]
    fn a_dependent_branch_may_touch_the_same_file() {
        let mut b = branch("b2", "t2", &["a.rs"]);
        b.depends_on = vec!["t1".to_string()];
        let mut c = branch("b3", "t3", &["a.rs"]);
        c.depends_on = vec!["t2".to_string()];
        let chain = vec![branch("b1", "t1", &["a.rs"]), b, c];
        assert!(detect_conflicts(&chain).is_empty(), "직접·간접 의존");
        let mut unrelated = chain;
        unrelated.push(branch("b4", "t4", &["a.rs"]));
        assert_eq!(detect_conflicts(&unrelated), vec!["a.rs"]);
    }

    #[test]
    fn merge_plan_safe() {
        let tree = TreeStatus {
            modified_files: vec![],
        };
        let branches = vec![
            branch("b1", "t1", &["a.rs"]),
            branch("b2", "t2", &["b.rs"]),
        ];
        let plan = build_merge_plan(&tree, &branches);
        assert!(plan.safe);
        assert_eq!(plan.branches, vec!["b1", "b2"]);
        assert_eq!(plan.files, vec!["a.rs", "b.rs"]);
        assert!(plan.conflicts.is_empty());
        assert!(approve_merge(&plan).is_ok());
    }

    /// 의존성 순서 — 의존 대상이 먼저 착지해야 한다 (원본 mergeOrder).
    #[test]
    fn merge_order_respects_dependencies() {
        let tree = TreeStatus { modified_files: vec![] };
        let mut b2 = branch("b2", "t2", &["b.rs"]);
        b2.depends_on = vec!["t1".to_string()];
        let branches = vec![branch("b1", "t1", &["a.rs"]), b2.clone()];
        let plan = build_merge_plan(&tree, &branches);
        assert_eq!(plan.merge_order, vec!["t1", "t2"], "t1 이 먼저 병합돼야 한다");
        assert_eq!(plan.branches, vec!["b1", "b2"]);
        // 역순 입력이어도 순서는 보존된다.
        let plan2 = build_merge_plan(&tree, &vec![b2, branch("b1", "t1", &["a.rs"])]);
        assert_eq!(plan2.merge_order, vec!["t1", "t2"]);
    }

    /// 순환 의존 — 멈추지 않고 입력 순서로 마무리 (게이트에서 이미 거부된 뒤).
    #[test]
    fn merge_order_cycle_does_not_hang() {
        let tree = TreeStatus { modified_files: vec![] };
        let mut a = branch("ba", "ta", &["a.rs"]);
        let mut b = branch("bb", "tb", &["b.rs"]);
        a.depends_on = vec!["tb".to_string()];
        b.depends_on = vec!["ta".to_string()];
        let plan = build_merge_plan(&tree, &vec![a, b]);
        assert_eq!(plan.merge_order.len(), 2);
    }

    /// B-5: git 저장소가 아니면 병합은 일어나지 않았다 — ok:false.
    #[test]
    fn non_git_workspace_reports_not_ok() {
        let dir = std::env::temp_dir().join(format!("connect-p13-nogit-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let tree = TreeStatus { modified_files: vec![] };
        let branches = vec![branch("b1", "t1", &["a.rs"])];
        let r = apply_agent_merge_in(Some(&dir), &tree, &branches, &["t1".to_string()], false);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(r["ok"], false);
        assert_eq!(r["skipped"], "workspace is not a git repo");
    }

    /// B-5: 브랜치가 없어 하나도 합치지 못하면 ok:false, missing 으로 알린다.
    #[test]
    fn nothing_merged_because_branch_missing_is_not_ok() {
        let dir = std::env::temp_dir().join(format!("connect-p13-missing-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let init = crate::safe_git::SafeGit::new(&dir).command().args(["init", "-q"]).status();
        if !matches!(init, Ok(s) if s.success()) {
            let _ = std::fs::remove_dir_all(&dir);
            return; // git 이 없는 환경에서는 건너뛴다.
        }
        let tree = TreeStatus { modified_files: vec![] };
        let branches = vec![branch("no-such-branch", "t1", &["a.rs"])];
        let r = apply_agent_merge_in(Some(&dir), &tree, &branches, &["t1".to_string()], false);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(r["ok"], false, "{r}");
        assert_eq!(r["missing"][0], "no-such-branch");
    }

    /// 게이트가 막으면 병합하지 않고 skipped · blocked:true (원본 규칙).
    #[test]
    fn gate_refusal_reports_blocked() {
        let tree = TreeStatus { modified_files: vec![] };
        let branches = vec![
            branch("b1", "t1", &["a.rs"]),
            branch("b2", "t2", &["a.rs"]), // 충돌.
        ];
        let r = apply_agent_merge(&tree, &branches, &["t1".to_string(), "t2".to_string()], false);
        assert_eq!(r["ok"], false);
        assert_eq!(r["skipped"], true);
        assert_eq!(r["blocked"], true);
    }

    #[test]
    fn merge_plan_conflict() {
        let tree = TreeStatus {
            modified_files: vec![],
        };
        let branches = vec![
            branch("b1", "t1", &["a.rs"]),
            branch("b2", "t2", &["a.rs"]), // 충돌.
        ];
        let plan = build_merge_plan(&tree, &branches);
        assert!(!plan.safe);
        assert_eq!(plan.conflicts, vec!["a.rs"]);
        let err = approve_merge(&plan).unwrap_err();
        assert!(err.contains("conflicts"));
    }

    #[test]
    fn merge_plan_dirty_tree() {
        let tree = TreeStatus {
            modified_files: vec!["x.rs".into()],
        };
        let branches = vec![branch("b1", "t1", &["a.rs"])];
        let plan = build_merge_plan(&tree, &branches);
        assert!(!plan.safe);
        let err = approve_merge(&plan).unwrap_err();
        assert!(err.contains("not clean"));
    }

    #[test]
    fn merge_plan_empty() {
        let tree = TreeStatus {
            modified_files: vec![],
        };
        let plan = build_merge_plan(&tree, &[]);
        assert!(!plan.safe);
        let err = approve_merge(&plan).unwrap_err();
        assert!(err.contains("no branches"));
    }

    #[test]
    fn merge_plan_json() {
        let tree = TreeStatus {
            modified_files: vec![],
        };
        let branches = vec![branch("b1", "t1", &["a.rs"])];
        let plan = build_merge_plan(&tree, &branches);
        let json = plan.to_json();
        assert_eq!(json["branches"][0], "b1");
        assert_eq!(json["safe"], true);
    }

    #[test]
    fn ignore_connect_runtime_status_lines() {
        assert!(is_connect_runtime_status_line("?? .connect-code/agents.json"));
        assert!(is_connect_runtime_status_line(" M .connect-code/session.json"));
        assert!(is_connect_runtime_status_line("?? \".connect-code/undo/cp1.json\""));
        assert!(!is_connect_runtime_status_line("?? src/main.rs"));
        assert!(!is_connect_runtime_status_line(" M README.md"));
    }

    #[test]
    fn is_git_repo_in_returns_false_for_plain_dir() {
        let dir = std::env::temp_dir().join(format!("connect-nongit-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(!is_git_repo_in(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
