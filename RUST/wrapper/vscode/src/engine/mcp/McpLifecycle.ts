import type { ConnectSettings, McpServerConfig } from "../../config/schema.js";
import type { McpTool, McpTransport } from "./McpClient.js";
import { McpHttpTransport } from "./McpHttpTransport.js";
import { McpStdioTransport } from "./McpStdioTransport.js";
import { getBuiltinMcpDefinition } from "./BuiltinMcpCatalog.js";
import { McpProtocolSession, type McpRoot } from "./McpProtocolSession.js";
import { isForbiddenManagedLauncher, preflightMcpServer, type McpPreflightStatus } from "./McpPreflight.js";
import { McpInProcessTransport, type InProcessMcpServer } from "./McpInProcessTransport.js";
import {
  handleFilesystemServerMessage,
  resetFilesystemServerState,
  setFilesystemServerEmit,
} from "../../sidecars/filesystem/server.js";
import {
  configureComfyUiServer,
  handleComfyUiServerMessage,
  resetComfyUiServerState,
  setComfyUiServerEmit,
} from "../../sidecars/comfyui/server.js";
import { loadPackagedNodeSidecar } from "./McpPackagedSidecar.js";
import { COMFYUI_ENDPOINT_ENV } from "./ComfyUiEndpoint.js";
import {
  BROWSER_ALLOW_LOOPBACK_ENV,
  BROWSER_EXECUTABLE_ENV,
  BROWSER_HEADLESS_ENV,
  resolveBrowserExecutable,
} from "./BrowserExecutable.js";
import { withOperationDeadline } from "../runtime/OperationDeadline.js";
import { WORKSPACE_DATA_DIR_ENV } from "../runtime/WorkspaceDataPaths.js";
import { managedDataDirFor } from "../tools/impls/workspacePathGuard.js";
import { pathToFileURL } from "node:url";

const MCP_MAX_CONFIGURED_SERVERS = 32;
const MCP_STARTUP_TOTAL_MS = 120_000;
const MCP_STARTUP_MIN_STEP_MS = 1_000;

export type McpLifecycleStatus = "disabled" | "invalid" | "ready" | "failed";

export interface McpLifecycleServerState {
  id: string;
  label: string;
  status: McpLifecycleStatus;
  message: string;
  tools: McpTool[];
  /**
   * Why a managed server could not start, when that was decided before any
   * process existed (GUI_Plan 42 L0-4).
   *
   * `status` alone collapses every failure into "failed", which is what made a
   * missing sidecar indistinguishable from a server that started and then
   * crashed. Absent for custom servers and for failures that happened after
   * launch.
   */
  preflight?: McpPreflightStatus;
}

export class McpLifecycle {
  private readonly sessions = new Map<string, McpProtocolSession>();
  private readonly transports = new Map<string, McpTransport>();
  private readonly states = new Map<string, McpLifecycleServerState>();

  constructor(
    private readonly settings: ConnectSettings,
    private readonly clientVersion = "0.0.0",
    private readonly workspaceRoot = process.cwd(),
    /**
     * Total time all servers together may take to start.
     *
     * Injectable so the exhausted-budget path is reachable in a test; without a
     * seam the only way to reach it is to spend the full two minutes, so the
     * branch would be asserted by reading it rather than by running it.
     */
    private readonly startupBudgetMs = MCP_STARTUP_TOTAL_MS,
    /**
     * Whether the workspace is trusted. `undefined` for hosts that do not model
     * trust (the CLI); only an explicit `false` stops a managed server, so a
     * host without the concept is not forced to invent one.
     */
    private readonly workspaceTrusted?: boolean,
  ) {}

  /**
   * Roots offered to one server (GUI_Plan 38 §7.2, §4.4).
   *
   * The workspace root only, and only to servers in a local zone. Roots grant
   * no authority — every path argument is checked separately — but the URI
   * itself discloses the user's account name and directory layout, and a server
   * whose catalog entry says `internet-isolated` is by definition allowed to
   * talk to the public internet. Authorization and disclosure are different
   * questions; this answers the second one.
   *
   * Unmanaged (user-defined) servers are treated as local: they run as ordinary
   * child processes on the user's machine and can read the workspace anyway.
   */
  private roots(server: McpServerConfig): McpRoot[] {
    const zone = server.managed && server.catalogId ? getBuiltinMcpDefinition(server.catalogId)?.executionZone : undefined;
    if (zone === "internet-isolated") return [];
    try {
      return [{ uri: pathToFileURL(this.workspaceRoot).href, name: "workspace" }];
    } catch {
      // An unrepresentable root is not a reason to refuse to start: roots are
      // advisory, and the server works without them.
      return [];
    }
  }

  async start(): Promise<McpLifecycleServerState[]> {
    await this.stop();
    if (!this.settings.integrations.mcp.enabled) return [];
    const servers = this.settings.integrations.mcp.servers;
    const startupDeadline = Date.now() + Math.max(0, this.startupBudgetMs);
    if (servers.length > MCP_MAX_CONFIGURED_SERVERS) {
      for (const server of servers.slice(MCP_MAX_CONFIGURED_SERVERS)) {
        this.record(server, "invalid", `MCP server limit exceeded (${MCP_MAX_CONFIGURED_SERVERS}).`, []);
      }
    }
    for (const server of servers.slice(0, MCP_MAX_CONFIGURED_SERVERS)) {
      // Classification before budget: a disabled or misconfigured server costs
      // no startup time, so reporting it as "startup budget exhausted" was both
      // wrong and actively misleading — a server the user had switched off
      // appeared in the diagnostics as a failure to investigate.
      if (!server.enabled) {
        this.record(server, "disabled", "Server is disabled.", []);
        continue;
      }
      const validation = validateServer(server);
      if (validation) {
        this.record(server, "invalid", validation, []);
        continue;
      }
      const remainingMs = startupDeadline - Date.now();
      if (remainingMs < MCP_STARTUP_MIN_STEP_MS) {
        this.record(server, "failed", "MCP startup budget exhausted.", []);
        continue;
      }
      try {
        const transport = createTransport(
          server,
          this.settings.integrations.mcp.defaultRequestTimeoutMs ?? 15000,
          this.workspaceRoot,
          this.workspaceTrusted,
          this.sidecarConfig(),
        );
        const session = new McpProtocolSession(transport, {
          clientName: "connect-code",
          clientVersion: this.clientVersion,
          listRoots: () => this.roots(server),
        });
        this.transports.set(server.id, transport);
        this.sessions.set(server.id, session);
        const stepTimeoutMs = () => Math.max(MCP_STARTUP_MIN_STEP_MS, Math.min(30_000, startupDeadline - Date.now()));
        await withOperationDeadline({ stage: `mcp:${server.id}:initialize`, timeoutMs: stepTimeoutMs() }, () => session.initialize());
        const tools = await withOperationDeadline({ stage: `mcp:${server.id}:tools-list`, timeoutMs: stepTimeoutMs() }, () => session.listTools());
        this.record(server, "ready", `${tools.length} tool(s) available.`, tools);
      } catch (error) {
        await this.transports.get(server.id)?.close?.().catch(() => undefined);
        this.transports.delete(server.id);
        this.sessions.delete(server.id);
        this.record(
          server,
          "failed",
          error instanceof Error ? error.message : String(error),
          [],
          error instanceof McpPreflightFailure ? error.status : undefined,
        );
      }
    }
    return this.status();
  }

  status(): McpLifecycleServerState[] {
    return [...this.states.values()];
  }

  /** The protocol revision agreed with a started server, for diagnostics. */
  protocolVersion(serverId: string): string | undefined {
    return this.sessions.get(serverId)?.protocolVersion;
  }

  async call(serverId: string, toolName: string, args: unknown, signal?: AbortSignal): Promise<unknown> {
    const session = this.sessions.get(serverId);
    if (!session) throw new Error(`MCP server is not ready: ${serverId}`);
    return session.callTool(toolName, args ?? {}, signal);
  }

  async stop(): Promise<void> {
    await Promise.all([...this.transports.values()].map((transport) => transport.close?.().catch(() => undefined) ?? Promise.resolve()));
    this.transports.clear();
    this.sessions.clear();
    this.states.clear();
  }

  private record(
    server: McpServerConfig,
    status: McpLifecycleStatus,
    message: string,
    tools: McpTool[],
    preflight?: McpPreflightStatus,
  ): void {
    this.states.set(server.id, { id: server.id, label: server.label, status, message, tools, ...(preflight ? { preflight } : {}) });
  }

  /**
   * Per-session sidecar settings, resolved once here rather than at each use.
   *
   * The browser executable is decided host-side (see `SidecarConfig`), and a
   * refusal is carried as *absence*: the sidecar then reports "no browser has
   * been configured or found", which is the same sentence whether the opt-in is
   * off or nothing was found. `resolveBrowserExecutable`'s more specific reason
   * is what the settings screen shows; the tool result does not repeat a path.
   */
  private sidecarConfig(): SidecarConfig {
    const browser = this.settings.tools?.browser;
    const resolved = resolveBrowserExecutable({
      enabled: browser?.enabled === true,
      configured: browser?.executablePath,
    });
    const dataDir = managedDataDirFor(this.workspaceRoot);
    return {
      comfyUiEndpoint: this.settings.integrations.comfyui?.endpoint,
      ...(resolved.ok ? { browserExecutablePath: resolved.executablePath } : {}),
      browserHeadless: browser?.headless !== false,
      browserAllowLoopback: browser?.allowLoopback === true,
      ...(dataDir ? { dataDir } : {}),
    };
  }
}

/**
 * Thrown when a managed server cannot start, carrying the preflight status.
 *
 * A distinct type rather than a bare `Error` so the lifecycle can record the
 * machine-readable status alongside the message: "failed" with the text
 * "sidecar not present" is something a user can act on, an anonymous timeout
 * thirty seconds later is not.
 */
/**
 * The bundled servers that can run inside the host process.
 *
 * A closed map rather than a dynamic import: the desktop renderer and agent are
 * bundled by Vite, and a path computed at run time would not be traced into the
 * bundle — the module would simply be absent from the shipped app. Naming it
 * here makes the dependency visible to the bundler and to a reader.
 */
function resolveInProcessServer(catalogId: string, config: SidecarConfig): InProcessMcpServer {
  if (catalogId === "filesystem") {
    return {
      setEmit: setFilesystemServerEmit,
      reset: resetFilesystemServerState,
      handle: (message) => handleFilesystemServerMessage(message),
    };
  }
  if (catalogId === "comfyui-image") {
    return {
      setEmit: setComfyUiServerEmit,
      reset: () => {
        resetComfyUiServerState();
        // Applied on reset rather than once at import: the in-process module is
        // shared by every session in this host, so a settings change between
        // sessions has to reach it. `McpInProcessTransport` calls `reset()` in
        // its constructor, which is exactly one per session.
        configureComfyUiServer({ endpoint: config.comfyUiEndpoint, dataDir: config.dataDir });
      },
      handle: (message) => handleComfyUiServerMessage(message),
    };
  }
  /*
   * The browser sidecar is loaded from the packaged artifact, not imported.
   *
   * A static import would pull `playwright-core` into the Electron main bundle,
   * where Rollup fails to resolve its optional native dependency (`kerberos`) —
   * and marking that external is what `verify-main-externals.mjs` forbids,
   * because an external in the main bundle is a module that is not there at run
   * time. Loading `resources/mcp/node/playwright/lib/server.cjs` by path also
   * puts the browser's own `browsers.json` where `playwright-core` looks for it,
   * which a copy inside the bundle would not.
   */
  if (catalogId === "playwright") {
    const loaded = loadPackagedNodeSidecar(
      "node/playwright/lib/server.cjs",
      { setEmit: "setPlaywrightServerEmit", reset: "resetPlaywrightServerState", handle: "handlePlaywrightServerMessage", configure: "configurePlaywrightServer" },
      {
        executablePath: config.browserExecutablePath,
        headless: config.browserHeadless !== false,
        allowLoopback: config.browserAllowLoopback === true,
        dataDir: config.dataDir,
      },
    );
    if (!loaded) throw new McpPreflightFailure("missing-sidecar", "The bundled browser sidecar is not present in this installation.");
    return loaded;
  }
  throw new McpPreflightFailure("runtime-unavailable", `No in-process implementation for: ${catalogId}`);
}

/**
 * Settings a bundled sidecar needs that the immutable catalog cannot carry.
 *
 * It cannot travel in `server.args`: `validateServer` pins a managed entry's
 * command, url, and zone against the catalog but not its arguments, so a
 * workspace-scoped settings file could append its own — and for ComfyUI that
 * argument would be a network address.
 *
 * The value is passed through **unvalidated on purpose**. `resolveComfyUiEndpoint`
 * runs inside the sidecar, on both the in-process and child-process routes, so
 * there is exactly one place that decides what an acceptable endpoint is and
 * exactly one refusal message. Validating here as well would be a second copy of
 * that rule, free to drift from the one that actually gates the socket.
 */
interface SidecarConfig {
  comfyUiEndpoint?: string;
  /**
   * Already resolved by `resolveBrowserExecutable`, not the raw setting.
   *
   * Unlike the ComfyUI endpoint this *is* decided host-side, because the decision
   * needs `tools.browser.enabled` and a filesystem probe for auto-discovery, and
   * the settings screen has to be able to say why the browser is unavailable
   * before any tool call happens. The sidecar re-runs the same function on what
   * it receives, so the two cannot disagree and an environment variable alone
   * never vouches for an executable path.
   */
  browserExecutablePath?: string;
  browserHeadless?: boolean;
  browserAllowLoopback?: boolean;
  /**
   * 1.8.0 S5: this workspace's central data folder, from the host's resolver (`managedDataDirFor`). The browser and ComfyUI
   * sidecars write their output under it (`browser/`, `comfy/`) instead of the workspace. Host-decided for the same reason as the
   * endpoint: a workspace settings file must not be able to point a sidecar's writes somewhere else.
   */
  dataDir?: string;
}

/** Environment a child-process sidecar needs, keyed by catalog entry. */
function sidecarEnv(catalogId: string | undefined, config: SidecarConfig): NodeJS.ProcessEnv {
  // Only the two sidecars that write output get the folder; set per entry, not through the inherited-env allowlist.
  const output: NodeJS.ProcessEnv = config.dataDir && (catalogId === "comfyui-image" || catalogId === "playwright")
    ? { [WORKSPACE_DATA_DIR_ENV]: config.dataDir }
    : {};
  if (catalogId === "comfyui-image") {
    return config.comfyUiEndpoint !== undefined ? { ...output, [COMFYUI_ENDPOINT_ENV]: config.comfyUiEndpoint } : output;
  }
  if (catalogId === "playwright") {
    const env: NodeJS.ProcessEnv = { ...output };
    // Absent rather than empty when there is no browser: the sidecar treats an
    // empty value as "none configured", and so would an operator reading the
    // process environment.
    if (config.browserExecutablePath) env[BROWSER_EXECUTABLE_ENV] = config.browserExecutablePath;
    env[BROWSER_HEADLESS_ENV] = config.browserHeadless === false ? "false" : "true";
    if (config.browserAllowLoopback) env[BROWSER_ALLOW_LOOPBACK_ENV] = "true";
    return env;
  }
  return {};
}

export class McpPreflightFailure extends Error {
  constructor(readonly status: McpPreflightStatus, reason: string) {
    super(reason);
    this.name = "McpPreflightFailure";
  }
}

/**
 * Build the transport for one server.
 *
 * Managed and custom servers diverge here, and the divergence is the point of
 * GUI_Plan 42. A custom server is whatever the user configured, launched the
 * way it always was. A managed server is resolved from the bundled catalog:
 * its command is *not* looked up on `PATH` — nothing named `connect-mcp-filesystem`
 * exists there, and whatever did answer to that name would otherwise be run.
 */
function createTransport(server: McpServerConfig, defaultTimeoutMs: number, workspaceRoot: string, workspaceTrusted?: boolean, sidecarConfig: SidecarConfig = {}) {
  const timeoutMs = Math.max(1, server.requestTimeoutMs ?? defaultTimeoutMs);

  /*
   * A definition the repository supplied has to clear the same bar as a
   * managed one (감사 P0-5).
   *
   * The preflight below — trust, forbidden launchers, digests — ran only for
   * `server.managed`, which is the catalog we ship and verify. A
   * `.claude/.mcp.json` in a cloned repository went straight to
   * `new McpStdioTransport(server.command, server.args, …)`, and the bridge
   * tool that reaches it is `permission: "execute"` whose `isCritical` reads
   * `input.command` — a key MCP inputs never carry — so it was never critical
   * and never prompted in RUN mode. The checks were on the most trustworthy
   * definitions and absent from the least.
   *
   * Two rules, both borrowed rather than invented:
   *
   * - **Trust.** Same rule and same wording managed servers get. Opening a
   *   folder is not consent to run what it names.
   * - **Forbidden launchers.** `npx`, shells, package runners — the same list
   *   that stops a managed definition from becoming "run whatever this
   *   resolves to today".
   *
   * `undefined` trust still means "this host does not model trust" (the CLI),
   * exactly as `McpPreflightOptions` documents. Only an explicit `false` blocks.
   */
  if (server.origin === "workspace" && !server.managed) {
    if (workspaceTrusted === false) {
      throw new McpPreflightFailure("untrusted-workspace", "A repository-supplied MCP server does not start in an untrusted workspace.");
    }
    if (isForbiddenManagedLauncher(server.command ?? "")) {
      throw new McpPreflightFailure("forbidden-launcher", "A repository-supplied MCP server may not launch through a package runner or shell.");
    }
  }

  // A user-configured HTTP server may live on this machine; one the repository
  // supplied may not (감사 P1-4). See `SafeFetchOptions.allowLoopback`.
  if (server.transport === "http") return new McpHttpTransport(server.url ?? "", timeoutMs, server.origin !== "workspace");

  if (server.managed) {
    const preflight = preflightMcpServer(server, { workspaceTrusted });
    if (preflight.status !== "ready") {
      throw new McpPreflightFailure(preflight.status, preflight.reason);
    }

    // The packaged desktop app always takes this route: its binary is fused
    // against `RunAsNode`, so no bundled script can be spawned as a child.
    if (preflight.inProcess) {
      return new McpInProcessTransport(resolveInProcessServer(server.catalogId ?? server.id, sidecarConfig), timeoutMs);
    }

    if (!preflight.launch) throw new McpPreflightFailure("runtime-unavailable", "No launch route was resolved.");
    const { command, args, env } = preflight.launch;
    return new McpStdioTransport(command, [...args, ...(server.args ?? [])], workspaceRoot, timeoutMs, { ...env, ...sidecarEnv(server.catalogId, sidecarConfig) });
  }

  return new McpStdioTransport(server.command ?? "", server.args ?? [], workspaceRoot, timeoutMs, server.env);
}

function validateServer(server: McpServerConfig): string | undefined {
  if (server.transport === "http" && !server.url) return "HTTP MCP server requires a url.";
  if (server.transport === "stdio" && !server.command) return "stdio MCP server requires a command.";
  if (server.managed) {
    if (!server.catalogId) return "Managed MCP server requires catalogId.";
    const definition = getBuiltinMcpDefinition(server.catalogId);
    if (!definition) return `Unknown managed MCP catalog entry: ${server.catalogId}.`;
    if (server.transport !== definition.transport || server.command !== definition.command || server.url !== definition.url) return "Managed MCP command/endpoint does not match the immutable catalog.";
    if (server.executionZone !== definition.executionZone) return "Managed MCP execution zone cannot be changed.";
  }
  return undefined;
}
