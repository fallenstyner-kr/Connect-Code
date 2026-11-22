import { createHash } from "node:crypto";
import { mkdir } from "node:fs/promises";
import { existsSync } from "node:fs";
import * as path from "node:path";
import { backupStoreFile, createId, isPermissionError, readStoredRecords, volatileFallbackOrThrow, withFileLock, writeJsonAtomic } from "./AtomicFile.js";
import { workspaceStatePaths } from "./WorkspaceDataPaths.js";
import type { CompletionVerificationSnapshot } from "./CompletionVerifier.js";
import type { RuntimeEvent } from "./MessageTypes.js";
import type { PhaseRecoveryState } from "./RecoveryLedger.js";
import {
  backupBeforeMigration,
  describeMigration,
  migrationNeeded,
  type MigrationPreview,
} from "./StateMigrationBackup.js";
import { planRecoveryOf, type PendingGate } from "./PendingGate.js";
import { ExecutionJournal, journalEvidenceLine, storeJournalPath, type StoreJournalOptions } from "./ExecutionJournal.js";

/**
 * Plan 124 (R-01): bump when PlanRecord's persisted shape or pause-state semantics change in a way that
 * needs migration. A record without `schemaVersion` is legacy (pre-R-01) and passes through
 * `migratePlanRecord` on load.
 */
export const CURRENT_PLAN_SCHEMA_VERSION = 1;
/**
 * Plan 131 R-08: default ceiling on total step() calls for one plan, across every drive. Lives here
 * (not in PlanOrchestrator) so `create()` can seed the record without importing the orchestrator —
 * PlanOrchestrator already imports this module, so the constant has a single home and no cycle.
 */
export const DEFAULT_PLAN_STEP_BUDGET = 100;

export interface PlanEvent {
  timestamp: string;
  message: string;
}

export interface PhaseRecord {
  id: string;
  title: string;
  kind: "program" | "decision" | "verification" | "documentation";
  status: "pending" | "running" | "paused" | "completed" | "failed" | "skipped";
  objective: string;
  acceptance: string[];
  verifierCommand?: string;
  dependsOn: string[];
  /** Plan 106 (R-2): set when this phase paused via decisionPolicy="always" AFTER its LLM turn already
   * completed successfully — the pause is a pure review checkpoint, not a failure needing retry. Lets
   * step() distinguish "resume must redo the work" from "resume IS the human's approval, just complete
   * it" so decisionPolicy="always" phases don't redo (and re-pause on) the same work forever. */
  pendingReviewApproval?: boolean;
  /** Plan 119 (F-04): shared recovery ledger across this phase's drive/pause/resume cycles. Optional
   * and backward-compatible — absent on phases created before this field existed. */
  recovery?: PhaseRecoveryState;
  /** Plan 124 (R-04/V-04): durable work evidence recorded when a phase run mutated the workspace. Lets a
   * resume verify/review the already-applied work instead of blind-re-running the phase (which would
   * redo the same edits). Absent until a run with successful mutations pauses this phase. */
  workEvidence?: PhaseWorkEvidence;
  /**
   * Plan 153 (§4-B): how re-running this phase behaves. Optional, and deliberately NOT the primary
   * signal — `workEvidence` above already records what a run actually changed, and observation beats
   * declaration for retry safety ("it did mutate" vs "it means to").
   *
   * This exists for the two cases observation cannot cover:
   *  - `idempotent`: re-running is safe by construction, so skip the confirmation even after mutations.
   *  - `mutating`:   the side effect does not go through mutating TOOLS (a `bash` deploy, `git push`),
   *                  so `mutationCount` can read 0 for a phase that must never silently repeat.
   *
   * `read-only` is a declaration, not a guarantee: if a run recorded mutations anyway, the evidence
   * wins and the confirmation still happens.
   */
  effect?: "read-only" | "idempotent" | "mutating";
  /**
   * Plan 153 (§4-A): how many times this phase may run before the plan gives up — the **back edge**.
   *
   * Absent means 1: the phase runs once and then completes or stops, exactly as before. Declaring a
   * number turns the phase into a loop that re-enters itself while its verifier keeps failing, which
   * is what `GoalRuntime` already does at the goal level ("각 graph task 안에서 loop goal 형태로").
   *
   * The loop's EXIT CONDITION is the verifier, so a phase without `verifierCommand` never loops —
   * a loop with no way out is not a loop. `validatePlanGraph` rejects a value that is not an integer
   * in [1, PHASE_MAX_PASSES_CEILING]: an unbounded back edge must not get into a plan at all.
   */
  maxPasses?: number;
  /** Plan 153 (§4-A): how many times this phase has run. Absent means zero. */
  passes?: number;
  /**
   * Plan 153 (§4-G): the review decision, recorded as a DECISION rather than a cleared flag.
   *
   * Approval used to leave only `pendingReviewApproval: false` plus a sentence in the plan's event
   * log. That is enough to resume, and not enough to answer the question someone asks later: **what
   * was approved?** A phase that mutated 30 files and one that narrated a paragraph both end up as
   * "review approved", and the difference is exactly what a reviewer would want back.
   *
   * So the evidence that existed AT THE MOMENT of approval is captured with it.
   */
  approval?: PhaseApprovalDecision;
  /**
   * 이 단계의 마지막 실행이 진척 중에 반복 예산을 다 써서 **같은 단계를 이어 간 횟수** (종합 QA 2026-10-17, 단계마다 멈춤).
   * 상한은 `PHASE_BUDGET_MAX_EXTENSIONS`. 없으면 0 이다(이 필드 이전의 기록 포함). 단계가 다시 돌 때마다 새로 센다.
   */
  budgetExtensions?: number;
  /**
   * 연장을 다 쓰고도 진척 중이라 멈췄다 (종합 QA 2026-10-17). 다음 실행은 검토 게이트가 아니라 이어 가기이고,
   * 그 프롬프트가 "이미 바꾼 파일 · 이어서 하라" 를 싣는다. 그 실행이 시작되면 지운다. 없으면 false.
   */
  budgetExhausted?: boolean;
}

/** Plan 153 (§4-G): what was approved, when, and on what evidence. */
export interface PhaseApprovalDecision {
  decision: "approved";
  decidedAt: string;
  /** Mutating tool calls the approved run had made, from `workEvidence`. Absent when none were recorded. */
  mutationCount?: number;
  /** Files the approved run touched (first few), from `workEvidence`. */
  files?: string[];
  /** How many times the phase had run when it was approved (Plan 153 §4-A loops). */
  passes?: number;
}

/** Plan 124 (R-04/V-04): what a phase run actually changed, persisted so resume does not redo it. */
export interface PhaseWorkEvidence {
  /** Number of successful mutating tool calls the paused run made. */
  mutationCount: number;
  /** Best-effort list of file paths touched (from tool inputs); may be absent for path-less mutations. */
  files?: string[];
  /** True when the run mutated but then ended non-success (a failure AFTER real work). */
  failureAfterWork: boolean;
  /** ISO timestamp when this evidence was recorded. */
  lastSuccessAt: string;
}

export interface PlanRecord {
  id: string;
  sessionId: string;
  /** Plan 124 (R-01): persisted schema version; absent on legacy records (migrated to current on load). */
  schemaVersion?: number;
  /** Plan 124 (R-01/R-02): typed pause gate. Currently set ONLY by migration for a legacy paused plan
   * whose true reason is unknown (`legacy-ambiguous`), so a blind `/plan-execute resume` refuses to
   * re-run it and steers the user to an explicit phase-targeted command. Absent on fresh plans. */
  pendingGate?: PendingGate;
  objective: string;
  status: "draft" | "running" | "paused" | "completed" | "failed";
  createdAt: string;
  updatedAt: string;
  activeProfileId: string;
  phases: PhaseRecord[];
  currentPhaseId?: string;
  graphCheckpointId?: string;
  stepCount?: number;
  /** Monotonic step budget. Explicit resume may extend this ceiling without resetting stepCount. */
  stepBudget?: number;
  // (see DEFAULT_PLAN_STEP_BUDGET below for the default this is seeded with)
  /** Per-plan token budget copied from settings.plan.planTokenBudget at creation time. */
  tokenBudget?: number;
  /** Cumulative input+output tokens consumed by LLM phase runs. */
  tokensUsed?: number;
  /** Cap on consecutive phase pauses before the plan is marked failed. */
  maxConsecutivePhasePauses?: number;
  /** Consecutive pause counter, reset on a phase completion. */
  consecutivePhasePauses?: number;
  /** Baseline canonical verifier result captured at the start of no-regression completion verification. */
  completionVerificationBaseline?: CompletionVerificationSnapshot;
  events: PlanEvent[];
}

export class PlanStore {
  /** See `GoalStore.pendingMigration` — the next save is what commits it. */
  private pendingMigration: MigrationPreview | undefined;
  private recoveryNotice: string | undefined;
  /** 마지막 `list()` 가 건너뛴 레코드 수. 같은 수면 다시 알리지 않고, 0 이 아니면 다음 save 가 먼저 백업한다. */
  private skippedRecords = 0;

  /**
   * @param filePath 계획 파일. 없으면 `workspaceStatePaths(process.cwd()).plans`(중앙 데이터 폴더, 1.8.0 S3a).
   * @param options 선택 — 시작 때 고아 정리가 여는 실행 저널의 위치(F5). 주지 않으면 `storeJournalPath` 규칙.
   */
  constructor(private filePath = defaultPlanPath(), private readonly options: StoreJournalOptions = {}) {}

  /** The migration the next save will commit, for a host that wants to show it. */
  migrationPreview(): MigrationPreview | undefined {
    return migrationNeeded(this.pendingMigration) ? this.pendingMigration : undefined;
  }

  /** Not caught: a backup that cannot be written stops the migration (07 §485). */
  private async backupIfMigrating(): Promise<string | undefined> {
    // No "already done" flag: `list()` re-derives the preview from the live
    // file on every save, so once the migration is committed there is nothing
    // left to migrate and nothing to copy. A flag on top of that could not be
    // made to fail by any test — and it would also suppress the backup on a
    // retry after a save that failed *after* the copy but before the write.
    if (!migrationNeeded(this.pendingMigration)) return undefined;
    if (!existsSync(this.filePath)) return undefined;
    const backup = await backupBeforeMigration(this.filePath, this.pendingMigration);
    return backup;
  }

  async list(): Promise<PlanRecord[]> {
    if (!existsSync(this.filePath)) return [];
    /*
     * 손상된 파일 하나가 이 작업공간의 모든 실행을 막았다 (2026-11-04 QA BUG-031, 4/4) — 평범한 대화까지 exit 1 이고 다음 행동 안내도 없었다.
     * 파싱이 안 되는 파일만 보관하고 빈 상태로 시작한다. 그 밖의 경우는 `readStoredRecords` 설명을 본다.
     */
    const { records, skipped, archived } = await readStoredRecords(this.filePath, "plans", isUsablePlanRecord);
    if (archived) this.recoveryNotice = `plans.json was corrupted; kept it as ${archived} and started with an empty plan list.`;
    if (skipped > 0 && skipped !== this.skippedRecords) this.recoveryNotice = `plans.json has ${skipped} unreadable record(s); skipped them and left the file as it is. The next save keeps a backup first.`;
    this.skippedRecords = skipped;
    // Plan 124 (R-01): normalize every record through the migrator on load. Idempotent (a record
    // already at CURRENT_PLAN_SCHEMA_VERSION is returned untouched) and side-effect-free — the
    // migrated shape is persisted on the record's next save(), never written from a read.
    const stored = records as PlanRecord[];
    // Described before migrating: `migratePlanRecord` mutates in place.
    this.pendingMigration = describeMigration(
      stored,
      CURRENT_PLAN_SCHEMA_VERSION,
      this.filePath,
      describePlanMigration,
    );
    return stored.map(migratePlanRecord);
  }

  /** 손상 복구 알림을 한 번만 준다 — 사람에게 보이는 자리(호스트 시작, 슬래시 결과)가 가져간다. */
  takeRecoveryNotice(): string | undefined {
    const notice = this.recoveryNotice;
    this.recoveryNotice = undefined;
    return notice;
  }

  async save(plan: PlanRecord): Promise<void> {
    await withFileLock(`${this.filePath}.lock`, async () => {
      // 잡지 않는다 (2026-11-04 QA BUG-031, 독립 검토 H3). 진짜 손상은 `list()` 가 이미 처리했으므로 여기로 오는 예외는 일시적 읽기 오류 · 보관 실패 · 백업 실패다 —
      // [] 로 쓰면 멀쩡한 계획을 잃는다.
      const plans = (await this.list()).filter((item) => item.id !== plan.id);
      // The write below drops the records `list()` skipped; the original has to survive that.
      if (this.skippedRecords > 0) {
        const kept = await backupStoreFile(this.filePath);
        this.recoveryNotice = `plans.json had ${this.skippedRecords} unreadable record(s); kept the original as ${kept} before saving.`;
      }
      // The write below is what commits a migration read in memory; a copy of
      // the pre-migration file has to exist before it (GUI_Plan 11 §298).
      await this.backupIfMigrating();
      plan.updatedAt = new Date().toISOString();
      plans.unshift(plan);
      try {
        await mkdir(path.dirname(this.filePath), { recursive: true });
        await writeJsonAtomic(this.filePath, plans.slice(0, 50));
      } catch (error) {
        if (!isPermissionError(error)) throw error;
        const fallback = volatileFallbackOrThrow(this.filePath, error, "plans.json");
        this.filePath = fallback;
        await mkdir(path.dirname(fallback), { recursive: true });
        await writeJsonAtomic(fallback, plans.slice(0, 50));
      }
    });
  }

  async active(sessionId: string): Promise<PlanRecord | undefined> {
    return (await this.list()).find((plan) => plan.sessionId === sessionId && (plan.status === "running" || plan.status === "paused" || plan.status === "draft"));
  }

  /**
   * Plan 107 (F-4): startup-only zombie reconciliation, mirroring WorkflowStore.reconcileStaleActive.
   * A plan still "running" when a fresh process loads it was orphaned by a process that died
   * mid-drive (crash/kill/host reload) — there is no live runPlanLoop behind it. Demote to "paused"
   * (not "failed": the work done so far stays reviewable and /plan-execute resume already handles
   * paused plans without extra plumbing) so status stops reading as an active pipeline with nothing
   * running behind it. Must run at startup ONLY, never per-request/per-webview-recreation.
   */
  async reconcileStaleRunning(): Promise<string[]> {
    const plans = await this.list();
    // F5: 저널 위치를 상태 폴더 이름(".connect-code")으로 거꾸로 계산하지 않는다 — 중앙 폴더에서는 그 부모가 작업공간이 아니다.
    const journal = ExecutionJournal.atPath(storeJournalPath(this.filePath, this.options));
    const reconciled: string[] = [];
    for (const plan of plans) {
      const openJournal = await journal.open("plan", plan.id);
      // Plan 131 F-01: an orphan marker must not demote a terminal plan. Clearing it is best-effort —
      // an unwritable journal must not abort reconciliation of the REMAINING zombie records.
      if (plan.status === "completed" || plan.status === "failed") {
        if (openJournal) await journal.complete(openJournal.id).catch(() => undefined);
        continue;
      }
      if (plan.status !== "running" && !openJournal) continue;
      plan.status = "paused";
      plan.pendingGate = { kind: "unknown-after-crash", createdAt: new Date().toISOString(), token: plan.currentPhaseId };
      const phase = plan.phases.find((item) => item.status === "running");
      if (phase) phase.status = "paused";
      pushPlanEvent(plan, "Plan paused: no live process was driving it at startup (stale reconciliation); a previous process may have stopped during execution. Use an explicit phase resume to retry, or approve only after review.");
      // 아래에서 표식을 지우므로 그 안의 유일한 변경 기록을 사건으로 옮겨 둔다 (독립 검토 M-1).
      const crashEvidence = journalEvidenceLine(openJournal);
      if (crashEvidence) pushPlanEvent(plan, crashEvidence);
      await this.save(plan);
      // 표식은 이 강등으로 할 일을 다 했다 — 남기면 다음 시작마다 같은 plan 을 다시 내리고 맨 앞으로 올린다 (2026-11-03 사용자 보고).
      // 읽은 그 표식만 지운다 — 그 사이 다른 프로세스가 새로 연 표식은 남긴다(독립 검토 L-1). 지우기 실패는 남은 고아 정리를 막지 않는다(위 F-01 과 같은 규칙).
      if (openJournal) await journal.complete(openJournal.id).catch(() => undefined);
      reconciled.push(plan.id);
    }
    return reconciled;
  }

  async create(
    sessionId: string,
    activeProfileId: string,
    objective: string,
    maxPhases: number,
    options: { tokenBudget?: number; maxConsecutivePhasePauses?: number; stepBudget?: number; phases?: PhaseRecord[]; defaultMode?: "program" | "decision" | "mixed" } = {},
  ): Promise<PlanRecord> {
    const now = new Date().toISOString();
    const { phases, notes } = sanitizePhaseDependencies(options.phases ?? decomposePlan(objective, maxPhases, options.defaultMode));
    const plan: PlanRecord = {
      id: createId("plan"),
      sessionId,
      // Plan 124 (R-01): stamp the current schema version at creation so migratePlanRecord treats every
      // newly-created plan as up-to-date — the migrator then only ever touches truly-legacy on-disk
      // records (those written before this field existed), never fresh ones.
      schemaVersion: CURRENT_PLAN_SCHEMA_VERSION,
      objective,
      status: "running",
      createdAt: now,
      updatedAt: now,
      activeProfileId,
      phases,
      currentPhaseId: phases[0]?.id,
      stepBudget: options.stepBudget ?? DEFAULT_PLAN_STEP_BUDGET,
      tokenBudget: options.tokenBudget,
      tokensUsed: 0,
      maxConsecutivePhasePauses: options.maxConsecutivePhasePauses,
      consecutivePhasePauses: 0,
      events: [{ timestamp: now, message: "Plan created." }, ...notes.map((message) => ({ timestamp: now, message }))],
    };
    await this.save(plan);
    return plan;
  }
}

/**
 * Plan 107 (F-1): true when `plan_decompose` created a plan record during a NORMAL chat turn (the
 * tool is registered outside plan-phase execution too) but nothing ever drove it — PlanOrchestrator.
 * step() increments stepCount on every call before it can pause/complete/fail, so a "running" plan
 * with no stepCount was never handed to runPlanLoop at all, matching the orphan the tool's own
 * description warns about ("does not drive execution... nothing forces that to happen").
 */
/**
 * Plan 124 (R-01): conservative, idempotent migration of a persisted PlanRecord. A record already at
 * CURRENT_PLAN_SCHEMA_VERSION is returned unchanged. A legacy plan (no schemaVersion) that is `paused`
 * with NO phase carrying `pendingReviewApproval` cannot be proven to be a completed-work review
 * checkpoint, so it is tagged `pendingGate.kind="legacy-ambiguous"`: a blind `/plan-execute resume`
 * then refuses to re-run it (which would redo already-done work — the V-01 symptom) and steers the user
 * to an explicit phase-targeted command. All original data (phases, results, events) is preserved.
 */
/**
 * The fields `migratePlanRecord` would rewrite on one record.
 *
 * Beside the migration it describes so the two cannot drift: a preview naming a
 * change the migration does not make is worse than no preview, because the user
 * then distrusts the field it got right.
 */
export function describePlanMigration(plan: PlanRecord): Array<{ field: string; from: unknown; to: unknown }> {
  if (plan.schemaVersion === CURRENT_PLAN_SCHEMA_VERSION) return [];
  const hasReviewPending = plan.phases.some((phase) => phase.pendingReviewApproval);
  if (plan.status === "paused" && !hasReviewPending && !plan.pendingGate) {
    return [{ field: "pendingGate", from: undefined, to: "legacy-ambiguous" }];
  }
  return [];
}

export function migratePlanRecord(plan: PlanRecord): PlanRecord {
  if (plan.schemaVersion === CURRENT_PLAN_SCHEMA_VERSION) return plan;
  const hasReviewPending = plan.phases.some((phase) => phase.pendingReviewApproval);
  if (plan.status === "paused" && !hasReviewPending && !plan.pendingGate) {
    plan.pendingGate = { kind: "legacy-ambiguous", createdAt: plan.updatedAt ?? new Date().toISOString() };
  }
  plan.schemaVersion = CURRENT_PLAN_SCHEMA_VERSION;
  return plan;
}

/**
 * 레코드 하나가 `list` · `active` · `save` 를 모두 던지게 해 실행이 exit 1 로 끝났다 (2차 검토 R3, `phases:[null]`). `phases` 원소까지 본다.
 * 마이그레이션도 레코드별로 미리 돌려 본다 — 얕은 사본이고(바꾸는 것은 맨 위 필드뿐) 던지면 `readStoredRecords` 가 그 레코드만 뺀다.
 */
function isUsablePlanRecord(record: Record<string, unknown>): boolean {
  if (!Array.isArray(record.phases) || !record.phases.every((phase) => typeof phase === "object" && phase !== null && !Array.isArray(phase))) return false;
  migratePlanRecord({ ...record } as unknown as PlanRecord);
  return true;
}

export function findUndrivenRunningPlan(plans: PlanRecord[], sessionId: string): PlanRecord | undefined {
  return plans.find((plan) => plan.sessionId === sessionId && plan.status === "running" && !plan.stepCount);
}

function defaultPlanPath(): string {
  // 1.8.0 S3a (F3): `<cwd>/.connect-code/plans.json` 이 있으면 그것을 고르던 갈래를 없앴다(GoalStore 와 같음).
  // `prepareWorkspaceData` 가 아직 불리지 않았으면 `workspaceStatePaths` 는 기본 이름 `<slug>-<key>` 를 쓴다.
  return workspaceStatePaths(process.cwd()).plans;
}

/**
 * Plan 71 (I-5): true when the objective's deliverable is a document/plan file (e.g. "계획 md 파일로
 * 만들어줘", "write the design doc", "create README"), not a software build. Such objectives should
 * NOT get the scaffolding→core→verification→polish program template — that mis-frames a writing task
 * as a build and stalls on a scaffolding phase.
 */
export function isDocumentationObjective(objective: string): boolean {
  // Plan 86 (W-1): a composite objective that ALSO demands implementation work ("계획 만들어줘 …
  // 그런후에 구현 100% 진행 완료 해줘") must not collapse into the single write-the-file phase.
  // Without this gate, a mere .md reference in the objective ("Agents.md 파일을 참조 해서 …") made
  // the whole build objective take the document fast path AND skip LLM decomposition entirely
  // (SlashCommandRegistry gates llmDecomposition on !isDocumentationObjective).
  if (demandsImplementationWork(objective)) return false;
  const t = objective.toLowerCase();
  if (/\.md\b/.test(t)) return true;
  if (/\b(readme|changelog|documentation|design doc|spec sheet|보고서)\b/.test(t)) return true;
  // Korean: "계획/문서/보고서 … (md|마크다운|파일|문서|작성|만들)"
  if (/(계획|문서|보고서)/.test(objective) && /(md|마크다운|파일|문서|작성|만들)/.test(objective)) return true;
  // English: "write/create/draft a plan/doc/documentation/report/markdown"
  if (/\b(write|create|draft|make|generate)\b[\s\S]{0,40}\b(plan|design|doc|documentation|report|markdown)\b/.test(t)) return true;
  return false;
}

/**
 * Plan 130 §12 (C-05): true when the objective asks to EVALUATE/AUDIT existing state (current
 * implementation status, deployment/release readiness, a review/assessment) rather than to build or
 * change anything. Such objectives must NOT get the scaffolding→core→verification→polish build template
 * (which would drive source mutation the user never asked for); they get a read-first
 * inspection→verify→judge→report template instead. Gated by demandsImplementationWork so a composite
 * "평가하고 그 다음 구현해줘" still decomposes as a build.
 */
export function isEvaluationObjective(objective: string): boolean {
  if (demandsImplementationWork(objective)) return false;
  if (isDocumentationObjective(objective)) return false;
  const t = objective.toLowerCase();
  // English: an evaluate/assess/audit/review verb aimed at state/readiness/implementation.
  if (/\b(evaluat|assess|audit|review|inspect)\w*\b[\s\S]{0,40}\b(deploy|release|readiness|ready|state|status|current|implementation|progress|codebase|repo)\b/.test(t)) return true;
  if (/\b(deployment|release)\s+readiness\b/.test(t)) return true;
  // Korean: 평가/감사/점검 aimed at 구현/배포/상태/현재/완성, or the standalone "배포 가능 여부/구현 상태".
  if (/(평가|감사|점검|진단)/.test(objective) && /(구현|배포|상태|현재|완성|가능|여부)/.test(objective)) return true;
  if (/(배포\s*가능\s*(여부|성|한지)|구현\s*(상태|현황)|현재\s*(구현|상태|현황))/.test(objective)) return true;
  return false;
}

/**
 * Plan 86 (W-1): true when the objective demands actual implementation WORK, not just a document
 * about it. Document-noun phrases that merely NAME implementation ("구현 계획(도/서)", "개발 계획",
 * "implementation plan") are stripped first so a pure plan-writing request ("구현계획을 md 파일로
 * 만들어줘") is not misread as an implementation demand.
 */
export function demandsImplementationWork(objective: string): boolean {
  const stripped = objective
    .replace(/(구현|개발)\s*계획(도|서)?/g, "계획")
    .replace(/implementation\s+plans?/gi, "plan")
    // Plan 92 (F-1): document-object fix phrases ("README.md를 수정해줘", "fix a typo in the README")
    // edit a DOCUMENT — strip them so the code-fix signals below don't misread a doc edit as a code
    // fix. The Korean form requires the doc noun (or an .md filename) DIRECTLY before the verb; the
    // English form allows a short gap ("fix typos in the README") but not a full clause.
    .replace(/([\w./\\-]+\.md|문서|보고서|계획서?|readme|changelog|마크다운|md\s*파일)(들)?(을|를|도|은|는)?\s*(수정|개선|갱신|보완|고쳐|고치)/gi, "문서갱신")
    .replace(/\b(fix|debug|update|revise|edit)(es|ing)?\b[^.\n]{0,24}\b(readme|docs?|documentation|changelog|markdown|[\w-]+\.md)\b/gi, "update-docs");
  // Korean: implementation/development/coding used as an ACTION — verb group directly follows the
  // noun (particles and a "100%" qualifier allowed in between): "구현 진행해줘", "구현 100% 진행 완료".
  if (/(구현|개발|코딩)(을|를|도|은|는)?\s*(100\s*%\s*(로|까지)?\s*)?(진행|완료|해\s*줘|해라|하라|한다|해서|하기|할)/.test(stripped)) return true;
  // "…(으)로 구현" ("파이썬으로 구현 진행해줘") — a target language/tool named for the build.
  if (/(으로|로)\s+(구현|개발|코딩)/.test(stripped)) return true;
  // Plan 92 (F-1): FIXING code is implementation work. Observed failure: "…실패 원인을 수정하고
  // pytest가 통과하게 해라" merely REFERENCED .md files as inputs, matched isDocumentationObjective's
  // /\.md\b/, and collapsed the whole run into a single write-the-document phase — the executor then
  // wrote README/docs instead of touching code. Korean fix verbs used as an action:
  if (/(수정|교정|디버깅|디버그)(을|를|도|은|는)?\s*(하고|한다|해라|하라|해서|해\s*줘|해야)/.test(stripped)) return true;
  if (/(고쳐|고치)/.test(stripped)) return true;
  // "make the tests/build pass" in either language is a code-change demand, not documentation.
  if (/(테스트|빌드|pytest|unittest|vitest|jest)[^.\n]{0,30}(통과|패스)/i.test(stripped)) return true;
  if (/\b(tests?|build|pytest|ci|lint)\b[^.\n]{0,40}\bpass(es|ing)?\b/i.test(stripped)) return true;
  // English fix/debug demands — noun uses ("about the fix") are excluded by the article lookbehind.
  if (/(?<!\b(?:the|a|this|that)\s)\bfix(es|ing)?\b\s+\S/i.test(stripped)) return true;
  if (/\bdebug(ging)?\b/i.test(stripped)) return true;
  // English present/imperative forms only ("implement X", "developing Y") — NOT past tense
  // ("implemented"/"developed"), which (mirroring the Korean 할/한 distinction above) narrates
  // already-done work in a documentation request ("write docs on how we implemented the cache")
  // rather than demanding new implementation.
  return /\bimplement(s|ing)?\b|\bdevelop(s|ing)?\b/i.test(stripped);
}

/**
 * Plan 73: prune dependsOn references that point at a phase id which does not exist in this plan
 * (or at the phase itself). Weak models routinely emit dependsOn ids that don't match the phase ids
 * they generated — and the maxPhases clamp can truncate a referenced phase — which made
 * validatePlanGraph hard-fail the entire plan with "depends on unknown phase", aborting the whole
 * autopilot/plan-execute pipeline. Dropping the dangling edge keeps the plan runnable (the phase just
 * loses one ordering constraint).
 *
 * F-8(c) (Plan 104): also detect dependency CYCLES (A depends on B, B depends on A — both ids valid,
 * so the invalid-reference filter above lets them through) and demote just the cyclic phases to a
 * simple sequential chain by their original array order, breaking the cycle while keeping relative
 * ordering. Without this, validatePlanGraph's cycle check hard-fails the whole plan on step 1 — this
 * is the "plan_decompose가 phase를 제대로 못 만듦" failure mode when a weak model emits a cyclic
 * dependsOn. Mutates and returns the same phases array, plus human-readable notes describing what
 * was changed (the caller decides whether/how to log them as plan events).
 */
export function sanitizePhaseDependencies(phases: PhaseRecord[]): { phases: PhaseRecord[]; notes: string[] } {
  const notes: string[] = [];
  const ids = new Set(phases.map((p) => p.id));
  for (const phase of phases) {
    if (phase.dependsOn.length === 0) continue;
    const before = phase.dependsOn;
    const after = before.filter((dep) => dep !== phase.id && ids.has(dep));
    if (after.length !== before.length) {
      const dropped = before.filter((dep) => !after.includes(dep));
      notes.push(`Phase "${phase.id}": dropped invalid dependsOn reference(s) [${dropped.join(", ")}].`);
    }
    phase.dependsOn = after;
  }
  // Kahn's algorithm: repeatedly resolve phases whose remaining dependsOn are all already resolved.
  // Any phase left unresolved once no more progress can be made is part of a dependency cycle.
  const resolved = new Set<string>();
  let progressed = true;
  while (progressed) {
    progressed = false;
    for (const phase of phases) {
      if (resolved.has(phase.id)) continue;
      if (phase.dependsOn.every((dep) => resolved.has(dep))) {
        resolved.add(phase.id);
        progressed = true;
      }
    }
  }
  const cyclic = phases.filter((p) => !resolved.has(p.id));
  if (cyclic.length > 0) {
    notes.push(`Phase dependency cycle detected among [${cyclic.map((p) => p.id).join(", ")}] — demoted to a sequential chain by original order.`);
    let previous: string | undefined;
    for (const phase of cyclic) {
      phase.dependsOn = previous ? [previous] : [];
      previous = phase.id;
    }
  }
  return { phases, notes };
}

// Plan 87 (W-1): cap for the objective copy interpolated into each template phase. buildPlanPrompt
// already carries the FULL objective in its header AND formatPhase repeats every phase's objective
// into every phase-execution prompt — so an unbounded interpolation (a weak model passes a multi-KB
// inflated objective) multiplies the same text ~6× per prompt. The full text stays on plan.objective.
const TEMPLATE_OBJECTIVE_MAX_CHARS = 280;

function templateObjective(objective: string): string {
  const trimmed = objective.trim();
  return trimmed.length > TEMPLATE_OBJECTIVE_MAX_CHARS ? `${trimmed.slice(0, TEMPLATE_OBJECTIVE_MAX_CHARS - 1)}…` : trimmed;
}

export function decomposePlan(objective: string, maxPhases: number, defaultMode: "program" | "decision" | "mixed" = "mixed"): PhaseRecord[] {
  const brief = templateObjective(objective); // Plan 87 (W-1)
  // Plan 71 (I-5): documentation objectives get a single write-the-file phase (kept `program` kind so
  // NA-1/forced-tool actually writes the file rather than just describing it), not the build template.
  if (isDocumentationObjective(objective)) {
    return [
      {
        id: createId("phase"),
        title: "Write the document",
        kind: "program",
        status: "pending",
        objective: `Create the requested document/file by writing it to disk for: ${brief}`,
        acceptance: [`The requested document/markdown file described by "${brief}" is written to disk with complete content.`],
        dependsOn: [],
      },
    ];
  }
  // Plan 130 §12 (C-05): an evaluation/audit objective ("현재 구현 상태 평가", "배포 가능 여부 감사",
  // "assess deployment readiness") gets a READ-FIRST template — inspect → verify → judge blockers →
  // report — never scaffolding/core-implementation. This is the safe static fallback when LLM
  // decomposition is unavailable/failed: a user who asked only to EVALUATE must not have the plan expand
  // into source mutation. `decision` phases (inspect/judge) do not trigger NA-1's forced-write; the
  // verification phase runs checks; the report phase writes the findings document.
  if (isEvaluationObjective(objective)) {
    const auditIds = [createId("phase"), createId("phase"), createId("phase"), createId("phase")];
    const audit: PhaseRecord[] = [
      {
        id: auditIds[0],
        title: "Inspect current state",
        kind: "decision",
        status: "pending",
        objective: `Inspect the current code, configuration, logs, and change state relevant to: ${brief}. Do not modify anything.`,
        acceptance: [`The current state relevant to "${brief}" is gathered from the actual files/config/logs (no changes made).`],
        dependsOn: [],
      },
      {
        id: auditIds[1],
        title: "Run verification checks",
        kind: "verification",
        status: "pending",
        objective: `Run the available typecheck/test/build or the checks the request implies for: ${brief}. Record their results.`,
        acceptance: ["The relevant checks were run and their pass/fail results are recorded as evidence."],
        dependsOn: [auditIds[0]],
      },
      {
        id: auditIds[2],
        title: "Judge blockers and risks",
        kind: "decision",
        status: "pending",
        objective: `From the inspection and check results, judge deployment/readiness blockers and remaining risks for: ${brief}.`,
        acceptance: ["Blockers and remaining risks are identified with the evidence that supports each judgement."],
        dependsOn: [auditIds[1]],
      },
      {
        id: auditIds[3],
        title: "Report findings",
        kind: "documentation",
        status: "pending",
        objective: `Write a findings report (state, check results, blockers, verdict) for: ${brief}.`,
        acceptance: ["A findings report with evidence and a clear verdict is written."],
        dependsOn: [auditIds[2]],
      },
    ];
    return audit.slice(0, Math.max(1, maxPhases));
  }
  const ids = [createId("phase"), createId("phase"), createId("phase"), createId("phase")];
  const phaseKind = (index: number): PhaseRecord["kind"] => {
    if (defaultMode === "program") return "program";
    if (defaultMode === "decision") return "decision";
    // mixed: first two are program, third is verification, fourth is documentation
    if (index === 2) return "verification";
    if (index === 3) return "documentation";
    return "program";
  };
  // Plan 64 (RC-4): keep phases project-agnostic. The objective is interpolated into every phase and
  // the acceptance criteria are derived from it — the previous hardcoded CONNECT Code wording ("Shared
  // settings, runtime, tools…", "Sessions, slash commands, goal…") was irrelevant for arbitrary user
  // projects (e.g. a PyQt6 app) and produced misleading plans.
  const base: PhaseRecord[] = [
    {
      id: ids[0],
      title: "Project scaffolding",
      kind: phaseKind(0),
      status: "pending",
      objective: `Scaffold the project structure, dependencies, and entry points for: ${brief}`,
      acceptance: [`Project structure, dependencies, and entry point(s) needed for "${brief}" are in place.`],
      dependsOn: [],
    },
    {
      id: ids[1],
      title: "Core implementation",
      kind: phaseKind(1),
      status: "pending",
      objective: `Implement the core functionality for: ${brief}`,
      acceptance: [`The core functionality described by "${brief}" is implemented and wired together.`],
      dependsOn: [ids[0]],
    },
    {
      id: ids[2],
      title: "Verification",
      kind: phaseKind(2),
      status: "pending",
      objective: `Verify that the implementation satisfies: ${brief}`,
      acceptance: ["The implementation runs and behaves as described; available builds/tests/checks pass."],
      dependsOn: [ids[1]],
    },
    {
      id: ids[3],
      title: "Polish & documentation",
      kind: phaseKind(3),
      status: "pending",
      objective: `Handle edge cases and document usage for: ${brief}`,
      acceptance: ["Edge cases are handled and usage is documented; optional parts do not block the core."],
      dependsOn: [ids[2]],
    },
  ];
  return base.slice(0, Math.max(1, maxPhases));
}

const VALID_PHASE_KINDS: ReadonlyArray<PhaseRecord["kind"]> = ["program", "decision", "verification", "documentation"];

/**
 * Plan 71 (I-3): salvage a plan_decompose result that a model emitted as plain text (e.g. a JSON
 * object with a `phases` array) instead of via a real tool call. Returns normalized PhaseRecord[] when
 * a usable `phases` array is found, else undefined so the caller can fall back to the static template.
 * Tolerant of ```json fences and surrounding prose.
 */
/**
 * 모델이 지은 단계 id 를 명령 · 버튼에 쓸 수 있는 글자(`[A-Za-z0-9._-]`, 64자 이하)로 맞춘다 (종합 QA 2026-10-17, 검토 L-3).
 *
 * 단계 id 는 `/plan-execute resume <id>` 같은 명령의 인자로 화면 버튼 · 안내 문구에 들어간다. 공백이 든 id 는 명령이 첫 낱말만
 * 읽어 다른 단계를 찾고, 한글 id 는 데스크톱의 명령 모양 검사에서 버튼이 빠진다. 이미 안전한 id 는 그대로 둔다(옛 기록과 같은
 * 값). 바꿔야 하면 남은 글자 뒤에 **원문의 짧은 해시**를 붙인다 — 같은 원문은 늘 같은 id 라 `dependsOn` 이 따라가고, 글자를 지운
 * 두 id("단계 1" · "작업 1")가 겹치지 않는다. 저장된 옛 기록은 다시 쓰지 않는다 — 만들 때만 적용한다.
 */
export function normalizePhaseId(raw: string): string | undefined {
  const trimmed = raw.trim();
  if (!trimmed) return undefined;
  if (/^[A-Za-z0-9._-]{1,64}$/.test(trimmed)) return trimmed;
  const cleaned = trimmed.replace(/[^A-Za-z0-9._-]+/g, "-").replace(/^-+|-+$/g, "").slice(0, 48);
  return `${cleaned || "phase"}-${createHash("sha1").update(trimmed).digest("hex").slice(0, 6)}`;
}

/** `dependsOn` 을 id 와 같은 규칙으로 맞춘다 — 하나만 바꾸면 의존이 존재하지 않는 단계를 가리킨다. */
export function normalizePhaseDependsOn(raw: unknown): string[] {
  if (!Array.isArray(raw)) return [];
  return raw.filter((item): item is string => typeof item === "string")
    .map((item) => normalizePhaseId(item))
    .filter((item): item is string => item !== undefined);
}

export function salvagePhasesFromText(text: string, maxPhases: number): PhaseRecord[] | undefined {
  const parsed = extractPhasesJsonObject(text);
  const phasesRaw = parsed && typeof parsed === "object" ? (parsed as Record<string, unknown>).phases : undefined;
  if (!Array.isArray(phasesRaw) || phasesRaw.length === 0) return undefined;
  const phases: PhaseRecord[] = [];
  for (const raw of phasesRaw.slice(0, Math.max(1, maxPhases))) {
    const p = (raw && typeof raw === "object" ? raw : {}) as Record<string, unknown>;
    const title = typeof p.title === "string" && p.title.trim() ? p.title.trim() : undefined;
    const objective = typeof p.objective === "string" && p.objective.trim() ? p.objective.trim() : undefined;
    // Require at least a title or objective so a junk array element does not become a phantom phase.
    if (!title && !objective) continue;
    phases.push({
      id: (typeof p.id === "string" ? normalizePhaseId(p.id) : undefined) ?? createId("phase"),
      title: title ?? "Untitled phase",
      kind: VALID_PHASE_KINDS.includes(p.kind as PhaseRecord["kind"]) ? (p.kind as PhaseRecord["kind"]) : "program",
      status: "pending",
      objective: objective ?? title ?? "",
      acceptance: Array.isArray(p.acceptance) ? (p.acceptance as unknown[]).filter((a): a is string => typeof a === "string") : [],
      dependsOn: normalizePhaseDependsOn(p.dependsOn),
    });
  }
  return phases.length > 0 ? phases : undefined;
}

/**
 * Extract the LAST JSON object containing a top-level `phases` key from arbitrary text.
 *
 * Plan 125 (R-01 review fix): salvage now receives the WHOLE run transcript rather than only the
 * trailing text, so a model that redrafts its plan ("let me redo that") has BOTH the abandoned draft
 * and the final plan in scope. Taking the first match would restore the draft the model itself
 * discarded — so the last plan wins. For a single-plan text (the pre-R-01 case) this is identical.
 */
function extractPhasesJsonObject(text: string): unknown {
  if (!text) return undefined;
  // Prefer fenced ```json blocks when present; fall back to a brace-balanced scan of the raw text.
  const fenced = [...text.matchAll(/```(?:json)?\s*([\s\S]*?)```/gi)].map((match) => match[1]);
  for (const candidates of [fenced, [text]]) {
    let found: unknown;
    for (const candidate of candidates) {
      const match = lastPhasesObjectIn(candidate);
      if (match !== undefined) found = match;
    }
    if (found !== undefined) return found;
  }
  return undefined;
}

/** Last parseable `{…}` carrying a `phases` array in one candidate string. */
function lastPhasesObjectIn(candidate: string): unknown {
  let found: unknown;
  let cursor = candidate.indexOf("{");
  while (cursor >= 0) {
    const end = balancedObjectEnd(candidate, cursor);
    // Unterminated from here on — a later '{' is nested inside this same unclosed object, so no
    // further scan can balance either. Bounded: each object is visited once (no O(n²) rescan).
    if (end < 0) break;
    try {
      const parsed = JSON.parse(candidate.slice(cursor, end + 1));
      if (parsed && typeof parsed === "object" && Array.isArray((parsed as Record<string, unknown>).phases)) found = parsed;
    } catch {
      // Not valid JSON from this '{'; a later top-level object may still be.
    }
    cursor = candidate.indexOf("{", end + 1);
  }
  return found;
}

/** Index of the '}' closing the object that opens at `start`, or -1 when unterminated. */
function balancedObjectEnd(value: string, start: number): number {
  let depth = 0;
  let inString = false;
  let escaped = false;
  for (let i = start; i < value.length; i += 1) {
    const ch = value[i];
    if (inString) {
      if (escaped) escaped = false;
      else if (ch === "\\") escaped = true;
      else if (ch === '"') inString = false;
      continue;
    }
    if (ch === '"') inString = true;
    else if (ch === "{") depth += 1;
    else if (ch === "}") {
      depth -= 1;
      if (depth === 0) return i;
    }
  }
  return -1;
}

export function pushPlanEvent(plan: PlanRecord, message: string): void {
  // 옛 · 손상 레코드에는 `events` 가 없을 수 있다 — 그 하나가 `reconcileStaleRunning` 을 던지게 해 뒤의 좀비 정리까지 멈췄다 (2차 검토 L11).
  if (!Array.isArray(plan.events)) plan.events = [];
  plan.events.push({ timestamp: new Date().toISOString(), message });
  if (plan.events.length > 500) plan.events.splice(0, plan.events.length - 500);
}

/**
 * Plan 119 (F-09): single builder for the "plan" RuntimeEvent snapshot so an inner (mid-phase,
 * PlanOrchestrator-emitted) event and an outer (post-step, runPlanLoop-emitted) event for the SAME
 * plan always carry the same planId/phaseId/phaseIndex/currentPhaseIndex/phaseCount/phases —
 * previously the inner event only carried planId/phaseId/status/message, so a host filled the missing
 * index/count with 0/1 and rendered "phase 1/1" while the outer event correctly showed e.g. "4/20"
 * for the identical plan (RC-06). `phaseOrId` should be the SPECIFIC phase this event is about when
 * known — more reliable than plan.currentPhaseId, which is only updated on phase completion; pass
 * undefined for a plan-level event with no single phase (falls back to plan.currentPhaseId).
 */
export function buildPlanRuntimeEvent(
  plan: PlanRecord,
  phaseOrId: PhaseRecord | string | undefined,
  status: string,
  message: string,
): RuntimeEvent {
  const phaseId = typeof phaseOrId === "string" ? phaseOrId : (phaseOrId?.id ?? plan.currentPhaseId);
  const phaseIndex = phaseId ? plan.phases.findIndex((candidate) => candidate.id === phaseId) : -1;
  const recovery = planRecoveryOf(plan);
  return {
    type: "plan",
    timestamp: new Date().toISOString(),
    runId: `plan-${plan.id}`,
    planId: plan.id,
    phaseId,
    status,
    message,
    currentPhaseIndex: phaseIndex >= 0 ? phaseIndex : 0,
    phaseIndex: phaseIndex >= 0 ? phaseIndex : undefined,
    phaseCount: plan.phases.length,
    objective: plan.objective,
    /*
     * 104회차: `pendingReviewApproval` 을 함께 싣는다. 이것이 없으면 웹뷰는 멈춘 카드에서
     * "승인이 필요한 멈춤"과 "그냥 이어서 실행하면 되는 멈춤"을 구분할 수 없고, 그래서
     * 회복 버튼을 고를 수 없었다. 상태값이 아니라 별도 플래그인 이유는 phase.status 가
     * 두 경우 모두 "paused" 이기 때문이다.
     */
    phases: plan.phases.map((candidate, index) => ({
      index,
      status: candidate.status,
      kind: candidate.kind,
      title: candidate.title,
      id: candidate.id,
      pendingReviewApproval: candidate.pendingReviewApproval,
      // 연장을 다 쓰고 멈춘 단계 — 호스트가 [이 단계 이어서](`/plan-execute resume <id>`)를 고른다 (종합 QA 2026-10-17).
      ...(candidate.budgetExhausted ? { budgetExhausted: true } : {}),
      // Plan 171 리뷰 M-4: 이 단계의 실행이 실제로 바꾼 것이 있다(실패 뒤가 아닌) — 세션 저널의 완료 증거는 세션 전체가 아니라 이 단계 기준이다.
      ...(candidate.workEvidence && candidate.workEvidence.mutationCount > 0 && !candidate.workEvidence.failureAfterWork ? { workEvidence: true } : {}),
    })),
    graph: { previousNode: plan.graphCheckpointId, currentNode: phaseId },
    /*
     * 멈춘 계획에서 엔진이 **받는** 회복 명령과 그 단계 (2026-10-22 QA 후속, C-BUG-015 · V-BUG-015 · D-BUG-005). VS Code 웹뷰의
     * 손잡이 · 데스크톱 실패 카드 · CLI status 가 이 한 값(`planRecoveryOf`)을 쓴다 — 호스트마다 단계 플래그를 다시 판정하지 않는다.
     */
    ...(recovery ? { recovery } : {}),
    // Plan 124 (R-10): a stable per-state revision so the host can collapse the inner (mid-loop),
    // outer (post-step return), and any demotion emission of THE SAME pause/completion into one card.
    // `stepCount` is bumped once per step() and each step processes exactly one phase, so every emission
    // of a single terminal state shares this value while a later step (e.g. a resume that re-pauses the
    // same phase) gets a fresh one — meeting "one visible paused update per state revision".
    updateRevision: plan.stepCount ?? 0,
  };
}
