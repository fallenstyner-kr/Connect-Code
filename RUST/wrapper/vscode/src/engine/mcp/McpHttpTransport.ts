import { readBodyWithTimeout, safeFetch } from "../net/SafeFetch.js";
import type { McpTransport } from "./McpClient.js";

/** Matches the stdio transport's cancellation contract so callers see one code. */
export class McpHttpCancelledError extends Error {
  readonly code = "MCP_CALL_CANCELLED";
  constructor() {
    super("MCP_CALL_CANCELLED: The MCP call was cancelled.");
    this.name = "McpHttpCancelledError";
  }
}

export class McpHttpTransport implements McpTransport {
  private id = 0;
  private protocolVersion?: string;

  /**
   * @param allowLoopback Permit a server that runs on this machine (감사 P1-4).
   *   The lifecycle passes `true` for a definition the **user** configured and
   *   `false` for one a repository supplied — a `.claude/.mcp.json` aimed at
   *   `localhost` is the checkout choosing a target on the user's machine,
   *   which is the case `SafeFetch`'s default refusal is for.
   */
  constructor(
    private readonly url: string,
    private readonly timeoutMs?: number,
    private readonly allowLoopback = false,
  ) {}

  /** Options every request shares, so the two call sites cannot drift apart. */
  private fetchOptions(): { timeoutMs?: number; allowLoopback: boolean } {
    return this.timeoutMs
      ? { timeoutMs: this.timeoutMs, allowLoopback: this.allowLoopback }
      : { allowLoopback: this.allowLoopback };
  }

  setProtocolVersion(version: string): void {
    this.protocolVersion = version;
  }

  /**
   * From revision 2025-06-18 a Streamable HTTP server requires the negotiated
   * revision on every request after `initialize`, and answers 400 without it.
   * The header is therefore not optional politeness — omitting it while
   * offering a 2025+ revision breaks servers that worked when the client
   * offered 2024-11-05.
   */
  private headers(): Record<string, string> {
    return {
      "content-type": "application/json",
      accept: "application/json, text/event-stream",
      ...(this.protocolVersion ? { "mcp-protocol-version": this.protocolVersion } : {}),
    };
  }

  async request(method: string, params?: unknown, signal?: AbortSignal): Promise<unknown> {
    if (signal?.aborted) throw new McpHttpCancelledError();
    const id = ++this.id;
    const response = await safeFetch(this.url, {
      method: "POST",
      headers: this.headers(),
      body: JSON.stringify({ jsonrpc: "2.0", id, method, params }),
      signal,
    }, this.fetchOptions());
    const body = await readBodyWithTimeout(response, this.timeoutMs ?? 30000);
    const payload = parseJson(body);
    if (!response.ok) throw new Error(`MCP HTTP ${response.status}: ${body.slice(0, 500)}`);
    if (payload && typeof payload === "object" && "error" in payload) throw new Error(`MCP error: ${JSON.stringify((payload as { error: unknown }).error)}`);
    return payload && typeof payload === "object" && "result" in payload ? (payload as { result: unknown }).result : payload;
  }

  async notify(method: string, params?: unknown): Promise<void> {
    const response = await safeFetch(this.url, { method: "POST", headers: this.headers(), body: JSON.stringify({ jsonrpc: "2.0", method, params }) }, this.fetchOptions());
    await readBodyWithTimeout(response, this.timeoutMs ?? 30000);
    if (!response.ok) throw new Error(`MCP HTTP notification ${response.status}`);
  }
}

function parseJson(text: string): unknown {
  try {
    return JSON.parse(text);
  } catch {
    return text;
  }
}
