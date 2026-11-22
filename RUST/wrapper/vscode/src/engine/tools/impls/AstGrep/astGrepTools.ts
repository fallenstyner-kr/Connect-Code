import type { ConnectSettings } from "../../../../config/schema.js";
import type { ToolImplementation, ToolSpec } from "../../specs.js";
import { AstGrepRunner } from "./AstGrepRunner.js";
import { workspacePath } from "../workspacePathGuard.js";

const AST_GREP_SPECS: ToolSpec[] = [
  {
    name: "ast_grep_search",
    description: "Search code using structural pattern matching (ast-grep). Finds code matching a syntactic pattern, ignoring formatting differences.",
    inputSchema: {
      type: "object",
      required: ["pattern"],
      properties: {
        pattern: { type: "string", description: "ast-grep pattern to match (e.g. 'console.log($A)')" },
        lang: { type: "string", description: "Language (e.g. ts, js, py, rust). Auto-detected if omitted." },
        paths: { type: "array", items: { type: "string" }, description: "Paths to search. Defaults to workspace root." },
      },
    },
    permission: "read",
    hostSupport: { vsix: true, cli: true },
  },
  {
    name: "ast_grep_preview",
    description: "Preview ast-grep rewrite matches without modifying files (dry-run, read-only).",
    inputSchema: {
      type: "object",
      required: ["pattern", "rewrite"],
      properties: {
        pattern: { type: "string", description: "ast-grep pattern to match" },
        rewrite: { type: "string", description: "Rewrite template to preview" },
        lang: { type: "string" },
        paths: { type: "array", items: { type: "string" } },
      },
    },
    permission: "read",
    hostSupport: { vsix: true, cli: true },
  },
  {
    name: "ast_grep_replace",
    description: "Replace code using structural pattern matching (ast-grep). Applies a rewrite pattern to all matches. Use ast_grep_preview for a read-only dry-run.",
    inputSchema: {
      type: "object",
      required: ["pattern", "rewrite"],
      properties: {
        pattern: { type: "string", description: "ast-grep pattern to match" },
        rewrite: { type: "string", description: "Rewrite template (e.g. 'logger.log($A)')" },
        lang: { type: "string" },
        paths: { type: "array", items: { type: "string" } },
      },
    },
    permission: "write",
    hostSupport: { vsix: true, cli: true },
  },
];

function getArgs(input: unknown): Record<string, unknown> {
  return (input && typeof input === "object" ? input : {}) as Record<string, unknown>;
}

/*
 * `paths` 는 ast-grep 의 argv 로 그대로 들어가고, replace 는 `--update-all` 로 돈다.
 * 검사하지 않으면 작업공간 **밖** 파일을 고칠 수 있다 — `write_file`/`edit_file` 이
 * `workspacePathGuard` 로 이미 막고 있는 바로 그 일이다. 한쪽만 막힌 채 남아 있었다
 * (AGENTS.md §9, 72회차).
 *
 * 검사는 **어휘적**이어야 한다(`workspacePath`). `realpath` 를 쓰면 `src/**` 같은 글롭과
 * 아직 없는 경로가 전부 막혀서 보안 수정이 기능 회귀가 된다. 어휘 검사만으로 `..` 과
 * 다른 드라이브를 포함한 절대경로가 걸린다.
 *
 * 읽기 쪽(`ast_grep_search`/`ast_grep_preview`)도 같이 막는다. `read_file` 은 이미 가드를
 * 지나므로, 검색만 밖을 읽을 수 있으면 그것 역시 한쪽만 고친 것이다.
 *
 * 해석된 절대경로가 아니라 **원래 문자열**을 돌려준다: ast-grep 은 `cwd` 를 작업공간
 * 루트로 받고 있어 상대경로가 그대로 동작하고, 글롭은 셸이 아니라 ast-grep 이 푼다.
 */
function containedPaths(workspaceRoot: string, value: unknown): string[] | undefined {
  if (!Array.isArray(value)) return undefined;
  const paths = value.filter((entry): entry is string => typeof entry === "string" && entry.length > 0);
  for (const entry of paths) workspacePath(workspaceRoot, entry);
  return paths.length > 0 ? paths : undefined;
}

export function createAstGrepTools(settings: ConnectSettings): ToolImplementation[] {
  const configuredPath = settings.tools.astGrep.binaryPath;
  const runner = new AstGrepRunner(configuredPath);
  const specByName = Object.fromEntries(AST_GREP_SPECS.map((s) => [s.name, s]));

  return [
    {
      spec: specByName["ast_grep_search"],
      async execute(input, context) {
        const args = getArgs(input);
        const result = await runner.search({
          pattern: String(args.pattern ?? ""),
          lang: typeof args.lang === "string" ? args.lang : undefined,
          paths: containedPaths(context.workspaceRoot, args.paths),
          cwd: context.workspaceRoot,
        });
        if (result.error && result.matches.length === 0) return { ok: false, content: { error: result.error } };
        return { ok: true, content: result };
      },
    },
    {
      spec: specByName["ast_grep_preview"],
      async execute(input, context) {
        const args = getArgs(input);
        const preview = await runner.search({
          pattern: String(args.pattern ?? ""),
          lang: typeof args.lang === "string" ? args.lang : undefined,
          paths: containedPaths(context.workspaceRoot, args.paths),
          cwd: context.workspaceRoot,
        });
        return preview.error && preview.matches.length === 0
          ? { ok: false, content: { error: preview.error } }
          : { ok: true, content: { dryRun: true, ...preview } };
      },
    },
    {
      spec: specByName["ast_grep_replace"],
      async execute(input, context) {
        const args = getArgs(input);
        const result = await runner.replace({
          pattern: String(args.pattern ?? ""),
          rewrite: String(args.rewrite ?? ""),
          lang: typeof args.lang === "string" ? args.lang : undefined,
          paths: containedPaths(context.workspaceRoot, args.paths),
          cwd: context.workspaceRoot,
        });
        return result.ok ? { ok: true, content: { message: "Replacement applied successfully." } } : { ok: false, content: { error: result.error } };
      },
    },
  ];
}
