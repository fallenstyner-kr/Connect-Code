import { execFile } from "node:child_process";
import { mkdir, readdir, readFile, realpath, rm, writeFile } from "node:fs/promises";
import { existsSync } from "node:fs";
import * as path from "node:path";
import { LOGS_DIR_NAME } from "./ExecutionLogStore.js";
import { workspaceStatePaths } from "./WorkspaceDataPaths.js";
import type { ParallelAgentTask } from "./ParallelAgentCoordinator.js";

export interface WorktreeResult {
  path: string;
  branchName: string;
  stdout: string;
  stderr: string;
  /** True when create()/remove() used the non-git directory fallback rather than git worktree commands. */
  nonGitFallback?: boolean;
}

export interface WorktreeManagerOptions {
  /**
   * When true and the workspace is not a git repository, create()/remove() use
   * plain directory operations under `.connect-code/worktrees` instead of git
   * worktree commands. The caller is responsible for surfacing the limitation
   * (no auto-merge) to the user.
   */
  allowNonGit?: boolean;
}

export class WorktreeManager {
  constructor(private readonly workspaceRoot: string, private readonly options: WorktreeManagerOptions = {}) {}

  async create(task: ParallelAgentTask): Promise<WorktreeResult> {
    const worktreePath = this.safeWorktreePath(task.worktreePath);
    // 옛 위치(작업공간 안)는 병합 · 정리에만 허용한다 — 1.7.x 작업 기록을 되살려 다시 만들면 작업공간에 폴더가 생긴다 (독립 검토 M-1).
    const legacy = path.relative(path.resolve(this.workspaceRoot, ".connect-code", "worktrees"), worktreePath);
    if (legacy.split(/[\\/]/)[0] !== ".." && !path.isAbsolute(legacy)) {
      throw new Error("this task was created by an earlier version inside the workspace; start it again so its worktree is created in the CONNECT Code data folder");
    }
    const useGit = await this.useGit();
    await this.verifyManagedRoot();
    // 1.8.0: 워크트리는 중앙 데이터 폴더 아래에 만든다 — 작업공간에는 `.connect-code/` 도 `.gitignore` 도 만들지 않는다.
    const managedRootExisted = existsSync(path.dirname(worktreePath));
    await mkdir(path.dirname(worktreePath), { recursive: true });
    if (!useGit) {
      // Non-git fallback: create an empty managed directory. Concurrent edits are
      // isolated by directory, not by git ref — callers must communicate that no
      // automatic merge will happen.
      await mkdir(worktreePath, { recursive: true });
      return { path: worktreePath, branchName: task.branchName, stdout: "", stderr: "non-git fallback: created empty directory", nonGitFallback: true };
    }
    // A freshly `git init`'d repo has no commits, so `git worktree add` has no base ref and fails.
    // Ensure a base commit exists before creating worktrees.
    await this.ensureBaseCommit();
    // Make worktree creation idempotent across retries: a prior failed attempt can leave a stale
    // directory and/or worktree registration and the branch already created. Clear the directory,
    // prune stale registrations, and use -B (reset/reuse branch) so retrying the same task — which
    // derives the branch/path from the task title — does not fail on "already exists".
    // 지난 시도(강제 종료 · 실패)가 남긴 **이 경로의** 등록을 먼저 거둔다. `--lock` 된 등록은 prune 이 지우지 않아, 놔두면 아래 add 가
    // "already used by worktree" 로 실패한다(git 2.x 실측, 2026-11-12 독립 검토 H-1). 폴더가 없어도 unlock → remove --force 는 등록을 지운다.
    await runGit(this.workspaceRoot, ["worktree", "unlock", worktreePath]).catch(() => undefined);
    await runGit(this.workspaceRoot, ["worktree", "remove", "--force", worktreePath]).catch(() => undefined);
    await rm(worktreePath, { recursive: true, force: true }).catch(() => undefined);
    // prune 은 중앙 폴더가 잠깐 없을 때(홈 오프라인 · 드라이브 분리) 살아 있는 워크트리의 등록을 지우고, 그것은
    // 복구되지 않는다(S0 실측). 그래서 관리 루트가 이미 있을 때만 정리하고, 새 워크트리는 `--lock` 으로 지킨다.
    if (managedRootExisted) await runGit(this.workspaceRoot, ["worktree", "prune"]).catch(() => undefined);
    const result = await runGit(this.workspaceRoot, ["worktree", "add", "--lock", "--reason", "connect-code managed worktree", "-B", task.branchName, worktreePath, "HEAD"]);
    return { path: worktreePath, branchName: task.branchName, stdout: result.stdout, stderr: result.stderr };
  }

  /** Create an initial commit when the repo has none, so worktrees have a base ref to branch from.
   * Inline config makes the commit succeed even when the user has no global git identity, has
   * commit.gpgsign=true without a usable key, or has failing commit hooks. Verifies HEAD exists
   * afterward and fails loudly (instead of letting a confusing "invalid reference HEAD" surface
   * from `git worktree add`). */
  private async ensureBaseCommit(): Promise<void> {
    const head = await runGit(this.workspaceRoot, ["rev-parse", "--verify", "HEAD"]).catch(() => null);
    if (head && head.stdout.trim().length > 0) return;
    // Create an EMPTY base commit only. Never `git add -A` here: this runs inside delegation/agent
    // flows without a bash permission gate, so staging the user's dirty/untracked files (secrets,
    // local artifacts, unfinished work) into git history would be an unapproved, surprising side
    // effect. The worktree just needs a base ref to branch from — an empty commit suffices.
    await runGit(this.workspaceRoot, [
      "-c", "user.email=connect-code@local",
      "-c", "user.name=CONNECT Code",
      "-c", "commit.gpgsign=false",
      "-c", `core.hooksPath=${disabledHooksPath()}`,
      "commit", "--allow-empty", "-m", "chore: connect-code initial commit (worktree base)",
    ]).catch(() => undefined);
    const verify = await runGit(this.workspaceRoot, ["rev-parse", "--verify", "HEAD"]).catch(() => null);
    if (!verify || verify.stdout.trim().length === 0) {
      throw new Error(`Could not create an initial git commit to base worktrees on in ${this.workspaceRoot}. Check git identity (user.name/email), commit hooks, or signing config.`);
    }
  }

  /**
   * `purge`: 이 작업이 **남길 것이 없을 때** 쓴다 (32회차 R32-2).
   *
   * 기본 삭제는 `git worktree remove` 뿐이고, 그것은 미추적 파일이 있으면 거부한다.
   * 그 엄격함은 **사용자가 직접 정리를 요청한 경로**(`/agents cleanup`)에 맞다 — 거기서는
   * 거절이 "안에 작업이 있다" 는 안전망이다.
   *
   * 문제는 실패한 작업의 자동 정리였다. 실측(2026-09-01):
   *
   *   fatal: '...' contains modified or untracked files, use --force to delete it
   *
   * 거부의 원인이 **이 앱이 스스로 넣은 발판**이다 — `prepare`/`execute` 가 worktree 안에
   * `OBJECTIVE.md` · `agent-output.txt` · `agents.json` · undo 블롭을 쓴다. 그래서 실패한
   * 위임마다 worktree 와 `connect-agent/*` 브랜치가 남았고, 호출부의 `.catch(() => undefined)`
   * 가 그 사실을 삼켜 아무도 몰랐다(앱을 닫아도 다시 켜도 남는다).
   *
   * `purge` 는 그 갈래에만 쓴다. 브랜치까지 지우는 이유는 실패한 작업의 브랜치에는 지킬
   * 커밋이 없기 때문이고, 성공한 작업은 애초에 이 함수에 오지 않는다(`finalize` 가 먼저
   * 반환한다 — 산출물이 병합될 때까지 남아야 한다).
   */
  async remove(task: ParallelAgentTask, options: { purge?: boolean } = {}): Promise<WorktreeResult> {
    const worktreePath = this.safeWorktreePath(task.worktreePath);
    const useGit = await this.useGit();
    if (!useGit) {
      // Mirror create()'s fallback: recursively delete the managed directory. Force=true
      // tolerates missing paths so cleanup remains idempotent.
      await rm(worktreePath, { recursive: true, force: true });
      return { path: worktreePath, branchName: task.branchName, stdout: "", stderr: "non-git fallback: removed directory", nonGitFallback: true };
    }
    // `--lock` 으로 만든 워크트리는 잠금을 풀어야 지워진다. 1.7.x 가 만든 것은 잠겨 있지 않아 unlock 이 실패한다 — 무시한다.
    await runGit(this.workspaceRoot, ["worktree", "unlock", worktreePath]).catch(() => undefined);
    const result = await runGit(
      this.workspaceRoot,
      options.purge ? ["worktree", "remove", "--force", worktreePath] : ["worktree", "remove", worktreePath],
    );
    if (options.purge) await this.deleteManagedBranch(task.branchName);
    return { path: worktreePath, branchName: task.branchName, stdout: result.stdout, stderr: result.stderr };
  }

  /**
   * 이 관리자가 만든 브랜치만 지운다 (32회차 R32-2).
   *
   * `create()` 가 `-B ${task.branchName}` 로 만든 것이 대상이다. 이름은 작업 저장소에서
   * 오므로 **접두사를 확인한다** — `execFile`(`shell: false`)이라 주입은 불가능하지만
   * `--all` 같은 값이 플래그로 읽히는 것은 별개 문제이고, 애초에 남의 브랜치를 지울 이유가
   * 없다. 지우지 못해도 조용히 넘어간다: worktree 정리가 본래 목적이고, 브랜치가 남는
   * 것은 그보다 가벼운 흔적이다.
   */
  private async deleteManagedBranch(branchName: string | undefined): Promise<void> {
    if (!branchName || !branchName.startsWith("connect-agent/") || branchName.includes("\0")) return;
    await runGit(this.workspaceRoot, ["branch", "-D", "--", branchName]).catch(() => undefined);
  }

  safeWorktreePath(value: string): string {
    if (!value || value.includes("\0")) throw new Error("worktree path is required");
    const resolved = path.resolve(this.workspaceRoot, value);
    // 허용 루트는 둘이다: 중앙 데이터 폴더의 worktrees(1.8.0 부터 새로 만드는 곳)와, 1.7.x 가 작업공간 안에
    // 만든 옛 위치(기존 작업 기록의 병합 · 정리용 — 새로 만드는 호출부는 중앙 경로만 넘긴다).
    const roots = [workspaceStatePaths(this.workspaceRoot).worktrees, path.resolve(this.workspaceRoot, ".connect-code", "worktrees")];
    const relatives = roots.map((root) => path.relative(root, resolved));
    // Reject the managed root itself: a corrupt/external task store pointing at the root would make
    // fallback cleanup recursively delete every worktree. Only non-empty child paths are valid.
    if (relatives.some((relative) => relative === "")) {
      throw new Error("worktree path must be a child of the managed worktrees folder, not the root itself");
    }
    if (!relatives.some((relative) => relative.split(/[\\/]/)[0] !== ".." && !path.isAbsolute(relative))) {
      throw new Error("worktree path must stay under the managed worktrees folder");
    }
    return resolved;
  }

  private async verifyManagedRoot(): Promise<void> {
    const workspaceReal = await realpath(this.workspaceRoot).catch(() => path.resolve(this.workspaceRoot));
    const normalizedRoot = workspaceReal.replace(/[\\/]$/, "");
    for (const segment of [".connect-code", path.join(".connect-code", "worktrees")]) {
      const candidate = path.join(this.workspaceRoot, segment);
      const candidateReal = await realpath(candidate).catch(() => null);
      if (candidateReal === null) continue;
      if (!(candidateReal === normalizedRoot || candidateReal.startsWith(normalizedRoot + path.sep))) {
        throw new Error(`managed worktree root escapes workspace via symlink: ${candidate}`);
      }
    }
  }

  private async useGit(): Promise<boolean> {
    const result = await runGit(this.workspaceRoot, ["rev-parse", "--show-toplevel"]).catch(() => null);
    if (result && result.stdout.trim().length > 0) return true;
    // Explicit opt-in to the directory fallback: honor it without creating a .git.
    if (this.options.allowNonGit) return false;
    // Plan 64 (RC-1/RC-2): a non-git workspace previously THREW here, which deadlocked MULTI-EDIT mode
    // (the orchestrator can neither edit directly nor delegate, and the LLM-driven `git init` bash
    // bootstrap is fragile — it failed silently on Windows when bundled with POSIX commands). Bootstrap
    // the repo deterministically instead: `git init`, then proceed on the git path (create() calls
    // ensureBaseCommit() for the empty repo). If git itself is unavailable, fall back to the non-git
    // directory mode rather than hard-failing — either way the orchestrator is never stuck.
    const init = await runGit(this.workspaceRoot, ["init"]).then(() => true).catch(() => false);
    if (init) {
      const verify = await runGit(this.workspaceRoot, ["rev-parse", "--show-toplevel"]).catch(() => null);
      if (verify && verify.stdout.trim().length > 0) return true;
    }
    return false;
  }
}

/** L-02: A non-existent hooks path disables git hooks portably. On POSIX `/dev/null` works; on
 * Windows it is not reliable, so use a path that cannot exist as a directory on either platform. */
export function disabledHooksPath(): string {
  return process.platform === "win32" ? "NUL" : "/dev/null";
}

/**
 * Plan 89: write `.connect-code/.gitignore` containing `*` so git ignores the ENTIRE runtime dir
 * (worktrees with embedded git, logs, undo blobs, sessions) regardless of the workspace root's own
 * .gitignore — which a freshly `git init`'d user workspace does not have. Without this, an
 * orchestrator- or LLM-run `git add .` stages `.connect-code/worktrees/*` as embedded repositories
 * ("warning: adding embedded git repository"), corrupting later merge/stash. A self-ignoring
 * `.gitignore` inside the dir is the most robust form: it needs no edit to the user's root .gitignore
 * and survives even when the dir is created after `git init`. Idempotent (fixed content) and
 * best-effort (never throws — a gitignore write must not break worktree creation). */
export async function ensureConnectCodeGitignore(workspaceRoot: string): Promise<void> {
  try {
    const dir = path.join(workspaceRoot, ".connect-code");
    await mkdir(dir, { recursive: true });
    await writeFile(
      path.join(dir, ".gitignore"),
      "# Managed by CONNECT Code — runtime state (worktrees, logs, sessions, undo) is never committed.\n*\n",
    );
  } catch {
    // best-effort: a failed gitignore write must not abort worktree creation.
  }
}

// Plan 93: matches a root .gitignore line that already ignores the WHOLE .connect-code directory
// (as opposed to a narrower sub-path such as ".connect-code/logs/"), with or without leading/trailing
// slashes.
const CONNECT_CODE_WHOLE_DIR_RE = /^\/?\.connect-code\/?$/;

/** Matches a line that already ignores the whole execution-log directory. */
const LOGS_DIR_RE = new RegExp(`^/?${LOGS_DIR_NAME}/?$`);

/**
 * 설정에서 온 경로를 `.gitignore` 한 줄로 쓸 수 있을 때만 그 줄을 돌려준다 (사용자 결정 D).
 *
 * `.gitignore`는 사용자 소유 파일이고 이 함수의 입력은 설정값이다. 검증 없이 이어붙이면
 * 설정 한 줄로 임의의 무시 규칙을 남의 저장소에 심을 수 있다 — `*`는 저장소 전체를,
 * `!`는 앞선 규칙을 뒤집고, `../`는 작업공간 밖을 가리킨다.
 *
 * 통과 조건: 작업공간 안의 평범한 상대 경로. 절대 경로·상위 이동·glob 메타문자·주석 표시·
 * 줄바꿈은 전부 거부한다. 거부하면 `undefined`이고, 호출부는 그 줄을 그냥 쓰지 않는다
 * (조용히 무시하는 것이 맞다 — 기억 로그 경로가 특이하다는 이유로 실행이 멈추면 안 된다).
 */
function safeGitignoreEntry(value: string | undefined): string | undefined {
  if (!value) return undefined;
  const trimmed = value.trim();
  if (trimmed.length === 0 || trimmed.length > 200) return undefined;
  if (/[\r\n]/.test(trimmed)) return undefined;
  // glob·부정·주석은 규칙의 의미를 바꾼다. 경로 하나만 받는다.
  if (/[*?\[\]!#]/.test(trimmed)) return undefined;
  if (path.isAbsolute(trimmed) || /^[A-Za-z]:/.test(trimmed)) return undefined;
  const normalized = trimmed.replace(/\\/g, "/");
  if (normalized.startsWith("/") || normalized.split("/").includes("..")) return undefined;
  return normalized;
}

/**
 * Plan 93: ensure the WORKSPACE ROOT `.gitignore` (the file every dev/tool actually looks at) also
 * mandatorily ignores `.connect-code/`, on top of the self-ignoring nested `.gitignore` from
 * `ensureConnectCodeGitignore()`. The nested file alone misses two real cases observed in the
 * CONNECT-Code project's own workspace: (1) every store under `.connect-code/` (sessions, plans,
 * workflows, undo, checkpoints — see `localFallbackPath`) writes on ordinary single-agent runs, long
 * before `ensureConnectCodeGitignore()` ever fires (it was only called from `WorktreeManager.create()`,
 * i.e. multi-agent worktree creation), so those files got committed before any nested guard existed;
 * (2) some tooling only reads the root `.gitignore` and never descends into nested ones. Idempotent:
 * a no-op if a whole-directory entry (`.connect-code`, `.connect-code/`, `/.connect-code`,
 * `/.connect-code/`) is already present anywhere in the file; otherwise appends one. Creates the file
 * if it doesn't exist yet. Best-effort — a failed write must never abort the caller. */
export async function ensureRootGitignoreEntry(workspaceRoot: string, memoryLogPath?: string): Promise<void> {
  try {
    const gitignorePath = path.join(workspaceRoot, ".gitignore");
    const existing = await readFile(gitignorePath, "utf8").catch(() => undefined);
    const lines = existing === undefined ? [] : existing.split(/\r?\n/).map((line) => line.trim());
    const needsRuntime = !lines.some((line) => CONNECT_CODE_WHOLE_DIR_RE.test(line));
    /*
     * `LOG/` is checked independently of `.connect-code/` (2026-08-09).
     *
     * Logs moved out of the runtime directory into a plainly named top-level
     * folder, so the existing whole-directory entry no longer covers them. An
     * existing workspace already has the `.connect-code/` line and would take
     * the early return — leaving `LOG/` untracked-but-not-ignored and offering
     * a day of execution logs at the next `git add .`. Checking the two
     * separately is what makes this correct on a workspace bootstrapped before
     * the move, which is every workspace that already exists.
     */
    const needsLogs = !lines.some((line) => LOGS_DIR_RE.test(line));
    /*
     * 세 번째 줄: 기억 로그 (2026-08-24 사용자 결정 D).
     *
     * 이 앱이 프로젝트 루트에 만드는 파일은 셋인데 오래도록 둘만 덮었다. 셋째인 `memory.md`에는
     * 실행마다의 프로필과 **프롬프트 원문 발췌**, 실패 사유가 들어간다 — `git add .` 한 번이면
     * 사용자 저장소로 들어간다. 9회차 C-6은 "사용자 대신 결정하지 않는다"며 경고만 하기로 했고,
     * 이번에 사용자가 그 결정을 뒤집었다.
     *
     * **이미 추적 중인 파일은 영향을 받지 않는다.** git은 tracked 파일에 대해 `.gitignore`를
     * 보지 않으므로, 이 저장소처럼 `memory.md`를 일부러 커밋해 온 곳에서는 아무것도 바뀌지
     * 않는다. 새 작업공간에서만 실수로 커밋되는 것을 막는다.
     *
     * 경로는 설정 가능하므로(`memory.longTerm.path`) 하드코딩하지 않고 호출부가 넘긴다.
     * 넘어온 값은 **검증한다** — `.gitignore`는 사용자 소유 파일이고, 여기에 무엇이든 적을 수
     * 있게 두면 설정 한 줄로 임의의 패턴(`*`, `!`, `../`)을 남의 저장소 무시 규칙에 심을 수
     * 있다. 작업공간 안의 평범한 상대 경로만 통과시킨다.
     */
    const memoryEntry = safeGitignoreEntry(memoryLogPath);
    const needsMemory = memoryEntry !== undefined && !lines.some((line) => line === memoryEntry || line === `/${memoryEntry}`);
    if (!needsRuntime && !needsLogs && !needsMemory) return;

    const parts: string[] = [];
    if (needsRuntime) {
      parts.push("# Managed by CONNECT Code — runtime state (sessions, plans, workflows, undo) must never be committed.\n.connect-code/\n");
    }
    if (needsLogs) {
      parts.push(`# Managed by CONNECT Code — execution logs.\n${LOGS_DIR_NAME}/\n`);
    }
    if (needsMemory) {
      parts.push(`# Managed by CONNECT Code — memory log; it records prompt excerpts.\n${memoryEntry}\n`);
    }
    const block = parts.join("");

    if (existing === undefined) {
      await writeFile(gitignorePath, block);
      return;
    }
    const base = existing.endsWith("\n") ? existing : `${existing}\n`;
    await writeFile(gitignorePath, `${base}\n${block}`);
  } catch {
    // best-effort: a failed gitignore write must not abort the caller.
  }
}

/** True when `workspaceRoot` is inside a git working tree. Best-effort; false when git is missing. */
export async function isGitRepository(workspaceRoot: string): Promise<boolean> {
  const r = await runGit(workspaceRoot, ["rev-parse", "--show-toplevel"]).catch(() => null);
  return !!r && r.stdout.trim().length > 0;
}

/**
 * Plan 65 (RA-1): true when launching sub-agents would give them worktrees with NO source to work
 * from, so MULTI-EDIT mode (direct edits denied, all work delegated) would deadlock. Three cases:
 *   - non-git workspace → worktrees get an empty auto-init'd base,
 *   - git repo with no commit yet (HEAD-less),
 *   - git repo whose HEAD tracks zero files (e.g. only the empty base commit ensureBaseCommit makes).
 * In all of these a single agent editing the workspace directly (EDIT mode) is the working path, so
 * the plan/autopilot orchestrator downgrades MULTI-EDIT → EDIT for the run. A repo with any tracked
 * file returns false (real multi-edit delegation is viable and must be preserved).
 */
export async function workspaceLacksCommittedSource(workspaceRoot: string): Promise<boolean> {
  const top = await runGit(workspaceRoot, ["rev-parse", "--show-toplevel"]).catch(() => null);
  if (!top || top.stdout.trim().length === 0) return true; // non-git → no committed source
  const head = await runGit(workspaceRoot, ["rev-parse", "--verify", "HEAD"]).catch(() => null);
  if (!head || head.stdout.trim().length === 0) return true; // git but no commit yet
  const tracked = await runGit(workspaceRoot, ["ls-files"]).catch(() => null);
  const trackedCount = tracked ? tracked.stdout.split("\n").filter((l) => l.trim().length > 0).length : 0;
  return trackedCount === 0;
}

export interface WorktreeSourcePreflight {
  /** false when launching sub-agents would give them empty worktrees (no committed source). */
  ok: boolean;
  reason?: "empty-head-with-untracked" | "nested-repository";
  /** Sample of untracked files the worktree would be missing (for the user-facing message). */
  untrackedSample?: string[];
  message?: string;
}

/**
 * Detect the "nothing committed" trap before launching sub-agents: worktrees branch from HEAD
 * (WorktreeManager.create uses `git worktree add … HEAD`), so if the repo's HEAD has zero tracked
 * files while the working tree holds untracked source, every sub-agent gets an empty worktree and
 * flails looking for files that aren't there. Returns ok:false only for that high-confidence case;
 * a genuinely empty workspace (no untracked files) stays ok:true since creating files from scratch
 * is legitimate.
 *
 * Plan 106 (R-3): a genuinely non-git workspace hits the SAME trap, not a different one —
 * WorktreeManager.useGit() bootstraps it with `git init`, then ensureBaseCommit() deliberately
 * creates an EMPTY commit (never `git add -A`s the user's files, to avoid silently staging
 * secrets/dirty work), and worktrees branch from that empty HEAD. `/plan-execute` and `/goal`
 * are protected by workspaceLacksCommittedSource() downgrading MULTI-EDIT→EDIT before this ever
 * runs, but a model calling `multi_agent`/`delegate_task` directly bypasses that mode-level
 * check and only goes through this preflight — so non-git can no longer short-circuit ok:true
 * without checking for real source first.
 */
export async function checkWorktreeSourcePreflight(workspaceRoot: string): Promise<WorktreeSourcePreflight> {
  const top = await runGit(workspaceRoot, ["rev-parse", "--show-toplevel"]).catch(() => null);
  const isGit = !!top && top.stdout.trim().length > 0;
  /*
   * 연 폴더가 **다른 저장소의 하위 폴더**인가 (75회차 C).
   *
   * 이 파일의 모든 `--show-toplevel` 호출은 결과를 "여기가 git 안인가" 라는 **불리언**으로만
   * 썼다. 그래서 모노레포의 하위 폴더를 열면 — 흔한 사용이다 — 위임이 조용히 **부모 저장소**를
   * 대상으로 돈다. 격리 픽스처로 실측했다(2026-09-05):
   *
   *     작업공간   parent/apps/child
   *     분기       connect-agent/…            → 부모 저장소에 생성
   *     워크트리    부모 저장소에 등록,   내용은 README.md·apps/ … 저장소 전체
   *
   * 결과는 셋이다. 하위 에이전트가 **연 작업공간 밖의 파일**을 보고 고칠 수 있고(write_scope 가
   * 지키려는 경계보다 넓다), 커밋이 사용자가 열지 않은 저장소의 분기로 들어가며, 그 저장소에
   * `connect-agent/*` 분기와 워크트리 등록이 쌓인다.
   *
   * 막는 것은 **위임뿐**이다. 같은 폴더에서 EDIT 모드로 직접 고치는 것은 종전대로 된다 —
   * 아래 `empty-head-with-untracked` 가 같은 형태로 안내하는 것과 같은 판단이다.
   */
  if (isGit) {
    const toplevel = await realpath(top!.stdout.trim()).catch(() => top!.stdout.trim());
    const opened = await realpath(workspaceRoot).catch(() => workspaceRoot);
    if (!samePath(toplevel, opened)) {
      return {
        ok: false,
        reason: "nested-repository",
        message: `The opened folder is inside a larger git repository (repository root: ${toplevel}). ` +
          `Sub-agents run in git worktrees of that enclosing repository, so they would branch it (creating connect-agent/* branches there), ` +
          `their worktrees would contain the WHOLE repository — not just this folder — and their commits would land in a repository you did not open. ` +
          `Open the repository root instead, or use EDIT mode (single agent, direct edits — no worktrees) for this folder.`,
      };
    }
  }
  if (isGit) {
    const head = await runGit(workspaceRoot, ["rev-parse", "--verify", "HEAD"]).catch(() => null);
    if (head && head.stdout.trim().length > 0) {
      const tracked = await runGit(workspaceRoot, ["ls-files"]).catch(() => null);
      const trackedCount = tracked ? tracked.stdout.split("\n").filter((l) => l.trim().length > 0).length : 0;
      if (trackedCount > 0) return { ok: true };
    }
  }
  // Reached for: non-git workspace, OR git-but-headless, OR git-with-zero-tracked-files. All three
  // end up branching sub-agent worktrees from an effectively empty HEAD, so they share one check.
  const untrackedFiles = isGit
    ? await listGitUntracked(workspaceRoot)
    : await listPlainWorkspaceFiles(workspaceRoot);
  if (untrackedFiles.length === 0) return { ok: true };
  return {
    ok: false,
    reason: "empty-head-with-untracked",
    untrackedSample: untrackedFiles.slice(0, 10),
    message: isGit
      ? `The workspace has no committed files (git HEAD tracks 0 files) but ${untrackedFiles.length} untracked file(s) exist. ` +
        `Sub-agents run in git worktrees branched from HEAD, so they would each get an EMPTY worktree and cannot see your source. ` +
        `Commit the source first ("git add -A && git commit -m ..."), or use EDIT mode (single agent, direct edits — no worktrees) for this workspace.`
      : `This workspace is not a git repository, but ${untrackedFiles.length} file(s) already exist here. ` +
        `Sub-agents run in git worktrees; a non-git workspace gets bootstrapped with an EMPTY base commit (your existing files are never auto-staged), ` +
        `so each sub-agent would get an EMPTY worktree and cannot see your source. ` +
        `Run "git init && git add -A && git commit -m ..." first, or use EDIT mode (single agent, direct edits — no worktrees) for this workspace.`,
  };
}

/**
 * 두 경로가 같은 자리를 가리키는가.
 *
 * git 은 `--show-toplevel` 을 항상 슬래시로 돌려주고, Windows 는 드라이브 문자의 대소문자가
 * 호출 경로에 따라 갈린다. 문자열 비교로는 같은 폴더가 다르게 보여 **정상 저장소를 중첩으로
 * 오판**하게 되므로, 구분자와 대소문자를 맞춘 뒤 비교한다.
 */
function samePath(a: string, b: string): boolean {
  const normalize = (value: string): string => {
    const resolved = path.resolve(value).replace(/[\/]+$/, "");
    return process.platform === "win32" ? resolved.toLowerCase() : resolved;
  };
  return normalize(a) === normalize(b);
}

async function listGitUntracked(workspaceRoot: string): Promise<string[]> {
  const untracked = await runGit(workspaceRoot, ["ls-files", "--others", "--exclude-standard"]).catch(() => null);
  return (untracked?.stdout ?? "")
    .split("\n")
    .map((l) => l.trim())
    .filter((l) => l.length > 0 && !l.startsWith(".connect-code/"));
}

const PLAIN_SCAN_IGNORED = new Set([".git", ".connect-code", "node_modules"]);

/** Shallow, best-effort file listing for a non-git workspace (git ls-files is unusable pre-init). */
async function listPlainWorkspaceFiles(workspaceRoot: string): Promise<string[]> {
  const entries = await readdir(workspaceRoot, { withFileTypes: true }).catch(() => []);
  return entries
    .filter((entry) => !PLAIN_SCAN_IGNORED.has(entry.name))
    .map((entry) => (entry.isDirectory() ? `${entry.name}/` : entry.name))
    .slice(0, 50);
}

function runGit(cwd: string, args: string[]): Promise<{ stdout: string; stderr: string }> {
  return new Promise((resolve, reject) => {
    // core.longpaths: 중앙 경로는 작업공간 안보다 길다 — 켜지 않으면 Windows 에서 약 260자를 넘는 워크트리 생성이 실패한다(S0 실측).
    execFile("git", ["-c", "core.longpaths=true", ...args], { cwd, timeout: 120000, maxBuffer: 1024 * 1024, shell: false }, (error, stdout, stderr) => {
      if (error) {
        reject(new Error(`${error.message}\n${stderr}`.trim(), { cause: error }));
        return;
      }
      resolve({ stdout, stderr });
    });
  });
}
