/**
 * An MCP transport that talks to a server running in this process (GUI_Plan 42 L1).
 *
 * ## Why this exists
 *
 * The child-process design was verified against the development Electron binary
 * and worked. It does not work in the shipped app, and the reason is a control
 * this project deliberately turned on: `forge.config.ts` fuses
 * `RunAsNode: false`, so `ELECTRON_RUN_AS_NODE` is ignored and
 * `spawn(process.execPath, ...)` starts a *second copy of the application*
 * instead of a Node interpreter. Measured against the packaged build: the app
 * launched a window and the MCP handshake never completed.
 *
 * Turning the fuse back on was never an option — it is the control that stops
 * the shipped exe from being a general-purpose Node interpreter for anything
 * else on the machine, and `verify:fuses` gates it. A packaged Windows install
 * also has no other Node runtime to borrow.
 *
 * So a first-party sidecar runs in-process. The process boundary it gives up
 * was protecting the host from *our own* read-only, path-validated code, which
 * is not the threat it is for a third-party server. A third-party sidecar still
 * needs a real process, and that needs a main-process broker built on
 * `utilityProcess` — recorded as the prerequisite in GUI_Plan 42 §8 rather than
 * pretended away here.
 */

import type { McpServerHandlers, McpTransport } from "./McpClient.js";
import { progressTokenOf, startRequestDeadline, type McpRequestDeadline } from "./McpRequestDeadline.js";

/** A server that consumes JSON-RPC messages and emits them back. */
export interface InProcessMcpServer {
  /** Install the sink for messages the server sends to the client. */
  setEmit(emit: (message: Record<string, unknown>) => void): void;
  /** Clear per-connection state before a new session. */
  reset(): void;
  /** Consume one client→server message. */
  handle(message: Record<string, unknown>): Promise<void> | void;
}

interface PendingRequest {
  resolve(value: unknown): void;
  reject(error: Error): void;
  deadline: McpRequestDeadline;
  /** Set when the request declared one, so a progress notification can find it. */
  progressToken?: string | number;
}

export class McpInProcessTransport implements McpTransport {
  private id = 0;
  private readonly pending = new Map<number, PendingRequest>();
  private serverHandlers?: McpServerHandlers;
  private closed = false;
  private readonly requestTimeoutMs: number;

  constructor(private readonly server: InProcessMcpServer, requestTimeoutMs = 30_000) {
    this.requestTimeoutMs = Math.max(1_000, Math.min(600_000, Math.floor(requestTimeoutMs)));
    this.server.reset();
    this.server.setEmit((message) => this.receive(message));
  }

  request(method: string, params?: unknown, signal?: AbortSignal): Promise<unknown> {
    if (this.closed) return Promise.reject(new Error("MCP in-process transport is closed."));
    if (signal?.aborted) return Promise.reject(new McpInProcessCancelled());
    const id = ++this.id;

    return new Promise((resolve, reject) => {
      /*
       * Bounded even though there is no process to hang: a server bug that
       * never answers would otherwise wedge the caller forever, and "the tool
       * never came back" is the failure mode this whole area exists to avoid.
       *
       * Idle rather than total (감사 F1), and the same rule as the stdio route.
       * The packaged desktop app takes *this* transport for every bundled
       * server, so a deadline that differed here would mean the shipped app and
       * the CLI disagreed about when a ComfyUI generation is dead.
       */
      const deadline = startRequestDeadline(this.requestTimeoutMs, (kind) => {
        if (!this.pending.delete(id)) return;
        reject(new Error(`MCP in-process request timed out: ${method} (${kind})`));
      });

      let onAbort: (() => void) | undefined;
      const settle = (finish: () => void): void => {
        if (onAbort) signal?.removeEventListener("abort", onAbort);
        deadline.clear();
        finish();
      };
      this.pending.set(id, {
        resolve: (value) => settle(() => resolve(value)),
        reject: (error) => settle(() => reject(error)),
        deadline,
        ...(progressTokenOf(params) !== undefined ? { progressToken: progressTokenOf(params) } : {}),
      });

      if (signal) {
        onAbort = () => {
          const entry = this.pending.get(id);
          if (!entry) return;
          this.pending.delete(id);
          // Same contract as the stdio transport: tell the server using the
          // real JSON-RPC id, then stop waiting. The notify runs the sidecar's
          // own handler, so it can throw; we are already abandoning this request
          // and the host process installs no `unhandledRejection` handler, so a
          // discarded rejection here would kill the agent during a cancellation.
          void this.notify("notifications/cancelled", { requestId: id, reason: "client cancelled" }).catch(() => undefined);
          entry.reject(new McpInProcessCancelled());
        };
        signal.addEventListener("abort", onAbort, { once: true });
      }

      void Promise.resolve(this.server.handle({ jsonrpc: "2.0", id, method, params })).catch((error: unknown) => {
        const entry = this.pending.get(id);
        if (!entry) return;
        this.pending.delete(id);
        entry.reject(error instanceof Error ? error : new Error(String(error)));
      });
    });
  }

  async notify(method: string, params?: unknown): Promise<void> {
    if (this.closed) return;
    await this.server.handle({ jsonrpc: "2.0", method, params });
  }

  setServerHandlers(handlers: McpServerHandlers): void {
    this.serverHandlers = handlers;
  }

  async close(): Promise<void> {
    this.closed = true;
    for (const entry of this.pending.values()) {
      entry.deadline.clear();
      entry.reject(new Error("MCP in-process transport closed."));
    }
    this.pending.clear();
    // Drop the emit sink so a late message from the server cannot reach a
    // transport the caller has finished with.
    this.server.setEmit(() => undefined);
  }

  /** A message from the server: a reply, a request, or a notification. */
  private receive(message: Record<string, unknown>): void {
    if (typeof message.method === "string") {
      if (message.id === undefined || message.id === null) {
        // Liveness first, and independent of the handler: a host that installed
        // none still has requests that must not be killed while the server is
        // reporting. Matched on the declared token so one chatty call cannot
        // keep an unrelated wedged one alive.
        if (message.method === "notifications/progress") {
          const token = (message.params as { progressToken?: unknown } | undefined)?.progressToken;
          if (typeof token === "string" || typeof token === "number") {
            for (const entry of this.pending.values()) {
              if (entry.progressToken === token) entry.deadline.touch();
            }
          }
        }
        try {
          this.serverHandlers?.onNotification?.(message.method, message.params);
        } catch {
          /* notifications are advisory; a throwing handler must not kill the session */
        }
        return;
      }
      this.answerServerRequest(message.id, message.method, message.params);
      return;
    }

    const id = message.id;
    if (typeof id !== "number") return;
    const entry = this.pending.get(id);
    if (!entry) return;
    this.pending.delete(id);
    if ("error" in message) entry.reject(new Error(`MCP error: ${JSON.stringify(message.error)}`));
    else entry.resolve(message.result);
  }

  private answerServerRequest(id: unknown, method: string, params: unknown): void {
    const handler = this.serverHandlers?.onRequest;
    const respond = (payload: Record<string, unknown>): void => {
      void Promise.resolve(this.server.handle({ jsonrpc: "2.0", id, ...payload })).catch(() => undefined);
    };
    if (!handler) {
      respond({ error: { code: -32601, message: "Method not supported by this client." } });
      return;
    }
    void handler(method, params).then(
      (result) => respond({ result }),
      (error: unknown) => {
        const unsupported = (error as { code?: unknown })?.code === "MCP_METHOD_NOT_SUPPORTED";
        respond({ error: { code: unsupported ? -32601 : -32603, message: error instanceof Error ? error.message : "Client handler failed." } });
      },
    );
  }
}

export class McpInProcessCancelled extends Error {
  readonly code = "MCP_CALL_CANCELLED";
  constructor() {
    super("MCP_CALL_CANCELLED: The MCP call was cancelled.");
    this.name = "McpInProcessCancelled";
  }
}
