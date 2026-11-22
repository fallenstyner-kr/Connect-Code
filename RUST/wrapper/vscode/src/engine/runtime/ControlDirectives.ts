import type { InteractionAnswer } from "./PendingInteractions.js";

/**
 * 조종 파일의 `responses` 해석 — Plan 137 D-1.
 *
 * 승인 전용 통로(파이프·소켓·gRPC)를 새로 뚫지 않고 **있는 조종 채널을 넓힌다.** 조종
 * 파일과 inbox 는 rename-후-읽기로 경합에 안전하고 폴링·수명·정리가 이미 검증돼 있는데,
 * 해석부만 `prompts` 밖을 몰랐다.
 *
 * 파서를 `RuntimeController` 에서 떼어 낸 이유는 시험 때문이다 — 그쪽은 파일시스템
 * 폴링과 엮여 있어 "이 JSON 이 이 답으로 읽히는가" 를 따로 물을 수 없다.
 *
 * ## 형식
 *
 * ```jsonc
 * { "responses": [
 *     { "kind": "permission", "requestId": "run1:tc2:permission:1", "approved": true, "reason": "…" },
 *     { "kind": "question",   "questionId": "run1:tc3:q:1", "answer": "yes" }
 * ] }
 * ```
 *
 * `prompts` 와 한 파일에 같이 올 수 있다. 둘은 서로 독립이며, 이 함수는 `prompts` 를
 * 보지 않는다.
 */

export interface ControlResponse {
  /** 대기소에 등록된 id — permission 은 `requestId`, question 은 `questionId`. */
  id: string;
  answer: InteractionAnswer;
}

export function normalizeControlResponses(value: unknown): ControlResponse[] {
  if (!value || typeof value !== "object") return [];
  const raw = (value as { responses?: unknown }).responses;
  if (!Array.isArray(raw)) return [];
  const out: ControlResponse[] = [];
  for (const item of raw) {
    const parsed = parseOne(item);
    if (parsed) out.push(parsed);
  }
  return out;
}

function parseOne(item: unknown): ControlResponse | undefined {
  if (!item || typeof item !== "object") return undefined;
  const record = item as Record<string, unknown>;
  const reason = typeof record.reason === "string" && record.reason.trim() ? record.reason.trim() : undefined;

  if (record.kind === "permission") {
    const id = text(record.requestId);
    if (!id) return undefined;
    /*
     * `approved` 는 **반드시 boolean 이어야 한다.** 빠졌거나 문자열 "true" 로 온 것을
     * 너그럽게 참으로 읽으면, 호스트의 직렬화 결함 하나가 곧 **critical 자동 승인**이 된다.
     * 이 채널이 여는 것이 정확히 그 문 이므로 여기서는 너그러움이 위험이다.
     */
    if (typeof record.approved !== "boolean") return undefined;
    // `rememberForRun` 도 정확히 true 만 받는다 — 위와 같은 이유다(VS2022 카드의 "이번 실행 동안 허용", 2026-11-05 사용자 결정).
    return { id, answer: { kind: "permission", approved: record.approved, reason, ...(record.rememberForRun === true ? { rememberForRun: true } : {}) } };
  }

  if (record.kind === "question") {
    const id = text(record.questionId);
    if (!id) return undefined;
    // 빈 문자열은 유효한 답이 아니다 — 도구가 "답이 왔다" 로 읽고 빈 값으로 진행한다.
    const answer = text(record.answer);
    if (answer === undefined) return undefined;
    return { id, answer: { kind: "question", answer, reason } };
  }

  return undefined;
}

function text(value: unknown): string | undefined {
  return typeof value === "string" && value.trim() ? value.trim() : undefined;
}
