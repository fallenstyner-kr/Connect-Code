import type { McpServerConfig } from "../../config/schema.js";

/**
 * A sidecar that ships inside the installation (GUI_Plan 42 L0-2, L1).
 *
 * `entry` is relative to the bundled-resource root, never absolute: the same
 * catalog is read from a source checkout, a packaged app, and the CLI, and each
 * of those puts the resource root somewhere different.
 *
 * `sha256` is what makes the entry a *pinned* artifact rather than a path. A
 * definition without it still runs, which is what lets a development build work
 * before the prepare script has recorded a digest; a release build is required
 * to carry one (`verify:release-assets`).
 */
export interface BuiltinMcpSidecar {
  /**
   * Which bundled runtime executes this sidecar.
   *
   * `node` runs on the host's own runtime — Electron with `ELECTRON_RUN_AS_NODE`,
   * or plain Node — so nothing extra ships for it. `python` requires an embedded
   * interpreter in the bundle and is therefore a packaging decision, not just a
   * catalog entry: `McpSidecarRuntime` reports `runtime-unavailable` for a python
   * sidecar until that interpreter exists, rather than falling back to a `PATH`
   * lookup that would run whatever `python` happens to mean on the user's machine.
   */
  kind: "node" | "python";
  /** Path under the resource root, e.g. `node/filesystem/server.cjs`. */
  entry: string;
  /** Arguments the sidecar always receives, before any per-server arguments. */
  args?: string[];
  /** Hex SHA-256 of the entry file, recorded by `scripts/prepare-builtin-mcp.mjs`. */
  sha256?: string;
  /**
   * How this sidecar runs inside the host process, if it can.
   *
   * Some form of this is required for the packaged desktop app: `RunAsNode:
   * false` is fused into the shipped binary, so no bundled script can be spawned
   * as a child there and a Windows install has no other Node runtime to borrow.
   * The child-process form above is still used where a real Node interpreter
   * exists (the CLI).
   *
   * The two values are not interchangeable, and the difference decides whether a
   * source checkout with no `resources/mcp` can run the server:
   *
   * - `host-bundle` — the server's own module is compiled into the host. It runs
   *   with or without the packaged artifact, which is why a development build
   *   works before `npm run mcp:prepare` has ever run.
   * - `packaged-artifact` — the host loads the built `.cjs` from `resources/mcp`
   *   at run time (`McpPackagedSidecar`). Required for `playwright`, whose
   *   static import would drag `playwright-core` into the Electron main bundle
   *   and fail the build. Without the artifact there is nothing to load, so
   *   preflight reports `missing-sidecar` rather than a readiness it has not got.
   */
  inProcess?: "host-bundle" | "packaged-artifact";
}

export interface BuiltinMcpDefinition extends McpServerConfig {
  managed: true;
  catalogId: string;
  executionZone: "confidential-local" | "internet-isolated";
  source: string;
  version: string;
  license: string;
  policy: NonNullable<McpServerConfig["policy"]>;
  /**
   * Absent for entries this build cannot run locally — an external HTTP service,
   * or a sidecar whose packaging is still GUI_Plan 38 scope. Preflight reports
   * those rather than falling back to a `PATH` lookup.
   */
  sidecar?: BuiltinMcpSidecar;
}

/**
 * Immutable release catalog. Packaging supplies the declared sidecars.
 *
 * The PowerPoint and Excel entries were removed when Office export moved in
 * process (GUI_Plan 40). They named `connect-mcp-ppt` / `connect-mcp-excel`, commands
 * no packaging step ever produced, so anything that resolved them would have
 * run whatever happened to answer to that name on `PATH` — and the export they
 * backed now needs no external process at all.
 *
 * `requestTimeoutMs` on a catalog row is the transport's **idle** window, and it
 * belongs here because only the catalog knows what its server can take (감사 F1).
 *
 * Without it a managed entry falls back to `defaultRequestTimeoutMs` (15 s), and
 * a server was killed while working normally: ComfyUI generates for minutes,
 * `browser_wait_for` waits up to 120 s. The deadline resets on
 * `notifications/progress`, so a server that reports — ComfyUI does, every
 * second, including while queued — needs only a window wider than its reporting
 * interval. One that does not report needs a window wider than its longest
 * single operation, which is why `playwright` carries the largest number here
 * and `filesystem` carries none at all.
 */
export const BUILTIN_MCP_CATALOG: readonly BuiltinMcpDefinition[] = [
  /*
   * Browser automation (GUI_Plan 45 S4).
   *
   * `source` changed from `microsoft/playwright-mcp` to this repo when the
   * sidecar was built: the tool *names* still match upstream so the pinned
   * `McpCapabilityPolicy` inventory applies unchanged, but the implementation is
   * first-party — upstream ships the three tools that policy denies
   * (`browser_file_upload`, `browser_evaluate`, `browser_install`), and here they
   * do not exist to be re-enabled. `playwright-core` is bundled as the engine,
   * hence the dual licence.
   *
   * No browser ships with it. `BrowserExecutable` drives a Chromium-family
   * browser the machine already has, which is why this is the one sidecar whose
   * readiness still depends on something outside the installation.
   */
  { id: "playwright", catalogId: "playwright", label: "Playwright MCP (브라우저)", transport: "stdio", command: "connect-mcp-playwright", args: [], enabled: true, requestTimeoutMs: 180000, managed: true, executionZone: "internet-isolated", source: "connect-code/local-browser-mcp", version: "1.0.0", license: "MIT AND Apache-2.0", policy: { network: "remote", allowUploads: false, allowExternalUrls: true, telemetryDisabled: true }, sidecar: { kind: "node", entry: "node/playwright/lib/server.cjs", inProcess: "packaged-artifact" } },
  // The one entry this build actually ships. Read-only by construction rather
  // than by configuration: the sidecar implements no write tool at all, so the
  // GUI_Plan 38 §2.3 boundary ("쓰기가 필요하면 기존 native file tool이
  // diff/checkpoint/승인 경계에서 수행한다") cannot be lost to a settings edit.
  { id: "filesystem", catalogId: "filesystem", label: "Filesystem MCP", transport: "stdio", command: "connect-mcp-filesystem", args: [], enabled: true, managed: true, executionZone: "confidential-local", source: "connect-code/local-filesystem-mcp", version: "1.0.0", license: "MIT", policy: { readOnly: true, network: "none", telemetryDisabled: true }, sidecar: { kind: "node", entry: "node/filesystem/server.cjs", inProcess: "host-bundle" } },
  { id: "context7", catalogId: "context7", label: "Context7 MCP", transport: "http", url: "https://context7.com/mcp", enabled: true, managed: true, executionZone: "internet-isolated", source: "context7", version: "pinned-endpoint", license: "unknown", policy: { network: "remote", telemetryDisabled: true } },
  { id: "imagesorcery", catalogId: "imagesorcery", label: "ImageSorcery MCP", transport: "stdio", command: "connect-mcp-imagesorcery", args: [], enabled: true, managed: true, executionZone: "confidential-local", source: "sunriseapps/imagesorcery-mcp", version: "pinned-sidecar", license: "MIT", policy: { network: "none", allowUploads: false, telemetryDisabled: true } },
  /*
   * The first bundled server that opens a socket (GUI_Plan 45 §4).
   *
   * `network: "local"` rather than `"none"` because it does talk HTTP, and
   * rather than `"remote"` because `resolveComfyUiEndpoint` refuses anything
   * that is not this machine. The zone stays `confidential-local`: a prompt and
   * the image made from it never leave the host, which is the whole point of
   * driving a local GPU instead of a hosted image API.
   *
   * Separate from `imagesorcery` rather than replacing it. They share the word
   * "image" and nothing else — ImageSorcery is local computer-vision editing of
   * files that already exist, this generates new ones on the GPU — and folding
   * them together would have retired a catalog entry whose tools are already
   * classified in `McpCapabilityPolicy`.
   */
  { id: "comfyui-image", catalogId: "comfyui-image", label: "ComfyUI MCP (이미지·영상)", transport: "stdio", command: "connect-mcp-comfyui-image", args: [], enabled: true, requestTimeoutMs: 60000, managed: true, executionZone: "confidential-local", source: "connect-code/local-comfyui-mcp", version: "1.0.0", license: "MIT", policy: { network: "local", allowUploads: false, allowExternalUrls: false, telemetryDisabled: true }, sidecar: { kind: "node", entry: "node/comfyui-image/server.cjs", inProcess: "host-bundle" } },
  /*
   * Office (GUI_Plan 45 S5). Two entries, one script.
   *
   * They must be two catalog entries because `NATIVE_COVERED_CATALOG_IDS` maps
   * `excel` and `ppt` to separate `ToolDomain`s — that is what lets
   * `tools.preferNative` give one domain to the in-process implementation and
   * the other to MCP. They need not be two files: `--domain` decides which tools
   * the process advertises, and everything below that is the same boundary code.
   *
   * `kind: "python"` means these are the first entries whose readiness depends on
   * a vendored interpreter. Where it is absent — every non-Windows build, and any
   * build that skipped `npm run mcp:python` — preflight reports
   * `runtime-unavailable`, which is true rather than a downgrade.
   */
  { id: "excel", catalogId: "excel", label: "Excel MCP (python)", transport: "stdio", command: "connect-mcp-excel", args: [], enabled: true, requestTimeoutMs: 60000, managed: true, executionZone: "confidential-local", source: "connect-code/local-office-mcp", version: "1.0.0", license: "MIT", policy: { readOnly: false, network: "none", allowUploads: false, telemetryDisabled: true }, sidecar: { kind: "python", entry: "python/office/server.py", args: ["--domain", "excel"] } },
  { id: "ppt", catalogId: "ppt", label: "PowerPoint MCP (python)", transport: "stdio", command: "connect-mcp-ppt", args: [], enabled: true, requestTimeoutMs: 60000, managed: true, executionZone: "confidential-local", source: "connect-code/local-office-mcp", version: "1.0.0", license: "MIT", policy: { readOnly: false, network: "none", allowUploads: false, telemetryDisabled: true }, sidecar: { kind: "python", entry: "python/office/server.py", args: ["--domain", "ppt"] } },
];

export function getBuiltinMcpDefinition(id: string): BuiltinMcpDefinition | undefined {
  return BUILTIN_MCP_CATALOG.find((definition) => definition.id === id);
}

export function isBuiltinMcpServer(server: McpServerConfig): boolean {
  return server.managed === true && !!server.catalogId && !!getBuiltinMcpDefinition(server.catalogId);
}
