/**
 * Cowork Domain Contracts — Image canvas canonical model
 *
 * ImageCanvasDocumentV1 is the revision content of a kind:"image" Artifact,
 * NOT the Project format. MUST NOT import vscode, electron, or DOM APIs.
 * Reference: GUI_Plan/09-cowork-image-plan.md §3
 */

import type { ColorValue, NormalizedRect, Transform2D, JsonValue } from "./common.js";

export interface Guide {
  orientation: "horizontal" | "vertical";
  /** Position in canvas pixels. */
  position: number;
}

// ─── Filters (non-destructive parameters) ───

export type ImageFilter =
  | { type: "brightness"; value: number } // -1..1
  | { type: "contrast"; value: number } // -1..1
  | { type: "saturation"; value: number } // -1..1
  | { type: "grayscale" }
  | { type: "invert" }
  | { type: "blur"; radius: number };

// ─── Objects ───

export interface RasterObject {
  type: "raster";
  objectId: string;
  assetId: string;
  transform: Transform2D;
  crop?: NormalizedRect;
  opacity: number; // 0..1
  visible: boolean;
  locked: boolean;
  filters: ImageFilter[];
  maskAssetId?: string;
}

export interface TextObject {
  type: "text";
  objectId: string;
  text: string;
  fontFamily: string;
  fontSize: number;
  fontWeight: "normal" | "bold";
  alignment: "left" | "center" | "right";
  color: ColorValue;
  lineHeight: number;
  transform: Transform2D;
  opacity: number;
  visible: boolean;
  locked: boolean;
}

/**
 * `polyline` covers arrows and any multi-segment stroke.
 *
 * There is deliberately no separate `arrow` kind. An arrow is a polyline whose
 * points trace the shaft and then the two barbs, so Fabric draws exactly what
 * the compositor draws with no special case in either — and a shape that
 * previews differently from how it exports is the defect P2-8 and P3-18 both
 * existed to remove.
 *
 * Freehand is deliberately absent too: Fabric's drawing mode produces a
 * `Path`, whose data is an SVG path *string*, and a string-valued geometry
 * field in the canonical model is the surface GUI_Plan 08 §3 rules out.
 */
export type ShapeKind = "rectangle" | "ellipse" | "line" | "polyline";

export interface ShapeObject {
  type: "shape";
  objectId: string;
  shape: ShapeKind;
  fill: ColorValue;
  stroke?: ColorValue;
  strokeWidth?: number;
  points?: Array<{ x: number; y: number }>; // for line and polyline
  bounds?: NormalizedRect; // for rectangle/ellipse (relative to canvas)
  transform: Transform2D;
  opacity: number;
  visible: boolean;
  locked: boolean;
}

export interface GroupObject {
  type: "group";
  objectId: string;
  childObjectIds: string[];
  transform: Transform2D;
  opacity: number;
  visible: boolean;
  locked: boolean;
}

export type ImageCanvasObject = RasterObject | TextObject | ShapeObject | GroupObject;

// ─── Canvas document ───

export interface ImageCanvasDocumentV1 {
  schemaVersion: 1;
  canvas: {
    width: number;
    height: number;
    background: ColorValue;
    colorSpace: "srgb";
  };
  objects: ImageCanvasObject[];
  objectOrder: string[];
  metadata: {
    dpi?: number;
    guides?: Guide[];
    [key: string]: unknown;
  };
}

// ─── Image AI requests ───

export interface GenerateImageRequest {
  projectId: string;
  taskId: string;
  prompt: string;
  negativePrompt?: string;
  size: { width: number; height: number };
  count: number;
  style?: string;
}

export interface EditImageRequest {
  projectId: string;
  taskId: string;
  artifactId: string;
  baseRevisionId: string;
  sourceAssetId: string;
  /** Source bytes are supplied by the trusted agent process, never renderer IPC. */
  sourceImage?: Uint8Array;
  prompt: string;
  maskAssetId?: string;
  maskImage?: Uint8Array;
  operation: "inpainting" | "outpainting" | "variation" | "background-removal" | "upscale";
  strength?: number; // 0..1
}

// ─── Image proposal ───

export interface ImageProposalV1 {
  schemaVersion: 1;
  baseRevisionId: string;
  summary: string;
  operation: "generate" | "edit" | "variation" | "remove-background" | "upscale";
  /** Candidate result assets the user can choose from. */
  candidateAssetIds: string[];
  warnings: string[];
}
