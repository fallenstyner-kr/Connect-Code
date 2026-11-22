/**
 * A bounded XML token scanner for OOXML parts (GUI_Plan 43 §5.3).
 *
 * Extracted from `xlsxRead.ts` when the PPTX reader needed the same thing. Two
 * readers with two scanners means two places for an XXE guard to be missing, and
 * the guard is the point: a spreadsheet and a presentation are both files the
 * user pointed at, and neither should be able to declare an entity.
 *
 * Not a DOM and not a general parser — just enough structure to know which
 * element a piece of text belongs to, with depth, element count and text length
 * bounded so a hostile part cannot run away.
 *
 * Why a token walker rather than a global regex: a regex over the whole part
 * matches text that merely looks like markup, including a cell or a text run
 * whose *value* contains `</v><v>`. explan/28 recorded the same lesson when the
 * relationship parsing was hardened.
 *
 * MUST NOT import vscode, electron, or DOM APIs.
 */

export class XmlScanError extends Error {
  constructor(readonly code: string, detail?: string) {
    super(detail ? `${code}: ${detail}` : code);
    this.name = "XmlScanError";
  }
}

/** Maximum elements walked in one part, so a pathological file cannot spin. */
const MAX_ELEMENTS = 1_000_000;
/** Maximum nesting depth. Real SpreadsheetML is under 10. */
const MAX_DEPTH = 64;
/** Excel's own per-cell text limit; anything longer means a hand-built file. */
const MAX_TEXT = 32_767;

/* ------------------------------- XML scanner ------------------------------ */

export interface XmlToken {
  /** Local name, namespace prefix stripped. */
  name: string;
  raw: string;
  kind: "open" | "close" | "selfClose";
  /** Text content between this token and the next tag. */
  text: string;
}

export function assertSafeXml(xml: string, part: string): void {
  // A prolog is fine; a DOCTYPE is not, and neither is anything that declares or
  // references an entity. These are checked as text, before parsing, because the
  // point is to never hand them to a parser at all.
  if (/<!DOCTYPE/i.test(xml)) throw new XmlScanError("XLSX_XML_DOCTYPE", part);
  if (/<!ENTITY/i.test(xml)) throw new XmlScanError("XLSX_XML_ENTITY", part);
  // The five predefined entities are legal; anything else is a declared entity
  // reference, which cannot exist without a DOCTYPE this reader refuses.
  const custom = xml.match(/&(?!lt;|gt;|amp;|apos;|quot;|#\d+;|#x[0-9a-fA-F]+;)[A-Za-z_][\w.-]*;/);
  if (custom) throw new XmlScanError("XLSX_XML_ENTITY_REF", part);
  if (/<\?(?!xml[\s?])/i.test(xml)) throw new XmlScanError("XLSX_XML_PI", part);
}

/** Attribute value by local name, from a raw tag string. */
export function attr(raw: string, name: string): string | undefined {
  // Namespace-prefixed attributes (`r:id`) are matched by local name, since the
  // prefix a writer chooses is not fixed by the format.
  const match = new RegExp(`(?:^|\\s)(?:[A-Za-z_][\\w.-]*:)?${name}\\s*=\\s*"([^"]*)"`).exec(raw);
  return match ? decodeXmlText(match[1]) : undefined;
}

export function decodeXmlText(value: string): string {
  return value
    .replace(/&lt;/g, "<").replace(/&gt;/g, ">").replace(/&quot;/g, '"').replace(/&apos;/g, "'")
    .replace(/&#x([0-9a-fA-F]+);/g, (_, hex: string) => String.fromCodePoint(Number.parseInt(hex, 16)))
    .replace(/&#(\d+);/g, (_, dec: string) => String.fromCodePoint(Number.parseInt(dec, 10)))
    // `&amp;` last, so `&amp;lt;` decodes to the literal text `&lt;` rather than `<`.
    .replace(/&amp;/g, "&");
}

/**
 * Walk the tags of one XML part in order.
 *
 * Not a DOM, and not a general parser — just enough structure to know which
 * element a piece of text belongs to, with the depth and count bounded so a
 * hostile part cannot run away.
 */
export function* scanXml(xml: string, part: string): Generator<XmlToken> {
  assertSafeXml(xml, part);
  let cursor = 0;
  let depth = 0;
  let elements = 0;
  while (cursor < xml.length) {
    const open = xml.indexOf("<", cursor);
    if (open < 0) break;
    if (xml.startsWith("<!--", open)) {
      const end = xml.indexOf("-->", open);
      cursor = end < 0 ? xml.length : end + 3;
      continue;
    }
    if (xml.startsWith("<?", open)) {
      const end = xml.indexOf("?>", open);
      cursor = end < 0 ? xml.length : end + 2;
      continue;
    }
    const close = xml.indexOf(">", open);
    if (close < 0) break;
    const raw = xml.slice(open + 1, close);
    elements += 1;
    if (elements > MAX_ELEMENTS) throw new XmlScanError("XLSX_XML_TOO_MANY_ELEMENTS", part);

    const selfClosing = raw.endsWith("/");
    const isClose = raw.startsWith("/");
    const body = isClose ? raw.slice(1) : selfClosing ? raw.slice(0, -1) : raw;
    const nameMatch = /^([A-Za-z_][\w.-]*:)?([A-Za-z_][\w.-]*)/.exec(body.trimStart());
    const name = nameMatch ? nameMatch[2] : "";

    if (isClose) depth -= 1;
    else if (!selfClosing) depth += 1;
    if (depth > MAX_DEPTH) throw new XmlScanError("XLSX_XML_TOO_DEEP", part);

    const textStart = close + 1;
    const nextOpen = xml.indexOf("<", textStart);
    const rawText = xml.slice(textStart, nextOpen < 0 ? xml.length : nextOpen);
    if (rawText.length > MAX_TEXT) throw new XmlScanError("XLSX_XML_TEXT_TOO_LONG", part);

    yield { name, raw: body, kind: isClose ? "close" : selfClosing ? "selfClose" : "open", text: decodeXmlText(rawText) };
    cursor = close + 1;
  }
}
