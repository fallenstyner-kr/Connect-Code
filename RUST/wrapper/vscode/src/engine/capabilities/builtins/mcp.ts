import type { ToolCapabilityManifestV1 } from "../types.js";

/**
 * `maxDurationMs` is a parameter because two of these servers take longer than
 * any default worth having (GUI_Plan 45 감사 F5).
 *
 * Two minutes was written once and applied to everything. It is right for a
 * filesystem read and false for a ComfyUI generation, which caps *itself* at
 * thirty; a manifest that states a bound the server openly exceeds is a claim
 * the router would act on. Dormant while managed MCP capabilities stay
 * unavailable to Cowork (see `test/mcp-reachability.test.ts`), and wrong the
 * moment that changes — which is the reason to fix it now rather than then.
 */
const base = (id: string, toolName: string, title: string, description: string, family: ToolCapabilityManifestV1["routing"]["family"], zone: ToolCapabilityManifestV1["runtime"]["executionZone"], network: ToolCapabilityManifestV1["risk"]["network"], access: ToolCapabilityManifestV1["risk"]["access"], source: string, version: string, maxDurationMs = 120_000): ToolCapabilityManifestV1 => ({
  schemaVersion: 1, id, toolName, version: 1, title, description,
  availability: { status: "beta", surfaces: ["code", "cowork"], platforms: ["windows", "macos", "linux"], featureFlag: `mcp.${id}`, workspaceRequired: true, trustedWorkspaceRequired: true },
  scope: { kind: family === "browser" ? "external-service" : "workspace", remoteAllowed: network === "remote", crossProjectAllowed: false, pathPolicy: family === "file" ? "workspace-read" : "none" },
  risk: { access, network, secretExposure: network === "remote" ? "possible" : "none", reversibility: access === "read" ? "reversible" : "proposal-only", userDataImpact: access === "read" ? "bounded" : "material", externalSideEffect: access !== "read" },
  runtime: { adapter: "mcp", executionZone: zone, executableRequired: true, healthCheckRequired: true, supportsCancellation: true, cancellationAckRequired: true, maxDurationMs, maxResultBytes: 262_144, idempotency: access === "read" ? "safe" : "keyed" },
  approval: { required: access === "read" && network === "none" ? "risk-based" : "always", persistentAllowed: false, externalTransferApproval: network === "remote" ? "explicit" : "none", destructiveConfirmation: access === "read" ? "none" : "typed-target" },
  // 0–5 integers (GUI_Plan 39 §10.2); the validator rejects anything outside
  // that range. Managed MCP sits below the native tools on purpose: it needs a
  // sidecar, a health check and a per-operation approval that native does not.
  routing: { family, priority: family === "file" ? 60 : 40, accuracy: 4, determinism: family === "browser" ? 2 : 4, cancellability: 4, auditability: 4, exfiltrationRisk: network === "remote" ? 5 : 0, irreversibility: access === "read" ? 0 : 3 },
  audit: { recordInvocation: true, recordTargetDigest: true, recordResultDigest: true, contentLogging: network === "remote" ? "redacted" : "metadata-only", retentionClass: "run" },
  integration: { kind: "builtin-mcp", serverId: id, source, version, zonePolicy: zone },
});

/**
 * Managed MCP servers.
 *
 * PowerPoint and Excel were removed here when Office export moved in process
 * (GUI_Plan 40), and they are back — with a different meaning. GUI_Plan 45 §3.1
 * records the user's decision (2026-08-08) that the native implementation and a
 * Python MCP server both exist and `tools.preferNative` chooses between them.
 *
 * The GUI_Plan 40 reasoning still holds and is why these rows are *not* what was
 * deleted: a manifest saying `executableRequired: true` must describe something
 * that really does depend on a sidecar. It now does — these need the vendored
 * CPython runtime, and where it is absent (every non-Windows build) preflight
 * says `runtime-unavailable`. What 40 forbade was making an always-available
 * feature look conditional; the always-available feature is the native path,
 * which has no manifest here and is unaffected.
 */
export const BUILTIN_MCP_CAPABILITIES: readonly ToolCapabilityManifestV1[] = [
  // `interactive` and `internet-isolated`: this drives a real browser at real
  // sites. `source` is this repo, not upstream — the tool names match
  // `microsoft/playwright-mcp` so the pinned policy applies, but the
  // implementation is `src/sidecars/playwright/server.ts` and claiming otherwise
  // would misattribute what ships (GUI_Plan 45 S4).
  base("playwright", "mcp_playwright_call", "Playwright MCP", "Browser DOM automation in an isolated internet zone.", "browser", "internet-isolated", "remote", "interactive", "connect-code/local-browser-mcp", "1.0.0", 300_000),
  /*
   * `artifact` with the same derived shape as ImageSorcery, deliberately.
   *
   * These take a workspace path and two of them write one, so `pathPolicy:
   * "workspace-write"` was tried first — and `validateCapabilityManifest`
   * refused it with `CAPABILITY_MANIFEST_PROPOSAL_CANNOT_WRITE_WORKSPACE`,
   * because `base` derives `reversibility: "proposal-only"` for every non-read
   * managed server. The validator is right that the pair contradicts. The
   * mismatch it exposes — managed MCP writes are modelled as proposals while
   * ImageSorcery and these actually write files — is a gap in the manifest
   * model, not something to settle by making one row an exception.
   */
  base("excel", "mcp_excel_call", "Excel MCP", "Reads and writes .xlsx workbooks through the bundled Python runtime.", "artifact", "confidential-local", "none", "write", "connect-code/local-office-mcp", "1.0.0"),
  base("ppt", "mcp_ppt_call", "PowerPoint MCP", "Reads .pptx decks and appends slides through the bundled Python runtime.", "artifact", "confidential-local", "none", "write", "connect-code/local-office-mcp", "1.0.0"),
  base("filesystem", "mcp_filesystem_call", "Filesystem MCP", "Read-only workspace file operations with canonical root checks.", "file", "confidential-local", "none", "read", "modelcontextprotocol/server-filesystem", "pinned"),
  base("context7", "mcp_context7_call", "Context7 MCP", "Anonymized documentation lookup over the internet-only route.", "web", "internet-isolated", "remote", "read", "context7", "pinned"),
  base("imagesorcery", "mcp_imagesorcery_call", "ImageSorcery MCP", "Local image transforms with fixed models and network disabled.", "artifact", "confidential-local", "none", "write", "sunriseapps/imagesorcery-mcp", "pinned"),
  // `local` rather than `none`, which is what keeps this row honest: it is the
  // only manifest here that opens a socket. Every derivation in `base` that
  // keys off `remote` — remoteAllowed, secretExposure, exfiltrationRisk,
  // external-transfer approval — therefore stays at the safe value, because
  // `resolveComfyUiEndpoint` cannot produce an address off this machine.
  // `mcp_comfyui_image_call`, not `mcp_comfyui-image_call`: `mcpToolName`
  // replaces every non-word character, so the id's hyphen becomes an underscore
  // in the bridge tool name. The first catalog id to contain one, and
  // `mcp-capability-toolname-agreement` in the operation-policy test now pins it.
  base("comfyui-image", "mcp_comfyui_image_call", "ComfyUI Image MCP", "Image generation on a local ComfyUI backend over the loopback interface.", "artifact", "confidential-local", "local", "write", "connect-code/local-comfyui-mcp", "1.0.0", 30 * 60_000),
];
