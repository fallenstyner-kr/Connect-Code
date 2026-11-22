/**
 * Cowork Image — Validator
 *
 * Validates an ImageCanvasDocumentV1 for structural integrity and limits.
 * MUST NOT import vscode, electron, or DOM APIs.
 * Reference: GUI_Plan/09-cowork-image-plan.md §3
 */

import type {
  ImageCanvasDocumentV1,
  ImageCanvasObject,
  RasterObject,
  TextObject,
  ShapeObject,
  GroupObject,
} from "../contracts/image.js";
import { DEFAULT_ASSET_LIMITS } from "../contracts/assets.js";

export interface ValidationResult {
  ok: boolean;
  errors: string[];
  warnings: string[];
}

export function validateImageCanvas(canvas: ImageCanvasDocumentV1): ValidationResult {
  const errors: string[] = [];
  const warnings: string[] = [];

  // Schema version
  if (canvas.schemaVersion !== 1) {
    errors.push(`Unsupported schemaVersion: ${canvas.schemaVersion}`);
  }

  // Canvas dimensions
  const { width, height } = canvas.canvas;
  if (width <= 0 || height <= 0) {
    errors.push(`Invalid canvas dimensions: ${width}x${height}`);
  }
  if (width > DEFAULT_ASSET_LIMITS.maxCanvasDimension) {
    errors.push(`Canvas width ${width} exceeds max ${DEFAULT_ASSET_LIMITS.maxCanvasDimension}`);
  }
  if (height > DEFAULT_ASSET_LIMITS.maxCanvasDimension) {
    errors.push(`Canvas height ${height} exceeds max ${DEFAULT_ASSET_LIMITS.maxCanvasDimension}`);
  }

  // Total pixels
  const totalPixels = width * height;
  if (totalPixels > DEFAULT_ASSET_LIMITS.maxTotalPixels) {
    warnings.push(`Total pixels ${totalPixels} exceeds recommended max ${DEFAULT_ASSET_LIMITS.maxTotalPixels}`);
  }

  // Background color
  if (!canvas.canvas.background || !canvas.canvas.background.hex) {
    errors.push("Canvas background color is missing");
  } else if (!/^#[0-9a-fA-F]{6}([0-9a-fA-F]{2})?$/.test(canvas.canvas.background.hex)) {
    errors.push(`Invalid background color: ${canvas.canvas.background.hex}`);
  }

  // Color space
  if (canvas.canvas.colorSpace !== "srgb") {
    warnings.push(`Unsupported color space: ${canvas.canvas.colorSpace}, expected srgb`);
  }

  // Objects
  const objectIds = new Set<string>();
  const objectMap = new Map<string, ImageCanvasObject>();

  for (const obj of canvas.objects) {
    // Check for duplicate IDs
    if (objectIds.has(obj.objectId)) {
      errors.push(`Duplicate object ID: ${obj.objectId}`);
    }
    objectIds.add(obj.objectId);
    objectMap.set(obj.objectId, obj);

    // Validate per-type
    switch (obj.type) {
      case "raster":
        validateRasterObject(obj as RasterObject, errors, warnings);
        break;
      case "text":
        validateTextObject(obj as TextObject, errors, warnings);
        break;
      case "shape":
        validateShapeObject(obj as ShapeObject, errors, warnings);
        break;
      case "group":
        validateGroupObject(obj as GroupObject, errors, warnings);
        break;
    }
  }

  // Object order consistency
  for (const id of canvas.objectOrder) {
    if (!objectIds.has(id)) {
      errors.push(`objectOrder references unknown object: ${id}`);
    }
  }
  for (const id of objectIds) {
    if (!canvas.objectOrder.includes(id)) {
      errors.push(`Object ${id} not in objectOrder`);
    }
  }

  // Group child references
  for (const obj of canvas.objects) {
    if (obj.type === "group") {
      const group = obj as GroupObject;
      for (const childId of group.childObjectIds) {
        if (!objectIds.has(childId)) {
          errors.push(`Group ${group.objectId} references unknown child: ${childId}`);
        }
      }
    }
  }

  return { ok: errors.length === 0, errors, warnings };
}

function validateRasterObject(obj: RasterObject, errors: string[], _warnings: string[]): void {
  if (!obj.assetId) {
    errors.push(`Raster object ${obj.objectId} missing assetId`);
  }
  if (obj.opacity < 0 || obj.opacity > 1) {
    errors.push(`Raster object ${obj.objectId} invalid opacity: ${obj.opacity}`);
  }
  if (obj.transform.matrix.length !== 6) {
    errors.push(`Raster object ${obj.objectId} invalid transform matrix`);
  }
}

function validateTextObject(obj: TextObject, errors: string[], _warnings: string[]): void {
  if (!obj.text) {
    errors.push(`Text object ${obj.objectId} missing text`);
  }
  if (obj.fontSize <= 0) {
    errors.push(`Text object ${obj.objectId} invalid fontSize: ${obj.fontSize}`);
  }
  if (obj.opacity < 0 || obj.opacity > 1) {
    errors.push(`Text object ${obj.objectId} invalid opacity: ${obj.opacity}`);
  }
  if (!obj.color?.hex) {
    errors.push(`Text object ${obj.objectId} missing color`);
  }
}

function validateShapeObject(obj: ShapeObject, errors: string[], _warnings: string[]): void {
  if (!obj.fill?.hex) {
    errors.push(`Shape object ${obj.objectId} missing fill color`);
  }
  if (obj.opacity < 0 || obj.opacity > 1) {
    errors.push(`Shape object ${obj.objectId} invalid opacity: ${obj.opacity}`);
  }
  // A stroke with fewer than two points draws nothing, so it is a broken
  // record rather than an empty one.
  if ((obj.shape === "line" || obj.shape === "polyline") && (!obj.points || obj.points.length < 2)) {
    errors.push(`${obj.shape} shape ${obj.objectId} needs at least 2 points`);
  }
}

function validateGroupObject(obj: GroupObject, errors: string[], _warnings: string[]): void {
  if (obj.childObjectIds.length === 0) {
    errors.push(`Group ${obj.objectId} has no children`);
  }
  if (obj.opacity < 0 || obj.opacity > 1) {
    errors.push(`Group ${obj.objectId} invalid opacity: ${obj.opacity}`);
  }
}
