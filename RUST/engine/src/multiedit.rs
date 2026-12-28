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

/// 저장소의 지금 상태 — 커밋이 없는 것과 git 이 답하지 못한 것을 가른다 (49차 BUG-026).
#[derive(Debug, PartialEq)]
pub(crate) enum HeadState {
    Commit,
    /// git 저장소가 아니거나 커밋이 없다.
    NoCommit,
    /// `.git` 은 있는데 git 이 제한 시간 안에 답하지 못했다 — 다시 하면 될 수 있다.
    NoAnswer,
    /// `.git` 은 있는데 git 이 이 저장소를 열지 않는다(소유자가 다름 · 손상 · git 이 설치되지 않음). git 이 말한 까닭.
    Refused(String),
}

pub(crate) fn head_state(dir: &Path) -> HeadState {
    let out = crate::safe_git::output_within(
        crate::safe_git::SafeGit::new(dir).command().args(["rev-parse", "--verify", "--quiet", "HEAD^{commit}"]),
        crate::safe_git::GIT_QUICK_TIMEOUT,
    );
    match out {
        Ok(o) if o.status.success() => HeadState::Commit,
        // `--verify --quiet` 는 없는 커밋을 1 로 알린다. 그 밖의 코드는 저장소를 읽지 못한 것이다.
        Ok(o) if o.status.code() == Some(1) => HeadState::NoCommit,
        _ if repo_root(dir).is_none() => HeadState::NoCommit,
        Err(e) if e.kind() == std::io::ErrorKind::TimedOut => HeadState::NoAnswer,
        Err(e) => HeadState::Refused(e.to_string()),
        Ok(o) => {
            let said: String = String::from_utf8_lossy(&o.stderr).split_whitespace().collect::<Vec<_>>().join(" ").chars().take(1_000).collect();
            HeadState::Refused(if said.is_empty() { format!("git: {}", o.status) } else { said })
        }
    }
}

/// 워크트리로 일을 맡길 만한 저장소인가 — git 이 늦게 답한 것은 "커밋 없음" 이 아니다. git 이 열지 않는 저장소는 아니다.
pub(crate) fn may_use_worktree(dir: &Path) -> bool {
    matches!(head_state(dir), HeadState::Commit | HeadState::NoAnswer)
}

/// git 이 이 저장소를 열지 않는다는 말 — (모델에게, 사용자에게).
pub(crate) fn refused_text(why: &str) -> String {
    crate::i18n::tr(
        &format!("git 이 이 저장소를 열지 않아 하위 에이전트에게 맡기지 않았습니다 ({why})"),
        &format!("git does not open this repository, so nothing was handed to sub-agents ({why})"),
    )
}

/// `dir` 이 속한 저장소의 맨 위 폴더 — git 프로세스를 띄우지 않고 `.git` 을 찾는다.
pub(crate) fn repo_root(dir: &Path) -> Option<&Path> {
    dir.ancestors().find(|d| d.join(".git").exists())
}

/// 빌드·캐시가 만드는 폴더와 파일 — 잃은 파일로 알리지 않는다.
fn is_build_output(path: &str) -> bool {
    const FOLDERS: &[&str] = &[
        "target", "node_modules", "dist", "build", "out", "bin", "obj", "__pycache__", ".pytest_cache", ".mypy_cache", ".ruff_cache",
        ".venv", "venv", "env", ".gradle", ".next", ".nuxt", ".turbo", ".parcel-cache", "coverage", ".cache", ".tox", "logs", "vendor",
        ".connect-code",
    ];
    let mut parts: Vec<&str> = path.split('/').collect();
    // `폴더/` 로 끝나면 마지막 조각이 비어 있다. 아니면 마지막은 파일 이름이다.
    let name = parts.pop().unwrap_or_default();
    parts.iter().any(|p| FOLDERS.iter().any(|f| p.eq_ignore_ascii_case(f)))
        || [".pyc", ".pyo", ".class", ".o", ".obj", ".pdb", ".log", ".tmp", ".swp"].iter().any(|e| name.ends_with(e))
        || [".DS_Store", "Thumbs.db", "desktop.ini", ".coverage"].contains(&name)
}

/// 워크트리에서 git 이 무시하는 이름으로 새로 생긴 것 — 커밋되지 않아 병합에 실리지 않는다(49차 BUG-026).
/// 워크트리는 새로 꺼낸 것이라 여기 있는 것은 하위 에이전트가 만든 것이다. 무시되는 폴더는 `이름/` 한 줄이다.
/// git 이 답하지 못하면 `None` — "없음" 이 아니다.
pub(crate) fn ignored_new_files(wt: &Path) -> Option<Vec<String>> {
    let out = crate::safe_git::output_within(
        crate::safe_git::SafeGit::new(wt).command().args(["ls-files", "-z", "--others", "--ignored", "--exclude-standard", "--directory", "--no-empty-directory"]),
        crate::safe_git::GIT_QUICK_TIMEOUT,
    )
    .ok()
    .filter(|o| o.status.success())?;
    Some(String::from_utf8_lossy(&out.stdout).split('\0').filter(|p| !p.is_empty() && !is_build_output(p)).map(str::to_string).collect())
}

/// 결과 문구에 싣는 이름 목록 — 길면 줄인다.
pub(crate) fn short_list(names: &[String], keep: usize) -> String {
    let shown = names.iter().take(keep).map(String::as_str).collect::<Vec<_>>().join(", ");
    match names.len().saturating_sub(keep) {
        0 => shown,
        more => format!("{shown} (+{more} more)"),
    }
}

/// `.gitmodules` 에 적힌 하위 모듈 폴더(저장소 맨 위 기준). 워크트리에는 내용이 없어 거기서 한 일은 커밋되지 않는다.
pub(crate) fn submodule_paths(repo_root: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(repo_root.join(".gitmodules")) else { return Vec::new() };
    text.lines()
        .filter_map(|line| line.split_once('='))
        .filter(|(key, _)| key.trim() == "path")
        .map(|(_, value)| value.trim().trim_matches('"').to_string())
        .filter(|p| !p.is_empty())
        .collect()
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

/// 워크트리의 git 폴더(`<저장소>/.git/worktrees/<이름>`).
fn worktree_git_dir(wt: &Path) -> Option<std::path::PathBuf> {
    let text = std::fs::read_to_string(wt.join(".git")).ok()?;
    Some(wt.join(text.trim().strip_prefix("gitdir:")?.trim()))
}

/// `commit` 을 `branch` 에 병합해도 바뀌는 것이 없는가 — 이미 들어 있거나 squash · cherry-pick · `stash apply` 로 가져왔다.
/// git 이 답하지 않거나 충돌하면 아니다.
fn brings_nothing(dir: &Path, branch: &str, commit: &str) -> bool {
    let git = |args: &[&str]| {
        let out = crate::safe_git::output_within(crate::safe_git::SafeGit::new(dir).command().args(args), crate::safe_git::GIT_QUICK_TIMEOUT).ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    };
    let branch = format!("refs/heads/{branch}");
    if git(&["merge-base", "--is-ancestor", commit, &branch]).is_some() {
        return true;
    }
    let merged = git(&["merge-tree", "--write-tree", &branch, commit]);
    merged.is_some() && merged == git(&["rev-parse", &format!("{branch}^{{tree}}")])
}

/// `commit` 을 담고 있는 브랜치.
fn branch_holding(dir: &Path, commit: &str) -> Option<String> {
    let args = ["for-each-ref", "--count=1", "--format=%(refname:short)", "--contains", commit, "refs/heads"];
    let out = crate::safe_git::output_within(crate::safe_git::SafeGit::new(dir).command().args(args), crate::safe_git::GIT_QUICK_TIMEOUT).ok()?;
    let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !name.is_empty()).then_some(name)
}

/// `work_left_elsewhere` 가 `git stash` 로 치워 둔 것에 붙이는 머리.
pub(crate) const STASH: &str = "git stash ";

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
        let existed = dir.exists();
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
            Err(e) => {
                // 도중에 끊긴 git 이 반쯤 꺼낸 폴더와 브랜치 — 아직 아무도 쓰지 않았다. 남기면 하위 에이전트의 결과로 보인다.
                if !existed {
                    let _ = std::fs::remove_dir_all(&dir);
                    let tidy = |args: &[&str]| {
                        crate::safe_git::output_within(crate::safe_git::SafeGit::new(&self.workspace).command().args(args), crate::safe_git::GIT_QUICK_TIMEOUT).is_ok()
                    };
                    // 여전히 답하지 않으면 거듭 기다리지 않는다. `-d` 는 HEAD 에 있는 것만 지운다.
                    let _ = tidy(&["worktree", "prune"]) && tidy(&["branch", "-d", branch.as_str()]);
                }
                e.to_string()
            }
        };
        let _ = std::fs::create_dir_all(&dir);
        (dir, Err(why))
    }

    /// 하위 에이전트가 브랜치를 새로 만들거나 옮겨 갔으면 그 커밋까지 병합할 브랜치에 담고 돌아온다 — 병합은 `branch` 만
    /// 보므로, 그대로 두면 작업이 말없이 사라진다. 두 브랜치가 갈라졌으면 어느 쪽도 버리지 않고 사유를 돌려준다.
    pub(crate) fn return_to_branch(wt: &Path, branch: &str) -> Result<(), String> {
        let wanted = format!("refs/heads/{branch}");
        let head = worktree_git_dir(wt)
            .and_then(|dir| std::fs::read_to_string(dir.join("HEAD")).ok())
            .map(|text| text.trim().trim_start_matches("ref:").trim().to_string());
        if head.as_deref() == Some(wanted.as_str()) {
            return Ok(());
        }
        let git = |args: &[&str]| {
            crate::safe_git::output_within(crate::safe_git::SafeGit::new(wt).command().args(args), crate::safe_git::GIT_HEAVY_TIMEOUT)
                .map_err(|e| format!("git {} failed: {e}", args[0]))
        };
        let holds = |older: &str, newer: &str| git(&["merge-base", "--is-ancestor", older, newer]).map(|o| o.status.success());
        let gone = git(&["rev-parse", "--verify", "--quiet", &wanted])?.status.code() == Some(1);
        let out = if gone || holds(&wanted, "HEAD")? {
            git(&["checkout", "-q", "-B", branch])?
        } else if holds("HEAD", &wanted)? {
            git(&["checkout", "-q", branch])?
        } else {
            let on = head.unwrap_or_else(|| "HEAD".into());
            return Err(format!("the sub-agent ended on {}, which does not contain its earlier commits on {branch}", on.trim_start_matches("refs/heads/")));
        };
        if out.status.success() {
            return Ok(());
        }
        Err(format!("git checkout {branch} failed: {}", String::from_utf8_lossy(&out.stderr).trim()))
    }

    /// 하위 에이전트가 이 워크트리에서 커밋했거나 `git stash` 로 치워 두었지만 `branch` 에 들어 있지 않은 것 — 브랜치 이름,
    /// stash 는 `STASH` + 번호. 병합은 `branch` 만 보므로 알리지 않으면 "완료" 인데 작업이 없다. 브랜치 없이 커밋한 것은
    /// 워크트리를 지우면 git 이 버리므로 브랜치(`<branch>-left`)를 만들어 붙든다. 옮겨 다닌 자취는 워크트리의 HEAD 기록에 있다.
    pub(crate) fn work_left_elsewhere(wt: &Path, branch: &str) -> Vec<String> {
        let Some(git_dir) = worktree_git_dir(wt) else { return Vec::new() };
        let read = |file: std::path::PathBuf| String::from_utf8_lossy(&std::fs::read(file).unwrap_or_default()).into_owned();
        let log = read(git_dir.join("logs").join("HEAD"));
        let (mut made, mut places, mut been) = (std::collections::HashSet::new(), std::collections::BTreeMap::new(), std::collections::HashSet::new());
        for (ids, what) in log.lines().filter_map(|line| line.split_once('\t')) {
            been.extend(ids.split(' ').take(2));
            if let Some((from, to)) = what.strip_prefix("checkout: moving from ").and_then(|m| m.split_once(" to ")) {
                // 자리마다 거기 있던 마지막 커밋.
                places.extend([from, to].into_iter().zip(ids.split(' ')));
            } else if !what.starts_with("reset:") && !what.ends_with("Fast-forward") {
                made.extend(ids.split(' ').nth(1));
            }
        }
        let is_id = |place: &str| place.len() >= 40 && place.chars().all(|c| c.is_ascii_hexdigit());
        // `이름~1` · `이름@{1}` 을 꺼내 본 자리는 브랜치가 아니다 — git 은 `refs/heads/이름~1` 도 풀어 준다.
        let tip_of = |place: &str| {
            let is_name = !place.contains(['~', '^', ':']) && !place.contains("@{");
            is_name.then(|| rev_parse(wt, &format!("refs/heads/{place}"))).flatten()
        };
        let mut left: Vec<String> = Vec::new();
        for (place, last) in places.iter().map(|(p, last)| (*p, *last)).filter(|(p, _)| *p != branch) {
            let now = if is_id(place) { None } else { tip_of(place) };
            let tip = now.clone().unwrap_or_else(|| last.to_string());
            if !made.contains(tip.as_str()) || brings_nothing(wt, branch, &tip) {
                continue;
            }
            // 그 이름의 브랜치가 없으면 이름을 바꿨거나(그 커밋을 담은 브랜치가 있다) 버린 것이다.
            let name = if now.is_some() { Some(place.to_string()) } else { branch_holding(wt, &tip) };
            if name.is_some() || !is_id(place) {
                left.extend(name.filter(|name| !left.contains(name)));
                continue;
            }
            let number = left.iter().filter(|name| name.starts_with(&format!("{branch}-left"))).count() + 1;
            let keep = if number == 1 { format!("{branch}-left") } else { format!("{branch}-left-{number}") };
            let kept = crate::safe_git::output_within(
                crate::safe_git::SafeGit::new(wt).command().args(["branch", keep.as_str(), tip.as_str()]),
                crate::safe_git::GIT_QUICK_TIMEOUT,
            );
            left.push(if kept.is_ok_and(|o| o.status.success()) { keep } else { tip });
        }
        // stash 는 저장소가 함께 쓰는 목록 하나뿐이다 — 이 워크트리가 생긴 뒤 여기서 쓴 브랜치에서 치운 것만 고른다.
        let made_at = |ids: &str| ids.rsplit(' ').nth(1).and_then(|at| at.parse::<i64>().ok());
        let born = log.lines().next().and_then(|line| made_at(line.split('\t').next()?));
        let common = git_dir.join(read(git_dir.join("commondir")).trim());
        for (ids, what) in read(common.join("logs/refs/stash")).lines().filter_map(|line| line.split_once('\t')) {
            let Some((on, _)) = what.strip_prefix("WIP on ").or(what.strip_prefix("On ")).and_then(|rest| rest.split_once(':')) else { continue };
            // 옛 git 은 브랜치 이름의 마지막 마디만 적는다.
            let here = match on {
                // 이 워크트리가 브랜치를 떠난 적이 없으면 사용자가 자기 폴더에서 치운 것이다.
                "(no branch)" => places.keys().any(|p| is_id(p)),
                // `origin/main` 을 꺼내 본 것은 사용자의 `main` 과 상관없다.
                _ => places.keys().chain([&branch]).any(|p| *p == on || p.rsplit('/').next() == Some(on) && tip_of(p).is_some()),
            };
            let Some(id) = ids.split(' ').nth(1).filter(|_| here && made_at(ids) >= born) else { continue };
            // 다른 곳에서 치운 것이면 이 워크트리가 거친 커밋 위에 있지 않다.
            if !rev_parse(wt, &format!("{id}^1")).is_some_and(|base| been.contains(base.as_str())) {
                continue;
            }
            // 새 파일은 셋째 부모에 따로 있어 병합 결과로는 보이지 않는다.
            if rev_parse(wt, &format!("{id}^3")).is_some() || !brings_nothing(wt, branch, id) {
                // 숫자뿐인 번호는 git 이 `stash@{n}` 으로 읽는다.
                let len = id.find(|c: char| c.is_ascii_alphabetic()).map_or(id.len(), |at| (at + 1).max(12));
                left.push(format!("{STASH}{}", &id[..len]));
            }
        }
        left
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
    /// 일한 폴더. 끝난 뒤 지웠으면 빈 글이다.
    pub worktree_path: String,
    /// 바꾼 것을 담은 브랜치. 바꾼 것이 없으면 빈 글이다.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub branch: String,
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
            branch: String::new(),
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
