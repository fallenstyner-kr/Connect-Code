/**
 * The built-in Excel and PowerPoint tools (GUI_Plan 43 Phase 2/3), gated on
 * `tools.office.enabled`.
 *
 * These read and write `.xlsx`/`.pptx` files directly. No Office installation, no
 * COM, no sidecar, no network — both formats are a ZIP of XML parts, and this
 * repository has already written them in process since GUI_Plan 40. What is new
 * is *reading* one, which is where the risk moved: the input is now a file the
 * user points at, so every read goes through the bounded reader (§5.2) and the
 * safe-subset check (§5.3) before a value is parsed.
 *
 * The PowerPoint side is create-and-read only. Editing an existing deck is a
 * non-goal (§6.1): slide layout and master relationships make preservation a much
 * harder problem than the cell-level edit `excel_edit_cells` solves, and doing it
 * badly would damage decks rather than merely failing.
 *
 * `excel_edit_cells` is the one that can damage a user's file, so it is the one
 * with the contract. Its ten rules (§5.5) are, in one sentence each:
 *
 *  1. only the target sheet's `<sheetData>` is regenerated; every other part is
 *     re-emitted from the original bytes,
 *  2. within the target sheet, everything outside `<sheetData>` is preserved
 *     verbatim,
 *  3. overwriting a formula cell removes the formula, and that is reported,
 *  4. shared/array formulas and table ranges are refused rather than corrupted,
 *  5. new strings are written inline, so existing sharedStrings indices stay valid,
 *  6. the result must pass `validateOfficePackage` before it is committed,
 *  7. write to a temporary file in the same directory, then rename,
 *  8. the source is hashed on read and re-checked before the rename,
 *  9. one edit at a time per file, enforced by a path-keyed mutex,
 * 10. the before-image is kept until the write is verified.
 *
 * Rules 3 and 4 exist because the failure they prevent is silent. A formula
 * quietly replaced by its own last value produces a workbook that looks right
 * and stops updating.
 */
import { readFile, rename, stat, unlink, writeFile } from "node:fs/promises";
import { createHash } from "node:crypto";
import * as path from "node:path";
import type { ConnectSettings } from "../../../../config/schema.js";
import type { ToolImplementation, ToolResult, ToolSpec } from "../../specs.js";
import { resolveWorkspaceRealPath, workspaceRelative } from "../workspacePathGuard.js";
import { buildZip, type ZipEntry } from "../../../../cowork/office/ooxmlZip.js";
import { readZipEntries, OoxmlReadError, type OoxmlZipEntry } from "../../../../cowork/office/ooxmlRead.js";
import { validateOfficePackage } from "../../../../cowork/office/ooxmlValidator.js";
import {
  buildWorkbook, cellXml, columnName, normalizeSheetName, XLSX_LIMITS,
  type BuildCell, type BuildSheet,
} from "../../../../cowork/office/xlsxBuild.js";
import {
  describeWorkbook, parseCellRef, parseRange, readSheetCells, XlsxReadError,
} from "../../../../cowork/office/xlsxRead.js";
import {
  buildPresentation, PPTX_LIMITS, PptxBuildError, type SlideImage, type SlideSpec,
} from "../../../../cowork/office/pptxBuild.js";
import { describePresentation, readPresentationText, PptxReadError } from "../../../../cowork/office/pptxRead.js";
import { detectImageMime } from "../filesystemExtras.js";
import { readImageDimensions } from "../../../../cowork/image/import/imageImport.js";

/** §1.4: the largest workbook any of these tools will open. */
const MAX_WORKBOOK_BYTES = 64 * 1024 * 1024;
/** §5.4: cells returned by one `excel_read`. Over this the call is refused, not truncated. */
const MAX_READ_CELLS = 5000;
/** §5.4: cells changed by one `excel_edit_cells`. */
const MAX_EDIT_CELLS = 500;
/** §5.5 rule 9: how long an edit waits for another edit on the same file. */
const EDIT_LOCK_TIMEOUT_MS = 30_000;
/** §5.5 rule 9: queue depth past which the call is refused rather than queued. */
const EDIT_LOCK_MAX_QUEUE = 8;

export const OFFICE_TOOL_SPECS: ToolSpec[] = [
  {
    name: "excel_describe",
    description: "List the sheets in a workspace .xlsx file with their row and column extents and the file size. Use this before excel_read to find out what a workbook contains. Reads the file directly — Excel does not need to be installed.",
    inputSchema: { type: "object", required: ["path"], properties: { path: { type: "string", description: "Workspace-relative .xlsx path." } } },
    permission: "read",
    hostSupport: { vsix: true, cli: true },
  },
  {
    name: "excel_read",
    description: "Read cell values from one sheet of a workspace .xlsx file. Formulas are NOT evaluated: a formula cell returns the value Excel last saved, marked cached:true. Dates come back as raw Excel serial numbers with isDate:true when the cell uses a built-in date format. A call returns at most 5000 populated cells and is refused (never silently truncated) beyond that — pass a narrower range.",
    inputSchema: {
      type: "object",
      required: ["path", "sheet"],
      properties: {
        path: { type: "string", description: "Workspace-relative .xlsx path." },
        sheet: { type: "string", description: "Sheet name exactly as excel_describe reports it." },
        range: { type: "string", description: "Closed A1 range, e.g. \"A1\" or \"A1:C50\". Open ranges (\"A1:\"), whole rows/columns (\"A:A\") and sheet-qualified references (\"Sheet1!A1\") are refused — pass the sheet separately." },
      },
    },
    permission: "read",
    hostSupport: { vsix: true, cli: true },
  },
  {
    name: "excel_create",
    description: "Create a NEW .xlsx workbook in the workspace. Refuses if the file already exists — this tool never overwrites. Cells are typed: {type:'string'|'number'|'boolean'|'blank', value?}. There is no formula type, and a string beginning with =, +, - or @ is written as literal text so a spreadsheet will not evaluate it.",
    inputSchema: {
      type: "object",
      required: ["path", "sheets"],
      properties: {
        path: { type: "string", description: "Workspace-relative .xlsx path that does not exist yet." },
        sheets: {
          type: "array",
          description: `Up to ${XLSX_LIMITS.maxSheets} sheets.`,
          items: {
            type: "object",
            required: ["name", "rows"],
            properties: {
              name: { type: "string", description: "Sheet name; Excel-illegal characters are replaced." },
              freezeHeader: { type: "boolean", description: "Freeze and embolden the first row." },
              rows: {
                type: "array",
                description: `Rows of cells. Max ${XLSX_LIMITS.maxRowsPerSheet} rows, ${XLSX_LIMITS.maxColumns} columns.`,
                items: { type: "array", items: { type: "object", required: ["type"], properties: { type: { type: "string", enum: ["string", "number", "boolean", "blank"] }, value: {} } } },
              },
            },
          },
        },
      },
    },
    permission: "write",
    hostSupport: { vsix: true, cli: true },
  },
  {
    name: "excel_edit_cells",
    description: "Change specific cells in an EXISTING workspace .xlsx file, preserving every other part of the workbook byte for byte. Up to 500 cells per call. Overwriting a formula cell removes that formula and the result reports which ones; cells covered by a shared formula, an array formula or a table are refused rather than silently corrupted. The file is rewritten atomically and the edit is abandoned if the file changed since it was read.",
    inputSchema: {
      type: "object",
      required: ["path", "sheet", "edits"],
      properties: {
        path: { type: "string", description: "Workspace-relative path to an existing .xlsx file." },
        sheet: { type: "string", description: "Sheet name exactly as excel_describe reports it." },
        edits: {
          type: "array",
          description: "Up to 500 cell edits. Each cell may appear only once.",
          items: {
            type: "object",
            required: ["cell", "type"],
            properties: {
              cell: { type: "string", description: "A1-style single cell reference." },
              type: { type: "string", enum: ["string", "number", "boolean", "blank"] },
              value: { description: "Omitted for type 'blank'." },
            },
          },
        },
      },
    },
    permission: "write",
    hostSupport: { vsix: true, cli: true },
  },
  {
    name: "ppt_create",
    description: "Create a NEW .pptx presentation in the workspace. Refuses if the file already exists — this tool never overwrites. Each slide takes a title, bullets, and optionally one table, one workspace image (png/jpeg, identified by leading bytes), and speaker notes. Editing an existing deck is not supported.",
    inputSchema: {
      type: "object",
      required: ["path", "slides"],
      properties: {
        path: { type: "string", description: "Workspace-relative .pptx path that does not exist yet." },
        slides: {
          type: "array",
          description: `Up to ${PPTX_LIMITS.maxSlides} slides.`,
          items: {
            type: "object",
            properties: {
              title: { type: "string" },
              bullets: { type: "array", items: { type: "string" }, description: `Up to ${PPTX_LIMITS.maxBulletsPerSlide} bullets.` },
              table: {
                type: "object",
                required: ["rows"],
                properties: { rows: { type: "array", items: { type: "array", items: { type: "string" } }, description: `Row-major cells; row 0 renders as a header. Max ${PPTX_LIMITS.maxTableRows}x${PPTX_LIMITS.maxTableColumns}.` } },
              },
              image: {
                type: "object",
                required: ["path"],
                properties: { path: { type: "string", description: "Workspace-relative png or jpeg path." }, caption: { type: "string" } },
              },
              notes: { type: "string", description: "Speaker notes." },
            },
          },
        },
      },
    },
    permission: "write",
    hostSupport: { vsix: true, cli: true },
  },
  {
    name: "ppt_describe",
    description: "List the slides in a workspace .pptx file with their count and each slide's leading text. Use this before ppt_read_text to see what a deck contains. Reads the file directly — PowerPoint does not need to be installed.",
    inputSchema: { type: "object", required: ["path"], properties: { path: { type: "string", description: "Workspace-relative .pptx path." } } },
    permission: "read",
    hostSupport: { vsix: true, cli: true },
  },
  {
    name: "ppt_read_text",
    description: "Read the text of a workspace .pptx file: every text run per slide in shape order, plus speaker notes. Pass `slide` (1-based) to read one slide instead of the whole deck.",
    inputSchema: {
      type: "object",
      required: ["path"],
      properties: {
        path: { type: "string", description: "Workspace-relative .pptx path." },
        slide: { type: "number", description: "1-based slide number. Omit to read the whole deck." },
      },
    },
    permission: "read",
    hostSupport: { vsix: true, cli: true },
  },
];

function spec(name: string): ToolSpec {
  const found = OFFICE_TOOL_SPECS.find((item) => item.name === name);
  if (!found) throw new Error(`Unknown office spec: ${name}`);
  return found;
}

function objectInput(input: unknown): Record<string, unknown> {
  return input && typeof input === "object" && !Array.isArray(input) ? (input as Record<string, unknown>) : {};
}

function refuse(message: string): ToolResult {
  return { ok: false, content: message };
}

/**
 * Map a reader failure onto a message the model can act on.
 *
 * The codes are stable and content-free by construction, and the caller's own
 * path is safe to echo — it is what they passed in.
 */
function readFailure(requested: string, error: unknown): ToolResult {
  if (error instanceof PptxReadError) {
    if (error.code === "PPTX_SLIDE_OUT_OF_RANGE") return refuse(`${requested}: ${error.message}. Call ppt_describe to see how many slides the deck has.`);
    return refuse(`${requested}: ${error.message}`);
  }
  if (error instanceof PptxBuildError) return refuse(`${requested}: ${error.message}`);
  if (error instanceof OoxmlReadError) return refuse(`${requested} is not a readable Office package (${error.code}). It may be corrupt, encrypted, or not the format this tool expects.`);
  if (error instanceof XlsxReadError) {
    // A bare code tells the model what went wrong but not what to do next, and a
    // model that cannot act on an error retries the same call. The two mistakes
    // that are actually recoverable get their recovery spelled out.
    if (error.code === "XLSX_SHEET_NOT_FOUND") return refuse(`Sheet not found in ${requested}. Call excel_describe on this file to see the sheet names, then use one of them exactly.`);
    if (error.code === "XLSX_TOO_MANY_CELLS") return refuse(`${requested}: ${error.message}. Pass a narrower A1 range, e.g. range: "A1:C50".`);
    return refuse(`${requested}: ${error.message}`);
  }
  if (error instanceof Error && (error as { code?: string }).code === "ENOENT") return refuse(`Not found: ${requested}.`);
  return refuse(`${requested}: ${error instanceof Error ? error.message : String(error)}`);
}

async function loadWorkbook(root: string, requested: unknown): Promise<{ bytes: Uint8Array; target: string } | ToolResult> {
  const asked = typeof requested === "string" ? requested : "";
  let target: string;
  try {
    target = await resolveWorkspaceRealPath(root, asked, "read");
  } catch (error) {
    return readFailure(asked, error);
  }
  const info = await stat(target).catch(() => undefined);
  if (!info) return refuse(`Not found: ${asked}.`);
  if (info.size > MAX_WORKBOOK_BYTES) return refuse(`${asked} is ${info.size} bytes; the built-in Excel tools accept up to ${MAX_WORKBOOK_BYTES} bytes.`);
  return { bytes: await readFile(target), target };
}

/* --------------------------- per-file edit mutex --------------------------- */

/**
 * §5.5 rule 9. Two concurrent read-modify-writes of one workbook both read the
 * same before-image and the second one's rename discards the first one's edits —
 * a lost update with no error anywhere. Keyed by canonical path, so the same file
 * reached by two spellings still serializes.
 */
const editLocks = new Map<string, { queue: number; chain: Promise<void> }>();

async function withEditLock<T>(key: string, signal: AbortSignal | undefined, run: () => Promise<T>): Promise<T> {
  const existing = editLocks.get(key);
  if (existing && existing.queue >= EDIT_LOCK_MAX_QUEUE) {
    throw new Error(`OFFICE_BUSY: ${EDIT_LOCK_MAX_QUEUE} edits are already queued for this file.`);
  }
  const entry = existing ?? { queue: 0, chain: Promise.resolve() };
  editLocks.set(key, entry);
  entry.queue += 1;
  const previous = entry.chain;
  let release!: () => void;
  entry.chain = new Promise<void>((resolve) => { release = resolve; });
  try {
    await Promise.race([
      previous,
      new Promise((_, reject) => setTimeout(() => reject(new Error("OFFICE_BUSY: timed out waiting for another edit of this file to finish.")), EDIT_LOCK_TIMEOUT_MS).unref?.()),
      new Promise((_, reject) => {
        if (signal?.aborted) reject(new Error("Operation cancelled."));
        signal?.addEventListener("abort", () => reject(new Error("Operation cancelled.")), { once: true });
      }),
    ]);
    return await run();
  } finally {
    entry.queue -= 1;
    release();
    if (entry.queue <= 0) editLocks.delete(key);
  }
}

function sha256(bytes: Uint8Array): string {
  return createHash("sha256").update(bytes).digest("hex");
}

/* ------------------------------ cell parsing ------------------------------ */

function parseBuildCell(raw: unknown, where: string): BuildCell {
  const cell = objectInput(raw);
  const type = cell.type;
  switch (type) {
    case "blank": return { type: "blank" };
    case "number": {
      const value = typeof cell.value === "number" ? cell.value : Number(cell.value);
      if (!Number.isFinite(value)) throw new Error(`${where}: type 'number' needs a finite numeric value.`);
      return { type: "number", value };
    }
    case "boolean": return { type: "boolean", value: cell.value === true || cell.value === "true" };
    case "string": {
      // Deliberately strict: accepting a number here and stringifying it would
      // make `{type:"string", value:1}` and `{type:"number", value:1}` produce the
      // same cell, which defeats the point of the tagged union (§12.2 item 1).
      if (typeof cell.value !== "string") throw new Error(`${where}: type 'string' needs a string value.`);
      return { type: "string", value: cell.value };
    }
    default:
      throw new Error(`${where}: type must be one of string, number, boolean, blank (got ${JSON.stringify(type)}).`);
  }
}

/* ------------------------------ sheet rewrite ------------------------------ */

/**
 * §5.5 rules 1-5: rebuild one sheet's `<sheetData>` and nothing else.
 *
 * The sheet XML is split into three literal pieces — before `<sheetData>`, the
 * rows, and after `</sheetData>` — and only the middle is regenerated. Column
 * widths, merges, conditional formats, panes and anything else the file carries
 * sit in the outer two pieces and come through untouched, because they are never
 * parsed in the first place.
 */
interface SheetRewriteResult {
  xml: string;
  formulaRemoved: string[];
}

function rewriteSheetData(sheetXml: string, edits: Map<string, BuildCell>): SheetRewriteResult {
  const openMatch = /<sheetData\s*\/>|<sheetData(\s[^>]*)?>/.exec(sheetXml);
  if (!openMatch) throw new Error("OFFICE_SHEET_SHAPE: the worksheet has no <sheetData> element.");

  let head: string;
  let body: string;
  let tail: string;
  if (openMatch[0].endsWith("/>")) {
    // An empty sheet: `<sheetData/>`. Everything the edit adds becomes new rows.
    head = sheetXml.slice(0, openMatch.index) + "<sheetData>";
    body = "";
    tail = "</sheetData>" + sheetXml.slice(openMatch.index + openMatch[0].length);
  } else {
    const bodyStart = openMatch.index + openMatch[0].length;
    const closeIndex = sheetXml.indexOf("</sheetData>", bodyStart);
    if (closeIndex < 0) throw new Error("OFFICE_SHEET_SHAPE: the worksheet's <sheetData> is not closed.");
    head = sheetXml.slice(0, bodyStart);
    body = sheetXml.slice(bodyStart, closeIndex);
    tail = sheetXml.slice(closeIndex);
  }

  // §5.5 rule 4: a shared or array formula spans cells other than the one that
  // declares it, and an array/table range recalculates as a unit. Rewriting one
  // member of such a group corrupts the rest, so an edit that lands anywhere in
  // one is refused. Detected on the raw XML, before anything is rebuilt.
  for (const ref of edits.keys()) {
    const cellMatch = new RegExp(`<c[^>]*\\sr="${ref}"[^>]*>([\\s\\S]*?)</c>`).exec(body);
    if (!cellMatch) continue;
    if (/<f[^>]*\bt="(shared|array|dataTable)"/.test(cellMatch[1])) {
      throw new Error(`OFFICE_GROUPED_FORMULA: ${ref} belongs to a shared or array formula; editing one of its cells would corrupt the others. Edit the formula in Excel instead.`);
    }
  }

  const formulaRemoved: string[] = [];
  const remaining = new Map(edits);

  // Replace existing cells in place, so row order and untouched cells keep their
  // original bytes.
  let rewritten = body.replace(/<c\b[^>]*\/>|<c\b[^>]*>[\s\S]*?<\/c>/g, (match) => {
    const refMatch = /\sr="([A-Z]+\d+)"/.exec(match);
    if (!refMatch) return match;
    const ref = refMatch[1];
    const replacement = remaining.get(ref);
    if (!replacement) return match;
    remaining.delete(ref);
    // §5.5 rule 3: report, do not hide. A formula replaced by a literal is a
    // real change to how the workbook behaves.
    if (/<f[\s>]/.test(match)) formulaRemoved.push(ref);
    const styleMatch = /\ss="(\d+)"/.exec(match);
    // Preserve the cell's style index so number formats and fonts survive.
    const rendered = cellXml(ref, replacement, false);
    return styleMatch ? rendered.replace(`<c r="${ref}"`, `<c r="${ref}" s="${styleMatch[1]}"`) : rendered;
  });

  // Anything left targets a cell that does not exist yet.
  for (const [ref, cell] of remaining) {
    const position = parseCellRef(ref);
    if (!position) continue;
    const rendered = cellXml(ref, cell, false);
    const rowPattern = new RegExp(`(<row\\b[^>]*\\sr="${position.row}"[^>]*>)([\\s\\S]*?)(</row>)`);
    if (rowPattern.test(rewritten)) {
      rewritten = rewritten.replace(rowPattern, (_full, open: string, inner: string, close: string) =>
        `${open}${insertCellInOrder(inner, rendered, position.column)}${close}`);
    } else {
      rewritten = insertRowInOrder(rewritten, position.row, `<row r="${position.row}">${rendered}</row>`);
    }
  }

  return { xml: head + rewritten + tail, formulaRemoved };
}

/** Keep cells in column order inside a row; Excel tolerates disorder, readers vary. */
function insertCellInOrder(rowInner: string, rendered: string, column: number): string {
  const cells = rowInner.match(/<c\b[^>]*\/>|<c\b[^>]*>[\s\S]*?<\/c>/g) ?? [];
  const target = columnName(column);
  const index = cells.findIndex((cell) => {
    const ref = /\sr="([A-Z]+)\d+"/.exec(cell);
    return ref ? ref[1].length > target.length || (ref[1].length === target.length && ref[1] > target) : false;
  });
  if (index < 0) return rowInner + rendered;
  return cells.slice(0, index).join("") + rendered + cells.slice(index).join("");
}

function insertRowInOrder(body: string, row: number, rendered: string): string {
  const rows = body.match(/<row\b[^>]*\/>|<row\b[^>]*>[\s\S]*?<\/row>/g) ?? [];
  const index = rows.findIndex((item) => {
    const ref = /\sr="(\d+)"/.exec(item);
    return ref ? Number.parseInt(ref[1], 10) > row : false;
  });
  if (index < 0) return body + rendered;
  return rows.slice(0, index).join("") + rendered + rows.slice(index).join("");
}

/** Re-emit the package with one part replaced; every other part keeps its bytes. */
function repackage(entries: readonly OoxmlZipEntry[], replacements: Map<string, string>): Uint8Array {
  const zipEntries: ZipEntry[] = entries.map((entry) => {
    const replacement = replacements.get(entry.name);
    return { path: entry.name, data: replacement ?? entry.bytes };
  });
  return buildZip(zipEntries);
}

/* --------------------------------- factory -------------------------------- */

/**
 * Read one slide image from the workspace and prove it is an image.
 *
 * Three independent checks, because each catches something the others do not:
 * the path guard keeps it inside the workspace, the magic bytes decide the format
 * (an extension is caller-supplied text), and the dimension read has to *succeed*
 * — `readImageDimensions` answers `{0,0}` for a truncated or malformed header
 * rather than throwing, and a 0×0 picture part is an unopenable slide.
 */
async function loadSlideImage(root: string, requested: string, caption: string | undefined): Promise<SlideImage> {
  const target = await resolveWorkspaceRealPath(root, requested, "read");
  const info = await stat(target).catch(() => undefined);
  if (!info || info.isDirectory()) throw new Error(`Image not found: ${requested}.`);
  if (info.size > PPTX_LIMITS.maxImageBytes) throw new Error(`${requested} is ${info.size} bytes; slide images are limited to ${PPTX_LIMITS.maxImageBytes}.`);
  const bytes = await readFile(target);
  const mime = detectImageMime(bytes);
  // PPT embeds png/jpeg only. gif/webp/bmp are readable by `read_media_file` but
  // PowerPoint's picture part expects one of these two.
  if (mime !== "image/png" && mime !== "image/jpeg") {
    throw new Error(`${requested} is not a png or jpeg (slide images are identified by their leading bytes, not by extension).`);
  }
  const { width, height } = readImageDimensions(bytes, mime);
  if (width <= 0 || height <= 0) throw new Error(`${requested}: the image header could not be read, so it was not embedded.`);
  return { bytes, mime, width, height, ...(caption ? { caption } : {}) };
}

/**
 * Which halves of this factory to register.
 *
 * Added because the two were inseparable and that turned out to matter. Every
 * tool here was gated on the `excel` provider decision alone, so once GUI_Plan 45
 * S5 gave `excel` a catalog entry, choosing the Excel MCP server (`preferNative:
 * false`) also removed `ppt_create` / `ppt_describe` / `ppt_read_text` — measured:
 * with an Excel server configured and no PowerPoint one, **no provider served
 * PowerPoint at all**. The domains are separate in `NATIVE_COVERED_CATALOG_IDS`;
 * they have to be separate here too.
 */
export interface OfficeToolDomains {
  excel: boolean;
  ppt: boolean;
}

export function createOfficeTools(
  settings: ConnectSettings,
  domains: OfficeToolDomains = { excel: true, ppt: true },
): ToolImplementation[] {
  if (!settings.tools.office.enabled) return [];
  const all: ToolImplementation[] = [
    {
      spec: spec("excel_describe"),
      async execute(input, context) {
        const args = objectInput(input);
        const loaded = await loadWorkbook(context.workspaceRoot, args.path);
        if ("ok" in loaded) return loaded;
        try {
          const description = describeWorkbook(loaded.bytes);
          return {
            ok: true,
            content: {
              path: workspaceRelative(context.workspaceRoot, loaded.target),
              bytes: loaded.bytes.length,
              sheets: description.sheets.map((sheet) => ({ name: sheet.name, rows: sheet.rows, columns: sheet.columns })),
            },
          };
        } catch (error) {
          return readFailure(String(args.path ?? ""), error);
        }
      },
    },
    {
      spec: spec("excel_read"),
      async execute(input, context) {
        const args = objectInput(input);
        if (typeof args.sheet !== "string" || args.sheet.length === 0) return refuse("sheet is required — call excel_describe first to see the sheet names.");
        const loaded = await loadWorkbook(context.workspaceRoot, args.path);
        if ("ok" in loaded) return loaded;
        try {
          const range = typeof args.range === "string" && args.range.trim() ? parseRange(args.range) : undefined;
          const result = readSheetCells(loaded.bytes, args.sheet, { range, maxCells: MAX_READ_CELLS });
          return {
            ok: true,
            content: {
              path: workspaceRelative(context.workspaceRoot, loaded.target),
              sheet: result.sheet,
              range: `${columnName(result.range.startColumn)}${result.range.startRow}:${columnName(result.range.endColumn)}${result.range.endRow}`,
              cells: result.cells,
              // Stated rather than assumed: a model that sees a number where a
              // formula lives will otherwise report it as a computed result.
              note: "Formulas are not evaluated; cells marked cached:true hold the value Excel last saved. Cells marked isDate:true are raw Excel date serials.",
            },
          };
        } catch (error) {
          return readFailure(String(args.path ?? ""), error);
        }
      },
    },
    {
      spec: spec("excel_create"),
      async execute(input, context) {
        const args = objectInput(input);
        const asked = typeof args.path === "string" ? args.path : "";
        let target: string;
        try {
          target = await resolveWorkspaceRealPath(context.workspaceRoot, asked, "write");
        } catch (error) {
          return readFailure(asked, error);
        }
        // No overwrite: this tool has no before-image and no undo, so replacing an
        // existing workbook would be an unrecoverable loss.
        if (await stat(target).then(() => true).catch(() => false)) {
          return refuse(`${asked} already exists. excel_create never overwrites — use excel_edit_cells to change an existing workbook, or choose another name.`);
        }
        if (!Array.isArray(args.sheets) || args.sheets.length === 0) return refuse("sheets must be a non-empty array.");
        if (args.sheets.length > XLSX_LIMITS.maxSheets) return refuse(`At most ${XLSX_LIMITS.maxSheets} sheets.`);

        const sheets: BuildSheet[] = [];
        try {
          for (const [sheetIndex, rawSheet] of args.sheets.entries()) {
            const sheet = objectInput(rawSheet);
            if (!Array.isArray(sheet.rows)) throw new Error(`sheets[${sheetIndex}].rows must be an array.`);
            if (sheet.rows.length > XLSX_LIMITS.maxRowsPerSheet) throw new Error(`sheets[${sheetIndex}] has ${sheet.rows.length} rows; the limit is ${XLSX_LIMITS.maxRowsPerSheet}.`);
            const rows: BuildCell[][] = sheet.rows.map((rawRow: unknown, rowIndex: number) => {
              if (!Array.isArray(rawRow)) throw new Error(`sheets[${sheetIndex}].rows[${rowIndex}] must be an array of cells.`);
              if (rawRow.length > XLSX_LIMITS.maxColumns) throw new Error(`sheets[${sheetIndex}].rows[${rowIndex}] has ${rawRow.length} columns; the limit is ${XLSX_LIMITS.maxColumns}.`);
              return rawRow.map((cell: unknown, columnIdx: number) => parseBuildCell(cell, `sheets[${sheetIndex}].rows[${rowIndex}][${columnIdx}]`));
            });
            sheets.push({
              name: normalizeSheetName(typeof sheet.name === "string" ? sheet.name : `Sheet${sheetIndex + 1}`, sheets.map((s) => s.name)),
              rows,
              freezeHeader: sheet.freezeHeader === true,
            });
          }
        } catch (error) {
          return refuse(error instanceof Error ? error.message : String(error));
        }

        const bytes = buildWorkbook(sheets);
        // §5.5 rule 6, applied to creation too: nothing reaches the user's
        // destination without passing the package check.
        const validation = validateOfficePackage(bytes, "xlsx");
        if (!validation.ok) return refuse(`The generated workbook failed validation (${validation.errors.join(", ")}) and was not written.`);
        await writeFile(target, bytes);
        return {
          ok: true,
          content: {
            path: workspaceRelative(context.workspaceRoot, target),
            bytes: bytes.length,
            sheets: sheets.map((sheet) => ({ name: sheet.name, rows: sheet.rows.length })),
          },
        };
      },
    },
    {
      spec: spec("excel_edit_cells"),
      async execute(input, context) {
        const args = objectInput(input);
        const asked = typeof args.path === "string" ? args.path : "";
        if (typeof args.sheet !== "string" || args.sheet.length === 0) return refuse("sheet is required — call excel_describe first to see the sheet names.");
        if (!Array.isArray(args.edits) || args.edits.length === 0) return refuse("edits must be a non-empty array.");
        if (args.edits.length > MAX_EDIT_CELLS) return refuse(`${args.edits.length} edits requested; excel_edit_cells accepts at most ${MAX_EDIT_CELLS} per call.`);

        const edits = new Map<string, BuildCell>();
        try {
          for (const [index, rawEdit] of args.edits.entries()) {
            const edit = objectInput(rawEdit);
            const ref = typeof edit.cell === "string" ? edit.cell.trim().toUpperCase() : "";
            if (!parseCellRef(ref)) throw new Error(`edits[${index}].cell must be a single A1-style reference (got ${JSON.stringify(edit.cell)}).`);
            // A duplicate is ambiguous — last-write-wins would silently pick one
            // of two conflicting intents.
            if (edits.has(ref)) throw new Error(`edits contains ${ref} more than once; each cell may appear only once.`);
            edits.set(ref, parseBuildCell(edit, `edits[${index}]`));
          }
        } catch (error) {
          return refuse(error instanceof Error ? error.message : String(error));
        }

        let target: string;
        try {
          target = await resolveWorkspaceRealPath(context.workspaceRoot, asked, "read");
        } catch (error) {
          return readFailure(asked, error);
        }

        try {
          return await withEditLock(path.resolve(target).toLowerCase(), context.abortSignal, async () => {
            const before = await readFile(target);
            if (before.length > MAX_WORKBOOK_BYTES) return refuse(`${asked} is ${before.length} bytes; the built-in Excel tools accept up to ${MAX_WORKBOOK_BYTES} bytes.`);
            const beforeHash = sha256(before);
            const beforeStat = await stat(target);

            let entries: OoxmlZipEntry[];
            try {
              entries = readZipEntries(before);
            } catch (error) {
              return readFailure(asked, error);
            }
            const description = describeWorkbook(before);
            const sheet = description.sheets.find((item) => item.name === args.sheet);
            if (!sheet) return refuse(`Sheet not found: ${args.sheet}. excel_describe lists the sheets in this workbook.`);
            const sheetEntry = entries.find((entry) => entry.name === sheet.part);
            if (!sheetEntry) return refuse(`The worksheet part for ${args.sheet} is missing from the package.`);

            let rewrite: SheetRewriteResult;
            try {
              rewrite = rewriteSheetData(new TextDecoder().decode(sheetEntry.bytes), edits);
            } catch (error) {
              return refuse(error instanceof Error ? error.message : String(error));
            }

            const bytes = repackage(entries, new Map([[sheet.part, rewrite.xml]]));
            const validation = validateOfficePackage(bytes, "xlsx");
            if (!validation.ok) return refuse(`The edited workbook failed validation (${validation.errors.join(", ")}); the original file was left unchanged.`);

            // §5.5 rule 8: re-read the source immediately before committing. Excel
            // or another run may have written it while this edit was being built,
            // and rewriting from a stale before-image would discard their work.
            const nowStat = await stat(target).catch(() => undefined);
            if (!nowStat || nowStat.mtimeMs !== beforeStat.mtimeMs || nowStat.size !== beforeStat.size
              || sha256(await readFile(target)) !== beforeHash) {
              return refuse(`OFFICE_SOURCE_CHANGED: ${asked} changed while the edit was being prepared. Nothing was written — read it again and retry.`);
            }

            // §5.5 rule 7: same directory, so the rename is a same-volume atomic
            // replace rather than a copy.
            const temporary = path.join(path.dirname(target), `.${path.basename(target)}.${process.pid}.${Date.now().toString(36)}.tmp`);
            await writeFile(temporary, bytes);
            try {
              await rename(temporary, target);
            } catch (error) {
              await unlink(temporary).catch(() => undefined);
              const code = (error as { code?: string }).code;
              if (code === "EBUSY" || code === "EPERM" || code === "EACCES") {
                return refuse(`OFFICE_FILE_LOCKED: ${asked} is open in another program. Close it and retry — nothing was written.`);
              }
              throw error;
            }

            return {
              ok: true,
              content: {
                path: workspaceRelative(context.workspaceRoot, target),
                sheet: args.sheet,
                edited: edits.size,
                bytes: bytes.length,
                // Reported, never silent: overwriting a formula changes how the
                // workbook behaves, not just what it shows.
                ...(rewrite.formulaRemoved.length ? { formulaRemoved: rewrite.formulaRemoved } : {}),
              },
            };
          });
        } catch (error) {
          const message = error instanceof Error ? error.message : String(error);
          if (message.startsWith("OFFICE_BUSY") || message === "Operation cancelled.") return refuse(message);
          return readFailure(asked, error);
        }
      },
    },
    {
      spec: spec("ppt_create"),
      async execute(input, context) {
        const args = objectInput(input);
        const asked = typeof args.path === "string" ? args.path : "";
        let target: string;
        try {
          target = await resolveWorkspaceRealPath(context.workspaceRoot, asked, "write");
        } catch (error) {
          return readFailure(asked, error);
        }
        // No overwrite, for the same reason excel_create refuses: there is no
        // before-image and no undo, so replacing a deck would be unrecoverable.
        if (await stat(target).then(() => true).catch(() => false)) {
          return refuse(`${asked} already exists. ppt_create never overwrites — choose another name. (Editing an existing deck is not supported.)`);
        }
        if (!Array.isArray(args.slides) || args.slides.length === 0) return refuse("slides must be a non-empty array.");
        if (args.slides.length > PPTX_LIMITS.maxSlides) return refuse(`At most ${PPTX_LIMITS.maxSlides} slides.`);

        const slides: SlideSpec[] = [];
        try {
          for (const [index, rawSlide] of args.slides.entries()) {
            const slide = objectInput(rawSlide);
            const bullets = Array.isArray(slide.bullets)
              ? slide.bullets.filter((item): item is string => typeof item === "string").slice(0, PPTX_LIMITS.maxBulletsPerSlide).map((line) => line.slice(0, PPTX_LIMITS.maxBulletChars))
              : [];
            let table: SlideSpec["table"];
            if (slide.table !== undefined) {
              const rawTable = objectInput(slide.table);
              if (!Array.isArray(rawTable.rows) || rawTable.rows.length === 0) throw new Error(`slides[${index}].table.rows must be a non-empty array.`);
              if (rawTable.rows.length > PPTX_LIMITS.maxTableRows) throw new Error(`slides[${index}].table has ${rawTable.rows.length} rows; the limit is ${PPTX_LIMITS.maxTableRows}.`);
              const rows = rawTable.rows.map((rawRow: unknown, rowIndex: number) => {
                if (!Array.isArray(rawRow)) throw new Error(`slides[${index}].table.rows[${rowIndex}] must be an array of strings.`);
                if (rawRow.length > PPTX_LIMITS.maxTableColumns) throw new Error(`slides[${index}].table.rows[${rowIndex}] has ${rawRow.length} columns; the limit is ${PPTX_LIMITS.maxTableColumns}.`);
                return rawRow.map((cell: unknown) => (typeof cell === "string" ? cell : String(cell ?? "")).slice(0, PPTX_LIMITS.maxTableCellChars));
              });
              table = { rows };
            }
            let image: SlideImage | undefined;
            if (slide.image !== undefined) {
              const rawImage = objectInput(slide.image);
              if (typeof rawImage.path !== "string") throw new Error(`slides[${index}].image.path must be a string.`);
              image = await loadSlideImage(context.workspaceRoot, rawImage.path, typeof rawImage.caption === "string" ? rawImage.caption : undefined);
            }
            slides.push({
              title: (typeof slide.title === "string" ? slide.title : "").slice(0, PPTX_LIMITS.maxTitleChars),
              bullets,
              ...(table ? { table } : {}),
              ...(image ? { image } : {}),
              ...(typeof slide.notes === "string" && slide.notes.trim() ? { notes: slide.notes } : {}),
            });
          }
        } catch (error) {
          return refuse(error instanceof Error ? error.message : String(error));
        }

        let bytes: Uint8Array;
        try {
          bytes = buildPresentation(slides);
        } catch (error) {
          return readFailure(asked, error);
        }
        // Same gate as excel_create: nothing reaches the user's destination
        // without passing the package check.
        const validation = validateOfficePackage(bytes, "pptx");
        if (!validation.ok) return refuse(`The generated presentation failed validation (${validation.errors.join(", ")}) and was not written.`);
        await writeFile(target, bytes);
        return {
          ok: true,
          content: {
            path: workspaceRelative(context.workspaceRoot, target),
            bytes: bytes.length,
            slides: slides.length,
            images: slides.filter((slide) => slide.image).length,
            tables: slides.filter((slide) => slide.table).length,
          },
        };
      },
    },
    {
      spec: spec("ppt_describe"),
      async execute(input, context) {
        const args = objectInput(input);
        const loaded = await loadWorkbook(context.workspaceRoot, args.path);
        if ("ok" in loaded) return loaded;
        try {
          const description = describePresentation(loaded.bytes);
          return {
            ok: true,
            content: {
              path: workspaceRelative(context.workspaceRoot, loaded.target),
              bytes: loaded.bytes.length,
              slideCount: description.slideCount,
              slides: description.slides.map((slide) => ({ index: slide.index, title: slide.title })),
            },
          };
        } catch (error) {
          return readFailure(String(args.path ?? ""), error);
        }
      },
    },
    {
      spec: spec("ppt_read_text"),
      async execute(input, context) {
        const args = objectInput(input);
        const loaded = await loadWorkbook(context.workspaceRoot, args.path);
        if ("ok" in loaded) return loaded;
        try {
          const slide = typeof args.slide === "number" ? args.slide : undefined;
          const slides = readPresentationText(loaded.bytes, slide);
          return {
            ok: true,
            content: {
              path: workspaceRelative(context.workspaceRoot, loaded.target),
              slides,
            },
          };
        } catch (error) {
          return readFailure(String(args.path ?? ""), error);
        }
      },
    },
  ];
  // The prefix is the domain: every spec name here starts with excel_ or ppt_.
  return all.filter((tool) => (tool.spec.name.startsWith("ppt_") ? domains.ppt : domains.excel));
}
