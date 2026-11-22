/**
 * What a finished run changed — stated only where there is evidence
 * (GUI_Plan 48 §4.10).
 *
 * The Home surface answers in prose, so "I created the file" can be the only
 * trace a user has that anything happened. A summary card fixes that, but only
 * if it is trustworthy: a list that silently omits what a shell command touched
 * is worse than no list, because the user stops checking.
 *
 * So this function reports the *evidence class* alongside the paths, and
 * returns `undefined` when it has none. "No evidence" and "nothing changed" are
 * different facts, and only one of them can be shown as a reassurance.
 *
 * Two sources, in order of strength:
 *
 *   `checkpoint`        — the undo tracker recorded before/after state per file.
 *                         Complete for the tools it wraps, and it can tell
 *                         creation from modification from deletion.
 *   `runtime-advisory`  — `RuntimeSummary.mutatedFiles`, gathered from tool
 *                         inputs. Misses bash edits and path-less mutations, so
 *                         it is reported as partial and never classified.
 *
 * Pure: no I/O, no clock, no filesystem. Everything it needs is passed in, so
 * the boundaries it draws can be tested directly.
 *
 * Log contract: none. The caller decides what to emit; the persistent execution
 * log receives counts only, never these paths (§10).
 */

/** How many paths one summary will carry. Beyond this the count stands in. */
export const CHANGE_SUMMARY_PATH_LIMIT = 20;

export interface RunChangeSummary {
  /**
   * `unverified` (종합 QA 2026-10-17, M2): 추적된 변경은 없지만 파일을 바꿨을 수 있는 동작을 추적하지 못했다(빌드·시험
   * 명령, 스캔 상한을 넘은 셸 명령, 경로 없는 쓰기 도구, 위임 작업). "변경 없음" 도 "변경 완료" 도 아니다 — 화면은
   * `UNTRACKED_EFFECTS` 경고만 말한다. 되돌릴 기록이 없으므로 `checkpointAvailable` 은 거짓이다.
   */
  status: "read-only" | "changed" | "changed-after-failure" | "unverified";
  evidence: "read-only-tools" | "checkpoint" | "runtime-advisory";
  added?: string[];
  modified?: string[];
  deleted?: string[];
  /** Advisory evidence could not say which kind of change a path had. */
  changed?: string[];
  /**
   * 성공한 쓰기인데 되돌리기 추적에서 제외된 경로 (BUG-101) — `out/`·`node_modules/` 처럼 `undo.excludeGlobs` 가 거르는 곳.
   * 바뀐 것은 맞지만 되돌릴 수 없다.
   */
  untracked?: string[];
  omittedCount?: number;
  checkpointAvailable: boolean;
  /**
   * `UNTRACKED_EFFECTS` (종합 QA 2026-10-17, A1): 나열된 변경은 추적돼 되돌릴 수 있지만, 잡지 못한 변경이 따로 있을 수
   * 있다 — 스캔하지 않았거나 상한을 넘은 셸 명령, 경로 없는 쓰기 도구, 위임 작업. 화면은 "일부 변경은 추적되지 않아
   * 되돌릴 수 없습니다" 를 말해야 한다. `UNTRACKED_PATHS` 와 겹치면 이쪽이 이긴다 — 그쪽은 경로 목록(`untracked`)이
   * 따로 보이지만 이쪽은 이 신호 말고는 드러날 곳이 없다.
   */
  warningCode?: "CHECKPOINT_UNAVAILABLE" | "PARTIAL_PATH_COVERAGE" | "UNTRACKED_PATHS" | "UNTRACKED_EFFECTS";
}

/**
 * The shape this needs from `UndoFileEntry`, without importing the store.
 *
 * `sha256` is optional because the tracker cannot always take one: a binary
 * file, a file over the size budget, or one it failed to read comes back
 * `uncaptured` with no hash. That absence is load-bearing — see
 * `unchangedByHash` below.
 */
export interface ChangeEvidenceEntry {
  path: string;
  before: { exists: boolean; sha256?: string };
  after: { exists: boolean; sha256?: string };
}

/**
 * The file is present on both sides **and provably identical** (30회차 R30-1).
 *
 * 측정된 결함(2026-09-01): 편집이 `search text not found — no changes were applied` 로
 * 실패한 실행에서 카드가 "파일 변경 완료 · 수정됨 src/calc.js" 라고 말하고 되돌리기까지
 * 권했다. `git status` 는 비어 있었다.
 *
 * 뿌리는 `ToolExecutor` 가 **실패한 도구에도** 사후 상태를 찍는 데 있고, 그 판단 자체는
 * 옳다("a tool that threw may still have made partial file changes"). 틀린 것은 그
 * 다음이었다 — 여기서 `exists` 만 보고 "둘 다 있으면 수정됨" 이라고 분류했다.
 *
 * **양쪽 다 해시가 있고 값이 같을 때만** 아니라고 말한다. 한쪽이라도 해시가 없으면
 * (`uncaptured`) 바뀌지 않았음을 증명할 수 없으므로 수정으로 남긴다 — 이 파일 머리말이
 * 정한 규율 그대로다: "No evidence" 와 "nothing changed" 는 다른 사실이고, 둘 중 하나만
 * 안심시켜도 된다.
 */
function unchangedByHash(entry: ChangeEvidenceEntry): boolean {
  return entry.before.sha256 !== undefined
    && entry.after.sha256 !== undefined
    && entry.before.sha256 === entry.after.sha256;
}

export interface ChangeSummaryInput {
  /**
   * Checkpoint entries, or `undefined` when no tracker was attached.
   *
   * An empty array is a real answer — the tracker ran and saw nothing — and is
   * why this is not simply `ChangeEvidenceEntry[]`.
   */
  entries: ChangeEvidenceEntry[] | undefined;
  /** `RuntimeSummary.mutatedFiles` — advisory, may be partial. */
  advisoryPaths?: readonly string[];
  /** `RuntimeSummary.failureAfterWork` — the run failed after changing things. */
  failedAfterWork?: boolean;
  /** Set when the tracker could not be started, so the UI can say undo is unavailable. */
  trackerUnavailableReason?: "disabled" | "failed";
  /**
   * 성공한 쓰기 도구가 가리킨 경로 중 **추적 기록에 없는** 작업공간 상대 경로 (2026-10-02, 종합 QA 2회차 BUG-101).
   * 추적기가 제외 목록 때문에 버린 경로다. 호출자가 작업공간 밖 경로를 걸러서 넘긴다.
   */
  untrackedPaths?: readonly string[];
  /**
   * 추적기가 확인하지 못한 효과의 수 (BUG-101) — 스캔하지 않았거나 제외 폴더를 볼 수 없었던 셸 명령, 경로 없는 쓰기 도구,
   * 위임 작업. 기록이 비었을 때 이것이 있으면 "변경 없음" 은 증명되지 않는다.
   */
  unverifiedEffects?: number;
  /**
   * 파일을 바꿨을 수 있는데 추적기가 그 변경을 잡지 못한 동작의 수 (종합 QA 2026-10-17, A1) —
   * `RunMutationTracker.getUntrackedEffectCount()`. 추적된 변경이 있어도 0 보다 크면 `UNTRACKED_EFFECTS` 경고가 남는다.
   * 종전에는 `unverifiedEffects` 가 기록이 빌 때만 쓰여, 추적된 변경 하나가 이 사실을 덮었다.
   */
  untrackedEffects?: number;
}

export function deriveChangeSummary(input: ChangeSummaryInput): RunChangeSummary | undefined {
  const checkpointAvailable = input.entries !== undefined;

  if (input.entries !== undefined) {
    const trackedPaths = new Set(input.entries.map((entry) => entry.path));
    const untracked = dedupe(input.untrackedPaths ?? []).filter((p) => !trackedPaths.has(p));
    const added: string[] = [];
    const modified: string[] = [];
    const deleted: string[] = [];
    for (const entry of dedupeByPath(input.entries)) {
      if (!entry.before.exists && entry.after.exists) added.push(entry.path);
      else if (entry.before.exists && !entry.after.exists) deleted.push(entry.path);
      // Both absent is a file created and removed inside one run: nothing for
      // the user to open, and calling it "modified" would be a path that does
      // not exist. Both present is the ordinary modification.
      // 내용이 그대로면 수정이 아니다 (30회차 R30-1). 증명할 수 있을 때만 뺀다.
      else if (entry.before.exists && entry.after.exists && !unchangedByHash(entry)) modified.push(entry.path);
    }
    const total = added.length + modified.length + deleted.length;
    if (total === 0 && untracked.length > 0) {
      /*
       * 추적은 비었는데 성공한 쓰기가 추적 밖에 있었다 (BUG-101). 바뀐 것은 맞고, 되돌릴 기록은 없다 —
       * `checkpointAvailable: false` 라 되돌리기 버튼은 그리지 않는다(눌러도 아무것도 하지 않는 버튼이 된다).
       */
      const capped = capPaths([untracked]);
      return {
        status: input.failedAfterWork ? "changed-after-failure" : "changed",
        evidence: "checkpoint",
        untracked: capped.lists[0],
        ...(capped.omitted > 0 ? { omittedCount: capped.omitted } : {}),
        checkpointAvailable: false,
        warningCode: "UNTRACKED_PATHS",
      };
    }
    if (total === 0 && (input.untrackedEffects ?? 0) > 0) {
      /*
       * 추적된 변경은 없는데 파일을 바꿨을 수 있는 동작을 잡지 못했다 (종합 QA 2026-10-17, M2). 종전에는 아래 갈래로 떨어져
       * 카드가 없었다 — 경고도 없었다. 그렇다고 "변경 완료" 카드를 그리면 빈 목록 위에 거짓 제목이 선다. 그래서 따로 이름을
       * 붙인다. 되돌릴 추적 기록이 없으므로 `checkpointAvailable` 은 거짓이지만, 지점을 만드는 데 실패한 것은 아니다 —
       * 화면은 이 상태에서 "되돌리기 지점을 만들지 못했습니다" 를 말하지 않는다(`RunResultCard`).
       */
      return { status: "unverified", evidence: "checkpoint", checkpointAvailable: false, warningCode: "UNTRACKED_EFFECTS" };
    }
    if (total === 0 && (input.unverifiedEffects ?? 0) > 0) {
      /*
       * 추적기가 볼 수 없는 효과가 있었다 (BUG-101). 빈 기록은 여기서 "안 바뀌었다" 가 아니라 "모른다" 다 — 이 파일의
       * 규율대로 근거가 없으면 말하지 않는다(카드가 그려지지 않는다).
       */
      return undefined;
    }
    if (total === 0) {
      /*
       * The strongest possible "nothing changed": a tracker was watching and
       * recorded nothing. This is the only path allowed to reassure, and it is
       * why the advisory branch below never returns `read-only`.
       */
      return { status: "read-only", evidence: "read-only-tools", checkpointAvailable: true };
    }
    const capped = capPaths([added, modified, deleted, untracked]);
    return {
      status: input.failedAfterWork ? "changed-after-failure" : "changed",
      evidence: "checkpoint",
      added: capped.lists[0],
      modified: capped.lists[1],
      deleted: capped.lists[2],
      ...(capped.lists[3] ? { untracked: capped.lists[3] } : {}),
      ...(capped.omitted > 0 ? { omittedCount: capped.omitted } : {}),
      checkpointAvailable: true,
      ...((input.untrackedEffects ?? 0) > 0
        ? { warningCode: "UNTRACKED_EFFECTS" as const }
        : untracked.length > 0 ? { warningCode: "UNTRACKED_PATHS" as const } : {}),
    };
  }

  const advisory = dedupe(input.advisoryPaths ?? []);
  if (advisory.length === 0) {
    /*
     * No checkpoint and no advisory paths. Silence, deliberately.
     *
     * Without a tracker there is no way to know a shell command did not write
     * something, so "완료 · 변경 없음" here would be a guess presented as a
     * finding. The absence of a card is honest; a reassuring card is not.
     */
    return undefined;
  }
  const capped = capPaths([advisory]);
  return {
    status: input.failedAfterWork ? "changed-after-failure" : "changed",
    evidence: "runtime-advisory",
    changed: capped.lists[0],
    ...(capped.omitted > 0 ? { omittedCount: capped.omitted } : {}),
    checkpointAvailable: false,
    // Both facts matter and they are different: the list may be short, and
    // there is nothing to undo with either way.
    warningCode: input.trackerUnavailableReason === "failed" ? "CHECKPOINT_UNAVAILABLE" : "PARTIAL_PATH_COVERAGE",
  };
}

/** Last entry wins: the tracker records the final state of a path it saw twice. */
function dedupeByPath(entries: readonly ChangeEvidenceEntry[]): ChangeEvidenceEntry[] {
  const byPath = new Map<string, ChangeEvidenceEntry>();
  for (const entry of entries) byPath.set(entry.path, entry);
  return [...byPath.values()];
}

function dedupe(paths: readonly string[]): string[] {
  return [...new Set(paths.filter((path) => typeof path === "string" && path.length > 0))];
}

/**
 * Trim to the display limit across all lists, and say how many were dropped.
 *
 * The cap is applied here rather than in the renderer so the count travels with
 * the truncation — a UI that slices the array it was given cannot tell the
 * difference between "20 files" and "20 of 300".
 */
function capPaths(lists: string[][]): { lists: (string[] | undefined)[]; omitted: number } {
  let budget = CHANGE_SUMMARY_PATH_LIMIT;
  let omitted = 0;
  const out: (string[] | undefined)[] = [];
  for (const list of lists) {
    if (list.length === 0) {
      out.push(undefined);
      continue;
    }
    const take = Math.max(0, Math.min(budget, list.length));
    omitted += list.length - take;
    budget -= take;
    out.push(take > 0 ? list.slice(0, take) : undefined);
  }
  return { lists: out, omitted };
}
