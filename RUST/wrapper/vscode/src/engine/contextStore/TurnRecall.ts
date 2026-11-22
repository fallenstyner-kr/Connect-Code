/**
 * 압축 뒤 턴 경계 회상 — Plan 170 §8.7(선택, 기본 꺼짐 — `contextStore.recall.onTurn`). Plan 171 착지 뒤 권장 단계(170 §12 10단계).
 *
 * 포인터 · `context_search` 는 모델이 **스스로 불러야** 효과가 있다. 압축으로 작업 뷰에서 빠진 맥락 중 이번 실제 사용자 턴과 관련 있는 것을
 * 턴 경계에서 한 번 밀어 넣는다.
 *
 * - **조건**: 저장소 available + 설정 켜짐 + 이 세션 원장에 `compacted-out` 메시지 1건 이상 + 새 run 의 마지막 사용자 메시지가 실제 사용자 턴.
 *   하나라도 아니면 아무것도 하지 않는다(호출자 · 이 함수 공통).
 * - **질의**: 그 사용자 턴 글을 그대로(질의 1개, LLM 재작성 없음) — `searchContextStore` 의 회상 경로(`recall:true`: 메시지는 `compacted-out` 만).
 * - **대상**: 원장 메시지(작업 뷰에 없는 것만) · 이벤트(저널이 켜졌을 때 — 171). 아티팩트는 대상이 아니다(그것은 `gate.hits` · `context_search` 의 몫).
 *   blocks(172)는 아직 없다.
 * - **선택**: 점수 ≥ 0.5(미검증 초기값) 를 점수 순으로 **통째로** `recall.maxBytes` 까지 — 자르지 않는다(남은 바이트보다 큰 항목은 건너뛰고 다음을
 *   본다). 한 항목이 예산보다 크면 포인터 줄(ID · 바이트 수).
 * - **세션당 1회**: 같은 `(source_type, source_id)` 는 세션당 한 번 — `recall_deliveries`(v3). 넣을 때 `offered`, 요청이 실제로 나간 뒤에만 `sent`
 *   (171 §6.4-4 와 같은 규칙). `offered` 로 남은 항목(송신 전 취소 · 차단 · 게이트가 뺌)은 다음 턴에 다시 후보가 된다.
 *   실제 장기 QA 보완: 현재 턴이 key=value로 명시 참조한 유효 사용자 규칙은 같은 예산 안에서 우선하고 턴마다 재전달할 수 있다.
 *   일반 회상 항목의 1회 정책은 유지한다. 규칙은 현재 브랜치의 활성·비제한 항목만이며 폐기/타 세션은 제외한다.
 * - **문구(166 §7 규칙 14)**: 머리말은 고정 상수. 항목마다 출처 줄(ID · seq · 시각)과 원문. `context_restore` 가 보일 때만 항목 끝에 다음 호출,
 *   아니면 머리말 아래 "생략 N건(저장소에 보존)" 한 줄. 민감(restricted) 원천은 검색이 이미 거른다 — 회상에 들어가지 않는다.
 * - **위치 · 바이트 고정**: 호출자(`ConversationRuntime`)가 재개 스냅샷 뒤 · 마지막 실제 사용자 메시지 앞에 user 역할 훅 문맥으로 넣고, 같은 run 에서는
 *   그대로 둔다. 송신 게이트가 줄여야 하면 이 블록을 가장 먼저 통째로 뺀다(167 F-03 규칙 4 의 축소 순서: 회상 → retrieval → memory).
 *
 * ## 로그 계약
 *
 * 계측 없음 — 실행 로그에 쓰지 않는다. 기록 실패(전달 표시)는 삼키고 회상은 그 턴에 없을 뿐이다. 본문은 저장본(redacted)만 싣는다.
 */
import { CONTEXT_RECALL_TAG, HOOK_CONTEXT_MARKER } from "../runtime/HookContextMarker.js";
import { redactSecretValues } from "../runtime/LogRedaction.js";
import type { ContextIndexer } from "./ContextIndexer.js";
import { searchContextStore, DEFAULT_SEARCH_LIMITS } from "./ContextSearch.js";
import type { ContextStore, ProjectScope } from "./ContextStore.js";
import { eventSummary, isSessionEventType } from "./eventSchemas.js";
import { LEDGER_BEGIN_BUSY_TIMEOUT_MS, withImmediateTransaction, withStoreRetry } from "./SqliteDriver.js";

/** 고정 머리말(V-23 · V-34 가 바이트를 고정한다). */
export const RECALL_HEADER = "Earlier context related to this request, recalled from the context store:";
/** 회상 최소 점수(미검증 초기값 — Plan 173 벤치로 조정). */
export const RECALL_MIN_SCORE = 0.5;
const RECALL_CANDIDATES = 12;
const SHORT_BEGIN_WAIT = { beginBusyTimeoutMs: LEDGER_BEGIN_BUSY_TIMEOUT_MS } as const;

export interface RecallItem {
  sourceType: "message" | "event";
  sourceId: string;
  /** An active user instruction explicitly referenced by this turn; its latest delivery may repeat. */
  repeatableRule?: true;
}

/** Exact bounded key=value references, including single-digit identifiers that generic FTS cannot distinguish. */
function explicitReferences(text: string, maxChars = 64 * 1024): Set<string> {
  const found = new Set<string>();
  const bounded = text.slice(0, maxChars);
  // Consume the whole value before applying the length limit; a capped regex would accept a different value's prefix.
  const pattern = /\b([A-Za-z_][A-Za-z0-9_.-]{0,63})\s*=\s*([A-Za-z0-9_.:/\\-]+)/g;
  for (const match of bounded.matchAll(pattern)) {
    if (match.index + match[0].length === bounded.length && text.length > bounded.length && /[A-Za-z0-9_.:/\\-]/.test(text[bounded.length]!)) continue;
    const value = match[2]!.replace(/\.+$/, "");
    if (value && value.length <= 128) found.add(`${match[1]}=${value}`);
    if (found.size >= 32) break;
  }
  return found;
}

function referencedActiveRules(ctx: RecallContext): RecallItem[] {
  if (!ctx.journalEnabled) return [];
  const references = explicitReferences(ctx.prompt, 1_900);
  if (!references.size) return [];
  return ctx.store.journalFor(ctx.scope).ruleList(ctx.sessionId)
    .filter(rule => !rule.restricted && [...explicitReferences(rule.text)].some(reference => references.has(reference)))
    .sort((a, b) => Number(b.pinned) - Number(a.pinned) || b.turn - a.turn || a.eventId.localeCompare(b.eventId))
    .slice(0, RECALL_CANDIDATES)
    .map(rule => ({ sourceType: "event", sourceId: rule.eventId, repeatableRule: true }));
}

export interface RecallBlock {
  /** 모델로 가는 메시지 본문(첫 줄 훅 문맥 표식, 둘째 줄 회상 표식). */
  content: string;
  items: RecallItem[];
  omitted: number;
  bytes: number;
}

export interface RecallContext {
  store: ContextStore;
  scope: ProjectScope;
  indexer?: ContextIndexer;
  workspaceRoot: string;
  sessionId: string;
  /** 이번 실제 사용자 턴 글. */
  prompt: string;
  maxBytes: number;
  /** `context_restore` 가 이번 요청의 도구 목록에 보이는가. */
  restoreVisible: boolean;
  /** 저널이 켜져 있다 — 이벤트도 대상. */
  journalEnabled: boolean;
  signal?: AbortSignal;
}

function bytesOf(text: string): number {
  return Buffer.byteLength(text, "utf8");
}

/** 이 세션 원장에 압축으로 빠진 메시지가 있는가(§8.7 조건). */
export function sessionHasCompactedOut(store: ContextStore, scope: ProjectScope, sessionId: string): boolean {
  try {
    return store.handle().prepare("SELECT 1 AS present FROM messages WHERE project_id = ? AND session_id = ? AND view_state = 'compacted-out' LIMIT 1").get(scope.projectId, sessionId) !== undefined;
  } catch {
    return false;
  }
}

/** 이미 이 세션에 보낸(`sent`) 항목. */
function alreadySent(store: ContextStore, scope: ProjectScope, sessionId: string, item: RecallItem): boolean {
  return store.handle().prepare("SELECT 1 AS present FROM recall_deliveries WHERE project_id = ? AND session_id = ? AND source_type = ? AND source_id = ? AND state = 'sent'")
    .get(scope.projectId, sessionId, item.sourceType, item.sourceId) !== undefined;
}

/** 항목의 원문(저장본) · 출처 줄 재료. 없거나 민감하면 `undefined`. */
async function itemText(ctx: RecallContext, item: RecallItem): Promise<{ text: string; seq: number; createdAt: string; role?: string } | undefined> {
  if (item.sourceType === "message") {
    const message = await ctx.store.ledgerFor(ctx.scope).get(ctx.scope, item.sourceId);
    if ("error" in message || message.sensitivity === "restricted" || message.sessionId !== ctx.sessionId) return undefined;
    // 저장본이라도 비밀처럼 보이는 값은 가려서 싣는다(검색 청크와 같은 규칙 — Plan 170 리뷰 H-1).
    return { text: redactSecretValues(message.content), seq: message.seq, createdAt: message.createdAt, role: message.role };
  }
  const row = ctx.store.handle().prepare("SELECT session_id, seq, event_type, data_json, index_state, created_at FROM session_events WHERE project_id = ? AND event_id = ?").get(ctx.scope.projectId, item.sourceId);
  if (!row || String(row.index_state) === "restricted" || String(row.session_id) !== ctx.sessionId) return undefined;
  const type = String(row.event_type);
  if (!isSessionEventType(type)) return undefined;
  try {
    const data = JSON.parse(String(row.data_json)) as Record<string, unknown>;
    return { text: eventSummary({ eventType: type, data }), seq: Number(row.seq), createdAt: String(row.created_at) };
  } catch {
    return undefined;
  }
}

/**
 * 회상 블록을 만든다(§8.7). 조건이 맞지 않거나 담을 것이 없으면 `undefined`. 던지지 않는다. 결정적이다 — 같은 저장소 상태 · 같은 글 · 같은
 * 예산이면 같은 바이트(검색 정렬이 결정적이다).
 */
export async function buildTurnRecall(ctx: RecallContext): Promise<RecallBlock | undefined> {
  try {
    if (!ctx.prompt.trim() || !sessionHasCompactedOut(ctx.store, ctx.scope, ctx.sessionId)) return undefined;
    const referencedRules = referencedActiveRules(ctx);
    const result = await searchContextStore(
      { queries: [ctx.prompt.slice(0, 1_900)], sources: ctx.journalEnabled ? ["messages", "events"] : ["messages"], topK: RECALL_CANDIDATES },
      {
        store: ctx.store,
        scope: ctx.scope,
        ...(ctx.indexer ? { indexer: ctx.indexer } : {}),
        workspaceRoot: ctx.workspaceRoot,
        sessionId: ctx.sessionId,
        limits: { ...DEFAULT_SEARCH_LIMITS, topK: RECALL_CANDIDATES, maxTotalTokens: 20_000 },
        restoreVisible: false,
        journalEnabled: ctx.journalEnabled,
        recall: true,
        ...(ctx.signal ? { signal: ctx.signal } : {}),
      },
    );
    if (!result.ok && referencedRules.length === 0) return undefined;
    const lines: string[] = [];
    const items: RecallItem[] = [];
    const seen = new Set<string>();
    let omitted = 0;
    const header = `${HOOK_CONTEXT_MARKER}\n${CONTEXT_RECALL_TAG}\n${RECALL_HEADER}`;
    let used = bytesOf(header);
    const candidates: RecallItem[] = [...referencedRules];
    for (const hit of result.ok ? result.hits : []) {
      if (hit.score < RECALL_MIN_SCORE || hit.historical) continue;
      const item: RecallItem | undefined = hit.messageId ? { sourceType: "message", sourceId: hit.messageId } : hit.eventId ? { sourceType: "event", sourceId: hit.eventId } : undefined;
      if (item) candidates.push(item);
    }
    for (const item of candidates) {
      if (!item || seen.has(`${item.sourceType}:${item.sourceId}`)) continue;
      seen.add(`${item.sourceType}:${item.sourceId}`);
      if (!item.repeatableRule && alreadySent(ctx.store, ctx.scope, ctx.sessionId, item)) continue;
      const material = await itemText(ctx, item);
      if (!material) continue;
      // 리뷰 M-6: 누가 한 말인지(역할 · 사건)를 출처 줄에 적고, 본문은 펜스로 감싼다(CommonMark — 본문의 가장 긴 백틱 줄보다 길게) — 회상한
      // assistant · 도구 글이 사용자 지시처럼 읽히거나 블록 구조를 흉내 내지 못하게.
      const source = `[${item.sourceId} · ${item.sourceType === "message" ? material.role ?? "message" : "event"} · seq ${material.seq} · ${material.createdAt}]`;
      const next = item.sourceType === "message" && ctx.restoreVisible ? `\nfull: context_restore(${JSON.stringify({ messageId: item.sourceId })})` : "";
      const longestRun = Math.max(0, ...material.text.split("\n").map((line) => line.match(/^ {0,3}(`+)/)?.[1]?.length ?? 0));
      const fence = "`".repeat(Math.max(3, longestRun + 1));
      let entry = `${source}\n${fence}\n${material.text}\n${fence}${next}`;
      if (bytesOf(entry) + 1 > ctx.maxBytes - bytesOf(header)) {
        // 한 항목이 예산보다 크다 — 포인터 줄(ID · 바이트 수)로.
        entry = `${source} ${bytesOf(material.text)} bytes${next}`;
      }
      const cost = bytesOf(entry) + 1;
      if (used + cost > ctx.maxBytes) {
        omitted += 1;
        continue;
      }
      used += cost;
      lines.push(entry);
      items.push(item);
    }
    // 리뷰 L-1: 생략 줄도 예산에 든다 — 넘치면 뒤 항목을 빼서(생략으로 센다) 맞춘다.
    const omittedLineOf = (count: number): string[] => (count > 0 && !ctx.restoreVisible ? [`omitted: ${count} items (kept in the context store)`] : []);
    while (items.length > 0 && bytesOf([header, ...omittedLineOf(omitted), ...lines].join("\n")) > ctx.maxBytes) {
      lines.pop();
      items.pop();
      omitted += 1;
    }
    if (items.length === 0) return undefined;
    const content = [header, ...omittedLineOf(omitted), ...lines].join("\n");
    return { content, items, omitted, bytes: bytesOf(content) };
  } catch {
    return undefined;
  }
}

/** 넣었다 — `offered`(이미 `sent` 면 그대로). 실패는 삼킨다. */
export async function markRecallOffered(store: ContextStore, scope: ProjectScope, sessionId: string, items: readonly RecallItem[]): Promise<void> {
  if (items.length === 0) return;
  try {
    await withStoreRetry(() => withImmediateTransaction(store.handle(), () => {
      const statement = store.handle().prepare(
        "INSERT INTO recall_deliveries(project_id, session_id, source_type, source_id, state, updated_at) VALUES (?, ?, ?, ?, 'offered', ?) "
        + "ON CONFLICT(project_id, session_id, source_type, source_id) DO UPDATE SET updated_at = excluded.updated_at WHERE recall_deliveries.state = 'offered'",
      );
      const repeated = store.handle().prepare(
        "INSERT INTO recall_deliveries(project_id, session_id, source_type, source_id, state, updated_at) VALUES (?, ?, ?, ?, 'offered', ?) "
        + "ON CONFLICT(project_id, session_id, source_type, source_id) DO UPDATE SET state = 'offered', updated_at = excluded.updated_at",
      );
      for (const item of items) (item.repeatableRule ? repeated : statement).run(scope.projectId, sessionId, item.sourceType, item.sourceId, store.now());
    }, SHORT_BEGIN_WAIT));
  } catch {
    // 표시하지 못하면 다음 턴에 다시 후보가 될 뿐이다.
  }
}

/** 요청이 실제로 나갔다(provider 의 첫 응답 사건) — `sent`. 실패는 삼킨다. */
export async function markRecallSent(store: ContextStore, scope: ProjectScope, sessionId: string, items: readonly RecallItem[]): Promise<void> {
  if (items.length === 0) return;
  try {
    await withStoreRetry(() => withImmediateTransaction(store.handle(), () => {
      const statement = store.handle().prepare(
        "INSERT INTO recall_deliveries(project_id, session_id, source_type, source_id, state, updated_at) VALUES (?, ?, ?, ?, 'sent', ?) "
        + "ON CONFLICT(project_id, session_id, source_type, source_id) DO UPDATE SET state = 'sent', updated_at = excluded.updated_at",
      );
      for (const item of items) statement.run(scope.projectId, sessionId, item.sourceType, item.sourceId, store.now());
    }, SHORT_BEGIN_WAIT));
  } catch {
    // 다음 턴에 같은 항목이 다시 들어갈 수 있다(거짓 소비보다 중복이 낫다).
  }
}
