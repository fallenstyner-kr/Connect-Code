/**
 * Context store MCP sidecar (Plan 173 §2) — read-only search and restore of one workspace's context store for an **external** MCP client.
 *
 * ## What this is and is not
 *
 * - CONNECT Code's own hosts use the store in-process (Plan 166 D-01) and never launch this server: it is not in `BuiltinMcpCatalog`, the
 *   capability policy or the in-process resolver. Adding it to CONNECT Code's own MCP server list would show the same functions twice.
 * - An external client starts it with its own Node: `node <server.cjs> --workspace <root> [--store-dir <dir>] [--allow-index]`. The packaged
 *   `CONNECTCode.exe` cannot run it (the `RunAsNode` fuse is off). Without `node:sqlite` (Node < 22.13) `initialize` still succeeds and every
 *   tool answers `CONTEXT_STORE_UNAVAILABLE` with reason `module-missing` / detailCode `node-too-old`.
 * - Tools: `context_search`, `context_restore`, `context_status` (read-only), and `context_index` only when the trusted start argument
 *   `--allow-index` is given (it is never enabled by a request or by a workspace file). No execution, network fetch, compression or session
 *   writes are exposed.
 *
 * ## Boundaries
 *
 * - **Read-only connection.** Every request opens the existing database with `ContextStore.openReadOnly` (no creation, migration,
 *   quick_check, quarantine, checkpoint, open marker) and closes it when the request ends — no long-lived read snapshot holds the engine's WAL
 *   checkpoint back, and an engine-side quarantine is not blocked by an open handle.
 * - **Project scope (INV-07).** The scope is computed from `--workspace` only; every query binds that `project_id`. In a shared
 *   `--store-dir` database other projects' rows never appear. A `sessionId` argument selects data inside this project only.
 * - **Stored copies only.** Answers come from the same services as the engine tools (redacted stored copies; `restricted` sources are not
 *   searchable and restore to a placeholder).
 * - **Input validation** is done here and in the services (types, sizes, id shapes) — no schema library. JSON-RPC frames are limited to
 *   1 MiB (an oversized frame is skipped up to its newline), at most 4 requests run at once and 32 wait; beyond that the request is refused
 *   with a JSON-RPC error. Each request has a 30 s deadline **counted from arrival, waiting included** (answered `TIMEOUT`), and honours
 *   `notifications/cancelled` while it runs **and while it waits** — a cancelled request gets no response (MCP: SHOULD NOT respond).
 * - **stdout is protocol only.** Diagnostics go to stderr as fixed codes (no paths, queries, stacks or raw errors). stdin EOF ends the
 *   process; a closed stdout (EPIPE) ends it too.
 *
 * ## Log contract
 *
 * No execution log — this process does not open the host's log store. stderr receives one line per start (`context-store sidecar: ready …`
 * with protocol support and the index flag), one line per refused frame (`frame-too-large` · `busy`) and one line when stdout closes
 * (`stdout closed (<code>)`), codes only. Failures answer the request with an error result and keep the server running.
 */

import { ContextStore, type ProjectScope } from "../../engine/contextStore/ContextStore.js";
import { ContextStoreHandle } from "../../engine/contextStore/ContextStoreHost.js";
import { DEFAULT_SEARCH_LIMITS, searchContextStore } from "../../engine/contextStore/ContextSearch.js";
import { RESTORE_MAX_BYTES, RESTORE_PROFILE_CAP_BYTES, restoreFromContextStore } from "../../engine/contextStore/ContextRestore.js";
import { indexCountsOf } from "../../engine/contextStore/ContextIndexer.js";
import { indexWorkspaceFolder } from "../../engine/contextStore/FolderIndexer.js";
import { probeSqlite } from "../../engine/contextStore/SqliteDriver.js";
import type { StoreAvailability } from "../../engine/contextStore/types.js";
import { defaultContextStoreSettings } from "../../config/schema.js";

export const CONTEXT_STORE_SIDECAR_PROTOCOL_VERSIONS = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
export const CONTEXT_STORE_SIDECAR_LIMITS = Object.freeze({ maxFrameBytes: 1024 * 1024, maxConcurrent: 4, maxQueued: 32, requestTimeoutMs: 30_000 });
const SESSION_ID_PATTERN = /^[A-Za-z0-9_.:-]{1,128}$/;
/** 요청을 끊은 이유 — 클라이언트 취소(또는 stdin 종료)는 응답하지 않고, 기한 초과는 응답한다. */
const CLIENT_CANCELLED = Symbol("client-cancelled");
const DEADLINE_EXCEEDED = Symbol("deadline-exceeded");

const READ_ONLY_ANNOTATIONS = { readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: false };

/** Fixed tool descriptions (no project names, paths or versions). */
export const CONTEXT_STORE_SIDECAR_TOOLS = Object.freeze([
  {
    name: "context_search",
    description: "Search this workspace's CONNECT Code context store (stored tool outputs, files read, earlier conversation, session events, compression blocks). Returns snippets with source, line range and hash. Read-only.",
    inputSchema: {
      type: "object",
      required: ["queries"],
      properties: {
        queries: { type: "array", items: { type: "string" }, minItems: 1, maxItems: 10 },
        sources: { type: "array", items: { type: "string", enum: ["artifacts", "files", "messages", "events", "blocks"] } },
        topK: { type: "integer", minimum: 1, maximum: 20 },
        maxTotalTokens: { type: "integer", minimum: 1 },
        filters: { type: "object", properties: { contentType: { type: "string" }, toolName: { type: "string" }, sessionOnly: { type: "boolean" }, allowStale: { type: "boolean" }, includeHistorical: { type: "boolean" } } },
        sessionId: { type: "string", description: "A session of this workspace; default: the most recently updated one." },
      },
    },
    annotations: READ_ONLY_ANNOTATIONS,
  },
  {
    name: "context_restore",
    description: "Restore a stored original from this workspace's CONNECT Code context store by the id from a search hit: exactly one of artifactId (with lineStart/lineEnd or byteOffset), messageId, chunkId, blockId (with depth/expand), cursor. Read-only.",
    inputSchema: {
      type: "object",
      properties: {
        artifactId: { type: "string" }, lineStart: { type: "integer", minimum: 1 }, lineEnd: { type: "integer", minimum: 1 }, byteOffset: { type: "integer", minimum: 0 },
        maxBytes: { type: "integer", minimum: 1 }, messageId: { type: "string" }, chunkId: { type: "string" }, cursor: { type: "string" },
        blockId: { type: "string" }, depth: { type: "integer", minimum: 1, maximum: 3 }, expand: { type: "array", items: { type: "string" }, maxItems: 50 },
        includeHistorical: { type: "boolean" }, sessionId: { type: "string" },
      },
    },
    annotations: READ_ONLY_ANNOTATIONS,
  },
  {
    name: "context_status",
    description: "Show whether this workspace's CONNECT Code context store can be read, its schema and store generation, and how much is stored and indexed. Read-only.",
    inputSchema: { type: "object", properties: {} },
    annotations: READ_ONLY_ANNOTATIONS,
  },
]);

export const CONTEXT_STORE_SIDECAR_INDEX_TOOL = Object.freeze({
  name: "context_index",
  description: "Index a folder of this workspace into the CONNECT Code context store (workspace-relative path; sensitive files are skipped). Writes to the store; enabled only by the --allow-index start argument.",
  inputSchema: { type: "object", required: ["path"], properties: { path: { type: "string" } } },
  annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: true, openWorldHint: false },
});

export interface ContextStoreSidecarOptions {
  workspace: string;
  storeDir?: string;
  allowIndex: boolean;
}

/** Start arguments — `--workspace` is required; anything unknown is refused (no silent defaults). */
export function parseContextStoreSidecarArgs(argv: readonly string[]): ContextStoreSidecarOptions | { error: string } {
  let workspace: string | undefined;
  let storeDir: string | undefined;
  let allowIndex = false;
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i]!;
    if (arg === "--workspace" && typeof argv[i + 1] === "string") workspace = argv[++i];
    else if (arg === "--store-dir" && typeof argv[i + 1] === "string") storeDir = argv[++i];
    else if (arg === "--allow-index") allowIndex = true;
    else return { error: "unknown-argument" };
  }
  if (!workspace || !workspace.trim()) return { error: "workspace-required" };
  return { workspace, ...(storeDir && storeDir.trim() ? { storeDir } : {}), allowIndex };
}

type Emit = (message: Record<string, unknown>) => void;
type Log = (line: string) => void;

interface JsonRpcMessage {
  jsonrpc?: string;
  id?: string | number | null;
  method?: string;
  params?: Record<string, unknown>;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return !!value && typeof value === "object" && !Array.isArray(value);
}

function unavailableResult(availability: Extract<StoreAvailability, { state: "unavailable" }>): Record<string, unknown> {
  return { ok: false, error: "CONTEXT_STORE_UNAVAILABLE", reason: availability.reason, detailCode: availability.detailCode };
}

/**
 * One sidecar connection. `handleMessage` is the whole protocol; the stdio entry and the tests both drive it.
 */
export class ContextStoreSidecar {
  private running = 0;
  private readonly waiting: Array<() => void> = [];
  private readonly controllers = new Map<string | number, AbortController>();

  constructor(private readonly options: ContextStoreSidecarOptions, private readonly emit: Emit, private readonly log: Log = () => undefined) {}

  tools(): unknown[] {
    return this.options.allowIndex ? [...CONTEXT_STORE_SIDECAR_TOOLS, CONTEXT_STORE_SIDECAR_INDEX_TOOL] : [...CONTEXT_STORE_SIDECAR_TOOLS];
  }

  private reply(id: unknown, result: unknown): void {
    this.emit({ jsonrpc: "2.0", id, result });
  }

  private error(id: unknown, code: number, message: string): void {
    this.emit({ jsonrpc: "2.0", id, error: { code, message } });
  }

  private toolResult(id: unknown, payload: Record<string, unknown>): void {
    this.reply(id, { content: [{ type: "text", text: JSON.stringify(payload) }], isError: payload.ok === false });
  }

  /** A frame that is not JSON or too large — refused with a JSON-RPC error when an id can be read, otherwise dropped. */
  rejectFrame(code: "frame-too-large" | "parse-error"): void {
    this.log(`context-store sidecar: refused frame (${code})`);
    this.emit({ jsonrpc: "2.0", id: null, error: { code: code === "parse-error" ? -32700 : -32600, message: code } });
  }

  async handleMessage(message: JsonRpcMessage): Promise<void> {
    const { id, method } = message;
    if (method === "initialize") {
      const requested = isRecord(message.params) ? message.params.protocolVersion : undefined;
      const agreed = typeof requested === "string" && CONTEXT_STORE_SIDECAR_PROTOCOL_VERSIONS.includes(requested) ? requested : CONTEXT_STORE_SIDECAR_PROTOCOL_VERSIONS[0];
      return this.reply(id, { protocolVersion: agreed, capabilities: { tools: {} }, serverInfo: { name: "connect-context-store", version: "1.0.0" } });
    }
    if (method === "notifications/initialized" || method === "notifications/roots/list_changed") return;
    if (method === "notifications/cancelled") {
      const target = isRecord(message.params) ? message.params.requestId : undefined;
      if (typeof target === "string" || typeof target === "number") this.controllers.get(target)?.abort(CLIENT_CANCELLED);
      return;
    }
    if (method === "ping") return this.reply(id, {});
    if (method === "tools/list") return this.reply(id, { tools: this.tools() });
    if (method === "tools/call") {
      if (id === undefined || id === null) return;
      if (this.running >= CONTEXT_STORE_SIDECAR_LIMITS.maxConcurrent && this.waiting.length >= CONTEXT_STORE_SIDECAR_LIMITS.maxQueued) {
        this.log("context-store sidecar: refused request (busy)");
        return this.error(id, -32000, "busy: too many requests in flight");
      }
      // 컨트롤러와 30초 기한은 **자리를 기다리기 전에** 만든다 — 대기 중인 요청도 `notifications/cancelled` 로 취소되고, 기한은 대기 시간을
      // 포함한다(예전에는 acquire 뒤에 만들어 대기 중 취소가 닿지 않았고 대기에는 상한이 없었다).
      const controller = new AbortController();
      this.controllers.set(id, controller);
      const timer = setTimeout(() => controller.abort(DEADLINE_EXCEEDED), CONTEXT_STORE_SIDECAR_LIMITS.requestTimeoutMs);
      timer.unref?.();
      // 취소 통지를 받은(또는 종료로 끊은) 요청에는 응답하지 않는다 — MCP: "SHOULD NOT send a response for the cancelled request".
      // 기한 초과는 클라이언트가 취소한 것이 아니므로 응답한다(`TIMEOUT`).
      const answer = (payload: Record<string, unknown>): void => {
        if (controller.signal.aborted && controller.signal.reason !== DEADLINE_EXCEEDED) return;
        this.toolResult(id, payload);
      };
      const timedOut = { ok: false, error: "TIMEOUT", message: `the request exceeded the ${CONTEXT_STORE_SIDECAR_LIMITS.requestTimeoutMs / 1000} s deadline (waiting included)` };
      let acquired = false;
      try {
        acquired = await this.acquire(controller.signal);
        if (!acquired) return answer(timedOut);
        const params = isRecord(message.params) ? message.params : {};
        const name = params.name;
        const args = params.arguments === undefined ? {} : params.arguments;
        if (typeof name !== "string") return answer({ ok: false, error: "INVALID_INPUT", message: "a tool name is required" });
        if (!isRecord(args)) return answer({ ok: false, error: "INVALID_INPUT", message: "arguments must be an object" });
        const payload = await this.callTool(name, args, controller.signal);
        if (controller.signal.aborted && payload.ok !== false) return answer(timedOut);
        return answer(payload);
      } catch {
        return answer({ ok: false, error: "UNKNOWN", message: "the tool call failed" });
      } finally {
        clearTimeout(timer);
        if (this.controllers.get(id) === controller) this.controllers.delete(id);
        if (acquired) this.release();
      }
    }
    if (id !== undefined && id !== null) this.error(id, -32601, "method not found");
  }

  /** Wait until no request is running or waiting (at most `deadlineMs`). Cancels what is still running at the deadline. */
  async drained(deadlineMs: number): Promise<void> {
    const until = Date.now() + Math.max(0, deadlineMs);
    while ((this.running > 0 || this.waiting.length > 0) && Date.now() < until) await new Promise((resolve) => setTimeout(resolve, 20));
    for (const controller of this.controllers.values()) controller.abort(CLIENT_CANCELLED);
  }

  /** 실행 자리 하나. 기다리는 동안 `signal` 이 끊기면 대기열에서 빠지고 `false`(자리를 잡지 않았다 — release 하지 않는다). */
  private acquire(signal: AbortSignal): Promise<boolean> {
    if (signal.aborted) return Promise.resolve(false);
    if (this.running < CONTEXT_STORE_SIDECAR_LIMITS.maxConcurrent) {
      this.running += 1;
      return Promise.resolve(true);
    }
    return new Promise((resolve) => {
      const take = (): void => {
        signal.removeEventListener("abort", onAbort);
        this.running += 1;
        resolve(true);
      };
      const onAbort = (): void => {
        const at = this.waiting.indexOf(take);
        if (at >= 0) this.waiting.splice(at, 1);
        resolve(false);
      };
      this.waiting.push(take);
      signal.addEventListener("abort", onAbort, { once: true });
    });
  }

  private release(): void {
    this.running -= 1;
    const next = this.waiting.shift();
    if (next) next();
  }

  /** Open read-only for one request, run, close. */
  private withStore<T>(run: (opened: { store: ContextStore; scope: ProjectScope }) => Promise<T>): Promise<T | Record<string, unknown>> {
    const opened = ContextStore.openReadOnly({ workspaceRoot: this.options.workspace, ...(this.options.storeDir ? { directory: this.options.storeDir } : {}) });
    if (!opened.ok) return Promise.resolve(unavailableResult(opened.availability));
    return run(opened).finally(() => opened.store.closeNow());
  }

  /** `sessionId` argument (validated, must exist in this project) or the most recently updated session of this project. */
  private sessionFor(opened: { store: ContextStore; scope: ProjectScope }, requested: unknown): { sessionId?: string } | { error: Record<string, unknown> } {
    const db = opened.store.handle();
    if (requested !== undefined) {
      if (typeof requested !== "string" || !SESSION_ID_PATTERN.test(requested)) return { error: { ok: false, error: "INVALID_INPUT", message: "sessionId is not a session id" } };
      const row = db.prepare("SELECT 1 AS present FROM sessions WHERE project_id = ? AND session_id = ?").get(opened.scope.projectId, requested);
      if (!row) return { error: { ok: false, error: "INVALID_INPUT", message: "no such session in this workspace" } };
      return { sessionId: requested };
    }
    const latest = db.prepare("SELECT session_id FROM sessions WHERE project_id = ? ORDER BY updated_at DESC, session_id LIMIT 1").get(opened.scope.projectId);
    return typeof latest?.session_id === "string" ? { sessionId: latest.session_id } : {};
  }

  private async callTool(name: string, args: Record<string, unknown>, signal: AbortSignal): Promise<Record<string, unknown>> {
    if (name === "context_status") return this.status();
    if (name === "context_search") {
      return this.withStore(async (opened) => {
        const session = this.sessionFor(opened, args.sessionId);
        if ("error" in session) return session.error;
        const result = await searchContextStore(
          { queries: args.queries, sources: args.sources, topK: args.topK, maxTotalTokens: args.maxTotalTokens, filters: args.filters },
          {
            store: opened.store, scope: opened.scope, workspaceRoot: this.options.workspace, ...(session.sessionId ? { sessionId: session.sessionId } : {}),
            limits: DEFAULT_SEARCH_LIMITS, restoreVisible: true, signal, journalEnabled: true, blocksEnabled: true,
          },
        );
        return result as unknown as Record<string, unknown>;
      }) as Promise<Record<string, unknown>>;
    }
    if (name === "context_restore") {
      return this.withStore(async (opened) => {
        const session = this.sessionFor(opened, args.sessionId);
        if ("error" in session) return session.error;
        const { sessionId: _ignored, ...input } = args;
        void _ignored;
        const result = await restoreFromContextStore(input, {
          store: opened.store, scope: opened.scope, workspaceRoot: this.options.workspace, maxBytes: RESTORE_MAX_BYTES.default,
          profileCapBytes: RESTORE_PROFILE_CAP_BYTES["balanced-64k"]!, signal, ...(session.sessionId ? { sessionId: session.sessionId } : {}), scopeMode: "session",
        });
        return result as unknown as Record<string, unknown>;
      }) as Promise<Record<string, unknown>>;
    }
    if (name === "context_index" && this.options.allowIndex) return this.index(args, signal);
    return { ok: false, error: "UNKNOWN_TOOL", message: "unknown tool" };
  }

  private async status(): Promise<Record<string, unknown>> {
    const probe = probeSqlite();
    if (probe.state !== "available") return { ...unavailableResult(probe), available: false };
    const result = await this.withStore(async (opened) => {
      const db = opened.store.handle();
      const projectId = opened.scope.projectId;
      const count = (sql: string): number => Number(db.prepare(sql).get(projectId)?.n ?? 0);
      const snapshot = opened.store.statusSnapshot();
      return {
        ok: true,
        available: true,
        readOnly: true,
        schemaVersion: snapshot.schemaVersion,
        generation: snapshot.generation,
        location: snapshot.location,
        ...(opened.scope.movedFromOtherRoot ? { detailCode: "moved-from-other-root" } : {}),
        sessions: count("SELECT COUNT(*) AS n FROM sessions WHERE project_id = ?"),
        messages: count("SELECT COUNT(*) AS n FROM messages WHERE project_id = ?"),
        artifacts: count("SELECT COUNT(*) AS n FROM artifacts WHERE project_id = ?"),
        events: count("SELECT COUNT(*) AS n FROM session_events WHERE project_id = ?"),
        activeBlocks: count("SELECT COUNT(*) AS n FROM compression_blocks WHERE project_id = ? AND status = 'active'"),
        index: indexCountsOf(db, projectId, undefined),
        indexTool: this.options.allowIndex,
      };
    });
    return result as Record<string, unknown>;
  }

  /** `context_index` — a separate, limited writer (the folder index service with its path and sensitivity rules). */
  private async index(args: Record<string, unknown>, signal: AbortSignal): Promise<Record<string, unknown>> {
    if (typeof args.path !== "string" || args.path.length > 1024) return { ok: false, error: "INVALID_INPUT", message: "path must be a workspace-relative string" };
    const settings = { ...defaultContextStoreSettings(), enabled: true, ...(this.options.storeDir ? { directory: this.options.storeDir } : {}) };
    const handle = new ContextStoreHandle({ settings, workspaceRoot: this.options.workspace, workspaceExplicit: true, host: "cli" });
    try {
      const result = await indexWorkspaceFolder(handle, this.options.workspace, args.path, { signal });
      if (!result.ok) return { ok: false, error: "INDEX_REFUSED", code: result.code };
      await handle.indexer()?.drain(20_000, signal).catch(() => undefined);
      return { ok: true, indexed: result.indexed, unchanged: result.unchanged, total: result.total, skipped: result.skipped, cancelled: result.cancelled };
    } finally {
      handle.store()?.store.release();
    }
  }
}

/**
 * Newline-delimited JSON-RPC framing with a size limit. A complete line over the limit is refused; a partial frame that grows past the limit
 * without a newline is dropped **and the reader keeps discarding until the next newline** — otherwise the rest of that oversized frame would
 * be read as the head of the next frame (the old reader cleared the buffer and parsed the tail as a new message).
 */
export class ContextStoreFrameReader {
  private buffer = "";
  private discarding = false;

  constructor(private readonly maxFrameBytes: number = CONTEXT_STORE_SIDECAR_LIMITS.maxFrameBytes) {}

  /** Feed a chunk; returns, in order, the complete frames and one `oversized` marker per refused frame. */
  push(chunk: string): Array<{ frame: string } | { oversized: true }> {
    const out: Array<{ frame: string } | { oversized: true }> = [];
    let rest = chunk;
    if (this.discarding) {
      const end = rest.indexOf("\n");
      if (end < 0) return out;
      rest = rest.slice(end + 1);
      this.discarding = false;
    }
    this.buffer += rest;
    for (let at = this.buffer.indexOf("\n"); at >= 0; at = this.buffer.indexOf("\n")) {
      const line = this.buffer.slice(0, at).replace(/\r$/, "");
      this.buffer = this.buffer.slice(at + 1);
      if (Buffer.byteLength(line, "utf8") > this.maxFrameBytes) out.push({ oversized: true });
      else out.push({ frame: line });
    }
    // A frame without a newline that already exceeds the limit: drop what we have and skip the remainder up to its newline.
    if (Buffer.byteLength(this.buffer, "utf8") > this.maxFrameBytes) {
      this.buffer = "";
      this.discarding = true;
      out.push({ oversized: true });
    }
    return out;
  }
}

/** A stream error as a fixed code only (`EPIPE` …) — never the message, stack or a path. */
export function streamErrorCode(error: unknown): string {
  const code = (error as { code?: unknown } | undefined)?.code;
  return typeof code === "string" && /^E[A-Z0-9_]{1,31}$/.test(code) ? code : "UNKNOWN";
}

/**
 * stdio entry — only when this module is the process entry (importing it must not attach a reader to the host's stdin).
 */
export function startContextStoreSidecarStdio(argv: readonly string[] = process.argv.slice(2)): void {
  const parsed = parseContextStoreSidecarArgs(argv);
  if ("error" in parsed) {
    process.stderr.write(`context-store sidecar: cannot start (${parsed.error}); usage: node server.cjs --workspace <root> [--store-dir <dir>] [--allow-index]\n`);
    process.exitCode = 2;
    return;
  }
  // stdout 이 닫히면(클라이언트가 파이프를 닫고 나감 — EPIPE) 처리기 없는 'error' 가 stack 을 stderr 에 찍고 프로세스를 죽인다. 코드만 남기고
  // 더 쓰지 않은 채 끝낸다(stack · 경로를 싣지 않는다).
  let stdoutClosed = false;
  process.stdout.on("error", (error: unknown) => {
    if (stdoutClosed) return;
    stdoutClosed = true;
    process.stderr.write(`context-store sidecar: stdout closed (${streamErrorCode(error)})\n`);
    process.exit(0);
  });
  const sidecar = new ContextStoreSidecar(parsed, (message) => {
    if (!stdoutClosed) process.stdout.write(`${JSON.stringify(message)}\n`);
  }, (line) => process.stderr.write(`${line}\n`));
  process.stderr.write(`context-store sidecar: ready (protocols ${CONTEXT_STORE_SIDECAR_PROTOCOL_VERSIONS.length}, index tool ${parsed.allowIndex ? "on" : "off"}, sqlite ${probeSqlite().state})\n`);
  const reader = new ContextStoreFrameReader();
  const onFrame = (line: string): void => {
    if (!line.trim()) return;
    let message: unknown;
    try {
      message = JSON.parse(line);
    } catch {
      return sidecar.rejectFrame("parse-error");
    }
    for (const item of Array.isArray(message) ? message : [message]) {
      // handleMessage 는 도구 실패를 결과로 답하고 던지지 않는다. 그래도 거절되면(쓰기 실패 등) 코드만 남기고 서버는 계속 돈다.
      if (isRecord(item)) void sidecar.handleMessage(item as JsonRpcMessage).catch(() => process.stderr.write("context-store sidecar: request failed (internal)\n"));
    }
  };
  process.stdin.setEncoding("utf8");
  process.stdin.on("data", (chunk: string) => {
    for (const item of reader.push(chunk)) {
      if ("oversized" in item) sidecar.rejectFrame("frame-too-large");
      else onFrame(item.frame);
    }
  });
  // stdin EOF (the client closed the pipe or exited): requests in flight finish (bounded), then the process ends. Each request closed its own
  // read-only connection, so no database handle stays open.
  process.stdin.on("end", () => {
    void sidecar.drained(5_000).then(() => process.exit(0), () => process.exit(0));
  });
}

if ((require as unknown as { main?: unknown }).main === module) startContextStoreSidecarStdio();
