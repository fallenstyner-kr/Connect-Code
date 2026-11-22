/**
 * Cowork document → PPTX, generated in process (GUI_Plan 40 §7).
 *
 * The plan routed this through the `ykuwai/ppt-mcp` sidecar, which drove
 * PowerPoint over COM. That required PowerPoint installed, an interactive
 * desktop session, a signed sidecar on disk, and a preflight for each — every
 * one of which is a way for "내보내기" to simply not work. A PPTX is a ZIP of
 * XML parts, so it is written here directly and works with no Office present.
 *
 * Slide model, deliberately plain:
 *   - a level-1/2 heading starts a new slide and becomes its title,
 *   - the blocks under it become body bullets,
 *   - content before any heading goes on a leading slide.
 *
 * A presentation needs a slide master, a slide layout and a theme or
 * PowerPoint refuses the file, so minimal versions of all three are emitted.
 *
 * MUST NOT import vscode, electron, or DOM APIs.
 */

import type { ExportRenderer } from "../../business/CoworkExportService.js";
import type {
  BlockNode,
  CoworkDocumentV1,
  TextNode,
} from "../../contracts/document.js";
import { validateOfficePackage, type OfficePackageKind } from "../../office/ooxmlValidator.js";
// GUI_Plan 43 §6.2: the presentation writer moved to office/pptxBuild.ts so the
// `ppt_create` tool and this exporter emit the same bytes from one implementation.
import { buildPresentation, PPTX_LIMITS, type SlideSpec } from "../../office/pptxBuild.js";

// Ceilings come from the shared writer so the exporter and the `ppt_create`
// tool cannot disagree about what a valid deck is.
const MAX_SLIDES = PPTX_LIMITS.maxSlides;
const MAX_BULLETS_PER_SLIDE = PPTX_LIMITS.maxBulletsPerSlide;
const MAX_BULLET_CHARS = PPTX_LIMITS.maxBulletChars;
const MAX_TITLE_CHARS = PPTX_LIMITS.maxTitleChars;

/**
 * A Cowork document slide is text only — the writer's richer `SlideSpec`
 * (image/table/notes) is for `ppt_create`. Mapping a document's tables and
 * images onto those fields is a separate change to what this export *shows*,
 * and this refactor deliberately does not make it.
 */
type Slide = Pick<SlideSpec, "title" | "bullets">;

export const pptxExportRenderer: ExportRenderer = {
  format: "pptx" as const,
  async render(input): Promise<Uint8Array> {
    const document = input.content as unknown as CoworkDocumentV1;
    if (!document || typeof document !== "object" || !Array.isArray(document.doc?.content)) {
      throw new Error("PPTX_DOCUMENT_INVALID");
    }
    input.signal.throwIfAborted();
    const slides = buildSlides(document);
    input.signal.throwIfAborted();
    return validated(buildPresentation(slides), "pptx");
  },
};

/**
 * Check the finished package before it can reach the user's disk.
 *
 * `CoworkExportService.runExport` writes whatever `render` returns straight to
 * a temp file and renames it over the destination, so this is the last point at
 * which a malformed or policy-violating package can be stopped. The validator
 * reads the archive with its own central-directory parser rather than trusting
 * `buildZip`'s bookkeeping, so it is a real second opinion and not a restatement
 * of what the writer intended.
 *
 * `ooxmlValidator` was written for this and then never called — `code-map.md`
 * and `explan/28` both described it as guarding every export while no
 * production file imported it (2026-08-07, GUI_Plan 44 T4).
 */
function validated(bytes: Uint8Array, kind: OfficePackageKind): Uint8Array {
  const result = validateOfficePackage(bytes, kind);
  if (!result.ok) throw new Error(`OOXML_VALIDATION_FAILED: ${result.errors.join(", ")}`);
  return bytes;
}

/**
 * A name for the opening slide.
 *
 * `CoworkDocumentV1` has no title field, so the deck falls back to the
 * artifact's stored metadata and then to the first heading. Naming the slide
 * "문서" is the last resort, not the first guess.
 */
function documentTitle(document: CoworkDocumentV1): string {
  const stored = document.metadata?.title;
  if (typeof stored === "string" && stored.trim().length > 0) return stored.trim().slice(0, MAX_TITLE_CHARS);
  const heading = document.doc.content.find((node) => node.type === "heading");
  if (heading && heading.type === "heading") {
    const text = inlineText(heading.content);
    if (text.length > 0) return text.slice(0, MAX_TITLE_CHARS);
  }
  return "문서";
}

function buildSlides(document: CoworkDocumentV1): Slide[] {
  const slides: Slide[] = [];
  const fallbackTitle = documentTitle(document);
  let current: Slide | null = null;

  const push = (bullet: string): void => {
    if (bullet.length === 0) return;
    if (!current) current = { title: fallbackTitle, bullets: [] };
    if (current.bullets.length >= MAX_BULLETS_PER_SLIDE) return;
    current.bullets.push(bullet.slice(0, MAX_BULLET_CHARS));
  };

  const commit = (): void => {
    if (!current) return;
    slides.push(current);
    current = null;
  };

  for (const node of document.doc.content) {
    if (slides.length >= MAX_SLIDES) break;
    // Only the top two heading levels break slides. Deeper headings stay as
    // body lines, otherwise a document with h4 subsections produces a deck of
    // near-empty slides.
    if (node.type === "heading" && node.level <= 2) {
      commit();
      current = { title: inlineText(node.content).slice(0, MAX_TITLE_CHARS) || "제목 없음", bullets: [] };
      continue;
    }
    for (const line of blockToLines(node)) push(line);
  }
  commit();

  if (slides.length === 0) {
    slides.push({ title: fallbackTitle, bullets: ["내용 없음"] });
  }
  return slides;
}

function blockToLines(node: BlockNode): string[] {
  switch (node.type) {
    case "heading":
      return [inlineText(node.content)];
    case "paragraph":
      return [inlineText(node.content)];
    case "bulletList":
    case "orderedList":
      return node.content.flatMap((item) => item.content.flatMap(blockToLines));
    case "blockquote":
    case "callout":
      return node.content.flatMap(blockToLines);
    case "codeBlock":
      return node.code.split("\n").slice(0, MAX_BULLETS_PER_SLIDE);
    case "table":
      // A table rendered as bullets would be unreadable; name it instead of
      // silently dropping it, so the deck does not misrepresent the document.
      return [`[표 ${node.content.length}행]`];
    case "image":
      return [`[이미지: ${node.caption || node.alt || "설명 없음"}]`];
    case "horizontalRule":
    case "pageBreak":
    case "opaque":
      return [];
    default:
      return [];
  }
}

function inlineText(nodes: readonly TextNode[]): string {
  return nodes.map((node) => node.text ?? "").join("").trim();
}
