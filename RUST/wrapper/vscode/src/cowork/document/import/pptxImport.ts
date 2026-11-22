/**
 * Cowork Document — PPTX Import
 *
 * Turns a PowerPoint deck into a CoworkDocumentV1 so that attaching a `.pptx`
 * produces a document the user can read and edit, rather than an opaque blob.
 *
 * Before this existed, `.pptx` was not in the importer's extension list, so it
 * fell through to the asset path — where `validateAsset` treats an unknown
 * media type as a *warning*, not an error. The file was therefore accepted and
 * stored with none of its text extracted: no failure to see, and nothing
 * usable either.
 *
 * The mapping is deliberately flat. A deck is shapes on a canvas and this AST
 * is a linear document; there is no honest way to preserve layout, so the
 * import keeps what survives the translation — the reading order of the text —
 * and says so rather than pretending otherwise.
 *
 *   slide  → heading (level 2), its title or "Slide N"
 *   runs   → one paragraph each, in shape order, title excluded
 *   notes  → a blockquote after the slide's text
 *
 * Bytes are read by `pptxRead`, which already refuses a hostile package
 * (`assertSafePresentation`) before any part is parsed.
 *
 * MUST NOT import vscode, electron, or DOM APIs.
 */

import type {
  CoworkDocumentV1,
  BlockNode,
  ParagraphNode,
  HeadingNode,
  BlockquoteNode,
} from "../../contracts/document.js";
import { generateId } from "../../contracts/common.js";
import { readPresentationText } from "../../office/pptxRead.js";

/**
 * Caps for one import.
 *
 * A deck is untrusted input, and an AST large enough to freeze the editor is a
 * worse outcome than a truncated one — provided the truncation is *stated*. A
 * silently short document reads as a complete document.
 */
export interface PptxImportLimits {
  /** Slides to import. Beyond this the import stops and says how many remain. */
  maxSlides: number;
  /** Text runs kept per slide. */
  maxRunsPerSlide: number;
  /** Characters kept per run. */
  maxRunChars: number;
}

export const DEFAULT_PPTX_IMPORT_LIMITS: PptxImportLimits = {
  maxSlides: 500,
  maxRunsPerSlide: 200,
  maxRunChars: 4000,
};

function paragraph(text: string): ParagraphNode {
  return { type: "paragraph", nodeId: generateId("node"), content: [{ type: "text", text }] };
}

function heading(level: HeadingNode["level"], text: string): HeadingNode {
  return { type: "heading", nodeId: generateId("node"), level, content: [{ type: "text", text }] };
}

function blockquote(text: string): BlockquoteNode {
  return { type: "blockquote", nodeId: generateId("node"), content: [paragraph(text)] };
}

/**
 * Import a PPTX buffer as a CoworkDocumentV1.
 *
 * Throws `PptxReadError` from the reader when the package itself is unusable —
 * the caller decides whether that fails the whole import or just this file.
 */
export function pptxToCoworkDocument(
  bytes: Uint8Array,
  limits: PptxImportLimits = DEFAULT_PPTX_IMPORT_LIMITS,
): CoworkDocumentV1 {
  const slides = readPresentationText(bytes);
  const nodes: BlockNode[] = [];
  const shown = Math.min(slides.length, Math.max(0, limits.maxSlides));

  for (let index = 0; index < shown; index += 1) {
    const slide = slides[index]!;
    const title = slide.title.trim();
    nodes.push(heading(2, title.length > 0 ? clamp(title, limits.maxRunChars) : `Slide ${slide.index}`));

    // The title is the first run; emitting it again as body text would double
    // every slide's heading.
    const body = title.length > 0 ? slide.text.slice(1) : slide.text;
    let kept = 0;
    for (const run of body) {
      const text = run.trim();
      if (text.length === 0) continue;
      if (kept >= limits.maxRunsPerSlide) {
        nodes.push(paragraph(`… ${body.length - kept} more text runs on this slide were not imported`));
        break;
      }
      nodes.push(paragraph(clamp(text, limits.maxRunChars)));
      kept += 1;
    }

    if (slide.notes && slide.notes.trim().length > 0) {
      nodes.push(blockquote(clamp(slide.notes.trim(), limits.maxRunChars)));
    }
  }

  if (slides.length > shown) {
    nodes.push(paragraph(`… ${slides.length - shown} more slides were not imported (limit ${limits.maxSlides})`));
  }
  if (nodes.length === 0) {
    nodes.push(paragraph("This presentation contained no readable text."));
  }

  return { schemaVersion: 1, doc: { type: "doc", content: nodes } };
}

function clamp(text: string, max: number): string {
  return text.length <= max ? text : `${text.slice(0, max)}…`;
}
