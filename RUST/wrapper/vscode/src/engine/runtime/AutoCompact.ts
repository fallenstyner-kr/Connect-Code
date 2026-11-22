import type { ChatMessage } from "../../providers/types.js";
import { isHookContextMessage } from "./HookContextMarker.js";
import { isRealUserTurn } from "./SyntheticTurn.js";
import { ANCHOR_PREFIX, LATEST_ANCHOR_PREFIX, compactionAnchorOriginal, isCompactionAnchor } from "./CompactionAnchor.js";

/*
 * 로그 계약: 계측 없음 — 결정론적 배열 변환만 한다. 압축 결과의 기록은 호출자(`ContextPreflight`)의 몫이다.
 */

// A single tool result larger than this is truncated so it cannot single-handedly overflow the
// context or block compaction from making progress. ≈ 20k tokens at ~4 chars/token.
const MAX_TOOL_MSG_CHARS = 80_000;
// Cap the re-anchored FIRST user request (the task intent) so a huge original prompt cannot itself
// bloat the compacted set. Never applied to the latest instruction (Plan 167 F-07).
const MAX_ANCHOR_CHARS = 4_000;
/**
 * 압축 앵커의 머리말 — 정의는 `CompactionAnchor.ts`(순환 import 회피). 데스크톱이 여기서 가져오므로 다시 내보낸다.
 * 재압축 때 이 머리말을 알아봐서 벗기므로 사이클마다 쌓이지 않는다.
 */
export { ANCHOR_PREFIX, LATEST_ANCHOR_PREFIX, isCompactionAnchor };

/**
 * The retained tail after compaction can contain no real `user` message (only assistant/tool pairs
 * survive a long agentic loop), which strict Jinja chat templates (e.g. Qwen3) reject with HTTP 400
 * `raise_exception('No user query found in messages.')`. Rebuild a `user` anchor from the earliest
 * user message so the model keeps the original request and the template always finds a query.
 *
 * Plan 108 (P0-2/I-2): the per-run hook context block (Second Brain notes, notepad/README injection —
 * see HookContextMarker.ts) is spliced in as a `user` message so it survives mid-array without a
 * leading-system-message rejection. On a session's first turn it IS the earliest `user` message, so
 * without this exclusion a mid-run compaction would promote it to "Original request — earlier
 * conversation was compacted", permanently pinning retrieved notes into durable history as if the user
 * had asked for them — the exact context-pollution loop this exclusion closes.
 */
export function buildUserAnchor(messages: ChatMessage[]): ChatMessage {
  const firstUser = messages.find((message) => message.role === "user" && message.content.trim() && !isHookContextMessage(message));
  const text = firstUser?.content.trim();
  if (!firstUser || !text) return { role: "user", content: ANCHOR_FALLBACK_TEXT };
  const original = text.startsWith(ANCHOR_PREFIX) ? text.slice(ANCHOR_PREFIX.length) : text;
  return { role: "user", content: `${ANCHOR_PREFIX}${original.slice(0, MAX_ANCHOR_CHARS)}`, ...anchorFields(firstUser) };
}

/**
 * 압축 꼬리에 user 질의가 하나도 없을 때 넣는 엔진의 문장(BUG-E). 앵커 머리말이 없어 `isCompactionAnchor` 로는 보이지 않으므로,
 * 원장(Plan 168)이 이 문장을 사람 발화가 아니라 엔진이 지은 턴(`synthetic`)으로 분류할 때 이 상수를 본다.
 */
export const ANCHOR_FALLBACK_TEXT = "Continue with the current task based on the summary above.";

/**
 * 앵커가 가리키는 원래 메시지 (Plan 168 §8.2) — `anchorOf` 는 언제나 단다(원래 메시지에 원장 id 가 없으면 `"unknown"`, Plan 166 D-14
 * 예외). `derivedFrom: "anchor"` 는 저장소가 켜졌을 때만 단다 — 원장 id 를 가진 원본(또는 그런 원본을 가리키던 앞 앵커)이 그 증거다.
 * 재압축에서 앞 앵커가 원본이면 그 앵커의 `anchorOf` 를 물려받는다(앵커의 앵커를 만들지 않는다).
 */
function anchorFields(source: ChatMessage): Pick<ChatMessage, "anchorOf" | "derivedFrom"> {
  const anchorOf = source.anchorOf ?? source.id ?? "unknown";
  const storeOn = source.id !== undefined || source.derivedFrom === "anchor";
  return storeOn ? { anchorOf, derivedFrom: "anchor" } : { anchorOf };
}

/** 앵커 후보 하나 — 원래 메시지(꼬리에 있는지 보려고)와 머리말을 벗긴 원문(자르지도 다듬지도 않은 것). */
interface AnchorCandidate {
  message: ChatMessage;
  original: string;
}

function realUserCandidate(message: ChatMessage): AnchorCandidate | undefined {
  if (message.role !== "user" || !message.content.trim() || !isRealUserTurn(message)) return undefined;
  return { message, original: message.content };
}

function priorAnchorCandidate(message: ChatMessage): AnchorCandidate | undefined {
  const original = compactionAnchorOriginal(message);
  return original?.trim() ? { message, original } : undefined;
}

/**
 * Plan 167 F-07 (RC-07, INV-05): 압축 뒤 작업 뷰에 다시 넣을 앵커 — `[첫 앵커?, 마지막 앵커?]`.
 *
 * 마지막 실제 사용자 턴(실행 중 끼어든 조종 메시지 포함)이 cold 구간으로 밀렸을 때만 넣는다. 꼬리에 있으면 앵커는 없다 —
 * 예전 동작 그대로다(그때 첫 앵커를 따로 넣으면 작은 기록의 압축이 "진척 없음"·`blocked` 로 끝났다: 계획과 다르게 한 곳,
 * 실측 근거는 `test/adaptive-window-wiring`·`base-gates`(F-2)·`skill-system-prompt` 의 압축 시험).
 *
 * - **첫 앵커**: 첫 실제 사용자 턴(작업 의도). 4,000자에서 자른다.
 * - **마지막 앵커**: 마지막 실제 사용자 턴. **원문 전체**를 싣는다 — 앞뒤 절단은 중간의 금지·수정 지시를 없앤다. 보호분만으로
 *   창을 넘으면 압축이 `blocked` 로 끝난다(지시를 자르지 않는다).
 * - 첫·마지막이 같은 턴(또는 같은 글)이면 앵커는 하나이고, 그것이 곧 최신 지시이므로 자르지 않는다.
 *
 * "실제 사용자 턴" 은 `isRealUserTurn` 이다 — 합성 턴·훅 문맥·계획 단계 프롬프트·압축 앵커는 아니다. 그래서 꼬리의
 * 마지막 user 가 계획 단계 프롬프트면 그 앞의 실제 사용자 턴이 마지막 앵커가 된다(V-50). 재압축 때 cold 에 원문 대신
 * 이전 앵커만 있으면 그 앵커의 원문을 다시 쓴다 — 머리말이 쌓이지 않는다. 앵커는 첫 앵커 후보는 되지만, 그 뒤에 실제
 * 사용자 턴이 하나라도 있으면 마지막 앵커 후보가 아니다.
 *
 * 실제 사용자 턴도 이전 앵커도 하나 없으면(엔진이 지은 턴만 있는 세션) 예전 동작 그대로다: 꼬리에 훅 문맥이 아닌 user 가
 * 있으면 앵커 없음, 없으면 `buildUserAnchor` — strict chat template 이 user 질의를 늘 찾게 한다(BUG-E).
 */
export function buildUserAnchors(recentTail: ChatMessage[], source: ChatMessage[]): ChatMessage[] {
  let first: AnchorCandidate | undefined;
  let lastReal: AnchorCandidate | undefined;
  let lastPriorAnchor: AnchorCandidate | undefined;
  for (const message of source) {
    const real = realUserCandidate(message);
    const prior = real ? undefined : priorAnchorCandidate(message);
    first ??= real ?? prior;
    if (real) lastReal = real;
    if (prior) lastPriorAnchor = prior;
  }
  const last = lastReal ?? lastPriorAnchor;
  if (!first || !last) {
    const tailHasUser = recentTail.some((message) => message.role === "user" && !isHookContextMessage(message));
    return tailHasUser ? [] : [buildUserAnchor(source)];
  }
  // 마지막 실제 사용자 턴이 꼬리에 있다 — 최신 지시는 원문으로 남아 있고 user 질의도 있다. 예전처럼 앵커를 넣지 않는다.
  if (recentTail.includes(last.message)) return [];
  const lastIsFirst = last === first || last.original.trim() === first.original.trim();
  // 첫 앵커는 예전처럼 앞뒤 공백을 다듬는다. 그것이 곧 최신 지시일 때만 자르지 않는다.
  const intent = first.original.trim();
  const anchors: ChatMessage[] = [{ role: "user", content: `${ANCHOR_PREFIX}${lastIsFirst ? intent : intent.slice(0, MAX_ANCHOR_CHARS)}`, ...anchorFields(first.message) }];
  if (!lastIsFirst) anchors.push({ role: "user", content: `${LATEST_ANCHOR_PREFIX}${last.original}`, ...anchorFields(last.message) });
  return anchors;
}

/**
 * Whether slicing to the last `retainCount` messages would orphan a tool_call/tool_result pair.
 * Providers reject a `tool_result` whose matching `tool_use` was sliced away, and an assistant
 * tool_call whose result is missing. Returns true only when the retained tail is self-consistent.
 */
export function canCompactSafely(messages: ChatMessage[], retainCount: number): boolean {
  const tail = messages.slice(-retainCount);
  const pendingToolCalls = new Set<string>();
  const seenToolCallIds = new Set<string>();
  for (const message of tail) {
    if (message.role === "assistant" && message.toolCalls) {
      for (const call of message.toolCalls) {
        pendingToolCalls.add(call.id);
        seenToolCallIds.add(call.id);
      }
    } else if (message.role === "tool" && message.toolCallId) {
      if (!seenToolCallIds.has(message.toolCallId)) return false; // orphan tool_result at head
      pendingToolCalls.delete(message.toolCallId);
    }
  }
  return pendingToolCalls.size === 0;
}

/**
 * Find a retain window (>= minRetain) whose tail is tool-pair-safe. Widens in steps of 2 up to the
 * full message count. Returns the safe retain count, or the full length if no smaller safe window
 * exists (compaction then degenerates to "keep everything", which is at least well-formed).
 */
export function findSafeRetainBoundary(messages: ChatMessage[], minRetain: number): number {
  const start = Math.max(1, minRetain);
  const max = messages.length;
  for (let retain = start; retain <= max; retain += 1) {
    if (canCompactSafely(messages, retain)) return retain;
  }
  return max;
}

/**
 * Plan 120 §8.4: whether every `tool` result in the array references a preceding assistant
 * `tool_call` id — a message array with an orphan tool_result 400s against every provider adapter.
 * Used by the semantic compactor to validate an assembled candidate (mirrors ConversationRuntime's
 * local well-formedness check used for the overflow-recovery path).
 */
export function isWellFormedToolSequence(messages: ChatMessage[]): boolean {
  const seen = new Set<string>();
  for (const message of messages) {
    if (message.role === "assistant" && message.toolCalls) {
      for (const call of message.toolCalls) seen.add(call.id);
    } else if (message.role === "tool" && message.toolCallId && !seen.has(message.toolCallId)) {
      return false;
    }
  }
  return true;
}

/** Truncate any single oversized tool message in place so it cannot overflow the context or block
 * compaction from making progress. Returns true if any message was truncated.
 *
 * Plan 168 §8.2: a truncated copy keeps the ledger id and is marked `derivedFrom: "compaction-truncation"` — the ledger keeps
 * the original and ignores this copy's different hash. Only messages that carry a ledger id (context store on) get the mark,
 * so with the store off the copy is byte-identical to before. */
/**
 * tool 메시지 내용(JSON)에서 게이트 envelope 의 `gate.original.artifactId` 를 찾는다(Plan 169 §5.8). 구조화 필드만 믿는다 — 파싱이
 * 되고 `gate.original.stored === true` 인 경우만(실패 갈래의 `{error, result:{…, gate}}` 도 본다). 없으면 `undefined`.
 */
function gateArtifactIdOf(content: string): string | undefined {
  let parsed: unknown;
  try {
    parsed = JSON.parse(content);
  } catch {
    return undefined;
  }
  for (const candidate of [parsed, (parsed as { result?: unknown } | null)?.result]) {
    const original = (candidate as { gate?: { original?: { stored?: unknown; artifactId?: unknown } } } | null)?.gate?.original;
    if (original?.stored === true && typeof original.artifactId === "string" && /^art_[0-9a-z]{9}_[0-9a-f]{8}$/.test(original.artifactId)) return original.artifactId;
  }
  return undefined;
}

export function truncateOversizedToolMessages(messages: ChatMessage[]): boolean {
  let changed = false;
  for (let i = 0; i < messages.length; i++) {
    if (messages[i].role === "tool" && messages[i].content.length > MAX_TOOL_MSG_CHARS) {
      // Plan 169 §5.8: 게이트 envelope 의 원본 참조가 있으면 잘림 표시에 그 ID 를 싣는다(게이트가 꺼져 있으면 참조가 없어 지금과 같다).
      const artifactId = gateArtifactIdOf(messages[i].content);
      messages[i] = {
        ...messages[i],
        content: messages[i].content.slice(0, MAX_TOOL_MSG_CHARS) + (artifactId
          ? `\n[...truncated: output exceeded context limit... Full output: ${artifactId}]`
          : "\n[...truncated: output exceeded context limit...]"),
        ...(messages[i].id !== undefined ? { derivedFrom: "compaction-truncation" as const } : {}),
      };
      changed = true;
    }
  }
  return changed;
}
