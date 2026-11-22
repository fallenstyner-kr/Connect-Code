import type { ToolImplementation, ToolSpec } from "../../specs.js";
import type { LspAdapter } from "./LspAdapter.js";
import { LspDegradedAdapter } from "./LspDegradedAdapter.js";

const LSP_UNAVAILABLE = { ok: false as const, reason: "lsp_unavailable", suggestion: "LSP tools require the Connect-Code VS Code extension." };

const LSP_SPECS: ToolSpec[] = [
  {
    name: "lsp_diagnostics",
    description: "Get language diagnostics (errors/warnings) for a file or the whole workspace.",
    inputSchema: { type: "object", properties: { uri: { type: "string", description: "File URI (omit for workspace-wide)" } } },
    permission: "read",
    hostSupport: { vsix: true, cli: false },
  },
  {
    name: "lsp_goto_definition",
    description: "Find the definition location(s) of a symbol at a given position.",
    inputSchema: { type: "object", required: ["uri", "line", "character"], properties: { uri: { type: "string" }, line: { type: "number" }, character: { type: "number" } } },
    permission: "read",
    hostSupport: { vsix: true, cli: false },
  },
  {
    name: "lsp_find_references",
    description: "Find all references to the symbol at the given position.",
    inputSchema: { type: "object", required: ["uri", "line", "character"], properties: { uri: { type: "string" }, line: { type: "number" }, character: { type: "number" } } },
    permission: "read",
    hostSupport: { vsix: true, cli: false },
  },
  {
    name: "lsp_symbols",
    description: "List all symbols (functions, classes, variables) in a file.",
    inputSchema: { type: "object", required: ["uri"], properties: { uri: { type: "string" } } },
    permission: "read",
    hostSupport: { vsix: true, cli: false },
  },
  {
    name: "lsp_prepare_rename",
    description: "Check if a symbol at the given position can be renamed and return its current name.",
    inputSchema: { type: "object", required: ["uri", "line", "character"], properties: { uri: { type: "string" }, line: { type: "number" }, character: { type: "number" } } },
    permission: "read",
    hostSupport: { vsix: true, cli: false },
  },
  {
    name: "lsp_rename",
    description: "Rename a symbol across the workspace. Returns the file edits to apply.",
    inputSchema: { type: "object", required: ["uri", "line", "character", "newName"], properties: { uri: { type: "string" }, line: { type: "number" }, character: { type: "number" }, newName: { type: "string" } } },
    permission: "write",
    hostSupport: { vsix: true, cli: false },
  },
];

function getInput(input: unknown): Record<string, unknown> {
  return (input && typeof input === "object" ? input : {}) as Record<string, unknown>;
}

export function createLspTools(adapter: LspAdapter = new LspDegradedAdapter()): ToolImplementation[] {
  /*
   * 브리지가 없는 호스트(어댑터를 주지 않은 CLI · VS2022, VS Code 의 단계 · 목표 런타임)에서는 모든 호출이 `lsp_unavailable` 로 끝난다 —
   * 모델에게는 광고하지 않는다 (2026-11-08 T1). 판정은 어댑터 자체다(설정이 아니다): 어댑터를 준 호스트(VS Code 본 실행, 데스크톱 독립
   * 서버)는 그대로다. 사본에 표시한다 — 같은 프로세스에서 어댑터가 있는 런타임과 없는 런타임이 정의 객체를 함께 쓴다.
   */
  const degraded = adapter instanceof LspDegradedAdapter;
  const specByName = Object.fromEntries(LSP_SPECS.map((s) => [s.name, degraded ? { ...s, unavailableReason: LSP_UNAVAILABLE.reason } : s]));

  async function safeRun<T>(fn: () => Promise<T>): Promise<{ ok: boolean; content: unknown }> {
    try {
      return { ok: true, content: await fn() };
    } catch (err) {
      const e = err as Record<string, unknown>;
      if (e?.reason === "lsp_unavailable") return { ok: false, content: LSP_UNAVAILABLE };
      return { ok: false, content: { error: err instanceof Error ? err.message : String(err) } };
    }
  }

  return [
    {
      spec: specByName["lsp_diagnostics"],
      async execute(input) {
        const args = getInput(input);
        return safeRun(() => adapter.getDiagnostics(typeof args.uri === "string" ? args.uri : undefined));
      },
    },
    {
      spec: specByName["lsp_goto_definition"],
      async execute(input) {
        const args = getInput(input);
        return safeRun(() => adapter.getDefinition(String(args.uri ?? ""), { line: Number(args.line ?? 0), character: Number(args.character ?? 0) }));
      },
    },
    {
      spec: specByName["lsp_find_references"],
      async execute(input) {
        const args = getInput(input);
        return safeRun(() => adapter.getReferences(String(args.uri ?? ""), { line: Number(args.line ?? 0), character: Number(args.character ?? 0) }));
      },
    },
    {
      spec: specByName["lsp_symbols"],
      async execute(input) {
        const args = getInput(input);
        return safeRun(() => adapter.getSymbols(String(args.uri ?? "")));
      },
    },
    {
      spec: specByName["lsp_prepare_rename"],
      async execute(input) {
        const args = getInput(input);
        return safeRun(() => adapter.prepareRename(String(args.uri ?? ""), { line: Number(args.line ?? 0), character: Number(args.character ?? 0) }));
      },
    },
    {
      spec: specByName["lsp_rename"],
      async execute(input) {
        const args = getInput(input);
        return safeRun(() => adapter.rename(String(args.uri ?? ""), { line: Number(args.line ?? 0), character: Number(args.character ?? 0) }, String(args.newName ?? "")));
      },
    },
  ];
}
