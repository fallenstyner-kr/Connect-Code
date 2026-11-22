/**
 * Per-tool, per-operation policy for the managed MCP servers.
 *
 * GUI_Plan 38 MCP-G06/G07 and GUI_Plan 39 P1-04. Before this, a stdio MCP
 * server carried one coarse `execute` permission and an HTTP one carried
 * `network`, so `read_file` and `move_file` on the same server were
 * indistinguishable — and a server that grew a new tool between releases got
 * that tool approved under the old blanket permission.
 *
 * Two rules make this a boundary rather than a description:
 *
 *   1. A tool that is not in the table cannot run. Not "runs with a warning" —
 *      `classifyMcpCall` throws `MCP_OPERATION_UNCLASSIFIED`. An upstream
 *      release that adds `browser_file_upload` therefore fails closed instead
 *      of inheriting the browsing grant.
 *   2. The path/origin fields of each tool are declared statically. A target
 *      extractor that guessed which argument was a path would miss the one the
 *      next release renames, and the authorizer would then approve a call whose
 *      real target it never saw.
 */

export type McpOperation = "read" | "create" | "update" | "delete" | "execute" | "navigate" | "upload" | "unknown";

export interface McpOperationPolicyV1 {
  serverId: string;
  toolName: string;
  operation: McpOperation;
  /** Argument names carrying a filesystem path, checked by the host before the call. */
  pathFields: readonly string[];
  /** Argument names carrying a URL or origin. */
  originFields: readonly string[];
  idempotency: "safe" | "keyed" | "unsafe";
  defaultDecision: "allow" | "ask" | "deny";
}

const policy = (
  serverId: string,
  toolName: string,
  operation: McpOperation,
  defaultDecision: McpOperationPolicyV1["defaultDecision"],
  extra: Partial<Pick<McpOperationPolicyV1, "pathFields" | "originFields" | "idempotency">> = {},
): McpOperationPolicyV1 => ({
  serverId,
  toolName,
  operation,
  pathFields: extra.pathFields ?? [],
  originFields: extra.originFields ?? [],
  idempotency: extra.idempotency ?? (operation === "read" ? "safe" : "unsafe"),
  defaultDecision,
});

/**
 * Filesystem MCP, read-only profile (GUI_Plan 38 §8.2).
 *
 * The upstream server ships write/edit/move/create tools. They are listed here
 * as explicit `deny` rather than omitted: omission would produce
 * `MCP_OPERATION_UNCLASSIFIED`, which reads as "the app is out of date", while
 * a deny says the mutation is routed to the native file tool's diff/checkpoint
 * flow on purpose.
 */
const FILESYSTEM: readonly McpOperationPolicyV1[] = [
  policy("filesystem", "read_file", "read", "allow", { pathFields: ["path"] }),
  policy("filesystem", "read_text_file", "read", "allow", { pathFields: ["path"] }),
  policy("filesystem", "read_media_file", "read", "allow", { pathFields: ["path"] }),
  policy("filesystem", "read_multiple_files", "read", "allow", { pathFields: ["paths"] }),
  policy("filesystem", "list_directory", "read", "allow", { pathFields: ["path"] }),
  policy("filesystem", "list_directory_with_sizes", "read", "allow", { pathFields: ["path"] }),
  policy("filesystem", "directory_tree", "read", "allow", { pathFields: ["path"] }),
  policy("filesystem", "search_files", "read", "allow", { pathFields: ["path"] }),
  policy("filesystem", "get_file_info", "read", "allow", { pathFields: ["path"] }),
  policy("filesystem", "list_allowed_directories", "read", "allow"),
  policy("filesystem", "write_file", "create", "deny", { pathFields: ["path"] }),
  policy("filesystem", "edit_file", "update", "deny", { pathFields: ["path"] }),
  policy("filesystem", "create_directory", "create", "deny", { pathFields: ["path"] }),
  policy("filesystem", "move_file", "update", "deny", { pathFields: ["source", "destination"] }),
];

/** Playwright MCP (GUI_Plan 38 §8.1). Login, upload and script evaluation are hard denies. */
const PLAYWRIGHT: readonly McpOperationPolicyV1[] = [
  policy("playwright", "browser_snapshot", "read", "allow"),
  policy("playwright", "browser_console_messages", "read", "allow"),
  policy("playwright", "browser_network_requests", "read", "allow"),
  policy("playwright", "browser_take_screenshot", "read", "ask"),
  policy("playwright", "browser_navigate", "navigate", "ask", { originFields: ["url"], idempotency: "keyed" }),
  policy("playwright", "browser_navigate_back", "navigate", "ask", { idempotency: "keyed" }),
  policy("playwright", "browser_click", "execute", "ask"),
  policy("playwright", "browser_type", "execute", "ask"),
  policy("playwright", "browser_select_option", "execute", "ask"),
  policy("playwright", "browser_press_key", "execute", "ask"),
  policy("playwright", "browser_wait_for", "read", "allow"),
  policy("playwright", "browser_file_upload", "upload", "deny", { pathFields: ["paths"] }),
  policy("playwright", "browser_evaluate", "execute", "deny"),
  policy("playwright", "browser_install", "execute", "deny"),
];

/** Context7 (GUI_Plan 38 §8.5). Both tools leave the machine, so neither is ever `allow`. */
const CONTEXT7: readonly McpOperationPolicyV1[] = [
  policy("context7", "resolve-library-id", "read", "ask", { idempotency: "safe" }),
  policy("context7", "get-library-docs", "read", "ask", { idempotency: "safe" }),
];

/** ImageSorcery (GUI_Plan 38 §8.6). `config` is a deny: it can re-enable telemetry and model download. */
const IMAGESORCERY: readonly McpOperationPolicyV1[] = [
  policy("imagesorcery", "get_metainfo", "read", "allow", { pathFields: ["input_path"] }),
  policy("imagesorcery", "crop", "create", "ask", { pathFields: ["input_path", "output_path"], idempotency: "keyed" }),
  policy("imagesorcery", "resize", "create", "ask", { pathFields: ["input_path", "output_path"], idempotency: "keyed" }),
  policy("imagesorcery", "rotate", "create", "ask", { pathFields: ["input_path", "output_path"], idempotency: "keyed" }),
  policy("imagesorcery", "blur", "create", "ask", { pathFields: ["input_path", "output_path"], idempotency: "keyed" }),
  policy("imagesorcery", "change_color", "create", "ask", { pathFields: ["input_path", "output_path"], idempotency: "keyed" }),
  policy("imagesorcery", "fill", "create", "ask", { pathFields: ["input_path", "output_path"], idempotency: "keyed" }),
  policy("imagesorcery", "overlay", "create", "ask", { pathFields: ["input_path", "overlay_path", "output_path"], idempotency: "keyed" }),
  policy("imagesorcery", "draw_texts", "create", "ask", { pathFields: ["input_path", "output_path"], idempotency: "keyed" }),
  policy("imagesorcery", "draw_arrows", "create", "ask", { pathFields: ["input_path", "output_path"], idempotency: "keyed" }),
  policy("imagesorcery", "draw_circles", "create", "ask", { pathFields: ["input_path", "output_path"], idempotency: "keyed" }),
  policy("imagesorcery", "draw_lines", "create", "ask", { pathFields: ["input_path", "output_path"], idempotency: "keyed" }),
  policy("imagesorcery", "draw_rectangles", "create", "ask", { pathFields: ["input_path", "output_path"], idempotency: "keyed" }),
  policy("imagesorcery", "ocr", "read", "ask", { pathFields: ["input_path"], idempotency: "safe" }),
  policy("imagesorcery", "detect", "read", "ask", { pathFields: ["input_path"], idempotency: "safe" }),
  policy("imagesorcery", "find", "read", "ask", { pathFields: ["input_path"], idempotency: "safe" }),
  policy("imagesorcery", "config", "update", "deny"),
];

/**
 * ComfyUI Image MCP (GUI_Plan 45 §4).
 *
 * `comfy_generate_image` is `create`, not `execute`: it writes files into the
 * workspace, and `execute` would file it beside shell and script tools whose
 * approval copy talks about running commands. It is `ask` because a run occupies
 * the GPU for minutes and leaves images on disk — cheap to approve, not free.
 *
 * No `pathFields`. The tool takes no path: the output directory is derived from
 * the workspace root inside the server, and `workflow` is a bare filename
 * resolved against one fixed directory. Declaring it as a path would tell the
 * authorizer to check a string that is not one, and the check would pass on a
 * value the server never uses as given.
 */
const COMFYUI_IMAGE: readonly McpOperationPolicyV1[] = [
  policy("comfyui-image", "comfy_status", "read", "allow"),
  policy("comfyui-image", "comfy_list_workflows", "read", "allow"),
  policy("comfyui-image", "comfy_generate_image", "create", "ask", { idempotency: "keyed" }),
  /*
   * Added with the tool it classifies, which is the lesson rather than the entry:
   * S3 shipped `comfy_generate_video` in the sidecar and its tests exercised the
   * server directly, so nothing observed that the bridge — the path the agent
   * actually takes — refused it as `MCP_OPERATION_UNCLASSIFIED`. The tool worked
   * everywhere except in use. `test/mcp-operation-policy.test.ts` now asserts the
   * inventory covers every tool a bundled sidecar advertises.
   */
  policy("comfyui-image", "comfy_generate_video", "create", "ask", { idempotency: "keyed" }),
];

/**
 * Office MCP (GUI_Plan 45 S5).
 *
 * The write tools carry `pathFields` so the authorizer sees the file that will
 * change, the same way ImageSorcery's output paths are declared. They are `ask`
 * rather than `deny` — unlike the filesystem server, where writes were routed to
 * the native tool's diff/checkpoint flow, here the *whole point* of the second
 * provider is that it writes Office documents; §3.1 records the user's decision
 * that both providers exist.
 *
 * Read is `allow`: opening a workbook the workspace already contains discloses
 * nothing the filesystem server would not.
 */
const OFFICE_EXCEL: readonly McpOperationPolicyV1[] = [
  policy("excel", "excel_describe_workbook", "read", "allow", { pathFields: ["path"] }),
  policy("excel", "excel_read_range", "read", "allow", { pathFields: ["path"] }),
  policy("excel", "excel_write_range", "update", "ask", { pathFields: ["path"], idempotency: "keyed" }),
];

const OFFICE_PPT: readonly McpOperationPolicyV1[] = [
  policy("ppt", "ppt_describe", "read", "allow", { pathFields: ["path"] }),
  policy("ppt", "ppt_read_text", "read", "allow", { pathFields: ["path"] }),
  policy("ppt", "ppt_add_slide", "update", "ask", { pathFields: ["path"], idempotency: "keyed" }),
];

export const MCP_OPERATION_POLICIES: readonly McpOperationPolicyV1[] = [
  ...FILESYSTEM,
  ...PLAYWRIGHT,
  ...CONTEXT7,
  ...IMAGESORCERY,
  ...COMFYUI_IMAGE,
  ...OFFICE_EXCEL,
  ...OFFICE_PPT,
];

const BY_KEY = new Map(MCP_OPERATION_POLICIES.map((entry) => [`${entry.serverId} ${entry.toolName}`, entry]));

export interface McpCallClassification {
  policy: McpOperationPolicyV1;
  /** Values pulled from the declared path fields, in declaration order. */
  paths: string[];
  /** Values pulled from the declared origin fields. */
  origins: string[];
}

export class McpPolicyError extends Error {
  constructor(readonly code: string, readonly serverId: string, readonly toolName: string) {
    // The message carries no argument values: a path or a URL here would end up
    // in a log line that the audit policy says must stay metadata-only.
    super(`${code}:${serverId}/${toolName}`);
    this.name = "McpPolicyError";
  }
}

/**
 * Resolves the policy for one call and extracts its declared targets.
 *
 * Throws rather than returning a default. A caller that forgot to handle an
 * "unknown" return value would run the call; a throw cannot be ignored by
 * accident.
 */
export function classifyMcpCall(serverId: string, toolName: string, input: unknown): McpCallClassification {
  const entry = BY_KEY.get(`${serverId} ${toolName}`);
  if (!entry) throw new McpPolicyError("MCP_OPERATION_UNCLASSIFIED", serverId, toolName);
  if (entry.defaultDecision === "deny") throw new McpPolicyError("MCP_OPERATION_DENIED", serverId, toolName);
  return {
    policy: entry,
    paths: collect(input, entry.pathFields),
    origins: collect(input, entry.originFields),
  };
}

/** Looks a policy up without enforcing it — for diagnostics and UI copy only. */
export function findMcpOperationPolicy(serverId: string, toolName: string): McpOperationPolicyV1 | undefined {
  return BY_KEY.get(`${serverId} ${toolName}`);
}

/**
 * The tool names this server is allowed to expose, in a stable order.
 *
 * The bridge tool hands this to the model (98회차 F98-3). Until it did, the
 * bridge's schema was `tool: { type: "string" }` — an unbounded name to guess at,
 * while the host held the exact list right here and refused everything else. The
 * model guessed `get_status`, was refused, guessed `get_models`, was refused, and
 * the run ended in RUN_TOOL_ERROR without ever reaching the server. Publishing the
 * list costs nothing: it is already the set `classifyMcpCall` will accept.
 *
 * Only meaningful for a catalog server. A custom server has no pinned inventory
 * (§11.2 starts those at "ask" instead), and this returns empty for it.
 */
export function pinnedToolNames(serverId: string): readonly string[] {
  return MCP_OPERATION_POLICIES
    .filter((entry) => entry.serverId === serverId)
    .map((entry) => entry.toolName)
    .sort();
}

/**
 * Compares a live `tools/list` result against the pinned inventory.
 *
 * A server that gained a tool since the release it was pinned at is reported
 * as drift, not merged: the new tool has no classification, and treating it as
 * benign is exactly the supply-chain step this table exists to stop.
 */
export function diffToolInventory(serverId: string, liveToolNames: readonly string[]): { unknown: string[]; missing: string[] } {
  const pinned = new Set(MCP_OPERATION_POLICIES.filter((entry) => entry.serverId === serverId).map((entry) => entry.toolName));
  const live = new Set(liveToolNames);
  return {
    unknown: [...live].filter((name) => !pinned.has(name)).sort(),
    missing: [...pinned].filter((name) => !live.has(name)).sort(),
  };
}

function collect(input: unknown, fields: readonly string[]): string[] {
  if (!input || typeof input !== "object" || fields.length === 0) return [];
  const record = input as Record<string, unknown>;
  const out: string[] = [];
  for (const field of fields) {
    const value = record[field];
    if (typeof value === "string") out.push(value);
    // A declared path field may legitimately hold an array (`paths`,
    // `read_multiple_files`). Anything else — a number, an object, a nested
    // array — is not a target this policy knows how to check, so it is dropped
    // here and the authorizer sees fewer targets than the call has. That is
    // only safe because an unrecognised shape also fails the caller's schema
    // validation before the call is dispatched.
    else if (Array.isArray(value)) for (const item of value) if (typeof item === "string") out.push(item);
  }
  return out;
}
