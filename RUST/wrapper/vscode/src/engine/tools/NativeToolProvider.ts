/**
 * Who serves a tool domain: the built-in (native) tools, or a managed MCP server.
 *
 * GUI_Plan 43 §12.3. The user-facing rule is one boolean — "use the built-in
 * tools instead of MCP" (`tools.preferNative`) — but three different places have
 * to act on it: the native tool factories (register or not), `createMcpBridgeTools`
 * (publish bridge tools or not), and the integrations panel (say which one is
 * live). If each interpreted the boolean itself they would drift, and the failure
 * mode is the worst kind: a domain served by *neither* provider, or by both at
 * once. So the decision is made here, once, by a pure function, and the three
 * call sites consume its result.
 *
 * Two exemptions are deliberate and permanent:
 *
 * - **Base tools are never suppressed.** `read_file`/`write_file`/`edit_file`/
 *   `patch_file`/`glob`/`grep` predate MCP and are the product core. With
 *   `preferNative=false` they still overlap an MCP filesystem server. That
 *   residual overlap is unresolvable and is recorded rather than papered over.
 * - **Custom MCP servers are never suppressed.** The user configured them by
 *   hand; that beats a global default. Domain attribution is by catalog id, which
 *   a custom server does not have, so suppressing one would also mean guessing.
 */
import type { McpServerConfig, ConnectSettings } from "../../config/schema.js";
import { getBuiltinMcpDefinition } from "../mcp/BuiltinMcpCatalog.js";
import { preflightMcpServer } from "../mcp/McpPreflight.js";

/** The four domains Plan 43 gives native tools to. */
export type ToolDomain = "filesystem" | "excel" | "ppt" | "browser";

export type EffectiveProvider =
  | { kind: "native"; reason: "mcp-disabled" | "native-preferred" | "mcp-unavailable" | "no-managed-server" | "no-provider" }
  | { kind: "managed-mcp"; serverId: string; reason: "mcp-preferred-ready" | "no-native-provider" };

/**
 * Catalog ids whose capability the native tools now cover.
 *
 * `playwright` stays listed even though Phase 4 removes it from the catalog: an
 * installation that still carries a *managed* playwright entry in its saved
 * settings must not end up publishing a bridge for it while `browser_*` is also
 * registered. A catalog id that no longer exists simply never matches.
 */
const NATIVE_COVERED_CATALOG_IDS: Readonly<Record<ToolDomain, readonly string[]>> = {
  filesystem: ["filesystem"],
  excel: ["excel"],
  ppt: ["ppt"],
  browser: ["playwright"],
};

/**
 * Whether this build actually implements the domain natively.
 *
 * The half of the decision that was missing. `preferNative` chooses between two
 * providers, and the code assumed both always exist — but `browser` never had a
 * native implementation: GUI_Plan 43 Phase 4 was planned and never started, and
 * `src/engine/tools/impls/browser` does not exist. So once GUI_Plan 45 S4 gave
 * the browser a working MCP sidecar, the default `preferNative: true` handed the
 * domain to nobody and the feature was invisible — measured: enabling MCP *and*
 * `tools.browser.enabled` produced zero browser tools.
 *
 * §1.7's rule is that a capability is never removed without a working
 * replacement. The existing guard enforced it in one direction only (MCP not
 * ready → keep native). This is the other direction.
 *
 * `test/native-tool-provider.test.ts` checks these flags against
 * `createRuntimeEnvironment`, so a domain declared native here without a factory
 * that registers it — or the reverse — fails rather than being believed.
 */
const NATIVE_IMPLEMENTED_DOMAINS: Readonly<Record<ToolDomain, boolean>> = {
  filesystem: true,
  excel: true,
  ppt: true,
  browser: false,
};

/** Domains this build serves with its own tools rather than an MCP server. */
export function hasNativeImplementation(domain: ToolDomain): boolean {
  return NATIVE_IMPLEMENTED_DOMAINS[domain];
}

/** Preflight outcome for one server, as far as this decision cares. */
export type ManagedServerReadiness = "ready" | "not-ready";

export interface ProviderResolutionInput {
  domain: ToolDomain;
  /** `tools.preferNative`. */
  preferNative: boolean;
  /** `integrations.mcp.enabled` — the parent gate. */
  mcpParentEnabled: boolean;
  /** The servers actually configured (post-merge, if a merge exists). */
  servers: readonly McpServerConfig[];
  /**
   * Readiness of a managed server, by server id. A server absent from this map is
   * treated as NOT ready — fail-closed, so an unknown state can never take a
   * capability away from the user by handing the domain to a server that cannot
   * answer.
   */
  readiness?: Readonly<Record<string, ManagedServerReadiness>>;
}

/**
 * True when `server` is a managed catalog server that covers `domain`.
 *
 * Both halves matter. `managed === true` with a real `catalogId` is what makes it
 * a canonical provider rather than something the user assembled; the domain match
 * is what makes it *this* domain's provider. A custom server that happens to run
 * the same upstream package fails the first half by design.
 */
function isManagedProviderFor(server: McpServerConfig, domain: ToolDomain): boolean {
  if (server.managed !== true || !server.catalogId) return false;
  if (!getBuiltinMcpDefinition(server.catalogId)) return false;
  return NATIVE_COVERED_CATALOG_IDS[domain].includes(server.catalogId);
}

/**
 * The single decision. Total over its inputs — every combination returns a
 * provider, and `native` is the answer whenever MCP cannot actually serve the
 * domain, so a capability is never removed without a working replacement.
 */
export function resolveEffectiveProvider(input: ProviderResolutionInput): EffectiveProvider {
  // The parent gate wins outright: with MCP off there is no conflict to resolve.
  if (!input.mcpParentEnabled) return { kind: "native", reason: "mcp-disabled" };

  const candidate = input.servers.find((server) => server.enabled !== false && isManagedProviderFor(server, input.domain));
  if (!candidate) return { kind: "native", reason: "no-managed-server" };

  const native = hasNativeImplementation(input.domain);
  // `preferNative` can only prefer something that exists. Where it does not, the
  // preference has nothing to express and the ready MCP server takes the domain
  // — otherwise the setting silently deletes the capability, which is the same
  // failure the readiness check below prevents from the other side.
  if (input.preferNative && native) return { kind: "native", reason: "native-preferred" };

  // Only a READY server may take the domain. Handing it to one that failed
  // preflight would silently delete the capability, which §1.7 forbids.
  const readiness = input.readiness?.[candidate.id] ?? "not-ready";
  if (readiness !== "ready") {
    // With no native implementation either, nothing serves this domain. Said
    // plainly rather than reported as "native", so a caller and a diagnostic can
    // tell "the built-in tools handle it" from "nobody does".
    return { kind: "native", reason: native ? "mcp-unavailable" : "no-provider" };
  }
  return { kind: "managed-mcp", serverId: candidate.id, reason: native ? "mcp-preferred-ready" : "no-native-provider" };
}

/** Convenience for the native factories: "should I register this group?" */
export function shouldRegisterNativeTools(input: ProviderResolutionInput): boolean {
  return resolveEffectiveProvider(input).kind === "native";
}

/**
 * Readiness for every configured managed server, computed without starting one.
 *
 * `preflightMcpServer` is synchronous and answers exactly the question the
 * decision needs — can this server start — which is what makes the registration
 * path able to honor "a not-ready server does not take the domain" without an
 * await. Anything other than `ready` (missing sidecar, hash mismatch, forbidden
 * launcher, untrusted workspace) counts as not ready, so an unknown state can
 * only ever keep the native tools, never remove them.
 */
export function managedServerReadiness(
  servers: readonly McpServerConfig[],
  options: { workspaceTrusted?: boolean } = {},
): Record<string, ManagedServerReadiness> {
  const readiness: Record<string, ManagedServerReadiness> = {};
  for (const server of servers) {
    readiness[server.id] = preflightMcpServer(server, options).status === "ready" ? "ready" : "not-ready";
  }
  return readiness;
}

/**
 * The decision as the runtime asks it: from live settings, for one domain.
 *
 * Every caller in the product goes through this rather than assembling the input
 * itself, so `preferNative`, the MCP parent gate, the server list and readiness
 * are always read from the same place in the same way.
 */
export function resolveProviderForSettings(
  domain: ToolDomain,
  settings: ConnectSettings,
  options: { workspaceTrusted?: boolean } = {},
): EffectiveProvider {
  const servers = settings.integrations.mcp.servers;
  return resolveEffectiveProvider({
    domain,
    preferNative: settings.tools.preferNative,
    mcpParentEnabled: settings.integrations.mcp.enabled,
    servers,
    readiness: managedServerReadiness(servers, options),
  });
}

/** `isSupersededByNative`, read from live settings. Used by the MCP bridge choke point. */
export function isSupersededByNativeForSettings(
  server: McpServerConfig,
  settings: ConnectSettings,
  options: { workspaceTrusted?: boolean } = {},
): boolean {
  const servers = settings.integrations.mcp.servers;
  return isSupersededByNative(server, {
    preferNative: settings.tools.preferNative,
    mcpParentEnabled: settings.integrations.mcp.enabled,
    servers,
    readiness: managedServerReadiness(servers, options),
  });
}

/**
 * Which domain a managed server belongs to, or `undefined` for a custom server or
 * a managed one outside the four domains. Used by `createMcpBridgeTools` to ask
 * the resolver the right question, and by the inventory to label the card.
 */
export function domainForManagedServer(server: McpServerConfig): ToolDomain | undefined {
  if (server.managed !== true || !server.catalogId) return undefined;
  if (!getBuiltinMcpDefinition(server.catalogId)) return undefined;
  for (const domain of Object.keys(NATIVE_COVERED_CATALOG_IDS) as ToolDomain[]) {
    if (NATIVE_COVERED_CATALOG_IDS[domain].includes(server.catalogId)) return domain;
  }
  return undefined;
}

/**
 * True when this server must not publish bridge tools because the native tools
 * are serving its domain. The mirror image of `shouldRegisterNativeTools`, taken
 * from the same function so the two can never both say yes.
 */
export function isSupersededByNative(
  server: McpServerConfig,
  options: { preferNative: boolean; mcpParentEnabled: boolean; servers: readonly McpServerConfig[]; readiness?: Readonly<Record<string, ManagedServerReadiness>> },
): boolean {
  const domain = domainForManagedServer(server);
  if (!domain) return false;
  const decision = resolveEffectiveProvider({ domain, ...options });
  return decision.kind === "native" && decision.reason === "native-preferred";
}
