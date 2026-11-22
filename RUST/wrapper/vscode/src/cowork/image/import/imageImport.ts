/**
 * Cowork Image — Image Import
 *
 * Imports a raster image file into an ImageCanvasDocumentV1.
 * Reads image dimensions from the binary header without full decoding
 * (the host layer has access to sharp/canvas for full metadata).
 *
 * MUST NOT import vscode, electron, or DOM APIs.
 * Reference: GUI_Plan/09-cowork-image-plan.md §4
 */

import type {
  ImageCanvasDocumentV1,
  RasterObject,
} from "../../contracts/image.js";
import type { ColorValue } from "../../contracts/common.js";
import { IDENTITY_TRANSFORM, generateId } from "../../contracts/common.js";

export interface ImageImportResult {
  canvas: ImageCanvasDocumentV1;
  width: number;
  height: number;
  mediaType: string;
}

/**
 * Create an ImageCanvasDocumentV1 from an imported image asset.
 * The image is placed as a single raster object filling the canvas.
 */
export function createCanvasFromImage(input: {
  assetId: string;
  width: number;
  height: number;
  mediaType: string;
  background?: ColorValue;
}): ImageImportResult {
  const { assetId, width, height, mediaType } = input;
  const background = input.background ?? { hex: "#ffffff" };

  const rasterObject: RasterObject = {
    type: "raster",
    objectId: generateId("obj"),
    assetId,
    transform: IDENTITY_TRANSFORM,
    opacity: 1,
    visible: true,
    locked: false,
    filters: [],
  };

  const canvas: ImageCanvasDocumentV1 = {
    schemaVersion: 1,
    canvas: {
      width,
      height,
      background,
      colorSpace: "srgb",
    },
    objects: [rasterObject],
    objectOrder: [rasterObject.objectId],
    metadata: {
      dpi: 96,
    },
  };

  return {
    canvas,
    width,
    height,
    mediaType,
  };
}

/**
 * Create a blank ImageCanvasDocumentV1 with the given dimensions.
 */
export function createBlankCanvas(input: {
  width: number;
  height: number;
  background?: ColorValue;
}): ImageCanvasDocumentV1 {
  const background = input.background ?? { hex: "#ffffff" };
  return {
    schemaVersion: 1,
    canvas: {
      width: input.width,
      height: input.height,
      background,
      colorSpace: "srgb",
    },
    objects: [],
    objectOrder: [],
    metadata: {
      dpi: 96,
    },
  };
}

/**
 * Read image dimensions from a PNG/JPEG/WebP binary header.
 * This is a lightweight parser that reads only the header bytes.
 */
export function readImageDimensions(bytes: Uint8Array, mediaType: string): { width: number; height: number } {
  if (mediaType === "image/png") {
    return readPngDimensions(bytes);
  }
  if (mediaType === "image/jpeg") {
    return readJpegDimensions(bytes);
  }
  if (mediaType === "image/webp") {
    return readWebpDimensions(bytes);
  }
  if (mediaType === "image/gif") {
    return readGifDimensions(bytes);
  }
  // Default fallback
  return { width: 0, height: 0 };
}

function readGifDimensions(bytes: Uint8Array): { width: number; height: number } {
  // GIF87a/GIF89a logical screen descriptor: little-endian width/height at 6.
  if (bytes.length < 10) return { width: 0, height: 0 };
  const header = new TextDecoder().decode(bytes.slice(0, 6));
  if (header !== "GIF87a" && header !== "GIF89a") return { width: 0, height: 0 };
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  return { width: view.getUint16(6, true), height: view.getUint16(8, true) };
}

function readPngDimensions(bytes: Uint8Array): { width: number; height: number } {
  // PNG IHDR starts at byte 16 (after 8-byte signature + 4+4 length+type)
  if (bytes.length < 24) return { width: 0, height: 0 };
  const dv = new DataView(bytes.buffer, bytes.byteOffset);
  const width = dv.getUint32(16);
  const height = dv.getUint32(20);
  return { width, height };
}

function readJpegDimensions(bytes: Uint8Array): { width: number; height: number } {
  // Scan JPEG markers for SOF (Start of Frame)
  let i = 2; // Skip SOI marker
  while (i < bytes.length - 1) {
    if (bytes[i] !== 0xff) {
      i++;
      continue;
    }
    const marker = bytes[i + 1];
    if (marker === undefined) break;
    // SOF markers: 0xC0-0xCF (except 0xC4, 0xC8, 0xCC)
    if (marker >= 0xc0 && marker <= 0xcf && marker !== 0xc4 && marker !== 0xc8 && marker !== 0xcc) {
      if (i + 8 < bytes.length) {
        const dv = new DataView(bytes.buffer, bytes.byteOffset);
        const height = dv.getUint16(i + 5);
        const width = dv.getUint16(i + 7);
        return { width, height };
      }
    }
    // Skip to next marker
    if (i + 3 < bytes.length) {
      const dv = new DataView(bytes.buffer, bytes.byteOffset);
      const length = dv.getUint16(i + 2);
      i += 2 + length;
    } else {
      break;
    }
  }
  return { width: 0, height: 0 };
}

function readWebpDimensions(bytes: Uint8Array): { width: number; height: number } {
  // WebP RIFF header: "RIFF" + size + "WEBP" + VP8/VP8L/VP8X
  if (bytes.length < 30) return { width: 0, height: 0 };
  const form = new TextDecoder().decode(bytes.slice(12, 16));
  if (form === "VP8 ") {
    // Lossy: dimensions at offset 14-17 (little-endian 16-bit each)
    const dv = new DataView(bytes.buffer, bytes.byteOffset);
    const width = dv.getUint16(26, true) & 0x3fff;
    const height = dv.getUint16(28, true) & 0x3fff;
    return { width, height };
  }
  if (form === "VP8L") {
    // Lossless: dimensions encoded in VP8L header
    const dv = new DataView(bytes.buffer, bytes.byteOffset);
    const bits = dv.getUint32(21, true);
    const width = (bits & 0x3fff) + 1;
    const height = ((bits >> 14) & 0x3fff) + 1;
    return { width, height };
  }
  if (form === "VP8X") {
    // Extended: canvas size at offset 24-29
    const dv = new DataView(bytes.buffer, bytes.byteOffset);
    const width = (dv.getUint16(24, true) | (bytes[26]! << 16)) + 1;
    const height = (dv.getUint16(27, true) | (bytes[29]! << 16)) + 1;
    return { width, height };
  }
  return { width: 0, height: 0 };
}
