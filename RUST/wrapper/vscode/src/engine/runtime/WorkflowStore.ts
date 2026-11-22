import { createHash } from "node:crypto";
import { mkdir, readFile, writeFile, readdir } from "node:fs/promises";
import { existsSync } from "node:fs";
import * as path from "node:path";
import { createId, withFileLock, writeJsonAtomic } from "./AtomicFile.js";
import { resolveLogsDir } from "./ExecutionLogStore.js";
import { workspaceStatePaths } from "./WorkspaceDataPaths.js";

/** Plan 122 §5.3 (RC-05): a stable, whitespace/case-insensitive digest of a workflow objective,
 * used to decide whether a re-issued drive targets the SAME objective (idempotent reuse) or a
 * different one (busy). */
export function objectiveDigest(objective: string): string {
  return createHash("sha256").update(objective.trim().replace(/\s+/g, " ").toLowerCase()).digest("hex").slice(0, 16);
}

/**
 * Plan 53 §3 — shared, durable state for OMC-style workflow modes (autopilot, ralph, team, ralplan,
 * ultraqa, ultragoal, ultrawork). State is CONNECT-native under `.connect-code/omc/`; the OMC `.omc/` tree
 * is read-only compat (import on explicit migration only, not implemented here).
 */
/**
 * QA v60: `prd` 는 원래 없었고 `/prd` 가 `ralph` 로 레코드를 만들었다. 조회 표면 일곱 곳이 PRD 를
 * "ralph" 로 부른 것보다 무거운 결과가 있었다 — `/workflow restart <prdId>` 가 kind 로 분기하므로
 * **끝난 PRD 를 되살리려 하면 그 목표로 자율 goal 루프가 시작됐다**(실측). 종류를 나눠 그 분기가
 * PRD 에 닿지 않게 한다. 읽기는 관대하게 둔다 — 이미 디스크에 있는 PRD 는 `ralph` + `meta.stories`
 * 형태라 `/prd` 가 계속 찾을 수 있어야 한다.
 */
export type WorkflowKind = "autopilot" | "ralph" | "team" | "ralplan" | "ultraqa" | "ultragoal" | "ultrawork" | "prd";
export type WorkflowStatus = "active" | "paused" | "completed" | "failed" | "cancelled";

/**
 * **뒤에 프로세스가 있는** 종류 (QA v61).
 *
 * 시작 시 회수(`reconcileStaleActive`)가 "active 인데 그것을 돌리던 프로세스가 없다 → 좀비다"
 * 라고 판정한다. 그 추론은 드라이브에만 참이다 — `prd`·`ralplan`·`team`·`ultragoal` 은
 * **사람이 쓰는 문서/원장**이고 뒤에서 도는 것이 없다. 그것들에게 `active` 는 "실행 중" 이
 * 아니라 "열려 있음" 이다.
 */
const DRIVE_KINDS: ReadonlySet<WorkflowKind> = new Set<WorkflowKind>([
  "autopilot", "ralph", "ultrawork", "ultraqa",
]);

/**
 * PRD 레코드인가. `prd` 종류이거나, **QA v60 이전에 저장돼 `ralph` 를 빌려 쓰던** 것이다
 * (그때의 구분 표식이 `meta.stories` 였다 — Plan 118 F-13). 이 판별이 세 곳에서 필요해서
 * (`/prd` 의 활성 조회, `/workflow restart` 의 goal 분기 회피, 아래 회수 제외) 여기 한 곳에
 * 둔다 — 복사본이 갈라지면 옛 PRD 가 어느 한 곳에서만 PRD 로 보인다.
 */
export function isPrdWorkflow(record: Pick<WorkflowRecord, "kind" | "meta">): boolean {
  return record.kind === "prd" || (record.kind === "ralph" && Array.isArray(record.meta?.stories));
}

/**
 * 시작 시 회수가 "죽었다" 고 적어도 되는 레코드인가.
 *
 * AGENTS.md §8.3.6 — *"'죽었다'고 기록하기 전에 살아 있지 않음을 확인한다 … 거짓 기록은
 * 기록이 없는 것보다 나쁘다."* 문서형 워크플로에는 확인할 프로세스가 아예 없으므로, 그것을
 * 좀비로 적는 것은 언제나 거짓이다.
 */
export function isDriveWorkflow(record: Pick<WorkflowRecord, "kind" | "meta">): boolean {
  return DRIVE_KINDS.has(record.kind) && !isPrdWorkflow(record);
}
export type WorkflowStageStatus = "pending" | "running" | "paused" | "completed" | "skipped" | "failed";

export interface WorkflowStage {
  name: string;
  status: WorkflowStageStatus;
  startedAt?: string;
  completedAt?: string;
}

/**
 * Plan 118 F-01: durable links from a workflow to the ACTUAL execution objects it drove. Before this,
 * a WorkflowRecord only had a free-form `meta`, so nothing tied a pipeline to the plan/goal it ran —
 * `/workflow resume` could not re-enter the same plan, and the UI could not navigate to it. These are
 * additive/optional so older records read back unchanged (lazy migration).
 */
export interface WorkflowLinks {
  planId?: string;
  goalId?: string;
  multiEditId?: string;
  phaseId?: string;
  taskIds?: string[];
  workerTaskIds?: string[];
  agentTaskIds?: string[];
}

export interface WorkflowRecord {
  id: string;
  sessionId: string;
  kind: WorkflowKind;
  title: string;
  objective: string;
  status: WorkflowStatus;
  createdAt: string;
  updatedAt: string;
  stages: WorkflowStage[];
  evidenceCount: number;
  /** Plan 118 F-01: durable links to the plan/goal/multi-edit/tasks this workflow actually drove. */
  links?: WorkflowLinks;
  /** Kind-specific config/state (e.g. ultraqa quality-goal: commands, maxCycles, cycle, lastResult). */
  meta?: Record<string, unknown>;
}

/** Plan 122 §5.3 (RC-05): outcome of an objective-aware exclusive start. */
export type StartExclusiveResult =
  | { outcome: "created"; record: WorkflowRecord }
  | { outcome: "reused"; record: WorkflowRecord }
  | { outcome: "busy"; active: WorkflowRecord };

/** One append-only evidence ledger entry (`.connect-code/omc/evidence/<workflowId>.jsonl`). */
export interface EvidenceEntry {
  timestamp: string;
  workflowId: string;
  kind: string;
  summary: string;
  detail?: string;
}

export class WorkflowStore {
  constructor(
    private workspaceRoot: string,
    private onUpdate?: (record: WorkflowRecord) => void,
  ) {}

  // 1.8.0 S3a: 워크플로 상태 · 계획 산출물은 중앙 데이터 폴더의 `omc/` 에 둔다(`prepareWorkspaceData` 전이면 기본 이름 폴더).
  private omcDir(): string {
    return workspaceStatePaths(this.workspaceRoot).omc;
  }

  private sessionFile(sessionId: string): string {
    return path.join(this.omcDir(), "workflows", `${sessionId}.json`);
  }

  // Plan 65 (RB-1): the evidence ledger is an append-only audit LOG, so it lives under the unified
  // log root. Workflow STATE (sessionFile) stays under omc/ — it is state, not a log. Reads fall back
  // to the pre-Plan-65 omc/evidence path so older ledgers remain readable.
  private evidenceFile(workflowId: string): string {
    return path.join(resolveLogsDir(this.workspaceRoot), "evidence", `${workflowId}.jsonl`);
  }

  private legacyEvidenceFile(workflowId: string): string {
    // 1.8.0 S3a: pre-Plan-65 읽기 호환은 중앙 `omc/evidence` 를 본다(이주가 작업공간의 `omc/` 를 복사해 둠). 새 증거(로그 폴더)는 S4 몫.
    return path.join(this.omcDir(), "evidence", `${workflowId}.jsonl`);
  }

  async listBySession(sessionId: string): Promise<WorkflowRecord[]> {
    const file = this.sessionFile(sessionId);
    if (!existsSync(file)) return [];
    try {
      return JSON.parse(await readFile(file, "utf8")) as WorkflowRecord[];
    } catch (error) {
      throw new Error(`Failed to parse workflow store at ${file}: ${(error as Error).message}`);
    }
  }

  async active(sessionId: string): Promise<WorkflowRecord[]> {
    return (await this.listBySession(sessionId)).filter((w) => w.status === "active");
  }

  /** Test seam: the kinds startup reconciliation may declare dead. See `isDriveWorkflow`. */
  static readonly DRIVE_KINDS: ReadonlySet<WorkflowKind> = DRIVE_KINDS;

  async get(sessionId: string, id: string): Promise<WorkflowRecord | undefined> {
    return (await this.listBySession(sessionId)).find((w) => w.id === id);
  }

  /**
   * Startup reconciliation: workflow/autopilot handlers run synchronously within a SINGLE process, so
   * any workflow still "active" when a fresh process loads the session was abandoned by a terminated
   * process (crash/kill/host reload) — a zombie. Mark such records `failed` (with a `stale` marker) so
   * the UI stops showing a non-running pipeline as active and the user can `/workflow resume`. Must run
   * at startup ONLY (before this process drives any new workflow), never per-request, or it would kill a
   * live run. Returns the reconciled ids.
   *
   * QA v61: **드라이브에만 적용한다.** 위 추론("active 인데 프로세스가 없다 → 좀비")은 뒤에서
   * 무언가 도는 종류에만 참이다. `prd`·`ralplan`·`team`·`ultragoal` 은 사람이 여러 번에 걸쳐
   * 쓰는 문서라 그 `active` 는 "열려 있음" 이고, 회수가 그것을 `failed` 로 만들고 있었다.
   * 실측(설치본, 1.6.30 과 1.6.31 동일): `/prd start` 다음 CLI 호출의 `/prd add` 가
   * "No active PRD" 였다 — 한 번 시작한 PRD 를 **두 번째 명령부터 쓸 수 없었다.**
   */
  async reconcileStaleActive(sessionId: string): Promise<string[]> {
    const active = (await this.active(sessionId)).filter(isDriveWorkflow);
    const stamp = new Date().toISOString();
    const reconciled: string[] = [];
    for (const wf of active) {
      wf.status = "failed";
      for (const stage of wf.stages) {
        if (stage.status === "running") {
          stage.status = "failed";
          stage.completedAt = stamp;
        }
      }
      wf.meta = {
        ...wf.meta,
        stale: true,
        errorMessage:
          (wf.meta?.errorMessage as string | undefined) ??
          "Pipeline process ended before completion (no live run detected on startup). Resume with /workflow resume.",
      };
      await this.save(wf);
      reconciled.push(wf.id);
    }
    return reconciled;
  }

  /** Reconcile zombie workflows across ALL sessions in this workspace — used at host startup when no
   * single session is known yet (e.g. the extension's resolveWebviewView). Best-effort per session. */
  async reconcileAllStale(): Promise<string[]> {
    const dir = path.join(this.omcDir(), "workflows");
    if (!existsSync(dir)) return [];
    let files: string[];
    try {
      files = (await readdir(dir)).filter((f) => f.endsWith(".json"));
    } catch {
      return [];
    }
    const ids: string[] = [];
    for (const file of files) {
      const sessionId = file.replace(/\.json$/, "");
      ids.push(...(await this.reconcileStaleActive(sessionId).catch(() => [])));
    }
    return ids;
  }

  async save(record: WorkflowRecord): Promise<void> {
    const file = this.sessionFile(record.sessionId);
    await withFileLock(`${file}.lock`, async () => {
      /*
       * 읽지 못한 것을 **"비어 있다" 로 삼키지 않는다** (QA v59).
       *
       * 이 블록은 읽고-고쳐-쓴다. 종전에는 `catch { records = []; }` 였고, 그러면 한 번의
       * 읽기 실패로 아래 `writeJsonAtomic` 이 **이 레코드 하나만 담아 파일을 덮는다** —
       * 그 세션의 autopilot·ralph·ultragoal 기록이 전부 사라진다. 파일이 손상된 경우가 더
       * 나쁘다: 조용히 덮어써서 손실을 확정한다.
       *
       * `listBySession` 은 이미 옳게 구분한다 — 파일이 없으면 `[]`, 읽기·파싱이 실패하면
       * 던진다. 그 올바름을 여기서 되돌리고 있었다. 이제 전파한다: 실패를 보이게 하는 것이
       * 남은 기록을 지우는 것보다 낫다.
       *
       * `CoworkStore` 에서 같은 계열을 고친 것과 같은 판단이다(항목 169).
       */
      const records = (await this.listBySession(record.sessionId)).filter((w) => w.id !== record.id);
      record.updatedAt = new Date().toISOString();
      records.unshift(record);
      await mkdir(path.dirname(file), { recursive: true });
      await writeJsonAtomic(file, records.slice(0, 50));
    });
    this.onUpdate?.(record);
  }

  /**
   * Plan 122 §5.3 (RC-05): objective-aware exclusive start. Under the session file lock, refuse to
   * spawn a second live workflow of the same kind: a live same-kind workflow for the SAME objective
   * is returned as `reused` so a re-issued drive is idempotent (V-05); one for a DIFFERENT objective
   * returns `busy` so the caller can queue/reject instead of silently starting a competing durable
   * drive. Only when no live same-kind workflow exists is a fresh record created. Unlike `create()`
   * (which always inserts), this reads + decides + writes inside ONE lock so two racing starts cannot
   * both create. `create()` stays for kinds/callers that manage their own exclusivity.
   */
  async startExclusive(
    sessionId: string,
    kind: WorkflowKind,
    objective: string,
    options: { driveId?: string; stageNames?: string[] } = {},
  ): Promise<StartExclusiveResult> {
    const digest = objectiveDigest(objective);
    const file = this.sessionFile(sessionId);
    let result: StartExclusiveResult | undefined;
    let created: WorkflowRecord | undefined;
    await withFileLock(`${file}.lock`, async () => {
      /*
       * 읽지 못한 것을 "비어 있다" 로 삼키지 않는다 (QA v59) — `save()` 의 같은 주석 참고.
       *
       * 여기는 더 무겁다. 빈 목록으로 판단하면 아래 `liveSameKind` 가 비고, **살아 있는
       * 드라이브가 있는데도 새 레코드를 만든다** — 이 함수가 존재하는 이유인 배타성이
       * 바로 그 자리에서 깨지고 한 세션에 경쟁하는 durable 드라이브가 둘 생긴다.
       */
      const records = await this.listBySession(sessionId);
      // A review checkpoint is still a live workflow: re-issuing the same objective must reuse the
      // paused record instead of creating a competing pipeline that reaches the same approval gate.
      const liveSameKind = records.filter((w) => w.kind === kind && (w.status === "active" || w.status === "paused"));
      const sameObjective = liveSameKind.find((w) => objectiveDigest(w.objective) === digest);
      if (sameObjective) {
        result = { outcome: "reused", record: sameObjective };
        return;
      }
      if (liveSameKind.length > 0) {
        result = { outcome: "busy", active: liveSameKind[0] };
        return;
      }
      const now = new Date().toISOString();
      created = {
        id: createId("wf"),
        sessionId,
        kind,
        title: objective.slice(0, 80),
        objective,
        status: "active",
        createdAt: now,
        updatedAt: now,
        stages: (options.stageNames ?? []).map((name) => ({ name, status: "pending" as const })),
        evidenceCount: 0,
        meta: options.driveId ? { objectiveDigest: digest, driveId: options.driveId } : { objectiveDigest: digest },
      };
      records.unshift(created);
      await mkdir(path.dirname(file), { recursive: true });
      await writeJsonAtomic(file, records.slice(0, 50));
      result = { outcome: "created", record: created };
    });
    if (created) this.onUpdate?.(created);
    // The lock body always assigns `result`; the fallback keeps the type sound without asserting.
    return result ?? { outcome: "created", record: created! };
  }

  async create(sessionId: string, kind: WorkflowKind, objective: string, stageNames: string[] = []): Promise<WorkflowRecord> {
    const now = new Date().toISOString();
    const record: WorkflowRecord = {
      id: createId("wf"),
      sessionId,
      kind,
      title: objective.slice(0, 80),
      objective,
      status: "active",
      createdAt: now,
      updatedAt: now,
      stages: stageNames.map((name) => ({ name, status: "pending" })),
      evidenceCount: 0,
    };
    await this.save(record);
    return record;
  }

  /** Append an evidence entry to the workflow's ledger and bump the record's evidenceCount. */
  async appendEvidence(record: WorkflowRecord, kind: string, summary: string, detail?: string): Promise<EvidenceEntry> {
    const entry: EvidenceEntry = { timestamp: new Date().toISOString(), workflowId: record.id, kind, summary, detail };
    const file = this.evidenceFile(record.id);
    const legacy = this.legacyEvidenceFile(record.id);
    await withFileLock(`${file}.lock`, async () => {
      await mkdir(path.dirname(file), { recursive: true });
      // Keep the ledger contiguous across the Plan 65 path move: if a workflow started writing to the
      // old omc/evidence path, carry those entries forward into the new file on first append.
      const existing = existsSync(file)
        ? await readFile(file, "utf8")
        : existsSync(legacy) ? await readFile(legacy, "utf8") : "";
      await writeFile(file, `${existing}${JSON.stringify(entry)}\n`, "utf8");
    });
    record.evidenceCount += 1;
    await this.save(record);
    return entry;
  }

  /** Plan 53 §3 — persist an approved execution-plan artifact under the central data folder's `omc/plans/` (1.8.0 S3a). */
  async writePlanArtifact(slug: string, content: string): Promise<string> {
    const safe = slug.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-+|-+$/g, "").slice(0, 60) || "plan";
    const file = path.join(this.omcDir(), "plans", `${safe}.md`);
    await mkdir(path.dirname(file), { recursive: true });
    await writeFile(file, content, "utf8");
    return file;
  }

  async readEvidence(workflowId: string): Promise<EvidenceEntry[]> {
    const file = existsSync(this.evidenceFile(workflowId)) ? this.evidenceFile(workflowId) : this.legacyEvidenceFile(workflowId);
    if (!existsSync(file)) return [];
    const raw = await readFile(file, "utf8");
    return raw
      .split("\n")
      .filter((line) => line.trim().length > 0)
      .map((line) => JSON.parse(line) as EvidenceEntry);
  }

  /** Plan 53 §4.7 — mark every active workflow for the session as cancelled. Returns the cancelled ids. */
  async cancelActive(sessionId: string): Promise<string[]> {
    // A PAUSED drive is still "live" to startExclusive (it blocks a new different-objective drive with
    // "busy"), and the busy message directs the user to run /cancel — so /cancel must terminate paused
    // drives too, not only active ones. Cancelling only "active" left a paused drive as an unclearable
    // deadlock that also survives restarts (reconcileStaleActive intentionally skips paused).
    const live = (await this.listBySession(sessionId)).filter((w) => w.status === "active" || w.status === "paused");
    for (const wf of live) {
      wf.status = "cancelled";
      await this.save(wf);
    }
    return live.map((w) => w.id);
  }
}
