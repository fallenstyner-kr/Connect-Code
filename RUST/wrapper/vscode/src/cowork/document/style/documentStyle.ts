/**
 * Document style tokens → the stylesheet an export writes (GUI_Plan 07 §7, 08 §3).
 *
 * Everything this module emits is derived from a validated token, never from a
 * string a document carried. That is the whole point: the path it replaces read
 * `metadata.css` and spliced it into `<style>` verbatim, so a document
 * containing `</style><script>…` produced an exported HTML file with a live
 * script in it. Nothing in the app ever wrote that key — only an agent, an
 * import, or a hand-edited `document.json` could.
 *
 * Two rules keep it that way:
 *
 *   1. **Normalize before use, never trust in place.** `normalizeDocumentStyle`
 *      is total: any input, including nothing at all, yields a valid style.
 *      Out-of-range numbers are clamped rather than rejected, because a
 *      document that will not export is worse than one that exports at a sane
 *      size.
 *   2. **Emit from tokens, never from text.** No function here interpolates a
 *      caller-supplied string into a declaration. Colours are re-serialised
 *      from a strict hex match, not passed through.
 *
 * 로그 계약: 없음. 순수 변환이고 I/O도 부작용도 없다. 거부한 값은 조용히 기본값이 되는데,
 * 스타일 하나 때문에 내보내기를 실패시키는 것은 균형이 맞지 않기 때문이다.
 */

import type { ColorValue } from "../../contracts/common.js";
import type { DocumentFontToken, DocumentStyleV1, DocumentTheme } from "../../contracts/style.js";

/** Curated stacks. The document stores the token; this table is the only place the CSS lives. */
const FONT_STACKS: Record<DocumentFontToken, string> = {
  sans: "'Segoe UI', system-ui, -apple-system, sans-serif",
  serif: "Georgia, 'Times New Roman', serif",
  mono: "'Cascadia Mono', Consolas, 'Courier New', monospace",
  "korean-sans": "'Malgun Gothic', 'Noto Sans KR', 'Apple SD Gothic Neo', sans-serif",
  "korean-serif": "'Noto Serif KR', Batang, serif",
};

export const DOCUMENT_FONT_TOKENS = Object.keys(FONT_STACKS) as DocumentFontToken[];

/** Bounds, in the units the token is stored in. */
export const STYLE_LIMITS = {
  baseFontSize: { min: 8, max: 32 },
  lineHeight: { min: 1, max: 3 },
  headingScale: { min: 1, max: 2 },
  pageMargin: { min: 0, max: 60 },
} as const;

export const DEFAULT_DOCUMENT_THEME: DocumentTheme = {
  fontFamily: "korean-sans",
  codeFontFamily: "mono",
  baseFontSize: 11,
  lineHeight: 1.6,
  headingScale: 1.25,
  textColor: { hex: "#222222" },
  accentColor: { hex: "#2563eb" },
  pageMargin: 20,
};

export const DEFAULT_DOCUMENT_STYLE: DocumentStyleV1 = {
  schemaVersion: 1,
  theme: { ...DEFAULT_DOCUMENT_THEME },
};

/**
 * `#rgb`, `#rrggbb` or `#rrggbbaa`, and nothing else.
 *
 * Not a general CSS colour parser on purpose. `rgb()`, `var()` and named
 * colours all open a parenthesis or a reference that a validator has to
 * understand — and the one thing a colour must never do here is carry
 * something the emitter will hand to a CSS parser unexamined.
 */
export function isSafeCssColor(value: unknown): value is string {
  return typeof value === "string" && /^#(?:[0-9a-fA-F]{3}|[0-9a-fA-F]{6}|[0-9a-fA-F]{8})$/.test(value);
}

/**
 * Read a style off untrusted content.
 *
 * Total by construction: `undefined`, a string, an array, a hostile object —
 * all yield the default style. Recognised fields are clamped or enum-checked
 * one at a time, so one bad field costs that field rather than the whole theme.
 */
export function normalizeDocumentStyle(value: unknown): DocumentStyleV1 {
  const theme = { ...DEFAULT_DOCUMENT_THEME };
  /*
   * No shape guard on the way in, deliberately. Reading a property off a
   * string, a number or an array yields `undefined` in JavaScript, and the
   * truthiness check below covers `null` — so a `typeof === "object"` test here
   * could not be made to fail by any input, and a reader who trusts it stops
   * looking at the per-field validation that is doing the actual work.
   */
  const rawTheme = (value as { theme?: Record<string, unknown> } | undefined)?.theme;
  if (rawTheme) {
    theme.fontFamily = fontToken(rawTheme.fontFamily, theme.fontFamily);
    theme.codeFontFamily = fontToken(rawTheme.codeFontFamily, theme.codeFontFamily);
    theme.baseFontSize = clamp(rawTheme.baseFontSize, STYLE_LIMITS.baseFontSize, theme.baseFontSize);
    theme.lineHeight = clamp(rawTheme.lineHeight, STYLE_LIMITS.lineHeight, theme.lineHeight);
    theme.headingScale = clamp(rawTheme.headingScale, STYLE_LIMITS.headingScale, theme.headingScale);
    theme.pageMargin = clamp(rawTheme.pageMargin, STYLE_LIMITS.pageMargin, theme.pageMargin);
    theme.textColor = color(rawTheme.textColor, theme.textColor);
    theme.accentColor = color(rawTheme.accentColor, theme.accentColor);
  }
  return { schemaVersion: 1, theme };
}

/** Read the style a document is carrying, defaulting when it carries none. */
export function documentStyleOf(metadata: unknown): DocumentStyleV1 {
  return normalizeDocumentStyle((metadata as { style?: unknown } | undefined)?.style);
}

/**
 * The stylesheet for a document, built entirely from validated tokens.
 *
 * Heading sizes come from `headingScale` compounding down from h1 so the scale
 * is one number the user can reason about rather than six they have to keep
 * consistent.
 */
export function documentStyleCss(style: DocumentStyleV1): string {
  const theme = normalizeDocumentStyle(style).theme;
  const body = FONT_STACKS[theme.fontFamily];
  const code = FONT_STACKS[theme.codeFontFamily];
  const text = theme.textColor.hex;
  const accent = theme.accentColor.hex;
  const size = round(theme.baseFontSize);
  const headings = [1, 2, 3, 4, 5, 6]
    .map((level) => {
      const factor = Math.pow(theme.headingScale, 7 - level) / theme.headingScale;
      return `h${level} { font-size: ${round(factor)}em; line-height: 1.25; }`;
    })
    .join("\n");

  return `body {
  font-family: ${body};
  font-size: ${size}pt;
  line-height: ${round(theme.lineHeight)};
  color: ${text};
  margin: ${round(theme.pageMargin)}mm;
}
${headings}
a { color: ${accent}; }
blockquote { border-left: 3px solid ${accent}; margin-left: 0; padding-left: 1em; }
hr { border: none; border-top: 1px solid ${accent}; }
code, pre { font-family: ${code}; }
pre { background: #f5f5f5; padding: 0.8em; border-radius: 3px; overflow-x: auto; }
table { border-collapse: collapse; }
th, td { border: 1px solid #ddd; padding: 0.4em 0.6em; }
img { max-width: 100%; }`;
}

/** `@page` for paged exports. Separate because HTML has no use for it. */
export function documentPageCss(style: DocumentStyleV1, pageSize: string): string {
  const theme = normalizeDocumentStyle(style).theme;
  // `pageSize` reaches a declaration, so it is matched against the paper names
  // CSS defines rather than interpolated. An unknown value becomes A4.
  const size = /^(A3|A4|A5|Letter|Legal|Tabloid)$/i.test(pageSize) ? pageSize : "A4";
  return `@page { size: ${size}; margin: ${round(theme.pageMargin)}mm; }`;
}

function fontToken(value: unknown, fallback: DocumentFontToken): DocumentFontToken {
  return typeof value === "string" && value in FONT_STACKS ? (value as DocumentFontToken) : fallback;
}

function clamp(value: unknown, limits: { min: number; max: number }, fallback: number): number {
  if (typeof value !== "number" || !Number.isFinite(value)) return fallback;
  return Math.min(limits.max, Math.max(limits.min, value));
}

function color(value: unknown, fallback: ColorValue): ColorValue {
  const hex = (value as { hex?: unknown } | undefined)?.hex;
  // Re-created from the matched text rather than passed through, so nothing
  // else the object carried can ride along.
  return isSafeCssColor(hex) ? { hex } : fallback;
}

/** Two decimals is finer than any of these values can be perceived at. */
function round(value: number): number {
  return Math.round(value * 100) / 100;
}
