import type { McpServerConfig, ConnectSettings } from "../../config/schema.js";
import type { ToolImplementation, ToolPermissionRequirement, ToolSpec } from "../tools/specs.js";
import { McpLifecycle } from "./McpLifecycle.js";
import { getBuiltinMcpDefinition, isBuiltinMcpServer } from "./BuiltinMcpCatalog.js";
import { classifyMcpCall, McpPolicyError, pinnedToolNames } from "./McpCapabilityPolicy.js";
import { collectOutboundText, guardCrossZoneCall } from "./McpZoneGate.js";
import { githubBlockedMessage, textReachesGithub } from "../net/GithubAccess.js";
import { McpResultError, validateMcpResult } from "./McpResultValidator.js";
import { isSupersededByNativeForSettings } from "../tools/NativeToolProvider.js";
// GUI_Plan 46 S7 — 이 파일은 MCP 서버 기동과 개별 호출을 로그에 남긴다(서버·도구·소요·결과만,
// 인자와 결과 본문 제외). 계약은 ExecutionTrace.ts 헤더 참조.
import { traceStep } from "../runtime/ExecutionTrace.js";

const DEFAULT_MCP_MAX_RESULT_BYTES = 262144;
const MCP_LIFECYCLE_IDLE_MS = 30000;

/** Per-item bounds for managed servers; the total comes from the user's setting. */
const DEFAULT_BRIDGE_LIMITS = { maxTotalBytes: DEFAULT_MCP_MAX_RESULT_BYTES, maxItemBytes: 131_072, maxBinaryBytes: 4 * 1024 * 1024, maxItems: 64 };

/**
 * User-facing text for a policy refusal. Separated from `McpPolicyError.message`
 * on purpose: that message is written to logs and deliberately carries no
 * argument values, while this one has to tell the model what to do instead.
 */
function policyMessage(code: string, toolName: string): string {
  if (code === "MCP_OPERATION_DENIED") {
    return `'${toolName}' is blocked by the built-in server profile. Use the native equivalent (file changes go through the diff/checkpoint flow) or ask the user to perform it directly.`;
  }
  return `'${toolName}' is not part of this server's reviewed tool inventory, so it cannot be called. This usually means the app and the server are out of step.`;
}

interface CachedLifecycle {
  lifecycle: McpLifecycle;
  idleTimer: ReturnType<typeof setTimeout> | undefined;
  ready: boolean;
  // A-C03: single-flight — the in-progress start() Promise. Concurrent callers await this instead
  // of spawning a second lifecycle that would overwrite (and leak) the first.
  startPromise?: Promise<McpLifecycle>;
  // Plan 117 F-05: number of in-flight requests (start/initialize/tools-list/tool-call) against this
  // lifecycle. The idle-eviction timer must only run when this is 0 — otherwise a single tool call
  // (or initialization) that legitimately runs longer than MCP_LIFECYCLE_IDLE_MS gets its process
  // killed mid-call. `retainLifecycle`/`releaseLifecycle` keep this accurate.
  activeRequests: number;
}

// Module-scope cache shared across createRuntimeEnvironment() invocations.
// This lifts the cache above the per-run closure so multiple conversations
// or sessions reuse the same MCP processes until they go idle.
const moduleCache = new Map<string, CachedLifecycle>();
let cleanupRegistered = false;

/** Composite cache key (M-01): a bare server.id is not unique across workspaces or config changes,
 * so two different workspaces (or the same id reconfigured to a different command/url) could
 * otherwise reuse the wrong, already-running MCP process. Include everything that defines it. */
function lifecycleCacheKey(workspaceRoot: string, server: McpServerConfig): string {
  return [
    workspaceRoot,
    server.id,
    server.transport,
    server.command ?? server.url ?? "",
    (server.args ?? []).join(" "),
  ].join(" ");
}

/** Plan 82 §4: the bundled filesystem MCP server needs an allowed-directory argument, which is
 * workspace-specific and can't be hardcoded into the static default. Append workspaceRoot for the
 * default filesystem server only, and only when the user hasn't already customized args with a path
 * of their own — this keeps the server scoped to the workspace (never an arbitrary path) without
 * overriding an explicit user customization. */
export function resolveServerArgs(server: McpServerConfig, workspaceRoot: string): string[] {
  const args = server.args ?? [];
  // The default filesystem args are exactly ["-y", "@modelcontextprotocol/server-filesystem"] (length
  // 2, no path yet). Anything longer means a path was already appended — either by us on a prior call
  // (idempotent: don't append twice) or by the user customizing args with their own allowed directory
  // (don't override it). Checking length rather than "does workspaceRoot appear in args" is what makes
  // the user-customization case work: a custom path is a DIFFERENT string than workspaceRoot.
  if (server.id === "filesystem" && server.command === "npx" && args.length <= 2) {
    return [...args, workspaceRoot];
  }
  return args;
}

function evictLifecycleGlobal(cacheKey: string): void {
  const entry = moduleCache.get(cacheKey);
  if (!entry) return;
  moduleCache.delete(cacheKey);
  if (entry.idleTimer) clearTimeout(entry.idleTimer);
  entry.lifecycle.stop().catch(() => undefined);
}

/** Plan 117 F-05: mark a request as in-flight — clears the idle timer so a long call is not evicted. */
function retainLifecycle(cacheKey: string): void {
  const entry = moduleCache.get(cacheKey);
  if (!entry) return;
  entry.activeRequests += 1;
  if (entry.idleTimer) { clearTimeout(entry.idleTimer); entry.idleTimer = undefined; }
}

/** Plan 117 F-05: mark a request complete — restart the idle timer only once NO requests are active,
 * so the process is evicted after it has actually been idle for MCP_LIFECYCLE_IDLE_MS (not mid-call). */
function releaseLifecycle(cacheKey: string): void {
  const entry = moduleCache.get(cacheKey);
  if (!entry) return;
  entry.activeRequests = Math.max(0, entry.activeRequests - 1);
  if (entry.activeRequests === 0 && !entry.idleTimer) {
    entry.idleTimer = setTimeout(() => evictLifecycleGlobal(cacheKey), MCP_LIFECYCLE_IDLE_MS);
    (entry.idleTimer as unknown as { unref?: () => void }).unref?.();
  }
}

function ensureCleanupHooks(): void {
  if (cleanupRegistered) return;
  cleanupRegistered = true;
  const cleanup = () => { for (const id of [...moduleCache.keys()]) evictLifecycleGlobal(id); };
  process.once("beforeExit", cleanup);
  process.once("SIGINT", cleanup);
  process.once("SIGTERM", cleanup);
}

/**
 * 이 서버가 기계 밖으로 나가는가.
 *
 * 카탈로그 서버는 구역이 선언돼 있어 그것을 믿는다. 사용자가 등록한 서버는 선언이 없으므로
 * 전송 방식으로만 안다 — `http` 는 정의상 원격이고, `stdio` 는 알 수 없다. 알 수 없는 것을
 * "닿는다" 로 치면 로컬 서버 호출이 GitHub 주소 한 줄에 막히고, "안 닿는다" 로 치면 문이
 * 하나 남는다. 교차구역 게이트가 이미 같은 갈림길에서 후자를 골랐으므로 같은 선을 긋는다.
 */
function serverReachesInternet(server: McpServerConfig): boolean {
  /*
   * `isBuiltinMcpServer` 를 쓰지 않는다 — 실측으로 걸렀다.
   *
   * 그 함수는 `managed` 와 `catalogId` 를 요구하는데, 기본 설정의 `playwright` 행에는 둘 다
   * 없다. 붙여 주는 것은 `Settings.load` 의 `migrateLegacyMcpDefaults` 이고, CLI 는 그
   * 경로를 지나지 않는다. 그래서 그 조건에 매달면 **게이트가 필요한 바로 그 호스트에서
   * 꺼진다** — 처음 이렇게 썼다가 프로브가 잡아 줬다.
   *
   * 카탈로그는 id 로 찾을 수 있으므로 id 로 찾는다. 이름이 같은 사용자 서버까지 인터넷으로
   * 보게 되지만, 그 오판의 방향은 "막는 쪽" 이고 빠져나갈 길은 설정 하나다.
   */
  const definition = getBuiltinMcpDefinition(server.catalogId ?? server.id);
  if (definition) {
    return definition.executionZone === "internet-isolated" || definition.policy?.network === "remote";
  }
  // 선언이 없는 서버는 전송 방식으로만 안다. `http` 는 정의상 원격이고 `stdio` 는 알 수 없다.
  return server.transport === "http";
}

export function createMcpBridgeTools(settings: ConnectSettings, workspaceRoot = process.cwd()): ToolImplementation[] {
  if (!settings.integrations.mcp.enabled) return [];
  const maxResultBytes = Math.max(1024, settings.integrations.mcp.maxResultBytes ?? DEFAULT_MCP_MAX_RESULT_BYTES);
  ensureCleanupHooks();

  async function getLifecycle(server: ConnectSettings["integrations"]["mcp"]["servers"][number]): Promise<McpLifecycle> {
    const key = lifecycleCacheKey(workspaceRoot, server);
    const cached = moduleCache.get(key);
    if (cached) {
      // Plan 117 F-05: the idle timer is now owned by retain/release around the actual request, not
      // rescheduled here on a fixed delay. Just clear any pending idle timer — a request is imminent.
      if (cached.idleTimer) { clearTimeout(cached.idleTimer); cached.idleTimer = undefined; }
      if (cached.ready) return cached.lifecycle;
      // A-C03: a start is already in flight — await it instead of spawning a duplicate process.
      if (cached.startPromise) return cached.startPromise;
      // Previous start failed and left no in-flight promise — evict and fall through to restart.
      evictLifecycleGlobal(key);
    }
    const lifecycle = new McpLifecycle({ ...settings, integrations: { ...settings.integrations, mcp: { enabled: true, servers: [server] } } }, undefined, workspaceRoot);
    // A-C03: register the entry WITH its start promise synchronously (before the first await) so a
    // concurrent caller observes the in-flight start and joins it rather than creating a second one.
    // No idle timer while starting (F-05): initialization can legitimately exceed MCP_LIFECYCLE_IDLE_MS,
    // and there is nothing to evict until it is ready and idle. release() will arm the timer later.
    const startPromise = (async () => {
      const states = await lifecycle.start();
      const state = states[0];
      if (!state || state.status !== "ready") {
        evictLifecycleGlobal(key);
        throw new Error(state?.message ?? "MCP server is not ready.");
      }
      const entry = moduleCache.get(key);
      if (entry) { entry.ready = true; entry.startPromise = undefined; }
      return lifecycle;
    })();
    moduleCache.set(key, { lifecycle, idleTimer: undefined, ready: false, startPromise, activeRequests: 0 });
    return startPromise;
  }

  const enabledServers = settings.integrations.mcp.servers
    .filter((server) => server.enabled)
    // GUI_Plan 43 §1.7, MCP-side choke point. With `tools.preferNative` on (the
    // default), a MANAGED catalog server whose domain the built-in tools already
    // cover publishes no bridge tool: otherwise the model sees the same capability
    // twice, under two names, with two different permission tiers, and picks
    // whichever the prompt happens to favour. The decision itself lives in
    // NativeToolProvider so this and the native factories cannot disagree —
    // notably, custom (user-configured) servers are never suppressed here.
    .filter((server) => !isSupersededByNativeForSettings(server, settings))
    .map((server) => ({ ...server, args: resolveServerArgs(server, workspaceRoot) }));
  // L-01: two server IDs that normalize to the same bridge tool name (e.g. "foo-bar" and "foo_bar"
  // both → mcp_foo_bar_call) collide after tool-name normalization — at registry registration or by
  // silently shadowing each other. Detect up front and fail with a server-identifying diagnostic.
  const byToolName = new Map<string, string[]>();
  for (const server of enabledServers) {
    const name = mcpToolName(server.id);
    byToolName.set(name, [...(byToolName.get(name) ?? []), server.id]);
  }
  const collisions = [...byToolName.entries()].filter(([, ids]) => ids.length > 1);
  if (collisions.length > 0) {
    const detail = collisions.map(([name, ids]) => `${name} <- ${ids.join(", ")}`).join("; ");
    throw new Error(`MCP server IDs collide after tool-name normalization: ${detail}. Rename the conflicting server IDs so each maps to a unique tool name.`);
  }
  return enabledServers.map((server) => {
    /*
     * Name the tools this bridge accepts (98회차 F98-3).
     *
     * The schema used to say `tool: { type: "string" }` and the description named
     * only the server. The model therefore had to invent a name out of an
     * unbounded space — while `classifyMcpCall`, a few lines below, refuses
     * anything outside a list the host already holds. Measured (1.6.13, the real
     * ComfyUI backend): asked for `comfy_status` **by name**, the model called
     * `get_status`, was refused as unclassified, called `get_models`, was refused
     * again, and the run ended in RUN_TOOL_ERROR having never reached the server.
     *
     * Only a catalog server has a pinned inventory. A custom server keeps the bare
     * string, because the host genuinely does not know its tools — inventing an
     * enum there would refuse calls that are supposed to work.
     */
    const allowedTools = isBuiltinMcpServer(server) ? pinnedToolNames(server.catalogId ?? server.id) : [];
    const spec: ToolSpec = {
      name: mcpToolName(server.id),
      description: allowedTools.length > 0
        ? `Bridge calls to MCP server ${server.label}. Set "tool" to one of: ${allowedTools.join(", ")}.`
        : `Bridge calls to MCP server ${server.label}.`,
      inputSchema: {
        type: "object",
        required: ["tool", "input"],
        properties: {
          tool: allowedTools.length > 0 ? { type: "string", enum: [...allowedTools] } : { type: "string" },
          input: { type: "object" },
        },
      },
      permission: permissionForServer(server),
      hostSupport: { vsix: true, cli: true },
    };
    return {
      spec,
      async execute(input, context) {
        const request = parseBridgeInput(input);

        // GUI_Plan 38 MCP-G06/G07, 39 P1-04: a managed server's tools are pinned
        // and classified, so an unlisted or denied tool never reaches the
        // process. This applies to managed servers only — a user-defined server
        // has no pinned inventory, and failing those closed would break every
        // custom MCP configuration for a guarantee the app cannot make about
        // them anyway (§11.2 starts custom servers at "ask" instead).
        if (isBuiltinMcpServer(server)) {
          try {
            classifyMcpCall(server.catalogId ?? server.id, request.tool, request.input);
          } catch (error) {
            if (error instanceof McpPolicyError) {
              return { ok: false, content: { server: server.id, tool: request.tool, code: error.code, message: policyMessage(error.code, request.tool) } };
            }
            throw error;
          }

          /*
           * The cross-zone gate (GUI_Plan 42 §7, wired by 45 S4).
           *
           * After classification, not before: an unlisted tool should be refused
           * as unclassified rather than as a zone violation, because those are
           * different problems with different fixes.
           *
           * Only reachable for a catalog entry, which is the point — a custom
           * server has no declared zone, and inventing one for it would put a
           * guarantee on something the app knows nothing about.
           */
          const definition = getBuiltinMcpDefinition(server.catalogId ?? server.id);
          const refusal = definition ? guardCrossZoneCall(definition, request.input) : undefined;
          if (refusal) {
            // Categories only. The values that triggered this are exactly what
            // must not be written down.
            traceStep(context, server.id, request.tool, { category: "mcp", status: "failed", detail: `cross-zone: ${refusal.reason}` });
            return { ok: false, content: { server: server.id, tool: request.tool, code: refusal.code, message: refusal.message } };
          }
        }

        /*
         * GitHub 게이트 — 세 번째 문 (105회차 후속).
         *
         * `web_fetch` 와 `bash` 만 막고 있었는데 `playwright` MCP 가 열려 있었다
         * (`network: "remote"` · `allowExternalUrls: true`). 설정을 꺼 둔 사용자는
         * "GitHub 를 껐다" 고 믿는 채로 브라우저로 그대로 나갈 수 있었다.
         *
         * **인터넷에 닿는 서버에만** 건다. 로컬 구역 서버(파일시스템 등)에게 GitHub 주소는
         * 그저 글자다 — 거기까지 막으면 주소가 본문에 든 파일을 못 쓰게 되고, 그것은 이
         * 설정이 약속한 것이 아니다.
         *
         * 한계를 적어 둔다: 사용자가 직접 등록한 stdio 서버는 구역 선언이 없어 판정할 수
         * 없다. 위의 교차구역 게이트가 같은 이유로 같은 선을 긋는다(§11.2).
         */
        if (!settings.integrations.github.enabled && serverReachesInternet(server)) {
          if (textReachesGithub(collectOutboundText(request.input))) {
            traceStep(context, server.id, request.tool, { category: "mcp", status: "failed", detail: "github access off" });
            return { ok: false, content: { server: server.id, tool: request.tool, error: githubBlockedMessage(`this ${server.label} call`) } };
          }
        }

        const key = lifecycleCacheKey(workspaceRoot, server);
        /*
         * MCP 계측 (GUI_Plan 46 S7, G2 잔여).
         *
         * `McpLifecycle`은 서버 상태를 메모리에만 들고 있어, 서버가 왜 안 떴는지·어느 호출이
         * 오래 걸렸는지가 파일에 남지 않았다. 여기서 남긴다 — 서버 id, 도구 이름, 소요, 결과만.
         * **인자와 결과 본문은 싣지 않는다**: `McpPolicyError`가 메시지에 인자를 담지 않는 것과
         * 같은 규율이고(§16.2), MCP 인자에는 파일 내용과 자격증명이 실린다.
         */
        const startedAt = Date.now();
        let lifecycle: McpLifecycle;
        try {
          lifecycle = await getLifecycle(server);
          traceStep(context, server.id, "startup", { category: "mcp", status: "ready", durationMs: Date.now() - startedAt });
        } catch (error) {
          // 서버가 뜨지 않은 이유는 preflight 상태 문자열에 들어 있다 — 그것이 남지 않으면
          // "MCP가 안 된다"는 보고에서 사이드카 부재와 신뢰되지 않은 워크스페이스를 구분할 수 없다.
          traceStep(context, server.id, "startup", {
            category: "mcp",
            status: "failed",
            detail: error instanceof Error ? error.message : String(error),
            durationMs: Date.now() - startedAt,
          });
          return { ok: false, content: { server: server.id, message: error instanceof Error ? error.message : String(error) } };
        }
        // Plan 117 F-05: hold the lifecycle across the whole call so the idle-eviction timer cannot
        // fire mid tool-call. Retained only after start resolved (the entry now exists and is ready);
        // no idle timer runs during start, so a slow init is never evicted either. Released in finally.
        retainLifecycle(key);
        try {
          // The signal reaches the protocol session, which sends
          // `notifications/cancelled` and stops waiting. Before this the run
          // could be aborted while the MCP server kept working on the call.
          const calledAt = Date.now();
          let result: unknown;
          try {
            result = await lifecycle.call(server.id, request.tool, request.input, context?.abortSignal);
            traceStep(context, server.id, request.tool, { category: "mcp", status: "ok", durationMs: Date.now() - calledAt });
          } catch (error) {
            traceStep(context, server.id, request.tool, {
              category: "mcp",
              status: "error",
              // 메시지만. MCP 오류 메시지는 서버가 만든 문장이고 인자를 담지 않는다.
              detail: error instanceof Error ? error.message : String(error),
              durationMs: Date.now() - calledAt,
            });
            throw error;
          }

          // §7.4: type and bound the result structurally before it is serialized
          // for the model. The byte check below still runs — it enforces the
          // user's own `maxResultBytes` setting — but it cannot tell a 200 KB
          // text answer from a 200 KB base64 blob of an unsupported type.
          if (isBuiltinMcpServer(server)) {
            try {
              validateMcpResult(result, { ...DEFAULT_BRIDGE_LIMITS, maxTotalBytes: maxResultBytes });
            } catch (error) {
              if (error instanceof McpResultError) {
                // Plan 169 §5.4: 게이트가 켜져 있으면 **크기 계열** 거절은 결과를 버리지 않고 원본으로 흘린다(형식 위반은 지금처럼 거절).
                if (context?.artifactSink && MCP_SIZE_REJECTIONS.has(error.code)) {
                  return await truncatedStoredResult(context.artifactSink, server.id, request.tool, result);
                }
                return { ok: false, content: { server: server.id, tool: request.tool, code: error.code, message: "The MCP server returned a result this client refuses to accept." } };
              }
              throw error;
            }
          }

          const serialized = JSON.stringify(result);
          if (serialized.length > maxResultBytes && context?.artifactSink) {
            return await truncatedStoredResult(context.artifactSink, server.id, request.tool, result, serialized);
          }
          if (serialized.length > maxResultBytes) {
            return {
              ok: false,
              content: {
                server: server.id,
                tool: request.tool,
                message: `MCP result of ${serialized.length} bytes exceeded the configured limit of ${maxResultBytes} bytes. Increase integrations.mcp.maxResultBytes if this is expected.`,
              },
            };
          }
          // Plan 92 (F-3): MCP reports tool-execution failure IN-BAND (CallToolResult.isError) —
          // the transport call succeeded, so this used to return ok:true and bypass every runtime
          // failure detector. Observed: a model repeated an identical failing browser call
          // (isError:true "Chromium not found") with nothing catching it until the generic
          // 4th-identical-call loop guard. Surface it as a real tool failure so failure budgets and
          // recovery hints apply. The lifecycle stays cached: the server itself is healthy.
          const inBandError = extractMcpToolError(result);
          if (inBandError !== undefined) {
            return { ok: false, content: { server: server.id, tool: request.tool, message: inBandError, result } };
          }
          return { ok: true, content: { server: server.id, result } };
        } catch (error) {
          // Evict the cached lifecycle on call failure so the next invocation gets a fresh start.
          evictLifecycleGlobal(key);
          return {
            ok: false,
            content: { server: server.id, tool: request.tool, message: error instanceof Error ? error.message : String(error) },
          };
        } finally {
          // No-op if the entry was already evicted on a call failure above.
          releaseLifecycle(key);
        }
      },
    };
  });
}

/** 크기 계열 거절(Plan 169 §5.4) — 게이트가 켜져 있으면 결과를 원본으로 보관하고 머리만 준다. 형식 위반(`MALFORMED` ·
 * `CONTENT_TYPE_UNSUPPORTED`)은 들어 있지 않다 — 그것은 지금처럼 거절한다. */
export const MCP_SIZE_REJECTIONS: ReadonlySet<string> = new Set([
  "MCP_RESULT_TOO_LARGE", "MCP_RESULT_ITEM_TOO_LARGE", "MCP_RESULT_TOO_MANY_ITEMS", "MCP_RESULT_BINARY_TOO_LARGE",
]);
/** 모델에 주는 머리(글자). 게이트가 프로파일 예산으로 다시 줄인다. */
const MCP_TRUNCATED_HEAD_CHARS = 4_000;

/**
 * 크기 상한을 넘은 MCP 결과(Plan 169 §5.4, 게이트 켜짐 때만) — 직렬화 원본을 sink 로 흘리고(최대 `maxRawArtifactMiB`), 모델에는
 * `ok:false, code:'MCP_RESULT_TRUNCATED_STORED'` 와 머리 · 크기를 준다. base64 이진 항목은 머리 대신 종류 · 크기만.
 */
export async function truncatedStoredResult(
  sink: import("../tools/output/ArtifactSink.js").ArtifactSink,
  serverId: string,
  tool: string,
  result: unknown,
  serialized: string = JSON.stringify(result) ?? "",
): Promise<{ ok: false; content: Record<string, unknown> }> {
  const writer = sink.open("result", { mime: "application/json", locator: `${serverId}/${tool}` });
  await writer.write(new TextEncoder().encode(serialized));
  await writer.close();
  return {
    ok: false,
    content: {
      server: serverId,
      tool,
      code: "MCP_RESULT_TRUNCATED_STORED",
      bytes: new TextEncoder().encode(serialized).length,
      head: mcpResultHead(result, serialized),
      message: "The MCP result exceeded the size limit; its beginning is shown and the full result was handed to the tool output gate.",
    },
  };
}

/** 텍스트 항목은 앞부분, 이진(base64) 항목은 `[type mime, N chars base64]` 만. CallToolResult 모양이 아니면 직렬화본의 앞부분. */
function mcpResultHead(result: unknown, serialized: string): string {
  const items = result && typeof result === "object" ? (result as { content?: unknown }).content : undefined;
  if (!Array.isArray(items)) return serialized.slice(0, MCP_TRUNCATED_HEAD_CHARS);
  const parts: string[] = [];
  for (const item of items) {
    if (!item || typeof item !== "object") continue;
    const entry = item as { type?: unknown; text?: unknown; data?: unknown; mimeType?: unknown };
    if (entry.type === "text" && typeof entry.text === "string") parts.push(entry.text);
    else if (typeof entry.data === "string") parts.push(`[${String(entry.type)} ${typeof entry.mimeType === "string" ? entry.mimeType : "unknown"}, ${entry.data.length} chars base64]`);
    else parts.push(`[${String(entry.type)}]`);
    if (parts.join("\n").length >= MCP_TRUNCATED_HEAD_CHARS) break;
  }
  return parts.join("\n").slice(0, MCP_TRUNCATED_HEAD_CHARS);
}

/** Plan 92 (F-3): an MCP CallToolResult with isError:true → its error text (joined text content),
 * else undefined. Exported for tests. */
export function extractMcpToolError(result: unknown): string | undefined {
  if (!result || typeof result !== "object") return undefined;
  const record = result as { isError?: unknown; content?: unknown };
  if (record.isError !== true) return undefined;
  const texts = Array.isArray(record.content)
    ? record.content
        .filter((item): item is { type: string; text: string } =>
          Boolean(item) && typeof item === "object" &&
          (item as { type?: unknown }).type === "text" &&
          typeof (item as { text?: unknown }).text === "string")
        .map((item) => item.text)
    : [];
  const joined = texts.join("\n").trim().slice(0, 2000);
  return joined || "MCP tool reported an error (isError: true) with no text content.";
}

export function mcpToolName(serverId: string): string {
  return `mcp_${serverId.replace(/[^a-zA-Z0-9_]/g, "_").toLowerCase()}_call`;
}

/**
 * 이 서버의 도구는 **밖으로 나가는가** (31회차 R31-2).
 *
 * 종전에는 전송 방식만 봤다 — `http` 면 `network`, `stdio` 면 `execute`. 그래서
 * **브라우저가 승인 없이 임의의 URL 로 나갔다.** 실측(2026-09-01): `browser_navigate`
 * 로 외부 사이트에 접속해 제목까지 가져오는 동안 승인 카드가 한 번도 뜨지 않았다.
 * `stdio` 라는 이유 하나였다.
 *
 * `execute` 등급은 `commandFromInput` 으로 명령 문자열을 꺼내 위험도를 재는데, MCP 브리지
 * 입력은 `{tool, input}` 이라 `command` 가 없다 — 빈 문자열이 되어 위험하지 않은 것으로
 * 분류되고 RUN 모드가 자동 승인한다.
 *
 * 한 칸 아래 `network` 등급은 언제나 묻고, 그 게이트를 만든 이유가 `PermissionPolicy` 에
 * 적혀 있다 — "web_fetch/web_search have external side effects (**SSRF, data exfil via
 * URL**)". 정확히 그 위험을 가진 도구가 그 게이트를 비껴가고 있었다.
 *
 * 답은 이미 카탈로그에 있었다. `playwright` 는 `network: "remote"` ·
 * `allowExternalUrls: true`, `filesystem` 은 `network: "none"` 으로 **선언돼 있다.**
 * 전송 방식은 구현 세부이지 안전 등급이 아니다.
 *
 * 세 갈래다.
 *   - `http`                     : 정의상 밖이다
 *   - `remote` / 외부 URL 허용    : 선언이 밖이라고 말한다
 *   - **정책이 없는 사용자 정의**  : 앱이 아무것도 모른다 → 묻는다
 *
 * 마지막 갈래가 이 저장소의 규율이다 — 증명할 수 없으면 안심시키지 않는다. `network:
 * "local"` 은 `execute` 로 남긴다(ComfyUI): 게이트의 근거가 "기계 밖으로 나가는 것" 이라
 * 로컬 엔드포인트까지 매번 묻는 것은 과하다.
 */
function permissionForServer(server: McpServerConfig): ToolPermissionRequirement {
  if (server.transport === "http") return "network";
  const policy = server.policy;
  if (!policy) return "network";
  if (policy.network === "remote" || policy.allowExternalUrls === true) return "network";
  return "execute";
}

function parseBridgeInput(input: unknown): { tool: string; input: unknown } {
  if (!input || typeof input !== "object") throw new Error("MCP bridge input must be an object");
  const record = input as Record<string, unknown>;
  if (typeof record.tool !== "string" || record.tool.length === 0) throw new Error("MCP bridge input requires a tool string");
  return { tool: record.tool, input: record.input ?? {} };
}
