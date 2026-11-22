/**
 * Cowork Document — HTML Import
 *
 * Converts an HTML string to a CoworkDocumentV1 AST.
 * Uses a lightweight tag-based parser (no DOM dependency).
 * MUST NOT import vscode, electron, or DOM APIs.
 * Reference: GUI_Plan/08-cowork-document-plan.md §6
 */

import type {
  CoworkDocumentV1,
  BlockNode,
  ParagraphNode,
  HeadingNode,
  CodeBlockNode,
  HorizontalRuleNode,
  BlockquoteNode,
  ListNode,
  ListItemNode,
  TextNode,
  TextMark,
  ImageNode,
  CalloutNode,
  TableNode,
  TableRowNode,
  TableCellNode,
} from "../../contracts/document.js";
import { generateId } from "../../contracts/common.js";
import { linkSchemeOf } from "../linkScheme.js";

/**
 * How deep block nesting may go before the parser stops descending.
 *
 * `blockquote`, `div`, and now table cells all recurse into `parseTokens`, so a
 * hostile or merely pathological document can drive the stack as deep as its
 * own nesting. The limit is generous for real documents — Word does not emit
 * anything close — and turns a crash into truncation.
 */
const MAX_BLOCK_DEPTH = 32;

/**
 * Parse an HTML string into a CoworkDocumentV1 AST.
 * Supports: h1-h6, p, ul/ol/li, blockquote, pre/code, hr, img, table, strong/b, em/i, a, u, s/del, code.
 */
export function htmlToDocument(html: string): CoworkDocumentV1 {
  const tokens = tokenizeHtml(html);
  const nodes = parseTokens(tokens, 0).nodes;
  return {
    schemaVersion: 1,
    doc: {
      type: "doc",
      content: nodes.length > 0 ? nodes : [makeParagraph("")],
    },
  };
}

// ─── Tokenizer ───

interface HtmlToken {
  type: "open" | "close" | "self-close" | "text";
  tag?: string;
  attrs?: Record<string, string>;
  text?: string;
}

function tokenizeHtml(html: string): HtmlToken[] {
  const tokens: HtmlToken[] = [];
  const tagRegex = /<(\/?)(\w+)((?:\s+[^>]*)?)\/?>/g;
  const attrRegex = /(\w+)="([^"]*)"/g;
  let lastIndex = 0;
  let match: RegExpExecArray | null;

  while ((match = tagRegex.exec(html)) !== null) {
    // Text before tag
    if (match.index > lastIndex) {
      const text = html.slice(lastIndex, match.index).trim();
      if (text) {
        tokens.push({ type: "text", text: decodeEntities(text) });
      }
    }
    const isClose = match[1] === "/";
    const tag = match[2]!.toLowerCase();
    const isSelfClose = match[3]?.endsWith("/") || false;
    const attrs: Record<string, string> = {};
    if (match[3]) {
      let attrMatch: RegExpExecArray | null;
      const attrStr = match[3].replace(/\/$/, "").trim();
      while ((attrMatch = attrRegex.exec(attrStr)) !== null) {
        attrs[attrMatch[1]!.toLowerCase()] = decodeEntities(attrMatch[2]!);
      }
    }
    tokens.push({
      type: isSelfClose ? "self-close" : isClose ? "close" : "open",
      tag,
      attrs,
    });
    lastIndex = tagRegex.lastIndex;
  }

  // Trailing text
  if (lastIndex < html.length) {
    const text = html.slice(lastIndex).trim();
    if (text) {
      tokens.push({ type: "text", text: decodeEntities(text) });
    }
  }

  return tokens;
}

function decodeEntities(text: string): string {
  return text
    .replace(/&amp;/g, "&")
    .replace(/&lt;/g, "<")
    .replace(/&gt;/g, ">")
    .replace(/&quot;/g, '"')
    .replace(/&#39;/g, "'")
    .replace(/&nbsp;/g, " ");
}

// ─── Parser ───

interface ParseResult {
  nodes: BlockNode[];
  nextIndex: number;
}

function parseTokens(tokens: HtmlToken[], start: number, depth = 0): ParseResult {
  const nodes: BlockNode[] = [];
  let i = start;
  if (depth > MAX_BLOCK_DEPTH) return { nodes, nextIndex: i };

  while (i < tokens.length) {
    const token = tokens[i]!;

    if (token.type === "text") {
      // Standalone text becomes a paragraph
      nodes.push(makeParagraph(token.text!));
      i++;
      continue;
    }

    if (token.type === "close") {
      // End of a container — return to caller
      break;
    }

    if (token.type === "self-close") {
      switch (token.tag) {
        case "hr":
          nodes.push(makeHorizontalRule());
          break;
        case "img": {
          const src = token.attrs?.src ?? "";
          const alt = token.attrs?.alt;
          nodes.push(makeImage(src, alt));
          break;
        }
        case "br":
          // Ignore standalone br at block level
          break;
      }
      i++;
      continue;
    }

    // open tag
    switch (token.tag) {
      case "h1":
      case "h2":
      case "h3":
      case "h4":
      case "h5":
      case "h6": {
        const level = parseInt(token.tag[1]!, 10) as HeadingNode["level"];
        const { text, nextIndex } = collectInline(tokens, i + 1, token.tag!);
        nodes.push(makeHeading(level, text));
        i = nextIndex;
        break;
      }
      case "p": {
        const { text, nextIndex } = collectInline(tokens, i + 1, "p");
        if (text.trim()) {
          nodes.push(makeParagraph(text));
        }
        i = nextIndex;
        break;
      }
      case "ul":
      case "ol": {
        const result = parseList(tokens, i + 1, token.tag!);
        nodes.push(result.node);
        i = result.nextIndex;
        break;
      }
      case "blockquote": {
        const result = parseTokens(tokens, i + 1, depth + 1);
        const bq: BlockquoteNode = {
          type: "blockquote",
          nodeId: generateId("node"),
          content: result.nodes,
        };
        nodes.push(bq);
        i = result.nextIndex;
        break;
      }
      case "pre": {
        const { text, nextIndex } = collectInline(tokens, i + 1, "pre");
        nodes.push(makeCodeBlock(text, undefined));
        i = nextIndex;
        break;
      }
      case "table": {
        const result = parseTable(tokens, i + 1, depth + 1);
        // A table that produced no rows carries nothing; emitting an empty
        // table node would give the editor a shape it cannot render.
        if (result.node.content.length > 0) nodes.push(result.node);
        i = result.nextIndex;
        break;
      }
      case "div": {
        // Check for callout class
        const cls = token.attrs?.class ?? "";
        if (cls.includes("callout")) {
          const kind = cls.includes("warning") ? "warning" : cls.includes("success") ? "success" : "info";
          const result = parseTokens(tokens, i + 1, depth + 1);
          nodes.push(makeCallout(kind as CalloutNode["kind"], result.nodes));
          i = result.nextIndex;
        } else {
          // Generic div — parse children
          const result = parseTokens(tokens, i + 1, depth + 1);
          nodes.push(...result.nodes);
          i = result.nextIndex;
        }
        break;
      }
      default:
        // Unknown tag — try to parse as inline within a paragraph
        i++;
        break;
    }
  }

  return { nodes, nextIndex: i };
}

function collectInline(tokens: HtmlToken[], start: number, closeTag: string): { text: string; nextIndex: number } {
  const parts: string[] = [];
  let i = start;
  while (i < tokens.length) {
    const token = tokens[i]!;
    if (token.type === "close" && token.tag === closeTag) {
      return { text: parts.join(""), nextIndex: i + 1 };
    }
    if (token.type === "text") {
      parts.push(token.text!);
    }
    i++;
  }
  return { text: parts.join(""), nextIndex: i };
}

function parseList(tokens: HtmlToken[], start: number, listTag: string): { node: ListNode; nextIndex: number } {
  const items: ListItemNode[] = [];
  let i = start;
  while (i < tokens.length) {
    const token = tokens[i]!;
    if (token.type === "close" && token.tag === listTag) {
      i++;
      break;
    }
    if (token.type === "open" && token.tag === "li") {
      const { text, nextIndex } = collectInline(tokens, i + 1, "li");
      items.push({
        type: "listItem",
        nodeId: generateId("node"),
        content: [makeParagraph(text)],
      });
      i = nextIndex;
    } else {
      i++;
    }
  }
  return {
    node: {
      type: listTag === "ol" ? "orderedList" : "bulletList",
      nodeId: generateId("node"),
      content: items,
    },
    nextIndex: i,
  };
}

/**
 * Parse the body of a `<table>` into a TableNode.
 *
 * `thead`/`tbody`/`tfoot` are treated as transparent. That is the whole reason
 * this exists: mammoth wraps every DOCX table row in a `<tbody>`, and the
 * sanitizer inserts one when the source omitted it, so a reader that only
 * matched `table > tr` would find no rows at all and drop the table's data.
 *
 * A cell is a header when it is a `<th>` or when it sits inside `<thead>` —
 * those are the two ways HTML says "header", and together they round-trip the
 * `isHeader` flag the exporters write.
 *
 * A table nested inside a cell is skipped rather than flattened: the AST has no
 * representation for it, and flattening would interleave the inner table's
 * cells with the outer row's.
 */
function parseTable(tokens: HtmlToken[], start: number, depth: number): { node: TableNode; nextIndex: number } {
  const rows: TableRowNode[] = [];
  let i = start;
  let inHead = false;

  while (i < tokens.length) {
    const token = tokens[i]!;
    if (token.type === "close") {
      if (token.tag === "table") { i++; break; }
      if (token.tag === "thead") inHead = false;
      i++;
      continue;
    }
    if (token.type === "open") {
      if (token.tag === "thead") { inHead = true; i++; continue; }
      if (token.tag === "tbody" || token.tag === "tfoot") { i++; continue; }
      if (token.tag === "tr") {
        const row = parseTableRow(tokens, i + 1, inHead, depth);
        if (row.node.content.length > 0) rows.push(row.node);
        i = row.nextIndex;
        continue;
      }
      if (token.tag === "table") { i = skipToClose(tokens, i + 1, "table"); continue; }
    }
    i++;
  }

  return { node: { type: "table", nodeId: generateId("node"), content: rows }, nextIndex: i };
}

function parseTableRow(
  tokens: HtmlToken[],
  start: number,
  inHead: boolean,
  depth: number,
): { node: TableRowNode; nextIndex: number } {
  const cells: TableCellNode[] = [];
  let i = start;

  while (i < tokens.length) {
    const token = tokens[i]!;
    if (token.type === "close") {
      if (token.tag === "tr") { i++; break; }
      // An unclosed <tr> must not swallow the rest of the table.
      if (token.tag === "table" || token.tag === "tbody" || token.tag === "thead" || token.tag === "tfoot") break;
      i++;
      continue;
    }
    if (token.type === "open" && (token.tag === "td" || token.tag === "th")) {
      const cell = parseTableCell(tokens, i + 1, token.tag, token.tag === "th" || inHead, depth);
      cells.push(cell.node);
      i = cell.nextIndex;
      continue;
    }
    i++;
  }

  return { node: { type: "tableRow", nodeId: generateId("node"), content: cells }, nextIndex: i };
}

function parseTableCell(
  tokens: HtmlToken[],
  start: number,
  tag: string,
  isHeader: boolean,
  depth: number,
): { node: TableCellNode; nextIndex: number } {
  const inner = parseTokens(tokens, start, depth + 1);
  let i = inner.nextIndex;
  // `parseTokens` stops *at* a closing tag without consuming it; consume ours
  // so the row loop advances instead of re-reading the same token forever.
  if (tokens[i]?.type === "close" && tokens[i]!.tag === tag) i++;
  return {
    node: {
      type: "tableCell",
      nodeId: generateId("node"),
      isHeader,
      // A cell always carries at least one block: the editor renders cell
      // content, and an empty array leaves it with nothing to place a caret in.
      content: inner.nodes.length > 0 ? inner.nodes : [makeParagraph("")],
    },
    nextIndex: i,
  };
}

function skipToClose(tokens: HtmlToken[], start: number, tag: string): number {
  let depth = 1;
  let i = start;
  while (i < tokens.length && depth > 0) {
    const token = tokens[i]!;
    if (token.type === "open" && token.tag === tag) depth++;
    if (token.type === "close" && token.tag === tag) depth--;
    i++;
  }
  return i;
}

// ─── Node constructors ───

function makeParagraph(text: string): ParagraphNode {
  return {
    type: "paragraph",
    nodeId: generateId("node"),
    content: parseHtmlInline(text),
  };
}

function makeHeading(level: HeadingNode["level"], text: string): HeadingNode {
  return {
    type: "heading",
    nodeId: generateId("node"),
    level,
    content: parseHtmlInline(text),
  };
}

function makeCodeBlock(code: string, language?: string): CodeBlockNode {
  return {
    type: "codeBlock",
    nodeId: generateId("node"),
    language,
    code: code.trim(),
  };
}

function makeHorizontalRule(): HorizontalRuleNode {
  return {
    type: "horizontalRule",
    nodeId: generateId("node"),
  };
}

function makeImage(assetId: string, alt?: string): ImageNode {
  return {
    type: "image",
    nodeId: generateId("node"),
    assetId,
    alt,
  };
}

function makeCallout(kind: CalloutNode["kind"], content: BlockNode[]): CalloutNode {
  return {
    type: "callout",
    nodeId: generateId("node"),
    kind,
    content,
  };
}

function parseHtmlInline(text: string): TextNode[] {
  const nodes: TextNode[] = [];
  const regex = /(<strong>(.+?)<\/strong>|<b>(.+?)<\/b>|<em>(.+?)<\/em>|<i>(.+?)<\/i>|<code>(.+?)<\/code>|<a\s+href="([^"]+)">(.+?)<\/a>|<u>(.+?)<\/u>|<s>(.+?)<\/s>|<del>(.+?)<\/del>)/g;
  let lastIndex = 0;
  let match: RegExpExecArray | null;

  while ((match = regex.exec(text)) !== null) {
    if (match.index > lastIndex) {
      nodes.push({ type: "text", text: text.slice(lastIndex, match.index) });
    }
    if (match[2] !== undefined || match[3] !== undefined) {
      const t = match[2] ?? match[3]!;
      nodes.push({ type: "text", text: t, marks: [{ type: "bold" }] });
    } else if (match[4] !== undefined || match[5] !== undefined) {
      const t = match[4] ?? match[5]!;
      nodes.push({ type: "text", text: t, marks: [{ type: "italic" }] });
    } else if (match[6] !== undefined) {
      nodes.push({ type: "text", text: match[6]!, marks: [{ type: "code" }] });
    } else if (match[7] !== undefined && match[8] !== undefined) {
      const href = match[7]!;
      const mark: TextMark = { type: "link", href, scheme: linkSchemeOf(href) };
      nodes.push({ type: "text", text: match[8]!, marks: [mark] });
    } else if (match[9] !== undefined) {
      nodes.push({ type: "text", text: match[9]!, marks: [{ type: "underline" }] });
    } else if (match[10] !== undefined || match[11] !== undefined) {
      const t = match[10] ?? match[11]!;
      nodes.push({ type: "text", text: t, marks: [{ type: "strike" }] });
    }
    lastIndex = regex.lastIndex;
  }

  if (lastIndex < text.length) {
    nodes.push({ type: "text", text: text.slice(lastIndex) });
  }

  return nodes.length > 0 ? nodes : [{ type: "text", text }];
}
