/**
 * 세션 상태 reducer — Plan 171 §6.1. 이벤트 목록 → 현재 상태(목표 · 활성 작업 · 미해결 오류 · 결정 · 규칙 · 최근 파일 · 마지막 테스트 · 미결
 * 승인 · 미결 도구 호출).
 *
 * - **순수 · 결정적**: 같은 이벤트 목록 → 같은 결과. 순서 · 최근성은 seq 로만 정하고 시각을 쓰지 않는다.
 * - 입력은 조상 브랜치의 컷오프(`fork_after_event_seq`) 이하 이벤트 + 현재 브랜치 이벤트를 seq 순으로 이은 목록이다(`EventJournal.lineageEvents`).
 * - `blocker_resolved` 는 같은 서명의 열린 blocker 를 닫는다 — 닫힌 것은 상태에 나오지 않는다(재시작 뒤 재등장 금지).
 * - 미결 도구 호출 · 승인: run 이 끝나지 않고 죽었으면 다음 상태 계산에서 `pending` 으로 남는다(재개 스냅샷은 "확인 필요" 로 보인다). 새 run 이
 *   시작되면 앞 run 의 미결 건은 `interrupted` · `needs-confirmation` 이 되고, 그 run 이 끝날 때 목록에서 내린다 — 재개했다고 자동 재실행 ·
 *   재승인하지 않는다(§4.6).
 * - 증분 적용(`applySessionEvent`)도 같은 규칙이다 — 기록기가 버퍼에 넣은 이벤트를 상태에 바로 반영해 blocker 해소 판정에 쓴다.
 *
 * ## 로그 계약
 *
 * 계측 없음 — 순수 함수다.
 */
import type { SessionEvent } from "./eventSchemas.js";
import { stableStringify } from "../runtime/StableStringify.js";

export interface SessionStateRule {
  text: string;
  /** 근거 참조 — 원장 메시지 ID(없으면 이벤트 ID). */
  ref: string;
  eventId: string;
  /** 그 규칙이 나온 실제 사용자 턴 순번(이 브랜치, 상속분 포함). */
  turn: number;
  pinned: boolean;
  restricted?: boolean;
}

export interface SessionState {
  latestRequest?: { text: string; ref: string; turn: number; bytes: number; restricted?: boolean };
  activeGoal?: { text: string; ref: string };
  rules: SessionStateRule[];
  decisions: Array<{ text: string; ref: string; seq: number }>;
  activeTasks: Array<{ id: string; text: string; status: string; ref: string; source: string }>;
  /** Latest plan statuses include closed phases, so reopening a completed phase cannot evade resume verification. */
  planTasks?: Array<{ id: string; status: string }>;
  planTasksTruncated?: boolean;
  /** Live plan revision at checkpoint time; makes external changes produce a fresh resumable checkpoint. */
  planRevision?: string;
  openBlockers: Array<{ signature: string; text: string; ref: string; sinceSeq: number; count: number; commandKey?: string; restricted?: boolean }>;
  pendingToolCalls: Array<{ occurrenceId: string; toolCallId: string; tool: string; ref: string; status: "pending" | "interrupted"; runId?: string }>;
  pendingApprovals: Array<{ requestId: string; tool: string; ref: string; status: "pending" | "needs-confirmation"; runId?: string }>;
  recentFiles: Array<{ path: string; op: "written" | "deleted"; seq: number; ref: string; restricted?: boolean }>;
  lastTests?: { passed?: number; failed?: number; seq: number; ref: string; commandKey: string };
  /** 실제 사용자 턴 수(`user_prompt` 이벤트 수) — turn 번호의 기준. */
  realUserTurns: number;
  /** 반영한 마지막 seq. */
  cursor: number;
  /**
   * 계보 상한(10만)으로 읽지 못한 오래된 이벤트 수(Plan 171 재검토 N-2) — 0 이면 없다. 체크포인트 상태에 남겨, 그 체크포인트에서 이어 줄인 뒤의 상태도
   * "불완전" 을 기억한다(예전에는 전체 계보를 읽은 호출에서만 셌고 증분 이어 가기에서 사라졌다).
   */
  truncatedEvents?: number;
}

export const RECENT_FILES_MAX = 20;
export const DECISIONS_MAX = 50;
const TASK_DONE = new Set(["completed", "done", "failed", "cancelled", "skipped", "aborted", "superseded"]);

export function emptySessionState(): SessionState {
  return { rules: [], decisions: [], activeTasks: [], openBlockers: [], pendingToolCalls: [], pendingApprovals: [], recentFiles: [], realUserTurns: 0, cursor: 0 };
}

function str(data: Record<string, unknown>, key: string): string {
  const value = data[key];
  return typeof value === "string" ? value : "";
}

function num(data: Record<string, unknown>, key: string): number | undefined {
  const value = data[key];
  return typeof value === "number" && Number.isFinite(value) ? value : undefined;
}

/** 근거 참조 — 원장 메시지가 있으면 그것, 아티팩트가 있으면 그것, 없으면 이벤트 ID. */
function refOf(event: SessionEvent, prefer: "message" | "artifact" = "message"): string {
  if (prefer === "artifact" && event.sourceArtifactIds[0]) return event.sourceArtifactIds[0];
  return event.sourceMessageIds[0] ?? event.sourceArtifactIds[0] ?? event.id;
}

/**
 * 작업 지시로 볼 만한 요청인가(§6.1 목표) — 질문형 · 인사 · 짧은 확인 응답("응", "ok")은 아니다. 길이 · 패턴 규칙만.
 */
export function looksLikeWorkInstruction(text: string): boolean {
  const trimmed = text.trim();
  if (trimmed.length < 12) return false;
  if (/[?？]\s*$/.test(trimmed)) return false;
  if (/^(hi|hello|hey|thanks|thank you|ok|okay|yes|no|안녕|고마워|감사|응|네|아니|ㅇㅇ|좋아)\b/i.test(trimmed) && trimmed.length < 40) return false;
  return true;
}

/** 이벤트 하나를 상태에 반영한다(상태를 제자리에서 바꾼다). seq 가 커서보다 작거나 같으면 무시한다(재적용 방지). */
export function applySessionEvent(state: SessionState, event: SessionEvent): void {
  if (event.seq > 0 && event.seq <= state.cursor) return;
  if (event.seq > 0) state.cursor = event.seq;
  const d = event.data;
  switch (event.eventType) {
    case "user_prompt": {
      state.realUserTurns += 1;
      const text = str(d, "text");
      state.latestRequest = { text, ref: refOf(event), turn: state.realUserTurns, bytes: num(d, "bytes") ?? Buffer.byteLength(text, "utf8"), ...(event.restricted ? { restricted: true } : {}) };
      // 목표: 활성 goal/plan 의 목표 문구가 우선이고, 없으면 마지막 작업 지시.
      if (!state.activeTasks.some((task) => task.source === "goal") && !event.restricted && looksLikeWorkInstruction(text)) {
        state.activeGoal = { text, ref: refOf(event) };
      }
      return;
    }
    case "rule_set": {
      state.rules.push({
        text: str(d, "text"),
        ref: refOf(event),
        eventId: str(d, "inheritedFrom") || event.id,
        turn: Math.max(1, state.realUserTurns),
        pinned: false,
        ...(event.restricted ? { restricted: true } : {}),
      });
      return;
    }
    case "rule_changed": {
      const target = str(d, "targetEventId");
      const action = str(d, "action");
      const index = state.rules.findIndex((rule) => rule.eventId === target);
      if (index < 0) return;
      if (action === "revoke") state.rules.splice(index, 1);
      else state.rules[index]!.pinned = action === "pin";
      return;
    }
    case "user_decision": {
      state.decisions.push({ text: str(d, "text"), ref: event.id, seq: event.seq });
      if (state.decisions.length > DECISIONS_MAX) state.decisions.splice(0, state.decisions.length - DECISIONS_MAX);
      return;
    }
    case "approval_requested": {
      const requestId = str(d, "requestId");
      if (!state.pendingApprovals.some((entry) => entry.requestId === requestId)) {
        state.pendingApprovals.push({ requestId, tool: str(d, "tool"), ref: event.id, status: "pending", ...(event.runId ? { runId: event.runId } : {}) });
      }
      return;
    }
    case "approval_resolved": {
      const requestId = str(d, "requestId");
      state.pendingApprovals = state.pendingApprovals.filter((entry) => entry.requestId !== requestId);
      return;
    }
    case "tool_started": {
      const toolCallId = event.toolCallId ?? "";
      const occurrenceId = `${event.runId ?? ""}:${toolCallId}`;
      if (!state.pendingToolCalls.some((entry) => entry.occurrenceId === occurrenceId)) {
        state.pendingToolCalls.push({ occurrenceId, toolCallId, tool: str(d, "tool"), ref: event.id, status: "pending", ...(event.runId ? { runId: event.runId } : {}) });
      }
      return;
    }
    case "tool_completed":
    case "tool_failed":
    case "file_read":
    case "test_run":
    case "restore_requested": {
      if (event.toolCallId) {
        const occurrenceId = `${event.runId ?? ""}:${event.toolCallId}`;
        state.pendingToolCalls = state.pendingToolCalls.filter((entry) => entry.occurrenceId !== occurrenceId);
      }
      if (event.eventType === "test_run") {
        state.lastTests = {
          ...(num(d, "passed") !== undefined ? { passed: num(d, "passed")! } : {}),
          ...(num(d, "failed") !== undefined ? { failed: num(d, "failed")! } : {}),
          seq: event.seq,
          ref: refOf(event, "artifact"),
          commandKey: str(d, "commandKey"),
        };
      }
      return;
    }
    case "task_created":
    case "task_updated":
    case "task_completed": {
      const id = str(d, "taskId");
      const status = event.eventType === "task_completed" ? "completed" : str(d, "status");
      if (str(d, "source") === "plan" || state.planTasks?.some(task => task.id === id)) {
        state.planTasks = [...(state.planTasks ?? []).filter(task => task.id !== id), { id, status }];
        if (state.planTasks.length > 256) { state.planTasks = state.planTasks.slice(-256); state.planTasksTruncated = true; }
      }
      const existing = state.activeTasks.findIndex((task) => task.id === id);
      if (TASK_DONE.has(status)) {
        if (existing >= 0) state.activeTasks.splice(existing, 1);
      } else if (existing >= 0) {
        state.activeTasks[existing] = { ...state.activeTasks[existing]!, status, text: str(d, "text") || state.activeTasks[existing]!.text, ref: event.id };
      } else {
        state.activeTasks.push({ id, text: str(d, "text"), status, ref: event.id, source: str(d, "source") });
      }
      // 활성 goal 의 목표 문구가 목표다(§6.1).
      const goal = [...state.activeTasks].reverse().find((task) => task.source === "goal" || task.source === "plan");
      if (goal && goal.text) state.activeGoal = { text: goal.text, ref: goal.ref };
      return;
    }
    case "blocker_opened": {
      const signature = str(d, "signature");
      const existing = state.openBlockers.find((entry) => entry.signature === signature);
      if (existing) {
        existing.count += 1;
        existing.ref = refOf(event, "artifact");
      } else {
        const commandKey = str(d, "commandKey");
        state.openBlockers.push({
          signature,
          text: str(d, "text"),
          ref: refOf(event, "artifact"),
          sinceSeq: event.seq,
          count: 1,
          ...(commandKey ? { commandKey } : {}),
          ...(event.restricted ? { restricted: true } : {}),
        });
      }
      return;
    }
    case "blocker_resolved": {
      const signature = str(d, "signature");
      state.openBlockers = state.openBlockers.filter((entry) => entry.signature !== signature);
      return;
    }
    case "file_written":
    case "file_deleted": {
      const filePath = str(d, "path");
      state.recentFiles = state.recentFiles.filter((entry) => entry.path !== filePath);
      state.recentFiles.push({ path: filePath, op: event.eventType === "file_written" ? "written" : "deleted", seq: event.seq, ref: event.id, ...(event.restricted ? { restricted: true } : {}) });
      if (state.recentFiles.length > RECENT_FILES_MAX) state.recentFiles.splice(0, state.recentFiles.length - RECENT_FILES_MAX);
      return;
    }
    case "run_started": {
      // 앞 run 의 미결 건 — 그 run 은 끝났거나 죽었다. 자동 재실행 · 재승인하지 않고 "확인 필요" 로 남긴다(이 run 이 끝날 때 내린다).
      for (const entry of state.pendingToolCalls) if (entry.runId !== event.runId) entry.status = "interrupted";
      for (const entry of state.pendingApprovals) if (entry.runId !== event.runId) entry.status = "needs-confirmation";
      return;
    }
    case "run_ended": {
      // 이 run 에서 결과 없이 남은 미결(멈춤 · 중단) → 중단 · 확인 필요로 남긴다. 앞 run 의 중단 표시는 이 run 동안 보였으니 내린다.
      const toolCalls: SessionState["pendingToolCalls"] = [];
      for (const entry of state.pendingToolCalls) {
        if (entry.runId === event.runId) toolCalls.push({ ...entry, status: "interrupted" });
        else if (entry.status === "pending") toolCalls.push(entry);
      }
      state.pendingToolCalls = toolCalls;
      const approvals: SessionState["pendingApprovals"] = [];
      for (const entry of state.pendingApprovals) {
        if (entry.runId === event.runId) approvals.push({ ...entry, status: "needs-confirmation" });
        else if (entry.status === "pending") approvals.push(entry);
      }
      state.pendingApprovals = approvals;
      return;
    }
    default:
      return;
  }
}

/** 이벤트 목록 → 상태(§6.1). 입력은 seq 오름차순이어야 한다. */
export function reduceSessionEvents(events: readonly SessionEvent[]): SessionState {
  const state = emptySessionState();
  for (const event of events) applySessionEvent(state, event);
  return state;
}

/** 상태의 정규 JSON(체크포인트 `snapshot_json`). 키 순서가 고정이다. */
export function canonicalStateJson(state: SessionState): string {
  return stableStringify(state);
}

/**
 * "직전과 상태가 같은가" 판정용 내용 — 커서(이벤트가 쌓이면 언제나 움직인다)를 뺀 상태(§5 `content_sha256`).
 */
export function stateContentJson(state: SessionState): string {
  const { cursor: _cursor, ...rest } = state;
  void _cursor;
  return stableStringify(rest);
}

/** 체크포인트에 저장된 상태 JSON 을 다시 읽는다 — 모양이 틀리면 `undefined`(외부 입력 검증). */
export function parseSessionState(json: string): SessionState | undefined {
  try {
    const value = JSON.parse(json) as Partial<SessionState>;
    if (!value || typeof value !== "object") return undefined;
    const arrays = ["rules", "decisions", "activeTasks", "openBlockers", "pendingToolCalls", "pendingApprovals", "recentFiles"] as const;
    if (!arrays.every((key) => Array.isArray(value[key]))) return undefined;
    if (value.planTasks !== undefined && (!Array.isArray(value.planTasks) || !value.planTasks.every(task => task && typeof task.id === "string" && typeof task.status === "string"))) return undefined;
    if (value.planRevision !== undefined && typeof value.planRevision !== "string") return undefined;
    if (value.planTasksTruncated !== undefined && typeof value.planTasksTruncated !== "boolean") return undefined;
    if (typeof value.realUserTurns !== "number" || typeof value.cursor !== "number") return undefined;
    if (value.truncatedEvents !== undefined && !(Number.isSafeInteger(value.truncatedEvents) && value.truncatedEvents > 0)) return undefined;
    return value as SessionState;
  } catch {
    return undefined;
  }
}
