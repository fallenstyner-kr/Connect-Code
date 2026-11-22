/**
 * 압축 범위 선택 — Plan 172 §6. 순수 · 결정적.
 *
 * 1. 본문(system 제외, 원장 seq 순)을 `tool_call_id` 그래프로 **분리 불가 단위**로 묶는다 — assistant 의 tool_calls + 대응 결과들. 같은 id 를 다시
 *    쓴 대화(비표준 서버, V-24)는 결과를 **앞쪽의 가장 가까운** 같은 id 호출에 짝짓는다. 결과 순서가 바뀌었거나(V-25) 결과가 호출보다 먼저 와도
 *    짝의 위치들을 덮는 구간이 하나의 단위다(겹치는 구간은 합친다).
 * 2. 렌더 위치 (a)(§11.1 — 블록 렌더는 맨 앞 system 하나)에서는 원문으로 남는 첫 보호 메시지 **앞**까지만 접을 수 있다(§6 규칙 7, §11 조건 (1)).
 *    그래서 후보는 본문의 접두 구간이고, 보호 단위 · 원장 밖 메시지에서 끊는다(조건 (3) — 구멍 내기 금지).
 * 3. `minRangeTokens` 이상이고 예상 절감이 `targetSavingsTokens` 를 채우는 가장 짧은 접두. 못 채우면 가능한 가장 긴 접두(그래도 최소 미만이면 없음).
 *
 * 검색 가중치(`retrievalWeight`)는 렌더 위치 (a)의 접두 제약에서는 고를 여지가 없어 쓰지 않는다(구현 기록 — 계획 조정).
 *
 * ## 로그 계약
 *
 * 계측 없음 — 순수 함수다.
 */
import type { ChatMessage } from "../../providers/types.js";
import { estimateMessagesWeight } from "../runtime/ContextBudgetPlanner.js";
import { isCompactionAnchor } from "../runtime/CompactionAnchor.js";

export interface MessageUnit {
  /** 본문 인덱스(포함). */
  start: number;
  end: number;
}

export interface SelectedRange {
  /** 접을 본문 인덱스(접두 — 0 부터 `endIndex` 까지). */
  endIndex: number;
  /** 블록의 자식이 될 원장 ID(본문 순서, 버리는 메시지 제외, 중복 없음). */
  messageIds: string[];
  /** 접두에서 버리는 메시지의 인덱스 — 다시 만들 수 있는 압축 앵커와 본문 자리의 런타임 system(중단 표식). 원장 행은 그대로다. */
  droppedAnchors: number[];
  tokens: number;
}

/** 블록의 자식이 아니라 그냥 버리는 메시지 — 압축 앵커(사본)와 본문 자리의 system(런타임 표식, 원장에서 내용 같은 행을 공유한다). */
export function isDroppable(message: ChatMessage): boolean {
  return isCompactionAnchor(message) || message.role === "system";
}

/**
 * 분리 불가 단위(§6 2). 결과는 시작 순서. tool 메시지가 아닌 메시지 · 짝 없는 결과는 한 칸짜리 단위다.
 */
export function toolPairUnits(body: readonly ChatMessage[]): MessageUnit[] {
  const intervals: MessageUnit[] = body.map((_, index) => ({ start: index, end: index }));
  // 결과 → 앞쪽의 가장 가까운 같은 id 호출(재사용 id 대응). 앞에 없으면 뒤쪽의 가장 가까운 호출(결과가 먼저 온 경우).
  const callsById = new Map<string, number[]>();
  body.forEach((message, index) => {
    if (message.role !== "assistant") return;
    for (const call of message.toolCalls ?? []) {
      if (typeof call.id !== "string") continue;
      const list = callsById.get(call.id) ?? [];
      list.push(index);
      callsById.set(call.id, list);
    }
  });
  body.forEach((message, index) => {
    if (message.role !== "tool" || typeof message.toolCallId !== "string") return;
    const calls = callsById.get(message.toolCallId);
    if (!calls || calls.length === 0) return;
    let partner: number | undefined;
    for (const at of calls) if (at < index) partner = at;
    if (partner === undefined) partner = calls.find((at) => at > index);
    if (partner === undefined) return;
    intervals.push({ start: Math.min(partner, index), end: Math.max(partner, index) });
  });
  intervals.sort((a, b) => a.start - b.start || b.end - a.end);
  const merged: MessageUnit[] = [];
  for (const interval of intervals) {
    const last = merged[merged.length - 1];
    if (last && interval.start <= last.end) last.end = Math.max(last.end, interval.end);
    else merged.push({ ...interval });
  }
  return merged;
}

/**
 * 렌더 위치 (a)의 접두 범위(§6). `protectedIndexes` 를 담은 첫 단위 앞에서 멈춘다. 압축 앵커는 자식이 아니라 버린다(원문은 원장에 있고 다음 압축이
 * 다시 만들 수 있다). 원장 ID 가 없는 그 밖의 메시지는 보호 집합이 이미 보호한다.
 */
export function selectPrefixRange(body: readonly ChatMessage[], units: readonly MessageUnit[], protectedIndexes: ReadonlySet<number>, options: {
  minRangeTokens: number;
  targetSavingsTokens: number;
  /** 예상 요약 크기(토큰) — 절감 = 구간 토큰 − 이것. */
  summaryTokenGuess: (rangeTokens: number) => number;
}): SelectedRange | undefined {
  let tokens = 0;
  let best: SelectedRange | undefined;
  let longest: SelectedRange | undefined;
  const ids: string[] = [];
  const anchors: number[] = [];
  for (const unit of units) {
    let blocked = false;
    for (let i = unit.start; i <= unit.end; i += 1) if (protectedIndexes.has(i)) blocked = true;
    if (blocked) break;
    for (let i = unit.start; i <= unit.end; i += 1) {
      const message = body[i]!;
      tokens += estimateMessagesWeight([message]);
      if (isDroppable(message)) anchors.push(i);
      else if (typeof message.id === "string" && !ids.includes(message.id)) ids.push(message.id);
    }
    if (ids.length === 0) continue;
    const candidate: SelectedRange = { endIndex: unit.end, messageIds: [...ids], droppedAnchors: [...anchors], tokens };
    if (tokens >= options.minRangeTokens) {
      longest = candidate;
      if (!best && tokens - options.summaryTokenGuess(tokens) >= options.targetSavingsTokens) best = candidate;
    }
  }
  return best ?? longest;
}
