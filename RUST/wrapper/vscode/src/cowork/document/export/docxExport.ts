/**
 * Cowork Document — DOCX Export Renderer
 *
 * Implements the ExportRenderer interface for the "docx" format by mapping
 * CoworkDocumentV1 blocks onto the `docx` package's document model. This is a
 * lossy adapter, exactly like the Markdown/HTML/PDF renderers: the canonical
 * source of truth stays the JSON AST.
 *
 * `docx` is imported dynamically so hosts that never export DOCX do not pay
 * for the dependency (same pattern as the mammoth-based DOCX import).
 * MUST NOT import vscode, electron, or DOM APIs.
 * Reference: GUI_Plan/08-cowork-document-plan.md §10; GUI_Plan/26 §7.2
 */

import { validateOfficePackage } from "../../office/ooxmlValidator.js";
import type { ExportRenderer } from "../../business/CoworkExportService.js";
import type {
  BlockNode,
  CoworkDocumentV1,
  TableCellNode,
  TextMark,
  TextNode,
} from "../../contracts/document.js";
import type { JsonValue } from "../../contracts/common.js";

/** Subset of the `docx` module surface this renderer uses. */
type DocxModule = typeof import("docx");

/** Paragraph-level layout carried down from list/quote/callout containers. */
interface BlockContext {
  /** Left indent in twips (1/20 pt). */
  indentLeft: number;
  /** Text placed before the first run of the first paragraph (list marker). */
  prefix?: string;
  /** Render paragraph text in italics (blockquote). */
  italic?: boolean;
}

export const docxExportRenderer: ExportRenderer = {
  format: "docx" as const,

  async render({ content, resolveAsset, signal }: {
    content: JsonValue;
    options: Record<string, JsonValue>;
    resolveAsset: (assetId: string) => Promise<Uint8Array>;
    signal: AbortSignal;
  }): Promise<Uint8Array> {
    if (signal.aborted) throw new Error("Export cancelled");
    const document = content as unknown as CoworkDocumentV1;
    const docx = (await import("docx")) as unknown as DocxModule;
    if (signal.aborted) throw new Error("Export cancelled");

    const children: unknown[] = [];
    for (const node of document.doc.content) {
      if (signal.aborted) throw new Error("Export cancelled");
      children.push(...await renderBlock(docx, node, resolveAsset, { indentLeft: 0 }));
    }
    // An empty body produces a file some readers reject; keep one blank
    // paragraph so an empty artifact still exports to an openable document.
    if (children.length === 0) children.push(new docx.Paragraph({ children: [] }));

    const title = typeof document.metadata?.title === "string" ? document.metadata.title : undefined;
    const file = new docx.Document({
      title,
      sections: [{ children: children as never }],
    });
    const bytes = new Uint8Array(await docx.Packer.toBuffer(file));
    // `CoworkExportService.runExport` writes whatever this returns straight to
    // a temp file and renames it over the destination, so this is the last
    // point at which a malformed package can be stopped. pptx/xlsx got this
    // check in GUI_Plan 44 T4 and docx did not, while `code-map.md` and
    // `explan/28` described every Office export as validated (감사 G-1).
    const result = validateOfficePackage(bytes, "docx");
    if (!result.ok) throw new Error(`OOXML_VALIDATION_FAILED: ${result.errors.join(", ")}`);
    return bytes;
  },
};

async function renderBlock(
  docx: DocxModule,
  node: BlockNode,
  resolveAsset: (assetId: string) => Promise<Uint8Array>,
  context: BlockContext,
): Promise<unknown[]> {
  const indent = context.indentLeft > 0 ? { left: context.indentLeft } : undefined;

  switch (node.type) {
    case "paragraph":
      return [new docx.Paragraph({
        indent,
        children: withPrefix(docx, inlineRuns(docx, node.content, context.italic), context.prefix),
      })];

    case "heading":
      return [new docx.Paragraph({
        indent,
        heading: headingLevel(docx, node.level),
        children: withPrefix(docx, inlineRuns(docx, node.content, context.italic), context.prefix),
      })];

    case "bulletList":
    case "orderedList": {
      const ordered = node.type === "orderedList";
      const out: unknown[] = [];
      for (const [index, item] of node.content.entries()) {
        const marker = item.checked === undefined
          ? (ordered ? `${index + 1}. ` : "• ")
          : (item.checked ? "☑ " : "☐ ");
        for (const [childIndex, child] of item.content.entries()) {
          out.push(...await renderBlock(docx, child, resolveAsset, {
            indentLeft: context.indentLeft + 360,
            // Only the first child block of an item carries the marker so a
            // multi-block list item does not repeat its bullet.
            prefix: childIndex === 0 ? marker : undefined,
            italic: context.italic,
          }));
        }
      }
      return out;
    }

    case "blockquote": {
      const out: unknown[] = [];
      for (const [index, child] of node.content.entries()) {
        // `docx` has no blockquote block; quoted text becomes indented italic
        // paragraphs so the visual intent survives the conversion.
        out.push(...await renderBlock(docx, child, resolveAsset, {
          indentLeft: context.indentLeft + 360,
          prefix: index === 0 ? context.prefix : undefined,
          italic: true,
        }));
      }
      return out.length > 0 ? out : [new docx.Paragraph({ indent, children: [] })];
    }

    case "codeBlock":
      return node.code.split(/\r?\n/).map((line, index) => new docx.Paragraph({
        indent,
        shading: { type: docx.ShadingType.SOLID, color: "F5F5F5", fill: "F5F5F5" },
        children: withPrefix(
          docx,
          [new docx.TextRun({ text: line, font: "Consolas", size: 20 })],
          index === 0 ? context.prefix : undefined,
        ),
      }));

    case "horizontalRule":
      return [new docx.Paragraph({
        indent,
        children: [],
        border: { bottom: { style: docx.BorderStyle.SINGLE, size: 6, color: "999999", space: 1 } },
      })];

    case "table":
      return [new docx.Table({
        width: { size: 100, type: docx.WidthType.PERCENTAGE },
        rows: await Promise.all(node.content.map(async (row) => new docx.TableRow({
          children: await Promise.all(row.content.map((cell) => renderTableCell(docx, cell, resolveAsset))),
        }))),
      })];

    case "image": {
      const bytes = await resolveAsset(node.assetId).catch(() => undefined);
      if (!bytes) {
        return [new docx.Paragraph({
          indent,
          children: withPrefix(docx, [new docx.TextRun({ text: `[image: ${node.alt ?? node.assetId}]`, italics: true })], context.prefix),
        })];
      }
      const width = node.width && node.width > 0 ? Math.min(Math.round(node.width), 600) : 480;
      const blocks: unknown[] = [new docx.Paragraph({
        indent,
        alignment: alignment(docx, node.alignment),
        children: [new docx.ImageRun({
          // The `docx` image run requires an explicit source type; PNG covers
          // every asset the image pipeline ingests as a canvas raster.
          type: "png",
          data: bytes,
          transformation: { width, height: Math.round(width * 0.75) },
        } as never)],
      })];
      if (node.caption) {
        blocks.push(new docx.Paragraph({
          indent,
          alignment: alignment(docx, node.alignment),
          children: [new docx.TextRun({ text: node.caption, italics: true, size: 18 })],
        }));
      }
      return blocks;
    }

    case "callout": {
      const out: unknown[] = [new docx.Paragraph({
        indent,
        children: withPrefix(docx, [new docx.TextRun({ text: node.kind.toUpperCase(), bold: true, size: 18 })], context.prefix),
      })];
      for (const child of node.content) {
        out.push(...await renderBlock(docx, child, resolveAsset, {
          indentLeft: context.indentLeft + 360,
          italic: context.italic,
        }));
      }
      return out;
    }

    case "pageBreak":
      return [new docx.Paragraph({ children: [new docx.PageBreak()] })];

    case "opaque":
      // Unknown/future nodes stay visible placeholders rather than being
      // dropped, matching the AST's opaque-node contract.
      return [new docx.Paragraph({
        indent,
        children: withPrefix(docx, [new docx.TextRun({ text: `[unsupported block: ${node.originalType}]`, italics: true })], context.prefix),
      })];

    default:
      return [];
  }
}

async function renderTableCell(
  docx: DocxModule,
  cell: TableCellNode,
  resolveAsset: (assetId: string) => Promise<Uint8Array>,
): Promise<InstanceType<DocxModule["TableCell"]>> {
  const children: unknown[] = [];
  for (const child of cell.content) {
    children.push(...await renderBlock(docx, child, resolveAsset, { indentLeft: 0 }));
  }
  if (children.length === 0) children.push(new docx.Paragraph({ children: [] }));
  return new docx.TableCell({
    children: children as never,
    shading: cell.isHeader ? { type: docx.ShadingType.SOLID, color: "EEEEEE", fill: "EEEEEE" } : undefined,
  });
}

function withPrefix(
  docx: DocxModule,
  runs: InstanceType<DocxModule["TextRun"]>[],
  prefix: string | undefined,
): InstanceType<DocxModule["TextRun"]>[] {
  if (!prefix) return runs;
  return [new docx.TextRun({ text: prefix }), ...runs];
}

function inlineRuns(docx: DocxModule, nodes: TextNode[], forceItalic?: boolean): InstanceType<DocxModule["TextRun"]>[] {
  return nodes.map((node) => {
    const marks = new Set((node.marks ?? []).map((mark) => mark.type));
    // Narrowed by `type` alone: spelling the scheme union out here meant adding
    // `fragment` to the contract broke this file for no reason of its own.
    const link = (node.marks ?? []).find((mark): mark is Extract<TextMark, { type: "link" }> => mark.type === "link");
    return new docx.TextRun({
      // A DOCX hyperlink field would need a relationship per link; rendering the
      // target inline keeps the destination visible without dropping it.
      text: link ? `${node.text} (${link.href})` : node.text,
      bold: marks.has("bold"),
      italics: marks.has("italic") || forceItalic === true,
      underline: marks.has("underline") ? {} : undefined,
      strike: marks.has("strike"),
      font: marks.has("code") ? "Consolas" : undefined,
    });
  });
}

function headingLevel(docx: DocxModule, level: 1 | 2 | 3 | 4 | 5 | 6): (typeof docx.HeadingLevel)[keyof typeof docx.HeadingLevel] {
  const levels = [
    docx.HeadingLevel.HEADING_1,
    docx.HeadingLevel.HEADING_2,
    docx.HeadingLevel.HEADING_3,
    docx.HeadingLevel.HEADING_4,
    docx.HeadingLevel.HEADING_5,
    docx.HeadingLevel.HEADING_6,
  ];
  return levels[level - 1] ?? docx.HeadingLevel.HEADING_1;
}

function alignment(docx: DocxModule, value: "left" | "center" | "right" | undefined): (typeof docx.AlignmentType)[keyof typeof docx.AlignmentType] {
  if (value === "center") return docx.AlignmentType.CENTER;
  if (value === "right") return docx.AlignmentType.RIGHT;
  return docx.AlignmentType.LEFT;
}
