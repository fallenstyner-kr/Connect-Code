/**
 * Cowork Domain Contracts — Document canonical AST
 *
 * The canonical source of truth for a document Artifact is a versioned JSON
 * AST (CoworkDocumentV1). Markdown/HTML/PDF/DOCX are lossy adapters.
 * MUST NOT import vscode, electron, or DOM APIs.
 * Reference: GUI_Plan/08-cowork-document-plan.md §3, §5
 */

import type { JsonValue } from "./common.js";

/**
 * `fragment` is a same-document anchor (`#section`) — a link with no protocol.
 *
 * It was added (2026-08-09) because the alternative was worse in both
 * directions: the editor boundary dropped anchors entirely, so an imported
 * table of contents lost its links, and the importers meanwhile recorded them
 * as `https`, which is simply untrue. An anchor cannot leave the document, so
 * naming it is safer than either dropping it or lying about it.
 */
export type AllowedLinkScheme = "https" | "http" | "mailto" | "fragment";

export type AllowedAttribute =
  | "alt"
  | "caption"
  | "width"
  | "alignment"
  | "language"
  | "kind"
  | "checked"
  | "href"
  | "level";

export type TextMark =
  | { type: "bold" }
  | { type: "italic" }
  | { type: "underline" }
  | { type: "strike" }
  | { type: "code" }
  | { type: "link"; href: string; scheme: AllowedLinkScheme };

export interface TextNode {
  type: "text";
  text: string;
  marks?: TextMark[];
}

export interface ParagraphNode {
  type: "paragraph";
  nodeId: string;
  content: TextNode[];
}

export interface HeadingNode {
  type: "heading";
  nodeId: string;
  level: 1 | 2 | 3 | 4 | 5 | 6;
  content: TextNode[];
}

export interface ListItemNode {
  type: "listItem";
  nodeId: string;
  content: BlockNode[];
  checked?: boolean;
}

export interface ListNode {
  type: "bulletList" | "orderedList";
  nodeId: string;
  content: ListItemNode[];
}

export interface BlockquoteNode {
  type: "blockquote";
  nodeId: string;
  content: BlockNode[];
}

export interface CodeBlockNode {
  type: "codeBlock";
  nodeId: string;
  language?: string;
  code: string;
}

export interface HorizontalRuleNode {
  type: "horizontalRule";
  nodeId: string;
}

export interface TableCellNode {
  type: "tableCell";
  nodeId: string;
  isHeader?: boolean;
  content: BlockNode[];
}

export interface TableRowNode {
  type: "tableRow";
  nodeId: string;
  content: TableCellNode[];
}

export interface TableNode {
  type: "table";
  nodeId: string;
  content: TableRowNode[];
}

export interface ImageNode {
  type: "image";
  nodeId: string;
  assetId: string;
  alt?: string;
  caption?: string;
  width?: number;
  alignment?: "left" | "center" | "right";
}

export interface CalloutNode {
  type: "callout";
  nodeId: string;
  kind: "info" | "warning" | "success" | "note";
  content: BlockNode[];
}

export interface PageBreakNode {
  type: "pageBreak";
  nodeId: string;
}

/** Unknown/future nodes are preserved opaquely, never silently dropped. */
export interface OpaqueNode {
  type: "opaque";
  nodeId: string;
  originalType: string;
  raw: JsonValue;
}

export type BlockNode =
  | ParagraphNode
  | HeadingNode
  | ListNode
  | BlockquoteNode
  | CodeBlockNode
  | HorizontalRuleNode
  | TableNode
  | ImageNode
  | CalloutNode
  | PageBreakNode
  | OpaqueNode;

export interface CoworkDocumentV1 {
  schemaVersion: 1;
  doc: {
    type: "doc";
    content: BlockNode[];
  };
  metadata?: Record<string, JsonValue>;
}

// ─── Selection ───

export interface DocumentSelection {
  /** Empty = whole document. */
  nodeIds: string[];
  /** Optional intra-node character offsets (for partial text selection). */
  offsets?: Record<string, { from: number; to: number }>;
}

// ─── AI request / proposal ───

export type DocumentOperation =
  | "draft"
  | "continue"
  | "rewrite"
  | "proofread"
  | "summarize"
  | "translate"
  | "tone"
  | "restructure"
  | "table"
  | "image_alt";

export interface DocumentAiRequest {
  projectId: string;
  taskId: string;
  artifactId: string;
  baseRevisionId: string;
  operation: DocumentOperation;
  selection: DocumentSelection;
  instruction: string;
  locale: string;
  contextRefs: Array<{ kind: string; ref: string }>;
  outputContractVersion: 1;
}

export type DocumentPatchOperation =
  | { opId: string; type: "insertBefore" | "insertAfter"; anchorNodeId: string; nodes: BlockNode[] }
  | { opId: string; type: "replaceNode"; nodeId: string; node: BlockNode }
  | { opId: string; type: "deleteNode"; nodeId: string }
  | { opId: string; type: "replaceText"; nodeId: string; from: number; to: number; text: string }
  | { opId: string; type: "setAttribute"; nodeId: string; key: AllowedAttribute; value: JsonValue };

export interface DocumentProposalV1 {
  schemaVersion: 1;
  baseRevisionId: string;
  summary: string;
  operations: DocumentPatchOperation[];
  warnings: string[];
}

export const MAX_OPERATIONS_PER_PROPOSAL = 500;
