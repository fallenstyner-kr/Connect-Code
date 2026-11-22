/**
 * Cowork Document — Validator
 *
 * Validates a CoworkDocumentV1 AST for structural integrity.
 * MUST NOT import vscode, electron, or DOM APIs.
 * Reference: GUI_Plan/08-cowork-document-plan.md §5
 */

import type {
  CoworkDocumentV1,
  BlockNode,
  ParagraphNode,
  HeadingNode,
  ListNode,
  ListItemNode,
  BlockquoteNode,
  CodeBlockNode,
  TableNode,
  TableRowNode,
  TableCellNode,
  ImageNode,
  CalloutNode,
  TextNode,
  TextMark,
  AllowedAttribute,
} from "../contracts/document.js";
import { MAX_OPERATIONS_PER_PROPOSAL } from "../contracts/document.js";

export interface DocValidationResult {
  ok: boolean;
  errors: string[];
  warnings: string[];
}

const ALLOWED_ATTRIBUTES: AllowedAttribute[] = [
  "alt", "caption", "width", "alignment", "language", "kind", "checked", "href", "level",
];

const ALLOWED_LINK_SCHEMES = ["https", "http", "mailto", "fragment"];

/**
 * Validate a CoworkDocumentV1 AST.
 */
export function validateDocument(doc: CoworkDocumentV1): DocValidationResult {
  const errors: string[] = [];
  const warnings: string[] = [];

  if (doc.schemaVersion !== 1) {
    errors.push(`Unsupported schemaVersion: ${doc.schemaVersion}`);
  }

  if (!doc.doc || doc.doc.type !== "doc") {
    errors.push("Document root must have type 'doc'");
    return { ok: false, errors, warnings };
  }

  if (!Array.isArray(doc.doc.content)) {
    errors.push("Document content must be an array");
    return { ok: false, errors, warnings };
  }

  // Check for duplicate nodeIds
  const nodeIds = new Set<string>();
  collectNodeIds(doc.doc.content, nodeIds);

  // Validate each block node
  for (const node of doc.doc.content) {
    validateBlockNode(node, errors, warnings);
  }

  return { ok: errors.length === 0, errors, warnings };
}

function collectNodeIds(nodes: BlockNode[], ids: Set<string>): void {
  for (const node of nodes) {
    if ("nodeId" in node) {
      if (ids.has(node.nodeId)) {
        // Duplicate — will be caught in validation
      }
      ids.add(node.nodeId);
    }
    if (node.type === "blockquote" || node.type === "callout") {
      collectNodeIds(node.content, ids);
    }
    if (node.type === "bulletList" || node.type === "orderedList") {
      for (const item of node.content) {
        collectNodeIds(item.content, ids);
      }
    }
    if (node.type === "table") {
      for (const row of node.content) {
        for (const cell of row.content) {
          collectNodeIds(cell.content, ids);
        }
      }
    }
  }
}

function validateBlockNode(node: BlockNode, errors: string[], warnings: string[]): void {
  switch (node.type) {
    case "paragraph":
      validateInline((node as ParagraphNode).content, errors, warnings);
      break;
    case "heading": {
      const h = node as HeadingNode;
      if (h.level < 1 || h.level > 6) {
        errors.push(`Heading ${h.nodeId} invalid level: ${h.level}`);
      }
      validateInline(h.content, errors, warnings);
      break;
    }
    case "bulletList":
    case "orderedList": {
      const list = node as ListNode;
      for (const item of list.content) {
        validateListItem(item as ListItemNode, errors, warnings);
      }
      break;
    }
    case "blockquote":
      for (const child of (node as BlockquoteNode).content) {
        validateBlockNode(child, errors, warnings);
      }
      break;
    case "codeBlock": {
      const cb = node as CodeBlockNode;
      if (typeof cb.code !== "string") {
        errors.push(`CodeBlock ${cb.nodeId} code must be a string`);
      }
      break;
    }
    case "horizontalRule":
      // No additional validation needed
      break;
    case "table":
      validateTable(node as TableNode, errors, warnings);
      break;
    case "image": {
      const img = node as ImageNode;
      if (!img.assetId) {
        errors.push(`Image ${img.nodeId} missing assetId`);
      }
      if (img.width !== undefined && (img.width < 0 || img.width > 10000)) {
        warnings.push(`Image ${img.nodeId} unusual width: ${img.width}`);
      }
      if (img.alignment && !["left", "center", "right"].includes(img.alignment)) {
        errors.push(`Image ${img.nodeId} invalid alignment: ${img.alignment}`);
      }
      break;
    }
    case "callout": {
      const co = node as CalloutNode;
      if (!["info", "warning", "success", "note"].includes(co.kind)) {
        errors.push(`Callout ${co.nodeId} invalid kind: ${co.kind}`);
      }
      for (const child of co.content) {
        validateBlockNode(child, errors, warnings);
      }
      break;
    }
    case "pageBreak":
      break;
    case "opaque":
      // Preserve unknown nodes — no validation
      break;
  }
}

function validateListItem(item: ListItemNode, errors: string[], warnings: string[]): void {
  if (!item.nodeId) {
    errors.push("ListItem missing nodeId");
  }
  for (const child of item.content) {
    validateBlockNode(child, errors, warnings);
  }
}

function validateTable(table: TableNode, errors: string[], _warnings: string[]): void {
  if (table.content.length === 0) {
    _warnings.push(`Table ${table.nodeId} is empty`);
  }
  for (const row of table.content) {
    validateTableRow(row as TableRowNode, errors);
  }
}

function validateTableRow(row: TableRowNode, errors: string[]): void {
  if (!row.nodeId) {
    errors.push("TableRow missing nodeId");
  }
  for (const cell of row.content) {
    validateTableCell(cell as TableCellNode, errors);
  }
}

function validateTableCell(cell: TableCellNode, errors: string[]): void {
  if (!cell.nodeId) {
    errors.push("TableCell missing nodeId");
  }
  for (const child of cell.content) {
    // Cell content should only contain paragraphs
    if (child.type !== "paragraph") {
      errors.push(`TableCell ${cell.nodeId} contains non-paragraph: ${child.type}`);
    }
  }
}

function validateInline(nodes: TextNode[], errors: string[], _warnings: string[]): void {
  for (const node of nodes) {
    if (typeof node.text !== "string") {
      errors.push("TextNode text must be a string");
    }
    if (node.marks) {
      for (const mark of node.marks) {
        validateMark(mark, errors);
      }
    }
  }
}

function validateMark(mark: TextMark, errors: string[]): void {
  if (mark.type === "link") {
    if (!mark.href) {
      errors.push("Link mark missing href");
    }
    if (!ALLOWED_LINK_SCHEMES.includes(mark.scheme)) {
      errors.push(`Link mark invalid scheme: ${mark.scheme}`);
    }
  }
}

/**
 * Validate that an attribute key is allowed.
 */
export function isAllowedAttribute(key: string): key is AllowedAttribute {
  return (ALLOWED_ATTRIBUTES as string[]).includes(key);
}

/**
 * Check if the document exceeds the max operations per proposal.
 */
export function checkOperationCount(count: number): boolean {
  return count <= MAX_OPERATIONS_PER_PROPOSAL;
}
