/**
 * 세션 이벤트의 타입 정본과 data 가드 — Plan 171 §4.1 · §4.2 · §4.5.
 *
 * 이 파일의 `SESSION_EVENT_TYPES` 표가 이벤트 타입의 **유일한 정의처**다(Plan 166 §15). 다른 계획(172 단계 C 의 `compression_*` 등)은
 * 이 표와 가드를 지난다 — 표에 없는 타입 · 가드를 지나지 못한 data 는 저장하지 않는다(`event_invalid` 진단만, §4.5).
 *
 * 새 의존성 없이 손으로 검증한다. 문자열은 상한을 둔다 — 외부 입력(도구 결과 · 사용자 글)이 저널 행 하나를 무한히 키우지 않게.
 *
 * ## 로그 계약
 *
 * 계측 없음 — 순수 표 · 판정 함수다.
 */

/** 이벤트 우선순위(§4.1) — P4(잡음)는 저장하지 않으므로 없다. */
export type EventPriority = 1 | 2 | 3;
export type EventActor = "user" | "agent" | "tool" | "system";

interface TypeSpec {
  priority: EventPriority;
  actors: readonly EventActor[];
}

/** §4.1 표. 우선순위 · 허용 actor. */
export const SESSION_EVENT_TYPES = Object.freeze({
  user_prompt: { priority: 1, actors: ["user"] },
  rule_set: { priority: 1, actors: ["user"] },
  rule_changed: { priority: 1, actors: ["user"] },
  user_decision: { priority: 1, actors: ["user"] },
  approval_requested: { priority: 1, actors: ["system"] },
  approval_resolved: { priority: 1, actors: ["user", "system"] },
  test_run: { priority: 1, actors: ["tool"] },
  task_created: { priority: 1, actors: ["agent", "system"] },
  task_updated: { priority: 1, actors: ["agent", "system"] },
  task_completed: { priority: 1, actors: ["agent", "system"] },
  blocker_opened: { priority: 2, actors: ["tool", "system"] },
  blocker_resolved: { priority: 2, actors: ["tool", "system", "user"] },
  file_written: { priority: 2, actors: ["tool"] },
  file_deleted: { priority: 2, actors: ["tool"] },
  tool_failed: { priority: 2, actors: ["tool"] },
  git_changed: { priority: 2, actors: ["tool"] },
  subagent_result: { priority: 2, actors: ["system"] },
  compression_committed: { priority: 2, actors: ["system"] },
  compression_rejected: { priority: 2, actors: ["system"] },
  compression_reconciled: { priority: 2, actors: ["system"] },
  file_read: { priority: 3, actors: ["tool"] },
  tool_started: { priority: 3, actors: ["tool"] },
  tool_completed: { priority: 3, actors: ["tool"] },
  env_changed: { priority: 3, actors: ["tool", "user"] },
  compression_audit: { priority: 3, actors: ["system"] },
  restore_requested: { priority: 3, actors: ["agent"] },
  checkpoint_created: { priority: 3, actors: ["system"] },
  run_started: { priority: 3, actors: ["system"] },
  run_ended: { priority: 3, actors: ["system"] },
} as const satisfies Record<string, TypeSpec>);

export type SessionEventType = keyof typeof SESSION_EVENT_TYPES;

export function isSessionEventType(value: unknown): value is SessionEventType {
  return typeof value === "string" && Object.hasOwn(SESSION_EVENT_TYPES, value);
}

export function priorityOf(type: SessionEventType): EventPriority {
  return SESSION_EVENT_TYPES[type].priority;
}

/** §4.2 공통 필드. `seq` 는 기록 트랜잭션이 정한다(버퍼 안에서는 0). */
export interface SessionEvent {
  id: string;
  projectId: string;
  sessionId: string;
  branchId: string;
  seq: number;
  eventType: SessionEventType;
  priority: EventPriority;
  actor: EventActor;
  data: Record<string, unknown>;
  sourceMessageIds: string[];
  sourceArtifactIds: string[];
  runId?: string;
  toolCallId?: string;
  createdAt: string;
  dedupeKey: string;
  /** 민감 판정(저장 행의 `index_state='restricted'`) — 스냅샷 · 회상은 이 이벤트의 글을 싣지 않는다. */
  restricted?: boolean;
}

// ── 상한 ─────────────────────────────────────────────────────────────────

/** 일반 짧은 글(도구 이름 · 상태 · 명령 정규형 …). */
export const SHORT_TEXT_MAX = 512;
/** 사람이 읽는 요약 · 메시지 미리보기. */
export const TEXT_MAX = 4 * 1024;
/** 사용자 요청 · 규칙 원문 — 규칙은 절단하지 않는다(§4.3). 이보다 길면 저장하지 않고(가드 거절) 원장 포인터로만 남는다. */
export const LONG_TEXT_MAX = 64 * 1024;
const LIST_MAX = 200;
/** data_json 직렬화 상한. */
export const DATA_JSON_MAX_BYTES = 128 * 1024;

/** 의존성 설치로 보는 명령 정규형(§4.1 `env_changed`) — 명령의 첫 두 낱말. */
export const ENV_INSTALL_COMMANDS: readonly string[] = Object.freeze([
  "npm install", "npm i", "npm ci", "npm add",
  "pnpm install", "pnpm i", "pnpm add",
  "yarn install", "yarn add",
  "pip install", "pip3 install", "python -m",
  "dotnet restore", "dotnet add",
  "cargo add", "go get", "poetry install", "poetry add", "uv add", "uv sync",
]);

/** git 상태를 바꾸는 하위 명령(§4.1 `git_changed`). */
export const GIT_STATE_SUBCOMMANDS: readonly string[] = Object.freeze(["checkout", "switch", "commit", "merge", "rebase", "stash", "reset", "pull"]);

// ── 가드 조각 ────────────────────────────────────────────────────────────

type Data = Record<string, unknown>;

function isRecord(value: unknown): value is Data {
  return !!value && typeof value === "object" && !Array.isArray(value);
}
function str(value: unknown, max = SHORT_TEXT_MAX, allowEmpty = false): boolean {
  return typeof value === "string" && value.length <= max && (allowEmpty || value.length > 0);
}
function optStr(value: unknown, max = SHORT_TEXT_MAX): boolean {
  return value === undefined || str(value, max, true);
}
function int(value: unknown, min = 0, max = Number.MAX_SAFE_INTEGER): boolean {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= min && value <= max;
}
function optInt(value: unknown, min = 0, max = Number.MAX_SAFE_INTEGER): boolean {
  return value === undefined || int(value, min, max);
}
function bool(value: unknown): boolean {
  return typeof value === "boolean";
}
function optBool(value: unknown): boolean {
  return value === undefined || typeof value === "boolean";
}
function strList(value: unknown, max = SHORT_TEXT_MAX, listMax = LIST_MAX): boolean {
  return Array.isArray(value) && value.length <= listMax && value.every((item) => str(item, max, true));
}
function optStrList(value: unknown, max = SHORT_TEXT_MAX): boolean {
  return value === undefined || strList(value, max);
}
function oneOf(value: unknown, values: readonly string[]): boolean {
  return typeof value === "string" && values.includes(value);
}

// ── 타입별 가드(§4.5 — 모든 타입에 하나씩) ────────────────────────────────

export const isUserPromptData = (d: Data): boolean => str(d.text, LONG_TEXT_MAX) && int(d.bytes) && optBool(d.truncated);
export const isRuleSetData = (d: Data): boolean => str(d.text, LONG_TEXT_MAX) && int(d.spanStart) && int(d.spanEnd) && (d.spanEnd as number) >= (d.spanStart as number)
  && optStr(d.normalizedHash, 64) && optStr(d.inheritedFrom, 64);
export const isRuleChangedData = (d: Data): boolean => str(d.targetEventId, 64) && oneOf(d.action, ["pin", "unpin", "revoke"]);
export const isUserDecisionData = (d: Data): boolean => oneOf(d.kind, ["approval", "question", "plan-approve", "goal-approve", "decompose-approve"])
  && str(d.text, TEXT_MAX) && optStr(d.requestId, SHORT_TEXT_MAX) && optBool(d.approved) && optStr(d.inheritedFrom, 64);
export const isApprovalRequestedData = (d: Data): boolean => str(d.requestId) && str(d.tool, 128) && optBool(d.critical);
export const isApprovalResolvedData = (d: Data): boolean => str(d.requestId) && str(d.tool, 128) && bool(d.approved)
  && oneOf(d.decisionSource, ["user", "stored-rule", "auto-policy"]);
export const isTestRunData = (d: Data): boolean => optInt(d.passed) && optInt(d.failed) && strList(d.failedTests, SHORT_TEXT_MAX, 50)
  && str(d.commandKey, SHORT_TEXT_MAX + 8) && optInt(d.exitCode, -1_000_000, 1_000_000) && optStr(d.runner, 32);
export const isTaskData = (d: Data): boolean => str(d.taskId, SHORT_TEXT_MAX) && str(d.text, TEXT_MAX, true) && str(d.status, 64)
  && oneOf(d.source, ["plan", "goal", "todo"]) && optStrList(d.evidence, 128);
export const isBlockerOpenedData = (d: Data): boolean => str(d.signature, 1024) && str(d.text, TEXT_MAX) && oneOf(d.kind, ["test", "compile", "cmd", "tool", "run"])
  && optStr(d.commandKey, SHORT_TEXT_MAX + 8);
export const isBlockerResolvedData = (d: Data): boolean => str(d.signature, 1024) && oneOf(d.resolution, ["fixed", "ignored"]) && optStr(d.evidence, SHORT_TEXT_MAX);
export const isFileChangeData = (d: Data): boolean => str(d.path, 1024) && optStr(d.beforeSha256, 64) && optStr(d.afterSha256, 64);
export const isToolFailedData = (d: Data): boolean => str(d.tool, 128) && optStr(d.classification, 64) && optInt(d.exitCode, -1_000_000, 1_000_000) && optStr(d.message, TEXT_MAX);
export const isGitChangedData = (d: Data): boolean => oneOf(d.subcommand, GIT_STATE_SUBCOMMANDS) && optStr(d.ref, 256) && str(d.commandHash, 64);
export const isSubagentResultData = (d: Data): boolean => str(d.taskId, SHORT_TEXT_MAX) && str(d.output, 600, true) && optStrList(d.changedFiles, 1024) && optStr(d.tests, SHORT_TEXT_MAX) && optBool(d.success);
export const isCompressionCommittedData = (d: Data): boolean => oneOf(d.method, ["capsule", "block"]) && optStr(d.summaryId, 128) && optStr(d.blockId, 64)
  && (d.method === "capsule" ? str(d.summaryId, 128) : str(d.blockId, 64));
export const isCompressionRejectedData = (d: Data): boolean => str(d.blockId, 64) && str(d.code, 64);
export const isCompressionReconciledData = (d: Data): boolean => str(d.blockId, 64) && str(d.decidedBy, 64);
export const isCompressionAuditData = (d: Data): boolean => str(d.blockId, 64) && isRecord(d.counts) && Object.values(d.counts as Data).every((n) => int(n));
export const isFileReadData = (d: Data): boolean => str(d.path, 1024) && optStr(d.sha256, 64);
export const isToolLifecycleData = (d: Data): boolean => str(d.tool, 128);
export const isEnvChangedData = (d: Data): boolean => oneOf(d.kind, ["install", "workspace-root"]) && optStr(d.command, SHORT_TEXT_MAX);
export const isRestoreRequestedData = (d: Data): boolean => optStr(d.artifactId, 64) && optStr(d.messageId, 128) && (typeof d.artifactId === "string" || typeof d.messageId === "string");
export const isCheckpointCreatedData = (d: Data): boolean => str(d.checkpointId, 64) && oneOf(d.trigger, ["pre-compact", "run-end", "session-end", "manual", "resume"]);
export const isRunStartedData = (d: Data): boolean => optStr(d.runPurpose, 64);
export const isRunEndedData = (d: Data): boolean => str(d.stopReason, 64);

const GUARDS: Readonly<Record<SessionEventType, (d: Data) => boolean>> = Object.freeze({
  user_prompt: isUserPromptData,
  rule_set: isRuleSetData,
  rule_changed: isRuleChangedData,
  user_decision: isUserDecisionData,
  approval_requested: isApprovalRequestedData,
  approval_resolved: isApprovalResolvedData,
  test_run: isTestRunData,
  task_created: isTaskData,
  task_updated: isTaskData,
  task_completed: isTaskData,
  blocker_opened: isBlockerOpenedData,
  blocker_resolved: isBlockerResolvedData,
  file_written: isFileChangeData,
  file_deleted: isFileChangeData,
  tool_failed: isToolFailedData,
  git_changed: isGitChangedData,
  subagent_result: isSubagentResultData,
  compression_committed: isCompressionCommittedData,
  compression_rejected: isCompressionRejectedData,
  compression_reconciled: isCompressionReconciledData,
  file_read: isFileReadData,
  tool_started: isToolLifecycleData,
  tool_completed: isToolLifecycleData,
  env_changed: isEnvChangedData,
  compression_audit: isCompressionAuditData,
  restore_requested: isRestoreRequestedData,
  checkpoint_created: isCheckpointCreatedData,
  run_started: isRunStartedData,
  run_ended: isRunEndedData,
});

/** 모든 타입에 가드가 있는가(시험이 표와 가드의 짝을 고정한다). */
export function guardFor(type: SessionEventType): (d: Data) => boolean {
  return GUARDS[type];
}

export type EventInvalidReason = "unknown-type" | "bad-actor" | "bad-data" | "data-too-large" | "bad-sources" | "bad-session";

/**
 * 저장 전 판정(§4.5). 통과하지 못하면 사유 코드 — 호출자는 저장하지 않고 `event_invalid` 진단만 센다. 원문을 사유에 싣지 않는다.
 */
export function validateEventShape(input: {
  eventType: unknown;
  actor: unknown;
  data: unknown;
  sourceMessageIds: unknown;
  sourceArtifactIds: unknown;
  sessionId: unknown;
}): EventInvalidReason | undefined {
  if (!isSessionEventType(input.eventType)) return "unknown-type";
  if (typeof input.sessionId !== "string" || input.sessionId.length === 0 || input.sessionId.length > 256) return "bad-session";
  const spec = SESSION_EVENT_TYPES[input.eventType];
  if (!(spec.actors as readonly string[]).includes(String(input.actor))) return "bad-actor";
  if (!isRecord(input.data)) return "bad-data";
  if (!strList(input.sourceMessageIds, 128, 50) || !strList(input.sourceArtifactIds, 128, 50)) return "bad-sources";
  let serialized: string;
  try {
    serialized = JSON.stringify(input.data);
  } catch {
    return "bad-data";
  }
  if (Buffer.byteLength(serialized, "utf8") > DATA_JSON_MAX_BYTES) return "data-too-large";
  if (!GUARDS[input.eventType](input.data)) return "bad-data";
  return undefined;
}

/**
 * 사람이 읽는 요약 한 줄(색인 · 스냅샷 · `/context-store state`). 원문 data 를 그대로 싣지 않고 타입별 고정 모양으로 만든다.
 * 민감(restricted) 이벤트는 내용 없이 타입만.
 */
export function eventSummary(event: Pick<SessionEvent, "eventType" | "data" | "restricted">): string {
  if (event.restricted) return `${event.eventType} (sensitive — kept in the context store)`;
  const d = event.data;
  const s = (key: string): string => (typeof d[key] === "string" ? (d[key] as string) : "");
  const n = (key: string): string => (typeof d[key] === "number" ? String(d[key]) : "?");
  switch (event.eventType) {
    case "user_prompt": return `user: ${s("text")}`;
    case "rule_set": return `user rule: ${s("text")}`;
    case "rule_changed": return `rule ${s("action")}: ${s("targetEventId")}`;
    case "user_decision": return `user decision (${s("kind")}): ${s("text")}`;
    case "approval_requested": return `approval requested: ${s("tool")}`;
    case "approval_resolved": return `approval ${d.approved === true ? "granted" : "denied"} (${s("decisionSource")}): ${s("tool")}`;
    case "test_run": {
      const failed = Array.isArray(d.failedTests) ? (d.failedTests as string[]).slice(0, 5).join(", ") : "";
      return `tests: ${n("passed")} passed, ${n("failed")} failed — ${s("commandKey")}${failed ? ` — failing: ${failed}` : ""}`;
    }
    case "task_created":
    case "task_updated":
    case "task_completed": return `task ${s("status")} (${s("source")}): ${s("text")}`;
    case "blocker_opened": return `open problem: ${s("text")} [${s("signature")}]`;
    case "blocker_resolved": return `problem ${s("resolution")}: ${s("signature")}`;
    case "file_written": return `file written: ${s("path")}`;
    case "file_deleted": return `file deleted: ${s("path")}`;
    case "tool_failed": return `tool failed: ${s("tool")}${s("classification") ? ` (${s("classification")})` : ""}${s("message") ? ` — ${s("message")}` : ""}`;
    case "git_changed": return `git ${s("subcommand")}${s("ref") ? ` ${s("ref")}` : ""}`;
    case "subagent_result": return `worker ${s("taskId")}: ${s("output")}`;
    case "compression_committed": return `context compacted (${s("method")})`;
    case "compression_rejected": return `compaction rejected: ${s("code")}`;
    case "compression_reconciled": return `compaction reconciled by ${s("decidedBy")}`;
    case "file_read": return `file read: ${s("path")}`;
    case "tool_started": return `tool started: ${s("tool")}`;
    case "tool_completed": return `tool completed: ${s("tool")}`;
    case "env_changed": return `environment changed (${s("kind")})${s("command") ? `: ${s("command")}` : ""}`;
    case "compression_audit": return `compaction audit: ${s("blockId")}`;
    case "restore_requested": return `restore requested: ${s("artifactId") || s("messageId")}`;
    case "checkpoint_created": return `checkpoint ${s("checkpointId")} (${s("trigger")})`;
    case "run_started": return "run started";
    case "run_ended": return `run ended: ${s("stopReason")}`;
  }
}
