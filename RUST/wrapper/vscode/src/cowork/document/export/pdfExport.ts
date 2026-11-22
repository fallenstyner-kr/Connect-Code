/**
 * Cowork Document — PDF Export Renderer
 *
 * Implements the ExportRenderer interface for the "pdf" format.
 * Generates a self-contained HTML document that is ready for print-to-PDF.
 * The actual PDF rendering is done by the host (Electron WebContents printToPDF
 * or a headless browser). This renderer produces the HTML source and a
 * print-optimized CSS.
 *
 * MUST NOT import vscode, electron, or DOM APIs.
 * Reference: GUI_Plan/08-cowork-document-plan.md §10; GUI_Plan/23 §5
 */

import type { ExportRenderer } from "../../business/CoworkExportService.js";
import type {
  CoworkDocumentV1,
  BlockNode,
  TextNode,
  ParagraphNode,
  HeadingNode,
  ListNode,
  ListItemNode,
  BlockquoteNode,
  CodeBlockNode,
  TableNode,
  ImageNode,
  CalloutNode,
  PageBreakNode,
} from "../../contracts/document.js";
import type { JsonValue } from "../../contracts/common.js";
import type { DocumentStyleV1 } from "../../contracts/style.js";
import { documentPageCss, documentStyleCss, documentStyleOf } from "../style/documentStyle.js";

/**
 * What a PDF export can be asked for beyond the document itself.
 *
 * Three options were removed in P3-18. `fontFaceCss` was an arbitrary string
 * spliced into `<style>` — the same hole as `metadata.css` in `htmlExport`.
 * `margins` was typed as numbers but arrived as `JsonValue` and reached an
 * `@page` declaration unchecked, which is the same hole one property down.
 * `headerTemplate`/`footerTemplate` were normalized and then never used by
 * anything — a third string field that could only ever have been a way in.
 *
 * Margins now come from the document's own `pageMargin` token, so the page a
 * user sees in the editor and the page they export are described by one number.
 */
export interface PdfExportOptions {
  pageSize?: "A4" | "Letter" | "Legal";
}

export const pdfExportRenderer: ExportRenderer = {
  format: "pdf" as const,

  async render({ content, options }: {
    content: JsonValue;
    options: Record<string, JsonValue>;
    resolveAsset: (assetId: string) => Promise<Uint8Array>;
    signal: AbortSignal;
  }): Promise<Uint8Array> {
    const doc = content as unknown as CoworkDocumentV1;
    const opts = normalizeOptions(options);
    const body = doc.doc.content.map((n: BlockNode) => renderBlockToHtml(n)).join("\n");
    const title = (doc.metadata?.title as string) ?? "Untitled";
    const html = buildPdfHtml(title, body, opts, documentStyleOf(doc.metadata));
    return new TextEncoder().encode(html);
  },
};

function normalizeOptions(options: Record<string, JsonValue>): PdfExportOptions {
  /*
   * Carried through unchecked on purpose. `documentPageCss` matches the value
   * against the paper names CSS defines and falls back to A4, and it is the
   * only place the value reaches a declaration — a second check here could not
   * be made to fail by any input, and two validators for one value is how they
   * drift apart. `options` is a `JsonValue` bag, so the declared type is a
   * claim either way.
   */
  return { pageSize: options.pageSize as PdfExportOptions["pageSize"] };
}

function buildPdfHtml(title: string, body: string, opts: PdfExportOptions, style: DocumentStyleV1): string {
  return `<!DOCTYPE html>
<html lang="ko">
<head>
<meta charset="UTF-8">
<title>${escapeHtml(title)}</title>
<style>
${documentStyleCss(style)}
${documentPageCss(style, opts.pageSize ?? "A4")}
/* Paged output only: the @page rule owns the margin, so the body must not add its own. */
body { margin: 0; }
h1, h2, h3, h4, h5, h6 { page-break-after: avoid; }
pre {
  background: #f5f5f5;
  padding: 0.8em;
  border-radius: 3px;
  overflow-x: auto;
  white-space: pre-wrap;
  word-wrap: break-word;
  page-break-inside: avoid;
}
code {
  background: #f5f5f5;
  padding: 0.1em 0.3em;
  border-radius: 2px;
  font-size: 0.9em;
}
pre code { background: none; padding: 0; }
blockquote {
  border-left: 3px solid #ccc;
  margin: 0;
  padding-left: 1em;
  color: #555;
  page-break-inside: avoid;
}
table {
  border-collapse: collapse;
  width: 100%;
  page-break-inside: avoid;
}
th, td {
  border: 1px solid #ccc;
  padding: 0.4em 0.6em;
  text-align: left;
}
th { background: #e8e8e8; }
img { max-width: 100%; height: auto; }
figure { text-align: center; page-break-inside: avoid; }
figcaption { font-size: 0.85em; color: #777; }
.callout { padding: 0.8em; border-radius: 3px; margin: 1em 0; page-break-inside: avoid; }
.callout-info { background: #e7f3fe; border-left: 3px solid #2196f3; }
.callout-warning { background: #fff3e0; border-left: 3px solid #ff9800; }
.callout-success { background: #e8f5e9; border-left: 3px solid #4caf50; }
.callout-note { background: #f3e5f5; border-left: 3px solid #9c27b0; }
.page-break { page-break-after: always; }
</style>
</head>
<body>
${body}
</body>
</html>`;
}

function renderBlockToHtml(node: BlockNode): string {
  switch (node.type) {
    case "paragraph":
      return `<p>${renderInline((node as ParagraphNode).content)}</p>`;
    case "heading": {
      const h = node as HeadingNode;
      return `<h${h.level}>${renderInline(h.content)}</h${h.level}>`;
    }
    case "bulletList":
      return `<ul>${(node as ListNode).content.map(renderListItem).join("")}</ul>`;
    case "orderedList":
      return `<ol>${(node as ListNode).content.map(renderListItem).join("")}</ol>`;
    case "blockquote":
      return `<blockquote>${(node as BlockquoteNode).content.map(renderBlockToHtml).join("\n")}</blockquote>`;
    case "codeBlock": {
      const cb = node as CodeBlockNode;
      return `<pre><code${cb.language ? ` class="language-${escapeHtml(cb.language)}"` : ""}>${escapeHtml(cb.code)}</code></pre>`;
    }
    case "horizontalRule":
      return "<hr>";
    case "table":
      return renderTable(node as TableNode);
    case "image": {
      const img = node as ImageNode;
      const alt = img.alt ? ` alt="${escapeHtml(img.alt)}"` : "";
      const cap = img.caption ? `\n<figcaption>${escapeHtml(img.caption)}</figcaption>` : "";
      return `<figure><img src="${escapeHtml(img.assetId)}"${alt}>${cap}</figure>`;
    }
    case "callout": {
      const co = node as CalloutNode;
      return `<div class="callout callout-${co.kind}">${co.content.map(renderBlockToHtml).join("\n")}</div>`;
    }
    case "pageBreak":
      return '<div class="page-break"></div>';
    default:
      return "";
  }
}

function renderListItem(item: ListItemNode): string {
  const cb = item.checked !== undefined
    ? `<input type="checkbox" ${item.checked ? "checked" : ""} disabled> `
    : "";
  return `<li>${cb}${item.content.map(renderBlockToHtml).join("")}</li>`;
}

function renderTable(table: TableNode): string {
  const rows = table.content;
  let html = "<table>";
  if (rows.length > 0) {
    html += "<thead><tr>";
    for (const cell of rows[0]!.content) {
      html += `<th>${renderCell(cell)}</th>`;
    }
    html += "</tr></thead><tbody>";
    for (let r = 1; r < rows.length; r++) {
      html += "<tr>";
      for (const cell of rows[r]!.content) {
        html += `<td>${renderCell(cell)}</td>`;
      }
      html += "</tr>";
    }
    html += "</tbody>";
  }
  html += "</table>";
  return html;
}

function renderCell(cell: { content: BlockNode[] }): string {
  return cell.content
    .filter((n) => n.type === "paragraph")
    .map((n) => renderInline((n as ParagraphNode).content))
    .join(" ");
}

function renderInline(nodes: TextNode[]): string {
  return nodes.map((node) => {
    let text = escapeHtml(node.text);
    if (node.marks) {
      for (const mark of node.marks) {
        switch (mark.type) {
          case "bold": text = `<strong>${text}</strong>`; break;
          case "italic": text = `<em>${text}</em>`; break;
          case "underline": text = `<u>${text}</u>`; break;
          case "strike": text = `<s>${text}</s>`; break;
          case "code": text = `<code>${text}</code>`; break;
          case "link": text = `<a href="${escapeHtml(mark.href)}">${text}</a>`; break;
        }
      }
    }
    return text;
  }).join("");
}

function escapeHtml(text: string): string {
  return text.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;").replace(/'/g, "&#39;");
}

/**
 * Korean font fallback, removed in P3-18.
 *
 * It declared `@font-face` rules whose only sources were `local()` lookups of
 * the same families the `korean-sans` token's stack already lists, so it added
 * nothing a font stack does not do. It was also the block `fontFaceCss`
 * replaced, which is what made that option an injection point.
 */
