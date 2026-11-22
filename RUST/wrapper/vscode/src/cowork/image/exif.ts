/**
 * Cowork Image — metadata stripping on import (GUI_Plan 09 §4, 11 §6).
 *
 * The `removeExifLocation` setting promised that imported images lose their
 * location metadata. Nothing implemented it, so a photo carrying GPS
 * coordinates was stored verbatim and could be re-exported or handed to a
 * provider with the coordinates intact.
 *
 * Scope: the whole EXIF block is removed rather than only the GPS IFD.
 * Selectively rewriting an IFD means re-serialising every offset behind it, and
 * a rewrite that gets one wrong produces a corrupt file — losing the capture
 * date and the orientation flag is the cheaper trade for a privacy control the
 * user explicitly asked for.
 *
 * The ICC profile (APP2) is deliberately kept: it is colour data, not
 * provenance, and dropping it visibly shifts the image.
 *
 * Works on `Uint8Array` rather than `Buffer` because this module is part of the
 * host-neutral core, which builds against the minimal Node shim in
 * `src/types/node-shim.d.ts` and MUST NOT import vscode, electron, or DOM APIs.
 */

/** JPEG marker bytes. */
const SOS = 0xda;
const APP1 = 0xe1;
const APP13 = 0xed;
const COM = 0xfe;

/** Segments that can carry EXIF, XMP, IPTC or free-text provenance. */
const DROPPED_JPEG_SEGMENTS = new Map<number, string>([
  [APP1, "APP1 (EXIF/XMP)"],
  [APP13, "APP13 (IPTC)"],
  [COM, "COM (comment)"],
]);

/** PNG ancillary chunks that carry location, camera or free-text metadata. */
const DROPPED_PNG_CHUNKS = new Set(["eXIf", "tEXt", "iTXt", "zTXt"]);

/** Markers with no length field; they terminate or delimit rather than carry. */
const STANDALONE_MARKERS = new Set([0xd8, 0xd9]);

export interface StripMetadataResult {
  data: Uint8Array;
  /** Names of the segments that were dropped, for the import log. */
  removed: string[];
}

function readUint16BE(data: Uint8Array, offset: number): number {
  return (data[offset] << 8) | data[offset + 1];
}

function readUint32BE(data: Uint8Array, offset: number): number {
  return ((data[offset] << 24) >>> 0) + (data[offset + 1] << 16) + (data[offset + 2] << 8) + data[offset + 3];
}

function ascii(data: Uint8Array, offset: number, length: number): string {
  let out = "";
  for (let i = 0; i < length; i += 1) out += String.fromCharCode(data[offset + i]);
  return out;
}

function concat(parts: Uint8Array[]): Uint8Array {
  let total = 0;
  for (const part of parts) total += part.length;
  const out = new Uint8Array(total);
  let offset = 0;
  for (const part of parts) {
    out.set(part, offset);
    offset += part.length;
  }
  return out;
}

function isJpeg(data: Uint8Array): boolean {
  return data.length > 3 && data[0] === 0xff && data[1] === 0xd8;
}

function isPng(data: Uint8Array): boolean {
  return data.length > 8 && readUint32BE(data, 0) === 0x89504e47 && readUint32BE(data, 4) === 0x0d0a1a0a;
}

/**
 * Remove EXIF/XMP (APP1), Photoshop/IPTC (APP13) and comment segments from a
 * JPEG. Only the segment headers before the first scan are rewritten; the
 * compressed image data is copied through untouched, so the pixels stay
 * bit-identical and no re-encode loss is introduced.
 */
function stripJpegMetadata(data: Uint8Array): StripMetadataResult {
  const kept: Uint8Array[] = [data.subarray(0, 2)]; // SOI
  const removed: string[] = [];
  let offset = 2;

  while (offset + 4 <= data.length) {
    if (data[offset] !== 0xff) break; // Not on a marker boundary; stop rewriting.
    const marker = data[offset + 1];

    if (STANDALONE_MARKERS.has(marker)) {
      kept.push(data.subarray(offset, offset + 2));
      offset += 2;
      continue;
    }

    const length = readUint16BE(data, offset + 2);
    // A corrupt or truncated length means the rest cannot be parsed safely.
    // Returning the original is better than emitting a half-rewritten file.
    if (length < 2 || offset + 2 + length > data.length) {
      return { data, removed: [] };
    }

    if (marker === SOS) {
      // Entropy-coded data follows and is not segment-structured.
      kept.push(data.subarray(offset));
      offset = data.length;
      break;
    }

    const droppedName = DROPPED_JPEG_SEGMENTS.get(marker);
    if (droppedName) {
      removed.push(droppedName);
    } else {
      kept.push(data.subarray(offset, offset + 2 + length));
    }

    offset += 2 + length;
  }

  if (removed.length === 0) return { data, removed };
  if (offset < data.length) kept.push(data.subarray(offset));
  return { data: concat(kept), removed };
}

/** Remove PNG chunks that can carry location or camera metadata. */
function stripPngMetadata(data: Uint8Array): StripMetadataResult {
  const kept: Uint8Array[] = [data.subarray(0, 8)];
  const removed: string[] = [];
  let offset = 8;

  while (offset + 12 <= data.length) {
    const length = readUint32BE(data, offset);
    const type = ascii(data, offset + 4, 4);
    const end = offset + 12 + length;
    if (end > data.length) return { data, removed: [] }; // Truncated chunk.

    if (DROPPED_PNG_CHUNKS.has(type)) {
      removed.push(type);
    } else {
      kept.push(data.subarray(offset, end));
    }

    offset = end;
    if (type === "IEND") break;
  }

  if (removed.length === 0) return { data, removed };
  if (offset < data.length) kept.push(data.subarray(offset));
  return { data: concat(kept), removed };
}

/**
 * Strip location-bearing metadata from an imported image.
 *
 * Formats other than JPEG and PNG are returned untouched: WebP metadata lives
 * in RIFF chunks that need a different walker, and returning the original is
 * safer than emitting a container this code does not understand.
 */
export function stripImageMetadata(data: Uint8Array): StripMetadataResult {
  if (isJpeg(data)) return stripJpegMetadata(data);
  if (isPng(data)) return stripPngMetadata(data);
  return { data, removed: [] };
}
