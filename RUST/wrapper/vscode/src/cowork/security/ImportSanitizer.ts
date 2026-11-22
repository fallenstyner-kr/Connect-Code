/**
 * Cowork Security — Import Sanitizer
 *
 * Sanitizes imported content (Markdown, HTML) to remove potentially
 * dangerous elements: scripts, event handlers, external resources, etc.
 *
 * MUST NOT import vscode, electron, or DOM APIs.
 * Reference: GUI_Plan/08-cowork-document-plan.md §6; GUI_Plan/12 §5, §182 (R-205)
 *
 * HTML sanitization uses an AST allowlist built on `parse5` — the same
 * WHATWG-spec HTML parser that rehype/unified use internally. Parsing into a
 * real tree (rather than regex substitution) is what GUI_Plan 12 §182 means by
 * an "isolated parser": nested tags, entity encoding, attribute splitting, and
 * mXSS tricks are resolved by the spec parser before any allowlist decision is
 * made. This also removes the catastrophic-backtracking (ReDoS) surface of the
 * previous regex approach and runs in linear time.
 *
 * A regex blocklist is retained ONLY as a defensive fallback should the parser
 * ever throw; the allowlist is the authoritative path.
 */

import {
  parseFragment,
  type DefaultTreeAdapterTypes,
} from "parse5";

type P5Node = DefaultTreeAdapterTypes.Node;
type P5Element = DefaultTreeAdapterTypes.Element;

/**
 * Tags whose entire subtree is dropped. These either execute code, load remote
 * resources, or can carry active content that survives serialization.
 */
const DROP_WITH_CONTENT = new Set([
  "script",
  "style",
  "iframe",
  "frame",
  "frameset",
  "object",
  "embed",
  "applet",
  "form",
  "input",
  "button",
  "textarea",
  "select",
  "option",
  "meta",
  "link",
  "base",
  "noscript",
  "template",
  "svg",
  "math",
  "audio",
  "video",
  "source",
  "track",
  "title",
  "canvas",
  "dialog",
  "slot",
  "portal",
]);

/**
 * Tags permitted in the sanitized output. Anything not listed here and not in
 * DROP_WITH_CONTENT is "unwrapped": its children are kept, the tag is removed.
 */
const ALLOWED_TAGS = new Set([
  "a", "abbr", "b", "bdi", "bdo", "blockquote", "br", "caption", "code",
  "col", "colgroup", "dd", "del", "dfn", "div", "dl", "dt", "em", "h1",
  "h2", "h3", "h4", "h5", "h6", "hr", "i", "img", "ins", "kbd", "li",
  "mark", "ol", "p", "pre", "q", "rp", "rt", "ruby", "s", "samp", "small",
  "span", "strike", "strong", "sub", "sup", "table", "tbody", "td", "tfoot",
  "th", "thead", "tr", "u", "ul", "var", "wbr",
]);

/** Void elements that must not receive a closing tag. */
const VOID_TAGS = new Set([
  "area", "base", "br", "col", "embed", "hr", "img", "input", "link",
  "meta", "source", "track", "wbr",
]);

/**
 * Per-tag attribute allowlist. Attributes present on a tag but absent from its
 * list are dropped. The global list applies to every allowed tag. All `on*`
 * event-handler attributes are dropped unconditionally (never listed here).
 */
const GLOBAL_ATTRS = new Set(["title", "lang", "dir"]);
const TAG_ATTRS: Record<string, Set<string>> = {
  a: new Set(["href", "name", "rel"]),
  img: new Set(["src", "alt", "width", "height"]),
  ol: new Set(["start", "type", "reversed"]),
  ul: new Set(["type"]),
  li: new Set(["value"]),
  td: new Set(["colspan", "rowspan"]),
  th: new Set(["colspan", "rowspan", "scope"]),
  col: new Set(["span"]),
  colgroup: new Set(["span"]),
  blockquote: new Set(["cite"]),
  q: new Set(["cite"]),
  del: new Set(["cite", "datetime"]),
  ins: new Set(["cite", "datetime"]),
  time: new Set(["datetime"]),
};

/** Attributes whose values are URLs and must pass URL sanitization. */
const URL_ATTRS = new Set(["href", "src", "cite"]);

/**
 * Sanitize an HTML string for safe import into a Cowork document.
 *
 * Authoritative path: parse to a parse5 AST and re-serialize through a strict
 * tag/attribute/URL allowlist. Synchronous because callers (e.g. the desktop
 * agent runtime import path) invoke it inline.
 */
export function sanitizeHtml(html: string): string {
  if (typeof html !== "string" || html.length === 0) return "";
  try {
    const fragment = parseFragment(html, { scriptingEnabled: false });
    return serializeSanitized(fragment);
  } catch {
    // Defensive fallback only — the spec parser should not throw on arbitrary
    // input. If it somehow does, the blocklist still strips the worst vectors.
    return sanitizeHtmlRegex(html);
  }
}

/** Walk the sanitized tree and emit allowlisted HTML. */
function serializeSanitized(root: { childNodes: unknown[] }): string {
  const out: string[] = [];
  for (const child of root.childNodes) {
    serializeNode(child as P5Node, out);
  }
  return out.join("");
}

function serializeNode(node: P5Node, out: string[]): void {
  switch (node.nodeName) {
    case "#text":
      out.push(escapeText((node as { value: string }).value));
      return;
    case "#comment":
    case "#documentType":
      // Comments can carry conditional-IE scripts and mXSS payloads; drop them.
      return;
    default:
      break;
  }

  const element = node as P5Element;
  const tag = element.tagName?.toLowerCase() ?? "";

  if (DROP_WITH_CONTENT.has(tag)) {
    return; // drop the element and its entire subtree
  }

  if (!ALLOWED_TAGS.has(tag)) {
    // Unknown/disallowed-but-not-dangerous tag: unwrap (keep children).
    for (const child of element.childNodes ?? []) {
      serializeNode(child as P5Node, out);
    }
    return;
  }

  const attrs = serializeAttrs(tag, element.attrs ?? []);
  if (VOID_TAGS.has(tag)) {
    out.push(`<${tag}${attrs}>`);
    return;
  }

  out.push(`<${tag}${attrs}>`);
  for (const child of element.childNodes ?? []) {
    serializeNode(child as P5Node, out);
  }
  out.push(`</${tag}>`);
}

function serializeAttrs(tag: string, attrs: Array<{ name: string; value: string }>): string {
  const allowed = TAG_ATTRS[tag];
  const parts: string[] = [];
  for (const attr of attrs) {
    const name = attr.name.toLowerCase();
    // Drop every event handler and anything not explicitly allowed.
    if (name.startsWith("on")) continue;
    if (!GLOBAL_ATTRS.has(name) && !(allowed?.has(name))) continue;

    let value = attr.value ?? "";
    if (URL_ATTRS.has(name)) {
      const safe = sanitizeUrl(value);
      if (safe === "#") continue; // unsafe URL — drop the attribute entirely
      value = safe;
    }
    parts.push(` ${name}="${escapeAttr(value)}"`);
  }
  return parts.join("");
}

function escapeText(text: string): string {
  return text.replace(/[&<>]/g, (ch) =>
    ch === "&" ? "&amp;" : ch === "<" ? "&lt;" : "&gt;",
  );
}

function escapeAttr(text: string): string {
  return text.replace(/[&<>"']/g, (ch) =>
    ch === "&" ? "&amp;"
      : ch === "<" ? "&lt;"
      : ch === ">" ? "&gt;"
      : ch === '"' ? "&quot;"
      : "&#39;",
  );
}

/**
 * Regex-based sanitization fallback.
 * Retained only as a last-resort defense if the AST parser is unavailable or
 * throws. Less robust than the allowlist but strips the common vectors.
 */
function sanitizeHtmlRegex(html: string): string {
  let result = html;

  for (const tag of DROP_WITH_CONTENT) {
    result = result.replace(new RegExp(`<${tag}[^>]*>[\\s\\S]*?</${tag}>`, "gi"), "");
    result = result.replace(new RegExp(`<${tag}[^>]*/?>`, "gi"), "");
  }

  // Strip all event-handler attributes (on*) regardless of quoting.
  result = result.replace(/\son\w+\s*=\s*("[^"]*"|'[^']*'|[^\s>]+)/gi, "");
  // Strip javascript:/vbscript: URLs.
  result = result.replace(/(href|src)\s*=\s*("[^"]*javascript:[^"]*"|'[^']*javascript:[^']*')/gi, '$1="#"');
  result = result.replace(/(href|src)\s*=\s*("[^"]*vbscript:[^"]*"|'[^']*vbscript:[^']*')/gi, '$1="#"');
  // Remove conditional IE comments.
  result = result.replace(/<!--[\s\S]*?-->/g, "");

  return result;
}

/**
 * Sanitize a Markdown string for safe import.
 *
 * Markdown itself is inert, but inline HTML embedded in Markdown is not. Each
 * HTML run goes through the authoritative AST sanitizer, and every link/image
 * destination goes through `isSafeUrl` — the same allowlist the HTML path uses.
 *
 * ## Code is left alone
 *
 * Fenced blocks and inline code spans are skipped. Rewriting a destination
 * inside them corrupted documentation for no gain: a page explaining
 * `[spec](file:///D:/spec.pdf)` had its own example turned into `[spec](#)`,
 * while the reader was never at risk because the parser renders those
 * characters as literal text rather than as a link.
 *
 * ## Why skipping code is not a bypass
 *
 * Because "code" here means exactly what the one consumer means by it.
 * `CoworkContentService` is the only caller and it feeds this output straight to
 * `markdownToDocument`. So the fence rule mirrors that parser's fence handling
 * (a line starting with three backticks, closed by the next such line) and the
 * inline rule mirrors its `parseInline` alternation, where a code span listed
 * ahead of the link alternative wins whenever it starts earlier. A destination
 * skipped here is therefore one the parser will not build an href from.
 *
 * Two deliberate asymmetries, both erring toward sanitizing:
 *
 * - A backtick pair spanning a line break is not treated as code here, though
 *   `parseInline` would see one after the block parser joins the lines. The
 *   destination gets sanitized; a code sample loses an example.
 * - A backtick inside a destination does not make a code span, because the link
 *   alternative starts earlier — same as the parser.
 *
 * A second consumer that rendered this output as HTML instead of parsing it
 * would need this reasoning redone, because "the parser will not make a link"
 * would no longer be the guarantee.
 */
export function sanitizeMarkdown(markdown: string): string {
  if (typeof markdown !== "string" || markdown.length === 0) return "";

  const lines = markdown.split("\n");
  const out: string[] = [];
  let prose: string[] = [];
  let inFence = false;

  const flushProse = (): void => {
    if (prose.length === 0) return;
    out.push(sanitizeProse(prose.join("\n")));
    prose = [];
  };

  for (const line of lines) {
    // A trailing \r survives into the joined output; only the fence test ignores it.
    if (line.replace(/\r$/, "").startsWith("```")) {
      if (!inFence) flushProse();
      out.push(line);
      inFence = !inFence;
      continue;
    }
    if (inFence) out.push(line);
    else prose.push(line);
  }
  flushProse();

  return out.join("\n");
}

/** Everything outside a fenced block: HTML runs first, then destinations. */
function sanitizeProse(text: string): string {
  // A "run" is any substring starting at an HTML tag through its optional
  // closing tag. Only strings that actually begin with a tag are treated as HTML.
  // Applied to the whole segment rather than per line so a multi-line run still
  // matches as one.
  let result = text.replace(/<[^>]+>(?:[\s\S]*?<\/\w+>)?/g, (htmlRun) => {
    if (!/^<\/?[a-zA-Z!]/.test(htmlRun)) return htmlRun;
    return sanitizeHtml(htmlRun);
  });

  result = result.split("\n").map(sanitizeLineDestinations).join("\n");

  /*
   * Reference-style definitions (`[ref]: <url>`) get the same treatment.
   *
   * `markdownToDocument` does not resolve reference links today, so nothing
   * downstream turns these into an href — this closes the door before the
   * importer learns to walk through it rather than fixing a live path. A
   * definition has to start its line, so one inside an inline code span is not
   * expressible and needs no exception here.
   */
  result = result.replace(
    /^(\s{0,3}\[[^\]\n]+\]:\s*)(\S+)/gm,
    (_match, label: string, destination: string) =>
      (isSafeUrl(destination) ? `${label}${destination}` : `${label}#`),
  );

  return result;
}

/*
 * Code spans first, then link/image destinations — the order `parseInline` uses.
 *
 * The destination is everything up to the first `)`, whitespace included,
 * because that is what `parseInline` captures. Matching CommonMark instead would
 * reintroduce a measured bypass: CommonMark ends a destination at whitespace, so
 * `java<TAB>script:` would be judged as the destination `java` — relative,
 * therefore safe — while the importer went on to build an href from the whole
 * string. The sanitizer has to read the text the way the parser downstream of it
 * does.
 *
 * A destination containing `)` still ends at the first one, so
 * `[x](javascript:a(1))` leaves a stray `)` behind, harmlessly. Bare autolinks
 * are untouched, because `markdownToDocument` does not parse them into links.
 */
const CODE_SPAN_OR_DESTINATION = /(`[^\n]+?`)|(\[[^\n]*?\]\(\s*)([^)]*)(\))/g;

function sanitizeLineDestinations(line: string): string {
  let out = "";
  let last = 0;
  CODE_SPAN_OR_DESTINATION.lastIndex = 0;
  let match: RegExpExecArray | null;

  while ((match = CODE_SPAN_OR_DESTINATION.exec(line)) !== null) {
    out += line.slice(last, match.index);
    const [, codeSpan, open, destination, close] = match;
    if (codeSpan !== undefined) {
      out += codeSpan;
    } else {
      const raw = destination ?? "";
      const bare = raw.startsWith("<") && raw.endsWith(">") ? raw.slice(1, -1) : raw;
      out += isSafeUrl(bare) ? `${open}${raw}${close}` : `${open}#${close}`;
    }
    last = CODE_SPAN_OR_DESTINATION.lastIndex;
  }

  return out + line.slice(last);
}

/**
 * Check if a URL is safe for inclusion in a document.
 *
 * Normalizes away control characters and whitespace that attackers use to slip
 * past naive protocol checks (e.g. "java\tscript:" or " javascript:"). parse5
 * already decodes HTML entities in attribute values, so entity obfuscation is
 * handled before this runs.
 */
export function isSafeUrl(url: string): boolean {
  if (typeof url !== "string") return false;
  // Strip ASCII control chars, tabs, newlines, and leading/trailing whitespace.
  const normalized = url.replace(/[\u0000-\u0020\u007f]/g, "").trim().toLowerCase();

  if (normalized.startsWith("javascript:")) return false;
  if (normalized.startsWith("vbscript:")) return false;
  if (normalized.startsWith("data:")) return normalized.startsWith("data:image/");
  if (normalized.startsWith("http://")) return true;
  if (normalized.startsWith("https://")) return true;
  if (normalized.startsWith("mailto:")) return true;
  if (normalized.startsWith("ftp://")) return true;
  // Relative URLs and fragment-only links are safe.
  if (!normalized.includes(":")) return true;
  // Any other scheme (file:, blob:, etc.) is rejected.
  return false;
}

/**
 * Sanitize a URL for safe inclusion. Unsafe URLs collapse to "#".
 */
export function sanitizeUrl(url: string): string {
  return isSafeUrl(url) ? url : "#";
}
