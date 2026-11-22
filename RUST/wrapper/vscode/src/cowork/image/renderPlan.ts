/**
 * Cowork Image — Render Plan
 *
 * Builds a render plan for compositing an ImageCanvasDocumentV1 into a
 * final raster image. The plan specifies the order of operations and
 * which assets need to be resolved.
 *
 * MUST NOT import vscode, electron, or DOM APIs.
 * Reference: GUI_Plan/09-cowork-image-plan.md §7
 */

import type {
  ImageCanvasDocumentV1,
  ImageCanvasObject,
  RasterObject,
  TextObject,
  ShapeObject,
  GroupObject,
  ImageFilter,
} from "../contracts/image.js";

export interface RenderStep {
  objectId: string;
  objectType: "raster" | "text" | "shape" | "group";
  zOrder: number;
  opacity: number;
  visible: boolean;
  filters?: ImageFilter[];
  assetId?: string;
  maskAssetId?: string;
  needsAsset: boolean;
}

export interface RenderPlan {
  steps: RenderStep[];
  canvasWidth: number;
  canvasHeight: number;
  backgroundHex: string;
  requiredAssetIds: string[];
}

/**
 * Build a render plan from an ImageCanvasDocumentV1.
 * The plan is consumed by the host's renderer (Canvas API / Fabric.js).
 */
export function buildRenderPlan(canvas: ImageCanvasDocumentV1): RenderPlan {
  const steps: RenderStep[] = [];
  const requiredAssetIds = new Set<string>();

  // Process objects in objectOrder (back to front)
  canvas.objectOrder.forEach((objectId, index) => {
    const obj = canvas.objects.find((o) => o.objectId === objectId);
    if (!obj) return;

    if (!obj.visible) {
      // Still include invisible objects in the plan but mark them
      steps.push(makeStep(obj, index, false, requiredAssetIds));
      return;
    }

    steps.push(makeStep(obj, index, true, requiredAssetIds));
  });

  return {
    steps,
    canvasWidth: canvas.canvas.width,
    canvasHeight: canvas.canvas.height,
    backgroundHex: canvas.canvas.background.hex,
    requiredAssetIds: [...requiredAssetIds],
  };
}

function makeStep(
  obj: ImageCanvasObject,
  zOrder: number,
  visible: boolean,
  requiredAssetIds: Set<string>,
): RenderStep {
  switch (obj.type) {
    case "raster": {
      const r = obj as RasterObject;
      if (r.assetId) requiredAssetIds.add(r.assetId);
      if (r.maskAssetId) requiredAssetIds.add(r.maskAssetId);
      return {
        objectId: r.objectId,
        objectType: "raster",
        zOrder,
        opacity: r.opacity,
        visible,
        filters: r.filters,
        assetId: r.assetId,
        maskAssetId: r.maskAssetId,
        needsAsset: true,
      };
    }
    case "text": {
      const t = obj as TextObject;
      return {
        objectId: t.objectId,
        objectType: "text",
        zOrder,
        opacity: t.opacity,
        visible,
        needsAsset: false,
      };
    }
    case "shape": {
      const s = obj as ShapeObject;
      return {
        objectId: s.objectId,
        objectType: "shape",
        zOrder,
        opacity: s.opacity,
        visible,
        needsAsset: false,
      };
    }
    case "group": {
      const g = obj as GroupObject;
      return {
        objectId: g.objectId,
        objectType: "group",
        zOrder,
        opacity: g.opacity,
        visible,
        needsAsset: false,
      };
    }
  }
}

/**
 * Filter the render plan to only visible steps, sorted by z-order.
 */
export function visibleSteps(plan: RenderPlan): RenderStep[] {
  return plan.steps
    .filter((s) => s.visible)
    .sort((a, b) => a.zOrder - b.zOrder);
}
