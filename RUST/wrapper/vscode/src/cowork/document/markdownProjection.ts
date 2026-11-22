/**
 * Cowork Document — Markdown Projection (serialization)
 *
 * Converts a CoworkDocumentV1 AST to a Markdown string.
 * This is a lossy projection — the canonical source is the AST.
 * MUST NOT import vscode, electron, or DOM APIs.
 * Reference: GUI_Plan/08-cowork-document-plan.md §6
 */

import type {
  CoworkDocumentV1,
  BlockNode,
  TextNode,
  TextMark,
  ParagraphNode,
  HeadingNode,
  ListNode,
  ListItemNode,
  BlockquoteNode,
  CodeBlockNode,
  HorizontalRuleNode,
  TableNode,
  TableRowNode,
  TableCellNode,
  ImageNode,
  CalloutNode,
  PageBreakNode,
  OpaqueNode,
} from "../contracts/document.js";

/**
 * Render a CoworkDocumentV1 to a Markdown string.
 */
export function documentToMarkdown(doc: CoworkDocumentV1): string {
  const lines: string[] = [];
  for (const node of doc.doc.content) {
    renderBlockNode(node, lines, 0);
  }
  return lines.join("\n").trimEnd() + "\n";
}

function renderBlockNode(node: BlockNode, lines: string[], depth: number): void {
  switch (node.type) {
    case "paragraph":
      lines.push(renderInline((node as ParagraphNode).content));
      lines.push("");
      break;
    case "heading": {
      const h = node as HeadingNode;
      lines.push(`${"#".repeat(h.level)} ${renderInline(h.content)}`);
      lines.push("");
      break;
    }
    case "bulletList":
    case "orderedList": {
      const list = node as ListNode;
      const ordered = list.type === "orderedList";
      list.content.forEach((item, i) => {
        renderListItem(item, lines, depth, ordered, i + 1);
      });
      lines.push("");
      break;
    }
    case "blockquote": {
      const bq = node as BlockquoteNode;
      const subLines: string[] = [];
      for (const child of bq.content) {
        renderBlockNode(child, subLines, depth + 1);
      }
      for (const line of subLines) {
        lines.push(`> ${line}`);
      }
      lines.push("");
      break;
    }
    case "codeBlock": {
      const cb = node as CodeBlockNode;
      lines.push(`\`\`\`${cb.language ?? ""}`);
      lines.push(cb.code);
      lines.push("```");
      lines.push("");
      break;
    }
    case "horizontalRule":
      lines.push("---");
      lines.push("");
      break;
    case "table": {
      renderTable(node as TableNode, lines);
      lines.push("");
      break;
    }
    case "image": {
      const img = node as ImageNode;
      const alt = img.alt ?? "";
      // Image references are asset IDs; the export renderer resolves them.
      lines.push(`![${alt}](${img.assetId})`);
      if (img.caption) {
        lines.push(`*${img.caption}*`);
      }
      lines.push("");
      break;
    }
    case "callout": {
      const co = node as CalloutNode;
      const subLines: string[] = [];
      for (const child of co.content) {
        renderBlockNode(child, subLines, depth + 1);
      }
      const prefix = calloutPrefix(co.kind);
      for (const line of subLines) {
        lines.push(`${prefix} ${line}`);
      }
      lines.push("");
      break;
    }
    case "pageBreak":
      lines.push("<div style=\"page-break-after: always;\"></div>");
      lines.push("");
      break;
    case "opaque": {
      const op = node as OpaqueNode;
      lines.push(`<!-- opaque: ${op.originalType} -->`);
      lines.push("");
      break;
    }
  }
}

function renderListItem(
  item: ListItemNode,
  lines: string[],
  depth: number,
  ordered: boolean,
  index: number,
): void {
  const indent = "  ".repeat(depth);
  const marker = ordered ? `${index}. ` : "- ";
  // ListItemNode content is BlockNode[] — typically paragraphs.
  const subLines: string[] = [];
  for (const child of item.content) {
    renderBlockNode(child, subLines, depth + 1);
  }
  // First line gets the marker; subsequent lines are indented.
  if (subLines.length > 0) {
    const first = subLines[0] ?? "";
    lines.push(`${indent}${marker}${first}`);
    for (let i = 1; i < subLines.length; i++) {
      lines.push(`${indent}  ${subLines[i]}`);
    }
  } else {
    lines.push(`${indent}${marker}`);
  }
  if (item.checked !== undefined) {
    // Replace marker with checkbox
    const lastIdx = lines.length - 1;
    const last = lines[lastIdx] ?? "";
    lines[lastIdx] = last.replace(marker, item.checked ? "- [x] " : "- [ ] ");
  }
}

function renderTable(table: TableNode, lines: string[]): void {
  if (table.content.length === 0) return;
  const rows = table.content;
  const colCount = Math.max(...rows.map((r) => r.content.length));

  // Header row
  const headerRow = rows[0]!;
  const headerCells: string[] = [];
  for (let c = 0; c < colCount; c++) {
    const cell = headerRow.content[c];
    headerCells.push(cell ? renderCellContent(cell) : "");
  }
  lines.push(`| ${headerCells.join(" | ")} |`);
  lines.push(`| ${headerCells.map(() => "---").join(" | ")} |`);

  // Body rows
  for (let r = 1; r < rows.length; r++) {
    const row = rows[r]!;
    const cells: string[] = [];
    for (let c = 0; c < colCount; c++) {
      const cell = row.content[c];
      cells.push(cell ? renderCellContent(cell) : "");
    }
    lines.push(`| ${cells.join(" | ")} |`);
  }
}

function renderCellContent(cell: TableCellNode): string {
  const parts: string[] = [];
  for (const child of cell.content) {
    if (child.type === "paragraph") {
      parts.push(renderInline((child as ParagraphNode).content));
    }
  }
  return parts.join(" ").replace(/\|/g, "\\|");
}

function renderInline(nodes: TextNode[]): string {
  return nodes
    .map((node) => {
      let text = node.text;
      if (!node.marks || node.marks.length === 0) return text;
      // Apply marks from outermost to innermost.
      for (const mark of node.marks) {
        text = applyMark(mark, text);
      }
      return text;
    })
    .join("");
}

function applyMark(mark: TextMark, text: string): string {
  switch (mark.type) {
    case "bold":
      return `**${text}**`;
    case "italic":
      return `*${text}*`;
    case "underline":
      return `<u>${text}</u>`;
    case "strike":
      return `~~${text}~~`;
    case "code":
      return `\`${text}\``;
    case "link":
      return `[${text}](${mark.href})`;
  }
}

function calloutPrefix(kind: string): string {
  switch (kind) {
    case "info":
      return "> [!INFO]";
    case "warning":
      return "> [!WARNING]";
    case "success":
      return "> [!SUCCESS]";
    case "note":
      return "> [!NOTE]";
    default:
      return "> [!NOTE]";
  }
}
