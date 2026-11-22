/**
 * 모델 도구 셋 — Plan 170 §8.1 `context_search` · §8.2 `context_restore` · §8.3 `context_status`(§8.4 가시성 · 권한).
 *
 * - 등록은 `createRuntimeEnvironment` 가 저장소 손잡이가 available 이고 `contextStore.enabled` 일 때만 한다 — 등록하지 않으면 레지스트리 ·
 *   실행기 어디에도 없다. 셋 다 `permission:'read'`(승인 없음, plan 모드 허용). `ToolVisibilityPolicy` 는 바꾸지 않는다 — cowork 목적은
 *   허용 목록 밖이라 숨고, `plan-decomposition` 에서도 숨는다.
 * - 설명 · 스키마 · system 문장은 고정 문자열이다(프리픽스 안정 — V-23).
 * - 결과는 게이트를 다시 지나지 않는다(Plan 169 `GATE_EXCLUDED_TOOLS` — 새 아티팩트 · 새 청크 0, V-31).
 * - 실행 문맥(창 · 보이는 도구 · 남은 송신 예산 · 작업 뷰의 envelope 세대 조회)은 `ToolExecutor.setRunContext` 가 요청마다 채우는
 *   `ContextToolRunState` 에서 읽는다. 값이 없으면(시험 · 구판 경로) 남은 송신 예산 항을 빼고 설정 · 프로파일 상한만 쓴다.
 *
 * ## 로그 계약
 *
 * 계측 없음 — 실행 로그에는 `ToolExecutor` 의 tool-call · tool-result 항목만(본문은 그쪽 규칙대로 요약 · 마스킹). 결과의 오류 코드 ·
 * 영수증이 상태를 말한다. 저장소를 열 수 없으면 `CONTEXT_STORE_UNAVAILABLE` 로 답하고 대화는 계속된다.
 */
import { CONTEXT_STORE_RESTORE_MAX_BYTES, defaultContextStoreSearchSettings, type ConnectSettings } from "../../../config/schema.js";
import type { ContextStoreHandle } from "../../contextStore/ContextStoreHost.js";
import { restoreFromContextStore, RESTORE_PROFILE_CAP_BYTES } from "../../contextStore/ContextRestore.js";
import { searchContextStore, type SearchLimits } from "../../contextStore/ContextSearch.js";
import { probeSqlite } from "../../contextStore/SqliteDriver.js";
import { recordContextMetric } from "../../contextStore/ContextMetrics.js";
import { resolveToolOutputProfile, type GateRunContext } from "../output/ToolOutputGate.js";
import type { ToolExecutionContext, ToolImplementation, ToolSpec } from "../specs.js";

// ── 고정 문자열(V-23 — run 마다 같은 바이트) ─────────────────────────────────

export const CONTEXT_SEARCH_DESCRIPTION = "Search stored tool outputs, files you read, and earlier conversation in this workspace. Returns snippets with source, line range and hash. Use before re-running a long command or re-reading a large file.";
export const CONTEXT_RESTORE_DESCRIPTION = "Restore the exact stored original (tool output, file excerpt, earlier message or compression block) by the id from a gate envelope, a block header or a context_search hit. Give exactly one of: artifactId (with lineStart/lineEnd, or byteOffset), messageId, chunkId, blockId (lists the block's children; add expand to read chosen ones), cursor. Long originals come back in parts: call again with nextCursor.";
/**
 * 블록 모드가 아닐 때(Plan 172 독립 리뷰 F11 — 저장소 켜짐 · blocks=off 의 프리픽스를 블록 기능이 바꾸지 않게) 쓰는 설명. 블록 원천 · `blockId` 를 말하지 않는다.
 * 고정 문자열이다(V-23 — run 마다 같은 바이트).
 */
export const CONTEXT_RESTORE_DESCRIPTION_NO_BLOCKS = "Restore the exact stored original (tool output, file excerpt or earlier message) by the id from a gate envelope or a context_search hit. Give exactly one of: artifactId (with lineStart/lineEnd, or byteOffset), messageId, chunkId, cursor. Long originals come back in parts: call again with nextCursor.";
export const CONTEXT_STATUS_DESCRIPTION ="Show the context store status for this workspace: availability, originals stored in this session, indexing progress and search limits.";
/** §8.4 — 도구가 등록된 경우에만 `home` · `code` 두 surface 에 같은 문장 하나. */
export const CONTEXT_STORE_TOOLS_SYSTEM_SENTENCE = "Large tool outputs are stored and come back as excerpts with an artifact ID; to see more, call context_search or context_restore with that ID.";

export const CONTEXT_STORE_TOOL_NAMES: readonly string[] = Object.freeze(["context_search", "context_restore", "context_status"]);

const SEARCH_SPEC: ToolSpec = {
  name: "context_search",
  description: CONTEXT_SEARCH_DESCRIPTION,
  inputSchema: {
    type: "object",
    required: ["queries"],
    properties: {
      queries: { type: "array", items: { type: "string" }, minItems: 1, maxItems: 10, description: "1-5 short queries: identifiers, error codes, file names, distinctive words." },
      sources: { type: "array", items: { type: "string", enum: ["artifacts", "files", "messages", "events", "blocks"] }, description: "Which stored sources to search. Default: all available." },
      topK: { type: "integer", minimum: 1, maximum: 20, description: "Hits per query." },
      maxTotalTokens: { type: "integer", minimum: 1, description: "Upper bound for the whole answer (cannot exceed the configured limit)." },
      filters: {
        type: "object",
        properties: {
          contentType: { type: "string", enum: ["code", "markdown", "log", "json", "csv", "html", "text", "message"] },
          toolName: { type: "string" },
          sessionOnly: { type: "boolean", description: "false also searches other sessions of this workspace (marked historical)." },
          allowStale: { type: "boolean", description: "false drops hits from files that changed after they were read." },
          includeHistorical: { type: "boolean", description: "true also searches abandoned branches (marked historical)." },
        },
      },
    },
  },
  permission: "read",
  hostSupport: { vsix: true, cli: true },
};

const RESTORE_SPEC: ToolSpec = {
  name: "context_restore",
  description: CONTEXT_RESTORE_DESCRIPTION,
  inputSchema: {
    type: "object",
    properties: {
      artifactId: { type: "string", description: "art_… id from gate.original or a search hit." },
      lineStart: { type: "integer", minimum: 1 },
      lineEnd: { type: "integer", minimum: 1 },
      byteOffset: { type: "integer", minimum: 0 },
      maxBytes: { type: "integer", minimum: 1 },
      messageId: { type: "string" },
      chunkId: { type: "string", description: "chunk_… id from a search hit." },
      cursor: { type: "string", description: "nextCursor from the previous context_restore answer." },
      blockId: { type: "string", description: "blk_… id from a block header or a search hit." },
      depth: { type: "integer", minimum: 1, maximum: 3, description: "With blockId: levels of child blocks to list (default 1)." },
      expand: { type: "array", items: { type: "string" }, maxItems: 50, description: "With blockId: child ids (m_… or blk_…) to expand." },
      includeHistorical: { type: "boolean", description: "true reads a source from another session or an abandoned branch (as history)." },
    },
  },
  permission: "read",
  hostSupport: { vsix: true, cli: true },
};

/** 블록 모드가 아닐 때의 두 스펙(F11) — 검색 원천 목록에 `blocks` 가 없고, 복원에 `blockId` · `depth` · `expand` 가 없다. */
function withoutBlocks(): { search: ToolSpec; restore: ToolSpec } {
  const searchSchema = JSON.parse(JSON.stringify(SEARCH_SPEC.inputSchema)) as { properties: { sources: { items: { enum: string[] } } } };
  searchSchema.properties.sources.items.enum = searchSchema.properties.sources.items.enum.filter((source) => source !== "blocks");
  const restoreSchema = JSON.parse(JSON.stringify(RESTORE_SPEC.inputSchema)) as { properties: Record<string, unknown> };
  for (const key of ["blockId", "depth", "expand"]) delete restoreSchema.properties[key];
  return {
    search: { ...SEARCH_SPEC, inputSchema: searchSchema as unknown as ToolSpec["inputSchema"] },
    restore: { ...RESTORE_SPEC, description: CONTEXT_RESTORE_DESCRIPTION_NO_BLOCKS, inputSchema: restoreSchema as unknown as ToolSpec["inputSchema"] },
  };
}

const STATUS_SPEC: ToolSpec = {
  name: "context_status",
  description: CONTEXT_STATUS_DESCRIPTION,
  inputSchema: { type: "object", properties: {} },
  permission: "read",
  hostSupport: { vsix: true, cli: true },
};

/**
 * 요청마다 갱신되는 실행 문맥 — `ToolExecutor.setRunContext` 가 채운다.
 *
 * 리뷰 M-4: 같은 응답의 여러 `context_search` · `context_restore` 호출이 같은 남은 송신 예산을 각자 전부 쓰지 않게, 호출이 돌려준 토큰
 * 추정을 이 요청의 예산에서 차감한다(`set` 이 새 요청에서 0 으로 되돌린다).
 */
export class ContextToolRunState {
  context: GateRunContext = {};
  private consumedTokens = 0;

  set(context: GateRunContext): void {
    this.context = { ...context };
    this.consumedTokens = 0;
  }

  /** 이번 요청에서 아직 쓸 수 있는 송신 예산(토큰). 모르면 `undefined`. */
  remainingBudget(): number | undefined {
    const total = this.context.remainingInputBudgetTokens;
    return total === undefined ? undefined : Math.max(0, total - this.consumedTokens);
  }

  consume(tokens: number): void {
    if (Number.isFinite(tokens) && tokens > 0) this.consumedTokens += Math.ceil(tokens);
  }
}

function limitsOf(settings: ConnectSettings | undefined): SearchLimits {
  const search = settings?.contextStore?.search ?? defaultContextStoreSearchSettings();
  return { maxQueries: search.maxQueries, topK: search.topK, maxTotalTokens: search.maxTotalTokens, stalePolicy: search.stalePolicy };
}

function restoreLimits(settings: ConnectSettings | undefined, state: ContextToolRunState): { maxBytes: number; profileCapBytes: number } {
  const profile = resolveToolOutputProfile(settings?.toolOutput?.profile, state.context.windowTokens);
  return {
    maxBytes: settings?.contextStore?.restore?.maxBytes ?? CONTEXT_STORE_RESTORE_MAX_BYTES.default,
    profileCapBytes: RESTORE_PROFILE_CAP_BYTES[profile.id] ?? RESTORE_PROFILE_CAP_BYTES["balanced-64k"]!,
  };
}

const UNAVAILABLE = { ok: false, error: "CONTEXT_STORE_UNAVAILABLE", message: "The context store is not available in this workspace." } as const;

function opened(handle: ContextStoreHandle): { store: NonNullable<ReturnType<ContextStoreHandle["store"]>>; indexer: ReturnType<ContextStoreHandle["indexer"]> } | undefined {
  const store = handle.store();
  if (!store || store.store.availability().state !== "available") return undefined;
  return { store, indexer: handle.indexer() };
}

/** `context_status`(§8.3) — 인자 없음. */
export async function contextStoreStatus(handle: ContextStoreHandle, settings: ConnectSettings | undefined, sessionId: string | undefined, state?: ContextToolRunState): Promise<Record<string, unknown>> {
  const availability = handle.availability();
  const base: Record<string, unknown> = {
    available: availability.state === "available",
    ...(availability.state === "unavailable" ? { reason: availability.reason, detail: availability.detailCode } : {}),
    search: limitsOf(settings),
  };
  const open = opened(handle);
  if (!open) return { ...base, ...(availability.state === "available" ? {} : { runtime: probeSqlite().state }) };
  const db = open.store.store.handle();
  const projectId = open.store.scope.projectId;
  const session = sessionId
    ? {
      artifacts: Number(db.prepare("SELECT COUNT(*) AS n FROM artifacts WHERE project_id = ? AND session_id = ?").get(projectId, sessionId)?.n ?? 0),
      storedBytes: Number(db.prepare("SELECT COALESCE(SUM(byte_length), 0) AS n FROM artifacts WHERE project_id = ? AND session_id = ? AND blob_sha256 IS NOT NULL").get(projectId, sessionId)?.n ?? 0),
      ...(() => {
        const row = db.prepare("SELECT COALESCE(SUM(raw_bytes), 0) AS raw, COALESCE(SUM(returned_bytes), 0) AS returned FROM metrics WHERE project_id = ? AND session_id = ? AND operation = 'tool-gate'").get(projectId, sessionId);
        return { rawBytes: Number(row?.raw ?? 0), returnedBytes: Number(row?.returned ?? 0) };
      })(),
    }
    : undefined;
  const counts = open.indexer?.counts(sessionId);
  const snapshot = open.store.store.statusSnapshot();
  return {
    ...base,
    schemaVersion: snapshot.schemaVersion,
    generation: snapshot.generation,
    ...(session ? { session } : {}),
    ...(counts ? { index: { ...counts, inProgress: open.indexer!.inProgress(5) } } : {}),
    ...(snapshot.lastErrorCode ? { lastError: snapshot.lastErrorCode } : {}),
    restore: state ? restoreLimits(settings, state) : { maxBytes: settings?.contextStore?.restore?.maxBytes ?? CONTEXT_STORE_RESTORE_MAX_BYTES.default },
  };
}

/**
 * §8.4 — 손잡이와 실행 문맥으로 도구 셋을 만든다. 등록 여부는 호출자가 정한다. `options.blocks` = 블록 모드(blocks=auto)인가 — 아니면 블록 쪽 필드 ·
 * 원천을 스키마에 싣지 않는다(Plan 172 독립 리뷰 F11, §11.4 프리픽스). 생략하면 블록 모드 스키마(시험 · 이전 호출 호환).
 */
export function createContextStoreTools(handle: ContextStoreHandle, state: ContextToolRunState, workspaceRoot: string, options: { blocks?: boolean } = {}): ToolImplementation[] {
  const specs = options.blocks === false ? withoutBlocks() : { search: SEARCH_SPEC, restore: RESTORE_SPEC };
  const search: ToolImplementation = {
    spec: specs.search,
    async execute(input: unknown, context: ToolExecutionContext) {
      const open = opened(handle);
      if (!open) return { ok: false, content: UNAVAILABLE };
      const record = input && typeof input === "object" && !Array.isArray(input) ? (input as Record<string, unknown>) : {};
      const visible = state.context.visibleToolNames;
      const startedAt = Date.now();
      const result = await searchContextStore(
        { queries: record.queries, sources: record.sources, topK: record.topK, maxTotalTokens: record.maxTotalTokens, filters: record.filters },
        {
          store: open.store.store,
          scope: open.store.scope,
          ...(open.indexer ? { indexer: open.indexer } : {}),
          workspaceRoot: context.workspaceRoot || workspaceRoot,
          ...(context.sessionId ? { sessionId: context.sessionId } : {}),
          limits: limitsOf(context.settings),
          ...(state.remainingBudget() !== undefined ? { remainingInputBudgetTokens: state.remainingBudget()! } : {}),
          restoreVisible: visible === undefined || visible.includes("context_restore"),
          ...(context.abortSignal ? { signal: context.abortSignal } : {}),
          // Plan 171: 저널이 켜져 있으면 `events` 원천을 쓸 수 있다.
          journalEnabled: handle.journalEnabled,
          // Plan 172: 블록 모드(blocks=auto)면 `blocks` 원천(활성 블록의 요약 · 사실)을 쓸 수 있다.
          blocksEnabled: context.settings?.contextWindow.compaction.blocks === "auto",
        },
      );
      if (result.ok) state.consume(result.returnedTokenEstimate);
      // Plan 173 §4.1: 검색 지표 — 질의 수 · 히트 수 · 반환 추정 토큰 · 지연(질의어 · 본문 없음).
      recordContextMetric(open.store.store, open.store.scope, {
        operation: "search", ...(context.sessionId ? { sessionId: context.sessionId } : {}), durationMs: Date.now() - startedAt, success: result.ok,
        ...(result.ok ? { estimatedInputTokens: result.returnedTokenEstimate } : {}),
        detail: result.ok
          ? { queries: Array.isArray(record.queries) ? record.queries.length : 1, hits: result.hits.length, returnedTokens: result.returnedTokenEstimate, truncated: result.truncated }
          : { error: result.error },
      });
      return { ok: result.ok, content: result };
    },
  };
  const restore: ToolImplementation = {
    spec: specs.restore,
    async execute(input: unknown, context: ToolExecutionContext) {
      const open = opened(handle);
      if (!open) return { ok: false, content: UNAVAILABLE };
      const limits = restoreLimits(context.settings, state);
      const startedAt = Date.now();
      const result = await restoreFromContextStore(input, {
        store: open.store.store,
        scope: open.store.scope,
        workspaceRoot: context.workspaceRoot || workspaceRoot,
        maxBytes: limits.maxBytes,
        profileCapBytes: limits.profileCapBytes,
        ...(state.remainingBudget() !== undefined ? { remainingInputBudgetTokens: state.remainingBudget()! } : {}),
        ...(state.context.findEnvelopeGeneration ? { findEnvelopeGeneration: state.context.findEnvelopeGeneration } : {}),
        ...(state.context.findBlockInView ? { knownBlockId: state.context.findBlockInView } : {}),
        ...(context.abortSignal ? { signal: context.abortSignal } : {}),
        // Plan 170 리뷰 결정: 복원도 검색과 같은 범위 — 현재 세션 · 브랜치 범위 밖은 `includeHistorical` 일 때만.
        ...(context.sessionId ? { sessionId: context.sessionId } : {}),
        scopeMode: "session",
      });
      if (result.ok) state.consume(result.returnedTokenEstimate);
      // Plan 173 §4.1: 복원 지표 — 반환 바이트 · 검증 결과 · 지연(원문 없음).
      recordContextMetric(open.store.store, open.store.scope, {
        operation: "restore", ...(context.sessionId ? { sessionId: context.sessionId } : {}), durationMs: Date.now() - startedAt, success: result.ok,
        ...(result.ok ? { returnedBytes: Buffer.byteLength(result.text, "utf8"), estimatedInputTokens: result.returnedTokenEstimate } : {}),
        detail: result.ok ? { verified: result.verified, redacted: result.redacted, hasMore: result.hasMore, stale: result.stale } : { error: result.error },
      });
      return { ok: result.ok, content: result };
    },
  };
  const status: ToolImplementation = {
    spec: STATUS_SPEC,
    async execute(_input: unknown, context: ToolExecutionContext) {
      return { ok: true, content: await contextStoreStatus(handle, context.settings, context.sessionId, state) };
    },
  };
  return [search, restore, status];
}

/**
 * 작업 뷰의 tool 메시지 envelope 에서 그 아티팩트의 `gate.original.generation`(또는 `gate.others[]`)을 찾는다(§8.2 — 격리 뒤 새 DB 에
 * 행이 없을 때 세대 판정용). 결과 내용은 비신뢰 데이터라 구조화 필드만 읽는다.
 */
export function envelopeGenerationOf(messages: ReadonlyArray<{ role: string; content: unknown }>, artifactId: string): number | undefined {
  for (let index = messages.length - 1; index >= 0; index -= 1) {
    const message = messages[index]!;
    if (message.role !== "tool" || typeof message.content !== "string" || !message.content.includes(artifactId)) continue;
    let parsed: unknown;
    try {
      parsed = JSON.parse(message.content);
    } catch {
      continue;
    }
    const gate = parsed && typeof parsed === "object" ? (parsed as { gate?: { original?: unknown; others?: unknown } }).gate : undefined;
    const candidates = [gate?.original, ...(Array.isArray(gate?.others) ? gate!.others : [])];
    for (const candidate of candidates) {
      if (!candidate || typeof candidate !== "object") continue;
      const entry = candidate as { artifactId?: unknown; generation?: unknown };
      if (entry.artifactId === artifactId && typeof entry.generation === "number") return entry.generation;
    }
  }
  return undefined;
}
