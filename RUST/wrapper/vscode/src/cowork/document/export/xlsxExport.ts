/**
 * Cowork document → XLSX, generated in process (GUI_Plan 40 §8).
 *
 * The plan originally routed this through the `sbroenne/mcp-server-excel`
 * sidecar, which required Excel to be installed, COM to be registered, an
 * interactive desktop session, and a verified sidecar binary on disk. XLSX is
 * a ZIP of XML parts, so none of that is necessary to write one — and removing
 * the sidecar removes every failure mode §5–§6 of that plan existed to guard:
 * no `not-installed`, no `office-missing`, no supply chain, no network.
 *
 * What the document maps to:
 *   - each `table` node becomes its own worksheet, header row frozen,
 *   - everything else becomes rows on a leading "문서" sheet, one row per block,
 *     so a document with no tables still exports something meaningful.
 *
 * Formulas are never emitted. A cell whose text begins with `=`, `+`, `-` or
 * `@` is written as an inline string and prefixed defensively, because a
 * spreadsheet that evaluates text it received from a model is a CSV-injection
 * vector aimed at whoever opens the file.
 *
 * MUST NOT import vscode, electron, or DOM APIs.
 */

import type { ExportRenderer } from "../../business/CoworkExportService.js";
import type {
  BlockNode,
  CoworkDocumentV1,
  TableNode,
  TextNode,
} from "../../contracts/document.js";
import { validateOfficePackage } from "../../office/ooxmlValidator.js";
// GUI_Plan 43 §5.3: the workbook writer moved to office/xlsxBuild.ts so the
// `excel_create` tool and this exporter emit the same bytes from one implementation.
import { buildWorkbook, textCell, XLSX_LIMITS, type BuildSheet } from "../../office/xlsxBuild.js";

/** Hard ceilings so a malformed document cannot produce an unopenable book. */
const MAX_SHEETS = 64;
const MAX_ROWS_PER_SHEET = 20_000;
const MAX_COLUMNS = 256;
const MAX_CELL_CHARS = 32_767; // Excel's own per-cell limit.

/** Sheet names Excel rejects, plus the characters it forbids. */
const INVALID_SHEET_CHARS = /[:\\/?*[\]]/g;
const MAX_SHEET_NAME = 31;

interface Sheet {
  name: string;
  rows: string[][];
  /** Freeze the header row when the source was a table with a header. */
  freezeHeader: boolean;
}

export const xlsxExportRenderer: ExportRenderer = {
  format: "xlsx" as const,
  async render(input): Promise<Uint8Array> {
    const document = input.content as unknown as CoworkDocumentV1;
    if (!document || typeof document !== "object" || !Array.isArray(document.doc?.content)) {
      throw new Error("XLSX_DOCUMENT_INVALID");
    }
    input.signal.throwIfAborted();
    const sheets = buildSheets(document);
    input.signal.throwIfAborted();
    // Last point before `CoworkExportService` writes these bytes to disk; see
    // the note on the same call in `pptxExport.ts` (GUI_Plan 44 T4).
    const bytes = buildWorkbook(toBuildSheets(sheets));
    const validation = validateOfficePackage(bytes, "xlsx");
    if (!validation.ok) throw new Error(`OOXML_VALIDATION_FAILED: ${validation.errors.join(", ")}`);
    return bytes;
  },
};

function buildSheets(document: CoworkDocumentV1): Sheet[] {
  const blocks = document.doc.content;
  const tables = blocks.filter((node): node is TableNode => node.type === "table");
  const sheets: Sheet[] = [];

  const narrative = blocks
    .filter((node) => node.type !== "table")
    .map((node) => describeBlock(node))
    .filter((row): row is string[] => row !== null);
  if (narrative.length > 0) {
    sheets.push({
      name: uniqueSheetName("문서", sheets),
      rows: [["종류", "내용"], ...narrative].slice(0, MAX_ROWS_PER_SHEET),
      freezeHeader: true,
    });
  }

  for (const table of tables) {
    if (sheets.length >= MAX_SHEETS) break;
    const rows = table.content
      .map((row) => row.content.map((cell) => blocksToText(cell.content)).slice(0, MAX_COLUMNS))
      .slice(0, MAX_ROWS_PER_SHEET);
    if (rows.length === 0) continue;
    const hasHeader = table.content[0]?.content.some((cell) => cell.isHeader === true) === true;
    sheets.push({
      name: uniqueSheetName(rows[0]?.[0]?.trim() || "표", sheets),
      rows,
      freezeHeader: hasHeader,
    });
  }

  // A workbook with no sheets is invalid; say so in the file rather than
  // producing something Excel refuses to open.
  if (sheets.length === 0) {
    sheets.push({ name: "문서", rows: [["내용 없음"]], freezeHeader: false });
  }
  return sheets;
}

/** One row per non-table block, or null for blocks with nothing to say. */
function describeBlock(node: BlockNode): string[] | null {
  switch (node.type) {
    case "heading":
      return [`제목 ${node.level}`, inlineText(node.content)];
    case "paragraph": {
      const text = inlineText(node.content);
      return text.length > 0 ? ["문단", text] : null;
    }
    case "bulletList":
    case "orderedList":
      return [node.type === "bulletList" ? "목록" : "번호 목록", node.content.map((item) => blocksToText(item.content)).filter(Boolean).join("\n")];
    case "blockquote":
      return ["인용", blocksToText(node.content)];
    case "codeBlock":
      return [`코드${node.language ? ` (${node.language})` : ""}`, node.code];
    case "callout":
      return [`강조 (${node.kind})`, blocksToText(node.content)];
    case "image":
      // The bytes belong in a picture part, not a cell. Naming it keeps the
      // row meaningful without pretending the image was exported.
      return ["이미지", node.caption || node.alt || "(설명 없음)"];
    case "horizontalRule":
    case "pageBreak":
    case "opaque":
    case "table":
      return null;
    default:
      return null;
  }
}

function blocksToText(nodes: readonly BlockNode[]): string {
  return nodes
    .map((node) => {
      if (node.type === "paragraph" || node.type === "heading") return inlineText(node.content);
      if (node.type === "codeBlock") return node.code;
      if (node.type === "blockquote" || node.type === "callout") return blocksToText(node.content);
      if (node.type === "bulletList" || node.type === "orderedList") {
        return node.content.map((item) => blocksToText(item.content)).join("\n");
      }
      return "";
    })
    .filter((text) => text.length > 0)
    .join("\n");
}

function inlineText(nodes: readonly TextNode[]): string {
  return nodes.map((node) => node.text ?? "").join("");
}

function uniqueSheetName(candidate: string, existing: readonly Sheet[]): string {
  const base = candidate.replace(INVALID_SHEET_CHARS, " ").trim().slice(0, MAX_SHEET_NAME) || "시트";
  let name = base;
  let suffix = 2;
  while (existing.some((sheet) => sheet.name === name)) {
    const tail = ` (${suffix})`;
    name = `${base.slice(0, MAX_SHEET_NAME - tail.length)}${tail}`;
    suffix += 1;
  }
  return name;
}

/**
 * Text sheets → the shared writer's tagged-cell form.
 *
 * Every exported cell is a string: a Cowork document's table cells are rendered
 * text, and inferring numbers here would change what the user sees in Excel from
 * what they saw in the document.
 */
function toBuildSheets(sheets: readonly Sheet[]): BuildSheet[] {
  return sheets.map((sheet) => ({
    name: sheet.name,
    rows: sheet.rows.map((row) => row.map(textCell)),
    freezeHeader: sheet.freezeHeader,
  }));
}
