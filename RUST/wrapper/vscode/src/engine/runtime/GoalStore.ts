import { mkdir } from "node:fs/promises";
import { existsSync } from "node:fs";
import * as path from "node:path";
import type { RuntimeStopReason } from "./MessageTypes.js";
import type { CompletionVerificationSnapshot } from "./CompletionVerifier.js";
import { backupStoreFile, createId, isPermissionError, readStoredRecords, volatileFallbackOrThrow, withFileLock, writeJsonAtomic } from "./AtomicFile.js";
import { ExecutionJournal, journalEvidenceLine, storeJournalPath, type StoreJournalOptions } from "./ExecutionJournal.js";
import { workspaceStatePaths } from "./WorkspaceDataPaths.js";
import {
  backupBeforeMigration,
  describeMigration,
  migrationNeeded,
  summarizeMigration,
  type MigrationPreview,
} from "./StateMigrationBackup.js";

export interface GoalEvent {
  timestamp: string;
  message: string;
}

/**
 * Plan 124 (R-01): bump when GoalRecord's persisted shape or pause-state semantics change in a way that
 * needs migration. A record without `schemaVersion` is legacy (pre-R-01) and passes through
 * `migrateGoalRecord` on load.
 */
export const CURRENT_GOAL_SCHEMA_VERSION = 1;

export interface GoalRecord {
  id: string;
  sessionId: string;
  /** Plan 124 (R-01): persisted schema version; absent on legacy records (migrated to current on load). */
  schemaVersion?: number;
  title: string;
  objective: string;
  status: "running" | "paused" | "completed" | "failed";
  createdAt: string;
  updatedAt: string;
  activeProfileId: string;
  /**
   * Who asked for this goal (GUI_Plan 06 §16.8).
   *
   * The plan said "Goal 생성은 사용자 명시 동작으로만" and the re-verification found
   * autopilot creating one inside its ralph stage. Neither the sentence nor the
   * code was simply wrong: a goal made by a pipeline the user explicitly ran is
   * no surprise — but it is also *not the user's goal*, and treating the two
   * alike is what lets `goal.autoResumeOnStartup` resume an autopilot's internal
   * verification loop days later, detached from the workflow that owns it.
   *
   * Absent on records written before this field existed. Those are all `/goal`
   * creations, so absent reads as `"user"`.
   */
  origin?: "user" | "pipeline";
  iteration: number;
  maxIterations: number;
  verifierCommand?: string;
  /** Per-goal verifier timeout copied from settings.goal.verifierTimeoutMs at creation time. */
  verifierTimeoutMs?: number;
  /** Per-goal verifier output cap copied from settings.goal.maxVerifierOutputBytes at creation time. */
  maxVerifierOutputBytes?: number;
  /** Per-goal token budget copied from settings.goal.tokenBudget at creation time. */
  tokenBudget?: number;
  /** Cumulative input+output token usage for budget tracking. */
  tokensUsed?: number;
  /** When true, a verifier-less LLM completion auto-completes the goal instead of pausing. */
  autoCompleteWithoutVerifier?: boolean;
  /** When true, a verifier-less completion always pauses for user review, overriding autoCompleteWithoutVerifier. */
  requireUserReviewOnNoVerifier?: boolean;
  /** When true, a verifier command must be configured and pass for the goal to complete. */
  requireVerifierForComplete?: boolean;
  /** Maximum number of auto-continue cycles allowed for this goal. */
  maxAutoContinues?: number;
  /** Cap on consecutive iterations that ended in failure before the goal is marked failed. */
  maxConsecutiveFailures?: number;
  /** Cumulative consecutive failure count tracked across iterations. */
  consecutiveFailures?: number;
  /** Plan 124 (R-06): consecutive iterations that did work but submitted NO goal_progress signal. One
   * such iteration re-prompts (recoverable); a second consecutive one pauses for user attention. Reset
   * whenever the model DOES submit a signal. */
  consecutiveProgressMissing?: number;
  /** 2026-11-09 QA R3-005: consecutive iterations whose turn ended with NO successful tool result (text only). Reset by any tool
   * result and whenever the loop stops for the user. `consecutiveFailures` cannot carry this — a completed turn resets it. */
  consecutiveNoToolTurns?: number;
  /** Cap on cumulative verifier failures before the goal is marked failed. */
  maxVerifierFailures?: number;
  /** Cumulative verifier failure count. */
  verifierFailures?: number;
  /** Baseline canonical verifier result captured at the start of no-regression completion verification. */
  completionVerificationBaseline?: CompletionVerificationSnapshot;
  /**
   * Plan 153 (§4-C): what to do with an iteration whose evaluator score went DOWN.
   *
   * `pass_only` (the default, and the behavior before this existed) keeps every iteration and only
   * decides whether to continue. `score_improvement` additionally reverts an iteration that scored
   * lower than the kept one — without it a run that makes things worse becomes the base the next
   * iteration builds on.
   *
   * Absent means `pass_only`; nothing changes for goals created before this field.
   */
  keepPolicy?: import("./EvaluatorContract.js").KeepPolicy;
  /** Plan 153 (§4-C): score of the last KEPT iteration. The bar the next one has to clear. */
  keptScore?: number;
  /**
   * Plan 153 (§4-H): stop after this many CONSECUTIVE iterations that changed nothing.
   *
   * `maxIterations` is a ceiling, not a termination condition — a goal that cannot change anything
   * burns every remaining iteration before anyone notices. "N iterations in a row produced no new
   * work" is an OBSERVABLE fact, and a better stop signal than the model saying it is done.
   *
   * It is a STOP, never a completion: "nothing happened" can mean stuck just as easily as finished,
   * and recording the second as the first is a false completion. So the goal pauses for review, and
   * only the verifier is allowed to complete it.
   *
   * Absent means off; nothing changes for goals that do not ask for it.
   */
  quietWavesToStop?: number;
  /** Plan 153 (§4-H): consecutive iterations with no implementation work. Reset by any real work. */
  consecutiveQuietWaves?: number;
  lastStopReason?: RuntimeStopReason;
  /**
   * Plan 124 (F-02): typed reason for THIS pause so `/goal approve` and `/goal resume` can tell a
   * plain manual-review pause (approvable) apart from a strict-verifier-missing dead-end, budget, or a
   * recoverable runtime failure (which must NOT be closed by a user approval). Absent unless paused.
   */
  pauseReason?: GoalPauseReason;
  /**
   * Plan 124 (F-02): set alongside pauseReason="review" — the goal iteration succeeded and only awaits
   * the user's review approval. `/goal approve` completes such a goal without another LLM iteration.
   */
  pendingReviewApproval?: boolean;
  events: GoalEvent[];
}

/** Plan 124 (F-02): why a goal is paused, so the UI/commands can offer the correct next action. */
export type GoalPauseReason =
  | "review"                  // verifier-less success awaiting user review — approvable
  | "strict-verifier-missing" // requireVerifierForComplete=true but no verifier command — dead-end
  | "budget"                  // token budget or auto-continue cap exhausted
  | "recoverable"             // transient LLM/verifier failure — resume re-runs, not approvable
  | "in-progress"             // Plan 124 (F-03): model reported goal_progress=continue — auto-continues to the next bounded iteration, not approvable
  | "blocked"                 // Plan 124 (F-03): model reported goal_progress=blocked — needs user input, resume re-runs
  | "progress-missing"        // Plan 124 (R-06): verifier-less turn did work but submitted NO goal_progress signal — the loop will not GUESS completion; re-prompts (recoverable) then needs attention (user-gate)
  | "legacy-ambiguous"        // Plan 124 (R-01): migrated from a pre-schemaVersion paused goal whose true reason is unknown — approve requires an explicit user assertion, never auto-completed
  | "unknown-after-crash"      // durable run marker was left open; resume retries explicitly
  | "aborted";                // user Stop

export class GoalStore {
  /**
   * What the last load found that still needs migrating, or undefined.
   *
   * Read-time migration is in memory only; the new shape reaches disk on the
   * next ordinary `save()`. That write is the migration, and it used to happen
   * with no backup and nothing to show the user (GUI_Plan 11 §297·§298).
   */
  private pendingMigration: MigrationPreview | undefined;
  private recoveryNotice: string | undefined;
  /** 마지막 `list()` 가 건너뛴 레코드 수. 같은 수면 다시 알리지 않고, 0 이 아니면 다음 save 가 먼저 백업한다. */
  private skippedRecords = 0;

  /**
   * @param filePath 목표 파일. 없으면 `workspaceStatePaths(process.cwd()).goals`(중앙 데이터 폴더, 1.8.0 S3a).
   * @param options 선택 — 시작 때 고아 정리가 여는 실행 저널의 위치(F5). 주지 않으면 `storeJournalPath` 규칙.
   */
  constructor(private filePath = defaultGoalPath(), private readonly options: StoreJournalOptions = {}) {}

  /** The migration the next save will commit, for a host that wants to show it. */
  migrationPreview(): MigrationPreview | undefined {
    return migrationNeeded(this.pendingMigration) ? this.pendingMigration : undefined;
  }

  async list(): Promise<GoalRecord[]> {
    if (!existsSync(this.filePath)) return [];
    // PlanStore 와 같은 결함 · 같은 처리다 (2026-11-04 QA BUG-031). `readStoredRecords` 설명을 본다.
    const { records, skipped, archived } = await readStoredRecords(this.filePath, "goals");
    if (archived) this.recoveryNotice = `goals.json was corrupted; kept it as ${archived} and started with an empty goal list.`;
    if (skipped > 0 && skipped !== this.skippedRecords) this.recoveryNotice = `goals.json has ${skipped} unreadable record(s); skipped them and left the file as it is. The next save keeps a backup first.`;
    this.skippedRecords = skipped;
    const stored = records as GoalRecord[];
    // Described BEFORE migrating: `migrateGoalRecord` mutates in place, so
    // after the map there is nothing left to compare against.
    this.pendingMigration = describeMigration(
      stored,
      CURRENT_GOAL_SCHEMA_VERSION,
      this.filePath,
      describeGoalMigration,
    );
    // Plan 124 (R-01): normalize every record through the migrator on load. Idempotent (a record
    // already at CURRENT_GOAL_SCHEMA_VERSION is returned untouched) and side-effect-free — the
    // migrated shape is persisted on the record's next save(), never written from a read.
    return stored.map(migrateGoalRecord);
  }

  /** 손상 복구 알림을 한 번만 준다 — 사람에게 보이는 자리(호스트 시작, 슬래시 결과)가 가져간다. */
  takeRecoveryNotice(): string | undefined {
    const notice = this.recoveryNotice;
    this.recoveryNotice = undefined;
    return notice;
  }

  /**
   * Copy the file aside before the write that commits a migration.
   *
   * Deliberately not caught: a backup that cannot be written must stop the
   * migration (07 §485). The unmigrated file still opens; a migrated file with
   * no backup cannot be undone.
   */
  private async backupIfMigrating(): Promise<string | undefined> {
    // No "already done" flag: `list()` re-derives the preview from the live
    // file on every save, so once the migration is committed there is nothing
    // left to migrate and nothing to copy. A flag on top of that could not be
    // made to fail by any test — and it would also suppress the backup on a
    // retry after a save that failed *after* the copy but before the write.
    if (!migrationNeeded(this.pendingMigration)) return undefined;
    if (!existsSync(this.filePath)) return undefined;
    const backup = await backupBeforeMigration(this.filePath, this.pendingMigration);
    return path.basename(backup);
  }

  async save(goal: GoalRecord): Promise<void> {
    await withFileLock(`${this.filePath}.lock`, async () => {
      // 잡지 않는다 (2026-11-04 QA BUG-031, 독립 검토 H3) — PlanStore.save 와 같다. [] 로 쓰면 멀쩡한 목표를 잃는다.
      const goals = (await this.list()).filter((item) => item.id !== goal.id);
      if (this.skippedRecords > 0) {
        const kept = await backupStoreFile(this.filePath);
        this.recoveryNotice = `goals.json had ${this.skippedRecords} unreadable record(s); kept the original as ${kept} before saving.`;
      }
      const backup = await this.backupIfMigrating();
      // Recorded on the goal itself: `/goal` already shows this list, so it
      // is where a user looks — a migration nobody is told about is the thing
      // §297 asks to fix.
      if (backup && this.pendingMigration) {
        pushGoalEvent(goal, summarizeMigration(this.pendingMigration, backup));
      }
      goal.updatedAt = new Date().toISOString();
      goals.unshift(goal);
      try {
        await mkdir(path.dirname(this.filePath), { recursive: true });
        await writeJsonAtomic(this.filePath, goals.slice(0, 50));
      } catch (error) {
        if (!isPermissionError(error)) throw error;
        const fallback = volatileFallbackOrThrow(this.filePath, error, "goals.json");
        this.filePath = fallback;
        await mkdir(path.dirname(fallback), { recursive: true });
        await writeJsonAtomic(fallback, goals.slice(0, 50));
      }
    });
  }

  async active(sessionId: string): Promise<GoalRecord | undefined> {
    return (await this.list()).find((goal) => goal.sessionId === sessionId && (goal.status === "running" || goal.status === "paused"));
  }

  /**
   * The active goal a startup resume is allowed to take over (GUI_Plan 06 §16.8).
   *
   * A pipeline-owned goal is excluded. `/autopilot` creates one as an internal
   * verification stage; resuming it alone would restart one stage of a pipeline
   * nothing else is driving, and would present it to the user as "your goal"
   * when they never wrote it. `/workflow resume` is what continues that work,
   * and it resumes the whole pipeline.
   */
  async activeUserGoal(sessionId: string): Promise<GoalRecord | undefined> {
    return (await this.list()).find((goal) => goal.sessionId === sessionId
      && (goal.status === "running" || goal.status === "paused")
      && (goal.origin ?? "user") === "user");
  }

  /**
   * Plan 107 (F-4): startup-only zombie reconciliation, mirroring WorkflowStore.reconcileStaleActive.
   * A goal still "running" when a fresh process loads it was orphaned by a process that died
   * mid-drive — there is no live runGoalLoop behind it. Demote to "paused" (/goal resume already
   * handles paused goals) so status stops reading as an active loop with nothing running behind it.
   * Must run at startup ONLY, never per-request/per-webview-recreation.
   */
  async reconcileStaleRunning(): Promise<string[]> {
    const goals = await this.list();
    // F5: 저널 위치를 상태 폴더 이름(".connect-code")으로 거꾸로 계산하지 않는다 — 중앙 폴더에서는 그 부모가 작업공간이 아니다.
    const journal = ExecutionJournal.atPath(storeJournalPath(this.filePath, this.options));
    const reconciled: string[] = [];
    for (const goal of goals) {
      const openJournal = await journal.open("goal", goal.id);
      // Plan 131 F-01: an orphan marker must not demote a terminal goal. Clearing it is best-effort —
      // an unwritable journal must not abort reconciliation of the REMAINING zombie records.
      if (goal.status === "completed" || goal.status === "failed") {
        if (openJournal) await journal.complete(openJournal.id).catch(() => undefined);
        continue;
      }
      if (goal.status !== "running" && !openJournal) continue;
      goal.status = "paused";
      goal.lastStopReason = "paused";
      goal.pauseReason = "unknown-after-crash";
      goal.pendingReviewApproval = false;
      pushGoalEvent(goal, "Goal paused: a previous process stopped during execution; workspace state is unknown. Use /goal resume to retry explicitly.");
      const crashEvidence = journalEvidenceLine(openJournal);
      if (crashEvidence) pushGoalEvent(goal, crashEvidence);
      await this.save(goal);
      // plan 쪽과 같다 — 표식을 남기면 다음 시작마다 같은 goal 을 다시 내린다 (2026-11-03 사용자 보고). 읽은 그 표식만 지운다.
      if (openJournal) await journal.complete(openJournal.id).catch(() => undefined);
      reconciled.push(goal.id);
    }
    return reconciled;
  }

  async create(
    sessionId: string,
    activeProfileId: string,
    objective: string,
    maxIterations: number,
    options: {
      verifierCommand?: string;
      verifierTimeoutMs?: number;
      maxVerifierOutputBytes?: number;
      tokenBudget?: number;
      autoCompleteWithoutVerifier?: boolean;
      requireUserReviewOnNoVerifier?: boolean;
      requireVerifierForComplete?: boolean;
      maxAutoContinues?: number;
      maxConsecutiveFailures?: number;
      maxVerifierFailures?: number;
      /** Plan 153 (§4-C): 점수가 내려간 회차를 되돌릴지. 없으면 `pass_only`. */
      keepPolicy?: import("./EvaluatorContract.js").KeepPolicy;
      /** Defaults to `"user"`; a pipeline stage has to say so explicitly. */
      origin?: "user" | "pipeline";
    } = {},
  ): Promise<GoalRecord> {
    const now = new Date().toISOString();
    const goal: GoalRecord = {
      id: createId("goal"),
      sessionId,
      title: objective.slice(0, 80),
      objective,
      status: "running",
      createdAt: now,
      updatedAt: now,
      activeProfileId,
      origin: options.origin ?? "user",
      iteration: 0,
      maxIterations,
      verifierCommand: options.verifierCommand?.trim() || undefined,
      verifierTimeoutMs: options.verifierTimeoutMs,
      maxVerifierOutputBytes: options.maxVerifierOutputBytes,
      tokenBudget: options.tokenBudget,
      tokensUsed: 0,
      autoCompleteWithoutVerifier: options.autoCompleteWithoutVerifier,
      requireUserReviewOnNoVerifier: options.requireUserReviewOnNoVerifier,
      requireVerifierForComplete: options.requireVerifierForComplete,
      maxAutoContinues: options.maxAutoContinues,
      maxConsecutiveFailures: options.maxConsecutiveFailures,
      consecutiveFailures: 0,
      maxVerifierFailures: options.maxVerifierFailures,
      keepPolicy: options.keepPolicy,
      verifierFailures: 0,
      // Plan 124 (R-01): stamp the current schema version at creation so migrateGoalRecord treats every
      // newly-created goal as up-to-date — the migrator then only ever touches truly-legacy on-disk
      // records (those written before this field existed), never fresh ones.
      schemaVersion: CURRENT_GOAL_SCHEMA_VERSION,
      events: [{ timestamp: now, message: "Goal created." }],
    };
    await this.save(goal);
    return goal;
  }
}

/**
 * Plan 124 (R-01): conservative, idempotent migration of a persisted GoalRecord. A record already at
 * CURRENT_GOAL_SCHEMA_VERSION is returned unchanged. A legacy record (no schemaVersion) that is paused
 * with NO typed pauseReason cannot be proven to be a completed-work review checkpoint, so it is marked
 * `legacy-ambiguous` (NOT `review`): `/goal approve` will then refuse to auto-complete it, and it is not
 * silently treated as approved. All original data (objective, iteration, usage, events) is preserved.
 */
export function migrateGoalRecord(goal: GoalRecord): GoalRecord {
  if (goal.schemaVersion === CURRENT_GOAL_SCHEMA_VERSION) return goal;
  if (goal.status === "paused" && !goal.pauseReason) {
    goal.pauseReason = "legacy-ambiguous";
    goal.pendingReviewApproval = false;
  }
  goal.schemaVersion = CURRENT_GOAL_SCHEMA_VERSION;
  return goal;
}

/**
 * The fields `migrateGoalRecord` would rewrite on one record.
 *
 * Kept beside the migration it describes so the two cannot drift: a preview
 * that names a change the migration does not make is worse than no preview,
 * because the user then distrusts the one field it got right.
 */
export function describeGoalMigration(goal: GoalRecord): Array<{ field: string; from: unknown; to: unknown }> {
  if (goal.schemaVersion === CURRENT_GOAL_SCHEMA_VERSION) return [];
  if (goal.status === "paused" && !goal.pauseReason) {
    return [{ field: "pauseReason", from: undefined, to: "legacy-ambiguous" }];
  }
  return [];
}

export function pushGoalEvent(goal: GoalRecord, message: string): void {
  // `pushPlanEvent` 와 같다 (2차 검토 L11).
  if (!Array.isArray(goal.events)) goal.events = [];
  goal.events.push({ timestamp: new Date().toISOString(), message });
  if (goal.events.length > 500) goal.events.splice(0, goal.events.length - 500);
}

function defaultGoalPath(): string {
  // 1.8.0 S3a (F3): `<cwd>/.connect-code/goals.json` 이 있으면 그것을 고르던 갈래를 없앴다 — 저장소가 목표를 공급하는 길이었다.
  // 경로를 받지 못한 store 의 작업공간은 프로세스 cwd 다. `prepareWorkspaceData`(호스트가 시작 때 한 번)가 아직 불리지 않았으면
  // `workspaceStatePaths` 는 기본 이름 `<slug>-<key>` 를 쓴다(시험 · 독립 사용).
  return workspaceStatePaths(process.cwd()).goals;
}
