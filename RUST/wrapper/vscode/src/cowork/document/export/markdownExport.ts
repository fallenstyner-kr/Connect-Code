/**
 * Cowork Document — Markdown Export Renderer
 *
 * Implements the ExportRenderer interface for the "md" format.
 * Delegates to markdownProjection for AST → Markdown conversion.
 * MUST NOT import vscode, electron, or DOM APIs.
 * Reference: GUI_Plan/08-cowork-document-plan.md §10
 */

import type { ExportRenderer } from "../../business/CoworkExportService.js";
import { documentToMarkdown } from "../markdownProjection.js";
import type { CoworkDocumentV1 } from "../../contracts/document.js";
import type { JsonValue } from "../../contracts/common.js";

export const markdownExportRenderer: ExportRenderer = {
  format: "md" as const,

  async render({ content }: {
    content: JsonValue;
    options: Record<string, JsonValue>;
    resolveAsset: (assetId: string) => Promise<Uint8Array>;
    signal: AbortSignal;
  }): Promise<Uint8Array> {
    const doc = content as unknown as CoworkDocumentV1;
    const markdown = documentToMarkdown(doc);
    return new TextEncoder().encode(markdown);
  },
};
