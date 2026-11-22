/**
 * The XLSX writer core (GUI_Plan 43 §5.3).
 *
 * Lifted out of `document/export/xlsxExport.ts`, which now keeps only the
 * document→sheet mapping. Two callers need the same workbook writer — the Cowork
 * export and the `excel_create` tool — and the alternative was a second writer
 * that agrees with this one until someone edits one of them.
 *
 * One change came with the move: cells are a tagged union rather than plain
 * strings. The export path only ever had text, but a tool taking cells from a
 * model needs `{type:"number", value:3}` and `{type:"string", value:"3"}` to be
 * different things — and, more importantly, needs `"=CMD(...)"` to be
 * unambiguously *text*. There is no formula cell type, so no input to this
 * writer can produce a formula (§12.2 item 1).
 *
 * MUST NOT import vscode, electron, or DOM APIs.
 */

import { buildZip, escapeXml, type ZipEntry } from "./ooxmlZip.js";

/** Hard ceilings so a malformed input cannot produce an unopenable book. */
export const XLSX_LIMITS = {
  maxSheets: 64,
  maxRowsPerSheet: 20_000,
  maxColumns: 256,
  /** Excel's own per-cell limit. */
  maxCellChars: 32_767,
  maxSheetName: 31,
} as const;

/** Sheet-name characters Excel rejects. */
export const INVALID_SHEET_CHARS = /[:\\/?*[\]]/g;

/**
 * A cell as the writer understands it.
 *
 * Deliberately no `formula` member. A model that wants a computed value can
 * write the value; letting it write a formula would put executable content into
 * a file the user opens, and no requirement here needs it.
 */
export type BuildCell =
  | { type: "string"; value: string }
  | { type: "number"; value: number }
  | { type: "boolean"; value: boolean }
  | { type: "blank" };

export interface BuildSheet {
  name: string;
  rows: BuildCell[][];
  /** Freeze and embolden the first row. */
  freezeHeader?: boolean;
}

/** Convenience for callers that only have text (the Cowork export path). */
export const textCell = (value: string): BuildCell => ({ type: "string", value });

/**
 * Defuse a text cell that a spreadsheet would treat as a formula.
 *
 * Every string cell here is written as `inlineStr`, so Excel does not compute it
 * on open — but a leading `=`/`+`/`-`/`@` becomes a formula the moment the cell
 * is copied, or the file passes through a converter that infers types. The
 * leading apostrophe is the standard guard and shows only in the formula bar.
 * This is not optional and there is no input that skips it.
 */
export function safeCellText(value: string): string {
  const trimmed = value.slice(0, XLSX_LIMITS.maxCellChars);
  return /^[=+\-@\t\r]/.test(trimmed) ? `'${trimmed}` : trimmed;
}

/** 0 → A, 25 → Z, 26 → AA. */
export function columnName(index: number): string {
  let name = "";
  let remaining = index;
  do {
    name = String.fromCharCode(65 + (remaining % 26)) + name;
    remaining = Math.floor(remaining / 26) - 1;
  } while (remaining >= 0);
  return name;
}

/** A → 0, Z → 25, AA → 26. Inverse of `columnName`. */
export function columnIndex(name: string): number {
  let index = 0;
  for (const char of name.toUpperCase()) {
    index = index * 26 + (char.charCodeAt(0) - 64);
  }
  return index - 1;
}

/** Trim and sanitize a sheet name into something Excel will open. */
export function normalizeSheetName(candidate: string, existing: readonly string[]): string {
  const cleaned = candidate.replace(INVALID_SHEET_CHARS, " ").trim().slice(0, XLSX_LIMITS.maxSheetName) || "Sheet";
  if (!existing.includes(cleaned)) return cleaned;
  for (let suffix = 2; suffix < 1000; suffix += 1) {
    const tag = ` (${suffix})`;
    const candidateName = `${cleaned.slice(0, XLSX_LIMITS.maxSheetName - tag.length)}${tag}`;
    if (!existing.includes(candidateName)) return candidateName;
  }
  return `${cleaned.slice(0, XLSX_LIMITS.maxSheetName - 6)}-${Date.now().toString(36).slice(-4)}`;
}

/** One `<c>` element. Exported because `excel_edit_cells` rewrites cells in place. */
export function cellXml(reference: string, cell: BuildCell, styled: boolean): string {
  const style = styled ? ' s="1"' : "";
  switch (cell.type) {
    case "blank":
      return `<c r="${reference}"${style}/>`;
    case "number":
      // Non-finite numbers have no SpreadsheetML representation; writing one
      // produces a file Excel repairs on open, so they become blanks instead.
      if (!Number.isFinite(cell.value)) return `<c r="${reference}"${style}/>`;
      return `<c r="${reference}"${style}><v>${cell.value}</v></c>`;
    case "boolean":
      return `<c r="${reference}" t="b"${style}><v>${cell.value ? 1 : 0}</v></c>`;
    case "string": {
      const text = safeCellText(cell.value);
      if (text.length === 0) return `<c r="${reference}" t="inlineStr"${style}/>`;
      // `xml:space="preserve"` keeps leading/trailing spaces the user typed.
      return `<c r="${reference}" t="inlineStr"${style}><is><t xml:space="preserve">${escapeXml(text)}</t></is></c>`;
    }
  }
}

export function sheetXml(sheet: BuildSheet): string {
  const rows = sheet.rows.map((cells, rowIndex) => {
    const rowNumber = rowIndex + 1;
    const cells_ = cells.map((cell, columnIndex) =>
      cellXml(`${columnName(columnIndex)}${rowNumber}`, cell, sheet.freezeHeader === true && rowIndex === 0)).join("");
    return `<row r="${rowNumber}">${cells_}</row>`;
  }).join("");

  const pane = sheet.freezeHeader
    ? '<sheetViews><sheetView workbookViewId="0"><pane ySplit="1" topLeftCell="A2" activePane="bottomLeft" state="frozen"/></sheetView></sheetViews>'
    : "";

  return `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>`
    + `<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">`
    + pane
    + `<sheetData>${rows}</sheetData>`
    + `</worksheet>`;
}

export function buildWorkbook(sheets: readonly BuildSheet[]): Uint8Array {
  const sheetEntries: ZipEntry[] = sheets.map((sheet, index) => ({
    path: `xl/worksheets/sheet${index + 1}.xml`,
    data: sheetXml(sheet),
  }));

  const contentTypes = `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>`
    + `<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">`
    + `<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>`
    + `<Default Extension="xml" ContentType="application/xml"/>`
    + `<Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>`
    + `<Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/>`
    + sheets.map((_, index) => `<Override PartName="/xl/worksheets/sheet${index + 1}.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>`).join("")
    + `</Types>`;

  const rootRels = `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>`
    + `<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">`
    + `<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>`
    + `</Relationships>`;

  const workbook = `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>`
    + `<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">`
    + `<sheets>`
    + sheets.map((sheet, index) => `<sheet name="${escapeXml(sheet.name)}" sheetId="${index + 1}" r:id="rId${index + 1}"/>`).join("")
    + `</sheets></workbook>`;

  // Only worksheet and styles relationships exist. No externalLink, no
  // connections part, no query table — generating none is a stronger guarantee
  // than detecting them later.
  const workbookRels = `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>`
    + `<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">`
    + sheets.map((_, index) => `<Relationship Id="rId${index + 1}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet${index + 1}.xml"/>`).join("")
    + `<Relationship Id="rId${sheets.length + 1}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>`
    + `</Relationships>`;

  // Two styles: default, and bold for a frozen header row.
  const styles = `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>`
    + `<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">`
    + `<fonts count="2"><font><sz val="11"/><name val="Calibri"/></font><font><b/><sz val="11"/><name val="Calibri"/></font></fonts>`
    + `<fills count="1"><fill><patternFill patternType="none"/></fill></fills>`
    + `<borders count="1"><border/></borders>`
    + `<cellStyleXfs count="1"><xf/></cellStyleXfs>`
    + `<cellXfs count="2"><xf xfId="0"/><xf xfId="0" fontId="1" applyFont="1"/></cellXfs>`
    + `</styleSheet>`;

  return buildZip([
    { path: "[Content_Types].xml", data: contentTypes },
    { path: "_rels/.rels", data: rootRels },
    { path: "xl/workbook.xml", data: workbook },
    { path: "xl/_rels/workbook.xml.rels", data: workbookRels },
    { path: "xl/styles.xml", data: styles },
    ...sheetEntries,
  ]);
}
