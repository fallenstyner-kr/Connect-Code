/**
 * A deliberately small SpreadsheetML reader (GUI_Plan 43 §5.3).
 *
 * Scope is narrow and stated rather than discovered: workbook part list, sheet
 * relationships, shared strings, and cell values of the five types Excel writes.
 * Everything outside that is refused by name. A reader that guesses at the parts
 * it does not understand is how "we read the file" turns into "we read something
 * that is not what Excel shows the user".
 *
 * Three properties are load-bearing:
 *
 * 1. **Formulas are never evaluated.** `<f>` is ignored and the cached `<v>` is
 *    returned with `cached: true`. Evaluating a formula from a file the user
 *    pointed at would be executing content, and there is no requirement for it.
 * 2. **The scanner is a token walker, not a global regex.** A regex over the
 *    whole part matches text that merely looks like markup — including a cell
 *    whose *value* contains `</v><v>`. explan/28 recorded the same lesson when
 *    the relationship parsing was hardened.
 * 3. **The XML is checked before it is walked.** DOCTYPE, entity declarations
 *    and processing instructions are refused outright: the classic XXE/billion-
 *    laughs inputs are not something to survive, they are something to not open.
 *
 * MUST NOT import vscode, electron, or DOM APIs.
 */

import { readZipEntryNames, readZipPartText } from "./ooxmlRead.js";
// GUI_Plan 43 §5.3: the scanner is shared with the PPTX reader so the XXE and
// size guards exist in exactly one place.
import { attr, scanXml as scanXmlShared, XmlScanError } from "./xmlScan.js";
import { columnIndex, columnName } from "./xlsxBuild.js";

/**
 * Re-thrown from the shared scanner so callers of this module see one error type.
 * The code is preserved, so `XLSX_XML_DOCTYPE` still identifies the same fault.
 */
function scanXml(xml: string, part: string): Generator<import("./xmlScan.js").XmlToken> {
  try {
    return scanXmlShared(xml, part);
  } catch (error) {
    if (error instanceof XmlScanError) throw new XlsxReadError(error.code, part);
    throw error;
  }
}

export class XlsxReadError extends Error {
  constructor(readonly code: string, detail?: string) {
    super(detail ? `${code}: ${detail}` : code);
    this.name = "XlsxReadError";
  }
}

/**
 * Parts whose presence means the workbook can do more than hold data.
 *
 * `validateOfficePackage` has a similar list, but it is applied to packages this
 * repository *wrote* and its premise is "the writer cannot emit that". That
 * premise does not hold for `excel_edit_cells`, which opens a file from the
 * workspace — so the same class of check has to run on the way in, not just on
 * the way out (§5.3).
 */
const UNSAFE_PART_MARKERS: readonly string[] = [
  "vbaProject",          // macro-enabled
  "xl/externalLinks/",   // pulls data from another workbook on open
  "xl/connections.xml",  // database/DDE connections
  "xl/queryTables/",
  "activeX",
  "oleObject",
  "embeddings/",
  "customUI",
  "_xmlsignatures/",
  "EncryptionInfo",
];

export interface XlsxSheetInfo {
  name: string;
  /** Package path of the worksheet part. */
  part: string;
  /** Highest 1-based row seen in `<sheetData>`. */
  rows: number;
  /** Highest 1-based column seen. */
  columns: number;
}

export type XlsxCellValue = string | number | boolean | null;

export interface XlsxCell {
  ref: string;
  row: number;
  column: number;
  type: "string" | "number" | "boolean" | "blank";
  value: XlsxCellValue;
  /** The value came from a formula's last saved result, not from evaluation. */
  cached?: boolean;
  /** The style says a built-in date format; the value is still the raw serial. */
  isDate?: boolean;
}

/* ------------------------------ workbook parts ---------------------------- */

function assertSafeWorkbook(bytes: Uint8Array): string[] {
  const names = readZipEntryNames(bytes);
  for (const name of names) {
    for (const marker of UNSAFE_PART_MARKERS) {
      if (name.toLowerCase().includes(marker.toLowerCase())) {
        throw new XlsxReadError("XLSX_UNSAFE_PART", marker);
      }
    }
  }
  if (!names.includes("xl/workbook.xml")) throw new XlsxReadError("XLSX_NOT_A_WORKBOOK", "xl/workbook.xml is missing");
  return names;
}

/** `rId3` → `worksheets/sheet3.xml`, resolved against `xl/`. */
function workbookRelationships(bytes: Uint8Array): Map<string, string> {
  const xml = readZipPartText(bytes, "xl/_rels/workbook.xml.rels");
  const map = new Map<string, string>();
  if (!xml) return map;
  for (const token of scanXml(xml, "xl/_rels/workbook.xml.rels")) {
    if (token.name !== "Relationship" || token.kind === "close") continue;
    const id = attr(token.raw, "Id");
    const target = attr(token.raw, "Target");
    if (!id || !target) continue;
    // A rels target is relative to the part's own directory (`xl/`); an absolute
    // one is anchored at the package root.
    map.set(id, target.startsWith("/") ? target.slice(1) : `xl/${target.replace(/^\.\//, "")}`);
  }
  return map;
}

/** Built-in number-format ids that mean "date" or "time" per ECMA-376 §18.8.30. */
const DATE_FORMAT_IDS = new Set([14, 15, 16, 17, 18, 19, 20, 21, 22, 45, 46, 47]);

/**
 * style index → is a built-in date format.
 *
 * Custom formats are deliberately not classified: deciding whether `yyyy"년"m"월"`
 * is a date means implementing Excel's format grammar, and a wrong answer here
 * silently mislabels data. Unclassified reads as "not a date", and the raw serial
 * is returned either way, so nothing is lost — only a hint.
 */
function dateStyles(bytes: Uint8Array): Set<number> {
  const xml = readZipPartText(bytes, "xl/styles.xml");
  const dateStyleIndices = new Set<number>();
  if (!xml) return dateStyleIndices;
  let inCellXfs = false;
  let index = 0;
  for (const token of scanXml(xml, "xl/styles.xml")) {
    if (token.name === "cellXfs") { inCellXfs = token.kind !== "close"; continue; }
    if (!inCellXfs || token.name !== "xf" || token.kind === "close") continue;
    const numFmtId = Number.parseInt(attr(token.raw, "numFmtId") ?? "0", 10);
    if (DATE_FORMAT_IDS.has(numFmtId)) dateStyleIndices.add(index);
    index += 1;
  }
  return dateStyleIndices;
}

function sharedStrings(bytes: Uint8Array): string[] {
  const xml = readZipPartText(bytes, "xl/sharedStrings.xml");
  if (!xml) return [];
  const strings: string[] = [];
  let current: string | null = null;
  for (const token of scanXml(xml, "xl/sharedStrings.xml")) {
    if (token.name === "si") {
      if (token.kind === "open") current = "";
      else if (token.kind === "close" && current !== null) { strings.push(current); current = null; }
      else if (token.kind === "selfClose") strings.push("");
      continue;
    }
    // A shared string can be several `<t>` runs (rich text); they concatenate.
    if (token.name === "t" && current !== null && token.kind !== "close") current += token.text;
  }
  return strings;
}

/** Sheet name → part path, in workbook order. */
function sheetIndex(bytes: Uint8Array): Array<{ name: string; part: string }> {
  const xml = readZipPartText(bytes, "xl/workbook.xml");
  if (!xml) throw new XlsxReadError("XLSX_NOT_A_WORKBOOK", "xl/workbook.xml is unreadable");
  const rels = workbookRelationships(bytes);
  const sheets: Array<{ name: string; part: string }> = [];
  let ordinal = 0;
  for (const token of scanXml(xml, "xl/workbook.xml")) {
    if (token.name !== "sheet" || token.kind === "close") continue;
    ordinal += 1;
    const name = attr(token.raw, "name");
    const id = attr(token.raw, "id");
    if (!name) continue;
    // Fall back to positional naming when the relationship is missing rather than
    // dropping the sheet — a workbook that names a sheet it cannot resolve is
    // reported as present-but-unreadable when someone tries to read it.
    sheets.push({ name, part: (id && rels.get(id)) || `xl/worksheets/sheet${ordinal}.xml` });
  }
  if (sheets.length === 0) throw new XlsxReadError("XLSX_NO_SHEETS");
  return sheets;
}

/* --------------------------------- public --------------------------------- */

export interface WorkbookDescription {
  sheets: XlsxSheetInfo[];
}

/** Sheet names and their extents, without materializing any cell values. */
export function describeWorkbook(bytes: Uint8Array): WorkbookDescription {
  assertSafeWorkbook(bytes);
  return {
    sheets: sheetIndex(bytes).map(({ name, part }) => {
      const xml = readZipPartText(bytes, part);
      let rows = 0;
      let columns = 0;
      if (xml) {
        for (const token of scanXml(xml, part)) {
          if (token.name !== "c" || token.kind === "close") continue;
          const ref = attr(token.raw, "r");
          if (!ref) continue;
          const parsed = parseCellRef(ref);
          if (!parsed) continue;
          rows = Math.max(rows, parsed.row);
          columns = Math.max(columns, parsed.column + 1);
        }
      }
      return { name, part, rows, columns };
    }),
  };
}

export interface CellRange {
  startRow: number; endRow: number; startColumn: number; endColumn: number;
}

/**
 * Parse a closed A1 range (§12.2 item 2).
 *
 * Only a single cell or a closed rectangle. Open ranges (`A1:`), whole
 * rows/columns (`A:A`, `1:1`), 3-D references and external-workbook references
 * are refused — each of them means "an unbounded amount of data", and the tool
 * that calls this has a per-call cell budget it could not honor otherwise.
 */
export function parseRange(text: string): CellRange {
  const value = text.trim().toUpperCase();
  if (value.includes("!")) throw new XlsxReadError("XLSX_RANGE_SHEET_QUALIFIED", "pass the sheet as its own argument, not inside the range");
  if (value.includes("[")) throw new XlsxReadError("XLSX_RANGE_EXTERNAL", "external workbook references are not supported");
  const parts = value.split(":");
  if (parts.length > 2) throw new XlsxReadError("XLSX_RANGE_INVALID", text);
  const first = parseCellRef(parts[0]);
  if (!first) throw new XlsxReadError("XLSX_RANGE_INVALID", `${text} — use a form like A1 or A1:C50`);
  if (parts.length === 1) {
    return { startRow: first.row, endRow: first.row, startColumn: first.column, endColumn: first.column };
  }
  const second = parseCellRef(parts[1]);
  if (!second) throw new XlsxReadError("XLSX_RANGE_OPEN", `${text} — both ends must be a cell, e.g. A1:C50`);
  const range = {
    startRow: Math.min(first.row, second.row), endRow: Math.max(first.row, second.row),
    startColumn: Math.min(first.column, second.column), endColumn: Math.max(first.column, second.column),
  };
  if (range.endRow > 1_048_576 || range.endColumn > 16_383) throw new XlsxReadError("XLSX_RANGE_OUT_OF_BOUNDS", text);
  return range;
}

export function parseCellRef(ref: string): { row: number; column: number } | undefined {
  const match = /^([A-Z]{1,3})([1-9]\d{0,6})$/.exec(ref.trim().toUpperCase());
  if (!match) return undefined;
  const row = Number.parseInt(match[2], 10);
  const column = columnIndex(match[1]);
  if (row < 1 || row > 1_048_576 || column < 0 || column > 16_383) return undefined;
  return { row, column };
}

export interface ReadSheetOptions {
  range?: CellRange;
  /** Refuse rather than truncate past this many cells (§1.4). */
  maxCells: number;
}

export interface ReadSheetResult {
  sheet: string;
  cells: XlsxCell[];
  /** Extent actually returned. */
  range: CellRange;
}

/** Read the populated cells of one sheet, optionally windowed to a range. */
export function readSheetCells(bytes: Uint8Array, sheetName: string, options: ReadSheetOptions): ReadSheetResult {
  assertSafeWorkbook(bytes);
  const sheet = sheetIndex(bytes).find((item) => item.name === sheetName);
  if (!sheet) throw new XlsxReadError("XLSX_SHEET_NOT_FOUND", sheetName);
  const xml = readZipPartText(bytes, sheet.part);
  if (!xml) throw new XlsxReadError("XLSX_SHEET_UNREADABLE", sheetName);

  const strings = sharedStrings(bytes);
  const dates = dateStyles(bytes);
  const cells: XlsxCell[] = [];
  let inSheetData = false;

  /**
   * Everything accumulated for the cell currently being read.
   *
   * Kept in one object so `flush` reads a consistent snapshot: the value, the
   * type attribute and the style index all belong to the same `<c>`, and holding
   * them in separate variables invites reading one of them after the next cell
   * has already overwritten it.
   */
  interface Pending { ref: string; type: string; style: number; value?: string; inline?: string; formula: boolean }
  let pending: Pending | undefined;

  const flush = (): void => {
    const cell = pending;
    pending = undefined;
    if (!cell) return;
    const position = parseCellRef(cell.ref);
    if (!position) return;
    if (options.range && (position.row < options.range.startRow || position.row > options.range.endRow
      || position.column < options.range.startColumn || position.column > options.range.endColumn)) return;
    if (cells.length >= options.maxCells) {
      throw new XlsxReadError("XLSX_TOO_MANY_CELLS", `more than ${options.maxCells} populated cells; narrow the range`);
    }
    cells.push(buildCell(cell, position));
  };

  function buildCell(cell: Pending, position: { row: number; column: number }): XlsxCell {
    const ref = `${columnName(position.column)}${position.row}`;
    const base = { ref, row: position.row, column: position.column };
    const cached = cell.formula ? { cached: true } : {};
    switch (cell.type) {
      case "s": {
        // A shared-string cell's `<v>` is an index into sharedStrings.xml.
        const index = Number.parseInt(cell.value ?? "", 10);
        return { ...base, ...cached, type: "string", value: Number.isFinite(index) ? strings[index] ?? "" : "" };
      }
      case "inlineStr":
        return { ...base, ...cached, type: "string", value: cell.inline ?? "" };
      case "str":
        // A formula's cached string result — always cached by definition.
        return { ...base, type: "string", value: cell.value ?? "", cached: true };
      case "b":
        return { ...base, ...cached, type: "boolean", value: cell.value === "1" };
      case "e":
        // An error value (#REF!, #VALUE!). Surfaced as text so the caller sees
        // what Excel shows instead of a silent blank.
        return { ...base, type: "string", value: cell.value ?? "#ERROR", cached: true };
      default: {
        if (cell.value === undefined || cell.value === "") return { ...base, ...cached, type: "blank", value: null };
        const numeric = Number(cell.value);
        if (!Number.isFinite(numeric)) return { ...base, ...cached, type: "string", value: cell.value };
        // The raw serial is returned either way; `isDate` is only a hint.
        return { ...base, ...cached, type: "number", value: numeric, ...(dates.has(cell.style) ? { isDate: true } : {}) };
      }
    }
  }

  for (const token of scanXml(xml, sheet.part)) {
    if (token.name === "sheetData") { inSheetData = token.kind !== "close"; if (!inSheetData) flush(); continue; }
    if (!inSheetData) continue;
    if (token.name === "c") {
      // Any open `<c>` ends the previous one, whether or not it was closed
      // properly — a hand-edited sheet may omit the close tag.
      flush();
      if (token.kind === "close") continue;
      const ref = attr(token.raw, "r");
      if (!ref) continue;
      pending = {
        ref,
        type: attr(token.raw, "t") ?? "",
        style: Number.parseInt(attr(token.raw, "s") ?? "-1", 10),
        formula: false,
      };
      // A self-closing `<c r="A1" s="2"/>` is a styled blank with no value.
      if (token.kind === "selfClose") flush();
      continue;
    }
    if (!pending) continue;
    // `<f>` is recorded, never evaluated: the `<v>` beside it is Excel's last
    // saved result and that is what the reader returns.
    if (token.name === "f") { pending.formula = true; continue; }
    if (token.name === "v" && token.kind !== "close") { pending.value = token.text; continue; }
    if (token.name === "t" && token.kind !== "close") { pending.inline = (pending.inline ?? "") + token.text; continue; }
  }
  flush();

  const range = options.range ?? {
    startRow: cells.length ? Math.min(...cells.map((c) => c.row)) : 1,
    endRow: cells.length ? Math.max(...cells.map((c) => c.row)) : 1,
    startColumn: cells.length ? Math.min(...cells.map((c) => c.column)) : 0,
    endColumn: cells.length ? Math.max(...cells.map((c) => c.column)) : 0,
  };
  return { sheet: sheetName, cells, range };
}
