/**
 * Point the shipped MCP defaults at the bundled local sidecar (GUI_Plan 43 §12.3, G-08).
 *
 * The goal this serves: **MCP should run locally, in-process, over stdio** — no
 * network, no Node installation, no package download.
 *
 * Everything needed for that already exists. `resources/mcp/node/filesystem/server.cjs`
 * ships in the build, `McpSidecarRuntime` launches it using the host's own
 * runtime (Electron with `ELECTRON_RUN_AS_NODE`, or plain Node), and the catalog
 * entry preflights `ready`. What was missing is that the *shipped default
 * configuration* names `npx` instead:
 *
 * | | default config | catalog entry |
 * | --- | --- | --- |
 * | filesystem | `npx …` → `not-managed` | `ready`, in-process sidecar |
 *
 * So the local path was built and then never reached. `npx` also fetches from
 * the network on first run and needs Node on PATH — the two things the bundled
 * sidecar exists to avoid — and it is on `FORBIDDEN_MANAGED_LAUNCHERS`, so it
 * could never have been promoted to managed by any other route.
 *
 * ## The migration rule, and why it is this narrow
 *
 * Only an entry that is **byte-for-byte the shipped default** is migrated, and
 * only when the catalog entry it would become **actually preflights ready**.
 *
 * The first half protects the user's own configuration: someone who pointed the
 * filesystem server at a different package, or added arguments, meant it, and
 * §1.7's standing rule is that a custom server is never silently replaced.
 *
 * The second half prevents a regression that would otherwise be easy to ship.
 * The catalog's `playwright` entry has no bundled sidecar, so migrating an npx
 * playwright server to it would turn a server that works (via npx) into one that
 * reports `missing-sidecar`. Requiring `ready` means a migration can only ever
 * move a server from "needs the network" to "runs locally", never the reverse.
 */

import type { McpServerConfig } from "../../config/schema.js";
import { getBuiltinMcpDefinition } from "./BuiltinMcpCatalog.js";
import { preflightDefinition } from "./McpPreflight.js";

/**
 * The exact shipped defaults (`schema.ts` `createDefaultSettings`).
 *
 * Matched on id + command + args together. Comparing the whole signature is what
 * makes "the user has not touched this" a fact rather than a guess.
 */
const LEGACY_DEFAULTS: ReadonlyArray<{ id: string; command: string; args: readonly string[]; catalogId: string; requestTimeoutMs: number }> = [
  { id: "filesystem", command: "npx", args: ["-y", "@modelcontextprotocol/server-filesystem"], catalogId: "filesystem", requestTimeoutMs: 15000 },
  { id: "playwright", command: "npx", args: ["-y", "@playwright/mcp@latest"], catalogId: "playwright", requestTimeoutMs: 30000 },
];

function sameArgs(a: readonly string[] | undefined, b: readonly string[]): boolean {
  const left = a ?? [];
  return left.length === b.length && left.every((value, index) => value === b[index]);
}

/** True when `server` is an untouched shipped default with a locally-runnable replacement. */
function legacyDefaultFor(server: McpServerConfig) {
  return LEGACY_DEFAULTS.find((entry) =>
    entry.id === server.id && entry.command === server.command && sameArgs(server.args, entry.args));
}

function migrationTargetFor(server: McpServerConfig): string | undefined {
  // Already managed: nothing to migrate, and re-deriving would overwrite it.
  if (server.managed === true) return undefined;
  if (server.transport !== "stdio") return undefined;
  const legacy = legacyDefaultFor(server);
  if (!legacy) return undefined;
  const definition = getBuiltinMcpDefinition(legacy.catalogId);
  if (!definition) return undefined;
  // Only migrate toward something that can actually run here. A build without
  // the sidecar keeps the npx server, which at least works with a network.
  if (preflightDefinition(definition).status !== "ready") return undefined;
  return legacy.catalogId;
}

export interface McpMigrationResult {
  servers: McpServerConfig[];
  /** Ids that were promoted to the bundled local sidecar, for logging/UI. */
  migrated: string[];
}

/**
 * Replace untouched `npx` defaults with their bundled local-sidecar equivalents.
 *
 * Pure and total: a list with nothing to migrate comes back unchanged (same
 * order, same objects' values), so this is safe to run on every settings load.
 */
export function migrateLegacyMcpDefaults(servers: readonly McpServerConfig[]): McpMigrationResult {
  const migrated: string[] = [];
  const result = servers.map((server) => {
    const catalogId = migrationTargetFor(server);
    if (!catalogId) return server;
    const definition = getBuiltinMcpDefinition(catalogId);
    if (!definition) return server;
    migrated.push(server.id);
    return {
      ...definition,
      /*
       * The user's own switches survive the promotion: whether the server is on,
       * and how long they are willing to wait for it.
       *
       * "Their own" means *different from the shipped default*. Carrying the
       * shipped value over was carrying a default, not a choice — and it pinned
       * the promoted playwright entry at the npx-era 30 s, below what its own
       * tools take (감사 F1). A timeout the user actually changed still wins.
       */
      enabled: server.enabled,
      ...(server.requestTimeoutMs !== undefined && server.requestTimeoutMs !== legacyDefaultFor(server)?.requestTimeoutMs
        ? { requestTimeoutMs: server.requestTimeoutMs }
        : {}),
    };
  });
  return { servers: result, migrated };
}
