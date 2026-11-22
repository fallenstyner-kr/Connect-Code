import { appendFile, lstat, mkdir, open, readFile, readdir, stat, writeFile, rm } from "node:fs/promises";
import { existsSync, readdirSync } from "node:fs";
import * as path from "node:path";
import { withFileLock } from "./AtomicFile.js";
import { workspaceStatePaths } from "./WorkspaceDataPaths.js";
import { redactSecrets } from "./LogRedaction.js";
import type { RuntimeEvent } from "./MessageTypes.js";

// Log contract: writes and legacy summary reads share LogRedaction; reads never rewrite old files.
// Failures use the existing health counters. No credentials or raw paths are added to diagnostics.

/**
 * Plan 65 (RB-1) — single log root resolver. Every log-bearing store (execution log, notification
 * log, workflow evidence ledger) writes under one directory so logs are not scattered across
 * `.connect-code/{logs,omc}`. `CONNECT_CODE_LOG_DIR` overrides the location: sub-agent CLI workers set
 * it to the PARENT workspace's `.connect-code/logs/agents/<taskId>` so their logs land in the parent's
 * unified tree instead of nesting a fresh `.connect-code` inside each worktree.
 */
/**
 * The folder name logs live in, directly under the workspace.
 *
 * **This is an exception to the plans.** Plan 65 (RB-1) and GUI_Plan 46 both
 * specify `.connect-code/logs/`, and every doc that names a log path names that
 * one. It was changed on 2026-08-09 by explicit user instruction: during
 * debugging the logs have to be somewhere a person can find without knowing to
 * look inside a dotted directory, so they go in a plainly named `LOG/` beside
 * the work.
 *
 * Two consequences that are easy to miss and are handled elsewhere:
 *
 * 1. `.gitignore` covered `.connect-code/` as a whole. `LOG/` is a new
 *    top-level name and is ignored explicitly — without that entry the first
 *    run after this change would offer a day of execution logs for commit.
 * 2. The undo store excluded `.connect-code/**`; `LOG/**` joins it, or an undo
 *    would try to restore log files it has no business touching.
 *
 * Changing this back is one constant.
 */
export const LOGS_DIR_NAME = "LOG";

/**
 * `logging.execution.directory`, once a host has loaded its settings.
 *
 * A module-level seam rather than a parameter because `resolveLogsDir` is called
 * from a dozen places several layers below anything that holds a settings
 * object; threading it through all of them to carry one optional string would
 * be a large change for no extra correctness. Same shape as
 * `setMcpResourceRootOverride`, which exists for the same reason.
 *
 * `undefined` means "not configured" and restores the default.
 *
 * ## Why one process-wide value is safe with several workspaces open
 *
 * Because every workspace resolves the *same* value. `logging.execution.*` is
 * `scope: "machine"` and is on `WORKSPACE_BLOCKED_LOGGING_KEYS`, so a workspace
 * settings file cannot set it — `partitionWorkspaceSettings` drops it before
 * the layers merge (`DesktopSettingsRepository`). Two runs in this process
 * therefore cannot disagree about where logs go, and the last writer cannot
 * redirect another workspace's logs.
 *
 * That safety lives in a different file, so it is pinned by a test rather than
 * left to be re-derived: `desktop/test/unit/workspace-settings-scope.test.ts`.
 * If this key ever gains a workspace scope, this seam has to become per-call —
 * a global would start writing one project's logs into another's folder.
 */
let configuredLogsDir: string | undefined;

export function setConfiguredLogsDir(directory: string | undefined): void {
  const trimmed = directory?.trim();
  configuredLogsDir = trimmed && trimmed.length > 0 ? trimmed : undefined;
}

/**
 * Where this workspace's execution log goes.
 *
 * Precedence, strongest first:
 *
 * 1. `CONNECT_CODE_LOG_DIR` — set per process by CI and by sub-agent workers to
 *    redirect one run. It stays on top: a stored user preference must not
 *    override what the surrounding process explicitly asked for, or a worker
 *    would write into the parent's directory and the isolation would be gone.
 * 2. `logging.execution.directory` — the user's choice, for when the workspace
 *    itself cannot hold logs (synced folder, read-only checkout, network share).
 * 3. the central data folder, `~/.connect-code/workspaces/<slug>-<key>/logs` (1.8.0). Nothing is
 *    written into the workspace, so no `.gitignore` is created or edited either.
 */
export function resolveLogsDir(workspaceRoot: string): string {
  const override = process.env.CONNECT_CODE_LOG_DIR;
  if (override && override.trim().length > 0) return override.trim();
  if (configuredLogsDir) return configuredLogsDir;
  return workspaceStatePaths(workspaceRoot).logs;
}

/**
 * Plan 115 (R-1) — the log segments a run's events *could* be in, by date.
 *
 * A run almost always spans one file; one that crosses midnight spans two, and size rotation can
 * make either of those several segments. Paths come back relative to `workspaceRoot` so callers
 * print a short, portable pointer instead of an absolute path.
 *
 * This is the **candidate** step and deliberately answers a cheaper question than the one callers
 * ask: it confirms the files exist, not that this run wrote to them. Use
 * {@link logFilesContainingRun} for a pointer that has been checked.
 */
export function logFilesForRun(workspaceRoot: string, startedAtIso: string, finishedAtIso: string): string[] {
  const dir = resolveLogsDir(workspaceRoot);
  const dates = new Set([startedAtIso.slice(0, 10), finishedAtIso.slice(0, 10)].filter((d) => /^\d{4}-\d{2}-\d{2}$/.test(d)));
  /*
   * 하루가 여러 segment일 수 있다 (GUI_Plan 46 D-9).
   *
   * 크기 회전이 생긴 뒤로 `exec-<날짜>.jsonl` 하나만 보면 그날의 뒤쪽 절반을 가리키지 못한다.
   * 디렉터리를 실제로 읽어 그 날짜의 segment를 전부 모은다 — 이름을 조립하는 방식으로는
   * 몇 번까지 있는지 알 수 없다.
   */
  const names = existsSync(dir)
    ? readdirSync(dir, { withFileTypes: true }).filter((entry) => entry.isFile()).map((entry) => entry.name)
    : [];
  return names
    .filter((name) => SEGMENT_NAME.test(name))
    .filter((name) => dates.has(name.slice(5, 15)))
    .sort(compareSegmentNames)
    .map((name) => path.join(path.basename(dir), name));
}

/**
 * Plan 115 (R-1), GUI_Plan 46 D-9 — the log segments that actually contain this run.
 *
 * ## Why the date answer was not enough
 *
 * `MemoryRecord.logFiles` documents an empty array as "computed, but this run produced no loggable
 * events". {@link logFilesForRun} could not deliver that: it answered "these segments exist for
 * those dates", so a run that logged nothing still got a pointer to whatever else was written that
 * day, and size rotation widened the gap — every segment of the date came back, not the one the run
 * was in. The producer's own comment said so; the field's comment claimed the stronger meaning. One
 * of the two had to move, and the weaker one is the one nobody wants: a pointer into a file with
 * nothing of yours in it reads as "the log is missing", which is a different problem entirely.
 *
 * ## Why this is affordable now and was not before
 *
 * Confirming used to mean `readAll()` — 65 ms and ~40 MiB to answer one question (GUI_Plan 46 G7).
 * Streaming replaced that, so the check costs a scan of the run's own one or two dates, stopping at
 * the first matching line in each file. The reason the cheap answer was chosen is gone.
 */
export async function logFilesContainingRun(
  workspaceRoot: string,
  runId: string,
  startedAtIso: string,
  finishedAtIso: string,
): Promise<string[]> {
  const confirmed: string[] = [];
  for (const relative of logFilesForRun(workspaceRoot, startedAtIso, finishedAtIso)) {
    let found = false;
    await visitFileEntries(path.join(path.dirname(resolveLogsDir(workspaceRoot)), relative), (entry) => {
      if (entry.runId !== runId) return true;
      found = true;
      // One hit settles it; the rest of the file cannot change the answer.
      return false;
    });
    if (found) confirmed.push(relative);
  }
  return confirmed;
}

/**
 * `exec-YYYY-MM-DD.jsonl` (segment 0) 또는 `exec-YYYY-MM-DD.NNN.jsonl` (회전분).
 *
 * 무접미 이름을 유지하는 것이 요건이다 — 기존 설치의 파일이 전부 그 형태이고, 읽지 못하게
 * 되는 순간 그것은 데이터 손실이다.
 */
const SEGMENT_NAME = /^exec-(\d{4}-\d{2}-\d{2})(?:\.(\d{3}))?\.jsonl$/;

/** 파일 하나의 (날짜, segment 번호). 형식이 아니면 `undefined`. */
export function parseSegmentName(name: string): { date: string; segment: number } | undefined {
  const match = SEGMENT_NAME.exec(name);
  if (!match) return undefined;
  return { date: match[1]!, segment: match[2] === undefined ? 0 : Number.parseInt(match[2], 10) };
}

/**
 * 오래된 것 먼저.
 *
 * 문자열 정렬로는 안 된다: `.`(0x2E) < `j`(0x6A)이므로 `exec-D.001.jsonl`이
 * `exec-D.jsonl`보다 **앞선다** — segment 0이 회전분보다 뒤로 가서 조회 순서가 뒤집힌다.
 */
function compareSegmentNames(a: string, b: string): number {
  const left = parseSegmentName(a);
  const right = parseSegmentName(b);
  if (!left || !right) return a.localeCompare(b);
  return left.date === right.date ? left.segment - right.segment : left.date.localeCompare(right.date);
}

/**
 * Plan 57 §3.1 — append-only execution log. Persists selected RuntimeEvents and slash-command audit
 * entries so a crashed/aborted run can be reconstructed after the fact. Daily-rotated JSONL under
 * `.connect-code/logs/exec-YYYY-MM-DD.jsonl`; local-first (no SQLite), secrets are redacted before write.
 *
 * ## 로그 계약 (GUI_Plan 46, 이 파일이 로그에 대해 보장하는 것)
 *
 * 이 파일은 실행 로그의 **유일한 쓰기 경로**다. 새 로그를 남기려는 코드는 이벤트를 발행하거나
 * `record()`를 호출하며, 다음 세 가지는 여기서 한 번만 보장된다.
 *
 *  1. **마스킹**: 모든 `summary`가 `redactSecrets`(`LogRedaction.ts`)를 지난다. 이 경로를
 *     우회하는 쓰기를 만들지 않는다. GUI_Plan 46 §23에서 종전 규칙의 커버리지가 3/16으로
 *     측정되어 S10-A에서 강화되었다.
 *  2. **상한**: `maxEntryBytes`(문자 수)로 절단하고, 그 위에 `maxEntryBytes×4` 바이트 천장을
 *     둔다. 설정의 **의미는 문자 수 그대로다** — 같은 숫자를 바이트로 재해석하면 한글 요약이
 *     1/3로 잘리는데(실측: `slice(0,2000)`의 한글 = 6,000 B), 이미 그 값을 적어둔 사용자는
 *     그것을 요구한 적이 없다. 절단은 코드포인트 경계에서 한다(S10-D).
 *  3. **무해성**: 기록 실패는 호출자에게 전파되지 않는다(`recordEvent`의 큐가 삼킨다).
 *     로그가 실패해도 에이전트 실행은 계속된다.
 *
 * **레벨**(`ExecutionLogLevel`)은 저장 시점에 필터한다. 발행(emit)은 필터하지 않는다 —
 * 이벤트는 UI 스트리밍도 쓰므로 발행을 막으면 화면이 깨진다.
 */
export type ExecutionLogKind =
  | "run-start"
  | "run-end"
  | "tool-call"
  | "tool-result"
  | "tool-error"
  | "slash-command"
  | "permission"
  | "retry"
  | "recovery"
  | "workflow"
  | "provider-lane"
  | "drive-recovery"
  /** GUI_Plan 46 S10-C — what retention is about to delete, and what it deleted. */
  | "retention"
  /** GUI_Plan 46 S5 — a named step *inside* one unit of work (tool, subsystem). */
  | "trace"
  /** GUI_Plan 46 S6 — one provider attempt: which profile/model, how long, what came back. */
  | "provider"
  /** GUI_Plan 46 S7 — one MCP server interaction: startup, or a single tool call. */
  | "mcp"
  /** GUI_Plan 46 S8 — a unit of background work that does not go through the runtime. */
  | "job"
  | "error";

/**
 * How much detail is persisted (GUI_Plan 46 §2 D-3).
 *
 * `action` reproduces the pre-GUI_Plan-46 entry set exactly, which is what makes the upgrade
 * verifiable: a user who wants the old volume back has a setting for it, and the test suite has a
 * regression baseline. `trace` is the only level that persists `trace-step`.
 */
export type ExecutionLogLevel = "action" | "detail" | "trace";

const LEVEL_RANK: Record<ExecutionLogLevel, number> = { action: 0, detail: 1, trace: 2 };

/** True when `required` detail is at or below the configured level. */
export function levelAllows(configured: ExecutionLogLevel, required: ExecutionLogLevel): boolean {
  return LEVEL_RANK[configured] >= LEVEL_RANK[required];
}

export interface ExecutionLogEntry {
  ts: string;
  runId?: string;
  sessionId?: string;
  kind: ExecutionLogKind;
  name?: string;
  status?: string;
  durationMs?: number;
  summary?: string;
  /** Policy tag labels attached to permission decisions (e.g. "run-auto", "critical", "tool-access:disabled"). */
  policyTags?: string[];
  /** Plan 122 RC-12: correlation ID carried by the source event (workflow-update carries workflowId),
   * so an auditor can tie an Autopilot workflow's lifecycle to the provider/tool events in the same log. */
  workflowId?: string;

  /*
   * GUI_Plan 46 §D-7 v2 fields. All optional, so a reader that predates them (and a v1 log file)
   * stays valid — `RunHistoryService` and `run_log_lookup` read this shape.
   */
  /** Ties every entry of one tool invocation together, including its `trace` steps. */
  toolCallId?: string;
  /** The function or step that produced this entry (`trace` kind). */
  fn?: string;
  /** Which level this entry required, so a reader can tell why a log is sparse. */
  level?: ExecutionLogLevel;
  /**
   * Per-process monotonic sequence.
   *
   * File order already records ordering, but two processes appending to the same day file
   * interleave, and a same-millisecond `ts` cannot be broken by timestamp alone. `writerId`
   * distinguishes the processes; `seq` orders within one (GUI_Plan 46 G8 — `seq` alone is not a
   * global order and must not be read as one).
   */
  seq?: number;
  /** Identifies the writing process for the lifetime of that process. */
  writerId?: string;
  /**
   * Whether this entry belongs to a run, or only to a session (GUI_Plan 46 G13/S10-B).
   *
   * Measured across 47 log files: **75% of entries carry no `runId`**, almost all of them
   * `slash-command`. That looked like data loss and is not — a slash command such as `/status` or
   * `/help` does not run inside a run, so there is no id to attach. Inventing one would be worse
   * than the gap.
   *
   * So the distinction is recorded instead: `scope: "session"` means *not applicable*, and a missing
   * `runId` with `scope: "run"` would mean *lost*. Optional, so v1 files and older readers are
   * unaffected — an entry written before this field simply says nothing either way.
   */
  scope?: "run" | "session";
}

/**
 * How many appends may be waiting at once (GUI_Plan 46 G8).
 *
 * `recordEvent` is fire-and-forget at every call site, so nothing upstream applies back-pressure. If
 * the disk stalls — a network drive, an antivirus scan, a lock held by another process — the queue is
 * the only thing between that stall and unbounded memory growth inside a long run.
 *
 * Set far above any real burst: a run producing 1,000 unwritten events has a filesystem problem, not
 * a logging problem. Crossing it drops the *newest* entries and counts them, because the entries
 * already queued are the ones that explain how the run reached this state.
 */
const MAX_PENDING_APPENDS = 1000;

/** Bytes read per step when walking a file backwards for `tail`. */
const TAIL_CHUNK_BYTES = 64 * 1024;
/** Upper bound on a single backwards walk, so one enormous day file cannot become an unbounded read. */
const MAX_TAIL_SCAN_BYTES = 8 * 1024 * 1024;

/** Write-path counters (GUI_Plan 46 G11). */
export interface ExecutionLogHealth {
  /** Entries successfully appended by this store instance. */
  written: number;
  /** Appends that threw — disk full, permissions, lock timeout. */
  failed: number;
  /** Entries refused because the pending queue was already at its bound. */
  dropped: number;
  /** Most recent failure message, for a host to surface once rather than per event. */
  lastError?: string;
  /** Segments this store created by rotating past `SEGMENT_MAX_BYTES`. */
  rotations: number;
  /** Closed segments deleted to stay under `maxTotalMiB`. */
  quotaDeleted: number;
}

/**
 * Size at which a day's log rotates into `exec-YYYY-MM-DD.NNN.jsonl` (GUI_Plan 46 D-9).
 *
 * Paired with the 16 MiB floor on `maxTotalMiB`: together they guarantee the active segment alone
 * can never exceed the quota, so quota enforcement always has something it is *allowed* to delete
 * (§8.4). Break either half and a full disk becomes unrecoverable without manual deletion.
 */
export const SEGMENT_MAX_BYTES = 16 * 1024 * 1024;

/** Lower bound on `logging.execution.maxTotalMiB`. Must stay ≥ the segment cap above. */
export const MIN_TOTAL_MIB = 16;

/**
 * How long after its last sign of life a run may be declared interrupted (GUI_Plan 46 D-12).
 *
 * Deliberately generous. The cost of waiting is a stale-looking entry for a few minutes; the cost of
 * being early is writing `interrupted` about a run that is still going, which is a false record — and
 * a false record is worse than a missing one.
 */
export const ORPHAN_GRACE_MS = 5 * 60 * 1000;

/** Upper bound on the open-run map while scanning, so a corrupt tree cannot exhaust memory. */
const MAX_OPEN_RUNS_SCANNED = 10_000;

/** `p1234` → `1234`. Anything else → undefined, which the caller treats as "cannot tell". */
function parseWriterPid(writerId: string | undefined): number | undefined {
  const match = /^p(\d{1,10})$/.exec(writerId ?? "");
  if (!match) return undefined;
  const pid = Number.parseInt(match[1]!, 10);
  return Number.isSafeInteger(pid) && pid > 0 ? pid : undefined;
}

/**
 * Is that process still running?
 *
 * `process.kill(pid, 0)` sends no signal — it only asks the kernel whether the pid is addressable.
 * Measured at 0.018 ms against 542.7 ms for a filtered `tasklist` on this machine (§25 Q4).
 *
 * **`EPERM` means alive**: the process exists but belongs to another user. Reading that as "gone"
 * would let one user's session close out another's runs.
 */
function defaultProcessAlive(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    if ((error as { code?: string }).code === "EPERM") return true;
    // ESRCH — no such process. Anything else is an answer we do not understand, and the safe
    // reading of "I do not know" is "still alive" (D-19).
    return (error as { code?: string }).code !== "ESRCH" ? true : false;
  }
}

/** What one reconciliation pass did, so a host can report it without re-deriving anything. */
export interface OrphanReconciliation {
  /** Runs whose `run-end` was **actually written**. */
  closed: number;
  /** Runs left alone because their process is still running. */
  skippedAlive: number;
  /** Runs left alone because the grace window has not elapsed. */
  skippedInGrace: number;
  /**
   * Runs judged dead whose closing entry could not be written.
   *
   * Kept separate from `closed` because the two mean opposite things to whoever reads the log:
   * one says the record is there, the other says the run is still open and nobody has said so.
   * The common cause is the crashed process's own lock file, which cannot be broken until it is
   * `STALE_LOCK_MS` old — so a fast restart lands exactly here.
   */
  failed: number;
  runIds: string[];
}

/** Sub-directory holding one log tree per delegated sub-agent task (`SubagentRunner`). */
const AGENT_LOGS_DIR = "agents";

/** Name of the deferred-deletion marker inside the log directory. */
const PRUNE_PLAN_FILE = ".prune-plan.json";
/** Deleting a long-neglected tree must not stall a startup path; the rest goes on the next pass. */
const MAX_PRUNE_PER_PASS = 60;

/** What a deferred retention pass intends to do, written before it does it. */
export interface PrunePlan {
  retentionDays: number;
  plannedAt: string;
  files: string[];
  bytes: number;
}

/** What one `maxTotalMiB` pass did. `overBy > 0` means the quota could not be met (§8.4). */
export interface QuotaOutcome {
  deleted: number;
  bytesBefore: number;
  bytesAfter: number;
  /** Bytes still above the limit after deleting everything this pass was allowed to delete. */
  overBy: number;
}

export interface PruneOutcome {
  deleted: number;
  /** Files that were identified but deliberately left in place this pass. */
  deferred: number;
  files: string[];
  bytes: number;
}

export interface LastRunCheckpoint {
  runId: string;
  sessionId?: string;
  promptSummary?: string;
  stopReason?: string;
  lastTool?: string;
  lastError?: string;
  finishedAt: string;
}

const DEFAULT_MAX_ENTRY_BYTES = 2000;

/**
 * Where each `trace-step` category lands, and what level it costs (GUI_Plan 46 S6/S7/S8).
 *
 * The split is about what the entry answers. A tool's internal steps answer "where inside this call
 * did it stop" — worth having while narrowing a failure, pure volume otherwise, so `trace`. A
 * provider attempt, an MCP call, or a background job answers "which subsystem did this run talk to
 * and how long did it take", which is the question `detail` exists for and the one G2 recorded as
 * unanswerable from the log.
 */
const TRACE_CATEGORY: Record<"tool" | "provider" | "mcp" | "job", { kind: ExecutionLogKind; level: ExecutionLogLevel }> = {
  tool: { kind: "trace", level: "trace" },
  provider: { kind: "provider", level: "detail" },
  mcp: { kind: "mcp", level: "detail" },
  job: { kind: "job", level: "detail" },
};

type MappedEntry = Pick<ExecutionLogEntry, "kind" | "name" | "status" | "summary" | "policyTags" | "workflowId" | "toolCallId" | "fn" | "durationMs" | "level">;

/**
 * Select and shape the RuntimeEvents worth persisting; returns undefined for noise events.
 *
 * `level` filters here rather than at the emit site: the same events drive the UI, so suppressing
 * them at the source would blank the screen (GUI_Plan 46 §2 D-3).
 *
 * The `action` branch below is deliberately byte-identical to the pre-GUI_Plan-46 mapping — it is
 * the regression baseline the existing `test/execution-log.test.ts` asserts against, and any change
 * to it means the upgrade altered what an existing install records.
 */
function mapRuntimeEvent(event: RuntimeEvent, level: ExecutionLogLevel = "detail"): MappedEntry | undefined {
  switch (event.type) {
    case "tool-call":
      return { kind: "tool-call", name: event.name, summary: safeStringify(event.input), toolCallId: event.toolCallId };
    case "tool-result":
      return { kind: "tool-result", name: event.name, status: "ok", summary: safeStringify(event.result), toolCallId: event.toolCallId };
    case "tool-error":
      return { kind: "tool-error", name: event.name, status: "error", summary: event.message, toolCallId: event.toolCallId };
    case "permission-result": {
      const tags = event.policyTags?.length ? ` [${event.policyTags.join(",")}]` : "";
      return { kind: "permission", name: event.tool, status: event.approved ? "approved" : "denied", summary: `${event.reason}${tags}`, policyTags: event.policyTags };
    }
    case "retry":
      return { kind: "retry", status: `attempt ${event.attempt}`, summary: event.message };
    case "recovery":
      return { kind: "recovery", name: event.tool, summary: event.errorSummary };
    case "error":
      return { kind: "error", status: event.fatal ? "fatal" : "error", summary: event.message };
    case "workflow-update":
      return { kind: "workflow", name: event.kind, status: event.status, summary: `${event.currentStage} | evidence ${event.evidenceCount}${event.errorMessage ? ` | ${event.errorMessage}` : ""}`, workflowId: event.workflowId };
    /*
     * GUI_Plan 46 S5. Only persisted at `trace`, because these are the inside of one unit of work:
     * useful when narrowing a failure, pure volume the rest of the time.
     */
    case "trace-step": {
      const category = event.category ?? "tool";
      const required = TRACE_CATEGORY[category].level;
      if (!levelAllows(level, required)) return undefined;
      return {
        kind: TRACE_CATEGORY[category].kind,
        name: event.name,
        fn: event.fn,
        status: event.status,
        summary: event.detail,
        durationMs: event.durationMs,
        toolCallId: event.toolCallId,
        level: required,
      };
    }
    default:
      return undefined;
  }
}

/** Exported for testing only — exposes mapRuntimeEvent without making it part of the public API. */
export const mapRuntimeEventForTest = mapRuntimeEvent;

/**
 * How much of a value may become a log summary *before* truncation (GUI_Plan 46 S10-D).
 *
 * Generous relative to `maxEntryBytes` (default 2,000) because this is not the display limit — it is
 * the allocation limit. The entry is still cut to `maxEntryBytes` afterwards; this only stops the
 * intermediate string from being the size of the value itself.
 */
const MAX_STRINGIFY_CHARS = 64 * 1024;
/** Per-string bound inside a stringified object, so one huge field cannot fill the whole budget. */
const MAX_FIELD_CHARS = 4 * 1024;

/**
 * Cut a string without splitting a surrogate pair (GUI_Plan 46 G6/S10-D).
 *
 * `slice(0, n)` counts UTF-16 units, so an odd cut through an emoji leaves a lone surrogate
 * (measured). `JSON.stringify` escapes it so the file stays parseable, but every tool that reads the
 * log afterwards — grep, jq, an editor — shows a replacement character where a real one was.
 */
/**
 * How many UTF-8 bytes one entry may reach, as a multiple of the configured character cap.
 *
 * **This deliberately does not change what `maxEntryBytes` means** (GUI_Plan 46 S10-D, redesigned).
 * Reinterpreting the existing setting as bytes would silently cut Korean summaries to a third of
 * their length — measured: `slice(0, 2000)` of Hangul is 6,000 UTF-8 bytes — and this project's
 * messages are Korean. Users who already wrote `2000` did not ask for that.
 *
 * So the character cap stays authoritative and this is a ceiling above it. 4× is the theoretical
 * maximum for any character count, so **no entry that exists today is affected** (measured maximum
 * across 47 log files: 7,205 bytes, under the 8,000-byte ceiling for the default). What it does buy
 * is a bound: a pathological entry can no longer be arbitrarily larger than the setting implies.
 */
const ENTRY_BYTE_CEILING_FACTOR = 4;

/** Apply the character cap, then the byte ceiling, both on code-point boundaries. */
function capSummary(text: string, maxChars: number): string {
  const byChars = truncateAtCodePoint(text, maxChars);
  const ceiling = maxChars * ENTRY_BYTE_CEILING_FACTOR;
  if (utf8Length(byChars) <= ceiling) return byChars;
  // Only reached by text that is mostly multi-byte AND at the cap. Step down until it fits rather
  // than computing an index: the relationship between characters and bytes is not fixed.
  let cut = byChars;
  while (cut.length > 0 && utf8Length(cut) > ceiling) {
    cut = truncateAtCodePoint(cut, Math.max(0, cut.length - Math.ceil((utf8Length(cut) - ceiling) / 3)));
  }
  return cut;
}

/** UTF-8 byte length without allocating a Buffer. */
function utf8Length(text: string): number {
  let bytes = 0;
  for (const character of text) {
    const code = character.codePointAt(0) ?? 0;
    bytes += code < 0x80 ? 1 : code < 0x800 ? 2 : code < 0x10000 ? 3 : 4;
  }
  return bytes;
}

export function truncateAtCodePoint(text: string, maxChars: number): string {
  if (maxChars <= 0) return "";
  if (text.length <= maxChars) return text;
  const cut = text.slice(0, maxChars);
  // A high surrogate at the end has lost its pair; drop it rather than emit half a character.
  return /[\uD800-\uDBFF]$/.test(cut) ? cut.slice(0, -1) : cut;
}

/**
 * Serialise a tool input or result for the log, bounded at every step.
 *
 * The problem this solves is not the size of the *entry* — `record()` already caps that. It is that
 * the old `JSON.stringify(value)` ran over the whole value first, so a 50 MiB tool result produced a
 * 50 MiB string and only then kept 2,000 characters of it. That allocation, on the log path of every
 * tool call, is what GUI_Plan 46 G6 flagged as the real hazard behind the entry cap.
 *
 * Two bounds: individual strings inside the object are truncated by the replacer, and the finished
 * output is truncated again. Neither changes what a normal entry looks like — everything here is far
 * above the entry cap.
 */
function safeStringify(value: unknown): string {
  if (typeof value === "string") return truncateAtCodePoint(value, MAX_STRINGIFY_CHARS);
  try {
    const json = JSON.stringify(value, (_key, item: unknown) =>
      typeof item === "string" && item.length > MAX_FIELD_CHARS
        ? `${truncateAtCodePoint(item, MAX_FIELD_CHARS)}…(+${item.length - MAX_FIELD_CHARS} chars)`
        : item);
    return truncateAtCodePoint(json ?? String(value), MAX_STRINGIFY_CHARS);
  } catch {
    // Circular structures and throwing getters land here, as they always did.
    return truncateAtCodePoint(String(value), MAX_STRINGIFY_CHARS);
  }
}

/**
 * Redact obvious secret tokens before persisting a log summary (Plan 57 §3.1 safety).
 *
 * Kept as a name rather than replaced: `RunHistoryService` imports it, and renaming would leave a
 * caller silently on an unmasked path. The rules moved to `LogRedaction.ts` when GUI_Plan 46 §23
 * measured this function's coverage at 3 of 16 real secret shapes — including Anthropic keys, which
 * this project supports, and the JSON field form, which is what tool input actually looks like here.
 */
export function redactLogSecrets(text: string): string {
  return redactSecrets(text);
}

/** Current masking also protects legacy summaries on every public read path; disk bytes stay untouched. */
function maskReadEntry(entry: ExecutionLogEntry): ExecutionLogEntry {
  return typeof entry?.summary === "string" ? { ...entry, summary: redactLogSecrets(entry.summary) } : entry;
}

/** Parse JSONL text lines, skipping anything unparsable. */
function parseLines(lines: readonly string[]): ExecutionLogEntry[] {
  const entries: ExecutionLogEntry[] = [];
  for (const line of lines) {
    if (line.trim().length === 0) continue;
    try {
      entries.push(maskReadEntry(JSON.parse(line) as ExecutionLogEntry));
    } catch {
      // A corrupted or half-written last line must not fail the whole read. This is the normal state
      // of the current day file while a run is appending to it.
    }
  }
  return entries;
}

/** Visit one file's entries oldest-first. Returns false when the visitor asked to stop. */
async function visitFileEntries(file: string, visit: (entry: ExecutionLogEntry) => boolean | void): Promise<boolean> {
  const raw = await readFile(file, "utf8").catch(() => "");
  for (const line of raw.split("\n")) {
    if (line.trim().length === 0) continue;
    let entry: ExecutionLogEntry;
    try {
      entry = maskReadEntry(JSON.parse(line) as ExecutionLogEntry);
    } catch {
      continue;
    }
    if (visit(entry) === false) return false;
  }
  return true;
}

/**
 * The last `maxLines` complete lines of a file, read backwards in chunks.
 *
 * Reading the whole file to answer `tail 20` is what made a small query cost the size of the log
 * (GUI_Plan 46 G7). Walking backwards costs the size of the answer instead.
 *
 * Falls back to a whole-file read when the handle cannot be opened, because a correct answer from a
 * slower path beats an empty one — this is a query, not a boundary.
 */
async function readTailLines(file: string, maxLines: number): Promise<string[]> {
  if (maxLines <= 0) return [];
  let handle: Awaited<ReturnType<typeof open>> | undefined;
  try {
    handle = await open(file, "r");
    const { size } = await handle.stat();
    if (size === 0) return [];
    let position = size;
    let scanned = 0;
    let text = "";
    const decoder = new TextDecoder();
    while (position > 0 && scanned < MAX_TAIL_SCAN_BYTES) {
      const length = Math.min(TAIL_CHUNK_BYTES, position);
      position -= length;
      const buffer = new Uint8Array(length);
      await handle.read(buffer, 0, length, position);
      scanned += length;
      // Decoding each chunk separately would split a multi-byte character at the boundary; decoding
      // the accumulated prefix each time is correct and cheap at these sizes.
      text = decoder.decode(buffer) + text;
      // `- 1` because a trailing newline produces one empty final element.
      const complete = text.split("\n").length - 1;
      if (complete >= maxLines) break;
    }
    const lines = text.split("\n").filter((line) => line.trim().length > 0);
    // The first line of the window may be a fragment when the scan stopped mid-file.
    const usable = position > 0 && lines.length > 0 ? lines.slice(1) : lines;
    return usable.slice(-maxLines);
  } catch {
    const raw = await readFile(file, "utf8").catch(() => "");
    return raw.split("\n").filter((line) => line.trim().length > 0).slice(-maxLines);
  } finally {
    await handle?.close().catch(() => undefined);
  }
}

export class ExecutionLogStore {
  // Plan 115 (R-6): recordEvent() call sites are fire-and-forget (`void execLog.recordEvent(...)`),
  // so without ordering the lock-per-append pattern could interleave writes out of event order, and a
  // caller checking "what got logged" immediately after a run resolves could race an in-flight write.
  // Chaining every recordEvent onto this queue preserves append order and gives callers a flush() point.
  private appendQueue: Promise<unknown> = Promise.resolve();
  /** GUI_Plan 46 §D-7: per-process ordering, paired with `writerId`. Never a global order. */
  private seq = 0;
  /** Appends accepted but not yet settled. Bounded by MAX_PENDING_APPENDS (G8). */
  private pending = 0;
  private readonly health = { written: 0, failed: 0, dropped: 0, lastError: undefined as string | undefined };

  constructor(
    private workspaceRoot: string,
    private maxEntryBytes = DEFAULT_MAX_ENTRY_BYTES,
    /**
     * How much detail to persist. Defaults to `detail` so an existing caller that has not been
     * updated keeps recording everything it recorded before — the new levels only ever *add*
     * (`trace`) or *subtract by request* (`action`).
     */
    private level: ExecutionLogLevel = "detail",
    /**
     * Identifies this writing process. Defaults to the pid, which is enough to tell two
     * concurrently-appending hosts apart in one day file.
     */
    private writerId = `p${process.pid}`,
    /**
     * Size at which a day's log rotates into the next segment (GUI_Plan 46 D-9).
     *
     * Injectable so a test can drive rotation and quota without writing tens of megabytes. The
     * default is the shipped value; nothing in production passes anything else.
     */
    private segmentMaxBytes = SEGMENT_MAX_BYTES,
  ) {}

  /** Segments this store created by rotating. Surfaced through {@link healthSnapshot}. */
  private rotations = 0;
  /** Closed segments this store deleted to stay under `maxTotalMiB`. */
  private quotaDeleted = 0;

  private dir(): string {
    return resolveLogsDir(this.workspaceRoot);
  }

  /** Segment 0 of a day. `date` is injectable for deterministic tests. */
  private fileFor(date = new Date()): string {
    const day = date.toISOString().slice(0, 10); // YYYY-MM-DD
    return path.join(this.dir(), `exec-${day}.jsonl`);
  }

  private segmentFile(day: string, segment: number): string {
    return segment === 0
      ? path.join(this.dir(), `exec-${day}.jsonl`)
      : path.join(this.dir(), `exec-${day}.${String(segment).padStart(3, "0")}.jsonl`);
  }

  /**
   * The file this append should go to, rotating first when the current one is full.
   *
   * ## 왜 회전이 필요한가
   *
   * 회전이 없으면 하루치가 파일 하나이고, 그 파일은 **오늘의 active segment**라 어떤 정리도
   * 건드릴 수 없다. 즉 하루 안에서 로그가 커지는 상황에 대해 `maxTotalMiB`가 할 수 있는 일이
   * 없다 — 지울 수 있는 것이 어제 것뿐이기 때문이다. 회전은 quota가 작동할 수 있는 단위를
   * 만든다(GUI_Plan 46 D-9, §8.4).
   *
   * ## 순서
   *
   * 회전은 **날짜 단위 lock**(`exec-<날짜>.rotate.lock`) 안에서 마지막 번호와 크기를 다시 읽고
   * 결정한다. append 자체는 그 뒤 segment lock에서 한다. lock 순서는 항상 rotation → segment이며
   * 반대로 잡지 않는다 — 두 프로세스가 서로 반대 순서로 잡으면 교착한다(§8.2).
   *
   * 크기 확인은 캐시하지 않는다. 다른 프로세스가 같은 segment에 쓰고 있을 수 있고, 캐시된
   * 크기로 판단하면 두 프로세스가 각자 "아직 여유 있다"고 믿어 상한을 넘긴다.
   */
  private async resolveActiveSegment(date: Date): Promise<string> {
    const day = date.toISOString().slice(0, 10);
    const dir = this.dir();
    await mkdir(dir, { recursive: true });

    const highest = await this.highestSegment(day);
    const current = this.segmentFile(day, highest);
    const size = (await stat(current).catch(() => undefined))?.size ?? 0;
    if (size < this.segmentMaxBytes) return current;

    let rotated = current;
    await withFileLock(path.join(dir, `exec-${day}.rotate.lock`), async () => {
      // lock 안에서 다시 읽는다. 우리가 기다리는 동안 다른 프로세스가 이미 회전했을 수 있고,
      // 그러면 우리는 새 segment를 하나 더 만드는 대신 그것을 쓰면 된다.
      const latest = await this.highestSegment(day);
      const latestFile = this.segmentFile(day, latest);
      const latestSize = (await stat(latestFile).catch(() => undefined))?.size ?? 0;
      if (latestSize < this.segmentMaxBytes) {
        rotated = latestFile;
        return;
      }
      const next = this.segmentFile(day, latest + 1);
      // `appendFile`로 만든다 — `writeFile`은 이미 있는 파일을 비운다. 회전 도중 다른
      // 프로세스가 그 번호에 이미 쓰기 시작했다면 그 내용을 지우게 된다.
      await appendFile(next, "", "utf8");
      rotated = next;
      this.rotations += 1;
    });
    return rotated;
  }

  /** Highest existing segment number for a day; 0 when only the un-suffixed file exists (or none). */
  private async highestSegment(day: string): Promise<number> {
    const names = await readdir(this.dir()).catch(() => [] as string[]);
    let highest = 0;
    for (const name of names) {
      const parsed = parseSegmentName(name);
      if (parsed?.date === day && parsed.segment > highest) highest = parsed.segment;
    }
    return highest;
  }

  /** Plan 115 (R-6): await this after a run resolves and before relying on "what got logged" (e.g.
   * memory.md's log-file pointer, R-1) so fire-and-forget recordEvent calls made during the run have
   * actually landed. Never throws — a failed individual write is swallowed by recordEvent already. */
  async flush(): Promise<void> {
    await this.appendQueue.catch(() => undefined);
  }

  /** The level this store persists at, for callers that need to skip building an expensive summary. */
  get logLevel(): ExecutionLogLevel {
    return this.level;
  }

  async record(entry: Omit<ExecutionLogEntry, "ts"> & { ts?: string }, date = new Date()): Promise<ExecutionLogEntry> {
    this.seq += 1;
    const full: ExecutionLogEntry = {
      ...entry,
      ts: entry.ts ?? date.toISOString(),
      summary: entry.summary ? capSummary(redactLogSecrets(entry.summary), this.maxEntryBytes) : undefined,
      seq: this.seq,
      writerId: this.writerId,
    };
    const file = await this.resolveActiveSegment(date);
    // O(1) append: the previous read-whole-file + rewrite made every record cost the full log size
    // (O(n²) over a day), degrading long autopilot runs and amplifying lock contention.
    await withFileLock(`${file}.lock`, async () => {
      await mkdir(this.dir(), { recursive: true });
      await appendFile(file, `${JSON.stringify(full)}\n`, "utf8");
    });
    return full;
  }

  /** All log segments, oldest first (by date, then segment number). */
  private async logFiles(): Promise<string[]> {
    if (!existsSync(this.dir())) return [];
    const names = (await readdir(this.dir()).catch(() => []))
      .filter((n) => SEGMENT_NAME.test(n))
      .sort(compareSegmentNames);
    return names.map((n) => path.join(this.dir(), n));
  }

  /**
   * Read entries across all rotation files in time order.
   *
   * Retained because callers exist that genuinely want everything (the permission audit in
   * `/status`). Everything else on this class now streams — see {@link visitEntries} — because
   * loading the whole log to answer `tail 20` was measured at 65 ms and ~40 MiB of heap for one
   * command (GUI_Plan 46 G7).
   */
  async readAll(): Promise<ExecutionLogEntry[]> {
    const entries: ExecutionLogEntry[] = [];
    for (const file of await this.logFiles()) {
      await visitFileEntries(file, (entry) => {
        entries.push(entry);
      });
    }
    return entries;
  }

  /**
   * Walk entries oldest-first without keeping them.
   *
   * `visit` returning `false` stops the walk. The array a caller builds is then bounded by what it
   * actually keeps rather than by the size of the log.
   */
  private async visitEntries(visit: (entry: ExecutionLogEntry) => boolean | void): Promise<void> {
    for (const file of await this.logFiles()) {
      const keepGoing = await visitFileEntries(file, visit);
      if (!keepGoing) return;
    }
  }

  /**
   * The most recent `limit` entries.
   *
   * Reads day files newest-first and stops as soon as it has enough, so the usual `tail 20` touches
   * one file instead of every file in the retention window. Within a file it reads backwards from the
   * end in chunks, so a single large day file is not loaded either.
   */
  async tail(limit = 20): Promise<ExecutionLogEntry[]> {
    if (limit <= 0) return this.readAll();
    const files = (await this.logFiles()).reverse();
    const collected: ExecutionLogEntry[] = [];
    for (const file of files) {
      const lines = await readTailLines(file, limit - collected.length);
      // Lines arrive oldest-first within the chunk; prepend so overall order stays chronological.
      collected.unshift(...parseLines(lines));
      if (collected.length >= limit) break;
    }
    return collected.slice(-limit);
  }

  /**
   * Matching entries, most recent `limit` of them.
   *
   * Same newest-first walk as {@link tail}. The result is identical to scanning everything and taking
   * the last `limit` matches — the difference is only how much is read to get there.
   */
  async search(term: string, limit = 50): Promise<ExecutionLogEntry[]> {
    const needle = term.toLowerCase();
    const matches = (entry: ExecutionLogEntry): boolean =>
      [entry.kind, entry.name, entry.status, entry.summary, entry.runId].some((field) => field?.toLowerCase().includes(needle));
    if (limit <= 0) {
      const all: ExecutionLogEntry[] = [];
      await this.visitEntries((entry) => { if (matches(entry)) all.push(entry); });
      return all;
    }
    const files = (await this.logFiles()).reverse();
    const collected: ExecutionLogEntry[] = [];
    for (const file of files) {
      const found: ExecutionLogEntry[] = [];
      await visitFileEntries(file, (entry) => { if (matches(entry)) found.push(entry); });
      collected.unshift(...found);
      if (collected.length >= limit) break;
    }
    return collected.slice(-limit);
  }

  /**
   * Every entry of one run.
   *
   * Still walks all files — a run id can be anywhere and answering "there are none" requires looking
   * — but streams instead of materialising the log first, so memory is bounded by the run's own size.
   */
  async byRun(runId: string): Promise<ExecutionLogEntry[]> {
    const entries: ExecutionLogEntry[] = [];
    await this.visitEntries((entry) => {
      if (entry.runId === runId) entries.push(entry);
    });
    return entries;
  }

  /**
   * Close out runs whose process died before writing `run-end` (GUI_Plan 46 D-12, §15.4).
   *
   * ## 무엇을 고치는가
   *
   * 앱이 강제 종료되면 그 런의 `run-end`는 영원히 오지 않는다. 로그만 보면 그 런은 **아직도
   * 실행 중**으로 보이고, 그 상태는 시간이 지나도 스스로 풀리지 않는다. 분석하는 사람에게
   * "끝나지 않은 런"과 "죽은 런"은 완전히 다른 신호인데, 그 둘이 같은 모양이 된다.
   *
   * ## 어떤 것을 건드리지 않는가 — 이 함수의 위험 전부가 여기 있다
   *
   * 살아 있는 런을 `interrupted`로 적으면 **거짓말을 기록하는 것**이고, 그것은 기록이 없는
   * 것보다 나쁘다. 그래서 두 조건을 **모두** 만족할 때만 적는다.
   *
   *  1. `run-start`를 쓴 프로세스가 살아 있지 않다. 판별이 실패하면 **살아 있는 것으로 본다**
   *     (D-19). `process.kill(pid, 0)`을 쓴다 — Windows `tasklist` 대비 실측 30,000배(§25 Q4).
   *  2. 시작으로부터 `graceMs`가 지났다. pid가 재사용되었거나 시계가 흔들린 경우의 2차 방어다.
   *
   * 다른 프로세스(다른 CLI 창, VSIX 호스트)의 살아 있는 런은 1번에서 걸러진다.
   *
   * ## 범위
   *
   * 최근 2일 segment만 본다. 그보다 오래된 미완 런은 이미 분석 대상이 아니고, 전체 스캔은
   * 시작 경로에 얹을 비용이 아니다. 열린 런 map에도 상한을 둔다.
   */
  async reconcileOrphanRuns(options: {
    now?: Date;
    graceMs?: number;
    isProcessAlive?: (pid: number) => boolean;
    days?: number;
  } = {}): Promise<OrphanReconciliation> {
    const now = options.now ?? new Date();
    const graceMs = Math.max(0, options.graceMs ?? ORPHAN_GRACE_MS);
    const alive = options.isProcessAlive ?? defaultProcessAlive;
    const days = Math.max(1, options.days ?? 2);

    const cutoffDate = new Date(now.getTime() - (days - 1) * 24 * 60 * 60 * 1000).toISOString().slice(0, 10);
    const files = (await this.logFiles()).filter((file) => {
      const parsed = parseSegmentName(path.basename(file));
      return parsed !== undefined && parsed.date >= cutoffDate;
    });

    const open = new Map<string, { writerId?: string; startedAt: number }>();
    for (const file of files) {
      await visitFileEntries(file, (entry) => {
        const runId = entry.runId;
        if (!runId) return;
        if (entry.kind === "run-start") {
          if (open.size >= MAX_OPEN_RUNS_SCANNED) {
            // 가장 오래된 것을 버린다. 상한을 넘길 만큼 열린 런이 있다면 이미 정상 상태가
            // 아니고, 여기서 메모리를 무한히 쓰는 것은 해결이 아니다.
            const oldest = open.keys().next().value;
            if (oldest !== undefined) open.delete(oldest);
          }
          open.set(runId, { writerId: entry.writerId, startedAt: Date.parse(entry.ts) });
        } else if (entry.kind === "run-end") {
          open.delete(runId);
        }
      });
    }

    const result: OrphanReconciliation = { closed: 0, skippedAlive: 0, skippedInGrace: 0, failed: 0, runIds: [] };
    for (const [runId, info] of open) {
      const pid = parseWriterPid(info.writerId);
      if (pid !== undefined && alive(pid)) {
        result.skippedAlive += 1;
        continue;
      }
      if (!Number.isFinite(info.startedAt) || now.getTime() - info.startedAt < graceMs) {
        result.skippedInGrace += 1;
        continue;
      }
      /*
       * 쓰기가 **실제로 성공했을 때만** 닫혔다고 센다.
       *
       * 이 자리는 실패가 유별나게 잘 나는 곳이다. reconcile은 강제 종료 **직후** 시작 경로에서
       * 도는데, 그때 죽은 프로세스가 남긴 `.lock`이 아직 있고 `STALE_LOCK_MS`(30초)가 지나기
       * 전에는 깰 수 없다. 즉 "충돌 후 바로 재시작"이 정확히 실패 구간이다.
       *
       * 실패를 성공으로 세면 카운터가 거짓말을 하고, 그 런은 다음 시작까지 열린 채로 남는데
       * 아무도 그 사실을 모른다. 실패는 실패대로 센다 — 다음 패스가 같은 런을 다시 시도한다.
       */
      const written = await this.record({
        kind: "run-end",
        runId,
        status: "interrupted",
        // 어느 프로세스가 이 판정을 내렸는지 남긴다. 판정이 틀렸을 때 추적할 수 있는 유일한 실마리다.
        summary: `stopReason=process-exit reconciledBy=${this.writerId}`,
        scope: "run",
      }, now).then(() => true, () => false);
      if (!written) {
        result.failed += 1;
        continue;
      }
      result.closed += 1;
      result.runIds.push(runId);
    }
    return result;
  }

  async stats(): Promise<{ total: number; byKind: Record<string, number>; files: number }> {
    // Counting is inherently a full walk; streaming keeps it O(1) in memory instead of O(entries).
    const byKind: Record<string, number> = {};
    let total = 0;
    await this.visitEntries((entry) => {
      total += 1;
      byKind[entry.kind] = (byKind[entry.kind] ?? 0) + 1;
    });
    return { total, byKind, files: (await this.logFiles()).length };
  }

  /**
   * 어떤 슬래시 명령이 **실제로 쓰이는가** — Plan 153 (§4-I).
   *
   * 새 저장소를 만들지 않았다. `auditSlashCommand` 가 이미 모든 실행을 `kind:"slash-command"`
   * 로 여기에 적고 있었고, 없던 것은 **읽는 쪽**이다 — 이 저장소가 반복해서 만난 모양이다.
   *
   * 이름과 횟수만 센다. **인자는 원래 기록되지 않는다**(감사 기록이 `/${name}` 만 넣는다)
   * 므로 사용자가 무엇을 입력했는지는 여기에도 들어올 수 없다. 그것이 이 집계를 안전하게
   * 만드는 조건이고, 바꾸면 안 되는 조건이다.
   *
   * 51개 명령 중 무엇이 살아 있는지 몰랐다는 것이 이 함수가 생긴 이유다. 은퇴 여부를
   * **판단할 근거**를 주는 것이지 은퇴를 결정하지 않는다.
   */
  async slashCommandUsage(): Promise<Array<{ name: string; count: number; lastUsedAt?: string }>> {
    const seen = new Map<string, { count: number; lastUsedAt?: string }>();
    await this.visitEntries((entry) => {
      if (entry.kind !== "slash-command" || !entry.name) return;
      const current = seen.get(entry.name) ?? { count: 0 };
      current.count += 1;
      // 로그는 시간순으로 쌓이므로 마지막에 본 것이 가장 최근이다.
      if (entry.ts) current.lastUsedAt = entry.ts;
      seen.set(entry.name, current);
    });
    return [...seen.entries()]
      .map(([name, v]) => ({ name, count: v.count, lastUsedAt: v.lastUsedAt }))
      .sort((a, b) => b.count - a.count || a.name.localeCompare(b.name));
  }

  /**
   * What this store has managed to write, and what it has not (GUI_Plan 46 G11).
   *
   * Every write path here swallows its own failure so a full disk cannot fail a run. That is right,
   * but it left the user unable to tell "logging is off" from "logging is failing" — precisely in the
   * situation where they went looking for a log. The counters make the difference visible.
   *
   * Deliberately **not** logged by this class. Recording a write failure through the same store that
   * just failed to write either fails again or, worse, succeeds and hides the problem behind a
   * successful-looking entry. Hosts read this and report it through their own channel.
   */
  healthSnapshot(): ExecutionLogHealth {
    const snapshot: ExecutionLogHealth = {
      written: this.health.written,
      failed: this.health.failed,
      dropped: this.health.dropped,
      rotations: this.rotations,
      quotaDeleted: this.quotaDeleted,
    };
    // `lastError`가 없을 때 키 자체를 만들지 않는다 — 기존 호출부가 `undefined` 값의 존재
    // 여부로 deepEqual하는 경우가 있어, 없는 것은 없는 채로 둔다.
    if (this.health.lastError !== undefined) snapshot.lastError = this.health.lastError;
    return snapshot;
  }

  /**
   * Map a selected RuntimeEvent to a log entry and record it. Noise events (text-delta, usage,
   * message-stop, etc.) are ignored. Shared by the CLI and VSIX event taps for entrypoint parity;
   * resolves to undefined when the event is not worth logging.
   *
   * **Deliberately not `async`** (GUI_Plan 46 §17.6, 2026-08-15). It has no `await` of its own, and
   * declaring it `async` wrapped the returned promise in a second one: the caller received the async
   * wrapper, while the only rejection handlers — the `appendQueue` chain below — were attached to the
   * inner `task`. The health counters were therefore always right, and the promise handed to the
   * caller was always unhandled. `void store.recordEvent(...)` then produced an unhandled rejection,
   * and `desktop/src/main/main.ts` treats one as fatal on purpose (`app.exit(1)` + safe mode on the
   * next launch), so a log line losing a lock race to an antivirus scanner could take the app down.
   *
   * Returning `task` directly means the promise the caller gets is the one that already has handlers.
   * A caller that awaits still sees the failure; a caller that discards it can no longer be punished
   * for it. Measured: `void recordEvent(...)` under a held segment lock went from one unhandled
   * rejection to zero, with `health.failed` unchanged at 1.
   *
   * Note the ceremony on the two early exits. Without `async` a bare `return undefined` would hand
   * back a non-promise, and `CliHarness.ts` calls `.catch()` on the result without a `?.` — the queue
   * overflow path would become a TypeError, which is the crash this change exists to remove.
   */
  recordEvent(event: RuntimeEvent, sessionId?: string, runIdOverride?: string): Promise<ExecutionLogEntry | undefined> {
    const mapped = mapRuntimeEvent(event, this.level);
    if (!mapped) return Promise.resolve(undefined);
    /*
     * `runIdOverride` exists for the desktop host (GUI_Plan 46 G12).
     *
     * The host mints a run id, shows it in the UI, and reports it in `run.started`; the runtime then
     * mints its own inside `runWithinDeadline`. Logging the event's id would produce a log nobody can
     * look up — the id on screen would not appear in the file. Overriding here keeps the fix to the
     * logging path instead of changing which id the runtime uses, which would be a behaviour change.
     */
    const runId = runIdOverride ?? (event as { runId?: string }).runId;
    /*
     * 대기열 상한 (GUI_Plan 46 G8).
     *
     * 모든 호출부가 fire-and-forget이라 위쪽에서 back-pressure가 걸리지 않는다. 디스크가 멈추면
     * 이 큐가 무한히 자라는 것 외에 막을 것이 없다. 넘치면 **가장 새 항목을 버리고 센다** —
     * 이미 줄 서 있는 항목이 그 상태에 어떻게 도달했는지 설명하는 쪽이기 때문이다.
     * 조용히 버리지 않는다: `healthSnapshot().dropped`가 사실을 남긴다.
     */
    if (this.pending >= MAX_PENDING_APPENDS) {
      this.health.dropped += 1;
      return Promise.resolve(undefined);
    }
    this.pending += 1;
    const task = this.appendQueue.then(() => this.record({ ...mapped, runId, sessionId, scope: runId ? "run" : "session" }));
    // Keep the chain alive even if this particular write failed, so later events still queue in order
    // instead of racing ahead of a rejected link.
    this.appendQueue = task.then(
      () => { this.pending -= 1; this.health.written += 1; },
      (error: unknown) => {
        this.pending -= 1;
        this.health.failed += 1;
        // 메시지만 보관하고 어디에도 다시 쓰지 않는다 — 실패한 store에 실패를 기록하면
        // 또 실패하거나, 성공해서 문제를 성공처럼 보이게 만든다 (G11/C4).
        this.health.lastError = error instanceof Error ? error.message : String(error);
      },
    );
    return task;
  }

  private lastRunFile(): string {
    return path.join(this.dir(), "last-run.json");
  }

  /** Plan 57 §3.4: write the continuity checkpoint for the most recent run. */
  async writeLastRun(checkpoint: LastRunCheckpoint): Promise<void> {
    const file = this.lastRunFile();
    await withFileLock(`${file}.lock`, async () => {
      await mkdir(this.dir(), { recursive: true });
      await writeFile(file, JSON.stringify(checkpoint, null, 2), "utf8");
    });
  }

  async readLastRun(): Promise<LastRunCheckpoint | undefined> {
    const file = this.lastRunFile();
    if (!existsSync(file)) return undefined;
    try {
      return JSON.parse(await readFile(file, "utf8")) as LastRunCheckpoint;
    } catch {
      return undefined;
    }
  }

  /**
   * Retention with one deferred pass (GUI_Plan 46 S10-C, redesigned).
   *
   * ## 왜 바로 지우지 않는가
   *
   * `retentionDays`는 기본 7일인데 **한 번도 강제된 적이 없다.** 자동 호출자가 없었고
   * `/logs prune` 수동 명령만 있었다(실측: 이 저장소에 7일 기본값으로 59일치 47파일이 남아
   * 있었다). 즉 사용자는 "7"이라고 적어두고 무한 보존을 받아왔고, 자동화를 켜는 순간 그 값이
   * **처음으로 의미를 갖는다** — 실측 기준 40파일 8.67 MiB가 첫 실행에서 사라진다. 되돌릴 수 없다.
   *
   * 그래서 첫 계산은 **삭제하지 않고 계획만 남긴다.** 마커 파일과 로그 한 줄이 무엇이 사라질지
   * 알리고, 그 다음 호출부터 실제로 지운다. 사용자가 값을 조정할 기회를 정확히 한 번 준다.
   *
   * `retentionDays`가 바뀌면 유예는 다시 시작된다 — 새 값은 새 결정이므로 같은 기회를 준다.
   *
   * ## 불변식
   *
   * - **오늘 파일은 어떤 경우에도 지우지 않는다.** 진행 중인 실행이 쓰고 있다.
   * - 이름이 `exec-YYYY-MM-DD.jsonl` 형식인 것만 본다(`logFiles()`가 강제).
   * - 한 번에 지우는 개수에 상한을 둔다. 오래 방치된 트리가 부팅 경로를 막지 않게 한다.
   * - `logs/agents/**`(서브에이전트 로그)는 대상이 아니다 — `logFiles()`가 재귀하지 않는다.
   *   서브에이전트 프로세스는 `CONNECT_CODE_LOG_DIR`로 자기 디렉터리를 가리키므로 자기 것만 정리한다.
   */
  async pruneWithGrace(retentionDays: number, now = new Date()): Promise<PruneOutcome> {
    /*
     * 서브에이전트 트리도 같은 유예를 받는다 (§32).
     *
     * 이것도 **한 번도 적용된 적 없는 정책**이므로 §28과 같은 이유가 그대로 적용된다: 켜는
     * 순간 사용자가 예상하지 못한 양이 사라질 수 있고 되돌릴 수 없다. 파일과 같은 계획에
     * 넣어 첫 패스는 무엇이 사라질지 알리기만 한다.
     */
    const candidates = [
      ...await this.retentionCandidates(retentionDays, now),
      ...await this.staleAgentDirs(retentionDays, now),
    ];
    if (candidates.length === 0) {
      await this.clearPrunePlan();
      return { deleted: 0, deferred: 0, files: [], bytes: 0 };
    }
    const bytes = candidates.reduce((total, entry) => total + entry.bytes, 0);
    const files = candidates.map((entry) => path.basename(entry.file));

    const plan = await this.readPrunePlan();
    if (!plan || plan.retentionDays !== retentionDays) {
      // 유예 1회. 삭제 대신 계획을 남긴다.
      await this.writePrunePlan({ retentionDays, plannedAt: now.toISOString(), files, bytes });
      await this.record({
        kind: "retention",
        status: "planned",
        summary: `${files.length} log file(s), ${bytes} bytes older than ${retentionDays} day(s) will be deleted on the next run. Change logging.execution.retentionDays now to keep them.`,
      }, now).catch(() => undefined);
      return { deleted: 0, deferred: files.length, files, bytes };
    }

    const removed = await this.deleteFiles(candidates.slice(0, MAX_PRUNE_PER_PASS).map((entry) => entry.file));
    await this.clearPrunePlan();
    if (removed > 0) {
      await this.record({ kind: "retention", status: "deleted", summary: `${removed} log file(s) older than ${retentionDays} day(s).` }, now).catch(() => undefined);
    }
    return { deleted: removed, deferred: Math.max(0, files.length - removed), files, bytes };
  }

  /** The pending deferred-deletion plan, for `/logs stats` to surface before it happens. */
  async readPrunePlan(): Promise<PrunePlan | undefined> {
    try {
      const parsed = JSON.parse(await readFile(this.prunePlanFile(), "utf8")) as PrunePlan;
      return typeof parsed?.retentionDays === "number" && Array.isArray(parsed.files) ? parsed : undefined;
    } catch {
      return undefined;
    }
  }

  private prunePlanFile(): string {
    return path.join(this.dir(), PRUNE_PLAN_FILE);
  }

  private async writePrunePlan(plan: PrunePlan): Promise<void> {
    try {
      await mkdir(this.dir(), { recursive: true });
      await writeFile(this.prunePlanFile(), JSON.stringify(plan, null, 2), "utf8");
    } catch {
      /* 계획을 못 쓰면 다음 호출도 유예 상태로 남는다 — 삭제되지 않는 쪽이 안전하다. */
    }
  }

  private async clearPrunePlan(): Promise<void> {
    await rm(this.prunePlanFile()).catch(() => undefined);
  }

  /**
   * Sub-agent log directories nobody else will ever clean (GUI_Plan 46 §32).
   *
   * ## 왜 부모가 치워야 하는가
   *
   * 서브에이전트 CLI 워커는 `CONNECT_CODE_LOG_DIR`로 `logs/agents/<taskId>`를 가리키고, 그
   * 프로세스는 자기 디렉터리에 대해 정리 패스를 돈다. 그런데 그 디렉터리의 파일은 전부
   * **그날 만들어진 것**이라 나이 기준으로 지울 것이 하나도 없고, 그 taskId로 다시 도는
   * 프로세스는 보통 없다. 결과적으로 `logs/agents/`는 어떤 정리에도 닿지 않는다.
   *
   * 부모의 `logFiles()`는 `exec-*`만 보고 재귀하지 않으므로 retention도 quota도 이 트리를
   * 보지 못했다. `maxTotalMiB`를 "로그 폴더의 상한"으로 읽으면 그 읽기가 틀리게 되는 지점이다.
   *
   * ## quota가 아니라 나이로 판단하는 이유
   *
   * quota가 이 트리를 **세게** 만들면, 지울 수 없는 바이트를 맞추려고 부모 자신의 쓸모 있는
   * segment를 더 지운다 — 문제를 옮기는 것이다. 그리고 부모가 서브에이전트의 active segment를
   * 지우면 살아 있는 워커의 기록이 사라진다.
   *
   * 나이 기준은 그 위험이 **구조적으로** 없다: `retentionDays ≥ 1`이므로 오늘 만들어진
   * 디렉터리는 후보가 될 수 없고, 살아 있는 워커의 디렉터리는 항상 오늘 것이다.
   *
   * ## 안전
   *
   * - `logs/agents/` **바로 아래** 디렉터리만 본다. 재귀하지 않는다.
   * - `lstat`으로 확인해 심볼릭 링크는 건드리지 않는다 — 링크는 트리 밖을 가리킬 수 있고,
   *   그것을 따라가 지우면 로그 정리가 아니라 임의 삭제가 된다.
   * - 디렉터리 안에서 **가장 최근** mtime으로 판단한다. 하나라도 최근이면 통째로 남긴다.
   */
  private async staleAgentDirs(retentionDays: number, now: Date): Promise<Array<{ file: string; bytes: number }>> {
    const root = path.join(this.dir(), AGENT_LOGS_DIR);
    const entries = await readdir(root, { withFileTypes: true }).catch(() => undefined);
    if (!entries) return [];
    const days = Math.max(1, Math.floor(retentionDays));
    const cutoff = now.getTime() - days * 24 * 60 * 60 * 1000;

    const stale: Array<{ file: string; bytes: number }> = [];
    for (const entry of entries) {
      if (!entry.isDirectory()) continue;
      const dir = path.join(root, entry.name);
      // `isDirectory()`는 심볼릭 링크를 따라간 결과일 수 있다. 링크 자체인지 다시 본다.
      /*
       * 두 번째 확인. 실측(Windows junction): `readdir(withFileTypes)`가 이미
       * `isDirectory()=false, isSymbolicLink()=true`로 답하므로 위 필터에서 걸러진다.
       * 그래도 남겨 둔다 — 아래에서 도는 것이 `rm -r`이고, Dirent를 다르게 답하는 호스트
       * (일부 네트워크 파일시스템)에서 링크를 따라가는 삭제가 되면 그것은 로그 정리가 아니다.
       * 파괴적 연산에 대한 중복 확인은 비용(디렉터리당 `lstat` 1회)보다 값이 크다.
       */
      const link = await lstat(dir).catch(() => undefined);
      if (!link || link.isSymbolicLink()) continue;
      const measured = await this.measureDir(dir);
      if (measured.newestMtimeMs >= cutoff) continue;
      stale.push({ file: dir, bytes: measured.bytes });
    }
    return stale;
  }

  /** Bounded one-level walk: total bytes and the newest mtime inside one task directory. */
  private async measureDir(dir: string): Promise<{ bytes: number; newestMtimeMs: number }> {
    const entries = await readdir(dir, { withFileTypes: true }).catch(() => [] as Array<{ name: string; isFile(): boolean }>);
    let bytes = 0;
    // 빈 디렉터리는 mtime을 0으로 두어 후보가 되게 한다 — 워커가 아무것도 남기지 못하고 죽은
    // 흔적이며, 영원히 남을 이유가 없다.
    let newestMtimeMs = 0;
    for (const entry of entries) {
      if (!entry.isFile()) continue;
      const info = await stat(path.join(dir, entry.name)).catch(() => undefined);
      if (!info) continue;
      bytes += info.size;
      if (info.mtimeMs > newestMtimeMs) newestMtimeMs = info.mtimeMs;
    }
    return { bytes, newestMtimeMs };
  }

  /** Files past retention, newest-first order preserved, with today's file excluded by construction. */
  private async retentionCandidates(retentionDays: number, now: Date): Promise<Array<{ file: string; bytes: number }>> {
    // 하한 1일. 0이나 음수는 "오늘 것까지 지워라"가 되는데, 그것은 어떤 설정으로도 허용하지 않는다.
    const days = Math.max(1, Math.floor(retentionDays));
    const cutoff = now.getTime() - days * 24 * 60 * 60 * 1000;
    const today = now.toISOString().slice(0, 10);
    const out: Array<{ file: string; bytes: number }> = [];
    for (const file of await this.logFiles()) {
      const parsed = parseSegmentName(path.basename(file));
      if (!parsed || parsed.date === today) continue;
      if (new Date(`${parsed.date}T00:00:00.000Z`).getTime() >= cutoff) continue;
      const info = await stat(file).catch(() => undefined);
      out.push({ file, bytes: info?.size ?? 0 });
    }
    return out;
  }

  /**
   * Delete the oldest **closed** segments until the tree fits `maxTotalMiB` (GUI_Plan 46 D-9, §8.4).
   *
   * ## 왜 retention과 별개인가
   *
   * `retentionDays`는 **나이**를 다루고 이 함수는 **총량**을 다룬다. 하루에 로그를 20 MiB 만드는
   * 사용자에게 30일 보존은 600 MiB를 뜻하는데, 그 사람이 원한 것은 "30일치를 본다"이지
   * "600 MiB를 쓴다"가 아니다. 두 정책은 서로를 대체하지 못한다.
   *
   * ## 유예가 없는 이유
   *
   * `pruneWithGrace`는 유예를 둔다 — `retentionDays`가 한 번도 강제된 적이 없어, 켜는 순간
   * 사용자가 예상하지 못한 양이 사라지기 때문이다(§28). quota는 반대다: `maxTotalMiB`는
   * **신규 키**여서 기존 사용자에게 놀랄 값이 없고, 상한을 넘긴 상태에서 유예를 두면 그동안
   * 디스크가 계속 찬다. 넘긴 것을 지우는 것이 이 설정의 전부다.
   *
   * ## 불변식
   *
   * - **active segment는 지우지 않는다.** 지금 쓰고 있는 파일이다.
   * - `last-run.json`·`.prune-plan.json`은 대상이 아니다 — `logFiles()`가 `exec-*`만 본다.
   * - 한 번에 지우는 개수에 상한을 둔다(`MAX_PRUNE_PER_PASS`). 오래 방치된 트리가 부팅
   *   경로를 막지 않게 한다.
   * - 다 지워도 상한을 못 맞추면 **실패로 만들지 않는다.** 남은 초과분을 보고하고 끝낸다 —
   *   로그 정리가 실행을 멈추면 그것이 더 큰 문제다.
   */
  async enforceQuota(maxTotalMiB: number, date = new Date()): Promise<QuotaOutcome> {
    const limitBytes = Math.max(MIN_TOTAL_MIB, Math.floor(maxTotalMiB)) * 1024 * 1024;
    const files = await this.logFiles();
    if (files.length === 0) return { deleted: 0, bytesBefore: 0, bytesAfter: 0, overBy: 0 };

    const day = date.toISOString().slice(0, 10);
    const activeFile = this.segmentFile(day, await this.highestSegment(day));

    const sized: Array<{ file: string; bytes: number }> = [];
    for (const file of files) {
      const info = await stat(file).catch(() => undefined);
      sized.push({ file, bytes: info?.size ?? 0 });
    }
    const bytesBefore = sized.reduce((total, entry) => total + entry.bytes, 0);
    if (bytesBefore <= limitBytes) return { deleted: 0, bytesBefore, bytesAfter: bytesBefore, overBy: 0 };

    let remaining = bytesBefore;
    let deleted = 0;
    for (const entry of sized) {
      if (remaining <= limitBytes) break;
      if (deleted >= MAX_PRUNE_PER_PASS) break;
      if (path.resolve(entry.file) === path.resolve(activeFile)) continue;
      await rm(entry.file).catch(() => undefined);
      await rm(`${entry.file}.lock`).catch(() => undefined);
      remaining -= entry.bytes;
      deleted += 1;
    }
    this.quotaDeleted += deleted;
    if (deleted > 0) {
      await this.record({
        kind: "retention",
        status: "quota",
        summary: `${deleted} closed log segment(s) removed to stay under ${maxTotalMiB} MiB.`,
      }, date).catch(() => undefined);
    }
    return { deleted, bytesBefore, bytesAfter: remaining, overBy: Math.max(0, remaining - limitBytes) };
  }

  /**
   * Remove retention targets — day segments, and whole sub-agent task directories.
   *
   * 디렉터리는 `recursive`로 지운다. 그 안에는 워커의 segment와 `.lock`이 들어 있고, 파일
   * 하나씩 지우는 경로로는 비울 수 없다. 대상은 `staleAgentDirs`가 이미 심볼릭 링크를 걸러낸
   * 것뿐이다 — 여기서 `recursive`를 임의 경로에 적용하지 않는 것이 그 필터의 존재 이유다.
   */
  private async deleteFiles(files: readonly string[]): Promise<number> {
    let removed = 0;
    for (const file of files) {
      const info = await lstat(file).catch(() => undefined);
      if (info?.isSymbolicLink()) continue;
      if (info?.isDirectory()) {
        await rm(file, { recursive: true, force: true }).catch(() => undefined);
      } else {
        await rm(file).catch(() => undefined);
        await rm(`${file}.lock`).catch(() => undefined);
      }
      removed += 1;
    }
    return removed;
  }

  /**
   * Delete rotation files older than `retentionDays` (stale-session pruning). Returns count.
   *
   * Immediate and unguarded — this is what `/logs prune` calls, where the user typed the command and
   * is watching the result. Automatic callers use {@link pruneWithGrace} instead.
   */
  async prune(retentionDays: number, now = new Date()): Promise<number> {
    const cutoff = now.getTime() - Math.max(0, retentionDays) * 24 * 60 * 60 * 1000;
    let removed = 0;
    for (const file of await this.logFiles()) {
      const m = parseSegmentName(path.basename(file));
      if (!m) continue;
      const fileTime = new Date(`${m.date}T00:00:00.000Z`).getTime();
      if (fileTime < cutoff) {
        await rm(file).catch(() => undefined);
        await rm(`${file}.lock`).catch(() => undefined);
        removed += 1;
      }
    }
    return removed;
  }
}
