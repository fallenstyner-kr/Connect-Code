/**
 * 압축 보호 집합 — Plan 172 §5. 작업 뷰의 본문(system 제외)에서 블록으로 접으면 안 되는 메시지를 고른다. 순수 · 결정적.
 *
 * 규칙(§5, 번호는 계획 그대로):
 * 2. 마지막 실제 사용자 턴(`isRealUserTurn` — 합성 · 훅 · 계획 단계 프롬프트 · 압축 앵커 제외).
 * 3. 최근 `lastN` 메시지와 뒤에서 `lastTokenBudget` 토큰 범위.
 * 4. 대응 결과가 아직 없는 tool_call 을 가진 assistant(진행 중).
 * 5. tool 쌍의 한쪽이 보호되면 양쪽(같은 단위 — `RangeSelector.toolPairUnits` 가 정한다, 여기서는 단위 목록을 받아 넓힌다).
 * 6. 저널 상태의 열린 blocker · 승인 대기 · 활성 작업의 근거 메시지 — `m_` 는 그대로, `art_` · `evt_` 는 호출자의 `resolveRef` 가 메시지 ID 로
 *    옮긴다. 옮기지 못한 ID 는 보호하지 않고 `unresolved-ref` 로 센다(없는 근거로 아무 메시지나 붙잡지 않는다).
 * 7. 규칙 문장이 든 사용자 메시지 — 최신 사용자 턴은 규칙 2 가 지킨다. 그 이전 규칙은 품질 게이트가 `constraints` 전문 보존으로 강제한다(§7.4).
 * 8. 아직 살아 있는 첨부 이미지가 달린 메시지(`imageLive`).
 * 9. 누적 상태 도구(`todo_write` · `plan_decompose` · `goal_progress` · `phase_status`)의 도구 이름별 최신 1쌍.
 * 10. 스킬 · 지침 로드(`skill` action `read` · `skill_lookup`)의 같은 이름 최신 1개.
 * 11. 규칙 3 범위 안의 `read_file` 결과(사유만 따로 남긴다 — 규칙 3 의 부분집합).
 * 그 밖: 원장 ID 가 없는 본문 메시지(훅 문맥 · 재개 스냅샷 · 회상)는 블록의 자식이 될 수 없으므로 보호한다(압축 앵커는 다시 만들 수 있는 사본이라
 * 보호하지 않는다 — `RangeSelector` 가 버린다).
 *
 * ## 로그 계약
 *
 * 계측 없음 — 순수 함수다. 판정 이유(`reasons` — 규칙 코드만)는 호출자가 감사 이벤트의 건수로 남긴다.
 */
import type { ChatMessage } from "../../providers/types.js";
import { estimateMessagesWeight } from "../runtime/ContextBudgetPlanner.js";
import { isCompactionAnchor } from "../runtime/CompactionAnchor.js";
import { isRealUserTurn } from "../runtime/SyntheticTurn.js";

export type ProtectionReason =
  | "latest-user-turn" | "recent" | "in-flight-tool-call" | "tool-pair" | "open-blocker" | "pending-approval" | "active-task"
  | "image" | "stateful-tool" | "skill-load" | "recent-read" | "not-in-ledger";

export interface ProtectionDecision {
  /** 본문 인덱스(작업 뷰의 system 을 뺀 순서). */
  protectedIndexes: Set<number>;
  /** 보호된 원장 ID. */
  protectedIds: Set<string>;
  reasons: Map<number, ProtectionReason[]>;
  /** 옮기지 못한 저널 근거 ID 수(§5 규칙 6 — `unresolved-ref`). */
  unresolvedRefs: number;
}

export interface JournalProtectionRefs {
  openBlockers: readonly string[];
  pendingApprovals: readonly string[];
  activeTasks: readonly string[];
}

export interface ProtectionOptions {
  /** Plan 167 F-07 의 `protectLastMessages`. */
  lastN: number;
  /** `targetMessagePost` 의 최근 꼬리 몫(토큰). */
  lastTokenBudget: number;
  journal?: JournalProtectionRefs;
  /** `art_` · `evt_` 근거 → 원장 메시지 ID(같은 브랜치). 모르면 빈 배열. */
  resolveRef?: (ref: string) => string[];
  /** 첨부 이미지 파일이 아직 있는가(작업공간 상대 경로). 없으면 모두 살아 있다고 본다. */
  imageLive?: (relativePath: string) => boolean;
  /** 단위(tool 쌍) — 규칙 5 의 확장. 없으면 확장하지 않는다. */
  units?: ReadonlyArray<{ start: number; end: number }>;
}

/** 결과가 곧 현재 상태인 도구(§5 규칙 9). */
export const STATEFUL_TOOLS: ReadonlySet<string> = new Set(["todo_write", "plan_decompose", "goal_progress", "phase_status"]);

function inputRecord(input: unknown): Record<string, unknown> | undefined {
  return input && typeof input === "object" && !Array.isArray(input) ? input as Record<string, unknown> : undefined;
}

function skillNameOf(name: string, input: unknown): string | undefined {
  const record = inputRecord(input);
  if (name === "skill") {
    const action = typeof record?.action === "string" ? record.action : "read";
    if (action !== "read") return undefined;
  } else if (name !== "skill_lookup") {
    return undefined;
  }
  const value = record?.name ?? record?.skill ?? record?.query;
  return typeof value === "string" ? `${name}:${value}` : name;
}

export function buildProtectionSet(body: readonly ChatMessage[], options: ProtectionOptions): ProtectionDecision {
  const protectedIndexes = new Set<number>();
  const reasons = new Map<number, ProtectionReason[]>();
  const mark = (index: number, reason: ProtectionReason): void => {
    if (index < 0 || index >= body.length) return;
    protectedIndexes.add(index);
    const list = reasons.get(index) ?? [];
    if (!list.includes(reason)) list.push(reason);
    reasons.set(index, list);
  };

  // 원장 밖(훅 문맥 등) — 자식이 될 수 없다.
  body.forEach((message, index) => {
    if (typeof message.id !== "string" && !isCompactionAnchor(message) && message.role !== "system") mark(index, "not-in-ledger");
  });

  // 2. 마지막 실제 사용자 턴.
  for (let i = body.length - 1; i >= 0; i -= 1) {
    if (isRealUserTurn(body[i]!)) {
      mark(i, "latest-user-turn");
      break;
    }
  }

  // 3 · 11. 최근 N · 토큰 꼬리.
  let acc = 0;
  let recentStart = body.length;
  for (let i = body.length - 1; i >= 0; i -= 1) {
    const weight = estimateMessagesWeight([body[i]!]);
    const withinN = body.length - i <= Math.max(0, options.lastN);
    if (!withinN && acc + weight > options.lastTokenBudget) break;
    acc += weight;
    recentStart = i;
  }
  for (let i = recentStart; i < body.length; i += 1) mark(i, "recent");

  // 4. 진행 중 tool call — 뒤에 결과가 오지 않은 호출을 가진 assistant.
  const resultsAfter = new Map<string, number[]>();
  body.forEach((message, index) => {
    if (message.role === "tool" && typeof message.toolCallId === "string") {
      const list = resultsAfter.get(message.toolCallId) ?? [];
      list.push(index);
      resultsAfter.set(message.toolCallId, list);
    }
  });
  body.forEach((message, index) => {
    if (message.role !== "assistant" || !message.toolCalls?.length) return;
    if (message.toolCalls.some((call) => !(resultsAfter.get(call.id) ?? []).some((at) => at > index))) mark(index, "in-flight-tool-call");
  });

  // 3 의 부분집합으로 read_file 결과에 사유만.
  for (let i = recentStart; i < body.length; i += 1) {
    const message = body[i]!;
    if (message.role === "assistant" && message.toolCalls?.some((call) => call.name === "read_file")) mark(i, "recent-read");
  }

  // 6. 저널 근거.
  let unresolvedRefs = 0;
  const indexById = new Map<string, number>();
  body.forEach((message, index) => {
    if (typeof message.id === "string") indexById.set(message.id, index);
  });
  const protectRefs = (refs: readonly string[], reason: ProtectionReason): void => {
    for (const ref of refs) {
      const ids = ref.startsWith("art_") || ref.startsWith("evt_") ? options.resolveRef?.(ref) ?? [] : [ref];
      if (ids.length === 0) {
        unresolvedRefs += 1;
        continue;
      }
      for (const id of ids) {
        const index = indexById.get(id);
        if (index !== undefined) mark(index, reason);
      }
    }
  };
  if (options.journal) {
    protectRefs(options.journal.openBlockers, "open-blocker");
    protectRefs(options.journal.pendingApprovals, "pending-approval");
    protectRefs(options.journal.activeTasks, "active-task");
  }

  // 8. 살아 있는 첨부 이미지.
  body.forEach((message, index) => {
    if (message.images?.some((image) => options.imageLive ? options.imageLive(image.path) : true)) mark(index, "image");
  });

  // 9 · 10. 누적 상태 도구 · 스킬 로드의 최신 쌍.
  const latestCall = new Map<string, { assistant: number; toolCallId: string }>();
  body.forEach((message, index) => {
    if (message.role !== "assistant") return;
    for (const call of message.toolCalls ?? []) {
      if (STATEFUL_TOOLS.has(call.name)) latestCall.set(`state:${call.name}`, { assistant: index, toolCallId: call.id });
      const skill = skillNameOf(call.name, call.input);
      if (skill) latestCall.set(`skill:${skill}`, { assistant: index, toolCallId: call.id });
    }
  });
  for (const [key, entry] of latestCall) {
    const reason: ProtectionReason = key.startsWith("state:") ? "stateful-tool" : "skill-load";
    mark(entry.assistant, reason);
    for (const at of resultsAfter.get(entry.toolCallId) ?? []) if (at > entry.assistant) mark(at, reason);
  }

  // 5. tool 쌍 — 단위의 한 원소가 보호되면 단위 전체.
  for (const unit of options.units ?? []) {
    let any = false;
    for (let i = unit.start; i <= unit.end; i += 1) if (protectedIndexes.has(i)) any = true;
    if (!any) continue;
    for (let i = unit.start; i <= unit.end; i += 1) if (!protectedIndexes.has(i)) mark(i, "tool-pair");
  }

  const protectedIds = new Set<string>();
  for (const index of protectedIndexes) {
    const id = body[index]?.id;
    if (typeof id === "string") protectedIds.add(id);
  }
  return { protectedIndexes, protectedIds, reasons, unresolvedRefs };
}

/** 감사용 — 사유별 보호 수. */
export function protectionReasonCounts(decision: ProtectionDecision): Record<string, number> {
  const counts: Record<string, number> = {};
  for (const list of decision.reasons.values()) for (const reason of list) counts[reason] = (counts[reason] ?? 0) + 1;
  return counts;
}
