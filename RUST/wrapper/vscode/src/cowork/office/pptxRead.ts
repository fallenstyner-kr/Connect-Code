/**
 * A deliberately small PresentationML reader (GUI_Plan 43 §6.3).
 *
 * Simpler than its spreadsheet counterpart, and for a structural reason: a slide
 * has no formulas, no shared-string table and no number formats, so there is no
 * "the value shown is not the value stored" problem to model. Text is text.
 *
 * What it reads: the slide list (in presentation order, via the relationship
 * ids), each slide's text runs in shape order, and the speaker notes. What it
 * refuses: the same unsafe-part set the workbook reader refuses, because a
 * `.pptm` with a macro project is exactly as unwelcome here.
 *
 * MUST NOT import vscode, electron, or DOM APIs.
 */

import { readZipEntryNames, readZipPartText } from "./ooxmlRead.js";
import { attr, scanXml, XmlScanError } from "./xmlScan.js";

export class PptxReadError extends Error {
  constructor(readonly code: string, detail?: string) {
    super(detail ? `${code}: ${detail}` : code);
    this.name = "PptxReadError";
  }
}

/**
 * Parts whose presence means the deck can do more than show slides.
 *
 * Same reasoning as the workbook reader: `validateOfficePackage` checks packages
 * this repository *wrote*, and its premise ("the writer cannot emit that") does
 * not hold for a file the user pointed at.
 */
const UNSAFE_PART_MARKERS: readonly string[] = [
  "vbaProject",
  "activeX",
  "oleObject",
  "embeddings/",
  "customUI",
  "_xmlsignatures/",
  "EncryptionInfo",
];

export interface SlideInfo {
  /** 1-based position in presentation order. */
  index: number;
  /** Package path of the slide part. */
  part: string;
  /** First text run on the slide, which is what the writer puts in the title placeholder. */
  title: string;
}

export interface SlideText {
  index: number;
  title: string;
  /** Every text run on the slide, in shape order, title included. */
  text: string[];
  notes?: string;
}

function run<T>(part: string, body: () => T): T {
  try {
    return body();
  } catch (error) {
    if (error instanceof XmlScanError) throw new PptxReadError(error.code, part);
    throw error;
  }
}

function assertSafePresentation(bytes: Uint8Array): string[] {
  const names = readZipEntryNames(bytes);
  for (const name of names) {
    for (const marker of UNSAFE_PART_MARKERS) {
      if (name.toLowerCase().includes(marker.toLowerCase())) throw new PptxReadError("PPTX_UNSAFE_PART", marker);
    }
  }
  if (!names.includes("ppt/presentation.xml")) throw new PptxReadError("PPTX_NOT_A_PRESENTATION", "ppt/presentation.xml is missing");
  return names;
}

/** `rId3` → `ppt/slides/slide1.xml`, resolved against `ppt/`. */
function relationships(bytes: Uint8Array, part: string, base: string): Map<string, string> {
  const xml = readZipPartText(bytes, part);
  const map = new Map<string, string>();
  if (!xml) return map;
  run(part, () => {
    for (const token of scanXml(xml, part)) {
      if (token.name !== "Relationship" || token.kind === "close") continue;
      const id = attr(token.raw, "Id");
      const target = attr(token.raw, "Target");
      if (!id || !target) continue;
      // Targets are relative to the referring part's directory; `../` climbs out
      // of it, and an absolute target is anchored at the package root.
      map.set(id, target.startsWith("/") ? target.slice(1) : normalizeRelative(base, target));
    }
    return undefined;
  });
  return map;
}

function normalizeRelative(base: string, target: string): string {
  const segments = base.split("/").filter(Boolean);
  for (const segment of target.split("/")) {
    if (segment === "" || segment === ".") continue;
    if (segment === "..") segments.pop();
    else segments.push(segment);
  }
  return segments.join("/");
}

/** Slide parts in presentation order. */
function slideParts(bytes: Uint8Array): string[] {
  const xml = readZipPartText(bytes, "ppt/presentation.xml");
  if (!xml) throw new PptxReadError("PPTX_NOT_A_PRESENTATION", "ppt/presentation.xml is unreadable");
  const rels = relationships(bytes, "ppt/_rels/presentation.xml.rels", "ppt");
  const parts: string[] = [];
  run("ppt/presentation.xml", () => {
    for (const token of scanXml(xml, "ppt/presentation.xml")) {
      if (token.name !== "sldId" || token.kind === "close") continue;
      // `<p:sldId id="256" r:id="rId3"/>` carries TWO attributes whose local name
      // is `id`: the slide's own number, and the relationship key. A local-name
      // lookup returns whichever appears first — the number — and every slide
      // then resolves to nothing. The relationship must be matched WITH its
      // prefix, so it is read explicitly rather than through `attr`.
      const relationshipId = /\sr:id\s*=\s*"([^"]*)"/.exec(token.raw)?.[1];
      const resolved = relationshipId ? rels.get(relationshipId) : undefined;
      if (resolved) parts.push(resolved);
    }
    return undefined;
  });
  return parts;
}

/** Every `<a:t>` run in the part, in document order. */
function textRuns(bytes: Uint8Array, part: string): string[] {
  const xml = readZipPartText(bytes, part);
  if (!xml) return [];
  const runs: string[] = [];
  run(part, () => {
    for (const token of scanXml(xml, part)) {
      if (token.name === "t" && token.kind !== "close" && token.text.length > 0) runs.push(token.text);
    }
    return undefined;
  });
  return runs;
}

export interface PresentationDescription {
  slideCount: number;
  slides: SlideInfo[];
}

export function describePresentation(bytes: Uint8Array): PresentationDescription {
  assertSafePresentation(bytes);
  const parts = slideParts(bytes);
  return {
    slideCount: parts.length,
    slides: parts.map((part, index) => ({
      index: index + 1,
      part,
      // The writer puts the title in the first placeholder, so the first run is
      // it. A deck from elsewhere may order shapes differently — reported as
      // "the first text on the slide", which is what it is.
      title: textRuns(bytes, part)[0] ?? "",
    })),
  };
}

/** Text of every slide, or of one slide when `slide` is given (1-based). */
export function readPresentationText(bytes: Uint8Array, slide?: number): SlideText[] {
  assertSafePresentation(bytes);
  const parts = slideParts(bytes);
  if (slide !== undefined) {
    if (!Number.isInteger(slide) || slide < 1 || slide > parts.length) {
      throw new PptxReadError("PPTX_SLIDE_OUT_OF_RANGE", `${slide} (the deck has ${parts.length} slides)`);
    }
  }
  const wanted = slide === undefined ? parts.map((_, index) => index) : [slide - 1];
  return wanted.map((index) => {
    const part = parts[index];
    const text = textRuns(bytes, part);
    const relsPart = part.replace(/([^/]+)$/, "_rels/$1.rels");
    const notesTarget = [...relationships(bytes, relsPart, part.split("/").slice(0, -1).join("/")).values()]
      .find((target) => target.includes("notesSlide"));
    const notes = notesTarget ? textRuns(bytes, notesTarget).join("\n") : undefined;
    return {
      index: index + 1,
      title: text[0] ?? "",
      text,
      ...(notes && notes.length > 0 ? { notes } : {}),
    };
  });
}
