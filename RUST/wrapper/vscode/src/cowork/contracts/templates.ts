/**
 * Cowork Domain Contracts — Templates
 *
 * Built-in and user templates for new Artifacts.
 * MUST NOT import vscode, electron, or DOM APIs.
 * Reference: GUI_Plan/23-supplement... §10
 */

import type { BlockNode } from "./document.js";
import type { ImageCanvasObject } from "./image.js";
import type { ColorValue } from "./common.js";

export type TemplateCategory =
  | "report"
  | "letter"
  | "memo"
  | "presentation"
  | "blank"
  | "custom";

export interface CoworkTemplate {
  templateId: string;
  kind: "document" | "image";
  name: { ko: string; en: string };
  description: { ko: string; en: string };
  category: TemplateCategory;
  documentTemplate?: {
    nodes: BlockNode[];
    customInstructions?: string;
    defaultLocale?: string;
  };
  imageTemplate?: {
    canvasSize: { width: number; height: number };
    backgroundColor: ColorValue;
    initialObjects?: ImageCanvasObject[];
  };
  builtin: boolean;
}
