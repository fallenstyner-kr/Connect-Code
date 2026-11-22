/**
 * Cowork Document Tools — 6 document domain tools for the agent.
 *
 * These tools are registered in ToolRegistry and exposed to the provider
 * when runPurpose is cowork-document or cowork-mixed.
 *
 * Tools:
 *   1. cowork_document_read_outline — read document outline (headings + structure)
 *   2. cowork_document_read_nodes — read specific nodes by ID
 *   3. cowork_document_search — search text in document
 *   4. cowork_document_create_proposal — create an AI proposal (no auto-apply)
 *   5. cowork_document_validate_proposal — validate a proposal against the doc
 *   6. cowork_document_render_preview — render a markdown preview of the doc
 *
 * MUST NOT import vscode, electron, or DOM APIs.
 * Reference: GUI_Plan/23-supplement... §4.1
 */

import type { ToolSpec, ToolImplementation, ToolResult, ToolExecutionContext } from "../../specs.js";
import type { CoworkDocumentV1, BlockNode, HeadingNode } from "../../../../cowork/contracts/document.js";
import { validateProposalAgainstDoc } from "../../../../cowork/business/DocumentProposalService.js";
import { documentToMarkdown } from "../../../../cowork/document/markdownProjection.js";
import { validateDocument } from "../../../../cowork/document/validator.js";
import type { JsonValue } from "../../../../cowork/contracts/common.js";

// ─── Tool Specs ───

/**
 * `projectId`, `artifactId` and `baseRevisionId` are supplied by the run, not by
 * the model — see `coworkContextDefaults.ts`. They stay in `properties` so a
 * model that does send one is still checked against the run's scope, but
 * requiring them cost a whole run when a small model could not echo them back
 * (`Report/cowork-document-ai-error-analysis-2026-08-07.md`).
 */
const RUN_SUPPLIED = {
  projectId: { type: "string", description: "Optional; the current project is used when omitted." },
  artifactId: { type: "string", description: "Optional; the artifact this task is working on is used when omitted." },
  baseRevisionId: { type: "string", description: "Optional; this run's base revision is used when omitted." },
} as const;

export const COWORK_DOCUMENT_TOOL_SPECS: ToolSpec[] = [
  {
    name: "cowork_document_read_outline",
    description: "Read the outline of a Cowork document artifact. Returns headings with their node IDs; when the document has no headings (including a new, empty document) it returns the top-level blocks instead, so there is always a node ID to anchor a proposal against.",
    inputSchema: {
      type: "object",
      required: [],
      properties: {
        projectId: RUN_SUPPLIED.projectId,
        artifactId: RUN_SUPPLIED.artifactId,
        revisionId: { type: "string", description: "Optional specific revision; defaults to HEAD." },
      },
    },
    permission: "read",
    hostSupport: { vsix: false, cli: false },
  },
  {
    name: "cowork_document_read_nodes",
    description: "Read specific nodes from a Cowork document by their node IDs. Returns the full node content.",
    inputSchema: {
      type: "object",
      required: ["nodeIds"],
      properties: {
        projectId: RUN_SUPPLIED.projectId,
        artifactId: RUN_SUPPLIED.artifactId,
        nodeIds: { type: "array", items: { type: "string" } },
        revisionId: { type: "string" },
      },
    },
    permission: "read",
    hostSupport: { vsix: false, cli: false },
  },
  {
    name: "cowork_document_search",
    description: "Search for text in a Cowork document. Returns matching node IDs and snippets.",
    inputSchema: {
      type: "object",
      required: ["query"],
      properties: {
        projectId: RUN_SUPPLIED.projectId,
        artifactId: RUN_SUPPLIED.artifactId,
        query: { type: "string" },
        revisionId: { type: "string" },
      },
    },
    permission: "read",
    hostSupport: { vsix: false, cli: false },
  },
  {
    name: "cowork_document_create_proposal",
    description: "Create an AI-generated document proposal (DocumentProposalV1). The proposal is NOT applied automatically — the user must review and approve it. The proposal contains patch operations against a base revision.",
    inputSchema: {
      type: "object",
      required: ["summary", "operations"],
      properties: {
        projectId: RUN_SUPPLIED.projectId,
        artifactId: RUN_SUPPLIED.artifactId,
        baseRevisionId: RUN_SUPPLIED.baseRevisionId,
        summary: { type: "string" },
        operations: { type: "array" },
        warnings: { type: "array", items: { type: "string" } },
      },
    },
    permission: "write",
    hostSupport: { vsix: false, cli: false },
  },
  {
    name: "cowork_document_validate_proposal",
    description: "Validate a document proposal against the current document state without applying it. Checks node references, attribute allowlist, and operation caps.",
    inputSchema: {
      type: "object",
      required: ["proposal"],
      properties: {
        projectId: RUN_SUPPLIED.projectId,
        artifactId: RUN_SUPPLIED.artifactId,
        proposal: { type: "object" },
      },
    },
    permission: "read",
    hostSupport: { vsix: false, cli: false },
  },
  {
    name: "cowork_document_render_preview",
    description: "Render a Markdown preview of a Cowork document. Returns the document as a Markdown string.",
    inputSchema: {
      type: "object",
      required: [],
      properties: {
        projectId: RUN_SUPPLIED.projectId,
        artifactId: RUN_SUPPLIED.artifactId,
        revisionId: { type: "string" },
      },
    },
    permission: "read",
    hostSupport: { vsix: false, cli: false },
  },
];

// ─── Tool Implementations ───

/**
 * Create document tool implementations.
 * Each tool receives a `coworkContext` from the ToolExecutionContext that provides
 * access to the CoworkOrchestrator and artifact repository.
 */
/** What a host must be able to do before `cowork_document_create_proposal` can exist. */
export interface DocumentProposalPort {
  (input: {
    projectId: string;
    artifactId: string;
    baseRevisionId: string;
    summary: string;
    operations: unknown[];
    warnings: string[];
  }): Promise<unknown>;
}

export function createDocumentTools(
  getDoc: (projectId: string, artifactId: string, revisionId?: string) => Promise<CoworkDocumentV1>,
  createProposal?: DocumentProposalPort,
): ToolImplementation[] {
  const tools: ToolImplementation[] = [
    // 1. Read outline
    {
      spec: COWORK_DOCUMENT_TOOL_SPECS[0]!,
      async execute(input, _ctx): Promise<ToolResult> {
        const { projectId, artifactId, revisionId } = input as { projectId: string; artifactId: string; revisionId?: string };
        const doc = await getDoc(projectId, artifactId, revisionId);
        const outline = extractOutline(doc);
        return { ok: true, content: outline };
      },
    },
    // 2. Read nodes
    {
      spec: COWORK_DOCUMENT_TOOL_SPECS[1]!,
      async execute(input, _ctx): Promise<ToolResult> {
        const { projectId, artifactId, nodeIds, revisionId } = input as { projectId: string; artifactId: string; nodeIds: string[]; revisionId?: string };
        const doc = await getDoc(projectId, artifactId, revisionId);
        const nodes = findNodesByIds(doc, nodeIds);
        return { ok: true, content: nodes };
      },
    },
    // 3. Search
    {
      spec: COWORK_DOCUMENT_TOOL_SPECS[2]!,
      async execute(input, _ctx): Promise<ToolResult> {
        const { projectId, artifactId, query, revisionId } = input as { projectId: string; artifactId: string; query: string; revisionId?: string };
        const doc = await getDoc(projectId, artifactId, revisionId);
        const results = searchInDocument(doc, query);
        return { ok: true, content: results };
      },
    },
    // 4. Validate proposal
    {
      spec: COWORK_DOCUMENT_TOOL_SPECS[4]!,
      async execute(input, _ctx): Promise<ToolResult> {
        const { projectId, artifactId, proposal } = input as { projectId: string; artifactId: string; proposal: unknown };
        const doc = await getDoc(projectId, artifactId);
        const result = validateProposalAgainstDoc(doc, proposal as never);
        return { ok: true, content: result };
      },
    },
    // 5. Render preview
    {
      spec: COWORK_DOCUMENT_TOOL_SPECS[5]!,
      async execute(input, _ctx): Promise<ToolResult> {
        const { projectId, artifactId, revisionId } = input as { projectId: string; artifactId: string; revisionId?: string };
        const doc = await getDoc(projectId, artifactId, revisionId);
        const validation = validateDocument(doc);
        const markdown = documentToMarkdown(doc);
        return {
          ok: true,
          content: {
            markdown,
            validationErrors: validation.errors,
            validationWarnings: validation.warnings,
          },
        };
      },
    },
  ];

  /*
   * Offered only when the host can actually persist one (GUI_Plan 44 T2).
   *
   * This tool used to be returned unconditionally with an implementation that
   * built a proposal object and handed it back — nothing saved it, nothing
   * transitioned the task, nothing told the user there was something to review.
   * The desktop host therefore filtered it out and registered its own, so the
   * engine copy was unreachable in production and would have quietly lost the
   * model's work in any host that did use it.
   *
   * Same rule as `createImageTools`: a tool exists exactly when the host can
   * serve it. Absent is honest; present-and-going-nowhere is not.
   */
  if (createProposal) {
    tools.push({
      spec: COWORK_DOCUMENT_TOOL_SPECS[3]!,
      async execute(input, _ctx): Promise<ToolResult> {
        const { projectId, artifactId, baseRevisionId, summary, operations, warnings } = input as {
          projectId: string; artifactId: string; baseRevisionId: string; summary: string;
          operations?: unknown[]; warnings?: string[];
        };
        /*
         * 바꿀 것이 없는 제안은 만들지 않는다 (종합 QA 2026-10-17, 포장본 재시험 F4).
         *
         * `operations: []`(또는 빠진 필드를 빈 배열로 갈음한 것)가 그대로 저장돼 작업이 "검토 대기 · 제안 1" 이 되고
         * [모두 적용] 을 내밀었다 — 적용해도 아무것도 바뀌지 않는 검토를 사람에게 넘긴 것이다. 호스트 포트(저장 · 상태
         * 전이 · 화면 알림)에 닿기 전에 거절하고, 다음 턴에 고칠 수 있게 이유를 모델에게 돌려준다.
         */
        if (!Array.isArray(operations) || operations.length === 0) {
          return {
            ok: false,
            content: {
              error: "A proposal needs at least one operation. Nothing was created. "
                + "Read the document (cowork_document_read_outline) to get node ids, then call this tool again with the changes. "
                + "If the document needs no change, say so in your reply instead of creating a proposal.",
            },
          };
        }
        const content = await createProposal({
          projectId,
          artifactId,
          baseRevisionId,
          summary,
          operations,
          warnings: Array.isArray(warnings) ? warnings.filter((v): v is string => typeof v === "string") : [],
        });
        return { ok: true, content };
      },
    });
  }
  return tools;
}

// ─── Helpers ───

interface OutlineEntry {
  nodeId: string;
  type: string;
  level?: number;
  text: string;
  children: OutlineEntry[];
}

/**
 * 문서의 뼈대 — 제목이 있으면 제목, **없으면 최상위 블록** (23회차 R23-1).
 *
 * 예전에는 `heading` 만 모았다. 그래서 제목이 없는 문서는 전부 `[]` 를 돌려줬고, 그중
 * 가장 흔한 것이 **새로 만든 빈 문서**다. 작업을 만들면 문단 하나짜리 빈 문서가 생기고,
 * 거기에 "초안을 써 줘"는 이 제품에 할 수 있는 가장 흔한 요청이다.
 *
 * 그런데 제안의 **모든** 연산이 nodeId 를 요구한다(`DocumentPatchOperation`: insertAfter 는
 * `anchorNodeId`, 나머지는 `nodeId`). 붙일 자리를 하나도 못 얻으면 문서를 채울 방법이
 * 없다. 23회차 실측 — 빈 문서에서 읽기 도구 넷의 결과:
 *
 *   read_outline    []                                  ← 여기
 *   render_preview  { markdown: "\n" }                   글자만, id 없음
 *   search("")      [{ nodeId: "node_f0302…", … }]       유일하게 앵커를 준다
 *   read_nodes([])  []
 *
 * 실행 프롬프트는 "outline/nodes 를 읽어라"라고 말하고 `search` 는 언급하지 않는다.
 * 앱이 지목한 길이 막다른 길이었던 셈이다. 독립된 문서 둘에서 같은 벽을 확인했다.
 *
 * **고치는 방향은 "목차를 늘린다"가 아니라 "빈손으로 돌려보내지 않는다"이다.** 제목이
 * 하나라도 있으면 예전과 정확히 같은 것을 돌려준다 — 긴 문서의 출력이 커지지 않는다.
 * 제목이 없을 때만 최상위 블록으로 물러선다. `OutlineEntry.type` 은 원래 문자열이라
 * 모양은 그대로다.
 */
function extractOutline(doc: CoworkDocumentV1): OutlineEntry[] {
  const headings: OutlineEntry[] = [];
  for (const node of doc.doc.content) {
    if (node.type === "heading") {
      const h = node as HeadingNode;
      headings.push({
        nodeId: h.nodeId,
        type: "heading",
        level: h.level,
        text: extractText(h.content),
        children: [],
      });
    }
  }
  if (headings.length > 0) return headings;

  /*
   * 제목이 없다 — 붙일 자리를 알려 준다.
   *
   * 미리보기 글자는 짧게 자른다. 이것은 본문을 읽는 도구가 아니라 **어디에 붙일지**를
   * 정하는 도구이고, 본문이 필요하면 `read_nodes` 가 있다.
   */
  return doc.doc.content.flatMap((node) => {
    if (!("nodeId" in node)) return [];
    const text = "content" in node && Array.isArray(node.content)
      ? extractText(node.content as never)
      : "";
    return [{
      nodeId: node.nodeId,
      type: node.type,
      text: text.length > 80 ? `${text.slice(0, 80)}…` : text,
      children: [],
    }];
  });
}

function findNodesByIds(doc: CoworkDocumentV1, nodeIds: string[]): BlockNode[] {
  const idSet = new Set(nodeIds);
  const found: BlockNode[] = [];
  const walk = (nodes: BlockNode[]) => {
    for (const node of nodes) {
      if ("nodeId" in node && idSet.has(node.nodeId)) {
        found.push(node);
      }
      if (node.type === "blockquote" || node.type === "callout") walk(node.content);
      if (node.type === "bulletList" || node.type === "orderedList") {
        for (const item of node.content) walk(item.content);
      }
      if (node.type === "table") {
        for (const row of node.content) {
          for (const cell of row.content) walk(cell.content);
        }
      }
    }
  };
  walk(doc.doc.content);
  return found;
}

interface SearchResult {
  nodeId: string;
  nodeType: string;
  snippet: string;
}

function searchInDocument(doc: CoworkDocumentV1, query: string): SearchResult[] {
  const results: SearchResult[] = [];
  const lowerQuery = query.toLowerCase();
  const walk = (nodes: BlockNode[]) => {
    for (const node of nodes) {
      const text = extractNodeText(node);
      if (text.toLowerCase().includes(lowerQuery)) {
        results.push({
          nodeId: "nodeId" in node ? node.nodeId : "",
          nodeType: node.type,
          snippet: text.slice(0, 200),
        });
      }
      if (node.type === "blockquote" || node.type === "callout") walk(node.content);
      if (node.type === "bulletList" || node.type === "orderedList") {
        for (const item of node.content) walk(item.content);
      }
      if (node.type === "table") {
        for (const row of node.content) {
          for (const cell of row.content) walk(cell.content);
        }
      }
    }
  };
  walk(doc.doc.content);
  return results;
}

function extractText(nodes: { text: string }[]): string {
  return nodes.map((n) => n.text).join("");
}

function extractNodeText(node: BlockNode): string {
  switch (node.type) {
    case "paragraph":
      return extractText((node as { content: { text: string }[] }).content);
    case "heading":
      return extractText((node as { content: { text: string }[] }).content);
    case "codeBlock":
      return (node as { code: string }).code;
    case "blockquote":
      return (node as { content: BlockNode[] }).content.map(extractNodeText).join(" ");
    case "callout":
      return (node as { content: BlockNode[] }).content.map(extractNodeText).join(" ");
    default:
      return "";
  }
}
