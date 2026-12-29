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
    /// git 이 제때 답하지 못했다 — 없는 것이 아니다.
    Unknown,
    /// 이미 HEAD 에 들어가 있다.
    Merged,
    /// 병합할 변경이 있다 — HEAD 와 갈라진 뒤 바꾼 파일(알 수 없으면 `None`).
    Open(Option<Vec<String>>),
}

pub fn branch_state(cwd: &Path, branch: &str) -> BranchState {
    match ref_exists_in(Some(cwd), branch) {
        Some(true) => {}
        Some(false) => return BranchState::Missing,
        None => return BranchState::Unknown,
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
            let mut changed: Vec<String> = Vec::new();
            let dir = cwd.unwrap_or_else(|| Path::new("."));
            for task_id in &plan.merge_order {
                let branch = owned.iter().find(|b| &b.task_id == task_id).unwrap();
                // 브랜치가 실재하지 않으면 (worktree 폴백으로 지어졌을 수 있다)
                // git 의 불투명한 "not something we can merge" 대신 명확히 보고.
                match ref_exists_in(cwd, &branch.branch) {
                    Some(true) => {}
                    Some(false) => {
                        missing.push(branch.branch.clone());
                        continue;
                    }
                    None => {
                        errors.push(format!("{}: {NO_ANSWER}", branch.branch));
                        failed.push(branch.branch.clone());
                        continue;
                    }
                }
                // 49차 BUG-026: `git merge` 는 git 에 없는(무시된) 파일을 말없이 덮어쓴다 — 병합 결과를 먼저 만들어 확인한다.
                let checked = merge_changes(dir, &branch.branch)
                    .ok_or_else(|| NO_ANSWER.to_string())
                    .and_then(|(tree, changes)| {
                        let lost = untracked_in_the_way(dir, &tree, &changes)?;
                        if lost.is_empty() {
                            return Ok(changes);
                        }
                        let (files, are) = if lost.len() == 1 { ("your file", "is") } else { ("your files", "are") };
                        Err(format!(
                            "{files} {} {are} not in git and would be overwritten — nothing of this branch was merged. Move or rename, then call apply_agent_merge again with taskIds [{task_id}]. Do not redo the sub-agents' work.",
                            crate::multiedit::short_list(&lost, 5)
                        ))
                    });
                match checked.and_then(|changes| execute_git_merge_in(cwd, &branch.branch).map(|()| changes)) {
                    Ok(changes) => {
                        merged.push(branch.branch.clone());
                        changed.extend(changes.into_iter().map(|(_, path)| path));
                    }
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
                // 이유가 비면 결과 문구가 "거절: " 로 끝난다.
                if out["reason"].is_null() {
                    out["reason"] = serde_json::json!(format!("branch not found: {}", missing.join(", ")));
                }
                out["missing"] = serde_json::json!(missing);
            }
            if !changed.is_empty() {
                out["changed"] = serde_json::json!(changed);
            }
            out
        }
    }
}

/// H-6: git 호출의 제한 시간 — 응답 없는 git(잠금 · 느린 디스크)이 병합 도구를 영원히 붙잡지 않게 한다.
const GIT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// git 이 답하지 못해 병합하지 않은 이유.
const NO_ANSWER: &str = "git did not answer, so the merge was not started — call apply_agent_merge again. Do not redo the sub-agents' work";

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
    ref_exists_in(None, branch) == Some(true)
}

/// git 이 답하지 못하면 `None` — "브랜치가 없다" 로 알리면 끝난 일을 버리고 다시 한다.
fn ref_exists_in(cwd: Option<&Path>, branch: &str) -> Option<bool> {
    let out = crate::safe_git::output_within(
        git(cwd).args(["rev-parse", "--verify", "--quiet", format!("refs/heads/{branch}").as_str()]),
        GIT_TIMEOUT,
    )
    .ok()?;
    match out.status.code() {
        Some(0) => Some(!String::from_utf8_lossy(&out.stdout).trim().is_empty()),
        // `--verify --quiet` 는 없는 이름을 1 로 알린다.
        Some(1) => Some(false),
        _ => None,
    }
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
    match crate::safe_git::output_within(git(cwd).args(["rev-parse", "-q", "--verify", "MERGE_HEAD"]), GIT_TIMEOUT) {
        Ok(o) if o.status.success() => return Err("another merge is already in progress (finish or abort it first)".to_string()),
        Ok(_) => {}
        // 모르는 채로 병합하면 실패했을 때 사용자의 병합을 취소할 수 있다.
        Err(e) => return Err(format!("git did not answer whether another merge is in progress: {e}")),
    }
    let identity = crate::multiedit::commit_config_args(cwd.unwrap_or_else(|| Path::new(".")));
    // 49차 BUG-026: 사용자의 git 설정이 병합을 바꾸지 않게 한다. `merge.autoStash` 는 열려 있던 파일을 다시 쓰고(시간 초과로
    // 끊기면 stash 에만 남는다), 서명 확인은 서명 없는 작업 브랜치를 늘 거절한다. `branch.*.mergeoptions` 의 squash·no-commit 도 끈다.
    let why = match crate::safe_git::output_within(
        git(cwd)
            .args(["-c", "merge.autoStash=false"])
            .args(identity)
            .args(["merge", branch, "--no-ff", "--no-squash", "--commit", "--no-verify-signatures", "-m"])
            .arg(format!("merge: {}", branch)),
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
    Err(undo_failed_merge(cwd, why))
}

/// 실패한 병합을 되돌리고 사유를 돌려준다. 되돌리지 못했으면 그것도 적는다.
fn undo_failed_merge(cwd: Option<&Path>, why: String) -> String {
    match execute_git_merge_abort_in(cwd) {
        // 시작도 못 한 병합은 되돌릴 것이 없어 실패한다 — 반쯤 된 병합이 남아 있을 때만 알린다.
        Err(abort) if merge_in_progress(cwd) != Some(false) => format!(
            "{why}. The half-finished merge could not be undone ({}) and may still be in the workspace: run `git merge --abort` there before anything else",
            abort.trim()
        ),
        _ => why,
    }
}

/// 끝나지 않은 병합이 있는가. git 이 답하지 않으면 `None`.
fn merge_in_progress(cwd: Option<&Path>) -> Option<bool> {
    crate::safe_git::output_within(git(cwd).args(["rev-parse", "-q", "--verify", "MERGE_HEAD"]), GIT_TIMEOUT).ok().map(|o| o.status.success())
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

/// 커밋 안 한 변경 가운데 `files`(저장소 맨 위 기준) 병합을 막는 것 — 올려 둔(staged) 것과 같은 파일·폴더를 건드린 것.
/// 그 밖의 변경은 `git merge` 가 그대로 둔다.
pub fn blocking_changes(cwd: &Path, files: &[String]) -> Result<Vec<String>, String> {
    let out = crate::safe_git::output_within(git(Some(cwd)).args(["status", "--porcelain", "-z", "-uall"]), GIT_TIMEOUT)
        .map_err(|e| format!("Failed to execute git status: {e}"))?;
    if !out.status.success() {
        return Err(format!("git status failed: {}", String::from_utf8_lossy(&out.stderr)));
    }
    let fold = |p: &str| {
        let p = p.trim_end_matches('/');
        if cfg!(any(windows, target_os = "macos")) { p.to_lowercase() } else { p.to_string() }
    };
    let merging: Vec<String> = files.iter().map(|f| fold(f)).collect();
    let inside = |a: &str, b: &str| a.strip_prefix(b).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'));
    let raw = String::from_utf8_lossy(&out.stdout);
    let mut entries = raw.split('\0');
    let mut blocking = Vec::new();
    while let Some(entry) = entries.next() {
        let (Some(state), Some(path)) = (entry.get(..2), entry.get(3..).filter(|p| !p.is_empty())) else { continue };
        let mut paths = vec![path];
        // 이름 바꾸기·복사는 원래 경로가 다음 항목으로 온다.
        if state.contains(['R', 'C']) {
            paths.extend(entries.next());
        }
        if is_connect_runtime_status_line(&format!("?? {path}")) {
            continue;
        }
        let staged = !state.starts_with([' ', '?']);
        let overlaps = paths.iter().map(|p| fold(p)).any(|p| merging.iter().any(|m| inside(&p, m) || inside(m, &p)));
        if staged || overlaps {
            blocking.push(entry.to_string());
        }
    }
    Ok(blocking)
}

/// 병합이 HEAD 에 실제로 바꿀 것 — 작업 폴더를 건드리지 않고 병합 결과 트리를 만들어 비교한다(49차 BUG-026). HEAD 가 이름을 바꾼
/// 파일은 새 이름으로 나온다. 돌려주는 것은 (비교한 트리, [(상태, 저장소 맨 위 기준 경로)]). `merge-tree --write-tree`(git 2.38+) 가
/// 없으면 브랜치가 갈라진 뒤 바꾼 것을 쓴다.
pub(crate) fn merge_changes(cwd: &Path, branch: &str) -> Option<(String, Vec<(char, String)>)> {
    let merged = crate::safe_git::output_within(git(Some(cwd)).args(["merge-tree", "--write-tree", "HEAD", branch]), GIT_TIMEOUT)
        .ok()
        // 0 = 깨끗함, 1 = 충돌(트리는 그래도 나온다).
        .filter(|o| matches!(o.status.code(), Some(0 | 1)))
        .and_then(|o| String::from_utf8_lossy(&o.stdout).lines().next().map(|l| l.trim().to_string()))
        .filter(|id| id.len() >= 40 && id.bytes().all(|b| b.is_ascii_hexdigit()));
    let (tree, range) = match merged {
        Some(id) => (id.clone(), vec!["HEAD".to_string(), id]),
        None => (branch.to_string(), vec![format!("HEAD...{branch}")]),
    };
    let out = crate::safe_git::output_within(git(Some(cwd)).args(["diff", "--name-status", "--no-renames", "-z"]).args(&range), GIT_TIMEOUT)
        .ok()
        .filter(|o| o.status.success())?;
    let text = String::from_utf8_lossy(&out.stdout);
    let mut parts = text.split('\0');
    let mut changes = Vec::new();
    while let (Some(status), Some(path)) = (parts.next(), parts.next()) {
        let status = status.chars().next().unwrap_or('M');
        // 브랜치와 직접 비교한 경우(옛 git)에는 `M` 도 HEAD 에 없는 파일일 수 있다.
        let status = if status != 'D' && tree == branch { 'A' } else { status };
        changes.push((status, path.to_string()));
    }
    Some((tree, changes))
}

/// 병합이 덮어쓰거나 지울 사용자의 파일 — git 에 없어서(`.gitignore`·`info/exclude` 로 숨긴 것 포함) `git merge` 가 말없이 덮는다.
/// 내용이 병합 결과와 같으면 잃을 것이 없다. git 은 겹칠 자리가 실제로 있을 때만 부른다. 저장소 맨 위 기준 경로를 돌려준다.
pub(crate) fn untracked_in_the_way(cwd: &Path, tree: &str, changes: &[(char, String)]) -> Result<Vec<String>, String> {
    let root = crate::multiedit::repo_root(cwd).unwrap_or(cwd);
    // (경로, 내용이 같으면 넘어갈 수 있는가)
    let mut suspects: Vec<(String, bool)> = Vec::new();
    for (status, path) in changes {
        // HEAD 에 있던 파일의 수정은 git 이 지킨다 — HEAD 에 없던 것(`A`)만 사용자의 파일과 겹칠 수 있다.
        if *status != 'A' {
            continue;
        }
        // 병합이 폴더를 만들 자리에 파일이 있는가.
        let parent_file = path
            .match_indices('/')
            .map(|(i, _)| &path[..i])
            .find(|p| std::fs::symlink_metadata(root.join(p)).is_ok_and(|m| !m.is_dir()));
        if let Some(parent) = parent_file {
            suspects.push((parent.to_string(), false));
            continue;
        }
        match std::fs::symlink_metadata(root.join(path)) {
            Err(_) => {}
            // 파일을 만들 자리에 폴더가 있다 — 그 안의 파일이 지워질 수 있다.
            Ok(m) if m.is_dir() => files_below(root, path, &mut suspects),
            Ok(_) => suspects.push((path.clone(), true)),
        }
    }
    if suspects.is_empty() {
        return Ok(Vec::new());
    }
    let run = |args: &[&str]| {
        crate::safe_git::output_within(git(Some(root)).args(args), GIT_TIMEOUT)
            .ok()
            .filter(|o| o.status.success())
            .map(|o| o.stdout)
    };
    let listed = run(&["ls-files", "-z"]).ok_or(NO_ANSWER)?;
    // 대소문자를 가리지 않는 파일 시스템에서는 이름의 대소문자만 다른 것이 같은 파일이다.
    let fold = |p: &str| if cfg!(any(windows, target_os = "macos")) { p.to_lowercase() } else { p.to_string() };
    let tracked: std::collections::HashSet<String> = String::from_utf8_lossy(&listed).split('\0').map(fold).collect();
    let mut lost: Vec<String> = Vec::new();
    for (path, comparable) in suspects {
        let folded = fold(&path);
        // 윗부분이 추적 항목이면 하위 모듈 안이다.
        if tracked.contains(&folded) || folded.match_indices('/').any(|(i, _)| tracked.contains(&folded[..i])) {
            continue;
        }
        if comparable {
            // git 이 꺼낼 바이트(autocrlf·필터 적용)와 같을 때만 덮어써도 같다. 저장된 바이트와 비교하면 줄 끝만 다른
            // 파일이 말없이 바뀐다.
            let mine = std::fs::read(root.join(&path)).ok();
            let spec = format!("{tree}:{path}");
            if mine.is_some() && run(&["cat-file", "--filters", spec.as_str()]) == mine {
                continue;
            }
        }
        if !lost.contains(&path) {
            lost.push(path);
        }
    }
    Ok(lost)
}

/// `root/folder` 아래의 파일 — 너무 많으면 폴더 자체를 하나로 올린다.
fn files_below(root: &Path, folder: &str, out: &mut Vec<(String, bool)>) {
    let mut stack = vec![folder.to_string()];
    let mut seen = 0usize;
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(root.join(&dir)) else { continue };
        for entry in entries.flatten() {
            seen += 1;
            if seen > 5_000 {
                out.push((folder.to_string(), false));
                return;
            }
            let path = format!("{dir}/{}", entry.file_name().to_string_lossy());
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                stack.push(path);
            } else {
                out.push((path, false));
            }
        }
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

    /// plan/49 M-34: 병합이 실패하고 되돌리지도 못했으면 작업 폴더에 반쯤 된 병합이 남았다고 알린다.
    #[test]
    fn a_merge_that_could_not_be_undone_is_reported() {
        let dir = std::env::temp_dir().join(format!("connect-p13-abort-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let git = |args: &[&str]| {
            let mut cmd = crate::safe_git::SafeGit::new(&dir).command();
            cmd.args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"]).args(args);
            cmd.output().is_ok_and(|o| o.status.success())
        };
        if !git(&["init", "-q"]) {
            let _ = std::fs::remove_dir_all(&dir);
            return; // git 이 없는 환경.
        }
        let commit = |body: &str| {
            std::fs::write(dir.join("f.txt"), body).unwrap();
            assert!(git(&["add", "-A"]) && git(&["commit", "-qm", body.trim()]));
        };
        commit("base\n");
        assert!(git(&["checkout", "-qb", "side"]));
        commit("side\n");
        assert!(git(&["checkout", "-q", "-"]));
        commit("main\n");
        // 시작하지 못한 병합 — 되돌릴 것이 없으니 예전과 같은 사유만 낸다.
        let lock = dir.join(".git/index.lock");
        std::fs::write(&lock, "").unwrap();
        let why = execute_git_merge_in(Some(&dir), "side").unwrap_err();
        assert!(!why.contains("could not be undone"), "{why}");
        std::fs::remove_file(&lock).unwrap();
        // 반쯤 된 병합이 남아 있고 되돌리기도 막힌다.
        assert!(!git(&["merge", "side"]), "충돌해야 한다");
        std::fs::write(&lock, "").unwrap();
        let why = undo_failed_merge(Some(&dir), "CONFLICT in f.txt".into());
        assert!(why.starts_with("CONFLICT") && why.contains("could not be undone") && why.contains("git merge --abort"), "{why}");
        std::fs::remove_file(&lock).unwrap();
        // 되돌릴 수 있으면 조용히 되돌린다.
        assert!(git(&["merge", "--abort"]));
        let why = execute_git_merge_in(Some(&dir), "side").unwrap_err();
        assert!(why.contains("CONFLICT") && !why.contains("could not be undone"), "{why}");
        assert_eq!(merge_in_progress(Some(&dir)), Some(false));
        let _ = std::fs::remove_dir_all(&dir);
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
