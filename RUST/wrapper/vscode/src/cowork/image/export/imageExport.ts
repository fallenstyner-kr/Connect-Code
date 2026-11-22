/**
 * Cowork Image — Export scene builder (PNG/JPEG/WebP)
 *
 * These renderers do NOT produce final image bytes. Like `pdfExportRenderer`,
 * they produce the *source* the host finishes: a compositor scene describing
 * what to draw, which `CoworkImageExportService` rasterizes in an isolated
 * Electron WebContents and encodes with `canvas.toDataURL(mime, quality)`.
 *
 * The split exists because encoding JPEG/WebP requires a real codec. A previous
 * implementation returned the first raster asset's bytes verbatim, so exporting
 * a PNG-backed canvas as `.jpeg` wrote PNG bytes under a JPEG name and dropped
 * every text/shape layer. A file whose contents contradict its extension is
 * worse than a failed export, so nothing here guesses: this module only
 * describes the scene, and the host either draws it or fails loudly.
 *
 * MUST NOT import vscode, electron, or DOM APIs.
 * Reference: GUI_Plan/09-cowork-image-plan.md §8, §11
 */

import type { ExportRenderer } from "../../business/CoworkExportService.js";
import type {
  ImageCanvasDocumentV1,
  ImageCanvasObject,
  ImageFilter,
  RasterObject,
  ShapeObject,
  TextObject,
} from "../../contracts/image.js";
import type { ColorValue, JsonValue, NormalizedRect, Transform2D } from "../../contracts/common.js";

/** Marks a payload as a compositor scene rather than final image bytes. */
export const IMAGE_EXPORT_SCENE_KIND = "connect.cowork.image-scene@1" as const;

export type ImageExportFormat = "png" | "jpeg" | "webp";

export interface ImageSceneRasterLayer {
  kind: "raster";
  objectId: string;
  /** Inlined `data:` URI. The compositor page has no network access. */
  source: string;
  transform: Transform2D["matrix"];
  opacity: number;
  /** Source-relative crop, 0..1. Absent means the whole image. */
  crop?: NormalizedRect;
  /** Ready-to-assign CSS `filter` value, empty when there are no filters. */
  filter: string;
}

export interface ImageSceneTextLayer {
  kind: "text";
  objectId: string;
  text: string;
  font: string;
  lineHeight: number;
  align: "left" | "center" | "right";
  color: string;
  transform: Transform2D["matrix"];
  opacity: number;
}

export interface ImageSceneShapeLayer {
  kind: "shape";
  objectId: string;
  shape: "rectangle" | "ellipse" | "line" | "polyline";
  fill: string;
  stroke?: string;
  strokeWidth: number;
  /** Canvas-pixel bounds, already resolved from the normalized rect. */
  bounds?: { x: number; y: number; width: number; height: number };
  points?: Array<{ x: number; y: number }>;
  transform: Transform2D["matrix"];
  opacity: number;
}

export type ImageSceneLayer = ImageSceneRasterLayer | ImageSceneTextLayer | ImageSceneShapeLayer;

export interface ImageExportScene {
  kind: typeof IMAGE_EXPORT_SCENE_KIND;
  format: ImageExportFormat;
  /** Output pixel size, already multiplied by `scale`. */
  width: number;
  height: number;
  /** Device pixels per canvas unit. */
  scale: number;
  /** 0..1, honoured by JPEG and WebP only. */
  quality: number;
  background: string;
  layers: ImageSceneLayer[];
  /** Non-fatal notes (skipped groups, unresolved assets) for the job log. */
  warnings: string[];
}

/** Scene payloads stay bounded: a runaway `scale` must not allocate GBs. */
const MAX_OUTPUT_EDGE = 16384;

export const pngExportRenderer: ExportRenderer = {
  format: "png" as const,
  render: (input) => renderScene("png", input),
};

export const jpegExportRenderer: ExportRenderer = {
  format: "jpeg" as const,
  render: (input) => renderScene("jpeg", input),
};

export const webpExportRenderer: ExportRenderer = {
  format: "webp" as const,
  render: (input) => renderScene("webp", input),
};

async function renderScene(
  format: ImageExportFormat,
  {
    content,
    options,
    resolveAsset,
    signal,
  }: {
    content: JsonValue;
    options: Record<string, JsonValue>;
    resolveAsset: (assetId: string) => Promise<Uint8Array>;
    signal: AbortSignal;
  },
): Promise<Uint8Array> {
  const scene = await buildImageExportScene(
    content as unknown as ImageCanvasDocumentV1,
    format,
    options,
    resolveAsset,
    signal,
  );
  return new TextEncoder().encode(JSON.stringify(scene));
}

/** Parse a scene the host is about to draw. Throws on anything else. */
export function parseImageExportScene(bytes: Uint8Array): ImageExportScene {
  const parsed = JSON.parse(new TextDecoder().decode(bytes)) as ImageExportScene;
  if (parsed?.kind !== IMAGE_EXPORT_SCENE_KIND) {
    throw new Error("IMAGE_EXPORT_SCENE_INVALID");
  }
  return parsed;
}

export async function buildImageExportScene(
  document: ImageCanvasDocumentV1,
  format: ImageExportFormat,
  options: Record<string, JsonValue>,
  resolveAsset: (assetId: string) => Promise<Uint8Array>,
  signal: AbortSignal,
): Promise<ImageExportScene> {
  if (signal.aborted) throw new Error("Export cancelled");

  const canvas = document?.canvas;
  if (!canvas || !isPositive(canvas.width) || !isPositive(canvas.height)) {
    throw new Error("IMAGE_EXPORT_CANVAS_INVALID");
  }

  const scale = clamp(numberOption(options.scale, 1), 0.01, 64);
  const width = Math.round(canvas.width * scale);
  const height = Math.round(canvas.height * scale);
  if (width > MAX_OUTPUT_EDGE || height > MAX_OUTPUT_EDGE) {
    throw new Error("IMAGE_EXPORT_OUTPUT_TOO_LARGE");
  }

  const warnings: string[] = [];
  const layers: ImageSceneLayer[] = [];
  for (const object of orderedObjects(document)) {
    if (signal.aborted) throw new Error("Export cancelled");
    if (!object.visible) continue;

    if (object.type === "raster") {
      const layer = await rasterLayer(object, resolveAsset, warnings);
      if (layer) layers.push(layer);
    } else if (object.type === "text") {
      layers.push(textLayer(object));
    } else if (object.type === "shape") {
      layers.push(shapeLayer(object, canvas.width, canvas.height));
    } else {
      // Group children are ordinary entries in `objects`, so they are drawn on
      // their own pass. Dropping the wrapper is not a loss of content.
      warnings.push(`group ${object.objectId} rendered through its children`);
    }
  }

  return {
    kind: IMAGE_EXPORT_SCENE_KIND,
    format,
    width,
    height,
    scale,
    quality: clamp(numberOption(options.quality, 0.92), 0, 1),
    background: cssColor(canvas.background, "#ffffff"),
    layers,
    warnings,
  };
}

/**
 * Objects in `objectOrder` first, bottom-up; anything the order forgot is
 * appended in declaration order rather than dropped — an incomplete order
 * array must not silently delete a layer from the user's export.
 */
function orderedObjects(document: ImageCanvasDocumentV1): ImageCanvasObject[] {
  const byId = new Map(document.objects.map((object) => [object.objectId, object]));
  const ordered: ImageCanvasObject[] = [];
  const seen = new Set<string>();
  for (const objectId of document.objectOrder ?? []) {
    const object = byId.get(objectId);
    if (object && !seen.has(objectId)) {
      seen.add(objectId);
      ordered.push(object);
    }
  }
  for (const object of document.objects) {
    if (!seen.has(object.objectId)) ordered.push(object);
  }
  return ordered;
}

async function rasterLayer(
  object: RasterObject,
  resolveAsset: (assetId: string) => Promise<Uint8Array>,
  warnings: string[],
): Promise<ImageSceneRasterLayer | undefined> {
  let bytes: Uint8Array;
  try {
    bytes = await resolveAsset(object.assetId);
  } catch {
    warnings.push(`asset ${object.assetId} could not be read`);
    return undefined;
  }
  const mime = sniffImageMime(bytes);
  if (!mime) {
    // Rendering unknown bytes as an image is how a mislabelled file gets into
    // the output. Skip and report instead.
    warnings.push(`asset ${object.assetId} is not a supported image`);
    return undefined;
  }
  return {
    kind: "raster",
    objectId: object.objectId,
    source: `data:${mime};base64,${toBase64(bytes)}`,
    transform: matrixOf(object.transform),
    opacity: clamp(object.opacity ?? 1, 0, 1),
    crop: normalizedCrop(object.crop),
    filter: cssFilter(object.filters ?? []),
  };
}

function textLayer(object: TextObject): ImageSceneTextLayer {
  const size = isPositive(object.fontSize) ? object.fontSize : 16;
  const weight = object.fontWeight === "bold" ? "bold" : "normal";
  const family = object.fontFamily?.trim() || "Segoe UI";
  return {
    kind: "text",
    objectId: object.objectId,
    text: object.text ?? "",
    font: `${weight} ${size}px ${quoteFontFamily(family)}`,
    lineHeight: isPositive(object.lineHeight) ? object.lineHeight * size : size * 1.2,
    align: object.alignment ?? "left",
    color: cssColor(object.color, "#111111"),
    transform: matrixOf(object.transform),
    opacity: clamp(object.opacity ?? 1, 0, 1),
  };
}

function shapeLayer(object: ShapeObject, canvasWidth: number, canvasHeight: number): ImageSceneShapeLayer {
  return {
    kind: "shape",
    objectId: object.objectId,
    shape: object.shape,
    fill: cssColor(object.fill, "#000000"),
    stroke: object.stroke ? cssColor(object.stroke, "#000000") : undefined,
    strokeWidth: Number.isFinite(object.strokeWidth) ? Number(object.strokeWidth) : 0,
    bounds: object.bounds
      ? {
        x: object.bounds.x * canvasWidth,
        y: object.bounds.y * canvasHeight,
        width: object.bounds.width * canvasWidth,
        height: object.bounds.height * canvasHeight,
      }
      : undefined,
    points: object.points,
    transform: matrixOf(object.transform),
    opacity: clamp(object.opacity ?? 1, 0, 1),
  };
}

// ─── value helpers ───

/**
 * Identify the encoding from the bytes themselves. The asset's recorded media
 * type is not trusted here: the compositor loads this as a `data:` URI, and a
 * wrong MIME either fails to decode or decodes as something unexpected.
 */
export function sniffImageMime(bytes: Uint8Array): string | undefined {
  if (bytes.length >= 8 && bytes[0] === 0x89 && bytes[1] === 0x50 && bytes[2] === 0x4e && bytes[3] === 0x47) {
    return "image/png";
  }
  if (bytes.length >= 3 && bytes[0] === 0xff && bytes[1] === 0xd8 && bytes[2] === 0xff) {
    return "image/jpeg";
  }
  if (
    bytes.length >= 12 &&
    bytes[0] === 0x52 && bytes[1] === 0x49 && bytes[2] === 0x46 && bytes[3] === 0x46 &&
    bytes[8] === 0x57 && bytes[9] === 0x45 && bytes[10] === 0x42 && bytes[11] === 0x50
  ) {
    return "image/webp";
  }
  return undefined;
}

/** CSS `filter` value for the canvas 2D context. Empty when there is nothing to apply. */
export function cssFilter(filters: ImageFilter[]): string {
  const parts: string[] = [];
  for (const filter of filters) {
    switch (filter.type) {
      case "brightness":
        parts.push(`brightness(${clamp(1 + filter.value, 0, 4)})`);
        break;
      case "contrast":
        parts.push(`contrast(${clamp(1 + filter.value, 0, 4)})`);
        break;
      case "saturation":
        parts.push(`saturate(${clamp(1 + filter.value, 0, 4)})`);
        break;
      case "grayscale":
        parts.push("grayscale(1)");
        break;
      case "invert":
        parts.push("invert(1)");
        break;
      case "blur":
        parts.push(`blur(${Math.max(0, filter.radius)}px)`);
        break;
    }
  }
  return parts.join(" ");
}

function normalizedCrop(crop: NormalizedRect | undefined): NormalizedRect | undefined {
  if (!crop) return undefined;
  const isFullFrame = crop.x === 0 && crop.y === 0 && crop.width === 1 && crop.height === 1;
  return isFullFrame ? undefined : crop;
}

function matrixOf(transform: Transform2D | undefined): Transform2D["matrix"] {
  const matrix = transform?.matrix;
  if (!Array.isArray(matrix) || matrix.length !== 6 || matrix.some((value) => !Number.isFinite(value))) {
    return [1, 0, 0, 1, 0, 0];
  }
  return [matrix[0], matrix[1], matrix[2], matrix[3], matrix[4], matrix[5]];
}

/**
 * `ColorValue.hex` may carry an alpha pair (`#rrggbbaa`), which older browsers
 * and `ctx.fillStyle` on some paths reject. Normalize to a form every canvas
 * accepts rather than letting an invalid value silently paint black.
 */
function cssColor(color: ColorValue | undefined, fallback: string): string {
  const hex = color?.hex?.trim();
  if (!hex || !/^#[0-9a-fA-F]{3,8}$/.test(hex)) return fallback;
  const digits = hex.slice(1);
  if (digits.length === 8) {
    const r = parseInt(digits.slice(0, 2), 16);
    const g = parseInt(digits.slice(2, 4), 16);
    const b = parseInt(digits.slice(4, 6), 16);
    const a = parseInt(digits.slice(6, 8), 16) / 255;
    return `rgba(${r}, ${g}, ${b}, ${round(a)})`;
  }
  if (digits.length === 3 || digits.length === 6) return hex;
  return fallback;
}

function quoteFontFamily(family: string): string {
  return /^[\w-]+$/.test(family) ? family : `"${family.replace(/"/g, "")}"`;
}

/** `btoa` is global in both Node (>=16) and the browser, so no host import is needed. */
function toBase64(bytes: Uint8Array): string {
  // Chunked so a large asset does not exceed the argument limit of fromCharCode.
  let binary = "";
  const chunk = 0x8000;
  for (let offset = 0; offset < bytes.length; offset += chunk) {
    binary += String.fromCharCode(...bytes.subarray(offset, offset + chunk));
  }
  return btoa(binary);
}

function numberOption(value: JsonValue | undefined, fallback: number): number {
  return typeof value === "number" && Number.isFinite(value) ? value : fallback;
}

function clamp(value: number, min: number, max: number): number {
  return Math.min(max, Math.max(min, value));
}

function isPositive(value: unknown): value is number {
  return typeof value === "number" && Number.isFinite(value) && value > 0;
}

function round(value: number): number {
  return Math.round(value * 1000) / 1000;
}
