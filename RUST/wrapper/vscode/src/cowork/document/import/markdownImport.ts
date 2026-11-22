/**
 * Cowork Document — Markdown Import
 *
 * Converts a Markdown string to a CoworkDocumentV1 AST.
 * This is a lossy import — unsupported Markdown features become opaque nodes.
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
  ListItemNode,
  ListNode,
  BlockquoteNode,
  CodeBlockNode,
  HorizontalRuleNode,
  TableNode,
  TableRowNode,
  TableCellNode,
  ImageNode,
  CalloutNode,
  PageBreakNode,
} from "../../contracts/document.js";
import { generateId } from "../../contracts/common.js";
import { linkSchemeOf } from "../linkScheme.js";

/**
 * How deep nested lists are followed before the parser stops descending.
 *
 * Sixteen is far past anything a person writes and well inside what the
 * validator's own recursion can walk. Past it the lines are still consumed —
 * refusing to descend must never mean refusing to advance.
 */
const MAX_LIST_DEPTH = 16;

/**
 * A list marker with actual content after it.
 *
 * The `\S` matters. `parseList` needs a non-empty body, so a guard that merely
 * looked for `- ` would hand it a line it cannot parse — see the loop note in
 * `parseList` for what that used to cost.
 */
const BULLET_LINE = /^[-*+]\s+\S/;
const ORDERED_LINE = /^\d+\.\s+\S/;

const indentOf = (line: string): number => line.length - line.trimStart().length;

/** Which kind of list a line starts, if any — used to decide what a nested line belongs to. */
function listKindAt(line: string): "bullet" | "ordered" | null {
  const body = line.trimStart();
  if (ORDERED_LINE.test(body)) return "ordered";
  if (BULLET_LINE.test(body)) return "bullet";
  return null;
}

/**
 * Parse a Markdown string into a CoworkDocumentV1 AST.
 */
export function markdownToDocument(markdown: string): CoworkDocumentV1 {
  const lines = markdown.split(/\r?\n/);
  const nodes: BlockNode[] = [];
  let i = 0;

  while (i < lines.length) {
    const line = lines[i] ?? "";

    // Skip blank lines
    if (line.trim() === "") {
      i++;
      continue;
    }

    // Code block
    const codeMatch = line.match(/^```(\w*)/);
    if (codeMatch) {
      const language = codeMatch[1] || undefined;
      const codeLines: string[] = [];
      i++;
      while (i < lines.length && !(lines[i] ?? "").startsWith("```")) {
        codeLines.push(lines[i] ?? "");
        i++;
      }
      i++; // skip closing ```
      nodes.push(makeCodeBlock(codeLines.join("\n"), language));
      continue;
    }

    // Horizontal rule
    if (HORIZONTAL_RULE.test(line)) {
      nodes.push(makeHorizontalRule());
      i++;
      continue;
    }

    // Heading
    const headingMatch = line.match(/^(#{1,6})\s+(.+)$/);
    if (headingMatch) {
      const level = headingMatch[1]!.length as HeadingNode["level"];
      nodes.push(makeHeading(level, headingMatch[2]!));
      i++;
      continue;
    }

    // Blockquote (including callouts)
    if (line.startsWith(">")) {
      const bqLines: string[] = [];
      while (i < lines.length && (lines[i] ?? "").startsWith(">")) {
        bqLines.push((lines[i] ?? "").replace(/^>\s?/, ""));
        i++;
      }
      // Check for callout syntax: [!INFO], [!WARNING], etc.
      const calloutMatch = bqLines[0]?.match(/^\[!(INFO|WARNING|SUCCESS|NOTE)\]/i);
      if (calloutMatch) {
        const kind = calloutMatch[1]!.toLowerCase() as CalloutNode["kind"];
        const content = bqLines.slice(1).join("\n");
        nodes.push(makeCallout(kind, content));
      } else {
        nodes.push(makeBlockquote(bqLines.join("\n")));
      }
      continue;
    }

    // Table detection: line starts with | and next line is a separator
    if (line.startsWith("|") && i + 1 < lines.length && /^\|[\s-:]+\|/.test(lines[i + 1]!)) {
      const tableLines: string[] = [];
      while (i < lines.length && (lines[i] ?? "").startsWith("|")) {
        tableLines.push(lines[i] ?? "");
        i++;
      }
      nodes.push(parseTable(tableLines));
      continue;
    }

    // Bullet list
    if (BULLET_LINE.test(line)) {
      const items = parseList(lines, i, false);
      i = items.nextIndex;
      if (items.node.content.length > 0) nodes.push(items.node);
      continue;
    }

    // Ordered list
    if (ORDERED_LINE.test(line)) {
      const items = parseList(lines, i, true);
      i = items.nextIndex;
      if (items.node.content.length > 0) nodes.push(items.node);
      continue;
    }

    /*
     * There was a checkbox branch here. It never ran (2026-08-09).
     *
     * `- [x] task` matches the bullet guard above, which `continue`s, so control
     * never reached it — coverage showed the lines uncovered. Checkboxes are
     * parsed inside `parseList` (`checked` comes from the item body there), so
     * deleting it changes nothing; the test named after this note pins that.
     */

    // Image (standalone)
    const imgMatch = line.match(/^!\[([^\]]*)\]\(([^)]+)\)$/);
    if (imgMatch) {
      const alt = imgMatch[1] || undefined;
      const assetId = imgMatch[2]!;
      nodes.push(makeImage(assetId, alt));
      i++;
      continue;
    }

    // Page break
    if (line.includes('page-break-after')) {
      nodes.push(makePageBreak());
      i++;
      continue;
    }

    // Default: paragraph (consume consecutive non-empty, non-special lines)
    const paraLines: string[] = [];
    while (
      i < lines.length &&
      (lines[i] ?? "").trim() !== "" &&
      !isSpecialLine(lines[i] ?? "")
    ) {
      paraLines.push(lines[i] ?? "");
      i++;
    }
    if (paraLines.length > 0) {
      nodes.push(makeParagraph(paraLines.join(" ")));
      continue;
    }

    /*
     * Nothing consumed this line, and the loop above would not either — it is
     * classified special, so some branch was supposed to claim it and none did.
     *
     * This is where `markdownToDocument("- ")` hung (2026-08-09). Leaving `i`
     * where it is sends the outer `while` back to the same line forever, and
     * `.md` import reaches this from a file, so the freeze landed in the process
     * running the import.
     *
     * `isSpecialLine` now shares the guards' own regexes, which removes the
     * mismatch that caused this one. This branch stays anyway: it is the
     * guarantee that a *future* mismatch costs a stray paragraph instead of a
     * hung process. Taking the line as prose also keeps the text rather than
     * dropping it.
     */
    nodes.push(makeParagraph(line.trim()));
    i++;
  }

  return {
    schemaVersion: 1,
    doc: {
      type: "doc",
      content: nodes,
    },
  };
}

// ─── Helpers ───

/**
 * Every rule form the main loop recognises. `***` and `___` are rules as much
 * as `---` is, and they have to be listed in exactly one place: when this
 * predicate disagreed with the loop, a rule after a paragraph was swallowed
 * into that paragraph and then `parseInline` ate its asterisks as emphasis
 * markers — so `"hello\n***"` became the single paragraph `"hello *"`. That is
 * text loss, not the lossy-structure the importer documents.
 */
const HORIZONTAL_RULE = /^(-{3,}|\*{3,}|_{3,})\s*$/;

/**
 * Does some branch of the main loop claim this line?
 *
 * It must answer with the **same** regexes the loop guards use. When it said
 * "special" for a line no branch would take — `/^[-*+]\s/` here against
 * `/^[-*+]\s+\S/` there — the paragraph collector refused it, nothing consumed
 * it, and the outer loop spun on it. The separate checkbox clause is gone with
 * the dead branch it described; `BULLET_LINE` already covers `- [x] task`.
 */
function isSpecialLine(line: string): boolean {
  return (
    line.startsWith("#") ||
    line.startsWith(">") ||
    line.startsWith("```") ||
    BULLET_LINE.test(line) ||
    ORDERED_LINE.test(line) ||
    /^!\[/.test(line) ||
    HORIZONTAL_RULE.test(line) ||
    /^\|/.test(line)
  );
}

function parseInline(text: string): TextNode[] {
  const nodes: TextNode[] = [];
  // Simple inline parsing: bold, italic, code, links
  const regex = /(\*\*(.+?)\*\*|\*(.+?)\*|`(.+?)`|\[(.+?)\]\(([^)]+)\))/g;
  let lastIndex = 0;
  let match: RegExpExecArray | null;

  while ((match = regex.exec(text)) !== null) {
    if (match.index > lastIndex) {
      nodes.push({ type: "text", text: text.slice(lastIndex, match.index) });
    }
    if (match[2] !== undefined) {
      // bold
      nodes.push({ type: "text", text: match[2]!, marks: [{ type: "bold" }] });
    } else if (match[3] !== undefined) {
      // italic
      nodes.push({ type: "text", text: match[3]!, marks: [{ type: "italic" }] });
    } else if (match[4] !== undefined) {
      // code
      nodes.push({ type: "text", text: match[4]!, marks: [{ type: "code" }] });
    } else if (match[5] !== undefined && match[6] !== undefined) {
      // link
      const href = match[6]!;
      const mark: TextMark = { type: "link", href, scheme: linkSchemeOf(href) };
      nodes.push({ type: "text", text: match[5]!, marks: [mark] });
    }
    lastIndex = regex.lastIndex;
  }

  if (lastIndex < text.length) {
    nodes.push({ type: "text", text: text.slice(lastIndex) });
  }

  return nodes.length > 0 ? nodes : [{ type: "text", text }];
}

/**
 * Parse one list level, following indented children into it.
 *
 * ## Nested children used to be dropped (C-4)
 *
 * The indented branch read `// Nested content — append to last item` and then
 * did `i++; continue;` — it appended nothing. `"- top\n  - child\n- second"`
 * came out as two items and `child` was gone, with no warning. The comment
 * described behaviour the code did not have, which is worse than a documented
 * limitation: the next reader believes it.
 *
 * Now an indented line joins the item above it — as a nested list when it starts
 * one, otherwise as a continuation paragraph.
 *
 * ## Every path must advance (P1)
 *
 * `markdownToDocument("- ")` used to hang forever. The caller's guard was
 * `/^[-*+]\s/`, which accepts a bullet with nothing after it; `parseList` needs
 * a non-empty body, found none, and `break`ed on the first line — returning
 * `nextIndex === start`. The caller assigned that same index back and looped.
 * `"* "`, `"+ "` and `"1. "` all did it, and `.md` import reaches this from a
 * file, so the freeze landed in the process running the import.
 *
 * Two guards now, not one: the caller's regexes require content (`BULLET_LINE`,
 * `ORDERED_LINE`), and this function refuses to return without progress. The
 * second is the one that matters — it holds for any caller, including a future
 * one that forgets.
 */
function parseList(
  lines: string[],
  start: number,
  ordered: boolean,
  baseIndent = 0,
  depth = 0,
): { node: ListNode; nextIndex: number } {
  const items: ListItemNode[] = [];
  let i = start;

  while (i < lines.length) {
    const line = lines[i] ?? "";
    if (line.trim() === "") {
      i++;
      continue;
    }

    const indent = indentOf(line);
    // Dedented past where this level began: the line belongs to an outer list.
    if (indent < baseIndent) break;

    if (indent > baseIndent) {
      const last = items[items.length - 1];
      if (!last) {
        // Indented text with nothing to attach it to. Consume it rather than
        // spin — there is no item to hang it on and no outer level wants it.
        i++;
        continue;
      }
      const kind = listKindAt(line);
      if (kind && depth < MAX_LIST_DEPTH) {
        const nested = parseList(lines, i, kind === "ordered", indent, depth + 1);
        if (nested.node.content.length > 0) last.content.push(nested.node);
        // Belt and braces: a recursive call that made no progress would loop here.
        i = nested.nextIndex > i ? nested.nextIndex : i + 1;
        continue;
      }
      // Continuation text, or nesting past the depth cap. Either way it is the
      // item's prose, and either way the line is consumed.
      last.content.push(makeParagraph(line.trim()));
      i++;
      continue;
    }

    const body = line.slice(indent);
    const bulletMatch = ordered
      ? body.match(/^(\d+)\.\s+(.+)$/)
      : body.match(/^[-*+]\s+(.+)$/);
    if (!bulletMatch) {
      // Not a list line at all. Leaving without consuming it is right when we
      // already parsed items — the caller resumes here — but on the very first
      // line it would hand the caller back the index it came in with.
      if (i === start) i++;
      break;
    }

    const text = ordered ? bulletMatch[2]! : bulletMatch[1]!;
    const checkboxMatch = text.match(/^\[([x ])\]\s*(.+)$/);
    const checked = checkboxMatch ? checkboxMatch[1] === "x" : undefined;
    const itemText = checkboxMatch ? checkboxMatch[2]! : text;

    items.push({
      type: "listItem",
      nodeId: generateId("node"),
      content: [makeParagraph(itemText)],
      checked,
    });
    i++;
  }

  return {
    node: {
      type: ordered ? "orderedList" : "bulletList",
      nodeId: generateId("node"),
      content: items,
    },
    nextIndex: i,
  };
}

function parseTable(tableLines: string[]): TableNode {
  const rows: TableRowNode[] = [];
  for (let r = 0; r < tableLines.length; r++) {
    const line = tableLines[r]!;
    // Skip separator row
    if (/^\|[\s-:]+\|/.test(line)) continue;
    const cells = line.split("|").filter((_, idx, arr) => idx > 0 && idx < arr.length - 1);
    const tableCells: TableCellNode[] = cells.map((cellText) => ({
      type: "tableCell",
      nodeId: generateId("node"),
      isHeader: r === 0,
      content: [makeParagraph(cellText.trim())],
    }));
    rows.push({
      type: "tableRow",
      nodeId: generateId("node"),
      content: tableCells,
    });
  }
  return {
    type: "table",
    nodeId: generateId("node"),
    content: rows,
  };
}

// ─── Node constructors ───

function makeParagraph(text: string): ParagraphNode {
  return {
    type: "paragraph",
    nodeId: generateId("node"),
    content: parseInline(text),
  };
}

function makeHeading(level: HeadingNode["level"], text: string): HeadingNode {
  return {
    type: "heading",
    nodeId: generateId("node"),
    level,
    content: parseInline(text),
  };
}

function makeCodeBlock(code: string, language?: string): CodeBlockNode {
  return {
    type: "codeBlock",
    nodeId: generateId("node"),
    language,
    code,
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

function makeCallout(kind: CalloutNode["kind"], content: string): CalloutNode {
  return {
    type: "callout",
    nodeId: generateId("node"),
    kind,
    content: [makeParagraph(content)],
  };
}

function makeBlockquote(content: string): BlockquoteNode {
  return {
    type: "blockquote",
    nodeId: generateId("node"),
    content: [makeParagraph(content)],
  };
}

function makePageBreak(): PageBreakNode {
  return {
    type: "pageBreak",
    nodeId: generateId("node"),
  };
}
