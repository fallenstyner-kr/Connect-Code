/**
 * Cowork Business — Image Canvas Service
 *
 * Pure business logic for manipulating the ImageCanvasDocumentV1 canonical
 * model: add/remove/reorder objects, layer visibility/lock/opacity, and
 * non-destructive filter parameters. Produces NEW canvas documents; never
 * mutates the input or the source asset pixels (non-destructive, 09 §1).
 *
 * MUST NOT import vscode, electron, or DOM APIs.
 * Reference: GUI_Plan/09-cowork-image-plan.md §3, §5
 */

import type {
  ImageCanvasDocumentV1,
  ImageCanvasObject,
  ImageFilter,
} from "../contracts/image.js";
import { generateId, IDENTITY_TRANSFORM } from "../contracts/common.js";
import type { ColorValue } from "../contracts/common.js";

export class CanvasValidationError extends Error {
  constructor(
    public readonly code: string,
    message: string,
  ) {
    super(message);
    this.name = "CanvasValidationError";
  }
}

export interface AddRasterInput {
  assetId: string;
  transform?: typeof IDENTITY_TRANSFORM;
  opacity?: number;
}

export interface AddTextInput {
  text: string;
  fontFamily?: string;
  fontSize?: number;
  color?: ColorValue;
  transform?: typeof IDENTITY_TRANSFORM;
}

export interface AddShapeInput {
  shape: "rectangle" | "ellipse" | "line";
  fill: ColorValue;
  stroke?: ColorValue;
  strokeWidth?: number;
  bounds?: { x: number; y: number; width: number; height: number };
  points?: Array<{ x: number; y: number }>;
  transform?: typeof IDENTITY_TRANSFORM;
}

/** Deep-clone helper to keep operations pure. */
function clone(canvas: ImageCanvasDocumentV1): ImageCanvasDocumentV1 {
  return JSON.parse(JSON.stringify(canvas)) as ImageCanvasDocumentV1;
}

function findObject(
  canvas: ImageCanvasDocumentV1,
  objectId: string,
): ImageCanvasObject | undefined {
  return canvas.objects.find((o) => o.objectId === objectId);
}

export class ImageCanvasService {
  /** Create an empty canvas document. */
  createCanvas(width: number, height: number, background: ColorValue): ImageCanvasDocumentV1 {
    if (width <= 0 || height <= 0) {
      throw new CanvasValidationError("BAD_SIZE", `Invalid canvas size ${width}x${height}`);
    }
    return {
      schemaVersion: 1,
      canvas: { width, height, background, colorSpace: "srgb" },
      objects: [],
      objectOrder: [],
      metadata: {},
    };
  }

  addRaster(canvas: ImageCanvasDocumentV1, input: AddRasterInput): ImageCanvasDocumentV1 {
    const next = clone(canvas);
    const objectId = generateId("obj");
    next.objects.push({
      type: "raster",
      objectId,
      assetId: input.assetId,
      transform: input.transform ?? { ...IDENTITY_TRANSFORM },
      opacity: input.opacity ?? 1,
      visible: true,
      locked: false,
      filters: [],
    });
    next.objectOrder.push(objectId);
    return next;
  }

  addText(canvas: ImageCanvasDocumentV1, input: AddTextInput): ImageCanvasDocumentV1 {
    const next = clone(canvas);
    const objectId = generateId("obj");
    next.objects.push({
      type: "text",
      objectId,
      text: input.text,
      fontFamily: input.fontFamily ?? "Malgun Gothic",
      fontSize: input.fontSize ?? 24,
      fontWeight: "normal",
      alignment: "left",
      color: input.color ?? { hex: "#000000" },
      lineHeight: 1.2,
      transform: input.transform ?? { ...IDENTITY_TRANSFORM },
      opacity: 1,
      visible: true,
      locked: false,
    });
    next.objectOrder.push(objectId);
    return next;
  }

  addShape(canvas: ImageCanvasDocumentV1, input: AddShapeInput): ImageCanvasDocumentV1 {
    const next = clone(canvas);
    const objectId = generateId("obj");
    next.objects.push({
      type: "shape",
      objectId,
      shape: input.shape,
      fill: input.fill,
      stroke: input.stroke,
      strokeWidth: input.strokeWidth,
      bounds: input.bounds,
      points: input.points,
      transform: input.transform ?? { ...IDENTITY_TRANSFORM },
      opacity: 1,
      visible: true,
      locked: false,
    });
    next.objectOrder.push(objectId);
    return next;
  }

  removeObject(canvas: ImageCanvasDocumentV1, objectId: string): ImageCanvasDocumentV1 {
    const next = clone(canvas);
    const idx = next.objects.findIndex((o) => o.objectId === objectId);
    if (idx === -1) {
      throw new CanvasValidationError("NOT_FOUND", `Object '${objectId}' not found`);
    }
    const obj = next.objects[idx];
    if (!obj) {
      throw new CanvasValidationError("NOT_FOUND", `Object '${objectId}' not found`);
    }
    if (obj.locked) {
      throw new CanvasValidationError("LOCKED", `Object '${objectId}' is locked`);
    }
    next.objects.splice(idx, 1);
    next.objectOrder = next.objectOrder.filter((id) => id !== objectId);
    return next;
  }

  /** Move an object to a new z-index position in the order array. */
  reorder(canvas: ImageCanvasDocumentV1, objectId: string, toIndex: number): ImageCanvasDocumentV1 {
    const next = clone(canvas);
    const from = next.objectOrder.indexOf(objectId);
    if (from === -1) {
      throw new CanvasValidationError("NOT_FOUND", `Object '${objectId}' not found`);
    }
    const clamped = Math.max(0, Math.min(toIndex, next.objectOrder.length - 1));
    next.objectOrder.splice(from, 1);
    next.objectOrder.splice(clamped, 0, objectId);
    return next;
  }

  setVisible(canvas: ImageCanvasDocumentV1, objectId: string, visible: boolean): ImageCanvasDocumentV1 {
    const next = clone(canvas);
    const obj = findObject(next, objectId);
    if (!obj) throw new CanvasValidationError("NOT_FOUND", `Object '${objectId}' not found`);
    obj.visible = visible;
    return next;
  }

  setLocked(canvas: ImageCanvasDocumentV1, objectId: string, locked: boolean): ImageCanvasDocumentV1 {
    const next = clone(canvas);
    const obj = findObject(next, objectId);
    if (!obj) throw new CanvasValidationError("NOT_FOUND", `Object '${objectId}' not found`);
    obj.locked = locked;
    return next;
  }

  setOpacity(canvas: ImageCanvasDocumentV1, objectId: string, opacity: number): ImageCanvasDocumentV1 {
    if (opacity < 0 || opacity > 1) {
      throw new CanvasValidationError("BAD_OPACITY", `Opacity must be 0..1, got ${opacity}`);
    }
    const next = clone(canvas);
    const obj = findObject(next, objectId);
    if (!obj) throw new CanvasValidationError("NOT_FOUND", `Object '${objectId}' not found`);
    obj.opacity = opacity;
    return next;
  }

  /** Replace the non-destructive filter stack on a raster object. */
  setFilters(canvas: ImageCanvasDocumentV1, objectId: string, filters: ImageFilter[]): ImageCanvasDocumentV1 {
    const next = clone(canvas);
    const obj = findObject(next, objectId);
    if (!obj) throw new CanvasValidationError("NOT_FOUND", `Object '${objectId}' not found`);
    if (obj.type !== "raster") {
      throw new CanvasValidationError("NOT_RASTER", `Object '${objectId}' is not a raster object`);
    }
    this.validateFilters(filters);
    obj.filters = filters;
    return next;
  }

  private validateFilters(filters: ImageFilter[]): void {
    for (const f of filters) {
      if (f.type === "brightness" || f.type === "contrast" || f.type === "saturation") {
        if (f.value < -1 || f.value > 1) {
          throw new CanvasValidationError("BAD_FILTER", `${f.type} value must be -1..1, got ${f.value}`);
        }
      }
      if (f.type === "blur" && f.radius < 0) {
        throw new CanvasValidationError("BAD_FILTER", `blur radius must be >= 0`);
      }
    }
  }

  /** Collect all asset ids referenced by the canvas (for revision linkage). */
  referencedAssetIds(canvas: ImageCanvasDocumentV1): string[] {
    const ids = new Set<string>();
    for (const obj of canvas.objects) {
      if (obj.type === "raster") {
        ids.add(obj.assetId);
        if (obj.maskAssetId) ids.add(obj.maskAssetId);
      }
    }
    return [...ids];
  }
}
