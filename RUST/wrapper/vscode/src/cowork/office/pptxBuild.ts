/**
 * The PPTX writer core (GUI_Plan 43 §6.2).
 *
 * Lifted out of `document/export/pptxExport.ts`, which now keeps only the
 * document→slide mapping. Two callers need the same writer — the Cowork export
 * and the `ppt_create` tool — and the alternative was a second writer that
 * agrees with this one until someone edits one of them.
 *
 * Three things came with the move, all of them things the old writer represented
 * as text and now represents as real content (explan/28's two "Not done" items):
 *
 * 1. **Images are embedded as picture parts.** `[이미지: …]` became a `<p:pic>`
 *    with its own media part and slide relationship.
 * 2. **Tables render as `<a:tbl>`.** `[표 3행]` became a real grid.
 * 3. **Speaker notes** get a notes slide when asked for.
 *
 * That forced one structural change: slide relationships used to be a single
 * shared constant (every slide pointed at the same layout and nothing else).
 * They are per-slide now, because a slide with two images has relationships no
 * other slide has. The text-only output is unchanged byte for byte, which the
 * existing 17 export tests prove.
 *
 * MUST NOT import vscode, electron, or DOM APIs.
 */

import { buildZip, escapeXml, type ZipEntry } from "./ooxmlZip.js";

/** 16:9 at the OOXML EMU scale (914400 EMU per inch). */
export const SLIDE_WIDTH_EMU = 12_192_000;
export const SLIDE_HEIGHT_EMU = 6_858_000;

export const PPTX_LIMITS = {
  maxSlides: 300,
  maxBulletsPerSlide: 24,
  maxBulletChars: 1_000,
  maxTitleChars: 200,
  maxNotesChars: 4_000,
  /** §6.3: table shape. */
  maxTableRows: 20,
  maxTableColumns: 10,
  maxTableCellChars: 500,
  /** §12.2 item 3: per-image and whole-document ceilings, so a legal combination
   * of "4 images × 100 slides × 4 MiB" cannot reach 1.6 GiB. */
  maxImagesPerSlide: 4,
  maxImageBytes: 4 * 1024 * 1024,
  maxImagePixels: 40_000_000,
  maxDocumentImageBytes: 32 * 1024 * 1024,
  maxDocumentImagePixels: 100_000_000,
} as const;

/** An image already read, magic-checked and measured by the caller. */
export interface SlideImage {
  bytes: Uint8Array;
  /** `image/png` or `image/jpeg` only — decided by magic bytes, never by extension. */
  mime: "image/png" | "image/jpeg";
  width: number;
  height: number;
  caption?: string;
}

export interface SlideTable {
  /** Row-major cell text. Row 0 renders as a header. */
  rows: string[][];
}

export interface SlideSpec {
  title: string;
  bullets: string[];
  table?: SlideTable;
  image?: SlideImage;
  notes?: string;
}

/** Thrown for a spec the writer refuses to render. */
export class PptxBuildError extends Error {
  constructor(readonly code: string, detail?: string) {
    super(detail ? `${code}: ${detail}` : code);
    this.name = "PptxBuildError";
  }
}

/* --------------------------------- shapes --------------------------------- */

function textBody(placeholder: "title" | "body", lines: readonly string[]): string {
  const paragraphs = lines.length > 0
    ? lines.map((line) => `<a:p><a:r><a:rPr lang="ko-KR" dirty="0"/><a:t>${escapeXml(line)}</a:t></a:r></a:p>`).join("")
    : `<a:p><a:endParaRPr lang="ko-KR"/></a:p>`;
  const offsetY = placeholder === "title" ? 685800 : 1828800;
  const height = placeholder === "title" ? 1143000 : 4114800;
  const index = placeholder === "title" ? 0 : 1;
  const type = placeholder === "title" ? ' type="title"' : ' type="body" idx="1"';
  return `<p:sp><p:nvSpPr>`
    + `<p:cNvPr id="${index + 2}" name="${placeholder}"/>`
    + `<p:cNvSpPr><a:spLocks noGrp="1"/></p:cNvSpPr>`
    + `<p:nvPr><p:ph${type}/></p:nvPr>`
    + `</p:nvSpPr>`
    + `<p:spPr><a:xfrm><a:off x="838200" y="${offsetY}"/><a:ext cx="10515600" cy="${height}"/></a:xfrm></p:spPr>`
    + `<p:txBody><a:bodyPr/><a:lstStyle/>${paragraphs}</p:txBody>`
    + `</p:sp>`;
}

/**
 * A graphic-frame table.
 *
 * Column widths are equal and row heights are nominal — PowerPoint recomputes
 * both on open. Writing a fixed grid is what makes the table an actual table
 * rather than the `[표 N행]` placeholder it used to be, and getting the widths
 * imperfect is not a correctness problem the way a missing `<a:tbl>` is.
 */
function tableXml(table: SlideTable, shapeId: number): string {
  const columns = Math.max(1, ...table.rows.map((row) => row.length));
  const width = 10_515_600;
  const columnWidth = Math.floor(width / columns);
  const rowHeight = 370_840;

  const grid = `<a:tblGrid>${Array.from({ length: columns }, () => `<a:gridCol w="${columnWidth}"/>`).join("")}</a:tblGrid>`;
  const rows = table.rows.map((row, rowIndex) => {
    const cells = Array.from({ length: columns }, (_, columnIndex) => {
      const text = row[columnIndex] ?? "";
      // Bold the header row, matching what the xlsx exporter does with a frozen
      // header — the two exports of one document should look related.
      const runProps = rowIndex === 0 ? `<a:rPr lang="ko-KR" b="1" dirty="0"/>` : `<a:rPr lang="ko-KR" dirty="0"/>`;
      const body = text.length > 0
        ? `<a:p><a:r>${runProps}<a:t>${escapeXml(text)}</a:t></a:r></a:p>`
        : `<a:p><a:endParaRPr lang="ko-KR"/></a:p>`;
      return `<a:tc><a:txBody><a:bodyPr/><a:lstStyle/>${body}</a:txBody><a:tcPr/></a:tc>`;
    }).join("");
    return `<a:tr h="${rowHeight}">${cells}</a:tr>`;
  }).join("");

  return `<p:graphicFrame>`
    + `<p:nvGraphicFramePr><p:cNvPr id="${shapeId}" name="table"/><p:cNvGraphicFramePr><a:graphicFrameLocks noGrp="1"/></p:cNvGraphicFramePr><p:nvPr/></p:nvGraphicFramePr>`
    + `<p:xfrm><a:off x="838200" y="1828800"/><a:ext cx="${width}" cy="${rowHeight * table.rows.length}"/></p:xfrm>`
    + `<a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/table">`
    + `<a:tbl><a:tblPr firstRow="1"/>${grid}${rows}</a:tbl>`
    + `</a:graphicData></a:graphic>`
    + `</p:graphicFrame>`;
}

/**
 * A picture shape, sized to fit the content area while keeping aspect ratio.
 *
 * `relationshipId` refers to a relationship this slide alone declares — which is
 * why slide rels stopped being a shared constant.
 */
function pictureXml(image: SlideImage, shapeId: number, relationshipId: string): string {
  const boxWidth = 10_515_600;
  const boxHeight = 4_114_800;
  // Guard against a zero dimension reaching the scale factor. The caller already
  // refuses undecodable images; this keeps the arithmetic total regardless.
  const safeWidth = Math.max(1, image.width);
  const safeHeight = Math.max(1, image.height);
  const scale = Math.min(boxWidth / (safeWidth * 9525), boxHeight / (safeHeight * 9525), 1);
  // 9525 EMU per pixel at 96 DPI.
  const cx = Math.max(1, Math.round(safeWidth * 9525 * scale));
  const cy = Math.max(1, Math.round(safeHeight * 9525 * scale));
  const offsetX = 838200 + Math.max(0, Math.round((boxWidth - cx) / 2));

  return `<p:pic>`
    + `<p:nvPicPr>`
    + `<p:cNvPr id="${shapeId}" name="image${shapeId}"${image.caption ? ` descr="${escapeXml(image.caption.slice(0, 200))}"` : ""}/>`
    + `<p:cNvPicPr><a:picLocks noChangeAspect="1"/></p:cNvPicPr><p:nvPr/>`
    + `</p:nvPicPr>`
    + `<p:blipFill><a:blip r:embed="${relationshipId}"/><a:stretch><a:fillRect/></a:stretch></p:blipFill>`
    + `<p:spPr><a:xfrm><a:off x="${offsetX}" y="1828800"/><a:ext cx="${cx}" cy="${cy}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr>`
    + `</p:pic>`;
}

function slideXml(slide: SlideSpec, imageRelationshipId: string | undefined): string {
  // Shape ids 1-3 are taken by the group, title and body. Extra shapes continue
  // from 4 so every id in the tree stays unique — PowerPoint rejects duplicates.
  let nextShapeId = 4;
  const extras: string[] = [];
  if (slide.table) extras.push(tableXml(slide.table, nextShapeId++));
  if (slide.image && imageRelationshipId) extras.push(pictureXml(slide.image, nextShapeId++, imageRelationshipId));

  return `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>`
    + `<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">`
    + `<p:cSld><p:spTree>`
    + `<p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr>`
    + `<p:grpSpPr/>`
    + textBody("title", [slide.title])
    + textBody("body", slide.bullets)
    + extras.join("")
    + `</p:spTree></p:cSld><p:clrMapOvr><a:overrideClrMapping bg1="lt1" tx1="dk1" bg2="lt2" tx2="dk2" accent1="accent1" accent2="accent2" accent3="accent3" accent4="accent4" accent5="accent5" accent6="accent6" hlink="hlink" folHlink="folHlink"/></p:clrMapOvr>`
    + `</p:sld>`;
}

/**
 * Relationships for one slide.
 *
 * Always the layout as `rId1`; an image adds `rId2`, notes add the next id. The
 * old writer shared a single frozen string across every slide, which was correct
 * exactly as long as no slide could carry anything of its own.
 */
function slideRels(imageTarget: string | undefined, notesTarget: string | undefined): string {
  const parts = [`<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout" Target="../slideLayouts/slideLayout1.xml"/>`];
  let next = 2;
  if (imageTarget) parts.push(`<Relationship Id="rId${next++}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="${imageTarget}"/>`);
  if (notesTarget) parts.push(`<Relationship Id="rId${next++}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/notesSlide" Target="${notesTarget}"/>`);
  return `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>`
    + `<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">`
    + parts.join("")
    + `</Relationships>`;
}

function notesSlideXml(notes: string): string {
  return `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>`
    + `<p:notes xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">`
    + `<p:cSld><p:spTree>`
    + `<p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/>`
    + `<p:sp><p:nvSpPr><p:cNvPr id="2" name="Notes Placeholder"/><p:cNvSpPr><a:spLocks noGrp="1"/></p:cNvSpPr><p:nvPr><p:ph type="body" idx="1"/></p:nvPr></p:nvSpPr>`
    + `<p:spPr/><p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:rPr lang="ko-KR" dirty="0"/><a:t>${escapeXml(notes)}</a:t></a:r></a:p></p:txBody>`
    + `</p:sp>`
    + `</p:spTree></p:cSld></p:notes>`;
}

const NOTES_RELS = `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>`
  + `<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">`
  + `</Relationships>`;

const SLIDE_LAYOUT = `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>`
  + `<p:sldLayout xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" type="obj" preserve="1">`
  + `<p:cSld name="Title and Content"><p:spTree>`
  + `<p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/>`
  + `</p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sldLayout>`;

const SLIDE_LAYOUT_RELS = `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>`
  + `<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">`
  + `<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster" Target="../slideMasters/slideMaster1.xml"/>`
  + `</Relationships>`;

const SLIDE_MASTER = `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>`
  + `<p:sldMaster xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">`
  + `<p:cSld><p:spTree>`
  + `<p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/>`
  + `</p:spTree></p:cSld>`
  + `<p:clrMap bg1="lt1" tx1="dk1" bg2="lt2" tx2="dk2" accent1="accent1" accent2="accent2" accent3="accent3" accent4="accent4" accent5="accent5" accent6="accent6" hlink="hlink" folHlink="folHlink"/>`
  + `<p:sldLayoutIdLst><p:sldLayoutId id="2147483649" r:id="rId1"/></p:sldLayoutIdLst>`
  + `</p:sldMaster>`;

const SLIDE_MASTER_RELS = `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>`
  + `<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">`
  + `<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout" Target="../slideLayouts/slideLayout1.xml"/>`
  + `<Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/theme" Target="../theme/theme1.xml"/>`
  + `</Relationships>`;

/** A theme is mandatory. This is the smallest one PowerPoint accepts. */
function themeXml(): string {
  const scheme = ["dk1", "lt1", "dk2", "lt2", "accent1", "accent2", "accent3", "accent4", "accent5", "accent6", "hlink", "folHlink"];
  const colors = ["000000", "FFFFFF", "44546A", "E7E6E6", "4472C4", "ED7D31", "A5A5A5", "FFC000", "5B9BD5", "70AD47", "0563C1", "954F72"];
  const clrScheme = scheme
    .map((name, index) => `<a:${name}><a:srgbClr val="${colors[index]}"/></a:${name}>`)
    .join("");
  const font = `<a:latin typeface="Calibri"/><a:ea typeface=""/><a:cs typeface=""/>`;
  const fill = `<a:solidFill><a:schemeClr val="phClr"/></a:solidFill>`;
  const line = `<a:ln w="6350"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:ln>`;
  return `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>`
    + `<a:theme xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" name="Connect">`
    + `<a:themeElements>`
    + `<a:clrScheme name="Connect">${clrScheme}</a:clrScheme>`
    + `<a:fontScheme name="Connect"><a:majorFont>${font}</a:majorFont><a:minorFont>${font}</a:minorFont></a:fontScheme>`
    + `<a:fmtScheme name="Connect">`
    + `<a:fillStyleLst>${fill}${fill}${fill}</a:fillStyleLst>`
    + `<a:lnStyleLst>${line}${line}${line}</a:lnStyleLst>`
    + `<a:effectStyleLst><a:effectStyle><a:effectLst/></a:effectStyle><a:effectStyle><a:effectLst/></a:effectStyle><a:effectStyle><a:effectLst/></a:effectStyle></a:effectStyleLst>`
    + `<a:bgFillStyleLst>${fill}${fill}${fill}</a:bgFillStyleLst>`
    + `</a:fmtScheme></a:themeElements></a:theme>`;
}

/**
 * Enforce the document-wide image ceilings (§12.2 item 3).
 *
 * Per-image limits alone are not enough: 100 slides × 4 images × 4 MiB is a
 * legal combination under them and lands at 1.6 GiB.
 */
function assertImageBudget(slides: readonly SlideSpec[]): void {
  let totalBytes = 0;
  let totalPixels = 0;
  for (const slide of slides) {
    if (!slide.image) continue;
    const { bytes, width, height } = slide.image;
    if (bytes.length > PPTX_LIMITS.maxImageBytes) throw new PptxBuildError("PPTX_IMAGE_TOO_LARGE", `${bytes.length} bytes`);
    // A zero dimension means the header did not decode. Embedding it would
    // produce a slide with an invisible, unopenable picture.
    if (width <= 0 || height <= 0) throw new PptxBuildError("PPTX_IMAGE_UNDECODABLE", "image dimensions could not be read");
    if (width * height > PPTX_LIMITS.maxImagePixels) throw new PptxBuildError("PPTX_IMAGE_TOO_MANY_PIXELS", `${width}x${height}`);
    totalBytes += bytes.length;
    totalPixels += width * height;
  }
  if (totalBytes > PPTX_LIMITS.maxDocumentImageBytes) throw new PptxBuildError("PPTX_DOCUMENT_IMAGES_TOO_LARGE", `${totalBytes} bytes`);
  if (totalPixels > PPTX_LIMITS.maxDocumentImagePixels) throw new PptxBuildError("PPTX_DOCUMENT_IMAGES_TOO_MANY_PIXELS", `${totalPixels} pixels`);
}

export function buildPresentation(slides: readonly SlideSpec[]): Uint8Array {
  if (slides.length > PPTX_LIMITS.maxSlides) throw new PptxBuildError("PPTX_TOO_MANY_SLIDES", `${slides.length}`);
  assertImageBudget(slides);

  const mediaEntries: ZipEntry[] = [];
  const notesEntries: ZipEntry[] = [];
  const slideEntries: ZipEntry[] = [];
  const imageExtensions = new Set<string>();
  const notesOverrides: string[] = [];

  slides.forEach((slide, index) => {
    const number = index + 1;
    let imageTarget: string | undefined;
    let imageRelationshipId: string | undefined;
    if (slide.image) {
      const extension = slide.image.mime === "image/png" ? "png" : "jpeg";
      imageExtensions.add(extension);
      // Media names are per-slide, so two slides never contend for one part.
      mediaEntries.push({ path: `ppt/media/image${number}.${extension}`, data: slide.image.bytes, store: true });
      imageTarget = `../media/image${number}.${extension}`;
      imageRelationshipId = "rId2";
    }
    let notesTarget: string | undefined;
    if (slide.notes && slide.notes.trim().length > 0) {
      notesEntries.push({ path: `ppt/notesSlides/notesSlide${number}.xml`, data: notesSlideXml(slide.notes.slice(0, PPTX_LIMITS.maxNotesChars)) });
      notesEntries.push({ path: `ppt/notesSlides/_rels/notesSlide${number}.xml.rels`, data: NOTES_RELS });
      notesTarget = `../notesSlides/notesSlide${number}.xml`;
      notesOverrides.push(`<Override PartName="/ppt/notesSlides/notesSlide${number}.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.notesSlide+xml"/>`);
    }
    slideEntries.push({ path: `ppt/slides/slide${number}.xml`, data: slideXml(slide, imageRelationshipId) });
    slideEntries.push({ path: `ppt/slides/_rels/slide${number}.xml.rels`, data: slideRels(imageTarget, notesTarget) });
  });

  // Slide relationship ids start after the master and theme entries below.
  const firstSlideRelId = 3;
  const presentation = `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>`
    + `<p:presentation xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">`
    + `<p:sldMasterIdLst><p:sldMasterId id="2147483648" r:id="rId1"/></p:sldMasterIdLst>`
    + `<p:sldIdLst>`
    + slides.map((_, index) => `<p:sldId id="${256 + index}" r:id="rId${firstSlideRelId + index}"/>`).join("")
    + `</p:sldIdLst>`
    + `<p:sldSz cx="${SLIDE_WIDTH_EMU}" cy="${SLIDE_HEIGHT_EMU}"/>`
    + `<p:notesSz cx="${SLIDE_HEIGHT_EMU}" cy="${SLIDE_WIDTH_EMU}"/>`
    + `</p:presentation>`;

  const presentationRels = `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>`
    + `<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">`
    + `<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster" Target="slideMasters/slideMaster1.xml"/>`
    + `<Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/theme" Target="theme/theme1.xml"/>`
    + slides.map((_, index) => `<Relationship Id="rId${firstSlideRelId + index}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide${index + 1}.xml"/>`).join("")
    + `</Relationships>`;

  // Image extensions need a Default entry or PowerPoint cannot type the media
  // part. Only the extensions actually used are declared.
  const imageDefaults = [...imageExtensions]
    .map((extension) => `<Default Extension="${extension}" ContentType="image/${extension === "jpeg" ? "jpeg" : "png"}"/>`)
    .join("");

  const contentTypes = `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>`
    + `<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">`
    + `<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>`
    + `<Default Extension="xml" ContentType="application/xml"/>`
    + imageDefaults
    + `<Override PartName="/ppt/presentation.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml"/>`
    + `<Override PartName="/ppt/slideMasters/slideMaster1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slideMaster+xml"/>`
    + `<Override PartName="/ppt/slideLayouts/slideLayout1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slideLayout+xml"/>`
    + `<Override PartName="/ppt/theme/theme1.xml" ContentType="application/vnd.openxmlformats-officedocument.theme+xml"/>`
    + slides.map((_, index) => `<Override PartName="/ppt/slides/slide${index + 1}.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slide+xml"/>`).join("")
    + notesOverrides.join("")
    + `</Types>`;

  const rootRels = `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>`
    + `<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">`
    + `<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="ppt/presentation.xml"/>`
    + `</Relationships>`;

  return buildZip([
    { path: "[Content_Types].xml", data: contentTypes },
    { path: "_rels/.rels", data: rootRels },
    { path: "ppt/presentation.xml", data: presentation },
    { path: "ppt/_rels/presentation.xml.rels", data: presentationRels },
    { path: "ppt/slideMasters/slideMaster1.xml", data: SLIDE_MASTER },
    { path: "ppt/slideMasters/_rels/slideMaster1.xml.rels", data: SLIDE_MASTER_RELS },
    { path: "ppt/slideLayouts/slideLayout1.xml", data: SLIDE_LAYOUT },
    { path: "ppt/slideLayouts/_rels/slideLayout1.xml.rels", data: SLIDE_LAYOUT_RELS },
    { path: "ppt/theme/theme1.xml", data: themeXml() },
    ...slideEntries,
    ...notesEntries,
    ...mediaEntries,
  ]);
}
