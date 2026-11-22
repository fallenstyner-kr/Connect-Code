/**
 * Cowork Document — HTML Export Renderer
 *
 * Implements the ExportRenderer interface for the "html" format.
 * Converts the CoworkDocumentV1 AST to a self-contained HTML document.
 * MUST NOT import vscode, electron, or DOM APIs.
 * Reference: GUI_Plan/08-cowork-document-plan.md §10
 */

import type { ExportRenderer } from "../../business/CoworkExportService.js";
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
  ImageNode,
  CalloutNode,
  PageBreakNode,
  OpaqueNode,
} from "../../contracts/document.js";
import type { JsonValue } from "../../contracts/common.js";
import { documentStyleCss, documentStyleOf } from "../style/documentStyle.js";

export const htmlExportRenderer: ExportRenderer = {
  format: "html" as const,

  async render({ content }: {
    content: JsonValue;
    options: Record<string, JsonValue>;
    resolveAsset: (assetId: string) => Promise<Uint8Array>;
    signal: AbortSignal;
  }): Promise<Uint8Array> {
    const doc = content as unknown as CoworkDocumentV1;
    const body = doc.doc.content.map(renderBlockToHtml).join("\n");
    const title = (doc.metadata?.title as string) ?? "Untitled";
    /*
     * Built from validated style tokens, never from a string the document
     * carried. This used to read `metadata.css` and splice it in verbatim —
     * a key nothing in the app writes, so the only things that could were an
     * agent, an HTML import, or a hand-edited `document.json`. A value of
     * `</style><script>…` escaped the block, and this file is one the user
     * opens and shares (GUI_Plan 08 §3).
     */
    const css = `${documentStyleCss(documentStyleOf(doc.metadata))}\n${structuralCss}`;
    const html = `<!DOCTYPE html>
<html lang="ko">
<head>
<meta charset="UTF-8">
<meta name="viewport" content="width=device-width, initial-scale=1.0">
<title>${escapeHtml(title)}</title>
<style>${css}</style>
</head>
<body>
${body}
</body>
</html>`;
    return new TextEncoder().encode(html);
  },
};

function renderBlockToHtml(node: BlockNode): string {
  switch (node.type) {
    case "paragraph":
      return `<p>${renderInline((node as ParagraphNode).content)}</p>`;
    case "heading": {
      const h = node as HeadingNode;
      return `<h${h.level}>${renderInline(h.content)}</h${h.level}>`;
    }
    case "bulletList": {
      const list = node as ListNode;
      return `<ul>${list.content.map(renderListItem).join("")}</ul>`;
    }
    case "orderedList": {
      const list = node as ListNode;
      return `<ol>${list.content.map(renderListItem).join("")}</ol>`;
    }
    case "blockquote": {
      const bq = node as BlockquoteNode;
      return `<blockquote>${bq.content.map(renderBlockToHtml).join("\n")}</blockquote>`;
    }
    case "codeBlock": {
      const cb = node as CodeBlockNode;
      return `<pre><code${cb.language ? ` class="language-${escapeHtml(cb.language)}"` : ""}>${escapeHtml(cb.code)}</code></pre>`;
    }
    case "horizontalRule":
      return "<hr>";
    case "table": {
      return renderTable(node as TableNode);
    }
    case "image": {
      const img = node as ImageNode;
      const alt = img.alt ? ` alt="${escapeHtml(img.alt)}"` : "";
      const caption = img.caption ? `\n<figcaption>${escapeHtml(img.caption)}</figcaption>` : "";
      return `<figure><img src="${escapeHtml(img.assetId)}"${alt}>${caption}</figure>`;
    }
    case "callout": {
      const co = node as CalloutNode;
      return `<div class="callout callout-${co.kind}">${co.content.map(renderBlockToHtml).join("\n")}</div>`;
    }
    case "pageBreak":
      return '<div style="page-break-after: always;"></div>';
    case "opaque": {
      const op = node as OpaqueNode;
      return `<!-- opaque: ${escapeHtml(op.originalType)} -->`;
    }
    default:
      return "";
  }
}

function renderListItem(item: ListItemNode): string {
  const checkbox = item.checked !== undefined
    ? `<input type="checkbox" ${item.checked ? "checked" : ""} disabled> `
    : "";
  const content = item.content.map(renderBlockToHtml).join("");
  return `<li>${checkbox}${content}</li>`;
}

function renderTable(table: TableNode): string {
  const rows = table.content;
  const headerRow = rows[0];
  const bodyRows = rows.slice(1);
  let html = "<table>";

  if (headerRow) {
    html += "<thead><tr>";
    for (const cell of headerRow.content) {
      html += `<th>${renderCellContent(cell)}</th>`;
    }
    html += "</tr></thead>";
  }

  if (bodyRows.length > 0) {
    html += "<tbody>";
    for (const row of bodyRows) {
      html += "<tr>";
      for (const cell of row.content) {
        html += `<td>${renderCellContent(cell)}</td>`;
      }
      html += "</tr>";
    }
    html += "</tbody>";
  }

  html += "</table>";
  return html;
}

function renderCellContent(cell: { content: BlockNode[] }): string {
  return cell.content
    .filter((n) => n.type === "paragraph")
    .map((n) => renderInline((n as ParagraphNode).content))
    .join(" ");
}

function renderInline(nodes: TextNode[]): string {
  return nodes
    .map((node) => {
      let text = escapeHtml(node.text);
      if (!node.marks || node.marks.length === 0) return text;
      for (const mark of node.marks) {
        text = applyMarkHtml(mark, text);
      }
      return text;
    })
    .join("");
}

function applyMarkHtml(mark: TextMark, text: string): string {
  if (!mark) return text;
  switch (mark.type) {
    case "bold":
      return `<strong>${text}</strong>`;
    case "italic":
      return `<em>${text}</em>`;
    case "underline":
      return `<u>${text}</u>`;
    case "strike":
      return `<s>${text}</s>`;
    case "code":
      return `<code>${text}</code>`;
    case "link":
      return `<a href="${escapeHtml(mark.href)}">${text}</a>`;
    default:
      return text;
  }
}

function escapeHtml(text: string): string {
  return text
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

/**
 * Rules the theme has no opinion about.
 *
 * Callout hues are semantic — "warning" is amber wherever it appears — so they
 * are not theme tokens, and they are literals in this file rather than anything
 * a document can influence. `documentStyleCss` owns everything above these.
 */
const structuralCss = `
h1, h2, h3, h4, h5, h6 { margin-top: 1.5em; }
body { max-width: 800px; margin-left: auto; margin-right: auto; }
code { background: #f4f4f4; padding: 0.2em 0.4em; border-radius: 3px; }
pre code { background: none; padding: 0; }
th { background: #f4f4f4; }
.callout { padding: 1em; border-radius: 4px; margin: 1em 0; }
.callout-info { background: #e7f3fe; border-left: 4px solid #2196f3; }
.callout-warning { background: #fff3e0; border-left: 4px solid #ff9800; }
.callout-success { background: #e8f5e9; border-left: 4px solid #4caf50; }
.callout-note { background: #f3e5f5; border-left: 4px solid #9c27b0; }
figure { text-align: center; }
figcaption { font-size: 0.9em; color: #666; margin-top: 0.5em; }
`;
