/**
 * Transport contract shared by the stdio and HTTP MCP transports.
 *
 * The `McpClient` class that used to live here was removed when `McpLifecycle`
 * moved to `McpProtocolSession`: it hard-coded `protocolVersion: "2024-11-05"`
 * and ignored the reply, advertised a `roots` capability it did not serve, and
 * read only the first page of `tools/list`. Keeping it as a second, weaker path
 * to the same servers would have meant two answers to "which protocol are we
 * speaking".
 */
export interface McpTransport {
  /**
   * Sends a request and resolves its reply.
   *
   * `signal` is handled by the transport, not the caller, because cancellation
   * needs the JSON-RPC id — and the transport is the only layer that has it.
   * A caller that raced the abort itself would have to guess the id for
   * `notifications/cancelled`, and would leave the pending entry behind to time
   * out later against a server that never heard about the cancel.
   */
  request(method: string, params?: unknown, signal?: AbortSignal): Promise<unknown>;
  /** JSON-RPC notification (no id/response expected). */
  notify?(method: string, params?: unknown): Promise<void>;
  /**
   * Records the negotiated protocol revision.
   *
   * From revision 2025-06-18 the Streamable HTTP transport requires an
   * `MCP-Protocol-Version` header on every request after `initialize`; a
   * compliant server answers 400 without it.
   */
  setProtocolVersion?(version: string): void;
  /**
   * Installs the handlers for messages the *server* initiates (GUI_Plan 38
   * §7.3). Without this a transport can only correlate replies to its own
   * requests, so a `roots/list` request sits unanswered until the server's own
   * timeout and a `notifications/progress` is dropped — which is why a long MCP
   * call showed no progress at all.
   */
  setServerHandlers?(handlers: McpServerHandlers): void;
  close?(): Promise<void>;
}

export interface McpServerHandlers {
  /** Returns the JSON-RPC result for a server→client request, or throws to send an error. */
  onRequest?(method: string, params: unknown): Promise<unknown>;
  onNotification?(method: string, params: unknown): void;
}

export interface McpTool {
  name: string;
  description?: string;
  inputSchema?: unknown;
}
