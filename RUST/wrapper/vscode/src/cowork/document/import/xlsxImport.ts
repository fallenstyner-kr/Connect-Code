/**
 * Cowork Document — XLSX Import
 *
 * Turns a workbook into a CoworkDocumentV1: one heading per sheet, one table
 * per sheet. Same reason as the PPTX importer — `.xlsx` was not in the
 * extension list, so it was stored as an opaque asset with a media-type
 * *warning* nobody sees and none of its values extracted.
 *
 * A spreadsheet is the input most able to produce an unusable document: sheets
 * routinely run to hundreds of thousands of cells. `readSheetCells` refuses
 * rather than truncates past its `maxCells` budget, so this module does the
 * windowing itself — it computes a rectangle that fits the budget, reads that,
 * and **states in the document** what it left out. A short table that does not
 * admit it is short is worse than no import.
 *
 * Values are imported as the reader gives them: a date is a raw serial with an
 * `isDate` flag, and a formula cell carries its last saved result. Neither is
 * re-interpreted here, because guessing a locale's date format would silently
 * change data.
 *
 * MUST NOT import vscode, electron, or DOM APIs.
 */

import type {
  CoworkDocumentV1,
  BlockNode,
  ParagraphNode,
  HeadingNode,
  TableNode,
  TableRowNode,
  TableCellNode,
} from "../../contracts/document.js";
import { generateId } from "../../contracts/common.js";
import { describeWorkbook, readSheetCells, type XlsxCell } from "../../office/xlsxRead.js";

export interface XlsxImportLimits {
  /** Sheets to import. */
  maxSheets: number;
  /** Cell budget per sheet; the imported rectangle is shrunk to fit it. */
  maxCellsPerSheet: number;
  /** Characters kept per cell. */
  maxCellChars: number;
}

export const DEFAULT_XLSX_IMPORT_LIMITS: XlsxImportLimits = {
  maxSheets: 50,
  maxCellsPerSheet: 5000,
  maxCellChars: 1000,
};

function paragraph(text: string): ParagraphNode {
  return { type: "paragraph", nodeId: generateId("node"), content: [{ type: "text", text }] };
}

function heading(level: HeadingNode["level"], text: string): HeadingNode {
  return { type: "heading", nodeId: generateId("node"), level, content: [{ type: "text", text }] };
}

function cellNode(text: string, isHeader: boolean): TableCellNode {
  return { type: "tableCell", nodeId: generateId("node"), isHeader, content: [paragraph(text)] };
}

/** Render a cell value without reinterpreting it. */
function renderValue(cell: XlsxCell | undefined, maxChars: number): string {
  if (!cell || cell.value === null || cell.value === undefined) return "";
  const text = typeof cell.value === "string" ? cell.value : String(cell.value);
  return text.length <= maxChars ? text : `${text.slice(0, maxChars)}…`;
}

/**
 * Import an XLSX buffer as a CoworkDocumentV1.
 *
 * Throws `XlsxReadError` from the reader when the package itself is unusable.
 * A single unreadable *sheet* does not fail the workbook: it becomes a note, so
 * the other sheets still arrive.
 */
export function xlsxToCoworkDocument(
  bytes: Uint8Array,
  limits: XlsxImportLimits = DEFAULT_XLSX_IMPORT_LIMITS,
): CoworkDocumentV1 {
  const { sheets } = describeWorkbook(bytes);
  const nodes: BlockNode[] = [];
  const shownSheets = Math.min(sheets.length, Math.max(0, limits.maxSheets));

  for (let index = 0; index < shownSheets; index += 1) {
    const sheet = sheets[index]!;
    nodes.push(heading(2, sheet.name));

    if (sheet.rows === 0 || sheet.columns === 0) {
      nodes.push(paragraph("This sheet is empty."));
      continue;
    }

    // Column count is the harder bound to violate, so rows are what gets cut:
    // a wide table that loses columns loses fields, while one that loses rows
    // loses records the note can count.
    const columns = Math.min(sheet.columns, 64);
    const maxRows = Math.max(1, Math.floor(limits.maxCellsPerSheet / Math.max(1, columns)));
    const rows = Math.min(sheet.rows, maxRows);

    let cells: XlsxCell[];
    try {
      cells = readSheetCells(bytes, sheet.name, {
        range: { startRow: 1, endRow: rows, startColumn: 0, endColumn: columns - 1 },
        maxCells: limits.maxCellsPerSheet,
      }).cells;
    } catch (error) {
      nodes.push(paragraph(`This sheet could not be read: ${(error as Error).message}`));
      continue;
    }

    // Sparse by nature — index what came back rather than assuming a dense grid.
    const byPosition = new Map<string, XlsxCell>();
    for (const cell of cells) byPosition.set(`${cell.row}:${cell.column}`, cell);

    const tableRows: TableRowNode[] = [];
    for (let row = 1; row <= rows; row += 1) {
      const rowCells: TableCellNode[] = [];
      for (let column = 0; column < columns; column += 1) {
        rowCells.push(cellNode(renderValue(byPosition.get(`${row}:${column}`), limits.maxCellChars), row === 1));
      }
      tableRows.push({ type: "tableRow", nodeId: generateId("node"), content: rowCells });
    }

    const table: TableNode = { type: "table", nodeId: generateId("node"), content: tableRows };
    nodes.push(table);

    const droppedRows = sheet.rows - rows;
    const droppedColumns = sheet.columns - columns;
    if (droppedRows > 0 || droppedColumns > 0) {
      const parts: string[] = [];
      if (droppedRows > 0) parts.push(`${droppedRows} rows`);
      if (droppedColumns > 0) parts.push(`${droppedColumns} columns`);
      nodes.push(paragraph(`… ${parts.join(" and ")} of "${sheet.name}" were not imported (cell budget ${limits.maxCellsPerSheet})`));
    }
  }

  if (sheets.length > shownSheets) {
    nodes.push(paragraph(`… ${sheets.length - shownSheets} more sheets were not imported (limit ${limits.maxSheets})`));
  }
  if (nodes.length === 0) {
    nodes.push(paragraph("This workbook contained no sheets."));
  }

  return { schemaVersion: 1, doc: { type: "doc", content: nodes } };
}
