/**
 * Host-neutral Cowork scheduler model.
 *
 * The desktop host deliberately uses this as an app-open scheduler.  It does
 * not register Windows Task Scheduler jobs and therefore never requests an OS
 * background-service permission.  Keeping the model here makes persistence,
 * retry and DST behaviour deterministic and testable without Electron.
 */

export type ScheduleKind = "once" | "interval" | "cron";
export type ScheduleStatus = "enabled" | "paused" | "cancelled" | "completed";
export type ScheduleApprovalPolicy = "manual" | "auto-safe";

export interface RetryPolicy {
  maxAttempts: number;
  backoffMs: number;
}

/**
 * Execution states.
 *
 * `succeeded-empty` is a success that produced nothing — the agent ran to
 * completion and the project's artifacts are byte-for-byte where they were.
 * It is split out from `succeeded` because a schedule exists to work while
 * nobody is watching, so "finished" and "produced something" have to be
 * separable facts. 16회차 평가에서 세 번 연속 `succeeded` 로 기록된 실행이
 * 개정본을 하나도 만들지 않았고, 화면 어디에도 그 사실이 없었다.
 *
 * Terminal like `succeeded`: it advances the schedule to its next occurrence.
 */
export type ScheduleExecutionStatus =
  | "running"
  | "succeeded"
  | "succeeded-empty"
  | "failed"
  | "cancelled"
  | "approval-required";

export const SCHEDULE_EXECUTION_STATUSES: readonly ScheduleExecutionStatus[] = [
  "running",
  "succeeded",
  "succeeded-empty",
  "failed",
  "cancelled",
  "approval-required",
];

export interface ScheduleExecution {
  executionId: string;
  startedAt: string;
  finishedAt?: string;
  status: ScheduleExecutionStatus;
  attempt: number;
  errorCode?: string;
  errorMessage?: string;
}

export interface CoworkSchedule {
  schemaVersion: 1;
  scheduleId: string;
  workspaceId: string;
  projectId: string;
  taskId: string;
  title: string;
  kind: ScheduleKind;
  /** ISO timestamp for once; positive milliseconds for interval. */
  value: string | number;
  /** IANA timezone used for cron interpretation (never the machine locale). */
  timezone: string;
  approvalPolicy: ScheduleApprovalPolicy;
  retryPolicy: RetryPolicy;
  status: ScheduleStatus;
  nextRunAt?: string;
  lastRunAt?: string;
  createdAt: string;
  updatedAt: string;
  executions: ScheduleExecution[];
}

export interface ScheduleInput {
  workspaceId: string;
  projectId: string;
  taskId: string;
  title: string;
  kind: ScheduleKind;
  value: string | number;
  timezone?: string;
  approvalPolicy?: ScheduleApprovalPolicy;
  retryPolicy?: Partial<RetryPolicy>;
}

export interface ScheduleUpdateInput {
  title?: string;
  kind?: ScheduleKind;
  value?: string | number;
  timezone?: string;
  approvalPolicy?: ScheduleApprovalPolicy;
  retryPolicy?: Partial<RetryPolicy>;
}

/** Runtime validator used when reading scheduler state from disk. */
export function validateSchedule(value: unknown, expectedWorkspaceId?: string): CoworkSchedule {
  if (!value || typeof value !== "object" || Array.isArray(value)) throw new Error("SCHEDULE_MANIFEST_INVALID");
  const record = value as Record<string, unknown>;
  const isId = (candidate: unknown) => typeof candidate === "string" && /^[A-Za-z0-9_-]{1,128}$/.test(candidate);
  if (record.schemaVersion !== 1 || !isId(record.scheduleId) || typeof record.workspaceId !== "string" ||
      (expectedWorkspaceId !== undefined && record.workspaceId !== expectedWorkspaceId) || !isId(record.projectId) ||
      !isId(record.taskId) || typeof record.title !== "string" || record.title.trim().length === 0 ||
      !["once", "interval", "cron"].includes(String(record.kind)) ||
      (typeof record.value !== "string" && typeof record.value !== "number") || typeof record.timezone !== "string" ||
      !["manual", "auto-safe"].includes(String(record.approvalPolicy)) ||
      !record.retryPolicy || typeof record.retryPolicy !== "object" ||
      !["enabled", "paused", "cancelled", "completed"].includes(String(record.status)) ||
      typeof record.createdAt !== "string" || typeof record.updatedAt !== "string" || !Array.isArray(record.executions)) {
    throw new Error("SCHEDULE_MANIFEST_INVALID");
  }
  const retry = record.retryPolicy as Record<string, unknown>;
  if (!Number.isInteger(retry.maxAttempts) || Number(retry.maxAttempts) < 1 || Number(retry.maxAttempts) > 3 ||
      !Number.isInteger(retry.backoffMs) || Number(retry.backoffMs) < 1000 || Number(retry.backoffMs) > 300000) {
    throw new Error("SCHEDULE_RETRY_INVALID");
  }
  const executions = record.executions.flatMap((candidate) => {
    if (!candidate || typeof candidate !== "object" || Array.isArray(candidate)) return [];
    const item = candidate as Record<string, unknown>;
    if (!isId(item.executionId) || typeof item.startedAt !== "string" || !Number.isInteger(item.attempt) ||
        Number(item.attempt) < 1 || !SCHEDULE_EXECUTION_STATUSES.includes(String(item.status) as ScheduleExecutionStatus)) return [];
    return [{ executionId: String(item.executionId), startedAt: item.startedAt, ...(typeof item.finishedAt === "string" ? { finishedAt: item.finishedAt } : {}), status: item.status as ScheduleExecution["status"], attempt: Number(item.attempt), ...(typeof item.errorCode === "string" ? { errorCode: item.errorCode.slice(0, 128) } : {}), ...(typeof item.errorMessage === "string" ? { errorMessage: item.errorMessage.slice(0, 500) } : {}) }];
  });
  if (executions.length !== record.executions.length || executions.length > 50) throw new Error("SCHEDULE_EXECUTIONS_INVALID");
  const schedule = record as unknown as CoworkSchedule;
  const validTimestamp = (candidate: unknown) => candidate === undefined || (typeof candidate === "string" && Number.isFinite(Date.parse(candidate)));
  if (!validTimestamp(record.nextRunAt) || !validTimestamp(record.lastRunAt)) throw new Error("SCHEDULE_TIMESTAMP_INVALID");
  if (schedule.kind === "interval" && (!Number.isInteger(schedule.value) || Number(schedule.value) < 1000)) throw new Error("SCHEDULE_INTERVAL_INVALID");
  if (schedule.kind === "cron" && typeof schedule.value !== "string") throw new Error("SCHEDULE_CRON_INVALID");
  // Re-parse the scheduling expression and timezone before it can be armed.
  if (schedule.kind === "once" && !Number.isFinite(Date.parse(String(schedule.value)))) throw new Error("SCHEDULE_TIME_INVALID");
  computeNextRun({ kind: schedule.kind, value: schedule.value, timezone: schedule.timezone }, new Date(Date.now() - 1));
  return { ...schedule, title: schedule.title.trim(), retryPolicy: { maxAttempts: Number(retry.maxAttempts), backoffMs: Number(retry.backoffMs) }, executions };
}

export function normalizeRetryPolicy(policy?: Partial<RetryPolicy>): RetryPolicy {
  return {
    maxAttempts: Math.max(1, Math.min(3, Math.trunc(policy?.maxAttempts ?? 1))),
    backoffMs: Math.max(1000, Math.min(300_000, Math.trunc(policy?.backoffMs ?? 5000))),
  };
}

function parseCronField(field: string, min: number, max: number): Set<number> {
  const result = new Set<number>();
  for (const part of field.split(",")) {
    const [range, stepText] = part.split("/");
    const step = stepText ? Number(stepText) : 1;
    if (!Number.isInteger(step) || step < 1) throw new Error("SCHEDULE_CRON_INVALID");
    const [startText, endText] = range === "*" ? [String(min), String(max)] : range.split("-");
    const start = Number(startText);
    const end = endText === undefined ? start : Number(endText);
    if (!Number.isInteger(start) || !Number.isInteger(end) || start < min || end > max || start > end) {
      throw new Error("SCHEDULE_CRON_INVALID");
    }
    for (let value = start; value <= end; value += step) result.add(value);
  }
  return result;
}

const WEEKDAY_NAMES = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

/**
 * 한 cron 식을 분 단위 비교에 쓸 수 있는 모양으로 미리 푼다.
 *
 * **왜 미리 푸는가.** `computeNextRun` 은 최대 525,600번(1년치 분) 돌면서 매번
 * 비교한다. 종전에는 그 안에서 반복마다 (1) `Intl.DateTimeFormat` 을 두 개 만들고
 * (2) cron 다섯 칸을 다시 파싱해 `Set` 다섯 개를 새로 만들었다. 셋 다 루프 안에서
 * 변하지 않는 값이다.
 *
 * 실측(2026-08-26): 일어날 수 없는 식(`0 0 30 2 *` — 2월 30일)을 넣으면 상한까지 다
 * 돌고 **71.5초**가 걸렸다. `SchedulerService` 는 **main 프로세스**에서 돌고 이 루프에는
 * 양보 지점이 없으므로, 그동안 창과 모든 IPC 가 멈춘다. 사용자가 예약 화면에서 직접
 * 입력할 수 있는 값이므로(`직접 입력 (cron · 간격)`) 오타 하나로 도달한다.
 *
 * 동작은 그대로다 — 같은 값을 같은 규칙으로 비교한다. 바뀐 것은 **언제 만드는가**뿐이다.
 */
interface CompiledCron {
  minute: Set<number>;
  hour: Set<number>;
  day: Set<number>;
  month: Set<number>;
  weekday: Set<number>;
  formatter: Intl.DateTimeFormat;
}

function compileCron(fields: string[], timezone: string): CompiledCron {
  let formatter: Intl.DateTimeFormat;
  try {
    formatter = new Intl.DateTimeFormat("en-US", {
      timeZone: timezone, hour12: false,
      minute: "2-digit", hour: "2-digit", day: "2-digit", month: "2-digit", weekday: "short",
    });
  } catch { throw new Error("SCHEDULE_TIMEZONE_INVALID"); }
  return {
    minute: parseCronField(fields[0]!, 0, 59),
    hour: parseCronField(fields[1]!, 0, 23),
    day: parseCronField(fields[2]!, 1, 31),
    month: parseCronField(fields[3]!, 1, 12),
    weekday: parseCronField(fields[4]!, 0, 6),
    formatter,
  };
}

function cronMatches(date: Date, compiled: CompiledCron): boolean {
  const parts: Record<string, number> = {};
  let weekday = -1;
  for (const part of compiled.formatter.formatToParts(date)) {
    if (part.type === "literal") continue;
    // 요일만 글자다. 같은 formatter 에서 읽으므로 두 번째 formatter 가 필요 없다.
    if (part.type === "weekday") weekday = WEEKDAY_NAMES.indexOf(part.value);
    else parts[part.type] = Number(part.value);
  }
  const minute = parts.minute ?? 0;
  const hour = parts.hour === 24 ? 0 : (parts.hour ?? 0);
  const day = parts.day ?? 0;
  const month = parts.month ?? 0;
  return compiled.minute.has(minute)
    && compiled.hour.has(hour)
    && compiled.day.has(day)
    && compiled.month.has(month)
    && compiled.weekday.has(weekday);
}

/** Compute the next occurrence, capped to one year to prevent malformed jobs looping forever. */
export function computeNextRun(schedule: Pick<CoworkSchedule, "kind" | "value" | "timezone">, from = new Date()): string | undefined {
  assertTimezone(schedule.timezone);
  if (schedule.kind === "once") {
    const timestamp = Date.parse(String(schedule.value));
    if (!Number.isFinite(timestamp) || timestamp <= from.getTime()) return undefined;
    return new Date(timestamp).toISOString();
  }
  if (schedule.kind === "interval") {
    const interval = Number(schedule.value);
    if (!Number.isFinite(interval) || interval < 1000) throw new Error("SCHEDULE_INTERVAL_INVALID");
    return new Date(from.getTime() + interval).toISOString();
  }
  const fields = String(schedule.value).trim().split(/\s+/);
  if (fields.length !== 5) throw new Error("SCHEDULE_CRON_INVALID");
  // The model stores an IANA zone for auditability.  Date's UTC clock is used
  // here intentionally: hosts without Temporal still get deterministic
  // behaviour; the desktop UI converts the chosen zone to UTC before saving.
  void schedule.timezone;
  const compiled = compileCron(fields, schedule.timezone);
  const cursor = new Date(from.getTime());
  cursor.setUTCSeconds(0, 0);
  cursor.setUTCMinutes(cursor.getUTCMinutes() + 1);
  for (let i = 0; i < 525_600; i += 1) {
    if (cronMatches(cursor, compiled)) return cursor.toISOString();
    cursor.setUTCMinutes(cursor.getUTCMinutes() + 1);
  }
  throw new Error("SCHEDULE_CRON_NO_OCCURRENCE");
}

function assertTimezone(timezone: string): void {
  try { new Intl.DateTimeFormat("en-US", { timeZone: timezone }).format(); }
  catch { throw new Error("SCHEDULE_TIMEZONE_INVALID"); }
}

export function createSchedule(input: ScheduleInput, now = new Date()): CoworkSchedule {
  if (!input.workspaceId || !input.projectId || !input.taskId || !input.title.trim()) throw new Error("SCHEDULE_INPUT_INVALID");
  const id = `sch_${cryptoRandomId()}`;
  const base = {
    schemaVersion: 1 as const,
    scheduleId: id,
    workspaceId: input.workspaceId,
    projectId: input.projectId,
    taskId: input.taskId,
    title: input.title.trim(),
    kind: input.kind,
    value: input.value,
    timezone: input.timezone || "UTC",
    approvalPolicy: input.approvalPolicy ?? "manual",
    retryPolicy: normalizeRetryPolicy(input.retryPolicy),
    status: "enabled" as const,
    createdAt: now.toISOString(),
    updatedAt: now.toISOString(),
    executions: [] as ScheduleExecution[],
  };
  const nextRunAt = computeNextRun(base, now);
  if (!nextRunAt) throw new Error("SCHEDULE_TIME_INVALID");
  return { ...base, nextRunAt };
}

function cryptoRandomId(): string {
  return `${Date.now().toString(36)}_${Math.random().toString(36).slice(2, 10)}`;
}

export function isDue(schedule: CoworkSchedule, now = new Date()): boolean {
  return schedule.status === "enabled" && !!schedule.nextRunAt && Date.parse(schedule.nextRunAt) <= now.getTime();
}

export function advanceSchedule(schedule: CoworkSchedule, now = new Date()): CoworkSchedule {
  const updated = { ...schedule, updatedAt: now.toISOString(), lastRunAt: schedule.nextRunAt };
  if (schedule.kind === "once") return { ...updated, status: "completed", nextRunAt: undefined };
  return { ...updated, nextRunAt: computeNextRun(schedule, now) };
}
