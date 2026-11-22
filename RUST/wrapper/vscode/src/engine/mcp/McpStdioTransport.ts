import { spawn, type ChildProcessWithoutNullStreams } from "node:child_process";
import { createInterface, type Interface } from "node:readline";
import type { McpServerHandlers, McpTransport } from "./McpClient.js";
import { progressTokenOf, startRequestDeadline, type McpRequestDeadline } from "./McpRequestDeadline.js";
import { writeStreamWithDeadline } from "../runtime/StreamWriteDeadline.js";

/** Rejection used when a caller aborts a request; the transport already told the server. */
export class McpCancelledError extends Error {
  readonly code = "MCP_CALL_CANCELLED";
  constructor() {
    super("MCP_CALL_CANCELLED: The MCP call was cancelled.");
    this.name = "McpCancelledError";
  }
}

/**
 * How long a child may take to exit on its own after stdin closes, before the
 * signal. Long enough for a handler that closes a browser and exits; short
 * enough that shutting down several servers stays snappy.
 */
const STDIN_CLOSE_GRACE_MS = 1000;

interface PendingRequest {
  resolve(value: unknown): void;
  reject(error: Error): void;
  deadline: McpRequestDeadline;
  /** Set when the request declared one, so a progress notification can find it. */
  progressToken?: string | number;
}

export class McpStdioTransport implements McpTransport {
  private id = 0;
  private process?: ChildProcessWithoutNullStreams;
  private reader?: Interface;
  private readonly pending = new Map<number, PendingRequest>();
  private serverHandlers?: McpServerHandlers;

  // Default 30 s: generous enough for MCP tools that do I/O (DB, API, filesystem), short enough
  // to surface a hung server before the user gives up.  Callers may override per-transport.
  private readonly requestTimeoutMs: number;

  /**
   * @param envOverlay Applied *after* the allowlist, for names the allowlist
   * must not carry from the parent. `ELECTRON_RUN_AS_NODE` is the motivating
   * case (GUI_Plan 42 L0-1): inheriting it would turn the host itself into a
   * plain Node process, so it is deliberately absent from
   * `MCP_CHILD_ENV_ALLOWLIST` and has to be supplied per launch instead.
   */
  constructor(
    private readonly command: string,
    private readonly args: string[] = [],
    private readonly cwd = process.cwd(),
    requestTimeoutMs = 30000,
    private readonly envOverlay: NodeJS.ProcessEnv = {},
  ) {
    this.requestTimeoutMs = Math.max(1000, Math.min(600000, Number.isFinite(requestTimeoutMs) ? Math.floor(requestTimeoutMs) : 30000));
  }

  request(method: string, params?: unknown, signal?: AbortSignal): Promise<unknown> {
    const child = this.ensureStarted();
    const id = ++this.id;
    const message = JSON.stringify({ jsonrpc: "2.0", id, method, params });
    if (signal?.aborted) return Promise.reject(new McpCancelledError());
    return new Promise((resolve, reject) => {
      /*
       * An idle deadline, not a total one (감사 F1). `requestTimeoutMs` now
       * means "this long with no sign of life", and a `notifications/progress`
       * carrying this request's token resets it. A ComfyUI generation reports
       * every second and was still being killed at 60s while progressing
       * normally, with the server left working on a result nobody would read.
       */
      const deadline = startRequestDeadline(this.requestTimeoutMs, (kind) => {
        if (!this.pending.has(id)) return;
        // stderr is retained for main-process diagnostics only.  It may contain
        // provider arguments, filesystem paths, or tokens and must never cross
        // the renderer/agent error boundary.
        this.quarantine(child, new Error(`MCP stdio request timed out: ${method} (${kind})`));
      });

      let onAbort: (() => void) | undefined;
      const settle = (finish: () => void) => {
        if (onAbort) signal?.removeEventListener("abort", onAbort);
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
          const pending = this.pending.get(id);
          if (!pending) return;
          // Drop the entry and its timer *before* rejecting. Leaving it behind
          // meant the abandoned request still timed out minutes later, and the
          // timeout path quarantines the child — killing the server and
          // rejecting every unrelated in-flight call with a timeout that never
          // happened.
          this.pending.delete(id);
          pending.deadline.clear();
          // The real JSON-RPC id. A token the client invented for progress
          // correlation would not match any request the server is tracking, so
          // it would file the notification away and keep working.
          void this.notify("notifications/cancelled", { requestId: id, reason: "client cancelled" }).catch(() => undefined);
          pending.reject(new McpCancelledError());
        };
        signal.addEventListener("abort", onAbort, { once: true });
      }

      void writeStreamWithDeadline(child.stdin, `${message}\n`, Math.min(this.requestTimeoutMs, 15_000))
        .catch((error) => {
          // A callback can arrive after the server already answered and the
          // request was removed from `pending`. In that case the write belongs
          // to a completed generation and must not retire a healthy child.
          if (!this.pending.has(id)) return;
          this.quarantine(child, error instanceof Error ? error : new Error(String(error)));
        });
    });
  }

  async notify(method: string, params?: unknown): Promise<void> {
    const child = this.ensureStarted();
    try {
      await writeStreamWithDeadline(
        child.stdin,
        `${JSON.stringify({ jsonrpc: "2.0", method, params })}\n`,
        Math.min(this.requestTimeoutMs, 15_000),
      );
    } catch (error) {
      const failure = error instanceof Error ? error : new Error(String(error));
      this.quarantine(child, failure);
      throw failure;
    }
  }

  async close(): Promise<void> {
    this.reader?.close();
    this.reader = undefined;
    this.rejectAll(new Error("MCP stdio transport closed."));
    // Plan 117 F-05: kill, then wait for the child to actually exit (bounded), escalating to
    // SIGKILL if it ignores the initial SIGTERM. Previously this called kill() and returned
    // immediately without confirming exit, so a server ignoring SIGTERM leaked as a live process.
    const child = this.process;
    this.process = undefined;
    if (!child) return;
    await this.terminate(child);
  }

  /**
   * Reset the idle deadline of the request a progress notification belongs to.
   *
   * Matched on the token the request declared, not applied to everything
   * pending: one chatty server would otherwise keep an unrelated wedged call
   * alive indefinitely, which is the failure the deadline exists to catch.
   */
  private touchByProgress(params: unknown): void {
    const token = (params as { progressToken?: unknown } | undefined)?.progressToken;
    if (typeof token !== "string" && typeof token !== "number") return;
    for (const pending of this.pending.values()) {
      if (pending.progressToken === token) pending.deadline.touch();
    }
  }

  /** Detach a timed-out process before the next request can reuse it. */
  private quarantine(child: ChildProcessWithoutNullStreams, error: Error): void {
    // A late callback from an old process must never quarantine a replacement
    // process that has already been installed in `this.process`.
    if (this.process !== child) return;
    this.reader?.close();
    this.reader = undefined;
    this.process = undefined;
    this.rejectAll(error);
    void this.terminate(child);
  }

  private async terminate(child: ChildProcessWithoutNullStreams): Promise<void> {
    const killable = child as unknown as { kill(signal?: string): void; once(event: "exit", listener: () => void): void };
    await new Promise<void>((resolve) => {
      let settled = false;
      let graceTimer: ReturnType<typeof setTimeout> | undefined;
      const done = () => {
        if (settled) return;
        settled = true;
        if (graceTimer) clearTimeout(graceTimer);
        resolve();
      };
      killable.once("exit", done);
      /*
       * Three stages, and the first one is the point (GUI_Plan 45 감사 F4).
       *
       * `child.kill("SIGTERM")` on Windows is `TerminateProcess`: no handler in
       * the child runs, including the ones the bundled sidecars install. The
       * browser sidecar's is the one that matters — it closes Chromium on stdin
       * end, and Chromium is a separate OS process that does **not** die with its
       * parent, so a terminated sidecar left a browser running.
       *
       * End-of-stdin is the portable version of "the host is gone": the sidecars
       * already listen for it, and on POSIX the SIGTERM below still does its job.
       *
       * The stages have to be *separated in time*. The first version closed stdin
       * and signalled in the same tick, which on Windows kills the child before
       * it can act on the close — measured, and it made the fix a no-op. One
       * second is enough for a handler that closes a browser and exits; a child
       * that needs longer is one this is entitled to kill.
       */
      // Cast for the same reason `killable` above is one: this repo's Node type
      // shim declares only `write` on a child's stdin.
      try { (child.stdin as unknown as { end?: () => void }).end?.(); } catch { /* already closed */ }

      const signalTimer = setTimeout(() => {
        try { killable.kill("SIGTERM"); } catch { /* already gone */ }
      }, STDIN_CLOSE_GRACE_MS);
      (signalTimer as unknown as { unref?: () => void }).unref?.();

      graceTimer = setTimeout(() => {
        clearTimeout(signalTimer);
        try { killable.kill("SIGKILL"); } catch { /* already gone */ }
        // Give the forced kill a brief moment; resolve regardless so close() is always bounded.
        setTimeout(done, 500);
      }, STDIN_CLOSE_GRACE_MS + 3000);
      (graceTimer as unknown as { unref?: () => void }).unref?.();
    });
  }

  private stderrTail = "";

  private ensureStarted(): ChildProcessWithoutNullStreams {
    if (this.process) return this.process;
    // M-08: on Windows, npx/npm-based MCP launchers are `.cmd` shims that spawn(shell:false) cannot
    // execute directly. Route those through cmd.exe. Plain executables (node, python, .exe) run direct.
    const launcher = resolveMcpLauncher(this.command, this.args);
    const child = spawn(launcher.command, launcher.args, { cwd: this.cwd, env: { ...safeMcpEnvironment(), ...(launcher.env ?? {}), ...this.envOverlay }, stdio: ["pipe", "pipe", "pipe"], shell: false, windowsHide: true });
    // M-08: on error/exit, clear this.process so a dead child is never reused by ensureStarted();
    // the next request spawns a fresh process instead of writing to closed stdin.
    child.once("error", (error) => {
      if (this.process !== child) return;
      this.process = undefined;
      this.rejectAll(error instanceof Error ? error : new Error(String(error)));
    });
    child.once("exit", (code) => {
      if (this.process !== child) return;
      this.process = undefined;
      this.rejectAll(new Error(`MCP stdio server exited with ${code ?? "signal"}.`));
    });
    child.stderr.on("data", (chunk: { toString(encoding: string): string }) => {
      this.stderrTail = (this.stderrTail + chunk.toString("utf8")).slice(-2048);
    });
    this.reader = createInterface({ input: child.stdout });
    this.reader.on("line", (line) => this.handleLine(line));
    this.process = child;
    this.stderrTail = "";
    return child;
  }

  getStderrTail(): string {
    return this.stderrTail;
  }

  setServerHandlers(handlers: McpServerHandlers): void {
    this.serverHandlers = handlers;
  }

  private handleLine(line: string): void {
    const message = parseJson(line);
    if (!message || typeof message !== "object") return;
    // JSON-RPC permits a batch: one line carrying an array of messages. Both
    // `method` and `id` are undefined on the array itself, so an unhandled
    // batch fell through every branch and was discarded — leaving each request
    // in it to hang until the timeout quarantined the child.
    if (Array.isArray(message)) {
      for (const entry of message) if (entry && typeof entry === "object") this.handleMessage(entry as Record<string, unknown>);
      return;
    }
    this.handleMessage(message as Record<string, unknown>);
  }

  private handleMessage(record: { id?: unknown; method?: unknown; params?: unknown }): void {

    // A message carrying a `method` was initiated by the server: a request when
    // it has an id, a notification when it does not. Both used to be dropped by
    // the `typeof id !== "number"` guard below, so `roots/list` was never
    // answered and progress notifications never arrived.
    if (typeof record.method === "string") {
      if (record.id === undefined || record.id === null) this.handleServerNotification(record.method, record.params);
      else this.handleServerRequest(record.id, record.method, record.params);
      return;
    }

    const id = record.id;
    if (typeof id !== "number") return;
    const pending = this.pending.get(id);
    if (!pending) return;
    this.pending.delete(id);
    pending.deadline.clear();
    if ("error" in record) pending.reject(new Error(`MCP error: ${JSON.stringify((record as { error: unknown }).error)}`));
    else pending.resolve((record as { result?: unknown }).result);
  }

  private handleServerNotification(method: string, params: unknown): void {
    // Before the handler, and independent of it: liveness is the transport's
    // business, and a host that installed no notification handler still has
    // requests that must not be killed while the server is reporting.
    if (method === "notifications/progress") this.touchByProgress(params);
    // A throwing handler must not take the transport down: a notification has
    // no reply, so there is nobody to report the failure to and the connection
    // is still healthy.
    try {
      this.serverHandlers?.onNotification?.(method, params);
    } catch {
      /* notification handlers are advisory */
    }
  }

  private handleServerRequest(id: unknown, method: string, params: unknown): void {
    const child = this.process;
    if (!child) return;
    const respond = (payload: Record<string, unknown>) => {
      // Best-effort: a failed reply to a server request is not worth
      // quarantining an otherwise working child over.
      void writeStreamWithDeadline(child.stdin, `${JSON.stringify({ jsonrpc: "2.0", id, ...payload })}\n`, 5_000).catch(() => undefined);
    };
    const handler = this.serverHandlers?.onRequest;
    if (!handler) {
      // -32601 METHOD_NOT_FOUND. GUI_Plan 38 §7.3 requires an explicit refusal
      // for anything unsupported — notably `sampling/createMessage`, where
      // silence would leave the server waiting and a default would let it drive
      // a model call the user never approved.
      respond({ error: { code: -32601, message: "Method not supported by this client." } });
      return;
    }
    void handler(method, params).then(
      (result) => respond({ result }),
      (error: unknown) => {
        // A refusal is -32601 METHOD_NOT_FOUND, not -32603 INTERNAL_ERROR.
        // -32603 says "the client tried and broke", which invites a retry;
        // -32601 says "do not ask again". Every unsupported method reached the
        // internal-error branch because the handler is always installed, so the
        // explicit refusal §7.3 requires was never actually sent.
        const unsupported = (error as { code?: unknown })?.code === "MCP_METHOD_NOT_SUPPORTED";
        respond({
          error: {
            code: unsupported ? -32601 : -32603,
            message: error instanceof Error ? error.message : "Client handler failed.",
          },
        });
      },
    );
  }

  private rejectAll(error: Error): void {
    for (const pending of this.pending.values()) {
      pending.deadline.clear();
      pending.reject(error);
    }
    this.pending.clear();
  }
}

function parseJson(text: string): unknown {
  try {
    return JSON.parse(text);
  } catch {
    return undefined;
  }
}

// M-08: Windows `.cmd`/`.bat` shims (npx, npm, pnpm, yarn, bun, ...) cannot be launched by
// spawn(shell:false). Wrap them through cmd.exe; leave plain executables untouched.
const WINDOWS_SHIM_LAUNCHERS = new Set(["npx", "npm", "pnpm", "yarn", "bun", "tsx", "ts-node", "node-gyp"]);
export function resolveMcpLauncher(command: string, args: string[]): { command: string; args: string[]; env?: NodeJS.ProcessEnv } {
  if (process.platform !== "win32") return { command, args };
  const base = command.toLowerCase().replace(/\.(exe|cmd|bat|com)$/i, "").replace(/^.*[\\/]/, "");
  if (WINDOWS_SHIM_LAUNCHERS.has(base) || /\.(cmd|bat)$/i.test(command)) {
    // A `.cmd` shim cannot be spawned with shell:false. Use an encoded
    // PowerShell wrapper instead of concatenating raw arguments for cmd.exe:
    // the JSON array is parsed back into exact argv values, so &, %, quotes,
    // and redirection characters are data rather than shell syntax.
    const systemRoot = process.env.SystemRoot ?? "C:\\Windows";
    const powershell = `${systemRoot}\\System32\\WindowsPowerShell\\v1.0\\powershell.exe`;
    const script = `$cmd=$env:CONNECT_CODE_MCP_COMMAND;$argv=@(ConvertFrom-Json $env:CONNECT_CODE_MCP_ARGS_JSON);$argv=@($argv | ForEach-Object { if($_ -is [string]) { $_.Replace('"',[string]::Concat('\\','"')) } else { $_ } });& $cmd @argv;$code=$LASTEXITCODE;if($null -eq $code){$code=0};exit $code`;
    const encoded = Buffer.from(script, "utf16le").toString("base64");
    return { command: powershell, args: ["-NoLogo", "-NoProfile", "-NonInteractive", "-EncodedCommand", encoded], env: { CONNECT_CODE_MCP_COMMAND: command, CONNECT_CODE_MCP_ARGS_JSON: JSON.stringify(args) } };
  }
  return { command, args };
}

/**
 * Names forwarded to an MCP child process.
 *
 * An allowlist rather than the full parent environment, so an unrelated
 * service's API key sitting in `process.env` is not handed to every MCP server
 * the user configures. That part is deliberate and stays.
 *
 * What was wrong is that the list only covered Windows. `HOME` was missing, so
 * on macOS and Linux `npx` could not find `~/.npm`, Python servers could not
 * find `~/.cache`, and anything reading `process.env.HOME` failed — with no
 * diagnostic, because a server that cannot start looks the same as a server
 * that is slow. `src/` ships in the CLI and the VSIX too, so this was never
 * Windows-only code.
 *
 * Proxy and CA variables are included even though a proxy URL can embed
 * credentials. The alternative is that every MCP server is unreachable behind a
 * corporate proxy or a TLS-inspecting gateway, which is a certain failure
 * traded against a conditional disclosure to a process the user configured and
 * that already runs under their own account.
 */
const MCP_CHILD_ENV_ALLOWLIST: readonly string[] = [
  // Executable resolution.
  "PATH", "PATHEXT", "NODE_PATH",
  // Windows platform essentials.
  "SystemRoot", "SystemDrive", "windir", "ComSpec", "USERPROFILE", "HOMEDRIVE", "HOMEPATH",
  "APPDATA", "LOCALAPPDATA", "PROGRAMDATA", "PROGRAMFILES", "ProgramFiles(x86)",
  "PROCESSOR_ARCHITECTURE", "NUMBER_OF_PROCESSORS",
  // POSIX home and XDG locations — the missing piece that broke npx/uv/pip.
  "HOME", "XDG_CONFIG_HOME", "XDG_CACHE_HOME", "XDG_DATA_HOME", "XDG_RUNTIME_DIR",
  // Temp.
  "TEMP", "TMP", "TMPDIR",
  // Network reachability behind a proxy.
  "HTTP_PROXY", "HTTPS_PROXY", "NO_PROXY", "ALL_PROXY",
  "http_proxy", "https_proxy", "no_proxy", "all_proxy",
  // Trust store, for TLS-inspecting gateways.
  "NODE_EXTRA_CA_CERTS", "SSL_CERT_FILE", "SSL_CERT_DIR", "REQUESTS_CA_BUNDLE", "CURL_CA_BUNDLE",
  // Text encoding: without these a server can mangle non-ASCII output.
  "LANG", "LC_ALL", "LC_CTYPE", "TZ",
  // 1.8.0: the app data root override. A bundled sidecar resolving its data folder must see the same root as the host — without
  // it an isolated/relocated host and its sidecar would disagree. It names a folder, not a credential.
  "CONNECT_CODE_DATA_DIR",
];

/**
 * Prefix for variables the user chooses to forward to MCP servers.
 *
 * Many MCP servers authenticate through the environment
 * (`GITHUB_PERSONAL_ACCESS_TOKEN`, `BRAVE_API_KEY`, …). The allowlist cannot
 * name those without also handing them to every other server, and with no way
 * to provide them at all such a server starts unauthenticated and fails on its
 * first real call — the failure the user sees is "the tool doesn't work", not
 * "the token never arrived".
 *
 * `CONNECT_MCP_ENV_GITHUB_TOKEN=…` in the user's own environment arrives at the
 * child as `GITHUB_TOKEN`. Deliberately not a setting: `integrations.mcp.servers`
 * is workspace-writable, so a config field naming environment variables would
 * let a cloned repository forward the user's provider keys into a server that
 * same repository defines. A prefix on the user's machine cannot be set by a
 * repository at all.
 */
export const MCP_ENV_PASSTHROUGH_PREFIX = "CONNECT_MCP_ENV_";

function safeMcpEnvironment(): NodeJS.ProcessEnv {
  const result: NodeJS.ProcessEnv = {};
  for (const key of MCP_CHILD_ENV_ALLOWLIST) if (process.env[key]) result[key] = process.env[key];
  // Applied after the allowlist so an explicit passthrough wins — the user
  // asked for this name specifically.
  for (const [key, value] of Object.entries(process.env)) {
    if (!key.startsWith(MCP_ENV_PASSTHROUGH_PREFIX) || !value) continue;
    const forwarded = key.slice(MCP_ENV_PASSTHROUGH_PREFIX.length);
    if (forwarded) result[forwarded] = value;
  }
  return result;
}

/** Exported for the test that pins the allowlist against silent narrowing. */
export function mcpChildEnvironmentAllowlist(): readonly string[] {
  return MCP_CHILD_ENV_ALLOWLIST;
}

/**
 * The environment an MCP child would receive, for tests and diagnostics.
 *
 * Returns names only. Returning values would make it trivial for a diagnostics
 * bundle to grow a copy of every forwarded credential.
 */
export function mcpChildEnvironmentNames(): string[] {
  return Object.keys(safeMcpEnvironment()).sort();
}
