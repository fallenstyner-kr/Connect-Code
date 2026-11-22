/**
 * Cowork Document — DOCX Import
 *
 * Converts a DOCX file buffer to a CoworkDocumentV1 AST: mammoth produces
 * HTML, the shared import sanitizer strips active content, and the shared HTML
 * importer maps the result onto the canonical AST. Reusing those two modules —
 * rather than a private HTML parser — keeps DOCX import under exactly the same
 * security and fidelity guarantees as HTML import.
 *
 * This is a lossy import; unsupported DOCX features become opaque nodes.
 * MUST NOT import vscode, electron, or DOM APIs.
 * Reference: GUI_Plan/08-cowork-document-plan.md §6
 */

import type { CoworkDocumentV1 } from "../../contracts/document.js";
import { sanitizeHtml } from "../../security/ImportSanitizer.js";
import { htmlToDocument } from "./htmlImport.js";

/**
 * Convert a DOCX buffer to HTML using mammoth. Dynamically imported so a host
 * that never imports DOCX does not load the dependency.
 */
export async function docxToHtml(buffer: Buffer): Promise<string> {
  const mammoth = await import("mammoth");
  const result = await mammoth.convertToHtml({ buffer });
  return result.value;
}

/**
 * Import a DOCX file buffer as a CoworkDocumentV1 AST.
 *
 * @param buffer - The DOCX file buffer
 * @returns Sanitized CoworkDocumentV1 AST
 */
export async function docxToCoworkDocument(buffer: Buffer): Promise<CoworkDocumentV1> {
  return htmlToDocument(sanitizeHtml(await docxToHtml(buffer)));
}
