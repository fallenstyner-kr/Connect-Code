export type JsonSchema = Record<string, unknown>;
export type ToolPermissionRequirement = "read" | "write" | "execute" | "network" | "interactive" | "internal" | "write-light" | "execute-light";

/**
 * 이 등급의 도구는 **작업공간을 바꿀 수 있다** (31회차 R31-1).
 *
 * `ConversationRuntime` 이 같은 판단을 자기 안에 두고 있었고, `ToolExecutor` 의 되돌리기
 * 추적기는 대신 **도구 이름 목록**을 썼다. 그래서 목록에 없는 쓰기 도구가 추적에서 통째로
 * 빠졌다 — 실측(2026-09-01): `excel_create` 가 `report.xlsx` 를 만들었는데 화면은
 * "파일 변경 없이 완료" 라고 말하고 되돌리기도 주지 않았다. 그 문장은 `deriveChangeSummary`
 * 가 "추적기가 지켜봤는데 아무것도 없었다" 로만 허용하는 유일한 안심이다.
 *
 * 등급은 도구가 스스로 선언하는 값이라, 새 도구가 생겨도 목록을 고칠 필요가 없다.
 * 판단이 한 곳에 있어야 두 곳이 갈리지 않는다.
 */
export function isMutatingPermission(permission: ToolPermissionRequirement | string | undefined): boolean {
  return permission === "write" || permission === "write-light"
    || permission === "execute" || permission === "execute-light";
}
/**
 * The execution profile for a runtime turn.
 *
 * Cowork profiles are deliberately distinct from ordinary coding turns.
 * `ToolVisibilityPolicy` and `ToolExecutor` both enforce their
 * domain-tools-only allowlist so a model handling a document or image task
 * cannot invoke shell, package-install, browser-computer, or generic file
 * mutation tools merely by naming them directly.
 */
/** `apply_agent_merge` 가 승인을 받지 못해 아무것도 하지 않았다는 결과 이유. `ToolExecutor` 가 이것으로 사람의 거부를 알아본다. */
export const AGENT_MERGE_NOT_APPROVED = "agent-merge-not-approved";

export type ToolRunPurpose =
  | "normal"
  | "plan-decomposition"
  | "plan-phase"
  | "ambiguity-gate"
  | "goal-iteration"
  | "cowork-document"
  | "cowork-image"
  | "cowork-mixed";

export interface ToolSpec {
  name: string;
  description: string;
  inputSchema: JsonSchema;
  permission: ToolPermissionRequirement;
  aliases?: string[];
  hostSupport: { vsix: boolean; cli: boolean };
  /**
   * 등록은 됐지만 이 런타임에서는 동작할 수 없는 도구의 사유 (2026-11-08 T1). 있으면 모델에게 보내는 목록(`providerVisibleSpecs`)에서 빠진다 —
   * 레지스트리 · 실행기 조회 · `tool_search` 는 그대로라 불리면 지금처럼 그 사유를 돌려준다. 예: LSP 브리지가 없는 호스트의 `lsp_*`(`lsp_unavailable`).
   */
  unavailableReason?: string;
}

export interface ToolImplementation {
  spec: ToolSpec;
  execute(input: unknown, context: ToolExecutionContext): Promise<ToolResult>;
}

/** 위임 병합 카드에 실을 내용. */
export interface AgentMergeApprovalRequest {
  reason: string;
  input: unknown;
}

export interface ToolExecutionContext {
  workspaceRoot: string;
  /**
   * 1.8.0 S5: this workspace's central data folder (`<data>/workspaces/<slug>-<key>`), computed by the resolver
   * (`WorkspaceDataPaths`) in `ToolExecutor` — never from tool input or settings. Only `connect-data:` reads use it
   * (`resolveReadablePath`); absent means those reads are refused.
   */
  workspaceDataDir?: string;
  runPurpose?: ToolRunPurpose;
  sessionId?: string;
  activeProfileId?: string;
  planStore?: import("../runtime/PlanStore.js").PlanStore;
  askUserQuestion?: import("./UserQuestion.js").UserQuestionHandler["askUserQuestion"];
  emit?: (event: import("../runtime/MessageTypes.js").RuntimeEvent) => void;
  runId?: string;
  /**
   * The id of this tool invocation (GUI_Plan 46 S5).
   *
   * `ToolExecutor.execute` has always received it; it was simply never handed to the tool. Tools use
   * it with `traceStep()` so the steps *inside* one call sort under that call in the execution log —
   * without it, a `trace` log is a flat list of steps with no way to tell which invocation each
   * belonged to. Purely observational: no tool changes behaviour based on it.
   */
  toolCallId?: string;
  /** Full settings used by tools that need profile/agent configuration (e.g. agent spawn). */
  settings?: import("../../config/schema.js").ConnectSettings;
  /** Secret store for tools that spawn sub-processes needing API keys. */
  secrets?: import("../../config/SecretStore.js").ApiKeyStore;
  /** Abort signal for cancellable tool operations (e.g. agent spawn). */
  abortSignal?: AbortSignal;
  /** PLAN · EDIT · MULTI-EDIT 에서만 있다: 위임 결과를 작업 폴더에 합치기 전에 사람에게 묻는다(2026-11-06 사용자 결정 3). 없으면 묻지 않는다(RUN · AUTO). */
  confirmAgentMerge?: (request: AgentMergeApprovalRequest) => Promise<{ approved: boolean; reason: string }>;
  /** Explicit CLI entry-point path for subagent workers (needed in VSIX where argv[1] is not cli.js). */
  cliPath?: string;
  /**
   * Plan 169 §5.3: the tool output gate's capture sink for this call. Present **only when `toolOutput.gate.enabled`** — without it a
   * tool behaves exactly as before (byte-identical results, D-14). Tools that produce more than they return (bash stdout/stderr, a
   * capped grep, a web body, an oversized MCP result) write the original here; the gate stores it after the result is settled.
   */
  artifactSink?: import("./output/ArtifactSink.js").ArtifactSink;
  /** Plan 169 §5.4: per-call `read_file` byte cap — present only when the gate is on (0/absent = no byte cap, the pre-gate behaviour). */
  readFileMaxBytes?: number;
}

export interface ToolResult {
  ok: boolean;
  content: unknown;
}

export const BASE_TOOL_SPECS: ToolSpec[] = [
  {
    name: "read_file",
    description: "Read a workspace file. Large files are returned in line-based chunks: when the response is truncated, the header reports the shown range and total line count — call again with offset=<next line> to read the next chunk. Use offset/limit to read a specific window.",
    inputSchema: {
      type: "object",
      required: ["path"],
      properties: {
        path: { type: "string" },
        offset: { type: "number", description: "1-based line number to start reading from. Use the next-line hint from a truncated response to page through a large file." },
        limit: { type: "number", description: "Max number of lines to return in this chunk. Defaults to 2000." },
      },
    },
    permission: "read",
    aliases: ["readFile"],
    hostSupport: { vsix: true, cli: true },
  },
  {
    name: "write_file",
    description: "Create or replace a workspace file.",
    inputSchema: { type: "object", required: ["path", "content"], properties: { path: { type: "string" }, content: { type: "string" } } },
    permission: "write",
    aliases: ["writeFile"],
    hostSupport: { vsix: true, cli: true },
  },
  {
    name: "edit_file",
    description: "Perform a targeted file edit. If the search text matches multiple locations, provide longer surrounding context to disambiguate, or pass replaceAll=true to replace every occurrence. For several edits to the SAME file in one call, pass `edits`: an ordered array of {search, replace, replaceAll?} — all edits are validated and applied atomically (if any one fails, none are applied and the file is left unchanged). Build `search` verbatim from a fresh read_file of those exact lines (use offset/limit around them) — not from grep results, partial shell output or memory; after your own earlier edit to the same region, re-read it first. Line-ending differences (CRLF vs LF) are tolerated only as a fallback when the exact text is not found; with replaceAll in a file whose line endings are mixed, only the copies that match with one line-ending style are replaced (if the exact text is found, copies with the other line-ending style are left unchanged). An edit whose search is gone but whose (multi-line, non-trivial) replace text was already present before this call, at the place the search used to be, is reported as alreadyApplied instead of failing.",
    inputSchema: {
      type: "object",
      required: ["path"],
      properties: {
        path: { type: "string" },
        search: { type: "string" },
        replace: { type: "string" },
        replaceAll: { type: "boolean" },
        edits: {
          type: "array",
          items: { type: "object", required: ["search", "replace"], properties: { search: { type: "string" }, replace: { type: "string" }, replaceAll: { type: "boolean" } } },
          description: "Batch form: an ordered list of {search, replace, replaceAll?} edits applied all-or-nothing. Use this instead of search/replace when making multiple changes to the same file in one call.",
        },
      },
    },
    permission: "write",
    aliases: ["edit"],
    hostSupport: { vsix: true, cli: true },
  },
  {
    name: "patch_file",
    description: "Apply a unified patch.",
    inputSchema: { type: "object", required: ["patch"], properties: { patch: { type: "string" } } },
    permission: "write",
    hostSupport: { vsix: true, cli: true },
  },
  {
    name: "glob",
    description: "List workspace files by substring or glob pattern. Results are paginated: when the response has truncated=true, call again with offset=nextOffset to read the next page. Page size is configurable via settings.tools.glob.maxResults or the optional limit input.",
    inputSchema: {
      type: "object",
      properties: {
        pattern: { type: "string" },
        offset: { type: "number", description: "Number of leading (sorted) matches to skip — use the nextOffset from a previous truncated response to page through all files." },
        limit: { type: "number", description: "Max paths to return in this page. Defaults to the configured tools.glob.maxResults (1000)." },
      },
    },
    permission: "read",
    hostSupport: { vsix: true, cli: true },
  },
  {
    name: "grep",
    description: "Search text in workspace files.",
    inputSchema: { type: "object", required: ["pattern"], properties: { pattern: { type: "string" } } },
    permission: "read",
    hostSupport: { vsix: true, cli: true },
  },
  {
    name: "bash",
    description: "Run a shell command. Optional 'timeout' (seconds, 10-600) overrides the default for a single long-running command (e.g. a full test suite) instead of the command being killed at the default.",
    inputSchema: {
      type: "object",
      required: ["command"],
      properties: {
        command: { type: "string" },
        timeout: { type: "number", description: "Timeout in seconds for this command (10-600). Overrides the configured default." },
      },
    },
    permission: "execute",
    aliases: ["shell"],
    hostSupport: { vsix: true, cli: true },
  },
  {
    name: "todo_write",
    description: "Update the task list.",
    inputSchema: { type: "object", required: ["items"], properties: { items: { type: "array" } } },
    permission: "write-light",
    aliases: ["todoWrite"],
    hostSupport: { vsix: true, cli: true },
  },
  {
    name: "ask_user_question",
    description: "Ask the user for a required decision.",
    inputSchema: { type: "object", required: ["question"], properties: { question: { type: "string" }, choices: { type: "array", items: { type: "string" } }, defaultAnswer: { type: "string" } } },
    permission: "interactive",
    aliases: ["askUserQuestion"],
    hostSupport: { vsix: true, cli: true },
  },
];
