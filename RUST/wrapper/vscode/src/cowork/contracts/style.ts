/**
 * Cowork Domain Contracts — Document style tokens
 *
 * The style of a `kind:"document"` Artifact, as **semantic tokens only**.
 *
 * There is deliberately no CSS string anywhere in this contract, and no free
 * font-family field. Before this existed, `htmlExport` read
 * `metadata.css` — an arbitrary string — and spliced it straight into a
 * `<style>` block. Nothing in the app ever wrote that key, so the only things
 * that could were an agent authoring the document, an HTML import, or someone
 * editing `document.json`: exactly the untrusted sources GUI_Plan 08 §3 says
 * must never reach the canonical model. `</style><script>…` escaped the block,
 * and the exported file is something the user opens and shares.
 *
 * A free `fontFamily` string would be the same hole one declaration lower down
 * (`font-family: x; } body { background: url(...)`), which is why families are
 * an enum resolved to a curated stack at emit time.
 *
 * MUST NOT import vscode, electron, or DOM APIs.
 * Reference: GUI_Plan/07 §7, GUI_Plan/08 §3
 */

import type { ColorValue } from "./common.js";

/** Curated font stacks. The token is stored; the stack is chosen at emit time. */
export type DocumentFontToken = "sans" | "serif" | "mono" | "korean-sans" | "korean-serif";

export interface DocumentTheme {
  /** Body text. */
  fontFamily: DocumentFontToken;
  /** Code blocks and inline code. */
  codeFontFamily: DocumentFontToken;
  /** Body size in points. */
  baseFontSize: number;
  /** Multiplier applied to the body size. */
  lineHeight: number;
  /** Ratio between consecutive heading levels. */
  headingScale: number;
  textColor: ColorValue;
  /** Links, callouts, rules. */
  accentColor: ColorValue;
  /** Page margin in millimetres. Honoured by paged exports. */
  pageMargin: number;
}

export interface DocumentStyleV1 {
  schemaVersion: 1;
  theme: DocumentTheme;
}
