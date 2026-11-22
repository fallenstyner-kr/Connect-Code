import { execFile } from "node:child_process";
import { existsSync } from "node:fs";
import { readFile, readdir } from "node:fs/promises";
import * as path from "node:path";

/**
 * 이 작업공간에 남은 하위 작업 worktree 목록 — **읽기 전용** (4차 QA Q4-33, 2026-11-15 사용자 결정: `/storage status` 에 목록만 보인다).
 *
 * 중앙 데이터 폴더의 `worktrees/` 아래 항목마다 이름 · 브랜치 · 작업 기록상 상태 · 병합 여부 · 잠금 여부를 모은다. 아무것도 지우거나 바꾸지 않는다 —
 * 정리는 사용자가 안내한 git 명령으로 직접 한다(`/storage` 에 삭제 명령을 두지 않는다는 사용자 결정). git 호출마다 시간 제한을 두고, 판정이 실패하면
 * "확인 못 함"(`unknown`)이다. git 저장소가 아니거나 `worktrees/` 폴더가 없으면 `undefined`(줄을 생략한다).
 *
 * 로그 계약: 아무것도 기록하지 않는다(읽기 명령).
 */

/** 항목 상한 — 넘으면 "외 N개". */
export const WORKTREE_REPORT_LIMIT = 20;
/** git 호출 하나의 상한. */
const GIT_TIMEOUT_MS = 5_000;
/**
 * 동시에 읽는 worktree 수의 상한(R183-03). 항목마다 git 을 둘(병합 · 변경 여부) 부르므로 동시에 떠 있는 git 프로세스는 이 값의 두 배까지다.
 * 예전에는 모두 순차라 worktree 당 약 3초(Windows 의 프로세스 생성 비용)가 걸렸다. 상한을 두는 것은 worktree 가 많을 때 프로세스가 한꺼번에 몰리지 않게 하려는 것이다.
 */
export const WORKTREE_GIT_CONCURRENCY = 4;

export type WorktreeTaskStatus = "completed" | "failed" | "cancelled" | "running" | "unknown";
export type WorktreeMergeState = { kind: "merged" } | { kind: "unmerged"; commits: number } | { kind: "unknown" };
/** 시간 제한에 걸려 못 읽은 칸 — `list`(브랜치 · 잠금 · 그에 딸린 병합 · 변경 여부 전부), `merge`, `changes`. */
export type WorktreeTimedOut = "list" | "merge" | "changes";

export interface WorktreeEntry {
  name: string;
  path: string;
  branch?: string;
  status: WorktreeTaskStatus;
  merge: WorktreeMergeState;
  /** 커밋 안 된 변경이 있는가(`undefined` — 확인 못 함). */
  dirty?: boolean;
  /** git 에 잠금으로 등록됐는가(`undefined` — 확인 못 함). */
  locked?: boolean;
  /** 시간 초과 때문에 "확인 못 함" 인 칸(그 밖의 이유로 못 읽은 칸은 여기에 없다). */
  timedOut?: WorktreeTimedOut[];
}

export interface WorktreeReport {
  entries: WorktreeEntry[];
  /** 상한 뒤에 더 있는 항목 수. */
  more: number;
}

export interface GitResult {
  ok: boolean;
  stdout?: string;
  /** 시간 제한으로 끊겼다. */
  timedOut?: boolean;
}
/** git 한 번 실행 — 시험이 가짜로 바꿀 수 있게 열어 둔다. 던지지 않는다. */
export type GitRunner = (cwd: string, args: string[]) => Promise<GitResult>;

const runGit: GitRunner = (cwd, args) =>
  new Promise((resolve) => {
    execFile("git", ["-c", "core.longpaths=true", ...args], { cwd, timeout: GIT_TIMEOUT_MS, maxBuffer: 1024 * 1024, shell: false }, (error, stdout) => {
      if (!error) return resolve({ ok: true, stdout: String(stdout) });
      resolve({ ok: false, timedOut: (error as { killed?: boolean }).killed === true });
    });
  });

/** 항목을 `limit` 개씩 동시에 처리한다. 결과 순서는 입력 순서다. */
async function mapLimited<T, R>(items: T[], limit: number, work: (item: T) => Promise<R>): Promise<R[]> {
  const results = new Array<R>(items.length);
  let next = 0;
  const lane = async (): Promise<void> => {
    while (next < items.length) {
      const index = next++;
      results[index] = await work(items[index]!);
    }
  };
  await Promise.all(Array.from({ length: Math.min(limit, items.length) }, lane));
  return results;
}

function samePath(a: string, b: string): boolean {
  const fold = (value: string) => {
    const resolved = path.resolve(value).replace(/[\\/]+$/, "");
    return process.platform === "win32" ? resolved.toLowerCase() : resolved;
  };
  return fold(a) === fold(b);
}

/** `git worktree list --porcelain` — 경로별 브랜치 · 잠금. */
function parsePorcelain(text: string): Array<{ path: string; branch?: string; locked: boolean }> {
  const out: Array<{ path: string; branch?: string; locked: boolean }> = [];
  let current: { path: string; branch?: string; locked: boolean } | undefined;
  for (const line of text.split(/\r?\n/)) {
    if (line.startsWith("worktree ")) {
      current = { path: line.slice("worktree ".length), locked: false };
      out.push(current);
    } else if (current && line.startsWith("branch ")) {
      current.branch = line.slice("branch ".length).replace(/^refs\/heads\//, "");
    } else if (current && (line === "locked" || line.startsWith("locked "))) {
      current.locked = true;
    }
  }
  return out;
}

function statusOf(raw: unknown): WorktreeTaskStatus {
  if (raw === "completed" || raw === "worktree_ready") return "completed";
  if (raw === "failed" || raw === "cancelled") return raw;
  if (raw === "running" || raw === "pending") return "running";
  return "unknown";
}

async function taskStatuses(agentsFile: string | undefined): Promise<Array<{ worktreePath: string; status: WorktreeTaskStatus }>> {
  if (!agentsFile) return [];
  try {
    const parsed = JSON.parse(await readFile(agentsFile, "utf8")) as unknown;
    if (!Array.isArray(parsed)) return [];
    return parsed
      .filter((item): item is { worktreePath: string; status?: unknown } => typeof (item as { worktreePath?: unknown })?.worktreePath === "string" && (item as { worktreePath: string }).worktreePath.length > 0)
      .map((item) => ({ worktreePath: item.worktreePath, status: statusOf(item.status) }));
  } catch {
    return [];
  }
}

/** 남은 worktree 목록. git 이 아니거나 `worktrees/` 가 없으면 `undefined`. 던지지 않는다. */
export async function listManagedWorktrees(workspaceRoot: string, worktreesDir: string, agentsFile?: string, limit: number = WORKTREE_REPORT_LIMIT, git: GitRunner = runGit): Promise<WorktreeReport | undefined> {
  if (!existsSync(worktreesDir)) return undefined;
  // 값싼 폴더 목록을 먼저 본다 — 비어 있으면 git 을 한 번도 띄우지 않는다.
  const names = (await readdir(worktreesDir, { withFileTypes: true }).catch(() => [])).filter((entry) => entry.isDirectory()).map((entry) => entry.name).sort();
  if (names.length === 0) return undefined;
  // git 저장소 판정과 worktree 목록은 서로 기다릴 이유가 없다 — 함께 부른다(R183-03).
  const [top, listing] = await Promise.all([git(workspaceRoot, ["rev-parse", "--show-toplevel"]), git(workspaceRoot, ["worktree", "list", "--porcelain"])]);
  if (!top.stdout?.trim()) return undefined;
  const porcelain = parsePorcelain(listing.stdout ?? "");
  const listed = porcelain.length > 0;
  const listTimedOut = !listing.ok && listing.timedOut === true;
  const tasks = await taskStatuses(agentsFile);
  const entries = await mapLimited(names.slice(0, limit), WORKTREE_GIT_CONCURRENCY, async (name): Promise<WorktreeEntry> => {
    const full = path.join(worktreesDir, name);
    const registered = porcelain.find((item) => samePath(item.path, full));
    const task = tasks.find((item) => samePath(item.worktreePath, full));
    const branch = registered?.branch;
    // 병합 수와 변경 여부는 서로 독립이다 — 한 항목 안에서도 함께 부른다.
    const [count, status] = await Promise.all([
      branch ? git(workspaceRoot, ["rev-list", "--count", `HEAD..refs/heads/${branch}`]) : Promise.resolve(undefined),
      // `--no-optional-locks`: status 가 index 를 새로 고치며 도는 하위 작업의 index.lock 을 잡지 않게 — 엄밀한 읽기 전용.
      registered ? git(full, ["--no-optional-locks", "status", "--porcelain"]) : Promise.resolve(undefined),
    ]);
    let merge: WorktreeMergeState = { kind: "unknown" };
    if (count?.ok) {
      const commits = Number.parseInt((count.stdout ?? "").trim(), 10);
      if (Number.isFinite(commits)) merge = commits === 0 ? { kind: "merged" } : { kind: "unmerged", commits };
    }
    const timedOut: WorktreeTimedOut[] = [];
    if (listTimedOut) timedOut.push("list");
    if (count && !count.ok && count.timedOut === true) timedOut.push("merge");
    if (status && !status.ok && status.timedOut === true) timedOut.push("changes");
    return {
      name,
      path: full,
      ...(branch ? { branch } : {}),
      status: task?.status ?? "unknown",
      merge,
      ...(status?.ok ? { dirty: (status.stdout ?? "").trim().length > 0 } : {}),
      ...(listed ? { locked: registered?.locked ?? false } : {}),
      ...(timedOut.length > 0 ? { timedOut } : {}),
    };
  });
  return { entries, more: Math.max(0, names.length - limit) };
}

/** 정리해도 되는가(안내 대상) — 병합이 끝났고 커밋 안 된 변경이 없거나, 작업이 실패 · 취소됐다. 지우지는 않는다. */
export function worktreeCleanupCandidate(entry: WorktreeEntry): boolean {
  return (entry.merge.kind === "merged" && entry.dirty === false) || entry.status === "failed" || entry.status === "cancelled";
}
