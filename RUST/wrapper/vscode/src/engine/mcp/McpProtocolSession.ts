import type { McpTool, McpTransport } from "./McpClient.js";

/**
 * Protocol handling for one MCP connection (GUI_Plan 38 §7.1–7.4, MCP-G04).
 *
 * `McpClient` sent a hard-coded `protocolVersion: "2024-11-05"`, advertised a
 * roots capability it did not implement, read only the first page of
 * `tools/list`, and had no way to cancel an in-flight call. Each of those is a
 * quiet failure: a server that only speaks a newer revision is talked to as if
 * it agreed, a server that asks for roots waits for a reply that never comes,
 * a server with more than one page of tools appears to have fewer tools than it
 * does, and a cancelled run leaves the server working.
 */

/**
 * Newest first. The client offers the first entry and accepts any of them back.
 *
 * All published revisions are listed because this client uses only the parts
 * that are identical across them — initialize, `tools/list`, `tools/call`,
 * roots, progress and cancellation. Listing a shorter set would turn
 * negotiation from a compatibility check into a compatibility *break*: a
 * spec-current server answering with a revision missing from the list would be
 * rejected even though every message the client sends it would have worked.
 */
export const SUPPORTED_PROTOCOL_VERSIONS = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"] as const;

export type McpProtocolVersion = (typeof SUPPORTED_PROTOCOL_VERSIONS)[number];

export interface McpRoot {
  /** Canonical `file://` URI. */
  uri: string;
  name?: string;
}

export interface McpProgressNotification {
  progressToken: string | number;
  progress: number;
  total?: number;
  message?: string;
}

export interface McpProtocolSessionOptions {
  clientName?: string;
  clientVersion?: string;
  /**
   * Roots the server may be told about. Roots are an *intent* channel, not a
   * boundary — §7.2 is explicit that every path argument is still checked by
   * the authorizer — so an empty list is a legitimate answer, not an error.
   */
  listRoots?(): readonly McpRoot[];
  onProgress?(notification: McpProgressNotification): void;
  onToolsChanged?(): void;
  /** Server log messages, already level-filtered by the caller. */
  onLogMessage?(level: string, data: unknown): void;
  /** Caps `tools/list` paging so a hostile or broken server cannot page forever. */
  maxToolPages?: number;
  maxTools?: number;
}

export class McpProtocolError extends Error {
  constructor(readonly code: string, readonly reason: string, readonly detail?: Record<string, unknown>) {
    // The code leads, matching McpPolicyError / McpResultError / McpZoneError.
    // A diagnostics line that only carried the prose would not identify which
    // failure it was without matching on English text.
    super(`${code}: ${reason}`);
    this.name = "McpProtocolError";
  }
}

export class McpProtocolSession {
  private negotiatedVersion?: McpProtocolVersion;
  private serverCapabilities: Record<string, unknown> = {};
  private nextProgressToken = 0;

  constructor(
    private readonly transport: McpTransport,
    private readonly options: McpProtocolSessionOptions = {},
  ) {
    this.transport.setServerHandlers?.({
      onRequest: (method, params) => this.handleServerRequest(method, params),
      onNotification: (method, params) => this.handleServerNotification(method, params),
    });
  }

  get protocolVersion(): McpProtocolVersion | undefined {
    return this.negotiatedVersion;
  }

  get capabilities(): Readonly<Record<string, unknown>> {
    return this.serverCapabilities;
  }

  async initialize(): Promise<void> {
    const result = await this.transport.request("initialize", {
      protocolVersion: SUPPORTED_PROTOCOL_VERSIONS[0],
      capabilities: {
        // Advertised only because it is actually served below. `sampling` is
        // deliberately absent: §7.3 keeps it unsupported until an approval UI
        // exists, and advertising it would invite the server to drive a model
        // call nobody approved.
        roots: { listChanged: true },
      },
      clientInfo: { name: this.options.clientName ?? "connect-code", version: this.options.clientVersion ?? "0.0.0" },
    });

    const record = (result ?? {}) as { protocolVersion?: unknown; capabilities?: unknown };
    const agreed = typeof record.protocolVersion === "string" ? record.protocolVersion : undefined;
    if (!agreed || !isSupported(agreed)) {
      // Fail loudly rather than continuing on a version neither side agreed to.
      // §7.1: no silent fallback — the report names what the client can speak so
      // the mismatch is diagnosable without a packet capture.
      throw new McpProtocolError("MCP_PROTOCOL_UNSUPPORTED", "The MCP server requires a protocol version this client does not implement.", {
        serverVersion: agreed ?? "(absent)",
        clientVersions: [...SUPPORTED_PROTOCOL_VERSIONS],
      });
    }
    this.negotiatedVersion = agreed;
    this.serverCapabilities = isRecord(record.capabilities) ? record.capabilities : {};
    // Handed to the transport before any further request: an HTTP server on
    // 2025-06-18 or later rejects requests that omit the negotiated revision.
    this.transport.setProtocolVersion?.(agreed);
    await this.transport.notify?.("notifications/initialized", {});
  }

  /**
   * Reads the full tool inventory, following `nextCursor`.
   *
   * Bounded twice over: a page budget stops a server that returns a cursor
   * forever, and a repeated cursor stops the subtler version of the same bug
   * where the server keeps handing back the page it just sent.
   */
  async listTools(): Promise<McpTool[]> {
    const maxPages = this.options.maxToolPages ?? 20;
    const maxTools = this.options.maxTools ?? 512;
    const tools: McpTool[] = [];
    const seenCursors = new Set<string>();
    let cursor: string | undefined;

    for (let page = 0; page < maxPages; page += 1) {
      const result = await this.transport.request("tools/list", cursor ? { cursor } : {});
      if (!isRecord(result)) break;
      const pageTools = Array.isArray(result.tools) ? result.tools.filter(isMcpTool) : [];
      for (const tool of pageTools) {
        if (tools.length >= maxTools) {
          throw new McpProtocolError("MCP_TOOL_INVENTORY_TOO_LARGE", "The MCP server advertised more tools than this client accepts.", { maxTools });
        }
        tools.push(tool);
      }
      const next = typeof result.nextCursor === "string" ? result.nextCursor : undefined;
      if (!next) return tools;
      if (seenCursors.has(next)) {
        throw new McpProtocolError("MCP_TOOL_PAGINATION_LOOP", "The MCP server repeated a pagination cursor.");
      }
      seenCursors.add(next);
      cursor = next;
    }
    throw new McpProtocolError("MCP_TOOL_PAGINATION_LOOP", "The MCP server did not finish paginating its tool list.", { maxPages });
  }

  /**
   * Calls a tool, forwarding progress and honouring an abort signal.
   *
   * On abort the client sends `notifications/cancelled` and stops waiting. The
   * promise rejects immediately: waiting for the server to acknowledge would
   * make cancel indistinguishable from hanging, and §7.4 requires the lifecycle
   * to be recycled if the server keeps working anyway.
   */
  async callTool(name: string, args: unknown, signal?: AbortSignal): Promise<unknown> {
    // `_meta.progressToken` correlates progress notifications. It is NOT the
    // cancellation id: `notifications/cancelled` must carry the JSON-RPC id of
    // the request, which only the transport knows. Sending the progress token
    // there matched nothing on the server, so the cancel was filed away and the
    // server kept working — and the abandoned request stayed pending until its
    // timeout quarantined the child.
    const progressToken = `connect-${++this.nextProgressToken}`;
    const params = { name, arguments: args ?? {}, _meta: { progressToken } };
    return this.transport.request("tools/call", params, signal);
  }

  /** Tells the server the approved root set changed (§7.2). */
  async notifyRootsChanged(): Promise<void> {
    await this.transport.notify?.("notifications/roots/list_changed", {});
  }

  private async handleServerRequest(method: string, _params: unknown): Promise<unknown> {
    if (method === "roots/list") return { roots: this.options.listRoots?.() ?? [] };
    // Everything else — `sampling/createMessage`, `elicitation/create` — is
    // refused by name. §7.3 keeps both unsupported until they have their own
    // approval surface, and an implicit success would be a model call or a
    // credential prompt the user never saw.
    throw new McpProtocolError("MCP_METHOD_NOT_SUPPORTED", `Method not supported by this client: ${method}`);
  }

  private handleServerNotification(method: string, params: unknown): void {
    const record = isRecord(params) ? params : {};
    if (method === "notifications/progress") {
      const token = record.progressToken;
      const progress = record.progress;
      if ((typeof token === "string" || typeof token === "number") && typeof progress === "number") {
        this.options.onProgress?.({
          progressToken: token,
          progress,
          total: typeof record.total === "number" ? record.total : undefined,
          message: typeof record.message === "string" ? record.message.slice(0, 500) : undefined,
        });
      }
      return;
    }
    if (method === "notifications/tools/list_changed") {
      this.options.onToolsChanged?.();
      return;
    }
    if (method === "notifications/message") {
      this.options.onLogMessage?.(typeof record.level === "string" ? record.level : "info", record.data);
    }
  }
}

function isSupported(version: string): version is McpProtocolVersion {
  return (SUPPORTED_PROTOCOL_VERSIONS as readonly string[]).includes(version);
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return !!value && typeof value === "object" && !Array.isArray(value);
}

function isMcpTool(value: unknown): value is McpTool {
  return !!value && typeof value === "object" && typeof (value as { name?: unknown }).name === "string";
}
